import { ArrowRight, Copy, Eye, FileCode2, KeyRound, Layers, SquareFunction, Table2, TerminalSquare, Zap } from "lucide-react";
import { type ReactNode, useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { toast } from "sonner";

import { Button, Spinner } from "../../components/ui/primitives";
import { clipboard } from "../../lib/clipboard";
import { cn } from "../../lib/cn";
import { errorMessage, ipc } from "../../lib/ipc";
import type { DependencyKind, ObjectKind, RowPage, TableDefinition, TableInfo, TableLink, TableRef } from "../../lib/types";
import { useWorkspace } from "../../stores/workspace";

interface Props {
  page: RowPage;
  connectionId: string;
  table: TableRef;
  objectKind: ObjectKind;
}

/**
 * The "Structure" view of a table tab: its columns, then what the server keeps about it, its
 * foreign keys both ways, what uses it and what it uses, its triggers, and its definition.
 * Nothing here changes anything; a related table or view opens in its own tab.
 */
export function StructureView({ page, connectionId, table, objectKind }: Props) {
  const { t } = useTranslation();
  const [info, setInfo] = useState<TableInfo | null>(null);
  const [infoError, setInfoError] = useState<string | null>(null);
  const [definition, setDefinition] = useState<TableDefinition | null>(null);
  const [definitionError, setDefinitionError] = useState<string | null>(null);
  const key = JSON.stringify([connectionId, table, objectKind]);

  useEffect(() => {
    let stale = false;
    setInfo(null);
    setInfoError(null);
    setDefinition(null);
    setDefinitionError(null);
    ipc
      .tableInfo(connectionId, table, objectKind)
      .then((i) => !stale && setInfo(i))
      .catch((e: unknown) => !stale && setInfoError(errorMessage(e)));
    ipc
      .tableDefinition(connectionId, table, objectKind)
      .then((d) => !stale && setDefinition(d))
      .catch((e: unknown) => !stale && setDefinitionError(errorMessage(e)));
    return () => {
      stale = true;
    };
    // The key stands for the three: the objects themselves change identity on every render.
  }, [key]);

  const open = (target: TableRef, kind: ObjectKind) => useWorkspace.getState().openTable(connectionId, target, kind);

  return (
    <div className="h-full overflow-auto" data-structure-view>
      <Columns page={page} />
      <div className="flex flex-col gap-6 px-4 pt-5 pb-8">
        {infoError ? (
          <p data-info-error className="text-xs text-danger">
            {infoError}
          </p>
        ) : !info ? (
          <div className="flex items-center gap-2 text-xs text-fg-muted">
            <Spinner className="size-3.5" /> {t("common.loading")}
          </div>
        ) : (
          <>
            <Facts info={info} />
            <Section id="references" title={t("info.references")} count={info.references.length} empty={t("info.noReferences")}>
              {info.references.map((l) => (
                <LinkRow key={l.name} link={l} direction="out" here={table.name} onOpen={(r) => open(r, "table")} />
              ))}
            </Section>
            <Section id="referenced-by" title={t("info.referencedBy")} count={info.referencedBy.length} empty={t("info.noReferencedBy")}>
              {info.referencedBy.map((l) => (
                <LinkRow key={`${l.table.schema}.${l.table.name}.${l.name}`} link={l} direction="in" here={table.name} onOpen={(r) => open(r, "table")} />
              ))}
            </Section>
            {objectKind !== "table" && (
              <Section id="uses" title={t("info.uses")} count={info.uses.length} empty={t("info.noUses")} note={dependencyNote(info, t)}>
                <Dependencies items={info.uses} here={table} onOpen={open} />
              </Section>
            )}
            <Section id="used-by" title={t("info.usedBy")} count={info.usedBy.length} empty={t("info.noUsedBy")} note={dependencyNote(info, t)}>
              <Dependencies items={info.usedBy} here={table} onOpen={open} />
            </Section>
            <Section id="triggers" title={t("info.triggers")} count={info.triggers.length} empty={t("info.noTriggers")}>
              {info.triggers.map((tr) => (
                <div key={tr.name} data-info-item className="flex min-w-0 items-center gap-2 py-1 text-[13px]">
                  <Zap className="size-3.5 shrink-0 text-fg-subtle" />
                  <span className="truncate font-medium">{tr.name}</span>
                  <span className="shrink-0 rounded bg-sunken px-1.5 py-0.5 font-mono text-[11px] text-fg-muted">
                    {tr.timing} {tr.events}
                  </span>
                </div>
              ))}
            </Section>
          </>
        )}
        <DefinitionSection connectionId={connectionId} database={table.database} definition={definition} error={definitionError} />
      </div>
    </div>
  );
}

function dependencyNote(info: TableInfo, t: (key: string) => string): string | undefined {
  if (!info.exact) return t("info.readFromText");
  if (info.limited) return t("info.limited");
  return undefined;
}

function Section({ id, title, count, empty, note, children }: { id: string; title: string; count: number; empty: string; note?: string; children: ReactNode }) {
  return (
    <section data-info-section={id} aria-label={title}>
      <h3 className="flex items-baseline gap-2 border-b border-border pb-1.5 text-xs font-semibold tracking-wide text-fg-muted uppercase">
        {title}
        <span className="text-[11px] font-normal text-fg-subtle tabular-nums">{count}</span>
      </h3>
      {note && <p className="mt-1.5 text-xs leading-relaxed text-fg-subtle">{note}</p>}
      <div className="mt-1.5">{count === 0 ? <p className="py-1 text-xs text-fg-subtle">{empty}</p> : children}</div>
    </section>
  );
}

/** One foreign key: the columns of the table that refers, and what they refer to. */
function LinkRow({ link, direction, here, onOpen }: { link: TableLink; direction: "out" | "in"; here: string; onOpen: (table: TableRef) => void }) {
  const { t } = useTranslation();
  const other = (
    <button
      type="button"
      data-info-open={link.table.name}
      onClick={() => onOpen(link.table)}
      title={t("info.open", { name: link.table.name })}
      className="truncate font-medium text-accent-text underline-offset-2 hover:underline"
    >
      {link.table.schema ? `${link.table.schema}.${link.table.name}` : link.table.name}
    </button>
  );
  const mine = <span className="truncate font-medium">{here}</span>;
  const refColumns = link.refColumns.length > 0 ? link.refColumns.join(", ") : t("info.primaryKey");
  const actions = [
    link.onDelete && link.onDelete !== "NO ACTION" ? `ON DELETE ${link.onDelete}` : null,
    link.onUpdate && link.onUpdate !== "NO ACTION" ? `ON UPDATE ${link.onUpdate}` : null,
  ].filter(Boolean);
  return (
    <div data-info-item className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-0.5 py-1 text-[13px]">
      <KeyRound className="size-3.5 shrink-0 text-fg-subtle" />
      {direction === "out" ? mine : other}
      <span className="font-mono text-xs text-fg-muted">({link.columns.join(", ")})</span>
      <ArrowRight aria-hidden className="size-3.5 shrink-0 text-fg-subtle" />
      {direction === "out" ? other : mine}
      <span className="font-mono text-xs text-fg-muted">({refColumns})</span>
      <span className="text-xs text-fg-subtle">{link.name}</span>
      {actions.map((a) => (
        <span key={a} className="rounded bg-sunken px-1.5 py-0.5 font-mono text-[11px] text-fg-muted">
          {a}
        </span>
      ))}
    </div>
  );
}

const KIND_ICON: Record<DependencyKind, typeof Table2> = {
  table: Table2,
  view: Eye,
  matview: Layers,
  procedure: TerminalSquare,
  function: SquareFunction,
  trigger: Zap,
  other: FileCode2,
};

function Dependencies({ items, here, onOpen }: { items: TableInfo["usedBy"]; here: TableRef; onOpen: (table: TableRef, kind: ObjectKind) => void }) {
  const { t } = useTranslation();
  return (
    <div className="flex flex-wrap gap-1.5">
      {items.map((d) => {
        const Icon = KIND_ICON[d.kind];
        const openable = d.kind === "table" || d.kind === "view" || d.kind === "matview";
        // Another schema or database is named in full.
        const name = [d.table.database !== here.database ? d.table.database : null, d.table.schema !== here.schema ? d.table.schema : null, d.table.name]
          .filter(Boolean)
          .join(".");
        const body = (
          <>
            <Icon className="size-3.5 shrink-0 text-fg-subtle" />
            <span className="truncate">{name}</span>
            <span className="text-[11px] text-fg-subtle">{t(`info.kind.${d.kind}`)}</span>
          </>
        );
        const chip = "flex max-w-full min-w-0 items-center gap-1.5 rounded-lg border border-border px-2 py-1 text-[13px]";
        return openable ? (
          <button
            key={`${d.kind}:${name}`}
            type="button"
            data-info-item
            data-info-open={d.table.name}
            title={t("info.open", { name: d.table.name })}
            onClick={() => onOpen(d.table, d.kind as ObjectKind)}
            className={cn(chip, "hover:border-accent hover:bg-accent-soft")}
          >
            {body}
          </button>
        ) : (
          <span key={`${d.kind}:${name}`} data-info-item className={chip}>
            {body}
          </span>
        );
      })}
    </div>
  );
}

function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  const units = ["KB", "MB", "GB", "TB"];
  let value = bytes / 1024;
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit++;
  }
  return `${value >= 100 ? value.toFixed(0) : value.toFixed(1)} ${units[unit]}`;
}

function Facts({ info }: { info: TableInfo }) {
  const { t } = useTranslation();
  const f = info.facts;
  const rows: [string, ReactNode][] = [];
  if (f.comment) rows.push([t("info.comment"), <span className="break-words whitespace-pre-wrap">{f.comment}</span>]);
  if (f.engine) rows.push([t("info.engine"), f.engine]);
  if (f.collation) rows.push([t("info.collation"), f.collation]);
  if (f.owner) rows.push([t("info.owner"), f.owner]);
  if (f.totalBytes !== null)
    rows.push([
      t("info.size"),
      f.dataBytes !== null && f.indexBytes !== null
        ? t("info.sizes", { total: formatBytes(f.totalBytes), data: formatBytes(f.dataBytes), indexes: formatBytes(f.indexBytes) })
        : formatBytes(f.totalBytes),
    ]);
  if (f.nextId) rows.push([t("info.nextId"), f.nextId]);
  if (f.created) rows.push([t("info.created"), f.created]);
  if (f.updated) rows.push([t("info.updated"), f.updated]);
  if (rows.length === 0) return null;
  return (
    <section data-info-section="facts" aria-label={t("info.facts")}>
      <h3 className="border-b border-border pb-1.5 text-xs font-semibold tracking-wide text-fg-muted uppercase">{t("info.facts")}</h3>
      <dl className="mt-1.5 grid grid-cols-[max-content_1fr] gap-x-6 gap-y-1 text-[13px]">
        {rows.map(([label, value]) => (
          <div key={label} data-info-fact={label} className="contents">
            <dt className="text-fg-muted">{label}</dt>
            <dd className="min-w-0 font-mono text-xs leading-5">{value}</dd>
          </div>
        ))}
      </dl>
    </section>
  );
}

function DefinitionSection({ connectionId, database, definition, error }: { connectionId: string; database: string; definition: TableDefinition | null; error: string | null }) {
  const { t } = useTranslation();
  const copy = () =>
    definition &&
    void clipboard
      .write(definition.sql)
      .then(() => toast.success(t("common.copied")))
      .catch((e: unknown) => toast.error(errorMessage(e)));
  return (
    <section data-info-section="definition" aria-label={t("info.definition")}>
      <h3 className="flex items-center gap-2 border-b border-border pb-1.5 text-xs font-semibold tracking-wide text-fg-muted uppercase">
        <span className="flex-1">{t("info.definition")}</span>
        <Button size="sm" variant="ghost" icon={<Copy className="size-3.5" />} disabled={!definition} onClick={copy}>
          {t("common.copy")}
        </Button>
        <Button
          size="sm"
          variant="ghost"
          icon={<TerminalSquare className="size-3.5" />}
          disabled={!definition}
          onClick={() => definition && useWorkspace.getState().openSql(connectionId, database, definition.sql)}
        >
          {t("schema.openInQueryTab")}
        </Button>
      </h3>
      {error ? (
        <p className="mt-2 text-xs text-danger">{error}</p>
      ) : !definition ? (
        <div className="mt-2 flex items-center gap-2 text-xs text-fg-muted">
          <Spinner className="size-3.5" /> {t("common.loading")}
        </div>
      ) : (
        <>
          <pre data-selectable data-info-definition className="mt-2 max-h-96 overflow-auto rounded-lg border border-border bg-sunken px-3 py-2.5 font-mono text-xs leading-relaxed whitespace-pre">
            {definition.sql}
          </pre>
          <p className="mt-1.5 text-xs leading-relaxed text-fg-subtle">{t(`schema.definitionFrom.${definition.source}`)}</p>
        </>
      )}
    </section>
  );
}

/** The columns, as the page describes them. */
function Columns({ page }: { page: RowPage }) {
  const { t } = useTranslation();
  const th = "sticky top-0 z-10 border-b border-border bg-sunken px-3 py-2 text-left text-xs font-semibold";
  const td = "border-b border-border px-3 py-1.5 align-top";
  return (
    <table className="w-full border-separate border-spacing-0 text-[13px]">
      <thead>
        <tr>
          <th className={cn(th, "w-10 text-right text-fg-subtle")}>#</th>
          <th className={th}>{t("table.column")}</th>
          <th className={th}>{t("table.type")}</th>
          <th className={th}>{t("table.nullable")}</th>
          <th className={th}>{t("table.default")}</th>
          <th className={th}>{t("table.key")}</th>
        </tr>
      </thead>
      <tbody data-selectable>
        {page.columns.map((c, i) => (
          <tr key={c.name} className="hover:bg-sunken/70">
            <td className={cn(td, "text-right font-mono text-[11px] text-fg-subtle")}>{i + 1}</td>
            <td className={cn(td, "font-medium")}>{c.name}</td>
            <td className={cn(td, "font-mono text-xs text-fg-muted")}>{c.dataType}</td>
            <td className={cn(td, c.nullable ? "text-fg-muted" : "font-medium")}>{c.nullable ? t("table.yes") : t("table.no")}</td>
            <td className={cn(td, "max-w-80 font-mono text-xs break-words text-fg-muted")}>
              {c.default ?? <span className="text-fg-subtle italic">{c.generated ? t("table.generated") : "—"}</span>}
            </td>
            <td className={td}>
              {c.primaryKey && (
                <span className="inline-flex items-center gap-1 rounded bg-accent-soft px-1.5 py-0.5 text-[11px] font-semibold text-accent-text">
                  <KeyRound className="size-3" /> {t("table.primaryKey")}
                </span>
              )}
            </td>
          </tr>
        ))}
      </tbody>
    </table>
  );
}
