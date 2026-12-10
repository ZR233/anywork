use pl_studio_runtime::{
    BuiltinAgentCatalog, InstructionCatalog,
    config::{ConfigPaths, ConfigStore, config_environment},
};
use std::{path::Path, sync::Arc};

/// Load the same builtin catalog as the production configuration owner.
pub(crate) fn config_store(paths: ConfigPaths) -> ConfigStore {
    let instructions = InstructionCatalog::load_from_dir(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/instructions"),
    )
    .expect("load bundled instruction catalog");
    let agents = BuiltinAgentCatalog::from_instructions(Arc::new(instructions))
        .expect("load builtin agent declarations");
    ConfigStore::new(paths, config_environment(Arc::new(agents)))
}
