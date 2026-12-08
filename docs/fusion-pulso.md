# Fusion Pulso

Propuesta, no un plan aprobado. Lo que se decida hacer pasa al [ROADMAP](../ROADMAP.md) como tarea.

## Qué es

Pulso es un ciclo **medir → decidir → actuar → comprobar** construido sobre lo que Fusion ya tiene. No es un crate ni un subsistema nuevo: son cambios pequeños en el Worker, el Master y el planificador de unidades (`fusion-scheduler`).

Reglas:

- Cada parte se puede desactivar.
- Una parte solo se queda si gana en una prueba A/B con los equipos reales.
- No se empieza una parte sin haber enseñado antes las medidas que la justifican.
- Las ganancias de este documento son **estimaciones sin medir**. No se suman, porque las mejoras se solapan.

## De dónde sale

Salió de revisar 22 ideas (la propuesta FAVC, *Fusion Adaptive Virtual Core*, y técnicas de investigación en planificación, cachés, redes y sistemas distribuidos) contra el código de Fusion. Casi todo lo propuesto ya existía:

- reparto de cada unidad al nodo donde acabaría antes, contando la transferencia (lo que la literatura llama HEFT);
- unidades caras primero y, desde el segundo build, todas colocadas al principio;
- copias de las unidades rezagadas en huecos libres;
- velocidad de cada nodo, coste de cada unidad y coste de cada enlace aprendidos con cada unidad;
- compilación adelantada y `fusion watch`;
- caché por contenido, local y compartida en el Master;
- unidades comprimidas contra lo que el Worker ya tiene;
- presupuesto por Worker, prioridad baja de CPU (`CPUWeight=20`), pausa y drenado.

Pulso agrupa lo poco que faltaba en cuatro partes. Las 22 ideas, una por una, quedan en el [archivo de ideas FAVC](ideas-favc-archivo.md).

## 1. Confiar

**Problema.** Un objeto compilado en otro equipo tiene que ser el mismo que saldría en el tuyo. Hoy hay un caso en que no lo es:

- Con `-march=native`, GCC genera código para la CPU **del equipo que compila**. Fusion envía esa opción tal cual al Worker ([remote.rs](../crates/fusion-build/src/remote.rs), `local_only_reason`, no la trata).
- Si una unidad compilada en el ASUS (que tiene AVX-512) acaba en un binario para el T410 (sin AVX), ese programa se cae con "instrucción ilegal".
- Pasa lo mismo con `-mcpu=native` en ARM. `-mtune=native` no rompe nada: cambia el orden de las instrucciones, no cuáles se usan.

Además, un objeto que devuelve un Worker no se comprueba: se confía en él porque el Worker está emparejado.

**Qué haría.**

1. Tratar `-march=native` y `-mcpu=native` como "solo local", igual que ya se hace con `-g3`. Basta con eso también para las cachés: la caché compartida del Master solo se usa con las unidades repartidas, y la caché local usa otra versión de clave para ellas, así que una unidad solo local no reutiliza entradas ya contaminadas.
2. Más adelante: compilar adrede en dos nodos una pequeña muestra de unidades y comparar los objetos. Es posible porque ya salen idénticos byte a byte entre equipos (comprobado en las Fases 4b y 4g). Las copias de rezagadas no sirven para esto: la que pierde se cancela casi siempre antes de terminar.

**A favor:** evita binarios que se caen en otra CPU, y la muestra puede detectar un Worker que devuelve objetos malos.

**En contra:** no acelera nada. Verificar gasta CPU y red, puede dar falsas alarmas y una muestra no lo detecta todo. Las unidades con `native` dejan de repartirse.

**Ganancia:** corrección; 0 % de velocidad.

**Hecho el 08-12-2026 (punto 1):** `-march=native` y `-mcpu=native` se compilan solo en local (test `code_for_this_cpu_stays_local`). Reproducido antes en los equipos, porque el Ryzen del ASUS tiene AVX-512 y el i3 del X280 no: un build en el X280 recibió 24 objetos con AVX-512 compilados en el ASUS (en un segundo intento, desde la caché del Master) y el programa se cayó con `Illegal instruction`. Con el arreglo, las 25 unidades se compilan en el X280, ningún objeto lleva AVX-512 y el programa funciona. **Hecho el 08-12-2026 (punto 2):** el equipo que compila vuelve a compilar aquí 1 de cada 32 unidades que llegan de otro nodo (o de la caché del Master) y compara los objetos byte a byte. Si difieren, lo dice y usa el suyo. `FUSION_VERIFY=0` lo apaga y `FUSION_VERIFY=1` lo hace con todas (test `a_build_is_shared_between_this_machine_and_a_worker`). En los equipos, 12 builds de Git desde el X280 comprobaron entre 7 y 22 unidades cada uno, sin ninguna diferencia. Falta avisar al Master cuando haya una diferencia, para que saque ese objeto de su caché y aparte el nodo; no se ha visto ninguna todavía.

## 2. Mover

**Problema.** En el X280 por Wi-Fi, los builds están limitados por lo que tarda cada unidad en ir y volver, no por la CPU. Lo ya medido ([resultados](resultados-compilacion.md)):

- el Master abre cada unidad en 3 ms y la reenvía en unos 6 ms;
- el Worker la prepara (desempaquetar y preprocesar) en unos 40 ms;
- la red, con el X280 fijado a un nodo de la malla, da 4–40 ms de ping.

**Lo que ya existe:** las unidades van por una conexión mTLS propia que se mantiene abierta (no se abre una por unidad), viajan comprimidas contra lo que el Worker ya tiene (de 173 KB a 3,6–5 KB por unidad), y `fusion cc` registra los tiempos de cada unidad.

**Qué haría.**

1. Completar el desglose por cable y por Wi-Fi para saber qué parte es la red y qué parte es Fusion.
2. Solo si la red pesa: agrupar varias unidades en un envío (lotes).

**A favor:** ataca el límite que se ha visto en los equipos.

**En contra:** los lotes complican el protocolo y chocan con `make`, que pide las unidades de una en una: habría que esperar un poco para juntar varias, y esa espera puede empeorar el tiempo. Desde el segundo build se podría agrupar con el plan que ya se hace por adelantado.

**Ganancia:** 0–20 % con muchas unidades pequeñas por Wi-Fi.

**Cómo se prueba:** con `bench/net-battery.sh`, el mismo build por Wi-Fi y por cable, con el desglose de cada unidad. La referencia por Wi-Fi se tomó el 08-12-2026 (ver Medidas).

## 3. Sentir

**Problema.** El Worker no sabe apartarse solo cuando su dueño lo necesita. Hoy la pausa se pone a mano y los huecos se anuncian una sola vez, al conectarse.

**Lo que ya viaja al Master:** temperatura, uso de CPU y carga media (telemetría periódica, `UpdateResources`), y si el Worker está pausado (en el latido, Fase 5c).

**Qué falta, en el latido:**

- **huecos en marcha:** cuántas unidades acepta ahora, para poder bajar sin desconectarse;
- **presión del sistema** (PSI de CPU y memoria);
- **batería:** si está con batería y cuánta le queda (`fusion watch` ya se para con batería);
- **si el dueño ha vuelto:** `systemd-logind` dice si la sesión está inactiva (`IdleHint`, la señal del salvapantallas). Comprobado en el ASUS: se lee sin privilegios.

Con eso, el Worker bajaría sus huecos o se pausaría solo, y volvería poco a poco, con un margen para no cambiar a cada momento.

**A favor:** Fusion se adapta solo y molesta menos al dueño. Es la idea original de FAVC: aportar lo que sobra sin perjudicar a quien usa el equipo.

**En contra:**

- Depende del hardware y del escritorio: sin sensor de temperatura, sin batería o sin sesión gráfica, esa señal no existe (y no saberla nunca cuenta como "todo bien").
- La carga del propio Fusion podría confundir al controlador. Se evita restando la presión de su cgroup a la del sistema.
- Más estados que probar.

**Ganancia:** comodidad para el dueño; el build puede tardar más.

**Cómo se prueba (A/B/C):** el mismo build con otro programa ocupando la CPU, midiendo el tiempo de los dos, la temperatura y la frecuencia: **A** solo `CPUWeight=20` (lo actual), **B** con PSI, **C** con PSI y temperatura. Si B y C no mejoran a A, se queda solo la parte de batería y dueño, o nada. Necesita un portátil que se caliente (X280 o T410).

**Resultado (08-12-2026, en el ASUS):** B no cambió nada, porque con `CPUWeight=20` el dueño nunca esperó más de un 8 % por la CPU. C frenó el build un 40 % sin mejora clara para el dueño: el ASUS llega a 95 °C con el dueño solo, así que la temperatura no distingue la carga de Fusion de la del dueño. No se queda ninguno de los dos. Sí se quedan los **huecos en marcha**: van en el latido y cambian con `fusion worker budget`. Detalle en el [ROADMAP](../ROADMAP.md).

## 4. Decidir

**Problema.** Si un Worker se frena a mitad de un build (por ejemplo, su dueño empieza a usarlo), las unidades que ya esperaban en él siguen esperando.

**Lo que ya existe:** las unidades nuevas ya lo esquivan, porque la velocidad aprendida del Worker baja sola con cada unidad que termina; las rezagadas reciben copias en huecos libres; si el Worker se va, se pausa o se drena, sus unidades pendientes van a otros. Lo que no existe es mover las que esperaban en un Worker que sigue conectado pero más lento: el planificador no tiene ninguna función para eso.

**Qué haría.** Cuando la velocidad de un Worker baje mucho, volver a colocar sus unidades que aún no han empezado. Y aplicar aquí los huecos en marcha de la parte 3.

**A favor:** cambio acotado en `fusion-scheduler`, sin un segundo controlador.

**En contra:** puede mover unidades de un lado a otro sin parar y reenviar datos; hace falta un margen para no mover por poco. Las copias de rezagadas ya cubren parte del problema.

**Ganancia:** cerca de 0 % en condiciones normales; algo de mejora solo si un Worker se frena con unidades en cola. El caso real se limita a las que esperaban justo antes de frenarse.

**Cómo se prueba:** ocupar el X280 a mitad de un build y comparar con y sin el cambio.

**Resultado (08-12-2026):** se probó recolocar las unidades en espera de un Worker que se frena (`FUSION_MOVE`). Build de Git desde el X280 con todas las CPUs del ASUS ocupadas del segundo 5 al 20, tres rondas alternadas con un build tranquilo antes de cada una: **28,8 s de mediana sin recolocar y 28,6 s recolocando**. Solo en una ronda se movió algo (9 unidades). La cola del Master está casi siempre vacía: `make -j` pide pocas unidades a la vez y cada una sale hacia el Worker en cuanto se pide; las que se frenan ya están compilando, y de esas se encargan las copias de rezagadas. Se quitó.

**Hallazgo al probarlo: las velocidades aprendidas derivaban.** El Master aprende a la vez la velocidad de cada nodo y el coste de cada unidad, pero solo ve su producto (el tiempo real). Sin un ancla, la escala derivaba con cada build: un nodo que dejaba de recibir unidades (su velocidad ya no se corregía) acababa pareciendo cientos de veces más lento y no recibía ninguna más. En el X280, la velocidad guardada del propio equipo llegó a ser 500 veces menor que su calibración, y todos sus builds se compilaban solo allí (90–110 s en vez de 22 s). Arreglo: la velocidad aprendida de cada nodo se queda a menos de 4 veces de su calibración, que se guarda con lo aprendido (y un Worker sin calibración guardada se calibra una vez). Test `learned_speeds_stay_near_the_calibration`. Tras el arreglo, el mismo build volvió a 22 s con unas 490 unidades en el ASUS, y ocupar el ASUS a mitad ya solo costó 4–7 s (antes, un 32 %).

## Medidas

### Referencia por Wi-Fi (08-12-2026)

`bench/net-battery.sh wifi`, `RUNS=3`, con el ASUS como Master y Worker y el X280 lanzando el build (Git 2.47.1, 518 unidades, `-j20`). Wi-Fi de 2,4 GHz, señal −70 dBm, ping de 4,5–68 ms (14 ms de media).

| Caso (desde el X280) | Tiempo (mediana) | CPU del X280 |
|---|---|---|
| Sin Fusion (`-j4`) | 79,5 s | 312,5 s |
| Fusion solo en el X280, caché vacía | 95,5 s | 375,3 s |
| Fusion solo en el X280, caché llena | 6,2 s | 19,3 s |
| Fusion repartido, cachés vacías | 28,8 s | 90,2 s |

**Dónde se va el tiempo de cada unidad** (mediana, repartido): preprocesar y calcular la huella en el X280, 286 ms; esperar la respuesta del Master, 240 ms, de los que 98 ms son compilar en el ASUS y 121 ms transferencia y cola. Cada build repartido mueve unos 10 MB de subida y 16 MB de bajada.

**Worker frenado a mitad de build** (todas las CPUs del ASUS ocupadas del segundo 5 al 20, como si su dueño lo usara; tres builds de cada, alternados): tranquilo, 26,2 s de mediana (25,6–26,9); ocupado, **34,6 s** (31,8–35,0), un 32 % más. Con el ASUS ocupado, el X280 solo compiló 0–2 unidades: casi todo siguió yendo al Worker frenado. Es el caso de la parte 4 (Decidir). Pero el X280 ya pasa el 80 % del build con sus 4 hilos ocupados preprocesando (90 s de CPU en 28 s), así que mandarle unidades no ganaría todo ese 32 %.

**Radio:** las retransmisiones del X280 subieron de 3.763 a 4.017 durante la batería; la ocupación del canal no está en ninguno de los dos equipos.

**Falta:** lo mismo por cable (semana del 14-12-2026), para separar lo que es red de lo que es Fusion.

## Fuera por ahora

- **Guardar el progreso de un trabajo** para seguirlo en otro equipo (checkpointing), **ejecución por etapas** y **coplanificación** de tareas que se comunican. Aportarían con trabajos largos o que intercambian datos (la computación colaborativa prevista tras la Fase 5), pero hoy no hay ningún caso real. Si llegan, la forma sencilla es partir cada trabajo en muchos más trozos que Workers, y que el tipo de trabajo guarde su progreso en un directorio que Fusion entrega al siguiente intento.
- **Comunicación directa entre Workers** y **caché entre Workers:** al compilar, ningún Worker necesita el resultado de otro. Solo se plantearía si las pruebas con cable muestran que el Master es el cuello de botella.
- **Métricas de la radio Wi-Fi** (ocupación del canal, retransmisiones) para avisar antes de la congestión: se leen sin privilegios, pero la ocupación no está en ninguno de los dos equipos probados: el controlador del ASUS (`mt7921e`) da siempre 0 y el del X280 (`iwlwifi`) no da ningún dato de canal. Las retransmisiones sí están en los dos (en el X280 pasaron de 32 a 3.714 durante una batería); `bench/net-battery.sh` las registra para ver si avisan antes que la medida por unidad.
- **Otra política de caché** (expulsar según coste o frecuencia en vez de por antigüedad): solo si unos registros de uso real muestran que la caché se llena y echa cosas útiles.
- **Empaquetar trabajos y reservar Worker para los prioritarios:** va con la expropiación de la Fase 5d.

## Orden

1. ~~Test y arreglo de `-march=native`~~. Hecho el 08-12-2026.
   - ~~Verificar una muestra de objetos (parte 1, punto 2)~~. Hecho el 08-12-2026.
   - ~~Presupuesto adaptativo (parte 3, PSI y temperatura)~~ y ~~recolocar unidades (parte 4)~~: probados el 08-12-2026 y quitados, porque no ganaron (ver cada parte). Queda de la parte 3 la batería y el aviso del dueño (`IdleHint`).
2. Medir la latencia por unidad por cable y por Wi-Fi (batería de pruebas con cable).
3. Medir qué pasa al ocupar el X280 a mitad de un build (misma batería).
4. Con esos datos, decidir si se hacen las partes 2, 3 y 4.

**¿Regresión desde el 07-12?** El build repartido tardó 28,8 s en la batería y el 07-12 se publicaron 24,2 s. A/B el mismo día, con el mismo Master, alternando el cliente del X280 (`fusion-p5b` del 07-12 y el de hoy, cuatro builds de cada uno, cachés nuevas): **p5b 25,0 s de mediana (21,7–25,9) y hoy 24,9 s (23,2–26,0)**. No hay regresión: la diferencia viene de la Wi-Fi y del momento.
