//! Studio 持久化事实的存储所有者。
//!
//! 本 crate 目前只拥有会话 `resources/` 的不可变字节存储（`resource_store`）；History、Current
//! 与目录事实仍由各自的现役所有者持有，迁移到本 crate 前不在此重复实现。

pub mod resource_store;
