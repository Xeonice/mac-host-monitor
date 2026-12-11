---
name: mac-host-monitor
description: Install, verify, and manage Mac Host Monitor on macOS (Apple Silicon & Intel) using the deterministic local `mhm` CLI. Use whenever the user asks to install Mac Host Monitor, scan local Mac services/ports/containers/LaunchAgents, add or remove monitored services or probes, connect application logs to VictoriaLogs, inspect host or service health, diagnose service errors from logs, or onboard additional Mac/Linux/NAS nodes.
---

# Mac Host Monitor — Agent Skill

Mac Host Monitor is a single-entry macOS monitoring suite combining Apple Silicon telemetry (`macmon` + Beszel), composable service probes (`services.d/*.yaml`), unified log search (VictoriaLogs + Vector `vector.d/*.yaml`), and Telegram alerting.

Always interact with a local installation through the **`mhm` CLI** (with `--json`), NOT by calling `http://127.0.0.1:8095/api/*` directly—production deployments protected by Cloudflare Access enforce `401` on unauthenticated HTTP requests, whereas `mhm` operates locally on `~/.config/macmini-monitor/` without weakening Zero Trust security.

---

## 1. First-Time Installation (Cold Start on Any Mac)

When the user asks to install Mac Host Monitor on a Mac:

1. Run the official idempotent installer:
   ```bash
   curl -fsSL https://hostmonitor.douglasdong.com/install.sh | bash
   ```
   Optional environment variables:
   - `MHM_HOST_NAME="my-mac-studio"` — set custom display hostname
   - `MHM_INSTALL_DIR="$HOME/mac-host-monitor"` — custom clone path
2. Verify installation health:
   ```bash
   mhm doctor --json
   ```
   Confirm `ok: true`, `beszelSystems >= 1`, and `endpoints.web.ok`, `endpoints.beszel.ok`, `endpoints.victorialogs.ok` are all `true`.
3. Immediately scan the host for services the user may want to monitor:
   ```bash
   mhm discover --unmonitored-only --json
   ```
4. **Stop and present a concise summary** of discovered listening ports, Docker/K8s containers, and user LaunchAgents. Ask the user which services are critical and should be added to monitoring—do NOT silently onboard every port on the machine.

---

## 2. Adding or Updating Monitored Services

Always use `mhm service add` with `--test --json` so the probe is verified **before** writing `~/.config/macmini-monitor/services.d/ui-<id>.yaml` (hot-reloaded within 30s):

### Composable Probe Examples

- **HTTP / JSON Health Endpoint with Assertions**:
  ```bash
  mhm service add \
    --id my-api \
    --name "My API" \
    --http "http://127.0.0.1:8080/health" \
    --assert "status=ok" \
    --assert "db.connected=true" \
    --log-service my-api \
    --test --json
  ```
- **Multi-layer Composite Check (HTTP + TCP + Process / Container)**:
  ```bash
  mhm service add \
    --id llm-gateway \
    --name "LLM Gateway" \
    --http "http://127.0.0.1:8088/v1/models" \
    --tcp "127.0.0.1:8088" \
    --process "agent-gateway" \
    --log-service llm-gateway \
    --test --json
  ```
- **Docker Container or Kubernetes Pod**:
  ```bash
  mhm service add --name "Redis Cache" --docker redis --tcp 127.0.0.1:6379 --test --json
  mhm service add --name "Order Pod" --group k8s --k8s-pod default/order-api --log-service default/order-api --test --json
  ```
- **macOS LaunchAgent or Unix Socket**:
  ```bash
  mhm service add --name "My Worker" --launchd com.example.worker --test --json
  mhm service add --name "Colima Docker" --unix-socket "~/.colima/default/docker.sock" --socket-http-path "/_ping" --test --json
  ```

### Dry-Run, List, and Remove
- Dry-run without saving: `mhm service test --http http://127.0.0.1:8080/health --assert status=ok --json`
- List all configured/drop-in services: `mhm service list --json`
- Remove a drop-in service: `mhm service remove <id> --json`

If `--test` exits with code `2` (probe `down`), report the exact failing layer from the JSON output and fix the URL/port/assertion before retrying. Only pass `--allow-unhealthy` if the user explicitly asks to pre-register an offline service.

---

## 3. Connecting Application Logs & Diagnosing Errors

1. **Zero-config directory convention**: Any app writing logs to `~/logs/<service-name>/*.log` is automatically tagged as `service="<service-name>"` by Vector.
2. **Custom log path (Drop-in `vector.d/`)**:
   ```bash
   mhm log-source add --service my-api --path "/path/to/my-api/*.log" --json
   ```
   This writes `~/.config/macmini-monitor/vector.d/cli-my_api.yaml`, runs `vector validate` (auto-rolling back on syntax error), and restarts `local.monitor.vector`.
3. **Querying logs to diagnose alerts or failures**:
   ```bash
   mhm logs --service my-api --level error --since 1h --limit 30 --json
   ```
4. **Live status overview**:
   ```bash
   mhm status --json
   ```

---

## 4. Multi-Node Onboarding & Container Zero-Config Labels

- Retrieve this Hub's Beszel SSH public key, recommended IP, and VictoriaLogs push URL:
  ```bash
  mhm onboarding --json
  ```
- For Docker Compose / Kubernetes apps that want **zero-config auto-discovery**, add labels/annotations instead of manual files:
  - `monitor.enable: "true"`
  - `monitor.name: "My Service"`
  - `monitor.http: "http://127.0.0.1:8080/health"`
  - `monitor.tcp: "127.0.0.1:8080"`
  - `monitor.log_service: "my-service"`

---

## 5. Optional Local MCP Server (`mhm mcp`)

For desktop chat clients or AgentGateways without shell execution, `mhm` embeds a lightweight local **stdio** MCP server (no background daemon, no extra open ports):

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

Tools exposed: `get_host_health`, `discover_services`, `list_services`, `test_service`, `add_service`, `remove_service`, `add_log_source`, `query_logs`.

---

## 6. Hard Safety Rules

- **Never auto-restart user business services** when a probe is down—monitor, inspect logs, and report to the user.
- **Never print raw secrets or tokens** from `~/.config/macmini-monitor/*.env` (Telegram bot tokens, Cloudflare Tunnel tokens, Beszel admin passwords).
- **Never weaken or disable Cloudflare Access** (`access.env`) to query the dashboard; use `mhm` locally instead.
- **Never edit base `~/.config/macmini-monitor/services.yaml`** when adding user apps—always add isolated files in `services.d/` via `mhm service add`.
