# Integridad de los lotes: plan de implementación

> **Para quien lo ejecute:** usar superpowers:subagent-driven-development o superpowers:executing-plans, tarea a tarea. Los pasos llevan casillas (`- [ ]`).

**Estado:** plan, **sin empezar**. Se empieza cuando el usuario haya revisado y guardado el paso 7.0. Orden: 7.0 guardada → Tareas 1-3 de aquí → Tarea 1 del panel «Aplicaciones» (ver «Junto al plan del panel»).

**Objetivo:** que un lote con trozos de menos, sin terminar o con archivos que faltan **nunca** se dé por completo. Hoy, tras `fusion master forget`, un lote con 4 de 8 resultados se entrega como entero.

**Arquitectura:**
- `forget` deja de borrar los trozos de lotes.
- Cada trozo guarda cuántos trozos tiene su lote (`batch_pieces`).
- Un solo juez, `batch::judge`, decide si un lote está completo. Lo usan `batch show` y `batch fetch`, y `fusion render` a través de `fetch_batch`.
- La limpieza de archivos cuenta por lote, no por trozo.

**Técnica:** Rust, rusqlite, en `fusion-master` y `fusion-build`. Las órdenes van en `fusion-cli`.

**Diseño:** [docs/superpowers/specs/2026-12-24-integridad-y-cola-design.md](../specs/2026-12-24-integridad-y-cola-design.md), **solo la sección 2** y lo que toca de las 4, 5 y 6. La mejora de la cola (sección 3, `completed_with`, Q5 y Q6) es otro plan.

## Reglas para todas las tareas

- **Primero la prueba que reproduce el fallo.** Tiene que fallar con el código de hoy y por esa razón, no por no compilar.
- **No se debilita nada:** `forget` sigue bloqueando la identidad; los SHA-256 que ya se comprueban se siguen comprobando.
- **Un lote que está bien se entrega como hoy.** Cada tarea lo prueba junto al caso malo.
- **Base de datos real:** el Master real (`~/.local/share/fusion`) solo se toca al instalar la versión nueva, y lo hace el usuario. Las pruebas usan copias.
- Textos nuevos en inglés y español (`fusion_i18n::t!`).
- Sin commits ni versiones nuevas hasta que el usuario lo diga. Los pasos «Commit» son solo con su permiso.
- **No se da por terminado sin la Tarea 7** en el ASUS, el X280 y el T410.

---

### Tarea 1: `forget` conserva los trozos de los lotes

**Archivos:**
- Modificar: `crates/fusion-master/src/lib.rs` (`forget`, línea 859; `Forgotten`, línea 806, y su `Display`)
- Modificar: `bench/master_queue.py` (`forget`, línea 129)
- Pruebas: `crates/fusion-master/src/jobs.rs`, `mod tests`, con sus ayudas (`setup()`, `options()`, `assign_waiting`, `run_on`, `record_event`), como `a_slow_worker_gets_no_more_pieces_and_its_last_one_is_copied` (línea ~7880)

**Interfaces:**
- Produce: `Forgotten { …, kept_pieces: usize }`. El texto dice cuántos trozos de lotes se conservan.
- Produce, para las pruebas de todas las tareas: `complete_with(dir, job_id, &[(ruta, contenido)])`, que guarda los archivos en el almacén y los pone en `JobComplete.outputs`. El `complete()` de hoy (línea 7277) no lleva archivos: con él, `fetch_batch` no escribe nada ni cuando todo está bien.

- [ ] **Paso 1: escribir las pruebas que fallan.** Un lote de 8 trozos, repartido entre `node-a` y `node-b`, cada trozo con un archivo de nombre y contenido propios. Se revoca `node-b` (fila en `revoked_nodes`) y se llama a `crate::forget(dir, "worker-b")`:
  - `forgetting_a_worker_keeps_the_results_of_its_pieces`: todos completados. `fetch_batch` da `Ok` y en la carpeta están los 8 archivos con su contenido. Se repite cuando `node-b` tenía el primer trozo, uno del medio, el último y todos. Un trabajo suelto de `node-b` sí se borra.
  - `forgetting_a_worker_with_an_unfinished_piece_is_not_complete`: un trozo de `node-b` quedó cancelado al revocarlo. `fetch_batch` da `Err`, nombra ese trozo y no escribe nada.

- [ ] **Paso 2: ejecutarlas y ver que fallan por la razón buena.**
  `cargo test -p fusion-master forgetting_a_worker` → la primera falla porque faltan archivos y la segunda porque da `Ok`.
  Antes, `master_queue.py` se corrige: es correcto solo si la descarga sale con 0 **y** hay 8 de 8. Hoy también dice «OK» si la descarga falla. Con el binario de hoy, `FUSION=target/host/release/fusion python3 bench/master_queue.py forget` → «PROBLEM». Se guarda la salida: es el «antes» de Q1.

- [ ] **Paso 3: arreglo mínimo en `forget`.** Los dos `DELETE` (`job_logs`, línea 869, y `jobs`, línea 873) añaden `AND batch_id IS NULL`. `kept_pieces` sale de un `SELECT COUNT(*) … AND batch_id IS NOT NULL` dentro de la misma transacción.

- [ ] **Paso 4: ejecutar y ver que pasa.** `cargo test -p fusion-master` → todo pasa. Hay que actualizar `only_revoked_nodes_are_forgotten` (`lib.rs:2969`) con `kept_pieces: 0`. `forget` desde el panel (`dashboard/admin.rs:508`) usa la misma función y no hay que tocarlo.

- [ ] **Paso 5: commit.**

---

### Tarea 2: el tamaño del lote y el juez

**Archivos:**
- Modificar:
  - `crates/fusion-master/src/jobs.rs`:
    - columna `("batch_pieces", "INTEGER")` en la lista de `ensure_schema`, junto a `batch_last`, línea 243;
    - `Piece { …, pieces: u64 }`, línea 464, y el `INSERT` de `queue_piece`, línea 604;
    - el `INSERT … SELECT` de `copy_slow_pieces`, línea 3215: la copia lleva el mismo `batch_pieces`;
    - `write_outputs`, línea 922;
  - `crates/fusion-master/src/lib.rs`: `SCHEMA_VERSION = 8` (línea 2284), la línea `/// 8: …` y, si el usuario la acepta, la regla de los lotes de antes (pregunta 2);
  - `crates/fusion-master/src/batch.rs`: `submit_batch` pasa `pieces: count`; `piece_rows` lee también `outputs_json` y `batch_pieces`; `judge`; `show_batch` y `fetch_batch` lo usan;
  - `crates/fusion-master/src/render.rs`: en `progress` (línea 307), **solo** el total que se enseña;
  - `crates/fusion-build/src/artifact.rs`: `Store::check(&self, id) -> Result<u64>`, que lee entero un archivo guardado y comprueba su SHA-256 sin escribirlo (`decompress_checked` a `io::sink()`);
  - `crates/fusion-cli/src/main.rs`: `batch fetch --partial`, si el usuario la acepta (pregunta 2).
- Pruebas: en `batch.rs` y `jobs.rs` (`mod tests`)

**Interfaces:**
- Produce, en `batch.rs`:

```rust
pub(crate) enum Gap {
    NotDone { first: u64, last: u64, state: String },
    Missing { have: u64, expected: u64 },   // trozos de menos
    Hole { after: u64, before: u64 },       // además, dónde: entre dos trozos
    FileGone { first: u64, last: u64, path: String },
}
pub(crate) struct Judgement {
    pub pieces: Vec<PieceRow>,   // con sus archivos: fetch usa estos, no los vuelve a leer
    pub expected: Option<u64>,   // None: lote de antes del esquema 8
    pub gaps: Vec<Gap>,
}
impl Judgement { pub fn complete(&self) -> bool } // gaps vacío y expected Some
pub(crate) fn judge(connection: &Connection, data_dir: &Path, batch_id: &str) -> Result<Judgement>
```

  Reglas del juez:
  - **Una sola consulta** lee estado, archivos y tamaño de todos los trozos. Si `outputs_json` se leyera después, trozo a trozo, uno repetido entre medias daría una lista vacía y se saltaría sin error.
  - Hay que tener tantos trozos como `batch_pieces`, con los rangos seguidos y todos `completed`. Si faltan trozos sale siempre `Missing`, y además `Hole` si se ve dónde. Con valores distintos de `batch_pieces` vale el mayor.
  - Cada archivo tiene que existir en el almacén (`Store::path`). No los lee: eso es de `fetch`.
  - Un trozo y su copia cuentan una vez (`piece_rows`). Si terminaron los dos y al elegido le falta un archivo, vale el otro.
  - Un trozo terminado sin archivos de salida es válido: hay trabajos que solo escriben texto.

- [ ] **Paso 1: escribir las pruebas que fallan:**
  - `a_whole_batch_is_complete`: 4 trozos con archivos, uno con su resultado reutilizado de la caché, uno terminado por su copia y uno sin archivos de salida. `complete() == true` y `fetch_batch` entrega los archivos.
  - `a_batch_with_fewer_pieces_is_not_complete`: se borra a mano la fila del primer, de un medio y del último trozo. En los tres hay `Missing`; en el del medio, además, `Hole`. `fetch_batch` da `Err` y no escribe nada.
  - `a_missing_file_is_seen`: se borra del almacén el `.zst` de un resultado y sale `FileGone` con su ruta. Si el trozo tiene una copia terminada con sus archivos, el lote sigue completo.
  - `a_damaged_file_stops_fetch_before_writing`: con el `.zst` del último archivo cambiado por otro, `fetch_batch` da `Err` y la carpeta de salida no existe o está vacía. Hoy escribe los anteriores.
  - `an_expired_batch_says_so`: un lote terminado hace 8 días y ya sin archivos. `show` y `fetch` dicen que los archivos se borraron a los 7 días, sin una línea por archivo.
  - `an_old_batch_is_never_complete`: con `batch_pieces` NULL y todo terminado, `expected == None` y `complete() == false`.
  - `databases_of_schema_7_are_migrated`: se quita la columna, se pone `user_version = 7` (sin eso, la base nace en 8 y no se prueba nada) y se arranca. El lote queda con `batch_pieces` NULL, los demás datos igual y existe la copia `before-schema-8-…`.
  - `a_render_with_fewer_pieces_ends_with_an_error`: con filas borradas y nada en marcha, `progress` da `left == 0` y `fetch_batch` da `Err`.

- [ ] **Paso 2: ejecutarlas y ver que fallan.** Para que fallen por su razón y no por no compilar, primero se añade la columna y un `judge` que siempre diga «completo».

- [ ] **Paso 3: escribir el juez y usarlo:**
  - `fetch_batch` llama a `judge`; si no está completo, sale con error y lista los huecos, 20 como mucho y «y {n} más». Con un lote de antes hace lo que decida el usuario (pregunta 2).
  - `write_outputs` comprueba **todos** los archivos con `Store::check` antes de escribir el primero. Se leen dos veces, y sirve también para `fusion job fetch`. No hace falta carpeta temporal. Si la carpeta ya existe, se escribe encima, como hoy.
  - `show_batch` imprime `Done: {done}/{expected}` y los huecos con el mismo tope. Para un lote de antes: «tamaño desconocido: lote anterior a esta versión».
  - Si lo único que falta son archivos y el lote terminó hace más de `KEEP_FILES`, los dos usan el texto que ya tiene `write_outputs`.
  - `render`: su bucle no cambia. Sale cuando no queda nada en marcha (`left == 0`) y entonces decide `fetch_batch`. Si `left` contara también los trozos que faltan, esperaría para siempre. `progress` corre cada 200 ms y **no** llama al juez.

- [ ] **Paso 4: ejecutarlas y ver que pasan.** `cargo test -p fusion-build`, `cargo test -p fusion-master` y `cargo test -p fusion-cli` → todo pasa.

- [ ] **Paso 5: commit.**

**Volver a la versión anterior:** un Master con esquema 7 se niega a abrir la base en 8 (`lib.rs:2415`). Hay que restaurar la copia `before-schema-8-…` con `fusion master restore`, y **se pierde lo enviado después**. Las órdenes nuevas no funcionan hasta arrancar el Master nuevo (`lib.rs:2496`). Se dice en las notas de la versión.

---

### Tarea 3: la limpieza cuenta por lote

**Archivos:**
- Modificar: `crates/fusion-master/src/jobs.rs`, `clean_files` (línea 763)
- Pruebas: en `jobs.rs`

- [ ] **Paso 1: escribir la prueba que falla.** `a_batch_keeps_its_files_until_its_last_piece_is_old`, con archivos envejecidos como en la prueba de la línea ~5712:
  - un trozo terminó hace 8 días y otro del mismo lote sigue `running`: `clean_files` no borra los archivos del primero;
  - cuando el segundo lleva 8 días terminado, sí los borra;
  - los de un trabajo suelto de hace 8 días se borran en los dos casos.

- [ ] **Paso 2: verla fallar.** Hoy borra los del primero.

- [ ] **Paso 3: el arreglo.** La consulta de lo que se necesita, línea 790, añade:

```sql
OR batch_id IN (
     SELECT batch_id FROM jobs WHERE batch_id IS NOT NULL
        AND (finished_ms IS NULL OR finished_ms >= ?1
             OR state IN ('queued', 'dispatched', 'running')))
```

  «Nunca mientras alguien los espere» es para las cadenas y no se hace aquí.

- [ ] **Paso 4: verla pasar** con `cargo test -p fusion-master`.

- [ ] **Paso 5: commit.**

---

### Tarea 4: que no falte ningún fotograma (solo si el usuario lo aprueba, pregunta 1)

Comprobado el 24-12-2026 con el Blender del ASUS y las órdenes de `render_args`, sin pasar por Fusion: una escena con «paso» 2 (`frame_step`) y fotogramas 1-4 escribe solo el 1 y el 3, y sale con 0. Con `--frame-jump 1` escribe los cuatro.

**Archivos:**
- Modificar: `crates/fusion-build/src/blender.rs` (`render_args`, línea 141), `crates/fusion-master/src/batch.rs` (`judge`)
- Pruebas: `batch.rs`, `blender.rs` y `crates/fusion-cli/tests/alfa1a_render.rs` (Blender falso)

- [ ] **Paso 1: reproducirlo con `fusion render` de verdad,** en el ASUS, con un Master y un Worker de laboratorio: una escena pequeña (16×16, 1 muestra) con paso 2 y `--frames 1-4`. Se espera que hoy termine bien con 2 fotogramas. Se guarda la salida. Si no pasa, la tarea se para y se dice.
- [ ] **Paso 2: escribir las pruebas que fallan:**
  - `a_render_piece_without_a_frame_is_not_complete`: un trozo `blender-render` 1-4 con los PNG 1 y 3 da `complete() == false` y nombra los que faltan; con los cuatro, está completo;
  - en `alfa1a_render.rs`, el Blender falso se salta un fotograma: `fusion render` sale con error y lo nombra;
  - `render_args` lleva `--frame-jump 1` antes de `--render-anim`.
- [ ] **Paso 3: el arreglo:**
  - `render_args` añade `--frame-jump 1`. La orden la monta el Worker, así que uno sin actualizar seguiría saltándoselos: por eso hace falta también lo siguiente;
  - `judge`: en un trozo de `blender::RENDER_TYPE` cuyos argumentos son su propio rango, tiene que haber un `frame_{n:06}.png` por fotograma. Si falta, `FileGone` con ese nombre. Así lo ven `render`, `show` y `fetch`.
- [ ] **Paso 4: verlas pasar** y repetir el paso 1: ahora salen los cuatro.
- [ ] **Paso 5: commit.**

**Límite:** si el tipo es `cacheable` y ya se guardó un resultado con fotogramas de menos, se reutilizaría y el lote seguiría incompleto, pero nunca pasaría por completo.

---

### Tarea 5: `fusion batch retry` (solo si el usuario lo aprueba, pregunta 3)

En dos partes. La **5b** se puede dejar para después.

**Archivos:**
- Modificar: `crates/fusion-cli/src/main.rs` (`enum BatchCommand`, línea 350, y su `match`, línea 791), `crates/fusion-master/src/batch.rs`, `crates/fusion-master/src/jobs.rs` (`retry`, línea 1732); en la 5b, `crates/fusion-build/src/artifact.rs`
- Pruebas: en `batch.rs` y `jobs.rs`

**5a. Sin `--check`: lo que el juez ya sabe que falta**

- Produce: `pub fn retry_batch(data_dir: &Path, batch: &str) -> Result<usize>`, que devuelve cuántos trozos vuelven a la cola:
  - los `NotDone` que no estén en marcha y los `FileGone`. Un trozo terminado al que le falta un archivo vuelve a `queued` con `outputs_json = NULL`;
  - comparte con `jobs::retry` el cambio de estado. `jobs::retry` sigue negándose con uno `completed`;
  - **se niega, y dice por qué, antes de poner nada en cola:**
    - si un trozo está fijado (`placement` NULL) a un Worker revocado: esperaría para siempre. Pasa con `--node`, y con `fusion render` si solo ayuda un equipo (`render.rs:143`);
    - si falta en el almacén un archivo de entrada;
    - si hay `Missing`: la fila ya no existe, y hay que volver a lanzar el lote.

- [ ] **Paso 1: escribir las pruebas que fallan:**
  - `batch_retry_redoes_only_what_is_missing`: con un trozo `cancelled`, uno con su archivo borrado, uno en marcha y uno sano, vuelven 2; al terminarlos, el lote está completo y se descarga;
  - `batch_retry_refuses_what_cannot_run`: los tres casos de arriba, y en ninguno cambia nada;
  - `job_retry_still_refuses_a_completed_job`.
- [ ] **Paso 2: verlas fallar.**
- [ ] **Paso 3: escribir `retry_batch` y la orden** `fusion batch retry <lote>`, con su ayuda en los dos idiomas.
- [ ] **Paso 4: verlas pasar** con `cargo test -p fusion-master` y `cargo test -p fusion-cli`.
- [ ] **Paso 5: commit.**

**5b. Con `--check`: también los dañados**

- `--check` lee entero cada archivo de los trozos completados (`Store::check`), **borra del almacén los que no coinciden** y sigue como la 5a, que ya los ve como `FileGone`.
- Borrarlos es imprescindible. Si el dañado sigue ahí:
  - `add_compressed` (`artifact.rs:479`) tira el archivo bueno que llega, porque ya hay uno con ese nombre;
  - en un tipo `cacheable`, `jobs.rs:3860` devuelve otra vez el dañado sin ejecutar nada, porque solo mira que exista. Al borrarlo, ese mismo código descarta el resultado guardado y lo calcula de nuevo.
- Produce: `Store::remove_damaged(&self, id) -> Result<bool>`, que toma el candado exclusivo, vuelve a comprobar y borra solo si sigue mal.

- [ ] **Paso 1: escribir las pruebas que fallan:**
  - `batch_retry_check_repairs_a_damaged_file`: se daña un `.zst`, `retry --check` devuelve 1, el trozo repite **el mismo contenido** y `fetch_batch` lo entrega bien;
  - lo mismo con un tipo `cacheable` y su resultado ya confirmado: se ejecuta de nuevo, no sale de la caché;
  - `remove_damaged` no borra un archivo sano.
- [ ] **Paso 2: verlas fallar. Paso 3: escribirlo. Paso 4: verlas pasar.** `cargo test -p fusion-build` y `cargo test -p fusion-master`.
- [ ] **Paso 5: commit.**

---

### Tarea 6: documentación

- [ ] ROADMAP: la línea de integridad pasa a hecha, con la fecha, los equipos y lo no probado.
- [ ] El diseño: estado «implementado (integridad)» y el orden corregido (pregunta 5).
- [ ] `docs/` y `docs/en/`: donde se explique `batch fetch`, `forget` y, si se hacen, `--partial` y `batch retry`. Se incluye el límite de la sección 6 del diseño: un Worker revocado pudo mentir antes, y el SHA-256 no lo detecta.

---

### Tarea 7: validación en equipos reales (ASUS, X280, T410)

**Montaje:**
- Master de laboratorio en el ASUS con su propia carpeta y Workers de laboratorio en los tres. **No se tocan el Master ni los Workers reales:** se miran sus procesos antes de empezar, porque sus números cambian al reiniciar.
- Antes de lanzar nada en el T410 o en el X280 se pide permiso al usuario. El X280 necesita además el de su dueño para cambios de red, instalaciones y suspensiones.
- El T410 es más lento: es buen candidato para «el Worker que se revoca a mitad» (Q3). Antes se mira con `fusion worker types` si tiene Blender. Si no, Q2 y Q3 se hacen con el tipo `piece` de `master_queue.py` y se anota.

- [ ] **Q1:** `bench/master_queue.py forget`, ya corregido, antes y después. Pasa si antes sale «PROBLEM» y después 8 de 8 con salida 0.
- [ ] **Q2:** lote real de Blender entre los tres; al acabar, se revoca y se olvida uno. Pasa si `batch show` dice todos los trozos y `batch fetch` da todos los fotogramas.
- [ ] **Q3:** igual, revocando el T410 a mitad. Pasa si `fusion render` sale con error y `batch show` señala los trozos que faltan. Con `batch retry` (5a), otro equipo los rehace y entonces sí se completa.
- [ ] **Q4:** se cambia un fotograma en el almacén del Master de laboratorio. Pasa si `batch fetch` falla sin escribir nada y `batch retry --check` (5b) repite solo ese trozo y la descarga sale bien.
- [ ] **Escena con paso 2** (Tarea 4), con un Worker actualizado y otro sin actualizar: con el primero salen todos los fotogramas; con el segundo, error que nombra los que faltan.
- [ ] **Migración:** se arranca el Master nuevo sobre una **copia** de la base del laboratorio. Pasa si existe la copia `before-schema-8-`, el `COUNT(*)` de cada tabla no cambia y los lotes de antes salen como diga la pregunta 2. Después se restaura la copia y arranca el Master anterior.
- [ ] **Coste,** con el ASUS sin otra carga: `bench/overhead.sh` contra la medida anterior, y `batch show` con un lote de 10 000 trozos.

---

## Junto al plan del panel

**Los dos tocan `jobs.rs`,** en funciones distintas. Por eso van en este orden:

1. El usuario revisa y guarda 7.0, que tiene cambios sin guardar en `fusion-cli/src/main.rs`.
2. Tareas 1-3 de este plan.
3. Tarea 1 del panel, ya con el esquema 8.
4. Las vistas del panel (sus Tareas 2-4) pueden ir a la vez que las Tareas 4 y 5 de aquí: no comparten archivos.

| | Integridad | Panel «Aplicaciones» |
|---|---|---|
| **Los dos** | `jobs.rs` (`queue_piece`, `copy_slow_pieces`, `write_outputs`, `clean_files`, `retry`, columnas) | `jobs.rs` (`result_origin`, `truncate`) |
| Solo uno | `lib.rs`, `batch.rs`, `render.rs`, `fusion-build` (`artifact.rs`, `blender.rs`), `fusion-cli/src/main.rs`, `bench/master_queue.py` | `dashboard.rs`, `dashboard/apps.rs`, `index.html`, `app.js`, `app.css` |
| Base de datos | sube a 8 (`batch_pieces`) | no cambia; lee `jobs` |

- Si `batch retry` repite un trozo, deja de estar `completed` y la fecha de «comprobado» de ese equipo en el panel puede retroceder. Es correcto.
- Las validaciones en equipos se hacen **una detrás de otra**: las dos usan el Master de laboratorio del ASUS.

## Preguntas para el usuario

El plan está escrito con la propuesta de cada una.

1. **¿`fusion render` hace siempre todos los fotogramas pedidos y comprueba que no falta ninguno?** (Tarea 4) Hoy, si la escena está guardada con «paso» 2, Blender hace uno de cada dos y Fusion no lo comprueba. No está en el diseño.
   - **Propuesta:** sí.
2. **¿Qué hace `batch fetch` con los lotes de antes de esta versión?** No guardaron su tamaño (en el Master real hay 13). Hay dos opciones:
   - **a) Negarse, salvo con `--partial`,** que entrega lo que haya y dice lo que sabe que falta. Rompe poco: los archivos se borran a los 7 días.
   - **b) Descargar con un aviso.** Sale como correcto aunque falte el final, que es el fallo que se quiere cerrar.
   - **En las dos, una regla puede demostrar que muchos están enteros.** Lo único que borra trozos es `forget`, y solo los de equipos revocados, cuya fecha de revocación se guarda. Si ningún equipo olvidado se revocó después de crear el lote (con un día de margen, por si cambió el reloj), no perdió ninguno. Se aplicaría una vez, al subir a la versión 8: a esos se les apunta como tamaño los trozos que tienen. El diseño dice que «no hay forma de saber si están enteros», así que esto lo cambia. No vale si alguien tocó la base a mano.
   - **Propuesta:** la a, con la regla. Prueba que se añadiría a la Tarea 2: un lote anterior y otro posterior a la revocación de un equipo olvidado; solo el posterior recibe tamaño.
3. **¿Se crea `fusion batch retry`?** (Tarea 5) El diseño habla de él como si existiera, y hoy solo hay `fusion job retry`, de uno en uno, que rechaza los terminados.
   - **Propuesta:** sí, en dos partes: primero repetir lo que falta (5a) y después `--check` para los archivos dañados (5b). Sin la 5b, un archivo dañado se detecta, pero no se puede reparar. Sin ninguna, Q3 se cierra con `fusion job retry`, y Q4 solo comprueba que se detecta.
4. **Un equipo revocado a mitad: ¿sus trozos vuelven solos a la cola para otro?** Hoy quedan cancelados y hay que repetirlos a mano. Sería un cambio en `revoke_node`, fuera del diseño.
   - **Propuesta:** no, por ahora. Basta con que nunca se den por completos.
5. **¿Se corrige el orden en el diseño?** Dice «7.0 → hora programada → esto», y ahora la integridad va antes que la hora programada.
   - **Propuesta:** sí.
