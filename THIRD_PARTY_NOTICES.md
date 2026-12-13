# Componentes de terceros

Este documento identifica componentes relevantes y cómo preparar sus avisos para una release. Las versiones completas se resuelven desde `package-lock.json` y `src-tauri/Cargo.lock`.

## VB-CABLE y servicios externos

- **VB-CABLE**, de VB-Audio (Vincent Burel), es *donationware*. El usuario puede descargarlo y apoyar al proveedor en el [sitio de VB-CABLE](https://vb-audio.com/Cable/). Sonidos obtiene el ZIP estándar del servidor oficial cuando el usuario solicita instalarlo. El repositorio y el instalador de Sonidos no incluyen el ZIP ni el controlador. Si cambia la forma de distribuirlo, revisá las condiciones para el paquete estándar, las ediciones A+B y C+D y el uso profesional. [Licencias de VB-Audio](https://vb-audio.com/Services/licensing.htm) · [Condiciones generales](https://shop.vb-audio.com/en/content/3-Terms-of-use)
- **Discord** se menciona para explicar la configuración de audio del cliente. Sonidos usa los dispositivos de Windows para esa compatibilidad. [Directrices de marca de Discord](https://discord.com/branding)
- **Microsoft Edge WebView2** es el runtime de la interfaz en Windows. El instalador usa la descarga a demanda de WebView2 cuando hace falta, según la configuración predeterminada de Tauri. [Distribución de WebView2](https://learn.microsoft.com/en-us/microsoft-edge/webview2/concepts/distribution) · [Instaladores de Tauri](https://v2.tauri.app/distribute/windows-installer/)

## Dependencias de software

Entre las dependencias directas están React y React DOM (MIT), Tauri y sus plugins (MIT o Apache-2.0), CPAL (Apache-2.0), y Symphonia (MPL-2.0). Hay dependencias transitivas con sus propios avisos, entre ellas ICU4X (Unicode-3.0) y otros paquetes MPL-2.0 en el grafo de Rust. Las herramientas de desarrollo, como Vite y Lightning CSS, también tienen sus propias licencias.

Los paquetes MPL-2.0 del grafo de compilación Windows x64 de esta versión incluyen los siguientes. Los enlaces llevan a las versiones exactas de su código fuente en crates.io.

| Paquetes | Fuente |
| --- | --- |
| Symphonia 0.6.1 | [symphonia](https://crates.io/api/v1/crates/symphonia/0.6.1/download) · [symphonia-bundle-mp3](https://crates.io/api/v1/crates/symphonia-bundle-mp3/0.6.1/download) · [symphonia-core](https://crates.io/api/v1/crates/symphonia-core/0.6.1/download) · [symphonia-metadata](https://crates.io/api/v1/crates/symphonia-metadata/0.6.1/download) |
| Procesamiento de CSS y utilidades | [cssparser 0.38.0](https://crates.io/api/v1/crates/cssparser/0.38.0/download) · [cssparser-macros 0.7.1](https://crates.io/api/v1/crates/cssparser-macros/0.7.1/download) · [dtoa-short 0.3.5](https://crates.io/api/v1/crates/dtoa-short/0.3.5/download) · [option-ext 0.2.0](https://crates.io/api/v1/crates/option-ext/0.2.0/download) · [selectors 0.41.0](https://crates.io/api/v1/crates/selectors/0.41.0/download) |

## Al publicar un instalador o ejecutable

1. Identificá las dependencias efectivamente incluidas en esa compilación, tanto en el ejecutable como en el frontend empaquetado y en el instalador. El siguiente comando lista el grafo de Rust para x64. Usá el lockfile de npm y el contenido del bundle para revisar el frontend.

   ```powershell
   cargo tree --manifest-path src-tauri/Cargo.toml --locked --target x86_64-pc-windows-msvc --format '{p} | {l}'
   ```

2. Adjuntá los textos de licencia, avisos de copyright y archivos `NOTICE` que correspondan a los componentes incluidos. Tomalos de las versiones originales de cada paquete. Publicalos junto al binario de forma accesible para sus destinatarios.
3. Para los componentes MPL-2.0 incluidos en el binario, indicá en la release dónde obtener el código fuente correspondiente bajo MPL-2.0, con las modificaciones si las hubiera. Actualizá los enlaces con cada versión. [MPL 2.0, sección 3](https://www.mozilla.org/en-US/MPL/2.0/#distribution-responsibilities) · [Preguntas frecuentes de Mozilla](https://www.mozilla.org/en-US/MPL/2.0/FAQ/)

Este documento es una referencia para preparar la publicación. Los textos y avisos completos deben acompañar la release según las licencias de sus componentes.
