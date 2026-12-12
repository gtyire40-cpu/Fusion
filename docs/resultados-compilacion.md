# Resultados de la compilación con Fusion

*English: [en/compilation-results.md](en/compilation-results.md)*

Mediciones reales con `bench/bench.sh` (parte 4f). Se publican tal como salen, buenas o malas. Cada caso es la mediana de 3 ejecuciones, siempre después de `make clean`.

## Git 2.47.1 en un solo equipo (06-12-2026)

- **Equipo:** ASUS TUF A16, AMD Ryzen 7 260 (16 hilos), 30,6 GiB de memoria, Pop!_OS 24.04 LTS, GCC 13.3.0.
- **Build:** `make -j16 NO_CURL=1 NO_OPENSSL=1 NO_EXPAT=1 NO_TCLTK=1 NO_GETTEXT=1`, con 518 unidades de compilación.
- **Fusion:** binario de release de este repositorio, sin Master en marcha.

| Caso | Tiempo (mediana) | CPU del equipo (mediana) |
|---|---|---|
| Sin Fusion | 10,95 s | 128,2 s |
| Fusion en este equipo, caché vacía | 12,72 s | 149,2 s |
| Fusion en este equipo, caché llena | 3,47 s | 28,0 s |

**Qué dicen estos números:**

- **Caché vacía:** con la caché vacía, Fusion cuesta un 16 % más de tiempo y de CPU. Para calcular la huella de cada unidad la preprocesa una vez, y luego la guarda en la caché.
- **Caché llena:** con la caché llena, el build tarda 3,2 veces menos y usa 4,6 veces menos CPU. Las 518 unidades salen de la caché; el tiempo que queda es preprocesar, enlazar y los pasos de `make` que no compilan.
- **Rentabilidad:** la caché compensa a partir del segundo build del mismo código, por ejemplo al cambiar de rama y volver o después de `make clean`.

**Los casos repartidos** están en las secciones siguientes, por Wi-Fi (X280) y por cable (T410).

## Primera prueba repartida entre dos equipos, por Wi-Fi (06-12-2026)

- **Equipos:** el ASUS (Master) y un ThinkPad X280 con Linux Mint 22.3 (Worker), por Wi-Fi: 200 ms de ping medio y un 6,7 % de pérdidas.
- **Versión:** commit `544c5c3`. **Build:** Git 2.47.1, 518 unidades.

| Caso | Sin Fusion | Repartido |
|---|---|---|
| Build lanzado desde el ASUS | 14,4 s | 15,2 s |
| Build lanzado desde el X280 | 90,2 s | 189,5 s |

**Qué dicen estos números:**

- **Desde el ASUS:** el X280 solo recibió 4 unidades, y 2 de ellas las ganaron copias en el ASUS. Con esa red, el X280 no podía ayudar.
- **Desde el X280:** el ASUS no tenía Worker, así que no compiló nada. Las 518 unidades se compilaron en el X280, pero antes cada una preguntó al Master por el Wi-Fi (840 ms de mediana). Por eso tardó el doble.
- **No se demostró ninguna mejora.** Los cambios que vinieron después (no preguntar al Master si nadie puede ayudar, Worker en la máquina del Master, la red medida y las unidades comprimidas) se midieron en el laboratorio de la sección siguiente. Se repitió el 07-12-2026 con un Worker en el ASUS y una red estable (sección siguiente).

## Git repartido desde el X280, por Wi-Fi (07-12-2026)

- **Equipos:**
  - ASUS: Master y un Worker (`asus-worker`, 15 unidades a la vez).
  - X280: Intel Core i3-8130U (4 hilos), 7,5 GiB de memoria, Linux Mint 22.3, GCC 13.3.0. Lanza los builds con `fusion nodes allow-build`.
- **Red:** Wi-Fi, con el X280 fijado a un nodo de la malla y sin ahorro de energía; 4-40 ms de ping.
- **Versión:** commit `7fd779e`, más el arreglo de la medida de la red en la última tabla.
- **Build:** Git 2.47.1, 518 unidades. `bench/bench.sh` con `RUNS=3`, `-j4` sin repartir y `-j20` repartido.

| Caso (desde el X280) | Tiempo (mediana) | CPU del X280 (mediana) |
|---|---|---|
| Sin Fusion | 97,46 s | 385,5 s |
| Fusion en este equipo, caché vacía | 146,45 s | 580,4 s |
| Fusion en este equipo, caché llena | 8,74 s | 31,1 s |
| **Fusion repartido, caché vacía** | **24,22 s** | — |

**El caso repartido** es la mediana de 3 rondas limpias (23,20, 25,35 y 24,22 s). En cada ronda se reiniciaron el Master y los Workers, con la caché compartida vacía. Las 518 unidades se compilaron en el ASUS. El programa resultante funciona. El banco de pruebas dio primero 132,0 s; la explicación está más abajo.

**Qué dicen estos números:**

- **Repartido:** 4 veces más rápido que sin Fusion. Es la primera vez que el reparto acelera un build entre dos equipos reales.
- **Lo que queda:** sobre todo preprocesar en el X280 (535 ms de mediana por unidad) y preguntar al Master dónde compilar cada unidad (127 ms de mediana, en paralelo). Preprocesar en otro equipo (parte 4g) es lo que lo bajaría más.
- **Caché llena:** 11 veces más rápido; 511 de las 518 unidades salen de la caché sin preprocesar.
- **Caché vacía, sin repartir:** Fusion cuesta un 50 % más de tiempo en el X280 (un 16 % en el ASUS). Preprocesar cada unidad para calcular su huella pesa más en un equipo lento.

**El primer intento (132,0 s).** El banco de pruebas se lanzó con un Master que llevaba en marcha toda la mañana, durante la cual el X280 había saltado entre dos redes Wi-Fi. En los tres primeros builds repartidos el ASUS no compiló nada, y en el del desglose solo 343 de 518 unidades. Tras reiniciar el Master, una prueba A/B dio unos 24 s tanto con la versión anterior como con un cambio que se estaba probando (descartado). La causa más probable es la velocidad de la red medida durante los saltos, que el Master guardaba aunque el nodo se reconectara. Ahora la olvida al reconectar, pero esa causa no se ha reproducido en los equipos.

**Corte de Wi-Fi a mitad de un build** (Wi-Fi del X280 apagado 10 s, a los 10 s del build A; el Master no se reinicia entre builds):

| Build | Versión anterior | Con el arreglo |
|---|---|---|
| A, con el corte | 43,11 s (45 unidades en el X280) | 46,64 s (22 en el X280) |
| B, justo después | 22,81 s (0 en el X280) | 22,38 s (0 en el X280) |
| C | 24,25 s | 23,07 s |

- **Resultado:** el build con el corte termina bien y el siguiente vuelve a repartirse entero, con las dos versiones. Los builds B y C sacan casi todo de la caché compartida del Master.
- **Por qué este corte no reproduce los 132 s:** al apagar la radio, la conexión se rompe enseguida y las unidades no se quedan atascadas.

## Git repartido desde el ASUS, por Wi-Fi (07-12-2026)

- **Mismos equipos y versión** que en la sección anterior. Esta vez el build lo lanza el ASUS. El Worker del ASUS no recibe unidades de los builds de su propio equipo, así que solo puede ayudar el X280 (3 unidades a la vez).
- `bench/bench.sh` con `RUNS=3`, `-j16` sin repartir y `-j19` repartido.

| Caso (desde el ASUS) | Tiempo (mediana) | CPU del ASUS (mediana) |
|---|---|---|
| Sin Fusion | 11,10 s | 127,1 s |
| Fusion en este equipo, caché vacía | 12,23 s | 152,6 s |
| Fusion en este equipo, caché llena | 5,35 s | 9,9 s |
| Fusion repartido, caché vacía | 14,12 s | 150,2 s |

**Qué dicen estos números:**

- **Repartir no ayuda desde el equipo rápido.** El Master no mandó ninguna unidad al X280. Cada unidad tarda 177 ms en el ASUS (mediana), y el X280 es 2,8 veces más lento por hilo, con 3 huecos frente a 16, más la red. La decisión es la correcta.
- **Lo que se pierde** frente a compilar sin Fusion es su propio coste: preprocesar para la huella (50 ms de mediana por unidad) y preguntar al Master dónde compilar (9 ms).
- **En resumen:** el reparto acelera el equipo lento (X280: de 97,5 s a 24,2 s) y no puede acelerar al rápido con un ayudante mucho más lento. Esto encaja con la conservación del trabajo de la sección 1 del diseño.

## Modo depend en el X280 (07-12-2026)

Lo que cuesta Fusion cuando compila solo, con la caché vacía. El modo depend (ver [3.3](compilacion-distribuida.md)) compila sin preprocesar antes las unidades que nunca se compilaron, si el build no usa `-MMD`. Git usa `-MMD`, así que para medirlo se compiló con `COMPUTE_HEADER_DEPENDENCIES=no` (sin `.d`). Cada caso con `make clean` y la caché vacía, `make -j4`, en el X280 solo (`--local`):

| Caso | Ronda 1 | Ronda 2 |
|---|---|---|
| Sin Fusion | 63,5 s | 79,3 s |
| Fusion antes del cambio | 94,8 s | 95,4 s |
| Fusion con modo depend | 82,1 s | 82,7 s |

- El modo depend ahorra unos 13 s (un 14 %) en las dos rondas.
- El caso sin Fusion varió mucho entre rondas (63,5 y 79,3 s), probablemente por la temperatura del X280. Con la media, Fusion pasa de costar un 34 % más a un 16 % más.
- El build siguiente tras `make clean`: 7,1 s, 511 de 518 unidades de la caché sin preprocesar.
- En el ASUS (16 hilos), lo que Fusion añade fuera del compilador es ~10 ms por unidad (5,3 s sumando las 518, `FUSION_TIMINGS=1`); con el modo depend el build queda dentro del ruido del caso sin Fusion (11,2–12,6 s frente a 10,6–13,2 s).
- Con `-MMD` (Git tal cual), nada cambiaba: esas unidades se seguían preprocesando. *Desde la 5e.2 (12-12-2026) el modo depend también vale con `-MMD`: ver la sección de la 5e.*

## Preprocesado en el Worker (4g) desde el X280 (07-12-2026)

Git 2.47.1 lanzado desde el X280 (Wi-Fi), con el Master y un Worker en el ASUS. Antes de cada build se añade un comentario distinto a `git-compat-util.h`, que incluyen casi todas las unidades, y se hace `make clean`. Así ni la caché del X280 ni la del Master sirven. Se compara la 4g (el X280 envía los ficheros de cada unidad y el Worker preprocesa) con el binario anterior (el X280 preprocesa y envía el resultado). Cada caso usa el `-j` que propone `fusion build` (`$FUSION_JOBS`). Hubo dos rondas.

| Caso | Ronda 1 | Ronda 2 | Unidades preprocesadas en el Worker |
|---|---|---|---|
| Con 4g (`-j28`) | 17,6 s | 17,6 s | 458 de 517 |
| Sin 4g (`-j19`) | 19,6 s | 21,9 s | 0 |

**Qué dicen estos números:**

- **Es más rápido:** entre un 10 y un 20 %.
- **Los resultados son correctos.** En las dos rondas, los 518 objetos son idénticos byte a byte a los del build sin 4g, y `./git --version` funciona.
- **Por qué gana:** el X280 deja de preprocesar (por unidad, 114 ms en vez de 247 ms con la máquina cargada) y puede llevar más unidades en marcha. Sin 4g, subir el `-j` no ayuda: con `-j32` y `-j40` tarda lo mismo o más (19,2 y 20,4 s), porque el X280 ya va al límite preprocesando.

**Cómo se llegó aquí (la primera versión era más lenta: 24 s frente a 21-23 s):**

1. **Rutas con `./` y `dir/../`:** el `.d` las escribe así y se rechazaban, así que solo 172-204 unidades iban como árbol. Ahora se envían con su ruta normal si es el mismo fichero (test `dot_paths_are_sent_plain_unless_a_symlink_makes_them_another_file`).
2. **Bytes por unidad:** cada árbol subía 173 KB de mediana, frente a 11 KB del código preprocesado, porque la referencia de compresión era la de las unidades preprocesadas, que no se parece a un árbol. Ahora los árboles tienen su propia referencia, y cuando una unidad trae muchas cabeceras nuevas (más de 32 KB comprimida), la referencia crece con todos los ficheros ya enviados, en una parte que el Worker no desempaqueta. Resultado: 3,6-5 KB por unidad (test `a_tree_grows_the_reference_only_with_many_new_files`).
3. **El tiempo del Worker:** el tiempo que el Worker tarda en preprocesar ahora cuenta en el tiempo de la unidad, así el Master conoce su velocidad real.
4. **Unidades en marcha:** con árboles, `fusion build` propone 1,5 veces las plazas (`-j28` en vez de `-j19`).

**Medidas que descartaron otras causas:** el Master abre cada unidad en 3 ms y la reenvía en unos 6 ms; el Worker la prepara (desempaquetar y preprocesar) en unos 40 ms; comprimir los objetos de vuelta con más nivel solo ahorraría un 10 %.

**Por cable y con el T410:** ver la sección del 11-12-2026 más abajo.

## `fusion watch` con preprocesado en el Worker, desde el X280 (07-12-2026)

Mismo montaje (Git en el X280, Master y Worker en el ASUS). Con `fusion watch` en marcha se añade un comentario a `git-compat-util.h` y se mide hasta que dice que las unidades están listas; después, el build. Dos rondas.

| Caso | `fusion watch` termina | CPU del X280 | Build después |
|---|---|---|---|
| Con árboles | 17,7 s | 42 s | 6,6-6,9 s |
| Sin árboles | 41,8-44,3 s | 54-59 s | 15,5 s |

Los 518 objetos son idénticos byte a byte a los del caso sin árboles y Git funciona. Para que valga, el resultado anticipado se guarda con los argumentos que usará el build (su `.d` incluido), y `fusion watch` espera 3,25 s de calma (los ficheros más recientes no se envían como árbol).

## AWS-LC 1.41.1 desde el X280, por Wi-Fi (07-12-2026)

Mismo montaje, con AWS-LC (CMake, 383 objetos, muchas unidades pequeñas en C). Se añade un comentario a `include/openssl/base.h`. Sin Fusion, `-j4`: 49,0 s.

| Caso | Sin árboles | Con árboles |
|---|---|---|
| Build tras el cambio (11 builds sin árboles, 13 con) | 14,6-17,2 s | 16,9-19,1 s |
| `fusion watch` termina | 31,8 s | 21,7 s |
| Build después de `fusion watch` | 8,5 s | 5,5 s |

En todos los casos, 0 de 383 objetos distintos.

- **Al principio casi no iban árboles** (55 de 305 unidades): AWS-LC usa `#include "../x.h"`, y esos nombres se descartaban. Ahora se buscan con la ruta normalizada si es el mismo fichero, y van 240. Quedan fuera sobre todo unidades de C++ con un `__has_include` de una cabecera de libstdc++ (`pstl_config.h`) que el Worker no tiene: descartarlas es lo correcto.
- **En el build, los árboles pierden un 10-15 %:** las unidades se compilan en unos 90 ms, y preprocesarlas en el Worker casi le dobla el tiempo por unidad (168 ms de mediana frente a 90 ms). Con unidades tan cortas, esa latencia pesa más que lo que se ahorra el X280 (34 s de CPU frente a 39 s), que tampoco iba al límite. El Worker no estaba lleno (ver más abajo). Con Git es al revés, y por eso allí ganan.
- **Se probó una regla intermedia** (preprocesar en el equipo mientras tenga un núcleo libre y enviar árboles solo cuando no): AWS-LC 15,5-18,5 s, Git 20,7-21,0 s (frente a 18,7-19,8 s con árboles y 22,2-22,5 s sin ellos). No gana en ninguno y se retiró.
- **Tampoco por la carga del Worker:** se probó que el Master devolviera al equipo los árboles que tendrían que esperar plaza. Devolvió 24-31 de 240 en AWS-LC y 67-84 en Git: el Worker casi nunca está lleno, así que la regla actúa más donde los árboles ganan. Se retiró. En el Worker, un árbol cuesta unos 40 ms (4 ms desempaquetar, 30 ms preprocesar en el sandbox, 3 ms limpiar). Esa tanda se hizo con el Wi-Fi peor (sin árboles, 22-26 s en vez de 15 s), así que sus tiempos no se comparan con los de arriba.
- **En segundo plano sí ganan:** `fusion watch` termina antes y el build siguiente encuentra todo sin preprocesar.
- **El primer build** (caché vacía, sin manifiestos, así que sin árboles): 45,6 s frente a 49,0 s sin Fusion. No se investigó más.

## Git por cable con el T410 (11-12-2026)

- **Equipos:**
  - ASUS: el de arriba (16 hilos, GCC 13.3.0). Master y Worker.
  - ThinkPad T410: Intel Core i5 M 520 (4 hilos, de 2010), 5,6 GiB de memoria, Manjaro, GCC 16.2.1. Worker; lanza los builds con `fusion nodes allow-build`.
- **Red:** cable directo entre los dos, a 1 Gb/s (10.10.10.1 y 10.10.10.2).
- **Calibración** (`fusion unit calibrate`, el mismo GCC en los dos): el T410 tarda 1,43 s y el ASUS 0,44 s, 3,3 veces más.
- **Build:** Git 2.47.1 como arriba. GCC 16 usa C23 por defecto, y Git 2.47.1 no compila así (`unreachable` es ya una macro): en el T410 se añadió `CFLAGS += -std=gnu17` en `config.mak`, igual para todos los casos.

**Desde el T410** (`make -j4` solo; `-j28` repartido):

| Caso | Tiempo (mediana) | CPU del T410 (mediana) |
|---|---|---|
| Sin Fusion | 138,52 s | 538,6 s |
| Fusion en el T410, caché vacía | 177,30 s | 693,9 s |
| Fusion en el T410, caché llena | 11,52 s | 36,9 s |
| Fusion repartido, cachés vacías | 58,53 s | 222,6 s |

**Desde el ASUS** (`make -j16` solo; `-j28` repartido; el X280 en `drain`):

| Caso | Tiempo (mediana) | CPU del ASUS (mediana) |
|---|---|---|
| Sin Fusion | 12,34 s | 149,8 s |
| Fusion en el ASUS, caché vacía | 14,92 s | 192,0 s |
| Fusion en el ASUS, caché llena | 3,16 s | 19,5 s |
| Fusion repartido, cachés vacías | 16,07 s | 218,3 s |

**Qué dicen estos números:**

- **El T410 compila Git 2,4 veces más rápido** con el ASUS ayudando por cable (58,5 s frente a 138,5 s), y usa 2,4 veces menos CPU. El ASUS compiló 517 de las 518 unidades.
- **Lo que queda en el T410 es preprocesar:** 731 ms de mediana por unidad (820 s de CPU en total), más 279 ms esperando la respuesta del Master. Compilar en el ASUS, en cambio, son 139 ms, y el viaje por el cable 125 ms con la cola.
- **Desde el ASUS no ayuda repartir:** el Master mandó 3 de 518 unidades al T410, como con el X280. Es la decisión correcta para un ayudante 3,3 veces más lento con 4 huecos.
- **Caché vacía sin repartir:** en el T410 Fusion cuesta un 28 % más; en el ASUS, un 21 %.
- **Caché llena en el T410:** de 138,5 s a 11,5 s, 12 veces menos.

**AWS-LC 1.41.1 desde el T410** (1 ejecución por caso, no 3; `make -j4` solo y `-j28` repartido). AWS-LC 1.41.1 tampoco compila tal cual con GCC 16: un aviso nuevo (`discarded-qualifiers`) es error con su `-Werror`, así que se compiló con `CFLAGS=-Wno-error=discarded-qualifiers` en todos los casos, y con `CMAKE_POLICY_VERSION_MINIMUM=3.5`, porque CMake 4 ya no acepta su `cmake_minimum_required(VERSION 3.0)`.

| Caso | Tiempo | CPU del T410 |
|---|---|---|
| Sin Fusion | 118,58 s | 413,5 s |
| Fusion en el T410, caché vacía | 132,49 s | 469,4 s |
| Fusion en el T410, caché llena | 6,40 s | 21,8 s |
| Fusion repartido, cachés vacías | 75,77 s | 242,7 s |

- **El T410 compila AWS-LC 1,6 veces más rápido** con el ASUS ayudando (306 de 315 unidades en el ASUS). Gana menos que con Git: las unidades de AWS-LC son más cortas, y el T410 sigue preprocesando cada una.
- El desglose de tiempos (E1) de esta ronda no vale: `bench.sh` añadía un `#define` a la cabecera en cada ejecución sin quitar el anterior, y con `-Werror` la redefinición rompía el preprocesado. Ya está corregido.

## Preprocesado en el Worker (4g) desde el T410, por cable (11-12-2026)

Git 2.47.1 lanzado desde el T410 (cable de 1 Gb/s), con el Master y un Worker en el ASUS. Es el mismo método que con el X280: antes de cada build se cambia `git-compat-util.h` y se hace `make clean`, y se usa el `-j` que propone `fusion build` (`-j28`). Esta vez, entre el cambio y el build se esperan 5 s, como pasa al programar. Sin árboles quiere decir lo mismo con `env -u FUSION_TREES make`. Dos tandas de dos rondas cada una:

| Caso | Tanda 1 | Tanda 2 | Unidades preprocesadas en el Worker |
|---|---|---|---|
| Sin árboles | 35,5 y 34,4 s | 35,0 y 33,9 s | 0 |
| Con árboles | 35,0 y 35,3 s | 34,8 y 35,9 s | 147-158 de 513 |

El mismo build sin Fusion (`make -j4` en el T410): 139,4 y 154,8 s.

- **Aquí la 4g no cambia el tiempo:** la diferencia queda dentro del ruido. El build repartido ya tarda 35 s frente a 139 s sin Fusion, porque, con los manifiestos del build anterior, el T410 solo preprocesa lo que cambió.
- **Solo va como árbol un 30 % de las unidades,** y es lo correcto. El T410 tiene `/usr/include/sha1.h` (del paquete libmd), que se llama igual que una cabecera de Git. Fusion no envía como árbol una unidad cuando en el Worker podría tomarse otro fichero con ese nombre (306 unidades por `sha1.h`, unas pocas más por `archive.h` y `tar.h`). Esas unidades se preprocesan en el T410 como antes.
- **Los resultados son correctos.** Se comparó con un `make` normal en el T410, con la misma cabecera:
  - **Código máquina:** el mismo en las 518 unidades (objetos comparados sin la información de depuración).
  - **Información de depuración:** igual en 517, salvo la lista de opciones que GCC guarda (`-fdirectives-only`, ya conocido). En `read-cache.o` cambian además algunas listas de ubicación de variables. Compilando ese fichero a mano en el T410 con `-E -fdirectives-only` y después `-fpreprocessed -fdirectives-only`, sin Fusion ni red, sale exactamente lo mismo, así que lo causa GCC 16 con esa opción, no la red ni el Worker. Git funciona (`./git --version`).
- **Una trampa al medir:** cambiar de script entre rondas cambia la clave de los manifiestos, y la primera ronda con el script nuevo no encuentra ninguno. No es un fallo de Fusion: solo hay que comparar rondas lanzadas igual.

## Laboratorio repartido en Docker (07-12-2026, simulado)

**Esto no es una validación:** los dos "equipos" son contenedores en el ASUS y las redes son simuladas con `tc netem`. Sirve para comparar versiones en las mismas condiciones, no para decir cuánto acelera Fusion en equipos reales.

- **"ASUS":** Master y Worker, 12 hilos. **"X280":** Worker que lanza el build, 4 hilos limitados a la potencia medida del X280 (2,8 veces más lento por hilo).
- **Redes:** cable (1 ms); Wi-Fi (60 ms de media, picos de hasta 230 ms); Wi-Fi malo (190 ms de media, picos de 1,2 s, 6,7 % de pérdidas), copiadas de los pings reales.
- **Build:** Git 2.47.1, `make -j16`, 518 unidades. Sin Fusion, en el X280: 54,7 s.
- **Versiones:** la "anterior" es la del commit 544c5c3; la "actual" incluye el modo directo, la medición de la red en el Master, la decisión de enviar o compilar en el equipo y la velocidad que baja rápido.

| Caso (desde el X280) | Anterior | Actual |
|---|---|---|
| Cable, caché vacía (mediana de 10, A/B alternado) | 19,5 s | 19,4 s |
| Cable, caché del Master llena (mediana de 5) | 16,4 s | 16,4 s |
| Cable, caché del X280 llena | — | 4,7 s (511 de 518 sin preprocesar) |
| Wi-Fi, primera build tras el cable | 43 s | 23,2 s |
| Wi-Fi, siguientes | 43 s | 20,3–20,9 s |
| Wi-Fi malo, primera build tras el cable | 860 s | 64,5 s |
| Wi-Fi malo, siguientes | 860 s | 67,5–70,3 s |
| Wi-Fi malo, caché del X280 llena | — | 5,1 s |
| Nadie ayuda (Worker del ASUS parado) | ~67 s | 67,2–69,3 s |
| Conexiones perdidas | muchas | 0 |

**Qué dicen estos números:**

- **Cable:** igual que antes. La prueba A/B (anterior y actual alternados, 5 rondas) no muestra diferencias por encima del ruido.
- **Wi-Fi malo:** de 860 s a unos 67 s. Ahora el X280 compila él mismo lo que tardaría más en llegar al Master que en compilarse, y solo envía lo que compensa. Queda cerca del caso "nadie ayuda": con esa red, ayudar casi no compensa.
- **Cambio de red:** la primera build tras pasar del cable a una red peor ya no espera a que la medida se ponga al día (antes 34 s en Wi-Fi y 84 s en Wi-Fi malo).
- **Caché del X280 llena:** unos 5 s en cualquier red, porque 511 de las 518 unidades salen de la caché sin preprocesar.
- **Lo que no mejora:** en Wi-Fi malo, la caché del Master llena no ayuda (66 s), porque las unidades se compilan en el X280 antes de llegar a preguntarle.

**Lo que falta:** con el Wi-Fi normal, el 07-12-2026 ya se repitió en los equipos reales (sección anterior: 24,2 s, frente a los 20-21 s del laboratorio). El cable se midió con el T410 el 11-12-2026 (secciones anteriores). En equipos reales falta el Wi-Fi malo.

## Cómo repetirlo

```bash
RUNS=3 bench/bench.sh git        # o aws-lc
```

La salida de error del script describe el equipo (CPU, memoria, compilador y distribución) y la salida normal es la tabla. Si en el equipo hay un Master (o un Worker con permiso para lanzar builds), el script añade el caso repartido y dice en qué se fue el tiempo de las unidades (`FUSION_TIMINGS=1`). En un build repartido conviene fijar `JOBS` a la suma de los hilos de todos los equipos.
