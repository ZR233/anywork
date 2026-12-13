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
        documentation::render_resident_reference,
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
                    wake: Default::default(),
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
    let sdk = render_resident_reference(&original);
    assert!(sdk.as_ref().unwrap().contains("id: read"));

    registry.replace(tools(true)).unwrap();
    for _ in 0..100 {
        assert_eq!(
            render_resident_reference(&registry.freeze().program_catalog()),
            sdk
        );
    }
    let mut excluded = registry.freeze();
    excluded.exclude_tools(&["run_code".into(), "query".into()]);
    assert_eq!(render_resident_reference(&excluded.program_catalog()), sdk);
    authority.revoke();
    assert_eq!(render_resident_reference(&plan.program_catalog()), sdk);
    assert!(render_resident_reference(&registry.freeze().program_catalog()).is_none());
    registry
        .replace(vec![discover_tools::register().unwrap()])
        .unwrap();
    assert!(registry.freeze().program_catalog().is_empty());
    drop(excluded);
    drop(plan);
    registry.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn unpublished_catalog_changes_do_not_discard_a_prepared_model_request() {
    use crate::thread::context_preparation::{
        ContextPreparation, ContextPreparationHook, ContextPreparationRequest, ContextPreparer,
    };

    #[derive(Debug)]
    struct Observe(mpsc::UnboundedSender<bool>);
    impl ContextPreparationHook for Observe {
        async fn before_step(&self, request: ContextPreparationRequest) -> ContextPreparation {
            self.0
                .send(request.has_tool("mcp__fixture_lookup"))
                .unwrap();
            ContextPreparation::Unchanged
        }
    }

    struct HeldModel {
        scripted: ScriptedModel,
        barrier: Option<(oneshot::Sender<()>, oneshot::Receiver<()>)>,
    }
    impl ModelSession for HeldModel {
        async fn prepare(
            &mut self,
            request: ModelRequest,
        ) -> Result<PreparedModelCall, ModelError> {
            let prepared = self.scripted.prepare(request).await?;
            if let Some((entered, release)) = self.barrier.take() {
                entered.send(()).unwrap();
                release.await.unwrap();
            }
            Ok(prepared)
        }

        async fn close(&mut self) -> Result<(), ModelError> {
            Ok(())
        }
    }

    let (prepared, entered) = oneshot::channel();
    let (release, released) = oneshot::channel();
    let (steps, mut requests) = mpsc::unbounded_channel();
    let (catalogs, mut observed) = mpsc::unbounded_channel();
    let thread = AgentHost::start(
        "catalog-before-admission".into(),
        DynModelSession::new(HeldModel {
            scripted: ScriptedModel(steps),
            barrier: Some((prepared, released)),
        }),
    )
    .unwrap();
    thread
        .set_context_preparation(Some(ContextPreparer::new(Observe(catalogs))))
        .await
        .unwrap();
    install_idle_controls(&thread).await;
    let running = run(&thread);
    entered.await.unwrap();
    assert_eq!(observed.recv().await, Some(false));
    let author = ProbeProcess {
        started: CancellationToken::new(),
        finish: CancellationToken::new(),
    };
    let registration = Registration::prepare(
        "mcp__fixture_lookup".into(),
        author.definition().clone(),
        false,
    )
    .unwrap()
    .attach(ToolHandle::new(author));
    install(
        &thread,
        |_, _| async { panic!("test only requests documentation") },
        vec![registration],
    )
    .await;
    release.send(()).unwrap();
    let first = next_step(&mut requests).await;
    assert!(
        observed.try_recv().is_err(),
        "the prepared request was discarded"
    );

    let details = |call_id| {
        call(
            call_id,
            "discover_tools",
            json!({"op":"details","ids":["mcp__fixture_lookup"]}),
        )
    };
    first.respond.send(vec![details("before-refresh")]).unwrap();
    let next = next_step(&mut requests).await;
    assert_eq!(observed.recv().await, Some(true));
    assert_eq!(
        catalog_result(&next, "before-refresh")["unavailableIds"],
        json!(["mcp__fixture_lookup"])
    );
    next.respond.send(vec![details("after-refresh")]).unwrap();
    let final_step = next_step(&mut requests).await;
    assert_eq!(
        catalog_result(&final_step, "after-refresh")["tools"][0]["id"],
        "mcp__fixture_lookup"
    );
    final_step.respond.send(vec![]).unwrap();
    assert_eq!(complete(running).await.model_steps, 3);
    thread.close().await.unwrap();
}
