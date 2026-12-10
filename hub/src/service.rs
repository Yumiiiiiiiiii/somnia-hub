//! Service layer: every operation the UI can trigger. Quick ones are sync, network/process ones are async and are
//! run on the tokio runtime by the UI layer; long ones are cancellable tasks reported through `TaskHub`.
use crate::backup;
use crate::db::{Db, ProjectRow};
use crate::download::{self, DownloadOptions};
use crate::error::{AppError, Result};
use crate::settings::{AppPaths, Settings};
use crate::tasks::{TaskCtx, TaskHub};
use crate::{projects, sdk, security, unity, upm};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::Arc;

pub struct AppState {
    pub paths: AppPaths,
    pub settings: Mutex<Settings>,
    pub db: Mutex<Db>,
    pub tasks: TaskHub,
    pub last_sdk_remote: Mutex<Option<download::RemoteInfo>>,
    pub rt: tokio::runtime::Handle,
}

fn now() -> i64 {
    projects::unix_secs(std::time::SystemTime::now()).unwrap_or(0)
}

fn settings_path(s: &AppState) -> PathBuf {
    s.paths.data.join("settings.json")
}

pub fn get_settings(s: &Arc<AppState>) -> Settings {
    s.settings.lock().unwrap().clone()
}

pub fn save_settings(s: &Arc<AppState>, settings: Settings) -> Result<()> {
    settings.save(&settings_path(s))?;
    *s.settings.lock().unwrap() = settings;
    Ok(())
}

// ---------- Unity editors ----------

async fn discover_editors(settings: &Settings) -> Vec<unity::UnityEditor> {
    let mut lists = vec![];
    let cli = settings.unity_cli_path.clone().filter(|p| p.is_file()).or_else(unity::find_unity_cli);
    let mut roots: Vec<PathBuf> = settings.extra_editor_dirs.clone();
    if let Some(cli) = &cli {
        match unity::discover_via_cli(cli).await {
            Ok(v) => lists.push(v),
            Err(e) => tracing::warn!("unity cli discovery failed: {e}"),
        }
        if let Ok(Ok(out)) = tokio::time::timeout(std::time::Duration::from_secs(30), crate::procutil::tokio_cmd(cli).arg("install-path").kill_on_drop(true).output()).await
            && let Some(p) = String::from_utf8_lossy(&out.stdout).lines().find_map(|l| l.strip_prefix("path\t")) {
                roots.push(PathBuf::from(p.trim()));
            }
    }
    roots.push(PathBuf::from(r"C:\Program Files\Unity\Hub\Editor"));
    for r in roots {
        lists.push(unity::scan_editors_dir(&r));
    }
    unity::merge_editors(lists)
}

#[derive(Serialize, Clone)]
pub struct EditorsView {
    pub cli_path: Option<PathBuf>,
    pub editors: Vec<unity::UnityEditor>,
}

pub async fn list_editors(s: &Arc<AppState>) -> Result<EditorsView> {
    let settings = s.settings.lock().unwrap().clone();
    let cli_path = settings.unity_cli_path.clone().filter(|p| p.is_file()).or_else(unity::find_unity_cli);
    Ok(EditorsView { cli_path, editors: discover_editors(&settings).await })
}

// ---------- Projects ----------

#[derive(Serialize, Clone)]
pub struct ProjectView {
    #[serde(flatten)]
    pub row: ProjectRow,
    pub inspect: projects::ProjectInspect,
    pub path_exists: bool,
    pub required_unity: Option<String>,
    pub editor_installed: bool,
    pub sdk_release_resolved: Option<String>,
    /// `open` (a Unity process has it), `stale_lock` (lock file but no process), `closed`.
    pub open_state: &'static str,
}

fn view(release_of: impl FnOnce(&str) -> Option<String>, row: ProjectRow, editors: &[unity::UnityEditor], running: &[String]) -> ProjectView {
    let p = PathBuf::from(&row.path);
    let inspect = projects::inspect(&p);
    let required = row.unity_override.clone().or_else(|| inspect.unity_version.clone());
    let editor_installed = required.as_ref().map(|v| editors.iter().any(|e| &e.version == v)).unwrap_or(false);
    let sdk_release_resolved = row.sdk_release.clone().or_else(|| inspect.sdk_fingerprint.as_deref().and_then(release_of));
    let open_state = if unity::is_project_open(&p, running) { "open" } else if inspect.lockfile_present { "stale_lock" } else { "closed" };
    ProjectView { path_exists: p.is_dir(), row, inspect, required_unity: required, editor_installed, sdk_release_resolved, open_state }
}

pub async fn list_projects(s: &Arc<AppState>) -> Result<Vec<ProjectView>> {
    let settings = s.settings.lock().unwrap().clone();
    let editors = discover_editors(&settings).await;
    let rows = s.db.lock().unwrap().list_projects()?;
    let running = tokio::task::spawn_blocking(unity::running_project_paths).await.unwrap_or_default();
    // `view` reads and hashes project files, so the database is locked for each lookup only: the UI thread
    // needs it for favorites, renames and the like
    let release_of = |f: &str| s.db.lock().unwrap().release_for_fingerprint(f).ok().flatten();
    Ok(rows.into_iter().map(|r| view(release_of, r, &editors, &running)).collect())
}

fn folder_name(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "Project".into())
}

pub fn add_project(s: &Arc<AppState>, path: String) -> Result<ProjectRow> {
    let p = dunce::canonicalize(&path).map_err(|_| AppError::NotFound(path.clone()))?;
    if !projects::is_unity_project(&p) {
        return Err(AppError::Other("not_a_unity_project".into()));
    }
    s.db.lock().unwrap().add_project(&p.to_string_lossy(), &folder_name(&p), now())
}

pub async fn scan_folder(path: String) -> Result<Vec<PathBuf>> {
    let p = dunce::canonicalize(&path).map_err(|_| AppError::NotFound(path))?;
    tokio::task::spawn_blocking(move || projects::scan_for_projects(&p, 3)).await.map_err(|e| AppError::Other(e.to_string()))
}

pub fn remove_project(s: &Arc<AppState>, id: String) -> Result<bool> {
    s.db.lock().unwrap().remove_project(&id)
}

pub fn set_project_favorite(s: &Arc<AppState>, id: String, favorite: bool) -> Result<()> {
    s.db.lock().unwrap().set_favorite(&id, favorite)
}

pub fn set_project_tags(s: &Arc<AppState>, id: String, tags: Vec<String>) -> Result<()> {
    let tags: Vec<String> = tags.into_iter().map(|t| t.trim().to_string()).filter(|t| !t.is_empty()).collect();
    s.db.lock().unwrap().set_tags(&id, &tags)
}

pub fn set_project_kind(s: &Arc<AppState>, id: String, kind: String) -> Result<()> {
    if !["avatar", "world", "wearable", "general", "unknown"].contains(&kind.as_str()) {
        return Err(AppError::Other("bad_kind".into()));
    }
    s.db.lock().unwrap().set_kind(&id, &kind)
}

pub fn rename_project(s: &Arc<AppState>, id: String, name: String) -> Result<()> {
    let name = name.trim();
    if name.is_empty() || name.len() > 120 {
        return Err(AppError::Other("bad_name".into()));
    }
    s.db.lock().unwrap().set_name(&id, name)
}

fn project_path(s: &AppState, id: &str) -> Result<(ProjectRow, PathBuf)> {
    let row = s.db.lock().unwrap().get(id)?.ok_or_else(|| AppError::NotFound(id.to_string()))?;
    let p = PathBuf::from(&row.path);
    Ok((row, p))
}

pub fn reveal_project(s: &Arc<AppState>, id: String) -> Result<()> {
    let (_, p) = project_path(s, &id)?;
    if !p.is_dir() {
        return Err(AppError::NotFound(p.to_string_lossy().into()));
    }
    std::process::Command::new("explorer").arg(&p).spawn()?;
    Ok(())
}

/// Launch the project in its matching Editor. Refuses when a lock file shows it is already open or no editor matches.
pub async fn launch_project(s: &Arc<AppState>, id: String) -> Result<()> {
    let (row, p) = project_path(s, &id)?;
    let insp = projects::inspect(&p);
    if !insp.is_unity_project {
        return Err(AppError::Other("not_a_unity_project".into()));
    }
    let running = tokio::task::spawn_blocking(unity::running_project_paths).await.unwrap_or_default();
    if unity::is_project_open(&p, &running) {
        return Err(AppError::Conflict("project_open".into()));
    }
    let want = row.unity_override.clone().or(insp.unity_version.clone()).ok_or_else(|| AppError::Other("no_unity_version".into()))?;
    let settings = s.settings.lock().unwrap().clone();
    let editors = discover_editors(&settings).await;
    let ed = editors.iter().find(|e| e.version == want).ok_or_else(|| AppError::NotFound(format!("editor {want}")))?;
    std::process::Command::new(&ed.path).arg("-projectPath").arg(&p).spawn()?;
    s.db.lock().unwrap().touch_opened(&id, now())?;
    Ok(())
}

// ---------- SDK ----------

#[derive(Serialize, Clone)]
pub struct SdkStatus {
    pub url: &'static str,
    pub remote: Option<download::RemoteInfo>,
    pub update: sdk::UpdateState,
    pub cached_release: Option<String>,
    pub error: Option<String>,
}

pub async fn sdk_status(s: &Arc<AppState>) -> Result<SdkStatus> {
    let client = download::build_client()?;
    let opts = DownloadOptions::default();
    let last = s.last_sdk_remote.lock().unwrap().clone();
    match download::probe(&client, sdk::OFFICIAL_ZIP_URL, &opts).await {
        Ok(info) => {
            let update = sdk::compare(last.as_ref(), &info);
            let cached = s.paths.cache.join(sdk::cache_name(&info));
            let cached_release = if cached.is_file() { sdk::release_from_zip(&cached).ok().flatten() } else { None };
            Ok(SdkStatus { url: sdk::OFFICIAL_ZIP_URL, remote: Some(info), update, cached_release, error: None })
        }
        Err(e) => Ok(SdkStatus { url: sdk::OFFICIAL_ZIP_URL, remote: None, update: sdk::UpdateState::Unknown, cached_release: None, error: Some(e.to_string()) }),
    }
}

#[derive(serde::Deserialize)]
pub struct CreateProjectArgs {
    pub name: String,
    pub parent_dir: String,
    pub kind: String,
}

/// Download (or reuse the cached) official SDK ZIP, extract it safely into `<parent>/<name>`, register it.
pub fn create_project_from_sdk(s: &Arc<AppState>, args: CreateProjectArgs) -> Result<String> {
    let name = args.name.trim().to_string();
    if name.is_empty() || name.len() > 100 || name.contains(['/', '\\', ':', '\0']) || name == "." || name == ".." {
        return Err(AppError::Other("bad_name".into()));
    }
    let parent = dunce::canonicalize(&args.parent_dir).map_err(|_| AppError::NotFound(args.parent_dir.clone()))?;
    let dest = security::join_within(&parent, &name)?;
    if dest.exists() && std::fs::read_dir(&dest).map(|mut d| d.next().is_some()).unwrap_or(true) {
        return Err(AppError::Conflict("destination_not_empty".into()));
    }
    let cache_dir = s.paths.cache.clone();
    let kind = args.kind;
    Ok(start_task(s, "sdk_create", name.clone(), move |ctx| async move {
        let r = run_create(&ctx, &cache_dir, &dest, &name, &kind).await;
        if let Err(e) = &r
            && !matches!(e, AppError::Conflict(_))
        {
            let _ = std::fs::remove_dir_all(&dest); // never leave a half-extracted project behind
        }
        r
    }))
}

/// Probe the official server, download the SDK ZIP unless the cached copy matches, return its path and the probe.
/// Download progress is scaled to `0..=scale` percent.
async fn ensure_sdk_zip(ctx: &TaskCtx, cache_dir: &Path, scale: f64) -> Result<(PathBuf, download::RemoteInfo)> {
    let client = download::build_client()?;
    let opts = DownloadOptions::default();
    ctx.progress(None, Some("check".into()), None, None);
    let info = download::probe(&client, sdk::OFFICIAL_ZIP_URL, &opts).await?;
    let zip = cache_dir.join(sdk::cache_name(&info));
    let cached_ok = zip.is_file() && std::fs::metadata(&zip).map(|m| Some(m.len()) == info.size).unwrap_or(false);
    if !cached_ok {
        let c = ctx.clone();
        download::download(&client, sdk::OFFICIAL_ZIP_URL, &zip, &opts, &ctx.cancel, move |p| {
            let pct = p.total.map(|t| p.downloaded as f64 * scale / t.max(1) as f64);
            c.progress(pct, Some("download".into()), Some(p.bytes_per_sec), p.eta_secs);
        })
        .await?;
    }
    Ok((zip, info))
}

async fn run_create(ctx: &TaskCtx, cache_dir: &Path, dest: &Path, name: &str, kind: &str) -> Result<()> {
    let (zip, info) = ensure_sdk_zip(ctx, cache_dir, 70.0).await?;
    let release = sdk::release_from_zip(&zip)?;
    let (zip2, dest2, cancel, c) = (zip.clone(), dest.to_path_buf(), ctx.cancel.clone(), ctx.clone());
    tokio::task::spawn_blocking(move || {
        security::safe_extract(&zip2, &dest2, true, &security::ExtractLimits::default(), &cancel, |d, t| {
            c.progress(Some(70.0 + d as f64 * 28.0 / t.max(1) as f64), Some("extract".into()), None, None);
        })
    })
    .await
    .map_err(|e| AppError::Other(e.to_string()))??;
    ctx.progress(Some(99.0), Some("register".into()), None, None);
    let insp = projects::inspect(dest);
    if !insp.is_unity_project {
        return Err(AppError::Integrity("extracted SDK is not a Unity project".into()));
    }
    let st = ctx.app.clone();
    let db = st.db.lock().unwrap();
    let row = db.add_project(&dest.to_string_lossy(), name, now())?;
    db.set_kind(&row.id, if ["avatar", "world", "wearable", "general"].contains(&kind) { kind } else { "unknown" })?;
    if let Some(rel) = &release {
        db.set_sdk_release(&row.id, Some(rel))?;
        if let Some(fp) = &insp.sdk_fingerprint {
            db.record_fingerprint(fp, rel)?;
        }
    }
    *st.last_sdk_remote.lock().unwrap() = Some(info);
    Ok(())
}

// ---------- Backups ----------

fn backup_dir(s: &AppState) -> PathBuf {
    s.settings.lock().unwrap().backup_dir.clone().unwrap_or_else(|| s.paths.data.join("backups"))
}

/// Run `f` as a cancellable task; progress/finish events go to the UI. Returns the task id.
fn start_task<F, Fut>(s: &Arc<AppState>, kind: &str, title: String, f: F) -> String
where
    F: FnOnce(TaskCtx) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = Result<()>> + Send + 'static,
{
    let id = uuid::Uuid::new_v4().to_string();
    let ctx = TaskCtx { app: s.clone(), id: id.clone(), kind: kind.into(), title: title.clone(), cancel: s.tasks.register(&id, kind, &title) };
    s.rt.spawn(async move {
        // its own task, so a panic comes back as an error instead of leaving this one "Running" for good
        let r = tokio::spawn(f(ctx.clone())).await.unwrap_or_else(|e| Err(AppError::Other(format!("internal error: {e}"))));
        if let Err(e) = &r {
            tracing::error!("task {} failed: {e}", ctx.kind);
        }
        ctx.finish(&r);
    });
    id
}

/// Progress callback that emits at most ~10 events per second.
fn throttled(ctx: &TaskCtx, detail: &'static str, scale: f64, offset: f64) -> impl FnMut(u64, u64) + Send + 'static {
    let ctx = ctx.clone();
    let mut last = std::time::Instant::now() - std::time::Duration::from_secs(1);
    move |done, total| {
        if last.elapsed() >= std::time::Duration::from_millis(100) || done >= total {
            last = std::time::Instant::now();
            ctx.progress(Some(offset + done as f64 * scale / total.max(1) as f64), Some(detail.into()), None, None);
        }
    }
}

pub fn backup_project(s: &Arc<AppState>, id: String, reason: Option<String>) -> Result<String> {
    let (row, p) = project_path(s, &id)?;
    if !p.is_dir() {
        return Err(AppError::NotFound(row.path));
    }
    let (dir, settings) = (backup_dir(s), s.settings.lock().unwrap().clone());
    let unity_version = projects::inspect(&p).unity_version;
    let name = row.name.clone();
    let key = backup::project_key(&row.id);
    let reason = reason.unwrap_or_else(|| "manual".into());
    Ok(start_task(s, "backup", name.clone(), move |ctx| async move {
        let cancel = ctx.cancel.clone();
        let c2 = ctx.clone();
        tokio::task::spawn_blocking(move || -> Result<()> {
            let opts = backup::BackupOptions { exclude_library: settings.backup_exclude_library, include_git: false };
            let args = backup::CreateArgs { project: &p, project_name: &name, project_key: &key, dest_dir: &dir, opts, reason: &reason, unity_version, now: now() };
            backup::create_backup(&args, &cancel, throttled(&c2, "backup", 100.0, 0.0))?;
            backup::prune(&dir, &key, settings.backup_keep_count.max(1) as usize)?;
            Ok(())
        })
        .await
        .map_err(|e| AppError::Other(e.to_string()))?
    }))
}

pub async fn list_backups(s: &Arc<AppState>) -> Result<Vec<backup::BackupInfo>> {
    let dir = backup_dir(s);
    tokio::task::spawn_blocking(move || backup::list_backups(&dir)).await.map_err(|e| AppError::Other(e.to_string()))
}

/// Only files directly inside the backup folder, named *.zip, may be touched.
fn checked_backup_path(s: &AppState, path: &str) -> Result<PathBuf> {
    let dir = dunce::canonicalize(backup_dir(s)).map_err(|_| AppError::NotFound("backup dir".into()))?;
    let p = dunce::canonicalize(path).map_err(|_| AppError::NotFound(path.to_string()))?;
    if p.parent() != Some(dir.as_path()) || p.extension().is_none_or(|e| e != "zip") || !p.is_file() {
        return Err(AppError::UnsafePath(path.to_string()));
    }
    Ok(p)
}

pub fn delete_backup(s: &Arc<AppState>, path: String) -> Result<()> {
    Ok(std::fs::remove_file(checked_backup_path(s, &path)?)?)
}

pub fn verify_backup(s: &Arc<AppState>, path: String) -> Result<String> {
    let p = checked_backup_path(s, &path)?;
    let title = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    Ok(start_task(s, "verify", title, move |ctx| async move {
        let c = ctx.cancel.clone();
        ctx.progress(None, Some("verify".into()), None, None);
        tokio::task::spawn_blocking(move || backup::verify_backup(&p, &c).map(|_| ())).await.map_err(|e| AppError::Other(e.to_string()))?
    }))
}

#[derive(serde::Deserialize)]
pub struct RestoreArgs {
    pub path: String,
    pub parent_dir: String,
    pub name: String,
}

pub fn restore_backup(s: &Arc<AppState>, args: RestoreArgs) -> Result<String> {
    let zip = checked_backup_path(s, &args.path)?;
    let name = args.name.trim().to_string();
    if name.is_empty() || name.len() > 100 || name.contains(['/', '\\', ':', '\0']) || name == "." || name == ".." {
        return Err(AppError::Other("bad_name".into()));
    }
    let parent = dunce::canonicalize(&args.parent_dir).map_err(|_| AppError::NotFound(args.parent_dir.clone()))?;
    let dest = security::join_within(&parent, &name)?;
    if dest.exists() && std::fs::read_dir(&dest).map(|mut d| d.next().is_some()).unwrap_or(true) {
        return Err(AppError::Conflict("destination_not_empty".into()));
    }
    Ok(start_task(s, "restore", name.clone(), move |ctx| async move {
        let (cancel, c2, z, d) = (ctx.cancel.clone(), ctx.clone(), zip, dest.clone());
        tokio::task::spawn_blocking(move || backup::restore_backup(&z, &d, &cancel, throttled(&c2, "restore", 98.0, 0.0))).await.map_err(|e| AppError::Other(e.to_string()))??;
        let insp = projects::inspect(&dest);
        if !insp.is_unity_project {
            return Err(AppError::Integrity("restored folder is not a Unity project".into()));
        }
        let st = ctx.app.clone();
        let db = st.db.lock().unwrap();
        let row = db.add_project(&dest.to_string_lossy(), &name, now())?;
        if let Some(rel) = insp.sdk_fingerprint.as_ref().and_then(|f| db.release_for_fingerprint(f).ok().flatten()) {
            db.set_sdk_release(&row.id, Some(&rel))?;
        }
        Ok(())
    }))
}

// ---------- UPM ----------

async fn ensure_closed(p: &std::path::Path) -> Result<()> {
    let running = tokio::task::spawn_blocking(unity::running_project_paths).await.unwrap_or_default();
    if unity::is_project_open(p, &running) {
        return Err(AppError::Conflict("project_open".into()));
    }
    Ok(())
}

pub async fn upm_remove_registry(s: &Arc<AppState>, id: String, name: String) -> Result<()> {
    let (_, p) = project_path(s, &id)?;
    // same lock as pk_apply: its rollback would otherwise overwrite this edit
    let _lock = project_lock(&id).await;
    ensure_closed(&p).await?;
    snapshot_manifest(s, &id, &p)?;
    upm::remove_scoped_registry(&p, &name)
}

fn registry_auth(registry: &str) -> Option<String> {
    crate::upmauth::default_path().and_then(|p| crate::upmauth::header_for(&p, registry))
}

fn auth_path() -> Result<std::path::PathBuf> {
    crate::upmauth::default_path().ok_or_else(|| AppError::Other("no home directory".into()))
}

/// Stored credentials (url + kind only; secrets never leave the file).
pub fn upm_auth_list() -> Result<Vec<crate::upmauth::AuthEntry>> {
    crate::upmauth::list(&auth_path()?)
}

pub fn upm_auth_set(url: String, cred: crate::upmauth::Credential) -> Result<()> {
    crate::upmauth::set(&auth_path()?, &url, &cred)
}

pub fn upm_auth_remove(url: String) -> Result<()> {
    crate::upmauth::remove(&auth_path()?, &url)
}

// ---------- Diagnostics ----------

pub async fn diagnose_project(s: &Arc<AppState>, id: String) -> Result<Vec<crate::diagnostics::Finding>> {
    let (row, p) = project_path(s, &id)?;
    let settings = s.settings.lock().unwrap().clone();
    let editors = discover_editors(&settings).await;
    let running = tokio::task::spawn_blocking(unity::running_project_paths).await.unwrap_or_default();
    let git = tokio::task::spawn_blocking(crate::diagnostics::git_available).await.unwrap_or(false);
    let ctx = {
        let v = view(|f| s.db.lock().unwrap().release_for_fingerprint(f).ok().flatten(), row, &editors, &running);
        crate::diagnostics::Ctx {
            open: v.open_state == "open",
            editor_installed: v.editor_installed,
            required_unity: v.required_unity.clone(),
            sdk_release_known: v.sdk_release_resolved.is_some(),
            git_available: git,
        }
    };
    Ok(tokio::task::spawn_blocking(move || crate::diagnostics::diagnose(&p, &ctx)).await.unwrap_or_default())
}

pub async fn fix_diagnostic(s: &Arc<AppState>, id: String, fix: String) -> Result<()> {
    let (_, p) = project_path(s, &id)?;
    match fix.as_str() {
        "remove_lock" => {
            ensure_closed(&p).await?;
            Ok(crate::diagnostics::remove_stale_lock(&p)?)
        }
        _ => Err(AppError::Other("unknown_fix".into())),
    }
}

// ---------- Project file operations ----------

/// Rename the project's folder (same parent) and update the registry.
pub async fn rename_project_folder(s: &Arc<AppState>, id: String, new_name: String) -> Result<()> {
    let (_, p) = project_path(s, &id)?;
    ensure_closed(&p).await?;
    let name = crate::fileops::checked_name(&new_name)?;
    let parent = p.parent().ok_or_else(|| AppError::Other("bad_path".into()))?;
    let dest = security::join_within(parent, &name)?;
    crate::fileops::move_dir(&p, &dest)?;
    let db = s.db.lock().unwrap();
    db.set_path(&id, &dest.to_string_lossy())?;
    db.set_name(&id, &name)
}

/// Move the project folder into `parent_dir` (same volume), keeping its folder name.
pub async fn move_project(s: &Arc<AppState>, id: String, parent_dir: String) -> Result<()> {
    let (_, p) = project_path(s, &id)?;
    ensure_closed(&p).await?;
    let parent = dunce::canonicalize(&parent_dir).map_err(|_| AppError::NotFound(parent_dir.clone()))?;
    let dest = parent.join(p.file_name().ok_or_else(|| AppError::Other("bad_path".into()))?);
    crate::fileops::move_dir(&p, &dest).map_err(|e| match e {
        AppError::Io(io) if io.raw_os_error() == Some(17) => AppError::Other("cross_volume".into()), // ERROR_NOT_SAME_DEVICE
        e => e,
    })?;
    s.db.lock().unwrap().set_path(&id, &dest.to_string_lossy())
}

/// Copy the project folder to `parent_dir/name` as a background task and register the copy.
pub fn copy_project(s: &Arc<AppState>, id: String, parent_dir: String, name: String) -> Result<String> {
    let (row, p) = project_path(s, &id)?;
    let name = crate::fileops::checked_name(&name)?;
    let parent = dunce::canonicalize(&parent_dir).map_err(|_| AppError::NotFound(parent_dir.clone()))?;
    let dest = security::join_within(&parent, &name)?;
    Ok(start_task(s, "copy", name.clone(), move |ctx| async move {
        let (cancel, c2, src, d) = (ctx.cancel.clone(), ctx.clone(), p, dest.clone());
        tokio::task::spawn_blocking(move || crate::fileops::copy_dir(&src, &d, &cancel, throttled(&c2, "copy", 98.0, 0.0))).await.map_err(|e| AppError::Other(e.to_string()))??;
        let st = ctx.app.clone();
        let db = st.db.lock().unwrap();
        let new = db.add_project(&dest.to_string_lossy(), &name, now())?;
        db.set_kind(&new.id, &row.kind)?;
        db.set_tags(&new.id, &row.tags)?;
        db.set_sdk_release(&new.id, row.sdk_release.as_deref())?;
        Ok(())
    }))
}

/// Remove from the registry; with `with_files` the folder goes to the Recycle Bin (never deleted permanently).
pub async fn delete_project(s: &Arc<AppState>, id: String, with_files: bool) -> Result<()> {
    let (_, p) = project_path(s, &id)?;
    if with_files && p.exists() {
        ensure_closed(&p).await?;
        if !projects::is_unity_project(&p) || p.parent().is_none() {
            return Err(AppError::Other("not_a_unity_project".into()));
        }
        let q = p.clone();
        tokio::task::spawn_blocking(move || trash::delete(&q)).await.map_err(|e| AppError::Other(e.to_string()))?.map_err(|e| AppError::Other(format!("trash_failed: {e}")))?;
    }
    s.db.lock().unwrap().remove_project(&id)?;
    Ok(())
}

fn snapshot_manifest(s: &AppState, id: &str, p: &Path) -> Result<()> {
    upm::snapshot(p, &backup_dir(s), id, now(), 30)
}

pub fn upm_list_snapshots(s: &Arc<AppState>, id: String) -> Result<Vec<upm::Snapshot>> {
    Ok(upm::list_snapshots(&backup_dir(s), &id))
}

pub async fn upm_restore_snapshot(s: &Arc<AppState>, id: String, file: String) -> Result<()> {
    let (_, p) = project_path(s, &id)?;
    let _lock = project_lock(&id).await;
    ensure_closed(&p).await?;
    upm::restore_snapshot(&p, &backup_dir(s), &id, &file, now(), 30)
}

// ---------- Unity Editor install (via the official Unity CLI) ----------

fn unity_cli(s: &AppState) -> Result<PathBuf> {
    let configured = s.settings.lock().unwrap().unity_cli_path.clone().filter(|p| p.is_file());
    configured.or_else(unity::find_unity_cli).ok_or_else(|| AppError::NotFound("unity_cli".into()))
}

pub async fn editors_available(s: &Arc<AppState>) -> Result<Vec<crate::editor_install::Available>> {
    crate::editor_install::available(&unity_cli(s)?).await
}

pub async fn plan_editor_install(s: &Arc<AppState>, version: String, changeset: Option<String>) -> Result<crate::editor_install::Plan> {
    crate::editor_install::plan(&unity_cli(s)?, &version, changeset.as_deref().filter(|c| !c.is_empty())).await
}

pub fn install_editor(s: &Arc<AppState>, version: String, changeset: Option<String>) -> Result<String> {
    let cli = unity_cli(s)?;
    let changeset = changeset.filter(|c| !c.is_empty());
    crate::editor_install::check_args(&version, changeset.as_deref())?;
    let v = version.clone();
    Ok(start_task(s, "editor_install", format!("Unity {version}"), move |ctx| async move {
        let c2 = ctx.clone();
        let cancel = ctx.cancel.clone();
        crate::editor_install::install(&cli, &v, changeset.as_deref(), &cancel, move |pct, phase| {
            let phase = phase.map(|p| if p.to_lowercase().contains("download") { "download" } else { "install" }.to_string());
            c2.progress(pct, phase, None, None);
        })
        .await?;
        // Trust the editor list, not the CLI's exit code.
        let st = ctx.app.clone();
        let settings = st.settings.lock().unwrap().clone();
        if !discover_editors(&settings).await.iter().any(|e| e.version == v) {
            return Err(AppError::Integrity(format!("editor {v} not found after install")));
        }
        Ok(())
    }))
}

// ---------- SDK repair / update ----------

/// Replace the SDK-owned folders of an SDK project with those of the current official release.
/// Order: download -> full backup -> extract only SDK folders to a staging dir -> swap with rollback -> verify.
pub async fn update_sdk(s: &Arc<AppState>, id: String) -> Result<String> {
    let (row, p) = project_path(s, &id)?;
    if !projects::inspect(&p).is_sdk_project {
        return Err(AppError::Other("not_an_sdk_project".into()));
    }
    ensure_closed(&p).await?;
    let (cache_dir, bdir, settings) = (s.paths.cache.clone(), backup_dir(s), s.settings.lock().unwrap().clone());
    Ok(start_task(s, "sdk_update", row.name.clone(), move |ctx| async move {
        let (zip, info) = ensure_sdk_zip(&ctx, &cache_dir, 30.0).await?;
        let release = sdk::release_from_zip(&zip)?;
        let unity_version = projects::inspect(&p).unity_version;
        let (c, cancel, pp, name, bd, st) = (ctx.clone(), ctx.cancel.clone(), p.clone(), row.name.clone(), bdir.clone(), settings.clone());
        let key = backup::project_key(&row.id);
        tokio::task::spawn_blocking(move || -> Result<()> {
            let opts = backup::BackupOptions { exclude_library: st.backup_exclude_library, include_git: false };
            let args = backup::CreateArgs { project: &pp, project_name: &name, project_key: &key, dest_dir: &bd, opts, reason: "before-sdk-update", unity_version, now: now() };
            backup::create_backup(&args, &cancel, throttled(&c, "backup", 30.0, 30.0))?;
            backup::prune(&bd, &key, st.backup_keep_count.max(1) as usize)?;
            Ok(())
        })
        .await
        .map_err(|e| AppError::Other(e.to_string()))??;
        ensure_closed(&p).await?; // the user may have launched Unity during the backup
        let root = p.parent().ok_or_else(|| AppError::Other("bad_path".into()))?.join(format!(".somnia-update-{}", ctx.id));
        let (c, cancel, z, r2, pp) = (ctx.clone(), ctx.cancel.clone(), zip.clone(), root.clone(), p.clone());
        let res = tokio::task::spawn_blocking(move || -> Result<Option<String>> {
            let limits = security::ExtractLimits { include: Some(crate::sdk_update::MANAGED.iter().map(|x| x.to_string()).collect()), ..Default::default() };
            let staging = r2.join("new");
            security::safe_extract(&z, &staging, true, &limits, &cancel, |d, t| c.progress(Some(60.0 + d as f64 * 30.0 / t.max(1) as f64), Some("extract".into()), None, None))?;
            c.progress(Some(92.0), Some("register".into()), None, None);
            crate::sdk_update::swap_managed(&pp, &staging, &r2.join("old"))?;
            // the new SDK is in place from here on: a failed read (an antivirus scanning the new DLLs) must not
            // report the update as failed and send the user to move the old files back
            Ok(projects::sdk_fingerprint(&pp).map_err(|e| tracing::warn!("sdk update: fingerprint not read: {e}")).ok())
        })
        .await
        .map_err(|e| AppError::Other(e.to_string()))?;
        if let Some(kept) = crate::sdk_update::cleanup_work_dir(&root, res.is_ok()) {
            let e = res.err().map(|e| e.to_string()).unwrap_or_default();
            return Err(AppError::OriginalsKept { dir: kept.display().to_string(), cause: e });
        }
        let fp = res?;
        let stt = ctx.app.clone();
        let db = stt.db.lock().unwrap();
        db.set_sdk_release(&row.id, release.as_deref())?;
        if let (Some(fp), Some(rel)) = (&fp, &release) {
            db.record_fingerprint(fp, rel)?;
        }
        *stt.last_sdk_remote.lock().unwrap() = Some(info);
        Ok(())
    }))
}

// ---------- Package manager (UPM) ----------

pub fn pk_load(s: &Arc<AppState>, id: String) -> Result<crate::pkgmgr::ProjectPackages> {
    let (_, p) = project_path(s, &id)?;
    crate::pkgmgr::load(&p)
}

/// The Unity version a project is to be opened with.
fn wanted_unity(row: &ProjectRow, path: &Path) -> Option<String> {
    row.unity_override.clone().or_else(|| projects::inspect(path).unity_version)
}

pub fn pk_project_unity(s: &Arc<AppState>, id: &str) -> Option<String> {
    let (row, p) = project_path(s, id).ok()?;
    wanted_unity(&row, &p)
}

/// Latest-version info for one registry package.
#[derive(Debug, Clone)]
pub struct Latest {
    pub latest_stable: Option<String>,
    pub latest_any: Option<String>,
    pub versions: Vec<String>,
}

/// Ask each package's own registry (scoped routing) for its versions. Unknown stays `None`.
pub async fn pk_latest(s: &Arc<AppState>, id: String) -> Result<std::collections::HashMap<String, Option<Latest>>> {
    use futures_util::StreamExt;
    let pk = pk_load(s, id)?;
    let client = download::build_client()?;
    let targets: Vec<(String, String)> = pk.rows.iter().filter(|r| r.direct && r.source == "registry").map(|r| (r.name.clone(), crate::pkgmgr::registry_url_for(&r.name, &pk.scoped))).collect();
    let out = futures_util::stream::iter(targets.into_iter().map(|(name, url)| {
        let c = client.clone();
        async move {
            let auth = registry_auth(&url);
            let r = tokio::time::timeout(std::time::Duration::from_secs(20), upm::lookup(&c, &url, &name, auth.as_deref())).await;
            let l = match r {
                Ok(Ok(info)) => Some(Latest { latest_stable: info.versions.iter().find(|v| !crate::pkgmgr::is_prerelease(v)).cloned(), latest_any: info.versions.first().cloned(), versions: info.versions }),
                _ => None,
            };
            (name, l)
        }
    }))
    .buffer_unordered(8)
    .collect::<Vec<_>>()
    .await;
    Ok(out.into_iter().collect())
}

pub async fn pk_detail(s: &Arc<AppState>, id: String, name: String) -> Result<upm::Detail> {
    let pk = pk_load(s, id)?;
    let url = crate::pkgmgr::registry_url_for(&name, &pk.scoped);
    let auth = registry_auth(&url);
    upm::lookup_detail(&download::build_client()?, &url, &name, auth.as_deref()).await
}

/// Unity's registry has no search API; try the typed text as an exact package name and as `com.unity.<text>`.
pub async fn pk_search(s: &Arc<AppState>, id: String, registry: String, text: String) -> Result<upm::SearchResult> {
    let text = text.trim().to_string();
    let client = download::build_client()?;
    let auth = registry_auth(&registry);
    let r = upm::search(&client, &registry, &text, auth.as_deref()).await?;
    if r.supported {
        return Ok(r);
    }
    let _ = (s, id);
    let mut items = vec![];
    let lower = text.to_ascii_lowercase();
    let mut cands = vec![lower.clone()];
    if !lower.contains('.') {
        cands.push(format!("com.unity.{lower}"));
    }
    for c in cands {
        if upm::valid_package_name(&c)
            && let Ok(info) = upm::lookup(&client, &registry, &c, auth.as_deref()).await {
                items.push(info);
            }
    }
    Ok(upm::SearchResult { supported: false, items })
}

/// Build the confirmation plan: probes each target version's registry (when the UI has not already
/// validated it) so warnings come from real metadata and unknowns are reported as unknown.
pub async fn pk_plan(s: &Arc<AppState>, id: String, ops: Vec<(crate::pkgmgr::Op, Option<crate::pkgmgr::Target>)>) -> Result<(crate::pkgmgr::ProjectPackages, crate::pkgmgr::ChangePlan)> {
    use crate::pkgmgr::{Op, Target};
    let pk = pk_load(s, id.clone())?;
    let unity = pk_project_unity(s, &id);
    let client = download::build_client()?;
    // registries added by this same batch already count for routing the packages in it
    let mut scoped = pk.scoped.clone();
    scoped.extend(ops.iter().filter_map(|(o, _)| if let Op::Registry(r) = o { Some(r.clone()) } else { None }));
    let mut full = vec![];
    // (package that declares it, the registry that served that package, name, range)
    let mut vpm: Vec<(String, String, String, String)> = vec![];
    for (op, given) in ops {
        let t = match (&op, given) {
            (_, Some(t)) => t,
            (Op::Set { name, version }, None) if version.chars().next().is_some_and(|c| c.is_ascii_digit()) && !version.contains(['/', ':']) => {
                let url = crate::pkgmgr::registry_url_for(name, &scoped);
                let auth = registry_auth(&url);
                match tokio::time::timeout(std::time::Duration::from_secs(20), upm::lookup_detail(&client, &url, name, auth.as_deref())).await {
                    Ok(Ok(d)) => match d.versions.iter().find(|v| &v.version == version) {
                        Some(v) => {
                            vpm.extend(v.vpm.iter().map(|(n, r)| (name.clone(), url.clone(), n.clone(), r.clone())));
                            Target { unity: v.unity.clone(), deps: v.deps.clone(), verified: true, prerelease: crate::pkgmgr::is_prerelease(version), missing: false }
                        }
                        None => Target { verified: true, missing: true, ..Default::default() },
                    },
                    Ok(Err(AppError::NotFound(_))) => Target { verified: true, missing: true, ..Default::default() },
                    _ => Target::default(),
                }
            }
            _ => Target { verified: true, ..Default::default() },
        };
        full.push((op, t));
    }
    let asked = full.len();
    let notes = add_vpm_dependencies(&client, &pk, &mut scoped, &mut full, vpm).await;
    let mut plan = crate::pkgmgr::plan(&pk, unity.as_deref(), &full);
    plan.prerequisites = plan.ops[asked..].to_vec();
    for (parent, note) in notes {
        if let Some(c) = plan.changes.iter_mut().find(|c| c.name == parent) {
            c.notes.push(note);
        }
    }
    Ok((pk, plan))
}

/// Some packages made for VRChat name what they need only in `vpmDependencies`, which Unity ignores, so they
/// install and then do not compile. Plan those as ordinary direct dependencies from a UPM registry; the confirmation
/// dialog asks whether to add them. Returns the notes for the packages that declared them.
async fn add_vpm_dependencies(client: &reqwest::Client, pk: &crate::pkgmgr::ProjectPackages, scoped: &mut Vec<upm::Scoped>, full: &mut Vec<(crate::pkgmgr::Op, crate::pkgmgr::Target)>, mut queue: Vec<(String, String, String, String)>) -> Vec<(String, crate::pkgmgr::Note)> {
    use crate::pkgmgr::{Level, Note, Op, Target};
    let mut notes = vec![];
    let mut seen = std::collections::HashSet::new();
    while let Some((parent, parent_url, name, range)) = queue.pop() {
        if seen.len() >= 20 || !seen.insert(name.clone()) {
            continue;
        }
        let note = |level, code| (parent.clone(), Note { level, code, args: vec![("dep", format!("{name} {range}"))] });
        let planned = full.iter().find_map(|(o, _)| match o {
            Op::Set { name: n, version } if *n == name => Some(version.clone()),
            _ => None,
        });
        let present = planned.or_else(|| pk.rows.iter().find(|r| r.name == name).and_then(|r| r.resolved.clone().or_else(|| r.requested.clone())));
        if let Some(have) = present {
            if crate::pkgmgr::range_ok(&range, &have) == Some(false) {
                notes.push(note(Level::Warn, "vpm_dep_missing"));
            }
            continue;
        }
        let url = match crate::pkgmgr::registry_for(&name, scoped) {
            Some(r) => r.url.clone(),
            None if name.starts_with("com.unity.") => upm::UNITY_REGISTRY.to_string(),
            None => parent_url,
        };
        let auth = registry_auth(&url);
        let found = match tokio::time::timeout(std::time::Duration::from_secs(20), upm::lookup_detail(client, &url, &name, auth.as_deref())).await {
            Ok(Ok(d)) => d.versions.into_iter().find(|v| crate::pkgmgr::range_ok(&range, &v.version) == Some(true)),
            _ => None,
        };
        let Some(v) = found else {
            notes.push(note(Level::Warn, "vpm_dep_missing"));
            continue;
        };
        if url != upm::UNITY_REGISTRY
            && let Some(reg) = crate::pkgmgr::registry_op(&url, &name, scoped, None)
        {
            scoped.push(reg.clone());
            full.push((Op::Registry(reg), Target { verified: true, ..Default::default() }));
        }
        notes.push(note(Level::Info, "vpm_dep"));
        queue.extend(v.vpm.iter().map(|(n, r)| (name.clone(), url.clone(), n.clone(), r.clone())));
        let target = Target { unity: v.unity, deps: v.deps, verified: true, prerelease: crate::pkgmgr::is_prerelease(&v.version), missing: false };
        full.push((Op::Set { name, version: v.version }, target));
    }
    notes
}

/// Validate a Git URL / GitHub repo / local folder / .tgz and return what Unity would install.
#[derive(Debug, Clone)]
pub struct Candidate {
    pub manifest: crate::pkgmgr::Manifest,
    /// The exact string for manifest.json.
    pub spec: String,
    /// Verified by reading package.json (GitHub / local). `false` for other Git hosts.
    pub verified: bool,
}

pub async fn pk_inspect_source(input: String, local: bool, git_name: Option<String>) -> Result<Candidate> {
    use crate::pkgmgr;
    if local {
        let (m, spec) = tokio::task::spawn_blocking(move || pkgmgr::inspect_local(&input)).await.map_err(|e| AppError::Other(e.to_string()))??;
        return Ok(Candidate { manifest: m, spec, verified: true });
    }
    let g = pkgmgr::parse_git(&input)?;
    if g.github().is_some() {
        match pkgmgr::validate_github(&download::build_client()?, pkgmgr::GITHUB_RAW, &g).await {
            Ok(m) => return Ok(Candidate { manifest: m, spec: g.to_manifest(), verified: true }),
            // A private repository (or a wrong revision/path) answers 404 to an anonymous read. We never use the user's
            // GitHub credentials; git on this machine will, when Unity fetches it. So ask for the name instead of guessing.
            Err(AppError::NotFound(_)) => {
                let name = git_name.map(|n| n.trim().to_string()).filter(|n| upm::valid_package_name(n)).ok_or_else(|| AppError::Other("git_private_or_missing".into()))?;
                return Ok(Candidate { manifest: pkgmgr::Manifest { name, version: String::new(), display_name: None, description: None, unity: None, deps: vec![] }, spec: g.to_manifest(), verified: false });
            }
            Err(e) => return Err(e),
        }
    }
    // Other hosts: we cannot read the repository without running git ourselves, so require the name.
    let name = git_name.map(|n| n.trim().to_string()).filter(|n| upm::valid_package_name(n)).ok_or_else(|| AppError::Other("git_name_required".into()))?;
    Ok(Candidate { manifest: pkgmgr::Manifest { name, version: String::new(), display_name: None, description: None, unity: None, deps: vec![] }, spec: g.to_manifest(), verified: false })
}

async fn find_editor(s: &Arc<AppState>, want: &str) -> Option<unity::UnityEditor> {
    let settings = s.settings.lock().unwrap().clone();
    discover_editors(&settings).await.into_iter().find(|e| e.version == want)
}

fn resolve_log(s: &AppState, id: &str) -> PathBuf {
    s.paths.data.join("logs").join(format!("resolve-{}.log", id.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect::<String>()))
}

async fn run_resolve(s: &Arc<AppState>, ctx: &TaskCtx, id: &str, p: &Path, editor: &unity::UnityEditor) -> Result<()> {
    let c = ctx.clone();
    let rep = crate::pkgmgr::resolve_with_unity(&editor.path, p, &resolve_log(s, id), ctx.cancel.clone(), std::time::Duration::from_secs(30 * 60), move |st| {
        let (pct, d) = match st {
            crate::pkgmgr::Stage::Starting => (15.0, "pm_start"),
            crate::pkgmgr::Stage::Resolving => (45.0, "pm_resolve"),
            crate::pkgmgr::Stage::Importing => (75.0, "pm_import"),
        };
        c.progress(Some(pct), Some(d.into()), None, None);
    })
    .await?;
    if rep.timed_out {
        return Err(AppError::Other("resolve_timeout".into()));
    }
    if rep.exit_code != Some(0) && rep.compile_errors && rep.errors.is_empty() {
        return Err(AppError::Other(format!("compile_errors: the project's scripts do not compile (log: {})", rep.log.display())));
    }
    if rep.exit_code != Some(0) {
        let first = if rep.errors.is_empty() { format!("exit code {:?}", rep.exit_code) } else { rep.errors.iter().take(4).cloned().collect::<Vec<_>>().join(" ") };
        return Err(AppError::Other(format!("resolve_failed: {first} (log: {})", rep.log.display())));
    }
    Ok(())
}

/// `run_resolve` for an edit this app made. Unity writes the lock file before compiling, so a package that needs a
/// newer Unity is installed and then fails to compile; that case is kept, with a warning on the task, instead of
/// being rolled back. Anything else (unresolved packages, compile errors with matching versions) still fails.
async fn resolve_edit(s: &Arc<AppState>, ctx: &TaskCtx, id: &str, p: &Path, editor: &unity::UnityEditor, before: &crate::pkgmgr::Checkpoint, ops: &[crate::pkgmgr::Op]) -> Result<()> {
    let r = run_resolve(s, ctx, id, p, editor).await;
    let compile_only = matches!(&r, Err(AppError::Other(m)) if m.starts_with("compile_errors"));
    if r.is_ok() || compile_only {
        let newer = crate::pkgmgr::newer_unity_after(p, before, ops, &editor.version);
        if !newer.is_empty() && crate::pkgmgr::unresolved_after(p, ops)?.is_empty() {
            let list = newer.iter().map(|(n, v)| format!("{n} (Unity {v})")).collect::<Vec<_>>().join(", ");
            ctx.warn(if compile_only { "unity_mismatch_errors" } else { "unity_mismatch" }, list);
            return Ok(());
        }
    }
    r
}

/// Apply package edits to one project: snapshot -> atomic manifest write -> (optionally) Unity batch-mode
/// resolve -> verify against the lock file. Any failure or cancel restores manifest.json and the old lock.
/// Without a matching installed editor the edit stays "pending" (Unity resolves on next open).
pub async fn pk_apply(s: &Arc<AppState>, id: String, ops: Vec<crate::pkgmgr::Op>, expect_hash: String, resolve: bool) -> Result<String> {
    let (row, p) = project_path(s, &id)?;
    ensure_closed(&p).await?;
    let want = wanted_unity(&row, &p);
    let (s2, title) = (s.clone(), row.name.clone());
    Ok(start_task(s, "pkg_apply", title, move |ctx| async move {
        let s = s2;
        ctx.progress(Some(5.0), Some("pm_apply".into()), None, None);
        let _lock = project_lock(&id).await;
        ensure_closed(&p).await?;
        snapshot_manifest(&s, &id, &p)?;
        let cp = crate::pkgmgr::apply(&p, &ops, &expect_hash)?;
        if !resolve {
            return Ok(());
        }
        let Some(editor) = (match &want { Some(w) => find_editor(&s, w).await, None => None }) else {
            tracing::info!("no editor for project; leaving package change pending");
            return Ok(());
        };
        let r = async {
            ensure_closed(&p).await?;
            resolve_edit(&s, &ctx, &id, &p, &editor, &cp, &ops).await?;
            let left = crate::pkgmgr::unresolved_after(&p, &ops)?;
            if !left.is_empty() {
                return Err(AppError::Other(format!("resolve_failed: not resolved by Unity: {}", left.join(", "))));
            }
            Ok(())
        }
        .await;
        if r.is_err() {
            if let Err(e) = crate::pkgmgr::rollback(&p, &cp) {
                tracing::error!("rollback failed: {e}");
                return Err(AppError::Other(format!("rollback_failed: {e}")));
            }
            tracing::warn!("package change rolled back");
        }
        r
    }))
}

/// A supported Asset Store plug-in as it stands for one project.
#[derive(Debug, Clone)]
pub struct AssetState {
    pub id: &'static str,
    pub installed: bool,
    pub download: Option<crate::assetstore::Download>,
}

pub fn asset_states(s: &Arc<AppState>, id: &str) -> Result<Vec<AssetState>> {
    let (_, p) = project_path(s, id)?;
    let root = crate::assetstore::cache_root();
    Ok(crate::assetstore::SUPPORTED
        .iter()
        .map(|a| AssetState { id: a.id, installed: crate::assetstore::installed(&p, a), download: root.as_deref().and_then(|r| crate::assetstore::find(r, a)) })
        .collect())
}

/// Ask the Unity account which supported assets it has bought, without any window: Unity's CLI starts a batch-mode
/// Editor on the app's own throwaway project and hands it the sign-in. The app never sees the token, and the
/// Editor log (where Unity records its command line, token included) is discarded.
pub async fn asset_owned(s: &Arc<AppState>, id: String) -> Result<Vec<(&'static str, bool)>> {
    let (row, p) = project_path(s, &id)?;
    let want = wanted_unity(&row, &p).ok_or_else(|| AppError::Other("no_unity_version".into()))?;
    let cli = unity_cli(s)?;
    let editor = find_editor(s, &want).await.ok_or_else(|| AppError::NotFound(format!("editor {want}")))?;
    let dir = s.paths.data.join("asset-check");
    let _lock = project_lock("asset-check").await;
    ensure_closed(&dir).await?;
    crate::assetstore::write_probe_project(&dir, &want)?;
    let out = dir.join("result.txt");
    let _ = std::fs::remove_file(&out);
    let wanted = crate::assetstore::SUPPORTED.iter().map(|a| format!("{}|{}", a.id, a.name)).collect::<Vec<_>>().join(";");
    let sink = if cfg!(windows) { "NUL" } else { "/dev/null" };
    // `open --batchmode` keeps the Editor's loop running, which the store request needs (`run` adds -quit)
    let started = crate::procutil::tokio_cmd(&cli)
        .arg("open")
        .arg(&dir)
        .arg("--editor-path")
        .arg(&editor.path)
        .arg("--batchmode")
        .arg(format!("--args=-nographics -executeMethod SomniaOwnership.Run -logFile {sink}"))
        .env("SOMNIA_ASSETS", wanted)
        .env("SOMNIA_OWNERSHIP_OUT", &out)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .status();
    let status = tokio::time::timeout(std::time::Duration::from_secs(120), started).await.map_err(|_| AppError::Other("asset_check: the Unity CLI did not answer".into()))??;
    if !status.success() {
        return Err(AppError::Other(format!("asset_check: Unity CLI {status}")));
    }
    // the CLI returns at once; the script gives up after 90 s, the rest is the first import of the empty project
    let end = std::time::Instant::now() + std::time::Duration::from_secs(5 * 60);
    while !out.is_file() {
        if std::time::Instant::now() > end {
            let _ = crate::procutil::tokio_cmd(&cli).arg("close").arg(&dir).output().await;
            return Err(AppError::Other("asset_check: no answer".into()));
        }
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    }
    let text = std::fs::read_to_string(&out).map_err(|_| AppError::Other("asset_check: unreadable answer".into()))?;
    crate::assetstore::parse_ownership(&text).map_err(|e| match e.as_str() {
        "signed_out" => AppError::Other("asset_signed_out".into()),
        _ => AppError::Other(format!("asset_check: {e}")),
    })
}

/// Import a downloaded Asset Store package with Unity in batch mode. The target folder must not exist yet, so a
/// failed or cancelled import is undone by removing exactly that folder.
pub async fn asset_import(s: &Arc<AppState>, id: String, asset: &'static crate::assetstore::Asset, file: PathBuf) -> Result<String> {
    if crate::assetstore::read_meta(&file).is_none_or(|m| m.0 != asset.id) {
        return Err(AppError::Other(format!("asset_wrong: {}", asset.name)));
    }
    let (row, p) = project_path(s, &id)?;
    ensure_closed(&p).await?;
    let want = wanted_unity(&row, &p).ok_or_else(|| AppError::Other("no_unity_version".into()))?;
    let editor = find_editor(s, &want).await.ok_or_else(|| AppError::NotFound(format!("editor {want}")))?;
    let (s2, title) = (s.clone(), row.name.clone());
    Ok(start_task(s, "pkg_asset", title, move |ctx| async move {
        let _lock = project_lock(&id).await;
        ensure_closed(&p).await?;
        if crate::assetstore::installed(&p, asset) {
            return Err(AppError::Other(format!("asset_present: {}", asset.name)));
        }
        let log = resolve_log(&s2, &id).with_file_name(format!("import-{}-{}.log", asset.id, id));
        let c = ctx.clone();
        let args = [std::ffi::OsStr::new("-importPackage"), file.as_os_str()];
        let r = crate::pkgmgr::run_unity(&editor.path, &p, &args, &log, ctx.cancel.clone(), std::time::Duration::from_secs(30 * 60), move |st| {
            let (pct, d) = match st {
                crate::pkgmgr::Stage::Starting => (15.0, "pm_start"),
                crate::pkgmgr::Stage::Resolving => (45.0, "pm_resolve"),
                crate::pkgmgr::Stage::Importing => (75.0, "pm_import"),
            };
            c.progress(Some(pct), Some(d.into()), None, None);
        })
        .await;
        let r = r.and_then(|rep| {
            if rep.compile_errors {
                // name the first error: it usually says which module or package the project is missing
                let first = std::fs::read_to_string(&rep.log).ok().and_then(|t| t.lines().find(|l| l.contains("error CS")).map(|l| l.chars().take(300).collect::<String>()));
                Err(AppError::Other(format!("compile_errors: {} (log: {})", first.unwrap_or_default(), rep.log.display())))
            } else if rep.exit_code != Some(0) || !crate::assetstore::installed(&p, asset) {
                Err(AppError::Other(format!("asset_failed: (log: {})", rep.log.display())))
            } else {
                Ok(())
            }
        });
        if r.is_err() {
            crate::assetstore::remove_import(&p, asset).map_err(|e| AppError::Other(format!("rollback_failed: {e}")))?;
        }
        r
    }))
}

/// Let Unity resolve whatever `manifest.json` already asks for (the "pending" packages).
pub async fn pk_resolve(s: &Arc<AppState>, id: String) -> Result<String> {
    let (row, p) = project_path(s, &id)?;
    ensure_closed(&p).await?;
    let want = wanted_unity(&row, &p).ok_or_else(|| AppError::Other("no_unity_version".into()))?;
    let editor = find_editor(s, &want).await.ok_or_else(|| AppError::NotFound(format!("editor {want}")))?;
    let (s2, title) = (s.clone(), row.name.clone());
    Ok(start_task(s, "pkg_resolve", title, move |ctx| async move {
        let _lock = project_lock(&id).await;
        ensure_closed(&p).await?;
        let cp = crate::pkgmgr::checkpoint(&p)?;
        let r = run_resolve(&s2, &ctx, &id, &p, &editor).await;
        if matches!(r, Err(AppError::Cancelled)) {
            let _ = crate::pkgmgr::rollback(&p, &cp); // lock only differs; manifest is unchanged
        }
        r
    }))
}

/// Per-project exclusive lock: two package operations on the same project never overlap.
async fn project_lock(id: &str) -> tokio::sync::OwnedMutexGuard<()> {
    use std::sync::{Mutex as M, OnceLock};
    static LOCKS: OnceLock<M<std::collections::HashMap<String, Arc<tokio::sync::Mutex<()>>>>> = OnceLock::new();
    let m = LOCKS.get_or_init(Default::default).lock().unwrap().entry(id.to_string()).or_default().clone();
    m.lock_owned().await
}

// pins: "do not touch this version" marks kept per project (UPM versions are exact, so a pin only
// excludes the package from bulk updates)
fn pins_path(s: &AppState) -> PathBuf {
    s.paths.data.join("pins.json")
}

fn read_pins(s: &AppState) -> std::collections::BTreeMap<String, Vec<String>> {
    std::fs::read_to_string(pins_path(s)).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

pub fn pk_pins(s: &Arc<AppState>, id: &str) -> Vec<String> {
    read_pins(s).remove(id).unwrap_or_default()
}

pub fn pk_set_pin(s: &Arc<AppState>, id: &str, name: &str, pinned: bool) -> Result<()> {
    let mut all = read_pins(s);
    let list = all.entry(id.to_string()).or_default();
    list.retain(|n| n != name);
    if pinned {
        list.push(name.to_string());
    }
    crate::settings::atomic_write(&pins_path(s), serde_json::to_string_pretty(&all)?.as_bytes())
}

/// Remove the package, let Unity resolve, add it back at the same version, resolve again. Any failure
/// restores the original manifest.json and lock file.
pub async fn pk_reinstall(s: &Arc<AppState>, id: String, name: String) -> Result<String> {
    use crate::pkgmgr::{self, Op};
    let (row, p) = project_path(s, &id)?;
    ensure_closed(&p).await?;
    let want = wanted_unity(&row, &p).ok_or_else(|| AppError::Other("no_unity_version".into()))?;
    let editor = find_editor(s, &want).await.ok_or_else(|| AppError::NotFound(format!("editor {want}")))?;
    let version = pkgmgr::load(&p)?.rows.into_iter().find(|r| r.name == name).and_then(|r| r.requested).ok_or_else(|| AppError::NotFound(name.clone()))?;
    let (s2, title) = (s.clone(), row.name.clone());
    Ok(start_task(s, "pkg_apply", title, move |ctx| async move {
        let _lock = project_lock(&id).await;
        ensure_closed(&p).await?;
        snapshot_manifest(&s2, &id, &p)?;
        let original = pkgmgr::checkpoint(&p)?;
        let r = async {
            let h = pkgmgr::load(&p)?.manifest_hash;
            pkgmgr::apply(&p, &[Op::Remove { name: name.clone() }], &h)?;
            // the removal alone must compile; a mismatch can only come from putting the package back
            run_resolve(&s2, &ctx, &id, &p, &editor).await?;
            let h = pkgmgr::load(&p)?.manifest_hash;
            let ops = [Op::Set { name: name.clone(), version: version.clone() }];
            pkgmgr::apply(&p, &ops, &h)?;
            resolve_edit(&s2, &ctx, &id, &p, &editor, &original, &ops).await?;
            let left = pkgmgr::unresolved_after(&p, &ops)?;
            if !left.is_empty() {
                return Err(AppError::Other(format!("resolve_failed: not resolved by Unity: {}", left.join(", "))));
            }
            Ok(())
        }
        .await;
        if r.is_err() {
            pkgmgr::rollback(&p, &original).map_err(|e| AppError::Other(format!("rollback_failed: {e}")))?;
        }
        r
    }))
}

/// CHANGELOG.md of a GitHub-hosted package (first ~8 KB), or `None` when the repository has none / is not GitHub.
pub async fn pk_changelog(repository: String) -> Result<Option<String>> {
    let cleaned = repository.trim().trim_start_matches("git+").to_string();
    let Ok(g) = crate::pkgmgr::parse_git(&cleaned) else { return Ok(None) };
    let Some((o, r)) = g.github() else { return Ok(None) };
    let url = format!("{}/{o}/{r}/HEAD/CHANGELOG.md", crate::pkgmgr::GITHUB_RAW);
    let resp = download::build_client()?.get(url).send().await?;
    if !resp.status().is_success() {
        return Ok(None);
    }
    let t = resp.text().await?;
    Ok(Some(t.chars().take(8000).collect()))
}

// ---------- app-wide registries (never edit any project) ----------

pub fn registries_list(s: &Arc<AppState>) -> Vec<crate::settings::RegistryEntry> {
    s.settings.lock().unwrap().registries.clone()
}

/// Add or replace (matched by `original_url`, else by URL) an app-wide registry.
pub fn registry_save(s: &Arc<AppState>, entry: crate::settings::RegistryEntry, original_url: Option<String>) -> Result<()> {
    let mut probe = serde_json::json!({});
    upm::merge_scoped(&mut probe, &upm::Scoped { name: entry.name.clone(), url: entry.url.clone(), scopes: entry.scopes.clone() })?; // same validation as a project registry
    let norm = |u: &str| u.trim().trim_end_matches('/').to_ascii_lowercase();
    let mut st = get_settings(s);
    let editing = original_url.is_some();
    let key = original_url.unwrap_or_else(|| entry.url.clone());
    let mut e = entry;
    e.name = e.name.trim().to_string();
    e.url = e.url.trim().to_string();
    e.scopes = e.scopes.iter().map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect();
    if st.registries.iter().any(|r| norm(&r.url) == norm(&e.url) && (!editing || norm(&r.url) != norm(&key))) {
        return Err(AppError::Conflict("registry_exists".into()));
    }
    match st.registries.iter().position(|r| norm(&r.url) == norm(&key)) {
        Some(i) => st.registries[i] = e,
        None => st.registries.push(e),
    }
    save_settings(s, st)
}

pub fn registry_remove(s: &Arc<AppState>, url: &str) -> Result<()> {
    let mut st = get_settings(s);
    let n = st.registries.len();
    st.registries.retain(|r| r.url != url);
    if st.registries.len() == n {
        return Err(AppError::NotFound(url.to_string()));
    }
    save_settings(s, st)
}

#[derive(Debug, Clone)]
pub struct RegistryStatus {
    pub reachable: bool,
    pub auth_required: bool,
    pub searchable: bool,
    pub detail: String,
}

/// Probe a registry: reachability, whether credentials are needed, whether it has a search endpoint.
/// The result (time + ok flag) is remembered on the registry entry if it is an app registry.
pub async fn registry_test(s: &Arc<AppState>, url: String) -> Result<RegistryStatus> {
    let base = reqwest::Url::parse(&url).map_err(|_| AppError::Other("bad_url".into()))?;
    if base.scheme() != "https" {
        return Err(AppError::Other("bad_url".into()));
    }
    let client = download::build_client()?;
    let auth = registry_auth(&url);
    let mut req = client.get(url.trim_end_matches('/')).timeout(std::time::Duration::from_secs(15));
    if let Some(a) = &auth {
        req = req.header(reqwest::header::AUTHORIZATION, a);
    }
    let st = match req.send().await {
        Ok(r) => {
            let code = r.status().as_u16();
            let auth_required = matches!(code, 401 | 403);
            let searchable = !auth_required && upm::search(&client, &url, "unity", auth.as_deref()).await.map(|r| r.supported).unwrap_or(false);
            RegistryStatus { reachable: code < 500, auth_required, searchable, detail: format!("HTTP {code}") }
        }
        Err(e) => RegistryStatus { reachable: false, auth_required: false, searchable: false, detail: if e.is_timeout() { "timeout".into() } else { "unreachable".into() } },
    };
    let mut cfg = get_settings(s);
    if let Some(r) = cfg.registries.iter_mut().find(|r| r.url == url) {
        r.last_checked = Some(now());
        r.last_ok = Some(st.reachable && !st.auth_required);
        let _ = save_settings(s, cfg);
    }
    Ok(st)
}

#[cfg(test)]
mod task_tests {
    use super::*;

    #[test]
    fn a_panicking_task_ends_as_failed() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::under(&dir.path().join("data"));
        paths.ensure().unwrap();
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
        let st = Arc::new(AppState {
            settings: Mutex::new(Settings::default()),
            db: Mutex::new(Db::open(&paths.data.join("t.db")).unwrap()),
            paths,
            tasks: TaskHub::default(),
            last_sdk_remote: Mutex::new(None),
            rt: rt.handle().clone(),
        });
        start_task(&st, "test", "t".into(), |_| async { panic!("boom") });
        for _ in 0..200 {
            if st.tasks.running_count() == 0 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(st.tasks.running_count(), 0, "the task is still shown as running");
        assert!(st.tasks.snapshot()[0].error.as_ref().is_some_and(|e| e.message.contains("boom")));
    }
}
