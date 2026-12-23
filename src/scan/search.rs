use super::{Index, Progress};
use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const LIMIT: usize = 2_000;

#[derive(Default)]
struct Query {
    terms: Vec<String>,
    min: u64,
    max: u64,
}

impl Query {
    fn parse(input: &str) -> Option<Self> {
        let mut query = Self {
            max: u64::MAX,
            ..Self::default()
        };
        for term in input.to_lowercase().split_whitespace() {
            let greater = term.starts_with('>');
            if !greater && !term.starts_with('<') {
                query.terms.push(term.to_owned());
                continue;
            }
            let inclusive = term[1..].starts_with('=');
            let value = &term[1 + usize::from(inclusive)..];
            let end = value
                .find(|c: char| !c.is_ascii_digit())
                .unwrap_or(value.len());
            let unit = match &value[end..] {
                "" | "b" => 1,
                "k" | "kb" | "kib" => 1 << 10,
                "m" | "mb" | "mib" => 1 << 20,
                "g" | "gb" | "gib" => 1 << 30,
                "t" | "tb" | "tib" => 1 << 40,
                _ => return None,
            };
            let bytes = value[..end].parse::<u64>().ok()?.checked_mul(unit)?;
            if greater {
                query.min = query.min.max(bytes.checked_add(u64::from(!inclusive))?);
            } else {
                query.max = query.max.min(bytes.checked_sub(u64::from(!inclusive))?);
            }
        }
        (query.min <= query.max).then_some(query)
    }

    fn matches(&self, name: &str, bytes: u64, scratch: &mut String) -> bool {
        if !(self.min..=self.max).contains(&bytes) {
            return false;
        }
        if self.terms.is_empty() {
            return true;
        }
        scratch.clear();
        if name.is_ascii() {
            scratch.push_str(name);
            scratch.make_ascii_lowercase();
        } else {
            *scratch = name.to_lowercase();
        }
        self.terms.iter().all(|term| matches_term(scratch, term))
    }
}

// Without a star, match anywhere. With stars, match the entire name, consuming
// disjoint pieces left to right so repeated stars cannot cause backtracking.
fn matches_term(name: &str, term: &str) -> bool {
    let Some((prefix, rest)) = term.split_once('*') else {
        return name.contains(term);
    };
    let Some(mut name) = name.strip_prefix(prefix) else {
        return false;
    };
    let mut pieces = rest.split('*');
    let Some(mid) = name.strip_suffix(pieces.next_back().unwrap()) else {
        return false;
    };
    name = mid;
    for piece in pieces {
        let Some((_, tail)) = name.split_once(piece) else {
            return false;
        };
        name = tail;
    }
    true
}

pub(crate) struct Hit {
    pub parent: usize,
    pub slot: usize,
    pub name: String,
    pub directory: PathBuf,
    pub bytes: u64,
    pub files: Option<u64>,
}

#[derive(Default)]
pub(crate) struct Matches {
    query: Query,
    scratch: String,
    folder: usize,
    slot: usize,
    keys: Vec<(usize, usize)>,
    count: usize,
    provisional: usize,
    caught_up: Option<usize>,
}

impl Matches {
    pub(crate) fn new(input: &str) -> Option<Self> {
        Some(Self {
            query: Query::parse(input)?,
            ..Self::default()
        })
    }

    pub(crate) fn len(&self) -> usize {
        self.keys.len()
    }

    pub(crate) fn count(&self) -> usize {
        self.count + self.provisional
    }

    fn include(&mut self, idx: &Index, parent: usize, slot: usize) -> bool {
        let Some(entry) = &idx.folders[parent].entries[slot] else {
            return false;
        };
        let bytes = entry
            .folder()
            .map_or(entry.size, |id| idx.folders[id].totals(idx.totals).bytes);
        if !self.query.matches(&entry.name, bytes, &mut self.scratch) {
            return false;
        }
        if self.keys.len() < LIMIT {
            self.keys.push((parent, slot));
        }
        true
    }

    // Follow the scanner in DFS order. Finished folders are immutable until
    // deletion (which invalidates the search); active ancestors can grow.
    fn advance(&mut self, idx: &Index) -> bool {
        let discovered = idx.totals.files + idx.totals.dirs;
        if idx.folders.is_empty() || self.caught_up == Some(discovered) {
            return true;
        }
        if self.caught_up.take().is_some() {
            self.keys.truncate(self.count);
            self.provisional = 0;
        }
        for _ in 0..64 {
            let dir = &idx.folders[self.folder];
            if let Some(entry) = dir.entries.get(self.slot) {
                if let Some(entry) = entry {
                    if let Some(child) = entry.folder() {
                        self.folder = child;
                        self.slot = 0;
                        continue;
                    }
                    if self.include(idx, self.folder, self.slot) {
                        self.count += 1;
                    }
                }
                self.slot += 1;
            } else if let Some((parent, slot)) = dir.parent.filter(|_| dir.finished.is_some()) {
                if self.include(idx, parent, slot) {
                    self.count += 1;
                }
                self.folder = parent;
                self.slot = slot + 1;
            } else {
                // Preserve this cursor even on a stopped scan. Only the active
                // chain needs rechecking when another entry arrives.
                let mut id = self.folder;
                while let Some((parent, slot)) = idx.folders[id].parent {
                    if self.include(idx, parent, slot) {
                        self.provisional += 1;
                    }
                    id = parent;
                }
                self.caught_up = Some(discovered);
                return true;
            }
        }
        false
    }

    pub(crate) fn poll(&mut self, progress: &Progress) -> bool {
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(3) {
            let Ok(idx) = progress.index.try_lock() else {
                break;
            };
            if self.advance(&idx) {
                return true;
            }
        }
        false
    }

    // Materialize paths only for visible rows, never for the entire index.
    pub(crate) fn hit(&self, progress: &Progress, root: &Path, row: usize) -> Option<Hit> {
        let (parent, slot) = self.keys[row];
        let idx = progress.index.lock().unwrap();
        let entry = idx.folders[parent].entries[slot].as_ref()?;
        let totals = entry.folder().map(|id| idx.folders[id].totals(idx.totals));
        let mut parts = Vec::new();
        let mut current = parent;
        while let Some((ancestor, index)) = idx.folders[current].parent {
            parts.push(&*idx.folders[ancestor].entries[index].as_ref()?.name);
            current = ancestor;
        }
        let mut directory = root.to_owned();
        directory.extend(parts.into_iter().rev());
        Some(Hit {
            parent,
            slot,
            name: entry.name.to_string(),
            directory,
            bytes: totals.map_or(entry.size, |t| t.bytes),
            files: totals.map(|t| t.files as u64),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scan::{Entry, Folder, Kind, MIB, Totals};

    #[test]
    fn wildcard_terms_are_anchored_and_do_not_overlap() {
        let query = Query::parse("ÜB *.ISO >1gb <=2GiB").unwrap();
        let mut scratch = String::new();
        let mut accepts = |name, size| query.matches(name, size, &mut scratch);
        assert!(accepts("my üBackup.iso", 2048 * MIB));
        assert!(!accepts("my üBackup.iso", 1024 * MIB));
        assert!(!accepts("my üBackup.iso.bak", 2048 * MIB));
        assert!(!accepts("backup.iso", 2048 * MIB));
        assert!(!matches_term("abc", "ab*bc"));
        assert!(matches_term("abc", "a**b*c"));
        assert!(!matches_term("abc", "b*"));
        assert!(Query::parse(">18446744073709551615tb").is_none());
        assert!(Query::parse("<0").is_none());
        assert!(Query::parse(">=1gb <1024mb").is_none());
    }

    fn file() -> Option<Entry> {
        Some(Entry {
            name: "data".into(),
            size: 5,
            created: 0,
            kind: Kind::File { modified: 0 },
        })
    }

    #[test]
    fn follows_active_branch_then_resumes_at_parent_and_skips_removed_subtree() {
        let progress = Progress::default();
        let mut results = Matches::new(">5").unwrap();
        let mut idx = progress.index.lock().unwrap();
        idx.folders.push(Folder {
            parent: None,
            entries: vec![Some(Entry {
                name: "cache".into(),
                size: 0,
                created: 0,
                kind: Kind::Directory(1),
            })],
            start: Totals::default(),
            finished: None,
            revision: 0,
        });
        idx.folders.push(Folder {
            parent: Some((0, 0)),
            entries: vec![file()],
            start: Totals {
                dirs: 1,
                ..Totals::default()
            },
            finished: None,
            revision: 0,
        });
        idx.totals = Totals {
            files: 1,
            bytes: 5,
            dirs: 1,
        };
        assert!(results.advance(&idx));
        assert_eq!(results.count(), 0);
        idx.folders[1].entries.push(file());
        idx.totals.files += 1;
        idx.totals.bytes += 5;
        assert!(results.advance(&idx));
        assert_eq!(results.keys, [(0, 0)]);
        idx.folders[1].finished = Some(Totals {
            files: 2,
            bytes: 10,
            dirs: 0,
        });
        idx.folders[0].entries.push(file());
        idx.totals.files += 1;
        idx.totals.bytes += 5;
        assert!(results.advance(&idx));
        assert_eq!(results.keys, [(0, 0)]);
        drop(idx);
        progress.remove(0, 0);
        let mut fresh = Matches::new("*").unwrap();
        assert!(fresh.advance(&progress.index.lock().unwrap()));
        assert_eq!(fresh.keys, [(0, 1)]);
    }

    #[test]
    fn broad_search_counts_beyond_display_limit() {
        let mut idx = Index::default();
        idx.folders.push(Folder {
            parent: None,
            entries: (0..LIMIT + 1).map(|_| file()).collect(),
            start: Totals::default(),
            finished: None,
            revision: 0,
        });
        let mut results = Matches::new("*").unwrap();
        while !results.advance(&idx) {}
        assert_eq!(results.count(), LIMIT + 1);
        assert_eq!(results.len(), LIMIT);
    }
}
