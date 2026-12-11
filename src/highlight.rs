use crate::model::{HighlightPreset, HighlightRule};
use anyhow::{bail, Context, Result};
use regex_automata::meta::Regex;
use regex_automata::util::syntax::Config as SyntaxConfig;
use std::fmt::Write as _;

pub const DEFAULT_HIGHLIGHT_PRESET_NAME: &str = "Default";

/// Built-in default preset matching Error and Warning lines/tokens.
///
/// Profiles still default to `highlight_preset: None` so highlighting is opt-in per profile.
pub fn default_highlight_presets() -> Vec<HighlightPreset> {
    vec![HighlightPreset {
        name: DEFAULT_HIGHLIGHT_PRESET_NAME.to_string(),
        rules: vec![
            HighlightRule {
                pattern: r"(?-u:\b)(ERROR|ERR|FATAL|PANIC|FAIL(?:ED)?)(?-u:\b)".to_string(),
                is_regex: true,
                case_sensitive: false,
                fg_color: "#FF5C5C".to_string(),
                bg_color: String::new(),
                bold: true,
                enabled: true,
            },
            HighlightRule {
                pattern: r"(?-u:\b)(WARN(?:ING)?)(?-u:\b)".to_string(),
                is_regex: true,
                case_sensitive: false,
                fg_color: "#FFC83D".to_string(),
                bg_color: String::new(),
                bold: true,
                enabled: true,
            },
        ],
    }]
}

pub fn parse_color_rgb(spec: &str) -> Result<Option<(u8, u8, u8)>> {
    let s = spec.trim();
    if s.is_empty() {
        return Ok(None);
    }
    let named = match s.to_ascii_lowercase().as_str() {
        "red" => Some((255, 92, 92)),
        "yellow" | "amber" => Some((255, 200, 61)),
        "orange" => Some((255, 152, 64)),
        "green" => Some((108, 203, 95)),
        "cyan" => Some((86, 182, 194)),
        "blue" => Some((97, 175, 239)),
        "magenta" | "purple" => Some((198, 120, 221)),
        "white" => Some((243, 243, 243)),
        "gray" | "grey" => Some((160, 160, 160)),
        "black" => Some((24, 24, 24)),
        _ => None,
    };
    if let Some(rgb) = named {
        return Ok(Some(rgb));
    }

    let hex_str = s.strip_prefix('#').unwrap_or(s);
    if hex_str.len() != 6 || !hex_str.bytes().all(|b| b.is_ascii_hexdigit()) {
        bail!("invalid color '{spec}' (expected #RRGGBB or named color)");
    }
    let r = u8::from_str_radix(&hex_str[0..2], 16)?;
    let g = u8::from_str_radix(&hex_str[2..4], 16)?;
    let b = u8::from_str_radix(&hex_str[4..6], 16)?;
    Ok(Some((r, g, b)))
}

pub fn validate_rule(rule: &HighlightRule) -> Result<()> {
    if rule.pattern.is_empty() {
        bail!("highlight pattern cannot be empty");
    }
    parse_color_rgb(&rule.fg_color).context("foreground color")?;
    parse_color_rgb(&rule.bg_color).context("background color")?;
    let _ = build_rule_regex(rule)?;
    Ok(())
}

fn escape_regex_literal(literal: &str) -> String {
    let mut out = String::with_capacity(literal.len() + 8);
    for ch in literal.chars() {
        if matches!(
            ch,
            '\\' | '.' | '+' | '*' | '?' | '(' | ')' | '|' | '[' | ']' | '{' | '}' | '^' | '$'
        ) {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

fn build_rule_regex(rule: &HighlightRule) -> Result<Regex> {
    let raw_pattern = if rule.is_regex {
        rule.pattern.clone()
    } else {
        escape_regex_literal(&rule.pattern)
    };
    Regex::builder()
        .syntax(SyntaxConfig::new().case_insensitive(!rule.case_sensitive))
        .build(&raw_pattern)
        .with_context(|| format!("invalid highlight pattern '{}'", rule.pattern))
}

fn build_sgr_prefix(rule: &HighlightRule) -> Result<Vec<u8>> {
    let fg = parse_color_rgb(&rule.fg_color)?;
    let bg = parse_color_rgb(&rule.bg_color)?;
    if !rule.bold && fg.is_none() && bg.is_none() {
        return Ok(Vec::new());
    }
    let mut seq = String::from("\x1b[");
    let mut first = true;
    let mut push_part = |part: &str| {
        if !first {
            seq.push(';');
        }
        seq.push_str(part);
        first = false;
    };
    if rule.bold {
        push_part("1");
    }
    if let Some((r, g, b)) = fg {
        let mut buf = String::new();
        let _ = write!(buf, "38;2;{r};{g};{b}");
        push_part(&buf);
    }
    if let Some((r, g, b)) = bg {
        let mut buf = String::new();
        let _ = write!(buf, "48;2;{r};{g};{b}");
        push_part(&buf);
    }
    seq.push('m');
    Ok(seq.into_bytes())
}

#[derive(Debug, Clone)]
struct CompiledRule {
    matcher: Regex,
    prefix: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct CompiledHighlighter {
    rules: Vec<CompiledRule>,
}

impl CompiledHighlighter {
    pub fn compile(rules: &[HighlightRule]) -> Result<Self> {
        let mut compiled = Vec::new();
        for rule in rules {
            if !rule.enabled || rule.pattern.is_empty() {
                continue;
            }
            let prefix = build_sgr_prefix(rule)?;
            if prefix.is_empty() {
                continue;
            }
            let matcher = build_rule_regex(rule)?;
            compiled.push(CompiledRule { matcher, prefix });
        }
        Ok(Self { rules: compiled })
    }

    pub fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }

    /// Highlights plain visible text (without VT escape sequences), restoring `active_sgr`
    /// after each highlighted span.
    pub fn highlight_text(&self, text: &str, active_sgr: &[u8], out: &mut Vec<u8>) {
        if self.rules.is_empty() || text.is_empty() {
            out.extend_from_slice(text.as_bytes());
            return;
        }

        let mut spans: Vec<(usize, usize, usize)> = Vec::new();
        for (rule_idx, rule) in self.rules.iter().enumerate() {
            for m in rule.matcher.find_iter(text) {
                if m.start() < m.end() {
                    spans.push((m.start(), m.end(), rule_idx));
                }
            }
        }
        if spans.is_empty() {
            out.extend_from_slice(text.as_bytes());
            return;
        }

        // Earlier start first; on equal start, earlier configured rule wins.
        spans.sort_by_key(|&(start, _, rule_idx)| (start, rule_idx));

        let mut cursor = 0usize;
        for (start, end, rule_idx) in spans {
            if start < cursor {
                continue;
            }
            if start > cursor {
                out.extend_from_slice(&text.as_bytes()[cursor..start]);
            }
            out.extend_from_slice(&self.rules[rule_idx].prefix);
            out.extend_from_slice(&text.as_bytes()[start..end]);
            out.extend_from_slice(b"\x1b[0m");
            if !active_sgr.is_empty() {
                out.extend_from_slice(active_sgr);
            }
            cursor = end;
        }
        if cursor < text.len() {
            out.extend_from_slice(&text.as_bytes()[cursor..]);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VtState {
    Ground,
    Escape,
    Csi,
    Osc,
    OscEsc,
    Dcs,
    DcsEsc,
    Charset,
}

/// Streaming VT-aware keyword/regex highlighter.
///
/// Buffers incomplete lines up to `MAX_LINE_BYTES` and flushes partial prompts cleanly on idle
/// ticks without splitting incomplete UTF-8 characters or ANSI escape sequences.
pub struct StreamHighlighter {
    compiled: Option<CompiledHighlighter>,
    pending: Vec<u8>,
    alt_screen: bool,
    active_sgr: Vec<u8>,
}

const MAX_PENDING_BYTES: usize = 4096;

impl StreamHighlighter {
    pub fn new(compiled: Option<CompiledHighlighter>) -> Self {
        Self {
            compiled,
            pending: Vec::with_capacity(512),
            alt_screen: false,
            active_sgr: Vec::new(),
        }
    }

    pub fn set_compiled(&mut self, compiled: Option<CompiledHighlighter>, out: &mut Vec<u8>) {
        if self.compiled.is_none() && compiled.is_none() {
            return;
        }
        self.flush_all(out);
        self.compiled = compiled;
        self.active_sgr.clear();
    }

    pub fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    pub fn is_enabled(&self) -> bool {
        self.compiled.as_ref().is_some_and(|c| !c.is_empty())
    }

    pub fn feed(&mut self, chunk: &[u8], out: &mut Vec<u8>) {
        if !self.is_enabled() {
            if !self.pending.is_empty() {
                let pending = std::mem::take(&mut self.pending);
                out.extend_from_slice(&pending);
            }
            out.extend_from_slice(chunk);
            return;
        }

        self.pending.extend_from_slice(chunk);
        self.drain_ready(false, out);
    }

    pub fn flush_idle(&mut self, out: &mut Vec<u8>) {
        if self.pending.is_empty() {
            return;
        }
        if !self.is_enabled() {
            let pending = std::mem::take(&mut self.pending);
            out.extend_from_slice(&pending);
            return;
        }
        self.drain_ready(true, out);
    }

    pub fn flush_all(&mut self, out: &mut Vec<u8>) {
        if self.pending.is_empty() {
            return;
        }
        let pending = std::mem::take(&mut self.pending);
        if let Some(compiled) = &self.compiled {
            if !compiled.is_empty() {
                process_vt_bytes(
                    &pending,
                    compiled,
                    &mut self.alt_screen,
                    &mut self.active_sgr,
                    out,
                );
                return;
            }
        }
        out.extend_from_slice(&pending);
    }

    fn drain_ready(&mut self, include_partial_line: bool, out: &mut Vec<u8>) {
        let cut = if include_partial_line || self.pending.len() >= MAX_PENDING_BYTES {
            safe_cut_index(&self.pending)
        } else if let Some(last_nl) = self.pending.iter().rposition(|&b| b == b'\n' || b == b'\r') {
            (last_nl + 1).min(self.pending.len())
        } else {
            return;
        };

        if cut == 0 {
            return;
        }
        let remainder = self.pending.split_off(cut);
        let ready = std::mem::replace(&mut self.pending, remainder);
        if let Some(compiled) = &self.compiled {
            process_vt_bytes(
                &ready,
                compiled,
                &mut self.alt_screen,
                &mut self.active_sgr,
                out,
            );
        } else {
            out.extend_from_slice(&ready);
        }
    }
}

/// Computes the longest prefix of `buf` that does not end mid-VT-escape or mid-UTF-8 character.
fn safe_cut_index(buf: &[u8]) -> usize {
    let mut state = VtState::Ground;
    let mut esc_start = 0usize;
    for (idx, &b) in buf.iter().enumerate() {
        match state {
            VtState::Ground => {
                if b == 0x1B {
                    state = VtState::Escape;
                    esc_start = idx;
                }
            }
            VtState::Escape => {
                state = match b {
                    b'[' => VtState::Csi,
                    b']' => VtState::Osc,
                    b'P' | b'_' | b'^' | b'X' => VtState::Dcs,
                    b'(' | b')' | b'*' | b'+' => VtState::Charset,
                    _ => VtState::Ground,
                };
            }
            VtState::Csi => {
                if (0x40..=0x7E).contains(&b) {
                    state = VtState::Ground;
                }
            }
            VtState::Osc => {
                if b == 0x07 {
                    state = VtState::Ground;
                } else if b == 0x1B {
                    state = VtState::OscEsc;
                }
            }
            VtState::OscEsc => {
                state = if b == b'\\' {
                    VtState::Ground
                } else {
                    VtState::Osc
                };
            }
            VtState::Dcs => {
                if b == 0x1B {
                    state = VtState::DcsEsc;
                }
            }
            VtState::DcsEsc => {
                state = if b == b'\\' {
                    VtState::Ground
                } else {
                    VtState::Dcs
                };
            }
            VtState::Charset => {
                state = VtState::Ground;
            }
        }
    }

    let vt_safe_end = if state == VtState::Ground || buf.len().saturating_sub(esc_start) > 1024 {
        buf.len()
    } else {
        esc_start
    };

    trim_incomplete_utf8_tail(&buf[..vt_safe_end])
}

fn trim_incomplete_utf8_tail(slice: &[u8]) -> usize {
    let check_start = slice.len().saturating_sub(4);
    let tail = &slice[check_start..];
    match std::str::from_utf8(tail) {
        Ok(_) => slice.len(),
        Err(err) => {
            if err.error_len().is_none() {
                check_start + err.valid_up_to()
            } else {
                // Invalid UTF-8 inside tail; check exact end by scanning from last UTF-8 start byte.
                let mut i = slice.len();
                while i > slice.len().saturating_sub(4) {
                    i -= 1;
                    if slice[i] & 0xC0 != 0x80 {
                        if let Err(e) = std::str::from_utf8(&slice[i..]) {
                            if e.error_len().is_none() {
                                return i;
                            }
                        }
                        break;
                    }
                }
                slice.len()
            }
        }
    }
}

fn process_vt_bytes(
    input: &[u8],
    compiled: &CompiledHighlighter,
    alt_screen: &mut bool,
    active_sgr: &mut Vec<u8>,
    out: &mut Vec<u8>,
) {
    let mut state = VtState::Ground;
    let mut seq_start = 0usize;
    let mut text_start = 0usize;

    for (idx, &b) in input.iter().enumerate() {
        match state {
            VtState::Ground => {
                if b == 0x1B || b < 0x20 || b == 0x7F {
                    if idx > text_start {
                        emit_text_segment(
                            &input[text_start..idx],
                            *alt_screen,
                            compiled,
                            active_sgr,
                            out,
                        );
                    }
                    if b == 0x1B {
                        state = VtState::Escape;
                        seq_start = idx;
                    } else {
                        out.push(b);
                    }
                    text_start = idx + 1;
                }
            }
            VtState::Escape => {
                state = match b {
                    b'[' => VtState::Csi,
                    b']' => VtState::Osc,
                    b'P' | b'_' | b'^' | b'X' => VtState::Dcs,
                    b'(' | b')' | b'*' | b'+' => VtState::Charset,
                    _ => {
                        out.extend_from_slice(&input[seq_start..=idx]);
                        text_start = idx + 1;
                        VtState::Ground
                    }
                };
            }
            VtState::Csi => {
                if (0x40..=0x7E).contains(&b) {
                    let seq = &input[seq_start..=idx];
                    out.extend_from_slice(seq);
                    update_csi_state(seq, alt_screen, active_sgr);
                    text_start = idx + 1;
                    state = VtState::Ground;
                }
            }
            VtState::Osc => {
                if b == 0x07 {
                    out.extend_from_slice(&input[seq_start..=idx]);
                    text_start = idx + 1;
                    state = VtState::Ground;
                } else if b == 0x1B {
                    state = VtState::OscEsc;
                }
            }
            VtState::OscEsc => {
                if b == b'\\' {
                    out.extend_from_slice(&input[seq_start..=idx]);
                    text_start = idx + 1;
                    state = VtState::Ground;
                } else {
                    state = VtState::Osc;
                }
            }
            VtState::Dcs => {
                if b == 0x1B {
                    state = VtState::DcsEsc;
                }
            }
            VtState::DcsEsc => {
                if b == b'\\' {
                    out.extend_from_slice(&input[seq_start..=idx]);
                    text_start = idx + 1;
                    state = VtState::Ground;
                } else {
                    state = VtState::Dcs;
                }
            }
            VtState::Charset => {
                out.extend_from_slice(&input[seq_start..=idx]);
                text_start = idx + 1;
                state = VtState::Ground;
            }
        }
    }

    if state == VtState::Ground {
        if text_start < input.len() {
            emit_text_segment(&input[text_start..], *alt_screen, compiled, active_sgr, out);
        }
    } else {
        out.extend_from_slice(&input[seq_start..]);
    }
}

fn emit_text_segment(
    bytes: &[u8],
    alt_screen: bool,
    compiled: &CompiledHighlighter,
    active_sgr: &mut Vec<u8>,
    out: &mut Vec<u8>,
) {
    if alt_screen || compiled.is_empty() {
        out.extend_from_slice(bytes);
        return;
    }
    let mut rest = bytes;
    while !rest.is_empty() {
        match std::str::from_utf8(rest) {
            Ok(s) => {
                compiled.highlight_text(s, active_sgr, out);
                break;
            }
            Err(err) => {
                let valid = err.valid_up_to();
                if valid > 0 {
                    if let Ok(s) = std::str::from_utf8(&rest[..valid]) {
                        compiled.highlight_text(s, active_sgr, out);
                    }
                }
                let invalid_len = err.error_len().unwrap_or(rest.len() - valid).max(1);
                out.extend_from_slice(&rest[valid..valid + invalid_len]);
                rest = &rest[valid + invalid_len..];
            }
        }
    }
}

fn update_csi_state(seq: &[u8], alt_screen: &mut bool, active_sgr: &mut Vec<u8>) {
    if seq.len() < 3 {
        return;
    }
    let final_byte = seq[seq.len() - 1];
    let params = &seq[2..seq.len() - 1];
    if final_byte == b'h' || final_byte == b'l' {
        if matches!(params, b"?1049" | b"?1047" | b"?47") {
            *alt_screen = final_byte == b'h';
        }
    } else if final_byte == b'm' {
        if params.is_empty() || params == b"0" {
            active_sgr.clear();
        } else {
            active_sgr.clear();
            active_sgr.extend_from_slice(seq);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_preset_highlights_error_and_warning_case_insensitively() {
        let presets = default_highlight_presets();
        assert_eq!(presets.len(), 1);
        assert_eq!(presets[0].name, DEFAULT_HIGHLIGHT_PRESET_NAME);

        let compiled = CompiledHighlighter::compile(&presets[0].rules).unwrap();
        let mut sh = StreamHighlighter::new(Some(compiled));
        let mut out = Vec::new();
        sh.feed(b"[ 1.00] error: bad block; warning: retry\r\n", &mut out);
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("\x1b[1;38;2;255;92;92merror\x1b[0m"));
        assert!(text.contains("\x1b[1;38;2;255;200;61mwarning\x1b[0m"));
    }

    #[test]
    fn respects_case_sensitive_and_literal_vs_regex() {
        let rules = vec![
            HighlightRule {
                pattern: "Err".to_string(),
                is_regex: false,
                case_sensitive: true,
                fg_color: "#FF0000".to_string(),
                bg_color: String::new(),
                bold: false,
                enabled: true,
            },
            HighlightRule {
                pattern: r"cmd\+\d+".to_string(),
                is_regex: true,
                case_sensitive: false,
                fg_color: "cyan".to_string(),
                bg_color: String::new(),
                bold: false,
                enabled: true,
            },
        ];
        let compiled = CompiledHighlighter::compile(&rules).unwrap();
        let mut out = Vec::new();
        compiled.highlight_text("err Err CMD+42", &[], &mut out);
        let rendered = String::from_utf8(out).unwrap();
        assert!(rendered.starts_with("err "));
        assert!(rendered.contains("\x1b[38;2;255;0;0mErr\x1b[0m"));
        assert!(rendered.contains("\x1b[38;2;86;182;194mCMD+42\x1b[0m"));
    }

    #[test]
    fn preserves_vt_sequences_and_restores_sgr_and_alt_screen() {
        let presets = default_highlight_presets();
        let compiled = CompiledHighlighter::compile(&presets[0].rules).unwrap();
        let mut sh = StreamHighlighter::new(Some(compiled));
        let mut out = Vec::new();

        // OSC title containing "error" must stay untouched; green SGR restores after ERROR.
        sh.feed(
            b"\x1b]0;error-title\x07\x1b[32mstatus ERROR ok\x1b[0m\r\n",
            &mut out,
        );
        let s = String::from_utf8(out.clone()).unwrap();
        assert!(s.contains("\x1b]0;error-title\x07"));
        assert!(s.contains("\x1b[1;38;2;255;92;92mERROR\x1b[0m\x1b[32m"));

        // Alt screen disables highlighting until exit.
        out.clear();
        sh.feed(
            b"\x1b[?1049hERROR inside vi\x1b[?1049l\r\nERROR outside\r\n",
            &mut out,
        );
        let alt_text = String::from_utf8(out).unwrap();
        assert!(alt_text.contains("\x1b[?1049hERROR inside vi\x1b[?1049l"));
        assert!(alt_text.contains("\x1b[1;38;2;255;92;92mERROR\x1b[0m outside"));
    }

    #[test]
    fn handles_split_chunks_and_partial_utf8_cleanly() {
        let presets = default_highlight_presets();
        let compiled = CompiledHighlighter::compile(&presets[0].rules).unwrap();
        let mut sh = StreamHighlighter::new(Some(compiled));
        let mut out = Vec::new();

        // Split both UTF-8 character and "ERROR" across chunks.
        let zh = "中ERROR\r\n".as_bytes();
        sh.feed(&zh[..2], &mut out);
        sh.flush_idle(&mut out);
        assert!(out.is_empty());

        sh.feed(&zh[2..5], &mut out);
        assert!(out.is_empty());
        sh.feed(&zh[5..], &mut out);
        let s = String::from_utf8(out).unwrap();
        assert!(s.starts_with("中\x1b[1;38;2;255;92;92mERROR\x1b[0m"));
    }

    #[test]
    fn handles_random_binary_unterminated_esc_and_invalid_utf8_without_panic() {
        let presets = default_highlight_presets();
        let compiled = CompiledHighlighter::compile(&presets[0].rules).unwrap();
        let mut sh = StreamHighlighter::new(Some(compiled));
        let mut payload = Vec::new();
        for b in 0u8..=255 {
            payload.push(b);
        }
        payload.extend_from_slice(b"\r\nALPS\xFF\xFE\xFD\x80\xE4\xB8ERROR\r\n");
        payload.extend_from_slice(b"\x1b]0;unterminated binary ");
        payload.extend(std::iter::repeat_n(0xAAu8, 1200));
        payload.extend_from_slice(b"\r\nWARN\r\n");

        for step in [1usize, 2, 3, 7, 19, 64] {
            let mut out = Vec::new();
            for chunk in payload.chunks(step) {
                sh.feed(chunk, &mut out);
                sh.flush_idle(&mut out);
            }
            sh.flush_all(&mut out);
            assert!(out.len() >= payload.len());
        }
    }
}
