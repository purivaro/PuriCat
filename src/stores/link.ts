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
  /**
   * The person's decision on a proposal from the link: run it (the AI panel's approval and
   * impact guard), run what the row limit held back, or turn it down. The backend keeps what
   * became of it, and why an approval ran nothing; the status is read again afterwards.
   */
  decide: (proposalId: string, action: "approve" | "lift" | "reject") => Promise<void>;
}

/** How many proposals wait for the person's decision. */
export const waitingProposals = (status: LinkStatus | null) =>
  status?.proposals.filter((p) => p.state === "pending" || p.state === "heldBack").length ?? 0;

export const useLink = create<LinkState>((set, get) => ({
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
  decide: async (proposalId, action) => {
    try {
      if (action === "reject") await ipc.agentProposalReject(proposalId);
      else await ipc.agentProposalRun(proposalId, action === "lift");
    } catch {
      // Nothing ran: the backend noted why on the proposal, and the card shows it.
    }
    await get().refresh();
  },
}));
