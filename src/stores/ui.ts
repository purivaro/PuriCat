import { create } from "zustand";

import type { ConnectionView, FlushKind, ObjectKind, Routine, TableRef } from "../lib/types";

/** Something a database's or a connection's menu asked to do to the server. */
export type DatabaseTask =
  | { kind: "edit"; connection: ConnectionView; database: string }
  | { kind: "drop"; connection: ConnectionView; database: string }
  | { kind: "flush"; connection: ConnectionView; what: FlushKind };

/** Something the menu of a table or a view asked for. */
export interface TableTask {
  kind: "definition" | "rename" | "empty" | "drop" | "dump" | "copyTable";
  connection: ConnectionView;
  table: TableRef;
  objectKind: ObjectKind;
}

/** The name of a group to ask for: a new one for a connection, or another for a group. */
/** A routine the explorer listed, and where it lives. */
export interface RoutineTarget {
  connection: ConnectionView;
  database: string;
  schema: string | null;
  routine: Routine;
}

export type GroupTask = { kind: "new"; connectionId: string } | { kind: "rename"; from: string };

/** A view to make in a database (or a schema of it), or one whose query is to be changed. */
export type ViewTask =
  | { kind: "new"; connection: ConnectionView; database: string; schema: string | null }
  | { kind: "edit"; connection: ConnectionView; table: TableRef };

interface UiState {
  /** `null` closed, `"new"` creating, otherwise the connection being edited. */
  connectionDialog: null | "new" | ConnectionView;
  deleteTarget: ConnectionView | null;
  /** The connection a new database is being created on. */
  newDatabaseOn: ConnectionView | null;
  databaseTask: DatabaseTask | null;
  tableTask: TableTask | null;
  viewTask: ViewTask | null;
  /** The connection whose users and privileges are open. */
  usersOf: ConnectionView | null;
  /** The table whose columns and indexes the change form is changing. */
  alterOf: { connection: ConnectionView; table: TableRef } | null;
  /** Copy rows of this table into a table of any connection. */
  copyOf: { connection: ConnectionView; table: TableRef } | null;
  /** The table whose rows are being compared with another table's. */
  dataCompareOf: { connection: ConnectionView; table: TableRef } | null;
  /** The database (on PostgreSQL, the schema) whose tables are being copied elsewhere. */
  databaseCopyOf: { connection: ConnectionView; database: string; schema: string | null } | null;
  /** Where the table form makes a new table. */
  newTableIn: { connection: ConnectionView; database: string; schema: string | null } | null;
  /** The connection whose server sessions are open. */
  sessionsOf: ConnectionView | null;
  /** Find in database: where to look (on PostgreSQL a schema, or `null` for every schema of the database). */
  findIn: { connection: ConnectionView; database: string; schema: string | null } | null;
  /** Structure compare: side A, this database (on PostgreSQL, this schema). */
  compareOf: { connection: ConnectionView; database: string; schema: string | null } | null;
  /** The database whose backup dialog is open. */
  backupOf: { connection: ConnectionView; database: string } | null;
  /** A group's name being asked for: a new group for one connection, or another name for one. */
  groupTask: GroupTask | null;
  /** The procedure, function or trigger whose text is shown. */
  routineOf: RoutineTarget | null;
  paletteOpen: boolean;
  openConnectionDialog: (target?: ConnectionView) => void;
  closeConnectionDialog: () => void;
  askDelete: (target: ConnectionView | null) => void;
  askNewDatabase: (connection: ConnectionView | null) => void;
  askDatabaseTask: (task: DatabaseTask | null) => void;
  askTableTask: (task: TableTask | null) => void;
  askViewTask: (task: ViewTask | null) => void;
  askUsers: (connection: ConnectionView | null) => void;
  askSessions: (connection: ConnectionView | null) => void;
  askGroup: (task: GroupTask | null) => void;
  askRoutine: (target: RoutineTarget | null) => void;
  askFind: (target: { connection: ConnectionView; database: string; schema: string | null } | null) => void;
  askCompare: (side: { connection: ConnectionView; database: string; schema: string | null } | null) => void;
  askAlterTable: (target: { connection: ConnectionView; table: TableRef } | null) => void;
  askCopy: (source: { connection: ConnectionView; table: TableRef } | null) => void;
  askDatabaseCopy: (source: { connection: ConnectionView; database: string; schema: string | null } | null) => void;
  askDataCompare: (source: { connection: ConnectionView; table: TableRef } | null) => void;
  askNewTable: (target: { connection: ConnectionView; database: string; schema: string | null } | null) => void;
  askBackup: (target: { connection: ConnectionView; database: string } | null) => void;
  setPaletteOpen: (open: boolean) => void;
}

export const useUi = create<UiState>((set) => ({
  connectionDialog: null,
  deleteTarget: null,
  newDatabaseOn: null,
  databaseTask: null,
  tableTask: null,
  viewTask: null,
  usersOf: null,
  sessionsOf: null,
  findIn: null,
  compareOf: null,
  newTableIn: null,
  alterOf: null,
  copyOf: null,
  databaseCopyOf: null,
  dataCompareOf: null,
  backupOf: null,
  groupTask: null,
  routineOf: null,
  paletteOpen: false,
  openConnectionDialog: (target) => set({ connectionDialog: target ?? "new" }),
  closeConnectionDialog: () => set({ connectionDialog: null }),
  askDelete: (deleteTarget) => set({ deleteTarget }),
  askNewDatabase: (newDatabaseOn) => set({ newDatabaseOn }),
  askDatabaseTask: (databaseTask) => set({ databaseTask }),
  askTableTask: (tableTask) => set({ tableTask }),
  askViewTask: (viewTask) => set({ viewTask }),
  askUsers: (usersOf) => set({ usersOf }),
  askSessions: (sessionsOf) => set({ sessionsOf }),
  askGroup: (groupTask) => set({ groupTask }),
  askRoutine: (routineOf) => set({ routineOf }),
  askFind: (findIn) => set({ findIn }),
  askCompare: (compareOf) => set({ compareOf }),
  askNewTable: (newTableIn) => set({ newTableIn }),
  askAlterTable: (alterOf) => set({ alterOf }),
  askCopy: (copyOf) => set({ copyOf }),
  askDatabaseCopy: (databaseCopyOf) => set({ databaseCopyOf }),
  askDataCompare: (dataCompareOf) => set({ dataCompareOf }),
  askBackup: (backupOf) => set({ backupOf }),
  setPaletteOpen: (paletteOpen) => set({ paletteOpen }),
}));
