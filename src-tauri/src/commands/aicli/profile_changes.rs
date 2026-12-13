//! Preview and commit the same local model plan using the route compiler.
use super::*;
use crate::aicli::runtime::ProfileRoutes;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

use crate::aicli::picker;

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ProfileChange {
    Browse {
        id: String,
    },
    Save {
        profile: Box<Profile>,
        target: Option<String>,
    },
    Apply {
        id: Option<String>,
        target: String,
    },
    Delete {
        id: String,
        revision: i64,
    },
}

#[derive(Clone, Serialize)]
struct PublishedModel {
    #[serde(flatten)]
    route: ModelRoute,
    client_id: Option<String>,
}

#[derive(Serialize)]
struct ClientPreview {
    app: String,
    state: String,
    before: Vec<PublishedModel>,
    after: Vec<PublishedModel>,
    added: Vec<String>,
    removed: Vec<String>,
    changed: Vec<String>,
    affected: bool,
    issue: Option<&'static str>,
}

#[derive(Serialize)]
pub struct ProfileChangePreview {
    version: String,
    clients: Vec<ClientPreview>,
    can_commit: bool,
    routes: Vec<ModelRoute>,
    repair: RepairStatus,
}

#[derive(Serialize)]
pub struct ClientSync {
    app: String,
    status: &'static str,
}
#[derive(Serialize)]
pub struct ProfileCommit {
    profile_id: String,
    clients: Vec<ClientSync>,
}

type Bindings = BTreeMap<(String, String), String>;

fn sql<T>(value: rusqlite::Result<T>) -> Result<T, AicliCommandError> {
    value.map_err(|_| AicliCommandError::database())
}

fn stale() -> AicliCommandError {
    AicliCommandError {
        code: "profile_preview_changed".into(),
        message: "The catalog or plan changed. Review the difference again.".into(),
        scopes: Vec::new(),
    }
}

type Current = (
    Bindings,
    BTreeMap<String, String>,
    i64,
    String,
    Option<String>,
);
fn current(conn: &Connection) -> Result<Current, AicliCommandError> {
    let mut stmt = sql(conn.prepare("SELECT scope,scope_key,profile_id FROM aicli_scope_binding WHERE scope IN ('app','global')"))?;
    let bindings =
        sql(sql(stmt.query_map([], |r| Ok(((r.get(0)?, r.get(1)?), r.get(2)?))))?.collect())?;
    let mut stmt = sql(conn.prepare("SELECT app_type,state FROM aicli_takeover"))?;
    let states = sql(sql(stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?))))?.collect())?;
    let (user, line, legacy) = sql(conn.query_row(
        "SELECT user_id,selected_line_id,active_profile_id FROM aicli_account WHERE id=1 AND user_id IS NOT NULL", [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    ).optional())?.ok_or_else(AicliCommandError::not_bound)?;
    Ok((bindings, states, user, line, legacy))
}

fn default_id(bindings: &Bindings, legacy: Option<&str>) -> String {
    bindings
        .get(&("global".into(), "".into()))
        .map(String::as_str)
        .or(legacy)
        .unwrap_or("recommended")
        .to_owned()
}

fn effective(bindings: &Bindings, legacy: Option<&str>, app: &AppType) -> String {
    bindings
        .get(&("app".into(), app.as_str().into()))
        .cloned()
        .unwrap_or_else(|| default_id(bindings, legacy))
}

fn binding_key(target: &str) -> Result<(String, String), AicliCommandError> {
    if target == "global" {
        return Ok(("global".into(), "".into()));
    }
    if takeover::supported_apps().any(|app| app.as_str() == target) {
        return Ok(("app".into(), target.into()));
    }
    Err(AicliCommandError::invalid_input(
        "Unsupported model plan target",
    ))
}

fn project(
    aliases: &BTreeMap<String, String>,
    profile: &ProfileRoutes,
    catalog: &Catalog,
    app: &AppType,
    grok_model: Option<&str>,
) -> Result<(Vec<PublishedModel>, Option<&'static str>), AicliCommandError> {
    let mut routes = takeover::client_routes(
        &profile.compiled,
        Some(catalog),
        app,
        takeover::client_protocol(app),
    );
    // The Codex catalog retains auto-review entries, but neither picker displays them.
    if matches!(app, AppType::Claude | AppType::Codex) {
        routes.retain(|r| !picker::hidden_from_picker(r));
        let home = takeover::picker_home(app);
        routes.sort_by_cached_key(|r| picker::sort_key(&r.upstream_model, catalog, home));
    }
    let issue = if routes.is_empty() {
        Some(if profile.compiled.repair.needs_repair {
            "profile_needs_repair"
        } else {
            "no_models"
        })
    } else if *app == AppType::ClaudeDesktop && routes.len() > 200 {
        Some("too_many_models")
    } else {
        None
    };
    if *app == AppType::GrokBuild {
        let names: Vec<_> = routes.iter().map(|r| r.public_model.clone()).collect();
        let chosen = takeover::choose_grok_model(&names, grok_model);
        routes.retain(|r| Some(r.public_model.as_str()) == chosen);
    }
    let models = routes
        .into_iter()
        .map(|route| {
            let client_id = match app {
                AppType::Claude => Some(takeover::claude_picker_id(
                    &route.public_model,
                    picker::context_window(&route.upstream_model, catalog),
                )?),
                AppType::ClaudeDesktop => aliases.get(&route.public_model).cloned(),
                _ => Some(route.public_model.clone()),
            };
            Ok(PublishedModel {
                route: route.clone(),
                client_id,
            })
        })
        .collect::<Result<_, AicliCommandError>>()?;
    Ok((models, issue))
}

fn diff(
    before: &[PublishedModel],
    after: &[PublishedModel],
) -> (Vec<String>, Vec<String>, Vec<String>) {
    let index = |rows: &[PublishedModel]| {
        rows.iter()
            .map(|r| {
                (
                    r.route.public_model.clone(),
                    (
                        r.route.upstream_model.clone(),
                        r.route.ordered_groups.clone(),
                    ),
                )
            })
            .collect::<BTreeMap<_, _>>()
    };
    let old = index(before);
    let new = index(after);
    (
        new.keys()
            .filter(|name| !old.contains_key(*name))
            .cloned()
            .collect(),
        old.keys()
            .filter(|name| !new.contains_key(*name))
            .cloned()
            .collect(),
        new.iter()
            .filter(|(name, route)| old.get(*name).is_some_and(|old| old != *route))
            .map(|(name, _)| name.clone())
            .collect(),
    )
}

struct Prepared {
    preview: ProfileChangePreview,
    next: RoutesSnapshot,
    id: String,
    binding: Option<((String, String), Option<String>)>,
    generation: u64,
}

fn prepare(
    conn: &Connection,
    change: &ProfileChange,
    grok_model: Option<&str>,
) -> Result<Prepared, AicliCommandError> {
    let generation = crate::aicli::cache::binding_generation();
    let (catalog, max, directory) =
        profiles::cached_catalog(conn).ok_or_else(|| AicliCommandError {
            code: "catalog_unavailable".into(),
            message: "The model catalog has not synced yet".into(),
            scopes: Vec::new(),
        })?;
    let (bindings, states, user, line, legacy) = current(conn)?;
    let mut saved = ProfileStore::list_in(conn)?;
    for profile in &mut saved {
        profile.body.initialize_selection(&catalog);
    }
    let profiles_fingerprint =
        serde_json::to_vec(&saved).map_err(|_| AicliCommandError::database())?;
    let version_payload = serde_json::to_vec(&(
        &directory,
        bindings.iter().collect::<Vec<_>>(),
        &states,
        user,
        &line,
        &legacy,
        generation,
        grok_model,
        change,
    ))
    .map_err(|_| AicliCommandError::database())?;
    let version = format!(
        "{:x}",
        Sha256::new()
            .chain_update(profiles_fingerprint)
            .chain_update(version_payload)
            .finalize()
    );

    let mut before = BTreeMap::new();
    for profile in saved.into_iter().chain([
        profiles::preset("recommended", &catalog)?,
        profiles::preset("low_cost", &catalog)?,
    ]) {
        let baseline = ProfileStore::baseline_in(conn, &profile.id)?;
        let compiled = ProfileStore::project(&profile, &catalog, max, baseline.as_ref())?;
        before.insert(
            profile.id.clone(),
            ProfileRoutes {
                profile,
                compiled,
                token_ids: BTreeMap::new(),
            },
        );
    }
    let mut after = before.clone();
    let mut new_legacy = legacy.clone();
    let mut new_bindings = bindings.clone();
    let mut binding = None;
    let id;
    match change {
        ProfileChange::Browse { id: requested } => id = requested.clone(),
        ProfileChange::Save { profile, target } => {
            id = profile.id.clone();
            if matches!(profile.id.as_str(), "recommended" | "low_cost")
                || profile.source == "system"
            {
                return Err(ProfileError::ReadOnly.into());
            }
            if before.get(&id).map_or(0, |old| old.profile.revision) != profile.revision {
                return Err(ProfileError::RevisionConflict.into());
            }
            let mut candidate = profile.as_ref().clone();
            candidate.body.initialize_selection(&catalog);
            candidate.body.resolved_conflicts = profiles::conflicts(&candidate, &catalog);
            profiles::validate(&candidate, &catalog)?;
            let compiled = ProfileStore::project(&candidate, &catalog, max, None)?;
            candidate.revision = candidate
                .revision
                .checked_add(1)
                .ok_or(ProfileError::Invalid)?;
            after.insert(
                id.clone(),
                ProfileRoutes {
                    profile: candidate,
                    compiled,
                    token_ids: BTreeMap::new(),
                },
            );
            if let Some(target) = target {
                binding = Some((binding_key(target)?, Some(id.clone())));
            }
        }
        ProfileChange::Apply {
            id: requested,
            target,
        } => {
            let key = binding_key(target)?;
            if requested.is_none() && key.0 != "app" {
                return Err(AicliCommandError::invalid_input(
                    "Select a default model plan",
                ));
            }
            id = requested
                .clone()
                .unwrap_or_else(|| default_id(&bindings, legacy.as_deref()));
            binding = Some((key, requested.clone()));
        }
        ProfileChange::Delete {
            id: requested,
            revision,
        } => {
            if matches!(requested.as_str(), "recommended" | "low_cost") {
                return Err(ProfileError::ReadOnly.into());
            }
            if before.get(requested).map(|entry| entry.profile.revision) != Some(*revision) {
                return Err(ProfileError::RevisionConflict.into());
            }
            after.remove(requested);
            new_bindings.retain(|_, selected| selected != requested);
            if default_id(&bindings, legacy.as_deref()) == *requested {
                binding = Some((binding_key("global")?, Some("recommended".into())));
            }
            if new_legacy.as_ref() == Some(requested) {
                new_legacy = None;
            }
            id = default_id(&new_bindings, new_legacy.as_deref());
        }
    }
    if let Some((key, selected)) = &binding {
        if let Some(selected) = selected {
            new_bindings.insert(key.clone(), selected.clone());
        } else {
            new_bindings.remove(key);
        }
    }
    let id = if matches!(change, ProfileChange::Delete { .. }) {
        default_id(&new_bindings, new_legacy.as_deref())
    } else {
        id
    };
    let selected = after.get(&id).ok_or(ProfileError::Invalid)?;
    let aliases =
        crate::aicli::alias::read_map_in(conn).map_err(|_| AicliCommandError::database())?;
    let mut clients = Vec::new();
    for app in takeover::supported_apps() {
        let old_id = effective(&bindings, legacy.as_deref(), app);
        let new_id = effective(&new_bindings, new_legacy.as_deref(), app);
        let state = states.get(app.as_str()).map_or("inactive", String::as_str);
        let affected = old_id != new_id
            || matches!(change, ProfileChange::Save { .. } if new_id == id)
            || matches!(change, ProfileChange::Apply { target, .. } if target == app.as_str());
        let old = match before.get(&old_id) {
            Some(old) => project(&aliases, old, &catalog, app, grok_model)?.0,
            None => Vec::new(),
        };
        let desired = if affected {
            after.get(&new_id).ok_or(ProfileError::Invalid)?
        } else {
            selected
        };
        let (new, issue) = project(&aliases, desired, &catalog, app, grok_model)?;
        let (added, removed, changed) = diff(&old, &new);
        clients.push(ClientPreview {
            app: app.as_str().into(),
            state: state.into(),
            before: old,
            after: new,
            added,
            removed,
            changed,
            affected,
            issue,
        });
    }
    let can_commit = clients.iter().all(|v| {
        !v.affected
            || (!matches!(v.state.as_str(), "taking_over" | "releasing")
                && (v.state != "active" || v.issue.is_none()))
    });
    let preview = ProfileChangePreview {
        version,
        clients,
        can_commit,
        routes: selected.compiled.routes.clone(),
        repair: selected.compiled.repair.clone(),
    };
    let next = RoutesSnapshot {
        fingerprint: AicliRuntime::profile_fingerprint(
            &catalog,
            after.values().map(|entry| &entry.profile),
            max,
            &line,
            new_legacy.as_deref(),
        )?,
        catalog: Some(catalog),
        profiles: after,
        active_profile_id: new_legacy,
        selected_line_id: line,
    };
    Ok(Prepared {
        preview,
        next,
        id,
        binding,
        generation,
    })
}

impl AicliServices {
    pub fn preview_profile_change(
        &self,
        change: &ProfileChange,
    ) -> Result<ProfileChangePreview, AicliCommandError> {
        let grok = takeover::grok_current_model().unwrap_or_default();
        let conn = self
            .db
            .conn
            .lock()
            .map_err(|_| AicliCommandError::database())?;
        Ok(prepare(&conn, change, grok.as_deref())?.preview)
    }

    pub async fn commit_profile_change(
        &self,
        change: ProfileChange,
        version: String,
    ) -> Result<ProfileCommit, AicliCommandError> {
        if matches!(change, ProfileChange::Browse { .. }) {
            return Err(AicliCommandError::invalid_input(
                "Browse does not make changes",
            ));
        }
        let _operation = self.profile_operation.lock().await;
        let running = self.app_state.proxy_service.aicli_runtime().await;
        let worker = running
            .clone()
            .unwrap_or_else(|| AicliRuntime::new(self.db.clone()));
        let _refresh = worker.refresh_lock.lock().await;
        let grok = takeover::grok_current_model().unwrap_or_default();
        let mut prepared = {
            let conn = self
                .db
                .conn
                .lock()
                .map_err(|_| AicliCommandError::database())?;
            prepare(&conn, &change, grok.as_deref())?
        };
        if prepared.preview.version != version {
            return Err(stale());
        }
        if !prepared.preview.can_commit {
            return Err(AicliCommandError::invalid_input(
                "A managed client cannot use this model plan",
            ));
        }
        let credentials = if running.is_some()
            || prepared
                .preview
                .clients
                .iter()
                .any(|v| v.affected && v.state == "active")
        {
            worker.prepare_profile_snapshot(&mut prepared.next).await?
        } else {
            Default::default()
        };
        let grok = takeover::grok_current_model().unwrap_or_default();
        let running_now = self.app_state.proxy_service.aicli_runtime().await;
        if !match (&running, &running_now) {
            (Some(old), Some(now)) => Arc::ptr_eq(old, now),
            (None, None) => true,
            _ => false,
        } {
            return Err(stale());
        }
        {
            let mut conn = self
                .db
                .conn
                .lock()
                .map_err(|_| AicliCommandError::database())?;
            let tx = sql(conn.transaction())?;
            let checked = prepare(&tx, &change, grok.as_deref())?;
            if checked.preview.version != version || prepared.generation != checked.generation {
                return Err(stale());
            }
            match &change {
                ProfileChange::Save { profile, .. } => {
                    let entry = &prepared.next.profiles[&prepared.id];
                    let mut candidate = entry.profile.clone();
                    candidate.revision = profile.revision;
                    ProfileStore::save_in(
                        &tx,
                        &candidate,
                        prepared
                            .next
                            .catalog
                            .as_ref()
                            .ok_or(ProfileError::Invalid)?,
                    )?;
                    ProfileStore::write_baseline(&tx, &candidate.id, &entry.compiled)?;
                }
                ProfileChange::Delete { id, revision } => {
                    ProfileStore::delete_in(&tx, id, *revision)?
                }
                _ => {}
            }
            if let Some(((scope, key), selected)) = prepared.binding {
                if let Some(id) = selected {
                    sql(tx.execute("INSERT INTO aicli_scope_binding(scope,scope_key,profile_id) VALUES(?1,?2,?3) ON CONFLICT(scope,scope_key) DO UPDATE SET profile_id=excluded.profile_id", (scope, key, id)))?;
                } else {
                    sql(tx.execute(
                        "DELETE FROM aicli_scope_binding WHERE scope=?1 AND scope_key=?2",
                        (scope, key),
                    ))?;
                }
            }
            sql(tx.commit())?;
            if let Some(runtime) = &running {
                runtime.publish_profile_snapshot(prepared.next, credentials);
            }
        }
        drop(_refresh);
        let affected: BTreeSet<_> = prepared
            .preview
            .clients
            .iter()
            .filter(|v| v.affected)
            .map(|v| v.app.as_str())
            .collect();
        let mut clients = Vec::new();
        for app in takeover::supported_apps().filter(|app| affected.contains(app.as_str())) {
            clients.push(self.sync_profile_client(app).await);
        }
        self.events.data_updated("profile_change");
        Ok(ProfileCommit {
            profile_id: prepared.id,
            clients,
        })
    }

    async fn sync_profile_client(&self, app: &AppType) -> ClientSync {
        let status = if !takeover::is_managed(&self.db, app) {
            "future_takeover"
        } else if !self.app_state.proxy_service.is_running().await {
            "proxy_stopped"
        } else {
            match takeover::sync_profile_client(&self.app_state, app).await {
                Ok(true) => "written",
                Ok(false) => "proxy_updated",
                Err(_) => "write_failed",
            }
        };
        ClientSync {
            app: app.as_str().into(),
            status,
        }
    }

    pub async fn retry_profile_client(&self, app: String) -> Result<ClientSync, AicliCommandError> {
        let app = takeover::supported_apps()
            .find(|client| client.as_str() == app)
            .ok_or_else(|| AicliCommandError::invalid_input("Unsupported client"))?;
        let _operation = self.profile_operation.lock().await;
        Ok(self.sync_profile_client(app).await)
    }
}

#[tauri::command]
pub async fn aicli_preview_profile_change(
    state: State<'_, AicliState>,
    change: ProfileChange,
) -> Result<ProfileChangePreview, AicliCommandError> {
    state.0.preview_profile_change(&change)
}

#[tauri::command]
pub async fn aicli_commit_profile_change(
    state: State<'_, AicliState>,
    change: ProfileChange,
    version: String,
) -> Result<ProfileCommit, AicliCommandError> {
    state.0.commit_profile_change(change, version).await
}

#[tauri::command]
pub async fn aicli_retry_profile_client(
    state: State<'_, AicliState>,
    app: String,
) -> Result<ClientSync, AicliCommandError> {
    state.0.retry_profile_client(app).await
}
