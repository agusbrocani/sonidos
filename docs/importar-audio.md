# Importar audio

## Uso

1. Abrí **Importar audio** en la cabecera de la biblioteca y pegá el enlace de un video, Short, canción de YouTube Music o pista individual de Spotify.
2. Revisá la ruta de destino. El popup propone la categoría actual, o la raíz desde **Todos los sonidos**.
3. Elegí **Importar**. Para usar el reproductor durante la operación, elegí **Seguir en segundo plano**. El botón de la cabecera vuelve a abrir el progreso. Para detener el trabajo, elegí **Cancelar** y confirmá **Cancelar importación** en el popup.
4. Al terminar, Sonidos incorpora el MP3 a la biblioteca y lo reproduce por la salida de audio configurada.

La preparación inicial necesita conexión. YouTube usa unos 137 MiB en herramientas verificadas y Spotify solo requiere el paquete de FFmpeg. Las herramientas quedan en el directorio local de Sonidos. La reproducción local funciona aunque la preparación o la importación fallen. Los parámetros de recomendación y listas se descartan cuando un enlace individual identifica un video. Las listas independientes, los álbumes, canales, perfiles, directos y retransmisiones se rechazan. Usá la función con contenido cuya descarga esté autorizada. [Condiciones de YouTube](https://www.youtube.com/t/terms)

## Proveedores y conversión

- **YouTube** se consulta con yt-dlp en modo de metadatos. Solo se aceptan formatos directos HTTPS de audio AAC en M4A u Opus en WebM, en el CDN de YouTube. Los enlaces de Shorts y YouTube Music se normalizan a la URL del video individual.
- **Spotify** se usa para identificar la pista mediante su ficha pública embebida. Sonidos busca una coincidencia única en la API pública de Audius. Exige un título y créditos coincidentes, un artista publicado con perfil verificado y una diferencia máxima de dos segundos. Vuelve a comprobar la identidad y el permiso de descarga en la ficha de Audius antes de solicitar el archivo completo. Si la pista queda fuera del catálogo compatible, tiene acceso restringido o hay varias coincidencias, Sonidos muestra un error. La coincidencia depende de los metadatos de ambos catálogos. [Spotify Embeds](https://developer.spotify.com/documentation/embeds/tutorials/using-the-oembed-api) · [API pública de Audius](https://docs.audius.co/api/) · [Controles de descarga de Audius](https://help.audius.co/product/editing-your-release)
- **FFmpeg** convierte el audio a MP3 estéreo de 192 kb/s. Para Audius se admiten MP3, FLAC, WAV y M4A compatibles. FFprobe comprueba que haya una única pista MP3 con la duración esperada, FFmpeg decodifica el resultado completo y el lector de la biblioteca prueba su compatibilidad con Sonidos. Después de guardar, Sonidos escanea la biblioteca y envía al reproductor el identificador del archivo guardado.

## Dependencias y actualizaciones

| Herramienta | Origen y versión | Distribución |
| --- | --- | --- |
| yt-dlp | `2026.12.12`, ZIP oficial x64 con ejecutable y runtime | La aplicación verifica el SHA-256 y extrae la versión oficial en el directorio de trabajo. El paquete incluye componentes con avisos propios. [Release y hashes](https://github.com/yt-dlp/yt-dlp/releases/expanded_assets/2026.12.12) · [Avisos de yt-dlp](https://github.com/yt-dlp/yt-dlp/blob/2026.12.12/THIRD_PARTY_LICENSES.txt) |
| FFmpeg y FFprobe | `9.1`, build Essentials x64 de Gyan | La aplicación descarga y verifica el ZIP. Solo lee las dos entradas conocidas. El ZIP conserva la licencia GPL de esa compilación. [Binarios y hashes](https://github.com/GyanD/codexffmpeg/releases/expanded_assets/9.1) · [Configuración de Gyan](https://www.gyan.dev/ffmpeg/builds/) · [Código de FFmpeg 9.1](https://github.com/FFmpeg/FFmpeg/tree/n9.1) |
| `curl.exe`, `tar.exe` | Componentes de Windows 10 22H2 y 11 | Sonidos usa los ejecutables del directorio del sistema. Sus actualizaciones llegan con Windows. |
| `url`, `sha2`, `base64` | Versiones fijadas en `Cargo.lock` | Se declaran como dependencias directas para analizar URLs, verificar SHA-256 y formar el encabezado del proxy local. |

El instalador conserva su funcionamiento offline. Para actualizar los descargables, revisá los avisos del proveedor, actualizá las URLs, nombres, límites y SHA-256 en `tools.rs`, y ejecutá las pruebas de preparación y conversión con la versión nueva. Revisá las licencias y la fuente correspondiente si se cambia el método de distribución. [Avisos de seguridad de yt-dlp](https://github.com/yt-dlp/yt-dlp/security/advisories) · [Seguridad de FFmpeg](https://ffmpeg.org/security.html)

## Controles y límites

- React y Rust analizan el enlace. Rust reconstruye la URL a partir del identificador. Los procesos reciben rutas y argumentos explícitos. Windows los coloca en Job Objects antes de arrancar, con límite de memoria, cantidad de procesos y terminación en cancelación o salida. El proceso trabaja con permisos del usuario y con un entorno reducido.
- Las consultas y descargas HTTPS usan un proxy efímero en `127.0.0.1`. Las consultas de Spotify y Audius se restringen a sus dominios respectivos. Para descargar, Sonidos usa el endpoint oficial de Audius, permite los nodos exactos que publica su API para esa pista y verifica el tamaño recibido. El proxy conecta usando la dirección pública que validó. TLS sigue a cargo de la herramienta. Se descartan credenciales y configuraciones externas. FFmpeg recibe archivos locales, con formatos y protocolos acotados. Las herramientas verificadas se ejecutan como el usuario y el proxy depende de que respeten su configuración. El módulo carece de un aislamiento de red impuesto por el sistema operativo.
- Una importación simultánea, 30 minutos de audio, 80 MiB de entrada, 50 MiB de salida y ocho minutos totales. La descarga del audio puede tardar hasta cuatro minutos y se cancela si pasan 35 segundos sin recibir datos. Se requiere espacio libre previo. Las herramientas tienen límites de salida y la red tiene presupuesto de transferencia. Los errores indican la etapa que falló y permiten reintentar desde el popup.
- La carpeta debe existir dentro de la biblioteca. Sonidos abre los componentes con modos de uso compartido que impiden renombrarlos o sustituirlos durante el guardado, comprueba su identidad y rechaza los puntos de reanálisis. El MP3 verificado se publica sin reemplazar archivos. El archivo intermedio usa una extensión `.tmp`. Al iniciar Sonidos o volver a importar, el módulo usa su registro para limpiar archivos temporales después de un cierre inesperado con la misma biblioteca.
- La protección antimalware depende de la configuración local de Windows. La validación multimedia se ejecuta en el equipo. Los mensajes del importador muestran el estado y el error de fase, sin incluir respuestas de las herramientas ni URLs firmadas.
- La versión fijada de FFmpeg tiene avisos publicados para componentes fuera del flujo de conversión, como el filtro `drawgraph`. Los demultiplexores y decodificadores habilitados siguen procesando datos externos. Revisá los avisos al actualizar y mantené acotados los formatos de entrada. [CVE-2026-151019](https://nvd.nist.gov/vuln/detail/CVE-2026-151019)

Un enlace bien formado puede quedar sin un formato directo disponible, por ejemplo por restricciones del proveedor, fallas de red o cambios en el servicio. El módulo deja deshabilitados los componentes remotos, los runtimes externos de JavaScript y el uso de cookies o cuentas. Los archivos de los proveedores se procesan localmente y cada proveedor conserva sus propias condiciones de acceso.

## Verificaciones

```powershell
npm run test:import-url
cargo test --manifest-path src-tauri/Cargo.toml --locked --offline
```

Las pruebas normales usan datos locales y no descargan contenido de YouTube ni Spotify. La prueba de preparación oficial y la prueba de conversión con FFmpeg se ejecutan por separado. Para la segunda, `SONIDOS_IMPORT_TEST_TOOLS` debe apuntar a una carpeta que contenga los dos descargables verificados con los nombres de `tools.rs`.

```powershell
cargo test --manifest-path src-tauri/Cargo.toml --locked --offline provisions_verified_tools_from_github -- --ignored
cargo test --manifest-path src-tauri/Cargo.toml --locked --offline converts_and_registers_synthetic_audio_with_real_tools -- --ignored
```

La prueba opcional `resolves_public_link_metadata` toma un enlace de YouTube de `SONIDOS_IMPORT_TEST_URL`. Con `SONIDOS_IMPORT_TEST_CDN_HEAD=1` también consulta las cabeceras HTTPS del archivo asociado. Con `SONIDOS_IMPORT_TEST_YOUTUBE_DOWNLOAD=1` descarga y valida el audio. La descarga y conversión pasaron con «HERO», de Blender Foundation. «Big Buck Bunny» alcanzó el límite de cuatro minutos de transferencia en el equipo de prueba. [HERO en YouTube](https://www.youtube.com/watch?v=pKmSdY56VtY) · [Big Buck Bunny en YouTube](https://www.youtube.com/watch?v=YE7VzlLtp-4)

La prueba `imports_a_public_spotify_track_from_audius` descarga una pista con permiso público, convierte el audio y verifica que la biblioteca encuentre el MP3 en la subcarpeta elegida. Requiere `SONIDOS_IMPORT_TEST_TOOLS` y `SONIDOS_IMPORT_TEST_SPOTIFY_URL`. Con `SONIDOS_IMPORT_TEST_PLAYBACK=1` también verifica que avance el reproductor local de Windows con el volumen en cero. La prueba completa pasó con «Jaunty», de G-Space y Tsimba. [Ficha de Spotify](https://open.spotify.com/track/4UAY8ym0kXXjPk26DxvPBT) · [Publicación en Audius](https://audius.co/gspacemusic/g-space-x-tsimba-jaunty-151209)

## Archivos del cambio

- Interfaz y validación en `src/App.tsx`, `src/components/ImportAudio.tsx`, `src/components/Icon.tsx`, `src/styles/app.css`, `src/importUrl.ts` y `src/api/tauri.ts`.
- Servicio, adaptadores de proveedores, procesos, red y almacenamiento en `src-tauri/src/import_audio/{mod,provider,spotify,process,network,storage,tools}.rs`. Registro de comandos y exclusión del directorio privado en `src-tauri/src/{lib,commands,library}.rs`.
- Dependencias en `src-tauri/Cargo.toml` y `src-tauri/Cargo.lock`. Pruebas del frontend en `tests/importUrl.test.mjs`, `package.json` y `.github/workflows/checks.yml`. Las pruebas de Rust están dentro del módulo.
- Uso y distribución en `README.md`, `THIRD_PARTY_NOTICES.md` y `docs/importar-audio.md`.
