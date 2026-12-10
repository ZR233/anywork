//! Studio 各 SQLite 数据库家族（产品库、calls 账本、History）共享的底层支撑。
//!
//! 只包含与具体存储 owner 无关的打开选项和迁移/数据分类标记，供
//! `pl-studio-storage`、`pl-studio-statistics`（ledger）与迁移工具复用；
//! 不依赖任何上层领域 crate。

pub mod migration_policy;
pub mod sqlite_file;
