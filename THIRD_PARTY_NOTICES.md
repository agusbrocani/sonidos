# Componentes de terceros

Este documento identifica los componentes de terceros que se distribuyen con Sonidos. El archivo `Sonidos_<versión>_avisos-de-terceros.zip` de cada versión reúne los textos de licencia y los avisos de esa compilación. Los archivos `package-lock.json` y `src-tauri/Cargo.lock` registran las versiones de las dependencias del proyecto.

## VB-CABLE y servicios externos

- **VB-CABLE**, de VB-Audio (Vincent Burel), es *donationware*. Sonidos incluye el ZIP estándar `VBCABLE_Driver_Pack46.zip` tal como lo publica el proveedor, con sus avisos originales. El instalador de Sonidos ofrece el controlador como opción para el chat de voz. También está disponible en **Configurar audio**, donde se puede apoyar a VB-Audio. La autorización de integración corresponde al paquete estándar y está sujeta a las condiciones de VB-Audio. Para despliegues profesionales, consultá también las condiciones de licenciamiento por volumen. [Sitio de VB-CABLE](https://vb-audio.com/Cable/) · [Licencias de VB-Audio](https://vb-audio.com/Services/licensing.htm) · [Condiciones generales](https://shop.vb-audio.com/en/content/3-Terms-of-use)
- **Discord** se menciona para explicar la configuración de audio del cliente. Sonidos usa los dispositivos de Windows para esa compatibilidad. [Directrices de marca de Discord](https://discord.com/branding)
- **Microsoft Edge WebView2** es el runtime de la interfaz en Windows. El instalador de Sonidos incluye el instalador autónomo de Microsoft y lo ejecuta si WebView2 falta en el equipo. El ZIP de avisos incluye la licencia y el `NOTICE` del SDK 1.0.3800.47, que provee el cargador enlazado a Sonidos. [Distribución de WebView2](https://learn.microsoft.com/en-us/microsoft-edge/webview2/concepts/distribution) · [SDK de Microsoft en NuGet](https://www.nuget.org/packages/Microsoft.Web.WebView2/1.0.3800.47)
- **NSIS 3.13** y **nsis-tauri-utils 0.6.1** forman parte del instalador para Windows. El archivo de avisos incluye los textos que acompañan sus paquetes. [Licencias de NSIS](https://nsis.sourceforge.io/Docs/AppendixI.html) · [Fuente de NSIS 3.13](https://sourceforge.net/projects/nsis/files/NSIS%203/3.13/) · [Fuente de nsis-tauri-utils 0.6.1](https://github.com/tauri-apps/nsis-tauri-utils/tree/nsis_tauri_utils-v0.6.1)
- **Tauri CLI 2.13.0** aporta la plantilla NSIS usada para construir el instalador. La plantilla se adapta para las opciones de mantenimiento de Sonidos y está disponible bajo MIT o Apache-2.0. [Plantilla de Tauri](https://github.com/tauri-apps/tauri/blob/tauri-cli-v2.13.0/crates/tauri-bundler/src/bundle/windows/nsis/installer.nsi)

## Dependencias de software

La función opcional **Importar audio** descarga yt-dlp, FFmpeg y FFprobe desde sus publicaciones oficiales o las compilaciones de Windows enlazadas por FFmpeg. Sonidos verifica los archivos que descarga. Las versiones, licencias, fuentes y procedimiento de actualización están en la [documentación de importación](docs/importar-audio.md).

Entre las dependencias directas están React y React DOM (MIT), Tauri y sus plugins (MIT o Apache-2.0), CPAL (Apache-2.0), Symphonia (MPL-2.0) y symphonia-opus (MPL-2.0). Hay dependencias transitivas con sus propios avisos, entre ellas ICU4X (Unicode-3.0) y otros paquetes MPL-2.0 en el grafo de Rust. Las herramientas de desarrollo, como Vite y Lightning CSS, también tienen sus propias licencias.

El motor utiliza Rubato 0.16.2 y ebur128 0.1.11 (MIT) y Crossbeam Queue 0.3.14 (MIT o Apache-2.0). La verificación del manifiesto usa minisign-verify 0.3.2 (MIT).

Los paquetes MPL-2.0 del grafo de compilación Windows x64 de esta versión incluyen los siguientes. Los enlaces llevan a las versiones exactas de su código fuente en crates.io.

| Paquetes | Fuente |
| --- | --- |
| Symphonia 0.6.1 | [symphonia](https://crates.io/api/v1/crates/symphonia/0.6.1/download) · [symphonia-bundle-mp3](https://crates.io/api/v1/crates/symphonia-bundle-mp3/0.6.1/download) · [symphonia-core](https://crates.io/api/v1/crates/symphonia-core/0.6.1/download) · [symphonia-metadata](https://crates.io/api/v1/crates/symphonia-metadata/0.6.1/download) |
| WAV, OGG Vorbis y FLAC | [symphonia-bundle-flac](https://crates.io/api/v1/crates/symphonia-bundle-flac/0.6.1/download) · [symphonia-codec-pcm](https://crates.io/api/v1/crates/symphonia-codec-pcm/0.6.1/download) · [symphonia-codec-vorbis](https://crates.io/api/v1/crates/symphonia-codec-vorbis/0.6.1/download) · [symphonia-common](https://crates.io/api/v1/crates/symphonia-common/0.6.1/download) · [symphonia-format-ogg](https://crates.io/api/v1/crates/symphonia-format-ogg/0.6.1/download) · [symphonia-format-riff](https://crates.io/api/v1/crates/symphonia-format-riff/0.6.1/download) |
| AAC, MP4, WebM y Opus | [symphonia-codec-aac](https://crates.io/api/v1/crates/symphonia-codec-aac/0.6.1/download) · [symphonia-format-isomp4](https://crates.io/api/v1/crates/symphonia-format-isomp4/0.6.1/download) · [symphonia-format-mkv](https://crates.io/api/v1/crates/symphonia-format-mkv/0.6.1/download) · [symphonia-opus 0.1.3](https://crates.io/api/v1/crates/symphonia-opus/0.1.3/download) |
| Procesamiento de CSS y utilidades | [cssparser 0.38.0](https://crates.io/api/v1/crates/cssparser/0.38.0/download) · [cssparser-macros 0.7.1](https://crates.io/api/v1/crates/cssparser-macros/0.7.1/download) · [dtoa-short 0.3.5](https://crates.io/api/v1/crates/dtoa-short/0.3.5/download) · [option-ext 0.2.0](https://crates.io/api/v1/crates/option-ext/0.2.0/download) · [selectors 0.41.0](https://crates.io/api/v1/crates/selectors/0.41.0/download) |

## Al publicar un instalador o ejecutable

1. Identificá las dependencias efectivamente incluidas en esa compilación, tanto en el ejecutable como en el frontend empaquetado y en el instalador. El siguiente comando lista el grafo de Rust para x64. Usá el lockfile de npm y el contenido del bundle para revisar el frontend.

   ```powershell
   cargo tree --manifest-path src-tauri/Cargo.toml --locked --target x86_64-pc-windows-msvc --format '{p} | {l}'
   ```

2. Adjuntá los textos de licencia, avisos de copyright y archivos `NOTICE` que correspondan a los componentes incluidos. Tomalos de las versiones originales de cada paquete. Publicalos junto al binario de forma accesible para sus destinatarios.
3. Para los componentes MPL-2.0 incluidos en el binario, indicá en la release dónde obtener el código fuente correspondiente bajo MPL-2.0, con las modificaciones si las hubiera. Actualizá los enlaces con cada versión. [MPL 2.0, sección 3](https://www.mozilla.org/en-US/MPL/2.0/#distribution-responsibilities) · [Preguntas frecuentes de Mozilla](https://www.mozilla.org/en-US/MPL/2.0/FAQ/)

La sección **Assets** de la release contiene el ZIP de avisos junto al instalador. [Versiones de Sonidos en GitHub](https://github.com/agusbrocani/sonidos/releases)
