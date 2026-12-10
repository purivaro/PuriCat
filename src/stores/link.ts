import { create } from "zustand";

import { errorMessage, ipc } from "../lib/ipc";
import type { LinkStatus } from "../lib/types";

/** The Claude Code link (ADR 0033): the backend's status, refreshed on `link-changed`. */
interface LinkState {
  status: LinkStatus | null;
  /** Counts the changes seen, so the panel knows when to read the calls again. */
  changes: number;
  /** The link panel. */
  open: boolean;
  setOpen: (open: boolean) => void;
  refresh: () => Promise<void>;
  /** Run a command that answers with the new status. Returns the error message, if any. */
  apply: (change: () => Promise<LinkStatus>) => Promise<string | null>;
}

export const useLink = create<LinkState>((set) => ({
  status: null,
  changes: 0,
  open: false,
  setOpen: (open) => set({ open }),
  refresh: async () => {
    try {
      const status = await ipc.linkStatus();
      set((s) => ({ status, changes: s.changes + 1 }));
    } catch {
      // Outside the app (the browser preview) there is no backend: nothing to show.
    }
  },
  apply: async (change) => {
    try {
      const status = await change();
      set((s) => ({ status, changes: s.changes + 1 }));
      return null;
    } catch (e) {
      return errorMessage(e);
    }
  },
}));
