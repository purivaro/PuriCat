import { create } from "zustand";

import i18n from "../i18n";
import { SQLITE_MAIN } from "../lib/connection";
import { cleanGroup } from "../lib/connectionGroups";
import { errorMessage, ipc, toAppError } from "../lib/ipc";
import type { ConnectionColor, ConnectionProfile, ConnectionView, DbObject, Namespace, PasswordChange, Routine, ServerInfo } from "../lib/types";
import { useWorkspace } from "./workspace";

export type SessionState =
  | { status: "idle" }
  | { status: "connecting" }
  | { status: "connected"; info: ServerInfo }
  /** `kind` is the backend's error kind: `host_key` asks the user to check an SSH server's key. */
  | { status: "error"; message: string; kind?: string };

/** One lazily loaded level of the explorer tree. */
export type Loadable<T> =
  | { status: "loading" }
  | { status: "ready"; items: T[] }
  | { status: "error"; message: string };

/** Tree keys. JSON keeps names with slashes or dots unambiguous. */
export const nodeKey = {
  connection: (id: string) => JSON.stringify([id]),
  database: (id: string, database: string) => JSON.stringify([id, database]),
  schema: (id: string, database: string, schema: string) => JSON.stringify([id, database, schema]),
};

/** Profile fields that make the backend close an open session when they change. */
const SESSION_FIELDS = [
  "engine",
  "host",
  "port",
  "username",
  "database",
  "file",
  "tls",
  "tlsCaPath",
  "ssh",
  "readOnly",
  "connectTimeoutSecs",
] as const satisfies readonly (keyof ConnectionProfile)[];

interface ConnectionsState {
  connections: ConnectionView[];
  loaded: boolean;
  sessions: Record<string, SessionState>;
  databases: Record<string, Loadable<Namespace>>;
  schemas: Record<string, Loadable<Namespace>>;
  objects: Record<string, Loadable<DbObject>>;
  /** Procedures, functions and triggers, by the same key as `objects`. */
  routines: Record<string, Loadable<Routine>>;
  expanded: Record<string, boolean>;
  /** Groups the person folded in the explorer, by name; kept between launches. */
  foldedGroups: Record<string, boolean>;

  load: () => Promise<void>;
  save: (profile: ConnectionProfile, password: PasswordChange) => Promise<ConnectionView>;
  duplicate: (id: string, name: string) => Promise<void>;
  remove: (id: string) => Promise<void>;
  toggleFavorite: (id: string) => Promise<void>;
  /** Put a connection in a group, or (`null`) at the top level. */
  setGroup: (id: string, group: string | null) => Promise<void>;
  setColor: (id: string, color: ConnectionColor | null) => Promise<void>;
  /** Every connection of group `from` moves to `to` (`null`: out of any group). */
  renameGroup: (from: string, to: string | null) => Promise<void>;
  foldGroup: (name: string, folded: boolean) => void;

  connect: (id: string) => Promise<boolean>;
  disconnect: (id: string) => Promise<void>;

  toggle: (key: string, open?: boolean) => void;
  /** A database was dropped or renamed: nothing loaded under its name is kept. */
  forgetDatabase: (id: string, database: string) => void;
  loadDatabases: (id: string) => Promise<void>;
  loadSchemas: (id: string, database: string) => Promise<void>;
  loadObjects: (id: string, database: string, schema: string | null) => Promise<void>;
}

const FOLDED_KEY = "puricat.foldedGroups";

function readFolded(): Record<string, boolean> {
  try {
    const parsed: unknown = JSON.parse(localStorage.getItem(FOLDED_KEY) ?? "{}");
    return parsed && typeof parsed === "object" && !Array.isArray(parsed) ? (parsed as Record<string, boolean>) : {};
  } catch {
    return {};
  }
}

function forget<T>(record: Record<string, T>, connectionId: string): Record<string, T> {
  const prefix = JSON.stringify([connectionId]).slice(0, -1); // `["id"`
  return Object.fromEntries(Object.entries(record).filter(([k]) => !k.startsWith(prefix)));
}

export const useConnections = create<ConnectionsState>((set, get) => {
  const replace = (view: ConnectionView) =>
    set((s) => ({
      connections: [...s.connections.filter((c) => c.id !== view.id), view].sort((a, b) =>
        a.name.localeCompare(b.name, undefined, { sensitivity: "base" }),
      ),
    }));

  /** Drop the session and everything cached from it. */
  const reset = (id: string, session: SessionState = { status: "idle" }) =>
    set((s) => ({
      sessions: { ...s.sessions, [id]: session },
      databases: forget(s.databases, id),
      schemas: forget(s.schemas, id),
      objects: forget(s.objects, id),
      routines: forget(s.routines, id),
    }));

  return {
    connections: [],
    loaded: false,
    sessions: {},
    databases: {},
    schemas: {},
    objects: {},
    routines: {},
    expanded: {},
    foldedGroups: readFolded(),

    load: async () => set({ connections: await ipc.listConnections(), loaded: true }),

    save: async (profile, password) => {
      // Changing how to connect closes the session, which would drop staged edits.
      // Cosmetic changes (name, label, favorite, tags) leave the session alone and are fine.
      const before = get().connections.find((c) => c.id === profile.id);
      const reconnects =
        password.action !== "keep" || !before || SESSION_FIELDS.some((k) => JSON.stringify(before[k]) !== JSON.stringify(profile[k]));
      if (profile.id && reconnects && useWorkspace.getState().hasUnsavedFor(profile.id)) {
        throw new Error(i18n.t("table.unsavedBlocks"));
      }
      const { connection, sessionClosed } = await ipc.saveConnection(profile, password);
      replace(connection);
      if (sessionClosed) reset(connection.id);
      return connection;
    },

    duplicate: async (id, name) => replace(await ipc.duplicateConnection(id, name)),

    remove: async (id) => {
      if (useWorkspace.getState().hasUnsavedFor(id)) throw new Error(i18n.t("table.unsavedBlocks"));
      await ipc.deleteConnection(id);
      useWorkspace.getState().closeForConnection(id);
      reset(id);
      set((s) => ({ connections: s.connections.filter((c) => c.id !== id) }));
    },

    toggleFavorite: async (id) => {
      const current = get().connections.find((c) => c.id === id);
      if (!current) return;
      const { hasPassword: _ignored, ...profile } = current;
      await get().save({ ...profile, favorite: !profile.favorite }, { action: "keep" });
    },

    setGroup: async (id, group) => {
      const current = get().connections.find((c) => c.id === id);
      if (!current) return;
      const { hasPassword: _ignored, ...profile } = current;
      await get().save({ ...profile, group: group === null ? null : cleanGroup(group) }, { action: "keep" });
    },

    setColor: async (id, color) => {
      const current = get().connections.find((c) => c.id === id);
      if (!current) return;
      const { hasPassword: _ignored, ...profile } = current;
      await get().save({ ...profile, color }, { action: "keep" });
    },

    renameGroup: async (from, to) => {
      const target = to === null ? null : cleanGroup(to);
      // One at a time: a failure stops the rest, and what moved already stays moved.
      for (const c of get().connections.filter((x) => x.group === from)) {
        const { hasPassword: _ignored, ...profile } = c;
        await get().save({ ...profile, group: target }, { action: "keep" });
      }
      const folded = get().foldedGroups[from];
      if (folded !== undefined) {
        get().foldGroup(from, false);
        if (target) get().foldGroup(target, folded);
      }
    },

    foldGroup: (name, folded) =>
      set((s) => {
        const next = { ...s.foldedGroups };
        if (folded) next[name] = true;
        else delete next[name];
        localStorage.setItem(FOLDED_KEY, JSON.stringify(next));
        return { foldedGroups: next };
      }),

    connect: async (id) => {
      const state = get().sessions[id]?.status;
      if (state === "connecting") return false;
      if (state === "connected") return true;
      set((s) => ({ sessions: { ...s.sessions, [id]: { status: "connecting" } } }));
      try {
        const info = await ipc.openConnection(id);
        set((s) => ({
          sessions: { ...s.sessions, [id]: { status: "connected", info } },
          // The backend stamped the profile; mirror it so "recent connections" is right at once.
          connections: s.connections.map((c) => (c.id === id ? { ...c, lastUsedAt: Date.now() } : c)),
        }));
        return true;
      } catch (e) {
        const { kind, message } = toAppError(e);
        set((s) => ({ sessions: { ...s.sessions, [id]: { status: "error", message, kind } } }));
        return false;
      }
    },

    disconnect: async (id) => {
      if (useWorkspace.getState().hasUnsavedFor(id)) throw new Error(i18n.t("table.unsavedBlocks"));
      await ipc.closeConnection(id);
      reset(id);
      set((s) => ({ expanded: { ...s.expanded, [nodeKey.connection(id)]: false } }));
    },

    toggle: (key, open) => set((s) => ({ expanded: { ...s.expanded, [key]: open ?? !s.expanded[key] } })),

    forgetDatabase: (id, database) => {
      // Keys under a database are its own (`["id","db"]`, with `#group` suffixes) and its
      // schemas' (`["id","db","schema"]`).
      const prefix = nodeKey.database(id, database).slice(0, -1);
      const keep = <T>(nodes: Record<string, T>) =>
        Object.fromEntries(
          Object.entries(nodes).filter(([key]) => !(key.startsWith(prefix) && ["]", ","].includes(key[prefix.length] ?? ""))),
        );
      set((s) => ({ schemas: keep(s.schemas), objects: keep(s.objects), routines: keep(s.routines), expanded: keep(s.expanded) }));
    },

    loadDatabases: async (id) => {
      const key = nodeKey.connection(id);
      set((s) => ({ databases: { ...s.databases, [key]: { status: "loading" } } }));
      try {
        const items = await ipc.listDatabases(id);
        set((s) => ({ databases: { ...s.databases, [key]: { status: "ready", items } } }));
        // A SQLite file holds one database: show its tables at once instead of a lone
        // "main" that has to be opened first.
        if (get().connections.find((c) => c.id === id)?.engine === "sqlite") {
          set((s) => ({ expanded: { ...s.expanded, [nodeKey.database(id, SQLITE_MAIN)]: true } }));
          await get().loadObjects(id, SQLITE_MAIN, null);
        }
      } catch (e) {
        set((s) => ({ databases: { ...s.databases, [key]: { status: "error", message: errorMessage(e) } } }));
      }
    },

    loadSchemas: async (id, database) => {
      const key = nodeKey.database(id, database);
      set((s) => ({ schemas: { ...s.schemas, [key]: { status: "loading" } } }));
      try {
        const items = await ipc.listSchemas(id, database);
        set((s) => ({ schemas: { ...s.schemas, [key]: { status: "ready", items } } }));
      } catch (e) {
        set((s) => ({ schemas: { ...s.schemas, [key]: { status: "error", message: errorMessage(e) } } }));
      }
    },

    loadObjects: async (id, database, schema) => {
      const key = schema === null ? nodeKey.database(id, database) : nodeKey.schema(id, database, schema);
      set((s) => ({ objects: { ...s.objects, [key]: { status: "loading" } } }));
      // Routines load beside the tables, and a failure there leaves the tables alone.
      set((s) => ({ routines: { ...s.routines, [key]: { status: "loading" } } }));
      void ipc
        .listRoutines(id, database, schema)
        .then((items) => set((s) => ({ routines: { ...s.routines, [key]: { status: "ready", items } } })))
        .catch((e: unknown) => set((s) => ({ routines: { ...s.routines, [key]: { status: "error", message: errorMessage(e) } } })));
      try {
        const items = await ipc.listObjects(id, database, schema);
        set((s) => ({ objects: { ...s.objects, [key]: { status: "ready", items } } }));
      } catch (e) {
        set((s) => ({ objects: { ...s.objects, [key]: { status: "error", message: errorMessage(e) } } }));
      }
    },
  };
});

const IDLE: SessionState = { status: "idle" };

/** Stable fallback object: selectors must return the same reference for unchanged state. */
export function sessionOf(sessions: Record<string, SessionState>, id: string): SessionState {
  return sessions[id] ?? IDLE;
}
