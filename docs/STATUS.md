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

Reproducción (el título tarda en aceptar Start, por eso se pulsa varias veces):

```bash
cargo run --release -p kitsune-hle --example boot -- tests/local/omega-ruby-usa-rev2.3ds \
  --frames 5200 --max-steps 3500000000 --shared-font tests/local/shared_font.bin \
  --press A@600 --press A@1100 --press start@2500 --press start@3000 --press start@3500 \
  --press start@4000 --press start@4500
```

`DllSangoIntro` se carga hacia el final de esa secuencia (en esta ejecución en `0x718000`,
`nnroControlObject_` en `0x71ef74`); el diálogo aparece sobre negro. Con `--max-steps`
por defecto (200 M) la ejecución no llega a la intro y el resultado es una pantalla negra.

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
  independiente. Los objetos dinámicos que parecían candidatos se crean entre los fotogramas
  2580 y 2640 desde `DllLangSelect` y se desactivan deliberadamente; no pertenecen a Birch.
- `DllSangoIntro` sí se carga y ejecuta su actualización cada dos fotogramas. Activa los dos
  objetos persistentes anteriores y estos producen las cinco entradas del bucket 0. Sin embargo,
  sus dos cabezas de callbacks (`objeto+0x144` y `objeto+0x148`) se inicializan a cero y nunca
  reciben otra escritura. En `0x39b338`, las cinco entradas encuentran ambas listas vacías, así
  que configuran estado pero no tienen ningún callback de escena que emita dibujos. Forzar el
  bit de activación de todos los demás render paths no cambia la imagen. La primera acción
  ausente confirmada es, por tanto, el registro de callbacks internos de la escena, no la
  activación de sus render paths. Esto es deducción a partir de desensamblado y trazas, sin
  símbolos; **no confirmado**.
- Detalle nuevo (2026-11-29): el constructor que pone esos campos a cero es `0x39b818`, que
  llama a `0x39b740`; este escribe cero en `objeto+0x13c`..`objeto+0x14c`, incluidos `+0x144` y
  `+0x148` (`0x39b7ac`..`0x39b7bc`). Con la secuencia de reproducción de arriba, el borrado se
  observa en los fotogramas 3242 (objeto `0x082859f8`) y 3244 (objeto `0x0828708c`). Los números
  de fotograma dependen del momento exacto del Start.
- Los mismos dos objetos ya habían tenido valores no nulos en esos campos durante
  `DllLangSelect` (fotograma 1205), escritos por la rutina que empieza en `0x1289ec`
  (`str` en `0x128b74`, `0x128b94` y `0x128bb4`). Es decir, los objetos se reutilizan entre
  escenas y la ruta que sí los rellena se ejecutó antes, pero no después de construir los de la
  intro.
- Con `--watch` en `0x08285b3c`, `0x08285b40`, `0x082871d0` y `0x082871d4` no hay ninguna
  escritura entre los fotogramas 3244 y 5200 (22 eventos en total, todos en los fotogramas 7,
  1205, 3242 y 3244). El registro ausente no ocurre más tarde: falta desde el principio.
- Los datos de la intro sí se leen del RomFS; faltan `frd:u` y `boss:U`, pero el juego
  continúa sin ellos.

Siguiente paso propuesto: localizar el llamador de `0x39b818` y comprobar si, tras construir la
escena de la intro, se vuelve a llamar a la ruta `0x1289ec` que sí rellena `+0x144`/`+0x148`
(como ocurre en `DllLangSelect`) o si esa ruta se ejecuta con una lista vacía. Eso separa un
registro omitido de una carga de recurso fallida. Para las trazas, `--watch` ahora imprime también
la dirección de inicio de la escritura (`at ...`), porque una escritura más ancha que la palabra
vigilada empieza antes de la dirección observada.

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
`--watch` (con fotograma, tick, `lr` y pila), `--watch-from`, `--trace-pc`, `--trace-pc-from`,
`--or-u32-at fotograma:dirección:máscara`,
`--dump-bytes dirección longitud archivo`, `--find`, `--peek`. El ejemplo `disasm` de
`kitsune-arm` decodifica un intervalo de `.text` o una imagen raw relocada con operandos.
Variables de entorno: `KITSUNE_GPU_TRACE`, `KITSUNE_GPU_NOTES`, `KITSUNE_GX_TRACE`,
`KITSUNE_LIST_TRACE`, `KITSUNE_LIST_DUMP=<dirección>`, `KITSUNE_NO_GPU`, `KITSUNE_FS_TRACE`,
`KITSUNE_RO_IMPORTS`.
