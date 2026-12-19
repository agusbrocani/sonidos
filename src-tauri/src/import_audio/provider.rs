use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use std::{path::Path, time::Duration};

use super::{
    network::{Network, Proxy, Source, check_media_url, youtube_id, youtube_url},
    process::Operation,
    storage::read_limited,
    tools::{MAX_DURATION, MAX_INPUT, MIB, Tools, arguments, capture, fetch},
};

const METADATA_LIMIT: u64 = 2 * MIB;
const MAX_TEXT: usize = 400;
const SEARCH_RESULTS: usize = 6;

#[derive(Debug, Deserialize)]
struct Video {
    id: String,
    title: String,
    channel: Option<String>,
    uploader: Option<String>,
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
    pub input_codec: &'static str,
    pub size: Option<u64>,
    pub url: String,
}

#[derive(Debug, Deserialize)]
struct Artist {
    name: String,
}

#[derive(Debug, Deserialize)]
struct SpotifyTrack {
    #[serde(rename = "type")]
    kind: String,
    id: String,
    name: String,
    artists: Vec<Artist>,
    duration: u64,
}

pub(super) fn resolve(
    source: Source,
    operation: &Operation,
    work: &Path,
    tools: &Tools,
) -> Result<Media> {
    let proxy = Proxy::start(Network::Media, operation.deadline)?;
    match source {
        Source::Youtube(id) => read_video(&id, operation, work, tools, &proxy)?.into_media(&id),
        Source::Spotify(id) => {
            let track = spotify_track(&id, operation, work, &proxy)?;
            let query = format!(
                "ytsearch{SEARCH_RESULTS}:{} {}",
                track.artists[0].name, track.name
            );
            let args = youtube_arguments(
                &proxy,
                "youtube:search,youtube",
                &[
                    "--flat-playlist",
                    "--playlist-end",
                    "6",
                    "--print",
                    "%(.{id,title,channel,uploader,duration,live_status,is_live,was_live})j",
                ],
                &query,
            );
            let output = capture(
                operation,
                &tools.yt_dlp,
                &args,
                work,
                Duration::from_secs(40),
                METADATA_LIMIT,
                "YouTube no pudo buscar una versión pública de la canción. Revisá la conexión o probá más tarde.",
            )?;
            let candidates = parse_videos(&output)?;
            let matched = match_candidate(&track, &candidates)?;
            let video = read_video(&matched.id, operation, work, tools, &proxy)?;
            ensure!(
                matches_track(&track, &video),
                "No se pudo confirmar la coincidencia de Spotify en YouTube."
            );
            let mut media = video.into_media(&matched.id)?;
            media.title = format!("{} - {}", track.artists[0].name, track.name);
            Ok(media)
        }
    }
}

fn parse_videos(output: &[u8]) -> Result<Vec<Video>> {
    let text = std::str::from_utf8(output)
        .map_err(|_| anyhow::anyhow!("YouTube devolvió información ilegible."))?;
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .take(SEARCH_RESULTS + 1)
        .map(|line| {
            serde_json::from_str(line)
                .map_err(|_| anyhow::anyhow!("YouTube devolvió información inesperada."))
        })
        .collect()
}

fn youtube_arguments(
    proxy: &Proxy,
    extractors: &str,
    extra: &[&str],
    target: &str,
) -> Vec<std::ffi::OsString> {
    let mut args = arguments(&[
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
        extractors,
        "--default-search",
        "error",
    ]);
    args.extend(arguments(extra));
    args.extend(arguments(&["--", target]));
    args
}

fn read_video(
    id: &str,
    operation: &Operation,
    work: &Path,
    tools: &Tools,
    proxy: &Proxy,
) -> Result<Video> {
    ensure!(youtube_id(id), "El identificador del video es inválido.");
    let args = youtube_arguments(
        proxy,
        "youtube",
        &[
            "--no-playlist",
            "--format",
            "bestaudio[protocol=https][ext=m4a][acodec^=mp4a]/bestaudio[protocol=https][ext=webm][acodec=opus]",
            "--print",
            "%(.{id,title,channel,uploader,duration,live_status,is_live,was_live,availability,has_drm,url,ext,filesize})j",
        ],
        &youtube_url(id),
    );
    let output = capture(
        operation,
        &tools.yt_dlp,
        &args,
        work,
        Duration::from_secs(45),
        METADATA_LIMIT,
        "YouTube no ofreció audio descargable para ese enlace. Puede estar restringido, no disponible o requerir inicio de sesión.",
    )?;
    let mut videos = parse_videos(&output)?;
    ensure!(
        videos.len() == 1,
        "Solo se puede importar un video individual."
    );
    videos.pop().context("No se recibió información del video.")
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
        let (input_format, input_codec) = match self.ext.as_deref() {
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
            input_codec,
            url,
            size: self.filesize,
        })
    }
}

fn spotify_track(
    id: &str,
    operation: &Operation,
    work: &Path,
    proxy: &Proxy,
) -> Result<SpotifyTrack> {
    let data = work.join("spotify.html");
    let url = format!("https://open.spotify.com/embed/track/{id}");
    let fetched = fetch(
        operation,
        proxy,
        &url,
        &data,
        METADATA_LIMIT,
        Duration::from_secs(22),
        |_| {},
    )?;
    ensure!(
        fetched,
        "Spotify no pudo mostrar la información de esa canción."
    );
    let response = read_limited(&data, METADATA_LIMIT)?;
    parse_spotify(&response, id)
}

fn parse_spotify(response: &[u8], id: &str) -> Result<SpotifyTrack> {
    let invalid = || anyhow::anyhow!("Spotify no permitió identificar esa canción pública.");
    let html = std::str::from_utf8(response).map_err(|_| invalid())?;
    let (_, after) = html
        .split_once("<script id=\"__NEXT_DATA__\" type=\"application/json\">")
        .ok_or_else(invalid)?;
    let (json, _) = after.split_once("</script>").ok_or_else(invalid)?;
    let mut data: serde_json::Value = serde_json::from_str(json).map_err(|_| invalid())?;
    let entity = data
        .pointer_mut("/props/pageProps/state/data/entity")
        .ok_or_else(invalid)?
        .take();
    let track: SpotifyTrack = serde_json::from_value(entity).map_err(|_| invalid())?;
    ensure!(
        track.kind == "track"
            && track.id == id
            && valid_text(&track.name)
            && (1..=8).contains(&track.artists.len())
            && track.artists.iter().all(|artist| valid_text(&artist.name)),
        "Spotify devolvió datos incompletos de la canción."
    );
    ensure!(
        track.duration > 0 && (track.duration as f64 / 1000.0) <= MAX_DURATION,
        "La duración debe ser conocida y de hasta 30 minutos."
    );
    Ok(track)
}

fn valid_text(text: &str) -> bool {
    !text.trim().is_empty() && text.len() <= MAX_TEXT && !text.chars().any(char::is_control)
}

fn normalized(value: &str) -> String {
    let words: String = value
        .chars()
        .flat_map(char::to_lowercase)
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect();
    words.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn matches_track(track: &SpotifyTrack, video: &Video) -> bool {
    if !youtube_id(&video.id)
        || video.live()
        || !valid_text(&video.title)
        || !video.duration.is_some_and(|duration| {
            duration > 0.0 && (duration - track.duration as f64 / 1000.0).abs() <= 6.0
        })
    {
        return false;
    }
    let artist = normalized(&track.artists[0].name);
    let title = normalized(&track.name);
    if artist.is_empty() || title.is_empty() {
        return false;
    }
    let channel = normalized(
        video
            .channel
            .as_deref()
            .or(video.uploader.as_deref())
            .unwrap_or_default(),
    );
    let is_artist = channel == artist
        || channel == format!("{artist} topic")
        || channel == format!("{artist} vevo")
        || channel == format!("{}vevo", artist.replace(' ', ""));
    let actual = normalized(&video.title);
    let prefixed = format!("{artist} {title}");
    let matches_title = |candidate: &str| candidate == title || candidate == prefixed;
    is_artist
        && (matches_title(&actual)
            || [
                " official audio",
                " audio oficial",
                " official music video",
                " official video",
                " video oficial",
                " audio",
            ]
            .into_iter()
            .any(|suffix| actual.strip_suffix(suffix).is_some_and(matches_title)))
}

fn match_candidate<'a>(track: &SpotifyTrack, candidates: &'a [Video]) -> Result<&'a Video> {
    let mut matches = candidates
        .iter()
        .filter(|candidate| matches_track(track, candidate));
    let first = matches
        .next()
        .context("No se encontró una coincidencia clara en YouTube para esa canción de Spotify.")?;
    ensure!(
        !matches.any(|video| video.id != first.id),
        "Hay varias versiones posibles en YouTube. Pegá el enlace de la versión que querés importar."
    );
    Ok(first)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spotify_matches_artist_title_duration_and_rejects_ambiguity() {
        let embed = br#"<script id="__NEXT_DATA__" type="application/json">{"props":{"pageProps":{"state":{"data":{"entity":{"type":"track","id":"id","name":"Test Song","artists":[{"name":"Test Artist"}],"duration":180000}}}}}}</script>"#;
        let track = parse_spotify(embed, "id").unwrap();
        assert!(parse_spotify(embed, "another-id").is_err());
        let candidates = parse_videos(br#"{"id":"AbCdEf01234","title":"Test Song","channel":"Test Artist - Topic","duration":181}
{"id":"AbCdEf01235","title":"Test Artist - Test Song (Live)","channel":"Test Artist","duration":180}
{"id":"AbCdEf01236","title":"Test Song","channel":"Other Artist","duration":180}
{"id":"AbCdEf01237","title":"Test Artist - Test Song (Audio)","channel":"Test Artist","duration":184}"#).unwrap();
        assert_eq!(
            match_candidate(&track, &candidates[..3]).unwrap().id,
            "AbCdEf01234"
        );
        assert!(
            match_candidate(&track, &candidates)
                .unwrap_err()
                .to_string()
                .contains("varias versiones")
        );
        assert!(match_candidate(&track, &candidates[1..3]).is_err());
    }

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
    #[ignore = "reads a public Spotify embed page over HTTPS, without downloading audio"]
    fn reads_public_spotify_track_metadata() {
        use std::{sync::atomic::AtomicBool, time::Instant};
        let operation = Operation {
            cancelled: AtomicBool::new(false),
            deadline: Instant::now() + Duration::from_secs(30),
        };
        let work = tempfile::tempdir().unwrap();
        let proxy = Proxy::start(Network::Media, operation.deadline).unwrap();
        let track =
            spotify_track("11dFghVXANMlKmJXsNCbNl", &operation, work.path(), &proxy).unwrap();
        assert_eq!(track.artists[0].name, "Carly Rae Jepsen");
        assert!(track.duration > 0);
    }
}
