# Compilación distribuida: diseño y algoritmos

*English: [en/distributed-compilation.md](en/distributed-compilation.md)*

Cómo compila Fusion C y C++ con caché, reparto entre equipos y compilación anticipada. Resultados medidos: [resultados-compilacion.md](resultados-compilacion.md).

## 0. Principios

1. **No suponer nada del hardware.** Fusion no tiene tablas de CPUs ni velocidades fijas: mide cada equipo con su propio compilador y lo ajusta mientras trabaja.
2. **Cualquier distribución Linux.** Solo usa interfaces del núcleo (`inotify`, cgroups v2, espacios de nombres) y del compilador (`gcc` o `clang`). Lo que falta se detecta y se explica.
3. **Nunca romper un build.** Ante cualquier fallo de Fusion, el compilador se ejecuta tal cual.
4. **Nunca dar un resultado incorrecto.** Un resultado guardado o hecho en otro equipo solo se usa si su huella coincide exactamente.
5. **El dueño de cada equipo no nota nada.** Todo trabajo para otros va en un cgroup con límites y en un sandbox.

## 1. Por qué este enfoque

Medido en el ASUS (Ryzen 7 260, 16 hilos) compilando 330 archivos de AWS-LC con `-O2 -g`:

| Medida | Valor |
|---|---|
| Build con 16 procesos | 16,9 s |
| CPU total | 48,5 s |
| Mediana por archivo | 81 ms |
| Archivo más lento (`bcm.c`) | **15,3 s** |
| Preprocesar todo, en paralelo | 0,73 s (4,3 %) |
| Código preprocesado → comprimido (zstd -1) | 143 MB → 19,6 MB |
| Archivos afectados al editar una cabecera | mediana 1; percentil 90: 21; máximo 326 |

- **Un build desde cero tiene dos límites que ningún reparto evita:** la potencia total de los equipos y el camino crítico (un archivo no se parte; aquí `bcm.c` marca 15,3 de los 16,9 s). Repartir ayuda cuando el equipo que compila es lento respecto a los demás, o cuando hay muchos archivos parecidos.
- **La espera sí se puede quitar:** no repitiendo trabajo (caché por contenido) y haciéndolo antes de que se pida (compilación anticipada).

Por eso Fusion combina **caché**, **reparto**, **compilación anticipada** y **preprocesado en otros equipos**.

## 2. Arquitectura

```text
 EQUIPO QUE COMPILA (cualquier nodo emparejado)          MASTER                 WORKERS
 ┌──────────────────────────────────────────┐          ┌──────────────┐       ┌───────────────┐
 │ fusion build -- make -j N                │          │ planificador │ mTLS  │ compile_unit  │
 │   PATH con cc, gcc, g++… → fusion cc     │  local   │ de unidades  │──────►│ sandbox +     │
 │   fusion cc: decide, preprocesa, huella  │◄────────►│ (sección 3.5)│◄──────│ cgroup        │
 │   caché local por contenido              │  o mTLS  │ almacén de   │       │ toolchain     │
 │ fusion watch: compilación anticipada     │          │ toolchains   │       │ en caché      │
 └──────────────────────────────────────────┘          └──────────────┘       └───────────────┘
```

- **`fusion build -- <comando>`** pone al principio del `PATH` unos enlaces llamados `cc`, `gcc`, `g++`, `c++`, `clang` y `clang++` (y los compiladores con versión en el nombre, como `gcc-12`) que apuntan a Fusion. Así funciona aunque el Makefile fije `CC = gcc`. En CMake se usa su lanzador: `-DCMAKE_C_COMPILER_LAUNCHER="fusion;cc"`. `--local` no reparte.
- **`fusion cc <compilador> <opciones>`** se ejecuta una vez por llamada al compilador: decide qué hacer (3.1), mira la caché y pide al Master dónde compilar.
- **Cualquier nodo emparejado puede lanzar builds**, no solo el Master, si el Master se lo permite (`fusion nodes allow-build <nodo>`).
- **El Master** es el único dueño de los huecos de los Workers: con varios builds a la vez, nadie reparte dos veces el mismo hueco.

## 3. Algoritmos

### 3.1 Qué hacer con cada llamada al compilador

| Caso | Ejemplos | Qué hace |
|---|---|---|
| **No compila un objeto** | enlazar, `-E`, `-S`, `-M`, `--version`, pruebas de `configure` sin `-c` | Ejecuta el compilador tal cual |
| **Produce archivos extra** | `--coverage`, `-fprofile-*`, `-fstack-usage`, `-gsplit-dwarf`, `-save-temps`, `-fdump-*` | Tal cual |
| **Carga código o archivos externos** | `-fplugin`, `-B`, `-specs`, `-wrapper`, `@archivo` | Tal cual |
| **Varios fuentes, entrada estándar, lenguaje desconocido** | `gcc -c a.c b.c`, `-` | Tal cual |
| **Compilación normal**: `-c`, un fuente C/C++ | `gcc -O2 -c foo.c -o foo.o` | Caché y reparto |

Las dependencias que pide el build (`-MD`, `-MMD`, `-MF`, `-MT`, `-MQ`, `-MP`) se generan siempre en el equipo, con el mismo nombre y contenido que generaría el compilador.

### 3.2 La huella de una unidad

Es el SHA-256 de:

1. La versión del formato de Fusion.
2. **El compilador:** el contenido del ejecutable (y de `cc1`, `cc1plus` y el ensamblador `as` en GCC: los sistemas actualizan `as` por su cuenta, y otra versión escribe otros objetos). Se calcula una vez y se recuerda por ruta, tamaño, fecha e inodo.
3. **Las opciones**, en orden, menos las que no cambian el `.o` (`-o`, el fuente, las de dependencias).
4. **El código preprocesado:** incluye todas las cabeceras expandidas, así que cualquier cambio en cualquier cabecera cambia la huella. `__DATE__` y `__TIME__` quedan expandidos.
5. **El directorio de trabajo**, si hay información de depuración (`-g`).
6. Las variables que cambian los mensajes del compilador (`LANG`, `LC_ALL`, `LC_MESSAGES`) y si van en color.

### 3.3 La caché

- En `~/.cache/fusion/cc` (o `FUSION_CACHE_DIR`). Una entrada por huella: el `.o` y los mensajes del compilador. Solo se guardan compilaciones correctas.
- Escritura atómica (archivo temporal y renombrado): varios procesos pueden escribir a la vez y un corte no deja entradas a medias.
- 5 GB como mucho (`FUSION_CACHE_SIZE`); se borra primero lo que más tiempo lleva sin usarse.
- `fusion cache stats` y `fusion cache clear`.

**Aciertos sin preprocesar (modo directo).** Preprocesar para calcular la huella es casi todo lo que cuesta un acierto. Por eso, tras preprocesar una unidad, Fusion guarda su *manifiesto*: qué archivos leyó, cómo los vio `stat` (dispositivo, inodo, tamaño, fecha y *ctime*), su SHA-256, la huella resultante y el `.d`. La próxima vez, si el mismo comando encuentra esos archivos igual (misma fecha o mismo contenido), la huella se conoce sin preprocesar.

- Ningún programa puede fijar el *ctime*, que cambia con cualquier escritura: el mismo estado es el mismo contenido.
- También se guarda qué nombres existen en cada directorio de búsqueda, para notar una cabecera nueva que tapa a otra.
- Cada clave guarda hasta 4 manifiestos, así que cambiar de rama y volver encuentra los resultados de antes.
- Las cabeceras del compilador (`/usr/include`…) valen solo por su fecha e inodo.
- **No hay manifiesto** si la unidad usa `__DATE__`, `__TIME__` o `__TIMESTAMP__`; si un archivo cambió justo antes de preprocesar (100 ms en sistemas de archivos locales con fechas al nanosegundo; 3 s en FAT, NFS, SMB, FUSE…); o con opciones que no se modelan (`--sysroot`, `-isysroot`, `-iprefix`, `-nostdinc`, `-I-`, `-Wp,…`, `-Xpreprocessor`).
- **Límite** (como el modo directo de ccache): no detecta una cabecera que solo buscaba un `__has_include` y aparece después.

**Modo depend: unidades nuevas sin preprocesar.** Una unidad que nunca se compiló en el equipo se compila directamente, y su lista de archivos sale del `.d` de esa misma compilación.

- Sin `.d` en el comando, Fusion añade uno propio que el build no ve.
- Con `-MMD`, compila con `-MD` (el objeto sale idéntico) y escribe el `.d` del build sin las cabeceras del sistema, con el mismo formato que GCC. Si no puede rehacerlo byte a byte, el `.d` lo escribe el preprocesador. No se aplica con `-MG`, `-nostdinc`, `--sysroot`, `-isysroot` o `-iprefix`.
- Solo para unidades sin manifiesto. Si la unidad ya se compiló y algo cambió, se preprocesa, para encontrar resultados guardados por su huella (como los de `fusion watch`).

### 3.4 Medir la velocidad sin suponer nada

1. **Calibración:** cada nodo compila una unidad de referencia que genera Fusion (código C sin `#include`, igual en cualquier distribución) y se anota su tiempo. Es la más rápida de hasta 5 ejecuciones. `fusion unit calibrate --node N` mide los dos lados y los compara.
2. **Ajuste continuo:** cada unidad compilada da una medida. Cada nodo tiene un **factor de velocidad** (segundos por unidad de referencia) que se ajusta con cada medida, dando más peso a lo reciente. Si el dueño empieza a usar el equipo, su factor sube solo. La calibración es solo un punto de partida.
3. **Coste de cada unidad:** si el archivo ya se compiló (misma ruta y opciones), su tiempo anterior; si no, se estima por tamaño con lo aprendido en el proyecto. El tamaño engaña: `bcm.c` ocupa 5 veces más que otros, pero tarda 190 veces más.
4. **Red:** latencia y velocidad por nodo, medidas en cada envío.

### 3.5 Reparto: tiempo estimado de fin

Para cada unidad `u` y cada nodo `n` con el compilador (incluido el propio equipo):

```text
libre(n)    = cuándo queda libre el primer hueco de n
envío(n,u)  = tamaño comprimido(u) ÷ velocidad(n) + latencia(n)      (0 en local)
compilar    = coste(u) × f(n)
vuelta(n,u) = tamaño estimado del .o ÷ velocidad(n)                  (0 en local)

fin(n) = max(ahora, libre(n)) + envío(n,u) + compilar + vuelta(n,u)
```

Se asigna al nodo con menor `fin(n)`, **aunque tenga que esperar un hueco**: esperar a un equipo rápido suele ser mejor que empezar en uno lento. Es el criterio clásico para planificar en línea con máquinas de distinta velocidad (el reparto óptimo es NP-difícil y `make` entrega las unidades de una en una).

Detalles (crate `fusion-scheduler`, sin red ni reloj, probado con una simulación):

- **Una cola por nodo**, ordenada de la unidad más larga a la más corta: una unidad cara que llega tarde no espera detrás de las baratas.
- **La unidad va donde termina antes lo último que ella toca:** ella misma y las unidades más cortas a las que adelanta.
- **Segundo build, unidades por adelantado:** desde el segundo build se conocen las unidades y su coste. Al empezar, las caras que hay que recompilar se lanzan enseguida; cuando `make` pide una, la **adopta** en vez de compilarla otra vez (un cerrojo por clave evita compilar dos veces).
- **Exploración:** un nodo con pocas medidas se evalúa como si pudiera ser hasta 2 veces más rápido, y ese margen baja con cada medida. Así una calibración mala se corrige.
- **Aprendizaje robusto:** cada medida cuenta como mucho el doble o la mitad de lo esperado; una unidad muy mal estimada apenas mueve el factor.
- **Red medida:** una regresión por mínimos cuadrados separa latencia y tiempo por byte.
- **Empates:** gana el equipo que compila, y después el nombre del nodo.
- **Copia de la rezagada:** al final del build, con un hueco libre, si una unidad en marcha acabaría antes en ese hueco (con un 20 % de margen), se lanza una copia; vale la primera. Como mucho una copia por unidad.
- **Fallos:** si un Worker falla o se desconecta, la unidad se coloca otra vez; si falla en dos, se compila en el equipo. Un Worker que falla su calibración o 3 unidades seguidas queda fuera 60 s. Si una unidad tarda más del triple de lo estimado más 10 s (más 1 s si lo estimado sale de una compilación anterior de esa unidad: en 2585 unidades medidas, la que más se pasó lo hizo en 0,19 s), se lanza una copia en el equipo. Un error del propio código se devuelve tal cual.
- **Varios builds a la vez:** primero las unidades que alguien espera, después las anticipadas.

En la simulación, desde el segundo build el resultado queda a menos de un 0,5 % de la cota inferior que ningún algoritmo puede batir.

**Cómo pasa una unidad por el Master:**

1. `fusion cc` preprocesa la unidad con `-fdirectives-only` y busca en la caché. En un build repartido **todas** las unidades van por este camino, también las que se compilan en el equipo, para que el resultado no dependa de dónde se compiló.
2. Una unidad que nunca se compiló se pregunta **antes** de preprocesarla (`ask`): si debe compilarse en el equipo, se compila en modo depend sin preprocesar; si va a un Worker, se pide el código (`send`).
3. Si no está en la caché, abre un canal con el Master. Si `fusion cc` se va (Ctrl+C), el Master cancela la unidad y libera su hueco.
4. La primera vez que el Master ve un compilador, lo empaqueta, lo calibra en el equipo y en los Workers que aceptan unidades (como mucho 30 s de espera).
5. El Master coloca la unidad. Si toca el propio equipo, responde `CompileHere`; si toca un Worker, le envía la unidad y devuelve el resultado, que se guarda en la caché.

Nada de esto rompe el build: un compilador que no es GCC, opciones que un Worker rechazaría o un Master que no responde en 5 s hacen que la unidad se compile en el equipo. `fusion build` propone el `-j` en `$FUSION_JOBS` (la suma de los huecos).

**Desglose de tiempos:** con `FUSION_TIMINGS=1`, `fusion build` reparte el tiempo de las unidades en preprocesar, caché, espera al Master, compilar en el equipo, compilar en un Worker y el resto (red y cola).

### 3.6 Compilación anticipada (`fusion watch`)

1. **Vigila** con `inotify` los directorios del proyecto (del último build).
2. **Espera** a que dejen de llegar cambios (1 s sin eventos; 3,25 s si envía árboles).
3. **Calcula las unidades afectadas** con el índice "cabecera → unidades que la usan".
4. **Las compila, la más larga primero**, en el equipo con `nice 19` y en los Workers con sus límites de siempre.
5. **Al lanzar el build**, una unidad que se está compilando en segundo plano no se repite: el build espera ese resultado. Si el archivo cambia mientras tanto, la tarea se cancela y se vuelve a encolar.
6. **Se para** con batería (salvo que se pida lo contrario) y mientras corre un `fusion build`.

Siempre es correcto: un resultado anticipado entra en la caché con su huella y solo se usa si coincide. En el peor caso se pierde CPU en segundo plano. Si el sistema se queda sin vigilancias de inotify, lo dice y explica cómo subir el límite.

**Desde los terminales de VS Code (experimental).** Con **Compilar por adelantado** encendido en el panel ([dashboard.md](dashboard.md), sección 4.10), nadie tiene que lanzar `fusion watch`: el primer compilador que se ejecuta en uno de esos terminales deja uno en marcha, que aprende de lo que compila `make`. Usa un núcleo, vigila los 4 últimos proyectos y termina tras 4 h sin compilar o al apagarlo. Medido en el ASUS (25-12-2026) con un archivo de 5 s: guardar, esperar 7 s y `make` pasa de 5,0 s a 0,04 s, con objetos idénticos a los de `gcc`. Si `make` se lanza justo al guardar, no se gana casi nada.

### 3.7 Preprocesar en otro equipo (árboles)

Cuando el equipo que compila es lento preprocesando, se envía el árbol de archivos de la unidad y el Worker preprocesa.

- **Cuándo:** en un build repartido, una unidad que ya se compiló (tiene manifiesto) y tiene algún archivo cambiado, por ejemplo tras un `git pull`. Solo si algún Worker acepta árboles.
- **Qué viaja:** los archivos que lista su manifiesto, con su contenido actual, comprimidos contra una referencia (las unidades de un proyecto comparten casi todas sus cabeceras), así que cada cabecera viaja una vez. Con Git, unos 4-5 KB por unidad.
- **En el Worker:** desempaqueta el árbol y ejecuta el preprocesador del equipo que compila (el mismo paquete) en el sandbox, en las mismas rutas. Devuelve el `.o`, el SHA-256 del código compilado, los archivos usados y el `.d`.
- **Mismo resultado o ninguno:** el Worker solo ve los archivos enviados y el paquete del compilador, así que puede encontrar menos archivos, nunca otros. Fusion comprueba que encontrar menos no cambia qué archivo toma cada `#include` ni qué responde cada `__has_include`; si podría cambiarlo, la unidad no se envía así. Si el Worker usó un archivo que no se envió, el resultado se descarta.
- **Más unidades en marcha:** con árboles, `fusion build` propone 1,5 veces las plazas.
- **Con `fusion watch`:** tras un `git pull`, las unidades afectadas se envían como árboles y se guardan con la clave del build, así que el build las encuentra sin preprocesar.
- **No hace:** la caché compartida del Master no guarda estas unidades y no se hacen copias de ellas.

## 4. Protocolo

Los nodos negocian la versión del protocolo; uno antiguo nunca recibe lo que no entiende.

- **`compile_unit`:** paquete del compilador, opciones, código comprimido (zstd) y prioridad (primer plano o anticipada). Resultado: `.o` comprimido, mensajes del compilador, código de salida y tiempo de compilación.
- **Datos grandes:** en trozos, sin el límite de 4 MB por mensaje de gRPC.
- **Desde el equipo del Master**, los builds hablan con él por un socket Unix (`build.sock`, permisos `0600`). **Desde otro nodo**, por el socket de su Worker (`worker-build.sock`), que reenvía por mTLS. El Master identifica al nodo por su certificado y mira si tiene permiso (`fusion nodes allow-build` / `deny-build`).
- **Paquete del compilador de otro nodo:** se sube una vez, en segundo plano (como mucho 1 GiB por paquete y 8 GiB en total). Mientras no llega, las unidades se compilan en el equipo.
- **Conexión propia para los builds:** el Worker abre una segunda conexión mTLS al Master solo para las unidades, para que los latidos y los trabajos no esperen detrás de megabytes en una red lenta.
- **Unidades comprimidas contra otra anterior:** quien envía marca una unidad como referencia (hasta 8 por emisor) y comprime las siguientes contra ella. Con Git, 640 KB pasan a 128 KB por unidad. Si el receptor perdió la referencia, la unidad se reenvía sola.
- **Velocidad de la red:** la mide el Master al recibir las unidades. **Baja rápido y sube despacio**, para notar enseguida una red que empeora.
- **Enviar o compilar aquí:** antes de enviar, el Worker del equipo que compila estima cuándo llegaría la unidad. Si tardaría más que compilarla en el equipo, la compila en el equipo (y cada 5 s envía una para seguir midiendo). Una ventana limita las unidades en vuelo (de 64 a 256). Lo que se compila en el equipo espera turno: tantos como hilos (uno menos en el equipo del Master).
- **Quién puede ayudar:** un Worker en la máquina del Master no recibe unidades de los builds del propio Master. Cada Worker anuncia cuántas unidades compila a la vez.
- **Caché compartida en el Master** (`shared-cache/`, 2 GiB): guarda los resultados de los Workers con una huella que calcula él mismo, así que ningún cliente puede envenenarla. Una unidad que ya compiló cualquier equipo vuelve al momento.
- **Comprobación por muestreo:** 1 de cada 32 unidades que llegan de otro equipo o de la caché del Master se compila también en el equipo del build y se comparan los objetos (`FUSION_VERIFY=N` cambia la proporción; `0`, nunca; `1`, todas). Si difieren, se usa el de este equipo y el Master **aparta de compilar** al que devolvió el malo: no le da más unidades (sí trabajos), rechaza las que tenía a medias y borra de su caché compartida todo lo que hizo; este equipo borra de la suya lo que recibió de él sin comprobar.
  - **Antes de darle trabajo:** el objeto de la unidad de calibración de cada Worker se compara con el del Master, una vez desde que arranca el Master y otra al readmitirlo. Un equipo que falla siempre queda fuera sin haber recibido ninguna unidad de un build. Solo en los builds del propio Master: del compilador de otro equipo no tiene con qué comparar. Probado el 31-12-2026 con el X280 averiado a propósito: apartado en la calibración, 0 unidades para él y Git compilado bien a la primera, dos builds seguidos. Falta repetirlo con el X280 sano, para ver que no lo aparta.
  - **Qué hacer:** el resumen del build lo dice y cuenta cuántos objetos de ese equipo entraron sin comprobar. Si hay alguno, borra lo compilado (`make clean`) y repite. Para readmitir al equipo, «Administrar equipos» en el panel o `fusion nodes allow-compile <nodo>` en el Master; se guarda y sobrevive a reinicios.
  - **Para no culpar a un equipo sano:** antes de avisar, la unidad se compila aquí otra vez. Si este equipo no repite su propio objeto (con `-flto`, GCC pone nombres al azar), no se culpa a nadie. Con `-mtune=native` no se compara, porque cada equipo ordena el código para su CPU.
  - **Límite:** descubre equipos averiados, no garantiza cada objeto. A un equipo que falla a veces, o siempre pero en un build lanzado desde otro equipo, se le cuelan objetos antes del primer aviso (de media unos 31 si falla siempre), y con `-flto` o `-mtune=native` no se le descubre. Un equipo con permiso para lanzar builds también puede hacer que se aparte a otro.
- **`Capacity`:** cuántas unidades pueden compilar a la vez el equipo y sus ayudantes; `fusion build` lo pasa en `$FUSION_JOBS`.

## 5. El mismo compilador en todos los nodos

- **`fusion toolchain pack`** empaqueta el compilador del equipo que compila: el driver, `cc1`/`cc1plus`, `as` (GCC) o `clang`, sus bibliotecas, **el cargador dinámico y la glibc**. Sin cabeceras: el código llega preprocesado.
- **En el Worker** se ejecuta con ese paquete como raíz, así que funciona aunque el Worker tenga otra glibc o musl. Solo se comparte el núcleo.
- **Sandbox:** bubblewrap sin red, raíz de solo lectura, un único directorio temporal, sin `/proc`, dentro del cgroup del trabajo. Al arrancar, el Worker prueba un sandbox igual que el de una unidad real.
- **Sin espacios de nombres de usuario** (núcleos endurecidos, algunos contenedores): el Worker lo explica y no acepta unidades.
- **Arquitectura:** un Worker de otra arquitectura rechaza el paquete con un mensaje claro.
- **Activación:** el dueño del Worker lo activa marcando «Ayudar a compilar» en su panel, o con `fusion worker join --compile-units`.
- **Preprocesar para otro equipo:** con `-E -fdirectives-only` (resuelve los `#include` pero no expande las macros) y compilando con `-fpreprocessed -fdirectives-only`, el código máquina y la información de depuración son los mismos que al compilar el fuente. Con `-g`, GCC anota `-fdirectives-only` entre las opciones usadas (GCC 12 y anteriores también en `DW_AT_producer`).
- **Siempre en el equipo:** las unidades con `-g3` y las que piden código para la CPU del equipo (`-march=native`, `-mcpu=native`), porque otro equipo compilaría para la suya.

## 6. Requisitos por distribución

| Requisito | Para qué | Si falta |
|---|---|---|
| `gcc` o `clang` | Compilar | No hay nada que compilar |
| `inotify` | Compilación anticipada | Sin anticipación; caché y reparto funcionan |
| cgroups v2 y systemd | Límites en los Workers | El Worker lo avisa; sin límites solo con `--allow-unlimited` |
| bubblewrap y espacios de nombres de usuario | Sandbox | Ese Worker no recibe unidades |
| Misma arquitectura que el paquete | Unidades remotas | Ese Worker no recibe unidades de ese paquete |

La CI compila Fusion y pasa todos los tests, sandbox incluido, en Debian, Ubuntu, Fedora, Arch, openSUSE y Alpine.

## 7. Seguridad

- Las unidades de compilación son **opcionales** (`--compile-units`). El Worker comprueba cada unidad: solo opciones del compilador, ninguna que nombre archivos, cargue código (`-fplugin`, `-B`, `-specs`, `@archivo`) o escriba salidas extra.
- **Lanzar builds desde un nodo que no es el Master** requiere permiso en el Master (`fusion nodes allow-build <nodo>`).
- **Unidades remotas:** sandbox sin red, cgroup con límites y usuario sin privilegios.
- **Paquetes del compilador:** se verifican por SHA-256 y solo se aceptan del Master emparejado.
- **La caché local** es del usuario (`0700`) y una entrada solo se usa si su huella coincide.
- **Confidencialidad:** el Worker que compila una unidad puede leer su código. Activa `--compile-units` solo en equipos de confianza.

## 8. Banco de pruebas

`bench/bench.sh` mide Git (muchos archivos parecidos) y AWS-LC (dominado por un archivo gigante) desde cero y tras `make clean`, con y sin caché, y repartido si hay Master, con el desglose de `FUSION_TIMINGS=1`. Cada ejecución repartida cambia una cabecera común para que la caché compartida no tape la medida. `bench/net-battery.sh` compara Wi-Fi y cable entre dos equipos. Falta repetir el historial real de un proyecto (commit a commit).

## 9. Riesgos

| Riesgo | Qué lo evita |
|---|---|
| Reutilizar un `.o` incorrecto | Huella con el código preprocesado, el compilador y las opciones; tests de "cambio de cabecera" |
| La anticipación molesta al usuario | `nice 19`, pausa con batería y mientras corre un build |
| Proyectos con un archivo gigante | Solo lo resuelven la caché y la anticipación; el banco de pruebas lo muestra |
| Un sistema sin sandbox | Se detecta y se explica; ese Worker no recibe unidades |
| Muchos archivos vigilados | Se detecta el límite de `inotify` y se explica cómo subirlo |
