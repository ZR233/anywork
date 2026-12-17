use crate::config::{parser, HubConfig};
use crate::error::DispatchError;

/// Translates legacy v1 flat `key=value` defaults into a standard `[global]` config document.
pub fn parse_legacy_v1(raw: &str) -> Result<HubConfig, DispatchError> {
    let mut normalized = String::from("[global]\n");
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("default_") {
            normalized.push_str(rest);
            normalized.push('\n');
        } else {
            normalized.push_str(trimmed);
            normalized.push('\n');
        }
    }
    parser::parse_config(&normalized)
}

/// Renders a compact human-readable cluster summary table.
pub fn render_cluster_summary(
    workers: &[(&str, &str, usize, usize)],
    burst_in_use: usize,
    burst_capacity: usize,
) -> String {
    let mut out = format!("burst={burst_in_use}/{burst_capacity}\n");
    for (id, region, active, cap) in workers {
        out.push_str(&format!("{id}@{region}:{active}/{cap}\n"));
    }
    out
}
