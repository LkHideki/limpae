# Performance

Measured on the author's Mac (10 cores, APFS) with `scripts/measure.sh`. Everything is read-only. Numbers depend on
the disk and on how many files the home holds; use them to compare changes on the same machine, not across machines.

## Scanners (release build, warm file-system cache)

Measured on 2026-12-02, home folder with 372 GB / 1.01 M Disk Map nodes. "Before" is `main` at that date, built and
run in the same session; ranges are two or more runs.

| Scanner | Before | Now | Peak memory before → now |
| --- | --- | --- | --- |
| Junk | 2.0–2.1 s | 0.35–1.6 s | 16 → 20–22 MB |
| Large files (≥ 50 MB) | 7.8 s | 4.6–4.8 s | 70 → 37–44 MB |
| Duplicates (≥ 1 MB) | 10.5 s | 5.7–7.2 s | 72 → 42–47 MB |
| Disk Map (whole home) | 37.8–38.6 s | 23.3–23.7 s | 351–359 → 297–306 MB |

The walkers were bound by system calls: on `main` the Disk Map spends 38 s of wall time as 8.8 s of user time and
216 s of kernel time, almost all of it in one `lstat` per entry. They now enumerate with `getattrlistbulk(2)`
(`crates/limpa-core/src/fsenum.rs`), which returns the type, inode, link count, sizes, mtime and flags of a batch
of entries in one call: the same scan takes 2.6 s of user time and 119 s of kernel time. File systems without bulk
support fall back to `read_dir` + `lstat` with the same results.

Duplicates reuse one hash buffer per thread instead of allocating 256 KiB per file.

Earlier (2026-11-08), walking with detached entries cut peak memory of Large files and Duplicates by about two
thirds: a `std::fs::DirEntry` keeps its directory stream open, and every open level of every parallel walk kept a
stream and its buffer alive.

## One scan for the Disk Map and the Categories

Measured on 2026-12-02 (release build, warm cache, each mode in a fresh process, two runs). The Disk Map page is
now the only page that walks the home folder. The Files page and its own walk are gone; its categories (large and
old, duplicates, similar images, Downloads per app) are views of the same scan.

| Step | Time | Peak memory |
| --- | --- | --- |
| Disk Map walk, without candidate records (before) | 22.8–23.5 s | 296–302 MB |
| Disk Map walk, with candidate records (now) | 19.8–19.9 s | 316–323 MB |
| Files' own walk + analysis (before, removed) | 12.6–12.7 s | 222–246 MB |
| Categories computed from the tree (large and old, duplicates, similar images, Downloads) | +7.3–7.4 s after the walk | 515 MB with the tree held |

The walk now keeps 94.9 k candidate records (71.5 MB tree including them), about 20 MB (+7 %) of peak memory on this
home of 996 k nodes. The walk time moved between sessions (23.3–23.7 s earlier the same day, 19.8 s in this run), so
compare only runs from the same session: with the records the walk took 23.3–23.6 s next to 22.8–23.5 s without them,
which is no measurable cost. Walk plus all four categories takes 26.9–27.3 s, against about 35 s for the old Disk Map
walk plus the Files walk and analysis. The 515 MB peak is the tree plus hashing and image decoding, about 190 MB
above the walk alone; both used to be held in separate runs of the two pages.

The walk records files of at least 100 KB (the smallest size any category uses), plus every non-empty Downloads file
on the home root. It applies the categories' rules relative to the scanned root: no hidden items, no top-level
Library, no packages, one device, no dataless placeholders, no reserved folders on external volumes. Analysing reads
file contents (hashes, thumbnails, quarantine attributes) but never lists folders again. Downloads per app now comes
from the walk. iCloud downloads keep their own small read of `~/Library/Mobile Documents`, because the categories
exclude top-level Library and that read needs the not-found / Full Disk Access distinction of the container folder.

Trade-off: someone who only wants the categories now waits for the whole Disk Map walk, which includes `~/Library`
and hidden items, instead of the lighter Files walk (about 12 s). Doing both is cheaper than the two walks it
replaces.

## The app

Main process plus the WebKit processes it starts (the page renders in WebKit's own processes):

| State | CPU (avg) | Memory |
| --- | --- | --- |
| Focused, idle (steady state) | 0.1–1.1 % | ≈ 230 MB (105 MB app + WebKit) |
| In the background | 0.0 % | ≈ 220 MB |

The first seconds after launch average about 5 % CPU while the window paints. Continuous animations pause when the
window loses focus, which is why the background state is at zero. The system Monitor reads once every 6 s instead
of every 2 s while the window is visible but unfocused, and the menu bar does not walk the Trash again while the
folder is unchanged (up to an hour). App figures measured on 2026-11-08.
