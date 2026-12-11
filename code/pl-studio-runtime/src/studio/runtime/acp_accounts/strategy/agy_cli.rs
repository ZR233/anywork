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

const MAX_REPORT_BYTES: u64 = 256 * 1024;

pub(in crate::studio::runtime::acp_accounts) fn is_launch(program: &Path, args: &[String]) -> bool {
    // Only the default ACP invocation has a known equivalent CLI credential context.
    args == ["acp"]
        && program
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| {
                name.eq_ignore_ascii_case("agy") || name.eq_ignore_ascii_case("agy.exe")
            })
}

pub(in crate::studio::runtime::acp_accounts) async fn query(
    request: AcpSpawnRequest,
    executor: &pl_remote_helper::Executor,
    cancellation: &CancellationToken,
) -> AcpUsageState {
    match read_report(request, executor, cancellation).await {
        Ok(state) => state,
        Err(code) => AcpUsageState::Failed { code },
    }
}

async fn read_report(
    request: AcpSpawnRequest,
    executor: &pl_remote_helper::Executor,
    cancellation: &CancellationToken,
) -> Result<AcpUsageState, AcpUsageFailureCode> {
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

fn parse(bytes: &[u8]) -> Result<AcpUsageState, AcpUsageFailureCode> {
    use AcpUsageFailureCode::InvalidResponse;

    let report: Report = serde_json::from_slice(bytes).map_err(|_| InvalidResponse)?;
    if report.status != "SUCCESS" {
        return Err(AcpUsageFailureCode::Query);
    }
    let command = report
        .command
        .filter(|command| command.name == "usage")
        .ok_or(InvalidResponse)?;
    let groups = command
        .data
        .groups
        .into_iter()
        .map(|group| {
            if group.name.trim().is_empty() {
                return Err(InvalidResponse);
            }
            let limits = group
                .buckets
                .into_iter()
                .map(|bucket| {
                    if bucket.name.trim().is_empty() {
                        return Err(InvalidResponse);
                    }
                    let remaining = match (
                        bucket.disabled,
                        bucket.remaining_fraction,
                        bucket.remaining_amount,
                    ) {
                        (true, _, _) => AcpQuotaRemaining::Disabled,
                        (false, Some(fraction), _) if (0.0..=1.0).contains(&fraction) => {
                            AcpQuotaRemaining::Percentage {
                                value: (fraction * 100.0).round() as u8,
                            }
                        }
                        (false, None, Some(value)) => AcpQuotaRemaining::Units { value },
                        (false, None, None) => AcpQuotaRemaining::Unknown,
                        _ => return Err(InvalidResponse),
                    };
                    Ok(AcpQuotaLimit {
                        label: bucket.name,
                        remaining,
                        next_reset_at: bucket
                            .reset_time
                            .map(|time| {
                                time.parse::<jiff::Timestamp>()
                                    .map(|timestamp| timestamp.as_second())
                            })
                            .transpose()
                            .map_err(|_| InvalidResponse)?,
                    })
                })
                .collect::<Result<_, _>>()?;
            Ok(AcpQuotaGroup {
                name: group.name,
                limits,
            })
        })
        .collect::<Result<_, _>>()?;
    Ok(AcpUsageState::Ready { groups })
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let AcpUsageState::Ready { groups } = parse(output).unwrap() else {
            panic!("expected quota groups");
        };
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
            br#"{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"Group","buckets":[{"name":"Weekly","reset_time":"tomorrow"}]}]}}}"#,
        ] {
            assert_eq!(parse(invalid), Err(AcpUsageFailureCode::InvalidResponse));
        }
    }
}
