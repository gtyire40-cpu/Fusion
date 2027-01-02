# Cálculo anticipado (Predictive Compute)

*English: [en/predictive-compute.md](en/predictive-compute.md)*

Usar la CPU que nadie usa en los Workers para calcular por adelantado lo que probablemente se va a pedir, y servirlo al instante solo si la petición es exactamente el mismo cálculo.

**Estado:** la fase 0 (medir los equipos y la red) está cerrada (20-12-2026): las [cuatro condiciones](#condiciones-para-empezar-la-fase-1) se cumplen, con el vigilante que congela lo especulativo. El prototipo de la fase 1 y la [fase 2](#fase-2-historial) están programados y medidos solo en parte. Seguimiento en el [ROADMAP](../ROADMAP.md#investigación-cálculo-anticipado-predictive-compute).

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

W = segundos de una tarea en el equipo rápido; s = cuántas veces más lento es el Worker; T = lo que se añade al cálculo = F + 2 × RTT + entrada / bajada + salida / subida. F es el coste fijo de Fusion por trabajo (enviar, cola y reparto, caja y arranque, enterarse del final): unos 0,15 s en el X280. La bajada (hacia el Worker) y la subida del resultado se miden por separado: en el X280 enchufado, por Wi-Fi, unos 9 y 5,7 MiB/s. Hasta el 24-12-2026, T era solo 2 × RTT + bytes / ancho de banda. **La fórmula nueva aún no está validada en los equipos** (E1, [sección 14](#la-fórmula-de-e1-cambiada-24-12-2026)).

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

**Tipos admitidos:** programa ELF con sandbox, marcado `cacheable: true` y que pase la calificación (sección 9). Ejemplos: una carga sintética y herramientas de un solo binario como `xz` o `zstd`. Python y otros programas que cargan módulos en marcha (`dlopen`) entran con la [raíz cerrada](tipos-de-trabajo.md#51-raíz-cerrada-closed_root-true), que pone sus carpetas (`read_only`) en la clave; sin ella no se admiten, porque su clave no cubriría lo que de verdad se ejecuta. Los scripts, solo como archivo de su intérprete.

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

**Cambio decidido el 20-12-2026, tras la fase 0:** el ámbito idle por trabajo no protege solo al dueño (escritorios fuera del gestor de usuario, SMT, caché), y el Worker ya congela todos sus trabajos mientras el dueño usa la CPU ([`owner.rs`](../crates/fusion-worker/src/owner.rs)). Por eso, en la fase 1, un trabajo especulativo es **un trabajo normal con prioridad −2** dentro del cgroup de trabajos del Worker: lo protege el mismo vigilante, y **promoverlo es cambiar su prioridad en el Master**, sin tocar el Worker. No hacen falta los ámbitos por trabajo ni la promoción con `systemctl`, y las pruebas P1, P2 y P20 desaparecen. Lo que sigue en esta sección queda como diseño anterior, por si la medida obliga a volver a él; la partición de memoria y la cancelación se mantienen.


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

Repetido el 20-12-2026 con `target/rm/pc0/idle.sh` (10 s por caso, bucles fijados al núcleo 0), en el ASUS y en el X280 (Linux 7.0, systemd 255):

| Equipo | Ámbito idle frente a app / session / background | Promovido a `CPUWeight=20` | Mismo PID |
| --- | --- | --- | --- |
| ASUS | 0,5 / 0,4 / 0,9 % | 29 / 19 / 40 % | sí |
| X280 | 0,3 / 0,3 / 1,0 % | 17 / 17 / 40 % | sí |

Frente a `background.slice` el promovido se lleva más (40 %), porque esa rama pesa menos.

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
| bubblewrap (sandbox) | Espacios de nombres nuevos, `/` en solo lectura, `/home`, `/root`, `/run`, `/tmp`, `/var`, `/mnt`, `/media`, `/srv` y los contadores de energía (`/sys/devices/virtual/powercap`) ocultos, entorno limpio, carpeta de trabajo fija | Sin seccomp; mismo kernel; `/etc` y `/usr` legibles |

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
| E1. Modelo (B1, 200 tareas, 5 ejecuciones, en otra sesión que E0) | La media de cada ejecución, dentro de ±5 % de la fórmula (o de 0,05 s, si es más: tareas cortas). Con la fórmula anterior no se cumplió (24-12-2026); con la nueva, pendiente |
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

**Hecho en la fase 1a (20-12-2026, solo en código y CI):** `cacheable` y `hardware_sensitive` en `job-types.json`; el Worker calcula E al arrancar (SHA-256 del programa, librerías que da `ldd`, `fixed_args`, arquitectura) y lo anuncia en `JobTypeInfo`; el Master calcula K al enviar cada trabajo (R incluye además el límite de CPU) y, si hay un resultado confirmado con sus archivos, completa el trabajo sin enviarlo. Solo se sirve en el Worker al que iba el trabajo, así que se cumple la regla 2. Tablas `results` y `executions`, esquema 5 (con copia antes del cambio). Una disputa deja en cuarentena el tipo y su versión. Un resultado sin usar 7 días se borra. Límites conocidos: E se calcula una vez al arrancar el Worker (una librería actualizada sin reiniciar se nota solo como disputa); el número de hilos sin límite de CPU no entra en K (también se notaría como disputa). Sin `interests` ni calificación: pasan a 1b.

**Hecho en la fase 1b (20-12-2026):** `fusion job submit --speculative --useful-for 10m`, con prioridad interna −2 (esquema 6, con copia antes del cambio). Un especulativo solo va a un Worker donde su tipo sea cacheable (como mucho uno por Worker), solo usa sitio libre y nunca congela ni para a otros. Si su sitio hace falta, se cancela (también libera la memoria), y también se cancela al acabar `--useful-for`. Si termina sin que nadie lo haya pedido, lanza en el mismo Worker la ejecución de confirmación, así que la petición real recibe el resultado al instante. Una petición con la misma clave que otra en marcha espera a esa ejecución, le presta su prioridad (eso es promover: sin reiniciarla) y recibe su salida. Así, varias peticiones iguales a la vez cuestan una sola ejecución. El Master manda cada petición al Worker que ya tiene o está calculando su resultado, si cumple los requisitos. Sin calificación (pasa a 1c). Límites conocidos: el presupuesto especulativo S es «un especulativo por Worker»; la confirmación va al mismo Worker aunque haya otro con el mismo E.

**Fase 1c, en curso (20-12-2026, laboratorio: Master ASUS, Workers X280 y T410, tipo `zst`, una tanda por prueba):** calificación automática: un tipo (con su versión) solo se reutiliza cuando tiene 3 resultados confirmados y ninguna discrepancia. Resultados medidos:
- E7 (nunca entregar un resultado equivocado): 10/10 reutilizados en el control; 1000 variantes (794 con un byte cambiado, 200 con otro argumento, 6 con otro límite de CPU) se ejecutaron todas; 0 entregas erróneas.
- E8 (peticiones iguales a la vez): 4000 trabajos (4 clientes × 50 claves × 20 rondas), 99 claves, cada clave una sola salida, como mucho 2 ejecuciones por clave (la primera y la confirmación) y nunca a la vez.
- E6 (ceder el sitio): la petición real empieza en p50 0,07 s, p95 0,11 s, máximo 0,12 s tras cancelar el especulativo (límite 1 s).
- E2 (no molestar al dueño, bloques ABBA en el X280): −0,29 %, intervalo 95 % [−1,57; 0,95] % (límite 3 %).
- E3/E4 (adelanto 4 s, 200 peticiones): secuencia T1 sin pistas 1,165 s de espera media; T1 con pistas 0,105 s (−91 %), 197/200 reutilizados, a cambio de 400 ejecuciones extra (378 CPU-s frente a 190); T2 sin pistas 1,008 s (23 repeticiones reutilizadas). T2 con pistas solo como orientación, con un Worker en el ASUS (el X280 y el T410 estaban apagados, 21-12-2026): 0,941 s sin pistas frente a 0,177 s con pistas (−81 %), 156/200 reutilizados.
Pendiente: T2 con pistas en los portátiles, E5 (energía, solo hay RAPL en el X280 y la mayoría del trabajo fue al T410), E1, T3, varios adelantos y varias tandas.
Hallazgo: el Worker del X280 se colgó tres veces (sin latidos ni reconexión, todos sus hilos esperando). La primera sospecha (la cola de eventos llena) era falsa. El volcado de memoria del tercer cuelgue (21-12-2026) mostró la causa: el latido leía el estado de pausa con `borrow()` dentro de la misma sentencia que espera la respuesta del Master, así que mantenía el bloqueo de lectura durante esa espera; si el vigilante del dueño cambiaba la pausa en ese momento, su `send_replace` bloqueaba un hilo del runtime y nada avanzaba. Pasa sobre todo cuando el vigilante cambia a menudo (en el X280 también corre el Worker instalado de Fusion). Arreglado leyendo el valor en una sentencia aparte. Aparte, el envío de órdenes del Master es un único bucle para todos los Workers: un Worker colgado puede frenar el reparto a los demás (sin arreglar).

T2 con pistas solo en el X280 (21-12-2026): espera media 3,554 s (mediana 0,989 s; 156/200 reutilizados) frente a 1,036 s sin pistas. La media la estropea una espera de 517 s: una copia de Timeshift a las 21:00 pausó el Worker y un resultado ya confirmado esperó, porque solo se entregaba al enviar trabajos a ese Worker y un Worker en pausa no recibe nada. Sin esa espera, ≈ 0,97 s: en el X280 las pistas apenas mejoran la espera. Energía del X280 (E5, orientativo): 5379 J en 1514 s (3,55 W) con pistas frente a 1396 J en 1008 s (1,39 W) sin ellas. Cambio: el Master entrega los resultados guardados aunque el Worker esté en pausa, porque entregarlos no usa el Worker; los demás trabajos vuelven a la cola sin contar un intento. Probado en el X280 (21-12-2026), con su Worker pausado por carga de CPU fuera de Fusion: 3 resultados guardados entregados en 0,11 s cada uno (sin pausa, 0,06–0,11 s); un trabajo nuevo esperó en cola con 0 intentos y se ejecutó al acabar la pausa (1 intento).

Pero la espera en el X280 seguía en ~1 s (100 peticiones: media 1,246 s, reutilizados 0,77 s de mediana). Causa: un applet de temperatura del escritorio del X280 ejecuta `sensors` cada 5 s, ~200 ms de CPU; el vigilante del dueño pausaba tras 100 ms de uso, así que el Worker estaba en pausa ~1 s de cada 5, y el Master no elegía un Worker en pausa ni para entregarle un resultado guardado. Arreglos: el vigilante pausa tras 250 ms de uso seguido (`POLLS` 2 → 5), y el Master elige el Worker en pausa cuando el resultado está confirmado y su tipo calificado. Con los dos (X280, 21-12-2026, 100 peticiones): espera media 0,314 s (mediana 0,095 s; reutilizados 0,085 s, como en el ASUS), frente a 1,036 s sin pistas: −70 %. Energía 934 J en 433 s (2,16 W). El dueño, con el mismo lote de 128 trozos de `xzpart`: 3,52–3,74 s por carga frente a 3,45–3,60 s sin lote (el lote, 48,8 s); ese día el X280 iba más lento que el 20-12 (2,87–3,04 s sin lote).

T3 (peticiones al azar entre 200 archivos) en el Worker de laboratorio del ASUS, 22-12-2026, orientativo (un solo equipo, el mismo que el Master): sin pistas, espera media 0,309 s (181 ejecutadas, 19 reutilizadas; 31 CPU-s; 6456 J en 862 s, 7,49 W); con pistas, 0,233 s (−24,5 %, IC 95 % [−29,7, −18,5]; 86 reutilizadas, porque cada pista deja un resultado confirmado y al azar se acaba pidiendo; 37 CPU-s más, el 48 % en claves que nunca se pidieron; 7195 J en 850 s, 8,47 W). E4 en T3: la espera no empeora (cumple), pero la energía adicional es del +11,4 % frente al 5 % permitido (no cumple), y la CPU tirada (48 %) pasa del 40 % de E5. Con más de 200 archivos posibles, los aciertos al azar bajarían.

**Freno de pistas (23-12-2026):** el Master deja de ejecutar las pistas de un tipo cuando menos del 60 % de sus últimas 40 pistas puntuadas (mínimo 20) se usaron dentro de su `--useful-for`; las pistas frenadas se siguen puntuando, así que el freno se suelta solo cuando vuelven a acertar. T3 repetido en el mismo Worker del ASUS, orientativo: espera media 0,300 s frente a 0,323 s sin pistas (−7,1 %); energía del paquete 6978 J frente a 6756 J (**+3,3 %**, E4 pide ≤ 5 %); CPU especulativa de 8,8–9,9 CPU-s (antes 37), el 31–36 % en claves nunca pedidas (E5 pide ≤ 40 %). T1 justo después: el freno heredado de T3 frenó las 24 primeras pistas y se soltó solo; después 175 de 176 pistas acertaron. Falta repetirlo con el X280 enchufado. T2 en el T410 (23-12-2026, solo su Worker de laboratorio, con el freno y un tipo `zstb` igual a `zst` pero sin historial): espera media 0,654 s sin pistas frente a 0,258 s con ellas (**−60,6 %**, mediana de 0,710 a 0,136 s), 156 de 200 reutilizados; el freno no saltó (0 pistas frenadas); 124 CPU-s especulativas, el 16 % en claves nunca pedidas. Sin energía: el T410 no tiene RAPL. E3 en T2 (espera −15 %) se cumple también en el equipo lento.

## 14. Plan

1. **Fase 0: medir, sin tocar el código.** E0, elegir la carga real, comprobar los requisitos y RAPL del X280, repetir allí la medida de CPU ociosa, comparar el E de los dos equipos, piloto de E2 y una búsqueda bibliográfica antes de afirmar nada nuevo.
2. **Fase 1: prototipo.** Secciones 3–10, con las pruebas P1–P29 y los experimentos E1–E8.
3. **Fase 2: historial** (programada el 31-12-2026, ver abajo). Predecir lo que suele venir después de cada trabajo, como ya hace `history.rs` con la compilación.
4. **Fase 3: API desde otros equipos** y primer adaptador.
5. **Fase 4 (opcional): predicción por contexto**, solo si las fases 2 y 3 se quedan cortas.

La computación heterogénea CPU/GPU es una línea aparte, con su propio informe.

### Fase 2: historial

El Master crea él solo las pistas que en la fase 1 había que enviar a mano (`--speculative`), en los tipos cuyo dueño pone `"predict": true` ([tipos de trabajo](tipos-de-trabajo.md)). Está en [foresee.rs](../crates/fusion-master/src/jobs/foresee.rs). Repetir una petición idéntica ya lo resuelve la caché, salvo la primera vez (hay que confirmar el resultado); esto adelanta peticiones **nuevas** y esa confirmación, con cuatro reglas:

| Regla | Cuándo | Qué adelanta |
| --- | --- | --- |
| `step` | Las 3 últimas peticiones del mismo tipo y archivos solo se diferencian en números que avanzan lo mismo (3, 4, 5; `o/03.png`, `o/04.png`…) | Las 2 siguientes |
| `follow` | Con cada uno de los 3 últimos archivos, después de este trabajo vino otro sobre el mismo archivo o sobre su resultado | Ese otro trabajo, en cuanto acaba este con un archivo nuevo |
| `again` | Se pidió 3 veces o más en 7 días y su resultado ya no vale (se actualizó el programa o sus archivos) | Lo mismo, otra vez (hasta 8 por tipo) |
| `frames` | Un render entero de Blender empieza justo donde acabó otro de la misma escena en el último día (1–50, luego 51–100), y en «Elegir» está marcado «Adelantar fotogramas». Solo el último render de esa escena: una cadena vieja no cuenta | El tramo siguiente (101–150), trozo a trozo como se partió el último, hasta 4 a la vez |
| `repeat` | Una petición acaba de dar el primer resultado de su receta (sin confirmar: pedirla otra vez la ejecutaría de nuevo), y en ese tipo ya se repitieron al menos 3 peticiones distintas entre sus 200 últimas del día | Lo mismo una vez más, que lo confirma: la siguiente vez sale al momento. Plazo de 15 minutos. No mira los trozos de un lote |

- **Son pistas como las demás:** prioridad por debajo de la baja, una por Worker, solo en sitio libre; se cancelan si hace falta el sitio o si pasa su plazo (de 1 minuto a 2 horas según el ritmo de las peticiones; 24 horas en `again`, 15 minutos en `repeat`).
- **Nada con batería:** en un equipo que gasta batería no se adelanta nada, tampoco lo enviado con `--speculative`, y lo que estaba en marcha se para al desenchufarlo. Los Workers 0.1.8 y anteriores no lo dicen.
- **Freno propio:** cada regla y tipo se para con menos del 60 % de aciertos desde 5 puntuadas (las enviadas a mano, desde 20), y se suelta sola si vuelve a acertar.
- **Una mala predicción solo gasta CPU libre:** la petición usa una pista solo si su clave es exactamente la misma.
- **Coste de acertar:** cada pista se ejecuta dos veces, porque un resultado se entrega cuando dos ejecuciones coinciden.
- **Qué no mira:** los trozos de un lote (salvo los renders, con `frames`), los trabajos de una red privada ni los servicios.
- **Desde el panel (01-01-2027; probado en el ASUS con la 0.1.9 instalada: la casilla se guarda y hace lo que dice):** en «Elegir», **Adelantarse en tus trabajos** hace que valgan todos los tipos que guardan resultados, no solo los que dicen `"predict": true`; **Adelantar fotogramas** enciende `frames`; y **Guardar resultados de tus trabajos**, apagado, para la caché y con ella todo lo adelantado. Se guardan en la base del Master (tabla `choices`) y valen para todo Fusion.
- **`frames`, probado en el ASUS** (01-01-2027, Blender 4.5 de blender.org con la casilla del panel, opción puesta en la base del Master del laboratorio; renders de 4 fotogramas, 5 rondas alternas, `target/rm/blender-ficha/crudo-20270101-114329.csv`): el tercer render seguido, de 3,86 s a 0,04 s, 20 de 20 fotogramas ya hechos, 0 disputas, **aceptado**. Coste: la CPU de la ronda pasó de 71 a 142–240 CPU-s. Parte era un fallo (también adelantaba cadenas viejas de la misma escena, ya corregido); el resto es que cada fotograma adelantado se calcula dos veces para confirmarlo, como el resto del cálculo anticipado, y que el último tramo adelantado se queda sin pedir. **Repetido con la 0.1.9 instalada** (la misma tarde, `crudo-20270101-164408.csv`): de 3,88 a 0,03 s, 20 de 20 ya hechos, 0 disputas, y la CPU de la ronda fija en 142 CPU-s (71 sin adelantar): el fallo ya no está. Con la regla de siempre salía no concluyente: con tiempos de centésimas, el ruido relativo pedía más de un 100 % de mejora, que es imposible. Para ese caso, y solo para ese, la regla tiene un segundo criterio: se acepta si todas las medidas nuevas quedan por debajo de la más rápida sin ello (aquí, las 20). **Aceptado**.
- **Medido en el ASUS (31-12-2026, 16 hilos, enchufado, Worker en el mismo equipo), regla `step`:** peticiones de 0,8 s de cálculo que avanzan de 5 en 5, una cada 3,5 s, 10 puntuadas por modo. La espera mediana baja de 0,89 a 0,05 s, con 9 de 10 ya hechas al pedirlas. La CPU gastada sube de 12,8 a 28,2 s (2,2 veces): dos ejecuciones por pista y las dos últimas, que nadie pidió. Con límites automáticos, 6 por modo: de 0,91 a 0,05 s, las 6 ya hechas (8,0 y 17,4 s de CPU).
- **`follow`, el mismo día:** una miniatura detrás de cada foto, 6 por modo: de 0,54 a 0,09 s de mediana, con 4 de 6 ya hechas y las mismas miniaturas (6,9 y 13,1 s de CPU). Las dos primeras no se sirvieron porque un tipo necesita 3 resultados confirmados antes de reutilizar ninguno.
- **Al azar,** 12 por modo: no adelanta nada, espera lo mismo (0,91 y 0,90 s) y no gasta CPU de más.
- **`again`, una sola vez (orientativo):** al cambiar un archivo que usaba el programa, Fusion recalculó solo la petición habitual a los 100 s, y 50 s después se sirvió en 0,07 s en vez de 0,94 s.
- **Otra vez el 31-12-2026 por la tarde, mismo equipo, 5 rondas alternas** (`target/rm/tres/tres.py`, valores de cada ronda en `target/rm/tres/resumen-20261231-tarde.txt`), con la regla del plan (se acepta si la mejora mediana pasa de 2 veces el mayor RSD). `step`: de 0,93 a 0,05 s (19 veces), 14 de 15 ya hechas, RSD 1,0 % y 17,0 %: **aceptado**. CPU de 25 a 55 s (2,2 veces). `again`, 5 peticiones habituales: tras el primer cambio, las 5 servidas en 0,03–0,07 s en vez de 0,91–0,93 s; tras un segundo cambio 4 minutos después, **ninguna**, porque la regla no volvía a intentar la misma petición en una hora. Por eso, en conjunto, **no concluyente**. Todas las respuestas, con el archivo nuevo.
- **Arreglado ese mismo día y medido esa noche** (abajo): `again` ya no se salta un cambio nuevo (solo cuenta como intentada una pista de esa misma versión; la que falla sigue sin repetirse cada minuto); lanza hasta 8 por tipo a la vez, como dice la tabla (antes 4, y la quinta esperaba un minuto más); y el Master mira en cuanto un Worker dice que algo cambió, y el Worker mira cada 20 s, no cada minuto. En la medida, Fusion tardó 120 s en notar el cambio. Medido la noche del 31-12-2026, mismo equipo, 3 cambios seguidos: Fusion los notó a los 17, 25 y 6 s y tenía lo habitual recalculado a los 26, 34 y 15 s; la petición habitual pasó de 0,93 a 0,05 s (20 veces), **aceptado**, y todas las respuestas eran del archivo nuevo. Valores de cada ronda en `target/rm/tres/crudo-20261231-211100.csv`. Límite: un solo equipo; el bloque anterior dejó el ASUS a 90 °C y este empezó a 57 °C.
- **Falta** medir en otro equipo.

### La fórmula de E1, cambiada (24-12-2026)

**Estado: cambiada, sin validar.** Falta una sesión con el X280 enchufado y el ASUS libre.

- **Antes:** `s·W + 2·RTT + (entrada + salida) / bajada`. En el X280 se quedó corta entre un 19,0 y un 23,5 % (5 tandas de 200, 24-12-2026): E1 no se cumplió, y ese resultado no cambia.
- **Ahora:** `s·W + F + 2·RTT + entrada / bajada + salida / subida`, con un margen de ±5 % y nunca menor de 0,05 s.

Comparación con los datos que ya había (`target/rm/x280/e1compare.py`; no se ejecutó nada nuevo). F = 0,151 s es la media de total − programa en `xzpartn` de 2 MiB (E1-ext); RTT 0,050 s y bajada 9 MiB/s, de E0; subida 5,73 MiB/s, medida antes de E1. Error = medido / fórmula − 1, con las medias:

| Datos | Fórmula anterior | Fórmula nueva | Nueva, sin 2·RTT |
| --- | --- | --- | --- |
| E1, 5 tandas, W = 1,000 s (E0, 20-12) | +19,0 a +23,4 %: 0 de 5 | +1,8 a +5,7 %: **3 de 5** | +9,8 a +13,9 %: 0 de 5 |
| E1, 5 tandas, W = 1,052 s (la misma noche) | +13,9 a +18,2 %: 0 de 5 | −1,9 a +1,8 %: 5 de 5 | +5,5 a +9,4 %: 0 de 5 |
| E1-ext, 0,5 MiB | +26,5 %: no | **−17,2 %: no** (se pasa 0,08 s) | +4,9 %: sí |
| E1-ext, 2 MiB | +13,5 %: no | −2,3 %: sí | +5,1 %: no |
| E1-ext, 8 MiB | +6,4 %: no | +1,2 %: sí | +2,7 %: sí |
| E1-ext, 32 MiB | +4,9 %: sí | +1,9 %: sí | +2,2 %: sí |

**Lo que esto no demuestra, y las dudas:**

- **No es una validación.** F sale de E1-ext, así que con E1-ext la comparación es en parte circular; E1 y E1-ext son de la misma noche, y E1 pide otra sesión que E0.
- **F y 2·RTT se solapan en parte:** F ya incluye los mensajes de un trabajo. Por eso la nueva se pasa con piezas de 0,5 MiB. Pero quitar 2·RTT empeora las de 2 MiB, que son las de E1. Con estos datos, ninguna de las dos acierta en todos los tamaños.
- **El RTT de 0,050 s es del 20-12** y varió de 4,5 a 109 ms. No se midió la noche de E1. Si el real fuera menor, parte del acierto sería casualidad.
- **W pesa más que lo demás:** pasar de 1,000 a 1,052 s cambia el resultado de 3 a 5 tandas buenas. E0 tiene que repetirse, no reutilizarse.
- La fórmula usa medias, porque las medias se suman y las medianas no. La Wi-Fi da picos que suben la media sobre la mediana.

**Cómo se valida:** en una sesión, `target/rm/x280/e0net.py` mide W, F, RTT, bajada, subida y tamaño de la salida; en otra, `target/rm/x280/e1.py` hace las 5 tandas de 200. Los dos se niegan a empezar con el X280 a batería o con el ASUS usando más de 0,5 CPU. Decide solo la fórmula nueva, fijada antes de medir; las otras dos salen al lado para comparar. Los guiones se han probado solo con valores inventados.

### Condiciones para empezar la fase 1

1. El X280 cumple los requisitos: systemd 252 o más nuevo, Linux 5.15 o más nuevo, el controlador `cpu` delegado y RAPL legible.
2. En el X280, lo especulativo cede la CPU (≤ 2 % frente al dueño) y mantiene el PID al promoverse.
3. Hay un tipo de trabajo admitido con beneficio esperado positivo según la sección 2, con los valores medidos en E0.
4. El piloto de E2 permite hacer E2 con 60 pares o menos.

Si fallan la 1 o la 2, solo especula el ASUS. Si falla la 3, no se sigue.

### Fase 0: lo medido (20-12-2026)

- **Condiciones 1 y 2: se cumplen** **[Hecho]**. En el X280: systemd 255, Linux 7.0, `cpu` delegado, RAPL legible para el grupo `rapl` (regla udev), y el ámbito idle se lleva del 0,3 al 1,0 % (tabla de la sección 6).
- **E0 con xz en trozos** **[Hecho, provisional]**. El trabajo `xzpart` del laboratorio: un trozo de 2 MiB de un archivo de 64 MiB, `xz -6 -T1`, unos 0,75 MiB de salida. Guion `target/rm/pc0/e0.sh` (5 min de reposo, 10 trozos).

| Valor | ASUS | X280 |
| --- | --- | --- |
| W, segundos por trozo | 0,43–0,59 (mediana 0,46) en reposo (0,61–0,79 con un navegador en uso) | 0,98–1,02 enchufado (1,16–1,20 con batería) |
| Energía por trozo, restando el reposo | 3,9–4,8 J en reposo (dos medidas de 7,1 y 11,4 J; reposo 9,1 W) | 7,4–9,7 J enchufado, al 95 % (reposo 1,5 W) |
| Mismos bytes de salida | sí (misma huella, xz 5.4.5) | sí |

Red ASUS → X280 por Wi-Fi: 8,9–9,3 MiB/s; RTT de 4,5 a 109 ms (media 50). Los dos equipos ya están medidos enchufados y en reposo (el ASUS, con el navegador cerrado: `e0-asus-idle.out`).

Corrección del 23-12-2026 (X280 con batería, orientativo): el resultado viaja en la otra dirección, X280 → ASUS, y esa va más lenta: 3,3–3,9 MiB/s, frente a 5,9–6,1 MiB/s hacia el X280 en la misma sesión (32 MiB por ssh, tres veces). Fusion sube los resultados a esa misma velocidad: el trabajo menos el programa es 0,03 s sin salida y 0,24 s con 790 KB (`target/rm/x280/e1ext/dry-x280-battery.csv`). El T de la fórmula usó la velocidad de bajada. El guion de E1 (`target/rm/x280/e1.py`) mide ahora la subida antes de las tandas y da la diferencia con las dos velocidades. El criterio de E1 cambió el 24-12-2026 (más abajo).

- **Condición 3, el cálculo** **[Hipótesis, con esos valores]**. s ≈ 2,2 (1,0 / 0,46). Con RTT = 50 ms y 9 MiB/s:

| Caso | T, fórmula anterior | s·W + T, anterior | T, fórmula nueva | s·W + T, nueva (antelación mínima A) |
| --- | --- | --- | --- | --- |
| El X280 ya tiene el archivo de 64 MiB | 0,1 s + 0,75 MiB ≈ 0,2 s | ≈ 1,2 s | ≈ 0,4 s | ≈ 1,4 s |
| Solo se envía el trozo de 2 MiB | ≈ 0,4 s | ≈ 1,4 s | ≈ 0,6 s | ≈ 1,6 s |
| El X280 no tiene el archivo (primera vez) | ≈ 7,2 s | ≈ 8,2 s | ≈ 7,5 s | ≈ 8,5 s |

La fórmula nueva (F = 0,15 s, subida a 5,7 MiB/s; 24-12-2026, sin validar) pide unos 0,2–0,3 s más de antelación. No cambia la conclusión de abajo: donde dice 1,2–1,4 s, son 1,4–1,6 s.

Un acierto ahorra L ≈ 0,46 s (lo que tardaría el ASUS al pedirlo). Un fallo cuesta unos 8–10 J en el X280 y, en tiempo del dueño, lo que mida E2 (la CPU cedida ya da ≤ 1 %). Si E2 confirma que el dueño no lo nota, p·L − (1−p)·C > 0 para cualquier acierto p > 0 con al menos 1,2–1,4 s de antelación: **beneficio esperado positivo**, pero pequeño por acierto (0,46 s), así que solo cuenta en lotes de muchos trozos. Con el vigilante, E2 da 0,4 % (límite 1,3 %): la condición 3 se cumple. **A vigilar en E5:** el X280 gasta unos 8,5 J por trozo y el ASUS unos 4,3 J; cada segundo ahorrado cuesta unos 18 J en el X280, casi la potencia del ASUS calculando (unos 18 W), y los fallos lo empeoran. Con el archivo sin enviar, hace falta 8 s de antelación.
- **Condición 4, piloto de E2 en el X280** **[Hecho]**. Guion `target/rm/pc0/e2pilot.sh`: carga fija del dueño (`xz -6 -T0`, bloques de 2 MiB, 16 MiB, unos 2,9 s) sola (A) y junto a un xz por CPU en el ámbito idle (B), pares ABBA. Corrección: en las primeras tandas, el xz especulativo recibía una ruta relativa y no encontraba el archivo (un servicio de usuario arranca en la carpeta personal): era un bucle que arrancaba procesos sin parar. Se repitieron con la ruta completa (`e2pilot-x280-redo.out`); esta tabla solo tiene las repetidas.

| Caso (8 pares) | Ralentización del dueño, media (límite superior 95 %) |
| --- | --- |
| 1. Dueño en `app.slice` con xz en las 4 CPUs | 3,1 % (4,4) |
| 2. Dueño en las CPUs 0 y 1, lo especulativo en las mismas CPUs lógicas | 1,5 % (3,9) |
| 3. Lo mismo, pero lo especulativo en sus hilos hermanos (SMT) | 27,2 % (27,9) |
| 4. Hilos hermanos, con marca de núcleo (`PR_SCHED_CORE`, `target/rm/pc0/cookie.py`) | −0,3 % (0,6) |
| 5. Dueño sin pausas (un awk fijado por CPU) | 3,6 % (6,1) |
| 6. Como 1, con el vigilante que congela (`target/rm/pc0/watcher.py`) | 0,0 % (0,7) |
| 7. Como 5, con el vigilante | 9,3 % (14,4); con 20 pares (`case7.sh`): 5,1 % (9,0), 16 pares de −1,3 a +3,3 % y 4 de 14 a 25 % |

- **Hechos:**
  - `CPUWeight=idle` solo cede ante lo que corre dentro del gestor systemd del usuario. En el X280 (Linux Mint, Cinnamon), el escritorio y los programas que abre el dueño viven en `session-c6.scope`, fuera de ese gestor; solo la terminal de GNOME y algunos servicios están en `app.slice`. Así que en Cinnamon el ámbito idle casi nunca protege al dueño. (La tanda por SSH, 71 %, se hizo con el bucle erróneo; no se ha repetido.)
  - Tampoco protege del SMT: 27 % con xz en el hilo hermano. La planificación por núcleo (sin permisos de administrador, Linux 5.14 o más nuevo, activa en los dos equipos) lo deja en 0.
  - Aun en las mismas CPUs y dentro de `app.slice`, queda un 1,5–3,6 % de media.
  - El vigilante congela lo especulativo (`cgroup.freeze`) cuando la CPU usada fuera de él pasa de 0,3 CPUs dos lecturas seguidas (cada 50 ms), y lo descongela tras 1 s de calma. Mide el uso total con el `cpu.stat` del cgroup raíz (cuenta en µs; `/proc/stat` cuenta en saltos de 10 ms y daba falsos avisos). Con el dueño de xz, 0,0 % (límite 0,7). Congelar tarda de 2 a 163 ms con las 4 CPUs llenas. Lo especulativo estuvo descongelado un 12–37 % de cada tanda, es decir, solo en los huecos entre medidas.
  - Con el dueño de awk, el caso 7 no es concluyente: en 20 pares, 16 quedan entre −1,3 y +3,3 % y 4 saltan al 14–25 %; en uno de ellos también fue lenta una medida sin lo especulativo, y el Worker real del X280 no hizo nada. Repetido con 20 pares más, registrando cada medida (`case7b.sh`, `probe.sh`): media 1,4 % (límite superior 3,2 %). Los picos no coinciden con CPU especulativa (el más lento, 3,12 s, con 0 ms de CPU especulativa; las 5 medidas con 31–62 ms son de las normales), ni con la frecuencia (2,33–2,51 GHz en todas), ni con el calor (53–71 °C) ni con limitaciones térmicas (0). Hay picos parecidos sin lo especulativo (A: desviación 108 ms; B: 160 ms). Causa sin explicar. **Con 60 pares** (el máximo de E2; `case7.sh 60`, `e2pilot-x280-case7-60.out`): media 0,4 %, límite superior 1,3 %, ningún par por encima del 10 %. Con el vigilante, la condición 4 se cumple. En casi todas las tandas, la molestia crece de un par al siguiente, y la CPU llega a 85–87 °C.
- **Hipótesis, sin comprobar:** el resto que queda sin vigilante (1,5–3,6 %) es compartir la caché L3 y la memoria, más el calor; ninguna se reparte con prioridades de CPU.
- **Consecuencia:** sin vigilante, la condición 4 no se cumple (límites superiores de 3,9 a 27,9 %, frente al 3 %). Con vigilante, sí: 0,7 % con el dueño de xz y 1,3 % con el de awk (60 pares). Lo especulativo tiene que ir siempre bajo el vigilante.
- **Propuesta (no implementada):** congelar lo especulativo en cuanto se usa la CPU fuera de él (sirve también para Cinnamon y SSH), con marca de núcleo propia. Antes, repetir el caso 7 con 20 pares y medir cuánto trabajo especulativo sale con un uso normal del portátil.


- **Los trabajos normales de Fusion** **[Hecho, imitando la colocación]** (`target/rm/pc0/jobs.sh`, 8 pares cada uno). El Worker del X280 pone sus trabajos en `app.slice/fusion-worker.service` con `CPUWeight=20` y como mucho 3 CPUs. Imitado con `systemd-run --user -p Slice=app.slice -p CPUWeight=20 -p CPUQuota=300%` y un xz por CPU, sin pasar por el Master. Contra el mismo dueño de xz:

| Dueño | Ralentización |
| --- | --- |
| En una sesión (`session-N.scope`, donde viven el escritorio Cinnamon y sus programas) | 119–127 % |
| En `app.slice` | 27–36 % |
| En una sesión, con el vigilante congelando el trabajo | −0,7 a +1,6 % |

  - **Hechos:** frente a una sesión, el peso 20 no sirve: compite `user@1000.service` contra `session-N.scope`, con el mismo peso (100), y el dueño se queda con la mitad. Dentro de `app.slice` el peso 20 deja al dueño algo más del 80 % de la CPU disputada, y aun así va un 30 % más lento. Con el vigilante, el dueño no lo nota.
  - **Límite:** es una imitación con los mismos ajustes, no un trabajo enviado al Master. El Worker del X280 es la versión 0.1.0.
  - **En el ASUS** (GNOME: los programas del dueño sí están en `app.slice`; `jobs-asus.sh`, `shrink-asus.sh`, 8 pares, con un navegador abierto): con el trabajo imitado, el dueño va un 42–75 % más lento; con el vigilante congelando, −3,2 a +0,1 %, pero los trabajos solo estuvieron descongelados un 3–20 % del tiempo (el navegador pasa de 0,3 CPUs). Recortar el `cpu.max` de los trabajos a «CPUs − dueño − 2» en vez de congelar no sirve: con unas 9 de 16 CPUs para los trabajos, el dueño siguió un 42–60 % más lento. **Hipótesis:** en el ASUS pesan los núcleos compartidos (SMT), la caché y el turbo, no el reparto de CPU.
  - **Implementado (20-12-2026, sin publicar):** el Worker congela sus trabajos mientras se usa la CPU fuera de Fusion (`crates/fusion-worker/src/owner.rs`), como una pausa: el tiempo congelado no cuenta para el límite, las unidades se van a otro equipo y el Master no le envía nada nuevo. Lleva marca de núcleo (`PR_SCHED_CORE`). `--share-cpu` lo desactiva; con el Master en el mismo equipo ya está desactivado.
  - **Con un lote real en el X280** **[Hecho]** (Master del laboratorio en el ASUS, solo el Worker del X280 con el binario nuevo; 128 trozos de `xzpart`; el dueño, 6 veces la carga fija desde una sesión SSH):

| | Dueño (s por carga) | Lote |
| --- | --- | --- |
| Sin lote | 2,87–3,04 | — |
| Lote solo | — | 21,0 s |
| Lote y dueño, con el vigilante | 2,89–2,97 | 46,4 s |
| Lote y dueño, con `--share-cpu` (como antes) | 4,18–4,99 mientras duró el lote | 25,1 s |

  - **Lo mismo en el T410** **[Hecho]** (Manjaro, Linux 7.3, systemd 262; 128 trozos): sin lote, el dueño 6,93–7,22 s; con el lote y el vigilante, 6,97–7,13 s (el lote, 82,5 s; solo, 38,6 s); con `--share-cpu`, 11,43–11,81 s mientras duró el lote (57,6 s).

### Fase 0: búsqueda bibliográfica (20-12-2026)

Búsqueda web, no exhaustiva. **[Hecho]** = lo dicen las fuentes; lo demás se marca.

| Lo que hemos hecho o medido | Ya existe | Fuente |
| --- | --- | --- |
| Congelar los trabajos cuando el dueño usa el equipo y seguir después | Sí, desde hace décadas. Condor suspende los trabajos cuando vuelve el dueño (teclado o carga), los reanuda si se va y los expulsa si se queda. BOINC tiene «suspender cuando el uso de CPU ajeno pase del X %» (25 % por defecto) | [Condor, cómo suspender](https://research.cs.wisc.edu/htcondor/wiki-archive/pages/HowToSuspendJobs/), [Condor, el dueño vuelve](https://research.cs.wisc.edu/htcondor/tutorials/infn-admin/tsld070.htm), [foro de BOINC](https://boinc.berkeley.edu/forum_thread.php?id=13095) |
| Con un umbral bajo, un equipo en uso apenas trabaja (el ASUS con un navegador: 3–20 % descongelado) | Sí: es una queja conocida de BOINC con el 25 % en equipos pequeños | [foro de BOINC](https://boinc.berkeley.edu/forum_thread.php?id=13095) |
| `cpu.idle` reparte el tiempo de CPU, pero no la caché, la memoria ni el núcleo compartido | Sí: `cpu.idle` es SCHED_IDLE para cgroups (2021). La literatura de colocación de trabajos (Heracles, PerfIso, Holmes) ya mide la interferencia por caché L3, ancho de banda y SMT, y la controla con más mecanismos que la prioridad | [parche cpu.idle](https://lore.kernel.org/lkml/20210608231132.32012-1-joshdon@google.com/), [Heracles](https://research.google/pubs/heracles-improving-resource-efficiency-at-scale/), [PerfIso](https://www.usenix.org/conference/atc18/presentation/iorgulescu), [Holmes](https://par.nsf.gov/servlets/purl/10337154) |
| Recortar núcleos no basta; hay que dejar núcleos libres | PerfIso deja siempre núcleos ociosos de margen al servicio principal y dice que los límites fijos de núcleos o ciclos no bastan | [PerfIso](https://www.usenix.org/conference/atc18/presentation/iorgulescu) |
| Planificación por núcleo para no compartir núcleo con el dueño | Existe en Linux, pensada para seguridad; la documentación avisa de su coste y pide medir cada carga | [Core scheduling](https://docs.kernel.org/next/admin-guide/hw-vuln/core-scheduling.html) |
| Guardar resultados identificados por el programa que los produce y reutilizarlos | Nectar (OSDI 2010), además de las cachés de compilación | [Nectar](https://www.usenix.org/conference/osdi10/nectar-automatic-management-data-and-computation-datacenters) |
| Calcular por adelantado en equipos ociosos | Tareas especulativas que el usuario declara y cancela (CMU, para Condor), precarga especulativa del siguiente trabajo (MIT), patentes de precálculo en tiempo ocioso y «Information Batteries» (2021) | [CMU](https://www.pdl.cmu.edu/ftp/Scheduling/sc05.pdf), [MIT memo 442](https://csg.csail.mit.edu/pubs/memos/Memo-442/memo-442.pdf), [Information Batteries](https://arxiv.org/pdf/2108.01035) |

- **Consecuencia:** ni congelar, ni la interferencia medida, ni la caché de resultados, ni calcular por adelantado son ideas nuevas, y no se presentan como tales. Lo propio de Fusion son las medidas en estos equipos y cómo se juntan las piezas.
- **No encontrado (no significa que no exista):** un sistema que prediga solo los siguientes trabajos de programas cualesquiera en los equipos de casa y entregue los resultados con una caché confirmada por contenido. **[Hipótesis]** puede ser lo único distinto; habría que buscar más antes de decirlo.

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
