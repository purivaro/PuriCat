# 0037 — Connection groups and colours

## Status

Accepted. Asked for by the owner on 2026-12-12, from the list of what Navicat has and PuriCat does not. Verification is recorded in [TESTING.md](../../TESTING.md), "Results — 2026-12-12 (connection groups and colours)".

## Context

A person with many connections (a server per site, a copy on the laptop, an old system being moved) finds them in one flat list, ordered by name, with favourites on top. Navicat offers groups, which are folders of the connection tree, and a colour per connection that also marks its tabs. PuriCat already labels each connection with an environment (Development, Staging, Production). The label is about risk, and it drives the Production warnings.

## Decision

1. **A group is a name a connection holds** (`group` in the profile), not a record of its own. A group exists while a connection is in it. A new group is made by putting a connection in it, renaming a group moves every connection in it, and ungrouping takes them all out. There are no empty groups to manage, and nothing in the store to migrate: profiles are JSON, and one saved before groups existed reads as having none.

2. **The name is tidied as it is kept**: trimmed, with runs of spaces made one, so that "Web  sites" and "Web sites" are one folder. Empty means no group. At most 60 characters.

3. **The explorer lays out**:
   - favourites first, wherever their group is;
   - then each group, in name order (numbers as numbers), as a folder with its count;
   - then the connections in no group.

   A group folds and unfolds, and what is folded is kept between launches (in the web view's storage, as the open tabs are). While a search is typed, every group with a match is open. A search finds a connection by its group's name too.

4. **The colour is one of a fixed set of nine** (`ConnectionColor`: red, orange, amber, green, teal, blue, violet, pink, gray), each a single fill that reads on the light and the dark theme alike. It shows as a small square beside the connection's name in the tree, in the chip of its tabs, and in the title bar's connection chip. The square is not round, so it is not read as the dot that says whether a connection is open. The colour does not replace the environment label, which keeps its own colour and meaning.

5. **Both are set from the connection's menu** ("Group", with the groups in use, "New group…" and "Take out of the group"; "Color") **or its dialog** (a group field that suggests the groups in use, and the nine swatches). A group's own menu renames it or ungroups it. The name of a new or renamed group is asked in a dialog of PuriCat's own, which says when the name is that of a group that exists (its connections join it).

6. **Neither closes an open session.** Saving a profile closes the session when how it connects changes. The group and the colour are counted as cosmetic, with the name, the label and the favourite, and a unit test says so.

## Alternatives considered

| Option | Why not |
|---|---|
| Groups as their own records (a table, an order, empty groups) | More to keep in step for no need yet. Ordering groups by hand, nesting and empty groups can come later with this field as the starting point |
| Tags as groups | Tags exist and are searched, but a connection can have many. A folder needs exactly one place |
| Any colour (a picker) | A colour that reads on one theme can vanish on the other. Nine fixed fills avoid that, and match across machines |
| Drag and drop into a group | Wanted, and left for later: the menu and the dialog do the same, and are what the keyboard reaches |

## Consequences

- A profile carries two more fields, `group` and `color`, in its JSON. Older versions of PuriCat read such a profile and ignore them; an older version that saves the profile again drops them.
- Duplicating a connection keeps its group and colour.
- Renaming a group saves each of its connections in turn. If one save fails, the ones before it have moved already, and the toast says what failed.

## Licensing

No new dependencies.
