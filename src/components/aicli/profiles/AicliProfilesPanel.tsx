import { useState } from "react";
import { useTranslation } from "react-i18next";
import { ArrowLeft, Layers, Plus } from "lucide-react";
import { FullScreenPanel } from "@/components/common/FullScreenPanel";
import { AppPageHeader } from "@/components/shell/AppPageHeader";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { fieldClass, Input } from "@/components/ui/input";
import { Notice } from "@/components/ui/notice";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import {
  useAicliCatalog,
  useAicliProfilePreview,
  useAicliProfiles,
  useAicliRoutes,
  useAicliTakeoverStatus,
} from "@/hooks/useAicliProfiles";
import type { AppId } from "@/lib/api";
import { isAicliCommandError } from "@/lib/api/aicli";
import { cn } from "@/lib/utils";
import type {
  AicliProfile,
  AicliProfileChange,
  AicliProfileClientSync,
} from "@/types/aicli";
import { AICLI_TAKEOVER_APPS } from "../takeover/useAicliTakeoverFlow";
import { defaultModelPlanId } from "../takeover/clientProfile";
import { ModelPlanEditor } from "./ModelPlanEditor";
import { ModelPlanPreviewList } from "./ModelPlanPreviewList";
import {
  clientName,
  ModelPlanResult,
  ModelPlanReview,
  planKey,
} from "./ModelPlanReview";
import {
  copyPreset,
  newProfileId,
  pendingModelIds,
  setModelSelection,
} from "./profileModel";
import { aicliPresetDescription, aicliProfileName } from "./profileName";

interface AicliProfilesPanelProps {
  isOpen?: boolean;
  onClose?: () => void;
  variant?: "panel" | "page";
}

type TargetRequest = { profile: AicliProfile; save: boolean };

export function AicliProfilesPanel({
  isOpen: opened = false,
  onClose = () => undefined,
  variant = "panel",
}: AicliProfilesPanelProps) {
  if (variant === "panel" && !opened) return null;
  return <ModelPlans variant={variant} onClose={onClose} />;
}

function ModelPlans({
  onClose,
  variant,
}: {
  onClose: () => void;
  variant: "panel" | "page";
}) {
  const { t } = useTranslation();
  const profiles = useAicliProfiles();
  const routes = useAicliRoutes();
  const catalog = useAicliCatalog();
  const takeover = useAicliTakeoverStatus();
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [previewApp, setPreviewApp] = useState("");
  const [query, setQuery] = useState("");
  const [draft, setDraft] = useState<AicliProfile | null>(null);
  const [targetRequest, setTargetRequest] = useState<TargetRequest | null>(
    null,
  );
  const [change, setChange] = useState<AicliProfileChange | null>(null);
  const [batch, setBatch] = useState<{
    profile: AicliProfile;
    ids: string[];
    checked: string[];
  } | null>(null);
  const [overrideApp, setOverrideApp] = useState<AppId | null>(null);
  const [discard, setDiscard] = useState(false);
  const [result, setResult] = useState<AicliProfileClientSync[] | null>(null);

  const view = profiles.data;
  const all = [...(view?.presets ?? []), ...(view?.profiles ?? [])];
  const globalId = defaultModelPlanId(view);
  const selected =
    all.find((p) => p.id === (selectedId ?? globalId)) ??
    all.find((p) => p.id === globalId) ??
    all[0];
  const route = routes.data?.profiles.find((p) => p.id === selected?.id);
  const preview = useAicliProfilePreview(
    !draft && selected && previewApp
      ? { kind: "browse", id: selected.id }
      : null,
  );
  const pending = (p: AicliProfile) => pendingModelIds(p.body, catalog.data);
  const overrideBindings =
    view?.bindings.filter(
      (b) =>
        b.scope === "app" &&
        AICLI_TAKEOVER_APPS.some((app) => app === b.scope_key),
    ) ?? [];
  const name = (profile: AicliProfile) => aicliProfileName(t, profile);
  const planName = (id: string) =>
    aicliProfileName(
      t,
      all.find((p) => p.id === id),
      id,
    );
  const used = AICLI_TAKEOVER_APPS.filter((app) => {
    const binding = overrideBindings.find((b) => b.scope_key === app);
    const active = takeover.data?.some(
      (r) => r.app === app && r.state === "active",
    );
    return (
      (binding?.profile_id ?? globalId) === selected?.id && (active || binding)
    );
  });
  const start = (from?: AicliProfile) => {
    const recommended = all.find((p) => p.id === "recommended");
    const base = from ?? recommended;
    if (!base || !catalog.data) return;
    const id = newProfileId(all.map((p) => p.id));
    setDraft(
      from
        ? {
            ...copyPreset(
              from,
              id,
              t("aicli.profiles.copyName", { name: name(from) }),
              catalog.data,
            ),
            source: from.source === "system" ? "system_copy" : from.source,
            preset_id: from.source === "system" ? from.id : from.preset_id,
          }
        : {
            ...base,
            id,
            name: "",
            source: "user",
            preset_id: null,
            revision: 0,
            body: {
              ...base.body,
              included_models: [],
              excluded_models: Object.keys(catalog.data.models),
              model_bindings: [],
              resolved_conflicts: [],
              selected_groups: base.body.selected_groups.length
                ? base.body.selected_groups
                : Object.keys(catalog.data.groups),
            },
          },
    );
  };
  const pick = (id: string) => {
    setSelectedId(id);
    setQuery("");
  };
  const review = (request: AicliProfileChange) => {
    if (request.kind === "save" && request.target) {
      setTargetRequest({ profile: request.profile, save: true });
    } else {
      setChange(request);
    }
  };
  const listSection = (items: AicliProfile[], title: string) => (
    <section className="flex min-w-0 flex-col gap-1">
      <h2 className="m-0 px-2 text-caption font-semibold text-fg-2">{title}</h2>
      {items.map((p) => (
        <button
          key={p.id}
          type="button"
          aria-pressed={p.id === selected?.id}
          onClick={() => pick(p.id)}
          className={cn(
            "rounded-control p-2 text-start text-body",
            p.id === selected?.id
              ? "bg-action-soft text-action-text"
              : "hover:bg-subtle",
          )}
          data-testid={`aicli-${p.source === "system" ? "preset" : "profile"}-${p.id}`}
        >
          <span className="block break-all font-semibold">
            {name(p)}{" "}
            {p.id === globalId && (
              <span className="text-badge font-normal">
                · {t("aicli.profiles.isDefault")}
              </span>
            )}
          </span>
          <span className="text-caption text-fg-2">
            {routes.data?.profiles.find((r) => r.id === p.id)
              ? t(planKey("modelCount"), {
                  count: routes.data.profiles.find((r) => r.id === p.id)!.routes
                    .length,
                })
              : "—"}
            {pending(p).length > 0 &&
              ` · ${t(planKey("pendingCount"), { count: pending(p).length })}`}
          </span>
        </button>
      ))}
    </section>
  );

  const tools = !draft && (
    <Button
      type="button"
      variant="solid"
      disabled={!catalog.data || !view?.presets.length}
      onClick={() => start()}
    >
      <Plus className="size-4" />
      {t(planKey("new"))}
    </Button>
  );
  const back = () => {
    if (draft) setDiscard(true);
    else onClose();
  };
  const body = (
    <div className="min-w-0 px-5 pb-8 pt-3" data-testid="aicli-profiles-panel">
      {result && (
        <div role="status" className="mb-3">
          <ModelPlanResult
            clients={result}
            changeClients={setResult}
            dismiss={() => setResult(null)}
          />
        </div>
      )}
      {draft && catalog.data ? (
        <ModelPlanEditor
          key={draft.id}
          profile={draft}
          catalog={catalog.data}
          review={review}
          cancel={(dirty) => (dirty ? setDiscard(true) : setDraft(null))}
        />
      ) : (
        <>
          <p className="mb-4 text-body text-fg-2">
            {t(planKey("intro"))} {t("aicli.profiles.localOnly")}
          </p>
          {(profiles.isError || catalog.isError || routes.isError) && (
            <Notice
              tone="warning"
              title={t(planKey("catalogError"))}
              actions={
                <Button
                  type="button"
                  size="compact"
                  variant="neutral"
                  onClick={() => {
                    void profiles.refetch();
                    void catalog.refetch();
                    void routes.refetch();
                  }}
                >
                  {t(planKey("retry"))}
                </Button>
              }
            />
          )}
          {!catalog.data && !catalog.isLoading && (
            <Notice title={t(planKey("errors.catalog_unavailable"))} />
          )}
          {profiles.isLoading && <p role="status">{t(planKey("loading"))}</p>}
          {selected && (
            <div className="model-plans-layout grid min-w-0 gap-4">
              <aside
                className="model-plans-sidebar hidden min-w-0 flex-col gap-4"
                aria-label={t(planKey("title"))}
              >
                {listSection(view?.presets ?? [], t(planKey("presets")))}
                {listSection(view?.profiles ?? [], t(planKey("custom")))}
              </aside>
              <label className="model-plans-select flex min-w-0 flex-col gap-1">
                {t(planKey("choosePlan"))}
                <select
                  className={`${fieldClass} h-8`}
                  value={selected.id}
                  onChange={(e) => pick(e.target.value)}
                >
                  {[view?.presets ?? [], view?.profiles ?? []].map(
                    (items, i) =>
                      items.length > 0 && (
                        <optgroup
                          key={i}
                          label={t(planKey(i ? "custom" : "presets"))}
                        >
                          {items.map((p) => (
                            <option key={p.id} value={p.id}>
                              {name(p)}
                              {p.id === globalId
                                ? ` · ${t("aicli.profiles.isDefault")}`
                                : ""}
                              {pending(p).length
                                ? ` · ${t(planKey("pendingCount"), { count: pending(p).length })}`
                                : ""}
                            </option>
                          ))}
                        </optgroup>
                      ),
                  )}
                </select>
              </label>
              <section className="flex min-w-0 flex-col gap-3">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <h2 className="m-0 break-all text-title">
                    {name(selected)}{" "}
                    {selected.id === globalId && (
                      <span className="rounded-full bg-action-soft px-2 py-1 text-badge text-action-text">
                        {t("aicli.profiles.isDefault")}
                      </span>
                    )}
                  </h2>
                  <div className="flex flex-wrap gap-1">
                    <Button
                      type="button"
                      size="compact"
                      variant="neutral"
                      disabled={!catalog.data}
                      onClick={() =>
                        setTargetRequest({ profile: selected, save: false })
                      }
                    >
                      {t(planKey("applyTo"))}
                    </Button>
                    <Button
                      type="button"
                      size="compact"
                      variant="quiet"
                      disabled={!catalog.data}
                      onClick={() => start(selected)}
                    >
                      {t(planKey("copy"))}
                    </Button>
                    {selected.source !== "system" && (
                      <>
                        <Button
                          type="button"
                          size="compact"
                          variant="quiet"
                          disabled={!catalog.data}
                          onClick={() => setDraft(selected)}
                        >
                          {t("aicli.profiles.edit")}
                        </Button>
                        <Button
                          type="button"
                          size="compact"
                          variant="quiet"
                          disabled={!catalog.data}
                          onClick={() =>
                            setChange({
                              kind: "delete",
                              id: selected.id,
                              revision: selected.revision,
                            })
                          }
                        >
                          {t("aicli.profiles.delete")}
                        </Button>
                      </>
                    )}
                  </div>
                </div>
                {selected.source === "system" && (
                  <p className="m-0 text-caption text-fg-2">
                    {aicliPresetDescription(t, selected.id)}
                  </p>
                )}
                <p className="m-0 text-caption text-fg-2">
                  {used.length
                    ? t(planKey("usedBy"), {
                        names: used
                          .map((app) =>
                            takeover.data?.some(
                              (r) => r.app === app && r.state === "active",
                            )
                              ? clientName(app)
                              : `${clientName(app)} (${t(planKey("status.future_takeover"))})`,
                          )
                          .join(" · "),
                      })
                    : t("aicli.profiles.notInUse")}
                </p>
                {route?.repair.needs_repair && (
                  <Notice
                    tone="warning"
                    title={t("aicli.profiles.needsRepairTitle")}
                  >
                    {t("aicli.profiles.needsRepairBody", {
                      groups: route.repair.missing_groups.join(", "),
                      models: route.repair.affected_models.join(", "),
                    })}
                  </Notice>
                )}
                {pending(selected).length > 0 && (
                  <Notice
                    title={t(planKey("pendingCount"), {
                      count: pending(selected).length,
                    })}
                    actions={
                      <Button
                        type="button"
                        size="compact"
                        variant="neutral"
                        onClick={() => {
                          const ids = pending(selected);
                          setBatch({ profile: selected, ids, checked: ids });
                        }}
                      >
                        {t(planKey("reviewNew"))}
                      </Button>
                    }
                  >
                    {t(planKey("newHint"))}
                  </Notice>
                )}
                <div className="flex flex-wrap gap-2">
                  <label className="flex min-w-40 flex-1 flex-col gap-1 text-caption">
                    {t(planKey("search"))}
                    <Input
                      value={query}
                      onChange={(e) => setQuery(e.target.value)}
                    />
                  </label>
                  <label className="flex flex-col gap-1 text-caption">
                    {t(planKey("clientPreview"))}
                    <select
                      className={`${fieldClass} h-8`}
                      value={previewApp}
                      onChange={(e) => setPreviewApp(e.target.value)}
                    >
                      <option value="">{t(planKey("wholePlan"))}</option>
                      {AICLI_TAKEOVER_APPS.map((app) => (
                        <option key={app} value={app}>
                          {clientName(app)}
                        </option>
                      ))}
                    </select>
                  </label>
                </div>
                {previewApp && preview.isFetching ? (
                  <p role="status" className="text-caption">
                    {t(planKey("loading"))}
                  </p>
                ) : previewApp && preview.error ? (
                  <p role="alert" className="text-caption text-danger-text">
                    {isAicliCommandError(preview.error)
                      ? t(planKey(`errors.${preview.error.code}`), {
                          defaultValue: preview.error.message,
                        })
                      : String(preview.error)}
                  </p>
                ) : (
                  <ModelPlanPreviewList
                    routes={previewApp ? undefined : route?.routes}
                    client={
                      previewApp
                        ? preview.data?.clients.find(
                            (c) => c.app === previewApp,
                          )
                        : undefined
                    }
                    query={query}
                  />
                )}
                <details className="rounded-panel border border-border p-3">
                  <summary className="cursor-pointer text-strong">
                    {t(planKey("exceptions"), {
                      count: overrideBindings.length,
                    })}
                  </summary>
                  <ul className="m-0 list-none space-y-1 p-0">
                    {overrideBindings.map((b) => (
                      <li
                        key={b.scope_key}
                        className="flex flex-wrap items-center justify-between gap-1 text-body"
                      >
                        <span>
                          {clientName(b.scope_key)} · {planName(b.profile_id)}
                        </span>
                        <Button
                          type="button"
                          size="compact"
                          variant="quiet"
                          onClick={() =>
                            setChange({
                              kind: "apply",
                              id: null,
                              target: b.scope_key,
                            })
                          }
                        >
                          {t(planKey("restoreDefault"))}
                        </Button>
                      </li>
                    ))}
                  </ul>
                  <label className="mt-2 flex max-w-xs flex-col gap-1 text-caption">
                    {t(planKey("addException"))}
                    <select
                      className={`${fieldClass} h-8`}
                      value=""
                      onChange={(e) => setOverrideApp(e.target.value as AppId)}
                    >
                      <option value="">{t(planKey("chooseClient"))}</option>
                      {AICLI_TAKEOVER_APPS.filter(
                        (app) =>
                          !overrideBindings.some((b) => b.scope_key === app),
                      ).map((app) => (
                        <option key={app} value={app}>
                          {clientName(app)}
                        </option>
                      ))}
                    </select>
                  </label>
                </details>
              </section>
            </div>
          )}
        </>
      )}
      {targetRequest && (
        <ApplyTargetDialog
          close={() => setTargetRequest(null)}
          select={(target) => {
            setChange(
              targetRequest.save
                ? { kind: "save", profile: targetRequest.profile, target }
                : { kind: "apply", id: targetRequest.profile.id, target },
            );
            setTargetRequest(null);
          }}
        />
      )}
      {overrideApp && (
        <ClientModelPlanPicker
          app={overrideApp}
          close={() => setOverrideApp(null)}
        />
      )}
      {batch && (
        <Dialog open onOpenChange={(open) => !open && setBatch(null)}>
          <DialogContent>
            <DialogHeader>
              <DialogTitle>
                {t(planKey("pendingCount"), { count: batch.ids.length })}
              </DialogTitle>
              <DialogDescription>{t(planKey("newHint"))}</DialogDescription>
            </DialogHeader>
            <div className="max-h-[38vh] overflow-auto px-6">
              {batch.ids.map((id) => (
                <label
                  key={id}
                  className="flex items-center gap-2 py-1 text-body"
                >
                  <Checkbox
                    checked={batch.checked.includes(id)}
                    onCheckedChange={(checked) =>
                      setBatch({
                        ...batch,
                        checked: checked
                          ? [...batch.checked, id]
                          : batch.checked.filter((item) => item !== id),
                      })
                    }
                  />
                  {id}
                </label>
              ))}
            </div>
            <DialogFooter>
              <Button
                type="button"
                variant="quiet"
                onClick={() => setBatch(null)}
              >
                {t(planKey("later"))}
              </Button>
              <Button
                type="button"
                variant="neutral"
                onClick={() => decide([])}
              >
                {t(planKey("skipAll"))}
              </Button>
              <Button
                type="button"
                variant="solid"
                disabled={!batch.checked.length}
                onClick={() => decide(batch.checked)}
              >
                {t(planKey("addSelected"))}
              </Button>
            </DialogFooter>
          </DialogContent>
        </Dialog>
      )}
      {change && (
        <ModelPlanReview
          change={change}
          close={() => setChange(null)}
          saved={(id, clients) => {
            setChange(null);
            setDraft(null);
            pick(id);
            setResult(clients);
          }}
        />
      )}
      {discard && (
        <Dialog open onOpenChange={(open) => !open && setDiscard(false)}>
          <DialogContent>
            <DialogHeader>
              <DialogTitle>{t(planKey("discardTitle"))}</DialogTitle>
              <DialogDescription>{t(planKey("discardBody"))}</DialogDescription>
            </DialogHeader>
            <DialogFooter>
              <Button
                variant="neutral"
                type="button"
                onClick={() => setDiscard(false)}
              >
                {t("aicli.profiles.cancel")}
              </Button>
              <Button
                variant="destructive"
                type="button"
                onClick={() => {
                  setDraft(null);
                  setDiscard(false);
                }}
              >
                {t(planKey("discard"))}
              </Button>
            </DialogFooter>
          </DialogContent>
        </Dialog>
      )}
    </div>
  );

  function decide(checked: string[]) {
    if (!batch) return;
    const added = setModelSelection(
      batch.profile.body,
      catalog.data,
      checked,
      true,
    );
    const body = setModelSelection(
      added,
      catalog.data,
      batch.ids.filter((id) => !checked.includes(id)),
      false,
    );
    setChange({
      kind: "save",
      profile: { ...batch.profile, body },
      target: null,
    });
    setBatch(null);
  }

  const title = draft ? draft.name || t(planKey("new")) : t(planKey("title"));
  if (variant === "panel")
    return (
      <FullScreenPanel
        isOpen
        title={title}
        actions={tools}
        contentClassName="model-plans-container p-0"
        onClose={back}
      >
        {body}
      </FullScreenPanel>
    );
  return (
    <div className="flex min-h-0 min-w-0 flex-1 flex-col">
      <AppPageHeader
        icon={<Layers className="size-5" />}
        title={title}
        actions={tools}
        leading={
          draft && (
            <Button
              type="button"
              variant="quiet"
              size="icon-compact"
              aria-label={t("common.back")}
              onClick={back}
            >
              <ArrowLeft className="size-4" />
            </Button>
          )
        }
      />
      <div
        id="main-content"
        className="model-plans-container min-h-0 flex-1 overflow-y-auto scroll-stable"
      >
        {body}
      </div>
    </div>
  );
}

function ApplyTargetDialog({
  close,
  select,
}: {
  close: () => void;
  select: (app: string) => void;
}) {
  const { t } = useTranslation();
  const [app, setApp] = useState("global");
  return (
    <Dialog open onOpenChange={(open) => !open && close()}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>{t(planKey("applyTo"))}</DialogTitle>
          <DialogDescription>{t(planKey("scopeHint"))}</DialogDescription>
        </DialogHeader>
        <div className="px-6">
          <select
            aria-label={t(planKey("applyTo"))}
            className={`${fieldClass} h-8`}
            value={app}
            onChange={(e) => setApp(e.target.value)}
          >
            <option value="global">{t("aicli.profiles.globalDefault")}</option>
            {AICLI_TAKEOVER_APPS.map((app) => (
              <option key={app} value={app}>
                {clientName(app)}
              </option>
            ))}
          </select>
        </div>
        <DialogFooter>
          <Button type="button" variant="neutral" onClick={close}>
            {t("aicli.profiles.cancel")}
          </Button>
          <Button type="button" variant="solid" onClick={() => select(app)}>
            {t(planKey("reviewChanges"))}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

export function ClientModelPlanPicker({
  app,
  close,
  onSaved,
}: {
  app: AppId;
  close: () => void;
  onSaved?: (clients: AicliProfileClientSync[]) => void;
}) {
  const { t } = useTranslation();
  const profiles = useAicliProfiles();
  const [selected, setSelected] = useState<string | null>(null);
  const [reviewing, setReviewing] = useState(false);
  const [result, setResult] = useState<AicliProfileClientSync[] | null>(null);
  const view = profiles.data;
  const all = [...(view?.presets ?? []), ...(view?.profiles ?? [])];
  const current =
    view?.bindings.find((b) => b.scope === "app" && b.scope_key === app)
      ?.profile_id ?? "";
  const chosen = selected ?? current;
  const global = defaultModelPlanId(view);
  if (reviewing)
    return (
      <ModelPlanReview
        change={{ kind: "apply", id: chosen || null, target: app }}
        close={() => setReviewing(false)}
        saved={(_, clients) => {
          if (onSaved) {
            onSaved(clients);
            close();
          } else {
            setReviewing(false);
            setResult(clients);
          }
        }}
      />
    );
  return (
    <Dialog open onOpenChange={(open) => !open && close()}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>
            {t(planKey("chooseFor"), { app: clientName(app) })}
          </DialogTitle>
          <DialogDescription>
            {t(planKey("oneClient"), { app: clientName(app) })}
          </DialogDescription>
        </DialogHeader>
        <div className="px-6">
          {result ? (
            <ModelPlanResult
              clients={result}
              changeClients={setResult}
              dismiss={close}
            />
          ) : (
            <select
              aria-label={t(planKey("choosePlan"))}
              className={`${fieldClass} h-8`}
              value={chosen}
              disabled={!profiles.data}
              onChange={(e) => setSelected(e.target.value)}
            >
              <option value="">
                {t("aicli.profiles.followDefault", {
                  name: aicliProfileName(
                    t,
                    all.find((p) => p.id === global),
                    global,
                  ),
                })}
              </option>
              {all.map((p) => (
                <option key={p.id} value={p.id}>
                  {aicliProfileName(t, p)}
                </option>
              ))}
            </select>
          )}
        </div>
        <DialogFooter>
          <Button type="button" variant="neutral" onClick={close}>
            {t(result ? "common.close" : "aicli.profiles.cancel")}
          </Button>
          {!result && (
            <Button
              type="button"
              variant="solid"
              disabled={!view || chosen === current}
              onClick={() => setReviewing(true)}
            >
              {t(planKey("reviewChanges"))}
            </Button>
          )}
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
