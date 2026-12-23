use super::*;

#[derive(Default)]
pub(super) struct Treemap {
    pub(super) dirty: bool,
    folders: Vec<usize>,
    path: std::path::PathBuf,
    folder: Folder,
    // Zooming into an aggregate keeps the current snapshot and original slots.
    groups: Vec<(usize, u64)>,
    bounds: Option<Rect>,
    tiles: Vec<Tile>,
}

pub(super) struct Location {
    folders: Vec<usize>,
    path: std::path::PathBuf,
    depth: usize,
}

struct Tile {
    index: usize,
    bytes: u64,
    rect: Rect,
}

impl Treemap {
    pub(super) fn place(&self) -> discovery::Place {
        discovery::Place::Map(Location {
            folders: self.folders.clone(),
            path: self.path.clone(),
            depth: self.groups.len(),
        })
    }

    pub(super) fn restore(&mut self, location: Location) {
        self.folders = location.folders;
        self.path = location.path;
        self.groups.resize(location.depth, (0, 0));
        self.dirty = true;
    }

    fn load(&mut self, scan: &mut Scan) {
        self.dirty = false;
        let id = *self.folders.last().unwrap();
        self.folder = Folder::read(&mut scan.view(id), Sort::default(), "");
        self.folder.entries.retain(|e| e.bytes != 0);
        self.groups.clear();
        self.groups
            .push((0, self.folder.entries.iter().map(|e| e.bytes).sum()));
        self.bounds = None;
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        rect: Rect,
        scan: &mut Scan,
        trail: &mut discovery::Trail,
    ) -> Option<Action> {
        if self.folders.is_empty() {
            self.folders.push(0);
            self.path.clone_from(&scan.root);
            self.load(scan);
        } else if self.dirty {
            // Recreate zoom levels against the new size order, never old byte counts.
            let depth = self.groups.len();
            self.load(scan);
            for _ in 1..depth {
                let (start, total) = *self.groups.last().unwrap();
                let bounds = rect.with_min_y(rect.top() + HEAD);
                layout(&self.folder.entries, start, total, bounds, &mut self.tiles);
                let Some(group) = self
                    .tiles
                    .iter()
                    .find(|t| t.index == self.folder.entries.len())
                else {
                    break;
                };
                self.groups
                    .push((start + self.tiles.len() - 1, group.bytes));
            }
        }
        let (start, total) = *self.groups.last().unwrap();
        let header = band(rect, rect.top(), 29.);
        let bounds = Rect::from_min_max(pos2(rect.left(), rect.top() + HEAD), rect.max);
        if !bounds.is_positive() {
            return None;
        }
        let entries = &self.folder.entries;
        if self.bounds != Some(bounds) {
            layout(entries, start, total, bounds, &mut self.tiles);
            self.bounds = Some(bounds);
        }
        let mut left = header.left();
        if self.folders.len() > 1 || start != 0 {
            if button(ui, column(header, left, 54.), "map_root", "Root").clicked() {
                trail.push(self.place());
                self.folders.truncate(1);
                self.path.clone_from(&scan.root);
                self.load(scan);
                ui.ctx().request_repaint();
                return None;
            }
            left += 60.;
            if button(ui, column(header, left, 42.), "map_up", "Up").clicked() {
                trail.push(self.place());
                if start != 0 {
                    self.groups.pop();
                    self.bounds = None;
                } else {
                    self.folders.pop();
                    self.path.pop();
                    self.load(scan);
                }
                ui.ctx().request_repaint();
                return None;
            }
            left += 52.;
        }
        let right = header.right();
        // A tail can occupy less than a pixel. Keep it reachable without a second button.
        let mut zoom = if ui.is_enabled()
            && ui.input(|i| {
                !i.modifiers.command
                    && (i.key_pressed(egui::Key::Plus) || i.key_pressed(egui::Key::Equals))
            }) {
            self.tiles
                .iter()
                .find(|t| t.index == entries.len())
                .map(|t| (start + self.tiles.len() - 1, t.bytes))
        } else {
            None
        };
        let p = ui.painter();
        let path = self.path.to_string_lossy();
        let title = column(header, left, right - left - 110.);
        let caption = if start == 0 {
            path.to_string()
        } else {
            format!("Smaller items in {path}")
        };
        if text(p, title, Align2::LEFT_CENTER, caption, 15., INK) {
            ui.interact(title, ui.id().with("map_path"), Sense::hover())
                .on_hover_text(path.as_ref());
        }
        text(
            p,
            column(header, right - 106., 106.),
            Align2::RIGHT_CENTER,
            size(total),
            14.,
            MUTED,
        );
        if total == 0 {
            text(
                p,
                bounds,
                Align2::CENTER_CENTER,
                self.folder.error.as_deref().unwrap_or("No non-empty items"),
                15.,
                MUTED,
            );
            return None;
        }

        let parent = *self.folders.last().unwrap();
        let mut drill = None;
        let count = entries.len() - start - self.tiles.len() + 1;
        for (rank, tile) in self.tiles.iter().enumerate() {
            if !tile.rect.is_positive() {
                continue;
            }
            let entry = entries.get(tile.index);
            let id = ui.id().with(("map_tile", parent, start, tile.index));
            let response = ui
                .interact(tile.rect, id, Sense::click())
                .on_hover_cursor(CursorIcon::PointingHand);
            let base = if entry.is_none() {
                TRACK.r()
            } else {
                PALETTE[rank % PALETTE.len()]
            };
            let (shade, ink) = tile_colors(base, response.hovered());
            p.rect_filled(tile.rect, 0, shade);
            border(p, tile.rect, if response.has_focus() { ink } else { PANEL });
            let inner = tile.rect.shrink(6.);
            if inner.width() >= 28. && inner.height() >= 17. {
                let name = match entry {
                    Some(e) if e.folder.is_some() => format!("{}\\", e.name),
                    Some(e) => e.name.clone(),
                    None if count == 1 => "1 smaller item".to_owned(),
                    None => format!("{} smaller items", number(count as u64)),
                };
                text(
                    p,
                    band(inner, inner.top(), 17.),
                    Align2::LEFT_CENTER,
                    name,
                    14.,
                    ink,
                );
                if inner.height() >= 35. && inner.width() >= 56. {
                    text(
                        p,
                        band(inner, inner.top() + 18., 17.),
                        Align2::LEFT_CENTER,
                        size(tile.bytes),
                        13.,
                        ink,
                    );
                }
            }
            if let Some(e) = entry {
                if response.secondary_clicked() || (response.double_clicked() && e.folder.is_none())
                {
                    return Some(Action::Item {
                        parent,
                        slot: e.slot,
                        name: e.name.clone(),
                        bytes: e.bytes,
                        files: e.files,
                        intent: if response.secondary_clicked() {
                            ItemAction::Menu
                        } else {
                            ItemAction::Properties
                        },
                    });
                }
                if response.clicked() {
                    if e.folder.is_some() {
                        drill = Some(e);
                    } else {
                        response.request_focus();
                    }
                }
            } else if response.clicked() {
                zoom = Some((start + self.tiles.len() - 1, tile.bytes));
            }
            if response.hovered()
                && ui.is_enabled()
                && !response.clicked()
                && !response.secondary_clicked()
            {
                egui::show_tooltip_at_pointer(ui.ctx(), ui.layer_id(), id, |ui| {
                    if let Some(e) = entry {
                        ui.label(self.path.join(&e.name).to_string_lossy().as_ref());
                        ui.weak(if e.folder.is_some() {
                            "Click to open folder · Right-click for actions"
                        } else {
                            "Double-click for properties · Right-click for actions"
                        });
                    } else {
                        let noun = if count == 1 { "item" } else { "items" };
                        ui.label(format!("{} smaller {noun} in {path}", number(count as u64)));
                        ui.weak("Click or press + to zoom in");
                    }
                    ui.label(format!(
                        "{}  ·  {} bytes  ·  {:.2}%",
                        size(tile.bytes),
                        number(tile.bytes),
                        tile.bytes as f64 * 100. / total as f64
                    ));
                });
            }
        }
        if let Some(e) = drill {
            trail.push(self.place());
            self.path.push(&e.name);
            self.folders.push(e.folder.unwrap());
            self.load(scan);
            ui.ctx().request_repaint();
        } else if let Some(group) = zoom {
            trail.push(self.place());
            self.groups.push(group);
            self.bounds = None;
            ui.ctx().request_repaint();
        }
        None
    }
}

fn tile_colors(base: u8, hovered: bool) -> (Color32, Color32) {
    // Push inverted midtones away from gray so hovering always changes contrast.
    let shade = match (hovered, base) {
        (false, _) => base,
        (true, 128..) => (255 - base).min(32),
        (true, _) => (255 - base).max(223),
    };
    let ink = if shade < 118 { WHITE } else { Color32::BLACK };
    (Color32::from_gray(shade), ink)
}

// The scan is sorted by decreasing size. Keep a useful prefix even for a
// directory full of equal-sized files, then reinsert the tail by combined size.
fn layout(entries: &[Entry], start: usize, total: u64, bounds: Rect, tiles: &mut Vec<Tile>) {
    tiles.clear();
    if total == 0 {
        return;
    }
    let scale = bounds.area() as f64 / total as f64;
    let mut remaining = total;
    for (index, e) in entries.iter().enumerate().skip(start) {
        let small = e.bytes as f64 * scale < 600.;
        let tiny_tail = remaining as f64 * scale < 600.;
        if (index > start && tiny_tail)
            || (index + 1 < entries.len() && (tiles.len() >= 256 || (tiles.len() >= 12 && small)))
        {
            let at = tiles.partition_point(|t| t.bytes >= remaining);
            tiles.insert(
                at,
                Tile {
                    index: entries.len(),
                    bytes: remaining,
                    rect: Rect::NOTHING,
                },
            );
            break;
        }
        remaining -= e.bytes;
        tiles.push(Tile {
            index,
            bytes: e.bytes,
            rect: Rect::NOTHING,
        });
    }
    squarify(tiles, bounds, total);
}

fn squarify(mut tiles: &mut [Tile], mut bounds: Rect, mut remaining: u64) {
    while !tiles.is_empty() {
        let vertical = bounds.width() >= bounds.height();
        let short = bounds.width().min(bounds.height()) as f64;
        let long = bounds.width().max(bounds.height()) as f64;
        // Short side squared in byte units. Only the largest and smallest
        // tile can determine a strip's worst aspect ratio.
        let side = short / long * remaining as f64;
        let mut worst = f64::INFINITY;
        let mut sum = 0;
        let mut n = 0;
        for tile in tiles.iter() {
            let next = sum + tile.bytes;
            let ratio = (next as f64).powi(2) / side;
            let score = (tiles[0].bytes as f64 / ratio).max(ratio / tile.bytes as f64);
            if score > worst {
                break;
            }
            worst = score;
            sum = next;
            n += 1;
        }
        let (strip, rest) = tiles.split_at_mut(n);
        let axis = usize::from(!vertical);
        let cross = 1 - axis;
        let edge = if rest.is_empty() {
            bounds.max[axis]
        } else {
            (bounds.min[axis] as f64 + long * sum as f64 / remaining as f64) as f32
        };
        let mut cursor = bounds.min;
        let mut offset = 0;
        for tile in strip {
            offset += tile.bytes;
            let mut end = bounds.max;
            end[axis] = edge;
            if offset != sum {
                end[cross] = (bounds.min[cross] as f64 + short * offset as f64 / sum as f64) as f32;
            }
            tile.rect = Rect::from_min_max(cursor, end);
            cursor[cross] = end[cross];
        }
        bounds.min[axis] = edge;
        remaining -= sum;
        tiles = rest;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(bytes: u64) -> Entry {
        Entry {
            bytes,
            name: String::new(),
            slot: 0,
            folder: None,
            files: None,
        }
    }

    #[test]
    fn hover_reverses_light_and_dark_tiles_including_grouped_items() {
        for base in PALETTE.into_iter().chain([TRACK.r(), 255]) {
            let (fill, ink) = tile_colors(base, true);
            assert_ne!(base >= 128, fill.r() >= 128);
            assert!(base.abs_diff(fill.r()) >= 95);
            assert!(ink.r().abs_diff(fill.r()) >= 220);
        }
    }

    #[test]
    fn portrait_and_landscape_preserve_area_without_overlap() {
        let entries = [50, 21, 14, 8, 6, 1].map(entry);
        for dimensions in [vec2(220., 785.), vec2(785., 220.)] {
            let bounds = Rect::from_min_size(pos2(20., 75.), dimensions);
            let mut tiles = vec![];
            layout(&entries, 0, 100, bounds, &mut tiles);
            for (i, t) in tiles.iter().enumerate() {
                assert!(
                    (t.rect.area() / bounds.area() - entries[i].bytes as f32 / 100.).abs() < 1e-5
                );
                assert!(bounds.contains_rect(t.rect));
                assert!(
                    tiles[..i]
                        .iter()
                        .all(|other| !t.rect.intersect(other.rect).is_positive())
                );
            }
        }
    }

    #[test]
    fn subpixel_tail_can_be_zoomed_without_inflating_it() {
        let entries = [u64::MAX - 3, 2, 1].map(entry);
        let bounds = Rect::from_min_size(Pos2::ZERO, vec2(585., 240.));
        let mut tiles = vec![];
        layout(&entries, 0, u64::MAX, bounds, &mut tiles);
        assert_eq!(tiles[0].rect, bounds);
        assert_eq!(tiles[1].index, entries.len());
        assert_eq!(tiles[1].bytes, 3);
        layout(&entries, 1, 3, bounds, &mut tiles);
        assert_eq!(tiles[1].index, 2);
        assert!((tiles[1].rect.area() - bounds.area() / 3.).abs() < 0.1);
    }

    #[test]
    fn zooming_a_large_tail_preserves_slots_and_reaches_the_last_file() {
        let entries: Vec<_> = (0..500).map(|_| entry(1)).collect();
        let bounds = Rect::from_min_size(Pos2::ZERO, vec2(585., 240.));
        let mut tiles = vec![];
        let mut start = 0;
        loop {
            layout(&entries, start, (500 - start) as u64, bounds, &mut tiles);
            assert_eq!(
                tiles.iter().map(|t| t.bytes).sum::<u64>(),
                (500 - start) as u64
            );
            for tile in tiles.iter().filter(|t| t.index < entries.len()) {
                assert_eq!(tile.index, start);
                start += 1;
            }
            if start == 500 {
                break;
            }
            assert!(tiles.len() > 1);
            assert_eq!(tiles[0].bytes, (500 - start) as u64);
        }
        layout(&[], 0, 0, bounds, &mut tiles);
        assert!(tiles.is_empty());
    }
}
