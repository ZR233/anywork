use super::*;
use crate::tool::opaque::ToolAuthorization;

fn catalog_result(step: &ModelStep, id: &str) -> Value {
    let record = step
        .request
        .context
        .records
        .iter()
        .find(|record| {
            matches!(&record.source, ContextSource::ToolResult { call_id, .. } if call_id == id)
        })
        .expect("paired discovery result");
    let [ContextContent::Text { text }] = record.content.as_slice() else {
        panic!("expected one result body");
    };
    serde_json::from_str(text).unwrap()
}

#[tokio::test(start_paused = true)]
async fn discovery_cursor_follows_the_frozen_authorized_catalog_across_steps() {
    let (thread, mut steps) = model_thread();
    let started = CancellationToken::new();
    let stable_authorization = ToolAuthorization::unique();
    let revoked_authorization = ToolAuthorization::unique();
    let tool = |id: &str, authorization: &ToolAuthorization| {
        let author = ProbeProcess {
            started: started.clone(),
            finish: CancellationToken::new(),
        };
        Registration::prepare(id.into(), author.definition().clone(), false)
            .unwrap()
            .attach(ToolHandle::new(author))
            .with_authorization(authorization.clone())
    };
    let visible_tools = || {
        vec![
            tool("a.lookup", &stable_authorization),
            tool("z.lookup", &stable_authorization),
        ]
    };
    let mut original_tools = visible_tools();
    original_tools.push(tool("hidden.lookup", &revoked_authorization));
    install(
        &thread,
        |_, _| async { panic!("discovery must not admit a program") },
        original_tools,
    )
    .await;
    revoked_authorization.revoke();

    let running = run(&thread);
    let page = |id: &str, cursor: Option<&str>| {
        call(
            id,
            "discover_tools",
            json!({"op":"list","limit":1,"cursor":cursor}),
        )
    };
    next_step(&mut steps)
        .await
        .respond
        .send(vec![page("first", None)])
        .unwrap();
    let second = next_step(&mut steps).await;
    let first = catalog_result(&second, "first");
    assert_eq!(first["tools"][0]["id"], "a.lookup");
    let cursor = first["nextCursor"].as_str().unwrap();
    second
        .respond
        .send(vec![
            page("next", Some(cursor)),
            call(
                "details",
                "discover_tools",
                json!({"op":"details","ids":["hidden.lookup","missing.lookup"]}),
            ),
        ])
        .unwrap();

    let frozen = next_step(&mut steps).await;
    let next = catalog_result(&frozen, "next");
    assert_eq!(next["tools"][0]["id"], "z.lookup");
    assert_eq!(next["nextCursor"], Value::Null);
    assert_eq!(
        catalog_result(&frozen, "details"),
        json!({"tools":[],"unavailableIds":["hidden.lookup","missing.lookup"]})
    );

    // Replace both instances with the same declarations and the same authority.
    install(
        &thread,
        |_, _| async { panic!("discovery must not admit a program") },
        visible_tools(),
    )
    .await;
    frozen
        .respond
        .send(vec![page("stale-frozen", Some(cursor))])
        .unwrap();
    let refreshed = next_step(&mut steps).await;
    let stale_frozen = catalog_result(&refreshed, "stale-frozen");
    refreshed
        .respond
        .send(vec![
            page("stale-refreshed", Some(cursor)),
            page("restarted", None),
        ])
        .unwrap();

    let last = next_step(&mut steps).await;
    assert_eq!(
        catalog_result(&last, "stale-refreshed")["error"]["code"],
        "stale_cursor"
    );
    assert_eq!(stale_frozen["error"]["code"], "stale_cursor");
    let restarted = catalog_result(&last, "restarted");
    assert_eq!(restarted["tools"], first["tools"]);
    assert_ne!(restarted["nextCursor"].as_str().unwrap(), cursor);
    assert!(!started.is_cancelled());
    assert!(thread.snapshot().tasks.is_empty());
    assert!(reports(&last.request.context).is_empty());
    last.respond.send(vec![]).unwrap();
    assert_eq!(complete(running).await.model_steps, 5);
    thread.close().await.unwrap();
}

#[tokio::test]
async fn frozen_program_docs_track_eligible_declarations_not_instances() {
    use crate::tool::{
        documentation::{on_demand_documentation_digest, render_resident},
        opaque::{ToolDocumentation, ToolManager},
    };

    let mut registry = ToolManager::default();
    let authority = ToolAuthorization::unique();
    let tools = |reversed: bool| {
        let program = ProgramAuthor(|_, _| async { Ok(ToolOutput::json(json!(null))) });
        let control = register_run_code(
            Registration::prepare("run_code".into(), program.definition().clone(), false)
                .unwrap()
                .attach(ToolHandle::new(program)),
            |_| {
                Ok(ProgramTiming {
                    wake_interval: None,
                    timeout: None,
                })
            },
        )
        .unwrap();
        let probe = |id: &str, documentation, authorization: &ToolAuthorization| {
            let author = ProbeProcess {
                started: CancellationToken::new(),
                finish: CancellationToken::new(),
            };
            Registration::prepare(id.into(), author.definition().clone(), false)
                .unwrap()
                .attach(ToolHandle::new(author))
                .with_documentation(documentation)
                .with_authorization(authorization.clone())
        };
        let mut registrations = vec![
            control,
            discover_tools::register().unwrap(),
            probe("read", ToolDocumentation::Resident, &authority),
            probe(
                "query",
                ToolDocumentation::OnDemand,
                &ToolAuthorization::unique(),
            ),
        ];
        if reversed {
            registrations.reverse();
        }
        registrations
    };
    registry.replace(tools(false)).unwrap();
    let plan = registry.freeze();
    let original = plan.program_catalog();
    let sdk = render_resident(&original).unwrap();
    let revision = on_demand_documentation_digest(&original).unwrap();
    assert!(sdk.as_ref().unwrap().contains("id: read"));
    assert!(revision.is_some());

    registry.replace(tools(true)).unwrap();
    for _ in 0..100 {
        let next = registry.freeze().program_catalog();
        assert_eq!(render_resident(&next).unwrap(), sdk);
        assert_eq!(on_demand_documentation_digest(&next).unwrap(), revision);
    }
    assert!(plan.program_catalog_is_current(&registry));
    let mut excluded = registry.freeze();
    excluded.exclude_tools(&["run_code".into(), "query".into()]);
    assert!(
        render_resident(&excluded.program_catalog())
            .unwrap()
            .is_some()
    );
    assert!(
        on_demand_documentation_digest(&excluded.program_catalog())
            .unwrap()
            .is_none()
    );

    authority.revoke();
    assert!(!plan.program_catalog_is_current(&registry));
    assert!(
        render_resident(&registry.freeze().program_catalog())
            .unwrap()
            .is_none()
    );
    registry
        .replace(vec![discover_tools::register().unwrap()])
        .unwrap();
    assert!(registry.freeze().program_catalog().is_empty());
    drop(excluded);
    drop(plan);
    registry.close().await.unwrap();
}
