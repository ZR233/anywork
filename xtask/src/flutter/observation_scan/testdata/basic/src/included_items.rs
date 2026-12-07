// Items merged into the crate root by the include! in lib.rs.
export_observation! {
    id: "alpha.root.v1",
    domain: alpha,
    source: owner(observe_root),
    delivery: Latest,
    expose: [frb],
}

pub fn observe_root() -> Observation<RootValue> {}
