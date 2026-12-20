use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, de::DeserializeOwned};
use std::{path::Path, time::Duration};
use url::{Host, Url};

use super::{
    network::{Network, Proxy},
    process::Operation,
    provider::Media,
    storage::read_limited,
    tools::{MAX_DURATION, MAX_INPUT, MIB, fetch},
};

const METADATA_LIMIT: u64 = 2 * MIB;
const AUDIUS: &str = "https://api.audius.co/v1/tracks";

#[derive(Deserialize)]
struct SpotifyTrack {
    #[serde(rename = "type")]
    kind: String,
    id: String,
    name: String,
    artists: Vec<Artist>,
    duration: u64,
}

#[derive(Deserialize)]
struct Artist {
    name: String,
    #[serde(default)]
    is_verified: bool,
}

#[derive(Deserialize)]
struct AudiusTrack {
    id: String,
    title: String,
    user: Artist,
    duration: u64,
    #[serde(default)]
    collaborators: Vec<Artist>,
    is_downloadable: Option<bool>,
    is_unlisted: Option<bool>,
    is_stream_gated: Option<bool>,
    is_download_gated: Option<bool>,
    download_conditions: Option<serde_json::Value>,
    cover_original_song_title: Option<String>,
    cover_original_artist: Option<String>,
    stem_of: Option<serde_json::Value>,
    remix_of: Option<Remix>,
    access: Option<Access>,
    download: Option<Download>,
}

#[derive(Deserialize)]
struct Remix {
    tracks: Vec<serde_json::Value>,
}

#[derive(Deserialize)]
struct Access {
    download: bool,
}

#[derive(Deserialize)]
struct Download {
    url: String,
    #[serde(default)]
    mirrors: Vec<String>,
}

#[derive(Deserialize)]
struct FileInfo {
    size: u64,
    content_type: String,
}

#[derive(Deserialize)]
struct Response<T> {
    data: T,
}

pub(super) fn resolve(id: &str, operation: &Operation, work: &Path) -> Result<Media> {
    let track = spotify_track(id, operation, work)?;
    let proxy = Proxy::start(Network::AudiusMetadata, operation.deadline)?;
    let query = format!("{} {}", track.name, track.artists[0].name);
    let mut search_url = Url::parse(&format!("{AUDIUS}/search"))?;
    search_url
        .query_pairs_mut()
        .append_pair("query", &query)
        .append_pair("limit", "20")
        .append_pair("only_downloadable", "true");
    let error = "Audius no pudo buscar la pista. Revisá la conexión o probá más tarde.";
    let search: Vec<AudiusTrack> = read_json(
        operation,
        &proxy,
        &search_url,
        &work.join("audius-search.json"),
        error,
    )?;
    let matched = unique_match(&track, &search)?;
    let track_url = format!("{AUDIUS}/{}", matched.id);
    let confirmed: AudiusTrack = read_json(
        operation,
        &proxy,
        &Url::parse(&track_url)?,
        &work.join("audius-track.json"),
        "Audius no pudo confirmar la pista encontrada.",
    )?;
    let download = confirmed_download(&track, &matched.id, &confirmed)?;
    let network = download_origins(download)?;
    let info: FileInfo = read_json(
        operation,
        &proxy,
        &Url::parse(&format!("{track_url}/inspect?original=true"))?,
        &work.join("audius-file.json"),
        "Audius no pudo confirmar el formato de la descarga.",
    )?;
    ensure!(
        (1..=MAX_INPUT).contains(&info.size),
        "La descarga de Audius supera el tamaño permitido o está vacía."
    );
    let (input_format, input_codecs) = audio_format(&info.content_type)?;
    let artists: Vec<_> = track
        .artists
        .iter()
        .map(|artist| artist.name.as_str())
        .collect();
    Ok(Media {
        title: format!("{} - {}", artists.join(", "), track.name),
        duration: track.duration as f64 / 1000.0,
        input_format,
        input_codecs,
        size: Some(info.size),
        url: format!("{track_url}/download"),
        network,
    })
}

fn read_json<T: DeserializeOwned>(
    operation: &Operation,
    proxy: &Proxy,
    url: &Url,
    path: &Path,
    error: &str,
) -> Result<T> {
    ensure!(
        fetch(
            operation,
            proxy,
            url.as_str(),
            path,
            METADATA_LIMIT,
            Duration::from_secs(22),
            |_| {}
        )?,
        "{error}"
    );
    let response: Response<T> = serde_json::from_slice(&read_limited(path, METADATA_LIMIT)?)
        .map_err(|_| anyhow::anyhow!("Audius devolvió información inesperada."))?;
    Ok(response.data)
}

fn spotify_track(id: &str, operation: &Operation, work: &Path) -> Result<SpotifyTrack> {
    let proxy = Proxy::start(Network::SpotifyMetadata, operation.deadline)?;
    let data = work.join("spotify.html");
    let url = format!("https://open.spotify.com/embed/track/{id}");
    ensure!(
        fetch(
            operation,
            &proxy,
            &url,
            &data,
            METADATA_LIMIT,
            Duration::from_secs(22),
            |_| {}
        )?,
        "Spotify no pudo mostrar la información de esa canción."
    );
    parse_spotify(&read_limited(&data, METADATA_LIMIT)?, id)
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
    !text.trim().is_empty() && text.len() <= 400 && !text.chars().any(char::is_control)
}

fn normalized(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn matches_track(track: &SpotifyTrack, candidate: &AudiusTrack) -> bool {
    if !candidate.user.is_verified
        || !valid_text(&candidate.title)
        || candidate.duration == 0
        || candidate.duration as f64 > MAX_DURATION
        || candidate
            .duration
            .saturating_mul(1000)
            .abs_diff(track.duration)
            > 2_000
        || candidate.cover_original_song_title.is_some()
        || candidate.cover_original_artist.is_some()
        || candidate.stem_of.is_some()
        || candidate
            .remix_of
            .as_ref()
            .is_some_and(|remix| !remix.tracks.is_empty())
    {
        return false;
    }

    let mut expected: Vec<_> = track
        .artists
        .iter()
        .map(|artist| normalized(&artist.name))
        .collect();
    let owner = normalized(&candidate.user.name);
    if !expected.contains(&owner) {
        return false;
    }
    let title = normalized(&candidate.title);
    let wanted = normalized(&track.name);
    let mut credited: Vec<_> = if title == wanted {
        std::iter::once(owner)
            .chain(
                candidate
                    .collaborators
                    .iter()
                    .map(|artist| normalized(&artist.name)),
            )
            .collect()
    } else if let Some((prefix, _)) = title.rsplit_once(" - ").filter(|(_, name)| *name == wanted) {
        prefix
            .replace(" x ", " & ")
            .split(" & ")
            .map(str::to_owned)
            .collect()
    } else {
        return false;
    };
    expected.sort_unstable();
    credited.sort_unstable();
    expected == credited
}

fn publicly_downloadable(track: &AudiusTrack) -> bool {
    track.is_downloadable == Some(true)
        && track.is_unlisted == Some(false)
        && track.is_stream_gated != Some(true)
        && track.is_download_gated != Some(true)
        && track.download_conditions.is_none()
}

fn unique_match<'a>(
    track: &SpotifyTrack,
    candidates: &'a [AudiusTrack],
) -> Result<&'a AudiusTrack> {
    let mut matches = candidates.iter().filter(|candidate| {
        (1..=32).contains(&candidate.id.len())
            && candidate
                .id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric())
            && publicly_downloadable(candidate)
            && matches_track(track, candidate)
    });
    let first = matches.next().context("No se encontró en Audius una coincidencia con descarga pública habilitada para esta pista de Spotify.")?;
    ensure!(
        matches.all(|candidate| candidate.id == first.id),
        "Audius devolvió varias grabaciones posibles para esta pista de Spotify."
    );
    Ok(first)
}

fn confirmed_download<'a>(
    track: &SpotifyTrack,
    id: &str,
    candidate: &'a AudiusTrack,
) -> Result<&'a Download> {
    ensure!(
        candidate.id == id && matches_track(track, candidate),
        "Audius devolvió una grabación distinta de la encontrada."
    );
    ensure!(
        publicly_downloadable(candidate)
            && candidate
                .access
                .as_ref()
                .is_some_and(|access| access.download),
        "El artista no habilitó la descarga pública de esta pista en Audius."
    );
    candidate
        .download
        .as_ref()
        .context("Audius no devolvió una descarga pública para esta pista.")
}

fn https_endpoint(value: &str) -> Result<(Url, String)> {
    let invalid = "Audius indicó un origen de descarga inválido.";
    ensure!(
        value.len() <= 16_384
            && value
                .strip_prefix("https://")
                .and_then(|rest| rest.split('/').next())
                .is_some_and(|authority| !authority.contains('@'))
            && !value.contains('\\')
            && !value.chars().any(|c| c.is_whitespace() || c.is_control()),
        "{invalid}"
    );
    let url = Url::parse(value).map_err(|_| anyhow::anyhow!(invalid))?;
    let Some(Host::Domain(host)) = url.host() else {
        bail!("{invalid}")
    };
    ensure!(
        host.contains('.')
            && !host.ends_with('.')
            && url.port_or_known_default() == Some(443)
            && url.username().is_empty()
            && url.password().is_none()
            && url.fragment().is_none(),
        "{invalid}"
    );
    let host = host.to_owned();
    Ok((url, host))
}

fn download_origins(download: &Download) -> Result<Network> {
    let invalid = "Audius indicó un origen de descarga inválido.";
    let (primary, host) = https_endpoint(&download.url)?;
    ensure!(
        primary
            .path()
            .strip_prefix("/tracks/cidstream/")
            .is_some_and(|cid| {
                (32..=128).contains(&cid.len())
                    && cid.bytes().all(|byte| byte.is_ascii_alphanumeric())
            })
            && download.mirrors.len() <= 8,
        "{invalid}"
    );
    let mut nodes = vec![host];
    for mirror in &download.mirrors {
        let (endpoint, host) = https_endpoint(mirror)?;
        ensure!(
            endpoint.path() == "/" && endpoint.query().is_none(),
            "{invalid}"
        );
        nodes.push(host);
    }
    Ok(Network::AudiusDownload(nodes.into()))
}

fn audio_format(content_type: &str) -> Result<(&'static str, &'static str)> {
    match content_type {
        "audio/mpeg" | "audio/mp3" => Ok(("mp3", "mp3,mp3float")),
        "audio/flac" | "audio/x-flac" => Ok(("flac", "flac")),
        "audio/wav" | "audio/wave" | "audio/x-wav" => Ok((
            "wav",
            "pcm_u8,pcm_s16le,pcm_s24le,pcm_s32le,pcm_f32le,pcm_f64le",
        )),
        "audio/mp4" | "audio/x-m4a" => Ok(("mov", "aac,alac")),
        _ => bail!("El archivo original de Audius tiene un formato de audio no admitido."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn spotify() -> SpotifyTrack {
        parse_spotify(br#"<script id="__NEXT_DATA__" type="application/json">{"props":{"pageProps":{"state":{"data":{"entity":{"type":"track","id":"4mZHvbJWkK9uVmD9SvHKao","name":"El tema","artists":[{"name":"Grupo"}],"duration":215500}}}}}}</script>"#, "4mZHvbJWkK9uVmD9SvHKao").unwrap()
    }

    fn audius() -> Value {
        json!({
            "id": "abc12", "title": "El tema", "duration": 216,
            "user": {"name": "Grupo", "is_verified": true},
            "is_downloadable": true, "is_unlisted": false,
            "access": {"download": true}, "remix_of": {"tracks": []},
            "download": {"url": "https://audionode.example/tracks/cidstream/Qm123456789abcdefghijklmnopqrstuvwxyz"}
        })
    }

    #[test]
    fn matches_a_unique_public_recording_and_confirms_download_permission() {
        let track = spotify();
        let good: AudiusTrack = serde_json::from_value(audius()).unwrap();
        let mut other = audius();
        other["id"] = "other".into();
        other["title"] = "El tema (en vivo)".into();
        let mut candidates = vec![good, serde_json::from_value(other.clone()).unwrap()];
        assert_eq!(unique_match(&track, &candidates).unwrap().id, "abc12");
        assert!(confirmed_download(&track, "abc12", &candidates[0]).is_ok());
        assert!(confirmed_download(&track, "other", &candidates[0]).is_err());
        other["title"] = "El tema".into();
        candidates[1] = serde_json::from_value(other).unwrap();
        assert!(unique_match(&track, &candidates).is_err());
    }

    #[test]
    fn rejects_unverified_alternate_and_restricted_tracks() {
        let track = spotify();
        for (key, value) in [
            ("id", "../track".into()),
            ("duration", 220.into()),
            ("user", json!({"name": "Grupo", "is_verified": false})),
            ("user", json!({"name": "Otro grupo", "is_verified": true})),
            ("is_downloadable", false.into()),
            ("is_unlisted", true.into()),
            ("is_download_gated", true.into()),
            ("download_conditions", json!({"follow_user_id": 12})),
            ("cover_original_artist", "Otro grupo".into()),
            ("remix_of", json!({"tracks": [{"parent_track_id": 1}]})),
        ] {
            let mut data = audius();
            data[key] = value;
            let candidate = serde_json::from_value(data).unwrap();
            assert!(
                unique_match(&track, &[candidate]).is_err(),
                "accepted {key}"
            );
        }
        let mut data = audius();
        data["access"]["download"] = false.into();
        assert!(
            confirmed_download(&track, "abc12", &serde_json::from_value(data).unwrap()).is_err()
        );
    }

    #[test]
    fn verifies_all_artists_on_joint_releases() {
        let mut track = spotify();
        track.artists.push(Artist {
            name: "Invitado".into(),
            is_verified: false,
        });
        let mut data = audius();
        data["title"] = "Invitado & Grupo - El tema".into();
        assert!(matches_track(
            &track,
            &serde_json::from_value(data.clone()).unwrap()
        ));
        data["title"] = "El tema".into();
        assert!(!matches_track(
            &track,
            &serde_json::from_value(data.clone()).unwrap()
        ));
        data["collaborators"] = json!([{ "name": "Invitado" }]);
        assert!(matches_track(
            &track,
            &serde_json::from_value(data).unwrap()
        ));
    }

    #[test]
    fn validates_the_download_node_url_and_input_format() {
        let cid = "Qm123456789abcdefghijklmnopqrstuvwxyz";
        let mut download = Download {
            url: format!("https://node.example/tracks/cidstream/{cid}?signature=opaque"),
            mirrors: vec!["https://mirror.example".to_owned()],
        };
        assert!(download_origins(&download).is_ok());
        download
            .mirrors
            .push("https://mirror.example/otro".to_owned());
        assert!(download_origins(&download).is_err());
        download.mirrors.clear();
        for host in [
            "http://node.example",
            "https://127.0.0.1",
            "https://[::1]",
            "https://@node.example",
            "https://node.example:8443",
            "https://node.example.",
        ] {
            download.url = format!("{host}/tracks/cidstream/{cid}");
            assert!(download_origins(&download).is_err(), "accepted {host}");
        }
        download.url = format!("https://node.example/tracks/stream/{cid}");
        assert!(download_origins(&download).is_err());
        assert_eq!(audio_format("audio/mpeg").unwrap(), ("mp3", "mp3,mp3float"));
        assert!(audio_format("application/zip").is_err());
    }
}
