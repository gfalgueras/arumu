//! An SSH tunnel: the system's `ssh` forwards a port of this machine to the server, and the
//! connection goes to that port. Keys and the agent can log in, since nothing can be typed.

use std::process::Stdio;
use std::time::Duration;

use tokio::io::AsyncReadExt as _;
use tokio::net::TcpStream;
use tokio::process::{Child, Command};

use crate::timeout::CONNECT_SECONDS;
use crate::{ConnectionConfig, Error, Result};

/// The forward, for as long as this is held: `ssh` ends when it is dropped.
#[derive(Debug)]
pub struct SshTunnel {
    _child: Child,
    /// The port of this machine that leads to the server.
    pub port: u16,
}

impl SshTunnel {
    /// Opens the tunnel from `config.ssh_*` to the host and port the config names.
    pub async fn open(config: &ConnectionConfig) -> Result<SshTunnel> {
        let port = std::net::TcpListener::bind(("127.0.0.1", 0))
            .and_then(|l| l.local_addr())?
            .port();
        let seconds = match config.connect_timeout {
            0 => CONNECT_SECONDS,
            seconds => seconds,
        };
        let target = match config.ssh_user.trim() {
            "" => config.ssh_host.trim().to_owned(),
            user => format!("{user}@{}", config.ssh_host.trim()),
        };
        let mut command = Command::new("ssh");
        command
            .arg("-N")
            .args(["-o", "BatchMode=yes"])
            .args(["-o", "ExitOnForwardFailure=yes"])
            .args(["-o", "StrictHostKeyChecking=accept-new"])
            .args(["-o", "ServerAliveInterval=30"])
            .args(["-o", &format!("ConnectTimeout={seconds}")])
            .args(["-p", &config.ssh_port.max(1).to_string()]);
        if !config.ssh_known_hosts.is_empty() {
            command.args([
                "-o",
                &format!("UserKnownHostsFile={}", config.ssh_known_hosts),
            ]);
        }
        if !config.ssh_key.trim().is_empty() {
            command
                .args(["-i", config.ssh_key.trim()])
                .args(["-o", "IdentitiesOnly=yes"]);
        }
        let mut child = command
            .arg("-L")
            .arg(format!("127.0.0.1:{port}:{}:{}", config.host, config.port))
            .arg(target)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| Error::Connection(format!("ssh: {e}")))?;

        // The port answers once `ssh` has logged in and is forwarding.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(seconds + 2);
        loop {
            if let Some(status) = child.try_wait()? {
                let mut said = String::new();
                if let Some(mut stderr) = child.stderr.take() {
                    let _ = stderr.read_to_string(&mut said).await;
                }
                let said = said.trim();
                return Err(Error::Connection(if said.is_empty() {
                    format!("ssh ended with {status}")
                } else {
                    format!("ssh: {said}")
                }));
            }
            if TcpStream::connect(("127.0.0.1", port)).await.is_ok() {
                break;
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(Error::Timeout(seconds));
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        Ok(SshTunnel {
            _child: child,
            port,
        })
    }
}
