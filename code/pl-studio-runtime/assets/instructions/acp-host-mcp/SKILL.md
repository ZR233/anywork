---
name: acp-host-mcp
description: "ACP 发现、读取与刷新当前 Thread MCP 工具的说明"
---

This Thread's registered MCP tools are discovered with `anywork_discover_tools` and called inside a Program with `mcp.call(name, json_text)`. Only structured output reaches Lua: a tool that answers with plain text or media returns nil. Read that original result from the parent Program with `anywork_task` op=read, take the call ID from `details.nestedCallIds`, and read the child with `anywork_task` op=get or op=read and an id prefixed with `task:`. Use `anywork_refresh_mcp` after a configuration change and `anywork_reconnect_mcp` after a transport failure; neither replays a business call.
