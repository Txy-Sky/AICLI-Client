import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { AicliProfilesPanel } from "@/components/aicli/profiles/AicliProfilesPanel";
import type {
  AicliCatalog,
  AicliProfile,
  AicliProfilesView,
  AicliRoutesView,
} from "@/types/aicli";
import { renderWithQueryClient } from "../../utils/testQueryClient";

import i18n from "i18next";
import zh from "@/i18n/locales/zh.json";

const invokeMock = vi.fn();

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => invokeMock(...args),
}));

const catalog: AicliCatalog = {
  groups: {
    cheap: { description: "", ratio: 0.5, ratio_known: true },
    mid: { description: "", ratio: 1, ratio_known: true },
  },
  auto_available: false,
  auto_groups: [],
  models: {
    shared: {
      groups: ["cheap", "mid"],
      wire: { openai: "openai" },
      compat: {},
      pricing: {},
    },
    unique: {
      groups: ["mid"],
      wire: { anthropic: "anthropic" },
      compat: {},
      pricing: {},
    },
  },
};

// 后端预设的 name 就是 id（profiles.rs::preset），显示名由前端翻译（F-11）
const preset: AicliProfile = {
  id: "recommended",
  name: "recommended",
  source: "system",
  preset_id: "recommended",
  revision: 0,
  body: {
    selected_groups: ["mid", "cheap"],
    selection_mode: "fixed_priority",
    model_bindings: [],
    resolved_conflicts: [],
    line_policy: "inherit",
    allow_fallback: true,
    excluded_models: [],
  },
};

const mine: AicliProfile = {
  ...preset,
  id: "mine",
  name: "我的",
  source: "user",
  preset_id: null,
  revision: 4,
  body: { ...preset.body, resolved_conflicts: ["shared"] },
};

const view = (patch: Partial<AicliProfilesView> = {}): AicliProfilesView => ({
  profiles: [mine],
  presets: [preset],
  bindings: [],
  active_profile_id: "recommended",
  ...patch,
});

const routes = (repair = false): AicliRoutesView => ({
  fingerprint: "f",
  active_profile_id: "recommended",
  selected_line_id: "main",
  profiles: [
    {
      id: "recommended",
      name: "recommended",
      source: "system",
      preset_id: "recommended",
      revision: 0,
      routes: [
        {
          public_model: "shared",
          upstream_model: "shared",
          ordered_groups: ["mid"],
        },
        {
          public_model: "unique",
          upstream_model: "unique",
          ordered_groups: ["mid"],
        },
      ],
      repair: {
        conservative: false,
        needs_repair: false,
        missing_groups: [],
        affected_models: [],
      },
    },
    {
      id: "mine",
      name: "我的",
      source: "user",
      preset_id: null,
      revision: 4,
      routes: [
        {
          public_model: "unique",
          upstream_model: "unique",
          ordered_groups: ["mid"],
        },
      ],
      repair: {
        conservative: false,
        needs_repair: repair,
        missing_groups: repair ? ["vip"] : [],
        affected_models: repair ? ["unique"] : [],
      },
    },
  ],
});

function respond(patch: Record<string, unknown> = {}) {
  const responses: Record<string, unknown> = {
    aicli_get_profiles: view(),
    aicli_get_routes: routes(),
    aicli_get_catalog: catalog,
    aicli_takeover_status: [],
    aicli_preview_profile_change: preview,
    aicli_commit_profile_change: { profile_id: "mine", clients: [] },
    ...patch,
  };
  invokeMock.mockImplementation(async (command: string, args?: unknown) => {
    const reply = responses[command];
    if (typeof reply === "function")
      return (reply as (a: unknown) => unknown)(args);
    return reply;
  });
}

const open = () =>
  renderWithQueryClient(
    <AicliProfilesPanel isOpen onClose={() => undefined} />,
  );

const preview = {
  version: "revision",
  can_commit: true,
  clients: [
    {
      app: "codex",
      state: "active",
      affected: true,
      before: routes().profiles[0].routes,
      after: routes().profiles[1].routes,
      added: [],
      removed: ["shared"],
      changed: [],
    },
  ],
};
const click = async (name: string) =>
  fireEvent.click(await screen.findByRole("button", { name }));
const action = (key: string) => click("aicli.modelPlans." + key);
const selectMine = async () =>
  fireEvent.click(await screen.findByTestId("aicli-profile-mine"));
const calls = (command: string) =>
  invokeMock.mock.calls
    .filter(([name]) => name === command)
    .map(([, args]) => args);
const changes = () =>
  calls("aicli_preview_profile_change").map((args) => args.change);
const commits = () => calls("aicli_commit_profile_change");
async function confirm(key: string) {
  const button = await screen.findByRole("button", {
    name: "aicli.modelPlans." + key,
  });
  await waitFor(() => expect(button).toBeEnabled());
  expect(commits()).toEqual([]);
  fireEvent.click(button);
  await waitFor(() => expect(commits()).toHaveLength(1));
}
beforeEach(() => {
  invokeMock.mockReset();
  respond();
});

describe("model plans", () => {
  it("shows localized, read-only presets and browses without applying", async () => {
    open();
    expect(
      await screen.findByTestId("aicli-preset-recommended"),
    ).toHaveTextContent("aicli.profiles.presets.recommended.name");
    expect(screen.getByText(/aicli.profiles.localOnly/)).toBeInTheDocument();
    expect(screen.queryByText("aicli.profiles.edit")).toBeNull();
    expect(screen.queryByText("aicli.profiles.delete")).toBeNull();
    expect(await screen.findByText("shared")).toBeInTheDocument();
    await selectMine();
    expect(screen.queryByText("shared")).toBeNull();
    expect(screen.getByText("unique")).toBeInTheDocument();
    expect(screen.getByText("aicli.profiles.notInUse")).toBeInTheDocument();
    expect(commits()).toEqual([]);
    expect(calls("aicli_set_active_profile")).toEqual([]);
  });
  it("shows repair warnings on the actual global default", async () => {
    respond({
      aicli_get_profiles: view({
        bindings: [{ scope: "global", scope_key: "", profile_id: "mine" }],
      }),
      aicli_get_routes: routes(true),
    });
    open();
    expect(
      await screen.findByText("aicli.profiles.needsRepairTitle"),
    ).toBeInTheDocument();
    expect(
      screen.getByText("aicli.profiles.needsRepairBody"),
    ).toBeInTheDocument();
  });
  it("previews the client projection independently of the full list", async () => {
    open();
    const picker = await screen.findByLabelText(
      /aicli.modelPlans.clientPreview/,
    );
    fireEvent.change(picker, { target: { value: "codex" } });
    expect(
      await screen.findByText("aicli.modelPlans.clientNotes.codex"),
    ).toBeInTheDocument();
    expect(screen.queryByText("shared")).toBeNull();
    expect(changes()).toContainEqual({ kind: "browse", id: "recommended" });
    expect(commits()).toEqual([]);
  });
  it.each(["global", "codex", "dsh", "omp"])(
    "reviews model differences before applying to %s",
    async (target) => {
      open();
      await selectMine();
      await action("applyTo");
      fireEvent.change(
        within(await screen.findByRole("dialog")).getByRole("combobox"),
        { target: { value: target } },
      );
      await action("reviewChanges");
      expect(await screen.findByText("− shared")).toBeInTheDocument();
      await confirm("confirmApply");
      expect(commits()[0]).toEqual({
        version: "revision",
        change: { kind: "apply", target, id: "mine" },
      });
    },
  );
  it("restores only the selected override", async () => {
    respond({
      aicli_get_profiles: view({
        bindings: [{ scope: "app", scope_key: "codex", profile_id: "mine" }],
      }),
    });
    open();
    fireEvent.click(await screen.findByText("aicli.modelPlans.exceptions"));
    await action("restoreDefault");
    await confirm("confirmApply");
    expect(commits()[0].change).toEqual({
      kind: "apply",
      target: "codex",
      id: null,
    });
  });
  it("shows deletion fallback and checks revision", async () => {
    open();
    await selectMine();
    await click("aicli.profiles.delete");
    expect(
      await screen.findByText(/aicli.profiles.deleteFallback/),
    ).toBeInTheDocument();
    expect(
      within(screen.getByRole("dialog")).getByText("Codex"),
    ).toBeInTheDocument();
    await confirm("confirmDelete");
    expect(commits()[0].change).toEqual({
      kind: "delete",
      id: "mine",
      revision: 4,
    });
  });
  it("limits bulk enabling to matching rows and records other current models as skipped", async () => {
    open();
    await screen.findByTestId("aicli-preset-recommended");
    await action("new");
    fireEvent.change(screen.getByLabelText("aicli.profiles.name"), {
      target: { value: "Focused" },
    });
    fireEvent.change(screen.getByLabelText("aicli.modelPlans.search"), {
      target: { value: "UNIQ" },
    });
    await action("enableShown");
    await click("aicli.profiles.save");
    await confirm("confirmSave");
    expect(commits()[0].change).toMatchObject({
      kind: "save",
      target: null,
      profile: {
        name: "Focused",
        revision: 0,
        body: { included_models: ["unique"], excluded_models: ["shared"] },
      },
    });
  });
  it("retains preset origin and priority changes on save and apply", async () => {
    open();
    await action("copy");
    fireEvent.click(screen.getByText("aicli.modelPlans.advanced"));
    fireEvent.click(
      screen.getAllByRole("button", { name: "aicli.profiles.moveUp" })[1],
    );
    await action("saveApply");
    await action("reviewChanges");
    await confirm("confirmApply");
    expect(commits()[0].change).toMatchObject({
      kind: "save",
      target: "global",
      profile: {
        source: "system_copy",
        preset_id: "recommended",
        revision: 0,
        body: {
          selected_groups: ["cheap", "mid"],
          resolved_conflicts: ["shared"],
          included_models: ["shared", "unique"],
        },
      },
    });
  });
  it("keeps a dirty draft on cancel until discard is confirmed", async () => {
    open();
    await action("copy");
    await action("disableShown");
    await click("aicli.profiles.cancel");
    expect(
      await screen.findByText("aicli.modelPlans.discardTitle"),
    ).toBeInTheDocument();
    await action("discard");
    expect(screen.queryByTestId("aicli-profile-editor")).toBeNull();
    expect(commits()).toEqual([]);
  });
  it.each(["addSelected", "skipAll", "later"])(
    "handles a new model batch with %s",
    async (decision) => {
      respond({
        aicli_get_profiles: view({
          profiles: [
            { ...mine, body: { ...mine.body, included_models: ["unique"] } },
          ],
        }),
      });
      open();
      await selectMine();
      await action("reviewNew");
      await action(decision);
      if (decision === "later") {
        expect(changes()).toEqual([]);
        expect(commits()).toEqual([]);
        return;
      }
      await confirm("confirmSave");
      expect(commits()[0].change.profile.body).toMatchObject(
        decision === "skipAll"
          ? { included_models: ["unique"], excluded_models: ["shared"] }
          : { included_models: ["shared", "unique"], excluded_models: [] },
      );
    },
  );
  it.each([
    "duplicate_alias",
    "revision_conflict",
    "missing_groups",
    "too_many_groups",
    "invalid_profile",
    "read_only",
    "needs_repair",
  ])("blocks invalid previews for %s", async (code) => {
    const key = "aicli.modelPlans.errors." + code;
    const message =
      zh.aicli.modelPlans.errors[
        code as keyof typeof zh.aicli.modelPlans.errors
      ];
    i18n.addResource("zh", "translation", key, message);
    respond({
      aicli_preview_profile_change: () => {
        throw { code, message: code };
      },
    });
    open();
    await action("copy");
    await click("aicli.profiles.save");
    expect(await screen.findByText(message)).toBeInTheDocument();
    expect(
      screen.getByText("aicli.modelPlans.confirmSave").closest("button"),
    ).toBeDisabled();
    expect(commits()).toEqual([]);
  });
  it("retries just the failed client without recommitting", async () => {
    respond({
      aicli_commit_profile_change: {
        profile_id: "mine",
        clients: [
          { app: "opencode", status: "write_failed" },
          { app: "codex", status: "proxy_updated" },
        ],
      },
      aicli_retry_profile_client: { app: "opencode", status: "written" },
    });
    open();
    await selectMine();
    await action("applyTo");
    await action("reviewChanges");
    await confirm("confirmApply");
    await action("retry");
    expect(await screen.findByText(/status.written/)).toBeInTheDocument();
    expect(calls("aicli_retry_profile_client")).toEqual([{ app: "opencode" }]);
    expect(commits()).toHaveLength(1);
  });
});
