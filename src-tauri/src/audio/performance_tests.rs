use super::*;
use crate::{library::write_test_mp3, performance_tests::print_distribution};
use std::hint::black_box;

const RATE: usize = 48_000;
const CHANNELS: usize = 2;

fn config() -> StreamConfig {
    StreamConfig {
        channels: CHANNELS as u16,
        sample_rate: RATE as u32,
        buffer_size: cpal::BufferSize::Default,
    }
}

#[test]
fn chat_mix_matches_v056_for_voice_sound_and_both() {
    let cases = [
        (0.5, [0.0, 0.0], [1.0 / 3.0, 1.0 / 3.0]),
        (0.0, [0.5, -0.5], [0.2, -0.2]),
        (0.5, [0.5, -0.5], [3.0 / 7.0, 0.2]),
    ];
    for (voice, effect, expected) in cases {
        let shared = AudioShared::new(&AudioSettings {
            transmit_volume: 0.5,
            ..Default::default()
        });
        *shared.virtual_config.lock() = Some(OutputRoute::new(config()));
        capture_microphone(&shared, &[voice, voice], 1, RATE);
        shared.virtual_out.lock().extend(effect);
        let mut output = OutputCallback::new(config(), true);
        let mut rendered = [0.0f32; CHANNELS];
        output.render(&shared, &mut rendered);
        for (actual, expected) in rendered.into_iter().zip(expected) {
            assert!((actual - expected).abs() < f32::EPSILON);
        }
    }
}

#[test]
#[ignore = "performance baseline measures decoder and callback costs independently of devices"]
fn performance_baseline_audio() {
    let scratch = tempfile::tempdir().unwrap();
    let path = scratch.path().join("first-block.mp3");
    write_test_mp3(&path);
    let engine = AudioEngine::new(&AudioSettings::default());
    *engine.shared.local_config.lock() = Some(OutputRoute::new(config()));
    let track = CurrentTrack {
        id: "baseline".into(),
        title: "Baseline".into(),
        path,
        duration_ms: 156,
    };
    let mut first_output = Vec::new();
    for index in 0..101 {
        let track = track.clone();
        let start = Instant::now();
        engine.start_track(track, 0, false).unwrap();
        while engine.shared.local.lock().is_empty() {
            assert!(
                start.elapsed() < Duration::from_secs(1),
                "The decoder did not produce audio"
            );
            thread::yield_now();
        }
        let elapsed = start.elapsed();
        if index != 0 {
            first_output.push(elapsed);
        }
    }
    engine.stop();
    print_distribution("play_request_to_first_queued_block", &mut first_output);

    let shared = AudioShared::new(&AudioSettings::default());
    *shared.virtual_config.lock() = Some(OutputRoute::new(config()));
    let mut output = OutputCallback::new(config(), true);
    let mut buffer = [0.0f32; 480 * CHANNELS];
    let mut mix = Vec::new();
    for index in 0..1001 {
        let mut microphone = shared.microphone.lock();
        microphone.clear();
        microphone.extend([0.25; 481]);
        drop(microphone);
        shared.virtual_out.lock().extend([0.5; 480 * CHANNELS]);
        let start = Instant::now();
        output.render(&shared, &mut buffer);
        let elapsed = start.elapsed();
        black_box(&buffer);
        if index != 0 {
            mix.push(elapsed);
        }
    }
    print_distribution("mix_chat_10_ms", &mut mix);

    let input = vec![0.25; 441_000 * CHANNELS];
    let mut resample = Vec::new();
    for index in 0..101 {
        let start = Instant::now();
        black_box(Resampler::default().process(
            black_box(&input),
            CHANNELS,
            44_100,
            CHANNELS,
            RATE as u32,
        ));
        let elapsed = start.elapsed();
        if index != 0 {
            resample.push(elapsed);
        }
    }
    print_distribution("resample_10_s_44100_to_48000", &mut resample);
}

#[test]
#[ignore = "simulates hours of audio without touching devices or Windows audio settings"]
fn performance_baseline_audio_endurance() {
    for (mic_clock, output_clock, block_ms) in [
        (48_000, 48_000, 10),
        (48_048, 48_000, 10),
        (48_048, 48_000, 20),
        (48_000, 48_048, 10),
        (48_000, 48_048, 20),
    ] {
        simulate_session(mic_clock, output_clock, block_ms);
    }
    exercise_rapid_transport();
}

fn simulate_session(mic_clock: u64, output_clock: u64, block_ms: usize) {
    let shared = AudioShared::new(&AudioSettings::default());
    let route = OutputRoute::new(config());
    *shared.virtual_config.lock() = Some(route.clone());
    let mut output = OutputCallback::new(config(), true);
    let mut local = OutputCallback::new(config(), false);
    let frames = RATE * block_ms / 1_000;
    let voice = vec![0.25f32; frames];
    let effect = vec![0.5f32; frames * CHANNELS];
    let mut rendered = vec![0.0f32; frames * CHANNELS];
    for _ in 0..2 {
        capture_microphone(&shared, &voice, 1, RATE);
    }
    let mut next_mic = frames as u64;
    let mut input_drops = 0usize;
    let mut mic_missing = 0usize;
    let mut clip_missing = 0usize;
    let latency_start = shared.microphone.lock().len();
    let memory_start = queue_bytes(&shared, &local);
    let rss_start = perf_log::resources().1;
    let mut depth = (usize::MAX, 0usize, 0u64);
    let mut track_depth = (usize::MAX, 0usize, 0u64);
    let mut clip_callbacks = 0u64;
    let mut callbacks = 0u64;
    let started = Instant::now();

    // The streams are configured at the same nominal rate. Their hardware clocks
    // deliver equal-size blocks at different cadences under the off-nominal cases.
    for time in (0..output_clock * 3 * 60 * 60).step_by(frames) {
        while next_mic * output_clock <= time * mic_clock {
            input_drops += (shared.microphone.lock().len() + frames)
                .saturating_sub(RATE * QUEUE_MILLIS / 1000);
            capture_microphone(&shared, &voice, 1, RATE);
            next_mic += frames as u64;
        }
        let clip = time % (30 * output_clock) < output_clock;
        if clip {
            for queue in [&shared.local, &shared.virtual_out] {
                queue.lock().extend(effect.iter().copied());
            }
        }
        let before = shared.microphone.lock().len();
        let queued = shared.virtual_out.lock().len();
        output.render(&shared, &mut rendered);
        black_box(&rendered);
        local.render(&shared, &mut rendered);
        black_box(&rendered);
        let after = shared.microphone.lock().len();
        let missing = frames.saturating_sub(before.saturating_sub(after));
        mic_missing += missing;
        if clip {
            clip_missing += effect.len().saturating_sub(queued);
            record_depth(&mut track_depth, queued / CHANNELS);
            clip_callbacks += 1;
        }
        record_depth(&mut depth, after);
        callbacks += 1;
    }
    let latency_end = shared.microphone.lock().len();
    let memory_end = queue_bytes(&shared, &local);
    let rss_end = perf_log::resources().1;
    let ms = |frames: usize| frames as f64 * 1000.0 / RATE as f64;
    assert!(depth.1 <= RATE * QUEUE_MILLIS / 1000);
    assert_eq!(clip_missing, 0);
    println!(
        "endurance mic={mic_clock} out={output_clock} block={block_ms}ms wall={:.1}s mic_missing_frames={mic_missing} input_dropped_frames={input_drops} clip_missing_samples={clip_missing} mic_queue_min_mean_max_frames={}/{:.1}/{} clip_queue_min_mean_max_frames={}/{:.1}/{} mic_delay_ms={:.2}->{:.2} queue_capacity_bytes={memory_start}->{memory_end} working_set_bytes={rss_start:?}->{rss_end:?}",
        started.elapsed().as_secs_f64(),
        depth.0,
        depth.2 as f64 / callbacks as f64,
        depth.1,
        track_depth.0,
        track_depth.2 as f64 / clip_callbacks as f64,
        track_depth.1,
        ms(latency_start),
        ms(latency_end),
    );
}

fn record_depth(depth: &mut (usize, usize, u64), frames: usize) {
    depth.0 = depth.0.min(frames);
    depth.1 = depth.1.max(frames);
    depth.2 += frames as u64;
}

fn queue_bytes(shared: &AudioShared, local: &OutputCallback) -> usize {
    (shared.microphone.lock().capacity()
        + shared.local.lock().capacity()
        + shared.virtual_out.lock().capacity()
        + local.monitor.delay.capacity())
        * size_of::<f32>()
}

fn exercise_rapid_transport() {
    let scratch = tempfile::tempdir().unwrap();
    let path = scratch.path().join("transport.mp3");
    write_test_mp3(&path);
    let engine = AudioEngine::new(&AudioSettings::default());
    let route = OutputRoute::new(config());
    *engine.shared.local_config.lock() = Some(route.clone());
    let track = CurrentTrack {
        id: "transport".into(),
        title: "Transport".into(),
        path,
        duration_ms: 156,
    };
    let mut rendered = [0.0f32; 480 * CHANNELS];
    let mut local = OutputCallback::new(config(), false);
    let mut stale = 0usize;
    thread::scope(|scope| {
        let (request, pending) = std::sync::mpsc::sync_channel::<()>(0);
        let (stopped, acknowledgement) = std::sync::mpsc::sync_channel::<u64>(0);
        let engine = &engine;
        scope.spawn(move || {
            while pending.recv().is_ok() {
                engine.start_track(track.clone(), 0, false).unwrap();
                // Same internal start path used by seek, without device configuration.
                engine.start_track(track.clone(), 45, false).unwrap();
                engine.set_output(OutputMode::SoloYo, 0.25, 0.75);
                let generation = engine.shared.generation.load(Ordering::SeqCst);
                engine.stop();
                stopped.send(generation).unwrap();
            }
        });
        let old = OutputBlock {
            queue: &engine.shared.local,
            route: &route,
            samples: vec![0.75; rendered.len()],
        };
        for _ in 0..256 {
            request.send(()).unwrap();
            local.render(&engine.shared, &mut rendered);
            let previous = acknowledgement.recv().unwrap();
            old.append_latest(previous, &engine.shared.generation);
            local.render(&engine.shared, &mut rendered);
            stale += rendered.iter().filter(|sample| **sample != 0.0).count();
        }
    });
    assert_eq!(
        stale, 0,
        "Samples from an old generation reached the output after stop"
    );
    println!("rapid_transport cycles=256 old_samples_after_stop={stale}");
}
