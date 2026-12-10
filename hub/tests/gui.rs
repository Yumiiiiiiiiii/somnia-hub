//! Headless GUI tests: drive the real egui app with egui_kittest (accessibility tree + synthetic clicks).
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use somnia_hub::{db, service::AppState, settings, tasks::TaskHub, ui::App};
use std::sync::{Arc, Mutex};

struct Fixture {
    _dir: tempfile::TempDir,
    _rt: tokio::runtime::Runtime,
    st: Arc<AppState>,
}

fn fixture(with_project: bool) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let paths = settings::AppPaths::under(&dir.path().join("data"));
    paths.ensure().unwrap();
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    // Not the PC's real Unity CLI: when that one is slow, every test that lists projects times out. `where.exe`
    // returns at once with nothing usable, so editors come from the folder scan alone.
    let cli = std::env::var_os("SystemRoot").map(|r| std::path::PathBuf::from(r).join("System32/where.exe"));
    let s = settings::Settings { language: "en".into(), theme: "dark".into(), unity_cli_path: cli, ..Default::default() };
    let st = Arc::new(AppState {
        settings: Mutex::new(s),
        db: Mutex::new(db::Db::open(&paths.data.join("t.db")).unwrap()),
        paths,
        tasks: TaskHub::default(),
        last_sdk_remote: Mutex::new(None),
        rt: rt.handle().clone(),
    });
    if with_project {
        let p = dir.path().join("ZetaProj");
        std::fs::create_dir_all(p.join("Assets")).unwrap();
        std::fs::create_dir_all(p.join("ProjectSettings")).unwrap();
        std::fs::create_dir_all(p.join("Packages")).unwrap();
        std::fs::write(p.join("ProjectSettings/ProjectVersion.txt"), "m_EditorVersion: 6000.3.28f1\n").unwrap();
        std::fs::write(p.join("Packages/manifest.json"), "{\"dependencies\":{}}").unwrap();
        somnia_hub::service::add_project(&st, p.to_string_lossy().to_string()).unwrap();
    }
    Fixture { _dir: dir, _rt: rt, st }
}

fn harness(f: &Fixture) -> Harness<'static, Option<App>> {
    let mut h = Harness::builder().with_size(egui::vec2(1180.0, 760.0)).build_ui_state(
        |ui, app: &mut Option<App>| {
            if let Some(a) = app {
                a.frame(ui)
            }
        },
        None,
    );
    // the app must install its fonts on the harness' own context
    *h.state_mut() = Some(App::with_ctx(h.ctx.clone(), f.st.clone()));
    h.run_steps(3);
    h
}

use eframe::egui;

/// Text may be exposed as a node label (buttons) or value (labels).
fn has(h: &Harness<'static, Option<App>>, text: &str) -> bool {
    h.query_all(egui_kittest::kittest::by().label_contains(text)).next().is_some() || h.query_all(egui_kittest::kittest::by().value(text)).next().is_some()
}

/// Run frames until `text` appears (background jobs finish asynchronously), or fail after 5 s.
fn wait_for(h: &mut Harness<'static, Option<App>>, text: &str) {
    for _ in 0..100 {
        h.run_steps(3);
        if has(h, text) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    panic!("timed out waiting for {text:?}");
}

fn settle(h: &mut Harness<'static, Option<App>>) {
    for _ in 0..10 {
        std::thread::sleep(std::time::Duration::from_millis(80));
        h.run_steps(3);
    }
}

#[test]
fn empty_state_and_new_project_dialog_open_and_cancel() {
    let f = fixture(false);
    let mut h = harness(&f);
    wait_for(&mut h, "No projects yet");
    assert!(has(&h, "No projects yet"), "empty state shown");
    h.get_by_label("＋ New from SDK").click();
    settle(&mut h);
    assert!(has(&h, "New project from the official SDK"), "dialog opened");
    h.get_by_label("Cancel").click();
    settle(&mut h);
    assert!(!has(&h, "New project from the official SDK"), "dialog closed");
}

#[test]
fn navigation_reaches_every_page() {
    let f = fixture(false);
    let mut h = harness(&f);
    for (nav, marker) in [("Unity Editors", "Install editor"), ("SDK Manager", "Official SDK project"), ("Backups", "Backups"), ("Downloads", "Downloads"), ("Settings", "Language")] {
        h.get_by_label(nav).click();
        settle(&mut h);
        assert!(has(&h, marker), "page {nav} shows {marker}");
    }
}

#[test]
fn project_row_is_listed_and_properties_dialog_works() {
    let f = fixture(true);
    let mut h = harness(&f);
    wait_for(&mut h, "ZetaProj");
    assert!(has(&h, "ZetaProj"), "registered project listed");
    h.get_by_label("More").click();
    settle(&mut h);
    h.get_by_label_contains("Properties").click();
    settle(&mut h);
    assert!(has(&h, "Project properties"), "properties dialog opened");
    h.get_by_label("Cancel").click();
    settle(&mut h);
    assert!(!has(&h, "Project properties"));
}




#[test]
fn favorite_star_toggles_and_persists() {
    let f = fixture(true);
    let mut h = harness(&f);
    wait_for(&mut h, "ZetaProj");
    h.get_by_label("Favorite").click();
    wait_for(&mut h, "Remove favorite");
    let rows = f.st.db.lock().unwrap().list_projects().unwrap();
    assert!(rows.iter().any(|r| r.favorite), "favorite flag stored in the database");
}

fn menu_item(h: &mut Harness<'static, Option<App>>, item: &str) {
    wait_for(h, "ZetaProj");
    h.get_by_label("More").click();
    settle(h);
    h.get_by_label_contains(item).click();
    settle(h);
}

fn wait_until(h: &mut Harness<'static, Option<App>>, what: &str, cond: impl Fn() -> bool) {
    for _ in 0..200 {
        h.run_steps(3);
        if cond() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    panic!("timed out waiting for {what}");
}

#[test]
fn properties_save_updates_tags() {
    let f = fixture(true);
    let mut h = harness(&f);
    menu_item(&mut h, "Properties");
    h.get_by_label("Tags (comma separated)").click();
    settle(&mut h);
    h.get_by_label("Tags (comma separated)").type_text("alpha, beta");
    settle(&mut h);
    h.get_by_label("Save").click();
    let st = f.st.clone();
    wait_until(&mut h, "tags saved", move || st.db.lock().unwrap().list_projects().unwrap().iter().any(|r| r.tags == vec!["alpha".to_string(), "beta".to_string()]));
}

#[test]
fn copy_dialog_creates_a_second_registered_project() {
    let f = fixture(true);
    let mut h = harness(&f);
    menu_item(&mut h, "Copy");
    assert!(has(&h, "Copy project"));
    h.get_by_label("Copy").click();
    let st = f.st.clone();
    wait_until(&mut h, "copy registered", move || st.db.lock().unwrap().list_projects().unwrap().len() == 2);
    assert!(f._dir.path().join("ZetaProj-copy/Assets").is_dir(), "copied folder exists on disk");
}

#[test]
fn backup_then_restore_through_the_ui() {
    let f = fixture(true);
    let mut h = harness(&f);
    menu_item(&mut h, "Back up now");
    let bdir = f.st.paths.data.join("backups");
    let any_zip = move || std::fs::read_dir(&bdir).map(|d| d.flatten().any(|e| e.path().extension().is_some_and(|x| x == "zip"))).unwrap_or(false);
    wait_until(&mut h, "backup zip", any_zip);
    h.get_by_label("Backups").click();
    wait_for(&mut h, "Restore…");
    h.get_by_label("Restore…").click();
    settle(&mut h);
    assert!(has(&h, "Restore backup"));
    let target = f._dir.path().join("restored-here");
    std::fs::create_dir_all(&target).unwrap();
    h.get_by_label("Restore into").click();
    settle(&mut h);
    h.get_by_label("Restore into").type_text(&target.to_string_lossy());
    settle(&mut h);
    h.get_by_label("Restore").click();
    let st = f.st.clone();
    wait_until(&mut h, "restored project registered", move || st.db.lock().unwrap().list_projects().unwrap().len() == 2);
    assert!(target.join("ZetaProj-restored/Assets").is_dir() || std::fs::read_dir(&target).unwrap().count() > 0, "restored files on disk");
}


#[test]
fn packages_add_local_package_reviews_then_writes_manifest_only_and_stays_pending() {
    let f = fixture(true);
    let pkg = f._dir.path().join("mypkg");
    std::fs::create_dir_all(&pkg).unwrap();
    std::fs::write(pkg.join("package.json"), r#"{"name":"com.example.demo","version":"0.3.0","displayName":"Demo Pkg"}"#).unwrap();
    let mut h = harness(&f);
    wait_for(&mut h, "ZetaProj");
    h.query_all(egui_kittest::kittest::by().label("Manage project")).next().unwrap().click();
    wait_for(&mut h, "Installed");
    h.get_by_label("Add").click();
    wait_for(&mut h, "From Git, a folder or a .tgz");
    h.get_by_label("From Git, a folder or a .tgz").click();
    let field = "Git URL, owner/repo, folder or .tgz path";
    wait_for(&mut h, field);
    h.get_by_label(field).click();
    settle(&mut h);
    h.get_by_label(field).type_text(&pkg.to_string_lossy());
    settle(&mut h);
    h.get_by_label("Check").click();
    wait_for(&mut h, "package.json found: com.example.demo 0.3.0");
    let manifest = f._dir.path().join("ZetaProj/Packages/manifest.json");
    // nothing is written before the review is confirmed
    assert!(!std::fs::read_to_string(&manifest).unwrap().contains("com.example.demo"));
    h.get_by_label("Add…").click();
    wait_for(&mut h, "Review changes");
    // never launch a real Unity from a test
    if has(&h, "Let Unity resolve right after (recommended)") {
        h.get_by_label("Let Unity resolve right after (recommended)").click();
        settle(&mut h);
    }
    assert!(!std::fs::read_to_string(&manifest).unwrap().contains("com.example.demo"), "still not written while reviewing");
    h.get_by_label("Apply").click();
    let m2 = manifest.clone();
    wait_until(&mut h, "manifest updated", move || std::fs::read_to_string(&m2).unwrap_or_default().contains("com.example.demo"));
    let text = std::fs::read_to_string(&manifest).unwrap();
    assert!(text.contains("\"com.example.demo\": \"file:"), "{text}");
    assert!(!f._dir.path().join("ZetaProj/Packages/packages-lock.json").exists(), "lock file never written by this app");
    // the package must NOT look installed: Unity has not resolved it
    h.get_by_label("Installed").click();
    wait_for(&mut h, "Waiting for Unity");
}

#[test]
fn package_for_a_newer_unity_is_warned_about_and_can_still_be_added() {
    let f = fixture(true);
    let pkg = f._dir.path().join("newpkg");
    std::fs::create_dir_all(&pkg).unwrap();
    std::fs::write(pkg.join("package.json"), r#"{"name":"com.example.newer","version":"1.0.0","unity":"6000.9"}"#).unwrap();
    let mut h = harness(&f);
    wait_for(&mut h, "ZetaProj");
    h.query_all(egui_kittest::kittest::by().label("Manage project")).next().unwrap().click();
    wait_for(&mut h, "Installed");
    h.get_by_label("Add").click();
    wait_for(&mut h, "From Git, a folder or a .tgz");
    h.get_by_label("From Git, a folder or a .tgz").click();
    let field = "Git URL, owner/repo, folder or .tgz path";
    wait_for(&mut h, field);
    h.get_by_label(field).click();
    settle(&mut h);
    h.get_by_label(field).type_text(&pkg.to_string_lossy());
    settle(&mut h);
    h.get_by_label("Check").click();
    wait_for(&mut h, "package.json found: com.example.newer 1.0.0");
    h.get_by_label("Add…").click();
    wait_for(&mut h, "Review changes");
    wait_for(&mut h, "Made for Unity 6000.9 or newer; this project uses 6000.3.28f1. It can still be installed, but may cause compile errors.");
    settle(&mut h); // the dialog moves until its size is known; an earlier click misses
    if has(&h, "Let Unity resolve right after (recommended)") {
        h.get_by_label("Let Unity resolve right after (recommended)").click();
        settle(&mut h);
    }
    let manifest = f._dir.path().join("ZetaProj/Packages/manifest.json");
    // the warning has to be accepted first
    h.get_by_label("Apply").click();
    settle(&mut h);
    assert!(!std::fs::read_to_string(&manifest).unwrap().contains("com.example.newer"));
    h.get_by_label("I understand the warnings above").click();
    settle(&mut h);
    h.get_by_label("Apply").click();
    wait_until(&mut h, "manifest updated", move || std::fs::read_to_string(&manifest).unwrap_or_default().contains("com.example.newer"));
}

/// Real OpenUPM lookup (network): `cargo test --test gui prerequisite -- --ignored`
#[test]
#[ignore]
fn prerequisite_packages_are_asked_about_and_can_be_left_out() {
    use somnia_hub::pkgmgr::{self, Op};
    let f = fixture(true);
    let id = f.st.db.lock().unwrap().list_projects().unwrap()[0].id.clone();
    let manifest = f._dir.path().join("ZetaProj/Packages/manifest.json");
    for add in [false, true] {
        std::fs::write(&manifest, "{\"dependencies\":{}}").unwrap();
        let mut h = harness(&f);
        wait_for(&mut h, "ZetaProj");
        let reg = pkgmgr::registry_op("https://package.openupm.com", "com.poiyomi.toon", &[], None).unwrap();
        let ops = vec![(Op::Registry(reg), None), (Op::Set { name: "com.poiyomi.toon".into(), version: "10.0.32".into() }, None)];
        h.state_mut().as_mut().unwrap().pk_review_in(id.clone(), ops);
        wait_for(&mut h, "This needs other packages as well: com.poiyomi.thryeditor");
        settle(&mut h); // the dialog moves until its size is known; an earlier click misses
        if has(&h, "Let Unity resolve right after (recommended)") {
            h.get_by_label("Let Unity resolve right after (recommended)").click();
            settle(&mut h);
        }
        if !add {
            h.get_by_label("Add the required packages too (recommended)").click();
            settle(&mut h);
            assert!(has(&h, "Without them the project may not compile"));
        }
        h.get_by_label("Apply").click();
        let before = f.st.tasks.snapshot().len();
        let st = f.st.clone();
        wait_until(&mut h, "apply finished", move || st.tasks.snapshot().len() > before && st.tasks.running_count() == 0);
        let task = f.st.tasks.snapshot().pop().unwrap();
        assert!(task.state == somnia_hub::tasks::TaskState::Done, "{:?}", task.error);
        let text = std::fs::read_to_string(&manifest).unwrap();
        assert_eq!(text.contains("com.poiyomi.thryeditor"), add, "{text}");
    }
}

#[test]
fn editor_install_dialog_opens_and_cancels_without_installing() {
    let f = fixture(false);
    let mut h = harness(&f);
    h.get_by_label("Unity Editors").click();
    wait_for(&mut h, "Install editor");
    h.get_by_label("Install editor").click();
    wait_for(&mut h, "Install a Unity Editor");
    h.get_by_label("Cancel").click();
    settle(&mut h);
    assert!(!has(&h, "Install a Unity Editor"));
    assert_eq!(f.st.tasks.running_count(), 0, "nothing was started");
}

fn rss_mb() -> f64 {
    let mut s = sysinfo::System::new();
    let pid = sysinfo::get_current_pid().unwrap();
    s.refresh_processes(sysinfo::ProcessesToUpdate::Some(&[pid]), true);
    s.process(pid).map(|p| p.memory() as f64 / 1048576.0).unwrap_or(0.0)
}

/// Endurance: 300 rounds through every page must not grow memory without bound or slow down.
#[test]
#[ignore]
fn endurance_navigation_does_not_leak_or_slow_down() {
    let f = fixture(true);
    let mut h = harness(&f);
    let all = ["Unity Editors", "SDK Manager", "Manage project", "Backups", "Downloads", "Settings", "Projects"];
    let pages: Vec<&str> = match std::env::var("PAGES").ok().as_deref() { Some("static") => vec!["Downloads", "Settings"], Some(one) if one != "all" => vec![Box::leak(one.to_string().into_boxed_str()) as &str, "Settings"], _ => all.to_vec() };
    let round = |h: &mut Harness<'static, Option<App>>| {
        for p in pages.iter() {
            h.get_by_label(p).click();
            h.run_steps(4);
            std::thread::sleep(std::time::Duration::from_millis(std::env::var("PACE_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(0)));
        }
    };
    for _ in 0..20 {
        round(&mut h); // warm up caches and fonts
    }
    let (m0, t0) = (rss_mb(), std::time::Instant::now());
    for _ in 0..20 {
        round(&mut h);
    }
    let first = t0.elapsed();
    for _ in 0..std::env::var("ROUNDS").ok().and_then(|v| v.parse().ok()).unwrap_or(260) {
        round(&mut h);
    }
    let (m1, t1) = (rss_mb(), std::time::Instant::now());
    for _ in 0..20 {
        round(&mut h);
    }
    let last = t1.elapsed();
    println!("rss {m0:.1} MB -> {m1:.1} MB; 20 rounds: first {first:?}, last {last:?}");
    assert!(m1 - m0 < 40.0, "memory grew {:.1} MB over 260 rounds", m1 - m0);
    assert!(last < first * 3, "navigation slowed down: {first:?} -> {last:?}");
}

/// Keyboard only: Tab reaches the "New from SDK" button, Space/Enter opens the dialog, Escape closes it.
#[test]
fn keyboard_only_open_and_close_dialog() {
    let f = fixture(false);
    let mut h = harness(&f);
    wait_for(&mut h, "No projects yet");
    let mut opened = false;
    for _ in 0..40 {
        h.key_press(egui::Key::Tab);
        h.run_steps(2);
        let focused = h.query_all(egui_kittest::kittest::by().label_contains("New from SDK")).any(|n| n.is_focused());
        if focused {
            h.key_press(egui::Key::Enter);
            settle(&mut h);
            opened = has(&h, "New project from the official SDK");
            break;
        }
    }
    assert!(opened, "Tab order must reach the primary button and Enter must activate it");
    h.key_press(egui::Key::Escape);
    settle(&mut h);
    assert!(!has(&h, "New project from the official SDK"), "Escape must close the dialog");
}

/// Layout at the app's minimum window (860x560 points) for several DPI scales: nothing important may leave the window.
#[test]
fn key_controls_stay_inside_the_minimum_window_at_every_dpi_scale() {
    for ppp in [1.0_f32, 1.25, 1.5, 2.0, 3.0] {
        let f = fixture(true);
        let mut h = Harness::builder().with_size(egui::vec2(860.0, 560.0)).with_pixels_per_point(ppp).build_ui_state(
            |ui, app: &mut Option<App>| {
                if let Some(a) = app {
                    a.frame(ui)
                }
            },
            None,
        );
        *h.state_mut() = Some(App::with_ctx(h.ctx.clone(), f.st.clone()));
        h.run_steps(3);
        h.query_all(egui_kittest::kittest::by().label("Manage project")).next().unwrap().click();
        settle(&mut h);
        wait_for(&mut h, "Open in Explorer");
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(860.0, 560.0));
        for label in ["Projects", "Manage project", "Settings", "Installed", "Add", "Registries", "Refresh", "Open in Explorer", "Third-party", "Check for updates", "Open in Unity", "Back up"] {
            let nodes: Vec<_> = h.query_all(egui_kittest::kittest::by().label(label)).collect();
            assert!(!nodes.is_empty(), "ppp {ppp}: {label} not found");
            for n in nodes {
                let r = n.rect();
                assert!(screen.contains_rect(r.shrink(0.5)), "ppp {ppp}: {label} at {r:?} leaves the {screen:?} window");
            }
        }
    }
}

/// Add and Registries tabs at the minimum window: no visible text/control may run past the right edge.
#[test]
fn add_and_registries_tabs_do_not_overflow_the_minimum_window() {
    use egui_kittest::kittest::NodeT;
    let f = fixture(true);
    let mut h = Harness::builder().with_size(egui::vec2(860.0, 560.0)).build_ui_state(|ui, app: &mut Option<App>| { if let Some(a) = app { a.frame(ui) } }, None);
    *h.state_mut() = Some(App::with_ctx(h.ctx.clone(), f.st.clone()));
    h.run_steps(3);
    h.query_all(egui_kittest::kittest::by().label("Manage project")).next().unwrap().click();
    settle(&mut h);
    wait_for(&mut h, "Open in Explorer");
    for tab in ["Add", "Registries"] {
        h.get_by_label(tab).click();
        settle(&mut h);
        let mut bad = vec![];
        for n in h.root().children_recursive() {
            let Some(r) = n.accesskit_node().bounding_box() else { continue };
            let name = n.accesskit_node().label().unwrap_or_default().to_string();
            if r.x1 > 861.0 && !name.is_empty() {
                bad.push(format!("{name:?} {r:?}"));
            }
        }
        assert!(bad.is_empty(), "{tab}: past the right edge: {bad:#?}");
    }
}

/// Every main page at the minimum window: nothing named may stick out past the right edge.
#[test]
fn every_page_fits_the_minimum_window_width() {
    use egui_kittest::kittest::NodeT;
    let f = fixture(true);
    let mut h = Harness::builder().with_size(egui::vec2(860.0, 560.0)).build_ui_state(|ui, app: &mut Option<App>| { if let Some(a) = app { a.frame(ui) } }, None);
    *h.state_mut() = Some(App::with_ctx(h.ctx.clone(), f.st.clone()));
    h.run_steps(3);
    for page in ["Projects", "Unity Editors", "SDK Manager", "Backups", "Downloads", "Settings"] {
        h.query_all(egui_kittest::kittest::by().label(page)).next().expect("nav item").click();
        settle(&mut h);
        let bad: Vec<String> = h
            .root()
            .children_recursive()
            .filter_map(|n| {
                let r = n.accesskit_node().bounding_box()?;
                let name = n.accesskit_node().label().unwrap_or_default().to_string();
                (r.x1 > 861.0 && !name.is_empty()).then(|| format!("{name:?} {r:?}"))
            })
            .collect();
        assert!(bad.is_empty(), "{page}: past the right edge: {bad:#?}");
    }
}

/// One obvious action per package row; version picker and remove live in the row menu, and Remove still goes through the review dialog.
#[test]
fn row_menu_holds_remove_and_goes_through_the_review_dialog() {
    let f = fixture(true);
    std::fs::write(f._dir.path().join("ZetaProj/Packages/manifest.json"), "{\"dependencies\":{\"com.example.foo\":\"1.0.0\"}}").unwrap();
    let mut h = harness(&f);
    h.query_all(egui_kittest::kittest::by().label("Manage project")).next().unwrap().click();
    settle(&mut h);
    wait_for(&mut h, "com.example.foo");
    assert!(h.query_all(egui_kittest::kittest::by().label("Remove")).next().is_none(), "Remove is not a loose button on the row");
    h.query_all(egui_kittest::kittest::by().label("More actions")).next().unwrap().click();
    settle(&mut h);
    wait_for(&mut h, "Remove");
    h.get_by_label("Remove").click();
    // the plan is worked out in the background, so wait for it rather than for a fixed time
    for _ in 0..100 {
        settle(&mut h);
        if has(&h, "Review changes") || has(&h, "Apply") {
            return;
        }
    }
    panic!("a review dialog opens instead of removing at once");
}

/// Settings exposes the Unity CLI path and extra editor folders (previously stored but unreachable).
#[test]
fn settings_has_unity_cli_and_editor_folder_controls() {
    let f = fixture(false);
    f.st.settings.lock().unwrap().unity_cli_path = None; // this page shows the not-chosen state
    let mut h = harness(&f);
    h.query_all(egui_kittest::kittest::by().label("Settings")).last().unwrap().click();
    settle(&mut h);
    wait_for(&mut h, "Extra editor folders");
    assert!(has(&h, "Add folder…") && has(&h, "Found automatically"));
}

#[test]
fn asset_store_tab_shows_what_is_downloaded_and_sends_the_rest_to_the_store() {
    let f = fixture(true);
    // a cache with only Dynamic Bone in it, in the store's package format
    let json = r#"{"id":"16743","version":"1.3.4"}"#;
    let mut b = vec![0x1f, 0x8b, 8, 4, 0, 0, 0, 0, 0, 0];
    b.extend((json.len() as u16 + 4).to_le_bytes());
    b.extend(b"A$");
    b.extend((json.len() as u16).to_le_bytes());
    b.extend(json.as_bytes());
    let cache = f._dir.path().join("cache");
    std::fs::create_dir_all(cache.join("Will Hong/Tools")).unwrap();
    std::fs::write(cache.join("Will Hong/Tools/Dynamic Bone.unitypackage"), b).unwrap();
    // SAFETY: only this test reads asset downloads; the others never depend on the variable
    unsafe { std::env::set_var("ASSETSTORE_CACHE_PATH", &cache) };

    let mut h = harness(&f);
    wait_for(&mut h, "ZetaProj");
    h.query_all(egui_kittest::kittest::by().label("Manage project")).next().unwrap().click();
    wait_for(&mut h, "Installed");
    h.get_by_label("Add").click();
    wait_for(&mut h, "Asset Store");
    h.get_by_label("Asset Store").click();
    wait_for(&mut h, "Downloaded, version 1.3.4");
    assert!(has(&h, "Not downloaded on this PC"));

    settle(&mut h);
    h.get_by_label("Add Magica Cloth 2").click();
    let mut opened = false;
    for _ in 0..6 {
        h.step();
        opened |= h.output().platform_output.commands.iter().any(|c| matches!(c, egui::OutputCommand::OpenUrl(u) if u.url.ends_with("/242307")));
    }
    assert!(opened, "the store page is opened");
    wait_for(&mut h, "No downloaded copy found");
}

#[test]
fn manage_project_never_claims_there_is_no_project_while_loading() {
    let f = fixture(true);
    let mut h = harness(&f);
    wait_for(&mut h, "ZetaProj");
    h.query_all(egui_kittest::kittest::by().label("Manage project")).next().unwrap().click();
    for _ in 0..60 {
        h.step();
        assert!(!has(&h, "Add a Unity project first"), "shown although a project is registered");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    wait_for(&mut h, "Installed");
}

/// The folder holding the user's original SDK files must stay on screen until dismissed.
#[test]
fn failed_sdk_update_keeps_the_originals_folder_on_screen() {
    use somnia_hub::{error::AppError, tasks::TaskCtx};
    let f = fixture(false);
    let mut h = harness(&f);
    let cancel = f.st.tasks.register("t1", "sdk_update", "ZetaProj");
    let task = TaskCtx { app: f.st.clone(), id: "t1".into(), kind: "sdk_update".into(), title: "ZetaProj".into(), cancel };
    task.finish(&Err(AppError::OriginalsKept { dir: "D:/work/.somnia-update-1/old".into(), cause: "locked".into() }));
    wait_for(&mut h, "D:/work/.somnia-update-1/old");
    h.key_press(egui::Key::Escape);
    settle(&mut h);
    assert!(has(&h, "D:/work/.somnia-update-1/old"), "Esc does not dismiss it");
    h.get_by_label("Close").click();
    settle(&mut h);
    assert!(!has(&h, "D:/work/.somnia-update-1/old"), "closed by its button");
}
