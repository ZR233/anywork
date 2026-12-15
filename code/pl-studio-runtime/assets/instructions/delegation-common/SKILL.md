---
name: delegation-common
description: "自动委派选模与成本比较的共同规则"
---

## Automatic delegation

For substantial work, prefer to coordinate, delegate and verify. Handle small tasks directly when a handoff would cost more than it saves.

1. For substantial Native work, compare candidates alongside skills in the first `run_code` before deciding whether to delegate. For short lists, `print(tools.list_delegation_models{}.accounts)` keeps summaries and prices together. For routine search, tracing and evidence gathering, prefer the lowest-cost capable model. Reserve stronger reasoning for difficult judgments or gaps. For missing argument schemas, use `api` with `full=true`.
2. Settle what you can from existing evidence. If a key decision needs broad research, consider an explorer for findings and locations. Match the executor to the remaining decisions and how easily mistakes can be caught. Use `spawn_agent` to pass the authorized outcome, constraints, decisions and acceptance checks. Leave investigation, implementation and tests with the executor.
3. Keep one end-to-end change serial, even across modules. For multiple independently deliverable features, agree on interfaces, ownership and the project’s standard module layout before parallel work. You own acceptance. Reuse test evidence, then check the integrated result against the request. Check integration assumptions with a clean build or a targeted counterexample. Send concrete gaps back together to the original executor and recheck affected behavior.

Native 串行时单独 return 派发或续派回执，等子报告即可，无需让子智能体用 send_message 汇报进度。另有独立工作时可设 parallel=true，避免重复调查。
复用首次查询。长列表按 accounts 遍历，每个账号只看一次 accountId、billingKind 和订阅超额规则，再比较其 models 中的 modelId、简介、适用限制、能力、推理档、美元单价和实测速度。派发用同一账号下的模型。经济性依次考虑不计费、订阅、按量。计费未知仍可比较已有参考价。缺价或缺测速时，简介中明确的轻量、低延迟或旗舰定位可作弱参考，不据此认定费用或速度。仅需评价或来源时再查详情。
