import { useTranslation } from "react-i18next";
import { Notice } from "@/components/ui/notice";
import type {
  AicliClientProfilePreview,
  AicliModelRoute,
  AicliPublishedModel,
} from "@/types/aicli";
import { AICLI_TIER2_APPS } from "../takeover/useAicliTakeoverFlow";
import { clientName, planKey } from "./ModelPlanReview";

export function ModelPlanPreviewList({
  client,
  routes,
  query = "",
}: {
  client?: AicliClientProfilePreview;
  routes?: AicliModelRoute[];
  query?: string;
}) {
  const { t } = useTranslation();
  const models = client?.after ?? routes ?? [];
  const search = query.trim().toLocaleLowerCase();
  const shown = models.filter((r) =>
    [
      r.public_model,
      r.upstream_model,
      (r as AicliPublishedModel).client_id ?? "",
    ].some((name) => name.toLocaleLowerCase().includes(search)),
  );
  return (
    <div className="flex min-w-0 flex-col gap-2">
      {client && (
        <p className="m-0 text-caption text-fg-2">
          {t(
            planKey(
              `clientNotes.${client.app !== "opencode" && AICLI_TIER2_APPS.some((app) => app === client.app) ? "tier2" : client.app}`,
            ),
            { app: clientName(client.app) },
          )}
        </p>
      )}
      {client?.issue && (
        <Notice tone="warning" title={t(planKey(`errors.${client.issue}`))} />
      )}
      <div className="overflow-hidden rounded-panel border border-border bg-surface">
        <table className="w-full text-start text-body">
          <thead className="border-b border-border bg-subtle text-caption text-fg-2">
            <tr>
              <th scope="col" className="p-2 text-start">
                {t(planKey("name"))}
              </th>
              <th scope="col" className="p-2 text-start">
                {t(planKey("primarySource"))}
              </th>
            </tr>
          </thead>
          <tbody className="divide-y divide-border">
            {shown.map((row) => (
              <tr key={row.public_model}>
                <td className="min-w-0 break-all p-2 font-medium">
                  {row.public_model}
                  {row.public_model !== row.upstream_model && (
                    <span className="block text-caption font-normal text-fg-3">
                      {row.upstream_model}
                    </span>
                  )}
                  {client?.app === "claude" && (
                    <details className="text-caption font-normal text-fg-2">
                      <summary className="cursor-pointer">
                        {t(planKey("modelId"))}
                      </summary>
                      <code className="select-text">
                        {(row as AicliPublishedModel).client_id}
                      </code>
                    </details>
                  )}
                </td>
                <td className="break-all p-2 text-fg-2">
                  {row.ordered_groups[0] ?? "—"}
                </td>
              </tr>
            ))}
            {!shown.length && (
              <tr>
                <td colSpan={2} className="p-3 text-caption text-fg-2">
                  {t(planKey("noResults"))}
                </td>
              </tr>
            )}
          </tbody>
        </table>
      </div>
    </div>
  );
}
