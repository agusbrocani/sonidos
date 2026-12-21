use super::{
    network::{Network, Proxy},
    process::Operation,
    storage::read_limited,
    tools::{MIB, fetch},
};
use anyhow::{Context, Result, ensure};
use chrono::{DateTime, Utc};
use minisign_verify::{PublicKey, Signature};
use serde::{Deserialize, Serialize};
use std::{
    path::Path,
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};
use url::Url;

// TODO: Set the repository owner's Minisign public key before enabling updates.
const PUBLIC_KEY: Option<&str> = None;
const ASSETS: &str = "https://github.com/agusbrocani/sonidos/releases/download/tools-manifest";
const TIMEOUT: Duration = Duration::from_secs(5);
const JSON_LIMIT: u64 = 16 * 1024;
const SIGNATURE_LIMIT: u64 = 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct StoredManifest {
    pub serial: u64,
    pub body: String,
    pub signature: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Manifest {
    serial: u64,
    issued_at: DateTime<Utc>,
    pub yt_dlp: Asset,
    pub ffmpeg: Asset,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Asset {
    pub url: String,
    pub sha256: String,
    pub maximum: u64,
    pub file: String,
    pub executables: Vec<String>,
}

pub(crate) const fn enabled() -> bool {
    PUBLIC_KEY.is_some()
}

pub(super) fn cached(value: &StoredManifest) -> Result<Manifest> {
    verify(
        PUBLIC_KEY.context("Las actualizaciones de herramientas no están activas")?,
        &value.body,
        &value.signature,
        value.serial,
    )
}

pub(super) fn download(data: &Path, minimum: u64) -> Result<StoredManifest> {
    let directory = tempfile::Builder::new()
        .prefix("manifest-")
        .tempdir_in(data)?;
    let operation = Operation {
        cancelled: AtomicBool::new(false),
        deadline: Instant::now() + TIMEOUT,
    };
    let proxy = Proxy::start(Network::Tools, operation.deadline)?;
    let get = |name: &str, limit| -> Result<String> {
        let temporary = directory.path().join(name);
        ensure!(
            fetch(
                &operation,
                &proxy,
                &format!("{ASSETS}/{name}"),
                &temporary,
                limit,
                TIMEOUT,
                |_| {}
            )?,
            "No se pudo descargar el manifiesto de herramientas"
        );
        Ok(String::from_utf8(read_limited(&temporary, limit)?)?)
    };
    let body = get("tools-manifest.json", JSON_LIMIT)?;
    let signature = get("tools-manifest.json.minisig", SIGNATURE_LIMIT)?;
    let value = verify(
        PUBLIC_KEY.context("Las actualizaciones de herramientas no están activas")?,
        &body,
        &signature,
        minimum,
    )?;
    Ok(StoredManifest {
        serial: value.serial,
        body,
        signature,
    })
}

fn verify(key: &str, body: &str, signature: &str, minimum: u64) -> Result<Manifest> {
    ensure!(
        body.len() as u64 <= JSON_LIMIT && signature.len() as u64 <= SIGNATURE_LIMIT,
        "El manifiesto supera el tamaño permitido"
    );
    let public_key = PublicKey::from_base64(key)?;
    public_key.verify(body.as_bytes(), &Signature::decode(signature)?, false)?;
    let manifest: Manifest = serde_json::from_str(body)?;
    ensure!(
        manifest.serial > 0 && manifest.serial >= minimum,
        "El manifiesto es anterior al último aceptado"
    );
    ensure!(
        manifest.issued_at <= Utc::now() + chrono::Duration::minutes(5),
        "La fecha del manifiesto está en el futuro"
    );
    manifest.yt_dlp.validate(32 * MIB, &["yt-dlp.exe"])?;
    manifest
        .ffmpeg
        .validate(150 * MIB, &["ffmpeg.exe", "ffprobe.exe"])?;
    ensure!(
        manifest.yt_dlp.file != manifest.ffmpeg.file,
        "Los paquetes deben usar nombres distintos"
    );
    Ok(manifest)
}

impl Asset {
    fn validate(&self, limit: u64, executables: &[&str]) -> Result<()> {
        let url = Url::parse(&self.url)?;
        ensure!(
            url.scheme() == "https"
                && url.port_or_known_default() == Some(443)
                && url.username().is_empty()
                && url.password().is_none()
                && url.fragment().is_none()
                && url
                    .host_str()
                    .is_some_and(|host| Network::Tools.permits(host)),
            "Dirección de herramientas no permitida"
        );
        ensure!(
            (1..=limit).contains(&self.maximum),
            "El paquete supera el límite permitido"
        );
        ensure!(
            self.sha256.len() == 64
                && self
                    .sha256
                    .bytes()
                    .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase()),
            "SHA-256 inválido"
        );
        ensure!(
            self.file.ends_with(".zip") && valid_component(&self.file),
            "Nombre de paquete inválido"
        );
        ensure!(
            self.executables.len() == executables.len(),
            "Faltan ejecutables en el manifiesto"
        );
        for (path, expected) in self.executables.iter().zip(executables) {
            ensure!(
                path.len() <= 200
                    && path.rsplit('/').next() == Some(*expected)
                    && path.split('/').all(valid_component),
                "Ruta de ejecutable inválida"
            );
        }
        Ok(())
    }
}

fn valid_component(value: &str) -> bool {
    let stem = value.split('.').next().unwrap_or("");
    !value.is_empty()
        && value.len() <= 96
        && !value.starts_with(['.', '-'])
        && !value.ends_with('.')
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
        && !matches!(
            stem.to_ascii_uppercase().as_str(),
            "CON"
                | "AUX"
                | "NUL"
                | "PRN"
                | "COM1"
                | "COM2"
                | "COM3"
                | "COM4"
                | "COM5"
                | "COM6"
                | "COM7"
                | "COM8"
                | "COM9"
                | "LPT1"
                | "LPT2"
                | "LPT3"
                | "LPT4"
                | "LPT5"
                | "LPT6"
                | "LPT7"
                | "LPT8"
                | "LPT9"
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn checks_signature_serial_approved_https_assets_and_safe_paths() {
        let keys = minisign::KeyPair::generate_unencrypted_keypair().unwrap();
        let public = keys.pk.to_base64();
        let sign = |body: &str| {
            minisign::sign(Some(&keys.pk), &keys.sk, body.as_bytes(), None, None)
                .unwrap()
                .into_string()
        };
        let asset = |file: &str, executables: &[&str]| {
            json!({
                "url": "https://github.com/agusbrocani/sonidos/releases/download/tools/example.zip",
                "file": file, "sha256": "a".repeat(64), "maximum": 5 * MIB, "executables": executables,
            })
        };
        let manifest = json!({
            "serial": 42, "issuedAt": "2026-01-01T00:00:00Z",
            "ytDlp": asset("yt-dlp-42.zip", &["yt-dlp.exe"]),
            "ffmpeg": asset("ffmpeg-42.zip", &["bin/ffmpeg.exe", "bin/ffprobe.exe"]),
        });
        let body = manifest.to_string();
        let signature = sign(&body);
        assert!(verify(&public, &body, &signature, 42).is_ok());
        assert!(verify(&public, &body, &signature, 43).is_err());
        assert!(verify(&public, &format!("{body} "), &signature, 42).is_err());
        for (field, invalid) in [
            ("url", json!("https://example.org/tool.zip")),
            ("url", json!("http://github.com/tool.zip")),
            ("maximum", json!(151 * MIB)),
            ("executables", json!(["../ffmpeg.exe", "bin/ffprobe.exe"])),
        ] {
            let mut changed = manifest.clone();
            changed["ffmpeg"][field] = invalid;
            let body = changed.to_string();
            assert!(verify(&public, &body, &sign(&body), 42).is_err());
        }
    }
}
