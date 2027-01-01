# Gestor de núcleos (Fusion Core Manager, FCM)

*English: [en/core-manager.md](en/core-manager.md)*

Aprovechar mejor los núcleos disponibles, en un equipo y entre Workers, también con aplicaciones Linux que usan uno o pocos hilos, sin modificar su código fuente cuando sea posible.

**Estado:** en diseño e investigación. Están hechos y probados el prototipo A1 (hilos desde los límites del trabajo) `--per auto` en los lotes (granularidad adaptativa, sección 6) y los [límites automáticos](planificador.md#límites-automáticos) (`--cpus auto`, `--memory auto`); el resto no está implementado. Forma parte de la [arquitectura computacional](arquitectura-computacional.md), con la [caché computacional](cache-computacional.md) y el [cálculo anticipado](computo-predictivo.md). Ninguna parte se da por terminada sin una prueba en los equipos reales.

| Marca | Significa |
| --- | --- |
| **[Hecho]** | Comprobado en el código de Fusion, medido en nuestros equipos o publicado |
| **[Hipótesis]** | Plausible, sin medir |
| **[Propuesta]** | Lo que se plantea construir, investigar o decidir |

## 1. Objetivo y límites

Paralelizar de forma transparente cualquier binario no es un objetivo realista a corto plazo. FCM se organiza en tres niveles:

| Nivel | Naturaleza | Se construye |
| --- | --- | --- |
| **A** | Ingeniería con técnicas conocidas | Sí, tras sus experimentos |
| **B** | Experimental, plausible | Solo lo que los experimentos demuestren útil |
| **C** | Investigación | Línea continua de laboratorio, separada de producción |

Hay dos límites físicos que valen para los tres niveles:

- **[Hecho] Ley de Amdahl:** si una fracción f del tiempo es secuencial, el acelerón con N núcleos es como mucho 1 / (f + (1 − f) / N). Con f = 0,3, nunca pasa de 3,33×, y con 16 hilos llega a 2,91×.
- **[Hecho] Red:** entre equipos solo compensan unidades de trabajo largas. Un trabajo normal de Fusion cuesta unos 1,35 s más que lanzarlo directamente (prueba de render, ≈ 3 %). El trabajo de grano fino solo puede repartirse entre los núcleos del mismo equipo.

## 2. Lo que ya existe

Todo lo de esta tabla es **[Hecho]**.

| Pieza | Dónde | Resultado medido |
| --- | --- | --- |
| Lotes: un trabajo partido en trozos que son trabajos normales | [batch.rs](../crates/fusion-master/src/batch.rs) | — |
| Adaptador de partición para Blender (`fusion render`) | [render.rs](../crates/fusion-master/src/render.rs) | 24 fotogramas: X280 solo, 606 s; X280 + T410, 354 s (1,71×) |
| Ritmo por Worker y `too_slow`: no dar un trozo a un Worker que lo acabaría más tarde que otro | `assign.rs`, `jobs.rs` | El arreglo de `too_slow` bajó el render de 460 s a 354 s |
| Interceptación de órdenes por nombre (`cc`, `gcc`…) sin cambiar el proyecto | [lib.rs](../crates/fusion-build/src/lib.rs) (`masquerade_call`) | Compilación distribuida de Git y AWS-LC ([resultados](resultados-compilacion.md)) |
| Presupuesto de CPU, memoria y procesos por Worker, afinidad y prioridad | [fusion-resources](../crates/fusion-resources/src/lib.rs), [planificador](planificador.md) | — |
| Calibración de la velocidad de cada equipo | `calibration.rs` | T410: 1,43 s; ASUS: 0,44 s |
| Velocidad de descarga medida por Worker (`download_bps`) | `jobs.rs` | — |
| A1: hilos de cada trabajo desde sus límites efectivos (`OMP_NUM_THREADS`, `OPENBLAS_NUM_THREADS`, `MKL_NUM_THREADS`, `FUSION_THREADS`, `{threads}` en los argumentos, `--threads` en Blender) | [sandbox.rs](../crates/fusion-worker/src/sandbox.rs), [job_types.rs](../crates/fusion-worker/src/job_types.rs) | Con `--cpus 2`: OpenMP de 1,19× a 1,65×; Blender de 1,5× a 1,8× (tres equipos, 19-12-2026) |

## 3. Los tres niveles

### Nivel A: ingeniería viable

| Técnica | Qué hace | Evidencia | Límite |
| --- | --- | --- | --- |
| **A1. Dimensionar los hilos de runtimes ya paralelos** | Dar a OpenMP, OpenBLAS, MKL, TBB, `ffmpeg -threads`, `xz -T`, `zstd -T` o `make -j` el número de hilos que de verdad tiene el trabajo | **[Hecho]** En un caso de XGBoost, OpenMP creó tantos hilos como CPUs tenía el equipo, no como permitía la cuota del contenedor, y con 1 núcleo iba unas 90 veces más lento | Solo sirve a programas que ya son paralelos. Puede cambiar la salida (sección 7) |
| **A2. Adaptadores de partición** | Partir la entrada (rangos, fotogramas, archivos) y ejecutar el programa original sobre cada trozo | **[Hecho]** Render con dos portátiles, 1,71×. xz de 64 MiB en 32 trozos con lotes normales: de 51,2 s a 2,8 s (18×) en los tres equipos (V5, 19-12-2026) | Un adaptador por programa; hace falta saber unir los trozos |
| **A3. Interceptar órdenes** | Generalizar la interceptación de `cc` a otras órdenes que un programa lanza muchas veces de forma independiente | **[Hecho]** Funciona con compiladores | Solo para programas que lanzan muchos procesos hijos |
| **A4. Cambiar el backend de una librería** | Usar una versión paralela u optimizada de la misma interfaz | **[Hecho]** numpy en el ASUS con OpenBLAS por `LD_LIBRARY_PATH`, sin instalar: de 12× a 15× solo por cambiar la BLAS, y hasta 54× con 8 hilos (19-12-2026). FlexiBLAS cambia de BLAS/LAPACK sin recompilar, si el programa enlaza con FlexiBLAS. Sus autores advierten que `LD_PRELOAD` y `LD_LIBRARY_PATH` solo sirven con implementaciones de un archivo e interfaz idéntica (no con MKL ni con ATLAS) | No sirve con binarios estáticos (muchos programas en Go o Rust) ni con setuid. Solo acelera la parte que está en esa librería |

**Variables de A1**: el Worker ya pasa `OMP_NUM_THREADS`, `OPENBLAS_NUM_THREADS`, `MKL_NUM_THREADS` y `FUSION_THREADS` a cada trabajo, con sandbox y sin él (**[Hecho]**, probado en los tres equipos el 19-12-2026). El adaptador de Blender recibe `--threads` (**[Hecho]**, de 1,5× a 1,8× más rápido con `--cpus 2`). Los demás tipos ponen `{threads}` donde su programa lo espera (`-T{threads}`, `-threads {threads}`) (**[Hecho]**, probado con xz en los tres equipos el 19-12-2026). El número sale de los límites efectivos del trabajo (cuota de `cpu.max` y afinidad), **nunca de `nproc`**.

### Nivel B: experimental

| Técnica | Qué aportaría | Evidencia | Duda principal |
| --- | --- | --- | --- |
| **B1. Perfiles de paralelismo** | Saber **dónde** hay paralelismo y si merece la pena un adaptador | **[Hecho]** Kremlin (Garcia y otros, PLDI 2011) estima el paralelismo de cada región con un análisis jerárquico del camino crítico. `perf` y DynamoRIO dan perfiles sin código fuente | **[Hipótesis]** Que los perfiles sin código fuente basten para decidir |
| **B2. Llamadas puras cacheables en flujos** | Que las órdenes deterministas que se repiten dentro de un script o pipeline no se ejecuten otra vez | Depende de la [caché computacional](cache-computacional.md) | **[Hipótesis]** Cuánto se repite el trabajo (X1) |
| **B3. Interceptar llamadas a librerías** | Sustituir funciones concretas (compresión, transformadas, álgebra) por versiones paralelas, con `LD_PRELOAD` o con el mecanismo de auditoría del cargador | **[Hecho]** El mecanismo existe | **[Hecho]** Hay programas reales que pasan ahí casi todo su tiempo: xz el 99,8 % en liblzma, ffmpeg el 98,9 % en libx264 (X6, 19-12-2026). **[Hipótesis]** Que exista una versión paralela de esa librería con salida equivalente |

### Nivel C: investigación

| Técnica | Qué es | Evidencia publicada |
| --- | --- | --- |
| **C1. Paralelización dinámica de binarios** | Modificar el binario en marcha para repartir bucles entre hilos | **[Hecho]** Janus (Zhou y Jones, CGO 2019) es un modificador dinámico del mismo juego de instrucciones, sobre DynamoRIO y guiado por análisis estático, con especulación por software y comprobaciones en tiempo de ejecución. Hoy solo paraleliza bucles DoAll. Su trabajo hermano (VEE 2019) da 1,2× de media solo con prefetch, 2,7× vectorizando los bucles TSVC y 3,8× en un bucle representativo combinando prefetch, vectorización y paralelismo. Es código abierto |
| **C2. Especulación por hilos** | Ejecutar iteraciones en paralelo y deshacer si hay conflicto | **[Hecho]** HELIX (Campanoni y otros, CGO 2012): 2,25× de media y 4,12× como máximo en 13 programas de SPEC CPU2000 con 6 núcleos, **desde el compilador**, no desde el binario. HELIX-RC (ISCA 2014): 6,85× **en simulación**, con ayuda del hardware |
| **C3. Copias especulativas de un proceso** | Clonar un proceso (`fork` o CRIU) y probar caminos en paralelo | **[Hipótesis]** Cara en memoria y frágil con sockets o GPU |

**Postura sobre el nivel C** **[Propuesta]**:

- Es una **línea de investigación continua**, no se descarta porque las primeras técnicas no den resultados.
- Los plazos son **puntos de revisión**, no cierres automáticos. En cada revisión se decide seguir, cambiar de técnica o ampliar el plazo, según lo aprendido.
- Se publican también los resultados negativos: qué programas, qué técnica, por qué no funcionó.
- Corre en el laboratorio, nunca en los Workers de producción, y nada del nivel C llega a producción sin pasar los mismos criterios que el nivel A.
- **Señal para invertir más:** un acelerón reproducible en un programa real, con salida idéntica a la del programa original, en nuestros equipos.

**[Hecho] Primera revisión de C1 (V6, 19/20-12-2026, en los tres equipos):** Janus compila y funciona (en un contenedor con Ubuntu 18.04 para analizar). Con Polybench llega a 3,3×, pero no acelera gzip, xz ni x264 (de 0,78× a 1,0×, mismos bytes): en gzip y xz no encuentra bucles seguros y en x264 solo bucles de 16 vueltas. Su modo rápido da salidas incorrectas o se cuelga. Siguiente revisión (X12): bucles DOACROSS o especulativos, o portar Janus a un DynamoRIO moderno.

## 4. Arquitectura

**[Propuesta]** FCM **no es un planificador**. Es un conjunto de piezas que proponen trozos y dimensionan hilos; las decisiones las toman el Master y el Worker de siempre.

```mermaid
flowchart TB
  subgraph master [Master]
    sched["Planificador de siempre<br/>(assign, lotes, too_slow)"]
    cost["Modelo de coste por tipo<br/>(historial, calibración, red)"]
    catalog["Catálogo de adaptadores<br/>y perfiles de runtime"]
  end
  subgraph worker [Worker]
    rm["Resource Manager<br/>(cgroups, presupuesto)"]
    threads["Dimensionador de hilos<br/>(desde los límites efectivos)"]
    intercept["Interceptor de órdenes<br/>(generaliza cc)"]
    job["Trabajo<br/>(sub-cgroups si se parte en local)"]
  end
  lab["Laboratorio (nivel C)<br/>fuera de producción"]
  prof["Perfilador (nivel B)"]
  catalog --> sched
  cost --> sched
  sched -- "trozos y trabajos" --> rm
  rm --> threads
  threads --> job
  intercept -- "órdenes como unidades" --> sched
  prof -. "datos para adaptadores" .-> catalog
  lab -. "solo resultados publicados" .-> catalog
```

| Pieza | Nivel | Dónde |
| --- | --- | --- |
| Catálogo de adaptadores y perfiles de runtime | A | Master (con los tipos de trabajo) |
| Dimensionador de hilos | A | Worker, al preparar el trabajo |
| Interceptor de órdenes | A | Cliente y Worker, como hoy la compilación |
| Modelo de coste por tipo | A | Master |
| Perfilador | B | Herramienta aparte |
| Laboratorio | C | Equipos de pruebas |

## 5. Integración con el planificador y el Resource Manager

**[Propuesta] Una autoridad por nivel:**

| Nivel | Autoridad | Decide |
| --- | --- | --- |
| Entre equipos | **Master** (assign, lotes) | Qué Worker, cuándo y en cuántos trozos |
| Dentro del equipo | **Resource Manager del Worker** (cgroups) | Límites de CPU, memoria y procesos |
| Dentro del trabajo | **El runtime del programa** | Sus hilos, con el número que le da Fusion |

Reglas:

1. FCM solo propone trozos (como los lotes) y fija hilos. No tiene cola ni reparte recursos propios.
2. Lo que FCM reparta entre núcleos locales corre en sub-cgroups **dentro del cgroup del trabajo**: aunque se equivoque, el kernel no le deja pasar del presupuesto.
3. **[Hecho] Precedente que no hay que repetir:** las unidades de compilación tienen plazas propias, fuera del presupuesto de trabajos (límite documentado en el [planificador](planificador.md)). FCM no crea un tercer reparto.
4. Más hilos suelen usar más memoria: el dimensionado tiene en cuenta el límite de memoria del trabajo y la reserva del dueño.
5. El trabajo especulativo del cálculo anticipado conserva su prioridad mínima. FCM no lo acelera a costa de trabajo real.

## 6. Granularidad adaptativa

**[Hecho] Datos medidos:**

- Un trabajo normal cuesta ≈ 1,35 s más que lanzarlo directamente.
- La compilación usa un canal especializado (`Place`) mucho más ligero. **[Hipótesis]** Decenas de milisegundos por unidad: no está medido de forma aislada.
- El T410 es ≈ 3,3 veces más lento que el ASUS en la calibración.

**[Propuesta] Tres sitios donde ejecutar**, decididos por tipo:

| Dónde | Cuándo | Mecanismo |
| --- | --- | --- |
| **En línea** (sin partir) | Unidades cortas, o muchos datos para poco cálculo | Nada |
| **Núcleos locales** | Unidades medias, o datos que no conviene mover | Hilos del runtime (A1) o sub-cgroups |
| **Workers** | Unidades largas y poca relación datos/cálculo | Lotes o canal de unidades |

Se ejecuta en otro Worker solo si:

```latex
\frac{W}{N_{\text{local}}} \;>\; s \cdot W_{\text{trozo}} + T + O
```

con W = trabajo total en el equipo local, N = núcleos libres, s = cuántas veces más lento es el Worker, T = transferencia (con `download_bps` medido), O = coste fijo por trabajo.

- El Master decide con el historial de cada tipo, como ya hace con el ritmo de los lotes, y con histéresis para no saltar de un sitio a otro.
- **[Hecho] X9, en los tres equipos (19-12-2026):** en núcleos locales sale a cuenta desde unidades de 10 ms (arrancar un proceso cuesta 0,7–1,4 ms). Un trabajo de Fusion añade 36–137 ms de principio a fin, y 64 MiB de datos otros 130–340 ms, así que en Workers sale a cuenta desde unidades de alrededor de 1 s.
- **[Hecho, 23-12-2026] `--per auto`:** el tamaño de cada trozo de un lote sale del historial del tipo: trozos de unos 3 s, sin bajar de 4 trozos por hilo de los Workers conectados; sin historial, 1. En el ASUS y el T410, 2000 números de 10 ms pasan de 33–38 s a 2,3–2,5 s; con números de 3 s elige 1 y tarda lo mismo.
- **[Hipótesis]** Los umbrales exactos de cada tipo y la histéresis: falta el modelo de coste (transferencias y velocidad de cada Worker).

## 7. Corrección

- La salida de una variante paralela se compara con la del programa original con 1 hilo: **iguales en bytes**, o equivalentes según un comparador declarado.
- **[Hecho]** Algunas herramientas cambian sus bytes con el número de hilos (`xz`, `gzip` en paralelo, numpy con OpenBLAS; ffmpeg da una salida equivalente con el comparador `vq-1`). En ese caso, el número de hilos entra en la receta de la [caché computacional](cache-computacional.md#42-receta-r-identidad-de-entradas).
- En coma flotante, sumar en otro orden cambia los bits. Una variante paralela de un programa numérico solo se acepta con un comparador declarado y documentado.

## 8. Limitaciones conocidas

- Amdahl: la parte secuencial limita cualquier técnica.
- `LD_PRELOAD` no sirve con binarios estáticos ni con setuid.
- Los adaptadores son trabajo manual, uno por programa.
- El paralelismo entre equipos solo compensa con unidades largas.
- El T410 se calienta (86 °C con 4 CPUs) y puede bajar la frecuencia: las medidas deben anotar la temperatura.
- Las técnicas del nivel C solo existen como prototipos de investigación y no están probadas en nuestros equipos.

## 9. Líneas de investigación

1. Perfiles sin código fuente para elegir adaptadores (B1).
2. Interceptar llamadas a librerías (B3).
3. Ejecución transparente de programas y scripts (A3 ampliada): seguridad, entorno reproducible, dependencias, validación, comunicación y paralelismo, en [ejecucion-transparente.md](ejecucion-transparente.md).
4. Paralelización dinámica de binarios con Janus y DynamoRIO (C1), primero con bucles simples y después con una herramienta real.
5. Especulación por hilos sin ayuda del hardware (C2): revisar si existen implementaciones utilizables.
6. Copias especulativas de procesos (C3), unidas al cálculo anticipado.

## 10. Cambios previstos en Fusion

Las filas marcadas **[Hecho]** existen (A1 y `--per auto`); el resto es **[Propuesta]** y no existe.

| Pieza | Cambio |
| --- | --- |
| `job-types.json` | **[Hecho]** `{threads}` en los argumentos de cualquier tipo |
| `executor.rs` y `sandbox.rs` | **[Hecho]** Hilos calculados desde los límites efectivos (cuota de `cpu.max` y afinidad, nunca `nproc`) y pasados al programa |
| `fusion-resources` | Sub-cgroups dentro del cgroup de un trabajo |
| `fusion-build` | Interceptor de órdenes generalizado |
| `batch.rs` | **[Hecho]** `--per auto`: tamaño de trozo desde el historial del tipo |
| `assign.rs` y lotes | Modelo de coste por tipo para elegir dónde ejecutar |

## Referencias

- R. Zhou, T. M. Jones. *Janus: Statically-Driven and Profile-Guided Automatic Dynamic Binary Parallelisation*. CGO 2019 ([PDF](https://www.cl.cam.ac.uk/~tmj32/papers/docs/zhou19-cgo.pdf), [proyecto](https://www.cl.cam.ac.uk/research/comparch/research/janus.html), [código](https://github.com/CompArchCam/Janus)).
- R. Zhou, T. M. Jones. *The Janus Triad*. VEE 2019 ([PDF](https://www.cl.cam.ac.uk/~tmj32/papers/docs/zhou19-vee.pdf)).
- S. Campanoni y otros. *HELIX: Automatic Parallelization of Irregular Programs for Chip Multiprocessing*. CGO 2012 ([resumen](https://vlsiarch.eecs.harvard.edu/publications/helix-automatic-parallelization-irregular-programs-chip-multiprocessing)).
- S. Campanoni y otros. *HELIX-RC*. ISCA 2014 ([PDF](https://classes.engineering.wustl.edu/cse560m/papers/p88-campanoni.pdf)).
- S. Garcia, D. Jeon, C. Louie, M. B. Taylor. *Kremlin: Rethinking and Rebooting gprof for the Multicore Age*. PLDI 2011 ([DOI](https://www.doi.org/10.1145/2048066.2048108)).
- FlexiBLAS ([proyecto](https://www.mpi-magdeburg.mpg.de/projects/flexiblas), [límites de LD_PRELOAD](https://cscproxy.mpi-magdeburg.mpg.de/mpcsc/koehlerm/talks/2018_FIN_Flexiblas.pdf)).
- XGBoost: hilos frente a cuota de CPU ([issue 7653](https://github.com/dmlc/xgboost/issues/7653)); [CFS bandwidth control](https://docs.kernel.org/6.11/scheduler/sched-bwc.html).
- [DynamoRIO](https://dynamorio.org/).
