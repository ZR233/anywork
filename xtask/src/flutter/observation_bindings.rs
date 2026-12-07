//! Bridge from scanned observation exports to the official Dart analyzer phase
//! and the generated observation type table (#802 comment 7485046520).
//!
//! The declaration carries the export -> SDK DTO mapping explicitly
//! (`dart: { type, imports }`), and the scanner rejects a frb export without
//! it. This module builds the version-1 manifest, asks the Dart tool to resolve
//! it in one `anywork_client` session and to verify the candidate generated
//! file in that same session (virtual overlays; no repository temp files), and
//! only then writes the generated table.

use anyhow::{Context as _, Result, bail};
use pl_dev_support::{paths, process};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

use super::observation_scan;
use crate::flutter::observation_scan::{DartBindingRecord, DartValueBinding};
use crate::generated_file;

/// Ownership marker: this generator's own provenance lines. The generic
/// `GENERATED CODE` header is shared with other generators and proves nothing.
const GENERATED_PROVENANCE: &str = "// GENERATED CODE - DO NOT MODIFY BY HAND.\n\
// Source: runtime observation export declarations validated by the official\n\
// Dart analyzer in one `anywork_client` analysis session (#802).\n";

const BINDINGS_HEAD: &str = "\n/// One validated export: the export id and the real Dart `Type` it observes.\n\
         final class ObservationTypeBinding {\n\
         \x20 const ObservationTypeBinding(this.exportId, this.type);\n\
         \n\
         \x20 final String exportId;\n\
         \x20 final Type type;\n\
         }\n\n\
         /// List first: the analyzer already proved these types are pairwise distinct\n\
         /// in one session; the SDK re-checks real `Type` uniqueness before any map.\n\
         const List<ObservationTypeBinding> observationTypeBindings =\n\
         \x20   <ObservationTypeBinding>[\n";

const BINDINGS_TAIL: &str = "];\n\n\
         /// Builds the export lookup without letting a later entry overwrite an\n\
         /// earlier one: a duplicate real Dart `Type` is a generator bug.\n\
         Map<Type, String> buildObservationTypeIndex() {\n\
         \x20 final byType = <Type, String>{};\n\
         \x20 for (final binding in observationTypeBindings) {\n\
         \x20   final existing = byType[binding.type];\n\
         \x20   if (existing != null) {\n\
         \x20     throw StateError('duplicate observation type: $existing/${binding.exportId}');\n\
         \x20   }\n\
         \x20   byType[binding.type] = binding.exportId;\n\
         \x20 }\n\
         \x20 return byType;\n\
         }\n";

/// Names the generated file itself declares; an import prefix must not shadow
/// them.
const RESERVED_GENERATED_NAMES: [&str; 3] = [
    "ObservationTypeBinding",
    "observationTypeBindings",
    "buildObservationTypeIndex",
];

/// Builds the version-1 analyzer manifest from scanned records.
pub(crate) fn build_manifest(records: &[DartBindingRecord]) -> Result<Value, Vec<String>> {
    let mut diagnostics = Vec::new();
    let mut entries = Vec::with_capacity(records.len());
    for record in records {
        let location = &record.location;
        let file = location.file.to_string_lossy().to_string();
        match manifest_entry(
            &record.export_id,
            &file,
            location.line,
            location.column,
            record.dart.as_ref(),
        ) {
            Ok(entry) => entries.push((record.export_id.clone(), entry)),
            Err(diagnostic) => diagnostics.push(diagnostic),
        }
    }
    if !diagnostics.is_empty() {
        return Err(diagnostics);
    }
    entries.sort_by(|left, right| left.0.cmp(&right.0));
    Ok(json!({
        "version": 1,
        "entries": entries
            .into_iter()
            .map(|(_, entry)| entry)
            .collect::<Vec<_>>(),
    }))
}

/// One manifest entry, re-validating the declared binding on the generator
/// side. The scanner is the primary gate; this keeps a record built elsewhere
/// from reaching the analyzer with an unusable reference.
fn manifest_entry(
    export_id: &str,
    file: &str,
    line: u32,
    column: u32,
    dart: Option<&DartValueBinding>,
) -> Result<Value, String> {
    let Some(dart) = dart else {
        return Err(format!(
            "export `{export_id}` at {file}:{line}:{column}: declares no explicit Dart binding; \
             the SDK DTO mapping must be declared on the export"
        ));
    };
    let at = format!("export `{export_id}` at {file}:{line}:{column}");
    if dart.imports.is_empty() {
        return Err(format!("{at}: the Dart binding has no import"));
    }
    if let Some(import) = dart
        .imports
        .iter()
        .find(|import| !is_sdk_import(&import.uri))
    {
        return Err(format!(
            "{at}: import `{}` is outside the SDK boundary; only `package:anywork_client/` and `dart:` are allowed for a public T",
            import.uri
        ));
    }
    if let Some(import) = dart
        .imports
        .iter()
        .find(|import| import.prefix.trim().is_empty())
    {
        return Err(format!(
            "{at}: import `{}` has no prefix; every SDK import needs one",
            import.uri
        ));
    }
    Ok(json!({
        "exportId": export_id,
        "owner": { "file": file, "line": line, "column": column },
        "dart": {
            "typeExpression": dart.type_expression,
            "imports": dart
                .imports
                .iter()
                .map(|import| json!({"uri": import.uri, "prefix": import.prefix}))
                .collect::<Vec<_>>(),
        },
    }))
}

/// The canonical surface one generated row may use.
///
/// The emitter writes these bytes and the ownership proof reads them back, so
/// both sides must agree on exactly what may appear. These characters can neither
/// close a string, start a statement nor span a line, which is what makes
/// re-emitting the literal safe after the official analyzer parse.
fn validate_export_id(id: &str) -> Result<(), String> {
    if id.is_empty() {
        return Err("an export id may not be empty".into());
    }
    if !id
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-'))
    {
        return Err(format!(
            "export id `{id}` is outside the canonical surface (lowercase ASCII, digits, `.`, \
             `_`, `-`)"
        ));
    }
    Ok(())
}

/// Renders untrusted candidate text. Publication requires `prove_owned` on the
/// complete candidate; URI/prefix syntax has one oracle in manifest.dart,
/// shared by ownership and semantic manifests, rather than a Rust approximation.
pub(crate) fn emit_candidate(manifest: &Value) -> Result<String> {
    let mut import_keys: BTreeMap<String, String> = BTreeMap::new();
    let mut import_lines: BTreeSet<(String, String)> = BTreeSet::new();
    let mut rows: Vec<(String, String)> = Vec::new();

    let entries = manifest
        .get("entries")
        .and_then(Value::as_array)
        .context("manifest has no entries array")?;
    for entry in entries {
        let export_id = entry
            .get("exportId")
            .and_then(Value::as_str)
            .context("manifest entry without exportId")?;
        if let Err(message) = validate_export_id(export_id) {
            bail!("{message}");
        }
        let dart = entry
            .get("dart")
            .context("manifest entry without dart block")?;
        let type_expression = dart
            .get("typeExpression")
            .and_then(Value::as_str)
            .context("manifest entry without typeExpression")?;
        let imports = dart
            .get("imports")
            .and_then(Value::as_array)
            .context("manifest entry without imports")?;
        for import in imports {
            let uri = import
                .get("uri")
                .and_then(Value::as_str)
                .with_context(|| format!("export `{export_id}` has an import without uri"))?;
            let prefix = import
                .get("prefix")
                .and_then(Value::as_str)
                .with_context(|| {
                    format!(
                        "export `{export_id}` imports `{uri}` without a prefix; the generated file \
                     merges every export and needs unambiguous prefixes"
                    )
                })?;
            if RESERVED_GENERATED_NAMES.contains(&prefix) {
                bail!("prefix `{prefix}` collides with a name the generated file declares");
            }
            match import_keys.get(prefix) {
                Some(existing) if existing != uri => bail!(
                    "prefix `{prefix}` is bound to both `{existing}` and `{uri}` in the generated file"
                ),
                Some(_) => {}
                None => {
                    import_keys.insert(prefix.to_owned(), uri.to_owned());
                    import_lines.insert((uri.to_owned(), prefix.to_owned()));
                }
            }
        }
        rows.push((export_id.to_owned(), type_expression.to_owned()));
    }
    if rows.is_empty() {
        bail!("analyzer report is ok but the manifest has no entries");
    }
    rows.sort_by(|left, right| left.0.cmp(&right.0));

    let mut out = String::new();
    out.push_str(GENERATED_PROVENANCE);
    for (uri, prefix) in &import_lines {
        out.push_str(&format!("import '{uri}' as {prefix};\n"));
    }
    out.push_str(BINDINGS_HEAD);
    for (export_id, expression) in &rows {
        out.push_str(&format!(
            "  ObservationTypeBinding('{export_id}', {expression}),\n"
        ));
    }
    out.push_str(BINDINGS_TAIL);
    Ok(out)
}

/// Never resolve or mutate a package while proving file ownership.
fn ensure_client_package_config(workspace_root: &Path) -> Result<()> {
    for relative in ["code/anywork", "code/anywork_client"] {
        let config = workspace_root
            .join(relative)
            .join(".dart_tool/package_config.json");
        if !config.is_file() {
            bail!(
                "{} is missing; prepare locked package dependencies explicitly",
                config.display()
            );
        }
    }
    Ok(())
}

/// Runs the official analyzer CLI and returns its JSON report.
///
/// The CLI hosts every wrapper, the aggregate unit and (when [verify_source] is
/// given) the candidate generated file as a read-only overlay in that same
/// session. Wrapper files retain the existing checker workspace contract.
pub(crate) fn run_analyzer(
    workspace_root: &Path,
    manifest_path: &Path,
    report_path: &Path,
    verify: Option<(&Path, &Path)>,
) -> Result<Value> {
    ensure_client_package_config(workspace_root)?;
    let app_dir = paths::studio_app_dir(workspace_root);
    let virtual_root = workspace_root.join("code/anywork_client/build/observation_type_check");
    let mut args = vec![
        OsString::from(format!(
            "--packages={}",
            app_dir.join(".dart_tool/package_config.json").display()
        )),
        OsString::from("tool/observation_type_check/cli.dart"),
        OsString::from(format!("--manifest={}", manifest_path.display())),
        OsString::from(format!("--out={}", report_path.display())),
        OsString::from(format!("--workspace={}", virtual_root.display())),
    ];
    if let Some((verify_path, verify_source)) = verify {
        args.push(OsString::from(format!(
            "--verify-source={}",
            verify_source.display()
        )));
        args.push(OsString::from(format!(
            "--verify-path={}",
            verify_path.display()
        )));
    }
    let display = process::display_command("dart", &args);
    let mut command = process::path_command("dart", &args);
    command.current_dir(&app_dir);
    let output = command
        .output()
        .with_context(|| format!("failed to run {display}"))?;
    if !output.stdout.is_empty() {
        print!("{}", String::from_utf8_lossy(&output.stdout));
    }
    if !output.stderr.is_empty() {
        eprint!("{}", String::from_utf8_lossy(&output.stderr));
    }
    let report_text = fs::read_to_string(report_path).with_context(|| {
        format!(
            "{display} exited with {:?} and produced no report at {}",
            output.status.code(),
            report_path.display()
        )
    })?;
    let report: Value = serde_json::from_str(&report_text)
        .with_context(|| format!("failed to parse analyzer report {}", report_path.display()))?;
    let expected = match report["status"].as_str() {
        Some("ok") => Some(0),
        Some("rejected" | "conflicts") => Some(1),
        Some("invalidManifest") => Some(2),
        Some("analysisFailed") => Some(3),
        _ => None,
    };
    let actual = output.status.code();
    if expected != actual {
        bail!(
            "analyzer CLI exited with {actual:?} but its report says `{}`; the tool and the \
             generator disagree",
            report["status"]
        );
    }
    Ok(report)
}

/// The generated file the SDK consumes.
pub(crate) fn observation_bindings_path(workspace_root: &Path) -> PathBuf {
    workspace_root.join("code/anywork_client/lib/src/observation/observation_bindings.g.dart")
}

fn is_sdk_import(uri: &str) -> bool {
    uri.starts_with("dart:") || uri.starts_with("package:anywork_client/")
}

/// The emitter writes one row per manifest entry, so the report must have
/// accepted exactly the manifest's export ids.
fn check_report_matches_manifest(manifest: &Value, report: &Value) -> Result<()> {
    let manifest_ids: BTreeSet<&str> = manifest["entries"]
        .as_array()
        .context("manifest has no entries array")?
        .iter()
        .map(|entry| {
            entry["exportId"]
                .as_str()
                .context("manifest entry without exportId")
        })
        .collect::<Result<_>>()?;
    let report_ids: BTreeSet<&str> = report["entries"]
        .as_array()
        .context("analyzer report has no entries array")?
        .iter()
        .filter(|entry| entry["accepted"].as_bool() == Some(true))
        .map(|entry| {
            entry["exportId"]
                .as_str()
                .context("report entry without exportId")
        })
        .collect::<Result<_>>()?;
    if manifest_ids != report_ids {
        bail!(
            "analyzer report entries do not match the manifest: missing {:?}, unexpected {:?}",
            manifest_ids.difference(&report_ids).collect::<Vec<_>>(),
            report_ids.difference(&manifest_ids).collect::<Vec<_>>()
        );
    }
    Ok(())
}

/// The candidate generated file must be clean in the same session, including
/// lint-level diagnostics such as `unused_import`.
fn check_final_unit(report: &Value, expected_path: Option<&Path>) -> Result<()> {
    let Some(final_unit) = report.get("finalUnit") else {
        bail!("analyzer report has no finalUnit section; the generated file was not verified");
    };
    if let Some(expected) = expected_path {
        let verified = final_unit
            .get("path")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let expected = expected.display().to_string();
        if verified != expected {
            bail!(
                "the analyzer verified `{verified}` instead of the published target `{expected}`; \
                 the candidate must be checked at its real output path"
            );
        }
    }
    if final_unit.get("ok").and_then(Value::as_bool) == Some(true) {
        return Ok(());
    }
    let mut lines = vec!["the generated bindings file does not pass the analyzer gate".to_owned()];
    for diagnostic in final_unit
        .get("diagnostics")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        lines.push(format!(
            "{} {} at offset {}: {}",
            string_field(diagnostic, "severity"),
            string_field(diagnostic, "code"),
            diagnostic
                .get("offset")
                .and_then(Value::as_u64)
                .map_or_else(|| "?".to_owned(), |offset| offset.to_string()),
            string_field(diagnostic, "message"),
        ));
    }
    bail!("{}", lines.join("\n"))
}

fn check_report_ok(report: &Value) -> Result<()> {
    let status = report
        .get("status")
        .and_then(Value::as_str)
        .context("analyzer report has no status")?;
    if status == "ok" {
        return Ok(());
    }
    let mut lines = vec![format!("analyzer report status is `{status}`")];
    if let Some(conflicts) = report.get("conflicts").and_then(Value::as_array) {
        for conflict in conflicts {
            lines.push(format!(
                "conflict: `{}` ({}) and `{}` ({}) resolve to the same Dart type `{}`",
                string_field(conflict, "firstExportId"),
                owner_field(conflict, "firstOwner"),
                string_field(conflict, "secondExportId"),
                owner_field(conflict, "secondOwner"),
                string_field(conflict, "displayString"),
            ));
        }
    }
    if let Some(entries) = report.get("entries").and_then(Value::as_array) {
        for entry in entries {
            if entry.get("accepted").and_then(Value::as_bool) == Some(false) {
                lines.push(format!(
                    "rejected: `{}` ({}) {}{}",
                    string_field(entry, "exportId"),
                    owner_field(entry, "owner"),
                    string_field(entry, "reason"),
                    entry
                        .get("detail")
                        .and_then(Value::as_str)
                        .map(|detail| format!(": {detail}"))
                        .unwrap_or_default(),
                ));
            }
        }
    }
    for key in ["diagnostics", "problems"] {
        if let Some(items) = report.get(key).and_then(Value::as_array) {
            for item in items {
                let detail = item
                    .get("message")
                    .or_else(|| item.get("code"))
                    .and_then(Value::as_str)
                    .unwrap_or("no detail");
                lines.push(format!(
                    "{key}: {} at offset {}: {detail}",
                    string_field(item, "path"),
                    item.get("offset").unwrap_or(&Value::Null)
                ));
            }
        }
    }
    bail!("{}", lines.join("\n"))
}

fn string_field(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or("<missing>")
        .to_owned()
}

fn owner_field(value: &Value, key: &str) -> String {
    let Some(owner) = value.get(key) else {
        return "<missing>".to_owned();
    };
    format!(
        "{}:{}:{}",
        owner
            .get("file")
            .and_then(Value::as_str)
            .unwrap_or("<missing>"),
        owner
            .get("line")
            .and_then(Value::as_u64)
            .map_or_else(|| "?".to_owned(), |line| line.to_string()),
        owner
            .get("column")
            .and_then(Value::as_u64)
            .map_or_else(|| "?".to_owned(), |column| column.to_string()),
    )
}

/// `generate-gui` step.
pub(crate) fn generate(workspace_root: &Path) -> Result<()> {
    generate_from(
        &workspace_root.join("code/pl-studio-runtime/src/lib.rs"),
        workspace_root,
        &observation_bindings_path(workspace_root),
    )
}

/// Fail closed before unrelated generators get an opportunity to touch inputs.
pub(crate) fn preflight(workspace_root: &Path) -> Result<()> {
    read_generated(workspace_root, &observation_bindings_path(workspace_root)).map(|_| ())
}

fn generate_from(runtime_lib: &Path, workspace_root: &Path, out_path: &Path) -> Result<()> {
    let (candidate, previous) = prepare_candidate(runtime_lib, workspace_root, out_path)?;
    let (content, action) = match &candidate {
        PreparedCandidate::Empty => (
            empty_bindings_source(),
            "No frb observation declarations; wrote the canonical empty table",
        ),
        PreparedCandidate::Table(source) => (source.clone(), "Wrote the verified binding table"),
    };
    match generated_file::publish(out_path, previous.as_deref(), &content)? {
        generated_file::PublishOutcome::Unchanged => {
            println!("Observation bindings unchanged: {}", out_path.display());
        }
        generated_file::PublishOutcome::Written => println!("{action} to {}", out_path.display()),
    }
    Ok(())
}

/// `check-gui-generated` step.
pub(crate) fn check(workspace_root: &Path) -> Result<()> {
    check_from(
        &workspace_root.join("code/pl-studio-runtime/src/lib.rs"),
        workspace_root,
        &observation_bindings_path(workspace_root),
    )
}

fn check_from(runtime_lib: &Path, workspace_root: &Path, out_path: &Path) -> Result<()> {
    let (expected, previous) = prepare_candidate(runtime_lib, workspace_root, out_path)?;
    let expected = match expected {
        PreparedCandidate::Empty => empty_bindings_source(),
        PreparedCandidate::Table(source) => source,
    };
    match previous {
        Some(actual) if actual == expected => Ok(()),
        Some(_) => bail!(
            "{} is out of date; run `cargo xtask generate-gui`",
            out_path.display()
        ),
        None => bail!(
            "{} is missing; run `cargo xtask generate-gui`",
            out_path.display()
        ),
    }
}

/// What the current declarations must produce.
enum PreparedCandidate {
    /// No frb observation declarations: the canonical output is the empty table.
    Empty,
    /// The analyzer verified this table in the client package session.
    Table(String),
}

/// Scans, validates and returns what the current declarations must produce.
/// Neither variant writes anything: `generate-gui` writes, `check-gui-generated`
/// only compares.
fn prepare_candidate(
    runtime_lib: &Path,
    workspace_root: &Path,
    out_path: &Path,
) -> Result<(PreparedCandidate, Option<String>)> {
    let registry = match observation_scan::scan_observations(runtime_lib) {
        Ok(registry) => registry,
        Err(diagnostics) => {
            for diagnostic in &diagnostics {
                eprintln!("{diagnostic}");
            }
            bail!(
                "observation scan failed with {} diagnostic(s)",
                diagnostics.len()
            )
        }
    };
    let records = registry.dart_binding_records();
    if records.is_empty() {
        // Rust/http-only declarations are legal and need no Dart binding; the
        // canonical output is then the empty table. Ownership is still verified
        // before `generate-gui` may write it over the file.
        let previous = read_generated(workspace_root, out_path)?;
        return Ok((PreparedCandidate::Empty, previous));
    }
    let manifest = match build_manifest(&records) {
        Ok(manifest) => manifest,
        Err(diagnostics) => {
            for diagnostic in &diagnostics {
                eprintln!("{diagnostic}");
            }
            bail!(
                "cannot generate observation bindings: {} export(s) without a usable Dart binding",
                diagnostics.len()
            )
        }
    };
    // Ownership is checked before any analysis work, and the content read here
    // is the fingerprint the publisher re-checks.
    let previous = read_generated(workspace_root, out_path)?;
    let candidate = emit_candidate(&manifest)?;
    prove_owned(workspace_root, out_path, &candidate)?;

    let work_dir = workspace_root.join("target/xtask/observation-bindings");
    fs::create_dir_all(&work_dir)?;
    let temp = tempfile::Builder::new()
        .prefix("pass-")
        .tempdir_in(&work_dir)
        .context("failed to create a temporary directory")?;
    let manifest_path = temp.path().join("manifest.json");
    let report_path = temp.path().join("report.json");
    let candidate_path = temp.path().join("observation_bindings.g.dart");
    fs::write(&manifest_path, serde_json::to_vec_pretty(&manifest)?)
        .with_context(|| format!("failed to write {}", manifest_path.display()))?;
    fs::write(&candidate_path, &candidate)
        .with_context(|| format!("failed to write {}", candidate_path.display()))?;
    let report = run_analyzer(
        workspace_root,
        &manifest_path,
        &report_path,
        Some((out_path, &candidate_path)),
    )?;
    check_report_ok(&report)?;
    check_report_matches_manifest(&manifest, &report)?;
    check_final_unit(&report, Some(out_path))?;
    Ok((PreparedCandidate::Table(candidate), previous))
}

/// Snapshot only regular files, then obtain a syntax-only proof before any
/// semantic candidate analysis. Both check and generate share this boundary.
fn read_generated(workspace_root: &Path, out_path: &Path) -> Result<Option<String>> {
    let previous = generated_file::read_owned(out_path, GENERATED_PROVENANCE)
        .with_context(|| format!("{}:1:1: ownershipRejected", out_path.display()))?;
    if let Some(content) = &previous {
        prove_owned(workspace_root, out_path, content)?;
    }
    Ok(previous)
}

fn prove_owned(workspace_root: &Path, out_path: &Path, source: &str) -> Result<()> {
    use std::io::Write as _;
    use std::process::Stdio;
    let app = paths::studio_app_dir(workspace_root);
    let config = app.join(".dart_tool/package_config.json");
    if !config.is_file() {
        bail!(
            "{}:1:1: ownershipUnavailable: {} is missing",
            out_path.display(),
            config.display()
        );
    }
    let args = vec![
        OsString::from(format!("--packages={}", config.display())),
        OsString::from("tool/observation_type_check/cli.dart"),
        OsString::from("--ownership"),
    ];
    let input = serde_json::to_vec(&json!({
        "source": source,
        "path": out_path.display().to_string(),
        "canonical": {
            "provenance": GENERATED_PROVENANCE,
            "headAfterImports": BINDINGS_HEAD,
            "tailAfterRows": BINDINGS_TAIL,
            "emptyFile": empty_bindings_source(),
            "reservedImportPrefixes": RESERVED_GENERATED_NAMES,
        },
    }))?;
    let mut command = process::path_command("dart", &args);
    command
        .current_dir(&app)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command
        .spawn()
        .context("failed to start Dart ownership checker")?;
    let written = child
        .stdin
        .take()
        .context("ownership stdin missing")?
        .write_all(&input);
    let output = child
        .wait_with_output()
        .context("failed to wait for Dart ownership checker")?;
    written.context("failed to write ownership input")?;
    let report: Value = serde_json::from_slice(&output.stdout).with_context(|| {
        format!(
            "{}:1:1: ownershipUnavailable: exit {:?}: {}",
            out_path.display(),
            output.status.code(),
            String::from_utf8_lossy(&output.stderr)
        )
    })?;
    match (report["owned"].as_bool(), output.status.code()) {
        (Some(true), Some(0)) => Ok(()),
        (Some(false), Some(1)) => bail!(
            "{}:{}:{}: ownershipRejected: {}",
            out_path.display(),
            report["line"],
            report["column"],
            report["message"]
        ),
        _ => bail!(
            "{}:1:1: ownershipUnavailable: inconsistent checker result: {}",
            out_path.display(),
            report
        ),
    }
}

fn empty_bindings_source() -> String {
    let mut out = String::new();
    out.push_str(GENERATED_PROVENANCE);
    out.push_str(
        "\n/// One validated export: the export id and the real Dart `Type` it observes.\n\
         final class ObservationTypeBinding {\n\
         \x20 const ObservationTypeBinding(this.exportId, this.type);\n\
         \n\
         \x20 final String exportId;\n\
         \x20 final Type type;\n\
         }\n\n\
         /// Empty: no export declarations exist.\n\
         const List<ObservationTypeBinding> observationTypeBindings =\n\
         \x20   <ObservationTypeBinding>[];\n\n\
         /// Builds the export lookup after real Dart `Type` uniqueness holds.\n\
         Map<Type, String> buildObservationTypeIndex() {\n\
         \x20 final byType = <Type, String>{};\n\
         \x20 for (final binding in observationTypeBindings) {\n\
         \x20   final existing = byType[binding.type];\n\
         \x20   if (existing != null) {\n\
         \x20     throw StateError('duplicate observation type: $existing/${binding.exportId}');\n\
         \x20   }\n\
         \x20   byType[binding.type] = binding.exportId;\n\
         \x20 }\n\
         \x20 return byType;\n\
         }\n",
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .to_path_buf()
    }

    fn rust_only() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("src/flutter/observation_scan/testdata/dart_bindings/rust_only/src/lib.rs")
    }

    fn output_dir() -> tempfile::TempDir {
        let base = root().join("target/xtask/observation-ownership-tests");
        fs::create_dir_all(&base).unwrap();
        tempfile::Builder::new()
            .prefix("case-")
            .tempdir_in(base)
            .unwrap()
    }

    fn old_table(expression: &str) -> String {
        emit_candidate(&json!({"version": 1, "entries": [{
            "exportId": "old.value.v1",
            "dart": {"typeExpression": expression,
                "imports": [{"uri": "package:anywork_client/removed.dart", "prefix": "old"}]}
        }]}))
        .unwrap()
    }

    // These tests require the prepared App analyzer package configuration. They
    // exercise the real Dart parser process and publisher, not a mock verdict.
    // No test ever reads, deletes or rewrites the canonical SDK output.
    #[test]
    fn generate_and_check_accept_empty_and_owned_nonempty_old_files() {
        for (name, old) in [
            ("empty", empty_bindings_source()),
            ("nonempty", old_table("old.Removed")),
            (
                "multiline",
                old_table("old.Removed<\n    Map<String, List<int>>\n  >"),
            ),
        ] {
            let temp = output_dir();
            let out = temp.path().join("bindings.g.dart");
            fs::write(&out, &old).unwrap();
            let before = fs::read(&out).unwrap();
            let checked = check_from(&rust_only(), &root(), &out);
            if name == "empty" {
                checked.unwrap();
            } else {
                let error = checked.unwrap_err().to_string();
                assert!(error.contains("out of date"), "{name}: {error}");
            }
            assert_eq!(fs::read(&out).unwrap(), before, "check is read-only");
            // Deleted type/import names above MUST NOT be resolved. An owned
            // old file can be migrated even when the current manifest is empty.
            generate_from(&rust_only(), &root(), &out).unwrap();
            assert_eq!(fs::read_to_string(&out).unwrap(), empty_bindings_source());
            check_from(&rust_only(), &root(), &out).unwrap();
        }
    }

    #[test]
    fn both_entry_points_refuse_injection_and_leave_all_bytes_unchanged() {
        let owned = old_table("old.Removed<int>");
        let injected_import = owned.replacen(";\n", "; const keep = 42;\n", 1);
        for (name, unknown) in [
            ("same import line", injected_import),
            ("extra declaration", format!("{owned}const keep = 42;\n")),
            (
                "extra directive",
                owned.replacen(
                    GENERATED_PROVENANCE,
                    &format!("{GENERATED_PROVENANCE}library manual;\n"),
                    1,
                ),
            ),
            ("extra comment", format!("{owned}// keep me\n")),
            ("comment in type", old_table("old.Removed</* keep */int>")),
            (
                "unknown body",
                format!("{GENERATED_PROVENANCE}const keep = 42;\n"),
            ),
        ] {
            let temp = output_dir();
            let out = temp.path().join("bindings.g.dart");
            fs::write(&out, &unknown).unwrap();
            let before = fs::read(&out).unwrap();
            for generate in [false, true] {
                let result = if generate {
                    generate_from(&rust_only(), &root(), &out)
                } else {
                    check_from(&rust_only(), &root(), &out)
                };
                let error = result.expect_err(name).to_string();
                assert!(error.contains("ownershipRejected"), "{name}: {error}");
                assert!(
                    error.contains(&out.display().to_string()),
                    "{name}: {error}"
                );
                assert_eq!(fs::read(&out).unwrap(), before, "{name}");
            }
        }
    }

    #[test]
    fn foreign_marker_missing_target_and_nonregular_paths_are_safe() {
        let temp = output_dir();
        let out = temp.path().join("bindings.g.dart");
        let error = check_from(&rust_only(), &root(), &out)
            .unwrap_err()
            .to_string();
        assert!(error.contains("is missing"), "{error}");
        assert!(!out.exists());
        generate_from(&rust_only(), &root(), &out).unwrap();
        assert_eq!(fs::read_to_string(&out).unwrap(), empty_bindings_source());
        for unknown in [
            "const keep = 42;\n".to_owned(),
            format!("\n{}", empty_bindings_source()),
            empty_bindings_source().replace("session (#802).\n", "session (#802). \n"),
            empty_bindings_source().replace('\n', "\r\n"),
        ] {
            fs::write(&out, &unknown).unwrap();
            assert!(check_from(&rust_only(), &root(), &out).is_err());
            assert!(generate_from(&rust_only(), &root(), &out).is_err());
            assert_eq!(fs::read_to_string(&out).unwrap(), unknown);
        }
        let directory = temp.path().join("directory.g.dart");
        fs::create_dir(&directory).unwrap();
        assert!(check_from(&rust_only(), &root(), &directory).is_err());
        assert!(generate_from(&rust_only(), &root(), &directory).is_err());
        assert!(directory.is_dir());
    }

    #[test]
    fn real_entry_points_refuse_noncanonical_uris_and_prefixes_before_empty_migration() {
        let owned = old_table("old.Removed<int>");
        let old_uri = "package:anywork_client/removed.dart";
        let mut rejected = Vec::new();
        for uri in [
            "package:anywork_client/../manual.dart",
            "package:anywork_client/src/./manual.dart",
            "package:anywork_client/src/../manual.dart",
            "package:anywork_client/%2e%2e/manual.dart",
            "package:anywork_client/%2E/manual.dart",
            "package:anywork_client/%252e%252e/manual.dart",
            "package:anywork_client/src%2fmanual.dart",
            "package:anywork_client/src%2Fmanual.dart",
            "package:anywork_client/src%5Cmanual.dart",
            "package:anywork_client/%zz.dart",
            "package:anywork_client/",
            "package:anywork_client//manual.dart",
            "package:anywork_client",
            "package:anywork_client/removed.dart?query",
            "package:anywork_client/removed.dart#fragment",
            "package://anywork_client/removed.dart",
            "package:other_package/removed.dart",
            "package:Anywork_Client/removed.dart",
            "dart:",
            "dart:../core",
            "dart:%63ore",
            "dart:core/other",
            "DART:core",
            "file:///manual.dart",
        ] {
            rejected.push((uri.to_owned(), owned.replacen(old_uri, uri, 1)));
        }
        // The only reserved-name list remains the emitter's own constant.
        for prefix in RESERVED_GENERATED_NAMES.into_iter().chain(["_"]) {
            rejected.push((
                prefix.to_owned(),
                owned
                    .replacen(" as old;", &format!(" as {prefix};"), 1)
                    .replace("old.Removed", &format!("{prefix}.Removed")),
            ));
        }
        rejected.push(("duplicate prefix".into(), owned.replacen(
            &format!("import '{old_uri}' as old;\n"),
            &format!("import '{old_uri}' as old;\nimport 'package:anywork_client/removed2.dart' as old;\n"),
            1)));
        for (label, unknown) in rejected {
            let temp = output_dir();
            let out = temp.path().join("bindings.g.dart");
            fs::write(&out, &unknown).unwrap();
            for generate in [false, true] {
                let result = if generate {
                    generate_from(&rust_only(), &root(), &out)
                } else {
                    check_from(&rust_only(), &root(), &out)
                };
                let error = result.expect_err(&label).to_string();
                assert!(error.contains("ownershipRejected"), "{label}: {error}");
                assert!(
                    error.contains(&out.display().to_string()),
                    "{label}: {error}"
                );
                assert_eq!(fs::read(&out).unwrap(), unknown.as_bytes(), "{label}");
                assert_eq!(
                    fs::read_dir(temp.path()).unwrap().count(),
                    1,
                    "rejection must not reach publication: {label}"
                );
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn symbolic_link_never_claims_ownership_or_changes_its_target() {
        let temp = output_dir();
        let target = temp.path().join("manual.dart");
        fs::write(&target, empty_bindings_source()).unwrap();
        let out = temp.path().join("bindings.g.dart");
        std::os::unix::fs::symlink(&target, &out).unwrap();
        assert!(check_from(&rust_only(), &root(), &out).is_err());
        assert!(generate_from(&rust_only(), &root(), &out).is_err());
        assert!(fs::symlink_metadata(&out).unwrap().file_type().is_symlink());
        assert_eq!(fs::read_to_string(target).unwrap(), empty_bindings_source());
    }
}
