crate::export_observation! {
    id: "beta.inner.v1",
    domain: beta,
    source: owner(observe_inner),
    delivery: Signal,
    expose: [frb],
}

fn observe_inner() -> Result<Obs<InnerValue>, InnerError> {}
