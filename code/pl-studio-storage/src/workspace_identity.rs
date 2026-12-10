//! Canonical frozen physical endpoint/path values shared by persisted Studio owners.
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum WorkspaceEndpoint {
    Local,
    Ssh {
        host: String,
        port: u16,
        username: String,
    },
}
impl WorkspaceEndpoint {
    pub fn from_profile(profile: Option<&pl_tool::remote::SshServerProfile>) -> Self {
        match profile {
            None => Self::Local,
            Some(profile) => Self::Ssh {
                host: profile.host_name.clone(),
                port: profile.port,
                username: profile.username.clone(),
            },
        }
    }
}

/// Only constructors supplied with OS/helper canonical results may create a new identity.
#[derive(Debug, Clone, Serialize, Deserialize, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkspaceIdentity {
    pub endpoint: WorkspaceEndpoint,
    pub root: String,
}
impl PartialEq for WorkspaceIdentity {
    fn eq(&self, other: &Self) -> bool {
        self.endpoint == other.endpoint && self.matches_root(&other.root)
    }
}
impl WorkspaceIdentity {
    pub fn canonical(endpoint: WorkspaceEndpoint, root: String) -> Result<Self> {
        match &endpoint {
            WorkspaceEndpoint::Local => {
                ensure!(
                    Path::new(&root).is_absolute(),
                    "workspace identity is not absolute"
                );
                ensure!(
                    !Path::new(&root).components().any(|part| matches!(
                        part,
                        std::path::Component::ParentDir | std::path::Component::CurDir
                    )),
                    "workspace identity is not normalized"
                );
            }
            WorkspaceEndpoint::Ssh { .. } => ensure!(
                pl_tool::remote::normalize_remote_absolute_path(&root)? == root,
                "SSH workspace identity is not canonical POSIX"
            ),
        }
        Ok(Self { endpoint, root })
    }
    /// Compares a frozen root without resolving or rebinding it. Only local paths use the host's
    /// component semantics and safe Windows prefix simplification; SSH paths stay POSIX strings.
    pub fn matches_root(&self, root: &str) -> bool {
        match self.endpoint {
            WorkspaceEndpoint::Local => {
                dunce::simplified(Path::new(&self.root)) == dunce::simplified(Path::new(root))
            }
            WorkspaceEndpoint::Ssh { .. } => self.root == root,
        }
    }
    pub fn within(&self, outer: &Self) -> bool {
        if self.endpoint != outer.endpoint {
            return false;
        }
        match self.endpoint {
            WorkspaceEndpoint::Local => dunce::simplified(Path::new(&self.root))
                .starts_with(dunce::simplified(Path::new(&outer.root))),
            WorkspaceEndpoint::Ssh { .. } => {
                self.root == outer.root
                    || self
                        .root
                        .strip_prefix(outer.root.trim_end_matches('/'))
                        .is_some_and(|suffix| suffix.starts_with('/'))
            }
        }
    }
}
