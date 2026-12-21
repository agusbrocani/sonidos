use crate::{library, settings::SettingsStore};
use std::{fs, hint::black_box, time::Duration};

pub(crate) fn print_distribution(name: &str, samples: &mut [Duration]) {
    samples.sort_unstable();
    let percentile = |fraction: f64| {
        let index = (samples.len() as f64 * fraction).ceil() as usize - 1;
        samples[index].as_secs_f64() * 1_000.0
    };
    println!(
        "{name} (n={}): p50={:.4} ms, p95={:.4} ms, p99={:.4} ms, max={:.4} ms",
        samples.len(),
        percentile(0.50),
        percentile(0.95),
        percentile(0.99),
        percentile(1.0),
    );
}

#[test]
#[ignore = "performance baseline uses 5000 temporary MP3s"]
fn performance_baseline_library() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().join("library");
    fs::create_dir(&root).unwrap();
    for index in 0..5_000 {
        library::write_test_mp3(&root.join(format!("sound-{index:04}.mp3")));
    }
    let data = temporary.path().join("app-data");
    let mut initial = Vec::new();
    let mut reconciliation = Vec::new();
    let mut reconciliation_cpu = Vec::new();
    let mut save = Vec::new();
    for sample in 0..31 {
        let catalog = library::LibraryManager::default();
        let mut store = SettingsStore::load(&data.join(sample.to_string())).unwrap();
        store.data.settings.root = Some(root.to_string_lossy().into_owned());
        let start = std::time::Instant::now();
        let snapshot = catalog.scan(&mut store).unwrap();
        let scanned = start.elapsed();
        assert_eq!(snapshot.sounds.len(), 5_000);
        let cpu_start = crate::perf_log::resources().0;
        let start = std::time::Instant::now();
        black_box(catalog.scan(&mut store).unwrap());
        let reconciled = start.elapsed();
        let cpu_end = crate::perf_log::resources().0;
        let start = std::time::Instant::now();
        store.save().unwrap();
        let saved = start.elapsed();
        if sample != 0 {
            initial.push(scanned);
            reconciliation.push(reconciled);
            if let (Some(start), Some(end)) = (cpu_start, cpu_end) {
                reconciliation_cpu.push(Duration::from_nanos((end - start) * 100));
            }
            save.push(saved);
        }
    }
    print_distribution("initial_scan_5000", &mut initial);
    print_distribution("reconcile_5000", &mut reconciliation);
    if !reconciliation_cpu.is_empty() {
        let mean = reconciliation_cpu.iter().sum::<Duration>().as_secs_f64()
            / reconciliation_cpu.len() as f64;
        print_distribution("reconcile_cpu_5000", &mut reconciliation_cpu);
        println!(
            "reconcile_cpu_5000 at one scan per 3 s: {:.2}% of one core",
            mean / 3.0 * 100.0
        );
    }
    print_distribution("save_settings_5000", &mut save);
}
