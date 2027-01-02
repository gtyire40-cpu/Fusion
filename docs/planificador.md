# Planificador y presupuestos

*English: [en/scheduler.md](en/scheduler.md)*

Cómo decide el Master dónde se ejecuta cada trabajo (`fusion job`) sin que ningún Worker pase de su presupuesto. Las unidades de compilación tienen su propio planificador: ver [compilacion-distribuida.md](compilacion-distribuida.md).

## 1. Elegir Worker

### Qué sabe el Master de cada Worker

- **Al registrarse:** los tipos de trabajo que acepta, con el tiempo máximo de cada uno y si se pueden repetir, y su presupuesto para trabajos (CPU y memoria).
- **Por la telemetría** (cada 3 s): arquitectura, hilos, memoria disponible, presupuesto actual y si está en pausa.
- **Por la base de datos:** los trabajos que tiene en marcha y lo que pidió cada uno.

### Cuándo se elige

En el Master, en el repartidor que envía a los Workers sus trabajos: cada 500 ms, y al momento cuando llega un trabajo nuevo o acaba uno. Un trabajo sin `--node` queda en la cola hasta que hay un Worker que puede con él. Así espera en vez de fallar, y si se reintenta se vuelve a elegir Worker.

### Límites automáticos

`--cpus auto` y `--memory auto`, en `fusion job submit` y `fusion type run`: Fusion pide por cada trabajo lo que los de su tipo usan de verdad, para que quepan varios a la vez.

- **Por defecto** (desde la 0.1.9): el límite que no se pone es `auto`, y el envío lo dice en una línea. `all` da el Worker entero, como antes sin nada (`--cpus all --memory all`). Antes, con solo `--cpus`, la memoria reservaba el Worker entero y los trabajos iban de uno en uno por pequeños que fueran. Medido en el ASUS la noche del 31-12-2026, 5 rondas alternas, con el equipo por debajo de 60 °C al empezar: sin poner nada, 2,24 s (RSD 1,9 %) frente a 13,34 s (0,3 %) con `--cpus all --memory all`, 6,0 veces, **aceptado**, con los mismos límites que `auto` (1 CPU y 128 MiB por trozo). En el panel, la casilla «Fusion pone los límites» viene marcada; los programas que llaman a Fusion (render, build, aplicaciones) no cambian. Las explicaciones de `auto` salen por la salida de errores: la primera línea de la salida normal sigue siendo la del trabajo.

- **Con `--node`:** también valen. Como nadie elige su equipo, los números se ponen al encolarlo, con lo que se sabía entonces, y no cambian después (los que coloca el Master los reciben al repartirlos, ya con lo medido). Si se queda sin memoria, vuelve a la cola sin ese límite **en el mismo equipo**: se pidió ese.
- **De dónde sale:** de los trabajos medidos de los últimos 30 días, a partir de 3. En un lote, de sus propios trozos en cuanto hay 3 medidos. Si nadie ha medido antes ese tipo, basta el primer trozo del lote: corre con un Worker entero y los demás reciben lo que usó, con el doble de margen en memoria hasta que haya 3. Los de menos de 0,2 s no se miden.
- **CPU:** los núcleos que usó como mucho con el Worker entero. Si es más de la mitad del Worker, no se limita: no cabrían dos. Si uno limitado tenía más hilos esperando CPU que núcleos, se tiene en cuenta.
- **Memoria:** la mayor vista y la mitad más, hasta la siguiente potencia de dos (al menos 64 MiB).
- **No se pierde ningún trabajo por esto:** el que se queda sin memoria por un límite de Fusion se repite sin él y sin gastar un intento, y mientras tanto los demás de su tipo tampoco lo llevan. Un tipo que no se puede repetir (`idempotent: false`) nunca recibe límite de memoria. Donde los límites no caben, o el Worker no puede aplicarlos, el trabajo corre como sin `auto`; también uno enviado con `--node` a un Worker que los rechaza: vuelve a la cola sin ellos.
- **Límites:** los trabajos sueltos comparten una sola cuenta por tipo. Si un tipo hace cosas muy distintas, un trabajo con más hilos de lo habitual irá más lento: pon la cantidad. En un tipo `cacheable`, los núcleos forman parte de la clave del resultado: con `auto` vale también el hecho con el Worker entero, y lo que Fusion adelanta (`predict`) corre con los mismos núcleos que tendrá la petición. Si lo que usa el tipo cambia, los resultados hechos con otra cantidad de núcleos se calculan otra vez.
- **Interruptor (01-01-2027; probado en el ASUS con la 0.1.9 instalada: la casilla se guarda y hace lo que dice):** en «Elegir» del panel, «Límites automáticos» viene marcado. Desmarcado, ningún trabajo recibe límites automáticos, ni siquiera con `--cpus auto` o `--memory auto`: el que no trae cantidades propias se lleva el Worker entero, como antes. Se guarda en la base del Master.
- `fusion job show` dice los límites que ha puesto.
- **Medido en el ASUS (31-12-2026, 16 hilos, enchufado, un solo Worker en el mismo equipo).** 16 compresiones `zstd`, 5 rondas alternadas, mediana (RSD): sin límites 16,2 s (13,2 %), porque corren de una en una; con los límites puestos a mano 2,3 s (11,6 %); con `auto` 2,5 s (6,7 %). Con un tipo que nadie había medido, 4,9 s (8,2 %) cuando esperaba a 3 trozos y 2,9 s (1,3 %) desde que le basta el primero, medido hora y media después en el mismo equipo. Un trozo de 700 MB entre otros de 40: de 15,0 a 3,1 s, ninguno perdido y el grande repetido una vez (una sola ronda, orientativo). Los resultados, iguales en todos los casos. Falta medirlo en un portátil y con varios Workers. No gana nada quien ya pone bien los límites a mano, ni un trabajo que llena él solo el Worker.
- **Otra vez el mismo día por la tarde, con el equipo frío y en reposo** (`target/rm/tres/tres.py`, 5 rondas alternas, valores de cada ronda en `target/rm/tres/resumen-20261231-tarde.txt`). Sin límites 12,80 s (RSD 0,8 %); a mano 2,21 s (1,1 %); `auto` 2,21 s (2,0 %); un tipo nuevo 2,93 s (0,2 %); `auto` con `--node` 2,19 s (1,9 %). Los cuatro, **aceptados** frente a no poner nada (5,8 veces, y 4,4 con el tipo nuevo); `auto` frente a a mano, **no concluyente**: dan lo mismo. `auto` eligió 1 núcleo y 128 MiB, la mitad de memoria que a mano. Un trozo de 700 MB entre otros de 40: de 15,1 a 3,2 s, ninguno perdido, el grande repetido una vez.

### Cómo se elige

1. **Solo Workers conectados**, no revocados, no drenados y no en pausa.
2. **Descarta** los que no aceptan el tipo, admiten menos tiempo del pedido con `--timeout`, tienen menos presupuesto que lo pedido con `--cpus` o `--memory`, o no cumplen los requisitos (`--architectures`, `--min-cpus`, `--min-memory`). El Worker los vuelve a comprobar al recibirlo.
3. **Presupuesto:** cada trabajo en marcha ocupa lo que pidió o, si no pidió nada, todo el presupuesto del Worker. Si no hay sitio, el trabajo espera. Para que quepan varios a la vez en un Worker, pide `--cpus` y `--memory`, con una cantidad o `auto`.
4. **Memoria del dueño:** el Worker deja siempre una reserva (el 5 % de la RAM, al menos 512 MiB). Un trabajo con `--memory` solo va donde ese límite cabe en la memoria libre de ahora, menos la reserva, lo prometido a trabajos que aún no arrancaron y lo que los trabajos en marcha aún pueden crecer hasta su límite. Uno sin `--memory` arranca con ese hueco como límite: si se pasa, muere el trabajo, no los programas del dueño. El Worker repite la cuenta al recibir cada trabajo, también los de `--node`: si no cabe, lo devuelve y el Master lo vuelve a poner en espera sin gastar un intento.
5. **Puntuación:**
   - Si el trabajo lleva archivos, primero el Worker donde llegan antes (latencia más tamaño entre la velocidad medida de la red).
   - Después, el de más CPU libre en proporción a su presupuesto; luego, más memoria disponible; y por último, por nombre.
6. **Lotes con equipos de distinta velocidad:** para cada lote, el Master mide cuánto tarda cada Worker en un trozo de ese lote. No da un trozo a un Worker que lo acabaría después de que los rápidos acaben todos los que quedan, contando lo que les falta del trozo que ya hacen y cuántos trozos hace cada uno a la vez. A un Worker que aún no ha terminado un trozo del lote lo estima con lo que tardó en lotes anteriores del mismo tipo (comparado con los demás Workers de esos lotes) o, si no hay, con su benchmark; si no tiene ninguno, recibe trozos (así se mide). Si aún no ha empezado ningún trozo y ya hay uno terminado, se le suma lo que tarda en recibir la entrada. El Master da por hecho que un Worker tiene un archivo si completó un trabajo con él, y entonces no cuenta su envío. Antes de que termine el primer trozo, un Worker cuyos archivos tardan más de 1 s más en llegar que al primero espera a ese trozo. Cuando los trozos que faltan no llenan la CPU de un Worker, corren junto a los que ya tiene, por encima de su presupuesto: el grupo `jobs` del Worker limita el total y así no queda una última ronda con núcleos parados (no vale para copias).
7. **Copia del trozo lento:** cuando no quedan trozos en cola y uno lleva más del doble de la media de los que tienen los mismos núcleos (si aún no ha acabado ninguno así, más de cinco veces la de los demás), el Master lanza una copia en otro Worker. Vale la que acaba primero; la otra se cancela sin gastar reintentos. No se copian los tipos no repetibles ni los lotes con `--node`. También se copia el trozo enviado a un Worker que se fue sin llegar a decir que empezaba, a los 15 s sin conexión. Probado el 31-12-2026 en el ASUS con Workers de laboratorio, matando uno en ese momento: el lote acaba a los 14 s; antes, a los 151.
8. **Registro:** el trabajo guarda por qué se eligió ese Worker y por qué no los demás, o por qué espera. `fusion job show` lo enseña.

### Worker en el equipo del Master

Si el Master está en el mismo equipo (`fusion worker join 127.0.0.1`), el presupuesto por defecto son **todas** las CPUs, no todas menos una: ahí los trabajos los lanza el propio dueño. Las unidades de compilación de otros equipos le siguen dejando un hilo. `--max-job-cpus`, `--cpu-affinity` y `fusion worker budget` mandan sobre esto. Un Master encontrado por mDNS no se comprueba: ese Worker se queda con la reserva.

## 2. Prioridades y reintentos

### Prioridades

`fusion job submit --priority low|normal|high` (por defecto `normal`). Los trabajos salen por prioridad y, a igualdad, por antigüedad.

**Especulativos** (`--speculative --useful-for 10m`, [cálculo anticipado](computo-predictivo.md)): prioridad interna por debajo de `low`. Solo van a un Worker donde su tipo sea `cacheable`, como mucho uno por Worker, solo usan sitio libre y nunca congelan a otros. Si otro trabajo necesita su sitio, se cancelan en vez de congelarse, y también se cancelan al acabar `--useful-for`. La misma petición enviada después espera a la que ya corre, le presta su prioridad y recibe su salida.

**Límite:** un trabajo de prioridad alta que espera no reserva el Worker. Trabajos pequeños (con `--cpus` y `--memory`) que caben en un hueco pueden ocuparlo antes. Para eso está la expropiación (sección 4).

### Reintentos por causa

`--retries <n>` es el máximo de reintentos (0 por defecto; 3 en cada trozo de un lote). `--retry-on` dice qué causas los usan:

| Causa | Cuándo |
|---|---|
| `disconnect` | El Worker se desconecta y no recupera el trabajo (por defecto) |
| `error` | El Worker no pudo arrancarlo |
| `exit` | Termina con un código distinto de 0 o lo mata una señal |
| `timeout` | Supera su tiempo máximo |
| `oom` | Supera su límite de memoria |
| `rejected` | El Worker lo rechaza (requisitos, límites que no puede aplicar, tipo desconocido). Si solo le falta memoria ahora, no cuenta: vuelve a la espera |

- Una cancelación del usuario nunca se reintenta.
- Tras un fallo del trabajo, espera 1 s, 2 s, 4 s… (como mucho 60 s). Tras una desconexión no espera.
- Si el Master eligió el Worker, al reintentar lo vuelve a elegir.
- Cada reintento y cada renuncia queda en `fusion job logs` (líneas `[fusion]`) con la causa.

### Tipos no repetibles

Un tipo con `"idempotent": false` en `job-types.json` no se reintenta solo, por ninguna causa. `fusion job retry <id>` vuelve a poner en cola un trabajo terminado sin éxito (`failed`, `timed_out`, `oom_killed`, `interrupted`, `rejected` o `cancelled`) con un intento más.

## 3. Drenar, pausar y ceder la CPU

### Drenar

`fusion nodes drain <nodo>` (en el Master): en menos de un segundo el nodo deja de recibir trabajos y unidades de compilación; los que tiene terminan. `fusion nodes list` dice "draining (N job(s) left)" y luego "drained": se puede actualizar o apagar sin cortar nada. `fusion nodes undrain <nodo>` lo devuelve. Se guarda en el Master y sobrevive a reinicios.

### Pausar

`fusion worker pause` (en el Worker, lo usa su dueño): congela sus trabajos sin perder nada (`cgroup.freeze`), manda sus unidades de compilación a otros equipos y avisa al Master, que no le envía nada nuevo. `fusion worker resume` los descongela.

- El tiempo en pausa no cuenta para el `--timeout` del trabajo.
- La pausa es un archivo `paused` en la carpeta del Worker: sigue tras reiniciar y funciona aunque el Worker esté parado.
- El menú del icono de Fusion tiene «Modo juego», que hace lo mismo.
- Sin cgroups (`--allow-unlimited`), no puede congelar los trabajos que ya corren, y lo dice.

### Ceder la CPU

- **Congelar mientras el dueño usa la CPU** (por defecto): el Worker lee cada 50 ms la CPU de todo el equipo (`cpu.stat` del cgroup raíz) y la de Fusion (su cgroup). Si fuera de Fusion se usan más de 0,3 CPUs en dos lecturas seguidas, congela todos sus trabajos como en una pausa, sin avisar: el tiempo congelado no cuenta para su límite, las unidades de compilación se van a otro equipo y el Master no le envía nada nuevo. Un segundo después de que el dueño deja la CPU, siguen. Además, el Worker y sus trabajos llevan una marca de planificación por núcleo (`PR_SCHED_CORE`, Linux 5.14 o más nuevo): nunca comparten un núcleo con un programa del dueño, aunque sí entre ellos. `--share-cpu` lo desactiva (equipos dedicados); con el Master en el mismo equipo ya está desactivado, porque los trabajos son de su dueño. Motivo, medido el 20-12-2026: con solo el peso, un trabajo hacía al dueño un 27–127 % más lento en el X280 y un 42–75 % en el ASUS; congelado, nada ([cálculo anticipado, fase 0](computo-predictivo.md#fase-0-lo-medido-20-12-2026)).
- **Peso:** el Worker corre en su scope de systemd con `CPUWeight=20` (los programas del dueño tienen 100): con la CPU llena, el dueño va primero. Se cambia con `--cpu-weight`.
- **Afinidad:** `--cpu-affinity 2-3` (o `0,2,4`) fija el Worker, sus trabajos y sus unidades de compilación en esas CPUs. Sin `--max-job-cpus`, el presupuesto pasa a ser esas CPUs.

### Cambiar el presupuesto sin reiniciar

`fusion worker budget --cpus/--memory/--pids` escribe el archivo `budget` en la carpeta del Worker (`--reset` lo borra). El Worker lo lee cada segundo, cambia los límites de su cgroup y avisa al Master en el siguiente latido. Si los trabajos en marcha ya usan más memoria que el nuevo límite, no lo cambia y lo dice. También se puede cambiar desde la dashboard si el Worker se arrancó con `--allow-master-budget`.

## 4. Expropiación

Si un trabajo sin `--node` no cabe en ningún Worker, el Master busca uno donde **congelar trabajos de menor prioridad** le haga sitio: primero los de prioridad más baja y, entre iguales, los más nuevos. Elige el Worker que necesita congelar menos.

- Congelar no pierde nada, y el tiempo congelado no cuenta para el `--timeout`.
- **Solo libera CPU:** un trabajo congelado sigue ocupando su memoria. Si falta memoria, no se congela nada y el trabajo espera.
- Un trabajo congelado sigue contando como ocupado para los de su prioridad o menor.
- En cada vuelta del repartidor se descongelan los que vuelven a caber, de mayor a menor prioridad.
- `fusion job show` dice "running (frozen for a higher-priority job)", y `fusion job logs` del congelado dice cuándo se congeló y descongeló.

**En un Worker que no puede congelar** (sin cgroups), el Master **para** trabajos de menor prioridad y los vuelve a poner en cola, sin gastar intentos. Solo los repetibles y que eligió el Master. Con dos Workers igual de buenos, prefiere el que congela.

**No hace:** las unidades de compilación no congelan trabajos ni al revés (tienen sus propias plazas); un trabajo con `--node` no congela a nadie.

## 5. Métricas

- **Uso real:** al terminar cada trabajo, el Worker lee de su cgroup el tiempo de CPU y el pico de memoria. `fusion job show` dice, por ejemplo, "Used: CPU 4.270 s (1.01 CPUs on average), memory peak 3.2 MiB". Sin cgroups, "no se sabe".
- **`fusion job stats [--minutes 60]`:** trabajos terminados y cómo, trabajos por minuto, cuántos corren y esperan, tiempo en cola (mediana, percentil 95 y máximo) y, por Worker, la CPU usada frente a la reservada y el mayor pico de memoria.
- El tiempo congelado o en pausa cuenta como tiempo en marcha, así que baja el porcentaje de uso. Las unidades de compilación no entran.

## 6. Fallos y caídas

- **Worker que se cae:** sus trabajos se esperan 150 s (por si vuelve y los recupera) y después se reintentan según `--retry-on`.
- **Corte de red con un trabajo en marcha:** el trabajo sigue en el Worker. Medido el 18-12-2026 con 45 s sin el cable entre el ASUS y el T410: al volver, el Worker se reconecta, dice que conserva el trabajo y este acaba entero al primer intento, sin líneas perdidas ni repetidas.
- **Worker sin memoria libre:** el trabajo vuelve a la espera y arranca cuando hay sitio. Medido el 19-12-2026 en el T410: con el dueño ocupando 3 GiB y un trabajo de 1 GiB en marcha, uno de 512 MiB enviado con `--node` volvió a la espera 6 veces y arrancó al acabar el primero; los dos terminaron bien. Solo reservan memoria los trabajos que la piden con `--memory`. Uno sin `--memory` no deja fuera a los demás: 16 trabajos así en el mismo Worker terminan en menos de 1 s (19-12-2026, en los tres equipos). En 0.1.5 cada uno bloqueaba a los demás.
- **Trabajo que termina durante un corte largo:** el Worker guarda su resultado hasta reconectar, aunque el corte dure más de 120 s, y lo entrega al volver. Medido el 19-12-2026 en el ASUS y el T410, con el Master parado 4 minutos justo cuando acababa un trabajo de 10 s: los dos terminaron `completed`. Antes se perdía (`Worker reconnected without it`).
- **Trabajo enviado que el Worker no llegó a recibir:** si la conexión se cierra antes de que el trabajo arranque, al reconectar el Worker vuelve a la cola sin gastar un intento (salvo los marcados como no repetibles, que quedan `interrupted`). Probado con una prueba automática y con la prueba de caos de disco lleno, que fallaba por esto en la CI de Fedora; no en los equipos de pruebas.
- **Worker lleno:** con `--node`, el Master le manda todo lo que se le pide. Un trabajo que llega cuando el Worker ya tiene 64 en marcha vuelve a la espera sin gastar un intento; antes quedaba `rejected`. Probado el 19-12-2026 en el ASUS: un lote de 128 trozos con `--node` terminó entero.
- **Master que se cae:** el Worker guarda la salida de sus trabajos (hasta 1 MiB por salida) y, al reconectar, la reenvía con su posición; el Master guarda solo lo que le falta. Si falta un trozo, lo apunta en el registro.
- **Reintentos:** cada trozo de salida guarda su intento; `fusion job logs` muestra el último, `--all-attempts` todos.
- **Disco lleno en el Master:** si no puede guardar un evento, cierra el canal de ese Worker, que lo reenvía todo al reconectar cada 5 s hasta que hay sitio. No se pierde nada y la base de datos sigue íntegra.
- La prueba de caos (`crates/fusion-cli/tests/phase5_chaos.rs`, en la suite normal) mata el Master y los Workers, corta la red y llena el disco con 24 trabajos en marcha, y comprueba que todos acaban con su salida exacta, sin duplicados.

## 7. Sobrecoste de Fusion

Lo que cuesta Fusion en sí, sin contar el trabajo. Medido con `bench/overhead.sh` en el ASUS (Master y Worker en el mismo equipo):

| Medida | Resultado | Objetivo |
|---|---|---|
| CPU en reposo | Master 0,7 %, Worker 0,1 % | Master < 1 %, Worker < 0,5 % |
| Memoria (RSS) | Master 28-39 MiB, Worker 26-48 MiB | < 64 MiB cada uno |
| Trabajo corto, de punta a punta | 10 ms (200 en 2,1 s) | < 50 ms |
| CPU por trabajo corto | Master 2 ms, Worker 2 ms | < 5 ms cada uno |
| Espera de un trabajo con la cola vacía | 0,4-0,5 s | < 0,6 s (una vuelta del repartidor) |
| Salida enviada al Master | 8 MiB en 0,37 s (unos 22 MB/s); 7 ms de CPU del Master por MB | > 10 MB/s; < 10 ms por MB |

No incluye la red: con un Worker remoto se suma su latencia al Master.

## 8. Límites

- Los trabajos enviados con `--node` cuentan para el presupuesto, pero el Master no los retiene si no caben. Su memoria la comprueba el Worker al recibirlos (paso 4).
- Un trabajo devuelto por falta de memoria sube los dos números de sus intentos (`7/7`), aunque no gasta ninguno. Uno enviado con `--node` y más `--memory` de la que ese equipo tiene en total se rechaza al enviarlo (desde el 01-01-2027); si aún no se sabe cuánta tiene, o si cabe en el total pero no en lo que su dueño deja a Fusion, espera hasta que se cancele.
- Las unidades de compilación no cuentan para el presupuesto de trabajos (tienen sus propias plazas).
- Más de 1 MiB de salida perdida en un corte no se recupera; el registro lo avisa.
