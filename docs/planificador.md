# Fase 5: planificador y presupuestos

*English: [en/scheduler.md](en/scheduler.md)*

**Estado (13-12-2026): Fase 5 terminada** y probada en los tres equipos (5a-5d el 11-12-2026, 5e el 13-12-2026; detalle en el [ROADMAP](../ROADMAP.md#fase-5-scheduler-y-resource-manager)).

Objetivo de la fase (ver [ROADMAP](../ROADMAP.md#fase-5-scheduler-y-resource-manager)): que el Master decida dónde se ejecuta cada trabajo y que nadie supere el presupuesto de un Worker. Entregable: `fusion job submit` ya no necesita `--node`. Criterio de finalización: con varios trabajos a la vez, el reparto respeta los presupuestos y ningún Worker supera su límite.

Este documento trata los **trabajos** (`fusion job`). Las unidades de compilación de la Fase 4 tienen su propio planificador (`fusion-scheduler`, ver [compilacion-distribuida.md](compilacion-distribuida.md)).

## Partes

| Parte | Qué | Estado |
|---|---|---|
| **5a** | Elegir Worker: `job submit` sin `--node`; filtrado por tipo, requisitos y presupuesto; puntuación; registro de la decisión; volver a elegir al reintentar | Implementada y probada en el ASUS y el X280 (07-12-2026) y con el T410 (11-12-2026) |
| **5b** | Cola con prioridades (P1) y reintentos por tipo de fallo, con tipos repetibles o no (R1, R2) | Implementada y probada en el ASUS y el X280 (07-12-2026) y con el T410 (11-12-2026) |
| **5c** | Modo drenar (D3), pausar cuando el usuario necesita su equipo y prioridad baja de CPU para los trabajos | Implementada y probada en el ASUS y el X280 (08-12-2026) y con el T410 (11-12-2026) |
| **5d** | Expropiación (P2), métricas (E2) y pruebas de caos (R6) | Implementada y probada en el ASUS y el X280 (08-12-2026) y con el T410 (11-12-2026): P2, E2 y R6 |

## 5a: elegir Worker

### Qué sabe el Master de cada Worker

- **Al registrarse** (campo nuevo `NodeRegister.jobs`, sin cambiar la versión del protocolo): los tipos de trabajo que acepta, con el tiempo máximo de cada uno, y su presupuesto para trabajos (CPU y memoria). Un Worker anterior no lo envía: no se elige automáticamente, pero `--node` sigue funcionando con él.
- **Por la telemetría** (cada 3 s): arquitectura, hilos lógicos y memoria disponible.
- **Por la base de datos:** los trabajos que tiene en marcha y lo que pidió cada uno.

### Cuándo se elige

En el Master, en el despachador que cada 500 ms envía a los Workers conectados sus trabajos. Un trabajo enviado sin `--node` queda en la cola sin nodo; en cada vuelta, el despachador intenta asignarle uno. Elegir en el Master, y no al enviar, permite:

- esperar a que haya un Worker que pueda con el trabajo, en vez de fallar;
- volver a elegir si el Worker se cae y el trabajo se reintenta (`--retries`).

### Cómo se elige

1. **Solo Workers conectados** (con el canal de trabajos abierto) y no revocados.
2. **Descarta** los que:
   - no dicen qué tipos aceptan (versión anterior);
   - no aceptan el tipo;
   - admiten menos tiempo del pedido con `--timeout` (sin `--timeout`, el Worker usa el máximo del tipo, ver Fase 3);
   - tienen un presupuesto menor que lo pedido con `--cpus` o `--memory`;
   - no cumplen los requisitos (`--architectures`, `--min-cpus`, `--min-memory` con la memoria disponible de la última telemetría). El Worker los vuelve a comprobar al recibirlo, con datos del momento.
3. **Presupuesto:** cada trabajo en marcha ocupa lo que pidió (`--cpus`, `--memory`) o, si no pidió nada, todo el presupuesto del Worker, que es su límite real. Un Worker sin CPU o memoria libre para el trabajo no se elige: el trabajo espera. Así ningún Worker supera su presupuesto con los trabajos que reparte el Master. Para que quepan varios a la vez en un Worker, hay que pedir `--cpus` y `--memory`.
3b. **Memoria del dueño** (11-12-2026): el presupuesto es una parte de la RAM, use lo que use el dueño. Por eso se le deja una reserva (el 5 % de la RAM, al menos 512 MiB). Un trabajo con `--memory` solo va a un Worker donde ese límite cabe en la memoria libre de la última telemetría, menos la reserva y lo prometido a trabajos que aún no arrancaron; si no, espera ("only N of memory is free there now"). Uno sin `--memory` lo arranca el Worker con lo libre en ese momento como límite (no con todo el presupuesto), así que si se pasa muere el trabajo y no los programas del dueño. Los trabajos ya en marcha pueden crecer hasta su límite: eso no se vigila.
4. **Puntuación:** entre los que quedan, el de más CPU libre en proporción a su presupuesto; a igualdad, el de más memoria disponible, y después por nombre (para que sea reproducible). **Antes que todo eso, si el trabajo lleva ficheros** (11-12-2026): el Worker donde llegan antes, en segundos enteros (la latencia al Master más su tamaño a la velocidad medida), si esa velocidad se conoce para todos los posibles. El Master la mide al enviar a cada Worker un fichero de 16 MiB o más, sin contar los últimos 4 MiB, que al parar el reloj aún estaban en cola (media con la medida anterior, columna `nodes.download_bps`). `fusion job show` lo dice: "its files arrive there in about N s".
4b. **Lotes con Workers de distinta velocidad** (11-12-2026). Para cada lote, el Master calcula cuánto tarda cada Worker en un trozo *de ese lote*: la media de sus trozos acabados o, si aún no acabó ninguno, al menos lo que lleva el que tiene en marcha. No le da un trozo a un Worker que lo acabaría después de que los más rápidos acaben todos los que quedan ("a piece of this batch takes it about N s; the faster Workers should end the M piece(s) left in about K s"). Un Worker sin medida sí recibe trozos: así se mide. Se mide por lote, y no por tipo ni por la calibración de compilar, porque cada escena tarda distinto.
   **Copia del trozo lento:** cuando no queda ningún trozo del lote en cola y uno lleva en marcha más del doble de la media de los trozos acabados del lote, el Master pone en cola una copia que no puede ir al mismo Worker. Cuenta la primera de las dos que acaba. La otra se cancela ("not needed: another run of this piece completed first") y no gasta reintentos. Así un Worker lento, o uno que se cayó y aún está en su espera de 150 s, no retrasa el lote. `fusion batch show` lo marca con "(su copia, acabó antes)". No se copian los trabajos de tipos no repetibles (`"idempotent": false`) ni los lotes enviados con `--node`; cada trozo tiene como mucho una copia, y una copia nunca congela ni para otros trabajos para hacerse sitio. Un trozo que falló no cuenta para la medida: un Worker cuyo programa falla al segundo no debe parecer el más rápido.
5. **Registro:** el trabajo guarda por qué se eligió ese Worker y por qué no los demás, o por qué espera. `fusion job show` lo muestra.

### Lo que no hace todavía

- Los trabajos enviados con `--node` cuentan para el presupuesto, pero el Master no los retiene si no caben (como hasta ahora).
- Las unidades de compilación no cuentan para el presupuesto de trabajos (tienen sus propias plazas).
- Un trabajo que un Worker rechaza (por ejemplo, porque en ese momento no tiene la memoria pedida) no se reintenta en otro: eso es la 5b.
- La latencia y la velocidad de la red no puntúan: un trabajo de la Fase 3 envía muy pocos datos. Se añadirán con los trabajos que transfieren ficheros (Fase 7).

## 5b: prioridades y reintentos

### Prioridades (P1)

- `fusion job submit --priority low|normal|high` (por defecto `normal`), guardada como -1, 0 o 1 (columna `priority`; los trabajos anteriores cuentan como `normal`).
- El Master elige Worker para los trabajos sin `--node`, y envía a cada Worker sus trabajos, por prioridad y, a igualdad, por antigüedad.
- **Límite:** un trabajo de prioridad alta que espera no reserva el Worker que va a necesitar. Si detrás vienen trabajos pequeños (con `--cpus` y `--memory`) que caben en el hueco que deja uno al terminar, pueden ir ocupándolo antes de que quede sitio para el grande. Con trabajos sin límites (los que ocupan todo el Worker) no pasa: al quedar libre, se lo lleva el de más prioridad. Si hiciera falta, se añadirá una reserva; quitar trabajos en marcha para dejar sitio es la expropiación (P2, en 5d).

### Reintentos por tipo de fallo (R1)

- `--retries <n>` sigue siendo el máximo de reintentos. `--retry-on` dice qué causas los usan:

  | Causa | Cuándo |
  |---|---|
  | `disconnect` | El Worker se desconecta y no recupera el trabajo (valor por defecto, el comportamiento anterior) |
  | `error` | El Worker no pudo arrancarlo |
  | `exit` | Termina con un código distinto de 0 o lo mata una señal |
  | `timeout` | Supera su tiempo máximo |
  | `oom` | Supera su límite de memoria |
  | `rejected` | El Worker lo rechaza (requisitos, límites que no puede aplicar, tipo desconocido) |

- Una cancelación del usuario nunca se reintenta.
- **Espera:** tras un fallo del propio trabajo, no se vuelve a enviar antes de 1 s, 2 s, 4 s… (dobla en cada intento, como mucho 60 s; columna `not_before_ms`). Tras una desconexión no se espera, porque el fallo es del enlace y no del trabajo.
- Si el Master eligió el Worker, al reintentar lo vuelve a elegir (puede ser el mismo, si sigue siendo el mejor).
- **Registro:** cada reintento y cada renuncia queda en el registro del sistema del trabajo (`fusion job logs`, líneas `[fusion]`), con la causa: "retrying in 2 s (attempt 3 of 3)", "not retried: --retry-on does not include exit", "not retried: no attempts left (3 of 3)". Las renuncias solo se registran si el trabajo tenía reintentos.

### Tipos repetibles o no (R2)

- Cada tipo de `job-types.json` puede llevar `"idempotent": false`. El Worker lo anuncia al registrarse (campo nuevo `JobTypeInfo.not_idempotent`; un Worker anterior no lo envía y sus tipos cuentan como repetibles, como hasta ahora).
- Al enviar un trabajo, el Master apunta si su tipo no es repetible **en ese Worker** (columna `not_idempotent`). Si falla por cualquier causa, incluida una desconexión, no se reintenta solo: queda terminado y el registro dice cómo repetirlo.
- `fusion job retry <id>` vuelve a encolar un trabajo que terminó sin completarse (`failed`, `timed_out`, `oom_killed`, `interrupted`, `rejected` o `cancelled`) con un intento más. Un trabajo `completed` o todavía activo no se puede reintentar.

### Pruebas

- Tests con la base de datos: orden por prioridad; reintento solo de las causas pedidas, con espera; renuncia al agotar intentos; cancelación nunca reintentada; tipo no repetible que espera a `job retry`. Se comprobó que fallan si se quita el orden por prioridad, la espera o la comprobación de idempotencia.
- Extremo a extremo (`phase5_assign`): un tipo que sale con código 1 se reintenta y termina `failed` con 2/2 intentos; un tipo no repetible no se reintenta y `job retry` lo ejecuta otra vez.
- En los equipos (07-12-2026, ASUS como Master y Worker, X280 por Wi-Fi):
  - un tipo que sale con código 3, con `--retries 2 --retry-on exit`, se ejecutó tres veces (esperando 1 s y 2 s) y terminó diciendo "no attempts left (3 of 3)";
  - el mismo con `--retries 2` sin `--retry-on` no se reintentó ("--retry-on does not include exit");
  - un tipo no repetible del X280 no se reintentó y `fusion job retry` lo volvió a ejecutar;
  - con los dos Workers ocupados, se enviaron un trabajo de prioridad baja, uno normal y uno alta, en ese orden: arrancaron alta, normal y baja.

## 5c: drenar, pausar y ceder la CPU

### Drenar (D3)

- `fusion nodes drain <nodo>`, en el Master: en menos de un segundo el nodo deja de recibir trabajos y unidades de compilación; los que tiene terminan. `fusion nodes list` dice "draining (N job(s) left)" y luego "drained (no jobs left)": entonces se puede actualizar o apagar sin interrumpir nada. `fusion nodes undrain <nodo>` lo devuelve al reparto.
- Se guarda en la base de datos del Master (columna `nodes.drained`), así que sobrevive a reinicios del Master y del Worker. Un trabajo enviado con `--node` a un nodo drenado espera; uno sin `--node` va a otro Worker, y `fusion job show` dice por qué no a ese ("drained").

### Pausar

- `fusion worker pause`, en el equipo del Worker (lo usa su dueño, sin pasar por el Master): en menos de un segundo congela sus trabajos (`cgroup.freeze`, no los mata), para las unidades de compilación que tenga y avisa al Master, que no le envía nada nuevo. `fusion worker resume` los descongela.
- El tiempo en pausa no cuenta para el `--timeout` de un trabajo.
- La pausa es un fichero `paused` en el directorio del Worker, así que sigue tras reiniciarlo. Funciona aunque el Worker no esté arrancado. El Master la ve en el latido (campo nuevo `HeartbeatRequest.paused`; un Worker anterior no lo envía y nunca cuenta como pausado) y `fusion nodes list` dice "paused by its owner".
- Sin cgroups (`--allow-unlimited`), la pausa no puede congelar los trabajos que ya corren, y lo dice.

### Ceder la CPU

- El Worker se relanza en su scope de systemd con `CPUWeight=20` (por defecto es 100): con la CPU llena, el dueño del equipo tiene preferencia sobre los trabajos, que se reparten lo que sobra. Se cambia con `--cpu-weight <1-10000>`. Si systemd no acepta el peso, el Worker arranca sin él y lo avisa.
- **Afinidad:** `fusion worker join --cpu-affinity 2-3` (o `0,2,4`) fija el Worker, todos sus hilos, sus trabajos y sus unidades de compilación en esas CPUs; las demás quedan para el dueño. Sin `--max-job-cpus`, el presupuesto pasa a ser esas CPUs (no "todas menos una"). Funciona con y sin cgroups (es `sched_setaffinity`, que los procesos hijos heredan).
- **Worker en el equipo del Master (5e.7, 13-12-2026):** si la dirección del Master que se le da a `fusion worker join` es de este mismo equipo (`127.0.0.1` o una de sus direcciones), el presupuesto por defecto son **todas** las CPUs, no "todas menos una": los trabajos solo se lanzan en el Master, así que ahí siempre los lanza el dueño de ese equipo, como si ejecutara el programa él mismo (un render de 24 fotogramas: +6,4 % sobre Blender solo con la reserva, +2,2 % sin ella). Las unidades de compilación de builds de otros nodos siguen dejándole un hilo (15 de 16). `--max-job-cpus`, `--cpu-affinity` y `fusion worker budget` mandan sobre esto. *Atajo:* un Master encontrado por mDNS no se comprueba; ese Worker se queda con la reserva.

### Cambiar el presupuesto sin reiniciar

- `fusion worker budget --cpus/--memory/--pids` escribe el archivo `budget` en la carpeta del Worker (solo lo que se indica; `--reset` lo borra). El Worker lo lee cada segundo, como la marca de pausa, así que solo lo cambia quien maneja el equipo. Se aplica también al volver a arrancar.
- El Worker cambia los límites de su cgroup de trabajos (`memory.max`, `cpu.max`, `pids.max`) y los trabajos siguientes reciben el nuevo presupuesto. Si los trabajos en marcha ya usan más memoria que el nuevo límite, no lo cambia y lo dice: bajarlo los mataría.
- El latido lleva el presupuesto (campo nuevo `HeartbeatRequest.budget`) y se envía en el momento del cambio, así que el Master reparte enseguida con el presupuesto nuevo. Un Worker anterior no lo envía y el Master sigue con el del registro.
- Pruebas: unitarias (el archivo solo cambia lo que dice; un presupuesto menor vale para el siguiente trabajo), extremo a extremo en `phase5_assign` (con 0.5 CPUs un trabajo de 1 CPU espera y dice por qué; con `--reset` termina; se comprobó que falla sin el cambio) y con cgroups reales en `phase3b_limits` (rechaza bajar la memoria por debajo de lo usado; aplica `memory.max` y `cpu.max` con un trabajo en marcha).

### Lo que no hace todavía

- Pausar sola con batería o "modo juego": eso son los perfiles de la Fase 6.
- Fijar los trabajos a unos núcleos concretos (afinidad).

### Pruebas

- Tests con la base de datos: un nodo drenado no recibe trabajos y se dice por qué; uno pausado tampoco. Se comprobó que fallan si se quita el filtro.
- Extremo a extremo (`phase5_assign`): un trabajo espera mientras su Worker está drenado o pausado y termina al volver.
- Con cgroups reales (`phase3b_limits`, ignorado por defecto): el scope tiene `cpu.weight` 20; al pausar, el trabajo queda congelado 6 s sin avanzar y con `--timeout 5` no caduca; al reanudar, termina.
- En el ASUS (08-12-2026), con un Master de prueba y un Worker que cuenta como otro equipo, un build de 48 unidades: normal, 29 al Worker; drenado, 0; de vuelta, 33; pausado, 0, sin que el Worker rechace ninguna; reanudado, 47.
- En los equipos (08-12-2026, ASUS como Master y Worker, X280 por Wi-Fi):
  - el Worker del X280 corre con `cpu.weight` 20;
  - drenado el X280, un trabajo sin `--node` fue al ASUS y `job show` dijo por qué no al X280; uno con `--node` esperó ("Waiting: … is drained") y terminó al quitar el drenado;
  - pausado el X280 con un `ticker` en marcha y `--timeout 20`: 10 s congelado sin avanzar (6 de 15 líneas), un trabajo nuevo con `--node` esperó, y al reanudar los dos terminaron (el `ticker`, con sus 15 líneas en 28,7 s, sin caducar);
  - builds de 48 unidades lanzados desde el X280: normal, 48 al ASUS; con el Worker del ASUS drenado, 0; de vuelta, 36; pausado, 0, sin ningún rechazo; reanudado, 48.
  - **Fallo encontrado y corregido:** un trabajo con `--node` a un Worker pausado se enviaba igualmente (y quedaba congelado). Ahora espera como con uno drenado; test con la base de datos y en `phase5_assign`, comprobado que falla sin el arreglo.

## 5d: expropiación, métricas y caos

### Expropiación (P2)

- Si un trabajo sin `--node` no cabe en ningún Worker, el Master busca uno donde **congelar trabajos de menor prioridad** le haga sitio: los de prioridad más baja primero y, entre iguales, los más nuevos. Elige el Worker que necesita congelar menos trabajos (a igualdad, por nombre).
- Congelar es `cgroup.freeze` en el cgroup del trabajo: no pierde nada y su tiempo máximo no cuenta mientras está congelado. Solo se hace en Workers que lo anuncian al registrarse (campo nuevo `JobSupport.can_freeze`, verdadero con cgroups). Un Worker anterior o sin cgroups nunca recibe la orden (mensaje nuevo `JobFreeze`, sin cambiar la versión del protocolo).
- **Solo libera CPU:** un trabajo congelado sigue ocupando su memoria. Si lo que falta es memoria, no se congela nada y el trabajo espera.
- Un trabajo congelado **sigue contando como ocupado** para los trabajos de su prioridad o menor: nadie que no esté por encima puede quitarle el sitio. Los de prioridad mayor sí pueden usarlo (sin congelar a nadie más).
- **Descongelar:** en cada vuelta del despachador (cada 500 ms), antes de colocar trabajos nuevos, se descongelan los que vuelven a caber, de mayor a menor prioridad; si uno no cabe, los de detrás esperan, para no adelantarlo.
- El Master guarda lo que quiere y lo que ya envió (columnas `freeze_wanted` y `freeze_sent`, como con la cancelación), así que la orden se envía una vez. Al reintentar un trabajo, empieza sin congelar.
- **Se ve:** `fusion job show` dice "running (frozen for a higher-priority job)"; el urgente dice en `Placement` a quién congeló; el registro del trabajo congelado (`fusion job logs`) tiene "frozen to make room for higher-priority job …" y "thawed: there is room for it again". Cancelar un trabajo congelado lo descongela primero, para que reciba la señal.

### En un Worker que no puede congelar

Sin cgroups (por ejemplo, con `--allow-unlimited`) no se puede congelar. Entonces el Master **para** trabajos de menor prioridad y los vuelve a poner en cola:

- solo los que se pueden repetir (su tipo es idempotente) y que eligió el Master: uno enviado con `--node` volvería al mismo Worker;
- parar libera también su memoria, no solo la CPU;
- el trabajo parado vuelve a la cola sin gastar un intento (se le suma uno a su máximo), y se elige otra vez su Worker;
- el urgente espera ("is stopping lower-priority job(s)") hasta que los parados terminan; mientras, no se para ninguno más;
- si el usuario cancela uno que se estaba parando, queda cancelado;
- con dos Workers igual de buenos, se prefiere el que congela (no se pierde nada) al que para.

### Lo que P2 no hace todavía

- Las unidades de compilación no congelan trabajos, ni al revés (tienen sus propias plazas).
- Un trabajo enviado con `--node` no congela a nadie: espera como hasta ahora.
- Si el Worker no logra congelar (por ejemplo, porque falla al escribir en el cgroup), solo lo apunta en su registro, y los dos trabajos se reparten la CPU.

### Pruebas de P2

- Con trabajos simulados (`assign.rs`): se congela lo mínimo y nunca un trabajo de igual o mayor prioridad; gana el Worker que necesita congelar menos; con la memoria llena o en un Worker que no puede congelar, no se congela nada; uno congelado no se descongela mientras corre el urgente, y después se descongelan de mayor a menor prioridad sin adelantarse.
- Con la base de datos (`jobs.rs`): ciclo completo con las órdenes enviadas una sola vez; un trabajo de la misma prioridad que el congelado no le quita el sitio. Se comprobó que los tests fallan si no se descongela o si se congela cualquier prioridad.
- Con cgroups reales (`phase3b_limits`, ignorado por defecto): el trabajo bajo queda congelado (`frozen 1`), el alto termina, y el bajo termina bien aunque tardó más que su `--timeout 5`.
- En los equipos (08-12-2026, ASUS como Master, Worker del ASUS drenado, X280 por Wi-Fi): un `ticker` de prioridad baja (`--timeout 20`) en el X280, y a los 3 s uno de prioridad alta con `--cpus 1`. El bajo quedó congelado (`frozen 1` en su cgroup del X280), el alto se ejecutó (15,2 s), y el bajo se descongeló y terminó con sus 15 líneas en 30,6 s, sin caducar.

### Métricas (E2)

- **Uso real:** al terminar cada trabajo, el Worker lee de su cgroup el tiempo de CPU (`usage_usec` de `cpu.stat`) y el pico de memoria (`memory.peak`) y los envía con el evento final (campos nuevos de `JobComplete` y `JobFailed`; 0 = no se sabe, como sin cgroups o con un Worker anterior). El Master los guarda (`used_cpu_usec`, `used_memory_peak_bytes`) y `fusion job show` dice "Used: CPU 4.270 s (1.01 CPUs on average), memory peak 3.2 MiB".
- **`fusion job stats [--minutes 60]`:** cuántos trabajos terminaron en ese tiempo y cómo, trabajos por minuto, cuántos corren y esperan ahora, el tiempo en la cola (desde que se envió hasta que arrancó, reintentos incluidos: mediana, percentil 95 y máximo) y, por Worker, la CPU que usaron sus trabajos frente a la reservada para ellos (media ponderada por duración) y el mayor pico de memoria.
- **Límites:** el tiempo congelado o pausado cuenta como tiempo en marcha, así que baja el porcentaje de uso; las unidades de compilación no entran (no se guardan como trabajos); el dashboard es la Fase 6.

### Pruebas de E2

- Con la base de datos: el uso se guarda, y un 0 queda como "no se sabe". Percentiles por rango más cercano.
- Extremo a extremo (`phase5_assign`): `job stats` cuenta los trabajos terminados, la cola y dice que el uso real no se sabe con Workers sin cgroups. Con cgroups reales (`phase3b_limits`): `job show` tiene "Used:" y `job stats` la CPU reservada.
- En los equipos (08-12-2026): tres `primos` con `--cpus 1` en el X280 usaron 1,00–1,01 CPUs (4,3–6,9 s de CPU, pico de 3,2–3,5 MiB); dos `sleep 2` en el ASUS, 0,001 s de CPU. `job stats`: 5 terminados, 1,25 por minuto, cola de 0,4 s de mediana, X280 al 100 % de lo reservado y ASUS al 0 %.

### Pruebas de caos (R6)

**Qué se comprueba** (`crates/fusion-cli/tests/phase5_chaos.rs`, en la suite normal, unos 15 s):

- `kills_and_cuts_lose_no_job`: un Master y dos Workers con 24 trabajos que imprimen 40 líneas numeradas. Mientras corren, se mata con SIGKILL un Worker y vuelve; se mata con SIGKILL el Master y vuelve; se corta en silencio la red de otro Worker y, cortada, se mata, y vuelve. Al final: todos `completed`, sin pasar de sus intentos, la salida de cada uno es exactamente una ejecución entera (ni trozos ni duplicados), no queda ningún proceso de un trabajo y `PRAGMA integrity_check` da `ok` con los 24 trabajos.
- `a_full_disk_on_the_master_corrupts_and_loses_nothing`: el Master corre con un límite de tamaño de fichero (`prlimit --fsize`), así que sus escrituras fallan como con el disco lleno; seis trabajos sacan 1,4 MB de salida en total. La base de datos sigue íntegra; al quitar el límite, con el Master en marcha, los seis terminan con su salida entera, sin huecos.

**Fallos que encontró, ya corregidos:**

1. **Salida perdida si el Master caía:** lo que el Worker estaba enviando cuando el Master murió se perdía, y el trabajo terminaba `completed` con la salida a medias. Ahora cada trozo lleva su posición (`JobProgress.offset`), el Worker guarda la salida de sus trabajos (hasta 1 MiB por salida) y, al reconectar, la envía otra vez antes de los eventos finales; el Master solo guarda lo que le falta, y apunta en el registro si falta un trozo. Como un Master anterior guardaría el reenvío dos veces, solo se hace con el protocolo 6 (`OUTPUT_OFFSETS`, negociado: con nodos anteriores, todo como antes).
2. **Salida mezclada en los reintentos:** la salida de un intento cortado se juntaba con la del siguiente. Ahora cada trozo guarda su intento (columna `job_logs.attempt`) y `fusion job logs` muestra el último; `--all-attempts`, todos.
3. **Eventos perdidos con el disco lleno:** el Master descartaba el evento que no podía guardar (un trabajo podía quedarse `running` para siempre). Ahora, si el fallo es de almacenamiento, cierra el canal de ese Worker, que vuelve a enviarlo todo al reconectarse cada 5 s hasta que haya sitio. Lo mismo si falla al retomar los trabajos de un Worker que vuelve.
4. **Rechazos perdidos:** el Worker no guardaba un rechazo para reenviarlo; si se perdía, el trabajo acababa `interrupted` en vez de `rejected`. Ahora lo guarda como un evento final.

Cada arreglo tiene un test que falla sin él (comprobado quitándolo): sin el reenvío falla 3 de 3 veces; sin cerrar el canal, los trabajos se quedan `running`.

**En los equipos** (08-12-2026, ASUS como Master, Worker del ASUS drenado, X280 por Wi-Fi; `target/ab/r6-hw.sh` y `r6-disk.sh`):

- seis `ticker` con `--retries 5` en el X280: `kill -9` del Worker del X280 a los 4 s y vuelta; `kill -9` del Master 8 s después y vuelta. Los seis terminaron en el segundo intento, cada uno con sus 15 líneas exactas.
- disco lleno en el Master (copia de la base de datos antes): seis `echo` de 160 KB al X280. El Master cerró el canal ("Could not store a job event … closing its job channel"), la base de datos siguió íntegra y, al quitar el límite sin reiniciar, los seis terminaron en el primer intento con sus 160 040 bytes, sin huecos. La primera vez, con argumentos de más de 4 KB, aparecieron los fallos 3 (al retomar) y 4.

**Lo que no cubre:**

- El corte de red en los equipos ya se probó antes (T410, 29-11-2026; corte silencioso en `phase4e_disconnections`); por cable, la semana del 14-12.
- Un Worker que muere y no vuelve conserva sus trabajos 150 s antes de que se reintenten (para no repetir trabajo si vuelve); la prueba no espera tanto.
- Disco lleno en el Worker: lo que escribe es el directorio de cada trabajo; un trabajo que no puede escribir falla y se reintenta según `--retry-on`.
- Más de 1 MiB de salida por salida perdida en un corte: se avisa en el registro ("bytes … were lost"), no se recupera.

## Sobrecoste de Fusion (E1, 11-12-2026)

Lo que cuesta Fusion en sí, sin contar el trabajo. Se mide con `bench/overhead.sh` en el ASUS, con el Master y su Worker en la misma máquina y los demás Workers drenados: 60 s en reposo, 200 trabajos cortos (`echo`) seguidos y 10 trabajos que escriben 8 MiB de salida cada uno.

| Medida | Resultado | Objetivo |
|---|---|---|
| CPU en reposo | Master 0,4-0,5 %, Worker 0,1 % | Master < 1 %, Worker < 0,5 % |
| Memoria (RSS) | Master 21-35 MiB, Worker 15-47 MiB | < 64 MiB cada uno |
| Trabajo corto, de punta a punta | 10-11 ms (200 en 2,0-2,3 s) | < 50 ms |
| CPU por trabajo corto | Master 2-3 ms, Worker 2 ms | < 5 ms cada uno |
| Espera de un trabajo recién enviado con la cola vacía | 0,4-0,5 s | < 0,6 s (una vuelta del repartidor) |
| Salida enviada al Master | 8 MiB en 0,3 s (unos 25 MB/s); Master 61 ms de CPU | > 10 MB/s; < 10 ms de CPU por MB |

**Lo que se corrigió al medir.** Al principio, un trabajo que escribía 8 MiB tardaba 3,1 s, cuando el programa solo tarda menos de 0,1 s, y el Master gastaba 602 ms de CPU. El programa escribe de 4 KiB en 4 KiB y el Worker enviaba cada lectura como un evento (unos 900 por trabajo); el Master guardaba cada uno con dos commits en disco. Ahora:

- el Worker junta en un evento lo que ya hay en la tubería, hasta 64 KiB, sin esperar a más (128 eventos para 8 MiB);
- el Master guarda cada evento en un solo commit, con `BEGIN IMMEDIATE`. La primera versión usaba una transacción normal: empieza leyendo, y si otra conexión escribe antes de que ella escriba, SQLite contesta "database is locked" sin esperar. El Master cerraba entonces el canal del Worker y se perdía salida. Se vio en la medida, antes de darlo por bueno.

Resultado: de 3,1 a 0,3 s por trabajo, y de 602 a 61 ms de CPU del Master.

**Repetida el 13-12-2026** (tras la 5e, binario 51cb7690a724): en reposo Master 0,67 % de CPU y Worker 0,12 %; memoria Master 28-39 MiB y Worker 26-48 MiB; 200 trabajos cortos en 2,09 s (10 ms cada uno, 2 ms de CPU en el Master y 2 en el Worker); 8 MiB de salida en 0,37 s por trabajo (unos 22 MB/s), con 57 ms de CPU del Master (7 ms por MB). Todo dentro de los objetivos. Al repetirla salió un fallo del propio `overhead.sh`: ponía `--data-dir` detrás de los argumentos del trabajo, que se lo tragaban, así que los lotes iban al Master por defecto; ahora va delante y el script para si el lote no se creó.

**Lo que no se mide aquí:** la red. Con un Worker remoto se suma su latencia al Master; el desglose de las unidades de compilación por Wi-Fi y por cable está en la 4f (`FUSION_TIMINGS=1`).

## Con el T410 (11-12-2026)

Se repitieron todas las pruebas de 5a a 5d en los equipos con el T410 como Worker, conectado por cable. Había un Master de prueba en el ASUS (no la base de datos real), el Worker del ASUS y el X280 drenado. Scripts: `target/rm/p5-t410.sh` y `r6-t410.sh`. Los tipos `flaky` (sale con código 3), `once` (igual, pero no repetible) y `primos` (gasta CPU) solo estaban en el T410.

- **5a:**
  - `flaky` fue al T410 ("asus: does not run flaky");
  - con `--min-cpus 8`, el trabajo fue al ASUS ("t410: has 4 logical CPUs");
  - con `--architectures aarch64`, esperó, diciendo la arquitectura de cada Worker.
- **5b:**
  - `flaky` con `--retries 2 --retry-on exit` se ejecutó 3 veces (esperas de 1 s y 2 s) y terminó con "no attempts left (3 of 3)";
  - sin `--retry-on` no se reintentó;
  - `once` no se reintentó solo, y `fusion job retry` lo volvió a ejecutar;
  - con el T410 lleno (tres `sleep 8`), arrancaron alta, normal y baja, en ese orden y con 0,5 s entre cada uno.
- **5c:**
  - el Worker corre con `cpu.weight` 20 (en su scope);
  - drenado el T410, un trabajo con `--node` esperó ("t410 is drained") y uno sin `--node` fue al ASUS, diciendo por qué no al T410;
  - pausado con un `ticker` en marcha, en 10 s no avanzó (6 de 15 líneas), y un trabajo nuevo esperó ("paused by its owner"); al reanudar, el `ticker` terminó con sus 15 líneas en 29,1 s, sin caducar con su `--timeout 20`;
  - con `fusion worker budget --cpus 1`, un `primos --cpus 2` esperó ("its budget is 1 CPUs"), y con `--reset` se ejecutó en el T410.
- **5d:**
  - **P2:** un `ticker` bajo con `--cpus 3` quedó congelado (`frozen 1`) al llegar uno alto. El alto tardó 15,05 s, y el bajo se descongeló y terminó con sus 15 líneas en 30,5 s.
  - **E2:** tres `primos` usaron 0,99 CPUs cada uno. `job stats` dijo 22 trabajos en 10 min (2,2 por minuto), una mediana de 0,3 s en la cola y el uso de cada Worker.
  - **R6:** con seis `ticker` en el T410, se hizo `kill -9` de su Worker a los 4 s y se volvió a arrancar, y 8 s después `kill -9` del Master, que también se volvió a arrancar. Los seis terminaron en el segundo intento, cada uno con sus 15 líneas exactas. No quedó ningún proceso de un trabajo y `integrity_check` dio `ok`. La prueba de disco lleno es del Master y no se repitió.
