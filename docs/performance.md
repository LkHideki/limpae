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
| Files' Analyze (Large and old, Duplicates, Similar images) | 19.3–20.6 s | 10.7–12.3 s | ≈ 230 MB |

The walkers were bound by system calls: on `main` the Disk Map spends 38 s of wall time as 8.8 s of user time and
216 s of kernel time, almost all of it in one `lstat` per entry. They now enumerate with `getattrlistbulk(2)`
(`crates/limpa-core/src/fsenum.rs`), which returns the type, inode, link count, sizes, mtime and flags of a batch
of entries in one call: the same scan takes 2.6 s of user time and 119 s of kernel time. File systems without bulk
support fall back to `read_dir` + `lstat` with the same results.

Files' Analyze ran three walks of the same location in a row; the first step now keeps its listing (files of at
least 100 KB) for the other two while it is under two minutes old. Duplicates also reuse one hash buffer per thread
instead of allocating 256 KiB per file.

Earlier (2026-11-08), walking with detached entries cut peak memory of Large files and Duplicates by about two
thirds: a `std::fs::DirEntry` keeps its directory stream open, and every open level of every parallel walk kept a
stream and its buffer alive.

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
