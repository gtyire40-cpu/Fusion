# CPU del Master: índices del repartidor, vueltas agrupadas y PNG fuera de la transacción (diseño)

**Estado:** programado y medido en el ASUS (laboratorio), 23-12-2026. Diseño propio, a raíz de la pregunta del usuario: por qué el freno de pistas todavía gastaba un 3,3 % más de energía en T3. Las cifras de la sección 5 son las medidas; lo que falta está dicho allí.

## 1. Por qué

- **Lo que se vio:** en T3 sin pistas (B1), el Master de laboratorio gastó **113 CPU-s en 868 s**, un 13 % de un núcleo todo el rato. Los 200 trabajos juntos gastaron 34 CPU-s, el Worker 3,3 y el cliente 3,2. El gasto del Master era la mayor parte de la CPU de la prueba, y cada pista enviada y cada trabajo terminado le hacían dar una vuelta más.
- **La causa:** el repartidor da una vuelta dos veces por segundo, y otra cada vez que llega o acaba un trabajo. En cada vuelta, tres consultas (`thaw_frozen` y dos de `collect_commands_for`) recorrían la tabla `jobs` entera: no hay índice sobre `state`. Con los 33 782 trabajos de la base de laboratorio (458 MB), cada recorrido cuesta 8–10 ms.
- **Un fallo de esta noche:** el comparador `png-pixels-1` decodificaba los PNG dentro de la transacción `BEGIN IMMEDIATE` del evento. Mientras decodifica (unos 270 ms por fotograma 8K), ningún otro Worker, envío o el propio repartidor puede escribir en la base.

## 2. Qué se busca y qué no

- **Objetivo:** que el Master en reposo gaste casi nada aunque la base tenga decenas de miles de trabajos; que una ráfaga de trozos cortos no dé una vuelta por trozo; que comparar PNG no pare la base.
- **No es:** limpiar el historial ni cambiar qué hace cada vuelta.
- **Fracaso aunque funcione:** que una consulta de trabajos terminados (historial del panel, gemelos de un lote) pase a recorrer todos los terminados, o que un trozo espere más para empezar.

## 3. Cómo

1. **Índices parciales** (solo las filas activas, así una consulta de terminados no los elige):
   - `jobs_active (state, dispatch_session) WHERE state IN ACTIVE_STATES`, con la misma constante del código, para que la lista coincida siempre;
   - `jobs_running (dispatch_session) WHERE state = 'running'`;
   - `jobs_queued (waits_for) WHERE state = 'queued'`.

   Un índice normal sobre `(state, dispatch_session)` se descartó: con él, el historial del panel por tipo y el gemelo de un trozo de lote pasaban a recorrer todos los trabajos terminados. Se comprobó con `EXPLAIN QUERY PLAN` sobre las 205 consultas del Master, con y sin índice: con los parciales solo cambian a mejor las que leen trabajos activos. Una prueba automática vigila que las consultas del repartidor usen índice.
2. **Vueltas agrupadas (probado y descartado):** entre dos vueltas del repartidor, al menos 50 ms, para que los trabajos que acaban juntos compartan una. Medido en la sección 5: no compensa, y se quitó.
3. **PNG antes de la transacción:** cuando llega un `JobComplete` de un trabajo con `png-pixels-1`, sus resultados se decodifican en un hilo aparte (`spawn_blocking`) antes de abrir la transacción. Las huellas se guardan en memoria por SHA-256: un archivo guardado no cambia, así que una huella nunca caduca. Se olvidan todas al llegar a 4096 archivos (atajo apuntado en el código). Dentro de la transacción ya solo se consultan.

## 4. Cuánto

Unas 30 líneas en `jobs.rs` para los índices y la prueba, y unas 60 para las huellas PNG. Ningún cambio de protocolo ni de datos (los índices se crean solos al arrancar el Master).

## 5. Resultado medido

Todo en el ASUS, con el Master y el Worker de laboratorio (la base de laboratorio: 33 782 trabajos, 458 MB). Cada guion corrió con `systemd-inhibit` (ver el aviso del final).

**Índices (T3, 200 peticiones, `target/rm/pc1c/exp.py e3`, CPU por proceso):**

| | Binario anterior | Con los índices |
| --- | --- | --- |
| CPU del Master en T3 sin pistas (B1, unos 860 s) | 113,2 CPU-s | **10,3 CPU-s** (−91 %) |
| Espera media de una petición (B1) | 0,341 s | **0,262 s** (−23 %) |
| Energía del paquete en B1 | 7214 J (8,31 W) | 5718 J (6,71 W) |
| Master en reposo, 30 s | unos 12–13 % de un núcleo | **0,9 %** |
| T3 con pistas (B3) frente a B1 | +3,3 % de energía (23-12-2026, de noche) | **+0,2 %** (5728 J frente a 5718 J) |

- La energía del binario anterior se midió con más actividad en el equipo; la comparación firme es la CPU por proceso.
- En la B3 con índices, el freno venía puesto por las tandas anteriores y no se ejecutó ninguna pista: lo que queda es el coste de mandar y cancelar 200 pistas (+1,6 CPU-s de Master, +2,9 de cliente).
- **Respuesta a la pregunta del +3,3 %:** buena parte venía de que cada pista enviada o cancelada hacía dar al Master una vuelta que recorría toda la tabla. Con los índices, ese coste casi desaparece. Falta repetir T3 con el freno sin historial (para que ejecute sus primeras pistas, como de noche) para separar del todo la CPU de las pistas ejecutadas.

**Vueltas agrupadas (ráfaga de 2000 trozos de 10 ms, `--per 1 --memory 256M`, tres rondas, `target/rm/burst/run.sh`):** CPU del Master 3,66 / 3,74 / 3,91 s sin el hueco y 3,52 / 3,64 / 3,61 s con él (unos −0,13 s, un 4 %); tiempo total 11,1 / 12,7 / 13,2 s sin él y 11,6 / 14,2 / 13,2 s con él (nada mejor). Con los índices, cada vuelta ya cuesta poco: el Master gasta unos 1,8 ms por trozo, casi todo en registrar su evento. **No compensa: quitado.**

**PNG fuera de la transacción (`target/rm/pnglock/run.py`):** 12 trabajos que devuelven cada uno un PNG 7680 × 4320 (mismos píxeles, otro texto: unos 245 ms de decodificación cada uno). Mientras el Master registra sus resultados, se manda un `echo` cada 0,1 s y se mide cuánto tarda el envío (escribe en la base, así que espera a cualquier transacción). Dos rondas:

| | p50 | p95 | Máximo |
| --- | --- | --- | --- |
| Antes, con comparador | 7 / 186 ms | 335 / 336 ms | 337 ms |
| Antes, sin comparador (referencia) | 6 / 6 ms | 27 / 7 ms | 27 ms |
| **Ahora, con comparador** | 6 / 6 ms | **7 / 7 ms** | **9 ms** |
| Ahora, sin comparador | 5 / 6 ms | 9 / 7 ms | 10 ms |

Los 12 trabajos se completaron en todos los casos.

**Aviso de método:** a las 09:05 el ASUS se suspendió solo (pantalla bloqueada) a mitad de una tanda T3, que duró 1605 s en lugar de 868 y se descartó. Desde entonces cada medida larga corre dentro de `systemd-inhibit --what=sleep:idle`, que solo impide la suspensión mientras dura ese proceso.
