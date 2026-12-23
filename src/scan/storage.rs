use super::{Entry, Index, Kind, Progress};
use std::{
    collections::HashSet,
    fs::File,
    io,
    os::windows::{ffi::OsStrExt, fs::OpenOptionsExt, io::AsRawHandle},
    path::Path,
    sync::atomic::{AtomicBool, Ordering::Relaxed},
};
use windows_sys::Win32::Storage::FileSystem::*;

#[derive(Default)]
pub(super) struct Storage {
    // Each visited folder occupies one total followed by its stable entry slots.
    // Base zero is reserved for removed or inaccessible subtrees.
    bases: Vec<usize>,
    bytes: Vec<u64>,
    links: usize,
    missed: usize,
}

impl Index {
    pub(super) fn display_total(&self, folder: usize) -> u64 {
        match &self.storage {
            Some(s) => s.bytes[s.bases[folder]],
            None => self.folders[folder].totals(self.totals).bytes,
        }
    }

    pub(super) fn display_size(&self, parent: usize, slot: usize, entry: &Entry) -> u64 {
        if let Some(child) = entry.folder() {
            return self.display_total(child);
        }
        match &self.storage {
            Some(s) if s.bases[parent] == 0 => 0,
            Some(s) => s.bytes[s.bases[parent] + 1 + slot],
            None => entry.size,
        }
    }
}

impl Progress {
    pub(crate) fn storage_summary(&self) -> Option<(usize, usize)> {
        let idx = self.index.lock().unwrap();
        idx.storage.as_ref().map(|s| (s.links, s.missed))
    }

    pub(crate) fn measure(&self, root: &Path, stop: &AtomicBool) -> io::Result<()> {
        let check = || {
            if stop.load(Relaxed) {
                Err(io::ErrorKind::Interrupted.into())
            } else {
                Ok::<(), io::Error>(())
            }
        };
        check()?;
        let (folders, files) = {
            let idx = self.index.lock().unwrap();
            (idx.folders.len(), idx.totals.files)
        };
        let mut path = std::path::absolute(root)?;
        open_local(&path, true, None)?;
        let cluster = cluster_size(&path)?;
        let mut data = Storage {
            bases: vec![0; folders],
            bytes: Vec::with_capacity(1 + 2 * folders + files),
            ..Storage::default()
        };
        data.bytes.push(0);
        let mut seen = HashSet::new();
        let mut stack = vec![(0usize, 0usize)];
        while let Some(&(folder, slot)) = stack.last() {
            check()?;
            if slot == 0 {
                // Reserve all stable slots before descending, outside the index lock.
                let len = self.index.lock().unwrap().folders[folder].entries.len();
                data.bases[folder] = data.bytes.len();
                data.bytes.resize(data.bytes.len() + 1 + len, 0);
            }
            let base = data.bases[folder];
            let idx = self.index.lock().unwrap();
            let Some(entry) = idx.folders[folder].entries.get(slot) else {
                drop(idx);
                stack.pop();
                if let Some(&(parent, _)) = stack.last() {
                    let subtotal = data.bytes[base];
                    data.bytes[data.bases[parent]] += subtotal;
                    path.pop();
                }
                continue;
            };
            stack.last_mut().unwrap().1 += 1;
            let Some(entry) = entry else { continue };
            path.push(&*entry.name);
            let (created, kind, size) = (entry.created, entry.kind, entry.size);
            drop(idx);

            match kind {
                Kind::Directory(child) => {
                    if open_local(&path, true, Some(created)).is_ok() {
                        stack.push((child, 0));
                        continue;
                    }
                    let idx = self.index.lock().unwrap();
                    data.missed += idx.folders[child].totals(idx.totals).files;
                }
                Kind::File { .. } => match allocation(&path, created, size, cluster, &mut seen) {
                    Ok(Some(bytes)) => {
                        data.bytes[base + 1 + slot] = bytes;
                        data.bytes[base] += bytes;
                    }
                    Ok(None) => data.links += 1,
                    Err(_) => data.missed += 1,
                },
            }
            path.pop();
        }
        let mut idx = self.index.lock().unwrap();
        check()?;
        idx.storage = Some(data);
        Ok(())
    }
}

fn cluster_size(path: &Path) -> io::Result<u64> {
    let name: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut volume = vec![0; name.len().max(261) + 1];
    let (mut sectors, mut bytes, mut free, mut total) = (0, 0, 0, 0);
    // Both paths are nul terminated; the volume buffer also fits a trailing slash.
    unsafe {
        if GetVolumePathNameW(name.as_ptr(), volume.as_mut_ptr(), volume.len() as u32) == 0
            || GetDiskFreeSpaceW(
                volume.as_ptr(),
                &mut sectors,
                &mut bytes,
                &mut free,
                &mut total,
            ) == 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(u64::from(sectors) * u64::from(bytes))
}

// Bind the output type and information class at each call site. All queries use
// the same metadata-only handle, including identity and physical allocation.
macro_rules! info {
    ($file:expr, $class:ident, $ty:ty) => {{
        let mut value = <$ty>::default();
        let ok = unsafe {
            GetFileInformationByHandleEx(
                $file.as_raw_handle(),
                $class,
                (&raw mut value).cast(),
                size_of::<$ty>() as u32,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        value
    }};
}

fn open_local(path: &Path, dir: bool, created: Option<u64>) -> io::Result<(File, u32)> {
    let file = File::options()
        .access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(
            FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_OPEN_NO_RECALL | FILE_FLAG_BACKUP_SEMANTICS,
        )
        .open(path)?;
    let basic = info!(file, FileBasicInfo, FILE_BASIC_INFO);
    let attrs = basic.FileAttributes;
    if attrs & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || super::cloud::placeholder(attrs)
        || (attrs & FILE_ATTRIBUTE_DIRECTORY != 0) != dir
        || created.is_some_and(|time| basic.CreationTime as u64 != time)
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok((file, attrs))
}

fn allocation(
    path: &Path,
    created: u64,
    size: u64,
    cluster: u64,
    seen: &mut HashSet<(u64, [u8; 16])>,
) -> io::Result<Option<u64>> {
    let (file, attrs) = open_local(path, false, Some(created))?;
    let standard = info!(file, FileStandardInfo, FILE_STANDARD_INFO);
    if standard.EndOfFile as u64 != size {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let allocated = if attrs & (FILE_ATTRIBUTE_COMPRESSED | FILE_ATTRIBUTE_SPARSE_FILE) != 0 {
        info!(file, FileCompressionInfo, FILE_COMPRESSION_INFO).CompressedFileSize
    } else {
        standard.AllocationSize
    };
    let bytes = u64::try_from(allocated).map_err(|_| io::ErrorKind::InvalidData)?;
    // Single-link files never need a retained identity. Only claim a link after
    // its allocation query succeeds so a later accessible name can still win.
    if standard.NumberOfLinks > 1 {
        let id = info!(file, FileIdInfo, FILE_ID_INFO);
        if !seen.insert((id.VolumeSerialNumber, id.FileId.Identifier)) {
            return Ok(None);
        }
    }
    // NTFS can report sub-cluster allocation for data resident in the MFT.
    Ok(Some(if bytes < cluster { 0 } else { bytes }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn links_across_folders_and_missing_subtrees() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let nested = root.join("nested");
        let gone = root.join("gone");
        fs::create_dir(&nested).unwrap();
        fs::create_dir(&gone).unwrap();
        fs::write(gone.join("lost"), b"lost").unwrap();
        let original = root.join("original");
        fs::write(&original, vec![1; 65537]).unwrap();
        fs::hard_link(&original, nested.join("alias")).unwrap();
        let progress = Progress::default();
        progress.walk(root).unwrap();
        fs::remove_dir_all(gone).unwrap();
        let stop = AtomicBool::new(true);
        assert_eq!(
            progress.measure(root, &stop).unwrap_err().kind(),
            io::ErrorKind::Interrupted
        );
        assert_eq!(progress.storage_summary(), None);
        assert_eq!(progress.index.lock().unwrap().display_total(0), 131078);
        stop.store(false, Relaxed);
        progress.measure(root, &stop).unwrap();
        assert_eq!(progress.storage_summary(), Some((1, 1)));
        let idx = progress.index.lock().unwrap();
        let total = idx.display_total(0);
        assert!(total > 0);
        let mut sum = 0;
        for (slot, entry) in idx.folders[0].entries.iter().enumerate() {
            let entry = entry.as_ref().unwrap();
            let size = idx.display_size(0, slot, entry);
            if let Some(child) = entry.folder() {
                assert_eq!(size, idx.display_total(child));
            }
            sum += size;
        }
        assert_eq!(sum, total);
    }

    #[test]
    fn changed_sizes_and_hard_links_agree_across_search_and_rankings() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let original = root.join("one.bin");
        fs::write(&original, vec![1; 65537]).unwrap();
        fs::hard_link(&original, root.join("two.bin")).unwrap();
        fs::write(root.join("stale"), b"old").unwrap();
        let scan = Progress::default();
        scan.walk(root).unwrap();
        fs::write(root.join("stale"), b"changed").unwrap();
        scan.measure(root, &AtomicBool::new(false)).unwrap();
        assert_eq!(scan.storage_summary(), Some((1, 1)));
        let mut analysis = crate::scan::stats::Analysis::default();
        analysis.refresh(&scan);
        assert_eq!(scan.snapshot(0, false, 0, 1)["bytes"], analysis.bytes);
        let mut matches = crate::scan::search::Matches::new("*.bin >0").unwrap();
        while !matches.poll(&scan) {}
        assert_eq!(matches.count(), 1);
        assert_eq!(matches.hit(&scan, root, 0).unwrap().bytes, analysis.bytes);
        scan.logical();
        assert_eq!(scan.snapshot(0, false, 0, 1)["bytes"], 131077);
    }

    #[test]
    fn sparse_holes_and_resident_data_use_no_clusters() {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn DeviceIoControl(
                handle: *mut std::ffi::c_void,
                code: u32,
                input: *const std::ffi::c_void,
                input_len: u32,
                output: *mut std::ffi::c_void,
                output_len: u32,
                returned: *mut u32,
                overlapped: *mut std::ffi::c_void,
            ) -> i32;
        }
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let file = File::create(root.join("holes")).unwrap();
        let mut returned = 0;
        const FSCTL_SET_SPARSE: u32 = 0x900c4;
        // No input sets the sparse flag; this synchronous request has no output.
        let ok = unsafe {
            DeviceIoControl(
                file.as_raw_handle(),
                FSCTL_SET_SPARSE,
                std::ptr::null(),
                0,
                std::ptr::null_mut(),
                0,
                &mut returned,
                std::ptr::null_mut(),
            )
        };
        assert_ne!(ok, 0, "{}", io::Error::last_os_error());
        file.set_len(1 << 30).unwrap();
        drop(file);
        fs::write(root.join("resident"), b"x").unwrap();
        let progress = Progress::default();
        progress.walk(root).unwrap();
        progress.measure(root, &AtomicBool::new(false)).unwrap();
        assert_eq!(progress.storage_summary(), Some((0, 0)));
        assert_eq!(progress.index.lock().unwrap().display_total(0), 0);
    }
}
