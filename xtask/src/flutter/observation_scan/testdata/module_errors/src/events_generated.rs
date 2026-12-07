export_observation! {
    id: "generated.leftover.v1",
    domain: generated,
    source: owner(observe),
    delivery: Latest,
    expose: [frb],
}

fn observe() -> Obs<Leftover> {}
