# 0048 — An SSH tunnel started again when its ssh has ended

## Status

Accepted. Asked for by the owner on 2026-12-12 ("under the hood: reconnecting a dropped connection") and, for SSH tunnels, on 2026-12-13 ("ทำเรื่อง SSH tunnel ต่อเลยครับ"). Builds on [ADR 0031](0031-ssh-tunnels-through-system-ssh.md). Verification is recorded in [TESTING.md](../../TESTING.md), "Results — 2026-12-13 (SSH tunnel started again)".

## Context

A connection through SSH reaches its database through a local port on which the system's `ssh` forwards ([ADR 0031](0031-ssh-tunnels-through-system-ssh.md)). That `ssh` ends when the network drops, when the Mac sleeps long enough (it gives up after three missed keep-alives, about 90 seconds), or when the SSH server restarts. The local port then refused every new connection. The session stayed "connected", every action failed with "connection refused", and the connection had to be closed and opened again by hand. A connection without a tunnel already recovers by itself: the pools try an idle connection before handing it out and open a new one (tried on 2026-12-13 by having the server end the session's connections).

## Decision

1. **Healed before the next use, on the same port.** The app's lookup of an open session, which every command goes through, first asks the tunnel whether its `ssh` has ended. If it has, a new `ssh` is started forwarding the same local port to the same database. The pools, query tabs and cancellers all point at that port, and need no change.

2. **No statement is run again.** A save, an import batch or a query cut off by the drop has an unknown outcome. Only the next command, which the user starts, finds the tunnel healed.

3. **One start at a time, and a pause after a failure.** The tunnel's `ssh` is behind one lock, so several commands at once start it once. After a failed start, the same error is given for 3 seconds without dialling again. A server that is down is not dialled by every click, and OpenSSH 9.8 and later shut out for a while an address that connects again and again without logging in. The error says that the tunnel closed and could not be opened again, followed by `ssh`'s own reason, explained as for a first connect.

4. **A port taken meanwhile is an error**, not a move to another port: `ssh` exits (`ExitOnForwardFailure`) and that is reported.

5. **SQL Server's idle connections are let go** when the tunnel is started again. Its own lease pool uses an idle connection without trying it first, and each would fail once. sqlx's pools for MySQL and PostgreSQL try one before handing it out.

6. **The process ids `close_all` ends on quitting** are kept exact. An ended `ssh` leaves the registry the moment it is waited for, before its id can go to another process, and the new one's id goes in.

## Alternatives considered

| Option | Why not |
|---|---|
| A watcher that starts `ssh` again as soon as it ends | It dials while nobody uses the connection, keeps dialling a server that is down, and runs while the Mac sleeps; healing on use dials only when the user acts |
| Running the failed command again | Its outcome is unknown (a save may have been committed before the reply was lost) |
| A new port for the new `ssh` | Every pool, console and canceller would have to be rebuilt; the same port needs nothing |
| Closing the session and connecting again | Open query tabs and their transactions would end without being asked |

## Consequences

- `Session::heal_tunnel`, and `Tunnel::heal`; the tunnel keeps how it was opened.
- A network that stalls without dropping is not covered. Until `ssh`'s keep-alives give up (about 90 seconds), commands wait as before.
- The command that met the drop still fails, once. The next one works.

## Licensing

No new dependencies.
