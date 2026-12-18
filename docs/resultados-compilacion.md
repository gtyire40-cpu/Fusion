# Resultados de la compilación con Fusion

*English: [en/compilation-results.md](en/compilation-results.md)*

Mediciones reales con `bench/bench.sh`, publicadas tal como salen, buenas o malas. Cada caso es la mediana de 3 ejecuciones, siempre después de `make clean`, salvo donde se dice otra cosa. Medidas de diciembre de 2026.

**Equipos:**

| Equipo | CPU | Memoria | Sistema | Compilador |
|---|---|---|---|---|
| ASUS TUF A16 | AMD Ryzen 7 260 (16 hilos) | 30,6 GiB | Pop!_OS 24.04 | GCC 13.3.0 |
| ThinkPad X280 | Intel Core i3-8130U (4 hilos) | 7,5 GiB | Linux Mint 22.3 | GCC 13.3.0 |
| ThinkPad T410 | Intel Core i5 M 520 (4 hilos, de 2010) | 5,6 GiB | Manjaro | GCC 16.2.1 |

El X280 va por Wi-Fi (4-40 ms de ping); el T410, por cable directo de 1 Gb/s. En todos los casos repartidos, el ASUS es Master y Worker.

## Resumen

Medidas finales, con la versión actual (repartido = con los demás equipos ayudando):

| Caso | Sin Fusion | Caché vacía | Caché llena | Repartido |
|---|---|---|---|---|
| Git, ASUS | 10,46 s | 11,00 s (+5,2 %) | 2,34 s | 11,02 s (+5,4 %) |
| Git, T410 | 143,8 s | 154,3 s (+7,3 %) | 10,0 s | 51,5 s |
| Git, X280 | 86,1 s | 89,3 s (+3,7 %) | 7,0 s | 53,1 s |
| AWS-LC, X280 | 67,5 s | 70,3 s (+4,1 %) | 4,2 s | 37,2 s |

- **El reparto acelera al equipo lento:** el T410 compila Git 2,8 veces más rápido y el X280 1,6 veces (hasta 4 veces con un Wi-Fi mejor; ver más abajo). El ASUS compila casi todas sus unidades.
- **Desde el equipo rápido, repartir no ayuda:** el Master no manda unidades a un ayudante 3 veces más lento por hilo y con 4 huecos frente a 16. Es la decisión correcta; lo que se pierde es el coste propio de Fusion.
- **La caché** compensa desde el segundo build del mismo código (cambiar de rama y volver, `make clean`): entre 4 y 16 veces más rápido.
- **Con la caché vacía y sin repartir,** Fusion cuesta entre un 4 y un 7 % más, por preprocesar cada unidad para calcular su huella.

Las secciones siguientes son medidas anteriores, más detalladas. Son de versiones previas al modo depend y muestran costes mayores con la caché vacía (16-50 %).

## Git en un solo equipo (ASUS)

`make -j16 NO_CURL=1 NO_OPENSSL=1 NO_EXPAT=1 NO_TCLTK=1 NO_GETTEXT=1`, sin Master en marcha.

| Caso | Tiempo | CPU del equipo |
|---|---|---|
| Sin Fusion | 10,95 s | 128,2 s |
| Fusion, caché vacía | 12,72 s | 149,2 s |
| Fusion, caché llena | 3,47 s | 28,0 s |

Con la caché llena, las 518 unidades salen de la caché; el tiempo que queda es preprocesar, enlazar y los pasos de `make` que no compilan.

## Git desde el X280, por Wi-Fi

`-j4` sin repartir y `-j20` repartido.

| Caso | Tiempo | CPU del X280 |
|---|---|---|
| Sin Fusion | 97,46 s | 385,5 s |
| Fusion en el X280, caché vacía | 146,45 s | 580,4 s |
| Fusion en el X280, caché llena | 8,74 s | 31,1 s |
| **Fusion repartido, caché vacía** | **24,22 s** | — |

- Repartido, las 518 unidades se compilaron en el ASUS. Lo que queda es sobre todo preprocesar en el X280 (535 ms por unidad) y preguntar al Master dónde compilar (127 ms, en paralelo).
- **Corte de Wi-Fi de 10 s a mitad de un build:** el build termina bien (46,6 s) y el siguiente vuelve a repartirse entero (22,4 s).
- **Cambio de red a mitad de un build** (18-12-2026): Git lanzado en el T410 por cable; a los 19 s cae el cable y el Worker del T410 sigue por el Wi-Fi. El build acaba bien en 88 s (488 unidades en el ASUS, 29 en el T410) y los objetos tienen el mismo código máquina que sin Fusion.

## Git desde el ASUS, con el X280 de ayudante

`-j16` sin repartir y `-j19` repartido.

| Caso | Tiempo | CPU del ASUS |
|---|---|---|
| Sin Fusion | 11,10 s | 127,1 s |
| Fusion, caché vacía | 12,23 s | 152,6 s |
| Fusion, caché llena | 5,35 s | 9,9 s |
| Fusion repartido, caché vacía | 14,12 s | 150,2 s |

El Master no mandó ninguna unidad al X280. Lo que se pierde frente a no usar Fusion es preprocesar para la huella (50 ms por unidad) y preguntar al Master (9 ms).

## Git y AWS-LC por cable con el T410

Calibración (`fusion unit calibrate`, mismo GCC): el T410 tarda 3,3 veces más que el ASUS por unidad. GCC 16 usa C23 por defecto y Git 2.47.1 no compila así: en el T410 se añadió `CFLAGS += -std=gnu17` en `config.mak`, igual en todos los casos.

**Git desde el T410** (`-j4` solo, `-j28` repartido):

| Caso | Tiempo | CPU del T410 |
|---|---|---|
| Sin Fusion | 138,52 s | 538,6 s |
| Fusion en el T410, caché vacía | 177,30 s | 693,9 s |
| Fusion en el T410, caché llena | 11,52 s | 36,9 s |
| Fusion repartido, cachés vacías | 58,53 s | 222,6 s |

El ASUS compiló 517 de 518 unidades. Lo que queda en el T410 es preprocesar (731 ms por unidad) y esperar la respuesta del Master (279 ms).

**Git desde el ASUS** (`-j16` solo, `-j28` repartido; X280 drenado):

| Caso | Tiempo | CPU del ASUS |
|---|---|---|
| Sin Fusion | 12,34 s | 149,8 s |
| Fusion, caché vacía | 14,92 s | 192,0 s |
| Fusion, caché llena | 3,16 s | 19,5 s |
| Fusion repartido, cachés vacías | 16,07 s | 218,3 s |

El Master mandó 3 de 518 unidades al T410: correcto para un ayudante tan lento.

**AWS-LC 1.41.1 desde el T410** (1 ejecución por caso; compilado con `CFLAGS=-Wno-error=discarded-qualifiers` y `CMAKE_POLICY_VERSION_MINIMUM=3.5` por GCC 16 y CMake 4):

| Caso | Tiempo | CPU del T410 |
|---|---|---|
| Sin Fusion | 118,58 s | 413,5 s |
| Fusion en el T410, caché vacía | 132,49 s | 469,4 s |
| Fusion en el T410, caché llena | 6,40 s | 21,8 s |
| Fusion repartido, cachés vacías | 75,77 s | 242,7 s |

1,6 veces más rápido repartido. Gana menos que con Git: las unidades de AWS-LC son más cortas y el T410 sigue preprocesando cada una.

## Preprocesar en el Worker (árboles)

En vez de preprocesar en el equipo que lanza el build, se envían los archivos de la unidad y el Worker preprocesa. Se mide cambiando una cabecera que incluyen casi todas las unidades, así ninguna caché sirve.

| Caso | Sin árboles | Con árboles |
|---|---|---|
| Git desde el X280 (Wi-Fi) | 19,6–21,9 s | **17,6 s** (458 de 517 unidades preprocesadas en el Worker) |
| Git desde el T410 (cable) | 33,9–35,5 s | 34,8–35,9 s (147-158 de 513) |
| AWS-LC desde el X280 (Wi-Fi) | 14,6–17,2 s | 16,9–19,1 s |

- **Ganan en un equipo que va al límite preprocesando** (X280 con Git): un 10-20 % más rápido.
- **No cambian nada** cuando el equipo solo preprocesa lo que cambió (T410 con los manifiestos del build anterior).
- **Pierden un 10-15 % con unidades muy cortas** (AWS-LC, ~90 ms): preprocesar en el Worker casi dobla el tiempo por unidad. Con la versión actual, desde el X280 ya empatan en AWS-LC (20,3 s frente a 20,4 s) y ganan en Git (24,1 s frente a 28,1 s), así que se envían siempre que se puede.
- Una unidad no va como árbol si en el Worker podría tomarse otra cabecera con el mismo nombre (por ejemplo, el `sha1.h` de libmd en el T410). Es lo correcto.
- **Resultados correctos:** los objetos son idénticos byte a byte a los de un build sin árboles (con GCC 16, salvo la lista de opciones guardada en la información de depuración, que causa el propio GCC con `-fdirectives-only`).

**En segundo plano (`fusion watch`)**, los árboles siempre ganan:

| Caso | Sin árboles | Con árboles |
|---|---|---|
| Git: `fusion watch` termina | 41,8–44,3 s | 17,7 s |
| Git: build después | 15,5 s | 6,6–6,9 s |
| AWS-LC: `fusion watch` termina | 31,8 s | 21,7 s |
| AWS-LC: build después | 8,5 s | 5,5 s |

## Modo depend

El modo depend compila sin preprocesar antes las unidades que nunca se compilaron. Git en el X280 solo, `make -j4`, caché vacía, dos rondas:

| Caso | Ronda 1 | Ronda 2 |
|---|---|---|
| Sin Fusion | 63,5 s | 79,3 s |
| Fusion sin modo depend | 94,8 s | 95,4 s |
| Fusion con modo depend | 82,1 s | 82,7 s |

Ahorra unos 13 s (14 %). Con las mejoras posteriores (también con `-MMD`), el coste quedó en el 4-7 % de las medidas finales del resumen.

## Cómo repetirlo

```bash
RUNS=3 bench/bench.sh git        # o aws-lc
```

La salida de error describe el equipo (CPU, memoria, compilador y distribución) y la salida normal es la tabla. Si en el equipo hay un Master (o un Worker con permiso para lanzar builds), el script añade el caso repartido y el desglose de tiempos de las unidades (`FUSION_TIMINGS=1`). En un build repartido, fija `JOBS` a la suma de los hilos de todos los equipos.
