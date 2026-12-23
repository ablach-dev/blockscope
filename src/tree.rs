use crate::Scan;
use eframe::egui::{
    self, Align, Align2, Color32, CursorIcon, FontId, Painter, Pos2, Rect, Sense, Stroke,
    StrokeKind, Ui, UiBuilder, pos2,
    text::{LayoutJob, TextFormat, TextWrapping},
    vec2,
};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant},
};

pub(crate) mod cleanup;
mod discovery;
mod history;
mod navigation;
mod search;
mod stats;
mod treemap;
use cleanup::Cleanup;
use navigation::View;
const PAGE: usize = 200;
const ROW: f32 = 37.;
const HEAD: f32 = 38.;
const INTERVAL: Duration = Duration::from_millis(350);
const WHITE: Color32 = Color32::WHITE;
const INK: Color32 = Color32::from_gray(237);
const MUTED: Color32 = Color32::from_gray(161);
const LINE: Color32 = Color32::from_gray(48);
const PANEL: Color32 = Color32::from_gray(10);
const TRACK: Color32 = Color32::from_gray(36);
const PALETTE: [u8; 7] = [250, 188, 145, 214, 115, 163, 102];

pub enum ItemAction {
    Menu,
    Delete,
    Rename,
    Properties,
}

pub enum Action {
    Measure,
    Rescan(usize, usize),
    Back,
    Search,
    Collapse,
    Reveal(usize, usize),
    Copy(Vec<BatchItem>),
    Batch(Vec<BatchItem>, bool),
    Review(Vec<crate::scan::Candidate>),
    Filters(cleanup::Filters),
    Pick,
    Refresh,
    Clear,
    Stop,
    Explore,
    Item {
        parent: usize,
        slot: usize,
        name: String,
        bytes: u64,
        files: Option<u64>,
        intent: ItemAction,
    },
}

fn number(n: u64) -> String {
    let mut s = n.to_string();
    for i in (1..s.len()).rev().skip(2).step_by(3) {
        s.insert(i, ',');
    }
    s
}

pub(super) fn size(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let unit = bytes.ilog(1024) as usize;
    let suffix = ["B", "KiB", "MiB", "GiB", "TiB", "PiB", "EiB"][unit];
    format!(
        "{:.2} {suffix}",
        bytes as f64 / (1u64 << (10 * unit)) as f64
    )
}

struct Entry {
    name: String,
    bytes: u64,
    folder: Option<usize>,
    slot: usize,
    files: Option<u64>,
}

#[derive(Clone, Copy, Default, PartialEq)]
enum Column {
    Name,
    #[default]
    Size,
}

#[derive(Default, Clone, Copy)]
struct Sort {
    column: Column,
    ascending: bool,
}

#[derive(Default)]
struct Folder {
    // Preserve the scanner's descending size order for the distribution and its tones.
    entries: Vec<Entry>,
    lowercase: Vec<String>,
    order: Option<Vec<usize>>,
    error: Option<String>,
}

impl Folder {
    fn read(data: &mut Value, sort: Sort, filter: &str) -> Self {
        let mut folder = Self::default();
        if let Some(error) = data["error"].as_str() {
            folder.error = Some(error.to_owned());
            return folder;
        }
        let rows = std::mem::take(data["rows"].as_array_mut().unwrap());
        folder.entries = rows
            .into_iter()
            .map(|mut row| {
                let Value::String(name) = row[0].take() else {
                    unreachable!()
                };
                Entry {
                    name,
                    bytes: row[1].as_u64().unwrap(),
                    folder: row[2].as_u64().map(|id| id as usize),
                    slot: row[4].as_u64().unwrap() as usize,
                    files: row[5].as_u64(),
                }
            })
            .collect();
        folder.arrange(sort, filter);
        folder
    }

    fn arrange(&mut self, sort: Sort, filter: &str) {
        if filter.is_empty() && sort.column == Column::Size && !sort.ascending {
            self.order = None;
            return;
        }
        if self.lowercase.is_empty() && (!filter.is_empty() || sort.column == Column::Name) {
            self.lowercase
                .extend(self.entries.iter().map(|r| r.name.to_lowercase()));
        }
        let order = self.order.get_or_insert_with(Vec::new);
        order.clear();
        order.extend(
            (0..self.entries.len())
                .filter(|&i| filter.is_empty() || self.lowercase[i].contains(filter)),
        );
        if sort.column == Column::Name || sort.ascending {
            order.sort_unstable_by(|&a, &b| {
                let cmp = match sort.column {
                    Column::Name => self.lowercase[a].cmp(&self.lowercase[b]),
                    Column::Size => self.entries[a].bytes.cmp(&self.entries[b].bytes),
                };
                (if sort.ascending { cmp } else { cmp.reverse() }).then(a.cmp(&b))
            });
        }
    }

    fn len(&self) -> usize {
        self.order.as_ref().map_or(self.entries.len(), Vec::len)
    }

    fn index(&self, position: usize) -> usize {
        self.order
            .as_ref()
            .map_or(position, |order| order[position])
    }
}

#[derive(Clone, Copy)]
enum Row {
    Item(usize),
    More,
    Empty,
}

#[derive(Clone, Copy)]
struct Line {
    parent: usize,
    depth: usize,
    row: Row,
}

pub struct BatchItem {
    pub key: (usize, usize),
    pub path: std::path::PathBuf,
    pub folder: bool,
}

fn row_key(line: &Line, folders: &HashMap<usize, Folder>) -> Option<(usize, usize)> {
    let Row::Item(index) = line.row else {
        return None;
    };
    Some((line.parent, folders[&line.parent].entries[index].slot))
}

#[derive(Default)]
pub struct Tree {
    trail: discovery::Trail,
    restore: Option<discovery::Restore>,
    scroll: f32,
    offset: Option<f32>,
    center: Option<usize>,
    searching: bool,
    search: search::Search,
    view: View,
    history: history::History,
    recorded: bool,
    analysis: stats::Stats,
    treemap: treemap::Treemap,
    current: Option<(usize, usize)>,
    stats: Value,
    capacity: Option<crate::scan::Capacity>,
    storage: Option<(usize, usize)>,
    updated: Option<Instant>,
    folders: HashMap<usize, Folder>,
    // An expanded folder owns its own pagination limit, including the root.
    open: HashMap<usize, usize>,
    lines: Vec<Line>,
    selected: HashSet<(usize, usize)>,
    anchor: Option<(usize, usize)>,
    selection_size: u64,
    sort: Sort,
    filter: String,
    footer: String,
    pub(crate) cleanup: Cleanup,
}

impl Tree {
    pub fn invalidate(&mut self) {
        self.search.invalidate();
        self.trail = Default::default();
        self.analysis = Default::default();
        self.treemap = Default::default();
        self.current = None;
        self.updated = None;
        self.cleanup.clear_results();
        self.selected.clear();
        self.anchor = None;
    }

    pub fn footer(&self) -> String {
        if let Some((links, unknown)) = self.storage
            && !self.cleanup.active
            && (self.searching || self.view != View::History)
        {
            if self.in_tree() && !self.selected.is_empty() {
                return format!(
                    "{} selected  ·  {} on disk",
                    number(self.selected.len() as u64),
                    size(self.selection_size)
                );
            }
            return format!(
                "On disk  ·  {} shared links  ·  {} unmeasured",
                number(links as u64),
                number(unknown as u64)
            );
        }
        if self.cleanup.active {
            return format!(
                "{} matching {}  ·  {} indexed",
                number(self.cleanup.matches.len() as u64),
                if self.cleanup.matches.len() == 1 {
                    "file"
                } else {
                    "files"
                },
                number(self.stat("files"))
            );
        }
        if !self.searching && self.view == View::History {
            return self.history.footer();
        }
        if !self.in_tree() {
            return format!(
                "{} files  ·  {}",
                number(self.stat("files")),
                size(self.stat("bytes"))
            );
        }
        if !self.selected.is_empty() {
            return format!(
                "{} selected  ·  {}",
                number(self.selected.len() as u64),
                size(self.selection_size)
            );
        }
        self.footer.clone()
    }

    fn stat(&self, key: &str) -> u64 {
        self.stats[key].as_u64().unwrap_or_default()
    }

    fn live(&self) -> bool {
        self.stats["live"] == true
    }

    fn refresh(&mut self, scan: &mut Scan) {
        self.analysis.dirty = true;
        self.treemap.dirty = true;
        self.folders.clear();
        self.stats = scan.view(0);
        self.capacity = scan.progress.capacity();
        self.storage = scan.progress.storage_summary();
        if self.cleanup.active {
            self.cleanup.sync(scan);
        }
        self.open.entry(0).or_insert(PAGE);
        self.folders.insert(
            0,
            Folder::read(&mut self.stats, self.sort, &self.filter.to_lowercase()),
        );
        if !self.live()
            && let Some(restore) = self.restore.take()
        {
            restore.apply(self, scan);
        }
        self.rebuild(scan);
        if self.offset.is_some()
            && self.current.is_some_and(|k| self.selected.contains(&k))
            && self.storage.is_some()
        {
            self.center = self
                .lines
                .iter()
                .position(|l| row_key(l, &self.folders) == self.current);
        }
        self.updated = Some(Instant::now());
    }

    // Flatten only expanded pages. Painting and input then touch only the viewport,
    // not the entire index, and expanding one row doesn't re-sort its siblings.
    fn rebuild(&mut self, scan: &mut Scan) {
        self.lines.clear();
        let mut path = vec![(0, 0)];
        while let Some(&(parent, position)) = path.last() {
            let depth = path.len() - 1;
            let folder = self
                .folders
                .entry(parent)
                .or_insert_with(|| Folder::read(&mut scan.view(parent), self.sort, ""));
            let len = folder.len();
            if position < len.min(self.open[&parent]) {
                let index = folder.index(position);
                self.lines.push(Line {
                    parent,
                    depth,
                    row: Row::Item(index),
                });
                path.last_mut().unwrap().1 += 1;
                if let Some(id) = folder.entries[index]
                    .folder
                    .filter(|id| self.open.contains_key(id))
                {
                    path.push((id, 0));
                }
            } else {
                if position < len {
                    self.lines.push(Line {
                        parent,
                        depth,
                        row: Row::More,
                    });
                } else if len == 0 && depth > 0 && (folder.error.is_some() || !self.live()) {
                    self.lines.push(Line {
                        parent,
                        depth,
                        row: Row::Empty,
                    });
                }
                path.pop();
            }
        }
        if !self.selected.is_empty() || self.anchor.is_some() {
            self.update_selection();
        }
        let root = &self.folders[&0];
        if root.error.is_some() {
            self.footer.clear();
            return;
        }
        let count = if self.live() {
            format!(
                "{} entries indexed",
                number(self.stat("files") + self.stat("dirs"))
            )
        } else {
            format!(
                "{} of {} entries",
                number(root.len().min(self.open[&0]) as u64),
                number(root.len() as u64)
            )
        };
        self.footer = count;
    }

    pub fn managing_history(&self) -> bool {
        self.history.managing()
    }

    pub fn history_dialog(&mut self, ctx: &egui::Context) {
        self.history.show_manager(ctx);
    }

    pub fn browsing_history(&self) -> bool {
        self.view == View::History
    }

    pub fn home_history(&mut self, ui: &mut Ui, rect: Rect) -> bool {
        if self.view != View::History {
            let link = Rect::from_min_size(rect.left_bottom() + vec2(0., 14.), vec2(104., 32.));
            if button(ui, link, "open_history", "History").clicked()
                || ui.is_enabled()
                    && ui.input(|i| i.modifiers.command && i.key_pressed(egui::Key::Num5))
            {
                self.view = View::History;
                self.history.load(ui.ctx(), String::new());
                ui.ctx().request_repaint();
            }
            return false;
        }
        let top = band(rect, rect.top(), 34.);
        text(
            ui.painter(),
            top,
            Align2::LEFT_CENTER,
            "History",
            22.,
            WHITE,
        );
        if button(
            ui,
            column(top, top.right() - 80., 80.),
            "history_back",
            "Back",
        )
        .clicked()
            || ui.is_enabled() && ui.input(|i| i.key_pressed(egui::Key::Escape))
        {
            self.view = View::Tree;
            ui.ctx().request_repaint();
        }
        self.history.show(
            ui,
            rect.with_min_y(top.bottom() + 8.)
                .with_max_y(rect.bottom() + 60.),
        );
        true
    }

    pub fn show(&mut self, ui: &mut Ui, rect: Rect, scan: &mut Scan) -> Option<Action> {
        // Never swap the data under a pointer between press and release. Row ids
        // below use permanent slots, so keyboard focus follows reordering too.
        if self.updated.is_none()
            || (self.live()
                && self.updated.is_some_and(|t| t.elapsed() >= INTERVAL)
                && ui.is_enabled()
                && !ui.input(|i| i.pointer.any_down() || i.pointer.any_released()))
        {
            self.refresh(scan);
        }
        if self.live() {
            ui.ctx().request_repaint_after(
                INTERVAL
                    .saturating_sub(self.updated.unwrap().elapsed())
                    .max(Duration::from_millis(33)),
            );
        }
        let mut child = ui.new_child(
            UiBuilder::new()
                .max_rect(rect)
                .id_salt(("results", self.stat("session"))),
        );
        child.set_clip_rect(ui.clip_rect().intersect(rect));
        if !self.recorded
            && !self.live()
            && !scan.stopped
            && scan.error.is_none()
            && !self.managing_history()
        {
            self.recorded = true;
            self.history.record(
                scan,
                ui.ctx(),
                &self.folders[&0],
                self.stat("bytes"),
                self.stat("skipped"),
            );
        }
        if child.is_enabled() && scan.error.is_none() {
            self.navigate_input(&child, scan);
        }
        if self.cleanup.active {
            return self.cleanup.show(&mut child, rect, scan, self.live());
        }
        let rect = self.navigation(&mut child, rect, scan);
        if self.searching && scan.error.is_none() {
            let mut results = child.new_child(UiBuilder::new().id_salt("search").max_rect(rect));
            return self.search.show(&mut results, rect, scan);
        }
        if scan.error.is_some() && !self.recorded {
            self.recorded = true;
            self.history
                .load(ui.ctx(), scan.root.to_string_lossy().into_owned());
        } else if (self.live() || scan.stopped)
            && scan.error.is_none()
            && self.view == View::History
        {
            self.history.preview(
                scan,
                ui.ctx(),
                &self.folders[&0],
                self.stat("bytes"),
                self.stat("skipped"),
                self.updated.unwrap(),
            );
        }
        let mut child = child.new_child(UiBuilder::new().id_salt(self.view).max_rect(rect));
        child.set_clip_rect(rect);
        match self.view {
            View::Tree => {}
            View::History => return self.history.show(&mut child, rect),
            View::Treemap => return self.treemap.show(&mut child, rect, scan, &mut self.trail),
            View::Largest | View::Types => {
                return self.analysis.show(
                    &mut child,
                    rect,
                    scan,
                    self.view == View::Types,
                    &mut self.trail,
                );
            }
        }
        let width = ui.ctx().screen_rect().width();
        let narrow = width <= 820.;
        let extra = if self.capacity.is_some() { 40. } else { 0. };
        let stacked = narrow && rect.height() >= 510. + extra;
        let font = if narrow && !stacked {
            18.
        } else {
            (width * 0.023).clamp(22., 31.)
        };
        let summary_height = if stacked { 192. } else { 102. + font * 1.15 };
        let summary = band(rect, rect.top(), summary_height + extra);
        panel(child.painter(), summary);
        let (jump, measure) = self.summary(
            &child,
            summary.with_max_y(summary.bottom() - extra),
            stacked,
            font,
            !scan.stopped && scan.error.is_none() && !self.live(),
        );
        if let Some(space) = self.capacity {
            capacity_bar(
                &child,
                band(
                    summary.shrink2(vec2(20., 0.)),
                    summary.bottom() - extra,
                    extra,
                ),
                &scan.root,
                space,
            );
        }
        if jump.is_some() {
            self.filter.clear();
        }

        let toolbar = band(
            rect,
            summary.bottom() + 14.,
            if stacked { 109. } else { 63. },
        );
        let (mut action, filtered) = self.toolbar(&mut child, toolbar, scan, stacked);
        if measure {
            action = Some(Action::Measure);
        }
        if matches!(action, Some(Action::Collapse)) {
            self.collapse(scan);
            action = None;
        } else if matches!(action, Some(Action::Search)) {
            self.start_search();
            ui.ctx().request_repaint();
            return None;
        }
        let header = band(rect, toolbar.bottom(), HEAD);
        let columns = Columns::new(header, narrow);
        let sorted = columns.heading(&child, header, &mut self.sort);
        if sorted || filtered || jump.is_some() {
            let filter = self.filter.to_lowercase();
            for (&id, folder) in &mut self.folders {
                if id == 0 || sorted {
                    folder.arrange(self.sort, if id == 0 { &filter } else { "" });
                }
            }
            if let Some(id) = jump {
                self.open.entry(id).or_insert(PAGE);
                let root = &self.folders[&0];
                if let Some(pos) =
                    (0..root.len()).position(|n| root.entries[root.index(n)].folder == Some(id))
                {
                    let limit = (pos + 1).div_ceil(PAGE) * PAGE;
                    self.open
                        .entry(0)
                        .and_modify(|end| *end = (*end).max(limit));
                }
            }
            self.rebuild(scan);
        }
        // Only rows participate in scroll layout. The toolbar's text edit moves
        // its own cursor and must not contribute to the height of the list.
        let list = rect.with_min_y(header.bottom());
        let mut reveal = None;
        if action.is_none()
            && child.is_enabled()
            && !child.memory(|m| m.has_focus(child.id().with("filter")))
        {
            (action, reveal) = self.shortcuts(&child, scan);
        }
        let mut rows = child.new_child(UiBuilder::new().max_rect(list));
        rows.set_clip_rect(child.clip_rect().intersect(list));
        let mut scroll = egui::ScrollArea::vertical().auto_shrink([false, true]);
        if let Some(offset) = self.offset.take() {
            scroll = scroll.vertical_scroll_offset(offset);
        }
        let output = scroll.show_viewport(&mut rows, |ui, _| {
            let content = ui.max_rect();
            let start = content.top();
            if let Some(n) = self.center.take() {
                ui.scroll_to_rect(
                    band(content, start + n as f32 * ROW, ROW),
                    Some(Align::Center),
                );
            }
            if let Some(n) = reveal {
                ui.scroll_to_rect(band(content, start + n as f32 * ROW, ROW), None);
            }
            if let Some(id) = jump {
                if let Some(index) = self.lines.iter().position(|line| match line.row {
                    Row::Item(i) if line.parent == 0 => {
                        self.folders[&0].entries[i].folder == Some(id)
                    }
                    _ => false,
                }) {
                    ui.scroll_to_rect(
                        band(content, start + index as f32 * ROW, ROW),
                        Some(Align::Center),
                    );
                }
            }
            let height = if self.lines.is_empty() {
                99.
            } else {
                self.lines.len() as f32 * ROW
            };
            let body = band(content, start, height + 1.);
            ui.expand_to_include_rect(body);
            panel(ui.painter(), body);
            if self.lines.is_empty() {
                let msg = self.folders[&0].error.as_deref().unwrap_or_else(|| {
                    if !self.filter.is_empty() {
                        "No matching entries"
                    } else if self.live() {
                        ""
                    } else {
                        "This folder is empty"
                    }
                });
                text(
                    ui.painter(),
                    body.shrink(15.),
                    Align2::CENTER_CENTER,
                    msg,
                    15.,
                    MUTED,
                );
                return action;
            }
            action.or(self.rows(ui, scan, content, start, &columns))
        });
        self.scroll = output.state.offset.y;
        output.inner
    }

    // Only count top-level selections: a selected folder already includes its children.
    fn update_selection(&mut self) {
        let mut visible = HashSet::with_capacity(self.selected.len());
        let mut covered = None;
        let mut anchor = None;
        self.selection_size = 0;
        for line in &self.lines {
            let Some(key) = row_key(line, &self.folders) else {
                continue;
            };
            if self.anchor == Some(key) {
                anchor = Some(key);
            }
            if covered.is_some_and(|depth| line.depth <= depth) {
                covered = None;
            }
            if self.selected.contains(&key) {
                visible.insert(key);
                if covered.is_none()
                    && let Row::Item(i) = line.row
                {
                    self.selection_size += self.folders[&line.parent].entries[i].bytes;
                    covered = Some(line.depth);
                }
            }
        }
        self.selected = visible;
        self.anchor = anchor;
    }

    fn select_row(&mut self, n: usize, ctrl: bool, shift: bool) {
        let key = row_key(&self.lines[n], &self.folders).unwrap();
        self.current = Some(key);
        if !ctrl {
            self.selected.clear();
        }
        if shift
            && let Some(anchor) = self.anchor
            && let Some(a) = self
                .lines
                .iter()
                .position(|l| row_key(l, &self.folders) == Some(anchor))
        {
            self.selected.extend(
                self.lines[a.min(n)..=a.max(n)]
                    .iter()
                    .filter_map(|l| row_key(l, &self.folders)),
            );
        } else {
            if !self.selected.insert(key) {
                self.selected.remove(&key);
            }
            self.anchor = Some(key);
        }
        self.update_selection();
    }

    fn targets(&self, scan: &Scan) -> Vec<BatchItem> {
        let mut paths = vec![scan.root.clone()];
        let mut targets = Vec::new();
        let mut covered = None;
        for line in &self.lines {
            let Row::Item(i) = line.row else { continue };
            if covered.is_some_and(|depth| line.depth > depth) {
                continue;
            }
            covered = None;
            let e = &self.folders[&line.parent].entries[i];
            let key = (line.parent, e.slot);
            paths.truncate(line.depth + 1);
            if self.selected.contains(&key) {
                targets.push(BatchItem {
                    key,
                    path: paths[line.depth].join(&e.name),
                    folder: e.folder.is_some(),
                });
                covered = Some(line.depth);
            } else if e.folder.is_some_and(|id| self.open.contains_key(&id)) {
                paths.push(paths[line.depth].join(&e.name));
            }
        }
        targets
    }

    fn rows(
        &mut self,
        ui: &Ui,
        scan: &mut Scan,
        content: Rect,
        start: f32,
        columns: &Columns,
    ) -> Option<Action> {
        let first = ((ui.clip_rect().top() - start) / ROW).floor() as usize;
        let last = ((ui.clip_rect().bottom() - start) / ROW).ceil() as usize;
        let total = self.stat("bytes").max(1) as f64;
        let mut changed = false;
        let mut selected = None;
        let mut click = None;
        if ui.is_enabled()
            && ui.input(|i| {
                i.key_pressed(egui::Key::Escape)
                    || (i.pointer.any_click()
                        && i.pointer.interact_pos().is_some_and(|p| {
                            ui.clip_rect().contains(p)
                                && p.y >= start + self.lines.len() as f32 * ROW
                        }))
            })
        {
            self.selected.clear();
            self.anchor = None;
            self.current = None;
        }
        for n in first..last.min(self.lines.len()) {
            let rect = band(content, start + n as f32 * ROW, ROW).shrink2(vec2(1., 0.));
            let Line { parent, depth, row } = self.lines[n];
            let folder = &self.folders[&parent];
            match row {
                Row::Empty => {
                    ui.painter().rect_filled(rect, 0, Color32::from_gray(6));
                    text(
                        ui.painter(),
                        rect.shrink2(vec2(20., 0.)),
                        Align2::LEFT_CENTER,
                        folder.error.as_deref().unwrap_or("Empty folder"),
                        15.,
                        MUTED,
                    );
                }
                Row::More => {
                    if button(ui, rect, ("more", parent), "Show more").clicked() {
                        *self.open.get_mut(&parent).unwrap() += PAGE;
                        changed = true;
                    }
                }
                Row::Item(index) => {
                    let entry = &folder.entries[index];
                    let id = ui.make_persistent_id(("entry", parent, entry.slot));
                    let response = ui
                        .interact(rect, id, Sense::click())
                        .on_hover_cursor(CursorIcon::PointingHand);
                    let expanded = entry.folder.is_some_and(|id| self.open.contains_key(&id));
                    let key = (parent, entry.slot);
                    let marked = self.selected.contains(&key);
                    if response.secondary_clicked() && marked && self.selected.len() > 1 {
                        selected = Some(Action::Batch(self.targets(scan), false));
                    } else if response.secondary_clicked() {
                        click = Some((n, false, false));
                        selected = Some(Action::Item {
                            parent,
                            slot: entry.slot,
                            name: entry.name.clone(),
                            bytes: entry.bytes,
                            files: entry.files,
                            intent: ItemAction::Menu,
                        });
                    } else if response.clicked() {
                        response.request_focus();
                        let mods = ui.input(|i| i.modifiers);
                        if mods.ctrl || mods.shift || entry.folder.is_none() {
                            click = Some((n, mods.ctrl, mods.shift));
                            if marked && mods.ctrl && !mods.shift {
                                response.surrender_focus();
                            }
                        } else if let Some(id) = entry.folder {
                            click = Some((n, false, false));
                            if expanded {
                                self.open.remove(&id);
                            } else {
                                self.open.insert(id, PAGE);
                            }
                            changed = true;
                        }
                    }
                    let share = entry.bytes as f64 / total;
                    let tone = if parent == 0 && entry.bytes > 0 {
                        PALETTE[index.min(6)]
                    } else {
                        PALETTE[6]
                    };
                    columns.entry(
                        ui.painter(),
                        &response,
                        entry,
                        depth,
                        expanded,
                        share,
                        tone,
                        marked,
                    );
                }
            }
        }
        if let Some((n, ctrl, shift)) = click {
            self.select_row(n, ctrl, shift);
            ui.ctx().request_repaint();
        }
        if changed {
            self.rebuild(scan);
            ui.ctx().request_repaint();
        }
        selected
    }

    fn toolbar(
        &mut self,
        ui: &mut Ui,
        rect: Rect,
        scan: &Scan,
        narrow: bool,
    ) -> (Option<Action>, bool) {
        panel(ui.painter(), rect);
        let bar = band(rect.shrink2(vec2(18., 0.)), rect.top() + 14., 34.);
        let busy = self.live() && !scan.stopped;
        let compact = !narrow && bar.width() < 730.;
        let step = if compact { 33. } else { 39. };
        let mut action = None;
        for (i, (icon, help)) in [
            (Action::Pick, "New scan — choose a folder or drive"),
            if busy {
                (Action::Stop, "Stop scan")
            } else {
                (Action::Refresh, "Rescan")
            },
            (Action::Clear, "Clear results and return home"),
            (Action::Search, "Search entire scan (Ctrl+Shift+F)"),
            (Action::Collapse, "Collapse all folders"),
        ]
        .into_iter()
        .enumerate()
        {
            let r = Rect::from_min_size(bar.min + vec2(i as f32 * step, 0.), vec2(step - 5., 34.));
            if matches!(icon, Action::Collapse) && self.open.len() <= 1
                || matches!(icon, Action::Search) && scan.error.is_some()
            {
                tool_icon(ui.painter(), r.center(), &icon, Color32::from_gray(85));
                continue;
            }
            let response = button(ui, r, help, "").on_hover_text(help);
            let active = response.hovered() || response.has_focus();
            if active {
                ui.painter().rect_filled(r, 0, WHITE);
            }
            tool_icon(
                ui.painter(),
                r.center(),
                &icon,
                if active { Color32::BLACK } else { INK },
            );
            if response.clicked() {
                action = Some(icon);
            }
        }
        let filter_width = if compact { 112. } else { 205. };
        let filter = if narrow {
            bar.translate(vec2(0., 46.))
        } else {
            column(bar, bar.right() - filter_width, filter_width)
        };
        let right = if narrow {
            bar.right()
        } else {
            filter.left() - 12.
        };
        let explore_width = if compact { 84. } else { 147. };
        let explore = column(bar, right - explore_width, explore_width);
        let cleanup_width = if compact { 82. } else { 98. };
        let cleanup = column(bar, explore.left() - cleanup_width - 8., cleanup_width);
        ui.painter().rect_filled(cleanup, 0, TRACK);
        if button(ui, cleanup, "cleanup", "Cleanup")
            .on_hover_text("Review large or unused files before choosing what to remove")
            .clicked()
        {
            self.remember();
            self.cleanup.active = true;
            self.cleanup.sync(scan);
            ui.ctx().request_repaint();
        }
        let crumbs = column(
            bar,
            bar.left() + 5. * step + 7.,
            (cleanup.left() - bar.left() - 5. * step - 19.).max(0.),
        );
        let path = scan.root.to_string_lossy();
        let location = if compact {
            scan.root
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(&path)
        } else {
            &path
        };
        text(
            ui.painter(),
            crumbs,
            Align2::LEFT_CENTER,
            location,
            15.,
            INK,
        );
        let path_hover = ui.interact(crumbs, ui.id().with("path"), Sense::hover());
        if path_hover.hovered() {
            path_hover.on_hover_text(path.as_ref());
        }
        if button(
            ui,
            explore,
            "explore",
            if compact {
                "Explorer"
            } else {
                "Open in Explorer"
            },
        )
        .clicked()
        {
            action = Some(Action::Explore);
        }
        ui.painter().rect_filled(filter, 0, Color32::BLACK);
        let mut edit = filter;
        let mut cleared = false;
        if !self.filter.is_empty() {
            edit.max.x -= 24.;
            let clear = column(filter, edit.right() - 4., 26.);
            let x = ui
                .interact(clear, ui.id().with("clear filter"), Sense::click())
                .on_hover_cursor(CursorIcon::PointingHand);
            text(
                ui.painter(),
                clear,
                Align2::CENTER_CENTER,
                "×",
                18.,
                if x.hovered() { WHITE } else { MUTED },
            );
            if x.clicked()
                || (ui.is_enabled()
                    && ui.memory(|m| m.has_focus(ui.id().with("filter")))
                    && ui.input(|i| i.key_pressed(egui::Key::Escape)))
            {
                self.filter.clear();
                cleared = true;
            }
        }
        if ui.is_enabled() && ui.input(|i| i.modifiers.command && i.key_pressed(egui::Key::F)) {
            ui.memory_mut(|m| m.request_focus(ui.id().with("filter")));
        }
        let response = ui.put(
            edit,
            egui::TextEdit::singleline(&mut self.filter)
                .id(ui.id().with("filter"))
                .frame(false)
                .font(FontId::proportional(15.))
                .text_color(INK)
                .hint_text(if compact {
                    "Filter"
                } else {
                    "Filter this folder"
                })
                .margin(egui::Margin::symmetric(10, 0))
                .vertical_align(Align::Center)
                .min_size(edit.size())
                .desired_width(edit.width()),
        );
        border(
            ui.painter(),
            filter,
            if response.has_focus() { WHITE } else { LINE },
        );
        (action, response.changed() || cleared)
    }

    fn summary(
        &self,
        ui: &Ui,
        rect: Rect,
        narrow: bool,
        font: f32,
        ready: bool,
    ) -> (Option<usize>, bool) {
        let mut measure = false;
        let p = ui.painter();
        let ms = self.stat("ms");
        let values = if self.folders[&0].error.is_some() {
            std::array::from_fn(|_| "—".to_owned())
        } else {
            [
                size(self.stat("bytes")),
                number(self.stat("files")),
                number(self.stat("dirs")),
                if ms < 1000 {
                    format!("{ms} ms")
                } else {
                    format!("{:.2} s", ms as f64 / 1000.)
                },
            ]
        };
        let mode = if self.storage.is_some() {
            "SIZE ON DISK"
        } else {
            "LOGICAL SIZE"
        };
        for (i, (title, value)) in [mode, "FILES", "FOLDERS", "SCAN TIME"]
            .into_iter()
            .zip(values)
            .enumerate()
        {
            let unit = rect.width() / 4.5;
            let (x, y, w, pad) = if narrow {
                let w = rect.width() / 2.;
                ((i % 2) as f32 * w, (i / 2) as f32 * 75., w, 15.)
            } else if i == 0 {
                (0., 0., 1.5 * unit, if font < 22. { 10. } else { 24. })
            } else {
                (
                    (i as f32 + 0.5) * unit,
                    0.,
                    unit,
                    if font < 22. { 10. } else { 24. },
                )
            };
            let cell = Rect::from_min_size(rect.min + vec2(x, y + 16.), vec2(w, 24. + font * 1.15));
            if x > 0. {
                p.line_segment(
                    [cell.left_top(), cell.left_bottom()],
                    Stroke::new(1_f32, LINE),
                );
            }
            let cell = cell.shrink2(vec2(pad, 0.));
            let heading = band(cell, cell.top(), 18.);
            let mut color = MUTED;
            if i == 0 && ready {
                let response = ui.interact(cell,ui.id().with("size_mode"),Sense::click())
                    .on_hover_cursor(CursorIcon::PointingHand)
                    .on_hover_text(if self.storage.is_some() {"Show logical size. Shared allocations count once; unmeasured files are excluded."} else {"Measure size on disk and count hard links once"});
                if response.hovered() || response.has_focus() {
                    color = WHITE;
                }
                measure = response.clicked();
                path(
                    p,
                    pos2(heading.left() + 113., heading.center().y),
                    color,
                    &[(0., -2.), (4., 2.), (8., -2.)],
                );
            }
            label(p, heading, Align2::LEFT_CENTER, title, color);
            text(
                p,
                band(cell, cell.top() + 24., font * 1.15),
                Align2::LEFT_CENTER,
                value,
                font,
                if i == 0 { WHITE } else { INK },
            );
        }
        let map = band(rect.shrink2(vec2(20., 0.)), rect.bottom() - 42., 26.);
        let clipped = p.with_clip_rect(map);
        let total = self.stat("bytes");
        if total == 0 {
            let mut x = map.left();
            while x < map.right() + map.height() {
                clipped.line_segment(
                    [pos2(x, map.top()), pos2(x - map.height(), map.bottom())],
                    Stroke::new(1_f32, Color32::from_gray(41)),
                );
                x += 8.5;
            }
        }
        let entries = &self.folders[&0].entries;
        let mut consumed = 0;
        let mut target = None;
        for (i, shade) in PALETTE.into_iter().enumerate() {
            if consumed >= total {
                break;
            }
            let (name, bytes, folder, slot) = if i == 6 {
                ("Other", total - consumed, None, usize::MAX)
            } else {
                let entry = &entries[i];
                (entry.name.as_str(), entry.bytes, entry.folder, entry.slot)
            };
            let left = map.left() + map.width() * (consumed as f64 / total as f64) as f32;
            consumed += bytes;
            let end = map.left() + map.width() * (consumed as f64 / total as f64) as f32;
            let segment = column(map, left, end - left);
            let sense = if folder.is_some() {
                Sense::click()
            } else {
                Sense::hover()
            };
            let response = ui.interact(segment, ui.id().with(("segment", slot)), sense);
            let hover = response.hovered();
            let color = if hover {
                (shade as f32 * 1.2) as u8
            } else {
                shade
            };
            if end > left + 2. {
                clipped.rect_filled(
                    column(map, left, end - left - 2.),
                    0,
                    Color32::from_gray(color),
                );
            }
            if hover || response.has_focus() {
                let at = response.hover_pos().unwrap_or_else(|| segment.center_top());
                map_tip(ui, at, name, bytes);
            }
            if folder.is_some() && response.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                target = folder;
            }
        }
        if self.live() {
            let phase = ui.input(|i| (i.time * 0.5).fract() as f32);
            let x = map.left() + map.width() * (1.4 * phase - 0.2);
            let step = map.width() * 0.15 / 24.;
            for i in -24i32..24 {
                let alpha = 114 - (i.abs() * 114 / 24) as u8;
                clipped.rect_filled(
                    column(map, x + i as f32 * step, step),
                    0,
                    Color32::from_white_alpha(alpha),
                );
            }
            ui.ctx().request_repaint_after(Duration::from_millis(16));
        }
        (target, measure)
    }
}

fn capacity_bar(ui: &Ui, rect: Rect, root: &std::path::Path, space: crate::scan::Capacity) {
    let p = ui.painter();
    let used = space.total - space.free;
    let fraction = used as f64 / space.total as f64;
    let color = if space.low() {
        Color32::from_rgb(245, 185, 94)
    } else {
        INK
    };
    let line = band(rect, rect.top() - 5., 20.);
    let available = format!("{} free of {}", size(space.free), size(space.total));
    let caption = if root.as_os_str().len() <= 12 {
        format!("{}  ·  {available}", root.display())
    } else {
        available
    };
    text(
        p,
        line.with_max_x(line.right() - 117.),
        Align2::LEFT_CENTER,
        caption,
        14.,
        color,
    );
    text(
        p,
        column(line, line.right() - 112., 112.),
        Align2::RIGHT_CENTER,
        format!("{:.1}% used", fraction * 100.),
        14.,
        MUTED,
    );
    let track = band(rect, rect.bottom() - 19., 5.);
    p.rect_filled(track, 0, Color32::from_gray(54));
    if used > 0 {
        p.rect_filled(
            column(track, track.left(), track.width() * fraction as f32),
            0,
            if space.low() { color } else { MUTED },
        );
    }
}

struct Columns {
    name: Rect,
    track: Option<Rect>,
    share: Rect,
    size: Rect,
    files: Rect,
}

impl Columns {
    fn new(header: Rect, narrow: bool) -> Self {
        let (pad, gap, count, bytes, percent) = if narrow {
            (10., 6., 58., 87., 60.)
        } else {
            (20., 12., 90., 115., 82.)
        };
        let files = column(header, header.right() - pad - count, count);
        let size = column(header, files.left() - gap - bytes, bytes);
        let share = column(header, size.left() - gap - percent, percent);
        let left = header.left() + pad;
        let available = share.left() - gap - left;
        let track = (!narrow).then(|| {
            let w = (available - gap) / 2.7;
            column(header, share.left() - gap - w, w)
        });
        let name = column(
            header,
            left,
            track.map_or(available, |r| r.left() - gap - left),
        );
        Self {
            name,
            track,
            share,
            size,
            files,
        }
    }

    fn heading(&self, ui: &Ui, rect: Rect, sort: &mut Sort) -> bool {
        let p = ui.painter();
        p.rect_filled(rect, 0, Color32::from_gray(23));
        let mut changed = false;
        for (r, col, title, align) in [
            (self.name, Column::Name, "NAME", Align2::LEFT_CENTER),
            (self.size, Column::Size, "SIZE", Align2::RIGHT_CENTER),
        ] {
            let response = ui
                .interact(r, ui.id().with(title), Sense::click())
                .on_hover_cursor(CursorIcon::PointingHand);
            if response.clicked() {
                sort.ascending = if sort.column == col {
                    !sort.ascending
                } else {
                    col == Column::Name
                };
                sort.column = col;
                changed = true;
            }
            let suffix = if sort.column != col {
                ""
            } else if sort.ascending {
                " ↑"
            } else {
                " ↓"
            };
            label(
                p,
                r,
                align,
                &format!("{title}{suffix}"),
                if response.hovered() || response.has_focus() {
                    WHITE
                } else {
                    MUTED
                },
            );
        }
        if let Some(r) = self.track {
            label(p, r, Align2::LEFT_CENTER, "DISTRIBUTION", MUTED);
        }
        label(p, self.share, Align2::RIGHT_CENTER, "SHARE", MUTED);
        label(p, self.files, Align2::RIGHT_CENTER, "FILES", MUTED);
        changed
    }

    fn entry(
        &self,
        p: &Painter,
        response: &egui::Response,
        entry: &Entry,
        depth: usize,
        expanded: bool,
        share: f64,
        tone: u8,
        marked: bool,
    ) {
        let r = response.rect;
        let hover = response.hovered();
        let bg = if marked {
            if hover { 50 } else { 42 }
        } else if hover {
            32
        } else if expanded {
            25
        } else if depth > 0 {
            6
        } else {
            10
        };
        p.rect_filled(r, 0, Color32::from_gray(bg));
        p.line_segment([r.left_top(), r.right_top()], Stroke::new(1_f32, TRACK));
        if marked {
            // Inset the marker so adjacent row dividers never paint over it.
            p.rect_filled(
                Rect::from_min_size(r.left_top() + vec2(4., 7.), vec2(2., r.height() - 14.)),
                0.,
                MUTED,
            );
        }
        let ink = if hover { WHITE } else { INK };
        let y = r.center().y;
        let indent = (depth as f32 * 20.).min(self.name.width() * 0.4);
        let mut x = self.name.left() + 6.;
        while x < self.name.left() + indent {
            p.line_segment(
                [pos2(x, r.top()), pos2(x, r.bottom())],
                Stroke::new(1_f32, LINE),
            );
            x += 20.;
        }
        let origin = pos2(self.name.left() + indent, y);
        let icon = origin + vec2(24., -8.);
        if entry.folder.is_some() {
            if expanded {
                path(p, origin, WHITE, &[(2., -2.), (6., 2.), (10., -2.)]);
            } else {
                path(p, origin, MUTED, &[(4., -4.), (8., 0.), (4., 4.)]);
            }
            path(
                p,
                icon,
                INK,
                &[
                    (1., 14.),
                    (1., 2.),
                    (7., 2.),
                    (9., 5.),
                    (17., 5.),
                    (17., 14.),
                    (1., 14.),
                ],
            );
            path(p, icon, INK, &[(1., 6.), (17., 6.)]);
        } else {
            path(
                p,
                icon,
                MUTED,
                &[
                    (4., 1.),
                    (10., 1.),
                    (14., 5.),
                    (14., 15.),
                    (4., 15.),
                    (4., 1.),
                ],
            );
            path(p, icon, MUTED, &[(10., 1.), (10., 6.), (14., 6.)]);
        }
        let name_x = origin.x + 53.;
        let name_rect = column(r, name_x, self.name.right() - name_x);
        let truncated = text(p, name_rect, Align2::LEFT_CENTER, &entry.name, 15., ink);
        if truncated
            && response
                .hover_pos()
                .is_some_and(|pos| name_rect.contains(pos))
        {
            response.clone().on_hover_text(&entry.name);
        }
        if let Some(track) = self.track {
            let bar = band(track, y - 6., 12.);
            p.rect_filled(bar, 0, TRACK);
            let end = bar.left() + bar.width() * share.min(1.) as f32;
            let mut x = bar.left();
            while x < end {
                p.rect_filled(
                    column(bar, x, (end - x).min(5.)),
                    0,
                    Color32::from_gray(tone),
                );
                x += 7.;
            }
        }
        let percent = if share > 0. && share < 0.001 {
            "<0.1%".to_owned()
        } else {
            format!("{:.1}%", 100. * share)
        };
        let values = [
            (self.share, percent, ink),
            (self.size, size(entry.bytes), ink),
            (
                self.files,
                entry.files.map(number).unwrap_or_else(|| "—".to_owned()),
                MUTED,
            ),
        ];
        for (cell, value, color) in values {
            text(
                p,
                band(cell, r.top(), ROW),
                Align2::RIGHT_CENTER,
                value,
                15.,
                color,
            );
        }
    }
}

fn column(rect: Rect, x: f32, width: f32) -> Rect {
    Rect::from_min_size(pos2(x, rect.top()), vec2(width, rect.height()))
}

fn band(rect: Rect, y: f32, height: f32) -> Rect {
    Rect::from_min_size(pos2(rect.left(), y), vec2(rect.width(), height))
}

fn border(p: &Painter, rect: Rect, color: Color32) {
    p.rect_stroke(rect, 0, Stroke::new(1_f32, color), StrokeKind::Inside);
}

fn panel(p: &Painter, rect: Rect) {
    p.rect_filled(rect, 0, PANEL);
    border(p, rect, LINE);
}

pub(super) fn text(
    p: &Painter,
    rect: Rect,
    align: Align2,
    value: impl Into<String>,
    font: f32,
    color: Color32,
) -> bool {
    let job = LayoutJob::simple_singleline(value.into(), FontId::proportional(font), color);
    paint_job(p, rect, align, job)
}

fn label(p: &Painter, rect: Rect, align: Align2, value: &str, color: Color32) {
    let mut format = TextFormat::simple(FontId::proportional(14.), color);
    format.extra_letter_spacing = 1.;
    paint_job(
        p,
        rect,
        align,
        LayoutJob::single_section(value.to_owned(), format),
    );
}

fn paint_job(p: &Painter, rect: Rect, align: Align2, mut job: LayoutJob) -> bool {
    if rect.width() <= 0. {
        return false;
    }
    job.wrap = TextWrapping::truncate_at_width(rect.width());
    let galley = p.layout_job(job);
    let elided = galley.elided;
    let pos = align.align_size_within_rect(galley.size(), rect).min;
    p.galley(pos, galley, INK);
    elided
}

fn button(ui: &Ui, rect: Rect, id: impl std::hash::Hash, title: &str) -> egui::Response {
    let response = ui
        .interact(rect, ui.make_persistent_id(id), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    let active = response.hovered() || response.has_focus();
    border(ui.painter(), rect, if active { WHITE } else { LINE });
    if !title.is_empty() {
        text(
            ui.painter(),
            rect,
            Align2::CENTER_CENTER,
            title,
            15.,
            if active { WHITE } else { INK },
        );
    }
    response
}

fn path(p: &Painter, origin: Pos2, color: Color32, points: &[(f32, f32)]) {
    p.add(egui::Shape::line(
        points.iter().map(|&(x, y)| origin + vec2(x, y)).collect(),
        Stroke::new(1.4_f32, color),
    ));
}

fn tool_icon(p: &Painter, center: Pos2, action: &Action, color: Color32) {
    let origin = center - vec2(10., 10.);
    let draw = |points: &[(f32, f32)]| path(p, origin, color, points);
    match action {
        Action::Pick => {
            draw(&[
                (1., 17.),
                (1., 4.),
                (8., 4.),
                (10., 7.),
                (19., 7.),
                (19., 17.),
                (1., 17.),
            ]);
            draw(&[(10., 9.), (10., 15.)]);
            draw(&[(7., 12.), (13., 12.)]);
        }
        Action::Refresh => {
            let arc = (0..=24)
                .map(|i| {
                    let a = -0.28 - i as f32 * 5.56 / 24.;
                    center + vec2(a.cos(), a.sin()) * 7.
                })
                .collect();
            p.add(egui::Shape::line(arc, Stroke::new(1.5_f32, color)));
            draw(&[(17., 2.), (17., 8.), (11., 8.)]);
        }
        Action::Clear => draw(&[
            (3., 9.),
            (10., 3.),
            (17., 9.),
            (17., 17.),
            (12., 17.),
            (12., 12.),
            (8., 12.),
            (8., 17.),
            (3., 17.),
            (3., 9.),
        ]),
        Action::Search => {
            p.circle_stroke(origin + vec2(8., 8.), 6., Stroke::new(1.5_f32, color));
            draw(&[(12., 12.), (18., 18.)]);
        }
        Action::Collapse => {
            draw(&[(4., 3.), (10., 8.), (16., 3.)]);
            draw(&[(4., 17.), (10., 12.), (16., 17.)]);
        }
        Action::Stop => draw(&[(4., 4.), (16., 4.), (16., 16.), (4., 16.), (4., 4.)]),
        _ => unreachable!(),
    }
}

fn map_tip(ui: &Ui, at: Pos2, name: &str, bytes: u64) {
    let screen = ui.ctx().screen_rect().shrink(6.);
    let p = ui.ctx().layer_painter(egui::LayerId::new(
        egui::Order::Tooltip,
        ui.id().with("distribution tooltip"),
    ));
    let font = FontId::proportional(14.);
    let mut job = LayoutJob::simple(
        name.to_owned(),
        font.clone(),
        WHITE,
        320f32.min(screen.width() * 0.9),
    );
    job.append(&size(bytes), 10., TextFormat::simple(font, MUTED));
    let galley = p.layout_job(job);
    let extent = galley.size() + vec2(20., 14.);
    let x = (at.x - extent.x / 2.).clamp(screen.left(), screen.right() - extent.x);
    let mut y = at.y - extent.y - 12.;
    if y < 55. {
        y = at.y + 18.;
    }
    let rect = Rect::from_min_size(pos2(x, y), extent);
    p.rect_filled(rect, 0, Color32::from_gray(17));
    border(&p, rect, Color32::from_gray(85));
    p.galley(rect.min + vec2(10., 7.), galley, WHITE);
}
