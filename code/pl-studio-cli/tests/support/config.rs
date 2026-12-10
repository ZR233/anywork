//! Configure synthetic CLI runs through the actual bundled Agent catalog.
use pl_studio_runtime::config::config_environment;
use pl_studio_runtime::{BuiltinAgentCatalog, ConfigPaths, ConfigStore, InstructionCatalog};
use std::{path::Path, sync::Arc};

pub(crate) fn config_store(paths: ConfigPaths) -> anyhow::Result<ConfigStore> {
    let bundled =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../pl-studio-runtime/assets/instructions");
    let instructions = Arc::new(InstructionCatalog::load_from_dir(&bundled)?);
    let agents = Arc::new(BuiltinAgentCatalog::from_instructions(instructions)?);
    Ok(ConfigStore::new(paths, config_environment(agents)))
}
