use personal_input::samples::Sample;
use serde_json::{json, Value};
use std::{collections::BTreeMap, time::Duration};

/// Process CPU time includes every inference thread, excluding other processes.
#[cfg(windows)]
pub fn cpu_us() -> Option<u64> {
    use windows::Win32::{
        Foundation::FILETIME,
        System::Threading::{GetCurrentProcess, GetProcessTimes},
    };
    let (mut start, mut end, mut kernel, mut user) = Default::default();
    // SAFETY: the current process handle is valid and all output pointers are local.
    unsafe {
        GetProcessTimes(
            GetCurrentProcess(),
            &mut start,
            &mut end,
            &mut kernel,
            &mut user,
        )
    }
    .ok()?;
    let ticks = |t: FILETIME| u64::from(t.dwHighDateTime) << 32 | u64::from(t.dwLowDateTime);
    Some((ticks(kernel) + ticks(user)) / 10)
}

#[cfg(not(windows))]
pub fn cpu_us() -> Option<u64> {
    None
}

#[derive(Default)]
pub struct Counts {
    samples: usize,
    first: usize,
    three: usize,
    timeouts: usize,
    visible: Vec<u64>,
}

impl Counts {
    pub fn add(&mut self, target: &str, shown: &[String], elapsed: Duration, timeout: bool) {
        self.samples += 1;
        self.timeouts += usize::from(timeout);
        if !shown.is_empty() {
            self.visible.push(elapsed.as_nanos() as u64);
            self.first += usize::from(shown[0] == target);
            self.three += usize::from(shown.iter().take(3).any(|w| w == target));
        }
    }
    pub fn report(mut self) -> Value {
        self.visible.sort_unstable();
        let percentile = |n: usize| {
            let rank = (self.visible.len() * n).div_ceil(100).checked_sub(1)?;
            Some(self.visible[rank] as f64 / 1000.)
        };
        let rate = |count| (self.samples > 0).then(|| count as f64 / self.samples as f64);
        json!({
            "samples":self.samples, "top1":rate(self.first), "top3":rate(self.three),
            "coverage":rate(self.visible.len()), "false_positive":rate(self.visible.len() - self.three),
            "timeout":rate(self.timeouts), "first_p50_us":percentile(50), "first_p95_us":percentile(95)
        })
    }
}

pub struct Groups<'a> {
    history: BTreeMap<(&'a str, &'a str), &'a str>,
    all: Counts,
    repeated: Counts,
    changed: Counts,
    new_context: Counts,
    sparse: Counts,
    stops: Counts,
    sparse_stops: Counts,
}
impl<'a> Groups<'a> {
    pub fn new(train: &'a [Sample]) -> Self {
        Self {
            history: train
                .iter()
                .map(|s| ((s.left.as_str(), s.right.as_str()), s.target.as_str()))
                .collect(),
            all: Counts::default(),
            repeated: Counts::default(),
            changed: Counts::default(),
            new_context: Counts::default(),
            sparse: Counts::default(),
            stops: Counts::default(),
            sparse_stops: Counts::default(),
        }
    }
    pub fn record(
        &mut self,
        sample: &Sample,
        shown: &[String],
        elapsed: Duration,
        timeout: bool,
        sparse: bool,
    ) {
        let group = if sample.target.is_empty() {
            if sparse {
                &mut self.sparse_stops
            } else {
                &mut self.stops
            }
        } else if sparse {
            &mut self.sparse
        } else {
            self.all.add(&sample.target, shown, elapsed, timeout);
            match self
                .history
                .get(&(sample.left.as_str(), sample.right.as_str()))
            {
                None => &mut self.new_context,
                Some(&t) if t == sample.target => &mut self.repeated,
                Some(_) => &mut self.changed,
            }
        };
        group.add(&sample.target, shown, elapsed, timeout);
    }
    pub fn report(self) -> Value {
        json!({"all":self.all.report(), "repeated":self.repeated.report(),
            "changed":self.changed.report(), "new_context":self.new_context.report(),
            "sparse":self.sparse.report(),
            "stops":self.stops.report(),"sparse_stops":self.sparse_stops.report()})
    }
}

#[cfg(windows)]
pub fn peak_bytes() -> Option<usize> {
    use windows::Win32::System::{
        ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS},
        Threading::GetCurrentProcess,
    };
    let mut counters = PROCESS_MEMORY_COUNTERS::default();
    // SAFETY: current process handle, writable struct and matching byte count.
    unsafe {
        GetProcessMemoryInfo(
            GetCurrentProcess(),
            &mut counters,
            size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        )
        .ok()?;
    }
    Some(counters.PeakWorkingSetSize)
}

#[cfg(not(windows))]
pub fn peak_bytes() -> Option<usize> {
    std::fs::read_to_string("/proc/self/status")
        .ok()?
        .lines()
        .find(|line| line.starts_with("VmHWM:"))?
        .split_whitespace()
        .nth(1)?
        .parse::<usize>()
        .ok()?
        .checked_mul(1024)
}
