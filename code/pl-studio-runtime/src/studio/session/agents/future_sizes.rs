use super::*;

use crate::test_support::bounded_future as bounded;

#[test]
fn spawn_handoff_future_remains_bounded() {
    // Inspect the real trait future, including its managed-operation handoff.
    // The closure is never called: no fixture resources or leaked host are needed.
    bounded(
        "StudioAgentHost spawn handoff",
        |(host, context, request): (&'static StudioAgentHost, AgentCallContext, AgentSpawn)| {
            host.spawn(context, request)
        },
    );
}
