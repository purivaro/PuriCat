import { CircleAlert, CircleCheck, Eye, EyeOff, KeyRound, LockKeyhole, TriangleAlert } from "lucide-react";
import { type KeyboardEvent, useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";

import { Button, Field, Input, Spinner } from "../../components/ui/primitives";
import { errorMessage, ipc } from "../../lib/ipc";
import type { BackupRun } from "../../lib/types";

/** The fewest characters of a new passphrase: the backend's `crypt::MIN_PASSPHRASE`. */
export const MIN_PASSPHRASE = 12;

/** Whether a backup file is encrypted, from the name PuriCat gave it. */
export const isEncrypted = (file: string | null | undefined) => !!file && file.toLowerCase().endsWith(".age");

/** What is wrong with a new passphrase, as the backend checks it too; `null` when nothing. */
export function passphraseProblem(passphrase: string): "spaces" | "lines" | "short" | null {
  if (/\p{Cc}/u.test(passphrase)) return "lines";
  if (passphrase.trim() !== passphrase) return "spaces";
  if ([...passphrase].length < MIN_PASSPHRASE) return "short";
  return null;
}

/** A password field with a button that shows what was typed. */
function Secret({ value, onChange, shown, onShown, autoFocus, ...rest }: {
  value: string;
  onChange: (v: string) => void;
  shown: boolean;
  onShown: (v: boolean) => void;
  autoFocus?: boolean;
  disabled?: boolean;
  onKeyDown?: (e: KeyboardEvent<HTMLInputElement>) => void;
  "data-passphrase"?: string;
}) {
  const { t } = useTranslation();
  return (
    <div className="relative">
      <Input
        {...rest}
        type={shown ? "text" : "password"}
        value={value}
        autoFocus={autoFocus}
        className="pr-9 font-mono"
        onChange={(e) => onChange(e.target.value)}
      />
      <button
        type="button"
        aria-label={shown ? t("backup.passphraseHide") : t("backup.passphraseShow")}
        onClick={() => onShown(!shown)}
        className="absolute top-1 right-1 flex size-6 items-center justify-center rounded-md text-fg-subtle hover:bg-sunken hover:text-fg"
      >
        {shown ? <EyeOff className="size-3.5" /> : <Eye className="size-3.5" />}
      </button>
    </div>
  );
}

/**
 * Set the passphrase encrypted backups are made with, or change it. It goes to the Keychain
 * and never comes back to the page: typed twice, with what losing it means said first.
 */
export function PassphraseSetter({ changing, disabled, onSaved, onCancel }: { changing: boolean; disabled?: boolean; onSaved: () => void; onCancel?: () => void }) {
  const { t } = useTranslation();
  const [first, setFirst] = useState("");
  const [second, setSecond] = useState("");
  const [shown, setShown] = useState(false);
  const [saving, setSaving] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  const issue = first === "" ? null : passphraseProblem(first);
  const mismatch = second !== "" && second !== first;
  const ready = first !== "" && issue === null && second === first && !saving && !disabled;

  const save = async () => {
    if (!ready) return;
    setSaving(true);
    setProblem(null);
    try {
      await ipc.setBackupPassphrase(first);
      setFirst("");
      setSecond("");
      onSaved();
    } catch (e) {
      setProblem(errorMessage(e));
    } finally {
      setSaving(false);
    }
  };
  const enter = (e: KeyboardEvent<HTMLInputElement>) => {
    if (e.key === "Enter") {
      e.preventDefault();
      void save();
    }
  };

  return (
    <div data-passphrase-setter className="flex flex-col gap-3 rounded-xl border border-border bg-sunken/60 px-3.5 py-3">
      <div className="flex items-center gap-2 text-[13px] font-medium">
        <KeyRound className="size-4 shrink-0 text-accent-text" />
        {t(changing ? "backup.passphraseChangeTitle" : "backup.passphraseSetTitle")}
      </div>
      <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
        <Field label={t("backup.passphrase")}>
          <Secret data-passphrase="new" value={first} onChange={setFirst} shown={shown} onShown={setShown} autoFocus disabled={saving || disabled} onKeyDown={enter} />
        </Field>
        <Field label={t("backup.passphraseAgain")}>
          <Secret data-passphrase="again" value={second} onChange={setSecond} shown={shown} onShown={setShown} disabled={saving || disabled} onKeyDown={enter} />
        </Field>
      </div>
      <div data-passphrase-status className="-mt-1 text-xs leading-snug">
        {issue ? (
          <span className="text-danger">{t(`backup.passphrase_${issue}`, { count: MIN_PASSPHRASE })}</span>
        ) : mismatch ? (
          <span className="text-danger">{t("backup.passphraseMismatch")}</span>
        ) : (
          <span className="text-fg-subtle">{t("backup.passphraseHint", { count: MIN_PASSPHRASE })}</span>
        )}
      </div>
      <div className="flex items-start gap-2 rounded-lg bg-warn-soft px-3 py-2 text-xs leading-relaxed text-warn">
        <TriangleAlert className="mt-px size-3.5 shrink-0" />
        <span>
          {t("backup.passphraseKeep")}
          {changing && ` ${t("backup.passphraseOld")}`}
        </span>
      </div>
      {problem && (
        <div className="flex items-start gap-2 text-xs text-danger">
          <CircleAlert className="mt-px size-3.5 shrink-0" />
          <span data-selectable className="min-w-0 break-words">
            {problem}
          </span>
        </div>
      )}
      <div className="flex items-center justify-end gap-2">
        {onCancel && (
          <Button size="sm" disabled={saving} onClick={onCancel}>
            {t("common.cancel")}
          </Button>
        )}
        <Button size="sm" variant="primary" data-passphrase-save icon={<KeyRound className="size-3.5" />} disabled={!ready} loading={saving} onClick={() => void save()}>
          {t("backup.passphraseSave")}
        </Button>
      </div>
    </div>
  );
}

/** Where a restore of an encrypted backup stands with its passphrase. */
export type Gate =
  /** Not encrypted: nothing to open. */
  | { state: "plain" }
  /** `saved` is `null` while the saved passphrase is tried, else as for `ask`. */
  | { state: "checking"; saved: boolean | null }
  /** The saved passphrase opens it: nothing is sent with the restore. */
  | { state: "saved" }
  /** It needs a passphrase typed; `saved` says whether one is saved that does not open it. */
  | { state: "ask"; saved: boolean; wrong: boolean }
  /** The typed passphrase opens it: it goes with the restore. */
  | { state: "typed"; saved: boolean; passphrase: string }
  | { state: "failed"; message: string };

export const gateReady = (gate: Gate) => gate.state === "plain" || gate.state === "saved" || gate.state === "typed";
export const gatePassphrase = (gate: Gate) => (gate.state === "typed" ? gate.passphrase : null);

/**
 * The passphrase of an encrypted backup, before a restore: the saved one is tried first; when
 * it does not open the file, or none is saved, the passphrase it was made with is asked for
 * and checked (about a second) before the restore can start.
 */
export function useGate(connectionId: string, run: BackupRun): [Gate, (passphrase: string) => void, () => void] {
  const encrypted = isEncrypted(run.file);
  const [gate, setGate] = useState<Gate>(encrypted ? { state: "checking", saved: null } : { state: "plain" });
  const saved = useRef(false);
  const asked = useRef(0);

  useEffect(() => {
    if (!encrypted) return;
    let stale = false;
    ipc
      .checkBackupPassphrase(connectionId, run.id, null)
      .then((c) => {
        if (stale) return;
        saved.current = c.saved;
        setGate(c.opens ? { state: "saved" } : { state: "ask", saved: c.saved, wrong: false });
      })
      .catch((e: unknown) => !stale && setGate({ state: "failed", message: errorMessage(e) }));
    return () => {
      stale = true;
    };
  }, [connectionId, run.id, encrypted]);

  const check = (passphrase: string) => {
    const ask = ++asked.current;
    setGate({ state: "checking", saved: saved.current });
    ipc
      .checkBackupPassphrase(connectionId, run.id, passphrase)
      .then((c) => {
        if (ask !== asked.current) return;
        setGate(c.opens ? { state: "typed", saved: saved.current, passphrase } : { state: "ask", saved: saved.current, wrong: true });
      })
      .catch((e: unknown) => ask === asked.current && setGate({ state: "failed", message: errorMessage(e) }));
  };
  // A changed field: whatever was checked before no longer answers for it.
  const edited = () => {
    asked.current++;
    setGate((g) => (g.state === "typed" || g.state === "checking" || g.state === "ask" ? { state: "ask", saved: saved.current, wrong: false } : g));
  };
  return [gate, check, edited];
}

/** What the restore dialog shows of an encrypted backup's passphrase. Nothing for a plain one. */
export function PassphraseGate({ gate, onCheck, onEdit, disabled }: { gate: Gate; onCheck: (passphrase: string) => void; onEdit: () => void; disabled: boolean }) {
  const { t } = useTranslation();
  const [typed, setTyped] = useState("");
  const [shown, setShown] = useState(false);

  if (gate.state === "plain") return null;
  // Once the saved passphrase did not open it, the field stays: while a typed one is
  // checked, and after it opened the file.
  const asking = gate.state === "ask" || gate.state === "typed" || (gate.state === "checking" && gate.saved !== null);
  const check = () => typed !== "" && gate.state !== "checking" && onCheck(typed);

  return (
    <div data-restore-passphrase={gate.state} className="flex flex-col gap-2 rounded-xl border border-border px-3.5 py-2.5 text-xs">
      <div className="flex items-start gap-2 leading-snug">
        <LockKeyhole className="mt-px size-3.5 shrink-0 text-accent-text" />
        <span className="min-w-0 flex-1 text-fg-muted">
          {gate.state === "saved"
            ? t("restore.passphraseSaved")
            : gate.state === "failed"
              ? t("restore.encrypted")
              : gate.saved === null
                ? t("restore.passphraseLooking")
                : t(gate.saved ? "restore.passphraseOther" : "restore.passphraseNone")}
        </span>
      </div>
      {asking && (
        <div className="flex items-end gap-2">
          <div className="min-w-0 flex-1">
            <Field label={t("restore.passphraseLabel")}>
              <Secret
                data-passphrase="restore"
                value={typed}
                onChange={(v) => {
                  setTyped(v);
                  onEdit();
                }}
                shown={shown}
                onShown={setShown}
                disabled={disabled}
                onKeyDown={(e) => {
                  // Enter checks the passphrase here; it never submits the restore.
                  if (e.key === "Enter") {
                    e.preventDefault();
                    check();
                  }
                }}
              />
            </Field>
          </div>
          <Button data-passphrase-check disabled={disabled || typed === "" || gate.state === "checking"} onClick={check}>
            {t("restore.passphraseCheck")}
          </Button>
        </div>
      )}
      {gate.state === "checking" ? (
        asking && (
          <span className="flex items-center gap-1.5 text-fg-subtle">
            <Spinner className="size-3" /> {t("restore.passphraseChecking")}
          </span>
        )
      ) : gate.state === "typed" ? (
        <span data-passphrase-result="opens" className="flex items-center gap-1.5 text-ok">
          <CircleCheck className="size-3.5 shrink-0" /> {t("restore.passphraseOpens")}
        </span>
      ) : gate.state === "ask" && gate.wrong ? (
        <span data-passphrase-result="wrong" className="flex items-center gap-1.5 text-danger">
          <CircleAlert className="size-3.5 shrink-0" /> {t("restore.passphraseWrong")}
        </span>
      ) : gate.state === "failed" ? (
        <span data-selectable className="flex items-start gap-1.5 text-danger">
          <CircleAlert className="mt-px size-3.5 shrink-0" /> <span className="min-w-0 break-words">{gate.message}</span>
        </span>
      ) : null}
    </div>
  );
}
