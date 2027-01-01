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
| El muestreo de la compilación comprueba 1 de cada 32 unidades; el aviso al Master está probado con un equipo real averiado a propósito, que desde entonces queda apartado al primer objeto malo | [cc.rs](../crates/fusion-build/src/cc.rs), [ROADMAP](../ROADMAP.md) |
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

### 4.4 Resultados

**X1, primera medida (19-12-2026)** **[Hecho]**. Guiones y salidas en `target/rm/x1/` (`x1.py`, `pngdiff.py`), sobre copias de solo lectura de la base real y de tres bases de pruebas.

| Base | Trabajos | Recetas distintas | Con una ejecución anterior completada de la misma receta | CPU de esas repeticiones |
| --- | --- | --- | --- | --- |
| Master real | 305 | 250 | 50 (16,4 %) | 15 978 s |
| Pruebas (`target/rm`) | 1613 | 544 | 1036 (64,2 %) | 37 813 s |

- **La repetición medida no representa un uso real.** Casi todas son pruebas y benchmarks repetidos a propósito (render, `benchmark`, `sleep`, `echo`). Con estos datos, X1 **no decide** si FCC compensa con cargas reales: hace falta historial de uso real.
- **Con igualdad binaria, FCC no habría servido nada.** En la base real, ninguna receta con dos o más ejecuciones completadas dio los mismos bytes (0 de 5). En las de pruebas, 1 de 44.
- **Por qué difieren los renders de Blender** (avance de X2, 5 recetas, mismo `.blend` y Blender 4.5.17):

| Comparación | Píxeles distintos | Diferencia máxima por canal | Metadatos |
| --- | --- | --- | --- |
| Mismo equipo (ASUS con ASUS, T410 con T410) | **0** | 0 | Cambian `Date` y los tiempos de render |
| ASUS frente a X280 | 3–9 de 230 400 (≤ 0,004 %) | 2 de 255 | Igual |
| ASUS frente a T410 | 42–62 de 230 400 (≤ 0,027 %) | 7 de 255 | Igual |

- **Consecuencias para FCC:**
  - En el mismo equipo, Blender es determinista en píxeles: los bytes solo cambian por los metadatos del PNG. Un comparador que ignore esos campos (o un render sin ellos) bastaría.
  - Entre CPUs distintas (AMD Ryzen, Intel de 8.ª generación e Intel de 1.ª generación) los píxeles cambian un poco. Con igualdad binaria, Blender necesita un E que incluya la clase de CPU (`hardware_sensitive`). Reutilizar entre CPUs exigiría un comparador con tolerancia, que es justo el riesgo de la sección 4.4 de FCC.
  - Blender sigue fuera del prototipo, como estaba previsto (usa carpetas `read_only`).

**X1 con comparador (20-12-2026)** **[Hecho]**. Guion `target/rm/x1/x1b.py`, sobre copias de solo lectura de la base real (307 trabajos) y de la del laboratorio de estos días (6558). Para cada petición con una ejecución anterior completada de la misma receta (lo que serviría una caché), se compara la salida anterior con la suya en tres niveles:
- **L0, binario:** el mismo SHA-256 (lo que hace FCC por defecto).
- **L1, sin metadatos:** PNG con los mismos píxeles, aunque cambien la fecha y los tiempos; el resto, binario.
- **L2, con tolerancia:** PNG con como mucho el 0,05 % de píxeles distintos y ninguna muestra a más de 8/255 (X1 midió 0,027 % y 7/255 entre CPUs); `.xz`, `.gz` y `.zst`, los mismos bytes al descomprimir; `.mp4`, el comparador `vq-1` frente al vídeo de entrada de la receta.

| Base y tipo | Repeticiones comparables | L0 binario | L1 sin metadatos | L2 tolerancia |
| --- | --- | --- | --- | --- |
| Real, Blender | 19 | 0 (0 % de su CPU) | 4 (17 %) | 11 (38 %) |
| Laboratorio, xz en trozos | 3010 | 3010 | 3010 | 3010 |
| Laboratorio, vídeo en tramos | 580 | 571 | 571 | 580 |
| Laboratorio, Blender | 61 (304 más sin archivos ya) | 0 | 49 | 61 |
| Laboratorio, xz con `{threads}` | 8 | 2 | 2 | 8 |
| Laboratorio, total | 3660 | 3584 (18 % de su CPU) | 3633 (89 %) | 3660 (100 %) |

- **Hechos:**
  - Los tipos deterministas (xz con 1 hilo) ya se sirven en binario; el comparador no añade nada.
  - Blender es donde más cambia: en binario no se sirve nada; sin metadatos, lo del mismo equipo; con tolerancia, también entre CPUs. Como Blender es el trabajo caro, el comparador pasa la CPU servible del 18 % al 89–100 % en el laboratorio.
  - En la base real, 8 de las 19 repeticiones de Blender no pasan con tolerancia. Guion `target/rm/x1/x1c.py` (20-12-2026): las 8 son entre equipos distintos (ASUS frente a X280 o T410), y fallan solo por el límite de 8/255, en 1 a 3 píxeles sueltos por imagen (9, 11 y 19/255). La parte de píxeles distintos nunca pasa del 0,033 %. Entre ejecuciones del mismo equipo, los píxeles son iguales.
  - **Hipótesis:** son píxeles aislados del ruido de Cycles que salen distintos en otra CPU. Una regla que admitiera unos pocos píxeles por encima de 8/255 aceptaría las 19. No se cambia el umbral, porque se elegiría mirando estos mismos datos; hace falta medirlo con otras escenas.
- **Límites:** las dos bases son sobre todo pruebas repetidas a propósito, y los umbrales de L2 los hemos elegido mirando los datos de X1. Que un comparador con tolerancia acepte píxeles distintos es justo el riesgo de la sección 4.4 de FCC.

**X11, coste del quórum (20-12-2026)** **[Hecho, como cálculo]**. Guion `target/rm/x1/x11.py`, con los datos de arriba. Un resultado solo se sirve a otra petición cuando dos ejecuciones coinciden (FCC, sección 6.2). Dos maneras de conseguir la segunda:
- **Anticipada:** una ejecución extra justo después de la primera, para cada receta (se repita o no). Desde la segunda petición, todo son aciertos.
- **Natural:** sin ejecución extra. La segunda petición se ejecuta igualmente y confirma; los aciertos empiezan en la tercera.

| Base | Nivel | Recetas con 0 / 1 / 2 / 3+ aciertos | Anticipada (neto) | Natural (neto) |
| --- | --- | --- | --- | --- |
| Real (29 recetas) | L0 | 29 / 0 / 0 / 0 | −2455 s | 0 s |
| Real | L1 | 27 / 1 / 0 / 1 | +221 s | +1356 s |
| Real | L2 | 25 / 1 / 0 / 3 | +3398 s | +3616 s |
| Laboratorio (230 recetas) | L0 | 16 / 1 / 33 / 180 | +2434 s | +4575 s |
| Laboratorio | L1 | 8 / 1 / 37 / 184 | +21 120 s | +21 460 s |
| Laboratorio | L2 | 8 / 1 / 36 / 185 | +23 980 s | +24 313 s |

- **Hechos:** con estos datos, la confirmación natural nunca pierde y siempre gana más que la anticipada. La anticipada pierde en la base real con igualdad binaria (−2455 s): paga una ejecución extra por cada receta, y casi ninguna se repite.
- **Propuesta (no implementada):** confirmar con la segunda petición natural, no con una ejecución extra. Solo merecería la pena una confirmación anticipada en tipos que se sabe que se repiten mucho.
- **Límite:** los mismos que arriba. Con historial de uso real, el cálculo se repite con el mismo guion.

**X10, caché caliente (20-12-2026)** **[Hecho]**. Guion `target/rm/x10/x10.py`, en el ASUS (NVMe), sobre el Master del laboratorio (7326 trabajos, base de 415 MB), solo lectura. Para las 60 recetas repetidas más recientes: buscar la última ejecución por su receta en SQLite (sin índice para eso: recorre la tabla) y leer y descomprimir sus archivos (11,7 MiB en total). Primera pasada justo tras vaciar la caché del kernel (`echo 3 > /proc/sys/vm/drop_caches`, a mano), segunda enseguida:

| | Buscar | Leer |
| --- | --- | --- |
| Caché fría | 2,3 ms (p95 3,1) | 2,6 ms (p95 3,3) |
| Caché caliente | 2,2 ms (p95 2,8) | 2,0 ms (p95 2,5) |

- **Hecho:** un acierto cuesta unos 5 ms, frente a unos 700 ms de calcular un trozo de xz en el ASUS. Ni la búsqueda ni la lectura dominan, así que no se construye una capa en RAM.
- **Límites:** son sobre todo salidas pequeñas (trozos de xz, unos 0,2 MiB por acierto); no hay renders grandes en la muestra. No incluye enviar el resultado por la red, que por Wi-Fi (unos 9 MiB/s) costaría más que buscarlo y leerlo.

**X2, determinismo (19-12-2026)** **[Hecho]**. Guiones y datos en `target/rm/x2/` (`x2.sh`, `x2b.sh`, `x2_report.py`). Las mismas entradas (comprobadas por SHA-256), 3 repeticiones por configuración. ASUS y X280 tienen las mismas versiones de xz 5.4.5, zstd 1.5.5, GCC 13.3 y Python 3.12, con CPUs distintas (AMD e Intel). El T410 (xz 5.8, zstd 1.5.7, GCC 16.2, ffmpeg 9.0, Python 3.14) se apagó a mitad; su parte de xz y zstd se repitió el 19-12-2026.

| Herramienta | Mismo equipo y configuración | Según los hilos | Entre equipos |
| --- | --- | --- | --- |
| xz `-6` | Siempre igual | `-T1` distinto de multihilo. `-T4`, `-T0` y `-T0` con 1 sola CPU, iguales entre sí: depende del modo, no del número | ASUS = X280 = T410, **también con otra versión** (5.8) |
| zstd `-19` | Siempre igual | `-T1`, `-T4` y `-T0` iguales; solo `--single-thread` cambia | ASUS = X280; T410 (1.5.7) distinto |
| gcc `-O2` | Siempre igual | — | ASUS = X280; T410 (otra versión) distinto |
| gcc `-O2 -g` | Siempre igual | — | **Los tres distintos**: la ruta de trabajo va en la depuración |
| gcc `-O2 -g -ffile-prefix-map` | Siempre igual | — | ASUS = X280 |
| ffmpeg libx264 | Siempre igual | `threads` 1, 4 y automático dan tres salidas distintas (también con `bitexact`) | ASUS (6.1) ≠ T410 (9.0) |
| Python (orden de un `set`) | **Cambia en cada ejecución** | — | Con `PYTHONHASHSEED=0`, igual en los tres, también con Python 3.14 |

- **Consecuencias para FCC:**
  - Con el **mismo software**, xz, zstd y gcc dan los mismos bytes en CPUs distintas. Para ellos basta un E estricto por software, sin la clase de CPU. Blender (coma flotante, X1) es el caso contrario.
  - El **número de hilos** (x264) o el **modo** (xz) cambian la salida: tienen que ir en la receta, como proponía la sección 4.2 de FCC.
  - La **ruta de trabajo** cambia los objetos con `-g`: la carpeta fija del sandbox (`/tmp/job`) ya lo evita dentro de Fusion.
  - La **semilla de hash** de Python cambia la salida en cada ejecución: hay que fijarla, como dice la condición 3 de FCC.

**X8, hilos de más dentro de una cuota (19-12-2026)** **[Hecho]**. Guion en `target/rm/x2/x8.sh`: un programa OpenMP en un ámbito systemd temporal con `CPUQuota=200%` (el mismo `cpu.max` que pone `--cpus 2`), con tantos hilos como dice `nproc` frente a 2. 5 repeticiones, mediana.

- **Dentro de la cuota, `nproc` sigue diciendo 16 (ASUS) y 4 (X280).** Un programa que se guía por él crea hilos de más. En el T410 (Manjaro, sistema más nuevo) sí dice 2. **[Hipótesis]** Las librerías como libgomp, que no usan `nproc`, pueden seguir ignorando la cuota: no está comprobado.

| Equipo | Carga | Hilos = `nproc` | Hilos = cuota (2) | Pérdida | `nproc` con `OMP_WAIT_POLICY=passive` |
| --- | --- | --- | --- | --- | --- |
| ASUS (8 núcleos / 16 hilos) | Grano fino (una barrera por paso) | 7,53 s (hasta 11,40) | 3,96 s | 1,9× (hasta 2,9×) | 5,04 s |
| ASUS | Grano grueso | 4,31 s | 4,00 s | 8 % | 4,30 s |
| X280 (2 núcleos / 4 hilos) | Grano fino | 5,90 s | 3,73 s | 1,58× | 6,06 s |
| X280 | Grano grueso | 5,53 s | 3,69 s | 1,50× | 5,49 s |
| T410 (2 núcleos / 4 hilos) | Grano fino | 4,83 s | 3,85 s | 1,25× | 5,07 s |
| T410 | Grano grueso | 4,62 s | 3,84 s | 1,20× | 4,61 s |

- **Consecuencias para FCM:**
  - Dimensionar los hilos (A1) evita pérdidas medidas del 8 % al 90 %, y hasta 2,9× en el peor caso, en programas que no cambian. Lejos del ≈ 90× del caso de XGBoost (1 núcleo y muchos hilos), pero real con las cuotas que Fusion ya pone.
  - En el X280 y el T410, los dos con 2 núcleos físicos, pierde incluso el grano grueso. **[Hipótesis]** Con hiperhilos, 4 hilos en 2 núcleos físicos hacen menos trabajo por segundo de CPU, y la cuota cuenta segundos de CPU.
  - La espera pasiva de OpenMP solo ayuda en grano fino y en el ASUS: no sustituye a fijar los hilos.
  - Con `--cpu-affinity`, `nproc` sí ve las CPUs permitidas; el problema es solo con cuota.

**X3, coste de la clave (19-12-2026)** **[Hecho]**. Guiones y datos en `target/rm/x3/`. SHA-256 con la misma librería que usa Fusion (`sha2` 0.10.9), mediana de 3 repeticiones.

| Medida | ASUS (Ryzen 7 260, SHA-NI) | X280 (i3-8130U) | T410 (i5 M520) |
| --- | --- | --- | --- |
| SHA-256 en memoria | ≈ 2,3 GB/s | ≈ 165 MB/s | ≈ 139 MB/s |
| SHA-256 de un archivo (en caché del sistema) | ≈ 1,6 GB/s | ≈ 150 MB/s | ≈ 136 MB/s |
| Archivo de 1 GiB | 0,65 s | 6,8 s | 7,5 s |
| Lectura directa del disco | 2,4 GB/s | 2,3 GB/s | 264 MB/s |

Huella de un paquete completo (todos sus archivos; en caliente, y en frío entre paréntesis cuando se midió):

| Paquete | ASUS | X280 | T410 |
| --- | --- | --- | --- |
| xz, zstd (3–4 MB) | ≈ 2 ms | ≈ 20–40 ms | ≈ 20–40 ms |
| gcc (66–200 MB) | 0,06 s | 0,43 s | 1,4–1,8 s |
| ffmpeg (215–250 MB) | 0,15 s | — (no instalado) | 1,5 s |
| Biblioteca de Python (1248–6086 archivos) | 0,04 s (0,2 s) | 0,9 s (1,8 s) | 1,2 s (4,8 s) |
| Blender (1,27 GB, 5584 archivos) | 0,75 s (2,1 s) | 8,2 s (10 s) | 8,9 s (12,7 s) |

- **Consecuencias para FCC:**
  - Las entradas **ya se hashean** al enviar el trabajo (`artifact::hash_file`): la clave no añade ese coste.
  - El coste nuevo es la huella del paquete en cada Worker. Se calcula una vez por tipo y se puede guardar mientras no cambien tamaño y fecha de los archivos. Incluso Blender en el T410 (12,7 s en frío) se paga una vez, no en cada trabajo.
  - En los portátiles, SHA-256 va a unos 140–165 MB/s sin instrucciones SHA: una entrada de 1 GiB cuesta unos 7 s. Un trabajo cacheable debería durar bastante más que eso para que compense.
  - El coste de la clave **no es un obstáculo** para FCC.

**X4, qué lee cada programa y raíz cerrada (19-12-2026)** **[Hecho]**, solo en el ASUS. Guion en `target/rm/x4/x4.py`. Cada programa se ejecuta una vez con `strace -f` dentro de un sandbox como el de Fusion (raíz de solo lectura, `/home` y `/tmp` ocultos, el mismo entorno). Después se vuelve a ejecutar en una **raíz cerrada**: solo los archivos que abrió o comprobó en esa traza (más su cargador ELF), las carpetas que consultó, y `/tmp`, `/dev` y `/proc` nuevos. Se comparan las salidas (SHA-256; píxeles en el PNG).

| Programa | Rutas encontradas | Búsquedas fallidas | Raíz cerrada | Salida |
| --- | --- | --- | --- | --- |
| xz `-6` | 26 | 13 | 21 archivos, 19 MB | **Igual** |
| zstd `-19` | 9 | 2 | 7 archivos, 4 MB | **Igual** |
| gcc `-O2 -g -c` | 71 | 145 | 44 archivos, 59 MB | **Igual** |
| ffmpeg libx264 | 225 | 15 | 217 archivos, 250 MB | **Igual** |
| Python (`set`, `PYTHONHASHSEED=0`) | 62 | 33 | 51 archivos, 29 MB | **Igual** |
| Blender (render de 1 fotograma) | 674 | 273 | 591 archivos, 788 MB | **Igual** |

- **Entradas ocultas encontradas** (fuera de las entradas y del paquete):
  - `/etc/localtime` (Python, Blender); `/etc/passwd`, `/etc/nsswitch.conf` y `/etc/mtab` (Blender); `/etc/gnutls/config` (ffmpeg).
  - `/proc/meminfo`, `/proc/self/status`, `/sys/devices/system/cpu/online` (ffmpeg, Blender): pueden cambiar hilos o memoria según el equipo.
  - `uname` (Blender) y `getrandom` en todos (1–4 llamadas). **[Hipótesis]** Son del arranque de las librerías y no cambian la salida: aquí las salidas fueron iguales, pero no está comprobado con otras entradas.
- **Lo que se usa es mucho menos que el paquete:** Blender abrió 788 MB de 1,27 GB, y Python 51 archivos de miles.
- **Consecuencias para FCC:**
  - Los seis tipos funcionan con una raíz cerrada construida a partir de su propia traza. La condición 2 de FCC es **alcanzable**.
  - **Límite:** la raíz salió de una sola ejecución con una sola entrada. Con otras entradas, el programa puede abrir otros archivos (otros módulos de Python, texturas de Blender). La raíz debe ser el paquete declarado completo, o una lista declarada por el tipo, no la traza de una ejecución.
  - **Un archivo de menos puede colgar el programa, no solo hacerlo fallar.** En un primer intento, faltaban los archivos que solo se comprueban con `stat`. Python falló con un error claro, pero Blender se quedó parado sin consumir CPU hasta que se paró a mano. Una raíz cerrada necesita un límite de tiempo.
  - Las búsquedas fallidas (hasta 273 en Blender) también son parte del entorno: si aparece un archivo que antes no existía, el resultado puede cambiar.
  - **X280 (19-12-2026):** el mismo resultado; los cinco programas instalados (no tiene ffmpeg) dan la misma salida en la raíz cerrada. En el T410 (con un `strace` sin instalar, sacado del paquete firmado de Manjaro), lo mismo con los seis.
  - **Otra entrada en la misma raíz (los tres equipos):** xz, zstd, ffmpeg y Blender (otro fotograma) funcionan e igual. **gcc** falla con un `.c` que incluye otras cabeceras (`stdio.h: No such file or directory`) y **Python** con otro script (`No module named 'json'`). Confirma el límite: la raíz debe ser el paquete declarado completo, no la traza de una ejecución.
  - Los JPEG de Blender cambian en cada render (4 bytes de metadatos), como los PNG: comparar con píxeles.

**X5, equivalencia de entornos (19-12-2026)** **[Hecho]**, en los tres equipos. Guiones en `target/rm/x5/` (`fp.py`, `bundle.py`, `portable.py`); las listas salen de la raíz cerrada de X4, con el SHA-256 de cada archivo.

*A. ¿Coincide la huella del entorno donde coincide la salida?* Huella "de paquete": todos los archivos de la raíz cerrada, sin lo que genera o tiene cada equipo (`/etc/ld.so.cache`, `locale-archive`, `__pycache__`, `/etc/passwd`, `/etc/mtab`, `/etc/nsswitch.conf`, `/etc/localtime`), y la carpeta de un programa portátil (Blender) escrita de forma relativa.

| Programa | Huella ASUS = X280 | Salida ASUS = X280 (X2) | T410 |
| --- | --- | --- | --- |
| xz, zstd, gcc | **Igual** | Igual | Huella distinta; salida igual en xz, distinta en zstd y gcc |
| Python | Distinta (otro `python3` y `libexpat`, mismo 3.12) | Igual | Huella distinta; salida igual |
| Blender | Sus 430 archivos iguales; 3 librerías del sistema distintas | Distinta (píxeles, por la CPU) | Huella distinta |

- Con todos los archivos, sin quitar nada, ninguna huella coincide: `/etc/ld.so.cache` y `locale-archive` cambian en cada equipo aunque el software sea el mismo.
- **Nunca coincide la huella con una salida distinta.** Donde se equivoca, es por precaución: Python y xz en el T410 darían lo mismo, pero la huella no lo sabe y no se reutilizaría.

*B. Entorno portátil:* los archivos de la raíz cerrada del ASUS, empaquetados (de 4 MB con zstd a 59 MB con gcc), copiados a los otros equipos y ejecutados en bwrap sin nada más del sistema que el núcleo.

| Programa | T410, su sistema | T410 y X280, entorno del ASUS | ASUS |
| --- | --- | --- | --- |
| xz | `90a8fa…` | `90a8fa…` | `90a8fa…` |
| zstd | `916e4a…` | `9cd02b…` | `9cd02b…` |
| gcc `-O2 -g` | `a9fb52…` | `68dede…` | `68dede…` |
| Python | `566406…` | `566406…` | `566406…` |

- **Con el entorno portátil, el T410 (Manjaro, GCC 16) da los mismos bytes que el ASUS (Pop!_OS, GCC 13)**, también en zstd y gcc, que con su propio sistema difieren.
- **Consecuencias para FCC:**
  - Una E "de paquete" sirve como clave estricta: segura en todo lo medido, a costa de no reutilizar algunos casos que sí serían iguales.
  - Un entorno portátil (los mismos archivos en todos los Workers) convierte equipos distintos en equivalentes para programas que no dependen de la CPU: es la forma de reutilizar entre distribuciones.
  - **Límite:** los paquetes salieron de la traza de una entrada (X4): con otras entradas, gcc y Python necesitan el paquete completo. Y no arregla lo que depende de la CPU (Blender, X1).

**Prototipo A1, hilos desde la cuota (19-12-2026)** **[Hecho]**, en los tres equipos. El Worker pasa a cada trabajo `OMP_NUM_THREADS`, `OPENBLAS_NUM_THREADS`, `MKL_NUM_THREADS` y `FUSION_THREADS`, con los hilos que puede usar: sus CPUs (afinidad) dentro del límite de CPU del trabajo, redondeado hacia abajo y como mínimo 1 (la misma cuenta que para las compilaciones). Sin sandbox y con él. Prueba con un Master y Workers de laboratorio (`target/rm/a1/a1-hw.sh`): el programa OpenMP de X8 con `--cpus 2`, 3 repeticiones, mediana. "Antes" es el mismo trabajo sin la variable.

| Equipo | Carga | Con A1 | Con A1 y sandbox | Antes (hilos = `nproc`) | Mejora |
| --- | --- | --- | --- | --- | --- |
| ASUS | Grano fino | 4,06 s (2 hilos) | 4,05 s | 6,70 s (16 hilos; una vez 78 s) | 1,65× |
| ASUS | Grano grueso | 4,05 s | 4,01 s | 4,31 s | 6 % |
| X280 | Grano fino | 4,67 s (2 hilos) | 4,69 s | 6,00 s (4 hilos) | 1,28× |
| X280 | Grano grueso | 4,55 s | 4,55 s | 5,56 s | 1,22× |
| T410 | Grano fino | 3,86 s (2 hilos) | 3,85 s | 4,70 s (4 hilos) | 1,22× |
| T410 | Grano grueso | 3,84 s | 3,84 s | 4,59 s | 1,19× |

- Las sumas de comprobación son iguales con A1 y sin él: aquí no cambia la salida.
- Con A1, el tiempo es el del caso bueno de X8 en los tres equipos, y el sandbox no cambia nada.
- Sin A1, el ASUS tuvo una ejecución de 78 s en grano fino: es el peor caso de los hilos de más.
- **Blender (19-12-2026)** **[Hecho]**: Blender no lee esas variables y por su cuenta usa todas las CPUs, haya cuota o no. Su adaptador recibe ahora `--threads N` delante de sus argumentos. Render de 3 fotogramas de `orbita.blend` con `--cpus 2`, 3 repeticiones, mediana (`target/rm/a1/blender-hw.sh`). "Antes" es el mismo Worker de laboratorio con el binario 0.1.4.

| Equipo | Con A1 (`--threads 2`) | Antes (todas las CPUs) | Mejora |
| --- | --- | --- | --- |
| ASUS (16 hilos) | 28,6 s | 42,9 s | 1,50× |
| X280 (4 hilos) | 67,0 s | 123,2 s | 1,84× |
| T410 (4 hilos) | 110,3 s | 164,5 s | 1,49× |

  - En los dos casos Blender usa 1,98–1,99 CPUs de media: la cuota es la misma, y lo que cambia es el trabajo útil por segundo de CPU.
  - Los píxeles son **iguales** con 2 hilos y con todas las CPUs, en cada uno de los tres equipos (fotograma 1, 2 renders de cada, `target/rm/a1/pxcmp.py`). Entre equipos quedan las mismas diferencias pequeñas que en X1 (6 y 62 píxeles). A1 no cambia la imagen.
- **Argumentos de otros tipos (19-12-2026)** **[Hecho]**: `{threads}`, en cualquier argumento, se cambia por ese número. Probado en los tres equipos con un tipo `sh -c` que llama a `xz -T{threads} -vv`: con `--cpus 1`, `2` y `3`, el trabajo ve `threads=1`, `2` y `3`, y xz dice "Using up to 2 threads" y "3 threads" (con 1, xz no lo dice).
- **Falta:** los programas que cuentan las CPUs por su cuenta.

**X7, variantes en programas reales (19-12-2026)** **[Hecho]**, en los tres equipos. Guion en `target/rm/x7/x7.sh`, resumen con `target/rm/x7/report.py`.
- **Entradas:**
  - gzip y xz comprimen un texto de 64 MiB generado con semilla fija (`make_data.py`).
  - ffmpeg recodifica un vídeo de 37 MB con libx264 (`-preset medium`). El X280 no tiene ffmpeg.
- **Cómo se mide:** 3 repeticiones y mediana. La primera tanda del ASUS coincidió con pruebas de Rust, así que se descartó y se repitió. Después se vio que en la repetición seguían vivos 19 procesos de esas pruebas, casi parados (en torno al 1 % de CPU cada uno, unas 0,2 CPUs en total): pueden restar algo en n=16.
- **Variantes:**
  - gzip: V4 = pigz; V5 = el archivo en n trozos, un gzip por trozo a la vez, que da un gzip de varios miembros.
  - xz: V1 = `-Tn`; V5 = n trozos, un `xz -T1` por trozo.
  - ffmpeg: V1 = `-threads n`; V5 = n tramos de tiempo a la vez, unidos sin recodificar.
- **No medido aquí:** V5 repartido entre Workers y V6 (los dos, más abajo). V2 y V3 solo con numpy y solo en el ASUS (abajo).

Mejor acelerón frente a V0, con el número de hilos o trozos (n) en que se da:

| Programa | Variante | ASUS (16 hilos) | X280 (4 hilos) | T410 (4 hilos) |
| --- | --- | --- | --- | --- |
| gzip (V0: 1,30 / 2,89 / 2,60 s) | V4 pigz | 9,01× (n=16) | 2,52× | 1,86× |
| gzip | V5 trozos | 5,82× (n=16) | 2,38× | 1,74× |
| xz (V0: 51,2 / 60,6 / 65,6 s) | V1 `-Tn` | 3,17× (n=16) | 2,36× | 2,09× |
| xz | V5 trozos | 16,47× (n=16) | 3,17× | 2,78× |
| ffmpeg (V0: 19,0 / — / 53,0 s) | V1 `-threads n` | 5,97× (n=16) | — | 1,67× |
| ffmpeg | V5 tramos | 6,21× (n=8) | — | 1,69× |

- **Hechos:**
  - El criterio de la tabla 4.3 se cumple: V1 y V5 dan más de 1,3× en los tres programas y en los tres equipos.
  - Con n > 1, los bytes son **distintos** de V0 en todas las variantes.
    - gzip y xz: al descomprimir sale el original exacto (salida **equivalente**).
    - ffmpeg: el vídeo es otro. Con el comparador `vq-1` (abajo) es **equivalente** en V1, V5, el lote de Fusion y V1 hecho en el T410.
    - Con n=1, el V5 de gzip solo cambia por el nombre de archivo guardado en la cabecera.
  - xz V1 se estanca en unos 2,6–3,2× en el ASUS. Con `-6`, xz parte la entrada en bloques de 24 MiB, y 64 MiB dan solo 3 bloques: el límite es el tamaño de la entrada.
  - El 16,47× de xz V5 en el ASUS no es solo paralelismo. La CPU total baja a 0,86× la de V0: cada trozo pequeño cuesta menos de comprimir. **No medido:** si el archivo final es mayor.
  - En los portátiles, el tope está entre 1,7× y 3,2×.
- **Hipótesis (sin comprobar):**
  - La fracción serie que sale del ajuste de Amdahl (0,00–0,41) mezcla el código serie de verdad con los hilos de hiperprocesamiento, que no son núcleos completos.
  - Para el T410, ffmpeg da 0,38–0,41: puede deberse más a la CPU que al programa.

**X7 con numpy, cambiar la BLAS sin tocar el programa (19-12-2026)** **[Hecho]**, solo en el ASUS. Script en `target/rm/x7/blas/np_bench.py`: producto de dos matrices de 1500×1500 y `linalg.solve` del mismo tamaño, con entradas de semilla fija, 3 repeticiones y mediana.
- **Variantes:**
  - V0 = el numpy del sistema (1.26.4) con la BLAS de referencia, que usa un hilo.
  - V2 y V3 = el mismo numpy y el mismo Python, con OpenBLAS 0.3.26 delante por `LD_LIBRARY_PATH` y `OPENBLAS_NUM_THREADS=n`.
  - OpenBLAS viene del paquete de Ubuntu, descargado con apt (firma comprobada) y extraído en una carpeta de pruebas, sin instalarlo en el sistema.

| Variante | Producto | `solve` | Frente a V0 (producto / `solve`) |
| --- | --- | --- | --- |
| V0, BLAS de referencia | 1,460 s | 2,475 s | 1× |
| V2, OpenBLAS con 1 hilo | 0,099 s | 0,199 s | 14,7× / 12,4× |
| V3, n=2 | 0,052 s | 0,118 s | 28× / 21× |
| V3, n=4 | 0,028 s | 0,072 s | 52× / 34× |
| V3, n=8 | 0,027 s | 0,060 s | 54× / 41× |
| V3, n=16 | 0,051 s | 0,176 s | 29× / 14× |

- **Hechos:**
  - Casi todo el acelerón sale del cambio de implementación (V2/V0, de 12× a 15×). El factor paralelo (V3/V2) es de 3,5× en el producto y 2,8× en `solve` con 4 hilos.
  - Con 16 hilos es peor que con 8: con matrices de este tamaño, más hilos no compensan.
  - Los bytes **no** son iguales a V0. La diferencia relativa máxima está entre 1,3·10⁻¹² y 3,3·10⁻¹¹ (salida **equivalente** con tolerancia, no igual).
  - Con el mismo número de hilos, el resultado se repite byte a byte (2 ejecuciones de cada una con 1, 4 y 8 hilos). Con distinto número de hilos, cambian los bytes.
- **Consecuencia para FCC [Hecho]:** con OpenBLAS, los bytes dependen del número de hilos. Con A1, ese número sale de `--cpus`, así que un mismo trabajo de numpy da bytes distintos según su límite de CPU. Para una clave estricta, E tiene que incluir los hilos que da A1.
- **No medido:** otros tamaños, los portátiles y si la diferencia importa a un programa real.

**X6, perfil de Amdahl (19-12-2026)** **[Hecho]**, con un muestreador en lugar de `perf`. `perf` no está en el ASUS ni en el T410, y en el X280 está bloqueado (`perf_event_paranoid=4`); cambiarlo pide sudo.
- **Cómo se mide:** `target/rm/x7/sample.py` arranca el programa bajo gdb y lo para cada 10 ms para anotar la librería y la función en que está. Cada programa corre con un hilo (V0). Con xz, el muestreo alarga la ejecución en torno a un 10 % (67,0 s frente a una mediana de 60,6 s en X7).
- **Límite del método:** solo ve el hilo que recibe la señal. En ffmpeg, la decodificación en otros hilos puede no aparecer.

| Programa | Equipo | Muestras | Dónde está el tiempo |
| --- | --- | --- | --- |
| xz `-6 -T1` | X280 | 6568 | 99,8 % liblzma |
| gzip `-6` | X280 | 282 | 96,1 % el propio gzip (lleva el compresor dentro), 3,2 % libc |
| ffmpeg libx264 | ASUS | 2210 | 98,9 % libx264 (58,9 % solo en `x264_8_trellis_coefn`) |

- **Hecho:** en los tres programas casi todo el tiempo está en una sola librería o en el propio binario. Por eso, el techo de cambiar de librería (V2/V3) es prácticamente todo el tiempo de ejecución.
- **Hipótesis:**
  - Ese techo solo sirve si existe una versión de la librería más rápida o con hilos que dé una salida equivalente. Para liblzma y libx264, los propios programas ya traen hilos (V1).
  - V2/V3 tiene más sentido donde la librería es intercambiable sin tocar el programa, como la BLAS de numpy. Eso está sin medir.

**V5 entre Workers: un lote de Fusion repartido (19-12-2026)** **[Hecho]**. Lotes normales (`--range`, sin código nuevo), con un tipo por trozo en caja, en el laboratorio de los tres equipos (`target/rm/v5/`). Cada trozo con `--cpus 1 --memory 256M`. Tiempo desde enviar el lote hasta verlo terminado (`v5.sh`).
- **Tipos:**
  - `xzpart I N`: comprime el trozo I de N del archivo con `xz -T{threads}`. Los trozos juntos son un xz de varios flujos.
  - `vpart A B`: codifica los segundos A a B del vídeo con libx264. Va solo en el ASUS y el T410, porque el X280 no tiene ffmpeg.

| Trabajo | Una pieza, 1 hilo (V0) | Lote solo en el ASUS | Lote en los Workers | Resultado |
| --- | --- | --- | --- | --- |
| xz, 64 MiB en 32 trozos | 51,2 s | 3,2 s (16×) | 2,8 s (18×; los portátiles hacen 6) | Descomprime igual; ocupa un 2,7 % más |
| xz, 256 MiB en 128 trozos | no medido | 13,6–13,9 s | 11,0–11,5 s (los portátiles hacen 28–30) | Descomprime igual |
| ffmpeg, 40 s en 20 tramos de 2 s | 16,9 s | 3,0–3,4 s (5,0–5,6×) | 5,6–6,3 s (ASUS + T410) | 1200 fotogramas, PSNR 44,18 dB (V0: 44,25 dB) |

- **Hechos:**
  - El lote en el ASUS iguala a partir el archivo a mano (3,1 s en X7): Fusion casi no añade coste.
  - Los portátiles suman un 12 % con 64 MiB y un 20–25 % con 256 MiB.
  - En el vídeo empeoran el tiempo. El ASUS acaba sus 17 tramos hacia los 2,3 s, y los 3 del T410 tardan 4–5 s. Las copias de un trozo lento se lanzan cuando ya dura el doble de la media del lote, así que llegaron tarde (a los 4,4 s).
- **Dos fallos encontrados y arreglados (probados en el ASUS):**
  - Cada trozo copiaba sus archivos de entrada: 32 trozos de 64 MiB son 2 GiB de escrituras. Mientras el disco las volcaba, un fsync del Master tardaba hasta 6,7 s, y un lote de 32 trozos de 1 s tardaba de 3,2 a 16,7 s. Ahora, en un tipo con caja, el trozo ve el archivo de la caché (enlace duro, montado en solo lectura): 2,7–2,8 s, y el peor fsync, 7 ms.
  - Con `--node`, a partir de 64 trabajos a la vez el Worker rechazaba el resto para siempre, y el lote no terminaba nunca. Ahora vuelven a la espera.
- **Worker lento, arreglado (19-12-2026, en los tres equipos):** el Master ahora cuenta cuántos trozos hace cada Worker a la vez (su presupuesto entre lo que pide el trozo). A un Worker que aún no ha hecho ningún trozo del lote lo estima con su benchmark (`single_mops`), así que un Worker lento tampoco recibe trozos en la primera ronda. Sin benchmark recibe trozos, como antes.
  - ffmpeg, 20 tramos: 3,7 s, todos en el ASUS (antes 5,6–6,3 s; solo ASUS con `--node`: 3,0 s).
  - xz, 32 trozos: 3,4 s, todos en el ASUS (antes 2,8 s con los portátiles; solo ASUS: 3,4–3,5 s hoy). Se pierde ese 12 %: el cálculo cree que los portátiles acabarían después.
  - xz, 128 trozos: 10,8–11,0 s, los portátiles siguen haciendo 23–24. Descomprime igual.
- **Última ronda y estimación por historial (19-12-2026, en los tres equipos):**
  - Los 0,7 s de más del vídeo no eran del Master (entre acabar un trozo y dar el siguiente pasan unos 65 ms). Eran las rondas: 20 tramos en 16 huecos dejan 4 en una segunda ronda, con 12 núcleos parados. Con `--node` los 20 iban a la vez.
  - Ahora, si los trozos que faltan no llenan el presupuesto de CPU de un Worker, corren junto a los que ya tiene, por encima de ese presupuesto. El grupo `jobs` del Worker sigue limitando el total al presupuesto, y la memoria se comprueba igual. Las copias de trozos lentos no lo usan.
  - Vídeo: 3,1–3,2 s (una vez 3,6 s); con `--node`, 3,0 s. Los 4 últimos tramos empiezan a los 0,2 s en vez de a los 2,1 s. 1200 fotogramas, PSNR 44,18 dB.
  - Para estimar un Worker sin medida, el Master mira primero lo que tardó en lotes anteriores del mismo tipo, junto a los demás Workers de ese lote. Si no hay historial, usa el benchmark. Con xz el benchmark dice que el T410 es 2,7 veces más lento; en la realidad, 1,6.
  - xz, 32 trozos: el T410 ya hace 2–3 trozos y acaba antes que el ASUS, pero el lote sigue en 3,2–3,3 s (2,8 s en la base de datos, igual que solo el ASUS). El X280 no recibía ninguno: en el historial del laboratorio había lotes de prueba antiguos, distintos, donde parecía más lento.
  - Tras borrar esos lotes (copia en `target/rm/master/fusion.sqlite3.bak-history`), los dos portátiles recibían trozos: 3,0–3,1 s. Pero una vez tardó 4,2 s. Al empezar el lote, el Master medía a cada Worker por lo que llevaba su trozo en marcha, así que el último en empezar (el X280) parecía el más rápido, se quedó los 3 últimos trozos y acabó a los 3,8 s. Arreglado: hasta que un Worker termina un trozo del lote, cuenta su estimación, y lo que lleva en marcha solo como mínimo.
  - Con el arreglo, tras encender de nuevo los equipos: xz de 32 trozos en 3,2–3,4 s en 6 pasadas, sin picos; el T410 hace 3. El X280 no recibe ninguno: el Master cree que tiene que enviarle 64 MiB por Wi‑Fi (unos 7 s) y prefiere los Workers donde los archivos llegan antes. En realidad el X280 ya tenía la entrada en caché (ver abajo). Vídeo: 3,2–3,3 s, PSNR 44,18 dB. xz de 128 trozos: 11,4 s.
- **Llegada de archivos en el reparto (19-12-2026, en los tres equipos):**
  - El X280 sí tenía la entrada en caché. El Master no lo sabía: siempre contaba 7 s para enviarle 64 MiB por Wi‑Fi, así que lo ponía el último, y cuando le tocaba ya era "demasiado lento".
  - Ahora el Master da por hecho que un Worker tiene un archivo si completó un trabajo con él. Entonces no cuenta su envío. Si el Worker ya lo borró de su caché (guarda como mucho 5 GiB), lo descarga otra vez: solo va más lento.
  - A un Worker que aún no ha empezado ningún trozo del lote se le suma lo que tarda en recibir la entrada. Solo cuando ya hay un trozo terminado, porque antes no se sabe cuánto dura un trozo en segundos.
  - xz, 32 trozos: 3,0–3,3 s en 6 pasadas (antes 3,2–3,4 s); el T410 hace 2–3 trozos y el X280, 2–3. Vídeo: 3,1–3,6 s (con `--node`, 3,16 s el mismo día: ruido). xz, 128 trozos: 11,0 s. Descomprime igual.
- **Comparador `vq-1` para vídeo (19-12-2026)** **[Hecho]**. Script `target/rm/x7/vcompare.sh`. Un vídeo con pérdida es equivalente a V0 si tiene la misma resolución, la misma cadencia y el mismo número de fotogramas, y frente al original su PSNR baja como mucho 0,5 dB y su SSIM como mucho 0,005.

| Salida (720p, 40 s, 1200 fotogramas) | PSNR / SSIM frente al original | Frente a V0 | vq-1 |
| --- | --- | --- | --- |
| V0, 1 hilo (ASUS) | 44,25 dB / 0,9946 | — | referencia |
| V1, 16 hilos (ASUS) | 44,28 / 0,9946 | 43,20 / 0,9943 | equivalente |
| V5, 8 tramos (ASUS) | 44,21 / 0,9945 | 43,87 / 0,9952 | equivalente |
| Lote de Fusion, 20 tramos | 44,18 / 0,9945 | 43,32 / 0,9945 | equivalente |
| V1, 4 hilos (T410) | 44,25 / 0,9946 | 44,83 / 0,9961 | equivalente |
| crf 35 (control) | — | 36,80 / 0,9787 | no equivalente |
| 30 s en vez de 40 (control) | — | — | no equivalente |

  - **Límite:** el vídeo es sintético (`testsrc2`). Los umbrales son una elección nuestra, no una norma.
- **Primera ronda y llegada de archivos (19-12-2026, en los tres equipos):** antes de que termine un trozo no se sabe cuánto dura en segundos. Un Worker cuyos archivos tardan más de 1 s más en llegar que al primero espera a ese primer trozo; después se cuenta su envío junto con lo demás. Si todos tardan parecido, nadie espera.
  - Con 64 MiB nuevos (ningún portátil los tenía): el X280 espera ("sus archivos tardan unos 7 s en llegar") y no recibe trozos; el T410, por cable, hace 5–6. El lote tarda 4,0–4,9 s. **Estimado, no medido:** si el X280 recibiera trozos, acabaría hacia los 9 s.
  - El ASUS recibe 26–27 trozos y no más por memoria: cada trozo reserva su `--memory` (256 MiB) en la RAM libre, menos la reserva del dueño.
- **Falta:**
  - Medir con los portátiles como Workers principales.
  - Medir con los portátiles como Workers principales.

**V6, paralelización dinámica del binario con Janus (19/20-12-2026)** **[Hecho]**, en los tres equipos. Guiones en `target/rm/v6/`.
- **Montaje:**
  - Janus (Universidad de Cambridge, versión de 2022) con el DynamoRIO 7.0 RC1 que trae. Ese DynamoRIO se cae con la glibc 2.39 de Pop!_OS, y no entiende AVX-512 (el ASUS lo tiene), que glibc usa en funciones como `memset`.
  - Por eso los programas se compilan desde su código con musl, estáticos, sin PIE y con símbolos: gzip 1.13, xz 5.4.6 (con liblzma dentro) y x264 (rama estable, sin ensamblador). Janus tampoco analiza binarios PIE sin símbolos, como los de las distribuciones.
  - El análisis y el plan de Janus se hacen en un contenedor con Ubuntu 18.04 (`target/rm/v6/docker`). Para medir, el paquete `target/rm/v6/pkg` (18 MB: DynamoRIO, Janus con las bibliotecas de Ubuntu 18.04 a su lado, los binarios y sus planes) corre igual en los tres equipos, sin contenedor.
  - x264 en lugar de ffmpeg: según X6, ffmpeg pasa el 98,9 % del tiempo en libx264. Entrada: los 10 primeros segundos del vídeo de prueba (300 fotogramas 720p, y4m), `--preset medium`.
- **Janus funciona en sus pruebas (Polybench, bucles ya elegidos, ASUS):** `jacobi-2d` pasa de 1,40 s a 0,43 s con 8 hilos (3,3×); `2mm`, de 1,39 a 0,97 s con 4 (1,4×). No se ha comprobado su salida (esos binarios no la imprimen).
- **Qué bucles elige:**
  - Modo rápido (solo análisis estático): todos los que cree paralelos (58 en gzip). gzip se cuelga incluso con 1 MB; xz da una salida **incorrecta** con 1 hilo y se cuelga con 4. Este modo no es seguro.
  - Camino completo (`jpar_all`: cobertura, plan con dependencias reales sobre una entrada pequeña, paralelización):
    - gzip y xz: **0 bucles**. Los que hacen el trabajo tienen dependencias de memoria entre vueltas: `deflate` en gzip (96 % del tiempo) y `coder_run` en xz (99 %).
    - x264: **14 bucles**, cortos (16 vueltas: comparaciones de bloques `sad`, `hpel_filter`). El bucle de fotogramas (98 %) y `slice_write` (79 %) tienen dependencias.

| Programa | Equipo | V0 | V6, 1 hilo | V6, 4 hilos | Bytes |
| --- | --- | --- | --- | --- | --- |
| gzip, 64 MiB | ASUS | 1,26 s | 1,44 s (0,88×) | 1,44 s (0,88×) | iguales |
| gzip | X280 | 2,63 s | 2,93 s (0,90×) | 2,95 s (0,89×) | iguales |
| gzip | T410 | 2,73 s | 3,21 s (0,85×) | 3,30 s (0,83×) | iguales |
| xz, 64 MiB | ASUS | 52,2 s | 52,6 s (0,99×) | 49,0 s (1,07×, ruido) | iguales |
| xz | X280 | 60,2 s | 63,5 s (0,95×) | 63,5 s (0,95×) | iguales |
| xz | T410 | 67,6 s | 70,8 s (0,95×) | 70,9 s (0,95×) | iguales |
| x264, 300 fotogramas | ASUS | 23,8 s | 28,4 s (0,84×) | 28,6 s (0,83×) | iguales |
| x264 | X280 | 59,7 s | 75,9 s (0,79×) | 72,4 s (0,82×) | iguales |
| x264 | T410 | 60,1 s | 77,3 s (0,78×) | 77,3 s (0,78×) | iguales |

- **Hechos:**
  - V6 no acelera ninguno de los tres programas: va del 0,78× al 1,0×, con los mismos bytes. Solo queda el coste de DynamoRIO (0–22 %).
  - Con 4 hilos la CPU sigue en el 100 %: los bucles de x264 son demasiado cortos para repartirse con ventaja.
  - Coincide con X6: el trabajo está en bucles con estado (compresión, fotogramas que dependen de los anteriores).
  - xz con 4 hilos en el ASUS (1,07×) es ruido: no hay ningún bucle paralelo.
- **Hipótesis (sin comprobar):** programas con bucles numéricos grandes e independientes (como Polybench) sí ganarían; gzip, xz y x264 no, sin especulación.
- **No medido:** ffmpeg entero (se midió su codificador), x264 con su ensamblador (DynamoRIO 7.0 no lo soporta en el ASUS) y la especulación de Janus (JITSTM, que el propio proyecto declara no terminada).
- **Siguiente, sin descartar la línea:** bucles DOACROSS o especulativos, un DynamoRIO moderno (habría que portar Janus) y binarios numéricos reales.

**X9, granularidad (19-12-2026)** **[Hecho]**, en los tres equipos. Guiones en `target/rm/x9/`.
- **Unidad de trabajo:** `spin.c` gasta D ms de tiempo de CPU (después de leer sus archivos de entrada). D va de 10 ms a 10 s; no se midió 60 s, porque el coste añadido no depende de D.
- **Formas de ejecutarla:**
  - En línea: las K unidades en un solo proceso.
  - En núcleos: un proceso por unidad, n a la vez (`x9-cores.sh`).
  - En Workers: un trabajo de Fusion por unidad, con el Master de laboratorio en el ASUS y `--cpus 1` (`x9-workers.sh`).
- **Cómo se mide:** 3 repeticiones y mediana. El tiempo de un trabajo se mide desde que se envía hasta que el cliente lo ve terminado, mirando cada 10 ms (`job show` tarda unos 5 ms).

En núcleos (n = 4; en el ASUS también n = 16):

| Equipo | D = 10 ms | D = 100 ms | D = 1 s | D = 10 s | Arrancar un proceso |
| --- | --- | --- | --- | --- | --- |
| ASUS, n=4 | 3,50× | 3,92× | 3,99× | 4,00× | 0,8–1,4 ms |
| ASUS, n=16 | 10,9× | 12,4× | 13,2× | 14,0× | |
| X280, n=4 | 3,43× | 3,90× | 3,90× | 3,90× | 0,7 ms |
| T410, n=4 | 3,18× | 3,89× | 3,98× | 3,99× | 1,0–1,1 ms |

En Workers, un trabajo cada vez (mediana del tiempo que añade Fusion):

| Worker | Sin datos (D = 10 ms … 10 s) | 1 MiB | 16 MiB | 64 MiB |
| --- | --- | --- | --- | --- |
| ASUS (local) | 36–58 ms | 78 ms | 107 ms | 182 ms |
| X280 (Wi-Fi) | 79–137 ms | 92 ms | 105 ms | 367 ms |
| T410 (cable) | 70–108 ms | 82 ms | 152 ms | 421 ms |

En ráfaga (16 trabajos enviados a la vez a un Worker), unidades ejecutadas a la vez de media:
- ASUS: 0,8 con D = 10 ms, 5,9 con D = 100 ms y 12,1 con D = 1 s.
- Portátiles: 0,7–0,8, 2,3–2,5 y 2,9. Su presupuesto es de 3 CPUs, así que con D = 1 s llegan casi al máximo.
- Con D = 10 ms, el límite es enviar los trabajos: cada `fusion job submit` cuesta unos 12 ms.

- **Hechos:**
  - En núcleos sale a cuenta desde unidades de 10 ms: arrancar un proceso cuesta en torno a 1 ms, y con D = 100 ms la eficiencia ya es del 97–98 %.
  - Un trabajo de Fusion añade de 36 a 137 ms. Con D = 1 s eso es un 5–9 %, y con D = 100 ms, un 50–80 %.
  - Los datos se suman a ese coste: 64 MiB añaden 130 ms en el ASUS y 290–340 ms en los portátiles.
  - En el ASUS, n = 16 se queda en 11–14×: 16 procesos llenan los 16 hilos y compiten con el resto del equipo.
- **Umbrales para el modelo de coste (propuesta, sacada de estos datos):**
  - En línea por debajo de ~1 ms por unidad.
  - En núcleos desde ~1–10 ms.
  - En Workers desde ~1 s por unidad, y 1–2 s más por cada 64 MiB de entrada para que el envío pese menos del 10 %.
- **Límites del método:**
  - `spin` mide tiempo de CPU, no trabajo hecho, así que no ve que dos hilos del mismo núcleo rinden menos que dos núcleos. Por eso el T410, con 2 núcleos y 4 hilos, sale casi a 4×.
  - Los Workers estaban en la misma red local que el Master. Por Internet, el coste sería mayor.
- **Hallazgo:** la primera tanda de ráfagas destapó un fallo de 0.1.5. Un trabajo sin `--memory` reservaba toda la memoria del Worker, y 16 trabajos de 100 ms tardaban unos 8 minutos. Está arreglado (ver [planificador](planificador.md)), y estas cifras son ya con el arreglo.

## 5. Riesgos técnicos

| Riesgo | Impacto | Mitigación | Estado |
| --- | --- | --- | --- |
| Entrada oculta que no está en la clave | Resultado incorrecto servido | Raíz cerrada, calificación y quórum | **[Hecho]**, la raíz cerrada solo en los tipos que la piden (`closed_root`) |
| Fallo determinista común a dos ejecuciones | El quórum lo da por bueno | Oráculo por tipo y auditoría | **[Propuesta]**; límite reconocido |
| Muestreo confundido con garantía | Resultados sin comprobar | FCC no usa muestreo para servir | **[Propuesta]** |
| Comparador semántico con fallos | Resultado malo aceptado | Igualdad binaria por defecto; comparador versionado y en la clave | **[Propuesta]** |
| Poca repetición del trabajo | FCC no aporta | X1 antes de construir | Pendiente |
| Raíz cerrada demasiado estricta | Casi nada es cacheable | X4 lo mide | X4: 6 de 6 programas funcionan en el ASUS con una raíz cerrada sacada de su traza |
| Dos planificadores compitiendo | CPU y memoria de más, dueño perjudicado | Una autoridad por nivel; sub-cgroups dentro del trabajo | **[Propuesta]** |
| Hilos de más dentro de una cuota | Ralentización grave (≈ 90× en el caso de XGBoost) | A1 desde los límites efectivos | A1 probado en los tres equipos (variables y Blender) |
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
