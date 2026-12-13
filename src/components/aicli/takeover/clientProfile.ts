import type { AppId } from "@/lib/api";
import type {
  AicliAccountView,
  AicliProfilesView,
  AicliRouteProfile,
  AicliRoutesView,
} from "@/types/aicli";

export function defaultModelPlanId(
  profiles: AicliProfilesView | null | undefined,
  account?: AicliAccountView | null,
  routes?: AicliRoutesView | null,
) {
  return (
    profiles?.bindings.find(
      (binding) => binding.scope === "global" && binding.scope_key === "",
    )?.profile_id ??
    profiles?.active_profile_id ??
    account?.active_profile_id ??
    routes?.active_profile_id ??
    "recommended"
  );
}

/**
 * Resolve the client's plan using the same precedence as the proxy.
 * 返回方案 id 与路由快照里的模型表，快照尚未加载时 profile 为空。
 */
export function resolveClientProfile(
  app: AppId,
  account: AicliAccountView | null | undefined,
  profiles: AicliProfilesView | null | undefined,
  routes: AicliRoutesView | null | undefined,
): { id: string; profile: AicliRouteProfile | undefined } {
  const appBinding = profiles?.bindings.find(
    (binding) => binding.scope === "app" && binding.scope_key === app,
  );
  const id =
    appBinding?.profile_id ?? defaultModelPlanId(profiles, account, routes);
  return { id, profile: routes?.profiles.find((entry) => entry.id === id) };
}
