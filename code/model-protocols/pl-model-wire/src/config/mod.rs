mod discovery;
mod resolved_route;
pub use discovery::ModelCatalogDiscovery;
pub use pl_model_types::config::*;
pub use resolved_route::{
    RemoteCompactionPolicy, ResolvedCompactionMode, ResolvedModelRoute, resolve_compaction_mode,
};
