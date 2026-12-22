use crate::{connection, json_store, mirror_stream};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::fs;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const PROTOCOL_VERSIONS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
const PORT_SEARCH: u16 = 20;
const SHORT: Duration = Duration::from_secs(12);
const LONG: Duration = Duration::from_secs(320);
const MAX_BODY: usize = 4 * 1024 * 1024;
const DEFAULT_PORT: u16 = 41735;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn stamp() -> String {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or_default()
        .to_string()
}

fn clip(body: &str, max_lines: usize) -> String {
    let lines: Vec<&str> = body.lines().collect();
    if max_lines == 0 || lines.len() <= max_lines {
        return body.trim().to_owned();
    }
    let kept = lines[..max_lines].join("\n");
    format!(
        "{kept}\n... ({} linhas omitidas de {})",
        lines.len() - max_lines,
        lines.len()
    )
}

fn emu_reply(out: &str) -> Result<String, String> {
    let trimmed = out.trim();
    if trimmed.is_empty() {
        return Err("o console do emulador nao respondeu nada".to_owned());
    }
    if trimmed.starts_with("KO") {
        return Err(format!("o console do emulador recusou o comando: {trimmed}"));
    }
    Ok(trimmed.to_owned())
}

fn quiet(cmd: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = cmd.creation_flags(0x0800_0000);
    }
    cmd
}

fn text(body: impl Into<String>) -> Value {
    json!({"content": [{"type": "text", "text": body.into()}]})
}

fn tool_err(body: impl Into<String>) -> Value {
    json!({"content": [{"type": "text", "text": body.into()}], "isError": true})
}

fn json_result(value: Value) -> Value {
    text(serde_json::to_string_pretty(&value).unwrap_or_else(|_| "{}".to_owned()))
}

fn base64(bytes: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn png_size(path: &Path) -> Option<(u32, u32)> {
    let bytes = fs::read(path).ok()?;
    if bytes.len() < 24 || &bytes[..8] != b"\x89PNG\r\n\x1a\n" || &bytes[12..16] != b"IHDR" {
        return None;
    }
    let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    Some((width, height))
}

fn pick_prop(props: &str, key: &str) -> String {
    let needle = format!("[{key}]");
    for line in props.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix(&needle) {
            let rest = rest.trim();
            let rest = rest.strip_prefix(':').unwrap_or(rest).trim();
            return rest.trim_matches(|c| c == '[' || c == ']').trim().to_owned();
        }
    }
    String::new()
}

fn sanitize_name(value: &str) -> String {
    let cleaned: String = value
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_' { c } else { '-' })
        .collect();
    let trimmed = cleaned.trim_matches('.').trim_matches('-').to_owned();
    if trimmed.is_empty() { "droiddock".to_owned() } else { trimmed }
}

fn valid_token(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.')
}
fn param_desc(name: &str) -> &'static str {
    match name {
        "serial" => "Serial adb; omitido usa o unico dispositivo ligado",
        "cmd" => "Comando a executar",
        "name" => "Nome",
        "image" => "Pacote do SDK (ex.: system-images;android-35;google_apis;x86_64)",
        "package" => "Nome do pacote Android (ex.: com.exemplo.app)",
        "path" => "Caminho",
        "local" => "Caminho local na maquina",
        "remote" => "Caminho no dispositivo",
        "lines" => "Quantidade de linhas",
        "limit" => "Limite de itens",
        "count" => "Quantidade de itens",
        "on" => "true liga, false desliga",
        "level" => "Valor numerico",
        "scale" => "Fator de escala",
        "temperature" => "Temperatura em decimos de grau Celsius",
        "key" => "Chave",
        "value" => "Valor",
        "ns" => "Namespace de settings: system, secure ou global",
        "action" => "Action do intent (ex.: android.intent.action.VIEW)",
        "data" => "URI de dados do intent",
        "type" => "MIME type do intent",
        "extras" => "Extras do intent no formato chave=valor, separados por virgula",
        "flags" => "Flags do intent, separadas por virgula",
        "x" => "Coordenada X em pixels",
        "y" => "Coordenada Y em pixels",
        "text" => "Texto a digitar ou a procurar na tela, conforme a tool",
        "rotation" => "0 retrato, 1 paisagem, 2 retrato invertido, 3 paisagem invertida",
        "kind" => "Variante de rede: full, gsm, gprs, edge, umts, hsdpa, lte",
        "profile" => "Perfil de throttling: none, gsm, gprs, edge, umts, hsdpa, lte, 2g, 3g, 4g, 5g",
        "button" => "Botao fisico, por exemplo back, home, recents, power, volume_up, enter ou delete",
        "x1" => "Coordenada X inicial em pixels",
        "y1" => "Coordenada Y inicial em pixels",
        "x2" => "Coordenada X final em pixels",
        "y2" => "Coordenada Y final em pixels",
        "durationMs" => "Duracao do gesto em milissegundos",
        "number" => "Numero de telefone",
        "message" => "Corpo da mensagem",
        "host" => "Host (10.0.2.2 e o host visto de dentro do emulador)",
        "port" => "Porta TCP",
        "id" => "Identificador da requisicao capturada",
        "filter" => "Filtro de texto",
        "sensor" => "Nome do sensor no console do emulador",
        "tz" => "Timezone IANA (ex.: America/Sao_Paulo)",
        "locale" => "Locale BCP-47 (ex.: pt-BR)",
        "lon" => "Longitude decimal",
        "lat" => "Latitude decimal",
        "alt" => "Altitude em metros",
        "speed" => "Velocidade em nos",
        "seconds" => "Duracao em segundos",
        "actions" => "Linha do tempo de acoes, uma por item",
        "args" => "Argumentos extra do scrcpy",
        "maxBytes" => "Tamanho maximo a ler, em bytes",
        "thirdPartyOnly" => "true lista apenas apps de terceiros",
        _ => "Parametro da tool",
    }
}

fn build_schema(spec: &str) -> Value {
    let mut properties = Map::new();
    let mut required: Vec<Value> = Vec::new();
    for token in spec.split(',').map(str::trim).filter(|t| !t.is_empty()) {
        let (raw_name, kind) = token.split_once(':').unwrap_or((token, "s"));
        let optional = raw_name.starts_with('?');
        let name = raw_name.trim_start_matches('?');
        let ty = match kind {
            "i" => "integer",
            "n" => "number",
            "b" => "boolean",
            "a" => "array",
            _ => "string",
        };
        let mut schema = json!({"type": ty, "description": param_desc(name)});
        if ty == "array" {
            schema["items"] = json!({"type": "string"});
        }
        properties.insert(name.to_owned(), schema);
        if !optional && name != "serial" {
            required.push(json!(name));
        }
    }
    let mut out = json!({
        "type": "object",
        "properties": Value::Object(properties),
        "additionalProperties": false,
    });
    if !required.is_empty() {
        out["required"] = Value::Array(required);
    }
    out
}

const TOOLS: &[(&str, &str, &str)] = &[
    ("devices_list", "Lista os dispositivos adb ligados (adb devices -l).", ""),
    ("device_info", "Modelo, versao do Android, SDK, ABIs e fingerprint do dispositivo.", "serial"),
    ("device_resolution", "Resolucao e densidade reais da tela (wm size / wm density).", "serial"),
    ("device_top_activity", "Activity em foco no dispositivo.", "serial"),
    ("device_screenshot", "Captura a tela como PNG e grava em Documents\\DroidDock.", "?name,serial"),
    ("shell", "Executa um comando cru no shell do dispositivo (adb shell).", "cmd,serial"),
    ("emu_console", "Executa um comando no console do emulador (adb emu).", "cmd,serial"),
    ("avd_list", "Lista os AVDs instalados e quais estao rodando.", ""),
    ("avd_start", "Inicia um AVD numa janela do emulador.", "name"),
    ("avd_stop", "Derruba o emulador pelo console (adb emu kill).", "serial"),
    ("avd_create", "Cria um AVD a partir de uma imagem de sistema.", "name,image"),
    ("avd_delete", "Apaga um AVD.", "name"),
    ("emulator_info", "Versao do emulador instalado e atualizacao disponivel.", ""),
    ("sdk_status", "Caminho do SDK do Android e ferramentas de linha de comando.", ""),
    ("mirror_status", "Espelhamentos abertos no DroidDock e a janela externa aberta pelo MCP.", ""),
    ("mirror_start", "Abre o espelhamento scrcpy numa janela externa.", "?args,serial"),
    ("mirror_stop", "Fecha a janela de espelhamento.", ""),
    ("mirror_screenshot", "Captura a tela que esta sendo espelhada.", "?name,serial"),
    ("mirror_scrcpy_command", "Comando scrcpy reproduzivel para o dispositivo.", "?args,serial"),
    ("logcat_dump", "Ultimas linhas do logcat em formato threadtime.", "?lines,serial"),
    ("logcat_clear", "Limpa o buffer do logcat.", "serial"),
    ("logcat_crash", "Ultimas linhas do buffer de crash.", "?lines,serial"),
    ("logcat_by_package", "Logcat filtrado pelo PID de um pacote.", "package,?lines,serial"),
    ("logcat_buffer_size", "Tamanho atual dos buffers de log.", "serial"),
    ("state_battery", "Estado da bateria (dumpsys battery).", "serial"),
    ("state_connectivity", "WiFi, dados moveis, modo aviao e Bluetooth.", "serial"),
    ("state_cellular", "Estado da rede celular (dumpsys telephony.registry).", "serial"),
    ("state_sensors", "Sensores disponiveis no dispositivo.", "serial"),
    ("state_display", "Rotacao, tamanho, densidade, escala de fonte e tema.", "serial"),
    ("state_location", "Provedores e ultima localizacao conhecida.", "serial"),
    ("settings_get", "Le uma setting do Android.", "ns,key,serial"),
    ("settings_put", "Escreve uma setting do Android.", "ns,key,value,serial"),
    ("set_airplane_mode", "Liga ou desliga o modo aviao.", "on,serial"),
    ("set_wifi", "Liga ou desliga o WiFi.", "on,serial"),
    ("set_mobile_data", "Liga ou desliga os dados moveis.", "on,serial"),
    ("set_bluetooth", "Liga ou desliga o Bluetooth (cmd bluetooth_manager).", "on,serial"),
    ("battery_set_level", "Define o nivel da bateria (0-100).", "level,serial"),
    ("battery_set_charging", "Marca a bateria como carregando ou descarregando.", "on,serial"),
    ("battery_set_ac", "Liga ou desliga o carregador AC/USB simulado.", "on,serial"),
    ("battery_set_temperature", "Define a temperatura da bateria (decimos de grau).", "temperature,serial"),
    ("battery_reset", "Restaura a bateria para o estado real.", "serial"),
    ("battery_set_saver", "Liga ou desliga a economia de bateria.", "on,serial"),
    ("set_font_scale", "Escala de fonte do sistema.", "scale,serial"),
    ("set_dark_theme", "Tema escuro do sistema (cmd uimode night).", "on,serial"),
    ("set_timezone", "Timezone do dispositivo (setprop persist.sys.timezone).", "tz,serial"),
    ("set_locale", "Locale do dispositivo; exige reinicio para valer.", "locale,serial"),
    ("set_demo_mode", "Modo demonstracao da status bar.", "on,serial"),
    ("set_rotation", "Fixa a rotacao da tela.", "rotation,serial"),
    ("set_network_type", "Tipo de rede celular do emulador (emu network data).", "kind,serial"),
    ("set_gsm_signal", "Nivel de sinal GSM do emulador (emu gsm signal).", "level,serial"),
    ("set_location", "Define a localizacao (emu geo fix).", "lon,lat,?alt,?speed,serial"),
    ("set_net_throttle", "Aplica throttling de rede (emu network speed/delay).", "profile,serial"),
    ("keyevent", "Envia um keyevent do Android.", "key,serial"),
    ("hardware_button", "Aciona um botao de hardware amigavel.", "button,serial"),
    ("incoming_call", "Simula uma chamada recebida (emu gsm call).", "number,serial"),
    ("send_sms", "Abre o app de SMS com destinatario e texto.", "number,message,serial"),
    ("sensor_set", "Escreve um valor num sensor pelo console do emulador.", "sensor,value,serial"),
    ("apps_list", "Lista os pacotes instalados.", "?filter,?thirdPartyOnly,serial"),
    ("app_detail", "Detalhe de um pacote (dumpsys package).", "package,serial"),
    ("app_permissions", "Permissoes requisitadas e concedidas.", "package,serial"),
    ("app_activities", "Activities declaradas pelo pacote.", "package,serial"),
    ("app_install_info", "Versao, minSdk, targetSdk, primeira instalacao e assinatura.", "package,serial"),
    ("app_launch", "Inicia um pacote pela activity launcher.", "package,serial"),
    ("app_stop", "Forca a parada de um pacote (am force-stop).", "package,serial"),
    ("app_clear_data", "Limpa os dados de um pacote (pm clear).", "package,serial"),
    ("app_uninstall", "Desinstala um pacote.", "package,serial"),
    ("app_install", "Instala um APK a partir de um caminho local.", "path,serial"),
    ("intent_send", "Dispara um intent com am start.", "action,?data,?type,?extras,?flags,serial"),
    ("intent_presets", "Lista os presets de intent do DroidDock.", ""),
    ("fs_list", "Lista um diretorio do dispositivo.", "path,serial"),
    ("fs_push", "Envia um arquivo local para o dispositivo.", "local,remote,serial"),
    ("fs_pull", "Traz um arquivo do dispositivo para a maquina.", "remote,?local,serial"),
    ("fs_delete", "Apaga um arquivo ou diretorio do dispositivo.", "path,serial"),
    ("fs_mkdir", "Cria um diretorio no dispositivo.", "path,serial"),
    ("fs_storage", "Uso de armazenamento interno.", "serial"),
    ("fs_hash", "SHA-256 (com fallback MD5) de um arquivo do dispositivo.", "path,serial"),
    ("fs_read_text", "Le um arquivo de texto do dispositivo.", "path,?maxBytes,serial"),
    ("snapshot_list", "Lista os snapshots do AVD.", "serial"),
    ("snapshot_save", "Salva um snapshot do AVD.", "name,serial"),
    ("snapshot_load", "Carrega um snapshot do AVD.", "name,serial"),
    ("snapshot_delete", "Apaga um snapshot do AVD.", "name,serial"),
    ("perf_gfxinfo", "Frames e jank por pacote (dumpsys gfxinfo).", "?package,serial"),
    ("perf_meminfo", "Uso de memoria (dumpsys meminfo).", "?package,serial"),
    ("perf_cpu", "Top de CPU por processo.", "?count,serial"),
    ("perf_proc_stats", "Estatisticas de processos (dumpsys procstats).", "serial"),
    ("a11y_dump", "Hierarquia da UI atual (uiautomator dump).", "serial"),
    ("a11y_tap", "Toque por coordenadas.", "x,y,serial"),
    ("a11y_tap_text", "Toque no elemento cujo texto casa com a busca.", "text,serial"),
    ("a11y_find", "Lista os elementos cujo texto, descricao ou id casa com a busca, com bounds e centro.", "text,serial"),
    ("input_swipe", "Arrasta de um ponto a outro. Serve para rolar listas e fazer gestos.", "x1:i,y1:i,x2:i,y2:i,?durationMs:i,serial"),
    ("input_text", "Digita um texto no campo em foco.", "text,serial"),
    ("a11y_audit_basic", "Auditoria real sobre a hierarquia: alvos de toque, rotulos e ids.", "serial"),
    ("design_geometry", "Geometria real da tela para o overlay de design.", "serial"),
    ("design_capture", "Salva a tela atual como referencia de design.", "?name,serial"),
    ("design_reference_list", "Lista as referencias de design salvas, com dimensoes.", ""),
    ("bug_capture", "Bundle de bug (video + logcat + linha do tempo + metadata) em zip.", "?seconds,?actions,serial"),
    ("bug_metadata", "Modelo, SDK, activity atual e hora para o bundle de bug.", "serial"),
    ("catalog_images", "Imagens de sistema disponiveis e instaladas (sdkmanager --list).", ""),
    ("catalog_install", "Instala um pacote do SDK pelo mesmo fluxo do app.", "package"),
    ("catalog_installed", "Pacotes do SDK ja instalados (sdkmanager --list_installed).", ""),
    ("proxy_status", "Estado do proxy MITM local (porta, capturas, CA).", ""),
    ("proxy_start", "Inicia o proxy MITM em 127.0.0.1.", "?port"),
    ("proxy_stop", "Para o proxy MITM.", ""),
    ("proxy_requests", "Requisicoes capturadas pelo proxy.", "?limit"),
    ("proxy_clear", "Limpa as capturas do proxy.", ""),
    ("proxy_export_har", "Exporta as capturas como HAR 1.2.", "path"),
    ("proxy_curl", "Comando cURL de uma requisicao capturada.", "id"),
    ("proxy_ca_info", "Caminho e fingerprint da CA local do proxy.", ""),
    ("proxy_install_ca", "Instala a CA do proxy no dispositivo, com status real.", "serial"),
    ("proxy_set_device_proxy", "Aponta o proxy HTTP do dispositivo para o proxy local.", "host,port,serial"),
    ("mcp_server_info", "Endpoint, porta e contagem de tools deste servidor MCP.", ""),
];

pub(crate) fn tool_catalog() -> Vec<Value> {
    TOOLS
        .iter()
        .map(|(name, description, spec)| {
            json!({
                "name": name,
                "description": description,
                "inputSchema": build_schema(spec),
            })
        })
        .collect()
}

const HARDWARE_BUTTONS: &[(&str, &str)] = &[
    ("back", "KEYCODE_BACK"),
    ("home", "KEYCODE_HOME"),
    ("recents", "KEYCODE_APP_SWITCH"),
    ("overview", "KEYCODE_APP_SWITCH"),
    ("app_switch", "KEYCODE_APP_SWITCH"),
    ("menu", "KEYCODE_MENU"),
    ("power", "KEYCODE_POWER"),
    ("wake", "KEYCODE_WAKEUP"),
    ("sleep", "KEYCODE_SLEEP"),
    ("volume_up", "KEYCODE_VOLUME_UP"),
    ("volume_down", "KEYCODE_VOLUME_DOWN"),
    ("mute", "KEYCODE_VOLUME_MUTE"),
    ("camera", "KEYCODE_CAMERA"),
    ("enter", "KEYCODE_ENTER"),
    ("escape", "KEYCODE_ESCAPE"),
    ("esc", "KEYCODE_ESCAPE"),
    ("delete", "KEYCODE_FORWARD_DEL"),
    ("del", "KEYCODE_FORWARD_DEL"),
    ("backspace", "KEYCODE_DEL"),
    ("tab", "KEYCODE_TAB"),
    ("media_play_pause", "KEYCODE_MEDIA_PLAY_PAUSE"),
    ("media_next", "KEYCODE_MEDIA_NEXT"),
    ("media_previous", "KEYCODE_MEDIA_PREVIOUS"),
];

struct ExternalMirror {
    child: Child,
    serial: String,
}

static MIRROR: Mutex<Option<ExternalMirror>> = Mutex::new(None);

fn external_mirror() -> MutexGuard<'static, Option<ExternalMirror>> {
    let mut slot = lock(&MIRROR);
    let ended = slot.as_mut().is_some_and(|mirror| !matches!(mirror.child.try_wait(), Ok(None)));
    if ended {
        *slot = None;
    }
    slot
}

fn sole_device(online: &[(String, String)]) -> Result<String, String> {
    let mut phones: Vec<(&str, &str)> = Vec::new();
    for (serial, identity) in online {
        if !phones.iter().any(|(_, known)| known == identity) {
            phones.push((serial, identity));
        }
    }
    match phones.as_slice() {
        [] => Err("nenhum dispositivo adb ligado -- ligue um emulador/aparelho ou passe 'serial'".to_owned()),
        [(serial, _)] => Ok((*serial).to_owned()),
        several => {
            let serials: Vec<&str> = several.iter().map(|(serial, _)| *serial).collect();
            Err(format!(
                "ha {} dispositivos ligados, informe 'serial' com um destes valores: {}",
                several.len(),
                serials.join(", ")
            ))
        }
    }
}

struct Ctx {
    state: crate::AppState,
    sdk: Option<PathBuf>,
    port: u16,
    started: Instant,
    token: Option<String>,
}

impl Ctx {
    fn new(binaries: PathBuf) -> Self {
        Self {
            state: crate::AppState::minimal(binaries),
            sdk: crate::sdk_root(),
            port: 0,
            started: Instant::now(),
            token: None,
        }
    }

    fn adb(&self, args: &[&str], timeout: Duration) -> Result<String, String> {
        crate::run_adb_with_timeout(&self.state, args, timeout)
    }

    fn sh(&self, serial: &str, command: &str, timeout: Duration) -> Result<String, String> {
        crate::adb_client::exec_shell(serial, command, timeout.as_millis() as u64)
    }

    fn emu(&self, serial: &str, command: &str) -> Result<String, String> {
        emu_reply(&self.adb(&["-s", serial, "emu", command], SHORT)?)
    }

    fn sdk_root(&self) -> Result<&Path, String> {
        self.sdk.as_deref().ok_or_else(|| {
            "SDK do Android nao encontrado: defina ANDROID_HOME ou instale os cmdline-tools em %LOCALAPPDATA%\\Android\\Sdk".to_owned()
        })
    }

    fn sdk_tool(&self, name: &str) -> Result<PathBuf, String> {
        let root = self.sdk_root()?;
        crate::sdk_tool(root, name).ok_or_else(|| {
            format!(
                "'{name}' nao esta instalado em {} -- instale o pacote cmdline-tools;latest",
                root.display()
            )
        })
    }

    fn sdk_run(&self, name: &str, args: &[&str], timeout: Duration) -> Result<String, String> {
        let tool = self.sdk_tool(name)?;
        crate::run_sdk_tool(&tool, args, timeout)
    }

    fn emulator_exe(&self) -> Result<PathBuf, String> {
        let root = self.sdk_root()?;
        let exe = root.join("emulator").join("emulator.exe");
        if exe.exists() {
            Ok(exe)
        } else {
            Err(format!("emulator.exe nao encontrado em {}", exe.display()))
        }
    }

    fn devices(&self) -> Result<Vec<Value>, String> {
        let out = crate::adb_client::host_query("host:devices", SHORT)
            .or_else(|_| self.adb(&["devices"], SHORT))?;
        let mut list = Vec::new();
        for line in out.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with("List of devices") || line.starts_with('*') {
                continue;
            }
            let mut cols = line.split_whitespace();
            let serial = cols.next().unwrap_or("").to_owned();
            let state = cols.next().unwrap_or("").to_owned();
            if serial.is_empty() {
                continue;
            }
            list.push(json!({"serial": serial, "state": state}));
        }
        Ok(list)
    }

    fn serial(&self, args: &Value) -> Result<String, String> {
        if let Some(value) = args
            .get("serial")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|v| !v.is_empty())
        {
            return Ok(value.to_owned());
        }
        let roster = connection::roster();
        if roster.tracking {
            return sole_device(&roster.reachable());
        }
        let online: Vec<(String, String)> = self
            .devices()?
            .into_iter()
            .filter(|device| device["state"] == json!("device"))
            .filter_map(|device| device["serial"].as_str().map(|serial| (serial.to_owned(), serial.to_owned())))
            .collect();
        sole_device(&online)
    }

    fn screenshot_png(&self, serial: &str) -> Result<Vec<u8>, String> {
        let bytes = crate::adb_client::exec_bytes(
            serial,
            "exec:screencap -p",
            SHORT.as_millis() as u64,
        )?;
        if bytes.len() < 8 {
            return Err("o dispositivo devolveu um screenshot vazio".to_owned());
        }
        if bytes.len() > 24 * 1024 * 1024 {
            return Err(format!("screenshot grande demais: {} bytes", bytes.len()));
        }
        Ok(bytes)
    }

    fn save_png(&self, prefix: &str, name: Option<&str>, bytes: &[u8]) -> Result<PathBuf, String> {
        let dir = crate::devtools::export_dir()?;
        let file = format!(
            "{prefix}-{}-{}.png",
            stamp(),
            sanitize_name(name.unwrap_or(prefix))
        );
        let path = dir.join(file);
        fs::write(&path, bytes).map_err(|e| format!("nao foi possivel gravar {}: {e}", path.display()))?;
        Ok(path)
    }
}
fn require_token(value: &str, what: &str) -> Result<String, String> {
    if valid_token(value) {
        Ok(value.to_owned())
    } else {
        Err(format!("{what} invalido: '{value}' (use apenas letras, digitos, ponto, hifen e _)"))
    }
}

fn require_package(value: &str) -> Result<String, String> {
    if value.contains('.') && valid_token(value) {
        Ok(value.to_owned())
    } else {
        Err(format!("nome de pacote invalido: '{value}'"))
    }
}

fn call_tool(ctx: &Ctx, name: &str, args: &Value) -> Result<Value, String> {
    let serial = || ctx.serial(args);
    let s = |key: &str| -> Result<String, String> {
        args.get(key)
            .and_then(Value::as_str)
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
            .ok_or_else(|| format!("o parametro '{key}' e obrigatorio"))
    };
    let o = |key: &str| -> Option<String> {
        args.get(key)
            .and_then(Value::as_str)
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
    };
    let i = |key: &str| -> Option<i64> { args.get(key).and_then(Value::as_i64) };
    let f = |key: &str| -> Option<f64> { args.get(key).and_then(Value::as_f64) };
    let truthy = |key: &str| -> Result<bool, String> {
        args.get(key)
            .and_then(Value::as_bool)
            .ok_or_else(|| format!("o parametro '{key}' e obrigatorio e deve ser true ou false"))
    };
    let arr = |key: &str| -> Vec<String> {
        args.get(key)
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default()
    };
    let on_off = |key: &str| -> Result<&'static str, String> {
        Ok(if truthy(key)? { "enable" } else { "disable" })
    };

    match name {
        "devices_list" => Ok(text(ctx.adb(&["devices", "-l"], SHORT)?)),
        "device_info" => {
            let serial = serial()?;
            let props = ctx.sh(&serial, "getprop", SHORT)?;
            Ok(json_result(json!({
                "serial": serial,
                "model": pick_prop(&props, "ro.product.model"),
                "manufacturer": pick_prop(&props, "ro.product.manufacturer"),
                "android": pick_prop(&props, "ro.build.version.release"),
                "sdk": pick_prop(&props, "ro.build.version.sdk"),
                "abis": pick_prop(&props, "ro.product.cpu.abilist"),
                "fingerprint": pick_prop(&props, "ro.build.fingerprint"),
                "isEmulator": props.contains("[ro.kernel.qemu]: [1]"),
            })))
        }
        "device_resolution" => {
            let serial = serial()?;
            let size = ctx.sh(&serial, "wm size", SHORT)?;
            let density = ctx.sh(&serial, "wm density", SHORT)?;
            Ok(json_result(json!({
                "serial": serial,
                "size": size.trim(),
                "density": density.trim(),
            })))
        }
        "device_top_activity" => {
            let serial = serial()?;
            let out = ctx.sh(&serial, "dumpsys activity activities", SHORT)?;
            let line = out
                .lines()
                .find(|l| l.contains("mResumedActivity") || l.contains("topResumedActivity"))
                .unwrap_or("")
                .trim()
                .to_owned();
            Ok(text(if line.is_empty() { clip(&out, 40) } else { line }))
        }
        "device_screenshot" => {
            let serial = serial()?;
            let bytes = ctx.screenshot_png(&serial)?;
            let path = ctx.save_png("screen", o("name").as_deref(), &bytes)?;
            Ok(json!({
                "content": [
                    {"type": "text", "text": format!("captura salva em {} ({} bytes)", path.display(), bytes.len())},
                    {"type": "image", "data": base64(&bytes), "mimeType": "image/png"}
                ]
            }))
        }
        "shell" => {
            let serial = serial()?;
            Ok(text(ctx.sh(&serial, &s("cmd")?, SHORT)?))
        }
        "emu_console" => {
            let serial = serial()?;
            Ok(text(ctx.emu(&serial, &s("cmd")?)?))
        }
        "avd_list" => {
            let exe = ctx.emulator_exe()?;
            let out = crate::run_sdk_tool(&exe, &["-list-avds"], SHORT)?;
            let avds: Vec<Value> = out
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty() && !line.starts_with("INFO"))
                .map(|line| json!(line))
                .collect();
            let mut running = Vec::new();
            for device in ctx.devices()? {
                let Some(serial) = device["serial"].as_str() else { continue };
                if let Ok(reply) = ctx.emu(serial, "avd name") {
                    let avd = reply
                        .lines()
                        .map(str::trim)
                        .find(|line| !line.is_empty() && *line != "OK")
                        .unwrap_or("");
                    running.push(json!({"serial": serial, "avd": avd}));
                }
            }
            Ok(json_result(json!({
                "emulator": exe.display().to_string(),
                "avds": avds,
                "running": running,
            })))
        }
        "avd_start" => {
            let name = require_token(&s("name")?, "nome do AVD")?;
            let exe = ctx.emulator_exe()?;
            let mut cmd = Command::new(&exe);
            cmd.arg("-avd").arg(&name);
            if let Some(parent) = exe.parent() {
                cmd.current_dir(parent);
            }
            quiet(&mut cmd);
            let child = cmd
                .spawn()
                .map_err(|e| format!("nao foi possivel iniciar o AVD '{name}': {e}"))?;
            Ok(text(format!(
                "emulador do AVD '{name}' iniciado em segundo plano (pid {}); use devices_list ate aparecer 'device'",
                child.id()
            )))
        }
        "avd_stop" => {
            let serial = serial()?;
            Ok(text(format!("{serial}: {}", ctx.emu(&serial, "kill")?)))
        }
        "avd_create" => {
            let name = require_token(&s("name")?, "nome do AVD")?;
            let image = require_token(&s("image")?, "imagem de sistema")?;
            let out = ctx.sdk_run(
                "avdmanager",
                &["create", "avd", "-n", &name, "-k", &image, "-d", "pixel_6", "--force"],
                LONG,
            )?;
            Ok(json_result(json!({"avd": name, "image": image, "output": out})))
        }
        "avd_delete" => {
            let name = require_token(&s("name")?, "nome do AVD")?;
            let out = ctx.sdk_run("avdmanager", &["delete", "avd", "-n", &name], LONG)?;
            Ok(json_result(json!({"avd": name, "output": out})))
        }
        "emulator_info" => {
            let exe = ctx.emulator_exe()?;
            let version = crate::run_sdk_tool(&exe, &["-version"], SHORT).unwrap_or_default();
            let revision = exe
                .parent()
                .map(|dir| dir.join("source.properties"))
                .and_then(|path| fs::read_to_string(path).ok())
                .and_then(|body| {
                    body.lines().find_map(|line| {
                        line.trim()
                            .strip_prefix("Pkg.Revision=")
                            .map(|value| value.trim().to_owned())
                    })
                })
                .unwrap_or_default();
            Ok(json_result(json!({
                "path": exe.display().to_string(),
                "revision": revision,
                "version": clip(&version, 12),
                "note": "use catalog_images para conferir se existe uma revisao mais nova do pacote emulator",
            })))
        }
        "sdk_status" => {
            let root = ctx.sdk.clone();
            let resolved = root.as_ref().map(|r| r.display().to_string());
            let found = |name: &str| -> Option<String> {
                root.as_deref()
                    .and_then(|r| crate::sdk_tool(r, name))
                    .map(|p| p.display().to_string())
            };
            Ok(json_result(json!({
                "androidHome": std::env::var("ANDROID_HOME").unwrap_or_default(),
                "androidSdkRoot": std::env::var("ANDROID_SDK_ROOT").unwrap_or_default(),
                "resolvedRoot": resolved,
                "sdkmanager": found("sdkmanager"),
                "avdmanager": found("avdmanager"),
                "adb": crate::adb_exe(&ctx.state).display().to_string(),
                "scrcpy": ctx.state.binaries_dir.join("scrcpy.exe").display().to_string(),
            })))
        }
        "mirror_status" => {
            let external = external_mirror()
                .as_ref()
                .map(|mirror| json!({"serial": mirror.serial, "pid": mirror.child.id()}));
            let sessions = mirror_stream::views();
            Ok(json_result(json!({
                "running": external.is_some() || !sessions.is_empty(),
                "sessions": sessions,
                "external": external,
            })))
        }
        "mirror_start" => {
            let serial = serial()?;
            if external_mirror().is_some() {
                return Err("ja existe uma janela de espelhamento aberta pelo MCP -- pare antes de abrir outra".to_owned());
            }
            let exe = ctx.state.binaries_dir.join("scrcpy.exe");
            if !exe.exists() {
                return Err(format!("scrcpy.exe nao encontrado em {}", exe.display()));
            }
            let mut cmd = Command::new(&exe);
            cmd.arg("-s").arg(&serial);
            if let Some(extra) = o("args") {
                for token in extra.split_whitespace() {
                    cmd.arg(token);
                }
            }
            cmd.current_dir(&ctx.state.binaries_dir);
            quiet(&mut cmd);
            let child = cmd
                .spawn()
                .map_err(|e| format!("nao foi possivel iniciar o scrcpy: {e}"))?;
            let pid = child.id();
            *external_mirror() = Some(ExternalMirror { child, serial: serial.clone() });
            Ok(text(format!(
                "scrcpy aberto numa janela externa para {serial} (pid {pid})"
            )))
        }
        "mirror_stop" => {
            let taken = external_mirror().take();
            match taken {
                Some(mut mirror) => {
                    let _ = mirror.child.kill();
                    let _ = mirror.child.wait();
                    Ok(text("janela de espelhamento do MCP fechada"))
                }
                None => Err("nenhuma janela de espelhamento aberta pelo MCP".to_owned()),
            }
        }
        "mirror_screenshot" => {
            let serial = serial()?;
            let bytes = ctx.screenshot_png(&serial)?;
            let path = ctx.save_png("mirror", o("name").as_deref(), &bytes)?;
            Ok(json!({
                "content": [
                    {"type": "text", "text": format!("captura do espelho salva em {}", path.display())},
                    {"type": "image", "data": base64(&bytes), "mimeType": "image/png"}
                ]
            }))
        }
        "mirror_scrcpy_command" => {
            let serial = serial()?;
            let extra = o("args").unwrap_or_default();
            Ok(text(format!("scrcpy -s {serial} {extra}").trim().to_owned()))
        }
        "logcat_dump" => {
            let serial = serial()?;
            let lines = i("lines").unwrap_or(400).clamp(1, 20000).to_string();
            let out = ctx.adb(
                &["-s", serial.as_str(), "logcat", "-d", "-v", "threadtime", "-t", &lines],
                LONG,
            )?;
            Ok(text(if out.trim().is_empty() {
                "(o buffer de logcat esta vazio)".to_owned()
            } else {
                out
            }))
        }
        "logcat_clear" => {
            let serial = serial()?;
            ctx.adb(&["-s", serial.as_str(), "logcat", "-c"], SHORT)?;
            Ok(text("buffer de logcat limpo"))
        }
        "logcat_crash" => {
            let serial = serial()?;
            let lines = i("lines").unwrap_or(200).clamp(1, 5000).to_string();
            let out = ctx.adb(
                &["-s", serial.as_str(), "logcat", "-d", "-b", "crash", "-v", "threadtime", "-t", &lines],
                LONG,
            )?;
            Ok(text(if out.trim().is_empty() {
                "(nenhum crash no buffer de crash)".to_owned()
            } else {
                out
            }))
        }
        "logcat_by_package" => {
            let serial = serial()?;
            let package = require_package(&s("package")?)?;
            let pid_out = ctx.sh(&serial, &format!("pidof {package}"), SHORT)?;
            let pid = pid_out.split_whitespace().next().unwrap_or("").to_owned();
            if pid.is_empty() {
                return Err(format!("o pacote '{package}' nao esta rodando (pidof nao devolveu PID)"));
            }
            let lines = i("lines").unwrap_or(300).clamp(1, 20000).to_string();
            let out = ctx.adb(
                &["-s", serial.as_str(), "logcat", "-d", "--pid", &pid, "-v", "threadtime", "-t", &lines],
                LONG,
            )?;
            Ok(text(format!("pid de {package}: {pid}\n{out}")))
        }
        "logcat_buffer_size" => {
            let serial = serial()?;
            Ok(text(ctx.adb(&["-s", serial.as_str(), "logcat", "-g"], SHORT)?))
        }
        "state_battery" => {
            let serial = serial()?;
            Ok(text(ctx.sh(&serial, "dumpsys battery", SHORT)?))
        }
        "state_connectivity" => {
            let serial = serial()?;
            let read = |key: &str| {
                ctx.sh(&serial, &format!("settings get global {key}"), SHORT)
                    .map(|value| value.trim().to_owned())
                    .unwrap_or_else(|e| format!("indisponivel: {e}"))
            };
            Ok(json_result(json!({
                "serial": serial,
                "airplaneModeOn": read("airplane_mode_on"),
                "wifiOn": read("wifi_on"),
                "mobileDataOn": read("mobile_data"),
                "bluetoothOn": read("bluetooth_on"),
            })))
        }
        "state_cellular" => {
            let serial = serial()?;
            Ok(text(clip(&ctx.sh(&serial, "dumpsys telephony.registry", SHORT)?, 60)))
        }
        "state_sensors" => {
            let serial = serial()?;
            Ok(text(clip(&ctx.sh(&serial, "dumpsys sensorservice", SHORT)?, 80)))
        }
        "state_display" => {
            let serial = serial()?;
            let read = |cmd: &str| {
                ctx.sh(&serial, cmd, SHORT)
                    .map(|value| value.trim().to_owned())
                    .unwrap_or_else(|e| format!("indisponivel: {e}"))
            };
            Ok(json_result(json!({
                "serial": serial,
                "size": read("wm size"),
                "density": read("wm density"),
                "fontScale": read("settings get system font_scale"),
                "darkTheme": read("cmd uimode night"),
                "rotation": read("settings get system user_rotation"),
                "autoRotate": read("settings get system accelerometer_rotation"),
                "locale": read("getprop persist.sys.locale"),
                "timezone": read("getprop persist.sys.timezone"),
            })))
        }
        "state_location" => {
            let serial = serial()?;
            let providers = ctx
                .sh(&serial, "settings get secure location_providers_allowed", SHORT)
                .unwrap_or_default();
            let dump = ctx.sh(&serial, "dumpsys location", SHORT).unwrap_or_default();
            let last = dump
                .lines()
                .find(|line| line.contains("last location"))
                .unwrap_or("")
                .trim()
                .to_owned();
            Ok(json_result(json!({
                "serial": serial,
                "providers": providers.trim(),
                "lastKnown": last,
            })))
        }
        "settings_get" => {
            let serial = serial()?;
            let ns = require_token(&s("ns")?, "namespace")?;
            let key = require_token(&s("key")?, "chave")?;
            let value = ctx.sh(&serial, &format!("settings get {ns} {key}"), SHORT)?;
            Ok(json_result(json!({"ns": ns, "key": key, "value": value.trim()})))
        }
        "settings_put" => {
            let serial = serial()?;
            let ns = require_token(&s("ns")?, "namespace")?;
            let key = require_token(&s("key")?, "chave")?;
            if !matches!(ns.as_str(), "system" | "secure" | "global") {
                return Err(format!("namespace invalido: '{ns}' (use system, secure ou global)"));
            }
            let value = s("value")?;
            let out = ctx.sh(
                &serial,
                &format!("settings put {ns} {key} {}", crate::devtools::sq(&value)),
                SHORT,
            )?;
            let applied = ctx.sh(&serial, &format!("settings get {ns} {key}"), SHORT)?;
            Ok(json_result(json!({
                "ns": ns,
                "key": key,
                "requested": value,
                "applied": applied.trim(),
                "output": out.trim(),
            })))
        }
        "set_airplane_mode" => {
            let serial = serial()?;
            let on = truthy("on")?;
            ctx.sh(
                &serial,
                &format!("settings put global airplane_mode_on {}", if on { 1 } else { 0 }),
                SHORT,
            )?;
            let broadcast = ctx.sh(
                &serial,
                &format!("am broadcast -a android.intent.action.AIRPLANE_MODE --ez state {on}"),
                SHORT,
            )?;
            let applied = ctx.sh(&serial, "settings get global airplane_mode_on", SHORT)?;
            Ok(json_result(json!({
                "airplaneModeOn": applied.trim(),
                "broadcast": broadcast.trim(),
            })))
        }
        "set_wifi" => {
            let serial = serial()?;
            let on = truthy("on")?;
            let out = ctx.sh(
                &serial,
                &format!("svc wifi {}", if on { "enable" } else { "disable" }),
                SHORT,
            )?;
            let applied = ctx.sh(&serial, "settings get global wifi_on", SHORT)?;
            Ok(json_result(json!({"wifiOn": applied.trim(), "output": out.trim()})))
        }
        "set_mobile_data" => {
            let serial = serial()?;
            let on = truthy("on")?;
            let out = ctx.sh(
                &serial,
                &format!("svc data {}", if on { "enable" } else { "disable" }),
                SHORT,
            )?;
            let applied = ctx.sh(&serial, "settings get global mobile_data", SHORT)?;
            Ok(json_result(json!({"mobileDataOn": applied.trim(), "output": out.trim()})))
        }
        "set_bluetooth" => {
            let serial = serial()?;
            let action = on_off("on")?;
            let out = ctx.sh(&serial, &format!("cmd bluetooth_manager {action}"), SHORT)?;
            let applied = ctx.sh(&serial, "settings get global bluetooth_on", SHORT)?;
            Ok(json_result(json!({
                "bluetoothOn": applied.trim(),
                "output": out.trim(),
                "note": "cmd bluetooth_manager existe do Android 12 em diante; quando o dispositivo recusa, o erro real do shell aparece aqui",
            })))
        }
        "battery_set_level" => {
            let serial = serial()?;
            let level = i("level")
                .ok_or_else(|| "o parametro 'level' e obrigatorio".to_owned())?
                .clamp(0, 100);
            let out = ctx.sh(&serial, &format!("dumpsys battery set level {level}"), SHORT)?;
            let dump = ctx.sh(&serial, "dumpsys battery", SHORT)?;
            let shown = dump
                .lines()
                .find(|line| line.trim_start().starts_with("level:"))
                .unwrap_or("")
                .trim()
                .to_owned();
            Ok(json_result(json!({"requested": level, "battery": shown, "output": out.trim()})))
        }
        "battery_set_charging" => {
            let serial = serial()?;
            let on = truthy("on")?;
            let out = if on {
                ctx.sh(&serial, "dumpsys battery set ac 1", SHORT)?
            } else {
                ctx.sh(&serial, "dumpsys battery set ac 0", SHORT)?;
                ctx.sh(&serial, "dumpsys battery set usb 0", SHORT)?
            };
            let dump = ctx.sh(&serial, "dumpsys battery", SHORT)?;
            let powered: Vec<String> = dump
                .lines()
                .filter(|line| line.contains("powered:"))
                .map(|line| line.trim().to_owned())
                .collect();
            Ok(json_result(json!({
                "charging": on,
                "powered": powered,
                "output": out.trim(),
            })))
        }
        "battery_set_ac" => {
            let serial = serial()?;
            let on = truthy("on")?;
            let out = ctx.sh(
                &serial,
                &format!("dumpsys battery set ac {}", if on { 1 } else { 0 }),
                SHORT,
            )?;
            Ok(json_result(json!({"acPowered": on, "output": out.trim()})))
        }
        "battery_set_temperature" => {
            let serial = serial()?;
            let temperature = i("temperature")
                .ok_or_else(|| "o parametro 'temperature' e obrigatorio".to_owned())?
                .clamp(-500, 1500);
            let out = ctx.sh(
                &serial,
                &format!("dumpsys battery set temp {temperature}"),
                SHORT,
            )?;
            let dump = ctx.sh(&serial, "dumpsys battery", SHORT)?;
            let shown = dump
                .lines()
                .find(|line| line.trim_start().starts_with("temperature:"))
                .unwrap_or("")
                .trim()
                .to_owned();
            Ok(json_result(json!({
                "requested": temperature,
                "battery": shown,
                "output": out.trim(),
            })))
        }
        "battery_reset" => {
            let serial = serial()?;
            ctx.sh(&serial, "dumpsys battery reset", SHORT)?;
            Ok(text(clip(&ctx.sh(&serial, "dumpsys battery", SHORT)?, 14)))
        }
        "battery_set_saver" => {
            let serial = serial()?;
            let on = truthy("on")?;
            let out = ctx.sh(
                &serial,
                &format!("cmd power set-mode {}", if on { 1 } else { 0 }),
                SHORT,
            )?;
            let applied = ctx.sh(&serial, "settings get global low_power", SHORT)?;
            Ok(json_result(json!({"lowPower": applied.trim(), "output": out.trim()})))
        }
        "set_font_scale" => {
            let serial = serial()?;
            let scale = f("scale").ok_or_else(|| "o parametro 'scale' e obrigatorio".to_owned())?;
            if !(0.5..=3.0).contains(&scale) {
                return Err("o parametro 'scale' deve ficar entre 0.5 e 3.0".to_owned());
            }
            let value = format!("{scale}");
            ctx.sh(
                &serial,
                &format!("settings put system font_scale {}", crate::devtools::sq(&value)),
                SHORT,
            )?;
            let applied = ctx.sh(&serial, "settings get system font_scale", SHORT)?;
            Ok(json_result(json!({
                "requested": value,
                "fontScale": applied.trim(),
            })))
        }
        "set_dark_theme" => {
            let serial = serial()?;
            let on = truthy("on")?;
            let arg = if on { "yes" } else { "no" };
            let out = ctx.sh(&serial, &format!("cmd uimode night {arg}"), SHORT)?;
            let applied = ctx.sh(&serial, "cmd uimode night", SHORT)?;
            Ok(json_result(json!({
                "darkTheme": on,
                "applied": applied.trim(),
                "output": out.trim(),
            })))
        }
        "set_timezone" => {
            let serial = serial()?;
            let tz = require_token(&s("tz")?, "timezone")?;
            let out = ctx.sh(&serial, &format!("setprop persist.sys.timezone {tz}"), SHORT)?;
            let applied = ctx.sh(&serial, "getprop persist.sys.timezone", SHORT)?;
            Ok(json_result(json!({
                "requested": tz,
                "timezone": applied.trim(),
                "output": out.trim(),
                "note": "a mudanca vale depois que o processo de sistema reler a propriedade",
            })))
        }
        "set_locale" => {
            let serial = serial()?;
            let locale = s("locale")?;
            if !locale.contains('_') && !locale.contains('-') {
                return Err(format!("locale invalido: '{locale}' (use o formato pt_BR)"));
            }
            let token = require_token(&locale, "locale")?;
            let out = ctx.sh(&serial, &format!("setprop persist.sys.locale {token}"), SHORT)?;
            let applied = ctx.sh(&serial, "getprop persist.sys.locale", SHORT)?;
            Ok(json_result(json!({
                "requested": token,
                "locale": applied.trim(),
                "output": out.trim(),
                "note": "e preciso reiniciar o aparelho para o novo locale valer por completo",
            })))
        }
        "set_demo_mode" => {
            let serial = serial()?;
            let on = truthy("on")?;
            ctx.sh(&serial, "settings put global sysui_demo_allowed 1", SHORT)?;
            let out = if on {
                ctx.sh(
                    &serial,
                    "am broadcast -a com.android.systemui.demo -e command enter",
                    SHORT,
                )?
            } else {
                ctx.sh(
                    &serial,
                    "am broadcast -a com.android.systemui.demo -e command exit",
                    SHORT,
                )?
            };
            let allowed = ctx.sh(&serial, "settings get global sysui_demo_allowed", SHORT)?;
            Ok(json_result(json!({
                "demoMode": on,
                "allowed": allowed.trim(),
                "output": clip(&out, 6),
            })))
        }
        "set_rotation" => {
            let serial = serial()?;
            let rotation = i("rotation")
                .ok_or_else(|| "o parametro 'rotation' e obrigatorio".to_owned())?
                .clamp(0, 3);
            ctx.sh(&serial, "settings put system accelerometer_rotation 0", SHORT)?;
            ctx.sh(
                &serial,
                &format!("settings put system user_rotation {rotation}"),
                SHORT,
            )?;
            let applied = ctx.sh(&serial, "settings get system user_rotation", SHORT)?;
            Ok(json_result(json!({
                "requested": rotation,
                "userRotation": applied.trim(),
            })))
        }
        "set_network_type" => {
            let serial = serial()?;
            let kind = s("kind")?.to_lowercase();
            let console = match kind.as_str() {
                "5g" => "full",
                "lte" | "4g" => "lte",
                "3g" | "umts" => "umts",
                "edge" | "2g" => "edge",
                "gsm" => "gsm",
                other => {
                    return Err(format!(
                        "tipo de rede invalido: '{other}' (use 5g, lte, 3g, edge ou gsm)"
                    ))
                }
            };
            let out = ctx.emu(&serial, &format!("network data {console}"))?;
            Ok(json_result(json!({"requested": kind, "console": console, "output": out})))
        }
        "set_gsm_signal" => {
            let serial = serial()?;
            let level = i("level")
                .ok_or_else(|| "o parametro 'level' e obrigatorio".to_owned())?
                .clamp(0, 4);
            let out = ctx.emu(&serial, &format!("gsm signal {level}"))?;
            Ok(json_result(json!({"level": level, "output": out})))
        }
        "set_location" => {
            let serial = serial()?;
            let lon = f("lon").ok_or_else(|| "o parametro 'lon' e obrigatorio".to_owned())?;
            let lat = f("lat").ok_or_else(|| "o parametro 'lat' e obrigatorio".to_owned())?;
            if !(-180.0..=180.0).contains(&lon) || !(-90.0..=90.0).contains(&lat) {
                return Err("longitude deve ficar entre -180 e 180 e latitude entre -90 e 90".to_owned());
            }
            let mut cmd = format!("geo fix {lon} {lat}");
            if let Some(alt) = f("alt") {
                cmd.push_str(&format!(" {alt}"));
            }
            if let Some(speed) = f("speed") {
                cmd.push_str(&format!(" {speed}"));
            }
            let out = ctx.emu(&serial, &cmd)?;
            let last = ctx
                .sh(&serial, "dumpsys location", SHORT)
                .unwrap_or_default()
                .lines()
                .find(|line| line.contains("last location"))
                .unwrap_or("")
                .trim()
                .to_owned();
            Ok(json_result(json!({
                "longitude": lon,
                "latitude": lat,
                "command": format!("emu {cmd}"),
                "output": out,
                "lastKnown": last,
            })))
        }
        "set_net_throttle" => {
            let serial = serial()?;
            let profile = s("profile")?.to_lowercase();
            let (speed, delay) = match profile.as_str() {
                "none" | "off" | "full" | "unthrottled" => ("full", "none"),
                "gsm" | "2g" | "gprs" => ("gsm", "gprs"),
                "edge" => ("edge", "edge"),
                "umts" | "3g" => ("umts", "umts"),
                "hsdpa" | "4g" | "hspa" => ("hsdpa", "none"),
                "lte" | "5g" => ("lte", "none"),
                other => {
                    return Err(format!(
                        "perfil de rede invalido: '{other}' (use none, gsm, edge, umts, hsdpa ou lte)"
                    ))
                }
            };
            let speed_out = ctx.emu(&serial, &format!("network speed {speed}"))?;
            let delay_out = ctx.emu(&serial, &format!("network delay {delay}"))?;
            Ok(json_result(json!({
                "profile": profile,
                "speed": speed,
                "delay": delay,
                "speedOutput": speed_out,
                "delayOutput": delay_out,
            })))
        }
        "keyevent" => {
            let serial = serial()?;
            let key = require_token(&s("key")?, "keyevent")?;
            Ok(text(ctx.sh(&serial, &format!("input keyevent {key}"), SHORT)?))
        }
        "hardware_button" => {
            let serial = serial()?;
            let button = s("button")?.to_lowercase();
            let key = HARDWARE_BUTTONS
                .iter()
                .find(|(name, _)| *name == button)
                .map(|(_, key)| *key)
                .ok_or_else(|| {
                    let known: Vec<&str> = HARDWARE_BUTTONS.iter().map(|(name, _)| *name).collect();
                    format!("botao desconhecido: '{button}' (use {})", known.join(", "))
                })?;
            Ok(json_result(json!({
                "button": button,
                "keyevent": key,
                "output": ctx.sh(&serial, &format!("input keyevent {key}"), SHORT)?.trim(),
            })))
        }
        "incoming_call" => {
            let serial = serial()?;
            let number = s("number")?;
            if number.len() > 32
                || !number
                    .chars()
                    .all(|c| c.is_ascii_digit() || matches!(c, '+' | '-' | ' ' | '*' | '#'))
            {
                return Err(format!("numero de telefone invalido: '{number}'"));
            }
            let out = ctx.emu(&serial, &format!("gsm call {number}"))?;
            Ok(json_result(json!({"number": number, "output": out})))
        }
        "send_sms" => {
            let serial = serial()?;
            let number = s("number")?;
            if number.len() > 32
                || !number
                    .chars()
                    .all(|c| c.is_ascii_digit() || matches!(c, '+' | '-' | ' ' | '*' | '#'))
            {
                return Err(format!("numero de telefone invalido: '{number}'"));
            }
            let message = s("message")?;
            let out = ctx.sh(
                &serial,
                &format!(
                    "am start -a android.intent.action.SENDTO -d smsto:{number} --es sms_body {}",
                    crate::devtools::sq(&message)
                ),
                SHORT,
            )?;
            Ok(json_result(json!({
                "number": number,
                "message": message,
                "output": clip(&out, 6),
                "note": "o intent abre o app de SMS com o texto pronto; o envio continua sendo manual",
            })))
        }
        "sensor_set" => {
            let serial = serial()?;
            let sensor = require_token(&s("sensor")?, "nome do sensor")?;
            let value = s("value")?;
            let out = ctx.emu(&serial, &format!("sensor set {sensor} {value}"))?;
            Ok(json_result(json!({
                "sensor": sensor,
                "value": value,
                "output": out,
            })))
        }
        "apps_list" => {
            let serial = serial()?;
            let third_party = args
                .get("thirdPartyOnly")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let mut command = "pm list packages -f".to_owned();
            if third_party {
                command.push_str(" -3");
            }
            let out = ctx.sh(&serial, &command, LONG)?;
            let filter = o("filter").map(|value| value.to_lowercase());
            let mut packages = Vec::new();
            for line in out.lines() {
                let line = line.trim();
                let Some(rest) = line.strip_prefix("package:") else {
                    continue;
                };
                let (apk, package) = match rest.rsplit_once('=') {
                    Some((apk, package)) => (apk.trim(), package.trim()),
                    None => ("", rest.trim()),
                };
                if package.is_empty() {
                    continue;
                }
                if let Some(needle) = filter.as_deref() {
                    if !package.to_lowercase().contains(needle) {
                        continue;
                    }
                }
                packages.push(json!({"package": package, "apk": apk}));
            }
            Ok(json_result(json!({
                "serial": serial,
                "command": command,
                "thirdPartyOnly": third_party,
                "filter": filter,
                "count": packages.len(),
                "packages": packages,
                "note": "use app_detail para versao, SDK e assinatura de um pacote",
            })))
        }
        "app_detail" => {
            let serial = serial()?;
            let package = require_package(&s("package")?)?;
            let dump = ctx.sh(&serial, &format!("dumpsys package {package}"), LONG)?;
            if !dump.contains("Package [") {
                return Err(format!(
                    "o pacote '{package}' nao esta instalado neste dispositivo (dumpsys package nao devolveu a secao Package)"
                ));
            }
            Ok(text(clip(&dump, 220)))
        }
        "app_permissions" => {
            let serial = serial()?;
            let package = require_package(&s("package")?)?;
            let dump = ctx.sh(&serial, &format!("dumpsys package {package}"), LONG)?;
            let mut section = String::new();
            let mut requested: Vec<String> = Vec::new();
            let mut granted: Vec<String> = Vec::new();
            for line in dump.lines() {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if trimmed.ends_with("permissions:") {
                    section = trimmed.to_owned();
                    continue;
                }
                if section == "requested permissions:" {
                    if !trimmed.contains(':') && !requested.iter().any(|item| item == trimmed) {
                        requested.push(trimmed.to_owned());
                    }
                    continue;
                }
                if section.ends_with("permissions:") {
                    let (name, rest) = match trimmed.split_once(':') {
                        Some((name, rest)) => (name.trim(), rest),
                        None => (trimmed, ""),
                    };
                    if rest.contains("granted=true")
                        && !name.is_empty()
                        && !granted.iter().any(|item| item == name)
                    {
                        granted.push(name.to_owned());
                    }
                }
            }
            Ok(json_result(json!({
                "serial": serial,
                "package": package,
                "requestedCount": requested.len(),
                "grantedCount": granted.len(),
                "requested": requested,
                "granted": granted,
            })))
        }
        "app_activities" => {
            let serial = serial()?;
            let package = require_package(&s("package")?)?;
            let dump = ctx.sh(&serial, &format!("dumpsys package {package}"), LONG)?;
            let needle = format!("{package}/");
            let mut activities: Vec<String> = Vec::new();
            for line in dump.lines() {
                for token in line.split_whitespace() {
                    let token = token.trim_matches(|c: char| c == ',' || c == '"' || c == ';');
                    if !token.starts_with(&needle) || token.contains('{') || token.contains('=') {
                        continue;
                    }
                    if !activities.iter().any(|item| item == token) {
                        activities.push(token.to_owned());
                    }
                }
            }
            activities.sort();
            activities.truncate(200);
            Ok(json_result(json!({
                "serial": serial,
                "package": package,
                "count": activities.len(),
                "activities": activities,
                "source": format!("dumpsys package {package}"),
            })))
        }
        "app_install_info" => {
            let serial = serial()?;
            let package = require_package(&s("package")?)?;
            let dump = ctx.sh(&serial, &format!("dumpsys package {package}"), LONG)?;
            if !dump.contains("Package [") {
                return Err(format!("o pacote '{package}' nao esta instalado neste dispositivo"));
            }
            let token = |needle: &str| -> String {
                dump.lines()
                    .flat_map(|line| line.split_whitespace())
                    .find_map(|part| {
                        part.strip_prefix(needle)
                            .map(|value| value.trim_matches(|c: char| c == '"' || c == ',').to_owned())
                    })
                    .unwrap_or_default()
            };
            let line_after = |needle: &str| -> String {
                dump.lines()
                    .find_map(|line| line.trim().strip_prefix(needle))
                    .unwrap_or("")
                    .trim()
                    .to_owned()
            };
            Ok(json_result(json!({
                "serial": serial,
                "package": package,
                "versionName": token("versionName="),
                "versionCode": token("versionCode="),
                "minSdk": token("minSdk="),
                "targetSdk": token("targetSdk="),
                "firstInstallTime": line_after("firstInstallTime="),
                "lastUpdateTime": line_after("lastUpdateTime="),
                "codePath": token("codePath="),
                "primaryCpuAbi": token("primaryCpuAbi="),
                "signature": clip(&line_after("signatures="), 1),
            })))
        }
        "app_launch" => {
            let serial = serial()?;
            let package = require_package(&s("package")?)?;
            let out = ctx.sh(
                &serial,
                &format!("monkey -p {package} -c android.intent.category.LAUNCHER 1"),
                LONG,
            )?;
            if out.contains("No activities found") || out.contains("monkey aborted") {
                return Err(format!(
                    "o pacote '{package}' nao expoe uma activity launcher; nenhum app foi iniciado\n{}",
                    clip(&out, 12)
                ));
            }
            let top = ctx.sh(&serial, "dumpsys activity activities", SHORT)?;
            let resumed = top
                .lines()
                .find(|line| line.contains("mResumedActivity") || line.contains("topResumedActivity"))
                .unwrap_or("")
                .trim()
                .to_owned();
            Ok(json_result(json!({
                "package": package,
                "output": clip(&out, 12),
                "resumed": resumed,
            })))
        }
        "app_stop" => {
            let serial = serial()?;
            let package = require_package(&s("package")?)?;
            let out = ctx.sh(&serial, &format!("am force-stop {package}"), SHORT)?;
            let pid = ctx
                .sh(&serial, &format!("pidof {package}"), SHORT)
                .unwrap_or_default();
            Ok(json_result(json!({
                "package": package,
                "output": out.trim(),
                "pidAfter": pid.trim(),
                "stopped": pid.trim().is_empty(),
            })))
        }
        "app_clear_data" => {
            let serial = serial()?;
            let package = require_package(&s("package")?)?;
            let out = ctx.sh(&serial, &format!("pm clear {package}"), SHORT)?;
            let trimmed = out.trim();
            if trimmed != "Success" {
                return Err(format!(
                    "pm clear recusou limpar '{package}': {}",
                    if trimmed.is_empty() { "(sem saida)" } else { trimmed }
                ));
            }
            Ok(json_result(json!({"package": package, "output": trimmed})))
        }
        "app_uninstall" => {
            let serial = serial()?;
            let package = require_package(&s("package")?)?;
            let out = ctx.sh(&serial, &format!("pm uninstall {package}"), LONG)?;
            let trimmed = out.trim();
            if !trimmed.contains("Success") {
                return Err(format!(
                    "pm uninstall recusou remover '{package}': {}",
                    if trimmed.is_empty() { "(sem saida)" } else { trimmed }
                ));
            }
            let still = ctx.sh(&serial, &format!("pm path {package}"), SHORT)?;
            Ok(json_result(json!({
                "package": package,
                "output": trimmed,
                "remainingPath": still.trim(),
            })))
        }
        "app_install" => {
            let serial = serial()?;
            let path = s("path")?;
            let file = std::path::Path::new(&path);
            if !file.is_file() {
                return Err(format!("o APK '{path}' nao existe neste computador"));
            }
            if !path.to_lowercase().ends_with(".apk") {
                return Err(format!("o caminho '{path}' nao termina em .apk"));
            }
            let mut flags: Vec<&str> = vec!["install", "-r"];
            let grant = args
                .get("grantPermissions")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if grant {
                flags.push("-g");
            }
            flags.push(path.as_str());
            let mut full = vec!["-s", serial.as_str()];
            full.extend(flags.iter().copied());
            let out = ctx.adb(&full, LONG)?;
            let trimmed = out.trim();
            if !trimmed.contains("Success") {
                return Err(format!("adb install falhou: {trimmed}"));
            }
            Ok(json_result(json!({"serial": serial, "apk": path, "output": trimmed})))
        }
        "intent_send" => {
            let serial = serial()?;
            let action = s("action")?;
            if !action.contains('.')
                || !action
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_'))
            {
                return Err(format!("action invalida: '{action}' (exemplo: android.intent.action.VIEW)"));
            }
            let mut parts: Vec<String> = vec![
                "am".to_owned(),
                "start".to_owned(),
                "-a".to_owned(),
                action.clone(),
            ];
            if let Some(data) = o("data") {
                if data.chars().any(char::is_whitespace) {
                    return Err(format!("o parametro 'data' nao pode conter espacos: '{data}'"));
                }
                parts.push("-d".to_owned());
                parts.push(crate::devtools::sq(&data));
            }
            if let Some(mime) = o("type") {
                if !mime.contains('/') {
                    return Err(format!("mime type invalido: '{mime}' (exemplo: text/plain)"));
                }
                parts.push("-t".to_owned());
                parts.push(crate::devtools::sq(&mime));
            }
            let mut extras = arr("extras");
            if extras.is_empty() {
                if let Some(raw) = o("extras") {
                    extras = raw
                        .split_whitespace()
                        .map(str::to_owned)
                        .filter(|item| !item.is_empty())
                        .collect();
                }
            }
            for extra in &extras {
                let (name, value) = extra.split_once('=').ok_or_else(|| {
                    format!("extra invalido: '{extra}' (use chave=valor ou chave:tipo=valor)")
                })?;
                let (name, kind) = match name.split_once(':') {
                    Some((name, kind)) => (name, kind),
                    None => (name, "string"),
                };
                let flag = match kind {
                    "string" | "s" => "--es",
                    "int" | "i" => "--ei",
                    "bool" | "z" => "--ez",
                    "long" | "l" => "--el",
                    "float" | "f" => "--ef",
                    "uri" | "u" => "--eu",
                    other => {
                        return Err(format!(
                            "tipo de extra desconhecido: '{other}' (use string, int, bool, long, float ou uri)"
                        ))
                    }
                };
                let name = require_token(name, "nome do extra")?;
                parts.push(flag.to_owned());
                parts.push(name);
                parts.push(crate::devtools::sq(value));
            }
            let mut flag_tokens = arr("flags");
            if flag_tokens.is_empty() {
                if let Some(raw) = o("flags") {
                    flag_tokens = raw
                        .split([',', ' '])
                        .map(|item| item.trim().to_owned())
                        .filter(|item| !item.is_empty())
                        .collect();
                }
            }
            let mut flag_bits: u64 = 0;
            for token in &flag_tokens {
                let digits = token
                    .trim()
                    .trim_start_matches("0x")
                    .trim_start_matches("0X");
                let parsed = u64::from_str_radix(digits, 16).map_err(|_| {
                    format!("flag invalida: '{token}' (use hexadecimal, por exemplo 0x10000000)")
                })?;
                flag_bits |= parsed;
            }
            if flag_bits != 0 {
                parts.push("-f".to_owned());
                parts.push(format!("0x{flag_bits:08x}"));
            }
            let command = parts.join(" ");
            let out = ctx.sh(&serial, &command, LONG)?;
            if out.contains("Error:") || out.contains("Exception") {
                return Err(format!("am start recusou o intent: {}\n{command}", clip(&out, 10)));
            }
            Ok(json_result(json!({
                "serial": serial,
                "action": action,
                "data": o("data"),
                "type": o("type"),
                "extras": extras,
                "flagBits": format!("0x{flag_bits:08x}"),
                "command": format!("adb -s {serial} shell {command}"),
                "output": clip(&out, 10),
            })))
        }
        "intent_presets" => Ok(json_result(json!({
            "types": ["string", "int", "bool", "long", "float", "double", "uri", "component"],
            "flags": [
                {"value": "0x10000000", "label": "FLAG_ACTIVITY_NEW_TASK"},
                {"value": "0x04000000", "label": "FLAG_ACTIVITY_CLEAR_TOP"},
                {"value": "0x00008000", "label": "FLAG_ACTIVITY_CLEAR_TASK"},
                {"value": "0x20000000", "label": "FLAG_ACTIVITY_SINGLE_TOP"},
                {"value": "0x00000001", "label": "FLAG_GRANT_READ_URI_PERMISSION"},
                {"value": "0x00000002", "label": "FLAG_GRANT_WRITE_URI_PERMISSION"}
            ],
            "count": 12,
            "presets": [
                {"id": "view", "label": "Open URL", "hint": "am start -a VIEW", "action": "android.intent.action.VIEW", "data": "https://example.com"},
                {"id": "dial", "label": "Dial", "hint": "am start -a DIAL", "action": "android.intent.action.DIAL", "data": "tel:+15551234567"},
                {"id": "sms", "label": "sendSMS", "hint": "am start -a SENDTO + sms_body", "action": "android.intent.action.SENDTO", "data": "smsto:+15551234567", "extras": [{"key": "sms_body", "value": "DroidDock: teste de SMS", "type": "string"}]},
                {"id": "call", "label": "Incoming call", "hint": "telecom do emulador (gsm call)", "action": "", "special": "call", "tool": "incoming_call"},
                {"id": "mail", "label": "Send e-mail", "hint": "am start -a SENDTO mailto:", "action": "android.intent.action.SENDTO", "data": "mailto:dev@example.com"},
                {"id": "wifi", "label": "Wi-Fi settings", "hint": "am start -a WIFI_SETTINGS", "action": "android.settings.WIFI_SETTINGS"},
                {"id": "search", "label": "Web search", "hint": "am start -a WEB_SEARCH --es query", "action": "android.intent.action.WEB_SEARCH", "extras": [{"key": "query", "value": "DroidDock", "type": "string"}]},
                {"id": "market", "label": "Play Store", "hint": "am start -a VIEW market://", "action": "android.intent.action.VIEW", "data": "market://details?id=com.android.settings"},
                {"id": "camera", "label": "Camera", "hint": "am start -a IMAGE_CAPTURE", "action": "android.media.action.IMAGE_CAPTURE"},
                {"id": "settings", "label": "Settings", "hint": "am start -a SETTINGS", "action": "android.settings.SETTINGS"},
                {"id": "browser", "label": "Browser", "hint": "am start -a VIEW https://", "action": "android.intent.action.VIEW", "data": "https://developer.android.com"},
                {"id": "home", "label": "Home", "hint": "am start -a MAIN -c HOME", "action": "android.intent.action.MAIN"}
            ],
        }))),
        "fs_list" => {
            let serial = serial()?;
            let path = crate::devtools::guard_path(&s("path")?)?;
            let probe = path.trim_end_matches('/');
            let probe = if probe.is_empty() { "/" } else { probe };
            let is_dir = ctx
                .sh(&serial, &format!("[ -d {} ] && echo dir || echo file", crate::devtools::sq(probe)), SHORT)?
                .trim()
                .ends_with("dir");
            let target = if is_dir { format!("{probe}/") } else { probe.to_owned() };
            let out = ctx.sh(&serial, &format!("ls -la {}", crate::devtools::sq(&target)), SHORT)?;
            let entries = out.lines().skip(1).filter(|line| !line.trim().is_empty()).count();
            Ok(json_result(json!({
                "serial": serial,
                "path": path,
                "count": entries,
                "output": clip(&out, 150),
            })))
        }
        "fs_push" => {
            let serial = serial()?;
            let local = s("local")?;
            if !std::path::Path::new(&local).is_file() {
                return Err(format!("o arquivo local '{local}' nao existe"));
            }
            let remote = crate::devtools::guard_path(&s("remote")?)?;
            let out = ctx.adb(&["-s", serial.as_str(), "push", &local, &remote], LONG)?;
            Ok(json_result(json!({
                "serial": serial,
                "local": local,
                "remote": remote,
                "output": clip(&out, 6),
            })))
        }
        "fs_pull" => {
            let serial = serial()?;
            let remote = crate::devtools::guard_path(&s("remote")?)?;
            let target = match o("local") {
                Some(local) => std::path::PathBuf::from(local),
                None => {
                    let base = remote
                        .rsplit('/')
                        .next()
                        .filter(|name| !name.is_empty())
                        .unwrap_or("droiddock-pull");
                    crate::devtools::export_dir()?.join(crate::devtools::sanitize(base))
                }
            };
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("nao foi possivel criar {}: {e}", parent.display()))?;
            }
            let target_text = target.display().to_string();
            let out = ctx.adb(&["-s", serial.as_str(), "pull", &remote, &target_text], LONG)?;
            let exists = target.exists();
            if !exists {
                return Err(format!(
                    "o adb pull terminou sem criar {target_text}:\n{}",
                    clip(&out, 8)
                ));
            }
            let bytes = fs::metadata(&target).map(|meta| meta.len()).unwrap_or(0);
            Ok(json_result(json!({
                "serial": serial,
                "remote": remote,
                "local": target_text,
                "bytes": bytes,
                "output": clip(&out, 6),
            })))
        }
        "fs_delete" => {
            let serial = serial()?;
            let path = crate::devtools::guard_path(&s("path")?)?;
            const PROTECTED: [&str; 7] = [
                "/data",
                "/system",
                "/vendor",
                "/product",
                "/sdcard",
                "/storage/emulated",
                "/storage/emulated/0",
            ];
            if PROTECTED.contains(&path.as_str()) {
                return Err(format!(
                    "recusado: '{path}' e uma raiz do sistema; informe um caminho dentro dela"
                ));
            }
            ctx.sh(&serial, &format!("rm -rf {}", crate::devtools::sq(&path)), SHORT)?;
            let check = ctx.sh(
                &serial,
                &format!("ls -d {} 2>/dev/null", crate::devtools::sq(&path)),
                SHORT,
            )?;
            Ok(json_result(json!({
                "serial": serial,
                "path": path,
                "stillThere": !check.trim().is_empty(),
            })))
        }
        "fs_mkdir" => {
            let serial = serial()?;
            let path = crate::devtools::guard_path(&s("path")?)?;
            ctx.sh(&serial, &format!("mkdir -p {}", crate::devtools::sq(&path)), SHORT)?;
            let check = ctx.sh(
                &serial,
                &format!("ls -d {}", crate::devtools::sq(&path)),
                SHORT,
            )?;
            if check.trim().is_empty() {
                return Err(format!("mkdir -p {path} nao criou o diretorio"));
            }
            Ok(json_result(json!({"serial": serial, "path": path, "created": check.trim()})))
        }
        "fs_storage" => {
            let serial = serial()?;
            let out = ctx.sh(&serial, "df -k /data /storage/emulated/0", SHORT)?;
            let mut rows = Vec::new();
            for line in out.lines().skip(1) {
                let tokens: Vec<&str> = line.split_whitespace().collect();
                if tokens.len() < 4 || !tokens[0].starts_with('/') {
                    continue;
                }
                let total = tokens[1].parse::<u64>().unwrap_or(0);
                let used = tokens[2].parse::<u64>().unwrap_or(0);
                let free = tokens[3].parse::<u64>().unwrap_or(0);
                rows.push(json!({
                    "mount": tokens[0],
                    "totalBytes": total.saturating_mul(1024),
                    "usedBytes": used.saturating_mul(1024),
                    "freeBytes": free.saturating_mul(1024),
                }));
            }
            if rows.is_empty() {
                return Err(format!(
                    "o df do dispositivo nao reportou /data nem /storage/emulated/0:\n{}",
                    clip(&out, 8)
                ));
            }
            Ok(json_result(json!({
                "serial": serial,
                "command": "df -k /data /storage/emulated/0",
                "mounts": rows,
            })))
        }
        "fs_hash" => {
            let serial = serial()?;
            let path = crate::devtools::guard_path(&s("path")?)?;
            let quoted = crate::devtools::sq(&path);
            match ctx.sh(&serial, &format!("sha256sum {quoted}"), LONG) {
                Ok(out) if !out.trim().is_empty() => {
                    let digest = out.split_whitespace().next().unwrap_or("").to_owned();
                    Ok(json_result(json!({
                        "serial": serial,
                        "path": path,
                        "algorithm": "sha256",
                        "digest": digest,
                    })))
                }
                first => {
                    let out = ctx
                        .sh(&serial, &format!("md5sum {quoted}"), LONG)
                        .map_err(|e| {
                            let detail = first.err().unwrap_or_else(|| "sem saida".to_owned());
                            format!("sha256sum indisponivel ({}) e md5sum falhou: {e}", clip(&detail, 3))
                        })?;
                    let digest = out.split_whitespace().next().unwrap_or("").to_owned();
                    if digest.is_empty() {
                        return Err(format!("nenhum digest foi produzido para '{path}'"));
                    }
                    Ok(json_result(json!({
                        "serial": serial,
                        "path": path,
                        "algorithm": "md5",
                        "digest": digest,
                        "note": "sha256sum nao existe nesta imagem; foi usado md5sum",
                    })))
                }
            }
        }
        "fs_read_text" => {
            let serial = serial()?;
            let path = crate::devtools::guard_path(&s("path")?)?;
            let max = i("maxBytes").unwrap_or(65536).clamp(1, 4 * 1024 * 1024) as usize;
            let out = ctx.sh(&serial, &format!("cat {}", crate::devtools::sq(&path)), LONG)?;
            let bytes = out.len();
            let truncated = bytes > max;
            let body = if truncated {
                match out.char_indices().nth(max) {
                    Some((index, _)) => out[..index].to_owned(),
                    None => out.clone(),
                }
            } else {
                out.clone()
            };
            Ok(json_result(json!({
                "serial": serial,
                "path": path,
                "bytes": bytes,
                "truncated": truncated,
                "text": body,
            })))
        }
        "snapshot_list" => {
            let serial = serial()?;
            let out = ctx.emu(&serial, "avd snapshot list")?;
            let names = crate::devtools::parse_snapshot_names(&out);
            Ok(json_result(json!({
                "serial": serial,
                "count": names.len(),
                "snapshots": names,
                "output": clip(&out, 40),
            })))
        }
        "snapshot_save" => {
            let serial = serial()?;
            let name = require_token(&s("name")?, "nome do snapshot")?;
            let out = ctx.emu(&serial, &format!("avd snapshot save {name}"))?;
            let listing = ctx.emu(&serial, "avd snapshot list")?;
            let names = crate::devtools::parse_snapshot_names(&listing);
            Ok(json_result(json!({
                "serial": serial,
                "name": name,
                "saved": names.iter().any(|item| item == &name),
                "output": clip(&out, 8),
                "snapshots": names,
            })))
        }
        "snapshot_load" => {
            let serial = serial()?;
            let name = require_token(&s("name")?, "nome do snapshot")?;
            let out = ctx.emu(&serial, &format!("avd snapshot load {name}"))?;
            Ok(json_result(json!({
                "serial": serial,
                "name": name,
                "output": clip(&out, 8),
            })))
        }
        "snapshot_delete" => {
            let serial = serial()?;
            let name = require_token(&s("name")?, "nome do snapshot")?;
            let out = ctx.emu(&serial, &format!("avd snapshot delete {name}"))?;
            let listing = ctx.emu(&serial, "avd snapshot list")?;
            let names = crate::devtools::parse_snapshot_names(&listing);
            Ok(json_result(json!({
                "serial": serial,
                "name": name,
                "removed": !names.iter().any(|item| item == &name),
                "output": clip(&out, 8),
                "snapshots": names,
            })))
        }
        "perf_gfxinfo" => {
            let serial = serial()?;
            let target = o("package");
            let command = match target.as_deref() {
                Some(package) => format!("dumpsys gfxinfo {}", require_package(package)?),
                None => "dumpsys gfxinfo".to_owned(),
            };
            let out = ctx.sh(&serial, &command, LONG)?;
            let number_after = |needle: &str| -> Option<i64> {
                let index = out.find(needle)?;
                let rest = &out[index + needle.len()..];
                let digits: String = rest
                    .trim_start()
                    .chars()
                    .take_while(|c| c.is_ascii_digit())
                    .collect();
                digits.parse::<i64>().ok()
            };
            Ok(json_result(json!({
                "serial": serial,
                "package": target,
                "command": command,
                "totalFrames": number_after("Total frames rendered:"),
                "jankyFrames": number_after("Janky frames:"),
                "output": clip(&out, 120),
            })))
        }
        "perf_meminfo" => {
            let serial = serial()?;
            let target = o("package");
            let command = match target.as_deref() {
                Some(package) => format!("dumpsys meminfo {}", require_package(package)?),
                None => "dumpsys meminfo".to_owned(),
            };
            let out = ctx.sh(&serial, &command, LONG)?;
            let total = out
                .lines()
                .find(|line| line.trim_start().starts_with("TOTAL"))
                .unwrap_or("")
                .trim()
                .to_owned();
            Ok(json_result(json!({
                "serial": serial,
                "package": target,
                "command": command,
                "total": total,
                "output": clip(&out, 120),
            })))
        }
        "perf_cpu" => {
            let serial = serial()?;
            let count = i("count").unwrap_or(25).clamp(5, 200) as usize;
            let out = ctx.sh(&serial, "top -n 1 -b", LONG)?;
            let body: Vec<&str> = out.lines().take(count).collect();
            Ok(json_result(json!({
                "serial": serial,
                "command": "top -n 1 -b",
                "lines": body.len(),
                "output": body.join("\n"),
            })))
        }
        "perf_proc_stats" => {
            let serial = serial()?;
            Ok(text(clip(&ctx.sh(&serial, "dumpsys procstats --hours 3", LONG)?, 80)))
        }
        "a11y_dump" => {
            let serial = serial()?;
            Ok(text(a11y_xml(&ctx, &serial)?))
        }
        "a11y_tap" => {
            let serial = serial()?;
            let x = i("x").ok_or_else(|| "o parametro 'x' e obrigatorio".to_owned())?;
            let y = i("y").ok_or_else(|| "o parametro 'y' e obrigatorio".to_owned())?;
            if x < 0 || y < 0 {
                return Err("as coordenadas 'x' e 'y' devem ser positivas".to_owned());
            }
            let out = ctx.sh(&serial, &format!("input tap {x} {y}"), SHORT)?;
            Ok(json_result(json!({"serial": serial, "x": x, "y": y, "output": out.trim()})))
        }
        "a11y_tap_text" => {
            let serial = serial()?;
            let needle = s("text")?;
            let xml = a11y_xml(&ctx, &serial)?;
            let node = xml_find(&xml, &needle).ok_or_else(|| {
                format!("nenhum elemento com text ou content-desc contendo '{needle}' na tela atual")
            })?;
            let (x, y) = xml_center(&node).ok_or_else(|| {
                format!("o elemento encontrado para '{needle}' nao tem bounds utilizaveis")
            })?;
            let out = ctx.sh(&serial, &format!("input tap {x} {y}"), SHORT)?;
            Ok(json_result(json!({
                "serial": serial,
                "matched": {
                    "text": xml_attr(&node, "text"),
                    "contentDesc": xml_attr(&node, "content-desc"),
                    "class": xml_attr(&node, "class"),
                    "resourceId": xml_attr(&node, "resource-id"),
                    "bounds": xml_attr(&node, "bounds"),
                },
                "tap": {"x": x, "y": y},
                "output": out.trim(),
            })))
        }
        "a11y_find" => {
            let serial = serial()?;
            let needle = s("text")?;
            let xml = a11y_xml(&ctx, &serial)?;
            let matches = xml_matches(&xml, &needle);
            Ok(json_result(json!({"serial": serial, "count": matches.len(), "matches": matches})))
        }
        "input_swipe" => {
            let serial = serial()?;
            let point = |key: &str| -> Result<i64, String> {
                i(key).filter(|value| *value >= 0).ok_or_else(|| {
                    format!("o parametro '{key}' e obrigatorio e nao pode ser negativo")
                })
            };
            let (x1, y1, x2, y2) = (point("x1")?, point("y1")?, point("x2")?, point("y2")?);
            let duration = i("durationMs").unwrap_or(300).clamp(20, 5000);
            let out = ctx.sh(&serial, &format!("input swipe {x1} {y1} {x2} {y2} {duration}"), SHORT)?;
            Ok(json_result(json!({
                "serial": serial,
                "from": {"x": x1, "y": y1},
                "to": {"x": x2, "y": y2},
                "durationMs": duration,
                "output": out.trim(),
            })))
        }
        "input_text" => {
            let serial = serial()?;
            let typed = args.get("text").and_then(Value::as_str).filter(|text| !text.is_empty());
            let typed = typed.ok_or("o parametro 'text' e obrigatorio")?;
            if !mirror_stream::type_text(&serial, typed) {
                let command = input_text_command(typed)?;
                let out = ctx.sh(&serial, &command, SHORT)?;
                if !out.trim().is_empty() {
                    return Err(format!("o Android recusou o texto: {}", clip(&out, 6)));
                }
            }
            Ok(json_result(json!({"serial": serial, "typed": typed})))
        }
        "a11y_audit_basic" => {
            let serial = serial()?;
            let xml = a11y_xml(&ctx, &serial)?;
            let density = ctx
                .sh(&serial, "wm density", SHORT)
                .map(|out| wm_density_value(&out))
                .unwrap_or(160.0);
            let scale = if density > 0.0 { density / 160.0 } else { 1.0 };
            let nodes = xml_nodes(&xml);
            let mut unlabeled: Vec<Value> = Vec::new();
            let mut small: Vec<Value> = Vec::new();
            let mut ids: Vec<(String, usize)> = Vec::new();
            let mut clickable = 0usize;
            for node in &nodes {
                let text = xml_attr(node, "text");
                let desc = xml_attr(node, "content-desc");
                let class = xml_attr(node, "class");
                let id = xml_attr(node, "resource-id");
                if !id.is_empty() {
                    match ids.iter_mut().find(|(existing, _)| existing == &id) {
                        Some((_, count)) => *count += 1,
                        None => ids.push((id.clone(), 1)),
                    }
                }
                if xml_attr(node, "clickable") != "true" {
                    continue;
                }
                clickable += 1;
                if text.trim().is_empty() && desc.trim().is_empty() && unlabeled.len() < 40 {
                    unlabeled.push(json!({
                        "class": class,
                        "resourceId": id,
                        "bounds": xml_attr(node, "bounds"),
                    }));
                }
                if let Some((x1, y1, x2, y2)) = xml_bounds(node) {
                    let width = ((x2 - x1) / scale * 10.0).round() / 10.0;
                    let height = ((y2 - y1) / scale * 10.0).round() / 10.0;
                    if (width < 48.0 || height < 48.0) && small.len() < 40 {
                        small.push(json!({
                            "class": class,
                            "resourceId": id,
                            "text": text,
                            "widthDp": width,
                            "heightDp": height,
                            "bounds": xml_attr(node, "bounds"),
                        }));
                    }
                }
            }
            let duplicates: Vec<Value> = ids
                .iter()
                .filter(|(_, count)| *count > 1)
                .take(40)
                .map(|(id, count)| json!({"resourceId": id, "count": count}))
                .collect();
            let finding_count = unlabeled.len() + small.len() + duplicates.len();
            Ok(json_result(json!({
                "serial": serial,
                "densityDpi": density,
                "nodeCount": nodes.len(),
                "clickableCount": clickable,
                "checks": [
                    {
                        "id": "clickable-sem-rotulo",
                        "severity": "erro",
                        "count": unlabeled.len(),
                        "note": "elemento clicavel sem text e sem content-desc",
                    },
                    {
                        "id": "alvo-de-toque-menor-que-48dp",
                        "severity": "aviso",
                        "count": small.len(),
                        "note": "o minimo do WCAG 2.2 (2.5.8) e 24dp; o Emu usa 48dp",
                    },
                    {
                        "id": "resource-id-duplicado",
                        "severity": "aviso",
                        "count": duplicates.len(),
                        "note": "ids repetidos atrapalham automacao e leitores de tela",
                    }
                ],
                "findingCount": finding_count,
                "unlabeled": unlabeled,
                "smallTargets": small,
                "duplicateIds": duplicates,
                "note": "auditoria estrutural sobre o dump bruto do uiautomator; a auditoria WCAG completa (16 detectores e 48 verificacoes, com realce bidirecional) roda na aba Accessibility do app",
            })))
        }
        "design_geometry" => {
            let serial = serial()?;
            let size_out = ctx.sh(&serial, "wm size", SHORT)?;
            let density_out = ctx.sh(&serial, "wm density", SHORT)?;
            let mut size: Option<(i64, i64)> = None;
            for line in size_out.lines() {
                if let Some(token) = line.split_whitespace().find(|part| {
                    part.contains('x') && part.chars().all(|c| c.is_ascii_digit() || c == 'x')
                }) {
                    if let Some((width, height)) = token.split_once('x') {
                        if let (Ok(width), Ok(height)) =
                            (width.parse::<i64>(), height.parse::<i64>())
                        {
                            size = Some((width, height));
                        }
                    }
                }
            }
            let (width, height) = size.ok_or_else(|| {
                format!("o wm size nao reportou uma resolucao legivel:\n{}", clip(&size_out, 4))
            })?;
            let density = wm_density_value(&density_out);
            let scale = if density > 0.0 { density / 160.0 } else { 1.0 };
            Ok(json_result(json!({
                "serial": serial,
                "width": width,
                "height": height,
                "densityDpi": density,
                "densityScale": (scale * 1000.0).round() / 1000.0,
                "dpWidth": ((width as f64) / scale * 10.0).round() / 10.0,
                "dpHeight": ((height as f64) / scale * 10.0).round() / 10.0,
                "raw": {"size": size_out.trim(), "density": density_out.trim()},
            })))
        }
        "design_capture" => {
            let serial = serial()?;
            let bytes = ctx.screenshot_png(&serial)?;
            let path = ctx.save_png("design", o("name").as_deref(), &bytes)?;
            let dimensions = png_size(&path).unwrap_or((0, 0));
            Ok(json_result(json!({
                "serial": serial,
                "path": path.display().to_string(),
                "bytes": bytes.len(),
                "width": dimensions.0,
                "height": dimensions.1,
            })))
        }
        "design_reference_list" => {
            let dir = crate::devtools::export_dir()?;
            let mut references = Vec::new();
            let entries = fs::read_dir(&dir)
                .map_err(|e| format!("nao foi possivel listar {}: {e}", dir.display()))?;
            for entry in entries.flatten() {
                let path = entry.path();
                if !path.is_file() {
                    continue;
                }
                let name = path
                    .file_name()
                    .map(|value| value.to_string_lossy().to_string())
                    .unwrap_or_default();
                if !name.to_lowercase().ends_with(".png") {
                    continue;
                }
                let bytes = entry.metadata().map(|meta| meta.len()).unwrap_or(0);
                let dimensions = png_size(&path).unwrap_or((0, 0));
                references.push(json!({
                    "name": name,
                    "path": path.display().to_string(),
                    "bytes": bytes,
                    "width": dimensions.0,
                    "height": dimensions.1,
                    "source": if name.starts_with("design-") { "design_capture" } else { "outra captura" },
                }));
            }
            references.sort_by(|a, b| {
                b["name"].as_str().unwrap_or("").cmp(a["name"].as_str().unwrap_or(""))
            });
            Ok(json_result(json!({
                "directory": dir.display().to_string(),
                "count": references.len(),
                "references": references,
                "note": "os cinco modos de comparacao (Overlay, Diff, Side-by-side, Slider e Hover) e a regua de pixels rodam na webview, na aba Design do app; aqui estao as referencias em disco que eles consomem",
            })))
        }
        "bug_capture" => {
            let serial = serial()?;
            let seconds = i("seconds").unwrap_or(15).clamp(3, 180) as u64;
            let mut actions = arr("actions");
            if actions.is_empty() {
                if let Some(raw) = o("actions") {
                    actions = raw
                        .split(',')
                        .map(|item| item.trim().to_owned())
                        .filter(|item| !item.is_empty())
                        .collect();
                }
            }
            let remote = format!("/sdcard/droiddock-mcp-bug-{}.mp4", std::process::id());
            let mut record = Command::new(crate::adb_exe(&ctx.state));
            record
                .arg("-s")
                .arg(&serial)
                .arg("shell")
                .arg("screenrecord")
                .arg("--time-limit")
                .arg(seconds.to_string())
                .arg(&remote);
            quiet(&mut record);
            let mut child = record
                .spawn()
                .map_err(|e| format!("nao foi possivel iniciar o screenrecord: {e}"))?;
            thread::sleep(Duration::from_secs(seconds + 3));
            if matches!(child.try_wait(), Ok(None)) {
                let _ = child.kill();
            }
            let _ = child.wait();
            let logcat = ctx
                .adb(
                    &["-s", serial.as_str(), "logcat", "-d", "-v", "threadtime", "-t", "4000"],
                    crate::devtools::LOGCAT,
                )
                .unwrap_or_else(|e| format!("logcat indisponivel: {e}"));
            let temp = std::env::temp_dir().join(format!("droiddock-mcp-bug-{}", std::process::id()));
            fs::create_dir_all(&temp)
                .map_err(|e| format!("nao foi possivel criar {}: {e}", temp.display()))?;
            let pulled = temp.join("video.mp4");
            let pull_out = ctx
                .adb(
                    &["-s", serial.as_str(), "pull", &remote, &pulled.display().to_string()],
                    LONG,
                )
                .unwrap_or_default();
            let video_size = fs::metadata(&pulled).map(|meta| meta.len()).unwrap_or(0);
            let video_ok = video_size > crate::devtools::MIN_VIDEO_BYTES;
            let dump = ctx.sh(&serial, "dumpsys activity activities", SHORT).unwrap_or_default();
            let top = dump
                .lines()
                .find(|line| line.contains("mResumedActivity") || line.contains("topResumedActivity"))
                .unwrap_or("")
                .trim()
                .to_owned();
            let props = ctx.sh(&serial, "getprop", SHORT).unwrap_or_default();
            let generated = stamp();
            let timeline = json!({
                "serial": serial,
                "windowSeconds": seconds,
                "capturedAt": generated,
                "actions": actions,
                "source": "MCP bug_capture",
            });
            let members = ["video.mp4", "logcat.txt", "timeline.json", "metadata.json"];
            let metadata = json!({
                "app": "DroidDock",
                "kind": "bug-bundle",
                "serial": serial,
                "model": pick_prop(&props, "ro.product.model"),
                "sdk": pick_prop(&props, "ro.build.version.sdk"),
                "windowSeconds": seconds,
                "generatedAt": generated,
                "topActivity": top,
                "members": members,
                "source": "MCP bug_capture",
            });
            let mut zip = crate::devtools::ZipBuilder::new();
            if video_ok {
                let bytes = fs::read(&pulled)
                    .map_err(|e| format!("nao foi possivel ler {}: {e}", pulled.display()))?;
                zip.add("video.mp4", &bytes);
            }
            zip.add("logcat.txt", logcat.as_bytes());
            zip.add("timeline.json", timeline.to_string().as_bytes());
            zip.add("metadata.json", metadata.to_string().as_bytes());
            let (bytes, added) = zip.finish();
            let name = format!("bug-{generated}.zip");
            let path = crate::devtools::export_dir()?.join(sanitize_name(&name));
            fs::write(&path, &bytes)
                .map_err(|e| format!("nao foi possivel gravar {}: {e}", path.display()))?;
            let _ = ctx.sh(&serial, &format!("rm -f {}", crate::devtools::sq(&remote)), SHORT);
            let _ = fs::remove_dir_all(&temp);
            Ok(json_result(json!({
                "serial": serial,
                "path": path.display().to_string(),
                "bytes": bytes.len(),
                "seconds": seconds,
                "members": added,
                "videoCaptured": video_ok,
                "pullOutput": clip(&pull_out, 4),
                "note": if video_ok {
                    "bundle completo: video, logcat, linha do tempo e metadados".to_owned()
                } else {
                    "o screenrecord nao produziu um video utilizavel neste dispositivo (arquivo ausente ou truncado); o zip foi salvo com logcat, linha do tempo e metadados".to_owned()
                },
            })))
        }
        "bug_metadata" => {
            let serial = serial()?;
            let props = ctx.sh(&serial, "getprop", SHORT)?;
            let dump = ctx.sh(&serial, "dumpsys activity activities", SHORT).unwrap_or_default();
            let top = dump
                .lines()
                .find(|line| line.contains("mResumedActivity") || line.contains("topResumedActivity"))
                .unwrap_or("")
                .trim()
                .to_owned();
            Ok(json_result(json!({
                "serial": serial,
                "model": pick_prop(&props, "ro.product.model"),
                "manufacturer": pick_prop(&props, "ro.product.manufacturer"),
                "android": pick_prop(&props, "ro.build.version.release"),
                "sdk": pick_prop(&props, "ro.build.version.sdk"),
                "fingerprint": pick_prop(&props, "ro.build.fingerprint"),
                "topActivity": top,
                "generatedAt": stamp(),
            })))
        }
        "catalog_images" => {
            let out = ctx.sdk_run("sdkmanager", &["--list"], LONG)?;
            let mut parsed = crate::devtools::parse_catalog(&out);
            if let Some(object) = parsed.as_object_mut() {
                object.insert("command".to_owned(), json!("sdkmanager --list"));
                object.insert(
                    "note".to_owned(),
                    json!("mesma leitura que a aba Catalog do app usa, incluindo apis, variantes e abis"),
                );
            }
            Ok(json_result(parsed))
        }
        "catalog_install" => {
            let package = s("package")?;
            const ALLOWED: [&str; 6] = [
                "system-images;",
                "platforms;",
                "build-tools;",
                "emulator",
                "platform-tools",
                "cmdline-tools;",
            ];
            if !ALLOWED.iter().any(|prefix| package.starts_with(prefix)) {
                return Err(format!(
                    "pacote recusado: '{package}' (use um caminho do sdkmanager, por exemplo system-images;android-35;google_apis;x86_64)"
                ));
            }
            if !package
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, ';' | '-' | '_' | '.'))
            {
                return Err(format!("pacote recusado por conter caracteres invalidos: '{package}'"));
            }
            let out = ctx.sdk_run("sdkmanager", &["--install", &package], LONG)?;
            Ok(json_result(json!({
                "package": package,
                "output": clip(&out, 20),
                "note": "esta chamada bloqueia ate o sdkmanager terminar; no app o mesmo fluxo roda em segundo plano com barra de progresso",
            })))
        }
        "catalog_installed" => {
            let out = ctx.sdk_run("sdkmanager", &["--list_installed"], LONG)?;
            let lines = out.lines().filter(|line| !line.trim().is_empty()).count();
            Ok(json_result(json!({
                "command": "sdkmanager --list_installed",
                "lines": lines,
                "output": clip(&out, 200),
            })))
        }
        "proxy_status" => Ok(json_result(crate::proxy::status_json())),
        "proxy_start" => {
            let port = i("port").unwrap_or(8888).clamp(1024, 65535) as u16;
            Ok(json_result(crate::proxy::proxy_start(port)?))
        }
        "proxy_stop" => Ok(json_result(crate::proxy::proxy_stop()?)),
        "proxy_requests" => {
            let limit = i("limit").unwrap_or(50).clamp(1, 1000) as usize;
            let entries = crate::proxy::proxy_requests(limit)?;
            Ok(json_result(json!({
                "count": entries.len(),
                "requests": entries,
            })))
        }
        "proxy_clear" => Ok(json_result(crate::proxy::proxy_clear()?)),
        "proxy_export_har" => {
            let requested = s("path")?;
            let resolved = if Path::new(&requested).is_absolute() {
                requested.clone()
            } else {
                let mut name = requested.clone();
                if !name.to_lowercase().ends_with(".har") {
                    name.push_str(".har");
                }
                crate::devtools::export_dir()?
                    .join(sanitize_name(&name))
                    .display()
                    .to_string()
            };
            let out = crate::proxy::proxy_export_har(resolved.clone())?;
            Ok(json_result(json!({"path": resolved, "output": out})))
        }
        "proxy_curl" => {
            let id = i("id").ok_or_else(|| "o parametro 'id' e obrigatorio".to_owned())?;
            if id < 0 {
                return Err("o parametro 'id' deve ser positivo".to_owned());
            }
            Ok(text(crate::proxy::proxy_curl(id as u64)?))
        }
        "proxy_ca_info" => {
            let status = crate::proxy::status_json();
            let pem = crate::proxy::ca_pem_path().map(|path| path.display().to_string());
            Ok(json_result(json!({
                "caPath": status.get("caPath").cloned().unwrap_or(Value::Null),
                "caFingerprint": status.get("caFingerprint").cloned().unwrap_or(Value::Null),
                "pemPath": pem,
                "installedOn": status.get("caInstalledSerial").cloned().unwrap_or(Value::Null),
                "note": "a CA e gerada localmente na primeira execucao e nunca sai desta maquina",
            })))
        }
        "proxy_install_ca" => {
            let serial = serial()?;
            Ok(json_result(crate::proxy::install_ca(&serial, &ctx.state)?))
        }
        "proxy_set_device_proxy" => {
            let serial = serial()?;
            let host = require_token(&s("host")?, "host do proxy")?;
            let port = i("port")
                .ok_or_else(|| "o parametro 'port' e obrigatorio".to_owned())?
                .clamp(1, 65535);
            let value = format!("{host}:{port}");
            ctx.sh(
                &serial,
                &format!("settings put global http_proxy {}", crate::devtools::sq(&value)),
                SHORT,
            )?;
            let applied = ctx.sh(&serial, "settings get global http_proxy", SHORT)?;
            let status = crate::proxy::status_json();
            Ok(json_result(json!({
                "serial": serial,
                "httpProxy": applied.trim(),
                "proxyRunning": status.get("running").cloned().unwrap_or(Value::Bool(false)),
                "note": "para voltar ao normal envie host ':0' ou use settings put global http_proxy :0",
            })))
        }
        "mcp_server_info" => {
            let tools = tool_catalog();
            Ok(json_result(json!({
                "name": "droiddock",
                "version": env!("CARGO_PKG_VERSION"),
                "protocolVersions": PROTOCOL_VERSIONS,
                "tools": tools.len(),
                "endpoint": format!("http://127.0.0.1:{}/mcp", ctx.port),
                "loopbackOnly": true,
                "uptimeSeconds": ctx.started.elapsed().as_secs(),
                "snippet": format!(
                    "{{\"mcpServers\":{{\"droiddock\":{{\"type\":\"http\",\"url\":\"http://127.0.0.1:{}/mcp\"}}}}}}",
                    ctx.port
                ),
            })))
        }
        other => Err(format!("tool desconhecida: {other}")),
    }
}

pub(crate) fn xml_nodes(xml: &str) -> Vec<&str> {
    let mut nodes = Vec::new();
    let mut rest = xml;
    while let Some(start) = rest.find("<node ") {
        let after = &rest[start + "<node ".len()..];
        match after.find("/>") {
            Some(end) => {
                nodes.push(&after[..end]);
                rest = &after[end + 2..];
            }
            None => break,
        }
    }
    nodes
}

pub(crate) fn xml_attr(node: &str, key: &str) -> String {
    let needle = format!("{key}=\"");
    let Some(start) = node.find(&needle) else {
        return String::new();
    };
    let after = &node[start + needle.len()..];
    match after.find('"') {
        Some(end) => after[..end].to_owned(),
        None => String::new(),
    }
}

pub(crate) fn xml_bounds(node: &str) -> Option<(f64, f64, f64, f64)> {
    let raw = xml_attr(node, "bounds");
    let cleaned = raw.replace('[', " ").replace(']', " ").replace(',', " ");
    let values: Vec<f64> = cleaned
        .split_whitespace()
        .filter_map(|token| token.parse::<f64>().ok())
        .collect();
    match values.as_slice() {
        [x1, y1, x2, y2, ..] => Some((*x1, *y1, *x2, *y2)),
        _ => None,
    }
}

pub(crate) fn xml_center(node: &str) -> Option<(i64, i64)> {
    let (x1, y1, x2, y2) = xml_bounds(node)?;
    Some((((x1 + x2) / 2.0) as i64, ((y1 + y2) / 2.0) as i64))
}

pub(crate) fn wm_density_value(dump: &str) -> f64 {
    dump.lines()
        .find_map(|line| line.split_whitespace().last().and_then(|v| v.parse::<f64>().ok()))
        .filter(|value| *value > 0.0)
        .unwrap_or(160.0)
}

pub(crate) fn xml_find(xml: &str, needle: &str) -> Option<String> {
    let lowered = needle.to_lowercase();
    for node in xml_nodes(xml) {
        let text = xml_attr(node, "text").to_lowercase();
        let desc = xml_attr(node, "content-desc").to_lowercase();
        if (!text.is_empty() && text.contains(&lowered)) || (!desc.is_empty() && desc.contains(&lowered))
        {
            return Some(node.to_owned());
        }
    }
    None
}

fn xml_matches(xml: &str, needle: &str) -> Vec<Value> {
    let needle = needle.to_lowercase();
    xml_nodes(xml)
        .into_iter()
        .filter(|node| {
            ["text", "content-desc", "resource-id"]
                .iter()
                .any(|attribute| xml_attr(node, attribute).to_lowercase().contains(&needle))
        })
        .map(|node| {
            json!({
                "text": xml_attr(node, "text"),
                "contentDesc": xml_attr(node, "content-desc"),
                "resourceId": xml_attr(node, "resource-id"),
                "class": xml_attr(node, "class"),
                "clickable": xml_attr(node, "clickable") == "true",
                "bounds": xml_attr(node, "bounds"),
                "center": xml_center(node).map(|(x, y)| json!({"x": x, "y": y})),
            })
        })
        .collect()
}

fn input_text_command(text: &str) -> Result<String, String> {
    if !text.chars().all(|c| c.is_ascii_graphic() || c == ' ') {
        return Err(
            "sem um espelhamento aberto no DroidDock o Android so aceita texto ASCII em uma linha; abra o Live desse aparelho para digitar acentos e emojis"
                .to_owned(),
        );
    }
    Ok(format!("input text {}", crate::devtools::sq(&text.replace(' ', "%s"))))
}

fn a11y_xml(ctx: &Ctx, serial: &str) -> Result<String, String> {
    let tty_out = ctx.sh(serial, "uiautomator dump /dev/tty", LONG).unwrap_or_default();
    if let Some(xml) = crate::devtools::extract_hierarchy_xml(&tty_out) {
        return Ok(xml);
    }
    const REMOTE: &str = "/sdcard/droiddock-a11y.xml";
    let fallback = ctx.sh(
        serial,
        &format!("rm -f {REMOTE} && uiautomator dump {REMOTE} && cat {REMOTE}; rm -f {REMOTE}"),
        LONG,
    )?;
    if let Some(xml) = crate::devtools::extract_hierarchy_xml(&fallback) {
        return Ok(xml);
    }
    Err(format!(
        "o uiautomator nao devolveu uma hierarquia XML ({} bytes). Telas com FLAG_SECURE, \
         dialogs do sistema ou apps protegidos nao permitem o dump: {}",
        fallback.len(),
        clip(&fallback, 6)
    ))
}

struct Server {
    port: u16,
    started: Instant,
    stop: Arc<AtomicBool>,
    hits: Arc<AtomicU64>,
    errors: Arc<Mutex<Vec<String>>>,
    token: Option<String>,
    accept_thread: Option<thread::JoinHandle<()>>,
}

static SERVER: Mutex<Option<Server>> = Mutex::new(None);

fn push_error(errors: &Mutex<Vec<String>>, message: String) {
    let mut list = lock(errors);
    list.push(message);
    if list.len() > 20 {
        let excess = list.len() - 20;
        list.drain(0..excess);
    }
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn read_chunked(stream: &mut TcpStream, mut pending: Vec<u8>) -> Result<Vec<u8>, String> {
    let mut out: Vec<u8> = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        let end = loop {
            if let Some(index) = find_subslice(&pending, b"\r\n") {
                break index;
            }
            let read = stream
                .read(&mut buf)
                .map_err(|e| format!("falha lendo o corpo HTTP: {e}"))?;
            if read == 0 {
                return Err("corpo HTTP chunked terminou no meio".to_owned());
            }
            pending.extend_from_slice(&buf[..read]);
        };
        let header = String::from_utf8_lossy(&pending[..end]).to_string();
        let size = header.split(';').next().unwrap_or("0").trim().to_owned();
        let size = usize::from_str_radix(&size, 16)
            .map_err(|_| format!("cabecalho de chunk invalido: '{header}'"))?;
        pending.drain(..end + 2);
        if size == 0 {
            return Ok(out);
        }
        while pending.len() < size + 2 {
            let read = stream
                .read(&mut buf)
                .map_err(|e| format!("falha lendo o corpo HTTP: {e}"))?;
            if read == 0 {
                return Err("corpo HTTP chunked terminou no meio".to_owned());
            }
            pending.extend_from_slice(&buf[..read]);
        }
        if out.len() + size > MAX_BODY {
            return Err(format!("corpo JSON-RPC grande demais (limite {MAX_BODY} bytes)"));
        }
        out.extend_from_slice(&pending[..size]);
        pending.drain(..size + 2);
    }
}

#[derive(Default)]
struct HttpRequest {
    method: String,
    path: String,
    body: String,
    wants_sse: bool,
    authorization: Option<String>,
    origin: Option<String>,
    host: Option<String>,
    protocol: Option<String>,
}

fn read_request(stream: &mut TcpStream) -> Result<HttpRequest, String> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(20)));
    let mut buf: Vec<u8> = Vec::with_capacity(8192);
    let mut chunk = [0u8; 8192];
    let head_end = loop {
        if let Some(index) = find_subslice(&buf, b"\r\n\r\n") {
            break index + 4;
        }
        if buf.len() > 128 * 1024 {
            return Err("cabecalho HTTP grande demais".to_owned());
        }
        let read = stream
            .read(&mut chunk)
            .map_err(|e| format!("falha lendo a requisicao HTTP: {e}"))?;
        if read == 0 {
            return Err("requisicao HTTP incompleta".to_owned());
        }
        buf.extend_from_slice(&chunk[..read]);
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
    let mut lines = head.split("\r\n");
    let request_line = lines.next().unwrap_or_default().to_owned();
    let mut parts = request_line.split(' ');
    let mut request = HttpRequest {
        method: parts.next().unwrap_or_default().trim().to_uppercase(),
        path: parts.next().unwrap_or("/").split('?').next().unwrap_or("/").trim().to_owned(),
        ..HttpRequest::default()
    };
    let mut content_length = 0usize;
    let mut is_chunked = false;
    for line in lines {
        let Some((name, value)) = line.split_once(':') else { continue };
        let value = value.trim();
        if value.is_empty() {
            continue;
        }
        match name.trim().to_ascii_lowercase().as_str() {
            "content-length" => content_length = value.parse().unwrap_or(0),
            "transfer-encoding" => is_chunked = value.to_ascii_lowercase().contains("chunked"),
            "accept" => request.wants_sse = accepts_only_sse(value),
            "authorization" => request.authorization = Some(value.to_owned()),
            "origin" => request.origin = Some(value.to_owned()),
            "host" => request.host = Some(value.to_owned()),
            "mcp-protocol-version" => request.protocol = Some(value.to_owned()),
            _ => {}
        }
    }
    if content_length > MAX_BODY {
        return Err(format!("corpo JSON-RPC grande demais (limite {MAX_BODY} bytes)"));
    }
    let mut body = buf[head_end..].to_vec();
    if is_chunked {
        body = read_chunked(stream, body)?;
    } else {
        while body.len() < content_length {
            let read = stream
                .read(&mut chunk)
                .map_err(|e| format!("falha lendo o corpo HTTP: {e}"))?;
            if read == 0 {
                break;
            }
            body.extend_from_slice(&chunk[..read]);
        }
        if body.len() > content_length {
            body.truncate(content_length);
        }
    }
    if body.len() > MAX_BODY {
        return Err(format!("corpo JSON-RPC grande demais (limite {MAX_BODY} bytes)"));
    }
    request.body = String::from_utf8_lossy(&body).to_string();
    Ok(request)
}

fn accepts_only_sse(accept: &str) -> bool {
    let accept = accept.to_ascii_lowercase();
    accept.contains("text/event-stream") && !accept.contains("application/json") && !accept.contains("*/*")
}

fn is_loopback_host(authority: &str) -> bool {
    let host = match authority.strip_prefix('[') {
        Some(rest) => rest.split(']').next().unwrap_or_default(),
        None => authority.split(':').next().unwrap_or_default(),
    };
    host.eq_ignore_ascii_case("localhost")
        || host.parse::<std::net::IpAddr>().is_ok_and(|address| address.is_loopback())
}

fn is_trusted_origin(origin: &str) -> bool {
    match origin.split_once("://") {
        Some(("http" | "https", authority)) => is_loopback_host(authority),
        Some(_) => true,
        None => false,
    }
}

struct Reply<'a> {
    stream: &'a mut TcpStream,
    origin: Option<String>,
}

impl Reply<'_> {
    fn send(&mut self, status: &str, content_type: &str, body: &str) {
        self.send_with(status, content_type, body, "");
    }

    fn send_with(&mut self, status: &str, content_type: &str, body: &str, extra: &str) {
        let cors = self.origin.as_ref().map_or_else(String::new, |origin| {
            format!(
                "Access-Control-Allow-Origin: {origin}\r\nVary: Origin\r\n\
                 Access-Control-Allow-Headers: content-type, mcp-session-id, mcp-protocol-version, accept, authorization\r\n\
                 Access-Control-Allow-Methods: POST, OPTIONS\r\n"
            )
        });
        let head = format!(
            "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\n\
             Cache-Control: no-store\r\n{cors}{extra}Connection: close\r\n\r\n",
            body.len()
        );
        let _ = self.stream.write_all(head.as_bytes());
        let _ = self.stream.write_all(body.as_bytes());
        let _ = self.stream.flush();
    }

    fn refuse(&mut self, errors: &Mutex<Vec<String>>, status: &str, message: &str, extra: &str) {
        push_error(errors, message.to_owned());
        let body = rpc_error(Value::Null, -32600, message, None).to_string();
        self.send_with(status, "application/json", &body, extra);
    }
}

fn rpc_result(id: Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

fn rpc_error(id: Value, code: i64, message: &str, data: Option<Value>) -> Value {
    let mut error = json!({"code": code, "message": message});
    if let Some(data) = data {
        error["data"] = data;
    }
    json!({"jsonrpc": "2.0", "id": id, "error": error})
}

fn dispatch(ctx: &Ctx, message: &Value, hits: &AtomicU64) -> Option<Value> {
    hits.fetch_add(1, Ordering::Relaxed);
    if !message.is_object() {
        return Some(rpc_error(
            Value::Null,
            -32600,
            "cada mensagem JSON-RPC precisa ser um objeto",
            None,
        ));
    }
    let method = message
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_owned();
    let id = message.get("id").cloned();
    if method.is_empty() {
        return Some(rpc_error(
            id.unwrap_or(Value::Null),
            -32600,
            "mensagem sem 'method'",
            None,
        ));
    }
    let id = id?;
    let params = message.get("params").cloned().unwrap_or(Value::Null);
    let response = match method.as_str() {
        "initialize" => rpc_result(
            id,
            json!({
                "protocolVersion": negotiated_version(&params),
                "capabilities": {"tools": {"listChanged": false}},
                "serverInfo": {"name": "droiddock", "version": env!("CARGO_PKG_VERSION")},
                "instructions": format!(
                    "Servidor MCP do DroidDock ({} tools). Cada tool executa adb, o console do \
                     emulador ou as ferramentas do SDK Android de verdade: nunca devolve resultado \
                     inventado, e uma recusa do aparelho vira erro com a saida real. O servidor \
                     escuta apenas em 127.0.0.1:{}, enquanto o DroidDock estiver aberto, inclusive em \
                     segundo plano.",
                    tool_catalog().len(),
                    ctx.port
                ),
            }),
        ),
        "ping" => rpc_result(id, json!({})),
        "tools/list" => rpc_result(id, json!({"tools": tool_catalog()})),
        "tools/call" => {
            let name = params
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_owned();
            if name.is_empty() {
                rpc_error(id, -32602, "tools/call exige o campo 'name'", None)
            } else {
                let args = match params.get("arguments") {
                    Some(Value::Object(_)) => params["arguments"].clone(),
                    Some(Value::Null) | None => json!({}),
                    Some(other) => {
                        return Some(rpc_error(
                            id,
                            -32602,
                            "'arguments' precisa ser um objeto",
                            Some(json!({"recebido": other})),
                        ))
                    }
                };
                match call_tool(ctx, &name, &args) {
                    Ok(value) => rpc_result(id, value),
                    Err(message) => rpc_result(id, tool_err(message)),
                }
            }
        }
        "resources/list" => rpc_result(id, json!({"resources": []})),
        "resources/templates/list" => rpc_result(id, json!({"resourceTemplates": []})),
        "prompts/list" => rpc_result(id, json!({"prompts": []})),
        "logging/setLevel" => rpc_result(id, json!({})),
        "notifications/initialized" => rpc_result(id, json!({})),
        "completion/complete" => rpc_result(
            id,
            json!({"completion": {"values": [], "total": 0, "hasMore": false}}),
        ),
        other => rpc_error(
            id,
            -32601,
            &format!("metodo nao suportado: '{other}'"),
            Some(json!({"metodos": [
                "initialize", "ping", "tools/list", "tools/call",
                "resources/list", "prompts/list", "logging/setLevel"
            ]})),
        ),
    };
    Some(response)
}

fn negotiated_version(params: &Value) -> &'static str {
    let requested = params.get("protocolVersion").and_then(Value::as_str).unwrap_or_default();
    PROTOCOL_VERSIONS.into_iter().find(|version| *version == requested).unwrap_or(PROTOCOL_VERSIONS[0])
}

fn handle_connection(
    stream: &mut TcpStream,
    ctx: &Ctx,
    hits: &AtomicU64,
    errors: &Mutex<Vec<String>>,
) {
    let request = match read_request(stream) {
        Ok(request) => request,
        Err(message) => {
            push_error(errors, message.clone());
            Reply { stream, origin: None }.send(
                "400 Bad Request",
                "application/json",
                &rpc_error(Value::Null, -32700, &message, None).to_string(),
            );
            return;
        }
    };
    let mut reply = Reply { stream, origin: None };
    if let Some(origin) = request.origin.as_deref().filter(|origin| !is_trusted_origin(origin)) {
        reply.refuse(errors, "403 Forbidden", &format!("origem recusada: {origin}"), "");
        return;
    }
    if let Some(host) = request.host.as_deref().filter(|host| !is_loopback_host(host)) {
        reply.refuse(errors, "403 Forbidden", &format!("host recusado: {host}"), "");
        return;
    }
    reply.origin = request.origin.clone();
    if !matches!(request.path.as_str(), "/" | "/mcp" | "/mcp/") {
        reply.refuse(errors, "404 Not Found", &format!("caminho desconhecido: {}", request.path), "");
        return;
    }
    if request.method == "OPTIONS" {
        reply.send("204 No Content", "text/plain; charset=utf-8", "");
        return;
    }
    if let Some(expected) = ctx.token.as_deref() {
        if request.authorization.as_deref() != Some(format!("Bearer {expected}").as_str()) {
            reply.refuse(
                errors,
                "401 Unauthorized",
                "este servidor MCP exige o header Authorization: Bearer <token>",
                "WWW-Authenticate: Bearer\r\n",
            );
            return;
        }
    }
    if request.method == "GET" && request.path == "/" {
        let info = json!({
            "name": "droiddock",
            "protocolVersions": PROTOCOL_VERSIONS,
            "endpoint": format!("http://127.0.0.1:{}/mcp", ctx.port),
            "tools": TOOLS.len(),
        });
        reply.send("200 OK", "application/json", &info.to_string());
        return;
    }
    if request.method != "POST" {
        reply.refuse(
            errors,
            "405 Method Not Allowed",
            &format!("{} nao e aceito, envie JSON-RPC por POST", request.method),
            "Allow: POST, OPTIONS\r\n",
        );
        return;
    }
    if let Some(version) = request.protocol.as_deref().filter(|version| !PROTOCOL_VERSIONS.contains(version)) {
        let message = format!("versao de protocolo nao suportada: {version}");
        push_error(errors, message.clone());
        let body = rpc_error(Value::Null, -32600, &message, Some(json!({"supported": PROTOCOL_VERSIONS})));
        reply.send("400 Bad Request", "application/json", &body.to_string());
        return;
    }
    let trimmed = request.body.trim();
    if trimmed.is_empty() {
        reply.send("202 Accepted", "text/plain; charset=utf-8", "");
        return;
    }
    let parsed: Value = match serde_json::from_str(trimmed) {
        Ok(value) => value,
        Err(e) => {
            let message = format!("corpo nao e JSON valido: {e}");
            push_error(errors, message.clone());
            reply.send("400 Bad Request",
                "application/json",
                &rpc_error(Value::Null, -32700, &message, None).to_string(),
            );
            return;
        }
    };
    let was_batch = parsed.is_array();
    let responses: Vec<Value> = match &parsed {
        Value::Array(items) => items
            .iter()
            .filter_map(|item| dispatch(ctx, item, hits))
            .collect(),
        single => dispatch(ctx, single, hits).into_iter().collect(),
    };
    if responses.is_empty() {
        reply.send("202 Accepted", "text/plain; charset=utf-8", "");
        return;
    }
    let payload = if was_batch {
        Value::Array(responses).to_string()
    } else {
        responses
            .into_iter()
            .next()
            .unwrap_or(Value::Null)
            .to_string()
    };
    if request.wants_sse {
        reply.send("200 OK",
            "text/event-stream",
            &format!("event: message\ndata: {payload}\n\n"),
        );
    } else {
        reply.send("200 OK", "application/json", &payload);
    }
}

fn serve(
    listener: TcpListener,
    ctx: Arc<Ctx>,
    stop: Arc<AtomicBool>,
    hits: Arc<AtomicU64>,
    errors: Arc<Mutex<Vec<String>>>,
) {
    let _ = listener.set_nonblocking(false);
    let mut workers: Vec<thread::JoinHandle<()>> = Vec::new();
    while !stop.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((mut stream, peer)) => {
                if stop.load(Ordering::SeqCst) {
                    break;
                }
                if !peer.ip().is_loopback() {
                    continue;
                }
                let _ = stream.set_nonblocking(false);
                workers.retain(|handle| !handle.is_finished());
                if workers.len() >= 24 {
                    continue;
                }
                let ctx = Arc::clone(&ctx);
                let hits = Arc::clone(&hits);
                let errors = Arc::clone(&errors);
                workers.push(thread::spawn(move || {
                    handle_connection(&mut stream, &ctx, &hits, &errors);
                }));
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => {
                if stop.load(Ordering::SeqCst) {
                    break;
                }
                push_error(&errors, format!("falha no accept: {e}"));
                thread::sleep(Duration::from_millis(80));
            }
        }
    }
    for worker in workers {
        let _ = worker.join();
    }
}

fn status_value() -> Value {
    let saved = settings();
    let guard = lock(&SERVER);
    let mut status = json!({
        "running": false,
        "port": saved.port,
        "token": saved.token,
        "tools": TOOLS.len(),
        "endpoint": format!("http://127.0.0.1:{}/mcp", saved.port),
        "requests": 0,
        "uptimeSeconds": 0,
        "errors": Vec::<String>::new(),
    });
    if let Some(server) = guard.as_ref() {
        status["running"] = json!(true);
        status["port"] = json!(server.port);
        status["token"] = json!(server.token);
        status["endpoint"] = json!(format!("http://127.0.0.1:{}/mcp", server.port));
        status["requests"] = json!(server.hits.load(Ordering::Relaxed));
        status["uptimeSeconds"] = json!(server.started.elapsed().as_secs());
        status["errors"] = json!(*lock(&server.errors));
    }
    status
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Settings {
    enabled: bool,
    port: u16,
    token: Option<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self { enabled: false, port: DEFAULT_PORT, token: None }
    }
}

struct SettingsStore {
    path: PathBuf,
    current: Settings,
}

static SETTINGS: Mutex<Option<SettingsStore>> = Mutex::new(None);

fn settings() -> Settings {
    lock(&SETTINGS).as_ref().map(|store| store.current.clone()).unwrap_or_default()
}

fn remember(change: impl FnOnce(&mut Settings)) -> Result<(), String> {
    let mut slot = lock(&SETTINGS);
    let Some(store) = slot.as_mut() else { return Ok(()) };
    change(&mut store.current);
    json_store::save(&store.path, &store.current)
        .map_err(|e| format!("nao foi possivel salvar a configuracao do MCP: {e}"))
}

pub(crate) fn restore(path: PathBuf, binaries: &Path) -> Result<(), String> {
    let current: Settings = json_store::load(&path);
    *lock(&SETTINGS) = Some(SettingsStore { path, current: current.clone() });
    if current.enabled {
        start_server(current.port, current.token, binaries)?;
    }
    Ok(())
}

fn bind_near(port: u16) -> Result<TcpListener, String> {
    let taken = |e: &std::io::Error| {
        matches!(e.kind(), std::io::ErrorKind::AddrInUse | std::io::ErrorKind::PermissionDenied)
    };
    let mut refusal = String::new();
    for candidate in port..=port.saturating_add(if port == 0 { 0 } else { PORT_SEARCH }) {
        match TcpListener::bind((Ipv4Addr::LOCALHOST, candidate)) {
            Ok(listener) => return Ok(listener),
            Err(e) if taken(&e) => refusal = format!("a porta {port} e as seguintes estao ocupadas ({e})"),
            Err(e) => return Err(format!("nao foi possivel abrir a porta {candidate}: {e}")),
        }
    }
    Err(refusal)
}

fn start_server(port: u16, token: Option<String>, binaries: &Path) -> Result<u16, String> {
    let mut guard = lock(&SERVER);
    if let Some(server) = guard.as_ref() {
        return Err(format!("o servidor MCP ja esta no ar na porta {}", server.port));
    }
    let listener = bind_near(port)?;
    let bound = listener
        .local_addr()
        .map_err(|e| format!("porta aberta mas sem endereco local: {e}"))?
        .port();
    let mut ctx = Ctx::new(binaries.to_owned());
    ctx.port = bound;
    ctx.token = token.clone();
    let ctx = Arc::new(ctx);
    let stop = Arc::new(AtomicBool::new(false));
    let hits = Arc::new(AtomicU64::new(0));
    let errors = Arc::new(Mutex::new(Vec::new()));
    let accept_thread = {
        let stop = Arc::clone(&stop);
        let hits = Arc::clone(&hits);
        let errors = Arc::clone(&errors);
        thread::spawn(move || serve(listener, ctx, stop, hits, errors))
    };
    *guard = Some(Server {
        port: bound,
        started: Instant::now(),
        stop,
        hits,
        errors,
        token,
        accept_thread: Some(accept_thread),
    });
    Ok(bound)
}

#[tauri::command(async)]
pub(crate) fn mcp_start(
    port: u16,
    token: Option<String>,
    state: tauri::State<'_, crate::AppState>,
) -> Result<Value, String> {
    let token = token.map(|value| value.trim().to_owned()).filter(|value| !value.is_empty());
    if token.as_deref().is_some_and(|value| !valid_token(value)) {
        return Err("token invalido: use ate 64 letras, numeros, ponto, hifen ou _".to_owned());
    }
    let bound = start_server(port, token.clone(), &state.binaries_dir)?;
    remember(|settings| *settings = Settings { enabled: true, port: bound, token })?;
    Ok(status_value())
}

#[tauri::command(async)]
pub(crate) fn mcp_stop() -> Result<Value, String> {
    let taken = lock(&SERVER).take();
    let mut server = taken.ok_or_else(|| "o servidor MCP nao esta no ar".to_owned())?;
    server.stop.store(true, Ordering::SeqCst);
    let _ = TcpStream::connect_timeout(
        &std::net::SocketAddr::from((Ipv4Addr::LOCALHOST, server.port)),
        Duration::from_millis(250),
    );
    if let Some(handle) = server.accept_thread.take() {
        let _ = handle.join();
    }
    remember(|settings| settings.enabled = false)?;
    Ok(status_value())
}

#[tauri::command(async)]
pub(crate) fn mcp_status() -> Result<Value, String> {
    Ok(status_value())
}

#[tauri::command(async)]
pub(crate) fn mcp_list_tools() -> Result<Vec<Value>, String> {
    Ok(tool_catalog())
}

pub(crate) fn saved_endpoint(path: &Path) -> (u16, Option<String>) {
    let saved: Settings = json_store::load(path);
    (saved.port, saved.token)
}

pub(crate) fn settings_path() -> Option<PathBuf> {
    lock(&SETTINGS).as_ref().map(|store| store.path.clone())
}

pub(crate) fn active_endpoint_config() -> (u16, Option<String>) {
    let saved = settings();
    lock(&SERVER)
        .as_ref()
        .map_or((saved.port, saved.token), |server| (server.port, server.token.clone()))
}

#[tauri::command(async)]
pub(crate) fn mcp_config_snippet() -> Result<String, String> {
    let (port, token) = active_endpoint_config();
    let mut entry = json!({
        "type": "http",
        "url": format!("http://127.0.0.1:{port}/mcp"),
    });
    if let Some(token) = token {
        entry["headers"] = json!({ "Authorization": format!("Bearer {token}") });
    }
    let snippet = json!({ "mcpServers": { "droiddock": entry } });
    serde_json::to_string_pretty(&snippet)
        .map_err(|e| format!("nao foi possivel montar o trecho de configuracao: {e}"))
}

#[tauri::command(async)]
pub(crate) fn mcp_proxy_note() -> Result<Value, String> {
    Ok(json!({
        "proxy": crate::proxy::status_json(),
        "tools": tool_catalog().len(),
        "server": status_value(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_server<F: FnOnce(u16, &Ctx, &AtomicU64)>(body: F) {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("porta efemera livre");
        let port = listener.local_addr().expect("endereco local").port();
        let mut ctx = Ctx::new(PathBuf::from(env!("CARGO_MANIFEST_DIR")));
        ctx.port = port;
        let ctx = Arc::new(ctx);
        let stop = Arc::new(AtomicBool::new(false));
        let hits = Arc::new(AtomicU64::new(0));
        let errors = Arc::new(Mutex::new(Vec::new()));
        let worker = {
            let ctx = Arc::clone(&ctx);
            let stop = Arc::clone(&stop);
            let hits = Arc::clone(&hits);
            let errors = Arc::clone(&errors);
            thread::spawn(move || serve(listener, ctx, stop, hits, errors))
        };
        body(port, &ctx, &hits);
        stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect((Ipv4Addr::LOCALHOST, port));
        let _ = worker.join();
    }

    fn post(port: u16, payload: &str) -> (String, String) {
        let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).expect("conectar");
        stream.set_read_timeout(Some(Duration::from_secs(30))).ok();
        let request = format!(
            "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\n\
             Content-Length: {}\r\nConnection: close\r\n\r\n{payload}",
            payload.len()
        );
        stream.write_all(request.as_bytes()).expect("enviar");
        let _ = stream.flush();
        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).expect("ler resposta");
        split_response(&raw)
    }

    fn split_response(raw: &[u8]) -> (String, String) {
        let text = String::from_utf8_lossy(raw).to_string();
        let split = text.find("\r\n\r\n").unwrap_or(text.len());
        (
            text[..split].to_owned(),
            text.get(split + 4..).unwrap_or_default().to_owned(),
        )
    }

    #[test]
    fn json_rpc_handshake_lists_the_tools_and_runs_real_calls() {
        with_server(|port, _ctx, hits| {
            let (head, body) = post(
                port,
                r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"teste","version":"1"}}}"#,
            );
            assert!(head.starts_with("HTTP/1.1 200"), "status inesperado: {head}");
            let init: Value = serde_json::from_str(&body).expect("initialize devolve JSON");
            assert_eq!(init["jsonrpc"], json!("2.0"));
            assert_eq!(init["id"], json!(1));
            assert_eq!(init["result"]["protocolVersion"], json!("2024-11-05"));
            assert_eq!(init["result"]["serverInfo"]["name"], json!("droiddock"));

            let (_, body) = post(port, r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#);
            let listed: Value = serde_json::from_str(&body).expect("tools/list devolve JSON");
            let tools = listed["result"]["tools"]
                .as_array()
                .expect("tools/list devolve um array");
            assert!(
                tools.len() >= 78,
                "o contrato pede 78+ tools, vieram {}",
                tools.len()
            );

            let allowed = ["string", "integer", "number", "boolean", "array", "object"];
            let mut names = std::collections::HashSet::new();
            for tool in tools {
                let name = tool["name"].as_str().expect("toda tool tem nome").to_owned();
                assert!(names.insert(name.clone()), "tool duplicada: {name}");
                assert!(
                    !tool["description"].as_str().unwrap_or_default().is_empty(),
                    "tool {name} sem descricao"
                );
                let schema = &tool["inputSchema"];
                assert_eq!(schema["type"], json!("object"), "schema de {name}");
                assert_eq!(schema["additionalProperties"], json!(false), "schema de {name}");
                let properties = schema["properties"]
                    .as_object()
                    .unwrap_or_else(|| panic!("schema de {name} sem properties"));
                if let Some(required) = schema.get("required") {
                    let required = required.as_array().expect("required precisa ser array");
                    for key in required {
                        let key = key.as_str().expect("required precisa de strings");
                        assert!(
                            properties.contains_key(key),
                            "{name}: required '{key}' nao existe em properties"
                        );
                    }
                }
                for (key, prop) in properties {
                    let ty = prop["type"].as_str().unwrap_or_default();
                    assert!(
                        allowed.contains(&ty),
                        "{name}.{key} tem tipo invalido: '{ty}'"
                    );
                    assert!(
                        !prop["description"].as_str().unwrap_or_default().is_empty(),
                        "{name}.{key} sem descricao"
                    );
                    if ty == "array" {
                        assert_eq!(prop["items"]["type"], json!("string"), "{name}.{key}");
                    }
                }
            }
            for wanted in [
                "devices_list",
                "avd_create",
                "catalog_images",
                "apps_list",
                "intent_send",
                "fs_push",
                "snapshot_save",
                "perf_gfxinfo",
                "a11y_dump",
                "design_geometry",
                "bug_capture",
                "proxy_start",
                "proxy_export_har",
                "proxy_install_ca",
                "mcp_server_info",
            ] {
                assert!(names.contains(wanted), "tool ausente no catalogo: {wanted}");
            }

            for (id, name) in [
                (3, "intent_presets"),
                (4, "proxy_status"),
                (5, "mcp_server_info"),
            ] {
                let payload = format!(
                    r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":"{name}","arguments":{{}}}}}}"#
                );
                let (head, body) = post(port, &payload);
                assert!(head.starts_with("HTTP/1.1 200"), "{name}: {head}");
                let called: Value = serde_json::from_str(&body).expect("tools/call devolve JSON");
                let result = &called["result"];
                assert!(result["isError"] != json!(true), "{name} falhou: {result}");
                let text = result["content"][0]["text"].as_str().unwrap_or_default();
                assert!(!text.is_empty(), "{name} devolveu conteudo vazio");
            }
            assert!(
                hits.load(Ordering::Relaxed) >= 5,
                "o contador de mensagens nao acompanhou as chamadas"
            );
        });
    }

    #[test]
    fn unknown_tools_and_methods_come_back_as_real_errors() {
        with_server(|port, _ctx, _hits| {
            let (head, body) = post(
                port,
                r#"{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"nao_existe","arguments":{}}}"#,
            );
            assert!(head.starts_with("HTTP/1.1 200"), "{head}");
            let value: Value = serde_json::from_str(&body).expect("JSON");
            assert_eq!(value["result"]["isError"], json!(true));
            let text = value["result"]["content"][0]["text"]
                .as_str()
                .unwrap_or_default();
            assert!(text.contains("nao_existe"), "sem o nome da tool: {text}");

            let (_, body) = post(port, r#"{"jsonrpc":"2.0","id":8,"method":"tools/nao_existe"}"#);
            let value: Value = serde_json::from_str(&body).expect("JSON");
            assert_eq!(value["error"]["code"], json!(-32601));
            assert!(value["error"]["message"]
                .as_str()
                .unwrap_or_default()
                .contains("tools/nao_existe"));

            let (head, body) = post(port, "{ isso nao e json }");
            assert!(head.starts_with("HTTP/1.1 400"), "{head}");
            let value: Value = serde_json::from_str(&body).expect("JSON");
            assert_eq!(value["error"]["code"], json!(-32700));
        });
    }

    #[test]
    fn transport_handles_get_notifications_sse_and_chunked_bodies() {
        with_server(|port, _ctx, _hits| {
            let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).expect("conectar");
            stream
                .write_all(b"GET / HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
                .expect("enviar");
            let mut raw = Vec::new();
            stream.read_to_end(&mut raw).expect("ler");
            let (head, body) = split_response(&raw);
            assert!(head.starts_with("HTTP/1.1 200"), "{head}");
            assert!(body.contains("\"tools\""), "{body}");

            let (head, body) = post(port, r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#);
            assert!(head.starts_with("HTTP/1.1 202"), "{head}");
            assert!(body.is_empty(), "notificacao nao pode ter corpo: {body}");

            let payload = r#"{"jsonrpc":"2.0","id":9,"method":"ping"}"#;
            let (first, second) = payload.split_at(20);
            let chunked = format!(
                "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\n\
                 Transfer-Encoding: chunked\r\nConnection: close\r\n\r\n\
                 {:x}\r\n{first}\r\n{:x}\r\n{second}\r\n0\r\n\r\n",
                first.len(),
                second.len()
            );
            let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).expect("conectar");
            stream.write_all(chunked.as_bytes()).expect("enviar");
            let mut raw = Vec::new();
            stream.read_to_end(&mut raw).expect("ler");
            let (head, body) = split_response(&raw);
            assert!(head.starts_with("HTTP/1.1 200"), "{head}");
            assert!(body.contains("\"result\""), "chunked: {body}");
            assert!(!body.contains("\"error\""), "chunked: {body}");

            let payload = r#"{"jsonrpc":"2.0","id":10,"method":"ping"}"#;
            let request = format!(
                "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\n\
                 Accept: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                payload.len()
            );
            let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).expect("conectar");
            stream.write_all(request.as_bytes()).expect("enviar");
            let mut raw = Vec::new();
            stream.read_to_end(&mut raw).expect("ler");
            let (head, body) = split_response(&raw);
            assert!(head.starts_with("HTTP/1.1 200"), "{head}");
            assert!(head.contains("text/event-stream"), "{head}");
            assert!(body.starts_with("event: message\ndata: "), "{body}");
        });
    }

    fn raw(port: u16, request: &str) -> (String, String) {
        let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).expect("conectar");
        stream.set_read_timeout(Some(Duration::from_secs(10))).ok();
        stream.write_all(request.as_bytes()).expect("enviar");
        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).expect("ler resposta");
        split_response(&raw)
    }

    fn ping_with(headers: &str) -> String {
        let body = r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#;
        format!(
            "POST /mcp HTTP/1.1\r\n{headers}Content-Type: application/json\r\n\
             Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    }

    #[test]
    fn a_web_page_cannot_drive_the_phone() {
        with_server(|port, _ctx, hits| {
            for origin in ["https://evil.example", "http://127.0.0.1.evil.example", "null"] {
                let (head, _) = raw(port, &ping_with(&format!("Host: 127.0.0.1\r\nOrigin: {origin}\r\n")));
                assert!(head.starts_with("HTTP/1.1 403"), "{origin}: {head}");
                assert!(!head.contains("Access-Control-Allow-Origin"), "{origin}: {head}");
            }
            let (head, _) = raw(port, &ping_with("Host: evil.example\r\n"));
            assert!(head.starts_with("HTTP/1.1 403"), "{head}");
            assert_eq!(hits.load(Ordering::Relaxed), 0);

            let (head, _) = raw(port, &ping_with("Host: 127.0.0.1\r\nOrigin: http://localhost:6274\r\n"));
            assert!(head.starts_with("HTTP/1.1 200"), "{head}");
            assert!(head.contains("Access-Control-Allow-Origin: http://localhost:6274"), "{head}");
            let (head, _) = raw(port, &ping_with("Host: localhost\r\nOrigin: vscode-file://vscode-app\r\n"));
            assert!(head.starts_with("HTTP/1.1 200"), "{head}");
        });
    }

    #[test]
    fn the_transport_follows_the_negotiated_revision() {
        with_server(|port, _ctx, _hits| {
            let version = |requested: &str| {
                let (_, body) = post(
                    port,
                    &format!(
                        r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{"protocolVersion":"{requested}"}}}}"#
                    ),
                );
                let value: Value = serde_json::from_str(&body).expect("JSON");
                value["result"]["protocolVersion"].as_str().unwrap_or_default().to_owned()
            };
            assert_eq!(version("2025-06-18"), "2025-06-18");
            assert_eq!(version("2099-01-01"), PROTOCOL_VERSIONS[0]);

            let (head, _) = raw(port, "GET /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nAccept: text/event-stream\r\n\r\n");
            assert!(head.starts_with("HTTP/1.1 405"), "{head}");
            assert!(head.contains("Allow: POST"), "{head}");
            let (head, _) = raw(port, &ping_with("Host: 127.0.0.1\r\nMCP-Protocol-Version: 2099-01-01\r\n"));
            assert!(head.starts_with("HTTP/1.1 400"), "{head}");
            let (head, _) = raw(
                port,
                &ping_with("Host: 127.0.0.1\r\nMCP-Protocol-Version: 2025-11-25\r\nAccept: application/json, text/event-stream\r\n"),
            );
            assert!(head.starts_with("HTTP/1.1 200"), "{head}");
            assert!(head.contains("application/json"), "{head}");
        });
    }

    #[test]
    fn an_occupied_port_moves_the_server_to_the_next_free_one() {
        let occupied = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("porta livre");
        let port = occupied.local_addr().unwrap().port();
        if port > u16::MAX - PORT_SEARCH {
            return;
        }
        let bound = bind_near(port).expect("porta vizinha").local_addr().unwrap().port();
        assert!(bound > port && bound <= port + PORT_SEARCH, "{port} -> {bound}");
    }

    #[test]
    fn an_omitted_serial_is_only_accepted_when_there_is_no_doubt() {
        let online = |rows: &[(&str, &str)]| -> Vec<(String, String)> {
            rows.iter().map(|(serial, identity)| ((*serial).to_owned(), (*identity).to_owned())).collect()
        };
        assert!(sole_device(&[]).is_err());
        assert_eq!(sole_device(&online(&[("R3C", "R3C")])), Ok("R3C".to_owned()));
        assert_eq!(sole_device(&online(&[("R3C", "R3C"), ("192.168.0.9:1", "R3C")])), Ok("R3C".to_owned()));
        let doubt = sole_device(&online(&[("R3C", "R3C"), ("emulator-5554", "emulator-5554")])).unwrap_err();
        assert!(doubt.contains("R3C") && doubt.contains("emulator-5554"), "{doubt}");
    }

    #[test]
    fn typed_text_is_quoted_for_the_shell() {
        assert_eq!(input_text_command("oi mundo").unwrap(), "input text 'oi%smundo'");
        assert!(input_text_command("a; rm -rf /").unwrap().starts_with("input text '"));
        assert!(input_text_command("ação").is_err());
        assert!(input_text_command("a\nb").is_err());
    }

    #[test]
    fn elements_are_found_by_text_description_or_id() {
        let xml = r#"<hierarchy><node text="Entrar" content-desc="" resource-id="app:id/login" class="Button" clickable="true" bounds="[0,0][100,50]"/><node text="" content-desc="Menu" resource-id="" class="View" clickable="false" bounds="[10,10][30,30]"/></hierarchy>"#;
        let by_id = xml_matches(xml, "LOGIN");
        assert_eq!(by_id.len(), 1);
        assert_eq!(by_id[0]["center"], json!({"x": 50, "y": 25}));
        assert_eq!(xml_matches(xml, "menu")[0]["contentDesc"], json!("Menu"));
        assert!(xml_matches(xml, "ausente").is_empty());
    }

    #[test]
    fn the_bundled_skill_only_names_tools_that_exist() {
        let named = crate::mcp_agents::DROIDDOCK_SKILL_MD
            .split('`')
            .skip(1)
            .step_by(2)
            .filter(|token| token.contains('_') && token.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'));
        let mut checked = 0;
        for token in named {
            let known = TOOLS.iter().any(|(name, _, _)| *name == token)
                || HARDWARE_BUTTONS.iter().any(|(name, _)| *name == token);
            assert!(known, "a skill cita '{token}', que nao existe");
            checked += 1;
        }
        assert!(checked > 30, "{checked}");
    }

    #[test]
    fn command_surface_reports_the_catalog_and_the_config_snippet() {
        let status = mcp_status().expect("mcp_status");
        assert_eq!(status["running"], json!(false));
        assert!(status["tools"].as_u64().unwrap_or(0) >= 78);

        let tools = mcp_list_tools().expect("mcp_list_tools");
        assert_eq!(tools.len(), tool_catalog().len());

        let snippet = mcp_config_snippet().expect("mcp_config_snippet");
        let parsed: Value = serde_json::from_str(&snippet).expect("o snippet precisa ser JSON");
        let url = parsed["mcpServers"]["droiddock"]["url"]
            .as_str()
            .unwrap_or_default();
        assert!(url.starts_with("http://127.0.0.1:"), "{url}");
        assert!(url.ends_with("/mcp"), "{url}");

        let note = mcp_proxy_note().expect("mcp_proxy_note");
        assert!(note["tools"].as_u64().unwrap_or(0) >= 78);
        assert!(note["proxy"]["caFingerprint"].is_string(), "{note}");
    }
}