self::export_observation! {
    id: "beta.nested.v1",
    domain: beta,
    source: owner(observe_nested),
    delivery: Latest,
    key: NestedKey,
    value: NestedValue,
    expose: [rust],
}

pub(crate) fn observe_nested(
    query: NestedQuery,
) -> Result<impl Observation<NestedValue>, StudioError> {}
