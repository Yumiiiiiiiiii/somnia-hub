# Handoff (updated 2026-12-08)
State: Phase 3 in progress. Docs: RESEARCH (R1-R7), DECISIONS (D1-D7), ARCHITECTURE, TASKS written.
Code: F:\somal\app (Tauri2+React-TS). src-tauri/src: error.rs (AppError), security.rs (join_within, safe_extract; 4 tests pass), lib.rs (modules + dialog/opener plugins; greet removed => frontend src/App.tsx still calls `greet`, must be replaced).
imozuru installed by user; research notes also in C:\Users\Ymii\research\somnium-sdk\sources.
Env facts: Unity CLI at %LOCALAPPDATA%\Unity\bin\unity.exe (v1.0.1; `editors --json` works); editors installed 6000.3.5f2, 2022.3.22f1 under C:\Program Files\Unity\Hub\Editor; SDK needs 6000.3.28f1 (not installed; installing needs user OK). No Unity Hub.exe found.
Next: see docs/PROGRESS.md (frontend slice 1 done; verify remaining UI, then features).
Rules: never publish/auth/elevate without user OK; test only on dedicated test projects under F:\somal\testdata.

## Update 2026-12-08 (backups)
- Done: backup.rs + commands (backup_project/list/delete/verify/restore), screens/Backups.tsx, Settings backup controls, context-menu "Back up now". 26 Rust tests, clippy clean, tsc clean.
- Next: UPM manager (see TASKS.md), then diagnostics, rename/move/copy/delete, pre-change backups, Unity install UI, installer. Dev server: `tauri dev` with debug port 9333 may still be running; test project TestCreated may be open in Unity.

## Update 2026-12-08 (UPM)
- Done: src-tauri/src/upm.rs (+7 commands upm_*), src/screens/Packages.tsx. serde_json now has preserve_order. 31 Rust tests expected.
- Next: diagnostics, rename/move/copy/delete, pre-change backups, Unity install UI, installer. Test copy project TestRestored is registered in the app DB.

## Update 2026-12-08 (diagnostics)
- Done: src-tauri/src/diagnostics.rs, commands diagnose_project/fix_diagnostic, src/diag.tsx. 34 Rust tests. Next: project file ops (rename folder/move/copy/delete), pre-change backups, Unity install UI, installer.

## Update 2026-12-08 (file ops)
- Done: fileops.rs, commands rename_project_folder/move_project/copy_project/delete_project (trash crate), src/ops.tsx. 38 Rust tests. Next: pre-change backups, Unity install UI, SDK update/repair, installer, SECURITY.md/README.

## Update 2026-12-08 (snapshots)
- Done: upm.rs snapshot/list/restore (+2 commands), Packages 'Change history' dialog. 39 Rust tests. Next: Unity install UI, SDK update/repair, installer, SECURITY.md/README.

## Update 2026-12-08 (editor install)
- Done: src-tauri/src/editor_install.rs, 3 commands, Editors 'Install editor' dialog. 43 tests. Real install untested (ask user). Next: SDK update/repair, installer, SECURITY/README, UI click-tests, perf.

## Update 2026-12-08 (SDK update)
- Done: sdk_update.rs, update_sdk command (full backup first), security::ExtractLimits.include, Projects menu entry for SDK projects. 46 tests. Next: installer build, docs (SECURITY/README), UI click-tests.

## Update 2026-12-08 (release)
- Done: README.md, docs/SECURITY.md, release build, NSIS installer (unsigned) at app/src-tauri/target/release/bundle/nsis/. Perf in TEST_RESULTS. My dev server and debug app were stopped. Next: UI click-tests/English/narrow width, taste-skill final review, installer test (ask user), remaining optional features.

## Update 2026-12-08 (installer verified)
- Silent install/run/uninstall OK (see TEST_RESULTS). English UI OK. Remaining: UI click tests (860px, DnD, dialog buttons), taste-skill final review, optional features.

## Native port status (2026-12-09)
Run: `cd hub && cargo run --release`. Screenshots: `SOMNIA_SHOT_DIR=<dir> [SOMNIA_SHOT_PAGES=projects,...] [SOMNIA_SHOT_LANG=en] [SOMNIA_SHOT_THEME=light]`.
Next: click-test dialogs (new project, restore, props, SDK update, editor install plan), drag&drop, Japanese IME in
text fields, packaging decision (portable zip vs installer, ask user), update README/ARCHITECTURE/SECURITY for egui,
taste-skill final review, decide fate of app/.
GUI tests: `cargo test --test gui` (egui_kittest; App::frame + App::with_ctx). Single-instance lock in main.rs. Installer rebuilt
(hub/dist). Next: more kittest flows (restore, copy/move, install plan, packages add), drag&drop, IME, taste-skill review.

## Update 2026-12-09 (UPM rewrite)
- Done: pkgmgr.rs, service pk_*/registry_* fns, ui/packages.rs rewritten ("Manage project" page = header card + Installed/Add/Registries), Dialog::PkPlan, i18n ja/en, tests (see TEST_RESULTS). Real-Unity tests: `SOMNIA_UNITY_EDITOR=<Unity.exe> SOMNIA_PKG_DIR=<dir> [SOMNIA_SDK_PROJECT=<proj>] cargo test --test real_pkg -- --ignored --nocapture --test-threads=1`.
- Next: manual click-through of the new screen on the installed exe (not done), Git-via-Unity and .tgz-via-Unity real runs, private-registry real test, update README/ARCHITECTURE (module list), rebuild installer (hub/installer). Nothing published.

## 2026-12-09 final state
Native hub/ is the product. All 6 debug docs are current (DEBUG_REPORT is the summary). Build/clippy/tests green; installer rebuilt with `cd hub/installer && makensis.exe -DVERSION=0.1.0 somnia-hub.nsi` (run from bash). Never run hub/gen_i18n.py (disabled). Open: B6 (unreproduced), items in KNOWN_ISSUES. Test projects live in testdata/ only; the private test repo Yumiiiiiiiii/somnia-hub-upm-test is still on GitHub (owner to delete).

## 2026-12-10 Asset Store plug-ins
Done and tested (TEST_RESULTS, RESEARCH R11). Committed and installed; not pushed.
Account check added (`hub/src/assetstore_probe.cs`); committed and installed, not pushed.
Windowless check done; committed and installed, not pushed.

## 2026-12-11 PR review
PR 4 (PR 1 + PR 2 + fixes) is merged into master; PRs 1, 2 and 4 are closed as merged, issue 3 is still open.
One `cargo test` run had 13 GUI tests time out; reruns passed. Cause not identified (possibly load right after a rebuild).
The app built from merged master was installed over the old one (starts and closes cleanly; screens not clicked through). The previous installer is kept in hub/dist as `*.prev-2026-12-10.exe`.
