//! REAL-data test: needs the official SDK ZIP. Run: SOMNIA_SDK_ZIP=<path> cargo test --test real_sdk -- --ignored --nocapture
use somnia_hub::{security, unity};
use std::path::PathBuf;

#[test]
#[ignore]
fn extract_real_sdk_zip() {
    let zip = PathBuf::from(std::env::var("SOMNIA_SDK_ZIP").expect("set SOMNIA_SDK_ZIP"));
    let out = PathBuf::from(std::env::var("SOMNIA_SDK_OUT").expect("set SOMNIA_SDK_OUT"));
    let _ = std::fs::remove_dir_all(&out);
    let t = std::time::Instant::now();
    let rep = security::safe_extract(&zip, &out, true, &security::ExtractLimits::default(), &tokio_util::sync::CancellationToken::new(), |_, _| {}).unwrap();
    println!("extracted {} files, {} bytes in {:?}", rep.files, rep.bytes, t.elapsed());
    assert!(out.join("Assets").is_dir() && out.join("Packages/manifest.json").is_file());
    let pv = std::fs::read_to_string(out.join("ProjectSettings/ProjectVersion.txt")).unwrap();
    assert_eq!(unity::parse_project_version(&pv).as_deref(), Some("6000.3.28f1"));
}

#[test]
#[ignore]
fn inspect_real_sdk_project() {
    let p = PathBuf::from(std::env::var("SOMNIA_SDK_OUT").expect("set SOMNIA_SDK_OUT"));
    let r = somnia_hub::projects::inspect(&p);
    println!("{r:#?}");
    assert!(r.is_unity_project && r.is_sdk_project);
    assert_eq!(r.unity_version.as_deref(), Some("6000.3.28f1"));
    assert_eq!(r.direct_packages, Some(47));
}

fn tree_hash(root: &std::path::Path) -> (usize, String) {
    use sha2::{Digest, Sha256};
    let mut files: Vec<_> = walkdir::WalkDir::new(root).into_iter().flatten().filter(|e| e.file_type().is_file()).map(|e| e.path().to_path_buf()).collect();
    files.sort();
    let mut h = Sha256::new();
    for f in &files {
        h.update(f.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/").as_bytes());
        h.update(std::fs::read(f).unwrap());
    }
    (files.len(), hex::encode(h.finalize()))
}

#[test]
#[ignore]
fn backup_restore_real_sdk_project() {
    use somnia_hub::backup::*;
    use tokio_util::sync::CancellationToken;
    let src = PathBuf::from(std::env::var("SOMNIA_SDK_OUT").expect("set SOMNIA_SDK_OUT"));
    let work = PathBuf::from(std::env::var("SOMNIA_WORK").expect("set SOMNIA_WORK"));
    let _ = std::fs::remove_dir_all(&work);
    let c = CancellationToken::new();
    let t = std::time::Instant::now();
    let a = CreateArgs { project: &src, project_name: "sdk-extract", project_key: "test0001", dest_dir: &work.join("bk"), opts: BackupOptions::default(), reason: "test", unity_version: Some("6000.3.28f1".into()), now: 1_796_725_815 };
    let info = create_backup(&a, &c, |_, _| {}).unwrap();
    println!("backup: {} files, {} -> {} bytes in {:?}", info.manifest.as_ref().unwrap().file_count, info.manifest.as_ref().unwrap().source_bytes, info.zip_bytes, t.elapsed());
    let t = std::time::Instant::now();
    verify_backup(&info.path, &c).unwrap();
    println!("verify: {:?}", t.elapsed());
    let out = work.join("restored");
    let t = std::time::Instant::now();
    restore_backup(&info.path, &out, &c, |_, _| {}).unwrap();
    println!("restore: {:?}", t.elapsed());
    let (n1, h1) = tree_hash(&src);
    let (n2, h2) = tree_hash(&out);
    println!("source {n1} files / restored {n2} files");
    assert_eq!((n1, &h1), (n2, &h2), "restored tree must be byte-identical (source has no Library/Temp/Logs/obj)");
}
