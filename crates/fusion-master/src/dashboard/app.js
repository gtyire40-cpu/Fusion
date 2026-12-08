// Fusion dashboard (Phase 6, docs/dashboard.md): reads /api/v1/overview
// every 2 s and draws it. Read-only. Data is only ever set with
// textContent or SVG attributes, never parsed as HTML.
"use strict";

const POLL_MS = 2000;
const CHART_SAMPLES = 60; // 30 min at one sample every 30 s
const SPARK_COLUMNS = 48;
const GIB = 1024 ** 3;

const T = {
  en: {
    skip: "Skip to content", master: "Master",
    nav_overview: "Overview", nav_nodes: "Nodes", nav_resources: "Resources", nav_jobs: "Jobs",
    nav_builds: "Builds & cache", nav_logs: "Logs", nav_settings: "Settings",
    title_overview: "Cluster overview", loading: "Reading the Master's state…",
    error_title: "Cannot read the Master",
    error_help: "Check on the Master's machine that fusion master start --dashboard is still running.",
    error_never: "No answer yet. The page tries again every 2 s.",
    error_stale: "Last answer {ago} ago. The page tries again every 2 s; below is the last known state.",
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
    nav_overview: "Resumen", nav_nodes: "Equipos", nav_resources: "Recursos", nav_jobs: "Trabajos",
    nav_builds: "Builds y caché", nav_logs: "Registros", nav_settings: "Ajustes",
    title_overview: "Resumen del clúster", loading: "Leyendo el estado del Master…",
    error_title: "No se puede leer el Master",
    error_help: "Comprueba en el equipo del Master que fusion master start --dashboard sigue en marcha.",
    error_never: "Todavía no hay respuesta. La página lo vuelve a intentar cada 2 s.",
    error_stale: "La última respuesta fue hace {ago}. La página lo vuelve a intentar cada 2 s; abajo está el último estado conocido.",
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
  return new Date(ms).toLocaleTimeString(lang, { hour: "2-digit", minute: "2-digit", second: "2-digit" });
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

function lineChart(history) {
  const cpu = history.map((s) => s.cpu_percent);
  const mem = history.map((s) => s.memory_percent);
  if ([...cpu, ...mem].filter((v) => v != null).length < 2) return el("p", "muted", t("chart_empty"));
  const box = el("div", "chart-box");
  const axis = el("div", "chart-y");
  axis.setAttribute("aria-hidden", "true");
  for (const label of ["100 %", "75 %", "50 %", "25 %", "0 %"]) axis.append(el("span", "", label));
  const w = 300, h = 120, step = w / (CHART_SAMPLES - 1), offset = CHART_SAMPLES - history.length;
  const plot = el("div", "chart-plot");
  const area = svg("svg", { viewBox: `0 0 ${w} ${h}`, preserveAspectRatio: "none", role: "img", "aria-label": t("chart_label") });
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
  x.append(el("span", "", `-${span(CHART_SAMPLES * 30000)}`), el("span", "", `-${span(CHART_SAMPLES * 15000)}`), el("span", "", t("now")));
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
    const time = el("time", "num", new Date(event.ms).toLocaleTimeString(lang, { hour: "2-digit", minute: "2-digit" }));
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

function translatePage() {
  document.documentElement.lang = lang;
  for (const node of document.querySelectorAll("[data-i18n]")) node.textContent = t(node.dataset.i18n);
  for (const node of document.querySelectorAll("[data-i18n-label]")) node.setAttribute("aria-label", t(node.dataset.i18nLabel));
  for (const button of document.querySelectorAll(".fold")) foldLabel(button);
}

function drawChrome() {
  $("master-name").textContent = last?.master.name ?? "…";
  $("version").textContent = last?.master.version ?? "";
  const state = $("master-state");
  state.textContent = failing ? t("master_down") : last ? t("master_ok") : "";
  state.className = `state ${failing ? "state-bad" : "state-ok"}`;
  $("master-clock").textContent = last ? clock(Date.now()) : "";
  $("master-clock").title = last ? t("seen", { ago: span(Date.now() - lastOkMs) }) : "";
  $("updated").textContent = last ? t("updated", { time: clock(lastOkMs) }) : "";
  for (const link of document.querySelectorAll("[data-route]")) {
    if (link.dataset.route === route) link.setAttribute("aria-current", "page");
    else link.removeAttribute("aria-current");
  }
  const current = document.querySelector(`[data-route="${route}"]`);
  $("title").textContent = route === "" || !current ? t("title_overview") : current.textContent;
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
    lastOkMs = Date.now();
    failing = false;
    if (last.master.lang !== lang) {
      lang = last.master.lang;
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
  if (document.hidden) return;
  timer = setTimeout(async () => {
    await poll();
    schedule();
  }, POLL_MS);
}

function readRoute() {
  route = location.hash.replace(/^#\/?/, "").split("/")[0];
  draw();
}


document.addEventListener("visibilitychange", () => {
  if (!document.hidden) poll().then(schedule);
});
window.addEventListener("hashchange", readRoute);
$("refresh").addEventListener("click", () => poll().then(schedule));
setInterval(drawChrome, 1000);
translatePage();
route = location.hash.replace(/^#\/?/, "").split("/")[0];
poll().then(schedule);
