# Mac Host Monitor — AI Agent Installation & Onboarding Guide

> Official URL: https://hostmonitor.douglasdong.com
> Repository: https://github.com/Xeonice/mac-host-monitor (GNU GPLv3)

Follow these steps strictly in order when installing Mac Host Monitor on a macOS host or adding new monitored services.

## Step 1: Run the One-Command Installer

```bash
curl -fsSL https://hostmonitor.douglasdong.com/install.sh | bash
```

Optional environment variables:
- `MHM_HOST_NAME="my-mac"` — override the default hostname shown in the dashboard.
- `MHM_INSTALL_DIR="$HOME/mac-host-monitor"` — override clone directory.

The installer verifies macOS + Homebrew + Node >= 22.18, installs missing dependencies (`beszel`, `beszel-agent`, `victorialogs`, `vector`, `node`, `pnpm`, and `macmon` on Apple Silicon), preserves any existing files under `~/.config/macmini-monitor/`, builds the web UI + server + global `mhm` CLI, auto-registers the local Beszel node, and starts all LaunchAgents.

## Step 2: Verify Installation Health

```bash
mhm doctor --json
```

Verify that `ok` is `true`, `beszelSystems >= 1`, and `endpoints.web.ok`, `endpoints.beszel.ok`, and `endpoints.victorialogs.ok` are all `true`.
Local dashboard URL: `http://127.0.0.1:8095`.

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

## Install the Reusable Agent Skill

For ongoing management across sessions (Claude Code, Codex, Cursor, Antigravity, Hermes):

```bash
npx skills add Xeonice/mac-host-monitor
```

## Optional Local stdio MCP Server

For clients without shell access (e.g. Claude Desktop or AgentGateway), add:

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

## Guardrails

1. Always use the local `mhm` CLI instead of calling `http://127.0.0.1:8095/api/*` directly (Cloudflare Access deployments enforce 401 on unauthenticated HTTP).
2. Never auto-restart user business services when a probe fails.
3. Never print secrets from `~/.config/macmini-monitor/*.env`.
4. Never overwrite base `~/.config/macmini-monitor/services.yaml` when adding user services; use `services.d/` via `mhm service add`.
