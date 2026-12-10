# 0031 — SSH tunnels through the system's `ssh`, with host keys the user has checked

## Status

Accepted. Supersedes [0009](0009-ssh-tunnels.md), which proposed `russh` and was never built. Verification is recorded in [TESTING.md](../../TESTING.md), "Results — 2026-12-10 (SSH tunnels)".

Verified on this Mac (OpenSSH 10.3 client, the system's `sshd` run as the user on 127.0.0.1) with MySQL 9.3.0 and PostgreSQL 16.13 behind it: live tests on both. The end-to-end stages through the window (MySQL: the form, the key shown and trusted from the side bar, rows browsed) pass, in a full run. Tried by hand: a Windows SSH server (Win32-OpenSSH 9.8) reached by an alias of `~/.ssh/config`, and a scheduled backup through a tunnel with the runner started by launchd. Not tried yet: a database behind a remote SSH server, a key held by the agent, `ProxyJump`, and Windows as the client.

Update 2026-12-10: a database behind a remote SSH server was reached by hand — a SQL Server on another machine, through a Windows SSH server (Win32-OpenSSH 9.8) named by an alias of `~/.ssh/config`, browsing read-only ([ADR 0032](0032-sql-server.md); [TESTING.md](../../TESTING.md), "Results — 2026-12-10 (SQL Server)").

## Context

Many databases can be reached only through another computer. The owner reaches the SSH servers in front of their databases from the terminal, by aliases in `~/.ssh/config`, with keys. A tunnel in PuriCat should work the way `ssh <alias>` already does, and must never accept a server the user has not checked.

## Decision

1. **The system's `ssh` makes the tunnel**, as `ssh -N -L 127.0.0.1:<free port>:<database host>:<database port> -- <ssh host>`. The user's own settings apply unchanged: aliases, users, ports and identity files of `~/.ssh/config`, `ProxyJump`, the agent, keys whose passphrase the agent or the macOS keychain holds. PuriCat implements no SSH protocol, key format or agent client of its own.
2. **It never asks and never accepts by itself.** Every run has `BatchMode=yes` (no password or passphrase prompt), `StrictHostKeyChecking=yes` and `UpdateHostKeys=no`, on the command line, where `~/.ssh/config` cannot override them: a config that says `accept-new` would otherwise trust a new server without the user seeing it. `ControlMaster=no` and `ControlPath=none` are set the same way: with a config that shares one connection between runs (`ControlMaster auto`), the forward would live in the shared master, and ending PuriCat's `ssh` would leave it open. SSH passwords are not supported; a key is. These options reach the connection to the server the profile names. A jump host (`ProxyJump`) is reached by a second `ssh` that ssh starts itself with only `-W` and the log level (seen with `ssh -v`): its host key is checked by `~/.ssh/config` and `~/.ssh/known_hosts` alone, and `BatchMode` and the connect timeout do not reach it. With `StrictHostKeyChecking accept-new` in the config, a jump host not seen before would be accepted, and added to `~/.ssh/known_hosts`, without PuriCat showing it. Not tested; see Consequences.
3. **A server not seen before is shown before it is trusted.** The connect fails with the kind `host_key`. The UI then reads the server's keys (`ssh -G` resolves an alias to its host and port, `ssh-keyscan` reads the ED25519, ECDSA and RSA keys, `ssh-keygen -l` gives the fingerprints) and shows the fingerprints, with the command that shows them on the server, beside "Trust". Trusting appends exactly the keys that were shown (held in the backend under a one-time token) to **PuriCat's own known-hosts file** in its data folder (mode 0600). `ssh` reads that file along with the user's `~/.ssh/known_hosts`, which PuriCat never writes. A key that differs from a known one, a revoked key, and a key that does not match the host's DNS record are refused, with what ssh said (the line of the known-hosts file that holds the old key); they are never offered for trust. A server reached through `ProxyJump` or `ProxyCommand`, or named by `HostKeyAlias`, is not scanned: `ssh-keyscan` would dial it directly from this computer and read some other machine's key, or none. The UI says to run `ssh` to it once in Terminal and accept the key there, where ssh goes through the jump host; PuriCat reads `~/.ssh/known_hosts` too. Each key type read is one connection that does not log in, and OpenSSH 9.8 and later shut out for a while an address that made many of those (`PerSourcePenalties`, on by default: 15 before it starts). So only those three types are read, the window reads a server's keys once at a time and keeps them for a minute ("Retry" reads them again, trusting forgets them), and when a server shuts this computer out, ssh's `kex_exchange_identification: Connection closed` is reported as the server closing the connection before the login, with the advice to wait about half a minute.
4. **Readiness is read from ssh's own log**: `-v` makes it say `Local forwarding listening on`. The forwarded port is not probed: a connection that ends before the database handshake counts as a failed connect on MySQL, and enough of those block the host. `ExitOnForwardFailure=yes`, `ConnectTimeout` (the profile's connect timeout) and `ServerAliveInterval=30` / `ServerAliveCountMax=3` are set.
5. **What ssh said becomes an error to act on**: an unknown key, a changed key, a refused login ("keys only: choose the key file, or add the key to the agent with ssh-add"), a host that does not resolve, a forward that could not be opened. When the SSH server cannot reach the database behind it, the driver would only say that the connection was reset; ssh's `open failed: connect failed: …` is then reported instead, with the address as the SSH server sees it. Windows' OpenSSH server sends no refusal: it accepts the way to the database before trying it and closes it without a word, so the driver reads nothing. A connection through a tunnel that ends before the database says anything is reported as such, with the driver's words.
6. **The tunnel belongs to what uses it.** A session keeps its tunnel and the driver's pool dials its local end; closing the session ends `ssh`. A backup or a restore opens a tunnel of its own for as long as the dump tool runs, and points the tool at it. When the app quits it ends the tunnels still open (the app does not drop its sessions on quit).
7. **The database's host and port are as the SSH server sees them**, often `127.0.0.1` and the database's port; the form says so when the tunnel is on.
8. **`verify-full` TLS is refused with a tunnel**: the certificate names the database's host, and the driver sees `127.0.0.1`. `verify-ca` and `require` still encrypt the database's traffic inside the tunnel.
9. **Fields are never options.** The SSH host and user may not start with `-` or hold spaces or control characters, the user may not hold `@`, the key file must be an absolute path or one under `~/`, and the host comes after `--`. Arguments are a vector; no shell is involved.

## Alternatives considered

| Option | Assessment |
|---|---|
| `russh` in-process (ADR 0009) | Every piece the user's `ssh` already has would be PuriCat's to build and test: reading `~/.ssh/config` (aliases, `ProxyJump`, per-host keys), key formats and passphrases, the agent protocol, `known_hosts` with hashed names. Without the config the owner's aliases would not work; with a partial reading of it they would work differently than in the terminal |
| `ssh2` (libssh2 bindings) | The same gaps as `russh`, plus a C dependency and a blocking API |
| A password for SSH, asked through `SSH_ASKPASS` | Possible later. Keys work for the servers in use, and a prompt or a stored SSH password is a second secret to keep; left out of this slice |
| Probing the forwarded port for readiness | Simple, but on MySQL each probe is an aborted connect that counts toward blocking the host |

## Consequences

- PuriCat depends on an `ssh` client being installed: macOS has one, and Windows 10 (1809) and later install the OpenSSH client by default. A missing client is reported as such.
- The local forward on `127.0.0.1` can be reached by any process on the computer while it is open, as with `ssh -L` in a terminal. The database still asks for its own account.
- If PuriCat is killed (rather than quit), its `ssh` processes are left running until the user logs out or restarts, or the network or the SSH server drops them (`ServerAliveInterval` ends them once the server stops answering).
- A jump host is trusted the way the user's own `ssh` trusts it, not the way PuriCat trusts the server behind it (decision 2). Passing PuriCat's options to the hop would mean rewriting `ProxyJump` as a `ProxyCommand` of PuriCat's own; left until a jump host is in use and can be tested.
- A scheduled backup runs in its own process (the backup runner launchd starts) and opens its tunnel the same way, with the same known-hosts files. Tried once by hand: the runner started by launchd, a MySQL backup through the system's `sshd` on 127.0.0.1 ([TESTING.md](../../TESTING.md)).
- The SSH test fixture is the system's `sshd` run as the user with keys made for the test, on 127.0.0.1 (no root, no Docker): `crates/core/tests/live_ssh.rs` and the end-to-end runner start one each.

## Licensing

No new dependency.
