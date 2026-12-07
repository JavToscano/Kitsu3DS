# Estado actual (2026-11-29)

Resumen de lo que funciona, lo que falta y el problema abierto principal. Todo lo que aquí
se dice sobre el juego se observó ejecutando una copia local de Pokémon Omega Ruby (USA, Rev 2)
con `crates/kitsune-hle/examples/boot.rs`. Las ROM y el firmware no están en el repositorio.
Primera prueba en hardware real (AYN Thor) el 2026-12-05: ver esa actualización; lo que allí no
se nombra sigue **Pendiente**.

## Qué funciona

- **Arranque completo hasta el juego:** carga de la ROM, ldr:ro (CRS/CRO con relocaciones),
  servicios HLE (APT, cfg, fs con RomFS y datos de guardado en memoria, hid con entrada
  guiada, gsp, dsp con mezcla de audio, ptm, err:f, srv).
- **Pantalla:** título con animación (revelado del logo, bokeh), brasas de partículas
  (shader de geometría), selección de idioma, cuadros de diálogo con texto, pantalla de
  teclado para el nombre.
- **GPU (`kitsune-gpu`):** intérprete de listas de comandos PICA (incluido CMDBUF_JUMP),
  shaders de vértices y de geometría, rasterizador con texturas (incl. ETC1/ETC1A4),
  combinadores de textura, prueba alfa/profundidad, mezcla, escritura diferida de buffers.
- **Velocidad:** unos 1500 fotogramas en ~13 s en el Mac de desarrollo (intérprete ~83 M
  instrucciones/s). Mediciones locales, no un benchmark formal.

## Actualización 2026-12-06 (los 18 puntos: sonido, panel de Omega Ruby, sensores, teclado, trucos y mods)

Lista de 18 mejoras salida de leer Pocket Native y Azahar (permiso del dueño, ADR-013; nada
copiado). Qué se hizo con cada una, y qué no:

1. **Volumen de cada voz en rampa** dentro del fotograma de sonido (`dsp.rs`): hecho.
2. **Reproductor sin cambio de tono** (`audio.rs`): la velocidad ya no se toca; cuando la cola
   se vacía o se llena se repite o se quita un tramo de 20 ms, buscado donde más se parece y
   con fundido. Con pruebas. En el Thor: instalado; **Pendiente** de oído (lo juzga el usuario).
3. **Búferes en bucle que el juego reescribe** se vuelven a leer (`Voice::reread`, con prueba).
   Mario Kart 7 no los reescribe: su sonido de carrera sale idéntico.
4. **Vértices en la tarjeta también en dibujos pequeños** (umbral 8): activado. Lo que movía
   los paneles de Omega Ruby era que esos dibujos perdían la regla de texel por píxel; ahora la
   conservan. Queda una fila de diferencia en un cursor en 1 de 53 estados de Omega Ruby.
   Thor, demo de Mario Kart 7: 7,58 ms por fotograma (antes 7,75), ninguna imagen omitida.
5. **Clave de programas de fragmento normalizada** (las etapas del combinador se llevan a una
   forma): hecho; ahorra poco (43 → 42 programas en Mario Kart 7, ninguno en Omega Ruby).
6. **Operaciones lógicas** (`GPUREG_LOGIC_OP`): exactas en el rasterizador de software; en la
   tarjeta, como mezcla en 13 de las 16 (NAND y OR invertido no se pueden escribir así y
   quedan como copia). Ningún juego de prueba usa otra que copia: **Pendiente** en un juego.
7. **Reglas de exactitud** repasadas contra 3dbrew: índice de las tablas de luz, niebla, prueba
   alfa y factor geométrico ya coincidían. Sin tocar (ningún juego de prueba los usa): mezcla
   mín/máx con factores y modos de repetición 4 a 7.
8. **Marco punteado en Super Mario 3D Land:** no se pudo reproducir desde los estados que hay.
   **Pendiente.**
9. **DSP en otro hilo:** medido, 2,8 µs por fotograma de sonido en el Mac; no vale la pena.
   Solo se redondea la mezcla final al más cercano.
10. **`memcpy` nativo:** medido, 5,1 % de las instrucciones de Mario Kart 7 y sus cargas y
    guardados múltiples ya se traducen; no se hizo (rompería la igualdad intérprete/traductor
    por ~2 %).
11. **Lectura adelantada de la ROM:** en el Thor los 8 tirones son del arranque (enlazado y
    traducción), ninguno de lectura; no se hizo.
12. **Pedir al sistema que el trabajo quepa en medio fotograma** (`FRAME_NANOS`): hecho. La demo
    no cambia (7,56 ms, velocidad 1,000).
13. **Teclado del sistema** (applet 0x401, `apt.rs`): el juego recibe el texto que el usuario
    escribe en un diálogo de la app (longitud máxima, solo dígitos, texto inicial, pista,
    cancelar si el juego lo admite); sin app que lo muestre escribe el texto inicial o un
    nombre. Los campos de la petición son los de la cabecera pública de libctru, **sin comparar
    con una consola**. Con pruebas del servicio. Ningún juego de prueba lo abre (Omega Ruby
    dibuja su propio teclado): **Pendiente** en un juego y en el Thor.
14. **Acelerómetro y giroscopio** del dispositivo llegan al juego (`hid.rs`, anillos de la
    memoria compartida según 3dbrew). Instalado en el Thor y la demo sigue a 1,000. Hacia dónde
    apunta cada eje está **supuesto**: **Pendiente** (volante en primera persona de Mario Kart 7).
15. **Segundo stick, ZL y ZR:** no hecho. Solo existen en New 3DS (`ir:rst`) o con el Circle
    Pad Pro (`ir:USER`); se emula la consola original y ningún juego de prueba los pide.
16. **Datos de Mii, monedas de juego, EULA:** la EULA aceptada y un Mii de sustitución ya
    estaban; las monedas de juego no se hicieron (ningún juego de prueba pide algo que falte:
    los tres arrancan 2500 fotogramas sin un solo servicio u orden sin atender).
17. **Trucos y mods:**
    - **Trucos** (`cheats.rs`): códigos del formato común de las tarjetas de la consola (pares
      de palabras; escrituras, condiciones, punteros, repeticiones, botones, parches), una vez
      por fotograma. En la app: «Trucos» en el menú de pausa, con la lista escrita o pegada y
      cada truco encendido o apagado; se guardan por juego. Los tipos de línea salen de las
      descripciones públicas del formato, **sin comparar con una consola ni una tarjeta**; 8
      pruebas propias. **Pendiente** con un código real en un juego.
    - **Mods de archivos** (`mods.rs`): los archivos puestos en la carpeta del juego
      (`Android/data/org.kitsu3ds.app/files/mods/<id del programa>/romfs/…`, o `--mods` en
      `boot`) se leen en lugar de los del juego con la misma ruta; el archivo del juego no se
      toca. Solo reemplaza archivos que el juego ya tiene. Mac: Mario Kart 7 con 598 de sus
      archivos servidos desde la carpeta (copias idénticas) da las mismas dos pantallas en el
      fotograma 3000. En el Thor: **Pendiente**.
    - **Paquetes de texturas:** no hecho.
18. **Cámara con imágenes en negro:** no hecho; ningún juego de prueba pide `cam:u`.

Thor con todo lo anterior instalado: la demo de Mario Kart 7 sigue a velocidad 1,000, 7,63 ms
por fotograma, ninguna imagen omitida, y la carpeta de mods del juego se crea al iniciarlo. El
teclado, los trucos y un mod de verdad no se han probado allí: **Pendiente**.

## Actualización 2026-12-06 (cuando va tarde, deja imágenes sin dibujar en vez de frenar el juego)

Segunda tanda de ideas sacadas de la lectura de Pocket Native, escritas aquí.

- **Salto de imágenes.** Si un fotograma empieza con más de un cuarto de fotograma de retraso,
  la sesión avisa al núcleo (`Kernel::hurry`, `HleService::hurry`) y la GPU deja sin dibujar la
  imagen que empiece entonces (`Hurry` en `pica.rs`): las listas de comandos se leen igual, así
  que registros, uniformes y programas quedan como el juego los dejó; solo faltan los dibujos.
  Una imagen se omite entera o nada, cada búfer pierde como mucho una por aviso, nunca más de
  dos fotogramas seguidos, y un búfer que se dibuja y no se transfiere (sombras, reflejos) no
  se omite. La transferencia de una imagen omitida tampoco se hace, y al mostrar ese
  framebuffer se enseña el último de su tamaño que sí recibió imagen (`Stale` en `gsp.rs`, con
  prueba), para que la pantalla no salte hacia atrás. `KITSUNE_NO_SKIP` lo apaga;
  `KITSUNE_SKIP_EVERY=n` lo fuerza para mirarlo.
  - Mac, forzado a una de cada dos en la carrera de demostración: lo que hace el juego no cambia
    (mismas listas y dibujos pedidos) y las imágenes salen enteras y al día.
  - Thor, demo de Mario Kart 7 150 s: velocidad 1,000, 7 fotogramas tardíos, 12 imágenes
    omitidas (todas en el arranque). En carrera jugada: **Pendiente** (lo prueba el usuario; mi
    guion para entrar solo a una carrera en el Thor no pasó del título).
- El registro de velocidad dice ahora cuántos fotogramas quedaron sin dibujar y cuánto tarda
  de media el trabajo de un fotograma. Demo de Mario Kart 7 en el Thor: 7,75 ms.
- **Vértices en la tarjeta también en dibujos pequeños** (umbral 8 en vez de 192): probado y
  **no activado**. En el Thor baja el fotograma de Mario Kart 7 de 7,75 a 7,47 ms (dos pasadas
  de cada uno), pero en Omega Ruby faltan o se mueven paneles de la pantalla de abajo (DexNav,
  CartoNav). Queda en 192.
- **Sonido raro en Mario Kart 7** (lo reporta el usuario en el Thor, sin que baje la velocidad
  mostrada): 10 s del sonido de la carrera grabados en el Mac salen sin saturación, sin saltos y
  sin huecos, así que lo que mezcla el DSP parece sano. Sospecha, sin confirmar: el reproductor
  baja el tono cuando la cola se vacía tras fotogramas tardíos sueltos, que el promedio de 2 s
  de la velocidad no deja ver. El salto de imágenes debería reducirlo. **Pendiente** de oído.
- Sin escribir: dibujar menos veces la pantalla de abajo cuando no cambia, y unir dibujos
  seguidos de igual estado (su propia nota dice que solo gana en Mali; el Thor es Adreno).

## Actualización 2026-12-06 (Mario Kart 7: el carro ya no sale negro y la palanca mueve)

Dos fallos que el usuario vio jugando en el Thor.

- **Carro negro.** El búfer del combinador de texturas tomaba el resultado de una etapa en la
  etapa siguiente; lo toma una etapa más tarde (la siguiente ya lo lee como "anterior"). El
  carro guarda ahí su color base para sumarle el brillo dos etapas después y le llegaba el
  brillo solo. Corregido en el rasterizador por software (`texenv`) y en los programas de
  OpenGL. Visto en el Mac en la selección de personaje, con los dos renderizadores. Omega Ruby
  no cambia: pantallas idénticas en 21 estados. Sin prueba unitaria propia todavía.
- **Palanca.** El núcleo no escribía el circle pad en la memoria compartida del HID y la app
  convertía la palanca en cruceta (que en Mario Kart 7 no gira). Ahora la palanca física y la de
  pantalla llegan como circle pad analógico (±156 por eje, y como botones a partir de 41, según
  3dbrew "HID Shared Memory"); la cruceta física sigue siendo la cruceta. `boot` acepta
  `--stick x,y@fotograma[:fotogramas]`.
- **Copia de texturas** (comando GX 4): los anchos de línea y huecos se contaban en unidades de
  2 bytes; son de 16 (3dbrew, "GPU/External Registers"). Las copias que Mario Kart 7 hace en lo
  probado no tienen huecos, así que no cambia lo que se ve ahí.
- Pendiente en el Thor: que el usuario confirme carro y palanca en carrera (instalado, no
  probado por mí en el dispositivo); Omega Ruby con la palanca como circle pad (no probado).

## Actualización 2026-12-06 (el sistema sabe cuánto cuesta cada fotograma: Mario Kart 7 deja de llegar tarde en el Thor)

El dueño permitió leer el código de Pocket Native para sacar ideas (enmienda en ADR-013; nada se
copia, lo nuestro se escribe aquí). La primera idea aplicada usa solo una interfaz pública de
Android: los avisos de rendimiento (`PerformanceHintManager`, Android 12 en adelante).

- El hilo de emulación apunta su número de hilo y lo que tardó el trabajo de cada fotograma
  (`Session::take_work`, `Native.sessionWork`); la app lo pasa al sistema cada 50 ms con un
  objetivo de 15 ms por fotograma (`GameSession.hintLoad`). El sistema elige núcleo y frecuencia
  por lo que el juego necesita, no por lo ocupado que se vio el hilo hace un momento.
- Medido en el Thor, Mario Kart 7 desde el arranque hasta la carrera de demostración, 150 s, una
  pasada de cada una (mismos ~9040 fotogramas):

  | | fotogramas de más de 16,7 ms | velocidad en la carrera |
  |---|---|---|
  | antes | 585 (la mayoría de 17 a 19 ms) | 0,92 a 1,02 |
  | con el aviso | 14 | 1,000 |

  Una segunda pasada con el aviso, de 120 s, dio 39 (22 de ellos de 17 o 18 ms) y velocidad de
  0,997 a 1,002 en la carrera: varía entre pasadas, pero queda lejos de los 585.
- Omega Ruby con el aviso, 70 s desde el arranque hasta el título: velocidad 1,000 y ningún
  fotograma tardío (no medido dentro del juego).
- La omisión del ojo derecho ya no se apaga para siempre por tres fallos sueltos: tras 600
  imágenes bien omitidas seguidas (diez segundos) los fallos anteriores se olvidan; solo tres
  fallos cercanos la apagan (`EYE_FORGIVEN`, con prueba). No cambia lo medido arriba.

- Pendiente: Omega Ruby dentro del juego y Shovel Knight con el aviso (no medidos); consumo de batería y
  temperatura en sesiones largas (no medidos); una carrera jugada por el usuario.
- Ideas de la misma lectura aún sin escribir: saltar el dibujo de fotogramas cuando se va tarde,
  dibujar la pantalla de abajo menos veces cuando no cambia, unir dibujos seguidos de igual estado, y sombrear
  vértices en la tarjeta gráfica también en dibujos pequeños.

## Actualización 2026-12-06 (tercer juego: Super Mario 3D Land USA entra al Mundo 1-1 en el Mac)

Lo que pedía y no había, en orden:

- `mic:u` (`mic.rs`): no hay micrófono; nunca se muestrea, el evento de búfer lleno
  nunca se señala, y ganancia, alimentación y recorte se devuelven como se pusieron.
- `fs:USER` 0x0801 (Initialize), `ndm:u` 0x08/0x09 (planificador), `gsp::Gpu` 0x1E
  (prioridades internas), 0x19/0x1A (guardar y restaurar la zona de VRAM): aceptadas.
- `gsp::Gpu` 0x18 (ImportDisplayCaptureInfo): framebuffers izquierdo y derecho, formato y
  paso de cada pantalla, leídos de la memoria compartida.
- **Applets** (`apt.rs`): al elegir archivo, el juego avisa de que no hay Mii y abre el
  selector de Mii del sistema. Aquí no corre ningún applet: `PreloadLibraryApplet`,
  `IsRegistered` y `GetAppletInfo` dicen que está cargado (identificador de título y
  atributos a cero: **no es lo que dice una consola**); a la petición del búfer de captura
  (`SendParameter`, orden 2) se responde con memoria compartida del tamaño pedido;
  `StartLibraryApplet` termina al momento y despierta al título con el resultado del
  applet. Para el selector de Mii el resultado es «se eligió uno»: un Mii hecho aquí
  (`mii::stand_in_mii`: versión 3, nombre «Kitsu», todas las opciones de la cara en la
  primera) con su CRC-16. Con «cancelado» el juego vuelve a pedirlo sin fin. **El formato
  del resultado y del Mii siguen la documentación; no se han comparado con una consola.**
  Los demás applets (teclado, errores) devuelven vacío: **un juego que espere texto del
  teclado no lo tendrá. Pendiente.**

En el Mac (`boot --gl 2`, JIT, pulsando A): bienvenida, StreetPass, título, selección de
archivo, intro, mapa del mundo y **Mundo 1-1 cargado**: nivel, marcador y temporizador
corriendo, y Mario se mueve con la cruceta. No se ha terminado un nivel.

- Las sombras salían como columnas negras: el juego dibuja sus volúmenes de sombra con
  la mezcla apagada y la operación lógica «no operar» (GPUREG_LOGIC_OP = 6), solo para
  el stencil. Ahora esa operación no escribe color (`pica.rs`). **Las demás operaciones
  lógicas (borrar, invertir, y, o...) se siguen tomando como «copiar». Pendiente.**
- Un fotograma de la transición al entrar al nivel sale con un patrón de líneas de
  puntos: **sin investigar. Pendiente.**
- `KITSUNE_DRAW_LOG=1` escribe el estado de cada dibujo (mezcla, stencil, profundidad).

**En el Thor: Pendiente** (el ROM está en `/sdcard/Download/super-mario-3d-land.3ds`; el
usuario tiene que generar el port). Velocidad en el Thor: sin medir.

Omega Ruby (6 estados, 300 fotogramas) y la carrera de Mario Kart 7: pantallas idénticas.

## Actualización 2026-12-06 (Mario Kart 7: carrera a velocidad completa en el Thor y guardado)

**El ojo derecho no se dibuja.** Mario Kart 7 dibuja la pantalla superior dos veces por
fotograma (una por ojo, en el mismo búfer) y transfiere cada una a su framebuffer, aunque
el deslizador 3D esté a cero. Aquí solo se muestra el izquierdo. El juego pide la
transferencia cuando ya ha dibujado, así que qué ojo es cada dibujo se deduce de los
fotogramas anteriores (`Eyes` en `gsp.rs`): tras 24 fotogramas seguidos en que a la
transferencia del ojo izquierdo le sigue una al derecho desde el mismo búfer, los dibujos a
ese búfer después de la del izquierdo se omiten (`Pica::leave_out`), y la transferencia
también. Si el juego cambia de patrón, una imagen sale sin sus dibujos (una vez) y la
cuenta vuelve a empezar; a la tercera vez no se intenta más. No va en los estados
guardados. `KITSUNE_BOTH_EYES=1` lo desactiva. Un juego que dibuje primero el ojo derecho
no se beneficia.

- Mac, carrera de demostración: 244 dibujos omitidos por fotograma; las pantallas tras 300
  fotogramas son idénticas byte a byte con y sin la omisión.
- **Thor, carrera de demostración: velocidad 0,96–1,04** (antes 0,52–0,57). Fotogramas
  lentos de 17–18 ms (antes 26–39): listas 7, sombreador de vértices 2–3, preparación 5,
  dibujo 2–3. Va justo: 1368 fotogramas pasaron de 16,7 ms en unos 3 minutos, casi todos
  por 1 ms. Batería a 24,0 °C al medir. **Una carrera jugada, con más karts en pantalla o
  una sesión larga: Pendiente.**
- Omega Ruby: no dibuja dos ojos en los estados mirados (la omisión no se activa); 8
  estados tras 300 fotogramas, pantallas idénticas a las de antes.
- La memoria del framebuffer derecho queda sin actualizar. Ningún juego visto la lee.

**Guardado.** En el Thor, al segundo arranque el juego decía que sus datos estaban
corruptos y los borraba. Abre sus archivos con la opción de crear (quedan vacíos) y los
escribe enteros; aquí una escritura más allá del final se rechazaba, así que nunca se
guardó nada (el archivo de guardado tenía 141 bytes). Ahora una escritura más allá del
final alarga el archivo (`savedata.rs`). **Si la consola deja crecer así también un archivo
creado con tamaño no se sabe.** Comprobado en el Mac (dos arranques seguidos, el segundo
no formatea) y en el Thor (tras aceptar el borrado del guardado roto, al reabrir ya no
avisa; 41 525 bytes).

`KITSUNE_HOST_WHY=1` cuenta cada 5000 dibujos quién sombreó sus vértices y por qué. En la
carrera: 9 de cada 10 dibujos son de menos de 192 vértices y se sombrean en la CPU.

## Actualización 2026-12-06 (Mario Kart 7 y Shovel Knight arrancan)

Dos juegos más, además de Omega Ruby. Lo visto y lo medido, por separado para Mac y Thor.

**Mario Kart 7 (USA Rev 1).** Lo que faltaba tras lo de abajo:

- Archivo de sistema de los Mii (`0004009b00010202`): el usuario no tiene consola de la
  que sacarlo, así que `mii.rs` monta uno propio con un `CFL_Res.dat` de 256 bytes a cero.
  Basta para que el juego siga. **Qué pasa cuando el juego dibuja un Mii con esos datos
  no se sabe. Pendiente.**
- `cecd:u` (`cecd.rs`): da los dos eventos que pide (0x0F, 0x10) y un estado en reposo
  (0x0E devuelve 1: **valor supuesto**); el resto responde éxito.
- `y2r:u`: si el título cierra el evento de fin de transferencia y lo vuelve a pedir, se
  crea otro en vez de devolver un identificador muerto.
- Transferencia de pantalla con el bit 16 (origen en bloques de 32x32): se acepta; sigue
  rechazado junto a los bits 1 o 5. El registro 0x11B no se modela.
- Sin hacer y sin efecto visible: APT 0x46 (Wrap), `OpenArchive` del archivo 0x6, archivo
  0x7 vacío.

En el Mac (`boot`, intérprete y JIT, pintor por software y GL): aviso de los Mii, menús,
elección de piloto y kart, y carrera en Circuito Toad. Los primeros fotogramas tras
«Start Race?» salen en blanco. En el Thor: arranca, menú a velocidad 1,000; **la carrera de
demostración se ve bien pero va a 0,52–0,57 de velocidad** (fotogramas de 26–39 ms: listas
16, sombreador de vértices 10, preparación 12–14, dibujo 5; tarjeta gráfica al 11 %). El
freno es la CPU, no la tarjeta. **Pendiente.** Una carrera jugada por el usuario en el
Thor: **Pendiente.**

**Shovel Knight (USA).**

- `svc 0x2B` (GetProcessInfo): tipos 0 y 2 (memoria usada) y 20 (desplazamiento de la
  memoria lineal); otro tipo se registra y devuelve error de enumerado.
- `OpenFileDirectly` sobre el propio título con selector 5 (RomFS de la actualización):
  sin actualización instalada da el RomFS del juego. Los selectores desconocidos devuelven
  «no encontrado» en vez de error de cabecera.
- `hid`: las marcas de tiempo de la cabecera del mando solo cambian cuando el índice
  vuelve a 0; el lector del SDK calcula con ellas cuántas entradas nuevas hay.

En el Mac (GL): título, perfil, nombre, introducción y primer nivel jugable. La franja
superior del marcador se ve casi negra con pocos elementos: **sin investigar. Pendiente.**
En el Thor: título y perfil a velocidad 1,000, tarjeta gráfica al 6 %. **Dentro de un
nivel en el Thor: Pendiente.**

**Omega Ruby.** 16 estados tras 300 fotogramas y 4 con pulsaciones dan pantallas idénticas
byte a byte a las de antes. Los estados guardados anteriores cargan (`cecd` acepta no
tener datos); su huella cambia por los servicios nuevos y la cabecera del mando.

Sesiones largas y calor con los dos juegos nuevos: **Pendiente.**

## Actualización 2026-12-06 (primer intento con otro juego: Mario Kart 7 USA Rev 1)

Generar el port en el Thor funciona (comprobación, copia, 1,5 MB de sombreadores previstos,
carátula). **No arranca todavía.** En el Mac (`boot`), lo que pedía y no había:

- Servicios `am:app` y `nim:aoc`: ahora son puertos que responden éxito sin datos
  (`stub.rs`). De `nim:aoc` usa la orden 0x21; de `am:app` solo pide la sesión.
- `APT:SetAppCpuTimeLimit`/`GetAppCpuTimeLimit` (0x4F/0x50): se recuerda el porcentaje; no
  cambia la planificación de hilos. No va en los estados guardados.
- `hid:USER` 0x15–0x17: coeficiente del giroscopio (14,375), parámetros de calibración
  (cero 0, ±6700: **supuestos, sin comprobar con una consola**) y volumen (0x3F).

Con eso crea diez hilos, registra el cliente gráfico y lanza la primera orden GX. **Se para
en el archivo de sistema de los Mii** (título `0004009b00010202`, acceso por título de
`fs:USER`, orden 0x0803): no está instalado y el juego lanza un error fatal. Es un archivo
de Nintendo: como la fuente compartida, tiene que salir de la consola del usuario; aún no
hay forma de importarlo. **Pendiente.** Lo que haya después no se ha visto.

Los estados guardados por versiones anteriores cargan; su huella cambia (dos servicios más
en el estado, 45 bytes) pero las pantallas de cuatro estados de Omega Ruby tras 120
fotogramas son idénticas byte a byte.

## Actualización 2026-12-05 (sonido: volumen maestro, filtros y mezclas auxiliares; app: animación al generar)

**Sonido.** El DSP aplica ahora lo que faltaba de la mezcla: las ganancias de cada entrada a
las tres mezclas (principal y dos auxiliares, cuatro canales cada una), los dos filtros por
entrada (un polo y dos polos, en coma fija), el volumen maestro y los de retorno de las
auxiliares, el paso de una mezcla auxiliar por la aplicación cuando lo pide, la salida a un
solo altavoz y el modo de recorte. Siguen sin hacerse los efectos propios del DSP (retardo,
reverberación), el envolvente y el compresor.

- En las cuatro escenas miradas (título, Villa Raíz, combate, camión) el juego deja el
  volumen maestro en 1,0 y no usa filtros ni mezclas auxiliares, así que ahí **no cambia
  nada**: el WAV de 600 fotogramas de cada una es idéntico byte a byte al de antes. Los picos
  que saturaban en el camión son del propio juego (pide recorte por saturación).
- Las posiciones de estos campos en la configuración del DSP y el orden de los coeficientes
  de los filtros se comprueban solo con pruebas propias (5 nuevas): **ninguna escena del
  juego vista los usa, y no se ha escuchado contra una consola. Pendiente.**
- La música del título se dio por corregida el 2026-12-04 con medidas en el Mac; en el Thor
  no se ha medido ni escuchado: **Pendiente**.

**Animación al generar un port.** Mientras se genera, un cartucho en blanco flota, se llena
de gris de abajo arriba con el avance, le pasa un brillo y suben chispas a los lados
(`Forge.kt`); su etiqueta es la carátula del juego desde el principio: al elegir el archivo
se lee el código del juego de su cabecera (`productCodeOf`), se baja la carátula (si la
opción de carátulas está activa; solo sale del dispositivo ese código) y se guarda en el
port en cuanto existe. La carátula también se llena: gris y pálida por encima de lo hecho,
a color por debajo. Al terminar se asienta con un rebote. Visto en el Thor: carátula puesta
a los 3 s de elegir el archivo. La pantalla no se apaga mientras
se genera. Un port generado otra vez conserva la carátula y los programas enlazados.

Generar un port desde la app, visto en el Thor (dos veces): copia y lectura de sombreadores
en unos 30 s; compilar los 2.390 programas, **unos 10 min con la caché del controlador
vacía** (los 214 de vértices, unos 3 s cada uno; la pantalla se apagó a mitad, antes de este
cambio) y 81 s con la caché llena. Los 165 s medidos antes eran con la caché del controlador
a medias.

## Actualización 2026-12-05 (app: el cartucho entra en la ranura al abrir un juego)

Al abrir un juego desde la biblioteca la app muestra su cartucho, con la carátula como
etiqueta, que baja y entra en una ranura (`Insert.kt`, `INSERT_MILLIS` = 950 ms). El juego
se abre mientras tanto, y si tarda menos se espera a que acabe la animación. Visto en el Thor
(capturas de la pantalla de arriba al reanudar). En un dispositivo de dos pantallas solo la
de arriba la muestra.

## Actualización 2026-12-05 (tirones: los programas de la tarjeta gráfica se guardan en el port)

Probando en el Thor desde un port recién generado el juego daba tirones: ventanas de 2 s al
30-65 % de velocidad, con el sonido roto. Con un registro nuevo (`KITSUNE_HITCH_LOG`: cada
cuadro que tarda más de lo que dura en la consola dice en qué se fue el tiempo) la causa
salió a la primera: **enlazar programas en el controlador del Adreno, unos 90 ms cada uno**
(en el Mac eran 1 a 6 ms). Al reanudar un estado, un solo cuadro tardó 1981 ms, 1925 de
ellos enlazando 21 programas.

- `kitsune-gl` guarda cada programa enlazado en un archivo, tal como lo devuelve el
  controlador, y lo recupera la próxima vez (`Renderer::keep_programs`). La app los deja en
  la carpeta del port (`programs/`). El nombre del archivo es una suma del código fuente,
  del controlador y de esta versión del renderizador; un archivo que el controlador
  rechaza se borra y se hace de nuevo.
- Medido en el Thor, mismo estado reanudado dos veces: primer cuadro 1981 ms → 76 ms;
  enlazar los 21 programas 1925 ms → 11 ms. Ocupan 356 KB.
- La primera vez que aparece un programa seguía costando esos 90 ms: jugando, al empezar
  un combate hubo cuadros de 1300, 1978 y 514 ms, casi todo enlazando. Ahora los programas
  nuevos se enlazan en dos hilos aparte, cada uno con un contexto que comparte los objetos
  del renderizador (`kitsune-gl`, `compiler.rs`, `Renderer::link_in_background`), y mientras
  uno no está listo **sus dibujos no se hacen**: algo puede tardar unas décimas en verse la
  primera vez, en vez de pararse todo. Solo la app lo activa (`KITSUNE_LINK_HERE` lo
  desactiva); la herramienta de desarrollo sigue enlazando en el sitio, porque lo que se
  dibuja así depende del tiempo y no se puede comparar.
- Medido en el Thor, mismo estado reanudado **sin nada guardado**: primer cuadro 61 ms (antes
  1981) y velocidad 1,0 desde el primer intervalo de 2 s (antes 0,03). Imagen mirada después:
  correcta; los 21 programas quedaron guardados. Jugando por transiciones nuevas: **Pendiente**.
- El perfil de `kitsune-gpu` tiene etapas nuevas (enlace de programas, subida de texturas,
  dibujo en la tarjeta, lectura de archivos del juego).

**El port guarda también el código fuente de cada programa.** Un programa enlazado solo
sirve para el controlador que lo enlazó: tras actualizar el sistema o la app habría que
encontrarlos todos otra vez jugando. Ahora, junto a cada programa enlazado
(`programs/<controlador y versión>/`), el port guarda su fuente (`programs/src/`), que no
depende del controlador. Al abrir el juego, los fuentes que este controlador aún no ha
enlazado se enlazan todos antes del primer cuadro, en los dos hilos de enlace
(`Renderer::link_kept_sources`), y la app lo dice mientras dura ("Compilando sombreadores:
N de M…"). Los programas enlazados de otro controlador se borran; un fuente que no se usa en
90 días, también. El fuente sale del juego: se queda en el dispositivo, como el port.
Prueba en `kitsune-gl` (se borran los enlazados, se conservan los fuentes y se vuelven a
enlazar sin dibujar nada).

Medido en el Thor (`KITSUNE_HITCH_LOG` lo dice en el registro), reanudando un estado con sus
21 fuentes en el port y ningún programa enlazado: recién instalada la app, **2059 y 2211 ms
para los 21** (dos veces), con el aviso "Compilando sombreadores: 7 de 21…" visto en
pantalla; después el primer cuadro tarda 65-69 ms y la velocidad es 1,0 desde el primer
intervalo. Sin reinstalar, borrando solo los enlazados: 34 ms, porque el controlador tiene
además su propia caché, que la instalación vacía. Son unos 100 ms por programa aun con dos
hilos: en este controlador los dos hilos apenas se reparten el trabajo. Con los programas de
una partida larga y tras una actualización real del sistema: **Pendiente**.

**¿Se pueden preparar los programas sin jugar? (investigación, nada preparado aún).** Lo
que la tarjeta enlaza no está en el cartucho: sale de combinar el sombreador de vértices del
juego con la configuración de cada material. Mirado en el volcado de prueba con una
herramienta nueva (`material_scan`, en `kitsune-formats`, con lectores nuevos de archivos
GARC y de compresión LZ11):

- 655 archivos, 51.441 piezas tras desempaquetar (21.218 comprimidas), 4,7 GB mirados en
  25 s en el Mac de desarrollo.
- Los modelos guardan **listas de órdenes gráficas tal cual**: unas 26.400 de material
  (combinadores, mezcla, prueba alfa, y en 21.000 también las unidades de textura), y unas
  686.000 órdenes de dibujo de malla con su formato de vértices y sus constantes
  booleanas. 7 de las 8 configuraciones de combinador que usa el combate de prueba están
  ahí.
- **No están** en esas listas, porque las escribe el código del juego al dibujar: qué
  sombreador de vértices usa cada modelo y la configuración de luces (`0x1C4`, cuántas
  luces). Sí está la selección de tablas de luz (`0x1D0`-`0x1D2`).
- Muestra de lo que el juego pide de verdad (54 estados locales, 90 cuadros cada uno): 131
  programas, 35 sombreadores de vértices distintos y 88 de fragmentos, 60 de ellos sin luz.
  Cada fragmento va con uno o dos de vértices: no hay que multiplicar unos por otros.

**Primera medida (etapa 1: programas de fragmentos, sin ejecutar el juego).**
`kitsune-gpu` tiene un módulo nuevo (`pica::foresee`) que busca esas listas en una pieza de
archivo, las pone en los registros y hace escribir el programa con el mismo código que usa
al dibujar, así que el texto sale idéntico o no sale. La herramienta `foresee`
(`kitsune-hle`) lo pasa por el cartucho entero y lo compara con lo que el juego pidió
(`KITSUNE_RECORD_PROGRAMS` en `boot` lo deja escrito; `Renderer::record_programs`).

- Cartucho de prueba: 28.682 materiales, 1.494 programas de fragmentos distintos, 7 s en el
  Mac de desarrollo.
- Muestra (los mismos 54 estados, 90 cuadros): 129 programas pedidos. **Sin luz**: salen
  idénticos 22 de 29 de los modelos (vértices en la tarjeta) y 11 de 42 de los dibujos
  pequeños. **Con luz**: 12 de 58 suponiendo una sola luz y la configuración más común; si
  se compara dejando fuera el bloque de luces, coincidirían 25 de 38 en modelos y 12 de 20
  en pequeños.
- De paso: las entradas de un combinador que su función no lee ya no cuentan (dos etapas
  que solo diferían en eso daban dos programas distintos). Mismas sumas de estado en L7 y
  combate.
- Lo que no sale: (1) la luz, porque el juego la configura al dibujar (7 combinaciones de
  `0x1C2`-`0x1C4` y 21 con las tablas en la muestra) y no está en las listas; (2) dibujos que
  no vienen de modelos con listas: interfaz (1.384 diseños `CLYT`), `CGFX` (3.305, guardan
  cada etapa suelta) y efectos que arma el programa (contornos, posprocesado; en el código
  ejecutable no hay listas de material).

**Etapa 2: el programa de fragmentos ya no depende de la escena.** Cuántas luces hay y de
qué tipo, qué tablas se leen y cómo, dónde está el mapa de relieve, y si hay niebla y de
qué clase, eran texto del programa; ahora son valores (72 en el arreglo de uniformes para
las luces, 2 para la niebla) y el texto es el mismo en cualquier escena. Así un material da
como mucho dos programas (con luz y sin ella), que es lo que `foresee` genera.

- Imagen: 51 de los 54 estados locales dan la misma suma de estado que antes tras 60
  cuadros; los 3 de la pantalla de título difieren en 33 píxeles de 691.200, en un nivel de
  255 (redondeo del compilador de la tarjeta). L7 y combate, píxel a píxel iguales.
- Acierto con la misma muestra (ahora 122 programas pedidos, antes 129): **78 de 122**. En
  modelos (vértices en la tarjeta) 53 de 65; en dibujos pequeños 25 de 57. El cartucho da
  2.176 programas de fragmentos distintos.
- Coste en el AYN Thor (una medición de 10 s de cada, mismo estado, antes → después):
  combate, tarjeta gráfica ocupada 10,0 % → 12,0 %, CPU 61 % → 60-62 % de un núcleo; L7,
  8,6 % → 9,6 % y 57 % → 58 %. Velocidad 1,0 en ambos. Temperatura en sesión larga:
  **Pendiente**.

**Etapa 3: sombreadores de vértices.** Están en el cartucho como archivos de sombreador
(`DVLB`, 291, muchos dentro de los propios modelos): instrucciones, descriptores, punto de
entrada y a dónde va cada salida. `foresee` los lee y los traduce con el mismo traductor
que al dibujar. Lo que elige qué instrucciones corren son las constantes booleanas, que
están en la lista de dibujo de cada malla, y una constante entera que el juego pone al
dibujar (cuántas luces: una o dos en la muestra).

- Con las constantes de las mallas del mismo archivo que el sombreador: 168 programas
  distintos, y salen 10 de los 32 que la muestra pidió. La malla y su sombreador suelen
  estar en archivos distintos.
- Con las constantes de todas las mallas del cartucho, con una luz y con dos: 2.437
  programas distintos (1,5 s), y salen **los 32 de 32**. Sobran muchos: no se sabe qué
  malla usa qué sombreador.

Un programa enlazado es un par (vértices, fragmentos), y sin saber qué malla va con qué
sombreador los pares posibles son demasiados (2.437 × 2.176). Dos salidas: leer en los
modelos qué sombreador nombra cada material, o enlazar vértices y fragmentos por separado
(programas separables de OpenGL ES 3.1) y juntarlos al dibujar, con lo que bastaría
compilar unos y otros una vez (unos 4.600). La segunda no depende del formato del juego,
pero había que medir en el Thor qué cuesta juntar un par por primera vez.

**Medido en el AYN Thor** (`separable`, ejemplo de `kitsune-gl`, lanzado desde `adb shell`
con los 80 programas de dos sombreadores de la muestra; dos pasadas con el mismo
resultado, salvo décimas):

| | cada uno | peor |
|---|---|---|
| Programa entero (como hoy) | 34,5 ms | 271 ms |
| Sombreador de vértices enlazado solo (13) | 82,5 ms | 185 ms |
| Sombreador de fragmentos enlazado solo (62) | 4,1 ms | 14 ms |
| Primer dibujo con un par ya visto, juntado | 0,4 ms | 6 ms |
| Primer dibujo con un par nunca visto (154) | 0,4 ms | 0,8 ms |

Juntar un par no cuesta nada medible: no hay enlace escondido. Lo caro es el sombreador
de vértices (texto largo); el de fragmentos, que es el que más varía, cuesta 4 ms. Con esto
el camino es enlazar por separado: en el port cabrían los ~2.200 de fragmentos (unos 10 s)
y los de vértices (minutos, o menos si sus constantes booleanas pasan a ser valores), y al
jugar un material nuevo costaría 4 ms en vez de 35-270.

**Hecho: el renderizador enlaza cada etapa por separado.** Donde hay tuberías de programas
(OpenGL 4.1, OpenGL ES 3.1 o posterior) cada dibujo se hace con tres programas enlazados
cada uno por su cuenta y unidos en una tubería: el de vértices (el fijo de los dibujos que
sombrea el procesador, o uno traducido del juego), el que lleva los cuaterniones al mismo
lado (uno solo, compartido, para las mallas iluminadas) y el de fragmentos. El port guarda
un binario y una fuente por etapa, ya no por par; los guardados como pares se descartan
solos al abrir el juego. Donde no hay tuberías (OpenGL ES 3.0, el emulador de Android) se
sigue enlazando un programa entero por dibujo, con los vértices sombreados por el
procesador. La medición de prueba (`trial_separable`) se retiró: lo que medía es ahora el
propio renderizador.

Lo que costó, todo visto en el Thor (Adreno 740) y nada en el Mac:

- *Un programa suelto no puede estar en dos tuberías.* Con el mismo objeto de programa
  montado en varias tuberías el controlador dibuja mal aquí y allá (triángulos negros en un
  cartel, la textura del jugador hecha ruido, la hierba alta deshecha, el fondo del combate
  a bloques), distinto de un arranque a otro. No lo arreglan las posiciones explícitas de
  las variables entre etapas, ni fijar los uniformes de otra manera, ni volver a montar la
  tubería en cada dibujo. Lo arregla que cada tubería tenga objetos propios: se copian del
  enlazado con lo que el controlador devuelve de él (`glGetProgramBinary` y
  `glProgramBinary`), que no recompila nada. En OpenGL de escritorio se comparten.
- *El primer dibujo con un par espera a los hilos que enlazan.* El controlador hace de uno
  en uno el trabajo de compilar: mientras los hilos de fondo enlazan, el primer dibujo con
  un par nuevo se quedaba 45-195 ms esperando (fotogramas de hasta 0,3 s). Ahora ese primer
  dibujo se omite hasta que los hilos terminan.
- *Los programas de fragmentos deben declarar todas las entradas*, las lean o no: enlazado
  aparte, lo que no se declara igual en las dos etapas llega indefinido (las pruebas de
  `kitsune-gl` lo hacían mal; los programas generados ya lo cumplían).

Comprobado: en el Mac, los 54 estados locales dan el mismo estado tras 60 fotogramas que
antes del cambio y las capturas de 5 de ellos a 300 fotogramas son iguales byte a byte (L7
`35688ee27a008880` y combate `3e5408f445406cef` a 600, como siempre). En el Thor, mirando la
pantalla en cuatro estados (ruta con cartel, combate, hierba alta, ruta 104), en frío y con
los programas ya guardados: igual que la versión anterior.

Medido en el Thor (2x, mismos estados que arriba):

| | antes (pares) | ahora (etapas) |
|---|---|---|
| Ruta con cartel: velocidad | 1,0 | 1,0 |
| Ruta con cartel: CPU (un núcleo) | 60-62 % | 62 % |
| Ruta con cartel: GPU ocupada | 12,0 % | 13,3 % |
| Combate (L7): CPU / GPU | 58 % / 9,6 % | 60 % / 10,3 % |
| Escena nueva sin nada guardado: peor fotograma | 61 ms | 33-55 ms |
| Escena nueva sin nada guardado: hasta verse entera | unos 2 s | 2,3 s (26 programas) |

Cuesta, pues, un punto de GPU y uno o dos de CPU. La escena nueva tarda lo mismo en
completarse porque lo caro son los programas de vértices (unos 85 ms cada uno, y el
controlador no los enlaza en paralelo): eso es lo que desaparece cuando se compilen al
generar el port. Temperatura en sesión larga y partida real por escenas nuevas: **Pendiente**.

**Hecho: el port prevé sus programas y los compila antes de jugar.**

- *Un solo texto por sombreador de vértices.* Las constantes booleanas, que eligen qué
  instrucciones corren, eran texto del programa (un programa por cada combinación de cada
  malla); ahora son un valor (`bools`) que el programa prueba. Un sombreador que no se puede
  escribir así (un salto hacia atrás que sus constantes nunca toman) se sigue escribiendo
  para las constantes que tiene. El cartucho de prueba pasa de **2.437 programas de vértices
  previstos a 107**. Imagen en el Mac: los 54 estados locales dan el mismo estado tras 60
  fotogramas y las capturas de 8 de ellos a 300 fotogramas son iguales byte a byte.
- *Al generar el port* se leen los archivos del juego y se escribe `foretold.bin` (9 MB en
  el de prueba: 107 programas de vértices y 2.176 de fragmentos), y después se enlazan para
  el controlador del dispositivo (`port::compile`), con dos etapas nuevas en la pantalla de
  generación ("Leer los sombreadores del juego", "Compilar los sombreadores"). Generar un
  port desde la app con estas etapas: **Pendiente** (probado en el Mac con la prueba del
  volcado real, que también los enlaza).
- *Al abrir un juego* se enlaza lo previsto que el controlador aún no tenga (tras una
  actualización, todo otra vez), con el aviso "Compilando sombreadores: N de M…". Un port
  anterior, sin `foretold.bin`, lo escribe la primera vez ("Leyendo los sombreadores del
  juego…"). Salir a mitad no pierde lo ya enlazado.

Medido en el AYN Thor con el port que ya había (sin `foretold.bin`):

| | |
|---|---|
| Leer los archivos del juego (una vez) | menos de 25 s |
| Enlazar 2.374 programas, primera vez | 165 s en total con la lectura |
| Enlazar 2.390 tras borrar los guardados | 149 s |
| Espacio de los programas enlazados | 23 MB |
| Abrir después | sin espera |

Con solo lo previsto en el port (carpeta de programas borrada y vuelta a enlazar), al cargar
diez estados locales el juego pidió además: 21 programas en la escena reanudada, 4 en
combate, 6 en L7, ninguno en otros cuatro, 2 en Villa Raíz y 24 en el título y en el vídeo
de entrada. Peor fotograma al cargar cada estado: 39 a 89 ms (ya no hay segundos de
enlace). Lo que falta es lo que no viene en listas de material: interfaz, `CGFX`, efectos.
Velocidad 1,0 en los seis estados medidos; coste del sombreador de vértices único, misma
medición de 10 s: combate (ruta con cartel) CPU 62 % → 62 %, GPU 13,3 % → 14,0 %; L7 60 % →
59 % y 10,3 % → 11,1 %. Imagen mirada en seis estados: correcta. Temperatura en sesión
larga y partida real por escenas nuevas: **Pendiente**.

Queda leer lo que no viene en listas (interfaz, `CGFX`, efectos).

**Ajustes del juego que no se aplicaban.** En un dispositivo de dos pantallas la app enviaba
siempre una pantalla del juego a cada display e ignoraba el diseño elegido y los controles
táctiles. Ahora el diseño tiene un valor "Automático" (por defecto: una pantalla por display
si hay dos, apiladas si no) y cualquier otro se respeta también con dos displays, con el
juego entero en uno de ellos; los controles táctiles en "Siempre" se muestran. Comprobado
en el Thor mirando la pantalla (apiladas, 1x, controles siempre). La resolución interna sí
se aplicaba ya. `settings.json` guarda ahora el diseño por nombre (`screens`); el valor
antiguo (`layout`) se ignora y queda en "Automático".

Los caminos de escritorio (Mac) quedan solo como herramienta de desarrollo y de pruebas: lo
que cuenta es lo medido en el dispositivo.

## Actualización 2026-12-05 (¿guardar el código traducido en el port? Medido: no hace falta)

Se pensó guardar en el port el código nativo que el traductor genera durante la sesión, para
no traducirlo en cada arranque. Antes de hacerlo se midió lo que cuesta traducir
(`kitsune-jit`, contadores nuevos `Stats::translating` y `Stats::discarded`, que
`examples/boot.rs` imprime con `--state-hash`). En el Mac de desarrollo:

| Recorrido | Bloques | Veces que se descartó todo | Tiempo traduciendo |
|---|---|---|---|
| Arranque en frío hasta el título (1500 cuadros) | 22 590 | 10 | 14 ms |
| Un minuto desde L7 / combate / Villa Raíz / elección de inicial | 6 400 a 9 300 | 0 | 5 a 8 ms |

Son milésimas de segundo repartidas en toda la sesión: guardarlo no ahorraría nada que se
note y añadiría el riesgo de reutilizar código que ya no corresponde. No se implementa
(ADR-016). En el Thor está **Pendiente** de medir; aunque fuera varias veces más lento
seguiría por debajo de una décima de segundo.

También se miró, solo en el Mac, lo otro que ocurre la primera vez que aparece algo: enlazar
los programas de la tarjeta gráfica. De 10 a 16 programas por escena, 1 a 6 ms cada uno
(13 a 60 ms en total). En el Thor, con otro controlador, **Pendiente**.

## Actualización 2026-12-05 (calor: los búferes de vértices van a la tarjeta tal cual)

En los dibujos que sombrea la tarjeta, el hilo de emulación ya no convierte cada vértice a
registros en coma flotante. Se copian los bytes de los búferes de vértices del juego (del
vértice más bajo al más alto del dibujo) y se le dice a la tarjeta dónde está cada registro
y cómo está guardado (bytes con o sin signo, enteros de 16 bits, flotantes; de 1 a 4
números). La tarjeta los pasa a flotante y completa los componentes que faltan con 0, 0, 1,
como la consola. Un atributo fijo es un solo valor para todo el dibujo. Si algún número no
empieza en un múltiplo de su tamaño, o el dibujo no viene de búferes, se sigue como antes
(`kitsune-gpu`: `RawVertices`, `HostInputs`; `kitsune-gl`; ADR-019).

AYN Thor, 5 s, `simpleperf stat`, una medición de cada (antes = commit anterior):

| Escena | Antes | Ahora |
|---|---|---|
| Combate, toda la app | 7,9 mil M de ciclos (67 % de un núcleo) | 6,9 (59 %) |
| Combate, hilo de emulación | 6,1 | 5,3 |
| Mundo (L7), toda la app | 60 % de un núcleo | 56 % |
| Elección de inicial | 77 % | 71 % |

Velocidad 1,0 en las tres. Imagen mirada en el dispositivo en L7 y en la elección de
inicial: correcta.

Comprobado en el Mac: 14 estados a 600 cuadros contra el commit anterior, las 28 imágenes
idénticas; en cuatro de ellos se contó que todos los dibujos de la tarjeta fueron por el
camino nuevo. Con `KITSUNE_HOST_VERTICES=0`, mismos hashes que en la actualización de abajo.
295 pruebas (dos nuevas).

## Actualización 2026-12-05 (calor: menos trabajo por dibujo)

Tras pasar los sombreadores de vértices a la tarjeta, lo que quedaba era trabajo fijo por
dibujo. Cuatro cambios en `kitsune-gpu`, ninguno cambia la imagen:

- **El programa de fragmentos se guarda entre dibujos** (`pica/hw.rs`, `lighting.rs`). Antes
  se escribía su texto GLSL en cada dibujo (más de la mitad del tiempo de los hilos de
  geometría). Ahora una primera pasada calcula solo una clave de lo que decide el texto y el
  texto se escribe una vez por clave. `KITSUNE_CHECK_FRAGMENTS=1` lo vuelve a escribir
  siempre y compara.
- **Los dibujos pequeños se preparan en el hilo que los emite** (64 vértices o menos, y los
  que sombrea la tarjeta; `KITSUNE_HERE_VERTICES` fija el número). Despertar un hilo, que
  además cae en un núcleo lento, costaba más que el trabajo. Los hilos de geometría quedan
  para los dibujos grandes que aún se sombrean en el procesador.
- **Reescribir los registros del búfer de color o de profundidad con el mismo valor ya no
  suelta los búferes.** El juego lo hace al principio de cada lista, y volver a tomarlos
  obliga a calcular la huella de medio megabyte de memoria cada vez.
- **El programa de vértices lleva un sello** que cambia cuando cambia algo que no sean sus
  constantes en coma flotante: dos dibujos con el mismo sello usan el mismo programa sin
  compararlo, y la copia para los hilos se hace una vez por cambio y no por dibujo.

AYN Thor, 5 s, `simpleperf stat`, una medición de cada (antes = commit anterior, la tabla de
la actualización de abajo):

| Escena | Antes | Ahora |
|---|---|---|
| Combate, toda la app | 11,0 mil M de ciclos (107 % de un núcleo) | 7,9 (67 %) |
| Combate, hilos de geometría | 3,9 | 0,27 |
| Combate, hilo de emulación | 6,4 | 6,1 |
| Mundo (L7), toda la app | 95 % de un núcleo | 60 % |
| Elección de inicial | 119 % | 77 % |

Velocidad 1,0 en las tres. Con el avance rápido (tope 2,0x): combate 2,0, mundo 2,0,
elección de inicial 1,8 a 2,05 (antes de estos cambios rondaba 1,8). Es decir, a velocidad
normal sobra margen: los 60 cuadros por segundo del juego se sostienen en estas escenas.

Comprobado en el Mac: 14 estados a 600 cuadros, con y sin `KITSUNE_HOST_VERTICES=0`, contra
el commit anterior: las 56 imágenes idénticas. Los hashes de estado sí cambian (el tercer
cambio mueve dos bytes de los 57 MB del estado de L7, entre los datos de las superficies; el
resto es igual). Nuevos, con `KITSUNE_HOST_VERTICES=0` y 600 cuadros: L7 `35688ee27a008880`,
combate `3e5408f445406cef`. 293 pruebas (una nueva, la del sello).

Sigue **Pendiente**: temperatura en sesiones largas, otros juegos, otros dispositivos.

## Actualización 2026-12-05 (calor: los sombreadores de vértices pasan a la tarjeta gráfica)

Los dibujos grandes (192 vértices o más: modelos y escenario) ya no se sombrean en el
procesador. El programa de vértices del juego se traduce a GLSL (`kitsune-gpu`,
`pica/vertex_glsl.rs`; ADR-019) y la tarjeta gráfica hace también el recorte en profundidad
y el descarte de caras. A la tarjeta llegan los registros de entrada de cada vértice distinto
y los triángulos como índices, en vez de 22 números por esquina. Los dibujos pequeños (texto,
símbolos) siguen por el camino anterior, que se conserva entero y es la referencia.

- Con iluminación por fragmento hace falta un sombreador de geometría pequeño (iguala el
  signo de los cuaterniones de cada triángulo): requiere OpenGL ES 3.2. En un contexto más
  antiguo no cambia nada.
- Un modelo se dibuja en varias pasadas que deben caer en la misma profundidad. La tarjeta
  da la misma de un programa a otro, pero no la misma que el procesador, así que si un
  programa no se puede traducir los 4096 dibujos siguientes vuelven al procesador. Se vio
  con las Poké Balls de la elección de inicial: salían con manchas oscuras hasta que el
  traductor aceptó los saltos condicionales que usa el juego.
- `KITSUNE_HOST_VERTICES=0` lo desactiva (o fija el mínimo de vértices). Los hashes de
  referencia de este documento valen con esa variable a 0: con el camino nuevo las imágenes
  ya no son idénticas bit a bit.

Comprobado en el Mac: 14 estados a 400 cuadros, camino nuevo contra el anterior: 15 de 28
imágenes idénticas y el resto difiere en 1 a 30 píxeles de 384 000 (bordes). Con la variable
a 0, mismos hashes que antes (L7 y combate a 600 cuadros). Pruebas nuevas del traductor (4)
y del renderizador en sus dos perfiles (2: posición, profundidad, recorte y descarte).

AYN Thor, 5 s, `simpleperf stat`, una medición de cada (antes = commit anterior, medido hoy):

| Escena | Antes | Ahora |
|---|---|---|
| Combate, toda la app | 20,3 mil M de ciclos (188 % de un núcleo) | 11,0 (107 %) |
| Combate, hilos de geometría | 11,1 | 3,9 |
| Combate, hilo de emulación | 8,0 | 6,4 |
| Mundo (L7), toda la app | 161 % de un núcleo | 95 % |
| Elección de inicial | sin medir | 119 % |

Velocidad 1,0 en las tres. Imagen mirada en el dispositivo en las tres escenas: correcta.

Descartado antes de esto, en el hilo de emulación: subir los vértices a un búfer continuo en
vez de pedir uno por dibujo. Con el búfer mapeado el controlador Adreno baja a velocidad 0,18;
con `glBufferSubData` va a velocidad 1,0 pero gasta más (24,0 mil M de ciclos frente a 19,6).
Se queda como estaba.

Pendiente: otros juegos y otros controladores gráficos; temperatura en sesiones largas.

## Actualización 2026-12-05 (calor: segunda pasada sobre sombreadores y órdenes gráficas)

Perfilado en el Thor (`simpleperf record`) y en el Mac (`sample`), y lo que salió de ahí:

- **Sombreadores nativos, segunda versión** (ADR-018): los temporales viven en registros
  vectoriales del procesador, las entradas y salidas se leen y escriben donde están, los
  registros de dirección se acotan una vez al fijarlos y no en cada lectura. Etapa de
  sombreado en el Mac (combate, 600 cuadros): 1776 → ~900 ms.
- **Verificación de superficies**: cada vez que se enlaza un búfer de color o profundidad
  (unas 5 veces por cuadro, 524 KB cada uno) se copiaba entero y se le calculaba el hash.
  Ahora el hash se calcula sobre la memoria donde está, en cuatro sumas paralelas, y solo se
  copia si la superficie de la tarjeta no está al día (30 % de las veces en combate).
- **Hash de texturas**: se calculaba en cada dibujo que usaba una textura con las medidas de
  una superficie; ahora una vez por textura decodificada.
- **Memoria reutilizada**: los búferes de vértices, de texturas a comparar y de triángulos
  se guardan de un dibujo al siguiente. En Android pedir memoria la rellena de ceros
  (`memset` dentro de `scudo`), así que cada petición grande costaba dos pasadas.
- **Reparto de salidas del sombreador**: tabla hecha una vez por dibujo en lugar de un
  `match` por componente y vértice. Etapa de ensamblado en el Mac: 429 → ~220 ms.

Comprobado: mismos hashes de estado e imágenes que antes (2 estados a 600 cuadros, 12 a 400,
24 imágenes); 286 pruebas; prueba nueva de que el hash por trozos coincide con el de una
pieza.

Mac, 600 cuadros de combate, una ejecución: procesador total 4.73 → 3.10 s; hilo de órdenes
gráficas 1262 → 851 ms.

AYN Thor, combate, 5 s, una medición de cada (antes = traducción de sombreadores, primera
versión): app 23.8 → 19.6 mil M de ciclos (222 % → 182 % de un núcleo); hilos de geometría
14.0 → 10.8; hilo de emulación 8.6 → 7.7. Velocidad 1.0. En el mundo (estado L7): 161 % de
un núcleo, sin medición anterior de hoy con la que comparar.

Lo que queda, por orden de peso en el Thor: el código de los sombreadores (~25 % de la app),
el hilo de emulación en órdenes gráficas (copias hacia el controlador de OpenGL, lectura de
vértices, llamadas al sistema) y el resto de los hilos de geometría (`push_triangle`,
copias). El código del juego traducido es ya solo ~7 % de la app. Temperatura en sesiones
largas: Pending.

## Actualización 2026-12-05 (calor: los sombreadores de vértices se traducen a código nativo)

Cada programa de vértices del juego se convierte en una función de código ARM64
(`kitsune-jit`, módulo `shader`; ADR-018). Las llamadas, los saltos por constantes booleanas
y los bucles se resuelven al traducir; solo quedan como saltos las comparaciones de números.
Lo que no se traduce (sombreadores de geometría, `DST`/`LIT`, saltos hacia atrás) lo sigue
ejecutando el ejecutor vectorial, que es la definición de referencia.

- Prueba aleatoria (`host_code_changes_no_result`): 3000 programas, unos 2200 traducidos,
  mismas salidas bit a bit que el ejecutor.
- Mac, volcado local: hashes de estado e imágenes idénticos a los de antes (2 estados a 600
  fotogramas, 12 estados a 400, 24 imágenes). Tiempo de procesador para 600 fotogramas, una
  ejecución, sin y con traducción: 3.97 s → 2.95 s (mundo), 7.28 s → 4.73 s (combate).
- En el juego de prueba, antes de traducir `LG2` se rechazaban 2 de 16 variantes de programa
  en combate y 6 de 20 en el mundo (entre el 18 % y el 40 % de los vértices); todas por
  `LG2`, que ya se traduce. En la pantalla de título se rechazan además 3 con `EMIT`. No se
  ha vuelto a contar después.
- AYN Thor, combate, 5 s, `simpleperf stat`, una ejecución: hilos de geometría de 46.2 a
  14.3 miles de millones de instrucciones y de 22.1 a 14.0 de ciclos; la app entera de 31.5
  a 23.8 miles de millones de ciclos, a velocidad 1.0.
- Temperatura en sesiones largas: Pendiente.
- `KITSUNE_SHADER_INTERPRET=1` desactiva la traducción (para comparar).

## Actualización 2026-12-05 (calor: sombreado de vértices vectorial)

El ejecutor de sombreadores de vértices decodifica cada instrucción una vez por dibujo y opera
sobre los cuatro números de un registro a la vez con los registros vectoriales del procesador
(ADR-017; `kitsune-gpu/src/lanes.rs`, único módulo del crate con `unsafe`). En otros
anfitriones usa la misma lógica en Rust llano; una prueba compara ambas versiones y otra el
ejecutor nuevo con el anterior sobre programas aleatorios.

Comprobado: mismas imágenes y hashes que antes (600 cuadros desde dos estados, 400 desde otros
doce).

AYN Thor (batalla, modo normal, 5 s, una medición de cada): hilos de geometría de 65,7 a 46,2
mil M de instrucciones (-30 %) y de 24,6 a 22,1 mil M de ciclos (-10 %); toda la app de 37,8 a
31,5 mil M de ciclos sumando el traductor de hoy. El juego ejecuta ~1,6 M de instrucciones de
sombreador por cuadro y lo que queda es sobre todo un salto difícil de predecir por cada una:
el siguiente paso para el calor es traducir los sombreadores a código nativo, como el código
del juego. Temperatura en sesiones largas: Pending.

## Actualización 2026-12-05 (app: carátulas descargadas)

La biblioteca muestra la carátula del juego en vez del icono de 48 píxeles ampliado. La app la
pide a GameTDB (`art.gametdb.com`) por el código de producto del juego (lo único que sale del
dispositivo), la guarda en la carpeta del port (`cover.jpg`) y, si no la hay o el ajuste
"Descargar carátulas" está desactivado, sigue mostrando el icono. La app pide ahora permiso de
red solo para esto. Comprobado en el AYN Thor con el juego de prueba. Pendiente: leer las
condiciones de uso de GameTDB antes de publicar (su web rechaza peticiones automáticas).

## Actualización 2026-12-05 (código nativo: coma flotante)

El traductor emite ya código propio para la coma flotante de precisión simple: suma, resta,
producto, división, las multiplicaciones acumuladas, raíz, valor absoluto, negación,
comparaciones, conversiones con enteros (hacia cero), `VLDR`/`VSTR`, `VLDM`/`VSTM`
(`VPUSH`/`VPOP`), movimientos con los registros enteros y la lectura de FPSCR (incluidas las
banderas de una comparación). La operación del procesador anfitrión vale como resultado solo
en el caso corriente (ningún operando denormal, resultado cero o normal); NaN, infinitos,
denormales, desbordamientos, FPSCR con modos no soportados o la unidad apagada van al
intérprete antes de cambiar nada. La doble precisión sigue en el intérprete.

De paso, la prueba aleatoria contra el intérprete:

- ahora sigue tras cada instrucción que falla (antes un fallo temprano acababa el programa y
  la cobertura real era mucho menor de lo que su comprobación daba a entender: contaba
  acumulado); compara unas 80 000 instrucciones por ejecución, con un segundo programa
  cargado de coma flotante con valores incómodos (NaN, infinitos, denormales, límites);
- destapó un pánico del intérprete: convertir a doble un entero guardado en s16-s31 leía fuera
  del banco de registros. Corregido, con su prueba en `kitsune-arm`.

Comprobado: hashes de estado e imágenes iguales a los del intérprete (600 cuadros desde dos
estados, 400 desde otros doce); 282 pruebas, fmt y clippy (Mac y Android) limpios.

Medido (Mac de desarrollo, por 200 M de instrucciones del juego, local):

| | mundo (L7) | batalla |
|---|---|---|
| intérprete | 1062 ms | 1162 ms |
| traductor, paso anterior | 458 ms | 452 ms |
| traductor, con coma flotante | 261 ms | 308 ms |

Quedan en el intérprete, dentro de los bloques, el 3-4 % de las instrucciones.

AYN Thor (batalla, modo normal, 5 s, una medición): hilo de emulación 14,0 mil M de
instrucciones y 9,1 mil M de ciclos (intérprete 23,6 / 10,8). El código del juego ya es una
parte pequeña de ese hilo; lo que pesa es dibujar (`Pica::draw`, copias de memoria) y, sobre
todo, los hilos de geometría (65,7 mil M de instrucciones, 24,6 mil M de ciclos). Velocidad
percibida, sonido y temperatura en sesiones largas: Pending.

## Actualización 2026-12-05 (código nativo: transferencias de varios registros y saltos por registro)

El traductor (`kitsune-jit`, ADR-016) ya no deja al intérprete:

- las transferencias de varios registros (LDM/STM: entradas y salidas de función), cuando todo
  cae en una página ya conocida; si no, o si el registro base es raro, sigue yendo al intérprete;
- los saltos a lo que guarda un registro (BX/BLX y la carga del PC desde la pila), con cambio a
  Thumb incluido (el bloque termina y Thumb sigue en el intérprete);
- las cargas y guardados con desplazamiento por registro, las cargas con signo y las cargas de
  constantes relativas al PC.

Comprobado: la prueba aleatoria contra el intérprete cubre ahora estas formas (300 rondas);
los hashes de estado tras 600 cuadros desde dos estados y tras 400 desde otros doce, y las 24
imágenes, son los del intérprete; 280 pruebas, fmt y clippy (Mac y Android) limpios.

Medido (Mac de desarrollo, tiempo por 200 M de instrucciones del juego, local):

| | mundo (L7) | batalla |
|---|---|---|
| intérprete | 1060 ms | 1142 ms |
| traductor, paso anterior | 554 ms | 585 ms |
| traductor, este paso | 458 ms | 452 ms |

Instrucciones que aún pasan por el intérprete desde dentro de un bloque: sobre todo coma
flotante (VFP), que es lo siguiente.

AYN Thor (batalla, modo normal, 5 s, `simpleperf stat`, una medición): hilo de emulación
16,2 mil M de instrucciones y 9,4 mil M de ciclos (paso anterior 18,0 / 9,9; intérprete
23,6 / 10,8). Los hilos de geometría siguen siendo lo que más trabaja (65,8 mil M de
instrucciones, 25,6 mil M de ciclos): el calor viene sobre todo de ahí. Velocidad percibida,
sonido y temperatura en sesiones largas: Pending.

## Actualización 2026-12-05 (código nativo: bloques enlazados y memoria sin llamadas)

- **Qué cambió.** Dos cosas en `kitsune-jit`. (1) Una salida de bloque que siempre continúa
  en la misma dirección salta directamente al bloque siguiente la primera vez que se toma,
  sin volver a Rust; lo que queda del turno viaja en un registro del procesador y un bloque
  no empieza si no cabe, así que los turnos siguen acabando donde los acaba el intérprete.
  (2) Las cargas y guardados traducidos miran una lista de páginas en el contexto y acceden
  a la memoria del juego directamente; solo llaman a Rust la primera vez que tocan una
  página, cuando el acceso cruza dos, o cuando la página tiene código o hay algo vigilando
  la memoria (`AddressSpace::host_page` dice cuándo se puede).
- **Código que cambia.** Medido: la época de código no cambia ni una vez en 600 fotogramas
  de juego; cuando cambia se descarta toda la traducción.
- **Comprobado (Mac, local).** La prueba de programas aleatorios sigue pasando; hashes y
  pantallas de los catorce estados, iguales a los del intérprete.
- **Medido (Mac, local, 200 millones de instrucciones del juego).** Exterior: intérprete
  1061 ms, traducido 554 ms. Combate: 1176 ms y 585 ms. Es 1,9-2,0 veces más rápido (la
  versión anterior, 1,4).
- **Medido (AYN Thor, local, combate a velocidad normal, 5 s).** Hilo de emulación: 18,0
  miles de millones de instrucciones y 9,9 de ciclos (intérprete: 23,6 y 10,8). El perfil
  de ese hilo dice por qué baja poco: el código del juego es ya solo un tercio de sus ciclos
  (9 % código traducido, 22 % instrucciones que aún pasan por el intérprete y la búsqueda
  de bloques); el resto es preparar los dibujos (`Pica::draw` 11 %, copias de memoria 13 %),
  el núcleo y el controlador gráfico.
- **Qué falta.** Lo que aún pasa por el intérprete (coma flotante 17 % de las instrucciones,
  transferencias de varios registros 4 %, saltos por registro 2 %). Y, para el calor, lo
  que más pesa sigue fuera de este hilo: los seis hilos de vértices suman tres veces más
  trabajo que él.

## Actualización 2026-12-05 (el código del juego se traduce a código nativo: primera versión)

- **Qué hay.** Un crate nuevo, `kitsune-jit` (ADR-016), traduce el código ARM del juego a
  código ARM64 del equipo mientras se juega: la primera vez que la ejecución llega a una
  dirección se traduce el tramo que empieza ahí (un bloque, hasta un salto) y desde entonces
  el procesador ejecuta la traducción. No se usa ningún compilador externo ni código de otro
  emulador: el ensamblador, el traductor y la memoria ejecutable son propios. Sustituye al
  plan de ADR-005 (meter un compilador de C en la app).
- **Cómo se mantiene correcto.** El intérprete sigue siendo la definición. Un bloque hace lo
  mismo, en el mismo orden y sobre la misma estructura `Cpu`, ejecuta un número entero de
  instrucciones y dice cuántas, así que los turnos de los hilos son los mismos y un estado
  guardado no depende de quién lo ejecutó. Lo que el traductor aún no conoce lo ejecuta el
  intérprete desde dentro del bloque. Esta versión traduce: operaciones de datos con
  inmediato o registro desplazado por constante, cargas y guardados de palabra, byte y media
  palabra con desplazamiento constante, y saltos. Coma flotante, transferencias de varios
  registros, saltos por registro y Thumb siguen en el intérprete (un 26 % de las
  instrucciones en las dos escenas medidas).
- **Comprobado (Mac, local).** Prueba nueva: programas aleatorios (con accesos que fallan y
  turnos de todas las longitudes) dejan los mismos registros, banderas, memoria y cuentas
  que el intérprete; un fallo metido a propósito en el traductor la hace fallar. Con el
  volcado local, los hashes de estado y las pantallas tras 600 fotogramas desde dos estados
  y tras 400 desde otros doce son los del intérprete.
- **Medido (Mac, local).** Tiempo del hilo en ejecutar 200 millones de instrucciones del
  juego: exterior 1082 ms con el intérprete, 750 ms traducido; combate 1155 ms y 829 ms
  (1,4 veces más rápido).
- **Medido (AYN Thor, local, combate a velocidad normal, 5 s).** El hilo de emulación pasa de
  23,6 a 18,9 miles de millones de instrucciones del procesador (-20 %), pero sus ciclos solo
  de 10,8 a 10,1 miles de millones (-6 %): se ejecuta menos, pero con peor aprovechamiento,
  porque cada bloque vuelve a Rust para buscar el siguiente y cada acceso a memoria es una
  llamada. Con avance rápido el combate da 1,50-1,66 (antes 1,38-1,68 según temperatura): sin
  cambio que se pueda afirmar. Android 13 deja a la app tener memoria ejecutable.
- **Qué falta (por orden).** Encadenar bloques sin volver a Rust; accesos a memoria en
  línea; traducir coma flotante, transferencias múltiples y saltos por registro; guardar
  registros del juego en registros del procesador dentro de un bloque. Hasta entonces la
  ganancia es pequeña.
- **En la app.** Activado por defecto (`KITSUNE_INTERPRET` en el entorno lo quita, para
  comparar); el texto de la pantalla de generar ports ya no dice que no existe.
- **Sin comprobar:** sesiones largas, sonido, otros dispositivos: **Pendiente**.

## Actualización 2026-12-05 (app: el icono del juego ya no se ve pixelado)

- **Qué se vio.** La biblioteca enseña el icono del título, que mide 48x48, a varias veces
  ese tamaño (unos 500 píxeles de lado en la pantalla superior de la Thor) repitiendo
  píxeles: se veían los cuadrados.
- **Qué cambió.** Al generar el port el icono se guarda ampliado 8 veces (384x384), con una
  interpolación que sigue la dirección en que la imagen cambia menos (convolución cúbica
  direccional, de la literatura; código propio en `kitsune-android/src/icon.rs`), que deja
  los contornos como contornos en vez de escalones o borrones. La app lo dibuja filtrado.
  Un port hecho antes conserva los 48 píxeles: la primera vez que la biblioteca lo enseña,
  el núcleo vuelve a escribir su `icon.png` desde el icono que hay dentro de su `rom.3ds`
  (función nueva `Native.refreshIcon`); no hace falta generar el port otra vez.
- **Comprobado.** Pruebas nuevas: un icono liso sigue liso, los píxeles de origen quedan
  donde estaban, una arista diagonal sale como una línea, y con el volcado local el port
  guarda el icono ampliado y lo regenera idéntico. En la Thor, visto en las dos pantallas:
  el port que ya estaba instalado se actualizó solo al abrir la app. 275 pruebas.
- **Límite.** Son 48 píxeles de información: queda suave, no nítido. El juego no trae un
  icono mayor.

## Actualización 2026-12-05 (Thor: intérprete ARM, coma flotante y caché por dirección)

Mediciones locales en la AYN Thor, siempre la misma secuencia (ranura con ~14 s de exterior y
luego combate, avance rápido pidiendo 2x, velocidad del registro `KITSUNE_SPEED_LOG`). Dos
pasadas de la versión anterior dieron las mismas cifras con ±1 %.

- **Qué se midió antes de tocar nada.** El juego ejecuta unas 370 000-415 000 instrucciones
  por fotograma en estas escenas (cuenta de `--cover`), y el hilo de emulación gastaba en el
  intérprete ~63 % de sus instrucciones del procesador: unas 130 por cada instrucción del
  juego (contadores de `simpleperf stat`/`record -e instructions`). No son fallos de caché
  (el intérprete solo tiene el 6 % de los del hilo): es longitud de camino. Por clases, el
  24 % de lo que ejecuta el juego es coma flotante (VFP), que iba entera por la ruta general.
- **Qué cambió.**
  - La caché de instrucciones por dirección indexaba las instrucciones ARM de dos en dos
    entradas, así que solo usaba la mitad de sus 32 768: con ~40 000 direcciones distintas por
    escena, el 8,5 % de las instrucciones caía en la ruta lenta. Ahora son 262 144 entradas
    indexadas por palabra, y cada una guarda la época del código con que se llenó en vez de
    vaciarse la tabla entera cuando el código cambia.
  - Aritmética VFP: si los operandos y el resultado son cero o números normales, la
    operación del procesador anfitrión es ya el resultado exacto (no hay NaN, denormales,
    operación inválida ni división por cero posibles) y se saltan las comprobaciones. Una
    prueba nueva compara ese atajo con la ruta completa, bit a bit y con FPSCR, en todos los
    pares de valores límite y modos.
  - `VLDR`/`VSTR` y la aritmética VFP se ejecutan desde el bucle principal; `VPOP`/`VLDM` ya
    no reservan memoria; las cargas y escrituras de byte y media palabra con desplazamiento
    constante siguen el mismo camino corto que las de palabra; la búsqueda de repeticiones
    usa también la caché por dirección.
- **Comprobado.** Mac a 2x: combate, exterior y las 12 escenas de siempre, mismo hash de
  estado e imágenes idénticas. 271 pruebas (dos nuevas).
- **Thor, avance rápido 2x** (techo real), antes → después: exterior 1,55-1,57 → 1,72-1,80;
  combate 1,30-1,37 → 1,47-1,55. En modo normal sigue a 1,00.
- **Lo que queda.** El intérprete sigue siendo la mitad del hilo; bajar de verdad su coste
  por instrucción pide otra forma de ejecutar (bloques ya decodificados o compilación,
  ADR-005), no más atajos.

## Actualización 2026-12-05 (Thor: los búferes recién borrados se borran en la tarjeta)

- **Qué se vio.** Tras cada relleno del juego (borra color y profundidad cada fotograma), al
  enlazar el búfer se decodificaba la memoria entera y se subía a la tarjeta (~7 % del hilo
  de emulación con avance rápido).
- **Qué cambió.** Si la memoria del búfer es un mismo píxel repetido, se le pide a la tarjeta
  que borre la superficie con ese valor en vez de mandarle los píxeles. En profundidad solo
  para los dos extremos del rango (0 y el máximo, con cualquier stencil), que todo formato
  guarda exactos; el resto sigue subiéndose.
- **Comprobado.** Mismas 14 escenas en el Mac a 2x, sin cambios en hash ni imágenes. Prueba
  nueva en `kitsune-gl`: una superficie borrada así se lee igual que una subida, a escalas 1
  a 4 y con los dos perfiles (no ejecutada en la consola: Pendiente). 269 pruebas.
- **Thor, avance rápido 2x** (techo real): de 1,22-1,47 a 1,31-1,58.

## Actualización 2026-12-05 (Thor: velocidad completa; presentar ya no frena la emulación)

Mediciones locales en la AYN Thor. La velocidad sale ahora del propio núcleo
(`KITSUNE_SPEED_LOG`, una línea cada 2 s en el registro), no de capturas de pantalla.

- **Qué se vio.**
  - El hilo de emulación pasaba un tercio del tiempo en las dos transferencias a pantalla de
    cada fotograma: esperaba a toda la cola de dibujos y leía el color de vuelta.
  - Con avance rápido la velocidad quedaba clavada en 1,00. `simpleperf`: el sistema de la
    Thor duerme dentro de `queueBuffer` (`penguinQueueBuffer`) para espaciar los fotogramas
    que una app entrega; medido, una de cada dos entregas tardaba 7-14 ms, y se hacían en el
    hilo de emulación (~20 % de su tiempo).
- **Qué cambió.**
  - Una transferencia a pantalla desde lo que dibujó el renderizador se deja para después:
    la tarjeta guarda la pantalla y una copia de la superficie tal como estaba, en su turno
    dentro de la cola de dibujos, y la memoria recibe la salida si algo la pide (igual que
    las superficies). Mostrar una pantalla también es una orden de la cola. Si la pantalla
    va dos fotogramas por detrás, se espera a la cola.
  - Las ventanas son de un hilo propio (`present`) con un contexto EGL que comparte
    texturas con el del renderizador. El renderizador le pasa la textura terminada y un
    objeto de sincronización; alterna entre dos texturas por pantalla para no dibujar sobre
    la que acaba de entregar.
  - Antes de dormir hasta el siguiente fotograma, la sesión deja que el renderizador vacíe
    su cola (`HleService::idle`).
  - La app muestra la velocidad también cuando pasa de 103 % (avance rápido).
- **Comprobado.** En el Mac, a 2x, las mismas 14 escenas: mismo hash del estado de la
  máquina y mismas imágenes. 267 pruebas (una nueva: una transferencia aplazada escribe lo
  mismo que habría escrito). En la Thor las dos pantallas se ven bien en mundo y combate.
- **Velocidad en la Thor** (ranura cargada: ~14 s de mundo y después combate):

  | Modo | Mundo | Combate |
  |---|---|---|
  | Normal | 1,00 (0,997-1,005) | 1,00 (0,997-1,005) |
  | Avance rápido 2x (sin llegar a 2x: es el techo real) | 1,22-1,47 | 1,24-1,47 |

  **Va a velocidad completa en las dos escenas medidas, con un margen del 22-47 %.** Otras
  escenas (ciudades, vídeo, menús) no se han medido en la consola.
- **Sin probar:** volver a la app en pausa con el hilo nuevo, girar o cambiar de pantalla
  durante el juego, el emulador de Android y un teléfono de una pantalla.

## Actualización 2026-12-05 (Thor: los cambios de búfer ya no esperan a la cola de dibujos)

Mediciones locales en la AYN Thor, dos pasadas más seis lecturas sueltas.

- **Qué se vio** (`simpleperf` con la versión anterior, ~80 %): el hilo de emulación pasaba
  ~11 % del tiempo dormido y otro ~18 % sombreando vértices él mismo, casi todo dentro de
  los cambios de búfer de dibujo: cada uno esperaba a que todos los dibujos en cola
  estuvieran sombreados y entregados a la tarjeta.
- **Qué cambió.** Enlazar un búfer de color o de profundidad (y quitar el de profundidad) es
  una orden más en la cola de dibujos y llega a la tarjeta en su turno. El hilo de emulación
  sigue con el juego mientras los hilos auxiliares sombrean; solo espera a la cola cuando
  hay que leer una superficie o hacer una transferencia a pantalla.
- **Comprobado.** En el Mac, a 2x, las mismas 14 escenas: mismo hash del estado de la
  máquina y mismas imágenes. 266 pruebas.
- **Velocidad en la Thor**, combate, mismo protocolo (5, 10 y 22 s). La app solo muestra la
  cifra por debajo del 98 %:

  | Versión | 5 s | 10 s | 22 s |
  |---|---|---|---|
  | Antes | 81 / 80 % | 83 / 86 % | 78 / 79 % |
  | Ahora, pasada 1 | sin cifra (98 % o más) | sin cifra | 96 % |
  | Ahora, pasada 2 | sin cifra | 94 % | sin cifra |

  Seis lecturas más, cada 3 s, con la cámara del combate moviéndose: 93, 96, 96, 95, 96 y
  91 %. **Roza la velocidad completa en esta escena, sin llegar siempre.** Otras escenas no
  se han medido con esta versión. No se ha vuelto a perfilar.

## Actualización 2026-12-05 (app: sin barras del sistema al jugar)

- Mientras hay un juego en marcha la app oculta la barra de estado y la de navegación en sus
  dos ventanas; un gesto desde el borde las muestra un momento. Al salir del juego vuelven.
- **Visto en la Thor:** la pantalla superior pasa de ~1613x968 a 1800x1080 px, todo el alto.
  Quedan 60 px negros a cada lado porque la pantalla de la consola es 5:3 y la de la Thor
  16:9. La pantalla inferior no cambia.
- En un teléfono de una sola pantalla y en el emulador de Android: Pendiente.

## Actualización 2026-12-05 (Thor: las superficies se leen a memoria solo cuando hace falta)

Cuarta sesión en la AYN Thor. Mediciones locales, dos pasadas.

- **Qué se vio.** En combate el juego cambia los registros del búfer de color varias veces
  por fotograma y vuelve al mismo búfer. Cada cambio leía la superficie de la tarjeta gráfica
  y la escribía en memoria: ~6 lecturas de color y 1 de profundidad por fotograma, cada una
  esperando a la GPU. La mayoría no las usaba nadie: la superficie se volvía a enlazar tal
  cual, o un relleno la borraba entera justo después.
- **Qué cambió.** Con OpenGL, lo dibujado se queda en la tarjeta y se apunta que la memoria
  va por detrás. Se lee y se escribe en memoria cuando algo la necesita: una transferencia a
  pantalla, una copia de textura o DMA, un relleno que cubre solo parte, una textura que
  solapa la superficie sin ser exactamente ella, un búfer de otra forma en el mismo sitio, o
  guardar un estado. Un relleno que cubre la superficie entera la descarta sin leerla. Una
  textura que es exactamente la superficie se muestrea de la tarjeta (ya era así) y tampoco
  la lee. El rasterizador por software no cambia.
  Una transferencia a pantalla solo pide en memoria lo que lee y lo que escribe, no las demás
  superficies.
- **Lecturas por fotograma en el combate** (contadas en el Mac): de ~6 de color y 1 de
  profundidad a 2 de color, las de las dos transferencias a pantalla. La de profundidad era
  la más cara: con OpenGL ES son nueve pasadas de dibujo por lectura (ADR-014).
- **Comprobado.** En el Mac, a 2x: 600 fotogramas desde combate y mundo y 400 desde otros 12
  estados (título, vídeo, pueblo, menús, bolsa...): mismo hash del estado de la máquina y
  mismas imágenes que antes del cambio. 266 pruebas (una nueva para el aplazamiento).
- **Velocidad en la Thor** (mismo protocolo: ranura cargada, lectura a los 5, 10 y 22 s):

  | Versión | 5 s | 10 s | 22 s |
  |---|---|---|---|
  | Sesión anterior | 54 % | 53 % | 51 % |
  | Sin leer en los cambios de búfer (aún leía la profundidad), 2 pasadas | 65 / 65 % | 64 / 69 % | 64 / 63 % |
  | Ahora, pasada 1 | 81 % | 83 % | 78 % |
  | Ahora, pasada 2 | 80 % | 86 % | 79 % |

  Las dos pantallas se ven bien en el combate. **Sigue sin ir a velocidad completa.**
- **Límite conocido.** Si el código del juego leyera con la CPU un búfer de dibujo sin pasar
  por una orden GX, vería el contenido anterior. Antes de este cambio ya pasaba entre el fin
  de una lista y la siguiente orden GX; ahora la ventana es mayor. No se ha visto en este
  juego.
- **Lo que queda:** las dos lecturas por fotograma de las transferencias (evitarlas pide
  dejar también el framebuffer de la consola por detrás), el intérprete de ARM y la
  preparación de dibujos en el hilo principal. No se ha vuelto a perfilar tras este cambio.

## Actualización 2026-12-05 (Thor: reparto del sombreado de vértices)

Tercera sesión en la AYN Thor. Mediciones locales, una pasada por versión.

- **Qué se vio.** En combate el hilo que lleva el renderizador pasaba ~25 % del tiempo dormido
  esperando vértices sombreados, mientras los hilos auxiliares estaban ociosos el 73 % del
  suyo. Android pone los seis hilos auxiliares en los tres núcleos pequeños de la consola
  (visto en `/proc`), un dibujo grande (el modelo de un Pokémon) lo sombreaba un solo hilo, y
  quien cogía la tarea de ensamblar un dibujo se dormía esperándolo aunque hubiera más
  sombreado en cola. Son ~100 instrucciones de shader por vértice.
- **Qué cambió.**
  - Un dibujo de 128 vértices o más se sombrea en partes de 64 que cualquier hilo puede coger.
  - Hay dos colas: partes por sombrear y dibujos por ensamblar. Todos cogen primero partes, y
    quien ensambla un dibujo sombrea partes (suyas o de otro) mientras quede alguna; solo
    duerme por las que otro hilo tiene a medias.
  - El intérprete de shaders: un juego de registros por dibujo en vez de uno por vértice,
    y `clean`/`mul` con una comparación en el camino habitual (mismo resultado).
  - El planificador del núcleo ordena solo los hilos que esperan objetos, no todos, cada vez
    que revisa las esperas (mismo orden).
- **Comprobado.** En el Mac, 600 fotogramas desde dos estados (combate y mundo) a 2x: mismo
  hash del estado de la máquina y mismas imágenes que antes de estos cambios. 265 pruebas.
- **Velocidad en la Thor** (mismo protocolo: ranura cargada, lectura a los 5, 10 y 22 s):

  | Versión | 5 s | 10 s | 22 s |
  |---|---|---|---|
  | Sesión anterior | 40 % | 40 % | 51 % |
  | Ahora | 54 % | 53 % | 51 % |

  Tres lecturas más en el combate: 52, 55 y 52 %. La espera del hilo principal bajó a ~8,5 %
  del tiempo. **Sigue sin ir a velocidad completa.**
- **Probado y descartado:** fijar los hilos auxiliares a los núcleos rápidos (`taskset`, dos
  veces) y hacer que esperen despiertos 0,4 ms antes de dormir: ninguno movió la cifra.
- **Lo que queda en combate** (`simpleperf`, reloj de pared): intérprete de ARM ~24 %;
  preparar cada dibujo en el hilo principal ~18 %; sombreado que hace el propio hilo
  principal ~13 %; leer superficies de vuelta a memoria ~12 % (casi todo esperando a la GPU);
  espera a partes a medias ~8,5 %.

## Actualización 2026-12-05 (Thor: las pantallas se pintan desde la GPU)

Segunda sesión en la AYN Thor, mismo método (app de depuración, `adb`). Mediciones locales.

- **Qué cambió.**
  - Una transferencia de pantalla desde una superficie del renderizador ya no trae la imagen a
    memoria ni la gira en la CPU: la tarjeta gráfica la deja derecha en una textura
    (`Backend::keep_screen`). En Android cada pantalla del juego es una superficie de la app
    (`SurfaceView`) y el renderizador la pinta ahí directamente (`show_screen`, EGL con una
    superficie de ventana por pantalla, sin esperar al refresco). Sin ventana (el Mac, las
    pruebas) esa textura se lee una vez, ya derecha.
  - La app recibe una imagen por memoria solo una de cada 30 veces (miniaturas de los estados).
  - El hilo que lleva el renderizador ya no duerme esperando a los hilos de geometría: mientras
    haya dibujos sin sombrear los sombrea él mismo.
- **Comprobado.** En el Mac, tres escenas a 2x (mundo, combate, bolsa) salen idénticas byte a
  byte a como salían; prueba nueva en `kitsune-gl` (la pantalla guardada es la transferencia
  de la superficie: giro, volteo, promedio de bloques, a 1x–3x, en los dos perfiles). En la
  Thor: las dos pantallas se ven, el táctil responde, el menú de pausa se dibuja encima,
  guardar estado escribe su miniatura, los nombres del combate se leen bien a 2x.
- **Velocidad en la Thor** (lo que marca la app; misma ranura cargada y leída a los 5, 10 y
  22 s, que acaba en el combate contra Poochyena; una pasada por versión, y dentro del combate
  la cifra oscila unos 10 puntos):

  | Versión | 5 s | 10 s | 22 s |
  |---|---|---|---|
  | Antes (por memoria) | 32 % | 26 % | 31 % |
  | Pantallas desde la GPU | 46 % | 34 % | 41 % |
  | + el hilo principal sombrea | 40 % | 40 % | 51 % |

  **Sigue sin ir a velocidad completa.** El mapa del CartoNav sí (ya no muestra el aviso de
  velocidad).
- **Lo que queda, según el perfil del combate** (`simpleperf`, reloj de pared): ~39 % en
  entregar dibujos al renderizador, casi todo sombreado de vértices (el intérprete de shaders
  de la consola, aquí o esperando a los hilos auxiliares); ~20 % el intérprete de ARM; ~9 %
  leer color y profundidad de vuelta a la memoria del juego más ~8 % esperando a la GPU por
  ello; ~4 % ordenar hilos en espera en el planificador. Fijar los hilos a los núcleos rápidos
  no cambió la cifra (prueba de una vez con `taskset`).
- **Pendiente (no probado):** sonido, botones físicos, volver a la app en pausa tras salir de
  ella (el código repinta la ventana nueva; no se ejercitó), el emulador de Android con este
  camino, teléfonos de una pantalla.

## Actualización 2026-12-05 (primera prueba en la AYN Thor)

Probado en una AYN Thor (Android 13, arm64, Qualcomm QCS8550, GPU Adreno) por USB, con la app
de depuración y manejando la consola con `adb` (toques inyectados, capturas de las dos
pantallas). Mediciones locales de una sesión, no un benchmark formal.

- **Funciona en el dispositivo:**
  - La app abre en las dos pantallas sin tocar ajustes: cabecera en la superior (1920×1080,
    display principal de Android) y biblioteca en la inferior (1240×1080).
  - Generar el port desde el selector de archivos del sistema (copia de ~1,8 GB en unos
    segundos), importar la fuente compartida, arrancar el juego.
  - El renderizador OpenGL ES 3.0 sobre la GPU y el controlador reales: la selección de
    idioma y una escena del mundo (Ruta 101) se dibujan bien a 2x en las dos pantallas.
  - Cargar un estado guardado en el Mac, guardar un estado desde la barra (archivo y
    miniatura escritos), salir a la biblioteca y reanudar, y el táctil de la pantalla inferior.
  - Ajustes detecta la segunda pantalla y el mando integrado («Conectado»).
- **Velocidad (lo que marca la app, escena del mundo en la Ruta 101):** OpenGL ES 2x 55–57 %,
  OpenGL ES 1x 62 %, software 50 %. La selección de idioma va a velocidad completa; el mapa
  del CartoNav ampliado, 71 %. **El juego todavía no va a velocidad completa en la Thor.**
- **Dónde se va el tiempo** (`simpleperf` sobre el hilo de emulación, reloj de pared, 6 s, 2x):
  el intérprete de ARM es solo ~25 %; ~64 % es el camino gráfico dentro de GSP: girar en la CPU
  la imagen a tamaño completo para presentarla (`upright`, ~13 %), esperar a la GPU en las
  lecturas de superficies (~13,5 %), esperar a los hilos de geometría (~11 %), leer color a
  resolución de consola (~10 %) y a tamaño completo (~7 %), y la transferencia por software
  (~8 %). Bajar la resolución apenas ayuda: el coste es leer de vuelta y copiar, no rellenar
  píxeles. Es lo que ADR-014 y ADR-015 preveían: hay que presentar desde la superficie de la
  GPU en vez de pasar por memoria.
- **Observado, sin arreglar:** mientras está abierto el selector de archivos, la pantalla
  inferior muestra lo que hubiera debajo (la segunda ventana se retira al pausar la actividad).
- **Pendiente (no probado):** el sonido no se escuchó (el sistema tiene una pista de audio
  abierta para la app, nada más); no se pulsó ningún botón físico; latencia; combate y otras
  escenas 3D; sesiones largas, temperatura y batería.

## Actualización 2026-12-05 (nombres tenues en combate con OpenGL a 2x o más)

- **Síntoma.** Con `--gl 2` los nombres de los Pokémon en el marcador de combate se veían
  grises, finos y borrosos; a 1x y por software se veían bien.
- **Causa.** El juego escribe cada nombre con la CPU en una textura (trazos de un téxel) y la
  dibuja téxel por píxel con filtro bilineal. En la consola ese filtro devuelve cada téxel tal
  cual; en una superficie al doble, reparte cada trazo de un píxel en dos píxeles al 75 % con
  flecos al 25 %, y sobre el fondo oscuro del marcador queda gris.
- **Arreglo.** `kitsune-gpu` reconoce las unidades de textura que un dibujo plano muestra
  téxel por píxel con los centros alineados (`texel_for_pixel` en `pica/hw.rs`) y, cuando la
  superficie es mayor que la de la consola, las pasa al renderizador sin filtro: cada téxel
  llena los píxeles de su píxel de consola, que es lo que la consola muestra. No toca el 3D ni
  las texturas que la consola encoge o amplía.
- **Efecto secundario, buscado.** Los menús 2D dibujados téxel por píxel (la pantalla inferior
  del combate, la bolsa) salen ahora a 2x con el píxel nítido en vez de suavizados.
- **Comprobado (local, Mac):** a 1x la imagen es idéntica a la de antes en diez escenas
  guardadas (ambas pantallas); a 2x y 3x los nombres del combate salen blancos y enteros.
  Sin probar en el emulador de Android ni en un dispositivo; la app usa el mismo código, hay
  que reconstruirla para tenerlo.
- **Tests:** uno nuevo en `kitsune-gpu` (qué dibujos cuentan como téxel por píxel).

## Actualización 2026-12-05 (app de Android: generar ports y biblioteca)

- **Qué hay.** Una app de Android (`android/`, Kotlin + Compose, paquete `org.kitsu3ds.app`)
  y el crate `kitsune-android`, que es lo que la app llama del núcleo (ADR-015). La app sigue
  el diseño entregado (fondo gris con dibujos blancos, tarjetas blancas, tres pestañas):
  - *Biblioteca*: los ports generados, con búsqueda, recientes y favoritos, y «Continuar».
  - *Ports*: elegir la copia propia del juego (`.3ds` descifrado) con el selector de archivos
    del sistema; la app la comprueba, copia los datos, saca el icono y escribe el manifiesto,
    mostrando cada paso. Los errores se muestran tal cual (probado: almacenamiento lleno).
  - *Detalle*: diseño de pantallas (apiladas, lado a lado, solo superior, dos pantallas
    físicas), resolución interna (software, o OpenGL ES de 1x a 4x), controles táctiles y
    diez ranuras de estado más la automática que se guarda al salir.
  - *Jugando*: en un teléfono, las dos pantallas con los controles táctiles (en vertical y en
    horizontal); en un dispositivo de dos pantallas, la superior en un display y la táctil
    con la barra de herramientas en el otro. Mando físico: botones y cruceta.
  - *Ajustes*: importar la fuente compartida de la consola, intercambiar qué display es el
    superior, estado del mando.
- **Qué es un «port» hoy.** Una carpeta en el almacenamiento privado de la app con la copia
  comprobada del juego (hasta el final de su última partición), su icono y `port.json`
  (`"execution": "interpreter"`). **El código del juego se ejecuta con el intérprete**: la
  compilación a código nativo en el dispositivo (ADR-005) no existe todavía, y la app lo dice
  en la pestaña Ports y en Ajustes. El número `format` del manifiesto permite pedir que se
  genere de nuevo cuando eso cambie.
- **Probado en el emulador de Android del Mac** (imagen arm64, API 37; local, con la copia
  local de Pokémon Omega Ruby): generar el port desde el selector de archivos (unos 15 s, 1,8 GB
  ocupados), importar la fuente, arrancar el juego con OpenGL ES a 2x hasta la elección de
  idioma, cruceta y botón A táctiles, guardar y cargar un estado en una ranura, salir y
  reanudar desde el estado automático, pantalla en horizontal, y el modo de dos pantallas con
  un segundo display simulado (`overlay_display_devices`), incluido arrancar la app desde el
  segundo display. La velocidad que mostró la app en ese emulador rondó el 90 % en la elección
  de idioma; es un emulador sobre el Mac, **no dice nada de un dispositivo**.
- **Errores encontrados y corregidos al probar:** «Reanudar» tomaba el estado anterior al
  automático recién guardado (la lista de estados no se recalculaba); la vista de una pantalla
  del juego pintaba de negro toda la ventana en el modo de dos pantallas; la cabecera del
  juego seleccionado no cabía en un display vertical; al arrancar la app en el display
  secundario el sistema rechazaba la segunda ventana (ahora la actividad se pasa al display
  principal y reintenta).
- **Pendiente / sin probar:**
  - Todo en un dispositivo real y en el Thor: velocidad, latencia del sonido, mando físico
    (el código existe, no se pulsó ningún mando), las dos pantallas físicas. **Pendiente.**
  - Cuál de los dos displays del Thor es el «principal» para Android no se sabe: si salen
    al revés, Ajustes → «Intercambiar las pantallas».
  - La palanca analógica se envía como cruceta (el servicio HID no modela el circle pad).
  - Los fotogramas pasan por memoria (de la tarjeta gráfica a un mapa de bits); en un
    dispositivo puede costar, es lo primero a cambiar si la velocidad no alcanza.
  - La fuente del diseño (Nunito) no está incluida: se usa la sans-serif del sistema.
  - Solo arm64, firmada como depuración; sin configuración de publicación.
  - El sonido no se escuchó en estas pruebas (el Mac estaba silenciado); el hilo de sonido
    corre, pero su resultado en Android queda sin verificar de oído.
  - Diseños «Lado a lado» y «Solo superior», resolución por software y 3x/4x, avance rápido
    y borrar un port: implementados, no ejercitados en esta tanda.
- **Tests:** `kitsune-android` añade 3 (rechazo de un archivo que no es un juego, rechazo de
  una imagen cifrada, y con la copia local, que el port generado arranca y dibuja).

## Actualización 2026-12-05 (OpenGL ES 3.0 y contexto para Android)

- **Qué cambia.** El renderizador `kitsune-gl` ya no usa nada que OpenGL ES 3.0 no tenga, y
  trae un contexto sin ventana para Android (EGL, `kitsune-gl/src/egl.rs`) además del de macOS.
  Las tres cosas que faltaban en ES se resolvieron así (detalle en ADR-014):
  - *Color de borde de las texturas*: lo pone el propio programa de fragmentos generado (fuera
    de 0..1 en un eje sujeto al borde, el color de borde), en todos los contextos.
  - *Leer profundidad y stencil, y muestrear el stencil*: la tarjeta los convierte a una
    textura de color (una pasada para la profundidad y ocho, una por bit, para el stencil), en
    todos los contextos. Ya no hay ida y vuelta por la CPU para usar el stencil como textura.
    Al arrancar, el renderizador guarda valores conocidos y elige la conversión que los
    devuelve exactos (la GPU de Apple guarda la profundidad como flotante de 32 bits).
  - *Profundidad sujeta al rango en vez de recortada*: en escritorio sigue `GL_DEPTH_CLAMP`;
    en ES los shaders escriben la profundidad de cada fragmento. `KITSUNE_GL_PORTABLE=1` hace
    que el Mac use ese mismo camino, para probarlo sin dispositivo.
- **Comprobado en el Mac.** Con `KITSUNE_GL_PORTABLE=1` las capturas de 10 escenas guardadas
  (Ruta 104 de día y de noche, Bosque Petalia, hierba, combate, bolsa y otras) son idénticas
  píxel a píxel a las del OpenGL de escritorio, y las diferencias de ambos con el rasterizador
  por software son las mismas de antes (≤ 0,41 % de píxeles con más de 24 niveles de
  diferencia). 300 fotogramas desde la Ruta 104: 2,57 s a 1× y 2,99 s a 3× en escritorio;
  2,63 s y 3,00 s con el camino de ES (software: 2,94 s).
- **Comprobado en el emulador de Android del Mac** (AVD arm64, API 37; su OpenGL ES 3.0 se
  traduce al OpenGL del propio Mac, así que valida la API y los shaders de ES, no una GPU
  móvil): las 7 pruebas de `kitsune-gl` compiladas para `aarch64-linux-android` pasan sin
  errores de OpenGL, y `boot --gl 1` ejecutado dentro del emulador produce en 4 escenas
  (Ruta 104, Bosque Petalia, combate y otra) capturas idénticas a las del Mac. Los tiempos
  dentro del emulador no son representativos y no se anotan.
- **Shaders.** Los 44 shaders generados en 8 escenas del juego validan como GLSL ES 3.00 con
  `glslangValidator`. Para volcarlos: `KITSUNE_GL_DUMP_SHADERS=<carpeta>`.
- **Compilar para Android.** `rustup target add aarch64-linux-android` y la variable
  `CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER` apuntando al `aarch64-linux-android29-clang` del
  NDK; `cargo build -p kitsune-hle --example boot --target aarch64-linux-android`. La ventana
  y el sonido de `play` (minifb, cpal) quedan fuera de Android.
- **Pendiente.** Un dispositivo Android real y la Thor (GPU y controlador móviles): sin probar.
  En ES cada fragmento escribe su profundidad, lo que impide a la tarjeta descartar fragmentos
  ocultos antes de sombrearlos; el coste en una GPU móvil no está medido. Con filtro lineal el
  color de borde ya no se mezcla con el último texel.

## Actualización 2026-12-05 (renderizador OpenGL con resolución interna)

- **Qué hay.** Un crate nuevo, `kitsune-gl`, dibuja el 3D con la tarjeta gráfica del equipo en
  vez de con el rasterizador por software, a 1×, 2×, 3× o 4× la resolución de la consola
  (hasta 1600×960 la pantalla superior). `kitsune-gpu` sigue haciendo todo lo que es de la
  consola (registros, shaders de vértices y de geometría, recorte, descarte de caras,
  decodificación de texturas, lectura y escritura de los destinos de dibujo en la memoria del
  juego) y entrega al renderizador datos simples por la interfaz `kitsune_gpu::pica::hw`:
  triángulos ya en coordenadas del destino, un programa de fragmentos en GLSL generado a partir
  de los combinadores, la iluminación por fragmento, la niebla y la prueba alfa de cada dibujo,
  y las pruebas de profundidad, stencil, recorte y mezcla. Decisión y alternativas en
  `docs/adr/ADR-014-opengl-renderer.md`.
- **Cómo se usa.** `play <rom> --gl [escala]` (2 si no se indica) abre la ventana al tamaño de
  esa escala y muestra las pantallas tal como se dibujaron. `boot ... --gl <escala> --screens
  <prefijo>` escribe las capturas a ese tamaño. Sin `--gl` todo sigue igual que antes (software).
- **La memoria manda.** Tras cada tanda de dibujos las superficies se leen de vuelta a la
  resolución de la consola y se escriben en memoria, igual que hace el camino por software, así
  que rellenos, transferencias, texturas y estados guardados funcionan sin cambios. La
  superficie grande se sigue usando mientras un hash diga que la memoria conserva lo que se
  leyó de ella; una transferencia a pantalla desde una superficie así lleva a la ventana su
  imagen a tamaño completo; y una textura que es exactamente una de esas superficies se
  muestrea de ella directamente. Esto último es lo que hace que los contornos (que el juego
  saca del stencil leído como textura) sigan el borde fino de las figuras en vez de ir en
  escalones del tamaño de un píxel de la consola.
- **Comparación con el rasterizador por software (local).** Diez escenas guardadas (Ruta 104 de
  día y de noche, Bosque Petalia de día y de noche, hierba alta, tres del primer combate, el
  combate y la bolsa), 40 fotogramas después de cargar cada una, OpenGL a 1× contra software:
  entre el 0.4 % y el 5.6 % de los píxeles difieren en algo y como mucho el 0.41 % en más de 24
  niveles en algún canal (bordes de triángulos, donde las reglas de rasterizado no son
  idénticas). La pantalla inferior del combate llega al 13.8 % de píxeles distintos pero solo
  el 0.26 % por más de 24. Además, un arranque en frío completo con OpenGL a 2× (título,
  intro, menús, hasta la Ruta 104, 7400 fotogramas) terminó sin ningún programa que no
  compilara y sin errores de OpenGL (`KITSUNE_GL_DEBUG=1`). Imágenes de muestra, sin versionar:
  `tests/local/opengl-antes-despues.png`, `tests/local/opengl-3x-ruta104.png`,
  `tests/local/opengl-3x-combate.png`.
- **Velocidad (mediciones locales en el Mac de desarrollo, Apple M5; no es un benchmark
  formal).** 300 fotogramas desde la Ruta 104 con `boot`: software 2.95 s de reloj y 13.7 s de
  CPU; OpenGL 1× 2.69 s y 4.8 s; 2× 2.94 s y 5.0 s; 3× 3.35 s y 5.4 s; 4× 4.00 s y 5.9 s. Es
  decir, a 2× tarda lo mismo que el software con un tercio de la CPU; a 4× son unos 13 ms por
  fotograma de media. El sombreado de vértices se reparte en hilos de trabajo y el renderizador
  recibe los dibujos en orden.
- **Pruebas.** `kitsune-gl` (solo macOS): ida y vuelta de color, profundidad y stencil a las
  escalas 1 a 4, un dibujo plano, prueba de profundidad, recorte, escritura de stencil y
  muestreo de una superficie de color y de la de profundidad como texturas. `kitsune-gpu`: con
  un renderizador simulado, que una superficie solo se vuelve a subir cuando la memoria deja de
  coincidir con ella, que la transferencia a pantalla conserva la imagen grande, y la forma
  del programa de fragmentos generado.
- **`unsafe`.** `kitsune-gl` es el único crate donde está permitido (ADR-014), porque cada
  llamada a OpenGL es una función externa; cada bloque explica por qué es correcto y Clippy
  rechaza los que no lo hagan. Dependencia nueva: `glow` (enlaces tipados a OpenGL), anotada
  en `THIRD_PARTY_NOTICES.md`. El contexto sin ventana de macOS (CGL) está escrito a mano.
- **Límites conocidos.**
  - El contexto de OpenGL ES 3.0 para Android y las sustituciones de lo que ES no tiene se
    hicieron después (sección "OpenGL ES 3.0 y contexto para Android", más arriba).
  - La imagen sigue llegando a la ventana pasando por memoria principal (se lee de la tarjeta
    en cada fotograma). En el Mac sale barato; en un móvil habrá que presentar directamente
    desde la superficie.
  - Las texturas del juego no cambian: lo que gana resolución es la geometría. El texto y las
    texturas con filtro "más cercano" se ven con sus píxeles originales, más grandes.
  - Los contornos miden lo mismo en píxeles de la consola (a 3× son de 3 píxeles), ahora con
    borde fino.
  - Las superficies del renderizador no se liberan mientras dure la sesión (son pocas: una
    por dirección de destino de dibujo).
  - Con `KITSUNE_GPU_TRACE` y OpenGL no se anotan los detalles por dibujo.
  - La ventana de `play --gl` se comprobó con `--window-shot` (vuelca a un PNG lo que la
    ventana muestra) a 2×; no se ha jugado una sesión larga con OpenGL.

## Actualización 2026-12-05 (comparación de imagen con Azahar)

- **Método.** Se cargó la misma partida (el `/main` del archivo de guardado, a partir del byte 51)
  en Azahar 2127.0.1 (macOS) y en Kitsu3DS, a la misma hora del reloj (noche), y se compararon
  las capturas de la Ruta 104. Azahar se usa solo como caja negra para comparar imágenes
  (ADR-013); no se consultó su código.
- **Resultado.** Geometría, texturas, colores e iluminación nocturna coinciden a simple vista
  (árboles, pasto, valla, camino, personajes, sombras).
- **Contornos.** Azahar no dibuja ningún contorno en esta escena, ni con Vulkan ni con su
  renderizador por software, así que no sirve de referencia para ellos. Las capturas oficiales
  del juego (400x240) muestran contornos suaves: un tono más oscuro del propio color, no negro,
  y casi nada en el pasto alto.
- **Corrección.** Kitsu3DS los dibujaba al doble de intensidad (personajes en negro, pasto al
  41 % de su brillo). La causa era el combinador «sumar y multiplicar» (función 9): la suma debe
  saturarse en 1 antes de multiplicar, y se multiplicaba sin saturar. Con la corrección el borde
  del pasto queda al ~71 %, los árboles al ~59 % y los personajes al ~48 %, parecido a las
  capturas oficiales. **Sin verificar** contra una consola píxel a píxel.

- **Textura proyectada.** La unidad de textura 0 admite ahora el tipo 3 (proyección): `u` y `v`
  se dividen entre la tercera coordenada. Los modelos de los personajes la usan para una textura
  de 64x64 (probablemente la sombra que les cae encima); en las escenas probadas su peso en el
  combinador es cero, así que la imagen no cambia. Sin verificar en una escena donde actúe.
- **Personaje.** Ampliado, el protagonista en la Ruta 104 (gorro, cara, ropa, contorno) se parece
  a las capturas oficiales del juego; no se encontró otra diferencia. Sin comparar con consola.

- **Ventana suavizada.** `play` muestra las pantallas al doble de tamaño con filtrado bilineal
  (`kitsune_gpu::screen::upscale_2x_smooth`, cada pantalla por separado para que no se mezclen
  sus bordes); `--sharp` vuelve a la ampliación por repetición de píxeles. La resolución interna
  sigue siendo la nativa. Comprobado con una prueba unitaria; el aspecto en la ventana no se
  revisó aquí.

## Actualización 2026-12-05 (partida guardada en disco, stencil, niebla por tabla)

- **Partida guardada en disco.** `Fs::with_save_file` (y `register_all_with_save`) mantiene los
  datos de guardado del título y sus «secure values» en un archivo del equipo: se lee al arrancar
  y se reescribe (archivo temporal + renombrado) cuando el juego formatea, confirma
  (`ControlArchive`) o cierra su archivo de guardado. `play` usa `--save <archivo>` (por defecto
  `tests/local/kitsu.sav`); `boot`, `--save-file <archivo>`. Es contenido del juego: fuera del
  repositorio. No se guardan los ExtSaveData. Cargar un estado (F9 o `--load-state`) sustituye
  los datos de guardado en memoria por los del estado; el archivo no cambia hasta el siguiente
  guardado en el juego.
- **Stencil** (`pica.rs`): prueba y operaciones de GPUREG_STENCIL_TEST/OP sobre el byte de
  stencil del búfer de profundidad de 24+8 bits (se guarda junto a la profundidad en el hilo de
  render). Con stencil activo la prueba de profundidad se hace después, porque un fragmento
  rechazado también actualiza el stencil. De paso, la escritura de profundidad mira el bit 1 de
  GPUREG_DEPTHBUFFER_WRITE (antes, cualquier bit). Efecto visible: aparecen los contornos negros
  de personajes y Pokémon, y la hierba alta de la Ruta 102 de noche sale oscura como el suelo
  (antes, verde claro).
- **Niebla por tabla** (modo 5): se guarda la tabla de 128 entradas (GPUREG_FOG_LUT_*) y se
  aplica con interpolación. La documentación usada no detalla cómo se pasa de profundidad a
  entrada; se toma lineal sobre 0..1. En las escenas probadas la tabla vale 1 (sin niebla), así
  que **no se ha visto actuar**.

- **Corrección posterior (el juego decía «restaurando datos de guardado» y se cerraba).** El juego
  fija su «secure value» después de confirmar el guardado, y ese cambio no se escribía en el
  archivo: al arrancar, el valor viejo no cuadraba con la partida, el juego lo corregía y pedía
  reiniciarse (`APT` `0x0031` PrepareToStartApplication, **no implementado**, de ahí el cierre).
  Ahora fijar el valor también reescribe el archivo. Un archivo guardado con la versión anterior
  se arregla solo en el primer arranque (que todavía se cierra una vez); el segundo continúa la
  partida. Verificado con una copia del archivo del usuario. El reinicio de la aplicación sigue
  sin implementar.

Verificado en `boot` (no en hardware): guardar en la Ruta 101 con `--save-file`, arrancar en frío
con ese archivo y pulsar A en el título continúa la partida en la Ruta 101. Escenas revisadas a
ojo con stencil: Ruta 101, combate, Ascuas, elección de inicial, casa, camión, Ruta 102 de noche.
300 fotogramas del mapa en 3,8 s. Los contornos no se han comparado con una consola.

## Actualización 2026-12-05 (puntitos oscuros en la diagonal de la pantalla)

Síntoma (reportado como «al lanzar un ataque va dejando puntitos en su trayectoria»): durante
Ascuas, una fila de píxeles oscuros sueltos cruzaba la pantalla. No seguían al ataque: estaban en
la diagonal de la pantalla. El velo translúcido que oscurece la escena es un rectángulo de dos
triángulos, y los píxeles cuyo centro cae justo en el borde común se dibujaban (y mezclaban) dos
veces, porque la cobertura se decidía con pesos en coma flotante y `>= 0` en los tres bordes.

Arreglo (`pica.rs`, `prepare`/`raster_band`): las posiciones se ajustan a 1/16 de píxel y la
cobertura se decide con funciones de borde enteras. Con mezcla activa, un píxel sobre un borde
pertenece solo a uno de los dos triángulos (según el signo de los coeficientes del borde). Sin
mezcla el borde sigue contando para ambos: pintarlo dos veces no cambia nada y, con la regla
estricta, un modelo opaco mostraba una grieta de un píxel. La regla exacta del hardware no está
documentada; esta elección no se ha comparado con una consola.

Verificado en `boot`: Ascuas en el combate sin los puntos; combate, elección de inicial, Ruta 101,
Ruta 102 de noche, camión y casa sin cambios visibles. 300 fotogramas del mapa en 3,7 s.

## Actualización 2026-12-05 (iluminación por fragmento: hierba alta, modelos de Pokémon)

- **Hierba alta negra y roja en la Ruta 101/102.** Esos dibujos (y 53 de 112 en ese fotograma)
  usan la iluminación por fragmento del PICA: el combinador lee el color primario y secundario de
  fragmento (fuentes 1 y 2), que no existían y se sustituían por el color de vértice (basura).
  Nuevo módulo `kitsune-gpu/src/lighting.rs`, escrito a partir de los registros documentados en
  3dbrew: luces (ambiente, difusa, dos especulares, direccional o posicional, dos caras), tablas
  D0/D1/RR/RG/RB/FR/SP/DA con entrada, valor absoluto y escala, configuración del entorno de luz,
  fresnel al alfa, recorte de brillos, factor geométrico y mapa de relieve (la textura como normal,
  que es como el juego hace el sombreado tipo dibujo de los Pokémon). El rasterizador interpola
  ahora el cuaternión de la normal y el vector de vista (18 atributos en vez de 11).
- Las tablas de iluminación se guardan al final del estado de `gsp`; los estados anteriores se
  siguen cargando (el juego vuelve a enviar las tablas en cada fotograma).
- No implementado: sombras, mapa de tangentes, entrada `cos φ`.
- **Puntitos negros.** Los que se veían sobre los modelos (p. ej. Poochyena en combate) eran de la
  misma causa y ya no salen. Se probó además una cobertura de triángulos con aritmética entera y
  regla de bordes; no cambiaba esos puntos y abría una grieta nueva, así que no se incluyó.

Verificado en `boot` (no en hardware): arranque en frío hasta el combate con el binario nuevo
(estados `tests/local/L0`…`L7.state`); hierba verde en la Ruta 101 y, con un estado del usuario,
en la Ruta 102; Pokémon iniciales y Poochyena sombreados. Coste medido: 300 fotogramas del mapa en
3,5 s frente a 3,3 s antes (medición local).

Sin verificar: el agua del estanque de la Ruta 102 y la pantalla «Pokémon cercanos» del DexNav
(reportadas por el usuario; no se logró llegar a ellas con entrada guiada). De noche el mapa sale
ahora bastante más oscuro y azulado que antes; no se ha comparado con una consola.

## Actualización 2026-12-05 (franjas en la elección, combate nocturno, pantalla inferior centrada)

- **Franjas verticales al seleccionar un Pokémon inicial.** El efecto de brillo copia el destino
  de 256x512 a una textura con una transferencia de pantalla con reducción 2x2 y el mismo tamaño
  de entrada y de salida. `display_transfer` tomaba el tamaño de salida tal cual y escribía una
  imagen de 256x512 con solo un cuadrante lleno, que luego se leía como textura de 128x256. Ahora
  el tamaño de salida indicado se divide por la escala (`transfer.rs`).
- **Combate oscuro.** La página compartida no llevaba fecha ni hora, así que el juego contaba
  desde 1900-01-01 00:00 y usaba el fondo e iluminación de noche. El kernel publica ahora los dos
  registros de fecha (`KernelConfig::boot_time_ms`, por defecto 2015-06-15 12:00, fijo para que las
  ejecuciones se repitan). Solo se escribe al arrancar: cambiar la hora al cargar un estado antiguo
  deja el juego sin responder, así que los estados guardados antes de este cambio siguen de noche.
  No se usa la hora del equipo.
- **`play`**: la pantalla inferior se dibuja centrada bajo la superior (y el toque se ajusta).

Verificado en `boot` (no en hardware): recorrido completo desde arranque en frío hasta el combate
con el binario nuevo (`chain.sh`, estados `tests/local/n0`…`n7.state`); el combate sale de día y
la pantalla de elección sin franjas. `play` centrado no se ha probado de forma interactiva.

**Guardar la partida cerraba el emulador** (resuelto): al confirmar, el juego carga `DllReport` y
pide el puerto `ssl:C` (Initialize `0x0001` y GenerateRandomData `0x0011`, 8 bytes); al no existir
llamaba a `svcBreak`. Ahora `ssl:C` es un stub que responde con éxito (los 8 bytes quedan como
estaban, no son aleatorios). Verificado en `boot`: menú → Guardar → Sí → vuelve al mapa. No se ha
comprobado que la partida guardada se cargue después.

## Actualización 2026-12-04 (cierre al elegir el Pokémon inicial)

Síntoma: en la Ruta 101, al abrir la bolsa del profesor, `play` se cerraba con
`[K3DS-E0005] instruction fetch denied by page permissions (rw-) (address=0x006f9020)`.

Causa (`ro.rs`, `LoadCRO`): al proteger los segmentos de `DllPoke3Select` se redondeaba hacia
abajo el inicio del segmento de código pero la longitud salía solo de su tamaño, así que si el
segmento empieza a mitad de página su última página quedaba `rw-`. Ahora `page_span` cubre hasta
la página del último byte, y el código se protege después del segmento de solo lectura para que
una página compartida siga siendo ejecutable.

Verificado en `boot` (no en hardware): arranque en frío en español con entradas automáticas hasta
la Ruta 101 → bolsa → pantalla de elección → Torchic → empieza el combate contra Poochyena y sale
el menú LUCHAR/BOLSA/HUIR/POKÉMON. Estados locales del recorrido: `tests/local/g1`…`g6.state`
(`g6` está junto a la bolsa). No se ha jugado el combate.

## Actualización 2026-12-04 (pantalla en blanco al salir del camión)

Síntoma: en una partida nueva desde arranque en frío, al cruzar la puerta del camión la pantalla
funde a blanco y se queda así; el bucle del juego sigue vivo.

Causa: el guion de la salida reproduce el sonido de la puerta (id `0x1000199`) y espera a que
termine (`0x44c710` recorre los 11 reproductores de efectos con `0x44e258`). El sonido es un único
búfer embebido sin bucle de 32874 muestras; al acabarse, el DSP dejaba `current_buffer_id` con el
id del búfer terminado, y la biblioteca de sonido solo da un sonido de un disparo por terminado
cuando el búfer actual deja de ser el suyo. El estado antiguo `truck2.state` funcionaba por
accidente: tenía un búfer viejo en la cola de esa entrada, así que al acabar la puerta el id
cambiaba.

Arreglo (`dsp.rs`): al agotarse el último búfer de una entrada, además de marcar el cambio y
`last_buffer_id`, `current_buffer_id` pasa a 0.

Verificado en `boot` (no en hardware): arranque en frío → español → nombre «JAV» por teclado
táctil → camión → derecha: aparece el exterior y «JAV, ya hemos llegado, cielo.»; igual en el
camino en inglés. El estado antiguo `truck2.state` sigue saliendo bien, el audio del título es
idéntico bit a bit al anterior y desde `littleroot.state` la música ahora continúa (antes callaba
tras 1 s). Pendiente: probar en `play` de forma interactiva y el «pequeño retraso» del sonido que
se nota en algunas partes.

## Actualización 2026-12-04 (sonido del título: trémolo en `play` y reloj del DSP)

Queja: el sonido de la pantalla de título falla tras dejar terminar la intro. Lo que se midió:

- **Lo que emite el emulador es correcto.** La música del título es un BCSTM del ROM (ADPCM
  estéreo a 32728 Hz). Decodificado aparte con un script propio y comparado con el WAV de `boot`,
  coincide en toda su duración (correlación 0,99999999, desfase constante, ganancia 0,732). El
  WAV del título es además idéntico byte a byte se salte el vídeo con A o se deje terminar.
- **El fallo estaba en la salida de `play`.** La velocidad de reproducción seguía la cantidad
  instantánea de audio en cola, que oscila decenas de milisegundos porque la emulación entrega
  el sonido por cuadros de vídeo y el dispositivo lo pide en sus propios bloques. Medido en el
  título: velocidad entre 0,981 y 1,009 de forma continua, es decir, un trémolo de hasta ±2 %
  del tono, muy evidente en música grabada con notas sostenidas. Ahora la reproducción vive en
  `kitsune_hle::audio::Playback`: la velocidad sigue una media lenta de la cola (1 s) y como
  mucho un 1 %; solo cuando la cola va a vaciarse o desbordarse (la emulación no mantiene el
  ritmo) sigue la cantidad instantánea, tanto como haga falta, bajando el tono en vez de cortar.
  Medido después en título, vídeo y Villa Raíz: velocidad dentro de ±0,05 % una vez estable.
- **Reloj de los servicios periódicos.** El DSP, el VBlank y el HID programaban su siguiente
  turno un periodo después del momento en que se les atendía, y se les atiende entre turnos del
  planificador (hasta 100 000 ticks tarde). Con un hilo ocupando turnos enteros, como en el
  vídeo, el DSP producía un 5,5 % menos de audio del debido (9,455 s por cada 10 s emulados) y el
  VBlank iba hasta un 1 % lento. Ahora el siguiente turno se cuenta desde el momento debido
  (`kitsune_kernel::next_period`); tras perder un periodo entero se vuelve a empezar desde el
  presente. Medido: 30,002 s de audio en 30 s emulados del título; en el vídeo, lo mismo que en
  el título para 10 s. Este cambio altera la temporización, así que los hashes de estado de
  referencia anteriores ya no valen.

No he podido escuchar el resultado: la corrección se apoya en las medidas de arriba. Si el
título sigue sonando mal, falta por mirar el dispositivo de salida concreto (frecuencia, tamaño
de bloque).

## Actualización 2026-12-04 (vídeo de apertura a tiempo real: CPU)

El vídeo de apertura va ya al 100 % en `play` (antes al 50 %), medido 17 s desde un snapshot a
mitad del vídeo. Título, Villa Raíz y la salida del camión siguen al 100 %. Dos cambios:

- **Saltar los bucles que se repiten** (`crates/kitsune-kernel/src/sched.rs`, `run_probing`). El
  diagnóstico anterior ("el juego decodifica por software y satura la CPU") era incompleto: el
  vídeo sale a 30 cuadros por segundo de tiempo emulado, pero un hilo del reproductor, de la
  prioridad más baja, consume todo el tiempo sobrante (el 70 % de las instrucciones) dando vueltas
  a un bucle de sondeo de unas 650 instrucciones: toma un mutex, mira una cola, lo suelta y
  repite, sin ninguna llamada al sistema. Cuando un hilo lleva dos turnos enteros sin llamadas al
  sistema, el planificador sigue su siguiente turno paso a paso con un diario de escrituras; si la
  CPU vuelve exactamente al estado de partida (todos los registros, banderas, VFP y monitor
  exclusivo) y cada byte escrito ha recuperado su valor, las mismas instrucciones se repetirían
  hasta que cambie algo de fuera, y dentro de un turno nada de fuera cambia. Las repeticiones
  enteras se cuentan como tiempo virtual sin ejecutarse y el resto del turno se ejecuta normal:
  el estado final es el mismo byte a byte. Si la sonda falla se reintenta cada vez más tarde
  (hasta cada 64 turnos). Se desactiva con `Kernel::skip_spins = false` y cuando hay trazas,
  cobertura o direcciones vigiladas. No sé si en la consola ese hilo gira igual; el salto no
  depende de ello porque no cambia el resultado.
- **Intérprete de ARM más rápido** (`crates/kitsune-arm/src/cpu.rs`): bucle directo sobre la
  caché por dirección cuando no hay ayudas de depuración; condición por tabla en vez de por
  saltos; caminos cortos para el procesamiento de datos con inmediato o registro desplazado y
  para cargas y guardados de palabra con desplazamiento constante; LDM/STM recorriendo solo los
  bits puestos; lecturas y escrituras de 32 bits integradas; `KitsuneError` pasa a ser un puntero
  (su contenido va en el montón), lo que abarata cada `Result` del camino caliente.

Medido en esta máquina, mil millones de instrucciones desde el snapshot a mitad del vídeo (mínimo
de tres corridas de `boot`, que incluye GPU y servicios):

| Versión | Tiempo | Instrucciones contadas por segundo |
| --- | --- | --- |
| Antes | 7,7 s | 130 M |
| Solo intérprete | 4,5 s | 223 M |
| Con el salto de bucles | 1,74 s | 575 M (ejecutadas: menos de la mitad) |

En `play`, solo con el intérprete el vídeo quedaba al 81-83 %; con el salto, al 100 %.

Comprobado: los hashes de estado de cuatro escenas son idénticos a los de antes de tocar nada;
pruebas nuevas del salto (un bucle que se repite, uno que cuenta y uno que deja la memoria
distinta, con y sin salto), del diario de escrituras y de `run_until_pc`. No se ha escuchado el
audio del vídeo.

## Actualización 2026-12-04 (vídeo de apertura: `y2r:u` y modo inmediato)

Dejando correr la intro sin pulsar nada, el juego reproduce su vídeo de apertura y llega solo a
la pantalla de título (antes terminaba con `svcBreak` al pedir `y2r:u`). Dos piezas nuevas:

- **`y2r:u`** (`crates/kitsune-hle/src/y2r.rs`): el conversor YUV a RGB por el que el juego pasa
  cada cuadro decodificado. Órdenes, formatos y los cuatro juegos de coeficientes estándar según
  3dbrew. Entradas YUV 4:2:2 / 4:2:0 en planos (8 o 16 bits) y YUYV empaquetado; salidas RGB32,
  RGB24, RGB555 y RGB565; rotación en cuartos de vuelta; alineación por líneas o por bloques de
  8x8 en orden Z; unidades y huecos de transferencia. La conversión se hace entera en
  `StartConversion` y el evento de fin se señala al momento; el hardware la hace mientras la
  aplicación transmite. El difuminado se ignora. El redondeo del punto fijo y el orden dentro del
  bloque no están verificados en hardware (el vídeo del juego sale derecho y con colores
  plausibles). Su estado va en los snapshots; uno anterior carga con el conversor a cero.
- **Modo inmediato de la GPU** (índice de atributo fijo 0xF, 3dbrew `GPUREG_FIXEDATTRIB_INDEX`):
  el juego dibuja el cuadro del vídeo enviando los vértices por registros en vez de por búferes.
  No estaba implementado y la pantalla quedaba en blanco. Los vértices se acumulan y se dibujan
  cuando llega cualquier otro registro o termina la lista.

El juego usa 400x240, YUV 4:2:0, coeficientes ITU-R BT.601 con escalado, salida RGB32 en bloques
de 8x8 hacia una textura de 512 de ancho.

**Límite de velocidad (resuelto, ver la actualización de arriba).** Durante el vídeo `play` va a un 50 % del tiempo real (medido 17 s
desde un snapshot a mitad del vídeo), y el sonido se ralentiza con él. El perfil muestra que el
tiempo se va en el intérprete de ARM (el juego decodifica el vídeo por software), no en `y2r:u`
ni en la GPU: mejorarlo pide un núcleo de CPU más rápido. Fuera del vídeo las escenas medidas
siguen al 100 %.

Comprobado: capturas del vídeo idénticas entre una corrida continua y otra que guarda y carga un
snapshot a mitad; la salida del camión (captura y WAV) idéntica a la del commit anterior.

## Actualización 2026-12-04 (aviso de SD corrupta y reinicio del DSP)

- **"The data in the SD Card is corrupted" al arrancar: corregido.** `fs:USER` daba por
  existente el ExtSaveData del título (archivo 6), vacío y con un formato inventado; el juego
  comparaba ese formato con el suyo y lo declaraba corrupto. Ahora `OpenArchive` y `GetFormatInfo`
  responden "no encontrado" (0xC8804478) hasta que el título lo crea con `CreateExtSaveData`, que
  es lo que hace por su cuenta (15 directorios, 817 archivos) y sigue a la selección de idioma sin
  avisos. Los archivos 7 y 8 siguen abriéndose a demanda. Nada se guarda en disco todavía: cada
  arranque en frío vuelve a formatear la partida y a crear el extdata.
- **Apagado y reinicio del DSP.** Si se deja terminar la intro sin pulsar nada, el juego apaga el
  DSP (estado 1 por la tubería 2), espera con `RecvDataIsReady`/`RecvData` (registro 0) y lo
  vuelve a cargar. Esas dos órdenes no existían y el juego se quedaba en negro y en silencio.
  Ahora el apagado detiene los fotogramas de audio y se confirma, el registro de eventos acepta
  reemplazos y bajas (manejador nulo) y la sesión siguiente recibe un evento de semáforo nuevo
  (el anterior lo cierra el juego; reutilizarlo acababa en `err:f` por manejador inválido). El
  valor 1 de `RecvData` sale de documentación pública de homebrew, no de hardware.
- **Encontrado al seguir ese camino (resuelto en la entrada de arriba):** tras reiniciar el DSP
  el juego pide `y2r:u` para el vídeo de apertura.
- **Música del título:** medida en `boot` desde un arranque en frío (intro saltada con A en el
  fotograma 3000): el flujo estéreo (fuentes 0 y 1) encadena sus búferes en orden, sin huecos ni
  reinicios, y `play` va al 100 % ahí. No se ha escuchado; si suena mal, no está localizado.
- **`boot --snap` con `--wav`:** antes, con `--snap`, el WAV salía vacío. Ahora ambas opciones
  funcionan juntas. Consecuencia: la comparación "WAV idéntico" de las cinco escenas de la tanda
  anterior no comparaba audio (eran archivos de 44 bytes); la de la salida del camión sí (8,7 MB)
  y las capturas también.

## Actualización 2026-12-04 (velocidad, tercera tanda: fragmentos por lotes)

El bucle de fragmentos del rasterizador está reescrito. Antes cada píxel recorría entero el
camino (muestreo, etapas del combinador, pruebas, mezcla, escritura) decidiendo en cada paso qué
tocaba hacer; ahora los fragmentos de un triángulo que pasan la prueba de profundidad se reúnen
en lotes de 64 (`FragBatch`) y cada paso se aplica al lote entero (`shade`, `texenv`, `combine`):
la decisión se toma una vez por lote y los bucles interiores son aritmética fija de cuatro carriles.

- **Combinador por lotes.** Las entradas de cada etapa se copian por ranura y la función se elige
  fuera del bucle. Las ranuras constantes (búfer, constante, "anterior") solo se rellenan si
  alguna etapa las lee.
- **Interpolación de atributos con carriles fijos.** Se interpolan los once atributos siempre,
  en vez de recorrer la lista de los necesarios con índices: nada lee los demás y sale más barato.
- **Prueba de profundidad antes de interpolar**, así un fragmento tapado no paga la división de
  la corrección de perspectiva.
- **Mezclas que no mezclan.** "Sumar, origen x1, destino x0" se trata como mezcla desactivada.
- **Texels guardados ya en coma flotante** (misma conversión, hecha una vez al decodificar).
- **Destino y volcado por baldosas**, con camino directo para RGBA8, y `memory_fill` con relleno
  de tamaño fijo.

`bench_fragments`, ns por fragmento (un hilo, máquina con otras cargas): modulación con filtro
lineal 16-18 -> 12-14; sin textura 13-14 -> 10-11; cuatro etapas con mezcla 30-33 -> 16.

`boot`, ms por fotograma (mínimo de 4 medidas alternadas de 240 fotogramas, sin contar la carga;
16,7 ms es tiempo real):

| Escena | Tanda anterior | Ahora |
|---|---|---|
| Pantalla de título | 17,8 | 12,4 |
| Villa Raíz | 13,8 | 10,1 |

`play` ya no baja del 97 % en el título, en Villa Raíz ni en el camión (17 s cada uno). Las
capturas y el WAV de cinco escenas (77 archivos) y la salida del camión son idénticos byte a byte
a los del commit anterior. Mediciones locales en una sola máquina (Apple Silicon), no un benchmark
formal; nada de esto está verificado en hardware. El camino con corrección de perspectiva y el
muestreo de texturas siguen siendo por fragmento dentro del lote: ahí queda margen si alguna
escena más pesada lo pide.

## Actualización 2026-12-04 (velocidad, segunda tanda)

Medido con un perfil por etapas del hilo que procesa las listas (`kitsune_gpu::pica::profile()`,
que `boot --screens` imprime como `gpu ms: ...`). Cambios:

- **Etapa de geometría fuera del hilo principal.** `draw` solo lee los atributos de vértice y
  captura el estado; un hilo coordinador reparte cada dibujo entero (shader de vértices,
  ensamblado, recorte y preparación) entre hasta seis hilos y entrega los resultados al
  rasterizado en el orden en que se emitieron (`GeometryJob`, `geometry_main`). Con
  `KITSUNE_GPU_TRACE` la geometría se calcula en el hilo principal, porque la traza la describe.
- **Atributos de vértice leídos de una vez.** Antes cada componente de cada vértice era una
  lectura con reserva de memoria; ahora cada búfer se lee una vez por dibujo (`VertexFetcher`)
  y los vértices repetidos se localizan con una tabla en vez de un `HashMap`.
- **Texturas sin releer.** Una textura ya comparada con sus bytes no se vuelve a leer mientras
  nada haya escrito en memoria (cuenta de épocas: inicio de lista y cada volcado de los búferes).
- **Mezcla de colores:** `[v; 3]` compilaba a una llamada a `memset_pattern16` por fragmento.

`boot`, ms por fotograma (mínimo de 3 medidas de 300 fotogramas, sin contar la carga; 16,7 ms es
tiempo real):

| Escena | Tanda anterior | Ahora |
|---|---|---|
| Pantalla de título | 23,6 | 17,9 |
| Villa Raíz | 18,1 | 13,9 |
| Camión | 10,5 | 9,8 |

`play` va al 89-92 % en el título y al 100 % en Villa Raíz y en el camión. Las capturas y el WAV
de cinco escenas (y la salida del camión) son idénticos byte a byte a los del commit anterior.
Lo que queda en el título es rasterizado puro: unos 30 ms de CPU por fotograma repartidos entre
los hilos (14-33 ns por fragmento según `bench_fragments`); bajarlo más pide reescribir el
bucle de fragmentos (aritmética entera o por lotes), no reorganizar hilos.

## Actualización 2026-12-04 (camión bloqueado otra vez y música desordenada)

Dos fallos del mezclador nuevo, ambos en cómo se encadenan los búferes de una fuente:

- **Orden.** Se reproducían primero los búferes encolados y solo después el búfer embebido en la
  configuración. Un sonido con bucle llega como "inicio embebido (id 1) + bucle encolado (id 2)":
  se saltaba el inicio y el bucle no terminaba nunca, y el juego se quedaba esperando al salir del
  camión. Ahora el embebido va primero.
- **Reinicio.** Cuando el juego escribe un búfer embebido nuevo (o cambia el contador de
  sincronía) sobre una fuente que está sonando, empieza un sonido nuevo: lo anterior y su cola se
  descartan. Antes se conservaban, la cola de la música crecía con búferes repetidos (hasta 18) y
  la música sonaba desordenada o se perdía.

Además el DSP borra ahora las banderas de cambio de cada configuración tras leerla (el juego las
acumula con OR y no las borra). Observado: desde `truck2.state`, manteniendo derecha, se llega a
Villa Raíz con música continua; un arranque limpio mantiene la música del título más de 50 s.

Un savestate guardado antes de este cambio puede cargar con la música en silencio hasta que
empiece otra pista (su cola de búferes quedó vacía con el modelo antiguo). Con savestates nuevos
la música vuelve en menos de medio segundo tras cargar. La mezcla satura en picos aislados (274
muestras de 5,4 M en la escena del camión): falta el volumen maestro.

## Actualización 2026-12-04 (velocidad: el sonido se entrecortaba)

El sonido se cortaba porque la emulación iba por debajo del tiempo real (medido en un Mac de
4+6 núcleos): `play` daba 30 fps en la pantalla de título y 40 fps en Villa Raíz. Dos causas:

- **`play` presentaba la ventana en el mismo hilo que emulaba**, y presentar espera al refresco
  de pantalla: un fotograma de 23 ms se alargaba a 33 ms. Ahora la emulación va en su propio
  hilo, al ritmo de la consola, y la ventana solo muestra el último fotograma.
- **El renderizador por software**, cuyo cuello de botella era el hilo que procesa las listas de
  comandos, no el rasterizado:
  - el shader de vértices de los dibujos grandes se reparte entre el hilo principal y hasta tres
    auxiliares (`VertexPool`);
  - las franjas del búfer de render ya no pertenecen a un hilo fijo: cualquier hilo libre toma
    la siguiente franja atrasada (`PoolState`), y el hilo principal rasteriza también mientras
    espera, de modo que un núcleo lento no retiene a los demás;
  - los triángulos que no necesitan recorte no pasan por el recortador (sin reservas de memoria);
  - los fragmentos que la prueba de profundidad rechaza se descartan antes de texturizar;
  - las variables de entorno de depuración se leen una sola vez por punto de uso
    (`kitsune_gpu::debug_env!`): antes había una búsqueda real en cada escritura de registro.

`boot`, ms por fotograma (300 fotogramas desde cada savestate; 16,7 ms es tiempo real):

| Escena | Antes | Ahora |
|---|---|---|
| Pantalla de título | 29,1 | 23,6 |
| Villa Raíz | 25,8 | 18,1 |
| Camión | 13,1 | 10,5 |

`play` (con ventana y sonido) va ahora al 70-78 % de la velocidad real en el título, al 87-91 %
en Villa Raíz y al 100 % en el camión.

Las capturas y el WAV de esas escenas (y de la intro con Birch) son idénticos byte a byte a los
de antes de optimizar. **Sigue sin llegar a tiempo real en el título y en Villa Raíz**: ahí lo
que limita es el coste por fragmento (unos 0,9 M de fragmentos por fotograma en el título, a
15-37 ns cada uno según `bench_fragments`). Para que eso no rompa el sonido, la salida de audio
de `play` sigue el ritmo de la emulación: si va lenta, el sonido se ralentiza (baja de tono) en
vez de entrecortarse, y tras quedarse sin muestras espera a tener 50 ms antes de reanudar.
`play` avisa por consola cada 5 s cuando la emulación va por debajo del 97 % de la velocidad
real.

## Actualización 2026-12-04 (sonido)

El juego no sonaba porque el DSP HLE solo llevaba la cuenta de los búferes sin producir muestras.
Ahora `Dsp::audio_tick` decodifica y mezcla de verdad:

- **Decodificación** (`crates/kitsune-hle/src/audio.rs`): PCM8, PCM16 (mono y estéreo) y ADPCM de
  4 bits, con los coeficientes que el juego escribe por fuente en la región compartida
  (región+0x4F24) y el estado ADPCM de cada búfer.
- **Mezcla** (`dsp.rs`): por cada fuente activa se lee su configuración de 192 bytes (formato,
  multiplicador de frecuencia, ganancias, búfer embebido y cola de 4 búferes), se remuestrea con
  interpolación lineal y se suma con las ganancias izquierda/derecha de la primera mezcla. El
  resultado (160 muestras por fotograma de audio, 32728 Hz) se escribe en la mezcla final de la
  región (+0xA80) y se entrega a un sumidero compartido (`audio::SharedAudio`).
- **Salida**: `play` reproduce el sumidero por el dispositivo de salida por defecto (cpal,
  dependencia de desarrollo, anotada en `THIRD_PARTY_NOTICES.md`), remuestreando a la frecuencia
  del dispositivo; sin dispositivo de audio sigue funcionando en silencio. `boot --wav archivo`
  vuelca el audio a un WAV estéreo de 16 bits.

Observado con `boot --frames 3300 --wav`: efectos de menú al pulsar A y música de la pantalla de
título (dos fuentes ADPCM mono, una por canal), sin saturación. Comprobado solo con mediciones de
la señal (RMS, cruces por cero), no escuchado contra una consola.

**No implementado:** filtros (simple y bicuadrático), mezclas auxiliares, volumen maestro y
efectos (reverberación/retardo), y las banderas de cambio de la configuración (su significado no
está en la página de 3dbrew consultada; se lee la configuración entera cada fotograma). Las voces
en curso no van en los savestates: tras cargar uno, un sonido que estaba sonando se pierde hasta
que el juego encola el siguiente búfer. **Sin verificar en hardware.**

## Actualización 2026-12-04 (pantalla de título comparada con una referencia)

- El usuario aportó una captura de referencia de la pantalla de título. Comparada con la nuestra
  (`tests/local/title.state`, fotograma 3000; captura a 2x en el 3100): logos, fondo y barra
  coinciden. Dos falsas alarmas: a tamaño nativo el contorno blanco de "OMEGA RUBY" hace que las
  letras parezcan blanquecinas (a 2x se ven rojas, igual que la referencia), y "PRESS START"
  **parpadea** con periodo de 200 fotogramas, así que las capturas en múltiplos de 200 lo pillan
  apagado. No se encontró ningún defecto de render en el título ni en la demo de apertura (3600 a
  4800) con la compilación actual; lo que se veía mal antes era probablemente la heurística de
  presentación ya eliminada.
- La traza de la GPU (`KITSUNE_GPU_TRACE`) ahora anota por dibujo los registros de las seis etapas
  del combinador y el color y UV del primer vértice.

## Actualización 2026-12-04 (salida del camión: modelo de fuentes del DSP)

- **Síntoma:** al llegar a la puerta del camión el evento de salida arrancaba (pantalla inferior
  atenuada, personaje sin control) y no terminaba nunca.
- **Causa:** el evento reproduce un efecto de sonido y espera a que acabe, y el modelo HLE de
  fuentes del DSP nunca veía ninguna fuente: (1) `SRC_CONFIG_OFFSET` estaba mal calculado
  (`0x1D24`; lo correcto es `(0x9E92 - 0x8000) * 2 = 0x3D24`, que es donde el juego escribe tras
  convertir la dirección que le da el pipe 2), y (2) las longitudes y la posición se leían como
  `u32` little-endian cuando el DSP las guarda como dos palabras de 16 bits con la alta primero.
  Corregidos ambos; test nuevo (una fuente con búfer embebido de 400 muestras termina al tercer
  frame de audio y publica su id como último terminado).
- **Resultado (capturas propias):** el personaje sale, mamá habla ("JAV, ya hemos llegado, cielo")
  y se llega a **Villa Raíz** con control, con la escena exterior dibujada. Sigue **sin audio real**
  (no se mezclan muestras; no se respeta el bucle ni la frecuencia de cada fuente, así que la
  duración de los sonidos es aproximada).
- Snapshot local: `tests/local/littleroot.state` (fotograma 22000, delante de casa).
- Pendiente: defectos visuales 3D que el usuario ve en escenas anteriores (sin concretar todavía);
  candidato principal, la iluminación por fragmento sin implementar.

## Actualización 2026-12-04 (pantalla superior negra resuelta: saltos de búfer de comandos)

- **Causa de la pantalla superior negra (y del "Birch no se dibuja").** El juego encadena los
  búferes de comandos de su escena 3D con `GPUREG_CMDBUF_JUMP0/1` (`0x23C/0x23D`): la lista que
  envía mide 0x20 bytes y solo programa `SIZE0/1` y `ADDR0/1` y salta; cada búfer (material, malla,
  uniformes) termina reprogramando un canal y saltando al siguiente. Nuestro Pica trataba el salto
  como **llamada anidada con retorno y límite de profundidad 8**, así que la cadena se cortaba tras
  8 saltos y **ninguna malla 3D llegaba a dibujarse** (solo los quads 2D y de posproceso). Ahora es
  un **salto real**: se abandona el resto del búfer actual y se sigue en el destino, de forma
  iterativa (tope de 65 536 saltos por lista enviada para no colgarse con una cadena cíclica).
  Tests: cadena de 12 búferes alternando canales y búfer que salta a sí mismo.
- **Eliminada la heurística de presentación** (`Gsp::presentation_source` y
  `display_transfer_keyed`): sustituía la fuente de la transferencia superior por el target 3D y
  superponía la UI con clave de negro. Tapaba este mismo fallo; con los saltos correctos el juego
  compone solo (la escena de Birch es una textura sobre la pantalla del PokéNav en una escena 3D) y
  la heurística corrompía la imagen. La sección "Problema abierto principal: el profesor Birch no
  se dibuja" de más abajo queda **obsoleta** (se conserva como historial; su hipótesis de que
  faltaba un paso de composición era errónea).
- **Resultado (capturas propias, sin verificar en hardware):** el camión se ve (interior, cajas,
  personaje, puerta abierta con luz); el personaje se mueve con la cruceta y el menú responde. La
  pantalla de confirmación del nombre muestra el PokéNav dentro del camión. No he comprobado aún la
  salida del camión ni Villa Raíz.
- **Servicios añadidos por el camino** (no eran la causa, pero fallaban al cargar `DllField`):
  `fs:USER` `OpenArchive`/`OpenFile`/`CloseArchive` sobre SelfNCCH (RomFS con selector 0 y el
  `icon` del ExeFS con selector 2; `RomImage::with_icon`), `ndm:u` `ResumeDaemons` (`0x0007`) y un
  stub `cecd:u` (StreetPass; responde éxito sin datos a `0x0012`, **no** es el comportamiento real
  de una consola sin buzón).
- Sin cambios en el formato de snapshot. Snapshots locales nuevos: `tests/local/pre-field.state`
  (fotograma 12500, último diálogo de Birch) y `tests/local/truck2.state` (17000, camión).
- Pendiente conocido: iluminación por fragmento, `nwm::UDS` sin handle de evento, audio.

## Actualización 2026-12-04 (se llega al mundo; pantalla superior negra)

- **Segundo y tercer error fatal tras el nombre, resueltos.** Con `err:f` visible, cada parada salió
  en el log: (1) `ndm:u` `EnterExclusiveState` (`0x00010042`) y `APT` `ReplySleepQuery`
  (`0x003E0080`) sin implementar → `Throw 0xD900182F`; ahora se aceptan (más
  `LeaveExclusiveState` y `ReplySleepNotificationComplete`). (2) SVC `0x1E` `CreateMemoryBlock`
  sin implementar; ahora crea un bloque sobre memoria propia del proceso (sin contenido propio:
  `default_address` apunta a la memoria; no se soporta dirección 0). (3) `cfg:u` bloques
  `0x00090000` (id único de consola, valor arbitrario) y `0x000D0000` (versión de EULA, layout
  **supuesto**) ausentes → `Throw`; añadidos. Además `gsp::Gpu` `SetAxiConfigQoSMode` (`0x0010`)
  se acepta, y `nwm::UDS` queda registrado como stub (responde éxito sin datos: el juego inicializa
  la red local y sondea balizas sin encontrar a nadie; **no** devuelve el handle de evento que
  `InitializeWithVersion` debería dar).
- El stub ahora registra cada comando que recibe (`[servicio] stubbed command ...`).
- `Cfg::load_state` fusiona: los bloques del snapshot sustituyen a los actuales y los añadidos
  después a los valores por defecto se conservan (así los snapshots viejos siguen sirviendo).
- **Estado:** tras la intro el juego entra en la escena del camión: la **pantalla inferior muestra
  el PokéNav (CartoNav)** y la GPU dibuja (~890 000 draws en 6000 fotogramas), pero la **pantalla
  superior queda negra**. Es el siguiente problema (render/presentación 3D; la iluminación por
  fragmento sigue sin implementar). Sin investigar todavía.
- Pendiente menor: `fs:USER` `0x080C00C2` (`OpenArchive` de SelfNCCH, id 3, ruta vacía) responde
  error; el juego continúa.
- Snapshot local: `tests/local/truck.state` (fotograma 17000, camión). Se genera desde
  `name-confirm.state` con `--press A@N:10` cada 200 fotogramas desde 11020.

## Actualización 2026-12-04 (resuelto el bloqueo tras el nombre)

- **Causa real del "no avanza" tras confirmar el nombre:** el juego lanzaba un **error fatal**. Al
  confirmar, llama a `ControlMemory` con la operación **MAP** (`op 4`, destino `0x0E000000`, origen
  un bloque del heap, 0x2000 bytes: una pila de hilo) y el kernel devolvía `0xE0E01BF5`; el juego
  intentaba entonces conectar al puerto `err:f` (`ConnectToPort`), que también fallaba, y se quedaba
  parado. No era una divergencia de CPU/FPU/timing.
- **Arreglos:** `ControlMemory` implementa MAP (4), UNMAP (5) y PROTECT (6). MAP **mueve** las
  páginas a la región espejo `0x0E000000..0x10000000` (el espacio de direcciones no soporta alias);
  en hardware el origen sigue reservado, así que `QueryMemory` sobre el origen difiere (**no
  verificado en hardware**). El juego hace después PROTECT del origen con permiso 0, que se acepta
  como no-op. `ConnectToPort` entrega ahora una sesión a cualquier servicio registrado con ese
  nombre, así que los `Throw` de `err:f` se ven en el log (`[err:f] Throw [...]`: la segunda palabra
  es el código de resultado y la tercera el `pc`).
- **Resultado (headless, desde snapshot):** tras tocar la tecla de confirmar aparece "Así que eres
  JAV..." con Sí/No; con A sigue a "¡Ah, claro!" y espera entrada. Lo siguiente está sin explorar.
- Snapshots locales: `tests/local/kitsu.state` (teclado del nombre, fotograma 10231) y
  `tests/local/name-confirm.state` (pregunta Sí/No, fotograma 11000).
- Truco de diagnóstico: `--trace-svcs` + `grep returned` muestra las SVC que devuelven error.

## Actualización 2026-12-04 (savestates)

- **Snapshots del emulador** (`Kernel::save_state` / `Kernel::load_state`): guardan kernel (hilos,
  objetos, handles), todos los servicios HLE (incluidas las sesiones de archivo abiertas y los
  almacenes de guardado compartidos), el estado del Pica y toda la memoria del proceso. Formato
  binario propio (`kitsune_memory::state`), sin dependencias nuevas; solo lo lee la build que lo
  escribió (cabecera con versión: hay que subir `VERSION` en `kitsune-kernel/src/state.rs` si cambia
  cualquier layout). No guarda diagnósticos, trazas ni watches.
- **Uso en `boot`:** `--save-state <archivo>` (al terminar la corrida), `--load-state <archivo>`
  (los fotogramas siguen siendo absolutos: `--frames`, `--press`, etc. cuentan desde el arranque) y
  `--state-hash` (hash del estado, para comparar corridas). **En `play`:** F5 guarda y F9 carga
  (`--state <archivo>`, por defecto `tests/local/kitsu.state`; `--load-state` lo carga al iniciar).
  El camino de `play` compila pero **no se ha probado** con la ventana.
- Un snapshot contiene la memoria del juego: **nunca se versiona** (usar `tests/local/`, ignorado).
- **Medido:** llegar al primer diálogo de Birch (fotograma 2600) tarda ~23 s desde el arranque;
  cargar el snapshot y avanzar 400 fotogramas tarda ~3,6 s. El estado tras cargar y avanzar a 3000
  es **idéntico byte a byte** (mismo hash) al de una corrida directa a 3000 con los mismos
  argumentos. Ojo: con y sin `--screens` el estado difiere (el GSP se comporta distinto con sink),
  así que hay que comparar corridas con las mismas opciones.
- De paso, los servicios se sondean en orden de nombre (antes dependía del orden del `HashMap`).
- Snapshot local de ejemplo: `tests/local/birch-2600.state` (generado con las pulsaciones
  `A@600 A@1100 A@1400 A@1700 A@2000 A@2300`).

## Actualización 2026-12-04 (diagnóstico del "bloqueo")

- Añadido `KITSUNE_EVENT_TRACE=1` (kernel): imprime por stderr la creación de objetos, `CreateEvent`,
  `SignalEvent`/`ClearEvent`, `ReleaseSemaphore` y cada `ArbitrateAddress` (dirección, tipo, valor,
  memoria, lr, tick).
- **Corrección al diagnóstico anterior:** el estado "todos los hilos esperan" (hilos 1-6 con las
  mismas esperas) es el **estado de reposo normal**: es idéntico ya en el fotograma 120. No es un
  deadlock. Identificados los objetos: 6 = semáforo del hilo 2 (nunca se libera en toda la
  ejecución), 11/12 = eventos de APT, 15 = evento propio del juego (nunca señalizado por SVC),
  41 = evento de interrupción de GSP, 45 = interrupción de DSP (se limpia/señaliza cada ~1,3 M
  ticks; el hilo 6 sigue ciclando). El hilo principal sigue vivo: espera el árbitro `0x5f2ca4`
  (kind 1) y el hilo 4 lo señaliza (kind 0) en cada vblank (6995 veces en 7000 fotogramas).
- La repro de la sección de Birch está desactualizada: con `start` el menú de idioma no pasa de
  "Begin game"; hace falta `--press A@1400` (y A@1700/2000/2300). Tras eso aparece Birch.
- En ejecución headless, los pulsos de A (de 4 a 295 fotogramas, con huecos) **no** avanzan el primer
  diálogo de Birch; mantener A pulsado sí avanza una página y luego se queda (necesita otro flanco).
  Causa sin determinar; pendiente probar el mismo guion en `play`. Hasta entonces no está probado
  que el juego se bloquee tras el nombre en esta versión.
- `KITSUNE_NO_GPU=1` acelera el avance headless ~2x (7000 fotogramas: 28 s frente a 57 s).

## Actualización 2026-12-01 (trabajo de esta sesión)

- **Frontend de escritorio en tiempo real** (`cargo run --release -p kitsune-hle --example play
  -- <dump> --shared-font <font>`): ventana, teclado y ratón→toque; permite jugar/probar en vivo en
  el Mac en vez de corridas headless de minutos. Guarda `/tmp/kitsu-{top,bottom}.png` y
  `/tmp/kitsu-state.txt` (frame, captures, contadores GPU, y cada hilo no terminado con lr/sp/pila y
  los objetos en que espera) cada ~2 s. Dependencia `minifb` (solo dev), anotada en NOTICES.
- **La intro se puede pasar y se alcanza el teclado del nombre.** La charla de Birch avanza
  manteniendo A/B alternando (fast-forward); el teclado del nombre funciona (D-pad/toque escriben;
  confirmar). El "no avanza" de la intro era sobre todo patrón de entrada, no lógica.
- **Render 3D:** añadida **niebla lineal** (fog mode 1, fórmula de 3dbrew, con test). Siguen sin
  implementar: iluminación por fragmento, niebla exponencial (LUT), proctex, stencil, LOD.
- **Audio/DSP (HLE):** handshake de pipe-2 con el layout correcto de las 15 estructuras; modelo de
  **estado de fuentes** (24) que enqueuea buffers, avanza `buffer_position`/`current_buffer_id`,
  escribe `SourceStatus`, `DspStatus` y `FinalMix` (silencio) y señaliza el interrupt por frame de
  audio. No decodifica muestras.
- **Servicios:** registrados stubs `frd:u` y `boss:U` (responden éxito).
- **`fs` más completo:** secure values anti-editado (`0x0875/0x0876`, `0x0865/0x0866`,
  `0x086E/0x086F`, `ControlSecureSave`), `RenameFile`/`RenameDirectory` (`0x0805/0x080A`) y sondas
  de medio/cartucho. Se reporta **sin SD** (`IsSdmcDetected/Writable=0`, cartucho insertado): al
  presentar una SD/extdata vacía el juego mostraba **"corrupted SD card"** al arrancar; con la SD
  ausente la omite. Los almacenes secure/rename del save del cartucho se mantienen.
- **Sincronización del kernel auditada contra Azahar.** Se verificó que el ABI de registros de
  `WaitSynchronization1` (`r0=handle, r2:r3=timeout`) y `WaitSynchronizationN` (`r0`/`r4`=timeout,
  `r1`=handles, `r2`=count, `r3`=wait_all; el `out` se devuelve en `r1`) **ya coinciden**, y que el
  mapeo de tipos del árbitro es **Signal=0 / esperas=1..4, decremento=2|4, timeout=3|4** (el enum
  con Signal=4 es el de Switch, no el del kernel 3DS). Conclusión: el congelamiento **no** está en
  el ABI de espera/señal. Corregida una divergencia de fidelidad: los árbitros **timed** ahora
  devuelven `Timeout` aunque no lleguen a esperar (como Azahar); test añadido.
- **Problema abierto actual (el bloqueante de "no avanza"):** tras confirmar el nombre, el juego
  carga el mundo (`fs` termina en `CloseArchive`; el save lo formatea él mismo y está bien) y luego
  **se bloquea en lógica**: todos los hilos persistentes esperan y ninguno está listo. Objetos
  observados: semáforo 6 (hilo 2, prio 0x18), eventos 11/12/15 (hilo 3), evento 41 (hilo 4), evento
  **Sticky 45** junto al sondeo del DSP (hilo 6, prio 0x24, `pc=0x18c6d8`), y árbitros (hilos 1 y 5).
  Desensamblado: el `pc=0x10f748` común es el **wrapper de `svcWaitSynchronizationN` (SVC 0x24)**;
  los `lr` 0x160xxx son un **dispatcher de espera** que llama a helpers de árbitro/evento. Los ~280
  hilos "exited" salieron por el stub normal `0x131fdc`, es decir **ningún worker crasheó**.
  Conclusión: **NO es una feature que falte** (se descartaron presentación, entrada, save/fs,
  DSP/audio, 3D y frd/boss); es una **divergencia de emulación (CPU/FPU/timing)** que hace que la
  lógica de hilos del juego espere en vez de señalizar. Los frames solo avanzan por VBlank (pantalla
  congelada). Resolverlo requiere **RE comparativa contra Azahar** (localizar dónde diverge el estado
  de CPU y por qué) — trabajo grande y abierto, no un arreglo rápido.

## (Obsoleto, resuelto el 2026-12-04) Problema abierto principal: el profesor Birch no se dibuja

> **Resuelto:** la causa eran los saltos de búfer de comandos (ver la actualización de arriba).
> Lo que sigue es historial de la investigación.

En la introducción (tras Start, texto "Hi! Sorry to keep you waiting!") la pantalla superior
debería mostrar la escena con contenido (en la referencia que ejecuté con Azahar: un bosque verde
con haces de luz y sprites de Pokémon) y el cuadro de diálogo. Nosotros mostramos solo el cuadro de
diálogo sobre negro.

> **Corrección 2026-11-29 (referencia Azahar).** Ejecuté el mismo ROM con Azahar (el que ya estaba
> descargado en el equipo del usuario), usando su servidor RPC para observar, sin copiar código. En
> la escena del discurso de Birch (`"We humans live alongside Pokémon…"`) la pantalla sí muestra el
> bosque y los Pokémon. Leyendo la memoria de invitado en ese momento: `0x082859f8`/`0x0828708c`
> tienen vtable `0x005e0f9c` y `+0x144`/`+0x148` = `0`, **igual que en nuestro emulador**; los
> descriptores (`+0x38`) también coinciden (globales `0`, un nodo `1`). Es decir, las listas vacías
> de `+0x144` son normales y **no** son la causa. Toda la teoría de "falta el callback" que sigue en
> esta sección queda refutada; el fallo debe estar en la GPU/render o en un recurso, no en el
> registro de escena. La descripción de "fondo gris con degradado amarillo" también era incorrecta.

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
- `at` = dirección vigilada en todas las escrituras observadas (son `str` alineados), así que los
  valores del fotograma 1205 (`0x109c4cdc` y `0x00001210` en un objeto, `0x00044ca9` y
  `0x138eac0c` en el otro) son válidos como palabras, pero no como punteros. Los dos objetos se
  construyen **una sola vez** en toda la ejecución, justo al entrar en la intro (fotogramas
  3242/3244), así que esas escrituras previas son memoria estática reutilizada por otra escena,
  no el registro de callbacks. El registro de la intro empieza de cero.
- El constructor lo invoca `DllSequence` en `0x6f9b90` a través del ayudante genérico `0x48225c`
  (que llama a `0x39b818`); es decir, la escena de la intro la monta `DllSequence`, no el código
  propio de `DllSangoIntro`.
- `DllSangoIntro` no tiene ningún `str` directo a `[objeto+0x144]`/`[objeto+0x148]`; el registro
  debe hacerse llamando a una API del módulo principal o de `DllSequence`. En `DllSequence` la
  función `0x6f45ac` guarda `[r4+0x2c]` en `[r1+0x144]` y pone el byte `[r1+0x148]` a `1`
  (`0x6f45ec` y `0x6f4604`), con la particularidad de que solo lo hace si `[r1+0x144]` es
  negativo (sentinela `-1`). Hay dos rutas de reinicio que ponen `-1`/`0` (`0x6f8e4c`/`0x706f1c`).
  Pero `0x6f45ac` aparece como puntero en una tabla de `DllSequence` (`0x70a920`), es decir, es un
  método virtual de una clase interna de `DllSequence`, no el setter de la clase de los dos
  objetos globales. Queda como candidato débil, no confirmado.
- La clase de los dos objetos globales es del módulo principal: vtable `0x005e0f9c` (64 métodos en
  la ventana volcada). Sus slots `+0x44`/`+0x4c` son `0x4ccb58`/`0x4cde60`, como ya constaba.
  Ninguno de sus métodos virtuales escribe `+0x144`/`+0x148`; el `str` a esos campos lo hacen
  funciones de escena no virtuales del módulo principal (p. ej. `0x10b444`, `0x10be6c`,
  `0x114fa8`, `0x11c564` en `.text`), así que el adjunto del callback se hace desde el montaje de
  la escena, no desde un método del objeto.
- `DllSequence` y `DllSangoIntro` exportan **la misma interfaz** (`nnroControlObject_` y
  `SetIsCallDraw`): son módulos pares, no padre/hijo. Las llamadas entre CROs pasan por
  trampolines `ldr pc,[pc,#4]` (confirmado: el `bl` de `0x6f9b8c` salta al trampolín `0x6f3470`,
  que carga `0x0048225c`), por eso escanear `bl` sobre el `.cro` en bruto no sirve.
- Con `--cover` (granularidad normal) sobre los fotogramas 3150–3350, que incluyen la
  construcción de la escena: el código de `DllSangoIntro` se ejecuta mucho (2791 direcciones,
  ~10 700 instrucciones) y su `nnroControlObject_` (`0x71ef74`) se ejecuta; `SetIsCallDraw`
  (`0x71ee5c`) no. En esa ventana la ruta de reinicio `0x6f8e4c` sí se ejecuta (2 veces) y el
  candidato `0x6f45ac` **no**. Una ventana tardía (4700–5000, ya con el diálogo) tampoco lo
  ejecuta. Con `--watch`/`--trace-pc` tampoco se vio ninguna escritura a los campos tras el
  fotograma 3244.
- Herramienta mejorada (2026-11-29): `--watch`/`--watch-read` ya no fuerzan ejecución de una en
  una instrucción. El intérprete publica `pc`/`lr`/`sp` en el momento del acceso
  (`Memory::note_cpu_state`) y el hit de memoria los lleva, así que el aviso se atribuye a la
  instrucción exacta sin perturbar el scheduling. Con esta versión las 22 escrituras salen en los
  mismos fotogramas y desde los mismos `pc`/`lr` que antes. `--trace-pc` también lo registra ahora
  el intérprete (`DecodeCache::trace_hits`), así que ya no ejecuta de una en una: sobre
  3100–3400 da los mismos recuentos que `--cover` (33 construcciones, 46 del constructor, 87
  llamadas a `0x1289ec` en toda la ejecución). `--cover` sigue siendo lo barato para "qué se
  ejecuta".
- Con `--trace-pc` no perturbador, `0x1289ec` se llama 87 veces en toda la ejecución con `r0`
  apuntando a nodos del heap (`0x81f…`, `0x824…`, `0x832…`); **nunca** recibe `0x082859f8` ni
  `0x0828708c`. Es una rutina genérica de montaje de otros nodos; las escrituras del fotograma 1205
  eran memoria estática reutilizada, no el registro de estos dos objetos.
- Tras construir cada global, `DllSequence` (`0x6f9bd4`) llama al método virtual de su vtable en
  `+0x104` = `0x4820e4` (19 veces en la ventana). Ese init tampoco escribe `+0x144`/`+0x148`, así
  que el adjunto del callback es un paso posterior y específico de la escena.
- El módulo **no está muerto**: sobre los fotogramas 4700–5000 su código ejecuta ~107 000
  instrucciones y llama a `DllSequence` por los trampolines del inicio del CRO (`0x7181d8` →
  `0x706e34`, 150 veces, es decir cada 2 fotogramas; `0x7181e8` → `0x706ca0`, 900 veces; ...). Su
  `nnroControlObject_` (`0x71ef74`) recibe cmd `1` (guarda el contexto `0x723594` en `0x723528`) y
  cmd `0/3/4` (consultas); los punteros que devuelve (`0x719660`, `0x719380`) no se llaman, así
  que el motor conduce el módulo por los punteros de sus nodos de escena. Falta el adjunto por una
  condición/dato del montaje, no por código que no corre.
- Con `--watch-read` en los cuatro campos, desde el fotograma 3351 (cada 2 fotogramas) el pase de
  escena lee `+0x144` desde `0x39b38c` y `0x39b438` (625 + 625 lecturas hasta el 3600). El
  consumidor está activo y encuentra el campo a 0: no es que el pase no llegue, es que no hay
  callback que consumir.
- Los dos `str` a `+0x144`/`+0x148` que sí se ejecutan en el montaje (`0x1217d4`, `0x1211c0`)
  trabajan sobre objetos del heap `0x08c8xxxx` (`r6 = 0x8c801a0/0x8c8033c/0x8c804d8`) y escriben
  `0` o bits de flags, no un puntero; son inicializadores de otros nodos, no el adjunto que falta.
- Comprobación en ejecución normal (volcado directo, sin watch) en el fotograma 5100 con el
  diálogo ya visible: `0x082859f8+0x144` y `0x0828708c+0x144` valen `0`, igual que `+0x148`. Los
  dos objetos comparten vtable `0x005e0f9c` y `+0x140 = 0x082258a4` (dos instancias de la misma
  clase) pero difieren en `+0x13c`. Confirma que en el momento de dibujar el registro sigue vacío.
- **Corrección importante (2026-11-29)**: el registro de callbacks sí existe; lo que ocurre es
  que los descriptores de los dos globales no lo piden. `DllSequence` construye cada nodo desde un
  descriptor y en `0x6f9c2c` solo llama al "attach" (`0x38c6f4`, que escribe `+0x144`/`+0x148`) si
  `[descriptor+0x38] != 0`. Los descriptores de los globales (`0x08265470` y `0x08265694`) tienen
  `+0x38 = 0`; cuatro nodos de la misma clase (`0x08291cf4`, `0x08297b8c`, `0x08299be0`,
  `0x082c6f60`, con descriptores `0x0827a714`, `0x0827b4e4`, `0x0827ba38`, `0x0827f764`) tienen
  `+0x38 = 1` y reciben `+0x144 = 0x08226d20` y `+0x148 = 0x08226d68`.
- Esas dos direcciones son estructuras estáticas con vtable `0x005ddb28`/`0x005ddb74`; la primera
  contiene un array de 12 punteros (`0x08225e1c`, `0x08225ecc`, …) que parecen los nodos de dibujo
  reales. La lista **no está vacía en general**: existe y se adjunta a esos cuatro nodos.
- Forzar `+0x144 = 0x08226d20` y `+0x148 = 0x08226d68` en los dos globales con
  `--or-u32-at 3400` **hace que el pase sí se ejecute**: con `--cover` sobre 3500–3600, `0x4f1ba4`
  y `0x4f20e4` corren 250 veces cada uno (cada fotograma). Pero la pantalla sigue negra: ese pase,
  por tanto, es composición (lee el buffer fuera de pantalla vacío), no el contenido de Birch. El
  `+0x144` de los globales está vacío porque nadie les registra el pase de *contenido*, y la lista
  compartida de los cuatro nodos es la de composición.
- Los cuatro nodos con `+0x38 = 1` **no** son los que se dibujan cada fotograma: `--watch-read`
  sobre sus `+0x144` da **una sola lectura** (en el montaje, fotogramas 3262/3268) y ninguna más
  hasta el 5100. En cambio el `+0x144` de los globales se lee 3500 veces (cada fotograma) y el pase
  `0x39b338` los despacha; los métodos de pase de los cuatro (`0x4f1ba4`, `0x4f20e4`) no se
  ejecutan en 4700–5000. Es decir, los globales **sí** son los nodos de escena por fotograma, y
  siguen sin callbacks, pero la lista compartida de los cuatro no es el contenido de Birch.
- Sondeo de las **19 instancias** de la clase (vtable `0x5e0f9c`, localizadas con `--find` en el
  fotograma 3400) con `--watch` en su `+0x144` de 0 a 3600: solo cuatro (`0x08291cf4`,
  `0x08297b8c`, `0x08299be0`, `0x082c6f60`) reciben escritura no nula (`0x08226d20`) en
  3262/3268/3272/3322; las otras 15, **incluidos los dos globales**, solo tienen ceros del
  constructor. Y esas cuatro no se despachan después. En la intro no se registra ningún callback
  de contenido en estas instancias.
- Nueva sonda `KITSUNE_DRAW_TARGETS`: sobre 0–5100 solo hay **dos destinos de dibujo** en toda la
  ejecución, `0x18070800` y `0x18256a00` (256×512 RGBA8), que son los buffers de pantalla. No hay
  ningún destino fuera de pantalla: los dibujos de contenido de Birch nunca se envían a la GPU.
  (Además, `0x180fd000` no está mapeado en nuestras ejecuciones, así que la dirección que constaba
  en este documento no aplica a esta secuencia.)
- El actualizador por fotogramas del módulo está en `lr = 0x718c84` y `0x71b244/0x71b270/0x71b344/
  0x71b39c` (módulo), que llaman a los getters de `DllSequence` `0x706e34`/`0x706ca0` a través de
  los trampolines `0x7181d8`/`0x7181e8`. El código `0x71b200..` es el bucle de actualización; todavía
  no se ha localizado dentro de él la construcción/envío de la lista de comandos de contenido.
- **Diferencial de GPU (2026-11-29).** En la escena real, `KITSUNE_GPU_TRACE` muestra los dibujos
  de composición: quads de pantalla completa que muestrean texturas en `0x180fd000`/`0x18419800`
  (físicas) sobre un target 256×512 RGBA8, y `KITSUNE_DRAW_TARGETS` solo ve `0x18070800`/`0x18256a00`
  (`taddr == cached` en los 105 últimos dibujos). Comparado con Azahar en la misma escena: los
  buffers `0x1F070800` (todo negro `00 00 00 ff`) y `0x1F0FD000` (todo `80 80 00 ff`) son
  **idénticos en ambos**, así que no contienen el bosque. El contenido se arma desde otro buffer o
  pase, y el fallo está en la composición/render, no en estos dos.
- **Diferencial de VRAM (2026-11-29).** Leí toda la VRAM (`0x1F000000..0x1F600000`) en Azahar y en
  nosotros en la escena: las texturas del bosque (`0x1F17E000..0x1F26xxxx`, con muchos verdes y
  alta diversidad de color) son **idénticas byte a byte** en ambos. Es decir, la subida de texturas
  y los recursos coinciden; el fallo está en el render/composición/display-transfer, no en la carga.
  Las transferencias de pantalla de la intro copian `0x1F0A0800→0x1F000000` (superior) y
  `0x1F08C800→0x1F300000` (inferior) con flags `0x1004`; ninguna usa la región del bosque, así que
  la pantalla compuesta se arma en otro sitio.
- **Diferencial del framebuffer final (2026-11-29).** En la misma escena, el buffer superior
  `0x1F300000` tiene en Azahar la imagen del bosque (20 070 colores distintos) y en nosotros está
  **todo a cero**. Además, en nuestra ejecución `--watch` no ve **ninguna** escritura a
  `0x1F300000` y `--watch-read` no ve **ninguna** lectura de las texturas del bosque
  (`0x1F17E000`, `0x1F22F000`, `0x1F255000`), aunque esos bytes existen en VRAM. Es decir, la
  composición que produce el buffer final y que muestrea el bosque no ocurre en nuestro emulador.
- **Pista GSP/PICA (2026-11-29).** Nuestro GSP trata los comandos GX `0x01` (ProcessCommandList),
  `0x02` (fill), `0x03` (transferencia) y `0x04` (texture copy); el `0x05` es
  **FlushCacheRegions** según 3dbrew (GSP Shared Memory), así que ignorarlo es correcto. No hay
  fallos de GX ni de PICA en la ejecución. La lista grande de escena (`0x1651abf0`) se ejecuta sin
  error pero no referencia las texturas del bosque, que siguen sin muestrearse.
- **Framebuffer de scanout (2026-11-29).** Con `KITSUNE_GSP_DEBUG`, la memoria compartida del GSP
  está en `0x10002000` y la descripción superior apunta a `left = 0x1F300000`, stride `0x2D0`,
  formato `Rgb8` (id 1). En Azahar la memoria compartida está en la **misma** dirección
  `0x10002000` con la misma descripción (`left = 0x1F300000`, stride `0x2D0`), así que la cola de
  comandos GX (`0x10002800`) es comparable entre ambos. En el fotograma 6500 nuestro
  `0x1F300000` tiene 1091 colores RGB distintos (sobre todo cuadro de diálogo blanco/negro y
  naranjas de UI) y solo 406 píxeles verdosos; en Azahar el mismo buffer es el bosque (20 070
  colores). Nuestro scanout tiene la UI pero no el bosque.
- **Sondas GX/tex (2026-11-29).** `KITSUNE_GX_SCAN` marca coincidencias en las listas en los rangos
  del bosque, pero al mirar los valores (`0x1F1F1F1F`, `0x03020100`, …) se ve que son **datos**, no
  direcciones: el heurístico por rango da falsos positivos. `KITSUNE_TEX_SCAN`, que sí comprueba
  cada `texture()` real, no registra **ninguna** textura en `0x18100000..0x1826FFFF`, aunque esos
  bytes de VRAM coinciden con Azahar. Queda por determinar si esa región es una textura subida, un
  render target o un asset, y quién la consume; el heurístico de listas no sirve para eso.
- **Origen de la VRAM del bosque (2026-11-29).** Con `KITSUNE_FOREST_WRITE`, la región del bosque se
  llena con **DMA** desde el heap lineal (`src 0x14xxxxxx → dst 0x1F1xxxxx`), es decir, son assets
  subidos, no un render target; coincide con lo que tiene Azahar. La única escritura recurrente en
  ese rango es el write-back del render target `0x1F256A00` (256×512) cada fotograma. Aun así,
  `KITSUNE_TEX_SCAN` no ve que `texture()` muestree ninguna textura de ese rango, así que nuestros
  dibujos de escena no usan esas texturas subidas.
- **Parseo de la lista de escena (2026-11-29).** Parseé la lista de Azahar (`0x164da900`, 2764
  words) con el mismo formato que `run_list_at`. Las 4 coincidencias en el rango físico del bosque
  resultan ser escrituras a los registros `0x50` y `0x2CC` con valores tipo dato (`0x03020100`,
  `0x03025c19`), no direcciones de textura. Las texturas que sí muestrea esa lista están en FCRAM
  (`reg 0x85 → phys 0x212C8A00`, etc.), y el color buffer que configura es `0x18070800`
  (coincide con nuestro target de dibujo). La lista **no** referencia la VRAM del bosque.
- **Volcado del target al hacer flush (2026-11-29).** Añadí `KITSUNE_DUMP_TARGET=<phys>:<archivo>`,
  que escribe el render target justo antes de su write-back. El target `0x18070800` en el fotograma
  6500 tiene 452 colores (blancos/negros/marrones del diálogo y la UI) pero **ningún verde de
  bosque**. Es decir, no es un artefacto de timing ni de un clear posterior: nuestra GPU
  verdaderamente no dibuja el bosque, aunque la CPU y los recursos coinciden con la referencia.
- **Hallazgo clave (2026-11-29): la GPU SÍ dibuja a Birch.** Con
  `KITSUNE_DUMP_TARGET=18256a00:/tmp/tgt2.bin` volqué el otro render target al hacer flush y contiene
  exactamente la escena esperada: fondo gris con degradado amarillo, foco elíptico y el sprite de
  Birch (18 603 colores distintos, 2 694 verdes). Por tanto el render de la intro **funciona**; el
  fallo está en la **composición/scanout**: ese target no llega a la pantalla superior.
- La transferencia de pantalla superior (`0x03`) usa `src 0x1F08C800 → dst 0x1F300000`
  (256×512→240×400), no `0x18256A00`, y `KITSUNE_TEX_SCAN` confirma que la GPU nunca muestrea
  `0x18256A00` como textura. Falta el paso que compone/transfiere el target 3D al framebuffer
  superior.
- **Comparación GX con Azahar (2026-11-29).** Leí la cola GX de Azahar en la escena: emite los
  **mismos** comandos que nosotros: fill `0x1F070800..0x1F0F0800` = `0xFF`, fill
  `0x1F419800..0x1F499800` = `0xFFFFFFFF`, y display-transfer `0x1F08C800→0x1F300000`
  (256×512→240×400) y `0x1F0A0800→0x1F000000`. Como la transferencia de la pantalla superior lee
  `0x1F08C800` en ambos, la diferencia está en **qué buffer contiene a Birch y cómo llega a
  `0x1F300000`**: en Azahar Birch acaba en el scanout; en nosotros se queda en el target 3D
  `0x18256A00` y el scanout solo recibe la UI.
- **Comparación de buffers con Azahar (2026-11-29).** Leí en Azahar los mismos buffers que en
  nosotros en la escena: `0x1F256A00` (target 3D) contiene Birch, **idéntico** al nuestro
  (~18 600 colores, ~2 600 verdes); `0x1F08C800` (origen de la transferencia superior) es **todo
  negro** en ambos; el scanout `0x1F300000` en Azahar tiene el bosque (38 248 colores) y en nosotros
  la UI. Las cuatro transferencias son `0x1F08C800→0x1F300000/0x1F346600` (superior) y
  `0x1F0A0800→0x1F000000/0x1F038400` (inferior), doble buffer. Como el origen `0x1F08C800` está
  negro en Azahar y aun así su scanout tiene el bosque, el bosque de Azahar llega al scanout por
  otra vía (render directo al framebuffer o intercalado 3D), no por esa transferencia; nuestra
  implementación no reproduce esa vía.
- **Arquitectura de framebuffer (3dbrew GPU/External Registers, 2026-11-29).** El LCD superior
  escanea directamente el *framebuffer* físico `0x18300000` (= virtual `0x1F300000`); los registros
  `0x1EF00468/0x1EF0046C` (A, ojo izquierdo) y `0x1EF00494/0x1EF00498` (B, ojo derecho) valen por
  defecto `0x18300000` y el GSP los actualiza desde la *framebuffer info* (SetBufferSwap). El
  formato `0x1EF00470` (init `0x80340`) lleva en bits 5-4 el modo de intercalado (0=A sin
  intercalar, 2=AB, etc.); en modo 3D el superior usa AB y alterna una scanline de A y otra de B. El
  scanout se dibuja de izquierda a derecha (rotado). Es decir, la escena debe acabar en el
  framebuffer físico `0x18300000`; nuestra GPU escribe en `0x18256A00`/`0x18070800` y el GSP pinta
  `0x1F300000` con una display-transfer desde otra fuente, así que no reproducimos el camino del
  framebuffer 3D (A/B e intercalado).
- **Framebuffer info real (2026-11-29).** Con `KITSUNE_GSP_DEBUG` ampliado: la pantalla superior usa
  `index 0, left 0x1F300000, right 0x0, stride 0x2D0, format RGB8, interlace 0` (modo A, sin 3D).
  Es decir, el LCD escanea `0x1F300000` directamente y **no** hay intercalado A/B en este caso: la
  escena debe acabar dibujada en `0x1F300000` (físico `0x18300000`). Nuestra GPU nunca apunta a ese
  target (usa `0x18256A00`/`0x18070800`), así que no reproduce cómo el juego pinta el framebuffer.
- **Qué targets usa PICA y dónde se pierde Birch (2026-11-29).** Con `KITSUNE_REG_TRACE=11d`, los
  valores que el juego escribe en el color buffer son `0x0300E100` (`0x18070800`), `0x0301FA00`
  (`0x180FD000`), `0x03094000` (`0x184A0000`) y `0x0304AD40` (`0x18256A00`). **Ninguno** es el
  framebuffer superior `0x18300000` ni el origen de la transferencia `0x1808C800`. Además,
  `KITSUNE_FOREST_WRITE` muestra que la región del origen de la transferencia se limpia con `0xFF`
  y **nunca** recibe una composición; Birch se renderiza en `0x18256A00`. El paso que falta es la
  composición de Birch dentro del origen de la display-transfer (`0x1F08C800`), que en Azahar sí
  ocurre.
- **Aviso de fase (2026-11-29).** Los buffers cambian dentro de un fotograma y leerlos en un instante
  arbitrario da resultados inconsistentes: en una captura el origen `0x1F08C800` de Azahar parecía
  negro y el scanout con bosque; en otra el origen tenía contenido verde (6 490 verdes) y el scanout
  estaba a cero. Por tanto, hay que muestrear en fases equivalentes (idealmente en V-blank). Lo que
  sí es consistente: en nuestro emulador `0x1F08C800` **solo** recibe el fill `0xFF` y nunca una
  composición, mientras que en Azahar sí aparece el contenido de la escena; el paso de composición
  hacia ese origen sigue sin localizarse.
- **Qué comandos GSP usa el juego (2026-11-29).** Con `KITSUNE_GSP_TRACE`, en toda la ejecución solo
  llama a `TriggerCmdReqQueue` (81 380), `FlushDataCache` (4 178), `AcquireRight`,
  `RegisterInterruptRelayQueue` y `SetLcdForceBlack`. No usa `SetBufferSwap`, `WriteHWRegs` ni
  `ImportDisplayCaptureInfo`, así que el GSP vía IPC **no** es la divergencia; el paso de composición
  que falta está en el flujo de comandos GX y en cómo lo ejecuta `kitsune-gpu`.
- **Fix de corrección en PICA (2026-11-29).** Según 3dbrew, el registro `0x0010` es
  `GPUREG_FINALIZE`, una acción (flush), **no** un terminador de lista. `run_list_at` cortaba la
  lista al verlo; ya no lo hace, así que los comandos posteriores a un finalize se ejecutan. No
  cambió el síntoma de Birch, pero es correcto y puede afectar listas con comandos tras el finalize.
- **Mapa de registros PICA verificado (2026-11-29).** Contra 3dbrew (GPU/Internal Registers):
  `DEPTHBUFFER_LOC=0x11C`, `COLORBUFFER_LOC=0x11D`, `FRAMEBUFFER_DIM=0x11E`, `DRAWARRAYS=0x22E`,
  `DRAWELEMENTS=0x22F`, `CMDBUF_SIZE0/1=0x238/0x239`, `ADDR0/1=0x23A/0x23B`,
  `JUMP0/1=0x23C/0x23D`. Coinciden con nuestro `pica.rs`, así que el mapa de registros **no** es el
  fallo (el finalize `0x10` sí era incorrecto y ya está corregido).
- **Secuencia GX completa del último fotograma (2026-11-29).** Con `KITSUNE_GX_ALL` (registra todos
  los comandos GX, no solo los primeros 400) el último fotograma de la intro: fill
  `0x1F070800..0x1F0F0800 = 0xFF` (cubre `0x1F08C800`), fill `0x1F0FD000..0x1F17D000 = 0x808000FF`,
  varias `ProcessCommandList`, y display-transfers `0x1F08C800→0x1F346600` y
  `0x1F0A0800→0x1F038400`. **Ningún** comando escribe/componer `0x18256A00` (Birch) en
  `0x1F08C800`: el paso de composición no está en la secuencia que ejecutamos.
- **La secuencia GX de Azahar es idéntica a la nuestra (2026-11-29).** Sondeando su cola
  `0x10002800` durante ~3 s en la escena, los comandos no-lista de Azahar son exactamente los
  mismos: fill `0x1F070800..=0xFF`, fill `0x1F0FD000..=0x808000FF`, y las cuatro display-transfers
  `0x1F08C800→0x1F300000/0x1F346600` y `0x1F0A0800→0x1F000000/0x1F038400`. No hay DMA, texture-copy
  ni transferencia de composición adicional. Es decir, **el flujo de comandos coincide**: la
  diferencia está en cómo el mismo comando se ejecuta/interpreta en nuestra pipeline GPU (o en una
  diferencia de fase/mapeo de VRAM), no en lo que el juego envía.
- **Las listas de Azahar tampoco dibujan al origen de la transferencia (2026-11-29).** Parseé con
  nuestro formato las 135 listas distintas que Azahar envía en ~2,5 s de escena: el registro de
  color buffer `0x11D` solo se escribe con `0x0300E100` (`0x18070800`) y `0x0301FA00`
  (`0x180FD000`); **ninguna** lista escribe `0x03011900` (`0x1808C800`, el origen de la
  transferencia) ni `0x03060000` (`0x18300000`, el framebuffer). Es decir, la composición en
  `0x1F08C800` **no** es un dibujo PICA en Azahar tampoco: debe venir de la propia display-transfer
  (quizá con conversión/mapeo de dirección distinto al nuestro) o de una fase/mapeo de VRAM que aún
  no reproducimos.
- **Prueba de forzado (2026-11-29): el pipeline funciona.** Añadí
  `KITSUNE_FORCE_TRANSFER_SRC=<origen>:<destino>` (redirige la display-transfer). Forzando
  `0x1F08C800 -> 0x1F256A00` (el buffer donde está la escena) **aparece Birch** en la pantalla
  superior: fondo gris con degradado amarillo, foco elíptico y sprite. Es decir, la GPU, la
  transferencia y el scanout son correctos; el problema es **qué buffer lee la transferencia**: el
  juego pasa `0x1F08C800`, pero la escena renderizada está en `0x1F256A00`. En Azahar el juego
  renderiza (o copia) la escena en `0x1F08C800`; en nuestro emulador no.
- **Diferencia de modo 3D (2026-11-29).** La framebuffer info de Azahar tiene, en la pantalla
  superior, `left=right=0x1F300000, stride 0x2D0, fmt RGB8, interlace 2 (AB)` —modo 3D activado—;
  la nuestra tiene `right=0, interlace 0` (2D). El modo lo decide `3D_SLIDERSTATE`, un float en
  `0x1FF81080` (página compartida + 0x80) que en nosotros está a 0. Poblar el slider a 1.0 cambia
  el camino del juego (muchos más draws/listas) pero **no** hace que Birch llegue al scanout. Con el
  slider a 1.0 y volcado en el fotograma 6500, `0x1F08C800` sigue con solo 3 colores (negro/teal):
  el juego tampoco renderiza la escena ahí en modo 3D. Se revirtió. Es una mejora de fidelidad
  pendiente (slider + intercalado AB), pero no la causa del fallo de Birch.
- Los datos de la intro sí se leen del RomFS; faltan `frd:u` y `boss:U`, pero el juego
  continúa sin ellos.

- **Forzado del color buffer (2026-11-29).** Con `KITSUNE_FORCE_COLORBUF=18256a00:1808c800` se
  redirige el render de la escena al origen de la transferencia. **No** aparece Birch: la zona
  `0x1F08C800` la limpia/componer el fill y la UI, así que el problema no es solo la dirección del
  render target sino la **composición** de la escena en el framebuffer de la transferencia, que
  sigue sin existir. El forzado de la transferencia sí mostraba Birch, confirmando el pipeline.

- **Depurador de PICA (2026-11-29).** `KITSUNE_PICA_LIST=<hex>` traza cada comando (índice,
  registro, valor, máscara, extra, consecutivo) de una lista concreta; `KITSUNE_PICA_BREAK=reg:<hex>`
  o `draw:<hex fisico>` vuelca el estado (lista/índice, target, dims, color, profundidad, formatos)
  en la escritura de un registro o antes de un draw a ese target. Con él se ve que la lista de
  escena `0x1651b470` escribe `0x11C` (profundidad) = `0x18419800` (el buffer "blanco" es el depth)
  y dibuja por `0x22E`, pero no cambia el color (hereda `0x18256A00`). Añadido con test.

- **Lista de escena localizada (2026-11-29).** Con `KITSUNE_PICA_BREAK=reg:11d`, la lista
  `0x164b8090` (y su gemela `0x164963e0`) en el índice 12 fija color `0x18256A00`, profundidad
  `0x18419800` y dims 256×512. En toda la ejecución **ninguna** lista fija el color a `0x1F08C800`
  (el origen de la transferencia): a lo sumo `0x18070800`, `0x180FD000`, `0x184A0000` y `0x18256A00`.
  Esto apoya la hipótesis de que Azahar, en modo 3D AB, renderiza el/los buffers de ojo que el LCD
  muestra, mientras nosotros nos quedamos en el camino 2D (transferencia de `0x1F08C800`).

- **Azahar en la escena real: el origen de la transferencia sigue vacío (2026-11-30).** Relancé
  Azahar y lo llevé hasta la escena de Birch (confirmada por captura: "Welcome to the world of
  POKéMON!"). En ese instante, la *framebuffer info* superior es `idx0 left=right=0x1F300000,
  stride 0x2D0, fmt RGB8, interlace 2 (AB)`; `0x1F08C800` (origen de la transferencia) tiene **3
  colores** (negro/teal, `#ff000000`/`#ff008080`), **igual que en nuestro emulador**; `0x1F256A00`
  contiene Birch (21 556 colores, 2 927 verdes), **igual que el nuestro**; y el scanout `0x1F300000`
  sí tiene la escena compuesta (2 758 colores, Birch visible). **Conclusión:** Azahar no escribe la
  escena en `0x1F08C800`; su pantalla superior la compone *su propio renderizador* directamente en el
  framebuffer `0x1F300000`. Es decir, nuestra ejecución de memoria es fiel a los comandos del juego
  (la transferencia lee un origen vacío); la diferencia es el camino renderizador→framebuffer, no un
  comando que nos falte. Comparar buffers contra Azahar para este punto es engañoso.
- **Slider 3D + LED publicados (2026-11-30).** Añadí `KITSUNE_3D_SLIDER`/`KITSUNE_3D_LED` (kernel
  escribe la página compartida `+0x80`/`+0x84`). Con `1.0` y LED, la captura de la escena muestra
  **solo la UI sobre negro** (diálogo), sin bosque ni Birch: el modo 3D por sí solo no arregla Birch.
  Instrumentación añadida: `KITSUNE_XFER` (traza cada display-transfer/texture-copy `src`/`dst`).
  Toda la ejecución emite solo las 4 transferencias conocidas (`0x1F08C800→0x1F346600/0x1F300000`,
  `0x1F0A0800→0x1F038400/0x1F000000`); ninguna lee `0x18256A00` ni escribe el framebuffer desde la
  escena. `KITSUNE_3D_SLIDER/LED` queda como mejora de fidelidad pendiente (PTM debería poblarlos).

Siguiente paso propuesto: reproducir el camino renderizador→framebuffer. Ya está claro que el juego
**no** compone la escena en el origen de la transferencia (`0x1F08C800`), ni en Azahar ni en nosotros:
el scanout `0x1F300000` (= físico `0x18300000`) es lo que muestra la escena, y en Azahar lo llena su
renderizador. Con la *framebuffer info* superior apuntando a `0x1F300000` en modo 3D AB, la línea a
seguir es hacer que el Pica escriba la escena 3D en `0x1F300000` (el framebuffer que escanea el LCD)
cuando esa sea la descripción activa, en vez de quedarse en `0x18256A00`. Es decir, modelar el
framebuffer de salida del PICA según la framebuffer info (A/B e interlazado, bits 5-4 del formato,
init `0x80340`) y no depender de la display-transfer del juego (que lee un origen vacío). Revisar en
3dbrew la semántica de A/B y del framebuffer de salida, y validar con `--screens` + `KITSUNE_XFER`.

- **Presentación del color buffer del Pica (2026-11-30, opción "a").** Implementado y **funciona**:
  en `Gsp::execute` (comando GX 3), `Gsp::presentation_source` sustituye el origen de la
  display-transfer **superior** por el color buffer que el Pica renderizó en el fotograma y que esa
  transferencia no lee ya (su imagen 3D; p. ej. `0x1F256A00`), conservando tiling/formato/escala de la
  transferencia del juego. Con esto **Birch aparece en la pantalla superior**. Estado: **aproximación,
  no verificada en hardware**. La imagen 3D excede la pantalla y deja un borde de textura de prueba
  arriba cuya altura **varía por escena** (~8 filas en el pasillo, ~103 en la diapositiva del
  profesor), así que el recorte no puede ser fijo: el Pica registra el **rango de filas que recibió
  fragmentos de color** (`Buffers::color_rows` → `RenderedColor::top/bottom`), **umbralado por
  densidad** (≥25% de la franja, para ignorar dibujos dispersos) y la presentación empieza a leer en
  la primera fila dibujada redondeada **hacia arriba** a tile. Resultado: escena limpia y centrada,
  con recuadro negro y **sin banda**.
- **Composición del 2D sobre el 3D (2026-11-30).** El buffer de UI que lee la transferencia es un
  fondo negro opaco + el diálogo, no una capa con alfa, así que se compone por **chroma-key**: tras
  pintar la imagen 3D en la LCD se repite la transferencia del juego con
  `transfer::display_transfer_keyed`, que deja intactos los píxeles cuyo origen es casi negro
  (≤8) y escribe el resto; así el recuadro del diálogo queda encima de la escena. Resultado
  (captura `/tmp/b9-top.png`): **Birch (3D) con el diálogo "But everyone calls me the POKéMON
  PROFESSOR." (2D)**, como en la referencia. Estado: **aproximación, no verificada en hardware**
  (el texto negro del diálogo deja ver la escena a través; el recuadro negro superior de la escena
  se mantiene). Detalle: se elige el buffer del tamaño de entrada que no solapa el origen y tenga
  más fragmentos. Traza con `KITSUNE_PRESENT_DEBUG`.
- **Intentos alternativos descartados (2026-11-30).** Se probó "clear del framebuffer en vez de
  recorte" (limpiar a negro las filas del target fuera de la zona dibujada y presentar la escena en
  su posición natural): la escena se desplaza a la derecha dejando un hueco negro grande (la pantalla
  mapea columnas = filas del origen), peor que el recorte. Se revirtió; se mantiene el recorte por
  bbox + chroma-key. Recorte centrado fijo también se descartó (el borde varía por escena). No hay
  copia escena→pantalla en los comandos (ver arriba), así que no existe un "camino real" observable
  que sustituya a estos heurísticos.
- **Modelo de presentación de Azahar (fuente, 2026-11-30).** Leído `video_core` + `gsp_gpu.cpp` de
  Azahar (solo para entender, sin portar). Hallazgos: (1) las direcciones GX son virtuales y el GSP
  las pasa a físicas (`VirtualToPhysicalAddress`, `>>3`), como nosotros; (2) la GSP **no** requiere
  que el juego llame `SetBufferSwap`: en cada V-blank `SignalInterrupt` lee la *framebuffer info*
  compartida (si cambió) y llama `GPU::SetBufferSwap`, que fija `framebuffer_config` (física izq/der,
  stride, formato, `active_fb`); (3) `LoadFBToScreenInfo` pinta ese `framebuffer_config`, sirviéndolo
  con `AccelerateDisplay` desde la **caché de superficies** (render targets) o, si no, con
  `FlushRegion` + memoria. **Conclusión:** nosotros ya leemos la misma info en cada V-blank y
  presentamos la misma dirección; renderizamos a memoria con flush, así que "servir desde el render
  target" es equivalente. No hay un modelo de presentación que nos falte: el Birch de Azahar sale de
  que su superficie de origen de la transferencia aparece cacheada/en fase, no de un paso adoptable.
  Implementar `SetBufferSwap`/`AccelerateDisplay` sería un no-op aquí (el target `0x18256A00` no
  solapa el framebuffer `0x18300000`).

## Otros problemas conocidos

- Sin iluminación por fragmento, niebla, stencil, selección de LOD ni texturas procedurales.
- Sin audio (DSP simulado); faltan `frd:u` y `boss:U`.
- Los datos de guardado no se guardan en disco.
- Códigos de resultado sin verificar (p. ej. el de "no formateado") y el agrupado de vértices
  del shader de geometría son suposiciones.

## Herramientas de depuración

`play` (en `crates/kitsune-hle/examples/play.rs`): frontend de escritorio en tiempo real (ventana,
teclado y ratón→toque) para depurar interactivamente. Vuelca cada ~2 s `/tmp/kitsu-{top,bottom}.png`
y `/tmp/kitsu-state.txt` (frame, captures, contadores GPU, y por hilo: `pc`/`lr`/`sp`/pila y objetos
de espera); un presupuesto de ~120 M pasos por frame hace que un hilo en busy-wait pare pronto con
`StepLimit` en vez de congelar.

`boot` (en `crates/kitsune-hle/examples/boot.rs`): `--wav archivo` (audio), `--frames`, `--screens`, `--snap`,`--press`, `--touch`, `--trace-svcs`, `--profile`, `--cover desde:fotogramas:archivo`,
`--watch` (`pc`/`lr`/`sp` exactos del acceso, fotograma, tick, pila, bytes y dirección de inicio
de la escritura, sin single-stepping), `--watch-from`, `--watch-read`, `--trace-pc`,
`--trace-pc-from` (registrado por el intérprete con `lr`, `sp` y 96 palabras de pila, sin cambiar la
granularidad),
`--or-u32-at fotograma:dirección:máscara`,
`--dump-bytes dirección longitud archivo`, `--find`, `--peek`. El ejemplo `disasm` de
`kitsune-arm` decodifica un intervalo de `.text` o una imagen raw relocada con operandos.
Variables de entorno: `KITSUNE_GPU_TRACE`, `KITSUNE_GPU_NOTES`, `KITSUNE_GX_TRACE`,
`KITSUNE_DRAW_TARGETS` (imprime una vez cada destino de color que recibe dibujos),
`KITSUNE_LIST_TRACE`, `KITSUNE_LIST_DUMP=<dirección>`, `KITSUNE_NO_GPU`, `KITSUNE_FS_TRACE`,
`KITSUNE_GSP_DEBUG` (memoria compartida del GSP y framebuffer de scanout), `KITSUNE_GX_SCAN`
(listas GX grandes y coincidencias por rango), `KITSUNE_TEX_SCAN` (texturas muestreadas en el
rango del bosque), `KITSUNE_FOREST_WRITE` (escrituras DMA/fill/transfer/flush en la VRAM del bosque),
`KITSUNE_DUMP_TARGET=<phys>:<archivo>` (volcado del render target al hacer flush), `KITSUNE_REG_TRACE=<reg>`
(trazar escrituras a un registro PICA), `KITSUNE_GSP_TRACE` (comandos IPC de gsp::Gpu), `KITSUNE_GX_ALL` (todos los comandos GX), `KITSUNE_FORCE_TRANSFER_SRC=<de>:<a>` (redirige la display-transfer), `KITSUNE_FORCE_COLORBUF=<de>:<a>`
(redirige el color buffer PICA), `KITSUNE_PICA_LIST=<hex>` (traza una lista),
`KITSUNE_PICA_BREAK=reg:<hex>|draw:<hex>` (punto de ruptura con volcado de estado),
`KITSUNE_EVENT_TRACE` (eventos, semáforos y árbitros del kernel),
`KITSUNE_RO_IMPORTS`, `KITSUNE_GL_DEBUG` (con `--gl`: errores de OpenGL tras cada operación y,
al terminar, el tiempo gastado por tipo de operación).
`--gl <escala>` en `boot` y `--gl [escala]` en `play` dibujan con OpenGL; `play --window-shot
<archivo>` vuelca a un PNG lo que muestra la ventana a los ~5 s.

Referencia externa (solo observación, sin copiar código): Azahar trae un servidor RPC
(`scripting/AzaharRPC.py`, UDP 45987) para leer memoria, enviar entradas y capturar pantalla. Se
habilita en `config/qt-config.ini` poniendo `[Debugging] enable_rpc_server=true` **y**
`enable_rpc_server\default=false` (si el marcador `\default` queda en `true`, la app ignora el
valor). El ROM y las capturas de referencia no se versionan.
