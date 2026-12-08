//! Auto-detection and 1-click MCP + Skill installation for local AI coding agents.
//!
//! Detects installed AI agents on the user's machine by inspecting their known
//! user-level configuration directories, safely patches each agent's exact MCP
//! configuration schema (JSON or TOML) without touching existing entries, and
//! installs the bundled `droiddock` Agent Skill (`SKILL.md`).

use serde::Serialize;
use serde_json::{json, Map, Value};
use std::fs;
use std::path::{Path, PathBuf};

/// Bundled `SKILL.md` installed for any connected AI agent so it immediately
/// knows how to drive Android devices and emulators through DroidDock's MCP tools.
pub(crate) const DROIDDOCK_SKILL_MD: &str = r#"---
name: droiddock
description: Control and inspect Android devices and emulators through the local DroidDock MCP server — capture screens, inspect accessibility trees, tap/swipe/type, read logcat and crashes, manage apps/intents/files/snapshots, inspect HTTP/HTTPS proxy traffic, and capture bug bundles.
---

# DroidDock Android Companion (MCP)

Use the `droiddock` MCP server whenever you need to interact with, debug, test, or visually inspect a connected Android phone or Android Virtual Device (AVD).

## First steps

1. Call `devices_list` to inspect connected devices and emulators (`serial`, `state`, `model`).
   - If only one authorized device is connected, you can omit `serial` on every tool call.
   - If no device is running, call `avd_list` and `avd_start` to boot an emulator.
2. Call `device_info` or `device_resolution` when you need screen geometry, API level, or model details.

## UI inspection and interaction

- **Prefer deterministic UI inspection over blind coordinates**:
  - Call `a11y_dump` or `a11y_find` to locate buttons, labels, bounds, and resource IDs.
  - Call `a11y_tap` (or `input_tap` / `input_swipe` / `input_text` / `input_button`) to drive the screen.
  - Call `device_screenshot` (or `mirror_screenshot`) to visually verify UI state after actions.
- Supported `input_button` values: `back`, `home`, `power`, `recents`, `volume_up`, `volume_down`, `rotate`, `menu`, `enter`, `escape`, `delete`.

## Debugging, logs, apps, and intents

- **Logcat**: use `logcat_crash` for crashes, `logcat_by_package` for app-specific logs, or `logcat_dump` with a filter.
- **Apps**: `apps_list`, `apps_detail`, `apps_install`, `apps_launch`, `apps_stop`, `apps_clear`, `apps_uninstall`.
- **Intents & deep links**: `intent_send` (with `action`, `data`, `extras`, `flags`) or `intent_presets`.
- **Files**: `fs_list`, `fs_push`, `fs_pull`, `fs_delete`, `fs_mkdir`, `fs_storage`.
- **Performance & bugs**: `perf_gfxinfo`, `perf_cpu`, `perf_mem`, `bug_capture`.

## Network inspection & device environment

- **HTTP/HTTPS proxy**: `proxy_start`, `proxy_install_ca`, `proxy_requests`, `proxy_request_detail`, `proxy_export_har`, `proxy_stop`.
- **Environment controls**: `battery_set`, `geo_fix`, `net_throttle`, `snapshot_list`, `snapshot_save`, `snapshot_load`.

## Guidelines

- Never guess coordinates when `a11y_dump` / `a11y_find` can return exact element bounds.
- Keep `logcat_dump` line limits small (e.g. `lines: 100`) to avoid noisy output.
- Report real tool errors directly if a device is offline, unauthorized, or refuses a command.
"#;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ConfigFormat {
    /// `{ "mcpServers": { "droiddock": { "type": "http", "url": ... } } }` (Claude Code, Claude Desktop)
    McpServersHttp,
    /// `{ "mcpServers": { "droiddock": { "url": ... } } }` (Cursor)
    McpServersUrl,
    /// `{ "mcpServers": { "droiddock": { "httpUrl": ... } } }` (Gemini CLI / Antigravity)
    McpServersHttpUrl,
    /// `{ "mcpServers": { "droiddock": { "serverUrl": ... } } }` (Windsurf)
    McpServersServerUrl,
    /// `{ "servers": { "droiddock": { "type": "http", "url": ... } } }` (VS Code Copilot)
    VsCodeServers,
    /// `{ "mcp": { "droiddock": { "type": "remote", "url": ..., "enabled": true } } }` (OpenCode)
    OpenCodeMcp,
    /// `[mcp_servers.droiddock]\nurl = "..."` (OpenAI Codex TOML)
    CodexToml,
}

#[derive(Debug, Clone)]
struct AgentSpec {
    id: &'static str,
    name: &'static str,
    format: ConfigFormat,
    detect_paths: Vec<PathBuf>,
    config_path: PathBuf,
    skill_path: PathBuf,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DetectedAgent {
    pub id: String,
    pub name: String,
    pub detected: bool,
    pub mcp_connected: bool,
    pub skill_installed: bool,
    pub config_path: String,
    pub skill_path: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AgentInstallResult {
    pub agent: DetectedAgent,
    pub mcp_changed: bool,
    pub skill_changed: bool,
    pub message: String,
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
}

fn appdata_dir() -> Option<PathBuf> {
    std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .or_else(|| home_dir().map(|h| h.join("AppData").join("Roaming")))
}

fn shared_agents_skill_path(home: &Path) -> Option<PathBuf> {
    let dir = home.join(".agents").join("skills");
    if dir.exists() {
        Some(dir.join("droiddock").join("SKILL.md"))
    } else {
        None
    }
}

fn all_agent_specs() -> Vec<AgentSpec> {
    let Some(home) = home_dir() else {
        return Vec::new();
    };
    let appdata = appdata_dir().unwrap_or_else(|| home.clone());

    vec![
        AgentSpec {
            id: "claude-code",
            name: "Claude Code",
            format: ConfigFormat::McpServersHttp,
            detect_paths: vec![home.join(".claude.json"), home.join(".claude")],
            config_path: home.join(".claude.json"),
            skill_path: home.join(".claude").join("skills").join("droiddock").join("SKILL.md"),
        },
        AgentSpec {
            id: "claude-desktop",
            name: "Claude Desktop",
            format: ConfigFormat::McpServersHttp,
            detect_paths: vec![
                appdata.join("Claude").join("claude_desktop_config.json"),
                appdata.join("Claude"),
            ],
            config_path: appdata.join("Claude").join("claude_desktop_config.json"),
            skill_path: home.join(".claude").join("skills").join("droiddock").join("SKILL.md"),
        },
        AgentSpec {
            id: "codex",
            name: "Codex",
            format: ConfigFormat::CodexToml,
            detect_paths: vec![home.join(".codex").join("config.toml"), home.join(".codex")],
            config_path: home.join(".codex").join("config.toml"),
            skill_path: home.join(".codex").join("skills").join("droiddock").join("SKILL.md"),
        },
        AgentSpec {
            id: "cursor",
            name: "Cursor",
            format: ConfigFormat::McpServersUrl,
            detect_paths: vec![home.join(".cursor").join("mcp.json"), home.join(".cursor")],
            config_path: home.join(".cursor").join("mcp.json"),
            skill_path: home.join(".cursor").join("skills").join("droiddock").join("SKILL.md"),
        },
        AgentSpec {
            id: "gemini",
            name: "Gemini / Antigravity",
            format: ConfigFormat::McpServersHttpUrl,
            detect_paths: vec![
                home.join(".gemini").join("settings.json"),
                home.join(".gemini").join("antigravity-cli"),
                home.join(".gemini"),
            ],
            config_path: home.join(".gemini").join("settings.json"),
            skill_path: home.join(".gemini").join("skills").join("droiddock").join("SKILL.md"),
        },
        AgentSpec {
            id: "vscode",
            name: "VS Code",
            format: ConfigFormat::VsCodeServers,
            detect_paths: vec![
                appdata.join("Code").join("User").join("mcp.json"),
                appdata.join("Code").join("User"),
            ],
            config_path: appdata.join("Code").join("User").join("mcp.json"),
            skill_path: home.join(".agents").join("skills").join("droiddock").join("SKILL.md"),
        },
        AgentSpec {
            id: "opencode",
            name: "OpenCode",
            format: ConfigFormat::OpenCodeMcp,
            detect_paths: vec![
                home.join(".config").join("opencode").join("opencode.json"),
                home.join(".config").join("opencode"),
            ],
            config_path: home.join(".config").join("opencode").join("opencode.json"),
            skill_path: home
                .join(".config")
                .join("opencode")
                .join("skills")
                .join("droiddock")
                .join("SKILL.md"),
        },
        AgentSpec {
            id: "windsurf",
            name: "Windsurf",
            format: ConfigFormat::McpServersServerUrl,
            detect_paths: vec![
                home.join(".codeium").join("windsurf").join("mcp_config.json"),
                home.join(".codeium").join("windsurf"),
            ],
            config_path: home.join(".codeium").join("windsurf").join("mcp_config.json"),
            skill_path: home
                .join(".codeium")
                .join("windsurf")
                .join("skills")
                .join("droiddock")
                .join("SKILL.md"),
        },
    ]
}

fn json_root_key(format: ConfigFormat) -> &'static str {
    match format {
        ConfigFormat::VsCodeServers => "servers",
        ConfigFormat::OpenCodeMcp => "mcp",
        _ => "mcpServers",
    }
}

fn build_json_entry(format: ConfigFormat, url: &str, token: Option<&str>) -> Value {
    let mut entry = match format {
        ConfigFormat::McpServersHttp | ConfigFormat::VsCodeServers => {
            json!({ "type": "http", "url": url })
        }
        ConfigFormat::McpServersUrl => json!({ "url": url }),
        ConfigFormat::McpServersHttpUrl => json!({ "httpUrl": url }),
        ConfigFormat::McpServersServerUrl => json!({ "serverUrl": url }),
        ConfigFormat::OpenCodeMcp => {
            json!({ "type": "remote", "url": url, "enabled": true })
        }
        ConfigFormat::CodexToml => json!({ "url": url }),
    };
    if let Some(tok) = token.map(str::trim).filter(|t| !t.is_empty()) {
        entry["headers"] = json!({ "Authorization": format!("Bearer {tok}") });
    }
    entry
}

fn is_mcp_configured_in_content(format: ConfigFormat, content: &str) -> bool {
    match format {
        ConfigFormat::CodexToml => content.lines().any(|line| {
            let trimmed = line.trim();
            trimmed == "[mcp_servers.droiddock]" || trimmed == "[mcp_servers.\"droiddock\"]"
        }),
        _ => {
            let Ok(val) = serde_json::from_str::<Value>(content) else {
                return false;
            };
            let root = json_root_key(format);
            val.get(root)
                .and_then(|obj| obj.as_object())
                .and_then(|map| map.get("droiddock"))
                .is_some()
        }
    }
}

fn is_mcp_configured(spec: &AgentSpec) -> bool {
    let Ok(content) = fs::read_to_string(&spec.config_path) else {
        return false;
    };
    is_mcp_configured_in_content(spec.format, &content)
}

fn is_skill_installed(spec: &AgentSpec) -> bool {
    spec.skill_path.is_file()
}

fn describe_agent(spec: &AgentSpec) -> DetectedAgent {
    let detected = spec.detect_paths.iter().any(|p| p.exists());
    DetectedAgent {
        id: spec.id.to_owned(),
        name: spec.name.to_owned(),
        detected,
        mcp_connected: detected && is_mcp_configured(spec),
        skill_installed: is_skill_installed(spec),
        config_path: spec.config_path.display().to_string(),
        skill_path: spec.skill_path.display().to_string(),
    }
}

/// Safely patches a JSON config string by upserting `droiddock` under the
/// agent's root MCP object without disturbing any other keys.
pub(crate) fn upsert_json_mcp(
    raw: &str,
    format: ConfigFormat,
    url: &str,
    token: Option<&str>,
) -> Result<String, String> {
    let mut doc: Value = if raw.trim().is_empty() {
        Value::Object(Map::new())
    } else {
        serde_json::from_str(raw)
            .map_err(|e| format!("JSON existente invalido na configuracao do agente: {e}"))?
    };
    let root_obj = doc
        .as_object_mut()
        .ok_or_else(|| "a raiz da configuracao do agente precisa ser um objeto JSON".to_owned())?;
    let key = json_root_key(format);
    if !root_obj.get(key).map(|v| v.is_object()).unwrap_or(false) {
        root_obj.insert(key.to_owned(), Value::Object(Map::new()));
    }
    if let Some(servers) = root_obj.get_mut(key).and_then(|v| v.as_object_mut()) {
        servers.insert("droiddock".to_owned(), build_json_entry(format, url, token));
    }
    serde_json::to_string_pretty(&doc)
        .map(|s| format!("{s}\n"))
        .map_err(|e| format!("falha ao serializar JSON: {e}"))
}

pub(crate) fn remove_json_mcp(raw: &str, format: ConfigFormat) -> Result<(String, bool), String> {
    if raw.trim().is_empty() {
        return Ok((raw.to_owned(), false));
    }
    let mut doc: Value = serde_json::from_str(raw)
        .map_err(|e| format!("JSON existente invalido na configuracao do agente: {e}"))?;
    let key = json_root_key(format);
    let removed = doc
        .as_object_mut()
        .and_then(|obj| obj.get_mut(key))
        .and_then(|v| v.as_object_mut())
        .map(|servers| servers.remove("droiddock").is_some())
        .unwrap_or(false);
    if !removed {
        return Ok((raw.to_owned(), false));
    }
    let out = serde_json::to_string_pretty(&doc)
        .map(|s| format!("{s}\n"))
        .map_err(|e| format!("falha ao serializar JSON: {e}"))?;
    Ok((out, true))
}

fn is_codex_droiddock_header(trimmed: &str) -> bool {
    trimmed == "[mcp_servers.droiddock]"
        || trimmed == "[mcp_servers.\"droiddock\"]"
        || trimmed.starts_with("[mcp_servers.droiddock.")
        || trimmed.starts_with("[mcp_servers.\"droiddock\".")
}

/// Removes `[mcp_servers.droiddock]` and any subtables (`[mcp_servers.droiddock.*]`)
/// from Codex's `config.toml` while preserving every other section and comment.
pub(crate) fn remove_codex_toml_mcp(raw: &str) -> (String, bool) {
    let mut out: Vec<&str> = Vec::new();
    let mut skipping = false;
    let mut removed = false;

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            if is_codex_droiddock_header(trimmed) {
                skipping = true;
                removed = true;
                continue;
            }
            skipping = false;
        }
        if !skipping {
            out.push(line);
        }
    }

    while out.last().map(|l| l.trim().is_empty()).unwrap_or(false) {
        out.pop();
    }
    let joined = if out.is_empty() {
        String::new()
    } else {
        format!("{}\n", out.join("\n"))
    };
    (joined, removed)
}

fn escape_toml_string(val: &str) -> String {
    val.replace('\\', "\\\\").replace('"', "\\\"")
}

pub(crate) fn upsert_codex_toml_mcp(raw: &str, url: &str, token: Option<&str>) -> String {
    let (cleaned, _) = remove_codex_toml_mcp(raw);
    let mut block = String::new();
    if !cleaned.is_empty() {
        block.push_str(&cleaned);
        if !block.ends_with("\n\n") {
            block.push('\n');
        }
    }
    block.push_str("[mcp_servers.droiddock]\n");
    block.push_str(&format!("url = \"{}\"\n", escape_toml_string(url)));
    if let Some(tok) = token.map(str::trim).filter(|t| !t.is_empty()) {
        block.push_str("\n[mcp_servers.droiddock.http_headers]\n");
        block.push_str(&format!(
            "Authorization = \"Bearer {}\"\n",
            escape_toml_string(tok)
        ));
    }
    block
}

fn write_atomic(path: &Path, content: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("nao foi possivel criar {}: {e}", parent.display()))?;
    }
    let tmp = path.with_extension("droiddock.tmp");
    fs::write(&tmp, content.as_bytes())
        .map_err(|e| format!("nao foi possivel gravar {}: {e}", tmp.display()))?;
    if let Err(rename_err) = fs::rename(&tmp, path) {
        // Fallback when target is locked/cross-device on Windows
        let write_res = fs::write(path, content.as_bytes());
        let _ = fs::remove_file(&tmp);
        write_res.map_err(|e| {
            format!(
                "nao foi possivel atualizar {} ({rename_err}; {e})",
                path.display()
            )
        })?;
    }
    Ok(())
}

fn install_skill_file(spec: &AgentSpec) -> Result<bool, String> {
    write_atomic(&spec.skill_path, DROIDDOCK_SKILL_MD)?;
    // Also mirror into `~/.agents/skills/droiddock/SKILL.md` when that shared
    // hub exists so multi-agent setups pick up the DroidDock skill too.
    if let Some(home) = home_dir() {
        if let Some(shared) = shared_agents_skill_path(&home) {
            if shared != spec.skill_path {
                let _ = write_atomic(&shared, DROIDDOCK_SKILL_MD);
            }
        }
    }
    Ok(true)
}

fn remove_skill_file(spec: &AgentSpec) -> Result<bool, String> {
    if !spec.skill_path.exists() {
        return Ok(false);
    }
    fs::remove_file(&spec.skill_path)
        .map_err(|e| format!("nao foi possivel remover {}: {e}", spec.skill_path.display()))?;
    if let Some(parent) = spec.skill_path.parent() {
        let _ = fs::remove_dir(parent); // succeeds only if directory is now empty
    }
    Ok(true)
}

fn find_spec(agent_id: &str) -> Result<AgentSpec, String> {
    all_agent_specs()
        .into_iter()
        .find(|spec| spec.id == agent_id)
        .ok_or_else(|| format!("agente desconhecido: {agent_id}"))
}

// ---------------------------------------------------------------------------
// Public Tauri Commands
// ---------------------------------------------------------------------------

#[tauri::command(async)]
pub(crate) fn mcp_detect_agents() -> Result<Vec<DetectedAgent>, String> {
    Ok(all_agent_specs().iter().map(describe_agent).collect())
}

#[tauri::command(async)]
pub(crate) fn mcp_connect_agent(
    agent_id: String,
    port: Option<u16>,
    token: Option<String>,
    install_skill: Option<bool>,
) -> Result<AgentInstallResult, String> {
    let spec = find_spec(agent_id.trim())?;
    let (active_port, active_token) = crate::mcp::active_endpoint_config();
    let effective_port = port.filter(|&p| p > 0).unwrap_or(active_port);
    let effective_token = token
        .map(|t| t.trim().to_owned())
        .filter(|t| !t.is_empty())
        .or(active_token);
    let url = format!("http://127.0.0.1:{effective_port}/mcp");

    let existing = fs::read_to_string(&spec.config_path).unwrap_or_default();
    let updated = match spec.format {
        ConfigFormat::CodexToml => {
            upsert_codex_toml_mcp(&existing, &url, effective_token.as_deref())
        }
        other => upsert_json_mcp(&existing, other, &url, effective_token.as_deref())?,
    };
    write_atomic(&spec.config_path, &updated)?;

    let skill_changed = if install_skill.unwrap_or(true) {
        install_skill_file(&spec)?
    } else {
        false
    };

    let agent = describe_agent(&spec);
    let message = if skill_changed {
        format!("{} conectado (MCP + skill instalados).", spec.name)
    } else {
        format!("{} conectado ao servidor MCP.", spec.name)
    };
    Ok(AgentInstallResult {
        agent,
        mcp_changed: true,
        skill_changed,
        message,
    })
}

#[tauri::command(async)]
pub(crate) fn mcp_disconnect_agent(
    agent_id: String,
    remove_skill: Option<bool>,
) -> Result<AgentInstallResult, String> {
    let spec = find_spec(agent_id.trim())?;
    let mut mcp_changed = false;
    if spec.config_path.exists() {
        let existing = fs::read_to_string(&spec.config_path).unwrap_or_default();
        let (updated, changed) = match spec.format {
            ConfigFormat::CodexToml => remove_codex_toml_mcp(&existing),
            other => remove_json_mcp(&existing, other)?,
        };
        if changed {
            write_atomic(&spec.config_path, &updated)?;
            mcp_changed = true;
        }
    }

    let skill_changed = if remove_skill.unwrap_or(true) {
        remove_skill_file(&spec)?
    } else {
        false
    };

    let agent = describe_agent(&spec);
    let message = format!("{} desconectado.", spec.name);
    Ok(AgentInstallResult {
        agent,
        mcp_changed,
        skill_changed,
        message,
    })
}

#[tauri::command(async)]
pub(crate) fn mcp_install_agent_skill(agent_id: String) -> Result<AgentInstallResult, String> {
    let spec = find_spec(agent_id.trim())?;
    let skill_changed = install_skill_file(&spec)?;
    let agent = describe_agent(&spec);
    Ok(AgentInstallResult {
        agent,
        mcp_changed: false,
        skill_changed,
        message: format!("Skill DroidDock instalada para {}.", spec.name),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patches_and_removes_json_mcp_without_touching_existing_servers() {
        let initial = r#"{
  "theme": "dark",
  "mcpServers": {
    "other": { "command": "npx", "args": ["foo"] }
  }
}"#;
        let patched = upsert_json_mcp(
            initial,
            ConfigFormat::McpServersHttp,
            "http://127.0.0.1:8765/mcp",
            Some("tok123"),
        )
        .unwrap();
        let val: Value = serde_json::from_str(&patched).unwrap();
        assert_eq!(val["theme"], json!("dark"));
        assert_eq!(val["mcpServers"]["other"]["command"], json!("npx"));
        assert_eq!(
            val["mcpServers"]["droiddock"]["url"],
            json!("http://127.0.0.1:8765/mcp")
        );
        assert_eq!(
            val["mcpServers"]["droiddock"]["headers"]["Authorization"],
            json!("Bearer tok123")
        );
        assert!(is_mcp_configured_in_content(
            ConfigFormat::McpServersHttp,
            &patched
        ));

        let (cleaned, removed) = remove_json_mcp(&patched, ConfigFormat::McpServersHttp).unwrap();
        assert!(removed);
        let val2: Value = serde_json::from_str(&cleaned).unwrap();
        assert_eq!(val2["mcpServers"]["other"]["command"], json!("npx"));
        assert!(val2["mcpServers"].get("droiddock").is_none());
    }

    #[test]
    fn uses_agent_specific_json_schemas_for_vscode_gemini_and_opencode() {
        let vscode = upsert_json_mcp("{}", ConfigFormat::VsCodeServers, "http://127.0.0.1:8765/mcp", None).unwrap();
        let v: Value = serde_json::from_str(&vscode).unwrap();
        assert_eq!(v["servers"]["droiddock"]["type"], json!("http"));

        let gemini = upsert_json_mcp("{}", ConfigFormat::McpServersHttpUrl, "http://127.0.0.1:8765/mcp", None).unwrap();
        let g: Value = serde_json::from_str(&gemini).unwrap();
        assert_eq!(g["mcpServers"]["droiddock"]["httpUrl"], json!("http://127.0.0.1:8765/mcp"));

        let opencode = upsert_json_mcp("{}", ConfigFormat::OpenCodeMcp, "http://127.0.0.1:8765/mcp", None).unwrap();
        let o: Value = serde_json::from_str(&opencode).unwrap();
        assert_eq!(o["mcp"]["droiddock"]["type"], json!("remote"));
        assert_eq!(o["mcp"]["droiddock"]["enabled"], json!(true));
    }

    #[test]
    fn patches_and_removes_codex_toml_preserving_other_sections() {
        let initial = "\
model = \"gpt-5\"

[mcp_servers.other]
command = \"foo\"
";
        let patched = upsert_codex_toml_mcp(initial, "http://127.0.0.1:8765/mcp", Some("secret"));
        assert!(patched.contains("model = \"gpt-5\""));
        assert!(patched.contains("[mcp_servers.other]"));
        assert!(patched.contains("[mcp_servers.droiddock]"));
        assert!(patched.contains("url = \"http://127.0.0.1:8765/mcp\""));
        assert!(patched.contains("Authorization = \"Bearer secret\""));
        assert!(is_mcp_configured_in_content(ConfigFormat::CodexToml, &patched));

        // Re-upserting without token must replace cleanly (no duplicate headers)
        let patched2 = upsert_codex_toml_mcp(&patched, "http://127.0.0.1:9999/mcp", None);
        assert_eq!(patched2.matches("[mcp_servers.droiddock]").count(), 1);
        assert!(!patched2.contains("Authorization"));
        assert!(patched2.contains("9999"));

        let (cleaned, removed) = remove_codex_toml_mcp(&patched2);
        assert!(removed);
        assert!(cleaned.contains("[mcp_servers.other]"));
        assert!(!cleaned.contains("droiddock"));
    }
}
