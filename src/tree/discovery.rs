use super::*;
use egui::{Key, PointerButton};

pub(super) enum Place {
    Tab(View),
    Map(treemap::Location),
    Types(Option<Box<str>>),
    Search,
    Cleanup,
}

#[derive(Default)]
pub(super) struct Trail {
    back: std::collections::VecDeque<Place>,
    forward: Vec<Place>,
}

impl Trail {
    pub(super) fn push(&mut self, place: Place) {
        self.forward.clear();
        if self.back.len() == 64 {
            self.back.pop_front();
        }
        self.back.push_back(place);
    }
}

impl Tree {
    pub(crate) fn in_tree(&self) -> bool {
        !self.searching && !self.cleanup.active && self.view == View::Tree
    }

    pub(crate) fn skipped_label(&self) -> Option<String> {
        let count = self.stat("skipped");
        (count > 0 && (self.view != View::History || self.searching))
            .then(|| format!("{} skipped", number(count)))
    }

    fn place(&self) -> Place {
        if self.cleanup.active {
            return Place::Cleanup;
        }
        if self.searching {
            return Place::Search;
        }
        match self.view {
            View::Treemap => self.treemap.place(),
            View::Types => self.analysis.place(),
            view => Place::Tab(view),
        }
    }

    pub(super) fn remember(&mut self) {
        self.trail.push(self.place());
    }

    pub(super) fn start_search(&mut self) {
        if !self.searching {
            self.remember();
            self.cleanup.active = false;
            self.searching = true;
        }
        self.search.focus();
    }

    pub(super) fn navigate_input(&mut self, ui: &Ui, scan: &mut Scan) {
        let (back, forward, search) = ui.input(|i| {
            (
                i.modifiers.alt && i.key_pressed(Key::ArrowLeft)
                    || i.pointer.button_pressed(PointerButton::Extra1),
                i.modifiers.alt && i.key_pressed(Key::ArrowRight)
                    || i.pointer.button_pressed(PointerButton::Extra2),
                i.modifiers.command && i.modifiers.shift && i.key_pressed(Key::F),
            )
        });
        if search {
            self.start_search();
        } else if back || forward {
            self.travel(scan, forward);
        } else {
            return;
        }
        ui.ctx().request_repaint();
    }

    pub(crate) fn travel(&mut self, scan: &mut Scan, forward: bool) {
        let next = if forward {
            let Some(next) = self.trail.forward.pop() else {
                return;
            };
            self.trail.back.push_back(self.place());
            next
        } else if let Some(next) = self.trail.back.pop_back() {
            self.trail.forward.push(self.place());
            next
        } else if self.searching || self.cleanup.active {
            Place::Tab(View::Tree)
        } else {
            return;
        };
        self.searching = matches!(next, Place::Search);
        self.cleanup.active = matches!(next, Place::Cleanup);
        self.view = match next {
            Place::Tab(view) => view,
            Place::Types(ext) => {
                self.analysis.restore(ext, scan);
                View::Types
            }
            Place::Map(location) => {
                self.treemap.restore(location);
                View::Treemap
            }
            Place::Cleanup => {
                self.cleanup.sync(scan);
                View::Tree
            }
            Place::Search => {
                self.search.focus();
                View::Tree
            }
        };
    }

    pub(crate) fn reveal(
        &mut self,
        scan: &mut Scan,
        parent: usize,
        slot: usize,
    ) -> Result<(), String> {
        let missing = "Item is no longer in this scan.";
        let chain = scan.progress.ancestry(parent, slot).ok_or(missing)?;
        self.filter.clear();
        // A live search can be ahead of the last displayed tree snapshot.
        self.refresh(scan);
        for (dir, entry) in chain {
            let folder = self
                .folders
                .entry(dir)
                .or_insert_with(|| Folder::read(&mut scan.view(dir), self.sort, ""));
            let position = (0..folder.len())
                .position(|i| folder.entries[folder.index(i)].slot == entry)
                .ok_or(missing)?;
            let limit = self.open.entry(dir).or_default();
            *limit = (*limit).max((position + 1).div_ceil(PAGE) * PAGE);
        }
        self.rebuild(scan);
        let n = self
            .lines
            .iter()
            .position(|line| row_key(line, &self.folders) == Some((parent, slot)))
            .ok_or(missing)?;
        self.remember();
        self.cleanup.active = false;
        self.searching = false;
        self.view = View::Tree;
        self.select_row(n, false, false);
        self.center = Some(n);
        Ok(())
    }

    pub(super) fn collapse(&mut self, scan: &mut Scan) {
        self.restore = None;
        self.open.retain(|&id, _| id == 0);
        self.folders.retain(|&id, _| id == 0);
        self.current = None;
        self.offset = Some(0.);
        self.rebuild(scan);
    }

    pub(crate) fn change_sizes(&mut self) {
        self.updated = None;
        self.analysis = Default::default();
        self.treemap.dirty = true;
        self.search.invalidate();
        self.offset = Some(self.scroll);
    }

    pub(crate) fn after_rescan(&mut self, key: (usize, usize)) {
        // Read only the cached, pre-merge rows here. Slots under the refreshed
        // directory can already refer to unrelated files in the new index.
        let mut next = self.for_rescan(None);
        next.history = std::mem::take(&mut self.history);
        next.recorded = true;
        next.cleanup = std::mem::take(&mut self.cleanup);
        next.cleanup.clear_results();
        next.search = std::mem::take(&mut self.search);
        next.search.invalidate();
        let mut depth = None;
        for line in &self.lines {
            if depth.is_some_and(|d| line.depth > d) {
                continue;
            }
            depth = None;
            let Some(k) = row_key(line, &self.folders) else {
                continue;
            };
            if k == key {
                depth = Some(line.depth);
            }
            if self.selected.contains(&k) {
                next.selected.insert(k);
            }
        }
        next.current = self.current.filter(|k| next.selected.contains(k));
        next.anchor = self.anchor.filter(|k| next.selected.contains(k));
        *self = next;
    }

    pub(crate) fn for_rescan(&mut self, rename: Option<((usize, usize), String)>) -> Self {
        let mut next = Self::from_preferences(&self.preferences());
        next.filter = std::mem::take(&mut self.filter);
        next.view = self.view;
        next.restore = self.restore.take().or_else(|| {
            let mut restore = Restore {
                scroll: self.scroll,
                root: self.open.get(&0).copied().unwrap_or(PAGE),
                branches: Vec::new(),
            };
            for line in &self.lines {
                let Row::Item(i) = line.row else { continue };
                let entry = &self.folders[&line.parent].entries[i];
                let Some(id) = entry.folder else { continue };
                let Some(&limit) = self.open.get(&id) else {
                    continue;
                };
                let name = rename
                    .as_ref()
                    .filter(|(key, _)| *key == (line.parent, entry.slot))
                    .map_or(&entry.name, |(_, name)| name);
                restore.branches.push((line.depth, name.clone(), limit));
            }
            Some(restore)
        });
        next
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn completed(path: &std::path::Path) -> Scan {
        let mut scan = Scan::new(path.to_owned(), 1);
        scan.worker.take().unwrap().join().unwrap().unwrap();
        scan
    }

    #[test]
    fn reveal_crosses_pages_and_rescan_tracks_names_not_slots() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("nested").join("deep");
        std::fs::create_dir_all(&dir).unwrap();
        for n in 0..PAGE {
            std::fs::write(dir.join(n.to_string()), b"x").unwrap();
        }
        std::fs::write(dir.join("target"), b"").unwrap();
        let mut scan = completed(tmp.path());
        let mut tree = Tree {
            filter: "unrelated".into(),
            ..Default::default()
        };
        tree.refresh(&mut scan);
        tree.start_search();
        let mut hits = crate::scan::search::Matches::new("target").unwrap();
        while !hits.poll(&scan.progress) {}
        let hit = hits.hit(&scan.progress, tmp.path(), 0).unwrap();
        tree.reveal(&mut scan, hit.parent, hit.slot).unwrap();
        assert_eq!(tree.center, Some(PAGE + 2));
        assert_eq!(tree.targets(&scan)[0].path, dir.join("target"));
        tree.travel(&mut scan, false);
        assert!(tree.searching);
        tree.travel(&mut scan, true);
        assert!(tree.in_tree());
        tree.scroll = 720.;
        let mut next = tree.for_rescan(None);
        std::fs::create_dir(tmp.path().join("aaa")).unwrap();
        let mut scan = completed(tmp.path());
        next.refresh(&mut scan);
        assert_eq!(next.offset, Some(720.));
        assert!(next.selected.is_empty());
        assert!(next.lines.iter().any(|line| matches!(line.row,Row::Item(i) if next.folders[&line.parent].entries[i].name=="target")));
        next.collapse(&mut scan);
        assert_eq!(next.lines.len(), 2);
        assert_eq!(next.offset, Some(0.));
    }

    #[test]
    fn folder_refresh_preserves_outside_selection_but_not_reused_child_slots() {
        let root = tempfile::tempdir().unwrap();
        let sub = root.path().join("dir");
        std::fs::create_dir(&sub).unwrap();
        std::fs::write(sub.join("before"), b"before").unwrap();
        std::fs::write(root.path().join("peer"), b"a").unwrap();
        let mut scan = completed(root.path());
        let mut tree = Tree::default();
        tree.refresh(&mut scan);
        let dir = &tree.folders[&0].entries[0];
        let key = (0, dir.slot);
        tree.open.insert(dir.folder.unwrap(), PAGE);
        tree.rebuild(&mut scan);
        tree.select_row(1, false, false);
        tree.select_row(2, true, false);
        std::fs::remove_file(sub.join("before")).unwrap();
        std::fs::write(sub.join("after"), b"after").unwrap();
        scan.progress
            .rescan_folder(root.path(), 0, key.1, &Default::default())
            .unwrap();
        tree.after_rescan(key);
        tree.refresh(&mut scan);
        assert_eq!(tree.lines.len(), 3);
        assert_eq!(tree.stat("bytes"), 6);
        assert_eq!(tree.targets(&scan).len(), 1);
        assert_eq!(tree.targets(&scan)[0].path, root.path().join("peer"));
        assert!(tree.recorded);
    }

    #[test]
    fn navigating_elsewhere_discards_forward_branch() {
        let tmp = tempfile::tempdir().unwrap();
        let mut scan = completed(tmp.path());
        let mut tree = Tree::default();
        tree.start_search();
        tree.travel(&mut scan, false);
        tree.remember();
        tree.view = View::Largest;
        tree.travel(&mut scan, true);
        assert!(!tree.searching && tree.view == View::Largest);
        tree.travel(&mut scan, false);
        assert!(tree.in_tree());
    }
}

// Scanner IDs are local to one walk. Reconnect only matching folder names under
// the same parent. Never restore deletion selections across a filesystem change.
pub(super) struct Restore {
    scroll: f32,
    root: usize,
    branches: Vec<(usize, String, usize)>,
}

impl Restore {
    pub(super) fn apply(self, tree: &mut Tree, scan: &mut Scan) {
        tree.open.insert(0, self.root);
        tree.offset = Some(self.scroll);
        let mut parents = vec![0];
        for (depth, name, limit) in self.branches {
            parents.truncate(depth + 1);
            let Some(&parent) = parents.get(depth) else {
                continue;
            };
            let folder = tree
                .folders
                .entry(parent)
                .or_insert_with(|| Folder::read(&mut scan.view(parent), tree.sort, ""));
            if let Some((position, id)) = (0..folder.len()).find_map(|i| {
                let entry = &folder.entries[folder.index(i)];
                (entry.name == name).then_some((i, entry.folder?))
            }) {
                let end = tree.open.get_mut(&parent).unwrap();
                *end = (*end).max((position + 1).div_ceil(PAGE) * PAGE);
                tree.open.insert(id, limit);
                parents.push(id);
            }
        }
    }
}
