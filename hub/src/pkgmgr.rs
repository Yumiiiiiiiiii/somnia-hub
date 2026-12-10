//! Package manager core (UPM only). Pure, testable logic on top of `upm.rs`:
//! * reads Unity's `packages-lock.json` (never writes it) to tell *requested* from *resolved* state,
//! * validates Git / local / .tgz package sources before they reach `manifest.json`,
//! * builds a change plan (what is added / updated / removed, with warnings) for the confirmation dialog,
//! * applies a batch of edits with external-change detection and a checkpoint for rollback,
//! * drives Unity in batch mode so the lock file is produced by Unity itself.
use crate::error::{AppError, Result};
use crate::settings::atomic_write;
use crate::upm::{self, Scoped};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

// ---------- lock file (read only) ----------

#[derive(Debug, Clone, PartialEq)]
pub struct LockEntry {
    pub version: String,
    pub depth: i64,
    /// registry | builtin | git | local | local-tarball | embedded
    pub source: String,
    pub dependencies: Vec<(String, String)>,
    pub url: Option<String>,
}

pub fn lock_path(project: &Path) -> PathBuf {
    project.join("Packages").join("packages-lock.json")
}

/// `None` when the lock file does not exist yet (Unity has not resolved this project).
pub fn read_lock(project: &Path) -> Result<Option<BTreeMap<String, LockEntry>>> {
    let text = match std::fs::read_to_string(lock_path(project)) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    Ok(Some(parse_lock(&text)?))
}

pub fn parse_lock(text: &str) -> Result<BTreeMap<String, LockEntry>> {
    let v: Value = serde_json::from_str(text)?;
    let deps = v.get("dependencies").and_then(Value::as_object).ok_or_else(|| AppError::Other("bad_lock".into()))?;
    let mut out = BTreeMap::new();
    for (name, e) in deps {
        let s = |k: &str| e.get(k).and_then(Value::as_str).map(String::from);
        out.insert(
            name.clone(),
            LockEntry {
                version: s("version").unwrap_or_default(),
                depth: e.get("depth").and_then(Value::as_i64).unwrap_or(0),
                source: s("source").unwrap_or_else(|| "registry".into()),
                dependencies: e.get("dependencies").and_then(Value::as_object).map(|o| o.iter().map(|(k, v)| (k.clone(), v.as_str().unwrap_or_default().to_string())).collect()).unwrap_or_default(),
                url: s("url"),
            },
        );
    }
    Ok(out)
}

// ---------- installed view ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// The lock file agrees with the manifest: Unity has resolved it.
    Resolved,
    /// In `manifest.json` but Unity has not resolved it yet (lock missing the entry or on another version).
    Pending,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub name: String,
    /// What `manifest.json` asks for (`None` for indirect/embedded packages).
    pub requested: Option<String>,
    /// What the lock file says is installed.
    pub resolved: Option<String>,
    /// registry | builtin | git | local | local-tarball | embedded
    pub source: String,
    pub direct: bool,
    pub depth: i64,
    pub state: State,
    pub deps: Vec<(String, String)>,
    pub required_by: Vec<String>,
}

impl Row {
    /// The version to show as "installed": resolved if known, else what was requested.
    pub fn shown_version(&self) -> &str {
        self.resolved.as_deref().or(self.requested.as_deref()).unwrap_or("")
    }
}

#[derive(Debug, Clone)]
pub struct ProjectPackages {
    pub rows: Vec<Row>,
    pub lock_present: bool,
    /// sha256 of manifest.json as read; pass it back to `apply` to detect outside edits.
    pub manifest_hash: String,
    pub scoped: Vec<Scoped>,
}

pub fn hash_bytes(b: &[u8]) -> String {
    hex::encode(Sha256::digest(b))
}

pub fn load(project: &Path) -> Result<ProjectPackages> {
    let bytes = std::fs::read(upm::manifest_path(project))?;
    let manifest: Value = serde_json::from_slice(&bytes)?;
    let view = upm::view(&manifest);
    let lock = read_lock(project)?;
    let rows = build_rows(&view.dependencies, lock.as_ref(), &embedded_packages(project));
    Ok(ProjectPackages { rows, lock_present: lock.is_some(), manifest_hash: hash_bytes(&bytes), scoped: view.scoped_registries })
}

/// `Packages/<dir>/package.json` folders: embedded packages (Unity treats them as part of the project).
pub fn embedded_packages(project: &Path) -> Vec<(String, String)> {
    let mut out = vec![];
    if let Ok(rd) = std::fs::read_dir(project.join("Packages")) {
        for e in rd.flatten() {
            let pj = e.path().join("package.json");
            if let Ok(t) = std::fs::read_to_string(&pj)
                && let Ok(v) = serde_json::from_str::<Value>(&t)
                && let Some(n) = v.get("name").and_then(Value::as_str)
            {
                out.push((n.to_string(), v.get("version").and_then(Value::as_str).unwrap_or("").to_string()));
            }
        }
    }
    out
}

pub fn build_rows(deps: &[upm::Dep], lock: Option<&BTreeMap<String, LockEntry>>, embedded: &[(String, String)]) -> Vec<Row> {
    let mut required_by: BTreeMap<String, Vec<String>> = BTreeMap::new();
    if let Some(l) = lock {
        for (n, e) in l {
            for (d, _) in &e.dependencies {
                required_by.entry(d.clone()).or_default().push(n.clone());
            }
        }
    }
    // a manifest entry also "requires" the package, but only other packages count as dependents
    let mut rows: Vec<Row> = vec![];
    for d in deps {
        let le = lock.and_then(|l| l.get(&d.name));
        let resolved_ok = match le {
            None => false,
            Some(e) => match d.source.as_str() {
                "builtin" => true,
                "registry" => e.version == d.version || e.source == "builtin",
                _ => e.version == d.version, // git / local / tarball record the specifier itself
            },
        };
        rows.push(Row {
            name: d.name.clone(),
            requested: Some(d.version.clone()),
            resolved: le.map(|e| e.version.clone()),
            source: le.map(|e| e.source.clone()).filter(|_| resolved_ok).unwrap_or_else(|| if d.source == "builtin" { "builtin".into() } else { d.source.clone() }),
            direct: true,
            depth: le.map(|e| e.depth).unwrap_or(0),
            state: if resolved_ok { State::Resolved } else { State::Pending },
            deps: le.map(|e| e.dependencies.clone()).unwrap_or_default(),
            required_by: required_by.get(&d.name).cloned().unwrap_or_default(),
        });
    }
    if let Some(l) = lock {
        for (n, e) in l {
            if rows.iter().any(|r| &r.name == n) {
                continue;
            }
            rows.push(Row {
                name: n.clone(),
                requested: None,
                resolved: Some(e.version.clone()),
                source: e.source.clone(),
                direct: e.depth == 0,
                depth: e.depth,
                state: State::Resolved,
                deps: e.dependencies.clone(),
                required_by: required_by.get(n).cloned().unwrap_or_default(),
            });
        }
    }
    for (n, v) in embedded {
        if !rows.iter().any(|r| &r.name == n) {
            rows.push(Row { name: n.clone(), requested: None, resolved: Some(v.clone()), source: "embedded".into(), direct: true, depth: 0, state: if lock.is_some_and(|l| l.contains_key(n)) { State::Resolved } else { State::Pending }, deps: vec![], required_by: vec![] });
        }
    }
    rows
}

// ---------- classification & update helpers ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cat {
    Somnium,
    Editor,
    Shader,
    Avatar,
    World,
}

/// Categories a package belongs to, judged from its own keywords, name and description only.
/// No match means "uncategorized" (never guessed).
pub fn categories(name: &str, display: Option<&str>, desc: Option<&str>, keywords: &[String]) -> Vec<Cat> {
    let text = format!("{} {} {} {}", name, display.unwrap_or(""), desc.unwrap_or(""), keywords.join(" ")).to_ascii_lowercase();
    let kw: Vec<String> = keywords.iter().map(|k| k.to_ascii_lowercase()).collect();
    let mut out = vec![];
    if text.contains("somnium") {
        out.push(Cat::Somnium);
    }
    if kw.iter().any(|k| matches!(k.as_str(), "editor" | "tool" | "tools" | "editor-extension" | "editor extension" | "editor-tool" | "utility" | "utilities")) || text.contains("editor extension") || text.contains("editor tool") {
        out.push(Cat::Editor);
    }
    if text.contains("shader") {
        out.push(Cat::Shader);
    }
    if text.contains("avatar") {
        out.push(Cat::Avatar);
    }
    if text.contains("world") {
        out.push(Cat::World);
    }
    out
}

pub fn is_unity_official(name: &str) -> bool {
    name.starts_with("com.unity.") || name.starts_with("com.autodesk.")
}

/// The newest version in `versions` that is greater than `current`. Pre-releases are only offered when
/// asked for or when `current` is itself a pre-release.
pub fn newer(current: &str, versions: &[String], include_pre: bool) -> Option<String> {
    let pre_ok = include_pre || is_prerelease(current);
    versions.iter().filter(|v| pre_ok || !is_prerelease(v)).filter(|v| ver_cmp(v, current).is_gt()).max_by(|a, b| ver_cmp(a, b)).cloned()
}

// ---------- registry routing ----------

/// Which registry serves `name`: the first scoped registry whose scope is a prefix, else Unity's.
pub fn registry_for<'a>(name: &str, scoped: &'a [Scoped]) -> Option<&'a Scoped> {
    scoped.iter().filter(|r| r.scopes.iter().any(|s| name == s || name.starts_with(&format!("{s}.")))).max_by_key(|r| r.scopes.iter().filter(|s| name == s.as_str() || name.starts_with(&format!("{s}."))).map(|s| s.len()).max().unwrap_or(0))
}

/// The manifest edit needed so that Unity looks for `name` in the registry at `url`, or `None` when the project
/// already routes it there. The URL being listed is not enough: its scopes must cover the name. `app` is the same
/// registry as saved in this app (its name and scopes), when there is one.
pub fn registry_op(url: &str, name: &str, scoped: &[Scoped], app: Option<(&str, &[String])>) -> Option<Scoped> {
    if registry_for(name, scoped).is_some_and(|r| upm::same_registry(&r.url, url)) {
        return None;
    }
    let covering: Vec<String> = app.map(|(_, s)| s.iter().filter(|s| name == s.as_str() || name.starts_with(&format!("{s}."))).cloned().collect()).unwrap_or_default();
    let scopes = if covering.is_empty() { vec![name.to_string()] } else { covering };
    let in_project = scoped.iter().find(|r| upm::same_registry(&r.url, url)).map(|r| r.name.clone());
    let label = in_project.or_else(|| app.map(|(n, _)| n.to_string())).unwrap_or_else(|| url.trim_start_matches("https://").to_string());
    Some(Scoped { name: label, url: url.to_string(), scopes })
}

pub fn registry_url_for(name: &str, scoped: &[Scoped]) -> String {
    registry_for(name, scoped).map(|r| r.url.clone()).unwrap_or_else(|| upm::UNITY_REGISTRY.to_string())
}

// ---------- Git sources ----------

#[derive(Debug, Clone, PartialEq)]
pub struct GitSpec {
    pub url: String,
    pub path: Option<String>,
    pub rev: Option<String>,
}

fn is_shorthand(s: &str) -> bool {
    let mut it = s.splitn(2, '/');
    let (a, b) = (it.next().unwrap_or(""), it.next().unwrap_or(""));
    let ok = |p: &str| !p.is_empty() && p.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'));
    ok(a) && ok(b) && !s.contains(':')
}

/// Accepts `https://host/o/r(.git)(?path=/sub)(#rev)`, `git@host:o/r.git`, `ssh://…`, `git://…` and the
/// GitHub shorthand `owner/repo`. Plain `http://` is refused.
pub fn parse_git(input: &str) -> Result<GitSpec> {
    let bad = |c: &str| AppError::Other(c.into());
    let input = input.trim();
    let (rest, rev) = match input.split_once('#') {
        Some((a, b)) => (a, Some(b.trim().to_string())),
        None => (input, None),
    };
    let (base, query) = match rest.split_once('?') {
        Some((a, b)) => (a, Some(b)),
        None => (rest, None),
    };
    let mut path = None;
    if let Some(q) = query {
        for kv in q.split('&') {
            match kv.split_once('=') {
                Some(("path", v)) => path = Some(v.to_string()),
                _ => return Err(bad("bad_git_url")),
            }
        }
    }
    if let Some(p) = &path
        && (p.split(['/', '\\']).any(|c| c == "..") || p.contains(['\0', '\n']))
    {
        return Err(bad("bad_git_path"));
    }
    if let Some(r) = &rev
        && (r.is_empty() || r.len() > 200 || r.contains("..") || r.chars().any(|c| c.is_whitespace() || c.is_control() || matches!(c, '~' | '^' | ':' | '?' | '*' | '[' | '\\')))
    {
        return Err(bad("bad_git_rev"));
    }
    let url = if is_shorthand(base) {
        format!("https://github.com/{}.git", base.trim_end_matches(".git"))
    } else if base.starts_with("https://") || base.starts_with("ssh://") || base.starts_with("git://") {
        let u = reqwest::Url::parse(base).map_err(|_| bad("bad_git_url"))?;
        if u.host_str().is_none() || u.path().len() < 3 {
            return Err(bad("bad_git_url"));
        }
        base.trim_end_matches('/').to_string()
    } else if base.starts_with("git@") && base.contains(':') && base.len() > 8 {
        base.to_string()
    } else if base.starts_with("http://") {
        return Err(bad("insecure_git_url"));
    } else {
        return Err(bad("bad_git_url"));
    };
    Ok(GitSpec { url, path: path.filter(|p| !p.is_empty()), rev })
}

impl GitSpec {
    pub fn to_manifest(&self) -> String {
        let mut s = self.url.clone();
        if let Some(p) = &self.path {
            s.push_str(&format!("?path={}", if p.starts_with('/') { p.clone() } else { format!("/{p}") }));
        }
        if let Some(r) = &self.rev {
            s.push_str(&format!("#{r}"));
        }
        s
    }

    pub fn github(&self) -> Option<(String, String)> {
        let rest = self.url.strip_prefix("https://github.com/").or_else(|| self.url.strip_prefix("git@github.com:")).or_else(|| self.url.strip_prefix("ssh://git@github.com/"))?;
        let mut it = rest.trim_end_matches('/').splitn(2, '/');
        let (o, r) = (it.next()?, it.next()?);
        let r = r.strip_suffix(".git").unwrap_or(r);
        (!o.is_empty() && !r.is_empty() && !r.contains('/')).then(|| (o.to_string(), r.to_string()))
    }
}

/// What a package.json declares (the only trustworthy source for name/version of a non-registry package).
#[derive(Debug, Clone, PartialEq)]
pub struct Manifest {
    pub name: String,
    pub version: String,
    pub display_name: Option<String>,
    pub description: Option<String>,
    pub unity: Option<String>,
    pub deps: Vec<(String, String)>,
}

pub fn parse_package_json(text: &str) -> Result<Manifest> {
    let v: Value = serde_json::from_str(text).map_err(|_| AppError::Other("bad_package_json".into()))?;
    let s = |k: &str| v.get(k).and_then(Value::as_str).filter(|x| !x.is_empty()).map(String::from);
    let name = s("name").filter(|n| upm::valid_package_name(n)).ok_or_else(|| AppError::Other("bad_package_json".into()))?;
    let version = s("version").ok_or_else(|| AppError::Other("bad_package_json".into()))?;
    Ok(Manifest {
        name,
        version,
        display_name: s("displayName"),
        description: s("description"),
        unity: declared_unity(&v),
        deps: v.get("dependencies").and_then(Value::as_object).map(|o| o.iter().map(|(k, v)| (k.clone(), v.as_str().unwrap_or_default().to_string())).collect()).unwrap_or_default(),
    })
}

pub const GITHUB_RAW: &str = "https://raw.githubusercontent.com";

/// Fetch `package.json` of a GitHub-hosted UPM package at `rev` (default branch when none) / `path`.
/// A repository without a package.json at that location is NOT installable by Unity.
pub async fn validate_github(client: &reqwest::Client, raw_base: &str, spec: &GitSpec) -> Result<Manifest> {
    let (o, r) = spec.github().ok_or_else(|| AppError::Other("not_github".into()))?;
    let rev = spec.rev.clone().unwrap_or_else(|| "HEAD".into());
    let sub = spec.path.as_deref().map(|p| p.trim_matches('/').to_string()).filter(|p| !p.is_empty());
    let url = match sub {
        Some(p) => format!("{raw_base}/{o}/{r}/{rev}/{p}/package.json"),
        None => format!("{raw_base}/{o}/{r}/{rev}/package.json"),
    };
    let resp = client.get(&url).send().await?;
    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        return Err(AppError::NotFound("package.json".into()));
    }
    let text = resp.error_for_status()?.text().await?;
    if text.len() > 1_000_000 {
        return Err(AppError::Other("bad_package_json".into()));
    }
    parse_package_json(&text)
}

// ---------- local folder / .tgz ----------

pub fn inspect_local(path: &str) -> Result<(Manifest, String)> {
    let p = PathBuf::from(path.trim().trim_matches('"'));
    let abs = dunce::canonicalize(&p).map_err(|_| AppError::NotFound(path.to_string()))?;
    let spec = format!("file:{}", abs.to_string_lossy().replace('\\', "/"));
    if abs.is_dir() {
        let text = std::fs::read_to_string(abs.join("package.json")).map_err(|_| AppError::NotFound("package.json".into()))?;
        return Ok((parse_package_json(&text)?, spec));
    }
    let lower = abs.to_string_lossy().to_ascii_lowercase();
    if !(lower.ends_with(".tgz") || lower.ends_with(".tar.gz")) {
        return Err(AppError::Other("not_a_package".into()));
    }
    let f = std::fs::File::open(&abs)?;
    let mut ar = tar::Archive::new(flate2::read::GzDecoder::new(f));
    for e in ar.entries().map_err(|_| AppError::Other("bad_tgz".into()))? {
        let mut e = e.map_err(|_| AppError::Other("bad_tgz".into()))?;
        let ep = e.path().map_err(|_| AppError::Other("bad_tgz".into()))?.to_string_lossy().replace('\\', "/");
        let parts: Vec<&str> = ep.trim_start_matches("./").split('/').collect();
        // npm tarballs hold `package/package.json`; accept a bare root file too
        if (parts.len() == 2 && parts[1] == "package.json") || parts == ["package.json"] {
            use std::io::Read;
            let mut s = String::new();
            e.by_ref().take(1_000_000).read_to_string(&mut s).map_err(|_| AppError::Other("bad_tgz".into()))?;
            return Ok((parse_package_json(&s)?, spec));
        }
    }
    Err(AppError::NotFound("package.json".into()))
}

// ---------- operations, plan ----------

#[derive(Debug, Clone, PartialEq)]
pub enum Op {
    Set { name: String, version: String },
    Remove { name: String },
    /// Make sure this project's scopedRegistries contains the registry (merging scopes into one with the same URL).
    Registry(Scoped),
}

impl Op {
    pub fn name(&self) -> &str {
        match self {
            Op::Set { name, .. } | Op::Remove { name } => name,
            Op::Registry(r) => &r.name,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeKind {
    Add,
    Update,
    Downgrade,
    Reinstall,
    Remove,
    /// A scoped registry is added to / extended in this project's manifest.
    Registry,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Info,
    Warn,
    /// Cannot be applied.
    Block,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Note {
    pub level: Level,
    pub code: &'static str,
    pub args: Vec<(&'static str, String)>,
}

#[derive(Debug, Clone)]
pub struct Change {
    pub name: String,
    pub kind: ChangeKind,
    pub from: Option<String>,
    pub to: Option<String>,
    /// Dependencies the package itself declares. Unity decides the final resolution.
    pub declared_deps: Vec<(String, String)>,
    pub notes: Vec<Note>,
}

#[derive(Debug, Clone, Default)]
pub struct ChangePlan {
    pub changes: Vec<Change>,
    /// The operations this plan was made from, in order (what `apply` will run).
    pub ops: Vec<Op>,
    /// The ops added for prerequisites the user did not pick; the user decides whether they are applied.
    pub prerequisites: Vec<Op>,
}

impl ChangePlan {
    /// The changes to show and apply, with or without the prerequisites. `changes[i]` comes from `ops[i]`.
    pub fn selected(&self, with_prerequisites: bool) -> impl Iterator<Item = (&Change, &Op)> {
        self.changes.iter().zip(&self.ops).filter(move |(_, op)| with_prerequisites || !self.prerequisites.contains(op))
    }
    pub fn blocked(&self) -> bool {
        self.changes.iter().any(|c| c.notes.iter().any(|n| n.level == Level::Block))
    }
    pub fn warnings(&self) -> usize {
        self.changes.iter().map(|c| c.notes.iter().filter(|n| n.level == Level::Warn).count()).sum()
    }
}

/// What the registry/git probe told us about the target version of a `Set` (all optional: unknown stays unknown).
#[derive(Debug, Clone, Default)]
pub struct Target {
    pub unity: Option<String>,
    pub deps: Vec<(String, String)>,
    /// `false` when the registry could not be queried (offline / unknown package).
    pub verified: bool,
    pub prerelease: bool,
    /// The registry answered but does not list the requested version.
    pub missing: bool,
}

/// Packages the Somnium Space SDK template ships as direct dependencies (copied from the official SDK
/// project's manifest.json, 6000.3.28f1). Removing one is allowed but warned about.
pub const SDK_REQUIRED: &[&str] = &[
    "com.unity.render-pipelines.universal",
    "com.unity.xr.management",
    "com.unity.xr.openxr",
    "com.unity.xr.interaction.toolkit",
    "com.unity.nuget.newtonsoft-json",
    "com.unity.ugui",
    "com.unity.timeline",
    "com.unity.formats.fbx",
    "com.unity.editorcoroutines",
];

fn ver_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    upm::ver_key(a).cmp(&upm::ver_key(b))
}

pub fn is_prerelease(v: &str) -> bool {
    v.contains('-')
}

/// Whether `version` satisfies a `vpmDependencies` range: an exact version, `>=`, `^`, `~`, `1.2.x` or `*`.
/// `None` for any other form.
pub fn range_ok(range: &str, version: &str) -> Option<bool> {
    let range = range.trim();
    if range.contains([' ', '|', '<', ',']) || range.is_empty() {
        return None;
    }
    let (op, base) = [">=", "^", "~"].iter().find_map(|op| range.strip_prefix(op).map(|b| (*op, b))).unwrap_or(("", range));
    let wild = |p: &str| matches!(p, "x" | "X" | "*");
    let parts: Vec<&str> = version.split('-').next().unwrap_or("").split('.').collect();
    if op.is_empty() && base.split('.').any(wild) {
        return Some(!is_prerelease(version) && base.split('.').enumerate().all(|(i, p)| wild(p) || parts.get(i) == Some(&p)));
    }
    if !base.starts_with(|c: char| c.is_ascii_digit()) {
        return None;
    }
    if op.is_empty() {
        return Some(version == base);
    }
    let want: Vec<&str> = base.split('-').next().unwrap_or("").split('.').collect();
    let same = |n: usize| (0..n).all(|i| parts.get(i) == want.get(i));
    let within = match op {
        "^" if want.first() == Some(&"0") => same(2),
        "^" => same(1),
        "~" => same(2),
        _ => true,
    };
    Some(within && !ver_cmp(version, base).is_lt() && (!is_prerelease(version) || is_prerelease(base)))
}

fn is_registry_version(v: &str) -> bool {
    v.chars().next().is_some_and(|c| c.is_ascii_digit()) && !v.contains(['/', ':'])
}

/// Whether a project's editor meets a package's declared minimum (`unity` + `unityRelease`). `None` when either
/// side cannot be read. The patch number only counts when both sides give one.
pub fn unity_ok(project_unity: Option<&str>, required: &str) -> Option<bool> {
    let parse = |s: &str| {
        let mut it = s.split('.');
        let v = (it.next()?.parse::<u32>().ok()?, it.next()?.parse::<u32>().ok()?);
        let patch = it.next().and_then(|p| p.chars().take_while(char::is_ascii_digit).collect::<String>().parse::<u32>().ok());
        Some((v, patch))
    };
    let (proj, proj_patch) = parse(project_unity?)?;
    let (need, need_patch) = parse(required)?;
    Some(match proj.cmp(&need) {
        std::cmp::Ordering::Equal => proj_patch.zip(need_patch).is_none_or(|(a, b)| a >= b),
        o => o.is_gt(),
    })
}

/// `unity` plus `unityRelease` of a package.json / registry version object, e.g. `6000.0.16f1`.
pub fn declared_unity(v: &Value) -> Option<String> {
    let s = |k: &str| v.get(k).and_then(Value::as_str).filter(|x| !x.is_empty());
    let u = s("unity")?;
    Some(s("unityRelease").map_or_else(|| u.to_string(), |r| format!("{u}.{r}")))
}

/// Packages that need a newer Unity than the project's, among those an edit just added or changed: the names in
/// `ops` plus every lock entry that differs from `before` (so dependencies count). Read from the files Unity
/// actually fetched. Used to tell "compile errors because the versions differ" from any other failure.
pub fn newer_unity_after(project: &Path, before: &Checkpoint, ops: &[Op], project_unity: &str) -> Vec<(String, String)> {
    let lock_of = |b: &[u8]| serde_json::from_slice::<Value>(b).ok().and_then(|v| v.get("dependencies").and_then(Value::as_object).cloned()).unwrap_or_default();
    let old = before.lock.as_deref().map(lock_of).unwrap_or_default();
    let now = std::fs::read(lock_path(project)).map(|b| lock_of(&b)).unwrap_or_default();
    let mut out = vec![];
    for (name, entry) in &now {
        let version = entry.get("version").and_then(Value::as_str).unwrap_or("");
        let changed = old.get(name).and_then(|o| o.get("version")).and_then(Value::as_str) != Some(version);
        if !changed && !ops.iter().any(|o| matches!(o, Op::Set { name: n, .. } if n == name)) {
            continue;
        }
        let dir = match version.strip_prefix("file:") {
            // a local folder is used in place; Unity reads relative paths from Packages/
            Some(path) if entry.get("source").and_then(Value::as_str) == Some("local") => Some(project.join("Packages").join(path)),
            _ => std::fs::read_dir(project.join("Library/PackageCache")).ok().and_then(|d| d.flatten().find(|e| e.file_name().to_string_lossy().strip_prefix(name.as_str()).is_some_and(|r| r.starts_with('@'))).map(|e| e.path())),
        };
        let Some(meta) = dir.and_then(|d| std::fs::read(d.join("package.json")).ok()).and_then(|b| serde_json::from_slice::<Value>(&b).ok()) else { continue };
        if let Some(need) = declared_unity(&meta)
            && unity_ok(Some(project_unity), &need) == Some(false)
        {
            out.push((name.clone(), need));
        }
    }
    out
}

pub fn plan(pk: &ProjectPackages, project_unity: Option<&str>, ops: &[(Op, Target)]) -> ChangePlan {
    let mut out = ChangePlan::default();
    for (op, t) in ops {
        out.ops.push(op.clone());
        let cur = pk.rows.iter().find(|r| r.name == op.name());
        let mut notes = vec![];
        let (kind, from, to) = match op {
            Op::Set { name, version } => {
                let from = cur.and_then(|r| r.requested.clone());
                let kind = match &from {
                    None => ChangeKind::Add,
                    Some(f) if f == version => ChangeKind::Reinstall,
                    Some(f) if is_registry_version(f) && is_registry_version(version) => {
                        if ver_cmp(version, f).is_lt() { ChangeKind::Downgrade } else { ChangeKind::Update }
                    }
                    Some(_) => ChangeKind::Update,
                };
                if t.missing {
                    notes.push(Note { level: Level::Block, code: "version_not_found", args: vec![] });
                }
                if is_registry_version(version) {
                    if !t.verified && !t.missing {
                        notes.push(Note { level: Level::Warn, code: "unverified", args: vec![] });
                    }
                    if registry_for(name, &pk.scoped).is_none() && !name.starts_with("com.unity.") && !t.verified {
                        notes.push(Note { level: Level::Warn, code: "no_registry", args: vec![] });
                    }
                    if t.prerelease || is_prerelease(version) {
                        notes.push(Note { level: Level::Info, code: "prerelease", args: vec![] });
                    }
                } else if !t.verified {
                    // Git/file source whose package.json this app could not read (private repo, other host): the name was typed by the user.
                    notes.push(Note { level: Level::Warn, code: "unverified_source", args: vec![] });
                }
                if let Some(req) = &t.unity
                    && unity_ok(project_unity, req) == Some(false)
                {
                    notes.push(Note { level: Level::Warn, code: "unity_too_old", args: vec![("need", req.clone()), ("have", project_unity.unwrap_or("?").into())] });
                }
                if kind == ChangeKind::Downgrade {
                    let dependents: Vec<String> = cur.map(|r| r.required_by.clone()).unwrap_or_default();
                    if !dependents.is_empty() {
                        notes.push(Note { level: Level::Warn, code: "downgrade_dependents", args: vec![("by", dependents.join(", "))] });
                    }
                }
                (kind, from, Some(version.clone()))
            }
            Op::Registry(r) => {
                let known = pk.scoped.iter().find(|x| upm::same_registry(&x.url, &r.url));
                let missing: Vec<&String> = r.scopes.iter().filter(|s| !known.is_some_and(|k| k.scopes.contains(s))).collect();
                if missing.is_empty() {
                    notes.push(Note { level: Level::Info, code: "registry_present", args: vec![] });
                }
                (ChangeKind::Registry, known.map(|k| k.scopes.join(", ")), Some(format!("{} ({})", r.url, r.scopes.join(", "))))
            }
            Op::Remove { name } => {
                match cur {
                    None => notes.push(Note { level: Level::Block, code: "not_installed", args: vec![] }),
                    Some(r) => {
                        if name.starts_with("com.unity.modules.") {
                            notes.push(Note { level: Level::Block, code: "builtin_module", args: vec![] });
                        }
                        if !r.direct || r.requested.is_none() {
                            notes.push(Note { level: Level::Block, code: "not_direct", args: vec![("by", r.required_by.join(", "))] });
                        } else if !r.required_by.is_empty() {
                            notes.push(Note { level: Level::Warn, code: "required_by", args: vec![("by", r.required_by.join(", "))] });
                        }
                        if SDK_REQUIRED.contains(&name.as_str()) {
                            notes.push(Note { level: Level::Warn, code: "sdk_required", args: vec![] });
                        }
                    }
                }
                (ChangeKind::Remove, cur.and_then(|r| r.requested.clone()), None)
            }
        };
        out.changes.push(Change { name: op.name().to_string(), kind, from, to, declared_deps: t.deps.clone(), notes });
    }
    out
}

// ---------- apply with checkpoint ----------

/// Everything needed to put the project back exactly as it was before a change.
/// Serialises manifest read-check-write across threads of this process (per-project async locks sit above this).
static WRITE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[derive(Debug, Clone)]
pub struct Checkpoint {
    pub manifest: Vec<u8>,
    pub lock: Option<Vec<u8>>,
}

pub fn checkpoint(project: &Path) -> Result<Checkpoint> {
    Ok(Checkpoint { manifest: std::fs::read(upm::manifest_path(project))?, lock: std::fs::read(lock_path(project)).ok() })
}

/// Restore manifest.json and the lock file Unity had before. Putting a previous Unity-written lock back is
/// safe; Unity re-resolves anyway if it no longer matches.
pub fn rollback(project: &Path, cp: &Checkpoint) -> Result<()> {
    let _g = WRITE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    atomic_write(&upm::manifest_path(project), &cp.manifest)?;
    match &cp.lock {
        Some(b) => atomic_write(&lock_path(project), b)?,
        None => {
            let _ = std::fs::remove_file(lock_path(project));
        }
    }
    Ok(())
}

/// Apply all ops in one atomic manifest write. Fails with `Conflict("manifest_changed")` if manifest.json is
/// no longer the version the UI showed (hash mismatch), and leaves the file untouched on any error.
pub fn apply(project: &Path, ops: &[Op], expect_hash: &str) -> Result<Checkpoint> {
    // The hash check and the write must be one step, or two racing applies both pass the check and one update is lost.
    let _g = WRITE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let cp = checkpoint(project)?;
    if hash_bytes(&cp.manifest) != expect_hash {
        return Err(AppError::Conflict("manifest_changed".into()));
    }
    let mut m: Value = serde_json::from_slice(&cp.manifest)?;
    for op in ops {
        match op {
            Op::Set { name, version } => {
                if !upm::valid_package_name(name) {
                    return Err(AppError::Other("bad_package_name".into()));
                }
                if version.trim().is_empty() || version.contains(['\n', '\r', '\0']) {
                    return Err(AppError::Other("bad_version".into()));
                }
                let d = m.as_object_mut().ok_or_else(|| AppError::Other("manifest is not an object".into()))?.entry("dependencies").or_insert_with(|| serde_json::json!({}));
                d.as_object_mut().ok_or_else(|| AppError::Other("dependencies is not an object".into()))?.insert(name.clone(), Value::String(version.trim().to_string()));
            }
            Op::Registry(r) => {
                upm::merge_scoped(&mut m, r)?;
            }
            Op::Remove { name } => {
                let d = m.get_mut("dependencies").and_then(Value::as_object_mut).ok_or_else(|| AppError::NotFound(name.clone()))?;
                d.shift_remove(name).ok_or_else(|| AppError::NotFound(name.clone()))?;
            }
        }
    }
    let s = upm::manifest_text(project, &m)?;
    serde_json::from_str::<Value>(&s)?; // validate what we are about to write
    atomic_write(&upm::manifest_path(project), s.as_bytes())?;
    Ok(cp)
}

/// Names from `expected` ops that Unity has not (yet) reflected in the lock file.
pub fn unresolved_after(project: &Path, ops: &[Op]) -> Result<Vec<String>> {
    let pk = load(project)?;
    Ok(ops
        .iter()
        .filter_map(|op| match op {
            Op::Set { name, .. } => pk.rows.iter().find(|r| &r.name == name && r.state == State::Resolved).map_or(Some(name.clone()), |_| None),
            Op::Remove { name } => pk.rows.iter().find(|r| &r.name == name && r.requested.is_some()).map(|_| name.clone()),
            Op::Registry(_) => None,
        })
        .collect())
}

// ---------- Unity batch-mode resolution ----------

#[derive(Debug, Clone, PartialEq)]
pub enum Stage {
    Starting,
    Resolving,
    Importing,
}

#[derive(Debug, Clone)]
pub struct ResolveReport {
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub errors: Vec<String>,
    /// Unity resolved far enough to compile, and the scripts did not.
    pub compile_errors: bool,
    pub log: PathBuf,
}

/// Lines of a Unity log that describe a package problem. Credentials never appear in Unity logs, but we
/// still cap line length.
pub fn package_errors(log: &str) -> Vec<String> {
    let mut out = vec![];
    let lines: Vec<&str> = log.lines().collect();
    for (i, l) in lines.iter().enumerate() {
        let low = l.to_ascii_lowercase();
        let resolving = low.contains("an error occurred while resolving");
        let pm = low.contains("[package manager]") || low.contains("packagemanager") || low.contains("resolving packages") || resolving;
        if (pm && (low.contains("error") || low.contains("failed") || low.contains("unable"))) || low.contains("no valid unity editor license") {
            out.push(l.trim().chars().take(300).collect());
            if resolving {
                // Unity prints the actual reason on the indented lines that follow
                out.extend(lines[i + 1..].iter().take_while(|n| n.starts_with(' ') && !n.trim().is_empty()).take(4).map(|n| n.trim().chars().take(300).collect::<String>()));
            }
        }
        if out.len() >= 20 {
            break;
        }
    }
    out
}

pub fn stage_from_log(log: &str) -> Stage {
    if log.contains("Start importing") || log.contains("Refresh: detecting") || log.contains("Asset Pipeline Refresh") {
        Stage::Importing
    } else if log.contains("[Package Manager]") || log.contains("Packages were changed") || log.contains("Loading GUID <-> Path mappings") {
        Stage::Resolving
    } else {
        Stage::Starting
    }
}

/// Run `Unity -batchmode -quit` on the project so Unity itself resolves packages and rewrites the lock file.
/// The caller must have verified that the project is not open. Cancel kills the whole process tree.
pub async fn resolve_with_unity(editor: &Path, project: &Path, log: &Path, cancel: tokio_util::sync::CancellationToken, timeout: std::time::Duration, on_stage: impl Fn(Stage)) -> Result<ResolveReport> {
    run_unity(editor, project, &[], log, cancel, timeout, on_stage).await
}

/// The same batch run with extra arguments (e.g. `-importPackage <file>`).
pub async fn run_unity(editor: &Path, project: &Path, extra: &[&std::ffi::OsStr], log: &Path, cancel: tokio_util::sync::CancellationToken, timeout: std::time::Duration, on_stage: impl Fn(Stage)) -> Result<ResolveReport> {
    if let Some(d) = log.parent() {
        std::fs::create_dir_all(d)?;
    }
    let _ = std::fs::remove_file(log);
    let mut child = crate::procutil::tokio_cmd(editor).arg("-batchmode").arg("-nographics").arg("-quit").arg("-projectPath").arg(project).args(extra).arg("-logFile").arg(log).spawn()?;
    let pid = child.id();
    let start = std::time::Instant::now();
    let mut last = Stage::Starting;
    on_stage(last.clone());
    let (exit_code, timed_out) = loop {
        tokio::select! {
            r = child.wait() => break (r?.code(), false),
            _ = tokio::time::sleep(std::time::Duration::from_millis(700)) => {
                if cancel.is_cancelled() || start.elapsed() > timeout {
                    kill_tree(pid, &mut child).await;
                    if cancel.is_cancelled() {
                        return Err(AppError::Cancelled);
                    }
                    break (None, true);
                }
                if let Ok(t) = std::fs::read_to_string(log) {
                    let s = stage_from_log(&t);
                    if s != last {
                        last = s.clone();
                        on_stage(s);
                    }
                }
            }
        }
    };
    let text = std::fs::read_to_string(log).unwrap_or_default();
    Ok(ResolveReport { exit_code, timed_out, errors: package_errors(&text), compile_errors: text.contains("Scripts have compiler errors"), log: log.to_path_buf() })
}

async fn kill_tree(pid: Option<u32>, child: &mut tokio::process::Child) {
    if let Some(p) = pid {
        let _ = crate::procutil::tokio_cmd("taskkill").args(["/T", "/F", "/PID", &p.to_string()]).output().await;
    }
    let _ = child.kill().await;
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOCK: &str = r#"{"dependencies":{
      "com.a.direct":{"version":"1.0.0","depth":0,"source":"registry","dependencies":{"com.b.indirect":"2.0.0"},"url":"https://packages.unity.com"},
      "com.b.indirect":{"version":"2.0.0","depth":1,"source":"registry","dependencies":{},"url":"https://packages.unity.com"},
      "com.unity.modules.ai":{"version":"1.0.0","depth":0,"source":"builtin","dependencies":{}},
      "com.g.git":{"version":"https://github.com/o/r.git?path=/p#v1","depth":0,"source":"git","dependencies":{},"hash":"abc"}
    }}"#;

    fn deps(v: &[(&str, &str)]) -> Vec<upm::Dep> {
        v.iter().map(|(n, ver)| upm::Dep { name: n.to_string(), version: ver.to_string(), source: if n.starts_with("com.unity.modules") { "builtin" } else if ver.starts_with("file:") { "local" } else if ver.contains("://") { "git" } else { "registry" }.into() }).collect()
    }

    #[test]
    fn rows_distinguish_resolved_pending_and_indirect() {
        let lock = parse_lock(LOCK).unwrap();
        let d = deps(&[("com.a.direct", "1.0.0"), ("com.new.pkg", "3.0.0"), ("com.unity.modules.ai", "1.0.0"), ("com.g.git", "https://github.com/o/r.git?path=/p#v1"), ("com.a.stale", "9.9.9")]);
        let rows = build_rows(&d, Some(&lock), &[]);
        let get = |n: &str| rows.iter().find(|r| r.name == n).unwrap();
        assert_eq!(get("com.a.direct").state, State::Resolved);
        assert_eq!(get("com.new.pkg").state, State::Pending); // manifest only: NOT installed
        assert_eq!(get("com.new.pkg").resolved, None);
        assert_eq!(get("com.g.git").state, State::Resolved);
        let ind = get("com.b.indirect");
        assert!(!ind.direct && ind.requested.is_none());
        assert_eq!(ind.required_by, ["com.a.direct"]);
        assert_eq!(get("com.a.direct").required_by.len(), 0);
    }

    #[test]
    fn version_mismatch_between_manifest_and_lock_is_pending() {
        let lock = parse_lock(LOCK).unwrap();
        let rows = build_rows(&deps(&[("com.a.direct", "1.1.0")]), Some(&lock), &[]);
        let r = rows.iter().find(|r| r.name == "com.a.direct").unwrap();
        assert_eq!((r.state, r.resolved.as_deref(), r.requested.as_deref()), (State::Pending, Some("1.0.0"), Some("1.1.0")));
    }

    #[test]
    fn no_lock_means_everything_pending() {
        let rows = build_rows(&deps(&[("com.a.direct", "1.0.0")]), None, &[]);
        assert_eq!(rows[0].state, State::Pending);
    }

    #[test]
    fn newer_and_categories() {
        let v: Vec<String> = ["1.0.0", "1.10.0", "1.9.0", "2.0.0-pre.1"].iter().map(|s| s.to_string()).collect();
        assert_eq!(newer("1.9.0", &v, false).as_deref(), Some("1.10.0"));
        assert_eq!(newer("1.9.0", &v, true).as_deref(), Some("2.0.0-pre.1"));
        assert_eq!(newer("1.10.0", &v, false), None);
        assert_eq!(newer("2.0.0-pre.0", &v, false).as_deref(), Some("2.0.0-pre.1")); // already on a pre-release
        let kw = vec!["VRChat".to_string(), "Avatar".to_string(), "Editor".to_string()];
        assert_eq!(categories("com.x.y", None, Some("Avatar tools"), &kw), [Cat::Editor, Cat::Avatar]);
        assert!(categories("com.x.y", None, None, &[]).is_empty());
        assert_eq!(categories("com.somniumspace.sdk", None, None, &[]), [Cat::Somnium]);
        assert!(is_unity_official("com.unity.ugui") && !is_unity_official("com.openupm.x"));
    }

    #[test]
    fn registry_op_merges_scopes_and_is_planned() {
        let m = r#"{"dependencies":{},"scopedRegistries":[{"name":"OpenUPM","url":"https://package.openupm.com","scopes":["com.a"],"extra":1}]}"#;
        let d = proj(m, None);
        let pkp = load(d.path()).unwrap();
        let reg = Scoped { name: "OpenUPM".into(), url: "https://package.openupm.com/".into(), scopes: vec!["com.a".into(), "com.b".into()] };
        let pl = plan(&pkp, None, &[(Op::Registry(reg.clone()), Target::default())]);
        assert_eq!(pl.changes[0].kind, ChangeKind::Registry);
        apply(d.path(), &[Op::Registry(reg)], &pkp.manifest_hash).unwrap();
        let v = upm::read_manifest(d.path()).unwrap();
        assert_eq!(v["scopedRegistries"].as_array().unwrap().len(), 1);
        assert_eq!(v["scopedRegistries"][0]["scopes"].as_array().unwrap().len(), 2);
        assert_eq!(v["scopedRegistries"][0]["extra"], 1);
    }

    #[test]
    fn prerequisites_can_be_left_out() {
        let d = proj(r#"{"dependencies":{}}"#, None);
        let pkp = load(d.path()).unwrap();
        let set = |n: &str| (Op::Set { name: n.into(), version: "1.0.0".into() }, Target { verified: true, ..Default::default() });
        let mut pl = plan(&pkp, None, &[set("com.a.main"), set("com.a.needed")]);
        pl.prerequisites = vec![pl.ops[1].clone()];
        assert_eq!(pl.selected(true).count(), 2);
        assert_eq!(pl.selected(false).map(|(c, _)| c.name.as_str()).collect::<Vec<_>>(), ["com.a.main"]);
    }

    #[test]
    fn vpm_ranges() {
        let ok = |r, v| range_ok(r, v) == Some(true);
        assert!(ok(">=2.74.4", "2.74.4") && ok(">=2.74.4", "3.0.0") && !ok(">=2.74.4", "2.74.3") && !ok(">=2.74.4", "2.75.0-beta.1"));
        assert!(ok("^1.2.0", "1.9.0") && !ok("^1.2.0", "2.0.0") && !ok("^0.2.0", "0.3.0"));
        assert!(ok("~1.2.0", "1.2.9") && !ok("~1.2.0", "1.3.0"));
        assert!(ok("1.2.3", "1.2.3") && !ok("1.2.3", "1.2.4") && ok("3.7.x", "3.7.1") && !ok("3.7.x", "3.8.0") && ok("*", "0.1.0"));
        assert_eq!(range_ok(">=1.0.0 <2.0.0", "1.5.0"), None);
        assert_eq!(range_ok("latest", "1.0.0"), None);
    }

    #[test]
    fn git_parsing() {
        let g = parse_git("https://github.com/o/r.git?path=/Packages/x#v1.2").unwrap();
        assert_eq!((g.path.as_deref(), g.rev.as_deref(), g.github()), (Some("/Packages/x"), Some("v1.2"), Some(("o".into(), "r".into()))));
        assert_eq!(g.to_manifest(), "https://github.com/o/r.git?path=/Packages/x#v1.2");
        assert_eq!(parse_git("owner/repo").unwrap().url, "https://github.com/owner/repo.git");
        assert_eq!(parse_git("git@github.com:o/r.git#main").unwrap().github(), Some(("o".into(), "r".into())));
        assert!(matches!(parse_git("http://github.com/o/r.git"), Err(AppError::Other(m)) if m == "insecure_git_url"));
        for bad in ["", "not a url", "https://github.com/o/r.git?path=/../x", "https://github.com/o/r.git#a b", "https://github.com/o/r.git?foo=1", "https://x"] {
            assert!(parse_git(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn package_json_needs_name_and_version() {
        assert!(parse_package_json(r#"{"name":"com.a.b","version":"1.0.0","unity":"2022.3"}"#).is_ok());
        assert!(parse_package_json(r#"{"name":"Not Valid","version":"1.0.0"}"#).is_err());
        assert!(parse_package_json(r#"{"name":"com.a.b"}"#).is_err());
        assert!(parse_package_json("[]").is_err());
    }

    #[test]
    fn local_folder_and_tgz() {
        let d = tempfile::tempdir().unwrap();
        let pkg = d.path().join("mypkg");
        std::fs::create_dir_all(&pkg).unwrap();
        std::fs::write(pkg.join("package.json"), r#"{"name":"com.t.local","version":"0.1.0"}"#).unwrap();
        let (m, spec) = inspect_local(pkg.to_str().unwrap()).unwrap();
        assert_eq!(m.name, "com.t.local");
        assert!(spec.starts_with("file:") && !spec.contains('\\'));
        // tgz
        let tgz = d.path().join("p.tgz");
        let enc = flate2::write::GzEncoder::new(std::fs::File::create(&tgz).unwrap(), flate2::Compression::default());
        let mut b = tar::Builder::new(enc);
        let data = br#"{"name":"com.t.tar","version":"2.0.0"}"#;
        let mut h = tar::Header::new_gnu();
        h.set_size(data.len() as u64);
        h.set_mode(0o644);
        h.set_cksum();
        b.append_data(&mut h, "package/package.json", &data[..]).unwrap();
        b.into_inner().unwrap().finish().unwrap();
        let (m, spec) = inspect_local(tgz.to_str().unwrap()).unwrap();
        assert_eq!((m.name.as_str(), m.version.as_str()), ("com.t.tar", "2.0.0"));
        assert!(spec.ends_with("p.tgz"));
        assert!(inspect_local(d.path().join("nope").to_str().unwrap()).is_err());
        std::fs::write(d.path().join("x.txt"), "x").unwrap();
        assert!(inspect_local(d.path().join("x.txt").to_str().unwrap()).is_err());
        std::fs::create_dir_all(d.path().join("empty")).unwrap();
        assert!(inspect_local(d.path().join("empty").to_str().unwrap()).is_err());
    }

    fn pk(deps_: &[(&str, &str)], with_lock: bool) -> ProjectPackages {
        let lock = parse_lock(LOCK).unwrap();
        ProjectPackages { rows: build_rows(&deps(deps_), with_lock.then_some(&lock), &[]), lock_present: with_lock, manifest_hash: String::new(), scoped: vec![] }
    }

    #[test]
    fn unverified_git_source_is_flagged_and_verified_one_is_not() {
        let p = pk(&[], true);
        let spec = "https://github.com/o/private.git#v1.0.0";
        let mk = |verified| plan(&p, Some("6000.3"), &[(Op::Set { name: "com.o.private".into(), version: spec.into() }, Target { verified, ..Default::default() })]);
        assert!(mk(false).changes[0].notes.iter().any(|n| n.code == "unverified_source" && n.level == Level::Warn));
        assert!(!mk(true).changes[0].notes.iter().any(|n| n.code == "unverified_source"));
        assert!(!mk(false).changes[0].notes.iter().any(|n| n.code == "unverified"), "registry wording must not appear for a git source");
    }

    #[test]
    fn plan_classifies_and_warns() {
        let p = pk(&[("com.a.direct", "1.0.0"), ("com.unity.modules.ai", "1.0.0"), ("com.unity.ugui", "2.0.0")], true);
        let t = Target { verified: true, ..Default::default() };
        let set = |n: &str, v: &str| (Op::Set { name: n.into(), version: v.into() }, t.clone());
        let pl = plan(&p, Some("6000.3"), &[set("com.a.direct", "1.1.0"), set("com.a.direct", "0.9.0"), set("com.a.direct", "1.0.0"), set("com.new.x", "1.0.0")]);
        let k: Vec<_> = pl.changes.iter().map(|c| c.kind).collect();
        assert_eq!(k, [ChangeKind::Update, ChangeKind::Downgrade, ChangeKind::Reinstall, ChangeKind::Add]);
        let pl = plan(&p, Some("6000.3"), &[(Op::Remove { name: "com.unity.modules.ai".into() }, t.clone()), (Op::Remove { name: "com.unity.ugui".into() }, t.clone()), (Op::Remove { name: "com.zzz".into() }, t.clone())]);
        assert!(pl.blocked());
        assert!(pl.changes[0].notes.iter().any(|n| n.code == "builtin_module" && n.level == Level::Block));
        assert!(pl.changes[1].notes.iter().any(|n| n.code == "sdk_required" && n.level == Level::Warn));
        assert!(pl.changes[2].notes.iter().any(|n| n.code == "not_installed"));
    }

    #[test]
    fn plan_blocks_removing_indirect_and_warns_about_dependents_and_unity() {
        let p = pk(&[("com.a.direct", "1.0.0"), ("com.b.indirect", "2.0.0")], true);
        let t = Target { verified: true, unity: Some("2023.1".into()), ..Default::default() };
        let pl = plan(&p, Some("2022.3"), &[(Op::Remove { name: "com.b.indirect".into() }, t.clone()), (Op::Set { name: "com.a.direct".into(), version: "2.0.0".into() }, t)]);
        assert!(pl.changes[0].notes.iter().any(|n| n.code == "required_by" && n.level == Level::Warn));
        assert!(pl.changes[1].notes.iter().any(|n| n.code == "unity_too_old"));
        let p2 = pk(&[("com.a.direct", "1.0.0")], true);
        let pl = plan(&p2, None, &[(Op::Remove { name: "com.b.indirect".into() }, Target::default())]);
        assert!(pl.blocked()); // indirect: remove its dependent instead
    }

    #[test]
    fn scoped_registry_routing_prefers_longest_scope() {
        let s = vec![
            Scoped { name: "A".into(), url: "https://a.example".into(), scopes: vec!["com.vendor".into()] },
            Scoped { name: "B".into(), url: "https://b.example".into(), scopes: vec!["com.vendor.special".into()] },
        ];
        assert_eq!(registry_url_for("com.vendor.tool", &s), "https://a.example");
        assert_eq!(registry_url_for("com.vendor.special.x", &s), "https://b.example");
        assert_eq!(registry_url_for("com.vendorx.tool", &s), upm::UNITY_REGISTRY);
        assert_eq!(registry_url_for("com.unity.ugui", &s), upm::UNITY_REGISTRY);
    }

    fn proj(manifest: &str, lock: Option<&str>) -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join("Packages")).unwrap();
        std::fs::write(upm::manifest_path(d.path()), manifest).unwrap();
        if let Some(l) = lock {
            std::fs::write(lock_path(d.path()), l).unwrap();
        }
        d
    }

    #[test]
    fn a_listed_registry_without_a_matching_scope_still_needs_the_scope() {
        let url = "https://package.openupm.com";
        let listed = [Scoped { name: "OpenUPM".into(), url: format!("{url}/"), scopes: vec!["com.openupm".into()] }];
        let op = registry_op(url, "jp.lilxyzw.liltoon", &listed, None).unwrap();
        assert_eq!((op.name.as_str(), op.scopes.clone()), ("OpenUPM", vec!["jp.lilxyzw.liltoon".to_string()]));
        assert_eq!(registry_op(url, "com.openupm.cli", &listed, None), None);
        let app = vec!["jp.lilxyzw".to_string()];
        assert_eq!(registry_op(url, "jp.lilxyzw.liltoon", &[], Some(("OpenUPM", &app))).unwrap().scopes, app);
    }

    #[test]
    fn unity_minimum_compares_release_numbers_when_both_give_them() {
        assert_eq!(unity_ok(Some("2022.3.22f1"), "6000.0"), Some(false));
        assert_eq!(unity_ok(Some("6000.3.28f1"), "2022.3"), Some(true));
        assert_eq!(unity_ok(Some("6000.0.10f1"), "6000.0.16f1"), Some(false));
        assert_eq!(unity_ok(Some("6000.0.16f1"), "6000.0.16f1"), Some(true));
        assert_eq!(unity_ok(Some("6000.0"), "6000.0.16f1"), Some(true));
        assert_eq!(unity_ok(None, "6000.0"), None);
        let m = parse_package_json(r#"{"name":"com.a.b","version":"1.0.0","unity":"6000.0","unityRelease":"16f1"}"#).unwrap();
        assert_eq!(m.unity.as_deref(), Some("6000.0.16f1"));
    }

    #[test]
    fn newer_unity_after_looks_only_at_added_or_changed_packages() {
        let lock = r#"{"dependencies":{"com.old.new":{"version":"1.0.0","source":"registry"}}}"#;
        let d = proj(r#"{"dependencies":{}}"#, Some(lock));
        let before = checkpoint(d.path()).unwrap();
        for n in ["com.old.new@abc", "com.dep.new@abc", "com.dep.fine@abc"] {
            let dir = d.path().join("Library/PackageCache").join(n);
            std::fs::create_dir_all(&dir).unwrap();
            let unity = if n.contains("fine") { "2019.4" } else { "6000.0" };
            std::fs::write(dir.join("package.json"), format!(r#"{{"unity":"{unity}"}}"#)).unwrap();
        }
        // already there before the edit: not the cause of anything new
        assert!(newer_unity_after(d.path(), &before, &[], "2022.3.22f1").is_empty());
        std::fs::write(lock_path(d.path()), r#"{"dependencies":{"com.old.new":{"version":"1.0.0","source":"registry"},"com.dep.new":{"version":"2.0.0","source":"registry"},"com.dep.fine":{"version":"1.0.0","source":"registry"}}}"#).unwrap();
        assert_eq!(newer_unity_after(d.path(), &before, &[], "2022.3.22f1"), [("com.dep.new".to_string(), "6000.0".to_string())]);
        assert!(newer_unity_after(d.path(), &before, &[], "6000.3.28f1").is_empty());
    }

    #[test]
    fn apply_detects_outside_edit_and_rollback_restores_both_files() {
        let m = r#"{"dependencies":{"com.a.direct":"1.0.0"},"keep":1}"#;
        let d = proj(m, Some(LOCK));
        let h = load(d.path()).unwrap().manifest_hash;
        // someone edits the manifest between load and apply
        std::fs::write(upm::manifest_path(d.path()), r#"{"dependencies":{}}"#).unwrap();
        let e = apply(d.path(), &[Op::Set { name: "com.x.y".into(), version: "1.0.0".into() }], &h).unwrap_err();
        assert!(matches!(e, AppError::Conflict(ref c) if c == "manifest_changed"));
        assert_eq!(std::fs::read_to_string(upm::manifest_path(d.path())).unwrap(), r#"{"dependencies":{}}"#);
        // fresh load, apply, rollback
        std::fs::write(upm::manifest_path(d.path()), m).unwrap();
        let h = load(d.path()).unwrap().manifest_hash;
        let cp = apply(d.path(), &[Op::Set { name: "com.x.y".into(), version: "1.0.0".into() }, Op::Remove { name: "com.a.direct".into() }], &h).unwrap();
        let now = upm::read_manifest(d.path()).unwrap();
        assert_eq!(now["keep"], 1);
        assert!(now["dependencies"].get("com.x.y").is_some() && now["dependencies"].get("com.a.direct").is_none());
        std::fs::write(lock_path(d.path()), "{\"dependencies\":{}}").unwrap(); // Unity rewrote the lock meanwhile
        rollback(d.path(), &cp).unwrap();
        assert_eq!(std::fs::read_to_string(upm::manifest_path(d.path())).unwrap(), m);
        assert_eq!(std::fs::read_to_string(lock_path(d.path())).unwrap(), LOCK);
    }

    #[test]
    fn apply_keeps_unknown_keys_and_order() {
        let d = proj(r#"{"zeta":{"keep":[1,2]},"dependencies":{"com.unity.ugui":"2.0.0"},"scopedRegistries":[{"name":"OpenUPM","url":"https://package.openupm.com","scopes":["com.a"],"extra":true}],"testables":["com.a"]}"#, None);
        let hash = load(d.path()).unwrap().manifest_hash;
        apply(d.path(), &[Op::Set { name: "com.b.pkg".into(), version: "1.2.3".into() }, Op::Remove { name: "com.unity.ugui".into() }], &hash).unwrap();
        let v = upm::read_manifest(d.path()).unwrap();
        assert_eq!(v.as_object().unwrap().keys().collect::<Vec<_>>(), ["zeta", "dependencies", "scopedRegistries", "testables"]);
        assert_eq!(v["zeta"]["keep"][1], 2);
        assert_eq!(v["dependencies"]["com.b.pkg"], "1.2.3");
        assert!(v["dependencies"].get("com.unity.ugui").is_none());
        assert_eq!(v["scopedRegistries"][0]["extra"], true);
    }

    #[test]
    fn apply_refuses_bad_input_and_leaves_the_file() {
        let m = r#"{"dependencies":{}}"#;
        let d = proj(m, None);
        let hash = load(d.path()).unwrap().manifest_hash;
        let reg = |url: &str, scopes: &[&str]| Op::Registry(Scoped { name: "x".into(), url: url.into(), scopes: scopes.iter().map(|s| s.to_string()).collect() });
        for op in [
            Op::Set { name: "Bad Name".into(), version: "1.0.0".into() },
            Op::Set { name: "com.ok.pkg".into(), version: "".into() },
            reg("http://insecure.example", &["com.a"]),
            reg("https://ok.example", &[]),
        ] {
            assert!(apply(d.path(), std::slice::from_ref(&op), &hash).is_err(), "{op:?}");
        }
        assert_eq!(std::fs::read_to_string(upm::manifest_path(d.path())).unwrap(), m);
    }

    #[test]
    fn apply_is_all_or_nothing() {
        let m = r#"{"dependencies":{"com.a.direct":"1.0.0"}}"#;
        let d = proj(m, None);
        let h = load(d.path()).unwrap().manifest_hash;
        let e = apply(d.path(), &[Op::Set { name: "com.ok.pkg".into(), version: "1.0.0".into() }, Op::Remove { name: "com.not.there".into() }], &h);
        assert!(matches!(e, Err(AppError::NotFound(_))));
        assert_eq!(std::fs::read_to_string(upm::manifest_path(d.path())).unwrap(), m);
        // rollback when no lock existed before removes a lock created afterwards
        let cp = apply(d.path(), &[Op::Set { name: "com.ok.pkg".into(), version: "1.0.0".into() }], &h).unwrap();
        std::fs::write(lock_path(d.path()), LOCK).unwrap();
        rollback(d.path(), &cp).unwrap();
        assert!(!lock_path(d.path()).exists());
    }

    #[test]
    fn unresolved_after_reports_manifest_only_changes() {
        let d = proj(r#"{"dependencies":{"com.a.direct":"1.0.0","com.new.pkg":"3.0.0"}}"#, Some(LOCK));
        let ops = [Op::Set { name: "com.new.pkg".into(), version: "3.0.0".into() }, Op::Set { name: "com.a.direct".into(), version: "1.0.0".into() }, Op::Remove { name: "com.gone.pkg".into() }];
        assert_eq!(unresolved_after(d.path(), &ops).unwrap(), ["com.new.pkg"]);
    }

    #[test]
    fn log_parsing() {
        let log = "Loading\n[Package Manager] Error: Cannot connect to registry\nAn error occurred while resolving packages:\nok line\nNo valid Unity Editor license found";
        assert_eq!(package_errors(log).len(), 3);
        let multi = "An error occurred while resolving packages:
  Project has invalid dependencies:
    com.x.y: Cannot connect to host
Exiting";
        assert_eq!(package_errors(multi), ["An error occurred while resolving packages:", "Project has invalid dependencies:", "com.x.y: Cannot connect to host"]);
        assert!(package_errors("[Licensing::Module] Error: Access token is unavailable; failed to update").is_empty()); // harmless in batch mode
        assert_eq!(stage_from_log("x"), Stage::Starting);
        assert_eq!(stage_from_log("[Package Manager] Registered"), Stage::Resolving);
        assert_eq!(stage_from_log("[Package Manager] x\nStart importing assets"), Stage::Importing);
    }

    #[tokio::test]
    async fn github_validation_uses_raw_package_json() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move {
            loop {
                let (mut c, _) = l.accept().await.unwrap();
                let mut buf = vec![0u8; 4096];
                let n = c.read(&mut buf).await.unwrap();
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                let first = req.lines().next().unwrap_or("").to_string();
                let (code, body) = if first.contains("/o/r/v1/Packages/x/package.json") {
                    ("200 OK", r#"{"name":"com.t.gh","version":"1.2.3","unity":"2022.3"}"#)
                } else if first.contains("/o/bad/HEAD/package.json") {
                    ("200 OK", "<html>not json</html>")
                } else {
                    ("404 Not Found", "")
                };
                let resp = format!("HTTP/1.1 {code}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                c.write_all(resp.as_bytes()).await.unwrap();
            }
        });
        let base = format!("http://127.0.0.1:{port}");
        let c = reqwest::Client::new();
        let m = validate_github(&c, &base, &parse_git("https://github.com/o/r.git?path=/Packages/x#v1").unwrap()).await.unwrap();
        assert_eq!((m.name.as_str(), m.version.as_str(), m.unity.as_deref()), ("com.t.gh", "1.2.3", Some("2022.3")));
        // a repo with no package.json is not a UPM package
        let e = validate_github(&c, &base, &parse_git("o/plain").unwrap()).await.unwrap_err();
        assert!(matches!(e, AppError::NotFound(_)));
        let e = validate_github(&c, &base, &parse_git("o/bad").unwrap()).await.unwrap_err();
        assert!(matches!(e, AppError::Other(m) if m == "bad_package_json"));
        let e = validate_github(&c, &base, &parse_git("https://gitlab.com/o/r.git").unwrap()).await.unwrap_err();
        assert!(matches!(e, AppError::Other(m) if m == "not_github"));
    }
}
