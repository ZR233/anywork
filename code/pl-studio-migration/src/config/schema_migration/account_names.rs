//! Same-schema startup maintenance, after the existing journal has fully settled.
//!
//! The instance lock is held by startup. Main is one atomic replacement, followed by ACP
//! files in key order. A committed prefix is already unique and reserves its assigned names
//! on retry, so interruption (including a lost write acknowledgement) needs no new journal.
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use pl_studio_config::acp::MAX_ACP_NAME_BYTES;
use pl_studio_config::current_document::MainDocumentExt as _;
use pl_studio_config::current_document::main::{decode_main, render_account_name_edits};
use pl_studio_config::fs_util::{DocumentReadError, read_regular_file};
use pl_studio_config::ports::AgentDefinitionCatalog;
use pl_studio_config::{AcpServiceDefinition, ConfigPaths, StudioConfig};

use super::ResourceWriter;

struct AcpDocument {
    path: PathBuf,
    original: Vec<u8>,
    definition: AcpServiceDefinition,
    explicit_name: bool,
}

struct Replacement {
    path: PathBuf,
    original: Vec<u8>,
    candidate: Vec<u8>,
}

pub(super) fn prepare(
    paths: &ConfigPaths,
    mut config: StudioConfig,
    write: ResourceWriter<'_>,
    agents: &dyn AgentDefinitionCatalog,
) -> Result<StudioConfig> {
    let mut expected_main = read_main_snapshot(paths, &config, agents)?;
    let previous = config.clone();
    let mut acp = read_acp_documents(paths)?;
    // Reserve every original explicit name BEFORE allocating any suffix.
    let mut reserved: BTreeSet<String> = config
        .models
        .accounts
        .values()
        .map(|account| account.name.trim().to_owned())
        .chain(
            acp.iter()
                .filter(|document| document.explicit_name)
                .map(|document| document.definition.display_name.trim().to_owned()),
        )
        .collect();
    let mut seen = BTreeSet::new();
    let mut replacements = Vec::new();
    let mut native_changed = false;
    // Stable winner: Native keys, then ACP keys; disabled accounts participate too.
    for account in config.models.accounts.values_mut() {
        if !seen.insert(account.name.trim().to_owned()) {
            account.name = allocate_name(&account.name, usize::MAX, false, &mut reserved);
            native_changed = true;
        }
    }
    if native_changed {
        let original = expected_main
            .as_ref()
            .context("main document disappeared during account name migration")?;
        let candidate =
            render_account_name_edits(std::str::from_utf8(original)?, &previous, &config)?;
        replacements.push(Replacement {
            path: paths.config_file().to_owned(),
            original: original.clone(),
            candidate: candidate.into_bytes(),
        });
    }
    for document in &mut acp {
        if document.explicit_name && seen.insert(document.definition.display_name.trim().to_owned())
        {
            continue;
        }
        let name = allocate_name(
            &document.definition.display_name,
            MAX_ACP_NAME_BYTES,
            !document.explicit_name,
            &mut reserved,
        );
        let candidate = document
            .definition
            .render_display_name_edit(std::str::from_utf8(&document.original)?, &name)?;
        // Keep unrelated bytes and comments, and validate before touching any file.
        AcpServiceDefinition::decode(&candidate, &document.definition.id)?;
        replacements.push(Replacement {
            path: document.path.clone(),
            original: document.original.clone(),
            candidate: candidate.into_bytes(),
        });
    }
    for replacement in &replacements {
        ensure!(
            read_document(&replacement.path)? == replacement.original,
            "account configuration changed during name migration; existing files preserved"
        );
    }
    for replacement in replacements {
        verify_main_snapshot(paths, expected_main.as_deref())?;
        // Backups use the existing protected migration path; never remove originals or invalid files.
        pl_studio_config::store::write_config_backup(
            &replacement.path,
            &replacement.original,
            "migrated",
        )?;
        ensure!(
            read_document(&replacement.path)? == replacement.original,
            "account configuration changed during name migration; existing files preserved"
        );
        write(&replacement.path, &replacement.candidate)?;
        ensure!(
            read_document(&replacement.path)? == replacement.candidate,
            "account name migration did not reach its durable candidate"
        );
        if replacement.path == paths.config_file() {
            expected_main = Some(replacement.candidate);
        }
    }
    verify_main_snapshot(paths, expected_main.as_deref())?;
    Ok(config)
}

fn read_main_snapshot(
    paths: &ConfigPaths,
    config: &StudioConfig,
    agents: &dyn AgentDefinitionCatalog,
) -> Result<Option<Vec<u8>>> {
    let original = match read_regular_file(paths.config_file()) {
        Ok(original) => original,
        Err(DocumentReadError::NotFound(_)) => {
            ensure!(
                config == &StudioConfig::default_config()?,
                "main document disappeared during account name migration"
            );
            return Ok(None);
        }
        Err(error) => return Err(document_error(error)),
    };
    let loaded = decode_main(paths.config_file(), std::str::from_utf8(&original)?)
        .and_then(|document| {
            document.into_config(|| pl_studio_config::agent_profile::system_profile_ids(agents))
        })
        .map_err(|_| anyhow::anyhow!("main configuration changed during account name migration"))?;
    ensure!(
        &loaded == config,
        "main configuration changed during account name migration; existing files preserved"
    );
    Ok(Some(original))
}

fn read_acp_documents(paths: &ConfigPaths) -> Result<Vec<AcpDocument>> {
    let snapshot =
        pl_studio_config::acp_resource::scan(&paths.acp_dir(), paths.reads_user_configuration());
    let mut documents = Vec::new();
    // The scanner excludes malformed files, symlinks and conflicting ID claims.
    // Their diagnostics and bytes stay untouched.
    for (id, entry) in snapshot.definitions {
        let path = paths.acp_dir().join(format!("{id}.toml"));
        let original = read_document(&path)?;
        let content = std::str::from_utf8(&original).context("ACP document is not UTF-8")?;
        let definition = AcpServiceDefinition::decode(content, &id)?;
        ensure!(
            definition == entry.definition,
            "ACP configuration changed during name migration; existing files preserved"
        );
        let raw: toml::Value = toml::from_str(content)
            .map_err(|_| anyhow::anyhow!("invalid ACP structure during account name migration"))?;
        let explicit_name = raw.get("display_name").is_some();
        documents.push(AcpDocument {
            path,
            original,
            definition,
            explicit_name,
        });
    }
    Ok(documents)
}

fn allocate_name(
    base: &str,
    max_bytes: usize,
    allow_base: bool,
    reserved: &mut BTreeSet<String>,
) -> String {
    let base = base.trim();
    if allow_base && reserved.insert(base.to_owned()) {
        return base.to_owned();
    }
    for number in 2u64.. {
        let suffix = number.to_string();
        let mut end = base.len().min(max_bytes.saturating_sub(suffix.len()));
        while !base.is_char_boundary(end) {
            end -= 1;
        }
        let candidate = format!("{}{suffix}", &base[..end]);
        if reserved.insert(candidate.clone()) {
            return candidate;
        }
    }
    unreachable!("the finite account set cannot exhaust all integer suffixes")
}

fn read_document(path: &Path) -> Result<Vec<u8>> {
    read_regular_file(path).map_err(document_error)
}

fn verify_main_snapshot(paths: &ConfigPaths, expected: Option<&[u8]>) -> Result<()> {
    match (read_regular_file(paths.config_file()), expected) {
        (Ok(actual), Some(expected)) if actual.as_slice() == expected => Ok(()),
        (Err(DocumentReadError::NotFound(_)), None) => Ok(()),
        (Err(error), _) => Err(document_error(error)),
        _ => anyhow::bail!("main configuration changed during account name migration"),
    }
}

fn document_error(error: DocumentReadError) -> anyhow::Error {
    match error {
        DocumentReadError::NotFound(error) | DocumentReadError::Io(error) => error.into(),
        DocumentReadError::Symlink
        | DocumentReadError::NotRegularFile
        | DocumentReadError::TooLarge { .. } => {
            anyhow::anyhow!("account name migration requires a regular document")
        }
    }
}
