mod bad_id_upper {
    export_observation! {
        id: "Err.Upper.v1",
        domain: err,
        source: owner(observe),
        delivery: Latest,
        expose: [frb],
    }
    fn observe() -> Obs<UpperValue> {}
}

mod bad_id_single {
    export_observation! {
        id: "solo",
        domain: err,
        source: owner(observe),
        delivery: Latest,
        expose: [frb],
    }
    fn observe() -> Obs<SoloValue> {}
}

mod bad_domain {
    export_observation! {
        id: "err.domain.v1",
        domain: Statistics,
        source: owner(observe),
        delivery: Latest,
        expose: [frb],
    }
    fn observe() -> Obs<DomainValue> {}
}

mod dup_id_a {
    export_observation! {
        id: "err.dup.v1",
        domain: err,
        source: owner(observe),
        delivery: Latest,
        expose: [frb],
    }
    fn observe() -> Obs<DupAValue> {}
}

mod dup_id_b {
    export_observation! {
        id: "err.dup.v1",
        domain: err,
        source: owner(observe),
        delivery: Latest,
        expose: [frb],
    }
    fn observe() -> Obs<DupBValue> {}
}

mod dup_field {
    export_observation! {
        id: "err.field.v1",
        id: "err.field.v2",
        domain: err,
        source: owner(observe),
        delivery: Latest,
        expose: [frb],
    }
    fn observe() -> Obs<FieldValue> {}
}

mod missing_field {
    export_observation! {
        id: "err.missing.v1",
        domain: err,
        source: owner(observe),
        delivery: Latest,
    }
    fn observe() -> Obs<MissingValue> {}
}

mod unknown_field {
    export_observation! {
        id: "err.unknown.v1",
        domain: err,
        bogus: 1,
        source: owner(observe),
        delivery: Latest,
        expose: [frb],
    }
    fn observe() -> Obs<UnknownValue> {}
}

mod bad_delivery {
    export_observation! {
        id: "err.delivery.v1",
        domain: err,
        source: owner(observe),
        delivery: Whenever,
        expose: [frb],
    }
    fn observe() -> Obs<DeliveryValue> {}
}

mod bad_expose_token {
    export_observation! {
        id: "err.expose.v1",
        domain: err,
        source: owner(observe),
        delivery: Latest,
        expose: [web],
    }
    fn observe() -> Obs<ExposeValue> {}
}

mod bad_expose_duplicate {
    export_observation! {
        id: "err.expose_dup.v1",
        domain: err,
        source: owner(observe),
        delivery: Latest,
        expose: [frb, frb],
    }
    fn observe() -> Obs<ExposeDupValue> {}
}

mod bad_source_form {
    export_observation! {
        id: "err.source_form.v1",
        domain: err,
        source: owner,
        delivery: Latest,
        expose: [frb],
    }
}

mod bad_source_kind {
    export_observation! {
        id: "err.source_kind.v1",
        domain: err,
        source: whatever(observe),
        delivery: Latest,
        expose: [frb],
    }
}

mod family_delivery {
    channel_family!(pub FAM: AgentKey => FamDeliveryValue, Latest);
    export_observation! {
        id: "err.family_delivery.v1",
        domain: err,
        source: family(FAM),
        delivery: Latest,
        expose: [frb],
    }
}

mod family_types {
    channel_family!(pub FAM: AgentKey => FamTypesValue, Latest);
    export_observation! {
        id: "err.family_types.v1",
        domain: err,
        source: family(FAM),
        key: AgentKey,
        expose: [frb],
    }
}

mod owner_missing_delivery {
    export_observation! {
        id: "err.owner_delivery.v1",
        domain: err,
        source: owner(observe),
        expose: [frb],
    }
    fn observe() -> Obs<OwnerDeliveryValue> {}
}

mod owner_not_found {
    export_observation! {
        id: "err.not_found.v1",
        domain: err,
        source: owner(missing_fn),
        delivery: Latest,
        expose: [frb],
    }
}

mod generic_key {
    export_observation! {
        id: "err.generic.v1",
        domain: err,
        source: owner(observe),
        delivery: Latest,
        expose: [frb],
    }
    fn observe(key: Vec<AgentKey>) -> Obs<GenericValue> {}
}

mod bad_value_type {
    export_observation! {
        id: "err.value.v1",
        domain: err,
        source: owner(observe),
        delivery: Latest,
        value: Vec<BadValue>,
        expose: [frb],
    }
    fn observe() -> Obs<BadValueTypeValue> {}
}

mod t_conflict_a {
    export_observation! {
        id: "err.t_a.v1",
        domain: err_left,
        source: owner(observe),
        delivery: Latest,
        expose: [frb],
    }
    fn observe() -> Obs<Shared> {}
}

mod t_conflict_b {
    export_observation! {
        id: "err.t_b.v1",
        domain: err_right,
        source: owner(observe),
        delivery: Latest,
        expose: [frb],
    }
    fn observe() -> Obs<Shared> {}
}

mod domain_conflict_a {
    export_observation! {
        id: "err.name_a.v1",
        domain: err_same,
        source: owner(observe),
        delivery: Latest,
        expose: [rust],
    }
    fn observe() -> Obs<one::Shared> {}
}

mod domain_conflict_b {
    export_observation! {
        id: "err.name_b.v1",
        domain: err_same,
        source: owner(observe),
        delivery: Latest,
        expose: [rust],
    }
    fn observe() -> Obs<two::Shared> {}
}

#[cfg(feature = "err_feature")]
mod cfg_gated {
    export_observation! {
        id: "err.cfg.v1",
        domain: err,
        source: owner(observe),
        delivery: Latest,
        expose: [frb],
    }
    fn observe() -> Obs<CfgValue> {}
}

#[cfg_attr(feature = "err_feature", cfg(unix))]
mod cfg_attr_gated {
    export_observation! {
        id: "err.cfg_attr.v1",
        domain: err,
        source: owner(observe),
        delivery: Latest,
        expose: [frb],
    }
    fn observe() -> Obs<CfgAttrValue> {}
}

mod impl_level {
    struct Owner;
    impl Owner {
        export_observation! {
            id: "err.impl.v1",
            domain: err,
            source: owner(observe),
            delivery: Latest,
            expose: [frb],
        }
    }
}

mod old_macro {
    export_channel! {
        id: "err.old.v1",
        domain: err,
        source: owner(observe),
        delivery: Latest,
        expose: [frb],
    }
}

mod unit_value_frb {
    export_observation! {
        id: "err.unit_value.v1",
        domain: err,
        source: owner(observe),
        delivery: Latest,
        value: (),
        expose: [frb],
    }
    fn observe() -> Obs<UnitValue> {}
}
