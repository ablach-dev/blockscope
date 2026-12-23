pub(crate) mod cloud;
mod rescan;
pub(crate) mod search;
pub(crate) mod skipped;
pub(super) mod stats;
mod storage;

use serde_json::{Value, json};
use skipped::Reason;
use std::{
    fs, io,
    os::windows::{ffi::OsStrExt, fs::MetadataExt},
    path::{Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
};

#[derive(Default)]
pub struct Progress {
    pub stop: AtomicBool,
    capacity: Mutex<Option<Capacity>>,
    index: Mutex<Index>,
}

#[derive(Clone, Copy)]
pub(crate) struct Capacity {
    pub free: u64,
    pub total: u64,
}

fn volume_root(path: &Path) -> bool {
    use std::path::{Component, Prefix};
    path.is_absolute()
        && path.parent().is_none()
        && matches!(path.components().next(),Some(Component::Prefix(prefix)) if matches!(prefix.kind(),
            Prefix::Disk(_) | Prefix::VerbatimDisk(_) | Prefix::UNC(..) | Prefix::VerbatimUNC(..)))
}

impl Capacity {
    fn read(root: &Path) -> Option<Self> {
        if !volume_root(root) {
            return None;
        }
        let mut name: Vec<u16> = root.as_os_str().encode_wide().collect();
        // Windows requires a trailing backslash on a UNC share.
        if !name.ends_with(&[u16::from(b'\\')]) {
            name.push(u16::from(b'\\'));
        }
        name.push(0);
        let (mut free, mut total) = (0, 0);
        // Use both caller-specific values so quotas don't mix volume and user totals.
        let ok = unsafe {
            windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(
                name.as_ptr(),
                &mut free,
                &mut total,
                std::ptr::null_mut(),
            )
        };
        (ok != 0 && total > 0 && free <= total).then_some(Self { free, total })
    }

    pub fn low(self) -> bool {
        self.free < self.total.div_ceil(10)
    }
}

#[derive(Default)]
struct Index {
    storage: Option<storage::Storage>,
    skipped_by_folder: std::collections::BTreeMap<(usize, Reason), usize>,
    folders: Vec<Folder>,
    // Stable slots allow cleanup to poll just the newly discovered large files.
    large: Vec<(usize, usize)>,
    totals: Totals,
    skipped: skipped::Counts,
    // Only one DFS branch is active. Ignore its outstanding reads if it was recycled.
    pruning: Option<usize>,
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
    kind: Kind,
}
// A file never needs a folder id. Reuse that space for its timestamp instead
// of keeping a second hash index keyed by (parent, slot).
#[derive(Clone, Copy)]
enum Kind {
    Directory(usize),
    File { modified: u64 },
}
impl Entry {
    fn folder(&self) -> Option<usize> {
        match self.kind {
            Kind::Directory(id) => Some(id),
            Kind::File { .. } => None,
        }
    }
}
struct Folder {
    parent: Option<(usize, usize)>,
    entries: Vec<Option<Entry>>,
    revision: usize,
    start: Totals,
    finished: Option<Totals>,
}
impl Folder {
    fn totals(&self, now: Totals) -> Totals {
        self.finished.unwrap_or_else(|| now.since(self.start))
    }
}

pub(super) const MIB: u64 = 1024 * 1024;
const FILETIME_EPOCH: u64 = 116444736000000000;
const TICKS_PER_DAY: u64 = 864000000000;

#[derive(Clone)]
pub(super) struct Candidate {
    pub parent: usize,
    pub slot: usize,
    pub path: PathBuf,
    pub bytes: u64,
    pub days: u64,
}

impl Progress {
    pub fn refresh_capacity(&self, root: &Path) {
        let capacity = Capacity::read(root);
        *self.capacity.lock().unwrap() = capacity;
    }

    pub fn capacity(&self) -> Option<Capacity> {
        *self.capacity.lock().unwrap()
    }

    pub fn walk(&self, path: &Path) -> io::Result<()> {
        if cloud::placeholder(fs::symlink_metadata(path)?.file_attributes()) {
            return Err(io::Error::other("Choose a folder available offline."));
        }
        self.refresh_capacity(path);
        self.index.lock().unwrap().folders.push(Folder {
            parent: None,
            revision: 0,
            entries: vec![],
            start: Totals::default(),
            finished: None,
        });
        self.visit(fs::read_dir(path)?, 0, path);
        Ok(())
    }
    // Depth-first traversal keeps each active subtree contiguous in the running totals.
    fn visit(&self, children: fs::ReadDir, id: usize, folder: &Path) {
        for item in children {
            if self.stop.load(Relaxed) {
                return;
            }
            let entry = match item {
                Ok(entry) => entry,
                Err(error) => {
                    // Enumeration failed before Windows provided an entry name.
                    self.skip(id, error.kind().into(), true, || folder.to_owned());
                    continue;
                }
            };
            let meta = match entry.metadata() {
                Ok(meta) => meta,
                Err(error) => {
                    self.skip(id, error.kind().into(), false, || entry.path());
                    continue;
                }
            };
            let Ok(name) = entry.file_name().into_string() else {
                self.skip(id, Reason::InvalidName, false, || entry.path());
                continue;
            };
            if cloud::placeholder(meta.file_attributes()) {
                self.skip(id, Reason::Cloud, false, || entry.path());
                continue;
            }
            if meta.file_attributes() & 0x400 != 0 {
                self.skip(id, Reason::ReparsePoint, false, || entry.path());
                continue;
            }
            let children = if meta.is_dir() {
                let path = entry.path();
                match fs::read_dir(&path) {
                    Ok(items) => Some((items, path)),
                    Err(error) => {
                        self.skip(id, error.kind().into(), false, || path);
                        continue;
                    }
                }
            } else {
                None
            };
            let mut idx = self.index.lock().unwrap();
            if idx.pruning.is_some() {
                return;
            }
            let kind = if children.is_some() {
                idx.totals.dirs += 1;
                let start = idx.totals;
                let parent = Some((id, idx.folders[id].entries.len()));
                idx.folders.push(Folder {
                    parent,
                    revision: 0,
                    entries: vec![],
                    start,
                    finished: None,
                });
                Kind::Directory(idx.folders.len() - 1)
            } else {
                idx.totals.files += 1;
                idx.totals.bytes += meta.len();
                let modified = meta.last_write_time();
                if meta.len() >= MIB && modified != 0 {
                    let slot = idx.folders[id].entries.len();
                    idx.large.push((id, slot));
                }
                Kind::File { modified }
            };
            // Never reorder this vector: its indices identify entries across refreshes.
            idx.folders[id].entries.push(Some(Entry {
                name: name.into(),
                size: meta.len(),
                created: meta.creation_time(),
                kind,
            }));
            drop(idx);
            if let (Some((items, path)), Kind::Directory(n)) = (children, kind) {
                self.visit(items, n, &path);
                let mut idx = self.index.lock().unwrap();
                if idx.pruning == Some(n) {
                    idx.pruning = None;
                } else if idx.pruning.is_some() {
                    return;
                }
            }
        }
        let mut idx = self.index.lock().unwrap();
        let totals = idx.totals.since(idx.folders[id].start);
        idx.folders[id].finished = Some(totals);
    }
    // Remove only after the shell confirms success. Never shift slots or rewind the
    // global counters: an unrelated, still-running subtree may depend on them.
    pub fn remove(&self, mut parent: usize, slot: usize) {
        let mut idx = self.index.lock().unwrap();
        idx.storage = None;
        let entry = idx.folders[parent].entries[slot]
            .take()
            .expect("validated recycle target");
        let delta = if let Some(id) = entry.folder() {
            let mut totals = idx.folders[id].totals(idx.totals);
            if idx.folders[id].finished.is_none() {
                idx.pruning = Some(id);
            }
            totals.dirs += 1;
            totals
        } else {
            Totals {
                bytes: entry.size,
                files: 1,
                dirs: 0,
            }
        };
        loop {
            let folder = &mut idx.folders[parent];
            folder.revision += 1;
            if let Some(total) = folder.finished {
                folder.finished = Some(total.since(delta));
            } else {
                // Shift the baseline so future discoveries continue to accrue normally.
                folder.start.bytes += delta.bytes;
                folder.start.files += delta.files;
                folder.start.dirs += delta.dirs;
            }
            let Some((ancestor, _)) = folder.parent else {
                break;
            };
            parent = ancestor;
        }
    }
    pub(crate) fn logical(&self) {
        self.index.lock().unwrap().storage = None;
    }

    pub fn snapshot(&self, id: usize, live: bool, ms: u128, session: u64) -> Value {
        let idx = self.index.lock().unwrap();
        let mut totals = Totals::default();
        let mut revision = 0;
        let mut rows = vec![];
        if let Some(folder) = idx.folders.get(id) {
            totals = folder.totals(idx.totals);
            totals.bytes = idx.display_total(id);
            revision = folder.revision;
            rows.reserve(folder.entries.len());
            for (slot, e) in folder.entries.iter().enumerate() {
                let Some(e) = e else { continue };
                let totals = e.folder().map(|n| idx.folders[n].totals(idx.totals));
                rows.push(json!([
                    e.name,
                    idx.display_size(id, slot, e),
                    e.folder(),
                    null,
                    slot,
                    totals.map(|t| t.files),
                    e.folder().map(|n| idx.folders[n].revision)
                ]));
            }
        } else if id != 0 {
            return json!({"error":"Folder unavailable. Refresh the scan."});
        }
        let skipped = idx.skipped.total();
        drop(idx);
        rows.sort_unstable_by_key(|r| std::cmp::Reverse(r[1].as_u64()));
        json!({"session":session,"revision":revision,"live":live,"rows":rows,"bytes":totals.bytes,"files":totals.files,"dirs":totals.dirs,"ms":ms,"skipped":skipped})
    }
    pub(super) fn candidates(
        &self,
        root: &Path,
        cursor: &mut usize,
        now: std::time::SystemTime,
    ) -> Vec<Candidate> {
        let ticks = FILETIME_EPOCH
            + (now
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
                / 100) as u64;
        let idx = self.index.lock().unwrap();
        let mut parts = Vec::new();
        let mut results = Vec::new();
        'file: for &(parent, slot) in &idx.large[*cursor..] {
            let Some(entry) = &idx.folders[parent].entries[slot] else {
                continue;
            };
            let Kind::File { modified } = entry.kind else {
                unreachable!("only files enter the cleanup index");
            };
            if modified > ticks {
                continue;
            }
            parts.clear();
            let mut folder = parent;
            while let Some((ancestor, index)) = idx.folders[folder].parent {
                let Some(dir) = &idx.folders[ancestor].entries[index] else {
                    continue 'file;
                };
                parts.push(&*dir.name);
                folder = ancestor;
            }
            let mut path = root.to_owned();
            path.extend(parts.iter().rev());
            path.push(&*entry.name);
            results.push(Candidate {
                parent,
                slot,
                path,
                bytes: entry.size,
                days: (ticks - modified) / TICKS_PER_DAY,
            });
        }
        *cursor = idx.large.len();
        results
    }

    // Revalidate all file sizes and write times, including below the cleanup threshold.
    pub(super) fn recycle_target(
        &self,
        root: &Path,
        parent: usize,
        slot: usize,
    ) -> Result<PathBuf, String> {
        self.resolve(root, parent, slot, true)
    }
    pub(crate) fn ancestry(
        &self,
        mut parent: usize,
        mut slot: usize,
    ) -> Option<Vec<(usize, usize)>> {
        let idx = self.index.lock().unwrap();
        let mut chain = Vec::new();
        loop {
            let dir = idx.folders.get(parent)?;
            dir.entries.get(slot)?.as_ref()?;
            chain.push((parent, slot));
            let Some(next) = dir.parent else { break };
            (parent, slot) = next;
        }
        chain.reverse();
        Some(chain)
    }
    // Resolve only indexed entries and recheck their identities before file operations.
    pub fn target(&self, root: &Path, folder: usize, slot: usize) -> Result<PathBuf, String> {
        self.resolve(root, folder, slot, false)
    }
    fn resolve(
        &self,
        root: &Path,
        mut folder: usize,
        slot: usize,
        check_changes: bool,
    ) -> Result<PathBuf, String> {
        let idx = self.index.lock().unwrap();
        let mut parts = vec![];
        let mut next = slot;
        loop {
            let dir = idx.folders.get(folder).ok_or("Unknown folder")?;
            let e = dir
                .entries
                .get(next)
                .and_then(Option::as_ref)
                .ok_or("Item no longer exists")?;
            parts.push((e.name.clone(), e.created, e.kind, e.size));
            let Some(parent) = dir.parent else { break };
            (folder, next) = parent;
        }
        drop(idx);
        let mut path = root.to_owned();
        for (name, created, kind, size) in parts.into_iter().rev() {
            path.push(&*name);
            let meta = fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
            if meta.file_attributes() & 0x400 != 0
                || cloud::placeholder(meta.file_attributes())
                || meta.creation_time() != created
                || meta.is_dir() != matches!(kind, Kind::Directory(_))
            {
                return Err("Item changed since the scan. Refresh before trying again.".into());
            }
            if check_changes
                && let Kind::File { modified } = kind
                && (meta.len() != size || meta.last_write_time() != modified)
            {
                return Err("File changed since the scan. Rescan before deleting.".into());
            }
        }
        Ok(path)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn capacity_is_only_for_whole_drives_and_shares() {
        for root in [
            "C:\\",
            "E:\\",
            "Z:\\",
            "\\\\host\\share",
            "\\\\host\\share\\",
            "\\\\?\\C:\\",
            "\\\\?\\UNC\\host\\share\\",
        ] {
            assert!(super::volume_root(std::path::Path::new(root)), "{root}");
        }
        for folder in [
            "C:",
            "E:\\Photos",
            "C:\\Users\\Andre\\Downloads",
            "\\\\host\\share\\Documents",
            "relative",
            "\\",
        ] {
            assert!(
                !super::volume_root(std::path::Path::new(folder)),
                "{folder}"
            );
        }
    }

    #[test]
    fn windows_capacity_refresh_and_low_space_boundary() {
        let p = super::Progress::default();
        let cwd = std::env::current_dir().unwrap();
        let root = cwd.ancestors().last().unwrap();
        p.refresh_capacity(root);
        let c = p.capacity().unwrap();
        assert!(c.total > 0 && c.free <= c.total);
        p.refresh_capacity(&cwd.join("folder"));
        assert!(p.capacity().is_none());
        assert!(
            super::Capacity {
                free: 0,
                total: 100
            }
            .low()
        );
        assert!(
            super::Capacity {
                free: 10,
                total: 101
            }
            .low()
        );
        assert!(
            !super::Capacity {
                free: 10,
                total: 100
            }
            .low()
        );
    }

    use super::*;

    #[test]
    fn cleanup_tracks_nested_files_and_rejects_stale_results() {
        use std::time::{Duration, UNIX_EPOCH};
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let dir = root.join("nested");
        fs::create_dir(&dir).unwrap();
        let now = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let file = fs::File::create(dir.join("old")).unwrap();
        file.set_len(MIB).unwrap();
        file.set_modified(now - Duration::from_secs(180 * 86400))
            .unwrap();
        drop(file);
        fs::write(dir.join("small"), b"tiny").unwrap();
        let p = Progress::default();
        p.walk(root).unwrap();
        let mut cursor = 0;
        let list = p.candidates(root, &mut cursor, now);
        assert_eq!(list.len(), 1);
        let hit = &list[0];
        assert_eq!(hit.days, 180);
        assert_eq!(hit.path, dir.join("old"));
        assert_eq!(
            p.ancestry(hit.parent, hit.slot),
            Some(vec![(0, 0), (hit.parent, hit.slot)])
        );
        assert!(p.candidates(root, &mut cursor, now).is_empty());
        assert_eq!(
            p.recycle_target(root, hit.parent, hit.slot).unwrap(),
            hit.path
        );
        fs::write(&hit.path, b"changed").unwrap();
        assert!(p.recycle_target(root, hit.parent, hit.slot).is_err());
        p.remove(0, 0);
        assert!(p.ancestry(hit.parent, hit.slot).is_none());
        assert!(p.candidates(root, &mut 0, now).is_empty());
    }

    #[test]
    fn subtracts_nested_items_once_and_preserves_sibling_slots() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::create_dir_all(root.join("photos/trip")).unwrap();
        fs::write(root.join("photos/trip/a"), [0; 10]).unwrap();
        fs::write(root.join("photos/b"), [0; 5]).unwrap();
        fs::write(root.join("keep"), [0; 2]).unwrap();
        let p = Progress::default();
        p.walk(root).unwrap();
        let snapshot = |id| p.snapshot(id, false, 0, 1);
        let before = snapshot(0);
        let photos = before["rows"][0][2].as_u64().unwrap() as usize;
        let keep = before["rows"][1][4].as_u64().unwrap() as usize;
        let folder = snapshot(photos);
        let trip = folder["rows"][0][2].as_u64().unwrap() as usize;
        let slot = folder["rows"][0][4].as_u64().unwrap() as usize;
        p.remove(trip, 0);
        assert_eq!(snapshot(photos)["bytes"], 5);
        assert_eq!(snapshot(0)["bytes"], 7);
        assert_eq!(snapshot(0)["files"], 2);
        p.remove(photos, slot);
        assert_eq!(snapshot(0)["dirs"], 1);
        assert!(p.target(root, photos, slot).is_err());
        assert_eq!(p.target(root, 0, keep).unwrap(), root.join("keep"));
        assert_eq!(snapshot(photos)["rows"][0][0], "b");
    }

    #[test]
    fn active_branch_removal_does_not_charge_later_siblings() {
        let p = Progress::default();
        let mut idx = p.index.lock().unwrap();
        idx.totals = Totals {
            bytes: 12,
            files: 2,
            dirs: 1,
        };
        idx.folders.push(Folder {
            parent: None,
            revision: 0,
            start: Totals::default(),
            finished: None,
            entries: vec![Some(Entry {
                name: "partial".into(),
                kind: Kind::Directory(1),
                created: 0,
                size: 0,
            })],
        });
        idx.folders.push(Folder {
            parent: Some((0, 0)),
            revision: 0,
            start: Totals {
                dirs: 1,
                ..Totals::default()
            },
            finished: None,
            entries: vec![],
        });
        drop(idx);
        p.remove(0, 0);
        let after = p.snapshot(0, true, 0, 1);
        assert_eq!(after["bytes"], 0);
        assert_eq!(after["dirs"], 0);
        assert_eq!(after["files"], 0);
        let mut idx = p.index.lock().unwrap();
        idx.totals.bytes += 9;
        idx.totals.files += 1;
        drop(idx);
        assert_eq!(p.snapshot(0, true, 0, 1)["bytes"], 9);
    }
}
