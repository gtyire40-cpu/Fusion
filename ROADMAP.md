# Fusion: Hoja de ruta

Este documento desglosa cada fase en tareas concretas. Se completa una fase antes de empezar la siguiente, y ninguna se da por terminada sin probarla en equipos reales.

**Cómo leerlo**
- `[ ]` tarea pendiente, `[x]` tarea terminada.
- **Entregable:** lo que existe al terminar la fase.
- **Criterio de finalización:** la prueba objetiva de que la fase está hecha.
- **Riesgos y decisiones:** lo que conviene resolver antes o durante la fase.

| Fase | Tema | Resultado | Estado |
| --- | --- | --- | --- |
| 1 | Red y emparejamiento seguro | Master y Worker se conectan y se autentican | Hecha |
| 2 | Hardware Discovery básico | Se conocen las capacidades de cada nodo | Hecha |
| 3 | Ejecución remota con límites | Se ejecutan, limitan y cancelan trabajos remotos | Hecha |
| 3.5 | Descubrimiento y emparejamiento sin configuración | Los nodos se encuentran solos y se emparejan con un código corto | Hecha |
| 4 | Compilación distribuida | Primer caso de uso real, medido | Hecha |
| Alfa 1 | Computación colaborativa | Fusion reparte el trabajo de aplicaciones externas (Blender, Ray y MPI) | Hecha |
| 5 | Scheduler y Resource Manager | Reparto automático y presupuestos | Hecha |
| 6 | Experiencia de uso | Paquetes, dashboard, perfiles | En curso |
| 7 | Nuevos tipos de trabajo | Renderizado, datos y almacenamiento | Pendiente |
| 8 | GPU, ARM64 y más distribuciones | Adaptadores y compatibilidad amplia | Pendiente |

Además de las fases hay un bloque transversal de **[Fiabilidad y operación](#fiabilidad-y-operación-transversal)**. Sus tareas tienen un identificador (R1, D1…) y se hacen dentro de la fase indicada. Las líneas de investigación [cálculo anticipado](#investigación-cálculo-anticipado-predictive-compute), [caché computacional](#investigación-caché-computacional-fcc), [gestor de núcleos](#investigación-gestor-de-núcleos-fcm) y [FFT](#investigación-fusion-fsr1-technology-fft) van aparte de las fases; cómo encajan, en [docs/arquitectura-computacional.md](docs/arquitectura-computacional.md).

---

## Fase 0: Preparación del repositorio

- [x] Repositorio con licencia GPL-3.0-or-later, `README.md` y `ROADMAP.md`.
- [x] Workspace de Cargo con los crates previstos.
- [x] `rustfmt`, `clippy` e integración continua (GitHub Actions: build, test y lint).
- [x] `CONTRIBUTING.md` y `SECURITY.md`.
- [x] Versión mínima de Rust y de kernel soportada.

**Criterio de finalización:** `cargo build` y `cargo test` pasan en CI.

---

## Fase 1: Red y emparejamiento seguro

**Objetivo:** que un Master y un Worker se encuentren, se autentiquen mutuamente y se hablen.

**Tareas**
- [x] Mensajes en Protocol Buffers: `NODE_REGISTER`, `NODE_STATUS`.
- [x] Servidor gRPC en el Master (Tonic) y cliente en el Worker.
- [x] Autoridad de certificados local: el Master genera su CA y los certificados de cada Worker.
- [x] mTLS: ambas partes verifican el certificado de la otra.
- [x] Emparejamiento manual: el Worker pide unirse y el usuario aprueba o rechaza en el Master.
- [x] Lista de nodos emparejados en SQLite.
- [x] Heartbeat periódico.
- [x] CLI mínima: `fusion master start`, `fusion worker join <ip>`, `fusion nodes list`.
- [x] Prueba de integración de emparejamiento, registro mTLS y heartbeat.
- [x] Conexión y corte de red probados con dos equipos reales.

**Entregable:** dos programas que se emparejan y mantienen una conexión cifrada.

**Criterio de finalización:** un Worker no emparejado es rechazado; uno emparejado aparece «en línea» y pasa a «desconectado» si se corta la red.

**Riesgos y decisiones**
- Los certificados de Worker duran 1 año y se renuevan solos, con clave nueva, cuando les quedan 4 meses (30-12-2026). Probado entre el ASUS y el X280 por Wi-Fi con un certificado a una hora de caducar: el trabajo en marcha siguió, el Worker volvió a entrar tras 5 `kill -9` alrededor de la renovación, y se entiende con la versión 0.1.8 en cualquiera de los dos lados. Límites: un corte de luz justo al guardar solo está probado con archivos preparados; quien pase apagado esos 4 meses tiene que emparejarse otra vez.

---

## Fase 2: Hardware Discovery básico

**Objetivo:** que cada Worker describa su hardware con una estructura común.

**Tareas**
- [x] Mensaje `NODE_CAPABILITIES` y estructuras comunes (CPU, RAM, red).
- [x] CPU: fabricante, modelo, arquitectura, núcleos, hilos, frecuencia, uso y carga.
- [x] RAM: total, usada, disponible y libre.
- [x] Red: interfaces, IP local, tipo de conexión, velocidad de enlace y latencia hacia el Master.
- [x] Temperaturas cuando existan, como dato opcional.
- [x] Envío periódico de `RESOURCE_UPDATE`.
- [x] Capacidades y estado guardados en el Master.
- [x] `fusion nodes show <nodo>`, legible y en JSON.
- [x] Pruebas con datos simulados.

**Entregable:** vista casi en tiempo real de las capacidades y el uso de todos los nodos.

**Criterio de finalización:** [x] CLI probada en dos equipos distintos (AMD e Intel), por cable y por Wi-Fi.

**Riesgos y decisiones**
- Muchos valores no existen en todo el hardware: todos son opcionales.
- Hay que distinguir memoria total, disponible y presupuesto permitido para Fusion.

---

## Fase 3: Ejecución remota con límites

**Objetivo:** ejecutar trabajos en un Worker de forma controlada y segura.

**Tareas**
- [x] Mensajes `JOB_SUBMIT`, `JOB_ACCEPT`, `JOB_START`, `JOB_PROGRESS`, `JOB_COMPLETE`, `JOB_FAILED` y `JOB_CANCEL`, por un canal gRPC bidireccional que abre el Worker sobre mTLS.
- [x] Modelo de trabajo: identificador, tipo, requisitos (CPU, RAM, arquitectura), argumentos y estado.
- [x] Registro de tipos de trabajo permitidos en el Worker (nada de comandos arbitrarios).
- [x] Ejecución sin privilegios (el Worker se niega a correr como root salvo `--allow-root`).
- [x] Límites con cgroups v2 por trabajo (memoria sin swap, CPU y procesos) y un presupuesto para todos los trabajos del Worker.
- [x] Salida estándar, salida de error y código de retorno enviados en directo al Master.
- [x] Cancelación del proceso y de todos sus hijos.
- [x] Tiempo máximo por trabajo.
- [x] Desconexión: el Worker se reconecta y el Master reintenta según `--retries`.
- [x] `fusion job submit`, `list`, `show`, `logs` y `cancel`.
- [x] Pruebas de integración: ejecución, rechazo, cancelación, tiempo máximo y recuperación tras reiniciar el Master.
- [x] **3b:** relanzado automático en un scope delegado de systemd, rechazo de trabajos si no se pueden aplicar límites (salvo `--allow-unlimited`) y limpieza al arrancar de los trabajos de una ejecución anterior.
- [x] Probado en equipos reales: salida en directo, tipo no registrado rechazado, cancelación sin procesos residuales, corte de red con reintento, reinicio del Master, requisitos, límite de memoria (`oom_killed`), límite de CPU, bomba de procesos y `kill -9` del Worker.
- [x] Corte de un cable Ethernet a mitad de un trabajo: 45 s sin cable entre el ASUS y el T410; el Worker se reconecta, conserva el trabajo y este acaba entero al primer intento (18-12-2026, programa sin publicar).
- [x] Trabajo que termina durante un corte de más de 120 s: el Worker guarda el resultado hasta reconectar y lo entrega; antes se perdía (`Worker reconnected without it`). Probado en el ASUS y el T410 con el Master parado 4 minutos (19-12-2026, programa sin publicar).

**Entregable:** un trabajo se envía, se ejecuta con límites, se puede cancelar y devuelve resultados.

**Criterio de finalización:** [x] un trabajo que intenta consumir toda la RAM o la CPU queda contenido, y cortar la red a mitad no deja procesos huérfanos ni trabajos «fantasma».

**Riesgos y decisiones**
- Si systemd no delega `cpu` al usuario (systemd anterior a 252), la CPU no se limita: el Worker lo avisa al arrancar y el README explica cómo activarlo.
- Si el Worker muere de golpe, sus trabajos siguen vivos hasta que vuelve a arrancar y los limpia. Instalado como servicio, systemd los elimina al morir.

---

## Fase 3.5: Descubrimiento y emparejamiento sin configuración

**Objetivo:** conectar un equipo nuevo sin escribir IPs ni huellas, y que los Workers autorizados se reconecten solos, sin que descubrir un Master conceda ningún permiso. Diseño en [docs/descubrimiento-y-emparejamiento.md](docs/descubrimiento-y-emparejamiento.md).

**Tareas**
- [x] Certificado del Master con identidad estable (`fusion-master` más las IPs locales; `--advertise-host` opcional).
- [x] `fusion master revoke <nodo>`: rechazo del nodo en todas las RPC y cancelación de sus trabajos.
- [x] `fusion master forget <nodo>`: borra un Worker ya revocado; su identidad sigue bloqueada.
- [x] Límite de peticiones de emparejamiento.
- [x] Emparejamiento por código: `fusion master pair` genera un código de 6 dígitos de un solo uso, que caduca (10 min) y admite 3 intentos; intercambio SPAKE2 que autentica la CA y la CSR.
- [x] El Worker recuerda dónde encontró a su Master y lo prueba al reconectar.
- [x] Un Worker emparejado sigue reintentando si el Master no responde al arrancar.
- [x] `fusion worker join` sin argumentos: pide el código o reconecta con la CA guardada.
- [x] Anuncio mDNS `_fusion._tcp` del Master; `--no-mdns` y `--mdns-interface`.
- [x] Descubrimiento con preferencia Ethernet > Wi-Fi e IPv4 > IPv6 global > IPv6 de enlace local, también solo por `fe80::%interfaz`.
- [x] `fusion worker discover` para diagnóstico.
- [x] **D1:** versión del protocolo negociada al conectar.
- [x] Compatibilidad con el emparejamiento antiguo (`--fingerprint`).
- [x] Pruebas automáticas y en equipos: código correcto e incorrecto, caducidad, `forget`, mDNS, cable directo sin DHCP y conexión solo por `fe80::`.
- [x] Cortafuegos documentado (UDP 5353, TCP 50052 y 50054).

**Entregable:** `fusion master pair` y `fusion worker join` bastan para unir un equipo.

**Criterio de finalización:** [x] cumplido en equipos reales:
- [x] Con dos equipos unidos por cable directo y sin DHCP, un Worker nuevo se empareja escribiendo solo el código.
- [x] Tras reiniciar cualquiera de los dos equipos, el Worker se reconecta sin intervención.
- [x] Un código erróneo tres veces queda invalidado.
- [x] Un Worker emparejado antes de esta fase sigue funcionando sin volver a emparejarse.

**Riesgos y decisiones**
- Cortafuegos y Avahi en el puerto 5353; NetworkManager con cable directo sin DHCP; varias interfaces activas.
- SPAKE2 del crate `spake2`, sin criptografía propia.

---

## Fase 4: Compilación distribuida

**Objetivo:** demostrar con un caso real que Fusion acelera una tarea. Diseño en [docs/compilacion-distribuida.md](docs/compilacion-distribuida.md) y medidas en [docs/resultados-compilacion.md](docs/resultados-compilacion.md).

**Resultado:** por cable, Git lanzado desde el T410 tarda 58,5 s repartido frente a 138,5 s sin Fusion, y AWS-LC 75,8 s frente a 118,6 s. Lanzado desde el equipo más rápido, repartir no ayuda: el Master no envía nada a los equipos lentos.

**Tareas**
- [x] Estudio de distcc, icecream y sccache.
- [x] Proyectos de referencia: Git y AWS-LC (C/C++).
- [x] **4a** `fusion cc`, caché local por contenido y `fusion build`.
- [x] **4a.2** CI en Debian, Ubuntu, Fedora, Arch, openSUSE y Alpine.
- [x] **4b** Paquete del compilador enviado a los nodos, sandbox con bubblewrap y `fusion unit compile --check`.
- [x] **4c** Calibración, reparto por tiempo estimado de fin, copias de unidades rezagadas y builds desde cualquier nodo con permiso (`fusion nodes allow-build`).
  - 01-01-2027, programado, **sin probar en hardware real** (C14): una unidad cuyo coste sale de una compilación anterior se da por rezagada con 1 s de margen en vez de 10 (3 × lo estimado + 1 s). En las trazas de C6 (2585 unidades, 5 rondas) no habría hecho ninguna copia de más. Para medirlo hacen falta tres equipos.
- [x] Verificación por muestreo: 1 de cada 32 unidades que llegan de fuera se vuelve a compilar y se compara (`FUSION_VERIFY`).
  - [x] Avisar al Master si alguna vez difiere: lo apunta en su registro y borra ese objeto de su caché compartida. Probado el 31-12-2026 compilando Git en el ASUS con el X280 como Worker averiado a propósito (cambia un byte de cada objeto): comprobándolo todo (`FUSION_VERIFY=1`), 115 objetos malos descubiertos de 115, con su aviso, y el programa sale bien.
  - [x] Apartar al equipo que devuelve un objeto malo y olvidar los demás que mandó. Hacía falta: en la misma prueba, con el muestreo normal, solo se descubrieron 3 de 76; los otros 73 entraron en el programa, que no enlazó, y el equipo siguió recibiendo unidades. Ahora, al primer objeto malo ese equipo deja de recibir unidades hasta que se le readmita, la caché del Master borra todo lo que hizo y el resumen del build pide repetirlo. Probado el 31-12-2026 con el mismo X280 averiado: apartado al primero, 19 objetos borrados de la caché, y ningún objeto malo al repetir el build ni en el siguiente. Con el X280 sano, 617 objetos comparados uno a uno (518 de Git y 99 de C++), todos iguales. Límites: el primer objeto malo se sigue descubriendo por muestreo, así que antes pueden entrar otros (unos 31 de media); con `-flto` y `-mtune=native` no se puede comparar.
  - [ ] Descubrirlo antes de darle trabajo: el objeto de la unidad de calibración de cada Worker se compara con el del Master. Probado el 31-12-2026 con el X280 averiado a propósito: apartado en la calibración, 0 unidades para él y Git (518 objetos) bien a la primera, dos builds seguidos; antes entraban hasta 73 objetos malos. Falta ver que un X280 sano no queda apartado. A la vez, el ensamblador (`as`) entra en la huella del compilador: con otra versión el mismo código da siempre otro objeto (comprobado con binutils 2.42 y 2.47), y un sistema que actualizara solo `as` habría hecho apartar a equipos sanos. Por ese cambio la caché de compilación empieza vacía una vez.
- [x] **4d** `fusion watch`: compila en segundo plano, con `nice 19`, las unidades afectadas por un cambio; se para durante un `fusion build` y con batería.
- [x] **4e** Robustez ante cortes (R3, R5, D2, S1).
  - [x] Reproducir un salto a otra red a mitad de un build: Git lanzado en el T410 por cable, el cable cae a los 19 s y el Worker sigue por Wi-Fi; el build acaba bien (488 unidades en el ASUS) y los objetos tienen el mismo código que sin Fusion (18-12-2026, programa sin publicar).
- [x] **4f** Medidas: `bench/bench.sh` y `FUSION_TIMINGS=1`.
- [x] **4g** Preprocesado remoto y trabajo en el tiempo libre de otros equipos.
- [x] Tipo de trabajo `compile_unit`, reparto, caché de resultados y reasignación si un nodo cae.
- [x] Medidas con 1 y 2 nodos, por Ethernet y por Wi-Fi, publicadas.

**Entregable:** `fusion build <comando>` compila de forma distribuida.

**Criterio de finalización:** [x] con varios nodos se compila más rápido que con uno solo, o se documenta con datos por qué no.

**Riesgos y decisiones**
- En redes lentas, enviar datos puede costar más que compilar.
- Diferencias de arquitectura o de versión de librerías producen resultados incompatibles: la clave incluye el compilador exacto.

---

## Alfa 1: Computación colaborativa

**Objetivo:** que Fusion reparta el trabajo de aplicaciones que no son suyas, sin reescribirlas: las arranca, les da sus archivos y recoge lo que producen. Diseño en [docs/colaborativo.md](docs/colaborativo.md).

**Lo que no es:** no acelera un programa cualquiera (un juego o el navegador no se pueden repartir sin cambiarlos), no es otro Ray y no mueve programas que Fusion no haya arrancado.

**Tareas**
- [x] **1a** Archivos de los trabajos, lotes y Blender.
  - [x] Almacén por contenido en el Master (SHA-256 y zstd), caché en cada Worker, transferencia reanudable, rutas seguras, límites de tamaño y limpieza.
  - [x] Lotes: un trabajo grande partido en trabajos normales, sin trozos repetidos y con reintentos.
  - [x] Adaptador Blender: `--disable-autoexec`, bubblewrap sin red, solo CPU; versión, motor y dependencias comprobados antes de asignar.
  - [x] Probado en el laboratorio de Docker (cortes, archivo corrupto, caché, rutas maliciosas) y en equipos reales (un proyecto de Blender repartido, un Worker cortado a mitad sin fotogramas perdidos ni repetidos).
- [x] **1b** Servicios (procesos que siguen encendidos, con pausa y drenado), red privada cifrada entre Workers y adaptador Ray.
- [x] **1c** Grupos (N equipos reservados a la vez, todos o ninguno) y adaptador MPI.
  - [x] Open MPI de conda: se colgaba en `MPI_Init` entre equipos con conda en carpetas distintas (`mpirun` pasaba su `OPAL_PREFIX` a todos). Arreglado el 18-12-2026 y probado entre el ASUS y el T410 con el programa sin publicar.

**Entregable:** `fusion render`, `fusion service`, `fusion ray run` y `fusion mpi run`.

**Criterio de finalización:** [x] un proyecto real de Blender se reparte entre al menos dos equipos físicos y sobrevive a la caída de uno; Ray y MPI se reparten entre dos equipos con la versión publicada.

**Riesgos y decisiones**
- Un `.blend` puede llevar scripts: el SHA-256 asegura que llegó entero, no que sea seguro. La protección es `--disable-autoexec` más el aislamiento.
- Las imágenes de procesadores distintos pueden no ser idénticas byte a byte: se comparan con tolerancia.
- `fusion mpi run` para el grupo si cae un miembro, pero no lo relanza (sin puntos de control, empezaría de cero). Relanzar es de las plantillas con `"restart"`.

---

## Fase 5: Scheduler y Resource Manager

**Objetivo:** que el Master decida automáticamente y que los usuarios fijen presupuestos. Diseño en [docs/planificador.md](docs/planificador.md).

**Tareas**
- [x] **5a** Elegir Worker: `fusion job submit` sin `--node`, filtrando por requisitos y puntuando por CPU libre, memoria y red.
- [x] **5b** Cola con prioridades y reintentos (P1, R1, R2).
- [x] **5c** Drenar, pausar y ceder la CPU al dueño (D3).
- [x] **5d** Expropiación (P2), métricas (E2) y pruebas de caos (R6).
- [x] Presupuesto de CPU, memoria y procesos por Worker, afinidad y prioridad.
- [x] Reserva de memoria para el dueño (5 % de la RAM, al menos 512 MiB).
  - [x] Contar lo que los trabajos en marcha aún pueden crecer, y comprobar también los de `--node` (en el Worker, al recibir cada trabajo; si no cabe vuelve a la espera sin gastar intento). Probado en el T410 el 19-12-2026: con el dueño ocupando 3 GiB y un trabajo de 1 GiB en marcha, uno de 512 MiB esperó 6 veces y arrancó al acabar el primero.
  - [x] Solo cuenta lo que pueden crecer los trabajos que pidieron `--memory`: en 0.1.5, uno sin `--memory` (cuyo límite es toda la memoria libre, solo como techo) bloqueaba a todos los demás del Worker. Probado el 19-12-2026 en los tres equipos: 16 trabajos de 100 ms sin `--memory` pasan de unos 8 min a 0,4–0,9 s, sin ninguna vuelta a la espera; dos de 2,5 GiB en el T410 se siguen esperando.
- [x] Registro de por qué se eligió cada nodo.
- [x] Pruebas con nodos simulados.
- [x] Presupuesto adaptativo por presión del sistema y temperatura: medido y descartado. `CPUWeight` basta.
- [x] **5e** Que Fusion nunca sea más lento que no usarlo.

**Medición final de 5e** (sin Fusion frente a Fusion, casos alternados):

| Caso | Sin Fusion | Caché vacía | Caché llena | Repartido | Objetivo |
|---|---|---|---|---|---|
| Git, ASUS | 10,46 s | 11,00 s (+5,2 %) | 2,34 s | 11,02 s (+5,4 %) | ≤ 5 %: en el límite |
| Git, T410 | 143,8 s | 154,3 s (+7,3 %) | 10,0 s | 51,5 s | ≤ 10 % |
| Git, X280 | 86,1 s | 89,3 s (+3,7 %) | 7,0 s | 53,1 s | ≤ 10 % |
| AWS-LC, X280 | 67,5 s | 70,3 s (+4,1 %) | 4,2 s | 37,2 s | ≤ 10 % |
| Render, ASUS solo | 42,3 s | 43,2 s (+2,0 a +2,4 %) | | | ≤ 5 % |
| Red mala (laboratorio) | 54,9 s | 57,7 s (+5,1 a +5,4 %) | | | ≤ 5 %: en el límite |

Lo que queda en el ASUS y con red mala (unos 0,3 s por build) es el trabajo propio de Fusion: arrancar cada `fusion cc`, preguntar y guardar en la caché. Está dentro de lo que varía una medida. Con la caché llena se compila de 4 a 16 veces más rápido, y repartido desde los ThinkPads, de 1,6 a 2,8 veces.

**Entregable:** `fusion job submit` ya no necesita indicar el nodo.

**Criterio de finalización:** [x] con varios trabajos a la vez se respetan los presupuestos, y Fusion no es más de un 5 % más lento que no usarlo (10 % en los ThinkPads con la caché vacía).

---

## Fase 6: Experiencia de uso

**Objetivo:** que otra persona pueda instalarlo y usarlo sin ayuda.

**Tareas**
- [x] **6a** Paquetes (`.deb` y `.tar.gz` con `install.sh`) y servicios de usuario de systemd (`fusion master|worker install`).
- [x] Dashboard web en el Master, panel en cada Worker y aplicación de escritorio `fusion-app` ([docs/dashboard.md](docs/dashboard.md)).
  - [x] Probarlo en el móvil: 31-12-2026, Android con Chrome, 392 px. Arreglado: bajar la página con el dedo sobre una barra cambiaba el presupuesto del equipo; botones de menos de 44 px; la tabla de red de un equipo se salía por la derecha, y a 360 px también el botón de hacer copia y el campo «Compilador» (estos tres, comprobados después en un móvil simulado). Sin probar en iPhone. Abrir el panel desde el móvil en el uso normal sigue sin existir.
  - [x] 22-12-2026: las pantallas de `fusion-app` (elegir dónde verlo y la de espera) con el estilo del panel (VT323, ventanas en relieve), vista en el ASUS.
  - [ ] Emparejar sin terminal: la pantalla de espera de `fusion-app` lista los Masters de la red (mDNS) y, con el código de `fusion master pair`, une el equipo como Worker y lo deja como servicio (`fusion worker join --code` y `fusion worker install`). Hecho en código el 22-12-2026; falta probar la ventana en un equipo limpio.
  - 30-12-2026: seguida la guía de inicio con el paquete 0.1.8 en el X280 como equipo recién instalado (otra carpeta personal y otro gestor de servicios): instalar, `fusion doctor`, buscar el Master por la red, emparejar con código, dejarlo como servicio y hacer un trabajo. Corregido lo que salió: por Wi-Fi la búsqueda a veces no encontraba a nadie, a rachas (5 de 24 en una tanda y 0 de 40 en otra), porque solo preguntaba dos veces en 3 s; ahora sigue hasta 9 s si nadie contesta (0 de 114, y en una de ellas lo encontró a los 7,9 s), y «pausado por su dueño» salía también cuando el equipo cedía solo.
- [x] Perfiles: modo juego en el menú del escritorio (pausar y reanudar el equipo) y máximo rendimiento con `fusion worker budget`.
- [x] Guía de ajustes con todas las opciones y valores por defecto ([docs/configuracion.md](docs/configuracion.md)).
- [x] `fusion doctor` y tabla de problemas frecuentes.
- [x] Guía de inicio rápido ([docs/inicio-rapido.md](docs/inicio-rapido.md)).
- [x] Inglés y español: la CLI pregunta el idioma la primera vez (`fusion language es|en`), y la documentación está en los dos.
  - [x] Traducir los textos que se guardan ya escritos (motivos de elección y de rechazo, registro de un trabajo), los errores técnicos y los de clap.
    - 23-12-2026: los errores de clap salen en español (argumento inesperado, subcomando desconocido, consejos, uso; `help_es::Spanish`, con prueba). La línea de uso de la ayuda dice `[OPCIONES]` y los fallos dicen «Causado por». Traducidos también los errores de la línea de órdenes, de la red (certificados, emparejamiento) y de la búsqueda de Masters y del hardware (`fusion-discovery`). También los motivos de elección y de espera y el registro de cada trabajo: se guardan en el idioma del Master (las comparaciones en SQL aceptan los dos idiomas; `CHOOSING` sigue en inglés y se traduce al mostrarlo). Probado con un Master en español: «esperando un Worker: no hay ninguno conectado». La ayuda también dice «[por defecto: …]» y «[valores posibles: …]» en español (en inglés sigue igual). Faltan los motivos de rechazo que manda el Worker y los errores técnicos de `fusion-master`, `fusion-worker`, `fusion-build` y `fusion-resources`.
    - 23-12-2026 (mañana): traducidos los motivos de rechazo y de cancelación (los genera el Worker en su idioma; el Master decide con indicadores, no con el texto), la validación de `job-types.json`, los límites, el emparejamiento, los mensajes de conexión y los errores técnicos de esos cuatro módulos. Siguen en inglés a propósito los textos que otro programa compara: los que el Worker reconoce del Master («too many…», «invalid node name…»), el prefijo `unknown reference unit` y lo que se lee de gcc, ldd o Blender. Quedan en inglés unos pocos motivos internos que el código devuelve como texto fijo (`local_only_reason`, el vigilante de `fusion build watch`, el árbol de archivos); los dos primeros, traducidos el 23-12-2026 junto con los avisos de `fusion build`/`fusion watch` (quién reparte la compilación, cuántas unidades a la vez) y probados a mano en español; los errores del árbol de archivos son de lectura del protocolo y siguen en inglés. Después: los motivos del reparto que muestra el panel («elegido por el Master…», «esperando a un Worker…») y dos avisos del canal de trabajos; el valor de «Reintentar si» del panel («el Worker se fue»; visto en una captura) y los estados de los trabajos en `fusion job show` («Estado: sin memoria (oom_killed)»), `job list`, las estadísticas, los lotes y los servicios (la base y los guiones siguen con los nombres en inglés). Probado con un Worker en español en el T410 el 23-12-2026 (laboratorio): arranque, límites, memoria agotada («parado por el núcleo: pasó su límite de memoria de 64.0 MiB»), cancelación y parada en español; arreglados allí «Running job…»/«Compiling unit…» y «binding the Worker's panel…», que seguían en inglés. El texto del sistema operativo («Address already in use») queda como lo da el sistema.
    - 30-12-2026: traducidos los errores del emparejamiento que aún salían en inglés (sin Master, varios Masters, sin código, código anulado) y los avisos de compilar entre equipos. Siguen en inglés, a propósito, los textos que otro programa compara y los fallos internos del protocolo.
- [ ] **6h** Que una persona ajena al proyecto siga la guía de inicio rápido.

**Entregable:** instalación y conexión de un nodo nuevo en pocos minutos.

**Criterio de finalización:** una persona ajena al proyecto monta un entorno de dos equipos siguiendo solo la documentación.

---

## Fase 7: Nuevos tipos de trabajo

**Objetivo:** demostrar que Fusion es una plataforma, no solo un compilador distribuido.

**Tareas**
- [ ] Interfaz clara para registrar tipos de trabajo (plugins o adaptadores).
  - 31-12-2026, programado, **sin probar en hardware real**: el panel de cada Worker lista sus tipos de trabajo con «listo» o «NO FUNCIONA» y por qué, y su dueño autoriza o quita allí las fichas de `types.d`, sin terminal en ese equipo. Enseña la orden entera y la huella antes de instalar, igual que `fusion worker types add`, y rechaza intérpretes y rutas que no sean de un programa de ese equipo. El panel no sube archivos. Comprobado en pruebas: la ficha sin autorizar sale en la lista, solo se autoriza una que esté en esa carpeta y las dos negativas (intérprete y ruta relativa) se distinguen de «petición no válida». Falta: autorizar una de verdad en un equipo con bubblewrap y que el Worker la ofrezca tras reiniciarlo.
  - 24-12-2026, especificación escrita, **sin implementar**: fichas de datos para añadir tipos sin tocar el núcleo. Revisada y aceptada, y el orden con S3 también (sección 10 de su diseño): primero, el aislamiento efectivo; después, los arreglos previos del Master. Caja activada por defecto: sin aislamiento efectivo, el trabajo se rechaza. `fusion render` no cambia. El Storage Manager y NFS/SSHFS quedan para otro diseño.
  - 24-12-2026, paso 7.0 programado, **sale en la 0.1.7, sin cerrar** (falta el resto del paso): el Worker comprueba que la caja aísla de verdad, al arrancar y antes de cada trabajo. Probado en el X280, el T410 y un IdeaPad con Parrot 7.3, y en parte en el ASUS; resultados y límites en la sección 7 de la especificación. El resto de 7.0, programado el 24-12-2026, sale en la 0.1.8: el Worker pasa a propósito sus límites de memoria, CPU y procesos al arrancar, al volver de una suspensión, si cambia bubblewrap y cada día; solo cuentan los que el núcleo frena. Un trabajo que pide un límite que un equipo no aplica va a otro, también con `--allow-unlimited`. Los tipos sin `"sandbox"` siguen funcionando, con aviso. Probado en el X280, el T410 y el IdeaPad: los tres aplican los tres límites, la prueba avisa cuando se le quitan, y con trabajos reales 64 MB, 6 procesos y 0,25 CPU se cumplen (0,81-0,93 s de CPU en 4 s). Sin comprobar: la repetición tras una suspensión real y la diaria.
  - 24-12-2026, paso 7a programado, **sale en la 0.1.8; probado en el T410 y el IdeaPad** (zstd con 48 MB, un vídeo en 8 trozos entre los dos, imágenes, valores malos rechazados y fichas estropeadas que solo apagan su tipo): un Worker lee fichas de `types.d/`, su dueño las autoriza con `fusion worker types add`, y se ejecutan siempre en la caja. Se comprueban los valores de cada trabajo, cuántos archivos deja y los límites que la ficha exige. Sin fichas, el Worker se comporta como antes. El formato es experimental (decidido el 25-12-2026) y lo cuenta la guía.
  - 24-12-2026, paso 7b programado, **sale en la 0.1.8; probado en el T410 y el IdeaPad**: el Master conoce la huella de la ficha de cada equipo, y un lote usa una sola. Si la ficha cambia en un equipo a mitad de un lote, ese lote lo acaban los demás. Un render mezclado, un equipo con el adaptador de Blender y otro con la ficha, salió entero. Los trabajos sueltos no se atan a una ficha.
  - 31-12-2026, programado, **sin probar en hardware real**: si al empezar un lote hay tantos Workers con una ficha como con otra del mismo nombre, el Master espera unos segundos (3) por si llegan más antes de elegir; mientras, el lote dice por qué espera. Hacía falta: en una prueba con tres Workers, uno de ellos con otra ficha, el lote se ató a la suya 9 veces de 23 porque al empezar solo estaban dos (1 contra 1) y el empate siempre caía del mismo lado. Comprobado en pruebas; falta repetirlo con tres Workers de verdad.
  - 24-12-2026, paso 7c programado, **sale en la 0.1.8; probado en el T410 y el IdeaPad** (25-12-2026): el Master parte un trabajo como dice su ficha (por archivos, por bloques o por rango), manda a cada trozo solo sus archivos y une los resultados. Los nombres de archivo admiten espacios por dentro, paréntesis, `&` y `+` («mi vídeo (1).mp4»); la coma y el apóstrofo no, porque los filtros de ffmpeg los leen. De paso, un trabajo cuyo Worker se va, o deja de admitir trabajos, justo antes de recibirlo ya no se queda esperándolo: se elige otro.
  - 25-12-2026, paso 7d programado, **sale en la 0.1.8; probado en el T410 y el IdeaPad** (21 de 21): `fusion type import`, `list`, `run` y `collect`. 1 GiB partido en 64 bloques para zstd, con el Worker del T410 matado a mitad, vuelve unido e idéntico en 50 s; repetido matando el del IdeaPad, por Wi-Fi, 43 s. En 14 cortes seguidos (25-12-2026) el archivo salió siempre idéntico y solo se repitió lo que el equipo muerto tenía a medias; si acababa de terminar su trozo, no se repite nada. Una carpeta de 8 vídeos con espacios y acentos en el nombre sale entera, hecha entre los dos. Ctrl+C deja de esperar sin parar el lote. La guía ya cuenta el formato, marcado «en pruebas». Las 15 pruebas de fichas, trozos y aislamiento pasan en los dos equipos con la caja obligatoria. Archivos grandes (25-12-2026, laboratorio, Workers sin límites): uno de 1,25 GiB que no se comprime, en una sola pieza, va y vuelve idéntico en los dos equipos; 3 GiB partidos en 192 bloques salen idénticos en 141 s, sin repetir ninguno (165 el T410 y 27 el IdeaPad, con mala señal Wi-Fi); uno de más de 2 GiB en una pieza se niega antes de encolarlo. Con el código de `ec316ac`, en los dos equipos: 20 de 20 pruebas de caja, fichas, lotes, límites de CPU, memoria y procesos, y mDNS (Master y Worker en el mismo equipo); y un render lanzado desde el panel sale entero, con Blender sin red y con los archivos aparte. Sin probar: fichas en el X280.
    - Con `"cacheable": true`, los trozos ya hechos se reutilizan (FCC): una carpeta de 4 vídeos, 7,3 s las dos primeras veces y 0,2 s la tercera en el T410; con un vídeo más, solo se calcula ese (2,5 s). En el IdeaPad, de 15,1 s a 0,2 s. Siempre los mismos bytes (25-12-2026, laboratorio, sin código nuevo).
- [ ] Procesamiento de datos y compresión por bloques. La compresión por bloques funciona con una ficha de zstd (paso 7d); el 25-12-2026, 40 CSV de ventas (146 MB) resumidos con `gawk` entre el T410 y el IdeaPad salieron exactos, también con el IdeaPad matado a mitad (7,8 s entre los dos). Una ficha ya no admite `awk`, igual que `python` y `sh` (decidido el 25-12-2026): un caso así irá con un tipo de trabajo que el dueño autorice expresamente en `job-types.json`.
- [ ] Storage Manager: directorios autorizados por nodo y transferencias con el protocolo de Fusion.
- [ ] Evaluar NFS o SSHFS como alternativa.
- [x] Guía para crear un tipo de trabajo ([docs/tipos-de-trabajo.md](docs/tipos-de-trabajo.md)).
- [ ] **Arreglos previos del Master (S3-0).** Programados el 24-12-2026, salen en la 0.1.8. Revisados en tres vueltas (16 fallos encontrados y corregidos). **Probados en el X280, el T410 y el IdeaPad** (23 de 23): muerte del Master y de los Workers, parada a mitad, restauración y mezcla con la 0.1.7. En el T410 también con la señal de parada a los trabajos. Falta la suspensión real (cerrar la tapa del X280):
  - [x] Los archivos recibidos y su nombre se fuerzan a disco antes de confirmarlos (unos 0,8 ms por archivo de 64 KiB en el ASUS).
  - [x] El tiempo suspendido cuenta en los 120 s que un Worker sigue sin Master, con al menos 30 s para reconectar. Si el Master y el Worker duermen en el mismo equipo, los trabajos siguen.
  - [x] Número propio en cada envío de un trabajo (protocolo 9, esquema 9): lo que quede de un envío anterior no cuenta para el nuevo.
  - [x] «Guardado»: el Worker conserva en disco el final de cada trabajo hasta que el Master confirma que lo ha apuntado (un día como mucho), con todo lo que escribió. Si escribió más de 1 MiB por canal no se guarda: tras morir el Worker el trabajo se repite, como antes. La primera versión lo daba por completado con media salida; la descubrió la prueba de caos y se corrigió ese mismo día.
  - [x] Tras `fusion master restore`, los trabajos en cola que no se pueden repetir no se envían solos: quedan interrumpidos hasta `fusion job retry`.
  - [x] Paso del esquema 8 al 9 probado el 24-12-2026 con una copia de la base real del ASUS (316 trabajos): 0,06 s, ninguna fila perdida ni cambiada, la 0.1.7 se niega a abrirla sin tocarla, y con `fusion master restore` de la copia automática se vuelve a la 0.1.7 con todo. El 25-12-2026, 80 cortes del Master (`kill -9`) a mitad del paso: siempre queda entera en el 8 o en el 9, y el siguiente arranque termina. Corregido en `fusion master restore`: deshacer una restauración perdía lo que solo estaba en el `-wal`, y una cortada a medias dejaba arrancar con la base vacía. Sin probar: un corte de luz de verdad.
- [ ] **Hora programada** (`--at`, en trabajos, lotes y `fusion render`). Programada el 24-12-2026, sale en la 0.1.8. **Probada en el X280, el T410 y el IdeaPad:** nadie empezó antes, todos lo hicieron entre 0,03 y 0,11 s después de la hora, y con el Master apagado a esa hora empezaron 1,2 s después de volver. La prueba descubrió un fallo ya corregido: un trabajo programado con `--node` reservaba todo ese Worker mientras esperaba. Un render real de Blender programado empezó 1,6 y 2,6 s después de la hora en el T410 y el IdeaPad, y salió entero. Falta un portátil dormido a la hora.
- [ ] **Cadenas** (`--after`). Diseño con las decisiones principales aprobadas el 24-12-2026, **sin implementar** y sin sitio todavía en el orden.
- [ ] **Integridad de los lotes y rendimiento de la cola.** **La cola, programada el 24-12-2026, sale en la 0.1.8: con 2000 archivos esperando, un trabajo pequeño empieza a los 0,04 s (antes, 48 s en la misma medida) y el Master baja del 100 al 23 % de una CPU; medido en el ASUS. Con el T410 y el IdeaPad de Workers y 30 000 trabajos de historial empieza también a los 0,05 s, con el Master al 13 %. La integridad, programada el 24-12-2026 y probada en el ASUS, el X280, el T410 y el IdeaPad; revisada, sale en la 0.1.7**. La integridad tiene prioridad. Los dos fallos se reprodujeron en el ASUS el 24-12-2026, antes del arreglo, con `bench/master_queue.py`: tras olvidar un Worker, un lote con 4 de 8 resultados se entrega como completo; con 2000 archivos esperando, un trabajo pequeño tarda 25,6 s en empezar en vez de 0,04 s.
- [x] **Sección «Aplicaciones» del panel** (Biblioteca y Detectadas), solo lectura y solo con lo que cada dueño ofrece. Diseño aprobado el 24-12-2026, **programada ese día; revisada, sale en la 0.1.7**. Probada con el X280, el T410 y el IdeaPad.
- [x] Animación corta al abrir Fusion (1,2 s, en el panel del Master y en el del Worker): sin estorbar a los clics y desactivada si el sistema pide menos movimiento. Del 24-12-2026; sale en la 0.1.7. Desde la 0.1.8 sale también al cambiar entre Administración y Worker, pero no al recargar.
- [x] Panel con más movimiento, 24-12-2026, sale en la 0.1.8. Sale de los datos: latido de cada equipo hacia el Master, pulsos por los enlaces con trabajo, cifras y barras que se mueven a su valor, sucesos que se escriben, equipos que se encienden o se apagan, y el pingüino, que salta cuando un trabajo termina bien. Con «menos movimiento» en el sistema solo cambia la luz. Probado en Chromium y Firefox; en Chromium gasta un 3,4 % de un núcleo en reposo y un 6 % con trabajo (1 % sin movimiento), y nada con la pestaña oculta. Sin comprobar en la ventana de `fusion-app`.
- [x] Arreglado el 24-12-2026, sale en la 0.1.8: con una ventana del panel plegada, cada refresco subía la página un poco si estabas abajo del todo. Reproducido en Firefox (hasta 51 píxeles con una sola ventana plegada); 36 combinaciones de ventanas plegadas sin saltos en Firefox y Chromium. Sin comprobar en la ventana de `fusion-app`.
- [x] Arreglado el 24-12-2026, sale en la 0.1.8: una escritura en espera en la base de datos paraba toda la red del Master (con un bloqueo de 35 s, el panel tardaba 34 s y los Workers perdían la conexión). Ahora el panel responde en 1 ms y nadie se desconecta. Y `fusion job submit --file` ya no bloquea la base mientras copia archivos grandes. Reproducido y comprobado en el ASUS.
- [ ] **Aplicaciones, segunda versión.** La de la 0.1.7 se queda corta (24-12-2026). Hace falta una Biblioteca que sea el registro de lo comprobado, y una Detectadas que encuentre las aplicaciones instaladas, las pruebe al marcar una casilla y las ayude. Diseño **aprobado el 24-12-2026**. Programado ese día, sale en la 0.1.8: la Biblioteca se apunta sola lo que termina bien o mal en cada equipo, y Detectadas lee el menú de cada equipo si su dueño lo comparte (apagado al principio). El dueño puede marcar aplicaciones que hacen sitio: abiertas, su equipo no recibe trabajos nuevos. Probado en el X280 (155 aplicaciones), el T410 (88) y el IdeaPad (138, con su Firefox de verdad): pasa a ocupado en menos de 1 s, vuelve unos 20 s después de cerrarla y el Worker gasta entre un 0,15 y un 0,25 % de una CPU. La prueba al marcar la casilla, programada el 24-12-2026 para **Blender**: una muestra que viene con Fusion se dibuja en cada equipo, el cubo se enciende con cada paso terminado y se comparan los fotogramas. No byte a byte: cada procesador redondea a su manera (medido entre el ASUS, el T410 y el IdeaPad: como mucho 6 de 255 de diferencia, en el 0,3 % de los píxeles); no pasa si más de 1 de cada 1000 píxeles se aleja más de 16. Probada en el T410 y el IdeaPad con Chromium y Firefox, también cancelada y con un Blender que falla a propósito. Las que solo hacen sitio también se prueban: la abre y la cierra su dueño, y la ventana enseña cuándo ese equipo deja de recibir trabajos y cuándo vuelve (en el T410, 3 s y unos 20 s). Desde la Biblioteca, «Usar» reparte una animación de Blender sin terminal: se elige el proyecto, los fotogramas y la carpeta, la ventana cuenta cada fotograma según se guarda y enseña el último de cada equipo; se puede cerrar y volver a ver, o cancelar (25-12-2026, probado con 24 fotogramas entre el T410 y el IdeaPad, en Chromium, Firefox y tamaño de móvil). Si el Master se reinicia a mitad, el render sigue, pero hay que recogerlo con `fusion batch fetch`. La prueba de compilar (VS Code), programada el 25-12-2026: un archivo C que viene con Fusion se compila en cada equipo que compila para el Master, con el gcc de este, y se comparan los objetos byte a byte (idénticos entre el T410 y el IdeaPad; 9 s la primera vez, 0,4 s después; Chromium, Firefox y móvil). Lanzar fichas desde el panel (Aplicaciones → Fichas), que es como entran los conversores, programado el 25-12-2026 y probado con el T410 y el IdeaPad: 8 vídeos repartidos entre los dos, 128 MiB en bloques idénticos, cancelado, y la ventana cerrada y vuelta a abrir (Chromium, Firefox y móvil). Una a la vez y sin selector de archivos. El render y las fichas lanzados desde el panel comprueban antes de empezar que se puede guardar el resultado, aguantan 5 minutos sin poder leer la cola y, si algo falla, dan la orden exacta para recuperar el trabajo (el render, con Blender 4.5.17 real pero solo en el ASUS y sin caja; las fichas, en el T410 y el IdeaPad).
  - 25-12-2026, sale en la 0.1.8: la lista se saltaba las aplicaciones cuyo archivo lleva espacios o apóstrofos (en el ASUS, 18 juegos de Steam), y un juego de Steam marcado para hacer sitio no se reconocía abierto. Ahora salen, y el juego se reconoce por el proceso con el que Steam lo arranca (`reaper SteamLaunch AppId=<n>`, visto en los registros de Steam del ASUS). Probado en el ASUS con un juego de verdad (War of Dots): al abrirlo desde Steam, el equipo sale ocupado, y al cerrarlo vuelve a quedar libre. La prueba guiada del panel del Master, hecha a mano con ese juego, acaba bien y lo deja en la Biblioteca. Los juegos de Lutris siguen sin reconocerse.
  - 25-12-2026, sale en la 0.1.8: el panel del Worker tiene sus propios ajustes de idioma, reloj y cada cuánto se actualiza. Antes intentaba usar los del Master, pero el navegador guarda los de cada dirección por separado y no le llegaban. Probado en Chromium, Firefox y tamaño de móvil.
  - 25-12-2026, sale en la 0.1.8, pendiente de revisión: **Biblioteca en dos bloques**, lo comprobado por Fusion y lo comprobado en los equipos propios. Las fichas salen del menú y solo aparecen si hay alguna. Probada en Chromium, Firefox y tamaño de móvil.
  - 25-12-2026, sale en la 0.1.8, pendiente de revisión: **ayudar con una casilla**. El dueño de cada equipo marca «Ayudar con Blender» o «Ayudar a compilar» en su panel, sin escribir `job-types.json`. Probado en el T410 y el IdeaPad.
  - 25-12-2026, sale en la 0.1.8, pendiente de revisión: **acelerar con una casilla** en el equipo del Master, para Blender (un botón en su menú Render) y los terminales de VS Code. Al desmarcarla, los ajustes quedan byte a byte como estaban. Probado en el ASUS con el T410, con una carpeta personal de prueba. Velocidad con 160 archivos: 26,2/25,7 s sin Fusion y 26,2–26,7 s con el T410 (**no se gana**: el ASUS es mucho más rápido), 35,7 s la primera vez, y unos 7 s al recompilar lo ya compilado. Sin probar: hacer clic en el botón dentro de la ventana de Blender y los dos portátiles en el mismo render lanzado desde él.
  - 25-12-2026, sale en la 0.1.8, pendiente de revisión: **diagnóstico al probar una aplicación**. El Worker la observa desde fuera y dice qué harían FCM, FCC y Predictive Compute, sin acelerar nada. En el T410 y el IdeaPad los núcleos medidos coinciden con los reales (2,365 frente a 2,30 compilando; 3,762 frente a 3,76 con Blender; 0,971 frente a 0,97 con un ajedrez), y mirar cuesta entre un 0,6 y un 0,8 % de un núcleo. Sin probar: un juego de Steam de verdad, el X280 y el propio ASUS.
  - 25-12-2026, sale en la 0.1.8, pendiente de revisión: **elegir a mano** qué tecnología probar tras el diagnóstico. Experimental y apagado de fábrica.
    - Preferencia (FCM), con otro programa ocupando todos los núcleos: en el T410 la aplicación pasa de 2,0 a 3,3–3,4 núcleos y deja de esperar turno el 54–76 % del tiempo para esperar un 14–15 %; en el IdeaPad, de 1,9–2,0 a 3,4 núcleos y del 52–57 % al 14–16 %. Al cerrarla, desmarcarla o parar el Worker vuelve a lo normal. Es el caso más favorable; sin nadie compitiendo no se espera ganar nada, y no se ha medido con un juego ni si se nota al usarla.
    - Compilar por adelantado (Predictive Compute) en los terminales de VS Code, en el ASUS: de 5,0 s a 0,04 s con un archivo largo y 7 s de margen, con objetos idénticos a los de `gcc`. Sin medir en un proyecto real ni en una sesión real de VS Code.
    - Fusion no puede ver desde fuera si una aplicación va mal: compara antes y después y aconseja apagarlo, pero no lo apaga solo.
  - 25-12-2026, sale en la 0.1.8, pendiente de revisión: **Aplicaciones, tercera versión**. Salen todas las aplicaciones con entrada de menú, los juegos de Steam y Lutris y los programas de terminal (93 en el T410, 748 en el IdeaPad). Dice qué equipos ayudan y cuáles podrían; «Probar» la abre Fusion si su dueño lo permite; y «Elegir» deja marcar cualquier tecnología, con «Recomendado» o «No recomendado» y el motivo. Detalles y medidas en [docs/dashboard.md](docs/dashboard.md), sección 4.10.
    - **Juegos, en su propio equipo.** «Ir por delante y a toda velocidad»: en el IdeaPad en modo ahorro, SuperTuxKart pasa de 64–65 a 168–169 FPS y Xonotic de 170 a 410; en equilibrado, de 148 a 166–168 y de 384 a 410. Con otro programa en todos los núcleos, en el T410 SuperTuxKart pasa de 25 a 33 FPS y de 187 tirones a 13; en el IdeaPad se nota poco o nada. Con la gráfica al límite no cambia nada.
    - **Probado con un juego de Steam de verdad** (War of Dots) en el T410: sale en la lista, Fusion lo abre, lo observa, lo pasa a su propio grupo con sus 16 procesos y le da prioridad. El juego en sí no llega a dibujar en ese portátil: ya fallaba en noviembre, su gráfica no admite una textura tan grande.
    - **Cargar por adelantado** no acortó la apertura de ese juego en un SSD, y Fusion dice «No recomendado» cuando el equipo espera al disco menos de 2 s. Guardar los gráficos preparados está comprobado (se pone y se quita). En el IdeaPad, tener esa caché o no tenerla no cambia los FPS (SuperTuxKart, 164–168; Xonotic, 409–412): solo puede ayudar cuando está casi llena, y eso no se ha medido.
    - **Lutris** 0.5.14 (la del ASUS) en el IdeaPad, con SuperTuxKart: Fusion lo abre, lo reconoce, le da prioridad y velocidad, y al cerrarlo todo vuelve. En el ASUS solo se ha comprobado la lista: 20 juegos de Steam y 14 de Lutris.
    - **Repaso de fallos, 25-12-2026.** Arreglado, entre otros: el final de una observación anterior ya no cuenta como resultado de otra aplicación; una prueba que falla no abre la aplicación más tarde; los consejos no se contradicen por medir con la ayuda ya encendida; un equipo en pausa u ocupado no figura como ayuda lista; Predictive Compute no apunta archivos del sistema cuya memoria no puede ver; el Worker y sus trabajos no entran en el grupo de la aplicación desde la que se abrió; y la velocidad del equipo no se cambia sin quien la devuelva. Límite: un programa que Fusion pasó a un grupo propio sigue en él, con el reparto normal, hasta que se cierra.
    - Xonotic colgó el controlador gráfico libre (nouveau) del T410 en una medida con todos los núcleos ocupados: error del núcleo de Linux en `nouveau_fence_sync`, hubo que reiniciar.
    - **Sin probar:** acelerar un juego en el propio ASUS (NVIDIA y su `system76-power`), un juego de Windows abierto con Lutris y un disco duro mecánico.
- [x] Arreglado el 25-12-2026, sale en la 0.1.8: un clic en el panel se perdía si la página se refrescaba justo mientras se pulsaba (reproducido en Chromium y Firefox). Ahora no se redibuja nada mientras se mantiene pulsado un botón, en el panel del Master y en el del Worker.
- [x] Repaso del panel página a página, 25-12-2026, sale en la 0.1.8 (19 páginas; Chromium y Firefox; de 390 a 2200 px; español e inglés). Arreglado: en el móvil, «Quién corrió qué» no llegaba a «ahora»; la Biblioteca vacía no decía adónde ir; los tamaños del panel del Worker salían con punto en español.
- [x] Arreglado el 25-12-2026, sale en la 0.1.8: con `--node` y `--memory`, un trozo que no cabía esperaba hasta 60 s aunque el sitio quedase libre al momento (también en la 0.1.7). Ahora se despierta al terminar otro trabajo en ese equipo: los 40 CSV pasan de 36 a 14 s en el T410 y de 129 a 28 s en el IdeaPad. `fusion job show` cuenta aún esas vueltas como intentos.
- [x] Arreglado el 25-12-2026, sale en la 0.1.8: al parar el Master con mucha carga podía salir un error interno en su registro (11 de 60 paradas; ahora, ninguna de 60). No perdía datos. Si otro programa tenía bloqueada la base de datos, el Master no llegaba a cerrarse (más de 240 s, también en la 0.1.7); ahora se cierra a los 20 s y los trabajos siguen al volver (200 de 200, sin repetir ninguno). Y al cancelar un lote o un trabajo, uno que volvía a la cola en ese instante podía escaparse; corregido sin prueba propia, porque la coincidencia es muy difícil de provocar.
- [x] Ventana «Trabajo ya hecho» en Builds y caché, 24-12-2026, sale en la 0.1.8: resultados reutilizados (FCC) y cálculos adelantados (Predictive Compute), que el panel no enseñaba. Probada con datos de ejemplo en Chromium y Firefox, y con trabajos reales en el T410: tras tres resultados confirmados, cuatro peticiones repetidas se entregaron en 0,2 s en vez de 8, y el panel lo contó bien. Sin comprobar con una base grande.

**Entregable:** al menos dos tipos de trabajo además de la compilación.

**Criterio de finalización:** un render se reparte entre dos nodos y el resultado coincide con el de un solo nodo.

---

## Fase 8: GPU, ARM64 y más distribuciones

**Objetivo:** ampliar la compatibilidad de hardware y plataformas.

**Tareas**
- [ ] Detección de GPU: fabricante, modelo, VRAM, controlador, uso y temperatura; integrada o dedicada; varias por nodo.
  - 01-01-2027, programado, **solo mirar** (C12, paso 1): cada Worker dice su nivel de instrucciones x86-64 y sus gráficas (fabricante y modelo por `pci.ids`, controlador y, en las AMD, memoria), y la ficha del equipo y `fusion nodes show` lo enseñan con «Fusion aún no la usa». Se leen solo archivos que guarda el kernel, una vez al arrancar. Probado en el ASUS: `x86-64-v4`, la Radeon 780M y la RTX 5050, con la NVIDIA dormida antes y después. Falta: uso y temperatura, la memoria de las NVIDIA, y verlo en el panel con un Worker de verdad.
- [ ] Adaptadores NVIDIA (NVML/CUDA), AMD (ROCm) e Intel (oneAPI).
- [ ] Capacidades declaradas por el nodo y requisitos declarados por el trabajo.
- [ ] Rechazo claro de trabajos con GPU en nodos incompatibles.
- [ ] Pruebas en Fedora, Debian, Arch y ARM64.
  - 30-12-2026: el código entero compila para ARM64 sin avisos y las pruebas de GitHub corren también en procesadores ARM64 (Debian con glibc y Alpine con musl); pasaron las dos ese día. Corregida la lectura de lo que ya está en memoria en equipos con páginas de más de 4 KiB. Falta la prueba en un equipo ARM físico.
- [x] Matriz de compatibilidad publicada.
  - 01-01-2027: en los requisitos del README (es/en): lo que prueba el CI en cada cambio (6 distribuciones en x86_64 y 2 en ARM64, glibc y musl), los equipos reales y para qué sirve cada paquete.

**Entregable:** trabajos con GPU en nodos compatibles y matriz de plataformas soportadas.

**Criterio de finalización:** un trabajo de render con GPU se ejecuta en un nodo compatible y se rechaza con un mensaje claro en uno que no lo es.

**Riesgos y decisiones**
- Es la fase que más hardware distinto necesita para probarse.
- Detectar una GPU no implica poder usarla: cada adaptador necesita trabajos preparados.

---

## Investigación: cálculo anticipado (Predictive Compute)

Calcular por adelantado, con la CPU que nadie usa, lo que probablemente se va a pedir, y entregarlo solo si es exactamente el mismo cálculo. Diseño en [docs/computo-predictivo.md](docs/computo-predictivo.md).

- [x] **Fase 0: medir los equipos y la red** (sin tocar el código).
  - 20-12-2026: cerrada. Las cuatro condiciones de la fase 1 se cumplen, con el vigilante que congela lo especulativo. La búsqueda bibliográfica muestra que congelar (Condor, BOINC), la interferencia por caché y SMT (Heracles, PerfIso, Holmes), la caché de resultados (Nectar) y calcular por adelantado ya existen; no se presentan como nuevos. Detalle en [docs/computo-predictivo.md](docs/computo-predictivo.md#fase-0-búsqueda-bibliográfica-20-12-2026).
  - [x] ASUS: un ámbito systemd en la raíz del gestor de usuario con `CPUWeight=idle` cede toda la CPU al dueño y se promueve con el mismo PID. RAPL legible.
  - [x] X280: requisitos (systemd 252, Linux 5.15, controlador `cpu` delegado, RAPL) y la misma medida de CPU ociosa.
    - 20-12-2026: systemd 255, Linux 7.0 y `cpu` delegado. El ámbito idle se lleva del 0,3 al 1,0 % frente a las tres ramas del dueño, y mantiene el PID al promoverse (ASUS repetido: 0,4–0,9 %). RAPL legible sin root con una regla udev que lo abre solo al grupo `rapl` (`target/rm/pc0/99-fusion-rapl.rules`); en el ASUS lo lee cualquier usuario.
  - [x] Elegir un tipo de trabajo con beneficio esperado positivo (E0) y comparar su entorno en los dos equipos.
    - 20-12-2026: xz en trozos da los mismos bytes en los dos equipos; s ≈ 1,4, y compensa con 1,2–1,4 s de antelación si el X280 ya tiene el archivo (8 s si no). Beneficio positivo solo si E2 se cumple; falta repetir la energía del ASUS en reposo.
    - 20-12-2026, el ASUS en reposo (navegador cerrado): 0,46 s y unos 4,3 J por trozo (s ≈ 2,2). Con E2 cumplido, el beneficio esperado es positivo. Ojo para E5: el X280 gasta unos 8,5 J por trozo, el doble.
    - [x] Piloto de E2: que el ruido permita hacer E2 con 60 pares o menos.
    - 20-12-2026, con el vigilante que congela, 60 pares en el X280: media 0,4 %, límite superior 1,3 % (frente al 3 %). Lo especulativo tiene que ir siempre bajo el vigilante.
    - 20-12-2026, en el X280 (repetido tras corregir un error del guion): sin más, lo especulativo frena al dueño un 1,5–3,6 % de media, y un 27 % desde el hilo hermano del núcleo (SMT; la marca de núcleo `PR_SCHED_CORE` lo deja en 0). En Cinnamon, el escritorio vive fuera del gestor de usuario y el ámbito idle no lo protege. Con un vigilante que congela lo especulativo cuando se usa la CPU: 0,0 % (límite 0,7 %) con un dueño de xz; con otro dueño, sin concluir. Sin cumplir; detalle en [docs/computo-predictivo.md](docs/computo-predictivo.md#fase-0-lo-medido-20-12-2026).
    - 20-12-2026, los trabajos normales de Fusion (imitando su colocación en el X280): el dueño va un 119–127 % más lento si su programa vive en una sesión (el escritorio Cinnamon) y un 27–36 % en `app.slice`; con el vigilante, −0,7 a +1,6 %. Afecta a Fusion entero, no solo al cálculo anticipado.
    - 20-12-2026, implementado sin publicar: el Worker congela sus trabajos mientras el dueño usa la CPU (como una pausa; `--share-cpu` lo desactiva, y con el Master en el mismo equipo ya está desactivado) y les pone marca de núcleo. Con un lote real en el X280: el dueño 2,89–2,97 s frente a 2,87–3,04 sin lote (con `--share-cpu`, 4,18–4,99); el lote, 46 s en vez de 21. En el T410, lo mismo: 6,97–7,13 s frente a 6,93–7,22 (con `--share-cpu`, 11,43–11,81). Falta publicarlo.
- [ ] **Fase 1: prototipo.** Empieza cuando la fase 0 cumpla esas cuatro condiciones.
  - Su almacén de resultados es el de la caché computacional: se construye una sola vez.
  - 20-12-2026, decidido: lo especulativo es un trabajo normal con prioridad −2 (lo protege el vigilante del Worker) y promoverlo es cambiar su prioridad en el Master; sin ámbitos por trabajo. Se parte en tres:
  - [x] 1a: almacén de resultados (FCC mínimo): tipos `cacheable`, entorno E de cada Worker, clave K = H(R, E), tablas `results`, `executions` e `interests`, confirmación con dos ejecuciones, entregar aciertos confirmados, conservar sus archivos.
    - 20-12-2026: código y pruebas automáticas hechos (P4, P5, P8, P14, P21 y P22 en CI). Falta probarlo en los equipos (1c). `interests` (deduplicar peticiones a la vez) y la calificación de 10 ejecuciones pasan a 1b.
    - 20-12-2026, laboratorio (Master ASUS, Workers X280 y T410, tipo `zst` = zstd -19): la 1.ª y 2.ª ejecución corren (17–30 s), la 3.ª se entrega en 0,28 s también tras reiniciar el Master; el archivo entregado se descomprime igual que la entrada. El zstd del T410 da otros bytes que el del X280 y cada uno solo recibe el suyo. Otra entrada, otro argumento u otro límite de CPU dan otra clave. Un tipo no determinista (`cp` de un UUID) queda en disputa y en cuarentena, sin afectar a `zst`. Migración al esquema 5 con copia automática.
    - Riesgos comprobados el mismo día: 4 peticiones iguales a la vez se ejecutan las 4 (sin errores; queda confirmado con 4 salidas iguales y la 5.ª se entrega al instante; deduplicar es de 1b). Un Worker anterior a 1a rechaza un `job-types.json` con `cacheable` y dice por qué; sin ese campo se conecta, sus trabajos corren normal y nunca reciben ni registran resultados.
  - [x] 1b: modo especulativo: `--speculative --useful-for`, prioridad −2, promover, cancelar en vez de congelar, presupuesto especulativo.
    - 20-12-2026, código y CI (deduplicar, promover, caducar, cancelar en vez de congelar, confirmación automática, expulsión que libera memoria). Laboratorio (Master ASUS, Workers X280 y T410, `zst`): especular → 2 ejecuciones en el mismo Worker → confirmado en 20 s → la petición real recibe el resultado en 0,27 s; petición real con el especulativo en marcha → lo promueve (prioridad normal, sin caducidad) y recibe su salida en 7,2 s en vez de unos 10 s, sin ejecutarse; `--useful-for 4s` → cancelado en el Worker a los 4,3 s; dos trabajos altos a la vez → el especulativo del T410 se cancela (no se congela) en 0,6 s y el alto entra allí. Calificación de 10 ejecuciones y deduplicar entre Workers con distinto E: pasan a 1c.
  - [ ] 1c: pruebas en los equipos y experimentos E1–E8.
    - 20-12-2026, laboratorio (versión reducida): calificación con 3 confirmados. E7, E8, E6 y E2 pasan (0 entregas erróneas; ≤ 2 ejecuciones por clave; ceder en 0,12 s como máximo; −0,29 % al dueño). E3: con pistas la espera baja de 1,165 s a 0,105 s (−91 %, 197/200 reutilizados) con el doble de CPU. T2 con pistas, con un Worker en el ASUS (orientativo): de 0,941 s a 0,177 s (−81 %). Cuelgue del Worker del X280: la causa, vista en un volcado de memoria (21-12-2026), era un `borrow()` del estado de pausa mantenido durante la espera del latido, que bloqueaba al vigilante del dueño; arreglado. T2 con pistas en el X280 (21-12-2026): ≈ 0,97 s sin la espera de 517 s causada por una pausa (Timeshift) frente a 1,036 s sin pistas, y 2,5× más potencia (3,55 W frente a 1,39 W). Los resultados guardados ya se entregan aunque el Worker esté en pausa (probado en el X280: 0,11 s en pausa; lo demás espera sin gastar intentos). Un applet del escritorio pausaba el X280 ~1 s de cada 5: el vigilante ahora pausa tras 250 ms de uso, y el Master elige el Worker en pausa para resultados que puede entregar. T2 con pistas en el X280: 0,314 s de media frente a 1,036 s sin pistas (−70 %); el dueño con un lote, 3,52–3,74 s frente a 3,45–3,60 s. T3 (al azar) en el ASUS, orientativo, 22-12-2026: con pistas la espera baja un 24,5 %, pero la energía sube un 11,4 % (E4 pide ≤ 5 %) y el 48 % de la CPU extra se tira: no cumple en energía. Falta T2 en el T410 y E1.
    - 23-12-2026, freno de pistas: el Master deja de ejecutar las pistas de un tipo si menos del 60 % de las últimas 40 se usaron a tiempo, y lo suelta solo cuando vuelven a acertar. T3 en el ASUS, orientativo: energía +3,3 % (antes +11,4 %; E4 pide ≤ 5 %), CPU desperdiciada 31–36 % (antes 48 %; E5 pide ≤ 40 %), espera −7,1 % frente a sin pistas. T1 después: el freno heredado se soltó tras 24 pistas y luego acertaron 175 de 176. Falta repetirlo con el X280 enchufado.
    - 23-12-2026 (mañana), por qué el freno aún gastaba un +3,3 %: midiendo la CPU por proceso, el Master de laboratorio gastaba 113 CPU-s en T3 sin pistas (un 13 % de un núcleo todo el rato): tres consultas del repartidor recorrían los 33 782 trabajos en cada vuelta, y cada pista daba vueltas de más. Con tres índices parciales: 10,3 CPU-s (−91 %), espera media de 0,341 s a 0,262 s, Master en reposo al 0,9 %, y T3 con pistas frente a sin ellas en +0,2 % de energía (en esa tanda el freno venía puesto y no ejecutó pistas). Repetido el mismo día con el freno sin historial (tipo nuevo `zstf`, solo el ASUS, energía del ASUS, orientativo): espera media de 0,352 s a 0,309 s con pistas (−12,2 %), 46 de 200 reutilizados (19 sin pistas), 57 pistas ejecutadas (16 CPU-s) y el resto frenadas, energía +1,1 % (10 174 J frente a 10 287 J; E4 pide ≤ 5 %), Master +2,1 CPU-s y cliente +2,9 CPU-s por enviar las pistas. La máquina tenía más uso que por la mañana (11,7 W de media frente a 6,7 W en la tanda de la mañana). Falta con el X280 enchufado. Probado y descartado: agrupar las vueltas del repartidor (−4 % de CPU del Master en una ráfaga, sin ganar tiempo).
    - 23-12-2026, T2 en el T410 (solo su Worker de laboratorio, con el freno): espera media de 0,654 s a 0,258 s con pistas (−60,6 %), 156 de 200 reutilizados, el freno no saltó, 16 % de CPU especulativa en claves no pedidas. Sin energía (el T410 no tiene RAPL). Queda E1 y T3 con el X280 enchufado.
    - 24-12-2026, T3 con el freno y el X280 enchufado (laboratorio, energía del paquete del X280; `target/rm/pc1c/e3-x280{f,y,z}.out`). 1.ª vez: espera media de 0,269 s a 0,232 s con pistas (−13,8 %), 46 de 200 reutilizados, 57 pistas con 11 CPU-s; la energía de B3 (85 W) no vale: la última lectura falló durante un corte del Wi-Fi y el guion la contaba como 0 (arreglado: ahora la da como desconocida). 2.ª vez: de 0,310 s a 0,247 s (−20 %), pero el ASUS se suspendió 10 min durante B3 (tapa cerrada; el guion ahora también bloquea la tapa). 3.ª vez, con el ASUS ocupado por otro programa (~1,8 CPU): energía del X280 1506 J sin pistas frente a 1512 J con ellas (+0,4 %; E4 pide ≤ 5 %), 55 pistas con 29 CPU-s frente a 84 CPU-s de las peticiones; la espera empeoró (0,463 → 0,519 s) por esa carga, así que no cuenta. El X280 gasta 1,7 W casi siempre: con este reparto su energía apenas cambia. Falta una tanda de esperas sin otra carga en el ASUS.
    - 23-12-2026, guiones listos para el X280 enchufado (`target/rm/x280/`: `pythont.sh`, `t3.sh` con un tipo sin historial `zstx`, `e1.py`). Prueba en seco de E1 con batería (5 trozos, no vale como medida): 1,97 s por trozo en el X280 frente a 1,16–1,20 s de E0, y 0,7 s más de Fusion (envío, reparto, resultado). Mirado después (con batería, 5 veces cada uno, `target/rm/x280/e1why.*`): sin Fusion 1,17–1,20 s; con el límite de 1 CPU, igual (1,18–1,24 s); dentro de Fusion, 1,40–1,47 s (una vez 2,40 s) con 1,2 s de CPU, con o sin `--cpus 1`. Fusion añade unos 0,25 s por trozo en el X280 (aislamiento y archivos) más el envío y el reparto, y la fórmula s·W + T no lo incluye: es probable que E1 no cumpla el ±5 % tal como está escrita.
    - 23-12-2026, de dónde salen esos 0,25 s (con batería, orientativo, `target/rm/x280/guard/`): no son del vigilante del dueño. Con el vigilante y con `--share-cpu`, en tandas A-B-A de 12 trozos de 2 MiB, el programa dentro de Fusion tarda lo mismo (medianas 1,221 / 1,214 / 1,217 s) y lo mismo que fuera (≈ 1,2 s). Lo que sobra va fuera del programa: del inicio al fin del trabajo, menos el programa, son 0,27–0,31 s de mediana en el X280, frente a 0,05 s en el ASUS (`target/rm/x280/e1ext/dry-asus-blk2.csv`). Queda para E1-ext separar la caja del envío del resultado por Wi-Fi (`xzpartn`, sin salida).
    - 23-12-2026, separado (X280 con batería por Wi-Fi, orientativo, 12 trozos por tamaño, `target/rm/x280/e1ext/dry-x280-battery.csv`): sin archivo de salida (`xzpartn`), el trabajo menos el programa son 0,03 s en todos los tamaños; con salida, 0,09 s (200 KB), 0,24 s (790 KB) y 0,71 s (3,1 MB). Lo que sobra es subir el resultado al Master por Wi-Fi (unos 4,5 MB/s), no la caja. La fórmula de E1 tiene que sumar ese envío.
    - 24-12-2026, **E1 con el X280 enchufado** (200 trozos × 5 tandas, `target/rm/night/e1.out`): espera media de 1,408–1,461 s frente a 1,183 s de la fórmula, **+19,0 a +23,5 %: no cumple el ±5 %**. La subida X280 → ASUS, medida antes, va a 5,5–5,8 MiB/s (con batería, a 3,3–3,9); con ella, la fórmula da 1,231 s y la diferencia sigue en +14,4 a +18,7 %. Lo que más se aparta es el trabajo en el X280: 1,31–1,36 s de principio a fin, frente al W de 1,0 s de E0. E1-ext lo separa.
    - 24-12-2026, **E1-ext con el X280 enchufado** (N = 50 por tamaño, A B C D D C B A, `target/rm/night/e1ext.csv` y `e1ext-analysis.out`). Con trozos de 2 MiB: xz fuera de Fusion 1,052 s; dentro, 1,074 s (+2 %); enviar 0,039 s, cola y reparto 0,042 s, caja y arranque 0,054 s, **subir el resultado 0,171 s**, enterarse 0,014 s; total 1,395 s (+33 % sobre W). Fusion añade +97 % con 0,5 MiB, +12 % con 8 MiB y +9 % con 32 MiB; ningún tamaño medido baja del 5 %. Modelo ajustado con 2 y 8 MiB: `total = W + 0,206 s + 0,069 s/MiB`; fuera de la muestra acierta con 32 MiB (−0,8 %) y se pasa con 0,5 MiB (+15 %). Conclusión: la fórmula de E1 no tiene en cuenta unos 0,15 s fijos de Fusion ni la subida real del resultado; cambiar el criterio de E1 está por decidir.
    - 24-12-2026, fórmula de E1 cambiada, **sin validar en los equipos**: `s·W + F + 2·RTT + entrada/bajada + salida/subida`, con ±5 % y nunca menos de 0,05 s. Con los datos que ya había, las 5 tandas de E1 quedan entre −1,9 y +1,8 % si se usa el W de esa noche (la anterior, +13,9 a +18,2 %), pero con el W de E0 solo pasan 3 de 5, y con piezas de 0,5 MiB se pasa un 17 % (F y RTT se solapan en parte). Detalle en [docs/computo-predictivo.md](docs/computo-predictivo.md#la-fórmula-de-e1-cambiada-24-12-2026). Falta: E0 (`e0net.py`) y E1 (`e1.py`) en dos sesiones, con el X280 enchufado y el ASUS libre.
- [ ] Predicción por historial (`predict`): si las peticiones de un tipo avanzan a pasos iguales, van siempre detrás de otra o se repiten, se adelanta la siguiente; nada con batería ([diseño](docs/computo-predictivo.md)). Programado el 31-12-2026. Medido ese día en el ASUS: con pasos iguales la espera mediana baja de 0,89 a 0,05 s (9 de 10 ya hechas) y se gastan 2,2 veces la CPU; con una miniatura detrás de cada foto, de 0,54 a 0,09 s (4 de 6); al azar, ni gana ni gasta; lo habitual, recalculado solo tras cambiar un archivo, 0,07 s en vez de 0,94 (una sola vez). Falta otro equipo.
  - 31-12-2026 por la tarde, otra vez en el ASUS frío y en reposo, 5 rondas alternas con la regla del plan (`target/rm/tres/tres.py`): `step`, de 0,93 a 0,05 s, **aceptado** (2,2 veces la CPU). `again`, **no concluyente**: tras un primer cambio, 5 de 5 servidas en 0,03–0,07 s; tras un segundo cambio 4 minutos después, ninguna. Eran tres fallos, arreglados el mismo día y **medidos esa noche**: no repetía una petición en una hora aunque el archivo cambiara otra vez, lanzaba 4 a la vez en vez de 8, y tardaba hasta 2 minutos en notar el cambio (ahora unos 20 s). Las pruebas que fallaban sin los arreglos, ahora pasan. Medido esa noche con 3 cambios seguidos: los notó a los 17, 25 y 6 s, y la petición habitual pasó de 0,93 a 0,05 s, **aceptado**.
  - 01-01-2027, programado, **sin probar en hardware real**: regla `repeat`. En un tipo con `predict`, la primera vez que una petición da su resultado se ejecuta otra vez en sitio libre para confirmarlo; así, pedirla de nuevo sale al momento en vez de costar lo mismo que la primera vez (medido: 21,9 s frente a 21,8 en un lote; 0,95 s en una petición suelta). Con el mismo freno que las demás reglas; no mira los trozos de un lote.
  - 01-01-2027 por la mañana, en el ASUS frío (5 rondas alternas, `target/rm/tres/crudo-20270101-093821.csv`): `repeat`, de 0,95 a 0,05 s la segunda vez, **aceptado**, 15 de 15 ya hechas y la misma CPU; `step` 19,5× y `again` 20,1×, otra vez **aceptados**. `follow`, **no concluyente**: la primera vez que llegaba cada archivo nuevo, con o sin `predict`, el trabajo esperaba de 3 a 12 s. El archivo caía en una carpeta que el tipo ve en solo lectura, el Worker lo tomaba por un cambio del programa y se reconectaba para decírselo al Master, con la misma espera de 5 s que tras un corte de red (54 veces en la medida). Arreglado el mismo día, **sin probar en hardware real**: esa reconexión buscada espera 0,25 s.

## Investigación: caché computacional (FCC)

Reutilizar el resultado de un trabajo completo cuando se vuelve a pedir exactamente el mismo cálculo, solo si está confirmado. Un único almacén, compartido con el cálculo anticipado. Diseño en [docs/cache-computacional.md](docs/cache-computacional.md).

- [x] X1: medir cuánto se repite el trabajo (sobre una copia de la base de datos, dentro de la fase 0 del cálculo anticipado).
  - 01-01-2027, sobre una copia de seguridad de un Fusion en uso: el 88 % de la CPU de `blender-render` (4,5 de 5,15 h) repetía recetas exactas, sobre todo de pruebas. Ninguna con los mismos bytes; con los mismos píxeles, las 72 del mismo equipo, y ninguna de las 48 entre equipos distintos. Ese Fusion no guardaba resultados de Blender: la del panel no es `cacheable` ([caché](docs/cache-computacional.md#14-experimentos)).
  - 01-01-2027, **probado en el ASUS** con una ficha de Blender con caché (`png-pixels-2`, `hardware_sensitive`, raíz cerrada en la carpeta de Blender; 8 fotogramas, 5 rondas, `target/rm/blender-ficha/crudo-20270101-103715.csv`): de 7,78 s renderizando a 0,03 s desde la caché, 251 veces, **aceptado**, 0 disputas. El mismo día, programado y **probado en el ASUS** (solo la casilla, `ficha.py panel`: de 7,89 a 0,03 s, 254 veces, **aceptado**, 0 disputas): la casilla del panel da de alta esa misma ficha cuando Blender es una carpeta propia como la de blender.org; la de los paquetes del sistema sigue con el adaptador de siempre.
  - 01-01-2027, programado; **visto en el ASUS** (Fusion de laboratorio, 141 aplicaciones, cada una con «Elegir», los tres bloques y las casillas guardadas en la base; y con la 0.1.9 instalada, en un laboratorio del ASUS, lo que hace cada casilla: 9 de 9 comprobaciones bien y fotogramas adelantados 20 de 20): «Elegir» del panel, en tres bloques (entre tus equipos, en este equipo, para todos tus trabajos). Nuevas filas: en Blender «Guardar los fotogramas ya hechos» (cuántos equipos lo tienen) y «Adelantar fotogramas» (regla `frames`: tras dos renders seguidos de una escena, el tramo siguiente); en todas, «Límites automáticos», «Guardar resultados de tus trabajos» y «Adelantarse en tus trabajos». Se guardan en la base del Master (tabla `choices`); por defecto, todo como antes.
  - 01-01-2027, **probado en el ASUS** «Adelantar fotogramas» con Blender de verdad (opción puesta en la base, no desde el panel): tercer render de 3,86 s a 0,04 s, 20/20, 0 disputas, **aceptado**; también adelantaba cadenas viejas de la misma escena, corregido sin volver a medir. El mismo día, `follow` con el guion corregido (ya no escribe donde leen los tipos): 0,76 → 0,05 s, 15/15, **aceptado**.
  - 19-12-2026, primera medida: 16,4 % de repeticiones en la base real, pero casi todas de pruebas; no decide nada con cargas reales. Con igualdad binaria no se habría servido nada: Blender cambia los metadatos del PNG en cada render, y los píxeles entre CPUs distintas. Detalle en [docs/arquitectura-computacional.md](docs/arquitectura-computacional.md#44-resultados). Con comparador, ver X10–X11 (20-12-2026). Sigue abierto hasta tener historial de uso real.
- [x] X2–X5: determinismo, coste de la clave, fugas del sandbox con raíz cerrada y equivalencia de entornos.
  - 19-12-2026, X2 en los tres equipos (lo que faltaba del T410, el 19-12-2026): con el mismo software, xz, zstd y gcc dan los mismos bytes en CPUs distintas (xz también con otra versión); los hilos (x264), el modo (xz), la ruta (`gcc -g`) y la semilla de Python cambian la salida.
  - 19-12-2026, X3 en los tres equipos: la huella de las entradas ya se calcula al enviar; lo nuevo es la huella del paquete en cada Worker (de 2 ms a 12,7 s con Blender en frío en el T410), una vez por tipo. No es un obstáculo.
  - 19-12-2026, X4 en el ASUS: xz, zstd, gcc, ffmpeg, Python y Blender dan la misma salida en una raíz cerrada sacada de su propia traza. Entradas ocultas: `/etc/localtime`, `/etc/passwd`, `/proc/meminfo`, CPUs en línea. Un archivo de menos colgó Blender: la raíz cerrada necesita límite de tiempo.
  - 19-12-2026, X4 en el X280 y con otra entrada: igual en el X280; con otra entrada, gcc y Python fallan en la raíz sacada de la primera (cabeceras y módulos que no usó). La raíz tiene que ser el paquete completo. En el T410, lo mismo.
  - 19-12-2026, X5 en los tres equipos: una huella "de paquete" (sin las cachés de cada equipo) coincide entre ASUS y X280 justo donde coincide la salida, y nunca coincide con una salida distinta. Con un entorno portátil (los archivos del ASUS), el T410 da los mismos bytes que el ASUS también en zstd y gcc.
- [x] Raíz cerrada (`closed_root`): un trabajo reutilizable solo ve lo que cuenta su clave.
  - 31-12-2026, en el X280. El hueco era real: con la misma clave, cambiar una letra del sistema daba otra imagen en ImageMagick y ffmpeg, y Fusion habría entregado la vieja. Ahora el tipo que lo pide ve solo su programa, sus bibliotecas y las carpetas que declara, y todo entra en la clave. Python, ImageMagick, ffmpeg y gcc dentro de Fusion: se reutilizan en 0,07 s (0,2–0,6 s calculando); al cambiar la letra o los datos, se calculan otra vez sin reiniciar nada. Python abierto ni siquiera se repetía a sí mismo (semilla al azar); así, sí. Coste: 6,5 s al arrancar el Worker con esos cuatro tipos. Límites: es opcional, `/proc` y `/dev` siguen siendo los del equipo, y el Master puede tardar hasta un minuto en saber de un cambio.
- [x] X10–X11: caché caliente y coste del quórum.
  - 20-12-2026, X10 en el ASUS: buscar y leer un acierto cuesta unos 5 ms con la caché del kernel fría (2,3 + 2,6 ms) o caliente (2,2 + 2,0 ms), frente a unos 700 ms de calcularlo: no se construye una capa en RAM. Muestra de salidas pequeñas y sin la red.
  - 20-12-2026, X1 con comparador (sobre copias de solo lectura): en la base real, de 19 repeticiones de Blender se servirían 0 en binario, 4 sin metadatos del PNG y 11 con tolerancia; en el laboratorio, la CPU servible pasa del 18 % (binario) al 89–100 % (sin metadatos o con tolerancia), casi toda de Blender.
  - 20-12-2026, X11 como cálculo con esos datos: confirmar con una ejecución extra pierde en la base real con igualdad binaria (−2455 s); confirmar con la segunda petición natural nunca pierde y gana más en todos los casos.
- [x] Prototipo: almacén mínimo, el mismo de la fase 1 del cálculo anticipado.
  - 31-12-2026, medido en el ASUS frío y en reposo, 5 rondas con la regla del plan (`target/rm/tres/tres.py`): una petición suelta repetida, de 0,93 a 0,07 s; un lote de 24 repetido, de 21,3 a 0,39 s; con 1 trozo nuevo de 24, 1,35 s. Los tres, **aceptados**, con 231 claves y una sola salida por clave. Límite: ese lote sin límites corría de uno en uno, así que la ganancia frente a uno bien repartido sería menor. Medido por la noche: frente a uno bien repartido con `auto`, de 2,65 a 0,31 s, 8,6 veces, **aceptado** (356 claves, una salida por clave).
  - 01-01-2027, programado, **sin probar en hardware real**: un lote servido entero de la caché ya no espera a la siguiente vuelta del repartidor (cada vuelta toma 16 trabajos; los demás esperaban hasta medio segundo). Por eso los 24 trozos tardaban de 0,06 a 0,48 s y el lote repetido salía **no concluyente** (RSD 56–72 %).
  - 01-01-2027 por la mañana, **probado en el ASUS** (5 rondas alternas, `target/rm/tres/crudo-20270101-093821.csv`): el lote de 24 repetido, de 21,78 a 0,06 s, **aceptado** (antes no concluyente); con 1 trozo nuevo, 0,90 s (24×); frente a calcularlo bien repartido, de 2,73 a 0,08 s (34×), **aceptado**. La petición suelta, de 0,95 a 0,03 s, sigue **no concluyente** por el ruido de tiempos tan cortos (RSD 54 %).
  - 23-12-2026: es el almacén de las fases 1a–1c del cálculo anticipado, probado en el laboratorio con los equipos reales el 20/21-12-2026 (clave, confirmación, cuarentena, calificación, deduplicación). Documento puesto al día (sección 13). Siguiente: el comparador de PNG.
- [x] Prototipo: comparador de PNG `png-pixels-1` (aprobado el 23-12-2026 con condiciones: píxeles decodificados exactos, sin tolerancia, decide el Master, archivos sin tocar).
  - 23-12-2026, programado (`png_pixels.rs`, campo `comparator`, clave K con el comparador) y probado en el ASUS con Blender en el laboratorio: sin comparador, el mismo render dos veces queda en disputa; con él, confirmado, y la cuarta petición sale de la caché en 0 s. Píxeles comprobados aparte con ffmpeg, ImageMagick y un decodificador en Python. Otra compresión, filtros, Adam7 o RGB frente a RGBA opaco dan la misma huella; un píxel cambiado, otra; los archivos rotos van byte a byte. 5 ms por fotograma de 640 × 360, 270 ms en 8K. Corregido el 23-12-2026 (mañana): la comparación se hacía dentro de la transacción de escritura y paraba la base unos 250–340 ms por fotograma 8K; ahora se decodifica antes, en otro hilo (envíos durante 12 resultados 8K: máximo de 337 ms a 9 ms, igual que sin comparador). Límite documentado: dos programas distintos con los mismos píxeles no dan la misma huella (cada uno escribe sus bloques auxiliares). Cerrado el 23-12-2026 en el X280 (laboratorio): el mismo tipo allí da otras claves (otro E), nunca recibió un resultado del ASUS, confirmó sus propios renders por píxeles (mismos píxeles, otros bytes) y la quinta petición salió de su caché en 0 s. Siguen, en el orden decidido: Python T, T3 con el freno y E1 (necesitan el X280 enchufado).
- [x] Procedencia del resultado en `fusion job show` y en el panel.
  - 23-12-2026: línea «Resultado:» (calculado aquí y guardado, confirmado por N ejecuciones y con qué comparador, reutilizado de qué trabajo y Worker, en disputa, o resultado ya borrado) y campo `origin` en la API del panel. Probado en el ASUS con los trabajos de Blender de la prueba del comparador. Vista en la ficha del panel el 23-12-2026 (captura con Chromium sin ventana: «De dónde sale el resultado: reutilizado de la caché: lo calculó el trabajo … en asus; para este trabajo no se ejecutó nada»).

## Investigación: gestor de núcleos (FCM)

Aprovechar mejor los núcleos sin modificar las aplicaciones: nivel A (hilos, adaptadores, interceptación), nivel B (experimental) y nivel C (paralelización dinámica de binarios, investigación continua). Diseño en [docs/gestor-de-nucleos.md](docs/gestor-de-nucleos.md).

- [x] Granularidad adaptativa, primera pieza: `--per auto` en los lotes.
  - 23-12-2026, ASUS y T410 por cable (laboratorio): trozos de unos 3 s según el historial del tipo, sin bajar de 4 trozos por hilo. 2000 números de 10 ms: de 33,2–37,5 s con `--per 1` a 2,26–2,54 s (de 14 a 16 veces menos); 40 números de 3 s: elige 1 y tarda lo mismo (mediana de 7,68 s en los dos). De paso: sin `--memory`, cada Worker hace un solo trozo a la vez (cada trabajo reserva toda su memoria); documentado. **Decidido el 23-12-2026:** la concurrencia por defecto no cambia todavía; antes, pruebas con distintos límites de memoria, tres Workers y cargas mixtas.
  - 23-12-2026, primera tanda con dos Workers (ASUS y T410, `target/rm/conc/run.py`, dos rondas): carga mixta de 80 trozos cortos, 8 de 15 s y 6 trabajos de 400 MB, todo a la vez. Sin `--memory` (lo de hoy): 102,8 / 102,7 s, un trabajo a la vez en cada equipo. Pidiendo cada uno lo que usa (256M y 512M): 15,8 / 16,9 s, sin fallos. 256M para todos: los 6 trabajos de 400 MB parados por el núcleo. 1G para todos: 31,5 / 31,4 s, sin fallos (el T410 hace 2 a la vez). Falta la tanda con tres Workers (X280). Los 23–26 trabajos de 1 CPU a la vez en los 16 hilos del ASUS, comprobados desde el Worker el 23-12-2026 (contando cada 10 ms los procesos de sus grupos de trabajos, solo el ASUS): hasta 27 con 256M/512M y 15 con 1G. No es un fallo: los últimos trozos de un lote pueden correr junto a otros trabajos hasta el doble del presupuesto, y el grupo de trabajos sigue limitado a 16 CPU (`cpu.max` 1600000/100000). Falta el modelo de coste completo (transferencias y velocidad de cada Worker).
- [x] Consejo de límites en el panel («Lo que usa cada tipo de trabajo», en Recursos), 24-12-2026, sale en la 0.1.8. Un trabajo sin `--memory` ocupa un Worker entero; el panel mira lo que usaron de verdad los de cada tipo y propone `--cpus` y `--memory`. No cambia el reparto. Probado con trabajos reales en el T410 y el IdeaPad: 16 compresiones de un hilo pasan de 27,4 a 14,9 s siguiendo el consejo, sin cortar ninguna. La primera versión redondeaba 1,01 núcleos a 2 y no ganaba nada (27,4 s); corregido. Con los renders reales de Blender dice que usan el equipo entero.
- [ ] Límites automáticos: `--cpus auto --memory auto` y la casilla «Fusion pone los límites» del panel ([planificador](docs/planificador.md#límites-automáticos)). Programado el 31-12-2026 y medido ese día en el ASUS: 16 compresiones, de 16,2 s sin límites a 2,5 s (a mano, 2,3 s), con los mismos resultados. Un tipo nuevo, de 4,9 a 2,9 s desde que basta su primer trozo. Faltan un portátil y varios Workers.
  - 31-12-2026, programado, **sin probar en hardware real**: también valen con `--node` (antes se rechazaban, y la casilla del panel se apagaba al elegir equipo). Como nadie elige su equipo, los números se ponen al encolarlo. De paso, un fallo encontrado al hacerlo: un trabajo enviado a un equipo concreto que se quedaba sin la memoria que le puso Fusion volvía a la cola **para cualquier equipo**; ahora vuelve al suyo, como ya hacía `fusion job retry`. Comprobado en pruebas (la prueba falla sin el arreglo). **Probado en el ASUS el mismo día por la tarde** (`target/rm/tres/tres.py`, 5 rondas alternas): 16 compresiones con `--node`, de 12,80 s sin límites a 2,19 s con `auto` (1 núcleo y 128 MiB puestos por Fusion), aceptado por la regla del plan; con `auto` sin `--node`, 2,21 s, y a mano 2,21 s. Falta un portátil y varios Workers.
  - 31-12-2026 (noche), programado y **probado en el ASUS esa misma noche** (un solo equipo, 5 rondas alternas, `target/rm/tres/crudo-20270101-003143.csv`): sin poner nada, de 13,34 s con `--cpus all --memory all` a 2,24 s, 6,0 veces, **aceptado**, con los mismos límites que `auto`. El 01-01-2027, también el límite que falta cuando se pone solo uno (antes, con solo `--cpus`, la memoria reservaba el Worker entero; sin probar en hardware). Lo de antes: `auto` pasa a ser el valor por defecto de `fusion job submit` y `fusion type run` cuando no se pone ni `--cpus` ni `--memory`; el envío lo dice, y `--cpus all --memory all` vuelve al Worker entero. Los programas que llaman a Fusion no cambian; en el panel, la casilla «Fusion pone los límites» viene marcada desde el 01-01-2027. De paso, dos fallos que lo habrían hecho notar: la explicación de `auto` salía por la salida normal delante del número del trabajo (rompía los guiones que lo leen; ahora va a la de errores), y un trabajo con `--node` a un Worker que no puede aplicar los límites elegidos volvía a la cola con ellos para siempre (ahora sin ellos).
- [x] 25-12-2026, lo mismo con fichas (`fusion type run`, T410 y IdeaPad, laboratorio, A-B-B-A): 48 textos de 3 MB con zstd de un hilo útil, 59–77 s sin límites y 37 s con `--cpus 1 --memory 512M`. Está en la guía. El valor por defecto no cambia.
- [x] X6–X9: perfil de Amdahl, variantes V0–V6, sobresuscripción de hilos y granularidad.
  - 19-12-2026, X8 en los tres equipos: dentro de una cuota de 2 CPUs, `nproc` sigue diciendo todas (salvo en el T410, más nuevo); con esos hilos, un programa OpenMP va del 8 % al 90 % más lento (hasta 2,9×) que con 2.
  - 19-12-2026, X7 en los tres equipos con gzip, xz y ffmpeg (V0, V1, V4, V5): V1 y V5 pasan de 1,3× en todos; tope de 9× (pigz), 16,5× (xz en trozos) y 6,2× (ffmpeg) en el ASUS, de 1,7× a 3,2× en los portátiles. Con más de un hilo los bytes cambian (gzip y xz descomprimen igual; ffmpeg equivalente con el comparador `vq-1`, medido el 19-12-2026). V6 (Janus), 19/20-12-2026, en los tres equipos con gzip, xz y x264 (el codificador de ffmpeg): Janus funciona (Polybench hasta 3,3×) pero no acelera ninguno (0,78–1,0×, mismos bytes); en gzip y xz no encuentra bucles seguros y en x264 solo bucles de 16 vueltas. Su modo rápido da salidas incorrectas o se cuelga.
  - 19-12-2026, numpy en el ASUS con OpenBLAS por `LD_LIBRARY_PATH` (sin instalar): 12–15× solo por cambiar la BLAS y hasta 54× con 8 hilos; los bytes cambian con el número de hilos, así que la clave de FCC debe incluir los hilos de A1.
  - 19-12-2026, V5 entre Workers con lotes normales: xz de 64 MiB en 32 trozos pasa de 51,2 s a 2,8 s (18×) en los tres equipos, y los portátiles suman del 12 % al 25 %; un vídeo corto va más lento con el T410 (su tramo acaba el último). Arreglados dos fallos: cada trozo copiaba sus entradas (ahora, en caja, ve el archivo de la caché) y con `--node` a partir de 64 trabajos se rechazaban (ahora esperan). Después, el Worker lento: el Master cuenta los trozos a la vez de cada Worker y estima con el benchmark a los que aún no midió; el vídeo baja de 5,6–6,3 s a 3,7 s (el T410 ya no recibe tramos), xz de 32 trozos queda en 3,4 s (sin los portátiles) y el de 128 sigue usándolos (10,8–11,0 s). Luego, la última ronda corre junto a la anterior si no llena la CPU (vídeo 3,1–3,2 s frente a 3,0 s con `--node`) y la estimación usa primero el historial del tipo (el T410 vuelve a hacer 2–3 trozos de xz; el tiempo no baja aún). Hasta que un Worker termina un trozo cuenta su estimación, no lo que lleva en marcha: sin picos en 6 pasadas (3,2–3,4 s). El Master da por hecho que un Worker tiene un archivo si completó un trabajo con él: el X280 vuelve a ayudar y xz de 32 trozos queda en 3,0–3,3 s.
  - 19-12-2026, X9 en los tres equipos: en núcleos sale a cuenta desde unidades de 10 ms (arrancar un proceso cuesta 0,7–1,4 ms); un trabajo de Fusion añade 36–137 ms de principio a fin, y 64 MiB de datos otros 130–340 ms, así que en Workers sale a cuenta desde unidades de alrededor de 1 s.
  - 19-12-2026, X6 con un muestreador de gdb (sin `perf`): xz pasa el 99,8 % en liblzma, ffmpeg el 98,9 % en libx264 y gzip el 96 % en su propio código.
- [x] Prototipo A1: dimensionar los hilos desde los límites efectivos del trabajo.
  - 19-12-2026, variables de entorno probadas en los tres equipos: con `--cpus 2`, un programa OpenMP recibe 2 hilos y va de 1,19× a 1,65× más rápido que antes, con sandbox y sin él.
  - 19-12-2026, adaptador de Blender con `--threads` en los tres equipos: con `--cpus 2`, el render va de 1,5× a 1,8× más rápido que con 0.1.4, con los mismos píxeles que con todas las CPUs.
  - 23-12-2026 (noche), hilos anidados en el T410 (`target/fcm/oversub-t410.sh`, mismo protocolo): Python I abre un proceso por CPU (4) y el numpy de pip trae una OpenBLAS que abre otros 4 hilos en cada uno. Con la BLAS a 1 hilo tarda 193,8 y 195,3 s; con los hilos por defecto, 973,7 s (5,0× más lento), con los mismos bytes. En el ASUS no pasa (su numpy no usa hilos: 28,9–30,3 s de las dos formas). A1 pone `OPENBLAS_NUM_THREADS` igual a las CPU del trabajo, que con todo el T410 es justo el caso lento: no basta para un programa que ya reparte en procesos (deducido, sin probar dentro de Fusion).
  - 23-12-2026 (noche), arreglado sin publicar: clave `inner_threads` en `job-types.json` (hilos de las bibliotecas, como mucho los del trabajo; `FUSION_THREADS` y `{threads}` no cambian). Dentro de Fusion en el T410 (Worker de laboratorio, 3 CPU, mismo protocolo, A B A B): sin la clave, 4 procesos × 3 hilos, 689,8–722,7 s; con `inner_threads: 1`, 231,1–231,9 s (de 3,0 a 3,1× más rápido, 3× menos CPU, mismos bytes). Sin la clave, nada cambia, y la caché tampoco (la misma petición `zstb` sale de la caché con la misma clave tras cambiar el binario). Informe en `target/rm/oversub/informe-inner-threads.md`.
  - 24-12-2026, sin publicar: aviso de demasiados hilos. El Worker cuenta, cada 2 s, los hilos del trabajo que trabajaron o esperaron turno al menos la mitad del intervalo (`schedstat`), manda la mediana al Master en `busy_threads`, y el Master escribe un AVISO en el registro del trabajo si pasan del doble de sus CPU, sugiriendo `inner_threads`. Probado en el ASUS (`--cpus 2`: 12, 5 y 30 bucles avisan; 2 y 4 no) y en el X280 con el binario nuevo (`--cpus 3`: 7 y 12 avisan; 2 y 3 no). `inner_threads` también en el X280: sin la clave, las cuatro variables y `nproc` dan 3; con 1, `FUSION_THREADS`=3 y el resto 1; con 2 y caja, 3 y 2. Informe en `target/rm/busy/informe-aviso-hilos.md`.
    - 24-12-2026, el muestreo ya no lee `/proc` en los hilos asíncronos del Worker: una lectura lenta no frena ni al Worker ni el final del trabajo (prueba nueva; con el código anterior, 10 s parado). Tampoco lee nada al arrancar el trabajo, ni en unidades de compilación ni en trabajos sin límite de CPU, donde el Master no usa el dato, y mide el tiempo real entre lecturas. 440 pruebas pasan en el ASUS; las 5 que necesitan cgroups o red reales no se han ejecutado con este cambio, y las de la caja se saltaron (sin bubblewrap en ese entorno). Falta repetir la prueba en el laboratorio.
  - 19-12-2026, `{threads}` en los argumentos de cualquier tipo, probado en los tres equipos: un tipo con `xz -T{threads}` recibe 1, 2 o 3 hilos según `--cpus` (xz dice "Using up to 2/3 threads").
- [ ] Prototipos A2 y A3: más adaptadores e interceptación de órdenes.
  - 21-12-2026: diseño de A3 e investigación de la ejecución transparente por fases F0–F6 con su modelo de seguridad, batería de 27 casos y criterios GO/NO-GO ([docs/ejecucion-transparente.md](docs/ejecucion-transparente.md)). Aprobada como especificación de investigación tras ajustes (batería principal: FFmpeg, GIMP, Blender, Python, LaTeX y Git; tareas independientes y operaciones internas medidas por separado; especulación sin adelantar dependencias ni efectos; pruebas de duplicación, reintentos y efectos; GO por aplicación). Nada implementado.
- [ ] F0 de la ejecución transparente: modelo de seguridad definitivo, batería principal y controles con tiempos de referencia sin Fusion en los tres equipos.
  - 22-12-2026: batería principal en `bench/fcm` y tiempos de referencia en el ASUS y el X280 (dos pasadas, mismas salidas; tiempos en el ±5 % salvo Python T en el ASUS, ±8 %). Python T y Git dan los mismos bytes en los dos equipos; GIMP y Blender no. Faltan ffmpeg y LaTeX en el X280, el T410 y los 27 controles. Modelo de seguridad definitivo escrito y decidido (sección 3.6: apagado por defecto en cada Worker, secretos del proyecto nunca salen, Git con credenciales en local, 1 GiB por llamada).
  - 22-12-2026: los 27 controles en `bench/fcm/controls.sh`, dos pasadas en el ASUS y el X280, los 27 casos en los dos tras instalar los programas que faltaban. Solo gzip, tar, pdflatex y pandoc a PDF cambian de bytes entre pasadas, por fechas. ffmpeg con un hilo da bytes distintos en los dos equipos con la misma versión. Los cebos no llegan a la salida. FFmpeg y LaTeX de la batería medidos en el X280 (LaTeX mismos bytes que el ASUS; FFmpeg no). Python T alargado (18 vueltas): en el ASUS ±2 % salvo la primera pasada; en el X280 falta medirlo enchufado. Falta el T410.
  - 23-12-2026: T410 medido (FFmpeg, Blender y Git, T e I, dos pasadas, mismos bytes en cada pasada; Git, mismos bytes que el ASUS y el X280). FFmpeg T +6,2 % y Git T −5,4 % entre pasadas, fuera del ±5 %: un núcleo llegó a 94 °C (límite 95 °C). GIMP 3 no acepta el Script-Fu de la batería; faltan numpy, LaTeX, pandoc, cwebp y busybox. 21 de 27 controles funcionan. Decidido el 23-12-2026: se mantiene GIMP 3 (no se instala la 2.10). Pendiente: qué instalar.
  - 23-12-2026, prueba exploratoria en el T410 con una pasada de calentamiento que no cuenta y pausa antes de cada pasada: FFmpeg T 749,17 / 747,71 / 752,74 s (±0,3 %) y Git T 41,97 / 41,85 / 41,84 s (±0,2 %), mismos bytes, hasta 85 °C. Con eso cumple el ±5 %. **Decidido el 23-12-2026:** calentamiento y pausa son el protocolo estándar de las medidas del T410; las medidas en frío se conservan para comparar los dos casos.
  - 23-12-2026, lo que faltaba del T410, con ese protocolo (`target/fcm/fcm-t410-rest.sh`; numpy 2.5.5, TeX Live 2023, pandoc, cwebp y busybox instalados en la carpeta personal): los 27 controles funcionan en dos pasadas, sin fugas de cebos. Cambian de bytes entre pasadas los casos 3, 9, 12, 17 y 19 (fechas); 1, 2, 5, 6, 7 y 18 son estables, pero con otros bytes que en el ASUS (otras versiones de los programas). Python T 193,4–194,6 s (±0,3 %), Python I 970,0–972,1 s, LaTeX T 290,6–293,8 s (±0,6 %; la pasada de calentamiento, 322 s), LaTeX I 320,2–324,0 s (±0,6 %); mismos bytes en cada pasada, hasta 89 °C. Python y LaTeX dan otros bytes que en el ASUS y el X280 (numpy 2.5.5 frente a 1.26.4; TeX Live propio frente al de Debian). Con esto F0 tiene los tres equipos medidos salvo GIMP en el T410 (sesión 2, con `BABL_TOLERANCE=0`) y Python T en el X280 enchufado.
  - 24-12-2026, Python T en el X280 enchufado con el protocolo de calentamiento y pausas (`target/rm/night/pythont.out`): 145,2 / 146,4 / 145,2 s (±0,4 %; calentamiento 138,5 s), mismos bytes que el ASUS (`a50f056d…`), hasta 84 °C. Con batería, el 22-12, iba de 131 a 163 s. Queda GIMP en el T410.
- [ ] X12: Janus sobre DynamoRIO en el ASUS, con revisiones periódicas (no un cierre automático).
  - 19/20-12-2026, primera revisión, en los tres equipos (V6 arriba): Janus compila y funciona (en un contenedor con Ubuntu 18.04 para analizar; binarios estáticos con musl por AVX-512 y la glibc nueva). Polybench hasta 3,3×; gzip, xz y x264 de 0,78× a 1,0× con los mismos bytes. Siguiente: bucles DOACROSS o especulativos, o portar Janus a un DynamoRIO moderno.

## Investigación: Fusion FSR1 Technology (FFT)

Más FPS en juegos limitados por la gráfica: el juego se dibuja a menos resolución y se agranda a la de la pantalla con FSR 1. **FFT usa Gamescope (Valve) para el FSR 1 (AMD, licencia MIT); cuándo usarlo, cuánto bajar y si ha servido lo decide Fusion.** Ni Gamescope ni FSR 1 son tecnología de Fusion. Se lanza desde Steam con una línea que no cambia nunca: `fusion fft -- %command%`. Guía en [docs/fft.md](docs/fft.md).

Cómo entran las tres tecnologías:
- **FCM** (límites automáticos): igual que `--cpus auto` mira los trabajos anteriores, FFT mira la partida anterior. Solo baja la escala si la gráfica trabajó al menos el 90 % y el juego va por debajo del 95 % de los Hz de la pantalla. Escala ideal = √(FPS / Hz), redondeada al escalón de FSR 1 igual o inferior (77, 67, 59 o 50 %; nunca menos del 50 %).
- **FCC** (caché computacional): lo aprendido se guarda en `fft.json`, en la carpeta del Worker, con una huella (juego + tarjeta + driver + resolución de la pantalla). Si cambia cualquiera de las cuatro, se vuelve a aprender, igual que la caché nunca reutiliza un cálculo hecho en otras condiciones.
- **Predictive Compute**: la escala se decide antes de que arranque el juego, con lo aprendido en la partida anterior.

Dos modos por juego:
- **Automático**: lo anterior. La escala se queda si los FPS suben más de un 10 % y el 1 % más lento no baja; si no, vuelve a nativo y se apunta «no sirve». Hacen falta dos partidas que coincidan antes de darlo por bueno o por malo.
- **Manual**: Nativo (100 %), Ultra Quality (77 %), Quality (67 %), Balanced (59 %) o Performance (50 %), siempre esa escala. Fusion sigue midiendo y enseña el resultado, pero decide el dueño. Nativo arranca el juego sin Gamescope, porque Gamescope solo ya cuesta FPS.

Regla de oro: **el lanzador nunca impide jugar.** Si el archivo está roto, falta Gamescope o Gamescope no arranca, el juego se juega a tamaño nativo y se devuelve su código de salida.

Cómo llega Gamescope: se usa el del sistema si está instalado; si no, Fusion dice cómo instalarlo en cada distribución. En Ubuntu y Pop!_OS 24.04 no hay paquete: un botón «Instalar Gamescope» lo compila con permiso del dueño.

- [x] Medir si FSR 1 sube los FPS, con Arena (un juego de pruebas propio que juega solo y apunta el tiempo de cada fotograma; fuera del repositorio).
  - 01-01-2027, **probado en el ASUS** (RTX 5050 por PRIME, enchufado, salida 1920×1080, 5 rondas alternas de 45 s, `target/rm/juego/escalas-20270101-223418`). Frente a jugar sin Gamescope (121,4 FPS; 1 % más lento 108,7): 77 % da 176,0 FPS (+44,9 %; 1 % +41,3 %), 67 % 220,9 (+81,9 %; +77,5 %), 59 % 276,1 (+127,4 %; +105,0 %) y 50 % 362,2 (+198,3 %; +159,5 %). Todas **aceptadas** por la regla del plan. Sube casi con los píxeles que se ahorran: Arena está limitado por la gráfica. Gamescope a 100 % cuesta un 6,3 % de FPS (113,8), por eso el modo Nativo no lo usa. La primera ronda sin Gamescope dio 95,6 FPS (gráfica arrancando); la mediana no la cuenta. Límite: es un juego de pruebas hecho para cargar la gráfica; en un juego real limitado por la CPU no subiría así.
  - Una tanda anterior el mismo día no vale: el portátil iba a batería sin querer.
  - Con la Radeon 780M, Gamescope 3.14.24 (compilado a mano) **no arranca**: `vkAllocateDescriptorSets failed`, probablemente Gamescope viejo frente a un Mesa nuevo. Sin resolver.
- [ ] Fase 1: `fusion fft -- orden`, `fusion fft modo <juego> <modo>` y `fusion fft estado`, con los dos modos, la memoria `fft.json` y sus pruebas automáticas.
  - 01-01-2027, programado y **probado en el ASUS** con Gamescope de verdad y Arena en la RTX: en modo Quality arranca Gamescope a 1286×804 → 1920×1200, Arena juega sus 15 s, devuelve el código del juego (0) aunque Gamescope acabe con 134, y no queda nada abierto. Gamescope termina con código 134 aunque el juego acabe bien: el lanzador se vuelve a llamar dentro de Gamescope para apuntar que el juego arrancó y su código real. Gamescope y el juego van en un grupo de procesos propio: parar el lanzador (Ctrl+C, Steam) los cierra a los dos, y si Gamescope se queda colgado tras acabar el juego se cierra a los 3 s (los dos casos, probados solo con un Gamescope de mentira). Si Gamescope no llega a arrancar el juego, se juega en nativo y se apunta «gamescope no arranca» para esa huella. Sin `-f`: con la pantalla completa propia de Gamescope 3.14.24 en NVIDIA, Gamescope rehace la imagen sin parar y se queda en negro (visto en el ASUS); el juego va en una ventana del tamaño de la pantalla. Límites: fuera de NVIDIA, el driver de la huella es la versión del kernel (una actualización de Mesa no se detecta); si Gamescope cae después de arrancar el juego, no se vuelve a lanzar en nativo.
- [ ] Fase 2: la medida durante la partida y la decisión automática al cerrar.
  - 01-01-2027, programado y **probado en el ASUS** (Arena en la RTX, pantalla de 165 Hz, 4 partidas de 65 s en modo automático, `target/rm/juego/fft-auto-20270101-234206.log`). El lanzador arranca el juego con MangoHud (HUD invisible, un registro por fotograma, carga de la gráfica de la tarjeta del juego), descarta los primeros 29 s y decide para la partida siguiente. Partida 1 en nativo: 109 FPS, 1 % más lento 96, gráfica al 100 % → Ultra Quality. Partidas 2 y 3 a Ultra Quality: 156 FPS (+43 %), 1 % más lento 128–130 (+34 %) → «comprobado» a la segunda. Partida 4: igual, y como seguía por debajo del 95 % de 165 Hz con la gráfica al 90 %, baja a Quality para la siguiente. En modo manual mide y no cambia la escala. Dos fallos de MangoHud 0.8.4 encontrados en el equipo y resueltos: con `no_display` nunca arranca el registro solo (se usa un HUD con opacidad 0), y los «:» de la dirección de la tarjeta hay que escaparlos. Límites: la carga de la gráfica es la de toda la tarjeta, no solo la del juego; los Hz se leen con `xrandr` (sin él, 60 Hz); el paso de Ultra Quality a Quality se decidió con 156 FPS frente al umbral de 156,75, justo en el borde; la regla del 10 % y las dos partidas son propuestas, a ajustar con juegos reales. La fuente de la carga en NVIDIA es MangoHud (NVML), no `nvidia-smi`.
  - 02-01-2027, programado, **sin probar en hardware real**: con un escalón ya comprobado, solo baja otro si los FPS quedan por debajo del 90 % de los Hz (con los números de arriba, se queda en Ultra Quality). Prueba automática con esos números.
- [ ] Fase 3: la fila «Fusion FSR1 Technology (FFT)» en Elegir, con su desplegable de modo, el porqué según lo medido, la línea de Steam para copiar, el aviso «Falta Gamescope» y la documentación (es/en).
  - 02-01-2027, programado, **sin probar en hardware real**: fila en Elegir solo para juegos, de Workers que conocen FFT; marcarla guarda el modo en `fft.json` del Worker (el mismo archivo que lee el lanzador), con el nombre que usa el lanzador (`steam-NNN` o el programa; Lutris no). El porqué sale de lo aprendido en sus partidas (probado a N %: de X a Y FPS; no mejoró; la gráfica no es el límite; ya va al ritmo de la pantalla; Gamescope no arrancó) o, sin partidas, de una comprobación de Elegir. Falta Gamescope o MangoHud: lo dice, con la orden de cada distribución. El panel del Worker lo nombra entre lo elegido. Comprobado con un laboratorio en esta terminal y la API del panel (`target/rm/juego/fft-panel.py --prueba`): la fila sale, Quality queda como manual al 67 %, Automático como marcado, quitarla lo borra, un modo desconocido se rechaza; y con pruebas automáticas en el Master y el Worker. **Sin ver todavía en el navegador.** Sin el botón «Instalar Gamescope» (compilarlo pide la contraseña del dueño): de momento, las órdenes por distribución. Guía en [docs/fft.md](docs/fft.md).
- [ ] Prueba con un juego real.

Límites conocidos: en juegos con antitrampas no se usa, porque MangoHud mete una capa en el juego; en NVIDIA sin `nvidia-smi` no hay diagnóstico y el modo automático no decide; la medida de una sola partida puede engañar (otra zona, otra carga), de ahí las dos partidas; con Gamescope el juego corre en una ventana anidada, lo que puede cambiar el ratón y el cambio de ventanas.

---

## Fiabilidad y operación (transversal)

Lo que necesita un entorno de producción además de las funciones: qué pasa cuando algo falla, cómo se actualiza sin perder trabajo ni datos y cómo se opera.

**Estado actual**
- Un trabajo fallido se reintenta solo si su causa está en `--retry-on` y su tipo es idempotente. Un corte de red de hasta 120 s no interrumpe los trabajos. Los archivos transferidos se comprueban con SHA-256.
- Todo el estado está en SQLite en el Master, con copias diarias y una copia cifrada al día en un Worker, pero **sin réplica**: el Master es un punto único de fallo. Si cae más de 120 s, los Workers paran sus trabajos y se reconectan cuando vuelve.
- Las versiones se publican en GitHub; el Master se actualiza solo y actualiza los Workers de uno en uno, con vuelta atrás.
- Hay prioridades en la cola y expropiación congelando trabajos.
- El dashboard y el panel de cada Worker solo se ven en el propio equipo; falta el acceso remoto.

### Resiliencia
- [x] **R1 → Fase 5.** Reintentos por tipo de fallo, con máximo configurable y espera exponencial; se registra el motivo de cada reintento.
- [x] **R2 → Fase 5.** Cada tipo de trabajo declara si es idempotente; uno que no lo es nunca se reintenta solo.
- [x] **R3 → Fase 4.** Salidas atómicas: un fallo o un reintento nunca deja una salida a medias.
- [x] **R4 → Alfa 1.** SHA-256 de todos los datos transferidos.
- [x] **R5 → Fase 4.** Un trabajo que termina durante un corte entrega su resultado al reconectar.
- [x] Un Worker colgado no frena a los demás: el Master no espera a que haya sitio en su canal (si quedan menos de 32 huecos no le prepara nada y lo que no cabe vuelve a la cola sin gastar intento). Probado en el ASUS el 22-12-2026 con dos Workers del laboratorio, uno congelado con SIGSTOP y 400 trabajos para él: el otro completó 10 trabajos en 386–573 ms.
- [x] Un Worker con el Master mudo (red caída sin aviso) se para enseguida al pedírselo: antes esperaba la respuesta a su latido, 11,5 s; ahora 0,02 s (ASUS, 25-12-2026, con prueba automática).
- [x] Un Worker que se congela más que el plazo de latidos se recupera: al volver, si sus avisos no salen en 60 s (el Master ya cerró el canal), se reconecta en vez de quedarse esperando con el ejecutor bloqueado. Antes se colgó en el trabajo 65 de 400; con el arreglo, en el ASUS el 22-12-2026, se reconectó solo y completó los 400 unos 75 s después de descongelarlo.
- [x] **R6 → Fase 5.** Pruebas de caos: matar el Worker y el Master, cortar la red y llenar el disco con trabajos en curso.

### Estado del sistema y alta disponibilidad
- [x] **S1 → Fase 4.** Copia de seguridad en caliente de la base de datos del Master, con rotación y antes de cada migración (`fusion master backup`).
- [x] **S2 → Fase 6.** Copia cifrada del estado en otro equipo (`fusion master offsite`). La clave privada de la CA nunca se copia en claro.
- [ ] **S3 → antes de la Fase 7.** Alta disponibilidad del Master: Master en espera con réplica, o elección automática de líder. Debe decir cómo proteger la clave de la CA. Se decide y documenta antes de implementar nada.
  - 24-12-2026, diseño **sin implementar**, con el orden y el modo manual aceptados: alta disponibilidad del Master. Opcional; reserva con cambio manual, que exige probar que el Master anterior está parado. La clave de la CA se queda fuera de la reserva; si la reserva no responde, el Master sigue y avisa. El envío del WAL de SQLite, del que depende, no está probado.

### Despliegue y versiones
- [x] **D1 → Fase 3.5.** Versión del protocolo negociada al conectar, compatible con la anterior y con un mensaje claro si no lo es.
- [x] **D2 → Fase 4.** Cada trabajo registra la versión de Fusion y del tipo de trabajo que lo procesó.
- [x] **D3 → Fase 5.** Modo drenar (`fusion nodes drain <nodo>`).
- [x] **D4 → Fase 6.** Versiones firmadas: el Master se actualiza solo desde GitHub (`fusion master auto-update on`) y actualiza los Workers de uno en uno (`fusion master update-workers`); `fusion worker rollback` vuelve a la anterior.

### Prioridades
- [x] **P1 → Fase 5.** `fusion job submit --priority` y cola ordenada por prioridad y antigüedad.
- [x] **P2 → Fase 5.** Expropiación: si no hay sitio para un trabajo urgente, se congelan los de menor prioridad y se reanudan después.

### Dashboard y acceso remoto
- [ ] **B1 → Fase 6.** Acceso remoto al dashboard solo por VPN (WireGuard o Tailscale), con autenticación y guía. Nunca expuesto directamente a internet.

### Eficiencia
- [x] **E1 → Fase 4.** Sobrecoste de Fusion por trabajo medido con `bench/overhead.sh`.
- [x] **E2 → Fase 5.** Uso real frente a presupuesto, tiempo en cola y trabajos por minuto (`fusion job stats`).

---

## Hitos

- **28-11-2026:** primer trabajo remoto entre dos equipos físicos.
- **01-12-2026:** emparejamiento con un código de 6 dígitos, sin escribir IPs, también por cable directo sin DHCP.
- **07-12-2026:** primer build repartido más rápido que en un solo equipo.
- **11-12-2026:** Blender repartido entre tres equipos.
- **15-12-2026:** primera versión publicada que se instala y se actualiza sola.
- **17-12-2026:** Ray y MPI repartidos con la versión publicada 0.1.4.

## Fuera del alcance (por diseño)

- Sumar RAM o VRAM de varios equipos en un único espacio.
- Mejorar los FPS de juegos usando otros ordenadores.
- Distribuir aplicaciones arbitrarias sin adaptación.
- Depender de la nube o de servidores externos.
