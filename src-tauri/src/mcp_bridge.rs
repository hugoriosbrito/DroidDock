use crate::mcp;
use serde_json::{json, Value};
use std::io::{self, BufRead, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::thread;
use std::time::Duration;

const FLAG: &str = "--mcp-stdio";
const CONNECT_PATIENCE: Duration = Duration::from_secs(3);

pub(crate) fn command_line(settings: &Path) -> io::Result<(String, Vec<String>)> {
    let program = std::env::current_exe()?;
    Ok((program.display().to_string(), vec![FLAG.to_owned(), settings.display().to_string()]))
}

pub(crate) fn requested(mut args: impl Iterator<Item = String>) -> Option<PathBuf> {
    args.find(|arg| arg == FLAG)?;
    args.next().map(PathBuf::from)
}

pub(crate) fn run(settings: &Path) -> io::Result<()> {
    relay_lines(io::stdin().lock(), io::stdout(), settings)
}

fn relay_lines(input: impl BufRead, output: impl Write + Send, settings: &Path) -> io::Result<()> {
    let output = Mutex::new(output);
    thread::scope(|scope| {
        for line in input.lines() {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            let output = &output;
            scope.spawn(move || {
                if let Some(answer) = answer(&line, settings) {
                    let mut output = output.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                    let _ = writeln!(output, "{answer}").and_then(|()| output.flush());
                }
            });
        }
        Ok(())
    })
}

fn answer(message: &str, settings: &Path) -> Option<String> {
    let id = serde_json::from_str::<Value>(message).ok().and_then(|value| value.get("id").cloned());
    match post(message, settings) {
        Ok(body) if body.trim().is_empty() => None,
        Ok(body) => Some(body.replace(['\r', '\n'], " ")),
        Err(reason) => id.map(|id| {
            json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32000, "message": reason } }).to_string()
        }),
    }
}

fn post(message: &str, settings: &Path) -> Result<String, String> {
    let (port, token) = mcp::saved_endpoint(settings);
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let mut stream = TcpStream::connect_timeout(&address, CONNECT_PATIENCE).map_err(|_| {
        "O servidor MCP do DroidDock esta desligado. Abra o DroidDock e ligue o servidor em MCP Server.".to_owned()
    })?;
    let authorization = token.map_or_else(String::new, |token| format!("Authorization: Bearer {token}\r\n"));
    let request = format!(
        "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\n\
         Accept: application/json\r\n{authorization}Content-Length: {}\r\nConnection: close\r\n\r\n{message}",
        message.len()
    );
    let mut response = Vec::new();
    stream
        .write_all(request.as_bytes())
        .and_then(|()| stream.read_to_end(&mut response))
        .map_err(|e| format!("O DroidDock encerrou a conexao antes de responder. {e}"))?;
    let response = String::from_utf8_lossy(&response);
    let (_, body) = response
        .split_once("\r\n\r\n")
        .ok_or_else(|| "O DroidDock devolveu uma resposta incompleta.".to_owned())?;
    Ok(body.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    fn settings_file(name: &str, port: u16) -> PathBuf {
        let path = std::env::temp_dir().join(format!("droiddock-bridge-{name}-{}.json", std::process::id()));
        std::fs::write(&path, json!({ "enabled": true, "port": port, "token": "segredo" }).to_string()).unwrap();
        path
    }

    #[test]
    fn the_flag_carries_the_settings_path() {
        let args = |list: &[&str]| list.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>().into_iter();
        assert_eq!(requested(args(&["droiddock.exe"])), None);
        assert_eq!(requested(args(&["droiddock.exe", FLAG])), None);
        assert_eq!(requested(args(&["droiddock.exe", FLAG, "C:/mcp.json"])), Some(PathBuf::from("C:/mcp.json")));
    }

    #[test]
    fn requests_reach_the_saved_port_and_notifications_stay_silent() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let settings = settings_file("live", listener.local_addr().unwrap().port());
        let server = thread::spawn(move || {
            let mut seen = Vec::new();
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut raw = Vec::new();
                let mut chunk = [0u8; 1024];
                while !String::from_utf8_lossy(&raw).trim_end().ends_with('}') {
                    let read = stream.read(&mut chunk).unwrap();
                    raw.extend_from_slice(&chunk[..read]);
                }
                let text = String::from_utf8(raw).unwrap();
                let body = if text.contains("\"id\":7") { "{\"jsonrpc\":\"2.0\",\"id\":7,\n\"result\":{}}" } else { "" };
                write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
                seen.push(text);
            }
            seen
        });
        let input = "{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"ping\"}\n\n{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n";
        let mut output = Vec::new();
        relay_lines(input.as_bytes(), &mut output, &settings).unwrap();
        let seen = server.join().unwrap();
        assert!(seen.iter().all(|request| request.contains("Authorization: Bearer segredo")));
        let lines: Vec<_> = std::str::from_utf8(&output).unwrap().lines().collect();
        assert_eq!(lines.len(), 1);
        assert_eq!(serde_json::from_str::<Value>(lines[0]).unwrap()["id"], json!(7));
        std::fs::remove_file(settings).unwrap();
    }

    #[test]
    fn a_stopped_server_answers_the_request_with_the_way_out() {
        let free = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let settings = settings_file("stopped", free.local_addr().unwrap().port());
        drop(free);
        let reply: Value =
            serde_json::from_str(&answer("{\"jsonrpc\":\"2.0\",\"id\":\"a\",\"method\":\"ping\"}", &settings).unwrap()).unwrap();
        assert_eq!(reply["id"], json!("a"));
        assert!(reply["error"]["message"].as_str().unwrap().contains("ligue o servidor"));
        assert_eq!(answer("{\"jsonrpc\":\"2.0\",\"method\":\"notifications/x\"}", &settings), None);
        std::fs::remove_file(settings).unwrap();
    }
}
