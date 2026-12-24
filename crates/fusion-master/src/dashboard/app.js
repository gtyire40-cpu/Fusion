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
    j_running_title: "Running", j_queue_title: "Queue", j_lanes_title: "Who ran what (last 30 min)", j_stats_title: "Last 30 minutes",
    j_history_title: "History", back_jobs: "All jobs", jd_summary_title: "Summary", jd_resources_title: "Resources", jd_logs_title: "Output",
    col_job: "Job", col_priority: "Priority", col_time: "Time / limit", col_asked: "CPU and memory", col_state: "State", col_type: "Type",
    col_ended: "Ended", col_duration: "Duration", col_attempts: "Attempts", col_exit: "Exit",
    prio_low: "low", prio_normal: "normal", prio_high: "high", frozen: "frozen (a higher-priority job took its place)",
    cancel_asked: "cancel requested", none_running: "No job is running.", none_queued: "The queue is empty.",
    queue_since: "waiting {ago}", queue_for: "for {node}", queue_next: "next attempt in {in}", queue_choosing: "the Master is choosing a Worker",
    queue_paused: "{node} is paused by its owner", queue_drained: "{node} is drained", unchosen: "not chosen yet",
    no_lanes: "No job ran in the last 30 minutes.", lanes_legend: "Each row is a machine; each block a job, from start to end. Hover a block to see which.",
    lane_label: "Jobs over the last 30 minutes, by machine",
    s_ended: "Ended", s_rate: "Per minute", s_wait: "Time in the queue", s_wait_v: "median {median}, 95 % {p95}, longest {max}",
    s_none_started: "no job started", s_worker: "{name}: {jobs} jobs, used {used} of {reserved} reserved CPUs",
    s_worker_unknown: "{name}: {jobs} jobs, real use unknown (no cgroups, or an older Worker)", s_peak: "largest memory peak {peak}",
    all: "all", history_note: "The last {n} finished jobs. The CLI has all of them: fusion job list.", no_history: "No job matches.",
    f_job_type: "Type", f_args: "Arguments", f_priority: "Priority", f_attempts: "Attempts", f_retry: "Retry on", f_timeout: "Time limit",
    f_created: "Submitted", f_started: "Started", f_finished: "Ended", f_duration: "Duration", f_exit: "Exit code", f_message: "Message",
    f_origin: "Where the result comes from", f_placement: "Why here / why waiting", f_asked: "Asked (CPU / memory)", f_limits: "Applied limits (CPU / memory)",
    f_used_cpu: "CPU used", f_peak: "Memory peak", f_requires: "Requires", f_machine: "Machine", not_idempotent: ", never retried by itself",
    cpu_avg: "{s} s ({avg} CPUs on average)", req_none: "nothing", req_cpus: "{n} CPUs", req_mem: "{m} available", job_missing: "The Master has no job with this ID.",
    log_note: "The last {shown} of {total}. All of it: fusion job logs {id}", log_all: "All of it ({total}).", log_empty: "No output yet.",
    unlimited: "no limit", attempt_n: "attempt {n}", f_job_id: "Job ID", truncated: "… ({n} characters in all; fusion job show has them)",
    pref_sound: "Sounds", sound_all: "All (clicks and alerts)", sound_alerts: "Alerts only", sound_off: "Off",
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
    copies_n: "{n} (the daily ones keep the last {keep})", no_copy: "none yet", ago: "{ago} ago", never: "never",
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
    pref_windows: "Windows", unfold_all: "Unfold every window", pref_note: "Saved in this browser only, except where Fusion opens (saved on this machine). Nothing here changes the cluster.",
    pref_open: "Open Fusion from the menu", open_ask: "Ask each time", open_window: "In its window (~500 MB)", open_browser: "In the browser (~50 MB)",
    nav_overview: "Overview", nav_nodes: "Nodes", nav_resources: "Resources", nav_jobs: "Jobs",
    nav_builds: "Builds & cache", nav_logs: "Logs", nav_settings: "Settings", nav_bench: "Benchmarks",
    bn_compare_title: "Compare the machines", bn_hist_title: "Every run", bn_run: "Run the test on every machine",
   
    bn_threads_col: "Threads", bn_missing: "No result for this test (run before it existed): {names}",
    bn_none: "No results yet: press the button.", bn_started: "Started on {n} machine(s).", bn_nothing: "No connected machine has the test free now.",
    bn_mixed: "Some results come from a debug build of Fusion, several times slower: compare machines with the same build.",
    bn_debug: "debug build", col_when: "When", bn_now: "Each machine now",
    bn_about: "The same short tests on each connected Worker, as a normal job (about 20 s): integers and floating point on one thread and on all of them, memory copy and latency, SHA-256, zstd compression and disk write. They run inside Fusion’s budget there, so they measure what Fusion gets from the machine.",
    bn_single: "Integers, 1 thread", bn_multi: "Integers, all threads", bn_float: "Floating point, 1 thread", bn_float_multi: "Floating point, all threads",
    bn_memory: "Memory copy", bn_latency: "Memory latency (lower is better)", bn_sha256: "SHA-256, 1 thread", bn_zstd: "zstd compression, 1 thread", bn_disk: "Disk write (synced)",
    bn_step_start: "starting", bn_s_int1: "integers on 1 thread", bn_s_intn: "integers on all threads", bn_s_float1: "floating point on 1 thread", bn_s_floatn: "floating point on all threads",
    bn_s_memory: "memory copy", bn_s_latency: "memory latency", bn_s_sha256: "SHA-256", bn_s_zstd: "zstd compression", bn_s_disk: "disk write", bn_results: "Latest results",
    bn_m_offline: "not connected", bn_m_old: "does not have the test (older Worker: update it)", bn_m_never: "no test yet",
    bn_m_queued: "waiting: {why}", bn_why_paused: "the machine is paused by its owner", bn_why_drained: "the machine is drained",
    bn_why_busy: "another job is running there", bn_why_turn: "its turn", bn_m_sent: "sent, starting…",
    bn_m_running: "running for {s}: {step}",
    bn_m_done: "finished at {time}, in {took}", bn_m_failed: "failed ({state}): {why}",
    title_overview: "Cluster overview", loading: "Reading the Master's state…",
    error_title: "Cannot read the Master",
    error_help: "Check on the Master's machine that fusion master start --dashboard is still running.",
    error_never: "No answer yet. The page keeps trying.", error_settings: "Without the Master only this page’s own settings can be seen; they are below and still work.",
    error_stale: "Last answer {ago} ago. The page keeps trying; below is the last known state.",
    empty_title: "No Worker yet", empty_text: "The Master is running, but no machine has paired with it.",
    empty_master: "On the Master, show a pairing code:", empty_worker: "and on the other machine, join with that code:",
    r_window: "Show the last", r_note: "One point every 30 s, kept in the Master’s memory for 2 h; lost when it restarts.",
    r_cpu_title: "CPU (cores in use)", r_mem_title: "Memory (GiB in use)", r_temp_title: "Temperature (°C)", r_load_title: "Load average (1 min)",
    r_legend: "Solid: the whole machine’s use. Dotted: what Fusion uses. Dashed: Fusion’s budget.",
    r_load_note: "Processes running or waiting for a CPU. Above the machine’s threads, it is overloaded.",
    r_gpu_title: "GPU", r_gpu_text: "Fusion does not measure the machines’ GPUs yet: the Workers do not report them. It comes with GPU jobs.",
    r_disk_title: "Disk", r_disk_text: "Fusion does not measure the machines’ disks yet: the Workers do not report them.",
    r_none: "No machine sends this.", r_fusion: "Fusion {v}", r_chart: "{what}, last {span}: {values}",
    b_flow_title: "Where the units went", b_workers_title: "Each Worker", b_cache_title: "Shared cache",
    b_flow_legend: "Left: the machines that launch builds, by the units they asked for. Right: where the Master sent them, by the units each one answered; its shared cache answers the ones compiled before. What is missing on the right was compiled on the machine that launched it.",
    b_calibration_note: "Calibration: seconds this machine took for the same test unit, per compiler (fastest seen). Lower is faster; the Master uses it to choose.",
    col_calibration: "Calibration", b_asked: "{n} asked", b_answered: "{ok} compiled, {bad} failed", b_master_machine: "{name} (Master)",
    b_cache_node: "Master’s cache", b_hits: "{n} from the cache", b_none: "No build has gone through the Master since it started.",
    b_entries: "Entries", b_size: "Size", b_cache_hits: "Answers since the start", b_measured: "Entries counted", b_launchers: "Units asked for",
    l_title: "Output of the jobs", l_stream: "Stream", l_follow: "Follow the end", l_sys_title: "Master and Worker logs",
    l_sys_text: "Not kept yet: the Master and the Workers write to their terminal. They will be read from the systemd journal once Fusion installs as a service.",
    l_note: "The newest {shown} of all jobs’ output (at most {max}); a job’s own sheet has more of it.", l_empty: "No job has written anything yet.", l_cut: "[…] only its last 2 KiB here; all of it on its sheet",
    l_none: "Nothing matches these filters.", stream_stdout: "normal", stream_stderr: "errors", stream_system: "Fusion’s",
    soon_title: "Coming in the next version",
    soon_text: "This section is designed (docs/dashboard.md) but not built yet. The Overview already shows real data.",
    tile_machines: "Machines", tile_memory: "Memory", tile_running: "Running jobs", tile_queued: "Queued",
    tile_units: "Units in flight", tile_cpu: "CPU (cores)", cores_note: "in use / total", memory_note: "GiB in use / total", budget_upto: "Fusion may use up to {v} (white mark)",
    budget_drag: "Fusion’s budget on {name}: {v}. Drag the white mark (or use the arrows) to change it",
    budget_locked: "This Worker does not let the Master change its budget: start it with --allow-master-budget, or use “fusion worker budget” on that machine",
    budget_sent: "Sent; the Worker applies it within a few seconds", e_origin: "The Master refused a request from another page", e_not_found: "That machine does not exist",
    e_budget: "That budget is not valid", e_offline: "That machine is not connected", e_not_allowed: "That Worker does not let the Master change its budget", budget_none: "Fusion: no budget announced", budget_short: "Fusion up to {v}", fusion_split: "Of that, Fusion {f}, your programs {o}", fusion_none: "Fusion’s own use: no data (older Worker)",
    refresh: "Refresh now", fold: "Fold", unfold: "Unfold",
    map_title: "Cluster topology",
    map_legend: "Thick glowing line: units or jobs going through. Thin: connected, idle. Dashed: no connection.",
    topo_sort: "Order", sort_paired: "As paired", sort_name: "By name", sort_state: "By state", topo_reset: "Put back in place",
    topo_hint: "Drag a machine to move it, rest the pointer on it for details, click it to open its sheet. With the keyboard: Tab, arrows and Enter.",
    tip_cpu: "CPU", tip_mem: "Memory", tip_fusion: "Fusion uses", tip_work: "Now", tip_open: "Click: open its sheet",
    activity_title: "Recent jobs", share_title: "Resource distribution",
    col_machine: "Machine", col_cpu: "CPU (in use / total)", col_memory: "Memory (in use / total)",
    share_legend: "Bar: the whole machine. Bright: what Fusion uses. Dim: the owner’s other programs. White mark: Fusion budget.",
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
    panel: "Panel", panel_master: "Administration", panel_worker: "Worker",
    panel_no_worker: "No Worker panel on this machine: start the Worker with --dashboard.",
    nav_admin: "Manage machines", ad_code_title: "Add a machine", ad_pending_title: "Waiting for approval", ad_nodes_title: "Paired machines",
    ad_revoked_title: "Revoked", ad_codes_title: "Recent codes", ad_log_title: "What was done from this page",
    ad_ttl: "Valid for", ad_ttl_1: "1 minute", ad_ttl_5: "5 minutes", ad_ttl_10: "10 minutes", ad_ttl_30: "30 minutes", ad_ttl_60: "1 hour",
    ad_approval: "I approve it afterwards", ad_new: "Create a pairing code", ad_new_again: "Create another code",
    ad_code_about: "One code for one machine: it works once, with 3 attempts, until it expires. A new code replaces the previous one.",
    ad_live_left: "Valid for {left} more, {n} attempt(s) left", ad_live_approval: "it will wait for your approval below",
    ad_run_on: "On the new machine, run one of these:", ad_run_mdns: "Finds the Master on the local network by itself:",
    ad_run_ip: "Or with this Master’s address:", ad_copy: "Copy", ad_copied: "Copied", ad_copy_failed: "Selected: press Ctrl+C to copy",
    ad_cancel_code: "Cancel the code", ad_no_code: "No code active now.", ad_last_used: "The last code was used by {name}.",
    ad_pending_none: "No machine is waiting.", ad_approve: "Approve", ad_reject: "Reject",
    ad_col_version: "Version", ad_col_diag: "What it can do", ad_col_actions: "Actions", ad_col_valid: "Valid until",
    ad_drain_all: "Drain every machine", ad_undrain_all: "Let every machine work", ad_backup: "Back up the database now",
    ad_nodes_about: "Draining stops new work and lets the machine finish what it has. Revoking refuses it for good; to use it again, pair it as a new machine.",
    ad_revoked_about: "Forgetting deletes its jobs and records; its identity stays refused.",
    ad_drain: "Drain", ad_undrain: "Let it work", ad_build_allow: "Allow builds", ad_build_deny: "No builds", ad_test: "Test speed",
    ad_note: "Nickname and note", ad_revoke: "Revoke", ad_forget: "Forget", ad_forgotten: "forgotten, still refused", ad_none: "Nothing yet.",
    ad_s_online: "connected", ad_s_offline: "not connected, seen {ago} ago", ad_s_paused: "paused by its owner", ad_s_drained: "drained",
    ad_s_running: "{n} job(s) running", ad_v_same: "same as the Master", ad_v_other: "the Master has {v}", ad_v_unknown: "unknown (older Worker)",
    ad_d_offline: "no data while it is not connected", ad_d_compile: "compiles, {n} at a time", ad_d_no_compile: "does not compile: {why}",
    ad_d_freeze: "can freeze jobs", ad_d_no_freeze: "cannot freeze jobs (no cgroups)", ad_d_budget: "budget changeable from here",
    ad_d_no_budget: "budget fixed by its owner", ad_d_test: "has the speed test", ad_d_no_test: "no speed test (update it)", ad_d_build: "may launch builds",
    ad_d_old: "older Worker: it does not say",
    ad_cancel: "Cancel", ad_name_label: "Type {name} to confirm", ad_backup_first: "Make a backup of the database first",
    ad_revoke_title: "Revoke {name}?", ad_revoke_text: "It is refused from now on and its unfinished jobs are cancelled. This cannot be undone: to use that machine again, pair it as a new one.",
    ad_forget_title: "Forget {name}?", ad_forget_text: "Its jobs, their output and its records are deleted. Its identity stays refused.",
    ad_reject_title: "Reject {name}?", ad_reject_text: "It will not be able to join with this request.",
    ad_drain_all_title: "Drain every machine?", ad_drain_all_text: "No machine takes new jobs or units until you let them work again. What runs now finishes.",
    ad_note_title: "Nickname and note for {name}", ad_alias: "Nickname (shown across the page)", ad_note_field: "Note (only here)", ad_save: "Save",
    ad_done: "Done.", ad_backup_made: "Backup made: {file}", ad_done_drain: "{name} drained; {n} job(s) still finish there.",
    ad_done_code: "Code created, valid for {min} min: give it to the new machine with one of the commands below.",
    ad_done_approve: "{name} approved: it connects within a few seconds.", ad_done_note: "Nickname and note of {name} saved.",
    ad_done_all: "{n} machine(s) changed.", ad_done_test: "Speed test started: see Benchmarks.",
    ad_log_code: "Code created ({d})", ad_log_code_cancel: "Code cancelled", ad_log_approve: "Approved {name}", ad_log_reject: "Rejected {name}",
    ad_log_drain: "Drained {name}", ad_log_undrain: "{name} works again", ad_log_drain_all: "Drained every machine ({d})",
    ad_log_undrain_all: "Every machine works again ({d})", ad_log_build_allow: "{name} may launch builds", ad_log_build_deny: "{name} may no longer launch builds",
    ad_log_revoke: "Revoked {name} ({d} job(s) cancelled)", ad_log_forget: "Forgot {name}", ad_log_note: "Nickname and note of {name}",
    ad_log_backup: "Backup {d}", ad_log_benchmark: "Speed test on {name}",
    ad_c_active: "active", ad_c_used: "used by {name}", ad_c_expired: "expired", ad_c_exhausted: "out of attempts", ad_c_replaced: "replaced",
    ad_c_cancelled: "cancelled", ad_c_approval: ", needs approval",
    e_confirm: "The name typed does not match", e_ttl: "That validity is not allowed", e_alias: "The nickname is too long or has odd characters",
    e_note: "The note is too long or has odd characters", e_no_test: "That machine cannot run the test now", e_request: "The request was not valid",
    ad_tab_machines: "Machines", ad_tab_pair: "Pairing", ad_tab_jobs: "Jobs", ad_tab_build: "Compiling & cache", ad_tab_backups: "Backups", ad_tab_log: "Log",
    ad_discover_title: "Masters on the network", ad_discover_run: "Look for Masters", ad_discover_looking: "Listening for 3 s…",
    ad_discover_about: "Listens 3 s for the Masters announced on the local network (mDNS), as fusion worker discover does.",
    ad_discover_none: "No Master found. The Master must run without --no-mdns, and the firewall must allow UDP port 5353.",
    ad_discover_this: "this Master", ad_discover_ports: "node port {n}, code port {c}; CA starts with {ca}", ad_discover_found: "{n} Master(s) found.",
    ad_submit_title: "Queue a job", ad_j_type: "Job type", ad_j_node: "Machine", ad_j_args: "Arguments, one per line", ad_j_timeout: "Time limit (s)",
    ad_j_prio: "Priority", ad_j_retries: "Retries", ad_j_retry_on: "Retry when", ad_j_more: "Limits and requirements (optional)",
    ad_j_cpus: "CPU limit (cores)", ad_j_mem: "Memory limit (MiB)", ad_j_mincpus: "At least this many CPUs", ad_j_minmem: "At least this much free memory (MiB)",
    ad_j_send: "Queue it", ad_j_auto: "Let the Master choose", ad_j_no_types: "No connected Worker announces job types.",
    ad_j_max: "This type allows at most {t} s; empty, it gets that.", ad_j_nolimit: "Empty, the limit is 3600 s.",
    ad_j_unsafe: "Not safe to run twice: the Master never retries it by itself.", ad_j_runs_on: "Runs on: {names}.",
    ad_j_done: "Job {id} queued: follow it in Jobs.", ad_j_bad: "“{what}” needs a number",
    rc_disconnect: "the Worker went away", rc_error: "it could not start", rc_exit: "it ended with an error", rc_timeout: "it ran out of time",
    rc_oom: "it ran out of memory", rc_rejected: "the Worker refused it",
    ad_jobs_title: "Running, queued and recent", ad_j_cancel: "Cancel", ad_j_retry: "Retry", ad_j_master_picks: "the Master chooses",
    ad_j_cancelled: "Job {id} cancelled before it started.", ad_j_stopping: "Job {id}: the Master stops it on its Worker.", ad_j_requeued: "Job {id} queued again.",
    ad_caches_title: "Caches", ad_c_shared: "Shared cache (Master)", ad_c_local: "Local cache of this machine", ad_c_entries: "{n} units, {size}",
    ad_c_hits: "{n} since the Master started", ad_c_path: "Where", ad_c_holds: "Holds", ad_c_served: "Served", ad_c_clear: "Empty it", ad_c_clear_title: "Empty the {what}?",
    ad_c_clear_text: "Every compiled unit in it is deleted; the next builds compile them again.", ad_c_cleared: "{what}: emptied.", ad_c_counting: "Counting…",
    ad_caches_about: "The shared cache is the Master’s: units any machine compiled, served to the others. The local one belongs to this machine’s user (fusion cache). Emptying them only makes the next builds slower.",
    ad_tc_title: "Compiler packages", ad_tc_compiler: "Compiler", ad_tc_pack: "Package it", ad_tc_package: "Package", ad_tc_size: "Size",
    ad_tc_about: "Workers compile with exactly these compilers (fusion toolchain pack). A build whose compiler has no package here compiles only on its own machine.",
    ad_tc_none: "No compiler packages yet.", ad_tc_remove: "Remove", ad_tc_remove_title: "Remove the package {name}?",
    ad_tc_remove_text: "Builds that use this compiler compile only on their own machine until you package it again.",
    ad_tc_packing: "Packaging… it can take a minute.", ad_tc_packed: "Package made: {detail}.", ad_tc_removed: "Package removed.", ad_builders_none: "No machine may launch builds.",
    ad_backups_title: "Copies of the database", ad_b_name: "Copy", ad_b_restore: "Restore…", ad_b_restore_title: "Restore {name}",
    ad_b_restore_text: "The Master must be stopped for this, so it is done in its terminal:", ad_b_step1: "1. Stop the Master (Ctrl+C in its terminal).",
    ad_b_step2: "2. Run:", ad_b_step3: "3. Start it again. The database it replaces is kept next to it.", ad_b_none: "No copies yet.",
    ad_b_about: "Copies in {dir}. The Master also makes one a day by itself.", ad_close: "Close",
    ad_lf_action: "Action", ad_lf_all: "All", ad_lf_any: "Any machine",
    ad_log_job_submit: "Job {d} queued", ad_log_job_cancel: "Job {d} cancelled", ad_log_job_retry: "Job {d} queued again",
    ad_log_cache_clear: "Cache emptied ({d})", ad_log_toolchain_pack: "Compiler packaged ({d})", ad_log_toolchain_remove: "Compiler package removed ({d})",
    nav_apps: "Applications", nav_apps_library: "Application library", nav_apps_detected: "Detected applications",
    app_library_intro: "What Fusion knows how to share out, and what the machines of your network offer.",
    app_detected_intro: "Only what each owner lets their Worker offer. A machine that is off says nothing until it is back.",
    app_col_app: "Application", app_name_blender: "Blender", app_name_mpi: "MPI", app_name_compile: "C/C++ compiling", app_name_generic: "Program as a job type",
    app_announced: "announced", app_level_checked: "checked", app_checked: "checked on {date}", app_finished_unversioned: "finished well on {date} (no version declared)",
    app_same_version: "same version", app_unchecked: "not checked",
    app_available: "available", app_paused: "paused", app_drained: "draining", app_no_networks: "no private networks",
    app_not_announced: "does not announce it", app_old_worker: "older Fusion: does not tell", app_offline: "offline: no data",
    app_versions_differ: "Different versions of {apps}. Not an error: a job that asks for a given version only goes to the machines that have it.",
    app_compile_cell: "{arch}, {slots} at once", app_generic: "job type", app_integration: "integration",
    app_omitted: "There are {n} more types not shown: the table shows at most 100, with names of up to 128 characters.",
    app_filter_node: "Machine", app_filter_level: "Level", app_filter_kind: "Kind",
    card_what: "What it does", card_needs: "What it needs", card_limits: "What it does not do", card_validated: "Validation", card_open: "See card",
    card_in_network: "In your network: {announced} announce it · {checked} checked · {available} available now",
    card_in_network_compile: "In your network: {n} can compile · {m} available now",
    card_generic_in_network: "In your network: {n} job types announced by the connected machines",
    card_blender_what: "Shares out the frames of an animation among Workers (fusion render).",
    card_blender_needs: "Blender on each Worker and a blender-render job type that uses the blender adapter. It runs in the sandbox, without network.",
    card_blender_limits: "It shares out by frames: one frame is never split among machines. The scene is checked, with Blender, on the machine that launches the command before it is sent.",
    card_blender_validated: "Tested on real machines (ASUS, X280 and T410, December 2026, Blender 4.5 LTS): a project shared out among two machines, and a Worker cut halfway without lost or repeated frames. Frames from different processors are compared with a tolerance (PSNR of at least 60 dB), not byte for byte.",
    card_mpi_what: "Runs the processes of an MPI program in a private network among Workers (fusion mpi run).",
    card_mpi_needs: "Open MPI on each Worker, a job type that uses the mpi adapter, and a Worker that can run private networks.",
    card_mpi_limits: "If a member falls, fusion mpi run stops the group but does not start it again (without checkpoints it would start from scratch). Starting again is for templates with \"restart\".",
    card_mpi_validated: "Tested between the ASUS and the X280 over Wi-Fi (Open MPI 4.1.6) and between the ASUS and the T410 (18-12-2026, unpublished program).",
    card_compile_what: "Shares out compile commands (cc, c++, gcc, g++, clang, clang++) with fusion build.",
    card_compile_needs: "A Worker started with --compile-units and a sandbox that works. The Master packages the compiler and sends it to the Worker.",
    card_compile_limits: "It does not compile Rust (rustc). Linking and the other compiler calls run on the machine that launches the build. Launched from the fastest machine, sharing out does not help.",
    card_compile_validated: "Tested with Git and AWS-LC on the ASUS, X280 and T410 (December 2026): Git launched from the T410 by cable takes 58.5 s shared out against 138.5 s without Fusion. Not tested between real machines: telling the Master when the sampled check of a unit differs.",
    card_generic_what: "Nothing by itself: each job is one run of the program as its owner set it up. Sharing out means splitting the task into jobs yourself (for example fusion job submit --range … --per …).",
    card_generic_needs: "A job type in the Worker's job-types.json.",
    card_generic_limits: "Fusion does not know how to split the program. The cache only applies to types marked cacheable.",
    card_generic_validated: "No validation of its own: each type is its owner's program. «Checked» in Detected applications says which machine ran it well.",
    e_args: "Too many arguments (64 at most)",
  },
  es: {
    skip: "Saltar al contenido", master: "Master",
    j_running_title: "En marcha", j_queue_title: "Cola", j_lanes_title: "Quién corrió qué (últimos 30 min)", j_stats_title: "Últimos 30 minutos",
    j_history_title: "Historial", back_jobs: "Todos los trabajos", jd_summary_title: "Resumen", jd_resources_title: "Recursos", jd_logs_title: "Salida",
    col_job: "Trabajo", col_priority: "Prioridad", col_time: "Tiempo / máximo", col_asked: "CPU y memoria", col_state: "Estado", col_type: "Tipo",
    col_ended: "Terminó", col_duration: "Duración", col_attempts: "Intentos", col_exit: "Salida",
    prio_low: "baja", prio_normal: "normal", prio_high: "alta", frozen: "congelado (le quitó el sitio uno de más prioridad)",
    cancel_asked: "cancelación pedida", none_running: "No hay ningún trabajo en marcha.", none_queued: "La cola está vacía.",
    queue_since: "esperando {ago}", queue_for: "para {node}", queue_next: "siguiente intento en {in}", queue_choosing: "el Master está eligiendo un Worker",
    queue_paused: "{node} está en pausa por su dueño", queue_drained: "{node} está drenado", unchosen: "sin elegir todavía",
    no_lanes: "Ningún trabajo corrió en los últimos 30 minutos.", lanes_legend: "Cada fila es un equipo; cada bloque, un trabajo de principio a fin. Pasa el ratón por un bloque para ver cuál.",
    lane_label: "Trabajos de los últimos 30 minutos, por equipo",
    s_ended: "Terminados", s_rate: "Por minuto", s_wait: "Tiempo en cola", s_wait_v: "mediana {median}, 95 % {p95}, máximo {max}",
    s_none_started: "no empezó ningún trabajo", s_worker: "{name}: {jobs} trabajos, usó {used} de {reserved} CPUs reservadas",
    s_worker_unknown: "{name}: {jobs} trabajos, uso real desconocido (sin cgroups, o un Worker anterior)", s_peak: "mayor pico de memoria {peak}",
    all: "todos", history_note: "Los últimos {n} trabajos terminados. La CLI los tiene todos: fusion job list.", no_history: "Ningún trabajo coincide.",
    f_job_type: "Tipo", f_args: "Argumentos", f_priority: "Prioridad", f_attempts: "Intentos", f_retry: "Reintentar si", f_timeout: "Tiempo máximo",
    f_created: "Enviado", f_started: "Empezó", f_finished: "Terminó", f_duration: "Duración", f_exit: "Código de salida", f_message: "Mensaje",
    f_origin: "De dónde sale el resultado", f_placement: "Por qué aquí / por qué espera", f_asked: "Pedido (CPU / memoria)", f_limits: "Límites aplicados (CPU / memoria)",
    f_used_cpu: "CPU usada", f_peak: "Pico de memoria", f_requires: "Requisitos", f_machine: "Equipo", not_idempotent: ", nunca se reintenta solo",
    cpu_avg: "{s} s ({avg} CPUs de media)", req_none: "ninguno", req_cpus: "{n} CPUs", req_mem: "{m} disponibles", job_missing: "El Master no tiene ningún trabajo con este ID.",
    log_note: "Los últimos {shown} de {total}. Entera: fusion job logs {id}", log_all: "Entera ({total}).", log_empty: "Todavía sin salida.",
    unlimited: "sin límite", attempt_n: "intento {n}", f_job_id: "ID del trabajo", truncated: "… ({n} caracteres en total; fusion job show los tiene)",
    pref_sound: "Sonidos", sound_all: "Todos (clics y avisos)", sound_alerts: "Solo avisos", sound_off: "Apagados",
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
    copies_n: "{n} (de las diarias se guardan las {keep} últimas)", no_copy: "ninguna todavía", ago: "hace {ago}", never: "nunca",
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
    pref_windows: "Ventanas", unfold_all: "Desplegar todas las ventanas", pref_note: "Se guarda solo en este navegador, salvo dónde se abre Fusion (se guarda en este equipo). Nada de aquí cambia el clúster.",
    pref_open: "Abrir Fusion desde el menú", open_ask: "Preguntar cada vez", open_window: "En su ventana (~500 MB)", open_browser: "En el navegador (~50 MB)",
    nav_overview: "Resumen", nav_nodes: "Equipos", nav_resources: "Recursos", nav_jobs: "Trabajos",
    nav_builds: "Builds y caché", nav_logs: "Registros", nav_settings: "Ajustes", nav_bench: "Pruebas de rendimiento",
    bn_compare_title: "Comparar los equipos", bn_hist_title: "Todas las pruebas", bn_run: "Lanzar la prueba en todos los equipos",
   
    bn_threads_col: "Hilos", bn_missing: "Sin resultado de esta prueba (hecha antes de que existiera): {names}",
    bn_none: "Todavía no hay resultados: pulsa el botón.", bn_started: "Lanzada en {n} equipo(s).", bn_nothing: "Ningún equipo conectado tiene la prueba libre ahora.",
    bn_mixed: "Algunos resultados vienen de un Fusion compilado en modo debug, varias veces más lento: compara equipos con la misma compilación.",
    bn_debug: "compilación debug", col_when: "Cuándo", bn_now: "Cada equipo ahora",
    bn_about: "Las mismas pruebas cortas en cada Worker conectado, como un trabajo normal (unos 20 s): enteros y coma flotante en un hilo y en todos, copia y latencia de memoria, SHA-256, compresión zstd y escritura en disco. Corren dentro del presupuesto de Fusion en ese equipo, así que miden lo que Fusion saca de él.",
    bn_single: "Enteros, 1 hilo", bn_multi: "Enteros, todos los hilos", bn_float: "Coma flotante, 1 hilo", bn_float_multi: "Coma flotante, todos los hilos",
    bn_memory: "Copia de memoria", bn_latency: "Latencia de memoria (menos es mejor)", bn_sha256: "SHA-256, 1 hilo", bn_zstd: "Compresión zstd, 1 hilo", bn_disk: "Escritura en disco (sincronizada)",
    bn_step_start: "arrancando", bn_s_int1: "enteros en 1 hilo", bn_s_intn: "enteros en todos los hilos", bn_s_float1: "coma flotante en 1 hilo", bn_s_floatn: "coma flotante en todos los hilos",
    bn_s_memory: "copia de memoria", bn_s_latency: "latencia de memoria", bn_s_sha256: "SHA-256", bn_s_zstd: "compresión zstd", bn_s_disk: "escritura en disco", bn_results: "Últimos resultados",
    bn_m_offline: "no está conectado", bn_m_old: "no tiene la prueba (Worker antiguo: actualízalo)", bn_m_never: "todavía sin pruebas",
    bn_m_queued: "esperando: {why}", bn_why_paused: "el equipo está en pausa por su dueño", bn_why_drained: "el equipo está drenado",
    bn_why_busy: "hay otro trabajo en marcha ahí", bn_why_turn: "su turno", bn_m_sent: "enviada, arrancando…",
    bn_m_running: "ejecutándose desde hace {s}: {step}",
    bn_m_done: "terminada a las {time}, en {took}", bn_m_failed: "falló ({state}): {why}",
    title_overview: "Resumen del clúster", loading: "Leyendo el estado del Master…",
    error_title: "No se puede leer el Master",
    error_help: "Comprueba en el equipo del Master que fusion master start --dashboard sigue en marcha.",
    error_never: "Todavía no hay respuesta. La página lo sigue intentando.", error_settings: "Sin el Master solo se ven los ajustes de esta página; están abajo y funcionan igual.",
    error_stale: "La última respuesta fue hace {ago}. La página lo sigue intentando; abajo está el último estado conocido.",
    empty_title: "Todavía no hay ningún Worker", empty_text: "El Master está en marcha, pero ningún equipo se ha emparejado con él.",
    empty_master: "En el Master, muestra un código de emparejamiento:", empty_worker: "y en el otro equipo, únelo con ese código:",
    r_window: "Mostrar los últimos", r_note: "Un punto cada 30 s, guardado 2 h en la memoria del Master; se pierde al reiniciarlo.",
    r_cpu_title: "CPU (núcleos en uso)", r_mem_title: "Memoria (GiB en uso)", r_temp_title: "Temperatura (°C)", r_load_title: "Carga media (1 min)",
    r_legend: "Continua: lo que usa el equipo entero. Punteada: lo que usa Fusion. Discontinua: presupuesto de Fusion.",
    r_load_note: "Procesos en marcha o esperando una CPU. Por encima de los hilos del equipo, va sobrecargado.",
    r_gpu_title: "GPU", r_gpu_text: "Fusion aún no mide la GPU de los equipos: los Workers no la mandan. Llegará con los trabajos de GPU.",
    r_disk_title: "Disco", r_disk_text: "Fusion aún no mide el disco de los equipos: los Workers no lo mandan.",
    r_none: "Ningún equipo manda este dato.", r_fusion: "Fusion {v}", r_chart: "{what}, últimos {span}: {values}",
    b_flow_title: "A dónde fueron las unidades", b_workers_title: "Cada Worker", b_cache_title: "Caché compartida",
    b_flow_legend: "Izquierda: los equipos que lanzan builds, según las unidades que pidieron. Derecha: a dónde las mandó el Master, según las que contestó cada uno; su caché compartida contesta las que ya se compilaron antes. Lo que falta a la derecha se compiló en el equipo que lanzó la build.",
    b_calibration_note: "Calibración: segundos que tardó este equipo con la misma unidad de prueba, por compilador (el mejor visto). Menos es más rápido; el Master la usa para elegir.",
    col_calibration: "Calibración", b_asked: "{n} pedidas", b_answered: "{ok} compiladas, {bad} fallidas", b_master_machine: "{name} (Master)",
    b_cache_node: "Caché del Master", b_hits: "{n} de la caché", b_none: "Ninguna build ha pasado por el Master desde que arrancó.",
    b_entries: "Entradas", b_size: "Tamaño", b_cache_hits: "Respuestas desde el arranque", b_measured: "Entradas contadas", b_launchers: "Unidades pedidas",
    l_title: "Salida de los trabajos", l_stream: "Flujo", l_follow: "Seguir el final", l_sys_title: "Registros del Master y los Workers",
    l_sys_text: "Todavía no se guardan: el Master y los Workers escriben en su terminal. Se leerán del journal de systemd cuando Fusion se instale como servicio.",
    l_note: "Lo último ({shown}) de la salida de todos los trabajos (como mucho {max}); la ficha de cada trabajo tiene más.", l_empty: "Ningún trabajo ha escrito nada todavía.", l_cut: "[…] aquí solo sus últimos 2 KiB; entera en su ficha",
    l_none: "Nada coincide con estos filtros.", stream_stdout: "normal", stream_stderr: "errores", stream_system: "de Fusion",
    soon_title: "Llega en la próxima versión",
    soon_text: "Esta sección está diseñada (docs/dashboard.md) pero todavía no está hecha. El Resumen ya muestra datos reales.",
    tile_machines: "Equipos", tile_memory: "Memoria", tile_running: "Trabajos en marcha", tile_queued: "En cola",
    tile_units: "Unidades en vuelo", tile_cpu: "CPU (núcleos)", cores_note: "en uso / total", memory_note: "GiB en uso / total", budget_upto: "Fusion puede usar hasta {v} (marca blanca)",
    budget_drag: "Presupuesto de Fusion en {name}: {v}. Arrastra la marca blanca (o usa las flechas) para cambiarlo",
    budget_locked: "Este Worker no deja que el Master cambie su presupuesto: arráncalo con --allow-master-budget o usa «fusion worker budget» en ese equipo",
    budget_sent: "Enviado; el Worker lo aplica en unos segundos", e_origin: "El Master rechazó una petición de otra página", e_not_found: "Ese equipo no existe",
    e_budget: "Ese presupuesto no vale", e_offline: "Ese equipo no está conectado", e_not_allowed: "Ese Worker no deja que el Master cambie su presupuesto", budget_none: "Fusion: sin presupuesto anunciado", budget_short: "Fusion hasta {v}", fusion_split: "De ello, Fusion {f}, tus programas {o}", fusion_none: "Uso propio de Fusion: sin dato (Worker antiguo)",
    refresh: "Actualizar ahora", fold: "Plegar", unfold: "Desplegar",
    map_title: "Topología del clúster",
    map_legend: "Línea gruesa que brilla: hay unidades o trabajos pasando. Fina: conectado sin actividad. Discontinua: sin conexión.",
    topo_sort: "Orden", sort_paired: "Según se emparejaron", sort_name: "Por nombre", sort_state: "Por estado", topo_reset: "Volver a colocar",
    topo_hint: "Arrastra un equipo para moverlo, deja el ratón encima para ver detalles y haz clic para abrir su ficha. Con teclado: Tab, flechas e Intro.",
    tip_cpu: "CPU", tip_mem: "Memoria", tip_fusion: "Fusion usa", tip_work: "Ahora", tip_open: "Clic: abrir su ficha",
    activity_title: "Trabajos recientes", share_title: "Reparto de recursos",
    col_machine: "Equipo", col_cpu: "CPU (en uso / total)", col_memory: "Memoria (en uso / total)",
    share_legend: "Barra: el equipo entero. Brillante: lo que usa Fusion. Apagado: los otros programas del dueño. Marca blanca: presupuesto de Fusion.",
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
    panel: "Panel", panel_master: "Administración", panel_worker: "Worker",
    panel_no_worker: "No hay panel del Worker en este equipo: arranca el Worker con --dashboard.",
    nav_admin: "Administrar equipos", ad_code_title: "Añadir un equipo", ad_pending_title: "Esperando aprobación", ad_nodes_title: "Equipos emparejados",
    ad_revoked_title: "Revocados", ad_codes_title: "Códigos recientes", ad_log_title: "Lo que se ha hecho desde esta página",
    ad_ttl: "Vale durante", ad_ttl_1: "1 minuto", ad_ttl_5: "5 minutos", ad_ttl_10: "10 minutos", ad_ttl_30: "30 minutos", ad_ttl_60: "1 hora",
    ad_approval: "Lo apruebo yo después", ad_new: "Crear un código de emparejamiento", ad_new_again: "Crear otro código",
    ad_code_about: "Un código para un equipo: sirve una vez, con 3 intentos, hasta que caduca. Un código nuevo reemplaza al anterior.",
    ad_live_left: "Vale {left} más, quedan {n} intento(s)", ad_live_approval: "esperará tu aprobación aquí abajo",
    ad_run_on: "En el equipo nuevo, ejecuta uno de estos:", ad_run_mdns: "Encuentra solo al Master en la red local:",
    ad_run_ip: "O con la dirección de este Master:", ad_copy: "Copiar", ad_copied: "Copiado", ad_copy_failed: "Seleccionado: pulsa Ctrl+C para copiar",
    ad_cancel_code: "Cancelar el código", ad_no_code: "Ningún código activo ahora.", ad_last_used: "El último código lo usó {name}.",
    ad_pending_none: "Ningún equipo está esperando.", ad_approve: "Aprobar", ad_reject: "Rechazar",
    ad_col_version: "Versión", ad_col_diag: "Qué puede hacer", ad_col_actions: "Acciones", ad_col_valid: "Vale hasta",
    ad_drain_all: "Drenar todos los equipos", ad_undrain_all: "Dejar trabajar a todos", ad_backup: "Hacer copia de la base de datos ahora",
    ad_nodes_about: "Drenar para el trabajo nuevo y deja que el equipo termine lo que tiene. Revocar lo rechaza para siempre; para volver a usarlo, emparéjalo como equipo nuevo.",
    ad_revoked_about: "Olvidar borra sus trabajos y sus registros; su identidad sigue rechazada.",
    ad_drain: "Drenar", ad_undrain: "Dejar trabajar", ad_build_allow: "Permitir builds", ad_build_deny: "Quitar builds", ad_test: "Probar rendimiento",
    ad_note: "Apodo y nota", ad_revoke: "Revocar", ad_forget: "Olvidar", ad_forgotten: "olvidado, sigue rechazado", ad_none: "Nada todavía.",
    ad_s_online: "conectado", ad_s_offline: "desconectado, visto hace {ago}", ad_s_paused: "pausado por su dueño", ad_s_drained: "drenado",
    ad_s_running: "{n} trabajo(s) en marcha", ad_v_same: "igual que el Master", ad_v_other: "el Master tiene {v}", ad_v_unknown: "desconocida (Worker antiguo)",
    ad_d_offline: "sin datos mientras no está conectado", ad_d_compile: "compila, {n} a la vez", ad_d_no_compile: "no compila: {why}",
    ad_d_freeze: "puede congelar trabajos", ad_d_no_freeze: "no puede congelar trabajos (sin cgroups)", ad_d_budget: "presupuesto cambiable desde aquí",
    ad_d_no_budget: "presupuesto fijado por su dueño", ad_d_test: "tiene la prueba de rendimiento", ad_d_no_test: "sin prueba de rendimiento (actualízalo)", ad_d_build: "puede lanzar builds",
    ad_d_old: "Worker antiguo: no lo dice",
    ad_cancel: "Cancelar", ad_name_label: "Escribe {name} para confirmar", ad_backup_first: "Hacer antes una copia de la base de datos",
    ad_revoke_title: "¿Revocar {name}?", ad_revoke_text: "Desde ahora se rechaza y se cancelan sus trabajos sin terminar. No se puede deshacer: para volver a usar ese equipo, emparéjalo como uno nuevo.",
    ad_forget_title: "¿Olvidar {name}?", ad_forget_text: "Se borran sus trabajos, su salida y sus registros. Su identidad sigue rechazada.",
    ad_reject_title: "¿Rechazar {name}?", ad_reject_text: "No podrá unirse con esta petición.",
    ad_drain_all_title: "¿Drenar todos los equipos?", ad_drain_all_text: "Ningún equipo acepta trabajos ni unidades nuevas hasta que los dejes trabajar otra vez. Lo que corre ahora termina.",
    ad_note_title: "Apodo y nota de {name}", ad_alias: "Apodo (se ve en toda la página)", ad_note_field: "Nota (solo aquí)", ad_save: "Guardar",
    ad_done: "Hecho.", ad_backup_made: "Copia hecha: {file}", ad_done_drain: "{name} drenado; allí terminan todavía {n} trabajo(s).",
    ad_done_code: "Código creado, vale {min} min: pásalo al equipo nuevo con uno de los comandos de abajo.",
    ad_done_approve: "{name} aprobado: se conecta en unos segundos.", ad_done_note: "Apodo y nota de {name} guardados.",
    ad_done_all: "{n} equipo(s) cambiados.", ad_done_test: "Prueba lanzada: mírala en Pruebas de rendimiento.",
    ad_log_code: "Código creado ({d})", ad_log_code_cancel: "Código cancelado", ad_log_approve: "{name} aprobado", ad_log_reject: "{name} rechazado",
    ad_log_drain: "{name} drenado", ad_log_undrain: "{name} vuelve a trabajar", ad_log_drain_all: "Todos los equipos drenados ({d})",
    ad_log_undrain_all: "Todos los equipos vuelven a trabajar ({d})", ad_log_build_allow: "{name} puede lanzar builds", ad_log_build_deny: "{name} ya no puede lanzar builds",
    ad_log_revoke: "{name} revocado ({d} trabajo(s) cancelados)", ad_log_forget: "{name} olvidado", ad_log_note: "Apodo y nota de {name}",
    ad_log_backup: "Copia {d}", ad_log_benchmark: "Prueba de rendimiento en {name}",
    ad_c_active: "activo", ad_c_used: "usado por {name}", ad_c_expired: "caducado", ad_c_exhausted: "sin intentos", ad_c_replaced: "reemplazado",
    ad_c_cancelled: "cancelado", ad_c_approval: ", con aprobación",
    e_confirm: "El nombre escrito no coincide", e_ttl: "Esa validez no se permite", e_alias: "El apodo es demasiado largo o tiene caracteres raros",
    e_note: "La nota es demasiado larga o tiene caracteres raros", e_no_test: "Ese equipo no puede hacer la prueba ahora", e_request: "La petición no era válida",
    ad_tab_machines: "Equipos", ad_tab_pair: "Emparejar", ad_tab_jobs: "Trabajos", ad_tab_build: "Compilación y caché", ad_tab_backups: "Copias", ad_tab_log: "Registro",
    ad_discover_title: "Masters en la red", ad_discover_run: "Buscar Masters", ad_discover_looking: "Escuchando 3 s…",
    ad_discover_about: "Escucha 3 s los Masters que se anuncian en la red local (mDNS), como fusion worker discover.",
    ad_discover_none: "No se encontró ningún Master. Tiene que estar en marcha sin --no-mdns y el cortafuegos tiene que dejar pasar el puerto UDP 5353.",
    ad_discover_this: "este Master", ad_discover_ports: "puerto de nodos {n}, puerto de códigos {c}; la CA empieza por {ca}", ad_discover_found: "{n} Master(s) encontrado(s).",
    ad_submit_title: "Poner un trabajo en cola", ad_j_type: "Tipo de trabajo", ad_j_node: "Equipo", ad_j_args: "Argumentos, uno por línea", ad_j_timeout: "Tiempo máximo (s)",
    ad_j_prio: "Prioridad", ad_j_retries: "Reintentos", ad_j_retry_on: "Reintentar si", ad_j_more: "Límites y requisitos (opcional)",
    ad_j_cpus: "Límite de CPU (núcleos)", ad_j_mem: "Límite de memoria (MiB)", ad_j_mincpus: "Al menos estas CPU", ad_j_minmem: "Al menos esta memoria libre (MiB)",
    ad_j_send: "Ponerlo en cola", ad_j_auto: "Que elija el Master", ad_j_no_types: "Ningún Worker conectado anuncia tipos de trabajo.",
    ad_j_max: "Este tipo permite como mucho {t} s; vacío, se usa eso.", ad_j_nolimit: "Vacío, el máximo es 3600 s.",
    ad_j_unsafe: "No es seguro hacerlo dos veces: el Master nunca lo reintenta solo.", ad_j_runs_on: "Lo hacen: {names}.",
    ad_j_done: "Trabajo {id} en cola: síguelo en Trabajos.", ad_j_bad: "«{what}» tiene que ser un número",
    rc_disconnect: "el Worker se fue", rc_error: "no pudo empezar", rc_exit: "terminó con error", rc_timeout: "se le acabó el tiempo",
    rc_oom: "se quedó sin memoria", rc_rejected: "el Worker lo rechazó",
    ad_jobs_title: "En marcha, en cola y recientes", ad_j_cancel: "Cancelar", ad_j_retry: "Reintentar", ad_j_master_picks: "lo elige el Master",
    ad_j_cancelled: "Trabajo {id} cancelado antes de empezar.", ad_j_stopping: "Trabajo {id}: el Master lo para en su Worker.", ad_j_requeued: "Trabajo {id} otra vez en cola.",
    ad_caches_title: "Cachés", ad_c_shared: "Caché compartida (Master)", ad_c_local: "Caché local de este equipo", ad_c_entries: "{n} unidades, {size}",
    ad_c_hits: "{n} desde que arrancó el Master", ad_c_path: "Dónde", ad_c_holds: "Guarda", ad_c_served: "Servidas", ad_c_clear: "Vaciarla", ad_c_clear_title: "¿Vaciar la {what}?",
    ad_c_clear_text: "Se borra cada unidad compilada que guarda; los próximos builds las vuelven a compilar.", ad_c_cleared: "{what}: vaciada.", ad_c_counting: "Contando…",
    ad_caches_about: "La caché compartida es la del Master: unidades que compiló cualquier equipo y que sirve a los demás. La local es la del usuario de este equipo (fusion cache). Vaciarlas solo hace más lentos los próximos builds.",
    ad_tc_title: "Paquetes de compilador", ad_tc_compiler: "Compilador", ad_tc_pack: "Empaquetarlo", ad_tc_package: "Paquete", ad_tc_size: "Tamaño",
    ad_tc_about: "Los Workers compilan exactamente con estos compiladores (fusion toolchain pack). Un build cuyo compilador no tiene paquete aquí compila solo en su propio equipo.",
    ad_tc_none: "Todavía no hay paquetes de compilador.", ad_tc_remove: "Quitar", ad_tc_remove_title: "¿Quitar el paquete {name}?",
    ad_tc_remove_text: "Los builds que usan ese compilador compilan solo en su propio equipo hasta que lo vuelvas a empaquetar.",
    ad_tc_packing: "Empaquetando… puede tardar un minuto.", ad_tc_packed: "Paquete hecho: {detail}.", ad_tc_removed: "Paquete quitado.", ad_builders_none: "Ningún equipo puede lanzar builds.",
    ad_backups_title: "Copias de la base de datos", ad_b_name: "Copia", ad_b_restore: "Restaurar…", ad_b_restore_title: "Restaurar {name}",
    ad_b_restore_text: "Para esto el Master tiene que estar parado, así que se hace en su terminal:", ad_b_step1: "1. Para el Master (Ctrl+C en su terminal).",
    ad_b_step2: "2. Ejecuta:", ad_b_step3: "3. Arráncalo otra vez. La base de datos que se sustituye se guarda al lado.", ad_b_none: "Todavía no hay copias.",
    ad_b_about: "Copias en {dir}. El Master además hace una al día él solo.", ad_close: "Cerrar",
    ad_lf_action: "Acción", ad_lf_all: "Todas", ad_lf_any: "Cualquier equipo",
    ad_log_job_submit: "Trabajo {d} en cola", ad_log_job_cancel: "Trabajo {d} cancelado", ad_log_job_retry: "Trabajo {d} otra vez en cola",
    ad_log_cache_clear: "Caché vaciada ({d})", ad_log_toolchain_pack: "Compilador empaquetado ({d})", ad_log_toolchain_remove: "Paquete de compilador quitado ({d})",
    nav_apps: "Aplicaciones", nav_apps_library: "Biblioteca de aplicaciones", nav_apps_detected: "Aplicaciones detectadas",
    app_library_intro: "Qué sabe repartir Fusion y qué ofrecen los equipos de tu red.",
    app_detected_intro: "Solo lo que cada dueño deja ofrecer a su Worker. Un equipo apagado no dice nada hasta que vuelve.",
    app_col_app: "Aplicación", app_name_blender: "Blender", app_name_mpi: "MPI", app_name_compile: "Compilación de C/C++", app_name_generic: "Programa como tipo de trabajo",
    app_announced: "anunciado", app_level_checked: "comprobado", app_checked: "comprobado el {date}", app_finished_unversioned: "terminó bien el {date} (versión sin declarar)",
    app_same_version: "misma versión", app_unchecked: "sin comprobar",
    app_available: "disponible", app_paused: "en pausa", app_drained: "vaciándose", app_no_networks: "sin redes privadas",
    app_not_announced: "no lo anuncia", app_old_worker: "Fusion antiguo: no informa", app_offline: "desconectado: sin datos",
    app_versions_differ: "Versiones distintas de {apps}. No es un error: un trabajo que pida una versión concreta solo irá a los equipos que la tengan.",
    app_compile_cell: "{arch}, {slots} a la vez", app_generic: "tipo de trabajo", app_integration: "integración",
    app_omitted: "Hay {n} tipos más que no se muestran: la tabla enseña como mucho 100, con nombres de hasta 128 caracteres.",
    app_filter_node: "Equipo", app_filter_level: "Nivel", app_filter_kind: "Clase",
    card_what: "Qué hace", card_needs: "Qué necesita", card_limits: "Qué no hace", card_validated: "Estado de validación", card_open: "Ver ficha",
    card_in_network: "En tu red: {announced} lo anuncian · {checked} comprobados · {available} disponibles ahora",
    card_in_network_compile: "En tu red: {n} pueden compilar · {m} disponibles ahora",
    card_generic_in_network: "En tu red: {n} tipos de trabajo anunciados por los equipos conectados",
    card_blender_what: "Reparte los fotogramas de una animación entre Workers (fusion render).",
    card_blender_needs: "Blender en cada Worker y un tipo blender-render que use el adaptador blender. Se ejecuta en caja y sin red.",
    card_blender_limits: "Reparte por fotogramas: un fotograma nunca se divide entre equipos. La escena se revisa, con Blender, en el equipo que lanza la orden antes de enviarla.",
    card_blender_validated: "Probado en equipos reales (ASUS, X280 y T410, diciembre de 2026, Blender 4.5 LTS): un proyecto repartido entre dos equipos y un Worker cortado a mitad sin fotogramas perdidos ni repetidos. Los fotogramas de procesadores distintos se comparan con tolerancia (PSNR de al menos 60 dB), no byte a byte.",
    card_mpi_what: "Ejecuta los procesos de un programa MPI en una red privada entre Workers (fusion mpi run).",
    card_mpi_needs: "Open MPI en cada Worker, un tipo que use el adaptador mpi y un Worker que pueda usar redes privadas.",
    card_mpi_limits: "Si cae un miembro, fusion mpi run para el grupo pero no lo vuelve a lanzar (sin puntos de control, empezaría de cero). Volver a lanzarlo es de las plantillas con \"restart\".",
    card_mpi_validated: "Probado entre el ASUS y el X280 por Wi-Fi (Open MPI 4.1.6) y entre el ASUS y el T410 (18-12-2026, programa sin publicar).",
    card_compile_what: "Reparte las órdenes de compilación (cc, c++, gcc, g++, clang, clang++) con fusion build.",
    card_compile_needs: "Un Worker arrancado con --compile-units y una caja que funcione. El compilador lo empaqueta el Master y se lo manda al Worker.",
    card_compile_limits: "No compila Rust (rustc). Enlazar y las demás llamadas al compilador se hacen en el equipo que lanza la compilación. Lanzado desde el equipo más rápido, repartir no ayuda.",
    card_compile_validated: "Probado con Git y AWS-LC en el ASUS, el X280 y el T410 (diciembre de 2026): Git lanzado desde el T410 por cable tarda 58,5 s repartido frente a 138,5 s sin Fusion. Sin probar entre equipos reales: avisar al Master cuando la verificación por muestreo de una unidad difiere.",
    card_generic_what: "Nada por sí solo: cada trabajo es una ejecución del programa tal como lo configuró su dueño. Repartir es dividir uno mismo la tarea en trabajos (por ejemplo fusion job submit --range … --per …).",
    card_generic_needs: "Un tipo de trabajo en el job-types.json del Worker.",
    card_generic_limits: "Fusion no sabe dividir el programa. La caché solo vale para tipos marcados cacheable.",
    card_generic_validated: "Sin validación propia: cada tipo es un programa de su dueño. «Comprobado» en Aplicaciones detectadas dice qué equipo lo ejecutó bien.",
    e_args: "Demasiados argumentos (como mucho 64)",
  },
};

let lang = (navigator.language || "en").toLowerCase().startsWith("es") ? "es" : "en";
let last = null; // last good overview
let lastOkMs = 0; // browser time of it
let failing = false;
let route = "";
let routeArg = ""; // a machine's ID in #/nodes/<id>
let nodeChart = null; // last good /api/v1/nodes/<id>
let jobsData = null; // last good /api/v1/jobs
let jobData = null; // last good /api/v1/jobs/<id>, or { missing: id }
let settings = null; // last good /api/v1/settings
let series = null; // last good /api/v1/history
let logsData = null; // last good /api/v1/logs
let benchData = null; // last good /api/v1/benchmarks
let adminData = null; // last good /api/v1/admin
let appsData = null; // last good /api/v1/apps
let appsRow = ""; // the row asked for in #/apps/detected/<id>, until it is shown
let adminCaches = null; // last /api/v1/admin/caches
let cachesMs = 0; // when it was asked for: it lists every entry, so not on every refresh
let adminSkew = 0; // this browser's clock minus the Master's, for the code's countdown
let windowMin = Number(["15", "60", "120"].includes(localStorage.getItem("fusion-window")) ? localStorage.getItem("fusion-window") : "60");
let names = new Map(); // machine ID -> the name the page shows

// Machines with the same name get the start of their ID, so they can be told apart.
function nameMachines(data) {
  const count = new Map();
  for (const node of data.nodes) {
    if (node.alias) node.name = node.alias; // the nickname given on Manage machines
    count.set(node.name, (count.get(node.name) ?? 0) + 1);
  }
  for (const node of data.nodes) {
    node.short = node.name; // for the topology, where space is short
    node.tag = count.get(node.name) > 1 ? node.id.slice(0, 8) : null;
    if (node.tag) node.name = `${node.name} (${node.tag})`;
  }
  names = new Map(data.nodes.map((node) => [node.id, node.name]));
}

// This page's own preferences, kept in this browser only.
const pref = (key, fallback, allowed) => {
  const value = localStorage.getItem(`fusion-${key}`);
  return allowed.includes(value) ? value : fallback;
};
let prefLang = pref("lang", "auto", ["auto", "es", "en"]);
let pollMs = Number(pref("poll", "2000", ["2000", "5000", "10000", "0"]));
let hour12 = pref("clock", "24", ["24", "12"]) === "12";
let soundPref = pref("sound", "all", ["all", "alerts", "off"]);
if (prefLang !== "auto") lang = prefLang;

// ---- Sounds: square-wave beeps made in the browser, no audio files ----

let audio = null;
// Browsers only allow sound after the user touches the page.
const wakeAudio = () => {
  if (soundPref === "off") return;
  audio ??= new AudioContext();
  if (audio.state === "suspended") audio.resume();
};
addEventListener("pointerdown", wakeAudio, true);
addEventListener("keydown", wakeAudio, true);

// Each sound: [frequency Hz, length s] notes played one after another.
const SOUNDS = {
  click: { alert: false, wave: "square", gain: 0.05, notes: [[1400, 0.025]] },
  fold: { alert: false, wave: "square", gain: 0.05, notes: [[700, 0.03], [450, 0.04]] },
  unfold: { alert: false, wave: "square", gain: 0.05, notes: [[450, 0.03], [700, 0.04]] },
  ok: { alert: true, wave: "square", gain: 0.06, notes: [[660, 0.07], [880, 0.07], [1320, 0.12]] },
  bad: { alert: true, wave: "sawtooth", gain: 0.06, notes: [[220, 0.14], [165, 0.22]] },
  join: { alert: true, wave: "triangle", gain: 0.12, notes: [[523, 0.08], [784, 0.14]] },
  leave: { alert: true, wave: "triangle", gain: 0.12, notes: [[784, 0.08], [523, 0.14]] },
  down: { alert: true, wave: "square", gain: 0.06, notes: [[440, 0.12], [330, 0.12], [220, 0.25]] },
  up: { alert: true, wave: "square", gain: 0.06, notes: [[330, 0.08], [494, 0.08], [659, 0.14]] },
};

function play(name) {
  const sound = SOUNDS[name];
  if (!audio || audio.state !== "running" || soundPref === "off" || (soundPref === "alerts" && !sound.alert)) return;
  let at = audio.currentTime;
  for (const [freq, length] of sound.notes) {
    const osc = audio.createOscillator();
    const amp = audio.createGain();
    osc.type = sound.wave;
    osc.frequency.value = freq;
    amp.gain.setValueAtTime(sound.gain, at);
    amp.gain.exponentialRampToValueAtTime(0.0001, at + length); // no click at the end
    osc.connect(amp).connect(audio.destination);
    osc.start(at);
    osc.stop(at + length);
    at += length;
  }
}

// What changed since the last answer: finished jobs, machines coming and going.
let heard = null; // { jobs: id -> state, nodes: id -> state }
const ENDED_BAD = ["failed", "oom_killed", "timed_out", "rejected", "interrupted"];
function listen(data) {
  const now = { jobs: new Map(data.events.map((e) => [e.job_id, e.state])), nodes: new Map(data.nodes.map((n) => [n.id, n.state])) };
  if (heard) {
    let sound = null;
    for (const [id, state] of now.nodes) {
      const before = heard.nodes.get(id);
      if (state === "online" && before !== "online") sound = "join";
      if (state === "offline" && before === "online") sound = "leave";
    }
    // The events are the latest changes, so a state not heard before is new.
    for (const [id, state] of now.jobs) {
      if (heard.jobs.get(id) === state) continue;
      if (state === "completed") sound ??= "ok";
      if (ENDED_BAD.includes(state)) sound = "bad";
    }
    if (sound) play(sound);
  }
  heard = now;
}

const $ = (id) => document.getElementById(id);

// The opening animation: once per window, not on every reload.
if (sessionStorage.getItem("fusion-opened")) $("splash").remove();
sessionStorage.setItem("fusion-opened", "1");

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
  if (value < 1024) return `${num(value)} B`;
  if (value >= GIB) return `${num(value / GIB, 1)} GiB`;
  if (value >= 1024 ** 2) return `${num(value / 1024 ** 2, 0)} MiB`;
  return `${num(value / 1024, 0)} KiB`;
}

// ---- what a machine says, with "no data" kept apart from zero ----

const workers = (data) => data.nodes.filter((node) => node.state !== "revoked");
const threads = (node) => node.hardware?.cpu?.logical_threads ?? null;
const memTotal = (node) => node.hardware?.memory?.total_bytes ?? null;
// What Fusion itself uses there (Worker, jobs, units); null from older Workers.
const fusionCores = (node) => node.fusion?.cpu_millicores == null ? null : node.fusion.cpu_millicores / 1000;
const fusionMem = (node) => node.fusion?.memory_bytes ?? null;
// "Of that, Fusion X, your programs Y", or why it is missing.
// Under 1 GiB in MiB, so Fusion's few hundred MiB never read "0,0 GiB".
const splitAmount = (value, unit) => unit === " GiB" && value < 1 ? `${num(value * 1024, 0)} MiB`
  : unit === "" && value < 1 ? num(value, 2) : `${num(value, 1)}${unit}`;
// No machine use yet: the bar already says so, and the Worker is not to blame.
const splitText = (fusion, use, unit) => use == null ? "" : fusion == null ? t("fusion_none")
  : t("fusion_split", { f: splitAmount(Math.min(fusion, use), unit), o: splitAmount(Math.max(0, use - fusion), unit) });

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

// ---- Fusion's budget, changed from its white mark ----

let budgetEditing = false; // a mark held: the poll leaves the page alone meanwhile
// Budgets sent and not yet told back by the Worker: ID -> { cpu_millicores, memory_bytes, until }.
const sentBudgets = new Map();

// Until the Worker tells its new budget (or a while passes), show the one sent.
function keepSentBudgets(data) {
  for (const node of data.nodes) {
    const sent = sentBudgets.get(node.id);
    if (!sent) continue;
    const told = node.budget && node.budget.cpu_millicores === sent.cpu_millicores && node.budget.memory_bytes === sent.memory_bytes;
    if (told || Date.now() > sent.until) sentBudgets.delete(node.id);
    else if (node.budget) node.budget = { cpu_millicores: sent.cpu_millicores, memory_bytes: sent.memory_bytes };
  }
}

// The white mark of one machine's bar becomes a slider when its Worker allows it.
function budgetSlider(box, node, kind) {
  if (!node.budget || node.state !== "online" || box.classList.contains("is-unknown")) return box;
  const cpu = kind === "cpu";
  const capacity = cpu ? threads(node) : memTotal(node) / GIB;
  const value = cpu ? node.budget.cpu_millicores / 1000 : node.budget.memory_bytes / GIB;
  const text = (v) => cpu ? `${num(v, 1)} CPU` : `${num(v, 2)} GiB`;
  if (!node.budget_editable) {
    box.title = t("budget_locked");
    box.setAttribute("aria-description", t("budget_locked"));
    return box;
  }
  const range = el("input", "bar-range");
  Object.assign(range, { type: "range", min: cpu ? 0.1 : 0.25, max: capacity, step: cpu ? 0.1 : 0.25, value });
  range.setAttribute("aria-label", t("budget_drag", { name: node.name, v: text(value) }));
  range.setAttribute("aria-valuetext", text(value));
  const tip = el("span", "bar-value");
  let sending = false, held = false;
  // While the pointer is on the mark the page is not redrawn, so the bar
  // under it is never swapped for a new one halfway through a drag.
  range.addEventListener("pointerenter", () => { budgetEditing = true; });
  range.addEventListener("pointerleave", () => { if (!held && !sending) budgetEditing = false; });
  range.addEventListener("pointerdown", () => { held = true; budgetEditing = true; });
  // Let go without a change: no "change" comes, so the page goes on here.
  range.addEventListener("pointerup", () => setTimeout(() => {
    held = false;
    if (!sending && !range.matches(":hover")) budgetEditing = false;
  }, 0));
  range.addEventListener("input", () => {
    budgetEditing = true;
    const v = Number(range.value);
    box.classList.add("editing");
    box.style.setProperty("--budget", `${(v / capacity) * 100}%`);
    tip.textContent = `Fusion ${text(v)}`;
    range.setAttribute("aria-valuetext", text(v));
  });
  range.addEventListener("change", async () => {
    const v = Number(range.value);
    const asked = {
      cpu_millicores: cpu ? Math.round(v * 1000) : node.budget.cpu_millicores,
      memory_bytes: cpu ? node.budget.memory_bytes : Math.round(v * GIB),
    };
    sending = true;
    tip.textContent = "…";
    try {
      const answer = await fetch(`/api/v1/nodes/${encodeURIComponent(node.id)}/budget`, {
        method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(asked) });
      const reply = await answer.json().catch(() => ({}));
      if (!answer.ok) throw new Error(t(reply.error ?? "e_budget"));
      sentBudgets.set(node.id, { ...asked, until: Date.now() + 15000 });
      node.budget = { cpu_millicores: asked.cpu_millicores, memory_bytes: asked.memory_bytes };
      tip.textContent = t("budget_sent");
      play("ok");
    } catch (error) {
      tip.textContent = error.message;
      play("bad");
    }
    // The answer stays readable a moment before the next draw replaces the bar.
    setTimeout(() => { budgetEditing = false; draw(); }, 1500);
  });
  box.setAttribute("role", "group");
  box.classList.add("editable");
  box.style.setProperty("--budget", `${Math.min(100, (value / capacity) * 100)}%`);
  box.append(range, tip);
  return box;
}

// ---- drawing pieces ----

// A bar over the whole machine: the fill is its use, bright where it is Fusion's,
// a white mark Fusion's budget.
function bar(capacity, budget, use, label, kind = "cpu", fusion = null) {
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
  if (fusion != null) {
    box.classList.add("split");
    const own = el("span", "bar-fusion");
    own.style.setProperty("--use", `${Math.min(100, (Math.min(fusion, use) / capacity) * 100)}%`);
    box.append(own);
  }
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

// Lines over time, one colour per machine: solid its use, dotted Fusion's
// share, dashed Fusion's budget. A machine that sent nothing leaves a gap.
function timeChart(data, lines, top, fmt, what) {
  const every = data.every_ms, until = data.ms.at(-1), span_ = windowMin * 60000, from = until - span_;
  const shown = data.ms.map((ms, i) => ms >= from ? i : -1).filter((i) => i >= 0);
  const seen = lines.some((line) => shown.filter((i) => line.use[i] != null).length > 1);
  if (shown.length < 2) return el("p", "muted", t("chart_empty"));
  if (!seen) return el("p", "muted", t("r_none"));
  const box = el("div", "chart-box");
  const axis = el("div", "chart-y");
  axis.setAttribute("aria-hidden", "true");
  for (const part of [4, 3, 2, 1, 0]) axis.append(el("span", "", fmt((top * part) / 4)));
  const w = 300, h = 120;
  const plot = el("div", "chart-plot");
  const latest = (values) => [...shown].reverse().map((i) => values[i]).find((v) => v != null);
  const area = svg("svg", { viewBox: `0 0 ${w} ${h}`, preserveAspectRatio: "none", role: "img",
    "aria-label": t("r_chart", { what, span: span(span_), values: lines.map((line) => `${line.name} ${latest(line.use) == null ? t("no_data") : fmt(latest(line.use))}`).join(", ") }) });
  const grid = svg("g", { class: "grid" });
  for (const g of [1, 2, 3, 4]) grid.append(svg("line", { x1: 0, x2: w, y1: h - (g / 4) * h, y2: h - (g / 4) * h }));
  area.append(grid, svg("path", { class: "axis", d: `M0 0V${h}H${w}`, fill: "none" }));
  const draw = (values, cls) => {
    let points = [], before = null;
    const flush = () => {
      if (points.length > 1) area.append(svg("polyline", { class: cls, points: points.join(" ") }));
      points = [];
    };
    for (const i of shown) {
      const value = values?.[i];
      if (value == null || (before != null && data.ms[i] - data.ms[before] > 2 * every)) flush();
      if (value == null) continue;
      points.push(`${(((data.ms[i] - from) / span_) * w).toFixed(1)},${(h - (Math.min(top, value) / top) * h).toFixed(1)}`);
      before = i;
    }
    flush();
  };
  const legend = el("div", "chart-legend");
  lines.forEach((line, n) => {
    const tone = `tone-${n % 6}`;
    draw(line.budget, `r-line r-budget ${tone}`);
    draw(line.fusion, `r-line r-fusion ${tone}`);
    draw(line.use, `r-line ${tone}`);
    const item = el("span", "key-item");
    const now = latest(line.use), own = line.fusion && latest(line.fusion);
    item.append(el("span", `key ${tone}`), document.createTextNode(`${line.name} ${now == null ? t("no_data") : fmt(now)}`));
    if (own != null) item.append(el("span", "muted", ` ${t("r_fusion", { v: fmt(own) })}`));
    legend.append(item);
  });
  plot.append(area);
  const x = el("div", "chart-x");
  x.setAttribute("aria-hidden", "true");
  x.append(el("span", "", `-${span(span_)}`), el("span", "", `-${span(span_ / 2)}`), el("span", "", t("now")));
  box.append(axis, plot, legend, x);
  return box;
}

// A round top for an axis whose quarters are round too.
function roundTop(value) {
  if (!(value > 0)) return 1;
  const power = 10 ** Math.floor(Math.log10(value));
  return [1, 2, 4, 6, 8, 10].map((m) => m * power).find((top) => top >= value);
}
// Whole numbers bare, small ones with the hundredths Fusion's share needs.
const amount = (v) => Number.isInteger(v) ? num(v, 0) : v < 1 ? num(v, 2).replace(/(\d)0$/, "$1") : num(v, 1);

function drawResources(data, overview) {
  const nodes = data.nodes.map((node) => ({ ...node, info: overview.nodes.find((n) => n.id === node.id) }));
  const name = (node) => names.get(node.id) ?? node.id.slice(0, 8);
  const peak = (list) => Math.max(0, ...list.flat().filter((v) => v != null));
  const gib = (list) => list?.map((v) => v == null ? null : v / GIB);
  // CPU and memory against the biggest machine, so a full one reaches the top.
  const cpuTop = roundTop(Math.max(...nodes.map((n) => (n.info && threads(n.info)) ?? 0), peak(nodes.map((n) => n.cpu_cores))));
  $("r-cpu-chart").replaceChildren(timeChart(data,
    nodes.map((n) => ({ name: name(n), use: n.cpu_cores, fusion: n.fusion_cpu_cores, budget: n.budget_cpu_cores })),
    cpuTop, amount, t("r_cpu_title")));
  const memTop = roundTop(Math.max(...nodes.map((n) => (n.info && memTotal(n.info) / GIB) ?? 0), peak(nodes.map((n) => gib(n.memory_bytes)))));
  $("r-mem-chart").replaceChildren(timeChart(data,
    nodes.map((n) => ({ name: name(n), use: gib(n.memory_bytes), fusion: gib(n.fusion_memory_bytes), budget: gib(n.budget_memory_bytes) })),
    memTop, (v) => v < 1 && v > 0 ? `${num(v * 1024, 0)} MiB` : amount(v), t("r_mem_title")));
  $("r-temp-chart").replaceChildren(timeChart(data, nodes.map((n) => ({ name: name(n), use: n.temperature_celsius })),
    roundTop(Math.max(50, peak(nodes.map((n) => n.temperature_celsius)) * 1.1)), (v) => num(v, 0), t("r_temp_title")));
  const loadTop = roundTop(Math.max(1, peak(nodes.map((n) => n.load_1)) * 1.1));
  $("r-load-chart").replaceChildren(timeChart(data, nodes.map((n) => ({ name: name(n), use: n.load_1 })),
    loadTop, amount, t("r_load_title")));
  $("r-window").value = String(windowMin);
}

// ---- Builds and cache: where the units went since the Master started ----

function drawBuildsPage(data) {
  $("b-since").textContent = t("since", { ago: span(data.master.now_ms - data.master.started_ms) });
  const launcherName = (id) => id === "" ? t("b_master_machine", { name: data.master.name }) : names.get(id) ?? id.slice(0, 8);
  const left = data.launchers.filter((l) => l.asked > 0).sort((a, b) => b.asked - a.asked)
    .map((l) => ({ name: launcherName(l.id), n: l.asked, text: t("b_asked", { n: num(l.asked) }) }));
  const answered = (node) => node.units.ok + node.units.code_errors + node.units.failed;
  const right = workers(data).filter((node) => answered(node) > 0 || node.compile?.available)
    .map((node) => ({ name: node.name, n: answered(node), cls: "band-out",
      text: t("b_answered", { ok: num(node.units.ok + node.units.code_errors), bad: num(node.units.failed) }) }));
  if (data.cache.hits > 0) right.push({ name: t("b_cache_node"), n: data.cache.hits, cls: "band-cache", text: t("b_hits", { n: num(data.cache.hits) }) });
  const box = $("b-flow-chart");
  if (left.length === 0 && right.every((side) => side.n === 0)) {
    box.replaceChildren(el("p", "muted pad", t("b_none")));
  } else {
    const row = 72, W = 900, H = Math.max(left.length, right.length, 1) * row + 40, mx = W / 2, my = H / 2;
    const most = Math.max(1, ...left.map((l) => l.n), ...right.map((r) => r.n));
    const width = (n) => n === 0 ? 0 : 2 + (n / most) * 26;
    const chart = svg("svg", { class: "topo flow", viewBox: `0 0 ${W} ${H}`, role: "img",
      "aria-label": [...left, ...right].map((side) => `${side.name}: ${side.text}`).join(". ") });
    const bands = svg("g"), labels = svg("g");
    const place = (list, x, anchor, cls) => list.forEach((side, i) => {
      const y = (H - list.length * row) / 2 + i * row + row / 2;
      const end = anchor === "end" ? x + 8 : x - 8;
      if (side.n > 0) bands.append(svg("path", { class: `band ${side.cls ?? cls}`, "stroke-width": width(side.n).toFixed(1),
        d: `M${end} ${y}C${(end + mx) / 2} ${y} ${(end + mx) / 2} ${my} ${mx} ${my}` }));
      labels.append(svg("text", { class: "flow-name", x, y: y - 4, "text-anchor": anchor }, side.name),
        svg("text", { class: "flow-sub", x, y: y + 16, "text-anchor": anchor }, side.text));
    });
    place(left, 290, "end", "band-in");
    place(right, W - 290, "start", "band-out");
    const master = machine("i-server", "node-master", 76);
    master.setAttribute("transform", `translate(${mx} ${my})`);
    chart.append(bands, labels, master);
    box.replaceChildren(chart);
    if (!box.dataset.centred && box.clientWidth > 0) { // narrow screens: start on the Master once
      box.scrollLeft = (box.scrollWidth - box.clientWidth) / 2;
      box.dataset.centred = "1";
    }
  }
  $("b-rows").replaceChildren(...workers(data).map((node) => {
    const row = el("tr");
    const name = el("th", "", node.name);
    name.scope = "row";
    const u = node.units;
    const mean = u.ok ? `${num(u.run_millis / u.ok / 1000, 2)} s` : t("no_data");
    const best = node.calibrations?.[0];
    const calibration = best ? `${num(best.seconds, 2)} s (${best.toolchain.slice(0, 8)})` : t("no_data");
    row.append(name, ...[num(u.ok), num(u.code_errors), num(u.failed), mean, num(node.units_in_flight), calibration]
      .map((value) => el("td", "num r", value)));
    return row;
  }));
  const cache = $("b-cache-facts");
  cache.replaceChildren();
  fact(cache, "b_entries", data.cache.entries == null ? t("no_data") : num(data.cache.entries));
  fact(cache, "b_size", data.cache.bytes == null ? t("no_data") : bytes(data.cache.bytes));
  fact(cache, "b_cache_hits", num(data.cache.hits));
  if (data.cache.measured_ms != null) fact(cache, "b_measured", t("ago", { ago: span(data.master.now_ms - data.cache.measured_ms) }));
  fact(cache, "b_launchers", num(data.launchers.reduce((sum, l) => sum + l.asked, 0)));
}

// ---- Logs: the newest output of all jobs ----

function drawLogs(data) {
  const all = data.logs;
  const machineOf = (chunk) => chunk.node_id ? names.get(chunk.node_id) ?? chunk.node_name ?? chunk.node_id.slice(0, 8) : t("unchosen");
  const uniq = (f) => [...new Set(all.map(f))].sort();
  const machines = new Map(all.map((c) => [c.node_id ?? "", machineOf(c)]));
  fillFilter("f-lnode", "lnode", [...machines.keys()].sort(), (v) => machines.get(v));
  const jobs = new Map(all.map((c) => [c.job_id, `${c.job_id.slice(0, 8)} ${c.job_type ?? ""}`]));
  fillFilter("f-ljob", "ljob", uniq((c) => c.job_id), (v) => jobs.get(v));
  fillFilter("f-lstream", "lstream", uniq((c) => c.stream), (v) => t(`stream_${v}`));
  $("l-note").textContent = all.length === 0 ? "" : t("l_note", { shown: bytes(data.shown_bytes), max: bytes(data.max_bytes) });
  const shown = all.filter((c) => (!filters.lnode || (c.node_id ?? "") === filters.lnode)
    && (!filters.ljob || c.job_id === filters.ljob) && (!filters.lstream || c.stream === filters.lstream));
  const out = $("l-logs");
  if (shown.length === 0) {
    out.replaceChildren(el("span", "log-attempt", all.length ? t("l_none") : t("l_empty")));
    return;
  }
  // One block per job, even when jobs wrote at the same time; the job that
  // wrote last at the end, where "follow" looks.
  const byJob = new Map();
  for (const chunk of shown) byJob.set(chunk.job_id, [...(byJob.get(chunk.job_id) ?? []), chunk]);
  const blocks = [...byJob.values()].sort((a, b) => a.at(-1).seq - b.at(-1).seq);
  let lineOpen = false;
  out.replaceChildren(...blocks.flatMap((chunks) => chunks.flatMap((chunk, i) => {
    const parts = [];
    const newLine = () => lineOpen ? "\n" : "";
    if (i === 0) {
      const last = chunks.at(-1);
      const head = el("span", "log-attempt", `${newLine()}-- `);
      const link = el("a", "id", chunk.job_id.slice(0, 8));
      link.href = `#/jobs/${encodeURIComponent(chunk.job_id)}`;
      head.append(link, document.createTextNode(` ${chunk.job_type ?? ""}, ${machineOf(chunk)}, ${clock(last.ms)} --\n`));
      parts.push(head);
      lineOpen = false;
    }
    if (chunk.cut) { // its earlier output is on its own sheet
      parts.push(el("span", "log-attempt", `${newLine()}${t("l_cut")}\n`));
      lineOpen = false;
    }
    const text = chunk.stream === "system" ? `${newLine()}${chunk.text.replace(/\n?$/, "\n")}` : chunk.text;
    parts.push(el("span", `log-${chunk.stream}`, text));
    lineOpen = !text.endsWith("\n");
    return parts;
  })));
  if ($("l-follow").checked) out.scrollTop = out.scrollHeight;
}

// ---- Benchmarks: the same test on every machine ----

// Where the test is on one machine: waiting and why, running and on which step, or how it ended.
// The tests, in the order the Worker runs them; `low` when less is better.
const BENCH_STEPS = ["int1", "intn", "float1", "floatn", "memory", "latency", "sha256", "zstd", "disk"];
const BENCH_METRICS = [
  { key: "bn_single", field: "single_mops", digits: 0, unit: " M op/s" },
  { key: "bn_multi", field: "multi_mops", digits: 0, unit: " M op/s" },
  { key: "bn_float", field: "float_mops", digits: 0, unit: " M op/s" },
  { key: "bn_float_multi", field: "float_multi_mops", digits: 0, unit: " M op/s" },
  { key: "bn_memory", field: "memory_gbs", digits: 1, unit: " GB/s" },
  { key: "bn_latency", field: "latency_ns", digits: 0, unit: " ns", low: true },
  { key: "bn_sha256", field: "sha256_mbs", digits: 0, unit: " MB/s" },
  { key: "bn_zstd", field: "zstd_mbs", digits: 0, unit: " MB/s" },
  { key: "bn_disk", field: "disk_write_mbs", digits: 0, unit: " MB/s" },
];

function benchStatus(machine, run) {
  if (machine.state !== "online" && !run) return { text: t("bn_m_offline"), tone: "muted" };
  if (!run) return machine.has_test ? { text: t("bn_m_never"), tone: "muted" } : { text: t("bn_m_old"), tone: "no" };
  const now = last?.master.now_ms ?? Date.now();
  if (run.state === "queued") {
    const node = last?.nodes.find((n) => n.id === machine.id);
    const why = node?.state !== "online" ? t("bn_m_offline") : node.paused ? t("bn_why_paused") : node.drained ? t("bn_why_drained")
      : node.jobs_running > 0 ? t("bn_why_busy") : t("bn_why_turn");
    return { text: t("bn_m_queued", { why }), tone: "no" };
  }
  if (run.state === "dispatched") return { text: t("bn_m_sent"), tone: "", progress: 0 };
  if (run.state === "running") {
    const ran = now - (run.started_ms ?? now);
    // The Worker prints "[key] what…" before each test.
    const at = BENCH_STEPS.indexOf(/^\[(\w+)\]/.exec(run.step ?? "")?.[1]);
    const step = at < 0 ? t("bn_step_start") : `${t(`bn_s_${BENCH_STEPS[at]}`)} (${at + 1}/${BENCH_STEPS.length})`;
    return { text: t("bn_m_running", { s: dur(ran), step }), tone: "", progress: at < 0 ? 0 : (at + 0.5) / BENCH_STEPS.length };
  }
  if (run.state === "completed") {
    return { text: t("bn_m_done", { time: clock(run.finished_ms), took: dur(run.finished_ms - (run.started_ms ?? run.created_ms)) }), tone: "yes" };
  }
  return { text: t("bn_m_failed", { state: t(`ev_${run.state}`), why: run.message ?? "?" }), tone: "bad" };
}

function drawBenchmarks(data) {
  $("bn-machines").replaceChildren(...data.machines.map((machine) => {
    const run = data.runs.find((r) => r.node_id === machine.id);
    const st = benchStatus(machine, run);
    const item = el("li", "bn-machine");
    const icon = svg("svg", { class: `icon ${run && !run.finished_ms ? "c-use" : "c-muted"}`, "aria-hidden": "true" });
    icon.append(svg("use", { href: run && !run.finished_ms ? "#i-stopwatch" : "#i-laptop" }));
    item.append(icon, el("span", "bn-name", names.get(machine.id) ?? machine.name), el("span", st.tone, st.text));
    if (st.progress != null) {
      const track = el("span", "bar bn-progress");
      track.setAttribute("role", "progressbar");
      track.setAttribute("aria-valuemin", "0");
      track.setAttribute("aria-valuemax", "100");
      track.setAttribute("aria-valuenow", String(Math.round(st.progress * 100)));
      const fill = el("span", "bar-use");
      fill.style.setProperty("--use", `${st.progress * 100}%`);
      track.append(fill);
      item.append(track);
    }
    return item;
  }));
  const machineOfRun = (run) => names.get(run.node_id) ?? run.node_name ?? run.node_id.slice(0, 8);
  // The latest result of each machine, among the runs that gave one.
  const latest = new Map();
  for (const run of data.runs) if (run.result && !latest.has(run.node_id)) latest.set(run.node_id, run);
  const shown = [...latest.values()];
  const text = (m, v) => v == null ? "?" : `${num(v, m.digits)}${m.unit}`;
  $("bn-groups").replaceChildren(...(shown.length === 0 ? [el("p", "muted", t("bn_none"))] : BENCH_METRICS.map((m) => {
    const group = el("div", "bn-group");
    const value = (run) => run.result[m.field] ?? null;
    const known = shown.filter((run) => value(run) != null);
    // The best gets the whole bar: the biggest, or the smallest when less is better.
    const best = m.low ? Math.min(...known.map(value)) : Math.max(...known.map(value));
    const ranked = [...known].sort((a, b) => m.low ? value(a) - value(b) : value(b) - value(a));
    group.append(el("h3", "", t(m.key)), ...ranked.map((run) => {
      const row = el("div", "bn-row");
      const v = value(run);
      row.append(el("span", "", machineOfRun(run)), bar(1, null, m.low ? best / v : v / best, `${machineOfRun(run)}: ${t(m.key)}`),
        el("span", "num", text(m, v)));
      return row;
    }));
    // Results from before a test existed have nothing for it.
    if (known.length < shown.length) group.append(el("p", "muted", t("bn_missing", { names: shown.filter((run) => value(run) == null).map(machineOfRun).join(", ") })));
    return group;
  })));
  const notes = []; // each machine's state is in its own list above
  if (new Set(shown.map((run) => run.result.build)).size > 1) notes.push(t("bn_mixed"));
  $("bn-note").textContent = notes.join(" ");
  $("bn-run").disabled = !data.machines.some((m) => m.has_test && !m.testing);
  const head = el("tr");
  for (const [label, cls] of [[t("col_when")], [t("col_machine")], [t("col_state")], [t("bn_threads_col"), "r"],
    ...BENCH_METRICS.map((m) => [t(m.key), "r"]), [t("col_job")]]) {
    const th = el("th", cls ?? "", label);
    th.scope = "col";
    head.append(th);
  }
  $("bn-head").replaceChildren(head);
  $("bn-rows").replaceChildren(...data.runs.map((run) => {
    const row = el("tr");
    const r = run.result;
    const cell = (m) => el("td", "r num", r?.[m.field] == null ? "" : text(m, r[m.field]));
    const job = el("td");
    job.append(jobLink({ id: run.id, type: "benchmark" }));
    const state = el("td", stateTone[run.state] ?? "bad", `${t(`ev_${run.state}`)}${r?.build === "debug" ? `, ${t("bn_debug")}` : ""}`);
    if (run.message && !r) state.title = run.message;
    row.append(el("td", "num", when(run.created_ms)), el("td", "", machineOfRun(run)), state,
      el("td", "r num", r?.threads == null ? "" : num(r.threads)), ...BENCH_METRICS.map(cell), job);
    return row;
  }));
}

$("bn-run").addEventListener("click", async () => {
  $("bn-run").disabled = true;
  try {
    const answer = await fetch("/api/v1/benchmarks", { method: "POST", headers: { "Content-Type": "application/json" }, body: "{}" });
    const reply = await answer.json().catch(() => ({}));
    if (!answer.ok) throw new Error(reply.error?.startsWith("e_") ? t(reply.error) : reply.error ?? String(answer.status));
    $("bn-status").textContent = reply.started.length ? t("bn_started", { n: reply.started.length }) : t("bn_nothing");
  } catch (error) {
    $("bn-status").textContent = error.message;
  }
  poll().then(schedule);
});

// ---- Manage machines ----

let sayTimer = null;
function say(text, tone = "") {
  $("mg-status").textContent = text;
  $("mg-status").className = `mg-status ${tone}`;
  clearTimeout(sayTimer);
  sayTimer = setTimeout(() => { $("mg-status").textContent = ""; }, 15000);
}

function iconButton(icon, label, cls = "") {
  const button = el("button", `btn mg-btn ${cls}`);
  button.type = "button";
  const mark = svg("svg", { class: "icon", "aria-hidden": "true" });
  mark.append(svg("use", { href: `#${icon}` }));
  button.append(mark, el("span", "", label));
  return button;
}

async function act(action, body = {}) {
  const answer = await fetch(`/api/v1/admin/${action}`, { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(body) });
  const reply = await answer.json().catch(() => ({}));
  if (!answer.ok) throw new Error(reply.error?.startsWith("e_") ? t(reply.error) : reply.error ?? String(answer.status));
  return reply;
}

// An action from a button: the button waits, the status line says how it went.
async function run(button, action, body, done = () => t("ad_done")) {
  if (button) button.disabled = true;
  try {
    say(done(await act(action, body)), "yes");
    play("ok");
  } catch (error) {
    say(error.message, "bad");
    play("bad");
  }
  await poll();
  schedule();
}

// A question before an action, in a modal dialog. `typed`: a name to type
// before the button works. Resolves to the fields' values, or null.
function ask({ title, text, ok, danger = false, typed = null, backup = false, fields = [], extra = [] }) {
  return new Promise((resolve) => {
    const dialog = $("mg-dialog");
    const parts = [...(text ? [el("p", "", text)] : []), ...extra];
    const inputs = {};
    const field = (key, label, value = "", max = 0) => {
      const wrap = el("div", "mg-d-field");
      const name = el("label", "", label);
      const input = el("input");
      input.id = name.htmlFor = `mg-d-${key}`;
      Object.assign(input, { type: "text", value, autocomplete: "off", spellcheck: false });
      if (max) input.maxLength = max;
      wrap.append(name, input);
      parts.push(wrap);
      inputs[key] = input;
    };
    for (const f of fields) field(f.key, f.label, f.value, f.max);
    if (typed != null) field("confirm", t("ad_name_label", { name: typed }));
    let copy = null;
    if (backup) {
      const wrap = el("div", "field mg-check");
      copy = el("input");
      Object.assign(copy, { type: "checkbox", id: "mg-d-backup", checked: true });
      const name = el("label", "", t("ad_backup_first"));
      name.htmlFor = copy.id;
      wrap.append(copy, name);
      parts.push(wrap);
    }
    $("mg-d-title").textContent = title;
    $("mg-d-body").replaceChildren(...parts);
    const okButton = $("mg-d-ok");
    okButton.textContent = ok ?? "";
    okButton.hidden = ok == null; // only information: Cancel closes it
    okButton.classList.toggle("danger", danger);
    const check = () => { okButton.disabled = typed != null && inputs.confirm.value.trim() !== typed; };
    check();
    inputs.confirm?.addEventListener("input", check);
    let answered = false;
    const finish = (value) => {
      if (answered) return;
      answered = true;
      if (dialog.open) dialog.close();
      resolve(value);
    };
    okButton.onclick = () => finish({ ...Object.fromEntries(Object.entries(inputs).map(([key, input]) => [key, input.value])), backup: copy?.checked ?? false });
    $("mg-d-cancel").onclick = () => finish(null);
    dialog.onclose = () => finish(null); // Esc
    dialog.onkeydown = (event) => {
      if (event.key === "Enter" && event.target.matches("input[type=text]") && !okButton.disabled) okButton.click();
    };
    dialog.showModal();
    $("mg-d-cancel").textContent = t(ok == null ? "ad_close" : "ad_cancel");
    (Object.values(inputs)[0] ?? $("mg-d-cancel")).focus();
  });
}

async function copyText(button, text, target) {
  try {
    await navigator.clipboard.writeText(text);
    button.querySelector("span").textContent = t("ad_copied");
  } catch {
    const range = document.createRange();
    range.selectNodeContents(target);
    getSelection().removeAllRanges();
    getSelection().addRange(range);
    say(t("ad_copy_failed"), "no");
  }
}

function command(text) {
  const line = el("div", "mg-cmd");
  const code = el("code", "", text);
  const pre = el("pre");
  pre.append(code);
  const button = iconButton("i-copy", t("ad_copy"));
  button.dataset.focus = `copy:${text}`;
  button.addEventListener("click", () => copyText(button, text, code));
  line.append(pre, button);
  return line;
}

const mmss = (ms) => `${Math.floor(ms / 60000)}:${String(Math.floor(ms / 1000) % 60).padStart(2, "0")}`;

function adminTick() {
  const code = adminData?.codes[0];
  if (route !== "admin" || code?.state !== "active" || !$("mg-left")) return;
  const left = code.expires_ms - (Date.now() - adminSkew);
  $("mg-left").textContent = t("ad_live_left", { left: mmss(Math.max(0, left)), n: code.attempts_left })
    + (code.approval ? `; ${t("ad_live_approval")}` : "");
  if (left < -1500 && !failing) poll().then(schedule); // the Master says it expired
}

function drawCode(data) {
  const code = data.codes[0];
  const box = $("mg-live");
  const key = `${code?.id}:${code?.state}:${lang}:${data.master.addresses.join()}`;
  $("mg-new").querySelector("span").textContent = t(code?.state === "active" ? "ad_new_again" : "ad_new");
  if (box.dataset.key === key) return; // keeps "Copied" and the selection
  box.dataset.key = key;
  if (code?.state !== "active") {
    box.replaceChildren(...(code?.state === "used" ? [el("p", "yes", t("ad_last_used", { name: code.node_name ?? "?" }))] : []),
      el("p", "muted", t("ad_no_code")));
    return;
  }
  const big = el("div", "mg-code-row");
  const shown = el("p", "mg-big num", code.code);
  const copy = iconButton("i-copy", t("ad_copy"));
  copy.dataset.focus = "copy:code";
  copy.addEventListener("click", () => copyText(copy, code.code, shown));
  big.append(shown, copy);
  const left = el("p", "mg-left");
  left.id = "mg-left";
  left.setAttribute("aria-live", "off");
  const cancel = iconButton("i-cross", t("ad_cancel_code"));
  cancel.addEventListener("click", () => run(cancel, "code-cancel", {}, () => t("ad_log_code_cancel")));
  const port = data.master.code_port ? ` --code-port ${data.master.code_port}` : "";
  const parts = [big, left, el("p", "facts-label", t("ad_run_on"))];
  if (data.master.mdns) parts.push(el("p", "muted", t("ad_run_mdns")), command(`fusion worker join --code ${code.code}${port}`));
  if (data.master.addresses.length) parts.push(el("p", "muted", t("ad_run_ip")),
    ...data.master.addresses.map((ip) => command(`fusion worker join ${ip} --code ${code.code}${port}`)));
  parts.push(cancel);
  box.replaceChildren(...parts);
  adminTick();
}

function nodeState(node) {
  const parts = [node.state === "online" ? t("ad_s_online") : t("ad_s_offline", { ago: span(adminData.now_ms - node.last_seen_ms) })];
  if (node.paused) parts.push(t("ad_s_paused"));
  if (node.drained) parts.push(t("ad_s_drained"));
  if (node.jobs_running) parts.push(t("ad_s_running", { n: num(node.jobs_running) }));
  const cell = el("td", node.state !== "online" ? "bad" : node.drained || node.paused ? "no" : "yes", parts.join(", "));
  return cell;
}

function nodeDiag(node) {
  const d = node.diag;
  const items = !d ? [[t("ad_d_offline"), "muted"]] : !d.jobs ? [[t("ad_d_old"), "muted"]] : [
    d.compile ? [t("ad_d_compile", { n: num(d.slots) }), "yes"] : [t("ad_d_no_compile", { why: d.compile_reason || "?" }), "no"],
    d.freeze ? [t("ad_d_freeze"), "yes"] : [t("ad_d_no_freeze"), "no"],
    d.master_budget ? [t("ad_d_budget"), "yes"] : [t("ad_d_no_budget"), "muted"],
    d.test ? [t("ad_d_test"), "yes"] : [t("ad_d_no_test"), "no"],
  ];
  if (node.may_build) items.push([t("ad_d_build"), "yes"]);
  const list = el("ul", "mg-diag");
  list.append(...items.map(([text, tone]) => el("li", tone, text)));
  const cell = el("td");
  cell.append(list);
  return cell;
}

function nodeActions(node) {
  const id = node.id;
  const name = node.alias || node.name;
  const drain = iconButton(node.drained ? "i-play" : "i-tap", t(node.drained ? "ad_undrain" : "ad_drain"));
  drain.addEventListener("click", () => run(drain, "drain", { node: id, on: !node.drained },
    (reply) => node.drained ? t("ad_log_undrain", { name }) : reply.running ? t("ad_done_drain", { name, n: num(reply.running) }) : t("ad_log_drain", { name })));
  const build = iconButton("i-hammer", t(node.may_build ? "ad_build_deny" : "ad_build_allow"));
  build.addEventListener("click", () => run(build, "build", { node: id, on: !node.may_build },
    () => t(node.may_build ? "ad_log_build_deny" : "ad_log_build_allow", { name })));
  const test = iconButton("i-stopwatch", t("ad_test"));
  test.disabled = !node.diag?.test;
  test.addEventListener("click", () => run(test, "benchmark", { node: id }, () => t("ad_done_test")));
  const note = iconButton("i-tag", t("ad_note"));
  note.addEventListener("click", async () => {
    const asked = await ask({ title: t("ad_note_title", { name }), ok: t("ad_save"), fields: [
      { key: "alias", label: t("ad_alias"), value: node.alias ?? "", max: 64 },
      { key: "note", label: t("ad_note_field"), value: node.note, max: 500 }] });
    if (asked) run(null, "note", { node: id, alias: asked.alias, note: asked.note }, () => t("ad_done_note", { name: asked.alias.trim() || node.name }));
  });
  const revoke = iconButton("i-ban", t("ad_revoke"), "danger");
  revoke.addEventListener("click", async () => {
    const asked = await ask({ title: t("ad_revoke_title", { name }), text: t("ad_revoke_text"), ok: t("ad_revoke"), danger: true, typed: node.name, backup: true });
    if (asked) run(null, "revoke", { node: id, confirm: asked.confirm, backup: asked.backup },
      (reply) => `${t("ad_log_revoke", { name, d: num(reply.cancelled ?? 0) })}.${reply.backup ? ` ${t("ad_backup_made", { file: reply.backup })}` : ""}`);
  });
  const buttons = [drain, build, test, note, revoke];
  for (const [i, button] of buttons.entries()) button.dataset.focus = `${i}:${id}`;
  const box = el("div", "mg-acts");
  box.append(...buttons);
  const cell = el("td");
  cell.append(box);
  return cell;
}

const LOG_ICONS = { code: "i-key", "code-cancel": "i-cross", approve: "i-check", reject: "i-cross", drain: "i-tap", undrain: "i-play",
  "drain-all": "i-tap", "undrain-all": "i-play", "build-allow": "i-hammer", "build-deny": "i-hammer", revoke: "i-ban", forget: "i-trash",
  note: "i-tag", backup: "i-floppy", benchmark: "i-stopwatch", "job-submit": "i-send", "job-cancel": "i-cross", "job-retry": "i-refresh",
  "cache-clear": "i-archive", "toolchain-pack": "i-cube", "toolchain-remove": "i-trash" };
// The tab each logged action belongs to, for the log's filter.
const logTab = (action) => action.startsWith("job-") ? "jobs" : /^(cache|toolchain)-/.test(action) ? "build" : action === "backup" ? "backups"
  : /^(code|approve|reject)/.test(action) ? "pair" : "machines";
const ADMIN_TABS = ["machines", "pair", "jobs", "build", "backups", "log"];
const adminTab = () => ADMIN_TABS.includes(routeArg) ? routeArg : "machines";

// Fills a <select> with [value, label] pairs, keeping what was chosen.
function fillSelect(id, options) {
  const select = $(id);
  const chosen = select.value;
  const key = JSON.stringify(options);
  if (select.dataset.key !== key) {
    select.dataset.key = key;
    select.replaceChildren(...options.map(([value, label]) => {
      const option = el("option", "", label);
      option.value = value;
      return option;
    }));
  }
  if (options.some(([value]) => value === chosen)) select.value = chosen;
}

function drawTabs(data) {
  const tab = adminTab();
  for (const link of document.querySelectorAll("[data-tab-link]")) {
    if (link.dataset.tabLink === tab) link.setAttribute("aria-current", "page");
    else link.removeAttribute("aria-current");
  }
  for (const win of document.querySelectorAll(".view-admin [data-tab]")) win.hidden = win.dataset.tab !== tab;
  const count = (id, n) => { $(id).textContent = n ? ` ${num(n)}` : ""; };
  count("mg-count-pair", data.pending.length);
  count("mg-count-jobs", data.jobs.filter((job) => ["queued", "dispatched", "running"].includes(job.state)).length);
}

function drawJobForm(data) {
  const types = data.job_types;
  fillSelect("mg-j-type", types.map((type) => [type.name, type.name]));
  const type = types.find((ty) => ty.name === $("mg-j-type").value);
  const runs = (type?.nodes ?? []).map((id) => [id, names.get(id) ?? id.slice(0, 8)]);
  fillSelect("mg-j-node", [["", t("ad_j_auto")], ...runs]);
  if (!$("mg-j-causes").childElementCount) {
    $("mg-j-causes").append(...data.retry_causes.map((cause) => {
      const wrap = el("label", "mg-cause");
      const box = el("input");
      Object.assign(box, { type: "checkbox", value: cause, checked: cause === "disconnect" });
      wrap.append(box, document.createTextNode(` ${t(`rc_${cause}`)}`));
      return wrap;
    }));
  }
  const hints = !type ? [t("ad_j_no_types")] : [
    type.max_timeout_secs ? t("ad_j_max", { t: num(type.max_timeout_secs) }) : t("ad_j_nolimit"),
    t("ad_j_runs_on", { names: runs.map(([, name]) => name).join(", ") }),
    ...(type.not_idempotent ? [t("ad_j_unsafe")] : [])];
  $("mg-j-hint").textContent = hints.join(" ");
  $("mg-j-timeout").max = type?.max_timeout_secs || "";
  $("mg-j-send").disabled = !type;
}

function drawMgJobs(data) {
  $("mg-jobs").replaceChildren(...(data.jobs.length === 0 ? [(() => { const row = el("tr"); row.append(el("td", "muted", t("ad_none"))); return row; })()] : data.jobs.map((job) => {
    const row = el("tr");
    const what = el("td");
    what.append(jobLink(job));
    const machine = job.node_id === "" ? t("ad_j_master_picks") : names.get(job.node_id) ?? job.node_name ?? job.node_id.slice(0, 8);
    const state = el("td", stateTone[job.state] ?? "bad", stateName(job));
    if (job.message) state.title = job.message;
    const acts = el("div", "mg-acts");
    const short = job.id.slice(0, 8);
    if (["queued", "dispatched", "running"].includes(job.state)) {
      const cancel = iconButton("i-cross", t("ad_j_cancel"), "danger");
      cancel.dataset.focus = `cancel:${job.id}`;
      cancel.addEventListener("click", () => run(cancel, "job-cancel", { job: job.id },
        () => t(job.state === "queued" ? "ad_j_cancelled" : "ad_j_stopping", { id: short })));
      acts.append(cancel);
    } else if (job.state !== "completed") {
      const again = iconButton("i-refresh", t("ad_j_retry"));
      again.dataset.focus = `retry:${job.id}`;
      again.addEventListener("click", () => run(again, "job-retry", { job: job.id }, () => t("ad_j_requeued", { id: short })));
      acts.append(again);
    }
    const cell = el("td");
    cell.append(acts);
    row.append(el("td", "num", when(job.created_ms)), what, el("td", "", machine), state, cell);
    return row;
  })));
}

function drawCaches() {
  const box = $("mg-caches");
  if (!adminCaches) return box.replaceChildren(el("p", "muted", t("ad_c_counting")));
  const part = (which, key, cache, extra) => {
    const wrap = el("div", "mg-cache");
    const facts = el("dl", "facts");
    fact(facts, "ad_c_path", cache.path);
    fact(facts, "ad_c_holds", cache.entries == null ? t("no_data") : t("ad_c_entries", { n: num(cache.entries), size: bytes(cache.bytes) }), "num");
    if (extra) fact(facts, "ad_c_served", extra);
    const clear = iconButton("i-trash", t("ad_c_clear"), "danger");
    clear.disabled = !cache.entries;
    clear.dataset.focus = `clear:${which}`;
    clear.addEventListener("click", async () => {
      if (await ask({ title: t("ad_c_clear_title", { what: t(key).toLowerCase() }), text: t("ad_c_clear_text"), ok: t("ad_c_clear"), danger: true })) {
        cachesMs = 0;
        run(clear, "cache-clear", { which }, () => t("ad_c_cleared", { what: t(key) }));
      }
    });
    wrap.append(el("h3", "bn-sub", t(key)), facts, clear);
    return wrap;
  };
  box.replaceChildren(part("shared", "ad_c_shared", adminCaches.shared, t("ad_c_hits", { n: num(adminCaches.shared.hits) })),
    ...(adminCaches.local ? [part("local", "ad_c_local", adminCaches.local)] : []));
}

function drawToolchains(data) {
  $("mg-toolchains").replaceChildren(...(data.toolchains.length === 0 ? [(() => { const row = el("tr"); row.append(el("td", "muted", t("ad_tc_none"))); return row; })()] : data.toolchains.map((tc) => {
    const row = el("tr");
    const remove = iconButton("i-trash", t("ad_tc_remove"), "danger");
    remove.dataset.focus = `tc:${tc.id}`;
    const label = `GCC ${tc.version} ${tc.arch}`;
    remove.addEventListener("click", async () => {
      if (await ask({ title: t("ad_tc_remove_title", { name: label }), text: t("ad_tc_remove_text"), ok: t("ad_tc_remove"), danger: true })) {
        run(remove, "toolchain-remove", { id: tc.id }, () => t("ad_tc_removed"));
      }
    });
    const cell = el("td");
    cell.append(remove);
    const id = el("td");
    id.append(el("span", "id", tc.id.slice(0, 12)));
    row.append(id, el("td", "", `${label} (${tc.driver})`), el("td", "r num", bytes(tc.bytes)), cell);
    return row;
  })));
  const builders = data.nodes.filter((node) => node.may_build);
  $("mg-builders").replaceChildren(...(builders.length === 0 ? [el("li", "muted", t("ad_builders_none"))] : builders.map((node) => {
    const item = el("li", "mg-item");
    const deny = iconButton("i-hammer", t("ad_build_deny"));
    deny.dataset.focus = `deny:${node.id}`;
    deny.addEventListener("click", () => run(deny, "build", { node: node.id, on: false }, () => t("ad_log_build_deny", { name: node.alias || node.name })));
    item.append(el("span", "mg-name", node.alias || node.name), deny);
    return item;
  })));
}

function drawBackups(data) {
  $("mg-b-about").textContent = t("ad_b_about", { dir: data.backups_dir });
  $("mg-backups").replaceChildren(...(data.backups.length === 0 ? [(() => { const row = el("tr"); row.append(el("td", "muted", t("ad_b_none"))); return row; })()] : data.backups.map((copy) => {
    const row = el("tr");
    const restore = iconButton("i-history", t("ad_b_restore"));
    restore.dataset.focus = `restore:${copy.name}`;
    restore.addEventListener("click", () => ask({ title: t("ad_b_restore_title", { name: copy.name }), text: t("ad_b_restore_text"),
      extra: [el("p", "", t("ad_b_step1")), el("p", "", t("ad_b_step2")),
        command(`fusion master restore ${data.backups_dir}/${copy.name} --data-dir ${data.data_dir}`), el("p", "", t("ad_b_step3"))] }));
    const cell = el("td");
    cell.append(restore);
    row.append(el("td", "num", when(copy.ms)), el("td", "", copy.name), el("td", "r num", bytes(copy.bytes)), cell);
    return row;
  })));
}

function drawAdmin(data) {
  const focused = document.activeElement?.dataset?.focus; // given back after the redraw
  drawTabs(data);
  drawJobForm(data);
  drawMgJobs(data);
  drawCaches();
  drawToolchains(data);
  drawBackups(data);
  drawCode(data);

  $("mg-pending").replaceChildren(...(data.pending.length === 0 ? [el("li", "muted", t("ad_pending_none"))] : data.pending.map((p) => {
    const item = el("li", "mg-item");
    const who = el("span");
    who.append(el("span", "mg-name", p.name), el("span", "id", ` ${p.id}`));
    const approve = iconButton("i-check", t("ad_approve"), "good");
    approve.addEventListener("click", () => run(approve, "approve", { node: p.id }, () => t("ad_done_approve", { name: p.name })));
    const reject = iconButton("i-cross", t("ad_reject"));
    reject.addEventListener("click", async () => {
      if (await ask({ title: t("ad_reject_title", { name: p.name }), text: t("ad_reject_text"), ok: t("ad_reject"), danger: true })) run(null, "reject", { node: p.id }, () => t("ad_log_reject", { name: p.name }));
    });
    approve.dataset.focus = `approve:${p.id}`;
    reject.dataset.focus = `reject:${p.id}`;
    const box = el("div", "mg-acts");
    box.append(approve, reject);
    item.append(who, box);
    return item;
  })));

  $("mg-nodes").replaceChildren(...(data.nodes.length === 0 ? [(() => { const row = el("tr"); row.append(el("td", "muted", t("ad_none"))); return row; })()] : data.nodes.map((node) => {
    const row = el("tr");
    const who = el("th");
    who.scope = "row";
    who.append(el("span", "mg-name", node.alias || node.name), el("span", "id", `${node.alias ? node.name + " " : ""}${node.id.slice(0, 8)}`));
    if (node.note) who.append(el("span", "mg-note muted", node.note));
    const version = el("td", "num");
    const other = node.version && node.version !== data.master.version;
    version.append(el("span", other ? "no" : "", node.version ?? "?"),
      el("span", "mg-sub muted", !node.version ? t("ad_v_unknown") : other ? t("ad_v_other", { v: data.master.version }) : t("ad_v_same")));
    row.append(who, nodeState(node), version, nodeDiag(node), nodeActions(node));
    return row;
  })));
  $("mg-drain-all").disabled = !data.nodes.some((node) => !node.drained);
  $("mg-undrain-all").disabled = !data.nodes.some((node) => node.drained);

  $("mg-revoked").replaceChildren(...(data.revoked.length === 0 ? [el("li", "muted", t("ad_none"))] : data.revoked.map((r) => {
    const item = el("li", "mg-item");
    const who = el("span");
    who.append(el("span", "mg-name", r.name), el("span", "id", ` ${r.id.slice(0, 8)}`), el("span", "mg-sub muted", when(r.ms)));
    const forget = iconButton("i-trash", t("ad_forget"), "danger");
    forget.dataset.focus = `forget:${r.id}`;
    forget.addEventListener("click", async () => {
      const asked = await ask({ title: t("ad_forget_title", { name: r.name }), text: t("ad_forget_text"), ok: t("ad_forget"), danger: true, typed: r.name, backup: true });
      if (asked) run(null, "forget", { node: r.id, confirm: asked.confirm, backup: asked.backup },
        (reply) => `${t("ad_log_forget", { name: r.name })}.${reply.backup ? ` ${t("ad_backup_made", { file: reply.backup })}` : ""}`);
    });
    item.append(who, r.forgotten ? el("span", "muted", t("ad_forgotten")) : forget);
    return item;
  })));

  $("mg-codes").replaceChildren(...(data.codes.length === 0 ? [(() => { const row = el("tr"); row.append(el("td", "muted", t("ad_none"))); return row; })()] : data.codes.map((code) => {
    const row = el("tr");
    const tone = { active: "yes", used: "yes", cancelled: "muted", replaced: "muted" }[code.state] ?? "no";
    row.append(el("td", "num", when(code.created_ms)), el("td", "num", clock(code.expires_ms)),
      el("td", tone, t(`ad_c_${code.state}`, { name: code.node_name ?? "?" }) + (code.approval ? t("ad_c_approval") : "")));
    return row;
  })));

  fillSelect("mg-lf-action", [["", t("ad_lf_all")], ...ADMIN_TABS.slice(0, 5).map((tab) => [tab, t(`ad_tab_${tab}`)])]);
  const logNodes = [...new Map(data.log.filter((e) => e.node_id).map((e) => [e.node_id, e.node_name ?? e.node_id.slice(0, 8)]))];
  fillSelect("mg-lf-node", [["", t("ad_lf_any")], ...logNodes]);
  const shownLog = data.log.filter((entry) => (!$("mg-lf-action").value || logTab(entry.action) === $("mg-lf-action").value)
    && (!$("mg-lf-node").value || entry.node_id === $("mg-lf-node").value));
  $("mg-log").replaceChildren(...(shownLog.length === 0 ? [el("li", "muted", t("ad_none"))] : shownLog.map((entry) => {
    const item = el("li", "mg-log-item");
    const mark = svg("svg", { class: `icon ${["revoke", "forget", "reject"].includes(entry.action) ? "c-bad" : "c-use"}`, "aria-hidden": "true" });
    mark.append(svg("use", { href: `#${LOG_ICONS[entry.action] ?? "i-info"}` }));
    const time = el("time", "num", when(entry.ms));
    time.dateTime = new Date(entry.ms).toISOString();
    item.append(time, mark, el("p", "", t(`ad_log_${entry.action.replaceAll("-", "_")}`, { name: entry.node_name ?? "?", d: entry.detail })));
    return item;
  })));

  if (focused) document.querySelector(`[data-focus="${CSS.escape(focused)}"]`)?.focus();
}

$("mg-new").addEventListener("click", () => {
  const ttl = Number($("mg-ttl").value);
  run($("mg-new"), "code", { ttl_secs: ttl, approval: $("mg-approval").checked }, () => t("ad_done_code", { min: num(ttl / 60) }));
});
$("mg-j-type").addEventListener("change", () => adminData && drawJobForm(adminData));
$("mg-lf-action").addEventListener("change", () => adminData && drawAdmin(adminData));
$("mg-lf-node").addEventListener("change", () => adminData && drawAdmin(adminData));
$("mg-j-send").addEventListener("click", () => {
  const number = (id, scale = 1) => {
    const raw = $(id).value.trim();
    // A number field with letters reads as empty: say so instead of ignoring it.
    if ($(id).validity.badInput) throw new Error(t("ad_j_bad", { what: $(id).labels[0].textContent }));
    if (raw === "") return 0;
    const value = Number(raw);
    if (!Number.isFinite(value) || value < 0) throw new Error(t("ad_j_bad", { what: $(id).labels[0].textContent }));
    return Math.round(value * scale);
  };
  let body;
  try {
    const args = $("mg-j-args").value;
    body = {
      type: $("mg-j-type").value, node: $("mg-j-node").value,
      args: args === "" ? [] : args.replace(/\n$/, "").split("\n"),
      timeout_secs: number("mg-j-timeout"), priority: Number($("mg-j-prio").value), retries: number("mg-j-retries"),
      retry_on: [...document.querySelectorAll("#mg-j-causes input:checked")].map((box) => box.value),
      cpu_millicores: number("mg-j-cpus", 1000), memory_mib: number("mg-j-mem"),
      min_cpus: number("mg-j-mincpus"), min_memory_mib: number("mg-j-minmem"),
    };
  } catch (error) {
    say(error.message, "bad");
    return;
  }
  run($("mg-j-send"), "job-submit", body, (reply) => t("ad_j_done", { id: reply.job.slice(0, 8) }));
});
$("mg-tc-pack").addEventListener("click", () => {
  say(t("ad_tc_packing"));
  run($("mg-tc-pack"), "toolchain-pack", { compiler: $("mg-tc-compiler").value }, (reply) => t("ad_tc_packed", { detail: reply.detail }));
});
$("mg-discover-run").addEventListener("click", async () => {
  const button = $("mg-discover-run");
  button.disabled = true;
  $("mg-discover").replaceChildren(el("li", "muted", t("ad_discover_looking")));
  try {
    const reply = await act("discover");
    $("mg-discover").replaceChildren(...(reply.masters.length === 0 ? [el("li", "no", t("ad_discover_none"))] : reply.masters.map((m) => {
      const item = el("li", "mg-item");
      const who = el("span");
      who.append(el("span", "mg-name", `${m.instance}${m.this ? ` (${t("ad_discover_this")})` : ""}`),
        el("span", "mg-sub muted", m.addresses.join(", ")),
        el("span", "mg-sub muted", t("ad_discover_ports", { n: m.node_port, c: m.code_port ?? "?", ca: m.ca_prefix })));
      item.append(who);
      return item;
    })));
    say(t("ad_discover_found", { n: reply.masters.length }), reply.masters.length ? "yes" : "no");
  } catch (error) {
    $("mg-discover").replaceChildren();
    say(error.message, "bad");
  }
  button.disabled = false;
});
$("mg-backup").addEventListener("click", () => run($("mg-backup"), "backup", {}, (reply) => t("ad_backup_made", { file: reply.backup })));
$("mg-undrain-all").addEventListener("click", () => run($("mg-undrain-all"), "drain-all", { on: false }, (reply) => t("ad_done_all", { n: num(reply.changed) })));
$("mg-drain-all").addEventListener("click", async () => {
  if (await ask({ title: t("ad_drain_all_title"), text: t("ad_drain_all_text"), ok: t("ad_drain_all") })) {
    run($("mg-drain-all"), "drain-all", { on: true }, (reply) => t("ad_done_all", { n: num(reply.changed) }));
  }
});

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
  // The whole machines' use against their size; Fusion's share is told apart.
  figure("cpu-figure", cores, coreCapacity || null, 1);
  // Fusion's share only when every machine counted in the use tells it.
  const coreFusion = withCpu.length && withCpu.every((node) => fusionCores(node) != null) ? sum(withCpu, fusionCores) : null;
  $("cpu-bar").replaceChildren(bar(coreCapacity, coreBudget, cores, "CPU", "cpu", coreFusion));
  $("cpu-split").textContent = splitText(coreFusion, cores, "");
  $("cpu-budget").textContent = coreBudget == null ? t("budget_none") : t("budget_upto", { v: num(coreBudget, 1) });

  const withMem = online.filter((node) => memUsed(node) != null && memTotal(node));
  const used = withMem.length ? sum(withMem, memUsed) / GIB : null;
  const memBudget = withBudget.length ? sum(withBudget, (node) => node.budget.memory_bytes) / GIB : null;
  const memCapacity = sum(online.filter(memTotal), memTotal) / GIB;
  figure("memory-figure", used, memCapacity || null, 1);
  const memFusion = withMem.length && withMem.every((node) => fusionMem(node) != null) ? sum(withMem, fusionMem) / GIB : null;
  $("memory-bar").replaceChildren(bar(memCapacity, memBudget, used, t("tile_memory"), "mem", memFusion));
  $("memory-split").textContent = splitText(memFusion, used, " GiB");
  $("memory-budget").textContent = memBudget == null ? t("budget_none") : t("budget_upto", { v: `${num(memBudget, 1)} GiB` });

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

// Where the user dragged each machine (ID -> [x, y] in the map's own units), kept between visits.
const TOPO_W = 680, TOPO_H = 400;
let topoPos = (() => {
  try {
    const saved = JSON.parse(localStorage.getItem("fusion-topo") ?? "{}");
    return saved && typeof saved === "object" ? saved : {};
  } catch { return {}; }
})();
let topoSort = pref("topo-sort", "paired", ["paired", "name", "state"]);
let topoDrag = null; // a drag going on: the poll leaves the map alone meanwhile
let tipId = null; // the machine whose details are showing
const saveTopo = () => localStorage.setItem("fusion-topo", JSON.stringify(topoPos));
const clampX = (x) => Math.min(TOPO_W - 40, Math.max(40, x));
const clampY = (y) => Math.min(TOPO_H - 60, Math.max(50, y));

function sortedForMap(all) {
  const rank = { ok: 0, warn: 1, bad: 2 };
  if (topoSort === "name") return [...all].sort((a, b) => a.name.localeCompare(b.name, lang) || a.id.localeCompare(b.id));
  if (topoSort === "state") return [...all].sort((a, b) => rank[status(a).cls] - rank[status(b).cls] || a.name.localeCompare(b.name, lang));
  return all;
}

// The details shown when the pointer rests on a machine, or it has the keyboard focus.
function tipLines(node) {
  if (node.id === "master") return [last.master.name, "Master"];
  const cpu = cpuUsed(node), mem = memUsed(node);
  const lines = [node.name, `${t("f_state")}: ${stateText(node).text}`,
    `${t("f_seen")}: ${seenText(node)}`,
    `${t("tip_cpu")}: ${cpu ? `${num(cpu.pct)} % (${num(cpu.cores, 1)} / ${num(threads(node))})` : t("no_data")}`,
    `${t("tip_mem")}: ${mem == null || !memTotal(node) ? t("no_data") : `${bytes(mem)} / ${bytes(memTotal(node))}`}`];
  if (node.fresh && (fusionCores(node) != null || fusionMem(node) != null)) {
    lines.push(`${t("tip_fusion")}: ${fusionCores(node) == null ? "?" : num(fusionCores(node), 2)} CPU, ${fusionMem(node) == null ? "?" : bytes(fusionMem(node))}`);
  }
  lines.push(`${t("f_temp")}: ${tempText(node)}`, `${t("tip_work")}: ${t("busy", { units: node.units_in_flight, jobs: node.jobs_running })}`,
    `${t("f_compile")}: ${compileText(node)}`, t("tip_open"));
  return lines;
}

function showTip(id, g) {
  const tip = $("topo-tip");
  const node = id === "master" ? { id } : workers(last).find((n) => n.id === id);
  if (!node || !g) return hideTip();
  tipId = id;
  tip.replaceChildren(...tipLines(node).map((line, i) => el("p", i === 0 ? "tip-head" : "", line)));
  tip.hidden = false;
  const area = $("b-map").getBoundingClientRect(), at = g.getBoundingClientRect();
  // Beside the machine, on the side with more room.
  const right = at.left - area.left < area.width / 2;
  tip.style.left = `${Math.round(right ? at.right - area.left + 8 : at.left - area.left - tip.offsetWidth - 8)}px`;
  tip.style.top = `${Math.round(Math.max(0, at.top - area.top))}px`;
}

function hideTip() {
  tipId = null;
  $("topo-tip").hidden = true;
}

// Move a machine and the line that joins it to the Master.
function placeNode(box, id, x, y) {
  const g = box.querySelector(`g[data-id="${CSS.escape(id)}"]`);
  g.setAttribute("transform", `translate(${x.toFixed(1)} ${y.toFixed(1)})`);
  const ends = id === "master" ? ["x1", "y1"] : ["x2", "y2"];
  const lines = id === "master" ? box.querySelectorAll(".link") : box.querySelectorAll(`.link[data-id="${CSS.escape(id)}"]`);
  for (const line of lines) { line.setAttribute(ends[0], x.toFixed(1)); line.setAttribute(ends[1], y.toFixed(1)); }
}

function interactive(box, g, id, href, label) {
  g.setAttribute("data-id", id);
  g.setAttribute("tabindex", "0");
  g.setAttribute("role", href ? "link" : "group");
  g.setAttribute("aria-label", label);
  g.addEventListener("pointerenter", () => { if (!topoDrag) showTip(id, g); });
  g.addEventListener("pointerleave", () => { if (!topoDrag) hideTip(); });
  g.addEventListener("focus", () => showTip(id, g));
  g.addEventListener("blur", hideTip);
  g.addEventListener("pointerdown", (event) => {
    if (event.button !== 0) return;
    const [x, y] = g.getAttribute("transform").match(/-?[\d.]+/g).map(Number);
    topoDrag = { id, x, y, startX: event.clientX, startY: event.clientY, moved: false };
    g.setPointerCapture(event.pointerId);
    g.classList.add("dragging");
  });
  g.addEventListener("pointermove", (event) => {
    if (!topoDrag || topoDrag.id !== id) return;
    const scale = TOPO_W / box.getBoundingClientRect().width; // screen pixels to map units
    const dx = (event.clientX - topoDrag.startX) * scale, dy = (event.clientY - topoDrag.startY) * scale;
    if (!topoDrag.moved && Math.hypot(dx, dy) < 4) return; // a click wobbles a little
    topoDrag.moved = true;
    hideTip();
    topoDrag.nx = clampX(topoDrag.x + dx);
    topoDrag.ny = clampY(topoDrag.y + dy);
    placeNode(box, id, topoDrag.nx, topoDrag.ny);
  });
  const end = (event) => {
    if (!topoDrag || topoDrag.id !== id) return;
    const drag = topoDrag;
    topoDrag = null;
    g.classList.remove("dragging");
    if (drag.moved) {
      topoPos[id] = [Math.round(drag.nx), Math.round(drag.ny)];
      saveTopo();
      $("topo-reset").disabled = false;
    } else if (event.type === "pointerup" && href) location.hash = href;
  };
  g.addEventListener("pointerup", end);
  g.addEventListener("pointercancel", end);
  g.addEventListener("keydown", (event) => {
    const step = { ArrowLeft: [-10, 0], ArrowRight: [10, 0], ArrowUp: [0, -10], ArrowDown: [0, 10] }[event.key];
    if (event.key === "Enter" && href) { location.hash = href; return; }
    if (!step) return;
    event.preventDefault();
    const [x, y] = g.getAttribute("transform").match(/-?[\d.]+/g).map(Number);
    const nx = clampX(x + step[0]), ny = clampY(y + step[1]);
    placeNode(box, id, nx, ny);
    topoPos[id] = [nx, ny];
    saveTopo();
    $("topo-reset").disabled = false;
    showTip(id, g);
  });
}

function drawTopology(data) {
  if (topoDrag) return; // the next poll after the drag redraws
  const all = sortedForMap(workers(data));
  const W = TOPO_W, H = TOPO_H, home = [W / 2, 82];
  const [mx, my] = topoPos.master ?? home;
  const box = svg("svg", { class: "topo", viewBox: `0 0 ${W} ${H}`, role: "group", "aria-labelledby": "t-map" });
  const described = [];
  const links = svg("g");
  const nodes = svg("g");
  // shortcut: one arc of up to about eight machines; a grid is needed past that.
  all.forEach((node, i) => {
    const angle = (Math.PI * (i + 1)) / (all.length + 1);
    const [x, y] = topoPos[node.id] ?? [home[0] - 250 * Math.cos(angle), home[1] + 150 * Math.sin(angle) + 30];
    const st = status(node);
    const active = node.state === "online" && (node.units_in_flight > 0 || node.jobs_running > 0);
    const kind = node.state !== "online" ? "down" : st.cls === "warn" ? "paused" : active ? "busy" : "idle";
    if (kind === "busy") links.append(svg("line", { class: "link link-busy-glow", "data-id": node.id, x1: mx, y1: my, x2: x, y2: y }));
    links.append(svg("line", { class: `link link-${kind}`, "data-id": node.id, x1: mx, y1: my, x2: x, y2: y }));
    const g = machine("i-laptop", `node-${st.cls}`, 64);
    g.setAttribute("transform", `translate(${x.toFixed(1)} ${y.toFixed(1)})`);
    const cpu = cpuUsed(node);
    const extra = node.tag ? 20 : 0;
    g.append(svg("circle", { class: "dot", cx: -6 - node.short.length * 5, cy: 51, r: 6 }), svg("text", { y: 56 }, node.short));
    if (node.tag) g.append(svg("text", { class: "sub", y: 78 }, node.tag));
    g.append(svg("text", { class: "sub", y: 78 + extra }, cpu ? t("cpu_pct", { pct: num(cpu.pct) }) : t("cpu_unknown")));
    if (active) g.append(svg("text", { class: "sub", y: 98 + extra }, t("busy", { units: node.units_in_flight, jobs: node.jobs_running })));
    interactive(box, g, node.id, `#/nodes/${encodeURIComponent(node.id)}`, `${node.name}: ${t(st.key)}. ${t("open_node")}`);
    nodes.append(g);
    described.push(`${node.name}: ${t(st.key)}`);
  });
  const master = machine("i-server", "node-master", 92);
  master.setAttribute("transform", `translate(${mx} ${my})`);
  master.querySelector("use").setAttribute("y", -40);
  master.append(svg("text", { y: 30 }, data.master.name));
  interactive(box, master, "master", "", `Master ${data.master.name}`);
  box.append(svg("desc", {}, `Master ${data.master.name}. ${described.join(". ")}.`), links, nodes, master);
  const focused = document.activeElement?.closest?.("#topology g[data-id]")?.dataset.id;
  $("topology").replaceChildren(box);
  if (focused) box.querySelector(`g[data-id="${CSS.escape(focused)}"]`)?.focus();
  // Fresh figures in the open details, or gone with the machine.
  if (tipId) showTip(tipId, box.querySelector(`g[data-id="${CSS.escape(tipId)}"]`));
  $("topo-reset").disabled = Object.keys(topoPos).length === 0;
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
    const when = new Date(event.ms);
    // Older than today: a bare 22:49 below 19:17 reads as wrong order.
    const day = when.toDateString() === new Date().toDateString() ? {} : { day: "numeric", month: "short" };
    const time = el("time", "num", when.toLocaleString(lang, { ...day, hour: "2-digit", minute: "2-digit", hour12 }));
    time.dateTime = new Date(event.ms).toISOString();
    const dot = el("span", `dot-ev tone-${tone[event.state] ?? "bad"}`);
    dot.setAttribute("aria-hidden", "true");
    const text = el("p");
    const id = event.job_id.slice(0, 8);
    const node = names.get(event.node_id) ?? event.node_name;
    const [before, after] = (node ? t("job_on", { id: "\u0000", type: event.job_type, node })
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
      const budget = cls === "cpu" ? cpuBudget : memBudget;
      const fusion = cls === "cpu" ? fusionCores(node) : fusionMem(node) == null ? null : fusionMem(node) / GIB;
      const use = cls === "cpu" ? cpu?.cores : mem == null ? null : mem / GIB;
      td.append(text, el("span", "budget-note muted", budget == null ? t("budget_none") : t("budget_short", { v: `${num(budget, 1)}${unit}` })),
        el("span", "budget-note muted", splitText(fusion, use, unit)));
      return td;
    };
    const cpuCell = cell("cpu", "CPU", cpu ? num(cpu.cores, 1) : "?", threads(node) == null ? "?" : num(threads(node), 0), "");
    cpuCell.append(budgetSlider(bar(threads(node), cpuBudget, cpu?.cores, `${node.name}: CPU`, "cpu", fusionCores(node)), node, "cpu"));
    const memCell = cell("mem", t("tile_memory"), mem == null ? "?" : num(mem / GIB, 1), memTotal(node) == null ? "?" : num(memTotal(node) / GIB, 1), " GiB");
    memCell.append(budgetSlider(bar(memTotal(node) == null ? null : memTotal(node) / GIB, memBudget, mem == null ? null : mem / GIB, `${node.name}: ${t("tile_memory")}`, "mem", fusionMem(node) == null ? null : fusionMem(node) / GIB), node, "mem"));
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

// ---- Jobs: what runs, the queue, the last half hour, the history, one job ----

const stateName = (job) => t(`ev_${job.state}`);
const stateTone = { completed: "yes", running: "", dispatched: "", queued: "", cancelled: "no" };
const prioName = (p) => t(p < 0 ? "prio_low" : p > 0 ? "prio_high" : "prio_normal");
const machineName = (job) => job.node_id === "" ? t("unchosen") : names.get(job.node_id) ?? job.node_name ?? job.node_id.slice(0, 8);
// Short jobs need the tenths.
const dur = (ms) => ms < 10000 ? `${num(ms / 1000, 1)} s` : span(ms);
const when = (ms) => new Date(ms).toLocaleString(lang, { dateStyle: "short", timeStyle: "medium", hour12 });

function jobLink(job) {
  const cell = el("span", "job-name");
  const link = el("a", "id", job.id.slice(0, 8));
  link.href = `#/jobs/${encodeURIComponent(job.id)}`;
  cell.append(link, document.createTextNode(` ${job.type}`));
  return cell;
}

function drawRunning(data) {
  const now = data.now_ms;
  if (data.running.length === 0) {
    const row = el("tr");
    const cell = el("td", "muted", t("none_running"));
    cell.colSpan = 6;
    row.append(cell);
    return $("j-running").replaceChildren(row);
  }
  $("j-running").replaceChildren(...data.running.map((job) => {
    const row = el("tr");
    const name = el("th");
    name.scope = "row";
    name.append(jobLink(job));
    const ran = job.started_ms ? now - job.started_ms : 0;
    const time = el("td", "num");
    time.append(document.createTextNode(`${span(ran)} / ${span(job.timeout_secs * 1000)}`),
      bar(job.timeout_secs * 1000, null, ran, `${job.id.slice(0, 8)}: ${t("col_time")}`));
    const cpu = job.eff_cpu_millicores ?? job.cpu_millicores;
    const mem = job.eff_memory_bytes ?? job.memory_bytes;
    const asked = `${cpu == null ? t("unlimited") : `${num(cpu / 1000, 1)} CPU`} / ${mem == null ? t("unlimited") : bytes(mem)}`;
    const state = job.frozen ? t("frozen") : job.cancel_requested ? `${stateName(job)}, ${t("cancel_asked")}` : stateName(job);
    row.append(name, el("td", "", machineName(job)), el("td", job.priority > 0 ? "yes" : "", prioName(job.priority)), time,
      el("td", "num", asked), el("td", job.frozen ? "c-queue-text" : "", state));
    return row;
  }));
}

function whyWaiting(job, data) {
  if (job.not_before_ms && job.not_before_ms > data.now_ms) return t("queue_next", { in: span(job.not_before_ms - data.now_ms) });
  if (job.node_id !== "") {
    const node = last?.nodes.find((n) => n.id === job.node_id);
    const name = machineName(job);
    if (node?.drained) return t("queue_drained", { node: name });
    if (node?.paused) return t("queue_paused", { node: name });
    return t("queue_for", { node: name });
  }
  // The Master's own words on why no Worker fits (or that it is choosing).
  return job.placement && !job.placement.startsWith("waiting for the Master") ? job.placement : t("queue_choosing");
}

function drawQueue(data) {
  if (data.queued.length === 0) return $("j-queue").replaceChildren(el("li", "muted", t("none_queued")));
  $("j-queue").replaceChildren(...data.queued.map((job, i) => {
    const item = el("li");
    const text = el("p");
    text.append(jobLink(job), document.createTextNode(` (${prioName(job.priority)}), ${t("queue_since", { ago: span(data.now_ms - job.created_ms) })}`));
    item.append(el("span", "num muted", `${i + 1}.`), el("span", "dot-ev tone-info"), text, el("p", "why muted", whyWaiting(job, data)));
    item.children[1].setAttribute("aria-hidden", "true");
    return item;
  }));
}

function drawLanes(data) {
  const box = $("j-lanes");
  $("j-lanes-legend").textContent = t("lanes_legend");
  if (data.lanes.length === 0) return box.replaceChildren(el("p", "muted pad", t("no_lanes")));
  const names = [...new Map(data.lanes.map((job) => [job.node_id, machineName(job)])).entries()];
  const W = 700, label = 120, lane = 34, H = names.length * lane + 24, from = data.now_ms - data.window_ms;
  const x = (ms) => label + ((Math.max(ms, from) - from) / data.window_ms) * (W - label - 8);
  const chart = svg("svg", { class: "lanes", viewBox: `0 0 ${W} ${H}`, role: "img", "aria-label": t("lane_label") });
  names.forEach(([id, name], i) => {
    const y = i * lane;
    chart.append(svg("line", { class: "lane-rule", x1: label, x2: W - 8, y1: y + lane, y2: y + lane }),
      svg("text", { class: "lane-name", x: 4, y: y + lane / 2 + 6 }, name));
    for (const job of data.lanes.filter((j) => j.node_id === id)) {
      const x1 = x(job.started_ms), x2 = Math.max(x1 + 3, x(job.finished_ms ?? data.now_ms));
      const cls = job.frozen ? "blk-frozen" : job.finished_ms == null ? "blk-run" : job.state === "completed" ? "blk-ok" : "blk-bad";
      const block = svg("rect", { class: `blk ${cls}`, x: x1.toFixed(1), y: y + 6, width: (x2 - x1).toFixed(1), height: lane - 12 });
      block.append(svg("title", {}, `${job.id.slice(0, 8)} ${job.type}: ${stateName(job)}`));
      chart.append(block);
    }
  });
  const axisY = names.length * lane + 18;
  for (const [ms, text] of [[from, `-${span(data.window_ms)}`], [from + data.window_ms / 2, `-${span(data.window_ms / 2)}`], [data.now_ms, t("now")]]) {
    chart.append(svg("text", { class: "lane-axis", x: Math.min(x(ms), W - 40), y: axisY }, text));
  }
  box.replaceChildren(chart);
  if (!box.dataset.atEnd && box.clientWidth > 0) { // narrow screens: start on "now", once
    box.scrollLeft = box.scrollWidth;
    box.dataset.atEnd = "1";
  }
}

function drawJobStats(data) {
  const st = data.stats;
  const list = $("j-stats");
  list.replaceChildren();
  const total = st.ended.reduce((sum, e) => sum + e.count, 0);
  fact(list, "s_ended", total === 0 ? "0" : `${num(total)} (${st.ended.map((e) => `${num(e.count)} ${t(`ev_${e.state}`)}`).join(", ")})`);
  fact(list, "s_rate", num(total / (data.window_ms / 60000), 2));
  const sec = (ms) => `${num(ms / 1000, 1)} s`;
  fact(list, "s_wait", st.started === 0 ? t("s_none_started")
    : t("s_wait_v", { median: sec(st.wait_median_ms), p95: sec(st.wait_p95_ms), max: sec(st.wait_max_ms) }));
  $("j-workers").replaceChildren(...st.workers.map((w) => {
    const item = el("div", "node-bars");
    const known = w.cpus_used != null;
    let text = known ? t("s_worker", { name: w.name, jobs: num(w.jobs), used: num(w.cpus_used, 2), reserved: num(w.cpus_reserved, 2) })
      : t("s_worker_unknown", { name: w.name, jobs: num(w.jobs) });
    if (w.memory_peak != null) text += `; ${t("s_peak", { peak: bytes(w.memory_peak) })}`;
    item.append(el("p", "", text));
    if (known) item.append(bar(Math.max(w.cpus_reserved, w.cpus_used), w.cpus_reserved, w.cpus_used, text));
    return item;
  }));
}

const filters = { state: "", type: "", node: "", lnode: "", ljob: "", lstream: "" };
function fillFilter(id, key, values, label) {
  const select = $(id);
  const wanted = ["", ...values];
  const current = [...select.options].map((o) => o.value);
  if (current.join("\u0000") !== wanted.join("\u0000") || select.options[0]?.textContent !== t("all")) {
    select.replaceChildren(...wanted.map((value) => {
      const option = el("option", "", value === "" ? t("all") : label(value));
      option.value = value;
      return option;
    }));
  }
  if (!wanted.includes(filters[key])) filters[key] = "";
  select.value = filters[key];
}

function drawHistory(data) {
  const rows = data.history;
  const uniq = (f) => [...new Set(rows.map(f))].sort();
  fillFilter("f-state", "state", uniq((j) => j.state), (v) => t(`ev_${v}`));
  fillFilter("f-type", "type", uniq((j) => j.type), (v) => v);
  const nodes = new Map(rows.map((j) => [j.node_id, machineName(j)]));
  fillFilter("f-node", "node", [...nodes.keys()].sort(), (v) => nodes.get(v));
  const shown = rows.filter((j) => (!filters.state || j.state === filters.state) && (!filters.type || j.type === filters.type)
    && (!filters.node || j.node_id === filters.node));
  $("j-history-note").textContent = t("history_note", { n: num(rows.length) });
  if (shown.length === 0) {
    const row = el("tr");
    const cell = el("td", "muted", t("no_history"));
    cell.colSpan = 7;
    row.append(cell);
    return $("j-history").replaceChildren(row);
  }
  $("j-history").replaceChildren(...shown.map((job) => {
    const row = el("tr");
    const name = el("th");
    name.scope = "row";
    name.append(jobLink(job));
    const ended = job.finished_ms ?? job.created_ms;
    const time = el("td", "num");
    time.append(el("time", "", when(ended)));
    time.firstChild.dateTime = new Date(ended).toISOString();
    const ran = job.started_ms && job.finished_ms ? dur(job.finished_ms - job.started_ms) : "-";
    row.append(time, name, el("td", "", machineName(job)), el("td", stateTone[job.state] ?? "bad", stateName(job)),
      el("td", "num r", ran), el("td", "num r", `${job.attempts}/${job.max_attempts}`), el("td", "num r", job.exit_code ?? "-"));
    return row;
  }));
}

function drawJobs(data) {
  drawRunning(data);
  drawQueue(data);
  drawLanes(data);
  drawJobStats(data);
  drawHistory(data);
}

function drawJob(job) {
  const sum = $("jd-summary");
  sum.replaceChildren();
  const state = job.frozen ? t("frozen") : job.cancel_requested ? `${stateName(job)}, ${t("cancel_asked")}` : stateName(job);
  fact(sum, "f_state", state, stateTone[job.state] ?? "bad");
  fact(sum, "f_job_type", job.type);
  const args = Array.isArray(job.args) && job.args.length ? job.args.join(" ") : "-";
  fact(sum, "f_args", args.length > 300 ? args.slice(0, 300) + t("truncated", { n: num(args.length) }) : args);
  fact(sum, "f_machine", machineName(job));
  if (job.placement || job.state === "queued") fact(sum, "f_placement", job.state === "queued" && jobsData ? whyWaiting(job, jobsData) : job.placement);
  fact(sum, "f_priority", prioName(job.priority));
  fact(sum, "f_attempts", `${job.attempts}/${job.max_attempts}`);
  const causes = job.retry_on.split(",").map((cause) => (T.en[`rc_${cause}`] ? t(`rc_${cause}`) : cause));
  fact(sum, "f_retry", causes.join(", ") + (job.not_idempotent ? t("not_idempotent") : ""));
  fact(sum, "f_timeout", span(job.timeout_secs * 1000));
  fact(sum, "f_created", when(job.created_ms));
  if (job.started_ms) fact(sum, "f_started", when(job.started_ms));
  if (job.finished_ms) fact(sum, "f_finished", when(job.finished_ms));
  if (job.started_ms && job.finished_ms) fact(sum, "f_duration", dur(job.finished_ms - job.started_ms));
  if (job.exit_code != null) fact(sum, "f_exit", String(job.exit_code), job.exit_code === 0 ? "yes" : "bad");
  if (job.origin) fact(sum, "f_origin", job.origin);
  if (job.message) fact(sum, "f_message", job.message);
  fact(sum, "f_job_id", job.id);

  const res = $("jd-resources");
  res.replaceChildren();
  const pair = (cpu, mem) => `${cpu == null ? t("unlimited") : `${num(cpu / 1000, 1)} CPU`} / ${mem == null ? t("unlimited") : bytes(mem)}`;
  fact(res, "f_asked", pair(job.cpu_millicores, job.memory_bytes));
  fact(res, "f_limits", pair(job.eff_cpu_millicores, job.eff_memory_bytes));
  const ran = job.started_ms && job.finished_ms ? job.finished_ms - job.started_ms : null;
  fact(res, "f_used_cpu", job.used_cpu_usec == null ? t("no_data")
    : ran ? t("cpu_avg", { s: num(job.used_cpu_usec / 1e6, 2), avg: num(job.used_cpu_usec / 1000 / ran, 2) }) : `${num(job.used_cpu_usec / 1e6, 2)} s`);
  fact(res, "f_peak", job.used_memory_peak == null ? t("no_data") : bytes(job.used_memory_peak));
  const reqs = [];
  if (job.req_min_cpus) reqs.push(t("req_cpus", { n: job.req_min_cpus }));
  if (job.req_min_memory_bytes) reqs.push(t("req_mem", { m: bytes(job.req_min_memory_bytes) }));
  if (job.req_architectures) reqs.push(job.req_architectures.replaceAll(",", ", "));
  fact(res, "f_requires", reqs.length ? reqs.join(", ") : t("req_none"));

  const out = $("jd-logs");
  const stuck = out.scrollHeight - out.scrollTop - out.clientHeight < 8; // keep following the end
  $("jd-log-note").textContent = job.log_bytes === 0 ? t("log_empty") : job.log_shown < job.log_bytes
    ? t("log_note", { shown: bytes(job.log_shown), total: bytes(job.log_bytes), id: job.id }) : t("log_all", { total: bytes(job.log_bytes) });
  let attempt = null;
  let lineOpen = false; // the last text did not end its line
  out.replaceChildren(...job.logs.flatMap((chunk) => {
    const parts = [];
    const newLine = () => lineOpen ? "\n" : "";
    if (job.max_attempts > 1 && chunk.attempt != null && chunk.attempt !== attempt) {
      attempt = chunk.attempt;
      parts.push(el("span", "log-attempt", `${newLine()}-- ${t("attempt_n", { n: attempt })} --\n`));
      lineOpen = false;
    }
    // The Master's own messages are whole lines; the job's output is as it came.
    const text = chunk.stream === "system" ? `${newLine()}${chunk.text.replace(/\n?$/, "\n")}` : chunk.text;
    parts.push(el("span", `log-${chunk.stream}`, text));
    lineOpen = !text.endsWith("\n");
    return parts;
  }));
  out.hidden = job.logs.length === 0;
  if (stuck) out.scrollTop = out.scrollHeight;
}

// ---- Nodes: one card per machine, and a sheet for one ----

const stateText = (node) => {
  const st = status(node);
  const extra = node.state === "online" && node.paused && node.drained ? t("st_drained") : null;
  return { text: extra ? t("paused_drained", { state: t(st.key), extra }) : t(st.key), cls: { ok: "yes", warn: "no", bad: "bad" }[st.cls] };
};
const seenText = (node) => node.state === "online" ? t("ago", { ago: span(last.master.now_ms - node.last_seen_ms) })
  : !node.last_seen_ms ? t("never") : new Date(node.last_seen_ms).toLocaleString(lang, { dateStyle: "short", timeStyle: "short", hour12 });
const tempText = (node) => node.fresh && node.hardware?.cpu?.temperature_celsius != null
  ? `${num(node.hardware.cpu.temperature_celsius)} °C` : t("no_data");
const compileText = (node) => !node.compile ? t("no_data")
  : node.compile.available ? t("compile_yes", { slots: node.compile.slots }) : t("compile_no");

function useBars(node) {
  const box = el("div", "node-bars");
  const cpu = cpuUsed(node), mem = memUsed(node);
  const cpuBudget = node.budget ? node.budget.cpu_millicores / 1000 : null;
  const memBudget = node.budget ? node.budget.memory_bytes / GIB : null;
  const line = (label, value, of, unit, budget) => {
    const text = el("p", "num");
    text.append(document.createTextNode(`${label} `), el("span", "use-figure", value), document.createTextNode(` / ${of}${unit} `),
      el("span", "muted", budget == null ? t("budget_none") : t("budget_short", { v: `${num(budget, 1)}${unit}` })));
    return text;
  };
  const memLine = line(t("tile_memory"), mem == null ? "?" : num(mem / GIB, 1), memTotal(node) == null ? "?" : num(memTotal(node) / GIB, 1), " GiB", memBudget);
  memLine.classList.add("mem");
  box.append(
    line("CPU", cpu ? num(cpu.cores, 1) : "?", threads(node) == null ? "?" : num(threads(node), 0), "", cpuBudget),
    budgetSlider(bar(threads(node), cpuBudget, cpu?.cores, `${node.name}: CPU`, "cpu", fusionCores(node)), node, "cpu"),
    el("p", "muted", splitText(fusionCores(node), cpu?.cores ?? null, "")),
    memLine,
    budgetSlider(bar(memTotal(node) == null ? null : memTotal(node) / GIB, memBudget, mem == null ? null : mem / GIB, `${node.name}: ${t("tile_memory")}`, "mem", fusionMem(node) == null ? null : fusionMem(node) / GIB), node, "mem"),
    el("p", "muted", splitText(fusionMem(node) == null ? null : fusionMem(node) / GIB, mem == null ? null : mem / GIB, " GiB")),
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
  if (data.open_in && document.activeElement !== $("pref-open")) $("pref-open").value = data.open_in;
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
    text.append(document.createTextNode(`${names.get(node.id) ?? node.name ?? t("unknown_name")} `), el("span", "id", node.id.slice(0, 8)));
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
  $("pref-sound").value = soundPref;
}

// ---- Applications: the library of integrations and what each machine announces ----

const appsTab = () => routeArg === "detected" ? "detected" : "library";
// The library's cards, with their texts card_<id>_*: adding an integration
// adds one here and one in INTEGRATIONS (apps.rs).
const APP_CARDS = [{ id: "blender" }, { id: "mpi" }, { id: "compile" }, { id: "generic" }];
const appDate = (ms) => new Date(ms).toLocaleString(lang, { dateStyle: "short", timeStyle: "short", hour12 });
const appName = (app) => app.kind === "generic" ? app.type : t(`app_name_${app.id}`);
// «Checked» needs a version: a type without one only «finished well».
const appChecked = (cell) => cell?.checked_ms != null && !!cell.version;
const appLabel = (node) => node.alias || node.name;

function appCell(app, node) {
  const td = el("td", node.state === "online" ? "apps-cell" : "apps-cell apps-off");
  const line = (text, cls) => {
    const part = el("span", cls ? `apps-line ${cls}` : "apps-line", text);
    part.title = text;
    td.append(part);
  };
  if (node.state !== "online") {
    line("—");
    return td;
  }
  const cell = app.cells[node.id];
  const compile = app.type == null;
  if (!cell) {
    line(t(compile || node.tells_jobs ? "app_not_announced" : "app_old_worker"), "muted");
    if (compile && node.compile_reason) line(node.compile_reason, "muted");
    return td;
  }
  if (compile) line(cell.slots ? t("app_compile_cell", { arch: cell.arch, slots: num(cell.slots) }) : cell.arch);
  else {
    if (cell.version) line(cell.version);
    if (cell.checked_ms == null) line(t("app_unchecked"), "muted");
    else if (!cell.version) line(t("app_finished_unversioned", { date: appDate(cell.checked_ms) }));
    else line(t("app_checked", { date: appDate(cell.checked_ms) }) + (cell.hash_announced ? "" : ` · ${t("app_same_version")}`), "state-ok");
  }
  line(cell.no_networks ? t("app_no_networks") : node.paused ? t("app_paused") : node.drained ? t("app_drained") : t("app_available"), cell.available ? "" : "muted");
  return td;
}

// Returns the row asked for in the link, to be scrolled to once it shows.
function drawAppsDetected(data) {
  const nodes = [...data.nodes].sort((a, b) => (a.state === "online" ? 0 : 1) - (b.state === "online" ? 0 : 1));
  fillSelect("apps-f-node", [["", t("ad_lf_any")], ...nodes.map((node) => [node.id, appLabel(node)])]);
  fillSelect("apps-f-level", [["", t("ad_lf_all")], ["announced", t("app_announced")], ["checked", t("app_level_checked")], ["available", t("app_available")]]);
  fillSelect("apps-f-kind", [["", t("ad_lf_all")], ["integration", t("app_integration")], ["generic", t("app_generic")]]);
  const only = $("apps-f-node").value;
  const level = $("apps-f-level").value;
  const kind = $("apps-f-kind").value;
  const shown = nodes.filter((node) => !only || node.id === only);
  const meets = (cell) => !!cell && (level === "announced" || (level === "checked" ? appChecked(cell) : cell.available));

  const corner = el("th", "", t("app_col_app"));
  corner.scope = "col";
  $("apps-head").replaceChildren(corner, ...shown.map((node) => {
    const th = el("th", node.state === "online" ? "" : "apps-off");
    th.scope = "col";
    const name = el("span", "apps-line", appLabel(node));
    name.title = appLabel(node);
    th.append(name);
    if (node.state !== "online") th.append(el("span", "apps-line", t("app_offline")));
    return th;
  }));

  const differ = [];
  const rows = data.apps.map((app) => {
    const row = el("tr");
    row.dataset.app = app.id;
    const head = el("th");
    head.scope = "row";
    const name = el("span", "apps-line", appName(app));
    name.title = appName(app);
    head.append(name, el("span", "apps-line muted", t(app.kind === "generic" ? "app_generic" : "app_integration")));
    row.append(head, ...shown.map((node) => appCell(app, node)));
    if (new Set(shown.map((node) => app.cells[node.id]?.version).filter(Boolean)).size > 1) differ.push(appName(app));
    row.hidden = (!!kind && app.kind !== kind) || (!!level && !shown.some((node) => meets(app.cells[node.id])));
    return row;
  });
  $("apps-rows").replaceChildren(...rows);
  $("apps-differ").hidden = differ.length === 0;
  $("apps-differ").textContent = differ.length ? t("app_versions_differ", { apps: differ.join(", ") }) : "";
  $("apps-omitted").hidden = !data.omitted_types;
  $("apps-omitted").textContent = data.omitted_types ? t("app_omitted", { n: num(data.omitted_types) }) : "";

  if (!appsRow) return null;
  const target = rows.find((row) => row.dataset.app === appsRow);
  if (target?.hidden) {
    // A filter hides the row the link asks for: the filter goes.
    $("apps-f-level").value = "";
    $("apps-f-kind").value = "";
    return drawAppsDetected(data);
  }
  appsRow = "";
  return target ?? null;
}

function drawAppsLibrary(data) {
  const box = $("apps-cards");
  // Built once per language: rebuilt on every refresh, an open card would close.
  if (box.dataset.lang !== lang) {
    box.dataset.lang = lang;
    box.replaceChildren(...APP_CARDS.map(({ id }) => {
      const card = el("article", "apps-card");
      card.dataset.card = id;
      const head = el("header");
      head.append(el("h3", "", t(`app_name_${id}`)), el("span", "muted", t(id === "generic" ? "app_generic" : "app_integration")));
      const net = el("a", "apps-net");
      net.href = id === "generic" ? "#/apps/detected" : `#/apps/detected/${encodeURIComponent(id)}`;
      const more = el("details");
      const facts = el("dl", "facts");
      for (const part of ["needs", "limits", "validated"]) facts.append(el("dt", "", t(`card_${part}`)), el("dd", "", t(`card_${id}_${part}`)));
      more.append(el("summary", "", t("card_open")), facts);
      card.append(head, el("p", "", t(`card_${id}_what`)), net, more);
      return card;
    }));
  }
  for (const card of box.children) {
    const id = card.dataset.card;
    const cells = Object.values(data.apps.find((app) => app.id === id)?.cells ?? {});
    const available = cells.filter((cell) => cell.available).length;
    const text = id === "generic"
      ? t("card_generic_in_network", { n: num(data.apps.filter((app) => app.kind === "generic").length + data.omitted_types) })
      : id === "compile" ? t("card_in_network_compile", { n: num(cells.length), m: num(available) })
      : t("card_in_network", { announced: num(cells.length), checked: num(cells.filter(appChecked).length), available: num(available) });
    const net = card.querySelector(".apps-net");
    if (net.textContent !== text) net.textContent = text;
  }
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
  // One link: an Applications one also by its tab.
  const current = [...document.querySelectorAll("[data-route]")]
    .find((link) => link.dataset.route === route && (!link.dataset.arg || link.dataset.arg === appsTab()));
  for (const link of document.querySelectorAll("[data-route]")) {
    if (link === current) link.setAttribute("aria-current", "page");
    else link.removeAttribute("aria-current");
  }
  const sheet = route === "nodes" && routeArg ? last?.nodes.find((node) => node.id === routeArg)?.name
    : route === "jobs" && routeArg && jobData?.id === routeArg ? `${jobData.id.slice(0, 8)} ${jobData.type}` : null;
  $("title").textContent = sheet ?? (route === "" || !current ? t("title_overview") : current.textContent);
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
    // Folded, the window keeps only its title bar instead of its row's height.
    button.closest(".win").classList.toggle("folded", !open);
    button.setAttribute("aria-expanded", String(open));
    foldLabel(button);
  };
  apply(localStorage.getItem(key) !== "1");
  button.addEventListener("click", () => {
    const open = body.hidden;
    play(open ? "unfold" : "fold");
    apply(open);
    relayout();
    localStorage.setItem(key, open ? "0" : "1");
  });
}

function draw() {
  if (budgetEditing) return; // the next poll after the mark is let go draws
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
  if (route === "jobs") {
    if (failing) $("error-text").textContent = t("error_stale", { ago: span(Date.now() - lastOkMs) });
    if (routeArg) {
      if (!jobData || (jobData.id !== routeArg && jobData.missing !== routeArg)) return setState(failing ? "error-sin-datos" : "cargando");
      if (jobData.missing) {
        $("error-text").textContent = t("job_missing");
        return setState("error-sin-datos-ficha");
      }
      drawJob(jobData);
      return setState(failing ? "trabajo-error" : "trabajo");
    }
    if (!jobsData) return setState(failing ? "error-sin-datos" : "cargando");
    drawJobs(jobsData);
    return setState(failing ? "trabajos-error" : "trabajos");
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
  if (route === "resources") {
    if (!last || !series) return setState(failing ? "error-sin-datos" : "cargando");
    if (failing) $("error-text").textContent = t("error_stale", { ago: span(Date.now() - lastOkMs) });
    drawResources(series, last);
    return setState(failing ? "recursos-error" : "recursos");
  }
  if (route === "builds") {
    if (!last) return setState(failing ? "error-sin-datos" : "cargando");
    if (failing) $("error-text").textContent = t("error_stale", { ago: span(Date.now() - lastOkMs) });
    drawBuildsPage(last);
    return setState(failing ? "builds-error" : "builds");
  }
  if (route === "benchmarks") {
    if (!benchData) return setState(failing ? "error-sin-datos" : "cargando");
    if (failing) $("error-text").textContent = t("error_stale", { ago: span(Date.now() - lastOkMs) });
    drawBenchmarks(benchData);
    return setState(failing ? "pruebas-error" : "pruebas");
  }
  if (route === "admin") {
    if (!adminData) return setState(failing ? "error-sin-datos" : "cargando");
    if (failing) $("error-text").textContent = t("error_stale", { ago: span(Date.now() - lastOkMs) });
    drawAdmin(adminData);
    return setState(failing ? "admin-error" : "admin");
  }
  if (route === "apps") {
    if (!appsData) return setState(failing ? "error-sin-datos" : "cargando");
    if (failing) $("error-text").textContent = t("error_stale", { ago: span(Date.now() - lastOkMs) });
    for (const win of document.querySelectorAll(".view-apps [data-tab]")) win.hidden = win.dataset.tab !== appsTab();
    const target = appsTab() === "detected" ? drawAppsDetected(appsData) : drawAppsLibrary(appsData);
    setState(failing ? "apps-error" : "apps");
    target?.scrollIntoView({ block: "center" });
    return;
  }
  if (route === "logs") {
    if (!logsData) return setState(failing ? "error-sin-datos" : "cargando");
    if (failing) $("error-text").textContent = t("error_stale", { ago: span(Date.now() - lastOkMs) });
    drawLogs(logsData);
    return setState(failing ? "registros-error" : "registros");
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
  relayout();
}

// A folded window becomes a bar across the page, and the window that shared
// its row takes the whole row, so folding leaves no hole.
function relayout() {
  const wins = [...document.querySelectorAll(".grid > .win")].filter((win) => win.offsetParent);
  for (const win of wins) win.classList.remove("wide");
  const rows = new Map();
  for (const win of wins) rows.set(win.offsetTop, [...(rows.get(win.offsetTop) ?? []), win]);
  for (const row of rows.values()) {
    if (row.some((win) => win.classList.contains("folded"))) for (const win of row) win.classList.add("wide");
  }
}
addEventListener("resize", relayout);

async function poll() {
  try {
    const response = await fetch("/api/v1/overview", { cache: "no-store" });
    if (!response.ok) throw new Error(String(response.status));
    last = await response.json();
    nameMachines(last);
    keepSentBudgets(last);
    if (route === "jobs" && !routeArg) {
      const answer = await fetch("/api/v1/jobs", { cache: "no-store" });
      if (!answer.ok) throw new Error(String(answer.status));
      jobsData = await answer.json();
    }
    if (route === "jobs" && routeArg) {
      const arg = routeArg; // the user may open another job while this one loads
      const answer = await fetch(`/api/v1/jobs/${encodeURIComponent(arg)}`, { cache: "no-store" });
      if (answer.status === 404) jobData = { missing: arg };
      else if (!answer.ok) throw new Error(String(answer.status));
      else jobData = await answer.json();
    }
    if (route === "nodes" && routeArg) {
      const arg = routeArg;
      const answer = await fetch(`/api/v1/nodes/${encodeURIComponent(arg)}`, { cache: "no-store" });
      // A malformed ID in the link is a missing machine, not a Master that is down.
      if (answer.status === 404) nodeChart = { id: arg, history: [] };
      else if (!answer.ok) throw new Error(String(answer.status));
      else nodeChart = await answer.json();
    }
    if (route === "resources") {
      const answer = await fetch("/api/v1/history", { cache: "no-store" });
      if (!answer.ok) throw new Error(String(answer.status));
      series = await answer.json();
    }
    if (route === "benchmarks") {
      const answer = await fetch("/api/v1/benchmarks", { cache: "no-store" });
      if (!answer.ok) throw new Error(String(answer.status));
      benchData = await answer.json();
    }
    if (route === "admin") {
      const answer = await fetch("/api/v1/admin", { cache: "no-store" });
      if (!answer.ok) throw new Error(String(answer.status));
      adminData = await answer.json();
      adminSkew = Date.now() - adminData.now_ms;
      if (adminTab() === "build" && Date.now() - cachesMs > 30000) {
        cachesMs = Date.now();
        const caches = await fetch("/api/v1/admin/caches", { cache: "no-store" });
        if (caches.ok) adminCaches = await caches.json();
      }
    }
    if (route === "apps") {
      const answer = await fetch("/api/v1/apps", { cache: "no-store" });
      if (!answer.ok) throw new Error(String(answer.status));
      appsData = await answer.json();
    }
    if (route === "logs") {
      const answer = await fetch("/api/v1/logs", { cache: "no-store" });
      if (!answer.ok) throw new Error(String(answer.status));
      logsData = await answer.json();
    }
    if (route === "settings") {
      const answer = await fetch("/api/v1/settings", { cache: "no-store" });
      if (!answer.ok) throw new Error(String(answer.status));
      settings = await answer.json();
    }
    lastOkMs = Date.now();
    if (failing) play("up");
    failing = false;
    listen(last);
    const wanted = prefLang === "auto" ? last.master.lang : prefLang;
    if (wanted !== lang) {
      lang = wanted;
      translatePage();
    }
  } catch {
    if (!failing && last) play("down");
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
  // A link to no section shows the Overview, not "coming soon".
  route = document.querySelector(`[data-route="${CSS.escape(parts[0])}"]`) ? parts[0] : "";
  try {
    routeArg = route === "nodes" || route === "jobs" || route === "admin" || route === "apps" ? decodeURIComponent(parts[1] ?? "") : "";
    appsRow = route === "apps" ? decodeURIComponent(parts[2] ?? "") : "";
  } catch {
    routeArg = parts[1]; // a malformed link: no machine has that ID
    appsRow = "";
  }
  if (route === "apps") $("nav-apps").open = true; // not on each refresh: it can be closed from inside
}

function readRoute() {
  parseRoute();
  window.scrollTo(0, 0);
  const stale = (route === "apps" && !appsData) || (route === "settings" && !settings) || (route === "resources" && !series) || (route === "logs" && !logsData) || (route === "benchmarks" && !benchData) || (route === "admin" && (!adminData || (adminTab() === "build" && !adminCaches))) || (route === "jobs" && !routeArg && !jobsData)
    || (route === "nodes" && routeArg && nodeChart?.id !== routeArg)
    || (route === "jobs" && routeArg && jobData?.id !== routeArg && jobData?.missing !== routeArg);
  if (stale) poll().then(schedule);
  else draw();
}


document.addEventListener("visibilitychange", () => {
  if (!document.hidden) poll().then(schedule);
});
window.addEventListener("hashchange", () => {
  budgetEditing = false; // a new section is always drawn
  readRoute();
});
$("refresh").addEventListener("click", () => poll().then(schedule));
// A click on any link or button (folds have their own sound).
document.addEventListener("click", (event) => {
  const target = event.target.closest("a, button");
  if (target && !target.classList.contains("fold")) play("click");
});
document.addEventListener("change", (event) => {
  if (event.target.matches("select")) play("click");
});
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
// Where fusion-app opens is saved on this machine, by the Master.
$("pref-open").addEventListener("change", (event) => {
  act(`open-${event.target.value}`).catch((error) => alert(error.message));
});
choose("pref-clock", (value) => { hour12 = value === "12"; });
choose("pref-sound", (value) => {
  soundPref = value;
  wakeAudio();
  play("ok"); // a sample of what an alert sounds like
});
$("r-window").addEventListener("change", (event) => {
  windowMin = Number(event.target.value);
  localStorage.setItem("fusion-window", event.target.value);
  draw();
});
$("l-follow").addEventListener("change", () => draw());
$("topo-sort").value = topoSort;
$("topo-sort").addEventListener("change", (event) => {
  topoSort = event.target.value;
  localStorage.setItem("fusion-topo-sort", topoSort);
  topoPos = {}; // a new order lays every machine out again
  saveTopo();
  draw();
});
$("topo-reset").addEventListener("click", () => {
  topoPos = {};
  saveTopo();
  draw();
});
for (const key of ["state", "type", "node", "lnode", "ljob", "lstream"]) {
  $(`f-${key}`).addEventListener("change", (event) => {
    filters[key] = event.target.value;
    draw();
  });
}
for (const id of ["apps-f-node", "apps-f-level", "apps-f-kind"]) $(id).addEventListener("change", () => draw());
// The Applications menu stays as it was left; entering #/apps/… opens it.
$("nav-apps").open = localStorage.getItem("fusion-apps-open") === "1";
$("nav-apps").addEventListener("toggle", () => localStorage.setItem("fusion-apps-open", $("nav-apps").open ? "1" : "0"));
$("unfold-all").addEventListener("click", () => {
  for (const button of document.querySelectorAll(".fold[aria-expanded='false']")) button.click();
});
setInterval(() => {
  drawChrome();
  adminTick();
}, 1000);
// The switch between this dashboard and the Worker's panel on this machine.
fetch("/api/v1/panels", { cache: "no-store" })
  .then((answer) => answer.json())
  .then((panels) => {
    const worker = $("panel-pick").querySelector('option[value="worker"]');
    worker.disabled = !panels.worker;
    if (!panels.worker) worker.title = t("panel_no_worker");
    worker.dataset.href = panels.worker ?? "";
  })
  .catch(() => {});
$("panel-pick").addEventListener("change", (event) => {
  const href = event.target.selectedOptions[0].dataset.href;
  if (href) location.href = href;
  else event.target.value = "master";
});
translatePage();
parseRoute();
poll().then(schedule);
