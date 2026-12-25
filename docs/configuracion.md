# Ajustes de Fusion

[English](en/configuration.md)

Fusion no tiene un archivo de configuración general. Sus ajustes están en tres sitios:

1. **Las opciones de `fusion master start` y `fusion worker join`.** Al instalar el servicio, `fusion master install` y `fusion worker install` las guardan en el servicio de systemd.
2. **Unos pocos archivos**: los programas que acepta cada Worker (`job-types.json`), el idioma y el presupuesto cambiado en marcha.
3. **Variables de entorno `FUSION_*`**, casi todas para `fusion build`.

Los valores por defecto sirven para la mayoría de los casos. Si falta algo, `fusion doctor` dice qué y cómo arreglarlo.

## Cambiar un ajuste en un equipo instalado

Vuelve a instalar el servicio con **todas** las opciones que quieras; las anteriores se sustituyen y el servicio se reinicia solo:

```sh
fusion worker install --print            # las opciones que tiene ahora (línea ExecStart)
fusion worker install --max-job-memory 4G --cpu-affinity 2-3
fusion master install --dashboard
```

Sin reiniciar nada:

| Qué | Orden |
|---|---|
| Presupuesto de trabajos (CPU, memoria, procesos) | `fusion worker budget --cpus 2 --memory 4G` (`--reset` vuelve a las opciones del servicio) |
| Pausar el equipo porque lo necesitas | `fusion worker pause` / `fusion worker resume` |
| Programas que acepta el Worker | edita `job-types.json` y comprueba con `fusion worker types` |
| Idioma | `fusion language es` o `fusion language en` |
| Actualizaciones automáticas del Master | `fusion master auto-update on` / `off` |

## Dónde guarda Fusion sus cosas

| Ruta | Qué hay |
|---|---|
| `~/.local/share/fusion` | Carpeta de datos (`--data-dir`) del Master o del Worker: identidad, certificados, base de datos, archivos de los trabajos. Si `XDG_DATA_HOME` está definido, `$XDG_DATA_HOME/fusion`. |
| `~/.local/share/fusion-worker` | La carpeta habitual de un Worker en el mismo equipo que el Master: un Worker no puede usar la carpeta del Master. |
| `<carpeta del Worker>/job-types.json` | Qué programas puede ejecutar el Worker. Ver [tipos de trabajo](tipos-de-trabajo.md). Sin él, el Worker solo compila (si tiene `--compile-units`). |
| `<carpeta del Worker>/budget` | El presupuesto cambiado con `fusion worker budget` (líneas `cpus=`, `memory=`, `pids=`). Se mantiene tras reiniciar. |
| `~/.config/fusion/language` | El idioma elegido. |
| `~/.cache/fusion/cc` | La caché de compilación de `fusion build` (o `FUSION_CACHE_DIR`). |
| `~/.config/systemd/user/fusion-*.service` | Los servicios instalados, con sus opciones. |

## Opciones del Worker (`fusion worker join`, `fusion worker install`)

| Opción | Por defecto | Qué hace |
|---|---|---|
| `MASTER_IP` | busca el Master | Dirección del Master. Sin ella: las direcciones donde lo encontró la última vez y después mDNS. Una `fe80::` necesita su interfaz (`fe80::1%eth0`). |
| `--name` | nombre del equipo | Nombre del Worker en el Master. |
| `--data-dir` | `~/.local/share/fusion` | Carpeta de datos. |
| `--max-job-cpus` | todas menos una | CPUs que pueden usar todos los trabajos juntos (`2.5`). |
| `--max-job-memory` | la mitad de la RAM | Memoria de todos los trabajos juntos (`4G`). Además, el Worker deja siempre al dueño el 5 % de la RAM (al menos 512 MiB). |
| `--max-job-pids` | 1024 | Procesos de todos los trabajos juntos. |
| `--cpu-affinity` | cualquier CPU | Solo estas CPUs (`2-3`, `0,2,4`); las demás quedan para el dueño. |
| `--share-cpu` | no (sí con el Master en este equipo) | Deja correr los trabajos mientras tus programas usan la CPU. Sin ella, el Worker congela sus trabajos en cuanto tus programas usan la CPU y siguen un segundo después; el tiempo congelado no cuenta. |
| `--cpu-weight` | 20 | Peso de CPU frente a tus programas (que tienen 100): con la CPU llena, tus programas reciben 100 partes por cada 20 de Fusion. |
| `--files-cache` | lo menor entre 5 GiB y el 10 % del disco libre | Disco para las copias de los archivos de los trabajos. |
| `--compile-units` | no | Acepta unidades de compilación de otros equipos (necesita bubblewrap). También con la casilla «Ayudar a compilar» de su panel. |
| `--allow-master-budget` | no | Deja que el Master cambie el presupuesto de este equipo desde su panel. |
| `--dashboard[=DIRECCIÓN]` / `--no-dashboard` | encendido en `127.0.0.1:50056` | Panel web del Worker, solo en este equipo. |
| `--no-mdns` | busca por mDNS | No busca el Master en la red local. |
| `--code`, `--fingerprint`, `--master` | — | Solo para emparejar la primera vez (ver [descubrimiento y emparejamiento](descubrimiento-y-emparejamiento.md)). |
| `--approval-timeout-secs` | 300 | Cuánto espera la aprobación manual del Master al emparejar con `--fingerprint`. |
| `--pairing-port`, `--node-port`, `--ca-port`, `--code-port` | 50051, 50052, 50053, 50054 | Puertos del Master. Solo si el Master usa otros. |
| `--no-systemd-scope` | se mete en su propio scope | No se reinicia dentro de un scope de systemd (sin él no hay `--cpu-weight`). |
| `--allow-unlimited` | no | Ejecuta trabajos sin límites si no hay cgroups v2. No recomendado. Un trabajo que pide `--memory`, `--cpus` o `--pids` no corre ahí: espera a un Worker que aplique ese límite. |
| `--allow-root` | no | Deja ejecutar el Worker como root. No recomendado: los trabajos irían como root. |
| `--recover-node-id` | — | Elige identidad cuando hay varias guardadas (Workers muy antiguos). |

## Opciones del Master (`fusion master start`, `fusion master install`)

| Opción | Por defecto | Qué hace |
|---|---|---|
| `--dashboard [DIRECCIÓN]` | apagado | Panel web del Master; sin dirección, `127.0.0.1:50055`. |
| `--no-mdns` | se anuncia por mDNS | No se anuncia en la red local; los Workers necesitan su IP. |
| `--mdns-interface` | todas | Se anuncia solo en esta interfaz (repetible), por ejemplo para saltarse `docker0`. |
| `--advertise-host` | — | Otro nombre o dirección para el certificado TLS. Ya vale para `fusion-master` y todas las IP del equipo. |
| `--pairing-bind`, `--node-bind`, `--ca-bind`, `--pairing-code-bind` | `[::]:50051` a `[::]:50054` | Dónde escucha cada servicio. El cortafuegos debe dejar pasar 50051-50054/TCP desde los Workers y 5353/UDP para mDNS. |
| `--data-dir` | `~/.local/share/fusion` | Carpeta de datos. |

## Variables de entorno

Para el uso normal:

| Variable | Qué hace |
|---|---|
| `FUSION_LANG=es` o `en` | Idioma solo para esta orden. |
| `FUSION_CACHE_DIR` | Carpeta de la caché de `fusion build` (por defecto `~/.cache/fusion/cc`). |
| `FUSION_CACHE_SIZE` | Tamaño máximo de esa caché (por defecto 5G). |
| `FUSION_DISABLE=1` | `fusion build` no hace nada especial: compila como sin Fusion. |
| `FUSION_TIMINGS=1` | `fusion build` dice en qué se fue el tiempo de las unidades. |
| `FUSION_DEBUG=1` | `fusion build` dice qué hace con cada llamada al compilador. |

Fusion pone otras al build o a los trabajos (`FUSION_JOBS`, `FUSION_JOB_ID`, `FUSION_PEERS`…): se leen, no se ponen a mano.

**Hilos de cada trabajo:** el Worker pone `OMP_NUM_THREADS`, `OPENBLAS_NUM_THREADS`, `MKL_NUM_THREADS` y `FUSION_THREADS` con los hilos que el trabajo puede usar de verdad: las CPUs del Worker (su afinidad) dentro del límite de CPU del trabajo (`--cpus` o el presupuesto), redondeado hacia abajo y al menos 1. Al adaptador de Blender se le pasa `--threads` con ese número. Dentro de una cuota, `nproc` sigue contando todas las CPUs del equipo, y más hilos de los que permite la cuota hacen el trabajo más lento. Un tipo cuyo programa usa otro argumento (`-threads`, `-T`, `-j`) pone `{threads}` en sus argumentos (por ejemplo `-T{threads}`), y el Worker lo cambia por ese número ([tipos de trabajo](tipos-de-trabajo.md#4-cómo-llegan-los-argumentos)). Las de los tests (`FUSION_REQUIRE_*`, `FUSION_RAY`, `FUSION_SPEED`) están en cada test.
