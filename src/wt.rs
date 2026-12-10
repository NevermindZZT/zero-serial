use crate::model::SerialProfile;
use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::io::Write;
use std::path::{Path, PathBuf};

pub const WT_PROFILE_NAME: &str = "Zero Serial";

pub fn set_terminal_title(title: &str) {
    let sanitized: String = title.chars().filter(|ch| !ch.is_control()).collect();
    let mut stdout = std::io::stdout();
    let _ = write!(stdout, "\x1b]0;{sanitized}\x07");
    let _ = stdout.flush();
}

pub fn find_wt_settings_path() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        let local_app_data = std::env::var_os("LOCALAPPDATA").map(PathBuf::from)?;
        let candidates = [
            local_app_data
                .join("Packages")
                .join("Microsoft.WindowsTerminal_8wekyb3d8bbwe")
                .join("LocalState")
                .join("settings.json"),
            local_app_data
                .join("Packages")
                .join("Microsoft.WindowsTerminalPreview_8wekyb3d8bbwe")
                .join("LocalState")
                .join("settings.json"),
            local_app_data
                .join("Microsoft")
                .join("Windows Terminal")
                .join("settings.json"),
        ];
        candidates.into_iter().find(|path| path.exists())
    }
    #[cfg(not(target_os = "windows"))]
    {
        None
    }
}

fn resolve_exe_path(exe_path: Option<&Path>) -> PathBuf {
    exe_path
        .map(PathBuf::from)
        .or_else(|| std::env::current_exe().ok())
        .unwrap_or_else(|| PathBuf::from("zero-serial.exe"))
}

pub fn profile_commandline(exe_path: Option<&Path>) -> String {
    let exe = resolve_exe_path(exe_path);
    format!("\"{}\"", exe.display())
}

pub fn preset_commandline(profile_name: &str, exe_path: Option<&Path>) -> String {
    let exe = resolve_exe_path(exe_path);
    format!(
        "\"{}\" bridge --profile {}",
        exe.display(),
        quote_windows_arg(profile_name)
    )
}

fn quote_windows_arg(arg: &str) -> String {
    let needs_quotes = arg.is_empty() || arg.chars().any(|c| c.is_whitespace() || c == '"');
    if !needs_quotes {
        return arg.to_string();
    }
    let mut out = String::from("\"");
    let mut backslashes = 0usize;
    for ch in arg.chars() {
        if ch == '\\' {
            backslashes += 1;
        } else if ch == '"' {
            for _ in 0..(backslashes * 2 + 1) {
                out.push('\\');
            }
            out.push('"');
            backslashes = 0;
        } else {
            for _ in 0..backslashes {
                out.push('\\');
            }
            out.push(ch);
            backslashes = 0;
        }
    }
    for _ in 0..(backslashes * 2) {
        out.push('\\');
    }
    out.push('"');
    out
}

pub fn installed_icon_path() -> PathBuf {
    crate::config::config_dir().join("zero-serial.ico")
}

pub fn ensure_icon_file() -> Option<PathBuf> {
    let path = installed_icon_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let bytes = include_bytes!("../assets/zero-serial.ico");
    let _ = std::fs::write(&path, bytes);
    Some(path)
}

fn wt_guid_for(key: &str) -> String {
    fn fnv64(seed: u64, data: &[u8]) -> u64 {
        let mut h = seed;
        for &b in data {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x100000001b3);
        }
        h ^ (h >> 30)
    }

    let mut h1 = fnv64(0xcbf29ce484222325, key.as_bytes());
    let mut h2 = fnv64(0x9e3779b97f4a7c15, key.as_bytes());
    h2 = fnv64(h2, b":zero-serial-wt");
    h1 ^= h2.rotate_left(17);

    let mut bytes = [0u8; 16];
    bytes[..8].copy_from_slice(&h1.to_be_bytes());
    bytes[8..].copy_from_slice(&h2.to_be_bytes());
    // Set UUID v5 + RFC 4122 variant bits so Windows Terminal accepts it as a valid GUID.
    bytes[6] = (bytes[6] & 0x0f) | 0x50;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;

    format!(
        "{{{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}}}",
        bytes[0], bytes[1], bytes[2], bytes[3],
        bytes[4], bytes[5],
        bytes[6], bytes[7],
        bytes[8], bytes[9],
        bytes[10], bytes[11], bytes[12], bytes[13], bytes[14], bytes[15]
    )
}

pub fn preset_wt_name(profile: &SerialProfile) -> String {
    format!(
        "{WT_PROFILE_NAME} · {} ({} @ {})",
        profile.name, profile.port, profile.baudrate
    )
}

pub fn build_wt_profile(exe_path: Option<&Path>) -> Value {
    let icon = ensure_icon_file()
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    let mut obj = json!({
        "guid": wt_guid_for("default"),
        "name": WT_PROFILE_NAME,
        "commandline": profile_commandline(exe_path),
        "tabTitle": WT_PROFILE_NAME,
        "suppressApplicationTitle": false,
        "closeOnExit": "graceful"
    });
    if !icon.is_empty() {
        obj["icon"] = Value::String(icon);
    }
    obj
}

pub fn build_wt_preset_profile(profile: &SerialProfile, exe_path: Option<&Path>) -> Value {
    let icon = ensure_icon_file()
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    let guid_key = format!("profile:{}", profile.name);
    let mut obj = json!({
        "guid": wt_guid_for(&guid_key),
        "name": preset_wt_name(profile),
        "commandline": preset_commandline(&profile.name, exe_path),
        "tabTitle": format!("{} ({})", profile.name, profile.port),
        "suppressApplicationTitle": false,
        "closeOnExit": "graceful"
    });
    if !icon.is_empty() {
        obj["icon"] = Value::String(icon);
    }
    obj
}

pub fn build_wt_profiles(profiles: &[SerialProfile], exe_path: Option<&Path>) -> Vec<Value> {
    let mut out = Vec::with_capacity(1 + profiles.len());
    out.push(build_wt_profile(exe_path));
    for profile in profiles {
        if !profile.name.trim().is_empty() && !profile.port.trim().is_empty() {
            out.push(build_wt_preset_profile(profile, exe_path));
        }
    }
    out
}

pub fn install_wt_profile(exe_path: Option<&Path>) -> Result<PathBuf> {
    let (path, _) = install_wt_profiles(&[], exe_path)?;
    Ok(path)
}

pub fn install_wt_profiles(
    profiles: &[SerialProfile],
    exe_path: Option<&Path>,
) -> Result<(PathBuf, usize)> {
    let settings_path = find_wt_settings_path().ok_or_else(|| {
        anyhow::anyhow!("Windows Terminal settings.json was not found under %LOCALAPPDATA%")
    })?;
    let synced = install_wt_profiles_at(&settings_path, profiles, exe_path)?;
    Ok((settings_path, synced))
}

pub fn install_wt_profile_at(settings_path: &Path, exe_path: Option<&Path>) -> Result<()> {
    let _ = install_wt_profiles_at(settings_path, &[], exe_path)?;
    Ok(())
}

pub fn install_wt_profiles_at(
    settings_path: &Path,
    serial_profiles: &[SerialProfile],
    exe_path: Option<&Path>,
) -> Result<usize> {
    let raw = std::fs::read_to_string(settings_path)
        .with_context(|| format!("read Windows Terminal settings {}", settings_path.display()))?;
    let clean = strip_jsonc(&raw);
    let mut root: Value = serde_json::from_str(&clean).with_context(|| {
        format!(
            "parse Windows Terminal settings {}",
            settings_path.display()
        )
    })?;

    let desired_base = build_wt_profile(exe_path);
    let valid_presets: Vec<&SerialProfile> = serial_profiles
        .iter()
        .filter(|p| !p.name.trim().is_empty() && !p.port.trim().is_empty())
        .collect();
    let desired_presets: Vec<(&SerialProfile, Value)> = valid_presets
        .iter()
        .map(|&p| (p, build_wt_preset_profile(p, exe_path)))
        .collect();
    let active_names: HashSet<&str> = valid_presets.iter().map(|p| p.name.as_str()).collect();

    let profiles_obj = root
        .as_object_mut()
        .ok_or_else(|| anyhow::anyhow!("settings.json root is not an object"))?
        .entry("profiles")
        .or_insert_with(|| json!({}));
    let list = profiles_obj
        .as_object_mut()
        .ok_or_else(|| anyhow::anyhow!("settings.json profiles is not an object"))?
        .entry("list")
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .ok_or_else(|| anyhow::anyhow!("settings.json profiles.list is not an array"))?;

    // Remove stale managed preset entries whose profile was deleted or renamed.
    list.retain(|item| match extract_managed_preset_name(item) {
        Some(name) => active_names.contains(name.as_str()),
        None => true,
    });

    upsert_wt_entry(list, desired_base, None);
    for (profile, entry) in &desired_presets {
        upsert_wt_entry(list, entry.clone(), Some(profile.name.as_str()));
    }

    let backup_path = settings_path.with_extension("json.bak");
    if let Err(err) = std::fs::copy(settings_path, &backup_path) {
        bail!("failed to create backup {}: {err}", backup_path.display());
    }

    let formatted = serde_json::to_string_pretty(&root)?;
    std::fs::write(settings_path, formatted).with_context(|| {
        format!(
            "write Windows Terminal settings {}",
            settings_path.display()
        )
    })?;
    Ok(desired_presets.len())
}

fn upsert_wt_entry(list: &mut Vec<Value>, desired: Value, preset_name: Option<&str>) {
    let desired_guid = desired.get("guid").and_then(Value::as_str);
    let desired_name = desired.get("name").and_then(Value::as_str);

    let existing = list.iter_mut().find(|item| {
        if let (Some(dg), Some(ig)) = (desired_guid, item.get("guid").and_then(Value::as_str)) {
            if dg.eq_ignore_ascii_case(ig) {
                return true;
            }
        }
        if let Some(p_name) = preset_name {
            if extract_managed_preset_name(item).as_deref() == Some(p_name) {
                return true;
            }
        }
        if let (Some(dn), Some(inm)) = (desired_name, item.get("name").and_then(Value::as_str)) {
            if dn == inm {
                return true;
            }
        }
        false
    });

    match existing {
        Some(target) => merge_wt_object(target, desired),
        None => list.push(desired),
    }
}

fn merge_wt_object(target: &mut Value, desired: Value) {
    if let (Some(dst), Value::Object(src)) = (target.as_object_mut(), desired) {
        for (k, v) in src {
            dst.insert(k, v);
        }
    } else {
        *target = Value::Object(serde_json::Map::new());
    }
}

fn extract_managed_preset_name(item: &Value) -> Option<String> {
    let cmd = item.get("commandline").and_then(Value::as_str)?;
    let lower = cmd.to_ascii_lowercase();
    if !lower.contains("zero-serial") {
        return None;
    }
    let marker = "bridge --profile ";
    let idx = lower.find(marker)?;
    let rest = cmd[idx + marker.len()..].trim_start();
    if rest.is_empty() {
        return None;
    }
    if let Some(after_quote) = rest.strip_prefix('"') {
        let mut out = String::new();
        let mut chars = after_quote.chars().peekable();
        while let Some(ch) = chars.next() {
            if ch == '\\' {
                if let Some(&next) = chars.peek() {
                    if next == '"' || next == '\\' {
                        out.push(next);
                        chars.next();
                        continue;
                    }
                }
                out.push('\\');
            } else if ch == '"' {
                return Some(out);
            } else {
                out.push(ch);
            }
        }
        Some(out)
    } else {
        Some(
            rest.split_whitespace()
                .next()
                .unwrap_or_default()
                .to_string(),
        )
    }
}

/// Strip JSONC comments (`//`, `/* ... */`) and trailing commas outside strings.
fn strip_jsonc(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut no_comments = String::with_capacity(input.len());
    let mut i = 0usize;
    let mut in_string = false;
    let mut escaped = false;

    while i < bytes.len() {
        let b = bytes[i];
        if in_string {
            no_comments.push(b as char);
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            i += 1;
            continue;
        }
        if b == b'"' {
            in_string = true;
            no_comments.push('"');
            i += 1;
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            continue;
        }
        no_comments.push(b as char);
        i += 1;
    }

    // Remove trailing commas before `]` or `}` outside strings.
    let nb = no_comments.as_bytes();
    let mut out = String::with_capacity(no_comments.len());
    let mut j = 0usize;
    in_string = false;
    escaped = false;
    while j < nb.len() {
        let b = nb[j];
        if in_string {
            out.push(b as char);
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            j += 1;
            continue;
        }
        if b == b'"' {
            in_string = true;
            out.push('"');
            j += 1;
            continue;
        }
        if b == b',' {
            let mut k = j + 1;
            while k < nb.len() && nb[k].is_ascii_whitespace() {
                k += 1;
            }
            if k < nb.len() && matches!(nb[k], b']' | b'}') {
                j += 1;
                continue;
            }
        }
        out.push(b as char);
        j += 1;
    }
    out
}

pub fn build_mcp_client_snippet(endpoint: &str, token: &str) -> String {
    let snippet = json!({
        "mcpServers": {
            "zero-serial": {
                "type": "http",
                "url": endpoint,
                "headers": {
                    "Authorization": format!("Bearer {token}")
                }
            }
        }
    });
    serde_json::to_string_pretty(&snippet).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::{
        build_mcp_client_snippet, install_wt_profile_at, install_wt_profiles_at, WT_PROFILE_NAME,
    };
    use crate::model::SerialProfile;
    use serde_json::Value;
    use std::path::Path;

    #[test]
    fn installs_and_updates_wt_profile_idempotently() {
        let dir = tempfile::tempdir().unwrap();
        let settings = dir.path().join("settings.json");
        std::fs::write(
            &settings,
            r#"{"profiles":{"list":[{"name":"PowerShell"}]}}"#,
        )
        .unwrap();

        install_wt_profile_at(&settings, Some(Path::new("C:\\bin\\zero-serial.exe"))).unwrap();
        install_wt_profile_at(&settings, Some(Path::new("C:\\bin\\zero-serial.exe"))).unwrap();

        let text = std::fs::read_to_string(&settings).unwrap();
        let value: Value = serde_json::from_str(&text).unwrap();
        let list = value["profiles"]["list"].as_array().unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[1]["name"], WT_PROFILE_NAME);
        assert!(list[1]["commandline"]
            .as_str()
            .unwrap()
            .contains("zero-serial.exe"));
        assert!(dir.path().join("settings.json.bak").exists());
    }

    #[test]
    fn imports_serial_presets_and_cleans_stale_ones_with_jsonc() {
        let dir = tempfile::tempdir().unwrap();
        let settings = dir.path().join("settings.json");
        std::fs::write(
            &settings,
            r#"{
                // User Windows Terminal comments
                "profiles": {
                    "list": [
                        {"name": "PowerShell"},
                    ]
                }
            }"#,
        )
        .unwrap();

        let exe = Path::new("C:\\bin\\zero-serial.exe");
        let p1 = SerialProfile {
            name: "board A".to_string(),
            port: "COM5".to_string(),
            baudrate: 921600,
            ..Default::default()
        };
        let p2 = SerialProfile {
            name: "mcu".to_string(),
            port: "COM8".to_string(),
            baudrate: 115200,
            ..Default::default()
        };

        let synced = install_wt_profiles_at(&settings, &[p1.clone(), p2], Some(exe)).unwrap();
        assert_eq!(synced, 2);

        let val: Value =
            serde_json::from_str(&std::fs::read_to_string(&settings).unwrap()).unwrap();
        let list = val["profiles"]["list"].as_array().unwrap();
        assert_eq!(list.len(), 4);
        assert_eq!(list[2]["name"], "Zero Serial · board A (COM5 @ 921600)");
        assert_eq!(
            list[2]["commandline"],
            "\"C:\\bin\\zero-serial.exe\" bridge --profile \"board A\""
        );
        assert_eq!(list[3]["name"], "Zero Serial · mcu (COM8 @ 115200)");

        // Update p1 port and remove p2: stale entry removed, p1 updated in-place.
        let mut p1_updated = p1;
        p1_updated.port = "COM9".to_string();
        let synced2 = install_wt_profiles_at(&settings, &[p1_updated], Some(exe)).unwrap();
        assert_eq!(synced2, 1);

        let val2: Value =
            serde_json::from_str(&std::fs::read_to_string(&settings).unwrap()).unwrap();
        let list2 = val2["profiles"]["list"].as_array().unwrap();
        assert_eq!(list2.len(), 3);
        assert_eq!(list2[2]["name"], "Zero Serial · board A (COM9 @ 921600)");
    }

    #[test]
    fn generates_valid_mcp_snippet() {
        let snippet = build_mcp_client_snippet("http://127.0.0.1:18899/mcp", "tok123");
        let value: Value = serde_json::from_str(&snippet).unwrap();
        assert_eq!(
            value["mcpServers"]["zero-serial"]["headers"]["Authorization"],
            "Bearer tok123"
        );
    }
}
