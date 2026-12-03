//! Disk Map: a size tree of a folder or volume for the bubble map.
//!
//! Sizes follow [`crate::size::alloc_size`]: allocated bytes, symlinks not followed, other devices not entered,
//! hard links counted once, unreadable entries count as 0. To keep memory bounded on large homes, every
//! directory gets a node, files below [`SMALL_FILE_BYTES`] are folded into one synthetic "small files" node per
//! directory, and packages (`.app`, `.photoslibrary`, ...) are leaves sized as a whole.
//!
//! The tree is stored as a flat arena in breadth-first order: the children of a node are contiguous and already
//! sorted by size (descending), so [`LensTree::children`] is a slice lookup. Paths are never stored, only names;
//! a path is rebuilt by walking up the parents.

use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::{OsStr, OsString};
use std::fs::{self, DirEntry, Metadata};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use rayon::prelude::*;
use serde::Serialize;

use crate::clutter::{self, Cand, VOLUME_RESERVED};
use crate::disk::disk_info;
use crate::fsenum::{self, Ent, Kind as FsKind};
use crate::model::Progress;
use crate::settings::LARGE_FILE_MB_DEFAULT;
use crate::size::own_bytes;
use crate::sizestats::{Distribution, Histogram};

/// Files whose allocated size is below this are folded into the directory's "small files" node (1 MB, decimal).
pub const SMALL_FILE_BYTES: u64 = 1_000_000;

/// The walk keeps a compact record for every eligible file of at least this size (100 KB, decimal): the smallest
/// size any Files category looks at (duplicates and similar images). Large and old uses at least
/// `LARGE_FILE_MB_MIN` MB, so it is always covered. Files in `~/Downloads` are also kept below it (see [`Zone`]).
pub const CANDIDATE_MIN_BYTES: u64 = 100_000;

/// Directories that are a single document or library to the user; leaves in the tree.
const PACKAGE_EXTS: &[&str] = &[
    "app",
    "photoslibrary",
    "photolibrary",
    "musiclibrary",
    "tvlibrary",
    "imovielibrary",
    "fcpbundle",
    "logicx",
    "band",
    "bundle",
    "framework",
    "plugin",
    "kext",
    "xcodeproj",
    "xcworkspace",
    "xcarchive",
    "pkg",
    "mpkg",
    "rtfd",
    "pages",
    "numbers",
    "key",
    "lrlibrary",
    "lrdata",
    "aplibrary",
    "sparsebundle",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// A directory whose children are in the tree.
    Dir,
    /// A file of at least the folding threshold.
    File,
    /// A package folder, sized as a whole and never opened.
    Package,
    /// Synthetic node: every file below the threshold in one directory.
    Small,
}

const NO_PARENT: u32 = u32::MAX;

struct Data {
    name: Box<OsStr>,
    parent: u32,
    first_child: u32,
    n_children: u32,
    /// Files inside (the file count for a "Small" node).
    items: u32,
    size: u64,
    ino: u64,
    kind: Kind,
}

/// A regular file the walk kept for the Files categories (see [`CANDIDATE_MIN_BYTES`]). The path is the directory
/// node's path plus `name`; nothing else about the file is stored.
pub(crate) struct FileRec {
    /// Node id of the containing directory.
    pub(crate) dir: u32,
    pub(crate) name: Box<OsStr>,
    pub(crate) alloc: u64,
    pub(crate) len: u64,
    pub(crate) ino: u64,
    pub(crate) mtime: i64,
    /// Inside `~/Downloads` (home scope only).
    pub(crate) downloads: bool,
}

/// The Files categories rules relative to the scanned root: what the walk may record. Not every root has them
/// (see [`scope_for`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Scope {
    /// The home folder: top-level `Library` is skipped and `Downloads` is flagged.
    pub home: bool,
    /// An external volume: its reserved top-level folders are skipped.
    pub volume: bool,
}

/// The Files categories scope of `root`; `None` for a Time Machine disk or a volume on the boot device (the same
/// places `clutter::volumes_in` leaves out), where no file may be offered for removal.
pub fn scope_for(root: &Root) -> Option<Scope> {
    if root.is_volume {
        if clutter::is_backup_volume(&root.path) {
            return None;
        }
        let dev = fs::metadata(&root.path).ok()?.dev();
        if fs::metadata("/").ok().map(|m| m.dev()) == Some(dev) {
            return None;
        }
    }
    Some(Scope { home: !root.is_volume, volume: root.is_volume })
}

/// Read-only view of one tree node. `path` is for display; use [`LensTree::path_of`] to act on a node.
#[derive(Debug, Clone, Serialize)]
pub struct Node {
    pub id: u32,
    pub parent: Option<u32>,
    pub name: String,
    pub path: String,
    pub size: u64,
    pub is_dir: bool,
    pub kind: Kind,
    pub items: u32,
}

pub struct LensTree {
    nodes: Vec<Data>,
    root_path: PathBuf,
    dev: u64,
    /// Sizes of every regular file the walk saw (measured before small files are folded), so it lives and dies
    /// with the tree.
    distribution: Distribution,
    /// Candidate files for the Files categories, grouped by directory in ascending directory id.
    files: Vec<FileRec>,
    /// The rules `files` was collected under; `None` when the root has no categories.
    scope: Option<Scope>,
}

impl LensTree {
    pub const ROOT: u32 = 0;

    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    pub fn root_path(&self) -> &Path {
        &self.root_path
    }

    /// File-size distribution of the walk that built this tree.
    pub fn distribution(&self) -> &Distribution {
        &self.distribution
    }

    /// Whether the Files categories can be worked out from this tree.
    pub fn has_categories(&self) -> bool {
        self.scope.is_some() && !self.nodes.is_empty()
    }

    /// The rules the walk recorded candidates under.
    pub fn scope(&self) -> Option<Scope> {
        self.scope
    }

    /// Files kept for the categories.
    pub fn candidate_count(&self) -> usize {
        self.files.len()
    }

    /// Bytes held by the tree: the arena, the candidate records and the name buffers.
    pub fn heap_bytes(&self) -> usize {
        self.nodes.capacity() * size_of::<Data>()
            + self.nodes.iter().map(|n| n.name.len()).sum::<usize>()
            + self.files.capacity() * size_of::<FileRec>()
            + self.files.iter().map(|f| f.name.len()).sum::<usize>()
    }

    /// The kept files accepted by `keep`, with their paths rebuilt. Records of one directory are contiguous, so the
    /// directory path is built once per directory.
    pub(crate) fn candidates(&self, keep: impl Fn(&FileRec) -> bool) -> Vec<Cand> {
        let mut out = Vec::new();
        let mut cached: Option<(u32, PathBuf)> = None;
        for f in self.files.iter().filter(|f| keep(f)) {
            if cached.as_ref().is_none_or(|(d, _)| *d != f.dir) {
                let Some(dir) = self.path_of(f.dir) else { continue };
                cached = Some((f.dir, dir));
            }
            let Some((_, dir)) = &cached else { continue };
            out.push(Cand {
                path: dir.join(&*f.name),
                alloc: f.alloc,
                len: f.len,
                dev: self.dev,
                ino: f.ino,
                mtime: f.mtime,
            });
        }
        out
    }

    fn display_name(&self, d: &Data, id: u32) -> String {
        match d.kind {
            Kind::Small if d.items == 1 => "1 arquivo pequeno".to_string(),
            Kind::Small => format!("{} arquivos pequenos", group_digits(d.items)),
            _ if id == Self::ROOT => self
                .root_path
                .file_name()
                .map_or_else(|| self.root_path.to_string_lossy().into_owned(), |n| n.to_string_lossy().into_owned()),
            _ => d.name.to_string_lossy().into_owned(),
        }
    }

    pub fn node(&self, id: u32) -> Option<Node> {
        let d = self.nodes.get(id as usize)?;
        let path = match d.kind {
            Kind::Small => self.path_of(d.parent)?,
            _ => self.path_of(id)?,
        };
        Some(Node {
            id,
            parent: (d.parent != NO_PARENT).then_some(d.parent),
            name: self.display_name(d, id),
            path: path.to_string_lossy().into_owned(),
            size: d.size,
            is_dir: matches!(d.kind, Kind::Dir | Kind::Package),
            kind: d.kind,
            items: d.items,
        })
    }

    /// Direct children, largest first (the synthetic small-files node competes by size like any other).
    pub fn children(&self, id: u32) -> Vec<Node> {
        let Some(d) = self.nodes.get(id as usize) else { return Vec::new() };
        (d.first_child..d.first_child + d.n_children).filter_map(|c| self.node(c)).collect()
    }

    pub fn child_count(&self, id: u32) -> usize {
        self.nodes.get(id as usize).map_or(0, |d| d.n_children as usize)
    }

    pub fn kind(&self, id: u32) -> Option<Kind> {
        self.nodes.get(id as usize).map(|d| d.kind)
    }

    pub fn size(&self, id: u32) -> Option<u64> {
        self.nodes.get(id as usize).map(|d| d.size)
    }

    /// Filesystem path of a real node (not the synthetic small-files node, which has none).
    pub fn path_of(&self, id: u32) -> Option<PathBuf> {
        let mut names: Vec<&OsStr> = Vec::new();
        let mut cur = id;
        loop {
            let d = self.nodes.get(cur as usize)?;
            if d.kind == Kind::Small {
                return None;
            }
            if d.parent == NO_PARENT {
                break;
            }
            names.push(&d.name);
            cur = d.parent;
        }
        let mut p = self.root_path.clone();
        p.extend(names.into_iter().rev());
        Some(p)
    }

    /// (device, inode) recorded by the scan; removal uses it to refuse a path that now names another file.
    pub fn ident(&self, id: u32) -> Option<(u64, u64)> {
        let d = self.nodes.get(id as usize)?;
        (d.kind != Kind::Small).then_some((self.dev, d.ino))
    }

    /// Root-first chain of node ids ending at `id` (inclusive).
    pub fn ancestors(&self, id: u32) -> Vec<u32> {
        let mut chain = Vec::new();
        let mut cur = id;
        while let Some(d) = self.nodes.get(cur as usize) {
            chain.push(cur);
            if d.parent == NO_PARENT {
                break;
            }
            cur = d.parent;
        }
        chain.reverse();
        chain
    }

    /// Drops duplicates, unknown ids, and every node whose ancestor is also in the set, so a folder and its
    /// contents are never removed twice. Input order is kept.
    pub fn prune_nested(&self, ids: &[u32]) -> Vec<u32> {
        let set: HashSet<u32> = ids.iter().copied().filter(|&i| (i as usize) < self.nodes.len()).collect();
        let mut seen = HashSet::new();
        ids.iter()
            .copied()
            .filter(|i| set.contains(i) && seen.insert(*i))
            .filter(|&i| {
                let mut cur = self.nodes[i as usize].parent;
                while cur != NO_PARENT {
                    if set.contains(&cur) {
                        return false;
                    }
                    cur = self.nodes[cur as usize].parent;
                }
                true
            })
            .collect()
    }
}

fn group_digits(n: u32) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push('.');
        }
        out.push(c);
    }
    out
}

/// A scannable starting point: the home folder or a mounted external volume.
#[derive(Debug, Clone, Serialize)]
pub struct Root {
    pub name: String,
    pub path: PathBuf,
    pub is_volume: bool,
    pub total: u64,
    pub used: u64,
}

/// Home plus every mounted volume under `/Volumes` except the boot disk's alias (it canonicalizes to "/").
pub fn roots(home: &Path) -> Vec<Root> {
    roots_in(home, Path::new("/Volumes"))
}

pub fn roots_in(home: &Path, volumes: &Path) -> Vec<Root> {
    let mut out = Vec::new();
    let capacity = |p: &Path| disk_info(p).map_or((0, 0), |d| (d.total, d.used));
    let (total, used) = capacity(home);
    let home_name = home.file_name().map_or_else(|| "Início".to_string(), |n| n.to_string_lossy().into_owned());
    out.push(Root { name: home_name, path: home.to_path_buf(), is_volume: false, total, used });

    let Ok(rd) = fs::read_dir(volumes) else { return out };
    let mut vols: Vec<_> = rd.filter_map(Result::ok).collect();
    vols.sort_by_key(DirEntry::file_name);
    for e in vols {
        let Ok(real) = fs::canonicalize(e.path()) else { continue };
        if real == Path::new("/") || !fs::metadata(&real).is_ok_and(|m| m.is_dir()) {
            continue;
        }
        let (total, used) = capacity(&real);
        out.push(Root { name: e.file_name().to_string_lossy().into_owned(), path: real, is_volume: true, total, used });
    }
    out
}

struct Built {
    name: OsString,
    size: u64,
    ino: u64,
    kind: Kind,
    items: u32,
    children: Vec<Built>,
}

struct RawFile {
    name: Box<OsStr>,
    alloc: u64,
    len: u64,
    ino: u64,
    mtime: i64,
    downloads: bool,
}

/// Which Files rules apply to an entry, inherited from its parent directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Zone {
    /// Hidden, top-level `Library`, a reserved volume folder, a package or outside the scope: nothing recorded.
    Off,
    Files,
    /// `~/Downloads` and below: small files are recorded too.
    Downloads,
}

struct Ctx<'a> {
    dev: u64,
    small_below: u64,
    /// (device, inode) of multiply-linked files already counted.
    seen: Mutex<HashSet<(u64, u64)>>,
    found: AtomicU64,
    hist: &'a Histogram,
    p: &'a Progress,
    scope: Option<Scope>,
    /// Candidate files, each with the inode of its directory. They are kept outside `Built` on purpose: a `Built`
    /// exists for every directory and big file until the flatten (a million on a large home), so even an empty
    /// per-directory field would cost tens of megabytes. A directory's inode is unique on the one device walked.
    files: Mutex<Vec<(u64, RawFile)>>,
}

impl Ctx<'_> {
    /// True the first time a multiply-linked file is met (always true for single links).
    fn first_link(&self, e: &Ent) -> bool {
        e.nlink <= 1 || self.seen.lock().unwrap_or_else(|p| p.into_inner()).insert((self.dev, e.ino))
    }

    /// Zone of the entry `name` inside a directory of zone `zone`; `top` for the direct children of the root.
    fn child_zone(&self, zone: Zone, name: &OsStr, kind: FsKind, top: bool) -> Zone {
        let bytes = name.as_bytes();
        if bytes.first() == Some(&b'.') {
            return Zone::Off;
        }
        let Some(scope) = self.scope.filter(|_| top) else { return zone };
        if bytes == b"Library" || (scope.volume && VOLUME_RESERVED.iter().any(|r| r.as_bytes() == bytes)) {
            Zone::Off
        } else if scope.home && kind == FsKind::Dir && bytes == b"Downloads" {
            Zone::Downloads
        } else {
            zone
        }
    }
}

/// Builds the size tree under `root`; check `p.cancelled()` afterwards: a cancelled build is partial.
pub fn build(root: &Path, p: &Progress) -> LensTree {
    build_measured(root, p, u64::from(LARGE_FILE_MB_DEFAULT) * 1_000_000)
}

/// Like [`build`], with the user's large-file size (bytes) as the distribution's threshold.
pub fn build_measured(root: &Path, p: &Progress, large_bytes: u64) -> LensTree {
    build_full(root, p, SMALL_FILE_BYTES, large_bytes, Some(PLAIN_SCOPE))
}

pub fn build_with(root: &Path, p: &Progress, small_below: u64) -> LensTree {
    build_full(root, p, small_below, u64::from(LARGE_FILE_MB_DEFAULT) * 1_000_000, Some(PLAIN_SCOPE))
}

/// Like [`build_measured`], also keeping the candidate files of the Files categories under `scope` (`None`: none).
pub fn build_scan(root: &Path, p: &Progress, large_bytes: u64, scope: Option<Scope>) -> LensTree {
    build_full(root, p, SMALL_FILE_BYTES, large_bytes, scope)
}

/// What the plain builders record under: the rules of a folder that is neither home nor volume (no `Downloads`).
const PLAIN_SCOPE: Scope = Scope { home: false, volume: false };

fn build_full(root: &Path, p: &Progress, small_below: u64, large_bytes: u64, scope: Option<Scope>) -> LensTree {
    let hist = Histogram::new(large_bytes);
    let md = fs::symlink_metadata(root).ok().filter(Metadata::is_dir);
    let dev = md.as_ref().map_or(0, MetadataExt::dev);
    let built = md.and_then(|md| {
        let ctx = Ctx {
            dev,
            small_below,
            seen: Mutex::new(HashSet::new()),
            found: AtomicU64::new(0),
            hist: &hist,
            p,
            scope,
            files: Mutex::new(Vec::new()),
        };
        let zone = if scope.is_some() { Zone::Files } else { Zone::Off };
        let built = walk_dir(root, md.ino(), own_bytes(&md), zone, true, &ctx)?;
        Some(flatten(built, root, ctx.files.into_inner().unwrap_or_else(|p| p.into_inner())))
    });
    let (nodes, mut files) = built.unwrap_or_default();
    // A cancelled walk is partial: it offers no candidates.
    let scope = if p.cancelled() {
        files = Vec::new();
        None
    } else {
        scope
    };
    LensTree { nodes, root_path: root.to_path_buf(), dev, distribution: hist.summary(), files, scope }
}

/// A directory node. `ino` and `own` are what the parent's listing reported, kept when the directory cannot be
/// listed; `None` when it is on another device (a mount point the listing did not flag).
fn walk_dir(path: &Path, ino: u64, own: u64, zone: Zone, top: bool, ctx: &Ctx) -> Option<Built> {
    let mut b = Built { name: OsString::new(), size: own, ino, kind: Kind::Dir, items: 0, children: Vec::new() };
    if ctx.p.cancelled() {
        return Some(b);
    }
    ctx.p.report(path, ctx.found.load(Ordering::Relaxed));
    let Ok(dir) = fsenum::read_dir(path, false) else { return Some(b) };
    if dir.dev != ctx.dev {
        return None;
    }
    b.size = dir.alloc;
    // Files are classified inline (no system call left to make for them); directories are walked in parallel.
    let (mut small_n, mut small_bytes, mut found) = (0u32, 0u64, 0u64);
    let mut subdirs = Vec::new();
    let mut batch = ctx.hist.batch();
    let mut files: Vec<RawFile> = Vec::new();
    for e in &dir.entries {
        let child_zone = ctx.child_zone(zone, dir.name(e), e.kind, top);
        match e.kind {
            FsKind::Dir if e.mount_point => {}
            FsKind::Dir => subdirs.push((e, child_zone)),
            kind => {
                // Recorded before the hard-link check: a link first met where nothing is recorded (a hidden
                // folder) must not hide a link that is eligible. Duplicates dedup inodes later; Large lists every
                // link, as its own walk did.
                if child_zone != Zone::Off
                    && kind == FsKind::File
                    && e.flags & fsenum::SF_DATALESS == 0
                    && (e.alloc >= CANDIDATE_MIN_BYTES || (child_zone == Zone::Downloads && e.alloc > 0))
                {
                    files.push(RawFile {
                        name: dir.name(e).into(),
                        alloc: e.alloc,
                        len: e.len,
                        ino: e.ino,
                        mtime: e.mtime,
                        downloads: child_zone == Zone::Downloads,
                    });
                }
                if !ctx.first_link(e) {
                    continue;
                }
                found += e.alloc;
                // Logical and allocated size of every regular file, before small ones are folded. A dataless
                // iCloud placeholder holds no data on this disk and is not a file of this size.
                if kind == FsKind::File && e.flags & fsenum::SF_DATALESS == 0 {
                    batch.add(e.len, e.alloc);
                }
                if kind == FsKind::File && e.alloc >= ctx.small_below {
                    b.size += e.alloc;
                    b.items += 1;
                    let name = dir.name(e).to_os_string();
                    b.children.push(Built {
                        name,
                        size: e.alloc,
                        ino: e.ino,
                        kind: Kind::File,
                        items: 1,
                        children: Vec::new(),
                    });
                } else {
                    small_n += 1;
                    small_bytes += e.alloc;
                }
            }
        }
    }
    drop(batch);
    if !files.is_empty() {
        ctx.files.lock().unwrap_or_else(|p| p.into_inner()).extend(files.into_iter().map(|f| (ino, f)));
    }
    ctx.found.fetch_add(found, Ordering::Relaxed);
    let sub = |&(e, zone): &(&Ent, Zone)| -> Option<Built> {
        let child = path.join(dir.name(e));
        let mut n = if is_package(&child) {
            let (size, items) = measure(&child, e.alloc, ctx)?;
            Built { name: OsString::new(), size, ino: e.ino, kind: Kind::Package, items, children: Vec::new() }
        } else {
            walk_dir(&child, e.ino, e.alloc, zone, false, ctx)?
        };
        n.name = dir.name(e).to_os_string();
        Some(n)
    };
    let nodes: Vec<Built> = if crate::size::in_app_container(path) {
        subdirs.iter().filter_map(sub).collect()
    } else {
        subdirs.par_iter().filter_map(sub).collect()
    };
    for n in nodes {
        b.size += n.size;
        b.items += n.items;
        b.children.push(n);
    }
    if small_n > 0 {
        b.size += small_bytes;
        b.items += small_n;
        b.children.push(Built {
            name: OsString::new(),
            size: small_bytes,
            ino: 0,
            kind: Kind::Small,
            items: small_n,
            children: Vec::new(),
        });
    }
    Some(b)
}

/// Total allocated bytes and file count under a package, sharing the hard-link set with the main walk. `None`
/// when the package sits on another device.
fn measure(path: &Path, own: u64, ctx: &Ctx) -> Option<(u64, u32)> {
    if ctx.p.cancelled() {
        return Some((0, 0));
    }
    let Ok(dir) = fsenum::read_dir(path, false) else { return Some((own, 0)) };
    if dir.dev != ctx.dev {
        return None;
    }
    let (mut bytes, mut items) = (0u64, 0u32);
    let mut subdirs = Vec::new();
    let mut batch = ctx.hist.batch();
    for e in &dir.entries {
        match e.kind {
            FsKind::Dir if e.mount_point => {}
            FsKind::Dir => subdirs.push(path.join(dir.name(e))),
            _ if ctx.first_link(e) => {
                bytes += e.alloc;
                items += 1;
                if e.kind == FsKind::File && e.flags & fsenum::SF_DATALESS == 0 {
                    batch.add(e.len, e.alloc);
                }
            }
            _ => {}
        }
    }
    drop(batch);
    ctx.found.fetch_add(bytes, Ordering::Relaxed);
    let (sb, si) =
        subdirs.par_iter().filter_map(|p| measure(p, 0, ctx)).reduce(|| (0, 0), |a, b| (a.0 + b.0, a.1 + b.1));
    Some((dir.alloc + bytes + sb, items + si))
}

fn is_package(path: &Path) -> bool {
    path.extension().is_some_and(|e| {
        let e = e.to_string_lossy().to_lowercase();
        PACKAGE_EXTS.contains(&e.as_str())
    })
}

/// Breadth-first flatten: children of a node get consecutive ids, largest first. The candidate files move into one
/// vector, in ascending directory id (directories are queued in id order).
fn flatten(root: Built, root_path: &Path, raw: Vec<(u64, RawFile)>) -> (Vec<Data>, Vec<FileRec>) {
    let mut by_dir: HashMap<u64, Vec<RawFile>> = HashMap::new();
    for (ino, f) in raw {
        by_dir.entry(ino).or_default().push(f);
    }
    let mut nodes = vec![Data {
        name: root_path.file_name().unwrap_or(OsStr::new("/")).into(),
        parent: NO_PARENT,
        first_child: 0,
        n_children: 0,
        items: root.items,
        size: root.size,
        ino: root.ino,
        kind: Kind::Dir,
    }];
    let mut files: Vec<FileRec> = Vec::new();
    let mut queue: VecDeque<(u32, Vec<Built>, Vec<RawFile>)> = VecDeque::new();
    queue.push_back((0, root.children, by_dir.remove(&root.ino).unwrap_or_default()));
    while let Some((parent, mut kids, raw)) = queue.pop_front() {
        files.extend(raw.into_iter().map(|f| FileRec {
            dir: parent,
            name: f.name,
            alloc: f.alloc,
            len: f.len,
            ino: f.ino,
            mtime: f.mtime,
            downloads: f.downloads,
        }));
        kids.sort_by(|a, b| b.size.cmp(&a.size).then_with(|| a.name.as_bytes().cmp(b.name.as_bytes())));
        let first = nodes.len() as u32;
        if !kids.is_empty() {
            nodes[parent as usize].first_child = first;
            nodes[parent as usize].n_children = kids.len() as u32;
        }
        for (i, k) in kids.into_iter().enumerate() {
            nodes.push(Data {
                name: k.name.into_boxed_os_str(),
                parent,
                first_child: 0,
                n_children: 0,
                items: k.items,
                size: k.size,
                ino: k.ino,
                kind: k.kind,
            });
            let own = if k.kind == Kind::Dir { by_dir.remove(&k.ino).unwrap_or_default() } else { Vec::new() };
            if !k.children.is_empty() || !own.is_empty() {
                queue.push_back((first + i as u32, k.children, own));
            }
        }
    }
    nodes.shrink_to_fit();
    files.shrink_to_fit();
    (nodes, files)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::size::alloc_size;
    use std::io::Write;
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    const KB64: usize = 64 * 1024;
    const SMALL: u64 = 100_000;

    fn write(path: &Path, bytes: usize) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut f = fs::File::create(path).unwrap();
        f.write_all(&vec![7u8; bytes]).unwrap();
        f.sync_all().unwrap();
    }

    fn tmp() -> (tempfile::TempDir, PathBuf) {
        let t = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(t.path()).unwrap().join("root");
        fs::create_dir_all(&root).unwrap();
        (t, root)
    }

    fn tree(root: &Path) -> LensTree {
        build_with(root, &Progress::silent(), SMALL)
    }

    fn find(t: &LensTree, parent: u32, name: &str) -> Node {
        t.children(parent).into_iter().find(|n| n.name == name).unwrap_or_else(|| panic!("no {name}"))
    }

    #[test]
    fn sizes_match_alloc_size_for_every_directory() {
        let (_t, root) = tmp();
        write(&root.join("a/big1.bin"), 4 * KB64);
        write(&root.join("a/tiny.txt"), 1000);
        write(&root.join("a/b/big2.bin"), 6 * KB64);
        write(&root.join("a/b/c/x.txt"), 10);
        write(&root.join("z/y.bin"), 3 * KB64);
        fs::create_dir_all(root.join("empty")).unwrap();
        let t = tree(&root);
        let no_cancel = AtomicBool::new(false);
        assert_eq!(t.size(0), Some(alloc_size(&root, &no_cancel)));
        let mut dirs = 0;
        for id in 0..t.len() as u32 {
            if t.kind(id) == Some(Kind::Dir) {
                let path = t.path_of(id).unwrap();
                assert_eq!(t.size(id), Some(alloc_size(&path, &no_cancel)), "{path:?}");
                dirs += 1;
            }
        }
        assert_eq!(dirs, 6, "root, a, a/b, a/b/c, z, empty");
        assert_eq!(t.node(0).unwrap().items, 5);
    }

    #[test]
    fn small_files_fold_into_one_node_per_directory() {
        let (_t, root) = tmp();
        write(&root.join("d/big.bin"), 4 * KB64);
        for i in 0..5 {
            write(&root.join(format!("d/s{i}.txt")), 2000);
        }
        write(&root.join("only-small/one.txt"), 2000);
        let t = tree(&root);
        let d = find(&t, 0, "d");
        let kids = t.children(d.id);
        assert_eq!(kids.len(), 2, "{kids:?}");
        let small = kids.iter().find(|n| n.kind == Kind::Small).unwrap();
        assert_eq!(small.name, "5 arquivos pequenos");
        assert_eq!(small.items, 5);
        assert!(!small.is_dir);
        assert_eq!(small.parent, Some(d.id));
        assert_eq!(small.path, d.path, "synthetic node shows its folder");
        assert!(t.path_of(small.id).is_none() && t.ident(small.id).is_none());
        let big = kids.iter().find(|n| n.kind == Kind::File).unwrap();
        assert_eq!(big.name, "big.bin");
        assert_eq!(d.size, big.size + small.size + own_bytes(&fs::metadata(root.join("d")).unwrap()));
        let one = t.children(find(&t, 0, "only-small").id);
        assert_eq!(one.len(), 1);
        assert_eq!(one[0].name, "1 arquivo pequeno");
        // Folding keeps the tree small: 1 root + d + only-small + big + two synthetic nodes.
        assert_eq!(t.len(), 6);
    }

    #[test]
    fn children_are_sorted_by_size_descending() {
        let (_t, root) = tmp();
        write(&root.join("a.bin"), 2 * KB64);
        write(&root.join("b.bin"), 5 * KB64);
        write(&root.join("c/c.bin"), 3 * KB64);
        let t = tree(&root);
        let sizes: Vec<u64> = t.children(0).iter().map(|n| n.size).collect();
        assert!(sizes.windows(2).all(|w| w[0] >= w[1]), "{sizes:?}");
        assert_eq!(t.children(0)[0].name, "b.bin");
    }

    #[test]
    fn packages_are_leaves_sized_as_a_whole() {
        let (_t, root) = tmp();
        write(&root.join("Foo.APP/Contents/MacOS/foo"), 8 * KB64);
        write(&root.join("Foo.APP/Contents/Resources/r.dat"), 2 * KB64);
        write(&root.join("Lib.photoslibrary/original.jpg"), 4 * KB64);
        let t = tree(&root);
        let app = find(&t, 0, "Foo.APP");
        assert_eq!(app.kind, Kind::Package);
        assert!(app.is_dir && t.children(app.id).is_empty());
        assert_eq!(app.size, alloc_size(&root.join("Foo.APP"), &AtomicBool::new(false)));
        assert_eq!(app.items, 2);
        assert_eq!(find(&t, 0, "Lib.photoslibrary").kind, Kind::Package);
        assert_eq!(t.size(0), Some(alloc_size(&root, &AtomicBool::new(false))));
        // Node count: root + two packages.
        assert_eq!(t.len(), 3);
    }

    #[test]
    fn symlinks_are_not_followed_and_hard_links_count_once() {
        let outside = tempfile::tempdir().unwrap();
        write(&outside.path().join("big"), 20 * KB64);
        let (_t, root) = tmp();
        std::os::unix::fs::symlink(outside.path(), root.join("linkdir")).unwrap();
        std::os::unix::fs::symlink(outside.path().join("big"), root.join("linkfile")).unwrap();
        write(&root.join("a.bin"), 8 * KB64);
        fs::hard_link(root.join("a.bin"), root.join("b.bin")).unwrap();
        let t = tree(&root);
        let names: Vec<String> = t.children(0).iter().map(|n| n.name.clone()).collect();
        assert!(!names.iter().any(|n| n == "linkdir" || n == "linkfile"), "{names:?}");
        let big: Vec<_> = t.children(0).into_iter().filter(|n| n.kind == Kind::File).collect();
        assert_eq!(big.len(), 1, "hard link counted twice: {big:?}");
        assert!(t.size(0).unwrap() < 12 * KB64 as u64);
        assert_eq!(t.size(0), Some(alloc_size(&root, &AtomicBool::new(false))));
    }

    #[test]
    fn path_ident_ancestors_and_prune() {
        let (_t, root) = tmp();
        write(&root.join("a/b/f.bin"), 4 * KB64);
        write(&root.join("a/g.bin"), 4 * KB64);
        write(&root.join("h.bin"), 4 * KB64);
        let t = tree(&root);
        let a = find(&t, 0, "a");
        let b = find(&t, a.id, "b");
        let f = find(&t, b.id, "f.bin");
        let g = find(&t, a.id, "g.bin");
        let h = find(&t, 0, "h.bin");
        assert_eq!(t.path_of(f.id), Some(root.join("a/b/f.bin")));
        assert_eq!(f.path, root.join("a/b/f.bin").to_string_lossy());
        assert_eq!(t.path_of(0), Some(root.clone()));
        let md = fs::metadata(root.join("a/b/f.bin")).unwrap();
        assert_eq!(t.ident(f.id), Some((md.dev(), md.ino())));
        assert_eq!(t.ancestors(f.id), vec![0, a.id, b.id, f.id]);
        assert_eq!(t.prune_nested(&[f.id, a.id, h.id, a.id, g.id, 9999]), vec![a.id, h.id]);
        assert_eq!(t.prune_nested(&[f.id, g.id]), vec![f.id, g.id]);
        assert!(t.node(9999).is_none() && t.children(9999).is_empty());
    }

    #[test]
    fn cancelled_build_stops_and_progress_is_reported() {
        let (_t, root) = tmp();
        write(&root.join("a/b/x.bin"), 4 * KB64);
        let calls = Arc::new(AtomicU64::new(0));
        let c = calls.clone();
        let p = Progress::new(Arc::new(AtomicBool::new(false)), move |_, _| {
            c.fetch_add(1, Ordering::Relaxed);
        });
        let t = build_with(&root, &p, SMALL);
        assert_eq!(calls.load(Ordering::Relaxed), 3, "root, a, a/b");
        assert_eq!(t.len(), 4);

        let cancelled = Progress::new(Arc::new(AtomicBool::new(true)), |_, _| {});
        let t = build_with(&root, &cancelled, SMALL);
        assert_eq!(t.len(), 1);
    }

    #[test]
    fn missing_or_file_root_gives_empty_tree() {
        let (_t, root) = tmp();
        assert!(tree(&root.join("nope")).is_empty());
        write(&root.join("f"), 10);
        assert!(tree(&root.join("f")).is_empty());
    }

    #[test]
    fn roots_list_home_and_skip_boot_alias() {
        let (_t, home) = tmp();
        let volumes = home.parent().unwrap().join("Volumes");
        fs::create_dir_all(volumes.join("Externo")).unwrap();
        std::os::unix::fs::symlink("/", volumes.join("Macintosh HD")).unwrap();
        fs::write(volumes.join("arquivo"), b"x").unwrap();
        let roots = roots_in(&home, &volumes);
        let names: Vec<_> = roots.iter().map(|r| (r.name.as_str(), r.is_volume)).collect();
        assert_eq!(names, [("root", false), ("Externo", true)]);
        assert_eq!(roots[1].path, volumes.join("Externo"));
        assert!(roots[0].total > 0 && roots[0].used <= roots[0].total);
        assert_eq!(roots_in(&home, &home.join("missing")).len(), 1);
    }

    #[test]
    fn distribution_counts_every_file_the_walk_sees() {
        let (_t, root) = tmp();
        write(&root.join("a/big.bin"), 4 * KB64);
        write(&root.join("a/tiny.txt"), 1000);
        write(&root.join("a/.hidden"), 500);
        write(&root.join("a/empty"), 0);
        write(&root.join("a/b/other.bin"), 3 * KB64);
        write(&root.join("a/b/h.bin"), 2 * KB64);
        fs::hard_link(root.join("a/b/h.bin"), root.join("z-link.bin")).unwrap();
        // Inside a package: leaves of the tree, but still files on disk.
        write(&root.join("Foo.app/Contents/x.dat"), 700);
        std::os::unix::fs::symlink(root.join("a/big.bin"), root.join("sym")).unwrap();
        let t = tree(&root);
        let d = t.distribution();
        let logical = (4 * KB64 + 1000 + 500 + 3 * KB64 + 2 * KB64 + 700) as u64;
        assert_eq!(d.files, 7, "big, tiny, .hidden, empty, other, h (once), x.dat");
        assert_eq!(d.logical_bytes, logical);
        assert_eq!(d.empty, 1);
        assert_eq!(d.largest, 4 * KB64 as u64);
        assert_eq!(d.threshold, u64::from(LARGE_FILE_MB_DEFAULT) * 1_000_000);
        let custom = build_measured(&root, &Progress::silent(), 100_000);
        assert_eq!(custom.distribution().threshold, 100_000);
        assert_eq!(custom.distribution().files, d.files);
    }

    #[test]
    fn distribution_of_an_empty_directory_is_all_zeros() {
        let (_t, root) = tmp();
        let d = tree(&root).distribution().clone();
        assert_eq!((d.files, d.bytes, d.logical_bytes, d.mean, d.median, d.largest), (0, 0, 0, 0, 0, 0));
        for v in [d.top1_share, d.top10_share, d.gini] {
            assert!(v.is_finite() && v == 0.0);
        }
        // A root that cannot be read has no tree and an empty distribution.
        assert_eq!(tree(&root.join("nope")).distribution().files, 0);
    }

    #[test]
    fn digit_grouping_matches_pt_br() {
        assert_eq!(group_digits(7), "7");
        assert_eq!(group_digits(1234), "1.234");
        assert_eq!(group_digits(1_234_567), "1.234.567");
    }

    // ---- candidates for the Files categories ----

    use std::collections::BTreeSet;

    const BIG: usize = 150_000;

    fn cand_paths(t: &LensTree) -> BTreeSet<PathBuf> {
        t.candidates(|_| true).into_iter().map(|c| c.path).collect()
    }

    fn candidate_fixture(root: &Path) {
        write(&root.join("a/big.bin"), BIG);
        write(&root.join("a/small.txt"), 50_000);
        write(&root.join(".hidden/big.bin"), BIG);
        write(&root.join("a/.h.bin"), BIG);
        write(&root.join("Library/big.bin"), BIG);
        write(&root.join("x/Library/big.bin"), BIG);
        write(&root.join("Foo.app/Contents/big.bin"), BIG);
        write(&root.join("Downloads/tiny.txt"), 10);
        write(&root.join("Downloads/.h"), 10);
        write(&root.join("Downloads/sub/mid.bin"), BIG);
        // One link under a hidden folder, one under `a`: the visible one must be kept whichever is met first.
        write(&root.join(".hidden/link.bin"), BIG);
        fs::hard_link(root.join(".hidden/link.bin"), root.join("a/link.bin")).unwrap();
        std::os::unix::fs::symlink(root.join("a/big.bin"), root.join("a/sym")).unwrap();
    }

    #[test]
    fn candidate_size_floor_is_the_smallest_any_category_uses() {
        assert_eq!(CANDIDATE_MIN_BYTES, clutter::DUP_MIN_BYTES.min(clutter::IMAGE_MIN_BYTES));
        assert!(CANDIDATE_MIN_BYTES <= u64::from(crate::settings::LARGE_FILE_MB_MIN) * 1_000_000);
    }

    #[test]
    fn candidates_follow_the_files_walk_rules() {
        let (_t, root) = tmp();
        candidate_fixture(&root);
        let p = Progress::silent();
        let walked: BTreeSet<PathBuf> = clutter::walk_files(&root, true, &|_, e| e.alloc >= CANDIDATE_MIN_BYTES, &p)
            .into_iter()
            .map(|c| c.path)
            .collect();
        assert!(walked.contains(&root.join("a/big.bin")) && walked.contains(&root.join("a/link.bin")));

        // A plain folder: exactly what the old standalone Files walk found, nothing flagged as downloads.
        let plain = build_scan(&root, &p, 1, Some(Scope { home: false, volume: false }));
        assert_eq!(cand_paths(&plain), walked);
        assert!(plain.files.iter().all(|f| !f.downloads));
        assert!(plain.has_categories());

        // The home: the same plus every non-empty file of `Downloads`, flagged.
        let home = build_scan(&root, &p, 1, Some(Scope { home: true, volume: false }));
        let mut want = walked.clone();
        want.insert(root.join("Downloads/tiny.txt"));
        assert_eq!(cand_paths(&home), want);
        let flagged: BTreeSet<PathBuf> = home.candidates(|f| f.downloads).into_iter().map(|c| c.path).collect();
        let expect: BTreeSet<PathBuf> =
            ["Downloads/tiny.txt", "Downloads/sub/mid.bin"].iter().map(|r| root.join(r)).collect();
        assert_eq!(flagged, expect);
        assert_eq!(home.candidate_count(), want.len());

        // Not recorded, yet part of the map (the sizes are unchanged by the records).
        for gone in [".hidden", "Library", "Foo.app"] {
            assert!(find(&home, 0, gone).size > 0, "{gone} is in the map");
        }
        for hidden in [
            ".hidden/big.bin",
            "a/.h.bin",
            "Library/big.bin",
            "Foo.app/Contents/big.bin",
            "a/small.txt",
            "Downloads/.h",
            "a/sym",
        ] {
            assert!(!want.contains(&root.join(hidden)), "{hidden}");
        }
        assert!(want.contains(&root.join("x/Library/big.bin")), "only the top-level Library is skipped");
        assert_eq!(home.size(0), Some(alloc_size(&root, &AtomicBool::new(false))));
        // Identity is kept for the removal checks.
        for c in home.candidates(|_| true) {
            let md = fs::symlink_metadata(&c.path).unwrap();
            assert_eq!((c.dev, c.ino, c.len), (md.dev(), md.ino(), md.len()), "{:?}", c.path);
        }
    }

    #[test]
    fn a_link_in_a_hidden_folder_does_not_hide_the_visible_one() {
        // Repeated: the walk visits siblings in parallel, so either link may be met first.
        for _ in 0..20 {
            let (_t, root) = tmp();
            write(&root.join(".hidden/link.bin"), BIG);
            fs::hard_link(root.join(".hidden/link.bin"), root.join("a-link.bin")).unwrap();
            let t = build_scan(&root, &Progress::silent(), 1, Some(Scope { home: true, volume: false }));
            assert_eq!(cand_paths(&t), BTreeSet::from([root.join("a-link.bin")]));
            assert_eq!(t.size(0), Some(alloc_size(&root, &AtomicBool::new(false))), "still counted once");
        }
    }

    #[test]
    fn volume_scope_skips_reserved_top_level_folders_only() {
        let (_t, root) = tmp();
        for f in ["Users/x.bin", ".Trashes/x.bin", "Library/y.bin", "System/z.bin", "a/Users/x.bin", "keep.bin"] {
            write(&root.join(f), BIG);
        }
        let t = build_scan(&root, &Progress::silent(), 1, Some(Scope { home: false, volume: true }));
        assert_eq!(cand_paths(&t), BTreeSet::from([root.join("a/Users/x.bin"), root.join("keep.bin")]));
        assert!(t.files.iter().all(|f| !f.downloads));
        // On a volume a top-level `Downloads` is an ordinary folder.
        write(&root.join("Downloads/t.txt"), 10);
        let t = build_scan(&root, &Progress::silent(), 1, Some(Scope { home: false, volume: true }));
        assert!(!cand_paths(&t).contains(&root.join("Downloads/t.txt")));
    }

    #[test]
    fn scope_follows_the_root_kind() {
        let (_t, root) = tmp();
        let home = Root { name: "h".into(), path: root.clone(), is_volume: false, total: 0, used: 0 };
        assert_eq!(scope_for(&home), Some(Scope { home: true, volume: false }));
        let mut vol = Root { is_volume: true, ..home.clone() };
        write(&root.join("Backups.backupdb/x"), 10);
        assert_eq!(scope_for(&vol), None, "Time Machine disk");
        vol.path = root.join("missing");
        assert_eq!(scope_for(&vol), None, "unreadable volume");
    }

    #[test]
    fn no_scope_or_a_cancelled_walk_keeps_no_candidates() {
        let (_t, root) = tmp();
        candidate_fixture(&root);
        let none = build_scan(&root, &Progress::silent(), 1, None);
        assert_eq!((none.candidate_count(), none.has_categories()), (0, false));
        assert_eq!(none.size(0), tree(&root).size(0), "the map itself is the same");
        let cancelled = Progress::new(Arc::new(AtomicBool::new(true)), |_, _| {});
        let t = build_scan(&root, &cancelled, 1, Some(Scope { home: true, volume: false }));
        assert_eq!((t.candidate_count(), t.has_categories()), (0, false));
    }

    #[test]
    fn heap_bytes_counts_the_candidate_records() {
        let (_t, root) = tmp();
        candidate_fixture(&root);
        let p = Progress::silent();
        let without = build_scan(&root, &p, 1, None);
        let with = build_scan(&root, &p, 1, Some(Scope { home: true, volume: false }));
        assert!(with.candidate_count() > 0);
        assert!(
            with.heap_bytes() >= without.heap_bytes() + with.candidate_count() * size_of::<FileRec>(),
            "{} vs {}",
            with.heap_bytes(),
            without.heap_bytes()
        );
    }

    /// Manual benchmark on the real home: `cargo test -p limpa-core --release real_home -- --ignored --nocapture`.
    #[test]
    #[ignore = "scans the real home folder"]
    fn real_home_build_time_and_memory() {
        let home = std::env::home_dir().unwrap();
        let rss = || {
            // SAFETY: getrusage only writes into the struct we pass.
            let mut u: libc::rusage = unsafe { std::mem::zeroed() };
            unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut u) };
            u.ru_maxrss as f64 / 1e6
        };
        let start = std::time::Instant::now();
        let t = build(&home, &Progress::silent());
        let secs = start.elapsed().as_secs_f64();
        println!(
            "lens: {secs:.1}s nodes={} files={} size={:.1}GB tree={:.1}MB peak_rss={:.1}MB",
            t.len(),
            t.node(0).unwrap().items,
            t.size(0).unwrap() as f64 / 1e9,
            t.heap_bytes() as f64 / 1e6,
            rss()
        );
    }
}
