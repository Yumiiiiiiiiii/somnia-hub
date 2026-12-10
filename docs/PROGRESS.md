# Progress
Current phase: 0 (environment) -> 1 (research)
## Phase 0 findings (2026-12-08)
- Workspace F:\somal empty, not a git repo (git 2.56 available).
- Rust 1.100.0 (msvc + gnu targets), Node 26.12.1, npm 12.2.3, VS 18 BuildTools (MSVC) present, WebView2 (Edge) present.
- cargo-tauri CLI NOT installed (use npm @tauri-apps/cli or cargo install).
- Unity editors found: C:\Program Files\Unity\Hub\Editor\2022.3.22f1, 6000.3.5f2. Unity Hub.exe not at standard path (not yet located).
- taste-skill 2.5.1 installed (user scope). codex, vibeschem installed. imozuru NOT installed (see Blockers).
## Blockers
- imozuru plugin missing: user interrupted my `claude plugin marketplace add MaryCache/imozuru`; awaiting user to install (or approve me running it). Repo public, MIT-style LICENSE, skills/imozuru/ exists.
## 2026-12-08 update
- Scaffolded Tauri 2 + React-TS app at F:\somal\app (identifier dev.somniahub.app). npm install OK, tsc OK, cargo check OK (MSVC toolchain works).
- imozuru install: user asked me to run it; the auto-mode classifier DENIED `claude plugin marketplace add/install`. Not worked around. User must type /plugin commands themselves.
- Phase 1 research: SDK/doc/ToS done (RESEARCH.md R1-R3). imozuru invoked; two background search agents running (Unity Hub/CLI/UPM; ALCOM/vrc-get source). Waiting for their results before Phase 2 design.
- Phase 1 DONE (research R1-R6, decisions D1-D7). Next: Phase 2 design (ARCHITECTURE.md, TASKS.md), then Phase 3 foundation in F:\somal\app.

- 2026-12-08 (later): Rust backend done & tested: settings, db (SQLite), projects (inspect/scan/dir_size, SDK fingerprint), sdk (provider), tasks, commands (16 IPC commands incl. create_project_from_sdk, launch_project). 20 unit tests + 2 REAL tests (tests/real_sdk.rs, ignored) pass; clippy -D warnings clean. NEXT: frontend shell (taste-skill), then backup, UPM, diagnostics, Unity install task, real launch test.
- Frontend slice 1 done: tokens/theme, i18n ja/en, shell, Projects (virtualized, search, favorites, props dialog, context menu, drag&drop, add/scan/new), Unity Editors, SDK Manager, Downloads (tasks), Settings (lang/theme/default dir). `tsc` clean, build OK, app runs. Nav shows only implemented pages (Packages/Repositories/Backups are added when built: no dead buttons).
- NEXT: verify dialogs/DnD/EN/min-width + real create-from-SDK via UI; launch test (Unity open SDK project, license?); then backup, UPM (manifest + registries + search + bridge), diagnostics, Unity install task, delete-with-files, rename/move/copy, installer build.
- Housekeeping: `tauri dev` may leave an orphan vite on :1420 (kill node before restarting).
- 2026-12-08: UI create-from-SDK + real Unity launch verified (TEST_RESULTS). Running-detection by process. NEXT: Backup/restore, UPM (manifest editing + registry client + search + Editor bridge), diagnostics, rename/move/copy/delete-with-files, Unity install task in UI, installer build, remaining UI checks (EN, DnD, narrow width, cancel/resume).
- 2026-12-08: Backups done (backend + Backups screen + Settings controls + "Back up now" menu). Real-data tested (TEST_RESULTS). NEXT: UPM manager (manifest editing preserving unknown keys, registry client, search, Editor bridge, scoped registries), diagnostics, rename/move/copy/delete, pre-change backups, Unity install task UI, installer build, remaining UI checks (EN, DnD, narrow width, cancel/resume, backup dialogs click test).
- 2026-12-08: UPM manager done (upm.rs, 7 commands, Packages screen: installed/add/registries). Tests: TEST_RESULTS. NEXT: diagnostics, rename/move/copy/delete, pre-change backups, Unity install task UI, installer build, remaining UI click-tests.
- 2026-12-08: Diagnostics done (diagnostics.rs, Diagnose dialog, stale-lock fix). NEXT: rename/move/copy/delete-with-files, pre-change backups, Unity install task UI, installer build, remaining UI click-tests.
- 2026-12-08: File ops done (fileops.rs, copy/move/rename/delete-to-bin, ops.tsx). NEXT: pre-change backups (SDK update / package change), Unity install task UI, SDK repair/update, installer build, remaining UI click-tests, README/SECURITY docs.
- 2026-12-08: Manifest snapshots + history dialog done. NEXT: Unity install task UI (ndjson progress), SDK update/repair flow (+ full backup before SDK update), installer build, remaining UI click-tests, README/SECURITY docs.
- 2026-12-08: Unity editor install UI done (editor_install.rs, plan/available/install commands, Install dialog). Real install run NOT done (needs user OK). NEXT: SDK update/repair flow (+ full backup before), installer build (NSIS), SECURITY.md/README, remaining UI click-tests (EN, narrow width, DnD, buttons), perf measurement.
- 2026-12-08: SDK update/repair done (sdk_update.rs, update_sdk, menu entry). NEXT: installer build (NSIS) + release-build timing, SECURITY.md/README/license notices, remaining UI click-tests (EN, narrow width, DnD, dialog buttons), template manager / Git-zip sources if time.
- 2026-12-08: SECURITY.md + README.md written; release build + NSIS installer produced (unsigned, not installed). Perf measured. NEXT: remaining UI click-tests (EN, narrow width 860, DnD, dialog buttons), UI final review w/ taste-skill, installer install/uninstall test (needs user OK), optional: template manager, Git/zip package sources, scheduled backups, private registry auth. Never publish without user OK.
- 2026-12-08: Installer install/run/uninstall verified (user OK). English UI walk verified (no raw keys). NEXT: min-width 860 / DnD / dialog-button click tests, taste-skill final review, optional features (template manager, Git/zip sources, scheduled backups, registry auth). Do not publish.

## 2026-12-09 — Native egui port
- hub/ crate: 48 unit tests pass, clippy -D warnings clean, release build OK (somnia-hub.exe ~16.3 MiB).
- All 7 screens screenshot-verified via the built-in capture driver (ja/dark, en/light); fixed table alignment issues.
- Not yet native-verified: dialog click-tests, drag&drop, installer (Tauri NSIS no longer applies), real Unity install.
- 2026-12-09: per-user NSIS installer for the native build (hub/installer/somnia-hub.nsi), install/uninstall verified.
  Dialogs (new project, install editor, diagnostics, props, copy) screenshot-checked. Remaining: private-registry auth (drag&drop + IME confirmed by user 2026-12-09) (GUI flows covered by 9 tests in hub/tests/gui.rs),
  (taste-skill review done 2026-12-09; ARCHITECTURE/SECURITY updated; app/ kept by user decision.)

- 2026-12-09: private レジストリ認証を実装（`upmauth.rs`、パッケージ画面「レジストリ」タブ）。保存先は `~/.upmconfig.toml`。実レジストリでの実通信は未検証。

## 2026-12-09 — UPM package manager rewrite
- New `hub/src/pkgmgr.rs` (lock-aware installed view, Git/local/tgz validation, change plan, conflict-safe apply + rollback, Unity batch-mode resolve), service tasks `pk_apply/pk_resolve/pk_reinstall`, app-wide registries in settings, pins, per-project "Manage project" screen with header card, filters, update-all, detail panel, plan dialog, registries tab. 67 unit + 9 GUI + registries test; REAL Unity/registry tests in tests/real_pkg.rs, tests/real_net.rs (see TEST_RESULTS).
- Honest gaps: see TEST_RESULTS "NOT verified". Not done: Unity-registry full catalog (API does not exist), CHANGELOG only for GitHub repos, category filters are keyword heuristics.
- Later 2026-12-09: lilToon (OpenUPM) registered on a test project via real Unity; fixed batch-added registry routing in `pk_plan`; release exe and NSIS installer rebuilt (unsigned, unpublished).
- 2026-12-09: Comprehensive debug pass finished (B1-B15, F1 OpenUPM default). Final report: DEBUG_REPORT.md; open items: KNOWN_ISSUES.md. Installed exe = final build. NEXT (needs the owner): real-token registry auth, disk-full on an elevated small volume, 200 % scale, multi-hour run; decide fate of app/. Do not publish.
- 2026-12-09 (later): final UI review done and acted on (UI_REVIEW.md): aligned edges, source pills, row menu, vector icons, Unity settings card, dead setting removed. 76 unit + 15 GUI + 7 robustness + 1 registries pass; clippy clean; installed exe = final build. Remaining: owner-only items in KNOWN_ISSUES.md. Do not publish.
## 2026-12-10 Install despite a Unity version difference
Packages that need a newer Unity than the project's can be installed. The app warns before (review dialog, registry detail card) and after (toast, Downloads) and keeps the change even when scripts then fail to compile. See TEST_RESULTS.md.

## 2026-12-10 VRChat-only dependency declarations
Poiyomi failed to install: ThryEditor is declared only in `vpmDependencies`. It is now added as an ordinary UPM dependency, shown in the review dialog. See TEST_RESULTS.md.
Later: the dialog asks whether to add prerequisite packages.

## 2026-12-10 Cleanup
Removed from the repository: the Tauri prototype `app/` (kept locally), old screenshots, unused icons, `gen_i18n.py`, the unused manifest editing path and 23 unused strings. The debug and UI review notes (BUG_TRACKER, DEBUG_PLAN, DEBUG_REPORT, TEST_MATRIX, PERFORMANCE_REPORT, UI_REVIEW) are kept locally only.

## 2026-12-10 Asset Store plug-ins
Dynamic Bone and Magica Cloth 2 can be imported from the Add tab when Unity has downloaded them; otherwise the store page opens. New `hub/src/assetstore.rs`. Committed and installed on 2026-12-10.
Later: the tab can also ask the Unity account (through a signed-in Editor) what was bought. Committed and installed on 2026-12-10.
Then: the check runs through the Unity CLI without a window. Committed and installed on 2026-12-10.

## 2026-12-11 Kept SDK originals stay on screen
Fix on top of PR 1 (branch `fix/show-kept-sdk-path`): after a failed SDK update that leaves original files in `.somnia-update-*/old`, a dialog shows the folder until closed (open / copy). Not pushed.

## 2026-12-11 Review of PR 1 and PR 2, three more fixes
Local branch `review/prs-debug`: PR 1 + the kept-folder dialog + PR 2 + restore of device-like file names, panicking tasks, CRLF manifests. Not pushed.
