//! Current `observed:accountUsage:v2` payload read/write.
//!
//! Historical value formats are converted only at the Settings schema migration
//! boundary (`store::settings::payload`); this module never dispatches on an embedded
//! version and never writes one. Loading binds the retained private query identities to
//! the current configuration: same-identity observations survive restarts, crashed
//! querying states recover as retryable cancellations, and mismatched identities reset
//! instead of claiming a last-good for today's credentials.

use std::collections::BTreeMap;

use crate::{AccountUsageFailure, AccountUsageFailureCode, AccountUsagePhase};
use anyhow::{Result, anyhow, bail};
use pl_model::config::{AccountConfig, AccountId};
use sha2::{Digest, Sha256};

use super::restrictions::{self, RestrictionRecord};
use super::{UsageState, unchecked};
use crate::studio::store::settings::payload::{
    AccountUsageSettingBinding, AccountUsageSettingPayload, parse_current,
};

#[derive(Debug, thiserror::Error)]
#[error("account usage setting value is not the current payload; original record preserved")]
pub(crate) struct AccountUsageCacheMigrationError {
    #[source]
    source: anyhow::Error,
}

pub(super) fn query_identity(id: &AccountId, account: &AccountConfig) -> String {
    let mut hash = Sha256::new();
    // Length-prefix each input so concatenation cannot alias another query. The digest is private
    // persistence metadata, never a public query revision, account summary, log, or API response.
    for input in [
        id.as_str(),
        account.protocol.as_str(),
        account.template_id().map_or("", |id| id.as_str()),
        &account.base_url,
        account.resolved_bearer_token().as_deref().unwrap_or(""),
    ] {
        hash.update((input.len() as u64).to_le_bytes());
        hash.update(input.as_bytes());
    }
    if let Some(headers) = &account.http_headers {
        for (key, value) in headers {
            for input in [key, value] {
                hash.update((input.len() as u64).to_le_bytes());
                hash.update(input.as_bytes());
            }
        }
    }
    if account.uses_chatgpt_subscription() {
        // A capability transition invalidates all previous subscription quota snapshots.
        hash.update(b"chatgpt-usage-unsupported");
        if let Some(info) = &account.chatgpt_account {
            // Only appended inside the ChatGPT branch so existing API-key cache hashes stay intact.
            for input in [
                info.issuer.as_str(),
                info.subject.as_str(),
                info.issued_client_id.as_str(),
            ] {
                hash.update((input.len() as u64).to_le_bytes());
                hash.update(input.as_bytes());
            }
        }
    }
    hex::encode(hash.finalize())
}

/// Restores in-memory usage state from the current payload.
///
/// Accounts missing from the current configuration (or without a query revision) are
/// skipped here; that is business eviction driven by the configuration observer, never a
/// schema decision, and the persisted payload itself is only rewritten by the next
/// successful business commit.
pub(super) fn load(
    raw: &str,
    accounts: &BTreeMap<AccountId, AccountConfig>,
    query_revision: impl Fn(&AccountId) -> Option<u64>,
    now: i64,
) -> Result<UsageState> {
    let payload = parse(raw)?;
    let mut state = UsageState {
        revision: payload.revision,
        updated_at: payload.updated_at,
        accounts: BTreeMap::new(),
        query_identities: BTreeMap::new(),
        restrictions: BTreeMap::new(),
        last_committed_query_order: BTreeMap::new(),
        quota_seq: 0,
        query_order: 0,
        legacy_unbound: payload.legacy_unbound,
    };
    for binding in payload.accounts {
        let id = AccountId::new(&binding.observation.account_id)?;
        let Some(account) = accounts.get(&id) else {
            continue;
        };
        let Some(revision) = query_revision(&id) else {
            continue;
        };
        let identity = query_identity(&id, account);
        let (mut observation, records) = if identity == binding.query_identity {
            let mut obs = binding.observation;
            let mut records = restrictions::rehydrate_records(&obs, &binding.quota_recovery, now);
            restrictions::sync_observation(&mut obs, &mut records);
            (obs, records)
        } else {
            (unchecked(&id, revision), Vec::new())
        };
        observation.query_revision = revision;
        if account.uses_chatgpt_subscription() {
            observation.phase = AccountUsagePhase::Unsupported;
            observation.last_good = None;
            observation.failure = None;
            // Retain identity-matched quota restrictions even though usage queries are unsupported.
        }
        if observation.phase == AccountUsagePhase::Querying {
            observation.phase = AccountUsagePhase::Failed;
            observation.failure = Some(AccountUsageFailure {
                code: AccountUsageFailureCode::Cancelled,
                retryable: true,
            });
            observation.revision = observation.revision.saturating_add(1);
        }
        if state.accounts.insert(id.clone(), observation).is_some() {
            bail!("duplicate account usage cache identity");
        }
        if !records.is_empty() {
            state.restrictions.insert(id.clone(), records);
        }
        state.query_identities.insert(id, identity);
    }
    Ok(state)
}

pub(super) fn encode(state: &UsageState) -> Result<String> {
    let mut accounts = Vec::with_capacity(state.accounts.len());
    for (id, observation) in &state.accounts {
        let identity = state
            .query_identities
            .get(id)
            .ok_or_else(|| anyhow!("account usage query binding is missing"))?;
        let mut observation = observation.clone();
        let quota_recovery = if let Some(records) = state.restrictions.get(id)
            && !records.is_empty()
        {
            let mut ordered = records.clone();
            restrictions::sync_observation(&mut observation, &mut ordered);
            ordered
                .iter()
                .map(RestrictionRecord::to_recovery_state)
                .collect()
        } else {
            observation.quota_restrictions.clear();
            Vec::new()
        };
        accounts.push(AccountUsageSettingBinding {
            query_identity: identity.clone(),
            observation,
            quota_recovery,
        });
    }
    Ok(serde_json::to_string(&AccountUsageSettingPayload {
        revision: state.revision,
        updated_at: state.updated_at,
        accounts,
        legacy_unbound: state.legacy_unbound.clone(),
    })?)
}

fn parse(raw: &str) -> Result<AccountUsageSettingPayload> {
    parse_current(raw)
        .map_err(|source| anyhow::Error::new(AccountUsageCacheMigrationError { source }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        AccountQuotaRestriction, AccountQuotaRestrictionReason, AccountUsageObservation,
        ChatGptAccountInfo,
    };
    use pl_studio_storage::settings::payload::{
        AccountQuotaRecoveryState, AccountQuotaRestrictionSource,
    };

    #[test]
    fn switching_to_chatgpt_cannot_restore_a_previous_quota_snapshot() {
        let (id, mut account, revision) = environment();
        let binding = AccountUsageSettingBinding {
            query_identity: query_identity(&id, &account),
            observation: observation(id.as_str(), AccountUsagePhase::Succeeded),
            quota_recovery: Vec::new(),
        };
        account.authentication = crate::AccountAuthenticationMethod::ChatGpt;
        let payload = AccountUsageSettingPayload {
            revision: 1,
            updated_at: 2,
            accounts: vec![binding],
            legacy_unbound: None,
        };
        let accounts = BTreeMap::from([(id.clone(), account)]);
        let raw = serde_json::to_string(&payload).unwrap();
        let state = load(&raw, &accounts, |_| Some(revision), 1_000).unwrap();
        assert_eq!(state.accounts[&id].phase, AccountUsagePhase::Unsupported);
        assert!(state.accounts[&id].last_good.is_none());
    }

    #[test]
    fn chatgpt_preserves_same_account_restrictions_and_isolates_different_subjects() {
        let (id, mut account, revision) = environment();
        account.authentication = crate::AccountAuthenticationMethod::ChatGpt;
        account.chatgpt_account = Some(ChatGptAccountInfo {
            issuer: "https://issuer.example".into(),
            subject: "subject-a".into(),
            issued_client_id: "client-1".into(),
            email: None,
            granted_scopes: Vec::new(),
        });
        let mut obs = observation(id.as_str(), AccountUsagePhase::Unsupported);
        obs.quota_restrictions = vec![AccountQuotaRestriction {
            reason: AccountQuotaRestrictionReason::Expired,
            model_id: None,
            next_check_at: Some(2_000),
            pending_verification: false,
        }];
        let payload = AccountUsageSettingPayload {
            revision: 3,
            updated_at: 100,
            accounts: vec![AccountUsageSettingBinding {
                query_identity: query_identity(&id, &account),
                observation: obs,
                quota_recovery: vec![AccountQuotaRecoveryState {
                    scope_key: "call:account:expired".into(),
                    source: AccountQuotaRestrictionSource::ModelCall,
                    observed_at: 99,
                    reset_at: Some(2_000),
                    backoff_attempts: 2,
                }],
            }],
            legacy_unbound: None,
        };
        let raw = serde_json::to_string(&payload).unwrap();
        let same = BTreeMap::from([(id.clone(), account.clone())]);
        let restored = load(&raw, &same, |_| Some(revision), 1_000).unwrap();
        assert_eq!(restored.accounts[&id].phase, AccountUsagePhase::Unsupported);
        assert!(restored.accounts[&id].last_good.is_none());
        assert_eq!(restored.accounts[&id].quota_restrictions.len(), 1);
        assert_eq!(restored.restrictions[&id][0].backoff_attempts, 2);

        account.chatgpt_account.as_mut().unwrap().subject = "subject-b".into();
        let other = BTreeMap::from([(id.clone(), account)]);
        let isolated = load(&raw, &other, |_| Some(revision), 1_000).unwrap();
        assert!(isolated.accounts[&id].quota_restrictions.is_empty());
        assert!(!isolated.restrictions.contains_key(&id));
    }

    fn environment() -> (AccountId, AccountConfig, u64) {
        (
            AccountId::new("acct-1").expect("valid id"),
            AccountConfig::deepseek_template(),
            7,
        )
    }

    fn observation(account_id: &str, phase: AccountUsagePhase) -> AccountUsageObservation {
        AccountUsageObservation {
            account_id: account_id.to_owned(),
            query_revision: 2,
            revision: 3,
            phase,
            operation_id: None,
            checked_at: Some(76),
            failure: None,
            last_good: None,
            quota_restrictions: Vec::new(),
        }
    }

    #[test]
    fn same_identity_restores_the_last_observation() {
        let (id, account, revision) = environment();
        let accounts = BTreeMap::from([(id.clone(), account)]);
        let revisions = BTreeMap::from([(id.clone(), revision)]);
        let payload = AccountUsageSettingPayload {
            revision: 11,
            updated_at: 77,
            accounts: vec![AccountUsageSettingBinding {
                query_identity: query_identity(&id, &accounts[&id]),
                observation: observation("acct-1", AccountUsagePhase::Succeeded),
                quota_recovery: Vec::new(),
            }],
            legacy_unbound: Some("legacy bytes".to_owned()),
        };
        let raw = serde_json::to_string(&payload).expect("payload encodes");
        let state = load(
            &raw,
            &accounts,
            |probe| revisions.get(probe).copied(),
            1_000,
        )
        .expect("current payload loads");
        assert_eq!(state.revision, 11);
        assert_eq!(state.updated_at, 77);
        assert_eq!(state.legacy_unbound.as_deref(), Some("legacy bytes"));
        let restored = state.accounts.get(&id).expect("bound account survives");
        assert_eq!(restored.query_revision, revision);
        assert_eq!(restored.revision, 3);
        assert_eq!(restored.phase, AccountUsagePhase::Succeeded);
        assert_eq!(
            state.query_identities.get(&id),
            Some(&query_identity(&id, &accounts[&id]))
        );
    }

    #[test]
    fn mismatched_identity_resets_instead_of_claiming_last_good() {
        let (id, account, revision) = environment();
        let accounts = BTreeMap::from([(id.clone(), account)]);
        let revisions = BTreeMap::from([(id.clone(), revision)]);
        let payload = AccountUsageSettingPayload {
            revision: 11,
            updated_at: 77,
            accounts: vec![AccountUsageSettingBinding {
                query_identity: "stale-identity".to_owned(),
                observation: observation("acct-1", AccountUsagePhase::Succeeded),
                quota_recovery: Vec::new(),
            }],
            legacy_unbound: None,
        };
        let raw = serde_json::to_string(&payload).expect("payload encodes");
        let state = load(
            &raw,
            &accounts,
            |probe| revisions.get(probe).copied(),
            1_000,
        )
        .expect("current payload loads");
        let restored = state.accounts.get(&id).expect("account stays tracked");
        assert_eq!(restored.phase, AccountUsagePhase::Unchecked);
        assert_eq!(restored.query_revision, revision);
        assert_eq!(restored.revision, 0);
        assert!(restored.last_good.is_none());
    }

    #[test]
    fn crashed_querying_recovers_as_retryable_cancellation() {
        let (id, account, revision) = environment();
        let accounts = BTreeMap::from([(id.clone(), account)]);
        let revisions = BTreeMap::from([(id.clone(), revision)]);
        let payload = AccountUsageSettingPayload {
            revision: 11,
            updated_at: 77,
            accounts: vec![AccountUsageSettingBinding {
                query_identity: query_identity(&id, &accounts[&id]),
                observation: observation("acct-1", AccountUsagePhase::Querying),
                quota_recovery: Vec::new(),
            }],
            legacy_unbound: None,
        };
        let raw = serde_json::to_string(&payload).expect("payload encodes");
        let state = load(
            &raw,
            &accounts,
            |probe| revisions.get(probe).copied(),
            1_000,
        )
        .expect("current payload loads");
        let restored = state.accounts.get(&id).expect("bound account survives");
        assert_eq!(restored.phase, AccountUsagePhase::Failed);
        let failure = restored
            .failure
            .as_ref()
            .expect("cancellation is observable");
        assert_eq!(failure.code, AccountUsageFailureCode::Cancelled);
        assert!(failure.retryable);
        assert_eq!(restored.revision, 4);
    }

    #[test]
    fn accounts_without_current_configuration_are_business_evicted() {
        let (id, account, revision) = environment();
        let accounts = BTreeMap::from([(id.clone(), account)]);
        let revisions = BTreeMap::from([(id.clone(), revision)]);
        let payload = AccountUsageSettingPayload {
            revision: 11,
            updated_at: 77,
            accounts: vec![
                AccountUsageSettingBinding {
                    query_identity: query_identity(&id, &accounts[&id]),
                    observation: observation("acct-1", AccountUsagePhase::Succeeded),
                    quota_recovery: Vec::new(),
                },
                AccountUsageSettingBinding {
                    query_identity: "identity-gone".to_owned(),
                    observation: observation("acct-gone", AccountUsagePhase::Succeeded),
                    quota_recovery: Vec::new(),
                },
                AccountUsageSettingBinding {
                    query_identity: "identity-stale".to_owned(),
                    observation: observation("acct-stale", AccountUsagePhase::Succeeded),
                    quota_recovery: Vec::new(),
                },
            ],
            legacy_unbound: None,
        };
        let raw = serde_json::to_string(&payload).expect("payload encodes");
        let state = load(
            &raw,
            &accounts,
            |probe| {
                (probe.as_str() != "acct-stale")
                    .then(|| revisions.get(probe).copied())
                    .flatten()
            },
            1_000,
        )
        .expect("current payload loads");
        assert_eq!(state.accounts.len(), 1);
        assert!(state.accounts.contains_key(&id));
    }

    #[test]
    fn legacy_shapes_and_duplicate_identities_fail_the_load() {
        let (id, account, _) = environment();
        let accounts = BTreeMap::from([(id, account)]);
        for raw in [
            r#"{"formatVersion":3,"revision":1,"updatedAt":2,"accounts":[]}"#,
            r#"{"formatVersion":999}"#,
            "invalid json",
        ] {
            let error = match load(raw, &accounts, |_| None, 1_000) {
                Ok(_) => panic!("only the current payload is accepted"),
                Err(error) => error,
            };
            assert!(
                error
                    .chain()
                    .any(|cause| cause.is::<AccountUsageCacheMigrationError>()),
                "expected the typed payload error, got: {error:#}"
            );
        }
        let (id, account, revision) = environment();
        let accounts = BTreeMap::from([(id.clone(), account.clone())]);
        let duplicate = AccountUsageSettingPayload {
            revision: 1,
            updated_at: 2,
            accounts: vec![
                AccountUsageSettingBinding {
                    query_identity: query_identity(&id, &account),
                    observation: observation(id.as_str(), AccountUsagePhase::Succeeded),
                    quota_recovery: Vec::new(),
                },
                AccountUsageSettingBinding {
                    query_identity: query_identity(&id, &account),
                    observation: observation(id.as_str(), AccountUsagePhase::Succeeded),
                    quota_recovery: Vec::new(),
                },
            ],
            legacy_unbound: None,
        };
        let error = match load(
            &serde_json::to_string(&duplicate).unwrap(),
            &accounts,
            |probe| (probe.as_str() == id.as_str()).then_some(revision),
            1_000,
        ) {
            Ok(_) => panic!("duplicate account identity must be rejected"),
            Err(error) => error,
        };
        assert!(
            error.chain().any(|cause| cause
                .to_string()
                .contains("duplicate account usage cache identity")),
            "{error:#}"
        );
    }

    #[test]
    fn encode_round_trips_the_current_payload() {
        let (id, account, _) = environment();
        let identity = query_identity(&id, &account);
        let record = RestrictionRecord {
            scope_key: "zhipu:fiveHour".into(),
            source: AccountQuotaRestrictionSource::Query,
            reason: AccountQuotaRestrictionReason::Exhausted,
            model_id: None,
            reset_at: Some(1_800),
            next_check_at: Some(1_800),
            pending_verification: false,
            observed_at: 1_200,
            backoff_attempts: 1,
            updated_seq: 9,
        };
        let mut obs = observation("acct-1", AccountUsagePhase::Succeeded);
        let mut records = vec![record.clone()];
        restrictions::sync_observation(&mut obs, &mut records);
        let mut state = UsageState {
            revision: 12,
            updated_at: 78,
            accounts: BTreeMap::from([(id.clone(), obs)]),
            query_identities: BTreeMap::from([(id.clone(), identity.clone())]),
            restrictions: BTreeMap::from([(id.clone(), records)]),
            last_committed_query_order: BTreeMap::new(),
            quota_seq: 9,
            query_order: 0,
            legacy_unbound: None,
        };
        let raw = encode(&state).expect("state encodes");
        let reparsed = parse_current(&raw).expect("encoded value is a current payload");
        assert_eq!(reparsed.revision, 12);
        assert_eq!(reparsed.updated_at, 78);
        assert_eq!(reparsed.accounts.len(), 1);
        assert_eq!(reparsed.accounts[0].query_identity, identity);
        assert_eq!(
            reparsed.accounts[0].observation.quota_restrictions,
            vec![record.to_wire()]
        );
        assert_eq!(
            reparsed.accounts[0].quota_recovery,
            vec![record.to_recovery_state()]
        );

        state.query_identities.clear();
        assert!(
            encode(&state).is_err(),
            "unbound accounts cannot be persisted"
        );
    }

    #[test]
    fn legacy_cache_without_quota_fields_rehydrates_and_mismatch_drops_restrictions() {
        let (id, mut account, revision) = environment();
        let old_identity = query_identity(&id, &account);
        let raw = format!(
            r#"{{"revision":4,"updatedAt":50,"accounts":[{{"queryIdentity":"{old_identity}","observation":{{"accountId":"acct-1","queryRevision":2,"revision":3,"phase":"succeeded","operationId":null,"checkedAt":49,"failure":null,"lastGood":null}}}}]}}"#
        );
        let accounts = BTreeMap::from([(id.clone(), account.clone())]);
        let loaded = load(&raw, &accounts, |_| Some(revision), 100).unwrap();
        assert!(loaded.accounts[&id].quota_restrictions.is_empty());
        assert!(loaded.restrictions.is_empty());

        let with_restriction_only = format!(
            r#"{{"revision":4,"updatedAt":50,"accounts":[{{"queryIdentity":"{old_identity}","observation":{{"accountId":"acct-1","queryRevision":2,"revision":3,"phase":"succeeded","operationId":null,"checkedAt":49,"failure":null,"lastGood":null,"quotaRestrictions":[{{"reason":"insufficientBalance","modelId":null,"nextCheckAt":200,"pendingVerification":false}}]}}}}]}}"#
        );
        let restored = load(&with_restriction_only, &accounts, |_| Some(revision), 100).unwrap();
        assert_eq!(restored.accounts[&id].quota_restrictions.len(), 1);
        assert_eq!(restored.restrictions[&id][0].observed_at, 49);
        assert_eq!(
            restored.restrictions[&id][0].source,
            AccountQuotaRestrictionSource::ModelCall
        );

        account.bearer_token = Some("rotated-token".into());
        let rotated = BTreeMap::from([(id.clone(), account)]);
        let dropped = load(&with_restriction_only, &rotated, |_| Some(revision), 100).unwrap();
        assert!(dropped.accounts[&id].quota_restrictions.is_empty());
        assert!(!dropped.restrictions.contains_key(&id));
    }
}
