//! OpenAPI descriptions for billing types whose owners do not derive ToSchema.
//! The HTTP and SSE bodies still serialize the owners' types directly.

use serde_json::{Value, json};
use utoipa::openapi::{OpenApi, Ref, RefOr, schema::Schema};

fn schema(value: Value) -> RefOr<Schema> {
    serde_json::from_value(value).expect("static billing OpenAPI schema")
}

fn reference(name: &str) -> Value {
    json!({"$ref": format!("#/components/schemas/{name}")})
}

fn object(properties: Value, required: &[&str]) -> Value {
    json!({"type": "object", "properties": properties, "required": required})
}

fn array(items: Value) -> Value {
    json!({"type": "array", "items": items})
}

fn nullable(value: Value) -> Value {
    json!({"anyOf": [value, {"type": "null"}]})
}

pub(crate) fn complete(openapi: &mut OpenApi) {
    let schemas = &mut openapi
        .components
        .get_or_insert_with(Default::default)
        .schemas;
    // Use the same schema already embedded in the model catalog rather than describing the
    // canonical policy twice. Runtime DTOs currently contain opaque schema placeholders.
    let Some(RefOr::T(Schema::Object(model))) = schemas.get("ModelDescriptor") else {
        unreachable!("the Studio OpenAPI registers ModelDescriptor");
    };
    let policy = model.properties["billingPolicy"].clone();
    schemas.insert("BillingPolicy".into(), policy);

    let billing_ref = reference("BillingPolicy");
    for (owner, fields, nullable_fields) in [
        (
            "StudioAccountSettings",
            &["billingPolicy", "inferredBillingPolicy"][..],
            &["billingPolicyOverride"][..],
        ),
        (
            "AccountSummary",
            &[][..],
            &["billingPolicy", "billingPolicyOverride"][..],
        ),
        (
            "AccountSettingsUpdate",
            &[][..],
            &["initialBillingPolicy"][..],
        ),
        (
            "SetAccountBillingPolicyRequest",
            &[][..],
            &["billingPolicy"][..],
        ),
        ("AcpAccountSettings", &[][..], &["billingPolicy"][..]),
        ("AcpAccountUpdate", &[][..], &["billingPolicy"][..]),
    ] {
        if let Some(RefOr::T(Schema::Object(component))) = schemas.get_mut(owner) {
            for field in fields {
                component.properties.insert(
                    (*field).into(),
                    Ref::from_schema_name("BillingPolicy").into(),
                );
            }
            for field in nullable_fields {
                component
                    .properties
                    .insert((*field).into(), schema(nullable(billing_ref.clone())));
            }
        }
    }

    let uint = json!({"type": "integer", "minimum": 0});
    let text = json!({"type": "string"});
    let boolean = json!({"type": "boolean"});
    let decimal = json!({"type": "string", "pattern": "^(0|[1-9][0-9]*)([.][0-9]*[1-9])?$"});
    let record = |keys: &[&str]| {
        object(
            Value::Object(
                keys.iter()
                    .map(|key| ((*key).to_owned(), uint.clone()))
                    .collect(),
            ),
            keys,
        )
    };
    let identity = |keys: &[&str]| {
        object(
            Value::Object(
                keys.iter()
                    .map(|key| ((*key).to_owned(), text.clone()))
                    .collect(),
            ),
            keys,
        )
    };

    let record_coverage = record(&[
        "knownNonzeroRecords",
        "zeroCostRecords",
        "unknownRecords",
        "estimatedRecords",
        "confirmedRecords",
        "coveredBySessionReport",
    ]);
    let report = object(
        json!({
            "session": identity(&["accountId", "externalSessionId"]),
            "currency": text,
            "kind": {"type": "string", "enum": ["standard", "actual", "unclassified"]},
            "coveredScope": nullable(record(&["start", "end"])),
            "unresolvedScope": array(json!({"type": "string", "enum": [
                "unclassified", "unspecifiedCoverage", "ambiguousOverlap", "adoptedPrefix",
                "currencyChanged", "staleExecution", "outOfOrder", "regression", "conflict", "arithmetic"
            ]})),
            "estimatedReports": uint,
            "confirmedReports": uint
        }),
        &[
            "session",
            "currency",
            "kind",
            "coveredScope",
            "unresolvedScope",
            "estimatedReports",
            "confirmedReports",
        ],
    );
    let coverage = object(
        json!({
            "knownNonzeroRecords": uint,
            "zeroCostRecords": uint,
            "unknownRecords": uint,
            "nativeAttempts": record_coverage,
            "acpPrompts": record_coverage,
            "sessionReports": array(report),
            "hasUnresolvedReports": boolean,
            "arithmeticGap": boolean,
            "recordConflict": boolean
        }),
        &[
            "knownNonzeroRecords",
            "zeroCostRecords",
            "unknownRecords",
            "nativeAttempts",
            "acpPrompts",
            "sessionReports",
            "arithmeticGap",
            "recordConflict",
        ],
    );
    let amount = object(
        json!({
            "currency": text,
            "knownAmount": decimal,
            "estimatedAmount": nullable(decimal.clone()),
            "confirmedAmount": nullable(decimal.clone())
        }),
        &["currency", "knownAmount"],
    );
    let totals = object(
        json!({
            "amounts": array(amount),
            "coverage": coverage,
            "completeness": {"type": "string", "enum": ["empty", "completeZero", "complete", "partial", "unknown"]}
        }),
        &["amounts", "coverage", "completeness"],
    );
    let costs = object(
        json!({
            "standard": reference("CostTotals"),
            "actual": reference("CostTotals")
        }),
        &["standard", "actual"],
    );
    let health_fields = [
        "liveGap",
        "statisticsPending",
        "statisticsGap",
        "readFailed",
        "measurementUnavailable",
    ];
    let health = object(
        Value::Object(
            health_fields
                .iter()
                .map(|key| ((*key).to_owned(), boolean.clone()))
                .collect(),
        ),
        &health_fields,
    );
    let projection = object(
        json!({
            "revision": uint,
            "costs": reference("CostSummary"),
            "groups": {"type": "array", "items": {}, "maxItems": 0},
            "health": health
        }),
        &["revision", "costs", "groups", "health"],
    );
    let agent_snapshot = object(
        json!({
            "agent": identity(&["sessionId", "agentId"]),
            "ownerEpoch": text,
            "revision": uint,
            "committedRevision": uint,
            "updatedAt": {"type": "integer"},
            "active": {"type": ["object", "null"]},
            "context": {"type": ["object", "null"]},
            "lastCompleted": {"type": ["object", "null"]},
            "totals": {"type": "object"},
            "costs": reference("CostSummary"),
            "health": health
        }),
        &[
            "agent",
            "ownerEpoch",
            "revision",
            "committedRevision",
            "updatedAt",
            "totals",
            "costs",
            "health",
        ],
    );
    let session_snapshot = object(
        json!({
            "rootThreadId": text,
            "costs": reference("CostSummary"),
            "purposeCosts": array(object(json!({
                "purpose": nullable(text.clone()), "costs": reference("CostSummary")
            }), &["costs"]))
        }),
        &["rootThreadId", "costs", "purposeCosts"],
    );
    for (name, value) in [
        ("CostTotals", totals),
        ("CostSummary", costs),
        ("AgentStatisticsSnapshot", agent_snapshot),
        ("StudioSessionCostSnapshot", session_snapshot),
        ("GlobalCostProjection", projection),
    ] {
        schemas.insert(name.into(), schema(value));
    }
}

#[cfg(test)]
mod tests {
    use axum::response::IntoResponse;
    use serde_json::{Value, json};

    #[tokio::test]
    async fn cost_json_and_openapi_preserve_precision_currency_and_completeness()
    -> anyhow::Result<()> {
        let decimal = "0.0000000000000000000000000001";
        let mut wire = serde_json::to_value(pl_studio_runtime::CostSummary::default())?;
        wire["standard"]["completeness"] = json!("partial");
        wire["standard"]["coverage"]["unknownRecords"] = json!(1);
        wire["standard"]["amounts"] = json!([
            {"currency": "EUR", "knownAmount": decimal, "estimatedAmount": decimal, "confirmedAmount": null},
            {"currency": "USD", "knownAmount": "1.25", "estimatedAmount": null, "confirmedAmount": "1.25"}
        ]);
        wire["actual"]["completeness"] = json!("completeZero");
        wire["actual"]["coverage"]["zeroCostRecords"] = json!(3);
        let canonical: pl_studio_runtime::CostSummary = serde_json::from_value(wire.clone())?;
        let response = axum::Json(canonical).into_response();
        let roundtrip: Value =
            serde_json::from_slice(&axum::body::to_bytes(response.into_body(), 16_384).await?)?;
        assert_eq!(roundtrip, wire);

        let api = serde_json::to_value(crate::openapi_document())?;
        let schemas = &api["components"]["schemas"];
        assert_eq!(
            schemas["CostTotals"]["properties"]["amounts"]["items"]["properties"]["knownAmount"]["type"],
            "string"
        );
        let put = &api["paths"]["/api/v1/settings/account-billing-policy"]["put"];
        assert_eq!(put["operationId"], "settings.setAccountBillingPolicy");
        assert_eq!(
            put["requestBody"]["content"]["application/json"]["schema"]["$ref"],
            "#/components/schemas/SetAccountBillingPolicyRequest"
        );
        let request = &schemas["SetAccountBillingPolicyRequest"];
        assert!(
            request["required"]
                .as_array()
                .is_some_and(|required| required.contains(&json!("billingPolicy")))
        );
        assert_eq!(
            request["properties"]["billingPolicy"]["anyOf"][1]["type"],
            "null"
        );
        assert_eq!(
            schemas["BillingPolicy"]["oneOf"][1]["properties"]["kind"]["enum"],
            json!(["subscription"])
        );
        assert_eq!(
            schemas["ModelPriceTierDto"]["properties"]["inputPerMtok"]["type"],
            "string"
        );
        Ok(())
    }
}
