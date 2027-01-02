use super::types::*;
use crate::api::studio::convert::thread_stream::bridge_session_row;
use crate::api::studio::types::BridgeResourceStamp;
use pl_studio_runtime as p;

impl From<BridgeThreadDirectoryQuery> for p::ThreadDirectoryQuery {
    fn from(value: BridgeThreadDirectoryQuery) -> Self {
        Self {
            workspace_id: value.workspace_id,
            search: value.search,
            archived: value.archived,
            filter: match value.filter {
                BridgeThreadDirectoryFilter::All => p::ThreadDirectoryFilter::All,
                BridgeThreadDirectoryFilter::Running => p::ThreadDirectoryFilter::Running,
                BridgeThreadDirectoryFilter::Attention => p::ThreadDirectoryFilter::Attention,
                BridgeThreadDirectoryFilter::DesktopActivity => {
                    p::ThreadDirectoryFilter::DesktopActivity
                }
            },
            thread_ids: value.thread_ids,
            excluded_thread_ids: value.excluded_thread_ids,
            group_by_workspace: value.group_by_workspace,
            pinned_workspace_ids: value.pinned_workspace_ids,
        }
    }
}

impl From<BridgeThreadDirectoryWindow> for p::ThreadDirectoryWindow {
    fn from(value: BridgeThreadDirectoryWindow) -> Self {
        Self {
            before: value.before,
            limit: value.limit,
        }
    }
}

pub(crate) fn directory_frame(value: p::ThreadDirectoryFrame) -> BridgeThreadDirectoryFrame {
    BridgeThreadDirectoryFrame {
        query: BridgeThreadDirectoryQuery {
            workspace_id: value.query.workspace_id,
            search: value.query.search,
            archived: value.query.archived,
            filter: match value.query.filter {
                p::ThreadDirectoryFilter::All => BridgeThreadDirectoryFilter::All,
                p::ThreadDirectoryFilter::Running => BridgeThreadDirectoryFilter::Running,
                p::ThreadDirectoryFilter::Attention => BridgeThreadDirectoryFilter::Attention,
                p::ThreadDirectoryFilter::DesktopActivity => {
                    BridgeThreadDirectoryFilter::DesktopActivity
                }
            },
            thread_ids: value.query.thread_ids,
            excluded_thread_ids: value.query.excluded_thread_ids,
            group_by_workspace: value.query.group_by_workspace,
            pinned_workspace_ids: value.query.pinned_workspace_ids,
        },
        window: BridgeThreadDirectoryWindow {
            before: value.window.before,
            limit: value.window.limit,
        },
        stamp: stamp(value.stamp),
        thread_ids: value.thread_ids,
        workspace_ids: value.workspace_ids,
        next_cursor: value.next_cursor,
        desktop_activity: value
            .desktop_activity
            .map(|activity| BridgeDesktopActivity {
                has_work: activity.has_work,
                interaction_watermark: activity.interaction_watermark,
            }),
    }
}

pub(crate) fn metadata_frame(value: p::ThreadMetadataFrame) -> BridgeThreadMetadataFrame {
    BridgeThreadMetadataFrame {
        thread_id: value.thread_id,
        stamp: stamp(value.stamp),
        row: value.row.map(bridge_session_row),
        root_thread_id: value.root_thread_id,
    }
}

fn stamp(value: p::ResourceStamp) -> BridgeResourceStamp {
    BridgeResourceStamp {
        resource_key: value.resource_key,
        owner_epoch: value.owner_epoch,
        revision: value.revision,
    }
}
