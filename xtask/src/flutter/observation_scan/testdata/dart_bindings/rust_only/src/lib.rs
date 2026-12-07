channel_family!(pub MODEL_RUST_A: AgentKey => RustOnlyA, Broadcast(8));
channel_family!(pub MODEL_RUST_B: AgentKey => RustOnlyB, Broadcast(8));

export_observation! {
    id: "rust.only.v1",
    domain: sdk,
    source: family(MODEL_RUST_A),
    expose: [rust],
}

export_observation! {
    id: "http.only.v1",
    domain: sdk,
    source: family(MODEL_RUST_B),
    expose: [http],
}
