import { CircleAlert, ShieldCheck, ShieldQuestion } from "lucide-react";
import { Dialog } from "radix-ui";
import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";

import { Button, Spinner } from "../../components/ui/primitives";
import { cn } from "../../lib/cn";
import { errorMessage, ipc } from "../../lib/ipc";
import type { HostKey, SshTunnel } from "../../lib/types";

type Scan = { status: "reading" } | { status: "read"; key: HostKey } | { status: "error"; message: string };

// A scan is three connections that do not log in, and OpenSSH 9.8 and later shut out an address
// for a while after many of those. So a server is read once at a time and its keys kept for a
// minute: the connection form and the side bar (and React's second run of an effect in
// development) show the same scan. "Retry" reads the keys again.
const SCAN_KEPT_MS = 60_000;
const scans = new Map<string, { at: number; settled: boolean; key: Promise<HostKey> }>();
const scanId = (ssh: SshTunnel) => JSON.stringify([ssh.host, ssh.port ?? null, ssh.user ?? null, ssh.identityFile ?? null]);

function scanOnce(ssh: SshTunnel, again: boolean): Promise<HostKey> {
  const id = scanId(ssh);
  const kept = scans.get(id);
  if (kept && (!kept.settled || (!again && Date.now() - kept.at < SCAN_KEPT_MS))) return kept.key;
  const entry = { at: Date.now(), settled: false, key: ipc.scanSshHostKey(ssh) };
  scans.set(id, entry);
  entry.key.then(
    () => (entry.settled = true),
    () => scans.get(id) === entry && scans.delete(id),
  );
  return entry.key;
}

/**
 * An SSH server PuriCat has not seen before: its key is read and its fingerprint shown, to be
 * compared with the one the server's administrator gives, before it is trusted. Trusting adds
 * it to PuriCat's own known hosts; `onTrusted` then connects again.
 */
export function HostKeyCheck({ ssh, onTrusted, trustLabel }: { ssh: SshTunnel; onTrusted: () => void; trustLabel?: string }) {
  const { t } = useTranslation();
  const [scan, setScan] = useState<Scan>({ status: "reading" });
  const [trusting, setTrusting] = useState(false);
  const [attempt, setAttempt] = useState(0);

  useEffect(() => {
    let current = true;
    setScan({ status: "reading" });
    scanOnce(ssh, attempt > 0).then(
      (key) => current && setScan({ status: "read", key }),
      (e: unknown) => current && setScan({ status: "error", message: errorMessage(e) }),
    );
    return () => {
      current = false;
    };
    // The tunnel's fields, not the object: a parent re-render must not read the key again.
  }, [ssh.host, ssh.port, ssh.user, ssh.identityFile, attempt]); // eslint-disable-line react-hooks/exhaustive-deps

  const trust = async (key: HostKey) => {
    setTrusting(true);
    try {
      await ipc.trustSshHostKey(key.token);
      // The scan's token is used up.
      scans.delete(scanId(ssh));
      onTrusted();
    } catch (e) {
      setScan({ status: "error", message: errorMessage(e) });
    } finally {
      setTrusting(false);
    }
  };

  return (
    <div data-host-key className="flex flex-col gap-2.5 rounded-xl border border-warn/40 bg-warn-soft/60 px-3.5 py-3 text-[13px]">
      <div className="flex items-start gap-2">
        <ShieldQuestion className="mt-0.5 size-4 shrink-0 text-warn" />
        <div className="min-w-0 flex-1">
          <div className="font-semibold text-fg">{t("ssh.unknownTitle")}</div>
          <div className="mt-0.5 text-xs leading-snug text-fg-muted">{t("ssh.unknownBody")}</div>
        </div>
      </div>
      {scan.status === "reading" && (
        <div className="flex items-center gap-2 text-xs text-fg-muted">
          <Spinner className="size-3.5" /> {t("ssh.reading", { host: ssh.host })}
        </div>
      )}
      {scan.status === "error" && (
        <div role="alert" className="flex items-start gap-2 text-xs text-danger">
          <CircleAlert className="mt-px size-3.5 shrink-0" />
          <span data-selectable className="min-w-0 flex-1 break-words">
            {scan.message}{" "}
            <button type="button" className="font-medium underline underline-offset-2" onClick={() => setAttempt((n) => n + 1)}>
              {t("common.retry")}
            </button>
          </span>
        </div>
      )}
      {scan.status === "read" && (
        <>
          <dl className="grid grid-cols-[auto_1fr] gap-x-3 gap-y-1 text-xs">
            <dt className="text-fg-subtle">{t("ssh.server")}</dt>
            <dd data-selectable className="min-w-0 font-mono break-all text-fg">
              {scan.key.host}:{scan.key.port}
            </dd>
            <dt className="text-fg-subtle">{t("ssh.fingerprint", { count: scan.key.fingerprints.length })}</dt>
            <dd className="flex min-w-0 flex-col gap-0.5">
              {scan.key.fingerprints.map((f) => {
                // "ED25519 SHA256:…": the hash moves to its own line whole rather than breaking
                // in the middle, where it is harder to compare with the administrator's.
                const [type, hash] = f.includes(" ") ? [f.slice(0, f.indexOf(" ")), f.slice(f.indexOf(" ") + 1)] : ["", f];
                return (
                  <span key={f} data-selectable data-fingerprint className="font-mono text-fg">
                    {type && <span className="text-fg-muted">{type} </span>}
                    <span className="inline-block max-w-full break-all">{hash}</span>
                  </span>
                );
              })}
            </dd>
          </dl>
          <div className="text-xs leading-snug text-fg-subtle">{t("ssh.howToCheck")}</div>
          <div className="flex justify-end">
            <Button size="sm" variant="primary" loading={trusting} icon={<ShieldCheck className="size-3.5" />} onClick={() => void trust(scan.key)}>
              {trustLabel ?? t("ssh.trust")}
            </Button>
          </div>
        </>
      )}
    </div>
  );
}

/** The same check in its own dialog, for places too narrow to show it (the explorer, a tab). */
export function HostKeyButton({ ssh, name, onTrusted, look = "button" }: { ssh: SshTunnel; name: string; onTrusted: () => void; look?: "button" | "link" }) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  return (
    <>
      {look === "link" ? (
        <button type="button" className="font-medium underline underline-offset-2" onClick={() => setOpen(true)}>
          {t("ssh.check")}
        </button>
      ) : (
        <Button variant="primary" icon={<ShieldQuestion className="size-3.5" />} onClick={() => setOpen(true)}>
          {t("ssh.check")}
        </Button>
      )}
      <Dialog.Root open={open} onOpenChange={setOpen}>
        <Dialog.Portal>
          <Dialog.Overlay className="animate-fade fixed inset-0 z-50 bg-black/30 backdrop-blur-[2px] dark:bg-black/55" />
          <Dialog.Content
            aria-describedby={undefined}
            className={cn(
              "animate-pop fixed top-1/2 left-1/2 z-50 flex w-[min(94vw,520px)] -translate-x-1/2 -translate-y-1/2 flex-col gap-3",
              "rounded-2xl border border-border bg-raised p-4 shadow-pop outline-none",
            )}
          >
            <Dialog.Title className="text-[15px] font-semibold">{t("ssh.checkTitle", { name })}</Dialog.Title>
            {open && (
              <HostKeyCheck
                ssh={ssh}
                trustLabel={t("ssh.trustAndConnect")}
                onTrusted={() => {
                  setOpen(false);
                  onTrusted();
                }}
              />
            )}
            <div className="flex justify-end">
              <Dialog.Close asChild>
                <Button variant="ghost">{t("common.cancel")}</Button>
              </Dialog.Close>
            </div>
          </Dialog.Content>
        </Dialog.Portal>
      </Dialog.Root>
    </>
  );
}
