# Probes, Container Labels & Log Pipelines Reference

## 1. Seven Composable Check Types (`services.d/*.yaml` & `upsert_service`)

Multiple atomic checks can be combined inside a single service (`type: composite`). Any failing `critical` check marks the service `down`; any failing `warn` check marks it `warn`. Invalid YAML syntax, invalid check fields, or duplicate IDs are reported in `configIssues` (visible in Web UI, `mhm status`, `mhm service list`, and `mhm doctor`) while preserving the last valid configuration. Omitting `--id` auto-allocates a collision-free deterministic ID (scoped by resolved host + name) so Chinese names and similar names never overwrite each other.

### HTTP / JSON Assertion
```yaml
- type: http
  label: Health API
  url: http://127.0.0.1:8080/health
  expect_status: 200
  severity: critical
  assert_json:
    - path: status
      equals: ok
    - path: db.connected
      equals: true
    - path: models
      not_empty: true
```
CLI equivalent:
```bash
mhm service add --id my-api --name "My API" \
  --http "http://127.0.0.1:8080/health" --assert "status=ok" --assert "db.connected=true" \
  --log-service my-api --test --json
```

### TCP Port
```yaml
- type: tcp
  label: Redis :6379
  host: 127.0.0.1
  port: 6379
  severity: critical
```
CLI: `mhm service add --name "Redis" --tcp 127.0.0.1:6379 --test --json`

### Unix Socket (Optional HTTP-over-Socket)
```yaml
- type: unix_socket
  label: Colima Docker
  path: ~/.colima/default/docker.sock
  http_path: /_ping
  severity: critical
```
CLI: `mhm service add --name "Colima" --unix-socket "~/.colima/default/docker.sock" --socket-http-path "/_ping" --test --json`

### Host Process (`pgrep`)
```yaml
- type: process
  label: Ollama Process
  match: ollama
  exact: false
  severity: critical
```
CLI: `mhm service add --name "Ollama" --process ollama --test --json`

### macOS LaunchAgent
```yaml
- type: launchd
  label: Worker Agent
  launchd_label: com.example.worker
  severity: critical
```
CLI: `mhm service add --name "Worker" --launchd com.example.worker --test --json`

### Docker Container
```yaml
- type: docker
  label: Postgres Container
  container: postgres
  severity: critical
```
CLI: `mhm service add --name "Postgres" --docker postgres --tcp 127.0.0.1:5432 --test --json`

### Kubernetes Pod Ready
```yaml
- type: k8s_pod
  label: Order Pod
  namespace: default
  prefix: order-api
  severity: critical
```
CLI: `mhm service add --name "Order Pod" --group k8s --k8s-pod default/order-api --log-service default/order-api --test --json`

---

## 2. Zero-Config Container Auto-Discovery Labels

Every 30 seconds, the probe scheduler scans Docker labels and Kubernetes Pod annotations. Workloads with `monitor.enable: "true"` are automatically added on start and removed on stop:

```yaml
labels:
  monitor.enable: "true"
  monitor.name: "Order API"
  monitor.group: "host"          # host | k8s | monitor
  monitor.http: "http://127.0.0.1:8080/health"
  monitor.tcp: "127.0.0.1:8080"
  monitor.log_service: "order-api"
```

---

## 3. Log Ingestion & VictoriaLogs Query Tips

- **Zero-config host convention**: Write or symlink logs into `~/logs/<service-name>/*.log`. Vector automatically tags them with `source_type="host"` and `service="<service-name>"`.
- **Custom log paths**:
  - CLI: `mhm log-source add --service my-api --path "/var/log/my-api/*.log" --json`
  - MCP: `manage_log_source({ action: "add", service: "my-api", path: "/var/log/my-api/*.log" })`
  - Runs `vector validate` automatically and rolls back if invalid.
- **Discover exact service names before querying**:
  - CLI: `mhm log-services --since 24h --json`
  - MCP: `list_log_services({ since: "24h" })`
- **Common query patterns**:
  - Recent errors for a service: `query_logs({ service: "hermes-gateway", level: "error", since: "1h", limit: 30 })`
  - Keyword / LogsQL expression: `query_logs({ q: "timeout OR \"connection refused\"", since: "6h", limit: 50 })`
