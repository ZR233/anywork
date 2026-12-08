pub mod catalog_schema;

use crate::records::AttachmentRecord;

pub const ATTACHMENT_CATALOG_SCHEMA_VERSION: u32 = 4;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AttachmentCatalog<A> {
    pub schema_version: u32,
    pub thread_id: String,
    pub records: Vec<AttachmentRecord>,
    #[serde(default)]
    pub host_authorizations: Vec<A>,
}
