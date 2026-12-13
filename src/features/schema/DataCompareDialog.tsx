import { ArrowLeftRight, Check, TerminalSquare, TriangleAlert } from "lucide-react";
import { Dialog } from "radix-ui";
import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";

import { Button, Spinner } from "../../components/ui/primitives";
import { errorMessage, ipc, toAppError } from "../../lib/ipc";
import type { ConnectionView, DataComparison, TableRef } from "../../lib/types";
import { sessionOf, useConnections } from "../../stores/connections";
import { useUi } from "../../stores/ui";
import { useWorkspace } from "../../stores/workspace";
import { Failure, Header, Notice } from "./parts";

/** Differences above which the backend writes no script (`MAX_DIFFERENCES`). */
const MAX_DIFFERENCES = 10_000;

/**
 * Two tables' rows compared by their primary key (ADR 0044): what is the same, only on one
 * side, or different, and a script that would make the other table like this one. The script
 * opens in a query tab on the other table's database, and runs only when the user runs it.
 */
export function DataCompareDialog() {
  const source = useUi((s) => s.dataCompareOf);
  const close = () => useUi.getState().askDataCompare(null);
  const [busy, setBusy] = useState(false);
  return (
    <Dialog.Root open={source !== null} onOpenChange={(open) => !open && !busy && close()}>
      <Dialog.Portal>
        <Dialog.Overlay className="animate-fade fixed inset-0 z-50 bg-black/30 backdrop-blur-[2px] dark:bg-black/55" />
        <Dialog.Content
          aria-describedby={undefined}
          data-data-compare
          onOpenAutoFocus={(e) => {
            e.preventDefault();
            (e.currentTarget as HTMLElement).focus();
          }}
          tabIndex={-1}
          className="animate-pop fixed top-1/2 left-1/2 z-50 flex max-h-[min(92vh,720px)] w-[min(94vw,640px)] -translate-x-1/2 -translate-y-1/2 flex-col rounded-2xl border border-border bg-raised shadow-pop outline-none"
        >
          {source && <Comparer key={`${source.connection.id}/${JSON.stringify(source.table)}`} {...source} onBusy={setBusy} onDone={close} />}
        </Dialog.Content>
      </Dialog.Portal>
    </Dialog.Root>
  );
}

function Comparer({ connection, table, onBusy, onDone }: { connection: ConnectionView; table: TableRef; onBusy: (busy: boolean) => void; onDone: () => void }) {
  const { t } = useTranslation();
  const connections = useConnections((s) => s.connections).filter((c) => c.engine === connection.engine);
  const sessions = useConnections((s) => s.sessions);
  const [targetId, setTargetId] = useState(connection.id);
  const [database, setDatabase] = useState("");
  const [schema, setSchema] = useState<string | null>(table.schema);
  const [name, setName] = useState("");
  const [lists, setLists] = useState<{ databases: string[] | null; schemas: string[] | null; tables: string[] | null }>({
    databases: null,
    schemas: null,
    tables: null,
  });
  const [running, setRunning] = useState(false);
  const [result, setResult] = useState<{ of: string; found: DataComparison } | null>(null);
  const [error, setError] = useState<string | null>(null);
  const job = useRef<string | null>(null);
  const number = new Intl.NumberFormat();
  const targetSession = sessionOf(sessions, targetId);
  const status = targetSession.status;
  const hasSchemas = connection.engine === "postgres";
  const to: TableRef | null = database && name && (!hasSchemas || schema) ? { database, schema: hasSchemas ? schema : null, name } : null;
  const sameTable = targetId === connection.id && !!to && JSON.stringify(to) === JSON.stringify(table);
  const key = to ? JSON.stringify([targetId, to]) : "";
  const shown = result?.of === key ? result.found : null;
  const where = to ? [to.database, to.schema, to.name].filter(Boolean).join(".") : "";

  useEffect(() => {
    onBusy(running);
    return () => onBusy(false);
  }, [running, onBusy]);

  // The other table: its connection connected when chosen (after a failure, once more each
  // time it is chosen), then databases, schemas, tables.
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
    ipc
      .listDatabases(targetId)
      .then((l) => !stale && setLists((x) => ({ ...x, databases: l.filter((d) => !d.system).map((d) => d.name) })))
      .catch((e: unknown) => !stale && setError(errorMessage(e)));
    return () => {
      stale = true;
    };
  }, [targetId, status]);
  useEffect(() => {
    if (status !== "connected" || !hasSchemas || !database) return;
    let stale = false;
    ipc
      .listSchemas(targetId, database)
      .then((l) => !stale && setLists((x) => ({ ...x, schemas: l.filter((s) => !s.system).map((s) => s.name) })))
      .catch((e: unknown) => !stale && setError(errorMessage(e)));
    return () => {
      stale = true;
    };
  }, [targetId, status, hasSchemas, database]);
  useEffect(() => {
    if (status !== "connected" || !database || (hasSchemas && !schema)) return;
    let stale = false;
    setLists((x) => ({ ...x, tables: null }));
    ipc
      .listObjects(targetId, database, hasSchemas ? schema : null)
      .then((l) => {
        if (stale) return;
        const tables = l.filter((o) => o.kind === "table").map((o) => o.name);
        setLists((x) => ({ ...x, tables }));
        // The table of the same name, when there is one.
        setName((current) => current || (tables.includes(table.name) ? table.name : ""));
      })
      .catch((e: unknown) => !stale && setError(errorMessage(e)));
    return () => {
      stale = true;
    };
  }, [targetId, status, hasSchemas, database, schema, table.name]);

  const compare = async () => {
    if (!to) return;
    const id = `data-compare-${crypto.randomUUID()}`;
    job.current = id;
    setRunning(true);
    setError(null);
    try {
      const found = await ipc.compareData(connection.id, table, targetId, to, id);
      setResult({ of: key, found });
    } catch (e) {
      // Stopped: nothing to say.
      if (toAppError(e).kind !== "conflict") setError(errorMessage(e));
    } finally {
      job.current = null;
      setRunning(false);
    }
  };

  const openScript = () => {
    if (!shown?.script || !to) return;
    useWorkspace.getState().openSql(targetId, to.database, shown.script);
    onDone();
  };

  const select = "h-[34px] w-full rounded-lg border border-border-strong bg-surface px-2 text-[13px] disabled:opacity-60";
  const differences = shown ? shown.onlyInSource + shown.onlyInTarget + shown.different : 0;
  const counts = shown
    ? ([
        ["same", shown.same, null],
        ["onlyInSource", shown.onlyInSource, shown.samples.onlyInSource],
        ["onlyInTarget", shown.onlyInTarget, shown.samples.onlyInTarget],
        ["different", shown.different, shown.samples.different],
      ] as const)
    : [];
  return (
    <div className="flex min-h-0 flex-col">
      <Header icon={<ArrowLeftRight className="size-5 shrink-0 text-accent-text" />} title={t("dataCompare.title", { name: table.name })} connection={connection} busy={running} />
      <div className="flex min-h-0 flex-1 flex-col gap-4 overflow-y-auto px-5 py-4">
        <p className="text-[13px] leading-relaxed text-fg-muted">{t("dataCompare.about")}</p>
        <div className="grid grid-cols-[repeat(auto-fit,minmax(130px,1fr))] gap-2">
          <label className="flex flex-col gap-1 text-[11px] text-fg-muted">
            {t("copy.connection")}
            <select
              data-data-compare-connection
              value={targetId}
              disabled={running}
              onChange={(e) => {
                setTargetId(e.target.value);
                setDatabase("");
                setName("");
                setLists({ databases: null, schemas: null, tables: null });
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
              data-data-compare-database
              value={database}
              disabled={running || !lists.databases}
              onChange={(e) => {
                setDatabase(e.target.value);
                setName("");
              }}
              className={select}
            >
              <option value="">{lists.databases ? t("copy.pick") : t("common.loading")}</option>
              {lists.databases?.map((d) => (
                <option key={d} value={d}>
                  {d}
                </option>
              ))}
            </select>
          </label>
          {hasSchemas && (
            <label className="flex flex-col gap-1 text-[11px] text-fg-muted">
              {t("copy.schema")}
              <select
                data-data-compare-schema
                value={schema ?? ""}
                disabled={running || !lists.schemas}
                onChange={(e) => {
                  setSchema(e.target.value || null);
                  setName("");
                }}
                className={select}
              >
                <option value="">{lists.schemas ? t("copy.pick") : t("common.loading")}</option>
                {lists.schemas?.map((s) => (
                  <option key={s} value={s}>
                    {s}
                  </option>
                ))}
              </select>
            </label>
          )}
          <label className="flex flex-col gap-1 text-[11px] text-fg-muted">
            {t("copy.table")}
            <select data-data-compare-table value={name} disabled={running || !lists.tables} onChange={(e) => setName(e.target.value)} className={select}>
              <option value="">{lists.tables ? t("copy.pick") : t("common.loading")}</option>
              {lists.tables?.map((n) => (
                <option key={n} value={n}>
                  {n}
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
        {sameTable && <p className="text-xs text-danger">{t("dataCompare.sameTable")}</p>}
        {running && (
          <p data-data-compare-running className="flex items-center gap-2 text-[13px] text-fg-muted">
            <Spinner className="size-3.5" /> {t("dataCompare.running", { where })}
          </p>
        )}
        {shown && !running && (
          <div className="flex flex-col gap-3">
            <div data-data-compare-counts className="grid grid-cols-2 gap-2 sm:grid-cols-4">
              {counts.map(([kind, count]) => (
                <div key={kind} data-data-compare-count={kind} className="rounded-lg border border-border bg-sunken px-3 py-2">
                  <div className="text-lg font-semibold tabular-nums">{number.format(count)}</div>
                  {/* "only in <database>.<table>" has no spaces to wrap at: it wraps anywhere rather than being cut at the tile's edge. */}
                  <div className="text-xs text-fg-muted [overflow-wrap:anywhere]">{t(`dataCompare.${kind}`, { where })}</div>
                </div>
              ))}
            </div>
            {counts
              .filter(([, count, samples]) => count > 0 && samples && samples.length > 0)
              .map(([kind, count, samples]) => (
                <div key={kind} data-data-compare-samples={kind} className="flex flex-col gap-1">
                  <div className="text-xs font-medium text-fg-muted">
                    {t(`dataCompare.${kind}`, { where })} · {t("dataCompare.byKey", { key: shown.key.join(", ") })}
                    {count > (samples?.length ?? 0) && ` · ${t("dataCompare.firstOnly", { count: samples?.length ?? 0 })}`}
                  </div>
                  <div className="flex flex-wrap gap-1">
                    {samples?.map((k) => (
                      <code key={k} className="rounded bg-sunken px-1.5 py-0.5 font-mono text-[11px]">
                        {k}
                      </code>
                    ))}
                  </div>
                </div>
              ))}
            {shown.leftOut.length > 0 && (
              <p data-data-compare-left-out className="text-xs text-fg-muted">
                {t("dataCompare.leftOut", { names: shown.leftOut.join(", ") })}
              </p>
            )}
            {differences === 0 && (
              <Notice tone="muted" icon={<Check className="size-4" />}>
                <span data-data-compare-same>{t("dataCompare.allSame", { count: shown.same, formatted: number.format(shown.same) })}</span>
              </Notice>
            )}
            {differences > MAX_DIFFERENCES && !shown.script && (
              <Notice tone="warn" icon={<TriangleAlert className="size-4" />}>
                {t("dataCompare.tooMany", { max: number.format(MAX_DIFFERENCES) })}
              </Notice>
            )}
            {shown.script && <p className="text-xs text-fg-muted">{t("dataCompare.scriptHint", { where })}</p>}
          </div>
        )}
        <Failure message={error} />
      </div>
      <div className="flex shrink-0 items-center justify-end gap-2 border-t border-border px-5 py-3">
        {running ? (
          <Button type="button" onClick={() => job.current && void ipc.cancelJob(job.current)}>
            {t("dump.stop")}
          </Button>
        ) : (
          <>
            <Dialog.Close asChild>
              <Button variant="ghost">{t("common.close")}</Button>
            </Dialog.Close>
            {shown?.script && (
              <Button data-data-compare-script onClick={openScript}>
                <TerminalSquare className="size-3.5" /> {t("dataCompare.openScript")}
              </Button>
            )}
            <Button variant={shown ? "secondary" : "primary"} data-data-compare-run disabled={!to || sameTable} onClick={() => void compare()}>
              {t(shown ? "dataCompare.again" : "dataCompare.compare")}
            </Button>
          </>
        )}
      </div>
    </div>
  );
}
