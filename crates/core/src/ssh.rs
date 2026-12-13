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
    pub port: u16,
    /// How it was opened, to open it again on the same port ([`Tunnel::heal`]).
    ssh: SshTunnel,
    target_host: String,
    target_port: u16,
    timeout: Duration,
    /// The `ssh` process; held by one caller at a time, so that several starting it again
    /// at once start it once.
    live: tokio::sync::Mutex<Live>,
    /// The SSH server, and the database's address as that server sees it.
    via: String,
    to: String,
}

/// The `ssh` of a tunnel, as it is now.
struct Live {
    child: Child,
    /// Its process id while it is in `running()`: taken out the moment it is found to have
    /// ended (and so is waited for), before the id can go to another process.
    pid: Option<u32>,
    /// What this `ssh` said outside its debug lines, latest last.
    said: Arc<Mutex<Vec<String>>>,
    /// When a new `ssh` last failed to start, and why: for a while after, the same answer is
    /// given without dialling again.
    failed: Option<(std::time::Instant, String)>,
}

/// How long after a failed start a tunnel is not tried again: an SSH server that is down
/// is not dialled by every click, and OpenSSH 9.8 and later shut out for a while an
/// address that connects again and again without logging in.
const RETRY_AFTER: Duration = Duration::from_secs(3);

impl Drop for Tunnel {
    fn drop(&mut self) {
        let live = self.live.get_mut();
        // While the id is in `running()` the child has not been waited for, so the id cannot
        // have gone to another process yet.
        if let Some(pid) = live.pid.take() {
            running().lock().unwrap().remove(&pid);
        }
        let _ = live.child.start_kill();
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
    // and none of the user's known-hosts files is ever rewritten. No multiplexing either:
    // with `ControlMaster auto` the forward would belong to another ssh process, which
    // neither reports readiness to this one nor ends with it.
    let mut args: Vec<String> = [
        "-o",
        "BatchMode=yes",
        "-o",
        "StrictHostKeyChecking=yes",
        "-o",
        "UpdateHostKeys=no",
        "-o",
        "ControlMaster=no",
        "-o",
        "ControlPath=none",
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
    // A key that differs from a known one also ends in "Host key verification failed":
    // it is looked for first, and is never reported as a key to trust.
    if all.contains("REMOTE HOST IDENTIFICATION HAS CHANGED")
        || all.contains("has changed and you have requested strict checking")
        || all.contains("POSSIBLE DNS SPOOFING")
    {
        let known = said
            .iter()
            .find_map(|l| l.trim().strip_prefix("Offending ").map(str::to_string))
            .map(|k| format!(" (the known key: {k})"))
            .unwrap_or_default();
        return Error::Database(format!(
            "The SSH server {host} shows a different key than the one known for it{known}. This can mean someone is in between: \
             find out why before connecting. PuriCat does not offer to trust a changed key."
        ));
    }
    if all.contains("REVOKED HOST KEY") {
        return Error::Database(format!(
            "The SSH server {host} shows a key that has been revoked. PuriCat does not connect to it."
        ));
    }
    // Only ssh's own words for a key it has never seen make it a key to show and trust.
    if all.contains("host key is known for") {
        return Error::HostKey(format!(
            "The SSH server {host} is not known yet. Check its key's fingerprint before trusting it."
        ));
    }
    if all.contains("Host key verification failed") {
        return Error::Database(format!("SSH could not verify the key of {host}: {last}"));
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
    // Closed before the two sides even greeted: OpenSSH 9.8 and later penalise for a while an
    // address that made several connections without logging in (PerSourcePenalties), and a
    // scan of the server's keys is such connections.
    if all.contains("kex_exchange_identification") {
        return Error::Database(format!(
            "The SSH server {host} closed the connection before the login ({last}). An OpenSSH server (9.8 or later) \
             does this for a while to an address that made several connections without logging in, such as reading \
             its keys: wait about half a minute, then try again. If it keeps happening, the server may refuse this computer."
        ));
    }
    Error::Database(format!("SSH to {host} failed: {last}"))
}

impl Tunnel {
    /// A connection through the tunnel failed: when the SSH server could not open the way to
    /// the database, that is said, instead of the driver's "connection reset".
    pub(crate) async fn explain_failed_connect(&self, error: Error) -> Error {
        // ssh logs the refusal about when the driver sees the connection end.
        let said = self.live.lock().await.said.clone();
        for _ in 0..10 {
            let refusal = refusal(&said.lock().unwrap());
            if let Some(why) = refusal {
                return Error::Database(format!(
                    "The SSH server {} could not reach the database at {} ({why}). \
                     The host and port are as the SSH server sees them: often 127.0.0.1 and the database's port.",
                    self.via, self.to
                ));
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        closed_early(&self.via, &self.to, error)
    }
}

/// Why the SSH server refused to open the way to the database, as ssh logs it.
fn refusal(said: &[String]) -> Option<String> {
    said.iter().find_map(|l| {
        l.split_once("open failed:")
            .map(|(_, why)| why.trim().to_string())
    })
}

/// The connection ended before the database said anything, and ssh logged no refusal: Windows'
/// OpenSSH server accepts the way to the database before it tries it, then closes it without a
/// word when the database cannot be reached. The driver alone would only say that it read
/// nothing.
fn closed_early(via: &str, to: &str, error: Error) -> Error {
    match &error {
        // PostgreSQL's driver asks for TLS first; when nothing comes back it reports a zero byte.
        Error::Database(m)
            if m.starts_with("error communicating with database")
                || m.contains("unexpected response from SSLRequest: 0x00") =>
        {
            Error::Database(format!(
                "The connection through the SSH server {via} ended before the database at {to} answered ({m}). \
                 Most often the SSH server cannot reach the database: the host and port are as the SSH server \
                 sees them, often 127.0.0.1 and the database's port."
            ))
        }
        _ => error,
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
    let (child, pid, said) = start(ssh, port, target_host, target_port, timeout).await?;
    Ok(Tunnel {
        port,
        ssh: ssh.clone(),
        target_host: target_host.to_string(),
        target_port,
        timeout,
        live: tokio::sync::Mutex::new(Live {
            child,
            pid,
            said,
            failed: None,
        }),
        via: ssh.host.clone(),
        to: format!("{target_host}:{target_port}"),
    })
}

impl Tunnel {
    /// Start `ssh` again, on the same local port, when it has ended: the network dropped, the
    /// Mac slept, the SSH server restarted. The session's connections then reach the database
    /// as before (its pools open new ones there). Returns whether `ssh` was started again.
    ///
    /// Called before each use of the session, never to repeat a statement that failed: what
    /// a statement cut off midway did is not known. Several callers at once start it once;
    /// after a failed start the same error is given for [`RETRY_AFTER`] without dialling.
    /// A port taken meanwhile by another program is an error, not a move to another port.
    pub async fn heal(&self) -> Result<bool> {
        let mut live = self.live.lock().await;
        if let Ok(None) = live.child.try_wait() {
            return Ok(false);
        }
        // Ended, and now waited for: its id may go to another process from here on.
        if let Some(pid) = live.pid.take() {
            running().lock().unwrap().remove(&pid);
        }
        if let Some((at, why)) = &live.failed {
            if at.elapsed() < RETRY_AFTER {
                return Err(Error::Database(why.clone()));
            }
        }
        match start(
            &self.ssh,
            self.port,
            &self.target_host,
            self.target_port,
            self.timeout,
        )
        .await
        {
            Ok((child, pid, said)) => {
                *live = Live {
                    child,
                    pid,
                    said,
                    failed: None,
                };
                Ok(true)
            }
            Err(e) => {
                let why = format!(
                    "The SSH tunnel through {} closed, and could not be opened again: {e}",
                    self.via
                );
                live.failed = Some((std::time::Instant::now(), why.clone()));
                Err(Error::Database(why))
            }
        }
    }
}

/// Start `ssh` forwarding `127.0.0.1:port` to `target_host:target_port`, and wait until it
/// listens. Its process id is put in `running()`.
async fn start(
    ssh: &SshTunnel,
    port: u16,
    target_host: &str,
    target_port: u16,
    timeout: Duration,
) -> Result<(Child, Option<u32>, Arc<Mutex<Vec<String>>>)> {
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
            let pid = child.id();
            if let Some(pid) = pid {
                running().lock().unwrap().insert(pid);
            }
            Ok((child, pid, said))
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
    // ssh-keyscan dials host:port straight from this machine: behind a jump host it would read
    // some other machine's key (or none), and under a key alias ssh looks the key up by a
    // different name. Such a server is trusted the way ssh itself does it, once in Terminal.
    if let Some(how) = indirect(&config) {
        return Err(Error::Unsupported(format!(
            "{} reaches its server through {how} in your SSH config, so PuriCat cannot read its key \
             directly. Run {} once in Terminal and accept the key there, then connect again: \
             PuriCat reads ~/.ssh/known_hosts too.",
            ssh.host,
            terminal_command(ssh)
        )));
    }
    // One connection per key type, none of which logs in: only the three types servers use
    // for their host keys, since OpenSSH 9.8 and later penalise an address for many of them.
    let scan = Command::new("ssh-keyscan")
        .args([
            "-T",
            "8",
            "-t",
            "ed25519,ecdsa,rsa",
            "-p",
            &port.to_string(),
            "--",
            &host,
        ])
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

/// The `ssh -G` setting that puts something between this machine and the server's key, if any.
fn indirect(config: &str) -> Option<&'static str> {
    ["proxyjump", "proxycommand", "hostkeyalias"]
        .into_iter()
        .find(|name| {
            config.lines().any(|l| {
                l.strip_prefix(name)
                    .and_then(|rest| rest.strip_prefix(' '))
                    .is_some_and(|v| v.trim() != "none")
            })
        })
}

/// The command that reaches the same server by hand, for the user to accept its key in Terminal.
fn terminal_command(ssh: &SshTunnel) -> String {
    let mut command = String::from("ssh");
    if let Some(port) = ssh.port {
        command.push_str(&format!(" -p {port}"));
    }
    if let Some(key) = &ssh.identity_file {
        command.push_str(&format!(" -i {key}"));
    }
    match &ssh.user {
        Some(user) => command.push_str(&format!(" {user}@{}", ssh.host)),
        None => command.push_str(&format!(" {}", ssh.host)),
    }
    command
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
        // ssh's own words for a server it has never seen.
        let unknown_key = explain(
            "bastion",
            &said(&[
                "No ED25519 host key is known for [127.0.0.1]:22022 and you have requested strict checking.",
                "Host key verification failed.",
            ]),
        );
        assert_eq!(unknown_key.kind(), "host_key", "{unknown_key}");
        // A changed key ends the same way, and must never be offered for trust (ssh 10.3's
        // whole message, as a server with a new host key gave it).
        let changed = explain(
            "bastion",
            &said(&[
                "@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@",
                "@    WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!     @",
                "@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@",
                "IT IS POSSIBLE THAT SOMEONE IS DOING SOMETHING NASTY!",
                "Someone could be eavesdropping on you right now (man-in-the-middle attack)!",
                "It is also possible that a host key has just been changed.",
                "The fingerprint for the ED25519 key sent by the remote host is",
                "SHA256:uVzSY7u7MI8w2RoKucnz9gfDoGKMTFboBshFi13BYns.",
                "Please contact your system administrator.",
                "Add correct host key in /tmp/known_hosts to get rid of this message.",
                "Offending ED25519 key in /tmp/known_hosts:1",
                "Host key for [127.0.0.1]:22022 has changed and you have requested strict checking.",
                "Host key verification failed.",
            ]),
        );
        assert_eq!(changed.kind(), "database", "{changed}");
        let changed = changed.to_string();
        assert!(
            changed.contains("different key") && changed.contains("/tmp/known_hosts:1"),
            "{changed}"
        );
        for other in [
            "@@@ WARNING: REVOKED HOST KEY DETECTED! @@@",
            "@@@ WARNING: POSSIBLE DNS SPOOFING DETECTED! @@@",
            "",
        ] {
            let refused = explain("bastion", &said(&[other, "Host key verification failed."]));
            assert_ne!(refused.kind(), "host_key", "{other}: {refused}");
        }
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
            &args[..10],
            [
                "-o",
                "BatchMode=yes",
                "-o",
                "StrictHostKeyChecking=yes",
                "-o",
                "UpdateHostKeys=no",
                "-o",
                "ControlMaster=no",
                "-o",
                "ControlPath=none"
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
            if KNOWN_HOSTS.get().is_some() { 12 } else { 10 }
        );
    }

    #[test]
    fn a_server_that_drops_this_address_for_a_while_says_to_wait() {
        // ssh 10.3's words when an sshd 10.3 dropped it after several key scans.
        let e = explain(
            "h",
            &said(&[
                "kex_exchange_identification: Connection closed by remote host",
                "Connection closed by 127.0.0.1 port 58423",
            ]),
        );
        assert_eq!(e.kind(), "database");
        let m = e.to_string();
        assert!(m.contains("closed the connection before the login (Connection closed by 127.0.0.1 port 58423)"), "{m}");
        assert!(m.contains("wait about half a minute"), "{m}");
    }

    #[test]
    fn a_way_to_the_database_that_ends_at_once_is_explained() {
        // OpenSSH on Unix refuses the channel; the refusal is quoted.
        assert_eq!(
            refusal(&said(&[
                "channel 2: open failed: connect failed: Connection refused"
            ])),
            Some("connect failed: Connection refused".into())
        );
        assert_eq!(
            refusal(&said(&["Authenticated to h using \"publickey\"."])),
            None
        );
        // Windows' OpenSSH server closes it without a refusal: what the driver saw (a real
        // message, through a Windows Server 2012 R2 sshd to a port nothing listens on).
        let eof = Error::Database(
            "error communicating with database: expected to read 4 bytes, got 0 bytes at EOF"
                .into(),
        );
        let explained = closed_early("win", "127.0.0.1:1", eof).to_string();
        assert!(
            explained.contains(
                "through the SSH server win ended before the database at 127.0.0.1:1 answered"
            ),
            "{explained}"
        );
        assert!(explained.contains("got 0 bytes at EOF"), "{explained}");
        let postgres = Error::Database(
            "encountered unexpected or invalid data: unexpected response from SSLRequest: 0x00 (sqlx_postgres::connection::tls:95)".into(),
        );
        assert!(closed_early("win", "127.0.0.1:1", postgres)
            .to_string()
            .contains("ended before the database"));
        // An answer of the database itself is left as it is.
        let denied =
            Error::Database("error returned from database: 1045 (28000): Access denied".into());
        assert_eq!(
            closed_early("win", "127.0.0.1:3306", denied).to_string(),
            "error returned from database: 1045 (28000): Access denied"
        );
    }

    #[test]
    fn a_server_behind_a_jump_host_is_not_scanned_from_here() {
        // What `ssh -G` prints: an unset setting is absent, ProxyCommand=none is "none".
        assert_eq!(
            indirect("hostname 10.9.9.9\nport 22\nproxyjump jumpbox\n"),
            Some("proxyjump")
        );
        assert_eq!(
            indirect("hostname h\nproxycommand nc %h %p\n"),
            Some("proxycommand")
        );
        assert_eq!(
            indirect("hostname h\nhostkeyalias inner\n"),
            Some("hostkeyalias")
        );
        assert_eq!(indirect("hostname h\nport 22\nproxycommand none\n"), None);
        assert_eq!(indirect("hostname proxyjump.example\nport 22\n"), None);
        let ssh = SshTunnel {
            host: "inner".into(),
            port: Some(2222),
            user: Some("me".into()),
            identity_file: Some("~/.ssh/id_x".into()),
        };
        assert_eq!(
            terminal_command(&ssh),
            "ssh -p 2222 -i ~/.ssh/id_x me@inner"
        );
        assert_eq!(
            terminal_command(&SshTunnel {
                host: "inner".into(),
                ..Default::default()
            }),
            "ssh inner"
        );
    }
}
