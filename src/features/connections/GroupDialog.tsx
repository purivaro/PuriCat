import { FolderPen, FolderPlus } from "lucide-react";
import { Dialog } from "radix-ui";
import { type FormEvent, useState } from "react";
import { useTranslation } from "react-i18next";
import { toast } from "sonner";

import { Button, Field, Input } from "../../components/ui/primitives";
import { cleanGroup, groupNames, MAX_GROUP_CHARS } from "../../lib/connectionGroups";
import { errorMessage } from "../../lib/ipc";
import { useConnections } from "../../stores/connections";
import { type GroupTask, useUi } from "../../stores/ui";

/**
 * The name of a group of connections: a new group for one connection (from its menu), or
 * another name for a group (from the group's menu). A group exists while a connection is in
 * it, so a new one is made by putting the connection in it.
 */
export function GroupDialog() {
  const task = useUi((s) => s.groupTask);
  const askGroup = useUi((s) => s.askGroup);
  const [busy, setBusy] = useState(false);
  return (
    <Dialog.Root open={task !== null} onOpenChange={(open) => !open && !busy && askGroup(null)}>
      <Dialog.Portal>
        <Dialog.Overlay className="animate-fade fixed inset-0 z-50 bg-black/30 backdrop-blur-[2px] dark:bg-black/55" />
        <Dialog.Content
          data-group-dialog
          onOpenAutoFocus={(e) => {
            e.preventDefault();
            (e.currentTarget as HTMLElement).querySelector("input")?.select();
          }}
          className="animate-pop fixed top-1/2 left-1/2 z-50 w-[min(92vw,420px)] -translate-x-1/2 -translate-y-1/2 rounded-2xl border border-border bg-raised p-5 shadow-pop outline-none"
        >
          {task && <Form key={JSON.stringify(task)} task={task} busy={busy} onBusy={setBusy} onDone={() => askGroup(null)} />}
        </Dialog.Content>
      </Dialog.Portal>
    </Dialog.Root>
  );
}

function Form({ task, busy, onBusy, onDone }: { task: GroupTask; busy: boolean; onBusy: (b: boolean) => void; onDone: () => void }) {
  const { t } = useTranslation();
  const connections = useConnections((s) => s.connections);
  const subject = task.kind === "new" ? connections.find((c) => c.id === task.connectionId) : null;
  const [name, setName] = useState(task.kind === "rename" ? task.from : "");
  const clean = cleanGroup(name);
  const tooLong = (clean ?? "").length > MAX_GROUP_CHARS;
  // Renaming onto a group that exists, or "new" with an existing name, joins that group.
  const existing = groupNames(connections).filter((g) => task.kind === "new" || g !== task.from);
  const joins = clean !== null && existing.includes(clean);
  const unchanged = task.kind === "rename" && clean === task.from;
  const ready = clean !== null && !tooLong && !unchanged && !busy;

  const submit = async (e: FormEvent) => {
    e.preventDefault();
    if (!ready || clean === null) return;
    onBusy(true);
    try {
      if (task.kind === "new") await useConnections.getState().setGroup(task.connectionId, clean);
      else await useConnections.getState().renameGroup(task.from, clean);
      onDone();
    } catch (err) {
      toast.error(errorMessage(err));
    } finally {
      onBusy(false);
    }
  };

  const Icon = task.kind === "new" ? FolderPlus : FolderPen;
  return (
    <form onSubmit={(e) => void submit(e)}>
      <div className="flex gap-3.5">
        <div className="flex size-10 shrink-0 items-center justify-center rounded-xl bg-accent-soft text-accent-text">
          <Icon className="size-5" />
        </div>
        <div className="min-w-0 flex-1">
          <Dialog.Title className="text-[15px] leading-snug font-semibold break-words">
            {task.kind === "new" ? t("groups.newTitle", { name: subject?.name ?? "" }) : t("groups.renameTitle", { name: task.from })}
          </Dialog.Title>
          <Dialog.Description className="mt-1 text-[13px] leading-relaxed text-fg-muted">
            {task.kind === "new" ? t("groups.newBody") : t("groups.renameBody")}
          </Dialog.Description>
        </div>
      </div>
      <Field label={t("groups.name")} className="mt-4">
        <Input
          value={name}
          maxLength={MAX_GROUP_CHARS + 20}
          placeholder={t("groups.placeholder")}
          aria-invalid={tooLong || undefined}
          onChange={(e) => setName(e.target.value)}
        />
      </Field>
      <p data-group-hint className="mt-1.5 min-h-[18px] text-xs leading-relaxed text-fg-subtle">
        {tooLong ? (
          <span className="text-danger">{t("groups.tooLong", { max: MAX_GROUP_CHARS })}</span>
        ) : joins ? (
          t("groups.joins", { name: clean })
        ) : null}
      </p>
      <div className="mt-4 flex justify-end gap-2">
        <Dialog.Close asChild>
          <Button variant="ghost" disabled={busy}>
            {t("common.cancel")}
          </Button>
        </Dialog.Close>
        <Button type="submit" variant="primary" loading={busy} disabled={!ready}>
          {task.kind === "new" ? t("groups.create") : t("groups.save")}
        </Button>
      </div>
    </form>
  );
}
