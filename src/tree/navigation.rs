use super::*;
use egui::Key;
use serde_json::json;

#[derive(Default, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum View {
    #[default]
    Tree,
    Largest,
    Types,
    Treemap,
    History,
}

impl Tree {
    pub(crate) fn preferences(&self) -> Value {
        json!({"sort_name":self.sort.column==Column::Name,"ascending":self.sort.ascending,"cleanup":self.cleanup.preferences()})
    }

    pub(crate) fn from_preferences(v: &Value) -> Self {
        Self {
            sort: Sort {
                column: if v["sort_name"] == true {
                    Column::Name
                } else {
                    Column::Size
                },
                ascending: v["ascending"] == true,
            },
            cleanup: Cleanup::from_preferences(&v["cleanup"]),
            ..Default::default()
        }
    }

    pub(super) fn navigation(&mut self, ui: &mut Ui, rect: Rect, scan: &Scan) -> Rect {
        let strip = band(rect, rect.top(), 36.);
        let p = ui.painter();
        p.hline(strip.x_range(), strip.bottom(), Stroke::new(1_f32, LINE));
        let width = (strip.width() / 5.).min(128.);
        let pad = if width < 122. { 9. } else { 12. };
        if scan.error.is_some() && self.view != View::History {
            self.view = View::Tree;
        }
        for (idx, (view, title, key)) in [
            (View::Tree, "Tree", Key::Num1),
            (View::Treemap, "Treemap", Key::Num2),
            (View::Largest, "Largest files", Key::Num3),
            (View::Types, "File types", Key::Num4),
            (View::History, "History", Key::Num5),
        ]
        .into_iter()
        .enumerate()
        {
            let enabled = matches!(view, View::Tree | View::History) || scan.error.is_none();
            let r = column(strip, strip.left() + idx as f32 * width, width);
            let response = ui.interact(
                r,
                ui.id().with(view),
                if enabled {
                    Sense::click()
                } else {
                    Sense::hover()
                },
            );
            let hover = enabled && (response.hovered() || response.has_focus());
            if enabled {
                if response.clicked()
                    || ui.is_enabled() && ui.input(|i| i.modifiers.command && i.key_pressed(key))
                {
                    if self.searching || self.view != view {
                        self.remember();
                        self.searching = false;
                        self.view = view;
                    }
                    ui.ctx().request_repaint();
                }
                if response.hovered() {
                    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                }
            } else {
                response.on_hover_text("Available after a successful scan");
            }
            let face = r.with_min_y(r.top() + 7.);
            if hover {
                p.rect_filled(face, 0., TRACK);
            }
            if idx > 0 {
                p.vline(
                    r.left(),
                    face.y_range(),
                    Stroke::new(1_f32, Color32::from_gray(65)),
                );
            }
            if self.view == view && !self.searching {
                p.hline(r.x_range(), r.bottom() - 0.5, Stroke::new(2_f32, WHITE));
            }
            text(
                p,
                face.with_min_x(face.left() + pad),
                Align2::LEFT_CENTER,
                title,
                15.,
                if !enabled {
                    Color32::from_gray(100)
                } else if self.view == view && !self.searching || hover {
                    WHITE
                } else {
                    MUTED
                },
            );
        }
        rect.with_min_y(strip.bottom() + 12.)
    }

    pub(super) fn shortcuts(
        &mut self,
        ui: &Ui,
        scan: &mut Scan,
    ) -> (Option<Action>, Option<usize>) {
        let (mods, key) = ui.input(|i| {
            (
                i.modifiers,
                i.events.iter().find_map(|event| match event {
                    egui::Event::Copy => Some(Key::C),
                    egui::Event::Key {
                        key,
                        pressed: true,
                        repeat,
                        ..
                    } if !repeat || matches!(key, Key::ArrowUp | Key::ArrowDown) => Some(*key),
                    _ => None,
                }),
            )
        });
        let none = (None, None);
        let Some(key) = key else { return none };
        if mods.alt && matches!(key, Key::ArrowLeft | Key::ArrowRight) {
            return none;
        }
        if key == Key::R
            && mods.command
            && mods.shift
            && self.selected.len() == 1
            && let Some(&(parent, slot)) = self.selected.iter().next()
            && self.folders[&parent]
                .entries
                .iter()
                .any(|entry| entry.slot == slot && entry.folder.is_some())
        {
            return (Some(Action::Rescan(parent, slot)), None);
        }
        if key == Key::A && mods.command {
            self.selected.extend(
                self.lines
                    .iter()
                    .filter_map(|line| row_key(line, &self.folders)),
            );
            self.anchor = self.lines.first().and_then(|l| row_key(l, &self.folders));
            self.current = self.anchor;
            self.update_selection();
        } else if key == Key::C && mods.command && !self.selected.is_empty() {
            return (Some(Action::Copy(self.targets(scan))), None);
        } else if key == Key::Delete && self.selected.len() > 1 {
            return (Some(Action::Batch(self.targets(scan), true)), None);
        } else if matches!(key, Key::Delete | Key::F2) || key == Key::Enter && mods.alt {
            if self.selected.len() == 1 {
                let &(parent, slot) = self.selected.iter().next().unwrap();
                let entry = self.folders[&parent]
                    .entries
                    .iter()
                    .find(|e| e.slot == slot)
                    .unwrap();
                let intent = match key {
                    Key::Delete => ItemAction::Delete,
                    Key::F2 => ItemAction::Rename,
                    _ => ItemAction::Properties,
                };
                let action = Action::Item {
                    parent,
                    slot,
                    name: entry.name.clone(),
                    bytes: entry.bytes,
                    files: entry.files,
                    intent,
                };
                return (Some(action), None);
            }
        } else if matches!(
            key,
            Key::ArrowUp | Key::ArrowDown | Key::ArrowLeft | Key::ArrowRight | Key::Home | Key::End
        ) {
            let current = self.current.and_then(|k| {
                self.lines
                    .iter()
                    .position(|l| row_key(l, &self.folders) == Some(k))
            });
            let item = |n: &usize| matches!(self.lines[*n].row, Row::Item(_));
            let len = self.lines.len();
            let next = match key {
                Key::Home => (0..len).find(item),
                Key::End => (0..len).rev().find(item),
                Key::ArrowDown => (current.map_or(0, |n| n + 1)..len).find(item),
                Key::ArrowUp => (0..current.unwrap_or(len)).rev().find(item),
                _ => {
                    let Some(n) = current else { return none };
                    let line = self.lines[n];
                    let Row::Item(i) = line.row else { return none };
                    let folder = self.folders[&line.parent].entries[i].folder;
                    if key == Key::ArrowLeft {
                        if folder.is_some_and(|id| self.open.remove(&id).is_some()) {
                            self.rebuild(scan);
                            Some(n)
                        } else {
                            (0..n)
                                .rev()
                                .find(|&j| self.lines[j].depth < line.depth && item(&j))
                        }
                    } else if let Some(id) = folder {
                        if let std::collections::hash_map::Entry::Vacant(e) = self.open.entry(id) {
                            e.insert(PAGE);
                            self.rebuild(scan);
                            Some(n)
                        } else {
                            (n + 1 < len && self.lines[n + 1].depth > line.depth && item(&(n + 1)))
                                .then_some(n + 1)
                        }
                    } else {
                        None
                    }
                }
            };
            if let Some(n) = next {
                self.select_row(n, mods.command && mods.shift, mods.shift);
                ui.ctx().request_repaint();
                return (None, Some(n));
            }
        }
        none
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyboard_actions_respect_text_focus_and_current_range() {
        use egui::{CentralPanel, Context, Event, Modifiers, RawInput};
        let tmp = tempfile::tempdir().unwrap();
        for (name, len) in [("big", 20), ("middle", 10), ("small", 5)] {
            std::fs::write(tmp.path().join(name), vec![0; len]).unwrap();
        }
        let mut scan = Scan::new(tmp.path().to_owned(), 1);
        scan.worker.take().unwrap().join().unwrap().unwrap();
        let ctx = Context::default();
        let mut tree = Tree {
            recorded: true,
            ..Default::default()
        };
        let mut press = |key, mods| {
            let mut action = None;
            let mut input = RawInput {
                modifiers: mods,
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(820., 620.))),
                ..Default::default()
            };
            for pressed in [true, false] {
                input.events.push(Event::Key {
                    key,
                    physical_key: None,
                    pressed,
                    repeat: false,
                    modifiers: mods,
                });
            }
            let _ = ctx.run(input, |ctx| {
                CentralPanel::default().show(ctx, |ui| {
                    action = tree.show(ui, ui.max_rect(), &mut scan);
                });
            });
            action
        };
        let ctrl = Modifiers::CTRL | Modifiers::COMMAND;
        press(Key::Home, Modifiers::NONE);
        assert!(
            matches!(press(Key::F2,Modifiers::NONE),Some(Action::Item{intent:ItemAction::Rename,name,..}) if name=="big")
        );
        press(Key::ArrowDown, Modifiers::SHIFT);
        assert!(
            matches!(press(Key::C,ctrl),Some(Action::Copy(v)) if v.len()==2 && v[1].path.ends_with("middle"))
        );
        press(Key::A, ctrl);
        assert!(
            matches!(press(Key::Delete,Modifiers::NONE),Some(Action::Batch(v,true)) if v.len()==3)
        );
        press(Key::End, Modifiers::NONE);
        assert!(
            matches!(press(Key::Enter,Modifiers::ALT),Some(Action::Item{intent:ItemAction::Properties,name,..}) if name=="small")
        );
        press(Key::F, ctrl);
        assert!(press(Key::Delete, Modifiers::NONE).is_none());
        assert!(press(Key::C, ctrl).is_none());
    }

    #[test]
    fn expanded_ranges_count_ancestors_once_and_follow_stable_slots() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::create_dir(root.join("folder")).unwrap();
        std::fs::write(root.join("folder/a"), [0; 8]).unwrap();
        std::fs::write(root.join("b"), [0; 4]).unwrap();
        std::fs::write(root.join("c"), [0; 2]).unwrap();
        let mut scan = Scan::new(root.to_owned(), 1);
        scan.worker.take().unwrap().join().unwrap().unwrap();
        let mut tree = Tree::default();
        tree.refresh(&mut scan);
        let folder = tree.folders[&0].entries[0].folder.unwrap();
        tree.open.insert(folder, PAGE);
        tree.rebuild(&mut scan);
        tree.select_row(0, false, false);
        tree.select_row(3, false, true);
        assert_eq!(tree.selected.len(), 4);
        assert_eq!(tree.selection_size, 14);
        let targets = tree.targets(&scan);
        assert_eq!(targets.len(), 3);
        assert_eq!(targets[0].path, root.join("folder"));
        tree.select_row(0, true, false);
        assert_eq!(tree.selection_size, 14);
        assert_eq!(tree.targets(&scan)[0].path, root.join("folder/a"));
        tree.open.remove(&folder);
        tree.rebuild(&mut scan);
        assert_eq!(tree.selection_size, 6);
        tree.sort.ascending = true;
        tree.refresh(&mut scan);
        let paths: Vec<_> = tree.targets(&scan).into_iter().map(|t| t.path).collect();
        assert_eq!(paths, [root.join("c"), root.join("b")]);
    }
}
