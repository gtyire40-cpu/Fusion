# Fusion

**Computación distribuida y administración de recursos para ordenadores Linux.**
Open source · Rust · Linux · Apache 2.0 · Independiente del hardware

> Un sistema. Varias máquinas.

Fusion conecta varios ordenadores Linux, descubre sus capacidades, administra sus recursos y coordina la ejecución de trabajos desde un único sistema de control.

---

## 1. Qué es Fusion

Hoy, cada ordenador es una isla: tiene su CPU, su RAM, su GPU y su almacenamiento, y si uno está saturado mientras otro está inactivo, nadie aprovecha esa diferencia.

Fusion añade una capa de software que permite gestionar un conjunto de máquinas como un entorno coordinado. Desde un panel único podrás:

- Ver qué ordenadores están conectados y qué hardware tienen.
- Consultar su uso y disponibilidad en cada momento.
- Fijar cuántos recursos puede usar Fusion en cada equipo.
- Crear trabajos distribuidos, supervisarlos, cancelarlos y ver sus resultados y registros.

No es solo un monitor de hardware, ni un escritorio remoto, ni un sistema de archivos compartidos: es un administrador de recursos distribuidos con planificador (Scheduler), ejecución de trabajos, red propia y extensibilidad.

### Qué NO hace Fusion

Fusion **no** convierte varios ordenadores en uno solo. En concreto:

- No suma la RAM ni la VRAM de varios equipos.
- No permite que un juego convencional use la CPU o GPU de otro ordenador, ni aumenta los FPS.
- No distribuye cualquier aplicación sin adaptaciones: cada tarea debe ser compatible con un modelo distribuido.
- No garantiza que usar más equipos sea siempre más rápido.

Es una característica inherente a la computación distribuida: funciona bien con tareas que se pueden dividir en partes independientes (compilar, renderizar fotogramas, procesar datos) y mal con las que requieren comunicación constante y de baja latencia.

---

## 2. Cómo funciona

### Arquitectura Master-Worker

| Componente | Función |
| --- | --- |
| **Master** | Coordina el entorno: descubre y registra nodos, gestiona emparejamientos, crea trabajos, elige dónde ejecutarlos y guarda el estado en una base de datos local. También puede trabajar como Worker. |
| **Worker** | Agente ligero en segundo plano: detecta su hardware, informa de sus capacidades, recibe trabajos autorizados, aplica límites de recursos, los ejecuta y devuelve resultados. Tiene permisos limitados: no es un administrador remoto del equipo. |
| **Scheduler** | Parte del Master que decide qué nodo ejecuta cada trabajo según recursos, red y requisitos. |

### Subsistemas

- **Hardware Discovery:** detecta y describe CPU, GPU, RAM, almacenamiento y red con una estructura común, sin depender de un modelo concreto.
- **Resource Manager:** aplica políticas reales de uso (no solo muestra porcentajes). Incluye CPU Manager, GPU Manager, Memory Manager y Storage Manager. Los límites efectivos se implementan con cgroups v2 de Linux.
- **fusion-network:** comunicación entre equipos, con identificación, autenticación y cifrado.

### Tecnologías

| Tecnología | Función |
| --- | --- |
| Rust | Lenguaje principal |
| Tokio | Comunicación asíncrona |
| Tonic + Protocol Buffers | gRPC y definición de mensajes |
| TLS / mTLS | Cifrado y autenticación mutua |
| Serde | Serialización interna |
| mDNS | Descubrimiento local, sin nube |
| cgroups v2 | Límites de CPU y memoria |

### Principios de diseño

- **Hardware agnóstico:** Intel, AMD y ARM64; GPU NVIDIA, AMD e Intel mediante adaptadores. No se exige CUDA a quien no puede usarlo.
- **Linux, sin distribución ni escritorio concretos:** Ubuntu, Debian, Fedora, Arch, Mint, Pop!_OS, etc. Los equipos de desarrollo son solo bancos de prueba, no una dependencia.
- **Solo red local:** sin servidores externos ni servicios de terceros.
- **Descubrir no es autorizar:** que un ordenador aparezca en la red no significa que pueda ejecutar trabajos. Se requiere emparejamiento explícito.
- **Seguridad primero:** ejecutar trabajos remotos es ejecución remota de código, así que los Workers solo aceptan tipos de trabajo registrados.

### Conexiones

Ethernet (la opción más fiable), Wi-Fi (depende de la calidad de la red) y enlaces USB-C/Thunderbolt cuando el sistema permite un enlace IP. USB-C es un conector, no un protocolo de red, por lo que Fusion debe comprobar que exista un enlace IP utilizable.

### Mensajes del protocolo (previstos)

`NODE_REGISTER`, `NODE_STATUS`, `NODE_CAPABILITIES`, `JOB_SUBMIT`, `JOB_ACCEPT`, `JOB_START`, `JOB_PROGRESS`, `JOB_COMPLETE`, `JOB_FAILED`, `JOB_CANCEL`, `RESOURCE_UPDATE`, `NODE_DISCONNECT`

---

## 3. Hoja de ruta por fases

Cada fase deja algo funcionando y demostrable. No se pasa a la siguiente sin cumplir su criterio de finalización. Las tareas detalladas de cada fase están en [ROADMAP.md](ROADMAP.md).

### Fase 1: Red y emparejamiento seguro
- **Qué:** Master y Worker mínimos que se conectan y se identifican.
- **Cómo:** Rust con Tokio y Tonic; gRPC con mTLS; emparejamiento manual aprobado por el usuario; IP fija (sin mDNS todavía).
- **Listo cuando:** un Worker se registra en el Master e intercambian `NODE_REGISTER` y `NODE_STATUS`.

### Fase 2: Hardware Discovery básico
- **Qué:** cada Worker detecta y describe su CPU, RAM y red.
- **Cómo:** lectura del sistema (`/proc`, `/sys`) hacia una estructura común; el Master la guarda en una base de datos local.
- **Listo cuando:** un comando CLI muestra las capacidades de todos los nodos.

### Fase 3: Ejecución remota con límites
- **Qué:** el Master envía un trabajo, el Worker lo ejecuta y devuelve el resultado.
- **Cómo:** cgroups v2 para límites de CPU y memoria; mensajes de progreso, cancelación y error; detección de desconexiones y reintentos.
- **Listo cuando:** se lanza un trabajo remoto, se cancela, y se recupera correctamente tras cortar la red.

### Fase 4: Compilación distribuida (primer caso de uso real)
- **Qué:** repartir la compilación de un proyecto entre varios nodos.
- **Cómo:** entorno de compilación idéntico en todos (toolchain fijado o contenedor); división en unidades de compilación; recogida y enlazado de resultados. Se estudian distcc, icecream y sccache como referencia.
- **Listo cuando:** compilar un proyecto real con varios nodos es más rápido que hacerlo en uno solo. Aquí se mide el rendimiento antes de seguir.

### Fase 5: Scheduler y Resource Manager
- **Qué:** el Master decide automáticamente dónde ejecutar cada trabajo.
- **Cómo:** puntuación de nodos según CPU libre, RAM, red y arquitectura; presupuestos configurables por Worker (hilos y memoria).
- **Listo cuando:** los trabajos se reparten solos y respetan los límites configurados.

### Fase 6: Experiencia de uso
- **Qué:** que sea cómodo de instalar y usar.
- **Cómo:** descubrimiento mDNS (con emparejamiento explícito), dashboard, historial de trabajos y perfiles de funcionamiento (por ejemplo, un "modo juego" que pausa el Worker).
- **Listo cuando:** un usuario nuevo conecta un nodo sin editar archivos de configuración.

### Fase 7: Nuevos tipos de trabajo
- **Qué:** ampliar más allá de la compilación.
- **Cómo:** renderizado por fotogramas (p. ej. Blender), procesamiento de datos y Storage Manager con directorios autorizados (transferencias propias; NFS o SSHFS como alternativa).
- **Listo cuando:** un render se reparte entre dos nodos.

### Fase 8: GPU, ARM64 y más distribuciones
- **Qué:** soporte de GPU y de más plataformas.
- **Cómo:** adaptadores para NVIDIA (NVML/CUDA), AMD (AMDGPU/ROCm) e Intel (oneAPI); pruebas en Fedora, Debian y ARM64.
- **Listo cuando:** un trabajo con GPU corre en un nodo compatible y se rechaza en uno que no lo es.

---

## 4. Ciclo de vida de un trabajo

```text
Usuario ──► JOB_SUBMIT ──► Master
                             │ 1. Valida el trabajo y sus requisitos
                             │ 2. El Scheduler elige un nodo
                             ▼
                          JOB_ACCEPT ◄── Worker (comprueba que puede y que está autorizado)
                             │
                          JOB_START ──► el Worker ejecuta con límites (cgroups v2)
                             │
                          JOB_PROGRESS (periódico: estado, registros)
                             │
              ┌──────────────┼──────────────┐
         JOB_COMPLETE    JOB_FAILED     JOB_CANCEL
        (resultados)   (error, reintento) (a petición del usuario)
```

Casos especiales:

- **El Worker rechaza el trabajo:** el Scheduler elige otro nodo.
- **El Worker se desconecta:** el Master marca el trabajo como interrumpido y lo reasigna según la política de reintentos.
- **El Master se desconecta:** el Worker termina o cancela según la configuración del trabajo y no deja procesos huérfanos.
- **Timeout:** cada trabajo tiene un tiempo máximo; al superarlo se cancela.

---

## 5. Modelo de seguridad

Fusion ejecuta trabajos en otros ordenadores, por lo que equivale a una ejecución remota de código controlada. Se diseña con estas reglas:

| Medida | Descripción |
| --- | --- |
| **Emparejamiento explícito** | Un nodo solo se une tras aprobarlo el usuario. Descubrir un equipo no da permiso para usarlo. |
| **mTLS** | Master y Worker se autentican mutuamente con certificados; todo el tráfico va cifrado. |
| **Tipos de trabajo registrados** | El Worker solo ejecuta tipos de trabajo permitidos, no comandos arbitrarios. |
| **Permisos limitados** | El Worker corre sin privilegios de administrador y no es un acceso remoto completo al equipo. |
| **Límites de recursos** | CPU y memoria acotadas con cgroups v2, para que ningún trabajo sature el equipo. |
| **Almacenamiento autorizado** | Solo se comparten los directorios que el usuario autoriza. |
| **Red local** | Sin servidores externos ni nube. |

Las vulnerabilidades deben reportarse de forma privada (ver `SECURITY.md`).

---

## 6. Información que recopila Hardware Discovery

| Recurso | Datos |
| --- | --- |
| **CPU** | Fabricante, modelo, arquitectura, núcleos físicos, hilos lógicos, frecuencia, utilización, carga y temperatura (si está disponible). |
| **GPU** | Fabricante, modelo, memoria, controlador, API disponible, utilización, temperatura, disponibilidad; integrada o dedicada; varias por nodo. |
| **RAM** | Total, usada, disponible, libre, usada por trabajos de Fusion y presupuesto configurado. |
| **Almacenamiento** | Discos, particiones, sistemas de archivos, capacidad, espacio libre y directorios autorizados. |
| **Red** | Interfaces, IP local, tipo de conexión, velocidad de enlace, latencia y estado. |

Los datos que no estén disponibles en un equipo se tratan como opcionales: Fusion no debe fallar por no poder leer una temperatura.

La distinción entre **memoria total**, **disponibilidad real** y **presupuesto permitido para Fusion** es clave: el trabajo se ejecuta siempre en la RAM física del Worker; Fusion no crea memoria adicional para el Master.

---

## 7. Estructura prevista del repositorio

```text
fusion/
├── Cargo.toml              # workspace
├── crates/
│   ├── fusion-proto/       # mensajes Protocol Buffers
│   ├── fusion-network/     # gRPC, mTLS, mDNS
│   ├── fusion-discovery/   # Hardware Discovery
│   ├── fusion-resources/   # Resource Manager (CPU, memoria, almacenamiento, GPU)
│   ├── fusion-scheduler/   # planificador de trabajos
│   ├── fusion-master/      # servicio del Master
│   ├── fusion-worker/      # agente del Worker
│   └── fusion-cli/         # herramienta de línea de comandos
├── docs/
├── README.md
├── ROADMAP.md
├── CONTRIBUTING.md
├── SECURITY.md
└── LICENSE
```

La estructura puede cambiar a medida que avance el diseño.

---

## 8. Requisitos previstos

- Linux con kernel que soporte cgroups v2 (la mayoría de distribuciones actuales).
- Rust 1.85 o superior para compilar.
- Kernel de Linux 5.10 o superior recomendado; una distribución debe exponer cgroups v2 montado y utilizable.
- Red local entre los equipos (Ethernet recomendada).
- Para GPU: controladores y herramientas del fabricante (solo si se quiere usar GPU).

---

## 9. Estado del proyecto

Fases 0, 1 y 2 completadas. **Hito (28-11-2026):** primer trabajo remoto ejecutado entre dos equipos físicos: un ASUS con Pop!_OS como Master envió un trabajo a un ThinkPad T410 con Manjaro, que lo ejecutó y devolvió su salida. La conexión y la detección de hardware se han validado en dos equipos reales (AMD como Master e Intel como Worker) por Ethernet; la conexión por Wi-Fi aún no se ha probado. En curso: Fase 3 (ejecución remota con límites). La ejecución, cancelación, timeout, recuperación tras desconexiones y los límites con cgroups v2 están implementados; falta validarlos en equipos reales. Consulta [ROADMAP.md](ROADMAP.md) para el estado actualizado.

### Ejecutar el prototipo de la Fase 1

El certificado TLS del Master es válido siempre para el nombre fijo `fusion-master` y para todas sus IPs locales, y los Workers lo verifican por ese nombre con la CA que guardaron al emparejarse. Por eso no hace falta indicar ninguna dirección al arrancar, y un cambio de red (por ejemplo de un cable directo `10.10.10.1` al Wi-Fi `192.168.1.13`) no rompe la conexión. `--advertise-host` es opcional y añade un nombre o IP extra al certificado; una dirección mal escrita se rechaza al arrancar. Actualiza el Master antes que los Workers: un Worker nuevo no puede verificar a un Master antiguo. Arranca el Master:

```bash
cargo run -p fusion-cli -- master start
```

#### Emparejar con un código (recomendado)

En otra terminal del Master, genera un código de un solo uso:

```bash
cargo run -p fusion-cli -- master pair          # muestra p. ej. "Pairing code: 482-913" y espera
```

En el Worker nuevo, indica la IP del Master y escribe el código cuando lo pida (o pásalo con `--code 482-913`):

```bash
cargo run -p fusion-cli -- worker join 192.168.1.10
```

No hace falta comparar huellas: el intercambio SPAKE2 demuestra a los dos lados que conocen el mismo código y autentica la CA del Master. El código vale 10 minutos (`--ttl`), para un solo Worker y con 3 intentos; cada intento con un código erróneo gasta uno, y al tercero el código queda invalidado. Generar otro código invalida el anterior. Con `fusion master pair --require-approval`, el Worker además queda pendiente de `fusion master approve`. Las siguientes veces basta `worker join <IP>`: el Worker usa la CA y la identidad guardadas, sin código ni huella.

#### Emparejar con la huella (flujo original)

Sigue funcionando igual. La huella de la CA se muestra al arrancar el Master. En otro equipo, compárala y solicita el emparejamiento:

```bash
cargo run -p fusion-cli -- worker join 192.168.1.10 --fingerprint <HUELLA_SHA256>
```

El Worker queda esperando aprobación. En otra terminal del Master:

```bash
cargo run -p fusion-cli -- master pending
cargo run -p fusion-cli -- master approve <NODE_ID>
cargo run -p fusion-cli -- nodes list
```

También se puede rechazar una solicitud con `fusion master reject <NODE_ID>`. Para expulsar un Worker ya emparejado: `fusion master revoke <NODE_ID o nombre>`. Desde ese momento el Master lo rechaza en todas las conexiones, cierra su canal de trabajos en menos de un segundo (el Worker se detiene con un mensaje que lo explica), cancela sus trabajos pendientes y en curso, y `nodes list` lo muestra como `revoked`. La revocación no se deshace: para volver a usar ese equipo hay que emparejarlo de nuevo como un Worker nuevo. El Master acepta como mucho una solicitud de emparejamiento por segundo y 32 pendientes a la vez. El Worker permanece conectado y envía heartbeats hasta que se interrumpe con Ctrl+C. El prototipo usa los puertos TCP 50051 (emparejamiento con huella), 50052 (mTLS), 50053 (descarga de la CA) y 50054 (emparejamiento con código); permite esos puertos solo en la red local. Se pueden cambiar con `--pairing-bind`, `--node-bind`, `--ca-bind` y `--pairing-code-bind` en el Master, y con `--pairing-port`, `--node-port`, `--ca-port` y `--code-port` en el Worker.

La descarga inicial de la CA se hace por HTTP porque todavía no hay una raíz de confianza en el Worker. La seguridad depende de comparar la huella recibida con la mostrada en la consola del Master por un canal independiente antes de continuar. El Master firma solo solicitudes de certificado aprobadas y valida la prueba de posesión de la clave privada del Worker. Los certificados de nodo duran un año y la CA diez; la renovación aún no está implementada. Protege y respalda el directorio de datos del Master: contiene la clave privada de la CA. Desde la Fase 3 el prototipo también ejecuta trabajos (ver más abajo).

### Consultar hardware de un nodo

Después de emparejar el Worker, sus capacidades se envían al registrarse y se actualizan cada 30 segundos:

```bash
cargo run -p fusion-cli -- nodes show <NODE_ID>
cargo run -p fusion-cli -- nodes show <NODE_ID> --json
```

La detección lee CPU y memoria desde `/proc`, información de enlaces desde `/sys` e interfaces/IP desde el sistema. Temperatura, frecuencia, carga y velocidad del enlace se muestran como no disponibles cuando el equipo o sus permisos no las exponen. La latencia al Master se estima con el tiempo de respuesta del heartbeat. Los valores corresponden al Worker; Fusion no suma memoria entre máquinas.

### Ejecutar trabajos remotos (Fase 3)

Cada Worker abre un canal cifrado con el Master por el que recibe trabajos; el Master nunca se conecta al Worker. Los comandos `fusion job` se ejecutan en el Master:

```bash
cargo run -p fusion-cli -- job submit --node <NODE_ID_O_NOMBRE> echo hola mundo
cargo run -p fusion-cli -- job list
cargo run -p fusion-cli -- job logs <JOB_ID> --follow
cargo run -p fusion-cli -- job show <JOB_ID>
cargo run -p fusion-cli -- job cancel <JOB_ID>
```

Opciones de `job submit` (antes del tipo de trabajo, porque todo lo que va detrás se pasa como argumentos): `--timeout <segundos>` (por defecto 3600), `--retries <n>` (reintentos si el Worker se desconecta a mitad), `--memory <tamaño>` (p. ej. `512M`), `--cpus <núcleos>` (p. ej. `1.5`) y `--pids <n>` (máximo de procesos, p. ej. `50`). Requisitos de hardware, que el Worker comprueba antes de ejecutar nada y, si no los cumple, rechaza el trabajo: `--min-cpus <n>` (hilos lógicos), `--min-memory <tamaño>` (memoria disponible en ese momento) y `--architectures <lista>` (p. ej. `x86_64,aarch64`; se aceptan alias como `amd64` o `arm64`). Los requisitos dicen dónde puede ejecutarse un trabajo; los límites (`--memory`, `--cpus`, `--pids`), cuánto puede consumir. `fusion job show` muestra ambos por separado. Los identificadores de trabajo se pueden abreviar con un prefijo único.

**El Worker decide qué puede ejecutar.** El Master solo envía un *tipo de trabajo* y argumentos; el Worker lo traduce a un programa según su lista de tipos permitidos y lo ejecuta directamente, sin shell. Por defecto solo existen `echo` y `sleep`. Para añadir tipos, crea `job-types.json` en el directorio de datos del Worker (`~/.local/share/fusion/` por defecto):

```json
{
  "echo":  { "program": "/bin/echo",  "allow_args": true },
  "sleep": { "program": "/bin/sleep", "allow_args": true, "max_timeout_secs": 600 },
  "make-demo": { "program": "/usr/bin/make", "fixed_args": ["-C", "/home/yo/demo"], "allow_args": false }
}
```

`program` debe ser una ruta absoluta; `fixed_args` va siempre delante de los argumentos del Master; con `allow_args: false` el Master no puede añadir argumentos. Si el archivo existe, sustituye a los tipos por defecto. Registra solo programas en los que confíes: un tipo como `/bin/sh` con argumentos permitidos equivale a ejecución arbitraria.

Cada trabajo corre como el usuario del Worker (que se niega a correr como root), en un directorio temporal propio, con un entorno mínimo y en su propio grupo de procesos. Cancelar o superar el timeout envía SIGTERM al grupo y SIGKILL a los 5 s. Si el Worker pierde la conexión con el Master, detiene sus trabajos y reintenta conectar cada 5 s; el Master marca esos trabajos como interrumpidos o los vuelve a encolar según `--retries`. 
### Límites de recursos (Fase 3b)

Cada trabajo corre en su propio cgroup v2 con límites de memoria (`memory.max`, sin swap), CPU (`cpu.max`) y número de procesos (`pids.max`). Un trabajo que supera su memoria lo detiene el kernel y queda en estado `oom_killed`; uno que intenta usar más CPU se frena sin afectar al resto del equipo; y al terminar o cancelarse se elimina todo lo que haya en su cgroup, incluidos procesos que hayan escapado del grupo de procesos (`setsid`).

El propietario del Worker fija un **presupuesto** para todos los trabajos juntos; por defecto, la mitad de la RAM, todos los hilos menos uno y 1024 procesos:

```bash
fusion worker join <ip> --fingerprint <HUELLA> --max-job-memory 4G --max-job-cpus 2 --max-job-pids 512
```

Un trabajo sin `--memory`/`--cpus`/`--pids` recibe el presupuesto completo; uno que pide más que el presupuesto se rechaza (nunca se reduce en silencio). `fusion job show <id>` muestra los límites pedidos y los aplicados.

**Requisitos.** El Worker necesita un cgroup delegado solo para él. Si no lo tiene, se relanza automáticamente con `systemd-run --user --scope -p Delegate=yes` (desactivable con `--no-systemd-scope`). Al arrancar indica `Resource limits: cgroups v2 at ...` si todo está bien. Si los límites no se pueden aplicar, **el Worker rechaza los trabajos** salvo que se arranque con `--allow-unlimited` (no recomendado).

Comprueba qué controladores delega systemd a tu usuario:

```bash
cat /sys/fs/cgroup/user.slice/user-$(id -u).slice/user@$(id -u).service/cgroup.controllers
```

Hacen falta `memory` y `pids` (sin ellos el Worker no aplica límites y rechaza los trabajos). `cpu` es opcional: sin él la CPU no se limita, el Worker lo avisa al arrancar y rechaza los trabajos que piden `--cpus`, en vez de aceptar un límite que no puede imponer. En systemd anterior a la versión 252 (por ejemplo Ubuntu/Pop!_OS 22.04) `cpu` no se delega por defecto. Para activarlo, una sola vez y como administrador:

```bash
sudo mkdir -p /etc/systemd/system/user@.service.d
printf '[Service]\nDelegate=cpu cpuset io memory pids\n' | sudo tee /etc/systemd/system/user@.service.d/delegate.conf
sudo systemctl daemon-reload   # y cierra y vuelve a abrir la sesión
```

La prueba con cgroups reales no puede ejecutarse dentro de sandboxes (por ejemplo, VS Code en Flatpak). Desde una terminal normal:

```bash
cargo test -p fusion-cli --test phase3b_limits -- --ignored --nocapture
```

## 10. Contribuir

Contribuciones, ideas y críticas son bienvenidas. Antes de empezar, consulta [ROADMAP.md](ROADMAP.md) para ver en qué fase está el proyecto y `CONTRIBUTING.md` para las normas.

## 11. Licencia

Apache License 2.0.
