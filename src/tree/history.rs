use super::*;
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Read, Write},
    path::Path,
    sync::{LazyLock, mpsc},
    time::{SystemTime, UNIX_EPOCH},
};

mod manager;

const RUNS: usize = 30;
const MAX_RECORDS: usize = 1024;
const ITEMS: usize = 512;
const MAX_FILE: u64 = 12 << 20;
const FILE: &str = "history.json";

// Root, local completion time, total bytes, skipped, child count, name -> (folder, bytes).
type Children = BTreeMap<String, (bool, u64)>;
type Record = (String, String, u64, u64, usize, Children);

struct Run {
    time: String,
    bytes: u64,
    skipped: u64,
    count: usize,
    children: Children,
}

impl Run {
    fn incomplete(&self) -> bool {
        self.skipped != 0 || self.count > self.children.len()
    }
}

fn load(path: &Path) -> io::Result<Vec<Record>> {
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut data = Vec::new();
    file.take(MAX_FILE + 1).read_to_end(&mut data)?;
    if data.len() as u64 > MAX_FILE {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "History is too large",
        ));
    }
    let records: Vec<Record> = serde_json::from_slice(&data)?;
    if records.len() > MAX_RECORDS || records.iter().any(|r| r.5.len() > ITEMS) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Invalid history",
        ));
    }
    Ok(records)
}

type Archive = BTreeMap<String, Vec<Run>>;

fn archive(records: Vec<Record>) -> Archive {
    let mut locations = Archive::new();
    for (root, time, bytes, skipped, count, children) in records {
        locations.entry(root).or_default().push(Run {
            time,
            bytes,
            skipped,
            count,
            children,
        });
    }
    locations
}

fn update(dir: &Path, request: Request) -> io::Result<Archive> {
    if matches!(request, Request::Load) {
        return load(&dir.join(FILE)).map(archive);
    }
    fs::create_dir_all(dir)?;
    // Lock a stable file, not the JSON file being replaced, across app instances.
    let lock = fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .read(true)
        .open(dir.join("history.lock"))?;
    lock.lock()?;
    let path = dir.join(FILE);
    if matches!(request, Request::Clear) {
        return match fs::remove_file(path) {
            Ok(()) => Ok(Archive::new()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Archive::new()),
            Err(e) => Err(e),
        };
    }
    let mut records = load(&path)?;
    match request {
        Request::Save(record) => {
            let mut seen = 0;
            records.retain(|r| {
                if r.0 != record.0 {
                    return true;
                }
                seen += 1;
                seen < RUNS
            });
            records.insert(0, record);
        }
        Request::Delete(selected) => {
            // Match each saved record once, even if another instance inserted a scan.
            for record in selected {
                if let Some(index) = records.iter().position(|r| r == &record) {
                    records.remove(index);
                }
            }
        }
        _ => unreachable!(),
    }
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    let kept = write_records(&mut tmp, &records, MAX_FILE as usize)?;
    records.truncate(kept);
    tmp.persist(path).map_err(|e| e.error)?;
    Ok(archive(records))
}

// Newest first. Reserve space for the closing bracket before accepting each record.
fn write_records(out: &mut impl Write, records: &[Record], limit: usize) -> io::Result<usize> {
    out.write_all(b"[")?;
    let mut buf = Vec::new();
    let mut used = 2;
    let mut kept = 0;
    for record in records.iter().take(MAX_RECORDS) {
        buf.clear();
        if kept > 0 {
            buf.push(b',');
        }
        serde_json::to_writer(&mut buf, record)?;
        if used + buf.len() > limit {
            if kept == 0 {
                return Err(io::Error::other(
                    "Snapshot exceeds the history storage limit",
                ));
            }
            break;
        }
        out.write_all(&buf)?;
        used += buf.len();
        kept += 1;
    }
    out.write_all(b"]")?;
    Ok(kept)
}

enum Request {
    Load,
    Save(Record),
    Delete(Vec<Record>),
    Clear,
}

struct Job {
    request: Request,
    reply: mpsc::Sender<io::Result<Archive>>,
    ctx: egui::Context,
}

// A single FIFO survives Tree resets. Clearing cannot be undone by an older pending save.
fn submit(job: Job) {
    static QUEUE: LazyLock<mpsc::Sender<Job>> = LazyLock::new(|| {
        let (tx, rx) = mpsc::channel::<Job>();
        std::thread::spawn(move || {
            for job in rx {
                let result = crate::data_dir()
                    .ok_or_else(|| io::Error::other("Local data directory unavailable"))
                    .and_then(|dir| update(&dir, job.request));
                if job.reply.send(result).is_ok() {
                    job.ctx.request_repaint();
                }
            }
        });
        tx
    });
    let _ = QUEUE.send(job);
}

struct Change {
    name: String,
    before: Option<u64>,
    after: Option<u64>,
    status: &'static str,
}

fn compare(now: &Run, then: &Run) -> Vec<Change> {
    let mut rows = Vec::new();
    for (name, &(folder, bytes)) in &now.children {
        let (before, status) = match then.children.get(name) {
            Some(&(was_folder, old)) if folder != was_folder => (Some(old), "Replaced"),
            Some(&(_, old)) if old == bytes => continue,
            Some(&(_, old)) => (Some(old), if bytes > old { "Grew" } else { "Shrank" }),
            None if then.incomplete() => (None, "Unknown"),
            None => (None, "Added"),
        };
        rows.push(Change {
            name: name.clone(),
            before,
            after: Some(bytes),
            status,
        });
    }
    for (name, &(_, bytes)) in &then.children {
        if !now.children.contains_key(name) {
            rows.push(Change {
                name: name.clone(),
                before: Some(bytes),
                after: None,
                status: if now.incomplete() {
                    "Unknown"
                } else {
                    "Removed"
                },
            });
        }
    }
    rows.sort_unstable_by(|a, b| {
        let key = |row: &Change| {
            let amount = row.before.unwrap_or(0).abs_diff(row.after.unwrap_or(0));
            (row.status == "Unknown", std::cmp::Reverse(amount))
        };
        key(a).cmp(&key(b)).then_with(|| a.name.cmp(&b.name))
    });
    rows
}

fn delta(before: u64, after: u64) -> String {
    match after.cmp(&before) {
        std::cmp::Ordering::Equal => "0 B".to_owned(),
        std::cmp::Ordering::Greater => format!("+{}", size(after - before)),
        std::cmp::Ordering::Less => format!("−{}", size(before - after)),
    }
}

#[derive(Default)]
pub(super) struct History {
    preview_at: Option<Instant>,
    pending: Option<mpsc::Receiver<io::Result<Archive>>>,
    locations: Archive,
    root: String,
    preview_root: Option<String>,
    stopped: bool,
    latest: usize,
    error: Option<String>,
    runs: Vec<Run>,
    baseline: usize,
    changes: Vec<Change>,
    manager: Option<manager::Manager>,
    restore_pair: Option<(usize, usize)>,
    reset_scroll: bool,
}

fn history_popup<T>(
    ui: &Ui,
    anchor: &egui::Response,
    content: impl FnOnce(&mut Ui) -> T,
) -> Option<T> {
    let id = anchor.id.with("popup");
    if anchor.clicked() {
        ui.memory_mut(|m| m.toggle_popup(id));
    }
    egui::popup_below_widget(
        ui,
        id,
        anchor,
        egui::PopupCloseBehavior::CloseOnClick,
        content,
    )
}

fn step_button(ui: &Ui, rect: Rect, id: &str, direction: f32, enabled: bool) -> bool {
    let clicked = if enabled {
        button(ui, rect, (id, direction < 0.), "").clicked()
    } else {
        border(ui.painter(), rect, LINE);
        false
    };
    path(
        ui.painter(),
        rect.center(),
        if enabled {
            WHITE
        } else {
            Color32::from_gray(72)
        },
        &[
            (-3. * direction, -5.),
            (2. * direction, 0.),
            (-3. * direction, 5.),
        ],
    );
    clicked
}

impl History {
    fn children(root: &Folder) -> Children {
        root.entries
            .iter()
            .take(ITEMS)
            .map(|e| (e.name.clone(), (e.folder.is_some(), e.bytes)))
            .collect()
    }

    pub(super) fn preview(
        &mut self,
        scan: &Scan,
        ctx: &egui::Context,
        root: &Folder,
        bytes: u64,
        skipped: u64,
        updated: Instant,
    ) {
        if self.preview_at == Some(updated) && self.stopped == scan.stopped {
            return;
        }
        if self.preview_at.is_none() {
            self.load(ctx, scan.root.to_string_lossy().into_owned());
            self.preview_root = Some(self.root.clone());
        }
        let key = self.preview_root.as_ref().unwrap();
        let active = key == &self.root;
        let runs = if active {
            &mut self.runs
        } else {
            self.locations.get_mut(key).unwrap()
        };
        self.stopped = scan.stopped;
        let run = Run {
            time: if scan.stopped {
                "Partial scan"
            } else {
                "Scanning"
            }
            .into(),
            bytes,
            skipped,
            count: root.entries.len(),
            children: Self::children(root),
        };
        if self.preview_at.replace(updated).is_some() {
            runs[0] = run;
        } else {
            runs.insert(0, run);
        }
        if active && self.latest == 0 && self.baseline > 0 {
            self.recompare();
        }
    }

    fn saved_start(&self) -> usize {
        usize::from(self.preview_root.as_ref() == Some(&self.root))
    }

    fn partial(&self) -> bool {
        self.latest == 0 && self.preview_root.as_ref() == Some(&self.root)
    }

    fn recompare(&mut self) {
        self.changes = compare(&self.runs[self.latest], &self.runs[self.baseline]);
        if self.partial() {
            // Missing names and smaller folder totals can just mean the walk isn't done.
            self.changes.retain(|c| c.after.is_some());
            for c in &mut self.changes {
                if c.status == "Shrank" {
                    c.status = "Pending";
                }
            }
        }
    }
    pub(super) fn record(
        &mut self,
        scan: &Scan,
        ctx: &egui::Context,
        root: &super::Folder,
        bytes: u64,
        skipped: u64,
    ) {
        let ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        let time = crate::dialogs::modified(ms).unwrap_or_else(|| "Time unavailable".into());
        let children = Self::children(root);
        let record = (
            scan.root.to_string_lossy().into_owned(),
            time,
            bytes,
            skipped,
            root.entries.len(),
            children,
        );
        *self = Self {
            root: record.0.clone(),
            ..Default::default()
        };
        self.start(ctx, Request::Save(record));
    }

    pub(super) fn load(&mut self, ctx: &egui::Context, root: String) {
        *self = Self {
            root,
            ..Default::default()
        };
        self.start(ctx, Request::Load);
    }

    fn select_root(&mut self, root: String) {
        if !self.runs.is_empty() {
            self.locations.insert(
                std::mem::take(&mut self.root),
                std::mem::take(&mut self.runs),
            );
        }
        self.runs = self.locations.remove(&root).unwrap_or_default();
        self.root = root;
        self.latest = 0;
        self.baseline = usize::from(self.runs.len() > 1);
        self.changes.clear();
        self.reset_scroll = true;
        if self.baseline > 0 {
            self.recompare();
        }
    }

    fn start(&mut self, ctx: &egui::Context, request: Request) {
        let (reply, rx) = mpsc::channel();
        self.pending = Some(rx);
        self.error = None;
        self.manager = None;
        submit(Job {
            request,
            reply,
            ctx: ctx.clone(),
        });
    }

    fn poll(&mut self) {
        let Some(rx) = &self.pending else { return };
        match rx.try_recv() {
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.error = Some("History worker stopped".into())
            }
            Ok(Err(e)) => self.error = Some(format!("Could not update history: {e}")),
            Ok(Ok(mut locations)) => {
                if let Some(key) = &self.preview_root {
                    let runs = if key == &self.root {
                        &mut self.runs
                    } else {
                        self.locations.get_mut(key).unwrap()
                    };
                    locations
                        .entry(key.clone())
                        .or_default()
                        .insert(0, runs.remove(0));
                }
                self.runs.clear();
                self.locations = locations;
                let root = if self.locations.contains_key(&self.root) {
                    self.root.clone()
                } else {
                    self.locations.keys().next().cloned().unwrap_or_default()
                };
                let same_root = self.root == root;
                self.select_root(root);
                if let Some((before, after)) = self.restore_pair.take()
                    && same_root
                    && self.runs.len() > 1
                {
                    self.set_pair(
                        before.min(self.runs.len() - 1),
                        after.min(self.runs.len() - 2),
                    );
                }
            }
        }
        self.pending = None;
    }

    pub(super) fn footer(&self) -> String {
        let count = self.runs.len() - self.saved_start();
        match count {
            0 => "No saved snapshots here".into(),
            1 => "1 saved snapshot here".into(),
            _ => format!("{count} saved snapshots here"),
        }
    }

    fn set_pair(&mut self, before: usize, after: usize) {
        if (before, after) != (self.baseline, self.latest) {
            self.baseline = before.max(after + 1);
            self.latest = after;
            self.reset_scroll = true;
            self.recompare();
        }
    }

    fn trend(&mut self, ui: &Ui, r: Rect) {
        let first = self.saved_start();
        let saved = &self.runs[first..];
        if saved.len() < 2 {
            return;
        }
        let low = saved.iter().map(|s| s.bytes).min().unwrap();
        let high = saved.iter().map(|s| s.bytes).max().unwrap();
        let step = r.width() / (saved.len() - 1) as f32;
        let mut previous = None;
        for (i, run) in saved.iter().enumerate() {
            let y = if high == low {
                r.center().y
            } else {
                r.bottom() - r.height() * ((run.bytes - low) as f32 / (high - low) as f32)
            };
            let point = pos2(r.right() - i as f32 * step, y);
            if let Some(last) = previous {
                ui.painter()
                    .line_segment([last, point], Stroke::new(1.4_f32, MUTED));
            }
            let chosen = [self.latest, self.baseline].contains(&(i + first));
            ui.painter().circle_filled(
                point,
                if chosen { 2.8 } else { 1.4 },
                if chosen { WHITE } else { MUTED },
            );
            previous = Some(point);
        }
        let hover = ui
            .interact(r.expand(4.), ui.id().with("trend"), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        if let Some(pos) = hover.hover_pos() {
            let i = (((r.right() - pos.x) / step).round() as usize).min(saved.len() - 1);
            let index = i + first;
            let before =
                index > self.latest && index.abs_diff(self.baseline) <= index.abs_diff(self.latest);
            let clicked = hover.clicked();
            hover.on_hover_text(format!(
                "{} · {}\nSet as {}",
                saved[i].time,
                size(saved[i].bytes),
                if before { "Before" } else { "After" }
            ));
            if clicked {
                if before {
                    self.set_pair(index, self.latest);
                } else {
                    self.set_pair(self.baseline, index);
                }
            }
        }
    }

    pub(super) fn show(&mut self, ui: &mut Ui, rect: Rect) -> Option<Action> {
        self.poll();
        let top = band(rect, rect.top() + 4., 32.);
        let line = band(
            rect,
            top.bottom() + if self.runs.len() > 1 { 29. } else { 8. },
            32.,
        );
        let more = column(top, top.right() - 34., 34.);
        let p = ui.painter();
        {
            if !self.runs.is_empty() {
                let trend = column(top, more.left() - 155., 140.).shrink2(vec2(4., 5.));
                let has_trend = self.runs.len()
                    >= 2 + usize::from(self.preview_root.as_ref() == Some(&self.root));
                if has_trend {
                    self.trend(ui, trend);
                }
                let root = top.with_max_x(if has_trend {
                    trend.left() - 18.
                } else {
                    more.left() - 12.
                });
                let label = root.shrink2(vec2(10., 0.)).with_max_x(root.right() - 28.);
                if self.locations.is_empty() {
                    if text(p, root, Align2::LEFT_CENTER, &self.root, 16., WHITE) {
                        ui.interact(root, ui.id().with("root"), Sense::hover())
                            .on_hover_text(&self.root);
                    }
                } else {
                    let location = button(ui, root, "history_root", "");
                    let location = if text(p, label, Align2::LEFT_CENTER, &self.root, 16., WHITE) {
                        location.on_hover_text(&self.root)
                    } else {
                        location
                    };
                    path(
                        p,
                        root.right_center() - vec2(15., 0.),
                        MUTED,
                        &[(-4., -2.), (0., 2.), (4., -2.)],
                    );
                    if let Some(Some(key)) = history_popup(ui, &location, |ui| {
                        egui::ScrollArea::vertical()
                            .max_height(160.)
                            .show(ui, |ui| {
                                ui.spacing_mut().item_spacing.y = 2.;
                                for key in std::iter::once(&self.root).chain(self.locations.keys())
                                {
                                    let current = key == &self.root;
                                    let (row, hit) = ui.allocate_exact_size(
                                        vec2(ui.available_width(), 34.),
                                        Sense::click(),
                                    );
                                    let hit = hit.on_hover_cursor(CursorIcon::PointingHand);
                                    let p = ui.painter();
                                    if current || hit.hovered() || hit.has_focus() {
                                        p.rect_filled(row, 0, TRACK);
                                    }
                                    if current {
                                        path(
                                            p,
                                            row.left_center() + vec2(14., 0.),
                                            WHITE,
                                            &[(-5., 0.), (-1., 4.), (6., -4.)],
                                        );
                                    }
                                    if hit.clicked() && !current {
                                        return Some(key.clone());
                                    }
                                    if text(
                                        p,
                                        row.with_min_x(row.left() + 30.)
                                            .with_max_x(row.right() - 8.),
                                        Align2::LEFT_CENTER,
                                        key,
                                        15.,
                                        INK,
                                    ) {
                                        hit.on_hover_text(key);
                                    }
                                }
                                None
                            })
                            .inner
                    }) {
                        self.select_root(key);
                    }
                }
            }
            if self.pending.is_none()
                && (self.saved_start() < self.runs.len()
                    || !self.locations.is_empty()
                    || self.error.is_some())
            {
                let menu = button(ui, more, "history_options", "");
                for x in [-6., 0., 6.] {
                    p.circle_filled(more.center() + vec2(x, 0.), 1.6, INK);
                }
                if let Some(Some(choice)) = history_popup(ui, &menu, |ui| {
                    ui.set_width(190.);
                    if self.saved_start() < self.runs.len()
                        && ui.button("Manage history…").clicked()
                    {
                        return Some(manager::Manager::default());
                    }
                    if ui.button("Clear all locations…").clicked() {
                        return Some(manager::Manager::clear_all());
                    }
                    None
                }) {
                    self.manager = Some(choice);
                    ui.ctx().request_repaint();
                }
            }
        }
        let body = rect.with_min_y(top.bottom() + 8.);
        let Some(now) = self.runs.first() else {
            let message = self.error.as_deref().unwrap_or(if self.pending.is_some() {
                "Updating local history…"
            } else {
                "No saved snapshots. Complete a scan to start history."
            });
            if text(p, body, Align2::CENTER_CENTER, message, 15., MUTED) {
                ui.interact(body, ui.id().with("history_error"), Sense::hover())
                    .on_hover_text(message);
            }
            return None;
        };
        if let Some(err) = &self.error {
            text(
                p,
                line.with_max_x(more.left() - 8.),
                Align2::LEFT_CENTER,
                err,
                14.,
                WHITE,
            );
            return None;
        }
        if self.runs.len() == 1 {
            text(
                p,
                line.with_max_x(more.left() - 8.),
                Align2::LEFT_CENTER,
                format!("{}  ·  {}", now.time, size(now.bytes)),
                16.,
                INK,
            );
            let message = if self.pending.is_some() {
                "Loading snapshots…"
            } else if self.partial() {
                "No previous snapshot. Only completed scans are saved."
            } else {
                "Scan this location again to compare top-level sizes."
            };
            text(
                p,
                body.with_min_y(line.bottom()),
                Align2::CENTER_CENTER,
                message,
                15.,
                MUTED,
            );
            return None;
        }
        let last = self.runs.len() - 1;
        let width = ((line.width() - 30.) / 2.).min(282.);
        let before = column(line, line.left(), width);
        let after = column(line, before.right() + 30., width);
        let picker = |rect: Rect, id: &str, index: usize, min: usize, max: usize| {
            label(
                p,
                band(rect, rect.top() - 23., 22.),
                Align2::LEFT_CENTER,
                id,
                MUTED,
            );
            let older = column(rect, rect.left(), 31.);
            let newer = column(rect, rect.right() - 31., 31.);
            let date = rect.with_min_x(older.right()).with_max_x(newer.left());
            let mut selected = index;
            if step_button(ui, older, id, -1., index < max) {
                selected += 1;
            }
            if step_button(ui, newer, id, 1., index > min) {
                selected -= 1;
            }
            let select = button(ui, date, id, "");
            path(
                p,
                date.right_center() - vec2(14., 0.),
                MUTED,
                &[(-4., -2.), (0., 2.), (4., -2.)],
            );
            let picked = history_popup(ui, &select, |ui| {
                egui::ScrollArea::vertical()
                    .max_height(164.)
                    .show(ui, |ui| {
                        for i in min..=max {
                            if ui
                                .selectable_label(i == index, &self.runs[i].time)
                                .on_hover_cursor(CursorIcon::PointingHand)
                                .clicked()
                            {
                                return Some(i);
                            }
                        }
                        None
                    })
                    .inner
            })
            .flatten()
            .unwrap_or(selected);
            (date, picked)
        };
        let (left, mut baseline) = picker(before, "Before", self.baseline, 1, last);
        let (right, mut latest) = picker(after, "After", self.latest, 0, last - 1);
        if baseline != self.baseline {
            latest = latest.min(baseline - 1);
        } else {
            baseline = baseline.max(latest + 1);
        }
        self.set_pair(baseline, latest);
        let reset = std::mem::take(&mut self.reset_scroll);
        let now = &self.runs[self.latest];
        let then = &self.runs[self.baseline];
        for (cell, run) in [(left, then), (right, now)] {
            text(
                p,
                cell.with_min_x(cell.left() + 8.)
                    .with_max_x(cell.right() - 24.),
                Align2::LEFT_CENTER,
                &run.time,
                15.,
                INK,
            );
        }
        text(
            p,
            column(line, before.right(), 30.),
            Align2::CENTER_CENTER,
            "→",
            16.,
            MUTED,
        );
        let summary = band(body, line.bottom() + 3., 30.);
        let totals = if self.partial() {
            format!(
                "{} previously  ·  {} found",
                size(then.bytes),
                size(now.bytes)
            )
        } else {
            format!(
                "{}  →  {}    {}",
                size(then.bytes),
                size(now.bytes),
                delta(then.bytes, now.bytes)
            )
        };
        let partial = now.incomplete() || then.incomplete();
        let note = if self.partial() {
            now.time.as_str()
        } else if partial {
            "Limited coverage"
        } else {
            "Saved snapshots"
        };
        text(
            p,
            summary.with_max_x(summary.right() - 148.),
            Align2::LEFT_CENTER,
            totals,
            16.,
            WHITE,
        );
        text(
            p,
            column(summary, summary.right() - 144., 144.),
            Align2::RIGHT_CENTER,
            note,
            14.,
            MUTED,
        );
        let response = ui.interact(summary, ui.id().with("coverage"), Sense::hover());
        if response.hovered() {
            response.on_hover_text(format!(
                "Before: {} · {} of {} items · {} skipped\nAfter: {} · {} of {} items · {} skipped\nOnly the largest {ITEMS} top-level items per scan are saved.\nUnknown means the missing side may have been omitted.",
                then.time, then.children.len(), then.count, then.skipped,
                now.time, now.children.len(), now.count, now.skipped));
        }
        let head = band(body, summary.bottom() + 5., 32.);
        panel(p, head);
        let cells = |r: Rect| {
            let width = (r.width() * 0.18).clamp(94., 150.);
            let right = r.right() - 18.;
            let split = right - width * 3.;
            [
                r.with_min_x(r.left() + 10.).with_max_x(split - 94.),
                column(r, split - 86., 82.),
                column(r, split, width),
                column(r, split + width, width),
                column(r, split + width * 2., width),
            ]
        };
        let headers = cells(head);
        for (i, title) in ["Item", "Status", "Before", "After", "Change"]
            .iter()
            .enumerate()
        {
            label(
                p,
                headers[i],
                if i < 2 {
                    Align2::LEFT_CENTER
                } else {
                    Align2::RIGHT_CENTER
                },
                title,
                MUTED,
            );
        }
        let list = body.with_min_y(head.bottom());
        if self.changes.is_empty() {
            text(
                p,
                list,
                Align2::CENTER_CENTER,
                if self.partial() {
                    "No changes found in the scanned items so far."
                } else {
                    "No changes in recorded top-level sizes."
                },
                15.,
                MUTED,
            );
            return None;
        }
        let mut rows = ui.new_child(UiBuilder::new().max_rect(list));
        rows.set_clip_rect(list.intersect(ui.clip_rect()));
        rows.spacing_mut().item_spacing.y = 0.;
        let mut scroll = egui::ScrollArea::vertical()
            .id_salt(("history", &self.root))
            .auto_shrink([false, true]);
        if reset {
            scroll = scroll.vertical_scroll_offset(0.);
        }
        scroll.show_rows(&mut rows, ROW, self.changes.len(), |ui, range| {
            for i in range {
                let row = &self.changes[i];
                let (_, r) = ui.allocate_space(vec2(list.width(), ROW));
                let p = ui.painter();
                let response = ui.interact(r, ui.id().with(i), Sense::hover());
                if response.hovered() {
                    p.rect_filled(r, 0, TRACK);
                    response.on_hover_text(&row.name);
                }
                p.hline(r.x_range(), r.bottom() - 0.5, Stroke::new(1_f32, LINE));
                let [name, status, before, latest, change] = cells(r);
                text(p, name, Align2::LEFT_CENTER, &row.name, 15., INK);
                text(p, status, Align2::LEFT_CENTER, row.status, 14., MUTED);
                for (cell, value) in [(before, row.before), (latest, row.after)] {
                    text(
                        p,
                        cell,
                        Align2::RIGHT_CENTER,
                        value.map_or_else(|| "—".into(), size),
                        14.,
                        INK,
                    );
                }
                let difference = if matches!(row.status, "Unknown" | "Pending") {
                    "—".to_owned()
                } else {
                    delta(row.before.unwrap_or(0), row.after.unwrap_or(0))
                };
                text(p, change, Align2::RIGHT_CENTER, difference, 14., WHITE);
            }
        });
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(items: &[(&str, bool, u64)]) -> Run {
        Run {
            time: String::new(),
            bytes: 0,
            skipped: 0,
            count: items.len(),
            children: items
                .iter()
                .map(|&(name, dir, size)| (name.to_string(), (dir, size)))
                .collect(),
        }
    }

    #[test]
    fn unfinished_walk_does_not_report_missing_or_partial_folders_as_losses() {
        let mut history = History {
            preview_at: Some(Instant::now()),
            preview_root: Some(String::new()),
            baseline: 1,
            runs: vec![
                run(&[("partial", true, 5)]),
                run(&[("partial", true, 8), ("unseen", true, 3)]),
            ],
            ..Default::default()
        };
        history.recompare();
        assert_eq!(history.changes.len(), 1);
        assert_eq!(history.changes[0].status, "Pending");
        history.preview_root = None;
        history.recompare();
        assert!(history.changes.iter().any(|r| r.status == "Removed"));
        assert!(history.changes.iter().any(|r| r.status == "Shrank"));
    }

    #[test]
    fn compares_both_sides_and_preserves_zero_byte_changes() {
        let then = run(&[
            ("a", false, 5),
            ("b", true, 9),
            ("c", false, 0),
            ("d", true, 0),
            ("same", true, 4),
        ]);
        let now = run(&[
            ("a", false, 1),
            ("b", true, 20),
            ("d", false, 0),
            ("e", true, 0),
            ("same", true, 4),
        ]);
        let rows = compare(&now, &then);
        let changes: Vec<_> = rows.iter().map(|r| (r.name.as_str(), r.status)).collect();
        assert_eq!(
            changes,
            [
                ("b", "Grew"),
                ("a", "Shrank"),
                ("c", "Removed"),
                ("d", "Replaced"),
                ("e", "Added")
            ]
        );
    }

    #[test]
    fn omitted_children_are_not_asserted_to_be_added_or_removed() {
        let mut then = run(&[("old", false, 8)]);
        let mut now = run(&[("new", true, 20)]);
        now.count += 1;
        then.skipped = 1;
        let rows = compare(&now, &then);
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().all(|r| r.status == "Unknown"));
    }

    #[test]
    fn retains_per_location_and_deletes_only_the_requested_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let record = |root: &str, bytes| (root.into(), String::new(), bytes, 0, 0, Children::new());
        let mut records: Vec<Record> = (1..=RUNS as u64).rev().map(|v| record("a", v)).collect();
        records.push(record("b", 1));
        fs::write(dir.path().join(FILE), serde_json::to_vec(&records).unwrap()).unwrap();
        let saved = update(dir.path(), Request::Save(record("a", 31))).unwrap();
        assert_eq!(saved["a"].len(), 30);
        assert_eq!(saved["a"].last().unwrap().bytes, 2);
        assert_eq!(saved["b"][0].bytes, 1);
        update(
            dir.path(),
            Request::Delete(vec![record("a", 30), record("a", 28)]),
        )
        .unwrap();
        let loaded = update(dir.path(), Request::Load).unwrap();
        assert_eq!(loaded["a"][0].bytes, 31);
        assert_eq!(loaded["a"][1].bytes, 29);
        assert_eq!(loaded["a"][2].bytes, 27);
        assert_eq!(loaded["b"][0].bytes, 1);
        update(dir.path(), Request::Clear).unwrap();
        assert!(update(dir.path(), Request::Load).unwrap().is_empty());
    }

    #[test]
    fn bounded_storage_preserves_whole_newest_records() {
        let rows: Vec<Record> = (1..4)
            .map(|v| ("root".into(), String::new(), v, 0, 0, Children::new()))
            .collect();
        let expected = serde_json::to_vec(&rows[..2]).unwrap();
        let mut out = Vec::new();
        assert_eq!(write_records(&mut out, &rows, expected.len()).unwrap(), 2);
        assert_eq!(out, expected);
    }

    #[test]
    fn saved_pair_is_independent_of_stopped_preview() {
        let mut history = History {
            preview_root: Some("a".into()),
            root: "a".into(),
            latest: 1,
            baseline: 2,
            runs: vec![run(&[]), run(&[("dir", true, 4)]), run(&[("dir", true, 8)])],
            ..Default::default()
        };
        history.recompare();
        assert_eq!(history.changes[0].status, "Shrank");
        history.locations.insert("b".into(), vec![run(&[])]);
        history.select_root("b".into());
        assert!(!history.partial());
        history.select_root("a".into());
        assert!(history.partial());
        assert!(history.changes.is_empty());
    }
}
