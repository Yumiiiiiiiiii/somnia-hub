//! UPM (Unity Package Manager) support: edit `Packages/manifest.json` in place and talk to
//! npm-style registries. Never touches `packages-lock.json` (Unity owns it) and keeps every
//! manifest key and its order, including keys this app does not know.
use crate::error::{AppError, Result};
use crate::settings::atomic_write;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

pub const UNITY_REGISTRY: &str = "https://packages.unity.com";

pub fn manifest_path(project: &Path) -> PathBuf {
    project.join("Packages").join("manifest.json")
}

pub fn read_manifest(project: &Path) -> Result<Value> {
    let text = std::fs::read_to_string(manifest_path(project))?;
    let v: Value = serde_json::from_str(&text)?;
    if !v.is_object() {
        return Err(AppError::Other("manifest.json is not an object".into()));
    }
    Ok(v)
}

/// `v` as manifest.json text: 2-space indent like Unity, with the line endings the file already uses, so
/// an edit does not show up in git as a change to every line.
pub(crate) fn manifest_text(project: &Path, v: &Value) -> Result<String> {
    let mut s = serde_json::to_string_pretty(v)?;
    s.push('\n');
    let crlf = std::fs::read(manifest_path(project)).is_ok_and(|old| old.windows(2).any(|w| w == b"\r\n"));
    // pretty-printed JSON escapes newlines inside strings, so every '\n' here is a line ending
    Ok(if crlf { s.replace('\n', "\r\n") } else { s })
}

fn write_manifest(project: &Path, v: &Value) -> Result<()> {
    atomic_write(&manifest_path(project), manifest_text(project, v)?.as_bytes())
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Dep {
    pub name: String,
    pub version: String,
    /// registry | git | local | builtin-like (com.unity.modules.*)
    pub source: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Scoped {
    pub name: String,
    pub url: String,
    pub scopes: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ManifestView {
    pub dependencies: Vec<Dep>,
    pub scoped_registries: Vec<Scoped>,
}

fn classify(version: &str, name: &str) -> &'static str {
    if name.starts_with("com.unity.modules.") {
        "builtin"
    } else if version.starts_with("file:") {
        "local"
    } else if version.contains("://") || version.starts_with("git@") || version.contains(".git") {
        "git"
    } else {
        "registry"
    }
}

pub fn view(m: &Value) -> ManifestView {
    let dependencies = m
        .get("dependencies")
        .and_then(Value::as_object)
        .map(|o| {
            o.iter()
                .map(|(k, v)| {
                    let version = v.as_str().unwrap_or_default().to_string();
                    Dep { source: classify(&version, k).into(), name: k.clone(), version }
                })
                .collect()
        })
        .unwrap_or_default();
    let scoped_registries = m
        .get("scopedRegistries")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|r| {
                    Some(Scoped {
                        name: r.get("name")?.as_str()?.to_string(),
                        url: r.get("url")?.as_str()?.to_string(),
                        scopes: r
                            .get("scopes")
                            .and_then(Value::as_array)
                            .map(|s| s.iter().filter_map(|x| x.as_str().map(String::from)).collect())
                            .unwrap_or_default(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    ManifestView { dependencies, scoped_registries }
}

/// UPM package names: lowercase letters, digits, `.`, `-`, `_`; reverse-DNS style.
pub fn valid_package_name(n: &str) -> bool {
    n.len() <= 214
        && n.contains('.')
        && !n.starts_with('.')
        && !n.ends_with('.')
        && n.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '-' | '_'))
}

/// Whether two registry URLs name the same registry (case and a trailing slash do not matter).
pub fn same_registry(a: &str, b: &str) -> bool {
    a.trim_end_matches('/').eq_ignore_ascii_case(b.trim_end_matches('/'))
}

/// Add `reg` to `scopedRegistries` of an in-memory manifest, or extend the entry with the same URL
/// (trailing slash ignored). Unknown keys of an existing entry are kept.
pub fn merge_scoped(m: &mut Value, reg: &Scoped) -> Result<()> {
    let u = reqwest::Url::parse(&reg.url).map_err(|_| AppError::Other("bad_url".into()))?;
    // credentials belong in ~/.upmconfig.toml, never in a URL that is copied into manifest.json, settings and error text
    if u.scheme() != "https" || reg.name.trim().is_empty() || !u.username().is_empty() || u.password().is_some() || u.query().is_some() || u.fragment().is_some() {
        return Err(AppError::Other("bad_url".into()));
    }
    let scopes: Vec<String> = reg.scopes.iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
    if scopes.is_empty() || !scopes.iter().all(|s| s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '-' | '_'))) {
        return Err(AppError::Other("bad_scopes".into()));
    }
    let obj = m.as_object_mut().ok_or_else(|| AppError::Other("manifest is not an object".into()))?;
    let arr = obj.entry("scopedRegistries").or_insert_with(|| json!([]));
    let arr = arr.as_array_mut().ok_or_else(|| AppError::Other("scopedRegistries is not an array".into()))?;
    let pos = arr.iter().position(|r| r.get("url").and_then(Value::as_str).is_some_and(|x| same_registry(x, &reg.url)));
    match pos {
        Some(i) => {
            let e = arr[i].as_object_mut().ok_or_else(|| AppError::Other("registry entry is not an object".into()))?;
            let mut cur: Vec<String> = e.get("scopes").and_then(Value::as_array).map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
            for s in scopes {
                if !cur.contains(&s) {
                    cur.push(s);
                }
            }
            e.insert("scopes".into(), json!(cur));
        }
        None => arr.push(json!({"name": reg.name.trim(), "url": reg.url.trim(), "scopes": scopes})),
    }
    Ok(())
}

pub fn remove_scoped_registry(project: &Path, name: &str) -> Result<()> {
    let mut m = read_manifest(project)?;
    let obj = m.as_object_mut().unwrap();
    let Some(arr) = obj.get_mut("scopedRegistries").and_then(Value::as_array_mut) else {
        return Err(AppError::NotFound(name.to_string()));
    };
    let before = arr.len();
    arr.retain(|r| r.get("name").and_then(Value::as_str) != Some(name));
    if arr.len() == before {
        return Err(AppError::NotFound(name.to_string()));
    }
    if arr.is_empty() {
        obj.shift_remove("scopedRegistries");
    }
    write_manifest(project, &m)
}

// ---------- registry client ----------

#[derive(Debug, Clone, Serialize)]
pub struct PackageInfo {
    pub name: String,
    pub display_name: Option<String>,
    pub description: Option<String>,
    pub latest: Option<String>,
    /// Newest first, as published (npm order is not semver; we sort numerically below).
    pub versions: Vec<String>,
    pub keywords: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SearchResult {
    /// false when the registry has no search endpoint (e.g. packages.unity.com).
    pub supported: bool,
    pub items: Vec<PackageInfo>,
}

/// Sort key of a semver-like version: numbers, then releases after their pre-releases.
/// One dot-separated pre-release identifier. Declaration order matters for the derived `Ord`:
/// numeric identifiers sort below alphanumeric ones (semver 2.0.0 §11).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum PreId {
    Num(u64),
    Text(String),
}

/// Sort key with semver precedence: build metadata (`+...`) is ignored, a release sorts above its
/// pre-releases, and pre-release identifiers compare numerically when they are digits
/// (`1.0.0-preview.9` < `1.0.0-preview.10`).
pub(crate) fn ver_key(v: &str) -> (Vec<u64>, bool, Vec<PreId>) {
    let v = v.trim().split_once('+').map_or(v.trim(), |(a, _)| a);
    let (core, pre) = v.split_once('-').map(|(a, b)| (a, Some(b))).unwrap_or((v, None));
    let nums = core.split('.').map(|p| p.parse().unwrap_or(0)).collect();
    let pre_ids = pre
        .unwrap_or("")
        .split('.')
        .filter(|p| !p.is_empty())
        .map(|p| match p.parse() {
            Ok(n) if p.bytes().all(|b| b.is_ascii_digit()) => PreId::Num(n),
            _ => PreId::Text(p.to_string()),
        })
        .collect();
    (nums, pre.is_none(), pre_ids)
}

fn registry_base(url: &str) -> Result<String> {
    let u = reqwest::Url::parse(url).map_err(|_| AppError::Other("bad_url".into()))?;
    let loopback = matches!(u.host_str(), Some("127.0.0.1") | Some("localhost"));
    if !u.username().is_empty() || u.password().is_some() {
        return Err(AppError::Other("bad_url".into())); // never send or echo credentials embedded in a URL
    }
    if u.scheme() != "https" && !(cfg!(test) && loopback) {
        return Err(AppError::Other("bad_url".into()));
    }
    Ok(url.trim_end_matches('/').to_string())
}

pub fn parse_packument(name: &str, v: &Value) -> PackageInfo {
    let latest_tag = v.pointer("/dist-tags/latest").and_then(Value::as_str).map(String::from);
    let mut versions: Vec<String> =
        v.get("versions").and_then(Value::as_object).map(|o| o.keys().cloned().collect()).unwrap_or_default();
    versions.sort_by_key(|s| std::cmp::Reverse(ver_key(s)));
    let latest = latest_tag.or_else(|| versions.first().cloned());
    let meta = latest.as_ref().and_then(|l| v.pointer(&format!("/versions/{}", l.replace('~', "~0").replace('/', "~1"))));
    let s = |k: &str| {
        meta.and_then(|m| m.get(k)).or_else(|| v.get(k)).and_then(Value::as_str).filter(|x| !x.is_empty()).map(String::from)
    };
    let keywords = meta.and_then(|m| m.get("keywords")).or_else(|| v.get("keywords")).and_then(Value::as_array).map(|a| a.iter().filter_map(|k| k.as_str().map(String::from)).collect()).unwrap_or_default();
    PackageInfo { name: name.to_string(), display_name: s("displayName"), description: s("description"), latest, versions, keywords }
}

/// Rich metadata for the detail view. Every field is optional: a registry that does not provide it yields
/// `None`, which the UI shows as "not available" instead of guessing.
#[derive(Debug, Clone, Default)]
pub struct Detail {
    pub info: Option<PackageInfo>,
    pub author: Option<String>,
    pub repository: Option<String>,
    pub homepage: Option<String>,
    pub license: Option<String>,
    pub keywords: Vec<String>,
    pub versions: Vec<VersionMeta>,
}

#[derive(Debug, Clone, Default)]
pub struct VersionMeta {
    pub version: String,
    pub unity: Option<String>,
    pub deps: Vec<(String, String)>,
    /// `vpmDependencies`: what VRChat's tool would install. Unity ignores it.
    pub vpm: Vec<(String, String)>,
}

fn pairs(version: Option<&Value>, key: &str) -> Vec<(String, String)> {
    version.and_then(|m| m.get(key)).and_then(Value::as_object).map(|o| o.iter().map(|(k, v)| (k.clone(), v.as_str().unwrap_or_default().to_string())).collect()).unwrap_or_default()
}

pub fn parse_detail(name: &str, v: &Value) -> Detail {
    let info = parse_packument(name, v);
    let meta = info.latest.as_ref().and_then(|l| v.pointer(&format!("/versions/{}", l.replace('~', "~0").replace('/', "~1"))));
    let pick = |k: &str| meta.and_then(|m| m.get(k)).or_else(|| v.get(k));
    let text = |k: &str| pick(k).and_then(Value::as_str).filter(|x| !x.is_empty()).map(String::from);
    let author = pick("author").and_then(|a| a.as_str().map(String::from).or_else(|| a.get("name").and_then(Value::as_str).map(String::from)));
    let repository = pick("repository").and_then(|r| r.as_str().map(String::from).or_else(|| r.get("url").and_then(Value::as_str).map(String::from)));
    let versions = info
        .versions
        .iter()
        .map(|ver| {
            let m = v.pointer(&format!("/versions/{}", ver.replace('~', "~0").replace('/', "~1")));
            VersionMeta {
                version: ver.clone(),
                unity: m.and_then(|m| m.get("unity")).and_then(Value::as_str).map(|u| match m.and_then(|m| m.get("unityRelease")).and_then(Value::as_str) { Some(r) => format!("{u}.{r}"), None => u.to_string() }),
                deps: pairs(m, "dependencies"),
                vpm: pairs(m, "vpmDependencies"),
            }
        })
        .collect();
    Detail {
        info: Some(info),
        author,
        repository,
        homepage: text("homepage"),
        license: text("license"),
        keywords: pick("keywords").and_then(Value::as_array).map(|a| a.iter().filter_map(|k| k.as_str().map(String::from)).collect()).unwrap_or_default(),
        versions,
    }
}

pub async fn lookup_detail(client: &reqwest::Client, registry: &str, name: &str, auth: Option<&str>) -> Result<Detail> {
    if !valid_package_name(name) {
        return Err(AppError::Other("bad_package_name".into()));
    }
    let base = registry_base(registry)?;
    let r = check_auth(with_auth(client.get(format!("{base}/{name}")).header("Accept", "application/json"), auth).send().await?)?;
    if r.status() == reqwest::StatusCode::NOT_FOUND {
        return Err(AppError::NotFound(name.to_string()));
    }
    let v: Value = r.error_for_status()?.json().await?;
    Ok(parse_detail(name, &v))
}

fn with_auth(rb: reqwest::RequestBuilder, auth: Option<&str>) -> reqwest::RequestBuilder {
    match auth {
        Some(a) => rb.header(reqwest::header::AUTHORIZATION, a),
        None => rb,
    }
}

fn check_auth(r: reqwest::Response) -> Result<reqwest::Response> {
    if matches!(r.status().as_u16(), 401 | 403) {
        return Err(AppError::Other("auth_required".into()));
    }
    Ok(r)
}

pub async fn lookup(client: &reqwest::Client, registry: &str, name: &str, auth: Option<&str>) -> Result<PackageInfo> {
    if !valid_package_name(name) {
        return Err(AppError::Other("bad_package_name".into()));
    }
    let base = registry_base(registry)?;
    let r = check_auth(with_auth(client.get(format!("{base}/{name}")).header("Accept", "application/json"), auth).send().await?)?;
    if r.status() == reqwest::StatusCode::NOT_FOUND {
        return Err(AppError::NotFound(name.to_string()));
    }
    let v: Value = r.error_for_status()?.json().await?;
    Ok(parse_packument(name, &v))
}

pub async fn search(client: &reqwest::Client, registry: &str, text: &str, auth: Option<&str>) -> Result<SearchResult> {
    let base = registry_base(registry)?;
    let r = check_auth(with_auth(client.get(format!("{base}/-/v1/search")).query(&[("text", text), ("size", "40")]), auth).send().await?)?;
    if matches!(r.status().as_u16(), 404 | 405 | 501) {
        return Ok(SearchResult { supported: false, items: vec![] });
    }
    let v: Value = r.error_for_status()?.json().await?;
    let items = v
        .get("objects")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|o| o.get("package"))
                .filter_map(|p| {
                    let name = p.get("name")?.as_str()?.to_string();
                    let ver = p.get("version").and_then(Value::as_str).map(String::from);
                    Some(PackageInfo {
                        name,
                        display_name: p.get("displayName").and_then(Value::as_str).map(String::from),
                        description: p.get("description").and_then(Value::as_str).map(String::from),
                        versions: ver.iter().cloned().collect(),
                        keywords: p.get("keywords").and_then(Value::as_array).map(|a| a.iter().filter_map(|k| k.as_str().map(String::from)).collect()).unwrap_or_default(),
                        latest: ver,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(SearchResult { supported: true, items })
}


// ---------- manifest snapshots (cheap undo for package changes) ----------

#[derive(Debug, Clone, Serialize)]
pub struct Snapshot {
    pub file: String,
    pub created_at: i64,
    pub dependencies: usize,
}

fn snap_dir(root: &Path, project_id: &str) -> PathBuf {
    root.join("manifest-snapshots").join(project_id.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect::<String>())
}

/// Save the current manifest.json before a change. Keeps the newest `keep` snapshots.
pub fn snapshot(project: &Path, root: &Path, project_id: &str, now: i64, keep: usize) -> Result<()> {
    let src = manifest_path(project);
    if !src.is_file() {
        return Ok(());
    }
    let dir = snap_dir(root, project_id);
    std::fs::create_dir_all(&dir)?;
    let ts = crate::backup::fmt_ts(now);
    let mut n = 0;
    let mut name = format!("{ts}-{n:02}.json");
    while dir.join(&name).exists() {
        n += 1;
        name = format!("{ts}-{n:02}.json");
    }
    atomic_write(&dir.join(name), &std::fs::read(&src)?)?;
    let mut all = list_snapshot_files(&dir);
    all.sort();
    while all.len() > keep.max(1) {
        let _ = std::fs::remove_file(dir.join(all.remove(0)));
    }
    Ok(())
}

fn list_snapshot_files(dir: &Path) -> Vec<String> {
    std::fs::read_dir(dir)
        .map(|d| d.flatten().filter_map(|e| e.file_name().into_string().ok()).filter(|n| n.ends_with(".json")).collect())
        .unwrap_or_default()
}

/// Newest first.
pub fn list_snapshots(root: &Path, project_id: &str) -> Vec<Snapshot> {
    let dir = snap_dir(root, project_id);
    let mut v: Vec<Snapshot> = list_snapshot_files(&dir)
        .into_iter()
        .map(|file| {
            let p = dir.join(&file);
            let created_at = std::fs::metadata(&p).and_then(|m| m.modified()).ok().and_then(crate::projects::unix_secs).unwrap_or(0);
            let dependencies = std::fs::read_to_string(&p).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()).map(|m| view(&m).dependencies.len()).unwrap_or(0);
            Snapshot { file, created_at, dependencies }
        })
        .collect();
    v.sort_by(|a, b| b.file.cmp(&a.file));
    v
}

/// Restore a snapshot as manifest.json (after snapshotting the current one, so a restore is undoable too).
/// `file` must be a plain snapshot file name. The lock file is Unity's and is left alone.
pub fn restore_snapshot(project: &Path, root: &Path, project_id: &str, file: &str, now: i64, keep: usize) -> Result<()> {
    if file.contains(['/', '\\', ':']) || !file.ends_with(".json") {
        return Err(AppError::UnsafePath(file.to_string()));
    }
    let src = snap_dir(root, project_id).join(file);
    let text = std::fs::read_to_string(&src).map_err(|_| AppError::NotFound(file.to_string()))?;
    serde_json::from_str::<Value>(&text)?; // must still be valid JSON
    snapshot(project, root, project_id, now, keep)?;
    atomic_write(&manifest_path(project), text.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn proj(manifest: &str) -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join("Packages")).unwrap();
        std::fs::write(manifest_path(d.path()), manifest).unwrap();
        d
    }
    const M: &str = r#"{
  "zeta": {"keep": [1, 2]},
  "dependencies": {
    "com.unity.ugui": "2.0.0",
    "com.unity.modules.ai": "1.0.0",
    "com.x.git": "https://github.com/x/y.git?path=/p#v1"
  },
  "scopedRegistries": [
    {"name": "OpenUPM", "url": "https://package.openupm.com", "scopes": ["com.a"], "extra": true}
  ],
  "testables": ["com.a"]
}"#;

    #[test]
    fn classify_and_view() {
        let v = view(&serde_json::from_str(M).unwrap());
        let src: Vec<_> = v.dependencies.iter().map(|d| d.source.as_str()).collect();
        assert_eq!(src, ["registry", "builtin", "git"]);
        assert_eq!(v.scoped_registries[0].scopes, ["com.a"]);
    }

    #[test]
    fn removing_the_last_registry_drops_the_list() {
        let d = proj(M);
        remove_scoped_registry(d.path(), "OpenUPM").unwrap();
        assert!(read_manifest(d.path()).unwrap().get("scopedRegistries").is_none());
        assert!(matches!(remove_scoped_registry(d.path(), "OpenUPM"), Err(AppError::NotFound(_))));
    }

    #[test]
    fn packument_parse_sorts_numerically() {
        let v = json!({"dist-tags":{"latest":"1.10.0"},"versions":{"1.2.0":{},"1.10.0":{"displayName":"Pkg","description":"d"},"1.9.0":{},"2.0.0-pre.1":{}}});
        let p = parse_packument("com.a.b", &v);
        assert_eq!(p.versions, ["2.0.0-pre.1", "1.10.0", "1.9.0", "1.2.0"]);
        assert_eq!(p.latest.as_deref(), Some("1.10.0"));
        assert_eq!(p.display_name.as_deref(), Some("Pkg"));
    }

    #[test]
    fn snapshots_roundtrip_prune_and_reject_bad_names() {
        let d = proj(M);
        let root = tempfile::tempdir().unwrap();
        snapshot(d.path(), root.path(), "id-1", 1_000, 2).unwrap();
        std::fs::write(manifest_path(d.path()), r#"{"dependencies":{"com.b.pkg":"1.0.0"}}"#).unwrap();
        snapshot(d.path(), root.path(), "id-1", 1_000, 2).unwrap(); // same second -> distinct name
        snapshot(d.path(), root.path(), "id-1", 2_000, 2).unwrap();
        let l = list_snapshots(root.path(), "id-1");
        assert_eq!(l.len(), 2); // pruned to newest 2
        let oldest = l.last().unwrap().file.clone();
        restore_snapshot(d.path(), root.path(), "id-1", &oldest, 3_000, 5).unwrap();
        assert!(read_manifest(d.path()).unwrap()["dependencies"].get("com.b.pkg").is_some());
        assert!(restore_snapshot(d.path(), root.path(), "id-1", "../x.json", 3_000, 5).is_err());
    }

    #[tokio::test]
    async fn registry_requests_send_stored_auth_and_map_401() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move {
            loop {
                let (mut c, _) = l.accept().await.unwrap();
                let mut buf = vec![0u8; 4096];
                let n = c.read(&mut buf).await.unwrap();
                let req = String::from_utf8_lossy(&buf[..n]).to_ascii_lowercase();
                let body = r#"{"name":"com.x.y","dist-tags":{"latest":"1.0.0"},"versions":{"1.0.0":{}}}"#;
                let resp = if req.contains("authorization: bearer s3cret") {
                    format!("HTTP/1.1 200 OK
Content-Type: application/json
Content-Length: {}
Connection: close

{}", body.len(), body)
                } else {
                    "HTTP/1.1 401 Unauthorized
Content-Length: 0
Connection: close

".to_string()
                };
                c.write_all(resp.as_bytes()).await.unwrap();
            }
        });
        let url = format!("http://127.0.0.1:{port}");
        let c = reqwest::Client::new();
        let e = lookup(&c, &url, "com.x.y", None).await.unwrap_err();
        assert!(matches!(&e, AppError::Other(m) if m == "auth_required"));
        let info = lookup(&c, &url, "com.x.y", Some("Bearer s3cret")).await.unwrap();
        assert_eq!(info.latest.as_deref(), Some("1.0.0"));
    }
}

/// Registry failure modes against a local mock server (MOCK: no real registry involved).
#[cfg(test)]
mod http_cases {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    /// Serve `n` connections, each answered with the raw `response` (None = accept and hang up).
    fn serve(response: Option<&'static str>, n: usize) -> String {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://127.0.0.1:{}", l.local_addr().unwrap().port());
        std::thread::spawn(move || {
            for _ in 0..n {
                let Ok((mut c, _)) = l.accept() else { return };
                let mut buf = [0u8; 2048];
                let _ = c.read(&mut buf);
                if let Some(r) = response {
                    let _ = c.write_all(r.as_bytes());
                }
            }
        });
        url
    }

    fn client() -> reqwest::Client {
        reqwest::Client::builder().timeout(std::time::Duration::from_secs(3)).build().unwrap()
    }

    fn run<T>(f: impl std::future::Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(f)
    }

    fn resp(status: &str, body: &str) -> &'static str {
        Box::leak(format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{body}", body.len()).into_boxed_str())
    }

    #[test]
    fn every_failure_status_is_an_error_not_a_panic_and_never_leaks_the_token() {
        let secret = "Bearer s3cr3t-token-value";
        for (status, expect) in [("401 Unauthorized", "auth_required"), ("403 Forbidden", "auth_required"), ("404 Not Found", "not found"), ("429 Too Many Requests", "http"), ("500 Internal Server Error", "http"), ("503 Service Unavailable", "http")] {
            let url = serve(Some(resp(status, "{}")), 1);
            let e = run(lookup(&client(), &url, "com.example.pkg", Some(secret))).unwrap_err();
            let shown = e.to_string();
            assert!(!shown.contains("s3cr3t"), "{status}: token leaked: {shown}");
            assert!(shown.to_lowercase().contains(expect) || e.code() == "http", "{status}: unexpected error {shown}");
        }
    }

    #[test]
    fn malformed_truncated_and_dropped_responses_error_out() {
        for body in ["{not json", "", "<html>gateway</html>", "[1,2,3]"] {
            let url = serve(Some(resp("200 OK", body)), 1);
            // valid JSON of the wrong shape must still yield an (empty) result without panicking
            let r = run(lookup(&client(), &url, "com.example.pkg", None));
            if let Ok(info) = r {
                assert!(info.versions.is_empty(), "wrong-shaped JSON produced versions: {body}");
            }
        }
        // connection closed before any byte
        let url = serve(None, 1);
        assert!(run(lookup(&client(), &url, "com.example.pkg", None)).is_err());
        // body cut short (Content-Length larger than what is sent) = disconnect mid-download
        let url = serve(Some("HTTP/1.1 200 OK\r\nContent-Length: 5000\r\nConnection: close\r\n\r\n{\"versions\":{\"1.0"), 1);
        assert!(run(lookup(&client(), &url, "com.example.pkg", None)).is_err());
    }

    #[test]
    fn slow_registry_times_out_in_time() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://127.0.0.1:{}", l.local_addr().unwrap().port());
        std::thread::spawn(move || {
            let held = l.accept(); // never answer
            std::thread::sleep(std::time::Duration::from_secs(6));
            drop(held);
        });
        let c = reqwest::Client::builder().timeout(std::time::Duration::from_secs(1)).build().unwrap();
        let t = std::time::Instant::now();
        assert!(run(lookup(&c, &url, "com.example.pkg", None)).is_err());
        assert!(t.elapsed() < std::time::Duration::from_secs(4));
    }

    /// Header-checking mock: replies 200 only when `Authorization: Bearer good` is present, else 401. Records every request head.
    fn auth_server(seen: std::sync::Arc<std::sync::Mutex<Vec<String>>>, n: usize) -> String {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://127.0.0.1:{}", l.local_addr().unwrap().port());
        std::thread::spawn(move || {
            for _ in 0..n {
                let Ok((mut c, _)) = l.accept() else { return };
                let mut buf = [0u8; 4096];
                let k = c.read(&mut buf).unwrap_or(0);
                let head = String::from_utf8_lossy(&buf[..k]).to_string();
                let ok = head.to_ascii_lowercase().contains("authorization: bearer good");
                seen.lock().unwrap().push(head);
                let body = r#"{"name":"com.example.pkg","dist-tags":{"latest":"1.2.0"},"versions":{"1.0.0":{},"1.2.0":{}}}"#;
                let r = if ok { resp("200 OK", body) } else { resp("401 Unauthorized", "{}") };
                let _ = c.write_all(r.as_bytes());
            }
        });
        url
    }

    #[test]
    fn authenticated_registry_needs_the_header_and_never_forwards_it_to_another_host() {
        // 1. without credentials -> auth_required; with the right ones -> versions
        let seen = std::sync::Arc::new(std::sync::Mutex::new(vec![]));
        let url = auth_server(seen.clone(), 2);
        let e = run(lookup(&client(), &url, "com.example.pkg", None)).unwrap_err();
        assert!(e.to_string().contains("auth_required"), "{e}");
        let info = run(lookup(&client(), &url, "com.example.pkg", Some("Bearer good"))).unwrap();
        assert_eq!(info.latest.as_deref(), Some("1.2.0"));
        assert_eq!(info.versions.len(), 2);
        // wrong token is rejected too
        let url2 = auth_server(std::sync::Arc::new(std::sync::Mutex::new(vec![])), 1);
        assert!(run(lookup(&client(), &url2, "com.example.pkg", Some("Bearer bad"))).is_err());

        // 2. a redirect to a different origin must not carry the token along
        let other_seen = std::sync::Arc::new(std::sync::Mutex::new(vec![]));
        let other = auth_server(other_seen.clone(), 1);
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let redirecting = format!("http://127.0.0.1:{}", l.local_addr().unwrap().port());
        let target = format!("{other}/com.example.pkg");
        std::thread::spawn(move || {
            let (mut c, _) = l.accept().unwrap();
            let mut buf = [0u8; 4096];
            let _ = c.read(&mut buf);
            let _ = c.write_all(format!("HTTP/1.1 302 Found
Location: {target}
Content-Length: 0
Connection: close

").as_bytes());
        });
        let r = run(lookup(&client(), &redirecting, "com.example.pkg", Some("Bearer good")));
        assert!(r.is_err(), "the redirected host must not accept a token that was not forwarded");
        let heads = other_seen.lock().unwrap();
        assert!(heads.iter().all(|h| !h.to_ascii_lowercase().contains("authorization")), "token leaked to another origin: {heads:?}");
    }

    #[test]
    fn registry_urls_with_embedded_credentials_are_refused() {
        let mut m = serde_json::json!({});
        let bad = Scoped { name: "x".into(), url: "https://user:hunter2@example.com".into(), scopes: vec!["com.a".into()] };
        assert!(merge_scoped(&mut m, &bad).is_err(), "userinfo in a registry URL ends up in manifest.json, logs and error messages");
    }
}

#[cfg(test)]
mod version_order {
    use super::ver_key;

    #[test]
    fn follows_semver_precedence() {
        let ordered = [
            "1.0.0-alpha", "1.0.0-alpha.1", "1.0.0-alpha.beta", "1.0.0-beta", "1.0.0-beta.2", "1.0.0-beta.11",
            "1.0.0-rc.1", "1.0.0", "1.0.1-preview.9", "1.0.1-preview.10", "1.0.1", "1.10.0",
        ];
        for w in ordered.windows(2) {
            assert!(ver_key(w[0]) < ver_key(w[1]), "{} < {}", w[0], w[1]);
        }
        assert_eq!(ver_key("2.1.0+build.5"), ver_key("2.1.0"));
        assert!(ver_key("2.1.0-pre+x") < ver_key("2.1.0"));
    }
}

#[cfg(test)]
mod line_endings {
    use super::{manifest_path, write_manifest};

    #[test]
    fn manifest_keeps_its_line_endings() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join("Packages")).unwrap();
        let v = serde_json::json!({ "dependencies": { "a": "1.0.0" } });
        for (before, crlf) in [("{\r\n}\r\n", true), ("{\n}\n", false)] {
            std::fs::write(manifest_path(d.path()), before).unwrap();
            write_manifest(d.path(), &v).unwrap();
            let after = std::fs::read_to_string(manifest_path(d.path())).unwrap();
            let lines = after.matches('\n').count();
            assert_eq!(after.matches("\r\n").count(), if crlf { lines } else { 0 }, "{after:?}");
        }
    }
}
