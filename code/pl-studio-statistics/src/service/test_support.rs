//! Scripted publication for consumers of the real latest-value feed.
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

pub fn agent_feed(baseline: AgentStatisticsSnapshot) -> (StatisticsPublisher, AgentStatisticsFeed) {
    let agent = baseline.agent.clone();
    let baseline = Arc::new(baseline);
    let (sender, receiver) =
        tokio::sync::watch::channel(Publication::Snapshot(baseline.clone(), None));
    let subscription = AgentStatisticsSubscription {
        agent: agent.clone(),
        receiver,
        baseline: Some(baseline),
        last_revision: None,
    };
    let feed = AgentStatisticsFeed {
        inner: Arc::new(AgentStatisticsFeedInner {
            agent,
            subscription: tokio::sync::Mutex::new(Some(subscription)),
            cancellation: CancellationToken::new(),
        }),
    };
    (StatisticsPublisher(sender), feed)
}
