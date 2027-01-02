# Dashboard de Fusion

*English: [en/dashboard.md](en/dashboard.md)*

## 1. Qué es

La dashboard es la ventana visual de Fusion: cómo está el clúster, qué aporta cada equipo, cómo se reparten los trabajos y los builds y qué rendimiento saca el conjunto.

- Es una página web local que sirve el propio Master, con los mismos datos que usa la CLI.
- No tiene base de datos propia, no repite la lógica del Master y no decide nada.
- **Mira y, desde «Administrar equipos», gestiona:** cambiar el presupuesto de un equipo, lanzar las pruebas de rendimiento, emparejar, drenar, revocar, poner trabajos en cola… Cada acción llama a la misma función que la CLI.
- **Solo datos reales.** Lo que Fusion no mide se muestra como «sin datos», nunca como cero ni con valores inventados.

Se enciende con `fusion master start --dashboard` (o `fusion master install --dashboard`) y se abre en `http://127.0.0.1:50055` o con la aplicación **Fusion** (sección 9).

## 2. Arquitectura

```
Navegador ──HTTP──▶ Master (fusion master start --dashboard)
                     ├─ GET /            página (HTML, CSS y JS dentro del binario)
                     └─ /api/v1/...      JSON leído de:
                          ├─ la base de datos del Master (nodos, trabajos, registros)
                          ├─ el estado en memoria (latidos, unidades en vuelo, velocidades)
                          └─ un histórico corto en memoria (2 h por equipo)
```

- Servidor `hyper` (ya lo trae `tonic`), sin framework. El código está en `crates/fusion-master/src/dashboard.rs` y la página en `crates/fusion-master/src/dashboard/` (`index.html`, `app.css`, `app.js`), metida en el binario con `include_str!`. Sin npm ni paso de compilación.
- La página pregunta cada 2 s por lo que está en pantalla. Si la pestaña está oculta, deja de preguntar.
- **Datos en memoria del Master** (se pierden al reiniciarlo, y la página lo dice): el histórico de CPU, memoria, temperatura y carga de cada equipo (2 h, un punto cada 30 s) y los contadores de unidades de compilación por equipo.
- **No se mide:** GPU, disco, batería ni si el dueño está usando el equipo. Esas partes dicen «Fusion aún no mide esto».

## 3. Estilo

Estilo retro limpio, como las consolas de estación de trabajo de los 90, ordenado como una interfaz moderna:

- Cada bloque es una **ventana** con borde en relieve, barra de título y botón para plegarla (el navegador recuerda cuáles están plegadas). Sin botones falsos de cerrar.
- Tipografía pixelada **VT323** (licencia OFL, `vt323-OFL.txt`) dentro del binario; si no carga, la monoespaciada del sistema.
- **Sonidos** hechos en el navegador (Web Audio): clic, trabajo bien o mal, equipo que se conecta o se va, Master que deja de responder. En Ajustes: todos, solo avisos o apagados.
- Sin efectos CRT. Animaciones suaves y solo con datos reales; se respeta `prefers-reduced-motion`.

| Papel | Color | Uso |
|---|---|---|
| Fondo | `#0B1220` | Página y ventanas |
| Superficie | `#131F32` | Barra lateral, barras de título |
| Principal | `#2563EB` | Navegación activa, **presupuesto de Fusion** |
| Acento | `#22D3EE` | Conexiones, actividad, **uso real** |
| Bien | `#34D399` | Conectado, terminado, enlaces con tráfico |
| Aviso | `#FBBF24` | En pausa, drenado, reintentando |
| Error | `#F87171` | Desconectado, fallido |
| Apagado | `#94A3B8` | Texto secundario, **sin datos** (rayado) |
| Texto | `#E2E8F0` | Texto principal |

**Barras de recursos, igual en toda la página:** la pista gris es el equipo entero; el relleno es lo que usa el equipo (brillante lo que usa Fusion, apagado los programas del dueño); la **marca blanca** es el presupuesto de Fusion. «Uso del equipo» incluye los programas del dueño, así que puede superar el presupuesto. Un Worker sin cgroups no manda lo que usa Fusion: la barra queda de un color y pone «sin dato».

**Cambiar el presupuesto:** si el Worker se arrancó con `--allow-master-budget`, su marca blanca se arrastra (o se mueve con las flechas). Al soltarla, el Worker lo guarda como `fusion worker budget` y lo aplica en un segundo; nunca por encima del equipo, por debajo de 0,01 CPU y 64 MiB, ni por debajo de lo que ya usan sus trabajos. Sin ese permiso, la marca explica por qué no se mueve.

**Idioma:** inglés o español, según `fusion language` del Master, con un selector en Ajustes.

## 4. Secciones

Barra lateral con el nombre del Master y su estado, y nueve secciones. Cada vista tiene su dirección (`#/nodes/<id>`, `#/jobs/<id>`), así que los enlaces y el botón Atrás funcionan.

### 4.1 Resumen

1. **Seis cifras:** equipos conectados / emparejados; CPU y memoria (en uso / total, con el presupuesto como marca); trabajos en marcha; en cola; unidades de compilación en vuelo. Las que no tienen barra llevan una minigráfica de 2 h.
2. **Topología:** el Master en el centro y los Workers alrededor. Los enlaces se iluminan con tráfico real; grises si están parados, discontinuos si el equipo está desconectado, ámbar si está en pausa. Con el ratón encima se ven sus detalles; al pulsar se abre su ficha. Los equipos se pueden arrastrar y ordenar.
3. **Actividad reciente:** trabajos terminados, Workers que se conectan o se pausan, unidades fallidas.
4. **Reparto de recursos:** una fila por equipo con CPU y memoria.
5. **Rendimiento del clúster:** CPU y memoria de todo el clúster en los últimos 15 min.
6. **Builds y caché:** aciertos de la caché compartida y unidades por Worker, desde que arrancó el Master.

### 4.2 Equipos

- **Lista:** una tarjeta por equipo (también los revocados) con estado, último latido, CPU, memoria, temperatura, si compila unidades y sus barras.
- **Ficha:** hardware (también el nivel de instrucciones, de `x86-64-v1` a `x86-64-v4`, y cada gráfica con su fabricante, modelo, controlador y, en las AMD, su memoria; con la frase «Fusion aún no la usa»), trabajo y presupuesto, unidades compiladas y tiempo medio por unidad, red (latencia, interfaces, velocidades) y gráfica de CPU y memoria de 2 h.

### 4.3 Recursos

Ventana de 15 min, 1 h o 2 h. Gráficas de CPU y memoria (una línea por equipo: continua el equipo entero, punteada lo que usa Fusion, discontinua el presupuesto), temperatura y carga. Un equipo que no mandó nada deja un hueco, nunca un cero. GPU y Disco: «Fusion aún no mide esto».

**Lo que usa cada tipo de trabajo:** núcleos y memoria que usaron de verdad los trabajos de los últimos 30 días, y un consejo. Un trabajo enviado sin `--memory` ocupa un equipo entero aunque use poco; si el tipo deja libre más de la mitad de la CPU, el panel propone `--cpus` y `--memory` y cuántos cabrían a la vez. Es solo un consejo: Fusion no cambia nada por su cuenta, salvo en los trabajos enviados con `--cpus auto --memory auto` o, desde la línea de comandos, sin alguno de los dos ([planificador](planificador.md#límites-automáticos)). Los trabajos de menos de 0,2 s y los de equipos sin límites no se miden.

### 4.4 Trabajos

- **En marcha:** tipo, equipo, prioridad, tiempo frente al máximo, CPU y memoria aplicadas, y si está congelado.
- **Cola:** en el orden real de salida, con cuánto lleva esperando y por qué.
- **Quién corrió qué:** una calle por equipo con sus trabajos en el tiempo (30 min).
- **Últimos 30 minutos:** lo de `fusion job stats`.
- **Historial:** los últimos 100, con filtros.
- **Ficha de un trabajo:** lo de `fusion job show` y los últimos 64 KB de su salida (stderr en amarillo, mensajes del sistema en cian).

### 4.5 Builds y caché

Desde que arrancó el Master: qué equipos lanzaron unidades y qué Worker o la caché compartida las contestó (bandas más gruesas cuantas más unidades); por Worker, compiladas, errores, fallidas, tiempo medio, en vuelo y su calibración; y la caché compartida (entradas, tamaño, respuestas). La caché local de cada equipo no la ve el Master.

**Trabajo ya hecho:** por tipo de trabajo `cacheable`, los resultados guardados, los trabajos entregados sin volver a ejecutarlos, el tiempo que eso ahorró (la media de lo que tardaron las ejecuciones que dieron ese resultado) y cuántos de los últimos cálculos hechos por adelantado se usaron. Avisa si dos ejecuciones no coinciden o si el adelanto se ha parado porque se usaba poco.

### 4.6 Pruebas de rendimiento

- **Lanzar la prueba:** manda a cada Worker conectado y libre un trabajo `benchmark` (unos 20 s, dentro del presupuesto de Fusion): enteros y coma flotante en un hilo y en todos, copia y latencia de memoria, SHA-256, compresión zstd y escritura en disco.
- **Cada equipo ahora:** esperando y por qué, en marcha con su avance, terminada o fallida.
- **Comparar los equipos:** el último resultado de cada uno. Avisa si se mezclan binarios debug y release.
- **Todas las pruebas:** las últimas 100, guardadas como cualquier trabajo.

Todo Worker tiene la prueba, salvo que su `job-types.json` defina él mismo un tipo `benchmark`.

### 4.7 Registros

Lo último de la salida de todos los trabajos (hasta 64 KiB; como mucho 2 KiB por trabajo), agrupada por trabajo, con filtros por equipo, trabajo y flujo, y «Seguir el final». Los registros del propio Master y de los Workers no se muestran: están en `journalctl --user -u fusion-master` / `fusion-worker`.

### 4.8 Ajustes

- **Master:** nombre, versión, protocolo, tiempo en marcha, carpeta de datos, mDNS, puertos y huella de la CA.
- **Base de datos y copias:** tamaño, versión del esquema y últimas copias. Avisa si la última tiene más de un día.
- **Seguridad y acceso:** dónde escucha la dashboard, equipos emparejados y revocados, peticiones pendientes y equipos que pueden lanzar builds.
- **Esta página:** idioma, cada cuánto se actualiza, reloj de 24 o 12 h, sonidos, y dónde abrir la aplicación (sección 9). Se guarda en el navegador.

Esta pantalla solo mira: los cambios están en «Administrar equipos».

### 4.9 Administrar equipos

Seis pestañas (`#/admin/<pestaña>`) y una línea arriba con el resultado de la última acción.

- **Equipos:** una fila por equipo con apodo y nota, estado, versión frente a la del Master y qué puede hacer (compilar, congelar trabajos, cambiar su presupuesto, prueba de rendimiento, lanzar builds). Si un equipo devolvió un objeto malo al compilar, su estado lo dice y aparece el botón para dejar que vuelva a compilar. Acciones: drenar o dejar trabajar, permitir o quitar builds, probar su rendimiento, apodo y nota, revocar. Arriba: drenar todos, dejar trabajar a todos y copia de la base de datos.
- **Emparejar:** crear un código (1 a 60 min, con «Lo apruebo yo después» si se quiere), con los comandos para el equipo nuevo listos para copiar; peticiones pendientes con Aprobar y Rechazar; códigos recientes; y **Masters en la red** (como `fusion worker discover`).
- **Trabajos:** poner un trabajo en cola con lo mismo que `fusion job submit`, y los trabajos en marcha, en cola y recientes con Cancelar y Reintentar. La casilla «Fusion pone los límites» es `--cpus auto --memory auto` y viene marcada, como en la línea de comandos sin límites (desde la 0.1.9); también vale con un equipo elegido a mano. Desmarcada, se escriben los límites o el trabajo tiene el Worker entero.
- **Compilación y caché:** caché compartida y local con Vaciarla; paquetes de compilador con Quitar y Empaquetarlo (`fusion toolchain pack`); qué equipos pueden lanzar builds.
- **Copias:** hacer una copia ahora y ver todas. Restaurar no se hace desde la página (el Master tiene que estar parado): enseña el comando `fusion master restore` exacto.
- **Registro:** lo que se ha hecho desde la página (las últimas 60 acciones; se guardan 500). La CLI no escribe aquí.

**Revocar y olvidar** piden escribir el nombre real del equipo y hacen antes una copia de la base de datos (casilla marcada por defecto). Revocar no se deshace; olvidar borra sus trabajos y su salida, pero su identidad sigue rechazada.

**Apodo y nota:** el apodo (hasta 64 caracteres) sustituye al nombre en toda la página; la nota (hasta 500) solo se ve aquí. Se guardan en el Master (tabla `node_notes`) y no se mandan al Worker.

### 4.10 Aplicaciones

Dos pestañas (`#/apps/library` y `#/apps/detected`).

**Biblioteca.** Arriba, lo que Fusion ya sabe repartir entre equipos de verdad (Blender, Ray, MPI, C y C++, FFmpeg y zstd), con lo que necesita y sus límites: es información, no dice si lo tienes. Debajo, lo comprobado en tus equipos. Tus fichas de datos salen aquí solo si tienes alguna.

**Acelerar con Fusion en este equipo.** Una casilla en las tarjetas de Blender y de C y C++. Vale para el equipo donde está el Master y se deshace al desmarcarla.

- **Blender:** añade **Renderizar animación con Fusion** a su menú Render. F12 sigue igual.
- **VS Code:** los terminales nuevos compilan C y C++ con Fusion; se sigue escribiendo `make`. Añade una línea a sus ajustes y, al quitarla, el archivo queda byte a byte como estaba.
- **Límites:** solo GCC. El Blender de Flatpak o de Snap no vale. No se mira `XDG_CONFIG_HOME`. Si este equipo es mucho más rápido que los demás, la primera compilación tarda más (se les envía el compilador) y las siguientes van más o menos igual; lo que se nota es volver a compilar lo ya compilado.

**Detectadas.** Todas las aplicaciones de los equipos cuyo dueño las comparte: las de su menú, los juegos instalados de Steam y de Lutris y los programas de terminal que tienen entrada de menú. Se pueden buscar y filtrar por equipo y por tipo. La misma aplicación en varios equipos sale en una sola fila. Los juegos de Heroic y los programas sin entrada de menú no salen.

| Columna | Qué dice |
|---|---|
| **Qué hace Fusion** | Si la reparte entre equipos o solo la ayuda en el suyo, y qué hay encendido |
| **Equipos** | Dónde está instalada, quién ayuda ya con ella y quién podría |
| **Probar y elegir** | Los dos botones |

**Probar.** Si su dueño ha elegido **Verlas y usarlas** (sección 5), Fusion la abre; las de terminal, y las de un equipo que solo deja **Ver sus nombres** si están marcadas para tener el equipo libre, las abre quien esté allí. La observa desde fuera, como un monitor del sistema, 10 minutos como mucho o hasta pulsar **Ya está, enséñame el diagnóstico**. En partidas en línea no conviene: a un antitrampas puede no gustarle. Mira cada 100 ms, o más despacio para no gastar más de un 1 % de un núcleo, así que los programas muy cortos se le pueden escapar. El tiempo de la gráfica solo sale si su controlador lo dice (Intel y AMD sí; NVIDIA y nouveau no).

**Elegir.** Lo que se puede usar con esa aplicación en ese equipo. Todo se puede marcar y se aplica al momento; al lado pone **Recomendado**, **No recomendado** o **Pruébala para saberlo**, y por qué. Al desmarcarlo, todo vuelve como estaba. Va en tres bloques, siempre en este orden: **Entre tus equipos** (solo si la aplicación se puede repartir: Blender y VS Code), **En este equipo** (mientras está abierta) y **Para todos tus trabajos** (vale para todo Fusion, sale en todas). En Blender, **Guardar los fotogramas ya hechos** dice cuántos equipos que renderizan los guardan; no se marca aquí, sino en el panel de cada equipo («Ayudar con Blender»). **Adelantar fotogramas**, tras dos renders seguidos de una escena, renderiza el tramo siguiente. En el último bloque: **Límites automáticos** (apagado, un trabajo sin límites propios se lleva un equipo entero), **Guardar resultados de tus trabajos** (apagado, todo se calcula otra vez y no se adelanta nada) y **Adelantarse en tus trabajos** (todos los tipos que guardan resultados, no solo los que lo piden). Los tres últimos y «Adelantar fotogramas» se guardan en la base del Master.

| | Qué hace | Cuándo se nota |
|---|---|---|
| **Ir por delante y a toda velocidad (FCM)** | Los demás programas le ceden el procesador y, si el equipo está enchufado, su ajuste de energía pasa a máximo rendimiento mientras está abierta | El equipo no estaba a máxima velocidad, o hay otros programas trabajando |
| **Cargar por adelantado (Predictive Compute)** | Aprende qué archivos lee y los tiene en memoria antes de abrirla | El equipo pasa 2 s o más parado esperando al disco. En un SSD casi nunca |
| **Guardar los gráficos ya preparados (FCC)** | La caché de sombreadores de Mesa, y la de NVIDIA, pasa de 1 a 10 GB. Vale para todo el equipo, desde la próxima sesión | Está casi llena |
| **Dejarle el equipo libre** | Mientras está abierta, ese equipo no recibe trabajos nuevos | Es un juego o usa bastantes núcleos |
| **Blender, VS Code** | Las casillas de la Biblioteca, y compilar por adelantado ([compilacion-distribuida.md](compilacion-distribuida.md), sección 3.6) | Hay equipos que ayudan, o se compila C o C++ |

Un juego no se puede repartir entre equipos: cada fotograma depende del anterior. Lo medido el 25-12-2026 encendiendo y apagando la casilla, con SuperTuxKart 1.5 (carreras) y Xonotic 0.8.6 (disparos); dos veces cada caso en el IdeaPad y una en el T410:

| Equipo | Juego | Situación | Sin | Con «Ir por delante» |
|---|---|---|---|---|
| IdeaPad | SuperTuxKart | En modo ahorro | 64–65 FPS | 168–169 FPS |
| IdeaPad | SuperTuxKart, gráficos altos | En modo ahorro | 48–49 FPS | 77 FPS |
| IdeaPad | Xonotic | En modo ahorro | 170–171 FPS | 410–411 FPS |
| IdeaPad | SuperTuxKart | En modo equilibrado | 148 FPS | 166–168 FPS |
| IdeaPad | Xonotic | En modo equilibrado | 384 FPS | 410–412 FPS |
| IdeaPad | SuperTuxKart | Equilibrado y otro programa en todos los núcleos | 118 FPS; el 1 % peor, 73 | 119–122 FPS; el 1 % peor, 80–83 |
| IdeaPad | Xonotic | Equilibrado y otro programa en todos los núcleos | 293–305 FPS | 302–303 FPS: no se nota |
| T410 | SuperTuxKart | Otro programa en todos los núcleos | 25 FPS y 187 tirones | 33 FPS y 13 tirones |
| T410 | Xonotic | Otro programa en todos los núcleos | 63 FPS | 69 FPS |
| T410 | Los dos | Sin nada más en marcha | 35 y 68 FPS | Igual: manda la gráfica |
| ASUS (01-01-2027, 0.1.9) | SCP: Secret Laboratory (Steam, RTX 5050) | Equilibrado, partida con gente | 69 FPS; el 1 % peor, 18; 19 tirones de más de 100 ms | 62 FPS; el 1 % peor, 12; 34 tirones: **no concluyente**, una partida de cada (MangoHud, 60 s) |

Un tirón es una imagen que tarda más de 50 ms; esos números son de una carrera de 38 s. A toda velocidad el equipo se calienta más: el IdeaPad pasa de 41–56 a 61–68 °C. En el T410, con todos los núcleos ocupados, llegó a 100 °C con y sin Fusion. En el ASUS (Pop!_OS, system76-power) la casilla sí pone el procesador en rendimiento al abrir el juego y lo devuelve a equilibrado al cerrarlo (al abrirlo volvía 4 s a equilibrado, porque el primer lanzador de Steam acaba antes de que empiece el juego: desde entonces la velocidad se mantiene 15 s después de que el juego desaparezca, sin probar aún en el ASUS); allí el juego no iba limitado por la gráfica (42–46 % de uso), y en una partida de cada forma no se vio mejora: los FPS de una partida con gente cambian más que la diferencia.

Con los gráficos ya preparados y sin ellos, los FPS son iguales en el IdeaPad (SuperTuxKart, 164–168; Xonotic, 409–412): guardar más solo puede ayudar cuando la caché está casi llena, y eso no se ha medido. Cargar por adelantado no acortó la apertura de un juego de Steam en el SSD del T410 (13,5 y 14,1 s sin ella; 13,5 y 15,3 s con ella). El ajuste de energía se pide por la interfaz estándar `net.hadess.PowerProfiles`: probado con power-profiles-daemon; con el `system76-power` de Pop!_OS, sin probar. Donde no la hay (el T410), solo se cede el procesador.

Al repetir la prueba con algo encendido, sale una tabla con el antes y el ahora; solo vale si se ha hecho lo mismo las dos veces. Fusion no puede ver desde fuera si una aplicación va mal: si se nota algo raro, hay que apagarlo.

## 5. Panel del Worker

Cada Worker sirve su propio panel pequeño, solo para su equipo, encendido por defecto en `127.0.0.1:50056`:

```bash
fusion worker join … --dashboard=127.0.0.1:8080   # otra dirección (va tras =)
fusion worker join … --no-dashboard               # apagado
```

Sus ventanas, con el mismo estilo:

- **Estado:** nombre, ID, a qué Master está conectado y desde cuándo, si está en pausa y la versión. Botones **Pausar** y **Reanudar** (como `fusion worker pause|resume`).
- **Presupuesto para trabajos:** el de ahora, el de sus opciones, lo fijado y el tamaño del equipo. Se cambia aquí (como `fusion worker budget`). Dice si el Master también puede cambiarlo.
- **Sus últimos trabajos:** los 20 últimos desde que arrancó, con el final de su salida. Se pierden al reiniciar el Worker.
- **Tipos de trabajo:** lo que este equipo sabe hacer, como lo cuenta `fusion worker types`: cada tipo con «listo» o «NO FUNCIONA» y por qué. De cada ficha de su carpeta `types.d`, **Autorizar…** pide la ruta del programa, el tiempo máximo, las carpetas que puede leer y si no se le enseña nada más del sistema; enseña la orden entera y la huella antes de instalarla, igual que el terminal. **Quitar** saca la ficha y su autorización. Hay que reiniciar el Worker para que ofrezca lo nuevo. El panel no sube archivos: la ficha se deja en `types.d` desde el equipo.
- **Caché local de compilación:** dónde está, cuánto guarda, y Vaciarla.
- **Con qué ayuda este equipo:** dos casillas, **Ayudar con Blender** y **Ayudar a compilar** (C y C++). Al marcar una, Fusion comprueba antes que aquí puede funcionar (el programa y la caja) y, si no, dice por qué y no la marca. El Worker termina lo que esté haciendo, sin recibir trabajos nuevos, y se rearranca solo para aplicarlo. Al desmarcarla, se deshace. Solo la marca el dueño, en su equipo: el Master ve quién ayuda, pero no puede activarla. Lo que ya esté en `job-types.json` o en las opciones de arranque manda y se quita allí; si Blender está marcado y `job-types.json` tiene su propio `blender-render`, el Worker lo avisa al arrancar y en `fusion worker types` (desde el 01-01-2027), porque entonces la casilla no guarda resultados. El Blender de Flatpak o de Snap no sirve: no se puede ejecutar en la caja. Si Blender es una carpeta propia, como la de blender.org, la casilla guarda además sus resultados: un fotograma ya hecho con la misma escena sale de la caché al momento. Para eso Blender corre en una caja que solo ve su carpeta, y el Worker tarda unos segundos más en arrancar, porque toma la huella de esa carpeta.
- **Aplicaciones:** qué puede hacer el Master con ellas: **Apagado: no ver nada** (de fábrica), **Ver sus nombres** o **Verlas y usarlas**. Con lo último, quien lleva el Master puede abrir una de la lista, observarla y elegir lo que se marca aquí; no puede arrancar otra cosa ni ver ventanas o archivos. Debajo se eligen las mismas cuatro cosas de la sección 4.10 para cada aplicación, y **Encendido** dice cuáles están puestas de verdad. Para ir por delante, Fusion mueve la aplicación y lo que haya abierto a un grupo propio de systemd si no lo tiene (los juegos de Steam, lo lanzado desde un terminal) y le da diez veces más parte del procesador (`CPUWeight`). Todo termina al cerrarla, al desmarcarla o al parar el Worker. Si el Worker muere de golpe, el ajuste de energía vuelve solo y la parte del procesador dura hasta que se cierre la aplicación.
- **Cómo se arrancó:** el comando (sin el código de emparejamiento), la carpeta de datos y si acepta unidades de compilación.

Abajo en la barra lateral de los dos paneles, el selector **Panel** cambia entre el del Master y el del Worker si los dos están en marcha en este equipo.

## 6. API

Devuelve JSON. Un dato que no existe va como `null`, nunca como `0`.

| Ruta | Contenido |
|---|---|
| `GET /api/v1/overview` | Cifras del conjunto, equipos con estado y recursos, actividad en vuelo, últimos sucesos |
| `GET /api/v1/nodes/{id}` | Gráfica de 2 h de un equipo |
| `GET /api/v1/history` | Las últimas 2 h de cada equipo |
| `GET /api/v1/jobs` | Trabajos (en marcha, cola, últimos 100) y métricas de la última media hora |
| `GET /api/v1/jobs/{id}` | Detalle e intentos |
| `GET /api/v1/logs` | Lo último de la salida de todos los trabajos |
| `GET /api/v1/settings` | Datos de Ajustes |
| `GET /api/v1/benchmarks` | Pruebas de rendimiento y qué equipos la tienen |
| `POST /api/v1/benchmarks` | Lanza la prueba en los Workers libres |
| `GET /api/v1/admin` | Datos de Administrar equipos |
| `GET /api/v1/admin/caches` | Qué guardan la caché compartida y la local |
| `POST /api/v1/admin/{acción}` | `code`, `code-cancel`, `approve`, `reject`, `drain`, `build`, `compile-in`, `drain-all`, `revoke`, `forget`, `note`, `backup`, `benchmark`, `job-submit`, `job-cancel`, `job-retry`, `cache-clear`, `toolchain-pack`, `toolchain-remove`, `discover`, `app-check`, `app-check-stop`, `app-check-enough`, `app-look`, `app-use`, `accelerate`, `app-render`, `app-render-stop`, `app-sheet`, `app-sheet-stop` |
| `POST /api/v1/nodes/{id}/budget` | Nuevo presupuesto para un Worker que lo permite |
| `GET /api/v1/apps` | Biblioteca de aplicaciones, aplicaciones detectadas y fichas |
| `GET /api/v1/apps/check` | La prueba de una aplicación en marcha, o la última: cada equipo, cómo va y si los fotogramas coinciden |
| `GET /api/v1/apps/check/{id de trabajo}` | El fotograma (PNG) que dibujó ese equipo |
| `GET /api/v1/apps/render` | La animación lanzada desde el panel, en marcha o la última: fotogramas hechos, qué hace cada equipo y dónde se guardan |
| `GET /api/v1/apps/render/{SHA-256}` | El último fotograma de un equipo, solo los que enseña la página |
| `GET /api/v1/apps/scenes` | Los `.blend` de la carpeta personal (sin carpetas ocultas), para elegir uno |
| `GET /api/v1/apps/sheet-run` | La ficha lanzada desde el panel, en marcha o la última: trozos hechos, qué equipo ha hecho cada uno y dónde se guarda |
| `GET /api/v1/apps/sheet/{SHA-256}` | El archivo de una ficha guardada, para que un dueño la autorice en su equipo |
| `GET /api/v1/usage` | CPU y memoria usadas por tipo de trabajo (30 días) y límites aconsejados |
| `GET /api/v1/reuse` | Resultados reutilizados y cálculos adelantados, por tipo de trabajo |
| `GET /api/v1/panels` | Si el panel del Worker de este equipo está en marcha |

El panel del Worker sirve `GET /api/v1/worker`, `GET /api/v1/worker/cache`, `GET /api/v1/worker/types`, `GET /api/v1/panels` y `POST /api/v1/worker/{acción}` (`pause`, `resume`, `budget`, `budget-reset`, `cache-clear`, `type-look`, `type-allow`, `type-remove`, `help`, `unhelp`, `apps-off`, `apps-see`, `apps-use`, y `room`, `prefer`, `ahead`, `shaders` con sus contrarias `unroom`, `unprefer`, `unahead`, `unshaders`).

## 7. Seguridad

- **Apagada por defecto** en el Master; con `--dashboard`, en `127.0.0.1:50055`. El panel del Worker escucha solo en `127.0.0.1` o `[::1]`.
- **Solo local.** Todavía no hay acceso desde otro equipo (llegará con token y guía de VPN; nunca abierto a internet).
- **Contra el *DNS rebinding*:** se rechaza toda petición cuyo `Host` no sea la dirección donde escucha.
- **Cabeceras:** `Content-Security-Policy: default-src 'self'`, `X-Frame-Options: DENY`, `Referrer-Policy: no-referrer`, `Cache-Control: no-store` en la API.
- **`POST`** solo en las rutas de acciones, con cuerpo pequeño (16 KiB en el Master, 4 KiB en el Worker). Contra CSRF: solo `Content-Type: application/json`, y `Origin` / `Sec-Fetch-Site` tienen que ser esta misma página.
- **Sin secretos en la API:** ni claves, ni certificados. La excepción es el código de emparejamiento activo, que se enseña a propósito (dura minutos y se usa una vez).
- **Ojo en un equipo con varios usuarios:** sin token, cualquier usuario del equipo puede abrir `127.0.0.1:50055` y crear códigos, aprobar, drenar o revocar, o pausar el Worker desde su panel. También puede ver los nombres de tus `.blend`, mandar a repartir uno, y lanzar una ficha guardada con cualquier archivo tuyo y guardar el resultado en tus carpetas; encender o apagar lo que acelera Blender y VS Code, que se escribe en sus ajustes; y abrir aplicaciones en los equipos cuyo dueño eligió **Verlas y usarlas**. En un equipo compartido, no enciendas `--dashboard`.

## 8. Móvil

Por debajo de 960 px de ancho, la barra lateral pasa arriba, las tarjetas a una columna y las tablas a filas apiladas. Todo se puede tocar con el dedo (mínimo 44 px) y usar con teclado (foco visible, contraste AA). Probado el 31-12-2026 en un Android con Chrome (392 px de ancho, de pie y girado), incluido arrastrar el presupuesto. Falta probarlo en un iPhone. El panel solo escucha en su propio equipo: para esa prueba se usó una puerta temporal, que no forma parte de Fusion.

## 9. Aplicación de escritorio (`fusion-app`)

`fusion-app` ([apps/fusion-app](../apps/fusion-app)) abre una ventana «Fusion» con esta misma página dentro (WebKitGTK, con `wry` y `tao`). Se instala con el paquete, con su icono y su entrada en el menú.

- Al abrirse pregunta dónde mostrar el panel: en la ventana (unos 500 MB de memoria, por WebKit) o en el navegador de siempre (una pestaña más). La elección se puede guardar (`~/.config/fusion/open-in`) y se cambia en Ajustes.
- Busca la dashboard del Master de este equipo (`127.0.0.1:50055`) y, si no hay, el panel del Worker (`127.0.0.1:50056`). `fusion-app URL` abre otra dirección. Si no contesta ninguno, dice cómo encenderlo y sigue buscando.
- Mientras espera, lista los Masters que ve en la red local (mDNS). Con el código de `fusion master pair` y el botón **Unirse**, une este equipo como Worker (`fusion worker join --code`) y lo deja como servicio (`fusion worker install`), sin terminal. Hecho el 22-12-2026; falta probarlo en un equipo limpio.
- Compilarla aparte: `cd apps/fusion-app && cargo build --release` (necesita `libwebkit2gtk-4.1-dev`). `fusion` y los Workers sin escritorio no la necesitan.

## 10. Pendiente

1. Acceso remoto con token y guía de VPN.
2. Registros del Master y los Workers en la página (desde el journal de systemd).
3. GPU, disco, batería y uso del dueño en la telemetría (GPU en la Fase 8).
4. Historial de builds guardado y velocidad aprendida por el planificador.
5. Pedir solo la salida nueva de los trabajos, en vez de todo cada vez.
6. Tema claro.
