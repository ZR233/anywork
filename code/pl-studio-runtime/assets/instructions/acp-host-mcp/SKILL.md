---
name: acp-host-mcp
description: "ACP 发现、读取与刷新当前 Thread MCP 工具的说明"
---

This Thread's registered MCP tools are discovered with `anywork_api` (for example `{"group":"mcp:<id>"}` or `{"ids":[...],"full":true}`) and called inside `anywork_run_code` with `mcp.call(name, json_text)` (omit `json_text` for `"{}"`).

`mcp.call` returns structured JSON text when the upstream tool provides `structuredContent` (use `json.decode` to inspect fields), otherwise directly returns the joined text blocks, or `nil` only for media-only/empty results (media resources are retained automatically). For JSON payloads with quotes, paths, multiline text, or nested objects, pass them via `--! args=raw` and `--! arg payload` (or `json.encode(...)`):

```lua
--! args=raw
return mcp.call("mcp__server__tool", args.payload)
--! arg payload
{"key": "value"}
```

Inside Lua use `tools.refresh_mcp({})` after a configuration change or `tools.reconnect_mcp({serverId=...})` after a transport failure. Check the next catalog with `anywork_api`. Neither operation replays a business call.
