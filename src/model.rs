use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub const DEFAULT_SESSION: &str = "local";

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ParityConfig {
    None,
    Even,
    Odd,
}

impl Default for ParityConfig {
    fn default() -> Self {
        Self::None
    }
}

impl ParityConfig {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Even => "even",
            Self::Odd => "odd",
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum FlowControlConfig {
    None,
    Software,
    Hardware,
}

impl Default for FlowControlConfig {
    fn default() -> Self {
        Self::None
    }
}

impl FlowControlConfig {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Software => "software",
            Self::Hardware => "hardware",
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum LogFormat {
    #[default]
    Binary,
    Text,
    Both,
}

impl LogFormat {
    pub fn label(&self, lang: UiLanguage) -> &'static str {
        match (self, lang) {
            (Self::Binary, UiLanguage::ZhCn) => "二进制抓包 (.zstlog)",
            (Self::Binary, UiLanguage::En) => "Binary Capture (.zstlog)",
            (Self::Text, UiLanguage::ZhCn) => "纯文本终端日志 (.log)",
            (Self::Text, UiLanguage::En) => "Plain Text Terminal Log (.log)",
            (Self::Both, UiLanguage::ZhCn) => "同时保存 (.log + .zstlog)",
            (Self::Both, UiLanguage::En) => "Both (.log + .zstlog)",
        }
    }

    pub fn includes_binary(&self) -> bool {
        matches!(self, Self::Binary | Self::Both)
    }

    pub fn includes_text(&self) -> bool {
        matches!(self, Self::Text | Self::Both)
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UiTheme {
    WinUiDark,
    WinUiLight,
    TokyoNight,
}

impl Default for UiTheme {
    fn default() -> Self {
        Self::WinUiDark
    }
}

impl UiTheme {
    pub fn label(&self) -> &'static str {
        match self {
            Self::WinUiDark => "WinUI Dark",
            Self::WinUiLight => "WinUI Light",
            Self::TokyoNight => "Tokyo Night",
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UiLanguage {
    ZhCn,
    En,
}

impl Default for UiLanguage {
    fn default() -> Self {
        Self::ZhCn
    }
}

impl UiLanguage {
    pub fn label(&self) -> &'static str {
        match self {
            Self::ZhCn => "简体中文",
            Self::En => "English",
        }
    }

    pub fn toggle(&self) -> Self {
        match self {
            Self::ZhCn => Self::En,
            Self::En => Self::ZhCn,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SerialProfile {
    pub name: String,
    pub port: String,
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
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub highlight_preset: Option<String>,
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

impl Default for SerialProfile {
    fn default() -> Self {
        Self {
            name: "manual".to_string(),
            port: String::new(),
            baudrate: default_baudrate(),
            bytesize: default_bytesize(),
            parity: ParityConfig::None,
            stopbits: default_stopbits(),
            flowcontrol: FlowControlConfig::None,
            encoding: default_encoding(),
            newline: default_newline(),
            note: String::new(),
            highlight_preset: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HighlightRule {
    pub pattern: String,
    #[serde(default)]
    pub is_regex: bool,
    #[serde(default)]
    pub case_sensitive: bool,
    #[serde(default = "default_highlight_fg")]
    pub fg_color: String,
    #[serde(default)]
    pub bg_color: String,
    #[serde(default = "default_highlight_true")]
    pub bold: bool,
    #[serde(default = "default_highlight_true")]
    pub enabled: bool,
}

fn default_highlight_fg() -> String {
    "#FF5C5C".to_string()
}

fn default_highlight_true() -> bool {
    true
}

impl Default for HighlightRule {
    fn default() -> Self {
        Self {
            pattern: String::new(),
            is_regex: false,
            case_sensitive: false,
            fg_color: default_highlight_fg(),
            bg_color: String::new(),
            bold: true,
            enabled: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HighlightPreset {
    pub name: String,
    #[serde(default)]
    pub rules: Vec<HighlightRule>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct QuickCommand {
    pub name: String,
    pub data: String,
    #[serde(default)]
    pub hex_mode: bool,
    #[serde(default)]
    pub newline: String,
    #[serde(default)]
    pub line_delay_ms: u64,
    #[serde(default)]
    pub group: String,
    #[serde(default)]
    pub note: String,
}

impl Default for QuickCommand {
    fn default() -> Self {
        Self {
            name: String::new(),
            data: String::new(),
            hex_mode: false,
            newline: "\r\n".to_string(),
            line_delay_ms: 0,
            group: String::new(),
            note: String::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PortInfo {
    pub port: String,
    pub description: String,
    pub hardware_id: String,
    pub vid: Option<u16>,
    pub pid: Option<u16>,
    pub serial_number: Option<String>,
    pub manufacturer: Option<String>,
    pub product: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionStatus {
    pub session: String,
    pub state: String,
    pub port: Option<String>,
    pub baudrate: Option<u32>,
    pub rx_total: u64,
    pub tx_total: u64,
    pub rx_available_from: u64,
    pub rx_dropped: u64,
    pub log_dropped: u64,
    pub started_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReadResult {
    pub cursor: u64,
    pub available_cursor: u64,
    pub available_from: u64,
    pub bytes: usize,
    pub text: String,
    pub hex: String,
    pub gap: bool,
    pub truncated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IpcEndpoint {
    pub host: String,
    pub port: u16,
    pub token: String,
}

impl IpcEndpoint {
    pub fn address(&self) -> String {
        format_host_port(&self.host, self.port)
    }
}

pub fn format_host_port(host: &str, port: u16) -> String {
    if host.contains(':') && !host.starts_with('[') {
        format!("[{}]:{}", host, port)
    } else {
        format!("{}:{}", host, port)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeInfo {
    pub pid: u32,
    pub ipc: IpcEndpoint,
    pub mcp_endpoint: String,
    #[serde(default = "default_true")]
    pub mcp_enabled: bool,
    pub started_at: String,
    pub config_dir: PathBuf,
}

fn default_true() -> bool {
    true
}
