//! SSH tunnels: the system's `ssh` forwards a local port to a database that only the SSH
//! server can reach.
//!
//! `ssh` itself is used, not a library, so that the user's own settings apply unchanged:
//! `~/.ssh/config` aliases and jump hosts, keys, the agent, known hosts. It runs with
//! `BatchMode=yes`: it never asks for a password or a passphrase, and never accepts a host
//! key it does not know. A key it does not know is shown to the user with its fingerprint
//! (`scan_host_key`); once the user trusts it (`trust_host_key`) it is kept in PuriCat's own
//! known-hosts file, read along with the user's.
//!
//! Readiness is read from ssh's own log (`Local forwarding listening on …`), never by
//! connecting to the forwarded port: a connection that ends before the database handshake
//! counts as a failed connect on MySQL, which blocks the client's host after enough of them.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use serde::Serialize;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};

use crate::model::SshTunnel;
use crate::{Error, Result};

static KNOWN_HOSTS: OnceLock<PathBuf> = OnceLock::new();

/// PuriCat's own known-hosts file (in its data folder), read along with the user's.
pub fn use_known_hosts(path: PathBuf) {
    let _ = KNOWN_HOSTS.set(path);
}

/// An open tunnel: `127.0.0.1:port` reaches the database. Dropping it ends `ssh`.
pub struct Tunnel {
    child: Child,
    pub port: u16,
    /// What ssh said outside its debug lines, latest last.
    said: Arc<Mutex<Vec<String>>>,
    /// The SSH server, and the database's address as that server sees it.
    via: String,
    to: String,
}

impl Drop for Tunnel {
    fn drop(&mut self) {
        // The child is never waited for while the tunnel is held, so its process id cannot
        // have gone to another process yet.
        if let Some(pid) = self.child.id() {
            running().lock().unwrap().remove(&pid);
        }
        let _ = self.child.start_kill();
    }
}

/// The `ssh` processes of the tunnels that are open, by process id.
fn running() -> &'static Mutex<std::collections::HashSet<u32>> {
    static RUNNING: OnceLock<Mutex<std::collections::HashSet<u32>>> = OnceLock::new();
    RUNNING.get_or_init(Default::default)
}

/// End every tunnel still open: for when the app quits, which does not drop its sessions.
pub fn close_all() {
    let pids: Vec<String> = running()
        .lock()
        .unwrap()
        .drain()
        .map(|p| p.to_string())
        .collect();
    if pids.is_empty() {
        return;
    }
    #[cfg(unix)]
    let _ = std::process::Command::new("kill").args(&pids).status();
    #[cfg(windows)]
    for pid in &pids {
        let _ = std::process::Command::new("taskkill")
            .args(["/F", "/PID", pid])
            .status();
    }
}

impl std::fmt::Debug for Tunnel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Tunnel(127.0.0.1:{})", self.port)
    }
}

/// `~/x` as a path in the home folder.
fn expand(path: &str) -> String {
    match (path.strip_prefix("~/"), std::env::var_os("HOME")) {
        (Some(rest), Some(home)) => Path::new(&home).join(rest).to_string_lossy().into_owned(),
        _ => path.to_string(),
    }
}

/// The options every `ssh` call of a tunnel shares.
fn options(ssh: &SshTunnel) -> Vec<String> {
    // Set here, not left to ~/.ssh/config: a config that accepts new host keys by itself
    // (`StrictHostKeyChecking accept-new`) would skip the user's check of the fingerprint,
    // and none of the user's known-hosts files is ever rewritten.
    let mut args: Vec<String> = [
        "-o",
        "BatchMode=yes",
        "-o",
        "StrictHostKeyChecking=yes",
        "-o",
        "UpdateHostKeys=no",
    ]
    .map(String::from)
    .to_vec();
    if let Some(own) = KNOWN_HOSTS.get() {
        // Quoted: the data folder's path holds a space ("Application Support").
        args.extend([
            "-o".into(),
            format!(
                "UserKnownHostsFile=\"{}\" ~/.ssh/known_hosts ~/.ssh/known_hosts2",
                own.display()
            ),
        ]);
    }
    if let Some(port) = ssh.port {
        args.extend(["-p".into(), port.to_string()]);
    }
    if let Some(user) = &ssh.user {
        args.extend(["-l".into(), user.clone()]);
    }
    if let Some(key) = &ssh.identity_file {
        args.extend([
            "-i".into(),
            expand(key),
            "-o".into(),
            "IdentitiesOnly=yes".into(),
        ]);
    }
    args
}

fn free_port() -> Result<u16> {
    Ok(std::net::TcpListener::bind("127.0.0.1:0")?
        .local_addr()?
        .port())
}

/// What `ssh` said, as an error the user can act on.
fn explain(host: &str, said: &[String]) -> Error {
    let all = said.join("\n");
    let last = said
        .iter()
        .rev()
        .find(|l| !l.trim().is_empty())
        .map(|l| l.trim().to_string())
        .unwrap_or_default();
    if all.contains("Host key verification failed")
        || (all.contains("host key for") && all.contains("is not known"))
    {
        return Error::HostKey(format!(
            "The SSH server {host} is not known yet. Check its key's fingerprint before trusting it."
        ));
    }
    if all.contains("REMOTE HOST IDENTIFICATION HAS CHANGED") {
        return Error::Database(format!(
            "The SSH server {host} shows a different key than the one known for it. This can mean someone is in between: \
             find out why before connecting (the known key is in ~/.ssh/known_hosts)."
        ));
    }
    if all.contains("Permission denied") {
        return Error::Database(format!(
            "SSH refused the login to {host}: it accepts none of the keys offered. PuriCat uses keys only — \
             choose the key file, or add the key to the agent with ssh-add."
        ));
    }
    if all.contains("Could not resolve hostname") {
        return Error::Database(format!("SSH could not find the host {host}: {last}"));
    }
    if all.contains("remote port forwarding failed")
        || all.contains("forwarding failed")
        || all.contains("cannot listen")
    {
        return Error::Database(format!(
            "SSH could not set up the tunnel through {host}: {last}"
        ));
    }
    Error::Database(format!("SSH to {host} failed: {last}"))
}

impl Tunnel {
    /// A connection through the tunnel failed: when the SSH server could not open the way to
    /// the database, that is said, instead of the driver's "connection reset".
    pub(crate) async fn explain_failed_connect(&self, error: Error) -> Error {
        // ssh logs the refusal about when the driver sees the connection end.
        for _ in 0..10 {
            let refusal = self.said.lock().unwrap().iter().find_map(|l| {
                l.split_once("open failed:")
                    .map(|(_, why)| why.trim().to_string())
            });
            if let Some(why) = refusal {
                return Error::Database(format!(
                    "The SSH server {} could not reach the database at {} ({why}). \
                     The host and port are as the SSH server sees them: often 127.0.0.1 and the database's port.",
                    self.via, self.to
                ));
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        error
    }
}

/// The profile as the database is reached: with an SSH tunnel, the tunnel is opened and the
/// profile points at its local end (`127.0.0.1` and the tunnel's port). Keep the tunnel for as
/// long as connections are made with the profile: dropping it closes them.
pub async fn reach(
    profile: &crate::model::ConnectionProfile,
) -> Result<(crate::model::ConnectionProfile, Option<Tunnel>)> {
    match &profile.ssh {
        Some(ssh) if profile.engine != crate::model::Engine::Sqlite => {
            let timeout = Duration::from_secs(profile.connect_timeout_secs.max(1) as u64);
            let tunnel = open(ssh, &profile.host, profile.port, timeout).await?;
            let mut local = profile.clone();
            local.host = "127.0.0.1".into();
            local.port = tunnel.port;
            Ok((local, Some(tunnel)))
        }
        _ => Ok((profile.clone(), None)),
    }
}

/// Open a tunnel through `ssh` to `target_host:target_port` (as the SSH server sees them).
pub async fn open(
    ssh: &SshTunnel,
    target_host: &str,
    target_port: u16,
    timeout: Duration,
) -> Result<Tunnel> {
    let port = free_port()?;
    let mut child = Command::new("ssh")
        .arg("-v")
        .args(options(ssh))
        .args([
            "-N",
            "-T",
            "-o",
            "ExitOnForwardFailure=yes",
            "-o",
            "ServerAliveInterval=30",
            "-o",
            "ServerAliveCountMax=3",
            "-o",
            &format!("ConnectTimeout={}", timeout.as_secs().max(1)),
            "-L",
            &format!("127.0.0.1:{port}:{target_host}:{target_port}"),
            "--",
            &ssh.host,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| Error::Unsupported(format!("Could not start ssh: {e}")))?;

    // ssh's log is read to the end, so that it never blocks on a full pipe; what it says
    // outside its debug lines is kept for an error message.
    let said = Arc::new(Mutex::new(Vec::<String>::new()));
    let (ready_tx, ready_rx) = tokio::sync::oneshot::channel::<()>();
    let stderr = child.stderr.take().expect("piped");
    let kept = said.clone();
    tokio::spawn(async move {
        let mut ready = Some(ready_tx);
        let mut lines = BufReader::new(stderr).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            if line.contains("Local forwarding listening on") {
                if let Some(tx) = ready.take() {
                    let _ = tx.send(());
                }
            } else if !line.starts_with("debug") && !line.starts_with("OpenSSH_") {
                let mut kept = kept.lock().unwrap();
                kept.push(line);
                let over = kept.len().saturating_sub(20);
                kept.drain(..over);
            }
        }
    });

    let wait = tokio::time::timeout(timeout + Duration::from_secs(2), async {
        tokio::select! {
            ready = ready_rx => ready.is_ok(),
            _ = child.wait() => false,
        }
    })
    .await;
    match wait {
        Ok(true) => {
            if let Some(pid) = child.id() {
                running().lock().unwrap().insert(pid);
            }
            Ok(Tunnel {
                child,
                port,
                said,
                via: ssh.host.clone(),
                to: format!("{target_host}:{target_port}"),
            })
        }
        Ok(false) => {
            // The log may still be draining: give it a moment to deliver the last lines.
            tokio::time::sleep(Duration::from_millis(150)).await;
            let said = said.lock().unwrap().clone();
            let _ = child.start_kill();
            Err(explain(&ssh.host, &said))
        }
        Err(_) => {
            let _ = child.start_kill();
            Err(Error::Database(format!(
                "SSH to {} did not connect within {} s",
                ssh.host,
                timeout.as_secs()
            )))
        }
    }
}

/// A host key PuriCat does not know, to be shown before it is trusted.
#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct HostKey {
    /// Pass back to `trust_host_key` to trust exactly these keys.
    pub token: String,
    /// The host and port ssh connects to (an alias resolved).
    pub host: String,
    pub port: u16,
    /// `SHA256:…` fingerprints, with their key type.
    pub fingerprints: Vec<String>,
}

fn pending() -> &'static Mutex<HashMap<String, Vec<String>>> {
    static PENDING: OnceLock<Mutex<HashMap<String, Vec<String>>>> = OnceLock::new();
    PENDING.get_or_init(Default::default)
}

/// Read the SSH server's host keys (`ssh-keyscan`), for the user to check before trusting.
pub async fn scan_host_key(ssh: &SshTunnel) -> Result<HostKey> {
    // An alias of ~/.ssh/config names its real host and port only through ssh itself.
    let resolved = Command::new("ssh")
        .arg("-G")
        .args(options(ssh))
        .args(["--", &ssh.host])
        .output()
        .await
        .map_err(|e| Error::Unsupported(format!("Could not start ssh: {e}")))?;
    let config = String::from_utf8_lossy(&resolved.stdout);
    let field = |name: &str| {
        config
            .lines()
            .find_map(|l| l.strip_prefix(&format!("{name} ")).map(str::to_string))
    };
    let host = field("hostname").unwrap_or_else(|| ssh.host.clone());
    let port: u16 = field("port").and_then(|p| p.parse().ok()).unwrap_or(22);
    if host.starts_with('-') {
        return Err(Error::Invalid("The SSH host cannot start with “-”".into()));
    }
    let scan = Command::new("ssh-keyscan")
        .args(["-T", "8", "-p", &port.to_string(), "--", &host])
        .output()
        .await
        .map_err(|e| Error::Unsupported(format!("Could not start ssh-keyscan: {e}")))?;
    let lines: Vec<String> = String::from_utf8_lossy(&scan.stdout)
        .lines()
        .filter(|l| !l.trim().is_empty() && !l.starts_with('#'))
        .map(str::to_string)
        .collect();
    if lines.is_empty() {
        return Err(Error::Database(format!(
            "Could not read the host key of {host} (port {port})"
        )));
    }
    let mut keygen = Command::new("ssh-keygen")
        .args(["-l", "-f", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| Error::Unsupported(format!("Could not start ssh-keygen: {e}")))?;
    {
        use tokio::io::AsyncWriteExt;
        let mut stdin = keygen.stdin.take().expect("piped");
        stdin.write_all(lines.join("\n").as_bytes()).await?;
        stdin.write_all(b"\n").await?;
    }
    let out = keygen.wait_with_output().await?;
    // "256 SHA256:abc… [host]:port (ED25519)" → "ED25519 SHA256:abc…"
    let fingerprints: Vec<String> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| {
            let parts: Vec<&str> = l.split_whitespace().collect();
            let kind = parts.last()?.trim_matches(['(', ')']);
            Some(format!("{kind} {}", parts.get(1)?))
        })
        .collect();
    let token = uuid::Uuid::new_v4().to_string();
    pending().lock().unwrap().insert(token.clone(), lines);
    Ok(HostKey {
        token,
        host,
        port,
        fingerprints,
    })
}

/// Trust the keys a scan found (by its token) from now on: they are added to PuriCat's own
/// known-hosts file. The user's `~/.ssh/known_hosts` is never written.
pub fn trust_host_key(token: &str) -> Result<()> {
    let lines = pending()
        .lock()
        .unwrap()
        .remove(token)
        .ok_or_else(|| Error::NotFound("The host key to trust (read it again)".into()))?;
    let path = KNOWN_HOSTS
        .get()
        .ok_or_else(|| Error::Unsupported("PuriCat has no known-hosts file".into()))?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    for line in lines {
        writeln!(file, "{line}")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(lines: &[&str]) -> Vec<String> {
        lines.iter().map(|l| l.to_string()).collect()
    }

    #[test]
    fn what_ssh_said_becomes_an_error_to_act_on() {
        assert_eq!(
            explain("bastion", &said(&["Host key verification failed."])).kind(),
            "host_key"
        );
        let denied = explain(
            "bastion",
            &said(&["user@bastion: Permission denied (publickey)."]),
        )
        .to_string();
        assert!(denied.contains("keys only"), "{denied}");
        let changed = explain(
            "bastion",
            &said(&["@@@ WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED! @@@"]),
        )
        .to_string();
        assert!(changed.contains("different key"), "{changed}");
        let unknown = explain(
            "nowhere",
            &said(&["ssh: Could not resolve hostname nowhere: nodename nor servname provided"]),
        )
        .to_string();
        assert!(unknown.contains("could not find the host"), "{unknown}");
        assert!(explain("h", &said(&["", "something else"]))
            .to_string()
            .ends_with("something else"));
    }

    #[test]
    fn options_say_what_the_profile_says_and_never_ask() {
        let ssh = SshTunnel {
            host: "bastion".into(),
            port: Some(2222),
            user: Some("me".into()),
            identity_file: Some("~/.ssh/id_x".into()),
        };
        let args = options(&ssh);
        assert_eq!(
            &args[..6],
            [
                "-o",
                "BatchMode=yes",
                "-o",
                "StrictHostKeyChecking=yes",
                "-o",
                "UpdateHostKeys=no"
            ]
        );
        assert!(args.windows(2).any(|w| w == ["-p", "2222"]));
        assert!(args.windows(2).any(|w| w == ["-l", "me"]));
        let key = args
            .iter()
            .position(|a| a == "-i")
            .map(|i| args[i + 1].clone())
            .unwrap();
        assert!(
            key.ends_with("/.ssh/id_x") && !key.starts_with('~'),
            "{key}"
        );
        assert!(args.contains(&"IdentitiesOnly=yes".to_string()));
        // Only the host: ssh's own settings decide the rest.
        assert_eq!(
            options(&SshTunnel {
                host: "bastion".into(),
                ..Default::default()
            })
            .len(),
            if KNOWN_HOSTS.get().is_some() { 8 } else { 6 }
        );
    }
}
