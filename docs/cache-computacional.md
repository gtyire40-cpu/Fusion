# Caché computacional (Fusion Computational Cache, FCC)

*English: [en/computational-cache.md](en/computational-cache.md)*

Un único almacén de resultados de trabajos completos: identificar un cálculo, validar su resultado, guardarlo y reutilizarlo cuando se vuelve a pedir exactamente el mismo cálculo.

**Estado (23-12-2026):** el almacén mínimo está hecho y probado en el laboratorio con los equipos reales, construido como la fase 1a–1c del [cálculo anticipado](computo-predictivo.md): clave K = H(R, E), confirmación con dos ejecuciones, cuarentena y calificación de cada tipo (sección 13). El comparador de PNG `png-pixels-1` (sección 4.4) está probado en el ASUS y en el X280; la procedencia de cada resultado en `fusion job show` y en el panel, en el ASUS. Falta lo demás: entorno portátil y raíz cerrada. Forma parte de la [arquitectura computacional](arquitectura-computacional.md), junto con el [gestor de núcleos](gestor-de-nucleos.md) y el [cálculo anticipado](computo-predictivo.md). Ninguna parte se da por terminada sin una prueba en los equipos reales.

**Cómo leer este documento:**

| Marca | Significa |
| --- | --- |
| **[Hecho]** | Comprobado en el código de Fusion, medido en nuestros equipos o publicado |
| **[Hipótesis]** | Plausible, sin medir |
| **[Propuesta]** | Lo que se plantea construir o decidir |

## 1. Qué es y qué no es

| Es | No es |
| --- | --- |
| El almacén de resultados que comparten los trabajos normales y el [cálculo anticipado](computo-predictivo.md) | Un segundo almacén para el cálculo anticipado: el cálculo anticipado **produce** resultados y FCC los **identifica, valida, guarda y sirve** |
| Reutilización de **trabajos completos** con la misma identidad | Memoización de operaciones dentro de un programa sin su código fuente (sección 12) |
| Validación por quórum antes de entregar un resultado a otra petición | Un muestreo que deja resultados sin comprobar (sección 6) |
| Compatible con la caché de compilación actual | Un sustituto de esa caché (sección 10) |

## 2. Lo que ya existe

Todo lo de esta tabla es **[Hecho]**: está en el código actual.

| Pieza | Dónde | Qué aporta a FCC |
| --- | --- | --- |
| Clave calculada por el Master, nunca por el cliente: SHA-256, cada campo con su longitud delante, versión de la clave | [shared_cache.rs](../crates/fusion-master/src/shared_cache.rs) | El patrón de clave |
| Almacén por clave con escritura atómica, recorte por último uso (al pasar del máximo, baja al 90 %) y bloqueo mientras se calcula | [cache.rs](../crates/fusion-build/src/cache.rs) | El almacén local |
| Archivos de los trabajos por SHA-256: las entradas se descargan una vez, se reanudan si se cortan y solo se usan si su contenido coincide con su SHA-256 | [artifacts.rs](../crates/fusion-worker/src/artifacts.rs) | Integridad de los bytes |
| Salidas subidas al Master por SHA-256 (`outputs_json`) y limpieza de los archivos que ningún trabajo necesita | `jobs.rs` | Los bytes de un resultado ya se guardan una vez |
| Comprobación por muestreo de la compilación (1 de cada 32) y aviso al Master, que borra el objeto | [cc.rs](../crates/fusion-build/src/cc.rs), [placement.rs](../crates/fusion-master/src/placement.rs) | Un precedente de validación. El aviso está probado con un equipo real averiado a propósito (31-12-2026), pero el muestreo normal solo descubrió 3 de 76 objetos malos. Desde entonces, al primero se aparta al equipo y se olvida todo lo que hizo |
| Sandbox con bubblewrap, sin red, con entorno limpio y `/home`, `/root`, `/run`, `/tmp`, `/var`, `/mnt`, `/media`, `/srv` y los contadores de energía ocultos | [sandbox.rs](../crates/fusion-worker/src/sandbox.rs) | El aislamiento sobre el que se apoya la identidad (con sus límites, sección 5) |
| `program_sha256`, versión del tipo e `idempotent` | `job-types.json`, `JobStart` | Parte de la identidad |
| Paquete del compilador con huella (`toolchain_id`) que corre igual en cualquier Worker | `toolchain.rs` | El precedente del entorno portátil (sección 4.3) |

**[Hecho] Reutilización entre equipos en la compilación:** los objetos compilados en el ASUS y en el T410 tienen el mismo código máquina. Las diferencias conocidas son una cadena de depuración (`DW_AT_producer` con `-fdirectives-only`) y un objeto con GCC 16.2 ([resultados](resultados-compilacion.md)). Fusion lo consigue llevando **el mismo compilador** a todos los Workers, no relajando la clave.

## 3. Arquitectura

**[Propuesta]**

```mermaid
flowchart TB
  subgraph prod [Productores]
    job["Trabajo normal"]
    pc["Cálculo anticipado<br/>(especulativo)"]
    conf["Ejecución de confirmación"]
    audit["Auditoría"]
  end
  subgraph fcc [FCC, en el Master]
    key["Clave K<br/>(receta, entorno, comparador)"]
    index["Índice SQLite<br/>results · executions · interests"]
    valid["Validador<br/>quórum y disputas"]
    serve["Servir<br/>al enviar un trabajo"]
    evict["Expulsión"]
  end
  bytes["Almacén de archivos del Master<br/>por SHA-256 (ya existe)"]
  wcache["Caché de archivos del Worker<br/>por SHA-256 (ya existe)"]
  job --> key
  pc --> key
  conf --> valid
  audit --> valid
  key --> index
  index --> valid
  valid --> index
  serve --> index
  index -. manifiesto .-> bytes
  bytes -. descarga .-> wcache
  evict --> index
```

- **Índice:** las tablas `results`, `executions` e `interests` que ya define el [cálculo anticipado](computo-predictivo.md#5-datos-y-transacciones), con sus invariantes y transacciones. Pasan a ser de FCC; el cálculo anticipado las usa.
- **Bytes:** nada de almacén nuevo. Un resultado es un manifiesto de SHA-256 de archivos que ya guarda el almacén del Master.
- **Una sola autoridad:** el Master calcula la clave, decide el estado y sirve. Los Workers solo ejecutan y entregan salidas.

## 4. Identidad de un cálculo

### 4.1 Tres conceptos que no se mezclan

| Concepto | Pregunta | Cómo se establece |
| --- | --- | --- |
| **Identidad de entradas (I)** | ¿Es exactamente el mismo cálculo pedido? | Exacta, sin tolerancias: la receta R de la sección 4.2 |
| **Compatibilidad de entorno (E)** | ¿Dos máquinas darían lo mismo? | Entorno estricto, portátil o equivalencia medida (sección 4.3) |
| **Equivalencia de salida** | ¿Dos resultados son el mismo? | Igualdad binaria por defecto; equivalencia semántica solo con un comparador declarado (sección 4.4) |

### 4.2 Receta R (identidad de entradas)

La misma que en el cálculo anticipado: versión de la clave, tipo, versión declarada del tipo, `fixed_args` y argumentos en orden, manifiesto de entradas (ruta, SHA-256, tamaño, ejecutable; ordenado por ruta) y entorno fijo (`PATH`, `LANG`, sin `FUSION_JOB_ID`). La calcula siempre el Master.

**[Propuesta]** Se añaden a R los valores que el Worker fija y que cambian la salida: el número de hilos que FCM da al programa (sección 4.5) y la zona horaria.

### 4.3 Entorno E: tres niveles

| Nivel | Qué es E | Reutilización entre equipos | Estado |
| --- | --- | --- | --- |
| **Estricto** | SHA-256 del programa, huella de las librerías que resuelve el cargador, arquitectura y, si el tipo declara `hardware_sensitive`, modelo y flags de CPU | Solo entre Workers con exactamente el mismo software | **[Propuesta]** ya diseñada en el cálculo anticipado; es la regla de su fase 1 |
| **Portátil** | El hash de un paquete (programa, librerías y datos que declare) que viaja a cada Worker, más la arquitectura | Entre todos los Workers que reciban el paquete | **[Propuesta]**, siguiendo el precedente de la compilación (`toolchain_id`) y el modelo de derivaciones de Nix |
| **Equivalencia medida** | Entornos distintos que el Master declara equivalentes **para un tipo** tras comprobar que dan salidas iguales | Entre esos entornos, mientras no aparezca una diferencia | **[Propuesta]** posterior. Contradice la regla 5 del cálculo anticipado («las claves de entornos distintos nunca se unen»), así que solo se adopta si X5 lo justifica y con una decisión explícita que cambie esa regla |

**[Hecho]** Lo que puede cambiar la salida sin que se vea en E:

- **Despacho por CPU:** glibc (`ifunc`) y librerías como OpenBLAS eligen código según la CPU, y en coma flotante pueden dar bits distintos.
- **Número de hilos:** `xz` da bytes distintos con un hilo que con varios; Guix y OpenEmbedded fijan `--threads=1` por eso. **[Hecho]** Medido el 19-12-2026 en el ASUS (X7): numpy con OpenBLAS da los mismos bytes con el mismo número de hilos y bytes distintos con otro, y xz, gzip y ffmpeg también cambian con más de un hilo o trozo ([arquitectura, §4.4](arquitectura-computacional.md#44-resultados)).

**[Hecho] Medido en X5 (19-12-2026, los tres equipos; detalle en la [arquitectura computacional](arquitectura-computacional.md#44-resultados)):**

- Un E estricto con **todos** los archivos que lee el programa nunca coincide entre equipos: `/etc/ld.so.cache` y `locale-archive` los genera cada equipo. Hay que quitarlos (con `__pycache__` y los archivos propios del equipo, como `/etc/passwd`).
- Así, la huella coincide entre el ASUS y el X280 justo donde coincide la salida (xz, zstd y gcc) y **nunca** donde la salida difiere. Se equivoca solo por precaución (Python da lo mismo con otra compilación de `python3`).
- El **entorno portátil** funciona: con los archivos del ASUS, el T410 (Manjaro, GCC 16) da los mismos bytes que el ASUS (Pop!_OS, GCC 13) en xz, zstd, gcc y Python. No arregla lo que depende de la CPU (los píxeles de Blender, X1).
- Con esto, la **equivalencia medida** no hace falta por ahora: el E estricto "de paquete" y el portátil cubren lo medido.

### 4.4 Equivalencia de salida

- **Por defecto, igualdad binaria:** mismo SHA-256 de cada archivo de salida.
- **[Propuesta] Equivalencia semántica** (por ejemplo, gzip frente a pigz, o PNG con una fecha en sus metadatos): solo con un comparador que declara el dueño del tipo. La versión del comparador entra en la clave.
- **Riesgo:** un comparador con fallos acepta resultados malos. Por eso nunca es la opción por defecto.
- **[Hecho, probado en el ASUS y el X280, 23-12-2026]** Primer comparador, `png-pixels-1`: dos PNG son el mismo resultado si sus píxeles decodificados son exactamente iguales, aunque cambien la compresión, los filtros, el entrelazado, el texto o la fecha. Lo calcula el Master sobre sus archivos, sin tocarlos; un archivo roto se compara byte a byte. En el ASUS, dos renders de Blender que antes quedaban en disputa quedan confirmados y la cuarta petición sale de la caché en 0 s. Límite conocido y aceptado: dos programas distintos (por ejemplo, Blender e ImageMagick) que escriben los mismos píxeles no dan la misma huella, porque cada uno pone sus propios bloques auxiliares (perfil de color, `pHYs`…), que sí cuentan por precaución; dentro de un mismo tipo de trabajo no importa, porque las dos ejecuciones usan el mismo programa. El mismo día, con el X280 haciendo los renders: dos fotogramas, cada uno renderizado dos veces con bytes distintos, quedaron confirmados y la petición siguiente salió de la caché en 0 s. Campo `comparator` en [tipos de trabajo](tipos-de-trabajo.md).

### 4.5 Clave

**[Propuesta]** K = H(versión de la clave, R, E, comparador), con la codificación canónica del cálculo anticipado: cada campo con su nombre y su longitud delante, en orden fijo, en UTF-8.

Siguiendo *Build Systems à la Carte* (Mokhov, Mitchell y Peyton Jones), FCC usa dos tipos de traza:

- **Constructiva:** la clave K para encontrar un resultado ya calculado, como Bazel.
- **Verificadora** (opcional, investigación): un manifiesto de lo que el programa leyó de verdad, para comprobar que sigue igual (sección 5.3).

## 5. Cuándo un tipo puede ser cacheable

### 5.1 Lo que el sandbox actual no fija

**[Hecho]** El sandbox de Fusion monta todo `/` en solo lectura y oculta las carpetas de la sección 2. Está pensado para la **seguridad**, no para la **identidad**: un trabajo puede leer `/etc`, `/usr` u `/opt` sin que conste en ninguna clave. Fuentes de variación, según el código y la taxonomía de DetTrace (Navarro Leija y otros, ASPLOS 2020) y Hermit (Meta):

| Fuente | ¿La fija hoy el sandbox? |
| --- | --- |
| Archivos de `/etc`, `/usr`, `/opt` (configuración, locales, zona horaria, datos) | **No**: legibles y sin hash |
| Carpetas `read_only` del tipo (Blender, Python, Ray) | No: sin hash |
| Hora (`clock_gettime`, vDSO) y contador `rdtsc` | No |
| Aleatoriedad (`getrandom`, `/dev/urandom`), direcciones (ASLR), semilla de hash (`PYTHONHASHSEED`) | No |
| CPUID y extensiones de la CPU | No (bubblewrap no puede ocultarlo) |
| Número de CPUs visibles y afinidad, y por tanto el número de hilos | En parte: desde el 19-12-2026 el Worker pone `OMP_NUM_THREADS`, `OPENBLAS_NUM_THREADS`, `MKL_NUM_THREADS`, `FUSION_THREADS`, el `--threads` de Blender y `{threads}` en los argumentos según la cuota (A1). `nproc` sigue viendo todas las CPUs |
| `/proc` y `/sys` (memoria, CPU) | En parte: `/proc` propio, pero muestra el hardware |
| Orden de `readdir`, inodos y fechas de las entradas | No |
| Planificación de hilos (carreras de datos) | No |
| `FUSION_JOB_ID` | Lo **introduce**: cambia en cada trabajo |
| Red | **Sí** (`--unshare-all`) |
| Variables de entorno | **Sí** (`--clearenv` y valores fijos), salvo `FUSION_JOB_ID` |

### 5.2 Condiciones

**[Propuesta]** Un tipo es cacheable solo si cumple todas:

1. `cacheable: true` en `job-types.json`, programa ELF y sandbox activo.
2. **Raíz cerrada:** solo se monta el paquete con hash (programa, librerías y datos declarados) e `in/`, en lugar de `/`. Si el programa no funciona así, no es cacheable.
   - **[Hecho] X4:** xz, zstd, gcc, ffmpeg, Python y Blender funcionan así en los tres equipos. Pero la raíz tiene que ser el **paquete completo**: la sacada de una sola ejecución no sirve para otra entrada (gcc necesita otras cabeceras y Python otros módulos).
   - **[Hecho, 31-12-2026]** Programado como `"closed_root": true` ([tipos de trabajo](tipos-de-trabajo.md#51-raíz-cerrada-closed_root-true)), por ahora opcional: un tipo `cacheable` que no lo lleve sigue viendo todo `/`, y `fusion worker types` lo avisa. El hueco era real: en el X280, con la misma clave, cambiar una letra del sistema daba otra imagen en ImageMagick y ffmpeg. Con la raíz cerrada, Python, ImageMagick, ffmpeg y gcc se reutilizan en 0,07 s, y al cambiar la letra o una tabla de datos se calculan de nuevo sin reiniciar el Worker.
   - **[Hecho]** Un archivo de menos puede colgar el programa sin error (Blender): la ejecución en raíz cerrada necesita un límite de tiempo.
3. Sin `FUSION_JOB_ID` en su entorno; hilos fijados por Fusion (y dentro de R); zona horaria, `SOURCE_DATE_EPOCH` y `PYTHONHASHSEED` fijos.
4. Sin `dlopen` de módulos fuera del paquete, y carpetas `read_only` solo con raíz cerrada (entran en E).
5. **Calificación:** la del cálculo anticipado (10 ejecuciones con 3 entradas distintas en al menos 2 Workers, todas iguales), variando a propósito los hilos, la afinidad y el momento.
6. Lo que no cumpla todo esto se ejecuta siempre: nunca se sirve de la caché.

Con la raíz cerrada, Python ya entra. Blender por su adaptador y Ray siguen fuera de momento.

### 5.3 Manifiesto de lecturas (investigación)

**[Hipótesis]** En la calificación se podría registrar qué archivos abre el programa (ptrace o seccomp), como hace el modo directo de la compilación con `stat` ([direct.rs](../crates/fusion-build/src/direct.rs)). **[Hecho]** El coste de interceptar llamadas al sistema es alto en programas con mucha E/S: DetTrace mide 3,49× de media en builds y menos del 2 % en cálculo puro. Por eso solo se usaría al calificar un tipo, no en cada ejecución.

**[Hecho] X4** lo hizo con `strace -f`: encontró lecturas fuera del paquete (`/etc/localtime`, `/etc/passwd`, `/proc/meminfo`, las CPUs en línea) y las búsquedas de archivos que no existen, que también son parte del entorno.

## 6. Validación

### 6.1 Por qué no basta el muestreo de la compilación

**[Hecho]** El muestreo de la compilación ([cc.rs](../crates/fusion-build/src/cc.rs)) compila otra vez en el cliente 1 de cada 32 unidades recibidas, elegidas con la clave y el PID del cliente. Las otras 31 se usan sin comprobar. Una unidad mala pasa sin verse con probabilidad 31/32. Un nodo que falla siempre se descubre con probabilidad 1 − (31/32)ⁿ tras n unidades malas (≈ 96 % con n = 100). **Detecta equipos rotos; no garantiza cada resultado.** FCC no lo usa para servir resultados.

### 6.2 Tres garantías separadas

**[Propuesta]**

| Garantía | Mecanismo | Alcance |
| --- | --- | --- |
| **Integridad** (los bytes no cambian) | SHA-256 de punta a punta, comprobado al leer y al descargar | Completa |
| **Corrección** (el resultado es el del cálculo) | **Nunca se entrega a otra petición un resultado de una sola ejecución.** Solo resultados `confirmado`: dos ejecuciones independientes con la misma salida, en Workers distintos si los hay (regla 4 del cálculo anticipado). El primer resultado sí se entrega a quien lo pidió: eso no es reutilizar | Garantiza que se **reproduce**, no que sea **correcto** |
| **Confianza** (quién puede escribir) | Solo el Master escribe, con salidas de Workers emparejados por mTLS. **Los clientes nunca escriben.** Cada ejecución guarda su Worker. Al revocar un Worker se expulsan los resultados sin confirmación de otro Worker | Completa en el modelo de un solo dueño |

- **Disputa:** si dos salidas difieren, la entrada pasa a `en disputa`, el tipo entra en cuarentena y se avisa al dueño (como en el cálculo anticipado).
- **Sin replicación adaptativa:** BOINC la usa para reducir el coste confiando en equipos con buen historial ([BOINC](https://github.com/BOINC/boinc/wiki/Job-replication)), pero rebaja la garantía de cada resultado. FCC no la usa.
- **Oráculo por tipo** (opcional): una comprobación propia, por ejemplo descomprimir y comparar con la entrada.
- **Auditoría:** volver a ejecutar al azar resultados ya servidos, con presupuesto propio, para detectar derivas.

### 6.3 Límites

- **[Hecho]** Dos ejecuciones con el mismo E comparten los fallos deterministas del programa: el quórum no los ve.
- **[Hecho]** Un fallo que ocurre con probabilidad q se escapa en n resultados con probabilidad (1 − q)ⁿ (con q = 1 %, el 50 % tras 69 resultados), como ya dice el cálculo anticipado.
- **[Hecho]** En las cachés compartidas el riesgo principal es quién puede escribir: Bazel recomienda que solo escriban sistemas de confianza, y el fallo CREEP (CVE-2025-36852) vino de cachés en las que podían escribir builds no confiables.

## 7. Almacenamiento y expulsión

**[Propuesta]**

- **Bytes:** en el almacén de archivos del Master, sin copias. Su limpieza conserva los archivos de toda ejecución hecha de una clave no expulsada (invariante 6 del cálculo anticipado).
- **Cuota propia** para resultados confirmados, separada del 1 GiB de resultados especulativos sin usar del cálculo anticipado. El valor se decide con X1 y X11.
- **Expulsión:** por último uso, por E que ya no ofrece ningún Worker (regla 3 del cálculo anticipado), por revocación del productor y por cuarentena del tipo.
- **Reserva de disco del dueño:** la que ya existe para los archivos de los trabajos se respeta siempre.
- **[Hecho] Límites actuales de archivos:** 2 GiB por archivo y 4 GiB por trabajo ([colaborativo](colaborativo.md)).

## 8. Reutilización

**[Propuesta]**

1. Al enviar un trabajo, el Master calcula K.
2. Si K está `confirmado` y hay conectado un Worker con ese E en el que se podría haber ejecutado (regla 2 del cálculo anticipado), el trabajo termina al momento con el manifiesto del resultado.
3. `fusion job show` y el panel dicen que vino de la caché, como ya hace la compilación («the Master's cache»).
4. Si K está en marcha, la petición se apunta como interesada (deduplicación del cálculo anticipado).
5. Si no existe, es un trabajo normal, y su resultado entra como `sin confirmar`.
6. Las salidas que descarga un Worker entran también en su caché de archivos por SHA-256, para no pedirlas otra vez por red.

**Interruptor (01-01-2027; probado en el ASUS con la 0.1.9 instalada: la casilla se guarda y hace lo que dice):** en «Elegir» del panel, «Guardar resultados de tus trabajos» viene marcado. Desmarcado, el Master no sirve ningún resultado guardado (todo se calcula otra vez) y no adelanta nada; los resultados ya guardados no se borran y vuelven a valer al marcarlo.

## 9. Seguridad

| Riesgo | Medida |
| --- | --- |
| Envenenar la caché | Clave del Master, solo escribe el Master, quórum antes de servir |
| Un Worker roto o malicioso | Confirmación en Workers distintos y expulsión al revocarlo |
| Un cliente que sube un resultado falso | Imposible: los clientes no escriben resultados |
| Llenar el disco | Cuotas propias y reserva del dueño |
| Saber qué calculó otra persona (un acierto es más rápido) | Hoy no aplica: un solo dueño. Con varios usuarios, una caché por usuario o por grupo de confianza |
| Datos de los resultados | Mismo acceso que las salidas de los trabajos hoy |

## 10. Relación con la caché de compilación

| | Caché de compilación | FCC |
| --- | --- | --- |
| Qué guarda | Objetos de unidades C/C++ | Salidas de trabajos completos |
| Clave | Paquete del compilador, opciones, lenguaje, fuente preprocesada | K de la sección 4.5 |
| Validación | Muestreo 1/32 en el cliente | Quórum de 2 antes de servir |
| Ruta | Muy rápida, dentro del build | Al enviar un trabajo |
| Estado | **[Hecho]** en uso | **[Hecho]** almacén mínimo (sección 13) |

**[Propuesta]** Se mantienen separadas. FCC reutiliza el código (`Cache`, `write_atomically`, el patrón de clave), pero no migra la caché de compilación. Solo se plantearía unirlas si FCC demuestra la misma velocidad en la ruta de la compilación.

## 11. Caché caliente

| Caché | Qué guarda | Hoy | ¿Capa nueva en RAM? |
| --- | --- | --- | --- |
| **Archivos** (bytes) | Entradas y salidas | **[Hecho]** Caché de páginas del kernel, caché del Worker en disco y almacén del Master | **No**: duplicaría la del kernel |
| **Resultados** (índice) | K → manifiesto y estado | No existe | No: SQLite pequeño, con su propia caché de páginas |
| **Metadatos** | Huellas E, equivalencias, manifiestos de lecturas | En parte, en el hub del Master | No |

**[Propuesta]** No se construye ninguna capa en RAM salvo que X10 demuestre que la búsqueda o la transferencia dominan el tiempo de un acierto. **[Hecho, 20-12-2026]** X10 en el ASUS: buscar y leer un acierto cuesta unos 5 ms, con la caché del kernel fría o caliente; no domina ([detalle](arquitectura-computacional.md#44-resultados)).

## 12. Lo que queda fuera

**Memoizar operaciones dentro de un programa sin su código fuente.** Hay que calcular el hash de todo lo que la operación lee (memoria, estado global, archivos), y eso suele costar tanto como la operación. Además, la identidad del estado interno no es observable desde fuera. La única variante estudiable es interceptar llamadas a librerías con una interfaz conocida y pura; se trata como investigación del [gestor de núcleos](gestor-de-nucleos.md#nivel-b-experimental) (nivel B).

## 13. Cambios previstos en Fusion

Estado el 23-12-2026. Lo **[Hecho]** está en el código, con pruebas automáticas y probado en el laboratorio con el Master en el ASUS y Workers en el X280 y el T410 (detalle en el [cálculo anticipado](computo-predictivo.md#12-pruebas)).

| Pieza | Cambio | Estado |
| --- | --- | --- |
| `jobs.rs` | Tablas `results` y `executions`; la clave K se calcula al enviar el trabajo a un Worker donde su tipo es cacheable, y un resultado confirmado lo termina sin enviarlo | **[Hecho]** |
| `jobs.rs` | Peticiones iguales a la vez esperan a una sola ejecución (deduplicación); el Master manda la petición al Worker que ya tiene el resultado, también si está en pausa | **[Hecho]** |
| `jobs.rs` | Confirmación con dos ejecuciones; si difieren, disputa y cuarentena del tipo hasta una versión nueva; un tipo solo se reutiliza con 3 resultados confirmados (calificación) | **[Hecho]** |
| `clean_files()` | Conserva los archivos de los resultados usados en los últimos 7 días; un resultado sin usar en ese tiempo se borra | **[Hecho]** (sin cuota propia en bytes) |
| `job-types.json` | `cacheable` y `hardware_sensitive` | **[Hecho]** |
| `job-types.json` | `comparator`: hoy `png-pixels-1` (sección 4.4) | **[Hecho]**, probado en el ASUS y el X280 |
| `JobTypeInfo` | Huella E de cada tipo: SHA-256 del programa, nombre del programa, librerías que resuelve el cargador, argumentos fijos y arquitectura (más la CPU si es `hardware_sensitive`) | **[Hecho]** |
| `closed_root.rs` | Raíz cerrada para los tipos cacheables que la piden | **[Hecho]**, probado en el X280 |
| Entorno portátil | Un paquete con huella que viaja a cada Worker (sección 4.3) | **[Propuesta]** |
| Panel y `fusion job show` | Procedencia del resultado: calculado aquí, confirmado (y si fue en el mismo equipo o en otro: uno averiado que falle siempre igual se da la razón a sí mismo), reutilizado de qué trabajo y Worker, o en disputa | **[Hecho]**, probado en el ASUS |

## 14. Experimentos

Se describen en la [arquitectura computacional](arquitectura-computacional.md#4-experimentos): X1 (repetición), X2 (determinismo), X3 (coste de la clave), X4 (fugas y raíz cerrada), X5 (equivalencia de entornos), X10 (capas de caché) y X11 (coste del quórum).

**Medido en el ASUS (31-12-2026, 16 hilos, enchufado, un Worker en el mismo equipo, 5 rondas; `target/rm/tres/tres.py`).** Un cálculo de Python de 0,9 s con raíz cerrada. Una petición suelta repetida: de 0,93 a 0,07 s (14 veces), **aceptado** por la regla del plan. Un lote de 24 trozos repetido: de 21,3 a 0,39 s, y con 1 trozo nuevo de 24, 1,35 s; los dos **aceptados**, y la CPU de 19 s a nada. Límite: ese lote sin límites corre de un trozo en uno, así que la ganancia frente a calcularlo bien repartido sería menor (medido por la noche: bien repartido con `auto`, de 2,65 a 0,31 s, 8,6 veces, **aceptado**; el lote repetido contra el lote sin límites, 104 veces, salió **no concluyente** porque 0,2 s varía mucho de una ronda a otra, RSD 66 %). Confirmar cuesta lo mismo que calcular: la segunda vez, 21,1 s. 231 claves y una sola salida por clave.

**X1 medido (01-01-2027) sobre una copia de seguridad de la base de un Fusion en uso (320 trabajos del 30-11 al 31-12-2026, casi todos pruebas).** Donde de verdad se gasta es `blender-render`: 53 trabajos y 5,15 horas de CPU. El 88 % de esa CPU (4,5 h, 21 ejecuciones) repetía una receta ya hecha: la misma escena por su huella y los mismos fotogramas. Muchas eran mediciones hechas a propósito, así que no es el uso normal de nadie, pero dice lo que hay. Ninguna repetición dio los mismos bytes, así que con igualdad binaria no se habría reutilizado nada. Con los píxeles (`png-pixels-1`, decodificados aparte sobre 264 de los 266 PNG, que seguían en disco): en el mismo equipo, los 72 grupos de receta, fotograma y equipo con dos o más ejecuciones dieron exactamente los mismos píxeles; entre equipos distintos, los 48 fotogramas hechos en más de uno dieron píxeles algo distintos (como mucho 11 de 255). Es lo que pide la clave: reutilizar solo en el mismo entorno (`hardware_sensitive` mete el modelo y las banderas de la CPU). En ese Fusion el tipo no guardaba resultados (0 de 53): la Blender que se marca en el panel se da de alta sin `cacheable`, sin comparador y sin aislamiento. Desde el 01-01-2027, si esa Blender es una carpeta propia como la de blender.org, la casilla la da de alta con la ficha `blender-render` de Fusion: `cacheable`, `png-pixels-2`, `hardware_sensitive` y raíz cerrada en su carpeta. Medido con una ficha igual en el ASUS (8 fotogramas, 5 rondas): de 7,78 s renderizando a 0,03 s desde la caché, 251 veces, aceptado, sin disputas. Con la casilla misma, también en el ASUS: de 7,89 a 0,03 s, 254 veces, aceptado. La Blender de los paquetes del sistema sigue como antes. Limitaciones: un solo dueño, un mes, y repeticiones en su mayoría de pruebas. Guiones en `target/rm/x1`.

## Referencias

- A. Mokhov, N. Mitchell, S. Peyton Jones. *Build Systems à la Carte*. ICFP 2018 ([PDF](https://www.microsoft.com/en-us/research/uploads/prod/2018/03/build-systems-a-la-carte.pdf)); versión ampliada en JFP 2020 ([PDF](https://microsoft.com/en-us/research/uploads/prod/2020/04/build-systems-jfp.pdf)).
- O. S. Navarro Leija y otros. *Reproducible Containers* (DetTrace). ASPLOS 2020 ([PDF](https://par.nsf.gov/servlets/purl/10175618), [código](https://github.com/dettrace/dettrace)).
- Meta. *Hermit: deterministic Linux for controlled testing* ([artículo](https://developers.facebook.com/blog/post/2022/11/22/hermit-deterministic-linux-testing/)).
- Bazel: [caché remota](https://bazel.build/remote/caching), [Remote Execution API v2](https://pkg.go.dev/github.com/bazelbuild/remote-apis/build/bazel/remote/execution/v2), [seguridad de una caché compartida](https://bazel.virtuslab.com/book/6~2~3/).
- CVE-2025-36852 (CREEP) ([Rapid7](https://www.rapid7.com/db/vulnerabilities/cve-2025-36852/), [nx.dev](https://nx.dev/blog/creep-vulnerability-build-cache-security)).
- Nix: [RFC 62, rutas por contenido](https://github.com/NixOS/rfcs/pull/62), [derivaciones por contenido](https://wiki.nixos.org/wiki/Ca-derivations).
- D. P. Anderson. *BOINC: A Platform for Volunteer Computing* ([arXiv](https://arxiv.org/pdf/1903.01699)); [replicación de trabajos](https://github.com/BOINC/boinc/wiki/Job-replication).
- xz y número de hilos: [Guix](https://yhetil.org/guix/87sh4fwovv.fsf@gnu.org), [OpenEmbedded](https://www.openembedded.org/pipermail/openembedded-commits/2020-March/259640.html).
