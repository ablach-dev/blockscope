use super::*;
use std::{
    collections::BTreeMap,
    fs,
    io::{self, BufWriter, Read, Write},
    path::Path,
    sync::{LazyLock, mpsc},
    time::{SystemTime, UNIX_EPOCH},
};

const RUNS: usize = 16;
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
    if records.len() > RUNS || records.iter().any(|r| r.5.len() > ITEMS) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Invalid history",
        ));
    }
    Ok(records)
}

fn update(dir: &Path, record: Option<Record>) -> io::Result<Vec<Run>> {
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
    let Some(record) = record else {
        return match fs::remove_file(path) {
            Ok(()) => Ok(Vec::new()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(e) => Err(e),
        };
    };
    let mut records = load(&path)?;
    records.truncate(RUNS - 1);
    records.insert(0, record);
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    {
        let mut writer = BufWriter::new(&mut tmp);
        serde_json::to_writer(&mut writer, &records)?;
        writer.flush()?;
    }
    tmp.persist(path).map_err(|e| e.error)?;
    let root = records[0].0.clone();
    Ok(for_root(records, &root))
}

fn for_root(records: Vec<Record>, root: &str) -> Vec<Run> {
    records
        .into_iter()
        .filter(|r| r.0 == root)
        .map(|(_, time, bytes, skipped, count, children)| Run {
            time,
            bytes,
            skipped,
            count,
            children,
        })
        .collect()
}

enum Request {
    Preview(String),
    Save(Record),
    Clear,
}

struct Job {
    request: Request,
    reply: mpsc::Sender<io::Result<Vec<Run>>>,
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
                    .and_then(|dir| match job.request {
                        Request::Preview(root) => {
                            load(&dir.join(FILE)).map(|records| for_root(records, &root))
                        }
                        Request::Save(record) => update(&dir, Some(record)),
                        Request::Clear => update(&dir, None),
                    });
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
    pending: Option<mpsc::Receiver<io::Result<Vec<Run>>>>,
    error: Option<String>,
    runs: Vec<Run>,
    baseline: usize,
    changes: Vec<Change>,
    confirm: bool,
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

fn step_button(ui: &Ui, rect: Rect, direction: f32, enabled: bool) -> bool {
    let clicked = if enabled {
        button(ui, rect, ("history_step", direction < 0.), "").clicked()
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
        if self.preview_at == Some(updated) {
            return;
        }
        if self.preview_at.is_none() {
            self.start(
                ctx,
                Request::Preview(scan.root.to_string_lossy().into_owned()),
            );
        } else {
            self.runs.remove(0);
        }
        self.preview_at = Some(updated);
        self.runs.insert(
            0,
            Run {
                time: "Scanning".into(),
                bytes,
                skipped,
                count: root.entries.len(),
                children: Self::children(root),
            },
        );
        if self.baseline > 0 {
            self.recompare();
        }
    }

    fn recompare(&mut self) {
        self.changes = compare(&self.runs[0], &self.runs[self.baseline]);
        if self.preview_at.is_some() {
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
        self.start(ctx, Request::Save(record));
    }

    fn start(&mut self, ctx: &egui::Context, request: Request) {
        let (reply, rx) = mpsc::channel();
        *self = Self {
            pending: Some(rx),
            ..Self::default()
        };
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
            Ok(Ok(runs)) => {
                self.runs.extend(runs);
                if self.runs.len() > 1 {
                    self.baseline = 1;
                    self.recompare();
                }
            }
        }
        self.pending = None;
    }

    pub(super) fn show(&mut self, ui: &mut Ui, rect: Rect, scan: &Scan) -> Option<Action> {
        self.poll();
        let top = band(rect, rect.top() + 4., 32.);
        let clear = column(top, top.right() - 116., 116.);
        let line = band(rect, top.bottom() + 8., 32.);
        let more = column(line, line.right() - 34., 34.);
        let p = ui.painter();
        if self.confirm {
            let cancel = column(top, clear.left() - 90., 82.);
            text(
                p,
                top.with_max_x(cancel.left() - 8.),
                Align2::LEFT_CENTER,
                "Clear saved scans for all locations?",
                16.,
                WHITE,
            );
            if button(ui, cancel, "keep_history", "Cancel").clicked() {
                self.confirm = false;
            }
            if button(ui, clear, "confirm_history", "Clear all").clicked() {
                self.start(ui.ctx(), Request::Clear);
                return None;
            }
        } else {
            let root = scan.root.to_string_lossy();
            if text(p, top, Align2::LEFT_CENTER, root.as_ref(), 17., WHITE) {
                ui.interact(top, ui.id().with("history_root"), Sense::hover())
                    .on_hover_text(root.as_ref());
            }
            if self.preview_at.is_none() && (self.error.is_some() || !self.runs.is_empty()) {
                let menu = button(ui, more, "history_options", "");
                for x in [-6., 0., 6.] {
                    p.circle_filled(more.center() + vec2(x, 0.), 1.6, INK);
                }
                if history_popup(ui, &menu, |ui| {
                    ui.set_width(148.);
                    ui.button("Clear history…")
                        .on_hover_cursor(CursorIcon::PointingHand)
                        .clicked()
                }) == Some(true)
                {
                    self.confirm = true;
                }
            }
        }
        let body = rect.with_min_y(top.bottom() + 8.);
        let Some(now) = self.runs.first() else {
            let message = self.error.as_deref().unwrap_or(if self.pending.is_some() {
                "Updating local history…"
            } else {
                "History cleared. Scan again to save a new baseline."
            });
            if text(p, body, Align2::CENTER_CENTER, message, 15., MUTED) {
                ui.interact(body, ui.id().with("history_error"), Sense::hover())
                    .on_hover_text(message);
            }
            return None;
        };
        if self.runs.len() == 1 {
            text(
                p,
                line.with_max_x(more.left() - 8.),
                Align2::LEFT_CENTER,
                if self.preview_at.is_some() {
                    format!("Scanning  ·  {} so far", size(now.bytes))
                } else {
                    format!("Saved  ·  {}  ·  {}", now.time, size(now.bytes))
                },
                16.,
                INK,
            );
            text(
                p,
                body.with_min_y(line.bottom()),
                Align2::CENTER_CENTER,
                if self.preview_at.is_some() {
                    self.error.as_deref().unwrap_or(if self.pending.is_some() {
                        "Loading previous scans…"
                    } else {
                        "No previous scan. This scan will be saved when it finishes."
                    })
                } else {
                    "Scan this location again to compare top-level sizes."
                },
                16.,
                MUTED,
            );
            return None;
        }
        let mut baseline = self.baseline;
        let older = column(line, line.left(), 34.);
        let date = column(line, older.right(), 210.);
        let newer = column(line, date.right(), 34.);
        let last = self.runs.len() - 1;
        if step_button(ui, older, -1., baseline < last) {
            baseline += 1;
        }
        if step_button(ui, newer, 1., baseline > 1) {
            baseline -= 1;
        }
        let select = button(ui, date, "history_date", "");
        path(
            p,
            date.right_center() - vec2(15., 0.),
            MUTED,
            &[(-4., -2.), (0., 2.), (4., -2.)],
        );
        if let Some(Some(index)) = history_popup(ui, &select, |ui| {
            egui::ScrollArea::vertical()
                .max_height(164.)
                .show(ui, |ui| {
                    let mut chosen = None;
                    for (i, run) in self.runs.iter().enumerate().skip(1) {
                        if ui
                            .selectable_label(i == baseline, &run.time)
                            .on_hover_cursor(CursorIcon::PointingHand)
                            .clicked()
                        {
                            chosen = Some(i);
                        }
                    }
                    chosen
                })
                .inner
        }) {
            baseline = index;
        }
        let reset = baseline != self.baseline;
        if reset {
            self.baseline = baseline;
            self.recompare();
        }
        let now = &self.runs[0];
        let then = &self.runs[baseline];
        text(
            p,
            date.with_min_x(date.left() + 10.)
                .with_max_x(date.right() - 26.),
            Align2::LEFT_CENTER,
            &then.time,
            15.,
            INK,
        );
        text(
            p,
            line.with_min_x(newer.right() + 12.)
                .with_max_x(more.left() - 8.),
            Align2::LEFT_CENTER,
            format!("{baseline} of {last}"),
            14.,
            MUTED,
        );
        let summary = band(body, line.bottom() + 3., 30.);
        let totals = if self.preview_at.is_some() {
            format!(
                "{} previously  ·  {} so far",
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
        let note = if self.preview_at.is_some() {
            "Scan in progress"
        } else if partial {
            "Limited coverage"
        } else {
            "At scan completion"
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
                "Before: {} · {} of {} items · {} skipped\nLatest: {} · {} of {} items · {} skipped\nOnly the largest {ITEMS} top-level items per scan are saved.\nUnknown means the missing side may have been omitted.",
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
        for (i, title) in ["Item", "Status", "Before", "Latest", "Change"]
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
                "No changes in recorded top-level sizes.",
                15.,
                MUTED,
            );
            return None;
        }
        let mut rows = ui.new_child(UiBuilder::new().max_rect(list));
        rows.set_clip_rect(list.intersect(ui.clip_rect()));
        rows.spacing_mut().item_spacing.y = 0.;
        let mut scroll = egui::ScrollArea::vertical()
            .id_salt(("history", scan.session))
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
        history.preview_at = None;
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
    fn retention_is_global_but_comparisons_are_root_specific_and_clear_is_permanent() {
        let dir = tempfile::tempdir().unwrap();
        let save = |root: &str, bytes| {
            update(
                dir.path(),
                Some((root.into(), String::new(), bytes, 0, 0, Children::new())),
            )
            .unwrap()
        };
        save("a", 1);
        save("a", 2);
        for _ in 0..RUNS - 2 {
            save("b", 3);
        }
        let runs = save("a", 4);
        assert_eq!(runs.iter().map(|r| r.bytes).collect::<Vec<_>>(), [4, 2]);
        update(dir.path(), None).unwrap();
        assert_eq!(save("b", 5).len(), 1);
        assert_eq!(save("a", 6).len(), 1);
    }
}
