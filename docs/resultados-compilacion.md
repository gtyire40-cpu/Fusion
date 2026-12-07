# Resultados de la compilación con Fusion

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

**Lo que falta medir:** los casos repartidos están en las secciones siguientes; faltan el cable, el build lanzado desde el ASUS, el T410 y AWS-LC.

## Primera prueba repartida entre dos equipos, por Wi-Fi (06-12-2026)

- **Equipos:** el ASUS (Master) y un ThinkPad X280 con Ubuntu 24.04 (Worker), por Wi-Fi: 200 ms de ping medio y un 6,7 % de pérdidas.
- **Versión:** commit `544c5c3`. **Build:** Git 2.47.1, 518 unidades.

| Caso | Sin Fusion | Repartido |
|---|---|---|
| Build lanzado desde el ASUS | 14,4 s | 15,2 s |
| Build lanzado desde el X280 | 90,2 s | 189,5 s |

**Qué dicen estos números:**

- **Desde el ASUS:** el X280 solo recibió 4 unidades, y 2 de ellas las ganaron copias en el ASUS. Con esa red, el X280 no podía ayudar.
- **Desde el X280:** el ASUS no tenía Worker, así que no compiló nada. Las 518 unidades se compilaron en el X280, pero antes cada una preguntó al Master por el Wi-Fi (840 ms de mediana). Por eso tardó el doble.
- **No se demostró ninguna mejora.** Los cambios que vinieron después (no preguntar al Master si nadie puede ayudar, Worker en la máquina del Master, la red medida y las unidades comprimidas) se midieron en el laboratorio de la sección siguiente. Falta repetir esta prueba con un Worker en el ASUS y con una red estable.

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

**Lo que falta:** con el Wi-Fi normal, el 07-12-2026 ya se repitió en los equipos reales (sección anterior: 24,2 s, frente a los 20-21 s del laboratorio). Falta el Wi-Fi malo y el cable, también con el T410.

## Cómo repetirlo

```bash
RUNS=3 bench/bench.sh git        # o aws-lc
```

La salida de error del script describe el equipo (CPU, memoria, compilador y distribución) y la salida normal es la tabla. Si en el equipo hay un Master (o un Worker con permiso para lanzar builds), el script añade el caso repartido y dice en qué se fue el tiempo de las unidades (`FUSION_TIMINGS=1`). En un build repartido conviene fijar `JOBS` a la suma de los hilos de todos los equipos.
