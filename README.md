# zero-serial

![Version](https://img.shields.io/badge/version-v0.1.0-0078D4?style=flat-square)
![Rust](https://img.shields.io/badge/rust-2021-DEA584?style=flat-square&logo=rust&logoColor=white)
![Platform](https://img.shields.io/badge/platform-Windows%20%7C%20Linux%20%7C%20macOS-4B5563?style=flat-square)
![MCP](https://img.shields.io/badge/MCP-HTTP%20JSON--RPC-10B981?style=flat-square)
![License](https://img.shields.io/badge/license-MIT-blue?style=flat-square)

[English](README.md) | [简体中文](README.zh-CN.md)

A **raw terminal-bridge serial console** built in Rust for **Windows Terminal**, Linux/macOS terminals, and **AI agents via MCP**, featuring **shortcut-triggered native popup UI windows** for connection, settings, and quick commands.

> Migrated and redesigned from `zero-serial-term` (Python):
> - **Pure Terminal Bridge (No TUI / No Alternate Screen)**: Serial RX writes directly to `stdout` and keyboard input goes byte-for-byte in raw mode—ANSI colors, `vim`, `htop`, Linux shells, U-Boot, and Windows Terminal native scrollback/copy-paste work untouched.
> - **UI-First Configuration (`config.toml` v2)**: Manage Serial Profiles, Quick Commands, MCP settings, Logging, and Windows Terminal integration from popup dialogs (`Ctrl+O` / `Ctrl+K` / `Ctrl+E`) without manually editing config files.

---

## Highlights

- **Pure Terminal Bridge for Interactive Shells**
  - Designed primarily for Linux/RTOS/U-Boot interactive serial consoles inside **Windows Terminal**.
  - Raw stdin keystrokes (including arrows, `Tab`, `Ctrl+C`, `Alt` combinations, `F1`–`F12`) go straight to the serial port; device output flows directly to terminal `stdout`.
  - Dynamic Windows Terminal tab title updates (`zero-serial · COM5 @ 921600`).
  - Automatic Windows IME suspension while in raw bridge mode and seamless foreground focus handoff between Windows Terminal and popup dialogs.
- **Shortcut-Triggered Native Popup UI (`eframe` / `egui`)**
  - Opens on demand as an always-on-top foreground popup centered on screen, and exits cleanly when closed (`Esc`, connect, or quick-command send) to return focus to Windows Terminal:
    - **`Ctrl+O` — Connect Popup**: Scan COM/TTY ports, select saved profiles or configure baudrate/data bits/parity/stop bits/flow control/newline, connect/disconnect (auto-closes on connect).
    - **`Ctrl+E` — Quick Commands Popup**: Filter/group search, `↑`/`↓` select, `Enter` sends to serial and auto-closes back to the terminal.
    - **`Ctrl+K` — Settings Popup**: Tabbed UI for **Serial Profiles**, **Quick Commands**, **MCP & Service**, and **Logs & Windows Terminal**.
    - **Bilingual UI (简体中文 / English)**: Switch language with one click (`EN` / `中文` button in any popup header or inside Settings).
- **Built-in HTTP MCP Server for AI Agents**
  - Authenticated `/mcp` endpoint (`http://127.0.0.1:18899/mcp` by default).
  - View the live endpoint, Bearer token (masked/reveal), ready-to-copy `mcpServers` JSON snippet, and **Refresh Token (Live)** (takes effect immediately without restart) in `Ctrl+K` → **MCP & Service**.
- **UI-Managed v2 Configuration (`config.toml`)**
  - Profiles, quick commands, MCP settings, logging, and UI preferences are edited in `Ctrl+K` and auto-saved to `config.toml`, immediately visible to MCP tools.
  - Legacy v1 flat `config.toml` files are migrated automatically on load.

---

## Quick Start

### 1. Start the Terminal Bridge (Default)

```powershell
# Start raw terminal bridge + pre-warmed popup UI + built-in MCP server
zero-serial

# Or connect a port / saved profile immediately on startup
zero-serial bridge --port COM5 --baudrate 921600
zero-serial bridge --profile linux-uart
```

### 2. Terminal Bridge Hotkeys

All hotkeys avoid Windows Terminal default bindings (`Ctrl+Shift+P`, `Ctrl+T`, `Ctrl+D`, etc.):

| Shortcut | Action |
| --- | --- |
| `Ctrl+O` | Pop up **Connect** window (port scan, profile picker, connect/disconnect) |
| `Ctrl+K` | Pop up **Settings** window (Profiles, Quick Commands, MCP, Logs, Windows Terminal) |
| `Ctrl+E` | Pop up **Quick Commands** window (`↑`/`↓` select, `Enter` send & close) |
| `Ctrl+U` | Toggle local echo |
| `Ctrl+\` | Quit |
| Any other key | Sent directly to serial port (raw byte-for-byte) |

Inside any popup window, press **`Esc`** to close and return keyboard focus immediately to Windows Terminal.

### 3. Integrate with Windows Terminal

Import the base **"Zero Serial"** launcher and **every saved serial preset (`[[profiles]]`)** into Windows Terminal `settings.json` so you can open any serial connection directly from the Windows Terminal dropdown menu:

```powershell
# Preview generated launcher + preset profiles JSON
zero-serial wt-profile

# Install or sync launcher + all serial presets into Windows Terminal settings.json (creates settings.json.bak)
zero-serial wt-profile --install
```

You can also click **"Import Serial Presets to Windows Terminal"** inside **`Ctrl+K` → Serial Profiles** or **`Ctrl+K` → Logs & Windows Terminal**.

### 4. Session Logging (Plain Text / Binary / Both)

In **`Ctrl+K` → Logs & Windows Terminal** (or `[service]` in `config.toml`), choose how session logs are recorded:
- **`text` (`.log`)**: Records **only the characters actually displayed in the terminal** (streaming UTF-8 + strips ANSI/VT escape sequences and C0/C1 control codes), with **optional per-line local timestamps** (`[YYYY-MM-DD HH:MM:SS.mmm] `).
- **`binary` (`.zstlog`)**: Raw lossless packet capture with RX/TX direction and microsecond timestamps.
- **`both`**: Writes both `.log` and `.zstlog` simultaneously.

---

## MCP for AI Agents

When MCP is enabled (default), `zero-serial` exposes HTTP JSON-RPC (`initialize`, `ping`, `tools/list`, `tools/call`) at:

```
http://127.0.0.1:18899/mcp
```

Client configuration example (also generated live in `Ctrl+K` → **MCP & Service**):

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

### Available MCP Tools

| Tool | Description |
| --- | --- |
| `list_ports` | Enumerate available serial ports and USB hardware metadata |
| `list_sessions` | List active serial sessions |
| `get_status` | Get session state and counters (`rx_total`, `tx_total`, `rx_dropped`, `log_dropped`) |
| `connect` | Open a serial session by saved `profile` or explicit port parameters |
| `disconnect` | Close a serial session |
| `send` | Send UTF-8 text or hexadecimal bytes (`hex_mode=true`) |
| `read` | Cursor-based bounded read from the RX ring (`cursor`, `available_cursor`, `available_from`, `gap`, `truncated`) |
| `list_quick_cmds` | List UI-configured quick commands |
| `run_quick_cmd` | Execute a configured quick command by name |
| `log_path` | Return the active session log file path (`.log` or `.zstlog`) |
| `read_log_tail` | Flush and read bounded tail records/lines from `.log` or `.zstlog` |
| `save_log` | Flush and return or copy the active log file |

---

## Configuration Format (v2)

`config.toml` lives in the platform configuration directory (on Windows: `%APPDATA%\Zero\zero-serial\config\config.toml`) alongside runtime discovery `session.json`.

Normal configuration is done through the `Ctrl+K` Settings popup; see [config.example.toml](config.example.toml) for the full v2 TOML schema (`[service]`, `[serial]`, `[ui]`, `[[profiles]]`, `[[quick_commands]]`).

If you are migrating from the legacy Python `zero-serial-term`, run `zero-serial import-python` (or use the import button in `Ctrl+K` → **Logs & Windows Terminal**) to import your profiles, quick commands, and MCP settings.

---

## Other CLI Modes

```powershell
# Show current version
zero-serial --version

# Open a popup window manually against a running instance
zero-serial ui --panel connect
zero-serial ui --panel quick_cmds
zero-serial ui --panel settings

# Run headless daemon (IPC + MCP only)
zero-serial serve --port COM5 --baudrate 921600

# Inspect or clean up leftover processes / release a held serial port
zero-serial cleanup --list
zero-serial cleanup --port COM10
zero-serial cleanup --all

# Scriptable CLI operations against a running service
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

## Build

Requires a stable Rust toolchain (`rustc` + `cargo`):

```powershell
cargo test
cargo build --release
```

On Windows without MSVC Build Tools, compile with `x86_64-pc-windows-gnullvm` and `rust-lld`. If the local TLS stack cannot reach crates.io directly, use `scripts/jump_crates_proxy.py` with `.cargo/config.toml`.
