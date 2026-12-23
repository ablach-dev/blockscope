use super::{
    Action, Align, Align2, CursorIcon, FontId, INK, ItemAction, LINE, MUTED, PANEL, Rect, Scan,
    Sense, TRACK, Ui, UiBuilder, WHITE, band, border, button, column, egui, number, size, text,
    vec2,
};
use crate::scan::search::Matches;

#[derive(Default)]
pub(super) struct Search {
    input: String,
    matches: Option<Matches>,
    focus: bool,
    dirty: bool,
    session: Option<u64>,
}

impl Search {
    pub(super) fn focus(&mut self) {
        self.focus = true;
    }

    pub(super) fn invalidate(&mut self) {
        self.dirty = true;
    }

    pub(super) fn show(&mut self, ui: &mut Ui, rect: Rect, scan: &Scan) -> Option<Action> {
        let header = band(rect, rect.top() + 8., 34.);
        let back = column(header, rect.left() + 10., 70.);
        let escape = ui.is_enabled() && ui.input(|i| i.key_pressed(egui::Key::Escape));
        if button(ui, back, "search_back", "Back").clicked() || escape {
            return Some(Action::Back);
        }
        let field = column(header, back.right() + 8., rect.width() - 98.);
        ui.painter().rect_filled(field, 0, PANEL);
        let edit = ui.put(
            field,
            egui::TextEdit::singleline(&mut self.input)
                .id(ui.id().with("global_search"))
                .char_limit(256)
                .frame(false)
                .font(FontId::proportional(15.))
                .text_color(INK)
                .hint_text("Search all files and folders")
                .margin(egui::Margin::symmetric(10, 0))
                .vertical_align(Align::Center)
                .min_size(field.size())
                .desired_width(field.width()),
        );
        if std::mem::take(&mut self.focus) {
            edit.request_focus();
        }
        border(
            ui.painter(),
            field,
            if edit.has_focus() { WHITE } else { LINE },
        );
        let reset = self.dirty || edit.changed() || self.session != Some(scan.session);
        if reset {
            self.session = Some(scan.session);
            self.dirty = false;
            self.matches = Matches::new(&self.input);
        }
        let status = band(rect, header.bottom(), 33.).shrink2(vec2(12., 0.));
        let empty = self.input.trim().is_empty();
        if empty || self.matches.is_none() {
            text(
                ui.painter(),
                status,
                Align2::LEFT_CENTER,
                if empty {
                    "Combine terms:  backup *.iso >1gb    /    * matches any text"
                } else {
                    "Invalid size range. Try >1gb, <=500mb or >=1024."
                },
                14.,
                MUTED,
            );
            return None;
        }
        let matches = self.matches.as_mut().unwrap();
        let live = scan.worker.as_ref().is_some_and(|w| !w.is_finished());
        let ready = matches.poll(&scan.progress);
        if !ready {
            ui.ctx().request_repaint();
        } else if live {
            ui.ctx().request_repaint_after(super::INTERVAL);
        }
        let mut summary = if matches.count() == 1 {
            "1 match".to_owned()
        } else {
            format!("{} matches", number(matches.count() as u64))
        };
        if matches.count() > matches.len() {
            summary.push_str(&format!(
                "   /   first {} shown",
                number(matches.len() as u64)
            ));
        }
        if !ready {
            summary.push_str("   /   Searching...");
        } else if live {
            summary.push_str("   /   Scanning...");
        } else if scan.stopped {
            summary.push_str("   /   Partial scan");
        }
        text(
            ui.painter(),
            status,
            Align2::LEFT_CENTER,
            summary,
            14.,
            MUTED,
        );
        let body = band(
            rect,
            status.bottom(),
            (rect.bottom() - status.bottom()).max(0.),
        );
        let mut rows = ui.new_child(UiBuilder::new().max_rect(body));
        rows.set_clip_rect(body);
        rows.spacing_mut().item_spacing.y = 0.;
        let mut scroll = egui::ScrollArea::vertical()
            .id_salt("global_results")
            .auto_shrink([false, true]);
        if reset {
            scroll = scroll.vertical_scroll_offset(0.);
        }
        let mut action = None;
        scroll.show_rows(&mut rows, 51., matches.len(), |ui, range| {
            for i in range {
                let (_, row) = ui.allocate_space(vec2(body.width(), 51.));
                let Some(hit) = matches.hit(&scan.progress, &scan.root, i) else {
                    continue;
                };
                let response = ui
                    .interact(row, ui.id().with((hit.parent, hit.slot)), Sense::click())
                    .on_hover_cursor(CursorIcon::PointingHand);
                let p = ui.painter();
                p.rect_filled(row, 0, if response.hovered() { TRACK } else { PANEL });
                p.hline(
                    row.x_range(),
                    row.bottom() - 0.5,
                    egui::Stroke::new(1_f32, LINE),
                );
                let left = column(row, row.left() + 12., row.width() - 158.);
                let right = column(row, row.right() - 138., 119.);
                text(
                    p,
                    band(left, row.top() + 4., 23.),
                    Align2::LEFT_CENTER,
                    &hit.name,
                    16.,
                    INK,
                );
                text(
                    p,
                    band(left, row.top() + 26., 20.),
                    Align2::LEFT_CENTER,
                    hit.directory.to_string_lossy().as_ref(),
                    13.,
                    MUTED,
                );
                text(
                    p,
                    band(right, row.top() + 4., 23.),
                    Align2::RIGHT_CENTER,
                    size(hit.bytes),
                    16.,
                    WHITE,
                );
                text(
                    p,
                    band(right, row.top() + 26., 20.),
                    Align2::RIGHT_CENTER,
                    if hit.files.is_some() {
                        "Folder"
                    } else {
                        "File"
                    },
                    13.,
                    MUTED,
                );
                if response.clicked() {
                    action = Some(Action::Reveal(hit.parent, hit.slot));
                } else if response.secondary_clicked() {
                    action = Some(Action::Item {
                        parent: hit.parent,
                        slot: hit.slot,
                        name: hit.name,
                        bytes: hit.bytes,
                        files: hit.files,
                        intent: ItemAction::Menu,
                    });
                } else if response.hovered()
                    && hit.directory.to_string_lossy().len() as f32 * 8. > left.width()
                {
                    response.on_hover_text(hit.directory.join(hit.name).display().to_string());
                }
            }
        });
        action
    }
}
