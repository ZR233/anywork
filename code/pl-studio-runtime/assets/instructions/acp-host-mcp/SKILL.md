---
name: acp-host-mcp
description: "ACP 发现、读取与刷新当前 Thread MCP 工具的说明"
---

Discover registered MCP tools with `anywork_api` using `{"group":"mcp:<id>"}` or `{"ids":[...],"full":true}`. Follow the `anywork_run_code` declaration for `mcp.call(name, json_text)`, raw arguments and return values.

After configuration changes use `tools.refresh_mcp({})`. After transport failure use `tools.reconnect_mcp({serverId=...})`. Check the new catalog with `anywork_api`. Neither operation replays a business call.
