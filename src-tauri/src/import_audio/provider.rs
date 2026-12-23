use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use std::{path::Path, time::Duration};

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

#[derive(Debug, Deserialize)]
struct Video {
    id: String,
    title: String,
    duration: Option<f64>,
    live_status: Option<String>,
    is_live: Option<bool>,
    was_live: Option<bool>,
    availability: Option<String>,
    has_drm: Option<bool>,
    url: Option<String>,
    ext: Option<String>,
    filesize: Option<u64>,
}

pub(super) struct Media {
    pub title: String,
    pub duration: f64,
    pub input_format: &'static str,
    pub input_codecs: &'static str,
    pub size: Option<u64>,
    pub url: String,
}

impl Media {
    /// Bytes to download: the size that YouTube informs or, when it is
    /// unknown, an upper estimate from the duration.
    pub fn download_size(&self) -> u64 {
        self.size
            .or_else(|| declared_length(&self.url))
            .unwrap_or((self.duration * MAX_SOURCE_BYTES_PER_SECOND) as u64 + MIB)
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
    let args = arguments(&[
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
        &proxy.url,
        "--use-extractors",
        "youtube",
        "--default-search",
        "error",
        "--no-playlist",
        "--format",
        "bestaudio[protocol=https][ext=m4a][acodec^=mp4a]/bestaudio[protocol=https][ext=webm][acodec=opus]",
        "--print",
        "%(.{id,title,duration,live_status,is_live,was_live,availability,has_drm,url,ext,filesize})j",
        "--",
        &youtube_url(id),
    ]);
    let output = capture(
        operation,
        yt_dlp,
        &args,
        work,
        Duration::from_secs(45),
        METADATA_LIMIT,
        "YouTube no ofreció audio descargable para ese enlace. Puede estar restringido, no disponible o requerir inicio de sesión.",
    )?;
    let video: Video = serde_json::from_slice(&output)
        .map_err(|_| anyhow::anyhow!("YouTube no devolvió información de un video individual."))?;
    video.into_media(id)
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
    fn live(&self) -> bool {
        self.is_live == Some(true)
            || self.was_live == Some(true)
            || matches!(
                self.live_status.as_deref(),
                Some("is_live" | "is_upcoming" | "was_live" | "post_live")
            )
    }

    fn into_media(self, expected: &str) -> Result<Media> {
        ensure!(
            self.id == expected && youtube_id(&self.id),
            "YouTube devolvió un video distinto al solicitado."
        );
        ensure!(
            !self.live(),
            "No se admiten transmisiones en vivo ni sus retransmisiones."
        );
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
        let (input_format, input_codecs) = match self.ext.as_deref() {
            Some("m4a") => ("mov", "aac"),
            Some("webm") => ("matroska", "opus"),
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
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_live_drm_and_unknown_media_before_downloading() {
        let fixture = serde_json::json!({
            "id": "AbCdEf01234", "title": "Demo", "duration": 100,
            "availability": "public", "ext": "m4a",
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
                "availability": "public", "ext": "m4a", "filesize": size,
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
