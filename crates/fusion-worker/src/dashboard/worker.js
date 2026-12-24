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
    done_cache: "Local build cache emptied.", e_request: "That request is not valid.", e_origin: "Refused: the request did not come from this page.",
    e_budget_empty: "Write at least one value.",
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
    done_cache: "Caché local de compilación vaciada.", e_request: "Esa petición no es válida.", e_origin: "Rechazado: la petición no venía de esta página.",
    e_budget_empty: "Escribe al menos un valor.",
    settings_title: "Ajustes", pref_open: "Abrir Fusion desde el menú", open_ask: "Preguntar cada vez", open_window: "En su ventana (~500 MB)",
    open_browser: "En el navegador (~50 MB)", done_open: "Guardado: Fusion se abre así a partir de ahora.",
    open_about: "Su propia ventana lleva un navegador dentro y usa mucha más memoria que una pestaña de tu navegador de siempre.",
  },
};

const $ = (id) => document.getElementById(id);

// The opening animation: once per window, not on every reload.
if (sessionStorage.getItem("fusion-opened")) $("splash").remove();
sessionStorage.setItem("fusion-opened", "1");

const stored = localStorage.getItem("fusion-lang");
let prefLang = ["es", "en"].includes(stored) ? stored : "auto";
let lang = (navigator.language || "en").toLowerCase().startsWith("es") ? "es" : "en";
let hour12 = localStorage.getItem("fusion-clock") === "12";
let data = null;
let lastOkMs = 0;
let failing = false;
let cache = null;
let cacheMs = 0; // listing the cache reads every entry: every 30 s at most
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
  return `${n.toFixed(i ? 1 : 0)} ${units[i]}`;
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

function ask(title, text, ok) {
  return new Promise((resolve) => {
    const dialog = $("mg-dialog");
    $("mg-d-title").textContent = title;
    $("mg-d-body").replaceChildren(el("p", "", text));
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
}

function draw() {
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

function translatePage() {
  document.documentElement.lang = lang;
  for (const node of document.querySelectorAll("[data-i18n]")) node.textContent = t(node.dataset.i18n);
  for (const node of document.querySelectorAll("[data-i18n-label]")) node.setAttribute("aria-label", t(node.dataset.i18nLabel));
  for (const button of document.querySelectorAll(".fold")) {
    button.setAttribute("aria-label", t(button.getAttribute("aria-expanded") === "true" ? "fold" : "unfold"));
  }
}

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
    lastOkMs = Date.now();
    failing = false;
    const wanted = prefLang === "auto" ? data.lang : prefLang;
    if (wanted !== lang) {
      lang = wanted;
      translatePage();
    }
  } catch {
    failing = true;
  }
  draw();
}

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
    apply(show);
    localStorage.setItem(key, show ? "0" : "1");
  });
}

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
setInterval(() => {
  if (!document.hidden) poll();
}, 2000);
