# Sonidos

Sonidos es un soundboard de escritorio para Windows 10 y 11. Elegí una carpeta con tus MP3 y la app refleja sus subcarpetas como categorías. Podés buscar sonidos, asignarles atajos globales y reproducir un archivo a la vez. La biblioteca se actualiza cuando cambiás archivos desde el Explorador.

Funciona como reproductor local sin controlador adicional. Para compartir un MP3 en un chat de voz, Sonidos mezcla el sonido con tu micrófono y manda la mezcla a VB-CABLE. Discord recibe esa mezcla como entrada de audio. Sonidos es un proyecto independiente de Discord y VB-Audio.

## Instalar en Windows

Descargá `Sonidos_*_x64-setup.exe` de la sección **Assets** y ejecutalo en Windows 10 22H2 o Windows 11 de 64 bits. Incluye WebView2 y lo instala si falta en el equipo. La instalación puede hacerse sin conexión. El instalador no tiene firma digital, así que Windows puede mostrar una advertencia de Microsoft Defender SmartScreen. Antes de elegir **Más información** y **Ejecutar de todos modos**, comprobá con `Get-FileHash` en PowerShell que su SHA-256 coincida con el archivo `.sha256` de la misma publicación. [Última versión de Sonidos en GitHub](https://github.com/agusbrocani/sonidos/releases/latest)

Si querés compartir sonidos en un chat de voz, elegí instalar **VB-CABLE** cuando el instalador lo ofrezca. El paquete ya está incluido. Aceptá el permiso de administrador, pulsá **Install Driver** y reiniciá Windows al terminar. También podés instalarlo después desde **Configurar audio** en Sonidos. VB-CABLE es donationware de VB-Audio. [Sitio oficial de VB-CABLE](https://vb-audio.com/Cable/)

### Actualizar, reinstalar o desinstalar

Si Sonidos ya está instalado, cerralo y ejecutá el instalador de Windows. Elegí la operación que necesites.

- **Actualizar Sonidos** instala la nueva versión, limpia cachés regenerables y quita herramientas de importación obsoletas. Conserva tus atajos, preferencias, personalización, biblioteca y papelera. La opción se habilita cuando el instalador es más nuevo que la app instalada.
- **Reinstalar Sonidos** reemplaza la aplicación y limpia sus cachés y temporales. Conserva los atajos, las preferencias, la biblioteca y el contenido de la papelera de Sonidos.
- **Desinstalar Sonidos** elimina la aplicación, sus atajos y preferencias, los archivos temporales y todo el contenido de la papelera de Sonidos. Se conservan los MP3 y las categorías que estén en tu biblioteca. También podés desinstalar desde **Aplicaciones instaladas** de Windows.

## Primer uso

1. Abrí Sonidos, elegí la carpeta de tu biblioteca y reproducí un MP3. Si querés usar otros auriculares o parlantes, elegilos en **Configurar audio** y guardá la salida local.
2. Si querés compartir en un chat y Windows todavía no detecta VB-CABLE, abrí **Configurar audio** y elegí **Instalar VB-CABLE**. Sonidos verifica el SHA-256 del ZIP incluido, la firma del instalador y la huella del certificado de VB-Audio antes de abrirlo.
3. En Discord, dejá **Micrófono** en **Predeterminado de Windows**. Podés dejar también **Altavoces** en **Predeterminado de Windows** o elegir tus auriculares. Sonidos sólo cambia la entrada predeterminada de Windows.
4. En Sonidos, seleccioná **Todos**. Con el VB-CABLE estándar, la app detecta **CABLE Input**, abre el micrófono que tenías como predeterminado de Windows y pone temporalmente **CABLE Output** como entrada predeterminada. Si **CABLE Output** ya era la entrada predeterminada, usa el micrófono que tenías antes del cable. Podés revisar o cambiar el micrófono elegido en **Configurar audio**, en **Tu micrófono**.

Si ya tenés el chat configurado, Sonidos intenta reabrirlo al iniciar. La entrada de Windows es compartida, así que el cambio también puede afectar a otras apps que usan el micrófono predeterminado. Al cerrar con la **X**, elegir **Salir** en la bandeja o pulsar **Usar solo salida local** en la configuración, Sonidos intenta restaurar la entrada anterior si sigue apuntando al cable. Minimizar la ventana mantiene la ruta activa. Tras un cierre inesperado, el guardián descrito más abajo restaura la entrada y, si no pudiera hacerlo, Sonidos la recupera en el siguiente inicio. Si necesitás recuperar el micrófono de inmediato, elegí **Restaurar micrófono de Windows** desde el ícono de la bandeja o seleccioná tu entrada habitual en **Configuración de Windows → Sistema → Sonido**.

**Cable activo** indica que Sonidos abrió la ruta local de mezcla. Probá con otro participante para confirmar que Discord la recibe. Si la voz llega pero el MP3 se recorta, probá ajustar la sensibilidad o la supresión de ruido en el chat. La compatibilidad depende del cliente de voz y los dispositivos. La selección automática de la entrada corresponde al VB-CABLE estándar.

En **Configurar audio**, desactivá **Cambiar automáticamente el micrófono predeterminado de Windows** si preferís elegir **CABLE Output** como micrófono directamente en Discord. Sonidos restaura la entrada anterior al aplicar esa opción. También podés elegir **Restaurar micrófono de Windows** desde el ícono de Sonidos en la bandeja para volver a la salida local.

Un proceso sin ventana espera el cierre de Sonidos cuando la app administra el micrófono predeterminado de Windows. Si el proceso principal termina antes de restaurar la entrada, el guardián usa la información guardada para recuperar el micrófono de esa sesión. Los cambios manuales de entrada que hagas en Windows se respetan.

## Modos de reproducción

| Modo | Lo que escuchás | Lo que se envía al chat si está activo |
| --- | --- | --- |
| **Solo yo** | MP3 | Sólo tu voz |
| **Solo los demás** | Sin escucha local del MP3 | Voz + MP3 |
| **Todos** | MP3 | Voz + MP3 |

Podés cambiar de modo mientras hablás. El cambio no vuelve a seleccionar la entrada de Windows, así que Discord no reabre el micrófono, y si cambiaste la entrada a mano se respeta. Si hay un sonido sonando, el volumen pasa al nuevo modo de forma gradual, sin chasquidos. Al pasar a **Todos**, la escucha local se demora 160 ms para que el chat reciba el sonido primero, y ese retraso entra con un fundido breve. Al salir de **Todos**, el retraso se mantiene hasta el sonido siguiente para no saltear audio.

Los volúmenes **Yo** y **Otros** ajustan el MP3 por separado. Activá **Vincular volúmenes** para igualarlos y mover ambos con cualquiera de las barras. La voz del micrófono queda fuera de la escucha local y sigue pasando al chat al pausar o detener el MP3. Para desconectar el chat por completo, elegí **Usar solo salida local** en **Configurar audio**.

## Biblioteca y reproducción

- Un clic selecciona un sonido y un doble clic lo reproduce. El botón de la fila también permite pausarlo y reanudarlo.
- Arrastrá la barra de progreso con el botón principal para saltar a otra parte del sonido: el salto ocurre al soltarla. Si mientras arrastrás empieza otro sonido, ese arrastre se descarta y no salta. Con la barra enfocada, cada flecha del teclado salta enseguida. Si el sonido está en pausa, sigue en pausa en la nueva posición.
- El buscador no distingue mayúsculas ni tildes: «cancion» encuentra «Canción». La ñ sigue siendo distinta de la n.
- Hacé clic en **Nombre**, **Categoría** o **Duración** para alternar entre orden ascendente, descendente y el orden original del directorio. Para limpiar el filtro, hacé clic en **×** o presioná **Esc** con el foco en el buscador.
- En **Preferencias → Columnas de la biblioteca** podés activar **Añadido a la lista** y **Reproducciones**. Las dos columnas empiezan ocultas y admiten el mismo ordenamiento que las demás. Para los MP3 existentes, la fecha corresponde al primer escaneo después de actualizar y el conteo empieza en cero. Sonidos suma una reproducción cada vez que inicia el sonido.
- En el orden del directorio, Sonidos sigue el orden de la carpeta abierta en el Explorador de Windows y lo actualiza cuando cambiás **Ordenar por**. Antes de detectar esa vista, muestra los archivos en su orden de lectura. Si cerrás el Explorador, conserva el último orden que detectó durante la sesión.
- Para intercambiar dos columnas, arrastrá un encabezado y soltalo sobre el otro. También podés usar las flechas del teclado cuando el encabezado tenga el foco. Arrastrá el separador entre dos encabezados para ajustar sus anchos o usá las flechas con el foco en el separador. **Restablecer vista de sonidos** recupera las columnas originales y limpia la búsqueda y el ordenamiento. La categoría seleccionada se conserva.
- Cerrá un aviso de la biblioteca con su botón **×**. Las rutas de los avisos usan `/` como separador.
- **Continuar** recorre los sonidos visibles y vuelve a empezar al terminar la lista. **Reproducción aleatoria** mezcla esa lista y prepara una nueva mezcla luego de cada vuelta. Elegí **Solo este** para detener la reproducción al terminar el sonido actual.
- El botón **Bucle de este tema** es el icono de dos flechas junto a **Reproducción aleatoria**. Al activarlo, el sonido actual se repite hasta que desactives el bucle o detengas la reproducción. Al desactivar el bucle, vuelve a aplicarse el modo de reproducción que habías elegido. El bucle empieza desactivado al abrir Sonidos.
- Para asignar un atajo, elegí **Asignar** en la fila o **Atajo** en el menú de los tres puntos. Presioná la combinación y guardala. **Esc** cancela.

Podés cambiar entre modo claro y oscuro desde la cabecera. El cambio de tema tiene una transición breve y respeta la preferencia de movimiento reducido. Sonidos recuerda el tema y la disposición de las columnas.

En **Preferencias → Atajos del reproductor**, usá **Asignar** o **Editar**, presioná la combinación y guardala. Con **Atajos globales** activos, las combinaciones funcionan aunque la ventana esté minimizada. Si otra aplicación ya usa una, Sonidos te avisa cuál es y las demás siguen funcionando. En **Preferencias → Inicio**, activá **Iniciar minimizada** para que la app se abra así la próxima vez.

La app permite renombrar y mover sonidos dentro de la biblioteca. **Enviar a papelera** mueve los archivos al área privada de Sonidos. Si la biblioteca está en otro disco, Sonidos los copia con su fecha de modificación, comprueba la copia y recién entonces borra el original; si algo falla, el original queda entero. Lo mismo pasa al restaurar. Funciona también en discos exFAT y con archivos de sólo lectura, que conservan ese atributo. Si enviás a la papelera el sonido que está sonando, Sonidos lo detiene antes. Si no se puede mover, el aviso dice la causa, por ejemplo que otro programa tiene abierto el archivo o que falta espacio en el disco. Podés restaurarlos si la ubicación original está libre. Si mientras tanto asignaste uno de sus atajos a otro sonido o acción, el atajo queda con su nuevo dueño y Sonidos te avisa. **Vaciar** los envía a la Papelera de reciclaje de Windows. La configuración guarda rutas, atajos y preferencias de audio en el directorio de datos local de la app. Cada guardado deja la versión anterior en `sonidos.json.bak`. Si un cambio de configuración no se puede guardar, Sonidos lo deshace, también en el audio, y te muestra el error. Si `sonidos.json` falta o está dañado, Sonidos recupera esa copia, te avisa y conserva el archivo dañado como `sonidos.json.dañado` sin pisar la copia sana. Sonidos trabaja con tus archivos en el equipo y no trae una biblioteca de sonidos.

El contador de **sonidos detectados** incluye los MP3 y, si activás **Incluir WAV, OGG y FLAC** en Preferencias, también esos archivos. Los OGG pueden tener audio Vorbis u Opus, como las notas de voz de WhatsApp, también las que terminan sin la marca de fin de la última página. Un WAV cortado se reproduce hasta donde tiene audio. Sonidos reconoce el contenido real de cada archivo, así que también reproduce un AAC, M4A o WebM guardado con extensión `.mp3`. Si un archivo no se puede leer, el aviso aparece una sola vez y vuelve a evaluarse cuando el archivo cambia. Mientras tanto se conservan su atajo, su recorte y su conteo. Si un sonido sale de la biblioteca, por ejemplo porque lo movés o lo borrás desde el Explorador, Sonidos guarda su atajo, su recorte y su conteo durante 30 días. Si vuelve a la misma ruta, o aparece en otra con el mismo tamaño y fecha de modificación, los recupera. Mientras falta, su atajo queda libre: si al volver ya lo usa otro sonido o acción, queda con ese dueño y Sonidos te avisa. Con la opción activada, el orden del directorio también sigue el **Ordenar por** del Explorador para los archivos de esos formatos, incluido **Tipo**. La importación de YouTube sigue generando MP3. Para enviar una carpeta a la papelera de Sonidos, mové fuera de ella los enlaces y los archivos de formatos desactivados. Si Windows tiene la carpeta bloqueada, salí de ella en el Explorador, cerrá los archivos en uso y volvé a intentar.

En Preferencias podés activar **Normalizar volumen** para que Sonidos analice los sonidos en segundo plano y ajuste la reproducción hacia −16 LUFS. El refuerzo máximo es de 12 dB y el análisis también limita la ganancia para mantener el pico verdadero medido en −1 dBTP o menos. Sonidos vuelve a analizar los archivos cuyo registro anterior carece de una medición de pico. Si otro programa tiene un archivo en uso, o se está moviendo, lo vuelve a intentar en la siguiente revisión. Un archivo que no se puede leer como audio se reproduce sin ajuste y no se vuelve a analizar hasta que cambie.

Cuando el archivo multicanal declara la posición de los parlantes, Sonidos combina los canales frontales, centrales y envolventes en estéreo. Los diálogos del centro se reproducen por ambos lados y los canales dedicados al subwoofer se omiten. Con **Recortar reproducción**, en el menú de cada sonido, podés elegir el tramo que querés escuchar. El recorte se guarda en la biblioteca y conserva el archivo original.

### Importar audio

Abrí **Importar audio** en la barra lateral, pegá el enlace de un video de YouTube, un Short o una canción de YouTube Music y elegí **Importar**. Si el enlace viene de una lista o de la radio, Sonidos descarga el video individual. También podés importar una transmisión en vivo que ya terminó. Si sigue en vivo, está programada o YouTube todavía la procesa, Sonidos te avisa cuál es el caso. Podés cambiar el destino antes de iniciar la descarga. Con **Seguir en segundo plano** podés cerrar el panel y poner otro enlace en espera. Cada enlace en espera arranca después de una pausa de 5 a 10 segundos. El progreso y los avisos aparecen encima de **Importar audio** en la barra lateral. Antes de descargar, Sonidos puede esperar hasta dos minutos a que YouTube habilite el audio. Durante la descarga se ven el porcentaje, los megabytes recibidos y la velocidad, por ejemplo `42 % · 1.8 MB de 4.3 MB · 2.1 MB/s`. La descarga de las herramientas en el primer uso muestra el mismo detalle. El aviso de éxito dura seis segundos y se puede cerrar antes. El de error queda hasta que lo cierres o elijas **Reintentar**, que vuelve a importar el mismo enlace en la misma carpeta, en segundo plano. Si cambiaste la biblioteca o la carpeta ya no existe, **Reintentar** abre el formulario. El reproductor sigue en el estado en el que estaba. Si ya existe un archivo con ese nombre, el nuevo recibe un número al final. Si YouTube bloquea por un tiempo las descargas desde tu conexión, Sonidos lo avisa, no reintenta solo y detiene la fila con los enlaces pendientes: elegí **Reanudar** en unas horas, o **Descartar**.

Podés importar videos y Shorts de cualquier duración. Antes de descargar, Sonidos comprueba que haya espacio para la descarga, los archivos temporales y el MP3, y si no alcanza te dice cuánto falta liberar. Un video largo tarda más, y podés cancelarlo en cualquier momento. Las duraciones de una hora o más se muestran como h:mm:ss.

En el primer uso, Sonidos descarga y verifica las herramientas de importación automáticamente. [Detalles, dependencias y limitaciones de la importación](docs/importar-audio.md)

## Desarrollo en Windows

### Requisitos

- Windows 10 22H2 o Windows 11 y [WebView2 Evergreen Runtime](https://developer.microsoft.com/microsoft-edge/webview2/).
- [Node.js](https://nodejs.org/en/download) 22.12 o posterior de la rama 22, o una rama LTS posterior, con npm.
- [Rust estable](https://www.rust-lang.org/tools/install) para MSVC. El manifiesto declara Rust 1.94 como mínimo y las dependencias se instalan desde el lockfile.
- [Visual Studio Build Tools](https://visualstudio.microsoft.com/visual-cpp-build-tools/) con **Desarrollo de escritorio con C++**, MSVC y el SDK de Windows.

### Ejecutar desde el código

Cloná el repositorio y abrí **Developer PowerShell for VS** en la raíz del proyecto, donde están `package.json` y `src-tauri/`. Si ya tenés una instancia de Sonidos abierta, cerrala antes de iniciar la versión de desarrollo.

```powershell
npm ci
npm run tauri dev
```

El comando levanta Vite en el puerto `1420` y abre la ventana de escritorio. El puerto debe estar libre. Para probar el sonido local basta con elegir un directorio con MP3 y dejar el destino en **Solo yo**.

### Verificar el proyecto

```powershell
npm run check
npm test
npm run build
cargo fmt --manifest-path src-tauri/Cargo.toml --all -- --check
npm.cmd run lint:rust -- --all-targets -- -D warnings
npm run test:rust
```

Las pruebas normales no cambian la entrada de Windows. Hay 16 pruebas marcadas como ignoradas. Cuatro requieren VB-CABLE, y dos de ellas, la del guardián y la de la entrada predeterminada, cambian temporalmente la entrada de Windows y comprueban su restauración. Tres miden el rendimiento. Las otras nueve necesitan conexión, un segundo disco, permisos de Windows para aislar procesos, o archivos de audio o herramientas de importación que no vienen con el repositorio.

En PowerShell, `npm` suele abrirse con su script `npm.ps1`, que descarta el primer `--` de la línea, así que npm se queda con las opciones que siguen. Por eso los comandos que pasan opciones después de `--`, como Clippy, la cobertura, el instalador o las pruebas con `--ignored`, usan `npm.cmd`.

`npm test` ejecuta las pruebas del frontend con el backend de Tauri simulado. Usá `npm run test:watch` para repetirlas al editar o `npm.cmd test -- --coverage` para ver la cobertura.

Los hooks de `.githooks/` rechazan los commits con atribución automática a Claude o Anthropic, al crearlos y antes de subirlos. Activalos una vez en cada clon con `git config core.hooksPath .githooks` y probalos desde Git Bash con `sh scripts/probar-hooks.sh`. `.claude/settings.json` le indica a Claude Code que no agregue esa atribución.

La referencia de rendimiento y los comandos de medición están en [docs/rendimiento.md](docs/rendimiento.md).

Para verificar la integración con Windows, abrí en el Explorador el directorio de sonidos y cambiá su orden mientras Sonidos usa el orden del directorio. Probá también activar **Iniciar minimizada**, cerrar Sonidos y volver a abrirlo para usar un atajo de reproducción.

### Generar el instalador

Desde Windows x64 y con las dependencias instaladas, ejecutá este comando.

```powershell
npm.cmd run tauri -- build --bundles nsis -- --locked
```

El instalador se genera en `src-tauri/target/release/bundle/nsis/`. Al empaquetar, Tauri descarga el instalador autónomo de WebView2 si hace falta. Si `makensis` no encuentra `zlib-x86-unicode`, usá `Get-Command makensis -All` para comprobar qué versión de NSIS está tomando la consola. Podés priorizar en `PATH` la distribución de NSIS que Tauri guarda en `src-tauri/target/.tauri/`.

Los comandos `npm run tauri -- build`, `npm run tauri dev`, `npm run test:rust` y `npm run lint:rust` limpian los archivos intermedios de Rust al terminar. Durante una sesión de desarrollo siguen disponibles para recompilar. Al generar correctamente un instalador de Sonidos, el comando retira los instaladores anteriores del mismo formato y conserva el paquete de WebView2 más reciente.

Para probar los cambios de tu copia local, cerrá Sonidos y ejecutá el instalador que acabás de generar. Después podés abrirlo desde el acceso directo de siempre.

`src/` contiene la interfaz React y la comunicación con Tauri. `src-tauri/` contiene el motor Rust, la integración con Windows, los iconos y la configuración del instalador. Conservá `package-lock.json` y `src-tauri/Cargo.lock` para reproducir las dependencias.

## Licencias y distribución

El código propio de Sonidos no tiene una licencia de código abierto declarada. Los componentes de terceros se rigen por sus propias licencias. El repositorio incluye el paquete original de VB-CABLE para instalarlo con Sonidos. Usá y compartí únicamente audio que tengas derecho a usar de esa forma.

Los paquetes de publicación incluyen el instalador, su SHA-256 y un archivo con los avisos de licencia. Los [avisos de terceros](THIRD_PARTY_NOTICES.md) identifican los componentes que se distribuyen e indican cómo acceder a sus fuentes.

El workflow **Preparar release de Sonidos** verifica el código, compila el instalador NSIS y genera su SHA-256. Para un tag `vX.Y.Z` que coincide con la versión de Tauri, crea una release en borrador con el instalador y su archivo de verificación. Se puede ejecutar manualmente sobre una rama para probar la compilación y generar el artefacto. Antes de publicar el borrador, completá los avisos de licencia y las notas de versión.

Para firmar el instalador de un tag, configurá los secretos `SONIDOS_PFX_BASE64` y `SONIDOS_PFX_PASSWORD` y la variable `SONIDOS_TIMESTAMP_URL` en GitHub Actions. El resumen de la corrida indica si el instalador se generó con firma Authenticode. La atestación del artefacto se puede verificar con `gh attestation verify <instalador.exe> --repo agusbrocani/sonidos`. [Firma de código en Tauri](https://v2.tauri.app/distribute/sign/windows/) · [Verificación de atestaciones en GitHub](https://docs.github.com/en/actions/how-tos/secure-your-work/use-artifact-attestations/use-artifact-attestations)
