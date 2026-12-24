# Importar audio

## Uso

1. Abrí **Importar audio** en la barra lateral, encima de **Papelera**, y pegá el enlace de un video de YouTube, un Short o una canción de YouTube Music.
2. Revisá la ruta de destino. El popup propone la categoría actual, o la raíz desde **Todos los sonidos**.
3. Elegí **Importar**. El enlace y el destino quedan en modo de solo lectura. Podés cerrar el panel con **Seguir en segundo plano** desde **Obteniendo información…** y usar **Importar audio** para poner otro enlace en espera. Cada enlace en espera arranca después de una pausa al azar de 5 a 10 segundos, con **Esperando para la próxima descarga…**, para no mandarle a YouTube muchos pedidos seguidos desde la misma conexión. La pausa también se puede cancelar. El progreso aparece en la barra lateral. **Esperando el audio de YouTube…** puede durar hasta dos minutos, mientras YouTube habilita la descarga. **Descargando audio…** aparece cuando empiezan a llegar datos, junto con el porcentaje, los megabytes recibidos y la velocidad de los últimos dos segundos. La preparación de herramientas muestra el mismo detalle mientras las descarga. **Ver descarga** abre el panel y permite cancelar la importación activa.
4. Sonidos agrega el MP3 a la biblioteca y muestra un aviso verde en la barra lateral durante seis segundos. La reproducción sigue en el estado en el que estaba. El aviso verde se puede cerrar antes. Si la descarga falla, el aviso rojo queda visible hasta que lo cierres o reintentes, así no se pierde mientras la importación sigue en segundo plano. **Reintentar** vuelve a importar el mismo enlace en la misma carpeta, en segundo plano. Si cambiaste la biblioteca o la carpeta ya no existe, abre el formulario para elegir el destino.

La preparación inicial necesita conexión y usa unos 137 MiB en herramientas verificadas. Las herramientas quedan en el directorio local de Sonidos. La reproducción local funciona aunque la preparación o la importación fallen. Los parámetros de recomendación y listas se descartan cuando un enlace individual identifica un video. Las listas independientes, los álbumes, canales y perfiles se rechazan. Un video que fue una transmisión en vivo se importa como cualquier otro cuando la transmisión terminó, también desde su enlace `/live/`. Las transmisiones que siguen en vivo, las programadas y las que YouTube todavía está procesando se rechazan con un aviso que dice cuál es el caso. Usá la función con contenido cuya descarga esté autorizada. [Condiciones de YouTube](https://www.youtube.com/t/terms)

## Descarga y conversión

- **YouTube** se consulta con yt-dlp en modo de metadatos. Solo se aceptan formatos directos HTTPS de audio AAC en M4A u Opus en WebM, en el CDN de YouTube. Si el video sólo ofrece otros protocolos, como una transmisión en curso, yt-dlp igual informa su estado para que Sonidos diga por qué lo rechaza; ese formato nunca se descarga. Los enlaces de Shorts, transmisiones terminadas y YouTube Music se normalizan a la URL del video individual.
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
- Una importación simultánea. No hay límite de duración, de tamaño ni de tiempo total: un video largo tarda más y es decisión del usuario. La importación termina cuando se completa, falla o se cancela, o cuando una etapa deja de avanzar durante 35 segundos: la descarga sin recibir datos, y la conversión y la validación sin que FFmpeg informe una posición nueva. Esa validación decodifica el MP3 completo. FFprobe solo lee el encabezado del MP3, así que conserva su plazo de 15 segundos. En el primer uso, cada paquete de herramientas tiene hasta 15 minutos, para que alcance una conexión lenta, y también se cancela si pasan 35 segundos sin recibir datos.
- YouTube habilita la descarga del audio después de los anuncios que se reproducirían antes del video. yt-dlp informa desde cuándo en `available_at`, y Sonidos espera hasta esa hora más un segundo, con un máximo de 2 minutos. Si YouTube no la informa o ya pasó, la descarga empieza enseguida. Cancelar corta la espera al instante.
- El CDN de YouTube entrega una sola petición por el archivo completo a la velocidad de reproducción, unos 32 KB/s. Sonidos pide el audio en partes consecutivas de hasta 10 MiB, que llegan a la velocidad de la conexión, y comprueba que el total coincida con el tamaño informado. Si la conexión se corta, antes o durante la respuesta, o el servidor rechaza una parte (HTTP 401 o 403), Sonidos repite esa parte con la misma dirección después de 2, 4 y 8 segundos. Si la primera parte sigue rechazada, pide una única vez una dirección nueva a yt-dlp, espera a que el audio esté disponible y vuelve a intentar. Cancelar corta también estas esperas. Los demás errores, como HTTP 404 o 429, se informan enseguida.
- Antes de descargar, Sonidos calcula el espacio necesario en cada disco y avisa cuánto falta liberar. En el directorio local de Sonidos cuenta 420 MiB para las herramientas, el tamaño del audio que informa YouTube y el MP3. Si YouTube no informa el tamaño, lo estima con 512 kb/s. En la biblioteca cuenta la copia final del MP3. Si los dos están en el mismo disco, se suman. El MP3 se estima con 192 kb/s y 10 segundos de margen sobre la duración informada, y ese también es su tamaño máximo: una fuente que dure más de lo informado se detiene antes de llenar el disco. La descarga tampoco puede superar el tamaño informado o estimado.
- Se conservan el límite de memoria de los procesos, el rechazo de las transmisiones que todavía no se pueden descargar, y las validaciones de enlaces, dominios, formatos y archivos. Los errores indican la etapa que falló y permiten reintentar desde el aviso.
- La carpeta debe existir dentro de la biblioteca. Sonidos abre los componentes con modos de uso compartido que impiden renombrarlos o sustituirlos durante el guardado, comprueba su identidad y rechaza los puntos de reanálisis. El MP3 verificado se publica sin reemplazar archivos. El archivo intermedio usa una extensión `.tmp`. Al iniciar Sonidos o volver a importar, el módulo usa su registro para limpiar archivos temporales después de un cierre inesperado con la misma biblioteca.
- La protección antimalware depende de la configuración local de Windows. La validación multimedia se ejecuta en el equipo. Los mensajes del importador muestran el estado y el error de fase, sin incluir respuestas de las herramientas ni URLs firmadas.
- La versión fijada de FFmpeg tiene avisos publicados para componentes fuera del flujo de conversión, como el filtro `drawgraph`. Los demultiplexores y decodificadores habilitados siguen procesando datos externos. Revisá los avisos al actualizar y mantené acotados los formatos de entrada. [CVE-2026-151019](https://nvd.nist.gov/vuln/detail/CVE-2026-151019)

Un enlace bien formado puede quedar sin un formato directo disponible, por ejemplo por restricciones de YouTube, fallas de red o cambios en el servicio. Si YouTube pide confirmar que no sos un bot, bloqueó por un tiempo las consultas desde esa conexión. Sonidos lo reconoce al leer el comienzo de la salida de errores de yt-dlp, avisa «YouTube bloqueó por un tiempo las descargas desde esta conexión. Probá de nuevo en unas horas.» y no reintenta solo ni pide otra dirección. La fila se detiene y conserva ese enlace y los que estaban en espera: **Reanudar** la retoma más tarde, **Descartar** la vacía, e importar otro enlace también la retoma. El módulo deja deshabilitados los componentes remotos, los runtimes externos de JavaScript y el uso de cookies o cuentas. El audio se convierte localmente.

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
npm.cmd run test:rust -- --offline converts_audio_longer_than_two_hours_with_real_tools -- --ignored
```

`converts_audio_longer_than_two_hours_with_real_tools` convierte y valida un audio sintético de 2 h 1 min. `cancels_the_download_and_the_conversion_of_a_long_video` usa además `SONIDOS_IMPORT_TEST_URL`: cancela la descarga y la conversión dos segundos después de empezar, y comprueba que terminen enseguida y que no queden archivos abiertos.

La prueba opcional `resolves_public_link_metadata` toma un enlace de YouTube de `SONIDOS_IMPORT_TEST_URL`. Con `SONIDOS_IMPORT_TEST_CDN_HEAD=1` también consulta las cabeceras HTTPS del archivo asociado. Con `SONIDOS_IMPORT_TEST_YOUTUBE_DOWNLOAD=1` descarga y valida el audio, y con `SONIDOS_IMPORT_TEST_LIBRARY` lo guarda en esa carpeta como una importación. Con la descarga por partes, «HERO», de Blender Foundation, terminó en unos 10 segundos y «Big Buck Bunny», que antes alcanzaba el límite de cuatro minutos, en unos 13 segundos. [HERO en YouTube](https://www.youtube.com/watch?v=pKmSdY56VtY) · [Big Buck Bunny en YouTube](https://www.youtube.com/watch?v=YE7VzlLtp-4)

En esta revisión, en Windows 10 22H2, pasaron la descarga y conversión desde YouTube con «CHARGE», «HERO» y «Big Buck Bunny», y la prueba de guardado y registro en biblioteca con audio sintético. El error HTTP que había devuelto «HERO» no se repitió. Durante las pruebas, el CDN rechazó en forma ocasional alguna parte con HTTP 403, y el reintento de esa parte lo resuelve. La verificación en Windows 11 queda pendiente. [CHARGE en YouTube](https://www.youtube.com/watch?v=UXqq0ZvbOnk)

En la v0.6.5, en Windows 10 22H2, se importaron tres videos con licencia Creative Commons Attribution: un Short de 14 segundos, una clase de 48 minutos de «Missing Semester» y un audiolibro de LibriVox de 3 h 8 min. El audio del de 3 h 8 min pesa 183 MB: se descargó en unos 9 segundos, se convirtió en 55 y se validó en 7. En un equipo el doble de lento, la conversión habría superado el plazo fijo anterior de 90 segundos. Con el MP3 resultante, el motor de audio empezó a sonar en 7 ms y saltó a 3:08:00 en 53 ms. El audio sintético de 2 h 1 min se convirtió en 32 segundos y se validó en 4. En algunas importaciones, el CDN rechazó con HTTP 403 la primera parte también en los reintentos. Volver a importar lo resolvió, porque YouTube entrega otra dirección. [Short](https://www.youtube.com/shorts/ZVDLXLfAVxs) · [Missing Semester](https://www.youtube.com/watch?v=Z56Jmr9Z34Q) · [Audiolibro](https://www.youtube.com/watch?v=4Yt9IonwXVE)

## Archivos del cambio

- Interfaz y validación en `src/App.tsx`, `src/components/ImportAudio.tsx`, `src/components/Icon.tsx`, `src/styles/app.css`, `src/importUrl.ts`, `src/importProgress.ts`, `src/byteSize.ts` y `src/api/tauri.ts`.
- Servicio, consulta de YouTube, procesos, red y almacenamiento en `src-tauri/src/import_audio/{mod,provider,process,network,storage,tools}.rs`. Registro de comandos y exclusión del directorio privado en `src-tauri/src/{lib,commands,library}.rs`.
- Dependencias en `src-tauri/Cargo.toml` y `src-tauri/Cargo.lock`. Pruebas del frontend en `tests/importUrl.test.ts` y `tests/ImportAudio.test.tsx`. Las pruebas de Rust están dentro del módulo.
- Uso y distribución en `README.md`, `THIRD_PARTY_NOTICES.md` y `docs/importar-audio.md`.
