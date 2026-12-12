import { Ban, CircleAlert, CircleCheck, Eye, EyeOff, FolderOpen, Info, KeyRound, Lock, LockOpen, Network, Star, TriangleAlert, X } from "lucide-react";
import { Dialog } from "radix-ui";
import { type FormEvent, useState } from "react";
import { useTranslation } from "react-i18next";
import { toast } from "sonner";

import { ColorSwatch, EngineTag } from "../../components/Brand";
import { Button, Field, IconButton, Input, inputClass, Segmented, Switch } from "../../components/ui/primitives";
import { cn } from "../../lib/cn";
import { fileName } from "../../lib/connection";
import { cleanGroup, COLOR_ORDER, groupNames, MAX_GROUP_CHARS } from "../../lib/connectionGroups";
import { errorMessage, ipc, toAppError } from "../../lib/ipc";
import type { ConnectionProfile, ConnectionView, Engine, Environment, PasswordChange, ServerInfo, SshTunnel, TlsMode } from "../../lib/types";
import { useConnections } from "../../stores/connections";
import { useUi } from "../../stores/ui";
import { HostKeyCheck } from "./HostKeyCheck";

const DEFAULT_PORT: Record<Engine, number> = { mysql: 3306, postgres: 5432, sqlite: 0, sqlserver: 1433 };
const ENGINES: { value: Engine; available: boolean }[] = [
  { value: "mysql", available: true },
  { value: "postgres", available: true },
  { value: "sqlite", available: true },
  { value: "sqlserver", available: true },
];
const ENVIRONMENTS: { value: Environment; selected: string }[] = [
  { value: "development", selected: "text-ok" },
  { value: "staging", selected: "text-info" },
  { value: "production", selected: "text-danger" },
];
const TLS_MODES: TlsMode[] = ["disable", "prefer", "require", "verify-ca", "verify-full"];

function blank(): ConnectionProfile {
  return {
    id: "",
    name: "",
    engine: "mysql",
    environment: "development",
    host: "localhost",
    port: DEFAULT_PORT.mysql,
    username: "",
    database: null,
    file: null,
    tls: "prefer",
    tlsCaPath: null,
    ssh: null,
    readOnly: false,
    favorite: false,
    tags: [],
    group: null,
    color: null,
    connectTimeoutSecs: 10,
    bulkReviewRows: 10,
    createdAt: 0,
    updatedAt: 0,
    lastUsedAt: null,
  };
}

type TestState =
  | { status: "idle" }
  | { status: "running" }
  | { status: "ok"; info: ServerInfo }
  | { status: "error"; message: string; kind: string };

const NO_TUNNEL: SshTunnel = { host: "", port: null, user: null, identityFile: null };

const validPort = (text: string) => /^\d+$/.test(text) && Number(text) >= 1 && Number(text) <= 65535;

export function ConnectionDialog() {
  const target = useUi((s) => s.connectionDialog);
  const close = useUi((s) => s.closeConnectionDialog);
  return (
    <Dialog.Root open={target !== null} onOpenChange={(open) => !open && close()}>
      <Dialog.Portal>
        <Dialog.Overlay className="animate-fade fixed inset-0 z-50 bg-black/30 backdrop-blur-[2px] dark:bg-black/55" />
        <Dialog.Content
          aria-describedby={undefined}
          className="animate-pop fixed top-1/2 left-1/2 z-50 flex max-h-[min(92vh,760px)] w-[min(94vw,620px)] -translate-x-1/2 -translate-y-1/2 flex-col rounded-2xl border border-border bg-raised shadow-pop outline-none"
        >
          {/* Remount per target so the form always starts from that connection's values. */}
          {target !== null && <Form key={target === "new" ? "new" : target.id} existing={target === "new" ? null : target} onDone={close} />}
        </Dialog.Content>
      </Dialog.Portal>
    </Dialog.Root>
  );
}

function Form({ existing, onDone }: { existing: ConnectionView | null; onDone: () => void }) {
  const { t } = useTranslation();
  const [form, setForm] = useState<ConnectionProfile>(() => {
    if (!existing) return blank();
    const { hasPassword: _hasPassword, ...profile } = existing;
    return profile;
  });
  const [password, setPassword] = useState("");
  const [clearPassword, setClearPassword] = useState(false);
  const [showPassword, setShowPassword] = useState(false);
  const [tags, setTags] = useState(form.tags.join(", "));
  const connections = useConnections((s) => s.connections);
  const [port, setPort] = useState(String(form.port));
  const [sshPort, setSshPort] = useState(form.ssh?.port ? String(form.ssh.port) : "");
  const [test, setTest] = useState<TestState>({ status: "idle" });
  // A new SQLite connection starts read-only; once the switch is used, it is left alone.
  const [readOnlyChosen, setReadOnlyChosen] = useState(existing !== null);
  const [picking, setPicking] = useState(false);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const patch = (p: Partial<ConnectionProfile>) => {
    setForm((f) => ({ ...f, ...p }));
    setTest({ status: "idle" }); // a result for other settings would be misleading
  };

  const isFile = form.engine === "sqlite";
  const portNumber = Number(port);
  const portValid = validPort(port);
  // Through SSH: the tunnel needs its server; its port is ssh's own unless given.
  const ssh = isFile ? null : form.ssh;
  const sshPortValid = sshPort === "" || validPort(sshPort);
  // The certificate names the database's host, never the tunnel's local end. SQL Server's
  // driver is told the host to check, so there the name can be verified through a tunnel.
  const nameCheckBlocked = ssh !== null && form.engine !== "sqlserver";
  const tlsBlocked = nameCheckBlocked && form.tls === "verify-full";
  // SQL Server has no read-only session to ask for, and this version never writes to it.
  const noReadOnly = form.engine === "sqlserver";
  const sshComplete = ssh === null || (ssh.host.trim() !== "" && sshPortValid && !tlsBlocked);
  const complete =
    form.name.trim() !== "" &&
    (isFile ? (form.file ?? "").trim() !== "" : form.host.trim() !== "" && form.username.trim() !== "" && portValid && sshComplete);

  const profile = (): ConnectionProfile => ({
    ...form,
    // A file has no host, port, user or default database; the backend clears them too.
    ...(isFile ? { host: "", port: 0, username: "", database: null, ssh: null } : { port: portNumber, file: null }),
    ...(ssh && {
      ssh: {
        host: ssh.host.trim(),
        port: sshPort === "" ? null : Number(sshPort),
        user: ssh.user?.trim() || null,
        identityFile: ssh.identityFile?.trim() || null,
      },
    }),
    tags: tags.split(",").map((s) => s.trim()).filter(Boolean),
    group: cleanGroup(form.group ?? ""),
  });
  const passwordChange = (): PasswordChange =>
    isFile ? { action: "keep" } : clearPassword ? { action: "clear" } : password !== "" ? { action: "set", value: password } : { action: "keep" };

  const patchSsh = (p: Partial<SshTunnel>) => patch({ ssh: { ...(form.ssh ?? NO_TUNNEL), ...p } });

  const chooseEngine = (engine: Engine) => {
    // Follow the engine's default port unless the user typed their own. A file has none.
    if (engine !== "sqlite" && (form.engine === "sqlite" || port === String(DEFAULT_PORT[form.engine]))) setPort(String(DEFAULT_PORT[engine]));
    patch({ engine, ...(engine === "sqlserver" ? { readOnly: false } : readOnlyChosen ? {} : { readOnly: engine === "sqlite" }) });
  };

  const browse = async () => {
    setPicking(true);
    try {
      const file = await ipc.pickDatabaseFile();
      if (file) patch({ file, name: form.name.trim() === "" ? fileName(file) : form.name });
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setPicking(false);
    }
  };

  const runTest = async () => {
    setTest({ status: "running" });
    try {
      setTest({ status: "ok", info: await ipc.testConnection(profile(), passwordChange()) });
    } catch (e) {
      const { kind, message } = toAppError(e);
      setTest({ status: "error", message, kind });
    }
  };
  // An SSH server not seen before: its key is shown to check, instead of only an error.
  const unknownServer = test.status === "error" && test.kind === "host_key" ? profile().ssh : null;

  const submit = async (e: FormEvent) => {
    e.preventDefault();
    if (!complete || saving) return;
    setSaving(true);
    setError(null);
    try {
      await useConnections.getState().save(profile(), passwordChange());
      toast.success(t("connection.saved"));
      onDone();
    } catch (err) {
      setError(errorMessage(err));
      setSaving(false);
    }
  };

  const usesCa = form.tls === "verify-ca" || form.tls === "verify-full";

  return (
    <form onSubmit={(e) => void submit(e)} className="flex min-h-0 flex-col">
      <div className="flex shrink-0 items-center gap-3 border-b border-border py-3 pr-3 pl-5">
        <Dialog.Title className="flex-1 text-[15px] font-semibold">
          {existing ? t("connection.editTitle") : t("connection.newTitle")}
        </Dialog.Title>
        <IconButton label={form.favorite ? t("explorer.unfavorite") : t("explorer.favorite")} active={form.favorite} onClick={() => patch({ favorite: !form.favorite })}>
          <Star className={cn("size-4", form.favorite && "fill-current")} />
        </IconButton>
        <Dialog.Close asChild>
          <IconButton label={t("common.close")}>
            <X className="size-4" />
          </IconButton>
        </Dialog.Close>
      </div>

      <div className="flex min-h-0 flex-1 flex-col gap-4 overflow-y-auto px-5 py-4">
        <div className="flex flex-col gap-1.5">
          <span className="text-xs font-medium text-fg-muted">{t("connection.engine")}</span>
          <div role="radiogroup" aria-label={t("connection.engine")} className="grid grid-cols-2 gap-2">
            {ENGINES.map(({ value, available }) => {
              const selected = form.engine === value;
              return (
                <button
                  key={value}
                  type="button"
                  role="radio"
                  aria-checked={selected}
                  disabled={!available}
                  title={available ? undefined : t("connection.sqlserverNote")}
                  data-engine={value}
                  onClick={() => chooseEngine(value)}
                  className={cn(
                    "flex h-11 items-center gap-2 rounded-xl border px-3 text-left text-[13px] transition-colors",
                    selected ? "border-accent bg-accent-soft font-semibold ring-1 ring-accent" : "border-border-strong hover:bg-sunken",
                    !available && "cursor-not-allowed opacity-55 hover:bg-transparent",
                  )}
                >
                  <EngineTag engine={value} className="size-6 text-[11px]" />
                  <span className="min-w-0 flex-1 truncate">{t(`engine.${value}`)}</span>
                  {!available && (
                    <span className="rounded bg-sunken px-1.5 py-0.5 text-[10px] font-semibold text-fg-muted">{t("common.planned")}</span>
                  )}
                </button>
              );
            })}
          </div>
          {form.engine === "sqlserver" && (
            <p data-sqlserver-note className="flex items-start gap-2 rounded-lg bg-info-soft px-2.5 py-1.5 text-xs leading-snug text-fg">
              <Info className="mt-px size-3.5 shrink-0 text-info" /> {t("connection.sqlserverNote")}
            </p>
          )}
        </div>

        <div className="grid grid-cols-[1fr_auto] items-end gap-3">
          <Field label={t("connection.name")}>
            <Input autoFocus value={form.name} placeholder={t("connection.namePlaceholder")} onChange={(e) => patch({ name: e.target.value })} />
          </Field>
          <div className="flex flex-col gap-1">
            <span className="text-xs font-medium text-fg-muted">{t("connection.environment")}</span>
            <Segmented
              label={t("connection.environment")}
              value={form.environment}
              onChange={(environment) => patch({ environment })}
              options={ENVIRONMENTS.map((e) => ({ value: e.value, label: t(`env.${e.value}`), className: e.selected }))}
            />
          </div>
        </div>

        {isFile && (
          <div className="flex flex-col gap-1">
            <div className="flex items-end gap-2">
              <Field label={t("connection.file")} className="flex-1">
                <Input
                  data-sqlite-file
                  value={form.file ?? ""}
                  placeholder={t("connection.filePlaceholder")}
                  spellCheck={false}
                  autoCapitalize="off"
                  autoCorrect="off"
                  className="font-mono text-xs"
                  onChange={(e) => patch({ file: e.target.value || null })}
                />
              </Field>
              <Button loading={picking} onClick={() => void browse()}>
                {!picking && <FolderOpen className="size-3.5" />} {t("connection.fileBrowse")}
              </Button>
            </div>
            <span className="text-xs leading-snug text-fg-subtle">{t("connection.fileHint")}</span>
          </div>
        )}

        {!isFile && (
          <>
            <div className="grid grid-cols-[1fr_96px] gap-3">
              <Field label={t(ssh ? "connection.hostViaSsh" : "connection.host")}>
                <Input value={form.host} placeholder={ssh ? "127.0.0.1" : "localhost"} onChange={(e) => patch({ host: e.target.value })} />
              </Field>
              <Field label={t("connection.port")}>
                <Input
                  value={port}
                  inputMode="numeric"
                  aria-invalid={!portValid}
                  className={cn("tabular-nums", !portValid && "border-danger focus:border-danger")}
                  onChange={(e) => {
                    setPort(e.target.value.trim());
                    setTest({ status: "idle" });
                  }}
                />
              </Field>
            </div>

            <div className="grid grid-cols-2 gap-3">
              <Field label={t("connection.username")}>
                <Input value={form.username} onChange={(e) => patch({ username: e.target.value })} />
              </Field>
              <Field label={t("connection.database")} optional={t("common.optional")}>
                <Input
                  value={form.database ?? ""}
                  placeholder={t(form.engine === "postgres" ? "connection.databasePlaceholderPg" : "connection.databasePlaceholderMy")}
                  onChange={(e) => patch({ database: e.target.value || null })}
                />
              </Field>
            </div>

            <Field
              label={t("connection.password")}
              hint={
                clearPassword ? (
                  <span className="text-warn">
                    {t("connection.passwordWillClear")}{" "}
                    <button type="button" className="font-medium underline underline-offset-2" onClick={() => setClearPassword(false)}>
                      {t("connection.undo")}
                    </button>
                  </span>
                ) : existing?.hasPassword ? (
                  <span className="inline-flex flex-wrap items-center gap-x-1">
                    <KeyRound className="size-3 shrink-0" /> {t("connection.passwordSaved")}
                    {password === "" && (
                      <button type="button" className="font-medium text-fg-muted underline underline-offset-2" onClick={() => setClearPassword(true)}>
                        {t("connection.passwordClear")}
                      </button>
                    )}
                  </span>
                ) : (
                  t("connection.passwordHint")
                )
              }
            >
              <div className="relative">
                <Input
                  type={showPassword ? "text" : "password"}
                  value={password}
                  disabled={clearPassword}
                  placeholder={existing?.hasPassword && !clearPassword ? "••••••••" : undefined}
                  className="pr-9"
                  onChange={(e) => {
                    setPassword(e.target.value);
                    setTest({ status: "idle" });
                  }}
                />
                <button
                  type="button"
                  aria-label={showPassword ? t("connection.hide") : t("connection.show")}
                  onClick={() => setShowPassword((v) => !v)}
                  className="absolute top-1 right-1 flex size-6 items-center justify-center rounded-md text-fg-subtle hover:bg-sunken hover:text-fg"
                >
                  {showPassword ? <EyeOff className="size-3.5" /> : <Eye className="size-3.5" />}
                </button>
              </div>
            </Field>

            <fieldset data-ssh className="flex flex-col gap-3 rounded-xl border border-border p-3.5">
              <legend className="px-1 text-xs font-semibold text-fg-muted">{t("connection.ssh")}</legend>
              <div className="flex items-center gap-3">
                <div className="flex size-8 shrink-0 items-center justify-center rounded-lg bg-sunken text-fg-muted">
                  <Network className="size-4" />
                </div>
                <div className="min-w-0 flex-1">
                  <div className="text-[13px] font-medium">{t("connection.sshUse")}</div>
                  <div className="text-xs leading-snug text-fg-subtle">{t("connection.sshHint")}</div>
                </div>
                <Switch checked={ssh !== null} onChange={(on) => patch({ ssh: on ? NO_TUNNEL : null })} label={t("connection.sshUse")} />
              </div>
              {ssh && (
                <>
                  <div className="grid grid-cols-[1fr_96px] gap-3">
                    <Field label={t("connection.sshHost")}>
                      <Input
                        data-ssh-host
                        value={ssh.host}
                        placeholder={t("connection.sshHostPlaceholder")}
                        spellCheck={false}
                        autoCapitalize="off"
                        autoCorrect="off"
                        onChange={(e) => patchSsh({ host: e.target.value })}
                      />
                    </Field>
                    <Field label={t("connection.port")}>
                      <Input
                        data-ssh-port
                        value={sshPort}
                        placeholder="22"
                        inputMode="numeric"
                        aria-invalid={!sshPortValid}
                        className={cn("tabular-nums", !sshPortValid && "border-danger focus:border-danger")}
                        onChange={(e) => {
                          setSshPort(e.target.value.trim());
                          setTest({ status: "idle" });
                        }}
                      />
                    </Field>
                  </div>
                  <div className="grid grid-cols-2 gap-3">
                    <Field label={t("connection.sshUser")} optional={t("common.optional")}>
                      <Input
                        data-ssh-user
                        value={ssh.user ?? ""}
                        placeholder={t("connection.sshUserPlaceholder")}
                        spellCheck={false}
                        autoCapitalize="off"
                        autoCorrect="off"
                        onChange={(e) => patchSsh({ user: e.target.value || null })}
                      />
                    </Field>
                    <Field label={t("connection.sshKey")} optional={t("common.optional")}>
                      <Input
                        data-ssh-key
                        value={ssh.identityFile ?? ""}
                        placeholder="~/.ssh/id_ed25519"
                        spellCheck={false}
                        autoCapitalize="off"
                        autoCorrect="off"
                        className="font-mono text-xs"
                        onChange={(e) => patchSsh({ identityFile: e.target.value || null })}
                      />
                    </Field>
                  </div>
                  <div className="text-xs leading-snug text-fg-subtle">{t("connection.sshKeysOnly")}</div>
                </>
              )}
            </fieldset>
          </>
        )}

        <fieldset className="flex flex-col gap-3 rounded-xl border border-border p-3.5">
          <legend className="px-1 text-xs font-semibold text-fg-muted">{t("connection.security")}</legend>
          {!isFile && (
            <Field label={t("connection.tls")}>
              <select value={form.tls} onChange={(e) => patch({ tls: e.target.value as TlsMode })} className={inputClass}>
                {TLS_MODES.map((m) => (
                  <option key={m} value={m} disabled={nameCheckBlocked && m === "verify-full"}>
                    {t(`connection.tlsMode.${m}`)}
                  </option>
                ))}
              </select>
            </Field>
          )}
          {!isFile && form.engine === "sqlserver" && <p className="text-xs leading-snug text-fg-subtle">{t("connection.sqlserverTls")}</p>}
          {tlsBlocked && (
            <div className="flex items-center gap-2 rounded-lg bg-warn-soft px-2.5 py-1.5 text-xs text-warn">
              <TriangleAlert className="size-3.5 shrink-0" /> {t("connection.sshNoVerifyFull")}
            </div>
          )}
          {!isFile && usesCa && (
            <Field label={t("connection.tlsCa")} optional={t("common.optional")}>
              <Input
                value={form.tlsCaPath ?? ""}
                placeholder={t("connection.tlsCaPlaceholder")}
                className="font-mono text-xs"
                onChange={(e) => patch({ tlsCaPath: e.target.value || null })}
              />
            </Field>
          )}
          <div className="flex items-center gap-3">
            <div className="flex size-8 shrink-0 items-center justify-center rounded-lg bg-sunken text-fg-muted">
              {form.readOnly ? <Lock className="size-4" /> : <LockOpen className="size-4" />}
            </div>
            <div className="min-w-0 flex-1">
              <div className="text-[13px] font-medium">{t("connection.readOnly")}</div>
              <div className="text-xs leading-snug text-fg-subtle">
                {t(isFile ? "connection.readOnlyHintFile" : noReadOnly ? "connection.readOnlyHintSqlserver" : "connection.readOnlyHint")}
              </div>
            </div>
            <Switch
              checked={form.readOnly}
              disabled={noReadOnly}
              onChange={(readOnly) => {
                setReadOnlyChosen(true);
                patch({ readOnly });
              }}
              label={t("connection.readOnly")}
            />
          </div>
          <div className="flex items-center gap-3">
            <div className="min-w-0 flex-1">
              <div className="text-[13px] font-medium">{t("connection.reviewRows")}</div>
              <div className="text-xs leading-snug text-fg-subtle">{t("connection.reviewRowsHint")}</div>
            </div>
            {/* The input is as wide as its box: the width belongs on the box. */}
            <div className="w-20 shrink-0">
              <Input
                value={String(form.bulkReviewRows)}
                inputMode="numeric"
                aria-label={t("connection.reviewRows")}
                className="text-right tabular-nums"
                onChange={(e) => {
                  const n = Number(e.target.value.replace(/\D/g, "").slice(0, 5));
                  setForm((f) => ({ ...f, bulkReviewRows: n }));
                }}
              />
            </div>
          </div>
          {form.environment === "production" && !form.readOnly && !noReadOnly && (
            <div className="flex items-center gap-2 rounded-lg bg-warn-soft px-2.5 py-1.5 text-xs text-warn">
              <TriangleAlert className="size-3.5 shrink-0" /> {t("connection.prodWarning")}
            </div>
          )}
        </fieldset>

        <Field label={t("connection.tags")} optional={t("common.optional")}>
          <Input value={tags} placeholder={t("connection.tagsPlaceholder")} onChange={(e) => setTags(e.target.value)} />
        </Field>

        <div className="grid grid-cols-[1fr_auto] items-start gap-3">
          <Field label={t("groups.field")} optional={t("common.optional")}>
            <Input
              data-connection-group-field
              list="puricat-connection-groups"
              value={form.group ?? ""}
              maxLength={MAX_GROUP_CHARS + 20}
              placeholder={t("groups.fieldPlaceholder")}
              onChange={(e) => patch({ group: e.target.value })}
            />
            <datalist id="puricat-connection-groups">
              {groupNames(connections).map((g) => (
                <option key={g} value={g} />
              ))}
            </datalist>
          </Field>
          <div className="flex flex-col gap-1">
            <span id="connection-color-label" className="text-xs font-medium text-fg-muted">
              {t("colors.field")}
            </span>
            <div role="radiogroup" aria-labelledby="connection-color-label" data-connection-color-field className="flex h-[34px] items-center gap-1">
              {[null, ...COLOR_ORDER].map((color) => {
                const chosen = (form.color ?? null) === color;
                return (
                  <button
                    key={color ?? "none"}
                    type="button"
                    role="radio"
                    aria-checked={chosen}
                    aria-label={t(color ? `colors.${color}` : "colors.none")}
                    title={t(color ? `colors.${color}` : "colors.none")}
                    onClick={() => patch({ color })}
                    className={cn(
                      "flex size-6 items-center justify-center rounded-md outline-none focus-visible:ring-2 focus-visible:ring-(--ring)",
                      chosen ? "bg-accent-soft ring-1 ring-accent" : "hover:bg-sunken",
                    )}
                  >
                    {color ? <ColorSwatch color={color} className="size-3.5" /> : <Ban className="size-3.5 text-fg-subtle" />}
                  </button>
                );
              })}
            </div>
          </div>
        </div>

        <div aria-live="polite">
          {test.status === "ok" && (
            <div data-test-result="ok" className="flex items-start gap-2 rounded-lg bg-ok-soft px-3 py-2 text-[13px] text-ok">
              <CircleCheck className="mt-0.5 size-4 shrink-0" />
              <span data-selectable className="min-w-0 flex-1">
                {t("connection.testOk", { engine: t(`engine.${test.info.engine}`), version: test.info.version, ms: test.info.connectMs })}
                {test.info.tls !== null && <> · {test.info.tls ? t("connection.tlsOn") : t("connection.tlsOff")}</>}
              </span>
            </div>
          )}
          {unknownServer && !error && <HostKeyCheck ssh={unknownServer} trustLabel={t("ssh.trustAndTest")} onTrusted={() => void runTest()} />}
          {((test.status === "error" && !unknownServer) || error) && (
            <div role="alert" data-test-result="error" className="flex items-start gap-2 rounded-lg bg-danger-soft px-3 py-2 text-[13px] text-danger">
              <CircleAlert className="mt-0.5 size-4 shrink-0" />
              <span data-selectable className="min-w-0 flex-1 break-words">
                {error ?? (test.status === "error" ? test.message : "")}
              </span>
            </div>
          )}
        </div>
      </div>

      <div className="flex shrink-0 items-center gap-2 border-t border-border px-5 py-3">
        <Button loading={test.status === "running"} disabled={!complete} onClick={() => void runTest()}>
          {test.status === "running" ? t("connection.testing") : t("connection.test")}
        </Button>
        <div className="flex-1" />
        <Dialog.Close asChild>
          <Button variant="ghost">{t("common.cancel")}</Button>
        </Dialog.Close>
        <Button type="submit" variant="primary" loading={saving} disabled={!complete}>
          {existing ? t("common.save") : t("connection.create")}
        </Button>
      </div>
    </form>
  );
}
