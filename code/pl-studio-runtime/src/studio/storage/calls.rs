//! CallsStore 已随统计账本 owner 迁入 `pl-studio-statistics::ledger::calls`。
//!
//! 本模块只保留 Runtime 内部引用路径；生产实现只有这一份，不存在第二套账本路径。
pub use pl_studio_statistics::ledger::calls::*;
