use clipboard_win::{Clipboard, Setter, formats, raw};
use serde_json::{Value, json};
use std::{
    fs,
    os::windows::{ffi::OsStrExt, fs::MetadataExt},
    path::{Path, PathBuf},
    ptr::null_mut,
    sync::LazyLock,
};
use windows_sys::Win32::{
    Storage::FileSystem::MoveFileW,
    System::Com::CoTaskMemFree,
    UI::{Shell::*, WindowsAndMessaging::SW_SHOWNORMAL},
};

fn wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain([0]).collect()
}

// Keep the known folders themselves and their ancestors intact, including redirected folders.
fn personal_folders() -> &'static [PathBuf] {
    static DIRS: LazyLock<Vec<PathBuf>> = LazyLock::new(|| {
        [
            FOLDERID_Desktop,
            FOLDERID_Documents,
            FOLDERID_Downloads,
            FOLDERID_Music,
            FOLDERID_Pictures,
            FOLDERID_Videos,
        ]
        .iter()
        .filter_map(|id| {
            let mut p = null_mut();
            // The shell allocates a terminated UTF-16 path, owned by the caller.
            unsafe {
                if SHGetKnownFolderPath(id, 0, null_mut(), &mut p) < 0 {
                    return None;
                }
                let mut path = 0;
                while *p.add(path) != 0 {
                    path += 1;
                }
                let name = String::from_utf16(std::slice::from_raw_parts(p, path));
                CoTaskMemFree(p.cast());
                let dir = PathBuf::from(name.ok()?);
                dir.canonicalize().ok()
            }
        })
        .collect()
    });
    &DIRS
}
fn plain(path: &Path) -> PathBuf {
    let s = path.to_string_lossy();
    PathBuf::from(s.strip_prefix(r"\\?\").unwrap_or(&s))
}
fn sensitive(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "windows"
            | "program files"
            | "program files (x86)"
            | "programdata"
            | "appdata"
            | "boot"
            | "efi"
            | "recovery"
            | "system volume information"
            | "$recycle.bin"
            | "ntuser.dat"
            | "desktop.ini"
            | "bootmgr"
            | "pagefile.sys"
            | "hiberfil.sys"
            | "swapfile.sys"
            | "windowsapps"
            | "system32"
            | "documents and settings"
            | "config.msi"
            | "perflogs"
            | "msocache"
            | "bootmgr.efi"
            | "bootsect.bak"
            | "boot.ini"
            | "ntldr"
            | "ntdetect.com"
            | "system.sav"
            | "$windows.~bt"
            | "$windows.~ws"
            | "windows.old"
            | "wprestore"
            | "wpsystem"
            | "msixvc"
            | "program files (arm)"
    )
}
fn protected_reason(item: &Path) -> Option<&'static str> {
    const UNSAFE: &str = "Cannot verify this location";
    const SYSTEM: &str = "Protected system location";
    const PROFILE: &str = "Protected user folder";
    let Ok(path) = item.canonicalize() else {
        return Some(UNSAFE);
    };
    let local = plain(&path);
    if local != item
        || !matches!(local.components().next(), Some(std::path::Component::Prefix(p)) if matches!(p.kind(),std::path::Prefix::Disk(_)))
    {
        return Some(UNSAFE);
    }
    if local.parent().is_none() {
        return Some("Drive root");
    }
    if personal_folders().iter().any(|dir| dir.starts_with(&path)) {
        return Some(PROFILE);
    }
    let Ok(exe) = std::env::current_exe().and_then(fs::canonicalize) else {
        return Some(UNSAFE);
    };
    if exe.starts_with(&path) {
        return Some("Contains the running application");
    }
    // Also cover installations and user profiles on non-default volumes.
    for key in [
        "SystemRoot",
        "ProgramFiles",
        "ProgramFiles(x86)",
        "ProgramData",
        "APPDATA",
        "LOCALAPPDATA",
    ] {
        if let Some(dir) = std::env::var_os(key).and_then(|p| fs::canonicalize(p).ok()) {
            if path.starts_with(&dir) || dir.starts_with(&path) {
                return Some(SYSTEM);
            }
        }
    }
    let Some(profile) = std::env::var_os("USERPROFILE").and_then(|p| fs::canonicalize(p).ok())
    else {
        return Some(UNSAFE);
    };
    if profile.starts_with(&path) {
        return Some(PROFILE);
    }
    let in_profile = path.starts_with(&profile);
    for part in local.ancestors().take_while(|p| p.parent().is_some()) {
        let Some(name) = part.file_name().and_then(|n| n.to_str()) else {
            return Some(UNSAFE);
        };
        if sensitive(name) {
            return Some(SYSTEM);
        }
        if name.eq_ignore_ascii_case("Users") && part.components().count() == 3 && !in_profile {
            return Some(PROFILE);
        }
        let Ok(meta) = fs::symlink_metadata(part) else {
            return Some(UNSAFE);
        };
        let flags = meta.file_attributes();
        if flags & (0x400 | 4) != 0 {
            return Some(SYSTEM);
        }
        // Explorer uses the read-only bit on normal customized directories too.
        if flags & 2 != 0 || (!meta.is_dir() && flags & 1 != 0) {
            return Some("Hidden or read-only item");
        }
    }
    None
}
fn valid_name(name: &str) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    !name.is_empty()
        && !name.ends_with(['.', ' '])
        && !name
            .chars()
            .any(|c| c.is_control() || r#"<>:"/\|?*"#.contains(c))
        && !sensitive(name)
        && !matches!(
            stem.as_str(),
            "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
        )
        && !["COM", "LPT"].iter().any(|p| {
            stem.strip_prefix(p)
                .is_some_and(|s| s.len() == 1 && s.as_bytes()[0].is_ascii_digit())
        })
}
pub fn action(route: &str, item: &Path, name: &str) -> Result<Value, String> {
    let path = item.to_str().ok_or("Unsupported path")?;
    match route {
        "details" => {
            let meta = fs::symlink_metadata(item).map_err(|e| e.to_string())?;
            let modified = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_millis());
            return Ok(json!({"path":path,"protected":protected_reason(item),"modified":modified}));
        }
        "copy" | "copyPath" => {
            let _clipboard = Clipboard::new_attempts(10).map_err(|e| e.to_string())?;
            raw::empty().map_err(|e| e.to_string())?;
            if route == "copy" {
                formats::FileList.write_clipboard(&[path][..])
            } else {
                formats::Unicode.write_clipboard(&path)
            }
            .map_err(|e| e.to_string())?;
        }
        "reveal" => {
            std::process::Command::new("explorer.exe")
                .arg("/select,")
                .arg(item)
                .spawn()
                .map_err(|e| e.to_string())?;
        }
        "open" => {
            if !item.is_dir() && protected_reason(item).is_some() {
                return Err("Protected file. View it in Explorer instead.".into());
            }
            let result = unsafe {
                ShellExecuteW(
                    null_mut(),
                    windows_sys::w!("open"),
                    wide(item).as_ptr(),
                    std::ptr::null(),
                    std::ptr::null(),
                    SW_SHOWNORMAL,
                )
            };
            if result as isize <= 32 {
                return Err("Windows could not open this item.".into());
            }
        }
        "rename" | "recycle" => {
            if let Some(reason) = protected_reason(item) {
                return Err(reason.into());
            }
            if route == "rename" {
                if !valid_name(name) {
                    return Err("Choose a valid Windows file name.".into());
                }
                let dest = item.with_file_name(name);
                // MoveFileW never replaces an existing destination.
                if unsafe { MoveFileW(wide(item).as_ptr(), wide(&dest).as_ptr()) } == 0 {
                    return Err(std::io::Error::last_os_error().to_string());
                }
            } else {
                trash::delete(item).map_err(|e| e.to_string())?;
            }
        }
        _ => return Err("Unknown item action".into()),
    }
    Ok(Value::Null)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn essential_paths_are_read_only() {
        for name in [
            "SystemRoot",
            "ProgramFiles",
            "ProgramData",
            "USERPROFILE",
            "APPDATA",
            "LOCALAPPDATA",
        ] {
            let dir = PathBuf::from(std::env::var_os(name).unwrap());
            assert!(protected_reason(&dir).is_some(), "{dir:?}");
        }
        for dir in personal_folders() {
            assert!(protected_reason(&plain(dir)).is_some())
        }
        assert!(protected_reason(&std::env::current_exe().unwrap()).is_some());
    }
    #[test]
    fn rename_cannot_escape_or_use_device_names() {
        for name in [
            "",
            "..",
            r"..\file",
            r"C:\Windows",
            "a/b",
            "COM1.txt",
            "NUL",
            "aux.",
            "a:b",
            "name ",
            "Desktop.ini",
        ] {
            assert!(!valid_name(name), "{name}");
        }
        assert!(valid_name("Photos 2026"));
    }
}
