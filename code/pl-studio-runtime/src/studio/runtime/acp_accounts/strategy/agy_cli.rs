//! The CLI's machine-readable quota report is independent of ACP prompt output.
use std::path::Path;
use std::time::Duration;

use serde::Deserialize;
use tokio::io::AsyncReadExt;
use tokio_util::sync::CancellationToken;

use crate::studio::runtime::acp_worker::{
    AcpSpawnRequest, AcpWorker, PROCESS_CLEANUP_LIMIT, Reclaim,
};
use crate::{AcpQuotaGroup, AcpQuotaLimit, AcpQuotaRemaining, AcpUsageFailureCode, AcpUsageState};

use super::{BucketQuotaStatus, ParsedUsageReport};

const MAX_REPORT_BYTES: u64 = 256 * 1024;

/// Studio 启动 agy CLI 时禁用它自己的后台自动更新。
///
/// CLI 的自动更新会派生一个独立的后台更新进程；该进程在 Windows 上会获得自己的
/// 可见控制台窗口（默认终端宿主为 Windows Terminal 时就是一闪而过的黑框），而
/// Studio 只控制自己派生的那个进程，管不到这个孙进程的创建标志。CLI 读取该变量
/// 时只认 `true`，其它取值不生效。CLI 版本由用户自己的终端或 \`agy update\` 管理，
/// Studio 不代管。
pub(in crate::studio::runtime) const DISABLE_AUTO_UPDATE_ENV: (&str, &str) =
    ("AGY_CLI_DISABLE_AUTO_UPDATE", "true");

/// 已解析程序是否为 agy CLI；额度查询与后续的自动更新覆盖都只属于这个程序。
pub(in crate::studio::runtime) fn is_cli_program(program: &Path) -> bool {
    program
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| {
            name.eq_ignore_ascii_case("agy") || name.eq_ignore_ascii_case("agy.exe")
        })
}

pub(in crate::studio::runtime::acp_accounts) fn is_launch(program: &Path, args: &[String]) -> bool {
    // Only the default ACP invocation has a known equivalent CLI credential context.
    args == ["acp"] && is_cli_program(program)
}

/// 把 Studio 对 agy CLI 进程的强制环境写入冻结启动环境；同名用户配置被取代。
///
/// Windows 上环境名大小写无关，因此先按同样规则移除同名项，再写入固定取值。
pub(in crate::studio::runtime) fn apply_cli_environment(
    env: &mut std::collections::BTreeMap<std::ffi::OsString, std::ffi::OsString>,
) {
    let (key, value) = DISABLE_AUTO_UPDATE_ENV;
    #[cfg(windows)]
    env.retain(|existing, _| !existing.to_string_lossy().eq_ignore_ascii_case(key));
    env.insert(key.into(), value.into());
}

pub(in crate::studio::runtime::acp_accounts) async fn query(
    request: AcpSpawnRequest,
    executor: &pl_remote_helper::Executor,
    cancellation: &CancellationToken,
) -> ParsedUsageReport {
    match read_report(request, executor, cancellation).await {
        Ok(report) => report,
        Err(code) => ParsedUsageReport::without_evidence(AcpUsageState::Failed { code }),
    }
}

async fn read_report(
    request: AcpSpawnRequest,
    executor: &pl_remote_helper::Executor,
    cancellation: &CancellationToken,
) -> Result<ParsedUsageReport, AcpUsageFailureCode> {
    use AcpUsageFailureCode::{Query, ResourceLimit, Timeout, Transport};

    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    let mut worker = AcpWorker::spawn(request, executor, cancellation)
        .await
        .map_err(|_| Query)?;
    let collect = async {
        let (stdin, stdout) = worker.take_streams().ok_or(Transport)?;
        drop(stdin);
        let mut bytes = Vec::new();
        stdout
            .take(MAX_REPORT_BYTES + 1)
            .read_to_end(&mut bytes)
            .await
            .map_err(|_| Transport)?;
        if bytes.len() as u64 > MAX_REPORT_BYTES {
            return Err(ResourceLimit);
        }
        worker.observe_exit().await.map_err(|_| Transport)?;
        if worker.exit_success() != Some(true) {
            return Err(Query);
        }
        parse(&bytes)
    };
    let result = tokio::select! {
        biased;
        () = cancellation.cancelled() => Err(Query),
        result = tokio::time::timeout_at(deadline, collect) => result.unwrap_or(Err(Timeout)),
    };
    match tokio::time::timeout(PROCESS_CLEANUP_LIMIT, worker.reclaim()).await {
        Ok(Reclaim::Stopped) => result,
        _ => Err(Transport),
    }
}

#[derive(Deserialize)]
struct Report {
    status: String,
    command: Option<UsageCommand>,
}

#[derive(Deserialize)]
struct UsageCommand {
    name: String,
    data: UsageData,
}

#[derive(Deserialize)]
struct UsageData {
    groups: Vec<Group>,
}

#[derive(Deserialize)]
struct Group {
    name: String,
    buckets: Vec<Bucket>,
}

#[derive(Deserialize)]
struct Bucket {
    name: String,
    #[serde(default)]
    disabled: bool,
    remaining_fraction: Option<f64>,
    remaining_amount: Option<u64>,
    reset_time: Option<String>,
}

fn parse(bytes: &[u8]) -> Result<ParsedUsageReport, AcpUsageFailureCode> {
    use AcpUsageFailureCode::InvalidResponse;

    let report: Report = serde_json::from_slice(bytes).map_err(|_| InvalidResponse)?;
    if report.status != "SUCCESS" {
        return Err(AcpUsageFailureCode::Query);
    }
    let command = report
        .command
        .filter(|command| command.name == "usage")
        .ok_or(InvalidResponse)?;
    let mut groups = Vec::with_capacity(command.data.groups.len());
    let mut groups_status = Vec::with_capacity(command.data.groups.len());
    for group in command.data.groups {
        if group.name.trim().is_empty() {
            return Err(InvalidResponse);
        }
        let mut limits = Vec::with_capacity(group.buckets.len());
        let mut bucket_statuses = Vec::with_capacity(group.buckets.len());
        for bucket in group.buckets {
            if bucket.name.trim().is_empty() {
                return Err(InvalidResponse);
            }
            let next_reset_at = bucket
                .reset_time
                .map(|time| {
                    time.parse::<jiff::Timestamp>()
                        .map(|timestamp| timestamp.as_second())
                })
                .transpose()
                .map_err(|_| InvalidResponse)?;
            let (remaining, status) = match (
                bucket.disabled,
                bucket.remaining_fraction,
                bucket.remaining_amount,
            ) {
                (true, _, _) => (AcpQuotaRemaining::Disabled, BucketQuotaStatus::Disabled),
                (false, Some(fraction), amount)
                    if fraction.is_finite() && (0.0..=1.0).contains(&fraction) =>
                {
                    // Retain exact zero vs tiny positive fractions before display rounding.
                    // Contradictory zero/non-zero sibling fields stay indeterminate.
                    let status = match amount {
                        None if fraction == 0.0 => BucketQuotaStatus::Exhausted { next_reset_at },
                        None => BucketQuotaStatus::Remaining,
                        Some(0) if fraction == 0.0 => {
                            BucketQuotaStatus::Exhausted { next_reset_at }
                        }
                        Some(value) if fraction > 0.0 && value > 0 => BucketQuotaStatus::Remaining,
                        Some(_) => BucketQuotaStatus::Unknown,
                    };
                    (
                        AcpQuotaRemaining::Percentage {
                            value: (fraction * 100.0).round() as u8,
                        },
                        status,
                    )
                }
                (false, None, Some(value)) => (
                    AcpQuotaRemaining::Units { value },
                    if value == 0 {
                        BucketQuotaStatus::Exhausted { next_reset_at }
                    } else {
                        BucketQuotaStatus::Remaining
                    },
                ),
                (false, None, None) => (AcpQuotaRemaining::Unknown, BucketQuotaStatus::Unknown),
                _ => return Err(InvalidResponse),
            };
            limits.push(AcpQuotaLimit {
                label: bucket.name,
                remaining,
                next_reset_at,
            });
            bucket_statuses.push(status);
        }
        groups.push(AcpQuotaGroup {
            name: group.name,
            limits,
        });
        groups_status.push(bucket_statuses);
    }
    Ok(ParsedUsageReport::with_evidence(
        AcpUsageState::Ready { groups },
        groups_status,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_only_the_cli_program_and_forces_auto_update_off() {
        for program in ["agy", "agy.exe", "/usr/local/bin/agy", "tools/agy.exe"] {
            assert!(is_cli_program(Path::new(program)), "{program}");
        }
        for program in [
            "agy_acp_server",
            "agy_acp_server.exe",
            "agy_acp_server.par",
            "npm-agy",
            "agy-wrapper.exe",
        ] {
            assert!(!is_cli_program(Path::new(program)), "{program}");
        }

        // 配额查询与连接都在同一份冻结环境上追加固定取值；同名用户配置被取代。
        let mut env = std::collections::BTreeMap::from([
            (
                std::ffi::OsString::from("PATH"),
                std::ffi::OsString::from("/opt/bin"),
            ),
            (
                std::ffi::OsString::from(DISABLE_AUTO_UPDATE_ENV.0),
                std::ffi::OsString::from("false"),
            ),
        ]);
        apply_cli_environment(&mut env);
        assert_eq!(
            env.get(std::ffi::OsStr::new(DISABLE_AUTO_UPDATE_ENV.0)),
            Some(&std::ffi::OsString::from(DISABLE_AUTO_UPDATE_ENV.1))
        );
        assert_eq!(
            env.get(std::ffi::OsStr::new("PATH")),
            Some(&std::ffi::OsString::from("/opt/bin"))
        );
        assert_eq!(env.len(), 2);
    }

    #[test]
    fn reads_structured_quota_instead_of_display_text() {
        let output = br#"{
          "status":"SUCCESS", "response":"display text",
          "command":{"name":"usage","data":{"groups":[
            {"name":"Gemini Models","buckets":[
              {"name":"Weekly Limit Remaining","remaining_fraction":0.0551,"reset_time":"2026-12-13T00:22:16Z"},
              {"name":"Five Hour Limit Remaining","remaining_fraction":0}
            ]},
            {"name":"Claude and GPT models","buckets":[
              {"name":"Weekly Limit Remaining","remaining_fraction":1},
              {"name":"Five Hour Limit Remaining"},
              {"name":"Included requests","remaining_amount":12},
              {"name":"Additional requests","disabled":true}
            ]}
          ]}}}
        "#;
        let parsed = parse(output).unwrap();
        let AcpUsageState::Ready { groups } = &parsed.state else {
            panic!("expected quota groups");
        };
        assert_eq!(
            parsed.verdict_at(1_797_000_000),
            Some(super::super::QuotaReportVerdict::HasRemaining)
        );
        assert_eq!(
            groups
                .iter()
                .map(|group| group.name.as_str())
                .collect::<Vec<_>>(),
            ["Gemini Models", "Claude and GPT models"]
        );
        assert_eq!(
            groups[0].limits[0],
            AcpQuotaLimit {
                label: "Weekly Limit Remaining".into(),
                remaining: AcpQuotaRemaining::Percentage { value: 6 },
                next_reset_at: Some(1_797_121_336),
            }
        );
        assert_eq!(
            groups[0].limits[1].remaining,
            AcpQuotaRemaining::Percentage { value: 0 }
        );
        assert_eq!(
            groups[1].limits[0].remaining,
            AcpQuotaRemaining::Percentage { value: 100 }
        );
        assert_eq!(groups[1].limits[0].next_reset_at, None);
        assert_eq!(groups[1].limits[1].remaining, AcpQuotaRemaining::Unknown);
        assert_eq!(
            groups[1].limits[2].remaining,
            AcpQuotaRemaining::Units { value: 12 }
        );
        assert_eq!(groups[1].limits[3].remaining, AcpQuotaRemaining::Disabled);
    }

    #[test]
    fn distinguishes_failed_query_from_invalid_quota() {
        assert_eq!(
            parse(br#"{"status":"ERROR"}"#),
            Err(AcpUsageFailureCode::Query)
        );
        for invalid in [
            br#"{"status":"SUCCESS","response":"text only"}"#.as_slice(),
            br#"{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"Group","buckets":[{"name":"Weekly","remaining_fraction":1.2}]}]}}}"#,
            br#"{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"Group","buckets":[{"name":"Weekly","remaining_fraction":-0.01}]}]}}}"#,
            br#"{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"Group","buckets":[{"name":"Weekly","reset_time":"tomorrow"}]}]}}}"#,
        ] {
            assert_eq!(parse(invalid), Err(AcpUsageFailureCode::InvalidResponse));
        }
    }

    #[test]
    fn distinguishes_true_zero_from_display_rounding_contradictions_and_disabled() {
        use super::super::QuotaReportVerdict;

        // 0.004 rounds to 0% for display but must not trigger exhaustion.
        let rounded_zero = br#"{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"Gemini Models","buckets":[{"name":"Weekly","remaining_fraction":0.004,"reset_time":"2026-12-13T00:22:16Z"}]}]}}}"#;
        let parsed = parse(rounded_zero).unwrap();
        assert_eq!(
            parsed.state,
            AcpUsageState::Ready {
                groups: vec![AcpQuotaGroup {
                    name: "Gemini Models".into(),
                    limits: vec![AcpQuotaLimit {
                        label: "Weekly".into(),
                        remaining: AcpQuotaRemaining::Percentage { value: 0 },
                        next_reset_at: Some(1_797_121_336),
                    }],
                }],
            }
        );
        assert_eq!(
            parsed.verdict_at(1_797_000_000),
            Some(QuotaReportVerdict::HasRemaining)
        );

        let exact_zero = br#"{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"Gemini Models","buckets":[{"name":"Weekly","remaining_fraction":0.0,"reset_time":"2026-12-13T00:22:16Z"}]},{"name":"Legacy","buckets":[{"name":"Old","disabled":true,"remaining_fraction":0.0}]}]}}}"#;
        assert_eq!(
            parse(exact_zero).unwrap().verdict_at(1_797_000_000),
            Some(QuotaReportVerdict::AllExhausted {
                next_reset_at: Some(1_797_121_336)
            })
        );

        let zero_units = br#"{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"Gemini Models","buckets":[{"name":"Credits","remaining_amount":0}]}]}}}"#;
        assert_eq!(
            parse(zero_units).unwrap().verdict_at(1_797_000_000),
            Some(QuotaReportVerdict::AllExhausted {
                next_reset_at: None
            })
        );

        let contradictory = br#"{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"Gemini Models","buckets":[{"name":"Credits","remaining_fraction":0.0,"remaining_amount":5}]}]}}}"#;
        assert_eq!(
            parse(contradictory).unwrap().verdict_at(1_797_000_000),
            Some(QuotaReportVerdict::Indeterminate)
        );

        let null_unknown = br#"{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"Gemini Models","buckets":[{"name":"Weekly","remaining_fraction":null,"remaining_amount":null}]}]}}}"#;
        assert_eq!(
            parse(null_unknown).unwrap().verdict_at(1_797_000_000),
            Some(QuotaReportVerdict::Indeterminate)
        );

        let disabled_only = br#"{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"Gemini Models","buckets":[{"name":"Weekly","disabled":true,"remaining_fraction":0.0}]}]}}}"#;
        assert_eq!(
            parse(disabled_only).unwrap().verdict_at(1_797_000_000),
            Some(QuotaReportVerdict::Indeterminate)
        );
    }
}
