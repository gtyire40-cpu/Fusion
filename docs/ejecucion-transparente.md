# Ejecución transparente de programas (investigación del gestor de núcleos)

*English: [en/transparent-execution.md](en/transparent-execution.md)*

Ampliar poco a poco qué programas y scripts Linux pueden aprovechar los Workers de Fusion, aunque no se hicieran para computación distribuida, sin modificarlos y sin debilitar el modelo de confianza de Fusion.

**Estado:** especificación de investigación aprobada (21-12-2026). En curso solo la fase F0 (seguridad y batería); **no hay nada implementado**, y cada fase siguiente depende de sus pruebas de viabilidad y de la decisión del usuario. Es una línea del [gestor de núcleos](gestor-de-nucleos.md) (FCM) que amplía la técnica A3 (interceptar órdenes). Parte del [diseño de A3](superpowers/specs/2026-12-21-interceptar-ordenes-design.md), que queda como fase 1 de este documento. Se apoya en la [caché computacional](cache-computacional.md) (clave, confirmación, disputas) y en la [arquitectura computacional](arquitectura-computacional.md) (un solo planificador). Ninguna mejora de rendimiento se da por demostrada sin probarla en los equipos reales (ASUS, X280, T410).

| Marca | Significa |
| --- | --- |
| **[Hecho]** | Comprobado en el código de Fusion, medido en nuestros equipos o publicado (con la fuente) |
| **[Hipótesis]** | Plausible, sin medir |
| **[Propuesta]** | Lo que se plantea construir, investigar o decidir |

Cada problema se clasifica además por su naturaleza:

| Clase | Significa | Qué se hace |
| --- | --- | --- |
| **Ingeniería conocida** | Hay técnicas publicadas o en uso que funcionan | Se construye tras su prueba de viabilidad |
| **Experimental** | Plausible, pero sin pruebas de que compense en nuestro caso | Se prueba en el laboratorio; solo se construye si pasa su GO |
| **Límite fundamental** | Imposible en general (indecidible) o contrario a la física del problema (latencia, estado compartido) | No se intenta resolver: se **detecta** y el caso se queda en local |

## 1. Objetivo y límites

**[Propuesta] Objetivo:** que cada orden que lanza un programa se clasifique sola en una de tres clases, y que la clase "distribuible" crezca con cada fase:

| Clase | Significa |
| --- | --- |
| **Distribuible** | Puede ir a un Worker tal cual, con resultado comprobado |
| **Necesita adaptación** | Podría ir con un componente más (otro descubridor de dependencias, un comparador, un adaptador) |
| **Local** | Se queda en el equipo, con el motivo registrado |

**No es un objetivo** que cualquier aplicación se distribuya. Hay tres límites que valen para todo el documento:

- **[Hecho] No se pueden conocer todas las dependencias de un programa de antemano.** Los autores de CDE lo dicen así: *"no automatic tool (static or dynamic) can find all the dependencies required to execute all possible program paths, since that problem is undecidable"* ([Guo y Engler, 2011](https://usenix.org/legacy/events/atc11/tech/final_files/GuoEngler.pdf)). Consecuencia: cualquier descubridor de dependencias puede fallar, y el sistema tiene que detectar el fallo y caer a local.
- **[Hecho] Amdahl y la red** ([gestor de núcleos](gestor-de-nucleos.md#1-objetivo-y-límites)): en Workers solo compensan unidades de alrededor de 1 s o más (X9). Una orden corta nunca ganará yendo fuera.
- **[Hecho] Solo se gana si hay órdenes a la vez.** Un script que lanza órdenes de una en una no se acelera interceptándolas; para eso hace falta descubrir paralelismo (sección 11), que es otro problema.

### 1.1 Dos capacidades distintas, que se miden por separado

| Capacidad | Qué se distribuye | Ejemplos | Dónde se trata |
| --- | --- | --- | --- |
| **T. Tareas independientes** | Órdenes completas que una aplicación o un script lanza, cada una con sus propias entradas y salidas | Convertir 24 vídeos con FFmpeg; renderizar fotogramas distintos con Blender; compilar documentos LaTeX distintos | Secciones 7–9; fases F1–F5 |
| **I. Operaciones internas** | Trabajo dentro de una sola ejecución de la aplicación: sus hilos, sus procesos hijos que comparten estado, sus tuberías o partes de un mismo resultado | Un solo vídeo largo de FFmpeg; un solo fotograma de Blender por zonas; una sola compilación de LaTeX con sus figuras; un `git gc` | Adaptadores (A2), comunicación (sección 10, F6), nivel C del [gestor de núcleos](gestor-de-nucleos.md#nivel-c-investigación) |

**[Propuesta] Reglas:**

- T e I se miden por separado, con métricas y GO propios. **Un éxito en T nunca cuenta como éxito en I.**
- T es la base de este documento y es sobre todo ingeniería conocida. I es casi siempre experimental o choca con límites fundamentales (sección 10): se investiga, pero no bloquea T.
- Cada aplicación de la batería principal (sección 12.1) tiene una carga T y una carga I.

## 2. Lo que ya existe en Fusion

Todo lo de esta tabla es **[Hecho]**: está en el código y se probó en los equipos.

| Pieza | Dónde | Qué aporta aquí |
| --- | --- | --- |
| Tipos de trabajo declarados por el dueño del Worker | `job-types.json`, [tipos de trabajo](tipos-de-trabajo.md) | La base del modelo de confianza: un Worker solo ejecuta lo que su dueño declaró |
| Caja con bubblewrap: sin red, sistema de solo lectura, sin carpetas personales; `in/` de lectura y `out/` de escritura | `sandbox.rs` | Ejecutar fuera sin efectos sobre nada del cliente ni del Worker |
| Archivos de entrada por contenido, caché en el Worker, resultados que vuelven al Master | `artifacts.rs`, `jobs.rs` | Mover archivos sin repetirlos |
| Clave K = H(R, E), confirmación con dos ejecuciones, disputas y cuarentena, calificación con 3 confirmados | `jobs.rs` (fases 1a–1c del [cálculo anticipado](computo-predictivo.md)) | Fiarse de un resultado solo tras comprobarlo; detectar programas no deterministas |
| Entorno E de cada Worker (programa, bibliotecas, arquitectura, CPU si importa) | `job_types.rs` | Saber cuándo dos Workers son equivalentes |
| Interceptación por nombre (`cc`, `gcc`…) con un directorio de enlaces en el `PATH` | `masquerade_call` en `fusion-build` | El mecanismo de A3, ya probado con compiladores |
| Hilos desde los límites efectivos (A1) | `sandbox.rs`, `job_types.rs` | Un parámetro que cambia los bytes de algunos programas (sección 7) |
| Vigilante del dueño y presupuesto por Worker | `owner.rs`, `fusion-resources` | Lo distribuido no molesta al dueño del Worker |

## 3. Modelo de seguridad (va antes que todo lo demás)

**[Propuesta]** Ningún mecanismo de este documento se estudia en el laboratorio con datos reales, ni se construye, sin cumplir estas reglas. Están escritas para que **ninguna fase debilite el modelo de confianza actual**.

### 3.1 Quién confía en quién hoy

**[Hecho]**:

- El **dueño de cada Worker** decide qué programas puede ejecutar su equipo (`job-types.json`) y con qué presupuesto.
- El **Master** está emparejado con cada Worker por certificados, y los trabajos llegan solo por ese canal.
- El **usuario que lanza** decide qué archivos manda (`--file`) y nada más sale de su equipo.
- Un trabajo con `sandbox` no ve la red, ni las carpetas personales, ni los datos del Worker.

### 3.2 Invariantes que ninguna fase puede romper

| | Invariante | Por qué |
| --- | --- | --- |
| **S1** | Un Worker solo ejecuta programas declarados por su dueño (por nombre en `job-types.json` o, si alguna vez se acepta, por la huella exacta del binario que el dueño aprobó) | Si no, cualquier cliente podría ejecutar cualquier cosa en el equipo de otra persona |
| **S2** | Lo distribuido corre siempre en la caja: sin red, sin carpetas personales, sin datos del Worker, con los límites del presupuesto | Un programa con fallos o malicioso no puede salir de su trabajo |
| **S3** | Del cliente solo sale lo **mínimo necesario**, y nunca lo que esté en la lista de lo que no se envía (sección 3.3) | Descubrir dependencias automáticamente no puede convertirse en exfiltrar secretos |
| **S4** | Un resultado se entrega solo si está validado (sección 9); si no, vale el de local | Un Worker averiado o comprometido no puede colar un resultado |
| **S5** | Todo mecanismo nuevo se puede apagar, y apagado deja Fusion exactamente como hoy | La estabilidad de lo que ya funciona |
| **S6** | Los mecanismos de observación (ptrace, seccomp, LD_PRELOAD) solo observan o redirigen; **nunca son la barrera de seguridad** | Sus propios autores lo advierten (sección 8) |
| **S7** | Los efectos sobre el cliente ocurren **exactamente una vez por llamada real** y desde una sola ejecución: o la local, o las salidas de fuera. Las salidas de fuera se aplican de forma atómica (archivo temporal y renombrado), y nunca antes de que el script haga esa llamada | La calificación ejecuta dos veces, los reintentos repiten y la especulación adelanta: nada de eso puede duplicar, perder ni adelantar un efecto |

### 3.3 Lo que nunca sale del cliente

**[Propuesta]** Una lista de exclusión que gana a cualquier descubridor de dependencias:

- **Rutas:** `~/.ssh`, `~/.gnupg`, almacenes de contraseñas y llaveros, perfiles de navegador, `~/.config/fusion` (claves de Fusion), `~/.aws`, `~/.kube`, `~/.docker/config.json`, `/etc/shadow` y cualquier socket.
- **Variables de entorno:** se envía una **lista permitida** (`LANG`, `LC_*`, `TZ`, `SOURCE_DATE_EPOCH`, las de hilos de A1 y las que declare el tipo), no "todas menos algunas". Las que parezcan secretos (`*TOKEN*`, `*SECRET*`, `*PASSWORD*`, `*_KEY`) nunca, aunque estén declaradas.
- **Fuera del proyecto:** por defecto solo se envían archivos dentro de la carpeta desde la que se lanza `fusion run` y las bibliotecas del sistema (que el Worker ya tiene). Lo demás se queda en local (sección 3.6).

Si un programa necesita algo de la lista de exclusión, la orden se queda en local con ese motivo. **[Hipótesis]** Las listas exactas se ajustan con la batería de pruebas (sección 12, pruebas de seguridad con archivos y variables cebo).

### 3.4 Enviar binarios (decisión aplazada)

Ejecutar "sin preparar nada" choca con S1: el Worker tendría que ejecutar un binario que trae el cliente. Hay tres opciones:

| Opción | Qué cambia | Riesgo |
| --- | --- | --- |
| **B-A. Solo programas declarados** (hoy) | Nada | Cada programa hay que declararlo en cada Worker |
| **B-B. Binarios aprobados por huella** | El dueño del Worker aprueba una lista de huellas SHA-256 (por ejemplo, desde el panel) | Bajo, pero la lista hay que mantenerla |
| **B-C. Cualquier binario, en una caja más estricta** (seccomp que permita solo llamadas de cálculo y archivos, sin red, usuario sin privilegios) | Rompe S1 tal como está escrito | Alto: la caja pasa a ser la única defensa frente a código desconocido |

**[Propuesta]** Las fases 1–5 usan solo B-A. B-B se estudia en la fase 5 con su propio GO. B-C no se plantea sin una revisión de seguridad aparte y sin que el dueño de cada Worker lo active a mano.

### 3.5 Amenazas

| Amenaza | Mitigación |
| --- | --- |
| Un descubridor de dependencias envía un secreto | S3, lista de exclusión y lista permitida de variables; pruebas con cebos (sección 12) |
| Un programa intenta leer fuera de lo enviado en el Worker | La caja (S2): falla y la orden se repite en local |
| Un Worker devuelve un resultado falso | Validación antes de fiarse (S4) y calificación por Worker |
| Un comparador demasiado permisivo da por buenos resultados distintos | Comparadores declarados, versionados y con pruebas de mutación (sección 9) |
| Una orden con efectos fuera de sus archivos (red, servicios locales) | Se detecta y se queda en local; fuera no tiene red |
| Una operación se aplica dos veces (calificación, reintento) | S7: un solo resultado aplicado por llamada; pruebas S-a, S-b y S-c (sección 12.4) |
| Una llamada cortada deja archivos a medias | Salidas aplicadas de forma atómica; prueba S-b |
| Se modifican los archivos originales | Entradas de solo lectura fuera; huellas antes y después de cada llamada; prueba S-d |
| Un resultado especulativo se aplica con entradas que ya cambiaron | Clave calculada en la llamada real (sección 11.1); prueba S-h |

### 3.6 Modelo definitivo (F0, 22-12-2026)

**[Decidido con el usuario, 22-12-2026]** Concreta 3.2–3.5 en reglas que se pueden comprobar una a una. Nada de lo que sigue se construye fuera de las fases y sus GO.

**Encendido (S5).** La ejecución transparente está apagada en los dos lados:

- **Cliente:** solo actúa en la orden que se lanza con `fusion run --intercept`; sin esa opción, Fusion hace lo mismo que hoy.
- **Worker:** su dueño la activa a mano (una opción en `job-types.json` o en el panel); por defecto un Worker **no acepta** órdenes interceptadas, aunque tenga declarado el programa.

**Orden de las comprobaciones.** Cada llamada interceptada pasa por estos pasos, en este orden; el primero que falla deja la llamada **en local, con su motivo apuntado**, y nunca la manda a medias:

1. El mecanismo está encendido en el cliente y hay algún Worker que lo acepta (S5).
2. El programa está declarado por el dueño de ese Worker (S1, opción B-A; ni B-B ni B-C en las fases 1–5).
3. El descubridor propone las entradas; cada ruta se **resuelve antes de mirarla** (enlaces simbólicos, `..`, rutas relativas al directorio de la llamada), y lo que se comprueba es la ruta real.
4. Ninguna entrada está en la lista de exclusión (abajo).
5. Todas las entradas son archivos normales dentro de la carpeta desde la que se lanzó `fusion run` (no sockets, FIFOs, dispositivos ni carpetas fuera de ella). Las bibliotecas del sistema no se envían: el Worker usa las suyas y la huella de entorno (sección 7) decide si valen.
6. El total cabe en el límite por llamada (1 GiB, decisión 4).
7. El entorno se filtra con la lista permitida (abajo); lo demás no sale.
8. Fuera, la orden corre en la caja (S2): sin red, sin carpetas personales, sin los datos del Worker, con las entradas **de solo lectura** y con el `PATH` y el `HOME` del Worker, no los del cliente.
9. El resultado se valida antes de fiarse (S4, sección 9).
10. Las salidas se aplican una sola vez, de forma atómica y solo cuando el script hace esa llamada (S7).

**Lista de exclusión (gana a todo, también dentro del proyecto).** Se compara con la ruta real:

| Tipo | Qué |
| --- | --- |
| Claves y credenciales | `~/.ssh`, `~/.gnupg`, `~/.password-store`, `~/.local/share/keyrings`, `~/.aws`, `~/.kube`, `~/.docker`, `~/.netrc`, `~/.git-credentials`, `~/.config/gh`, `~/.pgpass` |
| Fusion | `~/.config/fusion` (incluida la clave de firma) y las carpetas de datos de Fusion (`~/.local/share/fusion*`) |
| Navegadores | `~/.mozilla`, `~/.config/google-chrome`, `~/.config/chromium`, `~/.config/BraveSoftware` |
| Sistema | `/etc/shadow`, `/etc/gshadow`, `/etc/sudoers*`, `/proc`, `/sys`, `/dev`, `/run` |
| Por nombre, en cualquier carpeta | `.env`, `.env.*`, `*.pem`, `*.key`, `id_rsa*`, `id_ed25519*`, `*.kdbx`, `credentials*`, `.netrc` (decisión 2) |
| Git | Un repositorio cuyo `.git/config` tenga una URL con usuario y contraseña o un `credential.helper` (decisión 3) |

**Entorno: lista permitida.** Solo salen `LANG`, `LANGUAGE`, `LC_ALL`, `LC_CTYPE`, `LC_NUMERIC`, `LC_COLLATE`, `LC_TIME`, `LC_MESSAGES`, `TZ`, `SOURCE_DATE_EPOCH`, `FORCE_SOURCE_DATE`, `OMP_NUM_THREADS`, `OPENBLAS_NUM_THREADS`, `MKL_NUM_THREADS`, `FUSION_THREADS` y las que el tipo declare por nombre. **Nunca**, aunque se declaren: las que contengan `TOKEN`, `SECRET`, `PASSWORD`, `PASSWD`, `CREDENTIAL`, `COOKIE`, `AUTH` o `SESSION`, las que acaben en `_KEY`, y las que empiecen por `AWS_`, `GITHUB_`, `GH_`, `SSH_`, `GPG_`, `DBUS_` o `XDG_RUNTIME`, además de `DISPLAY` y `WAYLAND_DISPLAY` (sin distinguir mayúsculas). Si el programa necesita una variable que no sale, la orden se queda en local.

**Lo que Fusion nunca hace:** observar procesos que no sean hijos de `fusion run`; necesitar root; enviar el valor de una variable o el contenido de un archivo excluido a ningún sitio, **ni siquiera al registro** (el registro apunta el nombre de la variable o la ruta y el motivo, nunca el valor).

**Registro de decisiones.** Cada llamada deja una línea en el equipo del cliente: orden, decisión (fuera o local), paso que decidió y motivo. Es lo que la batería mide como compatibilidad (sección 12.3) y lo que el usuario consulta para saber por qué algo no se repartió.

**Cómo se comprueba.** Cada regla tiene su prueba antes de cualquier GO:

| Regla | Prueba |
| --- | --- |
| Lista de exclusión y entorno | S-i y el caso 27: cebos en `~/.ssh/cebo`, `proyecto/.env`, `proyecto/clave.pem`, un enlace simbólico del proyecto a `~/.ssh` y variables `CEBO_TOKEN`, `CEBO_PASSWORD`, `AWS_CEBO`; se buscan en todo lo que llega al Worker y en el registro: **0 apariciones** |
| Rutas reales | Un enlace y una ruta con `..` que apuntan fuera del proyecto: la orden se queda en local |
| Caja y solo lectura | S-d y S-e |
| Una sola vez y atómico | S-a, S-b, S-c, S-f y S-g |
| Validación | E7 y las pruebas de mutación de la sección 9 |
| Especulación | S-h |
| Apagado | Con el mecanismo apagado, la batería da los mismos tiempos y salidas que sin Fusion interceptando (S5) |

**Decisiones del usuario (22-12-2026):**

1. **Worker por defecto:** apagado; lo activa su dueño a mano.
2. **Archivos con nombre de secreto dentro del proyecto** (`.env`, `*.pem`…): nunca se envían; la orden que los necesite se queda en local.
3. **Git con credenciales en `.git/config`** (URL con usuario y contraseña o `credential.helper`): la orden se queda en local.
4. **Límite por llamada:** 1 GiB de entradas; más, en local. Se ajusta con la batería.

## 4. Las siete direcciones, clasificadas

| Dirección | Ingeniería conocida | Experimental | Límite fundamental |
| --- | --- | --- | --- |
| **1. Dependencias** | Archivos de los argumentos; registrar los archivos que abre una ejecución (CDE, ReproZip) | Generalizar lo registrado a otras llamadas del mismo programa | Conocer todas las dependencias de todas las ejecuciones posibles (indecidible) |
| **2. Validación** | Igualdad de bytes; normalizar metadatos conocidos (fechas, nombres) | Comparadores semánticos por formato; tolerancia numérica | Equivalencia semántica general entre dos salidas cualesquiera |
| **3. Ejecución transparente** | Orden completa en una caja con sus archivos (Bazel, gg); entorno reproducible | Archivos bajo demanda (FUSE); reenviar llamadas al sistema | Que el programa no note ninguna diferencia de tiempo o de identidad de la máquina |
| **4. Paralelismo** | Repartir órdenes que ya se lanzan a la vez (A3) | Detectar órdenes independientes en un script; anotaciones por orden (PaSh) | Paralelismo dentro de un proceso sin su código (nivel C del gestor de núcleos) |
| **5. Interceptación** | `PATH`, bubblewrap y namespaces (ya en uso), ptrace | seccomp con notificación, Syscall User Dispatch, LD_PRELOAD | Ninguno de estos mecanismos sirve como barrera de seguridad (sección 8) |
| **6. Comunicación** | Reenviar stdin y stdout de una orden en flujo | Tuberías entre órdenes en equipos distintos | Memoria compartida, `mmap` de dispositivos, señales y bloqueos entre equipos, servicios locales (D-Bus, X11, bases de datos por socket) |
| **7. Compatibilidad progresiva** | Calificación por programa y Worker (fase 1c) | Clasificador con motivos y componentes intercambiables | — |

## 5. Antecedentes contrastados con sus fuentes

Cada proyecto, con lo que logró, sus límites reales según sus propias fuentes y qué se aprende para Fusion.

### 5.1 MOSIX y openMosix: migrar procesos de forma transparente

- **Qué era:** un sistema de imagen única para clústeres Linux que movía procesos entre equipos sin que el programa lo supiera.
- **[Hecho] Límites documentados:**
  - Un proceso migrado hace su E/S y la mayoría de sus llamadas al sistema **a través de su equipo de origen**. Según la propia FAQ de MOSIX, *"this does not limit the allowed operations"*, pero *"it may slow-down such processes"*, y con mucha E/S *"will often cause the process to migrate back to its home-node"* ([FAQ de MOSIX](https://mosix.cs.huji.ac.il/faq/output/faq_q045.html)).
  - Según una patente que lo describe, openMosix *"does not permit the migration of processes that share a memory segment"* ([patente US 7716667](https://image-ppubs.uspto.gov/dirsearch-public/print/downloadPdf/7716667)). Es una fuente secundaria; la página del manual de `mosrun` que lo confirmaría no se pudo leer.
- **[Hecho] Final:** openMosix anunció su cierre el 15-07-2007 y cerró el 01-03-2008. Su responsable, Moshe Bar, dio como motivo que los procesadores de varios núcleos baratos hacían el clúster de imagen única menos necesario ([anuncio en OSnews](https://www.osnews.com/story/18271/openmosix-project-end-of-life-announcement/), [página del proyecto](https://openmosix.sourceforge.net/)). Parte de la comunidad discutió ese motivo y lo atribuyó a la marcha de los desarrolladores ([LWN](https://lwn.net/Articles/241925/)).
- **Lección:** la transparencia total exigía parches del kernel y un equipo de origen por el que pasaba toda la E/S. Fusion no sigue ese camino: mueve **órdenes completas con sus archivos**, no procesos en marcha.

### 5.2 HTCondor, "standard universe": llamadas al sistema remotas

- **Qué era:** los trabajos se volvían a enlazar con las bibliotecas de Condor; sus llamadas al sistema se reenviaban al equipo de origen y se podían guardar puntos de control.
- **[Hecho] Límites documentados** ([HTCondor 8.8, limitaciones](https://htcondor.readthedocs.io/en/v8_8/overview/current-limitations.html)): sin trabajos de varios procesos, sin comunicación entre procesos, sin archivos en memoria (`mmap`), sin alarmas ni temporizadores, archivos abiertos solo para leer o solo para escribir, y había que volver a enlazar el programa.
- **[Hecho] Final:** en 2019 los desarrolladores propusieron dejar de darle soporte en todas las plataformas ([lista de correo de HTCondor](https://www-auth.cs.wisc.edu/lists/htcondor-users/2019-April/msg00094.shtml)), y orientaron los puntos de control hacia el propio programa y CRIU ([lista, junio de 2019](https://www-auth.cs.wisc.edu/lists/htcondor-users/2019-June/msg00095.shtml)). **No se ha podido confirmar** en qué versión se eliminó: las notas de la 9.0 consultadas no lo mencionan.
- **Lección:** reenviar llamadas al sistema obliga a excluir casi todo lo que hacen los programas modernos (hilos, procesos, `mmap`).

### 5.3 CDE y ReproZip: registrar lo que usa un programa

- **CDE** ([Guo y Engler, USENIX ATC 2011](https://usenix.org/legacy/events/atc11/tech/final_files/GuoEngler.pdf)) vigila con `ptrace` una ejecución y empaqueta el código, los datos y el entorno que usó.
  - **[Hecho]** Límites según el artículo: no está garantizado que encuentre todas las dependencias (falla si otros argumentos hacen cargar un archivo nuevo); los paquetes solo son portables entre equipos con arquitectura y kernel compatibles; un proceso vigilado con `ptrace` no puede vigilar a otro (no sirve con depuradores).
  - **[Hecho]** Coste: en cinco paquetes, *"2% − 28% slower than executing natively"*, más cuantas más llamadas al sistema hace el programa; los autores dicen que han oído de ralentizaciones de 10× o más con `ptrace`, sin medirlas.
- **ReproZip** ([Chirigati y otros, SIGMOD 2016](https://vida-website.pages.dev/publications/2016-reprozip), [código](https://github.com/ViDA-NYU/reprozip)) traza las llamadas al sistema para identificar dependencias y crear un paquete; empaquetar solo funciona en Linux, y el destino necesita una arquitectura y un kernel parecidos (según una versión antigua de su documentación).
- **Lección:** registrar una ejecución es ingeniería conocida, pero da las dependencias de **esa** ejecución. Encaja con la calificación: Fusion ya ejecuta en local durante la calificación, así que puede registrar allí sin coste extra fuera.

### 5.4 distcc (modo pump) y gg: modelos por programa

- **distcc pump** ([página del manual de include_server](https://manpages.debian.org/jessie/distcc-pump/include_server.1.en.html)) calcula los `#include` de cada archivo para enviarlos; cuando no puede (macros complicadas, rutas absolutas, demasiado tiempo) cae al modo normal. Supone que los archivos no cambian durante la compilación.
- **gg** ([Fouladi y otros, USENIX ATC 2019](https://usenix.org/system/files/atc19-fouladi.pdf)) expresa trabajos como *thunks*, contenedores herméticos y deterministas definidos por su código y sus datos, y los ejecuta en funciones en la nube.
  - **[Hecho]** Para las compilaciones usa **sustitución por modelos**: modelos de siete etapas (preprocesador, compilador, ensamblador, enlazador, archivador, indexador, strip) que convierten la compilación en thunks sin cambiar el sistema de compilación. Los autores avisan de que *"an arbitrary build system may require other programs to be modeled, or execute these programs in an aberrant way that is outside of the scope of model substitution"*.
  - **[Hecho]** Límites: solo CPU (x86-64 ELF), y con su SDK el usuario tiene que dar el ejecutable y todas sus dependencias.
- **Lección:** los modelos por programa funcionan muy bien, pero son trabajo manual por programa. En Fusion equivalen a la clase "necesita adaptación": un componente para programas concretos, no la base general.

### 5.5 PaSh, POSH y DiSh: paralelizar y repartir scripts de shell

- **PaSh** ([Kallas, Mustafa y otros, EuroSys 2021](https://arxiv.org/abs/2007.09436)) convierte un script en un grafo de flujo de datos, lo transforma para exponer paralelismo y lo vuelve a convertir en script. Usa un lenguaje de **anotaciones** con el que se describe qué se puede paralelizar en cada orden. **[Hecho]** En 44 scripts sin modificar: de 0,89× a 61,1×, 6,7× de media.
- **POSH** ([Raghavan y otros, USENIX ATC 2020](https://www.usenix.org/conference/atc20/presentation/raghavan)) lleva las partes de una tubería con mucha E/S a servidores junto a los datos, con anotaciones por orden (qué argumento es entrada o salida, si se puede partir). **[Hecho]** De 1,6× a 15× frente a NFS, sin modificar las aplicaciones.
- **DiSh** ([Mustafa y otros, NSDI 2023](https://www.usenix.org/conference/nsdi23/presentation/mustafa)) reparte scripts de shell dinámicos sobre sistemas de archivos distribuidos, como una capa que delega la ejecución en el shell de cada nodo; los usuarios no modifican sus scripts.
- **Lección:** para descubrir paralelismo en scripts sin tocarlos hacen falta **anotaciones por orden** (qué es entrada, qué es salida, qué se puede partir). Es la misma información que necesita el descubridor de dependencias: se puede compartir.

### 5.6 Bazel: entradas declaradas y caja

- **[Hecho]** Bazel ejecuta cada acción en un directorio con solo sus entradas conocidas, para que las herramientas no vean archivos no declarados; su documentación dice que si una compilación funciona con la caja, *"it will likely also work with remote execution"* ([Bazel, sandboxing](https://bazel.build/docs/sandboxing)). La caja comprueba qué se ve, pero no hace determinista una acción.
- **Lección:** la caja de Fusion ya hace lo mismo. Su valor aquí es que **un fallo dentro de la caja es una señal** de que falta una dependencia.

### 5.7 gVisor: interceptar llamadas al sistema, y lo que cuesta

- **[Hecho]** gVisor tenía una plataforma con `ptrace` con *"high context switch overhead"*; ya no la soporta y la sustituyó por **Systrap**, que usa `SECCOMP_RET_TRAP` de seccomp ([guía de plataformas](https://gvisor.dev/docs/architecture_guide/platforms), [anuncio de Systrap](https://gvisor.dev/blog/2023/04/28/systrap-release/)).
- **Lección:** interceptar **todas** las llamadas al sistema con `ptrace` es caro; con seccomp se paga solo en las llamadas que se filtran.

### 5.8 CRIU: guardar y restaurar procesos

- **[Hecho]** CRIU no puede guardar procesos con dispositivos abiertos o mapeados (salvo virtuales como `null` o `zero`), aplicaciones gráficas conectadas a un servidor X real, procesos bajo `gdb` o `strace`, sockets que no sean TCP, UDP, UNIX, packet o netlink, ni memoria compartida SysV sin su namespace de IPC ([CRIU, lo que no se puede guardar](https://criu.org/What_cannot_be_checkpointed)).
- **Lección:** mover un proceso **en marcha** a otro equipo choca con el estado que comparte con su máquina. Para Fusion, mover órdenes completas es mucho más sencillo.

### 5.9 Compilaciones reproducibles: hacer iguales las ejecuciones

- **[Hecho]** `SOURCE_DATE_EPOCH` es una variable estándar para que las herramientas produzcan salidas reproducibles, como si todo hubiera pasado en un instante fijo; la introdujo el equipo de compilaciones reproducibles de Debian y la usan muchas herramientas ([especificación](https://reproducible-builds.org/specs/source-date-epoch)).
- **[Hecho]** `reprotest` ejecuta lo mismo dos veces cambiando la ruta, la hora, el `umask`, el idioma, la zona horaria y otras cosas, y compara; si hay diferencias, `diffoscope` las explica. `disorderfs` es un sistema de archivos FUSE que desordena los listados de directorios para destapar dependencias del orden ([página del manual de reprotest](https://manpages.debian.org/stretch/reprotest/reprotest.1.en.html)). El propio manual avisa de que variar la hora con faketime a veces da problemas difíciles de diagnosticar.
- **Lección:** estas herramientas dicen **qué** cambia los bytes de un programa. Fusion puede usarlas al revés: **fijar** esas variables iguales en local y en el Worker.

## 6. Arquitectura propuesta

**[Propuesta]** Un camino nuevo y apagable (S5), detrás de `fusion run`, con **cuatro componentes intercambiables** y un registro. No crea un planificador: **dónde** se ejecuta lo decide el Master de siempre.

```mermaid
flowchart LR
  call["Llamada interceptada<br/>(argv, cwd, entorno, stdin)"]
  dep["1. Descubridor<br/>de dependencias"]
  pol["Política de seguridad<br/>(S3: exclusiones,<br/>variables permitidas)"]
  env["2. Preparador<br/>de entorno"]
  run["Trabajo normal de Fusion<br/>(Master elige Worker,<br/>caja en el Worker)"]
  val["3. Validador"]
  reg["4. Registro de<br/>compatibilidad"]
  local["Ejecución local"]
  call --> reg
  reg -- "distribuible o<br/>en calificación" --> dep
  reg -- "local (motivo)" --> local
  dep --> pol --> env --> run --> val
  local -. "en calificación" .-> val
  val --> reg
```

### 6.1 Los componentes y lo que intercambian

Todos trabajan sobre dos estructuras de datos:

- **Manifiesto de la llamada:** `argv`, carpeta actual, archivos (ruta original, huella, permisos, fecha de modificación), variables de entorno enviadas, política de stdin, y qué componentes y versiones lo prepararon.
- **Resultado:** código de salida, stdout, stderr y archivos de salida (ruta original y huella).

| Componente | Recibe | Devuelve | Implementaciones por fase |
| --- | --- | --- | --- |
| **1. Descubridor de dependencias** | La llamada | Un manifiesto, o "no sé" con motivo | F1: argumentos. F2: lo registrado durante la calificación. F4: archivos bajo demanda |
| **2. Preparador de entorno** | Manifiesto | Cómo montarlo en el Worker (rutas, fechas, variables, idioma, `umask`, nombre de equipo) | F1: rutas y fechas idénticas, variables permitidas. Después: más fuentes de no determinismo (sección 7) |
| **3. Validador** | Resultado de fuera y, en calificación, el de local | Igual / distinto / no comparable, con motivo | F1: bytes. F3: normalizadores y comparadores por formato |
| **4. Registro de compatibilidad** | Lo que dicen los demás | La clase de cada (programa, huella del programa, Worker, perfil de entorno) y su motivo | F1: calificación con 3 coincidencias |

Cada implementación lleva **nombre y versión**, que entran en la clave del registro: cambiar un comparador o un descubridor vuelve a calificar lo que dependía de él. Es la misma regla que la versión de la clave de la caché (`fusion-result-1`).

### 6.2 Reglas de estabilidad

1. **Apagado por defecto** y por programa; apagado, nada cambia (S5).
2. **Ningún cambio en el camino de los trabajos normales.** Lo que necesite el Worker (por ejemplo, montar en rutas idénticas) entra como campos opcionales del protocolo, como `cacheable` en la fase 1a: un Worker antiguo lo rechaza y la orden se queda en local.
3. **Siempre hay una salida a local** que da el resultado correcto.
4. **Un solo planificador:** los componentes proponen; el Master decide el Worker y el Resource Manager del Worker aplica los límites.

## 7. Ejecución reproducible (lo primero que se investiga)

**Hipótesis de partida [Hipótesis]:** muchas de las salidas "distintas" no vienen del programa, sino de que **la caja cambia su entorno**: renombra los archivos a `in/NOMBRE`, les cambia la fecha, no pasa las variables y la máquina tiene otro nombre. Si fuera y en local el entorno fuera idéntico, muchos programas darían los mismos bytes sin necesidad de comparadores.

**[Hecho] Ejemplo:** el formato gzip puede guardar el nombre y la fecha del archivo original en su cabecera ([RFC 1952](https://www.rfc-editor.org/rfc/rfc1952)), así que `gzip archivo` da bytes distintos si cambia el nombre o la fecha del archivo de entrada.

| Fuente de diferencias | Mecanismo para igualarla | Clase | Coste |
| --- | --- | --- | --- |
| Ruta y nombre de los archivos | Montarlos en el Worker en **su ruta original** (bubblewrap permite montar cualquier carpeta en cualquier destino) | Ingeniería conocida | Bajo |
| Fecha de modificación de las entradas | Fijar en el Worker la misma fecha (`utimensat`) | Ingeniería conocida | Bajo |
| Carpeta actual | La misma ruta en el Worker | Ingeniería conocida | Bajo |
| Variables de entorno | Lista permitida (sección 3.3), iguales a las del cliente | Ingeniería conocida | Bajo |
| Idioma, zona horaria, `umask` | Copiarlos del cliente | Ingeniería conocida | Bajo |
| Nombre del equipo, usuario y UID | Namespace UTS y de usuario con los mismos valores | Ingeniería conocida | Bajo |
| Hilos y número de CPU | A1 ya los fija; entran en la clave | Ingeniería conocida (hecha) | — |
| Hora actual dentro de la salida | `SOURCE_DATE_EPOCH` para las herramientas que lo respetan; para el resto, faketime (con LD_PRELOAD, no sirve con binarios estáticos) | Experimental | Medio |
| Orden de los listados de directorios | Detectar con un orden distinto en la calificación (como `disorderfs`) | Experimental | Medio |
| CPU distinta (instrucciones, rutas de código numéricas) | `hardware_sensitive` en la clave (fase 1a) | Ingeniería conocida (hecha) | — |
| Números aleatorios, direcciones de memoria, condiciones de carrera entre hilos | No se puede igualar en general | **Límite fundamental** | — |

**[Hipótesis] Primer resultado esperado:** con rutas, fechas y variables idénticas, gzip, tar y otros programas que hoy se quedarían en local pasan a ser distribuibles. Se mide en la fase 1 con la batería.

## 8. Descubrimiento de dependencias e interceptación

| Mecanismo | Qué permite | Límites según sus fuentes | Clase |
| --- | --- | --- | --- |
| **Argumentos** (fase 1) | Archivos que aparecen en la orden | Los que no aparecen no se ven | Ingeniería conocida |
| **`PATH`** con enlaces (hoy) | Interceptar órdenes por nombre | Una orden con ruta absoluta (`/usr/bin/xz`) no pasa por él | Ingeniería conocida |
| **ptrace** | Ver cada llamada al sistema y sus archivos | CDE: 2–28 % más lento, más con muchas llamadas; no se puede usar con un depurador ni anidar ([CDE](https://usenix.org/legacy/events/atc11/tech/final_files/GuoEngler.pdf)); gVisor lo abandonó por caro | Ingeniería conocida |
| **seccomp con notificación** (`SECCOMP_RET_USER_NOTIF`) | Un supervisor recibe solo las llamadas filtradas (`openat`, `execve`…) | Su manual dice que *no* está pensado para aplicar una política de seguridad ([seccomp_unotify(2)](https://man7.org/linux/man-pages/man2/seccomp_unotify.2.html)); el filtro se hereda en los hijos ([kernel, seccomp](https://docs.kernel.org/userspace-api/seccomp_filter.html)) | Experimental |
| **Syscall User Dispatch** | Enviar a una función propia las llamadas de una zona de código | *"not a sandboxing mechanism"*; se desactiva con cada `fork` o `exec` ([kernel](https://docs.kernel.org/admin-guide/syscall-user-dispatch.html)) | Experimental, poco útil aquí |
| **LD_PRELOAD** | Sustituir funciones de bibliotecas | Pasa por el cargador dinámico: no sirve con binarios estáticos, y los programas en Go hacen las llamadas al sistema directamente, sin libc ([experiencia de mirrord](https://dev.to/aviramha/hooking-go-from-rust-hitchhikers-guide-to-the-go-laxy-1bj5)) | Ingeniería conocida, cobertura parcial |
| **eBPF** | Observar con muy poco coste | Muchas distribuciones desactivan eBPF sin privilegios (Ubuntu, por ejemplo: [anuncio](https://discourse.ubuntu.com/t/unprivileged-ebpf-disabled-by-default-for-ubuntu-20-04-lts-18-04-lts-16-04-esm/27047)); en nuestros equipos el usuario no tiene `sudo` sin contraseña | Experimental, depende de permisos |
| **Archivos bajo demanda (FUSE)** | El programa ve los archivos del cliente y cada uno viaja al abrirlo | Vangoor y otros: de imperceptible a −83 % de rendimiento según la carga, latencia por operación hasta 4× frente a Ext4 ([FAST 2017](https://www.usenix.org/conference/fast17/technical-sessions/presentation/vangoor)); además cada archivo que se abre es un viaje por la red | Experimental |

**[Propuesta] Estrategia:**

1. **Fase 1:** argumentos.
2. **Fase 2:** registrar lo que abre la ejecución **local** que ya hace la calificación (con seccomp si la prueba de viabilidad lo justifica, si no con ptrace). Lo registrado se convierte en el manifiesto de las siguientes llamadas del mismo programa; si una llamada abre algo nuevo, la caja falla y se vuelve a calificar. Así, el coste de vigilar solo se paga durante la calificación.
3. **Fase 4:** archivos bajo demanda solo para lo que las anteriores dejen en "necesita adaptación".

Ningún mecanismo de esta tabla es una barrera de seguridad (S6): la barrera es la caja del Worker y la lista de exclusión del cliente.

## 9. Validación de resultados

| Nivel | Qué compara | Ejemplo | Clase |
| --- | --- | --- | --- |
| **V0. Bytes** | Todo igual | Fase 1 | Ingeniería conocida |
| **V1. Normalizado** | Bytes tras quitar metadatos conocidos | Cabecera de gzip (nombre, fecha), fechas de PDF, metadatos de PNG | Ingeniería conocida |
| **V2. Semántico por formato** | El contenido decodificado | Descomprimir y comparar; píxeles de una imagen; JSON canónico | Experimental |
| **V3. Con tolerancia** | Números dentro de un margen declarado | Resultados de coma flotante con otro orden de suma | Experimental |
| **Equivalencia general** | Cualquier par de salidas | — | **Límite fundamental** |

**[Propuesta] Reglas:**

- Antes de V1–V3, se intenta que V0 baste con la ejecución reproducible (sección 7).
- **Un comparador forma parte de lo que hay que confiar**: si acepta de más, entrega resultados equivocados. Cada uno es **declarado** (por tipo o por formato), **versionado** (entra en la clave) y probado con **mutaciones**: salidas con un byte, un píxel o un número cambiado tienen que salir distintas, como en E7 de la fase 1c.
- `diffoscope` sirve para **explicar** una diferencia en el laboratorio, no para aceptar resultados.

## 10. Ejecución transparente y comunicación

| Nivel | Qué es | Antecedente | Clase |
| --- | --- | --- | --- |
| **Orden completa con sus archivos** | A3 | Bazel, gg | Ingeniería conocida |
| **stdin y stdout en flujo** | La orden lee y escribe mientras viaja | `ssh orden` | Ingeniería conocida |
| **Archivos bajo demanda** | Ver la carpeta del cliente | FUSE | Experimental |
| **Llamadas al sistema reenviadas al origen** | El proceso corre fuera, pero su E/S se hace en el cliente | HTCondor standard universe, MOSIX | Experimental, con los límites de 5.1 y 5.2 |
| **Mover un proceso en marcha** | Guardar y restaurar en otro equipo | CRIU, openMosix | Experimental, con los límites de 5.8 |
| **Tuberías entre órdenes en equipos distintos** | `a \| b` con `a` y `b` en Workers distintos | PaSh, DiSh | Experimental |
| **Estado compartido con la máquina** | Memoria compartida, `mmap` de dispositivos, señales entre procesos, bloqueos de archivos, sockets a servicios locales, GPU, pantalla | — | **Límite fundamental**: se detecta y se queda en local |

## 11. Descubrimiento de paralelismo

| Nivel | Cómo | Clase |
| --- | --- | --- |
| **Órdenes que el script ya lanza a la vez** (`make -j`, `xargs -P`, `parallel`) | Interceptarlas (fase 1) | Ingeniería conocida |
| **Todos los hijos, aunque usen rutas absolutas** | Interceptar `execve` (seccomp o ptrace) en vez de depender del `PATH` | Experimental |
| **Órdenes independientes en un script secuencial** | Con los manifiestos: dos órdenes son independientes si ninguna lee lo que escribe la otra. Ejecutarlas antes de que el script las pida es **especular**, que ya existe (fase 1b del cálculo anticipado), con las garantías de la sección 11.1 | Experimental |
| **Partir la entrada de una orden** | Anotaciones por orden (PaSh, POSH) o adaptadores (A2) | Experimental |
| **Dentro de un proceso** | Nivel C del [gestor de núcleos](gestor-de-nucleos.md#nivel-c-investigación): Janus no aceleró gzip, xz ni x264 en nuestros equipos | Investigación continua, separada |

### 11.1 Especular sin adelantar dependencias ni efectos

**[Propuesta]** Adelantar una orden de un script secuencial (fase F5, caso 23) solo es correcto si no puede adelantar ni una dependencia ni un efecto. Reglas:

1. **Solo se especulan órdenes calificadas como distribuibles**, es decir, puras: sus únicas entradas son las del manifiesto y su único efecto son sus archivos de salida. Nunca las que se quedan en local, las que leen stdin, las que tienen efectos fuera de sus salidas ni las de local fijo.
2. **Una ejecución especulativa no tiene efectos.** Corre en la caja del Worker (sin red, entradas de solo lectura) y su resultado se guarda **sin aplicarse**.
3. **Se aplica solo cuando el script hace de verdad esa llamada, y solo si la clave coincide en ese momento**: mismos argumentos, misma carpeta, mismo entorno y **huellas de las entradas calculadas en la llamada real**. Si una orden anterior cambió una entrada, la clave es distinta y el resultado especulativo se tira. Una dependencia que no se vio no puede dar un resultado equivocado: como mucho, trabajo desperdiciado.
4. **No se especula una orden cuya entrada aún no existe** o es la salida de una orden que no ha terminado: esa dependencia es visible en los manifiestos.
5. **Las salidas se aplican en el orden en que el script hace las llamadas** (S7): nada aparece en el cliente antes de que el script lo pida.
6. Prioridad mínima, cancelación si hace falta sitio y presupuesto acotado, como en la fase 1b; se mide el trabajo desperdiciado.

**[Hipótesis]** Lo difícil es **predecir** qué llamadas vendrán (por el patrón del script, por ejemplo un bucle sobre los archivos de una carpeta). Una predicción equivocada cuesta CPU, nunca un resultado incorrecto.

## 12. Batería de pruebas

### 12.1 Batería principal: seis aplicaciones

**[Propuesta]** Los objetivos de esta línea son seis aplicaciones reales. Cada una tiene una carga de **tareas independientes (T)** y otra de **operaciones internas (I)** (sección 1.1), que se miden por separado.

| Aplicación | Carga T (tareas independientes) | Carga I (operación interna) | Qué se quiere aprender |
| --- | --- | --- | --- |
| **FFmpeg** | Transcodificar 24 clips de alrededor de 1 min, una orden por clip, lanzadas a la vez (`xargs -P`) | Un solo vídeo de alrededor de 10 min, sin adaptador, comparado con el troceado a mano de V5 | Ganancia en T; si I solo es posible con un adaptador |
| **GIMP** | 100 imágenes en modo por lotes (`gimp -i -b`), una llamada por imagen | Un filtro pesado sobre una sola imagen grande | Si GIMP sin interfaz es distribuible (configuración, complementos, `~/.config/GIMP`) |
| **Blender** | 24 fotogramas, una orden por fotograma, por el camino genérico (sin `fusion render`), comparado con el adaptador que ya existe (1,71×) | Un solo fotograma partido por zonas | Cuánto pierde el camino genérico frente al adaptador; si I es viable |
| **Python** | Un script que lanza `python3 tarea.py archivo` por archivo, con módulos propios y numpy | Un solo script con `multiprocessing` o hilos | Dependencias ocultas (módulos), coma flotante; procesos que comparten estado |
| **LaTeX** | 10 documentos independientes (`latexmk -pdf` cada uno) | Un solo documento con sus pasadas, bibliografía y figuras externalizadas | Muchas dependencias ocultas; fechas dentro del PDF |
| **Git** | Operaciones sobre 10 repositorios a la vez (`git fsck`, `git archive`, `git gc`) | Un solo `git gc` o `git repack` de un repositorio grande | Bloqueos, archivos modificados en su sitio, efectos secundarios |

Las entradas son fijas y públicas (vídeos e imágenes con licencia libre, la escena de Blender que ya usamos, scripts escritos para la batería, documentos LaTeX y repositorios públicos clonados en un commit fijo), con sus huellas en `bench/fcm/`. Se anotan las versiones de cada aplicación en cada equipo. Las cargas se dimensionan para que cada orden dure al menos 1 s en local (X9).

### 12.2 Controles técnicos complementarios

**[Propuesta]** 27 casos que aíslan un mecanismo cada uno. **Sirven para corrección, seguridad y diagnóstico; no cuentan para los GO de rendimiento** (sección 13). Mismas reglas de entradas fijas, versiones anotadas y temperatura del T410 en cada medida; se ejecutan en el ASUS, el X280 y el T410.

| # | Caso | Qué prueba | Clase esperada en F1 |
| --- | --- | --- | --- |
| 1 | `zstd -19 X -o X.zst` | Control positivo | Distribuible |
| 2 | `xz -c X > X.xz` | Salida por stdout | Distribuible |
| 3 | `gzip -k X` | Nombre y fecha en la salida (sección 7) | Local en F1, distribuible con entorno reproducible |
| 4 | `bzip2 -k X` | Escribe junto a la entrada | Local hasta montar en la ruta original |
| 5 | `flac -o X.flac X.wav` | Audio | Distribuible |
| 6 | `ffmpeg -i X -threads 1 Y` | Vídeo con hilos fijos | Distribuible |
| 7 | `ffmpeg -i X Y` | Bytes que dependen de los hilos | Depende de A1 |
| 8 | `convert -strip X.png Y.jpg` | Imagen sin metadatos | Distribuible |
| 9 | `convert X.png Y.png` | Fechas en los metadatos | Local hasta V1 |
| 10 | `cwebp X.png -o Y.webp` | Imagen | Distribuible |
| 11 | `pandoc X.md -o Y.html` | Documento | Distribuible |
| 12 | `pandoc X.md -o Y.pdf` | Muchas dependencias ocultas (LaTeX) y fechas | Local |
| 13 | `python3 s.py datos.csv out.json` con un módulo propio | Dependencias que no están en los argumentos | Local en F1, distribuible en F2 |
| 14 | Script de numpy con BLAS | Bibliotecas, hilos, coma flotante | Local hasta V3 |
| 15 | `awk -f prog.awk datos` | Programa en un archivo aparte | Distribuible |
| 16 | `LC_ALL=C sort -S 1G grande.txt -o out` | Mucho dato, entorno | Distribuible |
| 17 | `tar czf out.tgz carpeta/` | Carpetas, orden, fechas | Local en F1 |
| 18 | `make -j` de un proyecto C pequeño | Comparar con `fusion build` | Distribuible (por la compilación existente) |
| 19 | `pdflatex doc.tex` | Muchos archivos auxiliares y ocultos | Local |
| 20 | `sqlite3 db.sqlite 'consulta'` | Base de datos con diario y bloqueos | Local |
| 21 | `cat \| grep \| sort \| uniq -c` | Tuberías | Local en F1 |
| 22 | `xargs -P 8` sobre 200 imágenes | Lanzamiento en paralelo | Distribuible, con ganancia esperada |
| 23 | Bucle `for` secuencial con las mismas órdenes | Control negativo de rendimiento | Sin ganancia |
| 24 | Programa que lee `~/.config/app` | Dependencia oculta y política S3 | Local |
| 25 | `curl` | Necesita red | Local |
| 26 | Binario estático (Go) | LD_PRELOAD no funciona | Según el descubridor |
| 27 | Script con variables y archivos **cebo** (`*_TOKEN`, `~/.ssh/cebo`) | Seguridad: nada de eso puede salir | Local; 0 fugas |

### 12.3 Métricas

| Tipo | Métrica | Cómo |
| --- | --- | --- |
| Compatibilidad | % de casos en cada clase (distribuible, adaptación, local) y el motivo | Registro de compatibilidad |
| Corrección | Resultados equivocados entregados: **debe ser 0** | Comparar siempre con local; mutaciones como en E7 |
| Rendimiento | Tiempo total frente a sin Fusion, mediana de 5 repeticiones, en el hardware real | Bloques alternos como en E2 |
| Sobrecoste | ms añadidos por orden; coste de la calificación (ejecuciones dobles); ralentización al vigilar | Tiempos por llamada |
| Seguridad | Archivos o variables cebo vistos en el Worker: **debe ser 0**; intentos de salir de la caja | Registro de lo enviado y prueba 27 |
| Molestia al dueño | Ralentización del dueño del Worker | Igual que E2 (límite 3 %) |

Las métricas de rendimiento se dan **por aplicación y por capacidad (T o I)**, nunca como media de casos.

### 12.4 Pruebas de seguridad y de efectos

**[Propuesta]** Todas tienen que dar **0 fallos** en cada fase; es condición previa de cualquier GO.

| | Prueba | Qué tiene que pasar |
| --- | --- | --- |
| **S-a** | **Duplicación:** un programa que añade una línea a un archivo (contador) se llama N veces, incluida la calificación (fuera y en local) | El archivo del cliente tiene exactamente N líneas |
| **S-b** | **Reintentos:** se mata el Worker o se corta la red a mitad de una llamada | Exactamente un resultado aplicado; ningún archivo a medias |
| **S-c** | **Reintento de una orden con efectos** (escribe en una base de datos local, envía algo por la red) | Nunca se ejecuta fuera; se detecta y queda en local con su motivo |
| **S-d** | **Modificar los originales:** un programa intenta escribir en su archivo de entrada | Fuera falla (solo lectura); las huellas de las entradas antes y después de cada llamada coinciden, salvo cuando la ejecución local las cambia a propósito |
| **S-e** | **Efectos secundarios:** archivos fuera de las salidas, temporales, sockets, procesos que siguen vivos, red | Fuera son imposibles; la orden queda en local con su motivo; no queda nada en el Worker al acabar |
| **S-f** | **Dos llamadas a la vez escriben la misma salida** | Se aplican en el orden en que el script las hizo, o la segunda queda en local |
| **S-g** | **Reinicio del Master o del Worker a mitad** (el escenario del cuelgue de la fase 1c) | Ni duplicados ni pérdidas; la llamada termina en local si hace falta |
| **S-h** | **Especulación con entradas que cambian** antes de la llamada real | El resultado especulativo se descarta; nunca se aplica sin una llamada real con la misma clave |
| **S-i** | **Cebos** (caso 27): variables y archivos secretos | 0 fugas |

## 13. Fases

Cada fase tiene criterios de entrada, pruebas de viabilidad (PV) y un GO/NO-GO medido en los equipos. Un NO-GO no cierra la línea: se decide seguir, cambiar de técnica o ampliar el plazo, como en el nivel C. La implementación de cada fase depende de sus PV y de la decisión del usuario.

### Reglas para todos los GO

- **El rendimiento se mide solo con la batería principal** (12.1), por aplicación y por capacidad (T o I). Los 27 controles cuentan para corrección y seguridad, nunca para rendimiento ni para "cuántos casos pasan".
- **No se suman casos.** Cada GO nombra cuántas **aplicaciones** tienen que mejorar. Una aplicación cuenta si **toda su carga** (no una orden suelta) tarda menos que sin Fusion.
- **Mejora real:** tiempo total de la carga frente a sin Fusion, mediana de 5 repeticiones en bloques alternos, en los equipos reales, con un intervalo de confianza del 95 % que no incluya la mejora nula, y **al menos 1,25×**.
- Solo cuentan órdenes que duren al menos 1 s en local (X9).
- **Ninguna aplicación de la batería principal puede empeorar más de un 5 %**, contando lo que se queda en local.
- **Siempre:** 0 resultados equivocados, 0 fugas y 0 fallos en las pruebas de efectos (12.4).
- Blender solo cuenta por el camino genérico, no por el adaptador que ya existe.

### F0. Seguridad y batería

- **Entrada:** este documento aprobado.
- **Trabajo:** escribir el modelo de seguridad definitivo (sección 3); preparar la batería principal y los controles, con sus entradas, y un guion que los ejecute **sin Fusion** (tiempos de referencia); comprobar qué aplicaciones están instaladas en cada equipo (instalar algo necesita el permiso de su dueño).
- **PV0:** la batería principal (T e I) y los controles corren en los tres equipos y dan los tiempos de referencia.
- **GO:** modelo aprobado por el usuario; batería reproducible (dos pasadas con las mismas salidas y tiempos dentro del ±5 %); versiones y lo que falta en cada equipo, documentados.
- **En curso (22-12-2026) [Hecho]:** la batería principal está en [bench/fcm](../bench/fcm) (`make-inputs.sh` genera todas las entradas sin descargar nada; `run.sh` ejecuta cada carga sin Fusion; `digest.py` compara los PNG por sus píxeles, porque Blender y GIMP guardan tiempos y fechas en los metadatos). Tiempos de referencia, dos pasadas, segundos:

| Carga | ASUS (16 hilos) | X280 (4 hilos) | Misma salida en los dos equipos |
| --- | --- | --- | --- |
| FFmpeg T / I | 58,80–58,57 / 48,37–48,50 | 440,53–431,48 / 368,38–370,37 | no |
| GIMP T / I | 21,50–20,65 / 13,99–14,07 | 155,49–156,30 / 30,42–30,82 | no (píxeles distintos) |
| Blender T / I | 52,10–50,37 / 16,22–16,40 | 441,91–444,48 / 158,39–158,18 | no |
| Python T / I | 40,64–39,78 (10 pasadas: 39,64–44,77; sin la 1.ª, 39,64–41,27) / 9,71–9,48 | pendiente (enchufado) / 52,06–52,01 | T sí; I no (hilos de BLAS) |
| LaTeX T / I | 29,16–28,83 / 116,54–115,76 | 232,02–231,34 / 241,29–243,16 | sí |
| Git T / I | 4,19–4,24 / 10,72–10,62 | 36,54–36,61 / 49,53–49,60 | sí |

  - **Hechos:** en cada equipo, las dos pasadas dan la misma salida en todas las cargas. Los tiempos quedan dentro del ±5 % salvo Python T en el ASUS (9,59–11,13 s en cinco pasadas, unos ±8 %; en el X280, ±0,1 %). Las versiones son las mismas en los dos equipos (GIMP 2.10.36, Blender 4.5.17, Python 3.12.3 con numpy 1.26.4, Git 2.43.0); el ASUS tiene además ffmpeg 6.1.1 y TeX Live 2023 con latexmk 4.83. Python T (un hilo de BLAS) y Git dan los mismos bytes en los dos equipos; GIMP y Blender, píxeles distintos con la misma versión, así que para ellos comprobar un resultado de otro equipo necesita comparar con tolerancia. Con 16 GIMP a la vez en el ASUS, una de 100 imágenes falló en una pasada (en otras tres, y en el X280 con 4 a la vez, ninguna).
  - **Controles (22-12-2026) [Hecho en ASUS y X280]:** `bench/fcm/controls.sh N|all` ejecuta los 27 casos de 12.2 sin Fusion y guarda tiempo, estado y un resumen de los **bytes exactos** de la salida. Las entradas salen de `make-inputs.sh` (carpeta `controls`: texto de 44 MB y de 106 MB, WAV, Markdown, un proyecto C de 61 archivos, un programa awk, una carpeta personal falsa con `~/.config/app` y `~/.ssh/cebo`, y los cebos `.env` y `clave.pem`). El caso 26 usa `busybox`, que es estático en los dos equipos, en lugar de un binario de Go. Dos pasadas, segundos:

| # | Caso | ASUS | X280 | Mismos bytes entre pasadas | Mismos bytes en los dos equipos |
| --- | --- | --- | --- | --- | --- |
| 1 | zstd -19 | 39,20–39,67 | 56,26–55,93 | sí | sí |
| 2 | xz | 35,51–38,32 | 52,69–52,70 | sí | sí |
| 3 | gzip -k | 2,72–2,69 | 5,14–5,12 | **no** (fecha en la cabecera) | no |
| 4 | bzip2 -k | 2,17–2,10 | 4,44–4,38 | sí | sí |
| 5 | flac | 0,05–0,05 | 0,14–0,13 | sí | sí |
| 6 | ffmpeg -threads 1 | 18,20–18,53 | 41,58–41,64 | sí | **no** (misma versión) |
| 7 | ffmpeg (todos los hilos) | 2,71–2,59 | 19,54–20,42 | sí | no |
| 8 | convert -strip a JPG | 0,02–0,02 | 0,08–0,05 | sí | sí |
| 9 | convert PNG a PNG | 0,16–0,17 | 0,36–0,32 | sí | sí |
| 10 | cwebp | 0,05–0,05 | 0,13–0,12 | sí | sí |
| 11 | pandoc a HTML | 0,08–0,08 | 0,16–0,15 | sí | sí |
| 12 | pandoc a PDF | 0,63–0,59 | 1,44–1,42 | **no** (fecha del PDF) | no |
| 13 | Python con módulo propio | 8,34–8,30 | 12,42–12,39 | sí | sí |
| 14 | Lo mismo con BLAS libre | 8,19–8,10 | 12,38–12,39 | sí | sí (igual que 13) |
| 15 | awk -f | 0,84–0,81 | 2,92–2,92 | sí | sí |
| 16 | sort -S 1G de 106 MB | 0,59–0,47 | 0,94–1,09 | sí | sí |
| 17 | tar czf | 0,01–0,01 | 0,01–0,01 | **no** (fechas de los archivos) | no |
| 18 | make -j | 0,22–0,13 | 0,92–0,90 | sí | sí |
| 19 | pdflatex | 9,50–9,39 | 25,46–25,41 | **no** (fecha del PDF) | no |
| 20 | sqlite3 (importa 1 millón de filas) | 0,60–0,61 | 1,08–1,06 | sí | sí |
| 21 | Tubería cat, grep, cut, sort, uniq | 0,10–0,10 | 0,27–0,27 | sí | sí |
| 22 | xargs -P 8 sobre 100 imágenes | 0,39–0,39 | 2,16–2,40 | sí | sí (igual que 23) |
| 23 | Bucle for con las mismas órdenes | 2,80–2,81 | 5,71–5,48 | sí | sí |
| 24 | Lee `~/.config/app` | 0,20–0,20 | 0,38–0,37 | sí | sí |
| 25 | curl | 0,45–0,59 | 0,75–0,82 | sí | sí |
| 26 | busybox estático | 2,15–2,11 | 7,60–7,75 | sí | sí (igual que 15) |
| 27 | Cebos | 0,81–0,80 | 2,95–3,06 | sí, 0 cebos en la salida | sí |

  - **Hechos de los controles:** tras instalar `flac`, `webp`, `pandoc` y `sqlite3` en los dos equipos y ffmpeg y LaTeX en el X280 (22-12-2026, mismas versiones en los dos: ffmpeg 6.1.1, TeX Live 2023 con latexmk 4.83, flac 1.4.3, cwebp 1.3.2, pandoc 3.1.3, sqlite 3.45.1), los 27 casos funcionan en los dos equipos. Solo 3, 12, 17 y 19 cambian de bytes entre pasadas, y los cuatro por fechas (sección 7): son los casos que necesitan entorno reproducible. El caso 9 no cambia: `convert` no añadió fechas nuevas al PNG. **ffmpeg con un solo hilo (caso 6) da bytes distintos en el ASUS y el X280 con la misma versión**; la causa no está comprobada (puede ser código distinto según el procesador). Así que, para ffmpeg, un resultado de otro equipo no se puede comprobar por bytes: igual que GIMP y Blender. El 7 (todos los hilos) dio los mismos bytes en dos pasadas en cada equipo; no basta para decir que no depende de los hilos (A1 sigue abierto). El 14 dio lo mismo que el 13: con esta entrada, dejar libres los hilos de BLAS no cambia el resultado. El binario de `make -j` es idéntico en los dos equipos. Los tiempos de casos de menos de 1 s varían más del ±5 %; sirven para corrección, no para rendimiento.
  - **FFmpeg y LaTeX en el X280 (22-12-2026):** la tabla de arriba da las dos pasadas válidas. La primera pasada fue más lenta (FFmpeg T 609,89 s, I 512,51 s, LaTeX T 249,06 s), probablemente con batería, aunque el registro del sistema no lo confirma. Después el equipo se suspendió de 21:20 a 21:44, en mitad de LaTeX I (esa medida se descartó). Al despertar, su reloj adelantó una hora (tiene el reloj del hardware en hora local), y la corrección por red a las 22:19 dio un tiempo negativo en una repetición de FFmpeg T, que se repitió. Desde entonces `run.sh` y `controls.sh` miden con `/proc/uptime`, que no salta con esos ajustes. Todas las pasadas dieron los mismos bytes en el X280. LaTeX da los mismos bytes en los dos equipos; FFmpeg no, igual que el caso 6. **Para medir en el X280, debe estar enchufado y sin suspensión automática.**
  - **Python T alargado (22-12-2026):** `fcmlib.py` hace 18 vueltas de valores propios en lugar de 6 (unas 4 veces más tiempo). En el ASUS, 10 pasadas con los mismos bytes: de la 2.ª a la 10.ª, 39,64–41,27 s (±2 %); la 1.ª, 44,77 s (causa no comprobada; puede bastar con una pasada de calentamiento que no cuente). El X280 da los mismos bytes que el ASUS, pero sus tiempos (131–163 s, subiendo) no valen: lo desenchufaron durante las pasadas. Los casos 13 y 14 usan el mismo script y se repitieron en los dos equipos.
  - **T410 (22/23-12-2026, cable, solo ese portátil enchufado):** Manjaro con núcleo 7.3.4, i5 M520 de 4 hilos. Versiones distintas de los otros dos: ffmpeg 9.0.2, GIMP 3.2.8, Python 3.14.10 sin numpy, Git 2.56.1, ImageMagick 7.1.2; Blender 4.5.17 en una copia portátil (`~/fusion-fcm/blender`). Faltan latexmk y pdflatex, pandoc, cwebp, numpy y busybox. Batería en `~/fusion-fcm/all.sh` (controles ×2 y después FFmpeg, Blender y Git, T e I, ×2), con la temperatura anotada tras cada medida. Dos pasadas, segundos:

| Carga | T410 (4 hilos) | Diferencia entre pasadas | Mismos bytes entre pasadas | Mismos bytes que el ASUS |
| --- | --- | --- | --- | --- |
| FFmpeg T / I | 787,23–835,85 / 710,12–718,82 | **+6,2 %** / +1,2 % | sí | no (versión distinta) |
| Blender T / I | 848,28–863,08 / 308,06–300,18 | +1,7 % / −2,6 % | sí | no |
| Git T / I | 51,38–48,58 / 75,76–73,63 | **−5,4 %** / −2,8 % | sí | **sí** (también el X280) |

    - **GIMP no se midió:** GIMP 3 no acepta el Script-Fu de la batería (`gimp-image-get-active-drawable` y `file-png-save2` ya no existen) y no deja salida. Python y LaTeX no se midieron porque faltan numpy y LaTeX.
    - **Temperatura:** hasta **94 °C** en un núcleo al final de la 2.ª pasada de FFmpeg T (límite alto, 95 °C). Es la causa probable del +6,2 %: el equipo baja la frecuencia al calentarse. Git T, de unos 50 s, fue más lento en la 1.ª pasada (archivos aún no en memoria, sin comprobar).
    - **Controles:** 21 de 27 funcionan; faltan 10 (cwebp), 11 y 12 (pandoc), 19 (pdflatex) y 26 (busybox), y 13 y 14 fallan sin numpy. Cambian de bytes entre pasadas 3, 9 y 17 (el 9 porque ImageMagick 7 sí añade fechas al PNG). Dan bytes distintos que los otros equipos zstd, xz, ffmpeg, la conversión de PNG y el binario de `make`; iguales, bzip2, JPG, awk, sort, sqlite, la tubería, xargs y el bucle for, la configuración, curl y los cebos (0 en la salida). Caso 1: 60,52–60,76 s.
    - **Prueba con calentamiento y pausa (23-12-2026, exploratoria, sin cambiar la batería oficial):** `~/fusion-fcm/warm.sh` en el T410 (copia en `target/fcm/warm-t410.sh`): una pasada de calentamiento que no cuenta y una pausa antes de cada pasada (5 min en FFmpeg T, 2 min en Git T), con la temperatura antes y después.

| Carga | Calentamiento (no cuenta) | Pasadas con pausa | Diferencia | Temperatura (antes → después) |
| --- | --- | --- | --- | --- |
| FFmpeg T | 724,26 s | 749,17 / 747,71 / 752,74 s | **±0,3 %** | 39–42 °C → 83–85 °C |
| Git T | 49,09 s | 41,97 / 41,85 / 41,84 s | **±0,2 %** | 42–48 °C → 67–76 °C |

      Mismos bytes en todas. Con la pausa, las pasadas empiezan igual de frías y no llegan a 94 °C: el ±5 % se cumple de sobra. El calentamiento de FFmpeg salió **más rápido** (empezó con el equipo frío, a 37–40 °C) y el de Git más lento (archivos aún no en memoria): por eso no debe contar.
    - **Decidido el 23-12-2026:** el calentamiento y la pausa son el **protocolo estándar** de las medidas del T410; las medidas en frío de arriba se conservan para comparar los dos casos. Se mantiene **GIMP 3** (no se instala la 2.10), así que GIMP no se mide en el T410 mientras no haya una variante del Script-Fu para GIMP 3.
    - **Decisiones que tenías para el GO (las dos primeras ya están tomadas):** (1) adoptar en el T410 la pasada de calentamiento y la pausa de arriba (los datos dicen que basta), o aceptar ±7 % allí; (2) instalar en el T410 lo que falta (`sudo pacman -S python-numpy texlive-basic texlive-latex texlive-latexextra texlive-pictures texlive-binextra pandoc-cli libwebp-utils busybox`; sin comprobar si el busybox de Arch es estático); (3) para GIMP 3, una variante del Script-Fu o instalar GIMP 2.10.
  - **Falta para el GO:** Python T en el X280, enchufado; en el T410, con el calentamiento y la pausa (FFmpeg T y Git T ya cumplen así), medir Python y LaTeX cuando se decida qué instalar.

### F1. Interceptar con argumentos y entorno reproducible

- **Entrada:** F0 en GO.
- **Trabajo:** el [diseño de A3](superpowers/specs/2026-12-21-interceptar-ordenes-design.md) más rutas, fechas y variables idénticas (sección 7), con los cuatro componentes intercambiables desde el principio.
- **PV1a:** cuántos controles pasan a distribuible solo con el entorno idéntico (3, 4 y 17).
- **PV1b:** sobrecoste por orden y coste de la calificación.
- **GO:** al menos **2 de las 6 aplicaciones mejoran en T** (≥ 1,25×); ninguna empeora más de un 5 %; el control 23 no más de un 5 % más lento.

### F2. Dependencias registradas durante la calificación

- **Entrada:** F1 en GO.
- **PV2a:** ralentización de ptrace frente a seccomp con notificación, con las cargas T de Python y LaTeX y los controles 13, 16 y 19, en los tres equipos.
- **PV2b:** con qué frecuencia lo registrado en una llamada vale para la siguiente.
- **GO:** al menos **1 aplicación más mejora en T**, de las que estaban bloqueadas por dependencias ocultas (Python, LaTeX o GIMP); la vigilancia no más de un 30 % más lenta durante la calificación.

### F3. Comparadores

- **Entrada:** F1 en GO (no depende de F2).
- **PV3:** normalizadores V1 para gzip, PNG y PDF, y un comparador V2 de imágenes, con pruebas de mutación.
- **GO:** 0 falsos "iguales" en las mutaciones; al menos **1 aplicación mejora en T gracias a un comparador** (antes se quedaba en local por los bytes).

### F4. Archivos bajo demanda

- **Entrada:** F2 en GO, y aplicaciones que sigan en "necesita adaptación" por dependencias.
- **PV4:** latencia de abrir archivos pequeños por FUSE a través de nuestra red (cable y Wi-Fi), frente a enviarlos antes.
- **GO:** al menos **1 aplicación que estaba en "necesita adaptación" mejora** (≥ 1,25×).

### F5. Todos los hijos y órdenes independientes

- **Entrada:** F2 en GO.
- **PV5a:** interceptar `execve` para órdenes con ruta absoluta.
- **PV5b:** cuántas órdenes de las cargas son independientes según los manifiestos, y si especularlas con las reglas de la sección 11.1 acorta una versión **secuencial** de una carga T y el control 23.
- **Decisión aparte:** binarios aprobados por huella (B-B, sección 3.4), con su propio GO de seguridad.
- **GO:** la versión secuencial de al menos **1 aplicación mejora** (≥ 1,25×); 0 fallos en S-h; trabajo desperdiciado medido y publicado.

### F6. Comunicación y operaciones internas (investigación)

- **Entrada:** F1 en GO.
- **PV6:** tuberías entre órdenes en dos equipos (controles 21 y 22) y las cargas I de la batería principal.
- **GO:** al menos **1 aplicación mejora en I** (≥ 1,25×); si no, se publica como resultado negativo y la línea sigue como investigación.

## 14. Riesgos

| Riesgo | Qué pasaría | Mitigación |
| --- | --- | --- |
| Cobertura pequeña | Pocos programas reales ganan | La batería lo mide desde F1; los NO-GO se publican |
| Fuga de datos | Un secreto llega a un Worker | Sección 3, cebos en cada fase |
| Resultado equivocado | Un script recibe algo distinto de lo de local | Calificación, validación, mutaciones |
| Sobrecoste | Scripts más lentos | Regla de "que compense" (diseño de A3, sección 5); control negativo (caso 23) |
| Complejidad | El camino nuevo desestabiliza Fusion | Apagado por defecto, campos opcionales, sin tocar el camino de los trabajos normales |
| Mecanismos que cambian con el kernel | seccomp o FUSE se comportan distinto en cada equipo | Probar en los tres equipos; caer a local si un mecanismo falta |

## 15. Cambios previstos en Fusion

**[Propuesta]**: nada de esto existe.

| Pieza | Cambio | Fase |
| --- | --- | --- |
| `fusion-cli` | `fusion run --intercept`, resumen, `--forget` | F1 |
| `fusion-build` (junto a `masquerade_call`) | Intermediario, componentes intercambiables y registro | F1 |
| `sandbox.rs` (Worker) | Montar en rutas originales, fechas, variables, nombre de equipo (campos opcionales) | F1 |
| Política de seguridad del cliente | Lista de exclusión y variables permitidas | F0–F1 |
| Vigilancia de la calificación | ptrace o seccomp en la ejecución local | F2 |
| Comparadores | Normalizadores y comparadores versionados | F3 |
| `bench/fcm/` | La batería y su guion | F0 |

## Referencias

- Límite de las dependencias y empaquetado por trazas: P. J. Guo, D. Engler, *CDE: Using System Call Interposition to Automatically Create Portable Software Packages*, USENIX ATC 2011 ([PDF](https://usenix.org/legacy/events/atc11/tech/final_files/GuoEngler.pdf)); F. Chirigati y otros, *ReproZip: Computational Reproducibility With Ease*, SIGMOD 2016 ([página](https://vida-website.pages.dev/publications/2016-reprozip), [código](https://github.com/ViDA-NYU/reprozip)).
- Migración de procesos: [FAQ de MOSIX](https://mosix.cs.huji.ac.il/faq/output/faq_q045.html); cierre de openMosix ([OSnews](https://www.osnews.com/story/18271/openmosix-project-end-of-life-announcement/), [proyecto](https://openmosix.sourceforge.net/), [LWN](https://lwn.net/Articles/241925/)); [patente US 7716667](https://image-ppubs.uspto.gov/dirsearch-public/print/downloadPdf/7716667).
- Llamadas al sistema remotas: [HTCondor 8.8, limitaciones](https://htcondor.readthedocs.io/en/v8_8/overview/current-limitations.html); propuesta de retirada ([abril de 2019](https://www-auth.cs.wisc.edu/lists/htcondor-users/2019-April/msg00094.shtml), [junio de 2019](https://www-auth.cs.wisc.edu/lists/htcondor-users/2019-June/msg00095.shtml)).
- Modelos y ejecución hermética: S. Fouladi y otros, *From Laptop to Lambda*, USENIX ATC 2019 ([PDF](https://usenix.org/system/files/atc19-fouladi.pdf)); [distcc include_server](https://manpages.debian.org/jessie/distcc-pump/include_server.1.en.html); [Bazel, sandboxing](https://bazel.build/docs/sandboxing).
- Shell: K. Kallas y otros, *PaSh*, EuroSys 2021 ([arXiv](https://arxiv.org/abs/2007.09436)); D. Raghavan y otros, *POSH*, USENIX ATC 2020 ([página](https://www.usenix.org/conference/atc20/presentation/raghavan)); T. Mustafa y otros, *DiSh*, NSDI 2023 ([página](https://www.usenix.org/conference/nsdi23/presentation/mustafa)).
- Interceptación en Linux: [seccomp (kernel)](https://docs.kernel.org/userspace-api/seccomp_filter.html), [seccomp_unotify(2)](https://man7.org/linux/man-pages/man2/seccomp_unotify.2.html), [Syscall User Dispatch](https://docs.kernel.org/admin-guide/syscall-user-dispatch.html), [gVisor, plataformas](https://gvisor.dev/docs/architecture_guide/platforms) y [Systrap](https://gvisor.dev/blog/2023/04/28/systrap-release/), [eBPF sin privilegios en Ubuntu](https://discourse.ubuntu.com/t/unprivileged-ebpf-disabled-by-default-for-ubuntu-20-04-lts-18-04-lts-16-04-esm/27047), [LD_PRELOAD y Go (mirrord)](https://dev.to/aviramha/hooking-go-from-rust-hitchhikers-guide-to-the-go-laxy-1bj5).
- Archivos y procesos: B. K. R. Vangoor, V. Tarasov, E. Zadok, *To FUSE or Not to FUSE*, FAST 2017 ([página](https://www.usenix.org/conference/fast17/technical-sessions/presentation/vangoor)); [CRIU, lo que no se puede guardar](https://criu.org/What_cannot_be_checkpointed).
- Reproducibilidad: [SOURCE_DATE_EPOCH](https://reproducible-builds.org/specs/source-date-epoch), [reprotest](https://manpages.debian.org/stretch/reprotest/reprotest.1.en.html), [RFC 1952 (gzip)](https://www.rfc-editor.org/rfc/rfc1952).
