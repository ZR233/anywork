//! Host-independent POSIX path handling for remote workspaces.

use std::path::Path;

/// 远端绝对路径不满足跨端 POSIX 契约。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RemotePathError {
    #[error("remote path must not be empty")]
    Empty,
    #[error("remote path must be absolute: {path}")]
    Relative { path: String },
    #[error("remote path must not contain `..`: {path}")]
    ParentComponent { path: String },
}

/// 把跨端边界的远端绝对路径规范化为 canonical POSIX 字符串。
///
/// 宿主形态（含 Windows 路径分隔符）在提交给远端 helper 之前统一为 POSIX，重复分隔符
/// 与 `.` 被折叠，`..` 则被拒绝。workspace 打开、远端 Git、durable lease 与身份比较
/// 必须共用该结果，不能各自解释宿主 `Path`。
pub fn normalize_remote_absolute_path(path: &str) -> Result<String, RemotePathError> {
    if path.is_empty() {
        return Err(RemotePathError::Empty);
    }
    let normalized = path.replace('\\', "/");
    if !normalized.starts_with('/') {
        return Err(RemotePathError::Relative {
            path: path.to_string(),
        });
    }
    let components =
        normalized_components(&normalized).map_err(|()| RemotePathError::ParentComponent {
            path: path.to_string(),
        })?;
    Ok(if components.is_empty() {
        "/".to_string()
    } else {
        format!("/{}", components.join("/"))
    })
}

/// 已连接执行目标的主目录，按该目标自身的路径契约校验后返回。
///
/// 远端目标必须报告绝对 POSIX 路径并经 [`normalize_remote_absolute_path`] 规范化；本地目标
/// 保留宿主拼写但必须是绝对路径。返回 `None` 表示目标没有报告可用主目录：调用方不得改用
/// 桌面宿主主目录或进程当前目录替代远端身份。
pub fn target_home_dir(
    executor: &pl_remote_helper::Executor,
) -> Result<Option<String>, RemotePathError> {
    let Some(home) = executor.target_info().home.as_deref() else {
        return Ok(None);
    };
    if executor.is_local() {
        return if Path::new(home).is_absolute() {
            Ok(Some(home.to_owned()))
        } else {
            Err(RemotePathError::Relative {
                path: home.to_owned(),
            })
        };
    }
    Ok(Some(normalize_remote_absolute_path(home)?))
}

pub(crate) fn relative_workspace_path(root: &str, path: &Path) -> Result<String, ()> {
    let root = normalize_remote_absolute_path(root).map_err(|_| ())?;
    let path = path.to_string_lossy().replace('\\', "/");
    let relative = if path.starts_with('/') {
        let path = normalize_remote_absolute_path(&path).map_err(|_| ())?;
        if path == root {
            String::new()
        } else if root == "/" {
            path.trim_start_matches('/').to_string()
        } else {
            path.strip_prefix(&format!("{root}/"))
                .ok_or(())?
                .to_string()
        }
    } else {
        path
    };
    normalize_relative(&relative)
}

fn normalize_relative(path: &str) -> Result<String, ()> {
    let components = normalized_components(path)?;
    Ok(if components.is_empty() {
        ".".to_string()
    } else {
        components.join("/")
    })
}

fn normalized_components(path: &str) -> Result<Vec<&str>, ()> {
    path.split('/')
        .filter(|component| !component.is_empty() && *component != ".")
        .map(|component| {
            if component == ".." {
                Err(())
            } else {
                Ok(component)
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 本地目标保留宿主拼写；远端目标的规范化契约由 `normalize_remote_absolute_path` 的用例覆盖。
    #[test]
    fn a_local_target_reports_its_own_home_spelling() {
        let executor = pl_remote_helper::Executor::local().unwrap();
        let reported = executor.target_info().home.clone();
        match target_home_dir(&executor).unwrap() {
            Some(home) => assert_eq!(Some(home), reported),
            None => assert!(reported.is_none()),
        }
    }
}
