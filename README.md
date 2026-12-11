# Mac Host Monitor

[![License: GPL v3](https://img.shields.io/badge/License-GPLv3-blue.svg)](LICENSE) [![Homepage](https://img.shields.io/badge/Homepage-hostmonitor.douglasdong.com-0071e3.svg)](https://hostmonitor.douglasdong.com)

面向 **任意 macOS（Apple Silicon & Intel Mac 开箱即用，并可扩展监控 Linux / NAS / Windows 节点）** 与 **AI Agent** 的 Apple macOS 风格单入口一体化监控台，融合**硬件性能监控 + 核心服务分层探活 + 统一日志检索 + 独立双通道告警 + Cloudflare Zero Trust 公网安全访问 + 本地确定性 `mhm` CLI / Agent Skill / 可选 stdio MCP**。

- **官网与交互式任务生成器**：https://hostmonitor.douglasdong.com （中 / English / 日本語）
- **AI Agent 协议端点**：[`/llms.txt`](https://hostmonitor.douglasdong.com/llms.txt) · [`/install.md`](https://hostmonitor.douglasdong.com/install.md) · [`/install.sh`](https://hostmonitor.douglasdong.com/install.sh) · [`/SKILL.md`](https://hostmonitor.douglasdong.com/SKILL.md)

---

## 核心特性

- **任意 Mac 开箱即用、零硬编码解耦**：
  - 自动探测 Homebrew 路径（兼容 `/opt/homebrew` 与 `/usr/local`）、自动读取本机 `LocalHostName` 作为默认主机名（可通过 `monitor.env` 覆盖）、自动探测本机容器 Socket（Colima / OrbStack / Docker Desktop，未安装 Docker 时自动切换纯宿主机模式）。
  - Apple Silicon 自动启用免 `sudo` 的 `macmon` 遥测（2 秒实时流与 30 天本地小时聚合）；Intel Mac 自动平滑降级至原生 CPU/内存/磁盘采集（或可选 Beszel 扩展）。
  - 支持原生 **Hub + 子节点 Mac 配对架构**：Hub 默认无需 Beszel 即可完成多台 Mac 硬件、容器、探活与日志汇总；Beszel 保留为可选兼容层（通过 `--with-beszel` 或 `Add System` 扩展 Linux / NAS 节点）。升级/重装自动保留 `~/.config/macmini-monitor/` 下的自定义配置。
- **Apple macOS 风格 5 大视图（浅色默认 / 深色石墨切换）**：
  - **性能概览**：CPU 逐核与频点、统一内存压力与构成、Apple GPU 与 6 路功耗、多路温度传感器 + 风扇转速、NVMe 磁盘 I/O 与累计读写、网络吞吐与接口统计；全部 6 张趋势图支持精确时间戳与多指标 Hover 浮层。
  - **核心服务状态**：支持**通用组合探针**（`http` 含 JSON 路径断言、`tcp`、`process`、`launchd`、`docker`、`k8s_pod`、`unix_socket`，按 `critical`/`warn` 分层区分故障与降级）、`services.d/*.yaml` Drop-in 热加载、**Docker/K8s Label (`monitor.enable=true`) 零配置自动发现**，以及页面内 **「扫描本机 / + 添加服务 / 实时测试探测」** 闭环；严格**仅监控告警，不自动干预业务进程**。
  - **容器与高占用进程**：物理固定表头 + 表格内滚动 + **多列排序**（三态点击循环与优先级胶囊）+ 一键跳转服务日志。
  - **统一日志检索**：直连本机 VictoriaLogs，支持宿主机 **`~/logs/<服务名>/*.log` 约定目录自动归类**与 `vector.d/*.yaml` Drop-in 扩展、Apple 风格分组与多主机下拉筛选、LogsQL 检索、SSE `Live Tail` 与同域 `/select/vmui/` 高级查询。
  - **独立告警中心与自监控**：通过 `~/.config/macmini-monitor/alerts.env` 独立配置 Telegram Bot API 直发（可选配 Webhook 网关与自动降级），**服务故障告警自动附带最近 ERROR 现场日志**，内置 `node_offline` 子节点离线告警；独立看门狗每 120 秒巡检监控主进程。
  - **Apple 风格极简节点管理与零端口子 Mac 接入**：侧边栏点击 **「+ 接入」** 生成 15 分钟一次性配对码（`MHM-XXXX-YYYY`），目标 Mac 通过 `install.sh --node --hub <URL> --token <CODE>` 或 `mhm join` 主动出向连接 Hub（`:8096` 认证网关或公网 HTTPS 入口），全程零监听端口，支持在线轮换凭证、后台升级与安全解绑；容器标签与 `services.d` 零配置约定集成于服务编辑抽屉内。
- **零信任公网暴露**：原生支持 **Cloudflare Tunnel (`cloudflared`)** 与 **Cloudflare Access 应用侧 RS256 JWT 纵深验签**，同时保留可选 Tailscale 私网 Serve 模式。

---

## 快速开始（任意 Mac）

### 方式 A：交给 AI Agent 一键安装与纳管（推荐）

直接把下方指令发给 Claude Code / Codex / Cursor / Antigravity / Hermes：

> 请阅读 `https://hostmonitor.douglasdong.com/install.md`，在这台 Mac 上安装并启动 Mac Host Monitor，执行 `mhm doctor --json` 验证通过后，运行 `mhm discover --unmonitored-only --json` 列出本机服务清单让我勾选需要监控的项目。

如需长期让 Agent 托管添加监控项、接入日志与查报错，可安装标准 Skill：

```bash
npx skills add Xeonice/mac-host-monitor
```

### 方式 B：终端一键安装

```bash
# Hub Mac（默认）
curl -fsSL https://hostmonitor.douglasdong.com/install.sh | bash

# Sub-Node Mac（轻量级主动出向接入，先在 Hub 面板点击「+ 接入」获取配对码）
curl -fsSL https://hostmonitor.douglasdong.com/install.sh | bash -s -- --node --hub http://<HUB_IP>:8096 --token <MHM-XXXX-YYYY>
```

安装完成后可直接使用全局 `mhm` CLI（全命令支持 `--json`，纯本机执行不冲突 Cloudflare Access；并内置 **20 工具 + 3 Prompts + 4 Resources** 的只读跨节点集群 MCP，支持本机 `stdio` 与可选远端 Streamable HTTP `/mcp`）：

```bash
mhm doctor --json
mhm nodes --json               # 查看 Hub、已配对子 Mac 节点与在线状态
mhm triage --since 1h --json
mhm metrics [--host <h>] --range 24h --json
mhm top [--host <h>] --sort cpu --limit 10 --json
mhm status [--host all] --range 24h --incidents-only --json
mhm discover --unmonitored-only --json
mhm service add --name "My API" --http "http://127.0.0.1:8080/health" --assert "status=ok" --test --json
mhm log-source add --service my-api --path "~/logs/my-api/*.log" --json
mhm logs --service my-api --level error --since 1h --json
mhm alerts list --json
mhm update --check --json      # 检查最新官方 GitHub Release
mhm update                     # 原子升级至最新 Release（或直接在 Web 面板一键更新并自动刷新）
```

### 方式 C：手动分步安装

### 1. 安装依赖

```bash
# 必需依赖（Node 需 >= 22.18，内置 node:sqlite）
brew install victorialogs vectordotdev/brew/vector node pnpm

# 可选：仅当需要通过 Beszel 兼容接入 Linux / NAS 节点时安装
brew install beszel beszel-agent

# Apple Silicon Mac 推荐安装 macmon（免 sudo 采 GPU/功耗/风扇/温度）
brew install macmon

# 如需 Cloudflare Tunnel 公网访问
brew install cloudflared
```

### 2. 一键构建并启动全部服务

```bash
git clone https://github.com/Xeonice/mac-host-monitor.git
cd mac-host-monitor
cd app && pnpm install && cd ..

./scripts/manage.sh install
```

部署完成后：
- 本机直接访问 `http://127.0.0.1:8095/` 即可打开面板（如需自定义默认主机名，可复制 [config/monitor.env.example](config/monitor.env.example) 至 `~/.config/macmini-monitor/monitor.env` 填写 `LOCAL_HOST_NAME`）。
- 运行态配置与数据全部持久化在用户目录，不污染代码仓库：
  - 配置：`~/.config/macmini-monitor/`（`services.yaml`、`vector.yaml`、`monitor.env`、`alerts.env`、`cloudflared.env`、`access.env`）
  - 数据与构建产物：`~/.local/share/macmini-monitor/`
  - 日志：`~/Library/Logs/macmini-monitor/`

### 3. 配置 Telegram / Webhook 告警（可选，独立于任何第三方网关）

```bash
cp config/alerts.env.example ~/.config/macmini-monitor/alerts.env
chmod 600 ~/.config/macmini-monitor/alerts.env
# 填入 TELEGRAM_BOT_TOKEN 与 TELEGRAM_CHAT_ID（及可选 ALERT_WEBHOOK_URL）
```

### 4. 配置 Cloudflare Tunnel + Access 公网访问（可选）

```bash
# 1. 填入远程托管 Tunnel Token
cp config/cloudflared.env.example ~/.config/macmini-monitor/cloudflared.env
chmod 600 ~/.config/macmini-monitor/cloudflared.env

# 2. 开启应用侧 Cloudflare Access RS256 JWT 纵深验签
cp config/access.env.example ~/.config/macmini-monitor/access.env
chmod 600 ~/.config/macmini-monitor/access.env

# 3. 启动 Tunnel LaunchAgent 并重启 Web
./scripts/manage.sh tunnel-on
./scripts/manage.sh restart
```

---

## 自定义本机监控服务

编辑运行态文件 `~/.config/macmini-monitor/services.yaml`（参考模板 [config/services.yaml](config/services.yaml)），使用 `host: local` 即可自动绑定当前 Mac，支持 HTTP JSON、TCP、Docker/Colima、Kubernetes Pod + `port-forward` 双层探测、Tailscale 等多种探针，保存后 30 秒内自动生效。

---

## 常用运维命令

```bash
./scripts/manage.sh install                  # 构建并部署/升级（保留已有自定义配置）
./scripts/manage.sh build                    # 开发机本地快速构建并仅平滑重启 Web 进程
./scripts/manage.sh update [--check]         # 检查或原子升级至最新官方 GitHub Release
./scripts/manage.sh install --reset-config   # 重置 ~/.config/macmini-monitor/ 下的默认模板配置
./scripts/manage.sh status                   # 查看服务 PID、HTTP 健康状态与入口状态
./scripts/manage.sh restart                  # 重启全部服务
./scripts/manage.sh tunnel-on / tunnel-off   # 启停 Cloudflare Tunnel
./scripts/manage.sh tailscale-on / tailscale-off # 启停 Tailscale Serve 入口
./scripts/manage.sh logs [web|vector|cloudflared|all]
```

---

## License

本项目采用 **[GNU General Public License v3.0](LICENSE)** 开源协议发布。
