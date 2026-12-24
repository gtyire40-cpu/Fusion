# Tipos de trabajo ampliables: fichas de datos (Fase 7, especificación)

**Estado:** revisada y aceptada por el usuario el 24-12-2026, con los cambios que pidió ya escritos aquí. El orden con [la alta disponibilidad del Master](2026-12-24-alta-disponibilidad-master-design.md) (S3) también está aceptado. **Nada implementado.**

**[Hecho]** = comprobado leyendo el código o probándolo. Lo demás es propuesta.

## 1. Para qué

Añadir un tipo de trabajo nuevo (convertir vídeo, comprimir, procesar datos…) **sin cambiar el código de Fusion**, sin perder lo que protege a los Workers y sin que un equipo con otra versión se rompa.

**Se da por bueno si:**

1. Dos tipos nuevos, compresión por bloques y vídeo por tramos, se añaden sin tocar `crates/`.
2. Un Worker con la ficha de Blender atiende a `fusion render` **sin cambiar la orden ni su interfaz**, con los mismos píxeles.
3. Un Worker solo ejecuta lo que su dueño ha autorizado, tal como lo autorizó.
4. Si el aislamiento no funciona de verdad, el trabajo se rechaza.

**Sería un fracaso aunque funcione:** que una ficha pudiera ejecutar algo que el dueño no vio; que el formato acabara siendo un lenguaje de programación; que un error de una ficha tirara el Worker.

**Fuera:** GPU, Storage Manager, NFS/SSHFS, interceptar órdenes ([A3](2026-12-21-interceptar-ordenes-design.md)). **MPI, Ray, la compilación, los comparadores y la revisión de escenas de Blender siguen en Rust**: no se fuerzan dentro de las fichas.

### Decidido por el usuario (24-12-2026)

| Tema | Decisión |
| --- | --- |
| Fichas de datos | Sí, con validación estricta, contratos explícitos, autorización del dueño, compatibilidad y rechazo seguro |
| Caja | Activada por defecto. Sin aislamiento efectivo, se rechaza el trabajo. Quitarla, solo el dueño y a mano |
| `fusion render` | No cambia. La ficha se adapta a él |
| Comprobar la caja | No basta con intentar escapar: hay que mirar también que espacios de nombres, permisos, montajes, capacidades y límites están bien puestos (sección 7) |
| Tipos de hoy que no dicen si usan caja | Una versión avisa; la siguiente lo exige. El mensaje dice qué cambiar |
| Intérpretes en las fichas | Prohibidos al principio. Siguen en `job-types.json`, con autorización del dueño |
| Límites | Si se exige un límite y el Worker no lo puede aplicar, rechaza el trabajo y dice por qué. Nunca se anuncia una protección que no se aplica |

## 2. Cómo está hoy **[Hecho]**

Un programa que solo necesita argumentos ya se añade en `job-types.json` ([guía](../../tipos-de-trabajo.md)). El núcleo se toca cuando hace falta algo más:

| Lo que necesita | Dónde está hoy | ¿Vale una ficha? |
| --- | --- | --- |
| Comprobar valores y construir la orden | `check_args` y `render_args`, `fusion-build/src/blender.rs` | Sí |
| Versión del programa | `version`, en `blender.rs` y `fusion-worker/src/mpi.rs` | Sí en Blender; MPI mira dos programas |
| Partir | Solo rangos (`fusion-master/src/batch.rs`) | Sí, con dos formas más |
| Juntar | `batch fetch`: una carpeta | Sí, para unir en orden |
| Revisar la escena | `check_scene`, un script dentro de Blender | No: sigue en `fusion render` |
| Comparar resultados | `png_pixels.rs` | No |
| Conectar procesos | `mpi.rs`, `service.rs` | No |

Huecos vistos al revisarlo:

- Un tipo de `job-types.json` sin `"sandbox"` corre **sin caja y sin aviso** al ejecutarse.
- La sonda de la caja (`sandbox::probe`) comprueba que `bwrap` arranca con esos espacios, **no que aísle**. Solo se hace al arrancar el Worker.
- Si el controlador `cpu` no está delegado, el Worker avisa y sigue: solo rechaza los trabajos que piden `--cpus`.
- La versión de Blender y de MPI se pregunta **fuera** de la caja.
- `bwrap --unshare-all` crea el espacio de usuario y el de cgroups **solo si puede**, y si no, sigue sin avisar ([manual](https://man.archlinux.org/man/bwrap.1.en)). Fusion no lo mira.
- Con `--allow-unlimited` y sin cgroups, un trabajo que pide `--memory` o `--cpus` **corre sin ese límite**.
- Los límites se escriben en el cgroup, pero no se vuelven a leer. Si falla prohibir el intercambio a disco (`memory.swap.max`), no se dice.

Lo que ya está bien: si `bwrap` falla al lanzar un trabajo, el trabajo falla (el programa lo arranca `bwrap`, nunca Fusion directamente). Sin cgroups, el Worker rechaza los trabajos salvo con `--allow-unlimited`.

## 3. Formas de hacerlo

| Opción | A favor | En contra |
| --- | --- | --- |
| **A. Fichas de datos** (elegida) | Sin código ajeno; se lee entera antes de aceptarla; se comprueba sin ejecutar nada | No cubre lo que necesita lógica propia |
| B. Programas auxiliares por JSON | Cubre cualquier caso | Cada uno es código de otro, con su propio protocolo |
| C. WebAssembly | Buen aislamiento | Dependencia grande, y no puede lanzar programas |
| D. Bibliotecas cargadas | Rápidas | Código ajeno dentro del Worker, con sus claves |

Se llama **ficha** y no «receta» porque en la [caché](../../cache-computacional.md) receta ya significa otra cosa.

## 4. El formato 1

Un archivo JSON en UTF-8, sin BOM, de 64 KiB como mucho. **Se rechaza** si tiene una clave desconocida, una repetida, una obligatoria que falta o un valor de otro tipo. Nunca se ignora nada: podría ser una regla más estricta.

| Clave | Obligatoria | Qué es |
| --- | --- | --- |
| `format` | sí | `1` |
| `name` | sí | Nombre del tipo, con las reglas de hoy |
| `idempotent` | sí | ¿Repetirlo es seguro? Se dice siempre, no se supone |
| `version` | sí | Cómo preguntar la versión: `args` (hasta 8) y `line_starts` (el principio de la línea; lo que sigue es la versión, hasta 128 caracteres) |
| `params` | sí | Lista ordenada, de 1 a 32 |
| `command` | sí | Lista de argumentos, de 1 a 256 |
| `outputs` | sí | Cuántos archivos deja cada trozo: `{ "files": N }` o `{ "files": "range" }` (uno por número del rango) |
| `split` | sí | Contrato de partir (sección 5) |
| `collect` | sí | Contrato de juntar (sección 5) |
| `requires_limits` | no | Límites sin los que no debe correr: `cpu`, `memory`, `processes`. La cantidad la ponen el trabajo y el dueño; la ficha solo dice que hacen falta |
| `inner_threads`, `cacheable`, `hardware_sensitive`, `comparator` | no | Lo mismo que hoy. Un comparador se nombra, no se define |

**Parámetros.** Cada uno tiene `name` (`[a-z][a-z0-9_]{0,31}`; `in`, `out` y `threads` están reservados) y `kind`:

| `kind` | Claves | Valores válidos |
| --- | --- | --- |
| `input` | `ends_with` (opcional) | Nombre de un archivo de entrada del trabajo: letras, números, `.`, `_`, `-`; sin empezar por `.` ni `-`; sin carpetas; hasta 128 |
| `integer` | `min`, `max` (obligatorias), `not_below` (opcional: otro `integer` anterior) | Decimal sin signo, sin ceros delante, entre 0 y 2⁵³ |
| `choice` | `of` (de 1 a 64) | Uno de la lista |
| `text` | `max` (hasta 256) | Los mismos caracteres que `input` |

`input` es más estricto que Fusion hoy (`check_path` admite espacios, `%` o `[`) **a propósito**: algunos programas interpretan esos caracteres (`%d` en ffmpeg, `[0]` en ImageMagick). Quien envía el trabajo ve qué nombre no vale.

**Marcas en `command`**, lista cerrada:

| Marca | Se cambia por |
| --- | --- |
| `{in}`, `{out}` | Las carpetas de entrada y salida dentro de la caja |
| `{threads}` | Los hilos del trabajo |
| `{nombre}` | El valor del parámetro |
| `{nombre+1}` | Un `integer` más uno |
| `{nombre:06}` | Un `integer` con ceros delante (de 2 a 9 cifras) |
| `{nombre:stem}` | Un `input` sin su última extensión |

- Una marca se cambia dentro de su argumento y nunca lo parte en dos. Se cambia una sola vez: un valor nunca se vuelve a leer como marca.
- No hay shell, condiciones, cuentas ni bucles. Una `{` que no sea una marca es un error.
- Un parámetro que no aparece en `command`, y uno `input` que no vaya justo detrás de `{in}/`, son errores. Una excepción: `{out}/…{nombre}`, para el nombre de salida.
- Un `text` no puede ser un argumento entero: va detrás de texto fijo.

**«Describen, no ejecutan».** Una ficha se rechaza si su programa es un intérprete conocido (`SHELLS` en `job_types.rs`: `sh`, `python`, `perl`, `env`…). La lista no puede ser completa: ffmpeg, ImageMagick, LaTeX y Blender también leen archivos con instrucciones. **La barrera de verdad es la caja.** Quien necesite un script lo tiene en `job-types.json`, como hoy, por decisión suya. Más adelante se podrían estudiar adaptadores para intérpretes, con sus propios permisos y contratos: sería otro diseño.

### Ejemplos

```json
{
  "format": 1,
  "name": "blender-render",
  "idempotent": true,
  "version": { "args": ["--version"], "line_starts": "Blender " },
  "params": [
    { "name": "scene", "kind": "input", "ends_with": ".blend" },
    { "name": "first", "kind": "integer", "min": 0, "max": 1048574 },
    { "name": "last", "kind": "integer", "min": 0, "max": 1048574, "not_below": "first" }
  ],
  "command": [
    "--threads", "{threads}", "--background", "--factory-startup", "--disable-autoexec", "-noaudio",
    "{in}/{scene}", "--render-output", "{out}/frame_######", "--render-format", "PNG",
    "--frame-start", "{first}", "--frame-end", "{last}", "--render-anim", "--", "--cycles-device", "CPU"
  ],
  "outputs": { "files": "range" },
  "split": { "by": "range", "first": "first", "last": "last" },
  "collect": { "as": "folder" }
}
```

```json
{
  "format": 1,
  "name": "zstd-bloques",
  "idempotent": true,
  "version": { "args": ["--version"], "line_starts": "*** Zstandard CLI (64-bit) v" },
  "params": [
    { "name": "block", "kind": "input" },
    { "name": "level", "kind": "integer", "min": 1, "max": 19 }
  ],
  "command": ["-q", "-{level}", "-T{threads}", "{in}/{block}", "-o", "{out}/{block}.zst"],
  "outputs": { "files": 1 },
  "split": { "by": "blocks", "input": "block", "mib": 16 },
  "collect": { "as": "concat" }
}
```

```json
{
  "format": 1,
  "name": "video-tramos",
  "idempotent": true,
  "version": { "args": ["-version"], "line_starts": "ffmpeg version " },
  "params": [
    { "name": "video", "kind": "input" },
    { "name": "first", "kind": "integer", "min": 0, "max": 604800 },
    { "name": "last", "kind": "integer", "min": 0, "max": 604800, "not_below": "first" },
    { "name": "height", "kind": "choice", "of": ["480", "720", "1080"] }
  ],
  "command": [
    "-loglevel", "error", "-ss", "{first}", "-to", "{last+1}", "-i", "{in}/{video}",
    "-vf", "scale=-2:{height}", "-c:v", "libx264", "-threads", "{threads}", "{out}/parte_{first:06}.mp4"
  ],
  "outputs": { "files": 1 },
  "split": { "by": "range", "first": "first", "last": "last" },
  "collect": { "as": "folder" }
}
```

```json
{
  "format": 1,
  "name": "imagen-webp",
  "idempotent": true,
  "version": { "args": ["-version"], "line_starts": "Version: ImageMagick " },
  "params": [
    { "name": "image", "kind": "input" },
    { "name": "quality", "kind": "integer", "min": 1, "max": 100 }
  ],
  "command": ["{in}/{image}", "-quality", "{quality}", "{out}/{image:stem}.webp"],
  "outputs": { "files": 1 },
  "split": { "by": "files", "input": "image" },
  "collect": { "as": "folder" }
}
```

**Probado el formato sobre el papel** con otros programas:

| Programa | ¿Cabe? | Qué falta |
| --- | --- | --- |
| ImageMagick, un archivo por imagen | Sí | Obligó a añadir `{x:stem}` |
| Simulación compilada, un rango de semillas | Sí | — |
| pandoc, un documento por archivo | Sí | Documentos con imágenes aparte: no |
| LaTeX (`latexmk`) | **No** | El proyecto es una carpeta de archivos |
| Script de Python | **No, a propósito** | Es código: `job-types.json` |

Entradas con carpetas y pasos encadenados quedan fuera del formato 1. Irían en un `format` 2, con un caso real delante.

## 5. Contratos de partir y juntar

**Partir** es una función fija del Master: misma ficha, mismos valores y mismos archivos dan **siempre los mismos trozos, en el mismo orden**.

| `by` | Entrada | Trozo *k* | Garantía |
| --- | --- | --- | --- |
| `none` | Los valores | Uno solo | — |
| `range` | `first`, `last` y `--per` | Un subrango | Cubren el rango entero, sin huecos ni solapes |
| `files` | Una lista de archivos | Un archivo | Cada archivo, en un trozo y solo uno; en orden de nombre |
| `blocks` | Un archivo y `mib` (1–1024) | Un bloque llamado `000000`, `000001`… | Unidos en orden dan el archivo original, byte a byte |

- 10 000 trozos como mucho, el tope de hoy. Una entrada vacía es un error antes de encolar nada.
- El lote se guarda entero o no se guarda, como hoy, con la huella de la ficha.
- En `files` y `blocks`, cada trozo recibe **solo lo suyo**. Hoy todos reciben todos los archivos **[Hecho]**: es el cambio más grande del Master.

**Juntar** solo empieza cuando **todos** los trozos están completados.

| `as` | Resultado | Exige |
| --- | --- | --- |
| `folder` | Una carpeta con los archivos de todos | Que dos trozos no dejen el mismo nombre: sería un error, no se pisa |
| `concat` | Un archivo, unido en orden | `outputs.files` igual a 1 |

- Un trozo que deja más o menos archivos que `outputs` **falla**, aunque su programa salga con 0.
- Cada archivo se comprueba con su SHA-256 antes de unirlo.
- El resultado se escribe aparte y se mueve al final. Si algo falla, no queda nada con el nombre definitivo.
- Juntar se puede repetir: da lo mismo. Hace falta para S3.
- `concat` une bytes. **Que el resultado tenga sentido depende del formato**: vale para zstd, no para MP4. Fusion no lo puede comprobar; es responsabilidad de quien escribe la ficha.

## 6. Autorización del dueño

```text
~/.local/share/fusion/
  job-types.json              como hoy
  types.d/
    zstd-bloques.json         la ficha, igual en todos los equipos
    zstd-bloques.local.json   la autorización de este equipo
```

```json
{
  "approves": "<SHA-256 de la ficha>",
  "program": "/usr/bin/zstd",
  "max_timeout_secs": 3600
}
```

- **Sin autorización, no se ejecuta ni se anuncia.** Si la ficha cambia un solo byte, la autorización deja de valer y el tipo queda apagado hasta que el dueño la mire otra vez.
- La huella es la de los bytes del archivo, sin reordenar nada.
- Admite también `read_only` y `"sandbox": "off"` (sección 7). Las mismas reglas estrictas que la ficha.
- Los dos archivos tienen que ser del usuario del Worker y no poder escribirlos otros. Si no, el tipo queda apagado.
- El Master **no puede** instalar, cambiar ni autorizar fichas en un Worker.

```bash
fusion worker types add zstd-bloques.json --program /usr/bin/zstd   # enseña la orden entera y pide confirmación
fusion worker types                                                 # como hoy, también con las fichas
fusion worker types remove zstd-bloques
fusion type import zstd-bloques.json                                # en el Master: solo para partir y juntar
fusion type run zstd-bloques --input block=datos.tar --set level=19 --out datos.tar.zst
```

El Master guarda las fichas **en su base de datos**, por huella, no en archivos sueltos: así entran en las copias y en la réplica de S3.

## 7. Aislamiento

### Regla

En una ficha, la caja está activada siempre. Para quitarla, el dueño escribe `"sandbox": "off"` en su autorización: `types add` no lo ofrece, cada arranque lo recuerda y el registro de cada trabajo dice «sin caja». El Master no puede pedirlo.

**Si no se puede aislar, se rechaza**, con el motivo. Nunca se ejecuta sin protección. El rechazo es de ese Worker: el trabajo puede ir a otro, sin gastar intento.

### Comprobar que aísla de verdad

Que `bwrap` arranque no basta, y que un intento de escapar falle **tampoco**: solo prueba ese intento. Se hacen tres cosas, con los mismos argumentos (`sandbox_args`) que usarán los trabajos. Las hace el propio binario de Fusion dentro de la caja, no un script.

**1. Mirar cómo está puesta la caja.** Se compara con una lista exacta de lo esperado. **Algo de más también es un fallo**, no solo algo de menos.

| N.º | Qué se mira | Tiene que ser |
| --- | --- | --- |
| I1 | Espacios de nombres (`/proc/self/ns`): usuario, montaje, procesos, red, IPC, UTS y cgroup | **Los siete** distintos de los del Worker |
| I2 | Montajes (`/proc/self/mountinfo`) | Los esperados. Solo se escribe en `out/` y en las carpetas temporales de la propia caja; el resto, solo lectura |
| I3 | Capacidades: efectivas, permitidas, heredables y de ambiente | Todas a cero, y `NoNewPrivs` a 1 |
| I4 | Usuario y grupo (`uid_map`, `gid_map`) | Solo el del Worker, sin cambio a otros |
| I5 | Variables de entorno, archivos abiertos y terminal | Solo las variables de `sandbox_args`; solo entrada, salida y errores abiertos; sin terminal |
| I6 | Límites, leídos **desde fuera** en el cgroup del trabajo | `memory.max`, `memory.swap.max`, `cpu.max` y `pids.max` con el valor pedido, y el proceso dentro de ese cgroup |

Los trabajos de una red privada (servicios, MPI, Ray) llevan a propósito un permiso más, `CAP_NET_ADMIN`, y `/dev/net/tun` **[Hecho]**. Tienen su propia lista esperada: no se les perdona, se comprueba que tengan eso y nada más.

**2. Intentar saltársela.**

| N.º | Intento dentro de la caja | Tiene que pasar |
| --- | --- | --- |
| C1 | Leer un archivo cebo de la carpeta de datos del Worker y otro de la carpeta personal | No existen |
| C2 | Escribir en `/usr`, en `/etc` y en `in/` | Falla |
| C3 | Escribir en `out/` y leerlo fuera | Funciona |
| C4 | Conectar con un puerto que el Worker ha abierto en `127.0.0.1` y con un socket abstracto | Falla |
| C5 | Ver el proceso del Worker en `/proc` | No aparece |
| C6 | Leer una variable de entorno cebo | No está |

**3. Forzar los límites.**

| N.º | Intento | Tiene que pasar |
| --- | --- | --- |
| L1 | Pedir más memoria que su límite | El kernel lo para, y consta en su cgroup |
| L2 | Abrir más procesos que su límite | Falla |
| L3 | Usar CPU por encima de su cuota | `cpu.stat` cuenta frenados |

- **Cuándo, las tres:** al arrancar; si cambia `bwrap` o el kernel; al volver de una suspensión; y una vez al día.
- **En cada trabajo, la primera (I1–I6)**, antes de arrancar el programa. Si algo no cuadra, sale sin ejecutarlo. Ya hay un binario de Fusion dentro de la caja para las redes privadas y MPI **[Hecho]**.
- Si falla cualquiera de I1–I5 o C1–C6, **todos** los tipos con caja quedan apagados.
- `fusion doctor` y `fusion worker types` enseñan las tablas con su resultado y su fecha.
- **Lo que no prueba:** que el kernel o `bwrap` no tengan fallos, ni un camino que no esté en estas listas. No hay seccomp, y `/etc` y `/usr` se pueden leer. **Pasar todo significa «puesta como se diseñó», no «imposible de romper»**, y así lo dirán los mensajes.

Esta comprobación sirve a **todos** los tipos con caja de hoy, también a la compilación y a Blender. No depende de las fichas.

#### Lo construido el 24-12-2026, y en qué cambia **[Hecho, sin cerrar]**

La comprobación está en el Worker (`crates/fusion-worker/src/isolation.rs`). Pasada en los cuatro equipos (tabla de abajo); falta la revisión del usuario. Los códigos del programa son los de aquí, salvo que I4 es «ve algo que debería estar oculto» e I6, «puede usar el llavero del núcleo de la sesión».

| La especificación | Lo que hay | Por qué |
| --- | --- | --- |
| Algo de más también es un fallo | Solo es fallo lo que **abre** la caja | `bwrap` añade por su cuenta la variable `PWD`, y un equipo sano puede tener un montaje de escritura tapado por otro. La lista exacta habría apagado tipos que funcionan |
| Los siete espacios de nombres | Cinco obligatorios; sin el de usuario o el de cgroup, avisa (N1) | `bwrap --unshare-all` crea esos dos solo «si puede», y sin ellos las demás barreras son las mismas |
| I4: `uid_map` y `gid_map` | No se miran | Con las capacidades a cero y `NoNewPrivs` a 1 no se puede cambiar de usuario |
| I5: variables, una a una | Se prueba que un cebo del Worker no llega (C6) | Lo mismo que la primera fila |
| I6: los límites en el cgroup | `memory.max`, `memory.swap.max` (si el equipo cuenta el intercambio), `cpu.max` y `pids.max` se leen después de escribirlos. No se mira que el proceso esté dentro | Pendiente |
| L1–L3 al arrancar | Solo en las pruebas automáticas (`phase3b_limits`) | Pendiente de decidir |
| Repetir a diario, tras suspender o si cambia `bwrap` | Al arrancar (con intentos de salir) y antes de **cada trabajo** (sin ellos) | Mirarla en cada trabajo ya cubre esos cambios. La de compilar solo se mira al arrancar |
| Un fallo apaga todos los tipos con caja | Al arrancar, sí. En marcha, solo ese tipo, hasta reiniciar el Worker | Cada tipo tiene su propia caja |
| — | «No se pudo mirar» no es «está abierta»: el trabajo vuelve a la cola, y a la tercera seguida el tipo se apaga 10 minutos. Al arrancar, solo avisa: decide la comprobación de cada trabajo (la de compilar, que no la tiene, se intenta tres veces). Un disco lleno solo avisa (N3) | Un equipo cargado no debe perder tipos |

**Fallos de la caja encontrados al mirarla, ya corregidos.** Son anteriores a este paso:

- Un archivo que dejó abierto quien arrancó el Worker (una terminal, un editor) llegaba abierto a los trabajos, también con caja.
- Un programa suelto en la carpeta que contiene los datos del Worker (`~/.local/share`) enseñaba esa carpeta entera, con `node.key` y, en el equipo del Master, la clave de la CA. Ahora se ve solo su archivo. Si los datos están dentro de la carpeta propia del programa (`/opt/app/datos`), se tapan.
- Lo mismo con un programa suelto en `~/.config`, donde está la clave de firmar versiones.
- Con la carpeta personal fuera de `/home`, un programa suelto en ella la enseñaba entera.
- La carpeta personal, los datos del Worker o los del Master enlazados a otro disco se veían por su ruta real. Ahora se tapan ahí.
- Un `read_only` que contuviera la carpeta del Master enseñaba la clave de la CA. El tipo sigue funcionando, con esa carpeta tapada.
- El llavero del núcleo de la sesión que arrancó el Worker (Kerberos, carpetas de red) se podía usar desde la caja: `bwrap` no lo separa. Cada caja estrena ahora el suyo. Lo cubre una prueba con un trabajo real, con caja y sin ella.
- Con `/home` como enlace, un tipo cuyo programa era también un enlace no arrancaba.

**Lo que cambia para quien ya usa Fusion:** con la carpeta personal fuera de `/home` (`/data/ana`), un tipo con caja que leyera archivos de ahí deja de verlos, como ya pasaba en `/home`. Hay que declararlos en `read_only`. En los cuatro equipos probados la carpeta personal está en `/home`.

**Sin resolver:** si la caja de compilar no se puede mirar en tres intentos al arrancar, ese Worker no compila para otros hasta que se reinicie. Un trabajo enviado con `--node` a un Worker que tiene ese tipo apagado espera en la cola, sin gastar intentos, hasta que vuelva o se cancele.

**Lo que sigue viéndose, sin corregir:**

- Los datos de un Master con `--data-dir` en una carpeta poco habitual que la caja no tapa (`/disco/master`): el Worker no sabe que están ahí. En su carpeta de siempre sí se tapan.
- Los nombres de las tarjetas de red del equipo y sus direcciones MAC, en `/sys/class/net`.

- Si `/home` está montada además en otra ruta (en `fstab`, `/data/home /home none bind`), por esa otra se leen la carpeta personal y `node.key`, y la comprobación no lo nota. Es anterior a este paso. En el ASUS y el X280 no pasa (un solo sistema de archivos en `/`); en el T410, tampoco. Se puede tapar con unas 50 líneas, pero rompería los programas que lean por esa segunda ruta sin declararla en `read_only`. **El usuario decidió el 24-12-2026 dejarlo apuntado, sin corregir.**
- Un programa suelto en `/opt` ve todo `/opt`, también los datos de un Master que alguien haya puesto ahí (`/opt/fusion-master`): el Worker no sabe que están. Queda en la guía: cada programa, en su carpeta.

**Resultados en los equipos reales (24-12-2026).** «Final» es el código de ahora mismo; el último cambio (rechazar un trabajo que pide más memoria que el presupuesto) llegó después de la batería completa, y con él se repitieron solo las 123 pruebas de lo que toca.

| Equipo | Batería completa | Con el último cambio | Tipos de trabajo, antes y después |
| --- | --- | --- | --- |
| X280 (Ubuntu) | 466 pasan, 0 fallan | 123 de 123 | 24 de 24 iguales |
| T410 (Manjaro) | 465 pasan, 1 falla (reparto de compilación) | 123 de 123 | 11 de 11 iguales; no ofrece los otros 13 |
| IdeaPad (Parrot 7.3) | 462 pasan, 4 fallan (2 de reparto de compilación, 1 de tiempo en `png_pixels`, 1 de límites, ya corregida) | 123 de 123 | No comparados: no tiene esos tipos instalados |
| ASUS (Pop!_OS) | No pasada entera: 91 pruebas del Worker, 12 de recursos, 7 de 7 de aislamiento | 91 y 12, sin caja ni cgroups reales | 10 escenarios con Master y Worker reales, Blender, MPI, FUSE y Docker |

- **Coste por trabajo con caja**, 60 trabajos mínimos por tanda y 2 tandas: T410, de 84,8 y 81,8 ms de media a 90,4 y 92,5 ms (unos 8 ms más); X280 con batería, de 69,7 y 70,5 a 82,8 y 96,5 ms (entre 12 y 27 ms más, con más ruido).
- **Las pruebas de reparto de compilación (`phase4c_distributed`) fallaban ya antes de este paso.** En el IdeaPad, archivo entero, tres pasadas con el código de `4f76a22` y tres con el nuevo, alternadas: `with_nobody_to_help…` falla en las seis (a solas pasa 3 de 3); en las otras once pruebas, un fallo suelto con cada versión (`a_worker_on_the_masters_machine…` con el anterior, `expensive_units…`, que no usa Workers, con el nuevo). `units_travel_against_earlier_ones…`, que falló una vez en el X280 y otra en el IdeaPad, no volvió a fallar: su síntoma, compilarlo todo sin repartir, es el mismo que el del fallo suelto del código anterior, pero su causa no está demostrada. Falta hacer esas pruebas menos sensibles a la carga.
- **Sin probar en el ASUS:** Ray, una carpeta de red caída y los módulos `tunl0`/`sit0` cargados.

### Límites: aplicarlos o rechazar

Un límite cuenta como aplicado cuando se ha escrito **y se ha leído después con el mismo valor**, y su prueba (L1–L3) ha pasado en ese equipo.

| Quién exige el límite | Si el Worker no puede aplicarlo |
| --- | --- |
| La ficha, con `requires_limits` | Rechaza: «esta ficha exige límite de CPU y este Worker no puede aplicarlo: …», y cómo arreglarlo |
| El trabajo, con `--cpus`, `--memory` o `--pids` | Rechaza, **también con `--allow-unlimited`** (cambia lo de hoy) |
| Nadie | Corre, y el registro dice qué no está limitado, como hoy |

- El Worker anuncia al Master qué límites aplica de verdad, y el Master no le manda lo que va a rechazar.
- Sin `requires_limits`, una ficha puede correr en un Worker sin límite de CPU. Las fichas de ejemplo que usan `{threads}` funcionan igual: solo reciben más núcleos.

### Los tipos de `job-types.json`

Hoy, sin `"sandbox"`, corren sin caja. El cambio va en dos versiones:

| Versión | Un tipo sin `"sandbox"` |
| --- | --- |
| La próxima (A) | **Funciona igual.** Avisa al arrancar, en `fusion worker types` y en `fusion doctor` |
| La siguiente (B) | Ese tipo queda apagado; **el Worker arranca y los demás siguen**. Quien envía el trabajo recibe el mismo mensaje |

El mensaje dice el archivo, el tipo y las dos salidas:

```text
El tipo "backup" (job-types.json) no dice si usa la caja. Añade una de estas líneas:
  "sandbox": true    aislado: sin red y sin tus archivos. Pruébalo con: fusion worker types
  "sandbox": false   con acceso a todo lo de tu usuario, como hasta ahora
```

- `"sandbox": false` sigue siendo válido. Nadie pierde un trabajo: solo tiene que decirlo.
- Un tipo con `"adapter"` ya usa caja: no hay que añadir nada.
- Los Workers se actualizan solos y alguno podría pasar de una versión antigua a la B sin ver el aviso. El que instala es el programa **antiguo** del Worker, que solo mira que el nuevo arranque **[Hecho: `upkeep::apply_update`]**: no se le puede pedir nada más. Por eso lo decide el Master: **un Master B solo manda la B a un Worker que ya lleve la A o una posterior y que no haya anunciado tipos sin esa línea** (la A los anuncia; es un campo nuevo). A los demás no les manda nada, y en su lista de equipos dice qué falta: pasar antes por la A, o añadir la línea. Quien instale la B a mano ve el aviso al arrancar.
- Fusion nunca edita ese archivo por su cuenta.

## 8. Validación y rechazo

Se comprueba en cuatro sitios. **Ninguno se fía del anterior.**

| Quién y cuándo | Qué comprueba | Si falla |
| --- | --- | --- |
| Dueño, `types add` | Todo el formato, el programa y su versión, dentro de la caja | No se instala |
| Worker, al arrancar | Lo mismo, la autorización y el aislamiento | Ese tipo, apagado; los demás siguen |
| Master, al encolar | Valores, partición, huella | No se encola nada |
| **Worker, por trabajo** | Todos los valores con **su** ficha, número exacto de argumentos, archivos que llegan, aislamiento | Rechazado, sin ejecutar |

Cada rechazo tiene un código fijo, en los dos idiomas, para poder probarlo:

`F01` archivo ilegible o demasiado grande · `F02` clave desconocida, repetida o que falta · `F03` `format` no conocido · `F04` parámetro mal definido · `F05` marca desconocida o mal puesta · `F06` contrato incoherente · `F07` programa intérprete · `F08` sin autorización o con otra huella · `F09` permisos del archivo · `F10` programa o versión · `F11` valor no válido · `F12` aislamiento no efectivo (con el número: I2, C4…) · `F13` salida que no cumple `outputs` · `F14` ningún Worker con esa huella · `F15` límite exigido que no se puede aplicar.

Un código desconocido se trata como rechazo definitivo.

## 9. Compatibilidad

| Caso | Qué pasa |
| --- | --- |
| Worker antiguo con `types.d/` | No mira esa carpeta: arranca y no ofrece esos tipos. Por eso no van en `job-types.json`, donde 0.1.6 no arranca con una clave desconocida **[Hecho]** |
| Ficha de un `format` más nuevo | `F03`: solo ese tipo queda apagado |
| Mismo nombre en `job-types.json` y en `types.d/` | Manda `job-types.json`, y se avisa |
| Dos equipos con fichas distintas y el mismo nombre | El Worker anuncia la huella en un campo nuevo de `JobTypeInfo`. `fusion type run` solo usa la misma, y dice qué equipos difieren |
| Master antiguo, Worker nuevo | Ignora el campo. `job submit` y `render` funcionan con los argumentos en orden |
| Master nuevo, Worker antiguo | Sin huella: `type run` no lo elige |
| Lote empezado y ficha cambiada después | El lote guarda su huella: sus trozos no van a Workers con otra |
| Caché | La huella entra en el entorno E solo si el tipo viene de una ficha: las claves guardadas no cambian |

Los valores viajan en `args`, que ya existe, en el orden de `params`. No hace falta subir el protocolo. Un `format` publicado no cambia de significado: lo nuevo es otro número.

### `fusion render` y la ficha de Blender

`fusion render` manda trabajos del tipo `blender-render` con tres argumentos: escena, primer y último fotograma, y exige una versión de Blender **[Hecho]**. La ficha usa el mismo nombre, los mismos argumentos en el mismo orden y el mismo texto de versión. Así, un Worker con la ficha y otro con `"adapter": "blender"` pueden hacer trozos del mismo render, y el Master no nota la diferencia. El adaptador **no se quita**.

Una diferencia: la ficha no admite escenas con espacios u otros caracteres en el nombre, y el adaptador sí. Con la ficha, ese trozo se rechazaría, aunque hoy funcione. Es una razón más para no quitar el adaptador.

## 10. Pruebas y criterios

### Automáticas

| N.º | Prueba | Pasa si |
| --- | --- | --- |
| T1 | Colección de fichas buenas y malas, una mala por cada regla | Cada mala da su código; ninguna pasa |
| T2 | Fuzz del lector y de la autorización | Ni un fallo del Worker en 10 min, y sin memoria sin límite |
| T3 | Propiedad: valores al azar, orden construida | Mismo número de argumentos que `command`; ningún valor cambia los demás |
| T4 | Ficha de Blender frente a `render_args` | Las dos órdenes, iguales |
| T5 | Propiedades de partir: `range`, `files`, `blocks` | Cubre todo, sin solapes, y repetirlo da lo mismo |
| T6 | Juntar con un trozo que falta, repetido, corrupto o de más | Error, y nada con el nombre definitivo |
| T7 | Autorización: cambiar un byte de la ficha, permisos abiertos, sin archivo | El tipo se apaga; los demás siguen |
| T8 | Un Master que miente: argumentos de más, valores fuera de rango, otra huella | El Worker rechaza sin arrancar nada |
| T9 | Caja rota a propósito, de una en una: I1–I6, C1–C6 y L1–L3. Con un montaje, una capacidad o un archivo abierto **de más**; sin un espacio de nombres | El Worker lo detecta, dice el número **y** rechaza |
| T10 | `job-types.json` de hoy, sin `types.d/` | Los 440 tests actuales, sin cambios, salvo los de T11 |
| T11 | Límites: ficha y trabajo que los exigen, con cada controlador quitado, con la escritura fallando y con `--allow-unlimited` | Rechazo con su motivo; nunca corre sin el límite exigido |
| T12 | Transición: el mismo `job-types.json` en la versión A y en la B; y un Worker 0.1.6 que se conecta a un Master B | En A corre y avisa; en B solo se apaga ese tipo, y el mensaje basta para arreglarlo; al 0.1.6 no se le manda la B, y el Master dice por qué |

T9 es la importante: una comprobación que nunca se ha visto fallar no prueba nada. El CI tiene que tener `bwrap`, y sin él la prueba **falla**, no se salta (`FUSION_REQUIRE_SANDBOX` ya existe).

### En los equipos, en sesión de laboratorio

| N.º | Prueba | Pasa si |
| --- | --- | --- |
| H1 | I1–I6, C1–C6 y L1–L3 en el ASUS, el X280 y el T410 | Todas, en los tres, o el equipo rechaza y dice por qué |
| H2 | `fusion render` con un Worker de adaptador y otro de ficha | Píxeles iguales a los de un solo equipo |
| H3 | 1 GiB por bloques, matando un Worker a mitad | Descomprimido, misma SHA-256 |
| H4 | Vídeo por tramos entre dos equipos | Mismos fotogramas; tiempo anotado, sin mínimo |
| H5 | Worker 0.1.6 con `types.d/`; Master 0.1.6 con Worker nuevo | Lo de la tabla de compatibilidad |
| H6 | Coste de la comprobación por trabajo | Medido. Propuesta: menos de 20 ms de mediana |
| H7 | Alguien ajeno añade un tipo solo con la guía | Lo consigue |

La Fase 7 **no se cierra** con las automáticas.

### Orden interno

| Paso | Qué | Depende de S3 |
| --- | --- | --- |
| 7.0 | Aislamiento efectivo, para todos los tipos | No |
| 7a | Leer fichas, autorizarlas y ejecutarlas en el Worker | No |
| 7b | Huella y elección en el Master | Poco: el mismo protocolo |
| 7c | Trozos con sus archivos, `blocks`, `concat` | **Sí**: cambia tablas y archivos que S3 replica |
| 7d | `type run`, guía en los dos idiomas | No |
| 7e | Sesión de laboratorio H1–H7 | No |

Las dependencias completas están en [el diseño de S3](2026-12-24-alta-disponibilidad-master-design.md#10-dependencias-con-la-fase-7).

## 11. Lo decidido el 24-12-2026

Las tres preguntas abiertas están contestadas: transición en dos versiones, intérpretes prohibidos y límites exigidos o rechazo. Están en la tabla de la sección 1.

Dos detalles los he puesto yo y conviene que los mires:

- Una ficha solo exige límites si lleva `requires_limits`. La alternativa es exigirlos todos siempre, que dejaría fuera a los equipos sin el controlador de CPU.
- `--allow-unlimited` deja de servir para un trabajo que pide límites. Hoy corre sin ellos. **Aprobado por el usuario el 24-12-2026; se hace después de cerrar el paso 7.0.** Los trabajos que no piden límites siguen igual.

## 12. Dudas y riesgos

- El formato se ha contrastado con pocos programas. `format: 1` no debería publicarse hasta que H2, H3 y H4 pasen.
- Comprimir por bloques comprime algo peor que de una vez. No está medido.
- Que compense repartir depende de la red: Fusion añade unos 0,15 s por trabajo más la subida ([E1](../../computo-predictivo.md#la-fórmula-de-e1-cambiada-24-12-2026), sin validar).
- Probar el aislamiento al volver de una suspensión retrasa el primer trabajo. Sin medir.
- La lista esperada de montajes (I2) cambia entre distribuciones. Habrá que calcularla de los argumentos y de los montajes del equipo, y afinarla en los tres equipos: un falso fallo apagaría tipos que hoy funcionan.
