# Concurrencia y relojes del motor de audio

| Estado | Escrituras | Lecturas y descartes | Reconfiguración |
| --- | --- | --- | --- |
| MP3 local y chat | El decodificador agrega muestras por destino. Puede coincidir con un decodificador de una generación anterior durante un salto. | Cada callback consume su salida. El decodificador observa el llenado. Los comandos invalidan la generación al detener o cambiar de pista. | Cada stream nuevo recibe su propia cola. El decodificador nuevo toma las referencias al comenzar. |
| Micrófono | El callback de entrada agrega cuadros mono y publica el tamaño de bloque. | El callback de chat consume, interpola y descarta el exceso. | La entrada y la salida de chat comparten una cola nueva por configuración. |
| Destino y volúmenes | Los comandos y la reconfiguración actualizan el modo y las ganancias. | Los callbacks leen atómicos por bloque. El decodificador elige la cola de referencia con el modo actual. | Las referencias a los estados de salud se asignan al construir los streams. |
| Generación, pausa y fin | Los comandos avanzan la generación y cambia la pausa. El decodificador marca el fin o el fallo de su generación. | Los callbacks comprueban el estado, y el monitor decide el avance. | Cada muestra de MP3 lleva la generación de origen y marca si empieza un cuadro. |
| Demora local y limitador | El callback modifica su estado privado. | El mismo callback aplica la demora, sus fundidos y la rampa de ganancia. | El espacio se reserva al construir el stream. |
| Errores de dispositivo | Los callbacks notifican el tipo de error en una cola acotada. | El monitor y el estado de reproducción formatean el aviso fuera del callback. | Cada stream tiene un indicador de salud independiente. |

Las colas de MP3 usan `ArrayQueue`. El cambio de pista puede superponer productores y el productor de una salida secundaria puede descartar el comienzo de una cola saturada. La cola permite esas operaciones sin trasladar la propiedad de los extremos. La generación evita que el audio de una pista anterior llegue a una salida nueva. Como esos descartes ocurren de a una muestra, la marca de comienzo de cuadro permite que el callback saltee el resto de un cuadro incompleto en lugar de intercambiar los canales.

La referencia de mezcla compara cada muestra de tres segundos con una suma calculada fuera del callback. Usa voz sola, clips solos y ambos juntos, con relojes iguales y un prellenado que mantiene la relación de resampleo en uno. Así se puede verificar el transporte actual a través de las colas sin introducir deriva en la comparación. La prueba de resistencia cubre la deriva y los cambios de generación por separado. El tag v0.6.0 conserva el historial original, que agrupó la concurrencia y la deriva en el mismo commit.
