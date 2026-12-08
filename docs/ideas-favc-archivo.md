# Archivo de ideas FAVC

Las 22 ideas que se revisaron el 08-12-2026 antes de resumirlas en [Fusion Pulso](fusion-pulso.md). Se guardan solo como referencia para el futuro: **no son un plan** y puede que ninguna llegue a entrar. Cada una tiene la idea tal como se propuso, lo que ya existía en Fusion ese día (comprobado en el código) y una valoración. Las referencias al código y a los números de línea pueden quedar desfasadas.

## 1. Cada nodo se optimiza a sí mismo y colabora con lo que le sobra (08-12-2026)

**La idea.** Una unidad lógica dentro de cada nodo con sus hilos, un presupuesto de CPU y memoria que se adapta solo, un motor de caché y capacidad de ejecutar trabajo extra pedido al Scheduler. Partes propuestas:

- **Adaptive Controller**: mide uso de CPU, memoria, presión (PSI), temperatura, frecuencia, trabajos pendientes y lo que ya consume el Worker. Presupuesto orientativo: 25 % con el equipo libre, 15 % con carga moderada, 5 % con carga alta, 0 % en carga crítica; con histéresis, tiempo mínimo entre ajustes, bajada inmediata ante presión crítica y subida gradual.
- **Cache Engine**: capa sobre la caché actual, con tres niveles lógicos: L1 en RAM, L2 en disco y L3 distribuida entre nodos. Identificación por hash, dependencias, procedencia, integridad, prioridad a lo reutilizado, borrado de lo antiguo y no guardar lo que cuesta más recuperar que calcular.
- **Compute Engine**: pide unidades adicionales al Scheduler cuando tiene capacidad libre y ejecuta tareas auxiliares si no hay trabajo; solo trabajos divisibles.
- **Peer Cache**: consultar, comprobar, traer y verificar resultados de otros nodos por mTLS, con reintento desde otra fuente.
- **Thermal Guard**: bajar la actividad con temperatura alta, frenado térmico o presión. Sin sensor no cuenta como temperatura segura.
- **Metrics Engine** y comandos `fusion core status|stats|config|enable|disable|pause|resume|jobs`, `fusion cache status|stats`.
- Validación comparando con y sin FAVC: caché vacía y llena, varios trabajos, CPU ocupada, memoria limitada, caché remota y desconexión de un Worker.

**Lo que ya existe** (comprobado en el código):

| Parte | En Fusion |
|---|---|
| Compute Engine | El Worker con `--compile-units`; el Master reparte unidades según los slots de cada uno y compila su parte. |
| Tareas auxiliares | `fusion watch`: compila por adelantado con `nice`, se para durante un build y con batería. |
| Cache Engine (L2) | Caché local por hash del compilador, opciones y entradas; se recorta por antigüedad de uso (`FUSION_CACHE_SIZE`, 5 GiB). |
| Peer Cache (L3) | Caché compartida del Master, por mTLS. |
| Presupuesto | `--max-job-cpus` y `--max-job-memory` con cgroups v2 (Fase 3b). |
| No molestar al dueño | `CPUWeight=20` y `fusion worker pause` (Fase 5c). |
| Temperatura | `fusion-discovery` la lee y viaja en la telemetría. |

**Valoración.**

- No crear un subsistema ni un crate nuevo: casi todo existiría dos veces.
- Un tope fijo del 25 % rinde menos que `CPUWeight`, que usa toda la CPU libre y cede al instante.
- Nuevo y útil: ajustar los slots según PSI y temperatura. Pasa al ROADMAP como "Presupuesto adaptativo", con la prueba A/B/C (solo `CPUWeight`, con PSI, con PSI y temperatura).
- La caché entre Workers queda en espera hasta que las medidas con cable digan si el Master es el cuello de botella.
- La L1 en RAM no hace falta: el sistema ya guarda en memoria los ficheros de caché que se leen a menudo.

## 2. Aprovechar las tecnologías de la CPU (08-12-2026)

**La idea.** Que Fusion conozca lo que sabe hacer cada procesador y lo use, sin núcleos virtuales:

- **A. SIMD (AVX, AVX2, AVX-512)**: detectar las extensiones de cada Worker y enviar a cada uno tareas compatibles (el Ryzen 7 260 del ASUS tiene AVX-512; el i5 M 520 del T410 no tiene AVX).
- **B. Topología y cachés** (`/sys/devices/system/cpu/`): núcleos físicos frente a hilos lógicos, cachés compartidas, NUMA.
- **C. AMD CPPC, Intel HWP y EPP** (CPUFreq): saber si un Worker rinde a pleno o está frenado por energía o temperatura. Solo observar, sin tocar los perfiles de energía del usuario.
- **D. Contadores de hardware (PMU, `perf`)**: explicar por qué una tarea es lenta (cálculo, memoria o caché).
- AES-NI y SHA, para las bibliotecas; virtualización, no prioritaria.
- **Perfil de capacidades por Worker** (arquitectura, núcleos e hilos, vectorización, caché L3, memoria y presión, calibración real) para un Scheduler consciente del hardware.
- Precaución: nunca distribuir binarios compilados con `target-cpu=native`.

**Lo que ya existe.** Arquitectura, núcleos físicos, hilos lógicos y frecuencia máxima (`fusion-discovery`); requisitos `--architectures` y `--min-cpus` en `job submit`; calibración de la velocidad real de cada Worker. No se leen las extensiones (`flags`), las cachés ni la frecuencia actual. El release de Fusion no usa `target-cpu=native`.

**Valoración.**

- A: útil para trabajos (`fusion job`), no para compilar, porque GCC genera el mismo objeto en cualquier CPU. Barato: leer `flags` y añadir un requisito tipo `--cpu-features avx2`.
- B: la calibración ya mide el efecto real de los hilos lógicos; la localidad de caché y NUMA las lleva el kernel.
- C: la frecuencia actual frente a la máxima es buena señal de frenado; encaja en el presupuesto adaptativo.
- D: más adelante; muchas distribuciones exigen permisos para `perf`.
- **Hallazgo al estudiarlo:** `-march=native` (y `-mtune`/`-mcpu=native`) viaja tal cual a otro Worker, que genera código para **su** CPU. Una unidad del ASUS con AVX-512 en un binario del T410 se caería. Arreglo previsto: tratar esas opciones como solo locales, igual que `-g3`. Visto en el código ([remote.rs](../crates/fusion-build/src/remote.rs), `local_only_reason`); sin reproducir. *Corregido después: `-mtune=native` no rompe nada (solo cambia el orden de las instrucciones); el peligro es `-march=native` y `-mcpu=native`.*

## 3. Coordinar mejor los equipos que ya hay (08-12-2026)

**La idea.** Terminar antes un trabajo distribuido sin añadir ordenadores, con siete técnicas:

1. **Robo de trabajo** (work stealing): un Worker que termina ayuda a otro con tareas pendientes.
2. **Lotes** (batching): agrupar unidades pequeñas en un envío, con menos comunicación y coordinación; pensado sobre todo para Workers lentos como el T410.
3. **Predicción de duración**: con el historial y la calibración, estimar cuánto tarda cada Worker y no enviar a uno que acabaría mucho después.
4. **Ejecución especulativa**: si una unidad tarda demasiado, lanzarla también en otro Worker y quedarse con la primera; solo para tareas deterministas y sin efectos.
5. **Afinidad de CPU y caché**: que una tarea siga en el mismo núcleo; experimentar antes de imponerla.
6. **Control de presión** (backpressure): si el Master o la red no dan abasto, enviar menos durante un tiempo.
7. **Cancelación inteligente**: parar el trabajo que ya no sirve (por ejemplo, unidades de una versión anterior de un fichero), encaja con `fusion watch`.

Su apuesta: lotes, control de presión y predicción, como mejoras del Scheduler y del protocolo, no como siete piezas sueltas.

**Lo que ya existe** (comprobado en el código):

| Técnica | En Fusion |
|---|---|
| 1. Robo de trabajo | Las colas viven en el Master (`fusion-scheduler`), no en los Workers: cada hueco que se libera toma la siguiente unidad, y un hueco libre sin nada esperando toma copias de las que siguen compilando. Es el efecto del robo sin colas repartidas. |
| 2. Lotes | **No existe.** Cada unidad viaja sola, aunque comprimida contra una anterior (zstd) y por una conexión propia. |
| 3. Predicción | **Existe:** cada unidad va al nodo donde acabaría antes (velocidad calibrada × coste aprendido + transferencia), las caras primero, y desde el segundo build se colocan todas por adelantado (a menos del 0,5 % del óptimo en simulación). |
| 4. Especulativa | **Existe** (Fase 4c): copias de las unidades rezagadas en huecos libres; gana la primera y la otra se cancela. Compilar es determinista. |
| 5. Afinidad | No existe; se dejó fuera en la 5c porque el kernel ya lo hace. |
| 6. Control de presión | **En parte:** ventana AIMD por enlace en el relé del Worker (se encoge si la red se satura) y la decisión de compilar en local si enviar no compensa. No hay freno en el propio Master. |
| 7. Cancelación | **En parte:** `fusion watch` aborta una unidad que se vuelve a editar mientras compila, y las colocadas por adelantado que el build no pide se cancelan. |

**Valoración.**

- La 3, la 4 y casi toda la 1 ya están; la 7, en lo que importa para `watch`.
- **Lotes es lo más prometedor.** En las pruebas del X280 los builds con `make -j20` están limitados por la latencia por unidad (~40 ms en el Worker), no por la CPU. Pero agrupar choca con `make`, que pide las unidades de una en una: haría falta esperar un poco para juntar varias, o usar el plan por adelantado del segundo build. Medir con cable antes.
- Control de presión en el Master: solo si las medidas con cable lo señalan como cuello de botella (como la caché entre Workers de la idea 1).
- Afinidad: no, salvo que una prueba demuestre lo contrario.

## 4. Trucos avanzados de planificación y transferencia (08-12-2026)

**La idea.** Seis técnicas más atrevidas y una séptima para el futuro:

1. **Scheduler con visión de futuro** (camino crítico): conocer el grafo de dependencias y dar prioridad a las unidades que marcan el tiempo total. Su favorita.
2. **Compilación especulativa inteligente**: aprender qué módulos suelen recompilarse tras ciertos cambios y prepararlos con recursos libres; descartar lo que no se use, sin confundirlo con resultados válidos.
3. **División adaptativa de unidades** (granularidad adaptativa): agrupar las pequeñas, dividir las grandes divisibles y dar lotes más pequeños a los Workers lentos.
4. **Comunicación directa entre Workers**: un Worker obtiene de otro lo que necesita; el Master coordina pero no transporta todos los datos.
5. **Compresión diferencial**: enviar solo las partes que cambian (dependencias, artefactos, cachés), cuando compense.
6. **Replanificación cuando un Worker se queda atrás**: mover lo no empezado a otros, mantener lo que está a punto de acabar y copiar lo muy retrasado.
7. Para más adelante: **cálculo cooperativo entre ordenadores distintos**, donde cada uno aporta lo que mejor sabe hacer y colaboran sin pasar siempre por el Master.

Su ranking: visión de futuro, división adaptativa y comunicación directa; empezaría por la primera.

**Lo que ya existe** (comprobado en el código):

| Técnica | En Fusion |
|---|---|
| 1. Camino crítico | Fusion no ve el grafo: `make` decide el orden y pide las unidades. Dentro de lo que pide, las caras van primero. Desde el segundo build se conocen todas las unidades y su coste y se colocan todas al principio, las más largas primero (en simulación, a menos del 0,5 % del mínimo posible). |
| 2. Especulativa | **Existe** (Fase 4d): compilación adelantada desde el historial de cada proyecto y `fusion watch`, que compila lo afectado por un cambio mientras editas. El resultado solo se usa si coincide su huella exacta; lo que el build no pide se cancela. |
| 3. División adaptativa | Una unidad de C/C++ no se puede dividir. Agrupar es la idea de lotes (3.2). Los Workers lentos ya reciben menos unidades, porque se reparte por tiempo de fin estimado. Fusion no reparte unidades de Rust. |
| 4. Comunicación directa | No existe: el reparto es en estrella. Un build lanzado en un Worker pasa por el Master, que envía cada unidad al Worker elegido. Las unidades de C/C++ no dependen unas de otras, así que un Worker nunca necesita el resultado de otro. |
| 5. Compresión diferencial | **Existe:** cada unidad viaja comprimida contra una anterior (zstd); los árboles de ficheros (4g) contra una referencia que crece, de 173 KB a 3,6–5 KB por unidad. El compilador se envía una vez y se guarda. |
| 6. Replanificación | **En parte:** las unidades que esperan siguen en el Master, la velocidad de cada Worker se reaprende con cada unidad y las rezagadas se copian en huecos libres. No he visto que se recoloquen las que ya esperan en un Worker que se ha frenado. |
| 7. Cooperativo | Es la "computación colaborativa" prevista después de la Fase 5 (tipos de trabajo que se dividen y se combinan, pasos A–E). |

**Valoración.**

- La 2 y la 5 ya están; la 1 está cubierta en lo que `make` deja ver. Ver el grafo de verdad exigiría leer el Makefile o CMake por dentro: mucho trabajo para poco margen.
- 6: lo que falta (recolocar unidades que esperan cuando un Worker se frena) es pequeño y encaja en `fusion-scheduler`. Primero hay que medir si pasa en la práctica, por ejemplo con el X280 ocupado a mitad de un build.
- 3: se reduce a los lotes de la idea 3.
- 4: solo tiene sentido para trabajos que intercambian datos (la 7), no para compilar. Se decide con las medidas con cable, como la caché entre Workers.
- 7: ya está en el ROADMAP como siguiente gran bloque.

## 5. Ejecución cooperativa y autoequilibrada (08-12-2026)

**La idea.** Pasar de repartir trabajos a organizar una capacidad de cálculo colectiva, tomando principios de sistemas reales (sin copiarlos enteros):

1. **Migración de trabajo** (de Charm++): si un Worker tiene demasiadas unidades pendientes y otro está libre, reasignar las que no han empezado. No mover procesos ya en marcha (haría falta checkpointing).
2. **Acercar el trabajo a los datos** (de Ray): elegir no el equipo más rápido sino el que acabaría antes, contando CPU, memoria, velocidad histórica, dependencias y resultados que ya tiene, y el coste de transferencia.
3. **Red que se autoequilibra**: la combinación de las dos, para acabar antes sin que todos los equipos sean iguales.
4. **Capacidad prestable** (de BOINC): cada equipo ofrece lo que quiere compartir; Fusion lo usa mientras está disponible; cuando el dueño lo necesita, el Worker reduce o para, y lo interrumpido se reintenta o se reasigna si es seguro.

Condiciones: el Master sigue siendo el coordinador y la autoridad de seguridad; los Workers no confían a ciegas unos en otros ni aceptan resultados sin verificar. Propuesta: idea de largo plazo, no implementarla todavía.

**Lo que ya existe** (comprobado en el código):

| Principio | En Fusion |
|---|---|
| 1. Migración | Las unidades que no han empezado esperan en el Master, no en el Worker, así que moverlas no cuesta nada; lo que falta es la decisión de moverlas cuando un Worker se frena (la misma pieza que en la idea 4.6). |
| 2. Datos | **En parte:** el reparto ya cuenta la transferencia medida de cada enlace, el Worker decide si compensa enviar o compilar en local, la caché del Master se consulta antes de enviar y el compilador se envía una sola vez por Worker. Para trabajos (`fusion job`) la red aún no cuenta: el ROADMAP lo deja para cuando los trabajos transfieran datos (Fase 7). |
| 4. Prestable | **Casi todo:** presupuesto que fija el dueño (`--max-job-*`), `CPUWeight=20`, `fusion worker pause`/`resume`, `nodes drain`, reintento o reasignación al desconectarse (`--retry-on`), trabajos no repetibles que nunca se reintentan solos, y `watch` se para con batería. Falta que la pausa o la reducción salten solas (perfiles de la Fase 6 y el presupuesto adaptativo de la idea 1). |
| Seguridad | Solo trabajan nodos emparejados por mTLS y aprobados (`allow-build` para lanzar builds); las unidades se compilan en un sandbox. Un objeto devuelto por un Worker no se comprueba: se confía en él porque el nodo está emparejado. |

**Valoración.**

- No es una arquitectura nueva: 1, 2 y 4 ya son, casi por completo, cómo funciona Fusion. Encaja como dirección de largo plazo junto a la computación colaborativa (idea 4.7).
- Lo que aporta de verdad es lo mismo que ya salió: recolocar unidades de un Worker frenado (4.6) y que la pausa sea automática (1, Fase 6).
- **Hallazgo:** verificar resultados. Hoy un Worker comprometido podría devolver un objeto malo. Una opción barata: comparar de vez en cuando con una copia compilada en otro nodo, aprovechando las copias de la Fase 4c (compilar es determinista, el objeto debería ser idéntico). Encaja con la Fase de seguridad; habría que medir cuántos objetos salen distintos solo por rutas o fechas.

## 6. Técnicas de investigación en computación distribuida (08-12-2026)

**La idea.** Cinco técnicas más, y una combinación:

1. **Robo de trabajo con conocimiento de los datos** (MATRIX, Illinois Institute of Technology): cada nodo con su cola; un nodo roba trabajo a otro solo si mover las dependencias cuesta menos que lo que gana. Su favorita.
2. **Scheduler descentralizado con información parcial** (redes P2P): el Master sigue siendo la autoridad, pero los Workers toman pequeñas decisiones locales: saber que están libres, pedir trabajo, consultar a otros, no saturarse.
3. **Checkpointing**: guardar el progreso de una tarea para que otro Worker la continúe si el primero se apaga. Solo con tareas diseñadas para ello.
4. **Ejecución por etapas** (Bulk Synchronous Parallel): cada Worker calcula, se intercambian resultados parciales, se sincronizan y empieza la etapa siguiente. Para cálculo, simulación y datos, no para compilar.
5. **HEFT** (Heterogeneous Earliest Finish Time): estimar cuánto tarda cada tarea en cada equipo, con la comunicación, y elegir el que acabe antes.

Combinación propuesta, **Fusion Cooperative Runtime**: Workers que conocen sus recursos, sus pendientes y su caché, piden o ceden trabajo y se adaptan a la carga de los demás; el Master mantiene la coordinación, la seguridad y la autoridad. Su consejo: investigar primero HEFT con robo consciente de los datos, y antes ver qué cubre ya el Scheduler.

**Lo que ya existe** (comprobado en el código):

| Técnica | En Fusion |
|---|---|
| 5. HEFT | **Es lo que hace `fusion-scheduler`**: cada unidad va al nodo donde acabaría antes, con `transferencia(n) + coste × velocidad(n)`, velocidades medidas por nodo y las unidades más caras primero. HEFT además ordena por camino crítico; con unidades independientes, como las de C/C++, ese orden es el de coste, que es el que ya usa. |
| 1. Robo con datos | Igual que en las ideas 3.1 y 5: cola central en el Master con el coste de transferencia ya en la cuenta. Falta lo mismo: recolocar lo que espera en un Worker frenado (4.6). |
| 2. Autonomía local | **En parte:** el Worker anuncia sus huecos, decide si compensa enviar una unidad o compilarla en su equipo, ajusta su ventana de envío (AIMD), rechaza los trabajos que no caben en su presupuesto y su dueño lo pausa sin pasar por el Master. Los Workers no hablan entre sí. |
| 3. Checkpointing | No existe. Lo que hay: un trabajo sigue corriendo 120 s si se corta la conexión y se recupera al volver (Fase 4), y los trabajos repetibles se reintentan desde cero. Una compilación dura segundos: no compensa. |
| 4. Por etapas | No existe. Una etapa (dividir, calcular, combinar) es lo que prevé la computación colaborativa (4.7). |

**Valoración.**

- La que recomienda, HEFT, ya es el corazón del reparto de unidades. Con robo de trabajo se vuelve a la única pieza pendiente que repiten varias ideas: **recolocar unidades que esperan en un Worker que se frena**.
- 2: los Workers ya deciden lo local; que hablen entre sí solo sirve cuando los trabajos intercambien datos.
- 3 y 4: para la computación colaborativa, no para compilar. Checkpointing como opción del tipo de trabajo (el trabajo guarda su estado en un directorio que Fusion conserva y entrega al siguiente intento) es lo más sencillo; congelar procesos cualquiera (CRIU) necesita privilegios y es frágil.

## 7. Más técnicas de planificación (08-12-2026)

**La idea.** Cuatro técnicas de investigación:

1. **High-Cost Probing** (runtime Celerity): detectar pronto las tareas caras y repartirlas antes de que se acumulen al final; corregir las estimaciones con lo medido. Su favorita.
2. **Planificación jerárquica**: equilibrar primero dentro de cada ordenador y después entre ordenadores, evitando transferencias innecesarias (un estudio midió un 11–21,4 % de mejora).
3. **Especulación consciente del Scheduler** (Hopper, Microsoft Research): lanzar una segunda ejecución solo si compensa, contando lo que consume y a quién perjudica.
4. **Colas dedicadas y compartidas** (Illinois Institute of Technology): una cola local para tareas cuyos datos conviene no mover y otra compartida para las que pueden migrar.

Advertencia de la propia propuesta: que funcionaran en esos estudios no demuestra que aceleren las compilaciones de Fusion; hay que probarlas con trabajos reales.

**Lo que ya existe** (comprobado en el código):

| Técnica | En Fusion |
|---|---|
| 1. High-Cost Probing | **Existe:** las colas van de la más cara a la más barata, el coste de cada unidad se aprende de lo medido, y desde el segundo build las unidades caras empiezan nada más arrancar (test `expensive_units_start_ahead_in_the_next_build`). Lo único que no se arregla es una unidad cara en el primer build que `make` pide al final; la compilación adelantada por historial y `watch` lo reducen. |
| 2. Jerárquica | **Existe de hecho:** el Master reparte entre equipos y cada Worker reparte entre sus huecos con su propia cola; el equipo que lanza el build compila su parte sin transferencia. |
| 3. Especulación consciente | **Existe:** una copia solo se lanza en un hueco libre sin nada esperando, y solo si puede empezar ya ("it would have to wait: not worth it"); no quita sitio a ninguna unidad. Gana la primera y la otra se cancela. |
| 4. Colas dedicadas y compartidas | **En parte:** cada unidad decide entre compilarse en su equipo o enviarse según el coste medido de transferencia; las unidades no dependen de datos de otros nodos. |

**Valoración.** Las cuatro ya están, en la forma que tiene sentido para compilar. No añaden piezas nuevas.

## 8. Capacidad de cálculo elástica (08-12-2026)

**La idea.** Inspirada en la computación maleable de supercomputación: un trabajo no se queda siempre con los mismos recursos, crece o se reduce según lo que haya.

- Nivel básico: si el X280 se ocupa, baja de 4 huecos a 1 y Fusion manda lo pendiente a los demás; cuando se libera, vuelve a 4.
- Nivel ambicioso, para trabajos diseñados para ello: un mismo trabajo empieza con dos Workers, suma un tercero cuando hay capacidad, se reduce cuando un equipo hace falta y reorganiza lo pendiente sin reiniciar. Exige que el trabajo admita cambiar de paralelismo, sincronizarse y redistribuir su estado, y decidir cuándo reconfigurar compensa.
- Propuesta: línea de investigación a largo plazo, no implementarla todavía.

**Lo que ya existe** (comprobado en el código):

- **Un build ya es elástico hacia abajo:** un Worker que se desconecta, se drena o se pausa sale a mitad del build y sus unidades pendientes van a otros (probado en la 5c: 0 unidades a un Worker drenado o pausado). Uno que falla varias unidades seguidas queda fuera un rato y lo suyo busca otro nodo. Un Worker nuevo se calibra y entra en el reparto; no he comprobado si entra a mitad de un build o en el siguiente.
- **Lo que falta del nivel básico:** cambiar los huecos sin desconectarse. Hoy se anuncian solo al conectar; es el mismo campo del latido que necesita el presupuesto adaptativo (idea 1).
- **Trabajos (`fusion job`):** cada uno corre entero en un Worker; no hay trabajos que se repartan.

**Valoración.**

- El nivel básico es el presupuesto adaptativo: no añade una pieza nueva.
- Para el nivel ambicioso hay un camino más sencillo que redistribuir estado: **partir el trabajo en muchos más trozos que Workers** y que cada hueco libre tome el siguiente (como ya hacen las unidades de compilación). Así un Worker que llega empieza a tomar trozos y uno que se va deja los suyos para otros, sin reconfigurar nada. Encaja con los tipos de trabajo que se dividen y se combinan de la computación colaborativa (4.7); el estado compartido entre etapas solo haría falta para trabajos por etapas (6.4).

## 9. Prefetching predictivo de trabajo y datos (08-12-2026)

**La idea.** Inspirada en Tripod, WOW (2025) y StarPU: anticipar qué datos necesitará la próxima tarea y prepararlos o transferirlos mientras se ejecuta la anterior, en vez de terminar, pedir y esperar.

- Aprender del historial (sin inteligencia artificial, con estadísticas): qué dependencias usa cada unidad, qué ficheros se repiten, cuánto tarda cada transferencia, qué Worker tiene ya los datos y cuándo compensa adelantarse.
- Empezar con dependencias conocidas y transferencias pequeñas; nada de precargar ficheros enormes con predicciones poco fiables.
- Objetivo: solapar trabajo y comunicación para reducir tiempos muertos ("Predictive Resource & Data Preparation").

**Lo que ya existe** (comprobado en el código):

- **Solapar transferencia y cálculo:** el Worker no espera a terminar una unidad para recibir la siguiente. La ventana de envío (AIMD) mantiene varias unidades en camino y, con árboles de ficheros, el build lanza más unidades a la vez que huecos hay, así que la siguiente ya está llegando mientras se compila la actual.
- **No volver a enviar lo que el Worker ya tiene:** cada árbol de ficheros viaja contra una referencia que crece con lo ya enviado (Fase 4g); las cabeceras que se repiten no vuelven a viajar. El compilador se envía una vez y el Worker lo guarda.
- **Adelantarse con el historial:** desde el segundo build se conocen las unidades, sus costes y sus ficheros; se colocan al principio, y la compilación adelantada y `fusion watch` compilan antes de que el build las pida. Eso va más allá de preparar los datos: el resultado ya está hecho.
- Las unidades de C/C++ no dependen unas de otras: no hay ficheros intermedios entre unidades que copiar por adelantado (lo que estudia WOW).

**Valoración.** Ya está, en la forma que sirve para compilar. Lo que queda es para trabajos que lean datos grandes (Fase 7, transferencia de datos de trabajos): ahí sí tendría sentido enviar la entrada del siguiente trabajo mientras corre el actual, empezando, como dice la propuesta, por lo que se conoce seguro.

## 10. Scheduler que aprende de su experiencia (08-12-2026)

**La idea.** Que Fusion no reparta siempre con las mismas reglas, sino que aprenda de sus ejecuciones (inspirada en la planificación adaptativa y el equilibrado proactivo):

- Registrar en cada build qué Worker recibió cada unidad, cuánto tardó, cuánto esperó, cuántos datos transfirió, si tenía las dependencias en caché y si estaba limitado por CPU, memoria o temperatura.
- Aprender estimaciones, no reglas escritas a mano (por ejemplo, unidades pequeñas al X280, grandes al ASUS, ligeras y poco urgentes al T410).
- **Experimentación controlada:** probar dos estrategias, comparar, quedarse con la ganadora si la mejora es constante (bandidos multibrazo).
- ADWS (Almost Deterministic Work Stealing): reparto predecible para conservar la localidad, con algo de flexibilidad para equilibrar; aprender cuándo dejar una tarea cerca de sus datos y cuándo moverla.
- Estadísticas y modelos sencillos, todo en local; nunca aprender de resultados incorrectos ni de medidas contaminadas por cargas externas.

**Lo que ya existe** (comprobado en el código, `fusion-scheduler`):

- **Aprende de cada unidad terminada:** la velocidad de cada nodo (media móvil, peso 0,3), el coste de cada unidad por su clave ("un fichero cinco veces mayor puede tardar 190 veces más"), el coste por byte de cada proyecto para las unidades nuevas, y el tiempo de transferencia de cada enlace, separado en latencia y tiempo por byte con mínimos cuadrados.
- **Lo recuerda entre reinicios** del Master, por proyecto y compilador.
- **Protege contra medidas contaminadas:** cada medida cuenta como mucho el doble o la mitad de lo esperado, y una unidad mal estimada apenas mueve la media. Un nodo cuyo dueño empieza a usarlo se vuelve más lento en la cuenta él solo, y recibe menos.
- **Explora como un bandido:** un nodo con pocas medidas se juzga como si pudiera ser más rápido de lo que se cree (2×, luego 1,5×, 1,33×…), para que una calibración mala no lo deje parado para siempre. Es la estrategia "optimismo ante la incertidumbre".
- Un nodo que falla varias unidades seguidas queda fuera un rato.

**Valoración.**

- Aprender estimaciones por nodo y por unidad ya está; es el corazón del Scheduler desde la Fase 4c.
- Lo que el modelo no capta: es multiplicativo (coste × velocidad del nodo + transferencia), así que no puede aprender "las pequeñas van mejor en el X280" si eso se debe a otra cosa que la latencia. Habría que ver primero si los datos lo muestran.
- **Lo realmente nuevo y útil: experimentar entre estrategias.** Ya tenemos una pregunta abierta que encaja justo: si enviar unidades como árboles de ficheros compensa depende del proyecto (Git sí, AWS-LC no). Un bandido por proyecto (árboles o no, quedarse con lo que da builds más cortos) lo resolvería sin una regla a mano. Lo mismo valdría para otras opciones que hoy decidimos con pruebas A/B manuales.

## 11. Recuperación con redundancia adaptativa (08-12-2026)

**La idea.** Que Fusion resista fallos sin desperdiciar trabajo (inspirada en *Coded Distributed Computing* y *Safe Speculative Replication*):

- Identificar unidades críticas o lentas, guardar puntos de recuperación si el tipo lo permite, detectar Workers que no responden, reasignar lo pendiente y no aceptar resultados duplicados o incompatibles.
- **Redundancia adaptativa:** replicar solo lo que justifica el coste por su retraso esperado o su riesgo de fallo; nunca lo ya terminado. Las réplicas necesitan control de prioridad para no saturar.
- **Reliability-Aware Scheduler:** riesgo asumible por tarea, detección de Workers inestables, más protección a lo importante, terminar el trabajo completo.
- Empezar por desconexiones, reasignación e idempotencia; la codificación matemática, probablemente innecesaria para compilar.

**Lo que ya existe** (comprobado en el código):

| Pieza | En Fusion |
|---|---|
| Detectar Workers caídos | Latido cada 5 s y cierre de sesión; un Worker desconectado, drenado o pausado deja de recibir y sus unidades pendientes van a otros. |
| Reasignar | Una unidad que falla en un nodo se reintenta en otro; un trabajo con `--retry-on disconnect` (por defecto) vuelve a la cola y se elige Worker otra vez. Un trabajo sigue corriendo 120 s si se corta la conexión y se recupera al volver. |
| Workers inestables | Un nodo que falla 3 unidades seguidas queda fuera 60 s. |
| Redundancia adaptativa | **Existe para el final del build:** con un hueco libre y nada esperando, la unidad que acabará última recibe una copia si la copia acabaría antes por un margen; como mucho una copia por unidad, solo en huecos libres (no quita sitio a nada). Gana la primera, la otra se cancela. |
| Resultados duplicados o incompatibles | Solo se acepta un resultado por unidad; la caché solo da un objeto si coincide su huella exacta. |
| Idempotencia | Los tipos de trabajo `"idempotent": false` nunca se reintentan solos (5b). |

**Valoración.**

- Casi todo lo que propone empezar ya está: detección, reasignación, idempotencia y redundancia solo donde compensa.
- **Lo nuevo:** hoy la copia se decide por retraso esperado, no por **riesgo**. Un Worker que se desconecta a menudo (Wi-Fi mala) podría tener copias antes que uno estable, con su historial de cortes. Pequeño, en la misma decisión de copias; hace falta primero medir con qué frecuencia se pierden unidades por cortes.
- La codificación matemática no sirve para compilar (no son operaciones lineales). Los puntos de recuperación son los de la idea 6, para trabajos largos.

## 12. Cálculo consciente de la energía (08-12-2026)

**La idea.** Decidir cuándo compensa gastar electricidad y cuándo esperar (inspirada en la planificación energética de centros de datos y en PCAPS, SIGCOMM 2025, que combina el orden de las tareas con la intensidad de carbono de la electricidad):

- Tener en cuenta no solo lo que tarda cada equipo sino lo que consume: aprovechar el ASUS enchufado, reducir el trabajo auxiliar del X280 con batería baja, ofrecer tareas al T410 si está libre y enchufado.
- **Objetivos configurables:** *Performance* (acabar cuanto antes), *Balanced* y *Efficiency* (gastar menos). Un trabajo urgente prioriza tiempo; uno que no lo es, eficiencia.
- **Presupuesto energético orientativo por trabajo**, sabiendo que medir la energía de un proceso depende del hardware y del sistema.
- Rendimiento por vatio en vez de solo velocidad. Línea de investigación futura, sobre todo para portátiles y redes domésticas.

**Lo que ya existe** (comprobado en el código):

- `fusion watch` y la compilación adelantada se paran con batería (leen `/sys/class/power_supply`; si no se sabe, cuenta como enchufado).
- El Scheduler sabe que un portátil con batería tarda en acelerar y corrige una calibración tomada en mal momento; un Worker que va más lento con batería recibe menos solo por eso.
- Los perfiles de la Fase 6 ("modo juego", "máximo rendimiento") y la pausa de la 5c son el sitio natural para "no uses este equipo con batería".
- No se mide la energía. En el ASUS el contador del procesador (RAPL, `/sys/class/powercap`) se puede leer sin ser root; en muchas distribuciones solo lo lee root desde 2020, y los equipos sin él solo dan el consumo total de la batería al descargarse.

**Valoración.**

- Lo práctico y barato: que el Worker anuncie si está con batería (y cuánta) y que con batería baja deje de aceptar unidades, como ya hace `watch`. Encaja con el presupuesto adaptativo de la idea 1 y con los perfiles de la Fase 6.
- Los objetivos *Performance/Balanced/Efficiency* tienen sentido como perfiles, pero en la práctica el que consume menos casi siempre es el que acaba antes (la máquina vuelve antes al reposo). Solo cambia la decisión con portátiles con batería, que ya cubre el punto anterior.
- Presupuesto energético por trabajo y rendimiento por vatio: necesitan medir energía, que no está disponible igual en todas las distribuciones. Más adelante, y solo como dato orientativo.
- La intensidad de carbono de la red eléctrica necesita un servicio externo: choca con el principio de no depender de la nube.

## 13. Transporte de datos adaptativo (08-12-2026)

**La idea.** No enviar siempre igual: mirar la conexión y el contenido para decidir cómo mandar cada cosa.

1. **Compresión adaptativa:** zstd con el nivel ajustado a la red y la CPU libre.
2. **Por bloques:** partir lo grande en trozos y verificar cada uno.
3. **Deduplicación:** no enviar trozos que el destino ya tiene.
4. **Prioridad:** enviar primero lo que el Worker necesita para empezar.
5. **Empezar antes de recibirlo todo:** con 500 MB que llegar, verificar los primeros bloques y empezar con lo que ya está completo mientras llega el resto; solapar comunicación y cálculo.

**Lo que ya existe** (comprobado en el código):

| Técnica | En Fusion |
|---|---|
| 1. Compresión | zstd en todas las unidades, a nivel fijo 1 con búsqueda de coincidencias lejanas: medido en Git, encuentra la referencia casi tan bien como el nivel 3 en un tercio menos de tiempo (128 KB frente a 116 KB, de 2,8 MB). El Worker además decide si compensa enviar o compilar en local según la velocidad medida del enlace. |
| 2. Por bloques | El compilador viaja en trozos (`stream ToolchainChunk`) y se comprueba su SHA-256 al terminar, no trozo a trozo; se envía una vez y el Worker lo guarda. Las unidades son pequeñas (KB) y van enteras. |
| 3. Deduplicación | **Existe:** cada unidad se comprime contra una anterior que el Worker ya tiene, y los árboles de ficheros contra una referencia que crece con lo ya enviado (de 173 KB a 3,6–5 KB por unidad). Si el Worker no tiene la referencia, lo dice y se reenvía entera. |
| 4. Prioridad y 5. Solapar | Entre unidades, **existe** (idea 9): varias unidades en camino mientras se compila la actual. Dentro de una unidad no hace falta: ocupa KB y no se puede compilar media. |

**Valoración.**

- Para compilar, las cinco ya están o no aplican: las unidades pesan kilobytes y lo que cuesta es la latencia por unidad, no el volumen.
- El nivel de compresión adaptativo no compensa: con nivel 1 el coste de comprimir es pequeño frente a la latencia, y subir de nivel apenas ganaba en las medidas.
- Donde sí tendrían sentido los bloques verificados uno a uno, la deduplicación de trozos y empezar antes de recibirlo todo: en trabajos con entradas grandes (Fase 7, transferencia de datos de trabajos), junto con lo de la idea 9.

## 14. Admisión y expulsión inteligente en la caché (08-12-2026)

**La idea.** Traer técnicas de investigación en cachés:

- **TinyLFU** (Technion y Universidad de Tel Aviv): no guardar todo lo nuevo. Un registro compacto y aproximado de frecuencias decide si un elemento nuevo merece entrar comparándolo con el que tendría que expulsar. **W-TinyLFU** añade una pequeña zona para lo reciente. Así una compilación excepcional no echa de la caché lo que se reutiliza siempre.
- **SIEVE** (NSDI 2024, Carnegie Mellon): política de expulsión sencilla, evaluada con 1.559 trazas.
- Propuesta: no implantar sin medir; comparar A (actual), B (TinyLFU), C (W-TinyLFU) y D (SIEVE) en aciertos, recompilaciones evitadas, tiempo, CPU y coste de gestión.

**Lo que ya existe** (comprobado en el código):

- Caché local de 5 GiB por defecto (`FUSION_CACHE_SIZE`) y caché compartida del Master de 2 GiB.
- Todo lo compilado entra. Cada acierto marca la entrada como usada; al acabar un build, si la caché pasa del máximo, se borran las menos usadas recientemente hasta quedar en el 90 % (LRU).
- Se conoce el coste de cada unidad (segundos de compilación, por proyecto) y su tamaño, pero la expulsión no los usa.

**Valoración.**

- El riesgo es real: compilar una vez un proyecto enorme (por ejemplo AWS-LC) puede echar todo Git de la caché.
- Pero en una caché de compilación rechazar la entrada tiene una pega que no tiene en una caché web: el siguiente `make clean` o cambio de rama vuelve a fallar justo en eso. Con TinyLFU, la primera repetición de un build nunca acertaría.
- Para Fusion tiene más sentido una política que tenga en cuenta **el coste** (las de la familia *GreedyDual-Size*: guardar antes lo que tarda mucho en compilarse y ocupa poco), porque ese dato ya lo tenemos y una caché web no.
- **Cómo medirlo sin tocar nada:** registrar los accesos a la caché (clave, tamaño, coste, acierto o fallo) durante unas semanas de uso real y reproducirlos sin conexión contra LRU, SIEVE, W-TinyLFU y una política por coste. Así se decide con datos de Fusion, como pide la propuesta. Con una caché de 5 GiB que pocas veces se llena, puede que la respuesta sea que no compensa.

## 15. Agrupar tareas según sus dependencias (08-12-2026)

**La idea.** De WSCOM (*Online Task Scheduling with Communication*, Jean-Noël Quintin y Frédéric Wagner, entorno INRIA), estudiado sobre grafos de Makefiles: si unas tareas dependen de otras e intercambian datos, no repartirlas sin más entre los procesadores libres, sino agrupar las que se comunican mucho para transferir menos. En simulación, rendimiento parecido a los algoritmos clásicos con hasta diez veces menos ancho de banda en algunos casos (sin garantía para Fusion).

Prueba propuesta: registrar qué unidades producen datos que usan otras, medir ese volumen, buscar grupos que se comunican mucho, comparar el reparto normal con uno por afinidad de dependencias, en tiempo y bytes. Advertencia de la propia propuesta: primero ver cuánto sabe Fusion de las dependencias entre unidades.

**Lo que sabe Fusion** (comprobado en el código):

- Una unidad es una llamada `cc -c`: entra un fichero fuente con sus cabeceras y sale un `.o`. El `.o` vuelve siempre al equipo que lanzó el build.
- Las unidades **no se pasan datos entre sí**. Lo que depende de varias (el enlazado, el código generado, las bibliotecas) lo ejecuta `make` en el equipo del build, no se reparte.
- Fusion no ve el grafo del Makefile, pero sí sabe qué ficheros usa cada unidad: el historial por proyecto guarda la lista (`history.rs`), sacada de las marcas de línea del preprocesado.

**Valoración.**

- Tal cual, no aplica: en el grafo que Fusion reparte no hay aristas con datos entre unidades remotas, así que no hay comunicación que ahorrar agrupando.
- **Lo que sí tiene una versión en Fusion:** agrupar por **cabeceras compartidas**. Con árboles de ficheros (4g), cada Worker guarda una referencia con lo que ya ha recibido; mandar al mismo Worker las unidades que usan las mismas cabeceras haría que casi todo viaje ya en la referencia. Pero hoy cada unidad ya ocupa 3,6–5 KB, así que el margen es pequeño y competiría con repartir por tiempo de fin. Solo merecería la pena con enlaces muy lentos; con los datos de Fusion (bytes por unidad y Worker) se puede ver si es así.
- WSCOM tendría pleno sentido si un día se repartiera también el enlazado o el código generado, o para la computación colaborativa con etapas que se pasan datos (ideas 6.4 y 8).

## 16. Propagar solo los cambios (08-12-2026)

**La idea.** De la computación autoajustable (*Self-Adjusting Computation*, Acar, Blelloch y otros; Carnegie Mellon y Toyota Technological Institute): guardar las dependencias entre operaciones y, cuando cambian los datos, repetir solo lo afectado.

- Al cambiar un fichero: ver qué unidades dependen de él, conservar el resto, invalidar solo lo afectado y repartir solo eso.
- **Corte temprano** (*early cutoff*): si algo se rehace y sale idéntico, lo que depende de ello sigue valiendo y el cambio no se propaga.
- Precaución de la propuesta: distinguirlo de la caché, y aprovechar lo que ya hacen Cargo y rustc sin sustituirlo.

**Lo que ya existe** (comprobado en el código):

| Pieza | En Fusion |
|---|---|
| Rehacer solo lo afectado | `make` ya lo hace por fechas; Fusion encima reparte solo lo que `make` pide. `fusion watch` va más allá: con la lista de ficheros de cada unidad del historial, al guardar un fichero calcula las unidades afectadas (`affected` en `watch.rs`) y las compila antes de que lances el build; si lo vuelves a editar mientras compila, aborta esa unidad. |
| Corte temprano por unidad | **Existe:** la clave de la caché es el contenido. En modo directo, si ningún fichero de la unidad cambió (dispositivo, inodo, tamaño y fechas), el resultado se conoce sin preprocesar. Si alguno cambió pero el código preprocesado sale idéntico (por ejemplo, un cambio dentro de un `#if` que no se usa), la caché acierta y la unidad no se compila. |
| Corte temprano después de la unidad | No: aunque el `.o` salga idéntico, se escribe y `make` vuelve a enlazar. Es el modelo de `make` (fechas, no contenido); Fusion no puede cambiarlo sin dejar de ser transparente para `make`. |
| Cargo y rustc | Fusion no reparte Rust; solo C y C++ a través de `make`, CMake y similares. |

**Valoración.**

- Es la idea de la Fase 4 (caché por contenido, modo directo, `watch`): ya existe al nivel de unidad, que es donde Fusion actúa.
- Lo que falta (no reenlazar si ningún `.o` cambió de contenido) depende del sistema de build, no de Fusion. Ninja con `restat` o sistemas como Bazel ya lo hacen; con `make` no se puede sin engañarle con fechas, y eso pondría en riesgo la corrección.

## 17. Empaquetar teniendo en cuenta varios recursos (08-12-2026)

**La idea.** De GRAPHENE (*Packing and Dependency-Aware Scheduling for Data-Parallel Clusters*, Microsoft, OSDI 2016): tener recursos libres no es tener los adecuados. Con el ASUS a 2 núcleos y 2 GB libres, el X280 a 1 y 4 GB y el T410 a 2 y 1 GB, un trabajo de 2 núcleos y 3 GB no cabe en ninguno, y los trabajos pequeños pueden empeorarlo.

- Combinar dependencias, empaquetado en varios recursos a la vez y planificación de conjunto.
- Puntuar cada asignación por CPU, RAM, tiempo estimado, dependencias, transferencia y **lo que quedaría inutilizado** después: elegir el Worker que deja al conjunto mejor, no el más rápido.
- **Reserva inteligente:** no llenar de trabajos pequeños la RAM de un Worker si va a llegar uno grande y prioritario.

**Lo que ya existe** (comprobado en el código):

- Esto es para **trabajos** (`fusion job`), que piden CPU y memoria. Las unidades de compilación no piden memoria: cada Worker anuncia sus huecos y el reparto por tiempo de fin (ideas 3 y 6) se encarga.
- La elección de Worker de la 5a (`assign.rs`) ya mira dos recursos a la vez: un trabajo solo va donde le caben **a la vez** su CPU y su memoria dentro del presupuesto; si no cabe en ninguno, espera y `fusion job show` dice por qué en cada uno.
- Entre los que caben, elige el de **más CPU libre** (y después más memoria): reparte la carga, que es lo contrario de empaquetar. Es justo lo que puede fragmentar.
- La reserva está anotada como atajo en el código (`jobs.rs`): un trabajo de prioridad alta que espera no reserva el Worker, así que los pequeños que caben pueden mantenerlo ocupado; "añadir una reserva si eso deja a alguien sin turno".

**Valoración.**

- Encaja de lleno en la Fase 5, y la reserva ya estaba identificada como límite conocido: la idea le da la forma.
- El cambio sería pequeño en `assign.rs`: puntuar por lo que queda libre después (por ejemplo, preferir el Worker donde el trabajo encaja más justo en el recurso más escaso) en vez de por CPU libre. Se prueba con los nodos simulados que ya tiene `assign.rs`, con casos como el del ejemplo.
- Pero con 2–3 Workers y pocos trabajos a la vez la fragmentación será rara; antes de cambiar, conviene un test que la provoque y ver si el reparto actual deja esperando algo que el empaquetado colocaría.
- La reserva va con la expropiación de la 5d (P2): las dos responden a qué hacer cuando un trabajo prioritario no cabe.

## 18. Coplanificación de tareas que colaboran (08-12-2026)

**La idea.** Recuperar técnicas de redes de estaciones de trabajo:

- **Coplanificación** (*Scheduling Techniques for Concurrent Systems*, John Ousterhout, UC Berkeley, 1982): procesos que se comunican a menudo no deben planificarse por separado, o unos esperan mientras otros gastan recursos sin avanzar. Detectar grupos que colaboran, ver cuándo intercambian resultados, coordinar su ejecución, no producir datos antes de que se puedan usar y ajustarse a la latencia de la red.
- **Paired Gang Scheduling** (Yair Wiseman y Dror Feitelson, 2003): emparejar procesos intensivos en CPU con otros que esperan comunicaciones o disco, para aprovechar mejor los procesadores.
- Lo importante no es solo dónde ejecutar sino cuándo, unas tareas respecto a otras. Empezar detectando grupos dependientes y sus esperas; no sincronizar todos los Workers.

**Lo que ya existe** (comprobado en el código):

- Las unidades de compilación no se comunican entre sí (idea 15): cada una recibe sus ficheros, compila y devuelve su `.o`. No hay grupos que coordinar ni esperas entre unidades.
- El emparejamiento de CPU con esperas ya se da dentro del Worker: mientras unas unidades compilan (CPU), otras están llegando o volviendo por la red, porque la ventana de envío mantiene varias en camino y, con árboles de ficheros, el build lanza más unidades que huecos (ideas 9 y 13).
- Los trabajos (`fusion job`) son independientes; no hay trabajos que hablen entre sí.

**Valoración.**

- Para compilar no aplica: no hay procesos que colaboren.
- Tendría sentido en la computación colaborativa si llega a haber etapas que intercambian datos mientras corren (idea 6.4): ahí lanzar juntos los trozos de una etapa evita que unos esperen a otros que aún no han empezado. Con el diseño de muchos trozos independientes (idea 8) tampoco haría falta.

## 19. Ejecución oportunista: usar los equipos libres y devolverlos (08-12-2026)

**La idea.** Del proyecto Sprite (*Transparent Process Migration: Design Alternatives and the Sprite Implementation*, Fred Douglis y John Ousterhout, UC Berkeley, 1990–1991), que funcionó años en un sistema real: detectar estaciones libres, mandarles trabajo, detectar cuándo vuelve su dueño, sacar el trabajo ajeno y seguirlo en otra máquina. Más de 20 usuarios, ~31 % del cálculo del sistema migrado, compilaciones paralelas de 3 a 6 veces más rápidas en su hardware de entonces.

Para Fusion: cuando el dueño del X280 empieza a usarlo, dejar de mandarle unidades, dejar terminar lo corto si no molesta, cancelar o reprogramar lo interrumpible y devolverle los recursos al momento. Dos clases de trabajo: **normal** y **oportunista** (se puede parar o aplazar). Sin migrar procesos en marcha: revocar lo pendiente o lo que se puede reiniciar.

**Lo que ya existe** (comprobado en el código; casi todo es la 5c de hoy):

| Pieza | En Fusion |
|---|---|
| No mandarle más | `fusion worker pause` y `fusion nodes drain`: el Master deja de enviarle trabajos y unidades en menos de un segundo (probado: 0 unidades a un Worker pausado o drenado). |
| Devolver los recursos al momento | Al pausar, las unidades de compilación del Worker se paran y se compilan en otro nodo; los trabajos se congelan (`cgroup.freeze`), no se matan, y su timeout no corre. Siempre, `CPUWeight=20`: el dueño tiene preferencia en la CPU sin que nadie haga nada. |
| Dejar terminar lo corto | `drain`: lo que tiene termina, no recibe más. |
| Reprogramar lo interrumpible | Una unidad parada se repite en otro nodo (compilar es repetible). Un trabajo con `--retry-on` vuelve a la cola si se interrumpe; los no repetibles (`"idempotent": false`) nunca se repiten solos. |
| Detectar que vuelve el dueño | **No existe:** la pausa la pone el dueño a mano. |

**Valoración.**

- La filosofía es la de Fusion desde el principio, y la 5c la dejó casi completa.
- **Lo que falta y es concreto: detectar solo que el dueño vuelve.** En Linux, `systemd-logind` sabe si la sesión gráfica está inactiva (`IdleHint`, la misma señal que usa el salvapantallas) y lo enseña sin privilegios. El Worker podría pausarse solo al volver el dueño y reanudarse tras unos minutos de inactividad; es una regla de los perfiles de la Fase 6 ("modo juego"), junto con la batería (idea 12) y la presión del sistema (idea 1). Sin sesión gráfica o sin logind, no se sabe y no se hace nada.
- **Las dos clases de trabajo** tienen una forma sencilla: que un trabajo repetible pueda pedir "si el dueño vuelve, cancélame y llévame a otro Worker" en lugar de congelarse. Hoy congelar es lo seguro para todos; la clase oportunista solo merece la pena si hay trabajos largos que suelen pillar al dueño volviendo.

## 20. Guardar el progreso y seguir en otro equipo (08-12-2026)

**La idea.** De Condor (*A Hunter of Idle Workstations*, Universidad de Wisconsin–Madison, 1988; checkpointing fuera del kernel, 1992) y MPVM (migración de procesos paralelos entre máquinas distintas, 1995): cuando el dueño vuelve, guardar el estado del trabajo y continuarlo en otro equipo, en vez de perder lo hecho. Ejemplo: un trabajo lleva 40 minutos en el X280 y el dueño empieza a usarlo; se pide un punto de recuperación, se guarda, se liberan los recursos y se reanuda en otro nodo compatible.

Tres niveles: **A** guardar resultados de unidades terminadas (fácil); **B** guardar estados intermedios de tareas preparadas para ello (medio-difícil); **C** reanudar una ejecución cualquiera en otro Worker (muy difícil: memoria, arquitectura, ficheros abiertos). Empezar por tareas diseñadas para admitir puntos de recuperación.

**Lo que ya existe** (comprobado en el código):

- **Nivel A, existe:** cada unidad terminada queda en la caché (local y del Master) y no se vuelve a compilar; si un build se corta, el siguiente aprovecha todo lo hecho.
- **Conservar el progreso sin moverlo:** al pausar, un trabajo se congela con su memoria intacta y sigue donde estaba al reanudar (5c). Si se corta la red, sigue corriendo 120 s y se recupera al volver.
- **Niveles B y C, no existen:** un trabajo que se interrumpe y se reintenta empieza de cero.

**Valoración.**

- Es el checkpointing de la idea 6.3, ahora con su motivo concreto: la vuelta del dueño (idea 19).
- **Nivel B, la forma sencilla:** que un tipo de trabajo declare en `job-types.json` que guarda su progreso en un directorio. Al pedirle parar (una señal, como SIGTERM con un margen), el trabajo escribe su estado; Fusion conserva ese directorio y lo entrega al siguiente intento, en ese Worker o en otro. Fusion solo transporta el directorio; la corrección la pone el trabajo. Necesita mover datos entre Workers (Fase 7).
- **Nivel C (CRIU en Linux):** necesita privilegios, falla con conexiones de red y dispositivos abiertos, y entre arquitecturas distintas es imposible. No para Fusion.
- Solo compensa con trabajos largos (decenas de minutos); hoy no los hay, así que va con la computación colaborativa.

## 21. Reparto consciente de la Wi-Fi (08-12-2026)

**La idea.** Tratar la conexión de cada Worker como un recurso que cambia, no como "conectado o no" (de la investigación en redes inalámbricas malladas):

- **ETX** (*Expected Transmission Count*, De Couto, Aguayo, Bicket y Morris, MIT, MobiCom 2003): cuántas transmisiones hacen falta para que un paquete llegue, con las pérdidas en los dos sentidos; probado en una red real de 29 nodos.
- **Métrica Airtime** (IEEE 802.11s): cuánto tiempo de canal consume de verdad un envío (velocidad, errores, protocolo y acceso al canal). Un enlace de mucha velocidad nominal con muchas retransmisiones puede ser peor que uno lento y estable.
- **Detectar la degradación antes de que se note** con lo que da Linux (`cfg80211`: señal, velocidades, retransmisiones, fallos, tiempo de transmisión; no todos los controladores lo dan todo) y, si suben las retransmisiones y la latencia, reducir lo que envía mucho por la red.
- **Perfil de conexión por Worker** dentro de la telemetría y del Scheduler, no como subsistema. No creer que 400 Mbps negociados son 400 Mbps útiles.
- **Roaming:** al cambiar de punto de acceso un portátil puede pausarse, cambiar de BSSID o de IP; comprobar la conexión real con el Master en vez de suponer que la dirección guardada sigue valiendo.
- Experimentos: Wi-Fi estable frente a congestionada, señal fuerte frente a débil, envíos pequeños frente a grandes, cambio de punto de acceso y Wi-Fi frente a Ethernet.

**Lo que ya existe** (comprobado en el código):

- **El Master ya mide el coste real de cada enlace, no el nominal:** con cada unidad enviada, el tiempo total menos la espera y la compilación, ajustado por mínimos cuadrados en `latencia + bytes × segundos por byte`, dando más peso a lo reciente (`Link` en `fusion-scheduler`). Es lo que ETX y Airtime intentan estimar desde abajo, pero medido de punta a punta, con retransmisiones, congestión y protocolo ya incluidos. Ese coste entra en la elección de nodo de cada unidad.
- **Reacciona cuando la red empeora:** la ventana de envío del relé (AIMD) se encoge si las unidades tardan más en llegar, y el Worker compila en su equipo lo que tardaría más en llegar por la red que en compilarse.
- **Reconexión:** el Worker se reconecta solo, los trabajos siguen 120 s si se corta la red, y la medida del enlace se olvida al cerrarse la sesión, para no arrastrar una medida tomada en un corte.
- **Roaming, ya visto en la práctica:** el X280 saltaba entre dos redes con el mismo nombre y perdía al Master 20–60 s; se resolvió fijando el perfil Wi-Fi a un nodo de la malla y quitando el ahorro de energía del Wi-Fi (latencia de 200 ms a 4–40 ms). En el ROADMAP queda pendiente reproducir un salto de red a mitad de un build.

**Valoración.**

- ETX y Airtime son métricas para elegir **ruta** en una malla de muchos saltos. Fusion no elige ruta: entre el Master y un Worker hay un solo camino, y su coste real ya se mide en cada envío. Calcularlos desde las estadísticas del controlador añadiría una estimación de lo que ya se mide directamente.
- **Lo que sí aporta, como señal temprana:** las retransmisiones y la señal que da `cfg80211` cambian antes de que lleguen unidades lentas. Podrían adelantar la reacción unos segundos. Antes de usarlas hay que ver si predicen algo que la medida por unidad no vea ya (es justo el experimento "señal fuerte frente a débil" que propone), y que los controladores del X280 y del T410 las den sin privilegios.
- **Roaming:** es la parte más útil, por lo que ya pasó. Falta comprobar qué hace el Worker si al reconectar el Master ya no está en la dirección guardada (por ejemplo, otra IP tras cambiar de red).
- **Los experimentos que propone son los de la batería de pruebas con cable**, que se prepara esta semana: Wi-Fi frente a Ethernet, envíos pequeños frente a grandes y cambio de punto de acceso a mitad de un build. Se añaden ahí, con la señal y las retransmisiones registradas en cada prueba para ver si predicen algo.

## 22. Ocupación del canal Wi-Fi como aviso temprano (08-12-2026)

**La idea.** Respuesta a la valoración de la idea 21: no medir otra vez cuánto tarda un envío (Fusion ya lo mide), sino buscar en la propia radio algo que avise **antes** de que se note en los envíos. Candidata: cuánto tiempo está ocupado el canal (inspirada en IEEE 802.11k).

- Linux lo da por `nl80211`/`cfg80211` (`iw dev <interfaz> survey dump`): tiempo activo, ocupado, recibiendo y transmitiendo en el canal, y el ruido si el controlador lo da.
- Ocupación = Δ tiempo ocupado / Δ tiempo activo. Una señal excelente en un canal ocupado al 85 % puede rendir peor que una algo peor en uno al 12 %.
- El Scheduler podría evitar lanzar muchos envíos grandes a la vez con el canal ocupado. Ocupado no es siempre tráfico Wi-Fi (puede ser otra emisión de radio), y depende del controlador.
- Experimento en el X280 y el T410: muestras periódicas en reposo, con un envío grande, con varios a la vez, con la red congestionada y durante un build repartido; comprobar que se lee sin privilegios.
- Hipótesis a demostrar: la ocupación avisa de algo que las medidas de envío todavía no ven. No tocar el Scheduler hasta comprobarlo.

**Lo comprobado** (ASUS, 08-12-2026, tarjeta MediaTek MT7921, controlador `mt7921e`, canal de 5 GHz):

- `iw dev wlp3s0 survey dump` y `station dump` **se leen sin privilegios**.
- **Pero el tiempo ocupado sale siempre 0** (0 ms en 905 s de canal activo, con 947 ms recibiendo y 2.462 ms transmitiendo): este controlador no informa de la ocupación. En el ASUS la métrica clave no existe.
- Lo que sí da: señal (−72 dBm), velocidad negociada (144 Mbit/s), retransmisiones acumuladas (1.562) y envíos fallidos (0).

**Valoración.**

- Bien planteada: es complementaria a lo que Fusion mide, no una repetición.
- Que dependa del controlador no es un detalle: en el primer equipo probado, la ocupación no está. Antes de diseñar nada, hay que ver qué dan las tarjetas del X280 (Intel, seguramente `iwlwifi`) y del T410. Si solo una de las tres la da, no sirve como base del reparto.
- Las **retransmisiones** sí aparecen en el ASUS y son la otra señal temprana de la idea 21. Se pueden registrar en la misma prueba.
- **Plan:** añadir a la batería de pruebas con cable una muestra cada segundo de `survey dump` y `station dump` en cada equipo durante cada prueba, junto a las medidas de Fusion. Con eso se ve si la ocupación o las retransmisiones avisan antes que la medida por unidad, sin tocar el código de Fusion.

## Conclusión hasta ahora

De las veintidós ideas, casi todo lo propuesto ya existe en Fusion (reparto por tiempo de fin estimado, caras primero, copias de rezagadas, compilación adelantada, compresión diferencial, presupuesto, pausa y drenado). Lo que de verdad falta se reduce a:

1. **Recolocar las unidades que esperan en un Worker que se frena** (ideas 4.6, 5.1 y 6.1). Pequeño, en `fusion-scheduler`. Las unidades nuevas ya lo evitan, porque la velocidad aprendida del nodo baja sola (idea 10); falta mover las que ya esperaban. Antes, medir si pasa (X280 ocupado a mitad de un build).
2. **Presupuesto y pausa automáticos** con PSI, temperatura y frecuencia actual (ideas 1 y 2C; ya en el ROADMAP como "Presupuesto adaptativo", con la prueba A/B/C).
3. **Lotes de unidades** contra la latencia por unidad (idea 3.2); medir con cable antes.
4. **Requisito `--cpu-features`** para trabajos (idea 2A).
5. **Verificar de vez en cuando objetos de los Workers** comparando con una copia (idea 5).
6. Para la computación colaborativa: trabajos partidos en muchos más trozos que Workers, para que sean elásticos sin reconfigurar (idea 8); checkpointing como opción del tipo de trabajo, con un directorio de progreso que Fusion lleva al siguiente intento (ideas 6 y 20), y ejecución por etapas (idea 6).
7. **Elegir estrategia por proyecto con un bandido** (idea 10), empezando por árboles de ficheros sí o no.
8. **Copias según el riesgo de cada Worker**, no solo según el retraso (idea 11).
9. **Batería en el reparto:** el Worker anuncia si está con batería y, con poca, deja de aceptar unidades (idea 12; junto al presupuesto adaptativo).
10. **Política de caché con datos reales** (idea 14): registrar accesos y comparar sin conexión LRU, SIEVE, W-TinyLFU y una política por coste.
11. **Empaquetar trabajos y reservar para los prioritarios** (idea 17): puntuar por lo que queda libre y no por CPU libre; reserva junto con la expropiación de la 5d.
12. **Pausa automática cuando vuelve el dueño** (idea 19): `IdleHint` de logind; con la opción, para trabajos repetibles, de irse a otro Worker en vez de congelarse.
13. **Red en la batería de pruebas con cable** (idea 21): Wi-Fi frente a Ethernet, envíos pequeños y grandes, cambio de punto de acceso a mitad de un build, registrando cada segundo `survey dump` y `station dump` (ocupación del canal, señal, retransmisiones; idea 22) para ver si avisan antes que la medida por unidad; y comprobar la reconexión si el Master cambia de dirección.

Y un error encontrado por el camino: `-march=native` repartido entre CPUs distintas (idea 2).
