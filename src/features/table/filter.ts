import type { ColumnMeta, Engine, FilterOp, RowFilter, ValueKind } from "../../lib/types";

/** Operators that take no value. */
export const takesNoValue = (op: FilterOp) => op === "isNull" || op === "isNotNull" || op === "isEmpty" || op === "isNotEmpty";
/** Operators that take a list of values. */
export const takesList = (op: FilterOp) => op === "in" || op === "notIn";

/** The longest list one condition takes (`db::filter::MAX_VALUES`). */
export const MAX_VALUES = 200;

// Columns whose value is compared as the text the grid shows: JSON, uuid, arrays, …
const SHOWN_OPS: FilterOp[] = ["contains", "notContains", "equals", "notEquals", "startsWith", "endsWith", "in", "notIn", "isNull", "isNotNull"];
const TEXT_OPS: FilterOp[] = [
  "contains",
  "notContains",
  "equals",
  "notEquals",
  "startsWith",
  "endsWith",
  "in",
  "notIn",
  "between",
  "isEmpty",
  "isNotEmpty",
  "isNull",
  "isNotNull",
];
const ORDERED_OPS: FilterOp[] = [
  "equals",
  "notEquals",
  "greater",
  "greaterOrEqual",
  "less",
  "lessOrEqual",
  "between",
  "in",
  "notIn",
  "contains",
  "startsWith",
  "isNull",
  "isNotNull",
];

/** What the backend accepts for a column of this kind, most useful first (see `db::filter`). */
export function opsFor(kind: ValueKind): FilterOp[] {
  switch (kind) {
    case "number":
    case "temporal":
      return ORDERED_OPS;
    case "bool":
      return ["equals", "notEquals", "isNull", "isNotNull"];
    case "binary":
      return ["isNull", "isNotNull"];
    case "text":
      return TEXT_OPS;
    default:
      return SHOWN_OPS;
  }
}

const LIKE_OPS: FilterOp[] = ["contains", "notContains", "startsWith", "endsWith"];

/**
 * `opsFor` for one column of one engine. On SQL Server the server's text of a `float` or
 * `real` is not what the grid shows, so parts of it are not offered, and a
 * `uniqueidentifier` holds no text to be empty (see `db::filter`).
 */
export function opsForColumn(column: ColumnMeta, engine?: Engine): FilterOp[] {
  const ops = opsFor(column.kind);
  if (engine !== "sqlserver") return ops;
  const type = column.dataType.toLowerCase();
  if (type === "float" || type === "real") return ops.filter((op) => !LIKE_OPS.includes(op));
  if (type === "uniqueidentifier") return ops.filter((op) => op !== "isEmpty" && op !== "isNotEmpty");
  return ops;
}

/** One row of the filter bar: a condition being written, not yet sent. */
export interface Draft {
  id: number;
  column: string;
  op: FilterOp;
  /** The value; for a list, the values as typed (see `parseValues`); for a range, its first end. */
  value: string;
  /** The last end of a range ("is between"). */
  to?: string;
  /** Switched off: kept in the bar, not sent. */
  off?: boolean;
  /**
   * The condition really is about the empty text (it came from an empty cell). Without
   * this, an empty value box means "not written yet".
   */
  emptyText?: boolean;
  /** In brackets with the rows next to it that have the same number (`toggleGroup`). */
  group?: number;
}

let nextId = 1;
let nextGroup = 1;

export function newDraft(column: ColumnMeta, engine?: Engine): Draft {
  return { id: nextId++, column: column.name, op: opsForColumn(column, engine)[0]!, value: "" };
}

/** Moving a condition to another column keeps its operator when the new column allows it. */
export function withColumn(draft: Draft, column: ColumnMeta, engine?: Engine): Draft {
  const ops = opsForColumn(column, engine);
  return { ...draft, column: column.name, op: ops.includes(draft.op) ? draft.op : ops[0]! };
}

/**
 * The values of a list as typed or pasted: separated by commas or line breaks (a column
 * copied from a spreadsheet arrives as lines), spaces around each trimmed, empty entries
 * dropped, each value once. Double quotes keep a value as it is — commas, spaces and all;
 * a quote inside them is written twice.
 */
export function parseValues(text: string): string[] {
  const values: string[] = [];
  let quoted: string | null = null; // the quoted part of the entry, once its quotes closed
  let plain = "";
  let open = false;
  const end = () => {
    const value = quoted === null ? plain.trim() : quoted + plain.trim();
    if ((quoted !== null || value !== "") && !values.includes(value)) values.push(value);
    quoted = null;
    plain = "";
  };
  for (let i = 0; i < text.length; i++) {
    const ch = text[i]!;
    if (open) {
      if (ch !== '"') quoted += ch;
      else if (text[i + 1] === '"') {
        quoted += '"';
        i++;
      } else open = false;
    } else if (ch === '"' && quoted === null && plain.trim() === "") {
      open = true;
      quoted = "";
    } else if (ch === "," || ch === "\n" || ch === "\r") end();
    else plain += ch;
  }
  end();
  return values;
}

/** The text `parseValues` reads back as these values. */
export function formatValues(values: string[]): string {
  return values.map((v) => (v === "" || v !== v.trim() || /[",\n\r]/.test(v) ? `"${v.replaceAll('"', '""')}"` : v)).join(", ");
}

export function toDrafts(filters: RowFilter[]): Draft[] {
  return filters.map((f) => {
    const draft = { id: nextId++, column: f.column, op: f.op, ...(f.group !== undefined && { group: f.group }) };
    if (takesList(f.op)) return { ...draft, value: formatValues(f.values ?? []) };
    if (f.op === "between") return { ...draft, value: f.values?.[0] ?? "", to: f.values?.[1] ?? "" };
    return { ...draft, value: f.value ?? "", emptyText: f.value === "" };
  });
}

/**
 * The conditions to send. A row that is switched off is not one, nor is a row that is not
 * written yet: an empty value box, an empty list, a range with one end.
 */
export function toFilters(drafts: Draft[]): RowFilter[] {
  // A group is a run of rows next to each other (rows switched off included), whatever
  // numbers they carry: two runs with the same number are two groups.
  let run = 0;
  const runs = drafts.map((d, i) => {
    if (d.group === undefined) return undefined;
    if (i === 0 || drafts[i - 1]!.group !== d.group) run++;
    return run;
  });
  const sent = drafts.flatMap((d, i): RowFilter[] => {
    const one = written(d);
    const group = runs[i];
    return one ? [group !== undefined ? { ...one, group } : one] : [];
  });
  // A group is sent when two of its conditions are; numbered from 1 in the order of the bar.
  const sizes = new Map<number, number>();
  for (const f of sent) if (f.group !== undefined) sizes.set(f.group, (sizes.get(f.group) ?? 0) + 1);
  const numbers = new Map<number, number>();
  return sent.map((f) => {
    if (f.group === undefined) return f;
    const { group, ...rest } = f;
    if ((sizes.get(group) ?? 0) < 2) return rest;
    if (!numbers.has(group)) numbers.set(group, numbers.size + 1);
    return { ...rest, group: numbers.get(group)! };
  });
}

/** The condition a row sends, or none: switched off, or not written yet. */
function written(d: Draft): RowFilter | null {
  if (d.off) return null;
  if (takesNoValue(d.op)) return { column: d.column, op: d.op, value: null };
  if (takesList(d.op)) {
    const values = parseValues(d.value);
    return values.length > 0 ? { column: d.column, op: d.op, value: null, values } : null;
  }
  if (d.op === "between") {
    const ends = [d.value.trim(), (d.to ?? "").trim()];
    return ends.every((v) => v !== "") ? { column: d.column, op: d.op, value: null, values: ends } : null;
  }
  return d.value !== "" || d.emptyText ? { column: d.column, op: d.op, value: d.value } : null;
}

export function sameFilters(a: RowFilter[], b: RowFilter[]): boolean {
  const same = (x: string[] = [], y: string[] = []) => x.length === y.length && x.every((v, i) => v === y[i]);
  return (
    a.length === b.length &&
    a.every((f, i) => f.column === b[i]!.column && f.op === b[i]!.op && f.value === b[i]!.value && same(f.values, b[i]!.values) && f.group === b[i]!.group)
  );
}

/** Is this row in brackets with the one above it? */
export function withAbove(drafts: Draft[], index: number): boolean {
  const d = drafts[index];
  return index > 0 && d?.group !== undefined && drafts[index - 1]!.group === d.group;
}

/**
 * Put a row in brackets with the one above it, or take it out. Brackets hold rows next to
 * each other: joining merges the row's own group into the one above; leaving splits the
 * rows below it off into a group of their own. A group of one row is no group.
 */
export function toggleGroup(drafts: Draft[], index: number): Draft[] {
  if (index <= 0 || index >= drafts.length) return drafts;
  const list = drafts.map((d) => ({ ...d }));
  const row = list[index]!;
  const above = list[index - 1]!;
  if (withAbove(list, index)) {
    const old = row.group;
    const fresh = nextGroup++;
    for (let i = index; i < list.length && list[i]!.group === old; i++) list[i]!.group = fresh;
  } else {
    const into = above.group ?? nextGroup++;
    above.group = into;
    const old = row.group;
    row.group = into;
    for (let i = index + 1; old !== undefined && i < list.length && list[i]!.group === old; i++) list[i]!.group = into;
  }
  return normalizeGroups(list);
}

/** Groups as runs of rows next to each other; a run of one row is in no group. */
export function normalizeGroups(drafts: Draft[]): Draft[] {
  const out = drafts.map((d) => ({ ...d }));
  let start = 0;
  while (start < out.length) {
    let end = start + 1;
    const g = out[start]!.group;
    while (g !== undefined && end < out.length && out[end]!.group === g) end++;
    if (g !== undefined) {
      const fresh = end - start > 1 ? nextGroup++ : undefined;
      for (let i = start; i < end; i++) {
        if (fresh === undefined) delete out[i]!.group;
        else out[i]!.group = fresh;
      }
    }
    start = end;
  }
  return out;
}

/**
 * "Show the rows that hold what this cell holds." `null` when that cannot be asked:
 * a binary value, or one cut for preview (the cell no longer shows all of it).
 */
export function cellFilter(column: ColumnMeta, value: string | null, truncated: boolean): RowFilter | null {
  if (value === null) return { column: column.name, op: "isNull", value: null };
  if (column.kind === "binary" || truncated) return null;
  return { column: column.name, op: "equals", value };
}

/** "Hide the rows that hold what this cell holds." `null` as for `cellFilter`. */
export function cellExclusion(column: ColumnMeta, value: string | null, truncated: boolean): RowFilter | null {
  if (value === null) return { column: column.name, op: "isNotNull", value: null };
  if (column.kind === "binary" || truncated) return null;
  return { column: column.name, op: "notEquals", value };
}

/** Why several cells of a column cannot be made a list of values to show. */
export type NoList = "binary" | "truncated" | "onlyNull" | "tooMany";

/**
 * "Show the rows that hold any of these values": the values of several cells of one column,
 * each once. NULL is not a value a list can hold, so NULL cells are left out.
 */
export function cellsFilter(column: ColumnMeta, cells: { value: string | null; truncated: boolean }[]): RowFilter | NoList {
  if (column.kind === "binary") return "binary";
  if (cells.some((c) => c.truncated)) return "truncated";
  const values = [...new Set(cells.flatMap((c) => (c.value === null ? [] : [c.value])))];
  if (values.length === 0) return "onlyNull";
  if (values.length > MAX_VALUES) return "tooMany";
  return { column: column.name, op: "in", value: null, values };
}
