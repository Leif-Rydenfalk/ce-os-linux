//! [neon] author: neon
//! Native `greetd` UNIX domain socket IPC Greeter for `ce-os-shell`.
//!
//! Implements the real `greetd` length-prefixed JSON wire protocol:
//! - Framing: 4-byte native-endian unsigned integer (`u32::to_ne_bytes`) followed by UTF-8 JSON.
//! - Requests: `create_session`, `post_auth_message_response`, `start_session`, `cancel_session`.
//! - Responses: `success`, `error` (`auth_error` | `error`), `auth_message` (`visible` | `secret` | `info` | `error`).
//!
//! Boots directly into `ce-os-session` with zero GDM/LightDM/XFCE bloat, displaying
//! the device's sovereign Ed25519 node ID and offering a pre-boot mode selector:
//! - Full Desktop (Wayland compositor + chosen skin)
//! - Headless Compute Worker (owner ceiling guard + ce-scale + sovereign controller)

use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};
use std::io::{self, BufRead, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};

/// `greetd` client -> daemon IPC request (exact upstream JSON schema).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum GreetdRequest {
    CreateSession { username: String },
    PostAuthMessageResponse { response: Option<String> },
    StartSession { cmd: Vec<String>, env: Vec<String> },
    CancelSession,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum GreetdErrorType {
    AuthError,
    Error,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AuthMessageType {
    Visible,
    Secret,
    Info,
    Error,
}

/// `greetd` daemon -> client IPC response (exact upstream JSON schema).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum GreetdResponse {
    Success,
    Error {
        error_type: GreetdErrorType,
        description: String,
    },
    AuthMessage {
        auth_message_type: AuthMessageType,
        auth_message: String,
    },
}

/// Write a single length-prefixed `greetd` frame onto any `Write` stream.
pub fn write_frame<W: Write, T: Serialize>(writer: &mut W, msg: &T) -> Result<()> {
    let payload = serde_json::to_vec(msg).context("failed to serialize greetd IPC frame")?;
    let len: u32 = payload
        .len()
        .try_into()
        .map_err(|_| anyhow!("greetd IPC payload exceeds u32::MAX"))?;
    writer.write_all(&len.to_ne_bytes())?;
    writer.write_all(&payload)?;
    writer.flush()?;
    Ok(())
}

/// Read a single length-prefixed `greetd` frame from any `Read` stream.
pub fn read_frame<R: Read, T: for<'de> Deserialize<'de>>(reader: &mut R) -> Result<T> {
    let mut len_buf = [0u8; 4];
    reader
        .read_exact(&mut len_buf)
        .context("failed to read greetd frame length header")?;
    let len = u32::from_ne_bytes(len_buf) as usize;
    if len > 1024 * 1024 {
        return Err(anyhow!("greetd frame too large: {len} bytes"));
    }
    let mut payload = vec![0u8; len];
    reader
        .read_exact(&mut payload)
        .context("failed to read greetd frame payload")?;
    serde_json::from_slice(&payload).context("failed to parse greetd JSON frame")
}

/// Real UNIX domain socket client speaking the `greetd` IPC protocol.
pub struct GreetdClient {
    stream: UnixStream,
    socket_path: PathBuf,
}

impl GreetdClient {
    pub fn connect_env() -> Result<Self> {
        let sock = std::env::var("GREETD_SOCK")
            .context("GREETD_SOCK is not set (are you running under greetd?)")?;
        Self::connect(sock)
    }

    pub fn connect(path: impl AsRef<Path>) -> Result<Self> {
        let path_buf = path.as_ref().to_path_buf();
        let stream = UnixStream::connect(&path_buf)
            .with_context(|| format!("failed to connect to greetd socket {}", path_buf.display()))?;
        Ok(Self {
            stream,
            socket_path: path_buf,
        })
    }

    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    pub fn send(&mut self, req: &GreetdRequest) -> Result<GreetdResponse> {
        write_frame(&mut self.stream, req)?;
        read_frame(&mut self.stream)
    }

    pub fn create_session(&mut self, username: impl Into<String>) -> Result<GreetdResponse> {
        self.send(&GreetdRequest::CreateSession {
            username: username.into(),
        })
    }

    pub fn post_auth_response(&mut self, response: Option<String>) -> Result<GreetdResponse> {
        self.send(&GreetdRequest::PostAuthMessageResponse { response })
    }

    pub fn start_session(&mut self, cmd: Vec<String>, env: Vec<String>) -> Result<GreetdResponse> {
        self.send(&GreetdRequest::StartSession { cmd, env })
    }

    pub fn cancel_session(&mut self) -> Result<GreetdResponse> {
        self.send(&GreetdRequest::CancelSession)
    }

    /// Execute a full `CreateSession -> AuthMessage loop -> StartSession` login handshake.
    pub fn authenticate_and_start<F>(
        &mut self,
        username: &str,
        session_cmd: Vec<String>,
        session_env: Vec<String>,
        mut prompt_cb: F,
    ) -> Result<()>
    where
        F: FnMut(AuthMessageType, &str) -> Result<Option<String>>,
    {
        let mut resp = self.create_session(username)?;
        loop {
            match resp {
                GreetdResponse::Success => {
                    let start = self.start_session(session_cmd, session_env)?;
                    match start {
                        GreetdResponse::Success => return Ok(()),
                        GreetdResponse::Error {
                            error_type,
                            description,
                        } => {
                            let _ = self.cancel_session();
                            return Err(anyhow!(
                                "greetd start_session failed ({error_type:?}): {description}"
                            ));
                        }
                        other => {
                            let _ = self.cancel_session();
                            return Err(anyhow!(
                                "unexpected greetd response to start_session: {other:?}"
                            ));
                        }
                    }
                }
                GreetdResponse::AuthMessage {
                    auth_message_type,
                    auth_message,
                } => {
                    let answer = match auth_message_type {
                        AuthMessageType::Info | AuthMessageType::Error => {
                            let _ = prompt_cb(auth_message_type, &auth_message)?;
                            None
                        }
                        AuthMessageType::Visible | AuthMessageType::Secret => {
                            prompt_cb(auth_message_type, &auth_message)?
                        }
                    };
                    resp = self.post_auth_response(answer)?;
                }
                GreetdResponse::Error {
                    error_type,
                    description,
                } => {
                    let _ = self.cancel_session();
                    return Err(anyhow!(
                        "greetd authentication failed ({error_type:?}): {description}"
                    ));
                }
            }
        }
    }
}

/// Pre-boot mode selected in the `ce-os` greeter.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "mode", rename_all = "kebab-case")]
pub enum BootMode {
    FullDesktop {
        skin: String,
        compositor: String,
    },
    HeadlessComputeWorker {
        max_cpu_pct: u8,
        ac_only: bool,
        max_temp_c: u8,
    },
}

impl BootMode {
    /// Build the exact `ce-os-session` command + environment passed to `greetd::StartSession`.
    pub fn to_session_launch(&self, sovereign_node_id: &str) -> (Vec<String>, Vec<String>) {
        let mut env = vec![
            format!("CE_OS_NODE_ID={sovereign_node_id}"),
            "XDG_SESSION_TYPE=wayland".to_string(),
            "XDG_CURRENT_DESKTOP=ce-os".to_string(),
        ];
        match self {
            BootMode::FullDesktop { skin, compositor } => {
                env.push("CE_OS_MODE=desktop".to_string());
                env.push(format!("CE_OS_SKIN={skin}"));
                env.push(format!("CE_OS_COMPOSITOR={compositor}"));
                (
                    vec!["/usr/local/bin/ce-os-session".to_string()],
                    env,
                )
            }
            BootMode::HeadlessComputeWorker {
                max_cpu_pct,
                ac_only,
                max_temp_c,
            } => {
                env.push("CE_OS_MODE=compute-worker".to_string());
                env.push(format!("CE_OS_CEILING_CPU={max_cpu_pct}"));
                env.push(format!("CE_OS_CEILING_AC_ONLY={ac_only}"));
                env.push(format!("CE_OS_CEILING_TEMP_C={max_temp_c}"));
                (
                    vec![
                        "/usr/local/bin/ce-os-session".to_string(),
                        "--headless-worker".to_string(),
                    ],
                    env,
                )
            }
        }
    }
}

/// Render a clean console/TTY greeter banner showing sovereign identity and boot modes.
pub fn format_greeter_banner(
    sovereign_node_id: &str,
    hostname: &str,
    mesh_summary: &str,
    default_skin: &str,
) -> String {
    format!(
        "====================================================================\n\
         \x20 ce-os Native Wayland Greeter  [author: neon]  (zero XFCE/GDM)\n\
         ====================================================================\n\
         \x20 Host           : {hostname}\n\
         \x20 Sovereign Node : {sovereign_node_id}\n\
         \x20 Mesh Status    : {mesh_summary}\n\
         \x20 Default Skin   : {default_skin}\n\
         --------------------------------------------------------------------\n\
         \x20 Pre-Boot Mode:\n\
         \x20   [1] Full Desktop (Wayland compositor + ce-os-shell)\n\
         \x20   [2] Headless Compute Worker (owner ceiling guard + ce-scale)\n\
         ====================================================================\n"
    )
}

/// Run an interactive TTY greeter session connected to `GREETD_SOCK`.
pub fn run_interactive_greeter(
    sovereign_node_id: &str,
    hostname: &str,
    mesh_summary: &str,
    default_skin: &str,
    socket_override: Option<&Path>,
) -> Result<()> {
    let banner = format_greeter_banner(sovereign_node_id, hostname, mesh_summary, default_skin);
    print!("{banner}");
    io::stdout().flush()?;

    let stdin = io::stdin();
    let mut lines = stdin.lock().lines();

    print!("Select boot mode [1/2] (default 1): ");
    io::stdout().flush()?;
    let mode_line = lines.next().transpose()?.unwrap_or_default();
    let boot_mode = if mode_line.trim() == "2" {
        BootMode::HeadlessComputeWorker {
            max_cpu_pct: 65,
            ac_only: true,
            max_temp_c: 72,
        }
    } else {
        print!("Skin [foreman-observatory|obsidian-glass|nairobi-solar|nordic-mono|defab-tactical|shop-host|school-studio] (default {default_skin}): ");
        io::stdout().flush()?;
        let skin_line = lines.next().transpose()?.unwrap_or_default();
        let skin = if skin_line.trim().is_empty() {
            default_skin.to_string()
        } else {
            skin_line.trim().to_string()
        };
        let compositor = if skin == "nairobi-solar" || skin == "shop-host" {
            "cosmic-comp".to_string()
        } else {
            "niri".to_string()
        };
        BootMode::FullDesktop { skin, compositor }
    };

    print!("Username: ");
    io::stdout().flush()?;
    let username = lines
        .next()
        .transpose()?
        .unwrap_or_default()
        .trim()
        .to_string();
    if username.is_empty() {
        return Err(anyhow!("username cannot be empty"));
    }

    let (cmd, env) = boot_mode.to_session_launch(sovereign_node_id);
    let mut client = match socket_override {
        Some(path) => GreetdClient::connect(path)?,
        None => GreetdClient::connect_env()?,
    };

    client.authenticate_and_start(&username, cmd, env, |kind, msg| match kind {
        AuthMessageType::Info | AuthMessageType::Error => {
            println!("[greetd:{kind:?}] {msg}");
            Ok(None)
        }
        AuthMessageType::Visible | AuthMessageType::Secret => {
            print!("{msg} ");
            io::stdout().flush()?;
            let resp = lines.next().transpose()?.unwrap_or_default();
            Ok(Some(resp))
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;
    use std::thread;

    #[test]
    fn greetd_unix_socket_wire_protocol_full_handshake() {
        let sock_path = std::env::temp_dir().join(format!(
            "ce-os-greetd-test-{}-{}.sock",
            std::process::id(),
            rand::random::<u32>()
        ));
        let _ = std::fs::remove_file(&sock_path);
        let listener = UnixListener::bind(&sock_path).expect("bind mock greetd socket");

        let server = thread::spawn(move || {
            let (mut conn, _) = listener.accept().expect("accept client");
            let req1: GreetdRequest = read_frame(&mut conn).expect("read create_session");
            assert_eq!(
                req1,
                GreetdRequest::CreateSession {
                    username: "leif".to_string()
                }
            );
            write_frame(
                &mut conn,
                &GreetdResponse::AuthMessage {
                    auth_message_type: AuthMessageType::Secret,
                    auth_message: "Password:".to_string(),
                },
            )
            .expect("send auth_message");

            let req2: GreetdRequest = read_frame(&mut conn).expect("read auth response");
            assert_eq!(
                req2,
                GreetdRequest::PostAuthMessageResponse {
                    response: Some("sovereign-pass".to_string())
                }
            );
            write_frame(&mut conn, &GreetdResponse::Success).expect("send success");

            let req3: GreetdRequest = read_frame(&mut conn).expect("read start_session");
            match req3 {
                GreetdRequest::StartSession { cmd, env } => {
                    assert_eq!(cmd, vec!["/usr/local/bin/ce-os-session"]);
                    assert!(env.iter().any(|e| e == "CE_OS_SKIN=obsidian-glass"));
                    assert!(env.iter().any(|e| e == "CE_OS_MODE=desktop"));
                }
                other => panic!("unexpected start_session request: {other:?}"),
            }
            write_frame(&mut conn, &GreetdResponse::Success).expect("send start success");
        });

        let mut client = GreetdClient::connect(&sock_path).expect("connect mock greetd");
        let mode = BootMode::FullDesktop {
            skin: "obsidian-glass".to_string(),
            compositor: "niri".to_string(),
        };
        let (cmd, env) = mode.to_session_launch("nodekey:abcdef1234567890");
        client
            .authenticate_and_start("leif", cmd, env, |kind, msg| {
                assert_eq!(kind, AuthMessageType::Secret);
                assert_eq!(msg, "Password:");
                Ok(Some("sovereign-pass".to_string()))
            })
            .expect("full greetd handshake must succeed");

        server.join().expect("server thread cleanly joined");
        let _ = std::fs::remove_file(&sock_path);
    }

    #[test]
    fn headless_compute_worker_mode_sets_owner_ceiling_env() {
        let mode = BootMode::HeadlessComputeWorker {
            max_cpu_pct: 60,
            ac_only: true,
            max_temp_c: 70,
        };
        let (cmd, env) = mode.to_session_launch("nodekey:11223344");
        assert_eq!(cmd, vec!["/usr/local/bin/ce-os-session", "--headless-worker"]);
        assert!(env.contains(&"CE_OS_MODE=compute-worker".to_string()));
        assert!(env.contains(&"CE_OS_CEILING_CPU=60".to_string()));
        assert!(env.contains(&"CE_OS_CEILING_AC_ONLY=true".to_string()));
        assert!(env.contains(&"CE_OS_CEILING_TEMP_C=70".to_string()));
    }
}
