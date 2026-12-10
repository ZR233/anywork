//! `attachments.toml`：会话附件清单的现行格式。
//!
//! 每个 Thread 一份目录。现行（schema 4）类型与编解码由 `catalog` 持有；旧版表只在
//! 迁移边界解码，这里不分派历史版本。目录文件的读取、校验、原子替换、发布与回滚事务
//! 见 `AttachmentCatalogStore`。

mod catalog;

pub use catalog::{
    ATTACHMENT_CATALOG_SCHEMA_VERSION, AttachmentCatalog, AttachmentCatalogV4, ENTITY, VERSION_KEY,
    decode, decode_v4_table, encode,
};
