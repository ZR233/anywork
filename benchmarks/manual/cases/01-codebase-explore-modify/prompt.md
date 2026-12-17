请基于当前 `dispatch_hub` 仓库完成以下功能扩展与缺陷修复，并确保所有既有测试及新增边界测试均通过：

## 1. 新增 `BurstPool` 突发配额借用回退模式

当前路由策略仅支持 `FallbackMode::None` 与 `FallbackMode::CrossRegion`。请扩展支持 `FallbackMode::BurstPool`（配置解析字段值为 `"burst_pool"`，保留现有 `"none"` 与 `"cross_region"` 的兼容解析）：

1. **优先级与配置合并约束**：
   - 在路由策略配置中新增布尔选项 `allow_low_priority_burst`（默认 `false`），遵循仓库现有的分层配置合并优先级（租户策略覆盖全局默认；兼容旧配置缺省不报错）。
   - `Priority::Low` 的作业默认**禁止**借用突发配额池；只有当生效策略的 `allow_low_priority_burst == true` 时才允许。
   - 若作业在正常配额/主区域无法直接满足且本应走 `BurstPool`，但因低优先级被策略禁止借用突发池，须返回独立错误 `DispatchError::BurstDeniedForPriority { job_id, tenant_id }`（`code()` 返回 `"burst_denied_for_priority"`，与 `QuotaExceeded`、`NoEligibleWorker` 区分），并写入 `AuditEvent::Rejected`（原因为 `"burst_denied_for_priority"`）。
2. **借用与路由顺序**：
   - 当主区域没有可用健康节点，或租户已达到 `soft_limit`（但仍严格低于 `hard_limit`）且全局突发池有剩余槽位时：
     - 若需借用突发配额（租户已达 `soft_limit` 且未达 `hard_limit`），先检查突发池剩余容量与优先级资格；
     - 优先尝试主区域内满足能力与容量要求的健康节点；
     - 若主区域无合适健康节点且生效策略允许跨区回退（`allow_cross_region_fallback == true`），按现有评分器确定性排序规则尝试其他区域的健康节点（若租户达到 `soft_limit` 则同时借用突发槽位）。
3. **租约、释放幂等、审计顺序与指标**：
   - 在 `DispatchLease` 上记录 `used_burst: bool`。
   - 调用 `complete_job` 或 `cancel_job` 时，如该租约借用了突发配额，必须归还全局突发池槽位；重复调用 `complete_job` / `cancel_job` 必须幂等，不得下溢或重复归还。
   - 使用突发配额成功调度时，必须在 `AuditEvent::Dispatched` **之前**记录一条 `AuditEvent::BurstBorrowed` 事件（携带一致的 `job_id`、`tenant_id`、`worker_id`、`region`）。
   - 在指标快照中新增 `burst_dispatches` 计数；若该次调度同时发生了跨区回退，既要递增 `burst_dispatches` 也要递增 `cross_region_fallbacks`。

## 2. 修复两处跨模块缺陷

1. **重复提交作业的幂等性与排空节点泄漏**：
   - 调查作业重复提交（相同 `job_id` 在仍处于活跃状态时再次 `submit_job`）在经过 `reconcile_draining_workers` 之后的实际行为：即使原所在节点已被标记为 `Draining`，对仍活跃的 `job_id` 重复提交也应幂等返回已有 `DispatchLease`，不得重复分配新租约、不得重复扣减租户配额，也不得重复写入 `AuditEvent::Dispatched`。
2. **回退路径过滤非健康节点**：
   - 调查跨区/突发回退路由筛选候选节点时的状态过滤逻辑，确保 `WorkerState::Draining` 与 `WorkerState::Quarantined` 节点在主路径和所有回退路径下都不会承接新作业。

## 3. 测试与交付要求

- 保持仓库所有已有公共 API 兼容、所有既有测试通过。
- 为上述新特性和缺陷修复补充覆盖关键边界与反例的单元测试/集成测试，并实际运行 `cargo test` 验证通过。
- 最终简明总结修改点、受影响模块、测试验证结果及任何注意事项。
