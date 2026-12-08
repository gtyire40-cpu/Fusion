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

**Cómo se prueba:** un test que compruebe que esas unidades se compilan en local. El fallo real (un binario que se cae en el T410) no se puede reproducir sin otra CPU: en el ASUS y en el laboratorio Docker la CPU es la misma.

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

**Cómo se prueba:** en la batería de pruebas con cable, el mismo build por cable y por Wi-Fi, con el desglose de cada unidad.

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

## 4. Decidir

**Problema.** Si un Worker se frena a mitad de un build (por ejemplo, su dueño empieza a usarlo), las unidades que ya esperaban en él siguen esperando.

**Lo que ya existe:** las unidades nuevas ya lo esquivan, porque la velocidad aprendida del Worker baja sola con cada unidad que termina; las rezagadas reciben copias en huecos libres; si el Worker se va, se pausa o se drena, sus unidades pendientes van a otros. Lo que no existe es mover las que esperaban en un Worker que sigue conectado pero más lento: el planificador no tiene ninguna función para eso.

**Qué haría.** Cuando la velocidad de un Worker baje mucho, volver a colocar sus unidades que aún no han empezado. Y aplicar aquí los huecos en marcha de la parte 3.

**A favor:** cambio acotado en `fusion-scheduler`, sin un segundo controlador.

**En contra:** puede mover unidades de un lado a otro sin parar y reenviar datos; hace falta un margen para no mover por poco. Las copias de rezagadas ya cubren parte del problema.

**Ganancia:** cerca de 0 % en condiciones normales; algo de mejora solo si un Worker se frena con unidades en cola. El caso real se limita a las que esperaban justo antes de frenarse.

**Cómo se prueba:** ocupar el X280 a mitad de un build y comparar con y sin el cambio.

## Fuera por ahora

- **Guardar el progreso de un trabajo** para seguirlo en otro equipo (checkpointing), **ejecución por etapas** y **coplanificación** de tareas que se comunican. Aportarían con trabajos largos o que intercambian datos (la computación colaborativa prevista tras la Fase 5), pero hoy no hay ningún caso real. Si llegan, la forma sencilla es partir cada trabajo en muchos más trozos que Workers, y que el tipo de trabajo guarde su progreso en un directorio que Fusion entrega al siguiente intento.
- **Comunicación directa entre Workers** y **caché entre Workers:** al compilar, ningún Worker necesita el resultado de otro. Solo se plantearía si las pruebas con cable muestran que el Master es el cuello de botella.
- **Métricas de la radio Wi-Fi** (ocupación del canal, retransmisiones) para avisar antes de la congestión: en el ASUS se leen sin privilegios, pero su controlador (`mt7921e`) da siempre 0 en ocupación. Se registrarán durante las pruebas con cable para ver si avisan antes que la medida por unidad.
- **Otra política de caché** (expulsar según coste o frecuencia en vez de por antigüedad): solo si unos registros de uso real muestran que la caché se llena y echa cosas útiles.
- **Empaquetar trabajos y reservar Worker para los prioritarios:** va con la expropiación de la Fase 5d.

## Orden

1. Test y arreglo de `-march=native` (no depende de nada).
2. Medir la latencia por unidad por cable y por Wi-Fi (batería de pruebas con cable).
3. Medir qué pasa al ocupar el X280 a mitad de un build (misma batería).
4. Con esos datos, decidir si se hacen las partes 2, 3 y 4.
