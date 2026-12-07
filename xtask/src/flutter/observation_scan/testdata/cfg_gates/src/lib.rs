#[cfg(test)]
mod test_only {
    export_observation! {
        id: "cfg.hidden.v1",
        domain: cfg,
        source: owner(observe),
        delivery: Latest,
        expose: [frb],
    }
    fn observe() -> Obs<Hidden> {}
}

#[cfg(not(test))]
mod production_ok {
    export_observation! {
        id: "cfg.ok.v1",
        domain: cfg,
        source: owner(observe),
        delivery: Latest,
        expose: [rust],
    }
    fn observe() -> Obs<Ok> {}
}

#[cfg(any(test, feature = "x"))]
mod maybe_active {
    export_observation! {
        id: "cfg.maybe.v1",
        domain: cfg,
        source: owner(observe),
        delivery: Latest,
        expose: [frb],
    }
    fn observe() -> Obs<Maybe> {}
}
