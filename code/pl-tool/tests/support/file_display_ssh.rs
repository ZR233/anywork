//! Focused opt-in SSH acceptance. All business I/O uses the production helper backend.
use super::{Media, host};
use any_agent::{
    context::{ContextContent, ResourceReference},
    model::{DynModelSession, ToolPresentationContract},
    thread::{AgentHost, ToolDeliveryTarget, ToolOutcome},
};
use anyhow::{Context, Result, ensure};
use pl_agent_tool::ToolHandle;
use pl_tool::workspace_file::ExecutorWorkspaceFileBackend;
use pl_tool::{
    binding::{ToolCallPolicy, prepare_native_tool, prepare_registration},
    file_display::{
        FileDisplayOrigin, FileDisplayResult, ThreadShowFilesTool, saved_file_display_receipt,
    },
    remote::{SshConfigFile, SshConnectionState, SshManager, SshServerProfile},
    workspace_file::{WorkspaceFileBackend, WorkspaceFileReadRequest, WorkspaceFileWriteRequest},
};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio::io::AsyncReadExt;

fn required(name: &str) -> Result<String> {
    std::env::var(name).with_context(|| format!("{name} must be set for external SSH acceptance"))
}

/// Counts only this test process's SSH children, never another user's sessions.
fn ssh_children() -> Result<BTreeSet<String>> {
    #[cfg(target_os = "linux")]
    let mut children = BTreeSet::new();
    #[cfg(not(target_os = "linux"))]
    let children = BTreeSet::new();
    #[cfg(target_os = "linux")]
    for task in std::fs::read_dir("/proc/self/task")? {
        let path = task?.path().join("children");
        let Ok(pids) = std::fs::read_to_string(path) else {
            continue;
        };
        for pid in pids.split_whitespace() {
            if std::fs::read_link(format!("/proc/{pid}/exe"))
                .ok()
                .and_then(|path| path.file_name().map(|name| name == "ssh"))
                .unwrap_or(false)
            {
                children.insert(pid.into());
            }
        }
    }
    Ok(children)
}

fn retained_bytes(media: &Media, reference: &ResourceReference) -> Result<Vec<u8>> {
    media
        .0
        .lock()
        .unwrap()
        .iter()
        .find(|bytes| any_agent::context::content_hash(bytes) == reference.id())
        .cloned()
        .context("resource is absent from the tool's retained originals")
}

#[tokio::test]
#[ignore = "external SSH; requires explicit server/username/workspace, helper artifacts, scratch and artifacts"]
async fn show_files_archives_real_ssh_originals_and_releases_connection() -> Result<()> {
    let server = required("PURE_SSH_TEST_SERVER")?;
    // Deliberately no root/default user: the external target must be explicit.
    let username = required("PURE_SSH_TEST_USERNAME")?;
    let parent_path = required("PURE_SSH_TEST_WORKSPACE")?;
    ensure!(
        parent_path.starts_with('/'),
        "fixture parent must be an explicitly approved absolute path"
    );
    let scratch = PathBuf::from(required("PURE_SSH_TEST_SCRATCH")?);
    let artifacts = PathBuf::from(required("PURE_SSH_TEST_ARTIFACTS")?);
    ensure!(
        scratch.is_absolute() && artifacts.is_absolute(),
        "session scratch/artifacts must be absolute (Cargo runs tests from the package directory)"
    );
    std::fs::create_dir_all(&scratch)?;
    std::fs::create_dir_all(&artifacts)?;
    let local = tempfile::Builder::new()
        .prefix("ssh-show-files-")
        .tempdir_in(&scratch)?;
    let mut nonce = [0u8; 16];
    getrandom::fill(&mut nonce).map_err(|error| anyhow::anyhow!("{error}"))?;
    let nonce = hex::encode(nonce);
    let fixture = format!(".anywork-show-files-{nonce}");
    let remote_path = format!("{}/{fixture}", parent_path.trim_end_matches('/'));
    let artifacts = artifacts.join(&fixture);
    std::fs::create_dir(&artifacts)?;
    let known_hosts = std::env::var("PURE_SSH_TEST_KNOWN_HOSTS").unwrap_or_else(|_| {
        format!(
            "{}/.ssh/known_hosts",
            std::env::var("HOME").unwrap_or_default()
        )
    });
    let config = local.path().join("ssh_config");
    std::fs::write(
        &config,
        format!(
            "UserKnownHostsFile {known_hosts}\nBatchMode yes\nStrictHostKeyChecking yes\nIdentitiesOnly yes\n"
        ),
    )?;
    let aarch64 = std::env::var_os("PURE_REMOTE_HELPER_AARCH64").map(PathBuf::from);
    let x86_64 = std::env::var_os("PURE_REMOTE_HELPER_X86_64").map(PathBuf::from);
    ensure!(
        aarch64.is_some() || x86_64.is_some(),
        "provide a same-source production helper artifact"
    );
    ensure!(
        aarch64
            .iter()
            .chain(x86_64.iter())
            .all(|path| path.is_absolute()),
        "helper artifact paths must be absolute"
    );
    let manager = SshManager::new(aarch64, x86_64).with_ssh_config(SshConfigFile::at(config));
    let baseline = ssh_children()?;
    manager
        .save_server(
            SshServerProfile {
                alias: "show-files-external".into(),
                host_name: server.clone(),
                port: std::env::var("PURE_SSH_TEST_PORT")
                    .ok()
                    .map(|port| port.parse())
                    .transpose()?
                    .unwrap_or(22),
                username: username.clone(),
                identity_file: std::env::var("PURE_SSH_TEST_IDENTITY").ok(),
            },
            |_| {},
        )
        .await?
        .into_result()?;
    let mut created = false;
    let mut active_children = BTreeSet::new();
    let result = async {
        let connection = manager.test_connection("show-files-external").await?;
        ensure!(matches!(connection.state, SshConnectionState::Ready { .. }));
        println!("{}", serde_json::json!({
            "scenario":"show-files-ssh", "target":server, "user":username,
            "remoteFixture":remote_path, "connection":connection, "artifacts":artifacts,
        }));
        active_children = ssh_children()?.difference(&baseline).cloned().collect();
        #[cfg(target_os = "linux")]
        ensure!(active_children.len() == 1, "expected one production SSH business connection: {active_children:?}");
        let parent = manager.open_workspace_binding("show-files-external", parent_path.clone()).await?;
        ensure!(parent.files().inspect_path(fixture.clone(), None).await?.is_none(),
            "generated fixture path already exists; refusing to reuse it");
        parent.files().create_directory(fixture.clone(), None).await?;
        created = true;
        let marker = format!("{fixture}/.show-files-owner");
        parent.files().write_bytes_atomic(marker.clone(), None, nonce.as_bytes()).await?;
        let exercised = exercise(&manager, &remote_path, &artifacts).await;
        // This scope owns the only generated directory. A conflicting/missing marker is
        // preserved for diagnosis, never recursively removed on assumptions.
        let cleaned = async {
            let owner = parent.files().read_text(WorkspaceFileReadRequest {
                path:marker, cwd:None,
            }).await?;
            ensure!(owner == nonce, "fixture ownership marker differs; cleanup refused");
            parent.files().remove_path(fixture.clone(), None, true).await?;
            ensure!(parent.files().inspect_path(fixture.clone(), None).await?.is_none(),
                "remote fixture still exists after acknowledged removal");
            println!("{}", serde_json::json!({"remoteFixture":remote_path, "markerVerified":true, "removed":true}));
            Ok::<_, anyhow::Error>(())
        }.await;
        drop(parent);
        exercised.with_context(|| format!("remote cleanup result: {cleaned:?}"))?;
        cleaned?;
        Ok::<_, anyhow::Error>(())
    }.await;
    // Always drain production transport and helper ownership, including failed assertions.
    let disconnected = manager.disconnect_server("show-files-external").await;
    let state = manager.connection_snapshot("show-files-external").await;
    let shutdown = manager.shutdown().await;
    let remaining = ssh_children()?;
    let reaped = active_children
        .iter()
        .all(|pid| !Path::new(&format!("/proc/{pid}")).exists());
    println!(
        "{}",
        serde_json::json!({
            "scenario":"show-files-ssh-cleanup", "target":server, "user":username,
            "remoteFixture":remote_path, "created":created,
            "disconnect":format!("{disconnected:?}"), "state":format!("{state:?}"),
            "shutdown":format!("{shutdown:?}"), "ownedSshPids":active_children,
            "ownedSshChildrenReaped":reaped, "additionalSshChildren":remaining.difference(&baseline).collect::<Vec<_>>(),
        })
    );
    result?;
    disconnected?;
    ensure!(matches!(state?.state, SshConnectionState::Disconnected));
    shutdown?;
    ensure!(
        remaining.is_subset(&baseline) && reaped,
        "owned SSH process was not reaped"
    );
    Ok(())
}

async fn exercise(manager: &SshManager, remote_path: &str, artifacts: &Path) -> Result<()> {
    let workspace = manager
        .open_workspace_binding("show-files-external", remote_path.into())
        .await?;
    let files = Arc::new(workspace.files());
    let md = b"# remote original\n\nChinese: \xe4\xb8\xad\xe6\x96\x87\n".to_vec();
    let mut png = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgba8(3, 2).write_to(&mut png, image::ImageFormat::Png)?;
    let png = png.into_inner();
    let binary = vec![0, 255, 17, 128, 3, 0, 222, 173, 190, 239];
    for (name, bytes) in [
        ("report.md", &md),
        ("valid.png", &png),
        ("opaque.bin", &binary),
    ] {
        files.write_bytes_atomic(name.into(), None, bytes).await?;
    }
    let media = Arc::new(Media::default());
    let prepared =
        prepare_native_tool::<ThreadShowFilesTool<ExecutorWorkspaceFileBackend, Media>>()?;
    let registration = prepare_registration(
        "show_files",
        prepared.definition(),
        ToolCallPolicy::DirectOnly,
    )?;
    let thread = AgentHost::start(
        "ssh-file-display".into(),
        DynModelSession::new(host::Calls {
            calls: [(
                "run_code".into(),
                format!(
                    "--! wake_ms=-1\n{}",
                    pl_provider_fixture::source_with_args(
                        "return tools.show_files(args)",
                        &serde_json::json!({"caption":" remote originals ", "files":[
                            {"kind":"workspace","path":"report.md"},
                            {"kind":"workspace","path":"valid.png"},
                            {"kind":"workspace","path":"missing.txt"},
                            {"kind":"workspace","path":"opaque.bin"},
                            {"kind":"workspace","path":"report.md"}
                        ]})
                    )
                ),
            )]
            .into(),
            requests: Default::default(),
        }),
    )?;
    let tested = async {
        let show_files = registration
            .attach(ToolHandle::new(prepared.attach(ThreadShowFilesTool::new(files.clone(), media.clone()))))
            .with_presentation_contract(ToolPresentationContract::new("builtin.show_files@1"));
        thread.register_tools(host::native_tools(pl_tool::lua::LuaTool::new(), [show_files])).await?;
        thread.run_turn(host::turn("ssh-display")).await?;
        let effects = thread.effects().await?;
        let deliveries = effects.iter().flat_map(|effect| effect.deliveries.iter()).collect::<Vec<_>>();
        let [delivery]: [_; 1] = deliveries.iter().copied()
            .filter(|delivery| delivery.tool_id == "show_files")
            .collect::<Vec<_>>().try_into()
            .map_err(|_| anyhow::anyhow!("expected exactly one show_files delivery"))?;
        ensure!(matches!(delivery.outcome, ToolOutcome::Succeeded));
        let context = thread.snapshot().context;
        let [(call_id, accepted)]: [_; 1] = crate::program_evidence::program_receipts(&context).try_into()
            .map_err(|_| anyhow::anyhow!("expected one Lua acceptance receipt"))?;
        let [report]: [_; 1] = crate::program_evidence::program_reports(&context).try_into()
            .map_err(|_| anyhow::anyhow!("expected one Lua terminal report"))?;
        ensure!(accepted["status"] == "running" && accepted["id"] == report.source_id);
        ensure!(report.event["status"] == "succeeded");
        ensure!(matches!(&delivery.target, ToolDeliveryTarget::Nested { parent_call_id } if parent_call_id == call_id));
        ensure!(delivery.delivered_context.is_empty());
        let receipt = saved_file_display_receipt(delivery.output.details())?.context("show_files receipt")?;
        ensure!(receipt.caption.as_deref() == Some("remote originals") && receipt.files.len() == 5);
        ensure!(matches!(&receipt.files[2], FileDisplayResult::Failed { filename, .. } if filename == "missing.txt"));
        ensure!(report.content.iter().all(|content| matches!(content, ContextContent::Text { .. } | ContextContent::Resource { .. })),
            "display injected model media despite a model without image input");
        let reported_resources: Vec<_> = report.content.iter().filter_map(|part| match part {
            ContextContent::Resource { reference } => Some(reference.id()),
            _ => None,
        }).collect();
        let ready_resources: BTreeSet<_> = receipt.files.iter().filter_map(|file| match file {
            FileDisplayResult::Ready { resource, .. } => Some(resource.id()),
            _ => None,
        }).collect();
        ensure!(ready_resources.len() == 2);
        ensure!(reported_resources.len() == ready_resources.len()
            && reported_resources.into_iter().collect::<BTreeSet<_>>() == ready_resources,
            "the report must carry each selected retained resource once");
        ensure!(media.0.lock().unwrap().len() == 3, "deferred/missing source retained bytes or preview duplicates were dropped");
        ensure!(media.0.lock().unwrap().iter().all(|bytes| bytes != &binary),
            "opaque source was eagerly retained during tool execution");
        let FileDisplayResult::Deferred { filename, target } = &receipt.files[3]
            else { anyhow::bail!("opaque source must be deferred: {:?}", receipt.files[3]); };
        ensure!(filename == "opaque.bin" && target.size == binary.len() as u64);
        // Cold decoding and reconstructing the view of the original physical executor
        // preserve the saved download fact without a temporary in-memory capability map.
        let saved = serde_json::to_string(target)?;
        let target = serde_json::from_str(&saved)?;
        let download_backend = workspace.files();
        let mut reader = download_backend.open_deferred_file(&target).await?;
        let mut downloaded = Vec::new();
        let mut chunk = [0; 3];
        loop {
            let count = reader.read(&mut chunk).await?;
            if count == 0 { break; }
            downloaded.extend_from_slice(&chunk[..count]);
            ensure!(downloaded.len() as u64 <= target.size, "deferred stream exceeded saved size");
        }
        ensure!(downloaded == binary && downloaded.len() as u64 == target.size,
            "deferred stream lost exact original bytes");
        download_backend.validate_deferred_file(&target).await?;
        std::fs::write(artifacts.join("3-opaque.bin"), &downloaded)?;
        // A changed source must fail both re-open and the explicit EOF validation.
        files.write_bytes_atomic("opaque.bin".into(), None, b"changed source with a different size").await?;
        ensure!(download_backend.open_deferred_file(&target).await.is_err(), "changed source reopened");
        ensure!(download_backend.validate_deferred_file(&target).await.is_err(), "changed source passed EOF verification");
        files.remove_path("opaque.bin".into(), None, false).await?;
        ensure!(download_backend.open_deferred_file(&target).await.is_err(), "deleted source reopened");
        ensure!(download_backend.validate_deferred_file(&target).await.is_err(), "deleted source passed EOF verification");
        println!("{}", serde_json::json!({"index":3,"filename":"opaque.bin","bytes":downloaded.len(),
            "deferred":true,"notEagerlyRetained":true,"exactStreamVerified":true,"changedRejected":true,"deletedRejected":true}));
        std::fs::write(artifacts.join("receipt.json"), serde_json::to_vec_pretty(delivery.output.details().context("show_files details")?)?)?;
        // Remove/change actual remote sources before downloading through retained resource identities.
        files.write_text(WorkspaceFileWriteRequest {
            mode:pl_tool::workspace::WriteMode::Overwrite, path:"report.md".into(), cwd:None,
            content:"changed remote source, not the archived bytes".into(),
        }).await?;
        files.remove_path("valid.png".into(), None, false).await?;
        let shadow = artifacts.join("local-shadow");
        std::fs::create_dir(&shadow)?;
        std::fs::write(shadow.join("report.md"), b"unrelated local namesake")?;
        let mut evidence = Vec::new();
        for (index, name, expected, modality) in [
            (0, "report.md", &md, pl_model::completion::AttachmentModality::File),
            (1, "valid.png", &png, pl_model::completion::AttachmentModality::Image),
            (4, "report.md", &md, pl_model::completion::AttachmentModality::File),
        ] {
            let FileDisplayResult::Ready { resource, filename, modality:actual, origin } = &receipt.files[index]
                else { anyhow::bail!("expected success at index {index}: {:?}", receipt.files[index]); };
            ensure!(filename == name && *actual == modality && matches!(origin, FileDisplayOrigin::Remote { .. }),
                "remote result lost order/name/modality or exposed a local path");
            let expected_origin = if name == "report.md" {
                serde_json::json!({"kind":"remote","document":name})
            } else {
                serde_json::json!({"kind":"remote"})
            };
            ensure!(serde_json::to_value(origin)? == expected_origin);
            ensure!(resource.byte_len() == expected.len() as u64);
            let bytes = retained_bytes(&media, resource)?;
            ensure!(&bytes == expected, "download did not use the archived original");
            let download = artifacts.join(format!("{index}-{name}"));
            std::fs::write(&download, &bytes)?;
            ensure!(std::fs::read(&download)?.as_slice() == expected);
            let item = serde_json::json!({"index":index,"filename":filename,"resource":resource,
                "download":download,"bytes":bytes.len(),"origin":origin,"originalHashVerified":true});
            println!("{item}");
            evidence.push(item);
        }
        std::fs::write(artifacts.join("resources.json"), serde_json::to_vec_pretty(&evidence)?)?;
        Ok::<_, anyhow::Error>(())
    }.await;
    let closed = thread.close().await;
    drop(thread);
    drop(files);
    drop(workspace);
    tested.with_context(|| format!("Thread close result: {closed:?}"))?;
    closed?;
    Ok(())
}
