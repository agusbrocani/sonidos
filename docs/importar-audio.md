# Importar audio

## Uso

1. Abrí **Importar audio** en la barra lateral, encima de **Papelera**, y pegá el enlace de un video de YouTube, un Short o una canción de YouTube Music.
2. Revisá la ruta de destino. El popup propone la categoría actual, o la raíz desde **Todos los sonidos**.
3. Elegí **Importar**. El enlace y el destino quedan en modo de solo lectura. Podés cerrar el panel con **Seguir en segundo plano** desde **Obteniendo información…** y usar **Importar audio** para poner otro enlace en espera. El progreso aparece en la barra lateral. **Descargando audio…** aparece cuando empiezan a llegar datos, junto con el porcentaje, los megabytes recibidos y la velocidad de los últimos dos segundos. La preparación de herramientas muestra el mismo detalle mientras las descarga. **Ver descarga** abre el panel y permite cancelar la importación activa.
4. Sonidos agrega el MP3 a la biblioteca y muestra un aviso verde en la barra lateral durante seis segundos. La reproducción sigue en el estado en el que estaba. Si la descarga falla, el aviso rojo dura seis segundos y permite volver a intentar. Ambos avisos se pueden cerrar antes.

La preparación inicial necesita conexión y usa unos 137 MiB en herramientas verificadas. Las herramientas quedan en el directorio local de Sonidos. La reproducción local funciona aunque la preparación o la importación fallen. Los parámetros de recomendación y listas se descartan cuando un enlace individual identifica un video. Las listas independientes, los álbumes, canales, perfiles, directos y retransmisiones se rechazan. Usá la función con contenido cuya descarga esté autorizada. [Condiciones de YouTube](https://www.youtube.com/t/terms)

## Descarga y conversión

- **YouTube** se consulta con yt-dlp en modo de metadatos. Solo se aceptan formatos directos HTTPS de audio AAC en M4A u Opus en WebM, en el CDN de YouTube. Los enlaces de Shorts y YouTube Music se normalizan a la URL del video individual.
- **FFmpeg** convierte el audio a MP3 estéreo de 192 kb/s. FFprobe comprueba que haya una única pista MP3 con la duración esperada, FFmpeg decodifica el resultado completo y el lector de la biblioteca prueba su compatibilidad con Sonidos. Después de guardar, Sonidos actualiza la biblioteca.

## Dependencias y actualizaciones

| Herramienta | Origen y versión | Distribución |
| --- | --- | --- |
| yt-dlp | `2026.12.12`, ZIP oficial x64 con ejecutable y runtime | La aplicación verifica el SHA-256 y extrae la versión oficial en el directorio de trabajo. El paquete incluye componentes con avisos propios. [Release y hashes](https://github.com/yt-dlp/yt-dlp/releases/expanded_assets/2026.12.12) · [Avisos de yt-dlp](https://github.com/yt-dlp/yt-dlp/blob/2026.12.12/THIRD_PARTY_LICENSES.txt) |
| FFmpeg y FFprobe | `9.1`, build Essentials x64 de Gyan | La aplicación descarga y verifica el ZIP. Solo lee las dos entradas conocidas. El ZIP conserva la licencia GPL de esa compilación. [Binarios y hashes](https://github.com/GyanD/codexffmpeg/releases/expanded_assets/9.1) · [Configuración de Gyan](https://www.gyan.dev/ffmpeg/builds/) · [Código de FFmpeg 9.1](https://github.com/FFmpeg/FFmpeg/tree/n9.1) |
| `curl.exe`, `tar.exe` | Componentes de Windows 10 22H2 y 11 | Sonidos usa los ejecutables del directorio del sistema. Sus actualizaciones llegan con Windows. |
| `url`, `sha2`, `base64` | Versiones fijadas en `Cargo.lock` | Se declaran como dependencias directas para analizar URLs, verificar SHA-256 y formar el encabezado del proxy local. |

El instalador conserva su funcionamiento offline. Para actualizar los descargables, revisá los avisos del proveedor, actualizá las URLs, nombres, límites y SHA-256 en `tools.rs`, y ejecutá las pruebas de preparación y conversión con la versión nueva. Revisá las licencias y la fuente correspondiente si se cambia el método de distribución. [Avisos de seguridad de yt-dlp](https://github.com/yt-dlp/yt-dlp/security/advisories) · [Seguridad de FFmpeg](https://ffmpeg.org/security.html)

## Controles y límites

### Manifiesto firmado de herramientas

El flujo de actualización acepta `tools-manifest.json` y `tools-manifest.json.minisig` de la release `tools-manifest` cuando se incorpora la clave pública de Sonidos en `manifest.rs`. La verificación usa Minisign. Cada manifiesto lleva `serial`, `issuedAt`, `ytDlp` y `ffmpeg`. Cada herramienta define `url` HTTPS, `sha256` hexadecimal, `maximum` en bytes, `file` y las rutas ZIP `executables`. yt-dlp define `yt-dlp.exe` y FFmpeg define `ffmpeg.exe` y `ffprobe.exe` en ese orden. Sonidos guarda el número aceptado y rechaza versiones con un número anterior. La consulta automática ocurre en segundo plano y los paquetes fijados sirven de respaldo.

El dueño puede generar su par localmente con `minisign -G`, incorporar a Sonidos la clave pública y firmar el JSON con `minisign -Sm tools-manifest.json`. La release recibe el JSON y su firma. La clave privada se conserva en el sistema de firma del dueño.

- React y Rust analizan el enlace. Rust reconstruye la URL a partir del identificador. Los procesos reciben rutas y argumentos explícitos. Windows los coloca en Job Objects antes de arrancar, con límite de memoria, cantidad de procesos y terminación en cancelación o salida. El proceso trabaja con permisos del usuario y con un entorno reducido.
- Las consultas y descargas HTTPS usan un proxy efímero en `127.0.0.1`. Las consultas de metadatos se limitan a los dominios de YouTube admitidos y las descargas de audio a su CDN. El proxy conecta usando la dirección pública que validó. TLS sigue a cargo de la herramienta. Se descartan credenciales y configuraciones externas. FFmpeg recibe archivos locales, con formatos y protocolos acotados.
- La implementación de aislamiento prepara un AppContainer sin capacidades para FFmpeg, FFprobe y tar, y usa integridad baja para yt-dlp y curl. La integridad baja bloquea escrituras a archivos y registros de integridad media. Los procesos de integridad baja conservan acceso de lectura y de red y pueden escribir en ubicaciones de integridad baja como `LocalLow`. La constante del importador mantiene el aislamiento desactivado hasta validar una descarga y conversión completas con herramientas reales. Si la preparación de Windows falla al habilitarlo, se conserva el flujo anterior y se registra el error. Un proceso iniciado en el aislamiento conserva esas restricciones durante toda su ejecución.
- En la v0.6.1 pasaron las pruebas de permisos de ambos mecanismos y la conversión de audio sintético con aislamiento obligatorio. La prueba pública todavía no completó la etapa de metadatos con el aislamiento activado. El instalador conserva desactivado el aislamiento experimental.
- Una importación simultánea, 30 minutos de audio, 80 MiB de entrada, 50 MiB de salida y ocho minutos para el audio. En el primer uso se suman hasta 15 minutos por cada paquete de herramientas, para que alcance una conexión lenta, y la descarga también se cancela si pasan 35 segundos sin recibir datos. La descarga del audio puede tardar hasta cuatro minutos en total y se cancela si pasan 35 segundos sin recibir datos. El CDN de YouTube entrega una sola petición por el archivo completo a la velocidad de reproducción, unos 32 KB/s, así que antes solo se alcanzaban unos pocos megabytes dentro de ese plazo. Sonidos pide el audio en partes consecutivas de hasta 10 MiB, que llegan a la velocidad de la conexión, y comprueba que el total coincida con el tamaño informado. Si la conexión se corta o el servidor rechaza una parte (HTTP 401 o 403), Sonidos repite esa parte hasta dos veces. Se requiere espacio libre previo. Las herramientas tienen límites de salida y la red tiene presupuesto de transferencia. Los errores indican la etapa que falló y permiten reintentar desde el aviso.
- La carpeta debe existir dentro de la biblioteca. Sonidos abre los componentes con modos de uso compartido que impiden renombrarlos o sustituirlos durante el guardado, comprueba su identidad y rechaza los puntos de reanálisis. El MP3 verificado se publica sin reemplazar archivos. El archivo intermedio usa una extensión `.tmp`. Al iniciar Sonidos o volver a importar, el módulo usa su registro para limpiar archivos temporales después de un cierre inesperado con la misma biblioteca.
- La protección antimalware depende de la configuración local de Windows. La validación multimedia se ejecuta en el equipo. Los mensajes del importador muestran el estado y el error de fase, sin incluir respuestas de las herramientas ni URLs firmadas.
- La versión fijada de FFmpeg tiene avisos publicados para componentes fuera del flujo de conversión, como el filtro `drawgraph`. Los demultiplexores y decodificadores habilitados siguen procesando datos externos. Revisá los avisos al actualizar y mantené acotados los formatos de entrada. [CVE-2026-151019](https://nvd.nist.gov/vuln/detail/CVE-2026-151019)

Un enlace bien formado puede quedar sin un formato directo disponible, por ejemplo por restricciones de YouTube, fallas de red o cambios en el servicio. El módulo deja deshabilitados los componentes remotos, los runtimes externos de JavaScript y el uso de cookies o cuentas. El audio se convierte localmente.

## Verificaciones

```powershell
npm run check
npm test
npm run build
cargo fmt --manifest-path src-tauri/Cargo.toml --all -- --check
npm.cmd run lint:rust -- --all-targets -- -D warnings
npm run test:rust
```

Las pruebas normales usan datos locales. La prueba de preparación oficial y la prueba de conversión con FFmpeg se ejecutan por separado. Para la segunda, `SONIDOS_IMPORT_TEST_TOOLS` debe apuntar a una carpeta que contenga los dos descargables verificados con los nombres de `tools.rs`.

```powershell
npm.cmd run test:rust -- --offline provisions_verified_tools_from_github -- --ignored
npm.cmd run test:rust -- --offline converts_and_registers_synthetic_audio_with_real_tools -- --ignored
```

La prueba opcional `resolves_public_link_metadata` toma un enlace de YouTube de `SONIDOS_IMPORT_TEST_URL`. Con `SONIDOS_IMPORT_TEST_CDN_HEAD=1` también consulta las cabeceras HTTPS del archivo asociado. Con `SONIDOS_IMPORT_TEST_YOUTUBE_DOWNLOAD=1` descarga y valida el audio. Con la descarga por partes, «HERO», de Blender Foundation, terminó en unos 10 segundos y «Big Buck Bunny», que antes alcanzaba el límite de cuatro minutos, en unos 13 segundos. [HERO en YouTube](https://www.youtube.com/watch?v=pKmSdY56VtY) · [Big Buck Bunny en YouTube](https://www.youtube.com/watch?v=YE7VzlLtp-4)

En esta revisión, en Windows 10 22H2, pasaron la descarga y conversión desde YouTube con «CHARGE», «HERO» y «Big Buck Bunny», y la prueba de guardado y registro en biblioteca con audio sintético. El error HTTP que había devuelto «HERO» no se repitió. Durante las pruebas, el CDN rechazó en forma ocasional alguna parte con HTTP 403, y el reintento de esa parte lo resuelve. La verificación en Windows 11 queda pendiente. [CHARGE en YouTube](https://www.youtube.com/watch?v=UXqq0ZvbOnk)

## Archivos del cambio

- Interfaz y validación en `src/App.tsx`, `src/components/ImportAudio.tsx`, `src/components/Icon.tsx`, `src/styles/app.css`, `src/importUrl.ts`, `src/importProgress.ts`, `src/byteSize.ts` y `src/api/tauri.ts`.
- Servicio, consulta de YouTube, procesos, red y almacenamiento en `src-tauri/src/import_audio/{mod,provider,process,network,storage,tools}.rs`. Registro de comandos y exclusión del directorio privado en `src-tauri/src/{lib,commands,library}.rs`.
- Dependencias en `src-tauri/Cargo.toml` y `src-tauri/Cargo.lock`. Pruebas del frontend en `tests/importUrl.test.ts` y `tests/ImportAudio.test.tsx`. Las pruebas de Rust están dentro del módulo.
- Uso y distribución en `README.md`, `THIRD_PARTY_NOTICES.md` y `docs/importar-audio.md`.
