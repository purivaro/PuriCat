import { Cable, Check, Copy, Database, FolderCheck, ShieldAlert, Trash2, X } from "lucide-react";
import { Dialog } from "radix-ui";
import { type ReactNode, useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { toast } from "sonner";

import { EngineTag, EnvBadge } from "../../components/Brand";
import { Button, IconButton, Input, Segmented, Switch } from "../../components/ui/primitives";
import { clipboard } from "../../lib/clipboard";
import { cn } from "../../lib/cn";
import { ipc } from "../../lib/ipc";
import type { LinkCall, LinkConnection, LinkLevel, LinkProposal, LinkProposalState, LinkStatus } from "../../lib/types";
import { useLink, waitingProposals } from "../../stores/link";
import { type CardProposal, ProposalCard } from "./AgentActivity";

type Choice = "none" | LinkLevel;

function Section({ title, hint, children, ...rest }: { title: string; hint?: ReactNode; children: ReactNode; [data: `data-${string}`]: string | boolean }) {
  return (
    <section className="flex flex-col gap-2 border-b border-border px-5 py-4 last:border-0" {...rest}>
      <div>
        <h3 className="text-[13px] font-semibold">{title}</h3>
        {hint && <p className="mt-0.5 text-xs leading-relaxed text-fg-muted">{hint}</p>}
      </div>
      {children}
    </section>
  );
}

/** The last part of a folder's path, which is usually the project's name. */
function folderName(folder: string) {
  return folder.split("/").filter(Boolean).pop() ?? folder;
}

function apply(change: () => Promise<LinkStatus>) {
  void useLink
    .getState()
    .apply(change)
    .then((failed) => failed && toast.error(failed));
}

/** A filter box appears above this many databases. */
const FILTER_FROM = 10;

/**
 * The databases of a shared connection that can be reached: none until ticked. The names
 * come from the server while the connection is open; the ticked ones are always shown.
 */
function DatabaseChoice({ connection }: { connection: LinkConnection }) {
  const { t } = useTranslation();
  const [names, setNames] = useState<string[] | null>(null);
  const [failed, setFailed] = useState<string | null>(null);
  const [query, setQuery] = useState("");
  useEffect(() => {
    if (!connection.open) {
      setNames(null);
      return;
    }
    let stale = false;
    ipc
      .listDatabases(connection.id)
      .then((list) => {
        if (stale) return;
        setNames(list.filter((d) => !d.system).map((d) => d.name));
        setFailed(null);
      })
      .catch((e) => !stale && setFailed(String(e)));
    return () => {
      stale = true;
    };
  }, [connection.id, connection.open]);

  const ticked = connection.databases;
  const all = [...(names ?? []), ...ticked.filter((name) => !names?.includes(name))];
  const needle = query.trim().toLowerCase();
  const shown = needle ? all.filter((name) => name.toLowerCase().includes(needle)) : all;
  const toggle = (name: string, on: boolean) => apply(() => ipc.linkTickDatabase(connection.id, name, on));

  return (
    <div data-link-databases={connection.name} className="flex basis-full flex-col gap-1.5 rounded-lg bg-sunken/60 px-3 py-2">
      <div className="flex items-center gap-2 text-xs">
        <Database className="size-3.5 shrink-0 text-fg-subtle" />
        <span className="font-medium">{t("link.databases")}</span>
        <span className="text-fg-subtle">{t("link.databasesCount", { count: ticked.length })}</span>
        {all.length > FILTER_FROM && (
          <Input
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            placeholder={t("link.filterDatabases")}
            aria-label={t("link.filterDatabases")}
            className="ml-auto h-6 w-44 text-xs"
          />
        )}
      </div>
      {shown.length > 0 && (
        <ul className="flex max-h-32 flex-wrap gap-1.5 overflow-y-auto">
          {shown.map((name) => {
            const on = ticked.includes(name);
            return (
              <li key={name}>
                <label
                  data-link-database={name}
                  data-checked={on}
                  className={cn(
                    "flex h-6 cursor-pointer items-center gap-1.5 rounded-md border px-2 font-mono text-[11.5px]",
                    on ? "border-accent/50 bg-accent-soft text-accent-text" : "border-border bg-raised text-fg-muted hover:text-fg",
                  )}
                >
                  <input type="checkbox" checked={on} onChange={(e) => toggle(name, e.target.checked)} className="size-3 accent-(--accent)" />
                  {name}
                </label>
              </li>
            );
          })}
        </ul>
      )}
      {needle && shown.length === 0 && <p className="text-xs text-fg-subtle">{t("link.noDatabaseMatch", { query: query.trim() })}</p>}
      {failed && <p className="text-xs text-danger">{t("link.databasesFailed", { reason: failed })}</p>}
      {!connection.open && <p className="text-xs text-fg-subtle">{t("link.openToChoose")}</p>}
      {ticked.length === 0 ? (
        <p data-link-no-database className="text-xs text-warn">
          {t("link.noDatabase")}
        </p>
      ) : (
        connection.engine === "mysql" &&
        connection.level === "rows" && <p className="text-xs leading-relaxed text-fg-subtle">{t("link.mysqlFilter")}</p>
      )}
    </div>
  );
}

function ConnectionRow({ connection }: { connection: LinkConnection }) {
  const { t } = useTranslation();
  const production = connection.environment === "production";
  const sqlserver = connection.engine === "sqlserver";
  return (
    <li data-link-connection={connection.name} data-link-level={connection.level ?? "none"} className="flex flex-wrap items-center gap-x-2.5 gap-y-1.5 py-1.5">
      <EngineTag engine={connection.engine} />
      <span className="min-w-0 flex-1 truncate text-[13px] font-medium" title={connection.name}>
        {connection.name}
      </span>
      <EnvBadge environment={connection.environment} />
      <span
        className={cn("flex items-center gap-1 text-[11px]", connection.open ? "text-ok" : "text-fg-subtle")}
        title={connection.open ? t("link.openHint") : t("link.closedHint")}
      >
        <span className={cn("size-1.5 rounded-full", connection.open ? "bg-ok" : "bg-border-strong")} />
        {connection.open ? t("link.open") : t("link.closed")}
      </span>
      {sqlserver ? (
        <span className="w-[300px] text-right text-xs text-fg-subtle">{t("link.notSqlServer")}</span>
      ) : (
        <Segmented<Choice>
          label={t("link.shareLabel", { name: connection.name })}
          value={connection.level ?? "none"}
          onChange={(level) => apply(() => ipc.linkSetShare(connection.id, level === "none" ? null : level))}
          className="w-[300px]"
          options={[
            { value: "none", label: t("link.level.none") },
            { value: "structure", label: t("link.level.structure") },
            {
              value: "rows",
              label: t("link.level.rows"),
              disabled: production,
              title: production ? t("link.noProductionRows") : undefined,
            },
          ]}
        />
      )}
      {connection.level !== null && (connection.engine === "mysql" || connection.engine === "postgres") && <DatabaseChoice connection={connection} />}
    </li>
  );
}

function CallRow({ call }: { call: LinkCall }) {
  const { t, i18n } = useTranslation();
  const when = new Intl.DateTimeFormat(i18n.language, { timeStyle: "medium" });
  const target = [call.connection, call.database].filter(Boolean).join(" · ");
  return (
    <li data-link-call={call.tool} data-link-call-ok={call.ok} className="flex flex-col gap-1 border-b border-border py-2 last:border-0">
      <div className="flex flex-wrap items-center gap-x-2 gap-y-1 text-xs">
        <span
          className={cn(
            "flex h-[18px] items-center rounded px-1.5 text-[10px] leading-none font-bold",
            call.ok ? "bg-info-soft text-info" : "bg-warn-soft text-warn",
          )}
        >
          {call.ok ? t("link.callOk") : t("link.callRefused")}
        </span>
        <span className="font-mono font-medium">{call.tool}</span>
        {target && <span className="truncate text-fg-muted">{target}</span>}
        <span className="ml-auto flex items-center gap-2 text-fg-subtle">
          <span title={`${call.folder}\n${call.client}`}>{folderName(call.folder)}</span>
          <span>{when.format(call.at)}</span>
        </span>
      </div>
      {call.input && <pre className="max-h-20 overflow-auto font-mono text-[11px] leading-relaxed whitespace-pre-wrap break-words">{call.input}</pre>}
      <details className="group text-xs">
        <summary className="cursor-pointer text-fg-muted select-none hover:text-fg">{t("link.given")}</summary>
        <pre data-link-call-output className="mt-1 max-h-48 overflow-auto rounded-lg bg-sunken p-2 font-mono text-[11px] leading-relaxed whitespace-pre-wrap break-words">
          {call.output}
        </pre>
      </details>
    </li>
  );
}

const CARD_STATE: Record<LinkProposalState, CardProposal["state"]> = {
  pending: "pending",
  running: "running",
  heldBack: "blocked",
  ran: "done",
  failed: "failed",
  rejected: "rejected",
  withdrawn: "withdrawn",
};

function toCard(p: LinkProposal): CardProposal {
  const withdrawn = p.state === "withdrawn";
  return {
    id: p.id,
    sql: p.sql,
    reason: p.reason,
    statements: p.statements,
    state: CARD_STATE[p.state],
    outcome: p.outcome ?? undefined,
    error: withdrawn ? undefined : (p.note ?? undefined),
    withdrawn: withdrawn ? (p.note ?? "") : undefined,
  };
}

/** A proposal from a Claude Code session, with where it came from and where it would run. */
function ProposalRow({ proposal }: { proposal: LinkProposal }) {
  const { t, i18n } = useTranslation();
  const when = new Intl.DateTimeFormat(i18n.language, { timeStyle: "medium" });
  return (
    <li data-link-proposal={proposal.state} data-link-proposal-id={proposal.id} className="flex flex-col gap-1.5">
      <div className="flex flex-wrap items-center gap-x-2 gap-y-1 text-xs text-fg-muted">
        <span className="font-medium text-fg">{t("link.proposalFrom", { folder: folderName(proposal.folder) })}</span>
        <span className="truncate" title={proposal.connection}>
          {proposal.connection} · <span className="font-mono">{proposal.database}</span>
        </span>
        <span className="ml-auto text-fg-subtle" title={`${proposal.folder}\n${proposal.client}`}>
          {when.format(proposal.at)}
        </span>
      </div>
      <ProposalCard
        proposal={toCard(proposal)}
        target={{ connectionId: proposal.connectionId, database: proposal.database, schema: null }}
        decide={(id, action) => useLink.getState().decide(id, action)}
        source={{ client: proposal.client, folder: proposal.folder }}
        onOpenInQuery={() => useLink.getState().setOpen(false)}
      />
    </li>
  );
}

/**
 * The Claude Code link (ADR 0033): whether sessions outside PuriCat may use it, what each
 * connection shares, the folders allowed, the proposals waiting for the person, and the
 * calls of this run.
 */
export function LinkDialog() {
  const { t } = useTranslation();
  const open = useLink((s) => s.open);
  const status = useLink((s) => s.status);
  const changes = useLink((s) => s.changes);
  const [calls, setCalls] = useState<LinkCall[] | null>(null);
  const [switching, setSwitching] = useState(false);
  const [copied, setCopied] = useState(false);

  useEffect(() => {
    if (open) void useLink.getState().refresh();
  }, [open]);
  useEffect(() => {
    if (!open) return;
    let stale = false;
    ipc
      .linkCalls()
      .then((list) => !stale && setCalls(list))
      .catch(() => !stale && setCalls([]));
    return () => {
      stale = true;
    };
  }, [open, changes]);

  const toggle = (enabled: boolean) => {
    setSwitching(true);
    void useLink
      .getState()
      .apply(() => ipc.linkSetEnabled(enabled))
      .then((failed) => failed && toast.error(t("link.switchFailed"), { description: failed }))
      .finally(() => setSwitching(false));
  };
  const copy = () =>
    status &&
    void clipboard.write(status.command).then(
      () => {
        setCopied(true);
        setTimeout(() => setCopied(false), 1600);
      },
      () => toast.error(t("ai.copyFailed")),
    );

  const shared = status?.connections.filter((c) => c.level !== null) ?? [];
  const rows = shared.some((c) => c.level === "rows");
  // Those still open first; the rest as they came, most recent first.
  const stillOpen = (p: LinkProposal) => Number(p.state === "pending" || p.state === "heldBack" || p.state === "running");
  const proposals = [...(status?.proposals ?? [])].sort((a, b) => stillOpen(b) - stillOpen(a));
  const waiting = waitingProposals(status);

  return (
    <Dialog.Root open={open} onOpenChange={(next) => useLink.getState().setOpen(next)}>
      <Dialog.Portal>
        <Dialog.Overlay className="animate-fade fixed inset-0 z-50 bg-black/30 backdrop-blur-[2px] dark:bg-black/55" />
        <Dialog.Content
          data-link-dialog
          className="animate-pop fixed top-1/2 left-1/2 z-50 flex h-[min(88vh,760px)] w-[min(94vw,760px)] -translate-x-1/2 -translate-y-1/2 flex-col rounded-2xl border border-border bg-raised shadow-pop outline-none"
        >
          <div className="flex shrink-0 items-start gap-3 border-b border-border py-3.5 pr-3 pl-5">
            <div className="flex size-9 shrink-0 items-center justify-center rounded-xl bg-accent-soft text-accent-text">
              <Cable className="size-[18px]" />
            </div>
            <div className="min-w-0 flex-1">
              <Dialog.Title className="text-[15px] font-semibold">{t("link.title")}</Dialog.Title>
              <Dialog.Description className="mt-0.5 text-xs leading-relaxed text-fg-muted">{t("link.body")}</Dialog.Description>
            </div>
            <Dialog.Close asChild>
              <IconButton label={t("common.close")}>
                <X className="size-4" />
              </IconButton>
            </Dialog.Close>
          </div>

          <div className="min-h-0 flex-1 overflow-y-auto" data-selectable>
            {status && !status.supported ? (
              <p className="px-5 py-6 text-[13px] text-fg-muted">{t("link.unsupported")}</p>
            ) : (
              <>
                <section className="flex items-center gap-3 border-b border-border px-5 py-4">
                  <div className="min-w-0 flex-1">
                    <div className="text-[13px] font-semibold">{t("link.switch")}</div>
                    <div data-link-state className="mt-0.5 flex items-center gap-1.5 text-xs text-fg-muted">
                      <span className={cn("size-1.5 rounded-full", status?.running ? "bg-ok" : "bg-border-strong")} />
                      {status?.running ? t("link.on") : t("link.off")}
                    </div>
                    {status?.error && <div className="mt-1 text-xs text-danger">{t("link.startFailed", { reason: status.error })}</div>}
                  </div>
                  <span data-link-switch>
                    <Switch checked={!!status?.running} disabled={!status || switching} onChange={toggle} label={t("link.switch")} />
                  </span>
                </section>

                {proposals.length > 0 && (
                  <Section
                    title={waiting > 0 ? t("link.proposalsWaiting", { count: waiting }) : t("link.proposals")}
                    hint={t("link.proposalsHint")}
                    data-link-proposals
                  >
                    <ul className="flex flex-col gap-4">
                      {proposals.map((p) => (
                        <ProposalRow key={p.id} proposal={p} />
                      ))}
                    </ul>
                  </Section>
                )}

                <Section title={t("link.setup")} hint={t("link.setupHint")} data-link-setup>
                  <div className="flex items-start gap-2">
                    <code data-link-command className="min-w-0 flex-1 rounded-lg bg-sunken px-3 py-2 font-mono text-[11.5px] leading-relaxed break-all">
                      {status?.command ?? "…"}
                    </code>
                    <Button size="sm" variant="secondary" icon={copied ? <Check className="size-3.5" /> : <Copy className="size-3.5" />} onClick={copy}>
                      {copied ? t("common.copied") : t("common.copy")}
                    </Button>
                  </div>
                  <p className="text-xs leading-relaxed text-fg-subtle">{t("link.askEachTime")}</p>
                </Section>

                <Section title={t("link.share")} hint={t("link.shareHint")} data-link-connections>
                  {status && status.connections.length === 0 ? (
                    <p className="text-xs text-fg-subtle">{t("link.noConnections")}</p>
                  ) : (
                    <ul className="flex flex-col">
                      {status?.connections.map((c) => (
                        <ConnectionRow key={c.id} connection={c} />
                      ))}
                    </ul>
                  )}
                  {rows && (
                    <div data-link-rows-warning className="flex gap-2 rounded-lg bg-warn-soft px-3 py-2 text-xs leading-relaxed text-warn">
                      <ShieldAlert className="mt-0.5 size-3.5 shrink-0" />
                      <span>{t("link.rowsWarning")}</span>
                    </div>
                  )}
                </Section>

                <Section title={t("link.folders")} hint={t("link.foldersHint")} data-link-folders>
                  {status && status.folders.length + status.asking.length + status.declined.length === 0 ? (
                    <p className="text-xs text-fg-subtle">{t("link.noFolders")}</p>
                  ) : (
                    <ul className="flex flex-col gap-1">
                      {status?.asking.map((a) => (
                        <li key={`asking:${a.folder}`} data-link-folder={a.folder} data-link-folder-state="asking" className="flex items-center gap-2 text-xs">
                          <span className="rounded bg-accent-soft px-1.5 py-0.5 text-[10px] font-bold text-accent-text">{t("link.folderAsking")}</span>
                          <span className="min-w-0 flex-1 truncate font-mono" title={a.folder}>
                            {a.folder}
                          </span>
                          <Button size="sm" variant="ghost" onClick={() => apply(() => ipc.linkDeclineFolder(a.folder))}>
                            {t("link.notNow")}
                          </Button>
                          <Button size="sm" variant="primary" onClick={() => apply(() => ipc.linkAllowFolder(a.folder))}>
                            {t("link.allow")}
                          </Button>
                        </li>
                      ))}
                      {status?.folders.map((folder) => (
                        <li key={`allowed:${folder}`} data-link-folder={folder} data-link-folder-state="allowed" className="flex items-center gap-2 text-xs">
                          <FolderCheck className="size-3.5 shrink-0 text-ok" />
                          <span className="min-w-0 flex-1 truncate font-mono" title={folder}>
                            {folder}
                          </span>
                          <IconButton label={t("link.forget", { folder: folderName(folder) })} onClick={() => apply(() => ipc.linkForgetFolder(folder))}>
                            <Trash2 className="size-3.5" />
                          </IconButton>
                        </li>
                      ))}
                      {status?.declined.map((folder) => (
                        <li key={`declined:${folder}`} data-link-folder={folder} data-link-folder-state="declined" className="flex items-center gap-2 text-xs text-fg-muted">
                          <span className="rounded bg-sunken px-1.5 py-0.5 text-[10px] font-bold">{t("link.folderDeclined")}</span>
                          <span className="min-w-0 flex-1 truncate font-mono" title={folder}>
                            {folder}
                          </span>
                          <Button size="sm" variant="ghost" onClick={() => apply(() => ipc.linkAllowFolder(folder))}>
                            {t("link.allow")}
                          </Button>
                        </li>
                      ))}
                    </ul>
                  )}
                </Section>

                <Section title={t("link.calls")} hint={t("link.callsHint")} data-link-calls>
                  {calls === null || calls.length === 0 ? (
                    <p className="text-xs text-fg-subtle">{t("link.noCalls")}</p>
                  ) : (
                    <>
                      <ul className="flex flex-col">
                        {calls.map((call) => (
                          <CallRow key={call.id} call={call} />
                        ))}
                      </ul>
                      <div className="flex justify-end">
                        <Button size="sm" variant="ghost" icon={<Trash2 className="size-3.5" />} onClick={() => apply(() => ipc.linkClearCalls())}>
                          {t("link.clearCalls")}
                        </Button>
                      </div>
                    </>
                  )}
                </Section>
              </>
            )}
          </div>
        </Dialog.Content>
      </Dialog.Portal>
    </Dialog.Root>
  );
}
