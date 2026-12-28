//! Upgrade-time conversion of historical account usage.
use super::history;
use anyhow::{Result, ensure};

pub use pl_studio_storage::settings::payload::*;

/// Converts a historical value of [`KEY`] into the current payload.
///
/// * No embedded `formatVersion`: the frozen v2 snapshot tree validates the input and
///   its business revision/time survive, while the exact original bytes move to
///   `legacyUnbound`. No current observation is constructed; nothing is claimed as a
///   success for today's credentials.
/// * `formatVersion = 3`: the frozen v3 cache tree validates the input, then converts
///   into the current payload through the explicit `TryFrom` bridge, dropping the
///   embedded version header.
/// * Unknown versions, malformed JSON and identity conflicts fail the whole
///   candidate; callers never persist a partial conversion.
pub fn migrate_legacy(raw: &str) -> Result<AccountUsageSettingPayload> {
    let probe: history::FormatVersionProbe = serde_json::from_str(raw)?;
    match probe.format_version {
        None => {
            let snapshot: history::SnapshotV2 = serde_json::from_str(raw)?;
            let (revision, updated_at) = snapshot.revision_and_updated_at();
            Ok(AccountUsageSettingPayload {
                revision,
                updated_at,
                accounts: Vec::new(),
                legacy_unbound: Some(raw.to_owned()),
            })
        }
        Some(version) => {
            ensure!(
                version == 3,
                "unsupported account usage cache format version {version}"
            );
            let cache: history::CacheV3 = serde_json::from_str(raw)?;
            AccountUsageSettingPayload::try_from(cache)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pl_studio_protocol::{AccountUsageObservation, AccountUsagePhase};

    const LEGACY_V2: &str = r#"{"state":{"kind":"ready","data":{"revision":19,"updatedAt":22,"lastCheckedAt":22,"value":{"configFingerprint":"legacy-inputs","usages":[{"accountId":"legacy-balance","revision":9,"updatedAt":22,"lastOperationId":"legacy-check","state":{"kind":"ready","data":{"data":{"kind":"deepSeekBalance","data":{"is_available":true,"balances":[{"currency":"USD","total_balance":"1.000001","granted_balance":"0.000001","topped_up_balance":"1.000000"},{"currency":"CNY","total_balance":"7.25","granted_balance":"2.00","topped_up_balance":"5.25"}]}}}}}]}}}}"#;

    fn observation(account_id: &str) -> AccountUsageObservation {
        AccountUsageObservation {
            account_id: account_id.to_owned(),
            query_revision: 2,
            revision: 3,
            phase: AccountUsagePhase::Succeeded,
            operation_id: None,
            checked_at: Some(76),
            failure: None,
            last_good: None,
            quota_restrictions: Vec::new(),
        }
    }

    #[test]
    fn legacy_v2_snapshot_keeps_bytes_and_business_revision() {
        for (raw, revision, updated_at) in [
            (LEGACY_V2, 19, 22),
            (
                r#"{"state":{"kind":"loading","data":{"revision":4,"operation":"check","operationId":"op-9","startedAt":33}}}"#,
                4,
                33,
            ),
            (
                r#"{"state":{"kind":"stopped","data":{"revision":6,"stoppedAt":88}}}"#,
                6,
                88,
            ),
        ] {
            let payload = migrate_legacy(raw).expect("frozen v2 snapshot migrates");
            assert_eq!(payload.revision, revision);
            assert_eq!(payload.updated_at, updated_at);
            assert!(payload.accounts.is_empty());
            assert_eq!(payload.legacy_unbound.as_deref(), Some(raw));
        }
    }

    #[test]
    fn legacy_v3_cache_drops_version_and_keeps_bound_accounts() {
        // Historical writers always emitted `legacyUnbound`, including null.
        let raw = r#"{"formatVersion":3,"revision":5,"updatedAt":77,"accounts":[{"queryIdentity":"identity-a","observation":{"accountId":"acct-1","queryRevision":2,"revision":3,"phase":"succeeded","operationId":null,"checkedAt":76,"failure":null,"lastGood":{"checkedAt":76,"value":{"kind":"balance","available":true,"balances":[{"currency":"USD","total":"1.0","granted":"0.25","toppedUp":"0.75"}]}}}}],"legacyUnbound":null}"#;
        let payload = migrate_legacy(raw).expect("frozen v3 cache validates");
        assert_eq!(payload.revision, 5);
        assert_eq!(payload.updated_at, 77);
        assert_eq!(payload.legacy_unbound, None);
        let binding = payload.accounts.first().expect("bound account survives");
        assert_eq!(binding.query_identity, "identity-a");
        assert_eq!(binding.observation.account_id, "acct-1");
        let encoded = serde_json::to_string(&payload).expect("current payload encodes");
        let reparsed = parse_current(&encoded).expect("current payload round-trips");
        assert_eq!(reparsed, payload);
    }

    #[test]
    fn unknown_or_malformed_versions_and_bad_json_fail_the_candidate() {
        for raw in [
            r#"{"formatVersion":999,"futurePayload":"preserve exactly"}"#,
            r#"{"formatVersion":"3"}"#,
            r#"{"formatVersion":3.5}"#,
            r#"{"formatVersion":null}"#,
            "invalid json",
            r#"{"configFingerprint":"missing the state envelope"}"#,
        ] {
            assert!(
                migrate_legacy(raw).is_err(),
                "candidate must fail completely: {raw}"
            );
        }
    }

    #[test]
    fn explicit_invalid_version_never_falls_back_to_a_valid_unversioned_snapshot() {
        for version in ["null", "\"3\"", "3.0", "-1", "0", "999"] {
            let raw = format!("{{\"formatVersion\":{version},{}", &LEGACY_V2[1..]);
            assert!(
                migrate_legacy(&raw).is_err(),
                "a present invalid header cannot select the unversioned import: {version}"
            );
        }
    }

    #[test]
    fn duplicate_or_invalid_identities_fail_current_parse() {
        let binding = AccountUsageSettingBinding {
            query_identity: "identity-a".to_owned(),
            observation: observation("acct-1"),
            quota_recovery: Vec::new(),
        };
        let duplicated = AccountUsageSettingPayload {
            revision: 4,
            updated_at: 5,
            accounts: vec![binding.clone(), binding],
            legacy_unbound: None,
        };
        let raw = serde_json::to_string(&duplicated).expect("payload encodes");
        assert!(parse_current(&raw).is_err(), "identity conflict must fail");

        let blank = AccountUsageSettingPayload {
            revision: 4,
            updated_at: 5,
            accounts: vec![AccountUsageSettingBinding {
                query_identity: "identity-a".to_owned(),
                observation: observation("   "),
                quota_recovery: Vec::new(),
            }],
            legacy_unbound: None,
        };
        let raw = serde_json::to_string(&blank).expect("payload encodes");
        assert!(parse_current(&raw).is_err(), "blank account id must fail");
    }

    #[test]
    fn current_parse_accepts_missing_quota_fields_and_rejects_invalid_recovery_metadata() {
        let without_quota = r#"{"revision":2,"updatedAt":10,"accounts":[{"queryIdentity":"id-a","observation":{"accountId":"acct-1","queryRevision":1,"revision":2,"phase":"succeeded","operationId":null,"checkedAt":10,"failure":null,"lastGood":null}}]}"#;
        let parsed = parse_current(without_quota).expect("old v2 payload stays compatible");
        assert!(parsed.accounts[0].observation.quota_restrictions.is_empty());
        assert!(parsed.accounts[0].quota_recovery.is_empty());

        for invalid in [
            r#"{"revision":2,"updatedAt":10,"accounts":[{"queryIdentity":"id-a","observation":{"accountId":"acct-1","queryRevision":1,"revision":2,"phase":"succeeded","operationId":null,"checkedAt":10,"failure":null,"lastGood":null,"quotaRestrictions":[{"reason":"exhausted","modelId":"   ","nextCheckAt":null,"pendingVerification":false}]}}]}"#,
            r#"{"revision":2,"updatedAt":10,"accounts":[{"queryIdentity":"id-a","observation":{"accountId":"acct-1","queryRevision":1,"revision":2,"phase":"succeeded","operationId":null,"checkedAt":10,"failure":null,"lastGood":null,"quotaRestrictions":[]},"quotaRecovery":[{"scopeKey":"balance","source":"query","observedAt":10}]}]}"#,
            r#"{"revision":2,"updatedAt":10,"accounts":[{"queryIdentity":"id-a","observation":{"accountId":"acct-1","queryRevision":1,"revision":2,"phase":"succeeded","operationId":null,"checkedAt":10,"failure":null,"lastGood":null,"quotaRestrictions":[{"reason":"exhausted","modelId":null,"nextCheckAt":null,"pendingVerification":false},{"reason":"expired","modelId":null,"nextCheckAt":null,"pendingVerification":false}]},"quotaRecovery":[{"scopeKey":"dup","source":"query","observedAt":10},{"scopeKey":"dup","source":"modelCall","observedAt":10}]}]}"#,
        ] {
            assert!(parse_current(invalid).is_err(), "must reject: {invalid}");
        }
    }
}
