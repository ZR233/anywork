//! Native controls and Program-only interaction/report helpers.
pub mod api;
pub mod request_user_input;
pub mod return_control_now;
pub mod submit_report;
pub mod task_control;
pub mod wait;

use crate::{
    binding::{BindingError, ToolCallPolicy, TypedTool, prepare_native_tool, prepare_registration},
    context::OpaquePayload,
    tool::{
        ToolOutput,
        opaque::{CallContext, Registration, RegistryError, ToolError},
    },
};
use serde_json::{Value, json};
use std::{collections::BTreeMap, time::Duration};

/// Scheduling policy for a running program, independent of cancellation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ProgramWake {
    #[default]
    Disabled,
    /// An implicit idle reminder may wait for an explicitly bounded process observation.
    DefaultIdle(Duration),
    /// Notify once per interval without a nested tool completion. Output never postpones it.
    Idle(Duration),
    Periodic(Duration),
}

impl ProgramWake {
    pub(crate) fn first(self) -> Option<Duration> {
        match self {
            Self::Disabled => None,
            Self::DefaultIdle(delay) | Self::Idle(delay) | Self::Periodic(delay) => Some(delay),
        }
    }

    pub(crate) fn interval(self) -> Option<Duration> {
        match self {
            Self::Periodic(delay) => Some(delay),
            Self::Disabled | Self::DefaultIdle(_) | Self::Idle(_) => None,
        }
    }
}

/// Validated Program timing supplied by the Lua author before Owner admission.
#[derive(Debug, Clone, Copy)]
pub struct ProgramTiming {
    pub wake: ProgramWake,
    pub timeout: Option<Duration>,
}

/// Transfers the host's `run_code` author to the Native Program control boundary.
pub fn register_run_code(
    registration: Registration,
    validate: fn(&OpaquePayload) -> Result<ProgramTiming, ToolError>,
) -> Result<Registration, RegistryError> {
    registration.into_program_control(validate)
}

fn register_native<T>(tool: T) -> Result<Registration, BindingError>
where
    T: TypedTool<Context = CallContext, Output = ToolOutput, Error = ToolError>,
{
    let prepared = prepare_native_tool::<T>()?;
    let registration =
        prepare_registration(T::NAME, prepared.definition(), ToolCallPolicy::DirectOnly)?;
    Ok(registration.attach(pl_agent_tool::ToolHandle::new(prepared.attach(tool))))
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum ControlInputError {
    #[error("invalid control argument")]
    InvalidArgument,
    #[error("pagination cursor is stale or invalid")]
    StaleCursor,
}

fn page_limit(limit: Option<usize>, default: usize, max: usize) -> Result<usize, ToolError> {
    let limit = limit.unwrap_or(default);
    if (1..=max).contains(&limit) {
        Ok(limit)
    } else {
        Err(ToolError::new(ControlInputError::InvalidArgument))
    }
}

fn page_start(cursor: Option<&str>, generation: &str, len: usize) -> Result<usize, ToolError> {
    let Some(cursor) = cursor else {
        return Ok(0);
    };
    cursor
        .split_once(':')
        .filter(|(bound, _)| *bound == generation)
        .and_then(|(_, offset)| offset.parse::<usize>().ok())
        .filter(|start| *start < len)
        .ok_or_else(|| ToolError::new(ControlInputError::StaleCursor))
}

// Providers require a root object. Project every allowed field without narrowing the union,
// and leave cross-field constraints on the original closed branches.
fn object_union(schema: &mut schemars::Schema) {
    let object = schema.as_object_mut().expect("input schema object");
    let variants = object
        .get("anyOf")
        .or_else(|| object.get("oneOf"))
        .and_then(Value::as_array)
        .expect("input schema union");
    let mut field_schemas = BTreeMap::<_, Vec<&Value>>::new();
    for variant in variants {
        let Some(properties) = variant.get("properties").and_then(Value::as_object) else {
            continue; // A closed empty-object branch need not declare properties.
        };
        for (name, schema) in properties {
            let schemas = field_schemas.entry(name.clone()).or_default();
            if !schemas.contains(&schema) {
                schemas.push(schema);
            }
        }
    }
    let properties = field_schemas
        .into_iter()
        .map(|(name, schemas)| {
            let schema = match schemas.as_slice() {
                [only] => (*only).clone(),
                _ if schemas.iter().all(|schema| schema["const"].is_string()) => {
                    let values = schemas
                        .iter()
                        .map(|schema| &schema["const"])
                        .collect::<Vec<_>>();
                    json!({"type": "string", "enum": values})
                }
                _ => json!({"anyOf": schemas}),
            };
            (name, schema)
        })
        .collect();
    let required: Vec<_> = variants[0]["required"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|field| {
            variants[1..].iter().all(|variant| {
                variant["required"]
                    .as_array()
                    .is_some_and(|required| required.contains(field))
            })
        })
        .cloned()
        .collect();
    object.insert("type".into(), "object".into());
    object.insert("properties".into(), Value::Object(properties));
    object.insert("additionalProperties".into(), false.into());
    if !required.is_empty() {
        object.insert("required".into(), Value::Array(required));
    }
}

#[cfg(test)]
mod tests;
