use super::*;
use crate::dialogs::{Decision, actions, panel};
use egui::{Context, Id, Modal, ScrollArea};

#[derive(Default)]
pub(super) struct Manager {
    selected: HashSet<usize>,
    confirming: bool,
    all_locations: bool,
}

impl Manager {
    pub(super) fn clear_all() -> Self {
        Self {
            confirming: true,
            all_locations: true,
            ..Self::default()
        }
    }

    fn list(&mut self, ui: &mut Ui, history: &History) -> Decision {
        let first = history.saved_start();
        let runs = &history.runs;
        let all = self.selected.len() == runs.len() - first;
        ui.heading("Manage history");
        ui.add(egui::Label::new(&history.root).truncate())
            .on_hover_text(&history.root);
        ui.separator();
        ui.horizontal(|ui| {
            if ui
                .button(if all { "Deselect all" } else { "Select all" })
                .clicked()
            {
                self.selected.clear();
                if !all {
                    self.selected.extend(first..runs.len());
                }
            }
            ui.weak("Saved snapshots at this location");
        });
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = 0.;
            let cells = |r: Rect| {
                [
                    r.with_min_x(r.left() + 38.).with_max_x(r.right() - 215.),
                    column(r, r.right() - 212., 106.),
                    column(r, r.right() - 90., 84.),
                ]
            };
            let (_, header) = ui.allocate_space(vec2(ui.available_width() - 16., 30.));
            for (cell, title) in cells(header).into_iter().zip(["Scan date", "Size", "Role"]) {
                label(ui.painter(), cell, Align2::LEFT_CENTER, title, MUTED);
            }
            let rows = ((ui.ctx().screen_rect().height() - 300.) / 38.)
                .floor()
                .clamp(1., 8.);
            let height = rows.min((runs.len() - first) as f32) * 38.;
            ScrollArea::vertical()
                .id_salt(("saved_snapshots", &history.root))
                .max_height(height)
                .auto_shrink([false, true])
                .show_rows(ui, 38., runs.len() - first, |ui, range| {
                    for row in range {
                        let index = row + first;
                        let run = &runs[index];
                        let (_, rect) = ui.allocate_space(vec2(header.width(), 38.));
                        let hit = ui
                            .interact(rect, ui.id().with(index), Sense::click())
                            .on_hover_cursor(CursorIcon::PointingHand);
                        if hit.clicked() && !self.selected.remove(&index) {
                            self.selected.insert(index);
                        }
                        let selected = self.selected.contains(&index);
                        let p = ui.painter();
                        if selected || hit.hovered() || hit.has_focus() {
                            p.rect_filled(
                                rect,
                                0,
                                if selected {
                                    TRACK
                                } else {
                                    Color32::from_gray(25)
                                },
                            );
                        }
                        p.hline(rect.x_range(), rect.top(), Stroke::new(1_f32, LINE));
                        let check = Rect::from_center_size(
                            rect.left_center() + vec2(17., 0.),
                            vec2(15., 15.),
                        );
                        border(p, check, if selected { WHITE } else { MUTED });
                        if selected {
                            path(p, check.center(), WHITE, &[(-5., 0.), (-1., 4.), (5., -4.)]);
                        }
                        let [date, bytes, status] = cells(rect);
                        text(p, date, Align2::LEFT_CENTER, &run.time, 15., INK);
                        text(p, bytes, Align2::LEFT_CENTER, size(run.bytes), 14., INK);
                        let role = if runs.len() == 1 {
                            "Only scan"
                        } else if index == history.baseline {
                            "Before"
                        } else if index == history.latest {
                            "After"
                        } else {
                            ""
                        };
                        text(p, status, Align2::LEFT_CENTER, role, 14., MUTED);
                    }
                });
        });
        ui.separator();
        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
            if ui
                .add_enabled(
                    !self.selected.is_empty(),
                    egui::Button::new(
                        egui::RichText::new("Delete selected…").color(Color32::BLACK),
                    )
                    .fill(WHITE)
                    .min_size(vec2(150., 38.)),
                )
                .clicked()
            {
                self.confirming = true;
            }
            if ui
                .add(egui::Button::new("Close").min_size(vec2(76., 38.)))
                .clicked()
            {
                return Decision::Cancel;
            }
            ui.with_layout(egui::Layout::left_to_right(Align::Center), |ui| {
                ui.label(format!("{} selected", self.selected.len()));
            });
            Decision::Keep
        })
        .inner
    }

    fn show(&mut self, ctx: &Context, history: &History) -> Decision {
        let confirm = self.confirming;
        let modal = Modal::new(Id::new((
            "manage_history",
            confirm,
            self.all_locations,
            history.runs.len().min(9),
        )))
        .frame(panel(21))
        .backdrop_color(Color32::from_black_alpha(155))
        .show(ctx, |ui| {
            ui.set_width(if confirm { 420. } else { 520. });
            if !confirm {
                return self.list(ui, history);
            }
            if self.all_locations {
                ui.heading("Clear all history?");
                ui.label("This permanently removes all saved snapshots for every location.");
            } else {
                let count = self.selected.len();
                ui.heading(if count == 1 {
                    "Delete 1 snapshot?".into()
                } else {
                    format!("Delete {count} snapshots?")
                });
                ui.add(egui::Label::new(&history.root).truncate())
                    .on_hover_text(&history.root);
                ui.label("The selected snapshots will be permanently removed from history.");
            }
            ui.weak("Your files and folders will not be deleted.");
            actions(
                ui,
                "Cancel",
                if self.all_locations {
                    "Clear all history"
                } else {
                    "Delete"
                },
            )
        });
        let decision = if modal.should_close() {
            Decision::Cancel
        } else {
            modal.inner
        };
        if confirm && !self.all_locations && matches!(decision, Decision::Cancel) {
            self.confirming = false;
            return Decision::Keep;
        }
        decision
    }
}

// Choose the nearest surviving pair in scan order, preferring to keep either
// endpoint that wasn't deleted. Return indices in the compacted archive.
fn nearest(
    len: usize,
    selected: &HashSet<usize>,
    before: usize,
    after: usize,
    start: usize,
) -> Option<(usize, usize)> {
    let kept: Vec<_> = (0..len).filter(|i| !selected.contains(i)).collect();
    (start + 1..kept.len())
        .flat_map(|b| (start..b).map(move |a| (b, a)))
        .min_by_key(|&(b, a)| {
            let unchanged = usize::from(kept[b] == before) + usize::from(kept[a] == after);
            (
                2 - unchanged,
                kept[b].abs_diff(before) + kept[a].abs_diff(after),
            )
        })
}

impl History {
    fn remaining_pair(&self, selected: &HashSet<usize>) -> Option<(usize, usize)> {
        // A saved-to-saved comparison should not jump back to the live or stopped scan.
        let start = if self.latest > 0 && self.runs.len() - selected.len() >= 3 {
            self.saved_start()
        } else {
            0
        };
        nearest(self.runs.len(), selected, self.baseline, self.latest, start)
    }

    pub(in crate::tree) fn managing(&self) -> bool {
        self.manager.is_some()
    }
    pub(in crate::tree) fn show_manager(&mut self, ctx: &Context) {
        let Some(mut manager) = self.manager.take() else {
            return;
        };
        match manager.show(ctx, self) {
            Decision::Keep => {
                self.manager = Some(manager);
                return;
            }
            Decision::Cancel => {}
            Decision::Accept if manager.all_locations => self.start(ctx, Request::Clear),
            Decision::Accept => {
                self.restore_pair = self.remaining_pair(&manager.selected);
                let selected = manager
                    .selected
                    .into_iter()
                    .map(|i| {
                        let run = &self.runs[i];
                        (
                            self.root.clone(),
                            run.time.clone(),
                            run.bytes,
                            run.skipped,
                            run.count,
                            run.children.clone(),
                        )
                    })
                    .collect();
                self.start(ctx, Request::Delete(selected));
            }
        }
        ctx.request_repaint();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn deletion_keeps_unaffected_endpoints_and_replaces_missing_neighbors() {
        assert_eq!(nearest(6, &HashSet::from([0, 2]), 4, 1, 0), Some((2, 0)));
        assert_eq!(nearest(6, &HashSet::from([3, 4]), 4, 2, 0), Some((3, 2)));
        assert_eq!(nearest(4, &HashSet::from([1, 2]), 2, 1, 0), Some((1, 0)));
        assert_eq!(nearest(3, &HashSet::from([1, 2]), 2, 1, 0), None);
        assert_eq!(nearest(6, &HashSet::from([1]), 4, 1, 1), Some((3, 1)));
    }
}
