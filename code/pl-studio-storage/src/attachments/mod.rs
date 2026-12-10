//! `attachments.toml`：会话附件清单的现行格式与发布事务。
//!
//! 每个 Thread 一份目录。现行（schema 4）类型与编解码由 `catalog` 持有，旧版表只在
//! 迁移边界解码，这里不分派历史版本。目录文件的读取、校验、原子替换、发布与回滚由
//! `AttachmentCatalogStore` 在按 Thread 的读写门内完成；宿主只提供目录位置、会话身份
//! 与授权条目，不持有事务顺序。

mod catalog;
mod catalog_store;

pub use catalog::{
    ATTACHMENT_CATALOG_SCHEMA_VERSION, AttachmentCatalog, AttachmentCatalogV4, ENTITY, VERSION_KEY,
    decode, decode_v4_table, encode,
};
pub use catalog_store::{
    AttachmentAuthorization, AttachmentCatalogHost, AttachmentCatalogLocation,
    AttachmentCatalogStore, AttachmentPublication, AttachmentPublicationUncertain, LegacyUpgrade,
    MAX_PREVIEW_BYTES, is_common_image_media_type,
};

#[cfg(feature = "test-support")]
pub use catalog_store::AttachmentWriteFault;
