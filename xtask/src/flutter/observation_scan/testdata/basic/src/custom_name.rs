export_observation! {
    id: "gamma.global.v1",
    domain: gamma,
    source: owner(observe_global),
    delivery: Latest,
    expose: [http],
}

pub fn observe_global() -> Observation<GlobalValue> {}
