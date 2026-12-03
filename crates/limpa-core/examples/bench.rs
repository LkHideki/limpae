//! Read-only timing of the scanners on this Mac's real home folder. Nothing is removed.
//!
//!     cargo run -p limpa-core --release --example bench [-- junk large lens dups]
//!
//! Each scanner runs in a fresh process (see scripts/measure.sh) so the peak RSS is its own; run twice to compare
//! a cold and a warm file-system cache.

use std::collections::HashSet;
use std::time::Instant;

use limpa_core::Progress;

fn peak_rss_mb() -> f64 {
    // SAFETY: getrusage only writes into the struct we pass.
    let mut u: libc::rusage = unsafe { std::mem::zeroed() };
    unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut u) };
    u.ru_maxrss as f64 / 1e6 // bytes on macOS
}

fn scan(home: &std::path::Path, p: &Progress) -> limpa_core::lens::LensTree {
    use limpa_core::lens::{Scope, build_scan};
    build_scan(home, p, 500_000_000, Some(Scope { home: true, volume: false }))
}

fn main() {
    let home = std::env::home_dir().expect("home");
    let which: Vec<String> = std::env::args().skip(1).collect();
    // `files` is Files' Analyze on the home folder (Large and old, Duplicates, Similar images), sharing one walk;
    // `files-separate` runs the same three steps with a walk each.
    // `lens` is the Disk Map walk with the Files candidates recorded (home scope); `map` is that walk plus the four
    // categories worked out from the stored tree, with no second walk.
    let all = ["junk", "large", "lens", "dups", "files", "files-separate", "map"];
    let run: Vec<&str> = if which.is_empty() {
        all.to_vec()
    } else {
        which.iter().map(String::as_str).filter(|w| all.contains(w)).collect()
    };
    let p = Progress::silent();
    for name in run {
        let t = Instant::now();
        let (items, bytes): (usize, u64) = match name {
            "junk" => {
                let g = limpa_core::junk::scan_junk(&home, &HashSet::new(), &p);
                (g.iter().map(|g| g.items.len()).sum(), g.iter().flat_map(|g| &g.items).map(|i| i.size).sum())
            }
            "large" => {
                let g = limpa_core::large::scan_large(&home, 50 << 20, &p);
                (g.iter().map(|g| g.items.len()).sum(), g.iter().flat_map(|g| &g.items).map(|i| i.size).sum())
            }
            "lens" => {
                let tree = scan(&home, &p);
                eprintln!("candidates={} tree={:.1}MB", tree.candidate_count(), tree.heap_bytes() as f64 / 1e6);
                (tree.len(), tree.size(0).unwrap_or(0))
            }
            "map" => {
                use limpa_core::clutter;
                let t = Instant::now();
                let tree = scan(&home, &p);
                eprintln!(
                    "walk {:.2}s candidates={} tree={:.1}MB peak_rss={:.0}MB",
                    t.elapsed().as_secs_f64(),
                    tree.candidate_count(),
                    tree.heap_bytes() as f64 / 1e6,
                    peak_rss_mb()
                );
                let mut g = Vec::new();
                for (label, groups) in [
                    ("large", clutter::large_old_in_tree(&tree, 50_000_000, &p)),
                    ("duplicates", clutter::duplicates_in_tree(&tree, clutter::DUP_MIN_BYTES, &p)),
                    ("similar", clutter::similar_images_in_tree(&tree, &p)),
                    ("downloads", clutter::downloads_in_tree(&tree, &p)),
                ] {
                    eprintln!("  {label}: {:.2}s since start, {} groups", t.elapsed().as_secs_f64(), groups.len());
                    g.extend(groups);
                }
                (g.iter().map(|g| g.items.len()).sum(), g.iter().flat_map(|g| &g.items).map(|i| i.size).sum())
            }
            "dups" => {
                let g = limpa_core::clutter::duplicates(&home, 1 << 20, &p);
                (g.iter().map(|g| g.items.len()).sum(), g.iter().flat_map(|g| &g.items).map(|i| i.size).sum())
            }
            "files" | "files-separate" => {
                use limpa_core::clutter;
                let g = if name == "files" {
                    let mut g = clutter::large_old_indexed(&home, 50_000_000, &p);
                    g.extend(clutter::duplicates_indexed(&home, 100_000, &p));
                    g.extend(clutter::similar_images_indexed(&home, &p));
                    g
                } else {
                    let mut g = clutter::large_old(&home, 50_000_000, &p);
                    g.extend(clutter::duplicates(&home, 100_000, &p));
                    g.extend(clutter::similar_images(&home, &p));
                    g
                };
                (g.iter().map(|g| g.items.len()).sum(), g.iter().flat_map(|g| &g.items).map(|i| i.size).sum())
            }
            _ => unreachable!(),
        };
        println!(
            "{name:14} {:7.2}s  items={items:<8} size={:8.2}GB  peak_rss={:.0}MB",
            t.elapsed().as_secs_f64(),
            bytes as f64 / 1e9,
            peak_rss_mb()
        );
    }
}
