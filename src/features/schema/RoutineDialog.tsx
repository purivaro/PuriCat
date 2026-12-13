import { Copy, FileCode2, TerminalSquare } from "lucide-react";
import { Dialog } from "radix-ui";
import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { toast } from "sonner";

import { EngineTag, EnvBadge } from "../../components/Brand";
import { Button, Spinner } from "../../components/ui/primitives";
import { clipboard } from "../../lib/clipboard";
import { errorMessage, ipc } from "../../lib/ipc";
import type { TableDefinition } from "../../lib/types";
import { type RoutineTarget, useUi } from "../../stores/ui";
import { useWorkspace } from "../../stores/workspace";

/** The text of a procedure, a function or a trigger, read only: to read, copy or open in a query tab. */
export function RoutineDialog() {
  const target = useUi((s) => s.routineOf);
  const askRoutine = useUi((s) => s.askRoutine);
  return (
    <Dialog.Root open={target !== null} onOpenChange={(open) => !open && askRoutine(null)}>
      <Dialog.Portal>
        <Dialog.Overlay className="animate-fade fixed inset-0 z-50 bg-black/30 backdrop-blur-[2px] dark:bg-black/55" />
        <Dialog.Content
          aria-describedby={undefined}
          data-routine-dialog
          className="animate-pop fixed top-1/2 left-1/2 z-50 flex max-h-[min(92vh,760px)] w-[min(94vw,860px)] -translate-x-1/2 -translate-y-1/2 flex-col rounded-2xl border border-border bg-raised shadow-pop outline-none"
        >
          {target && <Body key={`${target.connection.id}:${target.routine.kind}:${target.routine.id}`} target={target} onDone={() => askRoutine(null)} />}
        </Dialog.Content>
      </Dialog.Portal>
    </Dialog.Root>
  );
}

function Body({ target, onDone }: { target: RoutineTarget; onDone: () => void }) {
  const { t } = useTranslation();
  const { connection, database, routine } = target;
  const [definition, setDefinition] = useState<TableDefinition | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let stale = false;
    ipc
      .routineDefinition(connection.id, database, routine)
      .then((d) => !stale && setDefinition(d))
      .catch((e: unknown) => !stale && setError(errorMessage(e)));
    return () => {
      stale = true;
    };
  }, [connection.id, database, routine]);

  const copy = () =>
    definition &&
    void clipboard
      .write(definition.sql)
      .then(() => toast.success(t("common.copied")))
      .catch((e: unknown) => toast.error(errorMessage(e)));

  return (
    <div className="flex min-h-0 flex-col">
      <div className="flex shrink-0 items-center gap-3 border-b border-border px-5 py-4">
        <FileCode2 className="size-5 shrink-0 text-accent-text" />
        <Dialog.Title className="min-w-0 flex-1 truncate text-[15px] font-semibold">
          {t(`routines.title.${routine.kind}`, { name: routine.name })}
          {routine.arguments !== null && <span className="ml-1 font-mono text-xs font-normal text-fg-muted">({routine.arguments})</span>}
        </Dialog.Title>
        <div className="flex shrink-0 items-center gap-1.5 rounded-lg border border-border px-2 py-1 text-xs">
          <EngineTag engine={connection.engine} />
          <span className="max-w-40 truncate font-medium">{connection.name}</span>
          <EnvBadge environment={connection.environment} />
        </div>
      </div>
      <div className="flex min-h-0 flex-1 flex-col gap-3 px-5 py-4">
        {routine.table && <p className="text-xs text-fg-muted">{t("routines.on", { table: routine.table })}</p>}
        {error ? (
          <p data-routine-error className="rounded-lg bg-danger-soft px-3 py-2 text-[13px] text-danger">
            {error}
          </p>
        ) : !definition ? (
          <div className="flex items-center gap-2 py-8 text-[13px] text-fg-muted">
            <Spinner className="size-4" /> {t("common.loading")}
          </div>
        ) : (
          <>
            <pre
              data-selectable
              data-routine-definition
              tabIndex={0}
              className="min-h-24 flex-1 overflow-auto rounded-lg border border-border bg-sunken px-3 py-2.5 font-mono text-xs leading-relaxed whitespace-pre outline-none focus-visible:ring-2 focus-visible:ring-(--ring)"
            >
              {definition.sql}
            </pre>
            <p className="text-xs leading-relaxed text-fg-subtle">{t(`schema.definitionFrom.${definition.source}`)}</p>
          </>
        )}
      </div>
      <div className="flex shrink-0 items-center justify-end gap-2 border-t border-border px-5 py-3">
        <Dialog.Close asChild>
          <Button variant="ghost">{t("common.close")}</Button>
        </Dialog.Close>
        <Button icon={<Copy className="size-4" />} disabled={!definition} onClick={copy}>
          {t("common.copy")}
        </Button>
        <Button
          variant="primary"
          icon={<TerminalSquare className="size-4" />}
          disabled={!definition}
          onClick={() => {
            if (!definition) return;
            useWorkspace.getState().openSql(connection.id, database, definition.sql);
            onDone();
          }}
        >
          {t("schema.openInQueryTab")}
        </Button>
      </div>
    </div>
  );
}
