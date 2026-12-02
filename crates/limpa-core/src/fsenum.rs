//! Directory enumeration with each entry's metadata.
//!
//! Every scanner walks the home folder, and with `read_dir` plus one `lstat` per entry the walk is bound by system
//! calls: most of a Disk Map scan is kernel time spent in per-file lookups. On macOS this module reads a whole batch
//! of entries, with the attributes the scanners need, in one `getattrlistbulk(2)` call. Other file systems or
//! platforms that do not support it fall back to `read_dir` + `lstat`, with the same results.
//!
//! Entries are never followed: a symlink is reported as [`Kind::Symlink`]. Recursing walkers open child
//! directories with `O_NOFOLLOW`, so an entry swapped for a symlink after the listing is not entered.

use std::ffi::OsStr;
use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

/// What a directory entry is, as `lstat` would say (symlinks are not followed).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    File,
    Dir,
    Symlink,
    /// FIFOs, sockets, devices.
    Other,
}

/// One entry of a [`Dir`]. Sizes are zero where the file system does not report them.
#[derive(Debug, Clone, Copy)]
pub struct Ent {
    name_at: u32,
    name_len: u32,
    pub kind: Kind,
    pub ino: u64,
    pub nlink: u32,
    /// Bytes allocated on disk (`st_blocks * 512`); for a directory, its own allocation only.
    pub alloc: u64,
    /// Logical size of the data (`st_size`).
    pub len: u64,
    /// Modification time, unix seconds.
    pub mtime: i64,
    /// BSD flags (`st_flags`), e.g. `SF_DATALESS`.
    pub flags: u32,
    /// A directory another file system is mounted on (never entered by the scanners).
    pub mount_point: bool,
}

/// A directory's entries plus the identity of the directory itself, read from the open descriptor.
#[derive(Debug, Default)]
pub struct Dir {
    pub dev: u64,
    pub ino: u64,
    /// The directory's own allocated bytes.
    pub alloc: u64,
    pub entries: Vec<Ent>,
    names: Vec<u8>,
}

impl Dir {
    pub fn name(&self, e: &Ent) -> &OsStr {
        OsStr::from_bytes(&self.names[e.name_at as usize..(e.name_at + e.name_len) as usize])
    }

    fn push(&mut self, name: &[u8], mut e: Ent) {
        e.name_at = self.names.len() as u32;
        e.name_len = name.len() as u32;
        self.names.extend_from_slice(name);
        self.entries.push(e);
    }
}

/// File is a dataless placeholder (iCloud "Optimize Mac Storage"): its data is not on this disk.
pub const SF_DATALESS: u32 = 0x4000_0000;

/// Reads the entries of `path`. With `follow` false the last component must not be a symlink (`O_NOFOLLOW`):
/// walkers pass false for every directory they reached through a listing. Entries that vanish or cannot be
/// read while listing are left out, as `read_dir` + `lstat` would.
pub fn read_dir(path: &Path, follow: bool) -> io::Result<Dir> {
    #[cfg(target_os = "macos")]
    {
        match bulk::read_dir(path, follow) {
            Err(e) if bulk::unsupported(&e) => std_read_dir(path, follow),
            other => other,
        }
    }
    #[cfg(not(target_os = "macos"))]
    std_read_dir(path, follow)
}

/// The portable path: `read_dir` + `lstat` per entry.
pub fn std_read_dir(path: &Path, follow: bool) -> io::Result<Dir> {
    let md = if follow { fs::metadata(path)? } else { fs::symlink_metadata(path)? };
    if !md.is_dir() {
        return Err(io::Error::from_raw_os_error(libc::ENOTDIR));
    }
    let mut dir = Dir { dev: md.dev(), ino: md.ino(), alloc: md.blocks() * 512, ..Dir::default() };
    for e in fs::read_dir(path)?.filter_map(Result::ok) {
        // DirEntry::metadata does not traverse symlinks on unix.
        let Ok(m) = e.metadata() else { continue };
        let ft = m.file_type();
        let kind = if ft.is_dir() {
            Kind::Dir
        } else if ft.is_file() {
            Kind::File
        } else if ft.is_symlink() {
            Kind::Symlink
        } else {
            Kind::Other
        };
        let ent = Ent {
            name_at: 0,
            name_len: 0,
            kind,
            ino: m.ino(),
            nlink: m.nlink() as u32,
            alloc: m.blocks() * 512,
            len: m.len(),
            mtime: m.mtime(),
            flags: st_flags(&m),
            mount_point: kind == Kind::Dir && m.dev() != md.dev(),
        };
        dir.push(e.file_name().as_bytes(), ent);
    }
    Ok(dir)
}

#[cfg(target_os = "macos")]
fn st_flags(m: &fs::Metadata) -> u32 {
    use std::os::macos::fs::MetadataExt as _;
    m.st_flags()
}

#[cfg(not(target_os = "macos"))]
fn st_flags(_m: &fs::Metadata) -> u32 {
    0
}

#[cfg(target_os = "macos")]
mod bulk {
    use super::{Dir, Ent, Kind};
    use std::cell::RefCell;
    use std::ffi::CString;
    use std::io;
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;

    // <sys/attr.h> values the libc crate does not export.
    const ATTR_CMN_ERROR: u32 = 0x2000_0000;
    const DIR_MNTSTATUS_MNTPOINT: u32 = 0x1;
    // <sys/vnode.h> `enum vtype`.
    const VREG: u32 = 1;
    const VDIR: u32 = 2;
    const VLNK: u32 = 5;

    const COMMON: u32 = libc::ATTR_CMN_RETURNED_ATTRS
        | ATTR_CMN_ERROR
        | libc::ATTR_CMN_NAME
        | libc::ATTR_CMN_OBJTYPE
        | libc::ATTR_CMN_MODTIME
        | libc::ATTR_CMN_FLAGS
        | libc::ATTR_CMN_FILEID;
    const DIRATTRS: u32 = libc::ATTR_DIR_LINKCOUNT | libc::ATTR_DIR_MOUNTSTATUS | libc::ATTR_DIR_ALLOCSIZE;
    const FILEATTRS: u32 = libc::ATTR_FILE_LINKCOUNT | libc::ATTR_FILE_ALLOCSIZE | libc::ATTR_FILE_DATALENGTH;

    /// Enough for a few hundred entries per call; one per thread, reused across directories.
    const BUF_BYTES: usize = 128 * 1024;

    thread_local! {
        static BUF: RefCell<Vec<u8>> = RefCell::new(vec![0u8; BUF_BYTES]);
    }

    /// Errors after which the portable path is tried instead (a file system without bulk attribute support).
    pub(super) fn unsupported(e: &io::Error) -> bool {
        matches!(e.raw_os_error(), Some(libc::ENOTSUP | libc::EINVAL))
    }

    struct Fd(libc::c_int);

    impl Drop for Fd {
        fn drop(&mut self) {
            // SAFETY: the descriptor is owned by this guard and closed exactly once.
            unsafe { libc::close(self.0) };
        }
    }

    fn errno() -> io::Error {
        io::Error::last_os_error()
    }

    pub(super) fn read_dir(path: &Path, follow: bool) -> io::Result<Dir> {
        let c = CString::new(path.as_os_str().as_bytes()).map_err(|_| io::Error::from_raw_os_error(libc::EINVAL))?;
        let mut flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC;
        if !follow {
            flags |= libc::O_NOFOLLOW;
        }
        // SAFETY: `c` is NUL-terminated; the returned descriptor is owned by `Fd`.
        let fd = unsafe { libc::open(c.as_ptr(), flags) };
        if fd < 0 {
            return Err(errno());
        }
        let fd = Fd(fd);
        // SAFETY: zeroed stat is a valid out-parameter for fstat.
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        // SAFETY: `fd` is open and `st` is writable.
        if unsafe { libc::fstat(fd.0, &raw mut st) } != 0 {
            return Err(errno());
        }
        let mut dir = Dir { dev: st.st_dev as u64, ino: st.st_ino, alloc: st.st_blocks as u64 * 512, ..Dir::default() };
        let mut req = libc::attrlist {
            bitmapcount: libc::ATTR_BIT_MAP_COUNT,
            reserved: 0,
            commonattr: COMMON,
            volattr: 0,
            dirattr: DIRATTRS,
            fileattr: FILEATTRS,
            forkattr: 0,
        };
        BUF.with_borrow_mut(|buf| {
            let mut first = true;
            loop {
                // SAFETY: `req` describes the attributes, `buf` is writable for its full length.
                let n = unsafe {
                    libc::getattrlistbulk(fd.0, (&raw mut req).cast(), buf.as_mut_ptr().cast(), buf.len(), 0)
                };
                if n < 0 {
                    let e = errno();
                    if e.raw_os_error() == Some(libc::EINTR) {
                        continue;
                    }
                    // Unsupported on the first call means this file system needs the portable path; later errors
                    // end the listing with what was read, like an unreadable entry in `read_dir`.
                    return if first { Err(e) } else { Ok(()) };
                }
                if n == 0 {
                    return Ok(());
                }
                first = false;
                let mut off = 0usize;
                for _ in 0..n {
                    let Some(len) = rd32(buf, off).map(|l| l as usize).filter(|l| *l >= 4) else { return Ok(()) };
                    let Some(rec) = buf.get(off..off + len) else { return Ok(()) };
                    if let Some((name, ent)) = parse(rec) {
                        dir.push(name, ent);
                    }
                    off += len;
                }
            }
        })?;
        Ok(dir)
    }

    fn rd32(b: &[u8], at: usize) -> Option<u32> {
        Some(u32::from_ne_bytes(b.get(at..at + 4)?.try_into().ok()?))
    }

    fn rd64(b: &[u8], at: usize) -> Option<u64> {
        Some(u64::from_ne_bytes(b.get(at..at + 8)?.try_into().ok()?))
    }

    /// One record: `u32 length`, the returned `attribute_set_t`, then each returned attribute in bit order (common,
    /// then directory, then file), `ATTR_CMN_ERROR` right after the set. Every read is bounds-checked: a malformed
    /// record is dropped, never read past.
    fn parse(rec: &[u8]) -> Option<(&[u8], Ent)> {
        let (common, dirattr, fileattr) = (rd32(rec, 4)?, rd32(rec, 12)?, rd32(rec, 16)?);
        let mut p = 4 + 20;
        if common & ATTR_CMN_ERROR != 0 {
            let err = rd32(rec, p)?;
            p += 4;
            if err != 0 {
                return None;
            }
        }
        let mut name: &[u8] = &[];
        if common & libc::ATTR_CMN_NAME != 0 {
            let off = rd32(rec, p)? as i32;
            let len = rd32(rec, p + 4)? as usize;
            let start = p.checked_add_signed(off as isize)?;
            let raw = rec.get(start..start.checked_add(len)?)?;
            name = raw.strip_suffix(&[0]).unwrap_or(raw);
            p += 8;
        }
        if name.is_empty() || name == b"." || name == b".." || name.contains(&b'/') {
            return None;
        }
        let mut kind = Kind::Other;
        if common & libc::ATTR_CMN_OBJTYPE != 0 {
            kind = match rd32(rec, p)? {
                VREG => Kind::File,
                VDIR => Kind::Dir,
                VLNK => Kind::Symlink,
                _ => Kind::Other,
            };
            p += 4;
        }
        let mut mtime = 0i64;
        if common & libc::ATTR_CMN_MODTIME != 0 {
            mtime = rd64(rec, p)? as i64; // struct timespec: tv_sec, tv_nsec
            p += 16;
        }
        let mut flags = 0u32;
        if common & libc::ATTR_CMN_FLAGS != 0 {
            flags = rd32(rec, p)?;
            p += 4;
        }
        let mut ino = 0u64;
        if common & libc::ATTR_CMN_FILEID != 0 {
            ino = rd64(rec, p)?;
            p += 8;
        }
        let (mut nlink, mut alloc, mut len, mut mount_point) = (1u32, 0u64, 0u64, false);
        if dirattr & libc::ATTR_DIR_LINKCOUNT != 0 {
            nlink = rd32(rec, p)?;
            p += 4;
        }
        if dirattr & libc::ATTR_DIR_MOUNTSTATUS != 0 {
            mount_point = rd32(rec, p)? & DIR_MNTSTATUS_MNTPOINT != 0;
            p += 4;
        }
        if dirattr & libc::ATTR_DIR_ALLOCSIZE != 0 {
            alloc = rd64(rec, p)?;
            p += 8;
        }
        if fileattr & libc::ATTR_FILE_LINKCOUNT != 0 {
            nlink = rd32(rec, p)?;
            p += 4;
        }
        if fileattr & libc::ATTR_FILE_ALLOCSIZE != 0 {
            alloc = rd64(rec, p)?;
            p += 8;
        }
        if fileattr & libc::ATTR_FILE_DATALENGTH != 0 {
            len = rd64(rec, p)?;
        }
        let ent = Ent { name_at: 0, name_len: 0, kind, ino, nlink, alloc, len, mtime, flags, mount_point };
        Some((name, ent))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::os::unix::fs::symlink;

    fn by_name(d: &Dir) -> HashMap<Vec<u8>, Ent> {
        d.entries.iter().map(|e| (d.name(e).as_bytes().to_vec(), *e)).collect()
    }

    /// The fast path must agree with `lstat` on every field the scanners use.
    fn assert_matches_lstat(dir: &Path) {
        let fast = read_dir(dir, true).unwrap();
        let slow = std_read_dir(dir, true).unwrap();
        assert_eq!((fast.dev, fast.ino), (slow.dev, slow.ino));
        let (f, s) = (by_name(&fast), by_name(&slow));
        assert_eq!(f.len(), s.len(), "{}", dir.display());
        for (name, a) in &f {
            let b = &s[name];
            let n = String::from_utf8_lossy(name);
            assert_eq!(a.kind, b.kind, "{n}");
            assert_eq!(a.ino, b.ino, "{n}");
            assert_eq!(a.mtime, b.mtime, "{n}");
            assert_eq!(a.flags, b.flags, "{n}");
            if a.kind != Kind::Dir {
                assert_eq!(a.alloc, b.alloc, "{n}");
                assert_eq!(a.nlink, b.nlink, "{n}");
            }
            if a.kind == Kind::File {
                assert_eq!(a.len, b.len, "{n}");
            }
        }
    }

    #[test]
    fn agrees_with_lstat_on_a_mixed_directory() {
        let t = tempfile::tempdir().unwrap();
        let d = t.path();
        fs::write(d.join("small"), b"x").unwrap();
        fs::write(d.join("big"), vec![1u8; 300_000]).unwrap();
        fs::write(d.join("ünïcødé name"), b"y").unwrap();
        fs::write(d.join("tab\tand\nnewline"), b"z").unwrap();
        fs::create_dir(d.join("sub")).unwrap();
        fs::hard_link(d.join("big"), d.join("big-link")).unwrap();
        symlink(d.join("big"), d.join("link")).unwrap();
        symlink("/nonexistent", d.join("dangling")).unwrap();
        let c = std::ffi::CString::new(d.join("fifo").as_os_str().as_bytes()).unwrap();
        // SAFETY: NUL-terminated path, plain mode bits.
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        for i in 0..2000 {
            fs::write(d.join(format!("many-{i:04}-{}", "n".repeat(i % 200))), b"m").unwrap();
        }
        assert_matches_lstat(d);
        #[cfg(target_os = "macos")]
        assert!(bulk::read_dir(d, true).is_ok(), "APFS takes the bulk path, not the fallback");
        let fast = by_name(&read_dir(d, true).unwrap());
        assert_eq!(fast[b"link".as_slice()].kind, Kind::Symlink);
        assert_eq!(fast[b"fifo".as_slice()].kind, Kind::Other);
        assert_eq!(fast[b"sub".as_slice()].kind, Kind::Dir);
        assert_eq!(fast[b"big".as_slice()].nlink, 2);
        assert_eq!(fast[b"big".as_slice()].len, 300_000);
        assert!(fast.contains_key("tab\tand\nnewline".as_bytes()));
    }

    #[test]
    fn agrees_with_lstat_on_system_folders() {
        for d in ["/usr/bin", "/usr/lib", "/System/Library/CoreServices"] {
            if Path::new(d).is_dir() {
                assert_matches_lstat(Path::new(d));
            }
        }
    }

    #[test]
    fn nofollow_refuses_a_symlinked_directory() {
        let t = tempfile::tempdir().unwrap();
        fs::create_dir(t.path().join("real")).unwrap();
        symlink(t.path().join("real"), t.path().join("link")).unwrap();
        assert!(read_dir(&t.path().join("link"), false).is_err());
        assert!(read_dir(&t.path().join("link"), true).is_ok());
        assert!(read_dir(&t.path().join("missing"), true).is_err());
        assert!(read_dir(&t.path().join("real"), false).unwrap().entries.is_empty());
    }
}
