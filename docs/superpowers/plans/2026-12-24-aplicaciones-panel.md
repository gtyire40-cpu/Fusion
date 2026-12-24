# Sección «Aplicaciones» del panel: plan de implementación

> **Para quien lo ejecute:** usar superpowers:subagent-driven-development o superpowers:executing-plans, tarea a tarea. Los pasos llevan casillas (`- [ ]`).

**Estado:** plan, **sin empezar**. Se empieza cuando el usuario haya revisado los resultados del paso 7.0 (lo adelantó el 24-12-2026; no espera a 7b). Hasta entonces, nada de código.

**Objetivo:** una entrada «Aplicaciones» en el panel del Master con dos vistas de solo lectura: la Biblioteca (fichas fijas de cada integración) y Detectadas (qué anuncia cada equipo y en qué nivel está).

**Arquitectura:** el Master suma un punto de lectura, `GET /api/v1/apps`, construido como `admin()`: recorre `nodes`, toma de `hub.features(id)` lo que anuncia cada equipo conectado y saca de `jobs`, con una sola consulta cada 30 s, el último trabajo que cada equipo ejecutó y terminó bien. Las integraciones son una lista de descripciones en un solo sitio; el panel dibuja filas y fichas sin saber cuántas hay.

**Técnica:** Rust (hyper, rusqlite, serde_json) en `fusion-master`; HTML, CSS y JavaScript sin dependencias en `crates/fusion-master/src/dashboard/`.

**Diseño:** [docs/superpowers/specs/2026-12-24-aplicaciones-panel-design.md](../specs/2026-12-24-aplicaciones-panel-design.md). Se leen los dos.

## Reglas para todas las tareas

- **Solo lectura.** Sin cambios en el protocolo (`fusion-proto`), en la base de datos (ni columnas ni tablas; el índice `jobs_by_node_state (node_id, state)` ya existe, `jobs.rs:155`), en los Workers ni en `job-types.json`.
- **Solo lo que el dueño ofrece:** la fuente es lo que el Worker anuncia (`NodeFeatures.jobs.types`, `NodeFeatures.compile`). Nada de buscar programas instalados.
- **Tres integraciones:** Blender (`blender-render`), MPI (`mpi`) y Compilación de C/C++. Rust/Cargo no aparece.
- **«Comprobado» = lo ejecutó ese equipo.** Un resultado reutilizado de la caché no cuenta.
- **La compilación nunca muestra «comprobado».**
- **Lo que no se anuncia se llama «no lo anuncia»**, nunca «no ofrecido»: puede que el dueño lo ofrezca y el Worker lo haya apagado (7.0), o que sea un Worker antiguo que no informa.
- **Una versión distinta no es un error:** nota informativa, sin color de fallo.
- **Dos idiomas:** cada texto nuevo va en la tabla EN (`app.js`, hacia la línea 49) y en la ES (hacia la 265).
- Sin commits ni versiones nuevas hasta que el usuario lo diga. Los pasos «Commit» de abajo se hacen solo con su permiso.
- **No se da por terminado sin la Tarea 5** en el ASUS, el X280 y el T410.

## Qué vigilar al revisar

1. **Resultados reutilizados:** quedan `completed` con el `node_id` del equipo asignado y la versión y la huella copiadas del trabajo que sí corrió, quizá en otro (`jobs.rs:3870`, `take_over` en la 4511). Se descartan con la misma regla que usa `result_origin` (`jobs.rs:4076`), escrita una sola vez. Lo cubre `a_reused_result_checks_nobody`.
2. **Trabajos MPI en grupo:** el principal y cada rango son filas de `jobs`. Que cada fila guarde el `node_id` del equipo que la ejecutó y la `job_type_version` **solo se comprueba en hardware** (Tarea 5, caso 6): una prueba con filas escritas a mano no lo demostraría.
3. **Versión o huella vacías guardadas como NULL o como `''`:** las dos columnas son `TEXT` sin `NOT NULL`. La consulta usa `COALESCE(…, '')`. Lo cubren `an_unversioned_type_is_not_checked` y `an_announced_hash_must_match`.
4. **Un equipo desconectado sigue en `nodes`:** sale como columna gris y sin casillas, no desaparece. Un equipo revocado no sale. Lo cubre `an_offline_node_has_no_cells`.
5. **Lo que manda un Worker no es de fiar:** el Master no limita al registrar ni cuántos tipos anuncia ni lo largos que son sus nombres (`lib.rs:1939`), y un mensaje admite 256 MiB. `apps()` pone los topes de la Tarea 1. El panel pinta con `textContent`, nunca con `innerHTML`, y no construye selectores con nombres de tipo.
6. **Muchos trabajos en `jobs`:** medido el 24-12-2026 en el ASUS con una copia de laboratorio de 1,26 millones de trabajos (`target/rm/blk1/conc`): la consulta agrupada tarda unos 620 ms, y una por equipo y tipo, 769 ms para 10 casillas. Por eso es una sola y su resultado vale 30 s. Esa copia no tiene resultados con clave, así que falta medirla con ellos (Tarea 5, paso 2).

---

### Tarea 1: la lista de integraciones y `GET /api/v1/apps`

**Archivos:**
- Crear: `crates/fusion-master/src/dashboard/apps.rs`
- Modificar: `crates/fusion-master/src/dashboard.rs` (declarar el módulo junto a `pub(crate) mod admin;`, línea 29; añadir la ruta a la lista de GET de las líneas ~1000–1015; un campo nuevo en `Dashboard`)
- Modificar: `crates/fusion-master/src/jobs.rs` (sacar de `result_origin` la regla «se ejecutó de verdad» y hacer `truncate` `pub(crate)`)
- Pruebas: en `apps.rs`, `#[cfg(test)] mod tests`, con el mismo arranque que `a_machine_chart_has_gaps_where_it_sent_nothing` (`dashboard.rs:2001`): `tempdir`, `initialize_database`, `Dashboard::new(…, Arc::new(UnitHub::default()), …)`, `hub.set_node(id, protocolo, Some(CompileSupport), Some(JobSupport))`.

**Interfaces:**
- Produce: `impl Dashboard { pub(super) fn apps(&self) -> Result<Value> }`.
- Produce, en `jobs.rs`, la regla compartida. `result_origin` pasa a leerla como una columna más en vez de repetirla en Rust, sin cambiar lo que dice; `apps()` la usa en su consulta:

```rust
/// Whether a completed job really ran: a reused result is completed on its
/// node too, with the version and hash of the run that made it.
pub(crate) const RAN: &str = "(jobs.result_key IS NULL OR jobs.started_ms IS NOT jobs.finished_ms
    OR EXISTS (SELECT 1 FROM executions WHERE executions.job_id = jobs.job_id))";
```

- Produce, en `Dashboard`, `checked: Mutex<Option<(Instant, Checked)>>`: lo que dio la consulta y cuándo. Vale 30 s (`CHECKED_EVERY`). El candado se mantiene durante la consulta, para que dos páginas abiertas no la hagan a la vez. Lo demás de la respuesta (conectado, en pausa, qué anuncia) se lee en cada petición.
- Produce: la lista, **la parte que se rehace en 7b**:

```rust
// REHACER EN 7b: la integración se deduce por el nombre del tipo. Con las
// fichas de 7b, el Master sabrá qué ficha usa cada tipo.
pub(super) enum Recognised { Type(&'static str), Compile }
pub(super) const INTEGRATIONS: &[(&str, Recognised)] = &[
    ("blender", Recognised::Type(fusion_build::blender::RENDER_TYPE)),
    ("mpi", Recognised::Type("mpi")),
    ("compile", Recognised::Compile),
];
```

- Produce: la respuesta JSON, que leen las Tareas 3 y 4:

```json
{ "nodes": [{ "id": "", "name": "", "alias": "", "state": "online|offline", "paused": false, "drained": false,
              "tells_jobs": true, "compile_reason": "" }],
  "omitted_types": 0,
  "apps": [
    { "id": "blender", "kind": "integration", "type": "blender-render",
      "cells": { "<node_id>": { "version": "4.5.1", "hash_announced": false,
                                "checked_ms": 0, "available": true } } },
    { "id": "mpi", "kind": "integration", "type": "mpi",
      "cells": { "<node_id>": { "version": "Open MPI 4.1.6", "hash_announced": false,
                                "checked_ms": null, "available": false, "no_networks": true } } },
    { "id": "compile", "kind": "integration", "type": null,
      "cells": { "<node_id>": { "arch": "x86_64", "slots": 16, "available": true } } },
    { "id": "type:zst", "kind": "generic", "type": "zst", "cells": { } } ] }
```

  Reglas de la respuesta:
  - **Una casilla solo existe si el equipo está conectado y lo anuncia.** Sin casilla = «no lo anuncia» o, si el equipo está desconectado, «sin datos».
  - `tells_jobs`: `false` si el Worker conectado no informa de sus tipos (`features.jobs` es `None`, un Fusion antiguo). El panel dice entonces «Fusion antiguo: no informa».
  - `compile_reason`: `compile.unavailable_reason` si el equipo está conectado y no puede compilar. Es el texto del Worker, en su idioma.
  - Siempre salen las tres integraciones, aunque nadie las anuncie (`cells` vacío). Detrás, un tipo genérico por nombre anunciado, en orden alfabético.
  - **`benchmark` no sale** (`BENCHMARK_TYPE`, `dashboard.rs:1219`): lo quita el Master, así que tampoco cuenta en la Biblioteca. Pendiente del usuario (pregunta 1).
  - **Topes** (pregunta 5):
    - como mucho `MAX_GENERIC = 100` tipos genéricos, los primeros por orden alfabético;
    - un tipo genérico con un nombre de más de `MAX_NAME = 128` caracteres se deja fuera entero, porque recortado podría confundirse con otro;
    - `omitted_types` dice cuántos nombres distintos faltan por estas dos causas, y el panel lo avisa;
    - `version` y `arch` se recortan con `truncate(…, 128)`, como ya hace el Master al guardar la versión de cada trabajo, y `compile_reason` con `truncate(…, 256)`. Lo recortado acaba en «…».
  - Compilación: hay casilla si `compile.available`. Nunca tiene `checked_ms`.
  - `checked_ms`: el `finished_ms` del último trabajo `completed` que **ese equipo ejecutó** (`RAN`), de ese tipo, con la misma `job_type_version` y, si la huella anunciada no está vacía, con el mismo `program_sha256`. Si no hay ninguno, `null`. Si la versión anunciada está vacía, solo valen los trabajos sin versión, y el panel dice «terminó bien el …», nunca «comprobado».
  - `available`: conectado, sin `paused` y sin `drained`. En `mpi`, además, con `JobSupport.networks`: sin redes privadas el Master no le da sus trabajos (`assign.rs:402`). En ese caso la casilla lleva `no_networks: true` (pregunta 4).
  - Los equipos se sacan con `self.nodes(&connection, now)`, como hace `admin.rs:188`, quitando los `revoked`.
  - La huella **no** se envía al panel: solo `hash_announced`.

- [ ] **Paso 1: escribir las pruebas que fallan.** Una por caso; cada una monta su equipo con `set_node` y, si hace falta, inserta filas en `jobs` (`job_id, node_id, job_type, args_json, timeout_secs, state, created_ms, started_ms, finished_ms, job_type_version, program_sha256, result_key`). Para no esperar 30 s, cada consulta de prueba vacía antes `checked`, salvo en la que prueba justo eso:
  - `the_four_levels_are_separate`: el tipo `zst` (versión `1`) se anuncia. Sin trabajos: casilla con `checked_ms == null` y `available == true`. Con dos `completed` de versión `1`: `checked_ms` es el `finished_ms` del más reciente. Con `paused = 1` en `nodes`, y aparte con `drained = 1`: `available == false` y `checked_ms` sin cambios.
  - `only_its_own_good_runs_count`: con `zst` anunciado en `w1`, no lo comprueban un trabajo `failed`, uno `cancelled`, uno `completed` de otro tipo ni uno `completed` de `zst` en `w2`.
  - `a_reused_result_checks_nobody`: `w1` ejecutó el trabajo (fila en `executions`) y `w2` recibió el resultado de la caché (`result_key`, `started_ms = finished_ms`, sin fila en `executions`, misma versión y huella). `w1` sale comprobado y `w2` no. Un trabajo con `result_key` que duró 0 ms pero tiene su fila en `executions` sí cuenta. Las pruebas que ya hay de `result_origin` siguen pasando sin tocarlas.
  - `another_version_is_not_checked`: el trabajo terminó con la versión `1` y ahora se anuncia la `2`, así que `checked_ms == null`.
  - `an_announced_hash_must_match`: con huella anunciada `aa`, un trabajo con `bb` y otro con NULL dan `null`; uno con `aa` la rellena.
  - `an_empty_announced_hash_is_not_compared`: con huella anunciada `''` (como Blender) y trabajo con `bb`, se rellena y `hash_announced == false`.
  - `an_unversioned_type_is_not_checked`: versión anunciada `''`. Un trabajo de versión `1` da `null`; uno con `job_type_version` NULL rellena `checked_ms`, y `version == ""`.
  - `an_offline_node_has_no_cells`: el equipo **anuncia tipos y compilación con `set_node`**, y su fila en `nodes` tiene un `last_seen_ms` viejo (más que `crate::OFFLINE_AFTER_MS`). Sale en `nodes` como `offline` y sin casilla en ninguna fila. Con `last_seen_ms` de ahora, la misma prueba ve las casillas. Un equipo en `revoked_nodes`, que también anuncia, no sale.
  - `mpi_needs_private_networks`: con `networks: true`, `available == true`; con `false`, `available == false` y `no_networks == true`, y otro tipo del mismo equipo sigue disponible.
  - `an_old_worker_says_nothing_about_its_jobs`: `set_node(…, None, None)` da `tells_jobs == false` y ninguna casilla.
  - `integrations_come_first_and_benchmark_is_hidden`: con `blender-render`, `zst`, `abc` y `benchmark` anunciados, el orden de `id` es `blender, mpi, compile, type:abc, type:zst`, sin `type:blender-render` ni `type:benchmark`, y `omitted_types == 0`.
  - `a_worker_cannot_flood_the_page`: con 150 tipos y uno más de 129 caracteres, salen 100 genéricos y `omitted_types == 51`; un nombre de 128 caracteres sí sale; una versión de 1000 caracteres llega con 128. Las tres integraciones salen siempre, aunque `blender-render` se anuncie detrás de los demás.
  - `compile_has_no_checked`: con `CompileSupport { available: true, arch: "x86_64", slots: 4 }`, la casilla tiene `arch` y `slots` y no tiene la clave `checked_ms`. Con `available: false` y un motivo, no hay casilla y `compile_reason` lo dice.
  - `checked_is_read_every_30_seconds`: tras una primera respuesta, un trabajo nuevo no cambia `checked_ms`, pero `paused = 1` sí cambia `available` al momento. Con la marca de tiempo guardada 31 s atrás, aparece el trabajo.
  - `apps_is_served_read_only`: por HTTP, como `serves_real_data_only_and_only_to_this_machine` (`dashboard.rs:1552`): `GET /api/v1/apps` da 200 y JSON; `POST` da 405; con otro `Host`, 403.

- [ ] **Paso 2: ejecutarlas y ver que fallan.**
  `cargo test -p fusion-master apps` → falla al compilar: `apps` no existe.

- [ ] **Paso 3: escribir la regla en `jobs.rs`, `apps()` en `apps.rs` y la ruta.** La ruta va en la lista `"/api/v1/overview" | … | "/api/v1/admin/caches"` y su `match`, `"/api/v1/apps" => dashboard.apps()`, dentro del mismo `spawn_blocking`. Una sola consulta para todos los equipos y tipos, como mucho cada 30 s; con sus filas, `apps()` compara en Rust la versión y la huella:

```sql
SELECT node_id, job_type, COALESCE(job_type_version, ''), COALESCE(program_sha256, ''),
       MAX(finished_ms)
  FROM jobs WHERE state = 'completed' AND {RAN}
 GROUP BY 1, 2, 3, 4
```

- [ ] **Paso 4: ejecutarlas y ver que pasan.**
  `cargo test -p fusion-master` → todas pasan, también las que ya había.

- [ ] **Paso 5: commit, solo con permiso del usuario.**

---

### Tarea 2: el menú desplegable y las rutas

**Archivos:**
- Modificar: `crates/fusion-master/src/dashboard/index.html` (la lista del menú, líneas 90–98, y un `<div class="view view-apps grid">` vacío junto a `view-settings`, línea 551)
- Modificar: `crates/fusion-master/src/dashboard/app.js` (`parseRoute` en la 2711, `readRoute`, `poll` en la ~2628, `draw` en la ~2517, `drawChrome` en la ~2477, las dos tablas de textos)
- Modificar: `crates/fusion-master/src/dashboard/app.css` (junto a la 413, `body:not([data-estado^="apps"]) .view-apps { display: none; }`; junto a la 424, `[data-estado="apps-error"] .view-apps { opacity: 0.55; }`; y `[data-estado="apps-error"] .view-error` en la lista de la 436, sin la cual el aviso de error no se ve)
- Pruebas: `crates/fusion-master/src/dashboard.rs`, `mod tests`

**Interfaces:**
- Consume: `GET /api/v1/apps` (Tarea 1).
- Produce:
  - la variable `appsData` (la respuesta, o `null`);
  - las rutas `#/apps/library`, `#/apps/detected` y `#/apps/detected/<id de la fila, con encodeURIComponent>`. `#/apps` a secas, o con otro apartado, abre la Biblioteca;
  - `appsTab()` (`library` o `detected`) y la variable `appsRow` (la fila pedida, o `""`);
  - los estados `apps` y `apps-error`, para `setState`. El apartado que se ve no depende del estado, sino de `appsTab()`;
  - los textos `nav_apps`, `nav_apps_library` y `nav_apps_detected`.

- [ ] **Paso 1: escribir la prueba que falla.** `apps_menu_and_texts_exist_in_both_languages`:
  - `INDEX` contiene `href="#/apps/library"` y `href="#/apps/detected"`;
  - `APP_JS` contiene cada clave nueva (`nav_apps:`, `nav_apps_library:`, `nav_apps_detected:` y las de las Tareas 3 y 4) **exactamente dos veces**, una por idioma, y con dos textos distintos (salvo una lista corta de los que son iguales en los dos, como «Blender»): así se ve uno sin traducir;
  - en `INDEX`, cada enlace con `data-route="apps"` lleva su `<use href="#i-…">`: sin él, `drawChrome` falla cada segundo;
  - `APP_CSS` contiene `[data-estado="apps-error"] .view-error`.

  Esta prueba solo mira que las piezas estén. Que el menú, los enlaces y las fichas funcionen se comprueba en el navegador (paso 4 de esta tarea y pasos 3 y 4 de las siguientes).

  Las Tareas 3 y 4 añaden sus claves a la lista de esta prueba.

- [ ] **Paso 2: ejecutarla y ver que falla.**
  `cargo test -p fusion-master apps_menu` → FALLA.

- [ ] **Paso 3: escribir el menú.**
  - Debajo de Ajustes va un `<li>` con un `<details id="nav-apps">`: el `<summary>` lleva el icono y el texto `nav_apps`, y dentro va la lista con los dos enlaces. El navegador ya da el teclado y dice si está abierto o cerrado. No se usan la clase `.fold` ni `foldLabel`: `.fold` busca una ventana `.win` que aquí no hay y pararía el script (`app.js:2497`), y `foldLabel` cambiaría el nombre «Aplicaciones» por «plegar».
  - Los dos enlaces llevan `data-route="apps"`, `data-arg="library"` o `data-arg="detected"`, y **cada uno su icono**: `#i-list` y `#i-monitor`, que ya existen.
  - `parseRoute` acepta `routeArg` también para `apps` y lee `parts[2]` en `appsRow`, descodificado dentro del mismo `try`.
  - `drawChrome` elige **un** enlace: el que coincide en `data-route` y, si tiene `data-arg`, también en `appsTab()`. De ese salen `aria-current`, el título y el icono de la barra. Hoy toma el primero con esa ruta, y «Detectadas» saldría con el título de la Biblioteca.
  - **Decisión mía (diseño §3):** `readRoute` abre el `<details>` al entrar en `#/apps/…`; al repintar no se vuelve a abrir, así que se puede cerrar estando dentro. Su evento `toggle` guarda en `localStorage`, con la clave `fusion-apps-open`, cómo quedó, y al cargar la página se recupera.
  - `poll` pide `/api/v1/apps` cuando `route === "apps"`. `readRoute` lo trata como «stale» si falta `appsData`.
  - `draw`, en `route === "apps"`, oculta el apartado que no toca: `for (const win of document.querySelectorAll(".view-apps [data-tab]")) win.hidden = win.dataset.tab !== appsTab();`. El de `drawTabs` solo mira `.view-admin`.

- [ ] **Paso 4: ejecutar la prueba y ver que pasa.** `cargo test -p fusion-master` → PASA. Después, en el navegador del ASUS, con un Master de laboratorio:
  - el menú se abre y se cierra con el ratón, con Tab y con Enter;
  - un lector de pantalla anuncia «expandido» y «contraído» (Orca, si está instalado; si no, se mira en el inspector de accesibilidad si el `<summary>` sale expandido o contraído y se anota que no se probó con lector);
  - el título y el icono de la barra cambian al entrar en cada apartado, también yendo de uno a otro;
  - solo se ve un apartado a la vez, y la consola del navegador no da errores;
  - con el Master de laboratorio parado, sale el aviso de error y la vista queda atenuada;
  - al recargar, el menú sigue como se dejó.

- [ ] **Paso 5: commit, solo con permiso del usuario.**

---

### Tarea 3: la vista «Aplicaciones detectadas»

**Archivos:**
- Modificar: `index.html` (dentro de `view-apps`, una `<section class="win" data-tab="detected">` con la tabla y los filtros), `app.js` (`drawAppsDetected(data)` y sus textos), `app.css`
- Pruebas: añadir las claves nuevas a `apps_menu_and_texts_exist_in_both_languages`

**Interfaces:**
- Consume: `appsData` (Tarea 2) con la forma de la Tarea 1.
- Produce:
  - `drawAppsDetected(data)`;
  - `row.dataset.app = <id>` en cada fila, a la que llevan los enlaces `#/apps/detected/<id>` de la Tarea 4.

- [ ] **Paso 1: añadir a la prueba las claves de texto de esta vista y verla fallar.** Las claves salen del diseño §5:
  - `app_announced`, `app_checked` («comprobado el {date}»), `app_finished_unversioned` («terminó bien el {date} (versión sin declarar)»), `app_same_version` («misma versión»), `app_unchecked` («sin comprobar»);
  - `app_available`, `app_paused`, `app_drained`, `app_no_networks` («sin redes privadas»), `app_not_announced` («no lo anuncia»), `app_old_worker` («Fusion antiguo: no informa»), `app_offline` («desconectado: sin datos»);
  - `app_versions_differ` (la nota informativa), `app_compile_cell` («{arch}, {slots} a la vez»), `app_generic`, `app_integration`, `app_omitted` («Hay {n} tipos más que no se muestran: la tabla enseña como mucho 100, con nombres de hasta 128 caracteres»);
  - los tres filtros: `app_filter_node`, `app_filter_level`, `app_filter_kind`.

- [ ] **Paso 2: dibujar la tabla.**
  - Una fila por cada entrada de `apps` y una columna por equipo de `nodes`. Los desconectados van al final, en gris, con `app_offline`.
  - En cada casilla:
    - la versión, si la hay;
    - el nivel: `checked_ms` da «comprobado el …», o «terminó bien el … (versión sin declarar)» si `version` está vacía. Sin `checked_ms`, «sin comprobar». «Misma versión» se añade **solo** a «comprobado», y si `hash_announced` es falso;
    - la disponibilidad: «disponible», «en pausa», «vaciándose» o, si `no_networks`, «sin redes privadas»;
    - en compilación, la arquitectura y las unidades a la vez. Con `slots` 0 (Workers antiguos: «sus procesadores») solo va la arquitectura.
  - Sin casilla en un equipo conectado: «no lo anuncia». En compilación se añade debajo `compile_reason`, si lo hay. En los tipos, si `tells_jobs` es falso, «Fusion antiguo: no informa».
  - Si `omitted_types` no es 0, `app_omitted` sale bajo la tabla.
  - Los nombres y versiones largos se recortan con CSS (`text-overflow: ellipsis`) y llevan el texto entero en `title`.
  - Con `appsRow`, la primera vez que se dibuja tras cambiar de ruta se busca la fila comparando `row.dataset.app` (sin construir un selector), se hace `scrollIntoView()` y se vacía `appsRow`. En los repintados siguientes no se mueve la página. Si un filtro la oculta, se quita el filtro.
  - La nota `app_versions_differ` sale bajo la tabla cuando una fila tiene casillas con versiones distintas. Usa el estilo de las notas, no `state-bad`.
  - Los filtros (equipo, nivel, integración o genérico) solo ocultan filas o columnas en el navegador. No piden nada al Master. «Comprobado» en el filtro de nivel exige `checked_ms` **y** versión. Se rellenan con `fillSelect`, que conserva lo elegido al repintar.
  - Todo texto que venga del Master se pinta con `textContent`.

- [ ] **Paso 3: ver que la prueba pasa** (`cargo test -p fusion-master`). Después, en el navegador, con datos de laboratorio:
  - una fila de cada clase: integración, compilación y genérico;
  - una columna desconectada;
  - la nota de versiones distintas, con dos Workers de laboratorio que anuncien `zst` con versiones `1` y `2`;
  - una compilación no permitida, con su motivo;
  - un tipo llamado `<b>"x" & 'y'</b>`: se ve tal cual, y su enlace `#/apps/detected/…` lleva a su fila;
  - más de 100 tipos: sale el aviso `app_omitted`;
  - un filtro elegido sigue puesto después de varios repintados.

- [ ] **Paso 4: commit, solo con permiso del usuario.**

---

### Tarea 4: la vista «Biblioteca de aplicaciones»

**Archivos:**
- Modificar: `index.html` (`<section class="win" data-tab="library">`), `app.js` (la lista `APP_CARDS` y `drawAppsLibrary(data)`), `app.css`
- Pruebas: añadir las claves nuevas a `apps_menu_and_texts_exist_in_both_languages`

**Interfaces:**
- Consume: `appsData` y los enlaces `#/apps/detected/<id>` (Tarea 3).
- Produce: `APP_CARDS`, la lista ampliable del panel:
  - cada ficha tiene `id` (`blender`, `mpi`, `compile`, `generic`) y las claves de texto de sus cinco apartados: `what`, `needs`, `limits`, `validated` y el resumen «En tu red»;
  - añadir una integración es añadir una entrada aquí y otra en `INTEGRATIONS` (Tarea 1).

- [ ] **Paso 1: añadir las claves a la prueba y verla fallar.** Son `card_<id>_what`, `card_<id>_needs`, `card_<id>_limits` y `card_<id>_validated` para cada `id`, más `card_in_network` («{announced} anuncian · {checked} comprobados · {available} disponibles ahora»).

- [ ] **Paso 2: escribir los textos.**
  - Los tres primeros apartados salen de la tabla del diseño §4.
  - **«Estado de validación» se copia del ROADMAP, con fecha y equipos:** Blender de «Alfa 1» (1a), MPI de «Alfa 1» (1b) y Compilación de «Fase 4». Lo que el ROADMAP no da por probado en hardware se escribe como «sin probar». No se inventa nada.
  - La ficha de compilación no lleva «comprobados» en «En tu red»: solo «{n} pueden compilar · {m} disponibles ahora».

- [ ] **Paso 3: dibujar las fichas.**
  - Las fichas se crean **una vez** recorriendo `APP_CARDS`, y otra vez solo si cambia el idioma. `drawAppsLibrary(data)`, que corre en cada repintado, cambia solo los números de «En tu red»: si rehiciera las fichas, cerraría cada 2 segundos la que se está leyendo.
  - «En tu red» cuenta en las `cells` de la entrada de `data.apps` con ese `id` (es una lista, no un mapa): las casillas, las que tienen `checked_ms` **y versión**, y las que tienen `available`. «Terminó bien, versión sin declarar» no es «comprobado» y no se suma.
  - La ficha `generic` cuenta los tipos `kind == "generic"` más `omitted_types` y enlaza a Detectadas. No dice «ofrecidos por su dueño»: sin `job-types.json`, el Worker anuncia `echo` y `sleep` por su cuenta.
  - «Ver ficha ›» abre un `<details>` con los apartados. «En tu red» enlaza a `#/apps/detected/<id>`.

- [ ] **Paso 4: ver que la prueba pasa y revisar en el navegador:**
  - en inglés y en español;
  - con 0, 1 y 3 equipos;
  - con un tipo genérico de más, que no añade fichas;
  - una ficha abierta sigue abierta después de varios repintados y al cambiar los números;
  - con un tipo sin versión que ya terminó bien: no suma en «comprobados»;
  - «En tu red» lleva a su fila de Detectadas.

- [ ] **Paso 5: commit, solo con permiso del usuario.**

---

### Tarea 5: validación en hardware real (ASUS, X280, T410) y documentación

**Montaje:**
- **Master de laboratorio** en el ASUS, con una copia de la base de datos. **No se toca el Master real ni los Workers reales** de los tres equipos: se miran sus procesos antes de empezar, porque sus números cambian al reiniciar.
- **Workers de laboratorio** emparejados con él en los tres equipos.
- **Permisos:**
  - antes de lanzar nada en el T410 o en el X280 se pide permiso al usuario;
  - el X280 necesita además el de su dueño para cambios de red, instalaciones y suspensiones.
- **El T410 es más lento:** los trabajos de prueba allí se dan con `--timeout` holgado, y un trabajo de Blender en el T410 puede tardar varios minutos. Antes de usarlo se mira con `fusion worker types` qué anuncia de verdad (si tiene Blender). No se da por supuesto.

- [ ] **Paso 1: cada caso del diseño §6, con captura del panel y la respuesta de `curl -s http://127.0.0.1:<puerto>/api/v1/apps`:**
  1. Un tipo anunciado sin usar: «sin comprobar».
  2. El mismo tipo tras un trabajo bien terminado en ese equipo: «comprobado el …», como mucho 30 s después.
  3. Blender con versiones distintas entre equipos, si dos lo tienen: la nota informativa, sin color de error. Si solo hay un Blender, se hace con un tipo genérico con `version` distinta y se anota.
  4. Un equipo en pausa desde Administrar equipos: «en pausa», y sigue «comprobado».
  5. Un equipo apagado (el T410, o su Worker de laboratorio parado): columna gris «desconectado: sin datos».
  6. MPI en grupo, si los Workers lo tienen: cada rango marca su propio equipo (punto 1 de «Qué vigilar»).
  7. La compilación: arquitectura y cuántas a la vez, sin «comprobado». En un Worker sin `--compile-units`: «no lo anuncia» y el motivo.
  8. Un resultado reutilizado: un tipo `cacheable` ya confirmado en un equipo, pedido después para otro que nunca lo ejecutó. El segundo sigue «sin comprobar».
  9. MPI en un Worker sin redes privadas: «sin redes privadas», no «disponible».

- [ ] **Paso 2: medir**, con el ASUS sin otra carga y la copia de la base de datos de laboratorio más grande:
  - `curl -w '%{time_total}'`, 10 veces seguidas (solo la primera hace la consulta) y 3 veces separadas más de 30 s (la hacen todas);
  - lo mismo con una copia en la que todos los trabajos tengan `result_key` y `started_ms = finished_ms`, para que la regla `RAN` mire `executions` en cada fila;
  - referencia: unos 620 ms la consulta con 1,26 millones de trabajos sin clave (24-12-2026). Si alguna medida pasa de 1 s, **se pregunta al usuario** antes de añadir un índice, con los números delante: el diseño §6 solo lo admite así.

- [ ] **Paso 3: documentar.**
  - En el ROADMAP, la línea de «Aplicaciones» bajo la Fase 7 pasa a hecha, con la fecha, los equipos y lo que **no** se probó.
  - En el diseño, el estado pasa a «implementado».
  - Las limitaciones del diseño §8 se quedan como están, y se añade cualquier otra que salga en las pruebas.

- [ ] **Paso 4: commit, solo con permiso del usuario.**

---

## Lo que se rehace en 7b

- **La lista `INTEGRATIONS` de `apps.rs` (Tarea 1)**, la forma de buscar en ella y la condición de las redes privadas, que hoy va por el nombre `mpi`. Con 7b, el Master sabrá qué ficha usa cada tipo y la integración saldrá de ahí, no del nombre.
- No cambian:
  - la forma de la respuesta;
  - las vistas;
  - `APP_CARDS`;
  - la consulta de «comprobado».
- Si 7b añade al anuncio la huella de los tipos no `cacheable`, la regla «huella vacía no se compara» deja de hacer falta para Blender y MPI, sin tocar el panel.

## Preguntas para el usuario

El plan está escrito con la propuesta de cada una. Si la respuesta es otra, se cambia antes de empezar.

1. **¿Se oculta `benchmark`?** Todo Worker anuncia ese tipo: lo añade Fusion, no el dueño (`job_types.rs:309`, `add_benchmark`). El diseño §5 pide una fila por cada tipo genérico anunciado.
   - **Propuesta:** ocultarlo, porque ya tiene su apartado en Pruebas de rendimiento. `echo` y `sleep`, que salen si no hay `job-types.json`, se dejan: el dueño los puede cambiar.
2. **¿Se muestran las unidades compiladas desde que arrancó el Master?** El diseño §9 lo permite, aparte y sin llamarlo validación.
   - **Propuesta:** no, en esta primera versión. Ya salen en Builds y caché, y aquí podrían confundirse con «comprobado».
3. **¿Vale la cabecera del diseño sobre el orden?** Dice que esta sección va después de revisar 7.0, sin esperar a 7b. El punto 1 de la 2b, la recomendación del §7 y el §9 aún dicen lo contrario.
   - **Propuesta:** sí, y al implementar se corrigen esas tres partes.
4. **¿MPI sin redes privadas deja de ser «disponible ahora»?** El diseño §5 solo pide que el equipo esté conectado, sin pausa y que anuncie el tipo. Pero sin redes privadas el Master no le da trabajos MPI en grupo.
   - **Propuesta:** decir «sin redes privadas» en vez de «disponible».
5. **¿Vale un tope de 100 tipos genéricos y nombres de hasta 128 caracteres?** El diseño §5 pide todos. Sin tope, un equipo emparejado podría llenar la página.
   - **Propuesta:** sí. La página avisa de cuántos no muestra.
6. **¿Vale el desplegable propio del navegador (`<details>`) para el menú?** El diseño §3 nombra `aria-expanded`. El desplegable del navegador cumple lo mismo, teclado y lector de pantalla, sin escribir ese atributo.
   - **Propuesta:** sí, es más sencillo y evita los fallos de reutilizar el botón de plegar ventanas.
