use std::{
    fs::{self, File},
    io,
    os::windows::{
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::Path,
};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_OFFLINE,
    FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS, FILE_ATTRIBUTE_RECALL_ON_OPEN,
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_UNPINNED, FILE_FLAG_OPEN_NO_RECALL,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ, GetFileInformationByHandle,
};

pub(crate) fn placeholder(attributes: u32) -> bool {
    attributes
        & (FILE_ATTRIBUTE_OFFLINE
            | FILE_ATTRIBUTE_RECALL_ON_OPEN
            | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS)
        != 0
}

// Unpinned is a storage preference, not proof that data is absent. Keep it
// visible in the scan, but don't initiate a content read that could recall it.
fn readable(attributes: u32) -> bool {
    const EXCLUDED: u32 =
        FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_UNPINNED;
    !placeholder(attributes) && attributes & EXCLUDED == 0
}

// Return the link count from the same handle used for content comparisons.
pub(crate) fn open_local(path: &Path, bytes: u64) -> io::Result<(File, u32)> {
    let changed = || io::Error::other("File changed or is not available locally.");
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_file() || meta.len() != bytes || !readable(meta.file_attributes()) {
        return Err(changed());
    }
    // The name can change between lookup and open. Don't follow a swapped
    // link, allow a concurrent writer, or trust the earlier attributes.
    let file = File::options()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_NO_RECALL | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the file owns the live handle and info is writable for the call.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let size = (u64::from(info.nFileSizeHigh) << 32) | u64::from(info.nFileSizeLow);
    if size != bytes || !readable(info.dwFileAttributes) {
        return Err(changed());
    }
    Ok((file, info.nNumberOfLinks))
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_ARCHIVE, FILE_ATTRIBUTE_SPARSE_FILE,
    };

    #[test]
    fn cloud_flags_take_precedence_over_links_and_apply_to_directories() {
        for flag in [
            FILE_ATTRIBUTE_OFFLINE,
            FILE_ATTRIBUTE_RECALL_ON_OPEN,
            FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS,
        ] {
            assert!(placeholder(
                flag | FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT
            ));
            assert!(!readable(flag | FILE_ATTRIBUTE_ARCHIVE));
        }
        for flag in [FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_UNPINNED] {
            assert!(!placeholder(flag));
            assert!(!readable(flag));
        }
        assert!(readable(
            FILE_ATTRIBUTE_SPARSE_FILE | FILE_ATTRIBUTE_ARCHIVE
        ));
    }
}
