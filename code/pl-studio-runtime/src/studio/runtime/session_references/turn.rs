//! Session authority is committed with actual Core consumption, never in a preview.

use std::collections::BTreeMap;

use any_agent::{
    context::OpaquePayload,
    thread::{
        context_preparation::ContextPreparationRequest,
        extensions::{ExtensionMutation, ExtensionRecord},
        input::InputRecord,
    },
    tool::opaque::CallContext,
};
use anyhow::{Context, Result, ensure};
use pl_studio_session::prompt_input::{SessionReferenceCut, decode_reference_cuts};
use serde::{Deserialize, Serialize};

use crate::studio::bot_owner::BOT_OWNER_EXTENSION;

pub(crate) const EXTENSION: &str = "studio.session-reference-grants";
pub(crate) const TOOL_IDS: [&str; 3] = [
    "list_session_references",
    "search_referenced_messages",
    "read_referenced_messages",
];

const FORMAT: &str = "pl.studio.session-reference-grants";
// The ordinary Core ledger is deliberately irrelevant to this projection. Guard
// unusually large Turns explicitly rather than evicting still-authorized sources.
const MAX_TURN_AUTHORITY_BYTES: usize = 256 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct TurnGrants {
    turn_id: String,
    sources: Vec<ConsumedSource>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ConsumedSource {
    input_ordinal: u64,
    cut: SessionReferenceCut,
}

fn decode(payload: &OpaquePayload) -> Result<Option<TurnGrants>> {
    ensure!(
        payload.format() == FORMAT,
        "invalid session reference Turn projection"
    );
    match payload.version() {
        // The former speculative projection is not proof of consumption.
        1 => Ok(None),
        2 => Ok(Some(serde_json::from_str(payload.content())?)),
        _ => anyhow::bail!("unsupported session reference Turn projection"),
    }
}

pub(crate) fn preview_has_grants(request: &ContextPreparationRequest, root: bool) -> Result<bool> {
    if !root
        || !request.has_tool(TOOL_IDS[0])
        || request.extensions.contains_key(BOT_OWNER_EXTENSION)
    {
        return Ok(false);
    }
    if let Some(entry) = request.extensions.get(EXTENSION)
        && let Some(grant) = decode(&entry.payload)?
        && grant.turn_id == request.model.turn_id
        && !grant.sources.is_empty()
    {
        return Ok(true);
    }
    for input in &request.pending_inputs {
        if !decode_reference_cuts(&input.payload)?.is_empty() {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(crate) fn consume_grants(
    turn_id: &str,
    inputs: &[&InputRecord],
    extensions: &BTreeMap<String, ExtensionRecord>,
    root: bool,
) -> Result<Vec<ExtensionMutation>> {
    if !root || extensions.contains_key(BOT_OWNER_EXTENSION) {
        return Ok(Vec::new());
    }
    let entry = extensions.get(EXTENSION);
    let mut updates = Vec::new();
    for record in inputs {
        for cut in decode_reference_cuts(&record.input.payload)? {
            updates.push(ConsumedSource {
                input_ordinal: record.ordinal,
                cut,
            });
        }
    }
    if updates.is_empty() && entry.is_none() {
        return Ok(Vec::new());
    }
    let previous = entry
        .map(|entry| decode(&entry.payload))
        .transpose()?
        .flatten();
    if updates.is_empty() {
        return Ok(
            if previous
                .as_ref()
                .is_some_and(|grant| grant.turn_id == turn_id)
            {
                Vec::new()
            } else {
                entry
                    .into_iter()
                    .map(|entry| ExtensionMutation::Delete {
                        id: EXTENSION.into(),
                        expected_revision: entry.revision,
                    })
                    .collect()
            },
        );
    }
    let mut grant = previous
        .filter(|grant| grant.turn_id == turn_id)
        .unwrap_or_else(|| TurnGrants {
            turn_id: turn_id.into(),
            sources: Vec::new(),
        });
    for source in updates {
        if let Some(previous) = grant
            .sources
            .iter_mut()
            .find(|previous| previous.cut.reference.thread_id == source.cut.reference.thread_id)
        {
            *previous = source;
        } else {
            grant.sources.push(source);
        }
    }
    let encoded = serde_json::to_string(&grant)?;
    ensure!(
        encoded.len() <= MAX_TURN_AUTHORITY_BYTES,
        "this Turn has too many reference sources; send the input in a new Turn"
    );
    Ok(vec![ExtensionMutation::Put {
        id: EXTENSION.into(),
        expected_revision: entry.map(|entry| entry.revision),
        payload: OpaquePayload::new(FORMAT, 2, encoded)?,
    }])
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ActiveGrants {
    pub turn_id: String,
    pub revision: u64,
    pub cuts: Vec<SessionReferenceCut>,
}

pub(super) fn active_grants(call: &CallContext) -> Result<ActiveGrants> {
    let tasks = call
        .tasks
        .as_ref()
        .context("reference tool requires a live Native Turn")?;
    let entry = call
        .extensions
        .get(EXTENSION)
        .context("no session references in the current Turn")?;
    ensure!(
        tasks.running_turn_extension_revision(&call.turn_id, EXTENSION) == Some(entry.revision),
        "session reference authorization expired or changed"
    );
    let grant = decode(&entry.payload)?
        .filter(|grant| grant.turn_id == call.turn_id)
        .context("no consumed session references in the current Turn")?;
    Ok(ActiveGrants {
        turn_id: grant.turn_id,
        revision: entry.revision,
        cuts: grant.sources.into_iter().map(|source| source.cut).collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use any_agent::thread::input::{InputPurpose, InputState, ThreadInput};

    fn input(ordinal: u64, cuts: &[SessionReferenceCut]) -> anyhow::Result<InputRecord> {
        Ok(InputRecord {
            accepted_sequence: ordinal,
            ordinal,
            revision: 1,
            state: InputState::Pending,
            input: ThreadInput {
                purpose: InputPurpose::Message,
                id: format!("input-{ordinal}"),
                payload: if cuts.is_empty() {
                    OpaquePayload::new("pl.studio.prompt", 2, "{}")?
                } else {
                    OpaquePayload::new(
                        "pl.studio.prompt",
                        3,
                        serde_json::json!({"sessionReferenceCuts": cuts}).to_string(),
                    )?
                },
                context: Vec::new(),
            },
        })
    }

    #[test]
    fn consumed_reference_is_not_evicted_by_later_plain_inputs_in_the_same_turn() -> Result<()> {
        let first = input(
            1,
            &[SessionReferenceCut {
                reference: crate::SessionReference {
                    thread_id: "source".into(),
                    workspace_id: "project".into(),
                    title: "Source".into(),
                },
                database_id: "source-db".into(),
                through: 7,
            }],
        )?;
        let writes = consume_grants("turn", &[&first], &BTreeMap::new(), true)?;
        let [ExtensionMutation::Put { payload, .. }] = writes.as_slice() else {
            anyhow::bail!("expected consumed grant");
        };
        let saved = BTreeMap::from([(
            EXTENSION.to_owned(),
            ExtensionRecord {
                revision: 1,
                payload: payload.clone(),
            },
        )]);
        let ordinary = (2..=70)
            .map(|ordinal| input(ordinal, &[]))
            .collect::<Result<Vec<_>>>()?;
        let next_batch = ordinary.iter().collect::<Vec<_>>();
        assert!(consume_grants("turn", &next_batch, &saved, true)?.is_empty());
        let grant = decode(&saved[EXTENSION].payload)?.context("grant same Turn")?;
        assert_eq!(grant.sources[0].input_ordinal, 1);
        assert_eq!(grant.sources[0].cut.through, 7);
        assert!(
            matches!(consume_grants("other", &next_batch, &saved, true)?.as_slice(),
            [ExtensionMutation::Delete { id, .. }] if id == EXTENSION)
        );
        Ok(())
    }
}
