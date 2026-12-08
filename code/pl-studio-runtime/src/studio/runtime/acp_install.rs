use super::latest_observation::LatestObservation;
use std::ops::Deref;
use std::path::PathBuf;
use std::sync::Arc;

use tokio_util::sync::CancellationToken;

#[cfg(test)]
pub(crate) use pl_acp_install::source;
pub(crate) use pl_acp_install::{
    PrepareFailure, SUPPORTED_VERSION_RANGE, VerifiedInstall, automatic_install_availability,
};
#[cfg(all(test, any(target_os = "linux", windows)))]
pub(crate) use pl_acp_install::{archive, paths, prepare};

struct StudioAcpInstallHost {
    store: crate::studio::StudioStore,
    accounts: crate::studio::runtime::acp_accounts::AcpAccountRuntime,
}

impl pl_acp_install::AcpInstallHost for StudioAcpInstallHost {
    fn home(&self) -> PathBuf {
        self.store.paths().home().to_path_buf()
    }

    fn acp_servers_root(&self) -> PathBuf {
        self.store.acp_servers_root()
    }

    fn installation_ready(&self, provider: crate::AcpProvider, version: &str) {
        self.accounts.installation_ready(provider, version);
    }
}

#[derive(Clone)]
pub(crate) struct AcpInstallRuntime(pl_acp_install::AcpInstallRuntime);

impl AcpInstallRuntime {
    pub(crate) fn observe_acp_install(
        &self,
        owner_epoch: &str,
        cancellation: CancellationToken,
        runtime_cancellation: CancellationToken,
    ) -> LatestObservation<crate::AcpInstallSnapshot> {
        let signal = self.subscribe_state();
        let owner = self.clone();
        LatestObservation::open(
            signal,
            owner_epoch,
            cancellation,
            runtime_cancellation,
            move |_| std::future::ready(Ok(Some(owner.read_state()))),
            |value| value.revision,
        )
    }

    pub(crate) fn new(
        store: crate::studio::StudioStore,
        accounts: crate::studio::runtime::acp_accounts::AcpAccountRuntime,
    ) -> Self {
        Self(pl_acp_install::AcpInstallRuntime::new(Arc::new(
            StudioAcpInstallHost { store, accounts },
        )))
    }
}

impl Deref for AcpInstallRuntime {
    type Target = pl_acp_install::AcpInstallRuntime;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

pub(in crate::studio::runtime) async fn verified_install(
    store: &crate::studio::StudioStore,
    provider: crate::config::AcpProvider,
    cancellation: &CancellationToken,
) -> Result<VerifiedInstall, PrepareFailure> {
    let provider = match provider {
        crate::config::AcpProvider::Antigravity => crate::AcpProvider::Antigravity,
    };
    pl_acp_install::verified_install(
        store.paths().home().to_path_buf(),
        store.acp_servers_root(),
        provider,
        cancellation,
    )
    .await
}

/// 合成生命周期 peer 的测试安装；只在隔离测试 home 构造本地回执，不下载或冒充真实发行验收。
#[cfg(all(test, target_os = "linux"))]
pub(in crate::studio::runtime) fn seed_synthetic_install(
    store: &crate::studio::StudioStore,
    program: &[u8],
) {
    seed_synthetic_install_version(store, source::MINIMUM_SUPPORTED_VERSION, program);
}

#[cfg(all(test, any(target_os = "linux", windows)))]
pub(in crate::studio::runtime) fn seed_synthetic_install_version(
    store: &crate::studio::StudioStore,
    version: &str,
    program: &[u8],
) -> std::path::PathBuf {
    use sha2::Digest;
    let base = source::resolve_bundled(crate::AcpProvider::Antigravity).unwrap();
    let release = source::ResolvedRelease {
        release: crate::AcpInstallRelease {
            version: version.to_string(),
            target: base.release.target.clone(),
            archive_url: base
                .release
                .archive_url
                .replace(source::MINIMUM_SUPPORTED_VERSION, version),
            sha256: base.release.sha256.clone(),
        },
        command: base.command,
        args: base.args,
    };
    let id = source::installation_id(crate::AcpProvider::Antigravity, &release);
    let key = source::storage_key(&id).unwrap();
    let root = paths::ManagedRoot::open(
        store.paths().home(),
        store.acp_servers_root(),
        crate::AcpInstallStage::Publish,
    )
    .unwrap();
    let installed = root
        .ensure_dir(
            &["installed", "antigravity", &release.release.target, &key],
            crate::AcpInstallStage::Publish,
        )
        .unwrap();
    let path = installed.join(&release.command);
    std::fs::write(&path, program).unwrap();
    #[cfg(unix)]
    let mode = {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        Some(0o700)
    };
    #[cfg(windows)]
    let mode = None;
    archive::write_receipt(
        &root,
        &installed,
        &archive::Receipt {
            format: 1,
            installation_id: id,
            release: release.release,
            command: release.command.clone(),
            args: release.args,
            archive_sha256: "synthetic-no-archive".into(),
            members: vec![archive::ReceiptMember {
                path: release.command,
                size: program.len() as u64,
                sha256: hex::encode(sha2::Sha256::digest(program)),
                mode,
            }],
            directories: Vec::new(),
        },
    )
    .unwrap();
    path
}

#[cfg(test)]
#[path = "acp_install_upgrade_tests.rs"]
mod upgrade_tests;
