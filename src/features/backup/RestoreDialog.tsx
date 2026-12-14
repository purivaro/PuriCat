import { ArchiveRestore, CircleAlert, CircleCheck, Lock, Square, TriangleAlert, X } from "lucide-react";
import { Dialog } from "radix-ui";
import { type FormEvent, type ReactNode, useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";

import { EngineTag, EnvBadge } from "../../components/Brand";
import { Button, Field, IconButton, Input, inputClass, Segmented, Spinner } from "../../components/ui/primitives";
import { cn } from "../../lib/cn";
import { errorMessage, ipc } from "../../lib/ipc";
import type { BackupRun, ConnectionView, RestoreOverPlan, RestorePlan } from "../../lib/types";
import { nodeKey, useConnections } from "../../stores/connections";
import { useWorkspace } from "../../stores/workspace";
import { type Gate, gatePassphrase, gateReady, PassphraseGate, useGate } from "./Passphrase";
import { isServerOwn, restoredName, sizeText } from "./schedule";

type Mode = "new" | "over";

/**
 * "Restore…" on a backup in the history: load it into a database that is created for it,
 * or over a database that exists. A new database is what the dialog starts with; replacing
 * one takes choosing it, typing its name, and by default a backup of it first.
 */
export function RestoreDialog({ connection, run, onClose }: { connection: ConnectionView; run: BackupRun | null; onClose: () => void }) {
  const [busy, setBusy] = useState(false);
  return (
    <Dialog.Root open={run !== null} onOpenChange={(open) => !open && !busy && onClose()}>
      <Dialog.Portal>
        <Dialog.Overlay className="animate-fade fixed inset-0 z-[60] bg-black/30 backdrop-blur-[2px] dark:bg-black/55" />
        <Dialog.Content
          aria-describedby={undefined}
          data-restore-dialog
          // Focus on the name, selected: the first control is the close button, and focusing
          // it would open its tooltip over the title.
          onOpenAutoFocus={(e) => {
            e.preventDefault();
            const name = (e.currentTarget as HTMLElement).querySelector<HTMLInputElement>("[data-restore-name]");
            name?.focus();
            name?.select();
          }}
          className="animate-pop fixed top-1/2 left-1/2 z-[60] flex max-h-[min(92vh,680px)] w-[min(94vw,540px)] -translate-x-1/2 -translate-y-1/2 flex-col rounded-2xl border border-border bg-raised shadow-pop outline-none"
        >
          {run && <Body key={run.id} connection={connection} run={run} onBusy={setBusy} onClose={onClose} />}
        </Dialog.Content>
      </Dialog.Portal>
    </Dialog.Root>
  );
}

interface BodyProps {
  connection: ConnectionView;
  run: BackupRun;
  onBusy: (busy: boolean) => void;
  onClose: () => void;
}

function Body(props: BodyProps) {
  const [mode, setMode] = useState<Mode>("new");
  // An encrypted backup's passphrase, checked once for both ways of restoring it.
  const [gate, check, edited] = useGate(props.connection.id, props.run);
  const passphrase = { gate, onCheck: check, onEdit: edited };
  return mode === "new" ? (
    <IntoNew {...props} mode={mode} onMode={setMode} passphrase={passphrase} />
  ) : (
    <OverExisting {...props} mode={mode} onMode={setMode} passphrase={passphrase} />
  );
}

type FormProps = BodyProps & {
  mode: Mode;
  onMode: (mode: Mode) => void;
  passphrase: { gate: Gate; onCheck: (passphrase: string) => void; onEdit: () => void };
};

/** The title row: what the dialog does, on which connection. */
function Head({ title, connection, locked }: { title: string; connection: ConnectionView; locked: boolean }) {
  const { t } = useTranslation();
  return (
    <div className="flex shrink-0 items-start gap-3 border-b border-border py-3.5 pr-3 pl-5">
      <div className="flex size-9 shrink-0 items-center justify-center rounded-xl bg-accent-soft text-accent-text">
        <ArchiveRestore className="size-4.5" />
      </div>
      <div className="min-w-0 flex-1">
        <Dialog.Title className="truncate text-[15px] font-semibold">{title}</Dialog.Title>
        <div className="mt-1 flex items-center gap-1.5 text-xs text-fg-muted">
          <EngineTag engine={connection.engine} className="size-4 rounded text-[9px]" />
          <span className="truncate">{connection.name}</span>
          <EnvBadge environment={connection.environment} />
        </div>
      </div>
      <Dialog.Close asChild>
        <IconButton label={t("common.close")} disabled={locked}>
          <X className="size-4" />
        </IconButton>
      </Dialog.Close>
    </div>
  );
}

/** The backup being restored, and where it goes: a new database, or one that exists. */
function Source({ run, mode, onMode, locked }: { run: BackupRun; mode: Mode; onMode: (mode: Mode) => void; locked: boolean }) {
  const { t, i18n } = useTranslation();
  const when = new Intl.DateTimeFormat(i18n.language, { dateStyle: "medium", timeStyle: "short" });
  return (
    <>
      <div data-restore-source className="rounded-xl bg-sunken px-3.5 py-2.5 text-xs">
        <div className="text-fg">
          {t("restore.source", { database: run.database, when: when.format(run.startedAt) })}
          {run.bytes !== null && <span className="text-fg-subtle"> · {sizeText(run.bytes)}</span>}
        </div>
        <div data-selectable className="mt-0.5 font-mono text-[11px] break-all text-fg-muted">
          {run.file?.split("/").pop()}
        </div>
      </div>
      <div data-restore-mode className="flex flex-col gap-1">
        <span className="text-xs font-medium text-fg-muted">{t("restore.where")}</span>
        <Segmented<Mode>
          label={t("restore.where")}
          value={mode}
          onChange={(m) => !locked && onMode(m)}
          options={[
            { value: "new", label: t("restore.modeNew"), disabled: locked && mode !== "new" },
            { value: "over", label: t("restore.modeOver"), disabled: locked && mode !== "over" },
          ]}
        />
      </div>
    </>
  );
}

function ReadOnly({ connection }: { connection: ConnectionView }) {
  const { t } = useTranslation();
  if (!connection.readOnly) return null;
  return (
    <div className="flex items-start gap-2 rounded-lg bg-sunken px-3 py-2 text-[13px] text-fg-muted">
      <Lock className="mt-0.5 size-4 shrink-0" /> {t("restore.readOnly")}
    </div>
  );
}

function clock(seconds: number) {
  return { minutes: Math.floor(seconds / 60), seconds: String(seconds % 60).padStart(2, "0") };
}

/** A running restore: what it is at, how far, and Stop. */
function Running({ label, part, total, since, job, detail }: { label: string; part: number; total: number; since: number; job: string; detail?: string }) {
  const { t } = useTranslation();
  const [, setTick] = useState(0);
  useEffect(() => {
    const timer = window.setInterval(() => setTick((n) => n + 1), 1000);
    return () => window.clearInterval(timer);
  }, []);
  const elapsed = Math.floor((Date.now() - since) / 1000);
  const known = part > 0 && total > 0;
  return (
    <div data-restore-running className="flex items-center gap-3 rounded-xl bg-sunken px-3.5 py-2.5">
      <Spinner className="size-4 shrink-0 text-accent-text" />
      <div className="min-w-0 flex-1 text-[13px]">
        <div className="font-medium">{label}</div>
        <div className="text-xs text-fg-muted tabular-nums">
          {known
            ? t("restore.progress", { percent: Math.min(100, Math.floor((part / total) * 100)), ...clock(elapsed) })
            : t("restore.elapsed", clock(elapsed))}
          {detail && ` · ${detail}`}
        </div>
        {known && (
          <div className="mt-1.5 h-1 overflow-hidden rounded-full bg-border">
            <div className="h-full rounded-full bg-accent transition-[width]" style={{ width: `${Math.min(100, (part / total) * 100)}%` }} />
          </div>
        )}
      </div>
      <Button size="sm" icon={<Square className="size-3" />} onClick={() => void ipc.cancelJob(job)}>
        {t("backup.stop")}
      </Button>
    </div>
  );
}

function Done({ title, children }: { title: string; children: ReactNode }) {
  return (
    <div data-restore-result="ok" className="flex items-start gap-2.5 rounded-xl bg-ok-soft px-3.5 py-2.5 text-[13px] text-ok">
      <CircleCheck className="mt-0.5 size-4 shrink-0" />
      <div data-selectable className="min-w-0 flex-1">
        <div className="font-medium break-words">{title}</div>
        <div className="flex flex-col gap-1 text-xs opacity-90">{children}</div>
      </div>
    </div>
  );
}

function Failed({ message }: { message: string }) {
  const { t } = useTranslation();
  return (
    <div data-restore-result="failed" className="flex items-start gap-2.5 rounded-xl bg-danger-soft px-3.5 py-2.5 text-[13px] text-danger">
      <CircleAlert className="mt-0.5 size-4 shrink-0" />
      <div data-selectable className="min-w-0 flex-1">
        <div className="font-medium">{t("restore.failed")}</div>
        <div className="text-xs break-words whitespace-pre-wrap opacity-90">{message}</div>
      </div>
    </div>
  );
}

/** Whether the component is still on screen: a restore outlives a closed dialog. */
function useAlive() {
  const alive = useRef(true);
  useEffect(() => {
    // Set again on every mount: React's strict mode mounts, unmounts and mounts once more.
    alive.current = true;
    return () => {
      alive.current = false;
    };
  }, []);
  return alive;
}

// ---- into a new database ---------------------------------------------------------------

type Plan = ({ plan: RestorePlan } | { problem: string }) & { name: string };

function IntoNew({ connection, run, onBusy, onClose, mode, onMode, passphrase }: FormProps) {
  const { t } = useTranslation();
  const [name, setName] = useState(() => restoredName(run.database, new Date(run.startedAt)));
  // The backend's answer for one name: the statement may only run while it is the one on screen.
  const [plan, setPlan] = useState<Plan | null>(null);
  const [running, setRunning] = useState<{ job: string; bytes: number; since: number } | null>(null);
  const [done, setDone] = useState<{ database: string; seconds: number } | null>(null);
  const [failure, setFailure] = useState<string | null>(null);
  const alive = useAlive();

  useEffect(() => {
    if (name.trim() === "") return setPlan(null);
    let stale = false;
    const timer = window.setTimeout(() => {
      ipc
        .restorePlan(connection.id, run.id, name)
        .then((p) => !stale && setPlan({ name, plan: p }))
        .catch((e: unknown) => !stale && setPlan({ name, problem: errorMessage(e) }));
    }, 150);
    return () => {
      stale = true;
      window.clearTimeout(timer);
    };
  }, [connection.id, run.id, name]);

  const current = plan?.name === name;
  const ready = !!plan && current && "plan" in plan && gateReady(passphrase.gate) && !connection.readOnly && !running && !done;
  const production = connection.environment === "production";

  const restore = async (e: FormEvent) => {
    e.preventDefault();
    if (!ready) return;
    const job = crypto.randomUUID();
    setFailure(null);
    setRunning({ job, bytes: 0, since: Date.now() });
    onBusy(true);
    try {
      const restored = await ipc.restoreBackup(connection.id, run.id, name, gatePassphrase(passphrase.gate), job, (bytes) =>
        setRunning((r) => (r ? { ...r, bytes } : r)),
      );
      if (alive.current) setDone({ database: restored.database, seconds: Math.max(1, Math.round(restored.durationMs / 1000)) });
    } catch (err) {
      if (alive.current) setFailure(errorMessage(err));
    } finally {
      onBusy(false);
      if (alive.current) setRunning(null);
      // The new database is there after a success, and after most failures too.
      const store = useConnections.getState();
      store.toggle(nodeKey.connection(connection.id), true);
      void store.loadDatabases(connection.id).catch(() => undefined);
    }
  };

  return (
    <form onSubmit={(e) => void restore(e)} className="flex min-h-0 flex-col">
      <Head title={t("restore.title")} connection={connection} locked={!!running} />

      <div className="flex min-h-0 flex-1 flex-col gap-4 overflow-y-auto px-5 py-4">
        <Source run={run} mode={mode} onMode={onMode} locked={!!running || !!done} />
        <ReadOnly connection={connection} />
        {!done && <PassphraseGate {...passphrase} disabled={!!running} />}

        <Field label={t("restore.name")} hint={t("restore.nameHint")}>
          <Input data-restore-name value={name} disabled={!!running || !!done} onChange={(e) => setName(e.target.value)} />
        </Field>

        {/* ---- what will run: the backend's own statement, then the vendor's client ---- */}
        <div className="flex flex-col gap-1">
          <span className="text-xs font-medium text-fg-muted">{t(done ? "restore.stepsDone" : "restore.steps")}</span>
          {plan && "plan" in plan ? (
            <div data-restore-plan aria-busy={!current} className={cn("flex flex-col gap-1.5 text-xs transition-opacity", !current && "opacity-50")}>
              <pre data-selectable className="rounded-lg border border-border bg-sunken px-3 py-2 font-mono leading-relaxed break-words whitespace-pre-wrap">
                {plan.plan.statement}
              </pre>
              <div className="leading-snug text-fg-muted">
                {t("restore.load", { client: plan.plan.client })}
                <span className="block font-mono text-[11px] text-fg-subtle">{plan.plan.clientPath}</span>
              </div>
              {!done && <div className="leading-snug text-fg-subtle">{t(plan.plan.allOrNothing ? "restore.atomic" : "restore.notAtomic")}</div>}
            </div>
          ) : (
            <div data-restore-no-plan className="rounded-lg border border-dashed border-border px-3 py-2 text-xs leading-snug text-fg-subtle">
              {plan ? <span className="text-danger">{plan.problem}</span> : t("restore.nameEmpty")}
            </div>
          )}
        </div>

        {production && !connection.readOnly && !done && (
          <div className="flex items-center gap-2 rounded-lg bg-danger-soft px-3 py-2 text-[13px] font-medium text-danger">
            <TriangleAlert className="size-4 shrink-0" /> {t("restore.prodWarning")}
          </div>
        )}

        {running && <Running label={t("restore.running")} part={running.bytes} total={run.bytes ?? 0} since={running.since} job={running.job} />}
        {done && (
          <Done title={t("restore.done", { database: done.database })}>
            <span>{t("restore.doneHint", { count: done.seconds })}</span>
          </Done>
        )}
        {failure && !running && <Failed message={failure} />}
      </div>

      <div className="flex shrink-0 items-center justify-end gap-2 border-t border-border px-5 py-3">
        {done ? (
          <Button variant="primary" data-restore-close onClick={onClose}>
            {t("common.close")}
          </Button>
        ) : (
          <>
            <Button disabled={!!running} onClick={onClose}>
              {t("common.cancel")}
            </Button>
            <Button type="submit" variant={production ? "danger" : "primary"} data-restore-run icon={<ArchiveRestore className="size-3.5" />} disabled={!ready}>
              {t("restore.run")}
            </Button>
          </>
        )}
      </div>
    </form>
  );
}

// ---- over a database that exists -------------------------------------------------------

type OverPlan = ({ plan: RestoreOverPlan } | { problem: string }) & { target: string };

/** What showed a database before the restore shows it again: its tabs and the explorer. */
function reloadDatabase(connectionId: string, database: string) {
  const store = useConnections.getState();
  if (store.schemas[nodeKey.database(connectionId, database)]) void store.loadSchemas(connectionId, database);
  for (const key of Object.keys(store.objects)) {
    let place: unknown;
    try {
      place = JSON.parse(key);
    } catch {
      continue;
    }
    if (!Array.isArray(place) || place[0] !== connectionId || place[1] !== database) continue;
    void store.loadObjects(connectionId, database, typeof place[2] === "string" ? place[2] : null);
  }
  const workspace = useWorkspace.getState();
  for (const tab of workspace.tabs) {
    if (tab.kind === "table" && tab.connectionId === connectionId && tab.table.database === database) workspace.reloadTable(connectionId, tab.table);
  }
}

function OverExisting({ connection, run, onBusy, onClose, mode, onMode, passphrase }: FormProps) {
  const { t } = useTranslation();
  const mysql = connection.engine === "mysql";
  const production = connection.environment === "production";
  const listed = useConnections((s) => s.databases[nodeKey.connection(connection.id)]);
  // Never chosen for the person: the database to replace is picked, and its name typed.
  const [target, setTarget] = useState("");
  const [typed, setTyped] = useState("");
  const [backupFirst, setBackupFirst] = useState(true);
  const [plan, setPlan] = useState<OverPlan | null>(null);
  const [running, setRunning] = useState<{ job: string; step: "backup" | "load"; bytes: number; since: number } | null>(null);
  const [done, setDone] = useState<{ database: string; seconds: number; backup: BackupRun | null } | null>(null);
  const [failure, setFailure] = useState<string | null>(null);
  const blocked = useWorkspace((s) => target !== "" && s.hasUnsavedInDatabase(connection.id, target));
  const alive = useAlive();

  useEffect(() => {
    // Read once when the dialog opens: the explorer may not have listed them yet.
    if (useConnections.getState().databases[nodeKey.connection(connection.id)]?.status !== "ready") void useConnections.getState().loadDatabases(connection.id);
  }, [connection.id]);

  useEffect(() => {
    setTyped("");
    if (target === "") return setPlan(null);
    let stale = false;
    ipc
      .restoreOverPlan(connection.id, run.id, target)
      .then((p) => !stale && setPlan({ target, plan: p }))
      .catch((e: unknown) => !stale && setPlan({ target, problem: errorMessage(e) }));
    return () => {
      stale = true;
    };
  }, [connection.id, run.id, target]);

  const databases = listed?.status === "ready" ? listed.items.filter((d) => !d.system && !isServerOwn(connection.engine, d.name)).map((d) => d.name) : null;
  const current = plan?.target === target ? plan : null;
  const ready = !!current && "plan" in current && typed === target && gateReady(passphrase.gate) && !connection.readOnly && !blocked && !running && !done;

  const restore = async (e: FormEvent) => {
    e.preventDefault();
    if (!ready) return;
    const job = crypto.randomUUID();
    setFailure(null);
    setRunning({ job, step: backupFirst ? "backup" : "load", bytes: 0, since: Date.now() });
    onBusy(true);
    try {
      const restored = await ipc.restoreOver(connection.id, run.id, target, typed, backupFirst, gatePassphrase(passphrase.gate), job, (step) =>
        setRunning((r) => (r ? { ...r, step: step.step, bytes: step.bytes } : r)),
      );
      if (alive.current) setDone({ database: restored.database, seconds: Math.max(1, Math.round(restored.durationMs / 1000)), backup: restored.backup });
    } catch (err) {
      if (alive.current) setFailure(errorMessage(err));
    } finally {
      onBusy(false);
      if (alive.current) setRunning(null);
      // After a failure on MySQL part of it may be replaced: read it again either way.
      reloadDatabase(connection.id, target);
    }
  };

  const select = cn(inputClass, "h-[34px] px-2");
  return (
    <form onSubmit={(e) => void restore(e)} className="flex min-h-0 flex-col">
      <Head title={t("restore.overTitle")} connection={connection} locked={!!running} />

      <div className="flex min-h-0 flex-1 flex-col gap-4 overflow-y-auto px-5 py-4">
        <Source run={run} mode={mode} onMode={onMode} locked={!!running || !!done} />
        <ReadOnly connection={connection} />
        {!done && <PassphraseGate {...passphrase} disabled={!!running} />}

        <Field label={t("restore.target")}>
          <select data-restore-target value={target} disabled={!!running || !!done || !databases} onChange={(e) => setTarget(e.target.value)} className={select}>
            <option value="">{databases ? t("restore.targetPick") : t("common.loading")}</option>
            {databases?.map((name) => (
              <option key={name} value={name}>
                {name === run.database ? t("restore.targetSource", { name }) : name}
              </option>
            ))}
          </select>
        </Field>

        {target !== "" && (
          <div className="flex flex-col gap-1">
            <span className="text-xs font-medium text-fg-muted">{t(done ? "restore.stepsDone" : "restore.steps")}</span>
            {current && "plan" in current ? (
              <ol data-restore-plan className="flex flex-col gap-2 rounded-lg border border-border bg-sunken px-3 py-2.5 text-xs leading-snug">
                {backupFirst && (
                  <li data-restore-plan-backup>
                    <span className="font-medium text-fg">{t("restore.overBackupStep", { database: target })}</span>
                    <span data-selectable className="block font-mono text-[11px] break-all text-fg-subtle">
                      {current.plan.backupFolder}/{mysql ? "….sql.gz" : "….dump"}
                      {current.plan.backupEncrypted && ".age"}
                    </span>
                    {current.plan.backupEncrypted && <span className="block text-fg-muted">{t("restore.overBackupEncrypted")}</span>}
                  </li>
                )}
                <li>
                  <span className="font-medium text-fg">{t("restore.overLoadStep", { client: current.plan.client, database: target })}</span>
                  <span className="block text-fg-muted">{t("restore.overWhat")}</span>
                  <span data-selectable className="block font-mono text-[11px] break-all text-fg-subtle">
                    {current.plan.clientPath}
                  </span>
                </li>
                {current.plan.tables !== null && !done && (
                  <li data-restore-holds className="text-fg-muted">
                    {t("restore.overHolds", { database: target, count: current.plan.tables })}
                  </li>
                )}
                {!done && <li className="text-fg-subtle">{t(current.plan.allOrNothing ? "restore.overAtomic" : "restore.overNotAtomic", { database: target })}</li>}
              </ol>
            ) : (
              <div data-restore-no-plan className="rounded-lg border border-dashed border-border px-3 py-2 text-xs leading-snug text-fg-subtle">
                {current ? <span className="text-danger">{current.problem}</span> : t("common.loading")}
              </div>
            )}
          </div>
        )}

        {current && "plan" in current && !done && (
          <>
            <label className="flex items-start gap-2.5 text-[13px]">
              <input
                type="checkbox"
                data-restore-backup-first
                checked={backupFirst}
                disabled={!!running}
                onChange={(e) => setBackupFirst(e.target.checked)}
                className="mt-0.5 size-3.5 accent-(--accent)"
              />
              <span className="flex flex-col gap-0.5">
                <span className="font-medium">{t("restore.backupFirst", { database: target })}</span>
                <span className="text-xs leading-snug text-fg-subtle">
                  {t(mysql ? "restore.backupFirstMysql" : "restore.backupFirstPostgres", { database: target })}
                </span>
              </span>
            </label>
            {!backupFirst && production && (
              <div data-restore-no-backup className="flex items-start gap-2 rounded-lg bg-warn-soft px-3 py-2 text-[13px] text-warn">
                <TriangleAlert className="mt-0.5 size-4 shrink-0" /> {t("restore.prodNoBackup", { database: target })}
              </div>
            )}
            <Field label={t("restore.typeName", { name: target })}>
              <Input
                data-restore-typed
                value={typed}
                disabled={!!running || connection.readOnly}
                placeholder={target}
                onChange={(e) => setTyped(e.target.value)}
              />
            </Field>
          </>
        )}

        {blocked && !done && (
          <div className="flex items-start gap-2 rounded-lg bg-warn-soft px-3 py-2 text-[13px] text-warn">
            <TriangleAlert className="mt-0.5 size-4 shrink-0" /> {t("schema.unsavedTabs")}
          </div>
        )}
        {production && !connection.readOnly && !done && target !== "" && (
          <div className="flex items-center gap-2 rounded-lg bg-danger-soft px-3 py-2 text-[13px] font-medium text-danger">
            <TriangleAlert className="size-4 shrink-0" /> {t("restore.prodOverWarning")}
          </div>
        )}

        {running && (
          <Running
            label={running.step === "backup" ? t("restore.backingUp", { database: target }) : t("restore.running")}
            part={running.step === "load" ? running.bytes : 0}
            total={run.bytes ?? 0}
            since={running.since}
            job={running.job}
            detail={running.step === "backup" && running.bytes > 0 ? t("restore.backedUpSoFar", { size: sizeText(running.bytes) }) : undefined}
          />
        )}
        {done && (
          <Done title={t("restore.overDone", { database: done.database })}>
            <span>{t("restore.overDoneHint", { count: done.seconds })}</span>
            {done.backup?.file && (
              <span data-restore-backup-made>
                {t("restore.overBackupMade", { database: done.database })}
                <span className="block font-mono text-[11px] break-all">{done.backup.file}</span>
              </span>
            )}
          </Done>
        )}
        {failure && !running && <Failed message={failure} />}
      </div>

      <div className="flex shrink-0 items-center justify-end gap-2 border-t border-border px-5 py-3">
        {done ? (
          <Button variant="primary" data-restore-close onClick={onClose}>
            {t("common.close")}
          </Button>
        ) : (
          <>
            <Button disabled={!!running} onClick={onClose}>
              {t("common.cancel")}
            </Button>
            <Button type="submit" variant="danger" data-restore-run icon={<ArchiveRestore className="size-3.5" />} disabled={!ready}>
              {target ? t("restore.runOver", { database: target }) : t("restore.runOverAny")}
            </Button>
          </>
        )}
      </div>
    </form>
  );
}
