//! Builds an isolated sidebar profile inventory through the production directory writer.

use anyhow::{Context, Result, ensure};
use pl_model::config::{AccountConfig, AccountId};
use pl_model::model::{ModelDefinition, ModelTransportProfile};
use pl_studio_runtime::config::{ConfigPaths, ConfigStore};
use pl_studio_runtime::{
    StudioHostKind, StudioRuntime, StudioRuntimeOptions, ThreadDirectoryQuery,
};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::mpsc::Receiver,
};

const ACCOUNT: &str = "sidebar-fixture";
const MODEL: &str = "fixture-model";
const SESSIONS_PER_RUNTIME: usize = 250;

fn config(home: &Path) -> Result<ConfigStore> {
    let store = ConfigStore::new(
        ConfigPaths::from_config_dir(home),
        pl_studio_runtime::config::config_environment(std::sync::Arc::new(
            pl_studio_runtime::config::BuiltinAgentIds,
        )),
    );
    let mut config = store.load_or_default()?;
    let account = AccountId::new(ACCOUNT)?;
    let mut model = ModelDefinition::compatible(MODEL);
    model
        .extra
        .binding
        .set_transport(ModelTransportProfile::responses_http());
    let mut provider = AccountConfig::from_explicit_models(
        pl_model::protocol::providers::openai::compatible_endpoint(
            "Sidebar fixture",
            "http://127.0.0.1:19332/v1",
        ),
        vec![model],
    );
    provider.bearer_token_env = Some("ANYWORK_SIDEBAR_PROFILE_TOKEN".into());
    config.models.accounts.clear();
    config.models.accounts.insert(account.clone(), provider);
    for route in config
        .models
        .routes
        .values_mut()
        .chain(config.mode_model_routes.values_mut())
    {
        route.account_id = account.clone();
        route.model_id = MODEL.into();
        route.effort = None;
    }
    store.save(&config)?;
    Ok(store)
}

pub(super) fn run(output: &Path, count: usize, interrupt: &Receiver<()>) -> Result<()> {
    ensure!(
        matches!(count, 10 | 100 | 1000 | 5000 | 10000),
        "sidebar profile supports exactly 10, 100, 1000, 5000 or 10000 sessions"
    );
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(Box::pin(seed(output, count, interrupt)))
}

async fn seed(output: &Path, count: usize, interrupt: &Receiver<()>) -> Result<()> {
    let home = output.join("studio-home");
    let docs = output.join("documents");
    verify_documents_path(&docs)?;
    fs::create_dir(&home)?;
    fs::create_dir(&docs)?;
    let store = config(&home)?;
    let mut options = StudioRuntimeOptions {
        studio_home: Some(home.clone()),
        host: StudioHostKind::Test,
        ..StudioRuntimeOptions::desktop()
    };
    options.skill_search.include_default_user_dir = false;
    let mut runtime = Box::pin(StudioRuntime::initialize(options.clone())).await?;
    let seeded = async {
        let primary = output.join("primary-project");
        fs::create_dir(&primary)?;
        let primary = runtime.open_project(&primary).await?;
        // Keep one large project and distribute the remaining project sessions.
        // The smaller datasets keep the same layout proportions.
        let separate_count = (count / 10).clamp(1, 200);
        let mut projects = Vec::with_capacity(separate_count);
        for index in 0..separate_count {
            let project = output.join(format!("project-{:03}", index + 1));
            fs::create_dir(&project)?;
            projects.push(runtime.open_project(&project).await?);
        }
        let page = runtime.prepare_standalone_workspace().await?;
        let standalone = page
            .state
            .into_value()
            .context("standalone directory missing")?
            .projects
            .into_iter()
            .find(|project| Path::new(&project.path) == docs.join("anywork"))
            .context("standalone workspace is not rooted in the isolated Documents directory")?;
        let mut pinned = Vec::new();
        for index in 0..count {
            ensure!(interrupt.try_recv().is_err(), "sidebar profile fixture was interrupted");
            if index > 0 && index % SESSIONS_PER_RUNTIME == 0 {
                // Finish persistence and release this batch's runtime owners before opening
                // the same isolated data for the next batch.
                stop_seed_runtime(&runtime).await?;
                runtime = Box::pin(StudioRuntime::initialize(options.clone())).await?;
                eprintln!("resumed fixture generation after {index} sessions");
            }
            let workspace = match index % 10 {
                0 => &standalone.id,
                1..=4 => &projects[(index / 10 * 4 + index % 10 - 1) % separate_count].id,
                _ => &primary.id,
            };
            let thread = runtime.create_thread(workspace, &format!("Fixture conversation {index:05}")).await?;
            if index % 13 == 0 && index > 0 {
                runtime.archive_thread(format!("archive-fixture-{index}"), thread.id.clone())
                    .await?.context("archive did not settle")?;
            } else if (index % 29 == 0 || index == count - 1) && pinned.len() < 8 {
                pinned.push(thread.id);
            }
            if index % 100 == 0 { eprintln!("seeded {}", index + 1); }
        }
        let mut raw_counts = Vec::new();
        for (name, id) in [("primary", &primary.id), ("standalone", &standalone.id)]
            .into_iter()
            .chain(projects.iter().map(|project| (project.name.as_str(), &project.id)))
        {
            for archived in [false, true] {
                let query = ThreadDirectoryQuery { workspace_id: Some(id.clone()), archived, ..Default::default() };
                let mut cursor = None;
                let mut total = 0usize;
                loop {
                    let page = runtime.sessions().query_threads(&query, cursor.as_deref(), 100).await?;
                    let page = page.state.into_value().context("directory page missing")?;
                    total += page.rows.len();
                    cursor = page.next_cursor;
                    if cursor.is_none() { break; }
                }
                raw_counts.push(serde_json::json!({"workspace":name, "workspaceId":id, "archived":archived, "threads":total}));
            }
        }
        Ok::<_, anyhow::Error>((primary.id, pinned, raw_counts))
    }.await;
    let stopped = stop_seed_runtime(&runtime).await;
    let (primary_id, pinned, counts) = seeded?;
    stopped?;
    let total: u64 = counts
        .iter()
        .map(|count| count["threads"].as_u64().unwrap_or(0))
        .sum();
    ensure!(
        total == count as u64,
        "queried {total} sessions, expected {count}"
    );
    let mut saved = store.load()?;
    saved.ui.pinned_thread_ids = pinned.clone();
    saved.ui.pinned_project_ids = vec![primary_id];
    store.save(&saved)?;
    fs::write(
        output.join("inventory.json"),
        serde_json::to_vec_pretty(
            &serde_json::json!({"sessions": count, "directory": counts, "pinned": pinned}),
        )?,
    )?;
    Ok(())
}

async fn stop_seed_runtime(runtime: &StudioRuntime) -> Result<()> {
    let stopped = runtime.shutdown_runtime().await?;
    ensure!(stopped.state.is_stopped(), "runtime did not fully stop");
    Ok(())
}

fn verify_documents_path(expected: &Path) -> Result<()> {
    let configured = PathBuf::from(
        std::env::var_os("XDG_CONFIG_HOME").context("missing isolated XDG_CONFIG_HOME")?,
    );
    ensure!(configured.is_absolute(), "XDG_CONFIG_HOME must be absolute");
    let xdg = fs::read_to_string(configured.join("user-dirs.dirs"))?;
    let value = format!("XDG_DOCUMENTS_DIR=\"{}\"\n", expected.display());
    ensure!(
        xdg == value,
        "set XDG_DOCUMENTS_DIR in the isolated user-dirs.dirs to {}",
        expected.display()
    );
    Ok(())
}
