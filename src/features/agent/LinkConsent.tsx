import { FolderLock } from "lucide-react";
import { AlertDialog } from "radix-ui";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { toast } from "sonner";

import { Button } from "../../components/ui/primitives";
import { ipc } from "../../lib/ipc";
import { useLink } from "../../stores/link";

/**
 * A Claude Code session in a folder PuriCat has not seen made its first call. Any program
 * running as this user can claim a folder, so "Not now" is where the focus starts and where
 * Esc leads; a stray Enter never allows.
 */
export function LinkConsent() {
  const { t } = useTranslation();
  const asking = useLink((s) => s.status?.asking[0] ?? null);
  const shared = useLink((s) => s.status?.connections.filter((c) => c.level !== null).length ?? 0);
  const [busy, setBusy] = useState(false);

  const answer = (allow: boolean) => {
    if (!asking) return;
    setBusy(true);
    void useLink
      .getState()
      .apply(() => (allow ? ipc.linkAllowFolder(asking.folder) : ipc.linkDeclineFolder(asking.folder)))
      .then((failed) => failed && toast.error(failed))
      .finally(() => setBusy(false));
  };

  return (
    <AlertDialog.Root open={asking !== null} onOpenChange={(open) => !open && !busy && answer(false)}>
      <AlertDialog.Portal>
        <AlertDialog.Overlay className="animate-fade fixed inset-0 z-50 bg-black/30 backdrop-blur-[2px] dark:bg-black/55" />
        <AlertDialog.Content
          data-link-consent
          className="animate-pop fixed top-1/2 left-1/2 z-50 w-[min(92vw,460px)] -translate-x-1/2 -translate-y-1/2 rounded-2xl border border-border bg-raised p-5 shadow-pop outline-none"
        >
          <div className="flex gap-3.5">
            <div className="flex size-10 shrink-0 items-center justify-center rounded-xl bg-accent-soft text-accent-text">
              <FolderLock className="size-5" />
            </div>
            <div className="min-w-0 flex-1">
              <AlertDialog.Title className="text-[15px] leading-snug font-semibold">{t("link.consent.title")}</AlertDialog.Title>
              <div data-selectable className="mt-2 rounded-lg bg-sunken px-3 py-2">
                <div data-link-consent-folder className="font-mono text-[12px] leading-relaxed break-all">
                  {asking?.folder}
                </div>
                <div className="mt-0.5 text-[11px] text-fg-subtle">{t("link.consent.client", { client: asking?.client ?? "" })}</div>
              </div>
              <AlertDialog.Description className="mt-2.5 text-[13px] leading-relaxed text-fg-muted">
                {shared === 0 ? t("link.consent.nothingShared") : t("link.consent.body", { count: shared })}
              </AlertDialog.Description>
              <p className="mt-2 text-xs leading-relaxed text-fg-subtle">{t("link.consent.notALock")}</p>
            </div>
          </div>
          <div className="mt-5 flex justify-end gap-2">
            <AlertDialog.Cancel asChild>
              <Button variant="ghost" disabled={busy}>
                {t("link.notNow")}
              </Button>
            </AlertDialog.Cancel>
            <Button variant="primary" loading={busy} onClick={() => answer(true)} data-link-allow>
              {t("link.consent.allow")}
            </Button>
          </div>
        </AlertDialog.Content>
      </AlertDialog.Portal>
    </AlertDialog.Root>
  );
}
