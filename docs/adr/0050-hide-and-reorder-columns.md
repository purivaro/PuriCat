# 0050 — Hiding and reordering the grid's columns

## Status

Accepted. The owner chose this on 2026-12-12, from the gap list against Navicat ("Grid: hide or reorder columns; multi-range selection"). It was started on 2026-12-14 ("ทำต่อ"). Multi-range selection, the other half of that item, is a later change. Pinned (frozen) key columns, which the master requirements also list, are not part of this one. Verification is recorded in [TESTING.md](../../TESTING.md), "Results — 2026-12-14 (hiding and reordering columns)".

## Context

A wide table is read through a few of its columns at a time, and the grid showed every column in the table's own order. Navicat, DBeaver and the spreadsheets people paste from all let a column be hidden or dragged elsewhere.

The grid ([ADR 0006](0006-data-grid.md)) addresses a cell by its row and its column's index in the page (`page.columns`). The staged edits, the selection, the form view, the filter bar's suggested column, the cell dialog and the change set sent at Save all use that index. A range of cells was a range of indexes: the cells from column 2 to column 4 were columns 2, 3 and 4. Once a column can be hidden or moved, the columns between two others on screen are no longer the indexes between theirs. That is where a careless change would write a pasted value into a column nobody sees.

## Decision

### 1. Columns keep their index; only the grid speaks of positions on screen

A cell is still addressed by its column's index in the page, everywhere outside the grid. The layout says which columns are shown and in what order:

- `order`: every column index once, in the order shown. A hidden column keeps its place.
- `hidden`: the indexes not shown. At least one column always stays shown.
- `signature`: the page's column names. A layout made for other columns is not applied.

The grid turns the layout into a list of the columns shown (`view`) and each column's place in it (`pos`). Within the grid, a range runs between two positions on screen, and the columns it covers are `view[left..right]`. Every operation on a range goes through that list. These operations are copy, paste, clear, Set NULL, select all, the row gutter, the arrow keys, Home and End, Tab (in the grid and in the editor), scrolling to the focused cell, "Filter by this value" and "Show rows with these values".

The pure functions are in `src/features/table/columns.ts`, with their own unit tests.

### 2. What touches cells touches only what is shown

- **Copy** copies the columns shown, in the order shown.
- **Paste** fills the columns shown from the first selected one, left to right. A value that would land past the last column shown is reported as not pasted, as before at the table's right edge. It is never written to a hidden column. `pasteMatrix` is given the columns to fill, instead of counting indexes up from the first.
- **Clear and Set NULL** change the cells of the columns shown inside the selection.
- **Select all** selects the columns shown.

A column with staged edits can be hidden. Its edits stay staged and are saved, and the review at Save lists them like any other.

### 3. Everything else reads the table as it is

Hiding or moving a column changes the grid only. Sorting, filtering, paging, the row count, Save, export, table and database copy, data compare, the form view and the AI tools all see every column in the table's order. A hidden column can still be the sort or a filter's column: the filter bar lists every column, and the corner button says how many are hidden.

### 4. Kept by the tab, for as long as it is open

A table's tab keeps the layout above the grid. The layout lasts through paging, sorting, filtering, refreshing and saving, and through switching to the form or the structure and back. When the table's columns change (another name, a column added), the layout does not fit and the grid starts afresh. It is not kept across a restart, as filters are not.

A query tab's result grid keeps its own layout for as long as it shows that result.

### 5. Where it is done

- **The corner button**, above the row numbers, opens the column chooser. The chooser lists every column in the order shown, ticked when shown, with its type. Each column has buttons to move it up or down. A search field appears above the list for tables of more than eight columns, and moving is off while the list is narrowed. "Show all" and "Reset order" sit at the bottom. When columns are hidden, the button turns accent-coloured and shows their number.
- **A header's right-click menu** offers to hide its column, move it left or right among the columns shown, choose columns, show all columns, and reset the order.
- **A header dragged sideways** moves its column. A mark shows where it would land. The drag starts only after the pointer has moved 6 pixels, so a click still sorts. The sort button is no longer `disabled` when sorting is locked (it is `aria-disabled`, and its click does nothing). A disabled button takes no pointer events, and a header must stay draggable while edits are pending.

## Alternatives considered

- **Keep the selection in positions on screen.** Then the selection's column would mean another column after every move. The form view, the filter bar's suggestion and the parent's "add row" would all need the layout to read it. Keeping indexes outside the grid confines the change to one component.
- **Rebuild the page with its columns reordered.** It would make the grid's arithmetic unchanged, but every staged edit, the change set and the form would then speak of a different page. A pasted value would be one mapping away from the wrong column.
- **Remember the layout per table, across restarts.** It needs a settings format and an answer to what happens when the table changes. Filters are not remembered either. It can come later, together with them.
- **Pinned (frozen) columns.** They need sticky cells with their own backgrounds and offsets. They are a separate change, and the owner's item did not name them.

## Consequences

- `DataGrid` takes an optional `layout` / `onLayout`. Without them it keeps the layout itself, as the query tab's grid does.
- `rangeOf` gives the rows of a selection and the indexes of its two end columns. Inside the grid, the columns between them come from the layout.
- `pasteMatrix` takes an optional list of the columns to fill. Without it, it fills the page's columns from the first, as before.
- The header's sort button is `aria-disabled` rather than `disabled` when sorting is locked.
- The end-to-end test hides `city` between `name` and `email`, drags and moves columns, and pastes two values at `name`. It then reads back by SQL that `email`, not `city`, changed.

## Licensing

No new dependencies.
