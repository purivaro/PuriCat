import type { ConnectionColor, ConnectionView } from "./types";

/**
 * The colours a connection can be given (`model::ConnectionColor`), each one fill that
 * reads on the light and the dark theme alike (step 9 of the Radix colour scales).
 */
export const CONNECTION_COLORS: Record<ConnectionColor, string> = {
  red: "#e5484d",
  orange: "#f76b15",
  amber: "#ffb224",
  green: "#30a46c",
  teal: "#12a594",
  blue: "#0090ff",
  violet: "#8e4ec6",
  pink: "#d6409f",
  gray: "#8b8d98",
};

export const COLOR_ORDER = Object.keys(CONNECTION_COLORS) as ConnectionColor[];

/** The backend's limit (`model::MAX_GROUP_CHARS`). */
export const MAX_GROUP_CHARS = 60;

/** A group's name as the backend keeps it: trimmed, inner spaces as one. Empty is no group. */
export function cleanGroup(name: string): string | null {
  const clean = name.trim().split(/\s+/).join(" ");
  return clean === "" ? null : clean;
}

const byName = (a: string, b: string) => a.localeCompare(b, undefined, { sensitivity: "base", numeric: true });

/** Every group in use, sorted. A group exists while a connection is in it. */
export function groupNames(connections: Pick<ConnectionView, "group">[]): string[] {
  return [...new Set(connections.flatMap((c) => (c.group ? [c.group] : [])))].sort(byName);
}

export interface Arranged<T> {
  favorites: T[];
  groups: { name: string; items: T[] }[];
  ungrouped: T[];
}

/**
 * How the explorer lays out connections: favourites first (wherever their group is), then
 * each group in name order, then the connections in no group. Each list keeps the order
 * it was given.
 */
export function arrange<T extends { connection: Pick<ConnectionView, "favorite" | "group"> }>(items: T[]): Arranged<T> {
  const favorites = items.filter((v) => v.connection.favorite);
  const rest = items.filter((v) => !v.connection.favorite);
  const names = groupNames(rest.map((v) => v.connection));
  return {
    favorites,
    groups: names.map((name) => ({ name, items: rest.filter((v) => v.connection.group === name) })),
    ungrouped: rest.filter((v) => !v.connection.group),
  };
}
