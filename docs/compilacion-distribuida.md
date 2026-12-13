# Fase 4: compilación distribuida — diseño y algoritmos

*English: [en/distributed-compilation.md](en/distributed-compilation.md)*

Estado (07-12-2026): **todas las partes (4a–4g) implementadas y probadas de forma automática**, también en seis distribuciones; protocolo 5 (el 6, de la Fase 5d, solo cambia la salida de los trabajos). En los equipos, por Wi-Fi, Git lanzado desde el X280 tarda 24,2 s repartido frente a 97,5 s sin Fusion ([resultados](resultados-compilacion.md)). Nada se da por cerrado hasta probarlo por cable y con el T410.

Objetivo de la fase (ver [ROADMAP](../ROADMAP.md#fase-4-compilación-distribuida)): demostrar con un caso real que Fusion acelera una tarea, o documentar con datos por qué no y qué cambiar.

---

## 0. Principios

1. **No suponer nada del hardware.** Fusion no tiene tablas de CPUs ni velocidades fijas: mide la velocidad real de cada equipo con su propio compilador y la ajusta mientras trabaja. Funciona igual con dos portátiles, con un aula de equipos viejos o con un servidor.
2. **Funcionar en cualquier distribución Linux.** Solo se usan interfaces del núcleo (`inotify`, cgroups v2, espacios de nombres) y del compilador (`gcc` o `clang`). Lo que falta se detecta al arrancar y se explica; lo opcional tiene alternativa.
3. **Nunca romper un build.** Ante cualquier fallo de Fusion, el compilador se ejecuta tal cual, como si Fusion no estuviera.
4. **Nunca dar un resultado incorrecto.** Un resultado guardado o calculado en otro equipo solo se usa si su huella coincide exactamente con lo que se pide.
5. **El dueño de cada equipo no nota nada.** Todo trabajo para otros va dentro de un cgroup con límites y en un sandbox.

---

## 1. Por qué este enfoque: lo que se midió

Medido en el ASUS (Ryzen 7 260, 16 hilos) compilando 330 ficheros reales de AWS-LC con `-O2 -g`:

| Medida | Valor |
|---|---|
| Build con 16 procesos | 16,9 s |
| CPU total | 48,5 s |
| Mediana por fichero | 81 ms |
| Fichero más lento (`bcm.c`) | **15,3 s** |
| Preprocesar todo, en paralelo | 0,73 s (4,3 %) |
| Preprocesar frente a compilar, por fichero | 17 % |
| Código preprocesado → comprimido (zstd -1) | 143 MB → 19,6 MB |
| Comprobar la caché de todo el proyecto | ~1 s |
| Ficheros afectados al editar una cabecera | mediana 1; percentil 90: 21; máximo 326 |

Conclusiones:

- **Un build desde cero está limitado por dos leyes que ningún reparto evita:** la conservación del trabajo (la potencia total de los equipos) y el camino crítico (un fichero no se parte entre equipos; aquí `bcm.c` marca 15,3 de los 16,9 s). Repartir solo ayuda cuando el equipo que compila es lento respecto a los demás o cuando hay muchos ficheros parecidos.
- **La espera del usuario sí se puede eliminar:** no repitiendo trabajo (caché por contenido) y haciendo el trabajo antes de que se pida (compilación anticipada), en este equipo y en los demás.

Por eso Fusion combina cuatro mecanismos: **caché**, **reparto**, **compilación anticipada** y, al final de la fase, **trabajo de otros equipos en su tiempo libre**.

---

## 2. Arquitectura

```text
 EQUIPO QUE COMPILA (cualquier nodo emparejado)          MASTER                 WORKERS
 ┌──────────────────────────────────────────┐          ┌──────────────┐       ┌───────────────┐
 │ fusion build -- make -j N                │          │ planificador │ mTLS  │ compile_unit  │
 │   PATH con cc, gcc, g++… → fusion cc     │  local   │ de unidades  │──────►│ sandbox +     │
 │   fusion cc: decide, preprocesa, huella  │◄────────►│ (algoritmo   │◄──────│ cgroup        │
 │   caché local por contenido              │  o mTLS  │  3.5)        │       │ toolchain     │
 │ fusion watch: compilación anticipada     │          │ almacén de   │       │ en caché      │
 └──────────────────────────────────────────┘          │ toolchains   │       └───────────────┘
                                                       └──────────────┘
```

- **`fusion build -- <comando>`** ejecuta el build con un directorio de "disfraz" al principio del `PATH`: enlaces llamados `cc`, `gcc`, `g++`, `c++`, `clang` y `clang++` que apuntan a Fusion, más los compiladores del `PATH` con versión o plataforma en el nombre (`gcc-12`, `x86_64-linux-gnu-gcc-13`; no sus herramientas, como `gcc-ar`). Así funciona aunque el Makefile fije `CC = gcc`, como hace Git. Para CMake, que guarda la ruta absoluta del compilador, se usa su lanzador: `-DCMAKE_C_COMPILER_LAUNCHER="fusion;cc"`.
- **`fusion cc <compilador> <opciones>`** se ejecuta una vez por invocación del compilador. Decide qué hacer (sección 3.1), consulta la caché y, desde la parte 4c, pide al Master dónde compilar.
- **Cualquier nodo emparejado puede lanzar builds**, no solo el Master: un Worker usa su certificado para pedirlo. Así el equipo lento puede pedir ayuda sin intercambiar papeles. Por seguridad, el Master lo permite nodo a nodo (sección 7).
- **El Master** es el único dueño de los huecos de los Workers: con varios builds a la vez, nadie reparte dos veces el mismo hueco.

---

## 3. Algoritmos

### 3.1 Qué hacer con cada invocación del compilador

`fusion cc` clasifica la invocación sin ejecutar nada:

| Caso | Ejemplos | Qué hace |
|---|---|---|
| **No compila un objeto** | enlazar, `-E`, `-S`, `-M`, `-MM`, `--version`, comprobaciones de `configure` sin `-c` | Ejecuta el compilador tal cual |
| **Produce ficheros extra que la caché no guarda** | `--coverage`, `-ftest-coverage`, `-fprofile-*`, `-fstack-usage`, `-gsplit-dwarf`, `-save-temps`, `-fdump-*`, `-fcallgraph-info`, `-aux-info` | Tal cual |
| **Opciones que cargan código o ficheros externos** | `-fplugin`, `-B`, `-specs`, `-wrapper`, `@fichero` | Tal cual (la caché no puede ver ese código) |
| **Más de un fuente, fuente desde la entrada estándar, lenguaje desconocido** | `gcc -c a.c b.c`, `-` | Tal cual |
| **Compilación normal**: `-c`, un fuente C/C++ | `gcc -O2 -c foo.c -o foo.o` | Caché; desde 4c, también reparto |

Las dependencias que pide el build (`-MD`, `-MMD`, `-MF`, `-MT`, `-MQ`, `-MP`, `-Wp,-MD,…`) se generan siempre en local, al preprocesar, con el mismo nombre y contenido que generaría el compilador. Así `make` sigue sabiendo qué recompilar.

### 3.2 La huella de una unidad

Es el SHA-256 de:

1. La versión del formato de Fusion.
2. **La identidad del compilador:** el contenido del ejecutable (y de `cc1`/`cc1plus` en GCC). Se calcula una vez y se recuerda por ruta, tamaño, fecha e inodo.
3. **Las opciones**, en orden, menos las que no cambian el `.o`: el nombre de salida (`-o`), el fuente y las opciones de dependencias.
4. **El código preprocesado** (`-E`): incluye todas las cabeceras ya expandidas, así que cualquier cambio en cualquier cabecera cambia la huella. `__DATE__` y `__TIME__` también quedan expandidos, así que un fichero que los usa cambia de huella cuando debe.
5. **El directorio de trabajo**, si hay información de depuración (`-g`), porque queda dentro del `.o`.
6. Las variables que cambian los mensajes del compilador (`LANG`, `LC_ALL`, `LC_MESSAGES`) y si los mensajes van en color.

Es el "modo preprocesador" de ccache: el más seguro, porque no depende de adivinar qué cabeceras usa cada fichero. Cuesta preprocesar cada vez, que se midió en un 4 % del build en paralelo.

### 3.3 La caché

- Por defecto en `$XDG_CACHE_HOME/fusion/cc` (normalmente `~/.cache/fusion/cc`); se cambia con `FUSION_CACHE_DIR`.
- Una entrada por huella: el `.o` y los mensajes del compilador (los avisos se repiten igual en cada acierto). Solo se guardan compilaciones correctas.
- Escritura atómica (fichero temporal + renombrado): varios procesos del build pueden escribir a la vez sin corromper nada, y un corte a mitad no deja entradas a medias. El `.o` del proyecto también se escribe así (R3).
- Tamaño máximo (5 GB por defecto, `FUSION_CACHE_SIZE`). Al pasarse, se borra primero lo que lleva más tiempo sin usarse.
- `fusion cache stats` y `fusion cache clear`.
- **Aciertos sin preprocesar (modo directo, `fusion-build/src/direct.rs`).**
  - **Por qué:** preprocesar cada unidad para calcular su huella es casi todo lo que cuesta un acierto. En un equipo lento, es casi todo un build con la caché llena.
  - **Cómo funciona:** tras preprocesar una unidad, Fusion guarda su *manifiesto*: qué ficheros leyó el preprocesador, cómo los vio `stat` (dispositivo, inodo, tamaño, fecha de modificación y *ctime*), qué huella dio y el `.d` que pidió el build. La próxima vez, si el mismo comando encuentra todos esos ficheros igual, la huella se conoce sin preprocesar. El `.d` se escribe tal cual lo escribió el compilador.
  - **Por qué basta con `stat`:** ningún programa puede fijar el ctime de un fichero, que cambia con cualquier escritura, renombrado o sustitución. Por eso el mismo estado significa el mismo contenido, sin leer el fichero.
  - **Lo que cubre la huella directa:** comando, compilador, directorio de trabajo y variables que cambian el preprocesado (`CPATH`, `C_INCLUDE_PATH`, `CPLUS_INCLUDE_PATH`, `OBJC_INCLUDE_PATH`, `SOURCE_DATE_EPOCH`).
  - **Cabeceras nuevas que tapan a otras.** En cada directorio que tenía un fichero de la unidad, en los directorios `-I`, `-iquote`, `-isystem` e `-idirafter`, y en los del compilador, el manifiesto guarda cuáles de los nombres de las rutas de la unidad existen (por ejemplo `value.h` o `sys`). Los demás ficheros del directorio, como los `.o` que escribe el build, no cuentan. Un directorio que lleva más de 10 minutos sin cambios (los del sistema) se comprueba por su fecha de modificación, que cambia al crear, borrar o renombrar una entrada.
  - **Cuándo no hay manifiesto** (la unidad se preprocesa como siempre):
    - si la unidad usa `__DATE__`, `__TIME__` o `__TIMESTAMP__`;
    - si algún fichero cambió en los 3 s anteriores a preprocesar (pudo cambiar mientras se leía). *Desde la 5e.3b (12-12-2026):* 100 ms en un sistema de ficheros local con fechas al nanosegundo (ext4, btrfs, xfs, tmpfs, overlayfs, f2fs, zfs, bcachefs), donde un cambio hecho mientras compila siempre queda fechado después de empezar; los 3 s siguen para los demás (FAT, NFS, SMB, FUSE…) y si las dos fechas del fichero son segundos enteros;
    - con opciones que el módulo no modela: `--sysroot`, `-isysroot`, `-iprefix`, `-nostdinc`, `-I-`, `-Wp,…`, `-Xpreprocessor`, o `DEPENDENCIES_OUTPUT`/`SUNPRO_DEPENDENCIES`.
  - **Mismo contenido, otra fecha (5e.3b, 12-12-2026).** El manifiesto guarda también el SHA-256 de cada fichero (se calcula al leerlo para buscar las macros de hora) y vale si coinciden las fechas **o** el contenido; cada clave guarda hasta 4 manifiestos, el más nuevo primero, y las carpetas del proyecto guardan su fecha y también la huella de sus nombres. Así, cambiar de rama y volver encuentra los resultados de antes, también los de las unidades compiladas en modo depend, que solo se encuentran por su manifiesto. Las cabeceras del propio compilador (`/usr/include`…, 235 de los 264 ficheros de una unidad de Git) no se leen: valen solo por su fecha e inodo, porque ninguna usa macros de hora y una cabecera del sistema cambiada cambia su estado. Leerlas costaba 5,5 ms por unidad.
  - **Límite (como el modo directo de ccache):** no detecta una cabecera que solo buscaba un `__has_include` y aparece después.
  - **Modo depend: unidades nuevas sin preprocesar (07-12-2026, solo en local).** Una unidad que nunca se compiló en el equipo se compila directamente, sin preprocesarla antes, y su lista de ficheros sale del `.d` de esa misma compilación (como el modo *depend* de ccache). Preprocesar aparte cada unidad costaba en el X280 la mitad de lo que tarda el propio build.
    - Sin `.d` en el comando, Fusion añade uno propio (`-MD -MF` en un fichero temporal de la caché), que el build no ve. Con `-MD`, se usa el del build, que ya lista todo.
    - **Con `-MMD` (como Git) también se aplica desde la 5e.2** (12-12-2026): ese `.d` deja fuera las cabeceras del sistema, y a Fusion le hacen falta todas. Así que la unidad se compila con `-MD` (el objeto sale idéntico), Fusion se queda con la lista completa y escribe el `.d` del build sin las cabeceras que están en los directorios de sistema del compilador (los de `cc -E -v`, más `-isystem` e `-idirafter`), con el mismo formato que GCC. Antes comprueba que ese formato rehace byte a byte el `.d` completo que escribió el compilador; si no (otro compilador u otra versión), el `.d` del build lo vuelve a escribir el preprocesador. Con `-nostdinc`, `--sysroot`, `-isysroot` o `-iprefix` tampoco se reescribe. En Git, los 518 `.d` y objetos salen idénticos a los de un build sin Fusion, con la caché vacía y llena. No se aplica con `-MG`.
    - Solo para unidades sin manifiesto (ni actual ni antiguo). Si la unidad ya se compiló y algo cambió, se preprocesa como siempre: así se encuentran los resultados guardados por su huella, como los que `fusion watch` compila nada más editar una cabecera.
    - Si algún fichero cambió en los 3 s anteriores (no hay manifiesto), la unidad se preprocesa después de compilarla y se guarda por su huella, pero solo si ningún fichero cambió desde que empezó la compilación; queda marcada para preprocesarse la próxima vez.
    - El candado que evita compilar dos veces la misma unidad (con `fusion watch`) se toma sobre la huella directa.
    - Las unidades que `fusion build` o `fusion watch` compilan por adelantado no usan el modo depend: llevan otros argumentos que la llamada del build, que solo las encuentra por la huella de su código preprocesado.
  - **Los fallos de caché de los builds repartidos se siguen preprocesando** (el código preprocesado es lo que viaja), salvo con la parte 4g (3.7). El resumen de `fusion build` dice cuántos aciertos fueron sin preprocesar.
  - **Lo que se gana (laboratorio, simulado):** con la caché del "X280" llena, Git tarda 5,1 s y 511 de 518 unidades salen sin preprocesar.

### 3.4 Medir la velocidad sin suponer nada del hardware

Cada equipo se mide con el mismo compilador que va a usar:

1. **Calibración:** al instalar un toolchain, cada nodo compila una unidad de referencia que va dentro del binario de Fusion y anota el tiempo. La relación entre equipos sale de la medida, no de ninguna tabla.
2. **Ajuste continuo:** cada unidad compilada da una medida real. Para cada nodo se guarda un **factor de velocidad** `f(n) = tiempo en n ÷ tiempo de referencia`, con una media que da más peso a lo reciente (peso 0,3). Si el dueño de un equipo empieza a usarlo, su factor sube solo.
3. **Coste de cada unidad:** si el fichero ya se compiló antes (misma ruta y opciones), se usa su tiempo anterior en unidades de referencia. Esto es clave: el tamaño engaña. `bcm.c` ocupa 5 veces más que otros, pero tarda 190 veces más. Para un fichero nuevo se estima por tamaño, con una relación aprendida en ese mismo proyecto.
4. **Red:** latencia y ancho de banda por nodo, medidos en cada envío.

### 3.5 Reparto: tiempo estimado de fin

Cuando llega una unidad `u`, para cada nodo `n` con el compilador instalado (incluido el propio equipo):

```text
libre(n)    = cuándo queda libre el primer hueco de n (según lo que tiene en marcha)
envío(n,u)  = tamaño comprimido(u) ÷ ancho_de_banda(n) + latencia(n)      (0 en local)
compilar    = coste(u) × f(n)
vuelta(n,u) = tamaño estimado del .o ÷ ancho_de_banda(n)                   (0 en local)

fin(n) = max(ahora, libre(n)) + envío(n,u) + compilar + vuelta(n,u)
```

Se asigna al nodo con menor `fin(n)`, **aunque tenga que esperar a que se libere un hueco**: muchas veces esperar a un equipo rápido es mejor que empezar ya en uno lento.

**Ejecución duplicada al final del build.** Cuando no quedan unidades esperando y un hueco está libre, se busca la unidad en marcha que más tardará en terminar. Si en ese hueco acabaría antes, con un margen del 20 %, se lanza una copia; vale el primer resultado y la otra se cancela. Como mucho una copia por unidad. Es seguro porque compilar lo mismo da siempre lo mismo.

**Fallos.** Si un Worker falla o se desconecta, la unidad se reasigna una vez y, si vuelve a fallar, se compila en local. Si una unidad tarda más del triple de lo estimado más 10 s, se lanza una copia en local. Un error del propio código (el compilador devuelve error) no es un fallo de Fusion: se devuelve tal cual.

**Varios builds a la vez.** El Master reparte sus huecos entre todos los builds. Primero van las unidades que alguien está esperando y después las anticipadas (sección 3.6).

**Por qué este algoritmo.** El reparto óptimo es NP-difícil y con `make` las unidades llegan de una en una, sin conocerse de antemano. "Tiempo estimado de fin" es el criterio clásico para planificar en línea con máquinas de distinta velocidad, y la ejecución duplicada es la solución de MapReduce para las tareas rezagadas. Cada decisión queda registrada y se puede explicar ("foo.c → n2: 2,1 s estimados frente a 14 s en n1").

**Implementación (crate `fusion-scheduler`).** Es el algoritmo puro, sin red ni reloj: recibe la hora y lo que pasó, decide y aprende. Lo prueba una simulación con nodos ficticios de distinta velocidad. Lo que se añadió o se concretó al implementarlo:

- **Unidad de medida:** la unidad de calibración cuesta exactamente 1. El factor de un nodo son los segundos que tardó en compilarla. Mientras no haya historial, el coste de una unidad nueva sale de su tamaño frente al de la unidad de calibración, y después de lo aprendido en el propio proyecto. Un nodo sin calibrar no recibe unidades.
- **Una cola por nodo, compartida por sus huecos**, como el grupo de trabajos de un Worker: cualquier hueco que se libera coge la primera unidad que espera.
- **Las colas van de la más larga a la más corta** (LPT): una unidad cara que llega tarde no espera detrás de las baratas para acabar la última del build.
- **Criterio:** la unidad va al nodo donde termina antes **lo último que ella toca**: ella misma y las unidades más cortas a las que adelanta en la cola, que retrasa. Las que ya se compilan no cuentan, porque no les afecta. Sin nadie a quien adelantar, es exactamente "tiempo estimado de fin". La primera versión elegía solo por el fin de la unidad nueva, y la simulación mostró que así un nodo lento acumulaba unidades que se colaban unas delante de otras.
- **Segundos builds, unidades por adelantado:** `make` pide las unidades en su orden, así que una unidad cara que pide al final termina la última, y eso ningún reparto lo arregla. Pero desde el segundo build se conocen las unidades y su coste. Al empezar, se colocan todas, de la más cara a la más barata, y cuando `make` pide una, el reparto la **adopta** en vez de compilarla otra vez. Si ya terminó, `fusion cc` la encuentra en la caché y ni pregunta. Es seguro por construcción: se compila lo mismo que compilaría el build (misma huella), y lo que el build no llega a pedir se cancela al final. Es la idea de "adoptar unidades en marcha" de la sección 3.6, aplicada al empezar cada build.
- **Coste del algoritmo:** cada nodo guarda su cola ya jugada sobre sus huecos (cuándo queda libre cada hueco y cuándo empieza cada unidad), así que añadir al final cuesta un paso, y la posición en la cola se busca por bisección. Colocar por adelantado 20 000 unidades y adoptarlas cuesta unos 0,2 s; antes, 22 s.
- **Exploración:** un nodo con un hueco libre y pocas medidas se evalúa como si pudiera ser hasta 2 veces más rápido de lo que se cree, y ese margen baja con cada medida (2, 1,5, 1,33…). Sin esto, un nodo cuya calibración salió demasiado lenta nunca recibiría unidades y nunca se corregiría. El precio está acotado: como mucho, una unidad va a un nodo algo más lento que el mejor.
- **Aprendizaje robusto:** el factor de velocidad se ajusta de forma multiplicativa, y cada medida cuenta como mucho como el doble o la mitad de lo esperado. Pesa 0,3 si el coste de la unidad se conocía y 0,2 si solo se había estimado por su tamaño. El error de esa estimación es el mismo en todos los nodos, así que la comparación entre ellos sigue siendo justa, y una calibración mala se corrige durante el primer build. Una sola unidad muy mal estimada (como `bcm.c`) apenas mueve el factor.
- **La red se mide, no se supone:** de cada envío sale su sobrecoste (el tiempo total menos el de compilar y el de espera), y una regresión por mínimos cuadrados, que da más peso a los envíos recientes, lo separa en latencia y tiempo por byte con cualquier mezcla de tamaños. La primera versión tomaba el primer envío como latencia y, si era grande, infravaloraba el ancho de banda. Mientras no hay medidas cuentan como cero, así que las primeras unidades sirven para medirla.
- **Empates:** gana el equipo que compila (sin envío ni riesgo) y, después, el nombre del nodo, para que la decisión sea repetible.

**Simulación** (tiempos reales iguales a los estimados; cota inferior = el mayor entre "la unidad más cara en el nodo más rápido" y "todo el trabajo repartido en toda la capacidad"):

| Nodos (segundos por unidad de referencia × huecos) | Todas a la vez | Primer build con `make -j` | Segundo build con `make -j` (por adelantado) | Cota inferior |
|---|---|---|---|---|
| 1 s × 16 + 10 s × 2 | 60,5 s | 96,3 s | 60,0 s | 60,0 s |
| 1 s × 4 + 1 s × 4 | 90,1 s | 133,8 s | 82,9 s | 82,5 s |
| 1 s × 2 + 2 s × 2 + 4 s × 2 | 201,4 s | 276,5 s | 189,0 s | 188,6 s |
| 3 s × 1 + 1 s × 8 | 80,0 s | 133,6 s | 79,4 s | 79,2 s |

Con 300 unidades de tamaños distintos más un fichero gigante que llega el último. Si se conocen todas a la vez, el resultado queda entre un 1 % y un 9 % por encima de la cota que ningún algoritmo puede batir. En el primer build con `make -j`, el gigante llega cuando ya no se puede adelantar y fija el tiempo, como se midió con AWS-LC. Desde el segundo build, con las unidades por adelantado, el resultado queda a menos de un 0,5 % de la cota. Con unidades iguales, el reparto es el óptimo: dos nodos iguales tardan el 50 % que uno. Con una calibración local 3 veces peor que la real, el primer build tarda 50,7 s frente a una cota de 50 s; sin exploración ni aprendizaje durante el build tardaba el doble.

**Calibración (implementada).** La unidad de referencia es código C que genera Fusion: determinista y sin `#include`, así que ya está "preprocesada" y es idéntica en cualquier distribución y biblioteca de C. Se compila exactamente como una unidad remota. En un Worker se envía como una unidad normal y el Master la reconoce por su contenido y guarda el tiempo por nodo y paquete del compilador (el más rápido visto). En el equipo que compila se mide en local y se recuerda por identidad del compilador. Cada medida es la más rápida de hasta 5 ejecuciones: se para cuando dos coinciden en un 10 %, o a los 5 s. `fusion unit calibrate --node N` mide los dos lados y los compara. Lo que se aprendió al medir:

- Las funciones no pueden ser `static`: GCC mete todas las que se llaman una sola vez dentro de la última, y una función gigante hace que el tiempo salte de forma imprevisible con el tamaño y con la versión de GCC (3,25 s con 200 funciones y 2,3 s con 400). Sin `static`, el tiempo crece de forma lineal y estable. Con 100 funciones son unos 0,5 s en el ASUS con GCC 13.
- Con batería y el perfil de energía de ahorro, el ASUS tarda unos 6 s de carga sostenida en alcanzar su velocidad: cada compilación tarda 1,6 s hasta que de golpe baja a 0,5 s. Ninguna regla de medida distingue esa meseta de una velocidad estable sin esperar mucho. Por eso la calibración es solo un punto de partida y el algoritmo la corrige con los tiempos reales, también durante el primer build.

**Reparto en el Master (implementado).** `fusion build` mira si hay un Master en marcha en el mismo equipo (su socket `build.sock` en el directorio de datos) y, si lo hay, se lo pasa a cada llamada al compilador. `--local` lo desactiva.

1. `fusion cc` prepara la unidad como en 4b (preprocesado con `-fdirectives-only`) y busca en la caché con una huella propia (`fusion-cc-key-1-directives-only`). Con `-g`, GCC anota en la información de depuración las opciones con las que compiló, así que ese objeto no es idéntico al de la compilación directa de 4a, y nunca comparten entrada. En un build repartido **todas** las unidades van por este camino, también las que se compilan aquí, para que el resultado no dependa de dónde se compiló. *Excepción desde la 5e.3 (12-12-2026):* en el equipo del Master, una unidad que nunca se compiló aquí se pregunta al Master **antes** de preprocesarla (mensaje `ask`, sin código). Si contesta que se compile aquí, se compila en modo depend, sin preprocesar, y queda guardada con la clave directa del build repartido; si va a un Worker, el Master pide el código (`send`) y la unidad sigue como siempre. Mientras el Master no conoce el tamaño típico de una unidad, pide el código antes de decidir. Un Master antiguo rechaza `ask` y la unidad se pregunta como antes. *Desde la 5e.6 (13-12-2026)* también se pregunta así desde otro equipo: contesta su propio Worker, sin preguntar al Master, y dice que se compile aquí si el paquete del compilador aún no llegó al Master o si la red tardaría más en llevar la unidad que compilarla aquí (con el tamaño de la última unidad, que aún no está preprocesada). Si no, pide el código y la reenvía como siempre. Con un Wi-Fi malo, preprocesar para luego compilar aquí costaba 295 s de CPU en un build de Git (un 30 % más); ahora 0,1 s. Un Worker antiguo rechaza `ask` y la unidad se preprocesa y se envía como antes. Las unidades que se compilan por adelantado tampoco preguntan así.
2. Si no está en la caché, abre un canal `Place` con el Master y le envía la unidad. El canal sigue abierto mientras dura la unidad. Si `fusion cc` se va (Ctrl+C, make muere), el Master cancela la unidad y libera su hueco.
3. La primera vez que el Master ve un compilador (por su identidad), lo empaqueta si no lo tenía, mide este equipo con la unidad de calibración y calibra los Workers conectados que aceptan unidades con esa arquitectura. Espera a esas calibraciones como mucho 30 s: un Worker más lento entra en el reparto cuando termina. Los que se conectan más tarde se calibran en segundo plano.
4. El Master coloca la unidad con `fusion-scheduler`. Si le toca esperar un hueco, espera. Si el elegido es este equipo, responde `CompileHere` y `fusion cc` compila y devuelve el tiempo que tardó, del que aprende el reparto. Si es un Worker, el Master le envía la unidad y devuelve el resultado, que `fusion cc` guarda en la caché.
5. Un Worker que falla o se desconecta queda excluido para esa unidad, que se coloca otra vez. Si falla en dos, se compila aquí. Un Worker que falla su calibración, o 3 unidades seguidas, queda fuera del reparto 60 s y después se vuelve a probar: si no, cada unidad perdería un viaje con él. Un error del código es la respuesta del compilador y se devuelve tal cual.

Nada de esto puede romper el build. Un compilador que no es GCC, opciones que un Worker rechazaría, un Master que no responde en 5 s o un socket abandonado por un Master que se cerró mal hacen que la unidad se compile aquí. Los huecos de este equipo son sus hilos lógicos; los de un Worker, los que anunció al registrarse (`cpu.logical_threads`). `make -j` limita cuántas unidades piden sitio a la vez, así que conviene un `-j` del orden de la suma de los huecos.

*Probado de extremo a extremo (`phase4c_distributed`) con Master y Worker en el ASUS y 36 unidades lanzadas a la vez: unas 16-20 se compilaron aquí y el resto en el Worker, los 36 objetos y sus `.d` son idénticos a los de un build sin Fusion, y el segundo build sale entero de la caché. Comprobado que el test falla si las llamadas al compilador no llegan al Master. Validado por Wi-Fi entre el ASUS y el X280; falta por cable.*

**Implementado el 06-12-2026:**
- **Por adelantado en el segundo build:** `fusion build` guarda por directorio del proyecto la lista de unidades con su coste y sus ficheros (`history/<sha256 del directorio>.json` en la caché, a partir de las líneas que escribe cada `fusion cc`). En un build repartido, las unidades caras que hay que recompilar (al menos el doble de la mediana y 1 s, con algún fichero más nuevo que su objeto) se lanzan nada más empezar como `fusion cc` con los mismos argumentos. Cada unidad en compilación tiene un cerrojo (`flock`) por clave de la caché: cuando `make` llega a ella, espera a que termine y usa el resultado. Nunca se compila dos veces.
- **Las copias de las rezagadas** y lo aprendido de cada nodo, guardado en disco, ya estaban en el Master. Un nodo que se desconecta deja de recibir unidades y copias en el acto.
- **Builds desde otros nodos:** ver sección 4.
- **E1:** con `FUSION_TIMINGS=1`, `fusion build` reparte el tiempo de las unidades en preprocesar, caché, espera al Master, compilar aquí, compilar en un Worker y el resto (red y cola).

### 3.6 Compilación anticipada

**Entradas.** Del último build, Fusion guarda cada unidad: directorio, comando, fuente, cabeceras de las que depende (del preprocesado) y su coste.

1. **Vigilar** con `inotify` los directorios del proyecto donde están los fuentes y las cabeceras.
2. **Esperar a que dejen de llegar cambios** (1 s sin eventos), para no compilar ficheros a medio guardar.
3. **Calcular las unidades afectadas** con el índice inverso "cabecera → unidades que la usan".
4. **Preprocesar cada una** con prioridad mínima del núcleo y comprobar la caché.
5. **Encargar las que falten, la más larga primero** (regla LPT): las largas son las que harían esperar. Se compilan en el equipo propio con prioridad mínima y en los Workers con sus límites de siempre. *Implementado con `nice 19` (lo permite cualquier usuario sin privilegios y en cualquier distribución); `SCHED_IDLE` y el peso mínimo de cgroup quedan como mejora si hace falta.*
6. **Al lanzar el build**, una unidad que ya se está compilando en segundo plano no se repite: el build espera a ese resultado. Si el fichero cambia mientras tanto, la huella deja de coincidir y la tarea se cancela.
7. **Se detiene con batería**, salvo que se configure lo contrario, y cuando un build en primer plano necesita los huecos.

**Por qué es correcto siempre:** un resultado anticipado entra en la caché con su huella y solo se usa si coincide exactamente. En el peor caso se pierde CPU en segundo plano.

*Implementado (06-12-2026) como `fusion watch`, a partir del historial de 3.5. Si el sistema se queda sin vigilancias de inotify, lo dice y explica cómo subir el límite. Mientras corre un `fusion build` (que mantiene un cerrojo propio) no empieza nada nuevo. Si un fichero se edita mientras su unidad se compila, esa tarea se descarta y se vuelve a encolar. Cada unidad compilada por adelantado informa de los ficheros que usa ahora, así que un `#include` añadido se vigila sin esperar al siguiente build. Test de extremo a extremo `phase4d_watch`: tras cambiar una cabecera, el build siguiente sale de la caché; editando y compilando enseguida varias veces, los objetos son siempre los del código actual.*

### 3.7 Trabajo de otros equipos en su tiempo libre (parte 4g)

Lo que a un equipo lento le falta en velocidad le sobra en tiempo: en 8 horas, un equipo con el 10 % de la potencia hace el trabajo de 48 minutos del rápido.

Para que pueda **preprocesar** él mismo, con resultados idénticos a los del equipo que compila, se le envía el árbol de cabeceras y fuentes por contenido: cada fichero se identifica por su hash y solo se envía lo que no tiene ya, como en la ejecución remota de Bazel. Esto permite:

- compilar en segundo plano, en otros equipos, las ramas y versiones nuevas del proyecto;
- quitar el cuello de botella del preprocesado cuando el equipo que compila es el lento.

**Implementado (07-12-2026): preprocesado remoto** (`fusion-build/src/tree.rs`) **y trabajo en segundo plano en otros equipos** (con `fusion watch`, más abajo).

- **Cuándo:** en un build repartido, una unidad que ya se compiló en el equipo (tiene manifiesto, 3.3) y que tiene algún fichero cambiado desde entonces, por ejemplo tras un `git pull`. Una unidad que nunca se compiló no se envía así: todavía no se sabe qué ficheros usa. Solo si el Master tiene algún Worker que acepte árboles (`CompileSupport.trees`, `CapacityReply.trees`).
- **Qué viaja:** en vez del código preprocesado, los ficheros que lista su manifiesto, con su contenido actual, los directorios de búsqueda que existen en el equipo y el directorio de trabajo. Todo va empaquetado como si fuera el código de la unidad, así que se comprime contra una referencia (protocolo 5): las unidades de un proyecto comparten casi todas sus cabeceras. Los árboles tienen su propia referencia, separada de la del código preprocesado, que no se le parece. Cuando una unidad, comprimida contra ella, pasa de 32 KB (trae muchas cabeceras nuevas), lo enviado es el árbol seguido de los ficheros de la referencia anterior que no trae (`tree::grow`, hasta 8 MiB). Esa parte el Worker no la desempaqueta y solo sirve de referencia, así que cada cabecera viaja una vez. Se hace en los dos saltos. No hace falta un almacén por contenido ni una ida y vuelta para preguntar qué falta. Con Git desde el X280, cada unidad sube 3,6-5 KB.
- **Más unidades en marcha:** como el equipo ya no preprocesa, `fusion build` propone `$FUSION_JOBS` = 1,5 veces las plazas cuando hay Workers que aceptan árboles. Medido en el X280 (4 hilos, Wi-Fi): 17,6 s con 1,4-1,6 veces frente a 21,7 s con 1 vez. Sin árboles, más unidades no ayudan.
- **Cuándo compensa:** cuando el equipo que lanza el build es el que va lento preprocesando. Con Git desde el X280 lo es, y los árboles ganan. Con AWS-LC desde el X280, las unidades son pequeñas (se compilan en unos 90 ms) y preprocesar en el Worker casi dobla el tiempo de cada una (168 ms frente a 90 ms de mediana), así que es un 10-15 % más lento que sin árboles. Se probó una regla que solo envía árboles cuando todos los núcleos del equipo están preprocesando: quedó en medio en los dos proyectos (peor que siempre árboles en Git, peor que sin árboles en AWS-LC) y se retiró. También se probó que el Master devolviera al equipo los árboles que tendrían que esperar plaza en un Worker: el Worker casi nunca está lleno (en AWS-LC devolvió 24-31 de 240, y más en Git, donde los árboles ganan), así que tampoco se quedó. Lo que pierde en AWS-LC es la latencia de cada unidad (unos 40 ms más en el Worker: 4 ms desempaquetar, 30 ms `gcc -E` en el sandbox, 3 ms limpiar), no la carga. *Actualizado el 13-12-2026 (5e.4):* tras las mejoras de la 5e.3, desde el X280 los árboles ya empatan en AWS-LC (20,3 s frente a 20,4 s sin árboles) y ganan en Git (24,1 s frente a 28,1 s). Una tercera regla, árbol solo si la unidad tardó más de 150 ms la última vez, perdió en los dos (22,4 y 27,5 s) y se retiró: los árboles van siempre que se puede.
- **En el Worker:** desempaqueta el árbol y ejecuta el preprocesador del equipo que compila (el mismo paquete del compilador) en el sandbox, con el paquete y el árbol montados como un solo sistema de ficheros, en las mismas rutas y en el mismo directorio. Después compila el resultado como cualquier unidad. El tiempo de preprocesar cuenta en el tiempo de la unidad, que es lo que el Master aprende de cada Worker. Devuelve el `.o`, el SHA-256 del código compilado, los ficheros de sus marcas de línea y el `.d`.
- **Por qué el resultado es el mismo que en el equipo, o ninguno:**
  - El Worker solo ve los ficheros enviados y el paquete del compilador. Puede encontrar menos ficheros que el equipo, nunca otros. Si la unidad ahora necesita uno que no se envió, el preprocesado falla allí y se hace en el equipo.
  - Encontrar menos no puede cambiar qué fichero toma un `#include` ni qué responde `__has_include`. Todo `#include` que se ejecuta está en el texto de un fichero enviado (quien lo incluye se usó, así que se envía), así que se conoce su nombre. Ese nombre se busca en los directorios del comando y del compilador y, si va entre comillas, también junto al fichero que lo incluye.
    - Un `#include`: un fichero de ese nombre en el equipo que no se envió solo estorba si también se envió otro con ese nombre. Si no se envió ninguno, el Worker no encuentra nada y falla. Si estorba, la unidad no se envía así.
    - Un `__has_include`: no puede existir en el equipo ningún fichero de ese nombre sin enviar, porque su sola existencia cambia la respuesta.
    - Un `#include` con el nombre en una macro (Git tiene uno en `sha1dc/sha1.h`) cuenta como todos los nombres que tienen los ficheros enviados desde donde busca su fichero.
    - Un `__has_include` con el nombre en una macro, `#embed` o las macros de tiempo descartan la unidad.
    - Un nombre con `.` o `..` (`#include "../x.h"`, frecuente en AWS-LC) se busca en cada directorio con la ruta normalizada. Si escrito tal cual no es el mismo fichero (un enlace simbólico por medio), la unidad no se envía así (test `dot_paths_are_sent_plain_unless_a_symlink_makes_them_another_file`). Antes se descartaban: en AWS-LC solo 55 de 305 unidades iban como árbol, ahora 240.
    - Límite conocido: una macro que se expande a un nombre con `..` no se modela (como el modo directo no ve una cabecera que solo buscaba un `__has_include`).
    - En Git, las primeras versiones de la comprobación descartaban todas las unidades. Contaban como directorio de búsqueda la carpeta de cada fichero para cualquier nombre (`bits/byteswap.h` frente a `/usr/include/byteswap.h`), los `#include` dentro de un `#if` inactivo y la inclusión por macro de `sha1dc/sha1.h`. Afinarla no ha relajado la seguridad: cada caso que deja pasar es uno en el que el Worker, o encuentra el mismo fichero, o falla.
  - El Worker solo puede haber usado ficheros enviados. Si usó otro (por ejemplo una cabecera del paquete del compilador), el resultado se descarta.
  - Cada fichero se lee entre dos `stat` iguales y con su última modificación al menos 3 s antes. El manifiesto que se guarda después exige esos mismos estados, así que el `.o` nunca queda guardado con un contenido del que no salió.
- **Clave de caché:** la de los builds repartidos usa ahora el SHA-256 del código (versión `fusion-cc-key-2-directives-only-sha256`), para poder calcularla con lo que devuelve el Worker. Las entradas repartidas anteriores dejan de usarse una vez.
- **Lo que no hace:** la caché compartida del Master no guarda estas unidades (su resultado lleva datos que no guarda), no se hacen copias de ellas y no van a Workers que no acepten árboles. Un Master, un relé o un Worker anteriores no dicen que aceptan árboles y nunca los reciben.
- **En segundo plano (`fusion watch`):** tras un `git pull`, `fusion watch` (3.6) envía las unidades afectadas como árboles, así que los Workers hacen todo el trabajo y este equipo solo recoge los ficheros. Tres detalles lo hacen útil:
  - **Archivado como lo pedirá el build.** Una unidad anticipada se compila con otra salida y sin `.d`, así que su clave directa no es la del build. Por eso `fusion watch` pasa a `fusion cc` las opciones del build (`FUSION_AHEAD_OF`): el árbol se envía con ellas, y el objeto y el manifiesto (con el `.d` que el Worker devuelve) se guardan con la clave del build, sin escribir nada en el directorio del build. El build los encuentra sin preprocesar.
  - **Espera a que los ficheros estén quietos** 3,25 s (en vez de 1 s): un fichero cambiado hace menos de 3 s no viaja en un árbol.
  - **Tantas unidades a la vez como un build** (`$FUSION_JOBS`), no los hilos de este equipo.
  - Si el Master dice que una unidad se compile aquí, se compila con sus propias opciones y el build la vuelve a enviar como árbol (atajo anotado en el código).
- **Atajo:** en el Worker, el preprocesado se ejecuta antes de entrar en el cgroup del trabajo (en el sandbox y con el límite de tiempo de preparación, no con los límites del trabajo).
- *Test de extremo a extremo `units_with_a_changed_header_are_preprocessed_on_the_worker`: tras cambiar una cabecera, las unidades se preprocesan en el Worker con los mismos `.o` y `.d` que sin Fusion. Con una cabecera nueva que tapa a la anterior no se envía nada, y con un `#include` de un fichero no enviado el Worker no puede y se preprocesa en el equipo. Sin la comprobación de las cabeceras que tapan a otras, el test falla.*

---

## 4. Protocolo (versión 5)

Gracias a D1, los nodos que hablan la versión 2 siguen funcionando y nunca reciben unidades. La versión 3 añade las unidades de compilación. La 4 añade la conservación de trabajos durante un corte (R5): el Worker los mantiene hasta 120 s y, al reconectar, dice cuáles conserva y entrega los resultados de los que terminaron. La 5 añade las unidades comprimidas contra otra anterior.

- **`compile_unit`:** identificador del toolchain, opciones, código preprocesado comprimido (zstd) y prioridad (primer plano o anticipada). Resultado: `.o` comprimido, mensajes del compilador, código de salida y tiempo de compilación (alimenta el algoritmo 3.4).
- **Datos grandes:** en trozos, sin el límite de 4 MB por mensaje de gRPC.
- **Toolchains:** el equipo que compila sube su toolchain al Master por contenido, y cada Worker lo descarga la primera vez y lo verifica con SHA-256.
- **Peticiones de compilación:** en el equipo del Master, `BuildService` en un socket Unix (`build.sock` en su directorio de datos, permisos `0600`), que atiende `fusion unit compile` y los builds. **Desde otro nodo**, `fusion build` usa el socket local de su Worker (`worker-build.sock`, `0600`), y el Worker pasa las peticiones a `RemoteBuildService`, en el puerto de nodos del Master, por su conexión mTLS. El Master identifica el nodo por su certificado y mira la tabla `build_permissions` (`fusion nodes allow-build` / `deny-build`). El paquete del compilador del nodo se sube una vez (`ToolchainPresence` y luego `ToolchainUpload`, como mucho 1 GiB por paquete y 8 GiB en total). *Desde la 5e.6 (13-12-2026)* se sube en segundo plano: las unidades lo esperan como mucho 5 s desde que empezó y luego se compilan en el equipo. Antes todas esperaban la subida: con un Wi-Fi malo (31 MB que se cortaban y volvían a empezar) un build de Git se quedó 27 minutos parado y se guarda en `toolchains/received/`, que nunca se usa para los builds del propio Master. Cada nodo cliente tiene su planificador (clave `paquete@nodo`) y nunca recibe como Worker sus propias unidades. No hace falta una versión nueva del protocolo: un Master anterior responde `Unimplemented` y el build se compila en el equipo.
- **Las unidades no se guardan en la base de datos de trabajos:** son cortas y muchas, y alguien espera su resultado. Viajan por el mismo canal que los trabajos, con un identificador propio, y si el Worker se desconecta, quien esperaba recibe el error al momento.
- **Quién puede ayudar** (campos añadidos sin cambiar la versión; los binarios anteriores los ignoran):
  - `CompileSupport.machine`: hash del `machine-id` del Worker. Un Worker en la máquina del Master no recibe unidades de los builds del propio Master.
  - `CompileSupport.slots`: cuántas unidades compila a la vez dentro de su límite de CPU.
  - `CompileHere.alone`: nadie más puede ayudar a ese build. Desde otro nodo no vuelve a preguntar durante 10 s. *Desde la 5e.6 (13-12-2026)*, lo que el Worker de ese nodo manda compilar en el equipo (nadie ayuda, la red es lenta o va llena, el paquete aún no llegó) espera un turno de ese Worker: tantos como hilos puede usar, contados como `nproc` (la biblioteca estándar de Rust redondea hacia abajo una cuota de CPU: 1 en un contenedor de 1,4 CPU). Sin turnos, `make -j16` con red mala lanzaba 16 compiladores en un equipo de 4 hilos. En el equipo del Master sigue esperando turno (5e.3): su `make -j` cuenta también a los Workers y sin turnos lanzaría el doble de compiladores que hilos. La unidad devuelve el turno al acabar el compilador, antes de guardar manifiesto y caché. El equipo del Master se da un turno menos que hilos (15 de 16): ese hilo queda para el trabajo de Fusion fuera de los turnos (arrancar cada llamada, el papeleo, preprocesar lo que sale, el Master); con todos compilando, ese trabajo frenaba a los compiladores un 8 %.
- **Versión 5: unidades comprimidas contra otra anterior** (`CompileUnit.source_base` y `keep_as_base`). Las unidades de un proyecto repiten casi todo su contenido (las mismas cabeceras). Quien envía marca una unidad para que el receptor la guarde (hasta 8 por emisor, de 8 MiB como mucho). Cuando sabe que llegó, comprime las siguientes con zstd usando esa como referencia (`ref_prefix` y *long distance matching*). Con unidades reales de Git, 640 KB pasan a 128 KB por unidad, por unos 10 ms. Se usa en los dos saltos, del equipo que compila al Master y del Master al Worker. Si el receptor ya no tiene la referencia (se reinició), responde `unknown reference unit` y la unidad se reenvía sola. Los nodos de la versión 4 o anteriores reciben las unidades como siempre.
- **Conexión propia para los builds:** el relé del Worker abre una segunda conexión mTLS al Master (mismo certificado y la misma CA) solo para las unidades, de modo que los latidos y el canal de trabajos no esperan detrás de megabytes de unidades en una red lenta. En el laboratorio, esa cola cortaba la conexión. Si no puede abrirla, usa la de siempre y lo dice.
- **La velocidad de la red la mide el Master:** cuenta solo lo que tarda en *recibir* las unidades de cada nodo, no lo que tarda después en abrirlas (en una máquina ocupada eso parecería una red lenta). Como muchas unidades comparten la red a la vez, divide los bytes recibidos entre el tiempo con alguna unidad llegando, no los de cada unidad entre su propio tiempo. Con cable, eso daba 1–12 MB/s en vez de los GB/s reales. Lo dice en la cabecera `fusion-link-bytes-per-second` de cada respuesta. La velocidad **baja rápido y sube despacio**: dos muestras seguidas por debajo de la mitad se toman tal cual (la mejor de las dos), porque una red que empeora (cable desenchufado, Wi-Fi peor) debe notarse antes de que se acumulen unidades en ella; una sola muestra lenta es un pico de retardo, que en Wi-Fi hay muchos, y solo cuenta en la media. Una red que mejora se cree poco a poco. En el laboratorio (simulado), la primera build tras pasar a Wi-Fi malo bajó de 84 s a 67 s.
- **Enviar o compilar aquí** (relé del Worker):
  - Con esa velocidad, antes de enviar una unidad el relé estima cuándo llegaría, detrás de los bytes que ya van por delante.
  - Si tardaría más que compilarla en el equipo (tiempo de calibración), se compila en el equipo. Cada 5 s se envía una de todos modos, sola en la red, para seguir midiendo.
  - Además, una ventana AIMD limita las unidades en vuelo (empieza en 64, máximo 256): crece con cada resultado rápido y se reduce a la mitad, como mucho una vez por segundo, cuando un viaje tarda más del doble de lo que costaría compilar en el equipo.
  - Con esa misma velocidad y lo que cuesta comprimir, el relé decide si comprime contra otra unidad. Con cable solo comprime una de cada 16, para seguir midiendo.
  - En el laboratorio, con el Wi-Fi malo, la ventana sola dejaba amontonarse docenas de unidades: 15 s de espera por unidad y 411–514 s por build. Con la estimación son 60–66 s, lo mismo que el equipo solo.
- **Sin comprimir para un Worker en la máquina del Master:** no hay red que ahorrar, solo CPU que gastar (en el laboratorio, ~0,3 s por build de Git).
- **Caché compartida en el Master:** el Master guarda los resultados correctos que devuelven los Workers (`shared-cache/`, como mucho 2 GiB) con una huella que calcula él mismo (versión de Fusion, toolchain, compilador, opciones y código), así que ningún cliente puede envenenarla. Una unidad que ya compiló cualquier equipo vuelve al momento sin ocupar a ningún Worker. El resumen de `fusion build` dice cuántas salieron de ahí.
- **`Capacity`** (en `BuildService` y `RemoteBuildService`): cuántas unidades pueden compilar a la vez el equipo que lanza el build y los Workers que pueden ayudarle. `fusion build` lo dice y lo pasa al build en `$FUSION_JOBS` (`make -j$FUSION_JOBS`). Un Master anterior responde `Unimplemented` y se usan los hilos del equipo.
- **Medido y descartado:**
  - Con nadie ayudando, usar el camino local (`--local`) en vez del repartido es más lento: 71,4–71,8 s frente a 67,1–67,5 s en el laboratorio.
  - Preguntar a la caché del Master por la huella antes de enviar la unidad no compensa. En una red tan lenta que valdría la pena, bajar el objeto (~100 KB) ya tarda más que compilarlo. En una red buena, el Master ya consulta su caché antes de compilar.
  - Comprimir los objetos devueltos contra otro anterior no gana nada con objetos reales de Git (729,8 KB frente a 730,6 KB por 2,2 MB): el código máquina y la información de depuración son distintos en cada fichero. Subir del nivel 1 al 3 de zstd ahorra un 5 % y cuesta un 33 % más de tiempo.
- **D2:** el inicio de cada trabajo lleva la versión de Fusion del Worker, la versión declarada del tipo de trabajo y el SHA-256 del programa; el Master los guarda con el trabajo.
- **S1:** el Master copia su base de datos con la API de backup de SQLite cada día (guarda 7) y antes de cada cambio del esquema (`PRAGMA user_version`); `fusion master backup` y `restore`.

---

## 5. El mismo compilador en todos los nodos

- **`fusion toolchain pack`** empaqueta el compilador del equipo que compila: el driver, `cc1`/`cc1plus`, `as` (GCC) o el binario de `clang`, sus bibliotecas según `ldd`, **el cargador dinámico y la glibc**. No incluye cabeceras: el código llega preprocesado.
- **En el Worker** se ejecuta con ese paquete como raíz, así que funciona aunque el Worker tenga otra glibc o musl. Solo se comparte el núcleo Linux.
- **Sandbox:** bubblewrap sin red (`--unshare-all`), raíz de solo lectura y un único directorio temporal, dentro del cgroup del trabajo. Sin `/proc`: el compilador no lo necesita, mostraría los procesos del Worker y los contenedores (Docker, Podman, LXC) suelen prohibir montarlo. Al arrancar, el Worker prueba un sandbox con los mismos espacios de nombres y montajes que una unidad real, para no ofrecer un sandbox que luego falle en cada unidad.
- **Rutas del paquete:** GCC puede dar rutas con `..` (`/usr/bin/../libexec/…/cc1`) si está fuera de su prefijo, o una ruta absoluta para `as` si se configuró con `--with-as`. El paquete guarda las rutas normalizadas, y `as` tanto en `/usr/bin/as` como en su ruta absoluta.
- **Cargador dinámico:** se guarda en la ruta exacta que pide cada binario en su cabecera ELF (`PT_INTERP`), que es la que usa el núcleo. `ldd` puede mostrar otra ruta para el mismo fichero: en Arch, `/lib64/ld-linux-x86-64.so.2 => /usr/lib64/…`, y `/lib64` es un enlace que el sandbox no tiene.
- **Sin espacios de nombres de usuario** (núcleos endurecidos, algunas distribuciones antiguas o restringidas): el Worker lo explica al arrancar y al Master, y no acepta unidades. *Una alternativa sin sandbox (`--allow-unsandboxed-compile`) queda pendiente: el compilador enviado necesita su propio cargador dinámico y sus bibliotecas en sus rutas absolutas, y eso es justo lo que da el sandbox. Hacerlo sin él exige reescribir las rutas de los binarios; se estudiará si hace falta.*
- **Arquitectura:** el paquete guarda su arquitectura; un Worker de otra la rechaza con un mensaje claro.
- **Activación:** el dueño del Worker lo activa con `fusion worker join --compile-units`, siguiendo el modelo de `--allow-unlimited`.
- **Cómo se preprocesa para otro equipo (medido con GCC 13 y 16):** con `-E` normal, la información de depuración cambia, porque las columnas de las macros expandidas se desplazan. Por eso se usa `-E -fdirectives-only`, que resuelve los `#include` pero deja las macros sin expandir, y se compila con `-fpreprocessed -fdirectives-only`:
  - el código máquina y la información de depuración son los mismos que al compilar el fuente;
  - con `-g`, la única diferencia es que GCC anota `-fdirectives-only` entre las opciones usadas (ninguna con `-gno-record-gcc-switches`);
  - en un build repartido, todas las unidades, también las locales, usan este mismo método, así que el resultado no depende de dónde se compile;
  - las unidades con macros en la depuración (`-g3`) se compilan siempre en local;
  - también las que piden código para la CPU del equipo (`-march=native`, `-mcpu=native`): otro nodo compilaría para la suya. Comprobado el 08-12-2026: sin esta regla, un build en el X280 recibía del ASUS objetos con instrucciones AVX-512 (24 de 25, también desde la caché del Master) y el programa se caía con `Illegal instruction`; con ella, las 25 unidades se compilan en el X280 y el programa funciona. `-mtune=native` no cambia qué instrucciones se usan y se sigue repartiendo.
- **Comprobado en Pop!_OS 24.04:** el GCC 13.3 del sistema (15 ficheros, 74 MB, 31 MB comprimidos) se ejecuta en bubblewrap con solo su paquete como sistema de ficheros y da **objetos idénticos byte a byte** a los de una compilación local de la misma unidad, también con `-g`.
- **Con GCC 12 o anterior y `-g`** (comprobado el 08-12-2026 con gcc-12 del X280 compilando en el ASUS): el código es idéntico, pero la información de depuración no, porque esas versiones anotan en `DW_AT_producer` las opciones de la compilación, incluida `-fdirectives-only`, que la unidad repartida necesita. GCC 13 ya no la anota.

---

## 6. Compatibilidad con distribuciones

| Requisito | Para qué | Si falta |
|---|---|---|
| `gcc` o `clang` | Compilar | Sin él no hay nada que compilar |
| `inotify` (todo Linux) | Compilación anticipada | Sin anticipación; la caché y el reparto funcionan |
| cgroups v2 + systemd | Límites en los Workers (Fase 3b) | El Worker lo avisa; sin límites solo con `--allow-unlimited` |
| bubblewrap + espacios de nombres de usuario | Sandbox | Sin unidades remotas en ese Worker, salvo `--allow-unsandboxed-compile` |
| Misma arquitectura que el toolchain | Unidades remotas | Ese Worker no recibe unidades de ese toolchain |

- **CI:** una matriz de contenedores (Debian, Ubuntu, Fedora, Arch, openSUSE y Alpine) compila Fusion y ejecuta todos los tests con el compilador de cada distribución, **sandbox incluido**: los contenedores se lanzan con permiso para crear espacios de nombres y `FUSION_REQUIRE_SANDBOX=1` hace que los tests del sandbox fallen en lugar de saltarse.
- **Publicación:** un binario estático (musl) en GitHub Releases, sin dependencias.
- En la documentación habrá una tabla de "probado en" que se actualiza con cada prueba real.

---

## 7. Seguridad

- Las unidades de compilación son **opcionales**: el dueño del Worker las activa con `--compile-units`. El Worker comprueba además cada unidad: solo opciones del compilador, ninguna que nombre ficheros, cargue código (`-fplugin`, `-B`, `-specs`, `@fichero`) o escriba salidas extra.
- **Lanzar builds desde un nodo que no es el Master** requiere permiso explícito en el Master (`fusion nodes allow-build <nodo>`). Sin él, solo el equipo del Master lanza builds.
- **Unidades remotas:** sandbox sin red, cgroup con límites, usuario sin privilegios y lista de opciones prohibidas (sección 3.1).
- **Toolchains:** se verifican por hash y solo se aceptan del Master emparejado (mTLS).
- **La caché local** es del usuario (permisos `0700`). Una entrada solo se usa si su huella coincide: aunque alguien escribiera en ella, solo afectaría a ese usuario.

---

## 8. Plan por partes

Cada parte termina con tests automáticos, documentación y una validación en equipos reales antes de pasar a la siguiente.

| Parte | Contenido | Tests automáticos | Validación en equipos |
|---|---|---|---|
| **4a** | `fusion cc` (clasificación 3.1, huella 3.2), caché local 3.3, `fusion build` con disfraz de `PATH`, `fusion cache stats/clear`. Funciona sin Master | Clasificación; huella; caché concurrente y límite de tamaño; de extremo a extremo con un proyecto C: objetos idénticos con y sin Fusion, aciertos tras `make clean`, cambiar una cabecera **nunca** reutiliza un `.o` antiguo, dependencias `-MD` iguales, errores y avisos | Compilar Git con `fusion build`, `make clean` y volver a compilar; medir los tiempos |
| **4a.2** | Matriz de CI por distribuciones | La propia matriz | — |
| **4b** | Paquete del compilador (`fusion toolchain pack`), almacén en el Master y `GetToolchain`, sandbox en el Worker (`--compile-units`), protocolo 3 con unidades de compilación y `fusion unit compile --check` | Empaquetado determinista; instalación verificada por hash; rutas que no escapan; sandbox con el mismo `.o` que en local; de extremo a extremo con Master y Worker (con sandbox, o comprobando la explicación sin él) | Una unidad de un equipo compilada en el otro, con distinta versión de GCC instalada |
| **4c** | Calibración de cada nodo (3.4), reparto 3.5 en el Master (crate `fusion-scheduler`), sesiones de build desde cualquier nodo con permiso, fallos y reasignación | Simulación del algoritmo con nodos ficticios de distinta velocidad; de extremo a extremo con 2 Workers locales | Git y AWS-LC desde cada uno de los dos equipos, por cable y por Wi-Fi |
| **4d** | `fusion watch`: compilación anticipada 3.6 | Editar una cabecera → el build siguiente acierta en la caché; editar a mitad → nunca un resultado viejo | Ciclo editar-compilar real |
| **4e** | Robustez: cortes a mitad del build, D2 (versión de Fusion y toolchain en cada unidad), S1 (copia de la base de datos del Master) | Matar un Worker a mitad del build: termina bien | Cortar el cable a mitad del build |
| **4f** | Banco de pruebas (sección 9) y documento de resultados | — | Las medidas |
| **4g** | Árbol de ficheros por contenido: preprocesado remoto y trabajo en el tiempo libre de otros equipos (3.7) | Preprocesado remoto idéntico al local | Build tras `git pull` con trabajo previo de otro equipo |

---

## 9. Banco de pruebas

- **Dos proyectos de referencia**, a una versión fija:
  - **Git**: muchos ficheros parecidos;
  - **AWS-LC**: dominado por un fichero gigante.
- **Situaciones:**
  1. Desde cero.
  2. Tras `make clean`.
  3. **Repetición del historial real:** ir commit a commit, esperar un tiempo fijo (0, 5 y 30 s) y compilar. Así se miden ediciones reales, no inventadas.
- **Medidas:** tiempo de espera del usuario (mediana de 3), CPU usada en cada equipo, aciertos de caché y, por unidad, el desglose E1: preprocesar, huella, envío, espera, compilar y vuelta.
- **En los equipos que haya**, sin depender de un modelo concreto. El script imprime la CPU y la memoria de cada nodo junto a los resultados.
- Los resultados se publican tal cual en `docs/`, sean buenos o malos.

*Implementado en `bench/bench.sh` (06-12-2026): situaciones 1 y 2 con y sin caché, y repartido si hay Master; el desglose E1, con `FUSION_TIMINGS=1`. La repetición del historial real (situación 3) aún no está en el script. Resultados en [resultados-compilacion.md](resultados-compilacion.md). Desde el 08-12-2026 cada ejecución repartida añade un `#define` con un valor nuevo a una cabecera común (y la restaura al final): antes, desde la segunda ejecución, las unidades salían de la caché compartida del Master y la mediana no medía compilaciones. Los resultados publicados no se vieron afectados, porque esa caché se vació a mano en cada ronda.*

*`bench/net-battery.sh` (08-12-2026), para comparar Wi-Fi y cable: desde el equipo del Master, ejecuta en el otro equipo el enlace (ruta, ping, datos de la Wi-Fi), `bench.sh git`, builds repartidos con el Worker del Master ocupado a mitad (alternando con builds tranquilos, con medianas), los bytes por la interfaz y, si se pide, un cambio de punto de acceso a mitad de un build; mientras tanto guarda cada segundo las estadísticas de la radio de los dos equipos.*

---

## 10. Riesgos

| Riesgo | Mitigación |
|---|---|
| Reutilizar un `.o` incorrecto | Huella con el código preprocesado, el compilador y todas las opciones; tests específicos de "cambio de cabecera" |
| La anticipación molesta al usuario | `SCHED_IDLE`, peso mínimo de cgroup, pausa con batería y cuando un build la necesita |
| Proyectos con un fichero gigante | Solo lo resuelven la caché y la anticipación; el banco de pruebas lo muestra honestamente |
| Un sistema sin sandbox | Detección y mensaje claro; alternativa explícita |
| Muchos ficheros vigilados | Se detecta el límite de `inotify` y se explica cómo subirlo |
| Diferencias de avisos al compilar `.i` en remoto | Documentado; el código generado no cambia |

---

## 11. Lo que se espera ganar

Valores de AWS-LC medidos o calculados a partir de medidas en el ASUS. Se confirmarán en 4f.

| Situación | Sin Fusion | Con Fusion |
|---|---|---|
| Primer build desde cero en el equipo rápido | 16,9 s | 16,9 s (0 %: límite físico) |
| Tras `make clean`, cambio de rama, deshacer… | 16,9 s | ~1 s (−94 %) |
| Editar y compilar cuando la anticipación ha terminado | hasta 16,9 s | ~0,5–1 s (−94 % a −97 %) |
| Equipo lento con ayuda de uno rápido, desde cero | límite: su potencia | de 4 a 5 veces más rápido según la relación de potencias medida; más con 4g |
| Proyectos con muchos ficheros parecidos y más equipos | potencia de un equipo | crece con la potencia total, hasta que preprocesar se convierte en el límite (unas 6 veces la del equipo que compila, sin 4g) |
