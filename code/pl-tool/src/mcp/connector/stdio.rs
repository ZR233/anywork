//! Shared MCP stdio framing over a concrete executor Child.
use super::{
    ConnectedMcp, McpConnectRequest, ToolListChangedSink, client_handler, connection_config_error,
    connection_error, startup_lifecycle, stderr_capture::StderrCapture,
};
use crate::mcp::config::McpExecutionContext;
use pl_protocol::Result;
use rmcp::transport::async_rw::AsyncRwTransport;
use std::time::Duration;
use tokio_util::sync::CancellationToken;
pub(super) async fn connect(
    mut request: McpConnectRequest,
    executor: pl_remote_helper::Executor,
    tool_list_changed: Option<ToolListChangedSink>,
    close_timeout: Duration,
    cancel: CancellationToken,
) -> Result<ConnectedMcp> {
    if cancel.is_cancelled() {
        return Err(connection_error(
            &request.server_id,
            "MCP connection cancelled before remote stdio start",
        ));
    }
    // A profile can write grants, session logs and screenshots. Never let it
    // inherit the user's DSH home, working directory or another connection's state.
    let desktop_home =
        if request.server.source_kind == crate::mcp::config::McpServerSourceKind::ComputerUse {
            let home = tempfile::Builder::new()
                .prefix("anywork-cua-")
                .tempdir()
                .map_err(|e| connection_error(&request.server_id, e))?;
            let workspace = home.path().join("workspace");
            std::fs::create_dir(&workspace).map_err(|e| connection_error(&request.server_id, e))?;
            let config = &mut request.server.config;
            config.cwd = Some(workspace.to_string_lossy().into_owned());
            config.env.insert(
                "DSH_HOME".into(),
                home.path().to_string_lossy().into_owned(),
            );
            config.env.insert(
                "DSH_CUA_WORKSPACE".into(),
                workspace.to_string_lossy().into_owned(),
            );
            Some(home)
        } else {
            None
        };
    let config = &request.server.config;
    let (command_name, program, arguments, cwd) = prepare_stdio_launch(&request).await?;
    let mut command = executor.command(program);
    command
        .args(arguments)
        .envs(config.env.clone())
        .env_remove("BASH_ENV")
        .env_remove("ENV")
        .stdin(pl_remote_helper::Stdio::Piped)
        .stdout(pl_remote_helper::Stdio::Piped)
        .stderr(pl_remote_helper::Stdio::Piped);
    if let Some(cwd) = &cwd {
        command.current_dir(cwd);
    }
    let workspace_root_uri = if desktop_home.is_none() {
        cwd.as_deref().and_then(|path| {
            stdio_root_file_uri(
                path,
                matches!(
                    request.server.execution_context,
                    McpExecutionContext::Remote { .. }
                ),
            )
        })
    } else {
        None
    };
    let child = tokio::select! {
        biased;
        _=cancel.cancelled()=>return Err(connection_error(&request.server_id,"MCP stdio start cancelled")),
        result=command.spawn()=>result.map_err(|error|connection_error(&request.server_id,error))?,
    };
    let mut process = crate::command::managed_child(child, None);

    let stdin = process.take_stdin();
    let stdout = process.take_stdout();
    let stderr = process.take_stderr();
    let (Some(stdin), Some(stdout)) = (stdin, stdout) else {
        super::close_stdio_command(Some(process))
            .await
            .map_err(|error| connection_error(&request.server_id, error))?;
        return Err(connection_error(
            &request.server_id,
            format!("remote stdio command {command_name} did not expose piped stdio"),
        ));
    };

    let stderr = stderr.map(|stderr| StderrCapture::spawn(stderr, &config.env));
    let transport = AsyncRwTransport::new_client(stdout, stdin);
    let (protocol_version, lifecycle) = startup_lifecycle(config.startup_mode);
    let mut handler = client_handler(&request.server_id, protocol_version, tool_list_changed);
    if let Some(root_uri) = workspace_root_uri {
        handler = handler.with_workspace_root(root_uri);
    }
    if let Some(home) = desktop_home {
        handler.info.capabilities.elicitation =
            Some(rmcp::model::ElicitationCapability::new().with_form(Default::default()));
        handler.identity.desktop_home.set(home).expect("new client");
    }
    let handshake = handler.serve_observed(transport, lifecycle);
    let service = tokio::select! {
        biased;
        () = cancel.cancelled() => {
            super::close_stdio_command(Some(process)).await.map_err(|error|connection_error(&request.server_id,error))?;
            return Err(connection_error(
                &request.server_id,
                "MCP connection cancelled during remote stdio handshake",
            ));
        }
        result = handshake => match result {
            Ok(service) => service,
            Err(error) => {
                tokio::task::yield_now().await;
                let rendered = stderr.as_ref().and_then(StderrCapture::render).map_or_else(
                    || error.to_string(),
                    |stderr| format!("{error}; stderr: {stderr}"),
                );
                super::close_stdio_command(Some(process)).await.map_err(|error|connection_error(&request.server_id,error))?;
                return Err(connection_error(&request.server_id, rendered));
            }
        }
    };

    Ok(ConnectedMcp::from_running_with_stdio_command(service, process, close_timeout).await)
}

async fn prepare_stdio_launch(
    request: &McpConnectRequest,
) -> Result<(String, String, Vec<String>, Option<String>)> {
    let config = &request.server.config;
    let command_name = config
        .command
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| connection_config_error(&request.server_id, "stdio command is required"))?
        .to_string();

    let (program, arguments, cwd) = match &request.server.execution_context {
        McpExecutionContext::Host => {
            let (_, resolved) = super::resolve_stdio_program(request)?;
            let program = resolved
                .executable
                .into_os_string()
                .into_string()
                .map_err(|_| connection_error(&request.server_id, "stdio program is not UTF-8"))?;
            let mut args = resolved
                .prefix_args
                .into_iter()
                .map(|arg| {
                    arg.into_string().map_err(|_| {
                        connection_error(&request.server_id, "stdio argument is not UTF-8")
                    })
                })
                .collect::<Result<Vec<_>>>()?;
            args.extend(config.args.clone());
            (program, args, config.cwd.clone())
        }
        McpExecutionContext::Remote { binding } => {
            let cwd =
                binding.resolve_protocol_cwd(config.cwd.as_deref().map(std::path::Path::new))?;
            let cwd = binding.validate_workspace_cwd(&cwd).await?;
            (command_name.clone(), config.args.clone(), Some(cwd))
        }
    };
    Ok((command_name, program, arguments, cwd))
}

fn stdio_root_file_uri(path: &str, remote_posix: bool) -> Option<String> {
    if remote_posix {
        if !path.starts_with('/') {
            return None;
        }
        let mut uri = url::Url::parse("file:///").ok()?;
        let trimmed = path.trim_end_matches('/');
        if !trimmed.is_empty() {
            uri.path_segments_mut()
                .ok()?
                .clear()
                .extend(trimmed.split('/').skip(1));
        }
        return Some(uri.into());
    }
    let normalized = dunce::simplified(std::path::Path::new(path));
    if !normalized.is_absolute() {
        return None;
    }
    url::Url::from_file_path(normalized).ok().map(String::from)
}

#[cfg(test)]
mod tests {
    use super::stdio_root_file_uri;

    #[test]
    fn stdio_root_file_uri_encodes_remote_posix_and_local_paths() {
        assert_eq!(
            stdio_root_file_uri("/home/dev/my project/", true).as_deref(),
            Some("file:///home/dev/my%20project")
        );
        assert_eq!(stdio_root_file_uri("/", true).as_deref(), Some("file:///"));
        assert_eq!(stdio_root_file_uri("relative/dir", true), None);
        assert_eq!(stdio_root_file_uri("relative/dir", false), None);

        let local = std::env::temp_dir();
        let uri = stdio_root_file_uri(&local.to_string_lossy(), false).expect("local file uri");
        assert!(uri.starts_with("file://"), "{uri}");
    }
}
