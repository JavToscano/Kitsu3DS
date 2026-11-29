# Estado actual (2026-11-29)

Resumen de lo que funciona, lo que falta y el problema abierto principal. Todo lo que aquí
se dice sobre el juego se observó ejecutando una copia local de Pokémon Omega Ruby (USA, Rev 2)
con `crates/kitsune-hle/examples/boot.rs`. Las ROM y el firmware no están en el repositorio.
No se ha probado nada en hardware real (AYN Thor): todo lo de dispositivo está **Pendiente**.

## Qué funciona

- **Arranque completo hasta el juego:** carga de la ROM, ldr:ro (CRS/CRO con relocaciones),
  servicios HLE (APT, cfg, fs con RomFS y datos de guardado en memoria, hid con entrada
  guiada, gsp, dsp mínimo, ptm, err:f, srv).
- **Pantalla:** título con animación (revelado del logo, bokeh), brasas de partículas
  (shader de geometría), selección de idioma, cuadros de diálogo con texto, pantalla de
  teclado para el nombre.
- **GPU (`kitsune-gpu`):** intérprete de listas de comandos PICA (incluido CMDBUF_JUMP),
  shaders de vértices y de geometría, rasterizador con texturas (incl. ETC1/ETC1A4),
  combinadores de textura, prueba alfa/profundidad, mezcla, escritura diferida de buffers.
- **Velocidad:** unos 1500 fotogramas en ~13 s en el Mac de desarrollo (intérprete ~83 M
  instrucciones/s). Mediciones locales, no un benchmark formal.

## Problema abierto principal: el profesor Birch no se dibuja

En la introducción (tras Start, texto "Hi! Sorry to keep you waiting!") la pantalla superior
debería mostrar el fondo gris con degradado amarillo, el foco elíptico y el sprite de Birch.
Nosotros mostramos solo el cuadro de diálogo sobre negro.

Lo observado:

- El juego rellena cada fotograma un buffer fuera de pantalla (`0x180fd000`, color
  `0x808000ff`) y configura dos veces ese buffer como destino, pero **no emite ningún dibujo
  ni salto de lista hacia él**. Ningún dibujo de toda la ejecución (82 548) lo tiene de destino.
- Las tres pasadas de composición de pantalla completa leen ese buffer vacío y el buffer de
  profundidad, y dan negro.
- No es un fallo de la GPU emulada: no hay dibujos omitidos ni escrituras de atributos en
  modo inmediato.
- La pasada la arma la función en `0x375ea8`. El recorrido de elementos (`0x54dd58`) recibe
  ocho buckets por fotograma: seis están vacíos; los otros dos contienen cinco y tres entradas.
  El campo `end` de cada bucket se reinicia a `begin` en `0x3895f8`. Los buckets poblados se
  llenan en `0x39b10c` y `0x5413d8`; los seis vacíos no reciben ninguna escritura posterior al
  reinicio. Por tanto, el problema está antes de emitir comandos: en el registro o filtrado de
  objetos de escena del recorrido que comienza alrededor de `0x389560`. Sí hay objetos en el
  recorrido de los buckets vacíos, y los observados llegan a `0x3898a4` con el bit 1 de su campo
  de flags activado (`2`). Las dos llamadas virtuales posteriores comparten destino para todos
  los objetos observados: el slot `+0x44` llama a `0x4ccb58` y devuelve el bit 1 de
  `[objeto+0xe4]`; el slot `+0x4c` llama a `0x4cde60` y devuelve el bit 0 del mismo campo. Solo
  dos objetos persistentes (`0x082859f8` y `0x0828708c`) tienen ambos bits activados. La máscara
  por bucket que sigue solo los admite en el bucket 0; el bucket 2 se llena por una ruta
  independiente. Por tanto, los seis buckets vacíos son coherentes con los flags actuales de
  los objetos: falta averiguar por qué los objetos de la escena no activan el bit 0 o 1 que les
  corresponde. Esto es deducción a partir de desensamblado y trazas, sin símbolos;
  **no confirmado**.
- Los datos de la intro sí se leen del RomFS; faltan `frd:u` y `boss:U`, pero el juego
  continúa sin ellos.

Siguiente paso propuesto: vigilar las escrituras a `[objeto+0xe4]` durante la creación y
activación de la escena, empezando por los objetos dinámicos que mantienen el valor `2`, para
encontrar qué inicialización debería activar el bit 0 y qué dependencia HLE impide que ocurra.

## Otros problemas conocidos

- Tras confirmar el nombre con Enter en el teclado, la partida no avanza (causa sin
  investigar).
- Sin iluminación por fragmento, niebla, stencil, selección de LOD ni texturas procedurales.
- Sin audio (DSP simulado); faltan `frd:u` y `boss:U`.
- Los datos de guardado no se guardan en disco.
- Códigos de resultado sin verificar (p. ej. el de "no formateado") y el agrupado de vértices
  del shader de geometría son suposiciones.

## Herramientas de depuración

`boot` (en `crates/kitsune-hle/examples/boot.rs`): `--frames`, `--screens`, `--snap`,
`--press`, `--touch`, `--trace-svcs`, `--profile`, `--cover desde:fotogramas:archivo`,
`--watch` (con `lr` y pila), `--watch-from`, `--trace-pc`, `--trace-pc-from`,
`--dump-bytes dirección longitud archivo`, `--find`, `--peek`. El ejemplo `disasm` de
`kitsune-arm` decodifica un intervalo de `.text` con operandos.
Variables de entorno: `KITSUNE_GPU_TRACE`, `KITSUNE_GPU_NOTES`, `KITSUNE_GX_TRACE`,
`KITSUNE_LIST_TRACE`, `KITSUNE_LIST_DUMP=<dirección>`, `KITSUNE_NO_GPU`, `KITSUNE_FS_TRACE`,
`KITSUNE_RO_IMPORTS`.
