//! [neon] author: neon
//! Real Niri IPC (`NIRI_SOCKET` newline-delimited JSON) and shell daemon control transport.
//!
//! Speaks Niri's exact UNIX socket protocol:
//! - Requests are single-line JSON terminated by `\n`:
//!   `"Workspaces"`, `"Windows"`, `"FocusedWindow"`,
//!   `{"Action":{"FocusWorkspace":{"reference":{"Index":1}}}}`,
//!   `{"Action":{"Spawn":{"command":["..."]}}}`,
//!   `{"Action":{"CloseWindow":{"id":42}}}`,
//!   `"EventStream"`
//! - Replies are single-line JSON `{"Ok": ...}` or `{"Err": "..."}`.

use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NiriWorkspace {
    pub id: u64,
    pub idx: u8,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub output: Option<String>,
    #[serde(default)]
    pub is_active: bool,
    #[serde(default)]
    pub is_focused: bool,
    #[serde(default)]
    pub active_window_id: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NiriWindow {
    pub id: u64,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub app_id: Option<String>,
    #[serde(default)]
    pub workspace_id: Option<u64>,
    #[serde(default)]
    pub is_focused: bool,
}

/// Real `NIRI_SOCKET` client speaking Niri's newline-delimited JSON protocol.
#[derive(Debug, Clone)]
pub struct NiriIpcClient {
    socket_path: PathBuf,
    timeout: Duration,
}

impl NiriIpcClient {
    pub fn from_env() -> Result<Self> {
        let sock = std::env::var("NIRI_SOCKET")
            .context("NIRI_SOCKET environment variable is not set")?;
        Ok(Self::new(sock))
    }

    pub fn new(socket_path: impl Into<PathBuf>) -> Self {
        Self {
            socket_path: socket_path.into(),
            timeout: Duration::from_secs(3),
        }
    }

    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    pub fn send_raw(&self, request: &Value) -> Result<Value> {
        let mut stream = UnixStream::connect(&self.socket_path).with_context(|| {
            format!(
                "failed to connect to NIRI_SOCKET at {}",
                self.socket_path.display()
            )
        })?;
        let _ = stream.set_read_timeout(Some(self.timeout));
        let _ = stream.set_write_timeout(Some(self.timeout));

        let mut line = serde_json::to_string(request)?;
        line.push('\n');
        stream.write_all(line.as_bytes())?;
        stream.flush()?;

        let mut reader = BufReader::new(stream);
        let mut resp_line = String::new();
        reader.read_line(&mut resp_line)?;
        if resp_line.trim().is_empty() {
            return Err(anyhow!("empty response from NIRI_SOCKET"));
        }
        let parsed: Value = serde_json::from_str(&resp_line)
            .with_context(|| format!("invalid JSON from NIRI_SOCKET: {resp_line}"))?;

        if let Some(err) = parsed.get("Err") {
            return Err(anyhow!("niri IPC error: {err}"));
        }
        parsed
            .get("Ok")
            .cloned()
            .ok_or_else(|| anyhow!("unexpected niri IPC envelope: {parsed}"))
    }

    pub fn workspaces(&self) -> Result<Vec<NiriWorkspace>> {
        let ok = self.send_raw(&json!("Workspaces"))?;
        let arr = ok
            .get("Workspaces")
            .cloned()
            .ok_or_else(|| anyhow!("missing Workspaces field in niri reply: {ok}"))?;
        Ok(serde_json::from_value(arr)?)
    }

    pub fn windows(&self) -> Result<Vec<NiriWindow>> {
        let ok = self.send_raw(&json!("Windows"))?;
        let arr = ok
            .get("Windows")
            .cloned()
            .ok_or_else(|| anyhow!("missing Windows field in niri reply: {ok}"))?;
        Ok(serde_json::from_value(arr)?)
    }

    pub fn focused_window(&self) -> Result<Option<NiriWindow>> {
        let ok = self.send_raw(&json!("FocusedWindow"))?;
        let val = ok
            .get("FocusedWindow")
            .cloned()
            .ok_or_else(|| anyhow!("missing FocusedWindow field in niri reply: {ok}"))?;
        if val.is_null() {
            Ok(None)
        } else {
            Ok(Some(serde_json::from_value(val)?))
        }
    }

    pub fn focus_workspace(&self, index: u8) -> Result<()> {
        let req = json!({
            "Action": {
                "FocusWorkspace": {
                    "reference": { "Index": index }
                }
            }
        });
        let _ = self.send_raw(&req)?;
        Ok(())
    }

    pub fn spawn(&self, command: &[String]) -> Result<()> {
        let req = json!({
            "Action": {
                "Spawn": {
                    "command": command
                }
            }
        });
        let _ = self.send_raw(&req)?;
        Ok(())
    }

    pub fn close_window(&self, id: u64) -> Result<()> {
        let req = json!({
            "Action": {
                "CloseWindow": {
                    "id": id
                }
            }
        });
        let _ = self.send_raw(&req)?;
        Ok(())
    }

    /// Open a streaming connection subscribed to Niri's `EventStream`.
    pub fn open_event_stream(&self) -> Result<NiriEventStream> {
        let mut stream = UnixStream::connect(&self.socket_path).with_context(|| {
            format!(
                "failed to connect to NIRI_SOCKET for EventStream at {}",
                self.socket_path.display()
            )
        })?;
        stream.write_all(b"\"EventStream\"\n")?;
        stream.flush()?;

        let mut reader = BufReader::new(stream);
        let mut ack = String::new();
        reader.read_line(&mut ack)?;
        let parsed: Value = serde_json::from_str(&ack)?;
        if let Some(err) = parsed.get("Err") {
            return Err(anyhow!("niri EventStream rejected: {err}"));
        }
        Ok(NiriEventStream { reader })
    }
}

pub struct NiriEventStream {
    reader: BufReader<UnixStream>,
}

impl NiriEventStream {
    pub fn next_event(&mut self) -> Result<Option<Value>> {
        let mut line = String::new();
        let n = self.reader.read_line(&mut line)?;
        if n == 0 {
            return Ok(None);
        }
        let val: Value = serde_json::from_str(&line)?;
        Ok(Some(val))
    }
}

/// Control socket path for the running `ce-os-shell daemon`.
pub fn shell_control_socket_path() -> PathBuf {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    runtime.join("ce-os-shell.sock")
}

/// Notify a live `ce-os-shell daemon` (if running) to hot-reload the active skin without restarting.
pub fn notify_live_skin_reload(skin_id: &str) -> bool {
    let sock = shell_control_socket_path();
    if let Ok(mut stream) = UnixStream::connect(&sock) {
        let _ = stream.set_write_timeout(Some(Duration::from_millis(500)));
        let msg = json!({ "cmd": "reload_skin", "skin_id": skin_id }).to_string();
        if stream.write_all(format!("{msg}\n").as_bytes()).is_ok() {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;
    use std::thread;

    #[test]
    fn niri_ipc_workspaces_windows_and_actions_roundtrip() {
        let sock = std::env::temp_dir().join(format!(
            "ce-os-niri-test-{}-{}.sock",
            std::process::id(),
            rand::random::<u32>()
        ));
        let _ = std::fs::remove_file(&sock);
        let listener = UnixListener::bind(&sock).expect("bind mock niri socket");

        let server = thread::spawn(move || {
            for expected in 0..4 {
                let (stream, _) = listener.accept().expect("accept niri client");
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut writer = stream;
                let mut line = String::new();
                reader.read_line(&mut line).expect("read niri request");
                let req: Value = serde_json::from_str(&line).expect("parse request JSON");

                let reply = match expected {
                    0 => {
                        assert_eq!(req, json!("Workspaces"));
                        json!({"Ok": {"Workspaces": [
                            {"id": 1, "idx": 1, "name": "Mesh", "output": "eDP-1", "is_active": true, "is_focused": true, "active_window_id": 10}
                        ]}})
                    }
                    1 => {
                        assert_eq!(req, json!("Windows"));
                        json!({"Ok": {"Windows": [
                            {"id": 10, "title": "ce://mesh", "app_id": "ce-mesh", "workspace_id": 1, "is_focused": true}
                        ]}})
                    }
                    2 => {
                        assert_eq!(req["Action"]["FocusWorkspace"]["reference"]["Index"], json!(2));
                        json!({"Ok": "Handled"})
                    }
                    _ => {
                        assert_eq!(req["Action"]["CloseWindow"]["id"], json!(10));
                        json!({"Ok": "Handled"})
                    }
                };
                writer
                    .write_all(format!("{reply}\n").as_bytes())
                    .expect("write niri reply");
            }
        });

        let client = NiriIpcClient::new(&sock);
        let ws = client.workspaces().expect("fetch workspaces");
        assert_eq!(ws.len(), 1);
        assert_eq!(ws[0].name.as_deref(), Some("Mesh"));

        let wins = client.windows().expect("fetch windows");
        assert_eq!(wins.len(), 1);
        assert_eq!(wins[0].id, 10);

        client.focus_workspace(2).expect("focus workspace 2");
        client.close_window(10).expect("close window 10");

        server.join().expect("mock niri server cleanly exited");
        let _ = std::fs::remove_file(&sock);
    }
}
