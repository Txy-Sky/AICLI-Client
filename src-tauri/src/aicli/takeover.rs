//! Exact client-file snapshots stay in SecretStore, never proxy_live_backup.
use std::{path::PathBuf, sync::OnceLock};

use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};

use super::secrets::SecretStore;
use super::tier;
use crate::{
    app_config::AppType,
    live::{
        engine::{digest, read_current, LiveFile},
        patch::{Guarded, WholeFile},
    },
    mode::{
        controller,
        operation::{AppWrite, FileChange},
        state::PendingTarget,
    },
    store::AppState,
};

// Detection only: these values must never be projected into a client file.
const LEGACY_CC_SWITCH_PORT: u16 = 15721;
const LEGACY_CC_SWITCH_DESKTOP_PROFILE_ID: &str = "00000000-0000-4000-8000-000000157210";

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum TakeoverError {
    #[error("CC Switch is managing this client; confirmation is required")]
    CcSwitchConflict,
    #[error("No compatible models; select groups first")]
    NoModels,
    /// C3-10 修正：配置集整体停用（conservative）或其全部模型都在受影响名单，
    /// 真实原因是配置集需要修复，而不是没有可选分组；前端提示「配置集需要修复」。
    #[error("The selected route profile needs repair; fix its groups first")]
    ProfileNeedsRepair,
    #[error("Desktop supports at most 200 models")]
    TooManyModels,
    #[error("Unsupported client")]
    Unsupported,
    #[error("Client backup is unavailable or invalid")]
    Backup,
    #[error("Client configuration operation failed")]
    Client,
    #[error("Takeover state could not be persisted")]
    State,
    #[error("Restored client files differ from the backup")]
    Verification,
}

#[derive(Debug, Serialize)]
pub struct TakeoverStatus {
    pub app: String,
    pub state: String,
    pub taken_over_at: Option<i64>,
}

#[derive(Serialize, Deserialize)]
struct Snapshot {
    version: u8,
    files: Vec<Option<Vec<u8>>>,
}

pub(crate) fn supported_apps() -> impl Iterator<Item = &'static AppType> {
    controller::PROXY_APPS.iter().chain(&tier::TIER2_SUPPORTED)
}

fn index(app: &AppType) -> Result<usize, TakeoverError> {
    supported_apps()
        .position(|a| a == app)
        .ok_or(TakeoverError::Unsupported)
}
fn lock(app: &AppType) -> Result<&'static tokio::sync::Mutex<()>, TakeoverError> {
    // One lock per app that can ever be taken over (5 Tier 1 + up to 9 Tier 2).
    static LOCKS: OnceLock<[tokio::sync::Mutex<()>; 14]> = OnceLock::new();
    Ok(&LOCKS.get_or_init(|| std::array::from_fn(|_| tokio::sync::Mutex::new(())))[index(app)?])
}
fn account(app: &AppType) -> String {
    format!("takeover-backup:{}", app.as_str())
}

fn files(app: &AppType) -> Result<Vec<PathBuf>, TakeoverError> {
    Ok(match app {
        AppType::Claude => vec![crate::config::get_claude_settings_path()],
        AppType::Codex => vec![
            crate::codex_config::get_codex_auth_path(),
            crate::codex_config::get_codex_config_path(),
            crate::codex_config::get_codex_model_catalog_path(),
            crate::codex_config::get_codex_managed_oauth_live_auth_marker_path(),
            crate::live::engine::DeviceStore::for_device().file("codex-login-stash.json"),
        ],
        AppType::Gemini => vec![
            crate::gemini_config::get_gemini_env_path(),
            crate::gemini_config::get_gemini_settings_path(),
        ],
        AppType::GrokBuild => vec![crate::grok_config::get_grok_config_path()],
        AppType::ClaudeDesktop => crate::claude_desktop_config::takeover_file_paths()
            .map_err(|_| TakeoverError::Client)?,
        // Both names OpenCode may read: the writer edits whichever exists.
        AppType::OpenCode => {
            let dir = crate::opencode_config::get_opencode_dir();
            vec![dir.join("opencode.jsonc"), dir.join("opencode.json")]
        }
        AppType::OpenClaw => vec![crate::openclaw_config::get_openclaw_config_path()],
        AppType::Hermes => vec![crate::hermes_config::get_hermes_config_path()],
        AppType::Mcode => vec![crate::mcode_config::config_path()],
        AppType::Kimi => vec![crate::kimi_config::config_path()],
        AppType::Pi => {
            vec![crate::pi_config::get_pi_models_path().map_err(|_| TakeoverError::Client)?]
        }
        // DSH keeps the provider in every profile and its key in the shared
        // credentials file; all of them are backed up whether or not they exist.
        AppType::Dsh => ["web", "desktop", "headless", "acp"]
            .into_iter()
            .map(crate::dsh_config::profile_path)
            .chain([crate::dsh_config::credentials_path()])
            .collect(),
        AppType::Omp => {
            vec![crate::omp_config::get_omp_models_path().map_err(|_| TakeoverError::Client)?]
        }
        _ => return Err(TakeoverError::Unsupported),
    })
}
fn snapshot(app: &AppType) -> Result<Snapshot, TakeoverError> {
    Ok(Snapshot {
        version: 1,
        files: files(app)?
            .iter()
            .map(|p| read_current(p).map_err(|_| TakeoverError::Client))
            .collect::<Result<_, _>>()?,
    })
}
fn conflict(app: &AppType, snapshot: &Snapshot) -> bool {
    let old_url = format!("http://127.0.0.1:{LEGACY_CC_SWITCH_PORT}");
    snapshot.files.iter().flatten().any(|bytes| {
        let text = String::from_utf8_lossy(bytes);
        text.contains(&old_url)
            || text.contains("PROXY_MANAGED")
            || (*app == AppType::ClaudeDesktop
                && text.contains(LEGACY_CC_SWITCH_DESKTOP_PROFILE_ID))
    })
}
pub fn status(state: &AppState) -> Result<Vec<TakeoverStatus>, TakeoverError> {
    let conn = state.db.conn.lock().map_err(|_| TakeoverError::State)?;
    let mut stmt = conn
        .prepare("SELECT app_type,state,taken_over_at FROM aicli_takeover ORDER BY app_type")
        .map_err(|_| TakeoverError::State)?;
    let rows = stmt
        .query_map([], |r| {
            Ok(TakeoverStatus {
                app: r.get(0)?,
                state: r.get(1)?,
                taken_over_at: r.get(2)?,
            })
        })
        .map_err(|_| TakeoverError::State)?;
    rows.collect::<Result<_, _>>()
        .map_err(|_| TakeoverError::State)
}
fn current(state: &AppState, app: &AppType) -> Result<Option<String>, TakeoverError> {
    state
        .db
        .conn
        .lock()
        .map_err(|_| TakeoverError::State)?
        .query_row(
            "SELECT state FROM aicli_takeover WHERE app_type=?1",
            [app.as_str()],
            |r| r.get(0),
        )
        .optional()
        .map_err(|_| TakeoverError::State)
}
fn set_state(state: &AppState, app: &AppType, value: &str) -> Result<(), TakeoverError> {
    state.db.conn.lock().map_err(|_| TakeoverError::State)?.execute("INSERT INTO aicli_takeover(app_type,state,backup_ref,taken_over_at) VALUES(?1,?2,?3,?4) ON CONFLICT(app_type) DO UPDATE SET state=excluded.state", rusqlite::params![app.as_str(), value, account(app), chrono::Utc::now().timestamp()]).map_err(|_| TakeoverError::State)?;
    Ok(())
}
fn finish_release(
    state: &AppState,
    store: &dyn SecretStore,
    app: &AppType,
) -> Result<(), TakeoverError> {
    // A durable completion marker makes a crash between the two deletions safe.
    set_state(state, app, "released")?;
    store
        .delete(&account(app))
        .map_err(|_| TakeoverError::Backup)?;
    state
        .db
        .conn
        .lock()
        .map_err(|_| TakeoverError::State)?
        .execute(
            "DELETE FROM aicli_takeover WHERE app_type=?1",
            [app.as_str()],
        )
        .map_err(|_| TakeoverError::State)?;
    Ok(())
}

pub async fn take_over(
    state: &AppState,
    store: &dyn SecretStore,
    app: &AppType,
    confirmed: bool,
) -> Result<(), TakeoverError> {
    let _guard = lock(app)?.lock().await;
    let runtime = state
        .proxy_service
        .aicli_runtime()
        .await
        .unwrap_or_else(|| super::runtime::AicliRuntime::new(state.db.clone()));
    let projection = runtime
        .cached_projection()
        .map_err(|_| TakeoverError::State)?;
    // Tier 2 has no seed row or route mode: only the model list is needed.
    let tier2_models = if tier::is_tier2(app) {
        Some(routable_models(
            &state.db,
            app,
            &projection,
            tier::tier2_protocol(app),
        )?)
    } else {
        let seed = state
            .db
            .get_provider_by_id("aicli-main", app.as_str())
            .map_err(|_| TakeoverError::State)?
            .ok_or(TakeoverError::State)?;
        prepare_projection(&state.db, app, &projection, seed)?;
        None
    };
    let previous = current(state, app)?;
    if matches!(previous.as_deref(), Some("releasing")) {
        return Err(TakeoverError::State);
    }
    if previous.as_deref() == Some("released") {
        finish_release(state, store, app)?;
    }
    if previous.is_none() || previous.as_deref() == Some("released") {
        let snap = snapshot(app)?;
        if !confirmed && conflict(app, &snap) {
            return Err(TakeoverError::CcSwitchConflict);
        }
        let serialized = serde_json::to_string(&snap).map_err(|_| TakeoverError::Backup)?;
        store
            .set(&account(app), &serialized)
            .map_err(|_| TakeoverError::Backup)?;
        set_state(state, app, "taking_over")?;
    } else if store
        .get(&account(app))
        .map_err(|_| TakeoverError::Backup)?
        .is_none()
    {
        return Err(TakeoverError::Backup);
    }
    if let Some(models) = tier2_models {
        project_tier2(state, app, &models).await?;
        return set_state(state, app, "active");
    }
    controller::enter_with_route(state, app, false, Some("aicli-main"))
        .await
        .map_err(|error| {
            #[cfg(test)]
            eprintln!(
                "AICLI client takeover failed: {}",
                crate::error_for_log(&error)
            );
            log::error!(
                "AICLI client takeover failed: {}",
                crate::error_for_log(&error)
            );
            TakeoverError::Client
        })?;
    set_state(state, app, "active")
}

pub async fn release(
    state: &AppState,
    store: &dyn SecretStore,
    app: &AppType,
) -> Result<(), TakeoverError> {
    let _guard = lock(app)?.lock().await;
    let previous = current(state, app)?;
    if previous.is_none() {
        return Ok(());
    }
    if previous.as_deref() == Some("released") {
        return finish_release(state, store, app);
    }
    let serialized = store
        .get(&account(app))
        .map_err(|_| TakeoverError::Backup)?
        .ok_or(TakeoverError::Backup)?;
    let snap: Snapshot = serde_json::from_str(&serialized).map_err(|_| TakeoverError::Backup)?;
    let paths = files(app)?;
    if snap.version != 1 || snap.files.len() != paths.len() {
        return Err(TakeoverError::Backup);
    }
    set_state(state, app, "releasing")?;
    if tier::is_tier2(app) {
        // No route mode to leave: put every file back exactly, then let the
        // proxy stop if this was its last user.
        for (path, expected) in paths.iter().zip(&snap.files) {
            match expected {
                Some(bytes) => {
                    crate::config::atomic_write(path, bytes).map_err(|_| TakeoverError::Client)?
                }
                None => match std::fs::remove_file(path) {
                    Ok(()) => (),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
                    Err(_) => return Err(TakeoverError::Client),
                },
            }
            if read_current(path).map_err(|_| TakeoverError::Client)? != *expected {
                return Err(TakeoverError::Verification);
            }
        }
        finish_release(state, store, app)?;
        controller::stop_server_if_unused(state).await;
        return Ok(());
    }
    controller::exit(state, app)
        .await
        .map_err(|_| TakeoverError::Client)?;
    {
        let write = AppWrite::begin(&state.db, app.as_str()).map_err(|_| TakeoverError::Client)?;
        let patches = paths
            .iter()
            .zip(&snap.files)
            .map(|(p, bytes)| {
                Ok(Guarded {
                    expected_pre: digest(
                        read_current(p)
                            .map_err(|_| TakeoverError::Client)?
                            .as_deref(),
                    ),
                    then: bytes.clone().map_or(WholeFile::Delete, WholeFile::Write),
                })
            })
            .collect::<Result<Vec<_>, TakeoverError>>()?;
        let changes = paths
            .iter()
            .zip(&patches)
            .map(|(p, patch)| FileChange {
                file: LiveFile::private(p),
                patch,
            })
            .collect::<Vec<_>>();
        write
            .run("aicli-release", &changes, PendingTarget::default())
            .map_err(|_| TakeoverError::Client)?;
        for (p, expected) in paths.iter().zip(&snap.files) {
            if read_current(p).map_err(|_| TakeoverError::Client)? != *expected {
                return Err(TakeoverError::Verification);
            }
        }
    }
    finish_release(state, store, app)
}

/// Existing controller startup completes live-state pending before resuming our intent.
pub async fn startup(state: &AppState, store: &dyn SecretStore) -> Result<(), TakeoverError> {
    controller::startup(state).await;
    for row in status(state)? {
        let app = row
            .app
            .parse::<AppType>()
            .map_err(|_| TakeoverError::State)?;
        match row.state.as_str() {
            "taking_over" => take_over(state, store, &app, true).await?,
            "releasing" | "released" => release(state, store, &app).await?,
            // Tier 2 has no mode state to resume from: bring the proxy back and
            // refresh the client file (the port or the model list may have changed).
            "active" if tier::is_tier2(&app) => {
                if resync_tier2(state, &app).await.is_err() {
                    log::warn!("AICLI Tier 2 client projection could not be resumed at startup");
                }
            }
            "active" => (),
            _ => return Err(TakeoverError::State),
        }
    }
    Ok(())
}

/// The route profile a client's takeover uses: `app` binding > `global` binding >
/// active profile > recommended.
fn selected_profile(
    db: &crate::Database,
    app: &AppType,
    snapshot: &super::runtime::RoutesSnapshot,
) -> Result<String, TakeoverError> {
    let mut selected = None;
    {
        let conn = db.conn.lock().map_err(|_| TakeoverError::State)?;
        for (scope, key) in [("app", app.as_str()), ("global", "")] {
            selected = conn
                .query_row(
                    "SELECT profile_id FROM aicli_scope_binding WHERE scope=?1 AND scope_key=?2",
                    [scope, key],
                    |r| r.get::<_, String>(0),
                )
                .optional()
                .map_err(|_| TakeoverError::State)?;
            if selected.is_some() {
                break;
            }
        }
    }
    Ok(selected
        .or_else(|| snapshot.active_profile_id.clone())
        .unwrap_or_else(|| "recommended".into()))
}

/// The client's own model family, listed first in its picker (owner, 2026-11-14).
pub(crate) fn picker_home(app: &AppType) -> Option<u8> {
    match app {
        AppType::Claude | AppType::ClaudeDesktop => Some(super::picker::VENDOR_CLAUDE),
        AppType::Codex => Some(super::picker::VENDOR_GPT),
        _ => None,
    }
}

pub(crate) fn claude_picker_id(public: &str, window: Option<u64>) -> Result<String, TakeoverError> {
    let mut id =
        super::alias::encode(&AppType::Claude, public, None).map_err(|_| TakeoverError::State)?;
    if window.is_some_and(|w| w >= super::picker::ONE_M_WINDOW)
        && !crate::live::project::claude::has_one_m_marker(&id)
    {
        id.push_str(crate::live::project::claude::ONE_M_MARKER_FOR_CLIENT);
    }
    Ok(id)
}

/// Picker rows (vendor order, description) for the models `routable_models` gives.
fn picker_rows(
    db: &crate::Database,
    app: &AppType,
    snapshot: &super::runtime::RoutesSnapshot,
    models: &[String],
) -> Result<Vec<super::picker::PickerModel>, TakeoverError> {
    let selected = selected_profile(db, app, snapshot)?;
    let routes = snapshot
        .profiles
        .get(&selected)
        .map(|entry| entry.compiled.routes.as_slice())
        .unwrap_or_default();
    let catalog = snapshot.catalog.as_ref().ok_or(TakeoverError::NoModels)?;
    Ok(super::picker::picker_models(
        models,
        routes,
        catalog,
        picker_home(app),
        &crate::tray::tray_language(),
    ))
}

fn routable_models(
    db: &crate::Database,
    app: &AppType,
    snapshot: &super::runtime::RoutesSnapshot,
    protocol: &str,
) -> Result<Vec<String>, TakeoverError> {
    let selected = selected_profile(db, app, snapshot)?;
    let entry = snapshot
        .profiles
        .get(&selected)
        .ok_or(TakeoverError::NoModels)?;
    let models = client_routes(&entry.compiled, snapshot.catalog.as_ref(), app, protocol)
        .into_iter()
        .map(|r| r.public_model.clone())
        .collect::<Vec<_>>();
    if models.is_empty() {
        // C3-10 修正：配置集被整体停用（无修复基线的 conservative 编译，routes 为空），
        // 或其全部模型都在受影响名单里：返回 ProfileNeedsRepair 而不是 NoModels，
        // 否则提示用户「去选分组」与真实原因（分组被撤销、需修复）不符。
        if entry.compiled.repair.conservative
            || (!entry.compiled.routes.is_empty()
                && entry.compiled.routes.iter().all(|route| {
                    entry
                        .compiled
                        .repair
                        .affected_models
                        .contains(&route.public_model)
                }))
        {
            return Err(TakeoverError::ProfileNeedsRepair);
        }
        return Err(TakeoverError::NoModels);
    }
    Ok(models)
}

pub(crate) fn client_protocol(app: &AppType) -> &'static str {
    match app {
        AppType::Claude | AppType::ClaudeDesktop => "anthropic",
        AppType::Gemini => "gemini",
        app if tier::is_tier2(app) => tier::tier2_protocol(app),
        _ => "openai-response",
    }
}

pub(crate) fn supports_protocol(
    app: &AppType,
    protocol: &str,
    model: &super::catalog::CatalogModel,
) -> bool {
    let carrier = if tier::is_tier2(app) {
        match protocol {
            "anthropic" => AppType::Claude,
            "gemini" => AppType::Gemini,
            _ => AppType::Codex,
        }
    } else {
        app.clone()
    };
    model.compat.get(protocol) != Some(&super::catalog::Compatibility::Unavailable)
        && model
            .wire
            .get(protocol)
            .is_some_and(|wire| super::seed::supports_wire(&carrier, wire))
}

pub(crate) fn client_routes<'a>(
    compiled: &'a super::profiles::CompiledProfile,
    catalog: Option<&super::catalog::Catalog>,
    app: &AppType,
    protocol: &str,
) -> Vec<&'a super::profiles::ModelRoute> {
    let mut routes = compiled
        .routes
        .iter()
        .filter(|route| {
            !compiled
                .repair
                .affected_models
                .contains(&route.public_model)
                && catalog
                    .and_then(|c| c.models.get(&route.upstream_model))
                    .is_some_and(|model| supports_protocol(app, protocol, model))
        })
        .collect::<Vec<_>>();
    routes.sort_by(|a, b| a.public_model.cmp(&b.public_model));
    routes.dedup_by(|a, b| a.public_model == b.public_model);
    routes
}

pub(crate) fn grok_current_model() -> Result<Option<String>, TakeoverError> {
    let original = read_current(&crate::grok_config::get_grok_config_path())
        .map_err(|_| TakeoverError::Client)?;
    Ok(original
        .as_deref()
        .and_then(|b| std::str::from_utf8(b).ok())
        .and_then(|text| text.parse::<toml::Value>().ok())
        .and_then(|doc| {
            let name = doc.get("models")?.get("default")?.as_str()?;
            doc.get("model")?
                .get(name)?
                .get("model")?
                .as_str()
                .map(str::to_owned)
        }))
}

/// Keyless seed rows are enriched with public model facts and local credentials only.
pub(crate) fn prepare_projection(
    db: &crate::Database,
    app: &AppType,
    snapshot: &super::runtime::RoutesSnapshot,
    mut provider: crate::provider::Provider,
) -> Result<crate::provider::Provider, TakeoverError> {
    let models = routable_models(db, app, snapshot, client_protocol(app))?;
    match app {
        // Claude Code 的 `/model` 列出配置集的全部模型（`modelPicker`，由模式控制器写入），
        // id 用 C2-02 的别名；自带的 Opus / Sonnet / Haiku 行按设置保留或隐藏。
        AppType::Claude => {
            let options = picker_rows(db, app, snapshot, &models)?
                .into_iter()
                // Codex 自己的 codex-auto-* 不列进 Claude Code
                .filter(|row| !row.hidden)
                .map(|row| {
                    claude_picker_id(&row.public, row.window).map(|id| {
                        crate::provider::AicliPickerOption {
                            id,
                            label: row.public,
                            description: row.description,
                            window: row.window,
                        }
                    })
                })
                .collect::<Result<Vec<_>, _>>()?;
            let mut meta = provider.meta.unwrap_or_default();
            meta.aicli_claude_picker = Some(crate::provider::AicliClaudePicker {
                options,
                keep_builtin: crate::settings::aicli_claude_keep_builtin_models(),
            });
            provider.meta = Some(meta);
            return Ok(provider);
        }
        // Codex 的 `/model` 读 `model_catalog_json` 指向的目录：沿用路由投影按行里的
        // `modelCatalog.models` 生成目录的现有逻辑，数据源换成配置集。
        AppType::Codex => {
            let rows = picker_rows(db, app, snapshot, &models)?;
            provider.settings_config["modelCatalog"] = serde_json::json!({
                "models": rows
                    .iter()
                    .map(|row| {
                        let mut entry = serde_json::json!({
                            "model": row.public,
                            "displayName": row.public,
                            "description": row.description,
                            // codex-auto-* 留在目录里给 Codex 自动审批用，不进选择器
                            "hidden": row.hidden,
                        });
                        // 后台窗口标签（1.1M 等）；没有标签时用目录的默认窗口
                        if let Some(window) = row.window {
                            entry["contextWindow"] = serde_json::json!(window);
                        }
                        entry
                    })
                    .collect::<Vec<_>>(),
            });
            return Ok(provider);
        }
        // Gemini retains the existing projection path.
        AppType::GrokBuild | AppType::ClaudeDesktop => {}
        _ => return Ok(provider),
    }
    if *app == AppType::ClaudeDesktop {
        if models.len() > 200 {
            return Err(TakeoverError::TooManyModels);
        }
        for (key, alias) in super::alias::default_aliases(app, &models, Some(db))
            .map_err(|_| TakeoverError::State)?
        {
            provider.settings_config["env"][key] = serde_json::Value::String(alias);
        }
        let mut meta = provider.meta.unwrap_or_default();
        meta.claude_desktop_model_routes.clear();
        for model in models {
            let alias =
                super::alias::encode(app, &model, Some(db)).map_err(|_| TakeoverError::State)?;
            meta.claude_desktop_model_routes.insert(
                alias,
                crate::provider::ClaudeDesktopModelRoute {
                    model: model.clone(),
                    label_override: Some(model),
                    supports_1m: Some(false),
                },
            );
        }
        provider.meta = Some(meta);
    } else {
        let old_model = grok_current_model()?;
        let chosen =
            choose_grok_model(&models, old_model.as_deref()).ok_or(TakeoverError::NoModels)?;
        let token =
            super::local_auth::token_for(db, app.as_str()).map_err(|_| TakeoverError::State)?;
        let mut doc = toml::map::Map::new();
        doc.insert(
            "models".into(),
            toml::Value::Table(toml::map::Map::from_iter([(
                "default".into(),
                toml::Value::String("aicli".into()),
            )])),
        );
        let table = toml::map::Map::from_iter([
            ("model".into(), toml::Value::String(chosen.into())),
            ("name".into(), toml::Value::String("AICLI".into())),
            (
                "api_backend".into(),
                toml::Value::String(crate::live::project::grok::PROXY_API_BACKEND.into()),
            ),
            ("context_window".into(), toml::Value::Integer(128000)),
            ("api_key".into(), toml::Value::String(token)),
            (
                "base_url".into(),
                toml::Value::String(super::lines::LINES[0].origin().into()),
            ),
        ]);
        doc.insert(
            "model".into(),
            toml::Value::Table(toml::map::Map::from_iter([(
                "aicli".into(),
                toml::Value::Table(table),
            )])),
        );
        provider.settings_config["config"] =
            serde_json::Value::String(toml::to_string(&doc).map_err(|_| TakeoverError::State)?);
    }
    Ok(provider)
}

pub(crate) fn choose_grok_model<'a>(
    models: &'a [String],
    previous: Option<&str>,
) -> Option<&'a str> {
    previous
        .and_then(|old| models.iter().find(|m| m.as_str() == old))
        .or_else(|| models.iter().find(|m| m.to_lowercase().contains("grok")))
        .or_else(|| models.first())
        .map(String::as_str)
}

/// Write the client's own `aicli` provider: local proxy address under
/// `/app/<client>`, the local token, and the profile's models. No upstream
/// credential ever reaches a client file.
async fn project_tier2(
    state: &AppState,
    app: &AppType,
    models: &[String],
) -> Result<(), TakeoverError> {
    if !state.proxy_service.is_running().await {
        state
            .proxy_service
            .start()
            .await
            .map_err(|_| TakeoverError::Client)?;
    }
    let (origin, _) = state
        .proxy_service
        .build_proxy_urls()
        .await
        .map_err(|_| TakeoverError::Client)?;
    let token =
        super::local_auth::token_for(&state.db, app.as_str()).map_err(|_| TakeoverError::State)?;
    let base = format!("{origin}/app/{}/v1", app.as_str());
    let written = write_tier2_provider(app, &base, &token, models);
    written.map_err(|error| {
        log::error!(
            "AICLI Tier 2 client projection failed: {}",
            crate::error_for_log(&error.to_string())
        );
        TakeoverError::Client
    })
}

/// One `aicli` provider in the client's own format, through the client's own
/// writer. Every client here speaks Chat Completions to `base`.
fn write_tier2_provider(
    app: &AppType,
    base: &str,
    token: &str,
    models: &[String],
) -> Result<(), crate::error::AppError> {
    use serde_json::{json, Map, Value};
    let id = TIER2_PROVIDER_ID;
    let keyed = |entry: &dyn Fn(&str) -> Value| -> Map<String, Value> {
        models
            .iter()
            .map(|model| (model.clone(), entry(model)))
            .collect()
    };
    match app {
        AppType::OpenCode => crate::opencode_config::set_provider_with_format(
            id,
            json!({
                "npm": "@ai-sdk/openai-compatible",
                "name": "AICLI",
                "options": { "baseURL": base, "apiKey": token },
                "models": keyed(&|model| json!({ "name": model })),
            }),
            crate::provider::OpenCodeConfigFormat::V1,
        ),
        AppType::OpenClaw => crate::openclaw_config::set_provider(
            id,
            json!({
                "baseUrl": base,
                "apiKey": token,
                "api": "openai-completions",
                "models": models
                    .iter()
                    .map(|model| json!({ "id": model, "name": model }))
                    .collect::<Vec<_>>(),
            }),
        )
        .map(|_| ()),
        AppType::Hermes => crate::hermes_config::set_provider(
            id,
            json!({
                "base_url": base,
                "api_key": token,
                "models": keyed(&|_| json!({})),
            }),
        )
        .map(|_| ()),
        AppType::Mcode => crate::mcode_config::set_provider(
            id,
            json!({
                "name": "AICLI",
                "api": "openai-completions",
                "options": { "baseURL": base, "apiKey": token },
                "models": keyed(&|_| json!({})),
            }),
        ),
        AppType::Kimi => crate::kimi_config::set_provider(
            id,
            json!({
                "provider": { "type": "openai", "base_url": base, "api_key": token },
                "models": models
                    .iter()
                    .map(|model| (
                        format!("{id}/{model}"),
                        json!({
                            "provider": id,
                            "model": model,
                            "max_context_size": TIER2_CONTEXT_WINDOW,
                        }),
                    ))
                    .collect::<Map<_, _>>(),
            }),
        ),
        AppType::Pi => {
            let node = json!({
                "baseUrl": base,
                "apiKey": token,
                "api": "openai-completions",
                "models": models
                    .iter()
                    .map(|model| json!({
                        "id": model,
                        "name": model,
                        "reasoning": false,
                        "input": ["text"],
                        "contextWindow": TIER2_CONTEXT_WINDOW,
                        "maxTokens": 16384,
                        "cost": { "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0 },
                    }))
                    .collect::<Vec<_>>(),
            });
            if crate::pi_config::replace_pi_provider_if_present(id, &node)?.is_none() {
                crate::pi_config::insert_pi_provider(id, &node)?;
            }
            Ok(())
        }
        AppType::Dsh => crate::dsh_config::set_provider(
            id,
            json!({
                "name": "AICLI",
                "api": "openai-completions",
                "options": { "baseURL": base, "apiKey": token },
                "models": keyed(&|_| json!({})),
            }),
        ),
        AppType::Omp => {
            use crate::omp_config::{change_and_commit, Change};
            let node = json!({
                "baseUrl": base,
                "apiKey": token,
                "api": "openai-completions",
                "models": models
                    .iter()
                    .map(|model| json!({ "id": model, "name": model }))
                    .collect::<Vec<_>>(),
            });
            crate::omp_config::validate_provider(id, &node)?;
            let replaced = change_and_commit(id, Some(&node), Change::ReplaceIfPresent, |old| {
                Ok(old.is_some())
            })?;
            if !replaced {
                change_and_commit(id, Some(&node), Change::Insert, |_| Ok(()))?;
            }
            Ok(())
        }
        _ => Err(crate::error::AppError::Config(
            "Client has no AICLI takeover".into(),
        )),
    }
}

/// new-api does not publish context lengths; same fixed value as the Grok
/// projection (owner decision 2026-11-04).
const TIER2_CONTEXT_WINDOW: u64 = 128_000;

/// The provider id AICLI owns inside a Tier 2 client's config.
pub(crate) const TIER2_PROVIDER_ID: &str = "aicli";

/// Recompute the model list and rewrite an already taken-over Tier 2 client.
async fn resync_tier2(state: &AppState, app: &AppType) -> Result<(), TakeoverError> {
    let _guard = lock(app)?.lock().await;
    if !is_managed(&state.db, app) {
        return Ok(());
    }
    let runtime = state
        .proxy_service
        .aicli_runtime()
        .await
        .unwrap_or_else(|| super::runtime::AicliRuntime::new(state.db.clone()));
    let projection = runtime
        .cached_projection()
        .map_err(|_| TakeoverError::State)?;
    let models = routable_models(&state.db, app, &projection, tier::tier2_protocol(app))?;
    project_tier2(state, app, &models).await
}

/// A Tier 2 takeover keeps the proxy alive even when no Tier 1 app routes.
pub(crate) fn any_tier2_managed(db: &crate::Database) -> bool {
    tier::TIER2_SUPPORTED.iter().any(|app| is_managed(db, app))
}

pub(crate) fn is_managed(db: &crate::Database, app: &AppType) -> bool {
    db.conn
        .lock()
        .ok()
        .and_then(|conn| {
            conn.query_row(
                "SELECT state FROM aicli_takeover WHERE app_type=?1",
                [app.as_str()],
                |r| r.get::<_, String>(0),
            )
            .optional()
            .ok()
            .flatten()
        })
        .is_some_and(|state| state == "taking_over" || state == "active")
}

/// C4-02 绑定后自动接管的目标（仅 Tier 1）：
/// - 首次绑定（`aicli_takeover` 无任何行）：本机已安装的全部 Tier 1；
/// - 非首次：仅当前已处于 AICLI 接管下的客户端（解绑会清空该表，重新绑定按首次处理）。
///
/// 读表失败返回 `Err`，由调用方一个都不接管：失败若当成「表为空」，会按首次绑定
/// 接管全部已安装客户端，越过用户此前的选择。
pub(crate) fn bind_targets(db: &crate::Database) -> Result<Vec<AppType>, String> {
    let managed: Vec<String> = {
        let conn = db
            .conn
            .lock()
            .map_err(|_| "database lock poisoned".to_owned())?;
        let mut statement = conn
            .prepare("SELECT app_type FROM aicli_takeover")
            .map_err(|error| error.to_string())?;
        let rows = statement
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|error| error.to_string())?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|error| error.to_string())?
    };
    Ok(controller::PROXY_APPS
        .iter()
        .filter(|app| {
            if managed.is_empty() {
                tier1_installed(app)
            } else {
                managed.iter().any(|id| id == app.as_str())
            }
        })
        .cloned()
        .collect())
}

/// 「已安装」以各客户端首次运行即创建的配置目录判定，避免绑定路径跑 shell 探测；
/// Desktop 无 CLI，用状态页同一套 `detect_installed` 推断。
fn tier1_installed(app: &AppType) -> bool {
    let home = crate::config::get_home_dir();
    match app {
        AppType::Claude => home.join(".claude").is_dir(),
        AppType::Codex => home.join(".codex").is_dir(),
        AppType::Gemini => home.join(".gemini").is_dir(),
        AppType::GrokBuild => home.join(".grok").is_dir(),
        AppType::ClaudeDesktop => crate::claude_desktop_config::is_installed(),
        _ => false,
    }
}

/// 测试辅助：拼接某客户端当前全部配置文件的文本，便于断言接管写入结果。
#[cfg(test)]
pub(crate) fn managed_client_text(app: &AppType) -> String {
    files(app)
        .map(|paths| {
            paths
                .iter()
                .filter_map(|path| std::fs::read_to_string(path).ok())
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default()
}

const ROUTE_MODEL_CLIENTS: [AppType; 4] = [
    AppType::GrokBuild,
    AppType::ClaudeDesktop,
    AppType::Claude,
    AppType::Codex,
];

/// Gemini uses the proxy directly. Other supported clients also need a local write.
pub(crate) async fn sync_profile_client(
    state: &AppState,
    app: &AppType,
) -> Result<bool, TakeoverError> {
    if !is_managed(&state.db, app) {
        return Ok(false);
    }
    if ROUTE_MODEL_CLIENTS.contains(app) {
        controller::resync_route(state, app)
            .await
            .map_err(|_| TakeoverError::Client)?;
    } else if tier::is_tier2(app) {
        // A profile change must not implicitly start a stopped proxy.
        if !state.proxy_service.is_running().await {
            return Ok(false);
        }
        resync_tier2(state, app).await?;
    } else {
        return Ok(false);
    }
    Ok(true)
}

pub(crate) fn watch_projection_changes(
    service: crate::services::ProxyService,
    db: std::sync::Arc<crate::Database>,
    mut changes: tokio::sync::watch::Receiver<String>,
) {
    let mut previous = changes.borrow().clone();
    tokio::spawn(async move {
        let mut state = AppState::new(db);
        state.proxy_service = service;
        while changes.changed().await.is_ok() {
            let next = changes.borrow_and_update().clone();
            if next == previous {
                continue;
            }
            previous = next;
            // Claude Code 的 /model、Codex 的模型目录也随配置集变化重写。
            for app in ROUTE_MODEL_CLIENTS {
                if is_managed(&state.db, &app)
                    && controller::resync_route(&state, &app).await.is_err()
                {
                    log::warn!("AICLI client projection refresh failed; retaining existing backup");
                }
            }
            for app in tier::TIER2_SUPPORTED {
                if is_managed(&state.db, &app) && resync_tier2(&state, &app).await.is_err() {
                    log::warn!(
                        "AICLI Tier 2 client projection refresh failed; keeping the last one"
                    );
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::super::{secrets::MemoryStore, seed};
    use super::*;
    use serde_json::json;
    use std::sync::Arc;
    struct Home {
        _dir: tempfile::TempDir,
        saved: Vec<(&'static str, Option<std::ffi::OsString>)>,
    }
    impl Home {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let saved = [
                "HOME",
                "USERPROFILE",
                "CC_SWITCH_TEST_HOME",
                "XDG_CONFIG_HOME",
            ]
            .into_iter()
            .map(|key| {
                let old = std::env::var_os(key);
                std::env::set_var(
                    key,
                    if key == "XDG_CONFIG_HOME" {
                        dir.path().join(".config")
                    } else {
                        dir.path().to_path_buf()
                    },
                );
                (key, old)
            })
            .collect();
            crate::settings::reload_settings().unwrap();
            Self { _dir: dir, saved }
        }
    }
    impl Drop for Home {
        fn drop(&mut self) {
            for (key, old) in self.saved.drain(..) {
                if let Some(old) = old {
                    std::env::set_var(key, old)
                } else {
                    std::env::remove_var(key)
                }
            }
            crate::settings::reload_settings().unwrap();
        }
    }
    async fn fixture() -> AppState {
        let db = Arc::new(crate::Database::memory().unwrap());
        seed::init(&db).unwrap();
        // 代理运行时的 load_cached 从钥匙串读绑定令牌（隔离 HOME 下退到
        // ~/.aicli-client/secrets.json）；没有令牌时快照为空，接管会报 NoModels。
        use super::super::secrets::SecretStore as _;
        super::super::secrets::KeyringStore::default()
            .set("access-token", "fixture-access-token")
            .unwrap();
        {
            let conn = db.conn.lock().unwrap();
            conn.execute("INSERT INTO aicli_account(id,user_id,username,user_group) VALUES(1,123,'takeover','fixture')",[]).unwrap();
            let data = ["grok-z", "alpha", "sonnet-model"]
                .into_iter()
                .map(|model| {
                    json!({
                        "model_name": model,
                        "enable_groups": ["fixture"],
                        "supported_endpoint_types": ["anthropic", "openai-response", "gemini"]
                    })
                })
                .collect::<Vec<_>>();
            let pricing = json!({"auto_groups":["fixture"],"data":data});
            for (kind, value) in [
                ("groups", json!({"data":{"fixture":{"ratio":1}}})),
                ("pricing", pricing),
            ] {
                conn.execute(
                    "INSERT INTO aicli_cache(kind,fetched_at,body_json) VALUES(?1,1,?2)",
                    rusqlite::params![kind, value.to_string()],
                )
                .unwrap();
            }
        }
        let mut config = db.get_proxy_config().await.unwrap();
        config.listen_port = 0;
        db.update_proxy_config(config).await.unwrap();
        AppState::new(db)
    }
    fn seed_files(app: &AppType) {
        for p in files(app)
            .unwrap()
            .into_iter()
            .take(if *app == AppType::Codex {
                3
            } else {
                usize::MAX
            })
        {
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            let text = if p.extension().is_some_and(|e| e == "toml") {
                "# Original formatting\nuser_value = true\n"
            } else if p.file_name().is_some_and(|n| n == ".env") {
                "# Original env\nUSER_VALUE=keep\n"
            } else if p.file_name().is_some_and(|n| n == "_meta.json") {
                "{\"entries\":[],\"note\": \"keep\"}\n"
            } else {
                "{\"note\": \"keep\"}\n"
            };
            std::fs::write(p, text).unwrap();
        }
    }
    #[tokio::test]
    #[serial_test::serial]
    async fn five_clients_restore_exact_bytes_and_keep_seed_rows_keyless() {
        for app in controller::PROXY_APPS {
            let _home = Home::new();
            let state = fixture().await;
            let store = MemoryStore::default();
            seed_files(&app);
            let before = snapshot(&app).unwrap();
            let seed_before = state
                .db
                .get_provider_by_id("aicli-main", app.as_str())
                .unwrap()
                .unwrap()
                .settings_config;
            take_over(&state, &store, &app, false).await.unwrap();
            let after = snapshot(&app).unwrap();
            let text = after
                .files
                .iter()
                .flatten()
                .map(|b| String::from_utf8_lossy(b))
                .collect::<Vec<_>>()
                .join("\n");
            let (proxy_url, _) = state.proxy_service.build_proxy_urls().await.unwrap();
            assert!(text.contains(&proxy_url), "{}", app.as_str());
            let token = super::super::local_auth::token_for(&state.db, app.as_str()).unwrap();
            assert!(text.contains(&token));
            assert!(!text.contains("sk-"));
            assert_eq!(
                state
                    .db
                    .get_provider_by_id("aicli-main", app.as_str())
                    .unwrap()
                    .unwrap()
                    .settings_config,
                seed_before
            );
            assert!(store.get(&account(&app)).unwrap().is_some());
            release(&state, &store, &app).await.unwrap();
            assert_eq!(
                snapshot(&app).unwrap().files,
                before.files,
                "{}",
                app.as_str()
            );
            assert!(store.get(&account(&app)).unwrap().is_none());
            assert!(status(&state).unwrap().is_empty());
        }
    }
    #[tokio::test]
    #[serial_test::serial]
    async fn tier2_opencode_writes_only_the_local_provider_and_restores_exact_bytes() {
        let app = AppType::OpenCode;
        for original in [
            None,
            Some((
                "opencode.json",
                "{\n  \"theme\": \"keep\",\n  \"provider\": {\"mine\": {\"npm\": \"own\"}}\n}\n",
            )),
            Some((
                "opencode.jsonc",
                "// keep this comment\n{\n  \"theme\": \"keep\"\n}\n",
            )),
        ] {
            let _home = Home::new();
            let state = fixture().await;
            let store = MemoryStore::default();
            let dir = crate::opencode_config::get_opencode_dir();
            if let Some((name, text)) = original {
                std::fs::create_dir_all(&dir).unwrap();
                std::fs::write(dir.join(name), text).unwrap();
            }
            let before = snapshot(&app).unwrap();

            take_over(&state, &store, &app, false).await.unwrap();
            let text = managed_client_text(&app);
            let (origin, _) = state.proxy_service.build_proxy_urls().await.unwrap();
            assert!(
                text.contains(&format!("{origin}/app/opencode/v1")),
                "{original:?}: {text}"
            );
            let token = super::super::local_auth::token_for(&state.db, "opencode").unwrap();
            assert!(text.contains(&token), "{original:?}");
            assert!(!text.contains("sk-"), "{original:?}");
            assert!(!text.contains("fixture-access-token"), "{original:?}");
            assert!(text.contains("\"alpha\""), "{original:?}: {text}");
            assert!(text.contains("@ai-sdk/openai-compatible"), "{original:?}");
            if original.is_some() {
                assert!(text.contains("keep"), "{original:?}: {text}");
            }
            // 只写入其中一个文件名：原来有哪个就改哪个。
            let written = snapshot(&app).unwrap().files;
            assert_eq!(written.iter().flatten().count(), 1, "{original:?}");
            assert_eq!(
                written[0].is_some(),
                matches!(original, Some(("opencode.jsonc", _))),
                "{original:?}"
            );
            let rows = status(&state).unwrap();
            assert_eq!(rows.len(), 1);
            assert_eq!(
                (rows[0].app.as_str(), rows[0].state.as_str()),
                ("opencode", "active")
            );
            assert!(state.proxy_service.is_running().await);
            assert!(store.get(&account(&app)).unwrap().is_some());

            // 再接管一次（如启动时续接）不重新备份，还原仍回到最初的字节。
            take_over(&state, &store, &app, false).await.unwrap();

            release(&state, &store, &app).await.unwrap();
            assert_eq!(snapshot(&app).unwrap().files, before.files, "{original:?}");
            assert!(store.get(&account(&app)).unwrap().is_none());
            assert!(status(&state).unwrap().is_empty());
            // Tier 2 是代理的最后一个使用者：还原后代理停掉。
            assert!(!state.proxy_service.is_running().await);
        }
    }
    /// J-03～J-07: a user-owned config per client, with a marker that must survive.
    fn tier2_original(app: &AppType) -> (&'static str, &'static str) {
        match app {
            AppType::OpenClaw => (
                "{\n  // mine\n  models: {\n    mode: 'merge',\n    providers: { mine: { baseUrl: 'https://keep.example/v1' } },\n  },\n}\n",
                "keep.example",
            ),
            AppType::Hermes => ("# mine\nmodel:\n  default: keep-me\n", "keep-me"),
            AppType::Mcode => (
                "# mine\ncustom_provider:\n  mine:\n    name: KeepMe\n",
                "KeepMe",
            ),
            AppType::Kimi => ("# mine\n[loop_control]\nmax_steps_per_turn = 77\n", "77"),
            AppType::Pi => (
                "{\n  \"providers\": {\n    \"mine\": { \"baseUrl\": \"https://keep.example/v1\" }\n  }\n}\n",
                "keep.example",
            ),
            AppType::Dsh => (
                "# mine\n- id: llm-pi-ai\n  config:\n    providers:\n      mine:\n        name: KeepMe\n        api: openai-completions\n        options:\n          baseURL: https://keep.example/v1\n",
                "keep.example",
            ),
            AppType::Omp => (
                "providers:\n  mine:\n    baseUrl: https://keep.example/v1\n    apiKey: keep-key\n",
                "keep.example",
            ),
            _ => unreachable!(),
        }
    }
    #[tokio::test]
    #[serial_test::serial]
    async fn tier2_clients_write_only_the_local_provider_and_restore_exact_bytes() {
        for app in [
            AppType::OpenClaw,
            AppType::Hermes,
            AppType::Mcode,
            AppType::Kimi,
            AppType::Pi,
            AppType::Omp,
            AppType::Dsh,
        ] {
            for seeded in [false, true] {
                let _home = Home::new();
                let state = fixture().await;
                let store = MemoryStore::default();
                let name = app.as_str();
                let (original, marker) = tier2_original(&app);
                let paths = files(&app).unwrap();
                if seeded {
                    std::fs::create_dir_all(paths[0].parent().unwrap()).unwrap();
                    std::fs::write(&paths[0], original).unwrap();
                }
                let before = snapshot(&app).unwrap();

                take_over(&state, &store, &app, false)
                    .await
                    .unwrap_or_else(|error| panic!("{name} seeded={seeded}: {error}"));
                let text = managed_client_text(&app);
                let (origin, _) = state.proxy_service.build_proxy_urls().await.unwrap();
                assert!(
                    text.contains(&format!("{origin}/app/{name}/v1")),
                    "{name} seeded={seeded}: {text}"
                );
                let token = super::super::local_auth::token_for(&state.db, name).unwrap();
                assert!(text.contains(&token), "{name} seeded={seeded}");
                assert!(!text.contains("sk-"), "{name} seeded={seeded}");
                assert!(!text.contains("fixture-access-token"), "{name}");
                assert!(text.contains("alpha"), "{name} seeded={seeded}: {text}");
                assert!(text.contains("aicli"), "{name} seeded={seeded}: {text}");
                if seeded {
                    assert!(text.contains(marker), "{name}: {text}");
                }
                let rows = status(&state).unwrap();
                assert_eq!(rows.len(), 1, "{name}");
                assert_eq!(
                    (rows[0].app.as_str(), rows[0].state.as_str()),
                    (name, "active")
                );
                assert!(state.proxy_service.is_running().await);

                // 续接（再次接管）不重新备份。
                take_over(&state, &store, &app, false).await.unwrap();

                release(&state, &store, &app).await.unwrap();
                assert_eq!(
                    snapshot(&app).unwrap().files,
                    before.files,
                    "{name} seeded={seeded}"
                );
                assert!(store.get(&account(&app)).unwrap().is_none());
                assert!(status(&state).unwrap().is_empty());
                assert!(!state.proxy_service.is_running().await);
            }
        }
    }
    #[tokio::test]
    #[serial_test::serial]
    async fn tier2_takeover_needs_routable_models_and_a_supported_client() {
        let _home = Home::new();
        let state = fixture().await;
        let store = MemoryStore::default();
        // 客户端绑到一个不存在的配置集：没有可投影的模型，客户端文件不动。
        state
            .db
            .conn
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO aicli_scope_binding VALUES('app','opencode','absent')",
                [],
            )
            .unwrap();
        assert_eq!(
            take_over(&state, &store, &AppType::OpenCode, false).await,
            Err(TakeoverError::NoModels)
        );
        assert!(snapshot(&AppType::OpenCode)
            .unwrap()
            .files
            .iter()
            .all(Option::is_none));
        // 还没通过 J 阶段验收的 Tier 2 客户端不提供接管。
        for app in [AppType::Agy] {
            assert_eq!(
                take_over(&state, &store, &app, false).await,
                Err(TakeoverError::Unsupported),
                "{}",
                app.as_str()
            );
        }
        assert!(status(&state).unwrap().is_empty());
    }
    #[test]
    fn grok_default_selection_three_levels() {
        let models = vec!["alpha".into(), "GROK-a".into(), "grok-z".into()];
        assert_eq!(choose_grok_model(&models, Some("grok-z")), Some("grok-z"));
        assert_eq!(choose_grok_model(&models, Some("absent")), Some("GROK-a"));
        assert_eq!(choose_grok_model(&models[..1], None), Some("alpha"));
        assert_eq!(choose_grok_model(&[], None), None);
    }
    /// 接管 Claude Code 时 `/model` 列配置集的全部模型（C2-02 别名），是否保留自带行跟设置走；
    /// 接管 Codex 时种子行带上配置集模型，由路由投影生成 `model_catalog_json` 目录。
    #[tokio::test]
    #[serial_test::serial]
    async fn claude_picker_and_codex_catalog_follow_the_profile() {
        let _home = Home::new();
        let state = fixture().await;
        let runtime = super::super::runtime::AicliRuntime::new(state.db.clone());
        let snap = runtime.cached_projection().unwrap();

        let app = AppType::Claude;
        let seed = state
            .db
            .get_provider_by_id("aicli-main", app.as_str())
            .unwrap()
            .unwrap();
        let models = routable_models(&state.db, &app, &snap, "anthropic").unwrap();
        assert!(!models.is_empty());
        let catalog = snap.catalog.as_ref().unwrap();
        let in_order = |names: &[String], app: &AppType| {
            let home = picker_home(app);
            names.windows(2).all(|pair| {
                super::super::picker::sort_key(&pair[0], catalog, home)
                    <= super::super::picker::sort_key(&pair[1], catalog, home)
            })
        };
        let row = prepare_projection(&state.db, &app, &snap, seed.clone()).unwrap();
        let picker = row.meta.unwrap().aicli_claude_picker.unwrap();
        // 推荐在前、生图视频在后、其余按厂商再按名字；codex-auto-* 不列；id 是 C2-02 别名；
        // 每行有说明（不再是统一的 "AICLI"）
        let labels = picker
            .options
            .iter()
            .map(|o| o.label.clone())
            .collect::<Vec<_>>();
        let mut expected = models
            .iter()
            .filter(|m| !super::super::picker::is_codex_auto(m))
            .cloned()
            .collect::<Vec<_>>();
        expected.sort();
        let mut got = labels.clone();
        got.sort();
        assert_eq!(got, expected);
        assert!(in_order(&labels, &app), "{labels:?}");
        for option in &picker.options {
            // 后台标了 1M 及以上窗口的模型 id 带 `[1M]`
            let mut id = super::super::alias::encode(&app, &option.label, Some(&state.db)).unwrap();
            if option
                .window
                .is_some_and(|w| w >= super::super::picker::ONE_M_WINDOW)
            {
                id.push_str("[1M]");
            }
            assert_eq!(option.id, id);
            assert_eq!(
                option.window,
                super::super::picker::context_window(&option.label, catalog)
            );
            assert!(option.id.starts_with("aicli-claude-"));
            assert!(!option.description.is_empty());
        }
        assert!(picker.keep_builtin, "kept by default");

        crate::settings::set_aicli_claude_keep_builtin_models(false).unwrap();
        let row = prepare_projection(&state.db, &app, &snap, seed).unwrap();
        crate::settings::set_aicli_claude_keep_builtin_models(true).unwrap();
        assert!(!row.meta.unwrap().aicli_claude_picker.unwrap().keep_builtin);

        let app = AppType::Codex;
        let seed = state
            .db
            .get_provider_by_id("aicli-main", app.as_str())
            .unwrap()
            .unwrap();
        let mut models = routable_models(&state.db, &app, &snap, "openai-response").unwrap();
        models.sort();
        let row = prepare_projection(&state.db, &app, &snap, seed).unwrap();
        let entries = row.settings_config["modelCatalog"]["models"]
            .as_array()
            .unwrap()
            .clone();
        let listed = entries
            .iter()
            .map(|m| m["model"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>();
        assert!(in_order(&listed, &app), "{listed:?}");
        let mut all = listed.clone();
        all.sort();
        // Codex 的目录保留全部模型（codex-auto-* 也在，只是标成不显示）
        assert_eq!(all, models);
        for entry in &entries {
            let name = entry["model"].as_str().unwrap();
            assert_eq!(
                entry["hidden"].as_bool(),
                Some(super::super::picker::is_codex_auto(name))
            );
        }
        assert!(entries
            .iter()
            .all(|m| m["description"].as_str().is_some_and(|d| !d.is_empty())));
        assert!(!row.settings_config.to_string().contains("sk-"));
    }

    #[tokio::test]
    #[serial_test::serial]
    async fn projection_models_and_empty_profile_are_exact() {
        let _home = Home::new();
        let state = fixture().await;
        let runtime = super::super::runtime::AicliRuntime::new(state.db.clone());
        let snap = runtime.cached_projection().unwrap();
        let app = AppType::ClaudeDesktop;
        let seed = state
            .db
            .get_provider_by_id("aicli-main", app.as_str())
            .unwrap()
            .unwrap();
        let row = prepare_projection(&state.db, &app, &snap, seed.clone()).unwrap();
        let profile = crate::claude_desktop_config::route_profile(
            &state.db,
            &row,
            "http://127.0.0.1:15821",
            &[],
        )
        .unwrap();
        let mut actual = profile["inferenceModels"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["name"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>();
        let mut expected = ["alpha", "grok-z", "sonnet-model"]
            .into_iter()
            .map(|m| super::super::alias::encode(&app, m, Some(&state.db)).unwrap())
            .collect::<Vec<_>>();
        actual.sort();
        expected.sort();
        assert_eq!(actual, expected);
        assert!(!profile.to_string().contains("sk-"));
        let app = AppType::GrokBuild;
        let seed = state
            .db
            .get_provider_by_id("aicli-main", app.as_str())
            .unwrap()
            .unwrap();
        let row = prepare_projection(&state.db, &app, &snap, seed).unwrap();
        let doc = row.settings_config["config"]
            .as_str()
            .unwrap()
            .parse::<toml::Value>()
            .unwrap();
        assert_eq!(
            doc["model"]["aicli"]["context_window"].as_integer(),
            Some(128000)
        );
        assert_eq!(doc["model"]["aicli"]["model"].as_str(), Some("grok-z"));
        state
            .db
            .conn
            .lock()
            .unwrap()
            .execute("DELETE FROM aicli_cache WHERE kind='pricing'", [])
            .unwrap();
        seed_files(&app);
        let before = snapshot(&app).unwrap();
        assert_eq!(
            take_over(&state, &MemoryStore::default(), &app, false)
                .await
                .unwrap_err(),
            TakeoverError::NoModels
        );
        assert_eq!(snapshot(&app).unwrap().files, before.files);
    }
    #[tokio::test]
    #[serial_test::serial]
    async fn legacy_conflict_requires_confirmation_and_preserves_original_backup() {
        let _home = Home::new();
        let state = fixture().await;
        let store = MemoryStore::default();
        let app = AppType::Claude;
        let p = files(&app).unwrap().remove(0);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, br#"{"env":{"ANTHROPIC_AUTH_TOKEN":"PROXY_MANAGED"}}"#).unwrap();
        let before = snapshot(&app).unwrap();
        assert_eq!(
            take_over(&state, &store, &app, false).await.unwrap_err(),
            TakeoverError::CcSwitchConflict
        );
        assert_eq!(snapshot(&app).unwrap().files, before.files);
        assert!(status(&state).unwrap().is_empty());
        take_over(&state, &store, &app, true).await.unwrap();
        take_over(&state, &store, &app, true).await.unwrap();
        release(&state, &store, &app).await.unwrap();
        assert_eq!(snapshot(&app).unwrap().files, before.files);
        let desktop = Snapshot {
            version: 1,
            files: vec![Some(
                format!("{{\"appliedId\":\"{LEGACY_CC_SWITCH_DESKTOP_PROFILE_ID}\"}}").into_bytes(),
            )],
        };
        assert!(conflict(&AppType::ClaudeDesktop, &desktop));
        let url = Snapshot {
            version: 1,
            files: vec![Some(
                format!("http://127.0.0.1:{LEGACY_CC_SWITCH_PORT}/v1").into_bytes(),
            )],
        };
        assert!(conflict(&AppType::Codex, &url));
    }
    #[tokio::test]
    #[serial_test::serial]
    async fn pending_takeover_recovers_on_startup_then_restores_original_bytes() {
        let _home = Home::new();
        let state = fixture().await;
        let store = MemoryStore::default();
        let app = AppType::Gemini;
        seed_files(&app);
        let before = snapshot(&app).unwrap();
        crate::mode::operation::failpoint::crash_at(Some("published:0"));
        let result = take_over(&state, &store, &app, false).await;
        crate::mode::operation::failpoint::crash_at(None);
        assert!(result.is_err());
        assert_eq!(
            current(&state, &app).unwrap().as_deref(),
            Some("taking_over")
        );
        startup(&state, &store).await.unwrap();
        assert_eq!(current(&state, &app).unwrap().as_deref(), Some("active"));
        assert!(crate::mode::state::apps_with_pending(
            &crate::live::engine::DeviceStore::for_device()
        )
        .unwrap()
        .is_empty());
        release(&state, &store, &app).await.unwrap();
        assert_eq!(snapshot(&app).unwrap().files, before.files);
    }
    #[tokio::test]
    #[serial_test::serial]
    async fn fingerprint_change_resyncs_desktop_and_grok_without_replacing_backup() {
        let _home = Home::new();
        let state = fixture().await;
        let store = MemoryStore::default();
        for app in [AppType::GrokBuild, AppType::ClaudeDesktop] {
            seed_files(&app);
            take_over(&state, &store, &app, false).await.unwrap();
        }
        let backups = [AppType::GrokBuild, AppType::ClaudeDesktop]
            .map(|app| store.get(&account(&app)).unwrap());
        // 生产语义：投影变更事件由代理运行时发布；resync 读同一个运行时的当前快照
        // （C3-10 修正后接管投影优先跟随运行中快照）。
        let running = state
            .proxy_service
            .aicli_runtime()
            .await
            .expect("running runtime");
        let receiver = running.projection_changes();
        watch_projection_changes(state.proxy_service.clone(), state.db.clone(), receiver);
        // Ensure the subscriber has captured the old fingerprint before publication.
        tokio::task::yield_now().await;
        let pricing = json!({"auto_groups":["fixture"],"data":[{"model_name":"replacement-grok","enable_groups":["fixture"],"supported_endpoint_types":["anthropic","openai-response"]}]});
        state
            .db
            .conn
            .lock()
            .unwrap()
            .execute(
                "UPDATE aicli_cache SET body_json=?1 WHERE kind='pricing'",
                [pricing.to_string()],
            )
            .unwrap();
        let next = running.cached_projection().unwrap().fingerprint.clone();
        assert!(!next.is_empty());
        running.reload_from_cache_for_test().unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let grok =
                    std::fs::read_to_string(crate::grok_config::get_grok_config_path()).unwrap();
                let desktop = snapshot(&AppType::ClaudeDesktop)
                    .unwrap()
                    .files
                    .into_iter()
                    .flatten()
                    .any(|b| String::from_utf8_lossy(&b).contains("replacement-grok"));
                if grok.contains("replacement-grok") && desktop {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("fingerprint publication must refresh both managed clients");
        for (app, backup) in [AppType::GrokBuild, AppType::ClaudeDesktop]
            .into_iter()
            .zip(backups)
        {
            assert_eq!(store.get(&account(&app)).unwrap(), backup);
            release(&state, &store, &app).await.unwrap();
        }
    }

    #[tokio::test]
    #[serial_test::serial]
    async fn desktop_over_limit_and_empty_catalog_never_touch_client_files() {
        let _home = Home::new();
        let state = fixture().await;
        let runtime = super::super::runtime::AicliRuntime::new(state.db.clone());
        let pricing = json!({"auto_groups":["fixture"],"data":(0..201).map(|n|json!({"model_name":format!("model-{n:03}"),"enable_groups":["fixture"],"supported_endpoint_types":["anthropic"]})).collect::<Vec<_>>()});
        state
            .db
            .conn
            .lock()
            .unwrap()
            .execute(
                "UPDATE aicli_cache SET body_json=?1 WHERE kind='pricing'",
                [pricing.to_string()],
            )
            .unwrap();
        let app = AppType::ClaudeDesktop;
        seed_files(&app);
        let before = snapshot(&app).unwrap();
        let seed = state
            .db
            .get_provider_by_id("aicli-main", app.as_str())
            .unwrap()
            .unwrap();
        assert_eq!(
            prepare_projection(&state.db, &app, &runtime.cached_projection().unwrap(), seed)
                .unwrap_err(),
            TakeoverError::TooManyModels
        );
        assert_eq!(snapshot(&app).unwrap().files, before.files);
        state
            .db
            .conn
            .lock()
            .unwrap()
            .execute("DELETE FROM aicli_cache WHERE kind='pricing'", [])
            .unwrap();
        for app in controller::PROXY_APPS {
            seed_files(&app);
            let before = snapshot(&app).unwrap();
            let store = MemoryStore::default();
            assert_eq!(
                take_over(&state, &store, &app, false).await.unwrap_err(),
                TakeoverError::NoModels
            );
            assert_eq!(snapshot(&app).unwrap().files, before.files);
            assert!(store.get(&account(&app)).unwrap().is_none());
        }
    }

    // ---------------------------------------------------------------
    // C3-10 修正：配置集整体停用（conservative）或全部模型受影响时，
    // 返回 ProfileNeedsRepair 而不是 NoModels。
    // ---------------------------------------------------------------

    fn hand_built_profile() -> crate::aicli::profiles::Profile {
        serde_json::from_str(
            r#"{"id":"p1","name":"P","source":"user","preset_id":null,"revision":1,
                "body":{"selected_groups":[],"selection_mode":"fixed_priority",
                "model_bindings":[],"resolved_conflicts":[],"line_policy":"inherit",
                "allow_fallback":true}}"#,
        )
        .unwrap()
    }

    /// 构造只含一个配置集 p1（由 active_profile_id 选中）的快照。
    fn hand_built_snapshot(
        compiled: crate::aicli::profiles::CompiledProfile,
        catalog_models: &[&str],
    ) -> super::super::runtime::RoutesSnapshot {
        use super::super::catalog::{Catalog, CatalogGroup, CatalogModel, Compatibility};
        use std::collections::BTreeMap;
        let mut models = BTreeMap::new();
        for name in catalog_models {
            models.insert(
                (*name).to_owned(),
                CatalogModel {
                    groups: vec!["fixture".to_owned()],
                    wire: BTreeMap::from([(
                        "openai-response".to_owned(),
                        "openai-response".to_owned(),
                    )]),
                    compat: BTreeMap::from([("openai-response".to_owned(), Compatibility::Full)]),
                    pricing: serde_json::Value::Null,
                },
            );
        }
        super::super::runtime::RoutesSnapshot {
            fingerprint: "fixture".to_owned(),
            catalog: Some(Catalog {
                groups: BTreeMap::from([(
                    "fixture".to_owned(),
                    CatalogGroup {
                        description: String::new(),
                        ratio: None,
                        ratio_known: false,
                    },
                )]),
                models,
                auto_available: false,
                auto_groups: vec!["fixture".to_owned()],
            }),
            profiles: BTreeMap::from([(
                "p1".to_owned(),
                super::super::runtime::ProfileRoutes {
                    profile: hand_built_profile(),
                    compiled,
                    token_ids: BTreeMap::new(),
                },
            )]),
            active_profile_id: Some("p1".to_owned()),
            selected_line_id: "main".to_owned(),
        }
    }

    fn hand_built_routes(names: &[&str]) -> Vec<super::super::profiles::ModelRoute> {
        names
            .iter()
            .map(|name| super::super::profiles::ModelRoute {
                public_model: (*name).to_owned(),
                upstream_model: (*name).to_owned(),
                ordered_groups: vec!["fixture".to_owned()],
            })
            .collect()
    }

    fn seed_grok_provider(db: &Arc<crate::Database>) -> crate::provider::Provider {
        seed::init(db).unwrap();
        db.get_provider_by_id("aicli-main", "grokbuild")
            .unwrap()
            .unwrap()
    }

    #[test]
    fn conservative_profile_reports_repair_needed_instead_of_no_models() {
        let db = Arc::new(crate::Database::memory().unwrap());
        let provider = seed_grok_provider(&db);
        // conservative 编译：无修复基线，整体停用，routes 为空。
        let compiled = super::super::profiles::CompiledProfile {
            routes: vec![],
            repair: super::super::profiles::RepairStatus {
                conservative: true,
                needs_repair: true,
                missing_groups: vec!["gone".to_owned()],
                affected_models: vec![],
            },
        };
        let snapshot = hand_built_snapshot(compiled, &["m1", "m2"]);
        let error = prepare_projection(&db, &AppType::GrokBuild, &snapshot, provider).unwrap_err();
        assert!(
            matches!(error, TakeoverError::ProfileNeedsRepair),
            "expected ProfileNeedsRepair, got {error:?}"
        );
    }

    #[test]
    fn all_models_affected_reports_repair_needed() {
        let db = Arc::new(crate::Database::memory().unwrap());
        let provider = seed_grok_provider(&db);
        let compiled = super::super::profiles::CompiledProfile {
            routes: hand_built_routes(&["m1", "m2"]),
            repair: super::super::profiles::RepairStatus {
                conservative: false,
                needs_repair: true,
                missing_groups: vec!["fixture".to_owned()],
                affected_models: vec!["m1".to_owned(), "m2".to_owned()],
            },
        };
        let snapshot = hand_built_snapshot(compiled, &["m1", "m2"]);
        let error = prepare_projection(&db, &AppType::GrokBuild, &snapshot, provider).unwrap_err();
        assert!(
            matches!(error, TakeoverError::ProfileNeedsRepair),
            "expected ProfileNeedsRepair, got {error:?}"
        );
    }

    #[test]
    fn catalog_gap_still_reports_no_models() {
        let db = Arc::new(crate::Database::memory().unwrap());
        let provider = seed_grok_provider(&db);
        // 路由里的 m1 不在目录（或目录有但不在快照目录表里）：这与修复无关。
        let compiled = super::super::profiles::CompiledProfile {
            routes: hand_built_routes(&["m1"]),
            repair: super::super::profiles::RepairStatus::default(),
        };
        let snapshot = hand_built_snapshot(compiled, &["other"]);
        let error = prepare_projection(&db, &AppType::GrokBuild, &snapshot, provider).unwrap_err();
        assert!(
            matches!(error, TakeoverError::NoModels),
            "expected NoModels, got {error:?}"
        );
    }

    #[tokio::test]
    #[serial_test::serial]
    async fn partially_affected_profile_still_projects_the_rest() {
        let _home = Home::new();
        let db = Arc::new(crate::Database::memory().unwrap());
        let provider = seed_grok_provider(&db);
        let compiled = super::super::profiles::CompiledProfile {
            routes: hand_built_routes(&["m1", "m2"]),
            repair: super::super::profiles::RepairStatus {
                conservative: false,
                needs_repair: true,
                missing_groups: vec!["fixture".to_owned()],
                affected_models: vec!["m1".to_owned()],
            },
        };
        let snapshot = hand_built_snapshot(compiled, &["m1", "m2"]);
        let projected = prepare_projection(&db, &AppType::GrokBuild, &snapshot, provider).unwrap();
        let config = projected.settings_config["config"].as_str().unwrap();
        assert!(config.contains("m2"), "remaining model missing: {config}");
        assert!(!config.contains("m1"), "affected model leaked: {config}");
    }
}
