// Fusion dashboard (Phase 6, docs/dashboard.md): reads /api/v1/overview
// (and /api/v1/settings on that screen) every few seconds and draws it. Read-only. Data is only ever set with
// textContent or SVG attributes, never parsed as HTML.
"use strict";

const CHART_SAMPLES = 60; // 30 min at one sample every 30 s
const SPARK_COLUMNS = 48;
const GIB = 1024 ** 3;

const T = {
  en: {
    skip: "Skip to content", master: "Master",
    back_nodes: "All machines", n_hw_title: "Hardware", n_work_title: "Work and budget", n_net_title: "Network", n_chart_title: "Last 2 hours",
    col_iface: "Interface", col_kind: "Type", col_speed: "Speed", col_addresses: "Addresses",
    f_state: "State", f_seen: "Last heartbeat", f_arch: "Architecture", f_cpu: "CPU", f_cores: "Cores / threads", f_ram: "Memory",
    f_temp: "Temperature", f_compile: "Compiles units", f_vendor: "Maker", f_freq: "Max. frequency", f_ram_used: "Memory in use",
    f_ram_free: "Memory available", f_telemetry: "Hardware data", f_protocol_n: "Protocol", f_budget_cpu: "Fusion budget (CPU)",
    f_budget_mem: "Fusion budget (memory)", f_jobs: "Jobs running", f_flight: "Units in flight", f_units: "Units compiled",
    f_unit_errors: "Code errors / failed", f_mean: "Mean unit time", f_id: "Node ID", f_latency: "Latency to the Master", f_ip: "Main IP",
    compile_yes: "yes, {slots} at once", compile_no: "not now", st_revoked: "revoked", open_node: "Open its sheet",
    kind_ethernet: "Ethernet", kind_wifi: "Wi-Fi", kind_loopback: "loopback", kind_other: "other", iface_down: "down",
    node_missing: "This machine is not paired with the Master (or was forgotten).",
    paused_drained: "{state}, {extra}", chart_node_label: "CPU and memory of {name}",
    set_master_title: "Master", set_db_title: "Database and backups", set_access_title: "Security and access", set_page_title: "This page",
    col_service: "Service", col_address: "Address", fingerprint: "CA SHA-256 fingerprint",
    fingerprint_help: "A Worker that pairs checks this same fingerprint, so it cannot join a different Master by mistake.",
    f_name: "Name", f_version: "Version", f_protocol: "Protocol", f_up: "Running for", f_data: "Data folder", f_mdns: "Local network (mDNS)",
    protocol_range: "{min} to {max}", mdns_off: "off (--no-mdns): Workers need this Master’s IP", mdns_on: "announced on {on}",
    mdns_failed: "asked for, but the announcement failed", mdns_all: "every interface",
    svc_node: "Workers (mTLS)", svc_pairing: "Pairing approval (TLS)", svc_code: "Code pairing", svc_ca: "CA download", svc_dashboard: "Dashboard",
    f_db_size: "Size", f_schema: "Schema version", f_copies: "Copies", f_last_copy: "Last copy",
    copies_n: "{n} (the daily ones keep the last {keep})", no_copy: "none yet", ago: "{ago} ago",
    backup_old: "The last copy is more than a day old. The Master makes one a day; check its output for a warning.",
    backup_none: "There is no copy yet. The Master makes the first within an hour of starting.",
    backup_now: "Make a copy now (on the Master’s machine):",
    f_dash_at: "Dashboard listens on", f_reach: "Who can open it", reach_local: "only this machine",
    f_hosts: "Names accepted", f_paired: "Paired machines", f_revoked: "Revoked",
    pending_title: "Waiting for approval", build_title: "Allowed to launch builds through the Master",
    none_pending: "Nobody is waiting.", none_build: "None yet. Allow one with: fusion nodes allow-build <machine>", approve_with: "approve: fusion master approve {id}",
    unknown_name: "(no name yet)",
    pref_lang: "Language", lang_auto: "Same as the Master", pref_poll: "Refresh", poll_2: "Every 2 s", poll_5: "Every 5 s",
    poll_10: "Every 10 s", poll_off: "Paused (refresh button only)", pref_clock: "Clock", clock_24: "24 hours", clock_12: "12 hours",
    pref_windows: "Windows", unfold_all: "Unfold every window", pref_note: "Saved in this browser only. Nothing here changes the cluster.",
    nav_overview: "Overview", nav_nodes: "Nodes", nav_resources: "Resources", nav_jobs: "Jobs",
    nav_builds: "Builds & cache", nav_logs: "Logs", nav_settings: "Settings",
    title_overview: "Cluster overview", loading: "Reading the Master's state…",
    error_title: "Cannot read the Master",
    error_help: "Check on the Master's machine that fusion master start --dashboard is still running.",
    error_never: "No answer yet. The page keeps trying.", error_settings: "Without the Master only this page’s own settings can be seen; they are below and still work.",
    error_stale: "Last answer {ago} ago. The page keeps trying; below is the last known state.",
    empty_title: "No Worker yet", empty_text: "The Master is running, but no machine has paired with it.",
    empty_master: "On the Master, show a pairing code:", empty_worker: "and on the other machine, join with that code:",
    soon_title: "Coming in the next version",
    soon_text: "This section is designed (docs/dashboard.md) but not built yet. The Overview already shows real data.",
    tile_machines: "Machines", tile_memory: "Memory", tile_running: "Running jobs", tile_queued: "Queued",
    tile_units: "Units in flight", tile_cpu: "CPU (cores)", cores_note: "in use / Fusion budget", memory_note: "GiB in use / Fusion budget",
    refresh: "Refresh now", fold: "Fold", unfold: "Unfold",
    map_title: "Cluster topology",
    map_legend: "Thick glowing line: units or jobs going through. Thin: connected, idle. Dashed: no connection.",
    activity_title: "Recent jobs", share_title: "Resource distribution",
    col_machine: "Machine", col_cpu: "CPU (in use / budget)", col_memory: "Memory (in use / budget)",
    share_legend: "Bar: the whole machine. Filled: machine use, the owner’s programs included. White mark: Fusion budget.",
    perf_title: "Cluster performance", builds_title: "Builds & cache",
    col_compiled: "Compiled", col_code_errors: "Code errors", col_failed: "Failed", col_mean: "Mean time",
    col_flight: "In flight",
    of: "of {n}", connected: "connected", master_ok: "Connected", master_down: "No answer",
    seen: "last data {ago} ago", updated: "Last update: {time}",
    all_connected: "all connected", none_connected: "none connected", no_heartbeat: "{names} without heartbeat",
    last_span: "last {span}", history_starts: "chart starts with the Master",
    waiting: "waiting for a Worker", none_waiting: "none waiting",
    units_on: "on {names}", units_machines: "on {n} machines", units_none: "none right now",
    no_data: "no data", cpu_pct: "CPU {pct} %", cpu_unknown: "CPU no data",
    st_online: "connected", st_paused: "paused", st_drained: "drained", st_offline: "disconnected",
    busy: "units: {units}, jobs: {jobs}",
    ev_queued: "queued", ev_dispatched: "sent", ev_running: "running", ev_completed: "finished",
    ev_failed: "failed", ev_oom_killed: "out of memory", ev_cancelled: "cancelled", ev_timed_out: "timed out",
    ev_rejected: "rejected", ev_interrupted: "interrupted",
    job_on: "Job {id} ({type}) on {node}", job: "Job {id} ({type})", no_jobs: "No jobs yet.",
    chart_cpu: "CPU", chart_memory: "Memory", chart_note: "use of the connected machines", chart_label: "CPU and memory of the connected machines",
    chart_empty: "No data yet: the chart fills in every 30 s from when the Master starts.",
    chart_ago: "{span} ago", now: "now",
    since: "Since the Master started, {ago} ago. Each machine's own cache is not visible to the Master.",
    units: "units", from_cache: "{n} from the Master's cache", on_node: "{n} on {node}",
    no_units: "No units since the Master started.",
    cache_note: "Master's shared cache: {entries} entries, {size}.", cache_measuring: "Master's shared cache: being measured.",
    budget_unknown: "no budget announced",
  },
  es: {
    skip: "Saltar al contenido", master: "Master",
    back_nodes: "Todos los equipos", n_hw_title: "Hardware", n_work_title: "Trabajo y presupuesto", n_net_title: "Red", n_chart_title: "Últimas 2 horas",
    col_iface: "Interfaz", col_kind: "Tipo", col_speed: "Velocidad", col_addresses: "Direcciones",
    f_state: "Estado", f_seen: "Último latido", f_arch: "Arquitectura", f_cpu: "CPU", f_cores: "Núcleos / hilos", f_ram: "Memoria",
    f_temp: "Temperatura", f_compile: "Compila unidades", f_vendor: "Fabricante", f_freq: "Frecuencia máx.", f_ram_used: "Memoria en uso",
    f_ram_free: "Memoria disponible", f_telemetry: "Datos de hardware", f_protocol_n: "Protocolo", f_budget_cpu: "Presupuesto de Fusion (CPU)",
    f_budget_mem: "Presupuesto de Fusion (memoria)", f_jobs: "Trabajos en marcha", f_flight: "Unidades en vuelo", f_units: "Unidades compiladas",
    f_unit_errors: "Errores de código / fallidas", f_mean: "Tiempo medio por unidad", f_id: "ID del equipo", f_latency: "Latencia al Master", f_ip: "IP principal",
    compile_yes: "sí, {slots} a la vez", compile_no: "ahora no", st_revoked: "revocado", open_node: "Abrir su ficha",
    kind_ethernet: "Ethernet", kind_wifi: "Wi-Fi", kind_loopback: "local", kind_other: "otra", iface_down: "apagada",
    node_missing: "Este equipo no está emparejado con el Master (o se olvidó).",
    paused_drained: "{state}, {extra}", chart_node_label: "CPU y memoria de {name}",
    set_master_title: "Master", set_db_title: "Base de datos y copias", set_access_title: "Seguridad y acceso", set_page_title: "Esta página",
    col_service: "Servicio", col_address: "Dirección", fingerprint: "Huella SHA-256 de la CA",
    fingerprint_help: "Un Worker que se empareja comprueba esta misma huella, así no se une por error a otro Master.",
    f_name: "Nombre", f_version: "Versión", f_protocol: "Protocolo", f_up: "En marcha desde hace", f_data: "Carpeta de datos", f_mdns: "Red local (mDNS)",
    protocol_range: "del {min} al {max}", mdns_off: "apagado (--no-mdns): los Workers necesitan la IP de este Master", mdns_on: "anunciado en {on}",
    mdns_failed: "pedido, pero el anuncio falló", mdns_all: "todas las interfaces",
    svc_node: "Workers (mTLS)", svc_pairing: "Aprobar emparejamientos (TLS)", svc_code: "Emparejar con código", svc_ca: "Descarga de la CA", svc_dashboard: "Dashboard",
    f_db_size: "Tamaño", f_schema: "Versión del esquema", f_copies: "Copias", f_last_copy: "Última copia",
    copies_n: "{n} (de las diarias se guardan las {keep} últimas)", no_copy: "ninguna todavía", ago: "hace {ago}",
    backup_old: "La última copia tiene más de un día. El Master hace una al día; mira si su salida muestra un aviso.",
    backup_none: "Todavía no hay copias. El Master hace la primera en la hora siguiente a arrancar.",
    backup_now: "Hacer una copia ahora (en el equipo del Master):",
    f_dash_at: "La dashboard escucha en", f_reach: "Quién puede abrirla", reach_local: "solo este equipo",
    f_hosts: "Nombres aceptados", f_paired: "Equipos emparejados", f_revoked: "Revocados",
    pending_title: "Esperando aprobación", build_title: "Pueden lanzar builds a través del Master",
    none_pending: "No hay nadie esperando.", none_build: "Ninguno todavía. Se permite con: fusion nodes allow-build <equipo>", approve_with: "aprobar: fusion master approve {id}",
    unknown_name: "(todavía sin nombre)",
    pref_lang: "Idioma", lang_auto: "El del Master", pref_poll: "Actualizar", poll_2: "Cada 2 s", poll_5: "Cada 5 s",
    poll_10: "Cada 10 s", poll_off: "En pausa (solo con el botón)", pref_clock: "Reloj", clock_24: "24 horas", clock_12: "12 horas",
    pref_windows: "Ventanas", unfold_all: "Desplegar todas las ventanas", pref_note: "Se guarda solo en este navegador. Nada de aquí cambia el clúster.",
    nav_overview: "Resumen", nav_nodes: "Equipos", nav_resources: "Recursos", nav_jobs: "Trabajos",
    nav_builds: "Builds y caché", nav_logs: "Registros", nav_settings: "Ajustes",
    title_overview: "Resumen del clúster", loading: "Leyendo el estado del Master…",
    error_title: "No se puede leer el Master",
    error_help: "Comprueba en el equipo del Master que fusion master start --dashboard sigue en marcha.",
    error_never: "Todavía no hay respuesta. La página lo sigue intentando.", error_settings: "Sin el Master solo se ven los ajustes de esta página; están abajo y funcionan igual.",
    error_stale: "La última respuesta fue hace {ago}. La página lo sigue intentando; abajo está el último estado conocido.",
    empty_title: "Todavía no hay ningún Worker", empty_text: "El Master está en marcha, pero ningún equipo se ha emparejado con él.",
    empty_master: "En el Master, muestra un código de emparejamiento:", empty_worker: "y en el otro equipo, únelo con ese código:",
    soon_title: "Llega en la próxima versión",
    soon_text: "Esta sección está diseñada (docs/dashboard.md) pero todavía no está hecha. El Resumen ya muestra datos reales.",
    tile_machines: "Equipos", tile_memory: "Memoria", tile_running: "Trabajos en marcha", tile_queued: "En cola",
    tile_units: "Unidades en vuelo", tile_cpu: "CPU (núcleos)", cores_note: "en uso / presupuesto de Fusion", memory_note: "GiB en uso / presupuesto de Fusion",
    refresh: "Actualizar ahora", fold: "Plegar", unfold: "Desplegar",
    map_title: "Topología del clúster",
    map_legend: "Línea gruesa que brilla: hay unidades o trabajos pasando. Fina: conectado sin actividad. Discontinua: sin conexión.",
    activity_title: "Trabajos recientes", share_title: "Reparto de recursos",
    col_machine: "Equipo", col_cpu: "CPU (en uso / presupuesto)", col_memory: "Memoria (en uso / presupuesto)",
    share_legend: "Barra: el equipo entero. Relleno: uso del equipo, programas del dueño incluidos. Marca blanca: presupuesto de Fusion.",
    perf_title: "Rendimiento del clúster", builds_title: "Builds y caché",
    col_compiled: "Compiladas", col_code_errors: "Errores de código", col_failed: "Fallidas", col_mean: "Tiempo medio",
    col_flight: "En vuelo",
    of: "de {n}", connected: "conectados", master_ok: "Conectado", master_down: "Sin respuesta",
    seen: "último dato hace {ago}", updated: "Última actualización: {time}",
    all_connected: "todos conectados", none_connected: "ninguno conectado", no_heartbeat: "{names} sin latido",
    last_span: "últimos {span}", history_starts: "la gráfica empieza con el Master",
    waiting: "esperando a un Worker", none_waiting: "ninguno esperando",
    units_on: "en {names}", units_machines: "en {n} equipos", units_none: "ninguna ahora",
    no_data: "sin datos", cpu_pct: "CPU {pct} %", cpu_unknown: "CPU sin datos",
    st_online: "conectado", st_paused: "en pausa", st_drained: "drenado", st_offline: "desconectado",
    busy: "unidades: {units}, trabajos: {jobs}",
    ev_queued: "en cola", ev_dispatched: "enviado", ev_running: "en marcha", ev_completed: "terminado",
    ev_failed: "fallido", ev_oom_killed: "sin memoria", ev_cancelled: "cancelado", ev_timed_out: "tiempo agotado",
    ev_rejected: "rechazado", ev_interrupted: "interrumpido",
    job_on: "Trabajo {id} ({type}) en {node}", job: "Trabajo {id} ({type})", no_jobs: "Todavía no hay trabajos.",
    chart_cpu: "CPU", chart_memory: "Memoria", chart_note: "uso de los equipos conectados", chart_label: "CPU y memoria de los equipos conectados",
    chart_empty: "Todavía sin datos: la gráfica se llena cada 30 s desde que arranca el Master.",
    chart_ago: "hace {span}", now: "ahora",
    since: "Desde que arrancó el Master, hace {ago}. La caché de cada equipo no la ve el Master.",
    units: "unidades", from_cache: "{n} de la caché del Master", on_node: "{n} en {node}",
    no_units: "Ninguna unidad desde que arrancó el Master.",
    cache_note: "Caché compartida del Master: {entries} entradas, {size}.", cache_measuring: "Caché compartida del Master: midiéndose.",
    budget_unknown: "sin presupuesto anunciado",
  },
};

let lang = (navigator.language || "en").toLowerCase().startsWith("es") ? "es" : "en";
let last = null; // last good overview
let lastOkMs = 0; // browser time of it
let failing = false;
let route = "";
let routeArg = ""; // a machine's ID in #/nodes/<id>
let nodeChart = null; // last good /api/v1/nodes/<id>
let settings = null; // last good /api/v1/settings

// This page's own preferences, kept in this browser only.
const pref = (key, fallback, allowed) => {
  const value = localStorage.getItem(`fusion-${key}`);
  return allowed.includes(value) ? value : fallback;
};
let prefLang = pref("lang", "auto", ["auto", "es", "en"]);
let pollMs = Number(pref("poll", "2000", ["2000", "5000", "10000", "0"]));
let hour12 = pref("clock", "24", ["24", "12"]) === "12";
if (prefLang !== "auto") lang = prefLang;

const $ = (id) => document.getElementById(id);

function t(key, vars = {}) {
  let text = T[lang][key] ?? T.en[key] ?? key;
  for (const [name, value] of Object.entries(vars)) text = text.replaceAll(`{${name}}`, String(value));
  return text;
}

function el(tag, className, text) {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text !== undefined) node.textContent = text;
  return node;
}

const SVG = "http://www.w3.org/2000/svg";
function svg(tag, attrs = {}, text) {
  const node = document.createElementNS(SVG, tag);
  for (const [name, value] of Object.entries(attrs)) node.setAttribute(name, String(value));
  if (text !== undefined) node.textContent = text;
  return node;
}

function num(value, digits = 0) {
  return new Intl.NumberFormat(lang, { minimumFractionDigits: digits, maximumFractionDigits: digits }).format(value);
}

function span(ms) {
  const s = Math.max(0, Math.round(ms / 1000));
  if (s < 60) return `${s} s`;
  const m = Math.round(s / 60);
  if (m < 60) return `${m} min`;
  const h = Math.floor(m / 60);
  return m % 60 ? `${h} h ${m % 60} min` : `${h} h`;
}

function clock(ms) {
  return new Date(ms).toLocaleTimeString(lang, { hour: "2-digit", minute: "2-digit", second: "2-digit", hour12 });
}

function bytes(value) {
  if (value >= GIB) return `${num(value / GIB, 1)} GiB`;
  if (value >= 1024 ** 2) return `${num(value / 1024 ** 2, 0)} MiB`;
  return `${num(value / 1024, 0)} KiB`;
}

// ---- what a machine says, with "no data" kept apart from zero ----

const workers = (data) => data.nodes.filter((node) => node.state !== "revoked");
const threads = (node) => node.hardware?.cpu?.logical_threads ?? null;
const memTotal = (node) => node.hardware?.memory?.total_bytes ?? null;

function cpuUsed(node) {
  const pct = node.fresh ? node.hardware?.cpu?.utilization_percent : null;
  const count = threads(node);
  return pct == null || count == null ? null : { pct, cores: (pct * count) / 100 };
}

function memUsed(node) {
  return node.fresh ? node.hardware?.memory?.used_bytes ?? null : null;
}

function status(node) {
  if (node.state === "revoked") return { key: "st_revoked", cls: "bad" };
  if (node.state !== "online") return { key: "st_offline", cls: "bad" };
  if (node.paused) return { key: "st_paused", cls: "warn" };
  if (node.drained) return { key: "st_drained", cls: "warn" };
  return { key: "st_online", cls: "ok" };
}

// ---- drawing pieces ----

// A bar over the whole machine: the fill is its use, a white mark Fusion's budget.
function bar(capacity, budget, use, label, kind = "cpu") {
  const box = el("div", `bar ${kind}`);
  box.setAttribute("role", "img");
  if (use == null || !capacity) {
    box.classList.add("is-unknown");
    box.setAttribute("aria-label", `${label}: ${t("no_data")}`);
    box.append(el("span", "bar-unknown", t("no_data")));
    return box;
  }
  box.setAttribute("aria-label", label);
  const used = el("span", "bar-use");
  used.style.setProperty("--use", `${Math.min(100, (use / capacity) * 100)}%`);
  box.append(used);
  if (budget != null) {
    const mark = el("span", "bar-budget");
    mark.style.setProperty("--budget", `${Math.min(100, (budget / capacity) * 100)}%`);
    box.append(mark);
  }
  return box;
}

// Columns of a series over time, the latest on the right.
function spark(values) {
  if (values.length < 2) return el("span");
  const per = Math.ceil(values.length / SPARK_COLUMNS);
  const columns = [];
  for (let i = 0; i < values.length; i += per) columns.push(Math.max(...values.slice(i, i + per)));
  const shown = columns.slice(-12);
  const top = Math.max(1, ...shown);
  const w = 60, h = 30, bw = w / 12;
  const box = svg("svg", { viewBox: `0 0 ${w} ${h}`, preserveAspectRatio: "none", "aria-hidden": "true" });
  shown.forEach((value, i) => {
    const bh = Math.max(1, (value / top) * h);
    const x = (12 - shown.length + i) * bw;
    box.append(svg("rect", { x: x.toFixed(1), y: (h - bh).toFixed(1), width: (bw - 1.5).toFixed(1), height: bh.toFixed(1) }));
  });
  return box;
}

// One rising bar per paired machine: lit when connected.
function signal(nodes) {
  const w = 60, h = 30, n = Math.max(4, nodes.length), bw = w / n;
  const box = svg("svg", { viewBox: `0 0 ${w} ${h}`, preserveAspectRatio: "none", "aria-hidden": "true" });
  nodes.forEach((node, i) => {
    const bh = (h * (i + 1)) / n;
    box.append(svg("rect", { x: (i * bw).toFixed(1), y: (h - bh).toFixed(1), width: (bw - 2).toFixed(1), height: bh.toFixed(1),
      opacity: node.state === "online" ? 1 : 0.25 }));
  });
  return box;
}

function lineChart(history, samples = CHART_SAMPLES, label = t("chart_label")) {
  const cpu = history.map((s) => s.cpu_percent);
  const mem = history.map((s) => s.memory_percent);
  if ([...cpu, ...mem].filter((v) => v != null).length < 2) return el("p", "muted", t("chart_empty"));
  const box = el("div", "chart-box");
  const axis = el("div", "chart-y");
  axis.setAttribute("aria-hidden", "true");
  for (const label of ["100 %", "75 %", "50 %", "25 %", "0 %"]) axis.append(el("span", "", label));
  const w = 300, h = 120, step = w / (samples - 1), offset = samples - history.length;
  const plot = el("div", "chart-plot");
  const area = svg("svg", { viewBox: `0 0 ${w} ${h}`, preserveAspectRatio: "none", role: "img", "aria-label": label });
  const grid = svg("g", { class: "grid" });
  for (const g of [25, 50, 75, 100]) grid.append(svg("line", { x1: 0, x2: w, y1: h - (g / 100) * h, y2: h - (g / 100) * h }));
  area.append(grid, svg("path", { class: "axis", d: `M0 0V${h}H${w}`, fill: "none" }));
  for (const [values, cls] of [[cpu, "line-cpu"], [mem, "line-mem"]]) {
    let points = [];
    const flush = () => {
      if (points.length > 1) area.append(svg("polyline", { class: cls, points: points.join(" ") }));
      points = [];
    };
    values.forEach((value, i) => {
      if (value == null) return flush();
      points.push(`${((i + offset) * step).toFixed(1)},${(h - (Math.min(100, value) / 100) * h).toFixed(1)}`);
    });
    flush();
  }
  plot.append(area);
  const legend = el("div", "chart-legend");
  for (const [cls, key] of [["key-cpu", "chart_cpu"], ["key-mem", "chart_memory"]]) {
    const item = el("span", "key-item");
    item.append(el("span", `key ${cls}`), document.createTextNode(t(key)));
    legend.append(item);
  }
  const x = el("div", "chart-x");
  x.setAttribute("aria-hidden", "true");
  x.append(el("span", "", `-${span(samples * 30000)}`), el("span", "", `-${span(samples * 15000)}`), el("span", "", t("now")));
  box.append(axis, plot, legend, x);
  return box;
}

// ---- the screen ----

function figure(id, value, of, digits, good = false) {
  const box = $(id);
  box.classList.toggle("good", good);
  box.replaceChildren(document.createTextNode(value == null ? "?" : num(value, digits)), el("span", "sep", " / "),
    el("span", "of", of == null ? "?" : num(of, digits)));
}

function drawTiles(data) {
  const all = workers(data);
  const online = all.filter((node) => node.state === "online");
  figure("machines-figure", online.length, all.length, 0, online.length === all.length);
  $("machines-chart").replaceChildren(signal(all));
  const offline = all.filter((node) => node.state !== "online").map((node) => node.name);
  $("machines-note").textContent = offline.length === 0 ? t("all_connected")
    : online.length === 0 ? t("none_connected") : t("no_heartbeat", { names: offline.join(", ") });

  const sum = (list, f) => list.reduce((total, node) => total + f(node), 0);
  const withCpu = online.filter((node) => cpuUsed(node) && threads(node));
  const withBudget = online.filter((node) => node.budget);
  const cores = withCpu.length ? sum(withCpu, (node) => cpuUsed(node).cores) : null;
  const coreBudget = withBudget.length ? sum(withBudget, (node) => node.budget.cpu_millicores / 1000) : null;
  const coreCapacity = sum(online.filter(threads), threads);
  figure("cpu-figure", cores, coreBudget, 1);
  $("cpu-bar").replaceChildren(bar(coreCapacity, coreBudget, cores, "CPU"));

  const withMem = online.filter((node) => memUsed(node) != null && memTotal(node));
  const used = withMem.length ? sum(withMem, memUsed) / GIB : null;
  const memBudget = withBudget.length ? sum(withBudget, (node) => node.budget.memory_bytes) / GIB : null;
  const memCapacity = sum(online.filter(memTotal), memTotal) / GIB;
  figure("memory-figure", used, memBudget, 1);
  $("memory-bar").replaceChildren(bar(memCapacity, memBudget, used, t("tile_memory"), "mem"));

  const history = data.history;
  $("running-figure").textContent = num(data.jobs.running);
  $("running-note").textContent = history.length < 2 ? t("history_starts")
    : t("last_span", { span: span(history.at(-1).ms - history[0].ms) });
  $("running-spark").replaceChildren(spark(history.map((s) => s.jobs_running)));
  $("queued-figure").textContent = num(data.jobs.queued);
  $("queued-note").textContent = data.jobs.queued ? t("waiting") : t("none_waiting");
  $("queued-spark").replaceChildren(spark(history.map((s) => s.jobs_queued)));
  $("units-figure").textContent = num(data.units_in_flight);
  const busy = all.filter((node) => node.units_in_flight > 0).map((node) => node.name);
  $("units-note").textContent = busy.length === 0 ? t("units_none")
    : busy.length <= 2 ? t("units_on", { names: busy.join(", ") }) : t("units_machines", { n: busy.length });
  $("units-spark").replaceChildren(spark(history.map((s) => s.units_in_flight)));
}

function machine(icon, cls, size) {
  const g = svg("g", { class: `node ${cls}` });
  const half = size / 2;
  g.append(svg("rect", { class: "node-glow", x: -half, y: -half, width: size, height: size, rx: 10 }),
    svg("rect", { class: "node-frame", x: -half, y: -half, width: size, height: size, rx: 10 }),
    svg("use", { href: `#${icon}`, x: -half * 0.62, y: -half * 0.62, width: size * 0.62, height: size * 0.62 }));
  return g;
}

function drawTopology(data) {
  const all = workers(data);
  const W = 680, H = 400, mx = W / 2, my = 82;
  const box = svg("svg", { class: "topo", viewBox: `0 0 ${W} ${H}`, role: "img" });
  const described = [];
  const links = svg("g");
  const nodes = svg("g");
  // shortcut: one arc of up to about eight machines; a grid is needed past that.
  all.forEach((node, i) => {
    const angle = (Math.PI * (i + 1)) / (all.length + 1);
    const x = mx - 250 * Math.cos(angle), y = my + 150 * Math.sin(angle) + 30;
    const st = status(node);
    const active = node.state === "online" && (node.units_in_flight > 0 || node.jobs_running > 0);
    const kind = node.state !== "online" ? "down" : st.cls === "warn" ? "paused" : active ? "busy" : "idle";
    if (kind === "busy") links.append(svg("line", { class: "link link-busy-glow", x1: mx, y1: my, x2: x, y2: y }));
    links.append(svg("line", { class: `link link-${kind}`, x1: mx, y1: my, x2: x, y2: y }));
    const g = machine("i-laptop", `node-${st.cls}`, 64);
    g.setAttribute("transform", `translate(${x.toFixed(1)} ${y.toFixed(1)})`);
    const cpu = cpuUsed(node);
    g.append(svg("circle", { class: "dot", cx: -6 - node.name.length * 5, cy: 51, r: 6 }), svg("text", { y: 56 }, node.name),
      svg("text", { class: "sub", y: 78 }, cpu ? t("cpu_pct", { pct: num(cpu.pct) }) : t("cpu_unknown")));
    if (active) g.append(svg("text", { class: "sub", y: 98 }, t("busy", { units: node.units_in_flight, jobs: node.jobs_running })));
    nodes.append(g);
    described.push(`${node.name}: ${t(st.key)}`);
  });
  const master = machine("i-server", "node-master", 92);
  master.setAttribute("transform", `translate(${mx} ${my})`);
  master.querySelector("use").setAttribute("y", -40);
  master.append(svg("text", { y: 30 }, data.master.name));
  box.append(svg("desc", {}, `Master ${data.master.name}. ${described.join(". ")}.`), links, nodes, master);
  $("topology").replaceChildren(box);
  const scroller = $("topology");
  if (!scroller.dataset.centred && scroller.clientWidth > 0) { // narrow screens: start on the Master once, then leave the user's scroll alone
    scroller.scrollLeft = (scroller.scrollWidth - scroller.clientWidth) / 2;
    scroller.dataset.centred = "1";
  }
}

function drawEvents(data) {
  const list = $("events");
  if (data.events.length === 0) return list.replaceChildren(el("li", "muted", t("no_jobs")));
  const tone = { completed: "ok", queued: "info", dispatched: "info", running: "info", cancelled: "warn" };
  list.replaceChildren(...data.events.map((event) => {
    const item = el("li");
    const time = el("time", "num", new Date(event.ms).toLocaleTimeString(lang, { hour: "2-digit", minute: "2-digit", hour12 }));
    time.dateTime = new Date(event.ms).toISOString();
    const dot = el("span", `dot-ev tone-${tone[event.state] ?? "bad"}`);
    dot.setAttribute("aria-hidden", "true");
    const text = el("p");
    const id = event.job_id.slice(0, 8);
    const [before, after] = (event.node_name ? t("job_on", { id: "\u0000", type: event.job_type, node: event.node_name })
      : t("job", { id: "\u0000", type: event.job_type })).split("\u0000");
    text.append(document.createTextNode(before), el("span", "id", id), document.createTextNode(`${after} `),
      el("span", "muted", t(`ev_${event.state}`)));
    item.append(time, dot, text);
    return item;
  }));
}

function drawShare(data) {
  $("share-rows").replaceChildren(...workers(data).map((node) => {
    const row = el("tr");
    const name = el("th", "", node.name);
    name.scope = "row";
    const cpu = cpuUsed(node), mem = memUsed(node);
    const cpuBudget = node.budget ? node.budget.cpu_millicores / 1000 : null;
    const memBudget = node.budget ? node.budget.memory_bytes / GIB : null;
    const cell = (cls, label, value, of, unit) => {
      const td = el("td", cls);
      td.dataset.label = label;
      const text = el("span", "num");
      text.append(el("span", "use-figure", value), document.createTextNode(` / ${of}${unit}`));
      td.append(text);
      return td;
    };
    const cpuCell = cell("cpu", "CPU", cpu ? num(cpu.cores, 1) : "?", cpuBudget == null ? "?" : num(cpuBudget, 1), "");
    cpuCell.append(bar(threads(node), cpuBudget, cpu?.cores, `${node.name}: CPU`));
    const memCell = cell("mem", t("tile_memory"), mem == null ? "?" : num(mem / GIB, 1), memBudget == null ? "?" : num(memBudget, 1), " GiB");
    memCell.append(bar(memTotal(node) == null ? null : memTotal(node) / GIB, memBudget, mem == null ? null : mem / GIB, `${node.name}: ${t("tile_memory")}`, "mem"));
    row.append(name, cpuCell, memCell);
    return row;
  }));
}

function drawCharts(data) {
  $("chart").replaceChildren(lineChart(data.history.slice(-CHART_SAMPLES)));
}

function drawBuilds(data) {
  $("builds-since").textContent = t("since", { ago: span(data.master.now_ms - data.master.started_ms) });
  const all = workers(data);
  const answered = (node) => node.units.ok + node.units.code_errors + node.units.failed;
  const total = data.cache.hits + all.reduce((sum, node) => sum + answered(node), 0);
  $("builds-figure").replaceChildren(document.createTextNode(`${num(total)} `), el("span", "of", t("units")));
  const stack = el("div", "stack");
  const legend = [];
  if (total === 0) {
    $("builds-stack").replaceChildren(el("p", "muted", t("no_units")));
  } else {
    const segment = (count, cls, label) => {
      if (!count) return;
      const part = el("span", `seg ${cls}`);
      part.style.setProperty("--n", count);
      stack.append(part);
      const item = el("span", "key-item");
      item.append(el("span", `key ${cls.replace("seg-", "key-")}`), document.createTextNode(label));
      legend.push(item);
    };
    segment(data.cache.hits, "seg-cache", t("from_cache", { n: num(data.cache.hits) }));
    all.forEach((node, i) => segment(answered(node), i % 2 ? "seg-b" : "seg-a", t("on_node", { n: num(answered(node)), node: node.name })));
    stack.setAttribute("role", "img");
    stack.setAttribute("aria-label", legend.map((item) => item.textContent).join(", "));
    $("builds-stack").replaceChildren(stack);
  }
  $("builds-legend").replaceChildren(...legend);
  $("cache-note").textContent = data.cache.entries == null ? t("cache_measuring")
    : t("cache_note", { entries: num(data.cache.entries), size: bytes(data.cache.bytes) });
  $("builds-rows").replaceChildren(...all.map((node) => {
    const row = el("tr");
    const name = el("th", "", node.name);
    name.scope = "row";
    const u = node.units;
    const mean = u.ok ? `${num(u.run_millis / u.ok / 1000, 2)} s` : t("no_data");
    row.append(name, ...[num(u.ok), num(u.code_errors), num(u.failed), mean, num(node.units_in_flight)]
      .map((value) => el("td", "num r", value)));
    return row;
  }));
}

function fact(list, key, value, cls) {
  list.append(el("dt", "", t(key)), el("dd", cls ?? "", value));
}

// ---- Nodes: one card per machine, and a sheet for one ----

const stateText = (node) => {
  const st = status(node);
  const extra = node.state === "online" && node.paused && node.drained ? t("st_drained") : null;
  return { text: extra ? t("paused_drained", { state: t(st.key), extra }) : t(st.key), cls: { ok: "yes", warn: "no", bad: "bad" }[st.cls] };
};
const seenText = (node) => node.state === "online" ? t("ago", { ago: span(last.master.now_ms - node.last_seen_ms) })
  : new Date(node.last_seen_ms).toLocaleString(lang, { dateStyle: "short", timeStyle: "short", hour12 });
const tempText = (node) => node.fresh && node.hardware?.cpu?.temperature_celsius != null
  ? `${num(node.hardware.cpu.temperature_celsius)} °C` : t("no_data");
const compileText = (node) => !node.compile ? t("no_data")
  : node.compile.available ? t("compile_yes", { slots: node.compile.slots }) : t("compile_no");

function useBars(node) {
  const box = el("div", "node-bars");
  const cpu = cpuUsed(node), mem = memUsed(node);
  const cpuBudget = node.budget ? node.budget.cpu_millicores / 1000 : null;
  const memBudget = node.budget ? node.budget.memory_bytes / GIB : null;
  const line = (label, value, of, unit) => {
    const text = el("p", "num");
    text.append(document.createTextNode(`${label} `), el("span", "use-figure", value), document.createTextNode(` / ${of}${unit}`));
    return text;
  };
  const memLine = line(t("tile_memory"), mem == null ? "?" : num(mem / GIB, 1), memBudget == null ? "?" : num(memBudget, 1), " GiB");
  memLine.classList.add("mem");
  box.append(
    line("CPU", cpu ? num(cpu.cores, 1) : "?", cpuBudget == null ? "?" : num(cpuBudget, 1), ""),
    bar(threads(node), cpuBudget, cpu?.cores, `${node.name}: CPU`),
    memLine,
    bar(memTotal(node) == null ? null : memTotal(node) / GIB, memBudget, mem == null ? null : mem / GIB, `${node.name}: ${t("tile_memory")}`, "mem"),
  );
  return box;
}

function drawNodes(data) {
  $("node-cards").replaceChildren(...data.nodes.map((node) => {
    const hw = node.hardware;
    const card = el("section", "win node-card");
    const titleId = `card-${node.id}`;
    card.setAttribute("aria-labelledby", titleId);
    const head = el("header", "win-title");
    const icon = svg("svg", { class: `icon ${node.state === "online" ? "c-use" : "c-muted"}`, "aria-hidden": "true" });
    icon.append(svg("use", { href: "#i-laptop" }));
    const title = el("h2", "", node.name);
    title.id = titleId;
    const st = stateText(node);
    head.append(icon, title, el("span", `badge ${st.cls}`, st.text));
    const body = el("div", "win-body");
    const facts = el("dl", "facts");
    fact(facts, "f_seen", seenText(node));
    fact(facts, "f_arch", hw?.cpu?.architecture ?? t("no_data"));
    fact(facts, "f_cpu", hw?.cpu?.model || t("no_data"));
    fact(facts, "f_cores", hw ? `${hw.cpu.physical_cores ?? "?"} / ${hw.cpu.logical_threads}` : t("no_data"));
    fact(facts, "f_ram", memTotal(node) == null ? t("no_data") : bytes(memTotal(node)));
    fact(facts, "f_temp", tempText(node));
    fact(facts, "f_compile", compileText(node));
    const open = el("a", "btn", t("open_node"));
    open.href = `#/nodes/${encodeURIComponent(node.id)}`;
    open.setAttribute("aria-label", `${t("open_node")}: ${node.name}`);
    body.append(facts, useBars(node), open);
    card.append(head, body);
    return card;
  }));
}

function drawNode(data, node) {
  const hw = node.hardware;
  const st = stateText(node);
  const hwList = $("n-hw");
  hwList.replaceChildren();
  fact(hwList, "f_vendor", hw?.cpu?.vendor || t("no_data"));
  fact(hwList, "f_cpu", hw?.cpu?.model || t("no_data"));
  fact(hwList, "f_arch", hw?.cpu?.architecture ?? t("no_data"));
  fact(hwList, "f_cores", hw ? `${hw.cpu.physical_cores ?? "?"} / ${hw.cpu.logical_threads}` : t("no_data"));
  fact(hwList, "f_freq", hw?.cpu?.max_frequency_mhz ? `${num(hw.cpu.max_frequency_mhz)} MHz` : t("no_data"));
  fact(hwList, "f_ram", memTotal(node) == null ? t("no_data") : bytes(memTotal(node)));
  fact(hwList, "f_ram_used", node.fresh && hw ? bytes(hw.memory.used_bytes) : t("no_data"));
  fact(hwList, "f_ram_free", node.fresh && hw ? bytes(hw.memory.available_bytes) : t("no_data"));
  fact(hwList, "f_temp", tempText(node));
  fact(hwList, "f_telemetry", node.hardware_ms ? t("ago", { ago: span(data.master.now_ms - node.hardware_ms) }) : t("no_data"),
    node.fresh ? "" : "no");

  const work = $("n-work");
  work.replaceChildren();
  fact(work, "f_state", st.text, st.cls);
  fact(work, "f_seen", seenText(node));
  fact(work, "f_protocol_n", node.protocol);
  fact(work, "f_jobs", num(node.jobs_running));
  fact(work, "f_flight", num(node.units_in_flight));
  fact(work, "f_compile", compileText(node));
  const u = node.units;
  fact(work, "f_units", num(u.ok));
  fact(work, "f_unit_errors", `${num(u.code_errors)} / ${num(u.failed)}`);
  fact(work, "f_mean", u.ok ? `${num(u.run_millis / u.ok / 1000, 2)} s` : t("no_data"));
  fact(work, "f_id", node.id);
  $("n-bars").replaceChildren(useBars(node));

  const net = $("n-net");
  net.replaceChildren();
  fact(net, "f_latency", node.fresh && hw?.master_latency_ms != null ? `${num(hw.master_latency_ms, 1)} ms` : t("no_data"));
  fact(net, "f_ip", hw?.primary_local_ip ?? t("no_data"));
  $("n-ifaces").replaceChildren(...(hw?.network_interfaces ?? []).map((iface) => {
    const row = el("tr");
    const name = el("th", "", iface.name);
    name.scope = "row";
    const kind = t(`kind_${iface.connection_type}`) + (iface.is_up ? "" : `, ${t("iface_down")}`);
    row.append(name, el("td", iface.is_up ? "" : "no", kind),
      el("td", "num r", iface.speed_mbps ? `${num(iface.speed_mbps)} Mb/s` : "?"),
      el("td", "num", iface.addresses.join(", ")));
    return row;
  }));

  const history = nodeChart?.id === node.id ? nodeChart.history : [];
  $("n-chart-box").replaceChildren(lineChart(history, 240, t("chart_node_label", { name: node.name })));
}

function drawSettings(data) {
  const m = data.master;
  const master = $("set-master");
  master.replaceChildren();
  fact(master, "f_name", m.name);
  fact(master, "f_version", m.version);
  fact(master, "f_protocol", t("protocol_range", { min: m.protocol_min, max: m.protocol_max }));
  fact(master, "f_up", span(m.now_ms - m.started_ms));
  fact(master, "f_data", m.data_dir);
  const on = m.mdns.interfaces?.length ? m.mdns.interfaces.join(", ") : t("mdns_all");
  fact(master, "f_mdns", !m.mdns.enabled ? t("mdns_off") : m.mdns.announcing ? t("mdns_on", { on }) : t("mdns_failed"),
    m.mdns.enabled && m.mdns.announcing ? "yes" : "no");
  $("set-ports").replaceChildren(...m.ports.map((port) => {
    const row = el("tr");
    const name = el("th", "", t(`svc_${port.service}`));
    name.scope = "row";
    row.append(name, el("td", "num", port.address));
    return row;
  }));
  $("set-fingerprint").textContent = m.fingerprint;

  const d = data.database;
  const db = $("set-db");
  db.replaceChildren();
  fact(db, "f_db_size", bytes(d.bytes));
  fact(db, "f_schema", String(d.schema));
  fact(db, "f_copies", t("copies_n", { n: d.backup_count, keep: d.daily_kept }));
  const newest = d.backups[0];
  const age = newest ? m.now_ms - newest.ms : null;
  fact(db, "f_last_copy", newest ? t("ago", { ago: span(age) }) : t("no_copy"), newest && age < 26 * 3600e3 ? "yes" : "no");
  const warn = $("set-backup-warn");
  warn.hidden = newest !== undefined && age < 26 * 3600e3; // daily copies, checked every hour
  warn.textContent = newest ? t("backup_old") : t("backup_none");
  $("set-backups").replaceChildren(...d.backups.map((copy) => {
    const item = el("li");
    const time = el("time", "num", new Date(copy.ms).toLocaleString(lang, { dateStyle: "short", timeStyle: "short", hour12 }));
    time.dateTime = new Date(copy.ms).toISOString();
    item.append(time, el("span", "dot-ev tone-ok"), el("p", "", `${copy.name}  ${bytes(copy.bytes)}`));
    item.children[1].setAttribute("aria-hidden", "true");
    return item;
  }));

  const a = data.access, n = data.nodes;
  const access = $("set-access");
  access.replaceChildren();
  fact(access, "f_dash_at", a.dashboard);
  fact(access, "f_reach", t("reach_local"), "yes");
  fact(access, "f_hosts", [...new Set(a.hosts)].join(", "));
  fact(access, "f_paired", num(n.paired));
  fact(access, "f_revoked", num(n.revoked));
  const people = (list, empty, extra) => list.length === 0 ? [el("li", "muted", t(empty))] : list.map((node) => {
    const item = el("li");
    const text = el("p");
    text.append(document.createTextNode(`${node.name ?? t("unknown_name")} `), el("span", "id", node.id.slice(0, 8)));
    item.append(el("span", "dot-ev tone-info"), text);
    item.firstChild.setAttribute("aria-hidden", "true");
    if (extra) item.append(el("p", "muted", extra(node)));
    return item;
  });
  $("set-pending").replaceChildren(...people(n.pending, "none_pending", (node) => t("approve_with", { id: node.id })));
  $("set-build").replaceChildren(...people(n.build, "none_build"));

}

// This page's own settings live in the browser: shown even without the Master.
function drawPrefs() {
  $("pref-lang").value = prefLang;
  $("pref-poll").value = String(pollMs);
  $("pref-clock").value = hour12 ? "12" : "24";
}

function translatePage() {
  document.documentElement.lang = lang;
  for (const node of document.querySelectorAll("[data-i18n]")) node.textContent = t(node.dataset.i18n);
  for (const node of document.querySelectorAll("[data-i18n-label]")) node.setAttribute("aria-label", t(node.dataset.i18nLabel));
  for (const button of document.querySelectorAll(".fold")) foldLabel(button);
}

function drawChrome() {
  $("master-name").textContent = last?.master.name ?? "…";
  $("version").textContent = last ? ` v${last.master.version}` : "";
  const state = $("master-state");
  state.textContent = failing ? t("master_down") : last ? t("master_ok") : "";
  state.className = `state ${failing ? "state-bad" : "state-ok"}`;
  $("master-clock").textContent = clock(Date.now()); // this browser's time, also without the Master
  $("master-clock").title = last ? t("seen", { ago: span(Date.now() - lastOkMs) }) : "";
  $("updated").textContent = last ? t("updated", { time: clock(lastOkMs) }) : "";
  for (const link of document.querySelectorAll("[data-route]")) {
    if (link.dataset.route === route) link.setAttribute("aria-current", "page");
    else link.removeAttribute("aria-current");
  }
  const current = document.querySelector(`[data-route="${route}"]`);
  const sheet = route === "nodes" && routeArg ? last?.nodes.find((node) => node.id === routeArg) : null;
  $("title").textContent = sheet ? sheet.name : route === "" || !current ? t("title_overview") : current.textContent;
  $("page-clock").textContent = clock(Date.now());
  // The page bar shows the same icon as the section's link.
  $("page-icon").setAttribute("href", (current ?? document.querySelector('[data-route=""]')).querySelector("use").getAttribute("href"));
}

function foldLabel(button) {
  const open = button.getAttribute("aria-expanded") === "true";
  button.setAttribute("aria-label", t(open ? "fold" : "unfold"));
  button.querySelector("use").setAttribute("href", open ? "#i-fold" : "#i-unfold");
}

// A window's title-bar button folds it for real, and the page remembers it.
for (const button of document.querySelectorAll(".fold")) {
  const body = $(button.getAttribute("aria-controls"));
  const key = `fusion-fold-${body.id}`;
  const apply = (open) => {
    body.hidden = !open;
    button.setAttribute("aria-expanded", String(open));
    foldLabel(button);
  };
  apply(localStorage.getItem(key) !== "1");
  button.addEventListener("click", () => {
    const open = body.hidden;
    apply(open);
    localStorage.setItem(key, open ? "0" : "1");
  });
}

function draw() {
  drawChrome();
  if (route === "settings") {
    drawPrefs();
    if (!settings && !failing) return setState("cargando");
    if (!settings) {
      $("error-text").textContent = `${t("error_never")} ${t("error_settings")}`;
      return setState("ajustes-sin-datos");
    }
    drawSettings(settings);
    if (failing) $("error-text").textContent = t("error_stale", { ago: span(Date.now() - lastOkMs) });
    return setState(failing ? "ajustes-error" : "ajustes");
  }
  if (route === "nodes") {
    if (!last) return setState(failing ? "error-sin-datos" : "cargando");
    if (failing) $("error-text").textContent = t("error_stale", { ago: span(Date.now() - lastOkMs) });
    if (routeArg) {
      const node = last.nodes.find((n) => n.id === routeArg);
      if (!node) {
        $("error-text").textContent = t("node_missing");
        return setState("error-sin-datos-ficha");
      }
      drawNode(last, node);
      return setState(failing ? "ficha-error" : "ficha");
    }
    if (last.nodes.length === 0) return setState(failing ? "error-sin-datos" : "vacio");
    drawNodes(last);
    return setState(failing ? "equipos-error" : "equipos");
  }
  if (route !== "") return setState("pronto");
  if (!last) return setState(failing ? "error-sin-datos" : "cargando");
  if (failing) {
    $("error-text").textContent = t("error_stale", { ago: span(Date.now() - lastOkMs) });
  }
  if (workers(last).length === 0) return setState(failing ? "error-sin-datos" : "vacio");
  drawTiles(last);
  drawTopology(last);
  drawEvents(last);
  drawShare(last);
  drawCharts(last);
  drawBuilds(last);
  setState(failing ? "error" : "completo");
}

function setState(state) {
  if (state === "error-sin-datos") $("error-text").textContent = t("error_never");
  document.body.dataset.estado = state;
}

async function poll() {
  try {
    const response = await fetch("/api/v1/overview", { cache: "no-store" });
    if (!response.ok) throw new Error(String(response.status));
    last = await response.json();
    if (route === "nodes" && routeArg) {
      const answer = await fetch(`/api/v1/nodes/${encodeURIComponent(routeArg)}`, { cache: "no-store" });
      if (!answer.ok) throw new Error(String(answer.status));
      nodeChart = await answer.json();
    }
    if (route === "settings") {
      const answer = await fetch("/api/v1/settings", { cache: "no-store" });
      if (!answer.ok) throw new Error(String(answer.status));
      settings = await answer.json();
    }
    lastOkMs = Date.now();
    failing = false;
    const wanted = prefLang === "auto" ? last.master.lang : prefLang;
    if (wanted !== lang) {
      lang = wanted;
      translatePage();
    }
  } catch {
    failing = true;
  }
  draw();
}

let timer = null;
function schedule() {
  clearTimeout(timer);
  if (document.hidden || pollMs === 0) return;
  timer = setTimeout(async () => {
    await poll();
    schedule();
  }, pollMs);
}

function parseRoute() {
  const parts = location.hash.replace(/^#\/?/, "").split("/");
  route = parts[0];
  try {
    routeArg = route === "nodes" ? decodeURIComponent(parts[1] ?? "") : "";
  } catch {
    routeArg = parts[1]; // a malformed link: no machine has that ID
  }
}

function readRoute() {
  parseRoute();
  window.scrollTo(0, 0);
  if ((route === "settings" && !settings) || (routeArg && nodeChart?.id !== routeArg)) poll().then(schedule);
  else draw();
}


document.addEventListener("visibilitychange", () => {
  if (!document.hidden) poll().then(schedule);
});
window.addEventListener("hashchange", readRoute);
$("refresh").addEventListener("click", () => poll().then(schedule));
const choose = (id, apply) => $(id).addEventListener("change", (event) => {
  localStorage.setItem(`fusion-${id.slice(5)}`, event.target.value);
  apply(event.target.value);
  draw();
});
choose("pref-lang", (value) => {
  prefLang = value;
  lang = value === "auto" ? (last?.master.lang ?? lang) : value;
  translatePage();
});
choose("pref-poll", (value) => {
  pollMs = Number(value);
  schedule();
});
choose("pref-clock", (value) => { hour12 = value === "12"; });
$("unfold-all").addEventListener("click", () => {
  for (const button of document.querySelectorAll(".fold[aria-expanded='false']")) button.click();
});
setInterval(drawChrome, 1000);
translatePage();
parseRoute();
poll().then(schedule);
