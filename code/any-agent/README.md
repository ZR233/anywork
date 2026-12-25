# any-agent

`any-agent` 是糊来帮和外部 Rust 应用共用的原生 Agent SDK。它默认在内存运行。Native 模型使用 `run_code`、`api`、`task`、`wait` 和 `return_control_now`。宿主可提供自己的指令、模型路由和 Lua 业务工具。

模型向 `run_code` 提交原始 Lua，例如 `return proc.wait(tools.exec{purpose='确认当前工作目录', command="pwd"})`。`exec` 的 `purpose` 必须是使用会话语言描述动作和目标的非空单行，不复述命令或预告结果。调用方实现模型适配时，交给 Native Program 注册的载荷是 `text/plain` v1。只支持 Function Calling 的供应商通过 `{"input":"..."}` 承载同一源码。

首版以 Git revision 交付。在 `Cargo.toml` 中锁定到含本 crate 的完整提交。

```toml
[dependencies]
any-agent = { git = "https://github.com/ZR233/anywork.git", rev = "<commit>" }
pl-tool = { git = "https://github.com/ZR233/anywork.git", rev = "<commit>" }
```

```rust,no_run
use any_agent::{Agent, ModelTarget};
use pl_tool::lua::LuaTool;

async fn answer(api_key: String) -> Result<(), Box<dyn std::error::Error>> {
    let agent = Agent::builder(ModelTarget::openai(api_key, "gpt-6-luna"))
        .register_tool(LuaTool::new().registration()?)
        .build()
        .await?;
    let turn = agent.prompt("用一句话解释光合作用。").await;
    agent.close().await?;
    println!("{}", turn?.text);
    Ok(())
}
```

使用现有账号目录时，先由宿主解析账号与路由，再用 `ModelTarget::from_route` 传入冻结结果。目录、路由和模型错误类型可从 `any_agent::model` 导入。宿主继续拥有凭据的读取与刷新。

更新现有执行所有者的模型时，可用 `ModelTarget::runtime_model` 准备目标和可选折叠策略。将结果传给 `RuntimeBundle::model_only`，再调用 `AgentHost::apply_runtime_update` 安装。随工具目录更新的模型可见事实通过 `RuntimeTools::facts` 提交。

`#[any_agent::tool]` 和 `#[any_agent::tool_args]` 提供 typed 工具入口。`AgentBuilder::tool` 注册 Lua 业务工具，`tool_with_options` 可声明审批策略。Builder 装配固定控制入口。`prompt().stream()` 可读文本增量、工具状态、交互与最终结果。丢弃流会结束读取，`interrupt` 会请求停止对应轮次。

`start_build` 和 `start_restore` 适用于需要取消等待的宿主。保留操作句柄即可再次 `wait` 并接收同一个构建结果。失败回执可能携带待关闭资源，可用它重试清理。已启动的构建被弃置时，清理任务在原 Tokio runtime 上重试关闭未领取的资源。

`Agent.host()` 使用同一个执行所有者。`apply_runtime_update` 返回安装回执。`observe` 获取同一次发布的快照与游标，后续提交按原顺序读取。出现 `EventGap` 时，有可靠存储的宿主可以补读历史，再从新的游标继续。内存中的历史窗口会移除老记录。每次提交的 `billing()` 保留原始计费身份和未知用量，`Turn.billing` 汇总轮次结束前已经提交且归属于该轮的结算。

`export_state()` 捕获逻辑状态。调用方可序列化和保存 `AgentState`，并用 `Agent::restore` 或 `Agent::restore_without_model` 恢复为暂停态。运行服务由宿主显式安装，History 交接和 Current 保存分别确认。使用 `close()` 等待执行和资源释放。

需要从已提交的对话继续探索时，宿主可调用 `saved.fork_conversation(new_id, ForkCachePolicy::Inherit)?`，再用 `Agent::restore` 打开独立分支。选择 `Independent` 可单独计算缓存键。仅在有权复用整个上下文和相关资源时分支，空白任务或摘录交接直接新建 Agent。分支保留当前对话窗口，不接管原线程的任务、权限或用量。自定义模型适配器应使用 `ModelRequest.cache_scope_id` 确定缓存归属，使用 `thread_id` 记录实际执行者。

从 `pl-core` 升级的宿主应分别迁移执行句柄、模型端口及历史查询。Studio 和 Mai 的旧库需走对应的离线迁移入口。保存与恢复约定见 [会话状态和历史](../../design/15-session-storage.md)，宿主与工具扩展见 [Agent SDK 契约](../../design/16-core-contracts.md)。
