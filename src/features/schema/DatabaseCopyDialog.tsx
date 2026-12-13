import { Files, Lock, TriangleAlert } from "lucide-react";
import { Dialog } from "radix-ui";
import { type FormEvent, useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { toast } from "sonner";

import { Button, Spinner, Switch } from "../../components/ui/primitives";
import { errorMessage, ipc } from "../../lib/ipc";
import type { ConnectionView, DatabaseCopyPlan, Unapplied } from "../../lib/types";
import { sessionOf, useConnections } from "../../stores/connections";
import { useUi } from "../../stores/ui";
import { Failure, Footer, Header, Notice } from "./parts";

const COPY_PAGE = 1000;

type CopyState =
  | { phase: "choose" }
  | { phase: "copying"; names: string[]; table: number; written: number }
  | { phase: "done"; tables: number; written: number; unapplied: Unapplied[] }
  | { phase: "stopped"; table: number; written: number };

/**
 * Every table of a database (on PostgreSQL, of a schema), made again in another database of
 * the same kind with its rows (ADR 0043). The backend works out what will run and refuses a
 * copy that would clash with tables there or leave a foreign key pointing at nothing; all the
 * tables are made first, then their rows, then their foreign keys, indexes and triggers.
 */
export function DatabaseCopyDialog() {
  const source = useUi((s) => s.databaseCopyOf);
  const close = () => useUi.getState().askDatabaseCopy(null);
  const [busy, setBusy] = useState(false);
  return (
    <Dialog.Root open={source !== null} onOpenChange={(open) => !open && !busy && close()}>
      <Dialog.Portal>
        <Dialog.Overlay className="animate-fade fixed inset-0 z-50 bg-black/30 backdrop-blur-[2px] dark:bg-black/55" />
        <Dialog.Content
          aria-describedby={undefined}
          data-database-copy
          onOpenAutoFocus={(e) => {
            e.preventDefault();
            (e.currentTarget as HTMLElement).focus();
          }}
          tabIndex={-1}
          className="animate-pop fixed top-1/2 left-1/2 z-50 flex max-h-[min(92vh,720px)] w-[min(94vw,600px)] -translate-x-1/2 -translate-y-1/2 flex-col rounded-2xl border border-border bg-raised shadow-pop outline-none"
        >
          {source && <Copier key={`${source.connection.id}/${source.database}/${source.schema ?? ""}`} {...source} onBusy={setBusy} onDone={close} />}
        </Dialog.Content>
      </Dialog.Portal>
    </Dialog.Root>
  );
}

function Copier({
  connection,
  database,
  schema,
  onBusy,
  onDone,
}: {
  connection: ConnectionView;
  database: string;
  schema: string | null;
  onBusy: (busy: boolean) => void;
  onDone: () => void;
}) {
  const { t } = useTranslation();
  const connections = useConnections((s) => s.connections).filter((c) => c.engine === connection.engine);
  const sessions = useConnections((s) => s.sessions);
  const [targetId, setTargetId] = useState(connection.id);
  const [databases, setDatabases] = useState<string[] | null>(null);
  const [targetDatabase, setTargetDatabase] = useState("");
  const [data, setData] = useState(true);
  const [plan, setPlan] = useState<{ of: string; plan: DatabaseCopyPlan | null; refusal: string | null } | null>(null);
  const [state, setState] = useState<CopyState>({ phase: "choose" });
  const [error, setError] = useState<string | null>(null);
  const stop = useRef(false);
  const number = new Intl.NumberFormat();
  const into = connections.find((c) => c.id === targetId);
  const targetSession = sessionOf(sessions, targetId);
  const status = targetSession.status;
  const readOnly = !!into?.readOnly;
  const production = into?.environment === "production";
  const copying = state.phase === "copying";
  const locked = state.phase !== "choose";
  const place = schema ? `${database}.${schema}` : database;
  const there = schema ? `${targetDatabase}.${schema}` : targetDatabase;

  useEffect(() => {
    onBusy(copying);
    return () => onBusy(false);
  }, [copying, onBusy]);

  // The target: connected when chosen (after a failure, once more each time it is chosen),
  // then its databases (not this one).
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
        const names = list
          .filter((d) => !d.system)
          .map((d) => d.name)
          .filter((d) => targetId !== connection.id || d !== database);
        setDatabases(names);
        setTargetDatabase((current) => (names.includes(current) ? current : ""));
      })
      .catch((e: unknown) => !stale && setError(errorMessage(e)));
    return () => {
      stale = true;
    };
  }, [targetId, status, connection.id, database]);

  // What would run there, or why it would not.
  const key = targetDatabase ? JSON.stringify([targetId, targetDatabase, data]) : "";
  useEffect(() => {
    if (!key || locked) return;
    let stale = false;
    setPlan(null);
    ipc
      .planDatabaseCopy(connection.id, database, schema, targetId, targetDatabase, data)
      .then((p) => !stale && setPlan({ of: key, plan: p, refusal: null }))
      .catch((e: unknown) => !stale && setPlan({ of: key, plan: null, refusal: errorMessage(e) }));
    return () => {
      stale = true;
    };
  }, [key, locked, connection.id, database, schema, targetId, targetDatabase, data]);
  const current = plan?.of === key ? plan : null;
  const tables = current?.plan?.tables ?? [];
  const statements = current?.plan ? [...tables.flatMap((x) => x.beforeRows), ...tables.flatMap((x) => x.afterRows)] : [];

  // One copy at a time: the form is locked from the click on, while the tables are made.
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
    let table = 0;
    let names = tables.map((x) => x.source.name);
    setState({ phase: "copying", names, table, written });
    try {
      // The backend plans again as it starts: its tables are the ones the pages follow.
      const started = await ipc.databaseCopyStart(connection.id, database, schema, targetId, targetDatabase, data);
      token = started.token;
      names = started.tables;
      setState({ phase: "copying", names, table, written });
      if (data) {
        for (; table < names.length; table++) {
          for (let offset = 0; ; ) {
            if (stop.current) {
              await ipc.tableCopyAbandon(token);
              setState({ phase: "stopped", table, written });
              return;
            }
            const read = await ipc.tableCopyPage(token, offset, COPY_PAGE, table);
            offset += read;
            written += read;
            setState({ phase: "copying", names, table, written });
            if (read < COPY_PAGE) break;
          }
        }
      }
      const unapplied = await ipc.tableCopyFinish(token);
      setState({ phase: "done", tables: names.length, written, unapplied });
      toast.success(t("databaseCopy.done", { place, there, count: names.length }));
    } catch (err) {
      if (token) await ipc.tableCopyAbandon(token).catch(() => {});
      setError(errorMessage(err));
      // Once tables are made, the form does not offer the copy again: they are there.
      setState(token ? { phase: "stopped", table, written } : { phase: "choose" });
    } finally {
      runningNow.current = false;
      onBusy(false);
      void useConnections.getState().loadObjects(targetId, targetDatabase, schema);
    }
  };

  const select = "h-[34px] w-full rounded-lg border border-border-strong bg-surface px-2 text-[13px] disabled:opacity-60";
  return (
    <form onSubmit={(e) => void run(e)} className="flex min-h-0 flex-col">
      <Header icon={<Files className="size-5 shrink-0 text-accent-text" />} title={t("databaseCopy.title", { place })} connection={connection} busy={copying} />
      <div className="flex min-h-0 flex-1 flex-col gap-4 overflow-y-auto px-5 py-4">
        <p className="text-[13px] leading-relaxed text-fg-muted">{t(schema ? "databaseCopy.aboutSchema" : "databaseCopy.about")}</p>
        <div className="grid grid-cols-2 gap-2">
          <label className="flex flex-col gap-1 text-[11px] text-fg-muted">
            {t("copy.connection")}
            <select
              data-database-copy-connection
              value={targetId}
              disabled={locked}
              onChange={(e) => {
                setTargetId(e.target.value);
                setTargetDatabase("");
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
            <select
              data-database-copy-database
              value={targetDatabase}
              disabled={locked || !databases}
              onChange={(e) => setTargetDatabase(e.target.value)}
              className={select}
            >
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
        <div className="flex items-center gap-3">
          <div className="min-w-0 flex-1">
            <div className="text-[13px] font-medium">{t("tableCopy.rows")}</div>
            <div className="text-xs text-fg-subtle">{t("databaseCopy.rowsHint")}</div>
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
            {t("databaseCopy.production")}
          </Notice>
        )}
        {targetDatabase && !current && !locked && (
          <p className="flex items-center gap-2 text-xs text-fg-muted">
            <Spinner className="size-3" /> {t("tableCopy.planning")}
          </p>
        )}
        {current?.refusal && <Failure message={current.refusal} />}
        {current?.plan && state.phase === "choose" && (
          <div className="flex flex-col gap-2">
            <div className="text-[13px] font-medium">{t("databaseCopy.tables", { count: tables.length, there })}</div>
            <ul data-database-copy-tables className="flex flex-col divide-y divide-border rounded-lg border border-border bg-sunken text-[13px]">
              {tables.map((x) => (
                <li key={x.source.name} data-database-copy-table={x.source.name} className="flex items-center gap-2 px-3 py-1.5">
                  <span className="min-w-0 flex-1 truncate font-mono text-[12px]">{x.source.name}</span>
                  {data && !!x.estimatedRows && (
                    <span className="text-xs text-fg-muted tabular-nums">{t("databaseCopy.rowsAbout", { count: x.estimatedRows, formatted: number.format(x.estimatedRows) })}</span>
                  )}
                </li>
              ))}
            </ul>
            {current.plan.leftOut.length > 0 && (
              <p data-database-copy-left-out className="text-xs text-fg-muted">
                {t("databaseCopy.leftOut", { names: current.plan.leftOut.join(", ") })}
              </p>
            )}
            <details data-database-copy-statements className="text-xs text-fg-muted">
              <summary className="cursor-default select-none">{t("databaseCopy.statements", { count: statements.length })}</summary>
              <pre className="mt-1.5 max-h-56 overflow-auto rounded-lg border border-border bg-sunken px-3 py-2 font-mono text-[12px] leading-relaxed whitespace-pre-wrap text-fg">
                {statements.join("\n\n")}
              </pre>
            </details>
          </div>
        )}
        {state.phase === "copying" && (
          <div data-database-copy-progress className="flex flex-col gap-1.5 rounded-lg border border-border bg-sunken px-3 py-2.5">
            <div className="flex items-center gap-2 text-[13px]">
              <Spinner className="size-3.5" />
              <span className="min-w-0 flex-1 truncate">
                {t("databaseCopy.copying", { name: state.names[state.table] ?? "", at: Math.min(state.table + 1, state.names.length), of: state.names.length })}
              </span>
              <span className="text-xs text-fg-muted tabular-nums">{t("dump.rowsWritten", { count: state.written, formatted: number.format(state.written) })}</span>
            </div>
            <div className="h-1 overflow-hidden rounded bg-border">
              <div className="h-full bg-accent transition-[width]" style={{ width: `${Math.min(100, (state.table / Math.max(1, state.names.length)) * 100)}%` }} />
            </div>
          </div>
        )}
        {state.phase === "done" && (
          <Notice tone="muted" icon={<Files className="size-4" />}>
            <span data-database-copy-done>
              {t("databaseCopy.doneBody", { count: state.tables, there, rows: t("dump.rowsWritten", { count: state.written, formatted: number.format(state.written) }) })}
            </span>
          </Notice>
        )}
        {state.phase === "done" && state.unapplied.length > 0 && (
          <Notice tone="warn" icon={<TriangleAlert className="size-4" />}>
            <div data-database-copy-unapplied className="flex flex-col gap-2">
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
            <span data-database-copy-stopped>{t("databaseCopy.stopped", { there, rows: t("dump.rowsWritten", { count: state.written, formatted: number.format(state.written) }) })}</span>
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
            {t("databaseCopy.copy")}
          </Button>
        )}
      </Footer>
    </form>
  );
}
