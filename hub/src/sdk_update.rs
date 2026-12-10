//! Replace the SDK-owned folders of a project with the ones from a (freshly extracted) SDK release.
//! Only folders in `MANAGED` are touched; everything else in the project (scenes, templates the
//! user edited, ProjectSettings, Packages) is left alone. The swap is rolled back on failure.
use crate::error::{AppError, Result};
use std::path::{Path, PathBuf};

/// Folders that belong to the SDK itself. SomniumSpaceTemplates is deliberately NOT listed: users build their worlds in it.
pub const MANAGED: &[&str] = &["Assets/Plugins/SomniumSpace", "Assets/SomniumSpace"];

fn with_meta(p: &str) -> [String; 2] {
    [p.to_string(), format!("{p}.meta")]
}

/// Move the old managed paths into `old_dir` and the new ones from `staging` into `project`.
/// Returns the managed folders that were replaced. A prefix missing from `staging` is skipped.
pub fn swap_managed(project: &Path, staging: &Path, old_dir: &Path) -> Result<Vec<String>> {
    let mut done: Vec<(PathBuf, PathBuf)> = vec![]; // (from, to) moves, for rollback
    let mut replaced = vec![];
    let r = (|| -> Result<()> {
        for prefix in MANAGED {
            if !staging.join(prefix).exists() {
                continue;
            }
            for rel in with_meta(prefix) {
                let (cur, new, parked) = (project.join(&rel), staging.join(&rel), old_dir.join(&rel));
                if cur.exists() {
                    std::fs::create_dir_all(parked.parent().unwrap())?;
                    std::fs::rename(&cur, &parked)?;
                    done.push((cur.clone(), parked));
                }
                if new.exists() {
                    std::fs::create_dir_all(cur.parent().unwrap())?;
                    std::fs::rename(&new, &cur)?;
                    done.push((new, cur));
                }
            }
            replaced.push(prefix.to_string());
        }
        Ok(())
    })();
    if let Err(e) = r {
        let mut stuck = vec![];
        for (from, to) in done.into_iter().rev() {
            if let Err(u) = std::fs::rename(&to, &from) {
                tracing::error!("sdk update: could not undo move {} -> {}: {u}", from.display(), to.display());
                stuck.push(to);
            }
        }
        if !stuck.is_empty() {
            return Err(AppError::Integrity(format!("{e}; the rollback was incomplete")));
        }
        return Err(e);
    }
    if replaced.is_empty() {
        return Err(AppError::Integrity("the SDK ZIP contains none of the SDK folders".into()));
    }
    Ok(replaced)
}

/// Remove the work folder of an update (`root` holding `new/` staging and `old/` parked originals).
/// After a failure, `old/` is kept whenever it still holds files: those may be the only copy of the
/// project's original SDK folders if the rollback could not move them back. Returns the kept path.
pub fn cleanup_work_dir(root: &Path, succeeded: bool) -> Option<PathBuf> {
    if succeeded {
        let _ = std::fs::remove_dir_all(root);
        return None;
    }
    let _ = std::fs::remove_dir_all(root.join("new"));
    let old = root.join("old");
    let has_files = walkdir::WalkDir::new(&old).into_iter().filter_map(|e| e.ok()).any(|e| e.file_type().is_file());
    if has_files {
        tracing::error!("sdk update failed; original SDK files kept in {}", old.display());
        Some(old)
    } else {
        let _ = std::fs::remove_dir_all(root);
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn put(root: &Path, rel: &str, data: &str) {
        let p = root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, data).unwrap();
    }

    #[test]
    fn swaps_managed_only_and_parks_old() {
        let d = tempfile::tempdir().unwrap();
        let (proj, stage, old) = (d.path().join("p"), d.path().join("s"), d.path().join("o"));
        put(&proj, "Assets/Plugins/SomniumSpace/old.dll", "old");
        put(&proj, "Assets/Plugins/SomniumSpace.meta", "oldmeta");
        put(&proj, "Assets/SomniumSpaceTemplates/mine.unity", "mine");
        put(&proj, "Assets/Scenes/s.unity", "scene");
        put(&stage, "Assets/Plugins/SomniumSpace/new.dll", "new");
        put(&stage, "Assets/Plugins/SomniumSpace.meta", "newmeta");
        let r = swap_managed(&proj, &stage, &old).unwrap();
        assert_eq!(r, ["Assets/Plugins/SomniumSpace"]);
        assert!(proj.join("Assets/Plugins/SomniumSpace/new.dll").is_file() && !proj.join("Assets/Plugins/SomniumSpace/old.dll").exists());
        assert_eq!(std::fs::read_to_string(proj.join("Assets/Plugins/SomniumSpace.meta")).unwrap(), "newmeta");
        assert!(old.join("Assets/Plugins/SomniumSpace/old.dll").is_file());
        assert!(proj.join("Assets/SomniumSpaceTemplates/mine.unity").is_file() && proj.join("Assets/Scenes/s.unity").is_file());
    }

    #[test]
    fn nothing_to_replace_is_an_error_and_changes_nothing() {
        let d = tempfile::tempdir().unwrap();
        let (proj, stage, old) = (d.path().join("p"), d.path().join("s"), d.path().join("o"));
        put(&proj, "Assets/Plugins/SomniumSpace/old.dll", "old");
        std::fs::create_dir_all(&stage).unwrap();
        assert!(swap_managed(&proj, &stage, &old).is_err());
        assert!(proj.join("Assets/Plugins/SomniumSpace/old.dll").is_file());
    }

    #[test]
    fn failed_update_keeps_parked_originals() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join(".somnia-update-x");
        put(&root, "new/Assets/SomniumSpace/n.dll", "new");
        put(&root, "old/Assets/SomniumSpace/o.dll", "old");
        assert_eq!(cleanup_work_dir(&root, false), Some(root.join("old")));
        assert!(root.join("old/Assets/SomniumSpace/o.dll").is_file() && !root.join("new").exists());
        // nothing parked (rollback complete): everything goes
        std::fs::remove_dir_all(root.join("old/Assets")).unwrap();
        assert_eq!(cleanup_work_dir(&root, false), None);
        assert!(!root.exists());
        // success: everything goes even with files in old/
        put(&root, "old/Assets/SomniumSpace/o.dll", "old");
        assert_eq!(cleanup_work_dir(&root, true), None);
        assert!(!root.exists());
    }
}
