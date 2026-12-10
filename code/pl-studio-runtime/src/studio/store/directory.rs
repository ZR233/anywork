pub(in crate::studio) use pl_studio_storage::studio_store::directory::*;

/// Thread 目录 keyset 分页游标：`v2:{sort_time}:{id}`。
///
/// `sort_time` 是 `(last_user_message_at ?? created_at)` 目录排序键。排序键语义与
/// v1（普通更新时间）不同，因此使用独立版本：旧 `v1:` 游标解码为 `None` 并回到
/// 首页重新读取，不会被解释成新排序键。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::studio) struct ThreadDirectoryCursor {
    pub(in crate::studio) sort_time: i64,
    pub(in crate::studio) id: String,
}

impl ThreadDirectoryCursor {
    pub(in crate::studio) fn encode(&self) -> String {
        format!("v2:{}:{}", self.sort_time, self.id)
    }

    pub(in crate::studio) fn decode(raw: &str) -> Option<Self> {
        let rest = raw.strip_prefix("v2:")?;
        let (sort_time, id) = rest.split_once(':')?;
        if id.trim().is_empty() {
            return None;
        }
        Some(Self {
            sort_time: sort_time.parse().ok()?,
            id: id.to_string(),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::studio) struct WorkspaceDirectoryCursor {
    pub(in crate::studio) pinned: bool,
    pub(in crate::studio) updated_at: i64,
    pub(in crate::studio) id: String,
}

impl WorkspaceDirectoryCursor {
    pub(in crate::studio) fn encode(&self) -> String {
        format!(
            "workspaces-v1:{}:{}:{}",
            u8::from(self.pinned),
            self.updated_at,
            self.id
        )
    }

    pub(in crate::studio) fn decode(value: &str) -> Option<Self> {
        let (pinned, rest) = value.strip_prefix("workspaces-v1:")?.split_once(':')?;
        let (updated_at, id) = rest.split_once(':')?;
        if id.trim().is_empty() {
            return None;
        }
        Some(Self {
            pinned: match pinned {
                "0" => false,
                "1" => true,
                _ => return None,
            },
            updated_at: updated_at.parse().ok()?,
            id: id.to_owned(),
        })
    }
}
