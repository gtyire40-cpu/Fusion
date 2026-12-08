# Fase 5: planificador y presupuestos

Objetivo de la fase (ver [ROADMAP](../ROADMAP.md#fase-5-scheduler-y-resource-manager)): que el Master decida dónde se ejecuta cada trabajo y que nadie supere el presupuesto de un Worker. Entregable: `fusion job submit` ya no necesita `--node`. Criterio de finalización: con varios trabajos a la vez, el reparto respeta los presupuestos y ningún Worker supera su límite.

Este documento trata los **trabajos** (`fusion job`). Las unidades de compilación de la Fase 4 tienen su propio planificador (`fusion-scheduler`, ver [compilacion-distribuida.md](compilacion-distribuida.md)).

## Partes

| Parte | Qué | Estado |
|---|---|---|
| **5a** | Elegir Worker: `job submit` sin `--node`; filtrado por tipo, requisitos y presupuesto; puntuación; registro de la decisión; volver a elegir al reintentar | Implementada y probada en el ASUS y el X280 (07-12-2026) |
| **5b** | Cola con prioridades (P1) y reintentos por tipo de fallo, con tipos repetibles o no (R1, R2) | Implementada y probada en el ASUS y el X280 (07-12-2026) |
| **5c** | Modo drenar (D3), pausar cuando el usuario necesita su equipo y prioridad baja de CPU para los trabajos | Implementada; probada en el ASUS (08-12-2026), faltan el T410 y el X280 |
| **5d** | Expropiación (P2), métricas (E2) y pruebas de caos (R6) | Pendiente |

## 5a: elegir Worker

### Qué sabe el Master de cada Worker

- **Al registrarse** (campo nuevo `NodeRegister.jobs`, sin cambiar la versión del protocolo): los tipos de trabajo que acepta, con el tiempo máximo de cada uno, y su presupuesto para trabajos (CPU y memoria). Un Worker anterior no lo envía: no se elige automáticamente, pero `--node` sigue funcionando con él.
- **Por la telemetría** (cada 30 s): arquitectura, hilos lógicos y memoria disponible.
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
4. **Puntuación:** entre los que quedan, el de más CPU libre en proporción a su presupuesto; a igualdad, el de más memoria disponible, y después por nombre (para que sea reproducible).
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

### Lo que no hace todavía

- Pausar sola con batería o "modo juego": eso son los perfiles de la Fase 6.
- Fijar los trabajos a unos núcleos concretos (afinidad).
- Cambiar el presupuesto (`--max-job-*`) sin reiniciar el Worker.

### Pruebas

- Tests con la base de datos: un nodo drenado no recibe trabajos y se dice por qué; uno pausado tampoco. Se comprobó que fallan si se quita el filtro.
- Extremo a extremo (`phase5_assign`): un trabajo espera mientras su Worker está drenado o pausado y termina al volver.
- Con cgroups reales (`phase3b_limits`, ignorado por defecto): el scope tiene `cpu.weight` 20; al pausar, el trabajo queda congelado 6 s sin avanzar y con `--timeout 5` no caduca; al reanudar, termina.
- En el ASUS (08-12-2026), con un Master de prueba y un Worker que cuenta como otro equipo, un build de 48 unidades: normal, 29 al Worker; drenado, 0; de vuelta, 33; pausado, 0, sin que el Worker rechace ninguna; reanudado, 47.
