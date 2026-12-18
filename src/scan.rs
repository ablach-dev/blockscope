use serde_json::{Value, json};
use std::{
    fs, io,
    os::windows::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
};

#[derive(Default)]
pub struct Progress {
    pub stop: AtomicBool,
    index: Mutex<Index>,
}

#[derive(Default)]
struct Index {
    folders: Vec<Folder>,
    totals: Totals,
    skipped: usize,
}

#[derive(Default, Clone, Copy)]
struct Totals {
    bytes: u64,
    files: usize,
    dirs: usize,
}
impl Totals {
    fn since(self, start: Self) -> Self {
        Self {
            bytes: self.bytes - start.bytes,
            files: self.files - start.files,
            dirs: self.dirs - start.dirs,
        }
    }
}
struct Entry {
    name: Box<str>,
    size: u64,
    created: u64,
    folder: Option<usize>,
}
struct Folder {
    parent: Option<(usize, usize)>,
    entries: Vec<Entry>,
    start: Totals,
    finished: Option<Totals>,
}
impl Folder {
    fn totals(&self, now: Totals) -> Totals {
        self.finished.unwrap_or_else(|| now.since(self.start))
    }
}

impl Progress {
    pub fn walk(&self, path: &Path) -> io::Result<()> {
        self.index.lock().unwrap().folders.push(Folder {
            parent: None,
            entries: vec![],
            start: Totals::default(),
            finished: None,
        });
        self.visit(fs::read_dir(path)?, 0);
        Ok(())
    }
    // Depth-first traversal keeps each active subtree contiguous in the running totals.
    fn visit(&self, children: fs::ReadDir, id: usize) {
        for item in children {
            if self.stop.load(Relaxed) {
                return;
            }
            let Ok((entry, meta)) = item.and_then(|e| e.metadata().map(|m| (e, m))) else {
                self.index.lock().unwrap().skipped += 1;
                continue;
            };
            let Ok(name) = entry.file_name().into_string() else {
                self.index.lock().unwrap().skipped += 1;
                continue;
            };
            if meta.file_attributes() & 0x400 != 0 {
                self.index.lock().unwrap().skipped += 1;
                continue;
            }
            let children = if meta.is_dir() {
                let Ok(items) = fs::read_dir(entry.path()) else {
                    self.index.lock().unwrap().skipped += 1;
                    continue;
                };
                Some(items)
            } else {
                None
            };
            let mut idx = self.index.lock().unwrap();
            let child = if children.is_some() {
                idx.totals.dirs += 1;
                let start = idx.totals;
                let parent = Some((id, idx.folders[id].entries.len()));
                idx.folders.push(Folder {
                    parent,
                    entries: vec![],
                    start,
                    finished: None,
                });
                Some(idx.folders.len() - 1)
            } else {
                idx.totals.files += 1;
                idx.totals.bytes += meta.len();
                None
            };
            // Never reorder this vector: its indices identify entries across refreshes.
            idx.folders[id].entries.push(Entry {
                name: name.into(),
                size: meta.len(),
                created: meta.creation_time(),
                folder: child,
            });
            drop(idx);
            if let (Some(items), Some(n)) = (children, child) {
                self.visit(items, n)
            }
        }
        let mut idx = self.index.lock().unwrap();
        let totals = idx.totals.since(idx.folders[id].start);
        idx.folders[id].finished = Some(totals);
    }
    pub fn snapshot(&self, id: usize, live: bool, ms: u128, session: u64) -> Value {
        let idx = self.index.lock().unwrap();
        let mut totals = Totals::default();
        let mut rows = vec![];
        if let Some(folder) = idx.folders.get(id) {
            totals = folder.totals(idx.totals);
            rows.reserve(folder.entries.len());
            for (slot, e) in folder.entries.iter().enumerate() {
                let totals = e.folder.map(|n| idx.folders[n].totals(idx.totals));
                rows.push(json!([
                    e.name,
                    totals.map_or(e.size, |t| t.bytes),
                    e.folder,
                    null,
                    slot,
                    totals.map(|t| t.files)
                ]));
            }
        } else if id != 0 {
            return json!({"error":"Folder unavailable. Refresh the scan."});
        }
        let skipped = idx.skipped;
        drop(idx);
        rows.sort_unstable_by_key(|r| std::cmp::Reverse(r[1].as_u64()));
        json!({"session":session,"live":live,"rows":rows,"bytes":totals.bytes,"files":totals.files,"dirs":totals.dirs,"ms":ms,"skipped":skipped})
    }
    // Resolve only indexed entries, never a path supplied by the webview.
    pub fn target(&self, root: &Path, mut folder: usize, slot: usize) -> Result<PathBuf, String> {
        let idx = self.index.lock().unwrap();
        let mut parts = vec![];
        let mut next = slot;
        loop {
            let dir = idx.folders.get(folder).ok_or("Unknown folder")?;
            let e = dir.entries.get(next).ok_or("Unknown item")?;
            parts.push((e.name.clone(), e.created, e.folder.is_some()));
            let Some(parent) = dir.parent else { break };
            (folder, next) = parent;
        }
        drop(idx);
        let mut path = root.to_owned();
        for (name, created, is_dir) in parts.into_iter().rev() {
            path.push(&*name);
            let meta = fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
            if meta.file_attributes() & 0x400 != 0
                || meta.creation_time() != created
                || meta.is_dir() != is_dir
            {
                return Err("Item changed since the scan. Refresh before trying again.".into());
            }
        }
        Ok(path)
    }
}
