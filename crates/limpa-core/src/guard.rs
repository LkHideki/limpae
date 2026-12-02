use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};

use crate::model::Policy;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GuardError {
    NotAbsolute,
    Traversal,
    Missing,
    /// The path is, or contains, a location that must never be removed.
    Protected,
    /// The path lies inside a subtree that must never be touched.
    Forbidden,
    OutsideRoot,
    InvalidRoot,
    /// The path now names a different file than the one the scan found.
    Changed,
}

impl fmt::Display for GuardError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NotAbsolute => "caminho não é absoluto",
            Self::Traversal => "caminho contém '..' ou '.'",
            Self::Missing => "item não existe mais",
            Self::Protected => "local protegido",
            Self::Forbidden => "dentro de área proibida",
            Self::OutsideRoot => "fora da área permitida",
            Self::InvalidRoot => "raiz de limpeza inválida",
            Self::Changed => "o item mudou desde a análise; analise de novo",
        })
    }
}

impl std::error::Error for GuardError {}

const SYSTEM_PROTECTED: &[&str] = &[
    "/",
    "/System",
    "/Library",
    "/Applications",
    "/Users",
    "/usr",
    "/bin",
    "/sbin",
    "/private",
    "/etc",
    "/var",
    "/opt",
    "/Volumes",
    "/cores",
    "/dev",
];

const HOME_PROTECTED: &[&str] = &[
    "Library",
    "Library/Caches",
    "Library/Logs",
    "Library/Application Support",
    "Library/Preferences",
    "Library/Containers",
    "Library/Group Containers",
    "Library/Developer",
    "Library/Developer/Xcode",
    "Library/Developer/Xcode/DerivedData",
    "Library/Developer/Xcode/iOS DeviceSupport",
    "Library/Developer/CoreSimulator",
    "Library/LaunchAgents",
    "Library/Saved Application State",
    "Library/HTTPStorages",
    "Library/WebKit",
    "Library/Application Scripts",
    "Desktop",
    "Documents",
    "Downloads",
    "Pictures",
    "Movies",
    "Music",
    "Public",
    "Applications",
    ".Trash",
    ".npm",
    ".cargo",
    ".gradle",
];

/// Subtrees where nothing may be removed, whatever the policy.
const HOME_FORBIDDEN: &[&str] = &[
    "Library/Keychains",
    "Library/Mobile Documents",
    "Library/CloudStorage",
    "Library/Mail",
    "Library/Messages",
    "Library/Photos",
    "Library/Application Support/AddressBook",
    "Library/Application Support/com.apple.TCC",
    // Limpae's own state: the action log, the undo journal and the settings that hold the ignore list.
    "Library/Logs/Limpae",
    "Library/Application Support/br.com.limpae",
    ".ssh",
    ".gnupg",
];

/// Folders that hold the user's own files. Junk is regenerable by definition, so a junk root that resolves into
/// one of these (e.g. a cache folder symlinked into Documents) is not a junk root.
const HOME_USER_CONTENT: &[&str] = &["Desktop", "Documents", "Downloads", "Pictures", "Movies", "Music", "Public"];

const APP_ROOTS: &[&str] = &["/Applications"];

/// Top-level entries of an external volume that hold system or backup state, never user data to clean.
const VOLUME_RESERVED: &[&str] = &[
    "System",
    "Library",
    "private",
    "usr",
    "bin",
    "sbin",
    "Users",
    "Applications",
    "cores",
    ".Trashes",
    ".Spotlight-V100",
    ".fseventsd",
    ".DocumentRevisions-V100",
    ".TemporaryItems",
    ".MobileBackups",
    "Backups.backupdb",
];

/// The `/Volumes/<name>` root of a separately mounted (external or secondary) volume holding `real`. The boot
/// volume's alias in /Volumes canonicalizes to "/", so it never matches.
fn external_volume(real: &Path) -> Option<PathBuf> {
    let name = real.strip_prefix("/Volumes").ok()?.components().next()?;
    let root = Path::new("/Volumes").join(name);
    let dev = fs::symlink_metadata(&root).ok().filter(|m| m.is_dir())?.dev();
    (dev != fs::metadata("/").ok()?.dev()).then_some(root)
}

/// A Time Machine network backup: a `.backupbundle`, or a `.sparsebundle` carrying Time Machine's machine id. Such
/// images sit on a share without the `Backups.backupdb` marker [`is_backup_volume`] looks for.
fn in_time_machine_bundle(real: &Path) -> bool {
    real.ancestors().any(|a| {
        let ext = a.extension().map(|e| e.to_string_lossy().to_ascii_lowercase());
        match ext.as_deref() {
            Some("backupbundle") => true,
            Some("sparsebundle") => fs::symlink_metadata(a.join("com.apple.TimeMachine.MachineID.plist")).is_ok(),
            _ => false,
        }
    })
}

/// Time Machine destinations are never touched, whatever is inside.
fn is_backup_volume(root: &Path) -> bool {
    ["Backups.backupdb", ".timemachine", ".com.apple.timemachine.donotpresent"]
        .iter()
        .any(|m| fs::symlink_metadata(root.join(m)).is_ok())
}

/// User data on an external volume: below its root, outside reserved top-level folders, not a backup disk.
fn volume_user_data(real: &Path, root: &Path) -> bool {
    let Ok(rel) = real.strip_prefix(root) else { return false };
    let Some(first) = rel.components().next() else { return false };
    !VOLUME_RESERVED.iter().any(|r| first.as_os_str() == *r) && !is_backup_volume(root)
}

/// Direct child of the user's own trash on an external volume (`<root>/.Trashes/<uid>/<entry>`).
fn volume_trash_entry(real: &Path, root: &Path, uid: u32) -> bool {
    real.parent() == Some(root.join(".Trashes").join(uid.to_string()).as_path()) && !is_backup_volume(root)
}

/// The account's home folder from the user database (`getpwuid_r`), not from `$HOME`: every removal boundary is
/// drawn around it, and an environment variable (`HOME=/` from a launcher or script) must not widen it. `None` when
/// the record is missing or names `/` or something that is not a directory.
pub fn account_home() -> Option<PathBuf> {
    use std::ffi::CStr;
    use std::os::unix::ffi::OsStrExt;
    let mut buf = vec![0 as libc::c_char; 16 * 1024];
    // SAFETY: zeroed passwd is a valid out-parameter; getpwuid_r fills it with pointers into `buf`.
    let mut pw: libc::passwd = unsafe { std::mem::zeroed() };
    let mut res: *mut libc::passwd = std::ptr::null_mut();
    // SAFETY: all pointers are valid for the sizes passed; `res` is set to `&pw` on success, null otherwise.
    let rc = unsafe { libc::getpwuid_r(current_uid(), &raw mut pw, buf.as_mut_ptr(), buf.len(), &raw mut res) };
    if rc != 0 || res.is_null() || pw.pw_dir.is_null() {
        return None;
    }
    // SAFETY: on success pw_dir points to a NUL-terminated string inside `buf`, which outlives this borrow.
    let dir = PathBuf::from(std::ffi::OsStr::from_bytes(unsafe { CStr::from_ptr(pw.pw_dir) }.to_bytes()));
    (dir.is_absolute() && dir != Path::new("/") && fs::metadata(&dir).is_ok_and(|m| m.is_dir())).then_some(dir)
}

fn current_uid() -> u32 {
    // SAFETY: getuid has no preconditions and cannot fail.
    unsafe { libc::getuid() }
}

/// Last line of defence before anything is removed. Every removal goes
/// through [`Guard::check`] at removal time, not at scan time, so state that
/// changed in between (e.g. a directory swapped for a symlink) is caught.
#[derive(Debug, Clone)]
pub struct Guard {
    home: PathBuf,
    protected: Vec<PathBuf>,
    forbidden: Vec<PathBuf>,
    user_content: Vec<PathBuf>,
    app_roots: Vec<PathBuf>,
    trash: PathBuf,
}

/// The on-disk spelling of `path`'s last component, read without following it (`FSOPT_NOFOLLOW`). APFS and HFS+
/// are usually case- and normalization-insensitive, so `~/library` opens `~/Library`; protected-path checks compare
/// bytes and must see the name as stored. `None` when the name cannot be read (the caller then keeps its own).
#[cfg(target_os = "macos")]
fn on_disk_name(path: &Path) -> Option<OsString> {
    use std::ffi::CString;
    use std::os::unix::ffi::{OsStrExt, OsStringExt};

    #[repr(C)]
    struct NameBuf {
        length: u32,
        name: libc::attrreference_t,
        bytes: [u8; 1024 + 8], // NAME_MAX UTF-8 bytes (255 UTF-16 units can need up to 765) plus NUL, with room
    }
    let c = CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut req = libc::attrlist {
        bitmapcount: libc::ATTR_BIT_MAP_COUNT,
        reserved: 0,
        commonattr: libc::ATTR_CMN_NAME,
        volattr: 0,
        dirattr: 0,
        fileattr: 0,
        forkattr: 0,
    };
    // SAFETY: plain-old-data buffer; zeroed is a valid bit pattern.
    let mut buf: NameBuf = unsafe { std::mem::zeroed() };
    // SAFETY: `c` is NUL-terminated, `req` and `buf` are valid for the sizes passed; FSOPT_NOFOLLOW keeps a symlink
    // item from being resolved.
    let rc = unsafe {
        libc::getattrlist(
            c.as_ptr(),
            (&raw mut req).cast(),
            (&raw mut buf).cast(),
            std::mem::size_of::<NameBuf>(),
            libc::FSOPT_NOFOLLOW,
        )
    };
    if rc != 0 {
        return None;
    }
    let base = std::mem::offset_of!(NameBuf, name);
    let start = base.checked_add_signed(buf.name.attr_dataoffset as isize)?;
    let len = buf.name.attr_length as usize;
    let total = (buf.length as usize).min(std::mem::size_of::<NameBuf>());
    // SAFETY: reading the struct as bytes; bounds are checked against what the kernel reported and the buffer size.
    let raw = unsafe { std::slice::from_raw_parts((&raw const buf).cast::<u8>(), total) };
    let name = raw.get(start..start.checked_add(len)?)?;
    let name = name.strip_suffix(&[0]).unwrap_or(name);
    (!name.is_empty() && !name.contains(&b'/')).then(|| OsString::from_vec(name.to_vec()))
}

#[cfg(not(target_os = "macos"))]
fn on_disk_name(_path: &Path) -> Option<OsString> {
    None
}

/// Byte-wise `starts_with` ignoring ASCII case, as a second line behind [`on_disk_name`] for names it cannot read.
pub(crate) fn starts_with_nocase(path: &Path, prefix: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let (p, q) = (path.as_os_str().as_bytes(), prefix.as_os_str().as_bytes());
    p.len() >= q.len()
        && p[..q.len()].eq_ignore_ascii_case(q)
        && (p.len() == q.len() || p[q.len()] == b'/' || q.last() == Some(&b'/'))
}

fn canon(p: &Path) -> PathBuf {
    fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
}

impl Guard {
    pub fn new(home: &Path) -> Self {
        let home = canon(home);
        let mut protected: Vec<PathBuf> = SYSTEM_PROTECTED.iter().map(|p| canon(Path::new(p))).collect();
        protected.push(home.clone());
        protected.extend(HOME_PROTECTED.iter().map(|p| canon(&home.join(p))));
        let forbidden = HOME_FORBIDDEN.iter().map(|p| canon(&home.join(p))).collect();
        let user_content = HOME_USER_CONTENT.iter().map(|p| canon(&home.join(p))).collect();
        let mut app_roots: Vec<PathBuf> = APP_ROOTS.iter().map(|p| canon(Path::new(p))).collect();
        app_roots.push(canon(&home.join("Applications")));
        let trash = canon(&home.join(".Trash"));
        Self { home, protected, forbidden, user_content, app_roots, trash }
    }

    pub fn home(&self) -> &Path {
        &self.home
    }

    /// Validates `path` for removal under `policy` and returns its resolved
    /// location. Only the parent is canonicalized: a symlink item resolves to
    /// the link itself, so removing it never touches the link target.
    pub fn check(&self, path: &Path, policy: &Policy) -> Result<PathBuf, GuardError> {
        if !path.is_absolute() {
            return Err(GuardError::NotAbsolute);
        }
        if path.components().any(|c| matches!(c, Component::ParentDir | Component::CurDir)) {
            return Err(GuardError::Traversal);
        }
        fs::symlink_metadata(path).map_err(|_| GuardError::Missing)?;
        let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
            return Err(GuardError::Protected);
        };
        let name = on_disk_name(path).unwrap_or_else(|| name.to_os_string());
        let real = fs::canonicalize(parent).map_err(|_| GuardError::Missing)?.join(name);

        if self.protected.iter().any(|p| p.starts_with(&real) || starts_with_nocase(p, &real)) {
            return Err(GuardError::Protected);
        }
        if self.forbidden.iter().any(|f| real.starts_with(f) || starts_with_nocase(&real, f))
            || in_time_machine_bundle(&real)
        {
            return Err(GuardError::Forbidden);
        }

        let allowed = match policy {
            Policy::DeleteJunk { root } => {
                let root = fs::canonicalize(root).map_err(|_| GuardError::InvalidRoot)?;
                if !root.starts_with(&self.home)
                    || root == self.home
                    || self.user_content.iter().any(|u| root.starts_with(u))
                {
                    return Err(GuardError::InvalidRoot);
                }
                real.starts_with(&root) && real != root
            }
            Policy::MoveToTrash => {
                self.in_home(&real)
                    || self.is_installed_app(&real)
                    || external_volume(&real).is_some_and(|root| volume_user_data(&real, &root))
            }
            Policy::EmptyTrashEntry => {
                real.parent() == Some(self.trash.as_path())
                    || external_volume(&real).is_some_and(|root| volume_trash_entry(&real, &root, current_uid()))
            }
        };
        if allowed { Ok(real) } else { Err(GuardError::OutsideRoot) }
    }

    /// Whether a restore may put an item back at `path`, which does not exist yet: the same places a Trash move may
    /// take an item from (home, an installed-apps folder, user data on an external volume), never a protected or
    /// forbidden location. The parent is canonicalized, so a symlinked folder cannot redirect the restore.
    pub fn may_restore_to(&self, path: &Path) -> bool {
        if !path.is_absolute() || path.components().any(|c| matches!(c, Component::ParentDir | Component::CurDir)) {
            return false;
        }
        let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else { return false };
        let Ok(parent) = fs::canonicalize(parent) else { return false };
        let real = parent.join(name);
        if self.protected.iter().any(|p| p.starts_with(&real) || starts_with_nocase(p, &real))
            || self.forbidden.iter().any(|f| real.starts_with(f) || starts_with_nocase(&real, f))
        {
            return false;
        }
        self.in_home(&real)
            || self.is_installed_app(&real)
            || external_volume(&real).is_some_and(|root| volume_user_data(&real, &root))
    }

    fn in_home(&self, real: &Path) -> bool {
        real.starts_with(&self.home) && real != self.home
    }

    /// A top-level `.app` bundle under an applications root (one folder level
    /// allowed, e.g. /Applications/Utilities/X.app), never a nested bundle.
    fn is_installed_app(&self, real: &Path) -> bool {
        if real.extension().is_none_or(|e| e != "app") {
            return false;
        }
        self.app_roots.iter().any(|root| {
            let Ok(rel) = real.strip_prefix(root) else { return false };
            let parts: Vec<_> = rel.components().collect();
            let nested = parts[..parts.len().saturating_sub(1)]
                .iter()
                .any(|c| Path::new(c.as_os_str()).extension().is_some_and(|e| e == "app"));
            (1..=2).contains(&parts.len()) && !nested
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    struct Fixture {
        _tmp: tempfile::TempDir,
        home: PathBuf,
        guard: Guard,
    }

    fn fixture() -> Fixture {
        let tmp = tempfile::tempdir().unwrap();
        let home = fs::canonicalize(tmp.path()).unwrap().join("home");
        for d in ["Library/Caches/com.foo", "Library/Logs", "Documents", ".Trash", ".ssh", "Library/Keychains"] {
            fs::create_dir_all(home.join(d)).unwrap();
        }
        fs::write(home.join("Library/Caches/com.foo/x"), b"x").unwrap();
        fs::write(home.join("Documents/big.mov"), b"x").unwrap();
        fs::write(home.join(".Trash/old.txt"), b"x").unwrap();
        fs::write(home.join(".ssh/id_ed25519"), b"x").unwrap();
        let guard = Guard::new(&home);
        Fixture { _tmp: tmp, home, guard }
    }

    /// Case-insensitive volumes open `~/library` as `~/Library`; the check must see the stored name.
    #[test]
    fn case_variants_of_protected_and_forbidden_paths_are_refused() {
        let f = fixture();
        let case_sensitive = fs::symlink_metadata(f.home.join("LIBRARY")).is_err();
        if case_sensitive {
            return; // the variants name nothing here, so there is nothing to bypass
        }
        for p in ["library", "LIBRARY/caches", "documents"] {
            assert_eq!(f.guard.check(&f.home.join(p), &Policy::MoveToTrash), Err(GuardError::Protected), "{p}");
        }
        for p in ["library/keychains", ".SSH", ".SSH/id_ed25519", "Library/KEYCHAINS"] {
            assert_eq!(f.guard.check(&f.home.join(p), &Policy::MoveToTrash), Err(GuardError::Forbidden), "{p}");
        }
        let real = f.guard.check(&f.home.join("Library/Caches/COM.FOO"), &Policy::MoveToTrash).unwrap();
        assert_eq!(real, f.home.join("Library/Caches/com.foo"), "resolved to the stored spelling");
    }

    #[test]
    fn own_state_contacts_and_time_machine_bundles_are_forbidden() {
        let f = fixture();
        for d in [
            "Library/Logs/Limpae",
            "Library/Application Support/br.com.limpae",
            "Library/Application Support/AddressBook",
        ] {
            fs::create_dir_all(f.home.join(d)).unwrap();
            fs::write(f.home.join(d).join("x"), b"x").unwrap();
            assert_eq!(
                f.guard.check(&f.home.join(d).join("x"), &Policy::MoveToTrash),
                Err(GuardError::Forbidden),
                "{d}"
            );
        }
        let tm = f.home.join("Documents/Mac.sparsebundle");
        fs::create_dir_all(tm.join("bands")).unwrap();
        fs::write(tm.join("com.apple.TimeMachine.MachineID.plist"), b"x").unwrap();
        assert_eq!(f.guard.check(&tm, &Policy::MoveToTrash), Err(GuardError::Forbidden));
        assert_eq!(f.guard.check(&tm.join("bands"), &Policy::MoveToTrash), Err(GuardError::Forbidden));
        let vm = f.home.join("Documents/disk.sparsebundle");
        fs::create_dir_all(&vm).unwrap();
        assert!(f.guard.check(&vm, &Policy::MoveToTrash).is_ok(), "an ordinary disk image stays removable");
    }

    #[test]
    fn account_home_comes_from_the_user_database() {
        let home = account_home().expect("the test user has a home folder");
        assert!(home.is_absolute() && home != Path::new("/"));
    }

    #[test]
    fn on_disk_name_does_not_follow_symlinks() {
        let f = fixture();
        let link = f.home.join("Library/Caches/Link");
        symlink(f.home.join(".ssh"), &link).unwrap();
        if cfg!(target_os = "macos") {
            assert_eq!(on_disk_name(&link).as_deref(), Some(std::ffi::OsStr::new("Link")));
        }
        assert!(starts_with_nocase(Path::new("/a/B/c"), Path::new("/A/b")));
        assert!(!starts_with_nocase(Path::new("/a/bc"), Path::new("/a/b")));
    }

    fn junk(f: &Fixture) -> Policy {
        Policy::DeleteJunk { root: f.home.join("Library/Caches") }
    }

    #[test]
    fn allows_item_inside_junk_root() {
        let f = fixture();
        let p = f.home.join("Library/Caches/com.foo");
        assert_eq!(f.guard.check(&p, &junk(&f)), Ok(p));
    }

    #[test]
    fn rejects_junk_root_itself_and_ancestors() {
        let f = fixture();
        assert_eq!(f.guard.check(&f.home.join("Library/Caches"), &junk(&f)), Err(GuardError::Protected));
        assert_eq!(f.guard.check(&f.home.join("Library"), &junk(&f)), Err(GuardError::Protected));
        assert_eq!(f.guard.check(&f.home, &Policy::MoveToTrash), Err(GuardError::Protected));
        assert_eq!(f.guard.check(Path::new("/"), &Policy::MoveToTrash), Err(GuardError::Protected));
        assert_eq!(f.guard.check(&f.home.join("Documents"), &Policy::MoveToTrash), Err(GuardError::Protected));
    }

    #[test]
    fn rejects_junk_outside_its_root() {
        let f = fixture();
        let p = f.home.join("Documents/big.mov");
        assert_eq!(f.guard.check(&p, &junk(&f)), Err(GuardError::OutsideRoot));
    }

    #[test]
    fn rejects_junk_root_outside_home() {
        let f = fixture();
        let p = f.home.join("Library/Caches/com.foo");
        let policy = Policy::DeleteJunk { root: PathBuf::from("/tmp") };
        assert_eq!(f.guard.check(&p, &policy), Err(GuardError::InvalidRoot));
    }

    #[test]
    fn rejects_relative_traversal_and_missing() {
        let f = fixture();
        assert_eq!(f.guard.check(Path::new("Library/Caches/x"), &junk(&f)), Err(GuardError::NotAbsolute));
        let trav = f.home.join("Library/Caches/com.foo/../../../Documents/big.mov");
        assert_eq!(f.guard.check(&trav, &junk(&f)), Err(GuardError::Traversal));
        assert_eq!(f.guard.check(&f.home.join("Library/Caches/gone"), &junk(&f)), Err(GuardError::Missing));
    }

    #[test]
    fn rejects_path_through_symlinked_dir_escaping_root() {
        let f = fixture();
        symlink(f.home.join("Documents"), f.home.join("Library/Caches/evil")).unwrap();
        let p = f.home.join("Library/Caches/evil/big.mov");
        assert_eq!(f.guard.check(&p, &junk(&f)), Err(GuardError::OutsideRoot));
    }

    #[test]
    fn symlink_item_resolves_to_link_not_target() {
        let f = fixture();
        let link = f.home.join("Library/Caches/link");
        symlink(f.home.join("Documents"), &link).unwrap();
        assert_eq!(f.guard.check(&link, &junk(&f)), Ok(link));
    }

    #[test]
    fn forbidden_subtrees_rejected() {
        let f = fixture();
        let p = f.home.join(".ssh/id_ed25519");
        assert_eq!(f.guard.check(&p, &Policy::MoveToTrash), Err(GuardError::Forbidden));
    }

    #[test]
    fn move_to_trash_limited_to_home_and_apps() {
        let f = fixture();
        let doc = f.home.join("Documents/big.mov");
        assert_eq!(f.guard.check(&doc, &Policy::MoveToTrash), Ok(doc));
        let other = tempfile::tempdir().unwrap();
        let outside = other.path().join("f");
        fs::write(&outside, b"x").unwrap();
        assert_eq!(f.guard.check(&outside, &Policy::MoveToTrash), Err(GuardError::OutsideRoot));
    }

    #[test]
    fn installed_app_rules() {
        let f = fixture();
        let apps = f.home.join("Applications");
        fs::create_dir_all(apps.join("Foo.app/Contents/Helpers/Bar.app")).unwrap();
        fs::create_dir_all(apps.join("Sub/Baz.app")).unwrap();
        assert!(f.guard.is_installed_app(&apps.join("Foo.app")));
        assert!(f.guard.is_installed_app(&apps.join("Sub/Baz.app")));
        assert!(!f.guard.is_installed_app(&apps.join("Foo.app/Contents/Helpers/Bar.app")));
        assert!(!f.guard.is_installed_app(Path::new("/Applications/Utilities")));
        assert!(f.guard.is_installed_app(Path::new("/Applications/Utilities/Some.app")));
        assert!(!f.guard.is_installed_app(Path::new("/System/Applications/Mail.app")));
    }

    #[test]
    fn empty_trash_only_direct_children() {
        let f = fixture();
        let entry = f.home.join(".Trash/old.txt");
        assert_eq!(f.guard.check(&entry, &Policy::EmptyTrashEntry), Ok(entry));
        let doc = f.home.join("Documents/big.mov");
        assert_eq!(f.guard.check(&doc, &Policy::EmptyTrashEntry), Err(GuardError::OutsideRoot));
        assert_eq!(f.guard.check(&f.home.join(".Trash"), &Policy::EmptyTrashEntry), Err(GuardError::Protected));
    }

    #[test]
    fn external_volume_rules() {
        let tmp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(tmp.path()).unwrap();
        for d in ["Projects", "System", ".Trashes/501"] {
            fs::create_dir_all(root.join(d)).unwrap();
        }
        assert!(volume_user_data(&root.join("Projects/video.mov"), &root));
        assert!(volume_user_data(&root.join("film.mkv"), &root));
        assert!(!volume_user_data(&root, &root), "volume root itself");
        assert!(!volume_user_data(&root.join("System/x"), &root));
        assert!(!volume_user_data(&root.join(".Trashes/501/old"), &root));
        assert!(volume_trash_entry(&root.join(".Trashes/501/old"), &root, 501));
        assert!(!volume_trash_entry(&root.join(".Trashes/502/old"), &root, 501), "another user's trash");
        assert!(!volume_trash_entry(&root.join(".Trashes/501/a/b"), &root, 501), "only direct children");
        fs::create_dir(root.join("Backups.backupdb")).unwrap();
        assert!(!volume_user_data(&root.join("Projects/video.mov"), &root), "Time Machine disk");
        assert!(!volume_trash_entry(&root.join(".Trashes/501/old"), &root, 501));
    }

    #[test]
    fn boot_volume_alias_is_not_external() {
        assert_eq!(external_volume(Path::new("/Users/someone/file")), None);
        assert_eq!(external_volume(Path::new("/Volumes")), None);
        if let Ok(entries) = fs::read_dir("/Volumes") {
            for e in entries.flatten() {
                if fs::canonicalize(e.path()).is_ok_and(|c| c == Path::new("/")) {
                    assert_eq!(external_volume(&e.path().join("x")), None, "{:?}", e.path());
                }
            }
        }
    }
}
