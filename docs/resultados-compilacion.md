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

**Lo que falta medir:** no hay todavía ningún caso repartido. Hace falta un Master con al menos un Worker en otro equipo (T410 o X280), por cable y por Wi-Fi, y lo mismo con AWS-LC. Hasta tener esos números no se puede decir cuánto acelera el reparto.

## Cómo repetirlo

```bash
RUNS=3 bench/bench.sh git        # o aws-lc
```

La salida de error del script describe el equipo (CPU, memoria, compilador y distribución) y la salida normal es la tabla. Si en el equipo hay un Master (o un Worker con permiso para lanzar builds), el script añade el caso repartido y dice en qué se fue el tiempo de las unidades (`FUSION_TIMINGS=1`). En un build repartido conviene fijar `JOBS` a la suma de los hilos de todos los equipos.
