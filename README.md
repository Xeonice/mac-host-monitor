# Mac Host Monitor

[![License: GPL v3](https://img.shields.io/badge/License-GPLv3-blue.svg)](LICENSE)

面向 **Apple Silicon macOS**（并可扩展至任意 Linux / NAS / Windows 节点）的 Apple macOS 风格单入口一体化监控台，融合**硬件性能监控 + 核心服务分层探活 + 统一日志检索 + 双通道告警 + Cloudflare Zero Trust 公网安全访问**。

---

## 核心特性

- **Apple macOS 风格单入口界面（浅色默认 / 深色石墨切换）**：
  - 左侧固定主机与视图导航栏，右侧 5 大视图无缝切换。
  - **性能概览**：2 秒实时流（`macmon`）+ 30 天历史归档（`Beszel`），展示多核 CPU（S/P 核频点与逐核负载）、统一内存（内存压力、应用/联动/压缩/缓存构成、Swap）、Apple GPU 与 6 路功耗（SoC / DC-In / CPU / GPU / ANE / RAM）、19 路温度传感器 + 风扇转速、NVMe 磁盘 I/O 与累计读写、网络吞吐与接口统计；全部 6 张趋势图支持精确时间戳与多指标 Hover 浮层。
  - **核心服务状态**：每 30 秒自动分层探测宿主机服务、Docker/Kubernetes Pod 与端口转发、监控底座自身；严格**仅监控告警，不自动干预业务进程**。
  - **容器与高占用进程**：展示 Colima/Docker/K8s 容器与宿主机 CPU/内存 Top 进程，支持物理固定表头、表格内滚动、**多列排序**（三态点击循环 + 优先级胶囊）以及一键跳转服务日志。
  - **统一日志检索**：直连本机 VictoriaLogs，支持自定义 Apple 风格分组下拉筛选、LogsQL 检索、SSE `Live Tail` 以及同域 `/select/vmui/` 高级查询。
  - **双通道防盲区告警**：主通道对接 Webhook（支持 AI 根因排障），故障时自动降级直发 Telegram Bot API；独立 `watchdog-self.sh` LaunchAgent 每 120 秒巡检监控主进程。
- **零信任公网暴露**：原生支持 **Cloudflare Tunnel (`cloudflared`)** 与 **Cloudflare Access 应用侧 RS256 JWT 纵深验签**（零第三方加密依赖，仅需 `node:crypto`），同时保留可选的 Tailscale 私网 Serve 模式。

---

## 架构分层

| 层级 | 组件 | 职责 |
| :--- | :--- | :--- |
| **统一入口与编排** | `app/`（Node 22+ / Hono / React / `node:sqlite`） | 苹果风单页监控台、SSE 实时流、服务探活引擎、告警状态机、Cloudflare Access JWT 验签、VictoriaLogs 同域代理 |
| **多机硬件底座** | `Beszel Hub` + `beszel-agent` + `macmon` | 本机免 `sudo` 采集 Apple Silicon 硬件遥测与容器状态；远端机器部署 `beszel-agent` 即可纳管 |
| **多机日志底座** | `VictoriaLogs` + `Vector` | 实时采集 Docker/K8s 容器与宿主机日志（默认保留 14 天 / 10 GiB） |
| **公网安全接入** | `cloudflared` + Cloudflare Access | 零开放公网端口暴露，边缘 GitHub/IdP 鉴权 + 应用侧 RS256 JWT 双重校验 |

---

## 快速开始（macOS Apple Silicon）

### 1. 安装底层依赖

```bash
brew install macmon beszel beszel-agent victorialogs vectordotdev/brew/vector node pnpm cloudflared
```

### 2. 配置服务清单与日志采集

- 编辑 [config/services.yaml](config/services.yaml) 增删需要探活的服务与端口。
- 编辑 [config/vector.yaml](config/vector.yaml) 调整宿主机日志路径与容器过滤规则（支持 `${HOME}` 自动展开）。

### 3. 构建并安装全部 LaunchAgents

```bash
cd app && pnpm install && cd ..
./scripts/manage.sh install
```

运行产物、配置与数据库均持久化在用户目录，不污染代码仓库：
- 配置：`~/.config/macmini-monitor/`
- 数据与运行产物：`~/.local/share/macmini-monitor/`
- 日志：`~/Library/Logs/macmini-monitor/`

---

## Cloudflare Tunnel + Cloudflare Access 公网安全访问

为保证公网访问**仅限本人登录**，采用双层防护：

1. **边缘层（Cloudflare Zero Trust）**：
   - 在 Cloudflare Zero Trust 创建远程托管 Tunnel，将目标域名路由至 `http://127.0.0.1:8095`。
   - 配置身份提供商（如 GitHub OAuth / One-time PIN），并创建 Reusable Access Policy（仅允许本人邮箱）绑定至对应 Self-Hosted 应用。
2. **本机启动 Tunnel 与应用侧 JWT 验签**：

```bash
# 1. 写入远程托管 Tunnel Token（切勿提交到 Git）
cp config/cloudflared.env.example ~/.config/macmini-monitor/cloudflared.env
chmod 600 ~/.config/macmini-monitor/cloudflared.env
# 填入 TUNNEL_TOKEN=...

# 2. 开启应用侧 Cloudflare Access RS256 JWT 验签（纵深防御）
cp config/access.env.example ~/.config/macmini-monitor/access.env
chmod 600 ~/.config/macmini-monitor/access.env
# 填入 CF_ACCESS_TEAM_DOMAIN / CF_ACCESS_AUD / CF_ACCESS_ALLOWED_EMAILS

# 3. 启动 Tunnel 并关闭 Tailscale 入口（如需仅保留 Cloudflare 入口）
./scripts/manage.sh tunnel-on
./scripts/manage.sh tailscale-off
./scripts/manage.sh restart
```

---

## 常用运维命令

```bash
./scripts/manage.sh install       # 构建前后端、校验配置、部署 LaunchAgents
./scripts/manage.sh status        # 查看服务 PID、HTTP 健康状态与入口状态
./scripts/manage.sh restart       # 重启全部监控与日志服务
./scripts/manage.sh tunnel-on     # 启动 Cloudflare Tunnel LaunchAgent
./scripts/manage.sh tunnel-off    # 停止 Cloudflare Tunnel LaunchAgent
./scripts/manage.sh tailscale-on  # 开启 Tailscale Serve 私网入口
./scripts/manage.sh tailscale-off # 关闭 Tailscale Serve 代理
./scripts/manage.sh logs web      # 查看 Web 服务端日志（支持 all/vector/cloudflared 等）
```

---

## 扩展监控多台主机

1. **硬件监控**：在目标机器（Linux / NAS / macOS / Windows）安装 `beszel-agent` 并在本机 Beszel（`127.0.0.1:8090`）添加节点，左侧「已纳管主机」自动出现。
2. **服务探活**：在 [config/services.yaml](config/services.yaml) 按目标 `host` 添加 HTTP/TCP 探活条目后执行 `./scripts/manage.sh apply`。
3. **跨机日志**：在目标机部署轻量 `vector` 推送至本机 VictoriaLogs，即可在「统一日志检索」跨机筛选。

---

## License

本项目采用 **[GNU General Public License v3.0](LICENSE)** 开源协议发布。
