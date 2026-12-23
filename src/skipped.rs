use crate::scan::{
    Progress,
    skipped::{Counts, LIMIT, Reason},
};
use eframe::egui::*;
use std::path::Path;

pub(crate) struct Report {
    root: String,
    counts: Counts,
}

impl Report {
    pub(crate) fn new(progress: &Progress, root: &Path) -> Self {
        Self {
            root: root.to_string_lossy().into_owned(),
            counts: progress.skipped(),
        }
    }

    pub(crate) fn show(&mut self, ctx: &Context) -> bool {
        let screen = ctx.screen_rect();
        let response = Modal::new(Id::new("skipped_items"))
            .frame(crate::dialogs::panel(16))
            .backdrop_color(Color32::from_black_alpha(155))
            .show(ctx, |ui| {
                ui.set_width((screen.width() - 72.).min(560.));
                let mut close = false;
                ui.horizontal(|ui| {
                    ui.heading(format!("Skipped items  ·  {}", self.counts.total()));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        close = ui
                            .button("Close")
                            .on_hover_cursor(CursorIcon::PointingHand)
                            .clicked();
                    });
                });
                ui.add(Label::new(&self.root).truncate())
                    .on_hover_text(&self.root);
                ui.weak(format!(
                    "Snapshot at opening  ·  First {LIMIT} paths per reason"
                ));
                ui.separator();
                ScrollArea::vertical()
                    .max_height((screen.height() - 180.).clamp(100., 440.))
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        for (reason, group) in &self.counts.0 {
                            let title = match reason {
                                Reason::AccessDenied => "Access denied",
                                Reason::Cloud => "Cloud placeholders and offline items",
                                Reason::Disappeared => "No longer found during scan",
                                Reason::ReadError => "Other read errors",
                                Reason::InvalidName => {
                                    "Invalid names (unreadable characters replaced)"
                                }
                                Reason::ReparsePoint => {
                                    "Reparse points (links and junctions not followed)"
                                }
                            };
                            ui.strong(format!("{title}  ·  {}", group.count));
                            for sample in &group.samples {
                                ui.horizontal(|ui| {
                                    let path = sample.path.as_ref();
                                    if ui
                                        .small_button("Copy")
                                        .on_hover_cursor(CursorIcon::PointingHand)
                                        .clicked()
                                    {
                                        ctx.copy_text(path.to_owned());
                                    }
                                    if sample.containing_folder {
                                        ui.weak("In folder:");
                                    }
                                    ui.add(Label::new(path).truncate()).on_hover_text(path);
                                });
                            }
                            ui.add_space(7.);
                        }
                    });
                close
            });
        response.should_close() || response.inner
    }
}
