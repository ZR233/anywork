use super::{
    Binding, CallFailure, ExecContext, ExecError, ExecOutput, ExecTool, ProcessCall, ProcessError,
    ProcessOutput, ReadEncoding, ResultProjection, ToolHost, ValidatedRunCodeInput,
};
use mlua::{Lua, LuaSerdeExt};
use pl_agent_tool::{InputFormat, Tool};
use serde_json::{Value, json};
use std::{
    future::pending,
    sync::{
        Arc, Mutex,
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

    let source = "return 1\n--! wake_ms=-1\n";
    let defaults = ValidatedRunCodeInput::parse_source(source).unwrap();
    assert_eq!(defaults.code, source);
    assert_eq!(defaults.wake_interval(), Some(Duration::from_secs(300)));
    assert_eq!(defaults.timeout(), None);
    assert_eq!(defaults.max_output_bytes, 32_768);

    // Compilation belongs to the worker, not source admission.
    assert!(ValidatedRunCodeInput::parse_source("local =").is_ok());
}

#[tokio::test]
async fn named_arguments_preserve_text_bytes_and_keep_lua_code_separate() {
    let source = concat!(
        "--! wake_ms=-1\r\n--! args=raw\r\n",
        "return {args.text, args.text, args.empty, args.tail}\r\n",
        "--! arg text\r\n",
        "  雪 \"'\\]] [=[ ]=] ` {\"n\":null}\r\n",
        "\\--! arg literal\n",
        "\\\\--! arg backed\r\n",
        " --! arg indented\n",
        "--! timeout_ms=0\r\n\n",
        "--! arg empty\r\n",
        "--! arg tail\n",
        " tail \r\n\n",
    );
    let result = super::execute_admitted(
        ValidatedRunCodeInput::parse_source(source).expect("valid named arguments"),
        ProcessHost::default(),
        CancellationToken::new(),
    )
    .await
    .expect("Lua worker");
    let text = "  雪 \"'\\]] [=[ ]=] ` {\"n\":null}\r\n--! arg literal\n\\--! arg backed\r\n --! arg indented\n--! timeout_ms=0\r\n";
    assert_eq!(result.error, None);
    assert_eq!(
        serde_json::from_str::<Value>(&result.output).expect("JSON array"),
        json!([text, text, "", " tail \r\n\n"])
    );
}

#[test]
fn named_argument_errors_identify_line_and_zero_dispatch() {
    for (source, line, reason) in [
        ("--! args=other\nreturn 1", 1, "args=raw"),
        ("--! args=raw\n--! args=raw\nreturn 1", 2, "duplicate"),
        ("--! args=raw\nreturn 1", 1, "at least one"),
        ("--! args=raw\n \n--! arg x", 3, "nonblank"),
        ("--! args=raw\nreturn 1\n--! arg ", 3, "invalid"),
        ("--! args=raw\nreturn 1\n--! arg 雪", 3, "invalid"),
        ("--! args=raw\nreturn 1\n--! arg 1a", 3, "invalid"),
        ("--! args=raw\nreturn 1\n--! arg return", 3, "reserved"),
        ("--! args=raw\nreturn 1\n--! arg a \r\n", 3, "invalid"),
        ("--! args=raw\nreturn 1\n--! arg a\r\r\n", 3, "invalid"),
        (
            "--! args=raw\nreturn 1\n--! arg a\n--! arg a",
            4,
            "duplicate",
        ),
    ] {
        let error = ValidatedRunCodeInput::parse_source(source)
            .expect_err("invalid named arguments")
            .to_string();
        for expected in [
            format!("line {line}").as_str(),
            reason,
            "--! arg cmd",
            "0 child operations started",
        ] {
            assert!(error.contains(expected), "{source:?}: {error}");
        }
    }
}

#[derive(Clone, Default)]
struct CommandMock(Arc<Mutex<Vec<String>>>);

impl ToolHost for CommandMock {
    fn bindings(&self) -> Vec<Binding> {
        vec![Binding {
            name: "exec".into(),
            parallel: false,
            kind: super::BindingKind::JsonValue,
        }]
    }

    async fn call(&self, name: String, arguments: String) -> Result<Option<Value>, CallFailure> {
        assert_eq!(name, "exec");
        let input: Value = serde_json::from_str(&arguments).expect("tool arguments");
        let mut commands = self.0.lock().expect("command recording");
        commands.push(input["command"].as_str().expect("command text").into());
        Ok(Some(json!(commands.len().to_string())))
    }

    async fn process(&self, call: ProcessCall) -> Result<ProcessOutput<'_>, ProcessError> {
        let ProcessCall::Wait { pid, .. } = call else {
            panic!("unexpected process operation: {call:?}");
        };
        assert_eq!(
            pid,
            self.0.lock().expect("command recording").len().to_string()
        );
        Ok(ProcessOutput::new(
            json!({"status":"exited", "code":0, "signal":null}),
        ))
    }
}

async fn run_raw(source: &str, host: impl ToolHost) -> ExecOutput {
    super::execute_admitted(
        ValidatedRunCodeInput::parse_source(source).expect("valid raw source envelope"),
        host,
        CancellationToken::new(),
    )
    .await
    .expect("Lua worker")
}

#[tokio::test]
async fn tool_description_examples_execute_verbatim() {
    let description = super::run_code_definition();
    let blocks: Vec<_> = description
        .description()
        .split("\n```lua\n")
        .skip(1)
        .map(|tail| tail.split_once("\n```").expect("closed Lua example").0)
        .collect();
    let expected: [&[&str]; 4] = [
        &["ls -la"],
        &[r"grep -nE 'fn\s+update\(' src/main.rs"],
        &["python3 - <<'PY'\nt = [('suite', 1, 0)]\nprint([z for z in t if z[2]])\nPY"],
        &["cargo build --release", "cargo test --workspace"],
    ];
    assert_eq!(blocks.len(), expected.len());
    for (index, (source, expected)) in blocks.into_iter().zip(expected).enumerate() {
        let host = CommandMock::default();
        let result = run_raw(source, host.clone()).await;
        assert_eq!(result.error, None, "example {}", index + 1);
        assert_eq!(*host.0.lock().expect("recorded commands"), expected);
        assert_eq!(
            result.forwarded_nested_count, 0,
            "proc.wait has no independent nested receipt"
        );
        if index == 3 {
            assert_eq!(result.output, "build and tests completed");
        } else {
            assert_eq!(
                serde_json::from_str::<Value>(&result.output).expect("process result"),
                json!({"status":"exited","code":0})
            );
        }
    }
}

#[tokio::test]
async fn ordinary_lua_does_not_reserve_argument_markers() {
    let result = run_raw(
        "-- ordinary comment\n--! arg ignored\nlocal data = [=[\n--! arg malformed name \n\\--! arg kept\n]=]\nassert(args==nil); return data",
        CommandMock::default(),
    )
    .await;
    assert_eq!(result.error, None);
    assert_eq!(result.output, "--! arg malformed name \n\\--! arg kept\n");
}

#[test]
fn leading_arg_marker_without_raw_mode_is_rejected_by_directive_parser() {
    let err = ValidatedRunCodeInput::parse_source(
        "--! arg ignored\n--! timeout_ms=0\nreturn proc.wait(tools.exec{command='echo hi'})",
    )
    .expect_err("leading --! arg without --! args=raw must fail directive admission")
    .to_string();
    assert!(err.contains("line 1"), "{err}");
    assert!(err.contains("expected --! key=value"), "{err}");
    assert!(err.contains("0 child operations started"), "{err}");
}

#[tokio::test]
async fn malformed_literal_compiles_before_any_dispatch_and_raw_retry_is_explicit() {
    for (legacy, command, guidance) in [
        (
            r#"tools.exec{command="side effect"}; return tools.exec{command="grep update\("}"#,
            r"grep update\(",
            "args.cmd",
        ),
        (
            "tools.exec{command='side effect'}; return tools.exec({command=[[python3 - <<'PY'\nprint([x[0]])\nPY\n]]})",
            "python3 - <<'PY'\nprint([x[0]])\nPY",
            "check [[...]] / [=[...]=] delimiters",
        ),
    ] {
        let host = CommandMock::default();
        let error = run_raw(legacy, host.clone())
            .await
            .error
            .expect("bad Lua literal");
        for expected in [guidance, "--! args=raw", "0 child operations started"] {
            assert!(error.contains(expected), "{error}");
        }
        assert!(!error.contains("JSON args object"), "{error}");
        assert!(host.0.lock().expect("recorded commands").is_empty());

        let corrected = format!(
            "--! args=raw\nreturn proc.wait(tools.exec{{command=args.cmd}})\n--! arg cmd\n{command}"
        );
        assert_eq!(run_raw(&corrected, host.clone()).await.error, None);
        assert_eq!(*host.0.lock().expect("recorded commands"), [command]);
    }
}

#[tokio::test]
async fn diagnostics_keep_raw_arguments_out_and_distinguish_execution_phases() {
    let host = CommandMock::default();
    let payload = "PRIVATE_RAW_ARGUMENT ".repeat(3000);
    let malformed = format!("--! args=raw\n--! wake_ms=-1\nlocal =\n--! arg cmd\n{payload}");
    let error = run_raw(&malformed, host.clone())
        .await
        .error
        .expect("compile error");
    assert!(
        error.contains("compilation error at line 3; 0 child operations started"),
        "{error}"
    );
    assert!(
        error.contains("3 |") && !error.contains("PRIVATE_RAW_ARGUMENT"),
        "{error}"
    );
    assert!(host.0.lock().expect("recorded commands").is_empty());

    let runtime = format!(
        "--! args=raw\nlocal r = proc.wait(tools.exec{{command=args.cmd}})\nreturn 'SIGNAL=' .. r.signal\n--! arg cmd\n{payload}"
    );
    let error = run_raw(&runtime, host.clone())
        .await
        .error
        .expect("run error");
    for expected in [
        "runtime error at line 3; earlier child operations may have completed",
        "Guard optional fields",
        "check status",
        "3 |",
    ] {
        assert!(error.contains(expected), "{error}");
    }
    assert!(
        !error.contains("0 child operations") && !error.contains("PRIVATE_RAW_ARGUMENT"),
        "{error}"
    );
    assert_eq!(*host.0.lock().expect("recorded commands"), [payload]);
}

#[tokio::test]
async fn raw_mode_runtime_and_callback_errors_do_not_echo_raw_arguments() {
    let secret = "SHORT_RAW_SECRET_98765";
    let raised = format!("--! args=raw\nerror(args.secret)\n--! arg secret\n{secret}");
    let error = run_raw(&raised, CommandMock::default())
        .await
        .error
        .expect("script error");
    assert!(
        error.contains("runtime error at line 2; earlier child operations may have completed"),
        "{error}"
    );
    assert!(error.contains("2 | \"error(args.secret)\""), "{error}");
    assert!(error.contains("dynamic error text omitted"), "{error}");
    assert!(!error.contains(secret), "{error}");

    struct EchoFailMock;
    impl ToolHost for EchoFailMock {
        fn bindings(&self) -> Vec<Binding> {
            vec![Binding {
                name: "echo_fail".into(),
                parallel: false,
                kind: super::BindingKind::JsonValue,
            }]
        }
        async fn call(
            &self,
            _name: String,
            arguments: String,
        ) -> Result<Option<Value>, CallFailure> {
            Err(CallFailure::from(format!(
                "downstream rejected input: {arguments}"
            )))
        }
    }

    let callback_script = format!(
        "--! args=raw\nlocal r = tools.echo_fail{{token=args.secret}}\nreturn r\n--! arg secret\n{secret}"
    );
    let error = run_raw(&callback_script, EchoFailMock)
        .await
        .error
        .expect("callback error");
    assert!(
        error.contains("runtime error at line 2; earlier child operations may have completed"),
        "{error}"
    );
    assert!(
        error.contains("2 | \"local r = tools.echo_fail{token=args.secret}\""),
        "{error}"
    );
    assert!(error.contains("dynamic error text omitted"), "{error}");
    assert!(!error.contains(secret), "{error}");

    // Multiline raw value masquerading as a Lua VM prefix must never be echoed.
    let multiline_marker = "RAW_MARKER_MULTILINE_737";
    let multiline_raised = format!(
        "--! args=raw\nerror(args.msg)\n--! arg msg\nattempt to {multiline_marker}\nsecond line"
    );
    let error = run_raw(&multiline_raised, CommandMock::default())
        .await
        .error
        .expect("multiline script error");
    assert!(
        error.contains("runtime error at line 2; earlier child operations may have completed"),
        "{error}"
    );
    assert!(error.contains("dynamic error text omitted"), "{error}");
    assert!(!error.contains(multiline_marker), "{error}");

    // Forged `stack traceback:` frames inside a raw argument must not spoof line numbers or leak data.
    let fake_trace_marker = "FORGED_TRACE_SECRET_737";
    let forged_trace = format!(
        "--! args=raw\nlocal x = 1\nerror(args.msg)\n--! arg msg\nboom\nstack traceback:\n\t[string \"run_code\"]:99: {fake_trace_marker}"
    );
    let error = run_raw(&forged_trace, CommandMock::default())
        .await
        .error
        .expect("forged trace error");
    assert!(
        error.contains("runtime error at line 3; earlier child operations may have completed"),
        "{error}"
    );
    assert!(!error.contains("line 99"), "{error}");
    assert!(!error.contains(fake_trace_marker), "{error}");

    // `error(args.msg, 0)` suppresses Lua's header location; raw mode must trust only the
    // trailing traceback frame and must not accept spoofed line numbers or VM fault classes.
    let level_zero_spoof = "--! args=raw\nerror(args.msg, 0)\n--! arg msg\n[string \"run_code\"]:99: attempt to index a nil value";
    let error = run_raw(level_zero_spoof, CommandMock::default())
        .await
        .error
        .expect("level-0 spoof error");
    assert!(
        error.contains("runtime error at line 2; earlier child operations may have completed"),
        "{error}"
    );
    assert!(error.contains("2 | \"error(args.msg, 0)\""), "{error}");
    assert!(error.contains("dynamic error text omitted"), "{error}");
    assert!(!error.contains("line 99"), "{error}");
    assert!(!error.contains(":99:"), "{error}");
    assert!(!error.contains("attempt to index a nil value"), "{error}");
    assert!(
        !error.contains("Guard optional fields against nil"),
        "{error}"
    );

    // Genuine Lua VM nil error in raw mode still reports the static category and nil-guard hint.
    let nil_index =
        "--! args=raw\nlocal empty = nil\nreturn empty.field\n--! arg keep\nRAW_STAY_HIDDEN";
    let error = run_raw(nil_index, CommandMock::default())
        .await
        .error
        .expect("nil index error");
    assert!(error.contains("attempt to index a nil value"), "{error}");
    assert!(
        error.contains("Guard optional fields against nil"),
        "{error}"
    );
    assert!(!error.contains("RAW_STAY_HIDDEN"), "{error}");

    let printed = format!("--! args=raw\nprint(args.public)\n--! arg public\n{secret}");
    let result = run_raw(&printed, CommandMock::default()).await;
    assert_eq!(result.error, None);
    assert_eq!(result.output, format!("{secret}\n"));
}

struct ResultMock {
    name: &'static str,
    kind: super::BindingKind,
    projection: ResultProjection,
    receipt: Arc<Value>,
    fails: bool,
}

impl ToolHost for ResultMock {
    fn bindings(&self) -> Vec<Binding> {
        vec![Binding {
            name: self.name.into(),
            parallel: false,
            kind: self.kind,
        }]
    }

    fn result_projection(&self, _: &str) -> ResultProjection {
        self.projection
    }

    async fn call(&self, name: String, _: String) -> Result<Option<Value>, CallFailure> {
        assert_eq!(name, self.name);
        let output = Some(self.receipt.as_ref().clone());
        if self.fails {
            Err(CallFailure {
                message: "invocation failed".into(),
                code: Some("failed"),
                output,
            })
        } else {
            Ok(output)
        }
    }
}

#[tokio::test]
async fn native_projection_omits_only_contract_fields_and_forwards_the_exact_view() {
    use ResultProjection::*;
    for (name, projection, original, expected) in [
        (
            "list_agents",
            ListAgents,
            json!([
                {"id":"new","parentId":null,"frozenModel":null,"delegationMode":null,
                 "delegationPreference":null,"lastTurn":null,"custom":null},
                {"id":"ran","parentId":"parent","frozenModel":{"effort":null,"accountId":"acct"},
                 "lastTurn":{"elapsedMs":null,"inputId":null,"state":{"kind":"completed","result":null}}},
                {"id":"acp","backend":"acp","parentId":null,"deliveryError":null,"activeRun":null,"lastCompleted":null},
                null
            ]),
            json!([
                {"id":"new","custom":null},
                {"id":"ran","parentId":"parent","frozenModel":{"accountId":"acct"},
                 "lastTurn":{"state":{"kind":"completed","result":null}}},
                {"id":"acp","backend":"acp"},
                null
            ]),
        ),
        (
            "wait_agent",
            WaitAgent,
            json!({"cursor":null,"current":{"backend":"acp","parentId":null,"deliveryError":null,
                "activeRun":null,"lastCompleted":{"result":{"parentId":null,"elapsedMs":null,"items":[null]}}},
                "reports":[null,{"result":{"cursor":null,"lastTurn":null}}]}),
            json!({"current":{"backend":"acp","lastCompleted":{"result":{"parentId":null,"elapsedMs":null,"items":[null]}}},
                "reports":[null,{"result":{"cursor":null,"lastTurn":null}}]}),
        ),
        (
            "spawn_agent",
            SpawnAgent,
            json!({"model":{"effort":null,"id":"id"}}),
            json!({"model":{"id":"id"}}),
        ),
        (
            "close_agent",
            CloseAgent,
            json!({"error":null, "agents":[null]}),
            json!({"agents":[null]}),
        ),
        (
            "skill_view",
            SkillView,
            json!({"skill":{"category":null,"name":"demo"}}),
            json!({"skill":{"name":"demo"}}),
        ),
        (
            "lsp_status",
            LspStatus,
            json!({"servers":[{"configurationPath":null,"message":null,"activityTitle":null,
                "activityMessage":null,"activityPercentage":null,"lastError":null,"id":"s"},null]}),
            json!({"servers":[{"id":"s"},null]}),
        ),
        (
            "lsp_query",
            LspQuery,
            json!({"serverId":null,"resultCount":null,"fileCount":null,"result":"ok"}),
            json!({"result":"ok"}),
        ),
        (
            "show_files",
            ShowFiles,
            json!({"caption":null,"files":[null]}),
            json!({"files":[null]}),
        ),
        (
            "web_search",
            WebSearch,
            json!({"output":"text","results":null}),
            json!({"output":"text"}),
        ),
        (
            "web_search",
            WebSearch,
            json!({"results":[null,{"results":null}]}),
            json!({"results":[null,{"results":null}]}),
        ),
        (
            "skill_manage",
            Preserve,
            json!({"absorbedInto":null}),
            json!({"absorbedInto":null}),
        ),
        (
            "list_agents",
            Preserve,
            json!([{"lastTurn":null}]),
            json!([{"lastTurn":null}]),
        ),
    ] {
        let receipt = Arc::new(original.clone());
        let bindings = ResultMock {
            name,
            kind: super::BindingKind::JsonValue,
            projection,
            receipt: receipt.clone(),
            fails: false,
        };
        let source = if projection == ListAgents {
            format!(
                "local rows = tools.{name}{{}}; assert(not rows[1].lastTurn and rows[2].lastTurn.state.kind=='completed'); return rows"
            )
        } else {
            format!("return tools.{name}{{}}")
        };
        let result = run_raw(&source, bindings).await;
        assert_eq!(result.error, None, "{name}");
        assert_eq!(
            serde_json::from_str::<Value>(&result.output).expect(name),
            expected,
            "{name}"
        );
        assert_eq!(result.forwarded_nested_count, 1, "{name}");
        assert_eq!(receipt.as_ref(), &original, "{name}: original host receipt");
    }
}

#[tokio::test]
async fn altered_native_returns_are_not_forwarded_and_error_data_is_projected() {
    for (source, fails, expected) in [
        (
            "local r=tools.lsp_query{}; assert(r.resultCount==nil); r.resultCount=json.null; return r",
            false,
            json!({"resultCount":null,"result":"ok"}),
        ),
        (
            "local ok, err=pcall(tools.lsp_query, {}); assert(not ok and err.output.resultCount==nil); return err.output",
            true,
            json!({"result":"ok"}),
        ),
    ] {
        let result = run_raw(
            source,
            ResultMock {
                name: "lsp_query",
                kind: super::BindingKind::JsonValue,
                projection: ResultProjection::LspQuery,
                receipt: Arc::new(json!({"resultCount":null,"result":"ok"})),
                fails,
            },
        )
        .await;
        assert_eq!(result.error, None);
        assert_eq!(result.forwarded_nested_count, 0);
        assert_eq!(
            serde_json::from_str::<Value>(&result.output).expect("Lua data"),
            expected
        );
    }
}

#[tokio::test]
async fn mcp_and_worker_json_keep_null_sentinels() {
    let receipt = Arc::new(json!({"results":null,"array":[null],"nested":{"results":null}}));
    let host = ResultMock {
        name: "remote_search",
        kind: super::BindingKind::McpJson,
        // Even a host that accidentally assigns a projection cannot alter MCP JSON.
        projection: ResultProjection::WebSearch,
        receipt: receipt.clone(),
        fails: false,
    };
    let source = r#"
        local raw=mcp.call("remote_search", "{}")
        local v=json.decode(raw)
        assert(v.results==json.null and v.array[1]==json.null and #v.array==1)
        assert(args.v.results==json.null and args.v.array[1]==json.null)
        assert(json.decode(raw_args.v).results==json.null and json.decode(args_json).v.results==json.null)
        return {v, args.v, json.array({json.null})}
    "#;
    let result = ExecTool::new(super::definition())
        .execute(
            json!({"code":source,"args":{"v":receipt.as_ref()}}).to_string(),
            ExecContext {
                host,
                cancellation: CancellationToken::new(),
            },
        )
        .await
        .expect("JSON worker");
    assert_eq!(result.error, None);
    assert_eq!(
        serde_json::from_str::<Value>(&result.output).expect("Lua result"),
        json!([receipt.as_ref(), receipt.as_ref(), [null]])
    );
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
    assert!(
        matches!(defaults.source, super::InputSource::StructuredWorker { value, .. } if value.is_empty())
    );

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
            } => json!([{"pid": "task:p", "status": "running", "code": null, "signal": null}]),
            ProcessCall::Ps {
                pid: Some(pid),
                domain: Some(domain),
            } => {
                assert_eq!((pid.as_str(), domain.as_str()), ("task:p", "host"));
                json!({"pid": pid, "status": "running", "code": null, "signal": null})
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
        local listed = proc.ps()[1]
        local one = proc.ps({pid=p,domain="host"})
        assert(listed.code == nil and listed.signal == nil and one.code == nil and one.signal == nil)
        return {
            listed = listed.pid,
            one = one.status,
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
            "finished": {"pid": "task:p", "status": "exited", "code": 7}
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
