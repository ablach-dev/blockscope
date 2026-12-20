use crate::scan::{MIB, Progress};
use eframe::egui::Context;
use sha2::{Digest, Sha256};
use std::{
    cmp::Reverse,
    collections::HashMap,
    fs::{self, File},
    io::{Read, Seek},
    os::windows::{
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
    },
    thread,
    time::Duration,
};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS,
    FILE_ATTRIBUTE_RECALL_ON_OPEN, FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_UNPINNED,
    FILE_FLAG_OPEN_NO_RECALL, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
    GetFileInformationByHandle,
};

#[derive(Default)]
pub struct Results {
    pub groups: HashMap<usize, usize>,
    pub skipped: usize,
}

#[derive(Default)]
struct State {
    stop: AtomicBool,
    read: AtomicU64,
    result: Mutex<Option<Results>>,
}

pub struct Job {
    state: Arc<State>,
    ctx: Context,
}

impl Job {
    pub fn start(
        ctx: &Context,
        root: PathBuf,
        progress: Arc<Progress>,
        mut files: Vec<(usize, usize, usize, u64)>,
    ) -> Self {
        let job = Self {
            state: Arc::default(),
            ctx: ctx.clone(),
        };
        let state = job.state.clone();
        let count = files.len();
        let worker = thread::Builder::new().spawn(move || {
            if let Some(result) = detect(&root, &progress, &mut files, &state) {
                *state.result.lock().unwrap() = Some(result);
            }
        });
        if worker.is_err() {
            *job.state.result.lock().unwrap() = Some(Results {
                groups: HashMap::new(),
                skipped: count,
            });
        }
        ctx.request_repaint();
        job
    }

    pub fn status(&self) -> String {
        format!("{} MiB read", self.state.read.load(Relaxed) / MIB)
    }

    pub fn poll(&mut self) -> Option<Results> {
        let result = self.state.result.lock().unwrap().take();
        if result.is_none() {
            self.ctx.request_repaint_after(Duration::from_millis(150));
        }
        result
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        self.state.stop.store(true, Relaxed);
    }
}

// Cleanup index, parent, slot, logical size. Never use a display path to access a file.
type Item = (usize, usize, usize, u64);
const BLOCK: usize = 128 * 1024;
const NONLOCAL: u32 = FILE_ATTRIBUTE_REPARSE_POINT
    | FILE_ATTRIBUTE_OFFLINE
    | FILE_ATTRIBUTE_RECALL_ON_OPEN
    | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS
    | FILE_ATTRIBUTE_UNPINNED;

struct Search<'a> {
    root: &'a Path,
    progress: &'a Progress,
    state: &'a State,
    left: Vec<u8>,
    right: Vec<u8>,
    confirmed: Vec<Vec<Item>>,
    skipped: usize,
}

fn detect(root: &Path, progress: &Progress, files: &mut [Item], state: &State) -> Option<Results> {
    if state.stop.load(Relaxed) {
        return None;
    }
    files.sort_unstable_by_key(|&(index, _, _, bytes)| (Reverse(bytes), index));
    let mut search = Search {
        root,
        progress,
        state,
        left: Vec::new(),
        right: Vec::new(),
        confirmed: Vec::new(),
        skipped: 0,
    };
    for same_size in files.chunk_by(|a, b| a.3 == b.3) {
        if state.stop.load(Relaxed) {
            return None;
        }
        if same_size.len() < 2 {
            continue;
        }
        search.left.resize(BLOCK, 0);
        search.right.resize(BLOCK, 0);
        if same_size.len() == 2 {
            search.verify(same_size.iter().copied(), true)?;
            continue;
        }
        // A short prefix rules out unrelated large files before doing full reads.
        let samples = search.hashes(same_size.iter().copied(), BLOCK as u64)?;
        for sample in samples.chunk_by(|a, b| a.0 == b.0).filter(|s| s.len() > 1) {
            let candidates = sample.iter().map(|&(_, item)| item);
            if sample.len() == 2 {
                search.verify(candidates, true)?;
                continue;
            }
            let hashes = search.hashes(candidates, same_size[0].3)?;
            for matches in hashes.chunk_by(|a, b| a.0 == b.0).filter(|s| s.len() > 1) {
                search.verify(matches.iter().map(|&(_, item)| item), false)?;
            }
        }
    }

    // A job can run for minutes. Drop any earlier matches that have since
    // changed, including groups left with just one surviving member.
    let mut groups = HashMap::new();
    let mut number = 0;
    for mut group in std::mem::take(&mut search.confirmed) {
        let original = group.len();
        group.retain(|&item| !state.stop.load(Relaxed) && search.open(item).is_some());
        if state.stop.load(Relaxed) {
            return None;
        }
        search.skipped += original - group.len();
        if group.len() > 1 {
            number += 1;
            groups.extend(group.into_iter().map(|item| (item.0, number)));
        }
    }
    Some(Results {
        groups,
        skipped: search.skipped,
    })
}

impl Search<'_> {
    fn open(&self, (_, parent, slot, bytes): Item) -> Option<File> {
        let path = self.progress.target(self.root, parent, slot).ok()?;
        let meta = fs::symlink_metadata(&path).ok()?;
        if !meta.is_file() || meta.len() != bytes || meta.file_attributes() & NONLOCAL != 0 {
            return None;
        }
        // Don't follow a swapped link, hydrate placeholders, or read through a writer.
        let file = File::options()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_NO_RECALL | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
            .ok()?;
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: the file owns the live handle and info is writable for the call.
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0
            || info.nNumberOfLinks != 1
            || info.dwFileAttributes & NONLOCAL != 0
        {
            return None;
        }
        // Validate the indexed size and timestamps while writes and renames are denied.
        self.progress.recycle_target(self.root, parent, slot).ok()?;
        Some(file)
    }

    fn hashes(
        &mut self,
        files: impl ExactSizeIterator<Item = Item>,
        bytes: u64,
    ) -> Option<Vec<([u8; 32], Item)>> {
        let mut hashes = Vec::with_capacity(files.len());
        'next: for item in files {
            if self.state.stop.load(Relaxed) {
                return None;
            }
            let Some(mut file) = self.open(item) else {
                self.skipped += 1;
                continue;
            };
            let mut hash = Sha256::new();
            let mut remaining = bytes.min(item.3);
            while remaining > 0 {
                if self.state.stop.load(Relaxed) {
                    return None;
                }
                let n = remaining.min(BLOCK as u64) as usize;
                if file.read_exact(&mut self.left[..n]).is_err() {
                    self.skipped += 1;
                    continue 'next;
                }
                hash.update(&self.left[..n]);
                self.state.read.fetch_add(n as u64, Relaxed);
                remaining -= n as u64;
            }
            hashes.push((hash.finalize().into(), item));
        }
        hashes.sort_unstable();
        Some(hashes)
    }

    fn verify(&mut self, files: impl Iterator<Item = Item>, hash_pair: bool) -> Option<()> {
        let mut reference = None;
        let mut matched = Vec::new();
        'next: for item in files {
            if self.state.stop.load(Relaxed) {
                return None;
            }
            let Some(mut file) = self.open(item) else {
                self.skipped += 1;
                continue;
            };
            // Compare to the last verified member. If it goes bad, retry with
            // its predecessor without losing the rest of the group.
            while let Some(&previous) = matched.last() {
                if self.state.stop.load(Relaxed) {
                    return None;
                }
                if reference.is_none() {
                    reference = self.open(previous);
                }
                let same = reference
                    .as_mut()
                    .ok_or(Side::Left)
                    .and_then(|other| self.compare(other, &mut file, item.3, hash_pair));
                match same {
                    Ok(true) => break,
                    Ok(false) => {
                        // A disagreement after a full digest match isn't safe to report.
                        if !hash_pair {
                            self.skipped += 1;
                        }
                        continue 'next;
                    }
                    Err(Side::Right) => {
                        self.skipped += 1;
                        continue 'next;
                    }
                    Err(Side::Left) => {
                        self.skipped += 1;
                        reference = None;
                        matched.pop();
                        if file.rewind().is_err() {
                            self.skipped += 1;
                            continue 'next;
                        }
                    }
                }
            }
            matched.push(item);
            reference = Some(file);
        }
        if self.state.stop.load(Relaxed) {
            return None;
        }
        if matched.len() > 1 {
            self.confirmed.push(matched);
        }
        Some(())
    }

    // For a pair, hash and byte-compare in a single pass. Larger sets already
    // share a full digest, but still need independent byte-for-byte verification.
    fn compare(
        &mut self,
        a: &mut File,
        b: &mut File,
        mut bytes: u64,
        hash_pair: bool,
    ) -> Result<bool, Side> {
        let mut hashes = hash_pair.then(|| (Sha256::new(), Sha256::new()));
        a.rewind().map_err(|_| Side::Left)?;
        while bytes > 0 {
            if self.state.stop.load(Relaxed) {
                return Ok(false);
            }
            let n = bytes.min(BLOCK as u64) as usize;
            a.read_exact(&mut self.left[..n]).map_err(|_| Side::Left)?;
            b.read_exact(&mut self.right[..n])
                .map_err(|_| Side::Right)?;
            self.state.read.fetch_add(2 * n as u64, Relaxed);
            if self.left[..n] != self.right[..n] {
                return Ok(false);
            }
            if let Some((x, y)) = &mut hashes {
                x.update(&self.left[..n]);
                y.update(&self.right[..n]);
            }
            bytes -= n as u64;
        }
        Ok(hashes.is_none_or(|(x, y)| x.finalize() == y.finalize()))
    }
}

enum Side {
    Left,
    Right,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{SeekFrom, Write},
        time::UNIX_EPOCH,
    };

    const MODIFIED: Duration = Duration::from_secs(1_700_000_000);

    fn fixture(root: &Path, name: &str, bytes: u64, tail: u8) {
        let mut file = File::create(root.join(name)).unwrap();
        file.seek(SeekFrom::Start(bytes - 1)).unwrap();
        file.write_all(&[tail]).unwrap();
        drop(file);
        File::options()
            .write(true)
            .open(root.join(name))
            .unwrap()
            .set_modified(UNIX_EPOCH + MODIFIED)
            .unwrap();
    }

    fn scan(root: &Path) -> (Progress, Vec<Item>) {
        let progress = Progress::default();
        progress.walk(root).unwrap();
        let mut files = progress.candidates(
            root,
            &mut 0,
            UNIX_EPOCH + MODIFIED + Duration::from_secs(60),
        );
        files.sort_unstable_by(|a, b| a.path.cmp(&b.path));
        let items = files
            .into_iter()
            .enumerate()
            .map(|(i, f)| (i, f.parent, f.slot, f.bytes))
            .collect();
        (progress, items)
    }

    #[test]
    fn reports_only_equal_contents_in_the_filter_with_stable_numbers() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        for (name, tail) in [("a", 1), ("b", 1), ("c", 1), ("d", 2), ("e", 2), ("f", 3)] {
            fixture(root, name, MIB + 13, tail);
        }
        for name in ["g", "h", "excluded"] {
            fixture(root, name, MIB + 21, 4);
        }
        fixture(root, "i", MIB, 5);
        fixture(root, "j", MIB, 6);
        let (progress, mut files) = scan(root);
        files.retain(|item| item.0 != 5); // "excluded", between e and f
        let result = detect(root, &progress, &mut files, &State::default()).unwrap();
        assert_eq!(result.skipped, 0);
        let a = result.groups[&0];
        let d = result.groups[&3];
        assert!(matches!((a, d), (2, 3) | (3, 2)));
        assert_eq!(
            result.groups,
            HashMap::from([(0, a), (1, a), (2, a), (3, d), (4, d), (7, 1), (8, 1)])
        );
        files.reverse();
        let again = detect(root, &progress, &mut files, &State::default()).unwrap();
        assert_eq!(result.groups, again.groups);
    }

    #[test]
    fn dropping_a_job_cancels_pending_reads_without_publishing_matches() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        for name in ["a", "b"] {
            fixture(root, name, MIB, 1);
        }
        let (progress, mut files) = scan(root);
        let state = Arc::new(State::default());
        let job = Job {
            state: state.clone(),
            ctx: Context::default(),
        };
        drop(job);
        assert!(detect(root, &progress, &mut files, &state).is_none());
        assert_eq!(state.read.load(Relaxed), 0);
    }

    #[test]
    fn skips_stale_locked_and_linked_files_without_reading_unique_sizes() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        for name in ["a", "b", "c", "d", "e", "f"] {
            fixture(root, name, MIB, 7);
        }
        fs::hard_link(root.join("f"), root.join("g")).unwrap();
        fixture(root, "h", MIB + 1, 7);
        let (progress, mut files) = scan(root);
        File::options()
            .write(true)
            .open(root.join("c"))
            .unwrap()
            .set_modified(UNIX_EPOCH + MODIFIED + Duration::from_secs(30))
            .unwrap();
        fs::remove_file(root.join("d")).unwrap();
        let _locked = File::options()
            .read(true)
            .share_mode(0)
            .open(root.join("e"))
            .unwrap();
        fs::remove_file(root.join("h")).unwrap();
        let result = detect(root, &progress, &mut files, &State::default()).unwrap();
        assert_eq!(result.groups, HashMap::from([(0, 1), (1, 1)]));
        assert_eq!(result.skipped, 5);
    }
}
