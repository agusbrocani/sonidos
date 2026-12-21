use parking_lot::Mutex;
use serde_json::{Value, json};
use std::{
    cell::Cell,
    fs::{File, OpenOptions},
    io::Write,
    path::Path,
    sync::{
        OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

static TRACE: OnceLock<Trace> = OnceLock::new();
thread_local! {
    static SHORTCUT: Cell<Option<Instant>> = const { Cell::new(None) };
}
const BUCKETS: usize = 256;
const RELAXED: Ordering = Ordering::Relaxed;
pub(crate) const FILE_NAME: &str = "rendimiento.jsonl";

pub(crate) struct Trace {
    start: Instant,
    reporter: Mutex<Reporter>,
    pub(crate) input: Histogram,
    pub(crate) chat: Histogram,
    pub(crate) local: Histogram,
    shortcut: Histogram,
    pub(crate) mic_queue: QueueDepth,
    pub(crate) chat_queue: QueueDepth,
    pub(crate) local_queue: QueueDepth,
    pub(crate) mic_delay_us: QueueDepth,
    pub(crate) input_block_us: AtomicU64,
    pub(crate) chat_block_us: AtomicU64,
    pub(crate) local_block_us: AtomicU64,
    pub(crate) mic_short: AtomicU64,
    pub(crate) sound_short: AtomicU64,
    pub(crate) xruns: AtomicU64,
    pub(crate) track: AtomicU64,
    shortcut_track: AtomicU64,
    shortcut_us: AtomicU64,
}

struct Reporter {
    file: File,
    last_report: Instant,
    last_cpu: Option<u64>,
    ready: bool,
}

pub(crate) fn requested() -> Option<Instant> {
    (std::env::var_os("SONIDOS_PERF_LOG").as_deref() == Some(std::ffi::OsStr::new("1")))
        .then(Instant::now)
}

pub(crate) fn start(directory: &Path, started: Instant) {
    let file = match OpenOptions::new()
        .create(true)
        .append(true)
        .open(directory.join(FILE_NAME))
    {
        Ok(file) => file,
        Err(error) => {
            eprintln!("No se pudo iniciar el registro de rendimiento: {error}");
            return;
        }
    };
    if TRACE
        .set(Trace {
            start: started,
            reporter: Mutex::new(Reporter {
                file,
                last_report: Instant::now(),
                last_cpu: resources().0,
                ready: false,
            }),
            input: Histogram::new(20),
            chat: Histogram::new(20),
            local: Histogram::new(20),
            shortcut: Histogram::new(1_000),
            mic_queue: QueueDepth::default(),
            chat_queue: QueueDepth::default(),
            local_queue: QueueDepth::default(),
            mic_delay_us: QueueDepth::default(),
            input_block_us: AtomicU64::new(0),
            chat_block_us: AtomicU64::new(0),
            local_block_us: AtomicU64::new(0),
            mic_short: AtomicU64::new(0),
            sound_short: AtomicU64::new(0),
            xruns: AtomicU64::new(0),
            track: AtomicU64::new(0),
            shortcut_track: AtomicU64::new(0),
            shortcut_us: AtomicU64::new(0),
        })
        .is_err()
    {
        return;
    }
    if let Err(error) = std::thread::Builder::new()
        .name("sonidos-performance".into())
        .spawn(|| {
            loop {
                std::thread::sleep(Duration::from_secs(60));
                flush();
            }
        })
    {
        eprintln!("No se pudo iniciar el informe periódico de rendimiento: {error}");
    }
}

pub(crate) fn current() -> Option<&'static Trace> {
    TRACE.get()
}

pub(crate) fn ready() {
    if let Some(trace) = current() {
        let mut reporter = trace.reporter.lock();
        if !reporter.ready {
            reporter.ready = true;
            let _ = writeln!(
                reporter.file,
                "{}",
                json!({
                    "event": "bootstrap_ready", "elapsed_us": micros(trace.start.elapsed()),
                })
            );
        }
    }
}

pub(crate) fn measure_shortcut<T>(operation: impl FnOnce() -> T) -> T {
    if current().is_none() {
        return operation();
    }
    let previous = SHORTCUT.replace(Some(Instant::now()));
    let value = operation();
    SHORTCUT.set(previous);
    value
}

pub(crate) fn flush() {
    let Some(trace) = current() else { return };
    let mut reporter = trace.reporter.lock();
    let (cpu, memory) = resources();
    let elapsed = reporter.last_report.elapsed();
    let cpu_percent = reporter.last_cpu.zip(cpu).map(|(before, now)| {
        now.saturating_sub(before) as f64 / (elapsed.as_secs_f64() * 10_000_000.0) * 100.0
    });
    reporter.last_report = Instant::now();
    reporter.last_cpu = cpu;
    let _ = writeln!(
        reporter.file,
        "{}",
        json!({
            "event": "audio_interval", "elapsed_us": micros(elapsed),
            "cpu_one_core_percent": cpu_percent, "resident_bytes": memory,
            "input_us": trace.input.take(),
            "chat_us": trace.chat.take(),
            "local_us": trace.local.take(),
            "input_last_block_us": trace.input_block_us.load(RELAXED),
            "chat_last_block_us": trace.chat_block_us.load(RELAXED),
            "local_last_block_us": trace.local_block_us.load(RELAXED),
            "shortcut_to_output_us": trace.shortcut.take(),
            "mic_queue_frames": trace.mic_queue.take(),
            "chat_queue_frames": trace.chat_queue.take(),
            "local_queue_frames": trace.local_queue.take(),
            "estimated_mic_queue_delay_us": trace.mic_delay_us.take(),
            "mic_short_callbacks": trace.mic_short.swap(0, RELAXED),
            "sound_short_callbacks": trace.sound_short.swap(0, RELAXED),
            "cpal_xruns": trace.xruns.swap(0, RELAXED),
        })
    );
}

impl Trace {
    pub(crate) fn new_track(&self, generation: u64) {
        self.track.store(generation, RELAXED);
        if let Some(started) = SHORTCUT.get() {
            self.shortcut_us.store(
                micros(started.saturating_duration_since(self.start)),
                RELAXED,
            );
            self.shortcut_track.store(generation, Ordering::Release);
        }
    }

    pub(crate) fn played(&self, generation: u64) {
        if generation == 0 || self.shortcut_track.load(Ordering::Acquire) != generation {
            return;
        }
        let started = self.shortcut_us.load(RELAXED);
        if self
            .shortcut_track
            .compare_exchange(generation, 0, Ordering::AcqRel, RELAXED)
            .is_ok()
        {
            self.shortcut
                .record_micros(micros(self.start.elapsed()).saturating_sub(started));
        }
    }
}

pub(crate) struct Histogram {
    counts: [AtomicU64; BUCKETS],
    width_us: u64,
    max_us: AtomicU64,
}

impl Histogram {
    fn new(width_us: u64) -> Self {
        Self {
            counts: [const { AtomicU64::new(0) }; BUCKETS],
            width_us,
            max_us: AtomicU64::new(0),
        }
    }

    pub(crate) fn record(&self, elapsed: Duration) {
        self.record_micros(micros(elapsed));
    }

    fn record_micros(&self, elapsed: u64) {
        let index = (elapsed / self.width_us).min((BUCKETS - 1) as u64) as usize;
        self.max_us.fetch_max(elapsed, RELAXED);
        self.counts[index].fetch_add(1, RELAXED);
    }

    fn take(&self) -> Option<Value> {
        let counts = self.counts.each_ref().map(|count| count.swap(0, RELAXED));
        let total = counts.iter().sum::<u64>();
        let max = self.max_us.swap(0, RELAXED);
        let percentile = |percent: u64| {
            let rank = (total * percent).div_ceil(100);
            let mut seen = 0;
            let index = counts
                .iter()
                .position(|count| {
                    seen += count;
                    seen >= rank
                })
                .unwrap();
            if index == BUCKETS - 1 {
                max
            } else {
                (index as u64 + 1) * self.width_us
            }
        };
        (total > 0).then(|| {
            json!({
                "samples": total, "p50_upper": percentile(50), "p95_upper": percentile(95),
                "p99_upper": percentile(99), "max": max,
            })
        })
    }
}

pub(crate) struct QueueDepth {
    min: AtomicU64,
    max: AtomicU64,
    sum: AtomicU64,
    samples: AtomicU64,
}

impl Default for QueueDepth {
    fn default() -> Self {
        Self {
            min: AtomicU64::new(u64::MAX),
            max: AtomicU64::new(0),
            sum: AtomicU64::new(0),
            samples: AtomicU64::new(0),
        }
    }
}

impl QueueDepth {
    pub(crate) fn record(&self, frames: usize) {
        let frames = frames as u64;
        self.min.fetch_min(frames, RELAXED);
        self.max.fetch_max(frames, RELAXED);
        self.sum.fetch_add(frames, RELAXED);
        self.samples.fetch_add(1, RELAXED);
    }

    fn take(&self) -> Option<Value> {
        let count = self.samples.swap(0, RELAXED);
        let max = self.max.swap(0, RELAXED);
        let min = self.min.swap(u64::MAX, RELAXED).min(max);
        let sum = self.sum.swap(0, RELAXED);
        (count > 0).then(|| json!({ "min": min, "mean": sum as f64 / count as f64, "max": max }))
    }
}

fn micros(elapsed: Duration) -> u64 {
    elapsed.as_micros().min(u64::MAX as u128) as u64
}

#[cfg(windows)]
pub(crate) fn resources() -> (Option<u64>, Option<usize>) {
    use windows_sys::Win32::{
        Foundation::FILETIME,
        System::{
            ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS},
            Threading::{GetCurrentProcess, GetProcessTimes},
        },
    };
    let mut creation = FILETIME::default();
    let mut exit = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    let size = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
    let mut memory = PROCESS_MEMORY_COUNTERS {
        cb: size,
        ..Default::default()
    };
    // These functions query the current process and write into live, sized buffers.
    let (times_ok, memory_ok) = unsafe {
        let process = GetCurrentProcess();
        (
            GetProcessTimes(process, &mut creation, &mut exit, &mut kernel, &mut user) != 0,
            K32GetProcessMemoryInfo(process, &mut memory, size) != 0,
        )
    };
    let ticks =
        |time: FILETIME| (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime);
    (
        times_ok.then(|| ticks(kernel) + ticks(user)),
        memory_ok.then_some(memory.WorkingSetSize),
    )
}

#[cfg(not(windows))]
pub(crate) fn resources() -> (Option<u64>, Option<usize>) {
    (None, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_latency_distribution_and_clears_the_interval() {
        let histogram = Histogram::new(20);
        for elapsed in [10, 30, 50, 79, 92] {
            histogram.record_micros(elapsed);
        }
        assert_eq!(
            histogram.take().unwrap(),
            json!({
                "samples": 5, "p50_upper": 60, "p95_upper": 100, "p99_upper": 100, "max": 92,
            })
        );
        assert!(histogram.take().is_none());
    }

    #[test]
    fn reports_queue_stats_including_an_empty_queue() {
        let depth = QueueDepth::default();
        for count in [0, 3, 9] {
            depth.record(count);
        }
        assert_eq!(
            depth.take().unwrap(),
            json!({ "min": 0, "mean": 4.0, "max": 9 })
        );
        assert!(depth.take().is_none());
    }
}
