//! File-size distribution, filled during a walk at almost no cost and summarized for the UI.
//!
//! Files are classified by logical size (what Finder shows) in a logarithmic histogram of [`PER_DECADE`] buckets per
//! power of ten, and each bucket also sums the files' allocated bytes (the space they take on disk) and logical bytes.
//! Counts, totals, the mean, the largest size, the decade bins and the numbers above the large-file threshold are
//! exact; quantiles, the "half of the space" size and the concentration figures are interpolated inside a bucket, so
//! they are within one bucket width (a factor of 10^(1/20) ≈ 1.12) of the true value.

use std::sync::LazyLock;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::Serialize;

/// Buckets per power of ten. A bucket spans a factor of 10^(1/20) ≈ 1.122.
pub const PER_DECADE: usize = 20;
/// 1 B to 10^15 B (1 PB); anything larger lands in the last bucket.
const DECADES: usize = 15;
/// Bucket 0 holds empty files; bucket `k + 1` holds sizes in `[EDGES[k], EDGES[k + 1])`.
const BUCKETS: usize = 1 + PER_DECADE * DECADES;

/// Lower bound of each non-empty bucket: `EDGES[k]` = ⌈10^(k/20)⌉, exact at every power of ten.
static EDGES: LazyLock<Vec<u64>> = LazyLock::new(|| {
    (0..=PER_DECADE * DECADES)
        .map(|k| {
            if k % PER_DECADE == 0 {
                10u64.pow((k / PER_DECADE) as u32)
            } else {
                10f64.powf(k as f64 / PER_DECADE as f64).ceil() as u64
            }
        })
        .collect()
});

fn bucket(len: u64) -> usize {
    if len == 0 {
        return 0;
    }
    let e = &*EDGES;
    // A first guess from the logarithm, then corrected against the integer edges (no rounding surprises at 1000).
    let mut k = ((len as f64).log10() * PER_DECADE as f64) as usize;
    k = k.min(e.len() - 2);
    while k > 0 && len < e[k] {
        k -= 1;
    }
    while k + 1 < e.len() - 1 && len >= e[k + 1] {
        k += 1;
    }
    k + 1
}

/// Lower and upper size of bucket `b` (bucket 0 is exactly zero).
fn bounds(b: usize) -> (f64, f64) {
    if b == 0 {
        return (0.0, 0.0);
    }
    let e = &*EDGES;
    (e[b - 1] as f64, e[b] as f64)
}

/// A value `frac` (0–1) of the way through bucket `b`, on a log scale.
fn inside(b: usize, frac: f64) -> f64 {
    let (lo, hi) = bounds(b);
    if b == 0 || lo <= 0.0 {
        return lo;
    }
    lo * (hi / lo).powf(frac.clamp(0.0, 1.0))
}

/// Shared by every thread of a walk; each directory adds its files through a [`Batch`].
pub struct Histogram {
    count: Vec<AtomicU64>,
    alloc: Vec<AtomicU64>,
    logical: Vec<AtomicU64>,
    largest: AtomicU64,
    /// Large-file threshold (allocated bytes, the same test as the large-file list) and what is at or above it.
    threshold: u64,
    above_files: AtomicU64,
    above_bytes: AtomicU64,
}

impl Histogram {
    pub fn new(threshold: u64) -> Self {
        let zeros = || (0..BUCKETS).map(|_| AtomicU64::new(0)).collect();
        Self {
            count: zeros(),
            alloc: zeros(),
            logical: zeros(),
            largest: AtomicU64::new(0),
            threshold,
            above_files: AtomicU64::new(0),
            above_bytes: AtomicU64::new(0),
        }
    }

    /// Collects one directory's files locally; they reach the shared counters when the batch is dropped, once per
    /// bucket used instead of once per file.
    pub fn batch(&self) -> Batch<'_> {
        Batch { h: self, used: Vec::new(), largest: 0, above_files: 0, above_bytes: 0 }
    }

    /// The summary for the UI (see the module documentation for which figures are exact).
    pub fn summary(&self) -> Distribution {
        let load = |v: &[AtomicU64]| v.iter().map(|a| a.load(Ordering::Relaxed)).collect::<Vec<u64>>();
        let (count, alloc, logical) = (load(&self.count), load(&self.alloc), load(&self.logical));
        let files: u64 = count.iter().sum();
        let bytes: u64 = alloc.iter().sum();
        let logical_total: u64 = logical.iter().sum();
        let largest = self.largest.load(Ordering::Relaxed);
        let quantile = |q: f64| -> u64 {
            if files == 0 {
                return 0;
            }
            let target = q * files as f64;
            let mut seen = 0.0;
            for (b, &n) in count.iter().enumerate() {
                if n == 0 {
                    continue;
                }
                if seen + n as f64 >= target {
                    let v = inside(b, (target - seen) / n as f64);
                    return (v.round() as u64).min(largest);
                }
                seen += n as f64;
            }
            largest
        };

        // From the largest files down: the concentration curve and what the top 1 % and 10 % hold.
        let mut curve = vec![CurvePoint { files: 0.0, space: 0.0 }];
        let (mut cum_n, mut cum_b) = (0u64, 0u64);
        for b in (0..BUCKETS).rev() {
            if count[b] == 0 {
                continue;
            }
            cum_n += count[b];
            cum_b += alloc[b];
            curve.push(CurvePoint { files: ratio(cum_n, files), space: ratio(cum_b, bytes) });
        }
        let top_share = |f: f64| -> f64 {
            if files == 0 || bytes == 0 {
                return 0.0;
            }
            let want = f * files as f64;
            let (mut taken, mut held) = (0.0, 0.0);
            for b in (0..BUCKETS).rev() {
                let n = count[b] as f64;
                if n == 0.0 {
                    continue;
                }
                let take = n.min(want - taken);
                // Inside a bucket the files are taken as equally large.
                held += alloc[b] as f64 * take / n;
                taken += take;
                if taken >= want {
                    break;
                }
            }
            held / bytes as f64
        };
        // Half of the space is in files at least this large.
        let half_space_at = {
            let mut acc = 0u64;
            let mut at = 0.0;
            for b in (0..BUCKETS).rev() {
                if alloc[b] == 0 {
                    continue;
                }
                if (acc + alloc[b]) as f64 >= bytes as f64 / 2.0 {
                    let need = (bytes as f64 / 2.0 - acc as f64) / alloc[b] as f64;
                    at = inside(b, 1.0 - need);
                    break;
                }
                acc += alloc[b];
            }
            (at.round() as u64).min(largest)
        };
        // Gini from the concentration curve: twice the area under it, minus one.
        let area: f64 = curve.windows(2).map(|w| (w[1].files - w[0].files) * (w[1].space + w[0].space) / 2.0).sum();
        let gini = if files > 1 && bytes > 0 { (2.0 * area - 1.0).clamp(0.0, 1.0) } else { 0.0 };

        // Decade bins, exact (decade edges are bucket edges): < 1 KB (empty files included), 1–10 KB, …, ≥ 10 GB.
        let mut bins = Vec::new();
        let first = 3 * PER_DECADE; // 1 KB
        let last = 10 * PER_DECADE; // 10 GB
        let mut push = |lo: u64, hi: Option<u64>, range: std::ops::Range<usize>| {
            let range = range.start..range.end.min(BUCKETS);
            bins.push(Bin { lo, hi, files: count[range.clone()].iter().sum(), bytes: alloc[range].iter().sum() });
        };
        push(0, Some(1_000), 0..first + 1);
        let mut b = first + 1;
        while b < last + 1 {
            let lo = EDGES[b - 1];
            push(lo, Some(lo * 10), b..b + PER_DECADE);
            b += PER_DECADE;
        }
        push(EDGES[last], None, last + 1..BUCKETS);

        Distribution {
            files,
            bytes,
            logical_bytes: logical_total,
            empty: count[0],
            mean: logical_total.checked_div(files).unwrap_or(0),
            median: quantile(0.5),
            p90: quantile(0.9),
            p99: quantile(0.99),
            largest,
            half_space_at,
            top1_share: top_share(0.01),
            top10_share: top_share(0.10),
            gini,
            bins,
            curve,
            threshold: self.threshold,
            above_files: self.above_files.load(Ordering::Relaxed),
            above_bytes: self.above_bytes.load(Ordering::Relaxed),
        }
    }
}

fn ratio(a: u64, b: u64) -> f64 {
    if b == 0 { 0.0 } else { a as f64 / b as f64 }
}

/// One directory's files, flushed to the [`Histogram`] on drop.
pub struct Batch<'a> {
    h: &'a Histogram,
    /// (bucket, files, allocated, logical); a directory touches few buckets, so a short list beats a map.
    used: Vec<(usize, u64, u64, u64)>,
    largest: u64,
    above_files: u64,
    above_bytes: u64,
}

impl Batch<'_> {
    /// A regular file of `len` logical bytes taking `alloc` bytes on disk.
    pub fn add(&mut self, len: u64, alloc: u64) {
        let b = bucket(len);
        match self.used.iter_mut().find(|u| u.0 == b) {
            Some(u) => {
                u.1 += 1;
                u.2 += alloc;
                u.3 += len;
            }
            None => self.used.push((b, 1, alloc, len)),
        }
        self.largest = self.largest.max(len);
        if alloc >= self.h.threshold {
            self.above_files += 1;
            self.above_bytes += alloc;
        }
    }
}

impl Drop for Batch<'_> {
    fn drop(&mut self) {
        let h = self.h;
        for &(b, n, a, l) in &self.used {
            h.count[b].fetch_add(n, Ordering::Relaxed);
            h.alloc[b].fetch_add(a, Ordering::Relaxed);
            h.logical[b].fetch_add(l, Ordering::Relaxed);
        }
        if !self.used.is_empty() {
            h.largest.fetch_max(self.largest, Ordering::Relaxed);
        }
        if self.above_files > 0 {
            h.above_files.fetch_add(self.above_files, Ordering::Relaxed);
            h.above_bytes.fetch_add(self.above_bytes, Ordering::Relaxed);
        }
    }
}

/// A class of sizes `[lo, hi)` (`hi` = None: no upper bound), with how many files fall in it and the space they take.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Bin {
    pub lo: u64,
    pub hi: Option<u64>,
    pub files: u64,
    pub bytes: u64,
}

/// A point of the concentration curve: the largest `files` share of the files takes `space` share of the space.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct CurvePoint {
    pub files: f64,
    pub space: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Distribution {
    pub files: u64,
    /// Allocated bytes: the space the files take on disk.
    pub bytes: u64,
    /// Sum of the files' sizes (clones, compressed and sparse files take less space than this).
    pub logical_bytes: u64,
    pub empty: u64,
    /// Mean size (exact).
    pub mean: u64,
    /// Size quantiles (within one bucket).
    pub median: u64,
    pub p90: u64,
    pub p99: u64,
    pub largest: u64,
    /// Half of the space is in files at least this large.
    pub half_space_at: u64,
    /// Share of the space taken by the largest 1 % and 10 % of the files.
    pub top1_share: f64,
    pub top10_share: f64,
    /// 0 = every file the same size, close to 1 = a few files take all the space.
    pub gini: f64,
    pub bins: Vec<Bin>,
    /// From (0, 0) to (1, 1), largest files first.
    pub curve: Vec<CurvePoint>,
    pub threshold: u64,
    pub above_files: u64,
    pub above_bytes: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fill(sizes: &[(u64, u64)], threshold: u64) -> Distribution {
        let h = Histogram::new(threshold);
        {
            let mut b = h.batch();
            for &(len, alloc) in sizes {
                b.add(len, alloc);
            }
        }
        h.summary()
    }

    /// Deterministic sizes spread over 1 B .. 10 GB on a log scale.
    fn log_uniform(n: usize) -> Vec<u64> {
        let mut x: u64 = 0x9e37_79b9_7f4a_7c15;
        (0..n)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                let u = (x >> 11) as f64 / (1u64 << 53) as f64;
                10f64.powf(u * 10.0).round().max(1.0) as u64
            })
            .collect()
    }

    #[test]
    fn buckets_split_exactly_at_powers_of_ten() {
        assert_eq!(bucket(0), 0);
        assert_eq!(bucket(1), 1);
        for d in 1..=14u32 {
            let p = 10u64.pow(d);
            assert_eq!(bucket(p), d as usize * PER_DECADE + 1, "10^{d}");
            assert_eq!(bucket(p - 1), d as usize * PER_DECADE, "10^{d} - 1");
        }
        assert_eq!(bucket(u64::MAX), BUCKETS - 1);
        // Every size lands in a bucket whose bounds contain it.
        for len in log_uniform(20_000) {
            let (lo, hi) = bounds(bucket(len));
            assert!(lo <= len as f64 && (len as f64) < hi, "{len} in [{lo}, {hi})");
        }
    }

    #[test]
    fn totals_bins_and_threshold_are_exact() {
        let sizes = [(0, 0), (500, 4096), (999, 4096), (1000, 4096), (2_500_000, 2_510_848), (70_000_000, 70_000_640)];
        let d = fill(&sizes, 70_000_000);
        assert_eq!(d.files, 6);
        assert_eq!(d.empty, 1);
        assert_eq!(d.bytes, sizes.iter().map(|s| s.1).sum::<u64>());
        assert_eq!(d.logical_bytes, sizes.iter().map(|s| s.0).sum::<u64>());
        assert_eq!(d.mean, d.logical_bytes / 6);
        assert_eq!(d.largest, 70_000_000);
        assert_eq!((d.above_files, d.above_bytes), (1, 70_000_640));
        // < 1 KB holds the empty file, 500 and 999; 1 KB starts the next bin.
        assert_eq!((d.bins[0].lo, d.bins[0].hi, d.bins[0].files), (0, Some(1000), 3));
        assert_eq!((d.bins[1].lo, d.bins[1].files), (1000, 1));
        let b_mb = d.bins.iter().find(|b| b.lo == 1_000_000).unwrap();
        assert_eq!((b_mb.files, b_mb.bytes), (1, 2_510_848));
        let last = d.bins.last().unwrap();
        assert_eq!((last.lo, last.hi), (10_000_000_000, None));
        assert_eq!(d.bins.len(), 9);
        assert_eq!(d.bins.iter().map(|b| b.files).sum::<u64>(), d.files);
        assert_eq!(d.bins.iter().map(|b| b.bytes).sum::<u64>(), d.bytes);
    }

    #[test]
    fn quantiles_are_within_one_bucket_of_the_exact_ones() {
        let mut sizes = log_uniform(50_000);
        let d = fill(&sizes.iter().map(|&s| (s, s)).collect::<Vec<_>>(), u64::MAX);
        sizes.sort_unstable();
        let exact = |q: f64| sizes[((q * sizes.len() as f64).ceil() as usize).saturating_sub(1)] as f64;
        let width = 10f64.powf(1.0 / PER_DECADE as f64);
        for (q, got) in [(0.5, d.median), (0.9, d.p90), (0.99, d.p99)] {
            let r = got as f64 / exact(q);
            assert!(r > 1.0 / width && r < width, "q{q}: {got} vs {}", exact(q));
        }
        assert_eq!(d.largest, *sizes.last().unwrap());
        // The half-space size: the exact one from the sorted list, within a bucket.
        let total: u64 = sizes.iter().sum();
        let mut acc = 0;
        let half = sizes.iter().rev().find(|&&s| {
            acc += s;
            acc * 2 >= total
        });
        let r = d.half_space_at as f64 / *half.unwrap() as f64;
        assert!(r > 1.0 / width && r < width, "half space {} vs {:?}", d.half_space_at, half);
    }

    #[test]
    fn concentration_of_equal_and_of_skewed_sizes() {
        let equal = fill(&vec![(5000, 8192); 1000], u64::MAX);
        assert!((equal.top1_share - 0.01).abs() < 1e-9);
        assert!((equal.top10_share - 0.10).abs() < 1e-9);
        assert!(equal.gini < 0.01, "{}", equal.gini);
        let r = equal.median as f64 / 5000.0;
        assert!(r > 0.89 && r < 1.13, "{}", equal.median);

        let mut skewed = vec![(100, 4096); 999];
        skewed.push((40_000_000_000, 40_000_000_000));
        let s = fill(&skewed, u64::MAX);
        assert!(s.top1_share > 0.99, "{}", s.top1_share);
        assert!(s.gini > 0.98, "{}", s.gini);
        assert!(s.half_space_at > 10_000_000_000);
        let c = &s.curve;
        assert_eq!((c[0].files, c[0].space), (0.0, 0.0));
        assert!((c.last().unwrap().files - 1.0).abs() < 1e-12 && (c.last().unwrap().space - 1.0).abs() < 1e-12);
        assert!(c.windows(2).all(|w| w[1].files >= w[0].files && w[1].space >= w[0].space));
    }

    #[test]
    fn an_empty_walk_summarizes_to_zeros() {
        let d = Histogram::new(1).summary();
        assert_eq!((d.files, d.bytes, d.median, d.p99, d.largest, d.half_space_at), (0, 0, 0, 0, 0, 0));
        assert_eq!((d.top1_share, d.top10_share, d.gini), (0.0, 0.0, 0.0));
        assert!(d.bins.iter().all(|b| b.files == 0));
        assert!(serde_json::to_string(&d).is_ok(), "no NaN");
    }

    #[test]
    fn batches_from_many_threads_add_up() {
        use rayon::prelude::*;
        let h = Histogram::new(1_000_000);
        (0..1000u64).into_par_iter().for_each(|i| {
            let mut b = h.batch();
            for j in 0..100u64 {
                b.add(i * 1000 + j, (i * 1000 + j).div_ceil(4096) * 4096);
            }
        });
        let d = h.summary();
        assert_eq!(d.files, 100_000);
        assert_eq!(d.logical_bytes, (0..100_000u64).map(|k| (k / 100) * 1000 + k % 100).sum::<u64>());
        assert_eq!(d.largest, 999 * 1000 + 99);
    }
}
