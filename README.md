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
| SPAKE2 | Emparejamiento con un código corto, sin comparar huellas |
| SQLite | Estado del Master (nodos, trabajos, códigos) |
| Serde | Serialización interna |
| mDNS / DNS-SD | Descubrimiento del Master en la red local, sin nube (crate `mdns-sd`) |
| cgroups v2 | Límites de CPU, memoria y procesos |

### Principios de diseño

- **Hardware agnóstico:** Intel, AMD y ARM64; GPU NVIDIA, AMD e Intel mediante adaptadores. No se exige CUDA a quien no puede usarlo.
- **Linux, sin distribución ni escritorio concretos:** Ubuntu, Debian, Fedora, Arch, Mint, Pop!_OS, etc. Los equipos de desarrollo son solo bancos de prueba, no una dependencia.
- **Solo red local:** sin servidores externos ni servicios de terceros.
- **Descubrir no es autorizar:** que un ordenador aparezca en la red no significa que pueda ejecutar trabajos. Se requiere emparejamiento explícito.
- **Seguridad primero:** ejecutar trabajos remotos es ejecución remota de código, así que los Workers solo aceptan tipos de trabajo registrados.

### Conexiones

Ethernet (la opción más fiable), Wi-Fi (depende de la calidad de la red) y enlaces USB-C/Thunderbolt cuando el sistema permite un enlace IP. USB-C es un conector, no un protocolo de red, por lo que Fusion debe comprobar que exista un enlace IP utilizable.

### Servicios del protocolo

Definidos en [`fusion.proto`](crates/fusion-proto/proto/fusion.proto):

| Servicio | Puerto | Para qué |
| --- | --- | --- |
| `CodePairingService` | 50054 | Emparejar con un código de un solo uso (SPAKE2). |
| `PairingService` | 50051 (TLS) | Emparejar con huella y aprobación manual (flujo original). |
| Descarga de la CA | 50053 (HTTP) | Solo para el flujo con huella. |
| `NodeService` | 50052 (mTLS) | Registro (`NODE_REGISTER`), heartbeat (`NODE_STATUS`) y capacidades (`RESOURCE_UPDATE`). |
| `JobService` | 50052 (mTLS) | Canal de trabajos que abre el Worker: `JOB_SUBMIT`, `JOB_ACCEPT`, `JOB_START`, `JOB_PROGRESS`, `JOB_COMPLETE`, `JOB_FAILED`, `JOB_CANCEL`. |
| `RemoteBuildService` | 50052 (mTLS) | Builds lanzados desde otro nodo con permiso: subir su compilador empaquetado, colocar unidades (`Place`) y preguntar cuántas pueden compilar a la vez (`Capacity`). |
| `BuildService` | `build.sock` (socket Unix, `0600`) | Builds y `fusion unit compile` en el equipo del Master. |

**Versión del protocolo.** Al registrarse, el Worker indica qué versiones del protocolo habla y el Master elige la más alta que hablen los dos (versión actual: 5; la 3 añade las unidades de compilación, la 4 conserva los trabajos durante los cortes de red y la 5 envía las unidades comprimidas contra otra anterior). Si no hay ninguna común, el Worker se detiene con un mensaje que dice qué equipo actualizar, en vez de reintentar. Los binarios anteriores a esta negociación siguen funcionando en los dos sentidos.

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

### Fase 3.5: Descubrimiento y emparejamiento sin configuración
- **Qué:** unir un equipo nuevo sin escribir huellas ni IPs, y que los Workers se reconecten solos.
- **Cómo:** identidad estable del Master (`fusion-master`), código corto de un solo uso con SPAKE2, direcciones recordadas, revocación y mDNS (adelantado de la Fase 6). Diseño en [docs/descubrimiento-y-emparejamiento.md](docs/descubrimiento-y-emparejamiento.md).
- **Listo cuando:** con un cable directo y sin DHCP, un Worker nuevo se empareja escribiendo solo el código y se reconecta solo tras reiniciar cualquiera de los dos equipos.

### Fase 4: Compilación distribuida (primer caso de uso real)
- **Qué:** que el usuario espere menos al compilar, usando todos sus equipos.
- **Cómo:** una caché por contenido, el reparto de unidades entre nodos con un algoritmo que mide la velocidad real de cada equipo (sin suponer nada del hardware), la compilación anticipada mientras se edita y el compilador enviado a cada nodo para que todos usen exactamente el mismo. Diseño en [docs/compilacion-distribuida.md](docs/compilacion-distribuida.md).
- **Listo cuando:** compilar un proyecto real con varios nodos es más rápido que hacerlo en uno solo. Aquí se mide el rendimiento antes de seguir.

### Fase 5: Scheduler y Resource Manager
- **Qué:** el Master decide automáticamente dónde ejecutar cada trabajo.
- **Cómo:** puntuación de nodos según CPU libre, RAM, red y arquitectura; presupuestos configurables por Worker (hilos y memoria).
- **Listo cuando:** los trabajos se reparten solos y respetan los límites configurados.

### Fase 6: Experiencia de uso
- **Qué:** que sea cómodo de instalar y usar.
- **Cómo:** paquetes y servicio systemd, dashboard, historial de trabajos y perfiles de funcionamiento (por ejemplo, un "modo juego" que pausa el Worker). El descubrimiento mDNS se adelantó a la Fase 3.5.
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

- **El Worker rechaza el trabajo** (tipo no permitido, requisitos no cumplidos o límites que no puede aplicar): hoy queda `rejected` con el motivo; con el Scheduler (Fase 5) se elegirá otro nodo.
- **Se corta la conexión** (un corte de Wi-Fi, un reinicio del Master): el Worker sigue con sus trabajos hasta 120 s mientras se reconecta y guarda el resultado de los que terminan durante el corte. Al volver le dice al Master qué trabajos conserva y le entrega esos resultados; el Master los retoma sin contarlo como un intento más. Si en 120 s no vuelve, el Worker los detiene, sin dejar procesos huérfanos, y el Master los marca como interrumpidos o los vuelve a encolar según `--retries`. Lo mismo si se reinicia el Master y el Worker no vuelve: pasados 150 s, el Master da por interrumpidos los trabajos que nadie recuperó. *(Protocolo 4; con un Worker o un Master anterior, el Worker detiene sus trabajos al perder la conexión, como antes.)*
- **Timeout:** cada trabajo tiene un tiempo máximo; al superarlo se cancela.

Hoy el nodo se indica con `--node`; los pasos del Scheduler llegan en la Fase 5.

---

## 5. Modelo de seguridad

Fusion ejecuta trabajos en otros ordenadores, por lo que equivale a una ejecución remota de código controlada. Se diseña con estas reglas:

| Medida | Descripción |
| --- | --- |
| **Emparejamiento explícito** | Un nodo solo se une con un código de un solo uso que el operador genera en el Master, o tras aprobarlo a mano. Descubrir un equipo no da permiso para usarlo. |
| **Código protegido con SPAKE2** | Cada conexión permite probar un solo código y no se pueden probar códigos sin conexión; 3 intentos, 10 minutos y un solo uso. |
| **mTLS** | Master y Worker se autentican mutuamente con certificados de la CA del Master; todo el tráfico de nodos va cifrado. |
| **Revocación** | `fusion master revoke` expulsa un Worker: se le rechaza en todas las conexiones y se cancelan sus trabajos. |
| **Tipos de trabajo registrados** | El Worker solo ejecuta tipos de trabajo permitidos, sin shell, no comandos arbitrarios. |
| **Permisos limitados** | El Worker corre sin privilegios de administrador (se niega a correr como root) y no es un acceso remoto completo al equipo. |
| **Límites de recursos** | CPU, memoria y número de procesos acotados con cgroups v2, para que ningún trabajo sature el equipo. Si no se pueden aplicar, el Worker rechaza los trabajos. |
| **Almacenamiento autorizado** | Solo se compartirán los directorios que el usuario autorice (previsto, Fase 7). |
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

## 7. Estructura del repositorio

```text
fusion/
├── Cargo.toml              # workspace
├── crates/
│   ├── fusion-proto/       # mensajes Protocol Buffers
│   ├── fusion-network/     # CA, certificados, mTLS y emparejamiento por código (SPAKE2)
│   ├── fusion-discovery/   # Hardware Discovery (CPU, RAM, red)
│   ├── fusion-resources/   # límites con cgroups v2 y presupuesto del Worker
│   ├── fusion-scheduler/   # algoritmo de reparto de las unidades de compilación (Fase 4c)
│   ├── fusion-build/       # fusion build, fusion cc, caché, paquetes del compilador y sandbox (Fase 4)
│   ├── fusion-master/      # servicio del Master
│   ├── fusion-worker/      # agente del Worker
│   └── fusion-cli/         # herramienta de línea de comandos
├── docs/                   # diseños detallados
├── bench/                  # scripts de medida (Fase 4)
├── ci/                     # pruebas en varias distribuciones (Docker)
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
- Para compilar con Fusion (Fase 4): `gcc` o `clang` en el equipo que compila (y `ldd`, incluido en cualquier distribución). Los Workers que compilan para otros necesitan **bubblewrap** (`bwrap`) y que el núcleo permita espacios de nombres de usuario; no necesitan compilador propio.
- Probado automáticamente en Debian, Ubuntu, Fedora, Arch, openSUSE y Alpine (glibc y musl): ver `ci/distro-test.sh`.
- Para GPU: controladores y herramientas del fabricante (solo si se quiere usar GPU).

---

## 9. Estado del proyecto

- **Fases 0, 1, 2 y 3 completadas** y validadas en dos equipos físicos: un ASUS TUF Gaming A16 con Pop!_OS como Master y un ThinkPad T410 con Manjaro como Worker, por Ethernet y por Wi-Fi.
- **Fase 3:** ejecución remota, cancelación, timeout, recuperación tras cortes de red y reinicios del Master, y límites con cgroups v2 (memoria, CPU y procesos), probados en los dos equipos. El 07-12-2026 se repitieron con el X280 la prueba de límites y la salida en directo; quedan los requisitos en el T410 y el corte de un cable Ethernet.
- **Fase 3.5** (descubrimiento y emparejamiento sin configuración): identidad estable del Master, emparejamiento con un código corto (SPAKE2), descubrimiento mDNS, reconexión sin IP, revocación y borrado de Workers, y negociación de la versión del protocolo. El criterio de finalización se cumplió en los dos equipos el 01-12-2026; la negociación de versión con un binario anterior se validó el 07-12-2026; falta la conexión solo por `fe80::`.
- **En curso: Fase 4** (compilación distribuida). Implementado y probado de forma automática, en seis distribuciones: caché, paquete del compilador y sandbox, reparto en el Master con calibración, copias y lo aprendido guardado, builds desde otros equipos con permiso, unidades caras por adelantado, `fusion watch`, conservación de trabajos durante cortes, versiones en cada trabajo y copias de la base de datos. Después de la primera prueba real entre el ASUS y el X280 por Wi-Fi (06-12-2026, sin mejora), se añadieron la caché compartida en el Master, los aciertos sin preprocesar, las unidades comprimidas (protocolo 5) y la decisión de compilar en el equipo lo que tardaría más en llegar por la red; en un laboratorio simulado con Docker, el build con el Wi-Fi malo pasó de 860 s a unos 67 s. El 07-12-2026, por primera vez en los equipos reales, Git compilado desde el X280 con ayuda del ASUS tardó 24,2 s frente a 97,5 s sin Fusion. Con AWS-LC desde el X280, el preprocesado en el Worker acelera `fusion watch` pero hace el build tras un cambio un 10-15 % más lento, porque sus unidades son cortas y preprocesarlas en el Worker les añade unos 40 ms a cada una. Falta el resto de validaciones (cable y T410) antes de darlo por terminado. De la parte 4g están hechos el preprocesado en el Worker y el trabajo en segundo plano con `fusion watch`; falta validarlos por cable y con el T410.

Consulta [ROADMAP.md](ROADMAP.md) para el detalle y las pruebas pendientes.

### Primeros pasos

Compila con `cargo build --release` o usa `cargo run -p fusion-cli -- <orden>` como en los ejemplos. Arranca el Master:

```bash
cargo run -p fusion-cli -- master start
```

#### Emparejar con un código (recomendado)

En otra terminal del Master, genera un código de un solo uso:

```bash
cargo run -p fusion-cli -- master pair          # muestra p. ej. "Pairing code: 482-913" y espera
```

En el Worker nuevo, escribe el código cuando lo pida, con o sin guion (o pásalo con `--code 482-913`, útil en scripts):

```bash
cargo run -p fusion-cli -- worker join                 # busca el Master en la red (mDNS)
cargo run -p fusion-cli -- worker join 192.168.1.10    # o indica su IP
```

Sin IP, el Worker escucha unos segundos los anuncios mDNS del Master (`_fusion._tcp`) y se conecta a la mejor dirección: Ethernet antes que Wi-Fi e IPv4 antes que IPv6, también direcciones IPv6 de enlace local (`fe80::`), que existen aunque no haya router ni DHCP. Si ve varios Masters, los nombra y pide elegir con `--master <nombre>`. `fusion worker discover` muestra lo que se ve en la red.

No hace falta comparar huellas: el intercambio SPAKE2 demuestra a los dos lados que conocen el mismo código y autentica la CA del Master. El código vale 10 minutos (`--ttl`), para un solo Worker y con 3 intentos; cada intento con un código erróneo gasta uno, y al tercero el código queda invalidado. Generar otro código invalida el anterior. Con `fusion master pair --require-approval`, el Worker además queda pendiente de `fusion master approve`.

#### Volver a conectar

Un Worker ya emparejado guarda su identidad, la CA del Master y las últimas direcciones donde lo encontró (`worker-identity.json` en su directorio de datos). Las siguientes veces basta:

```bash
cargo run -p fusion-cli -- worker join            # sin IP, código ni huella
cargo run -p fusion-cli -- worker join 10.10.10.1 # o con una dirección nueva, que se prueba primero
```

En cada intento de conexión prueba la IP indicada y después las recordadas; si ninguna responde, busca por mDNS el Master con su CA. Se queda con la primera dirección que demuestra, por TLS, ser su Master: un anuncio falso no sirve de nada. Si el Master no está accesible (por ejemplo, al reiniciar los dos equipos), un Worker ya emparejado sigue reintentando cada 5 s hasta que vuelve; uno nuevo se detiene en el primer error para avisar de una dirección mal escrita.

El certificado TLS del Master es válido siempre para el nombre fijo `fusion-master` y para todas sus IPs locales, y los Workers lo verifican por ese nombre con la CA que guardaron. Por eso un cambio de red (por ejemplo de un cable directo `10.10.10.1` al Wi-Fi `192.168.1.13`) no rompe la conexión ni exige reiniciar el Master. `--advertise-host` es opcional y añade un nombre o IP extra al certificado; una dirección mal escrita se rechaza al arrancar. Actualiza el Master antes que los Workers: un Worker nuevo no puede verificar a un Master antiguo.

#### Emparejar con la huella (flujo original)

Sigue funcionando igual, y los Workers emparejados así siguen conectando sin cambios. La huella de la CA se muestra al arrancar el Master. En otro equipo, compárala y solicita el emparejamiento:

```bash
cargo run -p fusion-cli -- worker join 192.168.1.10 --fingerprint <HUELLA_SHA256>
```

El Worker queda esperando aprobación. En otra terminal del Master:

```bash
cargo run -p fusion-cli -- master pending
cargo run -p fusion-cli -- master approve <NODE_ID>
cargo run -p fusion-cli -- nodes list
```

También se puede rechazar una solicitud con `fusion master reject <NODE_ID>`. En este flujo, la CA se descarga por HTTP porque el Worker todavía no tiene una raíz de confianza: la seguridad depende de comparar la huella recibida con la que muestra la consola del Master, por un canal independiente, antes de continuar. El Master acepta como mucho una solicitud por segundo y 32 pendientes a la vez.

#### Expulsar un Worker

```bash
cargo run -p fusion-cli -- master revoke <NODE_ID o nombre>
```

Desde ese momento el Master lo rechaza en todas las conexiones, cierra su canal de trabajos en menos de un segundo (el Worker se detiene con un mensaje que lo explica), cancela sus trabajos pendientes y en curso, y `nodes list` lo muestra como `revoked`. La revocación no se deshace: para volver a usar ese equipo hay que emparejarlo de nuevo como un Worker nuevo (apartando antes su `worker-identity.json` y su directorio `worker-<id>`).

Un Worker revocado sigue apareciendo en `nodes list` como `revoked`. Para borrarlo del todo:

```bash
cargo run -p fusion-cli -- master forget <NODE_ID o nombre>
```

`forget` solo acepta Workers ya revocados (así no se puede borrar por error uno autorizado) y se niega si el nombre es ambiguo: usa entonces el ID. Borra su registro, su solicitud de emparejamiento y sus trabajos con sus registros. Su identidad sigue bloqueada: si algún día intenta conectarse con ella, el Master la rechaza. Revocar bloquea el acceso; olvidar borra los datos.

#### Puertos y cortafuegos

| Puerto | Uso |
| --- | --- |
| TCP 50052 | Conexión mTLS de los Workers (siempre necesario). |
| TCP 50054 | Emparejamiento con código. |
| TCP 50051 y 50053 | Emparejamiento con huella (flujo original). |
| UDP 5353 | Anuncio y búsqueda mDNS (opcional: sin él, indica la IP del Master). |

Los Workers no abren ningún puerto: siempre se conectan ellos al Master, así que en un Worker no hace falta ninguna regla de entrada para TCP.

El Master escucha por defecto en `[::]`, que acepta IPv4 e IPv6 (si el equipo no tiene IPv6, usa `0.0.0.0` y lo avisa). Abre esos puertos solo a la red local. Por ejemplo, con ufw en el Master: `sudo ufw allow from 192.168.1.0/24 to any port 50051:50054 proto tcp`. Se pueden cambiar con `--pairing-bind`, `--node-bind`, `--ca-bind` y `--pairing-code-bind` en el Master, y con `--pairing-port`, `--node-port`, `--ca-port` y `--code-port` en el Worker. Con ufw, mDNS se permite con `sudo ufw allow from 192.168.1.0/24 to any port 5353 proto udp`; con firewalld, `sudo firewall-cmd --add-service=mdns --permanent`. Avahi puede seguir funcionando: comparten el puerto.

El Master se anuncia en todas las interfaces salvo loopback, con los puertos que de verdad tiene abiertos (si un servicio escucha solo en una dirección que no se anuncia, su puerto no se anuncia); `--mdns-interface <nombre>` (repetible) lo limita, por ejemplo para no anunciarse en `docker0`, y `--no-mdns` lo desactiva. El Worker también acepta `--no-mdns`. Descubrir un Master no autoriza nada: un Worker nuevo sigue necesitando el código, y uno emparejado solo acepta al Master que demuestra tener su CA.

**Cable directo sin router ni DHCP.** Linux da una dirección `fe80::` a cada interfaz Ethernet activa, y con ella mDNS y Fusion funcionan sin configurar IPs. Si NetworkManager desactiva la conexión por cable al no recibir DHCP, compruébalo con `ip -6 addr` y deja la conexión solo en enlace local: `nmcli connection modify "<conexión>" ipv4.method link-local ipv6.method link-local` (o asigna IPs fijas, por ejemplo `10.10.10.1/24` y `10.10.10.2/24`). Para indicar a mano una dirección `fe80::` hay que añadir su interfaz, como hace `ip -6 addr`: `fusion worker join fe80::67e6:ee4b:c9d2:678d%enp0s25`. Sin la interfaz se rechaza, porque la misma `fe80::` puede existir en cada enlace.

Los certificados de nodo duran un año y la CA diez; la renovación aún no está implementada. Protege el directorio de datos del Master (`~/.local/share/fusion/` por defecto): contiene la clave privada de la CA y la base de datos.

**Copias de la base de datos.** El Master hace una copia al día en `backups/` dentro de su directorio de datos y guarda las 7 últimas; también hace una antes de cada cambio del esquema de la base de datos. Las copias se hacen en caliente (con la API de copia de SQLite, coherentes aunque el Master esté escribiendo) y se comprueban antes de guardarlas.

```bash
fusion master backup                       # ahora, en backups/
fusion master backup --output /media/usb/fusion.sqlite3
fusion master restore backups/manual-2026-12-06T10-20-30Z.sqlite3   # con el Master parado
```

`restore` se niega si el Master está en marcha (el Master mantiene un cerrojo, `master.lock`, que tampoco deja arrancar un segundo Master con el mismo directorio de datos), comprueba la copia y guarda la base de datos que sustituye junto a ella (`fusion.sqlite3.before-restore-…`), sin borrarla. Las copias no incluyen la CA (`ca.pem`, `ca-key.pem`): guárdalas aparte y mantén `ca-key.pem` en privado, porque con ella se pueden crear nodos.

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
cargo run -p fusion-cli -- job submit echo hola mundo        # el Master elige el Worker
cargo run -p fusion-cli -- job submit --node <NODE_ID_O_NOMBRE> echo hola mundo
cargo run -p fusion-cli -- job list
cargo run -p fusion-cli -- job logs <JOB_ID> --follow
cargo run -p fusion-cli -- job show <JOB_ID>
cargo run -p fusion-cli -- job cancel <JOB_ID>
cargo run -p fusion-cli -- job retry <JOB_ID>                # otra vez, si terminó sin completarse
```

**Sin `--node`, el Master elige el Worker (Fase 5a).** Entre los Workers conectados, descarta los que no tienen ese tipo de trabajo, no cumplen los requisitos o no tienen sitio en su presupuesto, y elige el que tiene más CPU libre en proporción a su presupuesto (a igualdad, el de más memoria disponible). Un trabajo que no pide `--cpus` ni `--memory` ocupa todo el presupuesto de su Worker, así que ningún Worker supera su límite: si no cabe en ninguno, espera en la cola hasta que uno quede libre. Para que quepan varios trabajos a la vez en un Worker, pide `--cpus` y `--memory`. `fusion job show` dice por qué se eligió ese Worker y no los demás, o por qué espera. Si el trabajo se reintenta (`--retries`), se vuelve a elegir. Un Worker de una versión anterior no dice qué tipos acepta: solo recibe trabajos con `--node`. Diseño: [docs/planificador.md](docs/planificador.md).

Opciones de `job submit` (antes del tipo de trabajo, porque todo lo que va detrás se pasa como argumentos): `--timeout <segundos>` (por defecto 3600, o el máximo del tipo de trabajo en ese Worker si es menor), `--retries <n>` (reintentos), `--retry-on <causas>` (qué fallos usan esos reintentos, ver abajo), `--priority low|normal|high` (la cola sale por prioridad y, a igualdad, por antigüedad; por defecto `normal`), `--memory <tamaño>` (p. ej. `512M`), `--cpus <núcleos>` (p. ej. `1.5`) y `--pids <n>` (máximo de procesos, p. ej. `50`). Requisitos de hardware, que el Worker comprueba antes de ejecutar nada y, si no los cumple, rechaza el trabajo: `--min-cpus <n>` (hilos lógicos), `--min-memory <tamaño>` (memoria disponible en ese momento) y `--architectures <lista>` (p. ej. `x86_64,aarch64`; se aceptan alias como `amd64` o `arm64`). Los requisitos dicen dónde puede ejecutarse un trabajo; los límites (`--memory`, `--cpus`, `--pids`), cuánto puede consumir. `fusion job show` muestra ambos por separado. Los identificadores de trabajo se pueden abreviar con un prefijo único.

**Reintentos (Fase 5b).** `--retry-on` dice qué fallos se reintentan, separados por comas: `disconnect` (el Worker se fue a mitad; es el valor por defecto, como antes), `error` (no pudo arrancar), `exit` (terminó con un código distinto de 0 o lo mató una señal), `timeout`, `oom` (superó su límite de memoria) y `rejected` (el Worker lo rechazó). Por ejemplo, `--retries 3 --retry-on exit,timeout`. Tras un fallo del propio trabajo, el Master espera 1 s antes del primer reintento, 2 s antes del segundo, 4 s… (como mucho 60 s); tras una desconexión, lo reintenta enseguida. Una cancelación nunca se reintenta. `fusion job logs` muestra cada reintento y, si no se reintenta, por qué. Un tipo de trabajo con `"idempotent": false` en `job-types.json` (ejecutarlo dos veces no es seguro, por ejemplo porque envía algo) nunca se reintenta solo: queda terminado y `fusion job retry <id>` lo vuelve a encolar cuando decidas. `fusion job retry` sirve para cualquier trabajo que terminó sin completarse (`failed`, `timed_out`, `oom_killed`, `interrupted`, `rejected` o `cancelled`) y le da un intento más.

**El Worker decide qué puede ejecutar.** El Master solo envía un *tipo de trabajo* y argumentos; el Worker lo traduce a un programa según su lista de tipos permitidos y lo ejecuta directamente, sin shell. Por defecto solo existen `echo` y `sleep`. Para añadir tipos, crea `job-types.json` en el directorio de datos del Worker (`~/.local/share/fusion/` por defecto):

```json
{
  "echo":  { "program": "/bin/echo",  "allow_args": true },
  "sleep": { "program": "/bin/sleep", "allow_args": true, "max_timeout_secs": 600 },
  "make-demo": { "program": "/usr/bin/make", "fixed_args": ["-C", "/home/yo/demo"], "allow_args": false }
}
```

`program` debe ser una ruta absoluta; `fixed_args` va siempre delante de los argumentos del Master; con `allow_args: false` el Master no puede añadir argumentos. `max_timeout_secs` es el tiempo máximo que admite ese tipo. `"idempotent": false` marca un tipo que no debe repetirse solo tras un fallo (por defecto se considera repetible). Sin `--timeout`, el trabajo usa ese máximo; con un `--timeout` mayor, el Worker lo rechaza y dice qué valor usar. (Un Worker de antes de esto rechaza también el valor por defecto si su tipo admite menos de 3600 s.) Si el archivo existe, sustituye a los tipos por defecto. Registra solo programas en los que confíes: un tipo como `/bin/sh` con argumentos permitidos equivale a ejecución arbitraria.

Cada trabajo corre como el usuario del Worker (que se niega a correr como root), en un directorio temporal propio que empieza vacío en cada intento (nunca ve ficheros de un intento anterior), con un entorno mínimo y en su propio grupo de procesos. Cancelar o superar el timeout envía SIGTERM al grupo y SIGKILL a los 5 s. Si el Worker pierde la conexión con el Master, reintenta conectar cada 5 s y conserva sus trabajos hasta 120 s (ver [Ciclo de vida de un trabajo](#4-ciclo-de-vida-de-un-trabajo)). La salida de un trabajo reintentado queda a continuación de la del intento anterior, separada por una línea `retrying (attempt N of M)`.

**Qué procesó cada trabajo.** `fusion job show` dice con qué versión de Fusion lo procesó el Worker, la versión del tipo de trabajo y el SHA-256 del programa que se ejecutó, para saber después qué resultados salieron de qué versión. La versión del tipo se declara en `job-types.json` con `"version": "2.1"` (opcional; sin ella, el SHA-256 del programa ya distingue un programa cambiado). Un Worker anterior que no la conoce no acepta ese campo.

### Límites de recursos (Fase 3b)

Cada trabajo corre en su propio cgroup v2 con límites de memoria (`memory.max`, sin swap), CPU (`cpu.max`) y número de procesos (`pids.max`). Un trabajo que supera su memoria lo detiene el kernel y queda en estado `oom_killed`; uno que intenta usar más CPU se frena sin afectar al resto del equipo; y al terminar o cancelarse se elimina todo lo que haya en su cgroup, incluidos procesos que hayan escapado del grupo de procesos (`setsid`).

El propietario del Worker fija un **presupuesto** para todos los trabajos juntos; por defecto, la mitad de la RAM, todos los hilos menos uno y 1024 procesos:

```bash
fusion worker join --max-job-memory 4G --max-job-cpus 2 --max-job-pids 512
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

### Compilar con la caché de Fusion (Fase 4a)

`fusion build` ejecuta tu build de siempre y hace pasar cada llamada al compilador por Fusion. Funciona sin Master ni Workers, en un solo equipo:

```bash
fusion build -- make -j8
# fusion: 330 compilations: 312 from the cache, 18 compiled; 12 other compiler calls (linking, checks) ran as usual
```

- **Cómo lo hace:** pone al principio del `PATH` unos enlaces llamados `cc`, `gcc`, `g++`, `c++`, `clang` y `clang++`, así que funciona con make, autotools, Meson y Ninja, aunque el Makefile fije `CC = gcc`. En CMake, que guarda la ruta del compilador al configurar, usa el lanzador: `cmake -DCMAKE_C_COMPILER_LAUNCHER="fusion;cc" -DCMAKE_CXX_COMPILER_LAUNCHER="fusion;cc" …`. También se puede llamar directamente: `fusion cc gcc -O2 -c foo.c -o foo.o`.
- **Cuándo ayuda:** cuando `make` cree que hay que recompilar algo que ya se compiló igual: después de `make clean`, al cambiar de rama y volver, al deshacer un cambio o al volver a las opciones anteriores. Medido con 330 ficheros reales (AWS-LC): 16,6 s sin Fusion, 0,79 s con la caché llena, y los 330 `.o` idénticos byte a byte a los del compilador.
- **Seguridad del resultado:** la huella de cada fichero incluye su código ya preprocesado (todas las cabeceras), el compilador exacto (su binario) y las opciones, así que un cambio en cualquier cabecera nunca reutiliza un resultado antiguo. Solo se guardan compilaciones sin errores; los avisos se vuelven a mostrar.
- **Con ccache, sccache, distcc o icecc instalados:** si sus enlaces (`gcc`, `cc`…) están en el `PATH`, Fusion los salta y usa el compilador real, para que la huella cambie cuando se actualiza el compilador.
- **Nunca rompe el build:** enlazar, `-E`, opciones que generan ficheros extra (`--coverage`, `-gsplit-dwarf`, `-save-temps`…) o cualquier problema de Fusion hacen que el compilador se ejecute tal cual.
- **La caché:** está en `~/.cache/fusion/cc` (o en `FUSION_CACHE_DIR`), con un máximo de 5 GiB (`FUSION_CACHE_SIZE=10G`); se borra primero lo que lleva más tiempo sin usarse. `fusion cache stats` y `fusion cache clear`. Con `FUSION_DISABLE=1` no se usa, y con `FUSION_DEBUG=1` se ve qué hace en cada fichero.

### Compilar una unidad en otro equipo (Fase 4b)

El Worker acepta unidades de compilación solo si su dueño lo permite:

```bash
fusion worker join --compile-units      # necesita bubblewrap (paquete bubblewrap)
```

Las unidades se compilan con **el compilador del equipo del Master**, que viaja empaquetado con sus bibliotecas y se ejecuta en un sandbox de bubblewrap sin red, con ese paquete como único sistema de ficheros y dentro de los límites del Worker. Así todos los nodos usan exactamente el mismo compilador, sea cual sea su distribución.

En el equipo del Master:

```bash
fusion toolchain pack gcc                 # una vez por versión del compilador
fusion unit compile --node <worker> --check -- gcc -O2 -g -c foo.c -o foo.o
# Compiled on <worker>: 22 ms in the compiler, 71 ms in total.
# Identical to a local compilation of the same unit (5336 bytes).
```

`--check` compila también la misma unidad en local y compara los dos objetos byte a byte. Si el Worker no tiene sandbox (bubblewrap no instalado o espacios de nombres de usuario desactivados), lo dice al arrancar y el Master lo explica al pedirle una unidad. Por ahora solo GCC compila en otros equipos; con Clang funciona la caché local.

Para saber cuánto tarda un Worker frente a este equipo con el mismo compilador (sin suponer nada de su hardware):

```bash
fusion unit calibrate --node <worker>
# This machine: 0.52 s
# <worker>: 5.10 s
# <worker> takes 9.8× as long as this machine with the same compiler.
```

Las dos máquinas compilan la misma unidad de referencia, generada por Fusion. El Master guarda el tiempo del Worker para el reparto. *(Salida de ejemplo; la medida real entre los dos equipos está pendiente.)*

### Repartir un build entre equipos (Fase 4c)

En el equipo del Master, con Workers que aceptan unidades (`--compile-units`):

```bash
fusion build -- make -j24
# fusion build: the Master on this machine distributes the build (--local to compile only here).
# fusion: 36 compilations: 0 from the cache, 36 compiled (20 here, 16 on t410)
```

Si hay un Master en marcha en el mismo equipo, `fusion build` le pregunta dónde compilar cada fichero. La primera vez que ve un compilador, el Master lo empaqueta y mide cada equipo con la unidad de referencia, sin suponer nada de su hardware. Después reparte con un algoritmo que aprende de los tiempos reales y que recuerda lo aprendido entre reinicios del Master. Al final del build, un hueco libre puede compilar una copia de la unidad más lenta (vale el primer resultado). Los objetos son idénticos a los de una compilación local. Si algo falla (un Worker se desconecta, el Master no responde), ese fichero se compila aquí: el build nunca se rompe. Conviene un `-j` del orden de la suma de los hilos de todos los equipos. `fusion build --local` compila solo en este equipo.

**Desde otro equipo.** Un equipo con su Worker en marcha también puede lanzar builds, si el Master lo permite:

```bash
fusion nodes allow-build x280          # en el Master (deny-build lo retira)
fusion build -- make -j16              # en el X280, con `fusion worker join` en marcha
# fusion build: the Worker on this machine sends the build to its Master, which distributes it if this node may launch builds (--local to compile only here).
```

El Worker pasa cada unidad al Master por su conexión mTLS de siempre (no hay que abrir nada nuevo) y envía una vez su compilador empaquetado. Su parte la compila ese mismo equipo y el resto va a los demás Workers que aceptan unidades; nunca recibe como Worker sus propias unidades. Sin permiso, el build se compila entero en ese equipo y el Worker dice por qué. Los paquetes de otros equipos se guardan aparte en el Master (`toolchains/received/`, como mucho 8 GB) y nunca se usan para sus propios builds. Da este permiso solo a equipos en los que confíes como en el del Master: el compilador que envían se ejecuta en el sandbox de los demás Workers. `fusion build` tiene que ejecutarse con el mismo usuario que el Worker.

**Quién compila.** Las unidades solo van a **Workers conectados con `--compile-units`**. El equipo del Master no compila unidades de otros por ser el Master: para que el ASUS ayude a los builds del X280, arranca también un Worker en el ASUS, con su propio directorio de datos, y emparéjalo como cualquier otro:

```bash
fusion master pair                                                     # en el ASUS, en una terminal
fusion worker join --compile-units --data-dir ~/.local/share/fusion-worker   # en el ASUS, en otra
```

Ese Worker no recibe unidades de los builds que se lanzan en el propio ASUS: compartiría los mismos procesadores con ellos. Fusion lo reconoce por el `machine-id` del sistema. Si dos equipos clonados comparten `machine-id`, `FUSION_MACHINE_ID` les da identidades distintas. Cada Worker compila a la vez tantas unidades como procesadores tiene, o menos si su límite de CPU para trabajos es menor (`--max-job-cpus`).

Si ningún otro equipo puede ayudar a un build, el Master lo dice una vez en su salida y el resumen de `fusion build` explica qué hacer. Las unidades se compilan en el equipo que lanzó el build sin esperar turno. Desde otro equipo, durante unos segundos ni siquiera se pregunta al Master, para no pagar un viaje por la red por cada fichero.

**Cuántos `-j`.** Si hay Workers que pueden ayudar, `fusion build` dice cuántas unidades pueden compilarse a la vez y lo pasa al build en `$FUSION_JOBS`: `fusion build -- sh -c 'make -j$FUSION_JOBS'` los usa todos.

**En redes lentas.**
- Las unidades de otro equipo van al Master por una conexión mTLS aparte de la de los latidos y los trabajos.
- Viajan comprimidas contra una unidad anterior del mismo build. Repiten casi todas las cabeceras: con Git ocupan una quinta parte.
- El Master mide a qué velocidad le llegan. Si una unidad tardaría en llegar más de lo que cuesta compilarla en el equipo, se compila en el equipo. En una red muy mala, el build tarda lo mismo que sin ayuda, no varias veces más.
- El Master guarda los resultados de los Workers en su caché compartida: lo que ya compiló un equipo no se vuelve a compilar para otro.

**Aciertos sin preprocesar.** Tras compilar una unidad, Fusion recuerda qué ficheros usó, tal como los ve `stat`. Si en el siguiente build ninguno ha cambiado, la saca de la caché sin preprocesarla, con el mismo `.o` y el mismo `.d`. Esto no se aplica a las unidades que usan `__DATE__`/`__TIME__` ni a las que tienen ficheros cambiados en los últimos segundos. El resumen dice cuántas salieron así.

**Unidades nuevas sin preprocesar (modo depend).** Una unidad que nunca se compiló en el equipo se compila directamente y la lista de sus ficheros sale del `.d` de esa misma compilación, en vez de preprocesarla antes. Solo en local, y no con `-MMD` (el `.d` del build tiene que quedar tal como lo escribe el compilador). En el X280, Git sin `.d` pasó de 95 s a 82 s con la caché vacía.

**Preprocesar en el Worker (parte 4g).** En un build repartido, una unidad que ya se compiló y tiene algún fichero cambiado (tras un `git pull`, por ejemplo) puede viajar como los ficheros de los que salió, y el Worker la preprocesa con el compilador del equipo. Así el equipo lento no tiene que preprocesarla. Solo se envía así si el Worker no puede tomar un fichero distinto del que tomaría el equipo; si le falta alguno, falla y la unidad se preprocesa en el equipo. Las cabeceras viajan una sola vez: lo que se envía se comprime contra los ficheros ya enviados. Como el equipo ya no preprocesa, `fusion build` le pone más unidades en marcha (`$FUSION_JOBS` 1,5 veces las plazas). El resumen dice cuántas se preprocesaron en un Worker.

**Las unidades caras, primero.** `fusion build` recuerda lo que compiló cada build en ese directorio. En un build repartido, las unidades caras que hay que recompilar (al menos el doble de la mediana y un segundo) empiezan nada más arrancar, aunque `make` las pida al final; cuando `make` llega a ellas, las encuentra en la caché o espera a que terminen. Nunca se compila nada dos veces ni se usa un resultado de otro código: el resultado entra en la caché con la huella de lo que de verdad se compiló.

Con `FUSION_TIMINGS=1`, `fusion build` dice además en qué se fue el tiempo de las unidades (preprocesar, buscar en la caché, esperar al Master, compilar aquí o en un Worker y, por diferencia, la red y la cola). `bench/bench.sh` mide un build de Git o AWS-LC sin Fusion, con la caché vacía y llena y repartido (los casos de un solo equipo con `-j` igual a sus hilos, `LOCAL_JOBS`, y el repartido con `JOBS`); los resultados medidos están en [docs/resultados-compilacion.md](docs/resultados-compilacion.md) (en un equipo, con Git: la caché llena hace el build 3,2 veces más rápido y la vacía cuesta un 16 % más). *(Probado de extremo a extremo con Master y Workers en el mismo equipo; la validación entre dos equipos está pendiente.)*

### Compilar mientras editas (Fase 4d)

```bash
fusion build -- make -j16     # una vez, para que Fusion sepa de qué ficheros sale cada unidad
fusion watch                  # en otra terminal, en el mismo directorio
# Watching 12 directories for the 412 units of the last build. Ctrl+C to stop.
# 3 unit(s) ready in the cache: builtin/log.c, revision.c, log-tree.c.
```

`fusion watch` vigila los directorios del proyecto. Cuando dejas de guardar durante un segundo, compila en segundo plano las unidades que usan los ficheros cambiados, las más caras primero, con la prioridad más baja (`nice 19`) y, si hay un Master, también en sus Workers. El siguiente `make` las encuentra en la caché. Mientras corre un `fusion build` no empieza nada nuevo, y con batería se para (`--on-battery` para seguir). Si vuelves a editar un fichero mientras se compila, ese trabajo se descarta: el build nunca recibe un objeto de una versión anterior. Si una edición añade un `#include`, `fusion watch` vigila también esa cabecera desde que compila la unidad, aunque esté en un directorio nuevo. `--local` compila solo en este equipo. Si el sistema se queda sin vigilancias de inotify, lo dice y explica cómo subir el límite.

**Con Workers que preprocesan (parte 4g), el trabajo lo hacen ellos.** Tras un `git pull`, `fusion watch` espera a que los ficheros lleven 3 s quietos y envía cada unidad como los ficheros de los que sale. Los Workers la preprocesan y la compilan, y el resultado se guarda tal como lo pedirá el build (con su `.d`), así que `make` lo encuentra sin preprocesar. Este equipo solo recoge los ficheros, y lleva tantas unidades a la vez como un build. Con Git en el X280, tras cambiar una cabecera que usan casi todas las unidades, `fusion watch` termina en 17,7 s en vez de 42-44 s, con un 22-29 % menos de CPU del X280, y el build siguiente tarda 6,6-6,9 s en vez de 15,5 s.

## 10. Contribuir

Contribuciones, ideas y críticas son bienvenidas. Antes de empezar, consulta [ROADMAP.md](ROADMAP.md) para ver en qué fase está el proyecto y `CONTRIBUTING.md` para las normas.

## 11. Licencia

Apache License 2.0.
