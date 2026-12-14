import { useVirtualizer } from "@tanstack/react-virtual";
import {
  ArrowDown,
  ArrowLeft,
  ArrowRight,
  ArrowUp,
  Binary,
  Braces,
  Calendar,
  CircleDot,
  CircleSlash,
  ClipboardPaste,
  Columns3,
  Copy,
  Eye,
  EyeOff,
  Funnel,
  FunnelX,
  ListFilter,
  Hash,
  KeyRound,
  Lock,
  Maximize2,
  Plus,
  RotateCcw,
  ToggleLeft,
  Trash2,
  Type,
} from "lucide-react";
import { ContextMenu, Popover } from "radix-ui";
import { type KeyboardEvent, type PointerEvent, useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { toast } from "sonner";

import { Button, IconButton, Input, menuContentClass, menuDangerClass, menuItemClass, menuSeparatorClass, Tooltip } from "../../components/ui/primitives";
import { clipboard, parseClipboardTable, toClipboardTable } from "../../lib/clipboard";
import { cn } from "../../lib/cn";
import { errorMessage } from "../../lib/ipc";
import type { ColumnMeta, RowFilter, RowPage, SortSpec, ValueKind } from "../../lib/types";
import {
  type ColumnLayout,
  defaultLayout,
  hideColumn,
  isDefaultLayout,
  layoutFor,
  nearestShown,
  placeColumn,
  positions,
  showAll,
  showColumn,
  shownColumns,
  stepColumn,
  stepShown,
} from "./columns";
import { cellExclusion, cellFilter, cellsFilter } from "./filter";
import {
  addRows,
  blocker,
  type Cell,
  cellValue,
  clearedValue,
  isEdited,
  isInserted,
  isTruncated,
  pasteMatrix,
  type Pending,
  rowCount,
  setCells,
  setDeleted,
  typedValue,
} from "./pending";
import { cellsOf, copyBlock, rowsOf, type ScreenRange } from "./ranges";
import { nextSort } from "./sort";

const ROW_HEIGHT = 30;
const HEADER_HEIGHT = 34;
const GUTTER = 56;
const MIN_WIDTH = 64;
/** Values longer than this are edited in the cell dialog, not in the cell. */
const LONG_VALUE = 1000;
/** ⌘-click adds a range on a Mac; Ctrl-click elsewhere (on a Mac it is a right-click). */
const IS_MAC = typeof navigator !== "undefined" && /Mac/.test(navigator.userAgent);
const addsRange = (e: { metaKey: boolean; ctrlKey: boolean }) => (IS_MAC ? e.metaKey : e.ctrlKey);

const KIND_ICON: Record<ValueKind, typeof Hash> = {
  number: Hash,
  text: Type,
  bool: ToggleLeft,
  temporal: Calendar,
  binary: Binary,
  json: Braces,
  other: CircleDot,
};

/** Cells by their column's index in the page, wherever the column is shown. */
export interface Selection {
  /** The range being made or extended (Shift, a drag): the keyboard and the form follow it. */
  anchor: Cell;
  focus: Cell;
  /** Ranges selected before it with ⌘-click, oldest first. */
  more?: { anchor: Cell; focus: Cell }[];
}

/** Every row the selection covers, its ⌘-clicked ranges included, each once and in order. */
export function selectedRowsOf(s: Selection | null): number[] {
  if (!s) return [];
  return rowsOf([s, ...(s.more ?? [])].map((x) => ({ top: Math.min(x.anchor.r, x.focus.r), bottom: Math.max(x.anchor.r, x.focus.r) })));
}

export interface Range {
  top: number;
  bottom: number;
  left: number;
  right: number;
}

/**
 * The rows a selection covers, and the page indexes of its two end columns. With columns
 * hidden or moved the columns between those two on screen are not a range of indexes:
 * only the grid knows them.
 */
export function rangeOf(s: Selection): Range {
  return {
    top: Math.min(s.anchor.r, s.focus.r),
    bottom: Math.max(s.anchor.r, s.focus.r),
    left: Math.min(s.anchor.c, s.focus.c),
    right: Math.max(s.anchor.c, s.focus.c),
  };
}

/** Width from the header and a sample of values, so most columns fit without dragging. */
function initialWidths(page: RowPage): number[] {
  return page.columns.map((col, c) => {
    let chars = col.name.length + 5;
    for (const row of page.rows.slice(0, 60)) chars = Math.max(chars, Math.min(row[c]?.length ?? 4, 44));
    return Math.round(Math.min(380, Math.max(84, chars * 7.4 + 26)));
  });
}

interface Props {
  page: RowPage;
  sort: SortSpec | null;
  /** Omit for grids that cannot be re-sorted on the server (query results). */
  onSort?: (sort: SortSpec | null) => void;
  /** Sorting reloads the page, which is not allowed while edits are pending. */
  sortDisabled: boolean;
  /** Names of the columns the page is filtered on; their headers say so. */
  filtered?: string[];
  /** "Filter by this value" on a cell. Follows `sortDisabled`: it reloads the page too. */
  onFilter?: (filter: RowFilter) => void;
  /** Changes with every page loaded from the server (not when a loaded page is amended). */
  loadId?: number;
  /** Show one cell whole, in a dialog: a long or multi-line value, or one cut for preview. */
  onInspect?: (cell: Cell) => void;
  /** `false` renders a plain read-only grid. */
  editable: boolean;
  pending: Pending;
  onChange: (next: Pending) => void;
  selection: Selection | null;
  onSelect: (selection: Selection | null) => void;
  onUndo: () => void;
  onRedo: () => void;
  onSave: () => void;
  /**
   * Which columns are shown, in what order. Give both to keep the layout above the grid
   * (a table's tab keeps it while the form or the structure is shown); omit both to keep
   * it in the grid (query results).
   */
  layout?: ColumnLayout | null;
  onLayout?: (layout: ColumnLayout) => void;
}

interface Editing extends Cell {
  text: string;
  /** What the editor opened with; an untouched editor changes nothing. */
  initial: string;
}

export function DataGrid(props: Props) {
  const { page, sort, onSort, sortDisabled, filtered, onFilter, loadId, onInspect, editable, pending, onChange, selection, onSelect } = props;
  const { t } = useTranslation();
  const scrollRef = useRef<HTMLDivElement>(null);
  const dragging = useRef(false);
  const signature = page.columns.map((c) => c.name).join("\u0000");
  const [widths, setWidths] = useState(() => initialWidths(page));
  const [editing, setEditing] = useState<Editing | null>(null);
  const [ownLayout, setOwnLayout] = useState<ColumnLayout | null>(null);
  // The column whose header was right-clicked: the menu is about it, not about the cells.
  const [menuColumn, setMenuColumn] = useState<number | null>(null);
  const [chooserOpen, setChooserOpen] = useState(false);
  // A header being dragged, and where it would land (a position on screen).
  const [drag, setDrag] = useState<{ c: number; to: number } | null>(null);
  const dragged = useRef(false);

  const layout = layoutFor(props.onLayout ? props.layout : ownLayout, page.columns);
  const changeLayout = (next: ColumnLayout) => (props.onLayout ?? setOwnLayout)(next);
  const layoutKey = `${layout.signature}|${layout.order.join()}|${layout.hidden.join()}`;
  // Columns by their place on screen (`view[d]` is a page index) and back (`pos[c]`, -1 hidden).
  // Everything below works on screen positions and hands page indexes to the owner.
  // eslint-disable-next-line react-hooks/exhaustive-deps
  const view = useMemo(() => shownColumns(layout), [layoutKey]);
  // eslint-disable-next-line react-hooks/exhaustive-deps
  const pos = useMemo(() => positions(layout), [layoutKey]);
  const shown = view.length;

  const rows = rowCount(page, pending);

  // New table shape: recompute widths. Paging or sorting the same table keeps the user's widths.
  useEffect(() => {
    setWidths(initialWidths(page));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [signature]);

  // A new page of rows: scroll back to the top (the owner resets selection and edits).
  useEffect(() => {
    setEditing(null);
    scrollRef.current?.scrollTo({ top: 0 });
    // With a `loadId`, a page that only learned a cell's whole value keeps its scroll position.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [loadId ?? page]);

  useEffect(() => {
    const stop = () => (dragging.current = false);
    window.addEventListener("mouseup", stop);
    return () => window.removeEventListener("mouseup", stop);
  }, []);

  // A column hidden or moved: a selection on a hidden column moves to the nearest one shown.
  useEffect(() => {
    if (!selection) return;
    const { anchor, focus, more } = selection;
    const hidden = (x: { anchor: Cell; focus: Cell }) => layout.hidden.includes(x.anchor.c) || layout.hidden.includes(x.focus.c);
    if (!hidden(selection) && !more?.some(hidden)) return;
    // The ⌘-clicked ranges on a hidden column are let go; the one being made moves over.
    const kept = more?.filter((x) => !hidden(x));
    onSelect({
      anchor: { r: anchor.r, c: nearestShown(layout, anchor.c) },
      focus: { r: focus.r, c: nearestShown(layout, focus.c) },
      ...(kept?.length ? { more: kept } : {}),
    });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [layoutKey]);

  const width = (c: number) => widths[c] ?? MIN_WIDTH;
  const lefts = useMemo(() => {
    let x = GUTTER;
    return view.map((c) => {
      const left = x;
      x += widths[c] ?? MIN_WIDTH;
      return left;
    });
  }, [widths, view]);
  const totalWidth = GUTTER + view.reduce((a, c) => a + (widths[c] ?? MIN_WIDTH), 0);

  const virtualizer = useVirtualizer({
    count: rows,
    getScrollElement: () => scrollRef.current,
    estimateSize: () => ROW_HEIGHT,
    overscan: 12,
    scrollPaddingStart: HEADER_HEIGHT,
  });

  // Keep the focused cell in view, however the selection moved.
  const focus = selection?.focus;
  useEffect(() => {
    if (!focus || dragging.current) return;
    virtualizer.scrollToIndex(focus.r);
    const el = scrollRef.current;
    const d = pos[focus.c] ?? -1;
    if (!el || d < 0) return;
    const left = lefts[d] ?? 0;
    const right = left + width(focus.c);
    if (left - GUTTER < el.scrollLeft) el.scrollLeft = left - GUTTER;
    else if (right > el.scrollLeft + el.clientWidth) el.scrollLeft = right - el.clientWidth;
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [focus?.r, focus?.c]);

  // The selection on screen: rows, and the positions (not page indexes) of its columns.
  const onScreen = (s: { anchor: Cell; focus: Cell }): Range | null => {
    const a = pos[s.anchor.c] ?? -1;
    const f = pos[s.focus.c] ?? -1;
    if (a < 0 || f < 0) return null; // on a column just hidden, until the effect above moves it
    const span = rangeOf(s);
    return { top: span.top, bottom: span.bottom, left: Math.min(a, f), right: Math.max(a, f) };
  };
  /** The range being made; `ranges` has it last, after the ⌘-clicked ones. */
  const range = selection ? onScreen(selection) : null;
  const ranges: ScreenRange[] = selection ? [...(selection.more ?? []), selection].map(onScreen).filter((x): x is Range => x !== null) : [];
  const several = ranges.length > 1;
  const selectedRows = rowsOf(ranges);
  const allSelectedDeleted = selectedRows.length > 0 && selectedRows.every((r) => pending.deletes[r]);
  const oneCellAny: Cell | null =
    range && !several && range.top === range.bottom && range.left === range.right ? { r: range.top, c: view[range.left]! } : null;
  // One stored cell, as the server sent it: the only thing "filter by this value" can mean.
  const oneCell = oneCellAny && !isInserted(page, oneCellAny.r) ? oneCellAny : null;
  const filterForCell =
    oneCell && page.columns[oneCell.c]
      ? cellFilter(page.columns[oneCell.c]!, page.rows[oneCell.r]?.[oneCell.c] ?? null, isTruncated(page, oneCell.r, oneCell.c))
      : null;
  const hideForCell =
    oneCell && page.columns[oneCell.c]
      ? cellExclusion(page.columns[oneCell.c]!, page.rows[oneCell.r]?.[oneCell.c] ?? null, isTruncated(page, oneCell.r, oneCell.c))
      : null;
  // Several stored cells of one column, in one range or ⌘-clicked: "show the rows that hold
  // any of these values".
  const oneColumn = ranges.length > 0 && ranges.every((x) => x.left === x.right && x.left === ranges[0]!.left);
  const listC = oneColumn && selectedRows.length > 1 ? view[ranges[0]!.left] : undefined;
  const listColumn = listC === undefined ? undefined : page.columns[listC];
  const listForCells =
    listColumn && listC !== undefined
      ? cellsFilter(
          listColumn,
          selectedRows.filter((r) => !isInserted(page, r)).map((r) => ({ value: page.rows[r]?.[listC] ?? null, truncated: isTruncated(page, r, listC) })),
        )
      : null;

  /** The cell at row `r` and screen position `d`, both kept inside the grid. */
  const cellAt = (r: number, d: number): Cell => ({
    r: Math.min(rows - 1, Math.max(0, r)),
    c: view[Math.min(shown - 1, Math.max(0, d))]!,
  });
  /** The cell `dr` rows and `dd` shown columns away from `cell`. */
  const step = (cell: Cell, dr: number, dd: number): Cell => cellAt(cell.r + dr, (pos[nearestShown(layout, cell.c)] ?? 0) + dd);
  /** Select `cell`, or extend the range being made to it; only extending keeps the ⌘-clicked ranges. */
  const moveTo = (cell: Cell, extend = false) =>
    onSelect(extend && selection ? { ...selection, focus: cell } : { anchor: cell, focus: cell });
  /** Start a new range at `cell` (⌘-click), keeping what was selected. */
  const addRange = (anchor: Cell, focus: Cell = anchor) =>
    onSelect(selection ? { anchor, focus, more: [...(selection.more ?? []), { anchor: selection.anchor, focus: selection.focus }] } : { anchor, focus });

  // ---- editing ---------------------------------------------------------------------

  const startEdit = (cell: Cell, typed?: string) => {
    // A read-only grid has nothing to edit: a double-click shows the cell whole instead.
    if (!editable) return typed === undefined ? onInspect?.(cell) : undefined;
    const reason = blocker(page, pending, cell.r, cell.c);
    const long = (cellValue(page, pending, cell.r, cell.c)?.length ?? 0) > LONG_VALUE;
    // A value cut for preview, or too long for a cell, is read and edited in the dialog.
    if (onInspect && (reason === "truncated" || (reason === null && long))) return onInspect(cell);
    if (reason) {
      toast.info(t(`table.notEditable.${reason}`), { id: "not-editable", duration: 2200 });
      return;
    }
    const initial = cellValue(page, pending, cell.r, cell.c) ?? "";
    setEditing({ ...cell, text: typed ?? initial, initial: typed === undefined ? initial : "\u0000" });
  };

  const finishEdit = (commit: boolean, move?: [number, number]) => {
    const e = editing;
    if (!e) return;
    setEditing(null);
    if (commit && e.text !== e.initial) {
      onChange(setCells(page, pending, [{ r: e.r, c: e.c, value: typedValue(page.columns[e.c]!, e.text) }]).pending);
    }
    if (move) moveTo(step(e, move[0], move[1]));
    scrollRef.current?.focus({ preventScroll: true });
  };

  // Clearing, Set NULL, copying and pasting touch the columns shown, never a hidden one,
  // in every range selected.
  const selectedCells = () => cellsOf(ranges).map(([r, d]) => ({ r, c: view[d]! }));
  const clearSelection = () => {
    if (!ranges.length || !editable) return;
    onChange(setCells(page, pending, selectedCells().map(({ r, c }) => ({ r, c, value: clearedValue(page.columns[c]!) }))).pending);
  };

  const setNull = () => {
    if (!ranges.length || !editable) return;
    const cells = selectedCells().filter(({ c }) => page.columns[c]!.nullable);
    onChange(setCells(page, pending, cells.map(({ r, c }) => ({ r, c, value: null }))).pending);
  };

  const toggleDeleteRows = () => {
    if (!editable || selectedRows.length === 0) return;
    onChange(setDeleted(page, pending, selectedRows, !allSelectedDeleted));
    // New rows vanish when deleted, so the old selection may point past the end.
    if (selectedRows.some((r) => isInserted(page, r))) onSelect(null);
  };

  const appendRow = () => {
    if (!editable) return;
    onChange(addRows(page, pending));
    moveTo({ r: rows, c: view.find((c) => page.columns[c]!.editable) ?? view[0]! });
  };

  // ---- clipboard -------------------------------------------------------------------

  const copy = () => {
    if (!ranges.length) return;
    const block = copyBlock(ranges);
    if (!block) {
      toast.warning(t("table.copyRanges"), { id: "copied", duration: 5000 });
      return;
    }
    const matrix = block.rows.map((r) => block.columns.map((d) => cellValue(page, pending, r, view[d]!) ?? ""));
    clipboard
      .write(toClipboardTable(matrix))
      .then(() => toast.success(t("common.copied"), { id: "copied", duration: 1200 }))
      .catch((e: unknown) => toast.error(errorMessage(e)));
  };

  const paste = async () => {
    if (!range || !editable) return;
    let text: string;
    try {
      text = await clipboard.read();
    } catch {
      return; // an empty or non-text clipboard is not an error worth a message
    }
    const matrix = parseClipboardTable(text);
    if (matrix.length === 0) return;
    const single = matrix.length === 1 && matrix[0]!.length === 1;
    if (several) {
      // One copied value fills every range; a block has no one place to go.
      if (!single) {
        toast.warning(t("table.pasteRanges"), { id: "paste", duration: 5000 });
        return;
      }
      let next = pending;
      let applied = 0;
      let skipped = 0;
      for (const x of ranges) {
        const result = pasteMatrix(page, next, matrix, { r: x.top, c: view[x.left]! }, { r: x.bottom, c: view[x.right]! }, view.slice(x.left));
        next = result.pending;
        applied += result.applied;
        skipped += result.skipped;
      }
      onChange(next);
      const parts = [t("table.pasted", { count: applied })];
      if (skipped) parts.push(t("table.pastedSkipped", { count: skipped }));
      (skipped ? toast.warning : toast.success)(parts.join(" · "), { id: "paste" });
      return;
    }
    const at = { r: range.top, c: view[range.left]! };
    const result = pasteMatrix(page, pending, matrix, at, { r: range.bottom, c: view[range.right]! }, view.slice(range.left));
    onChange(result.pending);
    onSelect({
      anchor: at,
      // The row as pasted (the paste may have added rows), the column among those shown.
      focus: {
        r: single ? range.bottom : range.top + matrix.length - 1,
        c: cellAt(0, single ? range.right : range.left + matrix[0]!.length - 1).c,
      },
    });
    const parts = [t("table.pasted", { count: result.applied })];
    if (result.addedRows) parts.push(t("table.pastedRows", { count: result.addedRows }));
    if (result.skipped) parts.push(t("table.pastedSkipped", { count: result.skipped }));
    if (result.droppedColumns) parts.push(t("table.pastedDropped", { count: result.droppedColumns }));
    (result.skipped || result.droppedColumns ? toast.warning : toast.success)(parts.join(" · "), { id: "paste" });
  };

  // ---- keyboard --------------------------------------------------------------------

  const onKeyDown = (e: KeyboardEvent<HTMLDivElement>) => {
    if (editing || !rows || !shown) return;
    const mod = e.metaKey || e.ctrlKey;
    const key = e.key.toLowerCase();

    if (mod) {
      const commands: Record<string, () => void> = {
        c: copy,
        v: () => void paste(),
        z: e.shiftKey ? props.onRedo : props.onUndo,
        y: props.onRedo,
        s: props.onSave,
        a: () => onSelect({ anchor: cellAt(0, 0), focus: cellAt(rows - 1, shown - 1) }),
        backspace: toggleDeleteRows,
      };
      const command = commands[key];
      if (!command) return;
      e.preventDefault();
      command();
      return;
    }

    const cur = selection?.focus ?? cellAt(0, 0);
    const visible = Math.max(1, Math.floor(((scrollRef.current?.clientHeight ?? 300) - HEADER_HEIGHT) / ROW_HEIGHT) - 1);
    const moves: Record<string, [number, number]> = {
      ArrowUp: [-1, 0],
      ArrowDown: [1, 0],
      ArrowLeft: [0, -1],
      ArrowRight: [0, 1],
      PageUp: [-visible, 0],
      PageDown: [visible, 0],
      Home: [0, -shown],
      End: [0, shown],
      Tab: [0, e.shiftKey ? -1 : 1],
    };
    const move = moves[e.key];
    if (move) {
      e.preventDefault();
      moveTo(selection ? step(cur, move[0], move[1]) : cur, e.shiftKey && e.key !== "Tab");
    } else if (e.key === "Enter" || e.key === "F2") {
      e.preventDefault();
      if (selection && editable) startEdit(cur);
      else if (selection) moveTo(step(cur, 1, 0));
    } else if (e.key === "Backspace" || e.key === "Delete") {
      e.preventDefault();
      clearSelection();
    } else if (e.key === "Escape") {
      if (selection) onSelect({ anchor: selection.focus, focus: selection.focus }); // the ⌘-clicked ranges go too
    } else if (e.key.length === 1 && !e.altKey && selection && editable) {
      // Typing replaces the cell, as in a spreadsheet.
      e.preventDefault();
      startEdit(cur, e.key);
    }
  };

  const startResize = (e: PointerEvent<HTMLSpanElement>, c: number) => {
    e.preventDefault();
    e.stopPropagation();
    const handle = e.currentTarget;
    handle.setPointerCapture(e.pointerId);
    const startX = e.clientX;
    const startWidth = widths[c] ?? MIN_WIDTH;
    const onMove = (ev: globalThis.PointerEvent) =>
      setWidths((w) => w.map((x, i) => (i === c ? Math.max(MIN_WIDTH, startWidth + ev.clientX - startX) : x)));
    const onUp = () => {
      handle.removeEventListener("pointermove", onMove);
      handle.removeEventListener("pointerup", onUp);
    };
    handle.addEventListener("pointermove", onMove);
    handle.addEventListener("pointerup", onUp);
  };

  const inRange = (r: number, c: number) => {
    const d = pos[c] ?? -1;
    return d >= 0 && ranges.some((x) => r >= x.top && r <= x.bottom && d >= x.left && d <= x.right);
  };

  // ---- columns -----------------------------------------------------------------------

  /** Drag a header sideways to move its column; a click without a drag still sorts. */
  const startDrag = (e: PointerEvent<HTMLDivElement>, c: number) => {
    if (e.button !== 0) return;
    dragged.current = false;
    const startX = e.clientX;
    const el = scrollRef.current;
    if (!el) return;
    const slotAt = (clientX: number) => {
      const x = clientX - el.getBoundingClientRect().left + el.scrollLeft;
      const d = view.findIndex((col, i) => x < (lefts[i] ?? 0) + width(col) / 2);
      return d < 0 ? shown : d;
    };
    const onMove = (ev: globalThis.PointerEvent) => {
      if (!dragged.current && Math.abs(ev.clientX - startX) < 6) return;
      dragged.current = true;
      setDrag({ c, to: slotAt(ev.clientX) });
    };
    const onUp = (ev: globalThis.PointerEvent) => {
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", onUp);
      window.removeEventListener("pointercancel", onCancel);
      setDrag(null);
      if (!dragged.current) return;
      // The click that may follow this release is not a sort; anything after it may be.
      setTimeout(() => (dragged.current = false));
      const to = slotAt(ev.clientX);
      const from = pos[c] ?? -1;
      if (to === from || to === from + 1) return;
      changeLayout(to < shown ? placeColumn(layout, c, view[to]!) : placeColumn(layout, c, view[shown - 1]!, true));
    };
    const onCancel = () => {
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", onUp);
      window.removeEventListener("pointercancel", onCancel);
      setDrag(null);
    };
    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", onUp);
    window.addEventListener("pointercancel", onCancel);
  };

  const menuCol = menuColumn !== null && (pos[menuColumn] ?? -1) >= 0 ? menuColumn : null;
  const menuAt = menuCol === null ? -1 : (pos[menuCol] ?? -1);

  return (
    <ContextMenu.Root>
      <ContextMenu.Trigger asChild>
        <div
          ref={scrollRef}
          role="grid"
          tabIndex={0}
          aria-rowcount={rows}
          aria-colcount={shown}
          aria-readonly={!editable}
          onKeyDown={onKeyDown}
          // Before any header's own handler: a right-click elsewhere is about the cells.
          onContextMenuCapture={() => setMenuColumn(null)}
          className="h-full overflow-auto outline-none"
        >
          <div style={{ width: totalWidth, minWidth: "100%" }}>
            <div role="row" style={{ height: HEADER_HEIGHT }} className="sticky top-0 z-30 flex border-b border-border bg-sunken">
              <div style={{ width: GUTTER }} className="sticky left-0 z-10 flex shrink-0 border-r border-border bg-sunken">
                <ColumnChooser page={page} layout={layout} onLayout={changeLayout} open={chooserOpen} onOpenChange={setChooserOpen} />
              </div>
              {view.map((c) => {
                const col = page.columns[c]!;
                return (
                  <HeaderCell
                    key={c}
                    column={col}
                    width={width(c)}
                    sort={sort?.column === col.name ? sort : null}
                    filtered={!!filtered?.includes(col.name)}
                    sortDisabled={sortDisabled || !onSort}
                    sortHint={onSort ? t("table.dirtyLocked") : undefined}
                    showLock={editable && !col.editable}
                    dragging={drag?.c === c}
                    onSort={() => !dragged.current && onSort?.(nextSort(sort, col.name))}
                    onResizeStart={(e) => startResize(e, c)}
                    onDragStart={(e) => startDrag(e, c)}
                    onContextMenu={() => {
                      setMenuColumn(c);
                      setChooserOpen(false);
                    }}
                  />
                );
              })}
              <div className="flex-1" />
              {drag && (
                <div
                  aria-hidden
                  data-column-drop={drag.to}
                  style={{ left: (drag.to < shown ? (lefts[drag.to] ?? totalWidth) : totalWidth) - 1 }}
                  className="pointer-events-none absolute top-0 z-40 h-full w-0.5 rounded bg-accent"
                />
              )}
            </div>

            <div style={{ height: virtualizer.getTotalSize(), position: "relative" }}>
              {virtualizer.getVirtualItems().map((v) => {
                const r = v.index;
                const inserted = isInserted(page, r);
                const deleted = !!pending.deletes[r];
                const rowSelected = ranges.some((x) => r >= x.top && r <= x.bottom);
                const editingHere = editing?.r === r;
                return (
                  <div
                    key={r}
                    role="row"
                    aria-rowindex={r + 1}
                    data-row-state={deleted ? "deleted" : inserted ? "inserted" : undefined}
                    style={{ height: ROW_HEIGHT, transform: `translateY(${v.start}px)` }}
                    className={cn(
                      "group absolute top-0 left-0 flex w-full border-b border-border",
                      deleted && "bg-danger-soft/60 text-fg-muted line-through decoration-danger/50",
                      inserted && "bg-ok-soft/50",
                      !deleted && !inserted && "hover:bg-sunken/70",
                      editingHere && "z-20",
                    )}
                  >
                    <div
                      style={{ width: GUTTER }}
                      onMouseDown={(e) => {
                        if (!shown) return;
                        if (addsRange(e)) addRange(cellAt(r, 0), cellAt(r, shown - 1));
                        else if (e.shiftKey && selection) onSelect({ ...selection, anchor: cellAt(selection.anchor.r, 0), focus: cellAt(r, shown - 1) });
                        else onSelect({ anchor: cellAt(r, 0), focus: cellAt(r, shown - 1) });
                      }}
                      className={cn(
                        "sticky left-0 z-10 flex shrink-0 items-center justify-end border-r border-border pr-2 font-mono text-[11px] tabular-nums no-underline",
                        rowSelected ? "bg-accent-soft font-semibold text-accent-text" : "bg-surface text-fg-subtle group-hover:bg-sunken",
                        inserted && !rowSelected && "bg-ok-soft text-ok",
                        deleted && !rowSelected && "bg-danger-soft text-danger",
                      )}
                    >
                      {inserted ? <Plus aria-label={t("table.newRow")} className="size-3" /> : page.offset + r + 1}
                    </div>
                    {view.map((c) => {
                      const col = page.columns[c]!;
                      const value = cellValue(page, pending, r, c);
                      const isActive = focus?.r === r && focus.c === c;
                      const selected = inRange(r, c);
                      const edited = !inserted && !deleted && isEdited(pending, r, c);
                      const cut = !inserted && !edited && isTruncated(page, r, c);
                      const isEditing = editingHere && editing.c === c;
                      return (
                        <div
                          key={c}
                          role="gridcell"
                          aria-selected={selected}
                          data-edited={edited || undefined}
                          title={edited ? t("table.was", { value: page.rows[r]![c] ?? t("table.null") }) : undefined}
                          onMouseDown={(e) => {
                            if (e.button !== 0) return;
                            dragging.current = true;
                            if (addsRange(e)) addRange({ r, c });
                            else moveTo({ r, c }, e.shiftKey);
                          }}
                          onMouseEnter={() => dragging.current && moveTo({ r, c }, true)}
                          onDoubleClick={() => startEdit({ r, c })}
                          onContextMenu={() => !selected && moveTo({ r, c })}
                          style={{ width: width(c) }}
                          className={cn(
                            "relative flex shrink-0 items-center border-r border-border px-2 text-[12.5px]",
                            !isEditing && "overflow-hidden",
                            col.kind === "number" && "justify-end font-mono tabular-nums",
                            (col.kind === "binary" || col.kind === "json") && "font-mono text-fg-muted",
                            selected && !edited && "bg-accent-soft/70",
                            edited && "bg-warn-soft",
                            edited && selected && "ring-1 ring-accent/50 ring-inset",
                            isActive && "ring-2 ring-accent ring-inset",
                          )}
                        >
                          {isEditing ? (
                            <CellEditor
                              editing={editing}
                              numeric={col.kind === "number"}
                              onText={(text) => setEditing({ ...editing, text })}
                              onDone={finishEdit}
                            />
                          ) : value === undefined ? (
                            <span className="truncate text-[11px] text-fg-subtle italic">{col.default ?? t("table.defaultValue")}</span>
                          ) : value === null ? (
                            <span className="text-[11px] tracking-wide text-fg-subtle italic">{t("table.null")}</span>
                          ) : (
                            <span className="truncate whitespace-pre">{value}</span>
                          )}
                          {cut && (
                            <span title={t(onInspect ? "cell.truncatedHint" : "table.truncated")} className="ml-1 shrink-0 rounded bg-sunken px-1 text-[10px] text-fg-subtle">
                              …
                            </span>
                          )}
                        </div>
                      );
                    })}
                  </div>
                );
              })}
            </div>
          </div>
        </div>
      </ContextMenu.Trigger>
      <ContextMenu.Portal>
        {menuCol !== null ? (
          <ContextMenu.Content data-column-menu={page.columns[menuCol]!.name} className={menuContentClass}>
            <ContextMenu.Item className={menuItemClass} disabled={shown <= 1} onSelect={() => changeLayout(hideColumn(layout, menuCol))}>
              <EyeOff className="size-3.5" /> {t("columns.hide", { name: page.columns[menuCol]!.name })}
            </ContextMenu.Item>
            <ContextMenu.Item className={menuItemClass} disabled={menuAt <= 0} onSelect={() => changeLayout(stepShown(layout, menuCol, -1))}>
              <ArrowLeft className="size-3.5" /> {t("columns.moveLeft")}
            </ContextMenu.Item>
            <ContextMenu.Item className={menuItemClass} disabled={menuAt >= shown - 1} onSelect={() => changeLayout(stepShown(layout, menuCol, 1))}>
              <ArrowRight className="size-3.5" /> {t("columns.moveRight")}
            </ContextMenu.Item>
            <ContextMenu.Separator className={menuSeparatorClass} />
            {/* Opened after the menu has closed, so the menu does not take the focus back. */}
            <ContextMenu.Item className={menuItemClass} onSelect={() => setTimeout(() => setChooserOpen(true))}>
              <Columns3 className="size-3.5" /> {t("columns.choose")}
            </ContextMenu.Item>
            {layout.hidden.length > 0 && (
              <ContextMenu.Item className={menuItemClass} onSelect={() => changeLayout(showAll(layout))}>
                <Eye className="size-3.5" /> {t("columns.showAllCount", { count: layout.hidden.length })}
              </ContextMenu.Item>
            )}
            {!isDefaultLayout(layout) && (
              <ContextMenu.Item className={menuItemClass} onSelect={() => changeLayout(defaultLayout(page.columns))}>
                <RotateCcw className="size-3.5" /> {t("columns.reset")}
              </ContextMenu.Item>
            )}
          </ContextMenu.Content>
        ) : (
        <ContextMenu.Content className={menuContentClass}>
          <ContextMenu.Item className={menuItemClass} disabled={!range} onSelect={copy}>
            <Copy className="size-3.5" /> {t("common.copy")}
            <Shortcut>⌘C</Shortcut>
          </ContextMenu.Item>
          {onInspect && (
            <ContextMenu.Item className={menuItemClass} disabled={!oneCellAny} onSelect={() => oneCellAny && onInspect(oneCellAny)}>
              <Maximize2 className="size-3.5" /> {t("cell.view")}
            </ContextMenu.Item>
          )}
          {onFilter && (
            <ContextMenu.Item
              className={menuItemClass}
              disabled={!filterForCell || sortDisabled}
              onSelect={() => filterForCell && onFilter(filterForCell)}
            >
              <Funnel className="size-3.5" /> {t("filter.byValue")}
            </ContextMenu.Item>
          )}
          {onFilter && (
            <ContextMenu.Item className={menuItemClass} disabled={!hideForCell || sortDisabled} onSelect={() => hideForCell && onFilter(hideForCell)}>
              <FunnelX className="size-3.5" /> {t("filter.hideValue")}
            </ContextMenu.Item>
          )}
          {onFilter && listForCells && (
            <ContextMenu.Item
              className={menuItemClass}
              // Why it is greyed out, for whoever hovers it.
              title={typeof listForCells === "string" ? t(`filter.noList.${listForCells}`) : undefined}
              disabled={typeof listForCells === "string" || sortDisabled}
              onSelect={() => typeof listForCells !== "string" && onFilter(listForCells)}
            >
              <ListFilter className="size-3.5" />{" "}
              {typeof listForCells === "string" ? t("filter.byValues") : t("filter.byValuesCount", { count: listForCells.values?.length ?? 0 })}
            </ContextMenu.Item>
          )}
          {editable && (
            <>
              <ContextMenu.Item className={menuItemClass} disabled={!range} onSelect={() => void paste()}>
                <ClipboardPaste className="size-3.5" /> {t("table.paste")}
                <Shortcut>⌘V</Shortcut>
              </ContextMenu.Item>
              <ContextMenu.Item className={menuItemClass} disabled={!range} onSelect={setNull}>
                <CircleSlash className="size-3.5" /> {t("table.setNull")}
              </ContextMenu.Item>
              <ContextMenu.Separator className={menuSeparatorClass} />
              <ContextMenu.Item className={menuItemClass} onSelect={appendRow}>
                <Plus className="size-3.5" /> {t("table.addRow")}
              </ContextMenu.Item>
              {allSelectedDeleted ? (
                <ContextMenu.Item className={menuItemClass} onSelect={toggleDeleteRows}>
                  <RotateCcw className="size-3.5" /> {t("table.restoreRows", { count: selectedRows.length })}
                </ContextMenu.Item>
              ) : (
                <ContextMenu.Item className={cn(menuItemClass, menuDangerClass)} disabled={!range} onSelect={toggleDeleteRows}>
                  <Trash2 className="size-3.5" /> {t("table.deleteRows", { count: selectedRows.length })}
                  <Shortcut>⌘⌫</Shortcut>
                </ContextMenu.Item>
              )}
            </>
          )}
        </ContextMenu.Content>
        )}
      </ContextMenu.Portal>
    </ContextMenu.Root>
  );
}

function Shortcut({ children }: { children: string }) {
  return <span className="ml-auto pl-4 text-xs text-fg-subtle">{children}</span>;
}

interface CellEditorProps {
  editing: Editing;
  numeric: boolean;
  onText: (text: string) => void;
  onDone: (commit: boolean, move?: [number, number]) => void;
}

/** In-cell editor. Values with line breaks get a taller box; Alt+Enter adds a line. */
function CellEditor({ editing, numeric, onText, onDone }: CellEditorProps) {
  const multiline = editing.text.includes("\n");
  const ref = useRef<HTMLTextAreaElement & HTMLInputElement>(null);

  // Put the caret at the end once, instead of selecting everything (typing has already begun).
  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    el.focus();
    el.setSelectionRange(el.value.length, el.value.length);
  }, [multiline]);

  // An edit ends once. Ending it hands the focus back to the grid, which blurs this input:
  // without the guard that blur would commit what Escape had just cancelled, and record
  // an edit ended with Enter or Tab a second time (so the first undo seemed to do nothing).
  const ended = useRef(false);
  const end = (commit: boolean, move?: [number, number]) => {
    if (ended.current) return;
    ended.current = true;
    onDone(commit, move);
  };

  const shared = {
    ref,
    value: editing.text,
    spellCheck: false,
    "aria-label": "Edit cell",
    onChange: (e: { target: { value: string } }) => onText(e.target.value),
    onBlur: () => end(true),
    onMouseDown: (e: { stopPropagation: () => void }) => e.stopPropagation(),
    onDoubleClick: (e: { stopPropagation: () => void }) => e.stopPropagation(),
    onKeyDown: (e: KeyboardEvent<HTMLElement>) => {
      e.stopPropagation(); // the grid's own shortcuts must not fire while typing
      if (e.key === "Escape") end(false);
      else if (e.key === "Tab") {
        e.preventDefault();
        end(true, [0, e.shiftKey ? -1 : 1]);
      } else if (e.key === "Enter" && e.altKey) {
        e.preventDefault();
        const el = e.currentTarget as HTMLTextAreaElement;
        onText(`${el.value.slice(0, el.selectionStart)}\n${el.value.slice(el.selectionEnd)}`);
      } else if (e.key === "Enter") {
        e.preventDefault();
        end(true, [e.shiftKey ? -1 : 1, 0]);
      }
    },
  };
  const look = "absolute top-0 left-0 z-30 bg-surface px-2 text-[12.5px] text-fg outline-none ring-2 ring-accent ring-inset";

  return multiline ? (
    <textarea {...shared} className={cn(look, "h-28 w-full min-w-64 resize-none py-1.5 leading-snug shadow-pop")} />
  ) : (
    <input {...shared} className={cn(look, "h-full w-full", numeric && "text-right font-mono tabular-nums")} />
  );
}

interface HeaderCellProps {
  column: ColumnMeta;
  width: number;
  sort: SortSpec | null;
  filtered: boolean;
  sortDisabled: boolean;
  sortHint?: string;
  showLock: boolean;
  /** This header is being dragged to another place. */
  dragging: boolean;
  onSort: () => void;
  onResizeStart: (e: PointerEvent<HTMLSpanElement>) => void;
  onDragStart: (e: PointerEvent<HTMLDivElement>) => void;
  onContextMenu: () => void;
}

function HeaderCell(props: HeaderCellProps) {
  const { column, width, sort, filtered, sortDisabled, sortHint, showLock, dragging, onSort, onResizeStart, onDragStart, onContextMenu } = props;
  const { t } = useTranslation();
  const Icon = column.primaryKey ? KeyRound : KIND_ICON[column.kind];
  return (
    <div
      role="columnheader"
      aria-sort={sort ? (sort.descending ? "descending" : "ascending") : "none"}
      style={{ width }}
      onPointerDown={onDragStart}
      onContextMenu={onContextMenu}
      className={cn("relative flex shrink-0 items-center border-r border-border", dragging && "opacity-45")}
    >
      {/* Not `disabled`: a disabled button takes no pointer events, and the header can still be dragged. */}
      <button
        type="button"
        onClick={() => !sortDisabled && onSort()}
        aria-disabled={sortDisabled || undefined}
        title={sortDisabled && sortHint ? sortHint : `${column.name} · ${column.dataType}`}
        className={cn(
          "flex h-full min-w-0 flex-1 cursor-default items-center gap-1.5 px-2 text-left text-xs font-semibold text-fg focus-visible:outline-offset-[-2px]",
          !sortDisabled && "hover:bg-border/50",
        )}
      >
        <Icon className={cn("size-3.5 shrink-0", column.primaryKey ? "text-accent-text" : "text-fg-subtle")} />
        <span className="truncate">{column.name}</span>
        {showLock && <Lock aria-label={t("table.notEditable.column")} className="size-3 shrink-0 text-fg-subtle" />}
        {filtered && <Funnel aria-label={t("filter.filteredColumn")} className="size-3 shrink-0 text-accent-text" />}
        {sort && (sort.descending ? <ArrowDown className="size-3 shrink-0 text-accent-text" /> : <ArrowUp className="size-3 shrink-0 text-accent-text" />)}
      </button>
      <span
        aria-hidden
        onPointerDown={onResizeStart}
        className="absolute top-0 -right-1 z-10 h-full w-2 cursor-col-resize after:absolute after:inset-y-1.5 after:left-[3px] after:w-0.5 after:rounded hover:after:bg-accent active:after:bg-accent"
      />
    </div>
  );
}

interface ColumnChooserProps {
  page: RowPage;
  layout: ColumnLayout;
  onLayout: (layout: ColumnLayout) => void;
  open: boolean;
  onOpenChange: (open: boolean) => void;
}

/**
 * The button in the grid's top-left corner, and the list it opens: every column in the
 * order shown, ticked when shown, with buttons to move it. It says how many are hidden.
 */
function ColumnChooser({ page, layout, onLayout, open, onOpenChange }: ColumnChooserProps) {
  const { t } = useTranslation();
  const [find, setFind] = useState("");
  const total = page.columns.length;
  const hidden = layout.hidden.length;
  const shown = total - hidden;
  const needle = find.trim().toLowerCase();
  const listed = layout.order.filter((c) => !needle || page.columns[c]!.name.toLowerCase().includes(needle));
  const label = hidden ? t("columns.buttonHidden", { count: hidden }) : t("columns.button");

  return (
    <Popover.Root
      open={open}
      onOpenChange={(next) => {
        onOpenChange(next);
        if (!next) setFind("");
      }}
    >
      <Tooltip label={label}>
        <Popover.Trigger
          data-columns-button
          data-hidden-columns={hidden || undefined}
          aria-label={label}
          className={cn(
            "m-1 flex flex-1 items-center justify-center gap-1 rounded-md text-[11px] font-semibold tabular-nums transition-colors",
            hidden ? "bg-accent-soft text-accent-text hover:bg-accent-soft/70" : "text-fg-subtle hover:bg-border/50 hover:text-fg",
          )}
        >
          <Columns3 className="size-3.5" />
          {hidden > 0 && <span>{hidden}</span>}
        </Popover.Trigger>
      </Tooltip>
      <Popover.Portal>
        <Popover.Content
          data-columns-chooser
          align="start"
          sideOffset={4}
          collisionPadding={12}
          className="animate-pop z-[60] flex max-h-[min(70vh,520px)] w-[min(92vw,340px)] flex-col rounded-xl border border-border bg-raised text-[13px] text-fg shadow-pop outline-none"
        >
          <div className="flex items-baseline justify-between gap-3 border-b border-border px-3 pt-2.5 pb-2">
            <span className="font-semibold">{t("columns.title")}</span>
            <span data-columns-count className="text-xs text-fg-muted tabular-nums">
              {t("columns.shownOf", { shown, total })}
            </span>
          </div>
          {total > 8 && (
            <div className="border-b border-border p-2">
              <Input autoFocus value={find} onChange={(e) => setFind(e.target.value)} placeholder={t("columns.find")} aria-label={t("columns.find")} />
            </div>
          )}
          <ul className="min-h-0 flex-1 overflow-auto p-1">
            {listed.map((c) => {
              const col = page.columns[c]!;
              const on = !layout.hidden.includes(c);
              const at = layout.order.indexOf(c);
              const Icon = col.primaryKey ? KeyRound : KIND_ICON[col.kind];
              return (
                <li key={c} data-column-choice={col.name} className="group flex h-8 items-center gap-1 rounded-md pr-0.5 pl-2 hover:bg-sunken">
                  <label className={cn("flex min-w-0 flex-1 items-center gap-2", !on && "text-fg-muted")} title={on && shown <= 1 ? t("columns.lastShown") : undefined}>
                    <input
                      type="checkbox"
                      checked={on}
                      disabled={on && shown <= 1}
                      onChange={(e) => onLayout(e.target.checked ? showColumn(layout, c) : hideColumn(layout, c))}
                      className="size-3.5 shrink-0 accent-(--accent)"
                    />
                    <Icon className={cn("size-3.5 shrink-0", col.primaryKey ? "text-accent-text" : "text-fg-subtle")} />
                    <span className="truncate">{col.name}</span>
                    <span className="ml-auto shrink-0 truncate pl-2 text-[11px] text-fg-subtle">{col.dataType}</span>
                  </label>
                  {/* Moving works on the whole list: not while it is narrowed by a search. */}
                  <IconButton label={t("columns.moveUp")} disabled={!!needle || at === 0} onClick={() => onLayout(stepColumn(layout, c, -1))}>
                    <ArrowUp className="size-3.5" />
                  </IconButton>
                  <IconButton label={t("columns.moveDown")} disabled={!!needle || at === total - 1} onClick={() => onLayout(stepColumn(layout, c, 1))}>
                    <ArrowDown className="size-3.5" />
                  </IconButton>
                </li>
              );
            })}
            {listed.length === 0 && <li className="px-2 py-3 text-center text-xs text-fg-muted">{t("columns.noMatch", { text: find.trim() })}</li>}
          </ul>
          <div className="flex items-center justify-end gap-2 border-t border-border px-3 py-2">
            <Button size="sm" disabled={hidden === 0} icon={<Eye className="size-3.5" />} onClick={() => onLayout(showAll(layout))}>
              {t("columns.showAll")}
            </Button>
            <Button size="sm" disabled={isDefaultLayout(layout)} icon={<RotateCcw className="size-3.5" />} onClick={() => onLayout(defaultLayout(page.columns))}>
              {t("columns.reset")}
            </Button>
          </div>
        </Popover.Content>
      </Popover.Portal>
    </Popover.Root>
  );
}
