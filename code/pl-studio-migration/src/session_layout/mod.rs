pub mod schema;

pub use pl_studio_storage::session_layout::{
    SESSION_MANIFEST_SCHEMA_VERSION, SessionManifest, WORKSPACE_MANIFEST_SCHEMA_VERSION,
    WorkspaceManifest, build_session_manifest,
};
