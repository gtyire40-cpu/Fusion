# Cálculo anticipado (Predictive Compute)

*English: [en/predictive-compute.md](en/predictive-compute.md)*

Usar la CPU que nadie usa en los Workers para calcular por adelantado lo que probablemente se va a pedir, y servirlo al instante solo si la petición es exactamente el mismo cálculo.

**Estado:** en diseño; no hay nada implementado. La fase 0 (medir los equipos y la red) está aprobada. La fase 1 (prototipo) empieza cuando la fase 0 cumpla las [cuatro condiciones](#condiciones-para-empezar-la-fase-1). Seguimiento en el [ROADMAP](../ROADMAP.md#investigación-cálculo-anticipado-predictive-compute).

**Almacén de resultados:** el almacén que describe este documento (clave, tablas, confirmación y disputas) es el mismo que el de la [caché computacional](cache-computacional.md) (FCC): se construye una sola vez y lo comparten. Este documento produce resultados; FCC los identifica, valida, guarda y sirve. Ver la [sección 15](#15-integración-con-el-almacén-unificado-fcc) y la [arquitectura computacional](arquitectura-computacional.md).

**Alcance del prototipo:** solo CPU, trabajos de un solo proceso con archivos, entre el ASUS y el X280. Quedan fuera la GPU, los grupos (MPI, Ray), los servicios, la compilación (ya tiene su propia caché), Blender, Python y la predicción por contexto.

## 1. La idea

Hay que distinguir tres cosas:

| Nivel | Qué sabe Fusion | Ejemplo | Si falla |
| --- | --- | --- | --- |
| Repartir | La tarea exacta, ya pedida | `fusion job submit`, un lote | Nada: el trabajo se necesitaba |
| Adelantar dependencias conocidas | Qué hará falta, por el historial o porque cambió un archivo | `fusion watch` compila lo que toca una edición | Trabajo de sobra |
| Predecir | Solo una probabilidad | El siguiente fotograma, el siguiente filtro | Trabajo, red y energía gastados |

Fusion ya hace las dos primeras. Esta línea añade la tercera para trabajos genéricos.

**Regla de seguridad:** el resultado se guarda bajo la clave de lo que de verdad se calculó, y solo se entrega si la petición tiene exactamente esa clave. Una mala predicción puede gastar trabajo, pero nunca dar un resultado equivocado.

**Qué reutiliza:** la cola, las prioridades, la expropiación y la cancelación (`jobs.rs`, `assign.rs`), el almacén por SHA-256, el patrón de clave de la caché compartida (`shared_cache.rs`), los cgroups del Worker y `ahead::on_battery()`. No hay un segundo planificador ni una segunda caché: el almacén de resultados es el de la [caché computacional](cache-computacional.md).

**Qué falta:** la clave de resultado, la tabla de resultados, una prioridad especulativa cancelable con presupuesto propio y una API mínima.

```mermaid
flowchart TB
  app["App o adaptador<br/>pista: «calcula R por si acaso»<br/>petición: «dame el resultado de R»"]
  hist["Historial del Master (fase 2)"]
  subgraph master [Master]
    key["Clave de resultado<br/>K = H(receta, entorno)"]
    store["Almacén por contenido<br/>clave → resultado"]
    queue["Cola y prioridades<br/>nivel especulativo cancelable"]
  end
  slow["Worker ocioso<br/>calcula lo especulativo"]
  fast["Worker rápido<br/>trabajo real"]
  app -- "pista o petición" --> key
  hist -- pistas --> queue
  key -- "si existe" --> store
  key -- "si no, lanzar" --> queue
  store -- "acierto: al instante" --> app
  queue -- especulativo --> slow
  queue -- real --> fast
  slow -- resultado --> store
  fast -- resultado --> store
```

## 2. Cuándo compensa

W = segundos de una tarea en el equipo rápido; s = cuántas veces más lento es el Worker; T = transferencia = 2 × RTT + bytes / ancho de banda (por Wi-Fi, RTT ≈ 5 ms y 6–9 MiB/s).

- **Compitiendo por las mismas tareas**, un Worker lento aporta poco: la aceleración es como mucho 1 + 1/s (con s = 12, un 8,3 %).
- **Mientras el equipo rápido está ocupado** con su dueño, todo lo que haga el Worker lento es ganancia.
- **Por adelantado**, con L = espera que se ahorra, p = probabilidad de acierto, C = coste de un fallo y A = antelación disponible:

```latex
s\,W + T \le A \qquad\text{y}\qquad p \cdot L - (1-p) \cdot C > 0
```

Con máquinas ociosas C es pequeño, así que compensa incluso con un acierto moderado. La condición difícil es la antelación: con s = 12, una tarea de 5 s necesita unos 60 s de aviso.

| Uso | Veredicto | Motivo |
| --- | --- | --- |
| Compilar | Ya existe | `fusion watch` |
| Ciencia y simulación (barridos, Monte Carlo) | Sí | Resultados pequeños; lotes y reintentos ya existen |
| Generación procedimental a partir de una semilla | Sí, si es determinista | Entrada mínima, cálculo pesado |
| Procesar recursos (texturas, miniaturas) | Con condiciones | Si el resultado pesa mucho, la red exige mucha antelación |
| Datos (agregados, índices) | Con condiciones | Las entradas pueden pesar mucho |
| IA en CPU | Limitado | Lento en equipos pequeños |
| Ayuda en tiempo real a un juego | No | 16,7 ms por fotograma frente a la latencia y los picos de la Wi-Fi |

## 3. Identidad del cálculo

Dos peticiones comparten resultado solo si tienen la misma clave. La calcula siempre el Master, nunca el cliente.

| Concepto | Qué incluye | Quién lo calcula |
| --- | --- | --- |
| Receta R | Versión de la clave, tipo, versión declarada del tipo, `fixed_args` y argumentos en orden, manifiesto de entradas (ruta, SHA-256, tamaño, ejecutable; ordenado por ruta), entorno fijo (`PATH`, `LANG`, sin `FUSION_JOB_ID`) | El Master, a partir de la petición |
| Entorno E | SHA-256 del programa, huella de librerías (SHA-256 de cada librería que resuelve el cargador), arquitectura y, si el tipo declara `hardware_sensitive`, modelo y flags de CPU | Cada Worker, por tipo, al registrarse |
| Clave K = H(R, E) | La identidad de un resultado | El Master |
| Capacidad | Tiene el tipo, está conectado, puede especular y le cabe en el presupuesto | El Master, en cada asignación |

Codificación canónica: cada campo con su nombre y su longitud delante, en orden fijo, en UTF-8.

Reglas:

1. Dos Workers con E distinto nunca comparten K.
2. Una petición solo recibe un resultado confirmado de K = (R, E) si hay conectado un Worker con ese E en el que el Master podría haberla ejecutado (respetando `--node` y los requisitos).
3. Si ningún Worker ofrece ya un E, sus resultados se expulsan.
4. Las dos ejecuciones de una confirmación tienen el mismo E: en otro Worker con ese E o, si no lo hay, en el mismo Worker más tarde. Se registra cuál de los dos casos fue.
5. Las claves de entornos distintos nunca se unen, aunque den la misma salida.

**Tipos admitidos:** programa ELF con sandbox, sin carpetas `read_only`, marcado `cacheable: true` y que pase la calificación (sección 9). Ejemplos: una carga sintética y herramientas de un solo binario como `xz` o `zstd`. No se admiten scripts, Python, Blender ni programas que carguen módulos en marcha (`dlopen`), porque su clave no cubriría lo que de verdad se ejecuta.

## 4. Estados y flujos

```mermaid
stateDiagram-v2
  direction LR
  state "Sin resultado" as none
  state "En cola (especulativo)" as sq
  state "Calculándose (especulativo)" as sr
  state "En cola (real)" as rq
  state "Calculándose (real)" as rr
  state "Hecho" as done
  state "Fallido" as failed
  none --> sq: pista
  none --> rq: petición
  sq --> sr
  rq --> rr
  sq --> rq: promover
  sr --> rr: promover
  sq --> none: cancelar
  sr --> none: cancelar o falla
  sr --> done
  rr --> done
  rr --> failed: falla tras los reintentos
  done --> none: expulsado
```

**Regla:** lo que alguien espera nunca se cancela; lo especulativo se cancela cuando su sitio lo necesita otro trabajo real o cuando caduca.

- **Pista** («calcula R por si acaso»): si ya está hecho, se actualiza su último uso; si está en marcha, se anota el interés; si no existe, el tipo es cacheable y queda presupuesto, se lanza con una fecha de caducidad; si no, se descarta y se anota el motivo.
- **Petición real** («dame R»): si está hecho, se entrega al instante; si es especulativo en cola o en marcha, se **promueve** sin reiniciarlo; si no existe, es un trabajo normal.
- **Duplicar:** si lo que le queda al trabajo promovido (r) es mayor que lo que tardaría de cero en un Worker rápido libre más la transferencia, se lanza también allí y gana el primero. Sin historial para estimar r, se duplica si el Worker es al menos 3 veces más lento. Nunca se duplica en el mismo Worker.
- **Otro trabajo real necesita el sitio:** el especulativo se cancela (no se congela, para liberar la memoria).
- **Deduplicación:** como mucho un cálculo por clave (dos si se duplicó a propósito). Las demás peticiones de esa clave se apuntan como interesadas y reciben la misma salida. Cancelar desde un cliente solo quita su interés.

## 5. Datos y transacciones

Tablas nuevas en la base de datos del Master:

- `results`: clave (única) y estado ∈ {abierto, sin confirmar, confirmado, en disputa}.
- `executions`: una fila por ejecución, con clave, `job_id` (único), papel ∈ {especulativa, real, duplicado, confirmación}, desenlace ∈ {activa, hecha, fallida, abandonada}, SHA-256 de la salida y manifiesto.
- `interests`: clave, cliente y tipo (real o pista).

«En cola», «calculándose», «especulativo» y «promovido» no se guardan: se leen del trabajo en `jobs`, así que no pueden contradecirse.

Cada secuencia de leer, decidir y escribir va dentro de `BEGIN IMMEDIATE`. SQLite solo admite una transacción de escritura a la vez y sus transacciones son serializables ([transacciones](https://www.sqlite.org/lang_transaction.html), [aislamiento](https://www.sqlite.org/isolation.html)). Las órdenes al Worker (promover, cancelar) se envían después del COMMIT. Son idempotentes, y al reconectar el Master reenvía lo que dice la base de datos.

Invariantes, que se comprueban en las pruebas y al arrancar:

1. Como mucho una fila de `results` por clave.
2. Como mucho una ejecución activa especulativa o real por clave, y un duplicado.
3. Si hay un interés real, ninguna ejecución activa de esa clave es especulativa: la promoción va en la misma transacción que el interés.
4. Confirmado ⇔ al menos dos ejecuciones hechas con la misma salida y ninguna distinta. En disputa ⇔ al menos dos con salidas distintas.
5. Toda ejecución activa tiene su trabajo activo en `jobs`.
6. `clean_files()` conserva los archivos de toda ejecución hecha de una clave no expulsada.

| Caso | Qué pasa |
| --- | --- |
| Dos peticiones reales a la vez | La primera crea la fila, la ejecución y el trabajo. La segunda ve la ejecución activa y solo añade su interés |
| Petición real mientras se cancela un especulativo | Si la petición entró antes, se anula la cancelación y se promueve. Si entró después, se crea una ejecución real nueva. La abandonada, si termina, se guarda como hecha, pero no vuelve a estar activa |
| Dos duplicados que terminan casi a la vez | El primero entrega la salida. Si el segundo da la misma, queda confirmado; si da otra, en disputa |
| Worker que termina y pierde la conexión | Reenvía el resultado al reconectar, tarde lo que tarde (corregido el 19-12-2026). Si no vuelve, el Master interrumpe el trabajo: se reintenta si alguien lo espera y se descarta si no. Un aviso tardío no cambia nada |
| Reinicio del Master durante una promoción | Antes del COMMIT no cambió nada. Después, al reconectar, el Worker informa del modo de cada trabajo y el Master reenvía la promoción |

**Al arrancar el Master**, antes de aceptar peticiones y otra vez al terminar el periodo de gracia: una entrada sin trabajo activo pasa a `Sin resultado` (o a `sin confirmar` si dejó salidas); una entrada hecha sin sus archivos pasa a `Sin resultado`; un especulativo caducado sin interesados se cancela; las pistas se descartan; las disputas y cuarentenas se conservan.

## 6. CPU, memoria y promoción en el Worker

**CPU ociosa.** Cada trabajo especulativo corre en un ámbito systemd propio, en la raíz del gestor de usuario, con `CPUWeight=idle`:

```sh
systemd-run --user --scope -p Slice=-.slice -p CPUWeight=idle \
  -p MemoryMax=… -p MemorySwapMax=0 -p TasksMax=… -p Delegate=yes …
```

Dentro va el sandbox de siempre. `CPUWeight=idle` equivale a `cpu.idle` ([systemd.resource-control](https://www.freedesktop.org/software/systemd/man/latest/systemd.resource-control.html)), y un grupo idle solo cede con garantía ante sus hermanos. En la raíz del gestor de usuario, sus hermanos son `app.slice`, `session.slice` y `background.slice`, es decir, todos los programas del usuario. Medido en el ASUS (Linux 7.2, systemd 255), con un bucle de CPU del dueño en el mismo núcleo:

| Colocación | CPU que se lleva el trabajo especulativo |
| --- | --- |
| `cpu.idle=1` dentro del árbol del Worker | 16–55 % según la rama del dueño: **no cede** |
| Ámbito en la raíz con `CPUWeight=idle` | 0 % frente a las tres ramas |
| El mismo ámbito, promovido a `CPUWeight=20` | 17–24 %, con el mismo PID |

**Requisitos:** gestor systemd de usuario, systemd 252 o más nuevo, Linux 5.15 o más nuevo y el controlador `cpu` delegado al usuario. Si falta alguno, el Worker no especula (por ejemplo en Alpine o en Ubuntu 22.04). Frente a servicios del sistema o de otros usuarios no se garantiza ceder la CPU.

**Memoria: partición fija.** Con un presupuesto B y una parte especulativa S (25 % de B por defecto):

- al arrancar, el Worker pone `jobs/memory.max = B − S` (y lo mismo con `pids.max`);
- cada ámbito lleva su `MemoryMax`, y solo se admite uno nuevo si la suma de esos límites cabe en S;
- así el kernel garantiza que el total nunca supera B;
- coste: con la especulación activada, los trabajos reales tienen como mucho B − S.

**Promoción:** `systemctl --user set-property --runtime <ámbito> CPUWeight=<peso del Worker> CPUQuota=<límite del trabajo>`. El trabajo sigue en su ámbito, dentro de S, hasta terminar. Si la orden falla, sigue con prioridad ociosa y el Master lanza un duplicado en otro Worker.

**Cancelación:** se escribe en `cgroup.kill` del ámbito. Debe dejar, en 2 s como mucho: sin cgroup, sin procesos (incluidos los que hicieron `fork` + `setsid`), la memoria liberada, la CPU en reposo, la carpeta borrada y la entrada en `Sin resultado`. Si se pierde la conexión con el Master, lo especulativo se para en el acto; lo real espera 120 s como hoy.

## 7. Presupuesto especulativo

Lo especulativo vive dentro de las cuotas que ya tiene el Worker ([configuración](configuracion.md)) y solo si su dueño lo activa.

| Recurso | Límite por defecto |
| --- | --- |
| Activación | Apagado; se activa con `--speculative idle` |
| CPU | 50 % de `--max-job-cpus`, y solo la que nadie usa |
| Memoria | S = 25 % de `--max-job-memory` |
| Energía | Nada con batería |
| Red | 500 MiB por hora |
| Almacenamiento en el Master | 1 GiB de resultados especulativos sin usar; se borran primero |
| Trabajos a la vez | Uno por Worker; si llega otro, se cancela el más antiguo |

## 8. API mínima

Usa el socket local del Master, con permisos solo para su usuario, y en una fase posterior el socket del Worker, que reenvía al Master por el canal mTLS que ya existe. Las entradas se suben por contenido con `PutArtifact`.

| Operación | Entrada | Respuesta |
| --- | --- | --- |
| `Submit` | tipo, argumentos, manifiesto de entradas, modo (`speculative` o `real`), prioridad, `useful_until`, tiempo máximo | clave, estado |
| `Status` | clave | estado, Worker, si vino de la caché |
| `Wait` | clave, tiempo máximo | hecho (manifiesto de salida), fallido (causa) o «aún no» |
| `Release` | clave | quita el interés; cancela si era el último y es especulativo |
| `GetArtifact` | SHA-256 | el archivo |

En la línea de órdenes: `fusion job submit --speculative --useful-for 10m`, `fusion job get <clave> [--wait]` y `fusion job release <clave>`.

## 9. Determinismo

Solo se entrega a otro cliente un resultado **confirmado**: dos ejecuciones independientes con la misma salida.

1. **Admisión del tipo:** `cacheable: true`, sandbox, ELF con huella de librerías, y una calificación de 10 ejecuciones con 3 entradas distintas en al menos 2 Workers, todas con la misma salida.
2. **Confirmación:** cada resultado empieza `sin confirmar` y pasa a `confirmado` cuando una segunda ejecución da la misma salida. La segunda cambia a propósito lo que no debería importar: otra afinidad de CPU, otro número de núcleos, otro `FUSION_JOB_ID`, otro momento y, si existe, otro Worker con el mismo E.
3. **Petición real sobre algo sin confirmar:** no se entrega la copia; se ejecuta, y esa ejecución cuenta como la segunda.
4. **Discrepancia:** la entrada pasa a `en disputa`, el tipo entra en cuarentena, sus resultados se borran y se avisa al dueño. Para salir de la cuarentena hace falta una versión nueva del tipo o volver a calificarlo.

Esto **detecta discrepancias; no garantiza que el programa sea determinista**. No detecta errores que comparten las dos ejecuciones (el mismo E y la misma dependencia oculta), ni fallos raros: si una ejecución difiere con probabilidad q, la de no verlo en n resultados es (1 − q)ⁿ (con q = 1 %, un 50 % tras 69 resultados). Basta para el prototipo porque solo admite la lista cerrada de tipos, en equipos de un único dueño. Con Workers de varios dueños no bastaría.

## 10. Aislamiento

| Capa | Qué da | Qué no da |
| --- | --- | --- |
| cgroups v2 | Límites de CPU, memoria y procesos; matar todo el grupo | Nada sobre archivos ni red |
| bubblewrap (sandbox) | Espacios de nombres nuevos, `/` en solo lectura, `/home`, `/root`, `/run`, `/tmp`, `/var`, `/mnt`, `/media` y `/srv` ocultos, entorno limpio, carpeta de trabajo fija | Sin seccomp; mismo kernel; `/etc` y `/usr` legibles |

Por eso solo los tipos con sandbox pueden ser cacheables. Nada de esto protege frente a un kernel comprometido.

## 11. Validación

**Configuraciones:** B0 solo el equipo rápido, sin Fusion; B1 Fusion reparte sin especular; B2 pistas perfectas; B3 «siguiente en la secuencia»; B4 predictor aleatorio; B5 B3 sin el Worker lento.

**Secuencias:** 200 peticiones; T1 regular, T2 con un 30 % de desvíos y T3 aleatoria; antelación de 2 s, 10 s y 60 s.

**Métricas**, siempre por separado y nunca sumadas en una sola cifra:

| Métrica | Definición |
| --- | --- |
| Espera ahorrada | Espera con B1 − espera con la configuración, por petición (mediana y p95) |
| CPU consumida | `usage_usec` de todas las ejecuciones, por resultado útil |
| Trabajo desperdiciado | CPU de ejecuciones cuyo resultado nunca se usó, en % de la especulativa |
| Energía adicional | ΔE de cada equipo frente a B1 por RAPL, restando el reposo; nunca se comparan valores absolutos entre equipos |
| Impacto en el dueño | Ralentización de una carga fija y p99 del retraso de una tarea de 10 ms que se despierta cada 100 ms |
| Beneficio neto | Espera ahorrada − tiempo perdido por el dueño |

Acierto = resultado listo al pedirlo. Los intervalos son del 95 %, con bootstrap por bloques de secuencia, y cada ejecución por separado debe cumplir.

| Experimento | Criterio |
| --- | --- |
| E0. Calibrar s, RTT, MiB/s y julios por tarea | Solo datos |
| E1. Modelo (B1, 200 tareas, 5 ejecuciones, en otra sesión que E0) | Dentro de ±5 % de la fórmula |
| E2. Proteger al dueño (carga fija con y sin B3; pares ABBA, tantos como diga un piloto de 10, máximo 60) | Ralentización ≤ 3 % (límite superior) |
| E3. Aciertos y espera | T1 con B3: acierto ≥ 50 % y espera −30 %. T2: espera −15 %; si no, el resultado vale solo para patrones regulares |
| E4. Beneficio neto | > 0 en T1 y T2; en T3, no peor que B1 en más de un 1 %, CPU desperdiciada ≤ presupuesto especulativo y energía adicional ≤ 5 % de B1 |
| E5. Energía | Energía desperdiciada ≤ 40 % de la especulativa; energía por segundo ahorrado ≤ potencia media del equipo rápido en uso |
| E6. Cancelar a tiempo (100 veces) | p95 ≤ 1 s hasta que arranca el trabajo real |
| E7. Seguridad de la clave (1000 cambios mínimos) | 0 resultados entregados por error |
| E8. Concurrencia (4 clientes, 50 claves, 20 rondas) | Un cálculo por clave; todos reciben el mismo SHA-256 |

Si E2, E3 o E4 no se cumplen, no se sigue con la parte predictiva.

**Energía:** RAPL de paquete (`/sys/class/powercap/intel-rapl:0/energy_uj`), leído cada 10 s y corrigiendo la vuelta del contador; con los equipos enchufados y la batería llena, el mismo perfil de energía y 5 min de reposo antes de medir.

## 12. Pruebas

«CI» = automática; «Equipos» = en el ASUS y el X280, porque el CI no tiene systemd de usuario ni cgroups delegados.

| N.º | Prueba | Debe demostrar | Dónde |
| --- | --- | --- | --- |
| P1 | Promoción en caliente | Mismo PID; la CPU frente al dueño pasa de ≤ 2 % a ≥ 10 % | Equipos |
| P2 | Promoción que falla | Sigue con prioridad ociosa; el Master lanza un duplicado y gana el primero | Equipos |
| P3 | Memoria al promover | Lo real y lo especulativo juntos nunca pasan del presupuesto | Equipos |
| P4 | Huella de librerías | Cambiar una librería produce otra clave | CI |
| P5 | Programa que es un script | No se admite como cacheable | CI |
| P6 | Calificación | Un programa que escribe la hora no pasa; uno determinista sí | CI |
| P7 | Dependencia oculta (un archivo de `/etc` distinto en cada Worker) | En disputa y cuarentena; no se entrega nada | Equipos |
| P8 | Petición real sobre algo sin confirmar | Se ejecuta; si coincide, pasa a confirmado | CI |
| P9 | Cancelar a mitad (programa con `fork` + `setsid` que ignora `SIGTERM`) | Todo liberado en 2 s o menos | Equipos |
| P10 | Cancelar durante la subida de 500 MiB | Ningún resultado registrado; restos borrados | Equipos |
| P11 | Cancelar durante la descarga de entradas | Nada arranca; CPU y memoria en reposo | Equipos |
| P12 | Corte del enlace Master–Worker | Lo especulativo para; lo real sigue 120 s | Equipos |
| P13 | Reinicio del Master con trabajos en marcha | Se cumplen los invariantes; los reales se recuperan | Equipos |
| P14 | Reinicio con archivos borrados del almacén | La entrada pasa a `Sin resultado` | CI |
| P15 | Worker que no cumple los requisitos | No especula | CI |
| P16 | Aislamiento: leer `/home`, abrir la red, ver procesos | Todo falla | CI |
| P17 | Worker que devuelve una salida alterada | Se detecta si la pareja fue en Workers distintos | CI |
| P18 | Contador RAPL que da la vuelta | La energía calculada es correcta | CI |
| P19 | Memoria global: B = 2 GiB, S = 512 MiB, 20 especulativos de 200 MiB y 50 rondas de promociones | La suma nunca pasa de B y la cuenta nunca pasa de S | Equipos |
| P20 | CPU ociosa frente al dueño en las tres ramas | ≤ 2 %; tras promover, mismo PID y ≥ 10 % | Equipos |
| P21 | Dos Workers con distinto E | Claves distintas; un resultado de un E no se entrega si solo hay Workers con otro | CI |
| P22 | `--node` fijado a un Worker con otro E | Nunca se entrega el resultado del primero | CI |
| P23 | Petición contra cancelación, 1000 rondas al azar | Ningún invariante falla | CI |
| P24 | Duplicados que terminan con 1 ms de diferencia | Ningún invariante falla | CI |
| P25 | Aviso tardío tras reintentar en otro Worker | No cambia nada | CI |
| P26 | Fallos provocados justo después del COMMIT y de enviar | Tras reiniciar, ningún invariante falla | CI |
| P27 | 8 horas de secuencias al azar | Ningún invariante falla nunca | Equipos |
| P28 | Especulación apagada | Mismo rendimiento que sin esta función | Equipos |
| P29 | Programa que cambia su salida 1 de cada 10 veces | Se mide y se publica la tasa real de detección | CI |

## 13. Cambios en Fusion

| Pieza | Cambio |
| --- | --- |
| `jobs.rs` | Columna `result_key` y tablas `results`, `executions` e `interests`; migración de esquema con la copia de seguridad automática |
| Prioridades | Nivel −2 interno (`speculative`); la CLI sigue con `low`, `normal` y `high` |
| `assign.rs` (`preempt`) | Una víctima especulativa se cancela en vez de congelarse |
| `clean_files()` | Conserva los archivos que cita `results` |
| `job-types.json` | Campos opcionales `cacheable` y `hardware_sensitive`. Un Worker antiguo rechaza el archivo con esos campos (`deny_unknown_fields`), pero los Workers se actualizan solos |
| `JobTypeInfo` | SHA-256 del programa y huella de librerías al registrarse; un Worker antiguo los deja vacíos y sus tipos no son cacheables |
| `limits.rs` | Ámbito por trabajo especulativo y `jobs/` en B − S |

## 14. Plan

1. **Fase 0: medir, sin tocar el código.** E0, elegir la carga real, comprobar los requisitos y RAPL del X280, repetir allí la medida de CPU ociosa, comparar el E de los dos equipos, piloto de E2 y una búsqueda bibliográfica antes de afirmar nada nuevo.
2. **Fase 1: prototipo.** Secciones 3–10, con las pruebas P1–P29 y los experimentos E1–E8.
3. **Fase 2: historial.** Predecir lo que suele venir después de cada trabajo, como ya hace `history.rs` con la compilación.
4. **Fase 3: API desde otros equipos** y primer adaptador.
5. **Fase 4 (opcional): predicción por contexto**, solo si las fases 2 y 3 se quedan cortas.

La computación heterogénea CPU/GPU es una línea aparte, con su propio informe.

### Condiciones para empezar la fase 1

1. El X280 cumple los requisitos: systemd 252 o más nuevo, Linux 5.15 o más nuevo, el controlador `cpu` delegado y RAPL legible.
2. En el X280, lo especulativo cede la CPU (≤ 2 % frente al dueño) y mantiene el PID al promoverse.
3. Hay un tipo de trabajo admitido con beneficio esperado positivo según la sección 2, con los valores medidos en E0.
4. El piloto de E2 permite hacer E2 con 60 pares o menos.

Si fallan la 1 o la 2, solo especula el ASUS. Si falla la 3, no se sigue.

## 15. Integración con el almacén unificado (FCC)

**[Propuesta]**, añadida el 19-12-2026. No cambia ninguna decisión anterior de este documento: solo dice qué parte es de cada componente.

| Pasa a ser de FCC (lo usan los dos) | Sigue siendo del cálculo anticipado |
| --- | --- |
| La clave K = H(R, E) y su codificación (sección 3) | Pistas, historial y predicción (secciones 1, 2 y 14) |
| Las reglas 1–5 de identidad (sección 3) | Estados especulativos, promoción y duplicado (sección 4) |
| Las tablas `results`, `executions` e `interests`, sus transacciones e invariantes (sección 5) | CPU ociosa, partición de memoria y ámbitos systemd (sección 6) |
| Confirmación, disputa y cuarentena (sección 9) | Presupuesto especulativo (sección 7) |
| Conservar los archivos de los resultados (`clean_files()`) y la expulsión | API con modos `speculative` y `real` (sección 8) |
| Admisión de tipos cacheables (`cacheable`, `hardware_sensitive`) | Experimentos E0–E8 y pruebas P1–P29 |

Lo que se mantiene igual:

- El alcance de la fase 1 (solo CPU, trabajos de un proceso con archivos, ASUS y X280) y las cuatro condiciones para empezarla.
- La regla 5: las claves de entornos distintos nunca se unen. FCC estudia una equivalencia medida entre entornos, pero solo se adoptaría con una decisión explícita que cambie esta regla, después del experimento X5.
- Que un resultado sin confirmar no se entrega a otra petición.

Lo que añade FCC, como propuesta y sin entrar en la fase 1:

- La **raíz cerrada** para los tipos cacheables (en vez de `/` en solo lectura), porque `/etc` y `/usr` son legibles y no tienen hash (sección 10 y prueba P7).
- El número de hilos y la zona horaria dentro de la receta R.
- Los resultados de trabajos normales también entran en el almacén, no solo los especulativos.

Orden: el almacén mínimo de FCC **es** la parte de datos de la fase 1 de este documento; se construye una vez. Experimentos y fases conjuntas en la [arquitectura computacional](arquitectura-computacional.md#7-dependencias-entre-fases).

## Referencias

- Clave por contenido: [Bazel, caché remota](https://bazel.build/remote/caching), [Remote Execution API](https://github.com/bazelbuild/remote-apis/blob/main/build/bazel/remote/execution/v2/remote_execution.proto), [Nix, derivaciones](https://nix.dev/manual/nix/stable/store/derivation/), [sccache](https://github.com/mozilla/sccache).
- Deduplicación por clave: [Dask](https://distributed.dask.org/en/stable/client.html). Ray no memoiza ([tareas](https://docs.ray.io/en/latest/ray-core/tasks.html)).
- Cachés compartidas y precarga: [Unreal Derived Data Cache](https://dev.epicgames.com/documentation/en-us/unreal-engine/using-derived-data-cache-in-unreal-engine), [Fossilize](https://github.com/ValveSoftware/Fossilize), [Godot, carga en segundo plano](https://docs.godotengine.org/en/stable/tutorials/io/background_loading.html).
- Especulación: [reglas de especulación de Chrome](https://developer.chrome.com/docs/web-platform/prerender-pages) (límites fijos y cancelación de la más antigua), [Outatime](https://www.cs.princeton.edu/courses/archive/fall15/cos518/papers/outatime.pdf), [Sprint](https://liberty.princeton.edu/Publications/oopsla11_sprint.pdf).
- GPU remota (línea aparte): [rCUDA](https://network.nvidia.com/pdf/whitepapers/rCUDA_Middleware_and_Applications.pdf).
- Linux: [systemd.resource-control](https://www.freedesktop.org/software/systemd/man/latest/systemd.resource-control.html), [powercap (RAPL)](https://www.kernel.org/doc/html/latest/power/powercap/powercap.html).
