//! Backend-side store of scan results. The UI only ever sees numeric ids; it can never name a path to remove.
//! Ids come from one global monotonic counter and are never reused, so an id from an older scan cannot
//! resolve to an item of a newer one.

use std::collections::{HashMap, HashSet};

use limpa_core::{Group, Item};

use crate::dto::{GroupDto, ItemDto};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Task {
    Junk,
    Trash,
    Large,
    /// Leftovers of the app with this id; removable only through `uninstall`.
    Leftovers(u64),
    /// Any other scan, keyed by a stable name (e.g. "duplicates"); removable through `remove`.
    #[allow(dead_code, reason = "constructed by the modules added in the F1-F6 increments")]
    Other(&'static str),
}

struct Entry {
    item: Item,
    task: Task,
    /// The scan group the item was listed in (an id from the shared counter, unique across scans).
    group: u64,
}

/// Result of resolving ids for a removal: what to remove, and what was refused (with a user-facing reason).
#[derive(Debug, Default)]
pub struct Resolved {
    pub items: Vec<(u64, Item)>,
    pub rejected: Vec<(u64, &'static str)>,
}

pub const ERR_UNKNOWN_ITEM: &str = "item desconhecido";
pub const ERR_LEFTOVER_VIA_REMOVE: &str = "restos de app só podem ser removidos pela desinstalação do app";
pub const ERR_LEFTOVER_OTHER_APP: &str = "item não pertence a este app";
pub const ERR_EVICT_ONLY: &str = "arquivos do iCloud só podem ser removidos do Mac pela opção de desincronizar";
pub const ERR_WRONG_TASK: &str = "item não pertence a esta análise";

/// iCloud Drive files found by the cloud scan; they are evicted, never removed.
pub const TASK_ICLOUD: Task = Task::Other("icloud");
/// Browser/recent-items files: removable only through `privacy_remove`, which re-checks the browser is closed.
pub const TASK_PRIVACY: Task = Task::Other("privacy");
pub const ERR_PRIVACY_ONLY: &str = "itens de privacidade só podem ser removidos pela tela de Privacidade";
/// Items chosen in Disk Map; removable through `remove` (Trash policy).
pub const TASK_LENS: Task = Task::Other("lens");
/// Sets of identical files; every set must keep one copy on disk.
pub const TASK_DUPLICATES: Task = Task::Other("duplicates");
pub const ERR_LAST_COPY: &str = "é a última cópia intacta deste arquivo; mantenha pelo menos uma";

#[derive(Default)]
pub struct Registry {
    next_id: u64,
    entries: HashMap<u64, Entry>,
}

impl Registry {
    #[cfg(test)]
    pub fn new() -> Self {
        Self::default()
    }

    /// Fresh id from the shared counter (also used for apps, so ids never collide across kinds).
    pub fn alloc_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    /// Drops the previous entries of `task`, stores `groups` under fresh ids and returns their DTOs.
    pub fn replace(&mut self, task: Task, groups: Vec<Group>) -> Vec<GroupDto> {
        self.entries.retain(|_, e| e.task != task);
        groups
            .into_iter()
            .map(|g| {
                let total = g.total();
                let group = self.alloc_id();
                let items = g
                    .items
                    .into_iter()
                    .map(|item| {
                        let id = self.alloc_id();
                        let dto = ItemDto::new(id, &item);
                        self.entries.insert(id, Entry { item, task, group });
                        dto
                    })
                    .collect();
                GroupDto { id: g.id, title: g.title, description: g.description, total, items }
            })
            .collect()
    }

    /// Known items for `ids` (deduplicated, input order) and the ids that resolve to nothing.
    pub fn get(&self, ids: &[u64]) -> (Vec<(u64, Item)>, Vec<u64>) {
        let mut seen = HashSet::new();
        let mut found = Vec::new();
        let mut unknown = Vec::new();
        for &id in ids.iter().filter(|id| seen.insert(**id)) {
            match self.entries.get(&id) {
                Some(e) => found.push((id, e.item.clone())),
                None => unknown.push(id),
            }
        }
        (found, unknown)
    }

    #[cfg(test)]
    pub fn task_of(&self, id: u64) -> Option<Task> {
        self.entries.get(&id).map(|e| e.task)
    }

    /// Forgets the leftovers of every app (their app ids are replaced by a new listing).
    pub fn drop_leftovers(&mut self) {
        self.entries.retain(|_, e| !matches!(e.task, Task::Leftovers(_)));
    }

    pub fn forget(&mut self, ids: &[u64]) {
        for id in ids {
            self.entries.remove(id);
        }
    }

    /// Ids for the generic `remove` command: leftovers are refused, they belong to `uninstall`.
    pub fn resolve_removal(&self, ids: &[u64]) -> Resolved {
        self.resolve(ids, |task| match task {
            Task::Leftovers(_) => Err(ERR_LEFTOVER_VIA_REMOVE),
            t if t == TASK_ICLOUD => Err(ERR_EVICT_ONLY),
            t if t == TASK_PRIVACY => Err(ERR_PRIVACY_ONLY),
            _ => Ok(()),
        })
    }

    /// Ids that must belong to the last scan of exactly `task` (e.g. the iCloud eviction).
    pub fn resolve_task(&self, task: Task, ids: &[u64]) -> Resolved {
        self.resolve(ids, |t| if t == task { Ok(()) } else { Err(ERR_WRONG_TASK) })
    }

    /// Ids for `uninstall(app_id)`: only leftovers found for exactly that app are accepted.
    pub fn resolve_leftovers(&self, app_id: u64, ids: &[u64]) -> Resolved {
        self.resolve(ids, |task| match task {
            Task::Leftovers(a) if a == app_id => Ok(()),
            _ => Err(ERR_LEFTOVER_OTHER_APP),
        })
    }

    /// Refuses duplicate-set members whose removal would leave the set without an intact copy: some member that is
    /// not being removed must still be on disk as the scan saw it (same inode, size and modification time). The
    /// keeper may have been deleted, moved or edited since the scan, and the UI may send every copy.
    pub fn keep_one_copy(&self, resolved: &mut Resolved) {
        let requested: HashSet<u64> = resolved.items.iter().map(|(id, _)| *id).collect();
        let mut intact: HashMap<u64, bool> = HashMap::new();
        let (keep, refuse): (Vec<_>, Vec<_>) = std::mem::take(&mut resolved.items).into_iter().partition(|(id, _)| {
            let Some(e) = self.entries.get(id).filter(|e| e.task == TASK_DUPLICATES) else { return true };
            *intact.entry(e.group).or_insert_with(|| {
                self.entries
                    .iter()
                    .any(|(other, o)| o.group == e.group && !requested.contains(other) && unchanged(&o.item))
            })
        });
        resolved.items = keep;
        resolved.rejected.extend(refuse.into_iter().map(|(id, _)| (id, ERR_LAST_COPY)));
    }

    fn resolve(&self, ids: &[u64], accept: impl Fn(Task) -> Result<(), &'static str>) -> Resolved {
        let mut seen = HashSet::new();
        let mut out = Resolved::default();
        for &id in ids.iter().filter(|id| seen.insert(**id)) {
            match self.entries.get(&id) {
                None => out.rejected.push((id, ERR_UNKNOWN_ITEM)),
                Some(e) => match accept(e.task) {
                    Ok(()) => out.items.push((id, e.item.clone())),
                    Err(reason) => out.rejected.push((id, reason)),
                },
            }
        }
        out
    }
}

/// The regular file the scan listed, untouched since: same (device, inode), allocated size and mtime.
fn unchanged(item: &Item) -> bool {
    use std::os::unix::fs::MetadataExt;
    let Ok(md) = std::fs::symlink_metadata(&item.path) else { return false };
    md.is_file()
        && item.ident == Some((md.dev(), md.ino()))
        && md.blocks().saturating_mul(512) == item.size
        && item.modified == Some(md.mtime())
}

#[cfg(test)]
mod tests {
    use super::*;
    use limpa_core::Policy;
    use std::path::PathBuf;

    fn group(id: &str, names: &[(&str, u64)]) -> Group {
        Group {
            id: id.into(),
            title: id.into(),
            description: String::new(),
            items: names
                .iter()
                .map(|(n, s)| Item::new(PathBuf::from(format!("/nonexistent/{n}")), *s, Policy::MoveToTrash))
                .collect(),
        }
    }

    fn ids(groups: &[GroupDto]) -> Vec<u64> {
        groups.iter().flat_map(|g| g.items.iter().map(|i| i.id)).collect()
    }

    #[test]
    fn a_duplicate_set_always_keeps_an_intact_copy() {
        use std::os::unix::fs::MetadataExt;
        let t = tempfile::tempdir().unwrap();
        let mk = |n: &str| {
            let p = t.path().join(n);
            std::fs::write(&p, vec![7u8; 50_000]).unwrap();
            let size = std::fs::metadata(&p).unwrap().blocks() * 512;
            Item::new(p, size, Policy::MoveToTrash)
        };
        let set = Group {
            id: "dup-1".into(),
            title: String::new(),
            description: String::new(),
            items: vec![mk("a"), mk("b"), mk("c")],
        };
        let mut r = Registry::new();
        let all = ids(&r.replace(TASK_DUPLICATES, vec![set]));
        // Every copy requested: all refused.
        let mut res = r.resolve_removal(&all);
        r.keep_one_copy(&mut res);
        assert!(res.items.is_empty());
        assert_eq!(res.rejected.len(), 3);
        assert!(res.rejected.iter().all(|(_, why)| *why == ERR_LAST_COPY));
        // Two of three, keeper intact: allowed.
        let mut res = r.resolve_removal(&all[1..]);
        r.keep_one_copy(&mut res);
        assert_eq!(res.items.len(), 2);
        // The keeper was edited after the scan: it no longer proves anything.
        std::fs::write(t.path().join("a"), vec![1u8; 90_000]).unwrap();
        let mut res = r.resolve_removal(&all[1..]);
        r.keep_one_copy(&mut res);
        assert!(res.items.is_empty(), "no intact copy would remain");
        // Other tasks are unaffected.
        let other = ids(&r.replace(Task::Large, vec![group("x", &[("y", 1)])]));
        let mut res = r.resolve_removal(&other);
        r.keep_one_copy(&mut res);
        assert_eq!(res.items.len(), 1);
    }

    #[test]
    fn replace_assigns_ids_and_totals() {
        let mut r = Registry::new();
        let dto = r.replace(Task::Junk, vec![group("a", &[("x", 10), ("y", 5)])]);
        assert_eq!(dto[0].total, 15);
        assert_eq!(dto[0].items.len(), 2);
        let found = r.get(&ids(&dto)).0;
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].1.name, "x");
    }

    #[test]
    fn replace_drops_only_same_task() {
        let mut r = Registry::new();
        let junk1 = ids(&r.replace(Task::Junk, vec![group("a", &[("x", 1)])]));
        let large = ids(&r.replace(Task::Large, vec![group("b", &[("y", 2)])]));
        let junk2 = ids(&r.replace(Task::Junk, vec![group("a", &[("z", 3)])]));

        let (found, unknown) = r.get(&junk1);
        assert!(found.is_empty());
        assert_eq!(unknown, junk1);
        assert_eq!(r.get(&large).0.len(), 1);
        assert_eq!(r.get(&junk2).0[0].1.name, "z");
    }

    #[test]
    fn replace_with_nothing_clears_task() {
        let mut r = Registry::new();
        let old = ids(&r.replace(Task::Trash, vec![group("t", &[("x", 1)])]));
        assert!(r.replace(Task::Trash, vec![]).is_empty());
        assert_eq!(r.get(&old).1, old);
    }

    #[test]
    fn ids_are_never_reused() {
        let mut r = Registry::new();
        let mut all = HashSet::new();
        for _ in 0..5 {
            for id in ids(&r.replace(Task::Junk, vec![group("a", &[("x", 1), ("y", 1)])])) {
                assert!(all.insert(id), "id {id} reused");
            }
        }
        // Ids handed out for apps come from the same counter.
        assert!(all.insert(r.alloc_id()));
        // Forgetting does not free ids either.
        let last = ids(&r.replace(Task::Large, vec![group("b", &[("w", 1)])]));
        r.forget(&last);
        let next = ids(&r.replace(Task::Large, vec![group("b", &[("w", 1)])]));
        assert!(all.insert(next[0]) && !last.contains(&next[0]));
    }

    #[test]
    fn unknown_ids_are_reported_and_duplicates_collapsed() {
        let mut r = Registry::new();
        let known = ids(&r.replace(Task::Junk, vec![group("a", &[("x", 1)])]));
        let (found, unknown) = r.get(&[known[0], 9999, known[0], 9999]);
        assert_eq!(found.len(), 1);
        assert_eq!(unknown, vec![9999]);
    }

    #[test]
    fn forget_removes_only_listed_ids() {
        let mut r = Registry::new();
        let v = ids(&r.replace(Task::Junk, vec![group("a", &[("x", 1), ("y", 1)])]));
        r.forget(&v[..1]);
        assert_eq!(r.get(&v).0.len(), 1);
        assert_eq!(r.task_of(v[1]), Some(Task::Junk));
        assert_eq!(r.task_of(v[0]), None);
    }

    #[test]
    fn leftovers_are_refused_by_remove() {
        let mut r = Registry::new();
        let junk = ids(&r.replace(Task::Junk, vec![group("a", &[("x", 1)])]));
        let left = ids(&r.replace(Task::Leftovers(7), vec![group("leftovers", &[("l", 1)])]));
        let res = r.resolve_removal(&[junk[0], left[0], 12345]);
        assert_eq!(res.items.len(), 1);
        assert_eq!(res.items[0].0, junk[0]);
        assert_eq!(res.rejected, vec![(left[0], ERR_LEFTOVER_VIA_REMOVE), (12345, ERR_UNKNOWN_ITEM)]);
    }

    #[test]
    fn uninstall_accepts_only_leftovers_of_that_app() {
        let mut r = Registry::new();
        let junk = ids(&r.replace(Task::Junk, vec![group("a", &[("x", 1)])]));
        let mine = ids(&r.replace(Task::Leftovers(7), vec![group("leftovers", &[("l", 1)])]));
        let other = ids(&r.replace(Task::Leftovers(8), vec![group("leftovers", &[("m", 1)])]));
        // Another app's scan must not evict this app's leftovers.
        assert_eq!(r.get(&mine).0.len(), 1);

        let res = r.resolve_leftovers(7, &[mine[0], other[0], junk[0], 424242]);
        assert_eq!(res.items.iter().map(|(id, _)| *id).collect::<Vec<_>>(), mine);
        assert_eq!(
            res.rejected,
            vec![(other[0], ERR_LEFTOVER_OTHER_APP), (junk[0], ERR_LEFTOVER_OTHER_APP), (424242, ERR_UNKNOWN_ITEM)]
        );
    }

    #[test]
    fn rescanning_leftovers_of_one_app_keeps_other_apps() {
        let mut r = Registry::new();
        let a_old = ids(&r.replace(Task::Leftovers(1), vec![group("leftovers", &[("a", 1)])]));
        let b = ids(&r.replace(Task::Leftovers(2), vec![group("leftovers", &[("b", 1)])]));
        let a_new = ids(&r.replace(Task::Leftovers(1), vec![group("leftovers", &[("a", 1)])]));
        assert_eq!(r.get(&a_old).1, a_old);
        assert_eq!(r.get(&b).0.len(), 1);
        assert_eq!(r.get(&a_new).0.len(), 1);
    }

    #[test]
    fn icloud_items_are_refused_by_remove_and_resolved_only_for_their_task() {
        let mut r = Registry::new();
        let junk = ids(&r.replace(Task::Junk, vec![group("a", &[("x", 1)])]));
        let cloud = ids(&r.replace(TASK_ICLOUD, vec![group("icloud", &[("f", 9)])]));
        let lens = ids(&r.replace(TASK_LENS, vec![group("lens", &[("l", 2)])]));
        let res = r.resolve_removal(&[junk[0], cloud[0], lens[0]]);
        assert_eq!(res.items.iter().map(|(id, _)| *id).collect::<Vec<_>>(), vec![junk[0], lens[0]]);
        assert_eq!(res.rejected, vec![(cloud[0], ERR_EVICT_ONLY)]);

        let res = r.resolve_task(TASK_ICLOUD, &[cloud[0], junk[0], lens[0], 777]);
        assert_eq!(res.items.iter().map(|(id, _)| *id).collect::<Vec<_>>(), cloud);
        assert_eq!(res.rejected, vec![(junk[0], ERR_WRONG_TASK), (lens[0], ERR_WRONG_TASK), (777, ERR_UNKNOWN_ITEM)]);
        // A new cloud scan invalidates the previous ids.
        let newer = ids(&r.replace(TASK_ICLOUD, vec![group("icloud", &[("f", 9)])]));
        assert_eq!(r.resolve_task(TASK_ICLOUD, &cloud).rejected, vec![(cloud[0], ERR_UNKNOWN_ITEM)]);
        assert_eq!(r.resolve_task(TASK_ICLOUD, &newer).items.len(), 1);
    }

    #[test]
    fn other_tasks_are_isolated_by_name_and_removable() {
        let mut r = Registry::new();
        let a = ids(&r.replace(Task::Other("dups"), vec![group("d", &[("x", 1)])]));
        let b = ids(&r.replace(Task::Other("similar"), vec![group("s", &[("y", 1)])]));
        r.replace(Task::Other("dups"), vec![]);
        assert!(r.get(&a).0.is_empty());
        assert_eq!(r.resolve_removal(&b).items.len(), 1);
    }

    #[test]
    fn privacy_items_are_refused_by_generic_remove() {
        let mut r = Registry::new();
        let p = ids(&r.replace(TASK_PRIVACY, vec![group("chrome", &[("History", 1)])]));
        let res = r.resolve_removal(&p);
        assert!(res.items.is_empty());
        assert_eq!(res.rejected, vec![(p[0], ERR_PRIVACY_ONLY)]);
        assert_eq!(r.resolve_task(TASK_PRIVACY, &p).items.len(), 1);
    }
}
