use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use anyhow::Result;
use pl_acp_install::acp_ops::AcpTaskSlot;
use tokio_util::sync::CancellationToken;

use super::super::registry::{ConnectionIdentity, Operation, Slot};
use super::*;
use crate::AcpAuthFailure;
use crate::config::{AcpLaunch, AcpServiceDefinition};

fn definition(
    id: &str,
    command: &str,
    args: &[&str],
    env: &[(&str, &str)],
) -> AcpServiceDefinition {
    AcpServiceDefinition {
        id: id.into(),
        display_name: "Original".into(),
        enabled: true,
        launch: AcpLaunch::Command {
            command: command.into(),
            args: args.iter().map(|arg| (*arg).to_owned()).collect(),
        },
        env: env
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect(),
        billing_policy: None,
    }
}

fn restriction(model_id: Option<&str>, next_check_at: Option<i64>) -> AccountQuotaRestriction {
    AccountQuotaRestriction {
        reason: AccountQuotaRestrictionReason::Exhausted,
        model_id: model_id.map(str::to_owned),
        next_check_at,
        pending_verification: false,
    }
}

fn slot_for(def: &AcpServiceDefinition, revision: u64) -> Slot {
    let entry = AcpDefinitionEntry {
        definition: def.clone(),
        document_revision: 1,
        connection_revision: revision,
    };
    Slot {
        identity: ConnectionIdentity::of(&entry),
        revision,
        state: AcpAuthState::Verified {
            checked_at: 100,
            server: None,
        },
        usage: None,
        last_successful_usage: None,
        quota_identity: connection_identity(def),
        quota_restrictions: Vec::new(),
        quota_recovery: QuotaRecoveryState::default(),
        initial_configuration: None,
        config_cache_loaded: false,
        configuration_stale: false,
        discard_configuration_from: None,
        configuration_retry_at: 0,
        connection_requested: false,
        retired: false,
        operation: None,
        connection: None,
        background_scheduled: false,
        lifecycle: Default::default(),
    }
}

fn dummy_op(account_id: &str, revision: u64, is_quota_recheck: bool) -> Arc<Operation> {
    Arc::new(Operation {
        operation_id: format!("op-{account_id}"),
        account_id: account_id.into(),
        connection_revision: revision,
        generation: 1,
        action: AcpAuthAction::QueryUsage,
        is_quota_recheck,
        cancel_on_auth_required: is_quota_recheck,
        auth_required_aborted: AtomicBool::new(false),
        cancel: CancellationToken::new(),
        cancel_requested: AtomicBool::new(false),
        authentication: tokio::sync::mpsc::channel(1).0,
        join: AcpTaskSlot::default(),
    })
}

#[test]
fn backoff_is_exponential_and_capped() {
    assert_eq!(
        (1..=8).map(quota_backoff_delay).collect::<Vec<_>>(),
        [60, 120, 240, 480, 960, 1800, 1800, 1800]
    );
}

#[test]
fn connection_identity_tracks_launch_env_and_id_only_without_plaintext_secrets() {
    let base = definition("a", "agy", &["acp"], &[("TOKEN", "super-secret-value")]);
    let mut renamed = base.clone();
    renamed.display_name = "Renamed".into();
    renamed.billing_policy = Some(crate::BillingPolicy::NoCharge);
    renamed.enabled = false;
    assert_eq!(connection_identity(&base), connection_identity(&renamed));

    let changed_arg = definition(
        "a",
        "agy",
        &["acp", "--flag"],
        &[("TOKEN", "super-secret-value")],
    );
    let changed_env = definition("a", "agy", &["acp"], &[("TOKEN", "different-secret")]);
    let changed_id = definition("b", "agy", &["acp"], &[("TOKEN", "super-secret-value")]);
    let aliased_a = definition("ab", "c", &[], &[]);
    let aliased_b = definition("a", "bc", &[], &[]);
    assert_ne!(
        connection_identity(&base),
        connection_identity(&changed_arg)
    );
    assert_ne!(
        connection_identity(&base),
        connection_identity(&changed_env)
    );
    assert_ne!(connection_identity(&base), connection_identity(&changed_id));
    assert_ne!(
        connection_identity(&aliased_a),
        connection_identity(&aliased_b)
    );

    let mut registry = Registry::default();
    let mut slot = slot_for(&base, 3);
    slot.quota_restrictions.push(restriction(None, Some(5000)));
    registry.slots.insert("a".into(), slot);
    let encoded = encode_persisted(&registry, 1000).unwrap();
    assert!(!encoded.contains("super-secret-value"));
    assert!(!encoded.contains("--flag"));
    assert_eq!(parse_persisted(&encoded).unwrap().accounts.len(), 1);
}

#[test]
fn persisted_payload_rejects_unknown_schema_duplicates_and_unknown_fields() {
    for bad in [
        r#"{"schemaVersion":2,"accounts":[]}"#,
        r#"{"schemaVersion":1,"accounts":[],"extra":true}"#,
        r#"{"schemaVersion":1,"accounts":[{"accountId":"","connectionIdentity":"abc","observedAt":1,"restrictions":[],"nextAttemptAt":null,"backoffAttempts":0,"paused":false}]}"#,
        r#"{"schemaVersion":1,"accounts":[{"accountId":"a","connectionIdentity":"abc","observedAt":1,"restrictions":[],"nextAttemptAt":null,"backoffAttempts":0,"paused":false},{"accountId":"a","connectionIdentity":"def","observedAt":2,"restrictions":[],"nextAttemptAt":null,"backoffAttempts":0,"paused":false}]}"#,
    ] {
        assert!(parse_persisted(bad).is_err(), "{bad}");
    }
}

#[test]
fn apply_quota_outcome_preserves_facts_on_failure_cancel_auth_and_syncs_next_check_at() {
    let mut restrictions = Vec::new();
    let mut recovery = QuotaRecoveryState::default();

    assert!(
        !apply_quota_outcome(
            &mut restrictions,
            &mut recovery,
            QuotaOutcome::Report(QuotaReportVerdict::Indeterminate),
            100,
        )
        .persist_changed
    );
    assert!(restrictions.is_empty());
    assert!(
        !apply_quota_outcome(
            &mut restrictions,
            &mut recovery,
            QuotaOutcome::TransientFailure,
            100,
        )
        .persist_changed
    );
    assert!(
        !apply_quota_outcome(
            &mut restrictions,
            &mut recovery,
            QuotaOutcome::AuthInvalidated,
            100,
        )
        .persist_changed
    );

    assert!(
        apply_quota_outcome(
            &mut restrictions,
            &mut recovery,
            QuotaOutcome::Report(QuotaReportVerdict::AllExhausted {
                next_reset_at: Some(500),
            }),
            100,
        )
        .persist_changed
    );
    assert_eq!(restrictions[0].next_check_at, Some(500));
    assert_eq!(recovery.next_attempt_at, Some(500));
    assert_eq!(recovery.backoff_attempts, 0);

    // Failure keeps restriction and exposes actual backoff in next_check_at.
    assert!(
        apply_quota_outcome(
            &mut restrictions,
            &mut recovery,
            QuotaOutcome::TransientFailure,
            500,
        )
        .persist_changed
    );
    assert_eq!(recovery.backoff_attempts, 1);
    assert_eq!(recovery.next_attempt_at, Some(560));
    assert_eq!(restrictions[0].next_check_at, Some(560));

    // Cancelled due attempt backs off instead of spinning immediately.
    assert!(
        apply_quota_outcome(
            &mut restrictions,
            &mut recovery,
            QuotaOutcome::CancelledDueAttempt,
            560,
        )
        .persist_changed
    );
    assert_eq!(restrictions.len(), 1);
    assert_eq!(recovery.backoff_attempts, 2);
    assert_eq!(recovery.next_attempt_at, Some(680));
    assert_eq!(restrictions[0].next_check_at, Some(680));

    // Missing reset advances backoff and reflects actual retry time externally.
    assert!(
        apply_quota_outcome(
            &mut restrictions,
            &mut recovery,
            QuotaOutcome::Report(QuotaReportVerdict::AllExhausted {
                next_reset_at: None,
            }),
            680,
        )
        .persist_changed
    );
    assert_eq!(recovery.backoff_attempts, 3);
    assert_eq!(recovery.next_attempt_at, Some(920));
    assert_eq!(restrictions[0].next_check_at, Some(920));

    // Version/install pause retains facts and clears scheduled next_check_at.
    assert!(
        apply_quota_outcome(
            &mut restrictions,
            &mut recovery,
            QuotaOutcome::PauseRecovery,
            920,
        )
        .persist_changed
    );
    assert!(recovery.paused);
    assert_eq!(recovery.next_attempt_at, None);
    assert_eq!(restrictions[0].next_check_at, None);
    assert_eq!(restrictions.len(), 1);

    // Indeterminate report after pause resumes bounded backoff and syncs next_check_at.
    assert!(
        apply_quota_outcome(
            &mut restrictions,
            &mut recovery,
            QuotaOutcome::Report(QuotaReportVerdict::Indeterminate),
            930,
        )
        .persist_changed
    );
    assert!(!recovery.paused);
    assert_eq!(recovery.backoff_attempts, 4);
    assert_eq!(recovery.next_attempt_at, Some(1410));
    assert_eq!(restrictions[0].next_check_at, Some(1410));

    // Auth invalidation must NEVER clear real quota restrictions; it pauses automatic checks.
    assert!(
        apply_quota_outcome(
            &mut restrictions,
            &mut recovery,
            QuotaOutcome::AuthInvalidated,
            940,
        )
        .persist_changed
    );
    assert_eq!(restrictions.len(), 1);
    assert!(recovery.paused);
    assert_eq!(recovery.next_attempt_at, None);
    assert_eq!(restrictions[0].next_check_at, None);

    // Confirmed remaining clears restriction and resets recovery.
    assert!(
        apply_quota_outcome(
            &mut restrictions,
            &mut recovery,
            QuotaOutcome::Report(QuotaReportVerdict::HasRemaining),
            950,
        )
        .persist_changed
    );
    assert!(restrictions.is_empty());
    assert!(!recovery.is_active());
}

#[test]
fn is_blocked_respects_account_scope_model_scope_and_pending_verification() {
    let account_wide = [restriction(None, Some(1))];
    assert!(is_blocked(&account_wide, "any-model"));

    let mut pending = restriction(None, Some(1));
    pending.pending_verification = true;
    assert!(!is_blocked(&[pending], "any-model"));

    let model_only = [restriction(Some("model-a"), None)];
    assert!(is_blocked(&model_only, "model-a"));
    assert!(!is_blocked(&model_only, "model-b"));
}

#[test]
fn scheduler_caps_concurrency_dedups_manual_and_skips_ineligible_accounts() {
    let now = 1_000;
    let mut registry = Registry::default();
    let mut definitions = BTreeMap::new();
    let mut add =
        |id: &str, def: AcpServiceDefinition, due: Option<i64>, paused: bool, restrict: bool| {
            let mut slot = slot_for(&def, 1);
            if restrict {
                slot.quota_restrictions.push(restriction(None, due));
                slot.quota_recovery.next_attempt_at = due;
                slot.quota_recovery.paused = paused;
            }
            registry.slots.insert(id.into(), slot);
            definitions.insert(
                id.into(),
                AcpDefinitionEntry {
                    definition: def,
                    document_revision: 1,
                    connection_revision: 1,
                },
            );
        };

    add(
        "due-1",
        definition("due-1", "agy", &["acp"], &[]),
        Some(900),
        false,
        true,
    );
    add(
        "due-2",
        definition("due-2", "agy", &["acp"], &[]),
        Some(950),
        false,
        true,
    );
    add(
        "due-3",
        definition("due-3", "agy", &["acp"], &[]),
        Some(960),
        false,
        true,
    );
    add(
        "healthy",
        definition("healthy", "agy", &["acp"], &[]),
        Some(1),
        false,
        false,
    );
    add(
        "paused",
        definition("paused", "agy", &["acp"], &[]),
        Some(1),
        true,
        true,
    );
    add(
        "generic",
        definition("generic", "other", &[], &[]),
        Some(1),
        false,
        true,
    );
    let mut disabled = definition("disabled", "agy", &["acp"], &[]);
    disabled.enabled = false;
    add("disabled", disabled, Some(1), false, true);
    add(
        "manual",
        definition("manual", "agy", &["acp"], &[]),
        Some(1),
        false,
        true,
    );
    add(
        "auth-fail",
        definition("auth-fail", "agy", &["acp"], &[]),
        Some(1),
        false,
        true,
    );
    add(
        "future",
        definition("future", "agy", &["acp"], &[]),
        Some(1_120),
        false,
        true,
    );

    registry.slots.get_mut("manual").unwrap().operation = Some(dummy_op("manual", 1, false));
    registry.slots.get_mut("auth-fail").unwrap().state = AcpAuthState::Failed {
        failure: AcpAuthFailure {
            code: AcpAuthFailureCode::Authentication,
            stage: crate::AcpAuthStage::Authenticate,
            message: "auth".into(),
            retryable: true,
        },
    };
    let snapshot = AcpDefinitionsSnapshot {
        revision: 1,
        definitions,
        diagnostics: Vec::new(),
    };
    let selected = select_due_rechecks(&registry, &snapshot, now);
    assert_eq!(
        selected
            .iter()
            .map(|req| req.account_id.as_str())
            .collect::<Vec<_>>(),
        ["due-1", "due-2"]
    );

    registry.slots.get_mut("due-1").unwrap().operation = Some(dummy_op("due-1", 1, true));
    registry.slots.get_mut("due-2").unwrap().operation = Some(dummy_op("due-2", 1, true));
    assert!(select_due_rechecks(&registry, &snapshot, now).is_empty());
    assert!(next_recheck_deadline(&registry, &snapshot, now, Instant::now()).is_none());

    for id in ["due-1", "due-2", "due-3"] {
        let slot = registry.slots.get_mut(id).unwrap();
        slot.operation = None;
        slot.quota_restrictions.clear();
    }
    let now_instant = Instant::now();
    let deadline =
        next_recheck_deadline(&registry, &snapshot, now, now_instant).expect("future deadline");
    assert_eq!(
        deadline.duration_since(now_instant),
        Duration::from_secs(120)
    );
}

#[tokio::test]
async fn settings_store_roundtrip_isolates_changed_and_deleted_identities() -> Result<()> {
    use pl_studio_migration::settings::migration::load_document;
    use pl_studio_storage::settings::SettingsStore;

    let temp = tempfile::tempdir()?;
    let path = temp.path().join("settings.toml");
    let store = SettingsStore::load(path.clone(), load_document).await?;
    let kept_def = definition("kept", "agy", &["acp"], &[("HOME", "/tmp/a")]);
    let changed_def = definition("changed", "agy", &["acp"], &[("HOME", "/tmp/b")]);
    let deleted_def = definition("deleted", "agy", &["acp"], &[("HOME", "/tmp/c")]);
    let mut registry = Registry::default();
    for (id, def, reset_at) in [
        ("kept", &kept_def, 2_000),
        ("changed", &changed_def, 3_000),
        ("deleted", &deleted_def, 4_000),
    ] {
        let mut slot = slot_for(def, 1);
        slot.quota_restrictions
            .push(restriction(None, Some(reset_at)));
        slot.quota_recovery.observed_at = Some(1_000);
        slot.quota_recovery.next_attempt_at = Some(reset_at);
        registry.slots.insert(id.into(), slot);
    }
    let encoded = encode_persisted(&registry, 1_000)?;
    store.put(STORAGE_KEY, &encoded).await?;
    drop(store);

    let reopened = SettingsStore::load(path, load_document).await?;
    let raw = reopened
        .get(STORAGE_KEY)
        .expect("persisted ACP quota state");
    let parsed = parse_persisted(&raw)?;
    let mut kept_renamed = kept_def.clone();
    kept_renamed.display_name = "Renamed".into();
    let mut changed_env = changed_def.clone();
    changed_env.env.insert("HOME".into(), "/tmp/other".into());

    let by_id: BTreeMap<_, _> = parsed
        .accounts
        .into_iter()
        .map(|entry| (entry.account_id.clone(), entry))
        .collect();
    assert_eq!(
        by_id["kept"].connection_identity,
        connection_identity(&kept_renamed)
    );
    assert_ne!(
        by_id["changed"].connection_identity,
        connection_identity(&changed_env)
    );
    assert!(by_id.contains_key("deleted"));
    Ok(())
}
