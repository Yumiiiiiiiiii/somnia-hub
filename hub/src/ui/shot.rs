//! Developer aid: with `SOMNIA_SHOT_DIR` set the app visits pages in `SOMNIA_SHOT_PAGES` (comma list) and saves a
//! PNG of each, then exits. Used to check the real UI without driving the mouse.
use super::{App, Page};
use eframe::egui;

pub struct Shooter {
    dir: std::path::PathBuf,
    pages: Vec<String>,
    idx: usize,
    started: Option<f64>,
    requested: bool,
    done: std::sync::Arc<std::sync::atomic::AtomicBool>,
    applied: bool,
}

impl Shooter {
    pub fn from_env() -> Option<Shooter> {
        let dir = std::env::var_os("SOMNIA_SHOT_DIR")?;
        let pages = std::env::var("SOMNIA_SHOT_PAGES").unwrap_or_else(|_| "projects,editors,sdk,packages,backups,downloads,settings".into());
        Some(Shooter { dir: dir.into(), pages: pages.split(',').map(str::to_string).collect(), idx: 0, started: None, requested: false, done: Default::default(), applied: false })
    }
}

fn page_of(name: &str) -> Option<Page> {
    Some(match name {
        "projects" => Page::Projects,
        "editors" => Page::Editors,
        "sdk" => Page::Sdk,
        "packages" => Page::Packages,
        "backups" => Page::Backups,
        "downloads" => Page::Downloads,
        "settings" => Page::Settings,
        _ => return None,
    })
}

impl App {
    pub fn drive_shots(&mut self, ctx: &egui::Context) {
        let Some(mut sh) = self.shooter.take() else { return };
        if !sh.applied {
            sh.applied = true;
            let mut st = self.settings();
            if let Ok(v) = std::env::var("SOMNIA_SHOT_LANG") { st.language = v; }
            if let Ok(v) = std::env::var("SOMNIA_SHOT_THEME") { st.theme = v; }
            // in memory only: never written to settings.json
            self.lang = crate::i18n::Lang::resolve(&st.language);
            super::theme::apply(&self.ctx, &st.theme);
            self.last_theme = st.theme.clone();
            *self.st.settings.lock().unwrap() = st;
        }
        let now = ctx.input(|i| i.time);
        if sh.requested && sh.done.load(std::sync::atomic::Ordering::SeqCst) {
            sh.idx += 1;
            sh.started = None;
            sh.requested = false;
            sh.done.store(false, std::sync::atomic::Ordering::SeqCst);
        }
        if sh.idx >= sh.pages.len() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        match sh.started {
            None => {
                let name = sh.pages[sh.idx].clone();
                if name == "packages-reg" {
                    self.go(Page::Packages);
                    self.pk.tab = super::packages::Tab::Registries;
                } else if name == "dlg-asset" {
                    self.open_dialog(super::dialogs::Dialog::AssetMissing { project: String::new(), id: "242307", owned: false });
                } else if name == "dlg-kept" {
                    // sample text only, to check the layout with a long path
                    self.open_dialog(super::dialogs::Dialog::originals_kept(
                        "SomniumSpaceSDK".into(),
                        "C:\\Users\\you\\Documents\\Unity Projects\\.somnia-update-3f9c1a7e-5b2d-4c8e-9a41-7d6e2f0b8c53\\old\nintegrity check failed: Access is denied. (os error 5); the rollback was incomplete",
                    ));
                } else if let Some(p) = page_of(&name) {
                    if let Ok(project) = std::env::var("SOMNIA_SHOT_PROJECT") {
                        let _ = crate::service::add_project(&self.st, project);
                    }
                    self.go(p);
                } else if name == "dlg-plan" {
                    // a real plan (registry lookup included) for the test project in SOMNIA_SHOT_PROJECT; nothing is applied
                    self.go(Page::Projects);
                    if let Ok(p) = std::env::var("SOMNIA_SHOT_PROJECT") {
                        let _ = crate::service::add_project(&self.st, p);
                        let first = self.st.db.lock().unwrap().list_projects().ok().and_then(|l| l.into_iter().next());
                        if let Some(r) = first {
                            let url = "https://package.openupm.com";
                            let reg = crate::pkgmgr::registry_op(url, "com.poiyomi.toon", &[], None).map(|s| (crate::pkgmgr::Op::Registry(s), None));
                            let set = (crate::pkgmgr::Op::Set { name: "com.poiyomi.toon".into(), version: "10.0.32".into() }, None);
                            self.pk_review_in(r.id, reg.into_iter().chain([set]).collect());
                        }
                    }
                } else if let Some(d) = name.strip_prefix("dlg-") {
                    self.go(Page::Projects);
                    self.shot_dialog(d);
                }
                sh.started = Some(now);
            }
            Some(t0) if now - t0 > 2.5 && !sh.requested => {
                let path = sh.dir.join(format!("{}.png", sh.pages[sh.idx]));
                let _ = std::fs::create_dir_all(&sh.dir);
                let done = sh.done.clone();
                let cb = egui::ScreenshotCallback::new(move |img: std::sync::Arc<egui::ColorImage>| {
                    let (w, h) = (img.width() as u32, img.height() as u32);
                    let rgba: Vec<u8> = img.pixels().iter().flat_map(|c| c.to_array()).collect();
                    if let Some(buf) = image::RgbaImage::from_raw(w, h, rgba) {
                        let _ = buf.save(path);
                    }
                    done.store(true, std::sync::atomic::Ordering::SeqCst);
                });
                ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(cb));
                sh.requested = true;
            }
            _ => {}
        }
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
        self.shooter = Some(sh);
    }
}

impl App {
    fn shot_dialog(&mut self, name: &str) {
        use super::dialogs::{Dialog, OpMode};
        let st = self.settings();
        let first = self.projects.as_ref().and_then(|p| p.first().cloned());
        let d = match (name, first) {
            ("new", _) => Dialog::new_project(&st),
            ("install", _) => Dialog::install(self),
            ("props", Some(p)) => Dialog::props(p),
            ("copy", Some(p)) => Dialog::ops(OpMode::Copy, p, &st),
            ("diag", Some(p)) => Dialog::diag(self, p),
            ("restore", _) => match self.backups.as_ref().and_then(|b| b.first().cloned()) {
                Some(b) => Dialog::restore(b, &st),
                None => return,
            },
            _ => return,
        };
        self.open_dialog(d);
    }
}
