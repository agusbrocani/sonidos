use super::*;
use super::{
    decoder::OutputBlock,
    microphone::{MIC_TARGET_MS, capture_microphone},
    outputs::QueuedSample,
    resample::TrackResampler,
};
use crate::{library::write_test_mp3, performance_tests::print_distribution};
use cpal::{FromSample, Sample, SampleFormat, SizedSample};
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
fn decoder_seeks_and_stops_at_trim_boundaries() {
    let scratch = tempfile::tempdir().unwrap();
    let path = scratch.path().join("trim.wav");
    crate::library::write_test_wav(&path, 600);
    let shared = AudioShared::new(&AudioSettings::default());
    let route = OutputRoute::new(config());
    *shared.local_config.lock() = Some(route.clone());
    decode_into_queues(
        &path,
        35,
        Some(SoundTrim {
            start_ms: 100,
            end_ms: 180,
        }),
        1.0,
        0,
        &shared,
    )
    .unwrap();
    assert_eq!(route.samples.len(), 45 * 48 * CHANNELS);
}

#[test]
#[ignore = "uses external WAV, OGG Vorbis and FLAC fixtures from SONIDOS_AUDIO_TEST_FIXTURES"]
fn optional_multichannel_formats_preserve_center_through_playback() {
    let directory =
        std::path::PathBuf::from(std::env::var_os("SONIDOS_AUDIO_TEST_FIXTURES").unwrap());
    for extension in ["wav", "ogg", "flac"] {
        let shared = AudioShared::new(&AudioSettings::default());
        let route = OutputRoute::new(config());
        *shared.local_config.lock() = Some(route.clone());
        let path = directory.join(format!("center.{extension}"));
        decode_into_queues(&path, 0, None, 1.0, 0, &shared).unwrap();
        assert!(route.samples.len() >= RATE * CHANNELS / 10, "{extension}");
        let mut callback = OutputCallback::new(config(), false, &route, None, None);
        let mut frames = [0.0f32; 4_800 * CHANNELS];
        callback.render(&shared, &mut frames);
        let peak = frames
            .iter()
            .fold(0.0f32, |peak, value| peak.max(value.abs()));
        assert!((0.08..0.4).contains(&peak), "{extension}: peak {peak}");
        assert!(
            frames
                .as_chunks::<2>()
                .0
                .iter()
                .all(|frame| (frame[0] - frame[1]).abs() < 0.01),
            "{extension}"
        );
    }
}

fn fill(route: &OutputRoute, values: impl IntoIterator<Item = f32>) {
    for (index, value) in values.into_iter().enumerate() {
        route.samples.force_push(QueuedSample {
            generation: 0,
            value,
            frame_start: index % route.channels == 0,
        });
    }
}

fn chat_callback(route: &OutputRoute, mic: &Arc<Microphone>) -> OutputCallback {
    OutputCallback::new(
        config(),
        true,
        route,
        Some(mic.clone()),
        Some(route.health.clone()),
    )
}

#[test]
fn chat_mix_preserves_voice_sound_and_both_below_the_ceiling() {
    const BLOCK: usize = RATE / 100;
    const PREROLL: usize = 3 * BLOCK;
    const BLOCKS: usize = 300;
    let shared = AudioShared::new(&AudioSettings {
        transmit_volume: 0.5,
        ..Default::default()
    });
    let route = OutputRoute::new(config());
    let mic = Arc::new(Microphone::new(RATE as u32));
    let mut output = chat_callback(&route, &mic);
    let voice = |frame: usize| match frame / RATE {
        1 => 0.0,
        _ => ((frame * 5 % 29) as f32 - 14.0) / 32.0,
    };
    let effect = |frame: usize| match frame / RATE {
        0 => [0.0, 0.0],
        _ => [
            ((frame * 3 % 19) as f32 - 9.0) / 16.0,
            ((frame * 7 % 23) as f32 - 11.0) / 16.0,
        ],
    };
    let capture = |start| {
        let block: [f32; BLOCK] = std::array::from_fn(|offset| voice(start + offset));
        capture_microphone(&mic, &block, 1);
    };
    for start in (0..PREROLL).step_by(BLOCK) {
        capture(start);
    }
    for start in (0..BLOCKS * BLOCK).step_by(BLOCK) {
        capture(start + PREROLL);
        fill(&route, (start..start + BLOCK).flat_map(effect));
        let mut rendered = [0.0f32; BLOCK * CHANNELS];
        output.render(&shared, &mut rendered);
        assert_eq!(output.mic.ratio, 1.0);
        for (frame, actual) in (start..).zip(rendered.as_chunks::<CHANNELS>().0.iter()) {
            // Independent dry signal reference. All values are binary fractions,
            // with synchronized clocks and both samples below the limiter ceiling.
            let expected = effect(frame).map(|effect| voice(frame) + effect / 2.0);
            assert_eq!(*actual, expected, "frame {frame}");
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
    let route = OutputRoute::new(config());
    *engine.shared.local_config.lock() = Some(route.clone());
    let track = CurrentTrack {
        id: "baseline".into(),
        title: "Baseline".into(),
        path,
        duration_ms: 156,
        trim: None,
        gain: 1.0,
    };
    let mut first_output = Vec::new();
    for index in 0..101 {
        let track = track.clone();
        let start = Instant::now();
        engine.start_track(track, 0, false).unwrap();
        while route.samples.is_empty() {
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
    let mic = Arc::new(Microphone::new(RATE as u32));
    let route = OutputRoute::new(config());
    let mut output = chat_callback(&route, &mic);
    let mut buffer = [0.0f32; 480 * CHANNELS];
    let mut mix = Vec::new();
    for index in 0..1001 {
        while mic.samples.pop().is_some() {}
        for block in [0.25; 1_921].chunks(480) {
            capture_microphone(&mic, block, 1);
        }
        fill(&route, [0.5; 480 * CHANNELS]);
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
        let mut converter = TrackResampler::new(
            44_100,
            RATE as u32,
            CHANNELS,
            &symphonia::core::audio::Channels::Discrete(CHANNELS as u16),
        )
        .unwrap();
        for packet in input.chunks(1152 * CHANNELS) {
            converter.push(black_box(packet)).unwrap();
            black_box(&converter.output);
        }
        converter.finish().unwrap();
        black_box(&converter.output);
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
        (48_048, 48_000, 50),
        (48_000, 48_048, 50),
    ] {
        simulate_session(mic_clock, output_clock, block_ms);
    }
    exercise_rapid_transport();
}

fn simulate_session(mic_clock: u64, output_clock: u64, block_ms: usize) {
    let shared = AudioShared::new(&AudioSettings::default());
    let route = OutputRoute::new(config());
    let local_route = OutputRoute::new(config());
    let mic = Arc::new(Microphone::new(RATE as u32));
    let mut output = chat_callback(&route, &mic);
    let mut local = OutputCallback::new(
        config(),
        false,
        &local_route,
        None,
        Some(route.health.clone()),
    );
    let frames = RATE * block_ms / 1_000;
    let voice = vec![0.25f32; frames];
    let effect = vec![0.5f32; frames * CHANNELS];
    let mut rendered = vec![0.0f32; frames * CHANNELS];
    for _ in 0..2 {
        capture_microphone(&mic, &voice, 1);
    }
    let mut next_mic = frames as u64;
    let mut mic_missing = 0usize;
    let mut clip_missing = 0usize;
    let latency_start = mic.samples.len() + output.mic.buffered();
    let memory_start = queue_bytes(&mic, &route, &local_route, &local);
    let rss_start = perf_log::resources().1;
    let mut depth = (usize::MAX, 0usize, 0u64);
    let mut track_depth = (usize::MAX, 0usize, 0u64);
    let mut clip_callbacks = 0u64;
    let mut callbacks = 0u64;
    let mut settled_min = usize::MAX;
    let mut settled_max = 0;
    let mut settled_short = 0;
    let started = Instant::now();

    // The streams are configured at the same nominal rate. Their hardware clocks
    // deliver equal-size blocks at different cadences under the off-nominal cases.
    for time in (0..output_clock * 3 * 60 * 60).step_by(frames) {
        while next_mic * output_clock <= time * mic_clock {
            capture_microphone(&mic, &voice, 1);
            next_mic += frames as u64;
        }
        let clip = time % (30 * output_clock) < output_clock;
        if clip {
            for output in [&local_route, &route] {
                fill(output, effect.iter().copied());
            }
        }
        let queued = route.samples.len();
        output.render(&shared, &mut rendered);
        black_box(&rendered);
        local.render(&shared, &mut rendered);
        black_box(&rendered);
        let after = mic.samples.len() + output.mic.buffered();
        let missing = if output.mic.started { 0 } else { frames };
        // A 50 ms device at 1000 ppm can need 50 seconds before the
        // first whole packet slips. Give the controller two such cycles.
        if time > output_clock * 130 {
            settled_min = settled_min.min(after);
            settled_max = settled_max.max(after);
            settled_short += usize::from(!output.mic.started);
        }
        mic_missing += missing;
        if clip {
            clip_missing += effect.len().saturating_sub(queued);
            record_depth(&mut track_depth, queued / CHANNELS);
            clip_callbacks += 1;
        }
        record_depth(&mut depth, after);
        callbacks += 1;
    }
    let input_drops = mic.dropped.load(Ordering::Relaxed);
    let latency_end = mic.samples.len() + output.mic.buffered();
    let memory_end = queue_bytes(&mic, &route, &local_route, &local);
    let rss_end = perf_log::resources().1;
    let ms = |frames: usize| frames as f64 * 1000.0 / RATE as f64;
    assert!(depth.1 <= mic.samples.capacity());
    let target = (RATE * MIC_TARGET_MS / 1000).max(2 * frames);
    let tolerance = if block_ms == 10 {
        RATE / 100
    } else {
        frames / 2 + RATE / 100
    };
    assert!(
        settled_min + tolerance >= target && settled_max <= target + tolerance,
        "{}..{} ms, target {} ms",
        ms(settled_min),
        ms(settled_max),
        ms(target)
    );
    assert_eq!(settled_short, 0);
    assert_eq!(mic.dropped.load(Ordering::Relaxed), 0);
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

fn queue_bytes(
    mic: &Microphone,
    route: &OutputRoute,
    local_route: &OutputRoute,
    local: &OutputCallback,
) -> usize {
    (mic.samples.capacity() + local.monitor.delay.capacity()) * size_of::<f32>()
        + (route.samples.capacity() + local_route.samples.capacity()) * size_of::<QueuedSample>()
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
        trim: None,
        gain: 1.0,
    };
    let mut rendered = [0.0f32; 480 * CHANNELS];
    let mut local = OutputCallback::new(config(), false, &route, None, None);
    let stale_track = vec![0.75; rendered.len()];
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
            route: &route,
            samples: &stale_track,
        };
        for _ in 0..2_000 {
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
    println!("rapid_transport cycles=2000 old_samples_after_stop={stale}");
}

#[cfg(windows)]
#[test]
#[ignore = "uses the installed standard VB-CABLE endpoints without changing Windows defaults"]
fn sends_test_mix_through_real_vb_cable() {
    let host = cpal::default_host();
    let devices = AudioEngine::list_devices().unwrap();
    let output =
        resolve_device(&host, devices.recommended_virtual_output.as_deref(), false).unwrap();
    let input = resolve_device(&host, devices.recommended_chat_input.as_deref(), true).unwrap();
    let output_supported = output.default_output_config().unwrap();
    let input_supported = input.default_input_config().unwrap();
    let out_config: StreamConfig = output_supported.into();
    let in_config: StreamConfig = input_supported.into();
    let captured = Arc::new(Mutex::new(Vec::with_capacity(
        in_config.sample_rate as usize * 7,
    )));
    fn capture<T: SizedSample>(
        input: &cpal::Device,
        config: StreamConfig,
        captured: Arc<Mutex<Vec<f32>>>,
    ) -> Result<Stream>
    where
        f32: FromSample<T>,
    {
        Ok(input.build_input_stream(
            config,
            move |data: &[T], _| {
                let mut samples = captured.lock();
                samples.extend(
                    data.chunks(config.channels as usize)
                        .map(|frame| f32::from_sample(frame[0])),
                );
            },
            |_| {},
            None,
        )?)
    }
    let input = match input_supported.sample_format() {
        SampleFormat::F32 => capture::<f32>(&input, in_config, captured.clone()),
        SampleFormat::I16 => capture::<i16>(&input, in_config, captured.clone()),
        SampleFormat::U16 => capture::<u16>(&input, in_config, captured.clone()),
        format => panic!("Unsupported VB-CABLE capture format: {format}"),
    }
    .unwrap();
    let route = OutputRoute::new(out_config);
    let microphone = Arc::new(Microphone::new(out_config.sample_rate));
    let shared = Arc::new(AudioShared::new(&AudioSettings {
        transmit_volume: 0.6,
        ..Default::default()
    }));
    let output = build_output(
        &output,
        out_config,
        output_supported.sample_format(),
        shared.clone(),
        route.health.clone(),
        OutputCallback::new(
            out_config,
            true,
            &route,
            Some(microphone.clone()),
            Some(route.health.clone()),
        ),
    )
    .unwrap();
    input.play().unwrap();
    output.play().unwrap();
    let started = Instant::now();
    let mut block = 0;
    let mut voice = vec![0.0f32; microphone.rate / 100];
    while started.elapsed() < Duration::from_secs(6) {
        let due = (started.elapsed().as_millis() / 10) as usize;
        while block <= due {
            for (index, value) in voice.iter_mut().enumerate() {
                let time = (block * microphone.rate / 100 + index) as f32 / microphone.rate as f32;
                *value = (std::f32::consts::TAU * 500.0 * time).sin() * 0.28;
                if (200..400).contains(&block) {
                    let effect = (std::f32::consts::TAU * 900.0 * time).sin() * 0.55;
                    for channel in 0..route.channels {
                        route.samples.force_push(QueuedSample {
                            generation: 0,
                            value: effect,
                            frame_start: channel == 0,
                        });
                    }
                }
            }
            capture_microphone(&microphone, &voice, 1);
            block += 1;
        }
        thread::sleep(Duration::from_millis(2));
    }
    drop(output);
    drop(input);
    let captured = captured.lock();
    let rate = in_config.sample_rate as usize;
    assert!(captured.len() > 5 * rate);
    let magnitude = |second: usize, frequency: f64| {
        let mut a = 0.0;
        let mut b = 0.0;
        let start = second * rate + rate / 4;
        let window = &captured[start..start + rate / 2];
        for (i, &sample) in window.iter().enumerate() {
            let (sine, cosine) =
                (std::f64::consts::TAU * frequency * i as f64 / rate as f64).sin_cos();
            a += f64::from(sample) * sine;
            b += f64::from(sample) * cosine;
        }
        a.hypot(b) * 2.0 / window.len() as f64
    };
    let before = (magnitude(1, 500.0), magnitude(1, 900.0));
    let during = (magnitude(3, 500.0), magnitude(3, 900.0));
    let after = (magnitude(5, 500.0), magnitude(5, 900.0));
    println!(
        "VB-CABLE capture rate={rate}; voice/effect before={before:?}, during={during:?}, after={after:?}"
    );
    assert!(before.0 > 0.16 && during.0 > 0.16 && after.0 > 0.16);
    assert!(before.1 < 0.02 && during.1 > 0.15 && after.1 < 0.02);
}
