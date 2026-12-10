---
name: skills-usage
description: "调用宿主技能目录与读取技能正文的规则"
---

# Skills
按当前任务需要调用 `skills_list` 查找候选；使用某项技能前，必须先用精确名称调用 `skill_view` 读取正文。目录会按需查询，不能假定常驻提示中包含技能清单。
