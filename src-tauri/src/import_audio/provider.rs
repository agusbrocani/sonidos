use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use std::{path::Path, time::Duration};

use super::{
    network::{Network, Proxy, check_media_url, youtube_id, youtube_url},
    process::Operation,
    tools::{MAX_DURATION, MAX_INPUT, MIB, arguments, capture},
};

const METADATA_LIMIT: u64 = 2 * MIB;
const MAX_TEXT: usize = 400;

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
        .filter(|length| *length > 0 && *length <= MAX_INPUT)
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
            .filter(|value| *value > 0.0 && *value <= MAX_DURATION)
            .context("La duración debe ser conocida y de hasta 30 minutos.")?;
        ensure!(
            self.filesize
                .is_none_or(|size| size > 0 && size <= MAX_INPUT),
            "El audio supera el tamaño máximo permitido."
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
    fn rejects_live_drm_and_oversized_media_before_downloading() {
        let fixture = serde_json::json!({
            "id": "AbCdEf01234", "title": "Demo", "duration": 100,
            "availability": "public", "ext": "m4a",
            "url": "https://rr1---sn-test.googlevideo.com/videoplayback"
        });
        for (key, value) in [
            ("is_live", true.into()),
            ("has_drm", true.into()),
            ("duration", 2000.into()),
            ("filesize", (MAX_INPUT + 1).into()),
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
    fn reads_the_declared_media_length() {
        let base = "https://rr1---sn-test.googlevideo.com/videoplayback?itag=140";
        assert_eq!(
            declared_length(&format!("{base}&clen=4253263&dur=262.7")),
            Some(4_253_263)
        );
        assert_eq!(declared_length(base), None);
        assert_eq!(declared_length(&format!("{base}&clen=0")), None);
        assert_eq!(
            declared_length(&format!("{base}&clen={}", MAX_INPUT + 1)),
            None
        );
    }
}
