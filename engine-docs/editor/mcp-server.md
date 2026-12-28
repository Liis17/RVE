# Connect an agent to the editor

The editor hosts a local Streamable HTTP MCP endpoint. Requests act on the project currently open in that editor.

## Concepts

Open **Edit → Editor Settings… → MCP**. Enable **Enable local MCP server**, set the port (1024–65535, default 47615), and use **Regenerate** if you need a token. Copy it before restarting. The editor persists only its hash. Choose permissions, press **Apply** and check Status. The server is disabled by default. Starting with `--mcp` enables it for this launch only.

## Reference

### Permissions

All authenticated clients share the current permissions. Tools remain listed when disabled.

| Setting | Permission | Scope |
|---|---|---|
| Always available | `read` | Project files, scene, console, screenshots |
| Edit scene | `edit_scene` | Selection, object and component edits, history |
| Write assets | `assets` | Save, replace or open documents and projects, import external files, change or delete assets |
| Control Play | `play` | Launch, stop, pause, resume and console |
| Build | `build` | Run script builds, export even outside the project, bake acoustics and navigation, and read job status |

The four optional permissions start off. Grant only those the agent needs. Check the open project before enabling writes.

### Session lifecycle

1. POST JSON-RPC to `http://127.0.0.1:47615/mcp` with `Authorization: Bearer TOKEN`, `Content-Type: application/json` and `Accept: application/json, text/event-stream`. Use your configured port. If sent, Origin must match the HTTP loopback origin (127.0.0.1 or localhost with that port).
2. Send `initialize` without a session ID. Use protocol `2025-11-25`. Retain the response's `Mcp-Session-Id`. Send it and `MCP-Protocol-Version: 2025-11-25` on subsequent requests, including DELETE.
3. Send `notifications/initialized`, then `tools/list` or `tools/call`. Accept streamed replies. DELETE the endpoint to close the session. GET is unsupported.

## Examples

### Claude Code project configuration

Set `RVE_MCP_TOKEN` to the copied token in the environment of the client. For Claude Code, put this in the game directory as `.mcp.json`. If a configuration already exists, add only the server entry.

```json
{
  "mcpServers": {
    "rve-editor": {
      "type": "http",
      "url": "http://127.0.0.1:47615/mcp",
      "headers": {"Authorization": "Bearer ${RVE_MCP_TOKEN}"}
    }
  }
}
```

### Codex user configuration

Add this table to `~/.codex/config.toml` and start Codex from the environment containing the token. Supply the variable name alone. The client adds the Bearer prefix.

```toml
[mcp_servers.rve-editor]
url = "http://127.0.0.1:47615/mcp"
bearer_token_env_var = "RVE_MCP_TOKEN"
```

### Complete curl session

Use a shell with curl and awk. The first request extracts the session header. Each subsequent POST reuses it, including the notification that finishes initialization. Inspect the returned project before issuing any edits. The last request closes the session.

```sh
set -eu
url=http://127.0.0.1:47615/mcp
request() {
  curl -fsSN -H "Authorization: Bearer ${RVE_MCP_TOKEN:?}" \
    -H 'Content-Type: application/json' -H 'Accept: application/json, text/event-stream' "$@" "$url"
}
sid=$(request -D - -o /dev/null --data '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","clientInfo":{"name":"review","version":"1"},"capabilities":{}}}' |
  awk 'tolower($1) == "mcp-session-id:" {sub(/\r$/, "", $2); print $2}')
test -n "$sid"
session() {
  request -H "Mcp-Session-Id: $sid" -H 'MCP-Protocol-Version: 2025-11-25' "$@"
}
session --data '{"jsonrpc":"2.0","method":"notifications/initialized"}'
session --data '{"jsonrpc":"2.0","id":2,"method":"tools/list"}'
session --data '{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"editor_status","arguments":{}}}'
session -X DELETE
```

### PowerShell alternatives

**Claude Code.** Use **Copy connection command** and run it in the game directory. In PowerShell the equivalent with the token already stored in your private session variable `RVE_MCP_TOKEN` is

```powershell
claude mcp add --transport http rve-editor http://127.0.0.1:47615/mcp --header "Authorization: Bearer $env:RVE_MCP_TOKEN"
```

Ask the agent to call `editor_status` and confirm the project path before continuing.

**Test the handshake directly.** With the same environment variable, run in PowerShell. Use the returned session with the [tool examples](mcp-tools.md#examples).

```powershell
$url = 'http://127.0.0.1:47615/mcp'
$headers = @{ Authorization = "Bearer $env:RVE_MCP_TOKEN"; Accept = 'application/json, text/event-stream' }
$init = '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"scene-review","version":"1"}}}'
$response = Invoke-WebRequest -Method Post -Uri $url -Headers $headers -ContentType application/json -Body $init
$headers['Mcp-Session-Id'] = [string]($response.Headers['Mcp-Session-Id'] | Select-Object -First 1)
$headers['MCP-Protocol-Version'] = '2025-11-25'
Invoke-WebRequest -Method Post -Uri $url -Headers $headers -ContentType application/json -Body '{"jsonrpc":"2.0","method":"notifications/initialized"}'
Invoke-WebRequest -Method Post -Uri $url -Headers $headers -ContentType application/json -Body '{"jsonrpc":"2.0","id":2,"method":"tools/list"}'
```

## Pitfalls

Requests are limited to 4 MiB. Tool calls time out after 120 seconds. At 64 sessions a new session evicts the least recently used one. Reinitialize on an unknown session (404). Check headers on 400, credentials on 401 and Origin on 403. Regenerating the token requires updating clients. Keep the generated connection command out of shared logs.

## See also

[All 55 tools](mcp-tools.md)
