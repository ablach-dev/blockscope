use crate::{chrome, update::Release};
use eframe::egui::*;
use std::time::Duration;
use windows_sys::Win32::{
    Foundation::{FILETIME, SYSTEMTIME},
    System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime},
};

pub struct Item {
    pub parent: usize,
    pub slot: usize,
    pub name: String,
    pub bytes: u64,
    pub files: Option<u64>,
    pub info: serde_json::Value,
    pub rescan: bool,
    pub allocated: bool,
}
impl Item {
    pub fn protection(&self) -> Option<&str> {
        self.info["protected"].as_str()
    }
    fn path(&self) -> &str {
        self.info["path"].as_str().unwrap_or(&self.name)
    }
}

pub enum Dialog {
    Working(&'static str, std::sync::Arc<crate::Progress>),
    Notes,
    Skipped(crate::skipped::Report),
    BatchMenu(Vec<crate::tree::BatchItem>, Pos2),
    BatchConfirm(Vec<crate::tree::BatchItem>),
    Filters(crate::tree::cleanup::Filters),
    Review(crate::review::Review),
    Menu(Item, Pos2, bool),
    Confirm(Item),
    Properties(Item),
    Rename(Item, String),
    License(usize),
    Update(Release),
    Downloading,
    Message(&'static str, String),
}
pub enum Command {
    Rescan(usize, usize),
    Reveal(usize, usize),
    Batch(Vec<crate::tree::BatchItem>),
    Apply(crate::tree::cleanup::Filters),
    Recycle(Vec<crate::scan::Candidate>),
    File(Item, &'static str, String),
    Install(Release),
}

pub(crate) enum Decision {
    Keep,
    Cancel,
    Accept,
}

pub(crate) fn modified(ms: u64) -> Option<String> {
    let ticks = (ms + 11644473600000) * 10000;
    let time = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    let mut utc = SYSTEMTIME::default();
    let mut t = SYSTEMTIME::default();
    unsafe {
        if FileTimeToSystemTime(&time, &mut utc) == 0
            || SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut t) == 0
        {
            return None;
        }
    }
    Some(format!(
        "{:04}-{:02}-{:02}  {:02}:{:02}:{:02}",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond
    ))
}

pub(crate) fn panel(padding: i8) -> Frame {
    Frame::NONE
        .fill(Color32::from_gray(10))
        .stroke(Stroke::new(1_f32, Color32::from_gray(64)))
        .inner_margin(padding)
}
fn heading(ui: &mut Ui, title: &str) {
    ui.heading(title);
    ui.separator();
}

fn detail(ui: &mut Ui, label: &str, value: &str) {
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(vec2(94., 22.), Sense::hover());
        ui.painter().text(
            rect.left_center(),
            Align2::LEFT_CENTER,
            label,
            FontId::proportional(15.),
            ui.visuals().weak_text_color(),
        );
        ui.add(Label::new(value).truncate().selectable(true))
            .on_hover_text(value);
    });
}

fn menu_row(ui: &mut Ui, label: &str, allowed: bool, delete: bool) -> bool {
    let (rect, b) = ui.allocate_exact_size(
        vec2(210., 33.),
        if allowed {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    if allowed && b.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    if allowed && (b.hovered() || b.has_focus()) {
        ui.painter().rect_filled(rect, 0., Color32::from_gray(36));
    }
    ui.painter().text(
        rect.left_center() + vec2(12., 0.),
        Align2::LEFT_CENTER,
        label,
        FontId::proportional(15.),
        Color32::from_gray(if allowed { 237 } else { 105 }),
    );
    if delete {
        ui.painter().text(
            rect.right_center() - vec2(10., 0.),
            Align2::RIGHT_CENTER,
            "Del",
            FontId::proportional(13.),
            Color32::GRAY,
        );
    }
    allowed && b.clicked()
}

pub(crate) fn actions(ui: &mut Ui, cancel: &str, accept: &str) -> Decision {
    actions_enabled(ui, cancel, accept, true)
}

fn actions_enabled(ui: &mut Ui, cancel: &str, accept: &str, enabled: bool) -> Decision {
    ui.separator();
    ui.add_space(3.);
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        if !accept.is_empty()
            && ui
                .add_enabled(
                    enabled,
                    Button::new(RichText::new(accept).color(Color32::BLACK))
                        .fill(Color32::WHITE)
                        .min_size(vec2(80., 38.)),
                )
                .clicked()
        {
            return Decision::Accept;
        }
        if ui
            .add(Button::new(cancel).min_size(vec2(76., 38.)))
            .clicked()
        {
            return Decision::Cancel;
        }
        Decision::Keep
    })
    .inner
}
fn release_notes(ui: &mut Ui) -> Decision {
    const NOTES: &str = include_str!(concat!("../releases/", env!("CARGO_PKG_VERSION"), ".md"));
    ui.horizontal(|ui| {
        ui.heading("Release notes");
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.weak(concat!("Blockscope v", env!("CARGO_PKG_VERSION")));
        });
    });
    ui.separator();
    ScrollArea::vertical()
        .max_height((ui.ctx().screen_rect().height() - 210.).min(420.))
        .auto_shrink([false, true])
        .show(ui, |ui| {
            for line in NOTES.lines().filter(|line| !line.is_empty()) {
                if let Some(title) = line.strip_prefix("## ") {
                    ui.add_space(6.);
                    ui.label(RichText::new(title).size(18.).color(Color32::WHITE));
                    ui.separator();
                } else if line == "Thanks for using Blockscope!" {
                    ui.add_space(6.);
                    ui.weak(line);
                } else {
                    ui.add(Label::new(line).wrap().selectable(true));
                }
            }
        });
    ui.separator();
    ui.add_space(3.);
    ui.horizontal(|ui| {
        if ui
            .add(Button::new("View on GitHub").min_size(vec2(142., 38.)))
            .on_hover_cursor(CursorIcon::PointingHand)
            .clicked()
        {
            ui.ctx().open_url(OpenUrl::new_tab(concat!(
                "https://github.com/ablach-dev/blockscope/releases/tag/v",
                env!("CARGO_PKG_VERSION")
            )));
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui
                .add(Button::new("Close").min_size(vec2(76., 38.)))
                .on_hover_cursor(CursorIcon::PointingHand)
                .clicked()
            {
                Decision::Cancel
            } else {
                Decision::Keep
            }
        })
        .inner
    })
    .inner
}

fn progress(ui: &mut Ui) {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 3.), Sense::hover());
    ui.painter().rect_filled(r, 0., Color32::from_gray(50));
    let phase = ui.input(|i| (i.time % 1.1) as f32 / 1.1);
    let w = r.width() * 0.3;
    let x = r.left() - w + phase * (r.width() + w);
    ui.painter().with_clip_rect(r).rect_filled(
        Rect::from_min_size(pos2(x, r.top()), vec2(w, 3.)),
        0.,
        Color32::WHITE,
    );
    ui.ctx().request_repaint_after(Duration::from_millis(16));
}

impl Dialog {
    fn menu(ctx: &Context, item: Item, at: Pos2, reveal: bool) -> (Option<Self>, Option<Command>) {
        let protected = item.protection();
        let mut chosen = None;
        let area = Area::new(Id::new("context_menu"))
            .fixed_pos(at)
            .order(Order::Foreground)
            .movable(false)
            .constrain(true);
        // A popup only intercepts its own bounds, so the tree can receive
        // another right-click without first dismissing a modal backdrop.
        let menu = area.show(ctx, |ui| {
            panel(5).show(ui, |ui| {
                ui.set_width(210.);
                ui.spacing_mut().item_spacing.y = 1.;
                for (route, label) in [
                    ("open", "Open"),
                    ("reveal", "Show in Explorer"),
                    ("tree", "Show in Tree"),
                    ("rescan", "Rescan folder"),
                    ("copy", "Copy"),
                    ("copyPath", "Copy as path"),
                    ("rename", "Rename…"),
                    ("recycle", "Delete…"),
                    ("properties", "Properties"),
                ] {
                    if route == "tree" && !reveal || route == "rescan" && !item.rescan {
                        continue;
                    }
                    if route == "copy" || route == "properties" {
                        ui.separator();
                    }
                    let allowed = protected.is_none()
                        || !(matches!(route, "rename" | "recycle")
                            || (route == "open" && item.files.is_none()));
                    if menu_row(ui, label, allowed, route == "recycle") {
                        chosen = Some(route);
                    }
                    if route == "recycle"
                        && let Some(reason) = protected
                    {
                        ui.add(Label::new(RichText::new(reason).small().weak()).truncate())
                            .on_hover_text(reason);
                    }
                }
            });
        });
        match chosen {
            Some("tree") => (None, Some(Command::Reveal(item.parent, item.slot))),
            Some("rescan") => (None, Some(Command::Rescan(item.parent, item.slot))),
            Some("recycle") => (Some(Self::Confirm(item)), None),
            Some("properties") => (Some(Self::Properties(item)), None),
            Some("rename") => {
                let name = item.name.clone();
                (Some(Self::Rename(item, name)), None)
            }
            Some(route) => (None, Some(Command::File(item, route, String::new()))),
            None if ctx.input(|i| {
                i.key_pressed(Key::Escape)
                    || (i.pointer.primary_clicked()
                        && i.pointer
                            .interact_pos()
                            .is_some_and(|p| !menu.response.rect.contains(p)))
            }) =>
            {
                (None, None)
            }
            _ => (Some(Self::Menu(item, at, reveal)), None),
        }
    }

    pub fn show(mut self, ctx: &Context) -> (Option<Self>, Option<Command>) {
        if let Self::BatchMenu(items, at) = self {
            let menu = Area::new(Id::new("batch_menu"))
                .fixed_pos(at)
                .order(Order::Foreground)
                .movable(false)
                .constrain(true)
                .show(ctx, |ui| {
                    panel(5)
                        .show(ui, |ui| {
                            ui.set_width(210.);
                            ui.spacing_mut().item_spacing.y = 1.;
                            let copy = menu_row(ui, "Copy paths", true, false);
                            let delete = menu_row(ui, "Delete…", true, true);
                            (copy, delete)
                        })
                        .inner
                });
            if menu.inner.0 {
                ctx.copy_text(
                    items
                        .iter()
                        .map(|item| item.path.to_string_lossy())
                        .collect::<Vec<_>>()
                        .join("\r\n"),
                );
                return (None, None);
            }
            if menu.inner.1 {
                return (Some(Self::BatchConfirm(items)), None);
            }
            if menu.response.clicked_elsewhere() && ctx.input(|i| i.pointer.primary_clicked())
                || ctx.input(|i| i.key_pressed(Key::Escape))
            {
                return (None, None);
            }
            return (Some(Self::BatchMenu(items, at)), None);
        }
        if let Self::Review(review) = &mut self {
            return match review.show(ctx) {
                None => (Some(self), None),
                Some(files) if files.is_empty() => (None, None),
                Some(files) => (None, Some(Command::Recycle(files))),
            };
        }
        if let Self::Skipped(report) = &mut self {
            return if report.show(ctx) {
                (None, None)
            } else {
                (Some(self), None)
            };
        }
        if let Self::Menu(item, at, reveal) = self {
            return Self::menu(ctx, item, at, reveal);
        }
        let id = Id::new(std::mem::discriminant(&self));
        let response = Modal::new(id)
            .frame(panel(21))
            .backdrop_color(Color32::from_black_alpha(155))
            .show(ctx, |ui| {
                ui.set_width(if matches!(self, Self::License(_)) {
                    (ctx.screen_rect().width() - 90.).min(660.)
                } else if matches!(self, Self::Notes) {
                    (ctx.screen_rect().width() - 90.).min(510.)
                } else {
                    400.
                });
                if matches!(self, Self::Update(_) | Self::Downloading) {
                    ui.horizontal(|ui| {
                        let (rect, _) = ui.allocate_exact_size(Vec2::splat(17.), Sense::hover());
                        chrome::logo(ui.painter(), rect.min, 17.);
                        ui.label("Blockscope");
                    });
                    ui.separator();
                }
                match &mut self {
                    Self::Notes => release_notes(ui),
                    Self::Working(title, cancel) => {
                        ui.heading(*title);
                        progress(ui);
                        if cancel.stop.load(std::sync::atomic::Ordering::Relaxed) {
                            ui.weak("Stopping…");
                            Decision::Keep
                        } else {
                            actions(ui, "Cancel", "")
                        }
                    }
                    Self::Update(r) => {
                        ui.heading("Update available");
                        ui.label(format!("Blockscope {} is ready to install.", r.version));
                        ui.weak("Restarting clears the current scan.");
                        actions(ui, "Not now", "Update and restart")
                    }
                    Self::Downloading => {
                        ui.heading("Updating Blockscope");
                        ui.label("Downloading and verifying the update…");
                        progress(ui);
                        Decision::Keep
                    }
                    Self::Message(title, message) => {
                        heading(ui, title);
                        ScrollArea::vertical().max_height(180.).show(ui, |ui| {
                            ui.add(Label::new(message.as_str()).wrap().selectable(true));
                        });
                        actions(ui, "Close", "")
                    }
                    Self::BatchConfirm(items) => {
                        heading(ui, "Move to Recycle Bin?");
                        ui.weak(format!(
                            "{} {}",
                            items.len(),
                            if items.len() == 1 { "item" } else { "items" }
                        ));
                        if items.iter().any(|i| i.folder) {
                            ui.weak("Includes folder contents, even unscanned files.");
                        }
                        ScrollArea::vertical().max_height(138.).show_rows(
                            ui,
                            40.,
                            items.len(),
                            |ui, range| {
                                for i in range {
                                    let path = &items[i].path;
                                    ui.allocate_ui_with_layout(
                                        vec2(ui.available_width(), 40.),
                                        Layout::top_down(Align::Min),
                                        |ui| {
                                            ui.spacing_mut().item_spacing.y = 2.;
                                            ui.add(
                                                Label::new(
                                                    path.file_name().unwrap().to_string_lossy(),
                                                )
                                                .truncate(),
                                            );
                                            ui.add(
                                                Label::new(
                                                    RichText::new(
                                                        path.parent().unwrap().to_string_lossy(),
                                                    )
                                                    .small()
                                                    .weak(),
                                                )
                                                .truncate(),
                                            );
                                        },
                                    )
                                    .response
                                    .on_hover_text(path.to_string_lossy());
                                }
                            },
                        );
                        ui.weak("Protected or changed items will be skipped.");
                        actions(ui, "Cancel", "Move to Recycle Bin")
                    }
                    Self::BatchMenu(..) => unreachable!(),
                    Self::Confirm(item) => {
                        heading(ui, "Move to Recycle Bin?");
                        detail(ui, "Name", &item.name);
                        detail(ui, "Path", item.path());
                        ui.weak(if item.files.is_some() {
                            "This moves the entire folder, including files not yet scanned."
                        } else {
                            "You can restore this file from the Recycle Bin."
                        });
                        actions(ui, "Cancel", "Move to Recycle Bin")
                    }
                    Self::Rename(item, name) => {
                        heading(ui, "Rename");
                        detail(ui, "Current", &item.name);
                        let input = ui.add(
                            TextEdit::singleline(name)
                                .hint_text("Enter a name")
                                .desired_width(f32::INFINITY)
                                .margin(Margin::symmetric(10, 9)),
                        );
                        let valid = !name.trim().is_empty();
                        if valid && input.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                            return Decision::Accept;
                        }
                        input.request_focus();
                        actions_enabled(ui, "Cancel", "Rename", valid)
                    }
                    Self::Properties(item) => {
                        heading(ui, "Properties");
                        detail(ui, "Name", &item.name);
                        detail(ui, "Path", item.path());
                        detail(
                            ui,
                            if item.allocated { "On disk" } else { "Size" },
                            &crate::tree::size(item.bytes),
                        );
                        if let Some(n) = item.files {
                            detail(ui, "Files", &n.to_string());
                        }
                        if let Some(stamp) = item.info["modified"].as_u64().and_then(modified) {
                            detail(ui, "Modified", &stamp);
                        }
                        if let Some(reason) = item.protection() {
                            ui.weak(reason);
                        }
                        actions(ui, "Close", "")
                    }
                    Self::License(page) => {
                        ui.heading("Licenses");
                        ui.horizontal(|ui| {
                            for (idx, label) in
                                ["Blockscope", "Geist Pixel · OFL", "Third-party notices"]
                                    .iter()
                                    .enumerate()
                            {
                                ui.selectable_value(page, idx, *label)
                                    .on_hover_cursor(CursorIcon::PointingHand);
                            }
                        });
                        let text = [
                            include_str!("../LICENSE"),
                            include_str!("../FONT-LICENSE.txt"),
                            include_str!("../THIRD-PARTY-NOTICES.txt"),
                        ][*page];
                        ui.separator();
                        ScrollArea::vertical()
                            .id_salt(*page)
                            .max_height((ctx.screen_rect().height() - 270.).min(520.))
                            .show(ui, |ui| {
                                ui.add(Label::new(text).wrap().selectable(true));
                            });
                        actions(ui, "Close", "")
                    }
                    Self::Filters(filters) => {
                        filters.show(ui);
                        actions(ui, "Cancel", "Apply filters")
                    }
                    Self::Menu(..) | Self::Review(_) | Self::Skipped(_) => unreachable!(),
                }
            });
        if let Self::Working(_, cancel) = &self {
            if response.should_close() || matches!(response.inner, Decision::Cancel) {
                cancel
                    .stop
                    .store(true, std::sync::atomic::Ordering::Relaxed);
            }
            return (Some(self), None);
        }
        if !matches!(self, Self::Downloading)
            && (response.should_close() || matches!(response.inner, Decision::Cancel))
        {
            return (None, None);
        }
        if matches!(response.inner, Decision::Accept) {
            let cmd = match self {
                Self::BatchConfirm(items) => Command::Batch(items),
                Self::Filters(filters) => Command::Apply(filters),
                Self::Update(release) => Command::Install(release),
                Self::Rename(item, name) => Command::File(item, "rename", name),
                Self::Confirm(item) => Command::File(item, "recycle", String::new()),
                _ => unreachable!(),
            };
            return (None, Some(cmd));
        }
        (Some(self), None)
    }
}

pub fn notice(ctx: &Context, message: &str, elapsed: Option<Duration>) {
    Area::new(Id::new("recycling"))
        .order(Order::Foreground)
        .anchor(Align2::CENTER_BOTTOM, [0., -24.])
        .interactable(false)
        .show(ctx, |ui| {
            panel(16).show(ui, |ui| {
                ui.set_width(400.);
                if let Some(elapsed) = elapsed {
                    ui.label(format!(
                        "Moving to Recycle Bin…    {:.1} s",
                        elapsed.as_secs_f32()
                    ));
                }
                ui.add(Label::new(message).truncate());
                if elapsed.is_some() {
                    progress(ui);
                }
            });
        });
}
