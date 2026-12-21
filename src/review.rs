use crate::{
    items,
    scan::{Candidate, Progress},
    tree::size,
};
use eframe::egui::*;
use std::{
    fs::File,
    io::Read,
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::{Arc, mpsc},
    thread,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT,
};

const LINE: Color32 = Color32::from_gray(48);
const MUTED: Color32 = Color32::from_gray(161);
const ROW: f32 = 53.;

enum State {
    Pending,
    Ready(bool),
    Blocked(String),
}

enum Preview {
    Text(String),
    Info,
}

struct Check {
    index: usize,
    result: Result<Option<Preview>, String>,
}

pub struct Review {
    files: Arc<Vec<Candidate>>,
    states: Vec<State>,
    results: mpsc::Receiver<Check>,
    requests: mpsc::Sender<usize>,
    checked: usize,
    blocked: usize,
    selected: usize,
    bytes: u64,
    active: usize,
    fresh: bool,
    preview: Option<Preview>,
    reveal_error: Option<String>,
}

fn excerpt(bytes: &[u8]) -> Option<&str> {
    let text = match std::str::from_utf8(bytes) {
        Ok(s) => s,
        // The prefix may end in the middle of a UTF-8 code point.
        Err(e) if e.error_len().is_none() => std::str::from_utf8(&bytes[..e.valid_up_to()]).ok()?,
        Err(_) => return None,
    };
    let text = text.trim_start_matches('\u{feff}');
    if text.is_empty()
        || text
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
    {
        return None;
    }
    Some(text)
}

fn inspect(
    root: &Path,
    progress: &Progress,
    file: &Candidate,
    preview: bool,
) -> Result<Option<Preview>, String> {
    let path = progress.recycle_target(root, file.parent, file.slot)?;
    if path != file.path {
        return Err("Path changed since the scan.".into());
    }
    let details = items::action("details", &path, "")?;
    if let Some(reason) = details["protected"].as_str() {
        return Err(reason.into());
    }
    let mut input = File::options()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(&path)
        .map_err(|e| e.to_string())?;
    let meta = input.metadata().map_err(|e| e.to_string())?;
    if !meta.is_file()
        || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || meta.len() != file.bytes
    {
        return Err("File changed since the scan.".into());
    }
    // Check actual read access, but fetch content only for the focused row.
    if !preview {
        if file.bytes != 0 {
            input.read_exact(&mut [0]).map_err(|e| e.to_string())?;
        }
        return Ok(None);
    }
    let mut buf = [0; 2048];
    let n = file.bytes.min(buf.len() as u64) as usize;
    input.read_exact(&mut buf[..n]).map_err(|e| e.to_string())?;
    Ok(Some(match excerpt(&buf[..n]) {
        Some(text) => Preview::Text(text.to_owned()),
        None => Preview::Info,
    }))
}

impl Review {
    pub fn new(
        ctx: &Context,
        root: PathBuf,
        progress: Arc<Progress>,
        files: Vec<Candidate>,
    ) -> Self {
        let files = Arc::new(files);
        let states = (0..files.len()).map(|_| State::Pending).collect();
        let (send, results) = mpsc::sync_channel(128);
        let (requests, focus) = mpsc::channel::<usize>();
        let count = files.len();
        let work = Arc::downgrade(&files);
        let ctx = ctx.clone();
        thread::spawn(move || {
            let mut next = 0;
            loop {
                // Prioritize a new preview over the background sweep. Dropping the
                // dialog disconnects both channels, including a blocked send/recv.
                let request = if next < count {
                    focus.try_iter().last()
                } else {
                    let Ok(i) = focus.recv() else { break };
                    Some(focus.try_iter().last().unwrap_or(i))
                };
                let index = request.unwrap_or(next);
                if index == next {
                    next += 1;
                }
                let Some(files) = work.upgrade() else { break };
                let result = inspect(
                    &root,
                    &progress,
                    &files[index],
                    request.is_some() || index == 0,
                );
                drop(files);
                if send.send(Check { index, result }).is_err() {
                    break;
                }
                ctx.request_repaint();
            }
        });
        Self {
            files,
            states,
            results,
            requests,
            checked: 0,
            blocked: 0,
            selected: 0,
            bytes: 0,
            active: 0,
            fresh: true,
            preview: None,
            reveal_error: None,
        }
    }

    fn select(&mut self, i: usize, selected: bool) {
        if selected {
            self.selected += 1;
            self.bytes += self.files[i].bytes;
        } else {
            self.selected -= 1;
            self.bytes -= self.files[i].bytes;
        }
        self.states[i] = State::Ready(selected);
    }

    fn receive(&mut self) {
        while let Ok(Check { index: i, result }) = self.results.try_recv() {
            if matches!(self.states[i], State::Blocked(_)) {
                continue;
            }
            let pending = matches!(self.states[i], State::Pending);
            if pending {
                self.checked += 1;
            }
            match result {
                Ok(preview) => {
                    if pending {
                        self.select(i, true);
                    }
                    if i == self.active && preview.is_some() {
                        self.preview = preview;
                    }
                }
                Err(reason) => {
                    if matches!(self.states[i], State::Ready(true)) {
                        self.select(i, false);
                    }
                    self.states[i] = State::Blocked(reason);
                    self.blocked += 1;
                }
            }
        }
    }

    fn row(&mut self, ui: &mut Ui, i: usize) {
        let (_, row) = ui.allocate_space(vec2(ui.available_width(), ROW));
        let body = row.with_min_x(row.left() + 38.);
        let response = ui
            .interact(body, ui.id().with(i), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        let p = ui.painter();
        if self.active == i || response.hovered() || response.has_focus() {
            p.rect_filled(
                row,
                0.,
                Color32::from_gray(if self.active == i { 36 } else { 23 }),
            );
        }
        p.hline(row.x_range(), row.bottom() - 0.5, Stroke::new(1_f32, LINE));
        let file = &self.files[i];
        let path = file.path.to_string_lossy();
        let name = file.path.file_name().unwrap_or_default().to_string_lossy();
        let right = row.right() - 17.;
        let top = row.top() + 15.;
        let ink = if matches!(self.states[i], State::Ready(_)) {
            Color32::WHITE
        } else {
            MUTED
        };
        crate::tree::text(
            p,
            body.with_max_x(right - 186.).with_max_y(row.top() + 30.),
            Align2::LEFT_CENTER,
            name,
            16.,
            ink,
        );
        p.text(
            pos2(right - 116., top),
            Align2::RIGHT_CENTER,
            format!("{} d", file.days),
            FontId::proportional(15.),
            MUTED,
        );
        p.text(
            pos2(right, top),
            Align2::RIGHT_CENTER,
            size(file.bytes),
            FontId::proportional(15.),
            ink,
        );
        let detail = match &self.states[i] {
            State::Pending => "Checking…",
            State::Ready(_) => path.as_ref(),
            State::Blocked(reason) => reason.as_str(),
        };
        crate::tree::text(
            p,
            body.with_max_x(right).with_min_y(row.top() + 23.),
            Align2::LEFT_CENTER,
            detail,
            13.,
            MUTED,
        );
        if response.on_hover_text(path.as_ref()).clicked() && i != self.active {
            self.active = i;
            ui.ctx().request_repaint();
            self.preview = None;
            self.reveal_error = None;
            if !matches!(self.states[i], State::Blocked(_)) {
                let _ = self.requests.send(i);
            }
        }
        let mut selected = matches!(self.states[i], State::Ready(true));
        let mut check = ui.new_child(
            UiBuilder::new()
                .max_rect(row.with_min_x(row.left() + 9.).with_max_x(body.left()))
                .layout(Layout::left_to_right(Align::Center)),
        );
        if check
            .add_enabled(
                matches!(self.states[i], State::Ready(_)),
                Checkbox::without_text(&mut selected),
            )
            .on_hover_cursor(CursorIcon::PointingHand)
            .changed()
        {
            self.select(i, selected);
        }
    }

    fn details(&mut self, ui: &mut Ui, height: f32, reset: bool) {
        let file = &self.files[self.active];
        ui.horizontal(|ui| {
            ui.label(if matches!(self.preview, Some(Preview::Text(_))) {
                "Text excerpt"
            } else {
                "Preview"
            });
            let age = match file.days {
                0 => "under 24h ago".to_owned(),
                1 => "1 day ago".to_owned(),
                days => format!("{days} days ago"),
            };
            ui.weak(format!("{}  ·  Modified {age}", size(file.bytes)));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("Show in Explorer").clicked() {
                    self.reveal_error = items::action("reveal", &file.path, "").err();
                }
            });
        });
        let mut scroll = ScrollArea::vertical()
            .id_salt("preview")
            .max_height(height)
            .auto_shrink([false, false]);
        if reset {
            scroll = scroll.vertical_scroll_offset(0.);
        }
        scroll.show(ui, |ui| {
            ui.add(
                Label::new(file.path.to_string_lossy().as_ref())
                    .wrap()
                    .selectable(true),
            );
            if let Some(error) = &self.reveal_error {
                ui.label(error);
            }
            if let State::Blocked(reason) = &self.states[self.active] {
                ui.label(format!("Excluded: {reason}"));
                return;
            }
            match &self.preview {
                None => {
                    ui.weak("Checking…");
                }
                Some(Preview::Info) => {
                    ui.weak(format!("{} bytes  ·  No plain text preview", file.bytes));
                }
                Some(Preview::Text(text)) => {
                    ui.add(
                        Label::new(RichText::new(text).color(MUTED))
                            .wrap()
                            .selectable(true),
                    );
                }
            }
        });
    }

    pub fn show(&mut self, ctx: &Context) -> Option<Vec<Candidate>> {
        if self.files.is_empty() {
            return Some(Vec::new());
        }
        self.receive();
        let screen = ctx.screen_rect();
        let room = (screen.height() - 250.).clamp(144., 550.);
        let preview_height = (room * 0.32).max(82.);
        let complete = self.checked == self.files.len();
        let frame = Frame::NONE
            .fill(Color32::from_gray(10))
            .stroke(Stroke::new(1_f32, Color32::from_gray(64)))
            .inner_margin(17);
        let response = Modal::new(Id::new("review_files"))
            .frame(frame)
            .backdrop_color(Color32::from_black_alpha(155))
            .show(ctx, |ui| {
                ui.set_width((screen.width() - 72.).min(820.));
                ui.spacing_mut().item_spacing.y = 6.;
                ui.horizontal(|ui| {
                    ui.heading("Review files");
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if !complete {
                            ui.weak(format!("Checking {} / {}", self.checked, self.files.len()));
                        } else if self.blocked > 0 {
                            ui.weak(format!("{} unavailable", self.blocked));
                        }
                    });
                });
                ui.weak("Age is based on when a file was last modified, not last used.");
                let previous = self.active;
                Frame::NONE.stroke(Stroke::new(1_f32, LINE)).show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.;
                    let mut list = ScrollArea::vertical()
                        .id_salt("review_list")
                        .max_height(((room - preview_height) / ROW).floor().max(1.) * ROW)
                        .auto_shrink([false, true]);
                    if self.fresh {
                        list = list.vertical_scroll_offset(0.);
                    }
                    list.show_rows(ui, ROW, self.files.len(), |ui, range| {
                        for i in range {
                            self.row(ui, i);
                        }
                    });
                });
                self.details(ui, preview_height, self.fresh || previous != self.active);
                self.fresh = false;
                ui.separator();
                let ready = complete
                    && self.selected > 0
                    && (self.preview.is_some()
                        || matches!(self.states[self.active], State::Blocked(_)));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let accept = ui
                        .add_enabled(
                            ready,
                            Button::new(RichText::new("Move to Recycle Bin").color(Color32::BLACK))
                                .fill(Color32::WHITE)
                                .min_size(vec2(80., 38.)),
                        )
                        .clicked();
                    let cancel = ui
                        .add(Button::new("Cancel").min_size(vec2(76., 38.)))
                        .clicked();
                    ui.add(
                        Label::new(format!(
                            "{} selected  ·  {}",
                            self.selected,
                            size(self.bytes)
                        ))
                        .truncate(),
                    );
                    (cancel, accept)
                })
                .inner
            });
        if response.should_close() || response.inner.0 {
            return Some(Vec::new());
        }
        response.inner.1.then(|| {
            let mut files = Arc::unwrap_or_clone(std::mem::take(&mut self.files));
            let mut states = self.states.iter();
            files.retain(|_| matches!(states.next(), Some(State::Ready(true))));
            files
        })
    }
}
