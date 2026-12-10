import type { ConnectionProfile, Engine } from "./types";

/** The database a SQLite file holds, as SQLite itself names it. */
export const SQLITE_MAIN = "main";

/** The last part of a path, with either kind of separator. */
export function fileName(path: string): string {
  return path.split(/[\\/]/).filter(Boolean).pop() ?? path;
}

/**
 * Where a connection points, short enough for a list: `host:port`, or the file's name.
 * Through SSH the SSH server comes first (`bastion → 127.0.0.1:3306`): the host alone would
 * say nothing.
 */
export function place(c: ConnectionProfile): string {
  if (c.engine === "sqlite") return fileName(c.file ?? "");
  return `${c.ssh ? `${c.ssh.host} → ` : ""}${c.host}:${c.port}`;
}

/** The same in full, for a tooltip: `user@host:port`, or the whole path of the file. */
export function fullPlace(c: ConnectionProfile): string {
  if (c.engine === "sqlite") return c.file ?? "";
  const ssh = c.ssh ? `ssh ${c.ssh.user ? `${c.ssh.user}@` : ""}${c.ssh.host}${c.ssh.port ? `:${c.ssh.port}` : ""} → ` : "";
  return `${ssh}${c.username}@${c.host}:${c.port}`;
}

/** The database a new query tab starts on. `null`: none is selected (MySQL without a default). */
export function homeDatabase(c: ConnectionProfile, hasSchemas: boolean): string | null {
  if (c.engine === "sqlite") return SQLITE_MAIN;
  return c.database ?? (hasSchemas ? "postgres" : null);
}

/**
 * SQL Server connects, browses and reads rows so far (ADR 0032): no query tabs, edits,
 * changes to structure, accounts, sessions, backups, find, compare, copying or AI tools yet.
 */
export function browseOnly(engine: Engine): boolean {
  return engine === "sqlserver";
}
