use super::{Kind, Progress};
use std::{
    cmp::Reverse,
    collections::{BinaryHeap, HashMap},
};

const LIMIT: usize = 500;

#[derive(Default)]
pub(crate) struct Analysis {
    pub bytes: u64,
    pub files: usize,
    pub groups: Vec<Group>,
    pub largest: Ranking,
    counts: HashMap<Box<str>, (u64, usize)>,
}

pub(crate) struct Group {
    pub extension: Box<str>,
    pub bytes: u64,
    pub files: usize,
}

// No names or paths in the ranking. The maximum heap element is the worst hit.
#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) struct Hit {
    pub size: Reverse<u64>,
    pub parent: usize,
    pub slot: usize,
}

fn extension<'a>(name: &'a str, scratch: &'a mut String) -> &'a str {
    let Some((stem, suffix)) = name.rsplit_once('.') else {
        return "";
    };
    if stem.is_empty() {
        return "";
    }
    if !suffix.is_ascii() {
        *scratch = suffix.to_lowercase();
        return scratch;
    }
    if !suffix.as_bytes().iter().any(u8::is_ascii_uppercase) {
        return suffix;
    }
    scratch.clear();
    scratch.push_str(suffix);
    scratch.make_ascii_lowercase();
    scratch
}

// A scan appends in depth-first order. Resume at the unfinished branch;
// deletion invalidates the entire analysis along with the tree snapshot.
#[derive(Default)]
pub(crate) struct Ranking {
    stack: Vec<(usize, usize)>,
    pub hits: Vec<Hit>,
}

impl Ranking {
    pub(crate) fn refresh(
        &mut self,
        progress: &Progress,
        mut include: impl FnMut(&str, u64) -> bool,
    ) {
        let idx = progress.index.lock().unwrap();
        if idx.folders.is_empty() {
            return;
        }
        if self.stack.is_empty() {
            self.stack.push((0, 0));
        }
        let mut best = BinaryHeap::from(std::mem::take(&mut self.hits));
        let mut scratch = String::new();
        while let Some(&(parent, slot)) = self.stack.last() {
            let dir = &idx.folders[parent];
            let Some(entry) = dir.entries.get(slot) else {
                if parent == 0 || dir.finished.is_none() {
                    break;
                }
                self.stack.pop();
                continue;
            };
            self.stack.last_mut().unwrap().1 += 1;
            let Some(entry) = entry else { continue };
            if let Kind::Directory(child) = entry.kind {
                self.stack.push((child, 0));
                continue;
            }
            let bytes = idx.display_size(parent, slot, entry);
            if !include(extension(&entry.name, &mut scratch), bytes) {
                continue;
            }
            let hit = Hit {
                size: Reverse(bytes),
                parent,
                slot,
            };
            if best.len() < LIMIT {
                best.push(hit);
            } else if hit < *best.peek().unwrap() {
                *best.peek_mut().unwrap() = hit;
            }
        }
        drop(idx);
        self.hits = best.into_sorted_vec();
    }
}

impl Analysis {
    pub(crate) fn refresh(&mut self, progress: &Progress) {
        let previous = self.files;
        self.largest.refresh(progress, |ext, size| {
            self.bytes += size;
            self.files += 1;
            if let Some((total, n)) = self.counts.get_mut(ext) {
                *total += size;
                *n += 1;
            } else {
                self.counts.insert(ext.into(), (size, 1));
            }
            true
        });
        if previous == self.files {
            return;
        }
        self.groups.clear();
        self.groups.extend(
            self.counts
                .iter()
                .map(|(extension, &(bytes, files))| Group {
                    extension: extension.clone(),
                    bytes,
                    files,
                }),
        );
        self.groups.sort_unstable_by(|a, b| {
            b.bytes
                .cmp(&a.bytes)
                .then_with(|| a.extension.cmp(&b.extension))
        });
    }
}

impl Progress {
    // Resolve only visible hits, strictly from the index. The UI caches the
    // relative directory separately so siblings share a single display string.
    pub(crate) fn hit_name(
        &self,
        hit: Hit,
        folders: &mut HashMap<usize, String>,
    ) -> Option<String> {
        let idx = self.index.lock().unwrap();
        // A background recycle can finish before the next UI invalidation.
        let file = idx.folders[hit.parent].entries[hit.slot].as_ref()?;
        if let std::collections::hash_map::Entry::Vacant(v) = folders.entry(hit.parent) {
            let mut parts = Vec::new();
            let mut dir = hit.parent;
            while let Some((parent, slot)) = idx.folders[dir].parent {
                let entry = idx.folders[parent].entries[slot].as_ref()?;
                parts.push(&*entry.name);
                dir = parent;
            }
            parts.reverse();
            v.insert(parts.join("\\"));
        }
        Some(file.name.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scan::{Entry, Folder, Totals};
    use std::{fs, time::Instant};

    fn analysis(p: &Progress) -> Analysis {
        let mut data = Analysis::default();
        data.refresh(p);
        data
    }
    fn largest_of_type(p: &Progress, extension: &str) -> Vec<Hit> {
        let mut rank = Ranking::default();
        rank.refresh(p, |name, _| name == extension);
        rank.hits
    }

    #[test]
    fn groups_reflect_live_slots_without_rereading_disk() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::create_dir_all(root.join("old/deep")).unwrap();
        fs::write(root.join("old/deep/a.TxT"), [0; 8]).unwrap();
        fs::write(root.join("b.txt"), [0; 3]).unwrap();
        fs::write(root.join(".env"), []).unwrap();
        let p = Progress::default();
        p.walk(root).unwrap();
        fs::write(root.join("b.txt"), [0; 15]).unwrap();
        let a = analysis(&p);
        assert_eq!((a.files, a.bytes), (3, 11));
        assert_eq!(&*a.groups[0].extension, "txt");
        assert_eq!((a.groups[0].files, a.groups[0].bytes), (2, 11));
        assert_eq!(largest_of_type(&p, "")[0].size.0, 0);
        let mut folders = HashMap::new();
        assert_eq!(
            p.hit_name(a.largest.hits[0], &mut folders).unwrap(),
            "a.TxT"
        );
        assert_eq!(folders[&a.largest.hits[0].parent], "old\\deep");
        let small = a.largest.hits[1];
        assert!(p.recycle_target(root, small.parent, small.slot).is_err());
        let old = p.index.lock().unwrap().folders[1].parent.unwrap().1;
        p.remove(0, old);
        assert!(p.hit_name(a.largest.hits[0], &mut HashMap::new()).is_none());
        let a = analysis(&p);
        assert_eq!((a.files, a.bytes), (2, 3));
        assert_eq!(largest_of_type(&p, "txt")[0].slot, small.slot);
        assert_eq!(a.groups[0].files, 1);
        p.remove(small.parent, small.slot);
        assert!(largest_of_type(&p, "txt").is_empty());
        assert_eq!(analysis(&p).files, 1);
    }

    #[test]
    fn live_ranking_resumes_inside_a_folder_then_visits_siblings() {
        let p = Progress::default();
        let folder = |parent| Folder {
            parent,
            revision: 0,
            entries: vec![],
            start: Totals::default(),
            finished: None,
        };
        let file = |size| {
            Some(Entry {
                name: "file.bin".into(),
                size,
                created: 0,
                kind: Kind::File { modified: 1 },
            })
        };
        let mut data = Analysis::default();
        data.refresh(&p);
        {
            let mut idx = p.index.lock().unwrap();
            idx.folders.extend([folder(None), folder(Some((0, 0)))]);
            idx.folders[0].entries.push(Some(Entry {
                name: "dir".into(),
                kind: Kind::Directory(1),
                size: 0,
                created: 0,
            }));
            idx.folders[1].entries.push(file(5));
        }
        data.refresh(&p);
        assert_eq!((data.files, data.bytes), (1, 5));
        {
            let mut idx = p.index.lock().unwrap();
            idx.folders[1].entries.push(file(14));
            idx.folders[1].finished = Some(Totals::default());
            idx.folders[0].entries.push(file(9));
        }
        data.refresh(&p);
        data.refresh(&p);
        assert_eq!((data.groups[0].files, data.bytes), (3, 28));
        assert_eq!(
            data.largest
                .hits
                .iter()
                .map(|h| h.size.0)
                .collect::<Vec<_>>(),
            [14, 9, 5]
        );
    }

    #[test]
    fn bounded_ranking_includes_rare_types_outside_global_top() {
        let p = Progress::default();
        let n = 50_000;
        let entries = (0..n)
            .map(|i| {
                Some(Entry {
                    name: if i == 0 { "rare.log" } else { "data.BIN" }.into(),
                    size: i,
                    created: 0,
                    kind: Kind::File { modified: 0 },
                })
            })
            .collect();
        p.index.lock().unwrap().folders.push(Folder {
            parent: None,
            revision: 0,
            entries,
            start: Totals::default(),
            finished: None,
        });
        let start = Instant::now();
        let a = analysis(&p);
        let elapsed = start.elapsed();
        let start = Instant::now();
        let rare = largest_of_type(&p, "log");
        eprintln!(
            "{n} entries: groups + top {elapsed:?}, drill {:?}, {} bytes/slot before names and spare capacity",
            start.elapsed(),
            size_of::<Option<Entry>>()
        );
        assert_eq!(a.bytes, n * (n - 1) / 2);
        assert_eq!(a.largest.hits.len(), LIMIT);
        assert_eq!(a.largest.hits[0].size.0, n - 1);
        assert_eq!(a.largest.hits[LIMIT - 1].size.0, n - LIMIT as u64);
        assert_eq!(rare.len(), 1);
        assert_eq!(rare[0].slot, 0);
    }
}
