请查看 `src/format.rs` 中的 `format_duration_ms` 函数：当输入为 `1050` 毫秒时，当前返回了 `"1.50s"` 而不是 `"1.050s"`。

请直接修复这一格式化缺陷，在 `tests/format_tests.rs` 补充对应边界测试用例并运行 `cargo test` 验证通过，最后简明说明修改原因。
