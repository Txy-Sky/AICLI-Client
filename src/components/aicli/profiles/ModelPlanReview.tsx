import { useState } from "react";
import { useTranslation } from "react-i18next";
import { APP_DISPLAY_NAME } from "@/components/shell/AppGlyph";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Notice } from "@/components/ui/notice";
import {
  useAicliProfiles,
  useAicliCommitProfileChange,
  useAicliProfilePreview,
} from "@/hooks/useAicliProfiles";
import { aicliApi, isAicliCommandError } from "@/lib/api/aicli";
import type { AppId } from "@/lib/api";
import type { AicliProfileChange, AicliProfileClientSync } from "@/types/aicli";

import { defaultModelPlanId } from "../takeover/clientProfile";
import { aicliProfileName } from "./profileName";

export const planKey = (key: string) => `aicli.modelPlans.${key}`;
export const clientName = (app: string) =>
  APP_DISPLAY_NAME[app as AppId] ?? app;

export function ModelPlanReview({
  change,
  close,
  saved,
}: {
  change: AicliProfileChange;
  close: () => void;
  saved: (id: string, clients: AicliProfileClientSync[]) => void;
}) {
  const { t } = useTranslation();
  const view = useAicliProfiles().data;
  const global = defaultModelPlanId(view);
  const name = (id: string) =>
    aicliProfileName(
      t,
      [...(view?.presets ?? []), ...(view?.profiles ?? [])].find(
        (p) => p.id === id,
      ),
      id,
    );
  const target = "target" in change ? change.target : null;
  const label =
    change.kind === "save"
      ? change.profile.name
      : change.id
        ? name(change.id)
        : t("aicli.profiles.followDefault", { name: name(global) });
  const preview = useAicliProfilePreview(change);
  const commit = useAicliCommitProfileChange();
  const effect = preview.data?.clients.filter((row) => row.affected) ?? [];
  const title =
    change.kind === "delete"
      ? "reviewDelete"
      : change.kind === "save" && !change.target
        ? "reviewSave"
        : "reviewApply";
  const error = commit.error ?? preview.error;
  return (
    <Dialog open onOpenChange={(open) => !open && !commit.isPending && close()}>
      <DialogContent className="sm:max-w-2xl">
        <DialogHeader>
          <DialogTitle>
            {t(planKey(title))} · {label}
          </DialogTitle>
          <DialogDescription>{t(planKey("sessionNote"))}</DialogDescription>
        </DialogHeader>
        <div className="max-h-[50vh] space-y-2 overflow-auto px-6 pb-2">
          {target && (
            <strong>
              {target === "global"
                ? t("aicli.profiles.globalDefault")
                : clientName(target)}
            </strong>
          )}
          {change.kind === "delete" && !!effect.length && (
            <p>
              {t("aicli.profiles.deleteFallback")} ·{" "}
              {name(change.id === global ? "recommended" : global)}
            </p>
          )}
          {preview.isFetching && !preview.data && (
            <p role="status">{t(planKey("loading"))}</p>
          )}
          {error && (
            <Notice
              tone="danger"
              title={t(planKey("operationFailed"))}
              actions={
                <Button
                  type="button"
                  size="compact"
                  variant="neutral"
                  onClick={() => {
                    commit.reset();
                    void preview.refetch();
                  }}
                >
                  {t(planKey("retry"))}
                </Button>
              }
            >
              {isAicliCommandError(error)
                ? t(planKey(`errors.${error.code}`), {
                    defaultValue: error.message,
                  })
                : String(error)}
            </Notice>
          )}
          {!!preview.data && effect.length === 0 && (
            <p className="text-body text-fg-2">
              {change.kind === "delete"
                ? t("aicli.profiles.deleteNoUsers")
                : t(planKey("noClientsChanged"))}
            </p>
          )}
          {effect.map((row) => (
            <div
              key={row.app}
              className="rounded-panel border border-border p-3"
            >
              <div className="flex flex-wrap items-baseline justify-between gap-x-3">
                <strong>{clientName(row.app)}</strong>
                <span className="text-caption text-fg-2">
                  {t(planKey("counts"), {
                    before: row.before.length,
                    after: row.after.length,
                  })}
                </span>
              </div>
              {row.state !== "active" && (
                <p className="m-0 text-caption text-fg-3">
                  {t(
                    planKey(
                      ["taking_over", "releasing"].includes(row.state)
                        ? "busyClient"
                        : "status.future_takeover",
                    ),
                  )}
                </p>
              )}
              {row.issue && (
                <p className="m-0 text-caption text-warning-text">
                  {t(planKey(`errors.${row.issue}`))}
                </p>
              )}
              <details className="mt-1 text-caption text-fg-2">
                <summary className="cursor-pointer">
                  {t(planKey("delta"), {
                    added: row.added.length,
                    removed: row.removed.length,
                    changed: row.changed.length,
                  })}
                </summary>
                <ul className="space-y-1 ps-5">
                  {row.added.map((n) => (
                    <li key={`+${n}`}>+ {n}</li>
                  ))}
                  {row.removed.map((n) => (
                    <li key={`-${n}`}>− {n}</li>
                  ))}
                  {row.changed.map((n) => {
                    const before = row.before.find((r) => r.public_model === n);
                    const after = row.after.find((r) => r.public_model === n);
                    return (
                      <li key={n}>
                        {n} · {before?.upstream_model} (
                        {before?.ordered_groups.join(" › ")}) →{" "}
                        {after?.upstream_model}{" "}
                        {after?.ordered_groups.join(" › ")}
                      </li>
                    );
                  })}
                </ul>
              </details>
            </div>
          ))}
        </div>
        <DialogFooter>
          <Button
            type="button"
            variant="neutral"
            disabled={commit.isPending}
            onClick={close}
          >
            {t("aicli.profiles.cancel")}
          </Button>
          <Button
            type="button"
            variant={change.kind === "delete" ? "destructive" : "solid"}
            disabled={
              !preview.data?.can_commit ||
              preview.isFetching ||
              commit.isPending ||
              !!error
            }
            onClick={() => {
              const version = preview.data?.version;
              if (version)
                commit.mutate(
                  { change, version },
                  {
                    onSuccess: (result) =>
                      saved(result.profile_id, result.clients),
                  },
                );
            }}
          >
            {t(
              planKey(
                commit.isPending
                  ? "committing"
                  : change.kind === "delete"
                    ? "confirmDelete"
                    : change.kind === "save" && !change.target
                      ? "confirmSave"
                      : "confirmApply",
              ),
            )}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

export function ModelPlanResult({
  clients,
  changeClients,
  dismiss,
}: {
  clients: AicliProfileClientSync[];
  changeClients: (next: AicliProfileClientSync[]) => void;
  dismiss: () => void;
}) {
  const { t } = useTranslation();
  const [retrying, setRetrying] = useState<string | null>(null);
  return (
    <Notice
      tone={
        clients.some(
          (c) => c.status === "write_failed" || c.status === "proxy_stopped",
        )
          ? "warning"
          : "neutral"
      }
      title={t(planKey("saved"))}
      onDismiss={dismiss}
      dismissLabel={t("common.close")}
    >
      {!!clients.length && (
        <ul className="m-0 list-none p-0">
          {clients.map((c) => (
            <li key={c.app} className="flex flex-wrap items-center gap-x-2">
              <span>
                {clientName(c.app)} · {t(planKey(`status.${c.status}`))}
              </span>
              {["write_failed", "proxy_stopped"].includes(c.status) && (
                <Button
                  type="button"
                  variant="quiet"
                  size="compact"
                  disabled={!!retrying}
                  onClick={async () => {
                    setRetrying(c.app);
                    try {
                      const updated = await aicliApi.retryProfileClient(c.app);
                      changeClients(
                        clients.map((old) =>
                          old.app === c.app ? updated : old,
                        ),
                      );
                    } catch {
                      changeClients(
                        clients.map((old) =>
                          old.app === c.app
                            ? { ...old, status: "write_failed" }
                            : old,
                        ),
                      );
                    } finally {
                      setRetrying(null);
                    }
                  }}
                >
                  {t(planKey("retry"))}
                </Button>
              )}
            </li>
          ))}
        </ul>
      )}
    </Notice>
  );
}
