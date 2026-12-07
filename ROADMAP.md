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
| 5 | Scheduler y Resource Manager | Reparto automático y presupuestos |
| 6 | Experiencia de uso | mDNS, dashboard, perfiles |
| 7 | Nuevos tipos de trabajo | Renderizado, datos y almacenamiento |
| 8 | GPU, ARM64 y más distribuciones | Adaptadores y compatibilidad amplia |

Además de las fases, hay un bloque transversal de **[Fiabilidad y operación](#fiabilidad-y-operación-transversal)** (resiliencia, despliegue, estado del sistema, prioridades y acceso al dashboard). Sus tareas tienen un identificador (R1, D1…) y se realizan dentro de la fase indicada en cada una, sin cambiar el orden de las fases.

---

## Fase 0: Preparación del repositorio

Antes de escribir funcionalidad.

- [x] Crear el repositorio con licencia Apache 2.0 (`LICENSE`), `README.md` y `ROADMAP.md`.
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
- [x] Modelo de trabajo: identificador, tipo, requisitos (CPU, RAM, arquitectura), argumentos y estado. *Requisitos (`--min-cpus`, `--min-memory`, `--architectures`): el Worker los comprueba con datos leídos al recibir el trabajo y lo rechaza si no los cumple. Elegir automáticamente un Worker que los cumpla es parte del planificador (Fase 5).*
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
  - [ ] Requisitos: en el T410, un trabajo con `--architectures aarch64` queda `rejected` sin ejecutarse y uno con `--min-cpus 1 --min-memory 100M --architectures x86_64` se ejecuta. *Validado el 07-12-2026 en el X280 (Worker x86_64): `--architectures aarch64` quedó `rejected` ("architecture must be aarch64; this Worker is x86_64") y `--min-cpus 1 --min-memory 100M --architectures x86_64` se ejecutó. Falta en el T410.*
- [x] **Fase 3b:** límites con cgroups v2, relanzado automático en un scope delegado de systemd, rechazo de trabajos si no se pueden aplicar límites (salvo `--allow-unlimited`) y limpieza al arrancar de los trabajos de una ejecución anterior.
- [x] Validar la Fase 3b en los dos equipos reales con `cargo test -p fusion-cli --test phase3b_limits -- --ignored` y con un trabajo real:
  - [x] Comprobar los controladores delegados (`cgroup.controllers` de `user@UID.service`) en el ASUS y el T410; si falta `cpu`, aplicar el drop-in `Delegate=` del README. *29-11-2026: `memory, pids, cpu` en el T410; en el ASUS el test aplicó `cpu.max`.*
  - [x] Un trabajo con `--memory 64M` que intenta usar más memoria queda `oom_killed` y el equipo no se resiente (29-11-2026, T410 y ASUS).
  - [x] Un trabajo con `--cpus 0.5` que hace un bucle infinito no pasa del 50 % de un núcleo (`top`) (29-11-2026, T410: 50 % en `ps`, `cpu.max = 50000 100000`, throttling en 1038 de 1045 periodos según `cpu.stat`).
  - [x] Matar el Worker con `kill -9` durante un trabajo y volver a arrancarlo: informa de que limpia los trabajos de la ejecución anterior y no queda ningún proceso. *29-11-2026: el Master marcó el trabajo `interrupted` y no quedaron procesos, pero no se vio el mensaje de limpieza y el `sleep 120` pudo terminar solo; repetir con `sleep 600` comprobando justo después del `kill -9`.* *Validado el 07-12-2026 en el X280 con un `sleep 600`: tras el `kill -9`, el `sleep` seguía vivo (como está previsto); al arrancar de nuevo, el Worker dijo "Stopped 1 job(s) left behind by a previous Worker run" y "Deleted 1 job director(ies) left by an earlier run", el `sleep` y el cgroup del scope anterior desaparecieron y el Master marcó el trabajo `interrupted` ("Worker reconnected without it").*
  - [x] El test automático completo pasa en los dos equipos (29-11-2026, commit `efeabb3`: ASUS con dash `pids.max=50 pids.current=49 refused forks=1`; T410 con bash `pids.max=50 pids.current=50 refused forks=1`).
  - [x] Repetir `phase3b_limits` (incluida la prueba `forkbomb`) en los dos equipos con el commit actual. Después de `efeabb3` se añadieron los requisitos de hardware y la validación de `--advertise-host`; aunque no tocan cgroups, la prueba de estrés de procesos no se da por superada hasta repetirla. *Repetido el 07-12-2026 sobre `78b1ffb` (con los cambios de `job submit` sin commitear) en el ASUS y en el X280 (Ubuntu 24.04, en lugar del T410): pasa en los dos, con `memory, pids, cpu` delegados y `forkbomb: pids.max=50 pids.current=49 refused forks=1`.*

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

**Estado (03-12-2026): criterio de finalización cumplido en los equipos; todo implementado, con una prueba pendiente en los equipos.** El 01-12 se validaron mDNS, el emparejamiento sin IP, el cable directo sin DHCP (con direcciones IPv4 de enlace local `169.254.x.x`), los códigos erróneos, la caducidad y `forget`. El 03-12 se implementaron D1 (versión del protocolo) y `worker join fe80::…%interfaz`. D1 entre un binario anterior (`e3e1d2e`) y uno nuevo se validó el 07-12-2026. Falta probar en los equipos una conexión real solo por `fe80::` (en la prueba con cable había IPv4 de enlace local y Fusion la prefirió, como está diseñado), que necesita el cable. No se marca como cerrada hasta probar la conexión por `fe80::`.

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
  - [ ] Conexión real solo por `fe80::` entre los dos equipos: cable directo con `ipv4.method disabled` en los dos perfiles y el Wi-Fi apagado; el Worker debe mostrar `Master address: fe80::…%enp0s25`. *El 01-12 no se demostró: con IPv4 de enlace local disponible, Fusion la eligió.*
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

**Estado (07-12-2026): en curso. Partes 4a a 4e implementadas y probadas de forma automática; 4f con el script, las mediciones en un equipo, un laboratorio simulado con Docker y la primera mejora medida entre dos equipos; 4g con el preprocesado remoto implementado y validado en los equipos (objetos idénticos; con Git, un 10-20 % más rápido desde el X280; con AWS-LC, un 10-15 % más lento tras un cambio, pero `fusion watch` más rápido).** El 06-12-2026, la primera prueba real entre el ASUS y el X280 por Wi-Fi no mostró mejora. El 07-12-2026, con un Worker en el ASUS y el Wi-Fi del X280 estabilizado, Git compilado desde el X280 tardó **24,2 s repartido frente a 97,5 s sin Fusion** (ver Hitos y [resultados](docs/resultados-compilacion.md)), y un corte de Wi-Fi a mitad de un build no lo rompió. `fusion watch` también se validó con Git en el X280. Lanzado desde el ASUS, repartir no ayuda (14,1 s frente a 11,1 s) y el Master no usa el X280, que es mucho más lento: queda documentado por qué. AWS-LC desde el X280 también se midió (ver resultados). Falta: el cable y el T410. Hasta entonces no se marca ninguna parte como cerrada. Protocolo actual: 5 (la 4 añade la conservación de trabajos durante los cortes y la 5, las unidades comprimidas contra otra anterior); los builds desde otros equipos no necesitan una versión nueva, porque un Master anterior responde que no conoce el servicio y el build se compila en el equipo. Las fases 3 y 3.5 cumplen su criterio de finalización; sus pruebas pendientes en los equipos siguen abiertas y no se dan por superadas.

**Enfoque (tras medir):** un build desde cero no puede bajar del fichero más lento (camino crítico) ni superar la potencia sumada de los equipos. Por eso la fase combina caché, reparto con un algoritmo que mide la velocidad real de cada equipo, compilación anticipada mientras se edita y, al final, trabajo de otros equipos en su tiempo libre. Todo sin suponer nada del hardware y en cualquier distribución.

**Tareas**
- [x] Estudiar cómo funcionan distcc, icecream y sccache y qué aporta Fusion de distinto. *Sección 1 del documento de diseño.*
- [x] Elegir el proyecto de referencia. *Git (muchos ficheros parecidos) y AWS-LC (dominado por un fichero gigante); solo C/C++ en esta fase, Rust queda para después.*
- [x] **4a** `fusion cc`, caché local por contenido y `fusion build` (disfraz en `PATH` y lanzador de CMake). *Tests unitarios y de extremo a extremo con make: objetos y `.d` idénticos byte a byte con y sin Fusion; tras `make clean`, todo desde la caché; un cambio de cabecera nunca reutiliza un objeto antiguo (comprobado que el test falla si la huella no incluye el código preprocesado). Medido en el ASUS con AWS-LC: 16,6 s sin Fusion, 17,4 s con la caché vacía, 0,79 s con la caché llena, y 330 de 330 objetos idénticos.*
  - [x] Validar en los dos equipos: compilar Git con `fusion build -- make -j`, `make clean` y volver a compilar; comprobar que `./git --version` funciona y medir. *07-12-2026, cada equipo solo (`--local`), Git 2.47.1: ASUS (`-j16`) 11,7 s sin Fusion, 14,4 s con la caché vacía y 4,1 s tras `make clean`; X280 (`-j4`) 70,0 s, 96,1 s y 6,1 s. En los dos, `./git --version` funciona y los 518 objetos son idénticos byte a byte a los compilados sin Fusion. Git usa `-MMD`, así que con la caché vacía no entra el modo depend (3.3).*
- [x] **4a.2** Matriz de CI con varias distribuciones (Debian, Ubuntu, Fedora, Arch, openSUSE y Alpine): `ci/distro-test.sh`, un trabajo por distribución en GitHub Actions. *Probada en local con Docker el 05-12-2026: las seis pasan los 29 bloques de tests (Debian 13 con GCC 14.2, Ubuntu 24.04 con GCC 13.3, Fedora 45, Arch y openSUSE Tumbleweed con GCC 16.2, Alpine 3.24 con musl y GCC 15.2). Encontró un test que suponía `/usr/bin/touch` (en Alpine está en `/bin`). Con las seis a la vez en la misma máquina, dos tests con tiempos límite fallaron por falta de CPU; de una en una, pasan. En GitHub pasó entera con el commit `8985cca` (05-12-2026). Desde entonces el sandbox también se prueba de verdad en cada distribución (`FUSION_REQUIRE_SANDBOX=1`); antes esos tests se saltaban porque los contenedores no tenían bubblewrap. El 06-12-2026 Arch falló en GitHub con `Address already in use`: los tests reservaban puertos con `bind(0)`, que salen del rango efímero del kernel, el mismo que usan las conexiones salientes, así que el Worker de otro test en paralelo podía quedarse con el puerto antes de que el Master lo abriera. Ahora los puertos de los tests salen de fuera de ese rango (leído de `/proc/sys/net/ipv4/ip_local_port_range`) y nunca se repiten en el mismo proceso.*
- [x] **4b** Paquete del compilador enviado a los nodos, sandbox con bubblewrap, protocolo 3 con unidades de compilación y `fusion unit compile --check`. *Comprobado en el ASUS (Pop!_OS, GCC 13.3, bubblewrap): Master y Worker locales, la unidad se compila en el sandbox del Worker con el paquete descargado del Master y el `.o` es idéntico byte a byte al local, también con `-g`; el programa enlazado funciona. En los entornos sin sandbox, el Master explica por qué ese Worker no acepta unidades. Al probar el sandbox en contenedores apareció un fallo: el Worker comprobaba un sandbox más sencillo que el real, y en Docker anunciaba que aceptaba unidades que luego fallaban todas al montar `/proc`. Ahora la comprobación usa los mismos montajes y el sandbox ya no monta `/proc`. También se corrigió el empaquetado cuando GCC da rutas con `..` o un `as` con ruta absoluta, y en Arch: el cargador dinámico se guardaba en la ruta que muestra `ldd` (`/usr/lib64/…`) y no en la que pide el binario (`/lib64/…`), así que GCC no arrancaba en el sandbox. Ahora se lee de la cabecera ELF del binario. El 06-12-2026, en una revisión: el socket `build.sock` se creaba con los permisos de la umask y se restringía a `0600` justo después; una conexión hecha en ese instante quedaba esperando y se aceptaba luego. Ahora el socket (y el nuevo `worker-build.sock`) se crea en un directorio privado, se restringe y se mueve a su sitio.*
  - [ ] Validar entre los dos equipos: Master en uno y Worker con `--compile-units` en el otro, que tiene otra versión de GCC instalada; `fusion unit compile --check`. *07-12-2026: Master en el ASUS y Worker en el X280; la unidad (con `-g`) se compiló en el sandbox del X280 con el compilador del ASUS y el `.o` fue idéntico byte a byte (7072 bytes). Pero el X280 tiene el mismo GCC 13.3.0 que el ASUS: falta la variante con otra versión instalada.*
- [ ] **4c** Calibración, reparto con tiempo estimado de fin y ejecución duplicada; builds desde cualquier nodo con permiso.
  - [x] Algoritmo de reparto (crate `fusion-scheduler`): una cola por nodo en orden de la más larga a la más corta, elección por lo último que la unidad retrasa, exploración de nodos poco medidos, factores de velocidad y coste por unidad aprendidos de forma robusta, red medida por mínimos cuadrados, copias al final del build, reasignación y unidades rezagadas. **Segundos builds:** las unidades conocidas se colocan por adelantado y el build las adopta. *18 tests con simulaciones. Con `make -j`, el segundo build queda a menos de un 0,5 % de la cota inferior (el primero, hasta un 68 % por encima si el fichero gigante llega el último). Una calibración local 3 veces peor que la real se corrige en el primer build. Colocar y adoptar 20 000 unidades cuesta 0,2 s. Comprobado que los tests fallan si se quita cada pieza, incluida la caché de las colas.*
  - [x] Calibración con una unidad de referencia generada por Fusion; el Master guarda el tiempo de cada Worker por paquete del compilador; `fusion unit calibrate --node N`. *Probada de extremo a extremo con Master y Worker en el ASUS. Encontrado: con batería, el ASUS tarda unos 6 s en acelerar, así que una calibración puede salir hasta 3 veces lenta; el algoritmo lo corrige con los tiempos reales.*
    - [ ] Calibrar el T410 contra el ASUS con `fusion unit calibrate`. *07-12-2026, con el X280 en su lugar: el ASUS tarda 0,44 s con la unidad de referencia y el X280 1,24 s (2,8 veces más). Falta el T410.*
  - [x] Reparto en el Master y `fusion build` repartido: el equipo que compila pregunta dónde compilar cada unidad. *`fusion build` usa el Master del mismo equipo si está en marcha (`--local` para no usarlo); el Master empaqueta y calibra el compilador la primera vez, coloca cada unidad con `fusion-scheduler` y aprende de los tiempos reales. Un Worker que falla se excluye y la unidad se coloca otra vez; si falla en dos, se compila aquí. Un Worker que falla su calibración o 3 unidades seguidas queda fuera 60 s (si no, cada unidad lo intentaría con él). Sin Master, con un Master que no responde o con un compilador que no es GCC, se compila aquí. De extremo a extremo en el ASUS (Master y Worker locales, 36 unidades a la vez): unas 16-20 aquí y el resto en el Worker, objetos y `.d` idénticos a un build sin Fusion, segundo build entero desde la caché. Pasa en Alpine y Arch con el sandbox real. Las pruebas de la caché local usan ahora `--local` para no pasar nunca por un Master real del equipo.*
    - [x] Compilación por adelantado del segundo build y copias de las unidades rezagadas. *`fusion build` guarda por directorio la lista de unidades, su coste y sus ficheros (`history/` en la caché). En un build repartido, las unidades caras que hay que recompilar (al menos el doble de la mediana y 1 s) arrancan nada más empezar; cuando `make` las pide, las encuentra en la caché o espera a que terminen (un cerrojo por clave de la caché: nunca se compilan dos veces). La copia en un hueco libre al final del build ya estaba en el Master; además lo aprendido de cada nodo se guarda y sobrevive a un reinicio. Un nodo que se desconecta deja de recibir unidades y copias en el acto (antes, un bucle de copias a un nodo desconectado; test `a_worker_that_disconnects_takes_no_more_units`). Test de extremo a extremo `expensive_units_start_ahead_in_the_next_build`; comprobado que falla sin el cerrojo o si la unidad adelantada no usa los mismos argumentos.*
    - [ ] Validar entre los dos equipos: `fusion build -- make -j` de Git en el ASUS con el T410 como Worker; ver cuántas unidades van a cada uno y medir. *07-12-2026, con el X280 en lugar del T410: 14,1 s repartido frente a 11,1 s sin Fusion (12,2 s con Fusion sin repartir). El Master no mandó ninguna unidad al X280: cada una tarda 177 ms en el ASUS y el X280 es 2,8 veces más lento por hilo, con 3 huecos frente a 16. Lo que se pierde es el coste de Fusion (preprocesar y preguntar al Master). Repartir ayuda al equipo lento, no al rápido. Falta con el T410.*
  - [x] Builds desde cualquier nodo con permiso (`fusion nodes allow-build` / `deny-build`). *`fusion build` en un equipo con su Worker en marcha habla con el socket local del Worker (`worker-build.sock`, solo para su usuario), que pasa cada petición al Master por su conexión mTLS de siempre: no se abre ningún puerto. El Master identifica el nodo por su certificado y mira el permiso; sin él, todo se compila en el equipo y se dice por qué. El paquete del compilador del otro equipo se sube una vez, se comprueba y se guarda aparte (`toolchains/received/`, como mucho 8 GB); el Master nunca lo usa para sus propios builds. Cada equipo tiene su propio planificador y nunca recibe como Worker sus propias unidades. Test de extremo a extremo `another_node_launches_builds_once_allowed` (sin permiso, todo en el equipo; con permiso, repartido; tras `deny-build`, otra vez en el equipo); comprobado que falla sin la comprobación del permiso o sin excluir al propio equipo.*
    - [x] Validar desde el X280: `fusion nodes allow-build` en el ASUS y `fusion build -- make -j` de Git en el X280. *07-12-2026: 24,2 s repartido (mediana de 3 rondas, las 518 unidades en el Worker del ASUS) frente a 97,5 s sin Fusion; ver Hitos.*
  - [x] De extremo a extremo con 2 Workers locales. *`a_worker_that_dies_mid_build_does_not_break_it` (dos Workers, uno se mata a mitad) y `another_node_launches_builds_once_allowed` (un Worker lanza el build y el otro compila).*
  - [ ] Validar en los dos equipos con Git y AWS-LC, por cable y por Wi-Fi. *Primera prueba el 06-12-2026 entre el ASUS y el X280 por Wi-Fi (versión `544c5c3`; 200 ms de ping medio y un 6,7 % de pérdida):*
    - *Desde el ASUS: 15,2 s repartido frente a 14,4 s sin Fusion. El X280 solo recibió 4 unidades, y 2 las ganaron copias en el ASUS.*
    - *Desde el X280: 189,5 s repartido frente a 90,2 s sin Fusion. El ASUS no tenía Worker, así que no compiló nada: las 518 unidades se compilaron en el X280, pero cada una preguntó antes al Master por el Wi-Fi (840 ms de mediana).*
    - *No se demostró ninguna mejora. Cambios a raíz de la prueba, todos con tests:*
      - *Si nadie puede ayudar, el Master lo dice una vez y el equipo compila sin esperar turno; desde otro equipo, durante 10 s no se pregunta al Master.*
      - *Un Worker en la máquina del Master no recibe unidades de los builds del propio Master (se reconoce por el hash del `machine-id`), pero sí de los que lanzan otros equipos.*
      - *Cada Worker anuncia cuántas unidades compila a la vez dentro de su límite de CPU.*
      - *El Master ya no avisa de eventos tardíos de unidades ya resueltas.*
      - *`bench/bench.sh` acepta una ruta relativa en `FUSION` y compara cada caso con el mejor `-j` de un solo equipo.*
    - *Repetido el 07-12-2026 con un Worker en el ASUS y el Wi-Fi estabilizado: 24,2 s frente a 97,5 s (ver Hitos). Lanzado desde el ASUS y con AWS-LC también se midió el mismo día (ver más abajo y [resultados](docs/resultados-compilacion.md)); falta por cable.*
    - *Laboratorio simulado (contenedores Docker en el ASUS que imitan el reparto de procesadores del ASUS y del X280, con `netem` para cable, Wi-Fi y el Wi-Fi malo medido): con el Wi-Fi malo, la versión anterior tardaba 860 s y perdía la conexión. Cambios, todos con tests que fallan sin ellos:*
      - *Protocolo 5: unidades comprimidas contra una anterior, en los dos saltos (`units_travel_against_earlier_ones_and_build_the_same_objects`, `workers_of_protocol_4_get_units_as_before`).*
      - *Conexión mTLS aparte para las unidades del relé; ventana AIMD de unidades en vuelo y elección de la compresión según el ancho de banda medido.*
      - *Caché compartida en el Master (`units_compiled_once_come_from_the_masters_cache`).*
      - *`Capacity` y `$FUSION_JOBS` (`the_build_is_told_how_many_units_can_compile_at_once`).*
      - *Medido y descartado: comprimir los objetos contra otro anterior (0 % de ganancia).*
      - *Aciertos sin preprocesar (modo directo con `stat` y ctime): `unchanged_units_come_from_the_cache_without_preprocessing`, `a_new_header_that_shadows_the_old_one_is_seen`, `units_with_time_macros_are_always_preprocessed`, más los tests unitarios de `direct.rs`. Cada protección (contenido, directorios, macros de tiempo, ficheros recientes) se comprobó quitándola: su test falla.*
      - *El Master mide la velocidad a la que le llegan las unidades y la dice en cada respuesta; el relé compila en el equipo lo que tardaría más en llegar que en compilarse. La velocidad baja rápido (dos muestras lentas seguidas) y sube despacio, para que la primera build tras cambiar a una red peor no se quede esperando; un pico aislado no cuenta (test `the_speed_of_a_link_counts_the_units_that_share_it`, comprobado que falla si baja con una sola muestra o si no baja de golpe).*
      - *Sin compresión para un Worker en la máquina del Master.*
      - *Medido y descartado también: `--local` cuando nadie ayuda (más lento) y preguntar por la huella antes de enviar (no compensa).*
      - *Los resultados del laboratorio son simulados: falta validarlos en el ASUS y el X280.*
- [x] **4d** Compilación anticipada (`fusion watch`). *Vigila con inotify los directorios de los ficheros de las unidades del último build; un segundo después del último cambio compila en segundo plano las unidades afectadas que no están al día, las más caras primero, con `nice 19` y en los Workers si hay Master. No empieza nada mientras corre un `fusion build` (un cerrojo que el build mantiene) ni con batería (`--on-battery`). Correcto pase lo que pase: lo compilado entra en la caché con la huella de lo que de verdad compiló, así que una edición posterior solo lo hace inútil. Test de extremo a extremo `phase4d_watch`: tras cambiar una cabecera, las dos unidades que la incluyen están en la caché antes del build, y editando y compilando enseguida, varias veces, los objetos son siempre los del código actual (comparados con los de `cc`).*
  - [x] Validar en un equipo real con Git: editar una cabecera con `fusion watch` en marcha y ver que el siguiente `make` sale de la caché. *07-12-2026, en el X280 con el Master del ASUS: 3 s después de añadir una declaración a `mailmap.h`, `watch` tenía listas las 12 unidades afectadas (compiladas en el ASUS), y el siguiente `make` no compiló ninguna. Control sin `watch`, con otra declaración distinta: 12 compiladas. Cabecera restaurada y `./git --version` correcto.*
- [x] **4e** Robustez ante cortes, R3, R5, D2 y S1 (ver Fiabilidad y operación). *Tests `phase4e_disconnections` (un proxy corta la conexión en silencio: un trabajo termina durante el corte y otro después, los dos `completed` en su primer intento), `phase4e_backup` y las comprobaciones de D2 en `phase3_jobs`. En la revisión del 06-12-2026 se corrigieron cuatro fallos, cada uno con un test que falla sin la corrección:
    - **Trabajos tras reiniciar el Master:** si el Master se reiniciaba con trabajos en marcha y su Worker no volvía nunca, esos trabajos se quedaban `running` para siempre. Ahora, pasados 150 s, se dan por interrumpidos (o se reencolan según `--retries`). El fallo ya existía antes de la 4e.
    - **Salida del Worker:** los trabajos conservados durante un corte no se paraban en orden si el Worker salía mientras reconectaba (Ctrl+C) o si el Master ya no lo aceptaba.
    - **Copias diarias:** una copia hecha con el reloj adelantado bloqueaba las copias diarias hasta esa fecha.
    - **Un solo proceso por directorio:** el Master (`master.lock`) y el Worker (`worker.lock`) no dejan arrancar un segundo proceso con el mismo directorio de datos. Así `restore` ya no puede sustituir la base de datos de un Master en marcha, y un segundo Worker no borra los directorios de los trabajos del primero.
    - **Test de `fe80::`:** `phase35_link_local` elegía la dirección de un puerto de puente (la `veth` de un contenedor Docker), que no se puede alcanzar; ahora los salta.
    - **Salida del Worker cerrada:** el Worker se caía si se cerraba su salida (un `tee` que muere, una terminal cerrada). Ahora pierde esas líneas y sigue trabajando (test `a_worker_whose_output_is_closed_keeps_working`).
    - **`fusion watch` y los `#include` nuevos:** un `#include` añadido no se vigilaba hasta el siguiente build. Ahora cada unidad compilada por adelantado dice qué ficheros usa y `watch` los vigila, aunque estén en un directorio nuevo.
    - **Índices tras recargar el historial:** al recargar el historial tras un build, una compilación que ya había terminado podía entregar el índice de una unidad del historial anterior (otra unidad, o un *panic*). Ahora esos resultados se descartan.
    - **Opciones largas en las unidades:** el Worker rechaza las unidades con más de 1024 opciones o con alguna de más de 4096 bytes, pero el equipo que compila no lo comprobaba antes de enviarlas. Esas unidades iban a un Worker, se rechazaban y volvían, y el Master tomaba el rechazo por un Worker averiado y lo dejaba fuera 60 s. Ahora el equipo, el Master y el Worker comprueban lo mismo, y esas unidades se compilan en el equipo desde el principio.*
  - [x] Validar en los equipos: cortar el Wi-Fi del X280 unos segundos con un trabajo largo en marcha y a mitad de un build repartido. *07-12-2026, a mitad de un build: Wi-Fi del X280 apagado 10 s a los 10 s de un build repartido de Git. El Worker se reconectó a los 5 s, el build terminó bien (46,6 s), `./git --version` funcionó y el siguiente build volvió a repartirse entero (22,4 s). Con un trabajo largo, el mismo día: un `sleep 60` sin reintentos (`--retries 0`) en el X280 y el Wi-Fi apagado 10 s a los 7 s. El Worker dijo "Keeping 1 running job(s) for up to 120 s while reconnecting", el Master "reconnected and kept 1 job(s)" y el trabajo terminó `completed` en su primer intento (1/1), sin procesos sobrantes.*
  - [x] **La medida de la red se olvida al reconectar.** El Master guardaba la velocidad medida de las unidades de cada nodo mientras estaba en marcha, aunque el nodo se reconectara. Una medida tomada con unidades atascadas en un corte podía hacer que los builds de ese nodo se compilaran en el propio equipo durante muchos builds. Ahora se olvida al cerrarse la conexión del nodo (test `a_node_that_reconnects_measures_its_link_again`, que falla sin el cambio). *Sospechoso de los 132 s del 07-12-2026 (ver Hitos), pero no reproducido en los equipos: con el Wi-Fi apagado 10 s, la versión anterior también se recuperó enseguida. Falta reproducir un salto a otra red a mitad de un build.*
- [ ] **4f** Banco de pruebas y documento de resultados (E1). *`bench/bench.sh` (Git o AWS-LC en una versión fija: sin Fusion, caché vacía, caché llena y repartido, mediana de varias ejecuciones, con la descripción del equipo) y `FUSION_TIMINGS=1` (en qué se va el tiempo de las unidades). Primeras mediciones en [docs/resultados-compilacion.md](docs/resultados-compilacion.md): Git en el ASUS, 10,95 s sin Fusion, 12,72 s con la caché vacía (+16 %) y 3,47 s con la caché llena. Faltan los casos repartidos entre equipos.*
- [ ] **4g** Preprocesado remoto y trabajo en el tiempo libre de otros equipos. *Preprocesado remoto implementado: el equipo envía los ficheros de la unidad (comprimidos contra otra anterior) y el Worker preprocesa y compila en el sandbox. Se usa solo si el Worker usó únicamente ficheros enviados. 07-12-2026 en los equipos (Git desde el X280, Worker en el ASUS): 458 de 517 unidades preprocesadas en el Worker, objetos idénticos byte a byte a los del build sin 4g y Git funciona. Tras corregir las rutas con `./`, dar a los árboles su propia referencia de compresión (que crece con los ficheros ya enviados) y poner más unidades en marcha: **17,6 s frente a 19,6-21,9 s** sin 4g, en dos rondas (ver [resultados](docs/resultados-compilacion.md)). También en esta tanda, el modo depend: con la caché vacía, las unidades se compilan sin preprocesar antes y la lista de ficheros sale del `.d` (Git en el X280: 82 s frente a 95 s de antes; sin Fusion, 63-79 s). Trabajo en segundo plano: `fusion watch` envía las unidades como árboles; con Git en el X280 termina en 17,7 s frente a 42-44 s y el build siguiente tarda 6,6-6,9 s frente a 15,5 s. Con AWS-LC desde el X280 (240 de 305 unidades como árbol, 0 objetos distintos): `fusion watch` 21,7 s frente a 31,8 s, pero el build tras el cambio es un 10-15 % más lento con árboles (16,9-19,1 s frente a 14,6-17,2 s): las unidades son cortas y preprocesar en el Worker les añade unos 40 ms a cada una. Falta: probarla por cable y con el T410, y decidir cuándo enviar árboles (ni una regla por núcleos libres del equipo ni otra por plazas libres del Worker lo mejoraron).*
- [x] Tareas de Fiabilidad y operación de esta fase: **R3** (salidas atómicas), **R5** (no perder resultados durante cortes), **S1** (copia de seguridad del Master) y **D2** (trazabilidad de versiones). **E1** (sobrecoste de Fusion), medido en parte: ver 4f.
- [x] Definir el entorno de compilación idéntico. *Decisión: enviar el compilador del equipo que compila (con sus bibliotecas y su cargador dinámico) y ejecutarlo en un sandbox; se implementa en 4b.*
- [x] Tipo de trabajo `compile_unit`: recibe el código ya preprocesado y devuelve el objeto compilado. *Parte 4b.*
- [x] Reparto de unidades entre nodos y recogida de resultados. *Parte 4c; falta validarlo entre equipos.*
- [x] Caché de resultados para no recompilar lo que no cambió. *Parte 4a, local; compartida entre equipos en 4c/4g.*
- [x] Manejo de fallos: si un nodo cae, la unidad se reasigna. *Parte 4c, con test de extremo a extremo; falta validarlo entre equipos.*
- [ ] Benchmarks: tiempo con 1 nodo, 2 nodos y con diferentes redes (Ethernet y Wi-Fi).
- [ ] Documentar los resultados, sean buenos o malos. *Empezado en [docs/resultados-compilacion.md](docs/resultados-compilacion.md).*

**Entregable:** `fusion build <comando>` que compila de forma distribuida.

**Criterio de finalización:** el tiempo de compilación con varios nodos es menor que con uno solo en el proyecto de referencia, o se documenta con datos por qué no y qué cambiar. *Visto por primera vez el 07-12-2026 con Git lanzado desde el X280 (24,2 s frente a 97,5 s). La fase sigue abierta hasta completar las validaciones pendientes.*

**Riesgos y decisiones**
- En redes lentas, enviar datos puede costar más que compilar.
- Diferencias de arquitectura o de versión de librerías producen resultados incompatibles.
- **Punto de decisión:** si no hay mejora, replantear el enfoque antes de seguir.

---

## Fase 5: Scheduler y Resource Manager

**Objetivo:** que el Master decida automáticamente y que los usuarios fijen presupuestos.

**Estado (07-12-2026): en curso.** Diseño y plan por partes (5a–5d) en [docs/planificador.md](docs/planificador.md). 5a (elegir Worker) y 5b (prioridades y reintentos) implementadas, con pruebas automáticas y probadas en los equipos.

**Tareas**
- [ ] **5a** Elegir Worker: `fusion job submit` sin `--node`. *Implementado el 07-12-2026: cada Worker anuncia al registrarse sus tipos de trabajo (con su tiempo máximo) y su presupuesto; el Master, en su despachador, descarta los Workers que no tienen el tipo, no cumplen los requisitos o no tienen sitio en su presupuesto, elige el de más CPU libre en proporción y guarda por qué (`fusion job show`); el trabajo espera si no cabe en ninguno, y se vuelve a elegir si se reintenta. Tests con Workers simulados (`assign.rs`), con la base de datos (incluido que un trabajo no se asigne a un Worker ya lleno en la misma vuelta: falla si se quita) y de extremo a extremo con dos Workers (`phase5_assign`). En los equipos (ASUS y X280 por Wi-Fi): un tipo que solo tiene el X280 fue al X280; `echo` fue al ASUS; dos `sleep 15` sin límites corrieron a la vez, uno en cada equipo; un tercero esperó diciendo que los dos estaban llenos y corrió al quedar libre el ASUS; `--architectures aarch64` esperó diciendo que los dos son x86_64. Con el X280 en una versión anterior, un trabajo sin `--node` de un tipo que solo tiene él esperó diciendo "an older Fusion that does not list its job types (use --node)", y con `--node` se ejecutó como siempre. Falta: probarlo con el T410.*
- [ ] Cola de trabajos con prioridades y estados (ver **P1**). *5b, 07-12-2026: `--priority low|normal|high`; la cola sale por prioridad y antigüedad. Probado en el ASUS y el X280: con los dos ocupados, tres trabajos enviados en orden baja, normal y alta arrancaron alta, normal y baja. Falta: probarlo con el T410.*
- [ ] Tareas de Fiabilidad y operación de esta fase: **R1** y **R2** (política de reintentos e idempotencia), **R6** (pruebas de caos), **D3** (modo drenar), **P1** y **P2** (prioridades y expropiación) y **E2** (métricas de eficiencia).
- [ ] Filtrado de nodos por requisitos (arquitectura, RAM, tipo de trabajo, disponibilidad). *Hecho en 5a; falta validarlo con el T410.*
- [ ] Puntuación de nodos: CPU libre, RAM, latencia y velocidad de red. *CPU libre y memoria en 5a; latencia y red, cuando los trabajos transfieran datos (Fase 7).*
- [ ] Presupuesto de CPU por Worker (hilos) y de memoria (GB) configurables.
- [ ] Afinidad y prioridad de procesos (nice).
- [ ] Reintentos y reasignación automáticos. *5a reasigna al reintentar; 5b añade la política por causa (R1) y los tipos no repetibles (R2). Falta: probarlo con el T410.*
- [ ] Política cuando el usuario del Worker necesita su equipo: pausar o reducir trabajos.
- [ ] Registro de decisiones del Scheduler para poder explicar por qué se eligió un nodo. *Hecho en 5a (`Placement:` en `fusion job show`); falta validarlo con el T410.*
- [ ] Pruebas con nodos simulados para validar el algoritmo sin hardware real. *Para 5a en `fusion-master/src/assign.rs`; seguirán con cada parte.*

**Entregable:** `fusion job submit` ya no necesita indicar el nodo.

**Criterio de finalización:** con varios trabajos a la vez, el reparto respeta los presupuestos y ningún Worker supera su límite.

---

## Fase 6: Experiencia de uso

**Objetivo:** que otra persona pueda instalarlo y usarlo sin ayuda.

**Tareas**
- [ ] ~~Descubrimiento con mDNS~~ → adelantado a la Fase 3.5.
- [ ] Paquetes de instalación (`.deb`, y otros según distro) y servicio systemd para el Worker.
- [ ] Dashboard (web local o TUI): máquinas, recursos (presupuesto y uso real), trabajos en curso con su tipo, cola, historial y registros.
- [ ] Tareas de Fiabilidad y operación de esta fase: **B1** (acceso remoto por VPN), **D4** (distribución de binarios y vuelta atrás) y **S2** (copia del estado fuera del Master).
- [ ] Perfiles de funcionamiento: por ejemplo "modo juego" (Worker en pausa), "modo máximo rendimiento".
- [ ] Archivo de configuración documentado y valores por defecto razonables.
- [ ] Mensajes de error claros y guía de resolución de problemas.
- [ ] Documentación de usuario y tutorial de inicio rápido.

**Entregable:** instalación y conexión de un nodo nuevo en pocos minutos.

**Criterio de finalización:** una persona ajena al proyecto monta un entorno de dos equipos siguiendo solo la documentación.

---

## Fase 7: Nuevos tipos de trabajo

**Objetivo:** demostrar que Fusion es una plataforma, no solo un compilador distribuido.

**Tareas**
- [ ] Diseñar una interfaz clara para registrar tipos de trabajo (plugins o adaptadores).
- [ ] Renderizado por fotogramas (Blender): reparto de rangos de fotogramas y recolección.
- [ ] Procesamiento de datos y compresión por bloques.
- [ ] Storage Manager: directorios autorizados por nodo, transferencias con el protocolo de Fusion.
- [ ] Evaluar NFS o SSHFS como alternativa de compartición.
- [ ] Transferencia de datos de entrada y salida con comprobación de integridad.
- [ ] Documentar cómo crear un tipo de trabajo nuevo.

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

**Estado actual (07-12-2026, Fase 4 en curso)**
- Un trabajo fallido queda `failed`, `timed_out` u `oom_killed` con su motivo, y **no** se reintenta solo. Solo se reintenta si el Worker se desconecta a mitad y se pidió con `--retries` (0 por defecto, porque no sabemos si el trabajo es idempotente). Desde el protocolo 4 (R5), un corte de red de hasta 120 s no interrumpe los trabajos: el Worker los conserva y entrega sus resultados al reconectar.
- Todo el estado está en SQLite en el Master, con una copia diaria y antes de cada cambio del esquema (S1), pero **sin réplica**: el Master es un punto único de fallo. Si cae más de 120 s, los Workers detienen sus trabajos y se reconectan cuando vuelve.
- El despliegue es manual en cada máquina y no hay vuelta atrás. La versión del protocolo se negocia al conectar (D1), pero no hay forma de actualizar los equipos desde el Master (D4).
- No hay prioridades: los trabajos salen por orden de llegada.
- Solo hay CLI, sin dashboard.

### Resiliencia
- [ ] **R1 → Fase 5.** Política de reintentos por tipo de fallo (no arranca, código distinto de 0, timeout, límite de memoria, desconexión), con máximo configurable y espera exponencial. Se registra el motivo de cada reintento y de cada renuncia. *5b, 07-12-2026: `--retry-on disconnect,error,exit,timeout,oom,rejected` (por defecto `disconnect`) con `--retries` como máximo; espera de 1, 2, 4… s (máximo 60) tras un fallo del trabajo; cada reintento y cada renuncia en `fusion job logs`. Probado en el ASUS y el X280. Falta: el T410.*
- [ ] **R2 → Fase 5.** Cada tipo de trabajo declara en `job-types.json` si es idempotente. Un trabajo no idempotente nunca se reintenta automáticamente: queda marcado para que el usuario decida. *5b, 07-12-2026: `"idempotent": false`, anunciado por el Worker; el trabajo queda terminado y `fusion job retry` lo vuelve a encolar. Probado en el X280. Falta: el T410.*
- [x] **R3 → Fase 4.** Salidas atómicas: el trabajo escribe en un directorio temporal y su resultado solo se publica (renombrado) al completarse. Un fallo o un reintento nunca deja ni ve una salida a medias. *Cada intento empieza en un directorio de trabajo vacío, aunque el anterior dejara ficheros, y al arrancar el Worker borra los que quedaron de una ejecución que se cortó (test `every_attempt_starts_in_an_empty_directory`). Hoy un trabajo devuelve su estado y sus registros, que el Master guarda al terminar; los objetos compilados y los paquetes se escriben en un fichero temporal y se renombran. Cuando los trabajos devuelvan ficheros (Fase 7), se publicarán igual.*
- [ ] **R4 → Fase 7.** Comprobación de integridad (SHA-256) de todos los datos de entrada y salida transferidos (ya prevista en la Fase 7).
- [x] **R5 → Fase 4.** Si un trabajo termina durante un corte de red, el Worker conserva su resultado y lo entrega al reconectar, en vez de perderlo y contarlo como intento interrumpido. *Protocolo 4: el Worker conserva sus trabajos hasta 120 s, guarda los resultados de los que terminan y al reconectar dice qué conserva; el Master los retoma sin contar un intento. Con un Worker o un Master anterior, el comportamiento de antes. Test `phase4e_disconnections`.*
- [ ] **R6 → Fase 5.** Pruebas de caos automatizadas: matar el Worker y el Master, cortar la red y llenar el disco con trabajos en curso. Comprobar que no se pierde ni se corrompe nada.

### Estado del sistema y alta disponibilidad
- [x] **S1 → Fase 4.** Copia de seguridad en caliente de la base de datos del Master (API de backup de SQLite): periódica, con rotación y antes de cada migración del esquema. Comando `fusion master backup` y restauración documentada y probada. *Una copia al día (se guardan 7), otra antes de cada cambio del esquema (`PRAGMA user_version`, ahora 1) y `fusion master backup [--output]`. Cada copia se comprueba (`integrity_check`). `fusion master restore` se niega con el Master en marcha y guarda la base de datos sustituida. Test `phase4e_backup`: copia con el Master en marcha, se olvida el Worker, se restaura y vuelve. La primera vez que el Master real arranque con esta versión hará la copia `before-schema-1` y añadirá columnas y una tabla (sin tocar nada de lo que hay).*
- [ ] **S2 → Fase 6.** Copia del estado en otro equipo, cifrada. La clave privada de la CA nunca se copia en claro.
- [ ] **S3 → punto de decisión antes de la Fase 7.** Alta disponibilidad del Master: un Master en espera con réplica y conmutación manual, o elección automática de líder (tipo Raft). Debe incluir cómo proteger la clave de la CA, porque replicarla en los Workers amplía la superficie de ataque. Se documenta la decisión antes de implementar nada.

### Despliegue y versiones
- [x] **D1 → Fase 3.5.** Versionado del protocolo negociado al conectar, con compatibilidad con la versión anterior y un mensaje claro si no son compatibles.
- [x] **D2 → Fase 4.** Cada trabajo registra la versión de Fusion del Worker y la del tipo de trabajo que lo procesó, para saber qué datos se procesaron con versiones anteriores. *Campo opcional `version` en `job-types.json` y SHA-256 del programa ejecutado; los tres se guardan con el trabajo y se ven en `fusion job show`. Tests en `fusion-worker` y `phase3_jobs`.*
- [ ] **D3 → Fase 5.** Modo drenar (`fusion nodes drain <nodo>`): el nodo deja de recibir trabajos y espera a que terminen los que tiene, para poder actualizarlo sin interrumpir nada.
- [ ] **D4 → Fase 6.** Distribución de nuevas versiones a los Workers desde el Master, firmadas y verificadas, por tandas (drenar, actualizar y comprobar). Vuelta atrás a la versión anterior, que se conserva.

### Prioridades
- [ ] **P1 → Fase 5.** Niveles de prioridad en `fusion job submit --priority` y orden de la cola por prioridad y antigüedad. *Hecho en 5b (ver Fase 5); falta el T410.*
- [ ] **P2 → Fase 5.** Expropiación: si no hay recursos para un trabajo urgente, se congelan los de menor prioridad (`cgroup.freeze`, sin perder su progreso) y se reanudan después. Solo se cancelan y reencolan si son idempotentes.

### Dashboard y acceso remoto
- [ ] **B1 → Fase 6.** Acceso remoto al dashboard solo mediante VPN (WireGuard o Tailscale), con guía documentada. El dashboard escucha solo en la red local o la VPN, con autenticación. Nunca se expone directamente a internet, de acuerdo con el principio de "solo red local".

### Eficiencia
- [ ] **E1 → Fase 4.** *(En parte: `FUSION_TIMINGS=1` y `bench/bench.sh`; faltan las mediciones entre equipos.)* Medir el sobrecoste de Fusion por trabajo (latencia de despacho, CPU y memoria del Master y del Worker, coste de enviar los registros) y fijar objetivos.
- [ ] **E2 → Fase 5.** Métricas de uso real frente a presupuesto, tiempo en cola y trabajos por minuto, visibles en la CLI y después en el dashboard.

---

## Hitos

### 28-11-2026: primer trabajo remoto entre dos equipos físicos

- **Master:** ASUS TUF Gaming A16 (AMD) con Pop!_OS. **Worker:** Lenovo ThinkPad T410 (Intel) con Manjaro Linux. Conexión por Ethernet.
- Emparejamiento completado; el Master reconoce al T410 como Worker conectado.
- `fusion job submit --node <T410> echo "Hola desde Fusion"`: el Master lo encoló, el T410 lo recibió y ejecutó `/bin/echo` localmente, el trabajo terminó en `completed` con código 0 y el ASUS recuperó la salida `Hola desde Fusion`.

**Demostrado:** un equipo envía un trabajo a otro equipo físico y recupera su resultado a través de la infraestructura propia de Fusion (mTLS, canal de trabajos, cola en SQLite, registro de tipos permitidos).

**Aún no demostrado en equipos reales:** aislamiento con cgroups v2, cancelación y timeout, recuperación tras cortar la red, ejecución simultánea de varios trabajos, reparto automático (Fase 5) y más de un Worker.

### 29-11-2026: límites y recuperación validados entre dos equipos

- Mismos equipos; el T410 conectado por Wi-Fi.
- Fase 3: rechazo de tipos no registrados, cancelación sin procesos residuales, corte de red con reintento (`Attempts: 2/2`) y reinicio del Master con el trabajo reintentado.
- Fase 3b en el T410: `memory.max`, `cpu.max` y `pids.max` aplicados por trabajo; `memhog` termina `oom_killed`; un proceso escapado con `setsid` no sobrevive al trabajo; `--cpus 0.5` se queda en el 50 % con throttling real del kernel (`cpu.stat`); el kernel rechazó forks por `pids.max` (`pids.events`); los cgroups de los trabajos desaparecen al terminar.

- Test automático `phase3b_limits` superado en los dos equipos con el mismo commit (`efeabb3`), con dash (Pop!_OS) y con bash (Manjaro) como `/bin/sh`.
- Certificado del Master: una `--advertise-host` mal escrita (`192.168.1.13~`) generaba un certificado con un nombre DNS inválido; ahora se rechaza al arrancar. Con el commit `4cf9fb4`, el Master anunció `192.168.1.13` con la misma CA, el T410 se reconectó por mTLS reutilizando su identidad y ejecutó un `echo` (`Fusion Fase 3 OK`, `job completed`).

**Fase 3 funcionalmente completada.**

**Aún no demostrado en equipos reales:** repetir `phase3b_limits`/`forkbomb` con el commit actual, recuperación tras `kill -9` del Worker, salida en directo con `--follow`, requisitos de hardware, corte de cable Ethernet, ejecución simultánea, reparto automático (Fase 5) y más de un Worker.

### 30-11-2026: emparejamiento por código, revocación y cable directo

- Mismos equipos, unidos por un cable Ethernet directo sin router ni DHCP (ASUS `10.10.10.1`, T410 `10.10.10.2`, IPs fijas), commit `e952b81`.
- Master sin `--advertise-host`, con la huella de siempre; su certificado incluía la IP del cable.
- El T410 real (`e33becfe…`) reconectó con el binario nuevo con huella, sin huella y sin IP, conservando su ID. Ejecutó `echo "Fusion Ethernet OK"` por el cable.
- Tres Workers de prueba emparejados con un código de 6 dígitos (`--code`), revocados después y mostrados como `revoked`.
- Al reiniciar el Master, el Worker se reconectó solo.
- Encontrado un fallo: el código escrito en la pregunta interactiva se rechazaba (el salto de línea contaba como carácter). Corregido después.

**Aún no demostrado en equipos reales:** código escrito en la pregunta, tres códigos erróneos, caducidad del código, `master forget`, mDNS y emparejar sin escribir la IP. *(Todo ello validado el 01-12-2026.)*

### 01-12-2026: mDNS, emparejamiento sin IP y cable directo sin DHCP

- Mismos equipos, commit `e3e1d2e` en los dos.
- `cargo test -p fusion-cli --test phase35_mdns -- --ignored` superado en el ASUS. El Master real se anunció como `pop-os-177d` con los puertos 50051-50054 y el T410 lo vio con `worker discover`.
- Por Wi-Fi, un Worker nuevo (`prueba-mdns`) encontró el Master por mDNS y se emparejó escribiendo solo el código en la pregunta; al relanzarlo reutilizó su ID.
- Cable directo sin router ni DHCP, perfiles de NetworkManager en enlace local (`ipv4.method link-local`, `ipv6.method link-local`) y Wi-Fi apagado: un Worker nuevo (`prueba-cable`) encontró el Master por mDNS, se emparejó con el código y conectó a `169.254.173.132` (ruta por `enp0s25`). Ejecutó `echo "Fusion por cable directo"` y el ASUS recibió la salida.
- Al parar y arrancar el Master, el Worker se reconectó solo; tras reiniciar Manjaro, `worker join` reutilizó su ID sin pedir código.
- El T410 real (`e33becfe…`) conectó con `worker join` sin argumentos.
- Tres códigos erróneos invalidaron el código; un código con `--ttl 1m` caducó.
- Limpieza: seis Workers de prueba revocados y olvidados; `forget` rechazó al T410 real por no estar revocado. Solo quedan `d01eb058…` y `e33becfe…`.

**Aún no demostrado en equipos reales:** conexión solo por `fe80::` (había IPv4 de enlace local y se prefirió) y D1 (implementado el 03-12-2026).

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
  - `fusion job submit` pide 3600 s de tiempo máximo por defecto, y el tipo `sleep` del `job-types.json` de ejemplo del README admite 600 s: con los valores por defecto, ese `sleep` siempre se rechaza. Los tipos por defecto no tienen límite, así que no se cambió el protocolo: el rechazo dice ahora qué valor usar (`submit it with --timeout 600 or less`) y el README lo explica junto al ejemplo. Resuelto el 07-12-2026: sin `--timeout`, el Master marca el trabajo (columna `timeout_default`, campo `JobSubmit.timeout_default`) y el Worker usa el máximo del tipo si es menor; un `--timeout` explícito mayor se sigue rechazando. Probado en los equipos: `sleep` sin `--timeout` en el X280 se completa, con `--timeout 3600` se rechaza, y un Worker anterior se comporta como antes (rechaza).

**Aún no demostrado en equipos reales:** cable, T410, conexión solo por `fe80::` y el salto a otra red con el arreglo de la medida.

## Fuera del alcance (por diseño)

- Sumar RAM o VRAM de varios equipos en un único espacio.
- Mejorar los FPS de juegos usando otros ordenadores.
- Distribuir aplicaciones arbitrarias sin adaptación.
- Dependencias de nube o servidores externos.

## Seguimiento

Cada fase se gestionará como un *milestone* de GitHub y cada tarea como un *issue*. Los resultados de las mediciones (sobre todo los de la Fase 4) se publicarán en el repositorio.
