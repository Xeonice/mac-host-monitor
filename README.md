# Mac Host Monitor

[![License: GPL v3](https://img.shields.io/badge/License-GPLv3-blue.svg)](LICENSE) [![Homepage](https://img.shields.io/badge/Homepage-hostmonitor.douglasdong.com-0071e3.svg)](https://hostmonitor.douglasdong.com)

**一台中心 Mac，管住你的全部 Mac——为人与 AI Agent 一并设计的轻量级监控台。**

集硬件遥测、服务探活、容器与全量进程、统一日志与告警于一屏；全部数据本地留存，支持多台 Mac 零端口组网、一键远程升级与 CLI / MCP 巡检。

- **官网与文档**：[hostmonitor.douglasdong.com](https://hostmonitor.douglasdong.com)（中 / EN / 日）
- **AI Agent 协议**：[`/install.md`](https://hostmonitor.douglasdong.com/install.md) · [`/install.sh`](https://hostmonitor.douglasdong.com/install.sh) · [`/SKILL.md`](https://hostmonitor.douglasdong.com/SKILL.md) · [`/llms.txt`](https://hostmonitor.douglasdong.com/llms.txt)

![Mac Host Monitor 面板预览](docs/preview.png)

---

## 架构一眼看懂

- **Hub Mac（中心节点）**：装在一台常开 Mac 上，v2.0 采用**前后端彻底解耦架构**：独立 React 19 SPA（`frontend/`）+ **原生 Rust 单二进制**（`backend/`，零 Node.js 运行时），提供 Web 面板（`127.0.0.1:8095`）、子机接入网关（`:8096`）、本地 SQLite（30 天硬件与 SLA 历史）及 VictoriaLogs 日志存储。
- **Sub-Node Mac（轻量子节点）**：其他 Mac 凭 Hub 生成的 15 分钟一次性配对码（`MHM-XXXX-YYYY`）**纯出站连接**，上报硬件、进程、探活与日志，本机**无需开放任何端口**。
- **多架构免编译分发**：GitHub Release 预构建 `darwin-arm64` / `darwin-x86_64` 包（强制 `SHA256SUMS.txt` 校验，缺失或不匹配自动中止/回退源码构建），安装与运行无需 Node.js、pnpm 或 Rust；如需兼顾 Linux / NAS，安装时传入 `--with-beszel` 按需启用 Beszel 兼容层。

---

## 核心能力

- **性能概览**：Apple Silicon 原生 `macmon` 2 秒实时流（CPU 逐核频率、统一内存构成与压力、GPU/功耗、CPU/GPU 均值温度与风扇、磁盘与网络；采集不到时返回 `null` 而非 `0`），Intel Mac 自动兼容。
- **服务状态**：支持 HTTP（含 JSON 路径断言）、TCP、Unix Socket、进程、LaunchAgent、Docker、K8s Pod 探活；支持扫描本机一键添加与 `monitor.enable=true` 零配置发现，配置有误时会在面板与 `mhm doctor` 给出明确提示并保留上次有效配置，**只监控告警，不自动干预业务进程**。
- **容器与进程**：容器状态 + 宿主机**全量进程**排行（按 CPU / 内存真实排序，不截断高 PID 进程），可一键跳查对应日志。
- **统一日志**：基于本机 VictoriaLogs，支持多主机筛选、LogsQL 检索、`Live Tail` 实时流，自动收录 `~/logs/<服务名>/*.log`。
- **告警与无感升级**：Telegram / Webhook 双通道告警（故障自动附带最近 ERROR 日志，送达失败自动退避重试，高温默认阈值 85°C 按 CPU/GPU 均值较高者判定，内置子节点离线提醒）；后台自动检测预构建 GitHub Release（强制 `SHA256SUMS.txt` 校验），支持 Hub 与远端子 Mac 一键原子升级、失败回滚与页面自动刷新。

---

## 快速开始

### 1. 安装中心 Hub Mac

预构建 Release 免编译，装完访问 `http://127.0.0.1:8095`：

```bash
curl -fsSL https://hostmonitor.douglasdong.com/install.sh | bash

# 需要通过 Beszel 兼容监控 Linux / NAS 时追加：
# curl -fsSL https://hostmonitor.douglasdong.com/install.sh | bash -s -- --with-beszel
```

### 2. 接入子 Mac

在 Hub 面板侧边栏点击「**+ 接入**」生成配对码，在目标 Mac 运行：

```bash
curl -fsSL https://hostmonitor.douglasdong.com/install.sh | bash -s -- \
  --node --hub http://<HUB_IP>:8096 --token <MHM-XXXX-YYYY>
```

> 已安装的 Mac 可直接运行 `mhm join --hub <URL> --token <CODE>`；退出集群运行 `mhm leave`（纯子节点在使用受管配置时会同时停掉并移除本机 Vector 服务，用户自定义 `vector.yaml` 保持不动；原装过 Hub 的机器如需恢复本地面板与日志库，按提示运行 `./scripts/manage.sh start`）。

### 3. 交给 AI Agent（指令 / Skill / 只读 MCP）

把下面这句话发给 Claude Code / Codex / Cursor / Antigravity / Hermes：

> 请阅读 `https://hostmonitor.douglasdong.com/install.md`，在这台 Mac 上安装并运行 `mhm doctor --json`，通过后执行 `mhm discover --unmonitored-only --json` 列出待监控服务。

也可安装标准 Skill，或在客户端配置本地只读集群 MCP（内置 **20 工具 + 3 Prompts + 4 Resources**，跨节点只读巡检、屏蔽远端写入与危险操作）：

```bash
npx skills add Xeonice/mac-host-monitor
```

```json
{
  "mcpServers": {
    "mac-host-monitor": { "command": "mhm", "args": ["mcp"] }
  }
}
```

---

## 常用命令（`mhm` CLI）

全部命令支持 `--json` 输出，适合脚本与 Agent 直接调用：

| 命令 | 用途 |
| --- | --- |
| `mhm doctor [--host <h>]` | 自检依赖、LaunchAgents、配置错误与 Hub/子机连通性（未知主机名直接报错） |
| `mhm nodes` | 查看 Hub 与已配对子 Mac 在线状态与版本 |
| `mhm status [--host <h\|all>] [--range 24h]` | 查看服务探针状态、可用率、`offlineHosts` 与 `configIssues`（有服务 down、涉及离线子机或存在配置错误时退出码为 1） |
| `mhm triage [--host <h>] --since 1h` | 一键综合排障（硬件、高负载进程、异常服务、ERROR 日志与告警） |
| `mhm discover [--host <h>] --unmonitored-only` | 扫描本机或指定子机未纳管的端口、Docker 容器与 LaunchAgents |
| `mhm service add --name "API" --http "http://127.0.0.1:8080/health" --assert "status=ok" --test` | 试测并新增服务探针（写入 `services.d/`，`service list` 支持 `--host`） |
| `mhm log-source add --service api --path "~/logs/api/*.log"` | 新增日志采集源并自动校验重载 Vector（`log-source list` 支持 `--host`） |
| `mhm logs [--host <h>] --service api --level error --since 1h` | 查询最近错误日志 |
| `mhm update [--check] [--host <h>]` | 检查（支持指定子机）或原子升级至最新官方 Release（强制校验 `SHA256SUMS.txt`） |

---

## 配置与本地运维

所有配置持久化在 `~/.config/macmini-monitor/`，升级或重装自动保留：

| 配置文件 | 说明 |
| --- | --- |
| `services.yaml` / `services.d/*.yaml` | 自定义监控项（30 秒内热生效，模板见 [config/services.yaml](config/services.yaml)） |
| `alerts.env` | Telegram Bot / Webhook 告警通道（模板见 [config/alerts.env.example](config/alerts.env.example)） |
| `cloudflared.env` + `access.env` | Cloudflare Tunnel 公网入口 + Access RS256 验签（[cloudflared](config/cloudflared.env.example) / [access](config/access.env.example)） |
| `mcp.env` | 可选开启远端 Streamable HTTP `/mcp`（模板见 [config/mcp.env.example](config/mcp.env.example)） |
| `monitor.env` | 唯一主机名、端口与来源白名单配置（`LOCAL_HOST_NAME`、`WEB_HOST`/`WEB_PORT`、`NODE_GATEWAY_*`、`VICTORIALOGS_*`、`BESZEL_HTTP`、`CORS_ORIGINS`，改完执行 `./scripts/manage.sh restart` 生效；模板见 [config/monitor.env.example](config/monitor.env.example)） |

运行数据：`~/.local/share/macmini-monitor/` · 运行日志：`~/Library/Logs/macmini-monitor/`

源码开发或手工运维可使用 `./scripts/manage.sh`：

```bash
./scripts/manage.sh build                  # 本地构建并平滑重启 Web
./scripts/manage.sh status                 # 查看各服务 PID 与端口状态
./scripts/manage.sh restart                # 重启全部托管服务
./scripts/manage.sh tunnel-on              # 启用 Cloudflare Tunnel（对应 tunnel-off / tailscale-on）
./scripts/manage.sh logs [web|vector|all]  # 查看服务日志（uninstall 可卸载 LaunchAgents）
```

---

## License

本项目采用 **[GNU General Public License v3.0](LICENSE)** 开源协议发布。
