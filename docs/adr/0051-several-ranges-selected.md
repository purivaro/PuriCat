# 0051 — Several ranges selected at once

## Status

Accepted. This is the second half of the owner's item of 2026-12-12, "Grid: hide or reorder columns; multi-range selection". The first half is [ADR 0050](0050-hide-and-reorder-columns.md); this change is built on it. Verification is recorded in [TESTING.md](../../TESTING.md), "Results — 2026-12-14 (several ranges selected)".

## Context

The grid selected one rectangle at a time. A spreadsheet selects several: ⌘-click a cell, or a row number, and it is added to what is selected. That is how scattered cells are cleared or set to one value, how scattered rows are deleted, and how a few values of one column are picked out.

The selection is shared beyond the grid. The form view shows its focused row and column, the filter bar suggests its focused column, the tab's delete button marks its rows, and "Add row" sets it. A change to what a selection is must leave those working.

## Decision

### 1. The range being made stays the selection; the others sit beside it

A `Selection` keeps its `anchor` and `focus`. That pair is the range being made: Shift-click, Shift-arrows and a drag extend it, and the keyboard, the form view and the filter bar follow its focus. Ranges added before it with ⌘-click are kept in `more`, oldest first.

- **⌘-click a cell** (Ctrl-click off the Mac; on a Mac, Ctrl-click is a right-click) puts the range being made into `more` and starts a new one at that cell. Dragging from there extends the new one.
- **⌘-click a row number** adds that whole row.
- **Shift** extends the range being made and keeps the others.
- **A plain click, an arrow key, Tab, ⌘A and Escape** drop the others.
- **A ⌘-clicked range on a column then hidden** is let go. The range being made moves to the nearest shown column, as in ADR 0050.

`selectedRowsOf(selection)` gives every row covered, each once. The tab's delete button uses it.

### 2. What each action does with several ranges

- **Clear and Set NULL**: every cell of every range, each cell once.
- **Paste**: one copied value fills every range, through the same `pasteMatrix` as one range. A block (more than one value) is refused with the reason. It has no single place to go, and spreading it would be a guess.
- **Copy**: as a spreadsheet makes it.
  - Ranges over the same columns are copied one under the other, top to bottom.
  - Ranges over the same rows are copied side by side, left to right.
  - Ranges that overlap, or share neither, are refused with the reason, and the clipboard is left as it was.
- **Delete rows** (⌘⌫, the menu, the tab's button): every row any range covers. The menu counts them.
- **"Show rows with these N values"**: offered when every range lies in one and the same column, so ⌘-clicked cells of `status` give a list filter of their values.
- **"Filter by this value", "Hide rows with this value" and the whole-value dialog** need one cell. They are off with several ranges.

The pure parts (`copyBlock`, `cellsOf`, `rowsOf`) are in `src/features/table/ranges.ts`, with unit tests.

## Alternatives considered

- **A list of equal ranges, with no "range being made".** Then the form view, the filter bar and the keyboard would each have to choose one. Keeping the anchor and focus pair as the active range leaves them unchanged.
- **Paste a block into the first or the last range.** It would write somewhere the person may not expect, so it is refused instead. Pasting one value into many is what several ranges are for.
- **Copy ranges that do not line up as separate blocks.** A clipboard holds one table, and a spreadsheet refuses this too.

## Consequences

- `Selection` gains an optional `more`. Code that builds a selection from scratch is unaffected. Code that reads the rows of a selection should use `selectedRowsOf`.
- The grid's paste, copy, clear, Set NULL, delete and filter items work on the list of ranges. With one range they behave as before.

## Licensing

No new dependencies.
