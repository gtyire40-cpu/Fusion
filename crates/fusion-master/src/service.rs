//! Alfa 1b: services, several processes of a program started together in
//! one private network, each with its name there (`head-0`, `worker-1`),
//! for programs that spread themselves over several machines (Ray, Dask,
//! MPI...). A service is the jobs of one run: no table of its own.
//!
//! A role may come `after` another: its members wait in the queue until
//! every member of that role has run for [`READY_SECS`], and if that role
//! says `ready: { port }`, their programs start only once that port
//! answers in the private network (the Worker checks, see
//! fusion-worker's net.rs).
//!
//! A member that fails is started again up to `restart` times (the job
//! retries: same name and address, waiting 1, 2, 4... s). When a
//! `critical` member ends for good, the whole service stops.
//!
//! `main` is the user's program: one more member, `main-0`, critical, so
//! the service stops when it ends. `fusion service run` starts the
//! service, shows main's output as it comes, fetches its results and exits
//! with its exit code.
//!
//! A member on a Worker its owner paused, or that was drained, is stopped
//! and queued again on another Worker, without using a restart (as a job
//! stopped for a higher-priority one): the others would take it for dead.
//!
//! shortcut: a paused Worker froze it already, so it gets no warning: it
//! is killed after the Worker's 5 s grace (design 6.5 wanted 30 s).

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use fusion_i18n::t;
use rusqlite::{Connection, OptionalExtension, params};

use crate::{
    jobs::{self, SubmitOptions},
    open_database,
};

/// How long a member may run unless its template says.
const MEMBER_TIMEOUT_SECS: u64 = 30 * 86_400;
/// How long the members a role comes after must have run first.
const READY_SECS: i64 = 3;

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Template {
    pub name: String,
    pub roles: BTreeMap<String, Role>,
    /// The user's program; read as the role `main`.
    #[serde(default)]
    pub main: Option<Role>,
    /// Alfa 1c: a group, whose members start only all at once, and all
    /// start again when one fails (see [`crate::jobs`]'s place_groups).
    #[serde(default)]
    pub group: bool,
    /// In a group: times the whole group starts again (at most 10).
    #[serde(default)]
    pub restart: u32,
    /// In a group: how long it may wait for room for all its members
    /// before it fails (none: for ever).
    pub group_wait_secs: Option<u64>,
}

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Role {
    /// A job type the Workers allow, with `"sandbox": true`.
    #[serde(rename = "type")]
    pub job_type: String,
    #[serde(default = "one")]
    pub count: u32,
    #[serde(default)]
    pub args: Vec<String>,
    /// Workers for its members, in turn. Empty: the Master chooses.
    #[serde(default)]
    pub nodes: Vec<String>,
    pub timeout_secs: Option<u64>,
    /// The role whose members must be ready before these start.
    pub after: Option<String>,
    /// When its members are ready: once this port answers.
    pub ready: Option<Ready>,
    /// Times a member that fails is started again (at most 10).
    #[serde(default)]
    pub restart: u32,
    /// When one of its members ends for good, the whole service stops.
    #[serde(default)]
    pub critical: bool,
    /// The version its job type must declare on the Worker (e.g. one Open
    /// MPI for all).
    pub version: Option<String>,
    /// Its members get the files given to `service run` too, not only main.
    #[serde(default)]
    pub files: bool,
}

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ready {
    pub port: u16,
}

fn one() -> u32 {
    1
}

fn plain(name: &str, longest: usize) -> bool {
    !name.is_empty()
        && name.len() <= longest
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Reads and checks a template.
pub fn parse(text: &str) -> Result<Template> {
    let mut template: Template = serde_json::from_str(text).with_context(|| {
        fusion_i18n::t!(
            "invalid service template",
            "plantilla de servicio no válida"
        )
    })?;
    if template.roles.contains_key("main") {
        bail!(
            "{}",
            fusion_i18n::t!(
                "no role may be called main: it is the name of the template's main program",
                "ningún rol se puede llamar main: es el nombre del programa principal de la plantilla"
            )
        );
    }
    if let Some(mut main) = template.main.take() {
        if main.count != 1 {
            bail!(
                "{}",
                fusion_i18n::t!(
                    "main has one member: no count",
                    "main tiene un solo miembro: no lleva count"
                )
            );
        }
        main.critical = true;
        template.roles.insert("main".to_owned(), main);
    }
    if !plain(&template.name, 40) {
        bail!(fusion_i18n::t!(
            "template name: use 1 to 40 letters, digits, - or _",
            "nombre de plantilla: usa de 1 a 40 letras, cifras, - o _"
        ));
    }
    if template.roles.is_empty() {
        bail!(
            "{}",
            fusion_i18n::t!("the template has no roles", "la plantilla no tiene roles")
        );
    }
    if !template.group && (template.restart > 0 || template.group_wait_secs.is_some()) {
        bail!(fusion_i18n::t!(
            "restart and group_wait_secs on the template are for a group (\"group\": true)",
            "restart y group_wait_secs en la plantilla son para un grupo (\"group\": true)"
        ));
    }
    if template.restart > 10 {
        bail!(fusion_i18n::t!(
            "restart must be 10 or less",
            "restart tiene que ser 10 o menos"
        ));
    }
    let mut members = 0;
    for (name, role) in &template.roles {
        if !plain(name, 20) {
            bail!(fusion_i18n::t!(
                "role {name:?}: use 1 to 20 letters, digits, - or _",
                "rol {name:?}: usa de 1 a 20 letras, cifras, - o _"
            ));
        }
        if !(1..=64).contains(&role.count) {
            bail!(fusion_i18n::t!(
                "role {name}: count must be 1 to 64",
                "rol {name}: count tiene que ir de 1 a 64"
            ));
        }
        if role.restart > 10 {
            bail!(fusion_i18n::t!(
                "role {name}: restart must be 10 or less",
                "rol {name}: restart tiene que ser 10 o menos"
            ));
        }
        if template.group && role.restart > 0 {
            bail!(fusion_i18n::t!(
                "role {name}: in a group the whole group starts again: put restart on the template",
                "rol {name}: en un grupo vuelve a empezar el grupo entero: pon restart en la plantilla"
            ));
        }
        members += role.count;
        // Each role reaches one without `after` in fewer steps than there
        // are roles: no loops.
        let mut before = role.after.as_ref();
        for _ in 0..template.roles.len() {
            let Some(other) = before else { break };
            let Some(spec) = template.roles.get(other) else {
                bail!(fusion_i18n::t!(
                    "role {name}: after {other:?}, which is not a role of the template",
                    "rol {name}: after {other:?}, que no es un rol de la plantilla"
                ));
            };
            before = spec.after.as_ref();
        }
        if before.is_some() {
            bail!(fusion_i18n::t!(
                "role {name}: its `after` roles go round in a loop",
                "rol {name}: sus roles `after` forman un círculo"
            ));
        }
    }
    if members > 254 {
        bail!(fusion_i18n::t!(
            "a service has at most 254 members ({members})",
            "un servicio tiene como mucho 254 miembros ({members})"
        ));
    }
    if template.group {
        // Without any one of them the others cannot go on.
        for role in template.roles.values_mut() {
            role.critical = true;
        }
    }
    Ok(template)
}

/// `fusion service start`: queues every member of the template (its JSON
/// `text`) in a new private network; `args` and `files` go to its main.
/// Returns the service ID.
pub fn start(
    data_dir: &Path,
    text: &str,
    args: &[String],
    files: &[(PathBuf, String)],
) -> Result<String> {
    let template = parse(text)?;
    let extra = !args.is_empty() || !files.is_empty();
    if extra && !template.roles.contains_key("main") {
        bail!(fusion_i18n::t!(
            "arguments and --file are for the template's main, and it has none",
            "los argumentos y --file son para el main de la plantilla, y no tiene"
        ));
    }
    let id = format!(
        "{}-{}",
        template.name,
        &uuid::Uuid::new_v4().simple().to_string()[..8]
    );
    let inputs = jobs::store_inputs(data_dir, files)?;
    let mut connection = open_database(data_dir)?;
    // All members at once: the dispatcher must never see one without its
    // name and waits, nor a member before the others' names exist.
    let connection =
        connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    for (role, spec) in &template.roles {
        let main = role == "main";
        for index in 0..spec.count {
            let options = SubmitOptions {
                node: (!spec.nodes.is_empty())
                    .then(|| spec.nodes[index as usize % spec.nodes.len()].clone()),
                job_type: spec.job_type.clone(),
                args: if main {
                    [spec.args.as_slice(), args].concat()
                } else {
                    spec.args.clone()
                },
                // None: a default, which a job type with a shorter maximum
                // cuts; it is set to MEMBER_TIMEOUT_SECS below.
                timeout_secs: spec.timeout_secs,
                retries: spec.restart,
                // Any failure but a refusal (it would be refused again).
                retry_on: ["disconnect", "error", "exit", "timeout", "oom"]
                    .map(str::to_owned)
                    .to_vec(),
                priority: 0,
                memory_max_bytes: None,
                cpu_millicores: None,
                auto_memory: false,
                auto_cpu: false,
                pids_max: None,
                min_cpus: None,
                min_memory_bytes: None,
                architectures: Vec::new(),
                files: Vec::new(),
                type_version: spec.version.clone(),
                network: Some(id.clone()),
                useful_for_secs: None,
                not_before_ms: None,
            };
            let inputs = if main || spec.files { &inputs[..] } else { &[] };
            let queued =
                jobs::queue_piece(&connection, options, inputs, None).and_then(|(job_id, _)| {
                    let (members, ports) = waits(&template, spec);
                    connection.execute(
                        "UPDATE jobs SET member_name = ?2, wait_members = ?3, wait_ports = ?4,
                                member_critical = ?5, timeout_secs = COALESCE(?6, timeout_secs),
                                group_hold = ?7, group_restarts = ?8,
                                group_waits = CASE WHEN ?7 IS NOT NULL THEN ?3 END,
                                group_wait_secs = ?9
                         WHERE job_id = ?1",
                        params![
                            job_id,
                            format!("{role}-{index}"),
                            members,
                            ports,
                            spec.critical,
                            spec.timeout_secs
                                .is_none()
                                .then_some(MEMBER_TIMEOUT_SECS as i64),
                            template.group.then_some(1),
                            template.group.then_some(template.restart),
                            template.group_wait_secs.map(|secs| secs as i64),
                        ],
                    )?;
                    Ok(())
                });
            if let Err(error) = queued {
                // Dropping the transaction takes back the members queued.
                return Err(error.context(format!("queuing {role}-{index}")));
            }
        }
    }
    connection.commit()?;
    println!("{}", t!("Service {id} queued.", "Servicio {id} en cola."));
    println!(
        "{}",
        t!(
            "See it with: fusion service show {id}",
            "Para verlo: fusion service show {id}"
        )
    );
    Ok(id)
}

/// `fusion service run`: [`start`], then main's output as it comes, its
/// results in a folder named after the service, and its exit code. Ctrl+C
/// stops the service.
pub async fn run(
    data_dir: &Path,
    text: &str,
    args: &[String],
    files: &[(PathBuf, String)],
) -> Result<i32> {
    if !parse(text)?.roles.contains_key("main") {
        bail!(
            "{}",
            fusion_i18n::t!(
                "the template has no main: use fusion service start",
                "la plantilla no tiene main: usa fusion service start"
            )
        );
    }
    let id = start(data_dir, text, args, files)?;
    let main: String = open_database(data_dir)?.query_row(
        "SELECT job_id FROM jobs WHERE run_id = ?1 AND member_name = 'main-0'",
        [&id],
        |row| row.get(0),
    )?;
    let told = std::sync::Arc::default();
    let watch = tokio::spawn(watch_members(
        data_dir.to_owned(),
        id.clone(),
        std::sync::Arc::clone(&told),
    ));
    let followed = jobs::job_logs(data_dir, &main, true, false).await;
    watch.abort();
    // What ended main may have come after the watcher's last look.
    tell_news(data_dir, &id, &told);
    followed?;
    let connection = open_database(data_dir)?;
    let (state, exit_code): (String, Option<i32>) = connection.query_row(
        "SELECT state, exit_code FROM jobs WHERE job_id = ?1",
        [&main],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    if ["queued", "dispatched", "running"].contains(&state.as_str()) {
        // Ctrl+C: the logs stopped following before main ended.
        stop_members(&connection, &id)?;
        eprintln!("{}", t!("Service {id} stopped.", "Servicio {id} parado."));
        return Ok(130);
    }
    let has_results: bool = connection.query_row(
        "SELECT COALESCE(outputs_json, '[]') != '[]' FROM jobs WHERE job_id = ?1",
        [&main],
        |row| row.get(0),
    )?;
    if state == "completed" && has_results {
        jobs::fetch_outputs(data_dir, &main, Some(PathBuf::from(&id)))?;
    }
    Ok(match (state.as_str(), exit_code) {
        ("completed", _) => 0,
        (_, Some(code)) if code != 0 => code,
        _ => 1,
    })
}

/// How long a member may wait for a Worker before `service run` says why.
const WAIT_NOTICE_MS: i64 = 30_000;

/// For `service run`: says once, on stderr, about each member that waits
/// long for a Worker (and why) or ends failed, which main's output would
/// not show (e.g. a Ray node that cannot join, or more members than free
/// Workers).
async fn watch_members(data_dir: PathBuf, id: String, told: Told) {
    loop {
        tokio::time::sleep(std::time::Duration::from_secs(5)).await;
        tell_news(&data_dir, &id, &told);
    }
}

/// The (member, state) pairs `service run` has spoken of.
type Told = std::sync::Arc<std::sync::Mutex<std::collections::HashSet<(String, String)>>>;

fn tell_news(data_dir: &Path, id: &str, told: &Told) {
    let Ok(news) = member_news(data_dir, id) else {
        return;
    };
    let mut told = told
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    for (name, state, line) in news {
        if told.insert((name, state)) {
            eprintln!("[fusion] {line}");
        }
    }
}

/// The members of service `id` worth a word now: (name, state, what to say).
fn member_news(data_dir: &Path, id: &str) -> Result<Vec<(String, String, String)>> {
    let connection = open_database(data_dir)?;
    let now = crate::now_unix_ms()?;
    let mut statement = connection.prepare(
        "SELECT member_name, job_id, state, COALESCE(placement, message, ''), created_ms,
                COALESCE(message, '')
         FROM jobs WHERE run_id = ?1 AND member_name IS NOT NULL AND wait_members IS NULL
           AND (state IN ('failed', 'timed_out', 'oom_killed', 'interrupted', 'rejected')
                OR (state = 'queued' AND created_ms < ?2
                    AND COALESCE(not_before_ms, 0) < ?3))
         ORDER BY member_name",
    )?;
    let rows = statement.query_map(params![id, now - WAIT_NOTICE_MS, now], |row| {
        let (name, job, state, why, message): (String, String, String, String, String) = (
            row.get(0)?,
            row.get(1)?,
            row.get(2)?,
            row.get(3)?,
            row.get(5)?,
        );
        let line = if state == "queued" {
            let why = if why.is_empty() {
                t!("no Worker yet", "aún no hay ningún Worker")
            } else {
                why
            };
            t!(
                "{name} is still waiting: {why}",
                "{name} sigue esperando: {why}"
            )
        } else {
            let state = crate::jobs::state_name(&state);
            t!(
                "{name} ended {state}: {message} (its output: fusion job logs {job})",
                "{name} terminó {state}: {message} (su salida: fusion job logs {job})"
            )
        };
        Ok((name, state, line))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// What each member of `fusion ray run` runs, with the Workers' `ray` type
/// (a Python with Ray): `worker`, which joins the cluster, or
/// `main SCRIPT ARGS...`, which starts its head and runs the script there.
const RAY_MEMBER: &str = r#"
import os, subprocess, sys
os.environ["RAY_AUTH_MODE"] = "disabled"  # only this service's members reach its network
# A node whose machine went off is noticed in seconds, not minutes: its
# connections are checked often (the relay resets those to a gone member).
os.environ["RAY_grpc_client_keepalive_time_ms"] = "10000"
os.environ["RAY_grpc_client_keepalive_timeout_ms"] = "10000"
ip = os.environ["FUSION_NET_ADDRESS"].split("/")[0]
ray = os.path.join(os.path.dirname(sys.executable), "ray")
import ray as r  # every node needs the same Ray and Python: say which
print("Ray", r.__version__, "Python", sys.version.split()[0], flush=True)
start = [ray, "start", "--node-ip-address=" + ip, "--disable-usage-stats"]
if sys.argv[1] == "worker":
    # The head's IP, not its name: some of Ray's lookups skip /etc/hosts.
    import socket
    head = socket.gethostbyname("main-0")
    os.execv(ray, start + ["--address=%s:6379" % head, "--block"])
subprocess.run(start + ["--head", "--port=6379", "--include-dashboard=false"], check=True)
os.environ["RAY_ADDRESS"] = "auto"  # the script's ray.init() joins this cluster
code = subprocess.run([sys.executable] + sys.argv[2:]).returncode
subprocess.run([ray, "stop"], capture_output=True)
sys.exit(code)
"#;

/// `fusion ray run`: the template of a Ray cluster whose head is main,
/// which runs the script sent as the input `script`, and `workers` more
/// nodes. Each member takes a whole Worker, as Ray uses all its CPUs.
pub fn ray_template(workers: u32, script: &str) -> String {
    let member = |role: &str| vec!["-c".to_owned(), RAY_MEMBER.to_owned(), role.to_owned()];
    let mut main = member("main");
    main.push(format!("in/{script}"));
    let mut roles = serde_json::json!({});
    if workers > 0 {
        roles["worker"] = serde_json::json!({ "type": "ray", "count": workers,
            "args": member("worker"), "after": "main", "restart": 2 });
    }
    serde_json::json!({
        "name": "ray",
        "roles": roles,
        "main": { "type": "ray", "args": main, "ready": { "port": 6379 } }
    })
    .to_string()
}

/// `fusion mpi run`: the template of a group of `ranks` MPI processes,
/// main (rank 0, which runs `mpirun`) and the agents it starts the others
/// through (see fusion-worker's mpi.rs), with the Workers' `mpi` type (the
/// `mpi` adapter) of Open MPI `version`. `program` is an input file, which
/// every member gets. Each member takes a whole Worker.
pub fn mpi_template(ranks: u32, program: &str, version: &str) -> String {
    let others = ranks.saturating_sub(1);
    let hosts = std::iter::once("main-0".to_owned())
        .chain((0..others).map(|index| format!("rank-{index}")))
        .collect::<Vec<_>>()
        .join(",");
    let mut main = serde_json::json!({ "type": "mpi", "args": ["main", hosts, program],
                                       "version": version });
    let mut roles = serde_json::json!({});
    if others > 0 {
        // 7077: where the agents listen (fusion-worker's mpi::AGENT_PORT).
        roles["rank"] = serde_json::json!({ "type": "mpi", "count": others, "args": ["agent"],
            "ready": { "port": 7077 }, "files": true, "version": version });
        main["after"] = "rank".into();
    }
    serde_json::json!({ "name": "mpi", "group": true, "roles": roles, "main": main }).to_string()
}

/// For a member of `role`: the members it waits for ("head-0,head-1") and
/// "name:port" of those whose port must answer, if any.
fn waits(template: &Template, role: &Role) -> (Option<String>, Option<String>) {
    let Some((after, spec)) = role
        .after
        .as_ref()
        .and_then(|after| template.roles.get_key_value(after))
    else {
        return (None, None);
    };
    let names: Vec<String> = (0..spec.count)
        .map(|index| format!("{after}-{index}"))
        .collect();
    let ports = spec.ready.as_ref().map(|ready| {
        names
            .iter()
            .map(|name| format!("{name}:{}", ready.port))
            .collect::<Vec<_>>()
            .join(" ")
    });
    (Some(names.join(",")), ports)
}

/// Each dispatcher round: a waiting member starts once the members it
/// waits for have run for [`READY_SECS`]; it is cancelled if one of them
/// ended (or never existed) first, so it never waits for ever.
pub(crate) fn release(connection: &Connection) -> Result<()> {
    let waiting = connection
        .prepare_cached(
            "SELECT job_id, run_id, wait_members FROM jobs
             WHERE state = 'queued' AND wait_members IS NOT NULL",
        )?
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let now = crate::now_unix_ms()?;
    for (job_id, run, members) in waiting {
        let mut ready = true;
        let mut gone = None;
        for name in members.split(',') {
            let state: Option<(String, Option<i64>)> = connection
                .prepare_cached(
                    "SELECT state, started_ms FROM jobs WHERE run_id = ?1 AND member_name = ?2
                     ORDER BY created_ms DESC LIMIT 1",
                )?
                .query_row(params![run, name], |row| Ok((row.get(0)?, row.get(1)?)))
                .optional()?;
            match state {
                Some((state, started)) if state == "running" => {
                    ready &= started.is_some_and(|started| now - started >= READY_SECS * 1000);
                }
                Some((state, _)) if state == "queued" || state == "dispatched" => ready = false,
                _ => {
                    gone = Some(name.to_owned());
                    break;
                }
            }
        }
        if let Some(name) = gone {
            connection.execute(
                "UPDATE jobs SET state = 'cancelled', cancel_requested = 1, finished_ms = ?2,
                        message = ?3
                 WHERE job_id = ?1 AND state = 'queued'",
                params![
                    job_id,
                    now,
                    format!("not started: {name} ended before it was ready")
                ],
            )?;
        } else if ready {
            connection.execute(
                "UPDATE jobs SET wait_members = NULL WHERE job_id = ?1",
                [&job_id],
            )?;
        }
    }
    Ok(())
}

/// Each dispatcher round: the services with a critical member that ended
/// for good (not queued again for a restart) and members still alive are
/// stopped.
pub(crate) fn stop_after_critical(connection: &Connection) -> Result<()> {
    let lost = connection
        .prepare_cached(
            "SELECT DISTINCT critical.run_id FROM jobs AS critical
             WHERE critical.member_critical = 1
               AND critical.state NOT IN ('queued', 'dispatched', 'running')
               AND EXISTS (SELECT 1 FROM jobs AS other WHERE other.run_id = critical.run_id
                           AND other.state IN ('queued', 'dispatched', 'running')
                           AND other.cancel_requested = 0)",
        )?
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for run in lost {
        stop_members(connection, &run)?;
    }
    hold_groups(connection)
}

/// Alfa 1c: in a group with a member queued again (to start again, or
/// moved off a paused Worker), the others stop and wait with it, without
/// using attempts, so the whole group starts again at once.
fn hold_groups(connection: &Connection) -> Result<()> {
    const HELD: &str =
        "run_id IN (SELECT run_id FROM jobs WHERE group_hold = 1 AND state = 'queued')";
    connection.execute(
        &format!(
            "UPDATE jobs SET {},
                    node_id = CASE WHEN placement IS NULL THEN node_id ELSE '' END,
                    placement = CASE WHEN placement IS NULL THEN NULL ELSE '{}' END
             WHERE group_hold = 0 AND state = 'queued' AND {HELD}",
            jobs::GROUP_HOLD,
            jobs::CHOOSING
        ),
        [],
    )?;
    let stopped = connection
        .prepare_cached(&format!(
            "UPDATE jobs SET cancel_requested = 1, preempted = 1
             WHERE group_hold = 0 AND cancel_requested = 0 AND state IN {} AND {HELD}
             RETURNING job_id",
            jobs::ACTIVE_STATES
        ))?
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for job_id in stopped {
        jobs::append_system_log(
            connection,
            &job_id,
            &fusion_i18n::t!(
                "another member of its group stopped: stopped to start again with the group",
                "otro miembro de su grupo se paró: parado para empezar otra vez con el grupo"
            ),
        )?;
    }
    Ok(())
}

/// Each dispatcher round: asks the Workers in `held` (node → why) to stop
/// their service members, which are then queued again elsewhere.
pub(crate) fn move_off_held(
    connection: &Connection,
    held: &std::collections::HashMap<String, String>,
) -> Result<()> {
    for (node, why) in held {
        let moved = connection
            .prepare_cached(&format!(
                "UPDATE jobs SET cancel_requested = 1, preempted = 1
                 WHERE node_id = ?1 AND member_name IS NOT NULL AND cancel_requested = 0
                   AND state IN {}
                 RETURNING job_id",
                jobs::ACTIVE_STATES
            ))?
            .query_map([node], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for job_id in moved {
            jobs::append_system_log(
                connection,
                &job_id,
                &fusion_i18n::t!(
                    "its Worker is {why}: stopped to run on another Worker",
                    "su Worker está {why}: parado para ejecutarse en otro Worker"
                ),
            )?;
        }
    }
    Ok(())
}

/// The service a name or the start of one stands for.
fn resolve(connection: &Connection, service: &str) -> Result<String> {
    if service.len() < 3 || !plain(service, 64) {
        bail!(fusion_i18n::t!(
            "{service:?} is not a service ID (or the start of one, at least 3 characters)",
            "{service:?} no es un ID de servicio (ni el principio de uno, de al menos 3 caracteres)"
        ));
    }
    let found = connection
        .prepare(
            "SELECT DISTINCT run_id FROM jobs WHERE member_name IS NOT NULL
             AND substr(run_id, 1, length(?1)) = ?1 LIMIT 2",
        )?
        .query_map([service], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    match found.as_slice() {
        [one] => Ok(one.clone()),
        [] => bail!("no service {service}"),
        _ => bail!(fusion_i18n::t!(
            "{service} is the start of more than one service: give more of it",
            "{service} es el principio de más de un servicio: da más caracteres"
        )),
    }
}

/// Cancels the members that have not ended: (waiting, running).
fn stop_members(connection: &Connection, id: &str) -> Result<(usize, usize)> {
    let now = crate::now_unix_ms()?;
    let waiting = connection.execute(
        "UPDATE jobs SET state = 'cancelled', cancel_requested = 1, finished_ms = ?2,
                message = 'service stopped before it started'
         WHERE run_id = ?1 AND state = 'queued'",
        params![id, now],
    )?;
    let running = connection.execute(
        &format!(
            "UPDATE jobs SET cancel_requested = 1, preempted = 0
             WHERE run_id = ?1 AND state IN {}",
            jobs::ACTIVE_STATES
        ),
        [id],
    )?;
    Ok((waiting, running))
}

/// `fusion service stop`.
pub fn stop(data_dir: &Path, service: &str) -> Result<()> {
    let connection = open_database(data_dir)?;
    let id = resolve(&connection, service)?;
    let (waiting, running) = stop_members(&connection, &id)?;
    println!(
        "{}",
        t!(
            "Service {id}: {waiting} waiting member(s) cancelled, {running} running member(s) being stopped.",
            "Servicio {id}: {waiting} miembro(s) en espera cancelados, {running} miembro(s) en marcha parándose."
        )
    );
    Ok(())
}

/// `fusion service list`: the latest services and how many members of
/// each wait, run or ended.
pub fn list(data_dir: &Path) -> Result<()> {
    let connection = open_database(data_dir)?;
    let rows = connection
        .prepare(
            "SELECT run_id, MIN(created_ms),
                    SUM(state IN ('queued', 'dispatched', 'running')), COUNT(*)
             FROM jobs WHERE member_name IS NOT NULL
             GROUP BY run_id ORDER BY MIN(created_ms) DESC LIMIT 50",
        )?
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, i64>(3)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if rows.is_empty() {
        println!("{}", t!("No services.", "No hay servicios."));
    }
    for (id, _, alive, total) in rows {
        println!(
            "{}",
            t!(
                "{id}  {alive}/{total} member(s) waiting or running",
                "{id}  {alive}/{total} miembro(s) en espera o en marcha"
            )
        );
    }
    Ok(())
}

/// `fusion service show`: each member, its address, Worker and state.
pub fn show(data_dir: &Path, service: &str) -> Result<()> {
    let connection = open_database(data_dir)?;
    let id = resolve(&connection, service)?;
    println!("{}", t!("Service: {id}", "Servicio: {id}"));
    let rows = connection
        .prepare(
            "SELECT member_name, net_address, COALESCE(nodes.node_name, ''),
                    CASE WHEN wait_members IS NOT NULL AND state = 'queued'
                         THEN 'waiting' ELSE state END, job_id
             FROM jobs LEFT JOIN nodes USING (node_id)
             WHERE run_id = ?1 AND member_name IS NOT NULL
             ORDER BY CAST(substr(net_address, 9, instr(net_address, '/') - 9) AS INTEGER)",
        )?
        .query_map([&id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (name, address, node, state, job_id) in rows {
        let node = if node.is_empty() {
            "-".to_owned()
        } else {
            node
        };
        let state = crate::jobs::state_name(&state);
        println!("  {name:<12} {address:<15} {node:<16} {state:<10} {job_id}");
    }
    let lost = connection
        .prepare(
            "SELECT member_name, state FROM jobs WHERE run_id = ?1 AND member_critical = 1
             AND state NOT IN ('queued', 'dispatched', 'running') ORDER BY finished_ms",
        )?
        .query_map([&id], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (name, state) in lost {
        let state = crate::jobs::state_name(&state);
        println!(
            "{}",
            t!(
                "{name} is critical and ended ({state}): the service was stopped.",
                "{name} es crítico y terminó ({state}): el servicio se paró."
            )
        );
    }
    println!(
        "{}",
        t!(
            "A member's output: fusion job logs <job ID>",
            "Salida de un miembro: fusion job logs <ID del trabajo>"
        )
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn templates_are_checked() {
        let good = parse(
            r#"{ "name": "ray", "roles": {
                "head": { "type": "py", "args": ["-m", "x"] },
                "worker": { "type": "py", "count": 3, "nodes": ["a", "b"] } } }"#,
        )
        .unwrap();
        assert_eq!(good.roles["head"].count, 1);
        assert_eq!(good.roles["worker"].nodes.len(), 2);
        let ray = parse(&ray_template(3, "job.py")).unwrap();
        assert_eq!(ray.roles["worker"].count, 3);
        assert_eq!(ray.roles["main"].args.last().unwrap(), "in/job.py");
        assert_eq!(parse(&ray_template(0, "job.py")).unwrap().roles.len(), 1);
        let ordered = parse(
            r#"{ "name": "ray", "roles": {
                "head": { "type": "py", "count": 2, "ready": { "port": 6379 } },
                "worker": { "type": "py", "after": "head" },
                "last": { "type": "py", "after": "worker" } } }"#,
        )
        .unwrap();
        assert_eq!(
            waits(&ordered, &ordered.roles["worker"]),
            (
                Some("head-0,head-1".into()),
                Some("head-0:6379 head-1:6379".into())
            )
        );
        assert_eq!(
            waits(&ordered, &ordered.roles["last"]),
            (Some("worker-0".into()), None)
        );
        assert_eq!(waits(&ordered, &ordered.roles["head"]), (None, None));
        let with_main = parse(
            r#"{ "name": "ray", "roles": { "head": { "type": "py" } },
                 "main": { "type": "py", "after": "head" } }"#,
        )
        .unwrap();
        assert!(with_main.roles["main"].critical);
        assert_eq!(
            waits(&with_main, &with_main.roles["main"]).0.as_deref(),
            Some("head-0")
        );
        for bad in [
            r#"{ "name": "a b", "roles": { "x": { "type": "py" } } }"#,
            r#"{ "name": "ok", "roles": {} }"#,
            r#"{ "name": "ok", "roles": { "x y": { "type": "py" } } }"#,
            r#"{ "name": "ok", "roles": { "x": { "type": "py", "count": 0 } } }"#,
            r#"{ "name": "ok", "roles": { "x": { "type": "py", "after": "y" } } }"#,
            r#"{ "name": "ok", "roles": { "x": { "type": "py", "after": "x" } } }"#,
            r#"{ "name": "ok", "roles": { "x": { "type": "py", "restart": 11 } } }"#,
            r#"{ "name": "ok", "roles": { "main": { "type": "py" } } }"#,
            r#"{ "name": "ok", "roles": { "x": { "type": "py" } },
                 "main": { "type": "py", "count": 2 } }"#,
            r#"{ "name": "ok", "roles": { "x": { "type": "py" } },
                 "main": { "type": "py", "after": "y" } }"#,
            r#"{ "name": "ok", "roles": { "x": { "type": "py", "after": "y" },
                 "y": { "type": "py", "after": "x" } } }"#,
            r#"{ "name": "ok", "roles": { "x": { "type": "py", "ready": { "port": 70000 } } } }"#,
            r#"{ "name": "ok", "roles": { "a": { "type": "py", "count": 64 },
                 "b": { "type": "py", "count": 64 }, "c": { "type": "py", "count": 64 },
                 "d": { "type": "py", "count": 64 } } }"#,
            r#"{ "name": "ok", "restart": 1, "roles": { "x": { "type": "py" } } }"#,
            r#"{ "name": "ok", "group_wait_secs": 9, "roles": { "x": { "type": "py" } } }"#,
            r#"{ "name": "ok", "group": true, "roles": { "x": { "type": "py", "restart": 1 } } }"#,
            r#"{ "name": "ok", "group": true, "restart": 11, "roles": { "x": { "type": "py" } } }"#,
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
        for ranks in [1, 3] {
            let mpi = parse(&mpi_template(ranks, "sum.py", "Open MPI 4.1.6")).expect("mpi");
            assert!(mpi.group);
            // main, and the role `rank` when there are more processes.
            assert_eq!(mpi.roles.len(), if ranks > 1 { 2 } else { 1 });
        }
        let mpi = parse(&mpi_template(3, "sum.py", "Open MPI 4.1.6")).expect("mpi");
        assert_eq!(mpi.roles["main"].args[1], "main-0,rank-0,rank-1");
        assert_eq!(mpi.roles["rank"].count, 2);
        // In a group every member is critical.
        let group = parse(r#"{ "name": "g", "group": true, "roles": { "x": { "type": "py" } } }"#)
            .expect("a group");
        assert!(group.roles["x"].critical);
    }
}
