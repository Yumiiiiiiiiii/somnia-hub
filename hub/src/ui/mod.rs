//! Native UI (egui). `App` owns all UI state; screens are `impl App` blocks in sibling modules.
//! Backend calls run on the tokio runtime and report back through `jobs`, polled once per frame.
mod backups;
mod dialogs;
mod editors;
mod packages;
mod projects;
mod sdk_downloads_settings;
mod shot;
pub mod theme;
pub mod widgets;

use crate::backup::BackupInfo;
use crate::error::AppError;
use crate::i18n::Lang;
use crate::service::{self, AppState, EditorsView, ProjectView, SdkStatus};
use crate::tasks::TaskState;
use eframe::egui;
use std::collections::HashMap;
use std::future::Future;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Projects,
    Editors,
    Sdk,
    Packages,
    Backups,
    Downloads,
    Settings,
}

impl Page {
    const NAV: [(Page, &'static str, &'static str); 6] = [
        (Page::Projects, "nav.projects", "projects"),
        (Page::Editors, "nav.editors", "editors"),
        (Page::Sdk, "nav.sdk", "sdk"),
        (Page::Packages, "nav.packages", "packages"),
        (Page::Backups, "nav.backups", "backups"),
        (Page::Downloads, "nav.downloads", "downloads"),
    ];
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ToastKind {
    Ok,
    Info,
    Err,
    Warn,
}

pub struct Toast {
    pub kind: ToastKind,
    pub text: String,
    pub born: f64,
}

type Job = Box<dyn FnMut(&mut App) -> bool>;

pub type Action = Box<dyn FnOnce(&mut App)>;

pub struct App {
    pub st: Arc<AppState>,
    pub ctx: egui::Context,
    pub lang: Lang,
    pub page: Page,
    jobs: Vec<Job>,
    pub toasts: Vec<Toast>,
    pub dialog: Option<dialogs::Dialog>,
    /// Notices that must be read; each opens as soon as no other dialog is up.
    pending: std::collections::VecDeque<dialogs::Dialog>,
    // data
    pub projects: Option<Vec<ProjectView>>,
    pub editors: Option<EditorsView>,
    pub sdk: Option<SdkStatus>,
    pub backups: Option<Vec<BackupInfo>>,
    // screen state
    pub search: String,
    pub only_fav: bool,
    pub pk: packages::PackagesState,
    // bookkeeping
    seen_tasks: HashMap<String, TaskState>,
    was_focused: bool,
    last_theme: String,
    shooter: Option<shot::Shooter>,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, st: Arc<AppState>) -> Self {
        Self::with_ctx(cc.egui_ctx.clone(), st)
    }

    pub fn with_ctx(ctx: egui::Context, st: Arc<AppState>) -> Self {
        theme::install_fonts(&ctx);
        st.tasks.set_repaint(ctx.clone());
        let settings = st.settings.lock().unwrap().clone();
        let mut app = App {
            lang: Lang::resolve(&settings.language),
            st,
            ctx: ctx.clone(),
            page: Page::Projects,
            jobs: vec![],
            toasts: vec![],
            dialog: None,
            pending: Default::default(),
            projects: None,
            editors: None,
            sdk: None,
            backups: None,
            search: String::new(),
            only_fav: false,
            pk: Default::default(),
            seen_tasks: HashMap::new(),
            was_focused: true,
            last_theme: String::new(),
            shooter: shot::Shooter::from_env(),
        };
        theme::apply(&app.ctx, &settings.theme);
        app.last_theme = settings.theme.clone();
        app.enter(Page::Projects);
        app
    }

    // ---------- helpers ----------

    pub fn t(&self, key: &str) -> String {
        self.lang.t(key)
    }
    pub fn tf(&self, key: &str, args: &[(&str, &str)]) -> String {
        self.lang.tf(key, args)
    }

    pub fn settings(&self) -> crate::settings::Settings {
        self.st.settings.lock().unwrap().clone()
    }

    pub fn save_settings(&mut self, s: crate::settings::Settings) {
        let path = self.st.paths.data.join("settings.json");
        match s.save(&path) {
            Ok(()) => {
                self.lang = Lang::resolve(&s.language);
                if s.theme != self.last_theme {
                    theme::apply(&self.ctx, &s.theme);
                    self.last_theme = s.theme.clone();
                }
                *self.st.settings.lock().unwrap() = s;
            }
            Err(e) => self.fail(e),
        }
    }

    pub fn toast(&mut self, kind: ToastKind, text: impl Into<String>) {
        let born = self.ctx.input(|i| i.time);
        self.toasts.push(Toast { kind, text: text.into(), born });
    }

    /// Localized error toast: tries `err.<bare message>` then `err.<code>`.
    pub fn fail(&mut self, e: AppError) {
        let v = serde_json::to_value(&e).unwrap_or_default();
        let code = v["code"].as_str().unwrap_or("other").to_string();
        let message = v["message"].as_str().unwrap_or("").to_string();
        let bare = message.strip_prefix("conflict: ").or_else(|| message.strip_prefix("not found: ")).unwrap_or(&message).to_string();
        let text = self.fail_text(&code, &message, &bare);
        self.toast(ToastKind::Err, text);
    }

    pub fn fail_text(&self, code: &str, message: &str, bare: &str) -> String {
        let head = bare.split(':').next().unwrap_or(bare).trim();
        for k in [format!("err.{bare}"), format!("err.{head}"), format!("err.{code}")] {
            if k != "err.other" && self.lang.lookup(&k).is_some() {
                return self.lang.tf(&k, &[("m", message)]);
            }
        }
        self.lang.tf("err.other", &[("m", message)])
    }

    /// Run `fut` on the runtime; when it finishes `then` runs on the UI thread (errors become toasts).
    pub fn run<T, Fut>(&mut self, fut: Fut, then: impl FnOnce(&mut App, T) + 'static)
    where
        T: Send + 'static,
        Fut: Future<Output = crate::error::Result<T>> + Send + 'static,
    {
        let (tx, rx) = std::sync::mpsc::channel();
        let ctx = self.ctx.clone();
        self.st.rt.spawn(async move {
            let _ = tx.send(fut.await);
            ctx.request_repaint();
        });
        let mut then = Some(then);
        self.jobs.push(Box::new(move |app| match rx.try_recv() {
            Ok(Ok(v)) => {
                if let Some(f) = then.take() {
                    f(app, v);
                }
                true
            }
            Ok(Err(e)) => {
                app.fail(e);
                true
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => false,
            Err(_) => true,
        }));
    }

    fn poll_jobs(&mut self) {
        let mut jobs = std::mem::take(&mut self.jobs);
        jobs.retain_mut(|j| !j(self));
        jobs.append(&mut self.jobs); // jobs started by callbacks
        self.jobs = jobs;
    }

    pub fn go(&mut self, page: Page) {
        self.page = page;
        self.enter(page);
    }

    fn enter(&mut self, page: Page) {
        match page {
            Page::Projects => self.load_projects(),
            Page::Editors => self.load_editors(),
            Page::Sdk => self.load_sdk(),
            Page::Packages => self.load_package_projects(),
            Page::Backups => self.load_backups(),
            Page::Downloads | Page::Settings => {}
        }
    }

    pub fn reload_current(&mut self) {
        self.enter(self.page);
    }

    pub fn load_projects(&mut self) {
        let st = self.st.clone();
        self.run(async move { service::list_projects(&st).await }, |a, v| a.projects = Some(v));
    }
    pub fn load_editors(&mut self) {
        let st = self.st.clone();
        self.run(async move { service::list_editors(&st).await }, |a, v| a.editors = Some(v));
    }
    pub fn load_sdk(&mut self) {
        let st = self.st.clone();
        self.run(async move { service::sdk_status(&st).await }, |a, v| a.sdk = Some(v));
    }
    pub fn load_backups(&mut self) {
        let st = self.st.clone();
        self.run(async move { service::list_backups(&st).await }, |a, v| a.backups = Some(v));
    }

    fn watch_tasks(&mut self) {
        let snap = self.st.tasks.snapshot();
        let mut changed = false;
        let mut msgs = vec![];
        for t in &snap {
            let prev = self.seen_tasks.insert(t.id.clone(), t.state);
            if prev != Some(t.state) && t.state != TaskState::Running {
                match t.state {
                    TaskState::Done => {
                        changed = true;
                        match &t.warning {
                            Some((code, detail)) => msgs.push((ToastKind::Warn, format!("{}: {}", self.task_title(t), self.tf(&format!("task.warn.{code}"), &[("list", detail)])))),
                            None => msgs.push((ToastKind::Ok, format!("{}: {}", self.task_title(t), self.t("task.state.done")))),
                        }
                    }
                    TaskState::Failed => {
                        if let Some(e) = &t.error {
                            if e.code == "originals_kept" {
                                // a toast would vanish with the only pointer to the user's files
                                self.pending.push_back(dialogs::Dialog::originals_kept(self.task_title(t), &e.message));
                                continue;
                            }
                            let bare = e.message.strip_prefix("conflict: ").unwrap_or(&e.message).to_string();
                            msgs.push((ToastKind::Err, self.fail_text(&e.code, &e.message, &bare)));
                        }
                    }
                    _ => {}
                }
            }
        }
        for (k, m) in msgs {
            self.toast(k, m);
        }
        if changed {
            self.reload_current();
            if self.page != Page::Projects {
                self.load_projects();
            }
        }
    }

    pub fn task_title(&self, t: &crate::tasks::TaskInfo) -> String {
        t.title.clone()
    }

    pub fn open_dialog(&mut self, d: dialogs::Dialog) {
        self.dialog = Some(d);
    }

    pub fn confirm(&mut self, message: String, label: String, on_yes: impl FnOnce(&mut App) + 'static) {
        self.dialog = Some(dialogs::Dialog::Confirm { message, label, on_yes: Some(Box::new(on_yes)) });
    }
}

#[allow(deprecated)]
impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.frame(ui);
    }
}

impl App {
    /// One frame of the whole UI (also driven directly by the GUI tests).
    pub fn frame(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        self.poll_jobs();
        self.watch_tasks();
        self.drive_shots(&ctx);
        let focused = ctx.input(|i| i.viewport().focused.unwrap_or(true));
        if focused && !self.was_focused && self.page == Page::Projects {
            self.load_projects(); // e.g. after closing Unity; no background polling
        }
        self.was_focused = focused;
        if self.st.tasks.running_count() > 0 {
            ctx.request_repaint_after(std::time::Duration::from_millis(250));
        }

        let pal = theme::palette(&ctx);
        egui::Panel::left("nav").exact_size(208.0).frame(egui::Frame::new().fill(pal.panel).inner_margin(egui::Margin::symmetric(10, 12))).show(ui, |ui| self.nav(ui));
        egui::CentralPanel::default().frame(egui::Frame::new().fill(pal.bg).inner_margin(egui::Margin::symmetric(24, 16))).show(ui, |ui| match self.page {
            Page::Projects => self.projects_screen(ui),
            Page::Editors => self.editors_screen(ui),
            Page::Sdk => self.sdk_screen(ui),
            Page::Packages => self.packages_screen(ui),
            Page::Backups => self.backups_screen(ui),
            Page::Downloads => self.downloads_screen(ui),
            Page::Settings => self.settings_screen(ui),
        });
        if self.dialog.is_none() {
            self.dialog = self.pending.pop_front();
        }
        self.show_dialog(&ctx);
        self.show_toasts(&ctx);
    }

    fn nav(&mut self, ui: &mut egui::Ui) {
        let pal = theme::palette(ui.ctx());
        ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(egui::vec2(22.0, 22.0), egui::Sense::hover());
            ui.painter().rect_filled(r, 5.0, pal.accent);
            ui.label(egui::RichText::new("Somnia Hub").strong().size(15.0));
        });
        ui.add_space(14.0);
        let running = self.st.tasks.running_count();
        for (page, key, icon) in Page::NAV {
            let label = self.t(key);
            let badge = if page == Page::Downloads && running > 0 { Some(running) } else { None };
            if widgets::nav_item(ui, icon, &label, self.page == page, badge).clicked() {
                self.go(page);
            }
        }
        ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
            let label = self.t("nav.settings");
            if widgets::nav_item(ui, "settings", &label, self.page == Page::Settings, None).clicked() {
                self.go(Page::Settings);
            }
        });
    }

    #[allow(deprecated)]
    fn show_toasts(&mut self, ctx: &egui::Context) {
        let now = ctx.input(|i| i.time);
        self.toasts.retain(|t| now - t.born < 6.0);
        if !self.toasts.is_empty() {
            ctx.request_repaint_after(std::time::Duration::from_millis(500));
        }
        let pal = theme::palette(ctx);
        let mut y = 16.0;
        for (i, t) in self.toasts.iter().enumerate() {
            let (fg, bg) = match t.kind {
                ToastKind::Ok => (pal.ok, pal.ok_soft),
                ToastKind::Info => (pal.text, pal.panel2),
                ToastKind::Err => (pal.err, pal.err_soft),
                ToastKind::Warn => (pal.warn, pal.panel2),
            };
            let area = egui::Area::new(egui::Id::new(("toast", i))).anchor(egui::Align2::RIGHT_TOP, egui::vec2(-16.0, y)).order(egui::Order::Tooltip);
            let r = area.show(ctx, |ui| {
                egui::Frame::new().fill(bg).stroke(egui::Stroke::new(1.0, fg)).corner_radius(6.0).inner_margin(egui::Margin::symmetric(12, 8)).show(ui, |ui| {
                    ui.set_max_width(ui.available_width().min(380.0));
                    ui.label(egui::RichText::new(&t.text).color(fg));
                });
            });
            y += r.response.rect.height() + 8.0;
        }
    }
}
