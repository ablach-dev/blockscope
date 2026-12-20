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
    Filters(crate::tree::cleanup::Filters),
    Review(crate::review::Review),
    Menu(Item, Pos2),
    Confirm(Item),
    Properties(Item),
    Rename(Item, String),
    License(usize),
    Update(Release),
    Downloading,
    Message(&'static str, String),
}
pub enum Command {
    Apply(crate::tree::cleanup::Filters),
    Recycle(Vec<crate::scan::Candidate>),
    File(Item, &'static str, String),
    Install(Release),
}

enum Decision {
    Keep,
    Cancel,
    Accept,
}

fn modified(ms: u64) -> Option<String> {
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
        "Modified {:04}-{:02}-{:02}  {:02}:{:02}:{:02}",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond
    ))
}

fn panel(padding: i8) -> Frame {
    Frame::NONE
        .fill(Color32::from_gray(10))
        .stroke(Stroke::new(1_f32, Color32::from_gray(64)))
        .inner_margin(padding)
}
fn actions(ui: &mut Ui, cancel: &str, accept: &str) -> Decision {
    ui.add_space(10.);
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        if !accept.is_empty()
            && ui
                .add(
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
    fn menu(ctx: &Context, item: Item, at: Pos2) -> (Option<Self>, Option<Command>) {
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
                    ("copy", "Copy"),
                    ("copyPath", "Copy as path"),
                    ("rename", "Rename…"),
                    ("recycle", "Delete…"),
                    ("properties", "Properties"),
                ] {
                    if route == "copy" || route == "properties" {
                        ui.separator();
                    }
                    let allowed = protected.is_none()
                        || !(matches!(route, "rename" | "recycle")
                            || (route == "open" && item.files.is_none()));
                    let (rect, b) = ui.allocate_exact_size(
                        vec2(210., 33.),
                        if allowed {
                            Sense::click()
                        } else {
                            Sense::hover()
                        },
                    );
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
                    if allowed && b.clicked() {
                        chosen = Some(route);
                    }
                    if route == "recycle" {
                        ui.painter().text(
                            b.rect.right_center() - vec2(10., 0.),
                            Align2::RIGHT_CENTER,
                            "Del",
                            FontId::proportional(13.),
                            Color32::GRAY,
                        );
                        if let Some(reason) = protected {
                            ui.small(reason);
                        }
                    }
                }
            });
        });
        match chosen {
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
            _ => (Some(Self::Menu(item, at)), None),
        }
    }

    pub fn show(mut self, ctx: &Context) -> (Option<Self>, Option<Command>) {
        if let Self::Review(review) = &mut self {
            return match review.show(ctx) {
                None => (Some(self), None),
                Some(files) if files.is_empty() => (None, None),
                Some(files) => (None, Some(Command::Recycle(files))),
            };
        }
        if let Self::Menu(item, at) = self {
            return Self::menu(ctx, item, at);
        }
        let id = Id::new(std::mem::discriminant(&self));
        let response=Modal::new(id).frame(panel(21)).backdrop_color(Color32::from_black_alpha(155)).show(ctx,|ui|{
            ui.set_width(if matches!(self,Self::License(_)){(ctx.screen_rect().width()-90.).min(660.)}else{400.});
            if matches!(self,Self::Update(_)|Self::Downloading){
                ui.horizontal(|ui|{
                    let (rect,_)=ui.allocate_exact_size(Vec2::splat(17.),Sense::hover());
                    chrome::logo(ui.painter(),rect.min,17.);
                    ui.label("Blockscope");
                });
                ui.separator();
            }
            match &mut self{
                Self::Update(r)=>{
                    ui.heading("Update available");
                    ui.label(format!("Blockscope {} is available. Installing it will restart Blockscope and clear the current scan.",r.version));
                    actions(ui,"Not now","Update and restart")
                }
                Self::Downloading=>{
                    ui.heading("Updating Blockscope");ui.label("Downloading and verifying the update…");progress(ui);Decision::Keep
                }
                Self::Message(title,message)=>{ui.heading(*title);ui.label(message.as_str());actions(ui,"Done","")}
                Self::Confirm(item)=>{
                    ui.heading("Move to Recycle Bin?");ui.add(Label::new(item.path()).wrap());
                    ui.weak(if item.files.is_some(){"This moves the entire folder, including files not yet scanned."}else{"You can restore this file from the Windows Recycle Bin."});
                    actions(ui,"Cancel","Move to Recycle Bin")
                }
                Self::Rename(_,name)=>{
                    ui.heading("Rename");
                    let input=ui.add(TextEdit::singleline(name).desired_width(f32::INFINITY));
                    if input.lost_focus()&&ui.input(|i|i.key_pressed(Key::Enter)){return Decision::Accept;}
                    input.request_focus();actions(ui,"Cancel","Rename")
                }
                Self::Properties(item)=>{
                    ui.heading("Properties");ui.add(Label::new(item.path()).wrap());
                    ui.label(format!("{}{}",crate::tree::size(item.bytes),item.files.map_or_else(String::new,|n|format!("  ·  {n} files"))));
                    if let Some(stamp)=item.info["modified"].as_u64().and_then(modified){ui.weak(stamp);}
                    if let Some(reason)=item.protection(){ui.weak(reason);}
                    actions(ui,"Close","")
                }
                Self::License(page)=>{
                    ui.heading("Licenses");
                    ui.horizontal(|ui|{
                        for (idx,label) in ["Blockscope","Geist Pixel · OFL","Third-party notices"].iter().enumerate(){
                            ui.selectable_value(page,idx,*label);
                        }
                    });
                    let text=[include_str!("../LICENSE"),include_str!("../FONT-LICENSE.txt"),include_str!("../THIRD-PARTY-NOTICES.txt")][*page];
                    ScrollArea::vertical().id_salt(*page).max_height(ctx.screen_rect().height()*0.62).show(ui,|ui|{
                        ui.add(Label::new(text).wrap().selectable(true));
                    });
                    actions(ui,"Close","")
                }
                Self::Filters(filters)=>{
                    filters.show(ui);
                    actions(ui,"Cancel","Apply filters")
                }
                Self::Menu(..)|Self::Review(_)=>unreachable!(),
            }
        });
        if !matches!(self, Self::Downloading)
            && (response.should_close() || matches!(response.inner, Decision::Cancel))
        {
            return (None, None);
        }
        if matches!(response.inner, Decision::Accept) {
            let cmd = match self {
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
