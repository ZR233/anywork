export_observation! {
    id: "gamma.helper.v1",
    domain: gamma,
    source: owner(observe_helper),
    delivery: Latest,
    expose: [rust],
}

fn observe_helper(key: HelperKey) -> Wrapped<HelperValue> {}
