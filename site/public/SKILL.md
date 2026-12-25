---
name: mac-host-monitor
description: Install, monitor, triage, upgrade, and manage Mac Host Monitor (Central Hub Mac & paired Mac Sub-Nodes) on macOS (Apple Silicon & Intel) via the deterministic `mhm` CLI or embedded MCP server (20 tools over local stdio or optional Streamable HTTP `/mcp`). Use whenever the user asks to install a Hub or pair a Mac sub-node (`--node`), inspect multi-Mac CPU/memory/GPU/power/temperature/disk metrics, list nodes, find high-CPU containers or processes, check core service uptime/incidents over 1h/24h/7d/30d, triage a slow host or failing service, scan/add/remove monitored services or log sources, query VictoriaLogs, or view/tune alert rules.
---

# Mac Host Monitor — Agent Skill

Mac Host Monitor is a single-entry macOS observability suite with a native Hub & Sub-Node pairing architecture, uniting Apple Silicon hardware telemetry (`macmon` + native 30d hourly rollups + optional Beszel for Linux/NAS), 7-type composable service probes (`services.d/*.yaml`), unified log search (VictoriaLogs + Vector `vector.d/*.yaml`), and dual-channel Telegram/Webhook alerting (including `node_offline`).

## Interface Routing (CLI vs. MCP)

1. **Local Shell Agents (Claude Code, Codex, Cursor, Antigravity, local Hermes)**: prefer the local **`mhm` CLI with `--json`** (zero daemon overhead, pure JSON output, bypasses Cloudflare Access `401` on `:8095`).
2. **MCP Hosts & Remote / AgentGateway Agents**: use the embedded MCP server (**20 tools** with `readOnlyHint`/`destructiveHint` annotations, `3` Prompts, `4` Resources):
   - **Local `stdio`**: `command: "mhm", args: ["mcp"]` (or `/opt/homebrew/bin/mhm`).
   - **Optional Remote Streamable HTTP**: `POST /mcp` on `:8095` with `Authorization: Bearer <token>` (configured in `~/.config/macmini-monitor/mcp.env`, supporting `readonly` and `admin` scopes).
   - **Read-Only Fleet MCP Boundary**: MCP supports **read-only cross-node inspection** across Hub + paired Mac sub-nodes (`list_nodes`, `monitor://nodes/list`, and optional `host` parameter on read-only tools), and **rejects remote `host` mutations** (`-32003 Forbidden`). Pairing, key rotation, unpairing, and remote node upgrades are Web UI / Hub CLI operations only.
3. **Never** call `http://127.0.0.1:8095/api/*` directly—Cloudflare Access deployments enforce `401` on unauthenticated HTTP.

---

## Quick Command & Tool Map

| Intent | Local CLI (`--json`) | MCP Tool | Scope |
| :--- | :--- | :--- | :--- |
| List Hub & paired Mac sub-nodes | `mhm nodes --json` | `list_nodes` | Read (Fleet) |
| One-shot root-cause triage | `mhm triage [--host <h>] [--service <id>] --json` | `triage_incident` | Read (Fleet) |
| Hardware CPU / Mem / Temp / Disk | `mhm metrics [--host <h>] [--range 1h\|24h\|7d\|30d] --json` | `get_host_overview` | Read (Fleet) |
| High-CPU / Mem containers & processes | `mhm top [--host <h>] [--kind all] [--sort cpu\|memory] --json` | `list_workloads` | Read (Fleet) |
| Services status + SLA incidents | `mhm status [--host <h\|all>] [--range 24h] [--incidents-only] --json` | `get_services_status` | Read (Fleet) |
| Installation & LaunchAgent doctor | `mhm doctor [--host <h>] --json` | `get_monitor_doctor` | Read (Fleet) |
| Scan unmonitored ports / containers | `mhm discover [--host <h>] --unmonitored-only --json` | `discover_services` | Read (Fleet) |
| List / dry-run service probes | `mhm service list [--host <h>]` / `mhm service test ... --json` | `list_services` / `test_service` | Read |
| Add / update / remove local Hub probe | `mhm service add ... --test --json` / `mhm service remove <id>` | `upsert_service` / `remove_service` | Write (Local Hub) |
| List indexed log services & hosts | `mhm log-services [--host <h>] [--since 24h] --json` | `list_log_services` | Read |
| Query VictoriaLogs | `mhm logs --service <s> [--host <h>] --level error --json` | `query_logs` | Read |
| List / add / remove local Vector sources | `mhm log-source list [--host <h>]` / `add\|remove --json` | `list_log_sources` / `manage_log_source` | Read/Write (Local) |
| View / update alerts & test notify | `mhm alerts list` / `rule-set <id>` / `test [--direct]` | `get_alerts` / `update_alert_rule` / `send_test_alert` | Read/Write |
| Pair / unpair a Sub-Node Mac | `mhm join --hub <url> --token <code>` / `mhm leave` (stops managed node Vector on pure sub-node while preserving user-authored `vector.yaml`; run `./scripts/manage.sh start` if resuming local Hub) | _(Web UI Node Manager)_ | Node CLI |
| Check version & Release status | `mhm version --json` / `mhm update --check [--host <h>] --json` | `check_for_updates` | Read (Fleet) |
| Upgrade to latest official Release | `mhm update [--version vX.Y.Z] --json` | _(CLI / Web UI)_ | Local CLI |

> **Host Routing & Null-Value Semantics (Important for Agents)**:
> - Passing an unknown `--host` / `host` returns an explicit error (`404` / non-zero exit) instead of silently falling back to the local host.
> - Unavailable or unmeasured values (hardware metrics, container CPU/memory/net, host `cores`, service `uptime24h`/`uptimePct` with no checks in range, or `recentErrorLogs.count` on log query failure) are serialized as **`null`**. Treat `null` as **unknown/unavailable**, NEVER as `0` or `100%`.
> - `mhm status` / `get_services_status` and `mhm top` / `list_workloads` include `offlineHosts` (`[{name, lastSeenAt}]`) for involved offline paired sub-nodes whose shown data is pre-offline; `mhm status` exits `1` when any service is down, `offlineHosts` is non-empty, or `configIssues` is non-empty.
> - `triage_incident` / `mhm triage` only reports `"All hardware metrics, monitored services, and error logs look nominal."` when both problems and unavailable items (offline host, unreadable metrics/logs/alerts, `configIssues`) are empty; otherwise it lists every unavailable item explicitly.
> - Malformed `services.yaml` / `services.d/*.yaml` entries surface in `configIssues` (Web UI, `mhm status`, `mhm service list`, and `mhm doctor`) while preserving last-good definitions.

---

## Core Workflows

### 1. Cold-Start Installation (Hub Mac or Sub-Node Mac)
1. **Central Hub Mac** (default — Beszel optional via `--with-beszel` for Linux/NAS):
   ```bash
   curl -fsSL https://hostmonitor.douglasdong.com/install.sh | bash
   ```
   **Paired Sub-Node Mac** (lightweight outbound agent, zero listening ports; obtain `MHM-XXXX-YYYY` & `:8096` URL from Hub Web UI `+ 接入`):
   ```bash
   curl -fsSL https://hostmonitor.douglasdong.com/install.sh | bash -s -- --node --hub http://<HUB_IP>:8096 --token <MHM-XXXX-YYYY>
   ```
2. Verify installation health:
   ```bash
   mhm doctor --json
   ```
   Confirm `ok: true` (Hub checks `endpoints.{web,nodeGateway,victorialogs}.ok`; Sub-Node checks `role: "node"`, `hubReachable: true`).
3. Scan local services (`mhm discover --unmonitored-only --json` or `discover_services(host="<node>")`), present a concise grouped table, and **wait for user confirmation** before adding probes.

### 2. Fast Incident Triage & Daily Health Check
- When the user asks why the Mac is slow, hot, or why a service failed (or when triggered by a Hermes alert webhook), start with a **single** `triage_incident` / `mhm triage --service <id> --since 1h --json` call instead of 5 sequential calls.
- Follow up with `query_logs` / `mhm logs` for exact stack traces if needed.
- For detailed troubleshooting heuristics (high CPU, memory pressure, thermal throttling, Pod/HTTP failures), read `references/triage-playbook.md`.

### 3. Adding Monitored Services & Log Pipelines
- Always verify probes live before persisting (`--test` in CLI, `verify_before_save: true` in MCP). Only set `--allow-unhealthy` / `allow_unhealthy: true` if explicitly requested.
- If a probe fails (CLI exit code `2`), report the exact failing layer and adjust target/assertion before retrying.
- For logs, prefer the zero-config convention `~/logs/<service-name>/*.log`; for custom paths use `mhm log-source add` / `manage_log_source(action="add")` which runs `vector validate` with automatic rollback.
- For full 7-type probe schemas, JSON path assertions, Docker/K8s auto-discovery labels, and LogsQL patterns, read `references/probes-and-logs.md`.

### 4. Managing Alerts & Testing Channels
- Inspect current rules and recent alert history with `mhm alerts list --json` / `get_alerts`.
- Alert rules support `enabled`, `threshold`, and `duration_mins` (service alerts use built-in consecutive-failure debounce, and failed deliveries retry automatically with backoff). The default high-temperature rule (`temp_high`) triggers at **85°C**, evaluated as `max(CPU avg temp, GPU avg temp)`.
- Confirm with the user before changing thresholds, disabling rules (`update_alert_rule`), or sending test notifications (`send_test_alert`).

### 5. Checking & Upgrading Official GitHub Releases
- Check for updates via `check_for_updates` / `mhm update --check [--host <h>] --json` and present the Release version and highlights to the user.
- After user confirmation, run `mhm update --json` (requires a matching `SHA256SUMS.txt` checksum entry for remote Releases—aborts safely if missing or mismatched; atomically swaps the runtime, restarts only `local.monitor.web` without interrupting logs or Cloudflare Tunnel, auto-recovers on health failure, and syncs installed local skills). Users can also upgrade directly from the Web UI sidebar/mobile Preferences sheet with automatic page reload.
- Port/host/CORS settings live in `~/.config/macmini-monitor/monitor.env` (`WEB_HOST`, `WEB_PORT`, `NODE_GATEWAY_*`, `VICTORIALOGS_*`, `BESZEL_HTTP`, `CORS_ORIGINS`, `LOCAL_HOST_NAME`); apply edits with `./scripts/manage.sh restart`.

---

## Hard Safety Guardrails

1. **Never auto-restart or kill user business processes or containers** when a probe fails—diagnose, correlate logs, and propose remediation for user approval.
2. **Never print or expose raw secrets** from `~/.config/macmini-monitor/*.env` (Telegram tokens, Webhook secrets, Cloudflare Tunnel tokens, `node.env` paired credentials, Beszel admin passwords, MCP Bearer tokens).
3. **Never weaken Cloudflare Access (`access.env`)** to read metrics; use `mhm` locally or enable scoped Bearer auth in `mcp.env` for remote `/mcp`.
4. **Never overwrite base `~/.config/macmini-monitor/services.yaml`** when adding user apps—always write isolated drop-ins in `services.d/` via `mhm service add` / `upsert_service`.
5. **Respect read-only cluster boundaries**: MCP never pairs/unpairs/rotates/updates nodes and never mutates remote nodes.
