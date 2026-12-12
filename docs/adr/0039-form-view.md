# 0039 — Form view: one row at a time

## Status

Accepted. Asked for by the owner on 2026-12-12, from the list of what Navicat has and PuriCat does not. Verification is recorded in [TESTING.md](../../TESTING.md), "Results — 2026-12-13 (form view)".

## Context

A table of forty columns is read in the grid by scrolling sideways, and a long text is a cut cell. Navicat offers a form view: one record at a time, a field per column. PuriCat's edits are staged in the table tab ([ADR 0013](0013-staged-edits-and-optimistic-saves.md)): the grid builds a `Pending` value, and Save turns it into one transaction after the review.

## Decision

1. **A third view of the table tab**, "Form" between "Data" and "Structure". It shows the row of the grid's selection (the first row when nothing is selected): each column's name, type, key, "generated" and NOT NULL, and its value in a field. A text that runs over a line or 80 characters is in a multi-line field.

2. **The same staged edits and selection as the grid**, not a second editing path. A field's change goes through the grid's own `setCells` with the grid's `typedValue`. So the same rules hold: an empty field is NULL for a nullable non-text column, the change is dropped when it matches the original, and a field the grid would not let be edited (a generated column, a row without a complete key, a row to be deleted, a read-only table) is read-only here, saying why. Save, Discard, Undo, the review and the unsaved-edits guards are the table's own. Moving between the grid and the form keeps the row.

3. **A change is staged when the field loses focus, or on Enter** (⌘Enter in a multi-line field); Escape gives the typing up. Staging per keystroke would make Undo take back one letter at a time.

4. **Rows**: Previous and Next, and ⌥↑ / ⌥↓ from anywhere in the form, the fields included, within the loaded page and the new rows; the footer's paging moves pages as before. The row is marked new, edited or to be deleted.

5. **NULL has its own button** on a nullable field, as the grid's "Set to NULL". A value cut for preview is not editable in the field: its button opens the cell dialog, which reads it whole by the row's key and stages the edit with the complete original (as in the grid).

## Alternatives considered

| Option | Why not |
|---|---|
| A form that saves on its own | Two ways to write a row, with different rules and no review |
| Staging on every keystroke | Undo by the letter; and a half-typed number would be refused mid-typing by nothing, then by the server at Save |
| A side panel beside the grid | Narrows the grid for every table; the footer's switch is where the other views are |

## Consequences

- The form is as wide as its fields, at most 48 rem: a very long text is read in a multi-line field of up to eight lines, or whole in the cell dialog.
- Insert a row from the form ("Add row" in the toolbar), and the form moves to it.

## Licensing

No new dependencies.
