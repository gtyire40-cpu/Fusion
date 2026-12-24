# Comparador de PNG para la caché computacional (diseño)

**Estado:** aprobado el 23-12-2026 con condiciones (sección 3), **programado y probado en el ASUS** el mismo día (sección 9) y **probado en el X280** el 23-12-2026 (sección 9.4): prototipo cerrado.
**Documentos:** [caché computacional](../../cache-computacional.md), sección 4.4; [cálculo anticipado](../../computo-predictivo.md), reglas 2 y 4.

## 1. Por qué

Hoy un resultado solo se confirma y se reutiliza si sus dos ejecuciones dan **los mismos bytes** (`record_result` en `jobs.rs` compara el SHA-256 de las salidas y del código de salida). Blender escribe la fecha y el tiempo de render dentro de cada PNG (bloques `tEXt`), así que dos renders iguales nunca coinciden: el resultado queda en disputa y el tipo entra en cuarentena.

Lo medido (X1, 20-12-2026, sobre copias de solo lectura):

- En la base real, de 19 repeticiones de Blender se habrían servido **0** con igualdad binaria y **4** sin los metadatos del PNG.
- En el laboratorio, la CPU que se podría reutilizar pasa del **18 %** al **89–100 %**, casi toda de Blender.

La batería de F0 confirma lo mismo: Blender y GIMP dan los mismos píxeles en cada pasada y metadatos distintos (`bench/fcm/digest.py`).

## 2. Objetivo, lo que no es y lo que sería un fracaso

- **Objetivo:** que un tipo declarado por su dueño pueda confirmar y reutilizar resultados cuyos PNG tienen **los mismos píxeles exactos**, aunque cambien sus metadatos de texto y fecha.
- **No es:** comparar con tolerancia (píxeles parecidos). X1 dice que con tolerancia se servirían 11 de 19, pero eso cambia la garantía: ya no es «el mismo resultado». Queda fuera.
- **No es:** reutilizar entre CPUs distintas. Blender da píxeles distintos en otra CPU (X1); eso lo decide el entorno E (`hardware_sensitive`), no el comparador.
- **Fracaso aunque funcione:** que se entregue alguna vez una imagen con un solo píxel distinto del que habría salido. Por eso el comparador se equivoca solo por precaución: ante cualquier duda, cuenta los bytes enteros, como hoy.

## 3. Cómo se comparan dos salidas

**Condiciones de la aprobación (23-12-2026):** igualdad exacta de los **píxeles decodificados**, no solo de los bytes sin metadatos; todos los formatos PNG, transparencias, filtros y entrelazado; un archivo mal formado se compara byte a byte; protección estricta de memoria y contra la descompresión descontrolada; decide el Master, nunca el Worker; los archivos originales no se tocan; sin tolerancia. Lo que sigue es lo construido con esas condiciones (`crates/fusion-master/src/png_pixels.rs`). El texto original de esta sección, que comparaba los `IDAT` descomprimidos, queda sustituido.

- **Huella de un PNG que se lee entero y correcto:** SHA-256 de `png-pixels-1`, ancho, alto, cada píxel en RGBA de 16 bits por canal y, al final, los demás bloques auxiliares tal cual. Para llegar al píxel se deshacen los filtros 0–4 y el entrelazado Adam7, se aplica la paleta (`PLTE`) y la transparencia (`tRNS`) y las profundidades menores se escalan de forma exacta (`v × 65535 / (2^d − 1)`). Así, una imagen RGB y la misma en RGBA con alfa opaco, o la misma con otra compresión o entrelazada, dan la misma huella.
- **No cuentan:** `tEXt`, `zTXt`, `iTXt` y `tIME`. **Sí cuentan** todos los demás bloques auxiliares (gamma, perfil de color, `pHYs`, `bKGD`, `eXIf`…): una lista cerrada de exclusiones, por precaución.
- **Byte a byte (huella `None`):** firma mal, cualquier CRC mal, bloques en mal orden, `IHDR` inválido, paleta fuera de rango, datos que sobran o faltan, filtro desconocido, APNG (`acTL`, `fcTL`, `fdAT`) o un bloque crítico desconocido.
- **Límites:** 1 GiB de datos descomprimidos según el `IHDR`, comprobado **antes** de leer nada; 64 MiB por fila; 256 MiB para montar una imagen entrelazada. La descompresión va por trozos de 64 KiB y la memoria es de unas pocas filas (salvo entrelazado), nunca proporcional al archivo.

Texto de la propuesta original:

Se sustituye, solo para los tipos que lo declaran, la huella de cada archivo de salida por una **huella canónica**:

- **Un archivo que es un PNG válido:** SHA-256 de todos sus bloques en orden, **menos** `tEXt`, `zTXt`, `iTXt` y `tIME`, con los `IDAT` sustituidos por los datos ya descomprimidos. Cuentan, por tanto, las dimensiones y el tipo de color (`IHDR`), la paleta, la transparencia, el gamma y el perfil de color: todo lo que cambia cómo se ve la imagen. La lista de excluidos es corta y cerrada: solo texto y fecha.
- **Cualquier otro archivo**, o un PNG que no se puede leer entero (firma, CRC, bloques, descompresión): su SHA-256 de siempre. Un PNG roto nunca se da por igual a otro.
- **Límite contra bombas de compresión:** los datos descomprimidos no pueden pasar de lo que permiten las dimensiones del `IHDR` (alto × (1 + ancho × bytes por píxel)), ni de un máximo fijo de 1 GiB; si pasan, cuenta el archivo entero.

La huella del resultado sigue siendo SHA-256 de (ruta, huella, tamaño, ejecutable) de cada salida, ordenadas por ruta, más el código de salida. Solo cambia qué huella lleva cada archivo; el tamaño se quita para los PNG (cambia con los metadatos).

## 4. Dónde va

| Pieza | Cambio |
| --- | --- |
| `job-types.json` | Campo opcional `"comparator": "png-pixels-1"` en un tipo `cacheable`. Cualquier otro valor se rechaza al cargar el archivo, diciendo los valores admitidos |
| `JobTypeInfo` | El Worker manda el comparador de cada tipo, como ya manda `cacheable` |
| `result_key` | Nuevo campo `comparator` en la clave K. Cambiar de comparador o de versión da otras claves: nunca se mezclan resultados comparados de dos formas |
| `record_result` | Si el tipo tiene comparador, calcula la huella canónica leyendo las salidas del almacén de archivos **del Master** |
| `fusion job show` y registro | Al reutilizar o confirmar con comparador, el registro lo dice («mismos píxeles; metadatos distintos ignorados») |

**Lo calcula el Master**, no el Worker: el Master ya tiene las salidas (se suben por SHA-256) y solo él escribe resultados. Así un Worker no puede mandar una huella falsa.

**Qué se entrega en un acierto:** los archivos de la primera ejecución, tal cual, con sus metadatos. Quien lo pide recibe un PNG con los mismos píxeles y la fecha de aquel render.

## 5. Formas de hacerlo

| Opción | Ventaja | Inconveniente |
| --- | --- | --- |
| **A. Huella canónica en el Master (la propuesta)** | Las salidas no cambian; el Master no confía en lo que diga el Worker | Una dependencia nueva para descomprimir (sección 6); el Master lee cada PNG una vez |
| B. Huella canónica en el Worker | Sin trabajo extra en el Master | El Worker podría mentir sobre la huella; rompe que solo el Master decida |
| C. Quitar los metadatos de las salidas antes de guardarlas | La igualdad binaria de hoy bastaría | Cambia los archivos del usuario sin que lo pida |

## 6. Dependencia nueva

Descomprimir `IDAT` necesita zlib. Ninguna dependencia actual lo hace (hay `zstd`, que es otro formato). La propuesta es `miniz_oxide`, solo Rust, pequeña y sin otras dependencias, usada por `flate2` y `png`. Leer los bloques del PNG (unas decenas de líneas) se escribe sin otra biblioteca. **Esto es una decisión tuya:** sin una biblioteca de descompresión no se puede hacer.

## 7. Pruebas

Automáticas, en `jobs.rs`:

- El mismo PNG con distinto `tEXt` o `tIME` da la misma huella; los dos resultados se confirman.
- Un píxel distinto, otro `IHDR`, otra paleta u otro `gAMA` dan otra huella; los resultados quedan en disputa.
- Un PNG truncado, con un CRC mal o con `IDAT` que no se descomprime, cuenta entero.
- Una bomba de compresión (un `IDAT` que se descomprime en más de lo que permiten sus dimensiones) cuenta entero, sin agotar la memoria.
- Como E7: 1000 cambios de un byte dentro de los datos de imagen de un PNG nunca dan la huella del original.
- Un tipo sin comparador se comporta exactamente como hoy (mismas claves que antes).

En los equipos (la regla de siempre: nada cuenta sin probarlo en hardware real):

- En el ASUS, un tipo de Blender `cacheable` y `hardware_sensitive` con `png-pixels-1`: el mismo render dos veces queda confirmado (hoy, en disputa), y la tercera petición se entrega desde la caché con los mismos píxeles.
- El mismo tipo en el X280: nunca recibe un resultado del ASUS (otro E).
- Repetir el recuento de X1 con el comparador sobre una copia de la base.

## 8. Lo que quedaba para quien lo construyera

- El nombre exacto de las funciones y dónde vive el lector de PNG (un módulo pequeño en `fusion-master`).
- El texto exacto de los mensajes, en inglés y en español.
- Si la huella canónica se guarda por archivo en una columna nueva o solo dentro de la huella del resultado (basta con la segunda).

## 9. Resultados medidos (23-12-2026, ASUS, laboratorio)

Master y Worker de laboratorio en el ASUS (`target/rm/master`, no la base real), binario release de hoy. Escena `orbita.blend`, Cycles en CPU, 640 × 360, 64 muestras. Dos tipos iguales de Blender 4.5 (`cacheable`, `hardware_sensitive`, en la caja), uno sin comparador y otro con `png-pixels-1`. Guion: `target/rm/png/hw.py`; salida: `target/rm/png/hw.out`.

### 9.1 Confirmación y reutilización

| Paso | Tipo | Fotograma | Tiempo | Estado del resultado | Registro |
| --- | --- | --- | --- | --- | --- |
| 1 | sin comparador | 1 | 2,18 s | sin confirmar | — |
| 2 | sin comparador | 1 | 2,01 s | **en disputa** (cuarentena del tipo) | «dos ejecuciones de la misma petición dieron resultados distintos…» |
| 3 | `png-pixels-1` | 1 | 2,05 s | sin confirmar | — |
| 4 | `png-pixels-1` | 1 | 2,00 s | **confirmado** | «resultado confirmado por png-pixels-1: los mismos píxeles, otros bytes…» |
| 5–8 | `png-pixels-1` | 2 y 3, dos veces cada uno | 1,99–2,01 s | confirmados | ídem |
| 9 | `png-pixels-1` | 1 | **0,0 s** | servido desde la caché | «resultado reutilizado…» |

El paso 9 entrega el archivo de la primera ejecución (mismo SHA-256 `888331c2…` que el paso 3), con su fecha. Los cuatro PNG del fotograma 1 difieren en 24 bytes, todos en los bloques de texto `Date` y `RenderTime`.

### 9.2 Comprobación independiente de los píxeles

- ffmpeg (`framemd5` en `rgba64be`): los cuatro PNG del fotograma 1 dan `5c64d97f…`.
- ImageMagick 6.9.12 (`compare -metric AE`): 0 píxeles distintos.
- Un decodificador en Python escrito aparte (zlib y filtros a mano): 0 de 230 400 píxeles distintos.

### 9.3 Archivos reales de otros programas y archivos rotos

Variantes del mismo PNG de Blender (`target/rm/png/`), con su huella y tiempo (release, ASUS):

| Archivo | Qué cambia | Huella | Tiempo |
| --- | --- | --- | --- |
| 4 renders de Blender | `Date`, `RenderTime` | `08b89b5f…` (las 4 iguales) | 5,0–6,0 ms |
| ImageMagick `-quality 00`, `-quality 95`, `-interlace PNG` (Adam7), `-depth 16` | compresión, filtros, entrelazado | `a454b017…` (las 4 iguales) | 4,4–5,5 ms |
| ImageMagick `-alpha off` (RGB, tipo de color 2) | sin canal alfa; el original tiene alfa 255 en todo | `a454b017…` (igual) | 3,9 ms |
| ffmpeg `-compression_level 0` y `-pred mixed` | compresión, filtros | `91e2a9f6…` (las 2 iguales) | 3,4–4,6 ms |
| ImageMagick `-strip` | sin bloques auxiliares | `fff0a2f1…` | 4,4 ms |
| ImageMagick, un píxel cambiado | un píxel | `57b769b8…` (distinta) | 4,4 ms |
| Truncado, un byte cambiado en los datos, vacío, un byte de más al final | archivo roto | `None`: byte a byte | 0,0–5,0 ms |
| 3840 × 2160 (4K) y 7680 × 4320 (8K), leídos también a través de zstd como en el almacén | tamaño | — | 74 ms y 270 ms |

Lo que dicen:

- Distinta compresión con el mismo programa: misma huella. Con el `-alpha off`, ffmpeg daba otro MD5 en 16 bits; en 8 bits da el mismo (`0351a502…`) y el decodificador en Python también: la diferencia era la conversión de ffmpeg a 16 bits, no los píxeles.
- **Entre programas distintos la huella no coincide aunque los píxeles sí**, porque cada programa escribe otros bloques auxiliares (Blender `eXIf`, `oFFs`, `pHYs`; ImageMagick `cHRM`, `bKGD`, `pHYs`). Es la precaución elegida (sección 3); para la caché no importa, porque dos ejecuciones del mismo tipo usan el mismo programa.
- El Master decodificaba dentro del manejo del evento de fin: unos 5 ms por fotograma como este, 270 ms en 8K y, por el límite de 1 GiB, unos 2 s en el peor caso. Frenaba la base (250–340 ms por fotograma 8K dentro de la transacción); desde el 23-12-2026 decodifica antes, en otro hilo ([medidas](2026-12-23-cpu-del-master-design.md)).

### 9.4 El X280 (23-12-2026)

El mismo tipo en el Worker de laboratorio del X280 (Blender 4.5.17, con batería: no se medía energía), con los fotogramas 1 y 2 ya confirmados antes en el ASUS. Guion `target/rm/x280/png.sh`; salida `target/rm/x280/png.out`.

| Petición (`--node x280`) | Segundos | Clave | Resultado |
| --- | --- | --- | --- |
| f1 | 30,4 | `40f159a39314` | sin confirmar |
| f1 | 28,0 | `40f159a39314` | confirmado por `png-pixels-1` (mismos píxeles, otros bytes) |
| f2 | 33,9 | `bc5f55c00bd5` | sin confirmar |
| f2 | 29,6 | `bc5f55c00bd5` | confirmado por `png-pixels-1` |
| f1 | 0,0 | `40f159a39314` | reutilizado de su propio resultado |

Las claves del ASUS para esos fotogramas son `dce2f2b56f09` y `6bc5ed35c60a`: el X280 tiene otro E (`hardware_sensitive`) y **nunca recibió un resultado del ASUS**; calculó cada fotograma él mismo y confirmó con sus propias ejecuciones.

Queda opcional: el recuento de X1 con el comparador sobre una copia de la base.


## 10. `png-pixels-2`: solo los metadatos volátiles no cuentan

**Por qué.** `png-pixels-1` no cuenta **ningún** texto del PNG. Pero los textos pueden tener significado: XMP puede llevar la orientación, el recorte o el color; los generadores de imágenes guardan ahí sus parámetros y los vuelven a leer; en Blender, `Frame`, `Camera` o `Scene` dicen qué imagen es. Píxeles iguales no es lo mismo que archivos equivalentes.

**Decidido el 23-12-2026:**
- lista cerrada de metadatos volátiles, cada uno justificado aparte;
- `png-pixels-1` se queda como está; cualquier cambio de reglas lleva un nombre nuevo, porque el comparador entra en la clave K;
- los metadatos desconocidos se comparan;
- los tipos no pueden añadir claves volátiles propias.

**Reglas de `png-pixels-2`** (`crates/fusion-master/src/png_pixels.rs`). Son las de `png-pixels-1` con un cambio: los textos (`tEXt`, `zTXt`, `iTXt`) cuentan enteros (tipo de bloque, longitud y bytes, en su orden), salvo los de la lista de abajo. `tIME` sigue sin contar. La huella empieza por `png-pixels-2`, así que nunca coincide con una de `png-pixels-1`.

| Clave del texto | Quién la escribe | Por qué no cuenta |
| --- | --- | --- |
| `Date` | Blender | Fecha y hora del render: cambia en cada ejecución y no dice nada de la imagen. Medido: cambia de una pasada a otra (sección 9). |
| `RenderTime` | Blender | Lo que tardó el render: depende de la carga del equipo. |
| `cycles.<capa>.render_time`, `.total_time`, `.synchronization_time` | Blender (Cycles) | Tiempos de render por capa de vista; el nombre de la capa va en medio. Solo con el prefijo `cycles.`: un texto que solo acaba igual cuenta. |
| `Creation Time` | Clave estándar del PNG (11.3.4.2) | Fecha de creación: lo mismo que `tIME`, que ya no contaba. |
| `date:create`, `date:modify` | ImageMagick | Fechas del archivo de entrada que ve ImageMagick. Fusion copia las entradas en cada ejecución, así que cambian aunque la entrada sea la misma. |
| `date:timestamp` | ImageMagick | Cuándo se hizo la conversión. |

**Lo que sí cuenta en Blender:** `File`, `Time` (código de tiempo del fotograma), `Frame`, `Camera`, `Scene` y `cycles.<capa>.samples`.

**Cómo se lee la clave.** En los tres tipos de texto, la clave va al principio, sin comprimir, y termina en un byte 0. `zTXt` e `iTXt` **no se descomprimen**: así no se abre otra vía para bombas de compresión. Por eso un texto comprimido que cuenta se compara por sus bytes comprimidos: el mismo texto comprimido por otra zlib daría otra huella. No pasa entre resultados comparables, que tienen el mismo entorno E (el mismo programa y las mismas bibliotecas); si un programa comprimiera distinto en cada ejecución, el resultado quedaría en disputa, nunca dado por bueno (revisión del 23-12-2026, noche). Una clave vacía, sin byte 0 en los primeros 80 bytes o fuera de la lista, cuenta.

**Qué se entrega.** El archivo de una de las ejecuciones, byte a byte. Sus metadatos volátiles son los de esa ejecución y nadie los ha confirmado. Los mensajes lo dicen: el registro del trabajo pone «fechas y tiempos de render ignorados», y la línea «Resultado:» de `fusion job show`, «fechas y tiempos de render sin confirmar».

**Compatibilidad.**
- Un Worker anterior no conoce `png-pixels-2`: rechaza un `job-types.json` que lo pida y dice por qué, como con cualquier comparador desconocido (bloque 5).
- Un Master anterior que recibe un tipo con `png-pixels-2`:
  - si conoce el campo `comparator`, no le da clave: sus trabajos corren normal y no usan la caché;
  - si es anterior al campo, no lo ve y compara byte a byte.
  - En ningún caso compara con reglas más flojas.
- Lo guardado con `png-pixels-1` sigue valiendo para los tipos que siguen con `png-pixels-1`.
