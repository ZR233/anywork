channel_family!(pub MODEL_SAMPLE: AgentKey => Sample, Broadcast(128));

pub(crate) async fn observe_plain(
    owner: &StatisticsService,
    key: AgentKey,
    cancellation: CancellationToken,
) -> Result<Observation<PlainValue>, StudioError> {
}

export_observation! {
    id: "alpha.plain.v1",
    domain: alpha,
    source: owner(observe_plain),
    delivery: Latest,
    expose: [rust, frb],
}

export_observation! {
    id: "alpha.sample.v1",
    domain: alpha,
    source: family(MODEL_SAMPLE),
    expose: [frb],
}
