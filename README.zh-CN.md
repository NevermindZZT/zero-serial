# zero-serial

[English](README.md) | [简体中文](README.zh-CN.md)

基于 Rust 实现的跨平台**终端桥接串口工具**，专为 **Windows Terminal** 集成、**AI Agent MCP 服务** 与 **快捷指令** 设计，并通过**快捷键弹出独立窗口**完成连接、设置与快捷指令管理。

> 参考旧版 Python 工程 `zero-serial-term` 重新整理迁移：
> - **纯终端桥接（不使用 TUI / 不占用备用屏幕）**：串口接收数据原样写入 `stdout`，键盘按键逐字符 raw 透传至串口——不破坏 Linux 交互式 shell、ANSI 颜色、`vim`、`htop` 及 Windows Terminal 原生滚屏/选中复制体验。
> - **以 UI 为主的配置管理（`config.toml` v2）**：通过快捷键弹窗（`Ctrl+O` / `Ctrl+K` / `Ctrl+E`）完成连接、预设管理、快捷指令编辑、MCP Token 刷新与日志设置，无需手动编写配置文件。

---

## 核心特性

- **原汁原味的终端桥接（适配 Linux 等交互式命令行）**
  - 默认即进入终端桥接模式：键盘输入（方向键、`Tab`、`Ctrl+C`、`Alt` 组合键、`F1`–`F12`、UTF-8 字符）逐字节直发串口，串口接收数据实时合并刷新至 `stdout`。
  - 自动同步 Windows Terminal 标签页标题（如 `zero-serial · COM5 @ 921600`）。
  - Windows 下进入 raw 模式自动临时关闭中文输入法（退出恢复），并在弹出/关闭窗口时自动与 Windows Terminal 交接前台键盘焦点。
- **快捷键触发独立弹窗 UI（基于 `eframe` / `egui`）**
  - 按需弹出且置顶居中显示于最前台，关闭或操作完成后自动退出并将键盘焦点交还 Windows Terminal（每次触发独立窗口，避免反复显隐白屏卡顿）：
    - **`Ctrl+O` — 连接窗口**：扫描可用 COM/TTY 串口、选择已保存预设或配置波特率/数据位/校验/停止位/流控/换行符，连接成功后自动关闭返回终端。
    - **`Ctrl+E` — 快捷指令窗口**：支持搜索与分组过滤、`↑`/`↓` 选择、`Enter` 立即发送并自动关闭返回终端。
    - **`Ctrl+K` — 设置窗口**：四标签页结构——**串口预设（Serial Profiles）**、**快捷指令（Quick Commands）**、**MCP 与服务（MCP & Service）**、**日志与终端集成（Logs & Windows Terminal）**。
    - **中英文切换**：默认简体中文，任意弹窗右上角或设置页支持一键切换 `中文 / EN`。
- **内置 AI Agent MCP 服务**
  - 默认暴露基于 Bearer Token 鉴权的 HTTP JSON-RPC `/mcp` 服务（`http://127.0.0.1:18899/mcp`）。
  - 在 `Ctrl+K` → **MCP & Service** 中可直接查看接口地址、显示/隐藏 Token、复制 `mcpServers` 客户端 JSON，并支持**实时刷新 Token（无需重启立即生效）**。
- **UI 管理的 v2 配置文件（`config.toml`）**
  - 在设置弹窗保存后立即写入 `config.toml` 并同步至内存，MCP 工具无需重启即可读取最新预设与快捷指令。
  - 加载旧版扁平 v1 `config.toml` 时自动平滑迁移为 v2 结构。

---

## 快速开始

### 1. 启动终端桥接（默认模式）

```powershell
# 启动终端桥接 + 预热弹窗 UI + 内置 MCP 服务
zero-serial

# 或启动时直接连接指定串口或预设
zero-serial bridge --port COM5 --baudrate 921600
zero-serial bridge --profile linux-uart
```

### 2. 终端桥接快捷键

所有快捷键均已避开 Windows Terminal 默认热键（如 `Ctrl+Shift+P`、`Ctrl+T`、`Ctrl+D`）：

| 快捷键 | 功能 |
| --- | --- |
| `Ctrl+O` | 弹出**连接窗口**（扫描串口、选择预设、连接/断开） |
| `Ctrl+K` | 弹出**设置窗口**（串口预设、快捷指令、MCP 与服务、日志、Windows Terminal 集成） |
| `Ctrl+E` | 弹出**快捷指令窗口**（`↑`/`↓` 选择，`Enter` 发送并自动关闭） |
| `Ctrl+U` | 切换本地回显 |
| `Ctrl+\` | 退出程序 |
| 其他按键 | 逐字符直接透传发送至串口 |

任意弹窗按 **`Esc`** 即可关闭并立即把焦点交还给 Windows Terminal。

### 3. 集成到 Windows Terminal

一键将 **"Zero Serial"** 配置写入 Windows Terminal `settings.json`：

```powershell
# 预览生成的 Profile JSON
zero-serial wt-profile

# 自动写入/更新到 Windows Terminal settings.json（自动创建 .bak 备份）
zero-serial wt-profile --install
```

也可以直接在 **`Ctrl+K` → Logs & Windows Terminal** 页面点击按钮一键安装。

---

## AI Agent MCP 接入

默认启用 MCP 时，`zero-serial` 会在以下地址提供 HTTP JSON-RPC 服务（支持 `initialize`、`ping`、`tools/list`、`tools/call`）：

```
http://127.0.0.1:18899/mcp
```

客户端配置示例（可在 `Ctrl+K` → **MCP & Service** 直接复制实时配置）：

```json
{
  "mcpServers": {
    "zero-serial": {
      "type": "http",
      "url": "http://127.0.0.1:18899/mcp",
      "headers": {
        "Authorization": "Bearer <token>"
      }
    }
  }
}
```

### 提供的 MCP 工具

| 工具名 | 说明 |
| --- | --- |
| `list_ports` | 枚举可用串口及 USB 硬件信息 |
| `list_sessions` | 列出活动串口会话 |
| `get_status` | 查询会话状态与计数（`rx_total`、`tx_total`、`rx_dropped`、`log_dropped`） |
| `connect` | 按已保存 `profile` 或指定串口参数建立连接 |
| `disconnect` | 断开指定串口会话 |
| `send` | 发送 UTF-8 文本或十六进制字节（`hex_mode=true`） |
| `read` | 基于游标从 RX 环形缓冲区有界读取（返回 `cursor`、`available_cursor`、`available_from`、`gap`、`truncated`） |
| `list_quick_cmds` | 获取 UI 中配置的快捷指令列表 |
| `run_quick_cmd` | 按名称执行已配置的快捷指令 |
| `log_path` | 返回会话对应的二进制 `.zstlog` 抓包文件路径 |
| `read_log_tail` | 刷盘并读取二进制抓包日志末尾记录 |
| `save_log` | 刷盘并返回或复制二进制抓包文件 |

---

## 配置文件格式（v2）

配置文件位于系统配置目录下的 `config.toml`（Windows 下默认为 `%APPDATA%\Zero\zero-serial\config\config.toml`），同目录下生成运行时发现文件 `session.json`。

日常使用通过 `Ctrl+K` 弹窗管理即可；完整 v2 结构（`[service]`、`[serial]`、`[ui]`、`[[profiles]]`、`[[quick_commands]]`）可参考 [config.example.toml](config.example.toml)。

若从旧版 Python `zero-serial-term` 迁移，可执行 `zero-serial import-python`（或在 `Ctrl+K` → **日志与 Windows Terminal** 中点击一键导入按钮）自动导入预设、快捷指令与 MCP 配置。

---

## 其他命令行模式

```powershell
# 手动弹出指定面板（连接已运行的实例）
zero-serial ui --panel connect
zero-serial ui --panel quick_cmds
zero-serial ui --panel settings

# 无头后台服务模式（仅 IPC + MCP）
zero-serial serve --port COM5 --baudrate 921600

# 脚本化 CLI 操作
zero-serial list-ports
zero-serial list-sessions
zero-serial connect --port COM5 --baudrate 115200
zero-serial status
zero-serial send --data "AT\r\n"
zero-serial send --data "01 03 00 00" --hex
zero-serial read --cursor 0 --max-bytes 65536
zero-serial terminal --session local
zero-serial disconnect --session local
```

---

## 编译与测试

需要安装稳定版 Rust 工具链（`rustc` + `cargo`）：

```powershell
cargo test
cargo build --release
```

在未安装 Visual Studio Build Tools 的 Windows 环境中，可使用 `x86_64-pc-windows-gnullvm` 目标配合 `rust-lld` 完成原生编译；若本地网络无法直连 crates.io，可配合仓库内的 `scripts/jump_crates_proxy.py` 与 `.cargo/config.toml` 使用。
