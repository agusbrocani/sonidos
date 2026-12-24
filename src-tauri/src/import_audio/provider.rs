use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use std::{ffi::OsString, path::Path, time::Duration};

use super::{
    network::{Network, Proxy, check_media_url, youtube_id, youtube_url},
    process::Operation,
    tools::{MIB, arguments, capture},
};

const METADATA_LIMIT: u64 = 2 * MIB;
const MAX_TEXT: usize = 400;
/// Assumed for audio of unknown size: 512 kb/s, several times the bit rate of
/// the formats that Sonidos requests, so the estimate does not fall short.
const MAX_SOURCE_BYTES_PER_SECOND: f64 = 64_000.0;
/// Margin after `available_at`, so the first request does not arrive early.
const AVAILABILITY_MARGIN: f64 = 1.0;
/// The longest wait for the audio. A longer announcement is not waited for.
const MAX_AVAILABILITY_WAIT: f64 = 120.0;
/// Direct HTTPS audio in M4A or WebM. The last choice is never downloaded: it
/// lets yt-dlp describe a stream that only offers other protocols, such as a
/// live one, so Sonidos can say why it refuses it.
const FORMAT: &str = "bestaudio[protocol=https][ext=m4a][acodec^=mp4a]/bestaudio[protocol=https][ext=webm][acodec=opus]/best*[protocol!=https]";
const UPCOMING: &str = "El video es una transmisión programada que todavía no empezó.";

#[derive(Debug, Deserialize)]
struct Video {
    id: String,
    title: String,
    duration: Option<f64>,
    live_status: Option<String>,
    is_live: Option<bool>,
    availability: Option<String>,
    has_drm: Option<bool>,
    url: Option<String>,
    ext: Option<String>,
    protocol: Option<String>,
    filesize: Option<u64>,
    available_at: Option<f64>,
}

pub(super) struct Media {
    pub title: String,
    pub duration: f64,
    pub input_format: &'static str,
    pub input_codecs: &'static str,
    pub size: Option<u64>,
    pub url: String,
    /// Unix time from which YouTube serves the audio, after the ads that
    /// would play before the video. yt-dlp informs it.
    pub available_at: Option<f64>,
}

impl Media {
    /// Bytes to download: the size that YouTube informs or, when it is
    /// unknown, an upper estimate from the duration.
    pub fn download_size(&self) -> u64 {
        self.size
            .or_else(|| declared_length(&self.url))
            .unwrap_or((self.duration * MAX_SOURCE_BYTES_PER_SECOND) as u64 + MIB)
    }

    /// How long to wait before the first request, given the current Unix
    /// time. YouTube refuses the audio until `available_at`, like the player
    /// that shows the ads first, and yt-dlp's own downloader waits for it.
    /// Nothing is waited when it is missing or already past.
    pub fn wait_before_download(&self, now: f64) -> Duration {
        match self.available_at {
            Some(at) if at > now => {
                Duration::from_secs_f64((at + AVAILABILITY_MARGIN - now).min(MAX_AVAILABILITY_WAIT))
            }
            _ => Duration::ZERO,
        }
    }
}

pub(super) fn youtube(
    id: &str,
    operation: &Operation,
    work: &Path,
    yt_dlp: &Path,
) -> Result<Media> {
    ensure!(youtube_id(id), "El identificador del video es inválido.");
    let proxy = Proxy::start(Network::YoutubeMetadata, operation.deadline)?;
    let output = capture(
        operation,
        yt_dlp,
        &metadata_arguments(id, &proxy.url),
        work,
        Duration::from_secs(45),
        METADATA_LIMIT,
        metadata_failure,
    )?;
    let video: Video = serde_json::from_slice(&output)
        .map_err(|_| anyhow::anyhow!("YouTube no devolvió información de un video individual."))?;
    video.into_media(id)
}

fn metadata_arguments(id: &str, proxy: &str) -> Vec<OsString> {
    arguments(&[
        "--ignore-config",
        "--no-plugin-dirs",
        "--no-js-runtimes",
        "--no-remote-components",
        "--no-cache-dir",
        "--no-update",
        "--no-cookies",
        "--no-cookies-from-browser",
        "--no-warnings",
        "--simulate",
        "--encoding",
        "utf-8",
        "--socket-timeout",
        "9",
        "--retries",
        "0",
        "--extractor-retries",
        "0",
        "--proxy",
        proxy,
        "--use-extractors",
        "youtube",
        "--default-search",
        "error",
        "--no-playlist",
        "--format",
        FORMAT,
        "--print",
        "%(.{id,title,duration,live_status,is_live,availability,has_drm,url,ext,protocol,filesize,available_at})j",
        "--",
        &youtube_url(id),
    ])
}

/// The media servers declare the exact length of the file in the `clen`
/// parameter. It is used when YouTube does not report the file size.
pub(super) fn declared_length(url: &str) -> Option<u64> {
    url::Url::parse(url)
        .ok()?
        .query_pairs()
        .find(|(key, _)| key == "clen")?
        .1
        .parse()
        .ok()
        .filter(|length| *length > 0)
}

impl Video {
    /// Rejects a stream that cannot be downloaded yet, saying why. A stream
    /// that already ended (`was_live`) downloads like any other video.
    fn check_live(&self) -> Result<()> {
        let status = self.live_status.as_deref();
        ensure!(
            self.is_live != Some(true) && status != Some("is_live"),
            "El video es una transmisión que todavía está en vivo. Podés importarlo cuando termine."
        );
        ensure!(status != Some("is_upcoming"), UPCOMING);
        ensure!(
            status != Some("post_live"),
            "La transmisión terminó, pero YouTube todavía la está procesando. Probá de nuevo más tarde."
        );
        Ok(())
    }

    fn into_media(self, expected: &str) -> Result<Media> {
        ensure!(
            self.id == expected && youtube_id(&self.id),
            "YouTube devolvió un video distinto al solicitado."
        );
        self.check_live()?;
        ensure!(
            matches!(self.availability.as_deref(), Some("public" | "unlisted"))
                && self.has_drm != Some(true),
            "El video tiene restricciones de acceso o descarga."
        );
        let duration = self
            .duration
            .filter(|value| value.is_finite() && *value > 0.0)
            .context("YouTube no informó la duración del video.")?;
        ensure!(
            self.filesize.is_none_or(|size| size > 0),
            "YouTube informó un tamaño de audio inválido."
        );
        let (input_format, input_codecs) = match (self.protocol.as_deref(), self.ext.as_deref()) {
            (Some("https"), Some("m4a")) => ("mov", "aac"),
            (Some("https"), Some("webm")) => ("matroska", "opus"),
            _ => bail!("YouTube no ofreció un formato de audio admitido."),
        };
        let url = self
            .url
            .context("YouTube no devolvió una dirección de audio disponible.")?;
        check_media_url(&url)?;
        let title = self.title.chars().take(MAX_TEXT).collect();
        Ok(Media {
            title,
            duration,
            input_format,
            input_codecs,
            url,
            size: self.filesize,
            available_at: self.available_at,
        })
    }
}

/// YouTube limits the requests of this connection for some hours, so the
/// imports that are waiting stop instead of asking again.
#[derive(Debug, thiserror::Error)]
#[error(
    "YouTube bloqueó por un tiempo las descargas desde esta conexión. Probá de nuevo en unas horas."
)]
pub(super) struct Blocked;

/// Explains from the error output of yt-dlp why the video was not read. A
/// scheduled stream or premiere has no formats yet, so yt-dlp stops with
/// YouTube's reason instead of describing it.
fn metadata_failure(errors: &str) -> anyhow::Error {
    if errors.contains("confirm you") && errors.contains("not a bot") {
        Blocked.into()
    } else if errors.contains("live event will begin") || errors.contains("Premieres in") {
        anyhow::anyhow!(UPCOMING)
    } else {
        anyhow::anyhow!(
            "YouTube no ofreció audio descargable para ese enlace. Puede estar restringido o no disponible."
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import_audio::process::system_tool;

    /// What yt-dlp prints when YouTube limits the requests of a connection.
    const BOT_CHECK: &str = "ERROR: [youtube] UXqq0ZvbOnk: Sign in to confirm you’re not a bot. This helps protect our community. Use --cookies-from-browser or --cookies for the authentication.";

    #[test]
    fn says_when_youtube_blocks_the_connection() {
        let blocked = metadata_failure(BOT_CHECK);
        assert!(blocked.is::<Blocked>());
        assert_eq!(
            blocked.to_string(),
            "YouTube bloqueó por un tiempo las descargas desde esta conexión. Probá de nuevo en unas horas."
        );
        for other in ["ERROR: [youtube] UXqq0ZvbOnk: Video unavailable", ""] {
            let error = metadata_failure(other);
            assert!(!error.is::<Blocked>());
            assert!(error.to_string().starts_with("YouTube no ofreció audio"));
        }
    }

    #[test]
    fn says_when_the_stream_is_scheduled_and_never_asks_to_sign_in() {
        for scheduled in [
            "ERROR: [youtube] AbCdEf01234: This live event will begin in 5 hours.",
            "ERROR: [youtube] AbCdEf01234: Premieres in 23 hours",
        ] {
            assert_eq!(metadata_failure(scheduled).to_string(), UPCOMING);
        }
        // Sonidos has no sign-in, so the message does not suggest one.
        let other = metadata_failure("ERROR: [youtube] AbCdEf01234: Video unavailable");
        assert_eq!(
            other.to_string(),
            "YouTube no ofreció audio descargable para ese enlace. Puede estar restringido o no disponible."
        );
    }

    #[test]
    fn asks_yt_dlp_for_https_audio_and_to_describe_any_other_stream() {
        let args = metadata_arguments("AbCdEf01234", "http://127.0.0.1:1");
        let value = |flag: &str| {
            let index = args.iter().position(|arg| arg == flag).unwrap();
            args[index + 1].to_str().unwrap().to_owned()
        };
        let format = value("--format");
        let (audio, last) = format.rsplit_once('/').unwrap();
        assert!(
            audio
                .split('/')
                .all(|choice| choice.contains("[protocol=https]"))
        );
        assert_eq!(last, "best*[protocol!=https]");
        assert!(value("--print").contains("protocol"));
        // Without formats, yt-dlp still fails, so a block stays an error.
        assert!(!args.iter().any(|arg| arg == "--ignore-no-formats-error"));
    }

    #[test]
    fn refuses_a_stream_in_progress_that_yt_dlp_describes_with_another_protocol() {
        // What yt-dlp printed for a stream in progress, whose only formats are HLS.
        let live: Video = serde_json::from_value(serde_json::json!({
            "id": "AbCdEf01234", "title": "En vivo", "duration": null,
            "live_status": "is_live", "is_live": true, "availability": "public",
            "ext": "mp4", "protocol": "m3u8_native",
            "url": "https://manifest.googlevideo.com/api/manifest/hls_playlist/index.m3u8"
        }))
        .unwrap();
        let error = live.into_media("AbCdEf01234").err().unwrap().to_string();
        assert!(error.contains("todavía está en vivo"), "{error}");
        // A video that only offers other protocols is not downloaded.
        for (protocol, ext) in [("m3u8_native", "m4a"), ("http_dash_segments", "webm")] {
            let video: Video = serde_json::from_value(serde_json::json!({
                "id": "AbCdEf01234", "title": "Demo", "duration": 100,
                "availability": "public", "ext": ext, "protocol": protocol,
                "url": "https://rr1---sn-test.googlevideo.com/videoplayback"
            }))
            .unwrap();
            assert_eq!(
                video.into_media("AbCdEf01234").err().unwrap().to_string(),
                "YouTube no ofreció un formato de audio admitido."
            );
        }
    }

    #[test]
    fn reads_the_block_from_the_error_output_of_yt_dlp() {
        // A tool that answers like yt-dlp: the error, only in its error output.
        let work = tempfile::tempdir().unwrap();
        let cmd = system_tool("cmd.exe").unwrap();
        // One argument, because cmd reads its own command line: the closing
        // quote that Sonidos adds falls on the final rem.
        let answer = format!("/D /C 1>&2 echo {BOT_CHECK} & exit 1 & rem");
        let args = arguments(&[&answer]);
        let error = capture(
            &Operation::without_time_limit(),
            &cmd,
            &args,
            work.path(),
            Duration::from_secs(15),
            METADATA_LIMIT,
            metadata_failure,
        )
        .unwrap_err();
        assert!(error.is::<Blocked>(), "{error}");
    }

    #[test]
    fn rejects_live_drm_and_unknown_media_before_downloading() {
        let fixture = serde_json::json!({
            "id": "AbCdEf01234", "title": "Demo", "duration": 100,
            "availability": "public", "ext": "m4a", "protocol": "https",
            "url": "https://rr1---sn-test.googlevideo.com/videoplayback"
        });
        for (key, value) in [
            ("is_live", true.into()),
            ("has_drm", true.into()),
            ("duration", 0.into()),
            ("duration", serde_json::Value::Null),
            ("filesize", 0.into()),
            ("availability", "private".into()),
        ] {
            let mut video = fixture.clone();
            video[key] = value;
            let video: Video = serde_json::from_value(video).unwrap();
            assert!(video.into_media("AbCdEf01234").is_err());
        }
        let video: Video = serde_json::from_value(fixture).unwrap();
        assert!(video.into_media("AbCdEf01234").is_ok());
    }

    #[test]
    fn reads_when_youtube_makes_the_audio_available() {
        let fixture = serde_json::json!({
            "id": "AbCdEf01234", "title": "Demo", "duration": 100,
            "availability": "public", "ext": "m4a", "protocol": "https",
            "url": "https://rr1---sn-test.googlevideo.com/videoplayback"
        });
        let video: Video = serde_json::from_value(fixture.clone()).unwrap();
        assert_eq!(
            video.into_media("AbCdEf01234").ok().unwrap().available_at,
            None
        );
        let mut announced = fixture;
        announced["available_at"] = 1_797_990_015.into();
        let video: Video = serde_json::from_value(announced).unwrap();
        assert_eq!(
            video.into_media("AbCdEf01234").ok().unwrap().available_at,
            Some(1_797_990_015.0)
        );
    }

    #[test]
    fn waits_until_the_audio_is_available_plus_a_second_and_two_minutes_at_most() {
        let now = 1_797_990_000.0;
        let media = |available_at| Media {
            title: "Demo".into(),
            duration: 100.0,
            input_format: "mov",
            input_codecs: "aac",
            size: None,
            url: String::new(),
            available_at,
        };
        // Missing, or already past: no wait.
        assert_eq!(media(None).wait_before_download(now), Duration::ZERO);
        assert_eq!(
            media(Some(now - 5.0)).wait_before_download(now),
            Duration::ZERO
        );
        assert_eq!(media(Some(now)).wait_before_download(now), Duration::ZERO);
        // Fifteen seconds of ads, plus a second of margin.
        assert_eq!(
            media(Some(now + 15.0)).wait_before_download(now),
            Duration::from_secs(16)
        );
        assert_eq!(
            media(Some(now + 0.5)).wait_before_download(now),
            Duration::from_millis(1500)
        );
        // Never more than two minutes.
        assert_eq!(
            media(Some(now + 600.0)).wait_before_download(now),
            Duration::from_secs(120)
        );
    }

    #[test]
    fn accepts_a_live_stream_that_already_ended() {
        let video: Video = serde_json::from_value(serde_json::json!({
            "id": "AbCdEf01234", "title": "Directo", "duration": 5400,
            "live_status": "was_live", "is_live": false, "was_live": true,
            "availability": "public", "ext": "m4a", "protocol": "https",
            "url": "https://rr1---sn-test.googlevideo.com/videoplayback"
        }))
        .unwrap();
        assert_eq!(video.into_media("AbCdEf01234").unwrap().duration, 5400.0);
    }

    #[test]
    fn rejects_live_scheduled_and_processing_streams_saying_which() {
        for (status, is_live, message) in [
            (Some("is_live"), Some(true), "está en vivo"),
            (None, Some(true), "está en vivo"),
            (Some("is_upcoming"), Some(false), "todavía no empezó"),
            (Some("post_live"), Some(false), "todavía la está procesando"),
        ] {
            let video: Video = serde_json::from_value(serde_json::json!({
                "id": "AbCdEf01234", "title": "Directo", "duration": null,
                "live_status": status, "is_live": is_live,
                "availability": "public", "ext": "m4a", "protocol": "https",
                "url": "https://rr1---sn-test.googlevideo.com/videoplayback"
            }))
            .unwrap();
            let error = video.into_media("AbCdEf01234").err().unwrap().to_string();
            assert!(error.contains(message), "{status:?}: {error}");
        }
    }

    #[test]
    fn accepts_media_of_any_duration_and_size() {
        // A Short, the old limit of 30 minutes, more than two hours and a whole day.
        for (duration, size) in [
            (14, 232_215_u64),
            (1801, 47 * MIB),
            (11_307, 183 * MIB),
            (86_400, 1400 * MIB),
        ] {
            let video: Video = serde_json::from_value(serde_json::json!({
                "id": "AbCdEf01234", "title": "Demo", "duration": duration,
                "availability": "public", "ext": "m4a", "protocol": "https", "filesize": size,
                "url": "https://rr1---sn-test.googlevideo.com/videoplayback"
            }))
            .unwrap();
            let media = video.into_media("AbCdEf01234").unwrap();
            assert_eq!(media.duration, duration as f64);
            assert_eq!(media.download_size(), size);
        }
    }

    #[test]
    fn estimates_the_download_when_youtube_omits_its_size() {
        let mut media = Media {
            title: "Demo".into(),
            duration: 2.0 * 60.0 * 60.0,
            input_format: "mov",
            input_codecs: "aac",
            size: None,
            url: "https://rr1---sn-test.googlevideo.com/videoplayback?itag=140".into(),
            available_at: None,
        };
        // Two hours at 512 kb/s, more than any audio format that Sonidos requests.
        assert_eq!(media.download_size(), 460_800_000 + MIB);
        media.url.push_str("&clen=115200000");
        assert_eq!(media.download_size(), 115_200_000);
        media.size = Some(115_000_000);
        assert_eq!(media.download_size(), 115_000_000);
    }

    #[test]
    fn reads_the_declared_media_length() {
        let base = "https://rr1---sn-test.googlevideo.com/videoplayback?itag=140";
        assert_eq!(
            declared_length(&format!("{base}&clen=4253263&dur=262.7")),
            Some(4_253_263)
        );
        assert_eq!(declared_length(base), None);
        assert_eq!(declared_length(&format!("{base}&clen=0")), None);
        assert_eq!(
            declared_length(&format!("{base}&clen=1468006400")),
            Some(1_468_006_400)
        );
    }
}
