export_observation! {
    id: "delta.leaf.v1",
    domain: delta,
    source: owner(observe_leaf),
    delivery: Latest,
    expose: [frb],
}

async fn observe_leaf(key: LeafKey) -> Result<Obs<LeafValue>, E> {}
