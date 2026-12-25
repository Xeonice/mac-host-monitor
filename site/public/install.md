# Mac Host Monitor — AI Agent Installation & Onboarding Guide

> Official URL: https://hostmonitor.douglasdong.com
> Repository: https://github.com/Xeonice/mac-host-monitor (GNU GPLv3)

Follow these steps strictly in order when installing Mac Host Monitor on a macOS host or adding new monitored services.

## Step 1: Run the One-Command Installer

### Central Hub Mac (Default)

```bash
curl -fsSL https://hostmonitor.douglasdong.com/install.sh | bash
```

Optional flags / env vars:
- `--with-beszel` or `MHM_WITH_BESZEL=1` — also install optional Beszel (`beszel`, `beszel-agent`) for legacy Linux/NAS compatibility.
- `MHM_HOST_NAME="my-mac"` — override the default hostname shown in the dashboard.
- `MHM_INSTALL_DIR="$HOME/mac-host-monitor"` — override clone directory.

The Hub installer verifies macOS + Homebrew, downloads the prebuilt native Rust binary (`darwin-arm64` / `darwin-x86_64`, zero Node.js runtime required; verifies mandatory `SHA256SUMS.txt` checksum and falls back to source build if missing/mismatched), installs `vector`, `victoria-logs` (and `macmon` on Apple Silicon), preserves any existing files under `~/.config/macmini-monitor/`, deploys the runtime + global `mhm` CLI, and starts the Hub Web UI (`:8095`) + Node Gateway (`0.0.0.0:8096`).

All host/port/CORS overrides (`LOCAL_HOST_NAME`, `WEB_HOST`, `WEB_PORT`, `NODE_GATEWAY_HOST`, `NODE_GATEWAY_PORT`, `NODE_GATEWAY_ENABLED`, `VICTORIALOGS_HTTP`, `VICTORIALOGS_URL`, `VICTORIALOGS_RETENTION`, `VICTORIALOGS_MAX_DISK`, `BESZEL_HTTP`, `CORS_ORIGINS`) are stored in `~/.config/macmini-monitor/monitor.env`; after editing it, run `./scripts/manage.sh restart` to regenerate plists and sync Vector sink URLs without needing Rust or pnpm.

### Paired Sub-Node Mac (Lightweight Outbound Agent)

Generate a one-time pairing code (`MHM-XXXX-YYYY`) from the Hub UI (`+ 接入` -> `配对新 Mac`), then run:

```bash
curl -fsSL https://hostmonitor.douglasdong.com/install.sh | bash -s -- --node --hub http://<HUB_IP>:8096 --token <MHM-XXXX-YYYY>
```

Or on a Mac where `mhm` is already installed:

```bash
mhm join --hub http://<HUB_IP>:8096 --token <MHM-XXXX-YYYY>
```

Sub-nodes install only the native `mhm` binary, `vector`, and `macmon` (zero Node.js runtime, zero listening ports), pushing hardware telemetry + Vector logs outbound and handling live service discovery/probes via persistent SSE reverse-RPC.

## Step 2: Verify Installation Health

```bash
mhm doctor --json
```

Verify that `ok` is `true` (on Hub: `endpoints.web.ok`, `endpoints.nodeGateway.ok`, and `endpoints.victorialogs.ok` are `true`; on Sub-Node: `role: "node"`, `hubReachable: true`).
Local Hub dashboard URL: `http://127.0.0.1:8095` (Node Gateway: `0.0.0.0:8096`).

## Step 3: Discover Local Services & Ask the User

```bash
mhm discover --unmonitored-only --json
```

Present a concise, grouped list (listening ports, Docker/K8s containers, LaunchAgents) to the user and ask which services are critical and should be monitored. Do NOT silently add every listening port without confirmation.

## Step 4: Add User-Approved Monitoring Tasks (Verify Before Save)

Always pass `--test --json` so `mhm` probes the endpoint live before writing `~/.config/macmini-monitor/services.d/ui-<id>.yaml` (hot-reloaded within 30 seconds):

```bash
# HTTP + JSON assertion
mhm service add \
  --id my-api \
  --name "My API" \
  --http "http://127.0.0.1:8080/health" \
  --assert "status=ok" \
  --log-service my-api \
  --test --json

# TCP port / Docker / Kubernetes Pod / LaunchAgent / Process
mhm service add --name "Redis" --tcp 127.0.0.1:6379 --test --json
mhm service add --name "Postgres" --docker postgres --test --json
mhm service add --name "Order Pod" --group k8s --k8s-pod default/order-api --test --json
mhm service add --name "Worker" --launchd com.example.worker --test --json
mhm service add --name "Ollama" --process ollama --test --json
```

If `--test` fails (exit code 2), report the failing layer to the user and correct the target/assertion before retrying.

## Step 5: Connect Application Logs (Optional)

- Convention: logs placed in `~/logs/<service-name>/*.log` are auto-tagged by Vector with `service="<service-name>"`.
- Custom path (validated with `vector validate`, auto-rolled back on error):

```bash
mhm log-source add --service my-api --path "/path/to/my-api/*.log" --json
```

- Query logs during troubleshooting:

```bash
mhm logs --service my-api --level error --since 1h --limit 30 --json
```

## Step 6: Day-2 Operations (Hardware, Workloads, Alerts & Triage)

```bash
# One-shot incident triage (hardware + top workloads + service incidents + ERROR logs + recent alerts)
mhm triage --since 1h --json

# Hardware telemetry & trends / top containers & processes / multi-range service SLA
mhm metrics --range 24h --json
mhm top --sort cpu --limit 10 --json
mhm status --range 24h --incidents-only --json

# Inspect & tune alerts (`enabled`, `threshold`, `duration_mins`; `temp_high` defaults to 85°C = max(CPU avg, GPU avg); failed deliveries retry automatically)
mhm alerts list --json
mhm alerts rule-set cpu_high --threshold 85 --json
mhm alerts test --direct --json

# Check & upgrade to official GitHub Releases (mandatory SHA256SUMS.txt check + atomic swap + auto-recovery)
mhm version --json
mhm update --check [--host <name>] --json
mhm update --json
```

> **Note for AI Agents**: Unknown `--host` values fail explicitly instead of falling back to the local host. Unavailable metrics, container CPU/memory/net, `cores`, `uptime24h`/`uptimePct` (when no checks exist in range), and failed `recentErrorLogs.count` are returned as JSON `null` — treat `null` as unknown/unavailable, NEVER as `0` or `100%`. `mhm status` and `mhm top` return `offlineHosts` (`[{name, lastSeenAt}]`) when involved paired sub-nodes are offline (data shown is pre-offline); `mhm status` exits `1` on down services, `offlineHosts`, or `configIssues`. `mhm triage` reports nominal only when both issues and unavailable data sources are empty. Service YAML/config errors surface in `configIssues` (`mhm doctor`, `mhm status`, Web UI).

## Install the Reusable Agent Skill

For ongoing management across sessions (Claude Code, Codex, Cursor, Antigravity, Hermes):

```bash
npx skills add Xeonice/mac-host-monitor
```

## Embedded MCP Server (Local `stdio` + Optional Remote Streamable HTTP)

Exposes **20 tools** (with `readOnlyHint`/`destructiveHint` annotations; read-only fleet inspection across Hub & paired Mac sub-nodes, local Hub write boundaries), **3 Prompts**, and **4 Resources** (`monitor://nodes/list`, `monitor://host/overview`, `monitor://services/status`, `monitor://alerts/recent`).

### Local `stdio` (Zero Open Ports — Claude Desktop, Hermes, Cursor, etc.)

```json
{
  "mcpServers": {
    "mac-host-monitor": {
      "command": "mhm",
      "args": ["mcp"]
    }
  }
}
```

### Optional Remote Streamable HTTP (`POST /mcp` — AgentGateway / Cross-Host)

Disabled by default. Copy `config/mcp.env.example` to `~/.config/macmini-monitor/mcp.env` (`chmod 600`), set `MCP_HTTP_ENABLED=true` and `MCP_API_TOKEN` (admin) or `MCP_READONLY_TOKEN` (read-only), then connect via:

```json
{
  "url": "https://<your-monitor-host>/mcp",
  "headers": {
    "Authorization": "Bearer <MCP_API_TOKEN>"
  }
}
```

## Guardrails

1. Always use the local `mhm` CLI instead of calling `http://127.0.0.1:8095/api/*` directly (Cloudflare Access deployments enforce 401 on unauthenticated HTTP).
2. Never auto-restart user business services when a probe fails.
3. Never print secrets from `~/.config/macmini-monitor/*.env`.
4. Never overwrite base `~/.config/macmini-monitor/services.yaml` when adding user services; use `services.d/` via `mhm service add`.
