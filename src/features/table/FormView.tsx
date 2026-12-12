import { ChevronDown, ChevronUp, KeyRound, Maximize2 } from "lucide-react";
import { type KeyboardEvent, useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";

import { IconButton } from "../../components/ui/primitives";
import { cn } from "../../lib/cn";
import type { ColumnMeta, RowPage } from "../../lib/types";
import type { Selection } from "./DataGrid";
import { blocker, type Cell, cellValue, isEdited, isInserted, isTruncated, type Pending, rowCount, setCells, typedValue } from "./pending";

interface Props {
  page: RowPage;
  pending: Pending;
  editable: boolean;
  onChange: (next: Pending) => void;
  selection: Selection | null;
  onSelect: (selection: Selection | null) => void;
  onInspect: (cell: Cell) => void;
}

/**
 * One row at a time, as a form: every column with its name and type, the value in a field.
 * It works on the same staged edits and selection as the grid, so a row can be read here and
 * its neighbours in the grid, and Save, Discard and Undo are the table's own. A value cut for
 * preview opens whole in the cell dialog, as in the grid.
 */
export function FormView({ page, pending, editable, onChange, selection, onSelect, onInspect }: Props) {
  const { t } = useTranslation();
  const count = rowCount(page, pending);
  const r = Math.min(Math.max(selection?.focus.r ?? 0, 0), Math.max(count - 1, 0));
  const c = selection?.focus.c ?? 0;
  const go = (row: number) => {
    if (row < 0 || row >= count) return;
    onSelect({ anchor: { r: row, c }, focus: { r: row, c } });
  };
  const root = useRef<HTMLDivElement>(null);
  const onKeyDown = (e: KeyboardEvent) => {
    // ⌥↑ / ⌥↓ move between rows from anywhere in the form, fields included.
    if (!e.altKey || (e.key !== "ArrowUp" && e.key !== "ArrowDown")) return;
    e.preventDefault();
    // What is being typed is staged first (a field is staged when it loses focus), and the
    // same column's field has the keyboard on the next row: the fields are new there.
    const typing = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    const column = typing?.getAttribute("data-form-field");
    typing?.blur();
    go(e.key === "ArrowUp" ? r - 1 : r + 1);
    if (column) {
      requestAnimationFrame(() => root.current?.querySelector<HTMLElement>(`[data-form-field="${CSS.escape(column)}"]`)?.focus());
    }
  };

  if (count === 0) return null;
  const inserted = isInserted(page, r);
  const deleted = !!pending.deletes[r];
  const edited = page.columns.some((_, col) => isEdited(pending, r, col));

  return (
    <div ref={root} data-form-view className="flex h-full flex-col" onKeyDown={onKeyDown}>
      <div className="flex h-10 shrink-0 items-center gap-2 border-b border-border px-4">
        <IconButton label={`${t("form.previous")} (⌥↑)`} disabled={r === 0} onClick={() => go(r - 1)}>
          <ChevronUp className="size-4" />
        </IconButton>
        <IconButton label={`${t("form.next")} (⌥↓)`} disabled={r >= count - 1} onClick={() => go(r + 1)}>
          <ChevronDown className="size-4" />
        </IconButton>
        <span data-form-position className="text-[13px] font-medium tabular-nums">
          {t("form.position", { row: r + 1, count })}
        </span>
        {inserted && <span className="rounded bg-ok-soft px-1.5 py-0.5 text-[11px] font-semibold text-ok">{t("form.new")}</span>}
        {deleted && <span className="rounded bg-danger-soft px-1.5 py-0.5 text-[11px] font-semibold text-danger">{t("form.deleted")}</span>}
        {edited && !deleted && <span className="rounded bg-accent-soft px-1.5 py-0.5 text-[11px] font-semibold text-accent-text">{t("form.edited")}</span>}
      </div>
      <div className="min-h-0 flex-1 overflow-auto px-4 py-3">
        <div className={cn("mx-auto grid max-w-3xl grid-cols-[minmax(8rem,14rem)_1fr] gap-x-4 gap-y-2", deleted && "opacity-55")}>
          {page.columns.map((col, i) => (
            <Field
              key={`${r}:${col.name}`}
              col={col}
              value={cellValue(page, pending, r, i)}
              changed={isEdited(pending, r, i)}
              inserted={inserted}
              reason={editable ? blocker(page, pending, r, i) : "readonly"}
              cut={!inserted && !isEdited(pending, r, i) && isTruncated(page, r, i)}
              onFocus={() => onSelect({ anchor: { r, c: i }, focus: { r, c: i } })}
              onCommit={(text) => onChange(setCells(page, pending, [{ r, c: i, value: typedValue(col, text) }]).pending)}
              onSetNull={() => onChange(setCells(page, pending, [{ r, c: i, value: null }]).pending)}
              onInspect={() => onInspect({ r, c: i })}
            />
          ))}
        </div>
      </div>
    </div>
  );
}

interface FieldProps {
  col: ColumnMeta;
  value: string | null | undefined;
  changed: boolean;
  inserted: boolean;
  /** Why the field cannot be edited, or `null` when it can. */
  reason: string | null;
  /** The value was cut for preview: it is read and edited in the cell dialog. */
  cut: boolean;
  onFocus: () => void;
  onCommit: (text: string) => void;
  onSetNull: () => void;
  onInspect: () => void;
}

function Field({ col, value, changed, inserted, reason, cut, onFocus, onCommit, onSetNull, onInspect }: FieldProps) {
  const { t } = useTranslation();
  const text = value ?? "";
  const [draft, setDraft] = useState(text);
  const ref = useRef<HTMLTextAreaElement & HTMLInputElement>(null);
  // Escape gives the typing up: the blur it causes must not stage it.
  const cancelled = useRef(false);
  // A change from elsewhere (undo, the grid, a dialog) shows here unless the field is being typed in.
  useEffect(() => {
    if (document.activeElement !== ref.current) setDraft(text);
  }, [text]);
  const multiline = col.kind === "text" || col.kind === "json" ? text.includes("\n") || text.length > 80 : false;
  const readOnly = reason !== null || cut;
  const finish = () => {
    if (cancelled.current) {
      cancelled.current = false;
      return;
    }
    if (readOnly || draft === text) return;
    onCommit(draft);
  };
  const placeholder = value === null ? "NULL" : value === undefined && inserted ? t("form.default") : "";
  const common = {
    ref,
    "data-form-field": col.name,
    "aria-label": col.name,
    value: draft,
    readOnly,
    placeholder,
    spellCheck: false,
    onFocus,
    onChange: (e: { target: { value: string } }) => setDraft(e.target.value),
    onBlur: finish,
    onKeyDown: (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        cancelled.current = true;
        setDraft(text);
        (e.target as HTMLElement).blur();
      } else if (e.key === "Enter" && (!multiline || e.metaKey)) {
        e.preventDefault();
        finish();
      } else if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "s" && !readOnly && draft !== text) {
        // ⌘S saves what is being typed too: staged here, then saved once the table has it.
        e.preventDefault();
        finish();
        setTimeout(() => window.dispatchEvent(new globalThis.KeyboardEvent("keydown", { key: "s", metaKey: e.metaKey, ctrlKey: e.ctrlKey })));
      }
    },
    title: reason && reason !== "readonly" ? t(`table.notEditable.${reason}`) : undefined,
    className: cn(
      "w-full min-w-0 rounded-lg border px-2.5 py-1.5 font-mono text-xs leading-5 outline-none placeholder:italic placeholder:text-fg-subtle",
      "focus:border-accent focus:ring-3 focus:ring-accent-soft",
      changed ? "border-accent bg-accent-soft/40" : "border-border-strong bg-surface",
      readOnly && "border-border bg-sunken text-fg-muted",
    ),
  };
  return (
    <>
      <div className="flex min-w-0 flex-col pt-1.5">
        <span className="flex min-w-0 items-center gap-1.5 text-[13px] font-medium">
          {col.primaryKey && <KeyRound aria-label={t("table.primaryKey")} className="size-3 shrink-0 text-accent-text" />}
          <span className="truncate">{col.name}</span>
        </span>
        <span className="truncate font-mono text-[11px] text-fg-subtle">
          {col.dataType}
          {col.generated ? ` · ${t("table.generated")}` : ""}
          {!col.nullable ? " · NOT NULL" : ""}
        </span>
      </div>
      <div className="flex min-w-0 items-start gap-1.5">
        {multiline ? <textarea {...common} rows={Math.min(8, Math.max(3, text.split("\n").length))} /> : <input {...common} />}
        {cut && (
          <IconButton label={t("form.whole")} onClick={onInspect}>
            <Maximize2 className="size-3.5" />
          </IconButton>
        )}
        {!readOnly && col.nullable && value !== null && (
          <button
            type="button"
            data-form-null={col.name}
            onClick={onSetNull}
            className="h-[30px] shrink-0 rounded-lg px-2 font-mono text-[11px] text-fg-subtle hover:bg-sunken hover:text-fg"
          >
            NULL
          </button>
        )}
      </div>
    </>
  );
}
