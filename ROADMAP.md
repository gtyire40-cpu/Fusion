# Fusion: Hoja de ruta

Este documento desglosa cada fase en tareas concretas. Se completa una fase antes de empezar la siguiente.

**Cómo leerlo**
- `[ ]` tarea pendiente, `[x]` tarea terminada.
- **Entregable:** lo que existe al terminar la fase.
- **Criterio de finalización:** la prueba objetiva de que la fase está hecha.
- **Riesgos y decisiones:** lo que conviene resolver antes o durante la fase.

| Fase | Tema | Resultado |
| --- | --- | --- |
| 1 | Red y emparejamiento seguro | Master y Worker se conectan y se autentican |
| 2 | Hardware Discovery básico | Se conocen las capacidades de cada nodo |
| 3 | Ejecución remota con límites | Se ejecutan, limitan y cancelan trabajos remotos |
| 3.5 | Descubrimiento y emparejamiento sin configuración | Los nodos se encuentran solos y se emparejan con un código corto |
| 4 | Compilación distribuida | Primer caso de uso real, medido |
| Alfa 1 | Computación colaborativa | Fusion reparte el trabajo de aplicaciones externas (Blender, después Ray y MPI) |
| 5 | Scheduler y Resource Manager | Reparto automático y presupuestos |
| 6 | Experiencia de uso | Paquetes, dashboard, perfiles |
| 7 | Nuevos tipos de trabajo | Renderizado, datos y almacenamiento |
| 8 | GPU, ARM64 y más distribuciones | Adaptadores y compatibilidad amplia |

Además de las fases, hay un bloque transversal de **[Fiabilidad y operación](#fiabilidad-y-operación-transversal)** (resiliencia, despliegue, estado del sistema, prioridades y acceso al dashboard). Sus tareas tienen un identificador (R1, D1…) y se realizan dentro de la fase indicada en cada una, sin cambiar el orden de las fases.

---

## Fase 0: Preparación del repositorio

Antes de escribir funcionalidad.

- [x] Crear el repositorio con licencia Apache 2.0 (`LICENSE`), `README.md` y `ROADMAP.md`. *Licencia cambiada a GPL-3.0-or-later el 07-12-2026.*
- [x] Crear un workspace de Cargo con los crates previstos (ver README).
- [x] Configurar `rustfmt`, `clippy` e integración continua (GitHub Actions: build, test y lint).
- [x] Crear `CONTRIBUTING.md` y `SECURITY.md` (cómo reportar vulnerabilidades).
- [x] Definir la versión mínima de Rust y de kernel soportada.

**Criterio de finalización:** `cargo build` y `cargo test` pasan en CI sobre un workspace vacío.

---

## Fase 1: Red y emparejamiento seguro

**Objetivo:** que un Master y un Worker se encuentren, se autentiquen mutuamente y se hablen.

**Tareas**
- [x] Definir en Protocol Buffers los primeros mensajes: `NODE_REGISTER`, `NODE_STATUS`.
- [x] Servidor gRPC en el Master (Tonic) y cliente en el Worker.
- [x] Autoridad de certificados local: el Master genera su CA y certificados para cada Worker.
- [x] mTLS: ambas partes verifican el certificado de la otra.
- [x] Emparejamiento manual: el Worker pide unirse, el Master muestra un código y el usuario aprueba o rechaza.
- [x] Persistir en el Master la lista de nodos emparejados (SQLite).
- [x] Heartbeat periódico para saber si un nodo sigue vivo.
- [x] CLI mínima: `fusion master start`, `fusion worker join <ip>`, `fusion nodes list`.
- [x] Prueba de integración de emparejamiento, registro mTLS y heartbeat con dos procesos locales.
- [x] Validar la conexión y el corte de red con dos equipos reales.

**Entregable:** dos programas que se emparejan y mantienen una conexión cifrada.

**Criterio de finalización:** un Worker no emparejado es rechazado; uno emparejado aparece como "en línea" en el Master y pasa a "desconectado" si se corta la red.

**Riesgos y decisiones**
- Elegir cómo se renuevan o revocan certificados (aunque la implementación completa llegue después). *La revocación llegó en la Fase 3.5; la renovación sigue pendiente.*
- Decidir la base de datos (SQLite es lo más simple para empezar).

---

## Fase 2: Hardware Discovery básico

**Objetivo:** que cada Worker describa su hardware con una estructura común.

**Tareas**
- [x] Definir el mensaje `NODE_CAPABILITIES` y las estructuras comunes (CPU, RAM, red).
- [x] CPU: fabricante, modelo, arquitectura, núcleos físicos, hilos lógicos, frecuencia, utilización, carga (`/proc/cpuinfo`, `/proc/stat`, `/sys`).
- [x] RAM: total, usada, disponible, libre (`/proc/meminfo`).
- [x] Red: interfaces, IP local, tipo de conexión, velocidad de enlace, latencia hacia el Master.
- [x] Temperaturas cuando estén disponibles (`/sys/class/thermal`, `hwmon`), tratándolas como opcionales.
- [x] Envío periódico de `RESOURCE_UPDATE` desde el Worker.
- [x] Guardar capacidades y estado en la base de datos del Master.
- [x] Comando `fusion nodes show <nodo>` con la información en formato legible y JSON.
- [x] Pruebas con datos simulados para no depender de un hardware concreto.

**Entregable:** vista de capacidades y uso en tiempo casi real de todos los nodos.

**Criterio de finalización:** [x] CLI validada en dos equipos distintos: ASUS TUF Gaming A16 (AMD, Master) y ThinkPad T410 (Intel, Worker), conectados por Ethernet; el 29-11-2026 también por Wi-Fi (T410 en `192.168.1.12`, Master en `192.168.1.13`).

**Riesgos y decisiones**
- Muchos valores no están disponibles en todo el hardware: el diseño debe tratar los datos como opcionales.
- Distinguir memoria total, disponibilidad real y presupuesto permitido para Fusion.

---

## Fase 3: Ejecución remota con límites

**Estado (07-12-2026): funcionalmente completada.** El flujo principal (enviar, ejecutar con límites cgroups v2, cancelar, recuperar tras cortes y devolver resultados) está probado entre el ASUS y el T410, y el 07-12-2026 también con el X280 (salida en directo con `--follow`, `phase3b_limits` repetido en los dos equipos y limpieza tras `kill -9`). Queda abierta la comprobación de requisitos en el T410 y el corte de un cable Ethernet; no bloquean el flujo principal, pero no se dan por superadas.

**Objetivo:** ejecutar trabajos en un Worker de forma controlada y segura.

**Tareas**
- [x] Mensajes: `JOB_SUBMIT`, `JOB_ACCEPT`, `JOB_START`, `JOB_PROGRESS`, `JOB_COMPLETE`, `JOB_FAILED`, `JOB_CANCEL` (canal gRPC bidireccional abierto por el Worker sobre mTLS).
- [x] Modelo de trabajo: identificador, tipo, requisitos (CPU, RAM, arquitectura), argumentos y estado. *Requisitos (`--min-cpus`, `--min-memory`, `--architectures`): el Worker los comprueba con datos leídos al recibir el trabajo y lo rechaza si no los cumple. Elegir automáticamente un Worker que los cumpla llegó con la Fase 5a.*
- [x] Registro de tipos de trabajo permitidos en el Worker (nada de comandos arbitrarios por defecto).
- [x] Ejecución con un usuario sin privilegios (el Worker se niega a correr como root salvo `--allow-root`).
- [x] Límites con cgroups v2 (Fase 3b): memoria (`memory.max`, sin swap, `oom.group`), CPU (`cpu.max`) y procesos (`pids.max`) por trabajo, más un presupuesto del Worker para todos los trabajos juntos. El trabajo entra en su cgroup antes de ejecutarse y al terminar se mata todo el cgroup. *Pesos (`cpu.weight`) pendientes: el peso relevante frente al escritorio es el del scope del Worker.*
- [x] Captura de salida estándar, salida de error y código de retorno, enviados en streaming al Master.
- [x] Cancelación: terminación limpia del proceso y de sus hijos (grupo de procesos: SIGTERM y, tras 5 s, SIGKILL).
- [x] Tiempo máximo por trabajo (timeout).
- [x] Desconexión: si el Worker pierde al Master, detiene sus trabajos y se reconecta; si el Master pierde al Worker, marca el trabajo y lo reintenta según `--retries`. *Desde la Fase 3.5, un Worker ya emparejado también reintenta si el Master no está accesible al arrancar.*
- [x] Comandos CLI: `fusion job submit`, `fusion job list`, `fusion job show`, `fusion job logs`, `fusion job cancel`.
- [x] Prueba de integración: ejecución, rechazo, cancelación, timeout y recuperación tras reiniciar el Master.
- [x] Validar ejecución, cancelación y corte de red con dos equipos reales (ASUS como Master, T410 como Worker):
  - [x] `echo` se ejecuta en el Worker y el Master recupera su salida con `fusion job logs` (28-11-2026, ver Hitos).
  - [x] `sleep` largo con `fusion job logs --follow` mostrando la salida en directo. *29-11-2026: `--follow` siguió un `sleep 30` hasta `completed`; faltaba ver salida llegando en directo. Validado el 07-12-2026 con el X280 como Worker (por Wi-Fi) y un tipo `ticker` que escribe una línea por segundo durante 15 s: en el ASUS, cada línea llegó unos 0,25 s después de escribirse, una por segundo, con el trabajo aún en marcha; terminó `completed`.*
  - [x] Un tipo no registrado (`sh`) queda `rejected` (29-11-2026).
  - [x] `fusion job cancel` detiene un `sleep 120` y en el Worker no queda ningún `sleep` (`pgrep -a sleep`) (29-11-2026).
  - [x] Cortar la red con un `sleep 120 --retries 1` en marcha: el Worker detiene el trabajo y no deja procesos; al reconectar, el Worker se reconecta solo y el trabajo se reintenta (29-11-2026, cortando el Wi-Fi del T410: `Attempts: 2/2`, `completed`). *Corte de cable Ethernet sin probar.*
  - [x] Reiniciar el Master con un trabajo en marcha: el Worker se reconecta solo (29-11-2026: el trabajo se reintentó y terminó, sin procesos ni cgroups residuales).
  - [x] Requisitos: en el T410, un trabajo con `--architectures aarch64` queda `rejected` sin ejecutarse y uno con `--min-cpus 1 --min-memory 100M --architectures x86_64` se ejecuta. *Validado el 07-12-2026 en el X280 (Worker x86_64): `--architectures aarch64` quedó `rejected` ("architecture must be aarch64; this Worker is x86_64") y `--min-cpus 1 --min-memory 100M --architectures x86_64` se ejecutó. 11-12-2026 en el T410 (Manjaro, x86_64): igual, `rejected` con "architecture must be aarch64; this Worker is x86_64" y el segundo completado.*
- [x] **Fase 3b:** límites con cgroups v2, relanzado automático en un scope delegado de systemd, rechazo de trabajos si no se pueden aplicar límites (salvo `--allow-unlimited`) y limpieza al arrancar de los trabajos de una ejecución anterior.
- [x] Validar la Fase 3b en los dos equipos reales con `cargo test -p fusion-cli --test phase3b_limits -- --ignored` y con un trabajo real:
  - [x] Comprobar los controladores delegados (`cgroup.controllers` de `user@UID.service`) en el ASUS y el T410; si falta `cpu`, aplicar el drop-in `Delegate=` del README. *29-11-2026: `memory, pids, cpu` en el T410; en el ASUS el test aplicó `cpu.max`.*
  - [x] Un trabajo con `--memory 64M` que intenta usar más memoria queda `oom_killed` y el equipo no se resiente (29-11-2026, T410 y ASUS).
  - [x] Un trabajo con `--cpus 0.5` que hace un bucle infinito no pasa del 50 % de un núcleo (`top`) (29-11-2026, T410: 50 % en `ps`, `cpu.max = 50000 100000`, throttling en 1038 de 1045 periodos según `cpu.stat`).
  - [x] Matar el Worker con `kill -9` durante un trabajo y volver a arrancarlo: informa de que limpia los trabajos de la ejecución anterior y no queda ningún proceso. *29-11-2026: el Master marcó el trabajo `interrupted` y no quedaron procesos, pero no se vio el mensaje de limpieza y el `sleep 120` pudo terminar solo; repetir con `sleep 600` comprobando justo después del `kill -9`.* *Validado el 07-12-2026 en el X280 con un `sleep 600`: tras el `kill -9`, el `sleep` seguía vivo (como está previsto); al arrancar de nuevo, el Worker dijo "Stopped 1 job(s) left behind by a previous Worker run" y "Deleted 1 job director(ies) left by an earlier run", el `sleep` y el cgroup del scope anterior desaparecieron y el Master marcó el trabajo `interrupted` ("Worker reconnected without it").*
  - [x] El test automático completo pasa en los dos equipos (29-11-2026, commit `efeabb3`: ASUS con dash `pids.max=50 pids.current=49 refused forks=1`; T410 con bash `pids.max=50 pids.current=50 refused forks=1`).
  - [x] Repetir `phase3b_limits` (incluida la prueba `forkbomb`) en los dos equipos con el commit actual. Después de `efeabb3` se añadieron los requisitos de hardware y la validación de `--advertise-host`; aunque no tocan cgroups, la prueba de estrés de procesos no se da por superada hasta repetirla. *Repetido el 07-12-2026 sobre `78b1ffb` (con los cambios de `job submit` sin commitear) en el ASUS y en el X280 (Linux Mint 22.3, en lugar del T410): pasa en los dos, con `memory, pids, cpu` delegados y `forkbomb: pids.max=50 pids.current=49 refused forks=1`.*

**Entregable:** un trabajo se envía, se ejecuta con límites, se puede cancelar y devuelve resultados.

**Criterio de finalización:** [x] un trabajo que intenta consumir toda la RAM o CPU queda contenido; cortar la red a mitad no deja procesos huérfanos ni trabajos "fantasma". *Cumplido el 29-11-2026: `memhog` termina `oom_killed`, `--cpus 0.5` queda limitado con throttling del kernel y el corte de red no dejó procesos ni cgroups.*

**Riesgos y decisiones**
- cgroups v2 requiere permisos: validar la delegación con systemd en Pop!_OS, Mint, Fedora y Debian.
- Decidir el nivel de aislamiento: usuario sin privilegios + cgroups ahora; contenedores o namespaces después.
- Si el proceso del Worker muere de golpe (SIGKILL), sus trabajos siguen vivos hasta que el Worker vuelve a arrancar y limpia los cgroups de la ejecución anterior. Con un servicio systemd (Fase 6) el propio systemd los eliminará al morir el servicio.
- Si systemd no delega `cpu` al usuario (systemd < 252), la CPU no se limita: el Worker lo avisa al arrancar y el README explica cómo activarlo.
- Si un trabajo termina mientras la red está cortada, su resultado se pierde y cuenta como intento interrumpido.

---

## Fase 3.5: Descubrimiento y emparejamiento sin configuración

Adelanto del descubrimiento mDNS de la Fase 6. Empieza cuando la Fase 3 (incluida la 3b) cumpla su criterio de finalización. Diseño detallado, riesgos y compatibilidad en [docs/descubrimiento-y-emparejamiento.md](docs/descubrimiento-y-emparejamiento.md).

**Objetivo:** conectar un equipo nuevo sin escribir IPs ni huellas, y que los Workers ya autorizados se reconecten solos, sin que descubrir un Master conceda ningún permiso.

**Estado (11-12-2026): terminada.** El 11-12-2026 se probó la conexión real solo por `fe80::` entre el ASUS y el T410 por cable (ver la tarea; hizo falta corregir el anuncio de mDNS en interfaces solo IPv6). *Estado anterior (03-12-2026): criterio de finalización cumplido en los equipos; todo implementado, con una prueba pendiente en los equipos.* El 01-12 se validaron mDNS, el emparejamiento sin IP, el cable directo sin DHCP (con direcciones IPv4 de enlace local `169.254.x.x`), los códigos erróneos, la caducidad y `forget`. El 03-12 se implementaron D1 (versión del protocolo) y `worker join fe80::…%interfaz`. D1 entre un binario anterior (`e3e1d2e`) y uno nuevo se validó el 07-12-2026. Falta probar en los equipos una conexión real solo por `fe80::` (en la prueba con cable había IPv4 de enlace local y Fusion la prefirió, como está diseñado), que necesita el cable.

**Tareas**
- [x] Certificado del Master con identidad estable: SAN fija `fusion-master` más las IPs locales (compatibilidad); `--advertise-host` opcional. *Los Workers verifican al Master por `fusion-master`. Validado el 30-11-2026: Master sin `--advertise-host`, huella estable y conexión por Wi-Fi y por cable directo `10.10.10.x`.*
- [x] Revocación básica: `fusion master revoke <nodo>` y rechazo del nodo en todas las RPC. *También cierra su canal de trabajos, cancela sus trabajos y no permite volver a aprobarlo. Validado el 30-11-2026 con tres Workers de prueba.*
- [x] `fusion master forget <nodo>`: borra el registro, la solicitud de emparejamiento y los trabajos de un Worker **ya revocado**; la identidad sigue bloqueada. Rechaza nodos no revocados y nombres ambiguos. *Validado el 01-12-2026: seis Workers de prueba olvidados; `forget` del T410 real sin revocar, rechazado (`is not revoked`); solo quedan los dos registros originales.*
- [x] Límite de peticiones también en el emparejamiento antiguo (`RequestPairing`): 1 por segundo y 32 pendientes como máximo.
- [x] Emparejamiento por código: `fusion master pair` genera un código de 6 dígitos de un solo uso, con caducidad (10 min) y máximo 3 intentos; intercambio SPAKE2 que autentica la CA y la CSR sin huella larga; límite de 1 sesión/s. *Servicio `CodePairingService` en TCP 50054; `--require-approval` opcional. Validado el 30-11-2026 con `--code` (tres emparejamientos correctos).*
  - [x] Código escrito en la pregunta interactiva. *Fallaba en el T410 (30-11-2026) por el salto de línea; corregido, cubierto por un test de extremo a extremo y validado el 01-12-2026 (`prueba-mdns` y `prueba-cable`, emparejados sin `--code`).*
  - [x] Código erróneo rechazado e invalidado tras tres intentos, en equipos reales. *Validado el 01-12-2026: tres `000-000` rechazados y `invalidated after 3 attempts`.*
  - [x] Caducidad del código, en equipos reales (`--ttl 1m`). *Validado el 01-12-2026: `the code expired before a Worker used it`.*
- [x] El Worker recuerda las últimas direcciones donde encontró a su Master (`last_master_addresses` en `worker-identity.json`, campo opcional compatible con ficheros antiguos) y las prueba en cada intento de reconexión, después de la IP indicada. *Validado el 30-11-2026: `worker join` sin IP ni huella.*
- [x] Un Worker ya emparejado sigue reintentando si el Master no está accesible al arrancar (reinicio de los dos equipos); uno nuevo se detiene en el primer error. *Validado el 30-11-2026: reconexión automática tras reiniciar el Master.*
- [x] `fusion worker join` sin argumentos: pide el código si no hay identidad; si la hay, reconecta usando la CA guardada (sin `--fingerprint`). *Un Worker nuevo busca el Master por mDNS; con varios, pide `--master <nombre>`. Validado el 01-12-2026: el T410 encontró `pop-os-177d` por mDNS y se emparejó escribiendo solo el código; el T410 real (`e33becfe…`) reconectó con `worker join` sin argumentos.*
- [x] Anuncio mDNS `_fusion._tcp` del Master en todas las interfaces compatibles (TXT con versión, huella corta de la CA y puerto de emparejamiento); `--no-mdns` y `--mdns-interface`. *Instancia `<host>-<4 hex de la huella>`; si el anuncio falla, el Master arranca igual y lo avisa. Validado el 01-12-2026: `phase35_mdns -- --ignored` pasa en el ASUS y `worker discover` en el T410 ve `pop-os-177d (this Worker's Master)`.*
- [x] Descubrimiento en el Worker con preferencia Ethernet > Wi-Fi e IPv4 > IPv6 global > IPv6 de enlace local; conexión a `fe80::%interfaz` mediante un conector TCP propio. Las direcciones descubiertas se suman en cada intento a las recordadas. *Un Worker emparejado solo busca la instancia con su CA, y solo cuando no responde ninguna dirección conocida. Las `fe80::` no se guardan (su interfaz puede cambiar): se redescubren. El Master escucha en `[::]` (IPv4 e IPv6) para que funcione con solo `fe80::`; un test empareja y conecta solo por IPv6 (`::1`). Validado el 01-12-2026 entre los dos equipos por Wi-Fi y por cable directo con IPv4 de enlace local (`169.254.173.132`, ruta por `enp0s25`).*
  - [x] Conexión real solo por `fe80::` entre los dos equipos: cable directo con `ipv4.method disabled` en los dos perfiles y el Wi-Fi apagado; el Worker debe mostrar `Master address: fe80::…%enp0s25`. *El 01-12 no se demostró: con IPv4 de enlace local disponible, Fusion la eligió. 11-12-2026, ASUS y T410 por cable directo con IPv4 desactivado en los dos y el Wi-Fi del T410 apagado: el Worker, sin IP, encontró al Master por mDNS y mostró `Master address: fe80::67e6:ee4b:c9d2:678d%enp0s25`, y un trabajo de 15 s terminó bien. Fallo encontrado y arreglado: el Master no se anunciaba en una interfaz con solo `fe80::` (`if-addrs` sin su opción `link-local` no la veía).*
  - [x] `fusion worker join fe80::…%interfaz`: una dirección de enlace local escrita a mano lleva su interfaz (nombre o índice); sin ella, o con una interfaz que no existe, se rechaza con un mensaje claro. Vale también para el flujo antiguo con `--fingerprint`.
  - [x] Test automático que conecte a una dirección `fe80::` con su interfaz (sin depender de multicast), para que una conexión IPv4 que funciona no oculte un fallo de IPv6. *`phase35_link_local`: usa una `fe80::` real de la máquina; sin interfaz se rechaza, con la interfaz equivocada (`lo`) no conecta, y con la correcta se empareja, ejecuta un trabajo y reconecta (también con `--fingerprint`). Comprobado que falla si se pierde el scope ID. Se salta solo si la máquina no tiene ninguna `fe80::`.*
- [x] `fusion worker discover` para diagnóstico.
- [x] **D1** (ver Fiabilidad y operación): versionado del protocolo negociado al conectar. *Al registrarse, el Worker envía el rango de versiones que habla y la versión de Fusion; el Master elige la más alta común y la devuelve. Sin versión común, el Master lo rechaza con un mensaje que dice qué equipo actualizar, y el Worker se detiene en vez de reintentar. Solo se añadieron campos al proto: el campo antiguo sigue llevando `"2"`, así que un Worker anterior funciona con el Master nuevo y uno nuevo con un Master anterior. Versión actual: 5 (la 3 añade las unidades de compilación de la Fase 4b, la 4 conserva los trabajos durante los cortes y la 5 envía las unidades comprimidas contra otra anterior). Tests: `fusion-network` (negociación), `fusion-worker` (errores permanentes) y `phase35_protocol` (Worker actual, Worker anterior simulado, Worker más nuevo y más antiguo que el Master). El Worker muestra `Protocol version: 5 (Master: Fusion 0.1.0)`.*
  - [x] Validar en los equipos con binarios reales de antes de D1: Master nuevo con un Worker en `e3e1d2e`, y Worker nuevo con un Master en `e3e1d2e`. *Validado el 07-12-2026 con el X280 y un binario compilado en `e3e1d2e`: Worker `e3e1d2e` con el Master actual (se emparejó con código, ejecutó un `echo` y el Master lo registró como "Worker from before Fusion recorded it"), y Worker actual con un Master `e3e1d2e` en un directorio de datos temporal (`Protocol version: 2 (Master from before version negotiation)`, `echo` completado). Los nodos de prueba se revocaron y olvidaron.*
- [x] Mantener el flujo antiguo (`worker join <ip> --fingerprint`, puertos 50051/50053) y probar que un nodo emparejado con él reconecta con el binario nuevo. *Automatizado en `phase1_pairing`; validado el 30-11-2026: el T410 (`e33becfe…`), emparejado con versiones anteriores, reconecta con el binario nuevo con huella, sin huella y sin IP, conservando su ID.*
- [x] Pruebas: SPAKE2 con código correcto e incorrecto, agotamiento de intentos, caducidad, código de un solo uso, orden de direcciones e integración con `--no-mdns`. *Unitarias en `fusion-network`, `fusion-master`, `fusion-discovery` y `fusion-worker`; de extremo a extremo en `phase35_code_pairing`, `phase35_revocation` y `phase35_mdns` (el descubrimiento real va marcado `#[ignore]`: necesita multicast).*
- [x] Documentar cortafuegos (UDP 5353, TCP 50052 y 50054) y qué hacer si NetworkManager no asigna `fe80::` con cable directo.
- [x] Validar en el ASUS y el T410 el código escrito en la pregunta, tres códigos erróneos, caducidad, `master forget`, `phase35_mdns -- --ignored`, emparejar sin IP, reconexión por mDNS y el cable directo sin IPs fijas. *Validado el 01-12-2026 con el commit `e3e1d2e` (ver Hitos). Solo queda la conexión por `fe80::` (arriba).*

**Entregable:** `fusion master pair` en el Master y `fusion worker join` en el Worker bastan para unir un equipo.

**Criterio de finalización:** [x] cumplido el 01-12-2026 (commit `e3e1d2e`):
- [x] Con el ASUS y el T410 unidos por **cable directo y sin DHCP**, un Worker nuevo se empareja escribiendo solo el código. *Con IPv4 de enlace local; la variante solo `fe80::` sigue pendiente (ver tareas).*
- [x] Tras reiniciar cualquiera de los dos equipos, el Worker se reconecta sin intervención. *Reinicio del Master: reconexión automática. Reinicio de Manjaro: al relanzar `worker join` reutiliza su ID sin código (el arranque automático del Worker como servicio llega en la Fase 6).*
- [x] Un código erróneo tres veces queda invalidado.
- [x] Un Worker emparejado antes de esta fase sigue funcionando sin volver a emparejarse (`e33becfe…`).

**Riesgos y decisiones**
- Cortafuegos y Avahi en el puerto 5353; NetworkManager con cable directo sin DHCP; varias interfaces activas.
- Usar SPAKE2 del crate `spake2` estable (sin criptografía propia); el código vive en la base de datos del Master durante su vigencia.
- El entorno de desarrollo actual (VS Code en Flatpak) no permite probar multicast: la validación de mDNS será en equipos reales.
- Los certificados de Worker duran 1 año y aún no se renuevan: planificar la renovación antes de que caduquen los primeros (noviembre de 2027).

---

## Fase 4: Compilación distribuida

**Objetivo:** demostrar con un caso real que Fusion acelera una tarea.

Diseño, algoritmos, mediciones y plan por partes (4a–4g) en [docs/compilacion-distribuida.md](docs/compilacion-distribuida.md).

**Estado (11-12-2026): terminada.** Validada en los tres equipos. Por cable, Git lanzado desde el T410 tarda **58,5 s repartido frente a 138,5 s sin Fusion** (35 s cuando el T410 ya tiene los manifiestos del build anterior), y AWS-LC 75,8 s frente a 118,6 s. La 4g también se probó por cable. Lo que no mejoró (repartir desde el equipo rápido, los árboles en el build de AWS-LC) está documentado. Queda abierto **E1** (Fiabilidad y operación): el sobrecoste en CPU y memoria del Master y del Worker, y fijar objetivos.

*Estado anterior (07-12-2026):* Todas las partes (4a–4g) están implementadas y probadas de forma automática, también en seis distribuciones. En los equipos (ASUS y X280 por Wi-Fi): Git lanzado desde el X280 tarda **24,2 s repartido frente a 97,5 s sin Fusion** y un corte de Wi-Fi a mitad de un build no lo rompe; lanzado desde el ASUS, repartir no ayuda (14,1 s frente a 11,1 s), porque el X280 es mucho más lento. Medidas en [resultados](docs/resultados-compilacion.md). Falta probarlo por cable y con el T410; hasta entonces no se cierra ninguna parte.

**Enfoque (tras medir):** un build desde cero no puede bajar del fichero más lento (camino crítico) ni superar la potencia sumada de los equipos. Por eso la fase combina caché, reparto con un algoritmo que mide la velocidad real de cada equipo, compilación anticipada mientras se edita y, al final, trabajo de otros equipos en su tiempo libre. Todo sin suponer nada del hardware y en cualquier distribución.

**Tareas**
- [x] Estudiar cómo funcionan distcc, icecream y sccache y qué aporta Fusion de distinto. *Sección 1 del documento de diseño.*
- [x] Elegir el proyecto de referencia. *Git (muchos ficheros parecidos) y AWS-LC (dominado por un fichero gigante); solo C/C++ en esta fase, Rust queda para después.*
- [x] **4a** `fusion cc`, caché local por contenido y `fusion build` (disfraz en `PATH` y lanzador de CMake). *Tests unitarios y de extremo a extremo con make: objetos y `.d` idénticos byte a byte con y sin Fusion; tras `make clean`, todo desde la caché; un cambio de cabecera nunca reutiliza un objeto antiguo (comprobado que el test falla si la huella no incluye el código preprocesado). Medido en el ASUS con AWS-LC: 16,6 s sin Fusion, 17,4 s con la caché vacía, 0,79 s con la caché llena, y 330 de 330 objetos idénticos.*
  - [x] Validar en los dos equipos: compilar Git con `fusion build -- make -j`, `make clean` y volver a compilar; comprobar que `./git --version` funciona y medir. *07-12-2026, cada equipo solo (`--local`), Git 2.47.1: ASUS (`-j16`) 11,7 s sin Fusion, 14,4 s con la caché vacía y 4,1 s tras `make clean`; X280 (`-j4`) 70,0 s, 96,1 s y 6,1 s. En los dos, `./git --version` funciona y los 518 objetos son idénticos byte a byte a los compilados sin Fusion. Git usa `-MMD`, así que con la caché vacía no entra el modo depend (3.3).*
- [x] **4a.2** Matriz de CI con varias distribuciones (Debian, Ubuntu, Fedora, Arch, openSUSE y Alpine): `ci/distro-test.sh`, un trabajo por distribución en GitHub Actions. *Pasa en local con Docker (05-12-2026) y en GitHub (commit `8985cca`), con el sandbox probado de verdad en cada distribución (`FUSION_REQUIRE_SANDBOX=1`).*
- [x] **4b** Paquete del compilador enviado a los nodos, sandbox con bubblewrap, protocolo 3 con unidades de compilación y `fusion unit compile --check`. *Comprobado en el ASUS con Master y Worker locales: la unidad se compila en el sandbox del Worker con el paquete del Master y el `.o` es idéntico byte a byte al local, también con `-g`. Sin sandbox, el Master explica por qué ese Worker no acepta unidades. Probado también en Alpine y Arch.*
  - [x] Validar entre los dos equipos: Master en uno y Worker con `--compile-units` en el otro, que tiene otra versión de GCC instalada; `fusion unit compile --check`. *07-12-2026: Master en el ASUS y Worker en el X280; la unidad (con `-g`) se compiló en el sandbox del X280 con el compilador del ASUS y el `.o` fue idéntico byte a byte (7072 bytes). Pero el X280 tiene el mismo GCC 13.3.0 que el ASUS: falta la variante con otra versión instalada.* *08-12-2026, con otra versión: el Worker del X280 arrancado con `gcc` y `cc` apuntando a gcc-12; desde el ASUS (GCC 13.3), `fusion unit compile --check` dio un objeto idéntico byte a byte al local (4792 bytes, `.comment` GCC 13.3), mientras que el gcc-12 del X280 da otro (4672 bytes): el sandbox usa el compilador enviado, no el instalado. Al revés, un build en el X280 con gcc-12 compiló sus 24 unidades en el ASUS, que no tiene gcc-12 (`.comment` GCC 12.4); el código es idéntico al local en las 24, y la información de depuración solo cambia en el texto `DW_AT_producer`, donde gcc-12 anota `-fdirectives-only` (GCC 13 no). Visto de paso y corregido el mismo día: `fusion build` solo interceptaba `cc`, `gcc`, `g++`, `c++`, `clang` y `clang++`, así que `make CC=gcc-12` se compilaba sin Fusion y sin avisar; ahora también enlaza los compiladores del `PATH` con versión o plataforma en el nombre (test `a_compiler_with_a_version_in_its_name_goes_through_fusion`, que falla sin el cambio). En el X280, `make CC=gcc-12` repartió 16 de 24 unidades al ASUS.*
- [x] **4c** Calibración, reparto con tiempo estimado de fin y ejecución duplicada; builds desde cualquier nodo con permiso.
  - [x] Algoritmo de reparto (crate `fusion-scheduler`): una cola por nodo en orden de la más larga a la más corta, elección por lo último que la unidad retrasa, exploración de nodos poco medidos, factores de velocidad y coste por unidad aprendidos de forma robusta, red medida por mínimos cuadrados, copias al final del build, reasignación y unidades rezagadas. *18 tests con simulaciones: el segundo build con `make -j` queda a menos de un 0,5 % de la cota inferior, y una calibración 3 veces peor que la real se corrige en el primer build. Comprobado que los tests fallan si se quita cada pieza.*
  - [x] Calibración con una unidad de referencia generada por Fusion; el Master guarda el tiempo de cada Worker por paquete del compilador; `fusion unit calibrate --node N`. *Probada de extremo a extremo en el ASUS. Con batería una calibración puede salir hasta 3 veces lenta; el algoritmo lo corrige con los tiempos reales.*
    - [x] Calibrar el T410 contra el ASUS con `fusion unit calibrate`. *07-12-2026, con el X280 en su lugar: el ASUS tarda 0,44 s con la unidad de referencia y el X280 1,24 s (2,8 veces más). 11-12-2026: el T410 tarda 1,43 s frente a 0,44 s del ASUS (3,3 veces más; el X280, 2,7), con el GCC 13.3 del ASUS empaquetado.*
  - [x] Reparto en el Master y `fusion build` repartido: el equipo que compila pregunta dónde compilar cada unidad. *Un Worker que falla se excluye y la unidad se coloca en otro; sin Master, o si no responde, se compila en el equipo. De extremo a extremo en el ASUS (Master y Worker locales): objetos y `.d` idénticos a un build sin Fusion; segundo build entero desde la caché. Pasa también en Alpine y Arch con el sandbox real.*
    - [x] Compilación por adelantado del segundo build y copias de las unidades rezagadas. *Las unidades caras que hay que recompilar arrancan al empezar el build; `make` las encuentra en la caché o espera (nunca se compilan dos veces). Lo aprendido de cada nodo sobrevive a un reinicio del Master. Tests `expensive_units_start_ahead_in_the_next_build` y `a_worker_that_disconnects_takes_no_more_units`.*
    - [x] Validar entre los dos equipos: `fusion build -- make -j` de Git en el ASUS con el T410 como Worker; ver cuántas unidades van a cada uno y medir. *07-12-2026, con el X280 en lugar del T410: 14,1 s repartido frente a 11,1 s sin Fusion (12,2 s con Fusion sin repartir). El Master no mandó ninguna unidad al X280: cada una tarda 177 ms en el ASUS y el X280 es 2,8 veces más lento por hilo, con 3 huecos frente a 16. Lo que se pierde es el coste de Fusion (preprocesar y preguntar al Master). Repartir ayuda al equipo lento, no al rápido. 11-12-2026 con el T410 por cable (1 Gb/s): igual, 16,1 s repartido frente a 12,3 s sin Fusion (14,9 s con Fusion sin repartir); el Master mandó 3 de 518 unidades al T410 (3,3 veces más lento, 4 huecos).*
  - [x] Builds desde cualquier nodo con permiso (`fusion nodes allow-build` / `deny-build`). *Por el socket local del Worker y su conexión mTLS, sin abrir puertos; sin permiso, todo se compila en el equipo y se dice por qué. Test `another_node_launches_builds_once_allowed` (comprobado que falla sin la comprobación del permiso).*
    - [x] Validar desde el X280: `fusion nodes allow-build` en el ASUS y `fusion build -- make -j` de Git en el X280. *07-12-2026: 24,2 s repartido (mediana de 3 rondas, las 518 unidades en el Worker del ASUS) frente a 97,5 s sin Fusion; ver Hitos.*
  - [x] De extremo a extremo con 2 Workers locales. *`a_worker_that_dies_mid_build_does_not_break_it` (dos Workers, uno se mata a mitad) y `another_node_launches_builds_once_allowed` (un Worker lanza el build y el otro compila).*
  - [x] **Las velocidades aprendidas derivaban** (08-12-2026). Velocidad de cada nodo y coste de cada unidad se aprenden juntos y solo se ve su producto: sin ancla, la escala derivaba y un nodo que dejaba de recibir unidades parecía cientos de veces más lento para siempre (en el X280, 500 veces; sus builds se compilaban solo allí, 90–110 s en vez de 22 s). Ahora cada velocidad aprendida se queda a menos de 4 veces de la calibración del nodo, que se guarda con lo aprendido. Test `learned_speeds_stay_near_the_calibration`; comprobado en el ASUS y el X280.
  - [x] Verificar una muestra: el equipo que compila vuelve a compilar 1 de cada 32 unidades que llegan de fuera y compara los objetos (`FUSION_VERIFY`). *08-12-2026: 12 builds de Git desde el X280, entre 7 y 22 unidades comprobadas en cada uno, ninguna diferencia. Falta avisar al Master si alguna vez difiere.*
  - [x] Validar en los dos equipos con Git y AWS-LC, por cable y por Wi-Fi. *Por Wi-Fi, entre el ASUS y el X280: la primera prueba (06-12-2026) no mostró mejora (el ASUS no tenía Worker y cada unidad preguntaba al Master por un Wi-Fi con 200 ms de ping). Tras los cambios probados en un laboratorio simulado con Docker (unidades comprimidas, protocolo 5; conexión aparte para las unidades; caché compartida en el Master; `$FUSION_JOBS`; aciertos sin preprocesar; compilar en el equipo lo que tardaría más en llegar por la red), el 07-12-2026 Git desde el X280 tardó 24,2 s frente a 97,5 s, y AWS-LC también se midió (ver [resultados](docs/resultados-compilacion.md)). Por cable, el 11-12-2026 desde el T410 (1 Gb/s, Worker en el ASUS): Git 58,5 s repartido frente a 138,5 s sin Fusion; AWS-LC 75,8 s frente a 118,6 s.*
- [x] *Compila en segundo plano, con `nice 19` y en los Workers si hay Master, las unidades afectadas por un cambio; se para durante un `fusion build` y con batería. Test `phase4d_watch`: los objetos son siempre los del código actual.*
  - [x] Validar en un equipo real con Git: editar una cabecera con `fusion watch` en marcha y ver que el siguiente `make` sale de la caché. *07-12-2026, en el X280 con el Master del ASUS: 3 s después de añadir una declaración a `mailmap.h`, `watch` tenía listas las 12 unidades afectadas (compiladas en el ASUS), y el siguiente `make` no compiló ninguna. Control sin `watch`, con otra declaración distinta: 12 compiladas. Cabecera restaurada y `./git --version` correcto.*
- [x] **4e** Robustez ante cortes, R3, R5, D2 y S1 (ver Fiabilidad y operación). *Tests `phase4e_disconnections` (un proxy corta la conexión en silencio: un trabajo termina durante el corte y otro después, los dos `completed` en su primer intento), `phase4e_backup` y las comprobaciones de D2 en `phase3_jobs`. Una revisión del 06-12-2026 corrigió nueve fallos de robustez (trabajos huérfanos tras reiniciar el Master, un solo proceso por directorio de datos, copias diarias con el reloj adelantado, `fusion watch` y los `#include` nuevos, entre otros), cada uno con un test que falla sin la corrección.*
  - [x] Validar en los equipos: cortar el Wi-Fi del X280 unos segundos con un trabajo largo en marcha y a mitad de un build repartido. *07-12-2026, a mitad de un build: Wi-Fi del X280 apagado 10 s a los 10 s de un build repartido de Git. El Worker se reconectó a los 5 s, el build terminó bien (46,6 s), `./git --version` funcionó y el siguiente build volvió a repartirse entero (22,4 s). Con un trabajo largo, el mismo día: un `sleep 60` sin reintentos (`--retries 0`) en el X280 y el Wi-Fi apagado 10 s a los 7 s. El Worker dijo "Keeping 1 running job(s) for up to 120 s while reconnecting", el Master "reconnected and kept 1 job(s)" y el trabajo terminó `completed` en su primer intento (1/1), sin procesos sobrantes.*
  - [x] **La medida de la red se olvida al reconectar.** El Master guardaba la velocidad medida de las unidades de cada nodo mientras estaba en marcha, aunque el nodo se reconectara. Una medida tomada con unidades atascadas en un corte podía hacer que los builds de ese nodo se compilaran en el propio equipo durante muchos builds. Ahora se olvida al cerrarse la conexión del nodo (test `a_node_that_reconnects_measures_its_link_again`, que falla sin el cambio). *Sospechoso de los 132 s del 07-12-2026 (ver Hitos), pero no reproducido en los equipos: con el Wi-Fi apagado 10 s, la versión anterior también se recuperó enseguida. Falta reproducir un salto a otra red a mitad de un build.*
- [x] *`bench/bench.sh` y `FUSION_TIMINGS=1`; resultados en [docs/resultados-compilacion.md](docs/resultados-compilacion.md). Medido en un equipo, repartido por Wi-Fi (X280) y por cable (T410, 11-12-2026).*
- [x] **4g** Preprocesado remoto y trabajo en el tiempo libre de otros equipos. *El equipo envía los ficheros de la unidad y el Worker la preprocesa y compila en el sandbox; `fusion watch` envía así las unidades tras un cambio. 07-12-2026 desde el X280 (Worker en el ASUS), objetos idénticos byte a byte: con Git, 17,6 s frente a 19,6-21,9 s sin 4g, y `fusion watch` 17,7 s frente a 42-44 s; con AWS-LC, `fusion watch` 21,7 s frente a 31,8 s, pero el build tras un cambio es un 10-15 % más lento (cada unidad gana unos 40 ms al preprocesarse en el Worker). También el modo depend (Git en el X280 con la caché vacía: 82 s frente a 95 s). 11-12-2026 desde el T410 por cable: Git repartido tarda lo mismo con árboles que sin ellos (34,8-35,9 s frente a 33,9-35,5 s; 139 s sin Fusion). Solo va como árbol un 30 % de las unidades, porque el `sha1.h` de libmd en el T410 se llama igual que una cabecera de Git y Fusion no envía lo que el Worker podría resolver con otro fichero, como debe. El código máquina es igual al de un `make` normal en las 518 unidades; en una (`read-cache.o`) cambian unas listas de ubicación de la información de depuración, y lo mismo pasa compilando a mano con `-fdirectives-only`, sin Fusion (es GCC 16). Decidir cuándo enviar árboles queda como mejora para más adelante: dos reglas probadas no lo mejoraron, y en estas pruebas los árboles ganan en segundo plano (`fusion watch`) y empatan o pierden poco en el build.*
- [x] Tareas de Fiabilidad y operación de esta fase: **R3** (salidas atómicas), **R5** (no perder resultados durante cortes), **S1** (copia de seguridad del Master) y **D2** (trazabilidad de versiones). **E1** (sobrecoste de Fusion): 4f y, desde el 11-12-2026, `bench/overhead.sh` (ver docs/planificador.md).
- [x] Definir el entorno de compilación idéntico. *Decisión: enviar el compilador del equipo que compila (con sus bibliotecas y su cargador dinámico) y ejecutarlo en un sandbox; se implementa en 4b.*
- [x] Tipo de trabajo `compile_unit`: recibe el código ya preprocesado y devuelve el objeto compilado. *Parte 4b.*
- [x] Reparto de unidades entre nodos y recogida de resultados. *Parte 4c; validado por Wi-Fi entre el ASUS y el X280.*
- [x] Caché de resultados para no recompilar lo que no cambió. *Parte 4a, local; compartida entre equipos en 4c/4g.*
- [x] Manejo de fallos: si un nodo cae, la unidad se reasigna. *Parte 4c; validado cortando el Wi-Fi del X280 a mitad de un build (4e).*
- [x] Benchmarks: tiempo con 1 nodo, 2 nodos y con diferentes redes (Ethernet y Wi-Fi). *Git y AWS-LC: Wi-Fi con el X280 (07-12-2026) y cable con el T410 (11-12-2026); ver [resultados](docs/resultados-compilacion.md).*
- [x] Documentar los resultados, sean buenos o malos. *En [docs/resultados-compilacion.md](docs/resultados-compilacion.md): un equipo, Wi-Fi con el X280 y cable con el T410, con Git y AWS-LC, también lo que no mejoró.*

**Entregable:** `fusion build <comando>` que compila de forma distribuida.

**Criterio de finalización:** el tiempo de compilación con varios nodos es menor que con uno solo en el proyecto de referencia, o se documenta con datos por qué no y qué cambiar. *Visto por primera vez el 07-12-2026 con Git lanzado desde el X280 (24,2 s frente a 97,5 s) y confirmado por cable el 11-12-2026 desde el T410 (58,5 s frente a 138,5 s). Cumplido.*

**Riesgos y decisiones**
- En redes lentas, enviar datos puede costar más que compilar.
- Diferencias de arquitectura o de versión de librerías producen resultados incompatibles.
- **Punto de decisión:** si no hay mejora, replantear el enfoque antes de seguir.

---

## Alfa 1: Computación colaborativa

**Objetivo:** que Fusion reparta el trabajo de aplicaciones que no son suyas, sin reescribirlas: las arranca, les da sus archivos y recoge lo que producen, con la identidad, el planificador, los límites y la pausa que ya tiene.

Diseño y plan de pruebas en [docs/colaborativo.md](docs/colaborativo.md).

**Estado (11-12-2026): 1a terminada; 1b sin empezar.** 1a (archivos de los trabajos, límites y limpieza, lotes, adaptador Blender y `fusion render`; protocolo 7) tiene pruebas automáticas y pasó la 5.2 en el ASUS y el T410 con Blender 4.5 el 11-12-2026. La parte 1a se puede adelantar en el laboratorio de Docker; ninguna parte se cierra sin probarla en los equipos.

**Lo que no es:** no acelera un programa cualquiera (un juego o el navegador no se pueden repartir sin cambiarlos), no es un runtime universal ni otro Ray, y no mueve programas que Fusion no haya arrancado.

**Tareas**
- [x] Revisar el diseño y decidir las preguntas abiertas (sección 7 del documento). *10-12-2026: `.blend` empaquetado y comprobado antes de empezar; el Master parte el lote en trozos pequeños (reparto dinámico); resultados en el almacén del Master, válidos solo con el trozo terminado y el sha256 comprobado; límites que el dueño puede cambiar; trozos de 1 MiB; llamadas aparte para los archivos. Tolerancia medida el 11-12-2026 con el ASUS y el T410: PSNR 83-86 dB; se fija PSNR ≥ 60 dB.*
- [x] **1a** Artefactos, lotes y Blender.
  - [x] Almacén de artefactos por contenido en el Master (sha256 y zstd), manifiestos, caché en cada Worker, transferencia por trozos reanudable, rutas seguras, límites de tamaño, resultados declarados por el tipo de trabajo y limpieza. Una sola vez, para todas las integraciones; a partir de lo que ya mueve las unidades de compilación. *10-12-2026: hecho, también la caché con límite y la limpieza (paso 2: reserva de disco del dueño, `--files-cache`, borrado de lo usado hace más tiempo y de los archivos de trabajos terminados hace más de 7 días): `"files": true` en `job-types.json`, `fusion job submit --file`, `fusion job fetch`, entradas en solo lectura en `in/` y resultados desde `out/`, descarga que sigue tras un corte, resultados que solo cuentan si llegan enteros, protocolo 7 y esquema 3. Test `alfa1a_files`. Probado en el ASUS y el T410 con Blender el 11-12-2026 (escena, fotogramas y caché); la limpieza a los 7 días y la reserva de disco no se forzaron en los equipos, solo en los tests.*
  - [x] Lotes: un trabajo grande partido en trabajos normales, con su recogida de resultados, sin trozos repetidos y con los reintentos que ya existen. *10-12-2026: hecho con pruebas automáticas (`job submit --range 1-100 --per 5 … {first} {last}`, `fusion batch show`, `fusion batch fetch`, 3 reintentos por trozo por defecto, archivos guardados una vez, choque de resultados detectado). En los equipos, 11-12-2026: cuatro lotes de 24 fotogramas entre el ASUS y el T410, todos completos y sin repetidos.*
  - [x] Adaptador Blender: tipo `blender-render` que activa el dueño del Worker, `--disable-autoexec` obligatorio, bubblewrap sin red, solo CPU; dependencias del `.blend` en el manifiesto; versión de Blender, motor y dependencias comprobados antes de asignar. *10-12-2026: hecho con pruebas automáticas y un Blender falso (`"adapter": "blender"`, `fusion render`, `fusion batch cancel`, versión exigida a todos los trozos); con Blender 4.5.17 de verdad en el ASUS y el T410 el 11-12-2026 (`worker types`: "version 4.5.17 LTS"). La caja vale para cualquier programa (`"sandbox": true`); probada en el ASUS con cgroups reales el 10-12-2026: límites aplicados, `/home` vacío, sin red, entrada en solo lectura, `oom_killed` al pasarse de memoria y un lote de 3 trozos recogido entero.*
  - [x] Pruebas en el laboratorio de Docker (sección 5.1 del documento): cortes durante una transferencia, Worker parado a mitad, archivo corrupto, caché reutilizada, resultado repetido, límites, rutas maliciosas y dependencias que faltan. *10-12-2026: cubiertos con tests automáticos de procesos locales, no con Docker (ver sección 8 del documento); en los equipos, 11-12-2026, el Worker cortado a mitad (el resto sigue cubierto por esos tests).*
  - [x] Validar en los equipos (sección 5.2): un proyecto real de Blender repartido entre al menos dos equipos físicos; un Worker cortado a mitad, sin fotogramas perdidos ni repetidos; comparación de píxeles en el mismo equipo y con tolerancia entre equipos distintos; tiempo frente a un solo equipo. *11-12-2026, ASUS y T410, escena de prueba de 24 fotogramas (Cycles CPU): por Fusion, idénticos píxel a píxel al render local del ASUS; T410 frente a ASUS, PSNR 83-86 dB; `kill -9` al Worker del T410 a mitad: su trozo se repitió en el ASUS y el lote acabó entero. Tiempo: Blender solo en el ASUS 47,1 s, Fusion con el ASUS 56,4 s, ASUS + T410 76,5 s; con el X280 también (Wi-Fi), 78,4 s y PSNR 97-98 dB frente al ASUS: más lento, porque el T410 y el X280 son unas 12 veces más lentos y su trozo acaba el último. Detalle en el documento, sección 5.2.*
  - [x] Lotes con equipos de distinta velocidad. *11-12-2026: el Master mide cuánto tarda cada Worker en un trozo de cada lote y no le da uno que acabaría después de que los rápidos acaben lo que queda; al final copia en otro Worker el trozo que va lento, y cuenta el primero que acaba (el otro se cancela sin gastar reintentos). Test `a_slow_worker_gets_no_more_pieces_and_its_last_one_is_copied` (falla si se quita cualquiera de las tres partes). Además, el Master reparte el siguiente trozo en cuanto acaba uno (antes esperaba hasta 0,5 s) y `fusion render` mira cada 0,5 s. En los equipos (ASUS, T410, X280): 78,4 s → 50-51 s en 3 tandas (el ASUS solo, 50,5 s; Blender sin Fusion, 47,1 s); con trozos de 1, 80,6 → 51,5 s; con el T410 cortado a mitad, 176,5 → 50,0 s; siempre 24 de 24 fotogramas. Ya no es más lento que el ASUS solo, pero tampoco más rápido: con equipos 12 veces más lentos el máximo es un 12 %. Con dos equipos parecidos sí acelera: T410 + X280, 406,5 s frente a 681,8 s del X280 solo (1,68 veces, el 95 % de lo posible). Revisado después: una copia nunca congela ni para otros trabajos, no se copian los lotes enviados con `--node`, un trozo que falló no hace parecer rápido a su Worker, y dos índices evitan leer todos los trozos cada medio segundo (test `copies_never_preempt_skip_pinned_pieces_and_failures_do_not_look_fast`, que falla sin cada arreglo). Ver docs/planificador.md, paso 4b.*
- [ ] **1b** Servicios (procesos que siguen encendidos, con pausa y drenado), red entre Workers protegida (VPN de B1 o certificados de Fusion) y adaptador Ray. *Se diseña en detalle cuando 1a esté probada en los equipos.*
- [ ] **1c** Grupos (N equipos reservados a la vez, todos o ninguno) y adaptador MPI. *Después de 1b.*

**Entregable:** `fusion render` reparte un proyecto de Blender entre varios Workers y recupera los fotogramas de un equipo que falla.

**Criterio de finalización de 1a:** un proyecto real de Blender se reparte entre al menos dos equipos físicos y cumple el plan de pruebas de la sección 5.2.

**Riesgos y decisiones**
- Un `.blend` puede llevar scripts: el sha256 asegura que llegó entero, no que sea seguro. La protección es `--disable-autoexec` más el aislamiento, nunca uno solo.
- Las imágenes de procesadores distintos pueden no ser idénticas byte a byte: se comparan con tolerancia, y solo los archivos transferidos se comprueban con sha256 exacto.
- 1b y 1c no se adelantan: primero se demuestra 1a con hardware real.

---

## Fase 5: Scheduler y Resource Manager

**Objetivo:** que el Master decida automáticamente y que los usuarios fijen presupuestos.

**Estado (13-12-2026): Fase 5 terminada.** 5e (quitar los frenazos de Fusion) cerrada el 13-12-2026: tabla final en 5e.7 (dos casos en el límite del +5 %, cerrados con el visto bueno del dueño). *Antes, 12-12-2026: 5a-5d terminadas.* Todas las tareas de 5a-5d hechas y probadas en el ASUS, el X280 y el T410; las últimas, el 11-12-2026: afinidad de CPU, expropiación en Workers sin cgroups y reparto según la red para trabajos con ficheros. Diseño y plan por partes (5a–5d) en [docs/planificador.md](docs/planificador.md). 5a (elegir Worker) y 5b (prioridades y reintentos) implementadas, con pruebas automáticas y probadas en los equipos. 5c (drenar, pausar y ceder la CPU) y 5d (expropiación P2, métricas E2 y pruebas de caos R6) implementadas y probadas en el ASUS, el X280 y el T410 (11-12-2026).

**Tareas**
- [x] **5a** Elegir Worker: `fusion job submit` sin `--node`. *07-12-2026: el Master descarta los Workers que no tienen el tipo, no cumplen los requisitos o no tienen sitio en su presupuesto, elige el de más CPU libre y dice por qué en `fusion job show`; el trabajo espera si no cabe. Probado en el ASUS y el X280 (detalle en [planificador](docs/planificador.md)), también con un Worker anterior (solo recibe trabajos con `--node`). Probado también con el T410 el 11-12-2026: un tipo que solo tiene el T410 va allí, y `--min-cpus 8` va al ASUS diciendo "t410: has 4 logical CPUs".*
- [x] Cola de trabajos con prioridades y estados (ver **P1**). *Hecho en 5b; probado también con el T410 (11-12-2026): con el T410 lleno arrancaron alta, normal y baja, en ese orden.*
- [x] Tareas de Fiabilidad y operación de esta fase: **R1** y **R2** (política de reintentos e idempotencia), **R6** (pruebas de caos), **D3** (modo drenar), **P1** y **P2** (prioridades y expropiación) y **E2** (métricas de eficiencia).
- [x] Filtrado de nodos por requisitos (arquitectura, RAM, tipo de trabajo, disponibilidad). *Hecho en 5a; probado con el T410 (11-12-2026): `--architectures aarch64` espera diciendo por qué no sirve cada Worker.*
- [x] Puntuación de nodos: CPU libre, RAM, latencia y velocidad de red. *CPU libre y memoria en 5a. Latencia y red, 11-12-2026, porque con la Alfa 1a los trabajos ya llevan ficheros: el Master mide la velocidad a cada Worker al enviarle un fichero de 16 MiB o más (era 4 MiB hasta que, el 11-12-2026, se vio que con ficheros de 4-8 MiB medía lo que tardaba en ponerlos en cola, no en enviarlos), y un trabajo con ficheros va donde llegan antes (segundos enteros, con la latencia), si eso se sabe de todos los Workers posibles; si no, decide la CPU libre. En los equipos: T410 por cable 128,8 MB/s y X280 por Wi-Fi 12,8 MB/s; un trabajo sin ficheros fue al X280 (más CPU libre) y uno con 64 MiB al T410 ("its files arrive there in about 1 s"). Test `a_job_with_files_goes_where_they_arrive_sooner_if_that_is_known` (comprobado que falla sin el cambio). Pendiente: un Worker nunca medido hace que la red no cuente.*
- [x] Presupuesto de CPU por Worker (hilos) y de memoria (GB) configurables. *Al arrancar, con `--max-job-cpus` y `--max-job-memory` (Fase 3b); sin reiniciar, con `fusion worker budget` (08-12-2026), probado en el ASUS (cgroups reales) y el X280 (el Master deja de elegirlo y vuelve a elegirlo al restaurarlo) y el T410 (11-12-2026, igual).*
- [x] Afinidad y prioridad de procesos (nice). *5c, 08-12-2026: el Worker corre con `CPUWeight=20` (`--cpu-weight`), comprobado con cgroups reales en el ASUS y el X280. Afinidad, 11-12-2026: `fusion worker join --cpu-affinity 2-3` fija el Worker, sus trabajos y sus unidades en esas CPUs y deja las demás al dueño; el presupuesto pasa a ser esas CPUs (solo las que la máquina tiene encendidas: `2-7` en 4 CPUs cuenta 2; corregido el 11-12-2026). Probado en el T410, con y sin el scope de systemd: el Worker, todos sus hilos y el proceso del trabajo con afinidad 2,3, y las CPUs 0 y 1 al 0 % con dos trabajos. La primera versión solo fijaba un hilo (el resto ya existía y lanzaba los trabajos con 0-3); corregido.*
- [x] Reintentos y reasignación automáticos. *Hecho en 5a y 5b (ver R1 y R2); probado también con el T410.*
- [x] Política cuando el usuario del Worker necesita su equipo: pausar o reducir trabajos. *5c, 08-12-2026: `fusion worker pause`/`resume` congela los trabajos y para el reparto; probado en el ASUS, el X280 y el T410 (11-12-2026: 10 s pausado sin avanzar, 6 de 15 líneas; el `ticker` terminó con sus 15 líneas en 29,1 s, sin caducar).*
- [x] Presupuesto adaptativo (decidido: no se implementa): el Worker lee la presión del sistema (PSI de CPU y memoria) y la temperatura (ya la mide `fusion-discovery`; sin sensor cuenta como "no se sabe", no como "fría") y sube o baja los slots que anuncia, con histéresis; `CPUWeight` y los cgroups siguen siendo el control de base. Hace falta un campo nuevo en el latido, porque hoy los slots solo se anuncian al conectarse. Se decide con una prueba: el mismo build con otro programa ocupando la CPU, midiendo el tiempo de los dos, la temperatura y la frecuencia en tres casos: A solo `CPUWeight=20`, B con PSI, C con PSI y temperatura. Si B y C no mejoran a A, se queda solo la protección térmica o nada. *Idea del 08-12-2026. Prueba A/B/C del 08-12-2026 en el ASUS (build de Git lanzado desde el X280 con las unidades en el ASUS; el "dueño", un programa fijo en 16 hilos que tarda 22,9 s solo): el dueño tardó 28,0/22,9 s con A, 19,3/24,4 s con B y 22,4/21,8 s con C; el build, 37,1/33,9 s, 48,2/32,5 s y 52,0/48,3 s. **B no hizo nada:** con `CPUWeight=20` el dueño nunca esperó más de un 8 % por la CPU (el umbral era 20 %). **C frenó el build un 40 % sin mejora clara para el dueño:** el ASUS llega a 95 °C con el dueño solo (en AMD es su temperatura normal a plena carga), así que un umbral fijo salta con cualquier carga. Decisión: no se queda ninguno; `CPUWeight` basta. Lo que sí se queda: los huecos van en el latido (`unit_slots`), así que `fusion worker budget` también cambia los huecos sin reconectar (comprobado: desde el X280, 28 trabajos, 9 con `--cpus 2` en el ASUS y 28 tras `--reset`). 11-12-2026 en el T410, con un dueño que recorre 1 GiB de memoria (20 s solo) y dos trabajos de Fusion de 0,9 GiB y 1,5 CPUs: el dueño tardó 36,2 y 23,3 s (solo, 19,8 y 20,4 s), y la presión de memoria no pasó del 0,4 % (el umbral de B era 20 %), así que B tampoco habría hecho nada. La pérdida viene de compartir los 2 núcleos físicos del T410 (4 hilos), que ni `CPUWeight` ni el PSI evitan, y la primera vez de vaciar la caché de disco. Se mantiene la decisión. **Riesgo visto y corregido el mismo día:** el presupuesto de memoria por defecto es la mitad de la RAM aunque el dueño ya use más (en el T410, sin swap, podía dejar el equipo sin memoria). Ahora se deja al dueño una reserva (el 5 % de la RAM, al menos 512 MiB): el Master no da un trabajo con `--memory` a un Worker donde ese límite no cabe en lo libre en ese momento (espera y dice por qué), y el Worker arranca un trabajo sin `--memory` con lo libre como límite, así que si se pasa muere el trabajo y no los programas del dueño. En el T410, con un dueño de 1,5 GiB: un trabajo sin `--memory` arrancó con 1,4 GiB en vez de 2,8 GiB, y uno con `--memory 2.5G` esperó ("only 1.4 GiB of memory is free there now") hasta que el dueño liberó la memoria. Test `a_job_waits_when_the_owner_uses_the_memory_its_budget_promised` (falla sin el cambio). Pendiente: los trabajos ya en marcha pueden crecer hasta su límite, y los enviados con `--node` no se comprueban en el Master.*
- [x] Registro de decisiones del Scheduler para poder explicar por qué se eligió un nodo. *Hecho en 5a (`Placement:` en `fusion job show`); probado con el T410.*
- [x] Pruebas con nodos simulados para validar el algoritmo sin hardware real. *En `fusion-master/src/assign.rs`, con Workers simulados: elegir Worker y requisitos (5a), drenar y pausar (5c), congelar y parar (5d), ficheros y versión (Alfa 1a) y red; y con la base de datos en `jobs.rs`.*

- [x] **5e** Quitar los frenazos: que Fusion nunca sea más lento que no usarlo. *Plan del 12-12-2026, a partir de la tabla de aceleraciones y frenazos medidos en los equipos (docs/resultados-compilacion.md, docs/colaborativo.md 5.2, docs/planificador.md). Regla para todo 5e: cada paso se mide antes y después con `bench/bench.sh` u `bench/overhead.sh` en los equipos, y no se cierra sin esa medida.*
  - [x] **5e.1 Punto de partida.** Repetir con el binario actual los casos que frenan, con `RUNS=3`: Git con caché vacía sin repartir en el ASUS, el T410 y el X280; Git repartido desde el ASUS; AWS-LC con y sin árboles; render en el ASUS solo con y sin Fusion. *Hasta ahora: caché vacía +21 % en el ASUS, +28 % en el T410 y +50 % en el X280; repartido desde el ASUS +29 %; AWS-LC con árboles +12 %; render +7 %.* *Medido el 12-12-2026 (Git; AWS-LC y render, pendientes de repetir con su paso):* ASUS sin Fusion 14,3 s, caché vacía 13,6 s, llena 2,4 s, repartido con los dos ThinkPads 12,6 s (con Brave de fondo: sin Fusion varió entre 10,9 y 14,3 s); T410 135,8 / 170,1 / 10,2 s y repartido 50,4 s; X280 85,8 / 143,1 / 10,0 s. **Repetido sin ruido** (ASUS, Brave cerrado, mediana de 5): sin Fusion 11,21 s, caché vacía 12,13 s (+8 %, ya con la 5e.2), llena 2,11 s, repartido 12,29 s (+9,6 %; el ASUS compiló unas 440 de 518 unidades, el T410 unas 75 y el X280 casi ninguna, y aun así preprocesó todas: 39 s de CPU). Al medir salió una carrera del Makefile de Git 2.47.1 (`clar.o` no depende de `clar.suite`) que con la caché llena hacía fallar el build: `bench.sh` añade esa regla.
  - [x] **5e.2 Modo depend también con `-MMD`** (el mayor frenazo). *Causa medida: con la caché vacía Fusion preprocesa cada unidad solo para calcular su huella, y eso cuesta un 21-50 % del build. El modo depend (compilar directamente y sacar la lista de ficheros del `.d`) ya lo evita, pero no con `-MMD`, que usa Git: ese `.d` deja fuera las cabeceras del sistema y el build lo necesita tal cual.* Probar primero si GCC y Clang pueden escribir a la vez el `.d` del build (`-MMD`) y uno completo para Fusion (por ejemplo, `-Wp,-MD,…`); si no, generar el `-MMD` a partir del completo quitando las cabeceras de sistema, comprobado byte a byte contra el del compilador. **Objetivo:** Git con caché vacía sin repartir, como mucho +5 % en el ASUS y +10 % en el T410 y el X280; `.d` y objetos idénticos a los de sin Fusion. *Hecho el 12-12-2026.* GCC no escribe dos `.d` a la vez (con `-Wp,-MD` se pierde el del build) y `-H` queda grabado en la información de depuración, así que la unidad se compila con `-MD` (el objeto sale idéntico) y Fusion escribe el `.d` del build sin las cabeceras de los directorios de sistema, con el formato de GCC; antes comprueba que ese formato rehace byte a byte el `.d` completo, y si no, lo escribe el preprocesador. **En los equipos** (Git, `bench.sh`, mediana de 3, caché vacía sin repartir): X280 de +67 % (143,1 s frente a 85,8 s) a **+3,8 %** (90,4 s frente a 87,1 s); T410 de +25 % (170,1 s frente a 135,8 s) a **+4,9 %** (160,4 s frente a 152,9 s; en CPU, de +26 % a +4,8 %); ASUS, dentro del ruido (11,0-11,8 s frente a 10,9-12,7 s; el preprocesado pasa de 38 s a 0,6 s sumando las unidades). Los 518 `.d` y objetos de Git salen idénticos a los de sin Fusion, con la caché vacía y llena, en los tres (GCC 13.3 en el ASUS y el X280, GCC 16.2.1 en el T410). Con la caché llena, el X280 baja de 10,0 a 7,5 s.
  - [x] **5e.3 Preguntar antes de preprocesar.** *Causa: desde el equipo rápido el Master casi nunca reparte (3 de 518 unidades), pero cada unidad ya se preprocesó para poder enviarla (50 ms por unidad, más 9 ms de pregunta).* Si el Master contesta "en local", la unidad se compila en modo depend, sin preprocesar; y si la calibración dice que ningún ayudante compensa, `fusion build` deja de preguntar durante ese build. **Objetivo:** Git repartido desde el ASUS, como mucho +5 % sobre sin Fusion (hoy +29 %), sin empeorar el reparto desde el T410 (58,5 s). *Parte hecha el 12-12-2026:* en el equipo del Master, una unidad que nunca se compiló aquí se pregunta antes de preprocesarla (`ask` sin código): si el Master dice "aquí", modo depend; si va a un Worker, el Master pide el código (`send`). Compatible con un Master antiguo (rechaza `ask` y se pregunta como antes); por el relé del Worker no se usa (desde el T410 casi todo sale fuera). La CPU del ASUS repartiendo baja de 151-155 s a 146 s. **Pero el tiempo no llega al objetivo.** Medido en el ASUS (Git, builds sin Fusion y con Fusion alternados para que el calor y el turbo afecten a los dos por igual, mediana de 5, comprobando en cada build que reparte): con la cabecera cambiada 4 s antes, sin Fusion 10,89 s y repartido 11,88 s (+9 %); recién cambiada, +25 %; con el X280 drenado, +7 % (11,59 frente a 10,77 s), también en builds en los que el T410 solo se llevó 1 unidad. Hay mucha variación entre builds (10,4-15,7 s). Así que no es el Wi-Fi: el coste está en coordinar con el Master las unidades que el ASUS compila él mismo (esperar turno por cada una). *Corrección:* un primer resultado de +0,3 % se midió sin darse cuenta con el Master ya caído (en local); desde entonces cada medida guarda la línea de resumen del build. *Buscado el 12-12-2026* (hora de fin de cada unidad en el registro): el Master solo gasta 0,8 s de CPU por build, la CPU total ya es la de local y los 16 turnos locales nunca se pasan; lo que se perdía eran turnos ocupados sin compilar. Dos arreglos: (1) la unidad devolvía su turno después del papeleo (manifiesto, hashes, caché: unos 11 ms por unidad, 6 s de turnos parados por build); ahora lo devuelve al acabar el compilador. (2) Sin otros nodos el Master decía "compila sin turno" y `make -j33` lanzaba 33 compiladores en 16 hilos (cada unidad tardaba el doble, +12 %); ahora los builds de esta máquina siguen con turnos. **Resultado** (alternados, mediana de 6, ThinkPads conectados): sin Fusion 13,95 s, repartido 14,68 s, **+5 %** (antes +10 % en la misma tanda de medidas). Con un turno local de más (17) +6,8 %, sin mejora: descartado. Lo que queda es el traspaso de cada turno (unos 5 ms de ida y vuelta al Master en unidades de 150 ms). Medido con Brave y otras apps abiertas (sin Fusion 13,9 s en vez de 11 s), así que el ruido es de ±3 %. **Problema abierto:** en una medida con un juego abierto, los tres Workers (también el del ASUS) perdieron la conexión con el Master a la vez (`keep-alive timed out`) y el build quedó parado 62 s; puede ser lo mismo que tumbó todo a las 17:27. *Cerrado lo del parón:* fue el disco NVMe del ASUS, que se colgó a las 22:10:40 (esperas de E/S agotadas, reinicio del controlador y errores de lectura en el registro del sistema), no Fusion. Y la caída de las 17:27 fue un apagado normal del ASUS. *Medido con el ASUS libre*, sin Fusion, local y repartido alternados en la misma tanda: repartido ya no es más lento que local (sin Fusion 10,78 s, local 11,53 s, repartido 11,35 s), así que lo que quedaba era un coste de Fusion por unidad en los dos modos: unos 8 ms tras compilar, 6,5 de ellos en leer y hashear las cabeceras para el manifiesto (264 ficheros por unidad, 235 del sistema). Ahora las cabeceras del propio compilador no se leen (valen por su fecha e inodo; ninguna usa macros de hora). **Resultado** (7 rondas alternas, mediana): con `make -j16`, sin Fusion 11,30 s, **local 11,48 s (+1,6 %), repartido 11,53 s (+2,1 %)**. Con `make -j33` repartido +7,1 % (local +3,6 %): con unidades tan cortas el Master ya no manda nada a los ThinkPads, y los 17 procesos de más solo esperan turno. *Arreglado el `-j33`:* midiendo cuántos `gcc` corren a la vez se vio que con `-j33` los 16 turnos llenaban los 16 hilos (8 núcleos con SMT) y el trabajo propio de Fusion fuera de los turnos (arrancar cada llamada, el papeleo tras compilar, preprocesar lo que sale, el Master) se los quitaba a los compiladores: 140 s de compilación frente a 129 en local, la misma diferencia que el tiempo. Ahora el equipo del Master se da un turno menos que hilos (15). **Resultado final** (7 rondas alternas, mediana, `make -j33`): sin Fusion 11,05 s, local 11,47 s (+3,8 %), **repartido 11,40 s (+3,2 %)**, y vuelve a mandar unidades al T410. **Desde el T410** (cliente nuevo frente al de la 5e.2, alternados, 3 rondas): **47,3 s** frente a 51,3 s (referencia 58,5 s): no empeora. Ruido de las medidas: ±3 %.
  - [x] **5e.3b Cabeceras recién cambiadas.** *Encontrado al medir la 5e.3.* Una unidad con algún fichero cambiado hace menos de 3 s (`UNSETTLED`: con un reloj de ficheros grueso, como FAT, un cambio posterior podría no notarse) no guarda manifiesto, y para que el siguiente build la encuentre se preprocesa después de compilar. Pasa al guardar y compilar enseguida, y con las cabeceras que el propio build genera. Idea: guardar el manifiesto también entonces, con el SHA-256 de esos ficheros recientes, y comprobar su contenido (no solo su fecha) al usarlo; sin preprocesar. **Objetivo:** con la cabecera recién cambiada, repartido y caché vacía como mucho +5 % en el ASUS. *Hecho el 12-12-2026, de otra forma más pequeña que la idea:* los 3 s solo hacen falta con un reloj de ficheros grueso. En un sistema de ficheros local con fechas al nanosegundo (ext4, btrfs, xfs, tmpfs, overlayfs, f2fs, zfs, bcachefs; con las dos fechas en segundos enteros se toma por grueso) un cambio hecho mientras compila siempre queda fechado después de empezar, así que basta un margen de 100 ms; en los demás (FAT, NFS, SMB, FUSE…), 3 s como antes. Al hacerlo salió que una unidad compilada en modo depend solo se encontraba con su manifiesto exacto: volver al contenido de antes (cambiar de rama y volver) la recompilaba. Arreglado como ccache: el manifiesto guarda el SHA-256 de cada fichero (se calcula al leerlo para buscar `__DATE__`) y vale si coinciden las fechas o el contenido; hasta 4 manifiestos por clave; las carpetas del proyecto guardan también la huella de sus nombres. Las unidades compiladas por adelantado ya no usan el modo depend (el build las busca por la clave de su código preprocesado). **En el ASUS** (Git, cabecera cambiada justo antes, builds alternados, mediana de 5): sin Fusion 11,13 s, **Fusion con la caché vacía 11,29 s (+1,4 %)**, antes +9,5 %.
  - [x] **5e.4 Árboles solo para unidades largas.** *Causa: en AWS-LC las unidades compilan en ~90 ms y preprocesarlas en el Worker casi dobla su tiempo (168 ms).* Enviar el árbol solo si la unidad tardó más de un umbral en su compilación anterior (dato del manifiesto); sin dato, como hoy. **Objetivo:** con árboles nunca más lento que sin árboles, ni en AWS-LC ni en Git, y `fusion watch` igual de rápido que hoy. *Hecho el 13-12-2026, sin regla:* se probó la regla (árbol solo si la unidad tardó 150 ms o más la última vez, medido en el Worker sin su preprocesado; `fusion watch` siempre con árboles). Desde el X280 (Worker en el ASUS, build tras cambiar una cabecera, 3 rondas alternas, mediana): AWS-LC siempre árboles **20,3 s**, regla 22,4 s, sin árboles 20,4 s; Git siempre árboles **24,1 s**, regla 27,5 s, sin árboles 28,1 s. Tras las mejoras de la 5e.3, los árboles ya no pierden en AWS-LC, y la regla mezclada pierde en los dos (como las dos reglas anteriores). Se retiró la regla: el comportamiento de siempre cumple el objetivo. Desde el T410 empatan: Git 40,1 / 40,1 / 39,0 s; AWS-LC no envía árboles desde allí.
  - [x] **5e.5 Coste por trozo de los lotes.** *Hoy: render de 24 fotogramas, 47,1 s sin Fusion y 50,5 s con Fusion en el ASUS (+7 %).* Medir primero dónde van los 3,4 s (arrancar Blender en cada trozo, preparar `in/`, subir y bajar ficheros, esperas); según eso, trozos que crecen en los Workers rápidos o menos pasos por trozo. **Objetivo:** como mucho +3 % en el ASUS solo, sin perder lo ganado con equipos lentos y cortes (50 s). *Hecho el 13-12-2026 (opción pequeña; objetivo cambiado a +5 % con el visto bueno del dueño):* medido en el ASUS solo (Blender solo 44,2 s): un fotograma por trozo, que era el valor por defecto, 56 s (+26 %); 4 por trozo 48,5 s; 12, 47,0 s; un solo trozo 46,5 s (+5 %). Lo que no baja ni con un trozo: la reserva para el dueño (15 de 16 hilos, +2,3 %, a propósito), repartir y recoger (0,8 s) y comprobar la escena (0,3 s). Arreglo: `fusion render` sin `--per` hace dos trozos por Worker conectado (y mira cada 0,2 s en vez de 0,5). **Resultado:** ASUS solo 49,6 s frente a 47,9 s (**+3,5 %**, 3 rondas alternas); con los tres equipos 51,7-52,2 s frente a 54,4-54,6 s con `--per 2` en la misma tanda (Blender 47,6 s): no se pierde lo ganado. Trozos que crecen según la velocidad de cada equipo (cambia el esquema de la base de datos) quedan para más adelante; no se repitió el corte del T410 (la copia no cambió).
  - [x] **5e.6 Red mala.** *Hoy: el primer reparto por un Wi-Fi malo (200 ms de ping, 6,7 % de pérdidas) tardó el doble; los arreglos de después (no preguntar si nadie ayuda, red medida) solo se probaron con buena red.* Repetirlo en el laboratorio de Docker con `tc netem` (200 ms y 7 % de pérdidas) y, si sale bien, en los equipos (cambiar la red del X280 necesita el permiso del dueño). **Objetivo:** con red mala, como mucho +5 % sobre compilar sin Fusion. *13-12-2026, en curso (falta medir con el ASUS libre):* en el laboratorio salieron tres fallos, ya arreglados: (1) con el paquete del compilador sin llegar al Master, todas las unidades esperaban su subida (31 MB que se cortaban): un build de Git, 27 min parado → ahora se sube en segundo plano y se espera como mucho 5 s; (2) cada unidad se preprocesaba para luego compilarse aquí igual (295 s de CPU de más) → el Worker contesta `ask` y dice "aquí" antes de preprocesar; (3) lo que se compilaba aquí iba sin turnos: `make -j16` lanzaba 16 compiladores en 1,4 CPU → turnos del Worker, tantos como `nproc`. Medido antes del arreglo 3 (con otro programa usando 3 CPU, poco fiable): sin Fusion 57-64 s, con Fusion 65-81 s (+15 a +26 %). **Medido con los tres arreglos** (ASUS tranquilo, 3 rondas alternadas, X280 del laboratorio con 1,4 CPU y red mala): sin Fusion 56,1 / 57,3 / 56,3 s, con Fusion 64,3 / 67,0 / 62,9 s (**+12 a +17 %**; antes de los arreglos, colgado 27 min o +27 %). No llega al objetivo; falta ver de dónde salen los ~8 s que quedan. *Después:* `--local` en el mismo equipo del laboratorio da +2,5 %, así que lo demás era el camino por el Worker. Dos esperas más, arregladas: (4) cada reintento de subir el paquete volvía a parar las unidades hasta 5 s (5 intentos en 7 builds) → solo se espera al primero; (5) cada `fusion build` preguntaba al Master por los Workers y, con el enlace ocupado con el paquete, esperaba 3 s enteros → el Worker contesta con la última respuesta y pregunta de nuevo en segundo plano (la primera vez, como mucho 1 s). Medido tras (4): +10-11 %; tras (5) con 1 s: +7-8 %; con la respuesta guardada: sin Fusion 59,1 / 60,2 / 60,7 s, con Fusion 62,8 / 63,3 / 63,3 s (**+4,2 a +6,3 %, +5,2 % de media**). *Cierre (13-12-2026, binario 51cb7690a724):* sin Fusion 54,85 / 54,92 / 54,90 s, con Fusion 57,68 / 57,73 / 57,84 s (**+5,1 a +5,4 %**; al empezar, colgado 27 min). Lo que queda: `--local` en el mismo equipo ya cuesta +2,5 % (arrancar `fusion cc` y su papeleo con 1,4 CPU); el resto, preguntar al Worker antes de cada unidad. Cerrado en el límite, dentro de lo que varía una medida, con el visto bueno del dueño.
  - [x] **5e.7 Cierre.** Repetir la tabla de 5e.1 con todo junto en los tres equipos, publicar los resultados aunque no salgan bien, y anotar en cada caso lo que no se pudo bajar y por qué. *Medido el 13-12-2026 (binario fd52e8700cba, ASUS sin Brave ni juegos; `target/rm/5e/cierre.sh`, medianas):*

    | Caso | Sin Fusion | Caché vacía | Caché llena | Repartido | 5e.1 (caché vacía) |
    |---|---|---|---|---|---|
    | Git, ASUS (5 veces) | 9,94 s | 10,71 s (+7,7 %) | 2,38 s | — | +8 % |
    | Git, ASUS alternado (`three.sh`, 5 veces) | 11,33 s | 12,07 s (+6,5 %) | — | 11,59 s (+2,3 %) | repartido +9,6 % |
    | Git, T410 | 136,3 s | 159,4 s (+17 %) | 11,3 s | 55,5 s | +25 % |
    | Git, X280 | 86,0 s | 89,9 s (+4,5 %) | 7,0 s | 48,4 s | +67 % |
    | AWS-LC, X280 (árboles siempre) | 67,1 s | 69,8 s (+4 %) | 4,2 s | 37,0 s | — |
    | Render, ASUS solo (3 veces) | 41,5 s | Fusion 45,2 s (+8,6 %) | | | +7 % |
    | Red mala (laboratorio) | 56,3 s | Fusion 64,3 s (+15 %) | | | doble |

    Cumplen: X280 con caché vacía (Git y AWS-LC) y el repartido del ASUS. No cumplen todavía: ASUS con caché vacía (+6,5 a +7,7 %, objetivo 5 %), T410 con caché vacía (+17 %, objetivo 10 %: Fusion gasta un 17 % más de CPU, 622 frente a 530 s, en un equipo de 2 núcleos), render (+8,6 %: en este equipo solo, 2 trozos de 22 s; en la 5e.5 dio +3,5 % y hay que repetirlo) y red mala (+15 %). Falta el porqué de cada uno antes de cerrar. *T410, explicado (13-12-2026):* el +17 % era calor. `bench.sh` medía todas las veces sin Fusion y luego todas con Fusion; el T410 empieza a 63 °C y llega a 89 °C, y a esa temperatura va más lento. Alternado: sin Fusion en frío 149,8 s, con Fusion (89 °C) 162,1 s, **sin Fusion a 89 °C 157,9 s** (Fusion +3-4 % en las mismas condiciones). Con la caché en disco o en memoria da igual (163,9 frente a 162,1 s). `bench.sh` ahora alterna los casos vez a vez.

    **Medición final (13-12-2026, binario 51cb7690a724, `bench.sh` alternando los casos vez a vez, ASUS sin Brave, juegos ni Discord):**

    | Caso | Sin Fusion | Caché vacía | Caché llena | Repartido | Objetivo |
    |---|---|---|---|---|---|
    | Git, ASUS (5 veces) | 10,46 s | 11,00 s (+5,2 %) | 2,34 s | 11,02 s (+5,4 %) | ≤5 %: en el límite |
    | Git, T410 | 143,8 s | 154,3 s (+7,3 %) | 10,0 s | 51,5 s | ≤10 % ✅ |
    | Git, X280 | 86,1 s | 89,3 s (+3,7 %) | 7,0 s | 53,1 s | ≤10 % ✅ |
    | AWS-LC, X280 | 67,5 s | 70,3 s (+4,1 %) | 4,2 s | 37,2 s | ≤10 % ✅ |
    | Render, ASUS solo | 42,3 s | Fusion 43,2 s (+2,0 a +2,4 %) | | | ≤5 % ✅ |
    | Red mala (laboratorio) | 54,9 s | Fusion 57,7 s (+5,1 a +5,4 %) | | | ≤5 %: en el límite |

    Render: con un solo Worker, un solo trozo (dos costaban un arranque de Blender más; con uno, +6,4 %), y un Worker en el mismo equipo que su Master (su dirección es de este equipo) tiene por defecto todas las CPUs para trabajos, que solo lanza el dueño en el Master (con eso, +2,2 %); las unidades de builds de otros nodos le siguen dejando un hilo. Lo que no se pudo bajar del todo: en el ASUS y con red mala quedan unos 0,3 s por build de trabajo propio de Fusion (arrancar cada `fusion cc`, preguntar, guardar en la caché), un +5,1 a +5,4 %, dentro de lo que varía una medida entre tandas (±1-2 %). Cerrado así con el visto bueno del dueño. Lo que ayuda: con la caché llena, de 4 a 16 veces más rápido; repartido desde los ThinkPads, de 1,6 a 2,8 veces.

**Entregable:** `fusion job submit` ya no necesita indicar el nodo.

**Criterio de finalización:** con varios trabajos a la vez, el reparto respeta los presupuestos y ningún Worker supera su límite. *5e:* en ninguno de los casos de 5e.1 Fusion es más de un 5 % más lento que no usarlo (10 % en el T410 y el X280 con la caché vacía), medido en los equipos.

---

## Fase 6: Experiencia de uso

**Objetivo:** que otra persona pueda instalarlo y usarlo sin ayuda.

**Tareas**
- [ ] ~~Descubrimiento con mDNS~~ → adelantado a la Fase 3.5.
- [x] Paquetes de instalación (`.deb`, y otros según distro) y servicio systemd para el Worker. *13-12-2026 (6a): `fusion master|worker install` (servicio de usuario de systemd; comprueba las opciones antes de instalar, el Worker debe estar emparejado; `--print` y `uninstall`) y `packaging/build.sh`, que crea un `.deb` y un `.tar.gz` con `install.sh` (en `~/.local` o `/usr/local`, guarda la versión anterior: `--rollback`, `--uninstall`), con `fusion-app`, su icono y su entrada en el menú. Probado en un contenedor Ubuntu 24.04: el `.deb` se instala y se quita; con el `.tar.gz`, instalar, actualizar, volver atrás y desinstalar. Servicio probado en el ASUS con el Master de pruebas: el Master lo ve conectado, ejecuta un trabajo, tras un `kill -9` systemd lo arranca de nuevo en unos 5 s y vuelve a conectarse, sus trabajos usan el cgroup del servicio, y `uninstall` lo quita todo. En el T410 (Manjaro) y el X280 (Ubuntu), instalados con el `.tar.gz` y como servicio con sus datos de siempre: conectados al Master, un trabajo en cada uno y de vuelta solos tras un `kill -9`; los dejo así. `packaging/build-old.sh` crea los paquetes dentro de Debian 12: necesitan glibc 2.34; el `.deb` probado en contenedores Debian 12, Ubuntu 22.04 y 24.04. El `.deb` instalado con `apt` en el X280 (Ubuntu 24.04): `fusion` responde, `fusion-app` encuentra todas sus bibliotecas y aparece en el menú con su icono. Terminada el 13-12-2026. Con `loginctl enable-linger` en los tres equipos, el X280 reiniciado sin abrir sesión vuelve a conectarse solo al Master.*
- [ ] Dashboard (web local o TUI): máquinas, recursos (presupuesto y uso real), trabajos en curso con su tipo, cola, historial y registros. *08-12-2026: diseño en [docs/dashboard.md](docs/dashboard.md) (web local servida por el Master, estilo retro, solo lectura). Hecha la primera parte: `fusion master start --dashboard` (solo `127.0.0.1`, comprobación de `Host`, solo GET) y la pantalla Resumen con datos reales (`/api/v1/overview`, histórico de 2 h y contadores de unidades en memoria); probada en el ASUS con un Master temporal y un Worker local, en escritorio y a 390 px. *Actualizado el 13-12-2026:* hechas las nueve secciones, Administrar equipos (seis pestañas) y el panel de cada Worker; probada con el ASUS, el T410 y el X280 conectados (los tres con datos reales; ruta con otro `Host`, `POST` de otro origen o que no es JSON: rechazados). Además, **aplicación de escritorio** `fusion-app` (ventana propia con la misma página, [docs/dashboard.md](docs/dashboard.md) 8b), probada en el ASUS. Falta: probarla en el móvil, el acceso remoto con token (B1), más tests (9 para unas 4.000 líneas). El icono (el del menú y el de la barra de tareas) llega con el paquete de la 6a; visto en el ASUS el 14-12-2026.*
- [ ] Tareas de Fiabilidad y operación de esta fase: **B1** (acceso remoto por VPN), **D4** (distribución de binarios y vuelta atrás) y **S2** (copia del estado fuera del Master).
- [ ] Perfiles de funcionamiento: por ejemplo "modo juego" (Worker en pausa), "modo máximo rendimiento".
- [ ] Archivo de configuración documentado y valores por defecto razonables.
- [ ] Mensajes de error claros y guía de resolución de problemas. *13-12-2026: `fusion doctor` (solo lee): systemd de usuario, cgroups delegados, bubblewrap, linger, Worker emparejado y si llega a su Master, servicios, Master que contesta, cortafuegos y un servicio que usa otro `fusion`; lee la carpeta de datos de los servicios instalados. Probado en el ASUS, el T410 y el X280 (encontró el linger apagado en los tres y la doble instalación de los ThinkPads) y con un Master inalcanzable. 14-12-2026: la tabla de problemas frecuentes, en la guía de inicio rápido. Falta: que la siga alguien de fuera (6h).*
- [ ] Documentación de usuario y tutorial de inicio rápido. *14-12-2026: [docs/inicio-rapido.md](docs/inicio-rapido.md) y [docs/en/quickstart.md](docs/en/quickstart.md): instalar, Master como servicio, emparejar con código, comprobar con un trabajo, linger, actualizar o volver atrás, y una tabla de problemas con `fusion doctor`. Seguida al pie de la letra en dos contenedores limpios (Master Ubuntu 24.04, Worker Debian 12, con el `.deb`): el Worker encontró el Master por mDNS y el trabajo terminó; la prueba encontró dos textos mal (`doctor` pedía aprobar con código y la guía decía `online` en español), ya corregidos. Sin systemd en los contenedores, `install` se probó aparte en los equipos (6a). Falta: que la siga alguien de fuera (6h).*
- [ ] Inglés y español. *Adelantado (08-12-2026): la primera vez en una terminal `fusion` pregunta el idioma y lo guarda; `fusion language es|en` lo cambia y `FUSION_LANG` lo fija para una orden. Traducidos los mensajes de `master start`, emparejar, `nodes`, `job` y `worker`; probado en el ASUS y el X280. Documentación en inglés: `README.en.md`, `CONTRIBUTING.en.md`, `SECURITY.en.md` y `docs/en/` (este ROADMAP y las notas internas siguen solo en español). 08-12-2026, parte 2: la ayuda (`--help`, con un test que falla si un texto no tiene traducción), los mensajes de `build`, `watch` y `cache` y los errores del propio equipo (test `spanish_help_errors_and_build_report`). Falta: los textos que llegan de otro equipo o se guardan (por qué se eligió un Worker, por qué se rechazó un trabajo, el registro del sistema de un trabajo), que hoy se guardan ya escritos en inglés; los errores técnicos de contexto y los de clap; y probarlo en el T410.*

**Entregable:** instalación y conexión de un nodo nuevo en pocos minutos.

**Criterio de finalización:** una persona ajena al proyecto monta un entorno de dos equipos siguiendo solo la documentación.

---

## Fase 7: Nuevos tipos de trabajo

**Objetivo:** demostrar que Fusion es una plataforma, no solo un compilador distribuido.

**Tareas**
- [ ] Diseñar una interfaz clara para registrar tipos de trabajo (plugins o adaptadores). *11-12-2026: `job-types.json` con `"files"`, `"sandbox"` y `"adapter"`, guía en [docs/tipos-de-trabajo.md](docs/tipos-de-trabajo.md) y `fusion worker types`, que comprueba el archivo como lo arrancaría el Worker (listo o apagado y por qué, caja, versión y riesgos); probado en el ASUS. Falta probarlo en los demás equipos.*
- [ ] ~~Renderizado por fotogramas (Blender): reparto de rangos de fotogramas y recolección.~~ → adelantado a Alfa 1 (1a).
- [ ] Procesamiento de datos y compresión por bloques.
- [ ] Storage Manager: directorios autorizados por nodo, transferencias con el protocolo de Fusion.
- [ ] Evaluar NFS o SSHFS como alternativa de compartición.
- [ ] ~~Transferencia de datos de entrada y salida con comprobación de integridad.~~ → adelantado a Alfa 1 (1a, artefactos).
- [x] Documentar cómo crear un tipo de trabajo nuevo. *11-12-2026: [docs/tipos-de-trabajo.md](docs/tipos-de-trabajo.md) (campos, argumentos, la caja, trabajos y lotes, límites), con ejemplos de `xz` y `ffmpeg` probados en el ASUS con cgroups reales y la caja.*

**Entregable:** al menos dos tipos de trabajo además de la compilación.

**Criterio de finalización:** un render se reparte entre dos nodos y el resultado coincide con el de un solo nodo.

---

## Fase 8: GPU, ARM64 y más distribuciones

**Objetivo:** ampliar la compatibilidad de hardware y plataformas.

**Tareas**
- [ ] Detección de GPU: fabricante, modelo, VRAM, controlador, utilización, temperatura; integrada frente a dedicada; varias GPU por nodo.
- [ ] Adaptador NVIDIA (NVML/CUDA).
- [ ] Adaptador AMD (AMDGPU/ROCm).
- [ ] Adaptador Intel (oneAPI).
- [ ] Capacidades declaradas por el nodo (por ejemplo, "tiene CUDA") y requisitos declarados por el trabajo.
- [ ] Rechazo claro de trabajos con GPU en nodos incompatibles.
- [ ] Pruebas en Fedora, Debian, Arch y ARM64.
- [ ] Matriz de compatibilidad publicada en el repositorio.

**Entregable:** trabajos con GPU en nodos compatibles y matriz de plataformas soportadas.

**Criterio de finalización:** un trabajo de render con GPU se ejecuta en un nodo compatible y se rechaza con un mensaje claro en uno que no lo sea.

**Riesgos y decisiones**
- Es la fase que más hardware distinto necesita para probarse.
- La detección de GPU no implica poder ejecutar trabajos en ella: cada adaptador requiere trabajos preparados.

---

## Fiabilidad y operación (transversal)

Lo que necesita un entorno productivo además de las funcionalidades: qué pasa cuando algo falla, cómo se actualiza el sistema sin perder trabajo ni datos, y cómo se opera. Cada tarea se hace dentro de la fase indicada. Se añadió tras las preguntas de un usuario con experiencia en clústeres de procesamiento en producción.

**Estado actual (07-12-2026)**
- Un trabajo fallido se reintenta solo si su causa está en `--retry-on` y su tipo es idempotente (R1, R2). Un corte de red de hasta 120 s no interrumpe los trabajos (R5).
- Todo el estado está en SQLite en el Master, con copias diarias (S1), pero **sin réplica**: el Master es un punto único de fallo. Si cae más de 120 s, los Workers detienen sus trabajos y se reconectan cuando vuelve.
- El despliegue es manual en cada máquina y no hay vuelta atrás (D4). La versión del protocolo se negocia al conectar (D1).
- Hay prioridades en la cola (P1) y expropiación congelando trabajos (P2, en Workers con cgroups).
- Solo hay CLI, sin dashboard.

### Resiliencia
- [x] **R1 → Fase 5.** Política de reintentos por tipo de fallo (no arranca, código distinto de 0, timeout, límite de memoria, desconexión), con máximo configurable y espera exponencial. Se registra el motivo de cada reintento y de cada renuncia. *5b, 07-12-2026: `--retry-on` con `--retries` como máximo, espera de 1, 2, 4… s y el motivo en `fusion job logs`. Probado en el ASUS, el X280 y el T410 (11-12-2026: 3 intentos con espera de 1 y 2 s).*
- [x] **R2 → Fase 5.** Cada tipo de trabajo declara en `job-types.json` si es idempotente. Un trabajo no idempotente nunca se reintenta automáticamente: queda marcado para que el usuario decida. *5b, 07-12-2026: `"idempotent": false`; el usuario decide con `fusion job retry`. Probado en el X280 y el T410.*
- [x] **R3 → Fase 4.** Salidas atómicas: el trabajo escribe en un directorio temporal y su resultado solo se publica (renombrado) al completarse. Un fallo o un reintento nunca deja ni ve una salida a medias. *Cada intento empieza en un directorio de trabajo vacío, aunque el anterior dejara ficheros, y al arrancar el Worker borra los que quedaron de una ejecución que se cortó (test `every_attempt_starts_in_an_empty_directory`). Hoy un trabajo devuelve su estado y sus registros, que el Master guarda al terminar; los objetos compilados y los paquetes se escriben en un fichero temporal y se renombran. Cuando los trabajos devuelvan ficheros (Fase 7), se publicarán igual.*
- [ ] **R4 → Fase 7.** Comprobación de integridad (SHA-256) de todos los datos de entrada y salida transferidos (ya prevista en la Fase 7).
- [x] **R5 → Fase 4.** Si un trabajo termina durante un corte de red, el Worker conserva su resultado y lo entrega al reconectar, en vez de perderlo y contarlo como intento interrumpido. *Protocolo 4: el Worker conserva sus trabajos hasta 120 s, guarda los resultados de los que terminan y al reconectar dice qué conserva; el Master los retoma sin contar un intento. Con un Worker o un Master anterior, el comportamiento de antes. Test `phase4e_disconnections`.*
- [x] **R6 → Fase 5.** Pruebas de caos automatizadas: matar el Worker y el Master, cortar la red y llenar el disco con trabajos en curso. Comprobar que no se pierde ni se corrompe nada. *5d, 08-12-2026: `phase5_chaos` (SIGKILL de Workers y del Master, corte de red y disco lleno del Master, comprobando salidas exactas, intentos, procesos sueltos e integridad de la base de datos). Encontró y se corrigieron cuatro fallos: salida perdida si caía el Master (reenvío con posiciones, protocolo 6), salida mezclada entre intentos, eventos perdidos con el disco lleno y rechazos perdidos. Probado en el ASUS, el X280 y el T410 (ver [planificador](docs/planificador.md); con el T410, el 11-12-2026, `kill -9` de su Worker y del Master con seis `ticker` en marcha: los seis terminaron en el segundo intento con sus 15 líneas exactas). 10-12-2026, corte de red real: Wi-Fi del X280 apagado 32 s con un trabajo de 180 líneas (una por segundo) en marcha y sin reintentos; el Worker guardó el trabajo, se reconectó solo y el trabajo acabó `completed` en el primer intento con las 180 líneas exactas, en orden.*

### Estado del sistema y alta disponibilidad
- [x] **S1 → Fase 4.** Copia de seguridad en caliente de la base de datos del Master (API de backup de SQLite): periódica, con rotación y antes de cada migración del esquema. Comando `fusion master backup` y restauración documentada y probada. *Una copia al día (se guardan 7), otra antes de cada cambio del esquema (`PRAGMA user_version`, ahora 1) y `fusion master backup [--output]`. Cada copia se comprueba (`integrity_check`). `fusion master restore` se niega con el Master en marcha y guarda la base de datos sustituida. Test `phase4e_backup`: copia con el Master en marcha, se olvida el Worker, se restaura y vuelve. La primera vez que el Master real arranque con esta versión hará la copia `before-schema-1` y añadirá columnas y una tabla (sin tocar nada de lo que hay).*
- [ ] **S2 → Fase 6.** Copia del estado en otro equipo, cifrada. La clave privada de la CA nunca se copia en claro.
- [ ] **S3 → punto de decisión antes de la Fase 7.** Alta disponibilidad del Master: un Master en espera con réplica y conmutación manual, o elección automática de líder (tipo Raft). Debe incluir cómo proteger la clave de la CA, porque replicarla en los Workers amplía la superficie de ataque. Se documenta la decisión antes de implementar nada.

### Despliegue y versiones
- [x] **D1 → Fase 3.5.** Versionado del protocolo negociado al conectar, con compatibilidad con la versión anterior y un mensaje claro si no son compatibles.
- [x] **D2 → Fase 4.** Cada trabajo registra la versión de Fusion del Worker y la del tipo de trabajo que lo procesó, para saber qué datos se procesaron con versiones anteriores. *Campo opcional `version` en `job-types.json` y SHA-256 del programa ejecutado; los tres se guardan con el trabajo y se ven en `fusion job show`. Tests en `fusion-worker` y `phase3_jobs`.*
- [x] **D3 → Fase 5.** Modo drenar (`fusion nodes drain <nodo>`): el nodo deja de recibir trabajos y espera a que terminen los que tiene, para poder actualizarlo sin interrumpir nada. *5c, 08-12-2026: `fusion nodes drain`/`undrain`, también para las unidades de compilación; probado en el ASUS, el X280 y el T410.*
- [ ] **D4 → Fase 6.** Distribución de nuevas versiones a los Workers desde el Master, firmadas y verificadas, por tandas (drenar, actualizar y comprobar). Vuelta atrás a la versión anterior, que se conserva. *13-12-2026: hecha la vuelta atrás en cada equipo (`install.sh --rollback`, que conserva la versión anterior). Falta la distribución desde el Master.*

### Prioridades
- [x] **P1 → Fase 5.** Niveles de prioridad en `fusion job submit --priority` y orden de la cola por prioridad y antigüedad. *Hecho en 5b (ver Fase 5); probado también con el T410.*
- [x] **P2 → Fase 5.** Expropiación: si no hay recursos para un trabajo urgente, se congelan los de menor prioridad (`cgroup.freeze`, sin perder su progreso) y se reanudan después. Solo se cancelan y reencolan si son idempotentes. *5d, 08-12-2026: congelar y descongelar hecho y probado en el ASUS y el X280 (ver [planificador](docs/planificador.md)); probado también con el T410 el 11-12-2026. En un Worker sin cgroups (11-12-2026): el Master para los trabajos de menor prioridad que son idempotentes y que eligió él (uno con `--node` volvería al mismo Worker), los vuelve a poner en cola sin gastar un intento y el urgente espera a que terminen; parar también libera su memoria. Tests `a_worker_that_cannot_freeze_stops_only_stoppable_jobs_and_waits_for_them` y `without_freezing_an_urgent_job_stops_a_lower_one_which_is_queued_again` (falla sin el cambio). En el T410 sin cgroups: un `ticker` bajo de 2 CPUs se paró al llegar un `primos` alto, que terminó, y el `ticker` volvió a ejecutarse entero (15 líneas, 2/2 intentos).*

### Dashboard y acceso remoto
- [ ] **B1 → Fase 6.** Acceso remoto al dashboard solo mediante VPN (WireGuard o Tailscale), con guía documentada. El dashboard escucha solo en la red local o la VPN, con autenticación. Nunca se expone directamente a internet, de acuerdo con el principio de "solo red local".

### Eficiencia
- [x] **E1 → Fase 4.** *(`FUSION_TIMINGS=1` y `bench/bench.sh`, con el desglose medido entre equipos por Wi-Fi y por cable. 11-12-2026: `bench/overhead.sh` mide la CPU y la memoria del Master y del Worker en reposo, con 200 trabajos cortos y con 10 que escriben 8 MiB; objetivos fijados en docs/planificador.md, "Sobrecoste de Fusion". Al medir salió que la salida era lenta (8 MiB en 3,1 s): el Worker ahora junta lo que hay en la tubería en eventos de hasta 64 KiB y el Master guarda cada evento en un commit; ahora 0,3 s. En reposo, Master 0,4-0,5 % de CPU y 21-35 MiB.)* Medir el sobrecoste de Fusion por trabajo (latencia de despacho, CPU y memoria del Master y del Worker, coste de enviar los registros) y fijar objetivos.
- [x] **E2 → Fase 5.** Métricas de uso real frente a presupuesto, tiempo en cola y trabajos por minuto, visibles en la CLI y después en el dashboard. *5d, 08-12-2026: en la CLI con `fusion job stats` y `fusion job show` (uso real desde el cgroup de cada trabajo), probado en el ASUS y el X280; probado también con el T410 (11-12-2026: tres `primos` a 0,99 CPUs); el dashboard, en la Fase 6.*

---

## Hitos

### 28-11-2026: primer trabajo remoto entre dos equipos físicos

- **Master:** ASUS TUF Gaming A16 (AMD) con Pop!_OS. **Worker:** Lenovo ThinkPad T410 (Intel) con Manjaro Linux. Conexión por Ethernet.
- Emparejamiento completado; el Master reconoce al T410 como Worker conectado.
- `fusion job submit --node <T410> echo "Hola desde Fusion"`: el Master lo encoló, el T410 lo recibió y ejecutó `/bin/echo` localmente, el trabajo terminó en `completed` con código 0 y el ASUS recuperó la salida `Hola desde Fusion`.

**Demostrado:** un equipo envía un trabajo a otro equipo físico y recupera su resultado a través de la infraestructura propia de Fusion (mTLS, canal de trabajos, cola en SQLite, registro de tipos permitidos).

### 29-11-2026: límites y recuperación validados entre dos equipos

- Mismos equipos; el T410 conectado por Wi-Fi.
- Fase 3: rechazo de tipos no registrados, cancelación sin procesos residuales, corte de red con reintento (`Attempts: 2/2`) y reinicio del Master con el trabajo reintentado.
- Fase 3b en el T410: `memory.max`, `cpu.max` y `pids.max` aplicados por trabajo; `memhog` termina `oom_killed`; un proceso escapado con `setsid` no sobrevive al trabajo; `--cpus 0.5` se queda en el 50 % con throttling real del kernel (`cpu.stat`); el kernel rechazó forks por `pids.max` (`pids.events`); los cgroups de los trabajos desaparecen al terminar.

- Test automático `phase3b_limits` superado en los dos equipos con el mismo commit (`efeabb3`), con dash (Pop!_OS) y con bash (Manjaro) como `/bin/sh`.
- Certificado del Master: una `--advertise-host` mal escrita (`192.168.1.13~`) generaba un certificado con un nombre DNS inválido; ahora se rechaza al arrancar. Con el commit `4cf9fb4`, el Master anunció `192.168.1.13` con la misma CA, el T410 se reconectó por mTLS reutilizando su identidad y ejecutó un `echo` (`Fusion Fase 3 OK`, `job completed`).

**Fase 3 funcionalmente completada.**

### 30-11-2026: emparejamiento por código, revocación y cable directo

- Mismos equipos, unidos por un cable Ethernet directo sin router ni DHCP (ASUS `10.10.10.1`, T410 `10.10.10.2`, IPs fijas), commit `e952b81`.
- Master sin `--advertise-host`, con la huella de siempre; su certificado incluía la IP del cable.
- El T410 real (`e33becfe…`) reconectó con el binario nuevo con huella, sin huella y sin IP, conservando su ID. Ejecutó `echo "Fusion Ethernet OK"` por el cable.
- Tres Workers de prueba emparejados con un código de 6 dígitos (`--code`), revocados después y mostrados como `revoked`.
- Al reiniciar el Master, el Worker se reconectó solo.
- Encontrado un fallo: el código escrito en la pregunta interactiva se rechazaba (el salto de línea contaba como carácter). Corregido después.

### 01-12-2026: mDNS, emparejamiento sin IP y cable directo sin DHCP

- Mismos equipos, commit `e3e1d2e` en los dos.
- `cargo test -p fusion-cli --test phase35_mdns -- --ignored` superado en el ASUS. El Master real se anunció como `pop-os-177d` con los puertos 50051-50054 y el T410 lo vio con `worker discover`.
- Por Wi-Fi, un Worker nuevo (`prueba-mdns`) encontró el Master por mDNS y se emparejó escribiendo solo el código en la pregunta; al relanzarlo reutilizó su ID.
- Cable directo sin router ni DHCP, perfiles de NetworkManager en enlace local (`ipv4.method link-local`, `ipv6.method link-local`) y Wi-Fi apagado: un Worker nuevo (`prueba-cable`) encontró el Master por mDNS, se emparejó con el código y conectó a `169.254.173.132` (ruta por `enp0s25`). Ejecutó `echo "Fusion por cable directo"` y el ASUS recibió la salida.
- Al parar y arrancar el Master, el Worker se reconectó solo; tras reiniciar Manjaro, `worker join` reutilizó su ID sin pedir código.
- El T410 real (`e33becfe…`) conectó con `worker join` sin argumentos.
- Tres códigos erróneos invalidaron el código; un código con `--ttl 1m` caducó.
- Limpieza: seis Workers de prueba revocados y olvidados; `forget` rechazó al T410 real por no estar revocado. Solo quedan `d01eb058…` y `e33becfe…`.

### 07-12-2026: primer build repartido más rápido que en un solo equipo

- ASUS (Master y un Worker nuevo, `asus-worker`) y X280 (Worker con permiso para lanzar builds), por Wi-Fi. Binario de release compilado en el ASUS; el mismo en los dos equipos.
- **Unidad en otro equipo:** `fusion unit compile --check` en el X280: `.o` idéntico byte a byte. **Calibración:** el X280 tarda 2,8 veces más que el ASUS.
- **Git 2.47.1 desde el X280** (518 unidades): 97,5 s sin Fusion, 146,5 s con Fusion solo en el X280 y la caché vacía, 8,7 s con la caché llena y **24,2 s repartido** (mediana de 3 rondas limpias; las 518 unidades en el ASUS). El programa resultante funciona (`git version 2.47.1`).
- **Corte de Wi-Fi a mitad de un build:** el build terminó bien y el siguiente volvió a repartirse entero. Un `sleep 60` sin reintentos también sobrevivió a un corte de 10 s (1/1, `completed`).
- **Git desde el ASUS:** 14,1 s repartido frente a 11,1 s sin Fusion; el Master, con razón, no mandó nada al X280 (ver 4c).
- **D1:** un Worker `e3e1d2e` con el Master actual, y un Worker actual con un Master `e3e1d2e`, ejecutaron trabajos.
- **Fase 3 en el X280:** `kill -9` del Worker con un trabajo en marcha (limpieza al rearrancar, sin procesos) y requisitos (`aarch64` rechazado, `x86_64` ejecutado).
- **`fusion watch` con Git:** 3 s después de editar `mailmap.h`, las 12 unidades afectadas estaban en la caché y el siguiente `make` no compiló nada (sin `watch`: 12 compiladas).
- **Red:** el X280 tenía el ahorro de energía del Wi-Fi activado, y con él el ASUS no podía alcanzarlo (ARP sin respuesta). Además, su perfil Wi-Fi encajaba con dos redes del mismo nombre (la malla `192.168.68.x` y otro router `192.168.1.x`), y saltaba entre ellas perdiendo al Master entre 20 y 60 s. Con el ahorro desactivado y el perfil fijado a un nodo de la malla, la latencia pasó de 200 ms a 4-40 ms. Seguramente explica también los cortes del 06-12.
- **Encontrado:**
  - El primer banco de pruebas, justo después de esos saltos, tardó 132 s repartido: el ASUS apenas compiló nada. Tras reiniciar el Master, 24 s con la versión anterior y con la nueva. Probable causa: la medida de la red guardada durante los saltos (ver la tarea de la 4e).
  - Con la caché vacía y sin repartir, Fusion cuesta un 50 % más en el X280 (un 16 % en el ASUS): preprocesar para calcular la huella pesa más en un equipo lento.
  - Repartido, el tiempo que queda es sobre todo preprocesar en el X280 (535 ms de mediana por unidad), lo que haría la 4g.
  - Sin `--timeout`, un trabajo pedía 3600 s y se rechazaba en un tipo con un máximo menor. Resuelto el mismo día: el Worker usa el máximo del tipo.

**Pendiente en los equipos:** cable, T410, conexión solo por `fe80::` y el salto a otra red con el arreglo de la medida.

## Fuera del alcance (por diseño)

- Sumar RAM o VRAM de varios equipos en un único espacio.
- Mejorar los FPS de juegos usando otros ordenadores.
- Distribuir aplicaciones arbitrarias sin adaptación.
- Dependencias de nube o servidores externos.

## Seguimiento

Cada fase se gestionará como un *milestone* de GitHub y cada tarea como un *issue*. Los resultados de las mediciones (sobre todo los de la Fase 4) se publicarán en el repositorio.
