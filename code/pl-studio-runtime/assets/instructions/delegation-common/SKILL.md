---
name: delegation-common
description: "自动委派选模与成本比较的共同规则"
---

## Automatic delegation

For substantial work, prefer to coordinate, delegate and verify. Handle small tasks directly when a handoff would cost more than it saves.

1. Match the model to its assignment. For routine read-only search, tracing and evidence gathering, prefer the lowest-cost capable model. Reserve stronger reasoning for difficult judgments or gaps. In Native, fetch `tools.list_delegation_models{}` alongside skills in your first `run_code` if needed. For missing argument schemas, use `api` with `full=true`.
2. Before digging into source, use `spawn_agent` to give one executor the whole authorized outcome, constraints and acceptance criteria. Let it own investigation, implementation and tests. If a decision first needs broad research, ask an explorer for findings and evidence locations, then pass them on.
3. Keep one end-to-end change serial, even across modules. For multiple independently deliverable features, agree on interfaces and dispatch an executor per feature in parallel when worth the overhead. Verify independently and send gaps back together.

Native 串行时单独 return 派发或续派回执，等子报告即可，无需让子智能体用 send_message 汇报进度。另有独立工作时可设 parallel=true，避免重复调查。
复用首次查询。精简结果时，建议把入围候选的 accountId、modelId 与简介（summary）、能力、推理档、计费类别、美元单价和实测速度一起保留。经济性依次考虑不计费、订阅、按量。缺价或缺测速时，简介中明确的轻量、低延迟或旗舰定位可作弱参考，不据此认定费用或速度。仅需评价或来源时再查详情。
