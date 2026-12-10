use super::projects::KINDS;
use super::widgets::*;
use super::{App, Page, ToastKind};
use crate::backup::BackupInfo;
use crate::diagnostics::Finding;
use crate::editor_install::{Available, Plan};
use crate::service::{self, ProjectView};
use crate::settings::Settings;
use crate::upm::Snapshot;
use eframe::egui::{self, RichText};
use std::sync::{Arc, Mutex};

type Shared<T> = Arc<Mutex<Option<T>>>;

#[derive(Clone, Copy, PartialEq)]
pub enum OpMode {
    Copy,
    Move,
    Rename,
}

pub enum Dialog {
    Confirm { message: String, label: String, on_yes: Option<super::Action> },
    NewProject { name: String, parent: String, kind: String },
    Props { p: ProjectView, name: String, kind: String, tags: String },
    Ops { mode: OpMode, p: ProjectView, name: String, parent: String },
    Diag { p: ProjectView, items: Shared<Vec<Finding>> },
    Restore { b: BackupInfo, name: String, parent: String },
    Install { list: Shared<Vec<Available>>, pre: bool, ver: String, cs: String, plan: Shared<PlanState>, asked: (String, String), req: Arc<std::sync::atomic::AtomicU64> },
    History { id: String, items: Shared<Vec<Snapshot>> },
    PkPlan { id: String, hash: String, plan: crate::pkgmgr::ChangePlan, prereqs: bool, ack: bool, resolve: bool, can_resolve: bool },
    /// No downloaded copy was found: say how to get one (the store page is already open unless the account owns
    /// it) and offer to pick the file by hand.
    AssetMissing { project: String, id: &'static str, owned: bool },
    /// A failed SDK update left original files in `dir`. Closes only by its button.
    OriginalsKept { name: String, dir: String, cause: String },
}

#[derive(Clone)]
pub enum PlanState {
    Busy,
    Ready(Plan),
    Failed,
}

fn dirname(p: &str) -> String {
    std::path::Path::new(p).parent().map(|x| x.to_string_lossy().to_string()).unwrap_or_default()
}

impl Dialog {
    pub fn new_project(s: &Settings) -> Dialog {
        Dialog::NewProject { name: "MySomniumProject".into(), parent: s.default_project_dir.as_ref().map(|p| p.to_string_lossy().to_string()).unwrap_or_default(), kind: "world".into() }
    }
    pub fn props(p: ProjectView) -> Dialog {
        Dialog::Props { name: p.row.name.clone(), kind: p.row.kind.clone(), tags: p.row.tags.join(", "), p }
    }
    pub fn ops(mode: OpMode, p: ProjectView, s: &Settings) -> Dialog {
        let name = if mode == OpMode::Copy { format!("{}-copy", p.row.name) } else { p.row.name.clone() };
        let parent = if mode == OpMode::Copy { s.default_project_dir.as_ref().map(|d| d.to_string_lossy().to_string()).unwrap_or_else(|| dirname(&p.row.path)) } else { dirname(&p.row.path) };
        Dialog::Ops { mode, p, name, parent }
    }
    pub fn restore(b: BackupInfo, s: &Settings) -> Dialog {
        let name = format!("{}-restored", b.manifest.as_ref().map(|m| m.project_name.as_str()).unwrap_or("project"));
        Dialog::Restore { b, name, parent: s.default_project_dir.as_ref().map(|d| d.to_string_lossy().to_string()).unwrap_or_default() }
    }
    pub fn diag(app: &mut App, p: ProjectView) -> Dialog {
        let items: Shared<Vec<Finding>> = Default::default();
        Self::load_diag(app, &p.row.id, &items);
        Dialog::Diag { p, items }
    }
    fn load_diag(app: &mut App, id: &str, slot: &Shared<Vec<Finding>>) {
        let (st, id, slot) = (app.st.clone(), id.to_string(), slot.clone());
        app.run(async move { service::diagnose_project(&st, id).await }, move |_, v| *slot.lock().unwrap() = Some(v));
    }
    pub fn install(app: &mut App) -> Dialog {
        let list: Shared<Vec<Available>> = Default::default();
        let (st, l2) = (app.st.clone(), list.clone());
        app.run(async move { service::editors_available(&st).await }, move |_, v| *l2.lock().unwrap() = Some(v));
        let pre = app.settings().show_prerelease;
        Dialog::Install { list, pre, ver: String::new(), cs: String::new(), plan: Default::default(), asked: Default::default(), req: Default::default() }
    }
    /// From the message of `AppError::OriginalsKept` (folder, newline, cause).
    pub fn originals_kept(name: String, message: &str) -> Dialog {
        let (dir, cause) = message.split_once('\n').unwrap_or((message, ""));
        Dialog::OriginalsKept { name, dir: dir.to_string(), cause: cause.to_string() }
    }
    pub fn history(app: &mut App) -> Dialog {
        let id = app.pk.pid.clone();
        let items: Shared<Vec<Snapshot>> = Default::default();
        let _ = service::upm_list_snapshots(&app.st, id.clone()).map(|v| *items.lock().unwrap() = Some(v));
        Dialog::History { id, items }
    }
}

impl App {
    pub fn show_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut d) = self.dialog.take() else { return };
        let keep = self.draw_dialog(ctx, &mut d);
        if keep && self.dialog.is_none() {
            self.dialog = Some(d);
        }
    }

    /// Returns false when the dialog should close.
    #[allow(deprecated)]
    fn draw_dialog(&mut self, ctx: &egui::Context, d: &mut Dialog) -> bool {
        let title = match d {
            Dialog::Confirm { label, .. } => label.clone(),
            Dialog::NewProject { .. } => self.t("new.title"),
            Dialog::Props { .. } => self.t("props.title"),
            Dialog::Ops { mode, p, .. } => match mode {
                OpMode::Copy => self.t("ops.copyTitle"),
                OpMode::Move => self.t("ops.moveTitle"),
                OpMode::Rename => self.t("ops.renameTitle"),
            }
            .to_string() + &format!(" — {}", p.row.name),
            Dialog::Diag { p, .. } => self.tf("diag.title", &[("name", &p.row.name)]),
            Dialog::Restore { .. } => self.t("backups.restoreTitle"),
            Dialog::Install { .. } => self.t("ed.installTitle"),
            Dialog::History { .. } => self.t("pkg.historyTitle"),
            Dialog::PkPlan { .. } => self.t("pkg.planTitle"),
            Dialog::AssetMissing { .. } => self.t("asset.missingTitle"),
            Dialog::OriginalsKept { .. } => self.t("kept.title"),
        };
        let wide = matches!(d, Dialog::PkPlan { .. });
        let mut keep = true;
        let modal = egui::Modal::new(egui::Id::new("dialog")).show(ctx, |ui| {
            ui.set_width(if wide { 620.0 } else { 460.0 });
            ui.label(RichText::new(title).size(16.0).strong());
            ui.add_space(8.0);
            keep = self.dialog_body(ui, d);
        });
        // a stray Esc or backdrop click must not take the folder path off screen
        if modal.should_close() && !matches!(d, Dialog::OriginalsKept { .. }) {
            keep = false;
        }
        keep
    }

    fn footer(&self, ui: &mut egui::Ui, ok_label: &str, ok_enabled: bool) -> (bool, bool) {
        let (mut ok, mut cancel) = (false, false);
        ui.add_space(8.0);
        ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), 30.0), egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ok = primary_button_enabled(ui, ok_enabled, ok_label).clicked();
            cancel = ui.button(self.t("common.cancel")).clicked();
        });
        (ok, cancel)
    }

    fn folder_field(&self, ui: &mut egui::Ui, label: &str, value: &mut String) {
        let l = ui.label(label);
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(value).desired_width(340.0)).labelled_by(l.id);
            if ui.button(self.t("common.browse")).clicked()
                && let Some(p) = pick_folder(value)
            {
                *value = p;
            }
        });
    }

    fn dialog_body(&mut self, ui: &mut egui::Ui, d: &mut Dialog) -> bool {
        let pal = super::theme::palette(ui.ctx());
        match d {
            Dialog::Confirm { message, label, on_yes } => {
                ui.label(message.as_str());
                let (ok, cancel) = self.footer(ui, label, true);
                if ok {
                    if let Some(f) = on_yes.take() {
                        f(self);
                    }
                    return false;
                }
                !cancel
            }
            Dialog::OriginalsKept { name, dir, cause } => {
                ui.label(self.tf("kept.body", &[("name", name)]));
                ui.add_space(8.0);
                ui.add(egui::Label::new(RichText::new(dir.as_str()).monospace()).wrap());
                if !cause.is_empty() {
                    ui.add_space(4.0);
                    muted(ui, cause);
                }
                ui.add_space(8.0);
                let mut close = false;
                ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), 30.0), egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if primary_button(ui, &self.t("kept.open")).clicked()
                        && let Err(e) = std::process::Command::new("explorer").arg(dir.as_str()).spawn()
                    {
                        self.fail(e.into());
                    }
                    if ui.button(self.t("kept.copy")).clicked() {
                        ui.ctx().copy_text(dir.clone());
                    }
                    close = ui.button(self.t("common.close")).clicked();
                });
                !close
            }
            Dialog::AssetMissing { project, id, owned } => {
                let Some(a) = crate::assetstore::asset(id) else { return false };
                ui.label(self.tf(if *owned { "asset.missingOwned" } else { "asset.missing" }, &[("name", a.name)]));
                ui.add_space(4.0);
                ui.hyperlink_to(self.t("asset.storePage"), crate::assetstore::store_url(a));
                let (pick, cancel) = self.footer(ui, &self.t("asset.pick"), true);
                if pick && let Some(f) = rfd::FileDialog::new().add_filter("unitypackage", &["unitypackage"]).pick_file() {
                    self.asset_import_now(project.clone(), a, f);
                    return false;
                }
                !cancel
            }
            Dialog::NewProject { name, parent, kind } => {
                let bad = !valid_folder_name(name);
                let l = ui.label(self.t("new.name"));
                ui.text_edit_singleline(name).labelled_by(l.id);
                if bad {
                    ui.label(RichText::new(self.t("err.bad_name")).color(pal.err));
                }
                self.folder_field(ui, &self.t("new.parent"), parent);
                ui.label(self.t("new.type"));
                kind_combo(ui, "np_kind", kind, self);
                muted(ui, &self.t("new.hint"));
                let (ok, cancel) = self.footer(ui, &self.t("common.create"), !bad && !parent.is_empty());
                if ok {
                    let args = service::CreateProjectArgs { name: name.trim().to_string(), parent_dir: parent.clone(), kind: kind.clone() };
                    let r = service::create_project_from_sdk(&self.st, args);
                    if self.try_(r).is_some() {
                        let m = self.tf("new.started", &[("name", name.trim())]);
                        self.toast(ToastKind::Info, m);
                        self.go(Page::Downloads);
                        return false;
                    }
                }
                !cancel
            }
            Dialog::Props { p, name, kind, tags } => {
                let l = ui.label(self.t("props.name"));
                ui.text_edit_singleline(name).labelled_by(l.id);
                ui.label(self.t("props.type"));
                kind_combo(ui, "pp_kind", kind, self);
                let l = ui.label(self.t("props.tags"));
                ui.text_edit_singleline(tags).labelled_by(l.id);
                ui.label(mono(&p.row.path).size(12.0));
                let (ok, cancel) = self.footer(ui, &self.t("common.save"), !name.trim().is_empty());
                if ok {
                    let id = p.row.id.clone();
                    let res = (|| {
                        if name.trim() != p.row.name {
                            service::rename_project(&self.st, id.clone(), name.clone())?;
                        }
                        if *kind != p.row.kind {
                            service::set_project_kind(&self.st, id.clone(), kind.clone())?;
                        }
                        service::set_project_tags(&self.st, id, tags.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect())
                    })();
                    if self.try_(res).is_some() {
                        self.load_projects();
                        return false;
                    }
                }
                !cancel
            }
            Dialog::Ops { mode, p, name, parent } => {
                if *mode != OpMode::Move {
                    let l = ui.label(self.t("ops.newName"));
                    ui.text_edit_singleline(name).labelled_by(l.id);
                }
                if *mode != OpMode::Rename {
                    self.folder_field(ui, &self.t("ops.parent"), parent);
                }
                let hint = match mode {
                    OpMode::Copy => "ops.copyHint",
                    OpMode::Move => "ops.moveHint",
                    OpMode::Rename => "ops.renameHint",
                };
                muted(ui, &self.t(hint));
                let bad = *mode != OpMode::Move && !valid_folder_name(name);
                if bad {
                    ui.label(RichText::new(self.t("err.bad_name")).color(pal.err));
                }
                let label = self.t(match mode { OpMode::Copy => "ops.copy", OpMode::Move => "ops.move", OpMode::Rename => "ops.rename" }).replace('…', "");
                let (ok, cancel) = self.footer(ui, &label, !bad && (*mode == OpMode::Rename || !parent.is_empty()));
                if ok {
                    let (st, id, nm, pr, m) = (self.st.clone(), p.row.id.clone(), name.trim().to_string(), parent.clone(), p.row.name.clone());
                    match mode {
                        OpMode::Copy => {
                            let r = service::copy_project(&st, id, pr, nm);
                            if self.try_(r).is_some() {
                                let t = self.tf("ops.copyStarted", &[("name", &m)]);
                                self.toast(ToastKind::Info, t);
                                self.go(Page::Downloads);
                                return false;
                            }
                        }
                        OpMode::Move => self.run(async move { service::move_project(&st, id, pr).await }, |a, _| a.after_op()),
                        OpMode::Rename => self.run(async move { service::rename_project_folder(&st, id, nm).await }, |a, _| a.after_op()),
                    }
                    if *mode != OpMode::Copy {
                        return false;
                    }
                }
                !cancel
            }
            Dialog::Diag { p, items } => {
                let list = items.lock().unwrap().clone();
                match &list {
                    None => muted(ui, &self.t("ed.planning")),
                    Some(v) if v.is_empty() => {
                        ui.label(self.t("diag.ok"));
                    }
                    Some(v) => {
                        let mut fix = None;
                        for f in v {
                            ui.horizontal(|ui| {
                                let tone = match f.severity { "error" => Tone::Err, "warn" => Tone::Warn, _ => Tone::Neutral };
                                badge(ui, &self.t(&format!("sev.{}", f.severity)), tone);
                                ui.vertical(|ui| {
                                    ui.label(self.t(&format!("diag.{}", f.code)));
                                    if let Some(dt) = &f.detail {
                                        ui.label(mono(dt).size(12.0).color(pal.muted));
                                    }
                                });
                                if let Some(fx) = f.fix {
                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                        if ui.button(self.t("diag.fix")).clicked() {
                                            fix = Some(fx.to_string());
                                        }
                                    });
                                }
                            });
                        }
                        if let Some(fx) = fix {
                            let (st, id, slot) = (self.st.clone(), p.row.id.clone(), items.clone());
                            *items.lock().unwrap() = None;
                            self.run(
                                async move {
                                    service::fix_diagnostic(&st, id.clone(), fx).await?;
                                    service::diagnose_project(&st, id).await
                                },
                                move |a, v| {
                                    *slot.lock().unwrap() = Some(v);
                                    let m = a.t("diag.fixed");
                                    a.toast(ToastKind::Info, m);
                                },
                            );
                        }
                    }
                }
                ui.add_space(8.0);
                ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), 30.0), egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button(self.t("common.close")).clicked() {
                        self.load_projects();
                        self.dialog = None;
                    }
                });
                true
            }
            Dialog::Restore { b, name, parent } => {
                let l = ui.label(self.t("backups.restoreName"));
                ui.text_edit_singleline(name).labelled_by(l.id);
                self.folder_field(ui, &self.t("backups.restoreParent"), parent);
                muted(ui, &self.t("backups.restoreHint"));
                let bad = !valid_folder_name(name);
                let (ok, cancel) = self.footer(ui, &self.t("backups.restore").replace('…', ""), !bad && !parent.is_empty());
                if ok {
                    let args = service::RestoreArgs { path: b.path.to_string_lossy().to_string(), parent_dir: parent.clone(), name: name.trim().to_string() };
                    let r = service::restore_backup(&self.st, args);
                    if self.try_(r).is_some() {
                        let m = self.t("task.restore");
                        self.toast(ToastKind::Info, m);
                        self.go(Page::Downloads);
                        return false;
                    }
                }
                !cancel
            }
            Dialog::Install { list, pre, ver, cs, plan, asked, req } => {
                let all = list.lock().unwrap().clone();
                let options: Vec<Available> = all.clone().unwrap_or_default().into_iter().filter(|e| !e.installed && (*pre || e.version.contains('f') && e.version.chars().last().is_some_and(|c| c.is_ascii_digit()))).collect();
                if all.is_some() && options.is_empty() {
                    ui.label(self.t("ed.none"));
                }
                if !options.iter().any(|o| o.version == *ver) {
                    *ver = options.first().map(|o| o.version.clone()).unwrap_or_default();
                }
                let l = ui.label(self.t("ed.version"));
                egui::ComboBox::from_id_salt("ed_ver").selected_text(ver.clone()).show_ui(ui, |ui| {
                    for o in &options {
                        ui.selectable_value(ver, o.version.clone(), &o.version);
                    }
                }).response.labelled_by(l.id);
                ui.checkbox(pre, self.t("ed.prerelease"));
                let l = ui.label(self.t("ed.changeset"));
                ui.add(egui::TextEdit::singleline(cs).hint_text("8f082d2fe476").font(egui::TextStyle::Monospace)).labelled_by(l.id);
                muted(ui, &self.t("ed.changesetHint"));
                // (re)plan when the selection changes
                let want = (ver.clone(), cs.trim().to_string());
                if !ver.is_empty() && *asked != want {
                    *asked = want.clone();
                    let id = req.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                    *plan.lock().unwrap() = Some(PlanState::Busy);
                    let (st, slot, req2) = (self.st.clone(), plan.clone(), req.clone());
                    let (v, c) = (want.0, Some(want.1).filter(|c| !c.is_empty()));
                    let slot_err = slot.clone();
                    self.st.rt.spawn({
                        let ctx = self.ctx.clone();
                        async move {
                            let r = service::plan_editor_install(&st, v, c).await;
                            if req2.load(std::sync::atomic::Ordering::SeqCst) == id {
                                *slot_err.lock().unwrap() = Some(match r { Ok(p) => PlanState::Ready(p), Err(_) => PlanState::Failed });
                            }
                            ctx.request_repaint();
                        }
                    });
                    let _ = slot;
                }
                let ps = plan.lock().unwrap().clone();
                let ready = match &ps {
                    Some(PlanState::Busy) => {
                        ui.label(self.t("ed.planning"));
                        false
                    }
                    Some(PlanState::Ready(p)) if p.already_installed => {
                        ui.label(self.t("ed.already"));
                        false
                    }
                    Some(PlanState::Ready(p)) => {
                        if let Some(sz) = p.total_download_size {
                            ui.label(RichText::new(self.tf("ed.size", &[("size", &bytes(Some(sz)))])).strong());
                        }
                        true
                    }
                    _ => false,
                };
                muted(ui, &self.t("ed.hint"));
                let (ok, cancel) = self.footer(ui, &self.t("ed.start"), ready);
                if ok {
                    let r = service::install_editor(&self.st, ver.clone(), Some(cs.trim().to_string()).filter(|c| !c.is_empty()));
                    if self.try_(r).is_some() {
                        let m = self.tf("ed.started", &[("v", ver)]);
                        self.toast(ToastKind::Info, m);
                        self.go(Page::Downloads);
                        return false;
                    }
                }
                !cancel
            }
            Dialog::PkPlan { id, hash, plan, prereqs, ack, resolve, can_resolve } => {
                use crate::pkgmgr::{ChangeKind, Level};
                let pal = super::theme::palette(ui.ctx());
                muted(ui, &self.t("pkg.planHint"));
                ui.add_space(6.0);
                let needed: Vec<String> = plan.prerequisites.iter().filter_map(|o| match o {
                    crate::pkgmgr::Op::Set { name, version } => Some(format!("{name} {version}")),
                    _ => None,
                }).collect();
                if !needed.is_empty() {
                    card(ui, |ui| {
                        ui.label(self.tf("pkg.prereqAsk", &[("list", &needed.join(", "))]));
                        let l = self.t("pkg.prereqAdd");
                        ui.checkbox(prereqs, l);
                        if !*prereqs {
                            ui.label(RichText::new(self.t("pkg.prereqSkip")).color(pal.warn).size(12.5));
                        }
                    });
                }
                egui::ScrollArea::vertical().max_height(360.0).auto_shrink([false, true]).show(ui, |ui| {
                    for (c, _) in plan.selected(*prereqs) {
                        let (k, tone) = match c.kind {
                            ChangeKind::Add => ("pkg.kind.add", Tone::Ok),
                            ChangeKind::Update => ("pkg.kind.update", Tone::Accent),
                            ChangeKind::Downgrade => ("pkg.kind.downgrade", Tone::Warn),
                            ChangeKind::Reinstall => ("pkg.kind.reinstall", Tone::Neutral),
                            ChangeKind::Remove => ("pkg.kind.remove", Tone::Err),
                            ChangeKind::Registry => ("pkg.kind.registry", Tone::Neutral),
                        };
                        card(ui, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                badge(ui, &self.t(k), tone);
                                ui.label(mono(&c.name));
                                let arrow = match (&c.from, &c.to) {
                                    (Some(a), Some(b)) => format!("{a}  →  {b}"),
                                    (None, Some(b)) => b.clone(),
                                    (Some(a), None) => a.clone(),
                                    _ => String::new(),
                                };
                                ui.label(mono(&arrow));
                            });
                            for n in &c.notes {
                                let args: Vec<(&str, &str)> = n.args.iter().map(|(k, v)| (*k, v.as_str())).collect();
                                let col = match n.level {
                                    Level::Block => pal.err,
                                    Level::Warn => pal.warn,
                                    Level::Info => pal.muted,
                                };
                                ui.label(RichText::new(self.tf(&format!("pkg.n.{}", n.code), &args)).color(col).size(12.5));
                            }
                            if !c.declared_deps.is_empty() {
                                muted(ui, &self.t("pkg.declares"));
                                for (n, v) in &c.declared_deps {
                                    ui.label(mono(&format!("  {n}  {v}")));
                                }
                            }
                        });
                    }
                });
                let blocked = plan.blocked();
                let warned = plan.selected(*prereqs).any(|(c, _)| c.notes.iter().any(|n| n.level == Level::Warn));
                if blocked {
                    ui.label(RichText::new(self.t("pkg.blocked")).color(pal.err));
                }
                if warned {
                    let l = self.t("pkg.ackWarn");
                    ui.checkbox(ack, l);
                }
                if *can_resolve {
                    let l = self.t("pkg.resolveAfter");
                    ui.checkbox(resolve, l).on_hover_text(self.t("pkg.resolveHelp"));
                } else {
                    muted(ui, &self.t("pkg.appliedPending"));
                }
                let (ok, cancel) = self.footer(ui, &self.t("pkg.applyBtn"), !blocked && (!warned || *ack));
                if ok {
                    let ops = plan.selected(*prereqs).map(|(_, op)| op.clone()).collect();
                    let (id, hash, resolve) = (id.clone(), hash.clone(), *resolve && *can_resolve);
                    self.pk_apply_now(id, ops, hash, resolve);
                    return false;
                }
                !cancel
            }
            Dialog::History { id, items } => {
                muted(ui, &self.t("pkg.historyHint"));
                let list = items.lock().unwrap().clone().unwrap_or_default();
                if list.is_empty() {
                    ui.label(self.t("pkg.historyEmpty"));
                }
                let mut restore = None;
                for s in &list {
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.label(ago(Some(s.created_at), self.lang));
                            muted(ui, &self.tf("pkg.nDeps", &[("n", &s.dependencies.to_string())]));
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.button(self.t("pkg.restore")).clicked() {
                                restore = Some(s.file.clone());
                            }
                        });
                    });
                }
                if let Some(file) = restore {
                    let (m, l, id) = (self.t("pkg.restoreConfirm"), self.t("pkg.restore"), id.clone());
                    self.confirm(m, l, move |a: &mut App| {
                        let st = a.st.clone();
                        let id2 = id.clone();
                        a.run(async move { service::upm_restore_snapshot(&st, id2, file).await }, |a, _| {
                            a.load_manifest();
                            let m = a.t("pkg.changed");
                            a.toast(ToastKind::Info, m);
                        });
                    });
                    return false;
                }
                ui.add_space(8.0);
                let mut close = false;
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| close = ui.button(self.t("common.close")).clicked());
                !close
            }
        }
    }

    fn after_op(&mut self) {
        self.load_projects();
        let m = self.t("ops.done");
        self.toast(ToastKind::Info, m);
    }
}

fn kind_combo(ui: &mut egui::Ui, id: &str, kind: &mut String, app: &App) {
    let name = app.t(&format!("kind.{kind}"));
    egui::ComboBox::from_id_salt(id).selected_text(name.clone()).show_ui(ui, |ui| {
        for k in KINDS {
            ui.selectable_value(kind, k.to_string(), app.t(&format!("kind.{k}")));
        }
    }).response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, &name));
}
