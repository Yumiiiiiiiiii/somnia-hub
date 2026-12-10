//! Path jail and safe archive extraction (zip-slip, symlinks, zip bombs, Windows path tricks).
use crate::error::{AppError, Result};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};

/// Join `rel` onto `base` lexically and guarantee the result stays inside `base`.
/// Rejects absolute paths, drive prefixes, `..`, NUL and Windows alternate data streams (`:`).
pub fn join_within(base: &Path, rel: &str) -> Result<PathBuf> {
    join(base, rel, false)
}

fn join(base: &Path, rel: &str, literal_names: bool) -> Result<PathBuf> {
    if rel.is_empty() || rel.contains('\0') || rel.contains(':') {
        return Err(AppError::UnsafePath(rel.to_string()));
    }
    let norm = rel.replace('\\', "/");
    let mut out = base.to_path_buf();
    for part in norm.split('/') {
        match part {
            "" | "." => continue,
            ".." => return Err(AppError::UnsafePath(rel.to_string())),
            p => {
                if (!literal_names && is_windows_reserved(p)) || p.ends_with('.') || p.ends_with(' ') {
                    return Err(AppError::UnsafePath(rel.to_string()));
                }
                out.push(p)
            }
        }
    }
    if !out.starts_with(base) || out.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(AppError::UnsafePath(rel.to_string()));
    }
    Ok(out)
}

fn is_windows_reserved(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or("").to_ascii_uppercase();
    matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.as_bytes()[3].is_ascii_digit())
}

#[derive(Debug, Clone)]
pub struct ExtractLimits {
    pub max_total_bytes: u64,
    pub max_entries: usize,
    pub max_ratio: u64,
    /// When set, only entries at or under these (top-folder-stripped) paths, plus their sibling `.meta` files, are written.
    pub include: Option<Vec<String>>,
    /// Accept names such as `aux.png` or `con.mat` and write them through a verbatim (`\\?\`) path, where
    /// they are ordinary files and never devices. For restoring our own backups: Windows 11 lets a project
    /// hold such files, so a backup of it must restore. Leave off for downloaded archives.
    pub literal_names: bool,
}

impl Default for ExtractLimits {
    fn default() -> Self {
        Self { max_total_bytes: 8 * 1024 * 1024 * 1024, max_entries: 200_000, max_ratio: 2000, include: None, literal_names: false }
    }
}

#[derive(Debug, Default, Clone)]
pub struct ExtractReport {
    pub files: usize,
    pub bytes: u64,
}

fn selected(rel: &str, include: &Option<Vec<String>>) -> bool {
    match include {
        None => true,
        Some(v) => v.iter().any(|p| {
            let p = p.trim_end_matches('/');
            rel == p || rel == format!("{p}.meta") || rel.strip_prefix(p).is_some_and(|r| r.starts_with('/'))
        }),
    }
}

/// Extract `zip_path` into `dest` (created if missing). If `strip_top_dir` and every entry shares a single
/// top-level folder, that folder is removed (SDK zips ship as `SomniumSpaceSDK_x.y.z/...`).
/// `on_progress(bytes_done, bytes_total)` is called per file; `cancel` aborts cleanly.
pub fn safe_extract(
    zip_path: &Path,
    dest: &Path,
    strip_top_dir: bool,
    limits: &ExtractLimits,
    cancel: &tokio_util::sync::CancellationToken,
    mut on_progress: impl FnMut(u64, u64),
) -> Result<ExtractReport> {
    let file = std::fs::File::open(zip_path)?;
    let compressed_len = file.metadata()?.len().max(1);
    let mut zip = zip::ZipArchive::new(std::io::BufReader::new(file))?;
    if zip.len() > limits.max_entries {
        return Err(AppError::UnsafeArchive(format!("too many entries: {}", zip.len())));
    }

    // Pass 1: validate everything before writing anything.
    let mut total: u64 = 0;
    let mut tops = std::collections::BTreeSet::new();
    let mut all_have_dir = true;
    for i in 0..zip.len() {
        let f = zip.by_index_raw(i)?;
        let name = f.name().to_string();
        if let Some(mode) = f.unix_mode()
            && mode & 0o170000 == 0o120000 {
                return Err(AppError::UnsafeArchive(format!("symlink entry: {name}")));
            }
        join(Path::new("/x"), name.trim_end_matches('/'), limits.literal_names)
            .map_err(|_| AppError::UnsafeArchive(format!("unsafe entry name: {name}")))?;
        total = total.saturating_add(f.size());
        let norm = name.replace('\\', "/");
        match norm.split_once('/') {
            Some((top, _)) if !top.is_empty() => {
                tops.insert(top.to_string());
            }
            _ => all_have_dir = false,
        }
    }
    if total > limits.max_total_bytes {
        return Err(AppError::UnsafeArchive(format!("uncompressed size {total} exceeds limit")));
    }
    if total / compressed_len > limits.max_ratio {
        return Err(AppError::UnsafeArchive("suspicious compression ratio".into()));
    }
    let strip = strip_top_dir && all_have_dir && tops.len() == 1;

    // Progress total covers only what will be written.
    let sel_total = if limits.include.is_some() {
        let mut t = 0u64;
        for i in 0..zip.len() {
            let f = zip.by_index_raw(i)?;
            let raw = f.name().replace('\\', "/");
            let rel = if strip { raw.split_once('/').map(|x| x.1).unwrap_or("") } else { raw.as_str() };
            if selected(rel.trim_end_matches('/'), &limits.include) {
                t += f.size();
            }
        }
        t
    } else {
        total
    };
    std::fs::create_dir_all(dest)?;
    // std's canonicalize returns the verbatim form on Windows; dunce turns it back into a normal path
    let dest = if limits.literal_names { std::fs::canonicalize(dest)? } else { dunce::canonicalize(dest)? };
    let mut report = ExtractReport::default();
    let mut buf = vec![0u8; 256 * 1024];
    for i in 0..zip.len() {
        if cancel.is_cancelled() {
            return Err(AppError::Cancelled);
        }
        let mut f = zip.by_index(i)?;
        let raw = f.name().replace('\\', "/");
        let rel = if strip { raw.split_once('/').map(|x| x.1).unwrap_or("") } else { raw.as_str() };
        let rel = rel.trim_end_matches('/');
        if rel.is_empty() || !selected(rel, &limits.include) {
            continue;
        }
        let target = join(&dest, rel, limits.literal_names)?;
        if f.is_dir() {
            std::fs::create_dir_all(&target)?;
            continue;
        }
        if let Some(p) = target.parent() {
            std::fs::create_dir_all(p)?;
        }
        let declared = f.size();
        let mut out = std::fs::File::create(&target)?;
        let mut written: u64 = 0;
        loop {
            let n = f.read(&mut buf)?;
            if n == 0 {
                break;
            }
            written += n as u64;
            if written > declared {
                drop(out);
                let _ = std::fs::remove_file(&target);
                return Err(AppError::UnsafeArchive(format!("entry exceeds declared size: {rel}")));
            }
            out.write_all(&buf[..n])?;
        }
        report.files += 1;
        report.bytes += written;
        on_progress(report.bytes, sel_total);
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio_util::sync::CancellationToken;

    fn make_zip(path: &Path, entries: &[(&str, &[u8])]) {
        let f = std::fs::File::create(path).unwrap();
        let mut w = zip::ZipWriter::new(f);
        let o = zip::write::SimpleFileOptions::default();
        for (n, d) in entries {
            w.start_file(*n, o).unwrap();
            w.write_all(d).unwrap();
        }
        w.finish().unwrap();
    }

    #[test]
    fn join_rejects_escape_and_tricks() {
        let b = Path::new("C:/base");
        assert!(join_within(b, "a/b.txt").is_ok());
        for bad in ["../x", "a/../../x", "C:/x", "a:stream", "con", "a/NUL.txt", "x.", "", "a\0b"] {
            assert!(join_within(b, bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn extracts_and_strips_top_dir() {
        let t = tempfile::tempdir().unwrap();
        let z = t.path().join("a.zip");
        make_zip(&z, &[("Top_1.0/Assets/a.txt", b"hi"), ("Top_1.0/Packages/m.json", b"{}")]);
        let d = t.path().join("out");
        let r = safe_extract(&z, &d, true, &ExtractLimits::default(), &CancellationToken::new(), |_, _| {}).unwrap();
        assert_eq!(r.files, 2);
        assert_eq!(std::fs::read(d.join("Assets/a.txt")).unwrap(), b"hi");
    }

    #[test]
    fn rejects_zip_slip_and_writes_nothing() {
        let t = tempfile::tempdir().unwrap();
        let z = t.path().join("evil.zip");
        make_zip(&z, &[("ok.txt", b"1"), ("../../evil.txt", b"x")]);
        let d = t.path().join("out");
        let e = safe_extract(&z, &d, false, &ExtractLimits::default(), &CancellationToken::new(), |_, _| {});
        assert!(matches!(e, Err(AppError::UnsafeArchive(_))));
        assert!(!d.join("ok.txt").exists(), "validation must happen before any write");
        assert!(!t.path().join("evil.txt").exists());
    }

    #[test]
    fn enforces_size_and_cancel() {
        let t = tempfile::tempdir().unwrap();
        let z = t.path().join("a.zip");
        make_zip(&z, &[("a.txt", &[0u8; 4096])]);
        let lim = ExtractLimits { max_total_bytes: 100, ..Default::default() };
        assert!(safe_extract(&z, &t.path().join("o1"), false, &lim, &CancellationToken::new(), |_, _| {}).is_err());
        let c = CancellationToken::new();
        c.cancel();
        let e = safe_extract(&z, &t.path().join("o2"), false, &ExtractLimits::default(), &c, |_, _| {});
        assert!(matches!(e, Err(AppError::Cancelled)));
    }

    #[test]
    fn include_filter_writes_only_selected_and_meta() {
        let t = tempfile::tempdir().unwrap();
        let z = t.path().join("a.zip");
        make_zip(&z, &[("Top/Assets/Sdk/a.dll", b"1"), ("Top/Assets/Sdk.meta", b"m"), ("Top/Assets/SdkOther/x", b"2"), ("Top/Assets/Templates/t", b"3")]);
        let lim = ExtractLimits { include: Some(vec!["Assets/Sdk".into()]), ..Default::default() };
        let mut last = (0, 0);
        let r = safe_extract(&z, &t.path().join("o"), true, &lim, &CancellationToken::new(), |d, tot| last = (d, tot)).unwrap();
        assert_eq!(r.files, 2);
        assert_eq!(last, (2, 2));
        assert!(t.path().join("o/Assets/Sdk/a.dll").is_file() && t.path().join("o/Assets/Sdk.meta").is_file());
        assert!(!t.path().join("o/Assets/SdkOther").exists() && !t.path().join("o/Assets/Templates").exists());
    }
}
