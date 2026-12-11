# Incident Triage & Health Check Playbook

## 1. "Why is my Mac slow / hot / loud?"

1. Run a single triage pass:
   - CLI: `mhm triage --since 1h --json`
   - MCP: `triage_incident({ since: "1h" })`
2. Check hardware bottlenecks in order:
   - **CPU saturation (`cpuPct >= 80%` or `loadAvg[0] > cores`)**: inspect `topWorkloads.processes` and `topWorkloads.containers` sorted by CPU.
   - **Memory pressure (`memory.pressurePct >= 75%` or rising `swapUsedGb`)**: run `list_workloads({ sort_by: "memory", limit: 15 })` / `mhm top --sort memory --json` to find leaking processes or VMs (`orbstack`, `colima`, Node/Python workers).
   - **Thermal throttling (`thermal.maxTempC >= 85°C` or high `fanRpm`)**: inspect `thermal.hottestSensors` + `power.sysW` + `gpu.pct` to identify sustained CPU/GPU compute loads (e.g. local LLM inference or builds).
   - **Disk pressure (`disk.usedPct >= 85%`)**: warn the user and check large log/container storage without deleting user files automatically.

## 2. "Why did service X fail or alert?"

1. Run `triage_incident({ service: "<name>", since: "6h" })` (or `mhm triage --service <name> --since 6h --json`).
2. Inspect `targetService`:
   - Look at `layers` to pinpoint the **exact failing layer** (e.g. `LaunchAgent` running vs. `TCP` closed vs. `HTTP 502` vs. `Pod 1/2 Ready`).
   - Look at `incidents` to see whether it was a single brief blip or sustained downtime, along with exact timestamps and `failedLayers`.
3. Inspect `recentErrorLogs.entries`. If `logService` was `"all"` or returned 0 entries, call `list_log_services` to check the exact VictoriaLogs service name and re-query with `query_logs`.
4. Report a concise summary: **what failed, when it started/recovered, top ERROR lines, and concrete remediation steps**. Do NOT restart the failing service unless the user explicitly asks.

## 3. "Give me a 24h / 7d stability report"

1. Call:
   - `get_host_overview({ range: "24h" })` (or `"7d"` / `"30d"`)
   - `get_services_status({ range: "24h" })`
   - `get_alerts({ limit: 20 })`
2. Present:
   - Host hardware summary (avg & peak CPU/memory, peak temp, disk headroom).
   - Service SLA table (only highlight services with `< 100%` uptime or non-zero `incidents`).
   - Recent alert deliveries and whether primary Webhook + Telegram direct fallback are both healthy.

## 4. Hermes Automated Alert-Triage Flow

When Mac Host Monitor sends an alert webhook to local Hermes:
1. Hermes calls `triage_incident({ service: "<alert_target>", since: "1h" })`.
2. Hermes verifies whether the service already recovered (`status === "up"`) or is still down (`status === "down"`).
3. Hermes sends the user a short, actionable Telegram briefing containing:
   - Current state & failing probe layer
   - 1-3 representative ERROR log lines
   - Relevant host load/memory/temp context (only if abnormal)
   - Suggested manual action (awaiting user approval before touching any workload).
