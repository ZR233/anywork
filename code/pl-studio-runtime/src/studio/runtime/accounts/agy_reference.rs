use super::StudioAccountsHandle;
use anyhow::Result;

impl StudioAccountsHandle<'_> {
    /// Whether this exact current ACP account uses the recognized agy CLI launch.
    /// This is a read-only identity check, not a connection or usage probe.
    pub fn is_agy_account(self, account_id: &str) -> Result<bool> {
        Ok(self
            .runtime
            .config_runtime
            .with_consistent_snapshot(|config, _| {
                config.acp.definitions.get(account_id).is_some_and(|entry| {
                    super::super::acp_accounts::is_agy_account(&entry.definition)
                })
            })?)
    }
}

#[cfg(test)]
mod tests {
    use crate::{StudioHostKind, StudioRuntime, StudioRuntimeOptions};
    use anyhow::Result;

    #[tokio::test]
    async fn agy_reference_identity_uses_exact_published_launch() -> Result<()> {
        let home = tempfile::tempdir()?;
        let definitions = home.path().join("acp");
        std::fs::create_dir(&definitions)?;
        for (id, command, args) in [
            ("agy", "/example/agy", "['acp']"),
            ("wrong-args", "/example/agy", "['acp', '--other']"),
            ("other", "/example/other", "['acp']"),
        ] {
            std::fs::write(
                definitions.join(format!("{id}.toml")),
                format!(
                    "schema_version=1\nid='{id}'\ndisplay_name='{id}'\nenabled=true\ncommand='{command}'\nargs={args}\n"
                ),
            )?;
        }
        let runtime = StudioRuntime::initialize(StudioRuntimeOptions {
            studio_home: Some(home.path().to_owned()),
            host: StudioHostKind::Test,
            ..StudioRuntimeOptions::desktop()
        })
        .await?;
        assert!(runtime.accounts().is_agy_account("agy")?);
        assert!(!runtime.accounts().is_agy_account("wrong-args")?);
        assert!(!runtime.accounts().is_agy_account("other")?);
        assert!(!runtime.accounts().is_agy_account("missing")?);
        runtime.shutdown_runtime().await?;
        Ok(())
    }
}
