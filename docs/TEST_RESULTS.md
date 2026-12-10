# Test results (REAL = real Unity/SDK/network; MOCK = fixtures/loopback)
## 2026-12-08 Rust unit tests: 12 pass, clippy -D warnings clean (cargo test --lib, cargo clippy --lib --tests)
- security (MOCK/fixtures): path jail, zip-slip (validation before any write), size cap, cancel, top-dir strip.
- unity (MOCK fixture from REAL `unity editors --json` output): version parse/order, ProjectVersion.txt, CLI JSON, disk scan/merge.
- download (MOCK loopback http server): hash verify, resume after truncated body, hash-mismatch cleanup, http non-loopback rejected, cancel.
- REAL: `unity --version` / `editors --json` / `install-path` executed on this PC (R7); SDK zip central directory read over HTTP Range (R1).
## Bugs found & fixed
- Flaky cancel (download): `select!` random branch + early finish ignored a pre-cancelled token (2 of 12 runs failed). Root cause fixed (pre-check, `biased;`, post-stream check); 25/25 runs green after fix.
## Not yet tested
Unity launch, UPM, real SDK download/extract (334 MB; needs user OK for download), backup, UI/E2E.

## 2026-12-08 REAL SDK test (user approved download)
- Downloaded official ZIP to F:\somal\testdata\SomniumSpaceSDK.zip: 349,974,140 bytes (= Content-Length), SHA-256 50a6a40df2086ec98e69c2e6a24a408b452636c48d259368cd8ae081b978c226 (SDK 3.2.1, Last-Modified 2026-11-24).
- REAL: `safe_extract` (tests/real_sdk.rs, #[ignore]) extracted 1348 files / 375,325,941 bytes in 4.2 s, top folder stripped; Assets/, Packages/manifest.json present; ProjectVersion.txt -> 6000.3.28f1 verified.
- Unity 6000.3.28f1 install started via `unity install 6000.3.28f1 -c 8f082d2fe476` (4.2 GB editor only, no --accept-eula, user approved; log F:\somal\testdata\unity-install.log).
- CORRECTION: first install attempt used `--resume` => CLI returned success/exit 0 ("no_paused_downloads") and installed NOTHING. Lesson: never trust exit code alone; verify with `unity editors -i`. Re-run without --resume (log unity-install3.log). The app's install task must verify the editor appears in discovery before reporting success.
- REAL: Unity 6000.3.28f1 installed (verified by `unity editors -i`, 3 editors now). Log: testdata/unity-install3.log.

## 2026-12-08 UI (REAL app, `npm run tauri dev`, WebView2 debug port 9333 + CDP screenshots; helper: scratchpad cdp.mjs)
- Verified by screenshot (shots in testdata/shot-*.png): Projects (empty state, real registered SDK project: Unity 6000.3.28f1, 47 packages, "SDK detected"), Unity Editors (real CLI: 3 editors, usage count 1), SDK Manager (live HEAD from official server: 334 MB, Last-Modified, ETag, resumable), dark theme (OS) and light theme (Editors).
- Bugs found by screenshot & fixed: toolbar crowding (title wrapped vertically, segmented control text clipped, primary button wrapped to 2nd row).
- NOT verified yet: minimum window width 860 (CDP metrics override did not resize the native window); drag&drop; dialogs (New project, Properties); context menu; keyboard flow; Downloads screen with a live task; create_project_from_sdk end-to-end through the UI (backend pieces tested separately); launching Unity from the app; English UI; high-DPI.
## Note: port 9222 on this PC belongs to the user's Chrome - never touch; app debug port is 9333 (env WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS).

## 2026-12-08 REAL end-to-end through the UI (app = `tauri dev`)
- REAL create-from-SDK via UI dialog: official ZIP downloaded by the app (349,974,140 B, speed/ETA/progress shown, nav badge), cached in app cache (name keyed by size+ETag+Last-Modified), safely extracted to F:\somal\testdata\created\TestCreated, registered as kind=World, SDK release 3.2.1 (from ZIP folder name), fingerprint recorded -> the earlier manually-added project (same DLLs) now also resolves to "SDK 3.2.1" (D8 verified).
- REAL launch via UI play button: Unity 6000.3.28f1 started with `-projectPath F:\somal\testdata\created\TestCreated`; Unity Personal license OK; Unity resolved the project's UPM dependencies into Library/PackageCache (real UPM resolution on the SDK project). No sign-in prompt was needed.
- Bugs found & fixed from this run: (1) raw "conflict: project_open" shown -> localized via bare-key lookup; (2) "open" state missed because lockfile appears seconds after launch -> detection now by Unity process command line (sysinfo), stale lock distinguished, refresh on window focus + one delayed refresh (no polling); (3) first hot-reload crash was an HMR artifact only.
- Observed: user's own Unity (6000.3.5f2, E:\avaters\VRCPROject\SomniumSpaceSDK_3.2.0) was running during tests: untouched. Note this shows users keep older SDK releases (3.2.0) as projects.
- Rust: 21 unit tests + clippy -D warnings clean.
- Still unverified: cancel/resume of a UI download, English UI, DnD, min width, Properties dialog, context menu keyboard flow.

## 2026-12-08 Backups (backend REAL + UI REAL)
- REAL backup of the SDK project (F:\somal\testdata\sdk-extract): 1348 files, 375,325,941 -> 350,561,473 B zip in 52.9 s (DEBUG build; release not measured), verify 4.7 s, restore 5.8 s; restored tree hash == source tree hash (byte-identical). Excluded: Temp/Logs/obj, Library (setting), .git, symlinks.
- REAL via the running app: backup of TestCreated (1353 files, 334 MB zip) -> Backups screen lists it (ja, dark; screenshot testdata/backups.png); verify and restore (as TestRestored under testdata/created) completed, shown in Downloads/tasks. Restored project contains Assets/Packages/ProjectSettings.
- Rust: 26 unit tests (5 backup) + clippy -D warnings clean. tsc clean.
- Backup/restore UI was driven via IPC invoke for verify/restore (the dialogs' buttons were not clicked); the restore dialog and "Back up now" context-menu item are written but NOT yet click-tested; English UI of the new screen unverified.

## 2026-12-08 UPM manager (manifest editing + registry client) — REAL registries, UI partially click-tested
- Unit tests (5): unknown keys + key order preserved on edit, classify/view, scoped-registry update keeps per-registry extra keys and removes empty array, input rejection leaves file untouched, packument numeric version sort.
- REAL: packages.unity.com packument lookup com.unity.cinemachine -> latest 3.1.8, 90 versions, display name; `/-/v1/search` on packages.unity.com -> unsupported (UI says so and falls back to exact-name lookup); package.openupm.com search "unitask" -> supported, 12 results.
- REAL: add + remove a dependency on the restored copy (TestRestored): manifest.json byte-identical to the original afterwards (formatting and order kept). packages-lock.json never touched.
- UI (screenshots testdata/pkg1.png, pkg2.png): Installed list from the real manifest; Add tab lookup driven by clicks/typing in the real app showed Cinemachine info + version picker. NOT click-tested: Add button, remove confirm, Registries tab save/remove, Git add, English UI.
- Edits are refused while Unity has the project open (conflict -> localized toast).
- Not implemented yet: Unity-side Client.Resolve bridge, auth for private registries (.upmconfig.toml), pre-change backup, update-all.

## 2026-12-08 Diagnostics — REAL project + UI click-tested
- 3 unit tests (healthy, multi-problem + stale-lock fix, open project/invalid manifest).
- REAL: Diagnose dialog on TestCreated (opened from the context menu in the running app) reported a genuine leftover Temp/UnityLockfile (Unity was closed); clicking "Fix" removed the file, re-check showed "no problems". Fix is refused while a Unity process has the project open.
- Checks: path/unity project, manifest invalid, editor missing, open/stale lock, no Library, no lockfile, SDK files missing/unknown release, insecure registry, Git deps without git. Only fix offered: remove stale lock. English UI not checked.

## 2026-12-08 Project file operations (copy / move / rename folder / delete to Recycle Bin) — REAL, partly UI-tested
- 4 unit tests (names, complete copy + refuses existing/inside-self destination, cancelled copy leaves nothing, move refuses overwrite). 38 Rust tests total, clippy clean.
- REAL via the running app on test copies only: copy_project (task, registered as new project, kind/tags/SDK release copied), rename_project_folder, move_project (same drive), delete_project with files (folder went to the Recycle Bin via the `trash` crate; registry row removed; never permanent delete). Conflict -> `conflict: dest_exists`, `a/b` -> `bad_name` verified.
- UI: menu shows all new entries and the Copy dialog renders (screenshot testdata/ops.png). NOT click-tested: confirming each dialog with its button, Move/Rename dialogs, delete confirm dialog, English UI. Cross-drive move is deliberately unsupported (error tells the user to copy).
- Test slip: my script renamed a moved test project to a name that was free in the new folder; no bug, and the leftover was removed with delete_project.

## 2026-12-08 Pre-change manifest snapshots (UPM) — REAL + UI shown
- Decision: a full project backup before every package change is too slow (SDK project ~53 s debug) and the only file a package change touches is Packages/manifest.json. So every manifest/registry edit first saves manifest.json (newest 30 kept) under <backup dir>/manifest-snapshots/<project id>/; restore replaces only manifest.json (never packages-lock.json) and snapshots the current one first, so it is undoable. Full-project pre-change backups remain a manual action ("Back up now"); SDK-update/Unity-version-change flows are not built yet.
- Unit test (1 new, 39 total): round trip, same-second names, prune to newest N, path-traversal file name rejected.
- REAL on TestRestored: add dependency -> snapshot created -> restore -> manifest.json byte-identical to the original; the pre-restore state was snapshotted too (48 vs 47 packages). History dialog rendered in the app (screenshot testdata/hist.png). Restore button/confirm not click-tested; English UI unchecked.

## 2026-12-08 Unity Editor install UI (official Unity CLI) — plan REAL, install NOT run
- 4 unit tests (args validation incl. changeset, available-list parse/sort/installed flag, REAL dry-run JSON sample parse, progress-line parsing + noise). 43 Rust tests total.
- REAL: `Install editor` dialog in the running app lists installable versions from `unity editors --json` (installed ones hidden, alpha/beta hidden by default) and shows the real dry-run download size (e.g. 6000.6.12f1: 3.6 GB; 6000.3.30f1: 4.2 GB via CLI).
- NOT verified: an actual `unity install` run through the app (progress lines, cancel killing the process tree, post-install verification against the editor list). I tried to start a 3.6 GB install of an unneeded editor as a test; it was blocked as outside the permission given (install Unity only if the needed one is missing), and I did not work around it. The earlier manual install of 6000.3.28f1 (CLI, verified via editor list) is the only real install so far. The progress parser is covered only by synthetic lines based on research R5.
- To verify later: with the user's OK, install a small/needed editor (e.g. when a project requires a missing version) and record progress + cancel behaviour.

## 2026-12-08 SDK update / repair — REAL (backend run through the app on a test copy)
- Scope decision: only SDK-owned folders are replaced: Assets/Plugins/SomniumSpace and Assets/SomniumSpace (+ their .meta). Assets/SomniumSpaceTemplates (320 MB, where users build worlds), scenes, ProjectSettings and Packages are NOT touched. Packages are not synced to the new SDK manifest (not implemented; could be a future diff view).
- Flow: official ZIP (cached) -> FULL backup (reason before-sdk-update) -> extract only SDK folders into a staging dir next to the project (safe_extract `include` filter) -> swap with rollback (old folders parked, removed afterwards) -> fingerprint -> release recorded.
- Unit tests: include filter (selected + .meta only, progress total), swap (managed only, old parked, templates/scenes untouched), nothing-to-replace error changes nothing. 46 Rust tests total, clippy clean.
- REAL on TestRestored (copy): corrupted SomniumSpace.Common.dll, deleted Assets/SomniumSpace/Prefabs, added a user file into SomniumSpaceTemplates; ran update_sdk via the app: DLL SHA-256 prefix back to the original (e67b41ee…), Prefabs restored, the user file preserved, staging dir removed, 350 MB pre-update backup created, release resolved 3.2.1. Took ~3 min in a debug build (mostly backup).
- NOT verified: the menu item/confirm dialog click path (entry exists only for SDK projects), cancel mid-update, rollback on a forced swap failure through the app (unit-tested only), English UI.

## 2026-12-08 Release build, installer, performance — REAL
- `npm run tauri build`: OK, 3 min 40 s (cold). Artifacts: app.exe 10.5 MB; NSIS installer `app/src-tauri/target/release/bundle/nsis/Somnia Hub_0.1.0_x64-setup.exe` 3.55 MiB (x64, UNSIGNED). The installer was NOT run (it changes the system); only the release app.exe was started directly.
- Release app.exe: window content ready ~0.95 s after launch (measured via CDP polling, includes polling overhead); memory ~34 MB (Rust process) / ~375 MB including its 6 WebView2 processes (idle, Projects screen).
- Release-build backup of the real SDK project (1348 files, 375 MB -> 350,561,473 B zip): 10 s (debug build: 52.9 s). The zip size matches the earlier debug run exactly.
- Earlier measurement slip: a first run hit a still-running debug instance on port 9333; I stopped my own debug/vite processes and re-measured with only the release exe running.
- Not yet checked: installer install/uninstall on a clean machine, WebView2 bootstrapper behaviour, SmartScreen, signing, auto-update (none configured).

## 2026-12-08 Installer install / run / uninstall — REAL (user approved)
- Silent install (`/S`) of the unsigned NSIS installer: exit 0, per-user (no UAC), installed to %LOCALAPPDATA%\Somnia Hub (app.exe 10.5 MB + uninstall.exe), Add/Remove Programs entry (HKCU) "Somnia Hub 0.1.0", Start Menu shortcut.
- Installed app.exe launched: UI up, reads the existing app data (3 projects, 3 editors) — same data folder as the dev build (identifier dev.somniahub.app).
- English UI verified on the installed app: all 7 screens render English, no raw i18n keys on any screen (scan over page text); language setting restored to Auto afterwards. English dialogs (Diagnose/Copy/Install/History) not opened.
- Silent uninstall (`/S`): exit 0; install dir, registry entry and Start Menu link removed; app data (settings, DB, backups) kept; test projects untouched.
- Not verified: the interactive (non-silent) installer pages, per-machine install, upgrade-over-existing, WebView2 bootstrapper on a machine without WebView2, SmartScreen, signing.

## Native (egui) installer — 2026-12-09 (real, per-user, no elevation)
- Built with NSIS 3.13 (Tauri's cached copy): hub/installer/somnia-hub.nsi -> hub/dist/Somnia Hub_0.1.0_x64-setup.exe (5.8 MiB, unsigned).
- Silent install (/S) -> %LOCALAPPDATA%\Programs\Somnia Hub (exe 16.3 MiB, README), Start-menu shortcut, HKCU uninstall entry v0.1.0: OK.
- Installed exe launches (process alive after 5 s). Silent uninstall removes files, shortcut and registry; %APPDATA%\dev.somniahub.app kept: OK
  (uninstaller returns before finishing; wait a few seconds).
- Native UI screens verified by screenshot (ja/dark, en/light); 48 unit tests, clippy -D warnings clean.
- 2026-12-09 click-test attempt (computer-use) on the installed native build: window launched and rendered, but the harness could not
  keep Somnia Hub frontmost (Windows Terminal kept taking focus; open_application starts a new instance each call), so no real
  click was delivered. Dialog click-tests, drag&drop and IME remain UNVERIFIED. Idea: add a single-instance guard and/or egui_kittest tests.
- 2026-12-09 headless GUI tests (hub/tests/gui.rs, egui_kittest, real egui frames + synthetic clicks, English UI, temp data dir): 4 pass —
  empty state; "New from SDK" dialog opens and Cancel closes it; navigation reaches all pages; registered project listed, row "More" menu ->
  Properties dialog opens/closes; favorite star toggles and persists to SQLite. kittest's accessibility check forced accessible names on nav
  items, dialog fields/combos and the backup-count spinner (real a11y improvement). Mock-free but no real Unity involved.
- Single-instance guard (exclusive lock on instance.lock): 3 launches -> 1 process; lock released after kill. Verified with the release exe.
- Still UNVERIFIED: real mouse delivery on the installed exe (harness focus issue above), drag&drop, Japanese IME in text fields.
- 2026-12-09 GUI tests extended (hub/tests/gui.rs, now 9 pass, English UI, temp data, no real Unity): properties dialog saves tags (typed text -> SQLite);
  copy dialog creates a second registered project and the folder on disk; back up now -> Backups page -> Restore dialog (typed destination) -> restored
  project registered; Packages > Add: Git dependency written to manifest.json and packages-lock.json never created; editor-install dialog opens/cancels
  with no task started. Note: kittest text input needs a click (focus) before type_text. Real Unity editor install remains NOT run (needs user OK).
- 2026-12-09 taste-skill style UI review of the native app (applied to screenshots; the skill targets websites): fixed untranslated severity
  ("info" -> メモ/Note/警告/エラー), tight diagnostics dialog (footer no longer stretches the modal), projects toolbar hierarchy (title + primary action
  on row 1, search/filter/add on row 2, no wrapping at 1180), packages source column quieter (plain text for registry, accent badge only for
  git/local), Segoe UI Symbol fallback for icon glyphs. Re-verified: 48 unit + 9 GUI tests, clippy clean, final installer silent
  install -> launch -> uninstall OK (data kept).
- 2026-12-09 REAL Unity editor install via the app's service layer (hub/tests/real_editor.rs, ignored test; user approved): 6000.3.30f1,
  dry-run plan 4,207,776,656 bytes (4.2 GB), install through the official Unity CLI -> task Done at 100 % in ~188 s, editor then listed by discovery.
  Real Unity CLI, not mocked. Installed editor left in place (no uninstall done). Run: SOMNIA_EDITOR_VERSION=<v> [SOMNIA_EDITOR_INSTALL=1] cargo test --test real_editor -- --ignored --nocapture
- 2026-12-09 BUG fixed (user-reported): a console window flashed on every window focus (reload spawned `unity editors --json` etc. without
  CREATE_NO_WINDOW). All helper spawns now go through hub/src/procutil.rs. User confirmed the flashing is gone on the reinstalled build.
- 2026-12-09 manual check by the user on the installed native build: folder drag&drop onto the window works; Japanese IME input in the search
  field works. (Verified by hand, not automated.)

## private レジストリ認証 (2026-12-09)
- 実装: `hub/src/upmauth.rs`。認証情報は Unity 本体と同じ `%USERPROFILE%\.upmconfig.toml`（`[npmAuth."<url>"]` の `token` / `_auth`、`alwaysAuth = true`）に保存。他のセクション・コメントは保持。UI にはシークレットを返さない（url と種別のみ）。
- テスト（モック）: upmauth の set/list/header/remove 往復と不正入力拒否、ローカル TCP モックで `Authorization: Bearer` の送信と 401→`auth_required` の対応付け（unit 51 件・GUI 9 件通過、clippy 警告なし）。
- 未検証: 実在の private レジストリ（Verdaccio / GitHub Packages 等）に対する実通信、Unity 本体が書き込んだ設定の読み取り。トークンは平文保存（Unity 仕様）。

## 2026-12-09 UPM package manager rewrite (hub/src/pkgmgr.rs + Packages/"Manage project" screen)
Legend: REAL = real Unity 6000.3.28f1 / real registries / real GitHub; MOCK = local mock server or fixtures; GUI = egui_kittest synthetic clicks.
- Unit (MOCK/fixtures), 67 pass, clippy -D warnings clean: lock parsing; resolved vs pending vs indirect; manifest/lock version mismatch = pending; Git spec parsing (https/ssh/shorthand, ?path, #rev, http refused, `..` refused); package.json validation; local folder + .tgz inspection; change plan (add/update/downgrade/reinstall/remove, builtin-module block, indirect-removal block, dependents warning, SDK-required warning, Unity-version warning, registry op); scoped-registry routing (longest scope); atomic multi-op apply is all-or-nothing; stale-hash conflict; rollback restores manifest + lock (and removes a lock that did not exist); `unresolved_after`; Unity log error extraction; GitHub validation against a local mock (200 / 404 / bad JSON / non-GitHub).
- `tests/registries.rs` (service layer, temp dir): registry validation (http, no scopes, empty name, duplicate URL), edit/disable, persistence across a simulated restart, pins persistence, registering/editing/removing app registries leaves a project's manifest byte-identical.
- GUI `tests/gui.rs` (9 pass): local package flow Add > Check > "Review changes" > Apply: nothing written before confirmation, manifest gets a `file:` entry, packages-lock.json NOT created, Installed tab shows "Waiting for Unity".
- REAL network (`tests/real_net.rs`, ignored, 4 pass): Unity registry exact lookup (cinemachine, 90 versions) and confirmed no search endpoint; unknown package -> NotFound; OpenUPM search + lookup; GitHub validation: real UPM repo accepted, ordinary repo refused; unreachable host returns an Http error within the timeout.
- REAL Unity (`tests/real_pkg.rs`, ignored, all pass, Unity 6000.3.28f1 batch mode):
  * core: manifest-only edit reported unresolved; install timeline@1.8.12 -> lock Resolved + PackageCache entry; update to 1.8.13; downgrade; nonexistent package -> Unity exit 1, detected, rollback restores manifest+lock byte-identical; uninstall -> leaves lock.
  * service layer (what the UI calls): install task Done; stale manifest hash -> Failed `manifest_changed`, nothing written; impossible package in a 2-op batch -> whole batch rolled back; 2-package bulk update; reinstall (remove/resolve/add/resolve); a second project was byte-identical afterwards (independence).
  * Unity running: a headless Unity holding the project -> `pk_apply` refused with `project_open`, manifest untouched.
  * Offline/unreachable registry (connection refused): change fails in ~3 s with Unity's reason and is rolled back.
  * Full Somnium SDK project copy (TestRestored, 1307 asset files): `com.unity.ide.rider` 3.1.0 -> 3.1.2 through the app, ~100 s; resulting lock Resolved, 0 pending, **no existing Assets/.meta file changed, none added, ProjectSettings unchanged** (SDK files/GUIDs intact).
- Screenshots (real project, ja/en, dark): testdata/shots-pkg/ (header card, filters, update buttons, detail panel, registries).
- NOT verified: SDK behaviour inside the Unity Editor UI after the update (batch mode only; no GUI session); real private registry with credentials; network drop *during* a download (only connection-refused tested); Git package install through Unity (GitHub validation is real, but the Unity-side git fetch of an arbitrary repo was not run); non-GitHub Git hosts (unverified by design); .tgz install through Unity (inspection is tested, resolution is not); behaviour on macOS/Linux (Windows only).
- 2026-12-09 REAL Unity 6000.3.28f1, Git/.tgz/local sources through the service layer (`real_git_tgz_and_local_sources_install_through_unity`): local folder (lock source `local`), .tgz (`local-tarball`) and GitHub `mob-sakai/ParticleEffectForUGUI.git#4.15.1` (lock source `git`, fetched by Unity with real Git) all validated by the app, applied, resolved by Unity and shown Resolved (30 s total). Still not run: non-GitHub Git hosts, Git `?path=` subfolder, private registries, mid-download disconnect.
- 2026-12-09 REAL: Git subfolder package `Cysharp/UniTask.git?path=src/UniTask/Assets/Plugins/UniTask#2.5.10` validated, installed and resolved by Unity (lock source git). Remaining unverified: non-GitHub Git hosts, private registry with credentials, mid-download disconnect (no suitable credentials/hosts available here).
- 2026-12-09 REAL (Unity 6000.3.28f1, test project `testdata/pkgtest/SvcLil` only): `real_liltoon_from_openupm` — OpenUPM `jp.lilxyzw.liltoon` 2.4.1 added in one plan together with the OpenUPM scoped registry (scope `jp.lilxyzw`). Plan had no blocks; apply finished in 19.6 s; lock shows source=registry, 2.4.1, Resolved. Found and fixed a bug: `pk_plan` ignored registries added in the same batch when routing, so the plan was blocked with `version_not_found`.
- 2026-12-09 release exe rebuilt (`cargo build --release`) and NSIS installer rebuilt (`hub/dist/Somnia Hub_0.1.0_x64-setup.exe`, unsigned, not published, not installed).
## 2026-12-10 Packages made for a newer Unity (REAL Unity 2022.3.22f1, test project `testdata/pkgtest/UnityMismatch` only)
- Finding: Unity writes the lock file (package Resolved) and only then fails to compile, exit code 1. The app treated that as a failed resolve and rolled the install back.
- REAL `real_newer_unity_package_installs_with_a_warning`: `com.unity.behavior` 1.0.7 (declares 6000.0.16f1) stays installed, task Done with warning `unity_mismatch_errors`. A broken local package declaring 2019.4 still fails and rolls back.
- Unit: version comparison with `unityRelease`; only added/changed packages count. GUI: warning shown in the review dialog, Apply needs the acknowledgement.
- NOT verified: the warning on the real window (review dialog, package detail card, warning toast); only the GUI test covers the review dialog. Opening the resulting 2022.3 project in the Editor GUI.
- Regression, REAL Unity 6000.3.28f1: the other 9 `real_pkg` tests pass (the SDK one on a fresh extract of the SDK ZIP; the older extract already had the newest Rider). The auth test was skipped.
- 2026-12-10 FIXED (user report): adding a package when the project already lists the registry URL under other scopes said the version does not exist; the scope was never added. REAL `real_liltoon_from_openupm` now starts from that manifest (OpenUPM, `com.openupm`) and installs lilToon 2.4.1 through Unity.
- 2026-12-10 FIXED (user report): adding `com.poiyomi.toon` 10.0.32 (OpenUPM) failed with CS0246 `Thry` compile errors and rolled back. Cause: it names `com.poiyomi.thryeditor` only in `vpmDependencies`, which Unity ignores. The plan now adds such packages as direct UPM dependencies and lists them in the review dialog. REAL `real_poiyomi_brings_its_editor_package` (Unity 6000.3.28f1, test project `testdata/pkgtest/SvcPoi`): toon 10.0.32 + thryeditor 2.74.4 resolved, no compile errors. Unit: range matching. 80 unit, 16 GUI, 7 robustness, 1 registries pass; clippy clean. NOT verified: the new dialog notes on the real window; the user's own project.
- 2026-12-10 (user request) Prerequisite packages are asked about: the review dialog has a checkbox (on by default); unchecked, they and their registry scopes are left out and a warning is shown. 81 unit, 16 GUI, 7 robustness, 1 registries pass; clippy clean. Network GUI test `prerequisite_packages_are_asked_about_and_can_be_left_out` (real OpenUPM lookup, no Unity) passes both ways. Screenshot checked: ja, dark, isolated APPDATA. NOT verified: en and light screenshots. Also fixed the pre-apply text that said manifest.json was already updated.
- 2026-12-10 After the cleanup: 80 unit (legacy editing tests replaced by tests of the current apply path), 16 GUI, 7 robustness, 1 registries pass; clippy clean; network GUI prerequisite test passes; REAL Unity 6000.3.28f1 `real_poiyomi`, `real_liltoon`, `real_dependency` tests pass; installer builds (not installed).
- 2026-12-10 (user request) Dynamic Bone and Magica Cloth 2 can be added from Manage project > Add > Asset Store. REAL Unity 6000.3.28f1 `real_asset_store_import`, with the real downloads on this PC, on a minimal project and on a copy of the SDK test project (`testdata/pkgtest/SvcAsset`, `SvcAssetSdk`): both import; a truncated package fails and leaves nothing. A minimal project lacking built-in modules (Animation, Wind) gets compile errors and is rolled back. 82 unit, 17 GUI, 7 robustness, 1 registries pass; clippy clean. Screenshots: ja dark, en light (including the not-downloaded dialog). NOT verified: the confirm dialog and file picker by hand, a really not-purchased account, a custom Asset Store cache location, behaviour of the imported assets in play mode or on upload.
- 2026-12-10 (user request) "Check my Unity account" asks the signed-in Editor which supported assets were bought. REAL `real_asset_ownership` (Unity 6000.3.28f1, Unity Hub signed in): both owned, 16 s. 83 unit, 17 GUI, 7 robustness, 1 registries pass; clippy clean; ja screenshot of the tab. NOT verified: an account that has not bought them, signed-out and Hub-not-running paths, the button clicked by hand, other Unity versions.
- 2026-12-10 (user request) The account check no longer opens a window. REAL `real_asset_ownership` (Unity 6000.3.28f1, CLI 1.0.1 signed in): both owned, 15 s; no token found in the check project's files. NOT verified: with Unity Hub closed, signed out, a not-bought asset, the button clicked by hand.
- 2026-12-10 (user request) With both downloads moved out of the cache, the installed app showed "not downloaded", the check button returned "bought, not downloaded" for both within seconds, and Add showed the owned notice; nothing was added to a project; files restored (hashes match). Controls with the probe on a test project: no sign-in -> signed_out; signed in, ids that cannot be owned -> false. Still unverified: a real account that has not bought them, Unity Hub closed, signed-out CLI. Seen: opening Manage project right after start briefly says to add a project first.
- 2026-12-10 FIXED (user request): Manage project showed "Add a Unity project first" while the project list was still loading; it now shows a spinner. GUI test `manage_project_never_claims_there_is_no_project_while_loading` failed before the fix; 83 unit, 18 GUI, 7 robustness, 1 registries pass; clippy clean. Not checked on the real window.
- 2026-12-11 The folder of kept SDK originals was never shown (the localized integrity message dropped it); now a dialog. MOCK: GUI test `failed_sdk_update_keeps_the_originals_folder_on_screen` (injected task failure), 85 unit and 19 GUI pass (2 ignored); clippy clean. Screenshots: ja dark, en light (sample path, isolated APPDATA). NOT verified: a real failed update in Unity, the open/copy buttons clicked by hand.
- 2026-12-11 `review/prs-debug` (PR 1 + PR 2 + fixes): clippy clean; 90 unit, 19 GUI (2 ignored), 7 robustness, 1 registries pass. MOCK only, no real Unity project. FIXED: backups holding aux.png / con.mat / COM1.cs / nul.txt / lpt1 could not be restored (reproduced first, rejecting line confirmed with `dap`); a panicking task stayed "Running" (test failed without the fix); CRLF manifest.json became LF. One full run failed 13 GUI tests on the 5 s wait; three GUI reruns and a second full run passed.
- 2026-12-11 REAL (branch review/prs-debug, PR 4): official SDK ZIP extract, inspect, backup/verify/restore byte-identical (1348 files, 375 MB). `real_pkg` 10/10: 9 on Unity 6000.3.28f1, `real_newer_unity_package_installs_with_a_warning` on 2022.3.22f1 (it needs an older editor; it fails on 6000.3.28f1 because behavior 1.0.7 does not compile there). On a copy of the SDK project: aux.png/con.mat/COM1.cs.txt/nul.txt/lpt1 survived backup+restore, and a package change resolved by Unity left manifest.json fully CRLF. Not run: private Git repo and the two Asset Store tests (they use accounts), clicking in the real window, a failed SDK update, the panic path (unit test only).
- 2026-12-11 Pre-push debug pass: clippy clean; 90 unit, 19 GUI (2 ignored), 7 robustness, 1 registries pass. GUI timeouts REPRODUCED with a 7 s stand-in Unity CLI (14 of 19) and fixed in the tests; one more flaky wait (remove plan) hardened, cause inferred. Screenshots with isolated app data (ja dark, en light) show no layout fault. NOT tested: the SDK-update fingerprint change (no test reaches that path).
