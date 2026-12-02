use std::collections::HashSet;
use std::fs::{self, Metadata};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use rayon::prelude::*;

use crate::fsenum;

type Seen = Mutex<HashSet<(u64, u64)>>;

/// Bytes actually allocated on disk under `path` (st_blocks * 512), which is
/// what removal frees. Symlinks are not followed, other devices are not
/// entered, and hard links are counted once. Unreadable entries count as 0.
pub fn alloc_size(path: &Path, cancel: &AtomicBool) -> u64 {
    let Ok(md) = fs::symlink_metadata(path) else { return 0 };
    if !md.is_dir() {
        return own_bytes(&md);
    }
    let seen = Mutex::new(HashSet::new());
    walk(path, md.dev(), own_bytes(&md), &seen, cancel)
}

/// Allocated bytes of a single entry's own inode (no recursion).
pub fn own_bytes(md: &Metadata) -> u64 {
    md.blocks() * 512
}

/// Sandboxed app containers: every lookup inside them is checked by the sandbox, and concurrent lookups
/// serialize badly (measured: a 16k-file WhatsApp container took 6 s in parallel vs 1.3 s sequentially).
pub(crate) fn in_app_container(path: &Path) -> bool {
    let s = path.as_os_str().as_encoded_bytes();
    let has = |needle: &[u8]| s.windows(needle.len()).any(|w| w == needle);
    has(b"/Library/Containers/") || has(b"/Library/Group Containers/")
}

/// A multiply-linked file counts the first time its (device, inode) is met.
fn first_link(dev: u64, e: &fsenum::Ent, seen: &Seen) -> bool {
    e.nlink <= 1 || seen.lock().unwrap_or_else(|p| p.into_inner()).insert((dev, e.ino))
}

/// One listing per directory (a single bulk call on APFS, see [`fsenum`]); files are summed inline and
/// subdirectories walked in parallel, except inside app containers. `own` is the directory's own allocation as
/// its parent saw it, kept when the directory cannot be listed.
fn walk(path: &Path, dev: u64, own: u64, seen: &Seen, cancel: &AtomicBool) -> u64 {
    if cancel.load(Ordering::Relaxed) {
        return 0;
    }
    let Ok(dir) = fsenum::read_dir(path, false) else { return own };
    if dir.dev != dev {
        return 0;
    }
    let mut total = dir.alloc;
    let mut dirs = Vec::new();
    for e in &dir.entries {
        match e.kind {
            fsenum::Kind::Dir if !e.mount_point => dirs.push((path.join(dir.name(e)), e.alloc)),
            fsenum::Kind::Dir => {}
            _ if first_link(dev, e, seen) => total += e.alloc,
            _ => {}
        }
    }
    let sub = |(p, own): &(PathBuf, u64)| walk(p, dev, *own, seen, cancel);
    total + if in_app_container(path) { dirs.iter().map(sub).sum::<u64>() } else { dirs.par_iter().map(sub).sum() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn write(path: &Path, bytes: usize) {
        let mut f = fs::File::create(path).unwrap();
        f.write_all(&vec![7u8; bytes]).unwrap();
        f.sync_all().unwrap();
    }

    #[test]
    fn counts_allocated_bytes_recursively() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("sub")).unwrap();
        write(&dir.path().join("a"), 100_000);
        write(&dir.path().join("sub/b"), 200_000);
        let size = alloc_size(dir.path(), &AtomicBool::new(false));
        assert!(size >= 300_000, "{size}");
        assert!(size < 400_000, "{size}");
    }

    #[test]
    fn hard_links_counted_once() {
        let dir = tempfile::tempdir().unwrap();
        write(&dir.path().join("a"), 500_000);
        fs::hard_link(dir.path().join("a"), dir.path().join("b")).unwrap();
        let size = alloc_size(dir.path(), &AtomicBool::new(false));
        assert!(size < 700_000, "hard link double-counted: {size}");
    }

    #[test]
    fn symlinks_not_followed() {
        let outside = tempfile::tempdir().unwrap();
        write(&outside.path().join("big"), 1_000_000);
        let dir = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), dir.path().join("link")).unwrap();
        let size = alloc_size(dir.path(), &AtomicBool::new(false));
        assert!(size < 100_000, "followed symlink: {size}");
    }

    #[test]
    fn cancelled_returns_zero_and_missing_is_zero() {
        let dir = tempfile::tempdir().unwrap();
        write(&dir.path().join("a"), 100_000);
        assert_eq!(alloc_size(dir.path(), &AtomicBool::new(true)), 0);
        assert_eq!(alloc_size(&dir.path().join("nope"), &AtomicBool::new(false)), 0);
    }
}
