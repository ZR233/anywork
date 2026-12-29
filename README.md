<div align="center">
  <img src="design/assets/anywork-app-icon.png" alt="糊来帮图标" width="104" />
  <h1>糊来帮 · anywork</h1>
  <a href="https://linux.do/"><img src="https://img.shields.io/badge/LINUX%20DO-Community-1C1C1C" alt="LINUX DO 社区" /></a>
  <p><strong>把积攒的模型账号，变成一支能分工、能审查、能交付的 AI 工程团队。</strong></p>
  <p>
    <a href="https://github.com/ZR233/anywork/releases/latest">下载桌面版</a> ·
    <a href="#快速开始">快速开始</a> ·
    <a href="#命令行与评测">命令行与评测</a> ·
    <a href="design/README.md">架构文档</a>
  </p>
</div>

**糊来帮（anywork）** 是用 Rust 和 Flutter 构建的桌面智能体工作台。打开一个本地或 SSH 项目，用自然语言说明目标。简单的事由主智能体直接做；任务需要分工时，它可以派人勘察、实施和审查，让执行者在独立 Git 工作树里改代码，再结合审查意见和测试结果决定怎样交付。

> **当前发布：v6.106.0（2026-12-20）**。该版本提供 Windows x86-64、Linux x86-64 和 macOS Apple Silicon 安装包，并在发布页提供 SHA-256 校验文件。v6.106 还改进了侧边栏整行折叠与点击热区、AGY 逐次调用统计和增量统计视图；同时修复 Responses 故障恢复、超时退避、路由限流分类，以及多会话锁竞争和子智能体终态/唤醒租约问题。

Linux x86-64 发布包内的 `build-info.json` 标示版本为 `6.106.0`，对应提交 `f3a5697f7df0e52685593703de8b034ac9e686dc`。

## 核心能力

| 能力 | 用起来有什么不同 |
| --- | --- |
| **一项任务，多模型分工** | 同时配置订阅、按量 API 和兼容端点。给角色固定模型，或让主智能体按经济、平衡、快速偏好为子任务选模。可让探索、实现和审查使用不同账号与模型。 |
| **团队协作有工作区边界** | 探索者查证现状；工作树执行者可在独立目录修改和验证；审查者查看相同工作区的实际改动。子智能体保留各自的上下文，主会话收集结论与证据。 |
| **按需用工具，费用看得清** | 原生 Code Mode 只查询当前需要的工具，把多步操作写成一段 Lua 异步执行。费用区分按官方费率估算的标准费用和按账号策略计算的实际费用；未知不记成零。 |
| **工作流和项目经验能复用** | 用流程图定义阶段、完成条件与跳转，先离线预演再使用。任务评价可跨会话保存。项目经验可写成技能，模型按需查阅，也可以在 Native 消息中用 `$技能名` 或 `/技能名` 直接加载。 |

### 界面概览

<div align="center">
  <img src="design/assets/readme-workspace.png" alt="糊来帮的项目与会话工作区，左侧项目列表，右侧显示多智能体执行过程" width="100%" />
  <p><em>项目工作区：项目、会话、执行中的智能体和已完成结果集中在同一界面。</em></p>
</div>

<div align="center">
  <img src="design/assets/readme-agent-evaluation.png" alt="糊来帮的子智能体最终评价界面，展示质量评分和评价依据" width="100%" />
  <p><em>协作验收：子智能体的质量评价和最终结论可以保留在项目历史中，便于复核。</em></p>
</div>

<div align="center">
  <img src="design/assets/readme-workflow-canvas.webp" alt="糊来帮的自动工作模式流程图，包含需求评估、方案规划、直接处理、执行实现、集成验证、文档整理、复核验收及终态" width="100%" />
  <p><em>Linux 桌面实拍（素材采集于 v6.90.0）：内置「自动」模式。一句话即可开始，复杂任务可进入规划、实施和验证；也可复制内置模式，改成自己的流程。</em></p>
</div>

## 快速开始

1. **下载并安装。** 在[最新发布页](https://github.com/ZR233/anywork/releases/latest)选对应平台的安装包，可用同页的 `SHA256SUMS.txt` 核对下载。
2. **接入模型。** 打开 **设置 → 账号 → 添加账户**；可以添加支持的 API 账号或 ChatGPT 订阅，也可以在 ACP 标签页接入外部智能体。不同账号的模型、能力与计费方式以实际配置为准。
3. **打开项目，给出一个可验收的目标。** 点击侧栏 **添加项目**，选本地目录或 SSH 服务器上的目录。先用内置的「自动」工作模式。例如：「找出导出流程里最可能导致漏写的地方，给出证据和一个最小回归测试，先不要改代码。」需要分工时，再选子智能体的固定预设或自动选模偏好。

| 平台 | 安装入口 |
| --- | --- |
| Windows x86-64 | 下载 `anywork-<版本>-windows-x86_64-setup.exe`。 |
| Linux x86-64 | 下载 `anywork-<版本>-linux-x86_64.deb`，用系统包管理器安装。支持范围和系统依赖见 [Linux 安装说明](design/23-release-update.md#linux-debian-包与兼容边界)。 |
| macOS Apple Silicon | 新稳定版不再提供 macOS 下载，请从源码构建。当前采用 ad-hoc 签名，未做 Apple 公证，详见 [macOS 安装说明](design/23-release-update.md#macos-apple-silicon-归档与兼容边界)。 |

**在电脑上打开远程文件**　进入已连接的 SSH 会话，在「打开工作区」中选择「映射只读网络盘」。Windows 需要 WinFsp，Linux 需要 FUSE，macOS 需要 macFUSE。可在 SSH 设置中关闭映射。未安装驱动时，仍可在聊天里查看项目图片、下载文件或打开本地副本。副本的修改不会同步到远端。详见[远程文件访问](design/22-ssh-remote.md#226-桌面只读网络盘)。

本地 Git 项目使用系统 Git；SSH 项目还需要 OpenSSH 客户端。升级前先看[存储兼容边界](design/17-studio-storage.md#v2-布局与截断前迁移边界已退役)：只支持文档列出的增量升级，旧 `v2/` 布局不再自动导入。请保留原数据与备份。

<div align="center">
  <img src="design/assets/readme-account-routing.webp" alt="糊来帮添加账户界面，提供 API 和 ACP 入口、OpenAI API 密钥和 ChatGPT 订阅选项，以及原生远程压缩和计费策略设置" width="100%" />
  <p><em>Linux 桌面实拍（素材采集于 v6.90.0）：添加账户。OpenAI Responses 账号可单独设置原生远程压缩；默认「自动」，是否生效取决于实际路由。</em></p>
</div>

## 为工程任务设计

- **代码、工具和文档在同一个工作区。** 本地与 SSH 项目共用命令、文件操作、Git 工作树等工具入口。LSP 用于跳转和查引用，MCP 可扩展工具；生成的 Markdown、图片和其他文件可在时间线打开或导出。见[工具运行时](design/09-tool-runtime.md)与 [SSH 远程开发](design/22-ssh-remote.md)。
- **过程和历史分开看。** 实时状态显示当前推理和工具进度，时间线留存已完成的条目；历史与附件按需读取。上下文复用和按阈值压缩有助于利用供应商的前缀缓存，但实际命中率取决于模型、供应商和任务。见[界面说明](design/19-studio-ui.md)与[用量、计费及缓存](design/06-model.md)。
- **把外部智能体带进工作台。** 原生会话之外，可通过 ACP 接入兼容智能体，例如 Antigravity。飞书机器人可将已授权会话的消息交给桌面端处理。远程派活可能触发本机工具，项目关联不等于系统沙箱，仅授权可信的人和群组。见 [ACP 接入](design/28-acp.md)与[飞书接入及权限边界](design/27-bots.md)。

## 命令行与评测

桌面发布包随附 `anywk`。在已配置账号的环境中，可以在终端执行单任务，并用 `--output-dir` 保留事件、文件、用量与结束结果：

```bash
anywk exec --cwd . --output-dir ./run-export '检查当前分支的改动并列出需要补测的地方'
```

同一个 Studio home 下 CLI 与桌面端互斥；需要并行时使用独立的 `--studio-home`，并配置它自己的账号。团队也可以用配套 Harbor 适配器做本地评测。**v6.90 起，`result.json` 是 v5，`run.json` 与事件记录仍是 v4**；读取导出时请使用对应版本的适配器。见[命令行与导出契约](design/29-cli-harbor.md)和 [Harbor 本地评测指南](integrations/harbor/README.md)。已有实验可从[公开基准记录](benchmarks/harbor/reports/)开始查看。

## 从源码体验与贡献

在仓库根目录执行：

```bash
cargo xtask run-gui         # 构建并启动原生桌面端
cargo xtask run-gui --demo  # 从源码运行演示界面，不需要 API Key
```

- [开发与贡献约定](AGENTS.md) · [Linux Docker 开发环境](docker/linux/README.md)
- [架构索引](design/README.md) · [多智能体协作](design/12-collaboration.md) · [可视化工作流](design/11-thread-mode.md) · [项目技能](design/10-skills.md)
- [发布与更新](design/23-release-update.md) · [许可证（Apache-2.0）](LICENSE)
