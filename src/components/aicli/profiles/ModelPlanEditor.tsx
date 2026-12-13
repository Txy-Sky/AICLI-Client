import { useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { ArrowDown, ArrowUp } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Input, fieldClass } from "@/components/ui/input";
import { Notice } from "@/components/ui/notice";
import { useAicliProfilePreview } from "@/hooks/useAicliProfiles";
import { registerUnsavedChanges } from "@/lib/unsavedChanges";
import { isAicliCommandError } from "@/lib/api/aicli";
import type {
  AicliCatalog,
  AicliProfile,
  AicliProfileChange,
} from "@/types/aicli";
import { AICLI_TAKEOVER_APPS } from "../takeover/useAicliTakeoverFlow";
import {
  effectiveGroupOrder,
  moveGroup,
  selectedModelIds,
  setModelSelection,
} from "./profileModel";
import { clientName, planKey } from "./ModelPlanReview";
import { ModelPlanPreviewList } from "./ModelPlanPreviewList";

export function modelSeries(id: string) {
  const name = id.toLowerCase().split("/").at(-1) ?? "";
  if (/^(gpt[-\d]|codex|o[1-9](?:-|$))/.test(name)) return "gpt";
  if (name.startsWith("claude")) return "claude";
  if (name.startsWith("gemini")) return "gemini";
  return "other";
}

function matches(query: string, names: string[]) {
  return names.some((name) =>
    name.toLocaleLowerCase().includes(query.trim().toLocaleLowerCase()),
  );
}

export function ModelPlanEditor({
  profile,
  catalog,
  review,
  cancel,
}: {
  profile: AicliProfile;
  catalog: AicliCatalog;
  review: (change: AicliProfileChange) => void;
  cancel: (dirty: boolean) => void;
}) {
  const { t } = useTranslation();
  const [draft, setDraft] = useState<AicliProfile>(() => {
    const retained = new Set([
      ...selectedModelIds(profile.body, catalog),
      ...profile.body.model_bindings.map((binding) => binding.model),
    ]);
    return {
      ...profile,
      body: {
        ...profile.body,
        included_models:
          profile.body.included_models ??
          [...retained]
            .filter((id) => !profile.body.excluded_models.includes(id))
            .sort(),
      },
    };
  });
  const [original] = useState(draft);
  const [query, setQuery] = useState("");
  const [filter, setFilter] = useState("all");
  const [series, setSeries] = useState("all");
  const [previewApp, setPreviewApp] = useState("");
  const [settledDraft, setSettledDraft] = useState(draft);
  const dirty = JSON.stringify(original) !== JSON.stringify(draft);
  useEffect(() => (dirty ? registerUnsavedChanges() : undefined), [dirty]);
  useEffect(() => {
    const timer = window.setTimeout(() => setSettledDraft(draft), 250);
    return () => window.clearTimeout(timer);
  }, [draft]);
  const preview = useAicliProfilePreview(
    previewApp && settledDraft.name.trim()
      ? { kind: "save", profile: settledDraft, target: null }
      : null,
  );
  const { body } = draft;
  const enabled = new Set(body.included_models);
  const activeGroups = body.selected_groups;
  const rows = useMemo(() => {
    const ids = new Set([
      ...Object.keys(catalog.models),
      ...(body.included_models ?? []),
      ...body.excluded_models,
    ]);
    return [...ids].sort().map((id) => ({
      id,
      bindings: body.model_bindings.filter((b) => b.model === id),
      sources: effectiveGroupOrder(body, catalog).filter((g) =>
        catalog.models[id]?.groups.includes(g),
      ),
    }));
  }, [body, catalog]);
  const shown = rows.filter(
    ({ id, bindings, sources }) =>
      matches(query, [
        id,
        ...bindings.flatMap((b) => (b.alias ? [b.alias] : [])),
      ]) &&
      (series === "all" || modelSeries(id) === series) &&
      (filter === "all" ||
        (filter === "enabled" && enabled.has(id)) ||
        (filter === "disabled" && !enabled.has(id) && sources.length > 0) ||
        (filter === "unavailable" && sources.length === 0)),
  );
  const availableShown = shown.filter(({ sources }) => sources.length > 0);
  const toggle = (ids: string[], value: boolean) =>
    setDraft((old) => ({
      ...old,
      body: setModelSelection(old.body, catalog, ids, value),
    }));
  const alterGroups = (group: string, checked: boolean) =>
    setDraft((old) => ({
      ...old,
      body: {
        ...old.body,
        selected_groups: checked
          ? [...old.body.selected_groups, group]
          : old.body.selected_groups.filter((g) => g !== group),
        model_bindings: checked
          ? old.body.model_bindings
          : old.body.model_bindings.map((binding) =>
              binding.source_group === group
                ? { ...binding, source_group: null }
                : binding,
            ),
      },
    }));
  const setBinding = (
    id: string,
    index: number,
    alias: string,
    source: string | null,
  ) =>
    setDraft((old) => {
      const forModel = old.body.model_bindings.filter((b) => b.model === id);
      forModel[index] = {
        model: id,
        alias: alias || null,
        source_group: source,
      };
      return {
        ...old,
        body: {
          ...old.body,
          model_bindings: [
            ...old.body.model_bindings.filter((b) => b.model !== id),
            ...forModel.filter(
              (b) => b.alias || b.source_group || forModel.length > 1,
            ),
          ],
        },
      };
    });
  const submit = (target: string | null) =>
    review({
      kind: "save",
      target,
      profile: {
        ...draft,
        name: draft.name.trim(),
        body: {
          ...body,
          model_bindings: body.model_bindings.map((b) => ({
            ...b,
            alias: b.alias?.trim() || null,
          })),
        },
      },
    });
  const repair = activeGroups.filter((g) => !catalog.groups[g]);
  const usable = rows.filter(
    ({ id, sources }) => enabled.has(id) && sources.length,
  ).length;

  return (
    <div
      className="flex min-w-0 flex-col gap-4"
      data-testid="aicli-profile-editor"
    >
      <label className="flex max-w-lg flex-col gap-1 text-body">
        {t("aicli.profiles.name")}
        <Input
          value={draft.name}
          onChange={(e) => setDraft({ ...draft, name: e.target.value })}
        />
      </label>
      {!!repair.length && (
        <Notice tone="warning" title={t("aicli.profiles.needsRepairTitle")}>
          {t(planKey("removeMissingGroups"), { groups: repair.join(", ") })}
        </Notice>
      )}
      <div className="flex flex-wrap items-end gap-2">
        <label className="flex min-w-48 flex-1 flex-col gap-1 text-caption">
          {t(planKey("search"))}
          <Input value={query} onChange={(e) => setQuery(e.target.value)} />
        </label>
        <label className="flex flex-col gap-1 text-caption">
          {t(planKey("filter"))}
          <select
            className={`${fieldClass} h-8`}
            value={filter}
            onChange={(e) => setFilter(e.target.value)}
          >
            {["all", "enabled", "disabled", "unavailable"].map((key) => (
              <option key={key} value={key}>
                {t(planKey(`filterOptions.${key}`))}
              </option>
            ))}
          </select>
        </label>
        <label className="flex flex-col gap-1 text-caption">
          {t(planKey("series"))}
          <select
            className={`${fieldClass} h-8`}
            value={series}
            onChange={(e) => setSeries(e.target.value)}
          >
            {["all", "gpt", "claude", "gemini", "other"].map((key) => (
              <option key={key} value={key}>
                {t(planKey(`seriesOptions.${key}`))}
              </option>
            ))}
          </select>
        </label>
      </div>
      <div className="flex flex-wrap items-center justify-between gap-2">
        <span className="text-caption" aria-live="polite">
          {t(planKey("enabledCount"), { count: enabled.size, usable })}
        </span>
        <div className="flex flex-wrap gap-1">
          <Button
            type="button"
            variant="neutral"
            size="compact"
            disabled={!availableShown.length}
            onClick={() =>
              toggle(
                availableShown.map((row) => row.id),
                true,
              )
            }
          >
            {t(planKey("enableShown"))}
          </Button>
          <Button
            type="button"
            variant="quiet"
            size="compact"
            disabled={!shown.some(({ id }) => enabled.has(id))}
            onClick={() =>
              toggle(
                shown.filter(({ id }) => enabled.has(id)).map((row) => row.id),
                false,
              )
            }
          >
            {t(planKey("disableShown"))}
          </Button>
        </div>
      </div>
      <p className="m-0 text-caption text-fg-2">
        {t(planKey("selectionHint"))}
      </p>
      <div className="max-h-[42vh] overflow-auto rounded-panel border border-border bg-surface">
        {shown.length === 0 ? (
          <p className="p-3 text-caption text-fg-2">
            {t(planKey("noResults"))}
          </p>
        ) : (
          <ul className="m-0 list-none divide-y divide-border p-0">
            {shown.map(({ id, bindings, sources }) => (
              <li key={id}>
                <label className="flex min-w-0 cursor-pointer items-center gap-2 px-3 py-2">
                  <Checkbox
                    checked={enabled.has(id)}
                    disabled={!sources.length && !enabled.has(id)}
                    onCheckedChange={(value) => toggle([id], value)}
                  />
                  <span className="min-w-0 flex-1 break-all text-body">
                    {bindings.some((binding) => binding.alias)
                      ? bindings.map((b) => b.alias || id).join(", ")
                      : id}
                    {bindings.some((binding) => binding.alias) && (
                      <span className="block text-caption text-fg-3">{id}</span>
                    )}
                  </span>
                  {!sources.length && (
                    <span className="shrink-0 text-caption text-fg-3">
                      {t(planKey("filterOptions.unavailable"))}
                    </span>
                  )}
                </label>
              </li>
            ))}
          </ul>
        )}
      </div>
      <details className="rounded-panel border border-border p-3">
        <summary className="cursor-pointer text-strong">
          {t(planKey("advanced"))}
        </summary>
        <div className="mt-3 grid gap-3">
          <label className="grid max-w-sm gap-1 text-body">
            {t(planKey("sourcePolicy"))}
            <select
              className={`${fieldClass} h-8`}
              value={body.selection_mode}
              onChange={(e) => {
                const selection_mode =
                  e.target.value === "cost_first"
                    ? "cost_first"
                    : "fixed_priority";
                setDraft((d) => ({
                  ...d,
                  body: { ...d.body, selection_mode },
                }));
              }}
            >
              <option value="fixed_priority">
                {t(planKey("fixedPriority"))}
              </option>
              <option value="cost_first">{t(planKey("costFirst"))}</option>
            </select>
          </label>
          {body.selection_mode === "cost_first" && (
            <p className="m-0 text-caption text-fg-2">
              {t(planKey("costHint"))}
            </p>
          )}
          <ul className="m-0 list-none space-y-1 p-0">
            {[
              ...activeGroups,
              ...Object.keys(catalog.groups).filter(
                (g) => !activeGroups.includes(g),
              ),
            ].map((g, i) => (
              <li key={g} className="flex flex-wrap items-center gap-2">
                <label className="flex flex-1 items-center gap-2 text-body">
                  <Checkbox
                    checked={activeGroups.includes(g)}
                    onCheckedChange={(value) => alterGroups(g, value)}
                  />
                  {g}
                  <span className="text-caption text-fg-3">
                    {catalog.groups[g]?.ratio_known
                      ? t("aicli.profiles.ratioTimes", {
                          ratio: catalog.groups[g].ratio,
                        })
                      : t("aicli.profiles.ratioUnknown")}
                  </span>
                </label>
                {i < activeGroups.length &&
                  body.selection_mode !== "cost_first" &&
                  [
                    { Icon: ArrowUp, delta: -1, key: "moveUp" },
                    { Icon: ArrowDown, delta: 1, key: "moveDown" },
                  ].map(({ Icon, delta, key }) => (
                    <Button
                      key={key}
                      type="button"
                      size="icon-compact"
                      variant="quiet"
                      aria-label={t(`aicli.profiles.${key}`, { group: g })}
                      disabled={
                        i + delta < 0 || i + delta >= activeGroups.length
                      }
                      onClick={() =>
                        setDraft((d) => ({
                          ...d,
                          body: moveGroup(d.body, i, i + delta),
                        }))
                      }
                    >
                      <Icon className="size-4" />
                    </Button>
                  ))}
              </li>
            ))}
          </ul>
          <label className="flex items-center gap-2 text-body">
            <Checkbox
              checked={body.allow_fallback}
              onCheckedChange={(allow_fallback) =>
                setDraft((d) => ({ ...d, body: { ...d.body, allow_fallback } }))
              }
            />
            {t(planKey("allowFallback"))}
          </label>
          {rows
            .filter(({ id }) => enabled.has(id))
            .map(({ id, sources, bindings }) => (
              <details
                className="rounded-control border border-border px-2 py-1"
                key={id}
              >
                <summary className="cursor-pointer break-all text-caption">
                  {id} · {t(planKey("sourceAndAlias"))}
                </summary>
                {(bindings.length
                  ? bindings
                  : [{ source_group: null, alias: null }]
                ).map((binding, index) => (
                  <div className="my-2 grid gap-2 sm:grid-cols-2" key={index}>
                    <label className="flex flex-col gap-1 text-caption">
                      {t("aicli.profiles.columns.sources")}
                      <select
                        className={`${fieldClass} h-8`}
                        value={binding.source_group ?? ""}
                        onChange={(e) =>
                          setBinding(
                            id,
                            index,
                            binding.alias ?? "",
                            e.target.value || null,
                          )
                        }
                      >
                        <option value="">
                          {t(planKey("automaticSource"))}
                        </option>
                        {binding.source_group &&
                          !sources.includes(binding.source_group) && (
                            <option value={binding.source_group}>
                              {binding.source_group} ·{" "}
                              {t(planKey("filterOptions.unavailable"))}
                            </option>
                          )}
                        {sources.map((g) => (
                          <option key={g} value={g}>
                            {g}
                          </option>
                        ))}
                      </select>
                    </label>
                    <label className="flex flex-col gap-1 text-caption">
                      {t("aicli.profiles.columns.alias")}
                      <Input
                        value={binding.alias ?? ""}
                        placeholder={id}
                        onChange={(e) =>
                          setBinding(
                            id,
                            index,
                            e.target.value,
                            binding.source_group,
                          )
                        }
                      />
                    </label>
                  </div>
                ))}
              </details>
            ))}
        </div>
      </details>
      <label className="flex max-w-xs flex-col gap-1 text-body">
        {t(planKey("clientPreview"))}
        <select
          className={`${fieldClass} h-8`}
          value={previewApp}
          onChange={(e) => setPreviewApp(e.target.value)}
        >
          <option value="">{t(planKey("chooseClient"))}</option>
          {AICLI_TAKEOVER_APPS.map((app) => (
            <option key={app} value={app}>
              {clientName(app)}
            </option>
          ))}
        </select>
      </label>
      {!!previewApp &&
        (preview.isFetching ? (
          <p role="status" className="text-caption">
            {t(planKey("loading"))}
          </p>
        ) : preview.error ? (
          <p role="alert" className="text-caption text-danger-text">
            {isAicliCommandError(preview.error)
              ? t(planKey(`errors.${preview.error.code}`), {
                  defaultValue: preview.error.message,
                })
              : String(preview.error)}
          </p>
        ) : (
          <ModelPlanPreviewList
            client={preview.data?.clients.find((c) => c.app === previewApp)}
          />
        ))}
      <footer className="sticky bottom-0 z-10 flex flex-wrap items-center justify-end gap-2 border-t border-border bg-app py-3">
        <Button variant="quiet" type="button" onClick={() => cancel(dirty)}>
          {t("aicli.profiles.cancel")}
        </Button>
        <Button
          variant="neutral"
          type="button"
          disabled={!draft.name.trim()}
          onClick={() => submit(null)}
        >
          {t("aicli.profiles.save")}
        </Button>
        <Button
          variant="solid"
          type="button"
          disabled={!draft.name.trim()}
          onClick={() => submit("global")}
        >
          {t(planKey("saveApply"))}
        </Button>
      </footer>
    </div>
  );
}
