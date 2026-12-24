# Fase 7.0, lo que falta del aislamiento efectivo: plan de implementación

> **Para agentes:** sub-skill obligatoria: superpowers:subagent-driven-development o superpowers:executing-plans, tarea a tarea. Los pasos usan casillas (`- [ ]`).

**Objetivo:** completar el paso 7.0 de la especificación, la sección 7 «Aislamiento». Hoy ya están I1–I5 y C1–C6 (al arrancar y antes de cada trabajo con caja), `fusion doctor` y `fusion worker types`. Falta lo que queda de los límites, repetir la comprobación y el aviso de los tipos sin `"sandbox"`.

**Arquitectura:** un solo dato nuevo en el Worker, `Enforceable` (qué límites aplica de verdad: controlador delegado **y** su prueba L pasada). De él salen tres cosas: el rechazo de los límites pedidos que no se pueden aplicar, el anuncio al Master (`JobSupport`) y lo que muestra `fusion doctor`. La prueba de límites la hace el propio binario de Fusion dentro de un cgroup de prueba, igual que ya hace la comprobación de la caja (`isolation.rs`).

**Tecnología:** Rust, cgroups v2, bubblewrap y protobuf (prost), como el resto del Worker.

**Especificación:** [docs/superpowers/specs/2026-12-24-tipos-de-trabajo-ampliables-design.md](../specs/2026-12-24-tipos-de-trabajo-ampliables-design.md), sección 7 (y T9 y H1 de la sección 10).

## Restricciones globales

- **Sin commits ni cambios de versión.** El usuario hace los commits.
- Todos los mensajes, en los dos idiomas con `fusion_i18n::t!` (inglés y español), como el resto del código.
- «Pasar todo significa "puesta como se diseñó", no "imposible de romper"», y así lo dirán los mensajes (sección 7).
- **Un límite cuenta como aplicado** cuando se ha escrito **y se ha leído después con el mismo valor**, y su prueba (L1–L3) ha pasado en ese equipo.
- **El rechazo es de ese Worker:** el trabajo puede ir a otro **sin gastar intento** (`JobAccept { accepted: false, retry_later: true }`, como ya hace el rechazo de la caja en `executor.rs`).
- Sin límites pedidos, todo sigue como hoy: un Worker con `--allow-unlimited` corre los trabajos sin límite y el registro lo dice.
- Protocolo: solo **campos nuevos al final** de `JobSupport`. Un Master viejo los ignora; un Worker viejo los manda vacíos (`limits_known = false`), y entonces el Master se comporta como hoy.
- **Fusion nunca edita `job-types.json`** por su cuenta.
- Nada se da por terminado sin la Tarea 7 (hardware real: ASUS, X280 y T410).
- No tocar los archivos de otras sesiones activas. Antes de editar `crates/fusion-master/src/jobs.rs` o `crates/fusion-cli/src/main.rs`, comprobar que la sesión de la hora programada (`--at`) no los tiene a medias.

## Fuera de este plan

- La **versión B** de la transición de `"sandbox"` (el tipo sin esa línea queda apagado) y la comprobación del actualizador antes de instalarla. Van en la versión siguiente a la que lleve este plan (sección 7, tabla de versiones).
- `requires_limits` de las fichas: es de 7a, sin fichas todavía.

## Atención en la revisión

1. **Una máquina sin contabilidad de swap** (sin `memory.swap.max`): un trabajo con `--memory` debe seguir funcionando y no debe considerarse que su caja falla. Se prueba en la Tarea 3.
2. **Una comprobación que no se puede hacer porque la máquina va cargada** no es lo mismo que una caja abierta. Ya lo distingue `JobRegistry::checked` con `MAX_UNCHECKED`, y la repetición periódica (Tarea 5) debe usar el mismo criterio. Se prueba en la Tarea 5.
3. **Un Worker que pierde un límite después de arrancar** (falla L al repetir la prueba) rechaza desde ese momento los trabajos que lo piden, aunque el Master todavía lo anuncie como capaz. No debe gastar intentos ni quedarse en bucle. Se prueba en la Tarea 2.
4. **Un Master nuevo con Workers viejos** (sin `limits_known`): reparte como hoy, sin rechazar a nadie por los límites. Se prueba en la Tarea 3.
5. **El aviso de tipos sin `"sandbox"`** no debe salir para los tipos con `"adapter"` (ya usan caja) ni para los que dicen `"sandbox": false`. Se prueba en la Tarea 6.

---

### Tarea 1: forzar los límites (L1–L3) y calcular `Enforceable`

**Archivos:**
- Modificar: `crates/fusion-worker/src/isolation.rs` (orden oculta nueva y funciones)
- Modificar: `crates/fusion-worker/src/lib.rs` (calcularlo al arrancar, junto a `registry.check_isolation`)
- Test: `crates/fusion-worker/src/isolation.rs` (unitarios) y `crates/fusion-cli/tests/phase7_isolation.rs` (con cgroups reales)

**Interfaces:**
- Produce:
  - `pub struct Enforceable { pub memory: bool, pub cpu: bool, pub pids: bool }`, con `Default` (todo falso) y `Clone`, `Copy`, `Debug` y `PartialEq`.
  - `pub fn force_limits(manager: &fusion_resources::CgroupManager, binary: &Path) -> (Enforceable, Vec<Finding>)`.
  - `pub(crate) fn judge_limits(controllers: fusion_resources::Controllers, outcome: &LimitOutcome) -> (Enforceable, Vec<Finding>)`.
  - `pub(crate) struct LimitOutcome { pub memory_killed: bool, pub oom_kills: u64, pub pids_refused: bool, pub throttled: u64 }`.
  - Códigos de hallazgo nuevos: `L1`, `L2` y `L3`. Son problemas, no notas `N`.

- [ ] **Paso 1: escribir el test que falla** `limits_count_only_when_their_test_passed`. Debe comprobar:
  - con los tres controladores y `LimitOutcome { memory_killed: true, oom_kills: 1, pids_refused: true, throttled: 3 }`, sale `Enforceable { memory: true, cpu: true, pids: true }` y ningún hallazgo;
  - con `throttled: 0`, sale `cpu: false` y un hallazgo `L3`;
  - con `memory_killed: false`, sale `memory: false` y `L1`; con `pids_refused: false`, `pids: false` y `L2`;
  - con `Controllers { memory: false, .. }`, sale `memory: false` **sin** hallazgo `L1`, porque un controlador que no está no es un fallo de la prueba;
  - y `Finding::explain` de `L1`, `L2` y `L3` no está vacío y lleva su código entre paréntesis.
- [ ] **Paso 2:** ejecutar `CARGO_TARGET_DIR=target/host cargo test -p fusion-worker limits_count_only` en el host. Esperado: no compila (faltan los tipos).
- [ ] **Paso 3: implementar `judge_limits`**, y en `Finding::explain` los textos de L1–L3. Ejemplos: «la memoria no se frena: pasó de su límite sin que el kernel lo parara (L1)», «puede abrir más procesos que su límite (L2)», «la CPU no se frena por encima de su cuota (L3)».
- [ ] **Paso 4:** el test pasa.
- [ ] **Paso 5: implementar la carga de la prueba**, con la orden oculta `LIMITS_ARG = "__fusion-limits"`, atendida dentro de `maybe_run_isolation_check` (que ya se llama primero en los dos `main`).
  - Con el argumento `memory`: reserva y escribe 128 MiB.
  - Con `pids`: intenta lanzar 16 hijos de `/proc/self/exe __fusion-limits sleep`. Termina con código 0 si alguno se rechaza (EAGAIN) y con 1 si salen los 16.
  - Con `spin`: CPU durante 1,5 s.
  - Con `sleep`: espera 2 s.
- [ ] **Paso 6: implementar `force_limits`.**
  - Crea un cgroup de prueba `limits-check-<uuid>` con `manager.create_job`, con límites de 32 MiB, 8 procesos y 100 milinúcleos (`Limits`).
  - Lanza las tres cargas a través del lanzador que ya existe: `binary __fusion-job-exec <procs_file> binary __fusion-limits <carga>`.
  - Lee `memory.events` (`oom_kill`) y `cpu.stat` (`nr_throttled`) del cgroup.
  - Llama a `judge_limits` y borra el cgroup.
  - Si no hay `CgroupManager`, devuelve `(Enforceable::default(), vec![])`.
- [ ] **Paso 7: llamarla al arrancar** en `lib.rs`, después de `registry.check_isolation`. Guardar el resultado en `Arc<std::sync::RwLock<Enforceable>>`, que se pasa a `Executor` (Tarea 2) y al bucle de repetición (Tarea 5). Escribir cada hallazgo como «AVISO: …», igual que `check_isolation`.
- [ ] **Paso 8: test con cgroups reales** `the_real_limits_are_enforced`, en `phase7_isolation.rs`. Con un `CgroupManager` real, `force_limits` devuelve los tres a `true` y ningún hallazgo. Sin cgroups delegados, se salta, como hace `bwrap()` con `FUSION_REQUIRE_SANDBOX`, pero con `FUSION_REQUIRE_CGROUPS`.
- [ ] **Paso 9:** `cargo test -p fusion-worker` y `cargo test -p fusion-cli --test phase7_isolation` pasan en el ASUS.

### Tarea 2: rechazar los límites pedidos que no se pueden aplicar

**Archivos:**
- Modificar: `crates/fusion-worker/src/executor.rs`, la preparación del trabajo, donde hoy está el rechazo de CPU sin controlador («job asks for a CPU limit, but the cpu controller is not delegated…»).
- Test: `crates/fusion-worker/src/executor.rs` (tests del módulo).

**Interfaces:**
- Consume: `Enforceable` y su `Arc<RwLock<Enforceable>>` (Tarea 1).
- Produce: `pub(crate) fn refused_limit(requested: &Limits, enforceable: Enforceable, why_none: Option<&str>) -> Option<String>`.

- [ ] **Paso 1: escribir el test que falla** `a_limit_the_worker_cannot_apply_is_refused_even_with_allow_unlimited`. Debe comprobar:
  - `refused_limit(&Limits { memory_max_bytes: Some(1 << 30), ..Default::default() }, Enforceable { memory: false, cpu: true, pids: true }, None)` es `Some(texto)`, y el texto contiene «memory» en inglés o «memoria» en español;
  - lo mismo con CPU («CPU») y con procesos («process» o «procesos»);
  - con `Limits::default()` (nada pedido) es `None`, aunque `Enforceable` sea todo falso;
  - con todo aplicable es `None`;
  - con `why_none = Some("cgroups v2 unavailable")` el texto contiene esa razón.
- [ ] **Paso 2:** el test falla (no existe la función).
- [ ] **Paso 3: implementar `refused_limit`.** Primero el límite de memoria, luego CPU y luego procesos.
  - Mensaje: «el trabajo pide límite de {memoria|CPU|procesos} y este Worker no puede aplicarlo: {razón}», en los dos idiomas.
  - La razón es `why_none` si no hay cgroups (`policy.cgroups_unavailable_reason`), o «su prueba no pasó o el controlador no está delegado; mira `fusion doctor`».
- [ ] **Paso 4: usarla en la preparación**, sobre los límites **pedidos** (`requested`, antes de mezclarlos con el presupuesto) y **antes** de `None if self.policy.allow_unlimited`. Sustituye al rechazo de CPU de hoy. Al rechazar, devolver `JobAccept { accepted: false, retry_later: true, reason }`.
- [ ] **Paso 5: test de ejecutor** `a_job_with_a_limit_goes_elsewhere_when_unlimited_is_allowed`, con el `executor()` de los tests y `policy.cgroups = None`, `allow_unlimited = true`:
  - un trabajo con `memory_max_bytes` da un `Event::Accept` con `accepted == false` y `retry_later == true`;
  - el mismo trabajo sin límites termina en `Event::Complete`.
- [ ] **Paso 6:** `cargo test -p fusion-worker` pasa. Los tests que esperaban el rechazo de CPU con el texto viejo se actualizan al nuevo.

### Tarea 3: anunciar al Master qué límites aplica cada Worker

**Archivos:**
- Modificar: `crates/fusion-proto/proto/fusion.proto` (`JobSupport`, campos nuevos al final).
- Modificar: `crates/fusion-worker/src/lib.rs` (donde se construye `JobSupport`).
- Modificar: `crates/fusion-master/src/assign.rs` (`Wanted` y `check`).
- Modificar: `crates/fusion-master/src/jobs.rs` (solo `waiting_job` y su `WAITING`, para leer `pids_max`).
- Test: `crates/fusion-master/src/assign.rs` (tests del módulo).

**Interfaces:**
- Consume: `Enforceable` (Tarea 1).
- Produce:
  - en `JobSupport`: `bool limits_known = 13; bool limit_memory = 14; bool limit_cpu = 15; bool limit_pids = 16;`, con el comentario «Phase 7.0: limits it really applies (controller delegated and its test passed). limits_known false: an older Worker; the Master then sends as before»;
  - `Wanted.pids_max: Option<u64>`.

- [ ] **Paso 1: escribir el test que falla** `a_job_with_a_limit_goes_only_where_the_worker_applies_it`, en `assign.rs`, con el `worker(...)` de los tests:
  - un Worker con `limits_known: true, limit_memory: false` y un trabajo con `memory_max_bytes: Some(1 << 30)`: `check` da `Err`, y el texto contiene «memory» o «memoria»;
  - el mismo trabajo sin límites: `check` da `Ok`;
  - un Worker con `limits_known: false` (viejo) y el trabajo con memoria: `Ok`, como hoy;
  - lo mismo para `cpu_millicores` con `limit_cpu` y para `pids_max` con `limit_pids`.
- [ ] **Paso 2:** el test falla (no existen los campos).
- [ ] **Paso 3:** añadir los campos al proto y `Wanted.pids_max`. En `assign::check`, después de las comprobaciones de tipo y de red, rechazar con «no puede limitar {la memoria|la CPU|los procesos}» si `limits_known` y el límite pedido no se aplica. Leer `pids_max` en `waiting_job` igual que `memory_max_bytes`.
- [ ] **Paso 4:** en `lib.rs`, rellenar los cuatro campos desde `Enforceable`, con `limits_known: true`.
- [ ] **Paso 5:** `cargo test -p fusion-master assign` y `cargo test --workspace --no-fail-fast` pasan. Contar los resultados con `test result: (\w+)\. (\d+) passed; (\d+) failed` sobre la salida guardada en un archivo.

### Tarea 4: I6, los límites leídos desde fuera y el proceso dentro de su cgroup

**Archivos:**
- Modificar: `crates/fusion-resources/src/lib.rs` (`apply_limits` y una función de pertenencia).
- Modificar: `crates/fusion-worker/src/executor.rs` (después de lanzar el trabajo con cgroup).
- Test: `crates/fusion-resources/src/lib.rs` (tests del módulo).

**Interfaces:**
- Produce:
  - `pub fn cgroup_of(proc_cgroup: &str) -> Option<&str>`, la ruta de la línea `0::` de `/proc/<pid>/cgroup`;
  - `pub fn in_cgroup(pid: u32, cgroup: &Path, root: &Path) -> bool`, donde `root` es `/sys/fs/cgroup`.

- [ ] **Paso 1: escribir los tests que fallan.**
  - `swap_limit_is_set_and_read_back_when_the_kernel_has_it`: en un directorio temporal usado como cgroup (como el test `headroom_…`), con un `memory.swap.max` vacío creado de antemano, `apply_limits` con memoria deja `memory.swap.max` en `0`.
  - El mismo test sin ese archivo: `apply_limits` devuelve `Ok`, porque la máquina no tiene contabilidad de swap (Atención 1).
  - `a_process_is_found_in_its_own_cgroup`: `cgroup_of("0::/user.slice/a/jobs/x\n")` es `Some("/user.slice/a/jobs/x")`; con la línea de cgroups v1 `"1:name=systemd:/x"` es `None`.
- [ ] **Paso 2:** los tests fallan.
- [ ] **Paso 3: implementar.**
  - En `apply_limits`, si existe `memory.swap.max`, escribir `0` y comprobar con `applied`. Si falta, no es un error.
  - `cgroup_of` e `in_cgroup` (leer `/proc/<pid>/cgroup` y comparar con `cgroup` sin el prefijo `root`).
- [ ] **Paso 4: en el ejecutor, tras lanzar un trabajo con cgroup**, comprobar `in_cgroup(child_pid, job_cgroup.path(), Path::new("/sys/fs/cgroup"))` hasta 20 veces cada 10 ms. El lanzador entra en su cgroup y luego hace `exec`, así que puede tardar un instante. Si no entra:
  - matar el grupo del trabajo;
  - devolver un fallo de tipo `Error` con «el trabajo no quedó dentro de su cgroup (I6)»;
  - y anotarlo con `registry.checked(Some(tipo), true, &Err(...))`.
- [ ] **Paso 5:** `cargo test -p fusion-resources -p fusion-worker` pasan.

### Tarea 5: repetir la comprobación (cambio de `bwrap` o kernel, suspensión, cada día)

**Archivos:**
- Modificar: `crates/fusion-worker/src/isolation.rs` (decisión pura).
- Modificar: `crates/fusion-worker/src/job_types.rs` (`JobRegistry::sandbox_lost`).
- Modificar: `crates/fusion-worker/src/lib.rs` (tarea periódica).
- Test: `crates/fusion-worker/src/isolation.rs`.

**Interfaces:**
- Consume: `check`, `verdict`, `force_limits` y `Arc<RwLock<Enforceable>>` (Tarea 1).
- Produce:
  - `pub(crate) struct Snapshot { pub bwrap_sha256: String, pub kernel: String, pub boot_id: String, pub boottime: Duration, pub monotonic: Duration, pub checked: Duration }`, donde `checked` es el momento de la última comprobación en reloj monótono;
  - `pub(crate) enum Due { Changed(&'static str), Resumed, Daily }`;
  - `pub(crate) fn due(last: &Snapshot, now: &Snapshot) -> Option<Due>`;
  - `pub fn sandbox_lost(&self, why: &str)` en `JobRegistry`, que apaga todos los tipos con caja con el mecanismo `lost` que ya existe, para que el Master se entere.

- [ ] **Paso 1: escribir el test que falla** `the_sandbox_is_checked_again_when_something_changed`:
  - con otro `bwrap_sha256`, es `Some(Changed("bubblewrap"))`;
  - con otro `kernel`, `Some(Changed("kernel"))`;
  - si `boottime` creció 60 s más que `monotonic`, `Some(Resumed)`, porque el equipo estuvo suspendido;
  - con 24 h desde `checked`, `Some(Daily)`;
  - sin cambios y 1 h después, `None`.
- [ ] **Paso 2:** el test falla.
- [ ] **Paso 3: implementar `due`.** El umbral de suspensión es 30 s de diferencia entre `boottime` y `monotonic`. Los relojes se leen con `nix::time::clock_gettime` (`CLOCK_BOOTTIME`, `CLOCK_MONOTONIC`); el kernel, con `nix::sys::utsname::uname().release()`; `boot_id`, de `/proc/sys/kernel/random/boot_id`.
- [ ] **Paso 4: tarea periódica en `lib.rs`.** Cada 10 minutos, si `due` da algo:
  - repite `check` y `force_limits` en `spawn_blocking`;
  - escribe el motivo en el registro del Worker («caja comprobada otra vez: kernel nuevo», etc.);
  - si `verdict` falla, llama a `sandbox_lost(why)`, salvo que la comprobación no se pudiera hacer (Atención 2: `Err` de `check` cuenta como «no mirada», y solo apaga tras `MAX_UNCHECKED` veces seguidas, igual que `checked`);
  - actualiza `Enforceable`, que la Tarea 2 lee en cada trabajo.
- [ ] **Paso 5: test** `a_lost_limit_is_refused_from_then_on`, a nivel de ejecutor: cambiar el `Arc<RwLock<Enforceable>>` a `memory: false` y enviar un trabajo con `--memory` da `accepted == false`, `retry_later == true` (Atención 3).
- [ ] **Paso 6:** `cargo test -p fusion-worker` pasa.

### Tarea 6: aviso de los tipos sin `"sandbox"` (versión A)

**Archivos:**
- Modificar: `crates/fusion-worker/src/job_types.rs` (al cargar y en `report`).
- Modificar: `crates/fusion-cli/src/doctor.rs` (enseñar esos avisos).
- Modificar: `docs/tipos-de-trabajo.md` y `docs/en/job-types.md`.
- Test: `crates/fusion-worker/src/job_types.rs`.

**Interfaces:**
- Produce: `pub(crate) fn sandbox_unsaid(name: &str, file: &Path) -> String`, con el texto exacto de la especificación.

- [ ] **Paso 1: escribir el test que falla** `a_type_that_does_not_say_sandbox_is_warned_with_both_ways_out`. Con un `job-types.json` temporal con `backup` (sin `"sandbox"`), `aislado` (`"sandbox": true`), `abierto` (`"sandbox": false`) y uno con `"adapter": "blender"`, `JobRegistry::report` debe dar:
  - en `backup`, un aviso que contiene `"sandbox": true` y `"sandbox": false`;
  - en los otros tres, ningún aviso de ese tipo (Atención 5).
  - Además, `backup` **no** queda apagado: es la versión A, «funciona igual».
- [ ] **Paso 2:** el test falla.
- [ ] **Paso 3: implementar `sandbox_unsaid`** con este texto en español (y su traducción al inglés):

```text
El tipo "{name}" ({file}) no dice si usa la caja. Añade una de estas líneas:
  "sandbox": true    aislado: sin red y sin tus archivos. Pruébalo con: fusion worker types
  "sandbox": false   con acceso a todo lo de tu usuario, como hasta ahora
```

- [ ] **Paso 4: usarla en tres sitios.**
  - Al cargar el registro: un `eprintln!` por tipo, como los «AVISO» de hoy.
  - En `report`, dentro de `warnings`.
  - En `fusion doctor`, una línea `Mark::Warn` por tipo, leyendo `JobRegistry::report(worker_dir)`.
  - Los tipos con `adapter` y los que dicen `"sandbox"` no avisan.
- [ ] **Paso 5: documentación**, en los dos idiomas:
  - el aviso;
  - que la próxima versión apagará esos tipos;
  - el cambio de `--allow-unlimited` (Tarea 2);
  - qué se comprueba y cuándo (Tareas 1, 4 y 5), con la frase de «puesta como se diseñó».
- [ ] **Paso 6:** `cargo fmt --check`, `cargo clippy --workspace --all-targets` sin avisos y `cargo test --workspace --no-fail-fast` pasan en el ASUS.

### Tarea 7: hardware real (H1 de la especificación) y cierre

**Archivos:**
- Modificar: `ROADMAP.md` (una línea con lo medido, solo hechos).
- Crear: `target/rm/f70/informe.md` (resultados y salidas).

- [ ] **Paso 1:** compilar el binario de release en el ASUS (`CARGO_TARGET_DIR=target/host cargo build --release -q -p fusion-cli`). Llevarlo a los Workers de laboratorio del X280 y del T410, guardando antes el binario anterior y su `job-types.json`. **Nunca a los Workers reales.**
- [ ] **Paso 2:** en los tres equipos, `fusion doctor --data-dir <laboratorio>`. Esperado: caja «puesta como se diseñó», los tres límites aplicados y el aviso de `"sandbox"` en los tipos que no lo dicen. Si falla en un equipo, que lo rechace y diga por qué (H1).
- [ ] **Paso 3:** en los tres, con `FUSION_REQUIRE_SANDBOX=1 FUSION_REQUIRE_CGROUPS=1`, `cargo test -p fusion-cli --test phase7_isolation` donde haya cargo. Donde no lo haya, el binario y `fusion doctor` bastan para L1–L3.
- [ ] **Paso 4: trabajos reales.**
  - Un trabajo con `--memory` a un Worker de laboratorio arrancado sin cgroups y con `--allow-unlimited`: va a otro Worker y no gasta intento.
  - El mismo trabajo sin límites: corre allí.
  - Un trabajo normal con caja en los tres: termina, y su registro no tiene hallazgos.
- [ ] **Paso 5:** suspender un equipo (el X280, con permiso de su dueño) y comprobar que al volver el registro dice «caja comprobada otra vez: al volver de una suspensión».
- [ ] **Paso 6:** anotar en `ROADMAP.md`, bajo la Fase 7, solo lo medido, con fecha y equipos. Dejar a los Workers de laboratorio como estaban (binarios y `job-types.json` guardados).
