//! The ffmpeg inside the exe: written to `<data dir>/bin` on start, so players get one file.

use std::io;
use std::path::{Path, PathBuf};

#[cfg(bundled_ffmpeg)]
const FFMPEG: Option<&[u8]> = Some(include_bytes!(env!("LPC_FFMPEG")));
#[cfg(not(bundled_ffmpeg))]
const FFMPEG: Option<&[u8]> = None;

/// Path of the unpacked ffmpeg; `None` if this build has none inside.
pub fn ffmpeg(dir: &Path) -> io::Result<Option<PathBuf>> {
    FFMPEG.map(|b| unpack(dir, b)).transpose()
}

/// FNV-1a: only names the file; the content is compared byte by byte.
fn hash(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// One file name per version: Windows cannot replace an exe that is still running.
fn unpack(dir: &Path, bytes: &[u8]) -> io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let name = format!("ffmpeg-{:016x}.exe", hash(bytes));
    let path = dir.join(&name);
    if std::fs::read(&path).ok().as_deref() != Some(bytes) {
        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, bytes)?;
        std::fs::rename(&tmp, &path)?;
    }
    for e in std::fs::read_dir(dir)?.flatten() {
        let n = e.file_name();
        if n.to_str()
            .is_some_and(|n| n.starts_with("ffmpeg-") && n != name)
        {
            let _ = std::fs::remove_file(e.path()); // an older version; may still be in use
        }
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unpacks_repairs_and_replaces() {
        let dir = std::env::temp_dir().join(format!("lpc-bundle-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let a = unpack(&dir, b"version a").unwrap();
        assert_eq!(std::fs::read(&a).unwrap(), b"version a");
        std::fs::write(&a, b"trunc").unwrap();
        assert_eq!(unpack(&dir, b"version a").unwrap(), a);
        assert_eq!(std::fs::read(&a).unwrap(), b"version a");
        let b = unpack(&dir, b"version b").unwrap();
        assert_ne!(a, b);
        assert!(!a.exists(), "old version is removed");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
