# Línea de base de Sonidos para la v6

Referencia funcional de Sonidos **v0.5.6**, commit `0c69589`. Las pruebas usan bibliotecas sintéticas y un equipo Windows 10 x64, versión 22H2, compilación 19045.6466, con un AMD Ryzen 7 5800X. Frontend medido con Node 22.14.0 y jsdom.

## Cómo reproducir las mediciones

```powershell
npm.cmd test -- --coverage
npm run bench
npm.cmd run test:rust -- --offline --release performance_baseline -- --ignored --nocapture --test-threads=1
```

Ejecutá las mediciones de a una. Los percentiles usan el rango más próximo de la muestra ordenada. Con menos de 100 muestras, el p99 coincide con el máximo. Las mediciones de JavaScript excluyen el desmontaje y las de Rust excluyen la creación de los MP3 de prueba.

| Cobertura del frontend | Casos | Líneas de `src/` sin `main.tsx` |
| --- | ---: | ---: |
| Casos originales de enlaces, ejecutados con el mismo recolector | 2 | 1,62 % |
| Suite de referencia | 36 | 80,12 % |

## Medidas sintéticas del 20 de diciembre de 2026

| Operación | Muestras | Mediana (ms) | p95 (ms) | p99 (ms) | Máx. (ms) |
| --- | ---: | ---: | ---: | ---: | ---: |
| Escaneo inicial de 5000 MP3 | 30 | 445,975 | 462,881 | 468,694 | 468,694 |
| Reconciliación sin cambios de 5000 MP3 | 30 | 202,494 | 213,173 | 252,945 | 252,945 |
| Guardado de `sonidos.json` con 5000 sonidos | 30 | 5,866 | 7,445 | 8,016 | 8,016 |
| Arranque del decodificador hasta el primer bloque en cola | 100 | 0,2043 | 0,2418 | 0,2555 | 0,2655 |
| Mezcla para chat de un bloque de 10 ms | 1000 | 0,0030 | 0,0031 | 0,0032 | 0,0080 |
| Resampleo estéreo de 10 s, 44,1 a 48 kHz | 100 | 3,7239 | 3,9629 | 4,1180 | 4,1557 |
| Montaje de 100 filas en jsdom | 30 | 64,482 | 104,212 | 111,180 | 111,180 |
| Montaje de 300 filas en jsdom | 30 | 178,708 | 317,057 | 335,469 | 335,469 |
| Montaje de 5000 filas en jsdom | 12 | 3219,419 | 3441,459 | 3441,459 | 3441,459 |
| Filtrado y ordenamiento de 5000 sonidos | 100 | 10,394 | 11,041 | 11,755 | 12,248 |

El p99 de la mezcla sintética corresponde al 0,032 % de un bloque de 10 ms y el máximo al 0,080 %. La medición de montaje corresponde al DOM simulado, sin el costo de layout, repintado o desplazamiento de WebView2. El arranque del decodificador incluye el lanzamiento de su hilo y termina al llenar la primera cola, antes de la entrega a un dispositivo.

### Resistencia con reloj simulado

Cada escenario representa tres horas con voz continua y un clip cada 30 segundos. Los relojes se desvían con tasas nominales de 48 kHz en el motor. Los bloques se procesaron en unos 5,2 segundos por escenario.

| Reloj micrófono / salida (Hz) | Bloque | Faltantes del micrófono (frames) | Descartados por cola llena (frames) | Demora de cola inicial → final | Capacidad de colas inicial → final |
| --- | ---: | ---: | ---: | ---: | ---: |
| 48 000 / 48 000 | 10 ms | 0 | 0 | 20 → 10 ms | 4096 → 73216 B |
| 48 048 / 48 000 | 10 ms | 0 | 502080 | 20 → 340 ms | 4096 → 200192 B |
| 48 048 / 48 000 | 20 ms | 0 | 502560 | 40 → 330 ms | 8192 → 207872 B |
| 48 000 / 48 048 | 10 ms | 517921 | 0 | 20 → 0,02 ms | 4096 → 73216 B |
| 48 000 / 48 048 | 20 ms | 517441 | 0 | 40 → 0,02 ms | 8192 → 84992 B |

El banco registró cero muestras faltantes de los clips y cero muestras de una generación anterior después de detener en 256 ráfagas. En el escenario con el micrófono más rápido y bloques de 10 ms, la cola quedó entre 480 y 16320 frames, con una media de 16070,7. El mayor crecimiento de memoria residente entre el principio y el fin de un escenario fue de aproximadamente 1,8 MiB, durante el primer escenario. El banco imprime los valores por corrida. Los faltantes y descartes de voz con relojes desfasados son parte de la referencia actual.

## Registro opcional en Windows

Desde la raíz del proyecto, generá el ejecutable de esta rama y cerrá cualquier instancia de Sonidos que tengas abierta. Ejecutá el binario de referencia desde la misma consola con la variable configurada.

```powershell
npm.cmd run tauri -- build --no-bundle -- --locked
$env:SONIDOS_PERF_LOG = '1'
& (Resolve-Path -LiteralPath 'src-tauri/target/release/sonidos.exe').Path
Remove-Item Env:SONIDOS_PERF_LOG
```

El archivo `%LOCALAPPDATA%\com.sonidos.desktop\rendimiento.jsonl` recibe una entrada al terminar `bootstrap`, otra por minuto y una al salir. Incluye tiempos de los callbacks, xruns informados por CPAL, ocupación de las colas, demora aproximada por la cola del micrófono, CPU y memoria residente del proceso Rust. Para atajos asignados a un sonido, registra la demora desde el despacho hasta el primer bloque que tomó muestras del MP3 en la salida con volumen activo. Las mediciones de latencia del registro usan percentiles por cubetas y los máximos observados. [Reloj monotónico de Rust en Windows](https://doc.rust-lang.org/std/time/struct.Instant.html#underlying-system-calls)

`bootstrap_ready` mide hasta que el backend puede responder al frontend. La demora del micrófono se estima a partir de la ocupación de la cola. Para medir la latencia hasta el dispositivo físico, el repintado de WebView2 y los recursos de todo el árbol de procesos, hace falta una corrida con dispositivos reales.

En Windows 10 se verificó el arranque y la reproducción de un MP3 sintético en un perfil aislado, con el registro activado y desactivado. La corrida activada registró el arranque y 45 callbacks de salida local. La corrida desactivada conservó la reproducción sin generar el archivo. Queda pendiente comparar una sesión de voz real con VB-CABLE y Discord antes de validar cambios de concurrencia, latencia o calidad de audio.

## Qué queda fijado

- `sonidos.json` conserva rutas, estadísticas, la papelera de sonidos y categorías, atajos, preferencias de audio y el estado de restauración de la entrada de Windows.
- El frontend conserva los formatos de `sonidos.theme`, `sonidos.tableLayout` y `sonidos.linkedVolumes`. Los límites de los controles de volumen están en el reproductor y el motor aplica sus propios límites.
- El banco de audio llama las mismas funciones de captura y mezcla que los callbacks reales. El reloj simulado permite comparar deriva, vaciados de cola y uso de memoria bajo las mismas entradas. La prueba dorada fija los resultados actuales de voz, MP3 y mezcla.
- El traslado mecánico de la captura y mezcla está en `capture_microphone`, de `src-tauri/src/audio/microphone.rs`, y en `OutputCallback::render_observed`, de `src-tauri/src/audio/outputs.rs`. Los casos de renombrado en el frontend fijan el texto enviado al backend para que la corrección posterior se pueda verificar por separado.

## Segunda medición en Windows

El watcher se midió con 30 escaneos por variante y 5.000 MP3 temporales. La CPU es del proceso de prueba y se expresa como porcentaje de un núcleo al reconciliar cada tres segundos. El tiempo de COM del Explorador queda fuera de ese banco.

| Operación | Mediana anterior (ms) | Mediana actual (ms) | p95 actual (ms) |
| --- | ---: | ---: | ---: |
| Escaneo inicial | 439,35 | 417,47 | 428,11 |
| Reconciliación sin cambios | 198,91 | 173,57 | 175,85 |
| Guardado de `sonidos.json` | 5,85 | 5,71 | 6,79 |
| Montaje de 300 filas en jsdom | 178,71 | 16,75 | 30,61 |
| Montaje de 5.000 filas en jsdom | 3219,42 | 17,72 | 29,48 |
| Filtrado y ordenamiento de 5.000 sonidos | 10,39 | 10,05 | 10,42 |

La estimación de CPU de la reconciliación pasó de 6,67 % a 5,83 % de un núcleo. Se conserva el chequeo de archivos cada tres segundos y el de orden del Explorador cada 750 ms. Cuando la tabla usa el orden de una columna, se salta la consulta al Explorador hasta que se vuelve al orden del directorio. Una reconciliación sin cambios conserva `sonidos.json` y su respaldo y no publica un evento de biblioteca.

En Chrome sin ventana, la biblioteca sintética de 5.000 sonidos montó 25 filas con la ventana de 1180 × 740 y 18 con la de 640 × 470. En ambos tamaños se verificaron cinco posiciones de desplazamiento, el salto con teclado a la última fila, el filtrado a un resultado y el alto constante de 53 px por fila. La medición de montaje usa jsdom y la verificación de geometría usa el frontend compilado en Chromium.

El progreso usa eventos e interpolación local mientras hay reproducción. El resguardo pasa de una consulta cada 300 ms a una por segundo mientras la ventana está visible y el audio suena. Las pruebas con reloj simulado cubren pausa, salto, visibilidad y foco.

Al retirar la ofuscación de JavaScript, el bundle de producción pasó de 302.038 a 285.715 bytes, con un tamaño comprimido de 107,24 a 89,22 kB según Vite. La compilación conserva la minificación y desactiva los mapas del código fuente.

## Validación de Sonidos 0.6.0 en Windows

| Medición | Referencia | v0.6.0 |
| --- | ---: | ---: |
| Demora hasta el primer bloque del decodificador, p95 | 0,242 ms | 0,857 ms |
| Mezcla de un bloque de 10 ms, p99 y máximo | 0,0032 y 0,0080 ms | 0,0251 y 0,0353 ms |
| Resampleo de 10 s de estéreo de 44,1 a 48 kHz, mediana | 3,724 ms | 64,783 ms |
| Escaneo inicial de 5.000 MP3, mediana | 445,98 ms | 419,80 ms |
| Reconciliación sin cambios de 5.000 MP3, mediana | 202,49 ms | 176,26 ms |

La mezcla usa el 0,25 % del tiempo del bloque en el p99. El aumento del costo del resampleo viene del filtro sinc. Equivale a aproximadamente 0,61 puntos porcentuales de un núcleo para esa operación a velocidad de reproducción. La CPU del proceso completo y el tiempo desde el atajo hasta el dispositivo requieren una medición separada. La prueba de tono del limitador midió −38,38 dB de THD+N frente a −16,84 dB de la curva anterior. El resampleo del decodificador pasó el límite de −60 dB a 44,1 y 48 kHz y el del micrófono pasó el de −50 dB de 16 a 48 kHz.

Se simularon siete sesiones de tres horas con relojes iguales y con una diferencia de 1.000 ppm, bloques de 10, 20 y 50 ms, voz continua y clips periódicos. La demora se mantuvo dentro de los márgenes del plan después del asentamiento. Hubo hasta 20 ms de silencio inicial por llenado de la cola, cero vaciados posteriores al asentamiento, cero descartes y cero faltantes de clips. La capacidad reservada se mantuvo en 1.232.640 bytes durante cada sesión. Los 2.000 cambios rápidos de reproducción verificaron cero muestras de la pista anterior. La prueba ahora contempla el llenado inicial y el tiempo hasta que aparecen los saltos de bloque causados por la diferencia entre relojes.

Se capturaron voz y efecto sintéticos a 48 kHz con los dispositivos reales CABLE Input y CABLE Output. El efecto apareció únicamente durante su reproducción. También se cambió la entrada de Windows a VB-CABLE y se restauraron los tres roles, con configuración temporal. La comparación de una llamada de 2 a 3 horas con un participante remoto en Discord queda pendiente.

Los conteos de reproducción se guardan en lotes después de 900 ms y se vacían al salir normalmente. Una terminación forzada puede perder el lote que aún esté pendiente. La prueba con el formato de la v0.5.6 verifica que la actualización conserva atajos, biblioteca, papelera y preferencias.

## Verificación de Sonidos 0.6.1

| Medición | v0.5.6 | v0.6.1 |
| --- | ---: | ---: |
| THD+N con un tono a 50 Hz y amplitud 1,5 | −16,84 dB | −33,40 dB |
| THD+N con un tono a 1 kHz y amplitud 1,5 | −16,84 dB | −57,31 dB |
| Primer bloque del decodificador, p95 | 0,242 ms | 0,862 ms |
| Mezcla del bloque de 10 ms, p99 | 0,0032 ms | 0,0093 ms |
| Resampleo de 10 s de estéreo de 44,1 a 48 kHz, mediana | 3,724 ms | 65,122 ms |

Los 80 ms del limitador representan una constante de tiempo. Después de un pico aislado, en esos 80 ms se recupera aproximadamente el 63 % de la ganancia perdida. El cálculo interno conserva precisión suficiente para volver a ganancia unitaria.

La suite del frontend pasó 42 pruebas y registró 80,98 % de cobertura de líneas. La referencia de mezcla compara tres segundos cuadro por cuadro. En Windows pasaron 96 pruebas de Rust con los casos de hardware, incluidos la reproducción del canal central de archivos WAV, OGG Vorbis y FLAC 5.1, la captura de la mezcla por VB-CABLE y la restauración de los tres roles de entrada tras terminar el proceso padre. Se volvieron a simular 21 horas y 2.000 cambios rápidos de reproducción. Queda pendiente comparar una llamada prolongada en Discord con la v0.5.6, incluidos la latencia desde el atajo hasta el dispositivo y el consumo de CPU y memoria del proceso completo.

## Correcciones de Sonidos 0.6.2

Las mediciones de la tabla se tomaron en el mismo equipo, con el código de la v0.6.1 y con el de la v0.6.2.

| Medición | v0.6.1 | v0.6.2 |
| --- | ---: | ---: |
| Mezcla del bloque de 10 ms, mediana | 0,0091 ms | 0,0125 ms |
| Mezcla del bloque de 10 ms, p99 | 0,0146 ms | 0,0144 ms |
| Primer bloque del decodificador, p95 | 0,890 ms | 0,864 ms |
| Resampleo de 10 s de estéreo de 44,1 a 48 kHz, mediana | 65,85 ms | 65,47 ms |

- **Micrófono a la misma frecuencia que la salida.** El control de deriva deja la lectura entre dos muestras, y la interpolación lineal apagaba los agudos de la voz: a mitad de camino perdía 1,25 dB a 8 kHz y 3 dB a 12 kHz, y el efecto variaba a medida que avanzaba la deriva. Ahora una interpolación de Lagrange de seis puntos pierde menos de 0,1 dB a 8 kHz y menos de 0,5 dB a 12 kHz en ese peor caso. En una posición entera devuelve la muestra sin cambios, así que la prueba dorada de la mezcla sigue idéntica. Lee tres muestras por delante, dos más que la lineal. Se probó también el filtro sinc de 16 coeficientes que se usa cuando las frecuencias difieren, pero lee ocho muestras por delante y vació una vez la cola en el escenario de 48 000 / 48 048 Hz con bloques de 20 ms, por eso se descartó. El aumento de la mediana de la mezcla equivale al 0,03 % del bloque.
- **Resistencia.** Las siete sesiones simuladas de tres horas dieron los mismos resultados que con el código anterior: cero descartes, cero faltantes de clips, la misma demora final y la misma ocupación mínima de la cola.
- **Colas de salida.** Cuando una cola de salida se llena, se descartan muestras de a una mientras el dispositivo las toma, y eso podía intercambiar los canales izquierdo y derecho. Cada muestra marca ahora el comienzo de su cuadro y el callback se alinea con el siguiente. Una prueba concurrente sin dispositivos confirma que ningún canal recibe muestras del otro.
- **Cambio de modo durante la reproducción.** El volumen del sonido llega al valor del nuevo modo en 10 ms como máximo, en lugar de saltar en un solo paso. Al pasar a **Todos**, la demora local de 160 ms entra con un fundido de 5 ms. Al salir de **Todos**, la demora sigue hasta el sonido siguiente para no saltear el audio que contiene. Cambiar de modo ya no vuelve a seleccionar la entrada predeterminada de Windows.
- **Control de deriva.** El objetivo de la cola usa el bloque de salida más grande observado, en lugar del bloque actual, y los valores del control son constantes con nombre.
- **Normalización.** El análisis en segundo plano ya no copia la biblioteca cada 2 segundos. Solo la consulta cuando hay sonidos sin medir.

La suite del frontend pasó 45 pruebas. En Windows 10 pasaron 101 pruebas de Rust, sin contar las que requieren hardware o red, y Clippy sin avisos.
