use crate::support;

use anyhow::{Context, Result, ensure};
use pl_provider_fixture::{Protocol, RecordedRequest, Step};
use pl_studio_runtime::ThreadWorkspaceMode;
use serde_json::Value;

const BASE_PROMPT: &str = "resident skill baseline";
const REFRESH_PROMPT: &str = "resident skill after catalog change";
const SKILL_NAME: &str = "selected-skill-631";
const SKILL_CALL: &str = "load-selected-skill-631";
const SELECTED_DESCRIPTION: &str = "Selected skill fixture description.";
const SELECTED_BODY: &str = "Selected body sentinel: violet-comet-631.";
const IRRELEVANT_DESCRIPTION: &str = "Irrelevant catalog sentinel: copper-orbit-631.";
const PRODUCT_BASE: &str = "Lifecycle fixture model base";

fn write_skill(repo: &std::path::Path, name: &str, description: &str, body: &str) -> Result<()> {
    let directory = repo.join(".agents/skills").join(name);
    std::fs::create_dir_all(&directory)?;
    std::fs::write(
        directory.join("SKILL.md"),
        format!("---\nname: {name}\ndescription: {description}\n---\n\n{body}\n"),
    )?;
    Ok(())
}

fn wire_instructions(request: &RecordedRequest) -> Result<&str> {
    let messages = input_items(request)?
        .iter()
        .filter(|item| {
            item["type"] == "message"
                && matches!(item["role"].as_str(), Some("system" | "developer"))
        })
        .collect::<Vec<_>>();
    ensure!(
        messages.len() == 1,
        "expected one concrete Responses system/developer instruction message, got {}",
        messages.len()
    );
    let content = messages[0]["content"]
        .as_array()
        .context("Responses instruction content must be an array")?;
    ensure!(content.len() == 1 && content[0]["type"] == "input_text");
    content[0]["text"]
        .as_str()
        .context("Responses wire instruction text must be a real string")
}

fn input_items(request: &RecordedRequest) -> Result<&[Value]> {
    request.body["input"]
        .as_array()
        .map(Vec::as_slice)
        .context("Responses wire input must be an array")
}

#[tokio::test]
async fn vendor_instructions_ignore_catalog_changes_and_load_selected_skill_on_demand() -> Result<()>
{
    let env = support::Environment::new(
        vec![
            support::prompt_step(
                BASE_PROMPT,
                0,
                support::text_reply("baseline captured", "skill-baseline"),
            ),
            support::prompt_step(
                REFRESH_PROMPT,
                1,
                support::tool_reply(
                    "skill_view",
                    SKILL_CALL,
                    serde_json::json!({"name": SKILL_NAME}),
                ),
            ),
            Step::tool_output(
                Protocol::ResponsesHttp,
                SKILL_CALL,
                SELECTED_BODY,
                2,
                support::text_reply("selected skill loaded", "skill-loaded"),
            ),
        ],
        Vec::new(),
    )
    .await?;

    let result = async {
        write_skill(&env.repo, SKILL_NAME, SELECTED_DESCRIPTION, SELECTED_BODY)?;

        // Both sessions use Environment::start, which fixes the same Studio root
        // role, root-fixture model, Auto mode, and Local workspace mode.
        let baseline_thread = env
            .start(ThreadWorkspaceMode::Local, BASE_PROMPT)
            .await?
            .thread
            .id;
        support::completed(&env, &baseline_thread, BASE_PROMPT).await?;
        let baseline = env
            .root_provider
            .recorded()
            .into_iter()
            .find(|request| request.accepted)
            .context("initial vendor request")?;
        ensure!(baseline.body["model"] == support::MODEL);

        write_skill(
            &env.repo,
            "irrelevant-skill-631",
            IRRELEVANT_DESCRIPTION,
            "Irrelevant body sentinel: amber-planet-631.",
        )?;

        let refreshed_thread = env
            .start(ThreadWorkspaceMode::Local, REFRESH_PROMPT)
            .await?
            .thread
            .id;
        support::completed(&env, &refreshed_thread, REFRESH_PROMPT).await?;

        let requests = env.root_provider.recorded();
        ensure!(
            requests.len() == 3,
            "expected three actual Responses requests"
        );
        let baseline_instructions = wire_instructions(&baseline)?;
        let refreshed_instructions = wire_instructions(&requests[1])?;
        let after_load_instructions = wire_instructions(&requests[2])?;
        ensure!(!baseline_instructions.is_empty());
        ensure!(baseline_instructions.contains(PRODUCT_BASE));
        ensure!(
            baseline_instructions.as_bytes() == refreshed_instructions.as_bytes()
                && refreshed_instructions.as_bytes() == after_load_instructions.as_bytes(),
            "product instruction bytes changed between baseline, reassembly, and skill load"
        );
        ensure!(
            requests.iter().all(|request| request.accepted),
            "a scripted vendor request was rejected"
        );
        ensure!(
            requests
                .iter()
                .all(|request| request.body["model"] == support::MODEL),
            "the compared requests did not use the same model"
        );
        for instructions in [
            baseline_instructions,
            refreshed_instructions,
            after_load_instructions,
        ] {
            ensure!(!instructions.contains(IRRELEVANT_DESCRIPTION));
            ensure!(!instructions.contains(SELECTED_BODY));
        }

        let before_load = &requests[1];
        ensure!(
            !before_load.body.to_string().contains(SELECTED_BODY),
            "selected skill body appeared before skill_view returned it"
        );

        let after_load = &requests[2];
        let items = input_items(after_load)?;
        let matching_outputs = items
            .iter()
            .filter(|item| item["type"] == "function_call_output" && item["call_id"] == SKILL_CALL)
            .collect::<Vec<_>>();
        ensure!(
            matching_outputs.len() == 1,
            "selected skill tool output in wire input"
        );
        let output_value = &matching_outputs[0]["output"];
        let output = if let Some(text) = output_value.as_str() {
            text.to_owned()
        } else {
            output_value
                .as_array()
                .context("skill_view output must be Responses text or content")?
                .iter()
                .map(|part| {
                    ensure!(part["type"] == "input_text");
                    part["text"]
                        .as_str()
                        .context("skill_view content part must contain text")
                })
                .collect::<Result<Vec<_>>>()?
                .join("\n")
        };
        ensure!(output.contains(SELECTED_BODY));
        ensure!(
            items
                .iter()
                .filter(|item| {
                    item["type"] != "function_call_output" || item["call_id"] != SKILL_CALL
                })
                .all(|item| !item.to_string().contains(SELECTED_BODY)),
            "selected skill body escaped its applicable tool/history item"
        );
        Ok(())
    }
    .await;
    env.finish(result).await
}
