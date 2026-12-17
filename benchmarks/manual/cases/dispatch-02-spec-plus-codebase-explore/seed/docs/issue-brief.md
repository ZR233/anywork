# Issue #412：BurstPool 突发配额借用与排空节点回退隔离

## 背景

近期多租户调度集群在高峰期出现两类问题：
1. 租户触发 `soft_limit`（但尚未触达 `hard_limit`）时直接被拒绝，希望引入全局 `BurstPool` 突发配额池按需借用；
2. 节点进入 `Draining` 或 `Quarantined` 状态并经历 `reconcile_draining_workers` 后，偶发重复提交漏判幂等及回退路径误选非健康节点。

## 目标与验收约束

1. **配置与兼容**：
   - 新增 `FallbackMode::BurstPool`（解析值 `"burst_pool"`），保留 `"none"` 与 `"cross_region"` 兼容；
   - 新增策略开关 `allow_low_priority_burst: bool`（默认 `false`），遵循“租户配置覆盖全局默认”的分层合并规则，旧配置缺省该字段不得报错；
   - 保持 `compat` 中旧版 v1 配置导入路径不破坏既有语义。
2. **优先级与错误码**：
   - `Priority::Low` 默认禁止借用突发池；被拒时须返回独立错误 `BurstDeniedForPriority`（与 `QuotaExceeded`、`NoEligibleWorker` 区分）并写入拒绝审计。
3. **释放幂等与审计顺序**：
   - 借用突发配额成功时须先记 `BurstBorrowed` 再记 `Dispatched`；
   - `complete_job` / `cancel_job` 重复调用须幂等归还突发槽位，不得下溢。
4. **跨模块缺陷**：
   - 排查并修复 `reconcile_draining_workers` 之后对仍活跃 `job_id` 重复 `submit_job` 的幂等失效；
   - 确保所有主路径与回退路径均彻底过滤 `Draining` / `Quarantined` 节点。

## 待结合代码核实的问题

- 现有配置合并、v1 兼容转换和默认值覆盖顺序是否存在隐式覆盖风险？
- 现有配额账本与审计/指标结构在哪些模块耦合，修改公共结构体是否会影响既有调用方或测试？
