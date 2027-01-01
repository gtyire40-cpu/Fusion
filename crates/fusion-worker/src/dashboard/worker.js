// The Worker's own panel: reads /api/v1/worker and does what
// `fusion worker pause|resume|budget` do. Styles are the Master dashboard's.
"use strict";

const T = {
  en: {
    skip: "Skip to content", worker: "Worker", nav_worker: "This Worker", panel: "Panel", panel_master: "Administration", panel_worker: "Worker",
    panel_none: "The Master's dashboard is not running on this machine (fusion master start --dashboard).",
    refresh: "Refresh", fold: "Fold", unfold: "Unfold", cancel: "Cancel", close: "Close",
    state_title: "State", pause: "Pause", resume: "Resume",
    pause_about: "Paused, its jobs are frozen without losing their work and the Master sends it nothing new. It stays paused after a restart, until you resume it.",
    budget_title: "Budget for jobs", col_cpus: "CPUs", col_memory: "Memory", col_pids: "Processes",
    budget_now: "Now", budget_options: "Its options", budget_file: "Set here", budget_machine: "This machine",
    budget_set: "Apply", budget_reset: "Back to its options",
    budget_about_master: "The Master may also change it from its dashboard (--allow-master-budget).",
    budget_about_local: "Only this machine changes it: the Master may not (started without --allow-master-budget).",
    jobs_title: "Its recent jobs", col_job: "Job", col_type: "Type", col_started: "Started", col_took: "Took", col_result: "Result", col_output: "Output",
    jobs_about: "The last 20 jobs since the Worker started, with the end of their output. Compilation units are not listed.",
    jobs_none: "No jobs since the Worker started.", running: "running", ok: "done", failed: "failed", rejected: "rejected",
    show: "Show", hide: "Hide", stdout: "Output", stderr: "Errors", empty: "(nothing)",
    helps_title: "What this machine helps with", helps_about: "Tick it and that is all: this machine lends its power to the other machines of its Master. Unticking it undoes it.",
    help_blender: "Help with Blender: renders frames of the animations sent from the Master", help_compile: "Help compiling: builds parts of C and C++ projects",
    help_live: "It helps.", help_off: "It does not help.", help_own: "It already helps, set in its job-types.json or its start options: it is taken away there.",
    help_applying: "It applies by itself as soon as this machine ends what it is doing. Until then it takes no new jobs.", help_no: "Ticked, but it cannot help: {why}", help_checking: "Checking that it can work here…",
    done_help: "Saved: it applies in a few seconds.",
    types_title: "Job types", types_about: "What this machine can do. A sheet is a file in its types.d folder that describes one command; this machine's owner authorises it here, for those exact bytes. It is read when the Worker starts: restart it after a change.",
    types_file: "From", types_none: "Only the built-in types (echo, sleep).", types_loading: "Reading them…",
    type_ready: "ready", type_off: "WON'T WORK", type_careful: "careful", type_sheet: "sheet", type_unauthorised: "not authorised here",
    type_allow: "Authorise…", type_remove: "Remove", type_program: "Program (absolute path on this machine)",
    type_seconds: "Longest a job of it may take, in seconds (empty: as its sheet says)",
    type_read_only: "Folders it may read besides the system's, one per line",
    type_closed: "Show it nothing else of the system: only its program and the libraries it uses",
    type_look_title: "Authorise the sheet {name}?", type_look_text: "Fusion runs its program in the sandbox, with no network and none of your files. Check these and it shows you the whole command before authorising it.",
    type_look_ok: "See it", type_allow_title: "Authorise {name} on this machine?",
    type_allow_text: "This format is being tried out: it may change in a later version.", type_allow_ok: "Authorise it",
    type_remove_ask: "Remove the sheet {name}?", type_remove_text: "Its authorisation and its file go from this machine. The Master stops being offered it when the Worker restarts.",
    done_type_allow: "Authorised. Restart the Worker to offer it.", done_type_remove: "Sheet removed.",
    cache_title: "Local build cache", cache_clear: "Empty it", cache_about: "What fusion build compiled on this machine. Emptying it only makes the next build slower.",
    cache_path: "Folder", cache_holds: "Holds", cache_items: "{n} entries, {size}", cache_none: "Not created yet.",
    cache_ask: "Empty the local build cache?", cache_ask_text: "Its entries are deleted; the next build compiles them again.",
    start_title: "How it was started", start_about: "Start options change only with a restart, which is done in its terminal.",
    f_name: "Name", f_id: "ID", f_master: "Master", f_since: "Connected since", f_paused: "Paused", f_units: "Compilation units", f_data: "Data folder", f_version: "Version",
    f_master_budget: "Master may change its budget",
    yes: "yes", no: "no", none_master: "not connected", connected: "Connected", disconnected: "Without Master", down: "The Worker does not answer",
    updated: "Updated {time}", error_stale: "The Worker has not answered for {ago}: this is its last known state.", error_never: "The Worker does not answer. Is it still running?",
    done_pause: "Paused: its jobs are frozen within a second.", done_resume: "Resumed: it takes work again within a second.",
    done_budget: "Budget changed: it applies within a second. Running jobs go on.", done_reset: "Budget back to its options within a second.",
    apps_title: "Applications", apps_share: "The Master may", apps_off: "Off: see nothing", apps_see: "See their names",
    apps_use: "See and use them",
    apps_what: "Tick the applications that you want to",
    what_prefer: "Go first, at full speed (FCM)",
    what_ahead: "Load ahead (Predictive Compute)",
    what_shaders: "Keep their drawing prepared (FCC)",
    what_room: "Have this machine free for them",
    apps_about: "With «See», the Master gets the name and kind of each application, never paths, commands or what is open. With «See and use», whoever manages the Master may also open one of this list, watch it from outside while it is used and choose what is ticked below. Nothing else: no other program can be started, nor its windows or files seen.",
    apps_room_about: "While one is open, this machine takes no new jobs (what runs stays) and the Master is only told «busy». Marking a browser you keep open all day leaves this machine without work for Fusion; it makes sense for games or video editing. It is recognised by how the desktop opened it or by its program, and Steam's and Lutris' games by them: one started through an interpreter (Python, Java…) may not be. Fusion's own jobs never count.",
    apps_search: "Search", apps_none: "No application in this machine's menu.", apps_free: "None of the marked ones is open.",
    apps_busy: "Busy: {name} is open; it takes no new jobs.", apps_watched: "Your Master is watching {name} from outside, to see what suits it. Close it, or take that permission away, to stop it.", f_busy: "Busy for you",
    done_apps_see: "The Master sees the names of this machine's applications within 2 seconds.",
    done_apps_use: "The Master may open, watch and speed up this machine's applications from now on.", done_apps_off: "This machine no longer shares its applications.",
    prefer_about_only: "While one is open, the other programs let it through when they compete. This machine has no speed setting Fusion can change. It ends when it closes, when you untick it or when the Worker stops. If you notice something odd, untick it.",
    prefer_about: "While one is open, the other programs let it through when they compete and, if this machine is plugged in, it goes at full speed. It ends when it closes, when you untick it or when the Worker stops, and everything goes back. If you notice something odd, untick it.",
    ahead_about: "While one is open, Fusion notes which files it reads, only on this machine. The next times it has them in memory before you open it, without taking more than half of what is free. It is noticed the first time after switching on, with what reads a lot.",
    shaders_about: "The graphics driver throws away what it prepared when it gets to 1 GB, and preparing it again causes stutters. With this, up to 10 GB are kept. It counts for all the programs of your session, from the next time you log in.",
    chosen_title: "Switched on",
    prefer_speed: "This machine is at full speed for it.",
    ahead_some: "{size} ready to load ahead.",
    ahead_none: "Open it once for a minute so that Fusion learns what it reads.",
    prefer_on: "On now: it goes first.", prefer_waits: "It will be given when you open it.", prefer_shared: "The system did not let Fusion move it away from the programs it was opened with: it goes on as always.", prefer_failed: "The system refused it: it goes on as always.",
    done_room: "Ticked: it applies within 2 seconds.", done_unroom: "Unticked: everything goes back within 2 seconds.",
    done_cache: "Local build cache emptied.", e_request: "That request is not valid.", e_origin: "Refused: the request did not come from this page.",
    e_budget_empty: "Write at least one value.",
    pref_lang: "Language", lang_auto: "Same as this Worker", pref_poll: "Refresh", poll_2: "Every 2 s", poll_5: "Every 5 s",
    poll_10: "Every 10 s", poll_off: "Paused (refresh button only)", pref_clock: "Clock", clock_24: "24 hours", clock_12: "12 hours",
    pref_note: "These three are saved in this browser, only for this panel.",
    settings_title: "Settings", pref_open: "Open Fusion from the menu", open_ask: "Ask each time", open_window: "In its window (~500 MB)",
    open_browser: "In the browser (~50 MB)", done_open: "Saved: Fusion opens like that from now on.",
    open_about: "Its own window carries a browser inside and uses much more memory than a tab of your usual browser.",
  },
  es: {
    skip: "Saltar al contenido", worker: "Worker", nav_worker: "Este Worker", panel: "Panel", panel_master: "Administración", panel_worker: "Worker",
    panel_none: "La dashboard del Master no está en marcha en este equipo (fusion master start --dashboard).",
    refresh: "Actualizar", fold: "Plegar", unfold: "Desplegar", cancel: "Cancelar", close: "Cerrar",
    state_title: "Estado", pause: "Pausar", resume: "Reanudar",
    pause_about: "En pausa, sus trabajos se congelan sin perder lo hecho y el Master no le manda nada nuevo. Sigue en pausa tras reiniciar, hasta que lo reanudes.",
    budget_title: "Presupuesto para trabajos", col_cpus: "CPU", col_memory: "Memoria", col_pids: "Procesos",
    budget_now: "Ahora", budget_options: "Sus opciones", budget_file: "Fijado aquí", budget_machine: "Este equipo",
    budget_set: "Aplicar", budget_reset: "Volver a sus opciones",
    budget_about_master: "El Master también puede cambiarlo desde su dashboard (--allow-master-budget).",
    budget_about_local: "Solo lo cambia este equipo: el Master no puede (arrancó sin --allow-master-budget).",
    jobs_title: "Sus últimos trabajos", col_job: "Trabajo", col_type: "Tipo", col_started: "Empezó", col_took: "Tardó", col_result: "Resultado", col_output: "Salida",
    jobs_about: "Los últimos 20 trabajos desde que arrancó el Worker, con el final de su salida. Las unidades de compilación no salen.",
    jobs_none: "Ningún trabajo desde que arrancó el Worker.", running: "en marcha", ok: "terminado", failed: "falló", rejected: "rechazado",
    show: "Ver", hide: "Ocultar", stdout: "Salida", stderr: "Errores", empty: "(nada)",
    helps_title: "Con qué ayuda este equipo", helps_about: "Márcalo y ya está: este equipo presta su potencia a los demás equipos de su Master. Al desmarcarlo, se deshace.",
    help_blender: "Ayudar con Blender: hace fotogramas de las animaciones que manda el Master", help_compile: "Ayudar a compilar: construye partes de proyectos en C y C++",
    help_live: "Ayuda.", help_off: "No ayuda.", help_own: "Ya ayuda, puesto en su job-types.json o en sus opciones de arranque: se quita allí.",
    help_applying: "Se aplica solo en cuanto este equipo acabe lo que está haciendo. Hasta entonces no recibe trabajos nuevos.", help_no: "Marcado, pero no puede ayudar: {why}", help_checking: "Comprobando que aquí puede funcionar…",
    done_help: "Guardado: se aplica en unos segundos.",
    types_title: "Tipos de trabajo", types_about: "Lo que este equipo sabe hacer. Una ficha es un archivo de su carpeta types.d que describe una orden; el dueño de este equipo la autoriza aquí, para esos bytes exactos. Se leen al arrancar el Worker: reinícialo tras un cambio.",
    types_file: "De", types_none: "Solo los tipos de fábrica (echo, sleep).", types_loading: "Leyéndolos…",
    type_ready: "listo", type_off: "NO FUNCIONA", type_careful: "cuidado", type_sheet: "ficha", type_unauthorised: "sin autorizar aquí",
    type_allow: "Autorizar…", type_remove: "Quitar", type_program: "Programa (ruta absoluta en este equipo)",
    type_seconds: "Tiempo máximo de un trabajo suyo, en segundos (vacío: lo que diga su ficha)",
    type_read_only: "Carpetas que puede leer además de las del sistema, una por línea",
    type_closed: "No mostrarle nada más del sistema: solo su programa y las bibliotecas que usa",
    type_look_title: "¿Autorizar la ficha {name}?", type_look_text: "Fusion ejecuta su programa en la caja, sin red y sin tus archivos. Revisa esto y te enseña la orden entera antes de autorizarla.",
    type_look_ok: "Verla", type_allow_title: "¿Autorizas {name} en este equipo?",
    type_allow_text: "Este formato está en pruebas: puede cambiar en otra versión.", type_allow_ok: "Autorizarla",
    type_remove_ask: "¿Quitar la ficha {name}?", type_remove_text: "Su autorización y su archivo salen de este equipo. El Master deja de tenerla cuando se reinicie el Worker.",
    done_type_allow: "Autorizada. Reinicia el Worker para ofrecerla.", done_type_remove: "Ficha quitada.",
    cache_title: "Caché local de compilación", cache_clear: "Vaciarla", cache_about: "Lo que fusion build compiló en este equipo. Vaciarla solo hace más lenta la próxima compilación.",
    cache_path: "Carpeta", cache_holds: "Contiene", cache_items: "{n} entradas, {size}", cache_none: "Aún no se ha creado.",
    cache_ask: "¿Vaciar la caché local de compilación?", cache_ask_text: "Se borran sus entradas; la próxima compilación las vuelve a compilar.",
    start_title: "Cómo se arrancó", start_about: "Las opciones de arranque solo cambian al reiniciarlo, y eso se hace en su terminal.",
    f_name: "Nombre", f_id: "ID", f_master: "Master", f_since: "Conectado desde", f_paused: "En pausa", f_units: "Unidades de compilación", f_data: "Carpeta de datos", f_version: "Versión",
    f_master_budget: "El Master puede cambiar su presupuesto",
    yes: "sí", no: "no", none_master: "sin conexión", connected: "Conectado", disconnected: "Sin Master", down: "El Worker no responde",
    updated: "Actualizado {time}", error_stale: "El Worker no responde desde hace {ago}: esto es lo último que se supo.", error_never: "El Worker no responde. ¿Sigue en marcha?",
    done_pause: "En pausa: sus trabajos se congelan en un segundo.", done_resume: "Reanudado: vuelve a aceptar trabajo en un segundo.",
    done_budget: "Presupuesto cambiado: se aplica en un segundo. Los trabajos en marcha siguen.", done_reset: "El presupuesto vuelve a sus opciones en un segundo.",
    apps_title: "Aplicaciones", apps_share: "El Master puede", apps_off: "Apagado: no ver nada", apps_see: "Ver sus nombres",
    apps_use: "Verlas y usarlas",
    apps_what: "Marca las aplicaciones que quieres que",
    what_prefer: "Vayan por delante y a toda velocidad (FCM)",
    what_ahead: "Carguen por adelantado (Predictive Compute)",
    what_shaders: "Guarden sus gráficos ya preparados (FCC)",
    what_room: "Tengan el equipo libre para ellas",
    apps_about: "Con «Ver», el Master recibe el nombre y la clase de cada aplicación, nunca rutas, órdenes ni qué está abierto. Con «Verlas y usarlas», quien lleva el Master puede además abrir una de esta lista, mirarla desde fuera mientras se usa y elegir lo que se marca aquí abajo. Nada más: no puede arrancar otros programas ni ver sus ventanas o archivos.",
    apps_room_about: "Mientras una está abierta, este equipo no recibe trabajos nuevos (lo que está en marcha sigue) y al Master solo le llega «ocupado». Marcar un navegador que tienes abierto todo el día deja este equipo sin trabajar para Fusion; tiene sentido para juegos o edición de vídeo. Se reconoce por cómo la abrió el escritorio o por su programa, y los juegos de Steam y Lutris por ellos: las que arrancan con un intérprete (Python, Java…) pueden no reconocerse. Los trabajos del propio Fusion nunca cuentan.",
    apps_search: "Buscar", apps_none: "No hay aplicaciones en el menú de este equipo.", apps_free: "Ninguna de las marcadas está abierta.",
    apps_busy: "Ocupado: {name} está abierta; no recibe trabajos nuevos.", apps_watched: "Tu Master está mirando {name} desde fuera, para ver qué le va bien. Ciérrala o quita ese permiso para pararlo.", f_busy: "Ocupado para ti",
    done_apps_see: "El Master verá los nombres de las aplicaciones de este equipo en 2 segundos.",
    done_apps_use: "Desde ahora el Master puede abrir, mirar y acelerar las aplicaciones de este equipo.", done_apps_off: "Este equipo ya no comparte sus aplicaciones.",
    prefer_about_only: "Mientras una está abierta, los demás programas le ceden el paso cuando compiten. Este equipo no tiene un ajuste de velocidad que Fusion pueda cambiar. Termina al cerrarla, al desmarcarla o al parar el Worker. Si notas algo raro, desmárcala.",
    prefer_about: "Mientras una está abierta, los demás programas le ceden el paso cuando compiten y, si este equipo está enchufado, va a toda velocidad. Termina al cerrarla, al desmarcarla o al parar el Worker, y todo vuelve como estaba. Si notas algo raro, desmárcala.",
    ahead_about: "Mientras una está abierta, Fusion apunta qué archivos lee, solo en este equipo. Las próximas veces los tiene en memoria antes de que la abras, sin gastar más de la mitad de la que haya libre. Se nota la primera vez tras encender, con lo que lee mucho.",
    shaders_about: "El controlador de la gráfica tira lo que ya había preparado al llegar a 1 GB, y volver a prepararlo da tirones. Con esto se guardan hasta 10 GB. Vale para todos los programas de tu sesión, desde la próxima vez que entres.",
    chosen_title: "Encendido",
    prefer_speed: "Este equipo va a toda velocidad por ella.",
    ahead_some: "{size} listos para cargar por adelantado.",
    ahead_none: "Ábrela una vez durante un minuto para que Fusion aprenda qué lee.",
    prefer_on: "Puesta: va por delante.", prefer_waits: "Se le dará cuando la abras.", prefer_shared: "El sistema no ha dejado que Fusion la separe de los programas con los que se abrió: sigue como siempre.", prefer_failed: "El sistema no lo ha permitido: sigue como siempre.",
    done_room: "Marcada: se aplica en 2 segundos.", done_unroom: "Desmarcada: todo vuelve como estaba en 2 segundos.",
    done_cache: "Caché local de compilación vaciada.", e_request: "Esa petición no es válida.", e_origin: "Rechazado: la petición no venía de esta página.",
    e_budget_empty: "Escribe al menos un valor.",
    pref_lang: "Idioma", lang_auto: "El de este Worker", pref_poll: "Actualizar", poll_2: "Cada 2 s", poll_5: "Cada 5 s",
    poll_10: "Cada 10 s", poll_off: "En pausa (solo con el botón)", pref_clock: "Reloj", clock_24: "24 horas", clock_12: "12 horas",
    pref_note: "Estos tres se guardan en este navegador, solo para este panel.",
    settings_title: "Ajustes", pref_open: "Abrir Fusion desde el menú", open_ask: "Preguntar cada vez", open_window: "En su ventana (~500 MB)",
    open_browser: "En el navegador (~50 MB)", done_open: "Guardado: Fusion se abre así a partir de ahora.",
    open_about: "Su propia ventana lleva un navegador dentro y usa mucha más memoria que una pestaña de tu navegador de siempre.",
  },
};

const $ = (id) => document.getElementById(id);

// The opening animation: on opening and on coming from the other panel, not on a reload.
if (performance.getEntriesByType("navigation")[0]?.type !== "navigate") $("splash").remove();

// This panel's own preferences: the browser keeps them per address, so the
// Master's dashboard has others.
const pref = (key, fallback, allowed) => {
  const value = localStorage.getItem(`fusion-${key}`);
  return allowed.includes(value) ? value : fallback;
};
let prefLang = pref("lang", "auto", ["auto", "es", "en"]);
let pollMs = Number(pref("poll", "2000", ["2000", "5000", "10000", "0"]));
let hour12 = pref("clock", "24", ["24", "12"]) === "12";
let lang = (navigator.language || "en").toLowerCase().startsWith("es") ? "es" : "en";
if (prefLang !== "auto") lang = prefLang;
let data = null;
let lastOkMs = 0;
let failing = false;
let cache = null;
let cacheMs = 0; // listing the cache reads every entry: every 30 s at most
let types = null;
let typesMs = 0; // reading the types looks at the sandbox: every 30 s at most
const open = new Set(); // jobs whose output is showing

function t(key, vars = {}) {
  return (T[lang][key] ?? T.en[key] ?? key).replace(/\{(\w+)\}/g, (_, name) => vars[name] ?? "");
}
function el(tag, className, text) {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text != null) node.textContent = text;
  return node;
}
function clock(ms) {
  return new Date(ms).toLocaleTimeString(lang, { hour12, hour: "2-digit", minute: "2-digit", second: "2-digit" });
}
function span(ms) {
  const s = Math.max(0, Math.round(ms / 1000));
  if (s < 60) return `${s} s`;
  if (s < 3600) return `${Math.floor(s / 60)} min ${s % 60} s`;
  return `${Math.floor(s / 3600)} h ${Math.floor((s % 3600) / 60)} min`;
}
function bytes(value) {
  if (value == null) return "?";
  const units = ["B", "KiB", "MiB", "GiB", "TiB"];
  let n = value, i = 0;
  while (n >= 1024 && i < units.length - 1) { n /= 1024; i++; }
  return `${n.toLocaleString(lang, { minimumFractionDigits: i && 1, maximumFractionDigits: i && 1 })} ${units[i]}`;
}
function facts(list, rows) {
  list.replaceChildren(...rows.flatMap(([key, value, cls]) => [el("dt", "", t(key)), el("dd", cls ?? "", value)]));
}

let sayTimer = null;
function say(text, tone = "") {
  $("mg-status").textContent = text;
  $("mg-status").className = `mg-status ${tone}`;
  clearTimeout(sayTimer);
  sayTimer = setTimeout(() => { $("mg-status").textContent = ""; }, 15000);
}

async function act(button, action, body, done) {
  button.disabled = true;
  try {
    const answer = await fetch(`/api/v1/worker/${action}`, { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(body) });
    const reply = await answer.json().catch(() => ({}));
    if (!answer.ok) throw new Error(reply.error?.startsWith("e_") ? t(reply.error) : reply.error ?? String(answer.status));
    say(t(done), "yes");
    return true;
  } catch (error) {
    say(error.message, "bad");
    return false;
  } finally {
    button.disabled = false;
    // The Worker follows its files within a second.
    setTimeout(poll, 1200);
  }
}

function ask(title, text, ok, extra) {
  return new Promise((resolve) => {
    const dialog = $("mg-dialog");
    $("mg-d-title").textContent = title;
    $("mg-d-body").replaceChildren(el("p", "", text), ...(extra ? [extra] : []));
    $("mg-d-ok").textContent = ok;
    $("mg-d-ok").classList.add("danger");
    $("mg-d-cancel").textContent = t("cancel");
    let answered = false;
    const finish = (value) => {
      if (answered) return;
      answered = true;
      if (dialog.open) dialog.close();
      resolve(value);
    };
    $("mg-d-ok").onclick = () => finish(true);
    $("mg-d-cancel").onclick = () => finish(false);
    dialog.onclose = () => finish(false);
    dialog.showModal();
    $("mg-d-cancel").focus();
  });
}

function budgetRow(label, cpus, memory, pids) {
  const row = el("tr");
  row.append(el("th", "", t(label)), el("td", "num", cpus), el("td", "num", memory), el("td", "num", pids));
  row.firstChild.scope = "row";
  return row;
}

function drawJobs(jobs) {
  const body = $("wk-jobs");
  if (!jobs.length) {
    const row = el("tr");
    const cell = el("td", "muted", t("jobs_none"));
    cell.colSpan = 6;
    row.append(cell);
    return body.replaceChildren(row);
  }
  const rows = [];
  for (const job of jobs) {
    const row = el("tr");
    const outcome = job.outcome ?? "running";
    const tone = { ok: "yes", failed: "state-bad", rejected: "state-bad" }[outcome] ?? "c-use";
    const result = el("td", tone, t(outcome));
    if (job.message) result.title = job.message;
    const button = el("button", "btn mg-btn", t(open.has(job.id) ? "hide" : "show"));
    button.type = "button";
    button.setAttribute("aria-expanded", String(open.has(job.id)));
    button.addEventListener("click", () => {
      if (open.has(job.id)) open.delete(job.id); else open.add(job.id);
      draw();
    });
    const output = el("td");
    output.append(button);
    row.dataset.key = `${job.id} ${outcome}`;
    row.append(
      el("td", "id", job.id.slice(0, 8)),
      el("td", "", job.type),
      el("td", "num", clock(job.started_ms)),
      el("td", "num", span((job.ended_ms ?? data.now_ms) - job.started_ms)),
      result,
      output,
    );
    rows.push(row);
    if (open.has(job.id)) {
      const more = el("tr");
      const cell = el("td");
      cell.colSpan = 6;
      if (job.message) cell.append(el("p", "state-bad", job.message));
      for (const stream of ["stdout", "stderr"]) {
        cell.append(el("p", "muted", t(stream)), el("pre", "wk-out", job[stream] || t("empty")));
      }
      more.append(cell);
      rows.push(more);
    }
  }
  body.replaceChildren(...rows);
  arrive(body, "jobs");
}

function drawHelps(helps) {
  const list = $("wk-helps");
  if (list.dataset.lang !== lang) {
    list.dataset.lang = lang;
    list.replaceChildren(...helps.map(({ id }) => {
      const item = el("div");
      item.dataset.id = id;
      const field = el("div", "field mg-check"), box = el("input"), label = el("label", "", t(`help_${id}`)), state = el("p", "legend");
      box.type = "checkbox";
      box.id = `wk-help-${id}`;
      label.htmlFor = box.id;
      state.id = `wk-help-${id}-state`;
      state.setAttribute("role", "status");
      box.setAttribute("aria-describedby", state.id);
      box.addEventListener("change", async () => {
        if (box.checked) state.textContent = t("help_checking");
        box.setAttribute("aria-busy", "true");
        if (!await act(box, box.checked ? "help" : "unhelp", { id }, "done_help")) box.checked = !box.checked;
        box.removeAttribute("aria-busy");
      });
      field.append(box, label);
      item.append(field, state);
      return item;
    }));
  }
  for (const help of helps) {
    const box = $(`wk-help-${help.id}`), state = $(`wk-help-${help.id}-state`);
    if (box.getAttribute("aria-busy") === "true") continue; // being checked
    const fixed = help.own && !help.on;
    box.checked = help.on || help.own;
    box.disabled = fixed;
    const say = help.own ? "own" : help.applying ? "applying" : help.live ? "live" : help.on ? "no" : "off";
    const text = t(`help_${say}`, { why: help.why ?? "" });
    if (state.textContent !== text) state.textContent = text;
    state.className = `legend ${{ live: "state-ok", no: "state-bad" }[say] ?? "muted"}`;
  }
}

// Built again only when the menu changes: a checkbox keeps its focus.
function drawApps(apps) {
  if (document.activeElement !== $("wk-apps-share")) $("wk-apps-share").value = apps.share;
  const open = apps.entries.find((entry) => entry.id === apps.open);
  const watched = apps.entries.find((entry) => entry.id === apps.watched);
  $("wk-apps-open").textContent = [apps.open ? t("apps_busy", { name: open?.name ?? apps.open }) : t("apps_free"),
    watched ? t("apps_watched", { name: watched.name }) : ""].join(" ").trim();
  $("wk-apps-open").className = apps.open ? "state-bad" : "muted";
  const list = $("wk-apps-list"), what = $("wk-apps-what").value;
  $("wk-apps-about").textContent = t({ room: "apps_room_about" }[what] ?? `${what}_about${what === "prefer" && !apps.can_speed ? "_only" : ""}`);
  const ids = apps.entries.map((entry) => entry.id).join("\n");
  if (list.dataset.ids !== ids || list.dataset.lang !== lang) {
    list.dataset.ids = ids;
    list.dataset.lang = lang;
    list.replaceChildren(...apps.entries.map((entry, n) => {
      const item = el("li", "field mg-check");
      item.dataset.id = entry.id;
      item.dataset.name = entry.name.toLowerCase();
      const box = el("input");
      box.type = "checkbox";
      box.id = `wk-room-${n}`;
      box.addEventListener("change", () => act(box, `${box.checked ? "" : "un"}${$("wk-apps-what").value}`, { id: entry.id }, box.checked ? "done_room" : "done_unroom"));
      const label = el("label", "", entry.name);
      label.htmlFor = box.id;
      item.append(box, label);
      return item;
    }));
  }
  const on = new Set(apps.entries.filter((entry) => entry[what]).map((entry) => entry.id));
  const search = $("wk-apps-search").value.trim().toLowerCase();
  const changed = list.dataset.what !== what;
  list.dataset.what = what;
  for (const item of list.children) {
    const box = item.querySelector("input");
    if (changed || document.activeElement !== box && !box.disabled) box.checked = on.has(item.dataset.id);
    item.hidden = !!search && !item.dataset.name.includes(search);
  }
  $("wk-apps-none").hidden = apps.entries.length > 0;
  drawChosen(apps);
}

// What is on for each one, and how it goes.
function drawChosen(apps) {
  const some = apps.entries.filter((entry) => ["room", "prefer", "ahead", "shaders"].some((what) => entry[what]));
  $("wk-chosen").hidden = !some.length;
  const rows = some.map((entry) => {
    const says = [];
    if (entry.prefer) says.push(t(`prefer_${entry.preferred ? "on" : entry.prefer_why ?? "waits"}`), ...entry.preferred && apps.full_speed ? [t("prefer_speed")] : []);
    if (entry.ahead) says.push(entry.ahead_bytes ? t("ahead_some", { size: bytes(entry.ahead_bytes) }) : t("ahead_none"));
    const names = ["prefer", "ahead", "shaders", "room"].filter((what) => entry[what]).map((what) => t(`what_${what}`)).join(" · ");
    return { look: entry.preferred ? "state-ok" : entry.prefer_why ? "state-bad" : "", name: entry.name, text: [`${names}.`, ...says].join(" ") };
  });
  const list = $("wk-chosen-list"), shown = JSON.stringify(rows);
  if (list.dataset.shown === shown) return;
  list.dataset.shown = shown;
  list.replaceChildren(...rows.map((row) => {
    const item = el("li", row.look);
    item.append(el("strong", "", row.name), ` ${row.text}`);
    return item;
  }));
}

function draw() {
  keepFocus(drawNow);
}

function drawNow() {
  $("wk-clock").textContent = clock(Date.now());
  $("wk-error").hidden = !failing;
  if (failing) $("wk-error").textContent = data ? t("error_stale", { ago: span(Date.now() - lastOkMs) }) : t("error_never");
  const link = $("wk-link");
  link.textContent = failing ? t("down") : data?.master ? t("connected") : data ? t("disconnected") : "";
  link.className = `state ${!failing && data?.master ? "state-ok" : "state-bad"}`;
  if (!data) return;
  $("wk-name").textContent = data.node_name;
  $("version").textContent = ` v${data.version}`;
  $("updated").textContent = t("updated", { time: clock(lastOkMs) });
  document.querySelector(".view-worker").style.opacity = failing ? "0.55" : "";
  facts($("wk-facts"), [
    ["f_name", data.node_name],
    ["f_id", data.node_id, "id"],
    ["f_master", data.master?.address ?? t("none_master"), data.master ? "" : "state-bad"],
    ...(data.master ? [["f_since", `${clock(data.master.since_ms)} (${span(data.now_ms - data.master.since_ms)})`]] : []),
    ["f_paused", t(data.paused ? "yes" : "no"), data.paused ? "state-bad" : ""],
    ["f_busy", t(data.apps.open ? "yes" : "no"), data.apps.open ? "state-bad" : ""],
    ["f_version", data.version],
  ]);
  $("wk-pause").disabled = data.paused;
  $("wk-resume").disabled = !data.paused;
  const cpus = (milli) => (milli / 1000).toLocaleString(lang, { maximumFractionDigits: 2 });
  const set = Object.fromEntries(data.set);
  $("wk-budget").replaceChildren(
    budgetRow("budget_now", cpus(data.budget.cpu_millicores), bytes(data.budget.memory_bytes), data.budget.pids),
    budgetRow("budget_options", cpus(data.base.cpu_millicores), bytes(data.base.memory_bytes), data.base.pids),
    budgetRow("budget_file", set.cpus ?? "", set.memory ?? "", set.pids ?? ""),
    budgetRow("budget_machine", data.machine.cpus, bytes(data.machine.memory_bytes), ""),
  );
  $("wk-budget-reset").disabled = data.set.length === 0;
  $("wk-budget-about").textContent = t(data.allow_master_budget ? "budget_about_master" : "budget_about_local");
  drawJobs(data.jobs);
  drawHelps(data.helps);
  drawApps(data.apps);
  drawTypes();
  facts($("wk-cache"), cache ? [
    ["cache_path", cache.path],
    ["cache_holds", cache.entries == null ? t("cache_none") : t("cache_items", { n: cache.entries, size: bytes(cache.bytes) })],
  ] : []);
  $("wk-args").textContent = data.args.map((arg) => (/^[\w./:=@%+,-]+$/.test(arg) ? arg : `'${arg.replaceAll("'", "'\\''")}'`)).join(" ");
  facts($("wk-options"), [
    ["f_data", data.data_dir],
    ["f_units", t(data.compile_units ? "yes" : "no")],
    ["f_master_budget", t(data.allow_master_budget ? "yes" : "no")],
  ]);
}

/// What the owner may fill in for a sheet, with the program the Worker found.
function allowForm(type) {
  const form = el("div", "mg-form");
  const field = (id, key, kind, value) => {
    const row = el("div", kind === "checkbox" ? "field mg-check" : "field");
    const input = el(kind === "area" ? "textarea" : "input");
    if (kind !== "area") input.type = kind;
    input.id = `wk-t-${id}`;
    if (value != null) input.value = value;
    const label = el("label", "", t(key));
    label.htmlFor = input.id;
    row.append(...(kind === "checkbox" ? [input, label] : [label, input]));
    form.append(row);
    return input;
  };
  const program = field("program", "type_program", "text");
  const seconds = field("seconds", "type_seconds", "number");
  const readOnly = field("read-only", "type_read_only", "area");
  const closed = field("closed", "type_closed", "checkbox");
  if (type.command.length) form.append(el("pre", "", type.command.join(" ")));
  return {
    form,
    read: () => ({ id: type.name, program: program.value, seconds: seconds.value, read_only: readOnly.value, closed_root: closed.checked }),
  };
}

/// As `fusion worker types add`: it shows the whole sheet, then it asks.
async function allowType(button, type) {
  const { form, read } = allowForm(type);
  if (!(await ask(t("type_look_title", { name: type.name }), t("type_look_text"), t("type_look_ok"), form))) return;
  const body = read();
  button.disabled = true;
  let text;
  try {
    const answer = await fetch("/api/v1/worker/type-look", { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(body) });
    const reply = await answer.json().catch(() => ({}));
    if (!answer.ok) throw new Error(reply.error?.startsWith("e_") ? t(reply.error) : reply.error ?? String(answer.status));
    text = reply.text;
  } catch (error) {
    say(error.message, "bad");
    return;
  } finally {
    button.disabled = false;
  }
  if (!(await ask(t("type_allow_title", { name: type.name }), t("type_allow_text"), t("type_allow_ok"), el("pre", "", text)))) return;
  typesMs = 0;
  await act(button, "type-allow", body, "done_type_allow");
}

function drawTypes() {
  $("wk-types-where").textContent = types ? (types.file ? t("types_file", {}) + ` ${types.file}` : t("types_none")) : t("types_loading");
  const list = $("wk-types-list");
  if (!types) return;
  list.replaceChildren(...types.types.map((type) => {
    const row = el("tr", "");
    row.append(el("td", "", type.name));
    const why = [...type.problems, ...type.warnings.map((warning) => `${t("type_careful")}: ${warning}`), ...type.notes];
    const state = type.problems.length ? t("type_off") : t("type_ready");
    row.append(el("td", type.problems.length ? "bad" : "yes", [state, ...why].join(" — ")));
    const tools = el("td", "r-tools");
    if (type.sheet) {
      const allow = el("button", "btn mg-btn", t("type_allow"));
      allow.type = "button";
      allow.addEventListener("click", () => allowType(allow, type));
      const drop = el("button", "btn mg-btn danger", t("type_remove"));
      drop.type = "button";
      drop.addEventListener("click", async () => {
        if (!(await ask(t("type_remove_ask", { name: type.name }), t("type_remove_text"), t("type_remove")))) return;
        typesMs = 0;
        act(drop, "type-remove", { id: type.name }, "done_type_remove");
      });
      tools.append(allow, drop);
    }
    row.append(tools);
    return row;
  }));
}

function translatePage() {
  document.documentElement.lang = lang;
  for (const node of document.querySelectorAll("[data-i18n]")) node.textContent = t(node.dataset.i18n);
  for (const node of document.querySelectorAll("[data-i18n-label]")) node.setAttribute("aria-label", t(node.dataset.i18nLabel));
  for (const button of document.querySelectorAll(".fold")) {
    button.setAttribute("aria-label", t(button.getAttribute("aria-expanded") === "true" ? "fold" : "unfold"));
  }
}

$("pref-lang").value = prefLang;
$("pref-poll").value = String(pollMs);
$("pref-clock").value = hour12 ? "12" : "24";
const choose = (id, apply) => $(id).addEventListener("change", (event) => {
  localStorage.setItem(`fusion-${id.slice(5)}`, event.target.value);
  apply(event.target.value);
  draw();
});
choose("pref-lang", (value) => {
  prefLang = value;
  lang = value === "auto" ? (data?.lang ?? lang) : value;
  translatePage();
});
choose("pref-poll", (value) => {
  pollMs = Number(value);
  schedule();
});
choose("pref-clock", (value) => { hour12 = value === "12"; });
$("pref-open").addEventListener("change", (event) => act(event.target, `open-${event.target.value}`, {}, "done_open"));

async function poll() {
  try {
    const answer = await fetch("/api/v1/worker", { cache: "no-store" });
    if (!answer.ok) throw new Error(String(answer.status));
    data = await answer.json();
    if (document.activeElement !== $("pref-open")) $("pref-open").value = data.open_in ?? "ask";
    if (Date.now() - cacheMs > 30000) {
      cacheMs = Date.now();
      const listed = await fetch("/api/v1/worker/cache", { cache: "no-store" });
      if (listed.ok) cache = await listed.json();
    }
    if (Date.now() - typesMs > 30000) {
      typesMs = Date.now();
      const listed = await fetch("/api/v1/worker/types", { cache: "no-store" });
      if (listed.ok) types = await listed.json();
    }
    lastOkMs = Date.now();
    failing = false;
    move($("wk-link"), [{ opacity: 0.45 }, { opacity: 1 }], { duration: 400, easing: "steps(4)" });
    const wanted = prefLang === "auto" ? data.lang : prefLang;
    if (wanted !== lang) {
      lang = wanted;
      translatePage();
    }
  } catch {
    failing = true;
  }
  draw();
  together();
  if (data && !entered) {
    entered = true;
    enter($("splash") ? 950 : 0); // behind the opening animation
  }
}
let entered = false;

// A window's title-bar button folds it, and the page remembers it.
for (const button of document.querySelectorAll(".fold")) {
  const body = $(button.getAttribute("aria-controls"));
  const key = `fusion-fold-${body.id}`;
  const apply = (show) => {
    body.hidden = !show;
    button.closest(".win").classList.toggle("folded", !show);
    button.setAttribute("aria-expanded", String(show));
    button.setAttribute("aria-label", t(show ? "fold" : "unfold"));
    button.querySelector("use").setAttribute("href", show ? "#i-fold" : "#i-unfold");
  };
  apply(localStorage.getItem(key) !== "1");
  button.addEventListener("click", () => {
    const show = body.hidden;
    refold(body, () => apply(show));
    localStorage.setItem(key, show ? "0" : "1");
  });
}

$("wk-apps-share").addEventListener("change", (event) => act(event.target, `apps-${event.target.value}`, {}, `done_apps_${event.target.value}`));
$("wk-apps-search").addEventListener("input", () => draw());
$("wk-apps-what").addEventListener("change", () => draw());
$("wk-pause").addEventListener("click", (event) => act(event.currentTarget, "pause", {}, "done_pause"));
$("wk-resume").addEventListener("click", (event) => act(event.currentTarget, "resume", {}, "done_resume"));
$("wk-budget-set").addEventListener("click", async (event) => {
  const body = { cpus: $("wk-cpus").value.trim(), memory: $("wk-memory").value.trim(), pids: $("wk-pids").value.trim() };
  if (!body.cpus && !body.memory && !body.pids) return say(t("e_budget_empty"), "bad");
  if (await act(event.currentTarget, "budget", body, "done_budget")) {
    for (const id of ["wk-cpus", "wk-memory", "wk-pids"]) $(id).value = "";
  }
});
$("wk-budget-reset").addEventListener("click", (event) => act(event.currentTarget, "budget-reset", {}, "done_reset"));
$("wk-cache-clear").addEventListener("click", async (event) => {
  const button = event.currentTarget;
  if (!(await ask(t("cache_ask"), t("cache_ask_text"), t("cache_clear")))) return;
  cacheMs = 0; // list it again after emptying
  act(button, "cache-clear", {}, "done_cache");
});
$("refresh").addEventListener("click", () => {
  cacheMs = 0;
  poll();
});

// The switch between this panel and the Master's dashboard on this machine.
fetch("/api/v1/panels", { cache: "no-store" })
  .then((answer) => answer.json())
  .then((panels) => {
    const master = $("panel-pick").querySelector('option[value="master"]');
    master.disabled = !panels.master;
    if (!panels.master) master.title = t("panel_none");
    master.dataset.href = panels.master ?? "";
  })
  .catch(() => {});
$("panel-pick").addEventListener("change", (event) => {
  const href = event.target.selectedOptions[0].dataset.href;
  if (href) location.href = href;
  else event.target.value = "worker";
});

translatePage();
poll();
let pollTimer = null;
function schedule() {
  clearInterval(pollTimer);
  if (pollMs) pollTimer = setInterval(() => { if (!document.hidden) poll(); }, pollMs);
}
schedule();
