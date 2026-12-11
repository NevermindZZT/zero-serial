use crate::highlight::{default_highlight_presets, validate_rule};
use crate::model::{
    FlowControlConfig, HighlightPreset, HighlightRule, LogFormat, ParityConfig, QuickCommand,
    SerialProfile, UiLanguage, UiTheme,
};
use anyhow::{bail, Context, Result};
use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

pub const CONFIG_VERSION: u32 = 2;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ServiceConfig {
    #[serde(default = "default_ipc_bind")]
    pub ipc_bind: String,
    #[serde(default = "default_mcp_bind")]
    pub mcp_bind: String,
    #[serde(default = "default_true")]
    pub mcp_enabled: bool,
    #[serde(default)]
    pub mcp_token: Option<String>,
    #[serde(default = "default_rx_capacity")]
    pub rx_capacity: usize,
    #[serde(default = "default_tx_queue")]
    pub tx_queue: usize,
    #[serde(default = "default_max_read_bytes")]
    pub max_read_bytes: usize,
    #[serde(default = "default_true")]
    pub logging_enabled: bool,
    #[serde(default)]
    pub log_format: LogFormat,
    #[serde(default = "default_true")]
    pub log_timestamp: bool,
    #[serde(default = "default_true")]
    pub auto_cleanup_orphans: bool,
    #[serde(default = "default_true")]
    pub auto_release_port_conflict: bool,
    #[serde(default = "default_log_dir")]
    pub log_dir: Option<PathBuf>,
}

impl Default for ServiceConfig {
    fn default() -> Self {
        Self {
            ipc_bind: default_ipc_bind(),
            mcp_bind: default_mcp_bind(),
            mcp_enabled: true,
            mcp_token: None,
            rx_capacity: default_rx_capacity(),
            tx_queue: default_tx_queue(),
            max_read_bytes: default_max_read_bytes(),
            logging_enabled: true,
            log_format: LogFormat::default(),
            log_timestamp: true,
            auto_cleanup_orphans: true,
            auto_release_port_conflict: true,
            log_dir: default_log_dir(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SerialDefaults {
    #[serde(default)]
    pub default_profile: Option<String>,
    #[serde(default)]
    pub auto_connect: bool,
    #[serde(default = "default_baudrate")]
    pub baudrate: u32,
    #[serde(default = "default_bytesize")]
    pub bytesize: u8,
    #[serde(default)]
    pub parity: ParityConfig,
    #[serde(default = "default_stopbits")]
    pub stopbits: f32,
    #[serde(default)]
    pub flowcontrol: FlowControlConfig,
    #[serde(default = "default_encoding")]
    pub encoding: String,
    #[serde(default = "default_newline")]
    pub newline: String,
}

impl Default for SerialDefaults {
    fn default() -> Self {
        Self {
            default_profile: None,
            auto_connect: false,
            baudrate: default_baudrate(),
            bytesize: default_bytesize(),
            parity: ParityConfig::None,
            stopbits: default_stopbits(),
            flowcontrol: FlowControlConfig::None,
            encoding: default_encoding(),
            newline: default_newline(),
        }
    }
}

impl SerialDefaults {
    pub fn to_profile(&self, name: &str, port: String) -> SerialProfile {
        SerialProfile {
            name: name.to_string(),
            port,
            baudrate: self.baudrate,
            bytesize: self.bytesize,
            parity: self.parity,
            stopbits: self.stopbits,
            flowcontrol: self.flowcontrol,
            encoding: self.encoding.clone(),
            newline: self.newline.clone(),
            note: String::new(),
            highlight_preset: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UiConfig {
    #[serde(default)]
    pub language: UiLanguage,
    #[serde(default)]
    pub theme: UiTheme,
    #[serde(default)]
    pub local_echo: bool,
    #[serde(default = "default_true")]
    pub auto_hide_on_connect: bool,
    #[serde(default = "default_true")]
    pub auto_hide_on_quick_cmd: bool,
    #[serde(default)]
    pub quick_cmds_compact: bool,
}

impl Default for UiConfig {
    fn default() -> Self {
        Self {
            language: UiLanguage::ZhCn,
            theme: UiTheme::WinUiDark,
            local_echo: false,
            auto_hide_on_connect: true,
            auto_hide_on_quick_cmd: true,
            quick_cmds_compact: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Config {
    #[serde(default = "default_config_version")]
    pub version: u32,
    #[serde(default)]
    pub service: ServiceConfig,
    #[serde(default)]
    pub serial: SerialDefaults,
    #[serde(default)]
    pub ui: UiConfig,
    #[serde(default)]
    pub profiles: Vec<SerialProfile>,
    #[serde(default)]
    pub quick_commands: Vec<QuickCommand>,
    #[serde(default = "default_highlight_presets")]
    pub highlight_presets: Vec<HighlightPreset>,
}

/// Legacy v1 flat configuration format kept for automatic migration.
#[derive(Debug, Clone, Deserialize)]
struct LegacyConfigV1 {
    #[serde(default = "default_ipc_bind")]
    ipc_bind: String,
    #[serde(default = "default_mcp_bind")]
    mcp_bind: String,
    #[serde(default)]
    mcp_token: Option<String>,
    #[serde(default = "default_rx_capacity")]
    rx_capacity: usize,
    #[serde(default = "default_tx_queue")]
    tx_queue: usize,
    #[serde(default)]
    log_dir: Option<PathBuf>,
    #[serde(default = "default_max_read_bytes")]
    max_read_bytes: usize,
    #[serde(default)]
    profiles: Vec<SerialProfile>,
    #[serde(default)]
    quick_commands: Vec<QuickCommand>,
}

fn default_config_version() -> u32 {
    CONFIG_VERSION
}

fn default_ipc_bind() -> String {
    "127.0.0.1:18900".to_string()
}

fn default_mcp_bind() -> String {
    "127.0.0.1:18899".to_string()
}

fn default_rx_capacity() -> usize {
    8 * 1024 * 1024
}

fn default_tx_queue() -> usize {
    256
}

fn default_max_read_bytes() -> usize {
    64 * 1024
}

fn default_log_dir() -> Option<PathBuf> {
    Some(config_dir().join("logs"))
}

fn default_baudrate() -> u32 {
    115_200
}

fn default_bytesize() -> u8 {
    8
}

fn default_stopbits() -> f32 {
    1.0
}

fn default_encoding() -> String {
    "utf-8".to_string()
}

fn default_newline() -> String {
    "\r\n".to_string()
}

fn default_true() -> bool {
    true
}

impl Default for Config {
    fn default() -> Self {
        Self {
            version: CONFIG_VERSION,
            service: ServiceConfig::default(),
            serial: SerialDefaults::default(),
            ui: UiConfig::default(),
            profiles: Vec::new(),
            quick_commands: Vec::new(),
            highlight_presets: default_highlight_presets(),
        }
    }
}

pub fn config_dir() -> PathBuf {
    ProjectDirs::from("com", "Zero", "zero-serial")
        .map(|dirs| dirs.config_dir().to_path_buf())
        .unwrap_or_else(|| std::env::temp_dir().join("zero-serial"))
}

pub fn config_path() -> PathBuf {
    config_dir().join("config.toml")
}

pub fn runtime_path() -> PathBuf {
    config_dir().join("session.json")
}

impl Config {
    pub fn load() -> Result<Self> {
        Self::load_from(&config_path())
    }

    pub fn load_from(path: &Path) -> Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let text =
            fs::read_to_string(path).with_context(|| format!("read config {}", path.display()))?;
        Self::from_toml_str(&text).with_context(|| format!("parse config {}", path.display()))
    }

    pub fn from_toml_str(text: &str) -> Result<Self> {
        let value: toml::Value = toml::from_str(text)?;
        let Some(table) = value.as_table() else {
            bail!("config root must be a TOML table");
        };

        let is_legacy = !table.contains_key("service")
            && !table.contains_key("version")
            && (table.contains_key("ipc_bind")
                || table.contains_key("mcp_bind")
                || table.contains_key("rx_capacity")
                || table.contains_key("tx_queue")
                || table.contains_key("max_read_bytes")
                || table.contains_key("log_dir")
                || table.contains_key("mcp_token"));

        let mut config = if is_legacy {
            let legacy: LegacyConfigV1 = toml::from_str(text)?;
            Config {
                version: CONFIG_VERSION,
                service: ServiceConfig {
                    ipc_bind: legacy.ipc_bind,
                    mcp_bind: legacy.mcp_bind,
                    mcp_enabled: true,
                    mcp_token: legacy.mcp_token,
                    rx_capacity: legacy.rx_capacity,
                    tx_queue: legacy.tx_queue,
                    max_read_bytes: legacy.max_read_bytes,
                    logging_enabled: true,
                    log_format: LogFormat::default(),
                    log_timestamp: true,
                    auto_cleanup_orphans: true,
                    auto_release_port_conflict: true,
                    log_dir: legacy.log_dir.or_else(default_log_dir),
                },
                serial: SerialDefaults::default(),
                ui: UiConfig::default(),
                profiles: legacy.profiles,
                quick_commands: legacy.quick_commands,
                highlight_presets: default_highlight_presets(),
            }
        } else {
            let mut config: Config = toml::from_str(text)?;
            config.version = CONFIG_VERSION;
            config
        };

        if config.service.log_dir.is_none() {
            config.service.log_dir = default_log_dir();
        }
        config.normalize();
        Ok(config)
    }

    pub fn normalize(&mut self) {
        self.version = CONFIG_VERSION;
        self.service.rx_capacity = self.service.rx_capacity.max(1024);
        self.service.tx_queue = self.service.tx_queue.max(1);
        self.service.max_read_bytes = self.service.max_read_bytes.max(64);
        if !matches!(self.serial.bytesize, 5..=8) {
            self.serial.bytesize = 8;
        }
        if self.serial.baudrate == 0 {
            self.serial.baudrate = 115_200;
        }
        if (self.serial.stopbits - 1.0).abs() > f32::EPSILON
            && (self.serial.stopbits - 2.0).abs() > f32::EPSILON
        {
            self.serial.stopbits = 1.0;
        }
        if self
            .service
            .mcp_token
            .as_deref()
            .is_some_and(|t| t.trim().is_empty())
        {
            self.service.mcp_token = None;
        }
        for profile in &mut self.profiles {
            profile.highlight_preset = profile
                .highlight_preset
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from);
        }
        for preset in &mut self.highlight_presets {
            preset.name = preset.name.trim().to_string();
        }
    }

    pub fn highlight_preset(&self, name: &str) -> Option<HighlightPreset> {
        self.highlight_presets
            .iter()
            .find(|p| p.name == name)
            .cloned()
    }

    pub fn resolve_highlight_rules(&self, preset_name: Option<&str>) -> Option<Vec<HighlightRule>> {
        let name = preset_name?.trim();
        if name.is_empty() {
            return None;
        }
        self.highlight_preset(name).map(|preset| preset.rules)
    }

    pub fn validate_highlights(&self) -> Result<()> {
        for preset in &self.highlight_presets {
            if preset.name.trim().is_empty() {
                bail!("highlight preset name cannot be empty");
            }
            for rule in &preset.rules {
                validate_rule(rule)
                    .with_context(|| format!("highlight preset '{}'", preset.name))?;
            }
        }
        Ok(())
    }

    pub fn save(&self) -> Result<()> {
        self.save_to(&config_path())
    }

    pub fn save_to(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut copy = self.clone();
        copy.normalize();
        let text = toml::to_string_pretty(&copy)?;
        fs::write(path, text).with_context(|| format!("write config {}", path.display()))?;
        Ok(())
    }

    pub fn effective_log_dir(&self) -> Option<PathBuf> {
        if !self.service.logging_enabled {
            return None;
        }
        self.service.log_dir.clone().or_else(default_log_dir)
    }

    pub fn profile(&self, name: &str) -> Option<SerialProfile> {
        self.profiles.iter().find(|p| p.name == name).cloned()
    }

    pub fn upsert_profile(&mut self, profile: SerialProfile) -> Result<()> {
        let trimmed = profile.name.trim().to_string();
        if trimmed.is_empty() {
            bail!("profile name cannot be empty");
        }
        if profile.port.trim().is_empty() {
            bail!("serial port cannot be empty");
        }
        let mut normalized = profile;
        normalized.name = trimmed;
        normalized.port = normalized.port.trim().to_string();
        if let Some(existing) = self.profiles.iter_mut().find(|p| p.name == normalized.name) {
            *existing = normalized;
        } else {
            self.profiles.push(normalized);
        }
        Ok(())
    }

    pub fn delete_profile(&mut self, name: &str) -> bool {
        let before = self.profiles.len();
        self.profiles.retain(|p| p.name != name);
        if self.serial.default_profile.as_deref() == Some(name) {
            self.serial.default_profile = None;
        }
        self.profiles.len() != before
    }

    pub fn quick_command(&self, name: &str) -> Option<QuickCommand> {
        self.quick_commands.iter().find(|c| c.name == name).cloned()
    }

    pub fn upsert_quick_command(&mut self, cmd: QuickCommand) -> Result<()> {
        let trimmed = cmd.name.trim().to_string();
        if trimmed.is_empty() {
            bail!("quick command name cannot be empty");
        }
        let mut normalized = cmd;
        normalized.name = trimmed;
        normalized.group = normalized.group.trim().to_string();
        if let Some(existing) = self
            .quick_commands
            .iter_mut()
            .find(|c| c.name == normalized.name)
        {
            *existing = normalized;
        } else {
            self.quick_commands.push(normalized);
        }
        Ok(())
    }

    pub fn delete_quick_command(&mut self, name: &str) -> bool {
        let before = self.quick_commands.len();
        self.quick_commands.retain(|c| c.name != name);
        self.quick_commands.len() != before
    }

    pub fn move_quick_command(&mut self, index: usize, delta: isize) -> bool {
        if index >= self.quick_commands.len() {
            return false;
        }
        let target = index as isize + delta;
        if target < 0 || target as usize >= self.quick_commands.len() {
            return false;
        }
        self.quick_commands.swap(index, target as usize);
        true
    }

    pub fn ensure_dirs(&self) -> Result<()> {
        fs::create_dir_all(config_dir())?;
        if let Some(dir) = self.effective_log_dir() {
            fs::create_dir_all(dir)?;
        }
        Ok(())
    }

    pub fn import_python_config_from(&mut self, path: &Path) -> Result<ImportSummary> {
        let text = fs::read_to_string(path)
            .with_context(|| format!("read python config {}", path.display()))?;
        self.import_python_toml_str(&text)
            .with_context(|| format!("parse python config {}", path.display()))
    }

    pub fn import_python_toml_str(&mut self, text: &str) -> Result<ImportSummary> {
        let py: PythonAppConfig = toml::from_str(text)?;
        let mut summary = ImportSummary::default();

        // 1. UI theme
        if let Some(ui) = py.ui {
            match ui.theme.as_deref() {
                Some("winui3-light") => self.ui.theme = UiTheme::WinUiLight,
                Some("winui3-dark") => self.ui.theme = UiTheme::WinUiDark,
                _ => {}
            }
        }

        // 2. Logging
        if let Some(log) = py.log {
            if let Some(enabled) = log.enabled {
                self.service.logging_enabled = enabled;
            }
            if let Some(dir) = log.dir {
                let trimmed = dir.trim();
                if !trimmed.is_empty() {
                    self.service.log_dir = Some(PathBuf::from(trimmed));
                }
            }
        }

        // 3. MCP
        if let Some(mcp) = py.mcp {
            if let Some(enabled) = mcp.enabled {
                self.service.mcp_enabled = enabled;
            }
            let bind = mcp
                .bind
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("127.0.0.1");
            let port = mcp.port.unwrap_or(18899);
            let formatted_bind = if bind.contains(':') && !bind.starts_with('[') {
                format!("[{bind}]:{port}")
            } else {
                format!("{bind}:{port}")
            };
            self.service.mcp_bind = formatted_bind;
            if let Some(token) = mcp.token {
                let trimmed = token.trim();
                if !trimmed.is_empty() {
                    self.service.mcp_token = Some(trimmed.to_string());
                }
            }
            summary.mcp_imported = true;
        }

        // 4. Serial defaults & profiles
        let mut default_nl = self.serial.newline.clone();
        if let Some(serial) = py.serial {
            if let Some(def) = serial.default {
                if let Some(enc) = def.encoding.filter(|s| !s.trim().is_empty()) {
                    self.serial.encoding = enc;
                }
                if let Some(nl) = def.newline {
                    self.serial.newline = nl.clone();
                    default_nl = nl;
                }
            }
            for p in serial.profiles {
                if p.port.trim().is_empty() {
                    continue;
                }
                let name = if p.name.trim().is_empty() {
                    p.port.trim().to_string()
                } else {
                    p.name.trim().to_string()
                };
                let parity = match p.parity.as_deref().map(str::to_ascii_lowercase).as_deref() {
                    Some("even") => ParityConfig::Even,
                    Some("odd") => ParityConfig::Odd,
                    _ => ParityConfig::None,
                };
                let flowcontrol = match p
                    .flowcontrol
                    .as_deref()
                    .map(str::to_ascii_lowercase)
                    .as_deref()
                {
                    Some("rtscts") | Some("hardware") => FlowControlConfig::Hardware,
                    Some("xonxoff") | Some("software") => FlowControlConfig::Software,
                    _ => FlowControlConfig::None,
                };
                let stopbits = match p.stopbits {
                    Some(v) if (v - 2.0).abs() < 0.1 => 2.0,
                    _ => 1.0,
                };
                let bytesize = p.bytesize.filter(|b| (5..=8).contains(b)).unwrap_or(8);
                let profile = SerialProfile {
                    name,
                    port: p.port.trim().to_string(),
                    baudrate: p.baudrate.filter(|&b| b > 0).unwrap_or(115_200),
                    bytesize,
                    parity,
                    stopbits,
                    flowcontrol,
                    encoding: p
                        .encoding
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(|| "utf-8".to_string()),
                    newline: p.newline.unwrap_or_else(|| default_nl.clone()),
                    note: String::new(),
                    highlight_preset: None,
                };
                self.upsert_profile(profile)?;
                summary.profiles_imported += 1;
            }
        }

        // 5. Quick commands
        for q in py.quick_cmds {
            let name = q.name.trim();
            if name.is_empty() {
                continue;
            }
            let hex_mode = q.hex.unwrap_or(false);
            let (data, newline) = match q.newline {
                Some(nl) => (q.command, nl),
                None if !hex_mode => {
                    if let Some(stripped) = q.command.strip_suffix("\r\n") {
                        (stripped.to_string(), "\r\n".to_string())
                    } else if let Some(stripped) = q.command.strip_suffix('\n') {
                        (stripped.to_string(), "\n".to_string())
                    } else {
                        (q.command, default_nl.clone())
                    }
                }
                None => (q.command, String::new()),
            };
            self.upsert_quick_command(QuickCommand {
                name: name.to_string(),
                data,
                hex_mode,
                newline,
                line_delay_ms: 0,
                group: String::new(),
                note: q.note.unwrap_or_default(),
            })?;
            summary.quick_cmds_imported += 1;
        }

        self.normalize();
        Ok(summary)
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ImportSummary {
    pub profiles_imported: usize,
    pub quick_cmds_imported: usize,
    pub mcp_imported: bool,
}

pub fn default_python_config_path() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from)?;
        Some(
            local
                .join("zero-serial-term")
                .join("zero-serial-term")
                .join("config.toml"),
        )
    }
    #[cfg(not(target_os = "windows"))]
    {
        let home = std::env::var_os("HOME").map(PathBuf::from)?;
        Some(
            home.join(".config")
                .join("zero-serial-term")
                .join("config.toml"),
        )
    }
}

#[derive(Debug, Deserialize)]
struct PythonAppConfig {
    ui: Option<PythonUiConfig>,
    log: Option<PythonLogConfig>,
    mcp: Option<PythonMcpConfig>,
    serial: Option<PythonSerialSection>,
    #[serde(default)]
    quick_cmds: Vec<PythonQuickCmd>,
}

#[derive(Debug, Deserialize)]
struct PythonUiConfig {
    theme: Option<String>,
}

#[derive(Debug, Deserialize)]
struct PythonLogConfig {
    enabled: Option<bool>,
    dir: Option<String>,
}

#[derive(Debug, Deserialize)]
struct PythonMcpConfig {
    enabled: Option<bool>,
    port: Option<u16>,
    bind: Option<String>,
    token: Option<String>,
}

#[derive(Debug, Deserialize)]
struct PythonSerialSection {
    default: Option<PythonSerialDefaults>,
    #[serde(default)]
    profiles: Vec<PythonSerialProfile>,
}

#[derive(Debug, Deserialize)]
struct PythonSerialDefaults {
    encoding: Option<String>,
    newline: Option<String>,
}

#[derive(Debug, Deserialize)]
struct PythonSerialProfile {
    #[serde(default)]
    name: String,
    #[serde(default)]
    port: String,
    baudrate: Option<u32>,
    bytesize: Option<u8>,
    parity: Option<String>,
    stopbits: Option<f32>,
    flowcontrol: Option<String>,
    encoding: Option<String>,
    newline: Option<String>,
}

#[derive(Debug, Deserialize)]
struct PythonQuickCmd {
    #[serde(default)]
    name: String,
    #[serde(default)]
    command: String,
    hex: Option<bool>,
    newline: Option<String>,
    note: Option<String>,
}

#[allow(dead_code)]
pub fn ensure_parent(path: &Path) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{Config, CONFIG_VERSION};
    use crate::model::{QuickCommand, SerialProfile};

    #[test]
    fn migrates_legacy_v1_config() {
        let v1 = r#"
ipc_bind = "127.0.0.1:19900"
mcp_bind = "127.0.0.1:19899"
rx_capacity = 4194304
tx_queue = 128
max_read_bytes = 32768
log_dir = "custom_logs"

[[profiles]]
name = "esp32"
port = "COM7"
baudrate = 921600
bytesize = 8
parity = "none"
stopbits = 1.0
flowcontrol = "none"

[[quick_commands]]
name = "reset"
data = "AT+RST"
newline = "\r\n"
note = "Reset module"
"#;
        let cfg = Config::from_toml_str(v1).unwrap();
        assert_eq!(cfg.version, CONFIG_VERSION);
        assert_eq!(cfg.service.ipc_bind, "127.0.0.1:19900");
        assert_eq!(cfg.service.mcp_bind, "127.0.0.1:19899");
        assert_eq!(cfg.service.rx_capacity, 4194304);
        assert_eq!(cfg.service.tx_queue, 128);
        assert_eq!(cfg.service.max_read_bytes, 32768);
        assert_eq!(cfg.profiles.len(), 1);
        assert_eq!(cfg.profiles[0].port, "COM7");
        assert_eq!(cfg.quick_commands.len(), 1);
        assert_eq!(cfg.quick_commands[0].name, "reset");
    }

    #[test]
    fn roundtrips_v2_config_and_crud() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");

        let mut cfg = Config::default();
        assert_eq!(cfg.highlight_presets.len(), 1);
        assert_eq!(cfg.highlight_presets[0].name, "Default");
        assert!(cfg.resolve_highlight_rules(None).is_none());
        assert!(cfg.resolve_highlight_rules(Some("Default")).is_some());

        cfg.upsert_profile(SerialProfile {
            name: "board".to_string(),
            port: "COM3".to_string(),
            baudrate: 115_200,
            ..Default::default()
        })
        .unwrap();
        cfg.upsert_profile(SerialProfile {
            name: "board_hl".to_string(),
            port: "COM4".to_string(),
            baudrate: 115_200,
            highlight_preset: Some("Default".to_string()),
            ..Default::default()
        })
        .unwrap();
        cfg.upsert_quick_command(QuickCommand {
            name: "ping".to_string(),
            data: "AT".to_string(),
            hex_mode: false,
            newline: "\r\n".to_string(),
            line_delay_ms: 150,
            group: "AT".to_string(),
            note: "Ping".to_string(),
        })
        .unwrap();
        cfg.save_to(&path).unwrap();

        let loaded = Config::load_from(&path).unwrap();
        assert_eq!(loaded.version, CONFIG_VERSION);
        assert_eq!(loaded.profiles.len(), 2);
        assert_eq!(loaded.profiles[0].highlight_preset, None);
        assert_eq!(
            loaded.profiles[1].highlight_preset.as_deref(),
            Some("Default")
        );
        assert_eq!(loaded.quick_commands.len(), 1);
        assert_eq!(loaded.quick_commands[0].group, "AT");
        assert_eq!(loaded.quick_commands[0].line_delay_ms, 150);
    }

    #[test]
    fn imports_python_zero_serial_term_config() {
        let py = r#"
[ui]
theme = "winui3-dark"

[log]
enabled = true
dir = ""

[mcp]
enabled = true
port = 18899
bind = "0.0.0.0"
token = "tok_abc123"

[[serial.profiles]]
name = "COM8-debug"
port = "COM8"
baudrate = 115200
newline = "\n"

[[quick_cmds]]
name = "adb"
command = "settings put global adb_enabled 1\n"
hex = false
"#;
        let mut cfg = Config::default();
        let summary = cfg.import_python_toml_str(py).unwrap();
        assert!(summary.mcp_imported);
        assert_eq!(summary.profiles_imported, 1);
        assert_eq!(summary.quick_cmds_imported, 1);
        assert_eq!(cfg.service.mcp_bind, "0.0.0.0:18899");
        assert_eq!(cfg.service.mcp_token.as_deref(), Some("tok_abc123"));
        assert_eq!(cfg.profiles[0].name, "COM8-debug");
        assert_eq!(cfg.quick_commands[0].name, "adb");
        assert_eq!(
            cfg.quick_commands[0].data,
            "settings put global adb_enabled 1"
        );
        assert_eq!(cfg.quick_commands[0].newline, "\n");
    }
}
