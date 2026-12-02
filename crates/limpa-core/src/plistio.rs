//! Bounded property-list reads. Plists under `~/Library` and inside app bundles are written by other programs: a
//! FIFO named `Info.plist` would block a scan thread forever and a multi-gigabyte file would exhaust memory (the
//! release build aborts on panic, so an allocation failure ends the app).

use std::fs::{self, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

/// Bigger than any real Info.plist, launch agent or preferences file.
pub const MAX_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Debug)]
pub enum PlistError {
    /// Could not be opened or read (missing, no permission, I/O error).
    Io(io::Error),
    /// Not a regular file, or larger than [`MAX_BYTES`].
    Unsuitable,
    /// Read fine but is not a property list the `plist` crate accepts.
    Parse(plist::Error),
}

/// Reads and parses `path`. The open never blocks (`O_NONBLOCK`), and the file must be a regular file no larger
/// than [`MAX_BYTES`] by `fstat` of the opened descriptor, so a swap after the check is caught too.
pub fn read(path: &Path) -> Result<plist::Value, PlistError> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(path)
        .map_err(PlistError::Io)?;
    let md = file.metadata().map_err(PlistError::Io)?;
    if !md.is_file() || md.len() > MAX_BYTES {
        return Err(PlistError::Unsuitable);
    }
    let mut buf = Vec::with_capacity(md.len() as usize);
    (&file).take(MAX_BYTES + 1).read_to_end(&mut buf).map_err(PlistError::Io)?;
    if buf.len() as u64 > MAX_BYTES {
        return Err(PlistError::Unsuitable);
    }
    plist::Value::from_reader(io::Cursor::new(buf)).map_err(PlistError::Parse)
}

/// [`read`] for callers that only need the value.
pub fn value(path: &Path) -> Option<plist::Value> {
    read(path).ok()
}

/// Whether `path` is definitely gone: `ENOENT`/`ENOTDIR`, not merely unreadable. A program inside a folder this
/// process may not list (TCC, permissions, a locked volume) must never be taken as missing.
pub fn is_missing(path: &Path) -> bool {
    match fs::symlink_metadata(path) {
        Ok(_) => false,
        Err(e) => e.kind() == io::ErrorKind::NotFound || e.raw_os_error() == Some(libc::ENOTDIR),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_plist_and_refuses_non_files() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("a.plist");
        let mut d = plist::Dictionary::new();
        d.insert("k".into(), plist::Value::String("v".into()));
        plist::Value::Dictionary(d).to_file_xml(&p).unwrap();
        assert_eq!(value(&p).unwrap().as_dictionary().unwrap().get("k").unwrap().as_string(), Some("v"));
        assert!(matches!(read(t.path()), Err(PlistError::Unsuitable)), "a directory");
        fs::write(t.path().join("bad.plist"), b"not a plist").unwrap();
        assert!(matches!(read(&t.path().join("bad.plist")), Err(PlistError::Parse(_))));
        assert!(matches!(read(&t.path().join("none.plist")), Err(PlistError::Io(_))));
    }

    #[test]
    fn a_fifo_does_not_block() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("Info.plist");
        let c = std::ffi::CString::new(p.as_os_str().as_encoded_bytes()).unwrap();
        // SAFETY: NUL-terminated path, plain mode bits.
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        assert!(matches!(read(&p), Err(PlistError::Unsuitable)));
    }

    #[test]
    fn missing_means_not_found_only() {
        let t = tempfile::tempdir().unwrap();
        assert!(is_missing(&t.path().join("nope")));
        assert!(is_missing(&t.path().join("nope/deeper")));
        assert!(!is_missing(t.path()));
        let f = t.path().join("file");
        fs::write(&f, b"x").unwrap();
        assert!(is_missing(&f.join("child")), "ENOTDIR: a file where a folder was expected");
    }
}
