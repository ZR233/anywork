//! A renamed downstream dependency executes the independent author without Anywork.
struct Host;
impl lua::ToolHost for Host {
    fn bindings(&self) -> Vec<lua::Binding> {
        vec![
            lua::Binding {
                name: "echo".into(),
                parallel: true,
                kind: lua::BindingKind::JsonValue,
            },
            lua::Binding {
                name: "mcp__ext__echo".into(),
                parallel: true,
                kind: lua::BindingKind::McpJson,
            },
        ]
    }
    async fn call(
        &self,
        _name: String,
        arguments: String,
    ) -> Result<Option<lua::HostValue>, lua::CallFailure> {
        let value: serde_json::Value = serde_json::from_str(&arguments)
            .map_err(|err| lua::CallFailure::from(err.to_string()))?;
        Ok(Some(lua::HostValue::Json(value)))
    }
}

#[tokio::test]
async fn independently_consumes_the_lua_author_through_the_shared_handle() {
    let tool = lua::ExecTool::<Host>::new(lua::definition());
    let handle = pl_agent_tool::ToolHandle::new(tool);
    let result = handle.execute(
        serde_json::json!({"code":"local value=tools.echo({selected=17,hidden='private'}); return value.selected"}).to_string(),
        lua::ExecContext { host: Host, cancellation: Default::default() },
    ).await.unwrap();
    assert_eq!(result.output, "17");
    assert_eq!(result.error, None);

    let mcp_result = handle
        .execute(
            serde_json::json!({
                "code": "local raw=mcp.call('mcp__ext__echo', args_json); assert(type(raw)=='string'); return json.decode(raw).items",
                "args": {"items": [], "cursor": null}
            })
            .to_string(),
            lua::ExecContext {
                host: Host,
                cancellation: Default::default(),
            },
        )
        .await
        .unwrap();
    assert_eq!(mcp_result.output, "[]");
    assert_eq!(mcp_result.error, None);
}
