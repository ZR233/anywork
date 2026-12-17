use std::collections::BTreeMap;

use crate::config::{HubConfig, PolicyPatch};
use crate::error::DispatchError;
use crate::model::policy::FallbackMode;

/// Parses a lightweight INI-like configuration document into [`HubConfig`].
///
/// Supported sections:
/// - `[global]`
/// - `[tenant.<tenant_id>]`
pub fn parse_config(input: &str) -> Result<HubConfig, DispatchError> {
    let mut global_burst_pool = 0usize;
    let mut global_policy = PolicyPatch::default();
    let mut tenants: BTreeMap<String, PolicyPatch> = BTreeMap::new();
    let mut section = Section::Global;

    for (idx, raw_line) in input.lines().enumerate() {
        let line_no = idx + 1;
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            let header = line[1..line.len() - 1].trim();
            if header == "global" {
                section = Section::Global;
            } else if let Some(tid) = header.strip_prefix("tenant.") {
                let tid = tid.trim();
                if tid.is_empty() {
                    return Err(DispatchError::InvalidConfig(format!(
                        "line {line_no}: empty tenant name"
                    )));
                }
                tenants.entry(tid.to_string()).or_default();
                section = Section::Tenant(tid.to_string());
            } else {
                return Err(DispatchError::InvalidConfig(format!(
                    "line {line_no}: unknown section [{header}]"
                )));
            }
            continue;
        }

        let (key, value) = line.split_once('=').ok_or_else(|| {
            DispatchError::InvalidConfig(format!("line {line_no}: expected key = value"))
        })?;
        let key = key.trim();
        let value = value.trim().trim_matches('"');

        if key == "global_burst_pool" {
            if !matches!(section, Section::Global) {
                return Err(DispatchError::InvalidConfig(format!(
                    "line {line_no}: global_burst_pool only allowed in [global]"
                )));
            }
            global_burst_pool = parse_usize(value, key, line_no)?;
            continue;
        }

        let target = match &section {
            Section::Global => &mut global_policy,
            Section::Tenant(tid) => tenants.entry(tid.clone()).or_default(),
        };

        apply_policy_key(target, key, value, line_no)?;
    }

    let cfg = HubConfig {
        global_burst_pool,
        global_policy,
        tenants,
    };
    // Eagerly validate merged global and per-tenant constraints.
    crate::config::merge::resolve_tenant_policy(&cfg.global_policy, None)?;
    for tid in cfg.tenants.keys() {
        cfg.resolve_policy(tid)?;
    }
    Ok(cfg)
}

enum Section {
    Global,
    Tenant(String),
}

fn apply_policy_key(
    patch: &mut PolicyPatch,
    key: &str,
    value: &str,
    line_no: usize,
) -> Result<(), DispatchError> {
    match key {
        "fallback_mode" => {
            patch.fallback_mode = Some(FallbackMode::parse(value)?);
        }
        "allow_cross_region_fallback" | "cross_region_fallback" => {
            patch.allow_cross_region_fallback = Some(parse_bool(value, key, line_no)?);
        }
        "soft_limit" => {
            patch.soft_limit = Some(parse_usize(value, key, line_no)?);
        }
        "hard_limit" => {
            patch.hard_limit = Some(parse_usize(value, key, line_no)?);
        }
        "max_worker_utilization_pct" => {
            let pct = parse_usize(value, key, line_no)?;
            if pct == 0 || pct > 100 {
                return Err(DispatchError::InvalidConfig(format!(
                    "line {line_no}: max_worker_utilization_pct must be in 1..=100"
                )));
            }
            patch.max_worker_utilization_pct = Some(pct as u8);
        }
        other => {
            return Err(DispatchError::InvalidConfig(format!(
                "line {line_no}: unknown key `{other}`"
            )));
        }
    }
    Ok(())
}

fn parse_bool(value: &str, key: &str, line_no: usize) -> Result<bool, DispatchError> {
    match value.to_ascii_lowercase().as_str() {
        "true" | "yes" | "1" => Ok(true),
        "false" | "no" | "0" => Ok(false),
        _ => Err(DispatchError::InvalidConfig(format!(
            "line {line_no}: invalid boolean for `{key}`: `{value}`"
        ))),
    }
}

fn parse_usize(value: &str, key: &str, line_no: usize) -> Result<usize, DispatchError> {
    value.parse::<usize>().map_err(|_| {
        DispatchError::InvalidConfig(format!(
            "line {line_no}: invalid integer for `{key}`: `{value}`"
        ))
    })
}
