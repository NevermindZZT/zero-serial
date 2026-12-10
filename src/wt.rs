use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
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

pub fn profile_commandline(exe_path: Option<&Path>) -> String {
    let exe = exe_path
        .map(PathBuf::from)
        .or_else(|| std::env::current_exe().ok())
        .unwrap_or_else(|| PathBuf::from("zero-serial.exe"));
    format!("\"{}\"", exe.display())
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

pub fn build_wt_profile(exe_path: Option<&Path>) -> Value {
    let icon = ensure_icon_file()
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    let mut obj = json!({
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

pub fn install_wt_profile(exe_path: Option<&Path>) -> Result<PathBuf> {
    let settings_path = find_wt_settings_path().ok_or_else(|| {
        anyhow::anyhow!("Windows Terminal settings.json was not found under %LOCALAPPDATA%")
    })?;
    install_wt_profile_at(&settings_path, exe_path)?;
    Ok(settings_path)
}

pub fn install_wt_profile_at(settings_path: &Path, exe_path: Option<&Path>) -> Result<()> {
    let raw = std::fs::read_to_string(settings_path)
        .with_context(|| format!("read Windows Terminal settings {}", settings_path.display()))?;
    let mut root: Value = serde_json::from_str(&raw).with_context(|| {
        format!(
            "parse Windows Terminal settings {} (if it contains JSON comments, copy the profile snippet manually)",
            settings_path.display()
        )
    })?;

    let profile = build_wt_profile(exe_path);
    let profiles = root
        .as_object_mut()
        .ok_or_else(|| anyhow::anyhow!("settings.json root is not an object"))?
        .entry("profiles")
        .or_insert_with(|| json!({}));
    let list = profiles
        .as_object_mut()
        .ok_or_else(|| anyhow::anyhow!("settings.json profiles is not an object"))?
        .entry("list")
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .ok_or_else(|| anyhow::anyhow!("settings.json profiles.list is not an array"))?;

    if let Some(existing) = list.iter_mut().find(|item| {
        item.get("name")
            .and_then(Value::as_str)
            .is_some_and(|name| name == WT_PROFILE_NAME)
    }) {
        *existing = profile;
    } else {
        list.push(profile);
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
    Ok(())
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
    use super::{build_mcp_client_snippet, install_wt_profile_at, WT_PROFILE_NAME};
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
    fn generates_valid_mcp_snippet() {
        let snippet = build_mcp_client_snippet("http://127.0.0.1:18899/mcp", "tok123");
        let value: Value = serde_json::from_str(&snippet).unwrap();
        assert_eq!(
            value["mcpServers"]["zero-serial"]["headers"]["Authorization"],
            "Bearer tok123"
        );
    }
}
