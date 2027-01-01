# Cómo crear un tipo de trabajo

*[English](en/job-types.md)*

Fusion no ejecuta lo que le pide el Master: ejecuta solo los **tipos de trabajo** que el dueño de cada Worker ha escrito en su archivo `job-types.json`. Un tipo de trabajo es un programa que ya está instalado en ese equipo y las reglas con las que Fusion lo puede arrancar. Así se puede usar Fusion con cualquier programa que funcione desde la terminal, sin cambiarlo.

## 1. Qué programas sirven

Fusion reparte bien un programa si:

1. **El trabajo se parte en trozos independientes:** fotogramas, archivos, tramos de un vídeo, rangos de números… Cada trozo se hace sin esperar a los demás.
2. **Funciona sin ventana:** lee archivos, escribe resultados y termina.
3. **Está instalado en cada Worker** que lo vaya a ejecutar.

No sirve para acelerar un solo programa que no se puede partir (un juego, el navegador) ni para programas interactivos. Si los trozos tienen que hablar entre sí mientras trabajan (MPI, Ray), mira los [servicios](servicios.md).

## 2. Dónde se escribe

En el Worker, en `job-types.json`, dentro de su carpeta de datos (por defecto `~/.local/share/fusion/`). Cada entrada es un tipo:

```json
{
  "comprimir": {
    "program": "/bin/sh",
    "fixed_args": ["-c", "xz -9 -c \"in/$1\" > \"out/$1.xz\"", "comprimir"],
    "allow_args": true,
    "files": true,
    "sandbox": true
  }
}
```

El Worker lee el archivo al arrancar: tras cambiarlo, hay que reiniciarlo. Antes, compruébalo con `fusion worker types`: dice si el archivo está bien escrito (y si no, en qué línea), y para cada tipo si está listo o quedaría apagado y por qué (el programa no existe, la caja no funciona en este equipo…), si va en la caja, qué versión anuncia y si es peligroso (por ejemplo, una shell a la que el Master puede dar cualquier orden). Si algún tipo quedaría apagado, termina con error. Si el archivo existe, sustituye a los tipos por defecto (`echo` y `sleep`).

**Claves que esta versión no conoce.** Un tipo con una clave desconocida, o con un `comparator` o un `adapter` que esta versión no conoce, queda apagado: el Worker arranca con los demás tipos, avisa al arrancar («el tipo de trabajo … queda apagado: clave(s) desconocida(s) …») y no lo anuncia al Master, que nunca le manda trabajos de ese tipo. Pasa con una errata (`"sandbx"`) y con un archivo escrito para un Fusion más nuevo. Nunca se ignora solo la clave: podría ser una regla más estricta, como la caja, y el tipo correría con menos garantías. Un valor equivocado en una clave conocida (`"files": 3`) sigue siendo un error del archivo entero. Los Workers 0.1.6 y anteriores no hacen esto: con una clave desconocida no arrancan.

## 3. Los campos

| Campo | Qué hace |
|---|---|
| `program` | Ruta absoluta del programa. Obligatorio. |
| `fixed_args` | Argumentos que van siempre delante de los del Master. |
| `allow_args` | `true`: el Master puede añadir argumentos. Por defecto, no. |
| `max_timeout_secs` | Tiempo máximo que admite este tipo. |
| `version` | Versión del programa, que se guarda con cada trabajo y que un trabajo puede exigir. |
| `idempotent` | `false` si repetirlo tras un fallo no es seguro: el Master no lo reintenta solo. |
| `files` | `true`: recibe archivos en `in/` (solo lectura) y devuelve lo que deje en `out/`. |
| `sandbox` | `true`: corre en una caja de bubblewrap (sección 5). `false`: sin caja, con acceso a todo lo de tu usuario. Dilo siempre: ver el aviso de la sección 5. |
| `read_only` | Con `sandbox`: carpetas que se ven dentro de la caja, en solo lectura y en la misma ruta (por ejemplo un entorno de Python en tu carpeta personal). Hasta 16; nunca una que contenga los datos del Worker. |
| `cacheable` | `true`: el Master puede reutilizar su resultado para la misma petición en un Worker con el mismo entorno, una vez que dos ejecuciones dieron la misma salida (ver [Cálculo anticipado](computo-predictivo.md)). Solo para un programa ELF con `sandbox` y `files` a `true`, sin adaptador y, salvo con `closed_root`, sin `read_only`. Se reutilizan los archivos de `out/`, no la salida de la consola. |
| `predict` | `true`: el Master puede calcular por adelantado, en el sitio libre de este equipo, lo que el historial dice que se va a pedir ([cálculo anticipado](computo-predictivo.md#fase-2-historial)). Solo con `cacheable`. |
| `closed_root` | `true`: dentro de la caja solo ve su programa, las bibliotecas que usa y las carpetas de `read_only`, no el resto del sistema. Con `cacheable`, todo eso entra en la clave del resultado (sección 5.1). Los Workers 0.1.8 y anteriores no conocen este campo y apagan el tipo que lo lleve. |
| `hardware_sensitive` | Con `cacheable`: su resultado depende de la CPU; solo comparten resultado Workers con el mismo modelo y flags de CPU. |
| `inner_threads` | Hilos para las bibliotecas que usa el programa (`OMP_NUM_THREADS`, `OPENBLAS_NUM_THREADS`, `MKL_NUM_THREADS`), como mucho los del trabajo; 1 o más. Para un programa que ya abre un proceso por CPU (un `multiprocessing.Pool` de Python): sin esto, cada proceso abriría tantos hilos como CPUs tiene el trabajo (en el T410, 5 veces más lento). `FUSION_THREADS` y `{threads}` siguen siendo los del trabajo; `nproc` lee `OMP_NUM_THREADS`, así que dentro del trabajo dice ese número. Con `cacheable`, forma parte de su entorno. Los Workers 0.1.6 y anteriores no arrancan con esta clave. |
| `comparator` | Con `cacheable`: cómo compara el Master dos resultados. `"png-pixels-1"`: dos PNG cuentan como iguales si sus píxeles decodificados son exactamente iguales, aunque cambien la compresión, los filtros, el entrelazado, el texto (`tEXt`, `zTXt`, `iTXt`) o la fecha (`tIME`); por ejemplo, la fecha y el tiempo de render que Blender escribe en cada PNG. Los demás bloques del PNG (gamma, perfil de color, tamaño físico…) sí cuentan, así que dos programas distintos que escriben los mismos píxeles no dan el mismo resultado (cada uno pone sus propios bloques). Sin tolerancia: un solo valor distinto ya es otro resultado. Un archivo que no es un PNG correcto, y cualquier otro archivo, se compara byte a byte. Lo decide siempre el Master, y los archivos guardados no se tocan. `"png-pixels-2"`: lo mismo, pero el texto también cuenta, salvo una lista cerrada de claves que cambian en cada ejecución (`Date`, `RenderTime` y los tiempos de Cycles de Blender, la clave estándar `Creation Time` y las `date:*` de ImageMagick); `tIME` sigue sin contar. El texto que puede tener significado (XMP, parámetros de un generador, `Frame` o `Camera` de Blender) se compara; el comprimido (`zTXt`, o `iTXt` comprimido), por sus bytes comprimidos, sin descomprimirlo (con el mismo programa y las mismas bibliotecas sale igual). El archivo entregado es el de una ejecución, con sus fechas, que nadie ha confirmado. `png-pixels-1` mantiene sus reglas, porque los resultados guardados dependen de ellas. Los Workers 0.1.6 y anteriores no conocen `png-pixels-2` y rechazan un tipo que lo pida. Sin `comparator`: byte a byte. |
| `adapter` | Un adaptador de Fusion para un programa concreto. Hoy, `"blender"` (ver el README) y `"mpi"` (ver [servicios.md](servicios.md)). |

## 4. Cómo llegan los argumentos

Fusion nunca usa una shell por su cuenta: arranca `program` con `fixed_args` y después los argumentos del Master, tal cual. Si necesitas tuberías o redirecciones, usa `/bin/sh -c "script"` como en el ejemplo. Entonces el último elemento de `fixed_args` (`"comprimir"`) es el `$0` del script, y los argumentos del Master son `$1`, `$2`… Ponlos siempre entre comillas (`"$1"`).

**Hilos:** `{threads}`, en cualquier argumento (fijo o del Master), se cambia por los hilos que el trabajo puede usar: sus CPUs dentro de su límite de CPU (`--cpus` o el presupuesto), al menos 1. Sirve para programas que solo se lo dejan decir por argumento: `"fixed_args": ["-T{threads}"]` para xz, o `-threads {threads}` delante del archivo de salida en ffmpeg. Los que leen `OMP_NUM_THREADS` o `OPENBLAS_NUM_THREADS` ya los reciben solos ([configuración](configuracion.md)). Si el programa ya reparte el trabajo en procesos, pon `"inner_threads": 1`: así no se multiplican los hilos. Fusion lo avisa solo: el Worker cuenta, cada 2 s, cuántos hilos del trabajo quieren CPU a la vez (trabajando o esperando turno), y si la mediana pasa del doble de sus CPU, el registro del trabajo (`fusion job logs`) dice «AVISO: N hilos de este trabajo querían CPU a la vez…» y propone `inner_threads`. Los Workers 0.1.6 y anteriores no lo cuentan.

**Cuidado:** un tipo con `/bin/sh`, `allow_args: true` y sin `fixed_args` deja al Master ejecutar lo que quiera en tu equipo. Escribe un script fijo y deja que el Master solo pase datos (nombres, números). Con `"sandbox": true`, aunque algo salga mal, el programa no ve tus carpetas personales ni tiene red.

## 5. La caja (`"sandbox": true`)

El programa corre con bubblewrap:

- sin red;
- con el sistema en solo lectura;
- sin ver las carpetas personales, `/root`, `/run`, `/var`, `/tmp`, `/mnt`, `/media`, `/srv`, los contadores de energía (`/sys/devices/virtual/powercap`, que delatan datos de otros programas) ni los datos del Worker;
- con `in/` en solo lectura y `out/` para escribir, en su directorio de trabajo, como fuera de la caja.

Su carpeta de instalación se ve en solo lectura (si el programa está suelto en una carpeta personal, en `~/.config`, en `~/.local` o en `~/.local/share`, donde están tus datos y las claves de Fusion, solo el archivo). Pon cada programa en una carpeta para él solo: el trabajo puede leer todo lo que haya en ella. Los límites de CPU, memoria y procesos del Worker siguen aplicándose dentro. Si el equipo no tiene bubblewrap, el tipo queda apagado y el Worker avisa al arrancar.

**Fusion comprueba la caja, no se fía de que arranque.** Al arrancar, y antes de cada trabajo con caja, el Worker mira desde dentro los espacios de nombres, los permisos, los montajes, los archivos abiertos y la red; al arrancar, además, intenta salir. Si algo la abre, no ejecuta el trabajo sin protección: el tipo queda apagado y dice por qué, y el trabajo espera a otro Worker sin gastar intentos. Si solo no se pudo mirar (un equipo muy cargado), el trabajo espera igual, y a la tercera vez seguida el tipo se apaga durante 10 minutos. Los tipos sin caja siguen. `fusion doctor` y `fusion worker types` lo enseñan. Pasar la comprobación quiere decir que la caja está puesta como se diseñó, no que sea imposible de romper. Con el Worker en marcha se repite, con los intentos de salir, si cambia `bubblewrap`, al volver de una suspensión y una vez al día (se mira cada 10 minutos si toca).

**Un tipo que no dice `"sandbox"`** funciona como siempre, sin caja, pero el Worker avisa al arrancar, y también `fusion worker types` y `fusion doctor`. Añade una de estas dos líneas:

- `"sandbox": true`: aislado, sin red y sin tus archivos. Pruébalo antes con `fusion worker types` y un trabajo.
- `"sandbox": false`: con acceso a todo lo de tu usuario, como hasta ahora.

**La versión siguiente apagará los tipos que no lo digan** (el Worker arrancará y los demás tipos seguirán). Fusion nunca cambia tu `job-types.json`. Los tipos con `adapter` ya usan la caja: no hay que añadir nada.

**Los límites también se prueban.** Al arrancar, y cuando se repite la comprobación de la caja, el Worker pasa a propósito los límites de memoria, procesos y CPU en un cgroup de prueba, y mira si el núcleo lo para. Un límite cuenta como aplicado solo si se escribió, se leyó con el mismo valor y su prueba pasó. Mientras corre un trabajo, comprueba además que está dentro de su cgroup.

- Un trabajo que pide `--memory`, `--cpus` o `--pids` va solo a los Workers que aplican ese límite. Los demás lo devuelven a la cola sin gastar intentos, **también con `--allow-unlimited`** (antes lo ejecutaban sin límite).
- Un trabajo que no pide límites corre donde siempre.
- `fusion job show` dice por qué espera, y `fusion doctor`, qué límites se aplican en ese equipo.

Úsala siempre que el programa reciba archivos de otros o no sea del todo de confianza. No la uses si el programa necesita red. Si necesita archivos de fuera de su carpeta de instalación, enséñaselos con `read_only`.

### 5.1 Raíz cerrada (`"closed_root": true`)

Sin ella, un trabajo ve todo el sistema en solo lectura. Para la seguridad basta, pero no para reutilizar resultados: la clave de un resultado cuenta el programa y sus bibliotecas, y no una letra de `/usr/share/fonts` o un ajuste de `/etc`. Si eso cambia, el resultado guardado se entregaría igual. Con la raíz cerrada, lo que no está en la clave no está en la caja.

```json
{
  "rotulo": {
    "program": "/usr/bin/convert",
    "allow_args": true,
    "files": true, "sandbox": true, "cacheable": true, "closed_root": true,
    "read_only": ["/etc/ImageMagick-6", "/usr/lib/x86_64-linux-gnu/ImageMagick-6.9.12", "/usr/share/fonts/truetype/dejavu"]
  },
  "calculo": {
    "program": "/usr/bin/python3",
    "fixed_args": ["/opt/calculo/calculo.py"], "allow_args": true,
    "files": true, "sandbox": true, "cacheable": true, "closed_root": true,
    "read_only": ["/usr/lib/python3.12", "/opt/calculo"]
  }
}
```

- **Qué ve:** el programa, sus bibliotecas, lo que pongas en `read_only` (carpetas o archivos), las bibliotecas que necesiten los programas y módulos que haya ahí dentro, y el idioma `C.UTF-8`. Además, `/proc` y `/dev`, que siguen siendo los del equipo: si el resultado depende de la CPU, pon también `hardware_sensitive`.
- **Qué fija:** `TZ=UTC0`, `PYTHONHASHSEED=0` y `SOURCE_DATE_EPOCH=315532800` (1-1-1980), y quita `FUSION_JOB_ID`. Así, un programa que por la fecha o el azar no se repetía puede reutilizarse.
- **Si cambia algo** de lo que ve (una actualización, un archivo tuyo), el Worker lo nota antes de cada trabajo y cada 20 segundos, calcula la clave otra vez y avisa al Master. No hay que reiniciar. Hasta entonces, el Master aún puede entregar un resultado anterior.
- **Si falta algo,** el programa falla o, algún programa raro, se queda esperando: pon siempre un `--timeout`. Para saber qué archivos usa: `strace -f -e trace=file programa …`, y pon sus carpetas en `read_only`.
- **Coste:** al arrancar, el Worker lee entero todo lo que el tipo ve. En el X280, 6,5 s para cuatro tipos (Python, ImageMagick, ffmpeg y gcc). Cada trabajo tarda lo mismo que sin ella, salvo programas con cientos de bibliotecas (ffmpeg, +0,1 s). No pongas carpetas que cambien solas.
- **Programa:** tiene que ser ELF. Para un script, pon su intérprete en `program` y el script en `fixed_args`. No vale con `adapter` ni en una red privada.
- **Con una ficha,** se elige al autorizarla: `fusion worker types add ficha.json --program … --read-only … --closed-root`.

## 6. Enviar trabajos (en el Master)

Un trabajo:

```bash
fusion job submit --file datos.txt comprimir datos.txt
fusion job show <id>
fusion job fetch <id> resultados/
```

`--file RUTA` lo pone en `in/` con su nombre; `--file RUTA=NOMBRE`, con otro nombre. Sin `--node`, el Master elige un Worker que tenga ese tipo.

Un lote, partido en trozos (`{first}` y `{last}` se cambian por cada trozo):

```bash
fusion job submit --range 0-119 --per 30 --file video.mp4 video {first} {last}
fusion batch show <lote>
fusion batch fetch <lote> partes/
fusion batch retry <lote>
fusion batch cancel <lote>
```

Cada Worker libre coge el siguiente trozo, y un trozo cuyo Worker se cae se reintenta (3 veces por defecto).

**`batch fetch` solo entrega lotes completos:** todos los trozos terminados y todos sus archivos enteros. Si falta algo, dice qué y no copia nada.
- `fusion batch retry <lote>` vuelve a poner en cola los trozos que fallaron, se cancelaron o perdieron sus archivos. Con `--check` lee además cada archivo entero y repite los trozos que tengan uno dañado.
- `fusion batch fetch <lote> --partial` copia lo que haya y avisa de lo que falta.
- Los archivos se guardan 7 días desde que termina el **último** trozo del lote.
- `fusion master forget` conserva los trozos que hizo ese Worker: sin ellos, el lote perdería resultados.
- Un lote de antes de esta versión, enviado antes de revocar y olvidar algún Worker, pudo perder trozos sin dejar rastro. Su tamaño sale como desconocido y solo se copia con `--partial`.
- Fusion comprueba que cada archivo es el que mandó el Worker, no que el Worker lo calculara bien.

**Varios trozos a la vez en un Worker:**
- Un trozo sin `--cpus` o sin `--memory` lleva `auto` en lo que falte (desde la versión siguiente a la 0.1.8): los primeros ocupan el Worker entero y los demás solo lo que usaron esos, así que caben varios. Con `--cpus all --memory all`, el Worker entero y uno cada vez, como antes.
- Con lo que necesita un trozo (por ejemplo `--cpus 1 --memory 256M`), cada Worker hace a la vez tantos como le quepan. Un Worker sin cgroups (`--allow-unlimited`) no los acepta, porque no puede aplicar esos límites.
- Con `"sandbox": true`, los archivos de entrada no se copian para cada trozo: el trozo ve el de la caché, en solo lectura. Sin caja se copian, y con muchos trozos y archivos grandes las copias pueden frenar el disco durante segundos.

Declara `"version"` en el tipo: se guarda con cada trabajo (`fusion job show` dice con qué versión se hizo). `fusion render` ya exige la misma versión de Blender a todos los trozos; para otros programas, `fusion job submit` aún no tiene esa opción, así que asegúrate de que todos los Workers tienen la misma versión.

## 7. Ejemplo completo: convertir un vídeo por tramos con ffmpeg

En cada Worker con ffmpeg:

```json
"video": {
  "program": "/bin/sh",
  "fixed_args": ["-c", "ffmpeg -loglevel error -ss \"$1\" -t $(( $2 - $1 + 1 )) -i in/video.mp4 -vf scale=320:-2 -c:v libx264 -preset veryfast \"out/parte_$(printf %05d \"$1\").mp4\"", "video"],
  "allow_args": true,
  "files": true,
  "sandbox": true
}
```

En el Master, un vídeo de 120 s en 4 tramos de 30 s, y después se juntan:

```bash
fusion job submit --range 0-119 --per 30 --file video.mp4 video {first} {last}
fusion batch fetch <lote> partes/
cd partes
for f in parte_*.mp4; do echo "file '$f'"; done > lista.txt
ffmpeg -f concat -safe 0 -i lista.txt -c copy junto.mp4
```

**`--per auto`:** si no sabes cuántos números poner en cada trozo, Fusion lo elige: trozos de unos 3 s según lo que tardaron los últimos lotes del mismo tipo, pero nunca menos de 4 trozos por hilo de los Workers conectados. La primera vez, sin historial, va de 1 en 1. Siempre dice qué eligió y por qué. Con unidades de 10 ms, en el ASUS y el T410, un lote de 2000 tardó 2,3 s en lugar de 35 s. Si cada número tarda segundos, elige 1, como sin `--per`.

**Memoria:** con `--memory all`, cada trabajo reserva toda la memoria del presupuesto del Worker, así que un Worker solo hace un trozo a la vez. Si no sabes cuánto necesita, no la pongas (es `auto`) y Fusion lo mide ([planificador](planificador.md#límites-automáticos)). Si lo sabes, para trozos pequeños de un solo hilo pide `--cpus 1 --memory 256M` (o lo que necesite el programa): así caben varios a la vez en cada Worker.

## 8. Fichas: partir y unir sin scripts (formato en pruebas)

El formato de las fichas **está en pruebas**: puede cambiar en la próxima versión, y entonces habrá que volver a autorizarlas. Para algo que tenga que durar, usar `job-types.json`.

Con `job-types.json`, partir el trabajo y juntar los resultados lo haces tú. Una **ficha** es un archivo `.json` que además dice eso. Fusion parte el trabajo, manda a cada trozo solo sus archivos y te deja el resultado ya unido. Una ficha no lleva scripts ni usa una shell: es una orden con huecos.

Esta reduce vídeos, uno por trozo. Guárdala como `video-achica.json`:

```json
{
  "format": 1,
  "name": "video-achica",
  "idempotent": true,
  "version": { "args": ["-version"], "line_starts": "ffmpeg version " },
  "params": [
    { "name": "video", "kind": "input", "ends_with": ".mp4" },
    { "name": "height", "kind": "choice", "of": ["480", "720", "1080"] }
  ],
  "command": [
    "-loglevel", "error", "-i", "{in}/{video}", "-vf", "scale=-2:{height}",
    "-c:v", "libx264", "-threads", "{threads}", "{out}/{video}"
  ],
  "outputs": { "files": 1 },
  "split": { "by": "files", "input": "video" },
  "collect": { "as": "folder" }
}
```

**En cada Worker**, su dueño la autoriza y reinicia el Worker:

```bash
fusion worker types add video-achica.json --program /usr/bin/ffmpeg
```

Enseña la orden exacta y pregunta antes de instalar. No admite shells ni intérpretes (`sh`, `python`, `awk`…): ejecutarían lo que mandase el Master. El programa corre siempre en la caja. Si alguien cambia luego un solo byte de la ficha, ese tipo queda apagado la próxima vez que arranque el Worker. `fusion worker types remove video-achica` la quita, también al reiniciarlo.

**Sin terminal en ese equipo**, lo mismo desde su propio panel (`http://127.0.0.1:50056/`), en **Tipos de trabajo**: lista lo que ese equipo sabe hacer y, de cada ficha de su carpeta `types.d`, si está autorizada aquí o por qué no funciona. «Autorizar…» pide la ruta del programa, el tiempo máximo, las carpetas que puede leer y si no se le enseña nada más del sistema; luego enseña la orden entera y la huella, igual que el terminal, y solo instala si dices que sí. «Quitar» saca la ficha y su autorización. El archivo de la ficha hay que dejarlo en `types.d` desde el equipo: el panel no sube nada.

**En el Master**, con ese mismo archivo:

```bash
fusion type import video-achica.json
fusion type list
fusion type run video-achica --input "video=mis vídeos/" --set height=720 --out pequeños
```

También desde el panel, en **Aplicaciones → Biblioteca de aplicaciones → Tus fichas** (sale cuando hay alguna guardada): enseña qué equipos tienen cada ficha, pide los valores, cuenta los trozos de cada equipo y guarda el resultado. Las rutas son las del equipo del Master y se escriben a mano. Va una ficha a la vez, con [límites automáticos](planificador.md#límites-automáticos); para poner otros, el terminal. Si el Master se reinicia a mitad, el lote sigue y se recoge con `fusion type collect`.

- `--input NOMBRE=ARCHIVO` se puede repetir. Una carpeta vale por los archivos que tiene justo dentro: no cuentan los ocultos, ni las subcarpetas, ni los que no acaben como pide la ficha. Los nombres pueden llevar letras, números, espacios y `. _ - ( ) & +`; con otro signo (una coma, por ejemplo), hay que cambiarles el nombre.
- Un nombre es siempre la última ficha importada con él. También se puede dar el archivo (`fusion type run video-achica.json …`): se usa ese, sin cambiar lo que significa el nombre.
- Si la ficha pide dos archivos, el que no se parte llega entero a cada trozo. Solo cuenta lo que el programa deja en `{out}`: lo que escribe en pantalla queda en el registro. En la caja, todos los equipos usan `LANG=C.UTF-8`, así que los decimales y el orden no cambian de uno a otro.
- `--set NOMBRE=VALOR` da los demás valores. `fusion type list` dice cuáles pide cada ficha.
- `--out` tiene que ser un nombre nuevo: Fusion no escribe encima de nada.
- `--per N`, solo si la ficha parte por números (`range`): cuántos van en cada trozo. Sin él, lo elige Fusion. `--cpus`, `--memory`, `--node`, `--at`, `--timeout` y `--retries` son como en `fusion job submit`.
- Ctrl+C deja de esperar, pero el lote sigue. Con `--no-wait`, en lugar de `--out`, ni siquiera espera. Luego se recoge con `fusion type collect <lote> pequeños`.
- **Muchos archivos pequeños:** sin poner límites ya es `--cpus auto --memory auto`. También vale `--cpus 1 --memory 512M` (lo que gaste el programa) si tus equipos aplican límites (sección 5): si ninguno lo hace, con cantidades fijas el lote se queda esperando. Con `--cpus all --memory all`, cada equipo hace un solo trozo a la vez (con `--node` se le mandan todos); sin poner nada ya es `auto`. Con 48 textos de 3 MB comprimidos entre dos equipos, 37 s en vez de 59–77 s.
- Solo se une un lote completo. Si falta un trozo, dice cuál, y no escribe nada.

**Las claves de la ficha:**

| Clave | Qué dice |
|---|---|
| `format`, `name` | `1`, y el nombre del tipo. |
| `idempotent` | `true` si repetir un trozo no es un problema. Con `false`, no se reintenta solo. |
| `version` | Con qué argumentos dice el programa su versión, y cómo empieza la línea que la lleva. Todos los trozos salen de la misma versión del programa solo si la tienes igual en todos los equipos: Fusion la guarda, no la iguala. |
| `params` | Los valores que se dan al lanzarla. `kind`: `input` (un archivo; `ends_with` opcional), `integer` (`min`, `max`, y `not_below` con el nombre de otro), `choice` (`of`: la lista) o `text` (`max` letras; solo letras, números y `. _ -`). |
| `command` | Los argumentos del programa. Huecos: `{in}`, `{out}`, `{threads}`, `{param}`, `{param+1}`, `{param:06}` (con ceros delante) y `{param:stem}` (sin la extensión). También dentro de un argumento: `-o={out}/{csv:stem}.txt`. Una llave que no sea un hueco no se puede escribir. |
| `outputs` | `{"files": 1}`: cuántos archivos deja cada trozo, o `{"files": "range"}`: uno por número. Si deja otra cantidad, el trozo falla. |
| `split` | `by`: `files` (un archivo por trozo, con `input`), `blocks` (un archivo en bloques de `mib` MiB, con `input`), `range` (números, con `first` y `last`) o `none`. |
| `collect` | `as`: `folder` (todos los resultados en una carpeta) o `concat` (uno detrás de otro en un archivo). `concat` solo vale si el formato lo aguanta: `zstd` y `gzip` sí, un `.mp4` no. |
| `requires_limits` | Opcional: `cpu`, `memory`, `processes`. El Worker solo la ofrece si aplica de verdad esos límites. |
| `cacheable` | Opcional: `true` si el programa da siempre los mismos bytes con lo mismo. Los trozos que un equipo ya hizo dos veces igual se entregan sin repetirlos (y hace falta que ese tipo tenga ya 3 resultados confirmados). Así, al añadir un vídeo a la carpeta solo se calcula ese. Cambiar la ficha, el programa o sus bibliotecas empieza de cero. |

Un lote usa una sola ficha. `fusion type run` usa siempre la del Master: un equipo con otra del mismo nombre no trabaja, y `fusion job show` dice por qué. Con `fusion job submit --range`, trabaja la que tengan más equipos. Si empatan (dos equipos, una cada uno), el lote espera unos segundos antes de elegir, por si se conecta otro que desempate; `fusion job show` lo dice mientras tanto. Pasado ese rato, elige una y sigue.

## 9. Límites que hay que saber

- `--file` y los lotes se lanzan en el equipo del Master: los archivos se leen allí.
- **Todos los trozos de un lote reciben todos sus archivos.** Para muchos archivos grandes, cada Worker se baja todos (una vez: luego los tiene en su caché). Para dar a cada trozo solo los suyos, usa una ficha (sección 8).
- 2 GiB por archivo y 4 GiB por trabajo; el Master guarda los archivos 7 días después de que acabe el trabajo.
- Solo CPU; la GPU llega en la Fase 8.

Para programas que se reparten ellos mismos entre varios equipos (un servidor y sus clientes, Ray, Dask…), mira los [servicios](servicios.md).
