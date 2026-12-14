/**
 * Several ranges selected at once (⌘-click): what copying, clearing and deleting rows mean
 * for them. Ranges here are on screen: rows, and the positions of the columns shown.
 */

export interface ScreenRange {
  top: number;
  bottom: number;
  left: number;
  right: number;
}

/** The rows and columns a copy of these ranges is made of, or `null` when they cannot be. */
export interface CopyBlock {
  rows: number[];
  columns: number[];
}

const span = (from: number, to: number) => Array.from({ length: to - from + 1 }, (_, i) => from + i);

/** Do the spans `[a0, a1]` of each range overlap any other's? */
function overlapping(spans: [number, number][]): boolean {
  const sorted = [...spans].sort((x, y) => x[0] - y[0]);
  return sorted.some((s, i) => i > 0 && s[0] <= sorted[i - 1]![1]);
}

/**
 * What a copy of several ranges holds, as a spreadsheet makes it: ranges over the same
 * columns copy their rows one under the other, ranges over the same rows copy their columns
 * side by side, top to bottom or left to right whatever order they were selected in.
 * Ranges that overlap, or share neither their columns nor their rows, cannot be copied.
 */
export function copyBlock(ranges: readonly ScreenRange[]): CopyBlock | null {
  if (ranges.length === 0) return null;
  const [first] = ranges as [ScreenRange];
  if (ranges.length === 1) return { rows: span(first.top, first.bottom), columns: span(first.left, first.right) };
  if (ranges.every((r) => r.left === first.left && r.right === first.right)) {
    if (overlapping(ranges.map((r) => [r.top, r.bottom]))) return null;
    return { rows: [...ranges].sort((a, b) => a.top - b.top).flatMap((r) => span(r.top, r.bottom)), columns: span(first.left, first.right) };
  }
  if (ranges.every((r) => r.top === first.top && r.bottom === first.bottom)) {
    if (overlapping(ranges.map((r) => [r.left, r.right]))) return null;
    return { rows: span(first.top, first.bottom), columns: [...ranges].sort((a, b) => a.left - b.left).flatMap((r) => span(r.left, r.right)) };
  }
  return null;
}

/** Every cell of the ranges once, as `[row, position]`, rows first. */
export function cellsOf(ranges: readonly ScreenRange[]): [number, number][] {
  const seen = new Set<string>();
  const out: [number, number][] = [];
  for (const r of ranges) {
    for (let row = r.top; row <= r.bottom; row++) {
      for (let d = r.left; d <= r.right; d++) {
        const key = `${row}:${d}`;
        if (seen.has(key)) continue;
        seen.add(key);
        out.push([row, d]);
      }
    }
  }
  return out.sort((a, b) => a[0] - b[0] || a[1] - b[1]);
}

/** The rows the ranges cover, each once, in order. */
export function rowsOf(ranges: readonly { top: number; bottom: number }[]): number[] {
  return [...new Set(ranges.flatMap((r) => span(r.top, r.bottom)))].sort((a, b) => a - b);
}
