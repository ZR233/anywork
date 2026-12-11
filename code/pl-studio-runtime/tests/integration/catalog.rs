use pl_studio_config::toml_schema::{self, DocumentMigrationFailed};
use pl_studio_migration::catalog::schema;
use pl_studio_protocol as protocol;
use pl_studio_protocol::ThreadStatus;
use pl_studio_session::records::row_projection;
use pl_studio_storage::{
    catalog::{CatalogDelta, CatalogDocument, CatalogStore},
    records::{
        AcpDirectoryTitle, AcpPeerTitle, AcpTitleLabel, AgentDirectoryRecord,
        SessionDirectoryRecord,
    },
};

async fn load(path: std::path::PathBuf) -> anyhow::Result<CatalogStore> {
    CatalogStore::load(path, schema::load_document).await
}

fn current_document() -> CatalogDocument {
    CatalogDocument {
        revision: 7,
        sessions: vec![SessionDirectoryRecord {
            session_id: "thread-a".into(),
            root_agent_id: "thread-a".into(),
            workspace_id: "project-a".into(),
            title: "Root".into(),
            acp_title: None,
            native_mode: Some(protocol::mode::ThreadModeId::auto()),
            workspace_mode: protocol::ThreadWorkspaceMode::Local,
            delegation_mode: protocol::DelegationMode::Profile,
            delegation_preference: protocol::DelegationPreference::Balanced,
            workspace_path: "/tmp/a".into(),
            created_at: 10,
            updated_at: 20,
            last_user_message_at: Some(15),
            archived: false,
        }],
        agents: vec![AgentDirectoryRecord {
            agent_id: "thread-a".into(),
            session_id: "thread-a".into(),
            parent_agent_id: None,
            thread_id: "thread-a".into(),
            role: "root".into(),
            title: None,
            backend: protocol::AgentBackend::Native {
                config: protocol::NativeAgentConfig {
                    route: None,
                    system_instructions: None,
                },
                status: ThreadStatus::Idle,
            },
            explicitly_closed: false,
            created_at: 10,
            updated_at: 20,
        }],
    }
}

#[tokio::test]
async fn current_bytes_are_not_rewritten_and_keep_revision() {
    let dir = tempfile::tempdir().expect("temp");
    let path = dir.path().join("catalog.toml");
    let document = current_document();
    let encoded = toml_schema::encode(&document, schema::SCHEMA_KEY).expect("encode");
    assert!(!encoded.contains("acpTitle"), "Native wire is unchanged");
    tokio::fs::write(&path, &encoded).await.expect("write");
    let store = load(path.clone()).await.expect("load current");
    assert_eq!(toml::from_str::<toml::Table>(&tokio::fs::read_to_string(&path).await.unwrap()).unwrap()["revision"].as_integer(), Some(7));
    assert_eq!(
        tokio::fs::read_to_string(&path).await.expect("read"),
        encoded
    );

    let session = store.get_session("thread-a").expect("session");
    let agent = store.get_agent("thread-a").expect("agent");
    store
        .apply_delta(
            CatalogDelta {
                session_upserts: vec![session],
                agent_upserts: vec![agent],
                ..Default::default()
            },
            20,
        )
        .await
        .expect("idempotent directory delta");
    assert_eq!(toml::from_str::<toml::Table>(&tokio::fs::read_to_string(&path).await.unwrap()).unwrap()["revision"].as_integer(), Some(7));
    assert_eq!(
        tokio::fs::read_to_string(&path).await.expect("read"),
        encoded
    );
}

#[tokio::test]
async fn current_acp_titles_keep_wire_values_and_project_without_changing_local_labels() {
    let cases = [
        (
            AcpTitleLabel::AwaitingInput,
            None,
            "awaitingInput",
            "本地名称",
        ),
        (
            AcpTitleLabel::Fallback,
            Some(AcpPeerTitle::Listed {
                title: "名单标题".into(),
            }),
            "fallback",
            "名单标题",
        ),
        (
            AcpTitleLabel::Fallback,
            Some(AcpPeerTitle::Pushed {
                title: Some("主动标题".into()),
            }),
            "fallback",
            "主动标题",
        ),
        (
            AcpTitleLabel::Fallback,
            Some(AcpPeerTitle::Pushed { title: None }),
            "fallback",
            "本地名称",
        ),
        (
            AcpTitleLabel::Alias,
            Some(AcpPeerTitle::Pushed {
                title: Some("被别名遮蔽".into()),
            }),
            "alias",
            "本地名称",
        ),
        (
            AcpTitleLabel::Legacy,
            Some(AcpPeerTitle::Listed {
                title: "旧会话的对端标题".into(),
            }),
            "legacy",
            "旧会话的对端标题",
        ),
    ];
    let dir = tempfile::tempdir().expect("temp");
    for (index, (label, peer, wire_label, expected_display)) in cases.into_iter().enumerate() {
        let mut document = current_document();
        let mut child = document.agents[0].clone();
        child.agent_id = "child".into();
        child.thread_id = "child".into();
        child.parent_agent_id = Some("thread-a".into());
        child.title = Some("子任务摘要".into());
        document.agents.push(child);
        document.sessions[0].title = "本地名称".into();
        document.sessions[0].native_mode = None;
        if label == AcpTitleLabel::AwaitingInput {
            document.sessions[0].last_user_message_at = None;
        }
        document.sessions[0].acp_title = Some(AcpDirectoryTitle {
            label,
            peer: peer.clone(),
        });
        document.agents[0].backend = protocol::AgentBackend::Acp {
            reference: protocol::AcpSessionReference {
                account_id: "account".into(),
                acp_session_id: "remote-session".into(),
                cwd: "/tmp/a".into(),
            },
        };
        let encoded = toml_schema::encode(&document, schema::SCHEMA_KEY).expect("encode ACP");
        let table: toml::Table = toml::from_str(&encoded).expect("wire");
        assert_eq!(table["schemaVersion"].as_integer(), Some(9));
        let title = &table["sessions"][0]["acpTitle"];
        assert_eq!(title["label"].as_str(), Some(wire_label));
        match peer {
            None => assert!(title.get("peer").is_none()),
            Some(AcpPeerTitle::Listed { title: expected }) => {
                assert_eq!(title["peer"]["source"].as_str(), Some("listed"));
                assert_eq!(title["peer"]["title"].as_str(), Some(expected.as_str()));
            }
            Some(AcpPeerTitle::Pushed { title: expected }) => {
                assert_eq!(title["peer"]["source"].as_str(), Some("pushed"));
                assert_eq!(
                    title["peer"].get("title").and_then(toml::Value::as_str),
                    expected.as_deref()
                );
            }
        }
        for agent in table["agents"].as_array().expect("agents") {
            assert!(agent.get("acpTitle").is_none());
        }
        let path = dir.path().join(format!("catalog-{index}.toml"));
        tokio::fs::write(&path, &encoded)
            .await
            .expect("write current ACP");
        let store = load(path.clone()).await.expect("load current ACP");
        assert_eq!(store.sessions(), document.sessions);
        assert_eq!(store.agents(), document.agents);
        assert_eq!(
            tokio::fs::read_to_string(path).await.expect("read current"),
            encoded
        );
        let session = store.get_session("thread-a").expect("session");
        assert_eq!(session.title, "本地名称");
        assert_eq!(session.display_title(), expected_display);
        let root_row = row_projection(&session, &store.get_agent("thread-a").expect("root"));
        assert_eq!(root_row.title, expected_display);
        let child_row = row_projection(&session, &store.get_agent("child").expect("child"));
        assert_eq!(child_row.title, "子任务摘要");
    }
}

#[tokio::test]
async fn invalid_root_topologies_preserve_original_catalog() {
    let dir = tempfile::tempdir().expect("temp");
    let path = dir.path().join("catalog.toml");
    let mut extra_root = current_document();
    let mut extra = extra_root.agents[0].clone();
    extra.agent_id = "extra-root".into();
    extra.thread_id = "extra-thread".into();
    extra_root.agents.push(extra);
    let mut cross_root = current_document();
    let mut other_session = cross_root.sessions[0].clone();
    other_session.session_id = "other-session".into();
    cross_root.sessions.push(other_session);
    for raw in [
        toml_schema::encode(&extra_root, schema::SCHEMA_KEY).unwrap(),
        toml_schema::encode(&cross_root, schema::SCHEMA_KEY).unwrap(),
    ] {
        tokio::fs::write(&path, &raw).await.unwrap();
        let error = load(path.clone()).await.err().expect("reject topology");
        assert!(error.is::<DocumentMigrationFailed>(), "{error:#}");
        assert_eq!(tokio::fs::read_to_string(&path).await.unwrap(), raw);
    }
}

#[tokio::test]
async fn directory_delta_never_publishes_half_a_session_and_allows_last_deletion() {
    let dir = tempfile::tempdir().expect("temp");
    let path = dir.path().join("catalog.toml");
    let store = load(path.clone()).await.unwrap();
    store.persist_if_absent().await.unwrap();
    let before = tokio::fs::read(&path).await.unwrap();
    let document = current_document();
    let partial = CatalogDelta {
        session_upserts: document.sessions.clone(),
        ..Default::default()
    };
    assert!(store.apply_delta(partial, 20).await.is_err());
    assert_eq!(tokio::fs::read(&path).await.unwrap(), before);
    assert!(store.sessions().is_empty());
    let complete = CatalogDelta {
        session_upserts: document.sessions,
        agent_upserts: document.agents,
        ..Default::default()
    };
    store.apply_delta(complete.clone(), 20).await.unwrap();
    let committed = tokio::fs::read(&path).await.unwrap();
    store.apply_delta(complete, 20).await.unwrap();
    assert_eq!(tokio::fs::read(&path).await.unwrap(), committed);
    let reopened = load(path.clone()).await.unwrap();
    assert_eq!(reopened.agents().len(), 1);
    drop(reopened);
    store
        .apply_delta(
            CatalogDelta {
                thread_deletions: vec!["thread-a".into()],
                ..Default::default()
            },
            20,
        )
        .await
        .unwrap();
    let empty = load(path).await.expect("legitimate empty catalog");
    assert!(empty.sessions().is_empty());
    assert!(empty.agents().is_empty());
}

#[tokio::test]
async fn validation_failure_leaves_original_bytes() {
    let dir = tempfile::tempdir().expect("temp");
    let path = dir.path().join("catalog.toml");
    let raw = "schemaVersion = 6\nrevision = 0\nsessions = []\nagents = []\n";
    tokio::fs::write(&path, raw).await.expect("write");
    let error = load(path.clone()).await.err().expect("invalid revision");
    assert!(error.is::<DocumentMigrationFailed>());
    assert_eq!(
        tokio::fs::read_to_string(&path).await.expect("unchanged"),
        raw
    );
}
