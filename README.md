# Fusion

*English: [README.en.md](README.en.md)*

**Computación distribuida y administración de recursos para ordenadores Linux.**
Open source · Rust · Linux · GPL-3.0 · Independiente del hardware

> Un sistema. Varias máquinas.

Fusion conecta varios ordenadores Linux de una red local, conoce su hardware, administra sus recursos y reparte trabajos entre ellos desde un único sistema de control.

---

## 1. Qué es Fusion

Cada ordenador es una isla: si uno está saturado mientras otro está parado, nadie aprovecha esa diferencia. Fusion permite gestionar varias máquinas como un entorno coordinado:

- Ver qué equipos están conectados, qué hardware tienen y cuánto lo usan.
- Fijar cuántos recursos puede usar Fusion en cada equipo.
- Enviar trabajos, supervisarlos, cancelarlos y recoger sus resultados.
- Repartir compilaciones de C/C++, renders de Blender, clústeres de Ray y programas MPI.

### Qué no hace

- No suma la RAM ni la VRAM de varios equipos.
- No hace que un juego use la CPU o la GPU de otro ordenador. En su propio equipo sí puede darle prioridad y máxima velocidad mientras está abierto ([cuánto se nota](docs/dashboard.md#410-aplicaciones)).
- No reparte cualquier aplicación sin adaptarla: la tarea tiene que poder dividirse.
- No garantiza que más equipos sean siempre más rápido.

Funciona bien con tareas que se dividen en partes independientes (compilar, renderizar fotogramas, procesar datos) y mal con las que necesitan comunicación constante y de baja latencia.

---

## 2. Cómo funciona

| Componente | Función |
| --- | --- |
| **Master** | Coordina el entorno: empareja equipos, recibe los trabajos, elige dónde ejecutarlos y guarda el estado en SQLite. |
| **Worker** | Agente ligero en cada equipo: describe su hardware, recibe trabajos autorizados, los ejecuta con límites y devuelve los resultados. No es un acceso remoto al equipo. |
| **Scheduler** | Parte del Master que decide qué equipo ejecuta cada trabajo según sus recursos, su red y los requisitos del trabajo. |

**Principios**
- **Independiente del hardware:** Intel, AMD y ARM64, sin suponer ningún modelo concreto.
- **Cualquier distribución:** probado en Debian, Ubuntu, Fedora, Arch, openSUSE y Alpine (glibc y musl).
- **Solo red local:** sin servidores externos ni nube.
- **Descubrir no es autorizar:** un equipo que aparece en la red no puede hacer nada sin emparejarse.
- **Seguridad primero:** los Workers solo ejecutan tipos de trabajo registrados por su dueño.

**Tecnologías:** Rust, Tokio, gRPC (Tonic y Protocol Buffers), mTLS con una CA propia, SPAKE2 para emparejar con un código corto, SQLite, mDNS para encontrar el Master, cgroups v2 para los límites y bubblewrap para aislar los trabajos.

---

## 3. Estado

| Fase | Qué | Estado |
| --- | --- | --- |
| 1–3.5 | Red segura, hardware, trabajos remotos con límites, emparejamiento sin configuración | Hechas |
| 4 | Compilación distribuida ([diseño](docs/compilacion-distribuida.md), [medidas](docs/resultados-compilacion.md)) | Hecha |
| Alfa 1 | Aplicaciones externas: Blender, servicios con Ray y grupos con MPI ([diseño](docs/colaborativo.md)) | Hecha |
| 5 | Scheduler y presupuestos ([diseño](docs/planificador.md)) | Hecha |
| 6 | Paquetes, servicios, dashboard, perfiles | En curso |
| 7–8 | Nuevos tipos de trabajo; GPU, ARM64 y más distribuciones | Pendientes |

Tareas y criterios en el [ROADMAP](ROADMAP.md). En investigación: [cálculo anticipado](docs/computo-predictivo.md), [caché computacional](docs/cache-computacional.md) y [gestor de núcleos](docs/gestor-de-nucleos.md); cómo encajan, en la [arquitectura computacional](docs/arquitectura-computacional.md).

Algunas medidas: compilar Git desde un ThinkPad T410 tarda 58,5 s repartido frente a 138,5 s sin Fusion; con la caché llena, entre 4 y 16 veces menos. Sin ayuda de otros equipos y con la caché vacía, Fusion añade entre un 4 y un 7 % al tiempo de compilar.

---

## 4. Seguridad

Ejecutar trabajos en otro equipo es ejecución remota de código, así que Fusion se diseña con estas reglas:

| Medida | Descripción |
| --- | --- |
| Emparejamiento explícito | Un equipo solo se une con un código de un solo uso generado en el Master, o con aprobación manual. |
| SPAKE2 | Cada conexión prueba un solo código y no se pueden probar códigos sin conexión; 3 intentos, 10 minutos y un solo uso. |
| mTLS | Master y Workers se autentican con certificados de la CA del Master; todo va cifrado. |
| Revocación | `fusion master revoke` expulsa un Worker y cancela sus trabajos. |
| Tipos registrados | El Worker solo ejecuta los programas que su dueño registra, sin shell. |
| Sin privilegios | El Worker se niega a correr como root. |
| Límites | CPU, memoria y procesos acotados con cgroups v2; si no se pueden aplicar, el Worker rechaza los trabajos. |
| Aislamiento | Con `"sandbox": true`, el trabajo corre en bubblewrap: sin red, sistema en solo lectura y sin ver las carpetas personales. |

Las vulnerabilidades se reportan en privado: ver [SECURITY.md](SECURITY.md).

---

## 5. Requisitos

- Linux con cgroups v2 y un gestor systemd de usuario (para los límites de los trabajos).
- Red local entre los equipos (Ethernet recomendada; Wi-Fi funciona).
- Para compilar con Fusion: `gcc` o `clang` en el equipo que compila. Los Workers que compilan para otros necesitan bubblewrap (`bwrap`), pero no un compilador.
- Para compilar Fusion: Rust 1.85 o más nuevo.

**Compatibilidad** (01-01-2027):

| Dónde | x86_64 | ARM64 | Cómo se comprueba |
|---|---|---|---|
| Debian estable, Ubuntu 24.04, Fedora, Arch, openSUSE Tumbleweed (glibc) | Sí | Debian trixie | El CI compila y pasa todas las pruebas, la caja incluida, en cada cambio |
| Alpine (musl) | Sí | Sí | Igual, en el CI |
| Pop!_OS, Ubuntu, Manjaro y Parrot en equipos reales (ASUS, X280, T410, IdeaPad) | Sí | — | A mano, con las medidas de cada fase |

Los paquetes publicados (`.deb` y `.tar.gz`) son para x86_64 con glibc 2.34 o más nueva (Ubuntu 22.04, Debian 12, Fedora 35 o posteriores). En ARM64 o con musl hay que compilar Fusion desde el código. El Blender de Flatpak o de Snap no sirve para los trabajos aislados.

---

## 6. Instalar y empezar

**¿Primera vez?** Sigue el [inicio rápido](docs/inicio-rapido.md): instalar, emparejar un segundo equipo y comprobarlo en unos 10 minutos. Todas las opciones y sus valores por defecto: [ajustes](docs/configuracion.md).

`sh packaging/build.sh` crea en `target/packages` un `.deb` y un `.tar.gz` con `fusion` y la ventana `fusion-app`:

```bash
sudo apt install ./fusion_0.1.9_amd64.deb                              # Debian, Ubuntu, Mint
tar xzf fusion-0.1.9-x86_64.tar.gz && fusion-0.1.9-x86_64/install.sh   # cualquier distribución, en ~/.local
```

`install.sh --rollback` vuelve a la versión anterior y `install.sh --uninstall` quita los programas (no tus datos).

Master y Workers como servicios de usuario de systemd:

```bash
fusion master install --dashboard          # en el equipo que coordina
fusion master pair                         # muestra un código, p. ej. 482-913
fusion worker join                         # en el otro equipo: busca el Master y pide el código
fusion worker install                      # después, déjalo como servicio
loginctl enable-linger $USER               # opcional: que sigan sin sesión abierta
```

`fusion doctor` revisa el equipo sin cambiar nada y dice qué falla y cómo arreglarlo.

**Actualizaciones.** `fusion master auto-update on` instala solo las versiones firmadas que se publican en GitHub y se las pasa a los Workers de uno en uno. `fusion worker rollback` vuelve atrás en un Worker.

**Idioma.** La primera vez, `fusion` pregunta el idioma (inglés o español). `fusion language es|en` lo cambia y `FUSION_LANG=en` lo fija para una orden.

---

## 7. Uso

### Emparejar y gestionar equipos

```bash
fusion master pair                         # código de un solo uso (10 min, 3 intentos)
fusion worker join                         # sin IP: busca el Master por mDNS
fusion worker join 192.168.1.10            # o con su IP
fusion worker discover                     # qué Masters se ven en la red
fusion nodes list
fusion nodes show <nodo> [--json]          # hardware y uso
fusion master revoke <nodo>                # expulsar (no se deshace)
fusion master forget <nodo>                # borrar un Worker ya revocado
```

Un Worker emparejado recuerda su Master y se reconecta solo, también si cambia de red. El emparejamiento antiguo con huella sigue funcionando: `fusion worker join <ip> --fingerprint <huella>` y después `fusion master approve <id>`.

**Puertos del Master:** TCP 50052 (Workers, siempre), TCP 50054 (emparejar con código), TCP 50051 y 50053 (emparejar con huella) y UDP 5353 (mDNS, opcional). Los Workers no abren ningún puerto. Ábrelos solo a la red local, por ejemplo: `sudo ufw allow from 192.168.1.0/24 to any port 50051:50054 proto tcp`.

**Cable directo sin router.** Basta con las direcciones `fe80::` que Linux da a cada interfaz. Si NetworkManager desactiva la conexión al no recibir DHCP: `nmcli connection modify "<conexión>" ipv4.method link-local ipv6.method link-local`. Escrita a mano, una dirección `fe80::` lleva su interfaz: `fusion worker join fe80::67e6:…%enp0s25`.

**Copias del Master.** El Master guarda una copia diaria de su base de datos (las 7 últimas) y otra antes de cada migración. `fusion master backup` hace una ahora; `fusion master restore <copia>` la recupera con el Master parado; los trabajos que esperaban en esa copia y no se pueden repetir no se envían solos, porque quizá ya se hicieron: quedan interrumpidos hasta que uses `fusion job retry`. `fusion master offsite enable <worker>` guarda además cada día una copia cifrada en un Worker. Las copias no incluyen la CA: guarda aparte `ca.pem` y `ca-key.pem`, y mantén privada la clave.

Los certificados de los Workers duran un año y se renuevan solos.

### Trabajos

```bash
fusion job submit echo hola mundo                  # el Master elige el Worker
fusion job submit --node <nodo> echo hola          # o lo eliges tú
fusion job list
fusion job logs <id> --follow
fusion job show <id>                               # límites, uso real y por qué se eligió ese Worker
fusion job cancel <id>
fusion job retry <id>                              # otra vez, si no se completó
fusion job stats --minutes 60                      # terminados, cola y uso frente a presupuesto
```

Las opciones van antes del tipo de trabajo:

| Opción | Para qué |
| --- | --- |
| `--memory 512M`, `--cpus 1.5`, `--pids 50` | Límites del trabajo. Sin ellos, el trabajo recibe todo el presupuesto del Worker. El programa recibe tantos hilos como CPUs le tocan ([configuración](docs/configuracion.md#variables-de-entorno)) |
| `--min-cpus`, `--min-memory`, `--architectures x86_64,aarch64` | Requisitos: dónde puede ejecutarse |
| `--timeout <s>` | Tiempo máximo (por defecto, el del tipo de trabajo o 3600 s) |
| `--priority low\|normal\|high` | Orden en la cola. Si no hay sitio, un trabajo urgente congela los de menor prioridad |
| `--speculative --useful-for 10m` | Calcularlo por adelantado, por si se pide luego. Solo con tipos `cacheable` ([cálculo anticipado](docs/computo-predictivo.md)) |
| `--at 23:00` o `--at "2026-12-25 23:00"` | No empezar antes de esa hora, la del reloj del Master. Espera en la cola sin ocupar ningún Worker, también en un lote o en `fusion render`. Si el Master está apagado a esa hora, empieza al volver; Fusion no despierta equipos dormidos |
| `--retries <n>` y `--retry-on disconnect,error,exit,timeout,oom,rejected` | Qué fallos se reintentan, con espera creciente |
| `--file RUTA[=NOMBRE]` | Archivos de entrada, en solo lectura en `in/`. Lo que el trabajo deja en `out/` se recoge con `fusion job fetch <id>` |
| `--range 1-100 --per 5 <tipo> {first} {last}` | Lote: parte el trabajo en trozos que reparte entre los Workers libres (`fusion batch show\|fetch\|retry\|cancel`). `--per auto` elige el tamaño de los trozos según los lotes anteriores del mismo tipo |

Si se corta la conexión, el Worker conserva sus trabajos en marcha hasta 120 s, y los resultados de los ya terminados hasta que vuelve, aunque tarde más. Un tipo de trabajo con `"idempotent": false` nunca se reintenta solo.

**Tipos de trabajo.** El Master solo envía un tipo y sus argumentos; el Worker los traduce a un programa de su lista. Por defecto solo existen `echo` y `sleep`. Se añaden en `job-types.json`, en la carpeta de datos del Worker:

```json
{
  "xz": { "program": "/usr/bin/xz", "allow_args": true, "files": true, "sandbox": true }
}
```

Para partir un trabajo grande y recibir el resultado ya unido, sin scripts, hay **fichas** (formato en pruebas): `fusion type run <ficha> --input … --out …`. Guía completa: [docs/tipos-de-trabajo.md](docs/tipos-de-trabajo.md). `fusion worker types` comprueba el archivo. Registra solo programas en los que confíes: `/bin/sh` con argumentos permitidos equivale a ejecución arbitraria.

### Presupuesto, pausa y modo juego

Por defecto, los trabajos de un Worker pueden usar entre todos la mitad de la RAM, todos los hilos menos uno y 1024 procesos. Siempre se deja libre una reserva de memoria para el dueño.

```bash
fusion worker budget --cpus 2 --memory 4G   # sin reiniciar el Worker
fusion worker budget --reset
fusion worker pause                         # congela los trabajos; resume los reanuda
fusion nodes drain <nodo>                   # en el Master: no le manda nada nuevo (undrain lo devuelve)
fusion nodes allow-compile <nodo>           # readmite a uno apartado por devolver un objeto malo
```

Un equipo también puede apartarse solo mientras usas una aplicación. Se hace en ese equipo, aquí o en su panel, y no necesita reiniciar el Worker:

```bash
fusion worker apps                          # las aplicaciones de su menú; no abre ninguna
fusion worker apps room blender             # mientras Blender esté abierto, no recibe trabajos nuevos (unroom lo quita)
fusion worker apps see                      # el Master puede ver los nombres (apagado al principio; off lo apaga)
fusion worker apps use                      # además puede abrir una, observarla y elegir qué la acelera
```

Lo que ya estaba en marcha sigue. Al cerrar la aplicación vuelve a recibir trabajos en unos 20 segundos. Los trabajos del propio Fusion no cuentan como aplicación abierta.

Con el paquete instalado, el menú del icono de Fusion tiene «Modo juego (pausar este equipo)». El Worker congela sus trabajos mientras el dueño usa la CPU y siguen un segundo después (`--share-cpu` lo desactiva), y corre con menos peso de CPU que el resto del equipo (`--cpu-weight`, 20 por defecto), y `--cpu-affinity 2-3` lo limita a unas CPUs.

El Worker necesita un cgroup delegado; si no lo tiene, se relanza solo con `systemd-run --user --scope`. Hacen falta los controladores `memory` y `pids`; sin `cpu`, la CPU no se limita. En systemd anterior a la versión 252, `cpu` se activa así:

```bash
sudo mkdir -p /etc/systemd/system/user@.service.d
printf '[Service]\nDelegate=cpu cpuset io memory pids\n' | sudo tee /etc/systemd/system/user@.service.d/delegate.conf
sudo systemctl daemon-reload   # y vuelve a abrir la sesión
```

### Compilar

```bash
fusion build -- make -j16      # caché por contenido; reparte si hay un Master con Workers
fusion watch                   # compila en segundo plano lo que tocas mientras editas
fusion cache stats
```

`fusion build` pone delante en el `PATH` unos enlaces `cc`, `gcc`, `clang`… y funciona con make, autotools, Meson y Ninja. En CMake usa `-DCMAKE_C_COMPILER_LAUNCHER="fusion;cc"`. La huella de cada fichero incluye todo su código preprocesado, el compilador exacto y las opciones, así que nunca reutiliza un resultado viejo. Si algo falla, el compilador se ejecuta tal cual: el build nunca se rompe.

Para que los terminales de VS Code compilen así sin escribir nada más, marca **Acelerar con Fusion** en Aplicaciones → Biblioteca del panel. Blender tiene la misma casilla.

Para repartir, los Workers deben aceptar unidades (casilla «Ayudar a compilar» de su panel, o `fusion worker join --compile-units`; necesita bubblewrap). Todos usan el compilador del equipo que lanza el build, empaquetado y aislado. Para lanzar builds desde otro equipo: `fusion nodes allow-build <nodo>` en el Master. Más en [docs/compilacion-distribuida.md](docs/compilacion-distribuida.md).

### Blender, Ray y MPI

```bash
fusion render escena.blend --frames 1-250          # reparte el render entre los Workers con Blender
fusion ray run script.py --workers 2               # clúster de Ray en una red privada
fusion mpi run --ranks 2 ./programa                # programa MPI en varios equipos a la vez
fusion service run plantilla.json                  # servicio de varios procesos con un `main`
```

Blender siempre corre con `--disable-autoexec`, solo CPU y aislado. Los servicios tienen una red privada cifrada solo para ellos, que pasa por el Master. Guías: [servicios](docs/servicios.md) y [diseño](docs/colaborativo.md).

### Dashboard

```bash
fusion master install --dashboard     # http://127.0.0.1:50055/
fusion-app                            # la misma página en una ventana propia
```

Muestra los equipos, su uso, los trabajos, la cola y la red, y permite administrarlos. Cada Worker tiene su propio panel en `http://127.0.0.1:50056/`. Por ahora solo se ven en el propio equipo. Más en [docs/dashboard.md](docs/dashboard.md).

---

## 8. Estructura del repositorio

```text
crates/
├── fusion-proto/       # mensajes Protocol Buffers
├── fusion-i18n/        # idioma de los mensajes
├── fusion-network/     # CA, certificados, mTLS y emparejamiento por código
├── fusion-discovery/   # hardware y mDNS
├── fusion-resources/   # límites con cgroups v2 y presupuesto
├── fusion-scheduler/   # reparto de las unidades de compilación
├── fusion-build/       # fusion build, fusion cc, caché y sandbox
├── fusion-master/      # servicio del Master
├── fusion-worker/      # agente del Worker
└── fusion-cli/         # línea de órdenes
docs/                   # guías y diseños
bench/                  # scripts de medida
ci/                     # pruebas en varias distribuciones
packaging/              # paquetes
```

---

## 9. Contribuir

Ideas, críticas y contribuciones son bienvenidas. Consulta el [ROADMAP](ROADMAP.md) y [CONTRIBUTING.md](CONTRIBUTING.md).

## 10. Licencia

GNU General Public License v3.0 o posterior (GPL-3.0-or-later). Texto completo en [LICENSE](LICENSE).
