use super::{
    Action, INK, LINE, MUTED, PANEL, WHITE, band, button, column, label, number, panel, size, text,
};
use crate::{
    Scan,
    scan::{Candidate, MIB},
};
use eframe::egui::{self, Align2, Color32, CursorIcon, Key, Rect, Sense, Ui, UiBuilder, vec2};
use std::{cmp::Reverse, time::SystemTime};

use crate::duplicates;
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, PartialEq, Default)]
enum Kind {
    #[default]
    All,
    Videos,
    Archives,
    Installers,
    Documents,
    Images,
    Audio,
    Other,
}
impl Kind {
    const OPTIONS: [(Self, &'static str); 8] = [
        (Self::All, "All files"),
        (Self::Videos, "Videos"),
        (Self::Archives, "Archives"),
        (Self::Installers, "Installers"),
        (Self::Documents, "Documents"),
        (Self::Images, "Images"),
        (Self::Audio, "Audio"),
        (Self::Other, "Other"),
    ];
    fn of(path: &Path) -> Self {
        let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("");
        for (kind, exts) in [
            (Self::Videos, "mp4 mkv mov webm m4v wmv avi mpg mpeg ts flv"),
            (Self::Archives, "zip rar tar gz 7z bz2 xz zst iso cab tgz"),
            (Self::Installers, "exe msi msp msix appx msixbundle"),
            (
                Self::Documents,
                "doc docx xls xlsx ppt pptx pdf txt md csv rtf odt ods log",
            ),
            (
                Self::Images,
                "jpg jpeg png gif heic bmp tiff psd raw webp avif svg",
            ),
            (Self::Audio, "mp3 wav aac flac ogg wma m4a opus"),
        ] {
            if exts
                .split_ascii_whitespace()
                .any(|x| x.eq_ignore_ascii_case(ext))
            {
                return kind;
            }
        }
        Self::Other
    }
}

#[derive(Clone)]
pub(crate) struct Filters {
    min_size: u64,
    gib: bool,
    min_days: u64,
    kind: Kind,
    excluded: Vec<PathBuf>,
    root: PathBuf,
}
impl Default for Filters {
    fn default() -> Self {
        Self {
            min_size: 100,
            gib: false,
            min_days: 180,
            kind: Kind::All,
            excluded: Vec::new(),
            root: PathBuf::new(),
        }
    }
}
impl Filters {
    fn min_mib(&self) -> u64 {
        self.min_size * if self.gib { 1024 } else { 1 }
    }
    fn accepts(&self, file: &Candidate) -> bool {
        file.bytes >= self.min_mib() * MIB
            && file.days >= self.min_days
            && (self.kind == Kind::All || self.kind == Kind::of(&file.path))
            && !self.excluded.iter().any(|dir| {
                file.path
                    .ancestors()
                    .skip(1)
                    .any(|ancestor| ancestor.as_os_str().eq_ignore_ascii_case(dir.as_os_str()))
            })
    }
    pub(crate) fn show(&mut self, ui: &mut Ui) {
        ui.allocate_ui_with_layout(
            vec2(ui.available_width(), 36.),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.heading("Cleanup filters");
                // Match the smaller button text to the heading baseline.
                let reset = ui.available_rect_before_wrap().translate(vec2(0., 4.));
                ui.scope_builder(
                    UiBuilder::new()
                        .max_rect(reset)
                        .layout(egui::Layout::right_to_left(egui::Align::Center)),
                    |ui| {
                        if ui
                            .add(egui::Button::new("Reset").frame(false))
                            .on_hover_text("Restore default filters")
                            .clicked()
                        {
                            *self = Self {
                                root: std::mem::take(&mut self.root),
                                ..Default::default()
                            };
                        }
                    },
                );
            },
        );
        ui.separator();
        let field = vec2(210., 36.);
        let label = |ui: &mut Ui, title: &str| {
            let (r, _) = ui.allocate_exact_size(vec2(182., 36.), Sense::hover());
            text(ui.painter(), r, Align2::LEFT_CENTER, title, 16., INK);
        };
        ui.horizontal(|ui| {
            label(ui, "Minimum size");
            ui.spacing_mut().interact_size.y = field.y;
            let units = 86.;
            ui.add_sized(
                vec2(field.x - units - ui.spacing().item_spacing.x, field.y),
                egui::DragValue::new(&mut self.min_size).range(1..=100_000_000),
            )
            .on_hover_text("Click to type an exact value");
            egui::ComboBox::from_id_salt("size_unit")
                .width(units)
                .selected_text(if self.gib { "GiB" } else { "MiB" })
                .show_ui(ui, |ui| {
                    for (gib, title) in [(false, "MiB"), (true, "GiB")] {
                        ui.selectable_value(&mut self.gib, gib, title)
                            .on_hover_cursor(CursorIcon::PointingHand);
                    }
                })
                .response
                .on_hover_cursor(CursorIcon::PointingHand);
        });
        ui.horizontal(|ui| {
            label(ui, "Unchanged for");
            ui.add_sized(
                field,
                egui::DragValue::new(&mut self.min_days)
                    .range(0..=100_000)
                    .suffix(" days"),
            )
            .on_hover_text("Click to type an exact value");
        });
        ui.horizontal(|ui| {
            label(ui, "File type");
            ui.spacing_mut().interact_size.y = field.y;
            egui::ComboBox::from_id_salt("file_type")
                .width(field.x)
                .selected_text(Kind::OPTIONS[self.kind as usize].1)
                .show_ui(ui, |ui| {
                    for (kind, title) in Kind::OPTIONS {
                        ui.selectable_value(&mut self.kind, kind, title)
                            .on_hover_cursor(CursorIcon::PointingHand);
                    }
                })
                .response
                .on_hover_cursor(CursorIcon::PointingHand);
        });
        ui.horizontal(|ui| {
            label(ui, "Excluded folders");
            if ui
                .add_sized(field, egui::Button::new("Add folder…"))
                .clicked()
                && let Some(dir) = rfd::FileDialog::new()
                    .set_directory(&self.root)
                    .pick_folder()
            {
                if !self
                    .excluded
                    .iter()
                    .any(|p| p.as_os_str().eq_ignore_ascii_case(dir.as_os_str()))
                {
                    self.excluded.push(dir);
                }
            }
        });
        if !self.excluded.is_empty() {
            egui::ScrollArea::vertical().max_height(64.).show(ui, |ui| {
                self.excluded.retain(|dir| {
                    ui.horizontal(|ui| {
                        let keep = !ui.small_button("Remove").clicked();
                        let path = dir.to_string_lossy();
                        ui.add(egui::Label::new(path.as_ref()).truncate())
                            .on_hover_text(path.as_ref());
                        keep
                    })
                    .inner
                });
            });
        }
    }
}

#[derive(Default)]
pub(crate) struct Cleanup {
    pub active: bool,
    cursor: usize,
    files: Vec<Candidate>,
    pub matches: Vec<usize>,
    total: u64,
    filters: Filters,
    oldest: bool,
    selected: HashSet<usize>,
    anchor: Option<usize>,
    selected_bytes: u64,
    job: Option<duplicates::Job>,
    duplicates: Option<duplicates::Results>,
    reset_scroll: bool,
}
impl Cleanup {
    pub(super) fn preferences(&self) -> serde_json::Value {
        let f = &self.filters;
        serde_json::json!({"size":f.min_size,"gib":f.gib,"days":f.min_days,"kind":Kind::OPTIONS[f.kind as usize].1,"oldest":self.oldest})
    }
    pub(super) fn from_preferences(v: &serde_json::Value) -> Self {
        let mut c = Self::default();
        let f = &mut c.filters;
        f.min_size = v["size"]
            .as_u64()
            .filter(|n| (1..=100_000_000).contains(n))
            .unwrap_or(f.min_size);
        f.min_days = v["days"]
            .as_u64()
            .filter(|&n| n <= 100_000)
            .unwrap_or(f.min_days);
        f.gib = v["gib"] == true;
        f.kind = Kind::OPTIONS
            .into_iter()
            .find(|(_, name)| v["kind"] == *name)
            .map(|(kind, _)| kind)
            .unwrap_or_default();
        c.oldest = v["oldest"] == true;
        c
    }
    fn clear_selection(&mut self) {
        self.selected.clear();
        self.anchor = None;
        self.selected_bytes = 0;
    }
    fn select(&mut self, pos: usize, ctrl: bool, shift: bool) {
        let id = self.matches[pos];
        let anchor = self.anchor;
        if !ctrl {
            self.selected.clear();
        }
        if shift
            && let Some(start) = anchor.and_then(|id| self.matches.iter().position(|&x| x == id))
        {
            self.selected
                .extend(&self.matches[start.min(pos)..=start.max(pos)]);
        } else {
            if !self.selected.insert(id) {
                self.selected.remove(&id);
            }
            self.anchor = Some(id);
        }
        self.selected_bytes = self.selected.iter().map(|&i| self.files[i].bytes).sum();
    }
    pub(crate) fn apply(&mut self, filters: Filters) {
        self.filters = filters;
        self.reset_view();
    }
    fn reset_view(&mut self) {
        self.clear_selection();
        self.job = None;
        self.duplicates = None;
        self.reset_scroll = true;
        self.filter();
    }
    pub fn clear_results(&mut self) {
        self.cursor = 0;
        self.files.clear();
        self.clear_selection();
        self.job = None;
        self.duplicates = None;
        self.matches.clear();
        self.total = 0;
    }
    pub fn sync(&mut self, scan: &Scan) {
        let files = scan
            .progress
            .candidates(&scan.root, &mut self.cursor, SystemTime::now());
        if !files.is_empty() {
            self.files.extend(files);
            self.filter();
        }
    }
    fn filter(&mut self) {
        self.total = 0;
        self.matches.clear();
        for (index, file) in self.files.iter().enumerate() {
            if self.filters.accepts(file)
                && self
                    .duplicates
                    .as_ref()
                    .is_none_or(|d| d.groups.contains_key(&index))
            {
                self.matches.push(index);
                self.total += file.bytes;
            }
        }
        self.matches.sort_unstable_by_key(|&index| {
            let f = &self.files[index];
            let (first, second) = if self.oldest {
                (f.days, f.bytes)
            } else {
                (f.bytes, f.days)
            };
            let group = self.duplicates.as_ref().map(|d| d.groups[&index]);
            (group, Reverse(first), Reverse(second), index)
        });
    }
    pub fn show(&mut self, ui: &mut Ui, rect: Rect, scan: &Scan, live: bool) -> Option<Action> {
        if let Some(results) = self.job.as_mut().and_then(duplicates::Job::poll) {
            self.job = None;
            self.duplicates = Some(results);
            self.clear_selection();
            self.filter();
            self.reset_scroll = true;
        }
        let p = ui.painter();
        let narrow = rect.width() < 800.;
        let top = band(rect, rect.top(), 96.);
        panel(p, top);
        let line = band(top.shrink2(vec2(17., 0.)), top.top() + 14., 34.);
        let back = column(line, line.right() - 72., 72.);
        if button(ui, back, "back", "Back").clicked()
            || (ui.is_enabled()
                && ui.input(|i| i.key_pressed(Key::Escape))
                && self.selected.is_empty())
        {
            self.active = false;
            self.job = None;
            self.clear_selection();
            ui.ctx().request_repaint();
            return None;
        }
        text(
            p,
            column(line, line.left(), 120.),
            Align2::LEFT_CENTER,
            "Cleanup",
            24.,
            WHITE,
        );
        if ui.is_enabled() {
            if ui.input(|i| i.key_pressed(Key::Escape)) {
                self.clear_selection();
            }
            if ui.input(|i| i.modifiers.command && i.key_pressed(Key::A)) {
                self.selected.extend(self.matches.iter().copied());
                self.selected_bytes = self.total;
                self.anchor = self.matches.first().copied();
            }
        }
        let selected = !self.selected.is_empty();
        let summary = format!(
            "{} {}  ·  {}",
            number(self.matches.len() as u64),
            if self.matches.len() == 1 {
                "file"
            } else {
                "files"
            },
            size(self.total)
        );
        text(
            p,
            line.with_min_x(line.left() + 120.)
                .with_max_x(back.left() - 22.),
            Align2::RIGHT_CENTER,
            &summary,
            if narrow { 17. } else { 22. },
            INK,
        );
        let location = band(line, line.bottom() + 8., 24.);
        let path = scan.root.to_string_lossy();
        let scope = format!(
            "{}  ·  {}",
            if scan.stopped {
                "Partial scan"
            } else if live {
                "Scanning"
            } else {
                "Review"
            },
            path
        );
        let hint = if let Some(job) = &self.job {
            job.status()
        } else if let Some(d) = &self.duplicates {
            format!(
                "Identical content  ·  {} skipped  ·  Keep at least one copy per group",
                d.skipped
            )
        } else {
            scope
        };
        let area = location;
        if text(p, area, Align2::LEFT_CENTER, &hint, 14., MUTED) {
            ui.interact(area, ui.id().with("root"), Sense::hover())
                .on_hover_text(hint);
        }
        let controls = band(rect, top.bottom() + 12., if narrow { 91. } else { 58. });
        // Anchor actions below the list so selecting a row doesn't move it between clicks.
        let mut list_bottom = rect.bottom();
        if selected {
            let selection = band(rect, rect.bottom() - 52., 52.);
            panel(p, selection);
            let row = selection.shrink2(vec2(12., 9.));
            let review = column(row, row.right() - 138., 138.);
            let clear = column(row, review.left() - 156., 148.);
            text(
                p,
                row.with_max_x(clear.left() - 8.),
                Align2::LEFT_CENTER,
                format!(
                    "{} selected  ·  {}",
                    number(self.selected.len() as u64),
                    size(self.selected_bytes)
                ),
                15.,
                WHITE,
            );
            list_bottom = selection.top() - 6.;
            let response = button(ui, review, "review", "");
            p.rect_filled(
                review,
                0,
                if response.hovered() || response.has_focus() {
                    WHITE
                } else {
                    INK
                },
            );
            text(
                p,
                review,
                Align2::CENTER_CENTER,
                "Review files →",
                15.,
                Color32::BLACK,
            );
            if response.clicked() || (ui.is_enabled() && ui.input(|i| i.key_pressed(Key::Delete))) {
                return Some(Action::Review(
                    self.matches
                        .iter()
                        .filter(|i| self.selected.contains(i))
                        .map(|&i| self.files[i].clone())
                        .collect(),
                ));
            }
            if button(ui, clear, "clear_selection", "Clear selection").clicked() {
                self.clear_selection();
            }
        }
        panel(p, controls);
        let row = band(controls.shrink2(vec2(14., 0.)), controls.top() + 11., 36.);
        let was_oldest = self.oldest;
        let side = if narrow {
            band(row, row.bottom() + 6., 30.)
        } else {
            row
        };
        let custom = self.filters.kind != Kind::All || !self.filters.excluded.is_empty();
        let filter_button = column(side, side.right() - 93., 93.);
        if button(
            ui,
            filter_button,
            "filters",
            if custom { "Filters •" } else { "Filters" },
        )
        .on_hover_text("File type, custom thresholds and folder exclusions")
        .clicked()
        {
            let mut filters = self.filters.clone();
            filters.root = scan.root.clone();
            return Some(Action::Filters(filters));
        }
        let dup = column(side, filter_button.left() - 151., 141.);
        let title = if self.job.is_some() {
            "Cancel check"
        } else if self.duplicates.is_some() {
            "All matches"
        } else {
            "Duplicates"
        };
        if live {
            text(
                ui.painter(),
                dup,
                Align2::CENTER_CENTER,
                "Duplicates",
                15.,
                Color32::GRAY,
            );
            ui.interact(dup, ui.id().with("waiting_dupes"), Sense::hover())
                .on_hover_text("Available when scanning finishes");
        } else if button(ui, dup, "duplicates", title)
            .on_hover_text("Compare matching files by content. Nothing is selected automatically.")
            .clicked()
        {
            if self.job.is_some() || self.duplicates.is_some() {
                self.reset_view();
            } else {
                self.clear_selection();
                let files = self
                    .matches
                    .iter()
                    .map(|&i| {
                        let f = &self.files[i];
                        (i, f.parent, f.slot, f.bytes)
                    })
                    .collect();
                self.job = Some(duplicates::Job::start(
                    ui.ctx(),
                    scan.root.clone(),
                    scan.progress.clone(),
                    files,
                ));
            }
            ui.ctx().request_repaint();
        }
        let summary_rect = if narrow {
            row
        } else {
            row.with_max_x(dup.left() - 12.)
        };
        let mut summary = format!(
            "{}  ·  At least {}  ·  {}",
            Kind::OPTIONS[self.filters.kind as usize].1,
            threshold(self.filters.min_mib()),
            age(self.filters.min_days)
        );
        if !self.filters.excluded.is_empty() {
            summary.push_str(&format!("  ·  {} excluded", self.filters.excluded.len()));
        }
        if text(
            ui.painter(),
            summary_rect,
            Align2::LEFT_CENTER,
            &summary,
            15.,
            INK,
        ) {
            ui.interact(summary_rect, ui.id().with("summary"), Sense::hover())
                .on_hover_text(summary);
        }
        let header = band(rect, controls.bottom() + 12., 38.);
        ui.painter().rect_filled(header, 0, Color32::from_gray(23));
        let right = header.right() - 19.;
        let age_x = right - 258.;
        label(
            ui.painter(),
            column(header, header.left() + 17., age_x - header.left() - 24.),
            Align2::LEFT_CENTER,
            "FILE / LOCATION",
            MUTED,
        );
        for (is_age, x, title) in [(true, age_x, "UNCHANGED"), (false, right - 116., "SIZE")] {
            let cell = column(header, x, 116.);
            let response = ui
                .interact(cell, ui.id().with(title), Sense::click())
                .on_hover_cursor(CursorIcon::PointingHand);
            if response.clicked() {
                self.oldest = is_age;
            }
            let selected = self.oldest == is_age;
            let title = if selected {
                format!("{title} ↓")
            } else {
                title.to_owned()
            };
            label(
                ui.painter(),
                cell,
                Align2::RIGHT_CENTER,
                &title,
                if selected || response.hovered() {
                    WHITE
                } else {
                    MUTED
                },
            );
        }
        if was_oldest != self.oldest {
            self.filter();
            self.reset_scroll = true;
        }
        let changed = std::mem::take(&mut self.reset_scroll);
        let body = rect.with_min_y(header.bottom()).with_max_y(list_bottom);
        if self.matches.is_empty() {
            let message = if let Some(error) = &scan.error {
                error.as_str()
            } else if self.duplicates.is_some() {
                "No identical copies among matching files."
            } else if live {
                "Looking for matching files…"
            } else {
                "No matches. Try a smaller size or a shorter time period."
            };
            text(
                ui.painter(),
                body,
                Align2::CENTER_CENTER,
                message,
                15.,
                MUTED,
            );
            return None;
        }
        let mut rows = ui.new_child(UiBuilder::new().max_rect(body));
        rows.set_clip_rect(body);
        rows.spacing_mut().item_spacing.y = 0.;
        let mut action = None;
        let mut scroll = egui::ScrollArea::vertical()
            .id_salt("cleanup_files")
            .auto_shrink([false, true]);
        if changed {
            scroll = scroll.vertical_scroll_offset(0.);
        }
        let mut selection = None;
        let mut open_review = false;
        scroll.show_rows(&mut rows, 55., self.matches.len(), |ui, range| {
            for i in range {
                let f = &self.files[self.matches[i]];
                let (_, r) = ui.allocate_space(vec2(body.width(), 55.));
                let response = ui
                    .interact(r, ui.id().with((f.parent, f.slot)), Sense::click())
                    .on_hover_cursor(CursorIcon::PointingHand);
                let p = ui.painter();
                p.rect_filled(
                    r,
                    0,
                    if self.selected.contains(&self.matches[i]) {
                        Color32::from_gray(44)
                    } else if response.hovered() {
                        Color32::from_gray(30)
                    } else {
                        PANEL
                    },
                );
                p.hline(
                    r.x_range(),
                    r.bottom() - 0.5,
                    egui::Stroke::new(1_f32, LINE),
                );
                if self.selected.contains(&self.matches[i]) {
                    p.rect_filled(
                        column(r.shrink2(vec2(0., 9.)), r.left() + 4., 3.),
                        0.,
                        WHITE,
                    );
                }
                let name = f.path.file_name().unwrap().to_string_lossy();
                let parent = f.path.parent().unwrap().to_string_lossy();
                let file = column(r, r.left() + 17., age_x - r.left() - 27.);
                let clipped = text(
                    p,
                    band(file, r.top() + 5., 23.),
                    Align2::LEFT_CENTER,
                    if let Some(d) = &self.duplicates {
                        format!("#{}   {}", d.groups[&self.matches[i]], name)
                    } else {
                        name.to_string()
                    },
                    16.,
                    INK,
                );
                let clipped_path = text(
                    p,
                    band(file, r.top() + 28., 20.),
                    Align2::LEFT_CENTER,
                    parent.as_ref(),
                    13.,
                    MUTED,
                );
                if response.hover_pos().is_some_and(|p| file.contains(p))
                    && (clipped || clipped_path)
                {
                    response
                        .clone()
                        .on_hover_text(f.path.to_string_lossy().as_ref());
                }
                text(
                    p,
                    column(r, age_x, 116.),
                    Align2::RIGHT_CENTER,
                    format!("{} d", number(f.days)),
                    15.,
                    MUTED,
                );
                text(
                    p,
                    column(r, right - 116., 116.),
                    Align2::RIGHT_CENTER,
                    size(f.bytes),
                    16.,
                    WHITE,
                );
                if response.double_clicked() {
                    selection = Some((i, egui::Modifiers::NONE));
                    open_review = true;
                } else if response.clicked() {
                    selection = Some((i, ui.input(|i| i.modifiers)));
                } else if response.secondary_clicked() {
                    action = Some(Action::Item {
                        parent: f.parent,
                        slot: f.slot,
                        name: name.into_owned(),
                        bytes: f.bytes,
                        files: None,
                        intent: super::ItemAction::Menu,
                    });
                }
            }
        });
        if let Some((i, mods)) = selection {
            self.select(i, mods.ctrl, mods.shift);
            if open_review {
                return Some(Action::Review(vec![self.files[self.matches[i]].clone()]));
            }
            ui.ctx().request_repaint();
        }
        action
    }
}
fn threshold(mib: u64) -> String {
    if mib.is_multiple_of(1024) {
        format!("{} GiB", mib / 1024)
    } else {
        format!("{mib} MiB")
    }
}
fn age(days: u64) -> String {
    if days == 0 {
        "Any age".into()
    } else {
        format!(
            "Unchanged for {days} {}",
            if days == 1 { "day" } else { "days" }
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn selection_uses_file_identity_across_reordering_and_filtering() {
        let mut c = Cleanup::default();
        for (index, name) in ["A/a.MP4", "A/b.zip", "AB/video.mkv", "other/sample.mp4"]
            .iter()
            .enumerate()
        {
            c.files.push(Candidate {
                parent: 0,
                slot: index,
                path: name.into(),
                bytes: (110 + index as u64) * MIB,
                days: 200 + index as u64,
            });
        }
        c.filter();
        c.select(0, false, false);
        c.select(2, true, false);
        assert_eq!(c.selected_bytes, 224 * MIB);
        c.select(2, true, false);
        assert_eq!(c.selected_bytes, 113 * MIB);
        c.select(0, false, false);
        c.files[3].days = 180;
        c.oldest = true;
        c.filter();
        c.select(0, false, true);
        assert_eq!(c.selected_bytes, 446 * MIB);
        c.oldest = false;
        c.files[3].days = 203;
        c.filter();
        c.select(0, false, false);
        c.select(2, false, true);
        assert_eq!(c.selected_bytes, 336 * MIB);
        c.apply(Filters {
            min_size: 111,
            min_days: 202,
            kind: Kind::Videos,
            excluded: vec!["a".into()],
            ..Default::default()
        });
        assert!(c.selected.is_empty());
        assert_eq!(c.selected_bytes, 0);
        assert_eq!(c.matches, [3, 2]);
        c.apply(Filters {
            kind: Kind::Videos,
            excluded: vec!["a".into()],
            ..Default::default()
        });
        assert_eq!(c.matches, [3, 2]);
        assert!(matches!(Kind::of(Path::new("A/VIDEO.MP4")), Kind::Videos));
        assert_eq!(threshold(1500), "1500 MiB");
    }

    #[test]
    fn size_units_include_the_exact_threshold() {
        let mut filter = Filters {
            min_size: 1,
            gib: true,
            ..Default::default()
        };
        let mut file = Candidate {
            parent: 0,
            slot: 0,
            path: "movie.mkv".into(),
            bytes: 1024 * MIB - 1,
            days: 200,
        };
        assert!(!filter.accepts(&file));
        file.bytes += 1;
        assert!(filter.accepts(&file));
        filter.gib = false;
        file.bytes = MIB;
        assert!(filter.accepts(&file));
    }
    #[test]
    fn ranks_only_files_meeting_both_thresholds() {
        let mut c = Cleanup::default();
        for (i, (mib, days)) in [(100, 180), (101, 179), (99, 200), (200, 181), (110, 365)]
            .into_iter()
            .enumerate()
        {
            c.files.push(Candidate {
                parent: 0,
                slot: i,
                path: format!("file-{i}").into(),
                bytes: mib * MIB,
                days,
            });
        }
        c.filter();
        assert_eq!(c.matches, [3, 4, 0]);
        assert_eq!(c.total, 410 * MIB);
        c.oldest = true;
        c.filter();
        assert_eq!(c.matches, [4, 3, 0]);
        c.filters.min_days = 730;
        c.filter();
        assert!(c.matches.is_empty());
        assert_eq!(c.total, 0);
    }
}
