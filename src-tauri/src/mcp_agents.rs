use serde::Serialize;
use serde_json::{json, Map, Value};
use std::fs;
use std::path::{Path, PathBuf};

pub(crate) const DROIDDOCK_SKILL_MD: &str = r#"---
name: droiddock
description: Control and inspect Android devices and emulators through the local DroidDock MCP server — capture screens, inspect accessibility trees, tap/swipe/type, read logcat and crashes, manage apps/intents/files/snapshots, inspect HTTP/HTTPS proxy traffic, and capture bug bundles.
---

# DroidDock Android Companion (MCP)

Use the `droiddock` MCP server whenever you need to interact with, debug, test, or visually inspect a connected Android phone or Android Virtual Device (AVD).

## First steps

1. Call `devices_list` to see the connected devices (`serial`, state, model).
   - With a single device online you can omit `serial`. With more than one, pass `serial` on every call.
   - If nothing is running, call `avd_list` and then `avd_start` to boot an emulator.
2. Call `device_info` or `device_resolution` when you need the API level, model or screen size.

## UI inspection and interaction

- Prefer the accessibility tree over guessed coordinates.
  - `a11y_dump` returns the whole hierarchy. `a11y_find` returns only the elements that match a text, description or resource id, with their center.
  - `a11y_tap_text` taps an element by its text. `a11y_tap` taps a coordinate.
  - `input_swipe` scrolls and drags. `input_text` types into the focused field.
  - `hardware_button` presses `back`, `home`, `recents`, `power`, `volume_up`, `volume_down`, `menu`, `enter`, `escape` or `delete`. `keyevent` accepts any Android key code.
- Call `device_screenshot` after an action to confirm what is on screen.

## Debugging, logs, apps and intents

- Logs: `logcat_crash` for crashes, `logcat_by_package` for one app, `logcat_dump` for everything.
- Apps: `apps_list`, `app_detail`, `app_install`, `app_launch`, `app_stop`, `app_clear_data`, `app_uninstall`.
- Intents and deep links: `intent_send` or `intent_presets`.
- Files: `fs_list`, `fs_push`, `fs_pull`, `fs_read_text`, `fs_delete`, `fs_mkdir`, `fs_storage`.
- Performance and bugs: `perf_gfxinfo`, `perf_cpu`, `perf_meminfo`, `bug_capture`.

## Network and device environment

- HTTP and HTTPS proxy: `proxy_start`, `proxy_install_ca`, `proxy_set_device_proxy`, `proxy_requests`, `proxy_curl`, `proxy_export_har`, `proxy_stop`.
- Environment: `battery_set_level`, `set_location`, `set_net_throttle`, `set_dark_theme`, `set_font_scale`, `set_rotation`.
- Emulator snapshots: `snapshot_list`, `snapshot_save`, `snapshot_load`.

## Guidelines

- Keep the `lines` argument of `logcat_dump` small, for example 100.
- Report the real tool error when a device is offline, unauthorized or refuses a command.
"#;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ConfigFormat {
    McpServersHttp,
    McpServersStdio,
    McpServersUrl,
    McpServersHttpUrl,
    McpServersServerUrl,
    VsCodeServers,
    OpenCodeMcp,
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
    pub mcp_outdated: bool,
    pub skill_installed: bool,
    pub skill_outdated: bool,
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
            format: ConfigFormat::McpServersStdio,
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

#[derive(Debug, Clone, PartialEq, Eq)]
enum Endpoint {
    Http { url: String, authorization: Option<String> },
    Stdio { command: String, args: Vec<String> },
}

impl Endpoint {
    fn http(url: &str, token: Option<&str>) -> Self {
        Self::Http { url: url.to_owned(), authorization: token.map(|token| format!("Bearer {token}")) }
    }

    fn current(format: ConfigFormat) -> Result<Self, String> {
        if format == ConfigFormat::McpServersStdio {
            let settings = crate::mcp::settings_path()
                .ok_or_else(|| "a configuracao do servidor MCP ainda nao foi carregada".to_owned())?;
            let (command, args) = crate::mcp_bridge::command_line(&settings)
                .map_err(|e| format!("nao foi possivel localizar o executavel do DroidDock: {e}"))?;
            return Ok(Self::Stdio { command, args });
        }
        let (port, token) = crate::mcp::active_endpoint_config();
        Ok(Self::http(&format!("http://127.0.0.1:{port}/mcp"), token.as_deref()))
    }
}

fn build_json_entry(format: ConfigFormat, endpoint: &Endpoint) -> Value {
    match endpoint {
        Endpoint::Stdio { command, args } => json!({ "command": command, "args": args }),
        Endpoint::Http { url, authorization } => {
            let mut entry = match format {
                ConfigFormat::McpServersHttpUrl => json!({ "httpUrl": url }),
                ConfigFormat::McpServersServerUrl => json!({ "serverUrl": url }),
                ConfigFormat::OpenCodeMcp => json!({ "type": "remote", "url": url, "enabled": true }),
                ConfigFormat::McpServersHttp | ConfigFormat::VsCodeServers => json!({ "type": "http", "url": url }),
                ConfigFormat::McpServersUrl | ConfigFormat::McpServersStdio | ConfigFormat::CodexToml => {
                    json!({ "url": url })
                }
            };
            if let Some(authorization) = authorization {
                entry["headers"] = json!({ "Authorization": authorization });
            }
            entry
        }
    }
}

fn toml_string(line: &str, key: &str) -> Option<String> {
    let value = line.trim().strip_prefix(key)?.trim_start().strip_prefix('=')?.trim();
    let value = value.strip_prefix('"')?.strip_suffix('"')?;
    Some(value.replace("\\\"", "\"").replace("\\\\", "\\"))
}

fn configured_in_toml(content: &str) -> Option<Endpoint> {
    let mut found: Option<(String, Option<String>)> = None;
    let mut inside = false;
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            inside = is_codex_droiddock_header(trimmed);
            if inside {
                found.get_or_insert_with(Default::default);
            }
        } else if let Some((url, authorization)) = found.as_mut().filter(|_| inside) {
            if let Some(value) = toml_string(trimmed, "url") {
                *url = value;
            } else if let Some(value) = toml_string(trimmed, "Authorization") {
                *authorization = Some(value);
            }
        }
    }
    found.map(|(url, authorization)| Endpoint::Http { url, authorization })
}

fn configured_endpoint(format: ConfigFormat, content: &str) -> Option<Endpoint> {
    if format == ConfigFormat::CodexToml {
        return configured_in_toml(content);
    }
    let document: Value = serde_json::from_str(content).ok()?;
    let entry = document.get(json_root_key(format))?.get("droiddock")?;
    let text = |value: Option<&Value>| value.and_then(Value::as_str).map(str::to_owned);
    if let Some(command) = text(entry.get("command")) {
        let args = entry.get("args").and_then(Value::as_array).into_iter().flatten();
        return Some(Endpoint::Stdio { command, args: args.filter_map(|arg| text(Some(arg))).collect() });
    }
    Some(Endpoint::Http {
        url: ["url", "httpUrl", "serverUrl"].iter().find_map(|key| text(entry.get(key))).unwrap_or_default(),
        authorization: text(entry.get("headers").and_then(|headers| headers.get("Authorization"))),
    })
}

fn describe_agent(spec: &AgentSpec) -> DetectedAgent {
    let detected = spec.detect_paths.iter().any(|p| p.exists());
    let configured = fs::read_to_string(&spec.config_path)
        .ok()
        .and_then(|content| configured_endpoint(spec.format, &content))
        .filter(|_| detected);
    let skill = fs::read_to_string(&spec.skill_path).ok();
    DetectedAgent {
        id: spec.id.to_owned(),
        name: spec.name.to_owned(),
        detected,
        mcp_connected: configured.is_some(),
        mcp_outdated: configured.is_some_and(|configured| Endpoint::current(spec.format).is_ok_and(|current| configured != current)),
        skill_installed: skill.is_some(),
        skill_outdated: skill.is_some_and(|skill| skill != DROIDDOCK_SKILL_MD),
        config_path: spec.config_path.display().to_string(),
        skill_path: spec.skill_path.display().to_string(),
    }
}

fn upsert_json_mcp(
    raw: &str,
    format: ConfigFormat,
    endpoint: &Endpoint,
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
    let servers = root_obj
        .entry(key)
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .ok_or_else(|| format!("o campo {key} da configuracao do agente precisa ser um objeto JSON"))?;
    servers.insert("droiddock".to_owned(), build_json_entry(format, endpoint));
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

fn upsert_codex_toml_mcp(raw: &str, url: &str, authorization: Option<&str>) -> String {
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
    if let Some(authorization) = authorization {
        block.push_str("\n[mcp_servers.droiddock.http_headers]\n");
        block.push_str(&format!(
            "Authorization = \"{}\"\n",
            escape_toml_string(authorization)
        ));
    }
    block
}

fn read_config(path: &Path) -> Result<String, String> {
    match fs::read_to_string(path) {
        Ok(content) => Ok(content),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(format!("nao foi possivel ler {}: {e}", path.display())),
    }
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
    let still_used = all_agent_specs()
        .iter()
        .any(|other| other.id != spec.id && other.skill_path == spec.skill_path && describe_agent(other).mcp_connected);
    if still_used || !spec.skill_path.exists() {
        return Ok(false);
    }
    fs::remove_file(&spec.skill_path)
        .map_err(|e| format!("nao foi possivel remover {}: {e}", spec.skill_path.display()))?;
    if let Some(parent) = spec.skill_path.parent() {
        let _ = fs::remove_dir(parent);
    }
    Ok(true)
}

fn find_spec(agent_id: &str) -> Result<AgentSpec, String> {
    all_agent_specs()
        .into_iter()
        .find(|spec| spec.id == agent_id)
        .ok_or_else(|| format!("agente desconhecido: {agent_id}"))
}

#[tauri::command(async)]
pub(crate) fn mcp_detect_agents() -> Result<Vec<DetectedAgent>, String> {
    Ok(all_agent_specs().iter().map(describe_agent).collect())
}

#[tauri::command(async)]
pub(crate) fn mcp_connect_agent(
    agent_id: String,
    install_skill: Option<bool>,
) -> Result<AgentInstallResult, String> {
    let spec = find_spec(agent_id.trim())?;
    let endpoint = Endpoint::current(spec.format)?;
    let existing = read_config(&spec.config_path)?;
    let updated = match (spec.format, &endpoint) {
        (ConfigFormat::CodexToml, Endpoint::Http { url, authorization }) => {
            upsert_codex_toml_mcp(&existing, url, authorization.as_deref())
        }
        (format, endpoint) => upsert_json_mcp(&existing, format, endpoint)?,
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
        let existing = read_config(&spec.config_path)?;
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
            &Endpoint::http("http://127.0.0.1:41735/mcp", Some("tok123")),
        )
        .unwrap();
        let val: Value = serde_json::from_str(&patched).unwrap();
        assert_eq!(val["theme"], json!("dark"));
        assert_eq!(val["mcpServers"]["other"]["command"], json!("npx"));
        assert_eq!(
            val["mcpServers"]["droiddock"]["url"],
            json!("http://127.0.0.1:41735/mcp")
        );
        assert_eq!(
            val["mcpServers"]["droiddock"]["headers"]["Authorization"],
            json!("Bearer tok123")
        );
        let configured = configured_endpoint(ConfigFormat::McpServersHttp, &patched).unwrap();
        assert_eq!(configured, Endpoint::http("http://127.0.0.1:41735/mcp", Some("tok123")));

        let (cleaned, removed) = remove_json_mcp(&patched, ConfigFormat::McpServersHttp).unwrap();
        assert!(removed);
        let val2: Value = serde_json::from_str(&cleaned).unwrap();
        assert_eq!(val2["mcpServers"]["other"]["command"], json!("npx"));
        assert!(val2["mcpServers"].get("droiddock").is_none());
    }

    #[test]
    fn claude_desktop_gets_a_stdio_entry_and_an_old_http_one_counts_as_outdated() {
        let bridge = Endpoint::Stdio {
            command: "C:/DroidDock/droiddock.exe".to_owned(),
            args: vec!["--mcp-stdio".to_owned(), "C:/dados/mcp.json".to_owned()],
        };
        let old = r#"{ "mcpServers": { "droiddock": { "type": "http", "url": "http://127.0.0.1:8765/mcp" } } }"#;
        assert_ne!(configured_endpoint(ConfigFormat::McpServersStdio, old).unwrap(), bridge);
        let patched = upsert_json_mcp(old, ConfigFormat::McpServersStdio, &bridge).unwrap();
        let entry = serde_json::from_str::<Value>(&patched).unwrap()["mcpServers"]["droiddock"].clone();
        assert_eq!(entry["command"], json!("C:/DroidDock/droiddock.exe"));
        assert!(entry.get("url").is_none());
        assert_eq!(configured_endpoint(ConfigFormat::McpServersStdio, &patched).unwrap(), bridge);
    }

    #[test]
    fn a_config_that_cannot_be_understood_is_never_overwritten() {
        let endpoint = Endpoint::http("http://127.0.0.1:41735/mcp", None);
        assert!(upsert_json_mcp("{ // nota\n}", ConfigFormat::McpServersHttp, &endpoint).is_err());
        assert!(upsert_json_mcp(r#"{"mcpServers": []}"#, ConfigFormat::McpServersHttp, &endpoint).is_err());
        let unreadable = std::env::temp_dir().join(format!("droiddock-agent-{}.json", std::process::id()));
        fs::write(&unreadable, [0xFF, 0xFE, b'{', 0]).unwrap();
        assert!(read_config(&unreadable).is_err());
        fs::remove_file(&unreadable).unwrap();
        assert_eq!(read_config(&unreadable).unwrap(), "");
    }

    #[test]
    fn uses_agent_specific_json_schemas_for_vscode_gemini_and_opencode() {
        let vscode = upsert_json_mcp("{}", ConfigFormat::VsCodeServers, &Endpoint::http("http://127.0.0.1:41735/mcp", None)).unwrap();
        let v: Value = serde_json::from_str(&vscode).unwrap();
        assert_eq!(v["servers"]["droiddock"]["type"], json!("http"));

        let gemini = upsert_json_mcp("{}", ConfigFormat::McpServersHttpUrl, &Endpoint::http("http://127.0.0.1:41735/mcp", None)).unwrap();
        let g: Value = serde_json::from_str(&gemini).unwrap();
        assert_eq!(g["mcpServers"]["droiddock"]["httpUrl"], json!("http://127.0.0.1:41735/mcp"));
        let configured = configured_endpoint(ConfigFormat::McpServersHttpUrl, &gemini).unwrap();
        assert_eq!(configured, Endpoint::http("http://127.0.0.1:41735/mcp", None));

        let opencode = upsert_json_mcp("{}", ConfigFormat::OpenCodeMcp, &Endpoint::http("http://127.0.0.1:41735/mcp", None)).unwrap();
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
        let patched = upsert_codex_toml_mcp(initial, "http://127.0.0.1:41735/mcp", Some("Bearer secret"));
        assert!(patched.contains("model = \"gpt-5\""));
        assert!(patched.contains("[mcp_servers.other]"));
        assert!(patched.contains("[mcp_servers.droiddock]"));
        assert!(patched.contains("url = \"http://127.0.0.1:41735/mcp\""));
        assert!(patched.contains("Authorization = \"Bearer secret\""));
        let configured = configured_endpoint(ConfigFormat::CodexToml, &patched).unwrap();
        assert_eq!(configured, Endpoint::http("http://127.0.0.1:41735/mcp", Some("secret")));
        assert_eq!(configured_endpoint(ConfigFormat::CodexToml, initial), None);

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
