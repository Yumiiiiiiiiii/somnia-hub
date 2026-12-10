//! Project backups: zip with exclusions (Library/Temp/Logs/obj, .git, symlinks), embedded manifest,
//! CRC verification, restore through the safe extractor, retention pruning.
use crate::error::{AppError, Result};
use crate::security::{self, ExtractLimits};
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use tokio_util::sync::CancellationToken;

pub const MANIFEST_NAME: &str = ".somnia-backup.json";

#[derive(Debug, Clone)]
pub struct BackupOptions {
    pub exclude_library: bool,
    pub include_git: bool,
}
impl Default for BackupOptions {
    fn default() -> Self {
        Self { exclude_library: true, include_git: false }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BackupManifest {
    pub format: u32,
    pub project_name: String,
    pub source_path: String,
    pub created_at: i64,
    pub unity_version: Option<String>,
    pub file_count: u64,
    pub source_bytes: u64,
    pub excluded: Vec<String>,
    pub skipped_symlinks: u64,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct BackupInfo {
    pub path: PathBuf,
    pub file_name: String,
    pub zip_bytes: u64,
    pub manifest: Option<BackupManifest>,
}

/// `20261208-183015` (UTC) from unix seconds, without a date crate.
pub fn fmt_ts(secs: i64) -> String {
    let days = secs.div_euclid(86400);
    let rem = secs.rem_euclid(86400);
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}{m:02}{d:02}-{:02}{:02}{:02}", rem / 3600, rem % 3600 / 60, rem % 60)
}

fn sanitize(name: &str) -> String {
    let s: String = name.chars().map(|c| if c.is_alphanumeric() || matches!(c, '-' | '_' | '.') { c } else { '_' }).collect();
    if s.is_empty() { "project".into() } else { s }
}

/// Short, filename-safe key for a project id. It goes into backup file names so retention never
/// touches another project's backups, even one with the same (or a renamed) display name.
pub fn project_key(project_id: &str) -> String {
    let k: String = project_id.chars().filter(|c| c.is_ascii_alphanumeric()).take(8).collect::<String>().to_ascii_lowercase();
    if k.is_empty() { "project".into() } else { k }
}

/// `<name>-<project key>-<timestamp>.zip`
pub fn backup_file_name(project_name: &str, project_key: &str, now: i64) -> String {
    format!("{}-{}-{}.zip", sanitize(project_name), project_key, fmt_ts(now))
}

struct Entry {
    abs: PathBuf,
    rel: String,
    size: u64,
    is_dir: bool,
}

fn collect(project: &Path, opts: &BackupOptions, excluded: &mut Vec<String>, symlinks: &mut u64) -> Result<Vec<Entry>> {
    let mut out = vec![];
    let walker = walkdir::WalkDir::new(project).follow_links(false).min_depth(1).into_iter().filter_entry(|e| {
        let name = e.file_name().to_string_lossy();
        if e.file_type().is_dir() {
            if e.depth() == 1 {
                let n = name.to_ascii_lowercase();
                if matches!(n.as_str(), "temp" | "logs" | "obj") || (n == "library" && opts.exclude_library) {
                    return false;
                }
            }
            if name == ".git" && !opts.include_git {
                return false;
            }
        }
        true
    });
    for e in walker {
        let e = e.map_err(|e| AppError::Other(format!("walk: {e}")))?;
        let rel = e.path().strip_prefix(project).unwrap().to_string_lossy().replace('\\', "/");
        if e.path_is_symlink() {
            *symlinks += 1;
            continue;
        }
        let is_dir = e.file_type().is_dir();
        out.push(Entry { abs: e.path().to_path_buf(), rel, size: if is_dir { 0 } else { e.metadata().map(|m| m.len()).unwrap_or(0) }, is_dir });
    }
    for (n, on) in [("Temp", true), ("Logs", true), ("obj", true), ("Library", opts.exclude_library), (".git", !opts.include_git)] {
        if on {
            excluded.push(n.to_string());
        }
    }
    Ok(out)
}

pub struct CreateArgs<'a> {
    pub project: &'a Path,
    pub project_name: &'a str,
    /// From `project_key(project id)`.
    pub project_key: &'a str,
    pub dest_dir: &'a Path,
    pub opts: BackupOptions,
    pub reason: &'a str,
    pub unity_version: Option<String>,
    pub now: i64,
}

/// Create a backup zip in `dest_dir`; returns its path. Atomic (`.part` -> rename); partial output removed on error/cancel.
pub fn create_backup(a: &CreateArgs, cancel: &CancellationToken, mut on_progress: impl FnMut(u64, u64)) -> Result<BackupInfo> {
    if !a.project.is_dir() {
        return Err(AppError::NotFound(a.project.to_string_lossy().into()));
    }
    std::fs::create_dir_all(a.dest_dir)?;
    let dest_canon = dunce::canonicalize(a.dest_dir)?;
    let proj_canon = dunce::canonicalize(a.project)?;
    if dest_canon.starts_with(&proj_canon) {
        return Err(AppError::Conflict("backup_inside_project".into()));
    }
    let (mut excluded, mut symlinks) = (vec![], 0u64);
    let entries = collect(a.project, &a.opts, &mut excluded, &mut symlinks)?;
    let total: u64 = entries.iter().map(|e| e.size).sum();
    let final_path = a.dest_dir.join(backup_file_name(a.project_name, a.project_key, a.now));
    let part = final_path.with_extension("zip.part");
    let res = (|| -> Result<u64> {
        let f = std::io::BufWriter::new(std::fs::File::create(&part)?);
        let mut w = zip::ZipWriter::new(f);
        let o = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated).compression_level(Some(3)).large_file(true);
        let (mut done, mut files) = (0u64, 0u64);
        let mut buf = vec![0u8; 256 * 1024];
        for e in &entries {
            if cancel.is_cancelled() {
                return Err(AppError::Cancelled);
            }
            if e.is_dir {
                w.add_directory(format!("{}/", e.rel), o)?;
                continue;
            }
            w.start_file(&e.rel, o)?;
            let mut src = std::fs::File::open(&e.abs)?;
            loop {
                let n = src.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                w.write_all(&buf[..n])?;
                done += n as u64;
                on_progress(done, total);
                if cancel.is_cancelled() {
                    return Err(AppError::Cancelled);
                }
            }
            files += 1;
        }
        let m = BackupManifest {
            format: 1, project_name: a.project_name.to_string(), source_path: a.project.to_string_lossy().into(), created_at: a.now,
            unity_version: a.unity_version.clone(), file_count: files, source_bytes: done, excluded: excluded.clone(), skipped_symlinks: symlinks, reason: a.reason.to_string(),
        };
        w.start_file(MANIFEST_NAME, o)?;
        w.write_all(serde_json::to_string_pretty(&m)?.as_bytes())?;
        w.finish()?.flush()?;
        Ok(files)
    })();
    match res {
        Ok(_) => {
            std::fs::rename(&part, &final_path)?;
            read_info(&final_path)
        }
        Err(e) => {
            let _ = std::fs::remove_file(&part);
            Err(e)
        }
    }
}

pub fn read_manifest(zip_path: &Path) -> Result<BackupManifest> {
    let mut z = zip::ZipArchive::new(std::io::BufReader::new(std::fs::File::open(zip_path)?))?;
    let mut f = z.by_name(MANIFEST_NAME).map_err(|_| AppError::Integrity("backup manifest missing".into()))?;
    let mut s = String::new();
    f.read_to_string(&mut s)?;
    Ok(serde_json::from_str(&s)?)
}

pub fn read_info(path: &Path) -> Result<BackupInfo> {
    Ok(BackupInfo {
        path: path.to_path_buf(),
        file_name: path.file_name().map(|n| n.to_string_lossy().into()).unwrap_or_default(),
        zip_bytes: std::fs::metadata(path)?.len(),
        manifest: read_manifest(path).ok(),
    })
}

pub fn list_backups(dir: &Path) -> Vec<BackupInfo> {
    let Ok(rd) = std::fs::read_dir(dir) else { return vec![] };
    let mut v: Vec<BackupInfo> = rd.flatten().filter(|e| e.path().extension().is_some_and(|x| x == "zip")).filter_map(|e| read_info(&e.path()).ok()).filter(|b| b.manifest.is_some()).collect();
    v.sort_by(|a, b| b.manifest.as_ref().map(|m| m.created_at).cmp(&a.manifest.as_ref().map(|m| m.created_at)));
    v
}

/// Read every entry (CRC is checked by the zip reader) and compare the file count with the manifest.
pub fn verify_backup(zip_path: &Path, cancel: &CancellationToken) -> Result<BackupManifest> {
    let m = read_manifest(zip_path)?;
    let mut z = zip::ZipArchive::new(std::io::BufReader::new(std::fs::File::open(zip_path)?))?;
    let mut files = 0u64;
    for i in 0..z.len() {
        if cancel.is_cancelled() {
            return Err(AppError::Cancelled);
        }
        let mut f = z.by_index(i)?;
        let name = f.name().to_string();
        std::io::copy(&mut f, &mut std::io::sink()).map_err(|e| AppError::Integrity(format!("{name}: {e}")))?;
        if !f.is_dir() && name != MANIFEST_NAME {
            files += 1;
        }
    }
    if files != m.file_count {
        return Err(AppError::Integrity(format!("file count {files} != manifest {}", m.file_count)));
    }
    Ok(m)
}

/// Extraction limits for restoring one of our own backups. The defaults are sized for downloaded archives
/// (8 GB, 200k entries); a project can be larger, and a backup that was created must also restore.
/// The caps grow with what the backup's manifest says it holds; the per-entry size and ratio checks stay.
fn restore_limits(m: &BackupManifest) -> ExtractLimits {
    let d = ExtractLimits::default();
    ExtractLimits {
        max_total_bytes: d.max_total_bytes.max(m.source_bytes.saturating_add(64 * 1024 * 1024)),
        // directories are entries too; a project rarely has more folders than files
        max_entries: d.max_entries.max((m.file_count as usize).saturating_mul(2).saturating_add(1024)),
        literal_names: true,
        ..d
    }
}

/// Restore into `dest` (must not exist or be empty) via the safe extractor; the manifest is not written into the project.
pub fn restore_backup(zip_path: &Path, dest: &Path, cancel: &CancellationToken, on_progress: impl FnMut(u64, u64)) -> Result<()> {
    if dest.exists() && std::fs::read_dir(dest).map(|mut d| d.next().is_some()).unwrap_or(true) {
        return Err(AppError::Conflict("destination_not_empty".into()));
    }
    let m = read_manifest(zip_path)?;
    let r = security::safe_extract(zip_path, dest, false, &restore_limits(&m), cancel, on_progress);
    if r.is_err() {
        let _ = std::fs::remove_dir_all(dest);
    }
    r?;
    let _ = std::fs::remove_file(dest.join(MANIFEST_NAME));
    Ok(())
}

/// Timestamp part of `<anything>-<project_key>-<YYYYMMDD-HHMMSS>.zip`, if the name has that shape.
fn backup_ts<'n>(file_name: &'n str, project_key: &str) -> Option<&'n str> {
    let stem = file_name.strip_suffix(".zip")?;
    let (rest, ts) = stem.split_at_checked(stem.len().checked_sub(15)?)?;
    let ok = ts.as_bytes()[8] == b'-' && ts.bytes().enumerate().all(|(i, c)| i == 8 || c.is_ascii_digit());
    (ok && rest.strip_suffix('-')?.ends_with(&format!("-{project_key}"))).then_some(ts)
}

/// Keep the newest `keep` backups of the project with `project_key`, delete older ones.
/// Matches on the key, not the display name: projects that share a name never prune each other's
/// backups, and a renamed project still prunes its earlier ones. Older files without a key are left alone.
pub fn prune(dir: &Path, project_key: &str, keep: usize) -> Result<Vec<PathBuf>> {
    let mut mine: Vec<(String, PathBuf)> = std::fs::read_dir(dir)?
        .flatten()
        .map(|e| e.path())
        .filter_map(|p| {
            let n = p.file_name()?.to_string_lossy().to_string();
            Some((backup_ts(&n, project_key)?.to_string(), p))
        })
        .collect();
    mine.sort(); // by timestamp: chronological even when the display name changed
    let mut mine: Vec<PathBuf> = mine.into_iter().map(|(_, p)| p).collect();
    let remove = mine.len().saturating_sub(keep);
    let gone: Vec<PathBuf> = mine.drain(..remove).collect();
    for p in &gone {
        std::fs::remove_file(p)?;
    }
    Ok(gone)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk(root: &Path) {
        for (p, c) in [
            ("Assets/a.txt", "A"), ("Assets/sub/b.bin", "BBBB"), ("Assets/a.txt.meta", "m"), ("ProjectSettings/ProjectVersion.txt", "m_EditorVersion: 6000.3.28f1\n"),
            ("Packages/manifest.json", "{}"), ("Library/cache.bin", "XXXXXXXX"), ("Temp/UnityLockfile", ""), ("Logs/x.log", "l"), ("obj/o", "o"), (".git/HEAD", "ref"), ("Assets/.git/x", "g"),
        ] {
            let f = root.join(p);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, c).unwrap();
        }
        std::fs::create_dir_all(root.join("Assets/EmptyDir")).unwrap();
    }
    fn args<'a>(p: &'a Path, d: &'a Path) -> CreateArgs<'a> {
        CreateArgs { project: p, project_name: "My Proj", project_key: "abcd1234", dest_dir: d, opts: BackupOptions::default(), reason: "manual", unity_version: Some("6000.3.28f1".into()), now: 1_796_725_815 }
    }

    #[test]
    fn restores_files_named_like_windows_devices() {
        let t = tempfile::tempdir().unwrap();
        let (proj, bk, out) = (t.path().join("p"), t.path().join("bk"), t.path().join("out"));
        std::fs::create_dir_all(&proj).unwrap();
        let verbatim = std::fs::canonicalize(&proj).unwrap();
        let names = ["aux.png", "con.mat", "COM1.cs", "nul.txt", "lpt1"];
        std::fs::create_dir_all(verbatim.join("Assets").join("prn")).unwrap();
        for n in names {
            std::fs::write(verbatim.join("Assets").join("prn").join(n), n).unwrap();
        }
        let c = CancellationToken::new();
        let zip = create_backup(&args(&proj, &bk), &c, |_, _| {}).unwrap().path;
        restore_backup(&zip, &out, &c, |_, _| {}).unwrap();
        let restored = std::fs::canonicalize(&out).unwrap().join("Assets").join("prn");
        for n in names {
            assert_eq!(std::fs::read_to_string(restored.join(n)).unwrap(), n);
        }
    }

    #[test]
    fn restore_limits_grow_with_the_backup() {
        let mut m = BackupManifest {
            format: 1, project_name: "p".into(), source_path: "x".into(), created_at: 0, unity_version: None,
            file_count: 10, source_bytes: 10, excluded: vec![], skipped_symlinks: 0, reason: "manual".into(),
        };
        let d = ExtractLimits::default();
        let small = restore_limits(&m);
        assert_eq!((small.max_total_bytes, small.max_entries), (d.max_total_bytes, d.max_entries));
        m.source_bytes = 20 * 1024 * 1024 * 1024;
        m.file_count = 350_000;
        let big = restore_limits(&m);
        assert!(big.max_total_bytes > m.source_bytes && big.max_entries > 350_000);
        assert_eq!(big.max_ratio, d.max_ratio);
    }

    #[test]
    fn timestamp_format() {
        assert_eq!(fmt_ts(0), "19700101-000000");
        assert_eq!(fmt_ts(1_796_725_815), "20261208-103015");
        assert_eq!(fmt_ts(951_782_400), "20000229-000000"); // leap day
        assert_eq!(backup_file_name("a/b c", "k1", 0), "a_b_c-k1-19700101-000000.zip");
        assert_eq!(project_key("1F3A-9b2c-4d5e"), "1f3a9b2c");
    }

    #[test]
    fn roundtrip_excludes_verifies_restores() {
        let t = tempfile::tempdir().unwrap();
        let (p, d) = (t.path().join("proj"), t.path().join("bk"));
        mk(&p);
        let info = create_backup(&args(&p, &d), &CancellationToken::new(), |_, _| {}).unwrap();
        let m = info.manifest.clone().unwrap();
        assert_eq!(m.file_count, 5, "Assets/a.txt, b.bin, a.txt.meta, ProjectVersion.txt, manifest.json");
        assert!(m.excluded.contains(&"Library".to_string()));
        assert_eq!(verify_backup(&info.path, &CancellationToken::new()).unwrap().file_count, 5);
        let out = t.path().join("restored");
        restore_backup(&info.path, &out, &CancellationToken::new(), |_, _| {}).unwrap();
        assert_eq!(std::fs::read_to_string(out.join("Assets/sub/b.bin")).unwrap(), "BBBB");
        assert!(out.join("Assets/EmptyDir").is_dir(), "empty dirs restored");
        for gone in ["Library", "Temp", "Logs", "obj", ".git", "Assets/.git", MANIFEST_NAME] {
            assert!(!out.join(gone).exists(), "{gone} must not be restored");
        }
        assert!(matches!(restore_backup(&info.path, &out, &CancellationToken::new(), |_, _| {}), Err(AppError::Conflict(_))), "non-empty destination refused");
        assert_eq!(list_backups(&d).len(), 1);
    }

    #[test]
    fn include_library_and_refuses_inside_project() {
        let t = tempfile::tempdir().unwrap();
        let (p, d) = (t.path().join("proj"), t.path().join("bk"));
        mk(&p);
        let mut a = args(&p, &d);
        a.opts.exclude_library = false;
        let info = create_backup(&a, &CancellationToken::new(), |_, _| {}).unwrap();
        assert_eq!(info.manifest.unwrap().file_count, 6);
        let inside = p.join("Backups");
        assert!(matches!(create_backup(&args(&p, &inside), &CancellationToken::new(), |_, _| {}), Err(AppError::Conflict(_))));
    }

    #[test]
    fn corruption_and_cancel_are_detected() {
        let t = tempfile::tempdir().unwrap();
        let (p, d) = (t.path().join("proj"), t.path().join("bk"));
        mk(&p);
        let mut x: u32 = 12345; // incompressible pseudo-random data so the zip is dominated by file bytes
        let noise: Vec<u8> = (0..200_000).map(|_| { x = x.wrapping_mul(1664525).wrapping_add(1013904223); (x >> 24) as u8 }).collect();
        std::fs::write(p.join("Assets/big.bin"), noise).unwrap();
        let info = create_backup(&args(&p, &d), &CancellationToken::new(), |_, _| {}).unwrap();
        let mut bytes = std::fs::read(&info.path).unwrap();
        let mid = bytes.len() / 3;
        bytes[mid] ^= 0xFF;
        let bad = d.join("bad.zip");
        std::fs::write(&bad, bytes).unwrap();
        assert!(verify_backup(&bad, &CancellationToken::new()).is_err(), "flipped byte must fail verification");
        let c = CancellationToken::new();
        c.cancel();
        let mut a = args(&p, &d);
        a.now += 100;
        assert!(matches!(create_backup(&a, &c, |_, _| {}), Err(AppError::Cancelled)));
        assert!(std::fs::read_dir(&d).unwrap().all(|e| !e.unwrap().file_name().to_string_lossy().ends_with(".part")), "no partial file left");
    }

    #[test]
    fn prune_keeps_newest_and_only_ours() {
        let t = tempfile::tempdir().unwrap();
        let f = |name: &str, key: &str, ts| t.path().join(backup_file_name(name, key, ts));
        for ts in [100, 200, 400] {
            std::fs::write(f("P", "aaaa1111", ts), b"x").unwrap();
        }
        std::fs::write(f("Renamed", "aaaa1111", 300), b"x").unwrap(); // same project after a rename
        std::fs::write(t.path().join("P-notes.zip"), b"x").unwrap();
        std::fs::write(t.path().join("P-19700101-000001.zip"), b"x").unwrap(); // legacy name, no key
        // another project with the same display name
        for ts in [1, 2, 3] {
            std::fs::write(f("P", "bbbb2222", ts), b"x").unwrap();
        }
        let gone = prune(t.path(), "aaaa1111", 2).unwrap();
        assert_eq!(gone.len(), 2);
        assert!(f("P", "aaaa1111", 400).exists() && f("Renamed", "aaaa1111", 300).exists());
        assert!(!f("P", "aaaa1111", 100).exists() && !f("P", "aaaa1111", 200).exists());
        assert!((1..=3).all(|ts| f("P", "bbbb2222", ts).exists()), "same-name project untouched");
        assert!(t.path().join("P-notes.zip").exists() && t.path().join("P-19700101-000001.zip").exists());
    }
}
