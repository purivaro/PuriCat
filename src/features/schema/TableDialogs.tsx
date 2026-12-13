import { Copy, Eraser, FileCode2, FileDown, Files, Lock, PencilLine, TerminalSquare, Trash2, TriangleAlert } from "lucide-react";
import { Dialog } from "radix-ui";
import { type FormEvent, useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { toast } from "sonner";

import { Button, Field, Input, Spinner, Switch } from "../../components/ui/primitives";
import { clipboard } from "../../lib/clipboard";
import { cn } from "../../lib/cn";
import { errorMessage, ipc } from "../../lib/ipc";
import type { TableChange, TableCopyPlan, TableDefinition, Unapplied } from "../../lib/types";
import { sessionOf, useConnections } from "../../stores/connections";
import { type TableTask, useUi } from "../../stores/ui";
import { tableTabId, useWorkspace } from "../../stores/workspace";
import { Failure, Footer, Header, Notice, type Plan, Statement } from "./parts";

/**
 * What the menu of a table or a view does: show its definition, rename it, empty it, drop
 * it. As in the database forms, a form only chooses; the statement is built by the backend,
 * shown here as it will run, and run by the same code.
 */
export function TableDialogs() {
  const task = useUi((s) => s.tableTask);
  const close = () => useUi.getState().askTableTask(null);
  const [busy, setBusy] = useState(false);
  const wide = task?.kind === "definition";
  return (
    <Dialog.Root open={task !== null} onOpenChange={(open) => !open && !busy && close()}>
      <Dialog.Portal>
        <Dialog.Overlay className="animate-fade fixed inset-0 z-50 bg-black/30 backdrop-blur-[2px] dark:bg-black/55" />
        <Dialog.Content
          aria-describedby={undefined}
          data-table-dialog={task?.kind}
          // Start in the first field, not on the close button (which would pop its tooltip).
          onOpenAutoFocus={(e) => {
            e.preventDefault();
            const root = e.currentTarget as HTMLElement;
            (root.querySelector<HTMLElement>("input:not([disabled])") ?? root).focus();
          }}
          tabIndex={-1}
          className={cn(
            "animate-pop fixed top-1/2 left-1/2 z-50 flex -translate-x-1/2 -translate-y-1/2 flex-col rounded-2xl border border-border bg-raised shadow-pop outline-none",
            wide ? "max-h-[min(92vh,760px)] w-[min(94vw,780px)]" : "max-h-[min(92vh,640px)] w-[min(94vw,540px)]",
          )}
        >
          {/* Mounted per opening, so each form reads the server afresh. */}
          {task?.kind === "definition" && <DefinitionView task={task} onDone={close} />}
          {task?.kind === "rename" && <RenameForm task={task} onBusy={setBusy} onDone={close} />}
          {(task?.kind === "empty" || task?.kind === "drop") && <DestroyForm task={task} onBusy={setBusy} onDone={close} />}
          {task?.kind === "dump" && <DumpForm task={task} onBusy={setBusy} onDone={close} />}
          {task?.kind === "copyTable" && <TableCopyForm task={task} onBusy={setBusy} onDone={close} />}
        </Dialog.Content>
      </Dialog.Portal>
    </Dialog.Root>
  );
}

interface FormProps {
  task: TableTask;
  onBusy: (busy: boolean) => void;
  onDone: () => void;
}

/** Does a tab of this table hold edits that were not saved? */
const useUnsaved = (task: TableTask) => useWorkspace((s) => !!s.dirty[tableTabId(task.connection.id, task.table)]);

// ---- Definition --------------------------------------------------------------------

function DefinitionView({ task, onDone }: Pick<FormProps, "task" | "onDone">) {
  const { t } = useTranslation();
  const { connection, table, objectKind } = task;
  const [definition, setDefinition] = useState<TableDefinition | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let stale = false;
    ipc
      .tableDefinition(connection.id, table, objectKind)
      .then((d) => !stale && setDefinition(d))
      .catch((e: unknown) => !stale && setError(errorMessage(e)));
    return () => {
      stale = true;
    };
  }, [connection.id, table, objectKind]);

  const copy = () =>
    definition &&
    void clipboard
      .write(definition.sql)
      .then(() => toast.success(t("common.copied")))
      .catch((e: unknown) => toast.error(errorMessage(e)));
  const openInQuery = () => {
    if (!definition) return;
    useWorkspace.getState().openSql(connection.id, table.database, definition.sql);
    onDone();
  };

  return (
    <div className="flex min-h-0 flex-col">
      <Header
        icon={<FileCode2 className="size-5 shrink-0 text-accent-text" />}
        title={t("schema.definitionTitle", { name: table.name })}
        connection={connection}
        busy={false}
      />
      <div className="flex min-h-0 flex-1 flex-col gap-3 px-5 py-4">
        {error ? (
          <Failure message={error} />
        ) : !definition ? (
          <div className="flex items-center gap-2 py-8 text-[13px] text-fg-muted">
            <Spinner className="size-4" /> {t("common.loading")}
          </div>
        ) : (
          <>
            <pre
              data-selectable
              data-definition
              tabIndex={0}
              className="min-h-24 flex-1 overflow-auto rounded-lg border border-border bg-sunken px-3 py-2.5 font-mono text-xs leading-relaxed whitespace-pre outline-none focus-visible:ring-2 focus-visible:ring-(--ring)"
            >
              {definition.sql}
            </pre>
            <p data-definition-source className="text-xs leading-relaxed text-fg-subtle">
              {t(`schema.definitionFrom.${definition.source}`)}
            </p>
          </>
        )}
      </div>
      <div className="flex shrink-0 items-center justify-end gap-2 border-t border-border px-5 py-3">
        <Dialog.Close asChild>
          <Button variant="ghost">{t("common.close")}</Button>
        </Dialog.Close>
        <Button icon={<Copy className="size-4" />} disabled={!definition} onClick={copy}>
          {t("common.copy")}
        </Button>
        <Button variant="primary" icon={<TerminalSquare className="size-4" />} disabled={!definition} onClick={openInQuery}>
          {t("schema.openInQueryTab")}
        </Button>
      </div>
    </div>
  );
}

// ---- Rename ------------------------------------------------------------------------

function RenameForm({ task, onBusy, onDone }: FormProps) {
  const { t } = useTranslation();
  const { connection, table, objectKind } = task;
  const production = connection.environment === "production";
  const [newName, setNewName] = useState(table.name);
  const [plan, setPlan] = useState<(NonNullable<Plan> & { change: TableChange }) | null>(null);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const blocked = useUnsaved(task);
  const field = useRef<HTMLInputElement>(null);

  // The old name is there to be typed over.
  useEffect(() => field.current?.select(), []);

  // `null`: nothing to rename to yet.
  const change = useMemo<TableChange | null>(() => {
    const name = newName.trim();
    return name && name !== table.name ? { action: "rename", table, kind: objectKind, newName: name } : null;
  }, [newName, table, objectKind]);

  useEffect(() => {
    setError(null);
    if (!change) return setPlan(null);
    let stale = false;
    const timer = window.setTimeout(() => {
      ipc
        .planTableChange(connection.id, change)
        .then((sql) => !stale && setPlan({ change, sql }))
        .catch((e: unknown) => !stale && setPlan({ change, problem: errorMessage(e) }));
    }, 120);
    return () => {
      stale = true;
      window.clearTimeout(timer);
    };
  }, [connection.id, change]);

  // Between a change and the backend's answer the statement shown is the previous one:
  // it is dimmed and cannot be run.
  const current = plan?.change === change;
  const ready = !!plan && current && "sql" in plan && !connection.readOnly && !blocked && !saving;

  const submit = async (e: FormEvent) => {
    e.preventDefault();
    if (!ready || !change || change.action !== "rename") return;
    setSaving(true);
    onBusy(true);
    setError(null);
    try {
      await ipc.applyTableChange(connection.id, change, null);
      toast.success(t("schema.tableRenamed", { from: table.name, to: change.newName }));
      useWorkspace.getState().tableGone(connection.id, table);
      await useConnections.getState().loadObjects(connection.id, table.database, table.schema ?? null);
      onBusy(false);
      onDone();
    } catch (err) {
      setError(errorMessage(err));
      setSaving(false);
      onBusy(false);
    }
  };

  return (
    <form onSubmit={(e) => void submit(e)} className="flex min-h-0 flex-col">
      <Header
        icon={<PencilLine className="size-5 shrink-0 text-accent-text" />}
        title={t("schema.renameTableTitle", { name: table.name })}
        connection={connection}
        busy={saving}
      />
      <div className="flex min-h-0 flex-1 flex-col gap-4 overflow-y-auto px-5 py-4">
        {connection.readOnly && (
          <Notice tone="muted" icon={<Lock className="size-4" />}>
            {t("schema.readOnlyChange")}
          </Notice>
        )}
        <Field label={t("schema.newName")}>
          <Input
            ref={field}
            value={newName}
            disabled={saving}
            autoComplete="off"
            autoCapitalize="off"
            spellCheck={false}
            onChange={(e) => setNewName(e.target.value)}
          />
        </Field>
        <Statement plan={plan} empty={t("schema.renameEmpty")} stale={!current} />
        {blocked && (
          <Notice tone="warn" icon={<TriangleAlert className="size-4" />}>
            {t("schema.unsavedTable")}
          </Notice>
        )}
        {production && !connection.readOnly && (
          <Notice tone="danger" icon={<TriangleAlert className="size-4" />}>
            {t("schema.prodTableWarning")}
          </Notice>
        )}
        <Failure message={error} />
      </div>
      <Footer busy={saving}>
        <Button type="submit" variant={production ? "danger" : "primary"} loading={saving} disabled={!ready}>
          {saving ? t("schema.renaming") : t("schema.renameAction")}
        </Button>
      </Footer>
    </form>
  );
}

// ---- Export as SQL ------------------------------------------------------------------

const DUMP_PAGE = 1000;
const PER_INSERT = [1, 100, 1000] as const;

type DumpState =
  | { phase: "choose" }
  | { phase: "writing"; fileName: string; written: number; estimated: number | null }
  | { phase: "done"; path: string; written: number }
  | { phase: "stopped" };

/**
 * The table as a SQL file: its definition, its rows as INSERT statements, or both. The file
 * is chosen in the native dialog when the export starts; rows are written a page at a time,
 * and Stop leaves the chosen path as it was.
 */
function DumpForm({ task, onBusy, onDone }: FormProps) {
  const { t } = useTranslation();
  const { connection, table, objectKind } = task;
  const view = objectKind !== "table";
  const [structure, setStructure] = useState(true);
  const [data, setData] = useState(!view);
  const [perInsert, setPerInsert] = useState<(typeof PER_INSERT)[number]>(100);
  const [state, setState] = useState<DumpState>({ phase: "choose" });
  const [error, setError] = useState<string | null>(null);
  const stop = useRef(false);
  const number = new Intl.NumberFormat();
  const blocked = useUnsaved(task);

  // One export at a time: a second click before the first has its file (the save panel is
  // open) would ask for another file and write it too.
  const [starting, setStarting] = useState(false);
  const runningNow = useRef(false);
  const run = async (e: FormEvent) => {
    e.preventDefault();
    if (runningNow.current) return;
    runningNow.current = true;
    setStarting(true);
    setError(null);
    stop.current = false;
    onBusy(true);
    let token: string | null = null;
    try {
      const started = await ipc.dumpStart(connection.id, table, objectKind, structure, data);
      if (!started) return onBusy(false);
      token = started.token;
      let written = 0;
      setState({ phase: "writing", fileName: started.fileName, written, estimated: started.estimatedRows });
      if (data) {
        for (;;) {
          if (stop.current) {
            await ipc.dumpAbandon(token);
            setState({ phase: "stopped" });
            onBusy(false);
            return;
          }
          const read = await ipc.dumpPage(token, written, DUMP_PAGE, perInsert);
          written += read;
          setState({ phase: "writing", fileName: started.fileName, written, estimated: started.estimatedRows });
          if (read < DUMP_PAGE) break;
        }
      }
      const path = await ipc.dumpFinish(token);
      setState({ phase: "done", path, written });
      toast.success(t("dump.done", { name: table.name, count: written }), { description: path });
    } catch (err) {
      if (token) await ipc.dumpAbandon(token).catch(() => {});
      setError(errorMessage(err));
      setState({ phase: "choose" });
    } finally {
      runningNow.current = false;
      setStarting(false);
      onBusy(false);
    }
  };

  const writing = state.phase === "writing" || starting;
  return (
    <form data-dump-form onSubmit={(e) => void run(e)} className="flex min-h-0 flex-col">
      <Header
        icon={<FileDown className="size-5 shrink-0 text-accent-text" />}
        title={t("dump.title", { name: table.name })}
        connection={connection}
        busy={writing}
      />
      <div className="flex min-h-0 flex-1 flex-col gap-4 overflow-y-auto px-5 py-4">
        <p className="text-[13px] leading-relaxed text-fg-muted">{t(view ? "dump.aboutView" : "dump.about")}</p>
        <div className="flex flex-col gap-3">
          {(
            [
              ["structure", structure, setStructure, writing],
              ["data", data, setData, writing || view],
            ] as const
          ).map(([what, on, set, off]) => (
            <div key={what} data-dump-option={what} className="flex items-center gap-3">
              <div className="min-w-0 flex-1">
                <div className="text-[13px] font-medium">{t(`dump.${what}`)}</div>
                <div className="text-xs text-fg-subtle">{t(`dump.${what}Hint`)}</div>
              </div>
              <Switch label={t(`dump.${what}`)} checked={on} disabled={off} onChange={set} />
            </div>
          ))}
        </div>
        {data && (
          <Field label={t("dump.perInsert")}>
            <select
              value={perInsert}
              disabled={writing}
              onChange={(e) => setPerInsert(Number(e.target.value) as (typeof PER_INSERT)[number])}
              className="h-[34px] rounded-lg border border-border-strong bg-surface px-2 text-[13px]"
            >
              {PER_INSERT.map((n) => (
                <option key={n} value={n}>
                  {t("dump.rowsEach", { count: n })}
                </option>
              ))}
            </select>
          </Field>
        )}
        {blocked && (
          <Notice tone="warn" icon={<TriangleAlert className="size-4" />}>
            {t("dump.unsaved")}
          </Notice>
        )}
        {state.phase === "writing" && (
          <div data-dump-progress className="flex flex-col gap-1.5 rounded-lg border border-border bg-sunken px-3 py-2.5">
            <div className="flex items-center gap-2 text-[13px]">
              <Spinner className="size-3.5" />
              <span className="min-w-0 flex-1 truncate">{t("dump.writing", { name: state.fileName })}</span>
              <span className="text-xs text-fg-muted tabular-nums">{t("dump.rowsWritten", { count: state.written, formatted: number.format(state.written) })}</span>
            </div>
            {state.estimated !== null && state.estimated > 0 && (
              <div className="h-1 overflow-hidden rounded bg-border">
                <div className="h-full bg-accent transition-[width]" style={{ width: `${Math.min(100, (state.written / state.estimated) * 100)}%` }} />
              </div>
            )}
          </div>
        )}
        {state.phase === "done" && (
          <Notice tone="muted" icon={<FileDown className="size-4" />}>
            {/* The path is long and has no spaces: it wraps anywhere rather than running out of the box. */}
            <span data-dump-done data-selectable className="[overflow-wrap:anywhere]">
              {t("dump.doneBody", { count: state.written, formatted: number.format(state.written), path: state.path })}
            </span>
          </Notice>
        )}
        {state.phase === "stopped" && (
          <Notice tone="muted" icon={<TriangleAlert className="size-4" />}>
            <span data-dump-stopped>{t("dump.stopped")}</span>
          </Notice>
        )}
        <Failure message={error} />
      </div>
      <Footer busy={writing} done={state.phase === "done"}>
        {writing ? (
          <Button type="button" onClick={() => (stop.current = true)}>
            {t("dump.stop")}
          </Button>
        ) : state.phase === "done" ? (
          <Button type="button" variant="primary" onClick={onDone}>
            {t("common.close")}
          </Button>
        ) : (
          <Button type="submit" variant="primary" disabled={!structure && !data}>
            {t("dump.export")}
          </Button>
        )}
      </Footer>
    </form>
  );
}

// ---- Copy to another database ------------------------------------------------------

const COPY_PAGE = 1000;

type CopyState =
  | { phase: "choose" }
  | { phase: "copying"; written: number; estimated: number | null }
  | { phase: "done"; written: number; unapplied: Unapplied[] }
  | { phase: "stopped"; written: number };

/**
 * The table, made again in another database of the same kind and filled with its rows
 * (ADR 0042). What will run there is shown first, worked out by the backend, which refuses a
 * copy that would clash with a table there or leave its foreign keys pointing at nothing.
 */
function TableCopyForm({ task, onBusy, onDone }: FormProps) {
  const { t } = useTranslation();
  const { connection, table } = task;
  const connections = useConnections((s) => s.connections).filter((c) => c.engine === connection.engine);
  const sessions = useConnections((s) => s.sessions);
  const [targetId, setTargetId] = useState(connection.id);
  const [databases, setDatabases] = useState<string[] | null>(null);
  const [database, setDatabase] = useState("");
  const [data, setData] = useState(true);
  const [plan, setPlan] = useState<{ of: string; plan: TableCopyPlan | null; refusal: string | null } | null>(null);
  const [state, setState] = useState<CopyState>({ phase: "choose" });
  const [error, setError] = useState<string | null>(null);
  const stop = useRef(false);
  const number = new Intl.NumberFormat();
  const blocked = useUnsaved(task);
  const into = connections.find((c) => c.id === targetId);
  const targetSession = sessionOf(sessions, targetId);
  const status = targetSession.status;
  const readOnly = !!into?.readOnly;
  const production = into?.environment === "production";
  const copying = state.phase === "copying";
  const locked = state.phase !== "choose";

  // The target: connected when chosen (after a failure, once more each time it is chosen),
  // then its databases (not the table's own).
  const tried = useRef<string | null>(null);
  useEffect(() => {
    if (status === "idle" || (status === "error" && tried.current !== targetId)) {
      tried.current = targetId;
      void useConnections.getState().connect(targetId);
    }
  }, [targetId, status]);
  useEffect(() => {
    if (status !== "connected") return;
    let stale = false;
    setDatabases(null);
    ipc
      .listDatabases(targetId)
      .then((list) => {
        if (stale) return;
        const names = list.filter((d) => !d.system).map((d) => d.name).filter((d) => targetId !== connection.id || d !== table.database);
        setDatabases(names);
        setDatabase((current) => (names.includes(current) ? current : ""));
      })
      .catch((e: unknown) => !stale && setError(errorMessage(e)));
    return () => {
      stale = true;
    };
  }, [targetId, status, connection.id, table.database]);

  // What would run there, or why it would not.
  const key = database ? JSON.stringify([targetId, database, data]) : "";
  useEffect(() => {
    if (!key || locked) return;
    let stale = false;
    setPlan(null);
    ipc
      .planTableCopy(connection.id, table, targetId, database, data)
      .then((p) => !stale && setPlan({ of: key, plan: p, refusal: null }))
      .catch((e: unknown) => !stale && setPlan({ of: key, plan: null, refusal: errorMessage(e) }));
    return () => {
      stale = true;
    };
  }, [key, locked, connection.id, table, targetId, database, data]);
  const current = plan?.of === key ? plan : null;
  const where = current?.plan ? [database, current.plan.target.schema].filter(Boolean).join(".") : database;

  // One copy at a time: the form is locked from the click on, while the table is made.
  const runningNow = useRef(false);
  const run = async (e: FormEvent) => {
    e.preventDefault();
    if (!current?.plan || runningNow.current) return;
    runningNow.current = true;
    setError(null);
    stop.current = false;
    onBusy(true);
    let token: string | null = null;
    let written = 0;
    setState({ phase: "copying", written, estimated: current.plan.estimatedRows });
    try {
      const started = await ipc.tableCopyStart(connection.id, table, targetId, database, data);
      token = started.token;
      setState({ phase: "copying", written, estimated: started.estimatedRows });
      if (data) {
        for (;;) {
          if (stop.current) {
            await ipc.tableCopyAbandon(token);
            setState({ phase: "stopped", written });
            return;
          }
          const read = await ipc.tableCopyPage(token, written, COPY_PAGE);
          written += read;
          setState({ phase: "copying", written, estimated: started.estimatedRows });
          if (read < COPY_PAGE) break;
        }
      }
      const unapplied = await ipc.tableCopyFinish(token);
      setState({ phase: "done", written, unapplied });
      toast.success(t("tableCopy.done", { name: table.name, place: where, count: written }));
    } catch (err) {
      if (token) await ipc.tableCopyAbandon(token).catch(() => {});
      setError(errorMessage(err));
      // Once the table is made, the form does not offer the copy again: it is there.
      setState(token ? { phase: "stopped", written } : { phase: "choose" });
    } finally {
      runningNow.current = false;
      onBusy(false);
      if (token) void useConnections.getState().loadObjects(targetId, database, current.plan.target.schema);
    }
  };

  const select = "h-[34px] w-full rounded-lg border border-border-strong bg-surface px-2 text-[13px] disabled:opacity-60";
  return (
    <form data-table-copy onSubmit={(e) => void run(e)} className="flex min-h-0 flex-col">
      <Header icon={<Files className="size-5 shrink-0 text-accent-text" />} title={t("tableCopy.title", { name: table.name })} connection={connection} busy={copying} />
      <div className="flex min-h-0 flex-1 flex-col gap-4 overflow-y-auto px-5 py-4">
        <p className="text-[13px] leading-relaxed text-fg-muted">{t("tableCopy.about")}</p>
        <div className="grid grid-cols-2 gap-2">
          <label className="flex flex-col gap-1 text-[11px] text-fg-muted">
            {t("copy.connection")}
            <select
              data-table-copy-connection
              value={targetId}
              disabled={locked}
              onChange={(e) => {
                setTargetId(e.target.value);
                setDatabase("");
                setDatabases(null);
              }}
              className={select}
            >
              {connections.map((c) => (
                <option key={c.id} value={c.id}>
                  {c.name}
                </option>
              ))}
            </select>
          </label>
          <label className="flex flex-col gap-1 text-[11px] text-fg-muted">
            {t("copy.database")}
            <select data-table-copy-database value={database} disabled={locked || !databases} onChange={(e) => setDatabase(e.target.value)} className={select}>
              <option value="">{databases ? (databases.length ? t("copy.pick") : t("tableCopy.noDatabase")) : t("common.loading")}</option>
              {databases?.map((d) => (
                <option key={d} value={d}>
                  {d}
                </option>
              ))}
            </select>
          </label>
        </div>
        {status === "connecting" && (
          <p className="flex items-center gap-2 text-xs text-fg-muted">
            <Spinner className="size-3" /> {t("copy.connecting")}
          </p>
        )}
        {targetSession.status === "error" && <Failure message={targetSession.message || t("copy.cannotConnect")} />}
        <div data-table-copy-option="data" className="flex items-center gap-3">
          <div className="min-w-0 flex-1">
            <div className="text-[13px] font-medium">{t("tableCopy.rows")}</div>
            <div className="text-xs text-fg-subtle">{t("tableCopy.rowsHint")}</div>
          </div>
          <Switch label={t("tableCopy.rows")} checked={data} disabled={locked} onChange={setData} />
        </div>
        {readOnly && (
          <Notice tone="muted" icon={<Lock className="size-4" />}>
            {t("copy.readOnly")}
          </Notice>
        )}
        {production && !readOnly && state.phase === "choose" && (
          <Notice tone="danger" icon={<TriangleAlert className="size-4" />}>
            {t("tableCopy.production")}
          </Notice>
        )}
        {blocked && (
          <Notice tone="warn" icon={<TriangleAlert className="size-4" />}>
            {t("tableCopy.unsaved")}
          </Notice>
        )}
        {database && !current && !locked && (
          <p className="flex items-center gap-2 text-xs text-fg-muted">
            <Spinner className="size-3" /> {t("tableCopy.planning")}
          </p>
        )}
        {current?.refusal && <Failure message={current.refusal} />}
        {current?.plan && state.phase === "choose" && (
          <div className="flex flex-col gap-1.5">
            <div className="text-[13px] font-medium">{t("tableCopy.willRun", { place: where })}</div>
            <pre
              data-table-copy-plan
              className="max-h-56 overflow-auto rounded-lg border border-border bg-sunken px-3 py-2 font-mono text-[12px] leading-relaxed whitespace-pre-wrap text-fg"
            >
              {[
                ...current.plan.beforeRows,
                data
                  ? `-- ${
                      current.plan.estimatedRows
                        ? t("tableCopy.rowsHere", { count: current.plan.estimatedRows, formatted: number.format(current.plan.estimatedRows) })
                        : t("tableCopy.rowsHereAll")
                    }`
                  : null,
                ...current.plan.afterRows,
              ]
                .filter((x) => x !== null)
                .join("\n\n")}
            </pre>
          </div>
        )}
        {state.phase === "copying" && (
          <div data-table-copy-progress className="flex flex-col gap-1.5 rounded-lg border border-border bg-sunken px-3 py-2.5">
            <div className="flex items-center gap-2 text-[13px]">
              <Spinner className="size-3.5" />
              <span className="min-w-0 flex-1 truncate">{t("tableCopy.copying", { place: where })}</span>
              <span className="text-xs text-fg-muted tabular-nums">{t("dump.rowsWritten", { count: state.written, formatted: number.format(state.written) })}</span>
            </div>
            {state.estimated !== null && state.estimated > 0 && (
              <div className="h-1 overflow-hidden rounded bg-border">
                <div className="h-full bg-accent transition-[width]" style={{ width: `${Math.min(100, (state.written / state.estimated) * 100)}%` }} />
              </div>
            )}
          </div>
        )}
        {state.phase === "done" && (
          <Notice tone="muted" icon={<Files className="size-4" />}>
            <span data-table-copy-done>{t("tableCopy.doneBody", { name: table.name, place: where, count: state.written, formatted: number.format(state.written) })}</span>
          </Notice>
        )}
        {state.phase === "done" && state.unapplied.length > 0 && (
          <Notice tone="warn" icon={<TriangleAlert className="size-4" />}>
            <div data-table-copy-unapplied className="flex flex-col gap-2">
              <span>{t("tableCopy.unapplied", { count: state.unapplied.length })}</span>
              {state.unapplied.map((u) => (
                <div key={u.statement} className="flex flex-col gap-0.5">
                  <code className="font-mono text-[11px] break-all">{u.statement}</code>
                  <span className="text-xs text-danger">{u.error}</span>
                </div>
              ))}
            </div>
          </Notice>
        )}
        {state.phase === "stopped" && (
          <Notice tone="muted" icon={<TriangleAlert className="size-4" />}>
            <span data-table-copy-stopped>{t("tableCopy.stopped", { name: table.name, place: where, count: state.written, formatted: number.format(state.written) })}</span>
          </Notice>
        )}
        <Failure message={error} />
      </div>
      <Footer busy={copying} done={!copying && state.phase !== "choose"}>
        {copying ? (
          <Button type="button" onClick={() => (stop.current = true)}>
            {t("dump.stop")}
          </Button>
        ) : state.phase !== "choose" ? (
          <Button type="button" variant="primary" onClick={onDone}>
            {t("common.close")}
          </Button>
        ) : (
          <Button type="submit" variant={production ? "danger" : "primary"} disabled={!current?.plan || readOnly}>
            {t("tableCopy.copy")}
          </Button>
        )}
      </Footer>
    </form>
  );
}

// ---- Empty, drop -------------------------------------------------------------------

/** Both destroy data: the same form, which runs only after the name was typed. */
function DestroyForm({ task, onBusy, onDone }: FormProps) {
  const { t } = useTranslation();
  const { connection, table, objectKind } = task;
  const emptying = task.kind === "empty";
  const production = connection.environment === "production";
  const [plan, setPlan] = useState<Plan>(null);
  const [rows, setRows] = useState<number | null>(null);
  const [typed, setTyped] = useState("");
  const [running, setRunning] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const blocked = useUnsaved(task);
  const open = useWorkspace((s) => s.tabs.some((x) => x.id === tableTabId(connection.id, table)));

  const change = useMemo<TableChange>(
    () => (emptying ? { action: "empty", table } : { action: "drop", table, kind: objectKind }),
    [emptying, table, objectKind],
  );

  useEffect(() => {
    let stale = false;
    ipc
      .planTableChange(connection.id, change)
      .then((sql) => !stale && setPlan({ sql }))
      .catch((e: unknown) => !stale && setPlan({ problem: errorMessage(e) }));
    // How much is about to be lost. The form works without it.
    if (objectKind === "table") {
      ipc
        .describeTable(connection.id, table)
        .then((meta) => !stale && setRows(meta.estimatedRows))
        .catch(() => undefined);
    }
    return () => {
      stale = true;
    };
  }, [connection.id, change, table, objectKind]);

  const ready = !!plan && "sql" in plan && typed === table.name && !connection.readOnly && !blocked && !running;

  const submit = async (e: FormEvent) => {
    e.preventDefault();
    if (!ready) return;
    setRunning(true);
    onBusy(true);
    setError(null);
    try {
      await ipc.applyTableChange(connection.id, change, typed);
      if (emptying) {
        toast.success(t("schema.tableEmptied", { name: table.name }));
        useWorkspace.getState().reloadTable(connection.id, table);
      } else {
        toast.success(t("schema.tableDropped", { name: table.name }));
        useWorkspace.getState().tableGone(connection.id, table);
        await useConnections.getState().loadObjects(connection.id, table.database, table.schema ?? null);
      }
      onBusy(false);
      onDone();
    } catch (err) {
      setError(errorMessage(err));
      setRunning(false);
      onBusy(false);
    }
  };

  const isTable = objectKind === "table";
  return (
    <form onSubmit={(e) => void submit(e)} className="flex min-h-0 flex-col">
      <Header
        icon={emptying ? <Eraser className="size-5 shrink-0 text-danger" /> : <Trash2 className="size-5 shrink-0 text-danger" />}
        title={t(emptying ? "schema.emptyTableTitle" : "schema.dropTableTitle", { name: table.name })}
        connection={connection}
        busy={running}
      />
      <div className="flex min-h-0 flex-1 flex-col gap-4 overflow-y-auto px-5 py-4">
        {connection.readOnly && (
          <Notice tone="muted" icon={<Lock className="size-4" />}>
            {t("schema.readOnlyChange")}
          </Notice>
        )}
        <div className="flex flex-col gap-1 text-[13px] leading-relaxed">
          <p>{emptying ? t(`schema.emptyAbout.${connection.engine}`) : t(`schema.dropAbout.${objectKind}`)}</p>
          <p data-table-contents className="text-fg-muted">
            {rows == null ? null : rows === 0 ? t("schema.holdsNoRows") : t("schema.holdsRows", { count: rows })}
            {!emptying && open && ` ${t("schema.closesTab")}`}
          </p>
        </div>

        <Statement plan={plan} empty="…" />

        <Field label={t("schema.dropType", { name: table.name })}>
          <Input
            value={typed}
            disabled={running || connection.readOnly || !plan || "problem" in plan}
            autoComplete="off"
            autoCapitalize="off"
            spellCheck={false}
            placeholder={table.name}
            onChange={(e) => setTyped(e.target.value)}
          />
        </Field>

        {blocked && (
          <Notice tone="warn" icon={<TriangleAlert className="size-4" />}>
            {t("schema.unsavedTable")}
          </Notice>
        )}
        {production && !connection.readOnly && (
          <Notice tone="danger" icon={<TriangleAlert className="size-4" />}>
            {t("schema.prodTableWarning")}
          </Notice>
        )}
        <Failure message={error} />
      </div>
      <Footer busy={running}>
        <Button type="submit" variant="danger" loading={running} disabled={!ready}>
          {emptying
            ? running
              ? t("schema.emptying")
              : t("schema.emptyAction")
            : running
              ? t("schema.dropping")
              : t(isTable ? "schema.dropTableAction" : "schema.dropViewAction")}
        </Button>
      </Footer>
    </form>
  );
}
