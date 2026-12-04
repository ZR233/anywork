use super::{
    Binding, CallFailure, ExecContext, ExecError, ExecOutput, ExecTool, ProcessCall, ProcessError,
    ProcessOutput, ReadEncoding, ToolHost, ValidatedRunCodeInput,
};
use mlua::{Lua, LuaSerdeExt};
use pl_agent_tool::{InputFormat, Tool};
use serde_json::{Value, json};
use std::{
    future::pending,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio_util::sync::CancellationToken;

#[test]
fn json_number_conversion_preserves_lua_numbers_and_container_semantics() {
    let lua = Lua::new();
    let input = json!({
        "zero": 0,
        "negative": -17,
        "large": 9_007_199_254_740_991_i64,
        "unsigned": u64::MAX,
        "fraction": 1.25,
        "nested": {"writtenBytes": 11, "code": 0, "nextCursor": 42},
        "items": [0, -2, 3.5],
        "emptyArray": [],
        "emptyObject": {},
        "null": null
    });
    lua.globals()
        .set("v", super::json_to_lua(&lua, &input).unwrap())
        .unwrap();
    let json_api = lua.create_table().unwrap();
    json_api.set("null", lua.null()).unwrap();
    json_api
        .set(
            "encode",
            lua.create_function(|lua, value: mlua::Value| {
                let value: serde_json::Value = lua.from_value(value)?;
                serde_json::to_string(&value).map_err(mlua::Error::external)
            })
            .unwrap(),
        )
        .unwrap();
    lua.globals().set("json", json_api).unwrap();
    lua.load(
        r#"
        for _, n in ipairs({v.zero, v.negative, v.large, v.unsigned, v.fraction,
                            v.nested.writtenBytes, v.nested.code, v.nested.nextCursor,
                            v.items[1], v.items[2], v.items[3]}) do
            assert(type(n) == "number")
        end
        assert(v.zero == 0 and v.zero + 3 == 3)
        assert(v.negative == -17 and v.negative * 2 == -34)
        assert(v.large == 9007199254740991)
        assert(v.unsigned > 0 and v.fraction == 1.25)
        assert(v.nested.writtenBytes == 11 and v.nested.code == 0 and v.nested.nextCursor == 42)
        assert(v.emptyArray ~= json.null and v.emptyObject ~= json.null and v.null == json.null)
        assert(json.encode(v.emptyArray) == "[]")
        assert(json.encode(v.emptyObject) == "{}")
    "#,
    )
    .exec()
    .unwrap();
    let roundtrip: serde_json::Value = lua.from_value(lua.globals().get("v").unwrap()).unwrap();
    assert_eq!(roundtrip["nested"]["writtenBytes"], 11);
    assert_eq!(roundtrip["emptyArray"], json!([]));
    assert_eq!(roundtrip["emptyObject"], json!({}));
}

#[test]
fn submission_schema_exposes_only_strict_input_and_the_async_receipt() {
    let declaration = super::run_code_definition();
    assert_eq!(declaration.name(), "run_code");
    assert_eq!(declaration.input(), &InputFormat::Text);
    assert_eq!(
        declaration.output_schema(),
        Some(&json!({
            "type": "object",
            "properties": {"id": {"type": "string"}, "status": {"enum": ["queued", "running"]}},
            "required": ["id", "status"],
            "additionalProperties": false
        })),
    );
}

#[test]
fn raw_source_admission_preserves_bytes_and_resolves_directives() {
    let source = "--! wake_ms=-1\r\n--! timeout_ms = 70\r\n--! max_output_bytes=1\r\nreturn [=[雪\\n\"quoted\"]=]\r\n";
    let input = ValidatedRunCodeInput::parse_source(source).unwrap();
    assert_eq!(input.code, source);
    assert_eq!(input.wake_interval(), None);
    assert_eq!(input.timeout(), Some(Duration::from_millis(70)));
    assert_eq!(input.max_output_bytes, 1);
    assert!(input.worker_args.is_none());

    let source = "return 1\n--! wake_ms=-1\n";
    let defaults = ValidatedRunCodeInput::parse_source(source).unwrap();
    assert_eq!(defaults.code, source);
    assert_eq!(defaults.wake_interval(), Some(Duration::from_secs(300)));
    assert_eq!(defaults.timeout(), None);
    assert_eq!(defaults.max_output_bytes, 32_768);

    // Compilation belongs to the worker, not source admission.
    assert!(ValidatedRunCodeInput::parse_source("local =").is_ok());
}

#[test]
fn raw_source_admission_rejects_bad_directives_before_execution() {
    for source in [
        "",
        " \n\u{2003}",
        "--! wake_ms=1\n ",
        "--! wake_ms=0\nreturn 1",
        "--! wake_ms=-2\nreturn 1",
        "--! wake_ms=9007199254740992\nreturn 1",
        "--! timeout_ms=-1\nreturn 1",
        "--! timeout_ms=0\nreturn 1",
        "--! timeout_ms=null\nreturn 1",
        "--! max_output_bytes=16777217\nreturn 1",
        "--! max_output_bytes=0\nreturn 1",
        "--! wake_ms=+1\nreturn 1",
        "--! wake_ms=1.5\nreturn 1",
        "--! wake_ms=\nreturn 1",
        "--! wake_ms=1\n--! wake_ms=2\nreturn 1",
        "--! unknown=1\nreturn 1",
        "--!wake_ms=1\nreturn 1",
        "--! wake_ms 1\nreturn 1",
    ] {
        assert!(
            matches!(
                ValidatedRunCodeInput::parse_source(source),
                Err(ExecError::InvalidInput(_))
            ),
            "{source:?}"
        );
    }
}

#[test]
fn source_directive_errors_identify_the_field_and_line() {
    for (source, message) in [
        (
            "--! wake_ms=-1\n--! wake_ms=2\nreturn 1",
            "duplicate run_code directive wake_ms on line 2",
        ),
        (
            "--! timeout_ms=null\nreturn 1",
            "directive timeout_ms on line 1: expected a positive decimal integer",
        ),
        (
            "--! other=1\nreturn 1",
            "unknown run_code directive other on line 1",
        ),
        (
            "--!wake_ms=1\nreturn 1",
            "directive on line 1: expected --! key=value",
        ),
    ] {
        let error = ValidatedRunCodeInput::parse_source(source).unwrap_err();
        assert!(error.to_string().contains(message), "{error}");
    }
}

#[tokio::test]
async fn unsupported_lua_globals_report_the_authorized_call_form() {
    for (source, expected) in [
        (r#"return task{op="list"}"#, "Call task as a top-level tool"),
        (
            r#"return io.open("proof.txt")"#,
            "Use an authorized file tool",
        ),
        (
            r#"local tools = require("tools")"#,
            "Remove require and use the preloaded tools, proc, json or mcp global directly.",
        ),
    ] {
        let source = ValidatedRunCodeInput::parse_source(source).unwrap();
        let output =
            super::execute_admitted(source, ProcessHost::default(), CancellationToken::new())
                .await
                .unwrap();
        let error = output.error.unwrap();
        assert!(error.contains(expected), "{error}");
    }
}

#[test]
fn admission_resolves_defaults_and_keeps_wakeup_and_timeout_independent() {
    let defaults = ValidatedRunCodeInput::parse(r#"{"code":"return 1"}"#).unwrap();
    assert_eq!(defaults.wake_interval(), Some(Duration::from_secs(300)));
    assert_eq!(defaults.timeout(), None);
    assert_eq!(defaults.max_output_bytes, 32_768);
    assert!(defaults.worker_args.unwrap().value.is_empty());

    let disabled = ValidatedRunCodeInput::parse(
        r#"{"code":"return 1","wakeIntervalMs":-1,"timeoutMs":70,"maxOutputBytes":1}"#,
    )
    .unwrap();
    assert_eq!(disabled.wake_interval(), None);
    assert_eq!(disabled.timeout(), Some(Duration::from_millis(70)));
    assert_eq!(disabled.max_output_bytes, 1);

    let custom = ValidatedRunCodeInput::parse(
        r#"{"code":"return 1","wakeIntervalMs":1,"maxOutputBytes":16777216}"#,
    )
    .unwrap();
    assert_eq!(custom.wake_interval(), Some(Duration::from_millis(1)));
    assert_eq!(custom.timeout(), None);
    assert_eq!(custom.max_output_bytes, 16_777_216);
}

#[test]
fn admission_rejects_legacy_fields_and_invalid_supplied_values() {
    for invalid in [
        json!({}),
        json!({"code": " \n\u{2003}"}),
        json!({"code": "return 1", "args": []}),
        json!({"code": "return 1", "args": null}),
        json!({"code": "return 1", "args": "{}"}),
        json!({"code": "return 1", "background": false}),
        json!({"code": "return 1", "yield": 0}),
        json!({"code": "return 1", "domain": "workspace"}),
    ] {
        assert_invalid_input(&invalid.to_string());
    }
    for (field, values) in [
        (
            "wakeIntervalMs",
            vec![
                json!(null),
                json!(0),
                json!(-2),
                json!(1.5),
                json!("1"),
                json!(9_007_199_254_740_992_u64),
            ],
        ),
        (
            "timeoutMs",
            vec![
                json!(null),
                json!(0),
                json!(-1),
                json!(1.5),
                json!(u64::MAX),
            ],
        ),
        (
            "maxOutputBytes",
            vec![
                json!(null),
                json!(0),
                json!(-1),
                json!(1.5),
                json!(16_777_217),
            ],
        ),
    ] {
        for value in values {
            let mut input = json!({"code": "return 1"});
            input[field] = value;
            assert_invalid_input(&input.to_string());
        }
    }
    assert_invalid_input(r#"{"code":"return 1","code":"return 2"}"#);
}

fn assert_invalid_input(input: &str) {
    let result = ValidatedRunCodeInput::parse(input);
    assert!(
        matches!(result, Err(ExecError::InvalidInput(_))),
        "{input}: {result:?}"
    );
}

#[derive(Clone, Default)]
struct ProcessHost {
    acknowledged: Arc<AtomicUsize>,
    calls: Arc<AtomicUsize>,
}

impl ToolHost for ProcessHost {
    fn bindings(&self) -> Vec<Binding> {
        Vec::new()
    }

    async fn call(&self, name: String, _: String) -> Result<Option<Value>, CallFailure> {
        panic!("unexpected business call {name}")
    }

    async fn process(&self, call: ProcessCall) -> Result<ProcessOutput<'_>, ProcessError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let value = match call {
            ProcessCall::Ps {
                pid: None,
                domain: None,
            } => json!([{"pid": "task:p", "status": "running"}]),
            ProcessCall::Ps {
                pid: Some(pid),
                domain: Some(domain),
            } => {
                assert_eq!((pid.as_str(), domain.as_str()), ("task:p", "host"));
                json!({"pid": pid, "status": "running"})
            }
            ProcessCall::Read {
                pid,
                fd: 2,
                domain: None,
                cursor: 0,
                limit: 16_384,
                encoding: ReadEncoding::Utf8,
            } => {
                assert_eq!(pid, "task:p");
                json!({"pid": pid, "fd": 2, "cursor": 0, "nextCursor": 3, "data": "雪", "eof": false, "truncated": false})
            }
            ProcessCall::Read {
                pid,
                fd: 1,
                domain: Some(domain),
                cursor: 3,
                limit: 9,
                encoding: ReadEncoding::Base64,
            } => {
                assert_eq!((pid.as_str(), domain.as_str()), ("task:p", "host"));
                json!({"pid": pid, "fd": 1, "cursor": 3, "nextCursor": 4, "data": "/w==", "eof": true, "truncated": false})
            }
            ProcessCall::Write {
                pid,
                domain: Some(domain),
                data,
            } => {
                assert_eq!((pid.as_str(), domain.as_str()), ("task:p", "host"));
                assert_eq!(data, [0, 255, b'a']);
                json!({"writtenBytes": 2})
            }
            ProcessCall::Close { pid, domain: None } => {
                assert_eq!(pid, "task:p");
                json!({"closed": true})
            }
            ProcessCall::Kill {
                pid,
                domain: Some(domain),
            } => {
                assert_eq!((pid.as_str(), domain.as_str()), ("task:p", "host"));
                json!({"id": pid, "cancellation": "alreadyRequested"})
            }
            ProcessCall::Wait {
                pid,
                domain: None,
                timeout: Some(timeout),
            } => {
                assert_eq!(pid, "task:p");
                assert_eq!(timeout, Duration::from_millis(10));
                json!({"pid": pid, "domain": "host", "status": "running", "timedOut": true})
            }
            ProcessCall::Wait {
                pid,
                domain: Some(domain),
                timeout: None,
            } => {
                assert_eq!((pid.as_str(), domain.as_str()), ("task:p", "host"));
                let acknowledged = self.acknowledged.clone();
                return Ok(ProcessOutput::new(
                    json!({"pid": pid, "status": "exited", "code": 7, "signal": null}),
                )
                .with_observation(move |_| async move {
                    acknowledged.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                }));
            }
            ProcessCall::Kill { pid, domain: None } if pid == "task:other" => {
                return Err(ProcessError::new(
                    "permission_denied",
                    "unavailable to caller",
                ));
            }
            other => panic!("unexpected process operation {other:?}"),
        };
        Ok(ProcessOutput::new(value))
    }
}

async fn run_script(
    code: &str,
    host: impl ToolHost,
    cancellation: CancellationToken,
) -> ExecOutput {
    ExecTool::new(super::definition())
        .execute(
            json!({"code": code}).to_string(),
            ExecContext { host, cancellation },
        )
        .await
        .unwrap()
}

#[tokio::test]
async fn lua_process_calls_preserve_handles_binary_input_and_return_shapes() {
    let host = ProcessHost::default();
    let result = run_script(
        r#"
        local p = "task:p"
        local domain = {domain="host"}
        return {
            listed = proc.ps()[1].pid,
            one = proc.ps({pid=p,domain="host"}).status,
            text = proc.read(p,2).data,
            raw = proc.read(p,1,{domain="host",cursor=3,limit=9,encoding="base64"}),
            written = proc.write(p,0,string.char(0,255) .. "a",domain).writtenBytes,
            closed = proc.close(p,0).closed,
            kill = proc.kill(p,domain).cancellation,
            timeout = proc.wait(p,{timeoutMs=10}),
            finished = proc.wait(p,domain)
        }
        "#,
        host.clone(),
        CancellationToken::new(),
    )
    .await;
    assert_eq!(result.error, None);
    assert_eq!(
        serde_json::from_str::<Value>(&result.output).unwrap(),
        json!({
            "listed": "task:p", "one": "running", "text": "雪",
            "raw": {"pid": "task:p", "fd": 1, "cursor": 3, "nextCursor": 4, "data": "/w==", "eof": true, "truncated": false},
            "written": 2, "closed": true, "kill": "alreadyRequested",
            "timeout": {"pid": "task:p", "domain": "host", "status": "running", "timedOut": true},
            "finished": {"pid": "task:p", "status": "exited", "code": 7, "signal": null}
        })
    );
    assert_eq!(host.acknowledged.load(Ordering::SeqCst), 1);
    assert_eq!(host.calls.load(Ordering::SeqCst), 9);
}

#[tokio::test]
async fn lua_rejects_invalid_process_arguments_before_host_dispatch() {
    let host = ProcessHost::default();
    let result = run_script(
        r#"
        local rejected = parallel({
            function() return table.pack(pcall(proc.wait,"task:p",{timeoutMs=0})) end,
            function() return table.pack(pcall(proc.read,"task:p",0)) end,
            function() return table.pack(pcall(proc.read,"task:p",1,{limit=65537})) end,
            function() return table.pack(pcall(proc.write,"task:p",0,7)) end,
            function() return table.pack(pcall(proc.close,"task:p",2)) end,
            function() return table.pack(pcall(proc.ps,{unknown=true})) end,
            function() return table.pack(pcall(proc.kill,42)) end,
        })
        local errors = json.array({})
        for i, response in ipairs(rejected) do
            assert(response[1] == false)
            errors[i] = response[2].code
        end
        local ok, denied = pcall(proc.kill,"task:other")
        assert(not ok)
        return {rejected=errors, denied=denied.code, message=tostring(denied)}
        "#,
        host.clone(),
        CancellationToken::new(),
    )
    .await;
    assert_eq!(result.error, None);
    assert_eq!(
        serde_json::from_str::<Value>(&result.output).unwrap(),
        json!({
            "rejected": vec!["invalid_argument"; 7],
            "denied": "permission_denied",
            "message": "unavailable to caller",
        })
    );
    assert_eq!(host.calls.load(Ordering::SeqCst), 1);
}

#[derive(Clone, Default)]
struct WaitingHost {
    entered: CancellationToken,
    released: CancellationToken,
    accepted: Option<tokio::sync::mpsc::UnboundedSender<tokio::sync::OwnedRwLockReadGuard<()>>>,
}

impl ToolHost for WaitingHost {
    fn bindings(&self) -> Vec<Binding> {
        Vec::new()
    }

    async fn call(&self, name: String, _: String) -> Result<Option<Value>, CallFailure> {
        panic!("unexpected business call {name}")
    }

    async fn process(&self, call: ProcessCall) -> Result<ProcessOutput<'_>, ProcessError> {
        assert!(matches!(call, ProcessCall::Wait { .. }), "{call:?}");
        if let Some(accepted) = &self.accepted {
            return Ok(
                ProcessOutput::new(json!({"pid":"task:p"})).with_observation(
                    move |handoffs| async move {
                        let _release = self.released.clone().drop_guard();
                        accepted.send(handoffs.try_read_owned().unwrap()).unwrap();
                        pending().await
                    },
                ),
            );
        }
        let _release = self.released.clone().drop_guard();
        self.entered.cancel();
        pending().await
    }
}

#[tokio::test]
async fn cancelled_runner_keeps_its_installed_wait_frame_until_the_writer_settles() {
    let (accepted, mut tokens) = tokio::sync::mpsc::unbounded_channel();
    let host = WaitingHost {
        accepted: Some(accepted),
        ..Default::default()
    };
    let cancel = CancellationToken::new();
    let worker = tokio::spawn(run_script(
        "print('before'); parallel({function() return proc.wait('task:p') end}); print('after')",
        host.clone(),
        cancel.clone(),
    ));
    tokio::time::timeout(Duration::from_secs(5), async {
        let token = tokens.recv().await.unwrap();
        cancel.cancel();
        while tokio::sync::OwnedRwLockReadGuard::rwlock(&token)
            .try_read()
            .is_ok()
        {
            tokio::task::yield_now().await;
        }
        assert!(!host.released.is_cancelled());
        assert!(!worker.is_finished());
        drop(token);
        let result = worker.await.unwrap();
        assert_eq!(result.error.as_deref(), Some("Lua execution cancelled"));
        assert_eq!(result.output, "before\n");
        assert!(host.released.is_cancelled());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn cancellation_releases_a_process_wait_and_ends_a_sleeping_sibling() {
    let host = WaitingHost::default();
    let cancellation = CancellationToken::new();
    let worker = tokio::spawn(run_script(
        r#"
        print("started")
        parallel({
            function() sleep(60000); proc.kill("task:p") end,
            function() return proc.wait("task:p") end,
        })
        print("after wait")
        "#,
        host.clone(),
        cancellation.clone(),
    ));
    let limit = Duration::from_secs(5);
    tokio::time::timeout(limit, host.entered.cancelled())
        .await
        .unwrap();
    cancellation.cancel();
    let result = tokio::time::timeout(limit, worker).await.unwrap().unwrap();
    assert_eq!(result.output, "started\n");
    assert_eq!(result.error.as_deref(), Some("Lua execution cancelled"));
    assert!(
        host.released.is_cancelled(),
        "worker settled before releasing the wait"
    );
}

#[tokio::test]
async fn sealed_wait_keeps_its_frame_through_a_manual_coroutine_close() {
    #[derive(Clone)]
    struct FrameHost {
        frame: tokio::sync::mpsc::UnboundedSender<Arc<tokio::sync::RwLock<bool>>>,
        dropped: CancellationToken,
        at_close: CancellationToken,
        resume_close: CancellationToken,
    }
    impl ToolHost for FrameHost {
        fn bindings(&self) -> Vec<Binding> {
            vec![]
        }
        async fn call(&self, name: String, _: String) -> Result<Option<Value>, CallFailure> {
            panic!("unexpected tool {name}")
        }
        async fn process(&self, call: ProcessCall) -> Result<ProcessOutput<'_>, ProcessError> {
            match call {
                ProcessCall::Wait { .. } => Ok(ProcessOutput::new(json!(42))
                    .with_frame_observation(self.dropped.clone(), move |_, running| async move {
                        self.frame.send(running).unwrap();
                        pending().await
                    })),
                ProcessCall::Ps { .. } => {
                    self.at_close.cancel();
                    self.resume_close.cancelled().await;
                    Ok(ProcessOutput::new(json!([])))
                }
                _ => panic!("unexpected process operation"),
            }
        }
    }
    let (frame, mut frames) = tokio::sync::mpsc::unbounded_channel();
    let host = FrameHost {
        frame,
        dropped: CancellationToken::new(),
        at_close: CancellationToken::new(),
        resume_close: CancellationToken::new(),
    };
    let script = r#"
        local w = coroutine.create(function() proc.wait('p'); print('continued') end)
        assert(coroutine.resume(w))
        proc.ps()
        assert(coroutine.close(w))
        return coroutine.status(w)
    "#;
    let worker = tokio::spawn(run_script(script, host.clone(), CancellationToken::new()));
    tokio::time::timeout(Duration::from_secs(5), async {
        host.at_close.cancelled().await;
        let running = frames.recv().await.unwrap();
        let sealed = running.read().await;
        assert!(*sealed);
        host.resume_close.cancel();
        // Wait for the VM to actually attempt the poll that would close w.
        while running.try_read().is_ok() {
            tokio::task::yield_now().await;
        }
        assert!(!host.dropped.is_cancelled());
        drop(sealed);
        let result = worker.await.unwrap();
        assert_eq!(result.error, None);
        assert_eq!(result.output, "dead");
        assert!(host.dropped.is_cancelled());
    })
    .await
    .unwrap();
}
