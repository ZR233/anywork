---
name: acp-host-mcp
description: "ACP 发现、读取与刷新当前 Thread MCP 工具的说明"
---

This Thread's registered MCP tools are discovered with `anywork_api` and called inside a Program with `mcp.call(name, json_text)`. Only structured output reaches Lua: a tool that answers with plain text or media returns nil. Read that original result from the parent Program with `anywork_task` op=read, take the call ID from `details.nestedCallIds`, and read the child with `anywork_task` op=get or op=read and an id prefixed with `task:`. Inside Lua use `tools.refresh_mcp({})` after a configuration change or `tools.reconnect_mcp({serverId=...})` after a transport failure. Check the next catalog with `anywork_api`. Neither operation replays a business call.
