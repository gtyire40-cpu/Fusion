# Servicios: varios procesos que se hablan entre sí

[English](en/services.md)

Un trabajo normal se ejecuta solo, en un Worker. Muchos programas, en cambio, se reparten ellos mismos entre varios equipos: un proceso principal y otros que se conectan a él (Ray, Dask, un servidor y sus clientes, tus propios programas con sockets). Un **servicio** de Fusion arranca esos procesos en varios Workers a la vez y los une con una **red privada** solo para ellos.

- Cada proceso (un **miembro**) tiene su nombre (`head-0`, `worker-1`…) y su IP (`10.77.0.x`). Los nombres funcionan como direcciones dentro de la red.
- Un miembro solo llega a los miembros de su servicio: ni a tu red de casa, ni a internet, ni a otros servicios.
- Todo el tráfico va cifrado y pasa por el Master. Los Workers no tienen que abrir ningún puerto.

## 1. Qué necesita cada Worker

- `fusion doctor` dice **"✔ redes privadas para servicios"**. Si no, explica por qué (falta bubblewrap, o el sistema no deja crear espacios de usuario sin root; en Ubuntu 24.04 lo puede bloquear AppArmor).
- Un tipo de trabajo con `"sandbox": true` en su `job-types.json` (ver [tipos de trabajo](tipos-de-trabajo.md)). Solo los tipos que el dueño marca así pueden entrar en una red. Para recibir archivos, también `"files": true`.

```json
"py": { "program": "/usr/bin/python3", "allow_args": true, "sandbox": true, "files": true }
```

Dentro de la caja, el programa no ve las carpetas personales: si está instalado en la tuya (por ejemplo, un entorno de Python), enséñale esa carpeta con `"read_only": ["/home/ana/mi-entorno"]`.

## 2. La plantilla

Un archivo JSON con el nombre del servicio y sus **roles**. Cada rol es un grupo de miembros iguales.

```json
{
  "name": "demo",
  "roles": {
    "head":   { "type": "py", "args": ["-m", "mi_servidor"], "ready": { "port": 9000 } },
    "worker": { "type": "py", "count": 2, "args": ["-m", "mi_cliente", "head-0"],
                "after": "head", "restart": 3 }
  },
  "main": { "type": "py", "args": ["-m", "mi_analisis"], "after": "worker" }
}
```

| Campo | Qué hace |
|---|---|
| `type` | El tipo de trabajo que ejecuta (debe estar en el Worker, con `"sandbox": true`) |
| `count` | Cuántos miembros tiene el rol (1 por defecto, hasta 64) |
| `args` | Sus argumentos |
| `nodes` | En qué Workers van sus miembros, por turnos. Sin él, el Master elige |
| `after` | No arranca hasta que todos los miembros de ese rol llevan 3 s en marcha |
| `ready` | `{ "port": N }`: los que van `after` este rol esperan, además, a que ese puerto conteste (hasta 5 min) |
| `restart` | Cuántas veces se vuelve a arrancar un miembro que falla (0 por defecto, hasta 10). Conserva su nombre y su IP |
| `critical` | `true`: si un miembro de este rol termina del todo, se para el servicio entero |
| `timeout_secs` | Tiempo máximo de cada miembro (30 días por defecto) |

**`main`** (opcional) es tu programa: un miembro más, `main-0`, siempre crítico. Cuando termina, el servicio entero se para.

Cada miembro recibe estas variables:

| Variable | Ejemplo |
|---|---|
| `FUSION_NAME` | `worker-1` |
| `FUSION_PEERS` | `head-0 main-0 worker-0 worker-1` |
| `FUSION_NET_ADDRESS` | `10.77.0.3/24` |

## 3. Las órdenes (en el Master)

```bash
fusion service run demo.json --file datos.csv -- --rapido   # con main: espera, enseña su salida y baja sus resultados
fusion service start demo.json                              # sin main: sigue encendido hasta que lo pares
fusion service list
fusion service show demo-1a2b      # cada miembro: nombre, IP, Worker y estado
fusion service stop demo-1a2b
fusion job logs <ID de un miembro>
```

- **`service run`:** `--file` y lo que va tras `--` son para `main`. Al terminar, deja los resultados de `main` (su `out/`) en una carpeta con el nombre del servicio y sale con su mismo código de salida. Ctrl+C para el servicio entero. Mientras tanto avisa (una vez) si otro miembro falla, o si lleva más de 30 s esperando un Worker, y dice por qué: por ejemplo, porque hay más miembros que Workers libres.
- **Una red sin servicio:** para un solo trabajo en una red, `fusion job submit --network NOMBRE ...` lo mete en la red `NOMBRE` con los demás trabajos enviados con ese nombre, sin nombres de miembro.

## 4. Qué pasa si…

- **Un miembro falla:** se vuelve a arrancar si su rol tiene `restart`, esperando 1, 2, 4… s. Si no le quedan arranques y es `critical`, se para todo; si no lo es, el servicio sigue con los demás.
- **Un rol termina antes de estar listo:** los miembros que lo esperaban (`after`) se cancelan y `service show` dice por qué.
- **El dueño de un Worker lo pausa, o lo drenas:** sus miembros se paran y se ponen en otro Worker libre, sin gastar arranques. Los demás los encuentran igual: conservan nombre e IP.
- **Se apaga un Worker:** como con cualquier trabajo; con `restart`, el miembro vuelve a arrancar.
- **Un miembro termina justo después de enviar algo:** su red sigue hasta 5 s más, hasta que el otro confirma que le han llegado los últimos datos; así los recibe enteros y ve que la conexión se cierra.

### Grupos: todos a la vez o ninguno

Con `"group": true` en la plantilla, el servicio es un **grupo**, para programas que necesitan todos sus procesos a la vez (MPI, por ejemplo):

```json
{ "name": "calculo", "group": true, "restart": 2, "group_wait_secs": 600,
  "roles": { "rank": { "type": "py", "count": 3, "args": ["calculo.py"] } } }
```

- **Arranque:** el Master no envía ningún miembro hasta que caben **todos** a la vez. Si no caben (3 miembros que usan un Worker entero cada uno y 2 Workers libres), no arranca ninguno y `service run` y `fusion job show` dicen por qué.
- **Fallos:** todos los miembros son críticos. Si se desconecta el Worker de un miembro, se le espera 15 s (no los 150 s de un trabajo normal), porque el grupo no puede seguir sin él. Si uno falla, se paran los demás y se vuelve a arrancar **el grupo entero**, como mucho `restart` veces (en la plantilla, no en los roles), esperando 1, 2, 4… s.
- **Pausa o drenado:** el grupo entero se para y vuelve a la cola sin gastar un reinicio.
- **`group_wait_secs`** (opcional): si el grupo pasa ese tiempo sin sitio, falla con el motivo. Sin él, espera siempre.
- `fusion job retry` no vale para un miembro de un grupo: arranca el servicio otra vez.

## 5. Ray: `fusion ray run`

Para un script de [Ray](https://www.ray.io/), Fusion arranca el clúster por ti. En cada Worker que vaya a usarlo, instala Ray en un entorno (la misma versión de Python y de Ray en todos):

```bash
python3 -m venv ~/fusion-ray && ~/fusion-ray/bin/pip install ray
```

(si el Python del sistema no es la misma versión que en los demás, crea el entorno con [uv](https://docs.astral.sh/uv/): `uv venv --python 3.12.3 ~/fusion-ray`, y añade a `read_only` la carpeta de los Python de uv, `~/.local/share/uv/python`) y añade este tipo a su `job-types.json` (con tu ruta), y reinicia el Worker:

```json
"ray": { "program": "/home/ana/fusion-ray/bin/python", "allow_args": true, "sandbox": true,
         "files": true, "read_only": ["/home/ana/fusion-ray"] }
```

Luego, en el Master:

```bash
fusion ray run mi_script.py --workers 2 --file datos.csv -- --rapido
```

- Tu script es `main`, y también la cabeza del clúster. Su `ray.init()` se une solo, sin dirección.
- `--workers N` añade N nodos más. Cada nodo ocupa un Worker entero: hacen falta N+1 Workers libres.
- Todos los equipos necesitan la misma versión de Ray y de Python. Si un nodo no se puede unir (por ejemplo, por otra versión), `fusion ray run` lo avisa; su salida empieza diciendo su versión.
- Lo demás es como `service run`: ves su salida, lo que deje en `out/` baja a una carpeta con el nombre del servicio, y Ctrl+C lo para todo.
- Sin el panel web de Ray (no hay red hacia fuera).
- Si se apaga el equipo de un nodo a mitad, Ray repite sus tareas en los demás y el script termina (en el laboratorio, unos 20 s de retraso).

## 5b. MPI: `fusion mpi run`

Para un programa [MPI](https://www.open-mpi.org/), Fusion arranca un **grupo** y `mpirun` lanza los procesos en los demás Workers a través de Fusion, sin ssh. En cada Worker que vaya a usarlo, instala Open MPI (la misma versión en todos; en Ubuntu, `sudo apt install openmpi-bin`), añade este tipo a su `job-types.json` y reinicia el Worker:

```json
"mpi": { "program": "/usr/bin/mpirun", "adapter": "mpi" }
```

El Worker averigua solo su versión de Open MPI (`fusion worker types` la enseña). Luego, en el Master:

```bash
fusion mpi run simulacion --ranks 4 --file entrada.dat -- in/entrada.dat --pasos 1000
```

- `--ranks N`: N procesos, uno por Worker, cada uno ocupando un Worker entero. Hacen falta N Workers libres a la vez; si no los hay, no arranca ninguno y dice por qué.
- El programa puede ser un ejecutable compilado con Open MPI o un script `.py` (por ejemplo, con mpi4py). Él y los `--file` llegan a todos los procesos, en `in/`.
- Todos los Workers necesitan el mismo Open MPI que este equipo, **compilado por el mismo** (o el que digas con `--mpi-version "Open MPI 4.1.6 (Debian OpenMPI)"`). Un 4.1.6 de Ubuntu y uno de conda no se entienden (llevan dentro PMIx y hwloc distintos): Fusion anuncia los dos de forma distinta y no los junta. Si uno tiene otro, no se usa, y el motivo sale en la espera. Si un equipo tiene otra versión en el sistema, instala la de los demás en una carpeta tuya (por ejemplo con conda) y añade esa carpeta a `read_only` del tipo. **Aviso:** el Open MPI de conda se cuelga al arrancar los procesos MPI (probado el 16-12-2026); por ahora usa el de los paquetes de Ubuntu/Debian.
- Si un proceso falla, se para todo el grupo. Lo demás es como `service run`: ves la salida, lo que deje el proceso 0 en `out/` baja a una carpeta con el nombre del servicio, y Ctrl+C lo para todo.
- MPI va por la red privada (TCP), pasando por el Master. No hay memoria compartida ni GPU (CUDA).

Si un miembro desaparece (su equipo se apaga), Fusion corta al momento las conexiones hacia él, tras 10 s sin noticias de su Worker, para que los demás no se queden esperando.

## 6. Límites de ahora

- Todo el tráfico pasa por el Master. Está pensado para la red de casa; la conexión directa entre Workers llegará más adelante.
- Solo IPv4, TCP y UDP. No hay difusión (broadcast): los miembros se encuentran por su nombre.
- Sin internet desde los miembros.
- Con la pausa, un miembro no recibe aviso: el Worker lo para a los 5 s.
- Un grupo no congela ni para trabajos de menos prioridad para hacerse sitio: espera a que haya sitio.
- `group_wait_secs` cuenta desde que se lanzó el grupo, también tras un reinicio.

*Probado en el laboratorio y, el 16-12-2026, en tres equipos de verdad (ASUS, X280 por Wi-Fi y T410 por cable) con Ray 2.61, con el programa sin publicar: red privada, aislamiento, apagar el Wi-Fi de un nodo a mitad y tráfico cifrado.*
