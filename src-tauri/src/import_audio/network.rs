use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use std::{
    io::{self, Read, Write},
    net::{IpAddr, Shutdown, TcpListener, TcpStream, ToSocketAddrs},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use url::{Host, Url};
use uuid::Uuid;

pub(super) const MAX_URL: usize = 2048;
const MAX_CONNECT_HEADER: usize = 8192;
const MAX_CONNECTIONS: usize = 12;
const NETWORK_BUDGET: u64 = 240 * 1024 * 1024;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Source {
    Youtube(String),
    Spotify(String),
}

const YOUTUBE: &[&str] = &[
    "youtube.com",
    "www.youtube.com",
    "m.youtube.com",
    "music.youtube.com",
    "youtu.be",
];

pub(super) fn youtube_id(id: &str) -> bool {
    id.len() == 11
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

impl Source {
    pub fn parse(input: &str) -> Result<Self> {
        let input = input.trim();
        ensure!(
            input.len() <= MAX_URL
                && !input.contains('\\')
                && !input.chars().any(|c| c.is_control() || c.is_whitespace()),
            "El enlace es inválido o demasiado largo."
        );
        let (scheme, tail) = input
            .split_once("://")
            .context("Pegá un enlace HTTPS válido.")?;
        let authority = tail.split(['/', '?', '#']).next().unwrap_or_default();
        ensure!(
            scheme.eq_ignore_ascii_case("https")
                && !authority.is_empty()
                && authority
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b':' | b'-')),
            "Pegá un enlace HTTPS válido y sin credenciales."
        );
        let raw_path = tail[authority.len()..]
            .split(['?', '#'])
            .next()
            .unwrap_or_default();
        let url = Url::parse(input).context("El enlace tiene un formato inválido.")?;
        ensure!(
            matches!(url.host(), Some(Host::Domain(_)))
                && url.port_or_known_default() == Some(443)
                && raw_path == url.path(),
            "El enlace contiene un puerto o una ruta inválida."
        );
        let host = url.host_str().unwrap_or_default();
        if host == "open.spotify.com" {
            let parts: Vec<_> = raw_path.trim_start_matches('/').split('/').collect();
            let id = match parts.as_slice() {
                ["track", id] => *id,
                [locale, "track", id]
                    if locale.strip_prefix("intl-").is_some_and(|language| {
                        language.len() == 2 && language.bytes().all(|b| b.is_ascii_lowercase())
                    }) =>
                {
                    *id
                }
                _ => anyhow::bail!("En Spotify, pegá el enlace de una canción individual."),
            };
            ensure!(
                !raw_path.starts_with("//"),
                "La ruta de Spotify es inválida."
            );
            ensure!(
                id.len() == 22 && id.bytes().all(|b| b.is_ascii_alphanumeric()),
                "El identificador de Spotify es inválido."
            );
            return Ok(Self::Spotify(id.to_owned()));
        }
        ensure!(
            YOUTUBE.contains(&host),
            "Solo se admiten enlaces de YouTube y Spotify."
        );
        let id = if host == "youtu.be" {
            raw_path.strip_prefix('/').unwrap_or_default().to_owned()
        } else if raw_path == "/watch" {
            let mut ids = url
                .query_pairs()
                .filter_map(|(key, value)| (key == "v").then_some(value));
            let id = ids
                .next()
                .context("Pegá el enlace de un video individual de YouTube.")?;
            ensure!(
                ids.next().is_none(),
                "El enlace de YouTube contiene varios identificadores."
            );
            id.into_owned()
        } else {
            raw_path
                .strip_prefix("/shorts/")
                .context("Pegá el enlace de un video, Short o canción individual de YouTube.")?
                .to_owned()
        };
        ensure!(youtube_id(&id), "El identificador de YouTube es inválido.");
        Ok(Self::Youtube(id))
    }
}

pub(super) fn youtube_url(id: &str) -> String {
    format!("https://www.youtube.com/watch?v={id}")
}

#[derive(Clone)]
pub(super) enum Network {
    YoutubeMetadata,
    Download,
    SpotifyMetadata,
    AudiusMetadata,
    AudiusDownload(Arc<[String]>),
    Tools,
}

fn media_cdn(host: &str) -> bool {
    host == "googlevideo.com"
        || host.strip_suffix(".googlevideo.com").is_some_and(|label| {
            !label.is_empty()
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

impl Network {
    fn permits(&self, host: &str) -> bool {
        match self {
            Self::YoutubeMetadata => {
                YOUTUBE.contains(&host)
                    || media_cdn(host)
                    || matches!(host, "youtubei.googleapis.com" | "www.youtube-nocookie.com")
            }
            Self::Download => media_cdn(host),
            Self::SpotifyMetadata => host == "open.spotify.com",
            Self::AudiusMetadata => host == "api.audius.co",
            Self::AudiusDownload(nodes) => {
                host == "api.audius.co" || nodes.iter().any(|node| node == host)
            }
            Self::Tools => matches!(
                host,
                "github.com"
                    | "release-assets.githubusercontent.com"
                    | "objects.githubusercontent.com"
            ),
        }
    }
}

pub(super) fn check_media_url(value: &str) -> Result<()> {
    ensure!(
        value.len() <= 16_384
            && !value.contains('\\')
            && !value.chars().any(|c| c.is_whitespace() || c.is_control()),
        "La dirección de audio recibida es inválida."
    );
    let url = Url::parse(value)
        .map_err(|_| anyhow::anyhow!("La dirección de audio recibida es inválida."))?;
    ensure!(
        url.scheme() == "https"
            && url.port_or_known_default() == Some(443)
            && url.username().is_empty()
            && url.password().is_none()
            && url.fragment().is_none()
            && url.host_str().is_some_and(media_cdn),
        "YouTube indicó un origen de audio no admitido."
    );
    Ok(())
}

fn public_ip(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(ip) => !matches!(
            ip.octets(),
            [0 | 10 | 127 | 224..=255, ..]
                | [100, 64..=127, ..]
                | [169, 254, ..]
                | [172, 16..=31, ..]
                | [192, 0, 0 | 2, _]
                | [192, 88, 99, _]
                | [192, 168, ..]
                | [198, 18 | 19, ..]
                | [198, 51, 100, _]
                | [203, 0, 113, _]
        ),
        IpAddr::V6(ip) => match ip.segments() {
            [0x2001, 0..=0x01ff | 0x0db8, ..] | [0x2002 | 0x3fff, ..] => false,
            [0x2000..=0x3ffe, ..] => true,
            _ => false,
        },
    }
}

pub(super) struct Proxy {
    pub url: String,
    stop: Arc<AtomicBool>,
    listener: Option<JoinHandle<()>>,
}

impl Proxy {
    pub fn start(network: Network, deadline: Instant) -> Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .context("No se pudo preparar la conexión de importación")?;
        listener.set_nonblocking(true)?;
        let address = listener.local_addr()?;
        let password = Uuid::new_v4().simple().to_string();
        let credentials = format!("sonidos:{password}");
        let expected = Arc::new(format!("Basic {}", STANDARD.encode(credentials.as_bytes())));
        let stop = Arc::new(AtomicBool::new(false));
        let listener_stop = stop.clone();
        let listener = thread::Builder::new()
            .name("import-https".to_owned())
            .spawn(move || {
                let bytes = Arc::new(AtomicU64::new(0));
                let mut connections: Vec<JoinHandle<()>> = Vec::new();
                while !listener_stop.load(Ordering::Acquire) && Instant::now() < deadline {
                    connections.retain(|connection| !connection.is_finished());
                    match listener.accept() {
                        Ok((socket, _)) if connections.len() < MAX_CONNECTIONS => {
                            let network = network.clone();
                            let (stop, bytes, expected) =
                                (listener_stop.clone(), bytes.clone(), expected.clone());
                            if let Ok(thread) = thread::Builder::new().spawn(move || {
                                let _ =
                                    connect(socket, network, &expected, &stop, &bytes, deadline);
                            }) {
                                connections.push(thread);
                            }
                        }
                        Ok(_) => {}
                        Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(25))
                        }
                        Err(_) => break,
                    }
                }
            })?;
        Ok(Self {
            url: format!("http://{credentials}@{address}"),
            stop,
            listener: Some(listener),
        })
    }
}

impl Drop for Proxy {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(listener) = self.listener.take() {
            let _ = listener.join();
        }
    }
}

fn connect(
    mut client: TcpStream,
    network: Network,
    expected: &str,
    stop: &AtomicBool,
    bytes: &AtomicU64,
    deadline: Instant,
) -> Result<()> {
    client.set_read_timeout(Some(Duration::from_millis(500)))?;
    client.set_write_timeout(Some(Duration::from_millis(500)))?;
    let started = Instant::now();
    let mut request = Vec::new();
    while !request.ends_with(b"\r\n\r\n") {
        ensure!(
            request.len() < MAX_CONNECT_HEADER
                && started.elapsed() < Duration::from_secs(3)
                && !stop.load(Ordering::Acquire),
            "Conexión incompleta"
        );
        let mut byte = [0];
        client.read_exact(&mut byte)?;
        request.push(byte[0]);
    }
    let request = std::str::from_utf8(&request)?;
    let mut lines = request.split("\r\n");
    let authority = lines.next().and_then(connect_authority);
    if !lines.any(|line| {
        line.split_once(':').is_some_and(|(key, value)| {
            key.eq_ignore_ascii_case("proxy-authorization") && value.trim() == expected
        })
    }) {
        client.write_all(b"HTTP/1.1 407 Proxy Authentication Required\r\nProxy-Authenticate: Basic realm=\"Sonidos\"\r\nConnection: close\r\n\r\n")?;
        return Ok(());
    }
    let Some(host) = authority.filter(|host| network.permits(host)) else {
        client.write_all(b"HTTP/1.1 403 Forbidden\r\nConnection: close\r\n\r\n")?;
        return Ok(());
    };
    let remote = (host.as_str(), 443)
        .to_socket_addrs()?
        .filter(|addr| public_ip(addr.ip()))
        .take(3)
        .find_map(|addr| {
            if stop.load(Ordering::Acquire) || Instant::now() >= deadline {
                return None;
            }
            TcpStream::connect_timeout(&addr, Duration::from_secs(3)).ok()
        });
    let Some(mut remote) = remote else {
        client.write_all(b"HTTP/1.1 502 Bad Gateway\r\nConnection: close\r\n\r\n")?;
        return Ok(());
    };
    client.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")?;
    client.set_nonblocking(true)?;
    remote.set_nonblocking(true)?;
    let mut from_remote = remote.try_clone()?;
    let mut to_client = client.try_clone()?;
    thread::scope(|scope| {
        scope.spawn(|| relay(&mut client, &mut remote, stop, bytes, deadline));
        relay(&mut from_remote, &mut to_client, stop, bytes, deadline);
    });
    Ok(())
}

fn connect_authority(line: &str) -> Option<String> {
    let mut parts = line.split(' ');
    if parts.next()? != "CONNECT" {
        return None;
    }
    let host = parts.next()?.strip_suffix(":443")?;
    if !matches!(parts.next()?, "HTTP/1.0" | "HTTP/1.1")
        || parts.next().is_some()
        || host.is_empty()
        || host.len() > 253
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
    {
        return None;
    }
    Some(host.to_ascii_lowercase())
}

fn relay(
    from: &mut TcpStream,
    to: &mut TcpStream,
    stop: &AtomicBool,
    bytes: &AtomicU64,
    deadline: Instant,
) {
    let mut buf = [0_u8; 32 * 1024];
    while !stop.load(Ordering::Acquire)
        && Instant::now() < deadline
        && bytes.load(Ordering::Relaxed) < NETWORK_BUDGET
    {
        match from.read(&mut buf) {
            Ok(0) => break,
            Ok(size) => {
                if bytes.fetch_add(size as u64, Ordering::Relaxed) + size as u64 > NETWORK_BUDGET
                    || !forward(to, &buf[..size], stop, deadline)
                {
                    break;
                }
            }
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                thread::sleep(Duration::from_millis(4))
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
    let _ = to.shutdown(Shutdown::Write);
    let _ = from.shutdown(Shutdown::Read);
}

fn forward(to: &mut TcpStream, mut pending: &[u8], stop: &AtomicBool, deadline: Instant) -> bool {
    let mut idle = Instant::now();
    while !pending.is_empty()
        && !stop.load(Ordering::Acquire)
        && Instant::now() < deadline
        && idle.elapsed() < Duration::from_secs(12)
    {
        match to.write(pending) {
            Ok(0) => return false,
            Ok(size) => {
                pending = &pending[size..];
                idle = Instant::now();
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(4))
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => return false,
        }
    }
    pending.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_individual_video_variants_and_spotify_tracks() {
        let id = "c8zq4kAn_O0";
        for url in [
            "https://youtube.com/watch?v=c8zq4kAn_O0",
            "https://www.youtube.com/watch?v=c8zq4kAn_O0&list=RDc8zq4kAn_O0&index=1",
            "https://m.youtube.com:443/watch?v=c8zq4kAn_O0",
            "https://music.youtube.com/watch?v=c8zq4kAn_O0&si=test",
            "https://www.youtube.com/shorts/c8zq4kAn_O0",
            "https://youtu.be/c8zq4kAn_O0?t=1",
        ] {
            assert_eq!(Source::parse(url).unwrap(), Source::Youtube(id.into()));
        }
        assert_eq!(
            youtube_url(id),
            "https://www.youtube.com/watch?v=c8zq4kAn_O0"
        );
        for url in [
            "https://open.spotify.com/track/11dFghVXANMlKmJXsNCbNl?si=test",
            "https://open.spotify.com/intl-es/track/11dFghVXANMlKmJXsNCbNl",
        ] {
            assert_eq!(
                Source::parse(url).unwrap(),
                Source::Spotify("11dFghVXANMlKmJXsNCbNl".into())
            );
        }
    }

    #[test]
    fn rejects_spoofed_ambiguous_or_non_individual_links() {
        for input in [
            "https://www.youtube.com.example.org/watch?v=c8zq4kAn_O0",
            "https://www.youtube.com@127.0.0.1/watch?v=c8zq4kAn_O0",
            "https://a:b@www.youtube.com/watch?v=c8zq4kAn_O0",
            "https:///www.youtube.com/watch?v=c8zq4kAn_O0",
            "https://www.youtube.com:444/watch?v=c8zq4kAn_O0",
            "https://127.0.0.1/watch?v=c8zq4kAn_O0",
            "http://youtu.be/c8zq4kAn_O0",
            "file:///C:/c8zq4kAn_O0",
            "https://www.youtube.com/playlist?list=PL001",
            "https://www.youtube.com/@name",
            "https://www.youtube.com/live/c8zq4kAn_O0",
            "https://www.youtube.com/x/../watch?v=c8zq4kAn_O0",
            "https://www.youtube.com\\watch?v=c8zq4kAn_O0",
            "https://www.youtube.com/watch?v=c8zq4kAn_O0&v=c8zq4kAn_O0",
            "https://www.youtube.com/watch?v=--exec%3Ddir",
            "https://open.spotify.com/playlist/11dFghVXANMlKmJXsNCbNl",
            "https://open.spotify.com/album/11dFghVXANMlKmJXsNCbNl",
            "https://open.spotify.com/artist/11dFghVXANMlKmJXsNCbNl",
            "https://open.spotify.com//track/11dFghVXANMlKmJXsNCbNl",
        ] {
            assert!(Source::parse(input).is_err(), "accepted {input}");
        }
        assert!(
            Source::parse(&format!(
                "https://youtu.be/c8zq4kAn_O0?q={}",
                "x".repeat(MAX_URL)
            ))
            .is_err()
        );
    }

    #[test]
    fn audius_metadata_and_download_use_distinct_origins() {
        let nodes =
            Network::AudiusDownload(vec!["node.example".into(), "mirror.example".into()].into());
        assert!(nodes.permits("api.audius.co"));
        assert!(nodes.permits("node.example"));
        assert!(nodes.permits("mirror.example"));
        assert!(!nodes.permits("node.example.invalid"));
        assert!(!nodes.permits("www.youtube.com"));
        assert!(!nodes.permits("open.spotify.com"));
        assert!(!Network::AudiusMetadata.permits("node.example"));
        assert!(!Network::SpotifyMetadata.permits("api.audius.co"));
        assert!(!Network::YoutubeMetadata.permits("open.spotify.com"));
    }

    #[test]
    fn blocks_untrusted_redirect_destinations_and_nonpublic_addresses() {
        for host in [
            "127.0.0.1",
            "169.254.169.254",
            "localhost",
            "googlevideo.com.example.org",
            "example.org",
            "www.youtube.com",
            "open.spotify.com",
            "release-assets.githubusercontent.com",
        ] {
            assert!(!Network::Download.permits(host));
            assert!(check_media_url(&format!("https://{host}/videoplayback")).is_err());
        }
        let proxy =
            Proxy::start(Network::Download, Instant::now() + Duration::from_secs(3)).unwrap();
        let address = Url::parse(&proxy.url).unwrap();
        let mut connection =
            TcpStream::connect((address.host_str().unwrap(), address.port().unwrap())).unwrap();
        connection
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let auth = STANDARD.encode(format!(
            "{}:{}",
            address.username(),
            address.password().unwrap()
        ));
        write!(
            connection,
            "CONNECT 127.0.0.1:443 HTTP/1.1\r\nProxy-Authorization: Basic {auth}\r\n\r\n"
        )
        .unwrap();
        let mut response = String::new();
        connection.read_to_string(&mut response).unwrap();
        assert!(response.starts_with("HTTP/1.1 403"));
        for ip in [
            "::1",
            "::ffff:127.0.0.1",
            "fe80::11",
            "fc00::17",
            "2002:7f00:1::",
            "100.64.0.1",
            "0.0.0.0",
            "127.9.8.7",
            "192.168.1.1",
            "169.254.169.254",
            "172.20.1.2",
            "10.0.1.2",
            "224.1.1.2",
        ] {
            assert!(!public_ip(ip.parse().unwrap()), "accepted {ip}");
        }
        assert!(public_ip("8.8.8.8".parse().unwrap()));
        assert!(check_media_url("https://rr1---sn-test.googlevideo.com/videoplayback").is_ok());
        assert!(connect_authority("GET https://googlevideo.com/ HTTP/1.1").is_none());
        assert!(connect_authority("CONNECT googlevideo.com:80 HTTP/1.1").is_none());
    }
}
