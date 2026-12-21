use clipboard_win::{Clipboard, Setter, formats, raw};
use serde_json::{Value, json};
use std::{
    fs,
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    ptr::null_mut,
};
use windows_sys::Win32::{
    Storage::FileSystem::MoveFileW,
    UI::{Shell::*, WindowsAndMessaging::SW_SHOWNORMAL},
};

fn wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain([0]).collect()
}

fn plain(path: &Path) -> PathBuf {
    let s = path.to_string_lossy();
    PathBuf::from(s.strip_prefix(r"\\?\").unwrap_or(&s))
}
// Compare canonical paths, not arbitrary component names or Explorer attributes.
fn critical_location(local: &Path, windows: &Path, profile: &Path) -> Option<&'static str> {
    const SYSTEM: &str = "Protected system location";
    if local.parent().is_none() {
        return Some("Drive root");
    }
    if local.starts_with(windows) || windows.starts_with(local) {
        return Some(SYSTEM);
    }
    if profile.starts_with(local) {
        return Some("Protected user profile");
    }
    let mut parts = local.iter().skip(2);
    let top = parts.next()?.to_str()?.to_ascii_lowercase();
    let second = parts.next();
    let third = parts.next();
    let fourth = parts.next();
    match top.as_str() {
        // Volume infrastructure is protected only at the root of a drive.
        "boot"
        | "efi"
        | "recovery"
        | "system volume information"
        | "$recycle.bin"
        | "$windows.~bt"
        | "$windows.~ws"
        | "windows.old"
        | "bootmgr"
        | "bootmgr.efi"
        | "bootsect.bak"
        | "boot.ini"
        | "ntldr"
        | "ntdetect.com"
        | "pagefile.sys"
        | "hiberfil.sys"
        | "swapfile.sys" => return Some(SYSTEM),
        "windows"
            if local
                .ancestors()
                .find(|p| p.components().count() == 3)
                .is_some_and(|dir| {
                    dir.join(r"System32\config\SYSTEM")
                        .try_exists()
                        .unwrap_or(true)
                }) =>
        {
            return Some(SYSTEM);
        }
        "users" if third.is_none() => return Some("Protected user profile"),
        "users" if third.is_some_and(|s| s.eq_ignore_ascii_case("ntuser.dat")) => {
            return Some(SYSTEM);
        }
        "users" if fourth.is_none() && third.is_some_and(|s| s.eq_ignore_ascii_case("AppData")) => {
            return Some("Protected profile root");
        }
        "program files" | "program files (x86)" | "program files (arm)" | "programdata"
            if second.is_none() =>
        {
            return Some(SYSTEM);
        }
        _ => {}
    }
    if let Ok(rel) = local.strip_prefix(profile) {
        let hive = Path::new(r"AppData\Local\Microsoft\Windows\UsrClass.dat");
        if rel.as_os_str().eq_ignore_ascii_case("NTUSER.DAT") || hive.starts_with(rel) {
            return Some(SYSTEM);
        }
    }
    None
}

fn protected_reason(item: &Path) -> Option<&'static str> {
    const UNSAFE: &str = "Cannot verify this location";
    let Ok(path) = item.canonicalize() else {
        return Some(UNSAFE);
    };
    let local = plain(&path);
    if local != item
        || !matches!(local.components().next(),Some(std::path::Component::Prefix(p)) if matches!(p.kind(),std::path::Prefix::Disk(_)))
    {
        return Some(UNSAFE);
    }
    let resolve = |key: &str| {
        std::env::var_os(key)
            .and_then(|p| fs::canonicalize(p).ok())
            .map(|p| plain(&p))
    };
    let (Some(windows), Some(profile)) = (resolve("SystemRoot"), resolve("USERPROFILE")) else {
        return Some(UNSAFE);
    };
    if let Some(reason) = critical_location(&local, &windows, &profile) {
        return Some(reason);
    }
    // These containers are structural, but applications and caches inside them are not.
    for key in [
        "ProgramFiles",
        "ProgramFiles(x86)",
        "ProgramData",
        "APPDATA",
        "LOCALAPPDATA",
    ] {
        if let Some(base) = resolve(key) {
            if base.starts_with(&local) {
                return Some("Protected container root");
            }
        }
    }
    let Ok(exe) = std::env::current_exe().and_then(fs::canonicalize) else {
        return Some(UNSAFE);
    };
    if exe.starts_with(&path) {
        return Some("Contains the running application");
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
        && !matches!(
            stem.as_str(),
            "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
        )
        && !["COM", "LPT"].iter().any(|p| {
            stem.strip_prefix(p)
                .is_some_and(|s| s.len() == 1 && s.as_bytes()[0].is_ascii_digit())
        })
}
pub(crate) fn copy_files(items: &[crate::tree::BatchItem]) -> Result<(), String> {
    let paths = items
        .iter()
        .map(|item| item.path.to_str().ok_or("Unsupported path"))
        .collect::<Result<Vec<_>, _>>()?;
    let _clipboard = Clipboard::new_attempts(10).map_err(|e| e.to_string())?;
    raw::empty().map_err(|e| e.to_string())?;
    formats::FileList
        .write_clipboard(paths.as_slice())
        .map_err(|e| e.to_string())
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
        let windows = PathBuf::from(std::env::var_os("SystemRoot").unwrap());
        assert!(protected_reason(&windows.join("System32")).is_some());
        assert!(protected_reason(&windows.join(r"System32\kernel32.dll")).is_some());
        assert!(protected_reason(&std::env::current_exe().unwrap()).is_some());
    }
    #[test]
    fn checks_critical_paths_not_matching_names() {
        let check = |s: &str| {
            critical_location(
                Path::new(s),
                Path::new(r"C:\Windows"),
                Path::new(r"C:\Users\Alice"),
            )
        };
        for path in [
            r"C:\Windows\System32",
            r"C:\EFI\Microsoft\Boot",
            r"C:\$WINDOWS.~BT",
            r"C:\$Windows.~bt\Sources\Rollback",
            r"D:\$WINDOWS.~WS\Sources",
            r"C:\Windows.old\Windows",
            r"D:\Boot\BCD",
            r"C:\Users\Alice\NTUSER.DAT",
            r"C:\Users",
            r"C:\Users\Alice",
            r"C:\pagefile.sys",
        ] {
            assert!(check(path).is_some(), "{path}");
        }
        for path in [
            r"C:\Program Files\Games",
            r"C:\ProgramData\Example\cache",
            r"C:\Users\Alice\AppData\Local\Temp",
            r"C:\Users\Alice\Downloads",
            r"D:\Projects\Windows\System32",
            r"D:\Backups\Boot",
            r"D:\Backups\$WINDOWS.~BT",
            r"C:\Windows.old-project",
            r"C:\WindowsTools",
        ] {
            assert_eq!(check(path), None, "{path}");
        }
    }
    #[test]
    fn ordinary_nested_folders_are_editable() {
        let temp = tempfile::tempdir().unwrap();
        let parent = temp.path().join(r"Windows\System32\AppData");
        fs::create_dir_all(&parent).unwrap();
        let parent = plain(&parent.canonicalize().unwrap());
        assert_eq!(protected_reason(&parent), None);
        action("rename", &parent, "Recovery").unwrap();
        assert!(parent.with_file_name("Recovery").is_dir());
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
        ] {
            assert!(!valid_name(name), "{name}");
        }
        assert!(valid_name("Photos 2026"));
    }
}
