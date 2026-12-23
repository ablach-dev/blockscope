use super::*;
use crate::scan::stats::{Analysis, Group, Ranking};

#[derive(Default)]
pub(super) struct Stats {
    pub(super) dirty: bool,
    analysis: Analysis,
    drill: Option<(usize, Ranking)>,
    folders: HashMap<usize, String>,
    reset_drill: bool,
}

fn type_name(group: &Group) -> String {
    if group.extension.is_empty() {
        "No extension".into()
    } else {
        format!(".{}", group.extension)
    }
}

impl Stats {
    pub(super) fn place(&self) -> discovery::Place {
        discovery::Place::Types(
            self.drill
                .as_ref()
                .map(|(i, _)| self.analysis.groups[*i].extension.clone()),
        )
    }

    pub(super) fn restore(&mut self, extension: Option<Box<str>>, scan: &Scan) {
        self.drill = extension.and_then(|ext| {
            let i = self
                .analysis
                .groups
                .iter()
                .position(|group| group.extension == ext)?;
            let mut hits = Ranking::default();
            hits.refresh(&scan.progress, |name, _| name == &*ext);
            Some((i, hits))
        });
        self.reset_drill = false;
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        rect: Rect,
        scan: &Scan,
        types: bool,
        trail: &mut discovery::Trail,
    ) -> Option<Action> {
        let data = &mut self.analysis;
        if std::mem::take(&mut self.dirty) {
            let selected = self
                .drill
                .take()
                .map(|(i, hits)| (data.groups[i].extension.clone(), hits));
            data.refresh(&scan.progress);
            if let Some((ext, mut hits)) = selected
                && let Some(i) = data.groups.iter().position(|g| g.extension == ext)
            {
                hits.refresh(&scan.progress, |name, _| name == &*ext);
                self.drill = Some((i, hits));
            }
        }
        let p = ui.painter();
        panel(p, rect);
        let head = band(rect, rect.top(), HEAD);
        p.hline(head.x_range(), head.bottom(), Stroke::new(1_f32, LINE));
        let body = Rect::from_min_max(
            rect.left_top() + vec2(1., HEAD + 1.),
            rect.max - vec2(1., 1.),
        );
        let drill = self.drill.as_ref().filter(|_| types);
        let groups = types && drill.is_none();
        let hits = drill.map_or(data.largest.hits.as_slice(), |(_, ranking)| {
            ranking.hits.as_slice()
        });
        let count = if groups {
            data.groups.len()
        } else {
            hits.len()
        };
        let left = rect.left() + 15.;
        let right = rect.right() - 22.;
        let size_x = right - 117.;
        let share_x = size_x - 84.;
        let bar_width = ((rect.width() - 600.) * 0.33).clamp(0., 235.);
        let files_x = share_x - bar_width - if groups { 108. } else { 0. };
        let name = column(head, left, files_x - left - 10.);
        let title = if groups {
            "EXTENSION".into()
        } else {
            let (prefix, total) = if let Some((index, _)) = drill {
                let group = &data.groups[*index];
                (type_name(group), group.files)
            } else {
                ("LARGEST".into(), data.files)
            };
            format!(
                "{prefix}   {} of {}",
                number(count as u64),
                number(total as u64)
            )
        };
        if drill.is_some() {
            let back = column(head.shrink2(vec2(0., 5.)), left - 8., 72.);
            if button(ui, back, "all_types", "Back")
                .on_hover_text("Back to file types")
                .clicked()
            {
                trail.push(self.place());
                self.drill = None;
                ui.ctx().request_repaint();
                return None;
            }
            let title_rect = column(name, left + 76., name.width() - 76.);
            if text(p, title_rect, Align2::LEFT_CENTER, &title, 15., INK) {
                ui.interact(title_rect, ui.id().with("type_title"), Sense::hover())
                    .on_hover_text(title);
            }
        } else {
            label(p, name, Align2::LEFT_CENTER, &title, MUTED);
        }
        if groups {
            label(
                p,
                column(head, files_x, 96.),
                Align2::RIGHT_CENTER,
                "FILES",
                MUTED,
            );
        }
        label(
            p,
            column(head, share_x, 72.),
            Align2::RIGHT_CENTER,
            "SHARE",
            MUTED,
        );
        label(
            p,
            column(head, size_x, 117.),
            Align2::RIGHT_CENTER,
            "SIZE",
            MUTED,
        );
        if count == 0 {
            text(
                p,
                body,
                Align2::CENTER_CENTER,
                "No files in this scan",
                15.,
                MUTED,
            );
            return None;
        }

        let mut rows = ui.new_child(UiBuilder::new().max_rect(body));
        rows.set_clip_rect(body.intersect(ui.clip_rect()));
        rows.spacing_mut().item_spacing.y = 0.;
        let mut scroll = egui::ScrollArea::vertical()
            .id_salt((
                "stats",
                scan.session,
                types,
                drill.map(|(i, _)| &data.groups[*i].extension),
            ))
            .auto_shrink([false, true]);
        if drill.is_some() && std::mem::take(&mut self.reset_drill) {
            scroll = scroll.vertical_scroll_offset(0.);
        }
        let height = if groups { ROW } else { 53. };
        let mut action = None;
        let mut open = None;
        scroll.show_rows(&mut rows, height, count, |ui, range| {
            for i in range {
                let (_, row) = ui.allocate_space(vec2(body.width(), height));
                let id = if groups {
                    ui.id().with(("extension", i))
                } else {
                    ui.id().with(("rank", hits[i].parent, hits[i].slot))
                };
                let response = ui
                    .interact(row, id, Sense::click())
                    .on_hover_cursor(CursorIcon::PointingHand);
                let p = ui.painter();
                if response.hovered() || response.has_focus() {
                    p.rect_filled(row, 0, Color32::from_gray(30));
                }
                p.hline(row.x_range(), row.bottom() - 0.5, Stroke::new(1_f32, LINE));
                let bytes = if groups {
                    let group = &data.groups[i];
                    path(
                        p,
                        pos2(left, row.center().y),
                        MUTED,
                        &[(0., -4.), (4., 0.), (0., 4.)],
                    );
                    let ext = type_name(group);
                    let cell = column(row, left + 18., name.width() - 18.);
                    let clipped = text(p, cell, Align2::LEFT_CENTER, &ext, 15., INK);
                    text(
                        p,
                        column(row, files_x, 96.),
                        Align2::RIGHT_CENTER,
                        number(group.files as u64),
                        15.,
                        INK,
                    );
                    if response.clicked() {
                        open = Some(i);
                    }
                    if clipped {
                        response.on_hover_text(ext);
                    }
                    group.bytes
                } else {
                    let hit = hits[i];
                    let Some(file) = scan.progress.hit_name(hit, &mut self.folders) else {
                        continue;
                    };
                    let dir = &self.folders[&hit.parent];
                    let folder = if dir.is_empty() { "Scan root" } else { dir };
                    let clipped = text(
                        p,
                        band(name, row.top() + 4., 23.),
                        Align2::LEFT_CENTER,
                        &file,
                        16.,
                        INK,
                    );
                    let clipped_dir = text(
                        p,
                        band(name, row.top() + 27., 20.),
                        Align2::LEFT_CENTER,
                        folder,
                        13.,
                        MUTED,
                    );
                    let delete = ui.is_enabled()
                        && response.has_focus()
                        && ui.input(|i| i.key_pressed(egui::Key::Delete));
                    if response.clicked() {
                        response.request_focus();
                    }
                    if response.double_clicked() || response.secondary_clicked() || delete {
                        response.request_focus();
                        action = Some(Action::Item {
                            parent: hit.parent,
                            slot: hit.slot,
                            name: file,
                            bytes: hit.size.0,
                            files: None,
                            intent: if delete {
                                ItemAction::Delete
                            } else if response.double_clicked() {
                                ItemAction::Properties
                            } else {
                                ItemAction::Menu
                            },
                        });
                    } else if response.hovered() && (clipped || clipped_dir) {
                        response
                            .on_hover_text(scan.root.join(dir).join(file).display().to_string());
                    }
                    hit.size.0
                };
                let share = bytes as f64 / data.bytes.max(1) as f64;
                if bar_width >= 60. {
                    let bar = band(
                        column(row, share_x - bar_width + 8., bar_width - 18.),
                        row.center().y - 4.,
                        8.,
                    );
                    p.rect_filled(bar, 0, TRACK);
                    p.rect_filled(column(bar, bar.left(), bar.width() * share as f32), 0, INK);
                }
                let percent = if share > 0. && share < 0.001 {
                    "<0.1%".into()
                } else {
                    format!("{:.1}%", share * 100.)
                };
                text(
                    p,
                    column(row, share_x, 72.),
                    Align2::RIGHT_CENTER,
                    percent,
                    15.,
                    MUTED,
                );
                text(
                    p,
                    column(row, size_x, 117.),
                    Align2::RIGHT_CENTER,
                    size(bytes),
                    15.,
                    WHITE,
                );
            }
        });
        if let Some(i) = open {
            trail.push(discovery::Place::Types(None));
            let mut hits = Ranking::default();
            hits.refresh(&scan.progress, |ext, _| ext == &*data.groups[i].extension);
            self.drill = Some((i, hits));
            self.reset_drill = true;
            self.folders.clear();
            ui.ctx().request_repaint();
        }
        action
    }
}
