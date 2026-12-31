//! Optional measurements of the actual build path. Only the benchmark starts
//! the clock. The compiler and stdio server skip reading the host timer.
use super::*;
use std::time::Instant;

#[derive(Default)]
pub struct BuildTimer {
    last: Option<Instant>,
    intervals: Vec<(&'static str, u64)>,
    pub(super) expanded_bytes: usize,
    pub(super) assembly_bytes: usize,
}
impl BuildTimer {
    pub fn start() -> Self {
        Self {
            intervals: Vec::with_capacity(10),
            last: Some(Instant::now()),
            ..Default::default()
        }
    }
    pub(super) fn mark(&mut self, stage: &'static str) {
        if let Some(prev) = self.last {
            let now = Instant::now();
            self.intervals
                .push((stage, now.duration_since(prev).as_nanos() as u64));
            self.last = Some(now);
        }
    }
}

pub fn median_ns(sorted: &[u64]) -> u64 {
    let n = sorted.len();
    sorted[(n - 1) / 2].midpoint(sorted[n / 2])
}

#[derive(Default)]
pub struct StageSamples {
    samples: BTreeMap<&'static str, Vec<u64>>,
    expanded: usize,
    assembly: usize,
}
impl StageSamples {
    pub fn push(&mut self, measurements: BuildTimer) {
        self.expanded = measurements.expanded_bytes;
        self.assembly = measurements.assembly_bytes;
        for (name, ns) in measurements.intervals {
            self.samples.entry(name).or_default().push(ns);
        }
    }
    pub fn summary(mut self) -> Value {
        let mut result = json!({"expanded_ax_bytes":self.expanded,"assembly_source_bytes":self.assembly,"timings":{}});
        for (name, x) in &mut self.samples {
            x.sort_unstable();
            let n = x.len();
            let median = median_ns(x);
            let mut row = json!({"count":n,"median_ns":median,"min_ns":x[0],"max_ns":x[n-1],"p95_ns":x[(95*n).div_ceil(100)-1]});
            let bytes = match *name {
                "parse" => self.expanded,
                "assemble" => self.assembly,
                _ => 0,
            };
            if bytes != 0 && median != 0 {
                row["source_bytes_per_second"] =
                    json!(bytes as u128 * 1_000_000_000 / u128::from(median));
            }
            result["timings"][*name] = row;
        }
        result
    }
}
#[test]
fn summaries_use_both_central_samples() {
    let mut s = StageSamples::default();
    for ns in [200, 100, 800, 400] {
        s.push(BuildTimer {
            intervals: vec![("parse", ns)],
            expanded_bytes: 6,
            ..Default::default()
        })
    }
    let v = s.summary();
    assert_eq!(
        v["timings"]["parse"],
        json!({"count":4,"median_ns":300,"min_ns":100,"p95_ns":800,"max_ns":800,"source_bytes_per_second":20_000_000})
    );
}
