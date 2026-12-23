use semver::Version;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    ffi::c_void,
    fs::File,
    io::{self, Read, Write},
    os::windows::fs::OpenOptionsExt,
    path::Path,
    ptr::{null, null_mut},
};
use windows_sys::{Win32::Networking::WinHttp::*, w};

const LATEST: &str = "/repos/ablach-dev/blockscope/releases/latest";
const MAX_EXE: usize = 64 * 1024 * 1024;

struct Handle(*mut c_void);
impl Handle {
    fn new(p: *mut c_void) -> io::Result<Self> {
        if p.is_null() {
            Err(io::Error::last_os_error())
        } else {
            Ok(Self(p))
        }
    }
}
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            WinHttpCloseHandle(self.0);
        }
    }
}

// Use Windows' TLS and proxy settings. No browser cookies, GitHub credentials or scan data.
fn get(host: &str, path: &str, limit: usize) -> io::Result<Vec<u8>> {
    let host: Vec<u16> = host.encode_utf16().chain([0]).collect();
    let path: Vec<u16> = path.encode_utf16().chain([0]).collect();
    // Synchronous handles are closed in reverse order; buffers live through each call.
    unsafe {
        let session = Handle::new(WinHttpOpen(
            w!("Blockscope"),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            null(),
            null(),
            0,
        ))?;
        if WinHttpSetTimeouts(session.0, 5000, 5000, 10000, 15000) == 0 {
            return Err(io::Error::last_os_error());
        }
        let conn = Handle::new(WinHttpConnect(session.0, host.as_ptr(), 443, 0))?;
        let req = Handle::new(WinHttpOpenRequest(
            conn.0,
            w!("GET"),
            path.as_ptr(),
            null(),
            null(),
            null(),
            WINHTTP_FLAG_SECURE,
        ))?;
        if WinHttpSendRequest(req.0, null(), 0, null(), 0, 0, 0) == 0
            || WinHttpReceiveResponse(req.0, null_mut()) == 0
        {
            return Err(io::Error::last_os_error());
        }
        let mut code = 0u32;
        let mut len = 4;
        if WinHttpQueryHeaders(
            req.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            null(),
            (&mut code as *mut u32).cast(),
            &mut len,
            null_mut(),
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        if code != 200 {
            return Err(io::Error::other(format!("GitHub returned HTTP {code}")));
        }
        let mut bytes = Vec::new();
        let mut buf = [0u8; 32768];
        loop {
            let mut n = 0;
            if WinHttpReadData(req.0, buf.as_mut_ptr().cast(), buf.len() as u32, &mut n) == 0 {
                return Err(io::Error::last_os_error());
            }
            if n == 0 {
                return Ok(bytes);
            }
            if bytes.len() + n as usize > limit {
                return Err(io::Error::other("Release exceeds the size limit"));
            }
            bytes.extend_from_slice(&buf[..n as usize]);
        }
    }
}

pub struct Release {
    pub version: Version,
    digest: String,
    size: usize,
}
impl Release {
    fn parse(data: &Value, current: &Version) -> Option<Self> {
        if data["draft"] != false || data["prerelease"] != false {
            return None;
        }
        let version = Version::parse(data["tag_name"].as_str()?.strip_prefix('v')?).ok()?;
        if !version.pre.is_empty() || !version.build.is_empty() || version <= *current {
            return None;
        }
        let asset = data["assets"]
            .as_array()?
            .iter()
            .find(|a| a["name"] == "Blockscope.exe")?;
        let digest = asset["digest"].as_str()?.strip_prefix("sha256:")?;
        let size = usize::try_from(asset["size"].as_u64()?).ok()?;
        if !(1..=MAX_EXE).contains(&size)
            || digest.len() != 64
            || !digest.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return None;
        }
        Some(Self {
            version,
            digest: digest.to_ascii_lowercase(),
            size,
        })
    }
    pub fn latest() -> Option<Self> {
        let bytes = get("api.github.com", LATEST, 1024 * 1024).ok()?;
        Self::parse(
            &serde_json::from_slice(&bytes).ok()?,
            &Version::parse(env!("CARGO_PKG_VERSION")).ok()?,
        )
    }
    fn verify(&self, bytes: &[u8]) -> io::Result<()> {
        if bytes.len() != self.size
            || !bytes.starts_with(b"MZ")
            || format!("{:x}", Sha256::digest(bytes)) != self.digest
        {
            return Err(io::Error::other(
                "Release verification failed. Nothing was installed.",
            ));
        }
        Ok(())
    }
    // Keep this handle open through process creation, denying writes and deletion.
    pub(crate) fn verified_install(&self, path: &Path) -> io::Result<File> {
        let mut file = File::options()
            .read(true)
            .share_mode(windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ)
            .open(path)?;
        let mut hash = Sha256::new();
        let mut buffer = [0u8; 32768];
        if file.metadata()?.len() == self.size as u64 {
            loop {
                let n = file.read(&mut buffer)?;
                if n == 0 {
                    break;
                }
                hash.update(&buffer[..n]);
            }
            if format!("{:x}", hash.finalize()) == self.digest {
                return Ok(file);
            }
        }
        Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Installed file does not match the release. Blockscope will not restart.",
        ))
    }

    pub fn download(&self) -> io::Result<tempfile::NamedTempFile> {
        let path = format!(
            "/ablach-dev/blockscope/releases/download/v{}/Blockscope.exe",
            self.version
        );
        let bytes = get("github.com", &path, self.size)?;
        self.verify(&bytes)?;
        let mut file = tempfile::NamedTempFile::new()?;
        file.write_all(&bytes)?;
        file.as_file().sync_all()?;
        Ok(file)
    }
}

pub fn save_copy(source: &Path, dest: &Path) -> io::Result<()> {
    let mut out = std::fs::File::create_new(dest)?;
    io::copy(&mut std::fs::File::open(source)?, &mut out)?;
    out.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn accepts_only_new_stable_versions_and_exact_bytes() {
        let current = Version::new(1, 9, 0);
        let bytes = b"MZtest";
        let mut data = json!({"tag_name":"v1.10.0","draft":false,"prerelease":false,"assets":[{"name":"Blockscope.exe","digest":format!("sha256:{:x}",Sha256::digest(bytes)),"size":bytes.len()}]});
        let release = Release::parse(&data, &current).unwrap();
        release.verify(bytes).unwrap();
        assert!(release.verify(b"MZfake").is_err());
        assert!(release.verify(b"MZ").is_err());
        for tag in ["v1.9.0", "v1.2.0", "v2.0.0-rc.1", "v../bad"] {
            data["tag_name"] = json!(tag);
            assert!(Release::parse(&data, &current).is_none());
        }
        data["tag_name"] = json!("v2.0.0");
        data["assets"][0]["digest"] = Value::Null;
        assert!(Release::parse(&data, &current).is_none());
    }
    #[test]
    fn restart_requires_an_unchanged_installation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("update.bin");
        let bytes = b"MZtest";
        let release = Release {
            version: Version::new(1, 0, 0),
            size: bytes.len(),
            digest: format!("{:x}", Sha256::digest(bytes)),
        };
        std::fs::write(&path, bytes).unwrap();
        let guard = release.verified_install(&path).unwrap();
        assert!(std::fs::write(&path, b"MZfake").is_err());
        assert!(std::fs::remove_file(&path).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        drop(guard);
        for altered in [b"MZfake".as_slice(), b"MZ", b"MZtest-extra"] {
            std::fs::write(&path, altered).unwrap();
            assert_eq!(
                release.verified_install(&path).unwrap_err().kind(),
                io::ErrorKind::InvalidData
            );
        }
    }

    #[test]
    #[ignore = "requires a published release and network access"]
    fn published_asset_matches_github() {
        let data = get("api.github.com", LATEST, 1024 * 1024).unwrap();
        let release = Release::parse(
            &serde_json::from_slice(&data).unwrap(),
            &Version::new(0, 0, 0),
        )
        .unwrap();
        let file = release.download().unwrap();
        release
            .verify(&std::fs::read(file.path()).unwrap())
            .unwrap();
    }
}
