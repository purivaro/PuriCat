/**
 * How the grid shows a page's columns: in which order, and which are hidden.
 *
 * Everything here speaks of columns by their index in the page (`page.columns`), as the
 * staged edits, the selection and the form do. Only the grid turns those indexes into
 * positions on screen, through `shownColumns` and `positions`. Hiding or moving a column
 * changes what is shown, never what is read, saved, sorted, filtered or exported.
 */

export interface ColumnLayout {
  /** The page's column names, joined: a layout made for other columns is not applied. */
  signature: string;
  /** Every column index once, in the order shown. A hidden column keeps its place. */
  order: number[];
  /** Indexes of the hidden columns. At least one column always stays shown. */
  hidden: number[];
}

export function signatureOf(columns: readonly { name: string }[]): string {
  return columns.map((c) => c.name).join("\u0000");
}

export function defaultLayout(columns: readonly { name: string }[]): ColumnLayout {
  return { signature: signatureOf(columns), order: columns.map((_, i) => i), hidden: [] };
}

/** The layout to use for these columns: the one given when it was made for them. */
export function layoutFor(layout: ColumnLayout | null | undefined, columns: readonly { name: string }[]): ColumnLayout {
  return layout && layout.signature === signatureOf(columns) && layout.order.length === columns.length ? layout : defaultLayout(columns);
}

export function isDefaultLayout(layout: ColumnLayout): boolean {
  return layout.hidden.length === 0 && layout.order.every((c, i) => c === i);
}

/** The columns on screen, left to right. */
export function shownColumns(layout: ColumnLayout): number[] {
  return layout.order.filter((c) => !layout.hidden.includes(c));
}

/** For each column index, its position on screen, or -1 when hidden. */
export function positions(layout: ColumnLayout): number[] {
  const at = layout.order.map(() => -1);
  shownColumns(layout).forEach((c, i) => (at[c] = i));
  return at;
}

/** Hide a column; the last one shown is never hidden. */
export function hideColumn(layout: ColumnLayout, c: number): ColumnLayout {
  if (layout.hidden.includes(c) || shownColumns(layout).length <= 1) return layout;
  return { ...layout, hidden: [...layout.hidden, c] };
}

export function showColumn(layout: ColumnLayout, c: number): ColumnLayout {
  return layout.hidden.includes(c) ? { ...layout, hidden: layout.hidden.filter((x) => x !== c) } : layout;
}

export function showAll(layout: ColumnLayout): ColumnLayout {
  return layout.hidden.length ? { ...layout, hidden: [] } : layout;
}

/** Put column `c` just before column `target` (`after`: just after it). */
export function placeColumn(layout: ColumnLayout, c: number, target: number, after = false): ColumnLayout {
  if (c === target) return layout;
  const order = layout.order.filter((x) => x !== c);
  const at = order.indexOf(target);
  if (at < 0) return layout;
  order.splice(after ? at + 1 : at, 0, c);
  return order.every((x, i) => x === layout.order[i]) ? layout : { ...layout, order };
}

/** Move a column one place among all columns (the list in the column chooser). */
export function stepColumn(layout: ColumnLayout, c: number, delta: -1 | 1): ColumnLayout {
  const target = layout.order[layout.order.indexOf(c) + delta];
  return target === undefined ? layout : placeColumn(layout, c, target, delta > 0);
}

/** Move a column one place among the columns shown (the header's menu): past the next shown one. */
export function stepShown(layout: ColumnLayout, c: number, delta: -1 | 1): ColumnLayout {
  const shown = shownColumns(layout);
  const target = shown[shown.indexOf(c) + delta];
  return target === undefined ? layout : placeColumn(layout, c, target, delta > 0);
}

/**
 * The shown column nearest to `c` in the order: `c` itself when shown, otherwise the next
 * shown one to its right, or else to its left. Where a selection goes when its column hides.
 */
export function nearestShown(layout: ColumnLayout, c: number): number {
  if (!layout.hidden.includes(c)) return c;
  const at = layout.order.indexOf(c);
  const right = layout.order.slice(at + 1).find((x) => !layout.hidden.includes(x));
  if (right !== undefined) return right;
  return [...layout.order.slice(0, Math.max(0, at))].reverse().find((x) => !layout.hidden.includes(x)) ?? shownColumns(layout)[0] ?? 0;
}
