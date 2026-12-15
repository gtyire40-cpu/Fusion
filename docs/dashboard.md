# Dashboard de Fusion: diseño

*Estado (14-12-2026): hecho y en uso.* Las nueve secciones, Administrar equipos, el panel de cada Worker y la aplicación de escritorio `fusion-app` (sección 8b), que se instala con el paquete. Falta: probarlo en el móvil, el acceso remoto (B1) y más tests. Este documento empezó como diseño (08-12-2026); las secciones describen lo que hay. Versión en inglés: [docs/en/dashboard.md](en/dashboard.md).*

## 1. Qué es y qué no es

La dashboard es la ventana visual de Fusion: al abrirla se entiende cómo está el clúster, qué aporta cada equipo, cómo se reparten los trabajos y los builds y qué rendimiento saca el conjunto.

- **Es** una página web local que sirve el propio Master, con los mismos datos que ya usa la CLI.
- **No es** un proyecto aparte: no tiene base de datos propia, no repite la lógica del Master y no decide nada.
- **Mira y, desde «Administrar equipos», gestiona.** Las acciones son cambiar el presupuesto de Fusion de un equipo arrastrando su marca blanca (solo en los Workers que lo permiten), lanzar las pruebas de rendimiento y administrar los equipos (sección 5.9). Cada acción llama a la misma función que la CLI. Cancelar trabajos y la pausa remota siguen en la CLI.
- **Solo datos reales.** Lo que Fusion no mide se muestra como "sin datos", nunca como cero ni con valores inventados.

Referencias de estilo (inspiración, no copia): la organización de **Nomad** y **Proxmox** (nodos, trabajos, asignaciones, todo desde un panel), las gráficas en directo de **Netdata** y el acabado de **Linear** (jerarquía y orden), vestidas con un estilo retro propio (sección 3).

## 2. Arquitectura

```
Navegador ──HTTP──▶ Master (fusion master start --dashboard)
                     ├─ GET /            página (HTML, CSS y JS dentro del binario)
                     └─ GET /api/v1/...  JSON leído de:
                          ├─ la base de datos del Master (nodos, trabajos, registros)
                          ├─ el estado en memoria (latidos, unidades en vuelo, velocidades)
                          └─ un histórico corto en memoria (nuevo, ver 2.3)
```

### 2.1 Servidor: `hyper`, sin `axum`

Comprobado el 08-12-2026: `hyper` 1.x ya se compila dentro de Fusion (lo trae `tonic`) con las funciones `server`, `http1` y `http2`, y `hyper-util` con `server-auto` y `tokio`. Para servir la página y la API solo hay que declarar como dependencias directas de `fusion-master` dos crates que **ya están en `Cargo.lock`**: `hyper` y `http-body-util`. No entra ningún crate nuevo. `axum` no hace falta: son unas 12 rutas GET fijas, que caben en un `match` sobre la ruta.

El código va en `crates/fusion-master/src/dashboard.rs` y los ficheros de la página en `crates/fusion-master/src/dashboard/` (`index.html`, `app.css`, `app.js`), metidos en el binario con `include_str!`. Sin framework, sin npm y sin paso de compilación: el `.deb` sigue siendo un solo binario.

### 2.2 Actualización

La página pregunta cada 2 s por lo que se ve en pantalla (`/api/v1/overview` en Resumen, `/api/v1/jobs` en Trabajos…). Los registros se piden enteros cada vez (lo último, hasta 64 KiB); pedir solo lo nuevo queda pendiente. Si la pestaña está oculta deja de preguntar. *Server-Sent Events* queda para más adelante, si el sondeo resulta caro (no lo será con pocos equipos).

### 2.3 Lo que falta en el Master (y es poco)

| Dato | Hoy | Qué hace falta |
|---|---|---|
| CPU, memoria, temperatura y carga de cada equipo | El Worker lo manda cada 3 s (los antiguos, cada 10 o 30 s); el Master guarda **solo el último** | Un histórico **en memoria**: las últimas 2 h por equipo (240 puntos). Se pierde al reiniciar el Master, y la página lo dice |
| Unidades de compilación por equipo | El Master las reparte pero no las cuenta | Contadores en memoria por equipo desde que arrancó el Master: enviadas, bien, fallidas, devueltas, tiempo total |
| Unidades en vuelo y velocidad aprendida | En el planificador (`placement.rs`) | Solo leerlas |
| Caché compartida del Master | En `shared-cache/` | Leer entradas y tamaño (como `fusion cache stats`) |
| Trabajos, cola, historial, registros, métricas E2 | En la base de datos | Solo leerlos (las mismas consultas que `fusion job list/show/logs/stats`) |

Nada de esto cambia el protocolo ni la base de datos, así que los Workers ya emparejados siguen igual.

### 2.4 Lo que Fusion no mide hoy

GPU, disco, batería e inactividad del dueño (IdleHint) **no se miden**. Las secciones que los necesitan aparecen con un aviso claro ("Fusion aún no mide la GPU de los equipos") y entran en lo de más adelante (sección 9). Tampoco hay registros del Master ni de los Workers guardados: hoy van a la terminal o al journal. En la primera versión, Registros muestra los de los trabajos.

## 3. Identidad visual: estilo retro

**Un solo estilo, retro** (decidido el 08-12-2026 sobre tres borradores hechos con ChatGPT). Recuerda a las consolas de estación de trabajo de los 90: paneles como ventanas con borde marcado, texto monoespaciado y colores vivos sobre fondo oscuro. Es «retro limpio»: tiene el aire de una terminal clásica, pero la información se ordena con la jerarquía y el espacio de una interfaz moderna.

**Lo que se toma del retro:**
- Cada bloque es una **ventana**: borde de 2 px con un filo claro arriba y a la izquierda y uno oscuro abajo y a la derecha, para dar relieve, y una **barra de título** con icono y nombre. **Sin botones falsos** de minimizar, maximizar o cerrar: dentro del navegador no harían nada.
- Esquinas rectas (radio 0–2 px), sin sombras difuminadas.
- **Tipografía pixelada VT323** (licencia OFL, incluida como `vt323-OFL.txt`), un recorte latino de 16 KB metido en el binario; no se descarga nada de fuera. Si no carga, se usa la monoespaciada del sistema.
- **Sonidos:** pitidos de onda cuadrada hechos en el navegador (Web Audio, sin archivos): un clic al pulsar, otro al plegar, un acorde cuando acaba bien un trabajo, un zumbido grave si falla, dos notas cuando un equipo se conecta o se va, y una bajada o subida si el Master deja de responder o vuelve. En Ajustes: todos, solo avisos o apagados. El navegador no suena hasta que se toca la página.
- **Ventanas plegables:** cada ventana tiene un botón para plegarla; el navegador recuerda cuáles están plegadas.
- **Barras de reparto:** la barra entera es el equipo; el relleno es lo que usa el equipo: brillante lo que usa Fusion (Worker, trabajos y unidades, medido en su cgroup y enviado en cada latido), apagado los otros programas del dueño; la marca blanca es el presupuesto de Fusion. Debajo se dice "De ello, Fusion X, tus programas Y". Un Worker antiguo o sin cgroups no manda ese dato: la barra queda de un solo color y pone "sin dato".
- **Cambiar el presupuesto:** en las barras de cada equipo (Equipos, su ficha y «Reparto de recursos») la marca blanca se arrastra, o se mueve con las flechas, si su Worker se arrancó con `--allow-master-budget`. Al soltarla, el Master se la manda al Worker, que la escribe en su archivo `budget` (como `fusion worker budget`, así que sigue tras reiniciar) y la aplica en un segundo; nunca por encima del equipo ni por debajo de 0,01 CPU y 64 MiB, y no si los trabajos en marcha ya usan más memoria. Sin ese permiso la marca no se mueve y, con el ratón encima, explica por qué. Las marcas de las tarjetas del Resumen son la suma de todos y solo se miran.
- Las cifras grandes van en el color de su dato (verde si todo va bien, azul o cian para recursos).
- Las barras son macizas, con un fondo gris de pista; las minigráficas de las tarjetas, columnas en escalón en lugar de curvas.
- Una rejilla tenue de fondo en la topología y en las gráficas.

**Lo que no se toma:** efectos de pantalla CRT (líneas de barrido, parpadeo, curvatura) que cansan la vista y empeoran el contraste.

| Papel | Color | Uso |
|---|---|---|
| Fondo | `#0B1220` | Página y fondo de las ventanas |
| Superficie | `#131F32` | Barra lateral, barras de título |
| Filo claro | `#2B3F5C` | Borde superior e izquierdo de las ventanas |
| Filo oscuro | `#060A12` | Borde inferior y derecho |
| Principal | `#2563EB` | Azul eléctrico: navegación activa, **presupuesto de Fusion** |
| Acento | `#22D3EE` | Cian: conexiones, actividad, **uso real** |
| Bien | `#34D399` | Conectado, terminado, enlaces con tráfico en la topología |
| Aviso | `#FBBF24` | En pausa, drenado, reintentando |
| Error | `#F87171` | Desconectado, fallido |
| Apagado | `#94A3B8` | Texto secundario, **sin datos** (rayado) |
| Texto | `#E2E8F0` | Texto principal |

- **Animaciones sutiles y solo con datos reales:** un enlace de la topología se ilumina cuando por él van unidades o trabajos de verdad; las barras pasan de un valor a otro en 300 ms. Se respeta `prefers-reduced-motion`.
- **Las tres capas de recursos, siempre igual en toda la página:**
  - **capacidad física:** la pista gris (lo que tiene el equipo);
  - **presupuesto de Fusion:** azul (lo que Fusion puede usar);
  - **uso real del equipo:** cian;
  - **sin datos:** rayado gris diagonal con el texto «sin datos».
- **«Uso real» es el del equipo entero**, con los programas del dueño incluidos, porque es lo que mide la telemetría. Por eso puede superar el presupuesto de Fusion. La página lo llama «uso del equipo», nunca «uso de Fusion». Lo que usan los trabajos de Fusion (métricas E2) se muestra aparte, en Trabajos.
- **Coherencia:** el punto de estado, el color del nodo y el texto de un equipo dicen siempre lo mismo. Un equipo en pausa es ámbar en todas partes.
- **Idioma:** los textos de la página en inglés y español, según el idioma guardado del Master (`fusion language`), con un selector en Ajustes.

## 4. Navegación

Barra lateral fija en escritorio, con el nombre del Master arriba y su estado (puntito verde y "hace 2 s"). Las dos propuestas se juntan en **nueve secciones**: las de recursos y las de builds se agrupan porque comparten datos, y cada una tiene pestañas internas.

1. **Resumen** (Overview), la pantalla inicial
2. **Equipos** (Nodes)
3. **Administrar equipos** (Manage machines)
4. **Recursos** (pestañas CPU · Memoria · GPU · Disco)
5. **Trabajos** (pestañas En marcha · Cola · Historial · Planificador)
6. **Builds y caché** (pestañas Builds · Caché)
7. **Pruebas de rendimiento** (Benchmarks)
8. **Registros** (Logs)
9. **Ajustes** (Settings)

Cada vista tiene su dirección (`#/nodes/<id>`, `#/jobs/<id>`), así que se puede guardar o compartir un enlace y el botón Atrás funciona.

## 5. Pantallas

En cada pantalla: **qué se ve**, **de dónde sale** y si está en la **v1**.

### 5.1 Resumen

Se entiende el clúster de un vistazo. Distribución del borrador retro elegido, de arriba abajo:

1. **Fila de seis cifras**, cada una en su ventana pequeña:
   - equipos conectados / emparejados;
   - CPU (núcleos en uso / núcleos de los equipos enteros), con una barra y el presupuesto de Fusion como marca blanca, dicho aparte;
   - memoria (en uso / total), igual;
   - trabajos en marcha;
   - en cola;
   - unidades de compilación en vuelo.

   Las cifras sin barra llevan una minigráfica en escalón de las últimas 2 h, si hay histórico. Una tendencia («+1», «−12 %») solo se muestra si sale de ese histórico.
2. **Topología del clúster** (izquierda, la ventana más grande):
   - el Master arriba en el centro y los Workers alrededor, sobre una rejilla tenue;
   - cada equipo, un icono enmarcado con su nombre, su punto de estado y «CPU 62 %»;
   - los enlaces al Master muestran la actividad real: verdes y gruesos con tráfico, con un resplandor suave (como en el primer borrador); grises y finos si están parados; discontinuos si el equipo está desconectado; ámbar si está en pausa;
   - al pulsar un equipo se abre su ficha;
   - con el ratón encima (o con el foco del teclado) sale un recuadro con sus detalles: estado, último latido, CPU, memoria, lo que usa Fusion, temperatura, unidades y trabajos, y si compila unidades;
   - los equipos y el Master se pueden arrastrar (o mover con las flechas del teclado); el navegador recuerda dónde quedaron;
   - «Orden» los coloca según se emparejaron, por nombre o por estado, y «Volver a colocar» deshace lo arrastrado.
3. **Actividad reciente** (derecha): los últimos sucesos reales con hora, punto de color y texto (trabajo terminado, Worker conectado o en pausa, unidad fallida), con barra de desplazamiento.
4. **Reparto de recursos** (abajo a la izquierda): una tabla con una fila por equipo y dos columnas, CPU y memoria, cada una con «presupuesto / uso del equipo» y su barra de tres capas.
5. **Rendimiento del clúster** (abajo a la derecha): CPU y memoria de todo el clúster en los últimos 15 min (del histórico en memoria).
6. **Builds y caché** (debajo, ancho completo; tomada del segundo borrador): aciertos de la caché compartida en un anillo, unidades totales, desde la caché y compiladas, y unidades por Worker en columnas. Todo desde que arrancó el Master, y la ventana lo dice.

Fuente: `/api/v1/overview`. **v1: sí.** Los sucesos salen de los trabajos y de los cambios de estado de los nodos que ve el Master.

### 5.2 Equipos

Hecho.

- **Lista:** una tarjeta por equipo (los revocados también), con estado (conectado, desconectado, en pausa, drenado, revocado), último latido, arquitectura, CPU, núcleos e hilos, memoria, temperatura, si compila unidades y cuántas a la vez, y las barras de uso y presupuesto. El botón "Abrir su ficha" lleva a `#/nodes/<id>`.
- **Ficha de un equipo:**
  - Hardware: fabricante, modelo, arquitectura, núcleos e hilos, frecuencia máxima, memoria total, en uso y disponible, temperatura y la edad de esos datos.
  - Trabajo y presupuesto: estado, protocolo, trabajos y unidades ahora, unidades compiladas, errores, tiempo medio por unidad, ID y las barras.
  - Red: latencia al Master, IP principal y cada interfaz (tipo, velocidad, direcciones, si está apagada).
  - Gráfica de CPU y memoria de las últimas 2 h (en memoria del Master, se pierde al reiniciarlo).

Fuente: tabla `nodes` (última telemetría), latidos, contadores de unidades del Master y `/api/v1/nodes/{id}` para la gráfica.

*Pendiente:* la velocidad aprendida por el planificador. Depende del compilador y vive dentro del planificador; de momento se muestra el tiempo medio por unidad.

### 5.3 Recursos

Hecho.

- **Ventana:** 15 min, 1 h o 2 h (la página la recuerda). Un punto cada 30 s, guardado 2 h en la memoria del Master; se pierde al reiniciarlo, y la página lo dice.
- **CPU (núcleos en uso)** y **Memoria (GiB en uso):** una línea por equipo, cada uno con su color. Continua: lo que usa el equipo entero. Punteada: lo que usa Fusion (si el Worker lo manda). Discontinua: el presupuesto de Fusion. El eje llega al equipo más grande, y la leyenda dice el último valor de cada uno.
- **Temperatura (°C)** y **Carga media (1 min):** una línea por equipo. Si ningún equipo manda el dato, lo dice.
- **GPU** y **Disco:** "Fusion aún no mide esto", con una línea de por qué.
- Un equipo que no mandó nada deja un hueco en su línea, nunca un cero.

Fuente: `/api/v1/history` (el histórico en memoria, 2.3) y `/api/v1/overview` para nombres, hilos y memoria total.

### 5.4 Trabajos

Hecho (`/api/v1/jobs` y `/api/v1/jobs/{id}`).

- **En marcha:** una fila por trabajo con tipo, equipo, prioridad, tiempo en marcha frente al máximo (con barra), CPU y memoria aplicadas y estado ("congelado" si lo expropió uno más prioritario, "cancelación pedida").
- **Cola:** en el orden real de salida (prioridad y antigüedad), con cuánto lleva esperando y por qué: el texto que guarda el Master, el equipo en pausa o drenado, o cuándo es el siguiente intento.
- **Quién corrió qué:** una calle por equipo con sus trabajos como bloques en el tiempo (últimos 30 min). Azul en marcha, verde bien, rojo mal, violeta congelado.
- **Últimos 30 minutos:** las métricas E2 de `fusion job stats`: terminados y cómo, por minuto, tiempo en cola (mediana, 95 %, máximo) y por Worker la CPU usada frente a la reservada.
- **Historial:** los últimos 100 trabajos terminados, con filtro por estado, tipo y equipo.
- **Ficha de un trabajo** (`#/jobs/<id>`): lo que da `fusion job show` (argumentos, intentos, reintentar si, tiempos, código de salida, mensaje, por qué ese equipo, recursos pedidos, aplicados y usados, requisitos) y los últimos 64 KB de su salida, con stderr en amarillo y los mensajes del sistema en cian. Si la salida es más larga, da el comando para verla entera.

*Pendiente:* el texto de "por qué espera" lo guarda el Master en inglés; la página lo muestra tal cual.

### 5.5 Builds y caché

Hecho, desde que arrancó el Master (los contadores viven en su memoria).

- **A dónde fueron las unidades:** a la izquierda, los equipos que lanzan builds (el propio Master incluido) con las unidades que pidieron; en el centro, el Master; a la derecha, cada Worker con las unidades que contestó (compiladas y fallidas) y la caché compartida con las que contestó ella. Las bandas son más gruesas cuantas más unidades pasaron. Lo que falta a la derecha se compiló en el equipo que lanzó la build.
- **Cada Worker:** compiladas, errores de código, fallidas, tiempo medio, en vuelo ahora y su calibración (los segundos de la unidad de prueba con el compilador más rápido visto, y el ID corto del paquete).
- **Caché compartida:** entradas, tamaño, respuestas desde el arranque, cuándo se contaron las entradas (una vez por minuto) y unidades pedidas en total. La caché local de cada equipo no la ve el Master, y se dice.

Fuente: `/api/v1/overview` (`launchers`, `units`, `calibrations` y `cache` de cada equipo). *Pendiente:* qué Worker recibió las unidades de qué equipo (hoy se cuentan por separado), la velocidad aprendida por el planificador y el historial de builds pasados.

### 5.6 Pruebas de rendimiento

Hecho.

- **Lanzar la prueba en todos los equipos:** manda a cada Worker conectado que la tenga (y no la esté haciendo ya) un trabajo normal del tipo `benchmark`. Son pruebas del propio binario de Fusion, unos 20 s, 2 s cada una: enteros y coma flotante en un hilo y en todos (M op/s), copia de memoria en bloques de 64 MiB (GB/s), latencia de memoria siguiendo un ciclo aleatorio de 16 MiB (ns; menos es mejor), SHA-256 y compresión zstd de nivel 3 en un hilo (MB/s, cargas parecidas a las de la caché de builds) y escritura de 128 MiB en la carpeta del trabajo, sincronizada con el disco (MB/s; la lectura no se mide porque saldría de la caché del sistema). La versión 2 añadió todas menos las tres primeras; los resultados de la versión 1 no las tienen y la página lo dice. Corre dentro de los límites del trabajo (el presupuesto de Fusion), así que mide lo que Fusion saca del equipo. Todo Worker la tiene salvo que su `job-types.json` defina él mismo un tipo `benchmark`; los Workers antiguos no, y la página dice cuáles.
- **Cada equipo ahora:** en qué está la prueba en cada equipo, al momento: esperando y por qué (en pausa, drenado, otro trabajo en marcha, su turno), enviada, ejecutándose con la prueba en que va (por ejemplo «SHA-256 (7/9)») y una barra de avance, terminada (hora y duración) o fallida con el motivo; también los desconectados y los que no tienen la prueba.
- **Comparar los equipos:** el último resultado de cada uno, con una barra por medida (millones de operaciones por segundo y GB/s). Avisa si se mezclan resultados de binarios debug y release, porque el debug es varias veces más lento.
- **Todas las pruebas:** las últimas 100, con hora, equipo, estado, resultados y enlace a su trabajo. Se guardan como cualquier trabajo, así que se ve si un equipo va más lento que antes.

Fuente: `/api/v1/benchmarks` (los trabajos `benchmark` y la línea `FUSION_BENCHMARK {...}` de su salida) y `POST /api/v1/benchmarks`.

### 5.7 Registros

Hecho.

- **Salida de los trabajos:** lo último de la salida de todos los trabajos (hasta 64 KiB y 500 trozos; como mucho 2 KiB de cada trabajo, para que uno que escribe mucho no tape a los demás, con un aviso de que el resto está en su ficha), agrupada por trabajo aunque varios escriban a la vez, con una cabecera por trabajo (enlace a su ficha, tipo, equipo y hora de su última salida); el que escribió último queda al final. Filtros por equipo, trabajo y flujo (normal, errores, de Fusion) y "Seguir el final", que baja solo al final en cada actualización.
- **Registros del Master y los Workers:** todavía no se guardan; la página lo dice. Se leerán del journal de systemd cuando llegue el `.deb`.

Fuente: `/api/v1/logs`. *Pendiente:* pedir solo lo nuevo (`?after=`) en vez de todo cada vez, y filtrar en el Master para ver trabajos antiguos que ya no caben.

### 5.8 Ajustes

Hecho. Cuatro ventanas:

- **Master:** nombre, versión, protocolo, tiempo en marcha, carpeta de datos, mDNS, los puertos que escucha de verdad y la huella de la CA.
- **Base de datos y copias:** tamaño, versión del esquema, las últimas 10 copias y el comando `fusion master backup`. Avisa si la última copia tiene más de un día.
- **Seguridad y acceso:** dónde escucha la dashboard, los nombres que acepta, equipos emparejados y revocados, peticiones pendientes (con el comando para aprobarlas) y equipos que pueden lanzar builds.
- **Esta página:** idioma (el del Master, español o inglés), cada cuánto se actualiza (2, 5 o 10 s, o en pausa), reloj de 24 o 12 horas, sonidos (todos, solo avisos o apagados) y un botón para desplegar todas las ventanas. Se guarda en el navegador (`localStorage`).

**Solo mirar:** nada de esta pantalla cambia el clúster; los cambios están en «Administrar equipos» (5.9).

### 5.9 Administrar equipos

Hecho. Seis pestañas (`#/admin/<pestaña>`, así que Atrás y los marcadores funcionan) y una línea arriba que dice qué hizo la última acción; se borra sola a los 15 s. Las pestañas Emparejar y Trabajos llevan el número de peticiones pendientes y de trabajos sin terminar.

- **Equipos:** la tabla de equipos y los revocados (abajo).
- **Emparejar:** código, peticiones pendientes, códigos recientes y **Masters en la red**, que escucha 3 s los Masters anunciados por mDNS (como `fusion worker discover`) y marca este.
- **Trabajos:** **Poner un trabajo en cola** con lo mismo que `fusion job submit`: tipo (los que anuncian los Workers conectados, con su tiempo máximo y si no es seguro repetirlo), equipo o «que elija el Master», argumentos (uno por línea, sin pasar por ninguna shell), tiempo máximo, prioridad, reintentos y sus causas, y, plegados, límites de CPU y memoria y requisitos mínimos. Al lado, los trabajos en marcha, en cola y recientes (60) con **Cancelar** (`fusion job cancel`) o **Reintentar** (`fusion job retry`) y enlace a su ficha.
- **Compilación y caché:** la caché compartida del Master y la caché local del usuario de este equipo (dónde, unidades, tamaño; se cuentan al abrir la pestaña y cada 30 s como mucho), cada una con **Vaciarla** (pregunta antes); los paquetes de compilador (`fusion toolchain list`) con **Quitar**, y **Empaquetarlo** para el compilador que escribas (`fusion toolchain pack`, gcc por defecto); y qué equipos pueden lanzar builds, con botón para quitarles el permiso.
- **Copias:** hacer copia ahora y todas las copias con fecha y tamaño. **Restaurar…** no restaura desde la página (el Master tiene que estar parado): enseña los pasos y el comando `fusion master restore` exacto, con su `--data-dir`, para copiarlo.
- **Registro:** lo que se ha hecho desde la página, filtrable por pestaña y por equipo.

Las ventanas:

- **Añadir un equipo:** crea un código de emparejamiento (vale 1, 5, 10, 30 o 60 minutos; casilla «Lo apruebo yo después» para que el equipo espere aprobación). Lo enseña en grande con botón de copiar, la cuenta atrás y los intentos que quedan, y los comandos para el equipo nuevo con botón de copiar: `fusion worker join --code X` (encuentra al Master por mDNS, si anuncia) y `fusion worker join <IP> --code X` con cada dirección de este Master (sin las de enlace local IPv6). Si el puerto de códigos no es el de siempre, añade `--code-port`. Botón para cancelar el código. Es lo mismo que `fusion master pair`: un código a la vez, un uso, 3 intentos.
- **Esperando aprobación:** las peticiones pendientes con su ID completo (el que el Worker enseña al unirse), con Aprobar y Rechazar (rechazar pregunta antes).
- **Equipos emparejados:** una fila por equipo con su apodo y nota, estado (conectado o visto hace…, en pausa, drenado, trabajos en marcha), versión de Fusion comparada con la del Master, y qué puede hacer: compilar y cuántas unidades a la vez (o por qué no), congelar trabajos (cgroups), cambiar su presupuesto desde la página, si tiene la prueba de rendimiento y si puede lanzar builds. Acciones por equipo: drenar o dejar trabajar, permitir o quitar builds, probar su rendimiento (solo ese equipo), apodo y nota, y revocar. Arriba: drenar todos (pregunta antes), dejar trabajar a todos y hacer una copia de la base de datos ahora (`panel-<hora>.sqlite3` en la carpeta de copias).
- **Revocados:** cada equipo revocado con la fecha y el botón Olvidar; los ya olvidados dicen «olvidado, sigue rechazado».
- **Códigos recientes:** los últimos 10, con hora, hasta cuándo valían y cómo acabaron (usado por quién, caducado, sin intentos, reemplazado, cancelado).
- **Lo que se ha hecho desde esta página:** las últimas 60 acciones (se guardan 500) con hora, icono y equipo. La CLI no escribe aquí.

**Revocar y olvidar** abren un diálogo: hay que escribir el nombre real del equipo (no el apodo) para que el botón funcione, y la casilla «Hacer antes una copia de la base de datos» viene marcada (`panel-revoke-…` o `panel-forget-…`). Revocar no se puede deshacer; olvidar borra sus trabajos y su salida, pero la revocación se queda para que su identidad siga rechazada.

**Apodo y nota:** el apodo (hasta 64 caracteres) sustituye al nombre en toda la página; la nota (hasta 500) solo se ve aquí. Se guardan en la tabla `node_notes` del Master; no se mandan al Worker. Olvidar un equipo los borra.

Fuente: `/api/v1/admin`, `/api/v1/admin/caches` y `POST /api/v1/admin/{acción}`. Lanzar, cancelar y reintentar trabajos llaman a las mismas funciones que la CLI, sin escribir nada en la terminal del Master.

### 5.10 Panel del Worker

Hecho. Cada Worker puede servir su propio panel pequeño, para el equipo donde corre (también los que no tienen Master):

```bash
fusion worker join …                          # en 127.0.0.1:50056, siempre (--no-dashboard lo apaga)
fusion worker join … --dashboard=127.0.0.1:8080
```

Con otra dirección va tras `=`, para no confundirla con la IP del Master. Las mismas fuentes, colores y ventanas que la dashboard del Master, con cinco ventanas:

- **Estado:** nombre, ID, a qué Master está conectado y desde cuándo (o «sin conexión»), si está en pausa y la versión. Botones **Pausar** y **Reanudar** (lo mismo que `fusion worker pause|resume`: el Worker lo sigue en un segundo y sigue en pausa tras reiniciar).
- **Presupuesto para trabajos:** el de ahora, el de sus opciones (`--max-job-*`), lo fijado aquí y el tamaño del equipo, en CPU, memoria y procesos. Se cambia escribiendo uno o varios valores (`2.5`, `4G`, `512`) y **Aplicar**, o **Volver a sus opciones** (lo mismo que `fusion worker budget`, con la misma comprobación). Dice si el Master también puede cambiarlo (`--allow-master-budget`).
- **Sus últimos trabajos:** los 20 últimos desde que arrancó (no las unidades de compilación), con tipo, hora, duración, resultado y, con **Ver**, el final de su salida y sus errores (8 KiB de cada uno). Se guardan en memoria: al reiniciar el Worker se pierden.
- **Caché local de compilación:** dónde está y cuánto guarda (se cuenta cada 30 s como mucho), con **Vaciarla** (pregunta antes).
- **Cómo se arrancó:** el comando completo (sin el código de emparejamiento, que sale como `…`), la carpeta de datos y si acepta unidades de compilación. Cambiar estas opciones exige reiniciarlo en su terminal.

**Cambiar de panel:** abajo en la barra lateral de las dos páginas hay un selector **Panel** con «Administración» (la dashboard del Master) y «Worker». Cada página mira si la otra está en marcha en este equipo, en su puerto por defecto (50055 o 50056); si no, esa opción sale desactivada.

Fuente: `/api/v1/worker`, `/api/v1/worker/cache` y `POST /api/v1/worker/{acción}`, servidos por el Worker.

## 6. API

Todas son `GET` y devuelven JSON. Un dato que no existe va como `null` (la página dice "sin datos"), nunca como `0`.

| Ruta | Contenido |
|---|---|
| `/api/v1/overview` | Cifras del conjunto, equipos con estado y las tres capas de recursos, actividad en vuelo, últimos sucesos |
| `/api/v1/nodes/{id}` | Gráfica de 2 h de un equipo (lo demás de la ficha sale de `/api/v1/overview`) |
| `/api/v1/history` | Las últimas 2 h de cada equipo, un valor por muestra (`null` si no mandó nada): núcleos, memoria, lo que usa Fusion, presupuesto, temperatura y carga |
| `/api/v1/jobs` | Trabajos (en marcha, cola, últimos 100) y métricas de la última media hora (lo de `fusion job stats`) |
| `/api/v1/jobs/{id}` | Detalle e intentos |
| `/api/v1/logs` | Lo último de la salida de todos los trabajos (hasta 64 KiB), con trabajo, tipo, equipo, flujo y hora |
| `/api/v1/settings` | Datos de Ajustes |
| `/api/v1/benchmarks` | Las pruebas de rendimiento (últimas 100, con su resultado) y qué equipos conectados la tienen o la están haciendo |
| `POST /api/v1/benchmarks` | Lanza la prueba en cada Worker conectado que la tiene y está libre (202 con los trabajos creados) |
| `/api/v1/admin` | Datos de Administrar equipos: versión y direcciones del Master, últimos 10 códigos (el texto solo del activo), peticiones pendientes, equipos con apodo, nota, versión y qué pueden hacer, revocados y las últimas 60 acciones |
| `/api/v1/admin/caches` | Qué guardan la caché compartida y la local (recorre cada entrada: la página la pide como mucho cada 30 s) |
| `POST /api/v1/admin/{acción}` | `code` (`ttl_secs`, `approval`), `code-cancel`, `approve` y `reject` (`node`), `drain` y `build` (`node`, `on`), `drain-all` (`on`), `revoke` y `forget` (`node`, `confirm` con el nombre exacto, `backup`), `note` (`node`, `alias`, `note`), `backup`, `benchmark` (`node`), `job-submit` (`type`, `node`, `args`, `timeout_secs`, `priority`, `retries`, `retry_on`, `cpu_millicores`, `memory_mib`, `min_cpus`, `min_memory_mib`), `job-cancel` y `job-retry` (`job`), `cache-clear` (`which`: `shared` o `local`), `toolchain-pack` (`compiler`), `toolchain-remove` (`id`) y `discover`. 200 con lo hecho; 400 con la clave del error (`e_confirm`, `e_alias`…) o el texto de la CLI |
| `POST /api/v1/nodes/{id}/budget` | Nuevo presupuesto `{"cpu_millicores", "memory_bytes"}` para un Worker conectado que lo permite (202; si no, 403, 409 o 400 con la clave del error) |

`/api/v1/panels` dice si el panel del Worker de este equipo está en marcha (`{"here": "master", "worker": url o null}`).

El panel del Worker sirve las suyas:

| Ruta | Contenido |
|---|---|
| `/api/v1/worker` | Nombre, ID, Master y desde cuándo, pausa, presupuesto (ahora, opciones, fijado, equipo), últimos 20 trabajos con el final de su salida, comando de arranque |
| `/api/v1/worker/cache` | Qué guarda la caché local de compilación |
| `/api/v1/panels` | Si la dashboard del Master está en marcha en este equipo |
| `POST /api/v1/worker/{acción}` | `pause`, `resume`, `budget` (`cpus`, `memory`, `pids`, como texto), `budget-reset` y `cache-clear`. 200, o 400 con la clave del error o el texto de la CLI |

El número de versión (`v1`) deja cambiar la API sin romper una página abierta de una versión anterior.

## 7. Seguridad y acceso

- **Apagada por defecto.** `fusion master start --dashboard` la enciende en `127.0.0.1:50055` (junto a los puertos del Master, 50051–50054).
- **Solo local por defecto.** Para verla desde otro equipo:
  - `--dashboard-listen <ip:puerto>` en una dirección de la red local o de la VPN (B1);
  - escuchar fuera de `127.0.0.1` exige un **token**: el Master lo crea, lo guarda en su carpeta de datos (permisos 600) y `fusion master dashboard` enseña la dirección con el token;
  - la primera visita lo cambia por una cookie `HttpOnly; SameSite=Strict`.
  - Nunca a internet; la guía de B1 explica WireGuard o Tailscale.
- **Contra el *DNS rebinding*** (una web maliciosa que hace que el navegador pregunte a `127.0.0.1`): se rechaza toda petición cuyo `Host` no sea la dirección donde escucha la dashboard. Esto aplica también en local.
- **Cabeceras:**
  - `Content-Security-Policy: default-src 'self'` (nada externo, nada en línea);
  - `X-Frame-Options: DENY`;
  - `Referrer-Policy: no-referrer`;
  - `Cache-Control: no-store` en la API.
- **`GET`, y `POST` solo en tres rutas** (el presupuesto, lanzar las pruebas y Administrar equipos; el cuerpo, como mucho 16 KiB). Contra CSRF: solo acepta `Content-Type: application/json` (otra web necesitaría una comprobación previa que este servidor nunca contesta) y, si el navegador manda `Origin` o `Sec-Fetch-Site`, tienen que ser esta misma página. Cualquier usuario de este equipo puede llamarlo; el token llega con el acceso remoto (B1).
- **Sin secretos en la API:** ni claves, ni certificados, ni peticiones de emparejamiento con su CSR. La excepción es el código de emparejamiento activo, que Administrar equipos enseña a propósito (dura minutos y se usa una vez).
- **Ojo en un equipo con varios usuarios:** mientras no llegue el token (B1), cualquier usuario del equipo del Master que abra `127.0.0.1:50055` puede crear códigos, aprobar, drenar o revocar. En un portátil de una sola persona da igual; en un equipo compartido, no enciendas `--dashboard`.
- **El panel del Worker** sigue las mismas reglas (solo `127.0.0.1` o `[::1]`, lista de `Host`, mismas cabeceras, `POST` solo JSON del mismo origen, cuerpo de 4 KiB como mucho) y en un equipo compartido tiene el mismo riesgo: cualquier usuario podría pausarlo o cambiar su presupuesto, como con `fusion worker pause|budget` si pudiera escribir en su carpeta de datos.

## 8. Móvil

- Menos de 60rem (960 px) de ancho: la barra lateral pasa a una **barra arriba** con todas las secciones, que se desliza de lado.
- Las tarjetas pasan a una columna y las tablas a filas apiladas (etiqueta y valor).
- La topología se mantiene pero sin nombres largos (se ven al tocar); el flujo de builds pasa a una lista por Worker con barras.
- Todo se puede tocar con el dedo (mínimo 44 px) y usar con teclado (foco visible y contraste AA).

## 8b. Aplicación de escritorio (`fusion-app`, 13-12-2026)

El dueño prefirió una aplicación a una pestaña del navegador. `fusion-app` es un programa aparte ([apps/fusion-app](../apps/fusion-app)) que abre una ventana «Fusion» con esta misma página dentro (WebKitGTK, con `wry` y `tao`), así que todo lo de este documento vale igual. Está fuera del workspace: para compilarla hace falta `libwebkit2gtk-4.1-dev` (en Debian/Ubuntu/Pop!_OS), y `fusion` y los Workers sin escritorio no la necesitan.

- Al abrirse pregunta dónde mostrarlo: en la ventana (unos 500 MB de memoria, por el WebKit que lleva dentro) o en el navegador de siempre (una pestaña más, unos 50 MB; abre el panel con `xdg-open` y la ventana se cierra), solo por esta vez o de manera persistente. La elección persistente se guarda en `~/.config/fusion/open-in` y se cambia en Ajustes del panel del Master («Esta página») o del Worker; «Preguntar cada vez» la borra. Medido en el ASUS el 15-12-2026: ventana ~500 MB, Master 33 MB, Worker 8 MB.
- `fusion-app` busca el dashboard del Master de este equipo (`127.0.0.1:50055`) y, si no hay, el panel del Worker (`127.0.0.1:50056`); `fusion-app URL` abre otra dirección.
- Si no contesta ninguno, dice cómo encenderlo y sigue buscando cada 2 s.
- La barra de título va en oscuro (`GTK_THEME=Adwaita:dark`, salvo que el usuario tenga otro tema puesto): en COSMIC, GTK no hacía caso de la preferencia de tema oscuro.
- Compilar: `cd apps/fusion-app && cargo build --release`. Probada en el ASUS (Pop!_OS, COSMIC) con el Master de prueba y los tres equipos.
- Falta (con el instalador, 6a): icono propio y entrada en el menú de aplicaciones. Un enlace hacia fuera se abriría dentro de la ventana (sin comprobar).

## 9. Alcance

**Primera versión (solo lectura, datos reales):**
- servidor `hyper` en el Master, apagado por defecto, local, cabeceras y comprobación de `Host`;
- las nueve secciones, con GPU, Disco y registros del sistema como "sin datos";
- histórico de 2 h en memoria y contadores de unidades en memoria;
- inglés y español;
- móvil;
- tests:
  - la API devuelve `null` y no `0` cuando no hay datos;
  - una petición con otro `Host` se rechaza;
  - no hay ninguna ruta que cambie nada.

**Más adelante, por orden probable:**
1. Acceso remoto con token y guía VPN (B1).
2. Pestaña «Comandos de terminal»: los que solo se pueden hacer en cada equipo (`worker join`, `pause`, `resume`, `budget`, `build`…), con un formulario que da la línea exacta para copiar.
3. Registros del Master y los Workers (journal de systemd, tras el `.deb`).
4. GPU, disco, batería e IdleHint en la telemetría (GPU en la Fase 8).
5. Historial de builds guardado (cada build manda su informe al Master).
6. Histórico más largo guardado en disco, si hace falta.
7. Tema claro y Server-Sent Events.

## 10. Plan de trabajo

1. Revisar este documento.
2. Servidor y API con tests.
3. Resumen y Equipos.
4. Trabajos, Recursos, Builds y caché, Registros, Ajustes.
5. Probarla con el ASUS y el X280 conectados de verdad, en escritorio y en el móvil.
