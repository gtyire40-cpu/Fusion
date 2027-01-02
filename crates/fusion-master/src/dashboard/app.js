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
    cancel_asked: "cancel requested", none_running: "No job is running.", none_queued: "The queue is empty.", queue_more: "And {n} more waiting.",
    queue_since: "waiting {ago}", queue_for: "for {node}", queue_next: "not before {at}", queue_next_day: "not before {at}", queue_choosing: "the Master is choosing a Worker",
    queue_paused: "{node} is paused by its owner or while its programs use the CPU", queue_drained: "{node} is drained", unchosen: "not chosen yet",
    no_lanes: "No job ran in the last 30 minutes.", lanes_legend: "Each row is a machine; each block a job, from start to end. Hover a block, or look at History, to see which.",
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
    f_temp: "Temperature", f_compile: "Compiles units", f_vendor: "Maker", f_freq: "Max. frequency", f_level: "Instruction level", f_gpu: "Graphics card", f_gpu_unused: "Fusion does not use it yet", f_ram_used: "Memory in use",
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
    bn_m_queued: "waiting: {why}", bn_why_paused: "the machine is paused by its owner or while its programs use the CPU", bn_why_drained: "the machine is drained",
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
    r_usage_title: "What each job type uses", col_measured: "Jobs measured", col_cores: "Cores", col_peak: "Most memory", col_advice: "Advice",
    r_usage_note: "Last 30 days. A job sent without --memory holds a whole machine, however little it uses. The advice leaves room over the most memory seen; a job that goes over its limit is stopped. With --cpus auto --memory auto, Fusion sets them by itself and repeats without a limit the job that needs more.",
    r_usage_none: "No job measured yet: Fusion measures the ones that last at least 0.2 s on machines that can limit them.",
    r_adv_whole: "It uses the whole machine: leave it as it is", r_adv_ok: "It already asks for what it needs", r_adv_few: "Few jobs to tell yet: {n} of {of}", r_adv_free: "It leaves CPU free, but there is no CPU limit to compare with",
    r_adv_fit: "{n} at once on your machines, instead of {now}", r_adv_try: "Send it with these limits so several fit at once", r_adv_same: "On the machines connected now, no more would fit at once",
    b_flow_title: "Where the units went", b_workers_title: "Each Worker", b_cache_title: "Shared cache",
    b_reuse_title: "Work already done", col_results: "Results kept", col_reused: "Delivered without running", col_saved: "Time saved", col_hints: "Computed ahead",
    b_reuse_note: "Only job types marked “cacheable”. A type is on trial until enough results are sure: two runs that gave the same. From then on, they are given to others. Those that do not match are not reused. Computed ahead: how many of the last guesses were asked for in time; it stops if few are.",
    b_reuse_none: "No results kept yet. They appear when a job type marked “cacheable” runs.",
    b_saved: "{n} jobs delivered without running them again: about {time} saved.", b_saved_unknown: "{n} jobs delivered without running them again.",
    b_saved_none: "No job has reused a result yet.",
    b_results: "{ok} sure, {one} to confirm", b_hints: "{hits} of {n} used", b_hints_none: "not used",
    b_reuse_ok: "Reusing", b_reuse_wait: "On trial: {ok} of {n}", b_reuse_bad: "{n} do not match", b_reuse_brake: "Guessing stopped",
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
    e_budget: "That budget is not valid", e_offline: "That machine is not connected", e_not_allowed: "That Worker does not let the Master change its budget", budget_none: "Fusion: no budget announced", budget_short: "Fusion up to {v}", fusion_split: "Of that, Fusion {f}, your programs {o}", fusion_none: "Fusion’s own use: not measured there",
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
    st_online: "connected", st_paused: "paused", st_drained: "drained", st_wrong: "not compiling: returned a wrong object", st_offline: "disconnected",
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
    ad_drain: "Drain", ad_undrain: "Let it work", ad_compile_in: "Let it compile again", ad_build_allow: "Allow builds", ad_build_deny: "No builds", ad_test: "Test speed",
    ad_note: "Nickname and note", ad_revoke: "Revoke", ad_forget: "Forget", ad_forgotten: "forgotten, still refused", ad_none: "Nothing yet.",
    ad_s_online: "connected", ad_s_offline: "not connected, seen {ago} ago", ad_s_paused: "paused by its owner or while its programs use the CPU", ad_s_drained: "drained", ad_s_wrong: "left out of compiling: it returned a wrong object",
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
    ad_log_drain: "Drained {name}", ad_log_undrain: "{name} works again", ad_log_compile_out: "{name} left out of compiling: wrong object ({d})", ad_log_compile_in: "{name} compiles again", ad_log_drain_all: "Drained every machine ({d})",
    ad_log_undrain_all: "Every machine works again ({d})", ad_log_build_allow: "{name} may launch builds", ad_log_build_deny: "{name} may no longer launch builds",
    ad_log_revoke: "Revoked {name} ({d} job(s) cancelled)", ad_log_forget: "Forgot {name}", ad_log_note: "Nickname and note of {name}",
    ad_log_backup: "Backup {d}", ad_log_benchmark: "Speed test on {name}",
    ad_c_active: "active", ad_c_used: "used by {name}", ad_c_expired: "expired", ad_c_exhausted: "out of attempts", ad_c_replaced: "replaced",
    ad_c_cancelled: "cancelled", ad_c_approval: ", needs approval",
    e_confirm: "The name typed does not match", e_ttl: "That validity is not allowed", e_alias: "The nickname is too long or has odd characters",
    e_note: "The note is too long or has odd characters", e_no_test: "That machine cannot run the test now", e_request: "The request was not valid",
    ad_tab_machines: "Machines", ad_tab_pair: "Pairing", ad_tab_jobs: "Jobs", ad_tab_build: "Compiling & cache", ad_tab_backups: "Backups", ad_tab_log: "Log",
    ad_discover_title: "Masters on the network", ad_discover_run: "Look for Masters", ad_discover_looking: "Listening for 3 s, or up to 9 if none answers…",
    ad_discover_about: "Listens 3 s, or up to 9 if none answers, for the Masters announced on the local network (mDNS), as fusion worker discover does.",
    ad_discover_none: "No Master found. The Master must run without --no-mdns, and the firewall must allow UDP port 5353.",
    ad_discover_this: "this Master", ad_discover_ports: "node port {n}, code port {c}; CA starts with {ca}", ad_discover_found: "{n} Master(s) found.",
    ad_submit_title: "Queue a job", ad_j_type: "Job type", ad_j_node: "Machine", ad_j_args: "Arguments, one per line", ad_j_timeout: "Time limit (s)",
    ad_j_prio: "Priority", ad_j_retries: "Retries", ad_j_retry_on: "Retry when", ad_j_more: "Limits and requirements (optional)",
    ad_j_fit: "Fusion sets the limits: what jobs of this type really use, so several fit at once. The first ones measure it.",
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
    ad_log_app_check: "Tried {d}", ad_log_app_use: "{d} on {name}", ad_log_app_render: "Render launched: {d}", ad_log_app_sheet: "Sheet launched: {d}", ad_log_accelerate: "Accelerate {d}", ad_log_on: "on", ad_log_off: "off",
    ad_log_cache_clear: "Cache emptied ({d})", ad_log_toolchain_pack: "Compiler packaged ({d})", ad_log_toolchain_remove: "Compiler package removed ({d})",
    nav_apps: "Applications", nav_apps_library: "Application library", nav_apps_detected: "Detected applications",
    app_library_intro: "Only what passed a real check, with when, where and which version. Blender and MPI count the jobs that already ended well.",
    app_detected_intro: "All the applications, games and commands of the machines that share them. «Try it» uses one and tells you what suits it; «Choose» lets you switch it on by hand.",
    app_col_app: "Application",
    app_filter_node: "Machine", app_search: "Search",
    app_col_does: "What Fusion does", app_col_where: "Machines", app_col_status: "Try and choose",
    app_answer_splits: "Shares its work out among your machines", app_answer_helps: "Shares out what it compiles and keeps what was compiled", app_answer_room: "Can make room",
    app_mpi: "Runs one program on several machines at once",
    app_can_game: "It cannot be shared out, but it can go first and, if its machine allows it, at full speed",
    app_can_app: "It cannot be shared out; it can go first when the machine is busy",
    app_can_little: "Nothing by itself: it hardly needs it",
    app_on: "On in {node}: {what}",
    app_acc_on: "Switched on",
    app_acc_off: "Switched off: press «Choose»",
    app_acc_unshared: "Switched off: to choose, its machine has to share its applications",
    app_at: "Installed: {names}",
    app_help_now: "Helping: {names}",
    app_help_none: "None helps yet",
    app_help_could: "Could help: {names}",
    app_help_box: "Tick it in the panel of that machine, under «What it helps with»",
    app_help_own: "Sped up by the machine where you open it",
    app_kind: "Kind",
    app_kind_all: "All",
    app_kind_app: "Programs",
    app_kind_game: "Games",
    app_kind_settings: "System settings",
    app_kind_terminal: "Terminal commands",
    app_shown: "{n} of {all}",
    app_share_offline: "{node}: off, or without connection. What it has shows when it comes back",
    app_share_see: "{node}: Fusion sees its applications but may not open or speed them up from here. Its owner allows it in its panel, under Applications: «See and use them»",
    app_lib_seen: "tried on {date}",
    card_seen_what: "You tried it with Fusion. In «Choose» is what suits it.",
    ck_open_doing: "Opening it on {name}…",
    ck_open_you: "Fusion could not open it by itself: open it on {name} and wait here (2 minutes)",
    ck_intro_choice: "Tick what you want for {app} on {name}. It applies at once, and unticking it leaves everything as it was.",
    ch_good: "Recommended",
    ch_bad: "Not recommended",
    ch_maybe: "Try it to know",
    ch_n_prefer: "Go first, at full speed (FCM)",
    ch_n_files: "Load ahead (Predictive Compute)",
    ch_n_shaders: "Keep the drawing already prepared (FCC)",
    ch_n_room: "Leave the machine free for it",
    ch_n_blender: "Share out the render among your machines",
    ch_n_vscode: "Share out what it compiles and keep it (FCC)",
    ch_n_ahead: "Compile ahead (Predictive Compute)",
    ch_w_prefer_only: "While it is open, the other programs let it through. That machine has no speed setting Fusion can change. When you close it, everything goes back.",
    ch_w_prefer: "While it is open, the other programs let it through and, if the machine is plugged in, it goes at full speed. When you close it, everything goes back.",
    ch_w_files: "Fusion learns which files it reads and has them in memory before you open it.",
    ch_w_shaders: "The graphics card's work already prepared is not thrown away at 1 GB. It counts for that whole machine, from its next session.",
    ch_w_room: "While it is open, that machine takes no new Fusion jobs.",
    ch_w_blender: "Puts the button «Render Animation with Fusion» in Blender. F12 does not change.",
    ch_y_prefer_game: "In games it is what is noticed most.",
    ch_y_prefer_usual: "It usually has cores to spare: it would hardly be noticed.",
    ch_y_prefer_waited: "It waited for a core {p} of the time.",
    ch_y_prefer_on: "It was already on when it was watched: switch it off and try again to know.",
    ch_y_files_on: "It was already on when it was watched: switch it off and try again to know.",
    ch_y_shaders_on: "It was already on when it was watched: switch it off and try again to know.",
    app_held_paused: "{name} (paused)", app_held_drained: "{name} (no new jobs)", app_held_busy: "{name} (in use)",
    ch_y_prefer_calm: "It hardly waited for a core ({p}): it would not be noticed.",
    ch_y_prefer_slow: "That machine was not at full speed.",
    ch_y_prefer_card: "The graphics card worked {p} of the time: it is what sets the pace.",
    ch_y_files_unseen: "It depends on how much it reads.",
    ch_y_files_waited: "The machine stood still {secs} s waiting for the disk.",
    ch_y_files_little: "The machine only stood still {secs} s waiting for the disk: it would not be noticed.",
    ch_y_files_unknown: "That machine does not tell how long it waits for the disk.",
    ch_y_shaders_unseen: "It only helps when that 1 GB is nearly full.",
    ch_y_shaders_full: "There is {size} of {most}: nearly full.",
    ch_y_shaders_fits: "There is {size} of {most}: it fits.",
    ch_y_room_game: "So that nothing gets in the way of the game.",
    ch_y_room_heavy: "It uses quite a few cores.",
    ch_y_room_light: "It uses little: Fusion's jobs fit beside it.",
    ch_y_blender_helped: "Machines helping now: {n}.",
    ch_y_blender_alone: "No machine helps with it yet.",
    ch_y_vscode_compiles: "If you write C or C++.",
    ch_y_vscode_compiled: "It compiled while it was watched.",
    ch_y_vscode_no_compile: "It compiled nothing while it was watched.",
    ch_n_frames: "Keep the frames already made (FCC)", ch_n_framesahead: "Render frames ahead (Predictive Compute)",
    ch_n_limits: "Automatic limits (FCM)", ch_n_results: "Keep the results of your jobs (FCC)", ch_n_jobsahead: "Go ahead in your jobs (Predictive Compute)",
    ch_w_frames: "A frame made again from the same scene comes at once and uses no CPU (254 times faster on the ASUS).",
    ch_w_framesahead: "When you render stretch after stretch of one scene (1–50, then 51–100), the next stretch is made before you ask for it. It may use up to twice the CPU; never on battery.",
    ch_w_limits: "Fusion works out how much CPU and memory each job needs and runs more at once (6 times faster on the ASUS). Off: a job without limits of its own takes a whole machine.",
    ch_w_results: "What was already computed from the same thing is not computed again: it comes at once. Only in the types that can (in a closed box). Off: everything runs again.",
    ch_w_jobsahead: "From your history, what comes next is ready before you ask for it (about 20 times less waiting), in every type whose results can be kept, not only those that ask for it. It may use up to twice the CPU; never on battery.",
    ch_y_frames_nobody: "No machine renders yet.", ch_y_frames_none: "No machine that renders keeps them: tick «Help with Blender» in its panel.",
    ch_y_frames_some: "Some machines that render do not keep them: tick «Help with Blender» in their panel.", ch_y_frames_all: "Every machine that renders keeps them.",
    ch_y_framesahead_stretches: "Only after two renders that follow each other.", ch_y_framesahead_nowhere: "No machine keeps frames: nowhere to put them.",
    ch_y_limits_measured: "", ch_y_results_types: "", ch_y_results_no_types: "None of your machines' types can keep results yet. For one to: tick «Help with Blender» in the panel of a machine with Blender from blender.org, or add a sheet that keeps them.",
    ch_y_jobsahead_cost: "", ch_y_jobsahead_no_types: "None of your machines' types can keep results yet. For one to: tick «Help with Blender» in the panel of a machine with Blender from blender.org, or add a sheet that keeps them.",
    ch_count_machines: "{n} of {total} machines", ch_count_types: "{n} of {total} types",
    ch_g_share: "Among your machines", ch_g_share_what: "what shares out or keeps the work",
    ch_g_here: "On this machine", ch_g_here_what: "while the application is open",
    ch_g_all: "For all your jobs", ch_g_all_what: "goes for all of Fusion, not only this application",
    ch_y_ahead_compiles: "If you write C or C++. It switches on the one above too.",
    ch_y_ahead_compiled: "It compiled while it was watched.",
    ch_y_ahead_no_compile: "It compiled nothing while it was watched.",
    ch_saving: "Asking {name}…",
    ch_slow: "{name} has not answered yet. It will apply when it does.",
    ch_share_no: "Sharing it out among several machines: Fusion does not know how to with this program.",
    ch_share_game: "Sharing it out among several machines: not possible with a game, each frame depends on the one before.",
    ch_permission: "One permission is missing, only once: in the panel of {name}, under Applications, choose «See and use them».",
    ch_panel: "Open that panel",
    dg_disk: "It read {size} from the disk.",
    dg_card: "The graphics card worked {p} of the time.",
    dg_speed: "The machine was set to {speed}.",
    dg_speed_performance: "full speed",
    dg_speed_balanced: "balanced",
    "dg_speed_power-saver": "power saving",
    dg_details: "What was seen",
    app_status_checked: "Tried", app_check_note: "Trying Blender or VS Code uses a sample that comes with Fusion. The others are opened and watched from outside while you use them.",
    app_try: "Try it", app_try_again: "Try it again",
    ck_title: "Trying {app}", ck_intro: "A small sample that comes with Fusion runs on each machine; none of your files are used.",
    ck_found: "Installed on {names}", ck_skip_busy: "{name} is left out: busy for its owner", ck_skip_paused: "{name} is left out: paused by its owner", ck_skip_drained: "{name} is left out: drained",
    ck_queued: "{name}: waiting its turn", ck_running: "{name}: drawing the frame…", ck_completed: "{name} drew it in {time}", ck_failed: "{name} could not: {reason}", ck_cancelled: "{name}: cancelled",
    ck_late: "more than 2 minutes without starting", ck_no_reason: "it gave no reason: see its job",
    ck_cmp_waiting: "Compare the frames", ck_cmp_same: "The frames match", ck_cmp_apart: "The frames match (they differ in {p} of the pixels: each processor rounds its own way)", ck_cmp_differ: "The frames do not match", ck_cmp_versions: "Not compared: each machine has another version. To share out an animation, use the same one", ck_cmp_alone: "Nobody to compare with: only one machine drew it", ck_cmp_none: "Nothing to compare",
    ck_passed: "{app} works. It is in the library.", ck_alone: "{app} works, on one machine: there is nobody to share out with yet.", ck_bad: "{app} did not pass. What failed is marked above.", ck_stopped: "Stopped.",
    ck_again: "Try again", ck_shot: "Frame drawn by {name}",
    ck_intro_compile: "A small C file that comes with Fusion is compiled on each machine that compiles for you, with this Master's compiler; none of your files are used.",
    ck_found_compile: "They compile for you: {names}", ck_cc_queued: "{name}: waiting for the Master's compiler (the first time it is packed)", ck_cc_running: "{name}: compiling…",
    ck_cc_completed: "{name} compiled it in {time}: {version}, object of {size}",
    ck_cc_cmp_waiting: "Compare the object files", ck_cc_cmp_same: "The object files are identical, byte by byte", ck_cc_cmp_differ: "The object files are not the same", ck_cc_cmp_versions: "Not compared: each machine used another compiler", ck_cc_cmp_alone: "Nobody to compare with: only one machine compiled it", ck_cc_cmp_none: "Nothing to compare",
    ck_passed_compile: "Compiling works. It is in the library. In your project folder:",
    ck_intro_room: "Use {app} there as always, doing what you find slow. Fusion looks from outside and, at the end, says what can speed it up. Not for online matches: an anti-cheat may not like it.",
    ck_choose: "On which machine?",
    ck_room_menu: "It is in the menu of {name}", ck_room_open: "Mark it in the panel of {name}, open it there and wait here (2 minutes)", ck_room_opened: "{name} has seen it open",
    ck_room_held: "While it is open, {name} takes no new jobs", ck_room_close: "Close it: {name} takes jobs again about 20 seconds later", ck_room_closed: "Closed: {name} takes jobs again",
    "ck_room_not-open": "In 2 minutes {name} has not seen it open. Is it marked in its panel?", "ck_room_not-closed": "In 2 minutes {name} has not seen it closed: something of it may still be running", ck_room_gone: "{name} is no longer connected",
    ck_room_busy: "in use", ck_room_free: "free", ck_passed_room: "{app} makes room. It is in the library.",
    e_check_old: "That machine's Fusion is from before and cannot watch an application: update it", app_watch: "Try it while you use it",
    ck_seen_title: "Trying {app}", ck_seen_intro: "Use {app} as always, doing what you find slow. Fusion looks from outside, as a system monitor does. Not for online matches: an anti-cheat may not like it.",
    ck_seen_enough: "Enough, show me the diagnosis", ck_seen_now: "Use it as always: {name} is watching it ({time} so far, 10 minutes at most)", ck_seen_over: "Watched for {time}", ck_seen_unmarked: "Its owner unmarked it: the watching ended there",
    ck_seen_close: "Close {app}, or press the button when you have used it enough",
    dg_speeds: "Fusion can speed it up", dg_partly: "Fusion helps it in part", dg_room: "There is nothing to share out here. Below is what can help it on its own machine", dg_unknown: "It could not be known: it has to be used for at least 15 seconds", dg_wait: "Watching…",
    dg_fcm: "Cores (FCM)", dg_fcc: "Not repeating work (FCC)", dg_pc: "Guessing ahead (Predictive Compute)",
    dg_cores: "It uses {cores} of {cpus} cores on average, {peak} at most.", dg_more: "{threads} threads and {memory} of memory, at most.",
    dg_fcm_waits: "{p} of the time it waits for something else (the screen, the graphics card, the disk or the network): more cores would not make it faster.",
    dg_fcm_one: "{p} of the time a single full thread holds it back: neither more cores nor other machines help with that.",
    dg_fcm_full: "{p} of the time it uses nearly all the cores: with more, that part would be shorter; {p} less time at most.", dg_fcm_some: "It has cores to spare.",
    dg_once: "It runs up to {n} {of} at once: that work could be shared out.", dg_once_other: "It runs the same program up to {n} times at once. Fusion does not know that program and does not share it out today.",
    dg_fcc_none: "It runs no other programs: there is nothing to keep.", dg_fcc_never: "It ran {n} programs, and none twice the same: keeping them would have saved nothing.",
    dg_fcc_repeats: "It repeated {r} of {n} programs exactly the same: keeping them would have saved {time} of work at most.", dg_fcc_others: "It repeated {r} of {n} programs exactly the same: {time} of work at most. Fusion does not know how to keep those.",
    dg_pc_none: "There is nothing to guess.", dg_pc_misses: "It would have guessed the next program {r} times of {n}: guessing would waste work.", dg_pc_hits: "It would have guessed the next program {r} times of {n}: it could be done ahead.",
    dg_foot: "It looked {looks} times, every {ms} ms (what lasts less can be missed), and looking took {cost} of one core. These are possibilities: nothing was speeded up.",
    dg_foot_on: "It looked {looks} times, every {ms} ms (what lasts less can be missed), and looking took {cost} of one core. Switched on meanwhile: {on}.",
    dg_hand: "Choose by hand",
    dg_acc_fcc: "VS Code's new terminals compile C and C++ with Fusion. It is the same checkbox as in the library.", dg_acc_pc: "When you save a file, Fusion compiles what it touches before you ask for it. It uses one core more meanwhile.",
    dg_no_terminals: "It compiles, and Fusion can share that out if you ask for it in a terminal: fusion build -- make",
    dg_pc_counts: "Done ahead: {ahead}. Used afterwards: {used}.", dg_pc_waste: "Little of it is used: better switch it off.",
    dg_compare: "Before and now", dg_cmp_before: "Before, with nothing on ({date})", dg_cmp_now: "Now, with {on}", dg_cmp_nothing: "nothing on",
    dg_cmp_cores: "Cores on average", dg_cmp_wait: "Time waiting for a core", dg_cmp_each: "Time for each compiled file", dg_cmp_same: "Repeated programs", dg_cmp_right: "Guessed",
    dg_cmp_worse: "It went worse than before: better switch it off.", dg_cmp_better: "It went better than before.", dg_cmp_even: "No difference worth mentioning.", dg_cmp_note: "It only counts if you did the same both times.",
    app_hand: "Choose", ck_kept: "What was seen on {name}, on {date}.",
    e_app_use: "That machine's owner does not let Fusion use its applications from here", e_check_open: "That machine is already in use for its owner: close what makes room there, wait 20 seconds and try again",
    app_lib_room: "makes room · checked on {date}", card_room_what: "While it is open, its machine takes no new jobs.",
    rn_use: "Use it", rn_see: "See the render ({p})", rn_title: "Share out an animation", rn_go: "Launch",
    rn_text: "Choose a project: the list has the .blend files of your home folder. Its images and textures must be packed inside it.", rn_text_none: "Write the path of the .blend. Its images and textures must be packed inside it.",
    rn_scene: "Project (.blend)", rn_frames: "Frames, for example 1-250 (empty: those of the project)", rn_out: "Save the frames in",
    lib_proven: "Proven by Fusion", lib_proven_intro: "Programs we have already shared out among real machines. This is information: it does not say whether you have them.",
    lib_acc: "Accelerate with Fusion on this machine",
    lib_acc_off_blender: "Ticking it adds a button to Blender's Render menu. F12 stays as it is.", lib_acc_off_vscode: "Ticking it makes VS Code's new terminals compile C and C++ with Fusion: you go on typing make. It adds one line to its settings.",
    lib_acc_on_blender: "On: in Blender, Render menu, «Render Animation with Fusion». If Blender was open, close it and open it again.", lib_acc_on_vscode: "On: open a new terminal in VS Code and compile as always. What was already compiled is reused, and the other machines help when this one cannot cope. If this one is much faster than them, it shows mostly when compiling again; the first time it is slower, as they are sent the compiler.",
    lib_acc_alone_blender: "The button is in Blender, but no machine helps yet: the render would wait.", lib_acc_alone_vscode: "On, but no machine helps yet: everything compiles on this machine.",
    e_acc_home: "This Master does not know its home folder", e_acc_blender: "No Blender settings in this user's folder. Open Blender once and try again (Flatpak's and Snap's do not work yet)", e_acc_vscode: "VS Code was not found in this user's folder. Open it once and try again",
    e_acc_gcc: "This machine has no GCC, and it is the only compiler Fusion shares out", e_acc_terminal: "VS Code's settings already have terminal.integrated.env.linux of yours: Fusion does not touch it", e_acc_settings: "VS Code's settings file cannot be understood: it is left as it is", e_acc_changed: "Fusion's line in VS Code's settings was changed by hand: take it away there (terminal.integrated.env.linux)",
    lib_help_on: "Helping now: {names}", lib_help_none: "No connected machine helps with this yet.", lib_help_here: "Open this machine's panel",
    lib_help_blender: "To have {names} help too, its owner ticks «Help with Blender» in that machine's panel.", lib_help_compile: "To have {names} help too, its owner ticks «Help compiling» in that machine's panel.",
    lib_yours: "Checked on your machines", lib_sheets: "Your data sheets",
    lib_name_blender: "Blender", lib_name_ray: "Ray", lib_name_mpi: "MPI", lib_name_vscode: "C and C++ (also from VS Code)", lib_name_video: "Video with FFmpeg", lib_name_zstd: "Compressing with zstd",
    card_ray_what: "Shares out the tasks of a Python script that uses Ray, without changing it (fusion ray run).",
    card_ray_needs: "The same version of Python and Ray on each Worker, a job type for it, and Workers that can run private networks. It takes one whole Worker per node.",
    card_ray_limits: "It does not share out a script that does not use Ray. Without the Ray web page: there is no network to the outside.",
    card_ray_validated: "Tested on the ASUS, the X280 and the T410 (December 2026, Ray 2.61): the right result, also with the X280's Wi-Fi off for a minute halfway.",
    card_video_what: "Splits a video into pieces, processes them on several Workers and joins them (fusion type run, with a data sheet).",
    card_video_needs: "FFmpeg on each Worker, and a data sheet authorised by the owner of each one. It runs in the sandbox, without network.",
    card_video_limits: "The data sheet format is on trial: it may change in another version. The video editor you use does not change: it is a separate job.",
    card_video_validated: "Tested on 24-12-2026 between the T410 and the IdeaPad: one video in 8 pieces.",
    card_zstd_what: "Compresses a large file in blocks on several Workers and joins them into a single one (fusion type run, with a data sheet).",
    card_zstd_needs: "zstd on each Worker, and a data sheet authorised by the owner of each one. It runs in the sandbox, without network.",
    card_zstd_limits: "The data sheet format is on trial: it may change in another version. With small files, sending them can take longer than compressing them.",
    card_zstd_validated: "Tested on 25-12-2026 between the T410 and the IdeaPad: 1 GiB in 64 blocks, with a Worker killed halfway, came back whole and identical.",
    sh_intro: "The sheets kept in this Master (fusion type import): what each one asks for, and which machines have that same one, authorised by their owner.",
    sh_asks: "It asks for: {list}", sh_same: "With this same sheet: {names}", sh_other: "Another sheet with the same name (they do not work on this one): {names}",
    sh_nobody: "No connected machine has this sheet. Its owner authorises it on each machine, with this same file:", sh_file: "Download {name}.json", sh_program: "PROGRAM",
    sh_k_input: "a file or folder of this machine", sh_k_input_end: "a file or folder of this machine (*{end})", sh_k_integer: "a number from {min} to {max}", sh_k_choice: "one of: {of}", sh_k_text: "a text of up to {max}: letters, numbers and . _ -",
    sh_launch: "Launch", sh_see: "See it ({p})", sh_title: "Launch {name}", sh_text: "Paths of this machine, whole or from ~/. A folder stands for the files right in it. Nothing is overwritten.", sh_per: "Numbers per piece (empty: automatic)",
    sh_out_folder: "New folder for the results", sh_out_file: "New file for the result",
    sh_doing: "Running {name}", sh_about: "Each machine does some of the pieces. You can close this window: the batch goes on.",
    sh_copying: "Copying the files of {name}…", sh_queued: "{name}: {n} pieces queued", sh_machine: "{name} did {n}", sh_machine_now: "{name} has done {n} and works on another…",
    sh_save: "Join them in {out}", sh_saved: "Joined in {out}", sh_count: "{done} of {n} pieces", sh_cancelled: "Batch cancelled.", sh_done: "Done: {n} pieces in {time}. The result is in {out}",
    e_sheet_unknown: "That sheet is no longer kept in this Master", e_sheet_value: "Fill in every value the sheet asks for", e_sheet_busy: "A sheet is already running",
    rn_doing: "Drawing the animation", rn_about: "Each machine draws some of the frames. You can close this window: the render goes on.",
    rn_scene_now: "Checking {scene} with Blender…", rn_scene_ok: "{scene} is ready · frames: {n}", rn_machine_now: "{name} is drawing · done: {n}", rn_machine: "{name} · done: {n}",
    rn_save: "Save them all in {out}", rn_saved: "Saved in {out}", rn_count: "{done} of {n} frames", rn_left: "about {time} left", rn_done: "Done: {n} frames in {time}.", rn_failed: "It could not be finished: {why}", rn_cancelled: "Render cancelled.", ck_lost: "This page can no longer follow it, but the batch goes on; {why}", rn_stop: "Cancel the job",
    e_render_path: "Write the whole path, from / or from ~/", e_render_scene: "That .blend does not exist on this machine", e_render_frames: "Write the frames like this: 1-250", e_render_out: "That folder already exists: choose another, nothing is overwritten", e_render_write: "Nothing can be written in that folder: choose another",
    e_render_busy: "A render is already under way", e_render_blender: "Checking the project needs Blender on this machine, and it was not found. From a terminal: fusion render --blender PATH",
    e_check_app: "Fusion has no check for that application", e_check_busy: "A check is already under way", e_check_none: "No connected machine has it set up", e_check_held: "The machines that have it take no jobs now: busy, paused or drained", app_status_redo: "Check again: the version changed",
    app_share_off: "{node}: does not share its applications", app_share_old: "{node}: update it to see its applications", app_share_waiting: "{node}: waiting for its list",
    app_busy: "{node}: busy for its owner, it takes no new jobs",
    app_manual: "Job types set up by hand ({n})", app_omitted: "There are {n} more types not shown: the list shows at most 100, with names of up to 128 characters.",
    app_none_detected: "No application to show.",
    app_lib_works: "Works", app_lib_checked: "{version} · checked on {date}", app_lib_failed: "failed on {date}: {reason}", app_lib_last_ok: "last good: {version} on {date}",
    app_lib_redo: "check again: it has {now}, checked {version}", app_lib_missing: "does not have it", app_lib_unchecked: "{now} · not checked",
    app_lib_empty: "Nothing has passed a check yet. An application enters when it does, on at least one machine.", app_lib_go: "Check one in Detected applications",
    app_lib_how: "How it works",
    card_needs: "What it needs", card_limits: "What it does not do", card_validated: "Validation",
    card_blender_what: "Shares out the frames of an animation among Workers (fusion render).",
    card_blender_needs: "Blender on each Worker, and «Help with Blender» ticked in its panel (or a blender-render job type that uses the blender adapter). It runs in the sandbox, without network.",
    card_blender_limits: "It shares out by frames: one frame is never split among machines. The scene is checked, with Blender, on the machine that launches the command before it is sent.",
    card_blender_validated: "Tested on real machines (ASUS, X280 and T410, December 2026, Blender 4.5 LTS): a project shared out among two machines, and a Worker cut halfway without lost or repeated frames. Frames from different processors are compared with a tolerance (PSNR of at least 60 dB), not byte for byte.",
    card_mpi_what: "Runs the processes of an MPI program in a private network among Workers (fusion mpi run).",
    card_mpi_needs: "Open MPI on each Worker, a job type that uses the mpi adapter, and a Worker that can run private networks.",
    card_mpi_limits: "If a member falls, fusion mpi run stops the group but does not start it again (without checkpoints it would start from scratch). Starting again is for templates with \"restart\".",
    card_mpi_validated: "Tested between the ASUS and the X280 over Wi-Fi (Open MPI 4.1.6) and between the ASUS and the T410 (18-12-2026, unpublished program).",
    card_vscode_what: "Compiles a C or C++ project on several Workers at once (fusion build -- make -j8), each unit with this Master's compiler.",
    card_vscode_needs: "GCC on this Master, and Workers with «Help compiling» ticked in their panel, or started with --compile-units (they need bubblewrap). VS Code is only needed on your machine.",
    card_vscode_limits: "Only GCC for now. Linking, and units with options that must stay here, are done locally.",
    card_vscode_validated: "Tested on 25-12-2026 between the T410 and the IdeaPad with the ASUS's GCC 16.2.0: the same object file, byte by byte, on both.",
    e_args: "Too many arguments (64 at most)",
  },
  es: {
    skip: "Saltar al contenido", master: "Master",
    j_running_title: "En marcha", j_queue_title: "Cola", j_lanes_title: "Quién corrió qué (últimos 30 min)", j_stats_title: "Últimos 30 minutos",
    j_history_title: "Historial", back_jobs: "Todos los trabajos", jd_summary_title: "Resumen", jd_resources_title: "Recursos", jd_logs_title: "Salida",
    col_job: "Trabajo", col_priority: "Prioridad", col_time: "Tiempo / máximo", col_asked: "CPU y memoria", col_state: "Estado", col_type: "Tipo",
    col_ended: "Terminó", col_duration: "Duración", col_attempts: "Intentos", col_exit: "Salida",
    prio_low: "baja", prio_normal: "normal", prio_high: "alta", frozen: "congelado (le quitó el sitio uno de más prioridad)",
    cancel_asked: "cancelación pedida", none_running: "No hay ningún trabajo en marcha.", none_queued: "La cola está vacía.", queue_more: "Y {n} más esperando.",
    queue_since: "esperando {ago}", queue_for: "para {node}", queue_next: "no antes de las {at}", queue_next_day: "no antes del {at}", queue_choosing: "el Master está eligiendo un Worker",
    queue_paused: "{node} está pausado por su dueño o mientras sus programas usan la CPU", queue_drained: "{node} está drenado", unchosen: "sin elegir todavía",
    no_lanes: "Ningún trabajo corrió en los últimos 30 minutos.", lanes_legend: "Cada fila es un equipo; cada bloque, un trabajo de principio a fin. Pasa el ratón por un bloque, o mira el Historial, para ver cuál.",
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
    f_temp: "Temperatura", f_compile: "Compila unidades", f_vendor: "Fabricante", f_freq: "Frecuencia máx.", f_level: "Nivel de instrucciones", f_gpu: "Gráfica", f_gpu_unused: "Fusion aún no la usa", f_ram_used: "Memoria en uso",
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
    bn_m_queued: "esperando: {why}", bn_why_paused: "el equipo está pausado por su dueño o mientras sus programas usan la CPU", bn_why_drained: "el equipo está drenado",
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
    r_usage_title: "Lo que usa cada tipo de trabajo", col_measured: "Trabajos medidos", col_cores: "Núcleos", col_peak: "Más memoria", col_advice: "Consejo",
    r_usage_note: "Últimos 30 días. Un trabajo enviado sin --memory ocupa un equipo entero, aunque use poco. El consejo deja margen sobre la mayor memoria vista; un trabajo que pasa de su límite se corta. Con --cpus auto --memory auto, Fusion los pone solo y repite sin límite el que necesite más.",
    r_usage_none: "Aún no hay trabajos medidos: Fusion mide los que duran al menos 0,2 s en equipos que pueden limitarlos.",
    r_adv_whole: "Usa el equipo entero: déjalo como está", r_adv_ok: "Ya pide lo que necesita", r_adv_few: "Aún hay pocos para saberlo: {n} de {of}", r_adv_free: "Deja CPU libre, pero no hay límite de CPU con que comparar",
    r_adv_fit: "{n} a la vez en tus equipos, en vez de {now}", r_adv_try: "Envíalo con estos límites para que quepan varios a la vez", r_adv_same: "En los equipos conectados ahora no cabrían más a la vez",
    b_flow_title: "A dónde fueron las unidades", b_workers_title: "Cada Worker", b_cache_title: "Caché compartida",
    b_reuse_title: "Trabajo ya hecho", col_results: "Resultados guardados", col_reused: "Entregados sin ejecutar", col_saved: "Tiempo ahorrado", col_hints: "Adelantados",
    b_reuse_note: "Solo los tipos de trabajo marcados como «cacheable». Un tipo está a prueba hasta tener bastantes resultados seguros: dos ejecuciones que han dado lo mismo. Desde entonces se entregan a otros. Los que no coinciden no se reutilizan. Adelantados: cuántos de los últimos cálculos hechos por adelantado se pidieron a tiempo; si son pocos, se para.",
    b_reuse_none: "Aún no hay resultados guardados. Aparecen al ejecutar un tipo de trabajo marcado como «cacheable».",
    b_saved: "{n} trabajos entregados sin volver a ejecutarlos: unos {time} ahorrados.", b_saved_unknown: "{n} trabajos entregados sin volver a ejecutarlos.",
    b_saved_none: "Ningún trabajo ha reutilizado un resultado todavía.",
    b_results: "{ok} seguros, {one} por confirmar", b_hints: "{hits} de {n} usados", b_hints_none: "sin usar",
    b_reuse_ok: "Reutilizando", b_reuse_wait: "A prueba: {ok} de {n}", b_reuse_bad: "{n} no coinciden", b_reuse_brake: "Adelanto parado",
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
    e_budget: "Ese presupuesto no vale", e_offline: "Ese equipo no está conectado", e_not_allowed: "Ese Worker no deja que el Master cambie su presupuesto", budget_none: "Fusion: sin presupuesto anunciado", budget_short: "Fusion hasta {v}", fusion_split: "De ello, Fusion {f}, tus programas {o}", fusion_none: "Uso propio de Fusion: allí no se mide",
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
    st_online: "conectado", st_paused: "en pausa", st_drained: "drenado", st_wrong: "sin compilar: devolvió un objeto malo", st_offline: "desconectado",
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
    ad_drain: "Drenar", ad_undrain: "Dejar trabajar", ad_compile_in: "Dejar que vuelva a compilar", ad_build_allow: "Permitir builds", ad_build_deny: "Quitar builds", ad_test: "Probar rendimiento",
    ad_note: "Apodo y nota", ad_revoke: "Revocar", ad_forget: "Olvidar", ad_forgotten: "olvidado, sigue rechazado", ad_none: "Nada todavía.",
    ad_s_online: "conectado", ad_s_offline: "desconectado, visto hace {ago}", ad_s_paused: "pausado por su dueño o mientras sus programas usan la CPU", ad_s_drained: "drenado", ad_s_wrong: "apartado de compilar: devolvió un objeto malo",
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
    ad_log_drain: "{name} drenado", ad_log_undrain: "{name} vuelve a trabajar", ad_log_compile_out: "{name} apartado de compilar: objeto malo ({d})", ad_log_compile_in: "{name} vuelve a compilar", ad_log_drain_all: "Todos los equipos drenados ({d})",
    ad_log_undrain_all: "Todos los equipos vuelven a trabajar ({d})", ad_log_build_allow: "{name} puede lanzar builds", ad_log_build_deny: "{name} ya no puede lanzar builds",
    ad_log_revoke: "{name} revocado ({d} trabajo(s) cancelados)", ad_log_forget: "{name} olvidado", ad_log_note: "Apodo y nota de {name}",
    ad_log_backup: "Copia {d}", ad_log_benchmark: "Prueba de rendimiento en {name}",
    ad_c_active: "activo", ad_c_used: "usado por {name}", ad_c_expired: "caducado", ad_c_exhausted: "sin intentos", ad_c_replaced: "reemplazado",
    ad_c_cancelled: "cancelado", ad_c_approval: ", con aprobación",
    e_confirm: "El nombre escrito no coincide", e_ttl: "Esa validez no se permite", e_alias: "El apodo es demasiado largo o tiene caracteres raros",
    e_note: "La nota es demasiado larga o tiene caracteres raros", e_no_test: "Ese equipo no puede hacer la prueba ahora", e_request: "La petición no era válida",
    ad_tab_machines: "Equipos", ad_tab_pair: "Emparejar", ad_tab_jobs: "Trabajos", ad_tab_build: "Compilación y caché", ad_tab_backups: "Copias", ad_tab_log: "Registro",
    ad_discover_title: "Masters en la red", ad_discover_run: "Buscar Masters", ad_discover_looking: "Escuchando 3 s, o hasta 9 si no contesta ninguno…",
    ad_discover_about: "Escucha 3 s, o hasta 9 si no contesta ninguno, los Masters que se anuncian en la red local (mDNS), como fusion worker discover.",
    ad_discover_none: "No se encontró ningún Master. Tiene que estar en marcha sin --no-mdns y el cortafuegos tiene que dejar pasar el puerto UDP 5353.",
    ad_discover_this: "este Master", ad_discover_ports: "puerto de nodos {n}, puerto de códigos {c}; la CA empieza por {ca}", ad_discover_found: "{n} Master(s) encontrado(s).",
    ad_submit_title: "Poner un trabajo en cola", ad_j_type: "Tipo de trabajo", ad_j_node: "Equipo", ad_j_args: "Argumentos, uno por línea", ad_j_timeout: "Tiempo máximo (s)",
    ad_j_prio: "Prioridad", ad_j_retries: "Reintentos", ad_j_retry_on: "Reintentar si", ad_j_more: "Límites y requisitos (opcional)",
    ad_j_fit: "Fusion pone los límites: lo que usan de verdad los trabajos de este tipo, para que quepan varios a la vez. Los primeros lo miden.",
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
    ad_log_app_check: "Probada {d}", ad_log_app_use: "{d} en {name}", ad_log_app_render: "Render lanzado: {d}", ad_log_app_sheet: "Ficha lanzada: {d}", ad_log_accelerate: "Acelerar {d}", ad_log_on: "encendido", ad_log_off: "apagado",
    ad_log_cache_clear: "Caché vaciada ({d})", ad_log_toolchain_pack: "Compilador empaquetado ({d})", ad_log_toolchain_remove: "Paquete de compilador quitado ({d})",
    nav_apps: "Aplicaciones", nav_apps_library: "Biblioteca de aplicaciones", nav_apps_detected: "Aplicaciones detectadas",
    app_library_intro: "Solo lo que ha pasado una prueba de verdad, con fecha, equipo y versión. Blender y MPI cuentan los trabajos que ya terminaron bien.",
    app_detected_intro: "Todas las aplicaciones, juegos y programas de terminal de los equipos que los comparten. «Probar» la usa y te dice qué le va bien; «Elegir» te deja encenderlo a mano.",
    app_col_app: "Aplicación",
    app_filter_node: "Equipo", app_search: "Buscar",
    app_col_does: "Qué hace Fusion", app_col_where: "Equipos", app_col_status: "Probar y elegir",
    app_answer_splits: "Reparte su trabajo entre tus equipos", app_answer_helps: "Reparte lo que compila y guarda lo ya compilado", app_answer_room: "Puede hacer sitio",
    app_mpi: "Ejecuta un programa en varios equipos a la vez",
    app_can_game: "No se puede repartir, pero puede ir por delante y, si su equipo lo permite, a toda velocidad",
    app_can_app: "No se puede repartir; puede ir por delante cuando el equipo está ocupado",
    app_can_little: "Nada por sí solo: apenas lo necesita",
    app_on: "Encendido en {node}: {what}",
    app_acc_on: "Encendido",
    app_acc_off: "Apagado: pulsa «Elegir»",
    app_acc_unshared: "Apagado: para elegir, su equipo tiene que compartir sus aplicaciones",
    app_at: "Instalada: {names}",
    app_help_now: "Ayudan: {names}",
    app_help_none: "Todavía no ayuda ninguno",
    app_help_could: "Podrían ayudar: {names}",
    app_help_box: "Se marca en el panel de ese equipo, en «Con qué ayuda»",
    app_help_own: "La acelera el equipo donde la abras",
    app_kind: "Tipo",
    app_kind_all: "Todas",
    app_kind_app: "Programas",
    app_kind_game: "Juegos",
    app_kind_settings: "Ajustes del sistema",
    app_kind_terminal: "Programas de terminal",
    app_shown: "{n} de {all}",
    app_share_offline: "{node}: apagado o sin conexión. Lo que tiene saldrá cuando vuelva",
    app_share_see: "{node}: Fusion ve sus aplicaciones, pero no puede abrirlas ni acelerarlas desde aquí. Lo permite su dueño en su panel, en Aplicaciones: «Verlas y usarlas»",
    app_lib_seen: "probada el {date}",
    card_seen_what: "La probaste con Fusion. En «Elegir» está lo que le va bien.",
    ck_open_doing: "Abriéndola en {name}…",
    ck_open_you: "Fusion no ha podido abrirla sola: ábrela tú en {name} y espera aquí (2 minutos)",
    ck_intro_choice: "Marca lo que quieras para {app} en {name}. Se aplica al momento, y al desmarcarlo todo queda como estaba.",
    ch_good: "Recomendado",
    ch_bad: "No recomendado",
    ch_maybe: "Pruébala para saberlo",
    ch_n_prefer: "Ir por delante y a toda velocidad (FCM)",
    ch_n_files: "Cargar por adelantado (Predictive Compute)",
    ch_n_shaders: "Guardar los gráficos ya preparados (FCC)",
    ch_n_room: "Dejarle el equipo libre",
    ch_n_blender: "Repartir el render entre tus equipos",
    ch_n_vscode: "Repartir lo que compila y guardarlo (FCC)",
    ch_n_ahead: "Compilar por adelantado (Predictive Compute)",
    ch_w_prefer_only: "Mientras está abierta, los demás programas le ceden el paso. Ese equipo no tiene un ajuste de velocidad que Fusion pueda cambiar. Al cerrarla, todo vuelve como estaba.",
    ch_w_prefer: "Mientras está abierta, los demás programas le ceden el paso y, si el equipo está enchufado, va a toda velocidad. Al cerrarla, todo vuelve como estaba.",
    ch_w_files: "Fusion aprende qué archivos lee y los tiene en memoria antes de que la abras.",
    ch_w_shaders: "Lo que ya se preparó para la gráfica no se tira al llegar a 1 GB. Vale para todo ese equipo, desde su próxima sesión.",
    ch_w_room: "Mientras está abierta, ese equipo no recibe trabajos nuevos de Fusion.",
    ch_w_blender: "Pone en Blender el botón «Renderizar animación con Fusion». F12 no cambia.",
    ch_y_prefer_game: "En juegos es lo que más se nota.",
    ch_y_prefer_usual: "Normalmente le sobran núcleos: apenas se notaría.",
    ch_y_prefer_waited: "Ha esperado un núcleo el {p} del tiempo.",
    ch_y_prefer_on: "Ya estaba encendida cuando se miró: apágala y prueba otra vez para saberlo.",
    ch_y_files_on: "Ya estaba encendida cuando se miró: apágala y prueba otra vez para saberlo.",
    ch_y_shaders_on: "Ya estaba encendida cuando se miró: apágala y prueba otra vez para saberlo.",
    app_held_paused: "{name} (en pausa)", app_held_drained: "{name} (sin trabajos nuevos)", app_held_busy: "{name} (en uso)",
    ch_y_prefer_calm: "Casi no ha esperado un núcleo ({p}): no se notaría.",
    ch_y_prefer_slow: "Ese equipo no iba a toda velocidad.",
    ch_y_prefer_card: "La gráfica ha trabajado el {p} del tiempo: es ella la que marca el ritmo.",
    ch_y_files_unseen: "Depende de cuánto lea.",
    ch_y_files_waited: "El equipo ha estado {secs} s parado esperando al disco.",
    ch_y_files_little: "El equipo solo ha estado {secs} s parado esperando al disco: no se notaría.",
    ch_y_files_unknown: "Ese equipo no dice cuánto espera al disco.",
    ch_y_shaders_unseen: "Solo sirve cuando ese 1 GB está casi lleno.",
    ch_y_shaders_full: "Hay {size} de {most}: casi lleno.",
    ch_y_shaders_fits: "Hay {size} de {most}: cabe de sobra.",
    ch_y_room_game: "Para que nada estorbe al juego.",
    ch_y_room_heavy: "Usa bastantes núcleos.",
    ch_y_room_light: "Usa poco: los trabajos de Fusion caben a su lado.",
    ch_y_blender_helped: "Equipos que ayudan ahora: {n}.",
    ch_y_blender_alone: "Todavía no ayuda ningún equipo.",
    ch_y_vscode_compiles: "Si programas en C o C++.",
    ch_y_vscode_compiled: "Ha compilado mientras la miraba.",
    ch_y_vscode_no_compile: "No ha compilado nada mientras la miraba.",
    ch_n_frames: "Guardar los fotogramas ya hechos (FCC)", ch_n_framesahead: "Adelantar fotogramas (Predictive Compute)",
    ch_n_limits: "Límites automáticos (FCM)", ch_n_results: "Guardar resultados de tus trabajos (FCC)", ch_n_jobsahead: "Adelantarse en tus trabajos (Predictive Compute)",
    ch_w_frames: "Un fotograma repetido con la misma escena sale al momento y sin gastar CPU (254 veces más rápido en el ASUS).",
    ch_w_framesahead: "Si renderizas por tramos seguidos de una escena (1–50, luego 51–100), tiene el siguiente tramo hecho antes de pedirlo. Puede gastar hasta el doble de CPU; con batería, nunca.",
    ch_w_limits: "Fusion calcula cuánta CPU y memoria necesita cada trabajo y mete más a la vez (6 veces más rápido en el ASUS). Apagado: un trabajo sin límites propios se lleva un equipo entero.",
    ch_w_results: "Lo que ya se calculó con lo mismo no se vuelve a calcular: sale al momento. Solo en los tipos que pueden (con caja cerrada). Apagado: todo se calcula otra vez.",
    ch_w_jobsahead: "Por tu historial, tiene hecho lo siguiente antes de que lo pidas (unas 20 veces menos de espera), en todos los tipos que guardan resultados, no solo en los que lo piden. Puede gastar hasta el doble de CPU; con batería, nunca.",
    ch_y_frames_nobody: "Todavía no renderiza ningún equipo.", ch_y_frames_none: "Ningún equipo que renderiza los guarda: marca «Ayudar con Blender» en su panel.",
    ch_y_frames_some: "Algún equipo que renderiza no los guarda: marca «Ayudar con Blender» en su panel.", ch_y_frames_all: "Todos los equipos que renderizan los guardan.",
    ch_y_framesahead_stretches: "Solo tras dos renders seguidos.", ch_y_framesahead_nowhere: "Ningún equipo guarda fotogramas: no habría dónde dejarlos.",
    ch_y_limits_measured: "", ch_y_results_types: "", ch_y_results_no_types: "Ningún tipo de tus equipos puede guardar resultados todavía. Para que uno pueda: marca «Ayudar con Blender» en el panel de un equipo con el Blender de blender.org, o añade una ficha que los guarde.",
    ch_y_jobsahead_cost: "", ch_y_jobsahead_no_types: "Ningún tipo de tus equipos puede guardar resultados todavía. Para que uno pueda: marca «Ayudar con Blender» en el panel de un equipo con el Blender de blender.org, o añade una ficha que los guarde.",
    ch_count_machines: "{n} de {total} equipos", ch_count_types: "{n} de {total} tipos",
    ch_g_share: "Entre tus equipos", ch_g_share_what: "lo que reparte o guarda el trabajo",
    ch_g_here: "En este equipo", ch_g_here_what: "mientras la aplicación está abierta",
    ch_g_all: "Para todos tus trabajos", ch_g_all_what: "vale para todo Fusion, no solo para esta aplicación",
    ch_y_ahead_compiles: "Si programas en C o C++. Enciende también la de arriba.",
    ch_y_ahead_compiled: "Ha compilado mientras la miraba.",
    ch_y_ahead_no_compile: "No ha compilado nada mientras la miraba.",
    ch_saving: "Pidiéndoselo a {name}…",
    ch_slow: "{name} no ha contestado todavía. Se aplicará cuando lo haga.",
    ch_share_no: "Repartirla entre varios equipos: con este programa Fusion no sabe.",
    ch_share_game: "Repartirlo entre varios equipos: con un juego no se puede, cada imagen depende de la anterior.",
    ch_permission: "Falta un permiso, solo una vez: en el panel de {name}, en Aplicaciones, elige «Verlas y usarlas».",
    ch_panel: "Abrir ese panel",
    dg_disk: "Ha leído {size} del disco.",
    dg_card: "La gráfica ha trabajado el {p} del tiempo.",
    dg_speed: "El equipo estaba en modo {speed}.",
    dg_speed_performance: "máxima velocidad",
    dg_speed_balanced: "equilibrado",
    "dg_speed_power-saver": "ahorro de energía",
    dg_details: "Lo que se ha visto",
    app_status_checked: "Probada", app_check_note: "Probar Blender o VS Code usa una muestra que viene con Fusion. Las demás se abren y se miran desde fuera mientras las usas.",
    app_try: "Probar", app_try_again: "Probar otra vez",
    ck_title: "Probando {app}", ck_intro: "En cada equipo se ejecuta una muestra pequeña que viene con Fusion; no se usa ningún archivo tuyo.",
    ck_found: "Está instalada en {names}", ck_skip_busy: "{name} se queda fuera: lo está usando su dueño", ck_skip_paused: "{name} se queda fuera: su dueño lo ha pausado", ck_skip_drained: "{name} se queda fuera: está apartado",
    ck_queued: "{name}: esperando su turno", ck_running: "{name}: dibujando el fotograma…", ck_completed: "{name} lo ha dibujado en {time}", ck_failed: "{name} no ha podido: {reason}", ck_cancelled: "{name}: cancelado",
    ck_late: "más de 2 minutos sin empezar", ck_no_reason: "no ha dicho por qué: mira su trabajo",
    ck_cmp_waiting: "Comparar los fotogramas", ck_cmp_same: "Los fotogramas coinciden", ck_cmp_apart: "Los fotogramas coinciden (cambian en {p} de los píxeles: cada procesador redondea a su manera)", ck_cmp_differ: "Los fotogramas no coinciden", ck_cmp_versions: "Sin comparar: cada equipo tiene otra versión. Para repartir una animación, usa la misma", ck_cmp_alone: "Sin nadie con quien comparar: solo lo ha dibujado un equipo", ck_cmp_none: "Nada que comparar",
    ck_passed: "{app} funciona. Ya está en la Biblioteca.", ck_alone: "{app} funciona, en un equipo: todavía no hay nadie con quien repartir.", ck_bad: "{app} no ha pasado la prueba. Arriba está marcado lo que ha fallado.", ck_stopped: "Parada.",
    ck_again: "Repetir la prueba", ck_shot: "Fotograma dibujado por {name}",
    ck_intro_compile: "En cada equipo que compila para ti se compila un archivo C pequeño que viene con Fusion, con el compilador de este Master; no se usa ningún archivo tuyo.",
    ck_found_compile: "Compilan para ti: {names}", ck_cc_queued: "{name}: esperando el compilador del Master (la primera vez se empaqueta)", ck_cc_running: "{name}: compilando…",
    ck_cc_completed: "{name} lo ha compilado en {time}: {version}, objeto de {size}",
    ck_cc_cmp_waiting: "Comparar los archivos objeto", ck_cc_cmp_same: "Los archivos objeto son idénticos, byte a byte", ck_cc_cmp_differ: "Los archivos objeto no son iguales", ck_cc_cmp_versions: "Sin comparar: cada equipo ha usado otro compilador", ck_cc_cmp_alone: "Sin nadie con quien comparar: solo lo ha compilado un equipo", ck_cc_cmp_none: "Nada que comparar",
    ck_passed_compile: "Compilar funciona. Ya está en la Biblioteca. En la carpeta de tu proyecto:",
    ck_intro_room: "Usa {app} en ese equipo como siempre, haciendo lo que se te hace lento. Fusion mira desde fuera y, al acabar, te dice qué la puede acelerar. No lo hagas en partidas en línea: a un antitrampas puede no gustarle.",
    ck_choose: "¿En qué equipo?",
    ck_room_menu: "Está en el menú de {name}", ck_room_open: "Márcala en el panel de {name}, ábrela allí y espera aquí (2 minutos)", ck_room_opened: "{name} la ha visto abierta",
    ck_room_held: "Mientras está abierta, {name} no recibe trabajos nuevos", ck_room_close: "Ciérrala: {name} vuelve a recibir trabajos unos 20 segundos después", ck_room_closed: "Cerrada: {name} vuelve a recibir trabajos",
    "ck_room_not-open": "En 2 minutos {name} no la ha visto abierta. ¿Está marcada en su panel?", "ck_room_not-closed": "En 2 minutos {name} no la ha visto cerrada: puede que quede algo suyo en marcha", ck_room_gone: "{name} ya no está conectado",
    ck_room_busy: "en uso", ck_room_free: "libre", ck_passed_room: "{app} hace sitio. Ya está en la Biblioteca.",
    e_check_old: "El Fusion de ese equipo es de antes y no sabe observar una aplicación: actualízalo", app_watch: "Probarla mientras la usas",
    ck_seen_title: "Probando {app}", ck_seen_intro: "Usa {app} como siempre, haciendo lo que se te hace lento. Fusion mira desde fuera, como un monitor del sistema. No lo hagas en partidas en línea: a un antitrampas puede no gustarle.",
    ck_seen_enough: "Ya está, enséñame el diagnóstico", ck_seen_now: "Úsala como siempre: {name} la está observando (lleva {time}, 10 minutos como mucho)", ck_seen_over: "Observada durante {time}", ck_seen_unmarked: "Su dueño la ha desmarcado: ahí ha acabado la observación",
    ck_seen_close: "Cierra {app}, o pulsa el botón cuando la hayas usado bastante",
    dg_speeds: "Fusion la puede acelerar", dg_partly: "Fusion la ayuda en parte", dg_room: "Aquí no hay trabajo que repartir. Abajo está lo que puede ayudarla en su propio equipo", dg_unknown: "No se ha podido saber: hay que usarla al menos 15 segundos", dg_wait: "Observando…",
    dg_fcm: "Núcleos (FCM)", dg_fcc: "No repetir trabajo (FCC)", dg_pc: "Adelantarse (Predictive Compute)",
    dg_cores: "Usa {cores} de {cpus} núcleos de media, {peak} como mucho.", dg_more: "{threads} hilos y {memory} de memoria, como mucho.",
    dg_fcm_waits: "El {p} del tiempo espera a otra cosa (la pantalla, la gráfica, el disco o la red): con más núcleos no iría más rápido.",
    dg_fcm_one: "El {p} del tiempo la frena un solo hilo lleno: ni más núcleos ni otros equipos ayudan con eso.",
    dg_fcm_full: "El {p} del tiempo usa casi todos los núcleos: con más, esa parte duraría menos; un {p} menos de tiempo como mucho.", dg_fcm_some: "Le sobran núcleos.",
    dg_once: "Ejecuta hasta {n} {of} a la vez: ese trabajo se podría repartir.", dg_once_other: "Ejecuta el mismo programa hasta {n} veces a la vez. Fusion no conoce ese programa y hoy no lo reparte.",
    dg_fcc_none: "No ejecuta otros programas: no hay nada que guardar.", dg_fcc_never: "Ha ejecutado {n} programas y ninguno dos veces igual: guardarlos no habría ahorrado nada.",
    dg_fcc_repeats: "Ha repetido {r} de {n} programas exactamente igual: guardarlos habría ahorrado {time} de trabajo como mucho.", dg_fcc_others: "Ha repetido {r} de {n} programas exactamente igual: {time} de trabajo como mucho. Fusion no sabe guardar esos.",
    dg_pc_none: "No hay nada que adivinar.", dg_pc_misses: "Habría acertado el programa siguiente {r} veces de {n}: adelantarse gastaría trabajo en balde.", dg_pc_hits: "Habría acertado el programa siguiente {r} veces de {n}: se podría adelantar.",
    dg_foot: "Ha mirado {looks} veces, cada {ms} ms (lo que dura menos se le puede escapar), y mirar ha costado un {cost} de un núcleo. Son posibilidades: no se ha acelerado nada.",
    dg_foot_on: "Ha mirado {looks} veces, cada {ms} ms (lo que dura menos se le puede escapar), y mirar ha costado un {cost} de un núcleo. Encendido mientras tanto: {on}.",
    dg_hand: "Elegir a mano",
    dg_acc_fcc: "Los terminales nuevos de VS Code compilan C y C++ con Fusion. Es la misma casilla que la de la Biblioteca.", dg_acc_pc: "Al guardar un archivo, Fusion compila lo que toca antes de que lo pidas. Mientras tanto gasta un núcleo más.",
    dg_no_terminals: "Compila, y eso Fusion lo puede repartir si se lo pides en un terminal: fusion build -- make",
    dg_pc_counts: "Adelantados: {ahead}. Usados después: {used}.", dg_pc_waste: "Se usa poco de lo que adelanta: mejor apagarlo.",
    dg_compare: "Antes y ahora", dg_cmp_before: "Antes, sin nada encendido ({date})", dg_cmp_now: "Ahora, con {on}", dg_cmp_nothing: "nada encendido",
    dg_cmp_cores: "Núcleos de media", dg_cmp_wait: "Tiempo esperando un núcleo", dg_cmp_each: "Tiempo por archivo compilado", dg_cmp_same: "Programas repetidos", dg_cmp_right: "Acertados",
    dg_cmp_worse: "Ha ido peor que antes: mejor apagarlo.", dg_cmp_better: "Ha ido mejor que antes.", dg_cmp_even: "Sin diferencia que merezca la pena.", dg_cmp_note: "Solo vale si has hecho lo mismo las dos veces.",
    app_hand: "Elegir", ck_kept: "Lo que se vio en {name}, el {date}.",
    e_app_use: "El dueño de ese equipo no deja que Fusion use sus aplicaciones desde aquí", e_check_open: "Ese equipo ya está en uso por su dueño: cierra lo que hace sitio allí, espera 20 segundos y repite",
    app_lib_room: "hace sitio · comprobada el {date}", card_room_what: "Mientras está abierta, su equipo no recibe trabajos nuevos.",
    rn_use: "Usar", rn_see: "Ver el render ({p})", rn_title: "Repartir una animación", rn_go: "Lanzar",
    rn_text: "Elige un proyecto: en la lista están los .blend de tu carpeta personal. Sus imágenes y texturas tienen que ir empaquetadas dentro.", rn_text_none: "Escribe la ruta del .blend. Sus imágenes y texturas tienen que ir empaquetadas dentro.",
    rn_scene: "Proyecto (.blend)", rn_frames: "Fotogramas, por ejemplo 1-250 (vacío: los del proyecto)", rn_out: "Guardar los fotogramas en",
    lib_proven: "Probadas por Fusion", lib_proven_intro: "Programas que ya hemos repartido entre equipos de verdad. Es información: no dice si tú los tienes.",
    lib_acc: "Acelerar con Fusion en este equipo",
    lib_acc_off_blender: "Al marcarla, Blender gana un botón en su menú Render. F12 sigue igual.", lib_acc_off_vscode: "Al marcarla, los terminales nuevos de VS Code compilan C y C++ con Fusion: tú sigues escribiendo make. Añade una línea a sus ajustes.",
    lib_acc_on_blender: "Puesto: en Blender, menú Render, «Renderizar animación con Fusion». Si Blender estaba abierto, ciérralo y vuelve a abrirlo.", lib_acc_on_vscode: "Puesto: abre un terminal nuevo en VS Code y compila como siempre. Lo ya compilado se reutiliza, y los otros equipos ayudan cuando este no da abasto. Si este es mucho más rápido que ellos, se nota sobre todo al volver a compilar; la primera vez tarda más, porque se les envía el compilador.",
    lib_acc_alone_blender: "El botón está en Blender, pero todavía no ayuda ningún equipo: el render se quedaría esperando.", lib_acc_alone_vscode: "Puesto, pero todavía no ayuda ningún equipo: todo se compila en este.",
    e_acc_home: "Este Master no sabe cuál es su carpeta personal", e_acc_blender: "No hay ajustes de Blender en la carpeta de este usuario. Abre Blender una vez y repite (el de Flatpak y el de Snap aún no sirven)", e_acc_vscode: "No encuentro VS Code en la carpeta de este usuario. Ábrelo una vez y repite",
    e_acc_gcc: "Este equipo no tiene GCC, y es el único compilador que Fusion reparte", e_acc_terminal: "Los ajustes de VS Code ya tienen un terminal.integrated.env.linux tuyo: Fusion no lo toca", e_acc_settings: "No entiendo el archivo de ajustes de VS Code: se deja como está", e_acc_changed: "Alguien ha cambiado a mano la línea de Fusion en los ajustes de VS Code: quítala allí (terminal.integrated.env.linux)",
    lib_help_on: "Ayudan ahora: {names}", lib_help_none: "Ningún equipo conectado ayuda todavía con esto.", lib_help_here: "Abrir el panel de este equipo",
    lib_help_blender: "Para que ayude también {names}, su dueño marca «Ayudar con Blender» en el panel de ese equipo.", lib_help_compile: "Para que ayude también {names}, su dueño marca «Ayudar a compilar» en el panel de ese equipo.",
    lib_yours: "Probadas en tus equipos", lib_sheets: "Tus fichas",
    lib_name_blender: "Blender", lib_name_ray: "Ray", lib_name_mpi: "MPI", lib_name_vscode: "C y C++ (también desde VS Code)", lib_name_video: "Vídeo con FFmpeg", lib_name_zstd: "Comprimir con zstd",
    card_ray_what: "Reparte las tareas de un script de Python que usa Ray, sin cambiarlo (fusion ray run).",
    card_ray_needs: "La misma versión de Python y de Ray en cada Worker, un tipo de trabajo para él y Workers que puedan usar redes privadas. Ocupa un Worker entero por nodo.",
    card_ray_limits: "No reparte un script que no use Ray. Sin la página web de Ray: no hay red hacia fuera.",
    card_ray_validated: "Probado en el ASUS, el X280 y el T410 (diciembre de 2026, Ray 2.61): resultado correcto, también con el Wi-Fi del X280 apagado un minuto a mitad.",
    card_video_what: "Parte un vídeo en trozos, los procesa en varios Workers y los une (fusion type run, con una ficha).",
    card_video_needs: "FFmpeg en cada Worker y una ficha autorizada por el dueño de cada uno. Se ejecuta en caja y sin red.",
    card_video_limits: "El formato de las fichas está en pruebas: puede cambiar en otra versión. No cambia tu editor de vídeo: es un trabajo aparte.",
    card_video_validated: "Probado el 24-12-2026 entre el T410 y el IdeaPad: un vídeo en 8 trozos.",
    card_zstd_what: "Comprime un archivo grande por bloques en varios Workers y los une en uno solo (fusion type run, con una ficha).",
    card_zstd_needs: "zstd en cada Worker y una ficha autorizada por el dueño de cada uno. Se ejecuta en caja y sin red.",
    card_zstd_limits: "El formato de las fichas está en pruebas: puede cambiar en otra versión. Con archivos pequeños, enviarlos puede tardar más que comprimirlos.",
    card_zstd_validated: "Probado el 25-12-2026 entre el T410 y el IdeaPad: 1 GiB en 64 bloques, con un Worker parado a la fuerza a mitad, volvió entero e idéntico.",
    sh_intro: "Las fichas guardadas en este Master (fusion type import): qué pide cada una, y qué equipos tienen esa misma, autorizada por su dueño.",
    sh_asks: "Pide: {list}", sh_same: "Con esta misma ficha: {names}", sh_other: "Otra ficha con el mismo nombre (no trabajan en esta): {names}",
    sh_nobody: "Ningún equipo conectado tiene esta ficha. Su dueño la autoriza en cada equipo, con este mismo archivo:", sh_file: "Descargar {name}.json", sh_program: "PROGRAMA",
    sh_k_input: "un archivo o carpeta de este equipo", sh_k_input_end: "un archivo o carpeta de este equipo (*{end})", sh_k_integer: "un número de {min} a {max}", sh_k_choice: "uno de: {of}", sh_k_text: "un texto de hasta {max}: letras, números y . _ -",
    sh_launch: "Lanzar", sh_see: "Verlo ({p})", sh_title: "Lanzar {name}", sh_text: "Rutas de este equipo, enteras o desde ~/. Una carpeta vale por los archivos que tiene justo dentro. No se pisa nada.", sh_per: "Números por trozo (vacío: automático)",
    sh_out_folder: "Carpeta nueva para los resultados", sh_out_file: "Archivo nuevo para el resultado",
    sh_doing: "Ejecutando {name}", sh_about: "Cada equipo hace una parte de los trozos. Puedes cerrar esta ventana: el lote sigue.",
    sh_copying: "Copiando los archivos de {name}…", sh_queued: "{name}: {n} trozos en cola", sh_machine: "{name} ha hecho {n}", sh_machine_now: "{name} lleva {n} y trabaja en otro…",
    sh_save: "Unirlos en {out}", sh_saved: "Unidos en {out}", sh_count: "{done} de {n} trozos", sh_cancelled: "Lote cancelado.", sh_done: "Listo: {n} trozos en {time}. El resultado está en {out}",
    e_sheet_unknown: "Esa ficha ya no está guardada en este Master", e_sheet_value: "Rellena todos los valores que pide la ficha", e_sheet_busy: "Ya hay una ficha en marcha",
    rn_doing: "Dibujando la animación", rn_about: "Cada equipo dibuja una parte de los fotogramas. Puedes cerrar esta ventana: el render sigue.",
    rn_scene_now: "Revisando {scene} con Blender…", rn_scene_ok: "{scene} está lista · fotogramas: {n}", rn_machine_now: "{name} está dibujando · hechos: {n}", rn_machine: "{name} · hechos: {n}",
    rn_save: "Guardarlos todos en {out}", rn_saved: "Guardados en {out}", rn_count: "{done} de {n} fotogramas", rn_left: "quedan unos {time}", rn_done: "Listo: {n} fotogramas en {time}.", rn_failed: "No se ha podido acabar: {why}", rn_cancelled: "Render cancelado.", ck_lost: "Ya no se puede seguir desde aquí, pero el lote sigue; {why}", rn_stop: "Cancelar el trabajo",
    e_render_path: "Escribe la ruta entera, desde / o desde ~/", e_render_scene: "Ese .blend no existe en este equipo", e_render_frames: "Escribe los fotogramas así: 1-250", e_render_out: "Esa carpeta ya existe: elige otra, no se pisa nada", e_render_write: "No se puede escribir en esa carpeta: elige otra",
    e_render_busy: "Ya hay un render en marcha", e_render_blender: "Revisar el proyecto necesita Blender en este equipo, y no lo he encontrado. Desde un terminal: fusion render --blender RUTA",
    e_check_app: "Fusion no tiene prueba para esa aplicación", e_check_busy: "Ya hay una prueba en marcha", e_check_none: "Ningún equipo conectado la tiene preparada", e_check_held: "Los equipos que la tienen no aceptan trabajos ahora: en uso, pausados o apartados", app_status_redo: "Hay que repetirla: cambió la versión",
    app_share_off: "{node}: no comparte sus aplicaciones", app_share_old: "{node}: actualízalo para ver sus aplicaciones", app_share_waiting: "{node}: esperando su lista",
    app_busy: "{node}: ocupado por su dueño, no recibe trabajos nuevos",
    app_manual: "Tipos de trabajo configurados a mano ({n})", app_omitted: "Hay {n} tipos más que no se muestran: la lista enseña como mucho 100, con nombres de hasta 128 caracteres.",
    app_none_detected: "No hay ninguna aplicación que mostrar.",
    app_lib_works: "Funciona", app_lib_checked: "{version} · comprobada el {date}", app_lib_failed: "falló el {date}: {reason}", app_lib_last_ok: "última vez bien: {version} el {date}",
    app_lib_redo: "hay que repetirla: tiene {now}, se comprobó {version}", app_lib_missing: "no la tiene", app_lib_unchecked: "{now} · sin probar",
    app_lib_empty: "Todavía no ha pasado ninguna prueba. Una aplicación entra al pasarla en al menos un equipo.", app_lib_go: "Probar una en Aplicaciones detectadas",
    app_lib_how: "Cómo funciona",
    card_needs: "Qué necesita", card_limits: "Qué no hace", card_validated: "Estado de validación",
    card_blender_what: "Reparte los fotogramas de una animación entre Workers (fusion render).",
    card_blender_needs: "Blender en cada Worker y «Ayudar con Blender» marcado en su panel (o un tipo blender-render que use el adaptador blender). Se ejecuta en caja y sin red.",
    card_blender_limits: "Reparte por fotogramas: un fotograma nunca se divide entre equipos. La escena se revisa, con Blender, en el equipo que lanza la orden antes de enviarla.",
    card_blender_validated: "Probado en equipos reales (ASUS, X280 y T410, diciembre de 2026, Blender 4.5 LTS): un proyecto repartido entre dos equipos y un Worker cortado a mitad sin fotogramas perdidos ni repetidos. Los fotogramas de procesadores distintos se comparan con tolerancia (PSNR de al menos 60 dB), no byte a byte.",
    card_mpi_what: "Ejecuta los procesos de un programa MPI en una red privada entre Workers (fusion mpi run).",
    card_mpi_needs: "Open MPI en cada Worker, un tipo que use el adaptador mpi y un Worker que pueda usar redes privadas.",
    card_mpi_limits: "Si cae un miembro, fusion mpi run para el grupo pero no lo vuelve a lanzar (sin puntos de control, empezaría de cero). Volver a lanzarlo es de las plantillas con \"restart\".",
    card_mpi_validated: "Probado entre el ASUS y el X280 por Wi-Fi (Open MPI 4.1.6) y entre el ASUS y el T410 (18-12-2026, programa sin publicar).",
    card_vscode_what: "Compila un proyecto C o C++ en varios Workers a la vez (fusion build -- make -j8), cada unidad con el compilador de este Master.",
    card_vscode_needs: "GCC en este Master, y Workers con «Ayudar a compilar» marcado en su panel, o arrancados con --compile-units (necesitan bubblewrap). VS Code solo hace falta en tu equipo.",
    card_vscode_limits: "Por ahora solo GCC. El enlazado, y las unidades con opciones que tienen que quedarse aquí, se hacen en local.",
    card_vscode_validated: "Probado el 25-12-2026 entre el T410 y el IdeaPad con el GCC 16.2.0 del ASUS: el mismo archivo objeto, byte a byte, en los dos.",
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
let usageData = null; // last good /api/v1/usage
let usageMs = 0; // when it was asked for
let reuseData = null; // last good /api/v1/reuse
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
    let sound = null, ended = null;
    for (const [id, state] of now.nodes) {
      const before = heard.nodes.get(id);
      if (state === "online" && before !== "online") sound = "join";
      if (state === "offline" && before === "online") sound = "leave";
    }
    // The events are the latest changes, so a state not heard before is new.
    for (const [id, state] of now.jobs) {
      if (heard.jobs.get(id) === state) continue;
      if (state === "completed") { sound ??= "ok"; ended ??= "ok"; }
      if (ENDED_BAD.includes(state)) sound = ended = "bad";
    }
    if (sound) play(sound);
    if (ended) penguin(ended === "ok");
  }
  heard = now;
}

const $ = (id) => document.getElementById(id);

// The opening animation: on opening and on coming from the other panel, not on a reload.
if (performance.getEntriesByType("navigation")[0]?.type !== "navigate") $("splash").remove();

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
  if (node.wrong_objects) return { key: "st_wrong", cls: "warn" };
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
  let last = range.value;
  const show = () => {
    const v = Number(range.value);
    box.style.setProperty("--budget", `${(v / capacity) * 100}%`);
    tip.textContent = `Fusion ${text(v)}`;
    range.setAttribute("aria-valuetext", text(v));
  };
  range.addEventListener("input", () => {
    budgetEditing = true;
    box.classList.add("editing");
    show();
  });
  // The finger was scrolling the page: the browser had already moved the mark
  // when it touched, and still sends "change" after this. Put it back.
  range.addEventListener("pointercancel", () => {
    range.value = last;
    show();
    box.classList.remove("editing");
    held = false;
    if (!sending) budgetEditing = false;
  });
  range.addEventListener("change", async () => {
    if (range.value === last) return;
    last = range.value;
    const v = Number(last);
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
  slide(used, `use ${kind} ${label}`, Math.min(100, (use / capacity) * 100));
  box.append(used);
  if (fusion != null) {
    box.classList.add("split");
    const own = el("span", "bar-fusion");
    own.style.setProperty("--use", `${Math.min(100, (Math.min(fusion, use) / capacity) * 100)}%`);
    slide(own, `own ${kind} ${label}`, Math.min(100, (Math.min(fusion, use) / capacity) * 100));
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

// FCM: what each job type used, and the limits that let several run at once.
function drawUsage(data, types) {
  const ready = workers(data).filter((node) => node.state === "online" && node.budget);
  $("r-usage-rows").replaceChildren(...(types.length ? types.map((type) => {
    const row = el("tr"), name = el("th", "", type.type), advice = el("td");
    row.dataset.key = type.type;
    name.scope = "row";
    if (type.advice) {
      const mib = type.advice.memory_bytes / 2 ** 20;
      const fits = ready.reduce((sum, node) => sum + Math.floor(Math.min(
        node.budget.cpu_millicores / 1000 / type.advice.cpus, node.budget.memory_bytes / type.advice.memory_bytes)), 0);
      advice.append(el("code", "", `--cpus ${type.advice.cpus} --memory ${mib >= 1024 ? `${mib / 1024}G` : `${mib}M`}`),
        el("div", "muted", ready.length === 0 ? t("r_adv_try") : fits > ready.length ? t("r_adv_fit", { n: num(fits), now: num(ready.length) }) : t("r_adv_same")));
    } else {
      advice.className = "muted";
      advice.textContent = type.whole ? t("r_adv_whole") : type.unasked === 0 ? t("r_adv_ok")
        : type.jobs < type.needed ? t("r_adv_few", { n: num(type.jobs), of: num(type.needed) }) : t("r_adv_free");
    }
    row.append(name, el("td", "num r", num(type.jobs)), el("td", "num r", type.mean_ms < 10000 ? `${num(type.mean_ms / 1000, 1)} s` : span(type.mean_ms)),
      el("td", "num r", num(type.cores, 1)), el("td", "num r", bytes(type.peak_bytes)), advice);
    return row;
  }) : [(() => {
    const row = el("tr"), cell = el("td", "muted", t("r_usage_none"));
    cell.colSpan = 6;
    row.append(cell);
    return row;
  })()]));
  arrive($("r-usage-rows"), "r-usage-rows");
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
  if (reuseData) drawReuse(reuseData.types);
}

// FCC and Predictive Compute, per job type.
function drawReuse(types) {
  const reused = types.reduce((sum, type) => sum + type.reused, 0);
  const saved = types.reduce((sum, type) => sum + type.saved_ms, 0);
  $("b-saved").hidden = types.length === 0;
  const line = t(reused === 0 ? "b_saved_none" : saved > 0 ? "b_saved" : "b_saved_unknown", { n: num(reused), time: span(saved) });
  if ($("b-saved").textContent !== line) $("b-saved").textContent = line; // a live region: only when it changes
  $("b-reuse-rows").replaceChildren(...(types.length ? types.map((type) => {
    const row = el("tr");
    row.dataset.key = type.type;
    const name = el("th", "", type.type);
    name.scope = "row";
    const [state, cls] = type.disputed > 0 ? [t("b_reuse_bad", { n: num(type.disputed) }), "bad"]
      : type.braked ? [t("b_reuse_brake"), "warn"]
      : type.confirmed >= type.needed ? [t("b_reuse_ok"), "ok"]
      : [t("b_reuse_wait", { ok: num(type.confirmed), n: num(type.needed) }), "muted"];
    row.append(name,
      el("td", "num r", t("b_results", { ok: num(type.confirmed), one: num(type.unconfirmed) })),
      el("td", "num r", num(type.reused)),
      el("td", "num r", type.saved_ms > 0 ? span(type.saved_ms) : t("no_data")),
      el("td", "num", type.hints > 0 ? t("b_hints", { hits: num(type.hits), n: num(type.hints) }) : t("b_hints_none")),
      el("td"));
    row.lastChild.append(el("span", `badge ${cls}`, state));
    return row;
  }) : [(() => {
    const row = el("tr"), cell = el("td", "muted", t("b_reuse_none"));
    cell.colSpan = 6;
    row.append(cell);
    return row;
  })()]));
  arrive($("b-reuse-rows"), "b-reuse-rows");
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
  $("bn-head").replaceChildren(...(data.runs.length ? [head] : [])); // headings over nothing say nothing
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
  if (!data.runs.length) {
    const none = el("tr");
    none.append(el("td", "muted", t("bn_none")));
    $("bn-rows").append(none);
  }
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
    for (const f of fields) {
      field(f.key, f.label, f.value, f.max);
      if (f.attrs) Object.assign(inputs[f.key], f.attrs);
      if (!f.list) continue;
      const list = el("datalist");
      list.id = `mg-d-${f.key}-list`;
      list.append(...f.list.map((value) => { const option = el("option"); option.value = value; return option; }));
      inputs[f.key].setAttribute("list", list.id);
      parts.push(list);
    }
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
  if (node.wrong_objects) parts.push(t("ad_s_wrong"));
  if (node.jobs_running) parts.push(t("ad_s_running", { n: num(node.jobs_running) }));
  const cell = el("td", node.state !== "online" || node.wrong_objects ? "bad" : node.drained || node.paused ? "no" : "yes", parts.join(", "));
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
  if (node.wrong_objects) {
    const back = iconButton("i-refresh", t("ad_compile_in"));
    back.addEventListener("click", () => run(back, "compile-in", { node: id }, () => t("ad_log_compile_in", { name })));
    buttons.push(back);
  }
  for (const [i, button] of buttons.entries()) button.dataset.focus = `${i}:${id}`;
  const box = el("div", "mg-acts");
  box.append(...buttons);
  const cell = el("td");
  cell.append(box);
  return cell;
}

const LOG_ICONS = { code: "i-key", "code-cancel": "i-cross", approve: "i-check", reject: "i-cross", drain: "i-tap", undrain: "i-play", "compile-out": "i-ban", "compile-in": "i-refresh",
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

// With Fusion's limits nobody types them.
function fitLimits() {
  for (const id of ["mg-j-cpus", "mg-j-mem"]) $(id).disabled = $("mg-j-fit").checked;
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
  fitLimits();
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

// «blender true», «steam-620 prefer false»: said as the page calls them.
function logDetail({ action, detail }) {
  if (action !== "accelerate" && action !== "app-use") return detail;
  const words = detail.split(" "), on = t(words.pop() === "true" ? "ad_log_on" : "ad_log_off"), key = words.pop();
  const what = t(`ch_n_${key}`);
  return `${words.length ? `${words.join(" ")}: ` : ""}${what}: ${on}`;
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
    item.append(time, mark, el("p", "", t(`ad_log_${entry.action.replaceAll("-", "_")}`, { name: entry.node_name ?? "?", d: logDetail(entry) })));
    return item;
  })));

  if (focused) document.querySelector(`[data-focus="${CSS.escape(focused)}"]`)?.focus();
}

$("mg-new").addEventListener("click", () => {
  const ttl = Number($("mg-ttl").value);
  run($("mg-new"), "code", { ttl_secs: ttl, approval: $("mg-approval").checked }, () => t("ad_done_code", { min: num(ttl / 60) }));
});
$("mg-j-type").addEventListener("change", () => adminData && drawJobForm(adminData));
$("mg-j-fit").addEventListener("change", fitLimits);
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
      auto_limits: $("mg-j-fit").checked,
      cpu_millicores: $("mg-j-cpus").disabled ? 0 : number("mg-j-cpus", 1000), memory_mib: $("mg-j-mem").disabled ? 0 : number("mg-j-mem"),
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
  const now = el("span");
  now.append("");
  box.replaceChildren(now, el("span", "sep", " / "), el("span", "of", of == null ? "?" : num(of, digits)));
  count(now, id, value, digits);
}

// The number inside a figure, moving to its new value; whole things also light up.
function count(box, key, value, digits = 0) {
  if (!box.firstChild) box.append("");
  tally(box.firstChild, key, value, (v) => num(v, digits), digits === 0);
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
  count($("running-figure"), "running", data.jobs.running);
  $("running-note").textContent = history.length < 2 ? t("history_starts")
    : t("last_span", { span: span(history.at(-1).ms - history[0].ms) });
  $("running-spark").replaceChildren(spark(history.map((s) => s.jobs_running)));
  count($("queued-figure"), "queued", data.jobs.queued);
  $("queued-note").textContent = data.jobs.queued ? t("waiting") : t("none_waiting");
  $("queued-spark").replaceChildren(spark(history.map((s) => s.jobs_queued)));
  count($("units-figure"), "units", data.units_in_flight);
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

// A machine has just been heard: its beat travels to the Master.
function heartbeat(beat, g) {
  const run = move(beat, [{ strokeDashoffset: -100 }, { strokeDashoffset: 4 }], { duration: 640, easing: "steps(20)" });
  if (run) run.onfinish = () => beat.remove();
  else beat.remove();
  move(g.querySelector(".dot"), [{ r: "9px" }, { r: "6px" }], { duration: 480, easing: "steps(6)" });
}

// A machine came or went: its screen turns on, or shrinks to a line and stays dim.
function powered(g, on) {
  const screen = g.querySelector("use");
  move(screen, on ? [{ transform: "scaleY(0.04)", opacity: 1 }, { transform: "scaleY(0.04)", offset: 0.3 }, { transform: "none" }]
    : [{ transform: "none" }, { transform: "scaleY(0.04)", offset: 0.6 }, { transform: "scale(0, 0.04)", offset: 0.8 }, { transform: "none", opacity: 0 }, { opacity: 1 }], { duration: on ? 420 : 700 });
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
  const news = []; // what happened since the last drawing, told once the map is in place
  // shortcut: one arc of up to about eight machines; a grid is needed past that.
  all.forEach((node, i) => {
    const angle = (Math.PI * (i + 1)) / (all.length + 1);
    const [x, y] = topoPos[node.id] ?? [home[0] - 250 * Math.cos(angle), home[1] + 150 * Math.sin(angle) + 30];
    const st = status(node);
    const active = node.state === "online" && (node.units_in_flight > 0 || node.jobs_running > 0);
    const kind = node.state !== "online" ? "down" : st.cls === "warn" && st.key !== "st_wrong" ? "paused" : active ? "busy" : "idle";
    if (kind === "busy") links.append(svg("line", { class: "link link-busy-glow", "data-id": node.id, x1: mx, y1: my, x2: x, y2: y }));
    const line = (cls) => svg("line", { class: `link ${cls}`, "data-id": node.id, x1: mx, y1: my, x2: x, y2: y, pathLength: 100 });
    links.append(svg("line", { class: `link link-${kind}`, "data-id": node.id, x1: mx, y1: my, x2: x, y2: y }));
    if (kind === "busy") {
      // Work going out and results coming back, faster the more it carries.
      const pace = `${[2400, 1600, 1100, 800][Math.min(3, Math.floor(Math.log2(1 + node.units_in_flight + node.jobs_running) / 1.5))]}ms`;
      for (const way of ["link-out", "link-back"]) {
        const pulses = line(way);
        pulses.style.setProperty("--pace", pace);
        links.append(pulses);
      }
    }
    const g = machine("i-laptop", `node-${st.cls}`, 64);
    g.setAttribute("transform", `translate(${x.toFixed(1)} ${y.toFixed(1)})`);
    const cpu = cpuUsed(node);
    const extra = node.tag ? 20 : 0;
    g.append(svg("circle", { class: "dot", cx: -6 - node.short.length * 5, cy: 51, r: 6 }), svg("text", { y: 56 }, node.short));
    if (node.tag) g.append(svg("text", { class: "sub", y: 78 }, node.tag));
    g.append(svg("text", { class: "sub", y: 78 + extra }, cpu ? t("cpu_pct", { pct: num(cpu.pct) }) : t("cpu_unknown")));
    // Two lines: in one, it reaches the machine next to it.
    if (active) t("busy", { units: node.units_in_flight, jobs: node.jobs_running }).split(", ")
      .forEach((text, i) => g.append(svg("text", { class: "sub", y: 98 + extra + i * 20 }, text)));
    const before = lit.get(`node ${node.id}`);
    lit.set(`node ${node.id}`, { state: node.state, seen: node.last_seen_ms });
    if (before && node.state === "online" && node.last_seen_ms !== before.seen) {
      const beat = line("link-beat");
      links.append(beat);
      news.push(() => heartbeat(beat, g));
    }
    if (before && before.state !== node.state) news.push(() => powered(g, node.state === "online"));
    if (active) g.classList.add("at-work");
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
  if (nodes.querySelector(".at-work")) master.classList.add("at-work");
  $("topology").replaceChildren(box);
  for (const tell of news) tell();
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
    if (event.state === "running") dot.classList.add("is-live");
    item.append(time, dot, text);
    item.dataset.key = `${event.job_id} ${event.state}`;
    return item;
  }));
  arrive(list, "events");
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
    row.dataset.key = job.id;
    return row;
  }));
  arrive($("j-running"), "j-running");
}

function whyWaiting(job, data) {
  if (job.not_before_ms && job.not_before_ms > data.now_ms) {
    const at = new Date(job.not_before_ms), today = at.toDateString() === new Date(data.now_ms).toDateString();
    const time = { hour: "2-digit", minute: "2-digit", hour12, ...(job.not_before_ms - data.now_ms < 60000 ? { second: "2-digit" } : {}) };
    return t(today ? "queue_next" : "queue_next_day", { at: at.toLocaleString(lang, today ? time : { day: "numeric", month: "short", ...time }) });
  }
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
    item.dataset.key = job.id;
    return item;
  }));
  const more = data.queued_total - data.queued.length;
  if (more > 0) $("j-queue").append(el("li", "muted", t("queue_more", { n: more })));
  arrive($("j-queue"), "j-queue");
}

// Drawn before its page was open it has no width yet; and a phone turns.
let lanesDrawn = null;
new ResizeObserver(() => requestAnimationFrame(() => lanesDrawn && lanesDrawn.wide !== $("j-lanes").clientWidth && drawLanes(lanesDrawn.data))).observe($("j-lanes"));

function drawLanes(data) {
  const box = $("j-lanes");
  lanesDrawn = { data, wide: box.clientWidth };
  $("j-lanes-legend").textContent = t("lanes_legend");
  if (data.lanes.length === 0) return box.replaceChildren(el("p", "muted pad", t("no_lanes")));
  const names = [...new Map(data.lanes.map((job) => [job.node_id, machineName(job)])).entries()];
  // Drawn at its real width: on a phone all of it is seen, up to now.
  const W = lanesDrawn.wide || 700, label = Math.min(120, W * 0.27), fits = Math.floor(label / 9);
  const lane = 34, H = names.length * lane + 24, from = data.now_ms - data.window_ms;
  const x = (ms) => label + ((Math.max(ms, from) - from) / data.window_ms) * (W - label - 8);
  const chart = svg("svg", { class: "lanes", viewBox: `0 0 ${W} ${H}`, role: "img", "aria-label": t("lane_label") });
  names.forEach(([id, name], i) => {
    const y = i * lane;
    chart.append(svg("line", { class: "lane-rule", x1: label, x2: W - 8, y1: y + lane, y2: y + lane }),
      svg("text", { class: "lane-name", x: 4, y: y + lane / 2 + 6 }, name.length > fits ? `${name.slice(0, fits - 1)}…` : name));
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
    row.dataset.key = `${job.id} ${job.state}`;
    return row;
  }));
  arrive($("j-history"), `j-history ${filters.state} ${filters.type} ${filters.node}`);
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
  // A terminal still writing shows its cursor.
  if (job.state === "running") out.append(Object.assign(el("span", "cursor"), { ariaHidden: "true" }));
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
const compileText = (node) => !node.compile ? t("no_data") : node.wrong_objects ? t("compile_no")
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
  if (hw?.cpu?.level) fact(hwList, "f_level", hw.cpu.level);
  // C12: only shown, so nobody expects Fusion to use them.
  for (const gpu of hw?.gpus ?? []) {
    const memory = gpu.memory_bytes ? `, ${bytes(gpu.memory_bytes)}` : "";
    fact(hwList, "f_gpu", `${gpu.vendor} ${gpu.name}${memory}. ${t("f_gpu_unused")}`);
  }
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

// ---- Applications: what passed a check, and what each machine's menu has ----

const appsTab = () => routeArg === "detected" ? "detected" : "library";
const appDate = (ms) => new Date(ms).toLocaleDateString(lang, { dateStyle: "short" });
const appLabel = (node) => node.alias || node.name;
const appKind = (app) => ["game", "settings", "terminal"].includes(app.category) ? app.category : "app";
const techNames = (keys) => keys.map((key) => t(`ch_n_${key}`)).join(" · ");

function appDoes(app, data, label) {
  const td = el("td"), line = (text, look = "apps-note muted") => td.append(el("span", look, text));
  const kind = appKind(app);
  line(t(app.id === "mpi" ? "app_mpi" : app.known ? `app_answer_${app.answer}` : { game: "app_can_game", app: "app_can_app" }[kind] ?? "app_can_little"), "apps-does");
  if (app.id in data.accelerate) line(t(data.accelerate[app.id] ? "app_acc_on" : app.menu ? "app_acc_off" : "app_acc_unshared"), data.accelerate[app.id] ? "apps-note state-ok" : "apps-note muted");
  for (const [node, keys] of Object.entries(app.on)) {
    line(t("app_on", { node: label(node), what: techNames(keys) }), "apps-note state-ok");
    td.lastChild.append(" ", ...keys.map((key) => techArt(key, true)));
  }
  return td;
}

// One that helps, but would take nothing now, says why.
const held = (node) => node && ["paused", "drained", "busy"].find((why) => node[why]);
const helperName = (data, id) => {
  const node = data.nodes.find((one) => one.id === id), name = node ? appLabel(node) : id;
  return held(node) ? t(`app_held_${held(node)}`, { name }) : name;
};

// Where it is, and which machines help with it or could.
function appWhere(app, data, label) {
  const td = el("td"), line = (text, look, why = "") => { const note = el("span", look, text); if (why) note.title = why; td.append(note); };
  const names = (ids) => ids.map(label).join(" · ");
  line(t("app_at", { names: names(app.nodes) }), "apps-does");
  if (!app.known) { line(t("app_help_own"), "apps-note muted"); return td; }
  const now = data.helpers[app.id] ?? [], online = data.nodes.filter((node) => node.state === "online").map((node) => node.id);
  const could = online.filter((id) => !now.includes(id));
  const ready = now.some((id) => !held(data.nodes.find((one) => one.id === id)));
  line(now.length ? t("app_help_now", { names: now.map((id) => helperName(data, id)).join(" · ") }) : t("app_help_none"), `apps-note ${ready ? "state-ok" : "muted"}`);
  if (could.length && app.id !== "mpi") line(t("app_help_could", { names: names(could) }), "apps-note muted", t("app_help_box"));
  return td;
}

function appButton(text, run) {
  const button = el("button", "btn ck-more", text);
  button.type = "button";
  button.addEventListener("click", run);
  return button;
}

// The same two for every one: try it, and choose.
function appButtons(app) {
  const wrap = el("div", "ck-buttons"), tried = app.status === "checked";
  if (app.can_check || app.menu) {
    // The library's have a sample; with nobody to run it, they are watched.
    const button = appButton(t(tried ? "app_try_again" : "app_try"), () => startCheck(app.id, app.name, "", app.known && !app.can_check));
    button.id = `ck-try-${app.id}`;
    wrap.append(button);
  }
  if (app.menu) wrap.append(appButton(t("app_hand"), () => openChoice(app.id, app.name)));
  return wrap;
}

function tryAgain(app) {
  return appButton(t("app_try_again"), () => startCheck(app.id, app.name));
}

// ---- The check of an application, step by step as its machines answer ----

let check = null; // { app, name, seen, drawn }: what the window shows
const CK_CELLS = (() => { // the three faces of Fusion's cube, 9 cells each, from the floor up
  const from = [24, 25], up = { r: [19, -11], l: [-19, -11], d: [0, 20] }, cells = [];
  for (const [face, a, b] of [["top", up.l, up.r], ["left", up.l, up.d], ["right", up.r, up.d]]) {
    for (let i = 0; i < 9; i++) {
      const at = (x, y) => [0, 1].map((k) => from[k] + a[k] * x / 3 + b[k] * y / 3);
      const x = i % 3, y = Math.floor(i / 3);
      const points = [at(x, y), at(x + 1, y), at(x + 1, y + 1), at(x, y + 1)];
      cells.push({ face, y: points.reduce((sum, p) => sum + p[1], 0), d: `M${points.map((p) => p.map((n) => n.toFixed(2)).join(" ")).join("L")}Z` });
    }
  }
  return cells.sort((one, other) => other.y - one.y);
})();

async function startCheck(app, name, node = "", only_seen = false) {
  let answer;
  try {
    answer = await act("app-check", { id: app, node, only_seen });
  } catch (error) {
    // One started from another tab: this window shows that one.
    const busy = error.message === t("e_check_busy") && (await checkState().catch(() => null))?.app === app;
    if (!busy) { say(error.message, "bad"); play("bad"); return; }
  }
  if (check?.app !== app) check = null;
  openCheck({ app, name, node, only_seen, load: checkState, view: (state) => state.kind === "room" ? roomView(state, name) : state.kind === "compile" ? compileView(state) : framesView(state) },
    t(only_seen ? "ck_seen_title" : "ck_title", { app: name }), t(only_seen ? "ck_seen_intro" : { blender: "ck_intro", vscode: "ck_intro_compile" }[app] ?? "ck_intro_room", { app: name }));
  if (answer?.choose) return chooseMachine(check, answer.choose);
  followCheck(check);
}

// The window, with the cube still dark.
function openCheck(mine, title, intro) {
  const dialog = $("ck-dialog");
  check = { ...mine, steps: new Map(), lit: 0, result: null };
  $("ck-title").textContent = title;
  $("ck-cube").replaceChildren(...CK_CELLS.map((cell) => svg("path", { class: `ck-${cell.face}`, d: cell.d })),
    svg("path", { class: "ck-edge", pathLength: 1, d: "M24 3 43 14v20L24 45 5 34V14Z" }));
  $("ck-cube").setAttribute("class", "ck-cube");
  $("ck-shots").replaceChildren();
  $("ck-steps").replaceChildren();
  $("ck-intro").textContent = intro;
  $("ck-command").replaceChildren();
  $("ck-seen").replaceChildren();
  dialog.classList.remove("ck-only-seen");
  $("ck-enough").hidden = true;
  $("ck-result").textContent = "";
  $("ck-result").className = "ck-result";
  $("ck-again").hidden = true;
  $("ck-again").textContent = t("ck_again");
  $("ck-seen").dataset.shown = "";
  $("ck-stop").hidden = !mine.keeps;
  $("ck-close").textContent = t(mine.keeps ? "ad_close" : "ad_cancel");
  if (!dialog.open) dialog.showModal();
  $("ck-close").focus();
}

// It is on several machines: on which one it will be opened.
function chooseMachine(mine, machines, chosen = (node) => startCheck(mine.app, mine.name, node, mine.only_seen)) {
  mine.result = "choose"; // nothing runs yet: closing cancels nothing
  $("ck-dialog").classList.remove("ck-only-seen");
  $("ck-intro").textContent = t("ck_choose", { app: mine.name });
  $("ck-steps").replaceChildren(...machines.map((machine) => {
    const item = el("li", "ck-machine");
    const button = el("button", "btn", machine.name);
    button.type = "button";
    button.addEventListener("click", () => chosen(machine.id));
    item.append(button);
    return item;
  }));
  $("ck-steps").querySelector("button")?.focus();
}

async function checkState() {
  const answer = await fetch("/api/v1/apps/check", { cache: "no-store" });
  if (!answer.ok) throw new Error(String(answer.status));
  return answer.json();
}

async function followCheck(mine) {
  while (check === mine && !mine.result) {
    try {
      const state = await mine.load();
      if (check !== mine) return;
      if (!state) return endCheck(); // the Master has started again
      $("ck-result").className = "ck-result"; // the Master answers again
      $("ck-result").textContent = "";
      drawCheck(mine, state);
    } catch {
      $("ck-result").textContent = t("master_down");
      $("ck-result").classList.add("state-bad");
    }
    if (!mine.result) await new Promise((wake) => setTimeout(wake, 400));
  }
}

// What each kind of check has to tell: its steps, how many are really over,
// and the screen of each machine ({ key, name, look, fill }).
function framesView(state) {
  const steps = [{ key: "found", mark: "ok", text: t("ck_found", { names: state.runs.map((run) => run.name).join(" · ") }) }];
  for (const one of state.skipped) steps.push({ key: `skip-${one.name}`, mark: "off", text: t(`ck_skip_${one.why}`, one) });
  let done = 1;
  const shots = state.runs.map((run) => {
    const waits = run.state === "queued", works = run.state === "dispatched" || run.state === "running";
    done += waits ? 0 : works ? 1 : 2;
    const words = waits ? "queued" : works ? "running" : run.state === "completed" ? "completed"
      : run.state === "cancelled" && run.reason !== "late" ? "cancelled" : "failed";
    const reason = run.reason === "late" ? t("ck_late") : run.reason || t("ck_no_reason");
    steps.push({ key: run.job, mark: waits || works ? "now" : words === "completed" ? "ok" : words === "failed" ? "bad" : "off",
      text: t(`ck_${words}`, { name: run.name, reason, time: `${num((run.ms ?? 0) / 1000, 1)} s` }),
      link: words === "failed" ? { href: `#/jobs/${run.job}`, text: t("col_job") } : null });
    return { name: run.name, look: run.image ? "done" : works ? "work" : waits ? "wait" : "none", fill: () => {
      const frame = el("img");
      Object.assign(frame, { src: `/api/v1/apps/check/${run.job}`, alt: t("ck_shot", { name: run.name }), width: 256, height: 160 });
      frame.addEventListener("load", () => move(frame, [{ clipPath: "inset(0 0 100% 0)" }, { clipPath: "inset(0)" }], { duration: 900, easing: "steps(16)" }));
      return frame;
    } };
  });
  const compared = state.compared;
  if (compared !== "waiting") done += 1;
  steps.push({ key: "compare", mark: compared === "waiting" ? "next" : compared === "same" ? "ok" : compared === "differ" ? "bad" : "off",
    text: compared === "same" && state.apart > 0 ? t("ck_cmp_apart", { p: `${num(state.apart * 100, 3)} %` }) : t(`ck_cmp_${compared}`) });
  return { steps, shots, done, total: 2 + 2 * state.runs.length };
}

// Fusion opens it, or whoever is there; the machine tells whether it is in use.
function roomView(state, app) {
  const [run] = state.runs;
  const words = { app, name: run.name };
  const seen = run.state === "close" || run.state === "completed" || run.reason === "not-closed";
  const over = run.state === "completed", bad = run.state === "failed", live = !state.result;
  const opening = state.opens ? state.seen?.not_started ? "ck_open_you" : "ck_open_doing" : "ck_room_open";
  const steps = [
    { key: "menu", mark: "ok", text: t("ck_room_menu", words) },
    { key: "open", mark: seen ? "ok" : bad ? "bad" : live ? "now" : "off", text: t(seen ? "ck_room_opened" : bad ? state.opens && run.reason === "not-open" ? "ck_open_you" : `ck_room_${run.reason}` : opening, words),
      link: !seen && !state.opens && appsData?.nodes.some((node) => node.id === run.node && node.here) ? { href: "http://127.0.0.1:50056/", text: t("ch_panel"), away: true } : null },
    ...state.only_seen ? [] : [{ key: "held", mark: seen ? "ok" : "next", text: t("ck_room_held", words) }],
    ...state.seen?.open ? [{ key: "watch", mark: state.seen.ended ? "ok" : live ? "now" : "off",
      text: t(state.seen.ended === "not-marked" ? "ck_seen_unmarked" : state.seen.ended ? "ck_seen_over" : "ck_seen_now", { ...words, time: span(state.seen.seconds * 1000) }) }] : [],
    { key: "close", mark: over ? "ok" : bad && seen ? "bad" : seen && live ? "now" : "next", text: t(over ? "ck_room_closed" : bad && seen ? `ck_room_${run.reason}` : "ck_room_close", words) },
  ];
  if (state.only_seen) steps[steps.length - 1] = { key: "close", mark: over ? "ok" : bad && seen ? "bad" : "next", text: t(bad && seen ? `ck_room_${run.reason}` : "ck_seen_close", words) };
  if (state.only_seen && over) steps.pop();
  const shots = [{ name: `${run.name}: ${t(run.state === "close" ? "ck_room_busy" : "ck_room_free")}`, look: run.state === "close" ? "app" : over ? "free" : live ? "wait" : "none", fill: () => {
    if (over) return el("span", "ck-free", "✓");
    const win = el("div", "ck-app");
    win.append(el("span", "", app));
    move(win, [{ transform: "scale(0.2)", opacity: 0 }, { transform: "none", opacity: 1 }], { duration: 320, easing: "steps(8)" });
    return win;
  } }];
  return { steps, shots, done: over ? 4 : seen ? 3 : 1, total: 4 };
}

// What its machine sees of it, as it goes; at the end, the answer. Written
// again whole: numbers change every two seconds, and nothing here is announced.
function drawSeen(state) {
  const seen = state.seen, box = $("ck-seen");
  $("ck-enough").hidden = !seen?.open || !!seen.ended || state.enough || !!state.result;
  const shown = JSON.stringify([seen, state.before, state.result, lang]);
  if (!seen?.open || box.dataset.shown === shown && box.children.length) return;
  box.dataset.shown = shown;
  const { fcm, fcc, pc } = seen, p = (part) => `${num(part * 100)} %`;
  const part = (key, texts) => {
    const item = el("section", "ck-tech");
    item.append(el("h3", "", t(key)), ...texts.map((text) => el("p", "", text)));
    return item;
  };
  const counts = { r: num(fcc.repeated), n: num(fcc.launched), time: span(Math.max(1000, fcc.repeated_ms)) };
  const cores = [t("dg_cores", { cores: num(fcm.cores, 1), cpus: num(fcm.cpus), peak: num(fcm.peak, 1) }),
    t(`dg_fcm_${fcm.is}`, { p: p({ waits: fcm.waiting, one: fcm.one, full: fcm.full }[fcm.is] ?? 0) })];
  if (fcm.at_once > 1) cores.push(t(fcm.at_once_of ? "dg_once" : "dg_once_other", { n: num(fcm.at_once), of: fcm.at_once_of }));
  cores.push(t("dg_more", { threads: num(fcm.threads), memory: bytes(fcm.memory) }));
  if (seen.card?.drawing != null) cores.push(t("dg_card", { p: p(seen.card.drawing) }));
  if (seen.machine?.speed) cores.push(t("dg_speed", { speed: t(`dg_speed_${seen.machine.speed}`) }));
  const on = onNames(seen);
  const facts = [
    part("dg_fcm", cores),
    part("dg_fcc", [t(`dg_fcc_${fcc.is}`, counts)]),
    part("dg_pc", [t(`dg_pc_${pc.is}`, { r: num(pc.right), n: num(pc.bets) }), t("dg_disk", { size: bytes(seen.disk?.read ?? 0) })]),
    el("p", "muted", t(on ? "dg_foot_on" : "dg_foot", { looks: num(seen.looks), ms: num(seen.every_ms), cost: `${num(seen.cost * 100, 1)} %`, on })),
  ];
  const verdict = el("p", `ck-verdict ck-verdict-${seen.ended ? seen.verdict : "wait"}`, t(seen.ended ? `dg_${seen.verdict}` : "dg_wait"));
  if (!seen.ended) { box.replaceChildren(verdict, ...facts); return; }
  // First what can be done about it; what it goes by, for who wants to know.
  const more = el("details", "ck-facts"), choice = el("div", "ck-choice");
  more.append(el("summary", "", t("dg_details")), ...facts);
  box.replaceChildren(verdict, ...state.before && state.before.at_ms !== seen.at_ms ? [drawCompared(state.before, seen)] : [], choice, more);
  fillChoice(check, state.runs[0].node, choice);
}

// What each one does, drawn: it moves while it is switched on.
const ART = {
  ahead: "early", files: "early", vscode: "keep", shaders: "keep", blender: "split", prefer: "first", room: "aside",
  frames: "frames", framesahead: "roll", limits: "fit", results: "store", jobsahead: "step",
};
// «Choose»: what shares out among machines, what changes on this one, and what goes for every job.
const GROUP = { blender: "share", frames: "share", framesahead: "share", vscode: "share", ahead: "share", limits: "all", results: "all", jobsahead: "all" };
const SHAPES = {
  first: ["M1 2h5l6 6-6 6H1l6-6z", "M10 2h5l6 6-6 6h-5l6-6z", "M19 2h5l6 6-6 6h-5l6-6z"], // goes in front
  early: ["M28 1h2v14h-2z", "M18 2h8v3h-8z", "M18 6.5h8v3h-8z", "M18 11h8v3h-8z"], // there before it is asked for
  keep: ["M2 12h28v3H2z", "M6 9h20v2H6z", "M6 6h20v2H6z", "M6 3h20v2H6z"], // piled up for the next time
  split: ["M11 3h4v4h-4z", "M17 3h4v4h-4z", "M11 9h4v4h-4z", "M17 9h4v4h-4z"], // a part for each machine
  aside: ["M11 2h10v12H11z", "M4 5h4v6H4z", "M24 5h4v6h-4z"], // the rest makes room
  frames: ["M1 3h9v10H1zM3 5v6h5V5z", "M11.5 3h9v10h-9zM13.5 5v6h5V5z", "M22 3h9v10h-9zM24 5v6h5V5z"], // the repeated frame, at once
  roll: ["M29 1h2v14h-2z", "M1 4h8v8H1zM3 6v4h4V6z", "M10 4h8v8h-8zM12 6v4h4V6z", "M19 4h8v8h-8zM21 6v4h4V6z"], // frames there before now
  fit: ["M1 14h30v2H1z", "M2 6h6v7H2z", "M10 9h6v4h-6z", "M18 4h6v9h-6z", "M26 8h5v5h-5z"], // each job what it uses
  store: ["M2 7h2v7h24V7h2v9H2z", "M9 1h14v4H9z", "M8 10h16v2H8z"], // a result kept
  step: ["M1 6h5v4H1z", "M9 6h5v4H9z", "M17 6h5v4h-5z", "M25 4h6v8h-6z"], // the next one before its turn
};
function techArt(key, on) {
  const kind = ART[key], art = svg("svg", { viewBox: "0 0 32 16", class: `art art-${kind}${on ? " art-on" : ""}`, "aria-hidden": "true" });
  art.append(...SHAPES[kind].map((d) => svg("path", { d })));
  return art;
}

const ON = { fcm: "prefer", fcc: "vscode", pc: "ahead", files: "files", shaders: "shaders" };
const onNames = (seen) => techNames(Object.keys(ON).filter((key) => seen.on?.[key]).map((key) => ON[key]));

// The same application with nothing switched on, and now.
function drawCompared(before, seen) {
  const box = el("section", "ck-tech"), table = el("table"), head = el("tr"), p = (part) => part == null ? "—" : `${num(part * 100, 1)} %`;
  const each = (one) => one.compiles ? one.compiling_ms / one.compiles : null;
  const time = (ms) => ms == null ? "—" : `${num(ms / 1000, 2)} s`;
  const both = [before, seen];
  const rows = [["cores", both.map((one) => num(one.fcm.cores, 1))], ["wait", both.map((one) => p(one.fcm.wait))]];
  if (both.some(each)) rows.push(["each", both.map((one) => time(each(one)))]);
  if (both.some((one) => one.fcc.launched)) rows.push(["same", both.map((one) => `${num(one.fcc.repeated)} / ${num(one.fcc.launched)}`)], ["right", both.map((one) => `${num(one.pc.right)} / ${num(one.pc.bets)}`)]);
  const names = ["", t("dg_cmp_before", { date: appDate(before.at_ms) }), t("dg_cmp_now", { on: onNames(seen) || t("dg_cmp_nothing") })];
  head.append(...names.map((name) => Object.assign(el(name ? "th" : "td", "", name), name ? { scope: "col" } : {})));
  const body = el("tbody"), top = el("thead");
  top.append(head);
  body.append(...rows.map(([key, values]) => {
    const row = el("tr");
    row.append(Object.assign(el("th", "", t(`dg_cmp_${key}`)), { scope: "row" }), ...values.map((value) => el("td", "", value)));
    return row;
  }));
  table.append(top, body);
  box.append(el("h3", "", t("dg_compare")), table);
  if (onNames(seen)) {
    // Compiling, what a file takes; otherwise, what it waited for a core.
    const [was, is] = both.map(each), wait = both.map((one) => one.fcm.wait);
    const change = was && is ? (is - was) / was / 0.1 : wait.includes(null) ? 0 : (wait[1] - wait[0]) / 0.05;
    const says = change >= 1 ? "worse" : change <= -1 ? "better" : "even";
    box.append(el("p", { worse: "state-bad", better: "state-ok" }[says] ?? "", t(`dg_cmp_${says}`)));
  }
  box.append(el("p", "muted", t("dg_cmp_note")));
  return box;
}

// What can be used for it on that machine: every one can be ticked, and says
// whether it is worth it.
async function fillChoice(mine, node, box) {
  let look;
  try {
    look = await act("app-look", { id: mine.app, node });
  } catch (error) {
    box.replaceChildren(el("p", "state-bad", error.message));
    return null;
  }
  if (check !== mine || look.choose) return look;
  drawChoice(mine, look, box);
  return look;
}

// `flipped`: the one just switched, when it is drawn again because of it.
function drawChoice(mine, look, box, flipped = "") {
  const words = { app: look.name, name: look.node_name }, seen = look.seen;
  const tags = { true: ["good", "ch_good"], false: ["bad", "ch_bad"], null: ["maybe", "ch_maybe"] };
  const picks = look.techs.map((tech) => {
    const pick = el("div", "ck-pick"), field = el("div", "field mg-check"), tick = el("input"), label = el("label", "", t(`ch_n_${tech.key}`));
    const count = tech.n?.total != null && tech.key !== "jobsahead" ? t(tech.key === "frames" ? "ch_count_machines" : "ch_count_types", { n: num(tech.n.n), total: num(tech.n.total) }) : "";
    const [kind, says] = tags[String(tech.good)], tag = el("span", `ck-tag ck-tag-${kind}`, count || t(says));
    // The frames are kept where a machine's owner ticks it, never from here.
    Object.assign(tick, { type: "checkbox", id: `ch-${tech.key}`, checked: tech.on, disabled: tech.key === "frames" });
    label.htmlFor = tick.id;
    const n = tech.n ?? {}, part = typeof tech.n === "number" ? `${num(tech.n * 100)} %` : "", size = bytes(typeof tech.n === "number" ? tech.n : n.kept ?? 0);
    const what = t({ vscode: "dg_acc_fcc", ahead: "dg_acc_pc", prefer: look.can_speed ? "ch_w_prefer" : "ch_w_prefer_only" }[tech.key] ?? `ch_w_${tech.key}`);
    const why = el("p", "legend muted", `${what} ${t(`ch_y_${tech.key}_${tech.why}`, { p: part, size, most: bytes(n.most ?? 0), n: num(typeof tech.n === "number" ? tech.n : 0), secs: num((typeof tech.n === "number" ? tech.n : 0) / 1000, 1) })}`);
    if (tech.key === "ahead" && tech.on && n.ahead) why.append(" ", t("dg_pc_counts", { ahead: num(n.ahead), used: num(n.used) }), ...n.ahead >= 10 && n.used < n.ahead * 0.6 ? [" ", t("dg_pc_waste")] : []);
    const state = el("p", "legend");
    state.setAttribute("role", "status");
    why.id = `${tick.id}-why`;
    tag.id = `${tick.id}-tag`;
    tick.setAttribute("aria-describedby", `${tag.id} ${why.id}`);
    tick.addEventListener("change", () => flip(mine, look, tech, tick, state, box));
    field.append(tick, label, techArt(tech.key, tech.on));
    pick.dataset.tech = tech.key;
    pick.append(field, tag, why, state);
    return pick;
  });
  const notes = [];
  if (!look.known) notes.push(t(look.category === "game" ? "ch_share_game" : "ch_share_no"));
  if (seen?.compiles && look.known !== "vscode") notes.push(t("dg_no_terminals"));
  // In three groups, always in the same order, each under its heading.
  const grouped = ["share", "here", "all"].flatMap((group) => {
    const these = picks.filter((pick) => (GROUP[pick.dataset.tech] ?? "here") === group);
    if (!these.length) return [];
    const head = el("h4", "ck-group", t(`ch_g_${group}`));
    head.append(el("span", "", t(`ch_g_${group}_what`)));
    return [head, ...these];
  });
  box.replaceChildren(el("h3", "", t("dg_hand")), ...notes.map((text) => el("p", "legend muted", text)), ...grouped);
  if (flipped) return glow(picks.find((pick) => pick.dataset.tech === flipped));
  move(box, [{ opacity: 0 }, { opacity: 1 }], { duration: 200, easing: "steps(5)" });
  // The verdict of each one is stamped, one after another.
  picks.forEach((pick, i) => move(pick.querySelector(".ck-tag"), [{ transform: "scale(1.7) rotate(-6deg)", opacity: 0 }, { transform: "scale(0.94)", opacity: 1, offset: 0.7 }, { transform: "none" }],
    { duration: 260, delay: 160 + i * 90, fill: "backwards" }));
}

// Disabling a control drops the keyboard's focus: it goes back, unless it is
// already somewhere else.
function release(control) {
  control.disabled = false;
  if (document.activeElement === document.body) control.focus({ preventScroll: true });
}

async function flip(mine, look, tech, tick, state, box) {
  const wanted = tick.checked, words = { name: look.node_name };
  const say = (text, look = "muted", ...more) => { state.className = `legend state-${look}`; state.replaceChildren(text, ...more); };
  tick.disabled = true;
  say(t("ch_saving", words));
  try {
    await act("app-use", { id: look.app, node: look.node, key: tech.key, on: wanted });
  } catch (error) {
    tick.checked = !wanted;
    release(tick);
    if (error.message !== t("e_app_use")) return say(error.message, "bad");
    // Only that machine's owner can give it, there.
    const link = Object.assign(el("a", "", t("ch_panel")), { href: "http://127.0.0.1:50056/", target: "_blank", rel: "noopener" });
    return say(t("ch_permission", words), "bad", ...look.here ? [" ", link] : []);
  }
  // On when its machine says so, not when it is asked.
  for (let i = 0; i < 16 && check === mine; i++) {
    const now = await act("app-look", { id: look.app, node: look.node }).catch(() => null);
    if (check !== mine || !box.contains(tick)) return;
    if (now?.techs?.find((one) => one.key === tech.key)?.on === wanted) {
      drawChoice(mine, now, box, tech.key);
      $(tick.id)?.focus();
      poll();
      return;
    }
    await new Promise((wake) => setTimeout(wake, 500));
  }
  release(tick);
  say(t("ch_slow", words), "bad");
}

// Choosing without trying it again: what it goes by is what was seen, if it was.
async function openChoice(app, name, node = "") {
  check = null;
  openCheck({ app, name, node, only_seen: true, result: "kept" }, name, "");
  const mine = check, box = $("ck-seen");
  $("ck-dialog").classList.add("ck-only-seen");
  $("ck-close").textContent = t("ad_close");
  const look = await fillChoice(mine, node, box);
  if (check !== mine || !look) return;
  if (look.choose) return chooseMachine(mine, look.choose, (machine) => openChoice(app, name, machine));
  mine.node = look.node;
  $("ck-intro").textContent = t("ck_intro_choice", { app: name, name: look.node_name });
  $("ck-again").textContent = t("app_watch");
  $("ck-again").hidden = false;
  if (!look.seen) return;
  drawSeen({ seen: look.seen, before: look.before, result: "kept", runs: [{ node: look.node, name: look.node_name }] });
  $("ck-intro").append(" ", t("ck_kept", { name: look.node_name, date: appDate(look.seen.at_ms) }));
}

// Each machine compiles the sample; what it shows is its own: compiler and object size.
function compileView(state) {
  const steps = [{ key: "found", mark: "ok", text: t("ck_found_compile", { names: state.runs.map((run) => run.name).join(" · ") }) }];
  for (const one of state.skipped) steps.push({ key: `skip-${one.name}`, mark: "off", text: t(`ck_skip_${one.why}`, one) });
  let done = 1;
  const shots = state.runs.map((run) => {
    const waits = run.state === "queued", works = run.state === "running";
    done += waits ? 0 : works ? 1 : 2;
    const words = run.state === "completed" ? "completed" : run.state === "cancelled" ? "cancelled" : run.state === "failed" ? "failed" : run.state;
    const reason = run.reason || t("ck_no_reason");
    const time = `${num((run.ms ?? 0) / 1000, 2)} s`, size = run.bytes == null ? "" : bytes(run.bytes);
    steps.push({ key: run.node, mark: waits || works ? "now" : words === "completed" ? "ok" : words === "failed" ? "bad" : "off",
      text: t(words === "failed" || words === "cancelled" ? `ck_${words}` : `ck_cc_${words}`, { name: run.name, reason, time, version: run.version, size }) });
    return { name: run.name, look: run.bytes != null ? "done" : works ? "work" : waits ? "wait" : "none", fill: () => {
        const card = el("div", "ck-cc");
        card.append(el("span", "", run.version), el("span", "", size));
        return card;
      } };
  });
  const compared = state.compared;
  if (compared !== "waiting") done += 1;
  steps.push({ key: "compare", mark: compared === "waiting" ? "next" : compared === "same" ? "ok" : compared === "differ" ? "bad" : "off",
    text: t(`ck_cc_cmp_${compared}`) });
  return { steps, shots, done, total: 2 + 2 * state.runs.length };
}

function drawCheck(mine, state) {
  if (state.kind === "room") drawSeen(state);
  const { steps, shots: screens, done, total, says } = mine.view(state);

  // Only what changed is written again: the rest keeps still, also for a screen reader.
  const list = $("ck-steps");
  steps.forEach((step, i) => {
    const shown = `${step.mark} ${step.text}`;
    // Also written again when steps before it came or went.
    if (mine.steps.get(step.key) === shown && list.children[i]?.dataset.key === step.key) return;
    mine.steps.set(step.key, shown);
    const item = el("li", `ck-${step.mark}`);
    item.dataset.key = step.key;
    const mark = el("span", "ck-mark", { ok: "✓", bad: "✗", now: "▸", next: "·", off: "–" }[step.mark]);
    mark.setAttribute("aria-hidden", "true");
    const text = el("span", "", step.text);
    item.append(mark, text);
    if (step.link) {
      const link = el("a", "", step.link.text);
      link.href = step.link.href;
      if (step.link.away) Object.assign(link, { target: "_blank", rel: "noopener" });
      else link.addEventListener("click", () => $("ck-dialog").close());
      text.append(" ", link);
    }
    if (list.children[i]) list.children[i].replaceWith(item); else list.append(item);
    move(text, [{ clipPath: "inset(0 100% 0 0)" }, { clipPath: "inset(0)" }], { duration: 360, easing: "steps(20)" });
  });
  while (list.children.length > steps.length) list.lastElementChild.remove();

  // Each machine's screen: off, at work, and what it really gave.
  const shots = $("ck-shots");
  screens.forEach((one, i) => {
    const old = shots.children[i];
    const look = one.key ?? one.look;
    if (old?.dataset.look === look) return;
    const shot = el("li", `ck-shot ck-shot-${one.look}`);
    shot.dataset.look = look;
    const screen = el("div", "ck-screen");
    if (!["wait", "work", "none"].includes(one.look)) screen.append(one.fill());
    shot.append(screen, el("span", "", one.name));
    if (old) old.replaceWith(shot); else shots.append(shot);
  });
  while (shots.children.length > screens.length) shots.lastElementChild.remove();

  // The cube: its cells light up with the steps that are really over.
  const cells = [...$("ck-cube").querySelectorAll("path:not(.ck-edge)")];
  const on = Math.floor(cells.length * done / total);
  for (let i = mine.lit; i < on; i++) {
    cells[i].classList.add("on");
    move(cells[i], [{ transform: "translateY(-14px)", opacity: 0 }, { transform: "none", opacity: 1 }], { duration: 300, delay: (i - mine.lit) * 45, easing: "steps(6)", fill: "backwards" });
  }
  mine.lit = Math.max(mine.lit, on);
  cells.forEach((cell, i) => cell.classList.toggle("next", !state.result && i === mine.lit));

  if (!state.result) {
    if (says) $("ck-result").textContent = says;
    return;
  }
  mine.result = state.result;
  $("ck-stop").hidden = true;
  const good = state.result === "passed" || state.result === "alone";
  $("ck-cube").classList.add(good ? "ck-good" : "ck-wrong");
  const cube = $("ck-cube");
  if (good) {
    move(cube, ["none", "translateY(-8px)", "none", "translateY(-3px)", "none"].map((transform) => ({ transform })), { duration: 620, delay: 500, easing: "ease-in-out" });
    cells.forEach((cell, i) => move(cell, [{ fill: "var(--color-ink)" }, {}], { duration: 420, delay: 500 + i * 22, easing: "steps(5)" }));
  } else if (state.result === "failed") {
    move(cube, [0, -3, 3, -2, 2, 0].map((x) => ({ transform: `translateX(${x}px)` })), { duration: 380, easing: "steps(8)" });
  }
  const passed = { room: "ck_passed_room", compile: "ck_passed_compile" }[state.kind] ?? "ck_passed";
  if (state.kind === "compile" && good) $("ck-command").replaceChildren(command("fusion build -- make -j8"));
  $("ck-result").textContent = state.only_seen && good ? "" : says ?? t({ passed, alone: "ck_alone", failed: "ck_bad", stopped: "ck_stopped" }[state.result], { app: mine.name });
  $("ck-result").className = `ck-result ${good ? "state-ok" : state.result === "failed" ? "state-bad" : "muted"}`;
  $("ck-close").textContent = t("ad_close");
  $("ck-again").hidden = !!mine.keeps;
  if (state.result !== "stopped") { penguin(good); play(good ? "ok" : "bad"); }
  poll(); // the table and the library behind it
}

function endCheck() {
  if (!check) return;
  const mine = check, unfinished = !mine.result;
  check = null;
  if ($("ck-dialog").open) $("ck-dialog").close();
  if (unfinished && !mine.keeps) act("app-check-stop").catch(() => {});
}
$("ck-dialog").addEventListener("close", endCheck); // also Esc
$("ck-close").addEventListener("click", endCheck);
$("ck-enough").addEventListener("click", () => act("app-check-enough").catch((error) => say(error.message, "bad")));
$("ck-again").addEventListener("click", () => startCheck(check.app, check.name, check.node, check.only_seen));

// ---- A Blender animation from the page: choose it, launch it, see it done ----

async function useBlender() {
  const scenes = await fetch("/api/v1/apps/scenes", { cache: "no-store" }).then((answer) => answer.ok ? answer.json() : []).catch(() => []);
  const now = new Date(), two = (n) => String(n).padStart(2, "0");
  const day = `${now.getFullYear()}-${two(now.getMonth() + 1)}-${two(now.getDate())}-${two(now.getHours())}${two(now.getMinutes())}`;
  const folder = (scene) => `~/Fusion/${(scene.split("/").pop() || "render").replace(/\.blend$/, "")}-${day}`;
  let given = { scene: "", frames: "", out: folder("") }, wrong = "";
  for (;;) {
    const answer = ask({
      title: t("rn_title"), text: wrong || t(scenes.length ? "rn_text" : "rn_text_none"), ok: t("rn_go"),
      fields: [
        { key: "scene", label: t("rn_scene"), value: given.scene, list: scenes },
        { key: "frames", label: t("rn_frames"), value: given.frames, max: 23 },
        { key: "out", label: t("rn_out"), value: given.out },
      ],
    });
    // The folder follows the scene until someone writes another.
    const scene = $("mg-d-scene"), out = $("mg-d-out");
    let last = given.out;
    scene.addEventListener("input", () => { if (out.value === last) out.value = last = folder(scene.value); });
    const values = await answer;
    if (!values) return;
    given = values;
    try {
      await act("app-render", { scene: values.scene, frames: values.frames, out: values.out });
      return showRender();
    } catch (error) {
      if (error.message === t("e_render_busy")) return showRender();
      wrong = error.message;
      play("bad");
    }
  }
}

async function renderState() {
  const answer = await fetch("/api/v1/apps/render", { cache: "no-store" });
  if (!answer.ok) throw new Error(String(answer.status));
  const state = await answer.json();
  if (state) state.result = { done: "passed", failed: "failed", cancelled: "stopped", lost: "stopped" }[state.stage] ?? null;
  return state;
}

function showRender() {
  openCheck({ app: "blender", name: "Blender", keeps: true, load: renderState, view: renderView }, t("rn_doing"), t("rn_about"));
  followCheck(check);
}

function renderView(state) {
  const checked = state.batch !== "", bad = state.stage === "failed", live = !state.result, lost = state.stage === "lost";
  const steps = [{ key: "scene", mark: checked ? "ok" : bad ? "bad" : live ? "now" : "off", text: t(checked ? "rn_scene_ok" : "rn_scene_now", { scene: state.scene, n: num(state.total) }) }];
  for (const one of state.machines) {
    // Lost from view, one that was working may still be: not marked done.
    steps.push({ key: `m-${one.name}`, mark: one.works && live ? "now" : one.works && lost ? "off" : "ok", text: t(one.works && live ? "rn_machine_now" : "rn_machine", { name: one.name, n: num(one.frames) }) });
  }
  if (checked) {
    steps.push({ key: "save", mark: state.stage === "done" ? "ok" : state.stage === "saving" ? "now" : bad && state.done === state.total ? "bad" : "next", text: t(state.stage === "done" ? "rn_saved" : "rn_save", { out: state.out }) });
  }
  const shots = state.machines.map((one) => ({
    name: `${one.name} · ${num(one.frames)}`, look: one.image ? "done" : one.works ? "work" : "wait", key: one.image ?? (one.works ? "work" : "wait"),
    fill: () => {
      const frame = el("img");
      Object.assign(frame, { src: `/api/v1/apps/render/${one.image}`, alt: t("ck_shot", { name: one.name }) });
      frame.addEventListener("load", () => move(frame, [{ clipPath: "inset(0 0 100% 0)" }, { clipPath: "inset(0)" }], { duration: 700, easing: "steps(16)" }));
      return frame;
    },
  }));
  // How long is left, once there is something to go by.
  const left = state.done > 1 && state.done < state.total ? state.secs / state.done * (state.total - state.done) : null;
  const says = state.stage === "done" ? t("rn_done", { n: num(state.total), time: span(state.secs * 1000) })
    : bad ? t("rn_failed", { why: state.message }) : lost ? t("ck_lost", { why: state.message }) : state.stage === "cancelled" ? t("rn_cancelled")
      : state.message || (checked ? `${t("rn_count", { done: num(state.done), n: num(state.total) })}${left ? ` · ${t("rn_left", { time: span(left * 1000) })}` : ""}` : null);
  return { steps, shots, says, done: state.total ? state.done : 0, total: Math.max(1, state.total) };
}

$("ck-stop").addEventListener("click", () => { $("ck-stop").disabled = true; act(check?.stopAction ?? "app-render-stop").catch(() => {}).finally(() => { $("ck-stop").disabled = false; }); });

// ---- Data sheets: which machines have each one, and a launch from the page ----

let sheetData = null; // the sheet launched from the page, as the last poll saw it
const sheetRunning = () => sheetData != null && sheetData.result == null;

function sheetKind(param) {
  if (param.kind === "input") return param.ends_with ? t("sh_k_input_end", { end: param.ends_with }) : t("sh_k_input");
  if (param.kind === "integer") return t("sh_k_integer", { min: param.min, max: param.max });
  if (param.kind === "choice") return t("sh_k_choice", { of: param.of.join(", ") });
  return t("sh_k_text", { max: param.max });
}

function drawAppsSheets(data) {
  const box = $("apps-sheets");
  const nodes = new Map(data.nodes.map((node) => [node.id, node]));
  const names = (ids) => ids.map((id) => nodes.has(id) ? appLabel(nodes.get(id)) : id).join(" · ");
  const shown = JSON.stringify([lang, data.sheets.map((one) => [one.sha256, one.same, one.other]), sheetRunning() && [sheetData.name, sheetData.done]]);
  if (box.dataset.shown !== shown) {
    box.dataset.shown = shown;
    box.replaceChildren(...data.sheets.map((entry) => {
      const card = el("article", "apps-card");
      card.dataset.key = entry.sha256;
      const head = el("header");
      head.append(el("h3", "", entry.name), el("span", "muted", entry.short));
      card.append(head, el("p", "", t("sh_asks", { list: entry.params.map((param) => `${param.name} (${sheetKind(param)})`).join(" · ") })));
      if (entry.same.length) card.append(el("p", "state-ok", t("sh_same", { names: names(entry.same) })));
      if (entry.other.length) card.append(el("p", "muted", t("sh_other", { names: names(entry.other) })));
      if (!entry.same.length) {
        const file = el("a", "", t("sh_file", { name: entry.name }));
        Object.assign(file, { href: `/api/v1/apps/sheet/${entry.sha256}`, download: `${entry.name}.json` });
        card.append(el("p", "", t("sh_nobody")), file, command(`fusion worker types add ${entry.name}.json --program ${t("sh_program")}`));
      }
      const buttons = el("div", "ck-buttons");
      const mine = sheetRunning() && sheetData.name === entry.name;
      if (entry.same.length || mine) {
        const go = el("button", "btn", mine ? t("sh_see", { p: `${num(sheetData.total ? sheetData.done / sheetData.total * 100 : 0)} %` }) : t("sh_launch"));
        go.type = "button";
        go.dataset.focus = `sheet:${entry.sha256}`;
        go.addEventListener("click", () => sheetRunning() ? showSheet(sheetData.name) : launchSheet(entry));
        buttons.append(go);
      }
      card.append(buttons);
      return card;
    }));
  }
  arrive(box, "apps-sheets");
  $("apps-sheets-win").hidden = data.sheets.length === 0;
}

async function launchSheet(entry) {
  const now = new Date(), two = (n) => String(n).padStart(2, "0");
  const day = `${now.getFullYear()}-${two(now.getMonth() + 1)}-${two(now.getDate())}-${two(now.getHours())}${two(now.getMinutes())}`;
  const first = (param) => param.kind === "choice" ? param.of[0] : param.kind === "integer" ? String(param.min) : "";
  let given = Object.fromEntries(entry.params.map((param) => [`p-${param.name}`, first(param)]));
  given.per = "";
  given.out = `~/Fusion/${entry.name}-${day}`;
  let wrong = "";
  for (;;) {
    const fields = entry.params.map((param) => ({
      key: `p-${param.name}`, label: `${param.name}: ${sheetKind(param)}`, value: given[`p-${param.name}`],
      list: param.kind === "choice" ? param.of : null, max: param.kind === "text" ? param.max : 4096,
      attrs: param.kind === "integer" ? { inputMode: "numeric" } : null,
    }));
    if (entry.split === "range") fields.push({ key: "per", label: t("sh_per"), value: given.per, max: 16, attrs: { inputMode: "numeric" } });
    fields.push({ key: "out", label: t(entry.collect === "file" ? "sh_out_file" : "sh_out_folder"), value: given.out, max: 4096 });
    const values = await ask({ title: t("sh_title", { name: entry.name }), text: wrong || t("sh_text"), ok: t("sh_launch"), fields });
    if (!values) return;
    given = values;
    const asked = Object.fromEntries(entry.params.map((param) => [param.name, values[`p-${param.name}`]]));
    try {
      await act("app-sheet", { id: entry.sha256, values: asked, per: Number(values.per) || 0, out: values.out });
      return showSheet(entry.name);
    } catch (error) {
      if (error.message === t("e_sheet_busy")) return showSheet(sheetData?.name ?? entry.name);
      wrong = error.message;
      play("bad");
    }
  }
}

async function sheetState() {
  const answer = await fetch("/api/v1/apps/sheet-run", { cache: "no-store" });
  if (!answer.ok) throw new Error(String(answer.status));
  const state = await answer.json();
  if (state) state.result = { done: "passed", failed: "failed", cancelled: "stopped", lost: "stopped" }[state.stage] ?? null;
  return state;
}

function showSheet(name) {
  openCheck({ app: "sheet", name, keeps: true, stopAction: "app-sheet-stop", load: sheetState, view: sheetView }, t("sh_doing", { name }), t("sh_about"));
  followCheck(check);
}

// Pieces really done, by machine: nothing is counted before its machine says so.
function sheetView(state) {
  const queued = state.batch !== "", bad = state.stage === "failed", live = !state.result, lost = state.stage === "lost";
  const steps = [{ key: "copy", mark: queued ? "ok" : bad ? "bad" : "now", text: t(queued ? "sh_queued" : "sh_copying", { name: state.name, n: num(state.total) }) }];
  for (const one of state.machines) {
    steps.push({ key: `m-${one.name}`, mark: one.works && live ? "now" : one.works && lost ? "off" : "ok", text: t(one.works && live ? "sh_machine_now" : "sh_machine", { name: one.name, n: num(one.pieces) }) });
  }
  if (queued) {
    steps.push({ key: "save", mark: state.stage === "done" ? "ok" : state.stage === "saving" ? "now" : bad && state.done === state.total ? "bad" : "next", text: t(state.stage === "done" ? "sh_saved" : "sh_save", { out: state.out }) });
  }
  const shots = state.machines.map((one) => ({
    name: `${one.name} · ${num(one.pieces)}`, look: one.works && (live || lost) ? "work" : "done", key: `${one.pieces}-${one.works && (live || lost)}`,
    fill: () => el("div", "ck-cc", num(one.pieces)),
  }));
  const left = state.done > 1 && state.done < state.total ? state.secs / state.done * (state.total - state.done) : null;
  const says = state.stage === "done" ? t("sh_done", { n: num(state.total), time: span(state.secs * 1000), out: state.out })
    : bad ? t("rn_failed", { why: state.message }) : lost ? t("ck_lost", { why: state.message }) : state.stage === "cancelled" ? t("sh_cancelled")
      : state.message || (queued ? `${t("sh_count", { done: num(state.done), n: num(state.total) })}${left ? ` · ${t("rn_left", { time: span(left * 1000) })}` : ""}` : null);
  return { steps, shots, says, done: state.total ? state.done : 0, total: Math.max(1, state.total) };
}

// Returns the row asked for in the link, to be scrolled to once it shows.
function drawAppsDetected(data) {
  const nodes = new Map(data.nodes.map((node) => [node.id, node]));
  const label = (id) => nodes.has(id) ? appLabel(nodes.get(id)) : id;
  const sorted = [...data.nodes].sort((a, b) => (a.state === "online" ? 0 : 1) - (b.state === "online" ? 0 : 1));
  fillSelect("apps-f-node", [["", t("ad_lf_any")], ...sorted.map((node) => [node.id, appLabel(node)])]);
  const kinds = ["app", "game", "settings", "terminal"].filter((kind) => data.detected.some((app) => appKind(app) === kind));
  fillSelect("apps-f-kind", [["", t("app_kind_all")], ...kinds.map((kind) => [kind, t(`app_kind_${kind}`)])]);
  const only = $("apps-f-node").value, kind = $("apps-f-kind").value;
  const search = $("apps-f-search").value.trim().toLowerCase();
  const notes = [];
  for (const node of sorted) {
    if (node.state !== "online") { notes.push(t("app_share_offline", { node: appLabel(node) })); continue; }
    if (node.busy) notes.push(t("app_busy", { node: appLabel(node) }));
    if (node.apps !== "shared") notes.push(t(`app_share_${node.apps}`, { node: appLabel(node) }));
    else if (!node.usable) notes.push(t("app_share_see", { node: appLabel(node) }));
  }
  $("apps-share").replaceChildren(...notes.map((text) => el("li", "muted", text)));

  const shown = data.detected.filter((app) => (!kind || appKind(app) === kind) && (!only || app.nodes.includes(only)) && (!search || app.name.toLowerCase().includes(search)));
  $("apps-count").textContent = t("app_shown", { n: num(shown.length), all: num(data.detected.length) });
  const body = $("apps-rows");
  // A menu may have hundreds: written again only when something changed.
  const written = JSON.stringify([shown, data.nodes.map((node) => [node.id, appLabel(node), node.state, held(node)]), data.helpers, data.accelerate, lang]);
  if (body.dataset.written !== written || appsRow) {
    body.dataset.written = written;
    body.replaceChildren(...shown.map((app) => {
      const row = el("tr");
      row.dataset.app = app.id;
      row.dataset.key = app.id;
      const head = el("th");
      head.scope = "row";
      const name = el("span", "apps-line", app.name);
      name.title = app.name;
      head.append(name, el("span", "apps-note muted", t(`app_kind_${appKind(app)}`)));
      const status = el("td");
      status.append(...app.status === "checked" ? [el("span", "apps-note state-ok", `✓ ${t("app_status_checked")}`)] : app.status === "redo" ? [el("span", "apps-note muted", t("app_status_redo"))] : [], appButtons(app));
      row.append(head, appDoes(app, data, label), appWhere(app, data, label), status);
      return row;
    }));
    // Filters in the key: filtering shows other rows, it does not animate them.
    arrive(body, `apps-rows ${only} ${kind} ${search}`);
  }
  $("apps-none").hidden = shown.length > 0;
  const manual = data.manual.filter((entry) => !only || entry.nodes.includes(only));
  $("apps-manual").hidden = data.manual.length + data.omitted_types === 0;
  $("apps-manual-title").textContent = t("app_manual", { n: num(data.manual.length + data.omitted_types) });
  $("apps-manual-list").replaceChildren(...manual.map((entry) => el("li", "", `${entry.type} · ${entry.nodes.map(label).join(", ")}`)));
  $("apps-omitted").hidden = !data.omitted_types;
  $("apps-omitted").textContent = data.omitted_types ? t("app_omitted", { n: num(data.omitted_types) }) : "";

  if (!appsRow) return null;
  const target = [...body.children].find((row) => row.dataset.app === appsRow);
  if (!target && (search || only || kind) && data.detected.some((app) => app.id === appsRow)) {
    // A filter hides the row the link asks for: the filters go.
    for (const id of ["apps-f-search", "apps-f-node", "apps-f-kind"]) $(id).value = "";
    return drawAppsDetected(data);
  }
  appsRow = "";
  return target ?? null;
}

function appCellText(cell) {
  const date = cell.at_ms == null ? "" : appDate(cell.at_ms);
  switch (cell.state) {
    case "checked": return cell.version ? t("app_lib_checked", { version: cell.version, date }) : t("app_lib_room", { date });
    case "failed": return t("app_lib_failed", { date, reason: cell.reason })
      + (cell.ok_ms == null ? "" : ` · ${t("app_lib_last_ok", { version: cell.version, date: appDate(cell.ok_ms) })}`);
    case "seen": return t("app_lib_seen", { date });
    case "redo": return t("app_lib_redo", { now: cell.now, version: cell.version });
    case "unchecked": return t("app_lib_unchecked", { now: cell.now || "?" });
    default: return t("app_lib_missing");
  }
}

let renderData = null; // the render launched from the page, as the last poll saw it
const rendering = () => renderData != null && renderData.result == null;

// What we shared out among real machines, whatever this Fusion has: each one has its evidence in ROADMAP.md.
const PROVEN = ["blender", "ray", "mpi", "vscode", "video", "zstd"];

function drawAppsProven() {
  const box = $("apps-proven");
  if (box.dataset.lang === lang) return;
  box.dataset.lang = lang;
  box.replaceChildren(...PROVEN.map((id) => {
    const card = el("article", "apps-card");
    card.dataset.key = id;
    const head = el("header");
    head.append(el("h3", "", t(`lib_name_${id}`)));
    const more = el("details");
    const facts = el("dl", "facts");
    for (const part of ["needs", "limits", "validated"]) facts.append(el("dt", "", t(`card_${part}`)), el("dd", "", t(`card_${id}_${part}`)));
    more.append(el("summary", "", t("app_lib_how")), facts);
    card.append(head, el("p", "", t(`card_${id}_what`)));
    if (TICKED.includes(id)) {
      const helpers = el("div"), field = el("div", "field mg-check"), box = el("input"), label = el("label", "", t("lib_acc")), state = el("p", "legend muted");
      box.type = "checkbox";
      box.id = `lib-acc-${id}`;
      label.htmlFor = box.id;
      state.id = `lib-acc-${id}-state`;
      state.setAttribute("role", "status");
      box.setAttribute("aria-describedby", state.id);
      box.addEventListener("change", async () => {
        box.disabled = true;
        try {
          await act("accelerate", { id, on: box.checked });
          state.dataset.error = "";
        } catch (error) {
          box.checked = !box.checked;
          state.dataset.error = error.message;
        }
        release(box);
        await poll();
      });
      field.append(box, label, techArt(id, false));
      helpers.id = `lib-help-${id}`;
      card.append(field, state, helpers);
    }
    card.append(more);
    return card;
  }));
}

// The ones each machine's owner switches on with a checkbox in its panel.
const TICKED = ["blender", "vscode"];

function drawHelpers(data) {
  for (const id of TICKED) {
    const on = data.helpers[id] ?? [], ready = on.some((node) => !held(data.nodes.find((one) => one.id === node))), away = data.nodes.filter((node) => node.state === "online" && !on.includes(node.id));
    const rows = [on.length ? el("p", ready ? "state-ok" : "muted", t("lib_help_on", { names: on.map((node) => helperName(data, node)).join(" · ") })) : el("p", "muted", t("lib_help_none"))];
    if (away.length) rows.push(el("p", "muted", t(id === "blender" ? "lib_help_blender" : "lib_help_compile", { names: away.map(appLabel).join(" · ") })));
    if (away.some((node) => node.here)) {
      const link = el("a", "", t("lib_help_here"));
      Object.assign(link, { href: "http://127.0.0.1:50056/", target: "_blank", rel: "noopener" });
      const row = el("p");
      row.append(link);
      rows.push(row);
    }
    const tick = $(`lib-acc-${id}`), state = $(`lib-acc-${id}-state`);
    if (!tick.disabled) {
      const works = data.accelerate[id];
      if (works !== tick.checked) state.dataset.error = "";
      tick.checked = works;
      tick.parentElement.querySelector(".art").classList.toggle("art-on", works && ready);
      const text = state.dataset.error || t(`lib_acc_${works ? ready ? "on" : "alone" : "off"}_${id}`);
      if (state.textContent !== text) state.textContent = text;
      state.className = `legend ${state.dataset.error ? "state-bad" : works && ready ? "state-ok" : "muted"}`;
    }
    const box = $(`lib-help-${id}`);
    const shown = rows.map((row) => row.textContent).join("\n");
    if (box.dataset.shown === shown) continue; // the link keeps its focus
    box.dataset.shown = shown;
    box.replaceChildren(...rows);
  }
}

function drawAppsLibrary(data) {
  drawAppsProven();
  drawHelpers(data);
  drawAppsSheets(data);
  const box = $("apps-cards");
  const ids = data.library.map((entry) => `${entry.id}${entry.can_check ? "+" : ""}`).join(",");
  // Built again only when what is in it changes: an open card stays open.
  if (box.dataset.lang !== lang || box.dataset.ids !== ids) {
    box.dataset.lang = lang;
    box.dataset.ids = ids;
    box.replaceChildren(...data.library.map((entry) => {
      const card = el("article", "apps-card");
      card.dataset.card = entry.id;
      card.dataset.key = entry.id;
      const head = el("header");
      const works = el("span", "state-ok");
      const mark = el("span", "", "✓ ");
      mark.setAttribute("aria-hidden", "true");
      works.append(mark, t("app_lib_works"));
      head.append(el("h3", "", entry.name), works);
      card.append(head, el("p", "", t(`card_${entry.room ? Object.values(entry.cells).some((cell) => cell.state === "seen") ? "seen" : "room" : entry.id}_what`)), el("ul", "apps-nodes"));
      const buttons = el("div", "ck-buttons");
      if (entry.id === "blender" && entry.can_check) {
        const use = el("button", "btn", t("rn_use"));
        use.type = "button";
        use.id = "ck-use-blender";
        use.addEventListener("click", () => rendering() ? showRender() : useBlender());
        buttons.append(use);
      }
      if (entry.can_check) buttons.append(tryAgain(entry));
      if (entry.room) buttons.append(appButton(t("app_hand"), () => openChoice(entry.id, entry.name)));
      card.append(buttons);
      return card;
    }));
  }
  arrive(box, "apps-cards");
  if ($("ck-use-blender")) {
    $("ck-use-blender").textContent = rendering() ? t("rn_see", { p: `${num(renderData.total ? renderData.done / renderData.total * 100 : 0)} %` }) : t("rn_use");
  }
  $("apps-lib-empty").hidden = data.library.length > 0;
  const nodes = new Map(data.nodes.map((node) => [node.id, node]));
  for (const card of box.children) {
    const entry = data.library.find((one) => one.id === card.dataset.card);
    card.querySelector(".apps-nodes").replaceChildren(...Object.entries(entry.cells).map(([id, cell]) => {
      const item = el("li", cell.state === "checked" ? "" : "muted");
      item.append(el("strong", "", nodes.has(id) ? appLabel(nodes.get(id)) : id), ` ${appCellText(cell)}`);
      return item;
    }));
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
    if (link === current) {
      // On a phone the menu scrolls sideways: bring a newly opened page's link into it.
      const side = link.closest(".side");
      if (!link.hasAttribute("aria-current") && side.scrollWidth > side.clientWidth) {
        const box = link.getBoundingClientRect(), frame = side.getBoundingClientRect();
        side.scrollLeft += box.left - frame.left - (frame.width - box.width) / 2;
      }
      link.setAttribute("aria-current", "page");
    } else link.removeAttribute("aria-current");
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
    refold(body, () => { apply(open); relayout(); });
    localStorage.setItem(key, open ? "0" : "1");
  });
}

function draw() {
  keepFocus(drawNow);
}

function drawNow() {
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
    if (usageData) drawUsage(last, usageData.types);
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
  together();
  // A section opens once, when it has something to show.
  const place = `${route}/${routeArg}`;
  if (state === "cargando" || place === shownPlace) return;
  enter(shownPlace === null && $("splash") ? 950 : 0); // behind the opening animation
  shownPlace = place;
}
let shownPlace = null;

// A folded window becomes a bar across the page, and the window that shared
// its row takes the whole row, so folding leaves no hole.
function relayout() {
  const wins = [...document.querySelectorAll(".grid > .win")].filter((win) => win.offsetParent);
  // Shorter for a moment while it measures, the page would lose its place at the end.
  document.body.style.minHeight = `${document.documentElement.scrollHeight}px`;
  for (const win of wins) win.classList.remove("wide");
  const rows = new Map();
  for (const win of wins) rows.set(win.offsetTop, [...(rows.get(win.offsetTop) ?? []), win]);
  for (const row of rows.values()) {
    if (row.some((win) => win.classList.contains("folded"))) for (const win of row) win.classList.add("wide");
  }
  document.body.style.minHeight = "";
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
      if (Date.now() - usageMs > 30000) { // a month of jobs: it hardly changes
        const usage = await fetch("/api/v1/usage", { cache: "no-store" });
        if (usage.ok) [usageData, usageMs] = [await usage.json(), Date.now()];
      }
    }
    if (route === "builds") {
      const answer = await fetch("/api/v1/reuse", { cache: "no-store" });
      if (!answer.ok) throw new Error(String(answer.status));
      reuseData = await answer.json();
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
      renderData = await renderState();
      sheetData = await sheetState();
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
    move($("master-state"), [{ opacity: 0.45 }, { opacity: 1 }], { duration: 400, easing: "steps(4)" });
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
for (const id of ["apps-f-node", "apps-f-kind"]) $(id).addEventListener("change", () => draw());
$("apps-f-search").addEventListener("input", () => draw());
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
