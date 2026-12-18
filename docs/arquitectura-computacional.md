# Arquitectura computacional: caché, núcleos y cálculo anticipado

*English: [en/computational-architecture.md](en/computational-architecture.md)*

Cómo encajan tres líneas de trabajo de Fusion, qué experimentos las deciden, qué riesgos tienen y en qué orden se harían.

**Estado:** en diseño e investigación; no hay nada implementado. El cálculo anticipado ya tenía diseño propio y su fase 0 está aprobada; este documento no lo sustituye, lo integra. Ninguna parte se da por terminada sin una prueba en los equipos reales.

| Marca | Significa |
| --- | --- |
| **[Hecho]** | Comprobado en el código de Fusion, medido en nuestros equipos o publicado |
| **[Hipótesis]** | Plausible, sin medir |
| **[Propuesta]** | Lo que se plantea construir, investigar o decidir |

| Componente | Documento | Papel |
| --- | --- | --- |
| **Caché computacional (FCC)** | [cache-computacional.md](cache-computacional.md) | Identificar, validar, guardar y reutilizar resultados de trabajos completos |
| **Cálculo anticipado (Predictive Compute)** | [computo-predictivo.md](computo-predictivo.md) | Producir resultados antes de que se pidan, con la CPU ociosa |
| **Gestor de núcleos (FCM)** | [gestor-de-nucleos.md](gestor-de-nucleos.md) | Aprovechar mejor los núcleos: hilos, partición, interceptación e investigación |

## 1. Principios

1. **Un solo almacén de resultados.** FCC. El cálculo anticipado lo llena; no tiene otro.
2. **Un solo planificador.** El del Master entre equipos y el Resource Manager del Worker dentro de cada equipo. FCM y el cálculo anticipado proponen; no planifican.
3. **Nunca un resultado incorrecto.** Solo se reutiliza un resultado confirmado con la misma clave. Una mala predicción o un mal adaptador pueden gastar trabajo, nunca entregar algo erróneo.
4. **Medir antes de construir.** Cada parte tiene un experimento que puede pararla.
5. **Hardware real.** Nada se da por terminado sin una prueba en el ASUS, el X280 o el T410.

## 2. Arquitectura conjunta

**[Propuesta]**

```mermaid
flowchart TB
  client["Cliente o adaptador<br/>fusion job submit · lotes · interceptor"]
  subgraph master [Master]
    key["Clave K (FCC)"]
    store["Almacén de resultados (FCC)<br/>results · executions · interests"]
    pc["Cálculo anticipado<br/>pistas, historial, presupuesto"]
    sched["Planificador de siempre<br/>assign · lotes · prioridades"]
    cost["Modelo de coste (FCM)"]
  end
  subgraph worker [Worker]
    rm["Resource Manager<br/>cgroups · reserva del dueño"]
    run["Sandbox<br/>(raíz cerrada si es cacheable)"]
    threads["Hilos (FCM A1)"]
  end
  files["Almacén de archivos<br/>por SHA-256 (ya existe)"]
  client --> key
  key -- "confirmado" --> client
  key -- "no existe" --> sched
  pc -- "trabajo especulativo" --> sched
  cost --> sched
  sched --> rm
  rm --> threads --> run
  run -- "salidas" --> files
  run -- "resultado" --> store
  store -. manifiesto .-> files
```

**Quién decide qué:**

| Decisión | Quién |
| --- | --- |
| La identidad de un cálculo y si un resultado se puede reutilizar | FCC (Master) |
| Qué calcular por adelantado | Cálculo anticipado (Master) |
| Dónde y cuándo se ejecuta cada trabajo | Planificador del Master |
| En cuántos trozos o hilos, y en qué sitio (línea, núcleos o Workers) | FCM propone; el planificador decide |
| Cuánta CPU y memoria se usa en un equipo | Resource Manager del Worker |

**Recorrido de una petición:**

1. El Master calcula K.
2. Si K está confirmado y es servible, el resultado se entrega al momento.
3. Si K está en marcha (también como especulativo), la petición se apunta como interesada y, si era especulativo, se promueve.
4. Si no existe, el planificador lo ejecuta. FCM propone cómo partirlo y con cuántos hilos.
5. El resultado entra en FCC como `sin confirmar`. Solo pasa a `confirmado` con una segunda ejecución igual.

## 3. Hechos de partida

| Hecho | Fuente |
| --- | --- |
| La caché compartida de la compilación usa una clave del Master y ya sirve objetos entre equipos | [shared_cache.rs](../crates/fusion-master/src/shared_cache.rs) |
| Los objetos del ASUS y del T410 tienen el mismo código máquina; las diferencias conocidas son una cadena de depuración y un objeto con GCC 16.2 | [resultados](resultados-compilacion.md) |
| El muestreo de la compilación comprueba 1 de cada 32 unidades; el aviso al Master solo está probado en local | [cc.rs](../crates/fusion-build/src/cc.rs), [ROADMAP](../ROADMAP.md) |
| El sandbox monta `/` en solo lectura: `/etc`, `/usr` y `/opt` son legibles y no tienen hash | [sandbox.rs](../crates/fusion-worker/src/sandbox.rs) |
| Render de 24 fotogramas: X280 solo, 606 s; X280 + T410, 354 s (1,71×) | Pruebas del 18-12-2026 |
| Un trabajo normal cuesta ≈ 1,35 s más que lanzarlo directamente (≈ 3 %) | Prueba de render en streaming |
| Calibración: T410 1,43 s, ASUS 0,44 s | Pruebas del 11-12-2026 |
| En el ASUS, un ámbito systemd con `CPUWeight=idle` en la raíz del gestor de usuario cede toda la CPU al dueño | [cálculo anticipado](computo-predictivo.md#6-cpu-memoria-y-promoción-en-el-worker) |
| Fase 5: un trabajo que no cabe en la memoria del Worker vuelve a la espera sin gastar intento | Prueba en el T410 del 19-12-2026 ([planificador](planificador.md)) |

## 4. Experimentos

Los experimentos E0–E8 del cálculo anticipado siguen como están ([sección 11](computo-predictivo.md#11-validación)). Estos son los nuevos, X1–X12.

### 4.1 Condiciones de medida

- 5 repeticiones como mínimo; se publican la mediana y la dispersión.
- Los mismos binarios en los tres equipos; se anota la versión de cada programa y del sistema.
- En el ASUS, Brave y los juegos cerrados.
- Se anotan la frecuencia y la temperatura de la CPU (el T410 llega a 86 °C).
- Los resultados se guardan con el guion que los produjo, para poder repetirlos.
- **Estado de los equipos:** los experimentos que necesitan instalar programas, permisos de administrador o cambios en la red se piden antes a su dueño. Ninguno toca los Master y Workers reales: se usan un Master y unos Workers de pruebas con datos aparte.

### 4.2 Separar sustitución de herramientas y paralelización real

Por cada aplicación del experimento X7 se miden siete variantes:

| Variante | Qué es | Qué aísla |
| --- | --- | --- |
| **V0** | Binario original con 1 hilo forzado | Línea base |
| **V1** | Mismo binario con sus hilos ajustados al presupuesto | Paralelismo que ya tenía y no se usaba |
| **V2** | Mismo binario, backend cambiado (FlexiBLAS o `LD_PRELOAD`), con 1 hilo | Mejora de implementación, sin paralelismo |
| **V3** | Como V2, con N hilos | V3/V2 = factor paralelo del backend |
| **V4** | Otra herramienta (pigz por gzip, `xz -T0` por `xz`) | Sustitución de herramienta |
| **V5** | El binario original de V0 partido por Fusion, en N núcleos y en Workers | Paralelización real de la aplicación sin modificarla |
| **V6** | V0 bajo Janus/DynamoRIO | Paralelización dinámica del binario (investigación) |

- Acelerón total = factor de implementación (V2/V0) × factor paralelo (V3/V2).
- Cada variante declara si su salida es **igual en bytes** a la de V0 o solo **equivalente**, y con qué comparador.
- Solo V1, V5 y V6 cuentan como paralelización de una aplicación existente. V2 y V4 se informan aparte.

### 4.3 Lista

| N.º | Experimento | Objetivo | Cómo se mide | Criterio | Equipos |
| --- | --- | --- | --- | --- | --- |
| **X1** | Repetición | ¿Se pide varias veces el mismo cálculo? | Sobre una **copia** de la base de datos real: trabajos con el mismo tipo, versión, argumentos y SHA-256 de entradas. Va dentro de la fase 0 del cálculo anticipado | Si casi nada se repite, FCC se aparca | ASUS (solo lectura de la copia) |
| **X2** | Determinismo | ¿Qué tipos dan la misma salida? | Mismo trabajo ×10 por equipo y entre equipos, variando hilos, afinidad y momento: xz, zstd, ffmpeg, gcc, un fotograma de Blender y un script Python. SHA-256 de cada salida | Lista de tipos que califican | Los tres |
| **X3** | Coste de la clave | ¿Cuándo compensa calcular K? | Tiempo de hash de entradas de 1 MB, 100 MB y 1 GB frente a la duración del trabajo | Tamaño mínimo de trabajo cacheable | T410 y ASUS |
| **X4** | Fugas y raíz cerrada | ¿Qué lee de verdad cada programa y funciona con raíz cerrada? | `strace -f` (archivos, hora, aleatoriedad) y ejecución con solo el paquete montado | Cuántos tipos cumplen la condición 2 de FCC | ASUS |
| **X5** | Equivalencia de entornos | ¿Dan lo mismo Pop!_OS, Mint y Manjaro? | Mismo tipo y entradas en los tres; comparar salidas | Si conviene el entorno portátil o la equivalencia medida | Los tres |
| **X6** | Perfil de Amdahl | ¿Cuánto se puede ganar como mucho? | Tiempo real frente a tiempo de usuario; `perf record` para ver la fracción dentro de libz, libblas o libm | Techo de V1–V3 por aplicación | ASUS y X280 |
| **X7** | Variantes V0–V6 | ¿De dónde sale cada acelerón? | Las variantes de la sección 4.2 en 3 o 4 aplicaciones (numpy en el entorno Python que ya existe, gzip, xz, ffmpeg) | Si V1, V2 y V5 dan menos de 1,3× en aplicaciones reales, FCM se queda en A1 y A2 | Los tres |
| **X8** | Sobresuscripción | ¿Cuánto cuesta no dimensionar los hilos? | Aplicación OpenMP en un trabajo con `--cpus 2`: hilos = `nproc` frente a hilos = cuota | Valor de A1 | ASUS y T410 |
| **X9** | Granularidad | ¿Dónde está el cruce entre ejecutar en línea, en núcleos y en Workers? | Trabajo sintético con unidades de 10 ms a 60 s y datos variables, en los tres sitios | Umbrales del modelo de coste | Los tres |
| **X10** | Capas de caché | ¿Hace falta una caché caliente? | Búsqueda y lectura de resultados con la caché del kernel fría y caliente. Vaciarla necesita permisos de administrador: se pide al dueño | Si la búsqueda o la transferencia no dominan, no se construye | ASUS |
| **X11** | Coste del quórum | ¿Compensa confirmar? | Con los datos de X1: aciertos por entrada frente a la ejecución extra. Una entrada se paga con 1 acierto y da beneficio con 2 o más | Cuota de FCC y si vale la pena | — (cálculo) |
| **X12** | Paralelización dinámica de binarios | ¿Qué consigue hoy Janus en nuestros equipos? | Compilar Janus sobre DynamoRIO en el ASUS; un bucle C simple y después una herramienta real; acelerón y salida | Revisión a las 2 semanas: seguir, cambiar de técnica o ampliar el plazo. Se publica también el resultado negativo | ASUS |

## 5. Riesgos técnicos

| Riesgo | Impacto | Mitigación | Estado |
| --- | --- | --- | --- |
| Entrada oculta que no está en la clave | Resultado incorrecto servido | Raíz cerrada, calificación y quórum | **[Propuesta]** |
| Fallo determinista común a dos ejecuciones | El quórum lo da por bueno | Oráculo por tipo y auditoría | **[Propuesta]**; límite reconocido |
| Muestreo confundido con garantía | Resultados sin comprobar | FCC no usa muestreo para servir | **[Propuesta]** |
| Comparador semántico con fallos | Resultado malo aceptado | Igualdad binaria por defecto; comparador versionado y en la clave | **[Propuesta]** |
| Poca repetición del trabajo | FCC no aporta | X1 antes de construir | Pendiente |
| Raíz cerrada demasiado estricta | Casi nada es cacheable | X4 lo mide | Pendiente |
| Dos planificadores compitiendo | CPU y memoria de más, dueño perjudicado | Una autoridad por nivel; sub-cgroups dentro del trabajo | **[Propuesta]** |
| Hilos de más dentro de una cuota | Ralentización grave (≈ 90× en el caso de XGBoost) | A1 desde los límites efectivos | **[Propuesta]** |
| Variantes paralelas que cambian los bytes | Claves distintas o comparaciones falsas | Hilos dentro de la receta; comparador declarado | **[Propuesta]** |
| Granularidad equivocada | Más lento con Fusion que sin él | Modelo de coste medido e histéresis | **[Propuesta]** |
| Las técnicas de nivel C no funcionan en programas reales | Tiempo de investigación sin producto | Laboratorio aparte; revisiones periódicas; resultados negativos publicados | **[Propuesta]** |
| Disco lleno de resultados | El dueño pierde espacio | Cuotas y reserva del dueño | **[Propuesta]** |
| El T410 baja la frecuencia por calor | Medidas falsas | Anotar temperatura y frecuencia | **[Propuesta]** |

## 6. Condiciones de seguridad

Ninguna parte llega a producción si no cumple todas:

1. Los clientes nunca escriben resultados; solo el Master, con salidas de Workers emparejados por mTLS.
2. Ningún resultado de una sola ejecución se entrega a otra petición.
3. Integridad por SHA-256 en cada lectura y descarga.
4. Solo son cacheables los tipos que cumplen todas las condiciones de FCC (sandbox, raíz cerrada, calificación).
5. Revocar un Worker expulsa sus resultados sin confirmación independiente.
6. Todo lo especulativo y lo de FCM corre dentro del presupuesto del Worker y respeta la reserva del dueño.
7. El laboratorio del nivel C nunca corre en los Workers de producción.
8. Con varios usuarios, la caché se separa por usuario o por grupo de confianza antes de compartirla.

## 7. Dependencias entre fases

```mermaid
flowchart LR
  pc0["Cálculo anticipado<br/>fase 0 (aprobada)"]
  x1["X1 repetición"]
  x2["X2–X5<br/>determinismo, coste, fugas, entornos"]
  x6["X6–X9<br/>Amdahl, variantes, hilos, granularidad"]
  x10["X10–X11<br/>caché caliente, quórum"]
  x12["X12 y nivel C<br/>(continuo)"]
  d1{{"Decisión FCC"}}
  d2{{"Decisión FCM"}}
  fccp["Prototipo FCC<br/>= almacén mínimo de la fase 1<br/>del cálculo anticipado"]
  pc1["Cálculo anticipado<br/>fase 1"]
  fcma["Prototipo FCM nivel A"]
  prod["Producción"]
  pc0 --> x1
  x1 --> d1
  x2 --> d1
  x10 --> d1
  x6 --> d2
  d1 --> fccp
  fccp --> pc1
  d2 --> fcma
  fcma --> prod
  pc1 --> prod
  x12 -. "solo si da resultados" .-> d2
```

- **FCC antes que el cálculo anticipado de fase 1:** el prototipo del cálculo anticipado ya incluye las tablas de resultados; se construyen una sola vez, como FCC, y el cálculo anticipado las usa.
- **El nivel A de FCM no depende de FCC.** El dimensionado de hilos y los adaptadores pueden ir antes.
- **El nivel C no bloquea nada ni depende de nada.**

## 8. Hoja de ruta

Tres carriles separados. Un elemento solo pasa al carril siguiente con sus criterios cumplidos en hardware real.

### Investigación (medir y aprender)

| Paso | Contenido | Salida |
| --- | --- | --- |
| R0 | Fase 0 del cálculo anticipado + X1 | Datos de repetición y de los equipos |
| R1 | X2–X5 | Tipos que califican y modelo de entorno |
| R2 | X6–X9 | Techo de ganancia por aplicación y umbrales de granularidad |
| R3 | X10–X11 | Decisión sobre caché caliente y cuota |
| R4 (continuo) | X12 y líneas del nivel C | Informes, también negativos, en cada revisión |

### Prototipos (en los equipos de pruebas)

| Paso | Contenido | Entra si | Sale si |
| --- | --- | --- | --- |
| P1 | FCM A1: dimensionar hilos | X8 muestra pérdidas por sobresuscripción | Mismo resultado y mejor tiempo en X7 y X8 |
| P2 | FCC mínimo, compartido con el cálculo anticipado | X1 y X2 favorables | Pruebas P1–P29 del cálculo anticipado que tocan al almacén y X11 |
| P3 | Cálculo anticipado, fase 1 | Las cuatro condiciones de su fase 0 y P2 | Sus experimentos E1–E8 |
| P4 | FCM A2 y A3: más adaptadores y órdenes interceptadas | X7 muestra ganancia con V5 | Acelerón medido con salida igual |
| P5 | FCM nivel B | X6 y X7 lo justifican | Que mejore una decisión real de adaptador o de reparto |

### Producción

Solo cuando un prototipo cumple sus criterios en hardware real, pasa las pruebas automáticas y las condiciones de seguridad de la sección 6. Orden esperado, si los experimentos lo permiten: A1 → FCC → cálculo anticipado → A2/A3 → nivel B. El nivel C no tiene fecha: entra por el mismo camino si algún día da resultados.

## Referencias

Las de cada documento: [caché computacional](cache-computacional.md#referencias), [gestor de núcleos](gestor-de-nucleos.md#referencias) y [cálculo anticipado](computo-predictivo.md#referencias).
