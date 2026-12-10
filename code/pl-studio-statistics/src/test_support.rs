//! 统计域内的共享测试夹具：标准费用构造、ACP 观察 JSON 与 Native 控制工具装配。
//!
//! 夹具只服务本 crate 的单元测试；生产路径不依赖它们，也不反向依赖 Runtime 的存储域。

use std::sync::Arc;

pub(crate) use crate::ledger::calls::test_support::estimated_usd;

/// 采集 `tracing` 事件文本的最小订阅者：只保留事件字段，供账本回归断言读取路径。
#[derive(Clone, Default)]
pub(crate) struct TraceCollector(Arc<std::sync::Mutex<Vec<String>>>);

impl TraceCollector {
    /// 装成当前线程的默认订阅者。
    pub(crate) fn dispatch(&self) -> tracing::Dispatch {
        tracing::Dispatch::new(self.clone())
    }

    /// 取走包含给定操作名的全部事件行。
    pub(crate) fn take(&self, operation: &str) -> Vec<String> {
        let buffered = std::mem::take(&mut *self.0.lock().unwrap());
        buffered
            .into_iter()
            .filter(|line| line.contains(operation))
            .collect()
    }
}

impl tracing::Subscriber for TraceCollector {
    fn enabled(&self, _metadata: &tracing::Metadata<'_>) -> bool {
        true
    }

    fn new_span(&self, _span: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }

    fn record(&self, _span: &tracing::span::Id, _values: &tracing::span::Record<'_>) {}

    fn record_follows_from(&self, _span: &tracing::span::Id, _follows: &tracing::span::Id) {}

    fn event(&self, event: &tracing::Event<'_>) {
        let mut fields = EventFields::default();
        event.record(&mut fields);
        self.0.lock().unwrap().push(fields.render());
    }

    fn enter(&self, _span: &tracing::span::Id) {}

    fn exit(&self, _span: &tracing::span::Id) {}
}

#[derive(Default)]
struct EventFields(Vec<(String, String)>);

impl EventFields {
    fn render(&self) -> String {
        self.0
            .iter()
            .map(|(name, value)| format!("{name}={value}"))
            .collect::<Vec<_>>()
            .join(" ")
    }
}

impl tracing::field::Visit for EventFields {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        self.0.push((field.name().to_owned(), format!("{value:?}")));
    }
}

/// ACP 终态观察的 JSON 夹具：估算来源、部分用量与固定时间戳。
pub(crate) fn acp_observation_json(
    record: &str,
    run: Option<&str>,
    output: u64,
    millis: u64,
) -> String {
    serde_json::json!({
        "recordId": record, "unit":"acpPrompt", "source":"acpTextEstimate", "outcome":"succeeded",
        "completedAt":1_700_000_000_i64, "accountId":"agy", "configuredModel":"gemini",
        "correlation":{"runId":run}, "usage":{"outputTokens":output},
        "timing": crate::TimingObservation {
            response_millis: Some(millis),
            first_output_source: crate::FirstOutputSource::Unobserved,
            ..Default::default()
        }, "usageStatus":"partial", "evidence":"estimated",
        "costs": crate::UsageCosts::default()
    })
    .to_string()
}

/// Native 目录要求的控制工具装配；与 Runtime 共用同一份 pl-tool 夹具，不另建一份。
#[cfg(test)]
#[expect(
    dead_code,
    reason = "the shared fixture also serves the tool-call binding host"
)]
#[path = "../../pl-tool/tests/support/binding_host.rs"]
mod test_fixture_binding_host;

/// 每次模型请求都带的五个内置控制工具。
#[cfg(test)]
pub(crate) fn native_tools() -> Vec<any_agent::tool::opaque::Registration> {
    test_fixture_binding_host::native_tools(pl_tool::lua::LuaTool::new(), [])
}
