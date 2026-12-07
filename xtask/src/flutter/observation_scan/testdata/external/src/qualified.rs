export_observation! {
    id: "ext.family.v1",
    domain: ext,
    source: family(pl_studio_statistics::SAMPLE),
    delivery: Broadcast,
    key: AgentKey,
    value: Snapshot,
    expose: [frb],
}

export_observation! {
    id: "ext.owner.v1",
    domain: ext,
    source: owner(crate::somewhere::observe),
    delivery: Latest,
    key: SessionId,
    value: Costs,
    expose: [rust],
}

export_observation! {
    id: "ext.alias.v1",
    domain: ext,
    source: owner(pl_studio_statistics::open_alias),
    delivery: Latest,
    key: AgentKey,
    value: Alias,
    expose: [frb],
}
