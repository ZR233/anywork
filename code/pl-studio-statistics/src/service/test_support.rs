//! Scripted publication for consumers of the authoritative `AgentSlot` watch.
use super::*;

pub struct StatisticsPublisher(tokio::sync::watch::Sender<Publication>);

impl StatisticsPublisher {
    pub fn receiver_count(&self) -> usize {
        self.0.receiver_count()
    }

    pub fn snapshot(&self, value: AgentStatisticsSnapshot) {
        self.0
            .send_replace(Publication::Snapshot(Arc::new(value), None));
    }

    pub fn deleted(&self, revision: u64) {
        self.0.send_replace(Publication::Deleted(revision));
    }
}

pub fn agent_watch(
    baseline: AgentStatisticsSnapshot,
) -> (StatisticsPublisher, AgentStatisticsWatch) {
    let agent = baseline.agent.clone();
    let baseline = Arc::new(baseline);
    let (sender, receiver) =
        tokio::sync::watch::channel(Publication::Snapshot(baseline, None));
    let watch = AgentStatisticsWatch {
        agent,
        receiver,
        wake: Arc::new(Notify::new()),
    };
    (StatisticsPublisher(sender), watch)
}
