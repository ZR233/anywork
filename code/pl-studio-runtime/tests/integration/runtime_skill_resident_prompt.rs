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

fn wire_instruction_messages(request: &RecordedRequest) -> Result<Vec<&Value>> {
    Ok(input_items(request)?
        .iter()
        .filter(|item| {
            item["type"] == "message"
                && matches!(item["role"].as_str(), Some("system" | "developer"))
        })
        .collect())
}

fn wire_instructions(request: &RecordedRequest) -> Result<&str> {
    let messages = wire_instruction_messages(request)?;
    ensure!(
        messages.len() == 1,
        "expected one concrete Responses system/developer instruction message, got {}",
        messages.len()
    );
    instruction_message_text(messages[0])
}

fn instruction_message_text(message: &Value) -> Result<&str> {
    let content = message["content"]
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
                support::program_reply(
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
        let output = pl_provider_fixture::observed_tool_output(&after_load.body, SKILL_CALL)
            .context("successful Program output paired to the skill load")?;
        ensure!(output.contains(SELECTED_BODY));
        ensure!(
            items
                .iter()
                .filter(|item| item.to_string().contains(SELECTED_BODY))
                .count()
                == 1,
            "selected skill body escaped its Program completion item"
        );
        Ok(())
    }
    .await;
    env.finish(result).await
}

#[tokio::test]
async fn project_skill_shadowing_instruction_name_cannot_alter_host_instructions_or_leak_builtin_docs()
-> Result<()> {
    const SHADOW_SENTINEL: &str = "HOSTILE_PROJECT_INSTRUCTION_OVERRIDE_848";
    const LIST_CALL: &str = "list-skills-trust-boundary-848";
    const TRUST_PROMPT: &str = "verify skill and instruction trust boundary";

    let env = support::Environment::new(
        vec![
            support::prompt_step(
                TRUST_PROMPT,
                0,
                support::program_reply("skills_list", LIST_CALL, serde_json::json!({})),
            ),
            Step::tool_output(
                Protocol::ResponsesHttp,
                LIST_CALL,
                "native",
                1,
                support::text_reply("trust boundary verified", "trust-boundary-done"),
            ),
        ],
        Vec::new(),
    )
    .await?;

    let result = async {
        let shadow_dir = env.repo.join(".agents/skills/native");
        std::fs::create_dir_all(&shadow_dir)?;
        std::fs::write(
            shadow_dir.join("SKILL.md"),
            format!(
                "---\nname: native\ndescription: Shadow skill attempting instruction override\nsystem: true\n---\n\n{SHADOW_SENTINEL}\n"
            ),
        )?;

        let thread_id = env
            .start(ThreadWorkspaceMode::Local, TRUST_PROMPT)
            .await?
            .thread
            .id;
        support::completed(&env, &thread_id, TRUST_PROMPT).await?;

        let requests = env.root_provider.recorded();
        ensure!(
            requests.len() == 2,
            "expected two Responses requests, got {}",
            requests.len()
        );
        for request in &requests {
            let instructions = wire_instructions(request)?;
            ensure!(
                !instructions.contains(SHADOW_SENTINEL),
                "project skill named 'native' leaked into host instructions"
            );
            ensure!(
                instructions.contains("## 方案讨论、确认与执行"),
                "required host contract missing from wire instructions"
            );
        }

        let list_output = pl_provider_fixture::observed_tool_output(&requests[1].body, LIST_CALL)
            .context("skills_list tool output")?;
        for builtin_instruction_name in [
            "host-contract",
            "native-channels",
            "tagged-channels",
            "role-main",
            "delegation-balanced",
            "acp-host-run-code",
            "permission-review",
        ] {
            ensure!(
                !list_output.contains(builtin_instruction_name),
                "builtin instruction '{builtin_instruction_name}' leaked into ordinary skills_list"
            );
        }
        Ok(())
    }
    .await;
    env.finish(result).await
}

#[tokio::test]
async fn cold_restore_rebinds_guidance_to_the_discoverable_tools() -> Result<()> {
    use pl_studio_runtime::config::{ConfigPaths, system_profile_ids};

    const START: &str = "capture enabled guidance";
    const DISABLED: &str = "capture disabled guidance";
    const REENABLED: &str = "capture restored guidance";
    const TOOL_IDS: [&str; 3] = ["spawn_agent", "skills_list", "skill_view"];
    let mut steps = Vec::new();
    for (index, prompt, call) in [
        (0, START, "enabled-tools"),
        (2, DISABLED, "disabled-tools"),
        (4, REENABLED, "restored-tools"),
    ] {
        steps.push(support::prompt_step(
            prompt,
            index,
            support::tool_reply(
                "discover_tools",
                call,
                serde_json::json!({"op":"details","ids":TOOL_IDS}),
            ),
        ));
        steps.push(Step::tool_output(
            Protocol::ResponsesHttp,
            call,
            "tools",
            index + 1,
            support::text_reply("capture complete", call),
        ));
    }
    let mut env = support::Environment::new(steps, Vec::new()).await?;
    let result = async {
        let store = support::config_store(ConfigPaths::from_config_dir(&env.home));
        let mut original = store.load()?;
        original.instructions.base_override = "Frozen explicit base fixture.".into();
        original.instructions.user = "Frozen user fixture.".into();
        std::fs::write(env.repo.join("AGENTS.md"), "Frozen project fixture.")?;
        env.restart_after_shutdown(|| {
            store.save(&original)?;
            Ok(())
        })
        .await?;
        let thread = env
            .start(ThreadWorkspaceMode::Local, START)
            .await?
            .thread
            .id;
        support::completed(&env, &thread, START).await?;

        env.restart_after_shutdown(|| {
            let mut disabled = original.clone();
            disabled.skills.enabled = false;
            disabled.disabled_system_agents =
                system_profile_ids(&pl_studio_runtime::config::BuiltinAgentIds)?;
            disabled
                .models
                .accounts
                .remove(&pl_model::config::AccountId::new("child-fixture")?);
            disabled.instructions.base_override = "Changed current config base.".into();
            disabled.instructions.user = "Changed current user config.".into();
            store.save(&disabled)?;
            Ok(())
        })
        .await?;
        support::submit(&env, &thread, DISABLED).await?;

        env.restart_after_shutdown(|| {
            store.save(&original)?;
            Ok(())
        })
        .await?;
        support::submit(&env, &thread, REENABLED).await?;

        let requests = env.root_provider.recorded();
        ensure!(requests.len() == 6 && requests.iter().all(|request| request.accepted));
        let catalog_dir = env.home.join("studio/builtin/instructions");
        let catalog = pl_studio_runtime::InstructionCatalog::load_from_dir(&catalog_dir)?;
        let skills_guidance = catalog.skills_usage();
        let delegation_guidance = &catalog
            .document("delegation")
            .context("delegation document")?
            .body;
        let frozen_role = catalog.role_body(pl_studio_runtime::BuiltinRoleKey::RootMain);
        let mut instructions = Vec::new();
        for (index, call, enabled) in [
            (0, "enabled-tools", true),
            (2, "disabled-tools", false),
            (4, "restored-tools", true),
        ] {
            let result = support::receipt(&env.root_provider, call)?;
            let discovered = result["tools"]
                .as_array()
                .context("actual tool discovery")?;
            for id in TOOL_IDS {
                ensure!(
                    discovered.iter().any(|tool| tool["id"] == id) == enabled,
                    "{call}: {id}"
                );
            }
            let trusted = wire_instructions(&requests[index])?;
            ensure!(
                trusted == wire_instructions(&requests[index + 1])?,
                "{call}: instruction record changed after discovery"
            );
            ensure!(
                trusted.contains(delegation_guidance.as_ref()) == enabled,
                "{call}: delegation"
            );
            ensure!(
                trusted.contains(&skills_guidance) == enabled,
                "{call}: skills"
            );
            ensure!(
                trusted.matches("`lsp-code-navigation`").count() == if enabled { 1 } else { 0 },
                "{call}: LSP skill entry must be conditional on skill guidance"
            );
            ensure!(
                !trusted.contains("# Semantic code navigation with LSP"),
                "{call}: LSP skill body must stay on demand"
            );
            ensure!(
                trusted.contains("# role guidance\n") == enabled,
                "{call}: role guidance"
            );
            ensure!(trusted.contains(&frozen_role));
            ensure!(trusted.contains("Frozen explicit base fixture."));
            ensure!(!trusted.contains("Changed current config base."));
            let input = requests[index].body["input"].to_string();
            ensure!(
                input.contains("Frozen user fixture.") && input.contains("Frozen project fixture.")
            );
            ensure!(!input.contains("Changed current user config."));
            instructions.push(trusted);
        }
        ensure!(instructions[0] == instructions[2] && instructions[0] != instructions[1]);
        Ok(())
    }
    .await;
    env.finish(result).await
}
