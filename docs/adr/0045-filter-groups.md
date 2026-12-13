# 0045 — Row filter conditions in brackets

## Status

Accepted. Asked for by the owner on 2026-12-12, from the list of what PuriCat has and could do more of ("filters: conditions with brackets or groups"). Verification is recorded in [TESTING.md](../../TESTING.md), "Results — 2026-12-13 (filter brackets)".

## Context

A table's row filter is a list of conditions that must all hold, or of which any one must. A question as common as "cancelled orders that are large or on this list" (`a AND (b OR c)`) could not be asked. It needed a query tab. Navicat's filter builder nests groups of conditions with their own AND or OR.

## Decision

1. **A condition may carry a group number.** Conditions with the same number are one condition in brackets, joined the other way from the bar's choice: "or" when the rows must meet all conditions, "and" when they must meet any. That gives `a AND (b OR c)` and `a OR (b AND c)`, the two shapes brackets add to one list. A group in the same way as the bar would be no group at all.

2. **One level.** A group holds conditions, not groups. With the bar's own all/any, one level already gives both shapes above. Deeper nesting is a query's job; a query tab is one click away.

3. **In the bar**:
   - Each condition after the first has a bracket button. Pressed, it puts the condition in brackets with the one above.
   - The joining word inside the brackets changes, and `(` and `)` are drawn around the group.
   - Groups are rows next to each other: joining a row merges its group into the one above; taking a row out splits the rows below it into a group of their own.
   - A group of one row, or one with a single condition sent (the others switched off or not written), is sent as a plain condition.

4. **The SQL**:
   - A group is written where its first condition is, as `((a) OR (b))`; its conditions are built in that order, so MySQL's and SQLite's positional placeholders meet their values.
   - Without group numbers, the text and the values are exactly what they were. Filters from a cell's menu and tables opened filtered by Find are unchanged.

## Alternatives considered

| Option | Why not |
|---|---|
| Nested groups, each with its own AND / OR | A tree editor in a one-line-per-condition bar; the one level with the other word covers the shapes asked for |
| A free-text WHERE clause | The bar's conditions are built and bound by the backend, never pasted text; a query tab is for text |
| Groups anywhere in the list | Brackets around rows that are not next to each other read wrongly; the bar keeps them next to each other |

## Consequences

- `RowFilter` / `Filter` gain an optional `group`; everything that sends filters without it is unchanged.
- The bar has one more control per condition, and its add row moves right to line up with the columns.

## Licensing

No new dependencies.
