//! The decoder: reads a file, applies the trim and the gain, resamples the
//! sound for each output and fills their queues.

use super::{
    AudioShared,
    outputs::{OutputRoute, QUEUE_MILLIS, QueuedSample},
    resample::TrackResampler,
};
use crate::models::{OutputMode, SoundTrim};
use anyhow::{Context, Result, bail};
use std::{
    fs::File,
    path::Path,
    sync::{
        OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
use symphonia::core::{
    codecs::{audio::AudioDecoderOptions, registry::CodecRegistry},
    common::Tier,
    errors::Error as SymphoniaError,
    formats::{FormatOptions, FormatReader, SeekMode, SeekTo, TrackType, probe::Hint},
    io::MediaSourceStream,
    meta::MetadataOptions,
    packet::Packet,
    units::Time,
};

const TARGET_QUEUE_MILLIS: usize = 175;

pub(super) fn decode_into_queues(
    path: &Path,
    start_ms: u64,
    trim: Option<SoundTrim>,
    gain: f32,
    generation: u64,
    shared: &AudioShared,
) -> Result<()> {
    let mut format = open_audio(path, FormatOptions::default().prebuild_seek_index(true))?;
    let source_start = start_ms.saturating_add(trim.map_or(0, |trim| trim.start_ms));
    let track = format
        .default_track(TrackType::Audio)
        .context("No hay pista de audio")?
        .clone();
    let params = track
        .codec_params
        .as_ref()
        .and_then(|params| params.audio())
        .context("Faltan parámetros de audio")?;
    let mut decoder = codecs()
        .make_audio_decoder(params, &AudioDecoderOptions::default())
        .context("No se pudo crear el decodificador")?;
    if source_start > 0
        && let Some(time) = Time::try_from_secs_f64(source_start as f64 / 1000.0)
    {
        let _ = format.seek(
            SeekMode::Accurate,
            SeekTo::Time {
                time,
                track_id: Some(track.id),
            },
        );
        decoder.reset();
    }
    let routes = [
        shared.local_config.lock().clone(),
        shared.virtual_config.lock().clone(),
    ];
    let mut resamplers: [Option<TrackResampler>; 2] = [None, None];
    let mut samples = Vec::<f32>::new();
    let mut decoded_audio = false;
    let mut packets = Packets::new(format.as_mut());
    loop {
        if shared.generation.load(Ordering::SeqCst) != generation {
            return Ok(());
        }
        if shared.paused.load(Ordering::Relaxed) {
            thread::sleep(Duration::from_millis(8));
            continue;
        }
        let packet = match packets.next_packet() {
            Ok(Some(packet)) => packet,
            Ok(None) => break,
            Err(SymphoniaError::ResetRequired) => bail!("La pista cambió mientras se decodificaba"),
            Err(error) => return Err(error.into()),
        };
        if packet.track_id != track.id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(decoded) => decoded,
            Err(SymphoniaError::DecodeError(_)) | Err(SymphoniaError::IoError(_)) => continue,
            Err(error) => return Err(error.into()),
        };
        let spec = decoded.spec();
        let in_rate = spec.rate();
        let layout = spec.channels();
        let in_channels = layout.count();
        samples.clear();
        decoded.copy_to_vec_interleaved(&mut samples);
        let mut reached_end = false;
        let samples = if let Some(trim) = trim {
            let packet_seconds = track
                .time_base
                .context("El formato no informa marcas de tiempo para recortar")?
                .calc_time_saturating(packet.pts)
                .as_secs_f64();
            let frames = samples.len() / in_channels;
            let boundary = |ms: u64| {
                ((ms as f64 / 1_000.0 - packet_seconds) * f64::from(in_rate) - 1e-6)
                    .ceil()
                    .max(0.0) as usize
            };
            let first = boundary(source_start).min(frames);
            let end = boundary(trim.end_ms);
            reached_end = end <= frames;
            &mut samples[first.min(end) * in_channels..end.min(frames) * in_channels]
        } else {
            samples.as_mut_slice()
        };
        if gain != 1.0 {
            for sample in samples.iter_mut() {
                *sample *= gain;
            }
        }
        decoded_audio |= !samples.is_empty();
        for (route, previous) in routes.iter().zip(&mut resamplers) {
            let Some(route) = route else { continue };
            if !previous
                .as_ref()
                .is_some_and(|sinc| sinc.matches(in_rate, route.rate, route.channels, layout))
            {
                *previous = Some(TrackResampler::new(
                    in_rate,
                    route.rate,
                    route.channels,
                    layout,
                )?);
            }
            previous.as_mut().unwrap().push(samples)?;
        }
        if !push_resampled(&routes, &resamplers, generation, shared) {
            if shared.generation.load(Ordering::SeqCst) == generation {
                bail!("La salida de audio dejó de estar disponible");
            }
            return Ok(());
        }
        if reached_end {
            break;
        }
    }
    if !decoded_audio && start_ms == 0 {
        bail!("El archivo no contiene audio reproducible");
    }
    for resampler in resamplers.iter_mut().flatten() {
        resampler.finish()?;
    }
    push_resampled(&routes, &resamplers, generation, shared);
    Ok(())
}

/// Symphonia's built-in decoders plus the pure-Rust Opus decoder used by
/// Ogg Opus and WebM files. Opus stays at the fallback tier so a first-party
/// Symphonia decoder would take precedence if it is enabled later.
pub(crate) fn codecs() -> &'static CodecRegistry {
    static CODECS: OnceLock<CodecRegistry> = OnceLock::new();
    CODECS.get_or_init(|| {
        let mut registry = CodecRegistry::new();
        symphonia::default::register_enabled_codecs(&mut registry);
        registry.register_audio_decoder_at_tier::<symphonia_opus::OpusDecoder>(Tier::Fallback);
        registry
    })
}

/// Reads the packets of one file. Some files end without their closing
/// marker: WhatsApp saves voice notes whose last Ogg page lacks the
/// end-of-stream flag, and a WAV file may be cut short. Once a packet was
/// read, running out of data is their normal end.
pub(crate) struct Packets<'a> {
    format: &'a mut dyn FormatReader,
    read_any: bool,
}

impl<'a> Packets<'a> {
    pub(crate) fn new(format: &'a mut dyn FormatReader) -> Self {
        Self {
            format,
            read_any: false,
        }
    }

    pub(crate) fn next_packet(&mut self) -> symphonia::core::errors::Result<Option<Packet>> {
        match self.format.next_packet() {
            Err(SymphoniaError::IoError(error))
                if self.read_any && error.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                Ok(None)
            }
            result => {
                self.read_any |= matches!(result, Ok(Some(_)));
                result
            }
        }
    }
}

pub(crate) fn open_audio(path: &Path, options: FormatOptions) -> Result<Box<dyn FormatReader>> {
    let source = File::open(path).context("No se pudo abrir el archivo")?;
    let stream = MediaSourceStream::new(Box::new(source), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(std::ffi::OsStr::to_str) {
        hint.with_extension(ext);
    }
    symphonia::default::get_probe()
        .probe(&hint, stream, options, MetadataOptions::default())
        .context("Formato de audio no compatible")
}

/// Copies the Opus fixture without the end-of-stream flag on its last page,
/// as WhatsApp saves some voice notes.
#[cfg(test)]
pub(crate) fn write_ogg_without_end_flag(path: &Path) {
    let mut ogg =
        std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/opus-tone.ogg"))
            .unwrap();
    let last = ogg_pages(&ogg).pop().unwrap();
    assert_eq!(
        ogg[last.start + 5] & 0x04,
        0x04,
        "the fixture ends its stream"
    );
    ogg[last.start + 5] &= !0x04;
    set_ogg_crc(&mut ogg[last]);
    std::fs::write(path, ogg).unwrap();
}

/// Copies only the header pages of the Opus fixture: a file without audio.
#[cfg(test)]
pub(crate) fn write_ogg_without_packets(path: &Path) {
    let ogg =
        std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/opus-tone.ogg"))
            .unwrap();
    let headers = ogg_pages(&ogg)[1].end;
    std::fs::write(path, &ogg[..headers]).unwrap();
}

#[cfg(test)]
pub(super) fn ogg_pages(ogg: &[u8]) -> Vec<std::ops::Range<usize>> {
    let mut pages = Vec::new();
    let mut start = 0;
    while start < ogg.len() {
        assert_eq!(&ogg[start..start + 4], b"OggS");
        let segments = usize::from(ogg[start + 26]);
        let table = &ogg[start + 27..start + 27 + segments];
        let end =
            start + 27 + segments + table.iter().map(|&size| usize::from(size)).sum::<usize>();
        pages.push(start..end);
        start = end;
    }
    pages
}

/// Writes the checksum of one Ogg page: CRC-32 with polynomial 0x04c11db7,
/// computed with the checksum field set to zero.
#[cfg(test)]
pub(super) fn set_ogg_crc(page: &mut [u8]) {
    page[22..26].fill(0);
    let mut crc = 0u32;
    for &byte in page.iter() {
        crc ^= u32::from(byte) << 24;
        for _ in 0..8 {
            crc = if crc & 0x8000_0000 == 0 {
                crc << 1
            } else {
                (crc << 1) ^ 0x04c1_1db7
            };
        }
    }
    page[22..26].copy_from_slice(&crc.to_le_bytes());
}

fn push_resampled(
    routes: &[Option<OutputRoute>; 2],
    resamplers: &[Option<TrackResampler>; 2],
    generation: u64,
    shared: &AudioShared,
) -> bool {
    let blocks = std::array::from_fn(|index| {
        let (route, resampler) = routes[index].as_ref().zip(resamplers[index].as_ref())?;
        Some(OutputBlock {
            route,
            samples: &resampler.output,
        })
    });
    push_outputs(&blocks, generation, shared)
}

pub(super) struct OutputBlock<'a> {
    pub(super) route: &'a OutputRoute,
    pub(super) samples: &'a [f32],
}

impl OutputBlock<'_> {
    fn samples_for(&self, millis: usize) -> usize {
        (self.route.rate as usize * millis / 1000).max(1) * self.route.channels
    }

    fn can_accept(&self) -> bool {
        let pending = self.samples.len().min(self.samples_for(QUEUE_MILLIS));
        let target = self.samples_for(TARGET_QUEUE_MILLIS).max(pending);
        pending != 0 && self.route.samples.len() <= target - pending
    }

    pub(super) fn append_latest(&self, generation: u64, counter: &AtomicU64) {
        if counter.load(Ordering::SeqCst) != generation {
            return;
        }
        let limit = self.samples_for(QUEUE_MILLIS);
        let first = self.samples.len().saturating_sub(limit);
        for (index, &value) in self.samples.iter().enumerate().skip(first) {
            if counter.load(Ordering::Relaxed) != generation {
                break;
            }
            self.route.samples.force_push(QueuedSample {
                generation,
                value,
                frame_start: index % self.route.channels == 0,
            });
        }
    }
}

pub(super) fn push_outputs(
    [local, chat]: &[Option<OutputBlock<'_>>; 2],
    generation: u64,
    shared: &AudioShared,
) -> bool {
    let waiting_since = Instant::now();
    while shared.generation.load(Ordering::SeqCst) == generation {
        let local = local.as_ref().filter(|block| block.route.is_active());
        let chat = chat.as_ref().filter(|block| block.route.is_active());
        let mode = shared.routing.mode();
        let preferred = match mode {
            OutputMode::SoloYo => local.or(chat),
            OutputMode::SoloOtros | OutputMode::Todos => chat.or(local),
        };
        let Some(primary) = preferred else {
            return false;
        };
        let blocks = [local, chat];
        if blocks
            .iter()
            .flatten()
            .all(|block| block.samples.is_empty())
        {
            return true;
        }
        // When sharing, keep a fast local clock from overflowing the
        // chat queue. Fall back if the primary device stops consuming.
        let stalled = waiting_since.elapsed() >= Duration::from_millis(TARGET_QUEUE_MILLIS as u64);
        if primary.samples.is_empty()
            || primary.can_accept()
            || (stalled && blocks.iter().flatten().any(|block| block.can_accept()))
        {
            for block in blocks.into_iter().flatten() {
                block.append_latest(generation, &shared.generation);
            }
            return true;
        }
        thread::sleep(Duration::from_millis(4));
    }
    false
}
