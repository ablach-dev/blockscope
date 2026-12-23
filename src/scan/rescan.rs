use super::*;

impl Progress {
    // The caller serializes mutations and starts a new UI session on success:
    // slots inside the replacement branch belong only to that new session.
    pub(crate) fn rescan_folder(
        &self,
        root: &Path,
        parent: usize,
        slot: usize,
        cancel: &Progress,
    ) -> io::Result<()> {
        let target = {
            let idx = self.index.lock().unwrap();
            if self.stop.load(Relaxed) || idx.folders.first().and_then(|f| f.finished).is_none() {
                return Err(io::Error::other("Wait for the scan to finish."));
            }
            idx.folders
                .get(parent)
                .and_then(|f| f.entries.get(slot))
                .and_then(Option::as_ref)
                .and_then(Entry::folder)
                .ok_or_else(|| io::Error::other("Folder unavailable. Refresh the scan."))?
        };
        if !cancel.index.lock().unwrap().folders.is_empty() {
            return Err(io::Error::other("Rescan requires a fresh scan."));
        }
        let check_cancel = || {
            if cancel.stop.load(Relaxed) {
                Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "Rescan cancelled.",
                ))
            } else {
                Ok(())
            }
        };
        check_cancel()?;
        let resolve = || {
            self.resolve(root, parent, slot, false)
                .map_err(io::Error::other)
        };
        let path = resolve()?;
        cancel.walk(&path)?;
        check_cancel()?;
        if resolve()? != path {
            return Err(io::Error::other("Folder changed during rescan."));
        }
        self.refresh_capacity(root);
        let mut fresh = cancel.index.lock().unwrap();
        let mut idx = self.index.lock().unwrap();
        let replaced = idx.replaced_folders(target);
        check_cancel()?;
        idx.replace_branch(target, &path, &replaced, std::mem::take(&mut *fresh));
        Ok(())
    }
}

impl Index {
    // A recycled directory loses its incoming entry but retains its parent link.
    // Follow those links too, or a later reuse of its parent could resurrect hits.
    // Memoize chains because IDs need not be in DFS order after a replacement.
    fn replaced_folders(&self, target: usize) -> Vec<Option<bool>> {
        let mut replaced = vec![None; self.folders.len()];
        replaced[0] = Some(false);
        replaced[target] = Some(true);
        for id in 1..self.folders.len() {
            let mut ancestor = id;
            while replaced[ancestor].is_none() {
                let Some((parent, _)) = self.folders[ancestor].parent else {
                    // Vacant IDs left by a previous, smaller replacement.
                    replaced[ancestor] = Some(true);
                    break;
                };
                ancestor = parent;
            }
            let mut current = id;
            while current != ancestor {
                replaced[current] = replaced[ancestor];
                current = self.folders[current].parent.unwrap().0;
            }
        }
        replaced
    }

    fn replace_branch(
        &mut self,
        target: usize,
        path: &Path,
        replaced: &[Option<bool>],
        mut fresh: Index,
    ) {
        let old = self.folders[target].finished.unwrap();
        let parent = self.folders[target].parent;
        let mut next = parent;
        while let Some((id, _)) = next {
            let folder = &mut self.folders[id];
            let mut total = folder.finished.unwrap().since(old);
            total.bytes += fresh.totals.bytes;
            total.files += fresh.totals.files;
            total.dirs += fresh.totals.dirs;
            folder.finished = Some(total);
            folder.revision += 1;
            next = folder.parent;
        }
        self.totals = self.folders[0].finished.unwrap();
        self.storage = None;

        let mut ids = Vec::with_capacity(fresh.folders.len());
        ids.push(target);
        for (id, &removed) in replaced.iter().enumerate() {
            if removed != Some(true) || id == target {
                continue;
            }
            if ids.len() < fresh.folders.len() {
                ids.push(id);
            } else {
                self.folders[id] = Folder {
                    parent: None,
                    entries: Vec::new(),
                    revision: 0,
                    start: Totals::default(),
                    finished: Some(Totals::default()),
                };
            }
        }
        let extra = fresh.folders.len() - ids.len();
        ids.extend(self.folders.len()..self.folders.len() + extra);
        self.large.retain(|&(id, _)| replaced[id] == Some(false));
        self.large
            .extend(fresh.large.into_iter().map(|(id, slot)| (ids[id], slot)));

        self.skipped_by_folder.retain(|&(id, reason), count| {
            if replaced[id] == Some(true) {
                self.skipped.0.get_mut(&reason).unwrap().count -= *count;
                false
            } else {
                true
            }
        });
        let path = path.to_string_lossy();
        self.skipped.0.retain(|_, group| {
            group
                .samples
                .retain(|sample| !Path::new(&*sample.path).starts_with(path.as_ref()));
            group.count != 0
        });
        for ((id, reason), count) in fresh.skipped_by_folder {
            self.skipped_by_folder.insert((ids[id], reason), count);
        }
        for (reason, group) in fresh.skipped.0 {
            let current = self.skipped.0.entry(reason).or_default();
            current.count += group.count;
            let room = skipped::LIMIT - current.samples.len();
            current.samples.extend(group.samples.into_iter().take(room));
        }

        // Rewrite just the two ends of each directory edge, not every file.
        for (local, &id) in ids.iter().enumerate().skip(1) {
            let (p, slot) = fresh.folders[local].parent.unwrap();
            fresh.folders[p].entries[slot].as_mut().unwrap().kind = Kind::Directory(id);
            fresh.folders[local].parent = Some((ids[p], slot));
        }
        fresh.folders[0].parent = parent;
        for (id, mut folder) in ids.into_iter().zip(fresh.folders) {
            if let Some(previous) = self.folders.get_mut(id) {
                folder.revision = previous.revision + 1;
                *previous = folder;
            } else {
                self.folders.push(folder);
            }
        }
        while self.folders.last().unwrap().parent.is_none() {
            self.folders.pop();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn directory(p: &Progress, parent: usize, name: &str) -> (usize, usize) {
        let idx = p.index.lock().unwrap();
        idx.folders[parent]
            .entries
            .iter()
            .enumerate()
            .find_map(|(slot, entry)| {
                let entry = entry.as_ref()?;
                (entry.name.as_ref() == name).then(|| (slot, entry.folder().unwrap()))
            })
            .unwrap()
    }

    #[test]
    fn rescans_only_the_branch_and_reuses_detached_folders() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let branch = root.join("outer/branch");
        let sibling = root.join("outer/branch2");
        fs::create_dir_all(branch.join("old")).unwrap();
        fs::create_dir_all(&sibling).unwrap();
        fs::write(sibling.join("keep"), b"keep").unwrap();
        fs::File::create(branch.join("old/file"))
            .unwrap()
            .set_len(MIB)
            .unwrap();
        let p = Progress::default();
        p.walk(root).unwrap();
        let (_, outer) = directory(&p, 0, "outer");
        let (slot, target) = directory(&p, outer, "branch");
        let keep = directory(&p, outer, "branch2");
        let (old_slot, old) = directory(&p, target, "old");
        p.skip(old, Reason::ReadError, true, || branch.join("old"));
        p.skip(keep.1, Reason::ReadError, true, || sibling.clone());
        p.remove(target, old_slot);
        fs::remove_dir_all(branch.join("old")).unwrap();
        fs::write(sibling.join("unscanned"), b"extra").unwrap();
        for _ in 0..2 {
            fs::create_dir_all(branch.join("new/nested")).unwrap();
            let big = branch.join("new/nested/big");
            fs::File::create(&big).unwrap().set_len(MIB + 7).unwrap();
            p.rescan_folder(root, outer, slot, &Progress::default())
                .unwrap();
            assert_eq!(directory(&p, outer, "branch"), (slot, target));
            assert_eq!(directory(&p, outer, "branch2"), keep);
            assert_eq!(p.target(root, keep.1, 0).unwrap(), sibling.join("keep"));
            let snap = p.snapshot(0, false, 0, 1);
            assert_eq!(snap["bytes"], MIB + 11);
            assert_eq!(snap["dirs"], 5);
            assert_eq!(snap["files"], 2);
            let hits = p.candidates(root, &mut 0, std::time::SystemTime::now());
            assert_eq!(hits.len(), 1);
            assert_eq!(hits[0].path, big);
            let skipped = p.skipped();
            assert_eq!(skipped.total(), 1);
            let samples = &skipped.0[&Reason::ReadError].samples;
            assert_eq!(samples.len(), 1);
            assert_eq!(Path::new(&*samples[0].path), sibling);
            assert_eq!(p.index.lock().unwrap().folders.len(), 6);

            fs::remove_dir_all(branch.join("new")).unwrap();
            p.rescan_folder(root, outer, slot, &Progress::default())
                .unwrap();
            assert_eq!(p.snapshot(outer, false, 0, 1)["bytes"], 4);
            assert_eq!(p.snapshot(target, false, 0, 1)["files"], 0);
            assert!(p.index.lock().unwrap().large.is_empty());
        }
        assert_eq!(p.snapshot(0, false, 0, 1)["revision"], 5);
        assert_eq!(p.snapshot(keep.1, false, 0, 1)["revision"], 0);
    }

    #[test]
    fn cancellation_and_replaced_directory_leave_snapshot_intact() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let dir = root.join("branch");
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("file"), b"original").unwrap();
        let p = Progress::default();
        p.walk(root).unwrap();
        let before = p.snapshot(0, false, 0, 1);
        fs::remove_file(dir.join("file")).unwrap();
        let cancel = Progress::default();
        cancel.stop.store(true, Relaxed);
        let err = p.rescan_folder(root, 0, 0, &cancel).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::Interrupted);
        assert_eq!(p.snapshot(0, false, 0, 1), before);
        fs::remove_dir(&dir).unwrap();
        fs::write(&dir, b"replacement").unwrap();
        assert!(p.rescan_folder(root, 0, 0, &Progress::default()).is_err());
        assert_eq!(p.snapshot(0, false, 0, 1), before);
    }
}
