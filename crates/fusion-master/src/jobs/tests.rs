use super::*;
use fusion_proto::v1::{JobAccept, JobComplete, JobProgress, JobStart};

fn setup() -> Result<(tempfile::TempDir, Connection)> {
    let directory = tempfile::tempdir()?;
    crate::initialize_database(directory.path())?;
    let connection = open_database(directory.path())?;
    connection.execute(
        "INSERT INTO nodes (node_id, node_name, protocol_version, last_seen_ms)
             VALUES ('node-a', 'worker-a', '2', 0), ('node-b', 'worker-b', '2', 0)",
        [],
    )?;
    Ok((directory, connection))
}

#[test]
fn the_dispatcher_pass_reads_only_active_jobs() -> Result<()> {
    let (_directory, connection) = setup()?;
    for query in [
        "SELECT EXISTS (SELECT 1 FROM jobs WHERE freeze_wanted = 1 AND state = 'running')"
            .to_owned(),
        "SELECT job_id FROM jobs WHERE dispatch_session = 's' AND state = 'running'".to_owned(),
        format!(
            "SELECT job_id FROM jobs WHERE dispatch_session = 's' AND state IN {ACTIVE_STATES}"
        ),
        "SELECT job_id FROM jobs WHERE waits_for = 'j' AND state = 'queued'".to_owned(),
    ] {
        let plan = connection
            .prepare(&format!("EXPLAIN QUERY PLAN {query}"))?
            .query_map([], |row| row.get::<_, String>(3))?
            .collect::<rusqlite::Result<Vec<_>>>()?
            .join("; ");
        assert!(
            !plan.contains("SCAN jobs") || plan.contains("USING"),
            "{query}: {plan}"
        );
        assert!(plan.contains("INDEX"), "{query}: {plan}");
    }
    Ok(())
}

fn options(retries: u32) -> SubmitOptions {
    SubmitOptions {
        files: Vec::new(),
        type_version: None,
        network: None,
        useful_for_secs: None,
        not_before_ms: None,
        node: Some("worker-a".to_owned()),
        job_type: "echo".to_owned(),
        args: vec!["hi".to_owned()],
        timeout_secs: Some(60),
        retries,
        retry_on: Vec::new(),
        priority: 0,
        memory_max_bytes: None,
        cpu_millicores: None,
        auto_memory: false,
        auto_cpu: false,
        pids_max: None,
        min_cpus: None,
        min_memory_bytes: None,
        architectures: Vec::new(),
    }
}

fn submit(dir: &Path, retries: u32) -> Result<String> {
    submit_job(dir, options(retries))
}

#[test]
fn more_memory_than_the_chosen_machine_has_is_refused_at_once() -> Result<()> {
    let (directory, connection) = setup()?;
    let too_much = |bytes: u64| SubmitOptions {
        memory_max_bytes: Some(bytes),
        ..options(0)
    };
    // Nothing known of it yet: queued as before.
    submit_job(directory.path(), too_much(64 << 30))?;
    connection.execute(
        "UPDATE nodes SET capabilities_json = '{\"memory\":{\"total_bytes\":8589934592}}'
         WHERE node_id = 'node-a'",
        [],
    )?;
    let error = submit_job(directory.path(), too_much(9 << 30)).expect_err("never fits");
    assert!(format!("{error:#}").contains("never fit"), "{error:#}");
    submit_job(directory.path(), too_much(8 << 30))?;
    // Without --node the Master chooses among all of them: not refused here.
    submit_job(
        directory.path(),
        SubmitOptions {
            node: None,
            ..too_much(9 << 30)
        },
    )?;
    Ok(())
}

/// The time zone belongs to the whole process, so it runs in its own.
#[test]
fn at_reads_this_machines_clock() -> Result<()> {
    if std::env::var("FUSION_TEST_AT").is_err() {
        let status = std::process::Command::new(std::env::current_exe()?)
            .args(["--exact", "jobs::tests::at_reads_this_machines_clock"])
            .env("FUSION_TEST_AT", "1")
            // Madrid, written out: a minimal system has no zone names.
            .env("TZ", "CET-1CEST,M3.5.0,M10.5.0/3")
            .stdout(std::process::Stdio::null())
            .status()?;
        assert!(status.success());
        return Ok(());
    }
    let now = 1_798_135_200_000; // 2026-12-24 19:00 in Madrid
    let hour = 3_600_000;
    assert_eq!(local_time(now)?, "2026-12-24 19:00 (UTC+01:00)");
    assert_eq!(at_instant("23:00", now)?, now + 4 * hour);
    assert_eq!(at_instant("07:30", now)?, now + 12 * hour + hour / 2);
    assert_eq!(at_instant("19:00", now)?, now + 24 * hour);
    assert_eq!(at_instant("2026-12-25 19:00", now)?, now + 24 * hour);
    for wrong in [
        "2026-12-24 18:59", // gone
        "2027-03-28 02:30", // the clock jumps from 02:00 to 03:00
        "2027-02-30 10:00",
        "24:00",
        "7:30",
        "2026-12-25T23:00",
        "mañana",
        "",
    ] {
        assert!(at_instant(wrong, now).is_err(), "{wrong}");
    }
    // 02:30 comes twice on 31 October 2027: the second, in winter time.
    assert_eq!(
        local_time(at_instant("2027-10-31 02:30", now)?)?,
        "2027-10-31 02:30 (UTC+01:00)"
    );
    // Asked the day before: the next 02:30 is the one that does not exist.
    let eve = at_instant("2027-03-27 12:00", now)?;
    assert!(at_instant("02:30", eve).is_err());
    assert_eq!(at_instant("12:00", eve)?, eve + 23 * hour);
    Ok(())
}

#[test]
fn a_job_with_a_time_waits_for_it_and_that_is_not_queue_time() -> Result<()> {
    let (dir, connection) = setup()?;
    let at = now_unix_ms()? + 3_600_000;
    let later = |node: Option<&str>| SubmitOptions {
        node: node.map(str::to_owned),
        not_before_ms: Some(at),
        cpu_millicores: Some(1000),
        memory_max_bytes: Some(1 << 30),
        ..options(3)
    };
    let pinned = submit_job(dir.path(), later(Some("node-a")))?;
    let free = submit_job(dir.path(), later(None))?;
    let connected = ["node-a".to_owned()];
    let send = || -> Result<Vec<String>> {
        assign_waiting(&connection, &connected, |_| Some(budget()))?;
        let commands =
            collect_commands_for(&connection, "node-a", "s1", protocol::MAX_PROTOCOL, true)?;
        Ok(dispatched(&commands)
            .into_iter()
            .map(|job| job.job_id)
            .collect())
    };
    // Meanwhile the one with --node keeps no room there: another job gets in.
    let now = submit_job(
        dir.path(),
        SubmitOptions {
            node: None,
            cpu_millicores: Some(4000),
            ..options(0)
        },
    )?;
    assert_eq!(send()?, vec![now.clone()]);
    connection.execute("DELETE FROM jobs WHERE job_id = ?1", [now])?;
    // Its time comes: both go, and only the time since then counts as waiting.
    let past = now_unix_ms()? - 1000;
    connection.execute(
        "UPDATE jobs SET not_before_ms = ?1, created_ms = ?1 - 18000000",
        [past],
    )?;
    let mut sent = send()?;
    sent.sort();
    let mut both = vec![pinned.clone(), free];
    both.sort();
    assert_eq!(sent, both);
    connection.execute("UPDATE jobs SET started_ms = ?1 + 1500", [past])?;
    let waits = || -> Result<Vec<i64>> {
        Ok(connection
            .prepare(WAITS)?
            .query_map([0], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    };
    assert_eq!(waits()?, [1500, 1500]);
    // Its Worker goes away: it is queued again and its time is not lost.
    assert!(requeue(&connection, &pinned, "disconnect", "gone")?);
    assert_eq!(waits()?, [1500, 1500]);
    Ok(())
}

#[test]
fn the_store_keeps_only_files_some_job_still_needs() -> Result<()> {
    let (dir, connection) = setup()?;
    let old = std::time::SystemTime::now() - Duration::from_secs(2 * 3600);
    let age = |path: &Path| -> Result<()> {
        fs::File::options()
            .write(true)
            .open(path)?
            .set_modified(old)?;
        Ok(())
    };
    let input = dir.path().join("in.txt");
    fs::write(&input, "needed")?;
    let job = submit_job(
        dir.path(),
        SubmitOptions {
            files: vec![(input.clone(), "in.txt".to_owned())],
            ..options(0)
        },
    )?;
    let store = artifact_store(dir.path());
    let (needed, _) = artifact::hash_file(&input)?;
    age(&store.path(&needed).unwrap())?;
    // A file no job names, and the leftover of a cut upload.
    let orphan = dir.path().join("orphan.txt");
    fs::write(&orphan, "nobody")?;
    let (orphan_id, _) = store.add_file(&orphan)?;
    age(&store.path(&orphan_id).unwrap())?;
    let part = store.dir().join("upload-cut.part");
    fs::write(&part, "half")?;
    age(&part)?;
    assert_eq!(clean_files(dir.path())?, 1);
    assert!(store.path(&needed).is_some(), "a waiting job's file went");
    assert!(store.path(&orphan_id).is_none() && !part.exists());
    // Ended within the last week: kept; longer ago: deleted.
    let day = 86_400_000i64;
    let finished = |ms: i64| {
        connection.execute(
            "UPDATE jobs SET state = 'completed', finished_ms = ?2 WHERE job_id = ?1",
            params![job, now_unix_ms().unwrap() - ms],
        )
    };
    finished(day)?;
    assert_eq!(clean_files(dir.path())?, 0);
    finished(8 * day)?;
    assert_eq!(clean_files(dir.path())?, 1);
    let fetched = fetch_outputs(dir.path(), &job, Some(dir.path().join("out")));
    assert!(
        fetched.is_ok(),
        "a job without results has nothing to fetch"
    );
    Ok(())
}

#[test]
fn jobs_sent_at_once_to_a_network_get_different_addresses() -> Result<()> {
    let (dir, connection) = setup()?;
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                let options = SubmitOptions {
                    network: Some("x".to_owned()),
                    ..options(0)
                };
                queue_job(dir.path(), options).expect("queued");
            });
        }
    });
    let distinct: i64 = connection.query_row(
        "SELECT COUNT(DISTINCT net_address) FROM jobs WHERE run_id = 'x'",
        [],
        |row| row.get(0),
    )?;
    assert_eq!(distinct, 8);
    Ok(())
}

#[test]
fn a_refused_job_copies_no_files_and_a_good_one_is_queued_once() -> Result<()> {
    let (dir, connection) = setup()?;
    let file = dir.path().join("data");
    fs::write(&file, b"data")?;
    let with_file = |network: &str| SubmitOptions {
        files: vec![(file.clone(), "data".to_owned())],
        network: Some(network.to_owned()),
        ..options(0)
    };
    assert!(queue_job(dir.path(), with_file("not a name")).is_err());
    assert!(!dir.path().join("artifacts").exists());
    queue_job(dir.path(), with_file("x"))?;
    let (jobs, address, inputs): (i64, String, String) = connection.query_row(
        "SELECT COUNT(*), net_address, inputs_json FROM jobs",
        [],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    // The trial took the first address and gave it back.
    assert_eq!((jobs, address.as_str()), (1, "10.77.0.1/24"));
    assert!(inputs.contains("\"data\""));
    Ok(())
}

#[test]
fn a_retried_network_job_never_shares_an_address() -> Result<()> {
    let (dir, connection) = setup()?;
    let in_net = || SubmitOptions {
        network: Some("x".to_owned()),
        ..options(0)
    };
    let first = submit_job(dir.path(), in_net())?;
    connection.execute(
        "UPDATE jobs SET state = 'failed' WHERE job_id = ?1",
        [&first],
    )?;
    let second = submit_job(dir.path(), in_net())?;
    retry(dir.path(), &first)?;
    let address = |job: &str| -> Result<String> {
        Ok(connection.query_row(
            "SELECT net_address FROM jobs WHERE job_id = ?1",
            [job],
            |row| row.get(0),
        )?)
    };
    assert_eq!(address(&second)?, "10.77.0.1/24");
    assert_eq!(address(&first)?, "10.77.0.2/24");
    Ok(())
}

#[test]
fn job_files_wait_for_a_worker_that_speaks_them() -> Result<()> {
    let (dir, connection) = setup()?;
    let input = dir.path().join("a=b.txt");
    fs::write(&input, "x")?;
    // A file with `=` in its own name is taken whole.
    let (source, name) = file_argument(input.to_str().unwrap());
    assert_eq!(
        (source.as_path(), name.as_str()),
        (input.as_path(), "a=b.txt")
    );
    let job = submit_job(
        dir.path(),
        SubmitOptions {
            files: vec![(input.clone(), "in.txt".to_owned())],
            ..options(0)
        },
    )?;
    // Not to a Worker before protocol 7, which is told why it waits.
    let old = collect_commands_for(&connection, "node-a", "s1", protocol::OUTPUT_OFFSETS, false)?;
    assert!(dispatched(&old).is_empty());
    let read = || {
        connection.query_row(
            "SELECT message, placement FROM jobs WHERE job_id = ?1",
            [&job],
            |row| {
                Ok((
                    row.get::<_, Option<String>>(0)?,
                    row.get::<_, Option<String>>(1)?,
                ))
            },
        )
    };
    let (message, placement) = read()?;
    assert!(
        message
            .as_deref()
            .unwrap_or("")
            .contains("too old for job files"),
        "{message:?}"
    );
    // Still sent with --node: a later requeue keeps it there.
    assert_eq!(placement, None);
    let sent = dispatched(&collect_commands(&connection, "node-a", "s1")?);
    assert_eq!(read()?.0, None, "the reason it waited went once it left");
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].inputs[0].path, "in.txt");
    assert_eq!(sent[0].inputs[0].size, 1);
    // Too large or unsafe: refused before anything is stored.
    let unsafe_name = SubmitOptions {
        files: vec![(input, "../x".to_owned())],
        ..options(0)
    };
    assert!(submit_job(dir.path(), unsafe_name).is_err());
    Ok(())
}

fn dispatched(commands: &[MasterJobCommand]) -> Vec<JobSubmit> {
    commands
        .iter()
        .filter_map(|command| match &command.command {
            Some(Command::Submit(submit)) => Some(submit.clone()),
            _ => None,
        })
        .collect()
}

fn dispatched_limits(commands: &[MasterJobCommand]) -> Vec<Option<JobLimits>> {
    commands
        .iter()
        .filter_map(|command| match &command.command {
            Some(Command::Submit(submit)) => Some(submit.limits),
            _ => None,
        })
        .collect()
}

fn state(connection: &Connection, job_id: &str) -> String {
    connection
        .query_row(
            "SELECT state FROM jobs WHERE job_id = ?1",
            [job_id],
            |row| row.get(0),
        )
        .expect("job exists")
}

fn event(event: Event) -> WorkerJobEvent {
    WorkerJobEvent {
        event: Some(event),
        ..WorkerJobEvent::default()
    }
}

/// The jobs a Worker from before the attempt ids says it has.
fn has(job_ids: &[String]) -> JobResume {
    JobResume {
        job_ids: job_ids.to_vec(),
        ..JobResume::default()
    }
}

#[test]
fn what_processed_a_job_is_recorded_and_unknown_from_older_workers() -> Result<()> {
    let (dir, connection) = setup()?;
    let versions = |job_id: &str| -> (Option<String>, Option<String>, Option<String>) {
        connection
            .query_row(
                "SELECT worker_version, job_type_version, program_sha256 FROM jobs
                     WHERE job_id = ?1",
                [job_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .expect("job")
    };
    let start = |job_id: &str, start: JobStart| -> Result<()> {
        collect_commands(&connection, "node-a", "s1")?;
        record_event(
            &connection,
            "node-a",
            "s1",
            event(Event::Accept(JobAccept {
                job_id: job_id.to_owned(),
                accepted: true,
                reason: String::new(),
                retry_later: false,
            })),
        )?;
        record_event(&connection, "node-a", "s1", event(Event::Start(start)))
    };
    let job_id = submit(dir.path(), 0)?;
    start(
        &job_id,
        JobStart {
            job_id: job_id.clone(),
            worker_version: "0.1.0".to_owned(),
            job_type_version: "primes-2".to_owned(),
            program_sha256: "ab".repeat(32),
            ..JobStart::default()
        },
    )?;
    assert_eq!(
        versions(&job_id),
        (
            Some("0.1.0".to_owned()),
            Some("primes-2".to_owned()),
            Some("ab".repeat(32))
        )
    );
    // A Worker from before sends nothing: unknown, not empty.
    let job_id = submit(dir.path(), 0)?;
    start(
        &job_id,
        JobStart {
            job_id: job_id.clone(),
            ..JobStart::default()
        },
    )?;
    assert_eq!(versions(&job_id), (None, None, None));
    Ok(())
}

#[test]
fn a_job_without_memory_there_waits_again_without_using_an_attempt() -> Result<()> {
    let (dir, connection) = setup()?;
    let job_id = submit(dir.path(), 0)?;
    let row = |job_id: &str| -> (String, String, i64, i64, Option<i64>) {
        connection
            .query_row(
                "SELECT state, node_id, attempts, max_attempts, not_before_ms FROM jobs
                     WHERE job_id = ?1",
                [job_id],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                    ))
                },
            )
            .expect("job")
    };
    assert_eq!(collect_commands(&connection, "node-a", "s1")?.len(), 1);
    let (_, _, attempts, max_attempts, _) = row(&job_id);
    record_event(
        &connection,
        "node-a",
        "s1",
        event(Event::Accept(JobAccept {
            job_id: job_id.clone(),
            accepted: false,
            reason: "only 100 MiB of memory is free".to_owned(),
            retry_later: true,
        })),
    )?;
    let (state, node, now_attempts, now_max, not_before) = row(&job_id);
    assert_eq!((state.as_str(), node.as_str()), ("queued", "node-a"));
    // Attempts count when sent: one more is given for the next sending.
    assert_eq!((now_attempts, now_max), (attempts, max_attempts + 1));
    assert!(
        not_before.is_some(),
        "it waits a little before trying again"
    );
    // Another one ends there and leaves room: it is sent at once.
    let waits = |job: &str| row(job).4.expect("wait") > now_unix_ms().expect("now");
    connection.execute(
        "UPDATE jobs SET not_before_ms = not_before_ms + 60000 WHERE job_id = ?1",
        [&job_id],
    )?;
    let other = submit(dir.path(), 0)?;
    assert_eq!(collect_commands(&connection, "node-a", "s1")?.len(), 1);
    assert!(waits(&job_id));
    let ended = Event::Complete(JobComplete {
        job_id: other,
        ..JobComplete::default()
    });
    record_event(&connection, "node-a", "s1", event(ended))?;
    assert!(!waits(&job_id));
    assert_eq!(collect_commands(&connection, "node-a", "s1")?.len(), 1);
    let message: Option<String> = connection.query_row(
        "SELECT message FROM jobs WHERE job_id = ?1",
        [&job_id],
        |row| row.get(0),
    )?;
    assert_eq!(message, None, "sent: it no longer waits");
    Ok(())
}

#[test]
fn full_lifecycle_is_recorded() -> Result<()> {
    let (dir, connection) = setup()?;
    let job_id = submit(dir.path(), 0)?;
    let commands = collect_commands(&connection, "node-a", "s1")?;
    assert_eq!(commands.len(), 1);
    assert_eq!(state(&connection, &job_id), "dispatched");
    assert!(collect_commands(&connection, "node-a", "s1")?.is_empty());

    record_event(
        &connection,
        "node-a",
        "s1",
        event(Event::Accept(JobAccept {
            job_id: job_id.clone(),
            accepted: true,
            reason: String::new(),
            retry_later: false,
        })),
    )?;
    record_event(
        &connection,
        "node-a",
        "s1",
        event(Event::Start(JobStart {
            job_id: job_id.clone(),
            started_unix_ms: 1,
            ..JobStart::default()
        })),
    )?;
    record_event(
        &connection,
        "node-a",
        "s1",
        event(Event::Progress(JobProgress {
            job_id: job_id.clone(),
            stream: OutputStream::Stdout as i32,
            data: b"hi\n".to_vec(),
            offset: None,
        })),
    )?;
    record_event(
        &connection,
        "node-a",
        "s1",
        event(Event::Complete(JobComplete {
            job_id: job_id.clone(),
            exit_code: 0,
            finished_unix_ms: 2,
            ..JobComplete::default()
        })),
    )?;
    assert_eq!(state(&connection, &job_id), "completed");
    let log_bytes: i64 = connection.query_row(
        "SELECT log_bytes FROM jobs WHERE job_id = ?1",
        [&job_id],
        |row| row.get(0),
    )?;
    assert_eq!(log_bytes, 3);
    Ok(())
}

#[test]
fn workers_cannot_report_on_jobs_they_do_not_own() -> Result<()> {
    let (dir, connection) = setup()?;
    let job_id = submit(dir.path(), 0)?;
    collect_commands(&connection, "node-a", "s1")?;
    let forged = event(Event::Complete(JobComplete {
        job_id: job_id.clone(),
        exit_code: 0,
        finished_unix_ms: 0,
        ..JobComplete::default()
    }));
    assert!(record_event(&connection, "node-b", "s9", forged.clone()).is_err());
    assert!(record_event(&connection, "node-a", "old-session", forged).is_err());
    assert_eq!(state(&connection, &job_id), "dispatched");
    // A late event of a settled compilation unit (not a job) is quietly
    // ignored and changes nothing.
    let unit = event(Event::Complete(JobComplete {
        job_id: "a-unit-already-settled".to_owned(),
        exit_code: 0,
        finished_unix_ms: 0,
        ..JobComplete::default()
    }));
    record_event(&connection, "node-a", "s1", unit)?;
    assert_eq!(state(&connection, &job_id), "dispatched");
    Ok(())
}

/// Budget of the simulated Workers: 4 CPUs, 4 GiB, runs `echo`.
fn budget() -> fusion_proto::v1::JobSupport {
    fusion_proto::v1::JobSupport {
        types: vec![fusion_proto::v1::JobTypeInfo {
            files: false,
            version: String::new(),
            name: "echo".to_owned(),
            max_timeout_secs: 0,
            not_idempotent: false,
            ..Default::default()
        }],
        cpu_millicores: 4000,
        memory_max_bytes: 4 << 30,
        can_freeze: true,
        master_budget: false,
        ..Default::default()
    }
}

fn node_of(connection: &Connection, job_id: &str) -> (String, Option<String>) {
    connection
        .query_row(
            "SELECT node_id, placement FROM jobs WHERE job_id = ?1",
            [job_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("job")
}

#[test]
fn the_master_chooses_a_worker_within_its_budget_and_again_on_retry() -> Result<()> {
    let (dir, connection) = setup()?;
    let anywhere = |cpus: u32| SubmitOptions {
        node: None,
        cpu_millicores: Some(cpus * 1000),
        memory_max_bytes: Some(1 << 30),
        ..options(1)
    };
    let first = submit_job(dir.path(), anywhere(3))?;
    let second = submit_job(dir.path(), anywhere(3))?;
    let third = submit_job(dir.path(), anywhere(3))?;
    assert_eq!(
        node_of(&connection, &first),
        ("".to_owned(), Some(CHOOSING.to_owned()))
    );
    // Only node-a is connected and runs echo: one 3-CPU job fits its 4.
    let connected = ["node-a".to_owned(), "node-b".to_owned()];
    let only_a = |node: &str| (node == "node-a").then(budget);
    assign_waiting(&connection, &connected, only_a)?;
    let (node, why) = node_of(&connection, &first);
    assert_eq!(node, "node-a");
    let why = why.unwrap_or_default();
    assert!(why.contains("chosen by the Master: worker-a"), "{why}");
    assert!(why.contains("worker-b: an older Fusion"), "{why}");
    let (node, why) = node_of(&connection, &second);
    assert_eq!(node, "");
    assert!(why.unwrap_or_default().contains("not enough for this job"));
    // node-b now runs echo too: the second goes there, the third waits.
    assign_waiting(&connection, &connected, |_| Some(budget()))?;
    assert_eq!(node_of(&connection, &second).0, "node-b");
    assert_eq!(node_of(&connection, &third).0, "");
    // node-b goes before its job is sent: chosen again. Not one sent
    // with --node.
    let there = submit_job(
        dir.path(),
        SubmitOptions {
            node: Some("node-b".to_owned()),
            ..anywhere(1)
        },
    )?;
    assign_waiting(&connection, &connected[..1], |_| Some(budget()))?;
    assert_eq!(node_of(&connection, &first).0, "node-a");
    assert_eq!(node_of(&connection, &second).0, "");
    assert_eq!(node_of(&connection, &there).0, "node-b");
    assign_waiting(&connection, &connected, |_| Some(budget()))?;
    assert_eq!(node_of(&connection, &second).0, "node-b");
    // The same if node-b takes no jobs meanwhile.
    for held in ["paused", "drained", "busy"] {
        let set = |on: i32| {
            connection.execute(
                &format!("UPDATE nodes SET {held} = ?1 WHERE node_id = 'node-b'"),
                [on],
            )
        };
        set(1)?;
        assign_waiting(&connection, &connected, |_| Some(budget()))?;
        assert_eq!(node_of(&connection, &first).0, "node-a", "{held}");
        assert_eq!(node_of(&connection, &second).0, "", "{held}");
        assert_eq!(node_of(&connection, &there).0, "node-b", "{held}");
        set(0)?;
        assign_waiting(&connection, &connected, |_| Some(budget()))?;
        assert_eq!(node_of(&connection, &second).0, "node-b", "{held}");
    }
    // node-a's job is retried after a disconnection: it is chosen again.
    collect_commands(&connection, "node-a", "s1")?;
    interrupt_session(&connection, "s1", false)?;
    assert_eq!(
        node_of(&connection, &first),
        ("".to_owned(), Some(CHOOSING.to_owned()))
    );
    // A job sent with --node keeps it on retry.
    let pinned = submit(dir.path(), 1)?;
    collect_commands(&connection, "node-a", "s2")?;
    interrupt_session(&connection, "s2", false)?;
    assert_eq!(node_of(&connection, &pinned), ("node-a".to_owned(), None));
    Ok(())
}

fn freezes(commands: &[MasterJobCommand]) -> Vec<(String, bool)> {
    commands
        .iter()
        .filter_map(|command| match &command.command {
            Some(Command::Freeze(freeze)) => Some((freeze.job_id.clone(), freeze.frozen)),
            _ => None,
        })
        .collect()
}

#[test]
fn an_urgent_job_freezes_a_lower_one_which_thaws_when_it_ends() -> Result<()> {
    let (dir, connection) = setup()?;
    let start = |job_id: &str| {
        record_event(
            &connection,
            "node-a",
            "s1",
            event(Event::Start(JobStart {
                job_id: job_id.to_owned(),
                ..JobStart::default()
            })),
        )
    };
    let connected = ["node-a".to_owned()];
    let support = |_: &str| Some(budget());
    let low = submit_job(
        dir.path(),
        SubmitOptions {
            node: None,
            priority: -1,
            ..options(0)
        },
    )?;
    assign_waiting(&connection, &connected, support)?;
    collect_commands(&connection, "node-a", "s1")?;
    start(&low)?;
    // A high job that fits nowhere: the low one (the whole budget) is
    // frozen and the high one goes to its Worker.
    let high = submit_job(
        dir.path(),
        SubmitOptions {
            node: None,
            priority: 1,
            cpu_millicores: Some(2000),
            memory_max_bytes: Some(1 << 30),
            ..options(0)
        },
    )?;
    // Memory is not freed by freezing: the low job holds the whole
    // budget's memory, so first give it a limit.
    connection.execute(
        "UPDATE jobs SET memory_max_bytes = ?2 WHERE job_id = ?1",
        params![low, 1i64 << 30],
    )?;
    thaw_frozen(&connection, &connected, support)?;
    assign_waiting(&connection, &connected, support)?;
    let (node, why) = node_of(&connection, &high);
    assert_eq!(node, "node-a");
    assert!(
        why.unwrap_or_default()
            .contains("after freezing 1 lower-priority job(s)"),
        "placement"
    );
    let commands = collect_commands(&connection, "node-a", "s1")?;
    assert_eq!(dispatched(&commands).len(), 1);
    assert_eq!(freezes(&commands), vec![(low.clone(), true)]);
    assert!(system_log(&connection, &low).contains("frozen to make room"));
    // Sent once; it stays frozen while the high job runs.
    start(&high)?;
    thaw_frozen(&connection, &connected, support)?;
    assert!(freezes(&collect_commands(&connection, "node-a", "s1")?).is_empty());
    // A job of its own priority may not take its room meanwhile.
    let normal = submit_job(
        dir.path(),
        SubmitOptions {
            node: None,
            priority: -1,
            cpu_millicores: Some(1000),
            memory_max_bytes: Some(1 << 30),
            ..options(0)
        },
    )?;
    assign_waiting(&connection, &connected, support)?;
    assert_eq!(node_of(&connection, &normal).0, "");
    // The high job ends: the low one thaws before the other is placed.
    record_event(&connection, "node-a", "s1", complete(&high))?;
    thaw_frozen(&connection, &connected, support)?;
    assign_waiting(&connection, &connected, support)?;
    assert_eq!(node_of(&connection, &normal).0, "");
    let commands = collect_commands(&connection, "node-a", "s1")?;
    assert_eq!(freezes(&commands), vec![(low.clone(), false)]);
    assert!(system_log(&connection, &low).contains("thawed"));
    Ok(())
}

#[test]
fn without_freezing_an_urgent_job_stops_a_lower_one_which_is_queued_again() -> Result<()> {
    let (dir, connection) = setup()?;
    let start = |job_id: &str| {
        record_event(
            &connection,
            "node-a",
            "s1",
            event(Event::Start(JobStart {
                job_id: job_id.to_owned(),
                ..JobStart::default()
            })),
        )
    };
    let connected = ["node-a".to_owned()];
    // A Worker without cgroups: it cannot freeze.
    let support = |_: &str| {
        Some(fusion_proto::v1::JobSupport {
            can_freeze: false,
            ..budget()
        })
    };
    let cancels = |commands: &[MasterJobCommand]| {
        commands
            .iter()
            .filter_map(|command| match &command.command {
                Some(Command::Cancel(cancel)) => {
                    Some((cancel.job_id.clone(), cancel.reason.clone()))
                }
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let low = submit_job(
        dir.path(),
        SubmitOptions {
            node: None,
            priority: -1,
            ..options(0)
        },
    )?;
    assign_waiting(&connection, &connected, support)?;
    collect_commands(&connection, "node-a", "s1")?;
    start(&low)?;
    let high = submit_job(
        dir.path(),
        SubmitOptions {
            node: None,
            priority: 1,
            ..options(0)
        },
    )?;
    // The low job is stopped (it frees memory too) and the high one
    // waits for it, asking only once.
    assign_waiting(&connection, &connected, support)?;
    assert_eq!(node_of(&connection, &high).0, "");
    let commands = collect_commands(&connection, "node-a", "s1")?;
    assert_eq!(
        cancels(&commands),
        vec![(low.clone(), "stopped for a higher-priority job".to_owned())]
    );
    assert!(freezes(&commands).is_empty());
    assign_waiting(&connection, &connected, support)?;
    assert!(cancels(&collect_commands(&connection, "node-a", "s1")?).is_empty());
    assert!(
        node_of(&connection, &high)
            .1
            .unwrap_or_default()
            .contains("is stopping lower-priority job(s)")
    );
    // It stops: queued again without using an attempt, and the high job
    // goes first.
    record_event(
        &connection,
        "node-a",
        "s1",
        fail(&low, JobFailureKind::Cancelled),
    )?;
    let (state, attempts, max_attempts): (String, i64, i64) = connection.query_row(
        "SELECT state, attempts, max_attempts FROM jobs WHERE job_id = ?1",
        [&low],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    assert_eq!((state.as_str(), attempts, max_attempts), ("queued", 1, 2));
    assert!(system_log(&connection, &low).contains("does not use one of its attempts"));
    assign_waiting(&connection, &connected, support)?;
    assert_eq!(node_of(&connection, &high).0, "node-a");
    assert_eq!(node_of(&connection, &low).0, "");
    // A job the user cancels while it is being stopped stays cancelled.
    let other = submit_job(
        dir.path(),
        SubmitOptions {
            node: None,
            priority: -1,
            ..options(0)
        },
    )?;
    connection.execute(
        "UPDATE jobs SET node_id = 'node-a', state = 'running', dispatch_session = 's1',
                    cancel_requested = 1, preempted = 1, placement = 'x' WHERE job_id = ?1",
        [&other],
    )?;
    cancel(dir.path(), &other)?;
    record_event(
        &connection,
        "node-a",
        "s1",
        fail(&other, JobFailureKind::Cancelled),
    )?;
    let state: String = connection.query_row(
        "SELECT state FROM jobs WHERE job_id = ?1",
        [&other],
        |row| row.get(0),
    )?;
    assert_eq!(state, "cancelled");
    Ok(())
}

#[test]
fn output_sent_again_is_stored_once_and_by_attempt() -> Result<()> {
    let (dir, connection) = setup()?;
    let job_id = submit(dir.path(), 1)?;
    collect_commands(&connection, "node-a", "s1")?;
    let chunk = |data: &[u8], offset: Option<u64>| {
        event(Event::Progress(JobProgress {
            job_id: job_id.clone(),
            stream: OutputStream::Stdout as i32,
            data: data.to_vec(),
            offset,
        }))
    };
    let stored = || -> Result<Vec<(Vec<u8>, Option<i64>)>> {
        Ok(connection
                .prepare("SELECT data, attempt FROM job_logs WHERE job_id = ?1 AND stream = 'stdout' ORDER BY seq")?
                .query_map([&job_id], |row| Ok((row.get(0)?, row.get(1)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()?)
    };
    record_event(&connection, "node-a", "s1", chunk(b"abc", Some(0)))?;
    // After a reconnection the Worker sends it all again, and more.
    record_event(&connection, "node-a", "s1", chunk(b"abcdef", Some(0)))?;
    record_event(&connection, "node-a", "s1", chunk(b"def", Some(3)))?;
    // A gap is stored, and said.
    record_event(&connection, "node-a", "s1", chunk(b"xy", Some(10)))?;
    let data: Vec<u8> = stored()?.into_iter().flat_map(|(data, _)| data).collect();
    assert_eq!(data, b"abcdefxy");
    assert!(stored()?.iter().all(|(_, attempt)| *attempt == Some(1)));
    assert!(system_log(&connection, &job_id).contains("4 bytes of stdout were lost"));
    // Without offsets (older Workers), everything is stored.
    record_event(&connection, "node-a", "s1", chunk(b"xy", None))?;
    assert_eq!(stored()?.len(), 4);
    Ok(())
}

#[test]
fn percentiles_take_the_nearest_rank() {
    let values = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10];
    assert_eq!(percentile(&values, 50), 5);
    assert_eq!(percentile(&values, 95), 10);
    assert_eq!(percentile(&[7], 95), 7);
}

#[test]
fn real_use_is_stored_and_unknown_stays_empty() -> Result<()> {
    let (dir, connection) = setup()?;
    let used = |job_id: &str| -> Result<(Option<i64>, Option<i64>)> {
        Ok(connection.query_row(
            "SELECT used_cpu_usec, used_memory_peak_bytes FROM jobs WHERE job_id = ?1",
            [job_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?)
    };
    let measured = submit(dir.path(), 0)?;
    let unknown = submit(dir.path(), 0)?;
    collect_commands(&connection, "node-a", "s1")?;
    record_event(
        &connection,
        "node-a",
        "s1",
        event(Event::Complete(JobComplete {
            job_id: measured.clone(),
            cpu_usec: 1_500_000,
            memory_peak_bytes: 4096,
            ..JobComplete::default()
        })),
    )?;
    record_event(&connection, "node-a", "s1", complete(&unknown))?;
    assert_eq!(used(&measured)?, (Some(1_500_000), Some(4096)));
    assert_eq!(used(&unknown)?, (None, None));
    Ok(())
}

/// FCM A1: more than twice as many busy threads as CPUs is told in the
/// job's log; up to twice, or unknown, nothing.
#[test]
fn too_many_busy_threads_are_told() -> Result<()> {
    let (dir, connection) = setup()?;
    let mut jobs = Vec::new();
    for busy in [12, 6, 0] {
        let job_id = submit(dir.path(), 0)?;
        jobs.push((job_id, busy));
    }
    collect_commands(&connection, "node-a", "s1")?;
    for (job_id, busy) in &jobs {
        connection.execute(
            "UPDATE jobs SET eff_cpu_millicores = 3000 WHERE job_id = ?1",
            [job_id],
        )?;
        record_event(
            &connection,
            "node-a",
            "s1",
            event(Event::Complete(JobComplete {
                job_id: job_id.clone(),
                busy_threads: *busy,
                ..JobComplete::default()
            })),
        )?;
    }
    let log = |job_id: &str| system_log(&connection, job_id);
    assert!(
        log(&jobs[0].0).contains("inner_threads"),
        "{}",
        log(&jobs[0].0)
    );
    assert!(!log(&jobs[1].0).contains("inner_threads"));
    assert!(!log(&jobs[2].0).contains("inner_threads"));
    Ok(())
}

#[test]
fn disconnect_requeues_until_retries_are_exhausted() -> Result<()> {
    let (dir, connection) = setup()?;
    let job_id = submit(dir.path(), 1)?;
    collect_commands(&connection, "node-a", "s1")?;
    interrupt_session(&connection, "s1", false)?;
    assert_eq!(state(&connection, &job_id), "queued");

    collect_commands(&connection, "node-a", "s2")?;
    interrupt_session(&connection, "s2", false)?;
    assert_eq!(state(&connection, &job_id), "interrupted");
    Ok(())
}

/// Predictive Compute 1a: one `echo` request run on worker-a, whose
/// `echo` is cacheable with environment `env`; it leaves `output`.
/// Returns its job and whether a stored result completed it.
fn run_cached(
    dir: &Path,
    connection: &Connection,
    env: char,
    output: &str,
) -> Result<(String, bool)> {
    run_compared(dir, connection, env, "", output.as_bytes())
}

/// As [`run_cached`], with `comparator` declared for `echo`.
fn run_compared(
    dir: &Path,
    connection: &Connection,
    env: char,
    comparator: &str,
    output: &[u8],
) -> Result<(String, bool)> {
    let job_id = submit(dir, 0)?;
    let mut commands = collect_commands(connection, "node-a", "s1")?;
    let types = [fusion_proto::v1::JobTypeInfo {
        name: "echo".to_owned(),
        cacheable: true,
        program_sha256: "p".repeat(64),
        environment: env.to_string().repeat(64),
        comparator: comparator.to_owned(),
        ..Default::default()
    }];
    let reused = use_results(connection, &mut commands, &types)?;
    assert_eq!(reused, commands.is_empty());
    if commands.is_empty() {
        return Ok((job_id, true));
    }
    record_event(
        connection,
        "node-a",
        "s1",
        event(Event::Start(JobStart {
            job_id: job_id.clone(),
            program_sha256: "p".repeat(64),
            ..JobStart::default()
        })),
    )?;
    let file = dir.join("out.txt");
    fs::write(&file, output)?;
    let (sha256, size) = artifact_store(dir).add_file(&file)?;
    let complete = JobComplete {
        job_id: job_id.clone(),
        outputs: vec![ArtifactEntry {
            path: "out.txt".to_owned(),
            sha256: sha256.clone(),
            size,
            executable: false,
        }],
        ..JobComplete::default()
    };
    // As the job channel does: PNG digests before the transaction.
    // L1: another Worker or session gets nothing decoded.
    assert!(png_outputs(connection, "node-b", "s1", &complete).is_none());
    assert!(png_outputs(connection, "node-a", "s0", &complete).is_none());
    let prepared = png_outputs(connection, "node-a", "s1", &complete);
    let png = crate::png_pixels::known(comparator);
    // The stored result's file for the same path comes first, if other.
    let stored: Option<String> = connection
        .query_row(
            "SELECT json_extract(results.outputs_json, '$[0].sha256') FROM jobs
                 JOIN results ON results.key = jobs.result_key WHERE jobs.job_id = ?1",
            [&job_id],
            |row| row.get(0),
        )
        .optional()?;
    let mut expected: Vec<String> = stored
        .into_iter()
        .filter(|first| *first != sha256)
        .collect();
    expected.push(sha256.clone());
    assert_eq!(prepared, png.map(|rules| (rules, expected)));
    let mut _pins = None;
    if let Some((rules, outputs)) = prepared {
        _pins = Some(prepare_png_digests(
            dir,
            ("node-a", "worker-a"),
            rules,
            &outputs,
            &std::sync::atomic::AtomicBool::new(false),
        ));
        let known = PNG_DIGESTS
            .lock()
            .unwrap()
            .entries
            .contains_key(&format!("{rules}:{sha256}"));
        assert!(known, "the digest is ready before the transaction");
    }
    record_event(connection, "node-a", "s1", event(Event::Complete(complete)))?;
    assert_eq!(state(connection, &job_id), "completed");
    Ok((job_id, false))
}

/// Confirmed results of other requests of `echo`, as qualification
/// leaves them (keys starting with "other").
fn qualify(connection: &Connection, count: i64) -> Result<()> {
    for n in 0..count {
        connection.execute(
            "INSERT INTO results (key, job_type, type_version, state, output_sha256,
                                      outputs_json, exit_code, created_ms, used_ms)
                 VALUES (?1, 'echo', '', 'confirmed', 'x', '[]', 0, 0, ?2)",
            params![format!("other-{n}"), now_unix_ms()?],
        )?;
    }
    Ok(())
}

#[test]
fn a_result_is_reused_only_once_confirmed_and_only_with_the_same_environment() -> Result<()> {
    let (dir, connection) = setup()?;
    let dir = dir.path();
    let result_state = || -> Result<Vec<String>> {
        let mut statement = connection
            .prepare("SELECT state FROM results WHERE key NOT LIKE 'other-%' ORDER BY state")?;
        let states = statement
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(states)
    };
    assert!(!run_cached(dir, &connection, 'a', "x")?.1);
    assert_eq!(result_state()?, ["unconfirmed"]);
    // P8: an unconfirmed result is not given; this run is the second.
    assert!(!run_cached(dir, &connection, 'a', "x")?.1);
    assert_eq!(result_state()?, ["confirmed"]);
    // 1c: its type is not qualified yet (1 confirmed result of 3): it
    // runs again; then, with 3, it is reused.
    assert!(!run_cached(dir, &connection, 'a', "x")?.1);
    assert_eq!(result_state()?, ["confirmed"]);
    qualify(&connection, QUALIFIED - 1)?;
    let (reused, served) = run_cached(dir, &connection, 'a', "x")?;
    assert!(served);
    assert_eq!(state(&connection, &reused), "completed");
    assert_eq!(manifest(&connection, &reused, "outputs_json")?.len(), 1);
    let program: Option<String> = connection.query_row(
        "SELECT program_sha256 FROM jobs WHERE job_id = ?1",
        [&reused],
        |row| row.get(0),
    )?;
    assert_eq!(program, Some("p".repeat(64)), "what made the result");
    // P21: a Worker with another environment never gets it.
    assert!(!run_cached(dir, &connection, 'b', "x")?.1);
    // P14: its files are gone, so it runs again (and starts over).
    let stored = manifest(&connection, &reused, "outputs_json")?;
    fs::remove_file(artifact_store(dir).path(&stored[0].sha256).unwrap())?;
    assert!(!run_cached(dir, &connection, 'a', "x")?.1);
    assert_eq!(result_state()?, ["unconfirmed", "unconfirmed"]);
    // Another output for the same key: dispute, and the type is no
    // longer reused nor recorded.
    assert!(!run_cached(dir, &connection, 'a', "y")?.1);
    assert_eq!(result_state()?, ["disputed", "unconfirmed"]);
    let (after, served) = run_cached(dir, &connection, 'b', "x")?;
    assert!(!served);
    let key: Option<String> = connection.query_row(
        "SELECT result_key FROM jobs WHERE job_id = ?1",
        [&after],
        |row| row.get(0),
    )?;
    assert_eq!(key, None);
    let runs: i64 =
        connection.query_row("SELECT COUNT(*) FROM executions", [], |row| row.get(0))?;
    assert_eq!(runs, 6);
    Ok(())
}

/// The Worker is told which environment its result would be kept for, and
/// one that changed meanwhile is delivered but not kept.
#[test]
fn a_result_whose_environment_changed_meanwhile_is_not_kept() -> Result<()> {
    let (dir, connection) = setup()?;
    let job_id = submit(dir.path(), 0)?;
    let mut commands = collect_commands(&connection, "node-a", "s1")?;
    let types = [fusion_proto::v1::JobTypeInfo {
        name: "echo".to_owned(),
        cacheable: true,
        program_sha256: "p".repeat(64),
        environment: "a".repeat(64),
        ..Default::default()
    }];
    use_results(&connection, &mut commands, &types)?;
    let Some(Command::Submit(sent)) = &commands[0].command else {
        panic!("not sent");
    };
    assert_eq!(sent.environment, "a".repeat(64));
    let start = JobStart {
        job_id: job_id.clone(),
        program_sha256: "p".repeat(64),
        ..JobStart::default()
    };
    record_event(&connection, "node-a", "s1", event(Event::Start(start)))?;
    let complete = JobComplete {
        job_id: job_id.clone(),
        environment_changed: true,
        ..JobComplete::default()
    };
    record_event(
        &connection,
        "node-a",
        "s1",
        event(Event::Complete(complete)),
    )?;
    assert_eq!(state(&connection, &job_id), "completed");
    let kept: i64 = connection.query_row("SELECT COUNT(*) FROM results", [], |row| row.get(0))?;
    assert_eq!(kept, 0);
    Ok(())
}

#[test]
fn a_cached_job_says_where_its_result_comes_from() -> Result<()> {
    // Language-neutral checks: the texts follow the Master's language.
    let (dir, connection) = setup()?;
    let dir = dir.path();
    let origin = |job: &str| result_origin(&connection, job).unwrap();
    let (first, _) = run_cached(dir, &connection, 'a', "x")?;
    let key: String = connection.query_row(
        "SELECT result_key FROM jobs WHERE job_id = ?1",
        [&first],
        |row| row.get(0),
    )?;
    let kept = origin(&first).unwrap();
    assert!(kept.contains(&key[..16]), "{kept}");
    let (second, _) = run_cached(dir, &connection, 'a', "x")?;
    let confirmed = origin(&second).unwrap();
    assert!(confirmed.contains(": 2 "), "{confirmed}");
    qualify(&connection, QUALIFIED - 1)?;
    let (reused, served) = run_cached(dir, &connection, 'a', "x")?;
    assert!(served);
    let reused = origin(&reused).unwrap();
    assert!(
        reused.contains(&first) && reused.contains(&key[..16]),
        "{reused}"
    );
    // The first run's text follows the result: now confirmed too.
    assert_eq!(origin(&first).unwrap(), confirmed);
    // Confirmed by another machine is worth more, and says so.
    let runs = |sql| connection.execute(sql, params![first, key]);
    runs("UPDATE executions SET node_id = 'node-b' WHERE job_id = ?1 AND key = ?2")?;
    let elsewhere = origin(&first).unwrap();
    assert!(elsewhere.matches(" 2 ").count() == 2, "{elsewhere}");
    runs("UPDATE executions SET node_id = 'node-a' WHERE job_id = ?1 AND key = ?2")?;
    // Another key (environment b) with two outputs: dispute.
    let (other, _) = run_cached(dir, &connection, 'b', "x")?;
    let (third, _) = run_cached(dir, &connection, 'b', "y")?;
    let disputed = origin(&third).unwrap();
    assert!(
        ![&kept, &confirmed, &reused].contains(&&disputed),
        "{disputed}"
    );
    assert_eq!(origin(&other).unwrap(), disputed);
    // A reused job whose stored result is gone says so.
    connection.execute("DELETE FROM results WHERE key = ?1", [&key])?;
    let reused_job: String = connection.query_row(
        "SELECT job_id FROM jobs WHERE started_ms = finished_ms AND result_key = ?1",
        [&key],
        |row| row.get(0),
    )?;
    assert!(!origin(&reused_job).unwrap().contains(&first));
    // Without a key (a comparator this Master does not know), nothing.
    let (unknown, _) = run_compared(dir, &connection, 'b', "png-pixels-9", b"x")?;
    assert_eq!(origin(&unknown), None);
    assert_eq!(origin("no-such-job"), None);
    Ok(())
}

#[test]
fn png_pixels_confirms_the_same_pixels_in_other_bytes_and_nothing_else() -> Result<()> {
    use crate::png_pixels::tests::Png;
    let (dir, connection) = setup()?;
    let dir = dir.path();
    let result = || -> Result<(String, String)> {
        Ok(connection.query_row(
            "SELECT state, outputs_json FROM results WHERE key NOT LIKE 'other-%'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?)
    };
    let mut first = Png::rgba(17, 9, 1);
    first.after = vec![(b"tEXt", b"Software\0Blender".to_vec())];
    let mut second = Png::rgba(17, 9, 1);
    (second.level, second.filter, second.interlaced) = (9, 5, true);
    second.before = vec![(b"tIME", vec![7, 234, 12, 23, 1, 2, 3])];
    let (first, second) = (first.encode(), second.encode());
    assert_ne!(first, second);
    let (job, _) = run_compared(dir, &connection, 'a', "png-pixels-1", &first)?;
    let key: String = connection.query_row(
        "SELECT result_key FROM jobs WHERE job_id = ?1",
        [&job],
        |row| row.get(0),
    )?;
    let (again, _) = run_compared(dir, &connection, 'a', "png-pixels-1", &second)?;
    let (state, kept) = result()?;
    assert_eq!(state, "confirmed");
    // The stored result is the first run's real file, not a digest.
    assert_eq!(
        kept,
        connection.query_row(
            "SELECT outputs_json FROM jobs WHERE job_id = ?1",
            [&job],
            |row| row.get::<_, String>(0)
        )?
    );
    let log: String = connection.query_row(
        "SELECT group_concat(CAST(data AS TEXT), '') FROM job_logs
             WHERE job_id = ?1 AND stream = 'system'",
        [&again],
        |row| row.get(0),
    )?;
    assert!(log.contains("png-pixels-1"), "{log}");
    // Its key is not the byte comparison's, and a comparator this Master
    // does not know is never cached.
    let (plain, _) = run_compared(dir, &connection, 'b', "", &first)?;
    let (unknown, _) = run_compared(dir, &connection, 'b', "png-pixels-9", &first)?;
    let plain_key: Option<String> = connection.query_row(
        "SELECT result_key FROM jobs WHERE job_id = ?1",
        [&plain],
        |row| row.get(0),
    )?;
    let unknown_key: Option<String> = connection.query_row(
        "SELECT result_key FROM jobs WHERE job_id = ?1",
        [&unknown],
        |row| row.get(0),
    )?;
    assert!(plain_key.is_some_and(|plain| plain != key));
    assert_eq!(unknown_key, None);
    // One pixel apart: dispute, as with bytes.
    let mut other = Png::rgba(17, 9, 1);
    other.rows[4][9] ^= 1;
    run_compared(dir, &connection, 'a', "png-pixels-1", &other.encode())?;
    assert_eq!(
        connection.query_row("SELECT state FROM results WHERE key = ?1", [&key], |row| {
            row.get::<_, String>(0)
        })?,
        "disputed"
    );
    Ok(())
}

/// Found on hardware (40 identical bombs, 23-12-2026): a file the first
/// run left by its bytes (L2) and the second run decoded made the same
/// files a dispute. The stored result is compared again with what is
/// known now.
#[test]
fn identical_files_are_never_told_apart_by_what_was_decoded() -> Result<()> {
    use crate::png_pixels::tests::Png;
    let (dir, connection) = setup()?;
    let dir = dir.path();
    let frame = Png::rgba(13, 7, 9).encode();
    let (first, _) = run_compared(dir, &connection, 'a', "png-pixels-1", &frame)?;
    // As if the first run had been compared by its bytes (no digest yet).
    let (key, json): (String, String) = connection.query_row(
        "SELECT result_key, outputs_json FROM jobs WHERE job_id = ?1",
        [&first],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let bytes = {
        use sha2::Digest;
        let entries: Vec<artifact::Entry> = serde_json::from_str(&json)?;
        let mut hash = sha2::Sha256::new();
        hash.update(serde_json::to_vec(&entries)?);
        hash.update(0i32.to_le_bytes());
        hex::encode(hash.finalize())
    };
    connection.execute(
        "UPDATE results SET output_sha256 = ?2 WHERE key = ?1",
        params![key, bytes],
    )?;
    connection.execute(
        "UPDATE executions SET output_sha256 = ?2 WHERE key = ?1",
        params![key, bytes],
    )?;
    run_compared(dir, &connection, 'a', "png-pixels-1", &frame)?;
    let state: String =
        connection.query_row("SELECT state FROM results WHERE key = ?1", [&key], |row| {
            row.get(0)
        })?;
    assert_eq!(state, "confirmed");
    let runs: i64 = connection.query_row(
        "SELECT COUNT(*) FROM executions WHERE key = ?1 AND output_sha256 = ?2",
        params![key, bytes],
        |row| row.get(0),
    )?;
    assert_eq!(runs, 2, "both runs count for the stored result");
    Ok(())
}

/// Block 4: png-pixels-2 confirms a render whose date changed, but not
/// one whose frame text changed, and says what it did not confirm.
#[test]
fn png_pixels_2_confirms_other_dates_but_not_other_text() -> Result<()> {
    use crate::png_pixels::tests::Png;
    let (dir, connection) = setup()?;
    let dir = dir.path();
    let render = |date: &str, frame: &str| {
        let mut png = Png::rgba(17, 9, 1);
        png.after = vec![
            (b"tEXt", format!("Date\0{date}").into_bytes()),
            (b"tEXt", format!("Frame\0{frame}").into_bytes()),
        ];
        png.encode()
    };
    let state = |key: &str| -> Result<String> {
        Ok(
            connection.query_row("SELECT state FROM results WHERE key = ?1", [key], |row| {
                row.get(0)
            })?,
        )
    };
    let (job, _) = run_compared(dir, &connection, 'a', "png-pixels-2", &render("01:00", "1"))?;
    let key: String = connection.query_row(
        "SELECT result_key FROM jobs WHERE job_id = ?1",
        [&job],
        |row| row.get(0),
    )?;
    let (again, _) = run_compared(dir, &connection, 'a', "png-pixels-2", &render("01:05", "1"))?;
    assert_eq!(state(&key)?, "confirmed");
    let log: String = connection.query_row(
        "SELECT group_concat(CAST(data AS TEXT), '') FROM job_logs
             WHERE job_id = ?1 AND stream = 'system'",
        [&again],
        |row| row.get(0),
    )?;
    assert!(log.contains("png-pixels-2"), "{log}");
    let origin = result_origin(&connection, &again)?.unwrap();
    assert!(origin.contains("png-pixels-2"), "{origin}");
    // Reused once qualified: the file is the first run's, dates and all.
    qualify(&connection, QUALIFIED)?;
    let (reused, served) =
        run_compared(dir, &connection, 'a', "png-pixels-2", &render("01:20", "1"))?;
    assert!(served);
    let origin = result_origin(&connection, &reused)?.unwrap();
    assert!(
        origin.contains(&job) && origin.contains("not confirmed"),
        "{origin}"
    );
    // The same request with png-pixels-1 has another key.
    let (first, _) = run_compared(dir, &connection, 'b', "png-pixels-1", &render("01:00", "1"))?;
    let first_key: String = connection.query_row(
        "SELECT result_key FROM jobs WHERE job_id = ?1",
        [&first],
        |row| row.get(0),
    )?;
    assert_ne!(first_key, key);
    // Another frame text: another result, as with bytes (another
    // environment, so the request runs instead of being reused).
    let (job, _) = run_compared(dir, &connection, 'c', "png-pixels-2", &render("01:00", "1"))?;
    let key: String = connection.query_row(
        "SELECT result_key FROM jobs WHERE job_id = ?1",
        [&job],
        |row| row.get(0),
    )?;
    run_compared(dir, &connection, 'c', "png-pixels-2", &render("01:10", "2"))?;
    assert_eq!(state(&key)?, "disputed");
    Ok(())
}

#[test]
fn commands_that_did_not_fit_are_taken_back_and_collected_again() -> Result<()> {
    let (dir, connection) = setup()?;
    let running = submit(dir.path(), 0)?;
    collect_commands(&connection, "node-a", "s1")?;
    record_event(
        &connection,
        "node-a",
        "s1",
        event(Event::Start(JobStart {
            job_id: running.clone(),
            ..JobStart::default()
        })),
    )?;
    connection.execute(
        "UPDATE jobs SET cancel_requested = 1 WHERE job_id = ?1",
        [&running],
    )?;
    let queued = submit(dir.path(), 0)?;
    let commands = collect_commands(&connection, "node-a", "s1")?;
    assert_eq!(commands.len(), 2, "the cancel and the new job");
    unsend(&connection, &commands)?;
    assert_eq!(state(&connection, &queued), "queued");
    let attempts: i64 = connection.query_row(
        "SELECT attempts FROM jobs WHERE job_id = ?1",
        [&queued],
        |row| row.get(0),
    )?;
    assert_eq!(attempts, 0);
    let commands = collect_commands(&connection, "node-a", "s1")?;
    assert_eq!(commands.len(), 2, "both again");
    // Cancelled before it could be taken back: it does not wait forever.
    cancel_job(dir.path(), &queued)?;
    unsend(&connection, &commands)?;
    assert_eq!(state(&connection, &queued), "cancelled");
    Ok(())
}

#[test]
fn a_paused_node_is_still_served_stored_results_and_nothing_else() -> Result<()> {
    let (dir, connection) = setup()?;
    let dir = dir.path();
    run_cached(dir, &connection, 'a', "x")?;
    run_cached(dir, &connection, 'a', "x")?;
    qualify(&connection, QUALIFIED - 1)?;
    connection.execute("UPDATE nodes SET paused = 1 WHERE node_id = 'node-a'", [])?;
    let hit = submit(dir, 0)?;
    let other = submit_job(
        dir,
        SubmitOptions {
            args: vec!["other".to_owned()],
            ..options(0)
        },
    )?;
    let types = [fusion_proto::v1::JobTypeInfo {
        name: "echo".to_owned(),
        cacheable: true,
        program_sha256: "p".repeat(64),
        environment: "a".repeat(64),
        ..Default::default()
    }];
    let mut commands =
        collect_commands_for(&connection, "node-a", "s1", protocol::MAX_PROTOCOL, true)?;
    use_results(&connection, &mut commands, &types)?;
    requeue_if_paused(&connection, "node-a", &mut commands)?;
    assert!(commands.is_empty(), "nothing is sent to a paused Worker");
    assert_eq!(state(&connection, &hit), "completed");
    assert_eq!(state(&connection, &other), "queued");
    let attempts: i64 = connection.query_row(
        "SELECT attempts FROM jobs WHERE job_id = ?1",
        [&other],
        |row| row.get(0),
    )?;
    assert_eq!(attempts, 0);
    // Not pinned: the Master still picks the paused node for a result
    // it can serve, and nobody for one it would have to run.
    let support = |_: &str| {
        let mut jobs = budget();
        jobs.types = types.to_vec();
        Some(jobs)
    };
    let unpinned = |args: &str| {
        submit_job(
            dir,
            SubmitOptions {
                node: None,
                args: vec![args.to_owned()],
                ..options(0)
            },
        )
    };
    let (served, waiting) = (unpinned("hi")?, unpinned("new")?);
    assign_waiting(&connection, &["node-a".to_owned()], support)?;
    assert_eq!(node_of(&connection, &served).0, "node-a");
    assert_eq!(node_of(&connection, &waiting).0, "", "not assigned");
    Ok(())
}

#[test]
fn the_same_request_waits_for_the_one_running_and_takes_over_a_speculative_one() -> Result<()> {
    let (dir, connection) = setup()?;
    let dir = dir.path();
    qualify(&connection, QUALIFIED)?;
    let types = [fusion_proto::v1::JobTypeInfo {
        name: "echo".to_owned(),
        cacheable: true,
        program_sha256: "p".repeat(64),
        environment: "a".repeat(64),
        ..Default::default()
    }];
    let column = |job: &str, name: &str| -> Result<Option<i64>> {
        Ok(connection.query_row(
            &format!("SELECT {name} FROM jobs WHERE job_id = ?1"),
            [job],
            |row| row.get(0),
        )?)
    };
    // Refused: a speculative job goes where the Master chooses.
    let speculative = |node: Option<&str>| SubmitOptions {
        node: node.map(str::to_owned),
        useful_for_secs: Some(600),
        not_before_ms: None,
        ..options(0)
    };
    assert!(submit_job(dir, speculative(Some("worker-a"))).is_err());
    // A speculative job, placed on worker-a, runs there with its key.
    let early = submit_job(dir, speculative(None))?;
    assert_eq!(column(&early, "priority")?, Some(SPECULATIVE));
    connection.execute(
        "UPDATE jobs SET node_id = 'node-a' WHERE job_id = ?1",
        [&early],
    )?;
    let mut commands = collect_commands(&connection, "node-a", "s1")?;
    use_results(&connection, &mut commands, &types)?;
    assert_eq!(commands.len(), 1);
    // The real request waits for it and takes it over: its priority,
    // and no expiry any more.
    let real = submit(dir, 0)?;
    let mut commands = collect_commands(&connection, "node-a", "s1")?;
    use_results(&connection, &mut commands, &types)?;
    assert!(commands.is_empty());
    assert_eq!(state(&connection, &real), "queued");
    assert_eq!(column(&early, "priority")?, Some(0));
    assert_eq!(column(&early, "useful_until_ms")?, None);
    expire_speculative(&connection)?;
    assert_eq!(state(&connection, &early), "dispatched");
    // Another speculative copy of what already runs is dropped.
    let late = submit_job(dir, speculative(None))?;
    connection.execute(
        "UPDATE jobs SET node_id = 'node-a' WHERE job_id = ?1",
        [&late],
    )?;
    let mut commands = collect_commands(&connection, "node-a", "s1")?;
    use_results(&connection, &mut commands, &types)?;
    assert!(commands.is_empty());
    assert_eq!(state(&connection, &late), "cancelled");
    let start = |job: &str| {
        event(Event::Start(JobStart {
            job_id: job.to_owned(),
            program_sha256: "p".repeat(64),
            ..JobStart::default()
        }))
    };
    // When it ends, the real one takes its result without running.
    record_event(&connection, "node-a", "s1", start(&early))?;
    record_event(&connection, "node-a", "s1", complete(&early))?;
    assert_eq!(state(&connection, &real), "completed");
    assert_eq!(column(&real, "attempts")?, Some(0));
    let queued = || -> Result<Vec<String>> {
        let mut statement = connection.prepare("SELECT job_id FROM jobs WHERE state = 'queued'")?;
        let jobs = statement
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(jobs)
    };
    assert!(queued()?.is_empty(), "taken over: no confirmation run");
    // A speculative run nobody asked for queues its confirmation run,
    // which confirms the result; then a request gets it at once.
    let other = |speculative: bool| SubmitOptions {
        node: (!speculative).then(|| "worker-a".to_owned()),
        useful_for_secs: speculative.then_some(600),
        not_before_ms: None,
        args: vec!["other".to_owned()],
        ..options(0)
    };
    let ahead = submit_job(dir, other(true))?;
    for round in 0..2 {
        let job = queued()?.pop().expect("a speculative run waits");
        assert!(round == 1 || job == ahead);
        connection.execute(
            "UPDATE jobs SET node_id = 'node-a' WHERE job_id = ?1",
            [&job],
        )?;
        let mut commands = collect_commands(&connection, "node-a", "s1")?;
        use_results(&connection, &mut commands, &types)?;
        assert_eq!(commands.len(), 1, "round {round}");
        record_event(&connection, "node-a", "s1", start(&job))?;
        record_event(&connection, "node-a", "s1", complete(&job))?;
    }
    assert!(queued()?.is_empty(), "confirmed: no third run");
    let asked = submit_job(dir, other(false))?;
    let mut commands = collect_commands(&connection, "node-a", "s1")?;
    use_results(&connection, &mut commands, &types)?;
    assert!(commands.is_empty());
    assert_eq!(state(&connection, &asked), "completed");
    // The dashboard says so, with the time of a run as the time saved.
    connection.execute(
        "UPDATE jobs SET started_ms = finished_ms - 4000
             WHERE job_id IN (SELECT job_id FROM executions)",
        [],
    )?;
    let seen = reuse_overview(&connection, now_unix_ms()?)?;
    println!("{seen:?}");
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0]["type"], "echo");
    assert_eq!(seen[0]["disputed"], 0);
    // Only its newest version counts: an older one in dispute blocks nothing.
    connection.execute(
        "INSERT INTO results VALUES ('old', 'echo', 'older', 'disputed', '', '[]', 0, 1, 1)",
        [],
    )?;
    assert_eq!(reuse_overview(&connection, now_unix_ms()?)?, seen);
    let reused = seen[0]["reused"].as_i64().unwrap();
    assert!(reused >= 1);
    assert_eq!(seen[0]["saved_ms"], reused * 4000);
    Ok(())
}

#[test]
fn limits_are_advised_only_for_types_that_leave_most_of_the_machine_free() -> Result<()> {
    let (dir, connection) = setup()?;
    let now = now_unix_ms()?;
    // (type, jobs, CPU ms of a 4 s run on 8 CPUs, peak MiB, asked for memory).
    for (kind, jobs, cpu_ms, peak, asked) in [
        ("small", 3, 4400, 200, false),
        ("few", 2, 3800, 200, false),
        ("all", 5, 30_000, 200, false),
        ("asks", 5, 3800, 200, true),
    ] {
        for _ in 0..jobs {
            let job = submit(dir.path(), 0)?;
            connection.execute(
                "UPDATE jobs SET job_type = ?2, state = 'completed', started_ms = ?3 - 4000,
                            finished_ms = ?3, used_cpu_usec = ?4, used_memory_peak_bytes = ?5,
                            eff_cpu_millicores = 8000, memory_max_bytes = ?6 WHERE job_id = ?1",
                params![
                    job,
                    kind,
                    now,
                    cpu_ms * 1000,
                    peak << 20,
                    asked.then_some(1 << 30)
                ],
            )?;
        }
    }
    let seen = usage_by_type(&connection, now)?;
    let of = |kind: &str| seen.iter().find(|one| one["type"] == kind).unwrap();
    assert_eq!(
        of("small")["advice"],
        serde_json::json!({ "cpus": 1.0, "memory_bytes": 512 << 20 })
    );
    assert_eq!(of("small")["cores"], 1.1);
    for kind in ["few", "all", "asks"] {
        assert!(of(kind)["advice"].is_null(), "{kind}");
    }
    assert_eq!(of("all")["whole"], true);
    // Old jobs say nothing.
    assert!(usage_by_type(&connection, now + 40 * 24 * 3_600_000)?.is_empty());
    Ok(())
}

/// A job as if it had run on a Worker for 4 s, with what it used.
fn measured(connection: &Connection, job: &str, cpu_ms: i64, peak_mib: i64) -> Result<()> {
    connection.execute(
        "UPDATE jobs SET state = 'completed', started_ms = ?2 - 4000, finished_ms = ?2,
                used_cpu_usec = ?3, used_memory_peak_bytes = ?4,
                eff_cpu_millicores = COALESCE(cpu_millicores, 4000) WHERE job_id = ?1",
        params![job, now_unix_ms()?, cpu_ms * 1000, peak_mib << 20],
    )?;
    Ok(())
}

/// Phase 7b: two Workers with one sheet each and nobody else: the batch
/// waits a moment, so that a third one connecting a moment later decides.
/// Measured 31-12-2026: without it, a batch sent right after three Workers
/// started went whole to the odd one in 9 of 23 runs.
#[test]
fn a_batch_waits_a_moment_when_two_sheets_tie() -> Result<()> {
    let (_dir, connection) = setup()?;
    connection.execute(
        "INSERT INTO nodes (node_id, node_name, protocol_version, last_seen_ms)
         VALUES ('node-c', 'worker-c', '2', 0)",
        [],
    )?;
    let with = |sheet: &str| {
        let mut support = budget();
        support.types[0].sheet = sheet.to_owned();
        support
    };
    let sheet_of = |node: &str| with(if node == "node-a" { "s-odd" } else { "s-good" });
    let batch = |name: &str| -> Result<Vec<String>> {
        (1..=4)
            .map(|n| {
                let piece = Piece {
                    batch_id: name,
                    first: n,
                    last: n,
                    pieces: 4,
                };
                let options = SubmitOptions {
                    node: None,
                    ..options(0)
                };
                Ok(queue_piece(&connection, options, &[], Some(piece))?.0)
            })
            .collect()
    };
    let tied = |batch: &str| -> Option<String> {
        connection
            .query_row(
                "SELECT MAX(req_sheet) FROM jobs WHERE batch_id = ?1",
                [batch],
                |row| row.get(0),
            )
            .expect("batch")
    };
    let two = ["node-a".to_owned(), "node-b".to_owned()];
    let three = [
        "node-a".to_owned(),
        "node-b".to_owned(),
        "node-c".to_owned(),
    ];
    // A clear majority does not wait at all.
    let jobs = batch("clear")?;
    assign_waiting(&connection, &three, |node| Some(sheet_of(node)))?;
    assert_eq!(tied("clear").as_deref(), Some("s-good"));
    assert!(
        jobs.iter()
            .any(|job| !node_of(&connection, job).0.is_empty())
    );
    // Their pieces end: the Workers are free again.
    connection.execute(
        "UPDATE jobs SET state = 'completed', node_id = 'done' WHERE batch_id = 'clear'",
        [],
    )?;

    let jobs = batch("tie1")?;
    assign_waiting(&connection, &two, |node| Some(sheet_of(node)))?;
    // Nothing goes, and it says why.
    assert!(
        jobs.iter()
            .all(|job| node_of(&connection, job).0.is_empty())
    );
    let (_, why) = node_of(&connection, &jobs[0]);
    assert!(
        why.as_deref()
            .unwrap_or_default()
            .contains("as many Workers")
            || why
                .as_deref()
                .unwrap_or_default()
                .contains("tantos Workers"),
        "{why:?}"
    );
    assert_eq!(tied("tie1"), None);
    // The third one turns up during the wait: the sheet most have wins.
    assign_waiting(&connection, &three, |node| Some(sheet_of(node)))?;
    assert_eq!(tied("tie1").as_deref(), Some("s-good"));
    assert!(
        jobs.iter()
            .all(|job| node_of(&connection, job).0 != "node-a")
    );

    // Nobody else ever comes: after the wait it goes on, with one of them.
    let jobs = batch("tie2")?;
    assign_waiting(&connection, &two, |node| Some(sheet_of(node)))?;
    assert_eq!(tied("tie2"), None);
    connection.execute(
        "UPDATE jobs SET created_ms = created_ms - ?2 WHERE batch_id = ?1",
        params!["tie2", TIE_WAIT_MS + 1000],
    )?;
    assign_waiting(&connection, &two, |node| Some(sheet_of(node)))?;
    assert!(tied("tie2").is_some());
    assert!(
        jobs.iter()
            .any(|job| !node_of(&connection, job).0.is_empty())
    );

    Ok(())
}

/// FCM: with --node nobody chooses its Worker, so dispatch would never put
/// a number on it: what `auto` means goes in when it is queued.
#[test]
fn a_job_sent_to_one_machine_also_gets_the_limits_fusion_chooses() -> Result<()> {
    let (_dir, connection) = setup()?;
    let auto = SubmitOptions {
        auto_memory: true,
        auto_cpu: true,
        ..options(0)
    };
    let limits = |job: &str| -> (Option<i64>, Option<i64>) {
        connection
            .query_row(
                "SELECT cpu_millicores, memory_max_bytes FROM jobs WHERE job_id = ?1",
                [job],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .expect("job")
    };
    // Nothing measured: a whole Worker, as without auto.
    let first = queue_piece(&connection, auto.clone(), &[], None)?.0;
    assert_eq!(limits(&first), (None, None));
    assert_eq!(node_of(&connection, &first).0, "node-a");
    // Three of its type that used 1.1 CPU and 100 MiB each.
    for _ in 0..3 {
        let job = queue_piece(&connection, options(0), &[], None)?.0;
        measured(&connection, &job, 4400, 100)?;
    }
    let fit = fit(&connection, "echo", None, now_unix_ms()? + 1000)?;
    assert!(fit.cpu_millicores.is_some() && fit.memory_bytes.is_some());
    let job = queue_piece(&connection, auto.clone(), &[], None)?.0;
    assert_eq!(
        limits(&job),
        (
            fit.cpu_millicores.map(i64::from),
            fit.memory_bytes.map(|bytes| bytes as i64)
        )
    );
    // It still goes to the machine it was sent to, and it can still be
    // queued again without the limit if it runs out of memory.
    assert_eq!(node_of(&connection, &job).0, "node-a");
    connection.execute(
        "UPDATE jobs SET state = 'running' WHERE job_id = ?1",
        [&job],
    )?;
    assert!(memory_was_short(&connection, &job)?);
    assert_eq!(limits(&job).1, None);
    // Without a machine of its own it would go back to the queue for anyone.
    assert_eq!(node_of(&connection, &job).0, "node-a");
    let chosen = queue_piece(&connection, SubmitOptions { node: None, ..auto }, &[], None)?.0;
    connection.execute(
        "UPDATE jobs SET state = 'running', node_id = 'node-b', memory_max_bytes = 1 << 20
         WHERE job_id = ?1",
        [&chosen],
    )?;
    assert!(memory_was_short(&connection, &chosen)?);
    assert_eq!(node_of(&connection, &chosen).0, "");
    Ok(())
}

#[test]
fn a_worker_that_cannot_apply_the_limits_fusion_chose_gets_the_job_without_them() -> Result<()> {
    let (_dir, connection) = setup()?;
    for _ in 0..3 {
        let job = queue_piece(&connection, options(0), &[], None)?.0;
        measured(&connection, &job, 4400, 100)?;
    }
    let limits = |job: &str| -> (Option<i64>, Option<i64>) {
        connection
            .query_row(
                "SELECT cpu_millicores, memory_max_bytes FROM jobs WHERE job_id = ?1",
                [job],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .expect("job")
    };
    let refuse = |job: &str| -> Result<()> {
        assert_eq!(collect_commands(&connection, "node-a", "s1")?.len(), 1);
        record_event(
            &connection,
            "node-a",
            "s1",
            event(Event::Accept(JobAccept {
                job_id: job.to_owned(),
                accepted: false,
                reason: "a memory limit was requested but cgroups v2 unavailable".to_owned(),
                retry_later: true,
            })),
        )
    };
    // Sent to that machine with auto: the chosen limits go, it stays there.
    let auto = SubmitOptions {
        auto_memory: true,
        auto_cpu: true,
        ..options(0)
    };
    let job = queue_piece(&connection, auto, &[], None)?.0;
    assert!(limits(&job).0.is_some() && limits(&job).1.is_some());
    refuse(&job)?;
    assert_eq!(limits(&job), (None, None));
    assert_eq!(node_of(&connection, &job).0, "node-a");
    connection.execute("UPDATE jobs SET state = 'failed' WHERE job_id = ?1", [&job])?;
    // Limits asked by hand are kept: they are not Fusion's to drop.
    let by_hand = SubmitOptions {
        memory_max_bytes: Some(256 << 20),
        cpu_millicores: Some(1000),
        ..options(0)
    };
    let job = queue_piece(&connection, by_hand, &[], None)?.0;
    refuse(&job)?;
    assert_eq!(limits(&job), (Some(1000), Some(256 << 20)));
    Ok(())
}

#[test]
fn auto_limits_come_from_the_first_pieces_and_never_cost_a_result() -> Result<()> {
    let (dir, connection) = setup()?;
    let auto = SubmitOptions {
        node: None,
        auto_memory: true,
        auto_cpu: true,
        ..options(0)
    };
    let batch = |name: &str| -> Result<Vec<String>> {
        (1..=12)
            .map(|n| {
                let piece = Piece {
                    batch_id: name,
                    first: n,
                    last: n,
                    pieces: 12,
                };
                Ok(queue_piece(&connection, auto.clone(), &[], Some(piece))?.0)
            })
            .collect()
    };
    let limits = |job: &str| -> (Option<i64>, Option<i64>) {
        connection
            .query_row(
                "SELECT cpu_millicores, memory_max_bytes FROM jobs WHERE job_id = ?1",
                [job],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .expect("job")
    };
    let here = ["node-a".to_owned()];
    let assign = || assign_waiting(&connection, &here, |_| Some(budget()));
    let placed = |jobs: &[String]| {
        jobs.iter()
            .filter(|job| node_of(&connection, job).0 == "node-a")
            .count()
    };

    // Nothing is known: one at a time with the whole Worker, as without auto.
    let jobs = batch("aaaa")?;
    assign()?;
    assert_eq!(placed(&jobs), 1);
    assert_eq!(limits(&jobs[0]), (None, None));
    let end = |job: &str| -> Result<()> {
        measured(&connection, job, 4100, 100)?;
        connection.execute("UPDATE jobs SET node_id = 'done' WHERE job_id = ?1", [job])?;
        Ok(())
    };
    end(&jobs[0])?;
    // The rest of the same batch get what that one used, with more room in
    // memory until there are three; a single job of the type, nothing yet.
    let now = now_unix_ms()?;
    let of = |batch| fit(&connection, "echo", batch, now + 1000);
    let alone = of(None)?;
    assert_eq!((alone.cpu_millicores, alone.memory_bytes), (None, None));
    assert_eq!(alone.measured, 1);
    assert_eq!(of(Some("aaaa"))?.memory_bytes, Some(512 << 20));
    assert_eq!(of(Some("aaaa"))?.cpu_millicores, Some(1000));
    assign()?;
    assert!(placed(&jobs) > 1, "several at once");
    assert_eq!(limits(&jobs[1]), (Some(1000), Some(512 << 20)));
    end(&jobs[1])?;
    end(&jobs[2])?;
    connection.execute(
        "UPDATE jobs SET node_id = '', memory_max_bytes = NULL, cpu_millicores = NULL,
                placement = ?1 WHERE state = 'queued'",
        [CHOOSING],
    )?;
    assign()?;
    assert_eq!(placed(&jobs), 4, "one per CPU");
    let fitted = (Some(1000), Some(256 << 20));
    assert_eq!(limits(&jobs[3]), fitted);

    // One needs more: it runs again without that limit nor losing its only
    // attempt, and meanwhile the others get none either.
    let short = &jobs[3];
    dispatched(&collect_commands(&connection, "node-a", "s1")?);
    let oom = event(Event::Failed(fusion_proto::v1::JobFailed {
        job_id: short.clone(),
        kind: JobFailureKind::MemoryLimit.into(),
        ..Default::default()
    }));
    record_event(&connection, "node-a", "s1", oom.clone())?;
    assert_eq!(state(&connection, short), "queued");
    for job in &jobs[4..11] {
        measured(&connection, job, 4100, 100)?;
        connection.execute("UPDATE jobs SET node_id = 'done' WHERE job_id = ?1", [job])?;
    }
    assign()?;
    assert_eq!(limits(short), (Some(1000), None));
    let now = now_unix_ms()?;
    assert_eq!(
        fit(&connection, "echo", Some("aaaa"), now)?.memory_bytes,
        None
    );
    assert_eq!(node_of(&connection, short).0, "node-a");
    // It says how much it takes: the next ones fit.
    measured(&connection, short, 4100, 300)?;
    connection.execute(
        "UPDATE jobs SET node_id = 'done' WHERE job_id = ?1",
        [short],
    )?;
    assign()?;
    assert_eq!(limits(&jobs[11]), (Some(1000), Some(512 << 20)));
    // With nothing left to take away, running out of memory is final.
    connection.execute(
        "UPDATE jobs SET memory_max_bytes = NULL WHERE job_id = ?1",
        [&jobs[11]],
    )?;
    assert!(!memory_was_short(&connection, &jobs[11])?);
    measured(&connection, &jobs[11], 4100, 100)?;

    // Another batch starts from what its type used. On a Worker that cannot
    // limit memory they run as they would without auto.
    let next = batch("bbbb")?;
    assign_waiting(&connection, &here, |_| {
        Some(fusion_proto::v1::JobSupport {
            limits_known: true,
            limit_memory: false,
            limit_cpu: true,
            ..budget()
        })
    })?;
    assert_eq!(placed(&next), 1);
    assert_eq!(limits(&next[0]), (None, None));

    // Held back at one CPU with four threads wanting one: it uses them all.
    connection.execute(
        "UPDATE jobs SET busy_threads = 4 WHERE job_id = ?1",
        [&jobs[5]],
    )?;
    let now = now_unix_ms()?;
    assert_eq!(fit(&connection, "echo", None, now)?.cpu_millicores, None);
    connection.execute("UPDATE jobs SET busy_threads = NULL", [])?;
    assert!(
        fit(&connection, "echo", None, now)?
            .cpu_millicores
            .is_some()
    );
    // Not safe to run twice: no limit that may stop it.
    assert!(fit(&connection, "echo", None, now)?.memory_bytes.is_some());
    connection.execute(
        "UPDATE jobs SET not_idempotent = 1 WHERE job_id = ?1",
        [&jobs[0]],
    )?;
    assert_eq!(fit(&connection, "echo", None, now)?.memory_bytes, None);

    // With --node the limits go in when it is queued, and one that runs out
    // of memory still loses them, on its own machine
    // (a_job_sent_to_one_machine_also_gets_the_limits_fusion_chooses).
    let there = SubmitOptions {
        node: Some("worker-a".to_owned()),
        ..auto.clone()
    };
    let job = submit_job(dir.path(), there)?;
    assert_eq!(node_of(&connection, &job).0, "node-a");
    Ok(())
}

#[test]
fn hints_rarely_used_in_time_stop_running_until_requests_match_them_again() -> Result<()> {
    let (dir, connection) = setup()?;
    let dir = dir.path();
    let hint = |n: i64| SubmitOptions {
        node: None,
        useful_for_secs: Some(60),
        not_before_ms: None,
        args: vec![format!("item{n}")],
        ..options(0)
    };
    let request = |n: i64| SubmitOptions {
        args: vec![format!("item{n}")],
        ..options(0)
    };
    // A past hint n, alive from n s to n s + 0.5 s, and a request for
    // its item `after` ms from its start (`copy`: the Master's own run).
    let past_hint = |n: i64| -> Result<()> {
        let job = submit_job(dir, hint(n))?;
        connection.execute(
            "UPDATE jobs SET state = 'cancelled', created_ms = ?2, hint_until_ms = ?3
                 WHERE job_id = ?1",
            params![job, n * 1000, n * 1000 + 500],
        )?;
        Ok(())
    };
    let asked = |n: i64, after: i64, copy: bool| -> Result<()> {
        let job = submit_job(dir, request(n))?;
        connection.execute(
            "UPDATE jobs SET state = 'completed', created_ms = ?2,
                        hint_until_ms = CASE WHEN ?3 THEN 0 END WHERE job_id = ?1",
            params![job, n * 1000 + after, copy],
        )?;
        Ok(())
    };
    let brake = || hint_brake(&connection, "echo", None, now_unix_ms().unwrap()).unwrap();
    for n in 0..20 {
        if n == 19 {
            assert_eq!(brake(), None, "19 scored: too few to brake");
        }
        past_hint(n)?;
        match n {
            // In time: a hit.
            0..=10 => asked(n, 100, false)?,
            // Too late, or the Master's confirmation copy: no hit.
            11..=13 => asked(n, 900, false)?,
            14 => asked(n, 100, true)?,
            _ => {}
        }
    }
    assert_eq!(brake(), Some((11, 20)));
    let seen = &reuse_overview(&connection, now_unix_ms()?)?[0];
    assert_eq!(
        (&seen["hits"], &seen["hints"], &seen["braked"]),
        (&11.into(), &20.into(), &true.into())
    );
    // A new hint is not run: cancelled, with the reason.
    let connected = ["node-a".to_owned()];
    let stopped = submit_job(dir, hint(99))?;
    assign_waiting(&connection, &connected, |_| Some(budget()))?;
    assert_eq!(state(&connection, &stopped), "cancelled");
    let why: String = connection.query_row(
        "SELECT message FROM jobs WHERE job_id = ?1",
        [&stopped],
        |row| row.get(0),
    )?;
    assert!(why.contains("11") && why.contains("20"), "{why}");
    // The stopped hint still counts: a request for it in time scores
    // a hit, and with four more hits the brake lets go.
    asked(99, 0, false)?;
    connection.execute(
        "UPDATE jobs SET created_ms = ?2 WHERE job_id = ?1",
        params![stopped, 99 * 1000],
    )?;
    connection.execute(
        "UPDATE jobs SET hint_until_ms = ?2 WHERE job_id = ?1",
        params![stopped, 99 * 1000 + 500],
    )?;
    assert_eq!(brake(), Some((12, 21)));
    for n in 20..24 {
        past_hint(n)?;
        asked(n, 100, false)?;
    }
    assert_eq!(brake(), None, "16 of 25");
    let runs = submit_job(dir, hint(100))?;
    assign_waiting(&connection, &connected, |_| Some(budget()))?;
    assert_eq!(state(&connection, &runs), "queued", "not cancelled");
    Ok(())
}

/// The hints a rule made, oldest first: type, arguments, and the SHA-256 of
/// their files with the name each gets.
fn foreseen(connection: &Connection, rule: &str) -> Result<Vec<(String, String, String)>> {
    Ok(connection
        .prepare(
            "SELECT job_type, args_json, COALESCE(inputs_json, '') FROM jobs
             WHERE hint_rule = ?1 AND hint_until_ms > 0 ORDER BY created_ms, rowid",
        )?
        .query_map([rule], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?)
}

fn predictable(names: &[&str], environment: &str) -> Foreseen {
    let types = names.iter().map(|name| fusion_proto::v1::JobTypeInfo {
        name: (*name).to_owned(),
        cacheable: true,
        predict: true,
        environment: environment.repeat(64),
        ..Default::default()
    });
    let support = fusion_proto::v1::JobSupport {
        types: types.collect(),
        ..budget()
    };
    foreseen_types(
        &["node-a".to_owned()],
        &|_| Some(support.clone()),
        (false, false),
    )
}

#[test]
fn requests_that_advance_by_steps_are_computed_ahead() -> Result<()> {
    let (dir, connection) = setup()?;
    let types = predictable(&["echo"], "a");
    let ask = |args: &str| {
        submit_job(
            dir.path(),
            SubmitOptions {
                node: None,
                args: args.split(' ').map(str::to_owned).collect(),
                ..options(0)
            },
        )
    };
    let look = || foresee(&connection, &types, now_unix_ms()?);
    // Another kind of request in between changes nothing.
    for args in ["n=1 o/01", "x", "n=2 o/02", "y"] {
        ask(args)?;
        look()?;
    }
    assert!(
        foreseen(&connection, "step")?.is_empty(),
        "two are not enough"
    );
    ask("n=3 o/03")?;
    look()?;
    let args = |rule: &str| -> Result<Vec<String>> {
        Ok(foreseen(&connection, rule)?
            .into_iter()
            .map(|(_, args, _)| args)
            .collect())
    };
    assert_eq!(args("step")?, [r#"["n=4","o/04"]"#, r#"["n=5","o/05"]"#]);
    // The next request adds only the one that is missing.
    ask("n=4 o/04")?;
    look()?;
    look()?;
    assert_eq!(args("step")?.len(), 3);
    assert_eq!(args("step")?[2], r#"["n=6","o/06"]"#);
    // Speculative, and useful for a while only.
    let (speculative, alive): (bool, bool) = connection.query_row(
        "SELECT MIN(priority = -2 AND node_id = ''), MIN(useful_until_ms > created_ms)
         FROM jobs WHERE hint_rule = 'step'",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    assert!(speculative && alive);
    // They missed and nobody asked for them: this rule stops, and hints
    // somebody sends do not.
    connection.execute(
        "UPDATE jobs SET state = 'completed', hint_until_ms = created_ms + 1 WHERE hint_rule = 'step'",
        [],
    )?;
    let later = now_unix_ms()? + 1000;
    assert_eq!(hint_brake(&connection, "echo", Some("step"), later)?, None);
    for n in 0..3 {
        connection.execute(
            "INSERT INTO jobs (job_id, node_id, job_type, args_json, timeout_secs, state,
                               created_ms, hint_until_ms, hint_rule)
             VALUES (?1, '', 'echo', ?1, 1, 'completed', 1, 2, 'step')",
            [format!("missed{n}")],
        )?;
    }
    assert_eq!(
        hint_brake(&connection, "echo", Some("step"), later)?.map(|(_, scored)| scored),
        Some(6)
    );
    assert_eq!(hint_brake(&connection, "echo", None, later)?, None);
    // Nobody allowed it: nothing is computed ahead, and nothing piles up.
    let before = args("step")?.len();
    ask("n=5 o/05")?;
    foresee(&connection, &Foreseen::new(), now_unix_ms()?)?;
    look()?;
    assert_eq!(args("step")?.len(), before);
    Ok(())
}

/// The CPUs are part of a result's key: a hint has to run with those its
/// request will get, and that request also takes what ran without a limit.
#[test]
fn auto_limits_reuse_and_foresee_the_same_results() -> Result<()> {
    let (dir, connection) = setup()?;
    let types = predictable(&["echo"], "a");
    let info = &types["echo"][0];
    let ask = |args: &str| {
        submit_job(
            dir.path(),
            SubmitOptions {
                node: None,
                auto_memory: true,
                auto_cpu: true,
                args: vec![args.to_owned()],
                ..options(0)
            },
        )
    };
    let here = ["node-a".to_owned()];
    let assign = || {
        assign_waiting(&connection, &here, |_| {
            Some(fusion_proto::v1::JobSupport {
                types: vec![info.clone()],
                ..budget()
            })
        })
    };
    let cpus = |which: &str| -> Result<Vec<Option<u32>>> {
        Ok(connection
            .prepare(&format!(
                "SELECT cpu_millicores FROM jobs WHERE node_id = 'node-a' AND {which}"
            ))?
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    };
    let done = "UPDATE jobs SET node_id = 'done', state = 'completed' WHERE node_id = 'node-a'";
    // Three with the whole Worker, which measure the type.
    for n in 1..=3 {
        let job = ask(&format!("n={n}"))?;
        foresee(&connection, &types, now_unix_ms()?)?;
        connection.execute(
            "UPDATE jobs SET node_id = 'node-a' WHERE job_id = ?1",
            [&job],
        )?;
        measured(&connection, &job, 4100, 100)?;
        connection.execute("UPDATE jobs SET node_id = 'done' WHERE job_id = ?1", [&job])?;
    }
    assert_eq!(foreseen(&connection, "step")?.len(), 2);
    assign()?;
    assert_eq!(cpus("hint_rule = 'step'")?, [Some(1000)], "one at a time");
    connection.execute(done, [])?;
    ask("n=8")?;
    assign()?;
    assert_eq!(cpus("hint_rule IS NULL")?, [Some(1000)], "the same");
    connection.execute(done, [])?;
    // The other hint never started: it counts as used all the same, or the
    // brake would never let go.
    ask("n=5")?;
    assign()?;
    connection.execute(done, [])?;
    let later = now_unix_ms()? + 24 * 3_600_000;
    let braked = |hits| braked(Some("step"), (hits, 5));
    assert!(braked(2) && !braked(3));
    assert_eq!(hint_score(&connection, "echo", Some("step"), later)?.0, 1);
    // The result of one of the first three.
    let result = |cpu: Option<u32>, args: &str| {
        connection.execute(
            "INSERT INTO results VALUES (?1, 'echo', '', 'confirmed', '', '[]', 0, 1, 1)",
            [result_key("echo", &[args.to_owned()], &[], cpu, info)],
        )
    };
    result(None, "n=2")?;
    ask("n=2")?;
    assign()?;
    assert_eq!(cpus("hint_rule IS NULL")?, [None]);
    connection.execute(done, [])?;
    // Asked for often, and good as it is.
    for _ in 0..2 {
        let job = ask("n=2")?;
        measured(&connection, &job, 4100, 100)?;
    }
    again(&connection, &types, now_unix_ms()?)?;
    assert!(foreseen(&connection, "again")?.is_empty());
    connection.execute("DELETE FROM results", [])?;
    again(&connection, &types, now_unix_ms()?)?;
    assert_eq!(foreseen(&connection, "again")?.len(), 1);
    Ok(())
}

/// Two thousand that ended at once held the queue 1.5 s.
#[test]
fn many_requests_that_end_at_once_are_looked_at_in_turns() -> Result<()> {
    let (_dir, connection) = setup()?;
    let types = predictable(&["echo"], "a");
    for i in 0..250 {
        let state = if i < 150 { "completed" } else { "cancelled" };
        connection.execute(
            "INSERT INTO jobs (job_id, node_id, job_type, args_json, timeout_secs, state,
                               created_ms, foresee)
             VALUES (?1, 'node-a', 'echo', '[]', 60, ?2, 1, 2)",
            params![format!("j{i}"), state],
        )?;
    }
    let left = || -> Result<i64> {
        foresee(&connection, &types, now_unix_ms()?)?;
        Ok(connection.query_row(
            "SELECT COUNT(*) FROM jobs WHERE foresee IS NOT NULL",
            [],
            |row| row.get(0),
        )?)
    };
    assert_eq!([left()?, left()?], [50, 0]);
    Ok(())
}

#[test]
fn the_first_result_of_a_request_is_confirmed_ahead_so_asking_again_is_served() -> Result<()> {
    let (dir, connection) = setup()?;
    let types = predictable(&["echo"], "a");
    let info = &types["echo"][0];
    let ended = |args: &str, state: &str| -> Result<()> {
        let job = submit_job(
            dir.path(),
            SubmitOptions {
                node: None,
                args: vec![args.to_owned()],
                ..options(0)
            },
        )?;
        foresee(&connection, &types, now_unix_ms()?)?;
        let key = result_key("echo", &[args.to_owned()], &[], None, info);
        connection.execute(
            "INSERT OR IGNORE INTO results VALUES (?1, 'echo', '', ?2, '', '[]', 0, 1, 1)",
            params![key, state],
        )?;
        connection.execute(
            "UPDATE jobs SET state = 'completed', result_key = ?2 WHERE job_id = ?1",
            params![job, key],
        )?;
        foresee(&connection, &types, now_unix_ms()?)
    };
    // Nothing of this type was asked for twice yet: no sign it will be.
    ended("w", "unconfirmed")?;
    assert!(foreseen(&connection, "repeat")?.is_empty());
    for args in ["a", "a", "b", "b", "c"] {
        ended(args, "confirmed")?;
    }
    ended("v", "unconfirmed")?;
    assert!(foreseen(&connection, "repeat")?.is_empty(), "two so far");
    ended("c", "confirmed")?;
    ended("x", "unconfirmed")?;
    let hints = foreseen(&connection, "repeat")?;
    assert_eq!(
        hints,
        [("echo".to_owned(), r#"["x"]"#.to_owned(), String::new())]
    );
    // Already confirmed: served as it is.
    ended("y", "confirmed")?;
    assert_eq!(foreseen(&connection, "repeat")?.len(), 1);
    // Only the last 200 count: those repeated long ago no longer do.
    let now = now_unix_ms()?;
    for n in 0..200 {
        connection.execute(
            "INSERT INTO jobs (job_id, node_id, job_type, args_json, timeout_secs, state, created_ms)
             VALUES (?1, 'done', 'echo', ?2, 60, 'completed', ?3)",
            params![format!("new{n}"), format!(r#"["new{n}"]"#), now + n],
        )?;
    }
    ended("z", "unconfirmed")?;
    assert_eq!(foreseen(&connection, "repeat")?.len(), 1, "no longer");
    // A type nobody computes ahead: nothing.
    let none = predictable(&["other"], "a");
    let job = submit_job(dir.path(), options(0))?;
    connection.execute(
        "UPDATE jobs SET state = 'completed', foresee = 2, result_key = ?2 WHERE job_id = ?1",
        params![job, result_key("echo", &[], &[], None, info)],
    )?;
    foresee(&connection, &none, now_unix_ms()?)?;
    assert_eq!(foreseen(&connection, "repeat")?.len(), 1);
    Ok(())
}

#[test]
fn what_comes_after_each_file_is_computed_ahead_for_the_next_one() -> Result<()> {
    let (dir, connection) = setup()?;
    let dir = dir.path();
    let types = predictable(&["thumb", "sum"], "a");
    let files = tempfile::tempdir()?;
    let logo = files.path().join("logo.png");
    fs::write(&logo, "logo")?;
    let ask = |job_type: &str, args: &[String], files: &[&Path]| -> Result<String> {
        let job = submit_job(
            dir,
            SubmitOptions {
                node: None,
                job_type: job_type.to_owned(),
                args: args.to_vec(),
                files: files
                    .iter()
                    .map(|file| file_argument(file.to_str().expect("UTF-8")))
                    .collect(),
                ..options(0)
            },
        )?;
        foresee(&connection, &types, now_unix_ms()?)?;
        Ok(job)
    };
    // "convert" leaves a file; "thumb" takes the same one, "sum" the result
    // and a logo that is always the same. "convert" itself is not foreseen.
    let convert = |name: &str| -> Result<(PathBuf, PathBuf)> {
        let source = files.path().join(format!("{name}.jpg"));
        let result = files.path().join(format!("{name}-big.png"));
        fs::write(&source, name)?;
        fs::write(&result, format!("{name} converted"))?;
        let job = ask(
            "convert",
            &[format!("in/{name}.jpg"), format!("out/{name}-big.png")],
            &[&source],
        )?;
        let made = store_inputs(dir, &[file_argument(result.to_str().expect("UTF-8"))])?;
        connection.execute(
            "UPDATE jobs SET state = 'completed', outputs_json = ?2 WHERE job_id = ?1",
            params![job, serde_json::to_string(&made)?],
        )?;
        foresee(&connection, &types, now_unix_ms()?)?;
        Ok((source, result))
    };
    let then = |name: &str, (source, result): &(PathBuf, PathBuf)| -> Result<[String; 2]> {
        Ok([
            ask(
                "thumb",
                &[format!("in/{name}.jpg"), "64".to_owned()],
                &[source],
            )?,
            ask("sum", &[format!("out/{name}.txt")], &[result, &logo])?,
        ])
    };
    for name in ["sea", "hill", "tree"] {
        let made = convert(name)?;
        assert!(foreseen(&connection, "follow")?.is_empty(), "{name}");
        then(name, &made)?;
    }
    let made = convert("lake")?;
    let hints = foreseen(&connection, "follow")?;
    assert_eq!(hints.len(), 2, "{hints:?}");
    // Exactly what is asked for next, files and all.
    for job in then("lake", &made)? {
        let asked: (String, String, String) = connection.query_row(
            "SELECT job_type, args_json, inputs_json FROM jobs WHERE job_id = ?1",
            [job],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        assert!(hints.contains(&asked), "{asked:?} not in {hints:?}");
    }
    Ok(())
}

#[test]
fn a_popular_result_that_is_no_longer_good_is_computed_again() -> Result<()> {
    let (dir, connection) = setup()?;
    for args in ["often", "often", "often", "once"] {
        let job = submit_job(
            dir.path(),
            SubmitOptions {
                args: vec![args.to_owned()],
                ..options(0)
            },
        )?;
        measured(&connection, &job, 1, 1)?;
    }
    let (now, old) = (now_unix_ms()?, predictable(&["echo"], "a"));
    let key = result_key("echo", &["often".to_owned()], &[], None, &old["echo"][0]);
    connection.execute(
        "INSERT INTO results VALUES (?1, 'echo', '', 'confirmed', '', '[]', 0, 1, 1)",
        [key],
    )?;
    again(&connection, &old, now)?;
    assert!(foreseen(&connection, "again")?.is_empty(), "still good");
    // Its program was updated.
    let new = predictable(&["echo"], "b");
    again(&connection, &new, now)?;
    again(&connection, &new, now)?;
    let hints = foreseen(&connection, "again")?;
    assert_eq!(hints.len(), 1, "once, and only the popular one");
    assert_eq!(hints[0].1, r#"["often"]"#);
    // It ran; minutes later the program changes again: computed again, once.
    let key = |info| result_key("echo", &["often".to_owned()], &[], None, info);
    connection.execute(
        "UPDATE jobs SET state = 'completed', result_key = ?1 WHERE hint_rule = 'again'",
        [key(&new["echo"][0])],
    )?;
    let newer = predictable(&["echo"], "c");
    again(&connection, &newer, now)?;
    again(&connection, &newer, now)?;
    assert_eq!(
        foreseen(&connection, "again")?.len(),
        2,
        "after a second change"
    );
    // One that fails is not sent again every minute.
    connection.execute(
        "UPDATE jobs SET state = 'failed', result_key = ?1
         WHERE hint_rule = 'again' AND result_key IS NULL",
        [key(&newer["echo"][0])],
    )?;
    again(&connection, &newer, now)?;
    assert_eq!(
        foreseen(&connection, "again")?.len(),
        2,
        "not after a failure"
    );
    Ok(())
}

#[test]
fn a_worker_saying_a_program_changed_is_looked_at_at_once() -> Result<()> {
    let (dir, connection) = setup()?;
    for _ in 0..3 {
        let job = submit_job(
            dir.path(),
            SubmitOptions {
                args: vec!["often".to_owned()],
                ..options(0)
            },
        )?;
        measured(&connection, &job, 1, 1)?;
    }
    let support = |environment: &str| {
        let types = predictable(&["echo"], environment);
        fusion_proto::v1::JobSupport {
            types: types["echo"].clone(),
            ..budget()
        }
    };
    let key = result_key(
        "echo",
        &["often".to_owned()],
        &[],
        None,
        &support("a").types[0],
    );
    connection.execute(
        "INSERT INTO results VALUES (?1, 'echo', '', 'confirmed', '', '[]', 0, 1, 1)",
        [key],
    )?;
    let node = ["node-a".to_owned()];
    assign_waiting(&connection, &node, |_| Some(support("a")))?;
    assert!(foreseen(&connection, "again")?.is_empty(), "still good");
    // Moments later its Worker says the program changed: not a minute later.
    assign_waiting(&connection, &node, |_| Some(support("b")))?;
    assert_eq!(foreseen(&connection, "again")?.len(), 1);
    Ok(())
}

#[test]
fn up_to_eight_popular_results_are_computed_again_at_once() -> Result<()> {
    let (dir, connection) = setup()?;
    for args in 0..10 {
        for _ in 0..3 {
            let job = submit_job(
                dir.path(),
                SubmitOptions {
                    args: vec![args.to_string()],
                    ..options(0)
                },
            )?;
            measured(&connection, &job, 1, 1)?;
        }
    }
    again(&connection, &predictable(&["echo"], "b"), now_unix_ms()?)?;
    // Not 4 now and the rest a minute later: as many as it looks for.
    assert_eq!(foreseen(&connection, "again")?.len(), 8);
    Ok(())
}

#[test]
fn a_speculative_job_expires_and_is_cancelled_instead_of_frozen() -> Result<()> {
    let (dir, connection) = setup()?;
    let options = || SubmitOptions {
        node: None,
        useful_for_secs: Some(600),
        not_before_ms: None,
        ..options(0)
    };
    let queued = submit_job(dir.path(), options())?;
    let running = submit_job(dir.path(), options())?;
    connection.execute(
        "UPDATE jobs SET node_id = 'node-a', state = 'running' WHERE job_id = ?1",
        [&running],
    )?;
    let normal = submit(dir.path(), 0)?;
    connection.execute(
        "UPDATE jobs SET state = 'running' WHERE job_id = ?1",
        [&normal],
    )?;
    freeze_for(
        &connection,
        "urgent",
        &[running.clone(), normal.clone()],
        &mut [],
    )?;
    let flags = |job: &str| -> Result<(bool, bool)> {
        Ok(connection.query_row(
            "SELECT cancel_requested, COALESCE(freeze_wanted, 0) FROM jobs WHERE job_id = ?1",
            [job],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?)
    };
    assert_eq!(flags(&running)?, (true, false));
    assert_eq!(flags(&normal)?, (false, true));
    connection.execute(
        "UPDATE jobs SET useful_until_ms = 1 WHERE job_id = ?1",
        [&queued],
    )?;
    expire_speculative(&connection)?;
    assert_eq!(state(&connection, &queued), "cancelled");
    Ok(())
}

#[test]
fn nothing_is_computed_ahead_on_battery() -> Result<()> {
    let (dir, connection) = setup()?;
    let here = ["node-a".to_owned()];
    let mut support = budget();
    support.types[0].cacheable = true;
    support.types[0].environment = "a".repeat(64);
    let battery = |on: bool| {
        connection.execute(
            "UPDATE nodes SET on_battery = ?1 WHERE node_id = 'node-a'",
            [on],
        )
    };
    let assign = || assign_waiting(&connection, &here, |_| Some(support.clone()));
    let ahead = submit_job(
        dir.path(),
        SubmitOptions {
            node: None,
            useful_for_secs: Some(600),
            ..options(0)
        },
    )?;
    battery(true)?;
    assign()?;
    let (node, why) = node_of(&connection, &ahead);
    assert_eq!(node, "");
    assert!(why.unwrap_or_default().contains("battery"));
    battery(false)?;
    assign()?;
    assert_eq!(node_of(&connection, &ahead).0, "node-a");
    // Unplugged halfway: it stops. What was asked for goes on.
    let asked = submit(dir.path(), 0)?;
    connection.execute("UPDATE jobs SET state = 'running'", [])?;
    battery(true)?;
    expire_speculative(&connection)?;
    let cancelled = |job: &str| {
        connection.query_row(
            "SELECT cancel_requested FROM jobs WHERE job_id = ?1",
            [job],
            |row| row.get::<_, bool>(0),
        )
    };
    assert!(cancelled(&ahead)?);
    assert!(!cancelled(&asked)?);
    Ok(())
}

#[test]
fn a_result_keeps_its_files_until_nobody_used_it_for_a_week() -> Result<()> {
    let (dir, connection) = setup()?;
    let (job, _) = run_cached(dir.path(), &connection, 'a', "x")?;
    let stored = manifest(&connection, &job, "outputs_json")?;
    let file = artifact_store(dir.path()).path(&stored[0].sha256).unwrap();
    let old = std::time::SystemTime::now() - Duration::from_secs(2 * 3600);
    fs::File::options()
        .write(true)
        .open(&file)?
        .set_modified(old)?;
    let day = 86_400_000i64;
    connection.execute(
        "UPDATE jobs SET finished_ms = ?1",
        [now_unix_ms()? - 8 * day],
    )?;
    assert_eq!(clean_files(dir.path())?, 0, "a result's file went");
    connection.execute(
        "UPDATE results SET used_ms = ?1",
        [now_unix_ms()? - 8 * day],
    )?;
    assert_eq!(clean_files(dir.path())?, 1);
    let left: i64 = connection.query_row("SELECT COUNT(*) FROM results", [], |row| row.get(0))?;
    assert_eq!(left, 0);
    Ok(())
}

fn complete(job_id: &str) -> WorkerJobEvent {
    event(Event::Complete(JobComplete {
        job_id: job_id.to_owned(),
        exit_code: 0,
        finished_unix_ms: 1,
        ..JobComplete::default()
    }))
}

/// S3-0: the same job sent twice to the same Worker over the same
/// session; what is left of the first time does not end the second.
#[test]
fn what_a_worker_says_of_an_earlier_attempt_does_not_count() -> Result<()> {
    use fusion_proto::v1::JobFailed;
    let (dir, connection) = setup()?;
    let job = submit(dir.path(), 1)?;
    let send = |session: &str| -> Result<String> {
        let commands =
            collect_commands_for(&connection, "node-a", session, protocol::ATTEMPTS, false)?;
        Ok(dispatched(&commands)[0].attempt_id.clone())
    };
    let of = |attempt_id: &str, mut event: WorkerJobEvent| {
        event.attempt_id = attempt_id.to_owned();
        event
    };
    let failed = || {
        event(Event::Failed(JobFailed {
            job_id: job.clone(),
            kind: JobFailureKind::NonzeroExit as i32,
            message: "first".to_owned(),
            ..JobFailed::default()
        }))
    };
    let first = send("s1")?;
    interrupt_session(&connection, "s1", false)?;
    connection.execute("UPDATE jobs SET not_before_ms = 0", [])?;
    assert_eq!(state(&connection, &job), "queued");
    let second = send("s1")?;
    assert!(!first.is_empty() && first != second);
    for late in [failed(), complete(&job)] {
        assert!(record_event(&connection, "node-a", "s1", of(&first, late)).is_err());
        assert_eq!(state(&connection, &job), "dispatched");
    }
    // Nor one that does not say of which it is.
    assert!(record_event(&connection, "node-a", "s1", complete(&job)).is_err());
    // Reconnected: only the current one is taken back; the other stops.
    let resume = |attempt_id: &str| JobResume {
        job_ids: vec![job.clone()],
        attempt_ids: vec![attempt_id.to_owned()],
    };
    let resumed = resume_jobs(&connection, "node-a", "s1", &resume(&first))?;
    assert_eq!(resumed.taken, 0);
    // Stopping the first does not stop the second.
    assert_eq!(resumed.not_expected, [(job.clone(), first.clone())]);
    let resumed = resume_jobs(&connection, "node-a", "s2", &resume(&second))?;
    assert_eq!((resumed.taken, resumed.not_expected.len()), (1, 0));
    record_event(&connection, "node-a", "s2", of(&second, complete(&job)))?;
    assert_eq!(state(&connection, &job), "completed");
    // A second final event changes nothing.
    record_event(&connection, "node-a", "s2", of(&first, failed()))?;
    assert_eq!(state(&connection, &job), "completed");
    Ok(())
}

/// A job whose output did not all arrive says so.
#[test]
fn output_that_did_not_arrive_is_noticed() -> Result<()> {
    for (printed, whole) in [(Some(5), true), (Some(9), false), (None, true)] {
        let (dir, connection) = setup()?;
        let job = submit(dir.path(), 0)?;
        collect_commands(&connection, "node-a", "s1")?;
        let progress = event(Event::Progress(JobProgress {
            job_id: job.clone(),
            stream: OutputStream::Stdout as i32,
            data: b"hello".to_vec(),
            offset: Some(0),
        }));
        record_event(&connection, "node-a", "s1", progress)?;
        let mut done = complete(&job);
        done.output_bytes = printed;
        record_event(&connection, "node-a", "s1", done)?;
        assert_eq!(state(&connection, &job), "completed");
        let warned = system_log(&connection, &job).contains("4 of its 9 bytes");
        assert_eq!(warned, !whole);
    }
    Ok(())
}

/// S3-0: told to forget how a job ended once it is stored or refused,
/// never because the database failed.
#[test]
fn a_worker_forgets_a_final_event_only_when_it_is_settled() -> Result<()> {
    let (dir, connection) = setup()?;
    let job = submit(dir.path(), 0)?;
    collect_commands(&connection, "node-a", "s1")?;
    let mut done = complete(&job);
    done.attempt_id = "one".to_owned();
    let stored = final_attempt(&done).expect("final");
    assert_eq!((stored.job_id, stored.attempt_id), (job, "one".to_owned()));
    assert!(final_attempt(&event(Event::Resume(JobResume::default()))).is_none());

    assert!(settled(&Err(anyhow::anyhow!("of an earlier attempt"))));
    connection.pragma_update(None, "query_only", true)?;
    assert!(!settled(&record_event(
        &connection,
        "node-a",
        "s1",
        done.clone()
    )));
    connection.pragma_update(None, "query_only", false)?;
    assert!(settled(&record_event(&connection, "node-a", "s1", done)));
    Ok(())
}

#[test]
fn a_reconnected_worker_takes_back_its_jobs_and_only_those() -> Result<()> {
    let (dir, connection) = setup()?;
    let kept = submit(dir.path(), 0)?;
    let lost = submit(dir.path(), 1)?;
    let finished = submit(dir.path(), 0)?;
    collect_commands(&connection, "node-a", "s1")?;
    record_event(&connection, "node-a", "s1", complete(&finished))?;
    // Old-session events no longer count once the session changes…
    let resumed = resume_jobs(
        &connection,
        "node-a",
        "s2",
        &has(&[
            kept.clone(),
            finished.clone(),
            "4f6c1c84-0000-4000-8000-000000000000".to_owned(),
        ]),
    )?;
    assert_eq!(resumed.taken, 1);
    // The unknown job is not expected; the finished one is (its final
    // event comes again).
    assert_eq!(
        resumed.not_expected,
        vec![(
            "4f6c1c84-0000-4000-8000-000000000000".to_owned(),
            String::new()
        )]
    );
    assert_eq!(state(&connection, &kept), "dispatched");
    // The job the Worker no longer has is interrupted (and retried).
    assert_eq!(state(&connection, &lost), "queued");
    // …the taken job's events count in the new session.
    assert!(record_event(&connection, "node-a", "s1", complete(&kept)).is_err());
    record_event(&connection, "node-a", "s2", complete(&kept))?;
    assert_eq!(state(&connection, &kept), "completed");
    // A final event sent again is ignored without an error.
    record_event(&connection, "node-a", "s2", complete(&finished))?;
    record_event(&connection, "node-a", "s2", complete(&kept))?;
    assert_eq!(state(&connection, &finished), "completed");
    // Another node cannot take a job that is not its own.
    let other = submit(dir.path(), 0)?;
    collect_commands(&connection, "node-a", "s2")?;
    let resumed = resume_jobs(&connection, "node-b", "s3", &has(&[other.clone()]))?;
    assert_eq!(resumed.taken, 0);
    assert_eq!(state(&connection, &other), "dispatched");
    assert!(record_event(&connection, "node-b", "s3", complete(&other)).is_err());
    Ok(())
}

/// A job sent just as the channel closed never reached the Worker: it
/// waits again without using its only attempt. One that had started
/// is still interrupted.
#[test]
fn a_job_the_worker_never_received_waits_again() -> Result<()> {
    let (dir, connection) = setup()?;
    let unreceived = submit(dir.path(), 0)?;
    let started = submit(dir.path(), 0)?;
    collect_commands(&connection, "node-a", "s1")?;
    record_event(
        &connection,
        "node-a",
        "s1",
        event(Event::Start(JobStart {
            job_id: started.clone(),
            started_unix_ms: 1,
            ..JobStart::default()
        })),
    )?;
    resume_jobs(&connection, "node-a", "s2", &has(&[]))?;
    assert_eq!(state(&connection, &unreceived), "queued");
    assert_eq!(state(&connection, &started), "interrupted");
    Ok(())
}

#[test]
fn during_the_grace_period_only_cancelled_jobs_end() -> Result<()> {
    let (dir, connection) = setup()?;
    let running = submit(dir.path(), 0)?;
    let cancelled = submit(dir.path(), 0)?;
    collect_commands(&connection, "node-a", "s1")?;
    cancel_job(dir.path(), &cancelled)?;
    interrupt_session(&connection, "s1", true)?;
    assert_eq!(state(&connection, &cancelled), "cancelled");
    assert_eq!(state(&connection, &running), "dispatched");
    // A cancellation pending when the Worker took the job back is sent
    // again in the new session.
    let late = submit(dir.path(), 0)?;
    collect_commands(&connection, "node-a", "s1")?;
    connection.execute(
        "UPDATE jobs SET cancel_requested = 1, cancel_sent = 1 WHERE job_id = ?1",
        [&late],
    )?;
    resume_jobs(
        &connection,
        "node-a",
        "s2",
        &has(&[running.clone(), late.clone()]),
    )?;
    let commands = collect_commands(&connection, "node-a", "s2")?;
    assert!(commands.iter().any(|command| matches!(
        &command.command,
        Some(Command::Cancel(cancel)) if cancel.job_id == late
    )));
    // When the grace period ends without the Worker, the rest end too.
    interrupt_session(&connection, "s2", false)?;
    assert_eq!(state(&connection, &running), "interrupted");
    Ok(())
}

#[test]
fn jobs_nobody_takes_back_after_a_restart_end_interrupted() -> Result<()> {
    let (dir, connection) = setup()?;
    let kept = submit(dir.path(), 0)?;
    collect_commands(&connection, "node-a", "s1")?;
    let never = submit_job(
        dir.path(),
        SubmitOptions {
            node: Some("worker-b".to_owned()),
            ..options(0)
        },
    )?;
    collect_commands(&connection, "node-b", "s2")?;
    // The Master restarts with both active.
    let earlier = active_jobs_at_start(&connection)?;
    assert_eq!(earlier.len(), 2);
    // worker-a comes back and takes its job; worker-b never does.
    resume_jobs(
        &connection,
        "node-a",
        "s3",
        &has(std::slice::from_ref(&kept)),
    )?;
    assert_eq!(state(&connection, &never), "dispatched");
    assert_eq!(expire_jobs_from_before(&connection, &earlier)?, 1);
    assert_eq!(state(&connection, &never), "interrupted");
    assert_eq!(
        state(&connection, &kept),
        "dispatched",
        "taken back: not touched"
    );
    Ok(())
}

#[test]
fn reconnect_only_interrupts_jobs_of_older_sessions() -> Result<()> {
    let (dir, connection) = setup()?;
    let old = submit(dir.path(), 0)?;
    collect_commands(&connection, "node-a", "s1")?;
    let new = submit(dir.path(), 0)?;
    collect_commands(&connection, "node-a", "s2")?;
    interrupt_jobs(&connection, "node-a", Some("s2"), "Worker reconnected")?;
    assert_eq!(state(&connection, &old), "interrupted");
    assert_eq!(state(&connection, &new), "dispatched");
    Ok(())
}

#[test]
fn cancel_is_sent_once_and_queued_jobs_cancel_immediately() -> Result<()> {
    let (dir, connection) = setup()?;
    let queued = submit(dir.path(), 0)?;
    cancel_job(dir.path(), &queued)?;
    assert_eq!(state(&connection, &queued), "cancelled");
    assert!(collect_commands(&connection, "node-a", "s1")?.is_empty());

    let running = submit(dir.path(), 0)?;
    collect_commands(&connection, "node-a", "s1")?;
    cancel_job(dir.path(), &running[..8])?;
    let commands = collect_commands(&connection, "node-a", "s1")?;
    assert!(matches!(
        commands.as_slice(),
        [MasterJobCommand {
            command: Some(Command::Cancel(_))
        }]
    ));
    assert!(collect_commands(&connection, "node-a", "s1")?.is_empty());
    Ok(())
}

#[test]
fn process_limits_are_stored_and_dispatched() -> Result<()> {
    let (dir, connection) = setup()?;
    let limited = submit_job(
        dir.path(),
        SubmitOptions {
            pids_max: Some(50),
            ..options(0)
        },
    )?;
    let commands = collect_commands(&connection, "node-a", "s1")?;
    assert_eq!(
        dispatched_limits(&commands),
        [Some(JobLimits {
            pids_max: Some(50),
            ..JobLimits::default()
        })]
    );
    let stored: Option<i64> = connection.query_row(
        "SELECT pids_max FROM jobs WHERE job_id = ?1",
        [&limited],
        |row| row.get(0),
    )?;
    assert_eq!(stored, Some(50));

    submit(dir.path(), 0)?;
    let commands = collect_commands(&connection, "node-a", "s1")?;
    assert_eq!(dispatched_limits(&commands), [Some(JobLimits::default())]);
    Ok(())
}

#[test]
fn zero_processes_is_refused() -> Result<()> {
    let (dir, connection) = setup()?;
    let error = submit_job(
        dir.path(),
        SubmitOptions {
            pids_max: Some(0),
            ..options(0)
        },
    )
    .expect_err("zero is not a limit")
    .to_string();
    assert!(error.contains("--pids"), "{error}");
    let jobs: i64 = connection.query_row("SELECT COUNT(*) FROM jobs", [], |row| row.get(0))?;
    assert_eq!(jobs, 0);
    Ok(())
}

#[test]
fn databases_without_the_pids_column_are_migrated() -> Result<()> {
    let (dir, connection) = setup()?;
    let old_job = submit(dir.path(), 0)?;
    connection.execute("ALTER TABLE jobs DROP COLUMN pids_max", [])?;
    // A database of before that column (schema 1).
    connection.pragma_update(None, "user_version", 1)?;
    drop(connection);

    crate::initialize_database(dir.path())?;
    let connection = open_database(dir.path())?;
    let stored: Option<i64> = connection.query_row(
        "SELECT pids_max FROM jobs WHERE job_id = ?1",
        [&old_job],
        |row| row.get(0),
    )?;
    assert_eq!(stored, None);
    let commands = collect_commands(&connection, "node-a", "s1")?;
    assert_eq!(dispatched_limits(&commands), [Some(JobLimits::default())]);
    Ok(())
}

fn with_requirements() -> SubmitOptions {
    SubmitOptions {
        min_cpus: Some(4),
        min_memory_bytes: Some(4 << 30),
        architectures: vec![
            "amd64".to_owned(),
            "aarch64".to_owned(),
            "x86_64".to_owned(),
        ],
        cpu_millicores: Some(500),
        memory_max_bytes: Some(512 << 20),
        ..options(1)
    }
}

#[test]
fn jobs_without_requirements_dispatch_empty_requirements() -> Result<()> {
    let (dir, connection) = setup()?;
    submit(dir.path(), 0)?;
    let submits = dispatched(&collect_commands(&connection, "node-a", "s1")?);
    assert_eq!(submits.len(), 1);
    assert_eq!(submits[0].requirements, Some(JobRequirements::default()));
    Ok(())
}

#[test]
fn requirements_and_limits_are_stored_and_survive_retries() -> Result<()> {
    let (dir, connection) = setup()?;
    let job_id = submit_job(dir.path(), with_requirements())?;
    let expected_requirements = JobRequirements {
        min_logical_cpus: Some(4),
        min_available_memory_bytes: Some(4 << 30),
        // Aliases normalized, duplicates removed, order kept.
        architectures: vec!["x86_64".to_owned(), "aarch64".to_owned()],
    };
    let expected_limits = JobLimits {
        cpu_millicores: Some(500),
        memory_max_bytes: Some(512 << 20),
        pids_max: None,
    };
    let first = dispatched(&collect_commands(&connection, "node-a", "s1")?);
    assert_eq!(first[0].requirements.as_ref(), Some(&expected_requirements));
    assert_eq!(first[0].limits, Some(expected_limits));

    // The Worker disconnects; the retry carries the same requirements.
    interrupt_session(&connection, "s1", false)?;
    assert_eq!(state(&connection, &job_id), "queued");
    let retry = dispatched(&collect_commands(&connection, "node-a", "s2")?);
    assert_eq!(retry[0].job_id, job_id);
    assert_eq!(retry[0].requirements.as_ref(), Some(&expected_requirements));
    assert_eq!(retry[0].limits, Some(expected_limits));
    Ok(())
}

#[test]
fn invalid_requirements_are_refused() -> Result<()> {
    let (dir, connection) = setup()?;
    for (options, flag) in [
        (
            SubmitOptions {
                min_cpus: Some(0),
                ..options(0)
            },
            "--min-cpus",
        ),
        (
            SubmitOptions {
                min_memory_bytes: Some(0),
                ..options(0)
            },
            "--min-memory",
        ),
        (
            SubmitOptions {
                architectures: vec!["x86_46".to_owned()],
                ..options(0)
            },
            "--architectures",
        ),
    ] {
        let error = format!("{:#}", submit_job(dir.path(), options).expect_err(flag));
        assert!(error.contains(flag), "{error}");
    }
    let jobs: i64 = connection.query_row("SELECT COUNT(*) FROM jobs", [], |row| row.get(0))?;
    assert_eq!(jobs, 0);
    Ok(())
}

#[test]
fn databases_without_requirement_columns_are_migrated() -> Result<()> {
    let (dir, connection) = setup()?;
    let old_job = submit(dir.path(), 0)?;
    for column in ["req_min_cpus", "req_min_memory_bytes", "req_architectures"] {
        connection.execute(&format!("ALTER TABLE jobs DROP COLUMN {column}"), [])?;
    }
    // A database of before those columns (schema 1).
    connection.pragma_update(None, "user_version", 1)?;
    drop(connection);

    crate::initialize_database(dir.path())?;
    let connection = open_database(dir.path())?;
    let submits = dispatched(&collect_commands(&connection, "node-a", "s1")?);
    assert_eq!(submits[0].job_id, old_job);
    assert_eq!(submits[0].requirements, Some(JobRequirements::default()));
    // New jobs on the migrated database keep their requirements.
    submit_job(dir.path(), with_requirements())?;
    let submits = dispatched(&collect_commands(&connection, "node-a", "s1")?);
    assert_eq!(
        submits[0].requirements.as_ref().map(|r| r.min_logical_cpus),
        Some(Some(4))
    );
    Ok(())
}

fn system_log(connection: &Connection, job_id: &str) -> String {
    connection
        .prepare("SELECT data FROM job_logs WHERE job_id = ?1 AND stream = 'system'")
        .and_then(|mut statement| {
            statement
                .query_map([job_id], |row| row.get::<_, Vec<u8>>(0))?
                .map(|data| data.map(|data| String::from_utf8_lossy(&data).into_owned()))
                .collect::<rusqlite::Result<Vec<_>>>()
        })
        .expect("logs")
        .join("\n")
}

fn fail(job_id: &str, kind: JobFailureKind) -> WorkerJobEvent {
    event(Event::Failed(fusion_proto::v1::JobFailed {
        job_id: job_id.to_owned(),
        kind: kind as i32,
        message: "exited with code 3".to_owned(),
        exit_code: Some(3),
        ..Default::default()
    }))
}

#[test]
fn higher_priority_goes_first_then_older() -> Result<()> {
    let (dir, connection) = setup()?;
    let low = submit_job(
        dir.path(),
        SubmitOptions {
            priority: -1,
            ..options(0)
        },
    )?;
    let normal = submit(dir.path(), 0)?;
    let high = submit_job(
        dir.path(),
        SubmitOptions {
            priority: 1,
            ..options(0)
        },
    )?;
    let normal_later = submit(dir.path(), 0)?;
    let order: Vec<String> = dispatched(&collect_commands(&connection, "node-a", "s1")?)
        .into_iter()
        .map(|submit| submit.job_id)
        .collect();
    assert_eq!(order, [high, normal, normal_later, low]);
    Ok(())
}

#[test]
fn failures_are_retried_only_for_the_listed_causes_after_a_wait() -> Result<()> {
    let (dir, connection) = setup()?;
    // Default policy: a non-zero exit is not retried, and it says why.
    let default = submit(dir.path(), 2)?;
    collect_commands(&connection, "node-a", "s1")?;
    record_event(
        &connection,
        "node-a",
        "s1",
        fail(&default, JobFailureKind::NonzeroExit),
    )?;
    assert_eq!(state(&connection, &default), "failed");
    assert!(system_log(&connection, &default).contains("--retry-on does not include exit"));

    let listed = submit_job(
        dir.path(),
        SubmitOptions {
            retry_on: vec!["exit".to_owned(), "oom".to_owned()],
            ..options(1)
        },
    )?;
    collect_commands(&connection, "node-a", "s1")?;
    record_event(
        &connection,
        "node-a",
        "s1",
        fail(&listed, JobFailureKind::NonzeroExit),
    )?;
    assert_eq!(state(&connection, &listed), "queued");
    assert!(system_log(&connection, &listed).contains("retrying in 1 s (attempt 2 of 2)"));
    // It waits before being sent again.
    assert!(dispatched(&collect_commands(&connection, "node-a", "s1")?).is_empty());
    connection.execute(
        "UPDATE jobs SET not_before_ms = 0 WHERE job_id = ?1",
        [&listed],
    )?;
    assert_eq!(
        dispatched(&collect_commands(&connection, "node-a", "s1")?).len(),
        1
    );
    // No attempts left: it ends, and says so.
    record_event(
        &connection,
        "node-a",
        "s1",
        fail(&listed, JobFailureKind::MemoryLimit),
    )?;
    assert_eq!(state(&connection, &listed), "oom_killed");
    assert!(system_log(&connection, &listed).contains("no attempts left (2 of 2)"));

    // A cancellation is never retried.
    let cancelled = submit_job(
        dir.path(),
        SubmitOptions {
            retry_on: RETRY_CAUSES.map(str::to_owned).to_vec(),
            ..options(3)
        },
    )?;
    collect_commands(&connection, "node-a", "s1")?;
    record_event(
        &connection,
        "node-a",
        "s1",
        fail(&cancelled, JobFailureKind::Cancelled),
    )?;
    assert_eq!(state(&connection, &cancelled), "cancelled");

    assert!(
        submit_job(
            dir.path(),
            SubmitOptions {
                retry_on: vec!["never".to_owned()],
                ..options(1)
            }
        )
        .is_err()
    );
    Ok(())
}

#[test]
fn a_drained_or_paused_node_gets_no_new_jobs_and_held_nodes_say_why() -> Result<()> {
    let (dir, connection) = setup()?;
    let job_id = submit(dir.path(), 0)?;
    crate::set_drained(dir.path(), "worker-a", true)?;
    connection.execute("UPDATE nodes SET paused = 1 WHERE node_id = 'node-b'", [])?;
    assert!(dispatched(&collect_commands(&connection, "node-a", "s1")?).is_empty());
    assert_eq!(state(&connection, &job_id), "queued");
    let held = held_nodes(&connection, true)?;
    assert!(held["node-a"].starts_with("drained"), "{held:?}");
    assert_eq!(
        held["node-b"],
        "paused by its owner or while its programs use the CPU"
    );
    crate::set_drained(dir.path(), "worker-a", false)?;
    assert!(!held_nodes(&connection, true)?.contains_key("node-a"));
    // A job for that node (--node) waits while its owner has it paused.
    connection.execute("UPDATE nodes SET paused = 1 WHERE node_id = 'node-a'", [])?;
    assert!(dispatched(&collect_commands(&connection, "node-a", "s1")?).is_empty());
    connection.execute("UPDATE nodes SET paused = 0 WHERE node_id = 'node-a'", [])?;
    assert_eq!(
        dispatched(&collect_commands(&connection, "node-a", "s1")?).len(),
        1
    );
    Ok(())
}

#[test]
fn a_busy_node_gets_nothing_new_and_keeps_all_it_runs() -> Result<()> {
    let (dir, connection) = setup()?;
    let running = submit(dir.path(), 0)?;
    assert_eq!(
        dispatched(&collect_commands(&connection, "node-a", "s1")?).len(),
        1
    );
    // A service member runs there too.
    connection.execute(
        "UPDATE jobs SET state = 'running', member_name = 'web' WHERE job_id = ?1",
        [&running],
    )?;
    let waiting = submit(dir.path(), 0)?;
    connection.execute("UPDATE nodes SET busy = 1 WHERE node_id = 'node-a'", [])?;
    // Nothing new, also with --node: it waits, and says why without
    // saying which application.
    assert!(dispatched(&collect_commands(&connection, "node-a", "s1")?).is_empty());
    assert_eq!(state(&connection, &waiting), "queued");
    let held = held_nodes(&connection, true)?;
    assert_eq!(held["node-a"], "busy: its owner is using it");
    // What runs stays: the dispatcher moves members only off drained and
    // paused nodes.
    assert!(!held_nodes(&connection, false)?.contains_key("node-a"));
    crate::service::move_off_held(&connection, &held_nodes(&connection, false)?)?;
    let (state_now, cancel): (String, bool) = connection.query_row(
        "SELECT state, cancel_requested FROM jobs WHERE job_id = ?1",
        [&running],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    assert_eq!((state_now.as_str(), cancel), ("running", false));
    // Not busy again: the waiting one goes.
    connection.execute("UPDATE nodes SET busy = 0 WHERE node_id = 'node-a'", [])?;
    assert_eq!(
        dispatched(&collect_commands(&connection, "node-a", "s1")?).len(),
        1
    );
    Ok(())
}

#[test]
fn closing_a_blender_job_notes_it_in_the_library() -> Result<()> {
    let (dir, connection) = setup()?;
    let check = || -> Result<(Option<i64>, Option<i64>, String)> {
        Ok(connection.query_row(
            "SELECT ok_ms, failed_ms, reason FROM app_checks
                 WHERE app = 'blender' AND node_id = 'node-a'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?)
    };
    let ends = |good: bool| -> Result<()> {
        let job_id = submit(dir.path(), 0)?;
        connection.execute(
            "UPDATE jobs SET job_type = ?2, job_type_version = '4.5.1' WHERE job_id = ?1",
            params![job_id, fusion_build::blender::RENDER_TYPE],
        )?;
        collect_commands(&connection, "node-a", "s1")?;
        let done = if good {
            Event::Complete(JobComplete {
                job_id,
                finished_unix_ms: 2,
                ..JobComplete::default()
            })
        } else {
            Event::Failed(fusion_proto::v1::JobFailed {
                job_id,
                kind: JobFailureKind::NonzeroExit as i32,
                message: "exit status 1".to_owned(),
                ..fusion_proto::v1::JobFailed::default()
            })
        };
        record_event(&connection, "node-a", "s1", event(done))
    };
    ends(true)?;
    let (ok, failed, _) = check()?;
    assert!(ok.is_some() && failed.is_none());
    ends(false)?;
    let (still_ok, failed, reason) = check()?;
    assert_eq!(still_ok, ok, "a failure keeps the last good run");
    assert!(
        failed.is_some() && reason.contains("exit status 1"),
        "{reason}"
    );
    Ok(())
}

#[test]
fn a_job_that_is_not_idempotent_waits_for_the_user_to_retry_it() -> Result<()> {
    let (dir, connection) = setup()?;
    let job_id = submit(dir.path(), 3)?;
    let mut commands = collect_commands(&connection, "node-a", "s1")?;
    let types = [fusion_proto::v1::JobTypeInfo {
        files: false,
        version: String::new(),
        name: "echo".to_owned(),
        max_timeout_secs: 0,
        not_idempotent: true,
        ..Default::default()
    }];
    mark_not_idempotent(&connection, &mut commands, &types)?;
    assert_eq!(dispatched(&commands).len(), 1);
    interrupt_session(&connection, "s1", false)?;
    assert_eq!(state(&connection, &job_id), "interrupted");
    assert!(system_log(&connection, &job_id).contains("fusion job retry"));

    retry_job(dir.path(), &job_id)?;
    assert_eq!(state(&connection, &job_id), "queued");
    assert_eq!(
        dispatched(&collect_commands(&connection, "node-a", "s2")?).len(),
        1
    );
    let (attempts, max_attempts): (i64, i64) = connection.query_row(
        "SELECT attempts, max_attempts FROM jobs WHERE job_id = ?1",
        [&job_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    assert_eq!((attempts, max_attempts), (2, 2));
    // Only jobs that ended without completing.
    assert!(retry_job(dir.path(), &job_id).is_err());
    Ok(())
}

/// S3-0: a job sent after the copy was made waits again once it is
/// restored: only one that can run twice is sent by itself.
#[test]
fn after_a_restore_a_job_that_may_have_run_waits_for_a_person() -> Result<()> {
    for not_idempotent in [true, false] {
        let (dir, connection) = setup()?;
        let job_id = submit(dir.path(), 3)?;
        let copy = crate::backup::make(dir.path(), "manual-")?;
        collect_commands(&connection, "node-a", "s1")?;
        record_event(&connection, "node-a", "s1", complete(&job_id))?;
        drop(connection);
        crate::backup::restore(dir.path(), &copy)?;

        let types = [fusion_proto::v1::JobTypeInfo {
            name: "echo".to_owned(),
            not_idempotent,
            ..Default::default()
        }];
        let connection = open_database(dir.path())?;
        let send = || -> Result<usize> {
            let mut commands = collect_commands(&connection, "node-a", "s2")?;
            mark_not_idempotent(&connection, &mut commands, &types)?;
            Ok(dispatched(&commands).len())
        };
        if not_idempotent {
            assert_eq!(send()?, 0);
            // The Worker still had how it ended: told, for that person.
            for _ in 0..2 {
                record_event(&connection, "node-a", "s2", complete(&job_id))?;
            }
            let log = system_log(&connection, &job_id);
            assert_eq!(log.matches("already ran this job").count(), 1, "{log}");
            assert_eq!(state(&connection, &job_id), "interrupted");
            assert!(system_log(&connection, &job_id).contains("fusion job retry"));
            retry_job(dir.path(), &job_id)?;
        }
        assert_eq!(send()?, 1);
        assert_eq!(state(&connection, &job_id), "dispatched");
    }
    Ok(())
}

/// The pieces of `batch_id`: (first, node, state, copy of).
fn pieces_of(connection: &Connection, batch_id: &str) -> Vec<(i64, String, String, bool)> {
    connection
        .prepare(
            "SELECT batch_first, node_id, state, copy_of IS NOT NULL FROM jobs
                 WHERE batch_id = ?1 ORDER BY batch_first, created_ms",
        )
        .and_then(|mut statement| {
            statement
                .query_map([batch_id], |row| {
                    Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
                })?
                .collect()
        })
        .expect("pieces")
}

fn job_at(connection: &Connection, batch_id: &str, first: i64, copy: bool) -> String {
    connection
        .query_row(
            "SELECT job_id FROM jobs WHERE batch_id = ?1 AND batch_first = ?2
                      AND (copy_of IS NOT NULL) = ?3",
            params![batch_id, first, copy],
            |row| row.get(0),
        )
        .expect("piece")
}

/// Dispatches what `node` was given and starts it `ago_ms` back.
fn run_on(connection: &Connection, node: &str, session: &str, ago_ms: i64) -> Result<()> {
    for submit in dispatched(&collect_commands(connection, node, session)?) {
        record_event(
            connection,
            node,
            session,
            event(Event::Start(JobStart {
                job_id: submit.job_id.clone(),
                ..JobStart::default()
            })),
        )?;
        connection.execute(
            "UPDATE jobs SET started_ms = started_ms - ?2 WHERE job_id = ?1",
            params![submit.job_id, ago_ms],
        )?;
    }
    Ok(())
}

/// A Worker of `cpus` CPUs whose `kind` comes from `sheet` ("": by hand).
fn with_sheet(kind: &str, sheet: &str, cpus: u32) -> fusion_proto::v1::JobSupport {
    let mut support = budget();
    support.cpu_millicores = cpus * 1000;
    support.types[0].name = kind.to_owned();
    support.types[0].sheet = sheet.to_owned();
    support
}

/// A batch of `pieces` numbers, one CPU each.
fn sheet_batch(dir: &Path, kind: &str, node: Option<&str>, pieces: u64) -> Result<String> {
    crate::batch::submit_batch(
        dir,
        SubmitOptions {
            node: node.map(str::to_owned),
            job_type: kind.to_owned(),
            args: vec!["{first}".to_owned()],
            cpu_millicores: Some(1000),
            memory_max_bytes: Some(1 << 20),
            ..options(1)
        },
        (1, pieces),
        Some(1),
    )
}

fn sheets_of(connection: &Connection, batch: &str) -> Vec<Option<String>> {
    connection
        .prepare("SELECT DISTINCT req_sheet FROM jobs WHERE batch_id = ?1")
        .and_then(|mut all| all.query_map([batch], |row| row.get(0))?.collect())
        .expect("sheets")
}

/// 7b: two Workers with the same type name and another sheet never share
/// a batch, not even within one pass, nor after one of them changes it.
#[test]
fn a_batch_keeps_to_the_sheet_it_started_with() -> Result<()> {
    let (dir, connection) = setup()?;
    let both = ["node-a".to_owned(), "node-b".to_owned()];
    let (one, two) = ("1".repeat(64), "2".repeat(64));
    let batch = sheet_batch(dir.path(), "echo", None, 4)?;
    let at = |a: &'static str, b: &'static str| {
        move |node: &str| {
            let sheet = if node == "node-a" { a } else { b };
            Some(with_sheet("echo", &sheet.repeat(64), 2))
        }
    };
    // One each: it waits a moment, then the tie is settled the same way
    // every time.
    assign_waiting(&connection, &both, at("2", "1"))?;
    assert_eq!(sheets_of(&connection, &batch), [None]);
    connection.execute(
        "UPDATE jobs SET created_ms = created_ms - ?2 WHERE batch_id = ?1",
        params![batch, TIE_WAIT_MS + 1000],
    )?;
    assign_waiting(&connection, &both, at("2", "1"))?;
    assert_eq!(sheets_of(&connection, &batch), [Some(two.clone())]);
    let nodes = |first: i64| node_of(&connection, &job_at(&connection, &batch, first, false));
    assert_eq!(
        [nodes(1).0, nodes(2).0, nodes(3).0, nodes(4).0],
        ["node-a", "node-a", "", ""]
    );
    let why = nodes(1).1.unwrap_or_default();
    assert!(
        why.contains("not chosen: worker-b: F14: ") && why.contains("111111111111,"),
        "{why}"
    );
    // It is what the Worker is sent.
    let mut commands = collect_commands(&connection, "node-a", "s1")?;
    keep_to_sheet(
        &connection,
        &mut commands,
        &with_sheet("echo", &two, 2).types,
    )?;
    let sent = dispatched(&commands);
    assert_eq!(sent.len(), 2);
    assert!(sent.iter().all(|submit| submit.sheet == two));
    // Its owner changes it halfway: nobody has the batch's any more.
    interrupt_session(&connection, "s1", false)?;
    connection.execute("UPDATE jobs SET not_before_ms = NULL", [])?;
    assign_waiting(&connection, &both, at("1", "1"))?;
    for first in 1..=4 {
        let (node, why) = nodes(first);
        assert_eq!(node, "");
        assert_eq!(why.unwrap_or_default().matches("F14: ").count(), 2);
    }
    // Another one has it: the rest go there, a copy of a piece too.
    assign_waiting(&connection, &both, at("1", "2"))?;
    assert_eq!(nodes(1).0, "node-b");
    run_on(&connection, "node-b", "s2", 60_000)?;
    for first in [1, 2] {
        let job = job_at(&connection, &batch, first, false);
        if first == 1 {
            record_event(&connection, "node-b", "s2", complete(&job))?;
            connection.execute(
                "UPDATE jobs SET finished_ms = started_ms + 100 WHERE job_id = ?1",
                [&job],
            )?;
        }
    }
    connection.execute(
        "UPDATE jobs SET state = 'completed', started_ms = 1, finished_ms = 101, node_id = 'node-b'
             WHERE batch_id = ?1 AND state = 'queued'",
        [&batch],
    )?;
    copy_slow_pieces(&connection, &both)?;
    let copy = job_at(&connection, &batch, 2, true);
    assign_waiting(&connection, &both, at("1", "2"))?;
    let (node, why) = node_of(&connection, &copy);
    assert_eq!(node, "");
    assert!(why.unwrap_or_default().contains("worker-a: F14: "));
    // Another batch is free to use the other sheet; a job on its own is
    // tied to none.
    let alone = submit_job(
        dir.path(),
        SubmitOptions {
            node: None,
            ..options(0)
        },
    )?;
    let next = sheet_batch(dir.path(), "echo", None, 1)?;
    assign_waiting(&connection, &both, at("1", "1"))?;
    assert_eq!(sheets_of(&connection, &next), [Some(one)]);
    let tied: Option<String> = connection.query_row(
        "SELECT req_sheet FROM jobs WHERE job_id = ?1",
        [&alone],
        |row| row.get(0),
    )?;
    assert_eq!(tied, None);
    Ok(())
}

/// 7b: with `--node` the Master does not choose; what it sends is looked
/// at. The same for a piece whose Worker changed its sheet in between.
#[test]
fn a_piece_is_not_sent_to_a_worker_whose_sheet_changed() -> Result<()> {
    let (dir, connection) = setup()?;
    let (one, two) = ("1".repeat(64), "2".repeat(64));
    for node in [Some("worker-a"), None] {
        let batch = sheet_batch(dir.path(), "echo", node, 2)?;
        let second = job_at(&connection, &batch, 2, false);
        let send = |sheet: &str| -> Result<Vec<JobSubmit>> {
            let support = with_sheet("echo", sheet, 1);
            assign_waiting(&connection, &["node-a".to_owned()], |_| {
                Some(with_sheet("echo", &one, 4))
            })?;
            let mut commands = collect_commands(&connection, "node-a", "s1")?;
            keep_to_sheet(&connection, &mut commands, &support.types)?;
            Ok(dispatched(&commands))
        };
        connection.execute(
            "UPDATE jobs SET not_before_ms = 1 << 60 WHERE job_id = ?1",
            [&second],
        )?;
        assert_eq!(send(&one)?.len(), 1);
        assert_eq!(sheets_of(&connection, &batch), [Some(one.clone())]);
        for sheet in [two.as_str(), ""] {
            connection.execute(
                "UPDATE jobs SET not_before_ms = NULL WHERE job_id = ?1",
                [&second],
            )?;
            assert!(send(sheet)?.is_empty());
            assert_eq!(state(&connection, &second), "queued");
            let (attempts, waits, why): (i64, bool, Option<String>) = connection.query_row(
                "SELECT attempts, not_before_ms > created_ms, message FROM jobs WHERE job_id = ?1",
                [&second],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get::<_, Option<bool>>(1)?.unwrap_or(false),
                        row.get(2)?,
                    ))
                },
            )?;
            assert_eq!((attempts, waits), (0, node.is_some()));
            // Chosen by the Master, it is chosen again; where, says why.
            assert_eq!(
                why.is_some_and(|why| why.starts_with("F14: ")),
                node.is_some()
            );
            let expected = if node.is_some() { "node-a" } else { "" };
            assert_eq!(node_of(&connection, &second).0, expected);
        }
        // The sheet comes back: it goes, and no longer says it waits.
        connection.execute("UPDATE jobs SET not_before_ms = NULL", [])?;
        assert_eq!(send(&one)?.len(), 1);
        let why: Option<String> = connection.query_row(
            "SELECT message FROM jobs WHERE job_id = ?1",
            [&second],
            |row| row.get(0),
        )?;
        assert_eq!(why, None);
        connection.execute("UPDATE jobs SET state = 'completed'", [])?;
    }
    Ok(())
}

/// 7b (H2): the Blender adapter and one sheet of it share a render, two
/// sheets do not.
#[test]
fn the_blender_adapter_shares_a_render_with_a_sheet() -> Result<()> {
    let (dir, connection) = setup()?;
    let kind = fusion_build::blender::RENDER_TYPE;
    let one = "1".repeat(64);
    let send = |node: &str, sheet: &str| -> Result<usize> {
        let mut commands = collect_commands(&connection, node, "s1")?;
        keep_to_sheet(
            &connection,
            &mut commands,
            &with_sheet(kind, sheet, 1).types,
        )?;
        Ok(dispatched(&commands).len())
    };
    let batch = sheet_batch(dir.path(), kind, None, 3)?;
    assign_waiting(&connection, &["node-a".to_owned()], |_| {
        Some(with_sheet(kind, "", 1))
    })?;
    assert_eq!(send("node-a", "")?, 1);
    assert_eq!(sheets_of(&connection, &batch), [None]);
    let both = ["node-a".to_owned(), "node-b".to_owned()];
    assign_waiting(&connection, &both, |node| {
        Some(with_sheet(
            kind,
            if node == "node-a" { "" } else { &one },
            1,
        ))
    })?;
    assert_eq!(sheets_of(&connection, &batch), [Some(one.clone())]);
    assert_eq!(send("node-b", &one)?, 1);
    connection.execute(
        "UPDATE jobs SET state = 'completed' WHERE state = 'dispatched'",
        [],
    )?;
    // The adapter may still take the last one; another sheet may not.
    let last = job_at(&connection, &batch, 3, false);
    assign_waiting(&connection, &both[1..], |_| {
        Some(with_sheet(kind, &"2".repeat(64), 1))
    })?;
    assert_eq!(node_of(&connection, &last).0, "");
    assign_waiting(&connection, &both[..1], |_| Some(with_sheet(kind, "", 1)))?;
    assert_eq!(send("node-a", "")?, 1);
    Ok(())
}

/// 7b: a mended sheet is chosen by `batch retry` only while no piece is
/// done: it would mix two.
#[test]
fn a_batch_chooses_its_sheet_again_only_with_nothing_done() -> Result<()> {
    for done in [false, true] {
        let (dir, connection) = setup()?;
        let batch = sheet_batch(dir.path(), "echo", None, 2)?;
        let on = |sheet: &'static str| {
            assign_waiting(&connection, &["node-a".to_owned()], move |_| {
                Some(with_sheet("echo", &sheet.repeat(64), 1))
            })
        };
        on("1")?;
        let end = if done { "completed" } else { "failed" };
        connection.execute(
            "UPDATE jobs SET state = ?2 WHERE batch_id = ?1 AND node_id != ''",
            params![batch, end],
        )?;
        crate::batch::retry_batch(dir.path(), &batch, false)?;
        on("2")?;
        let kept = if done { "1" } else { "2" };
        assert_eq!(sheets_of(&connection, &batch), [Some(kept.repeat(64))]);
    }
    Ok(())
}

#[test]
fn a_slow_worker_gets_no_more_pieces_and_its_last_one_is_copied() -> Result<()> {
    let (dir, connection) = setup()?;
    let batch_id = crate::batch::submit_batch(
        dir.path(),
        SubmitOptions {
            node: None,
            args: vec!["{first}".to_owned()],
            ..options(0)
        },
        (1, 4),
        Some(1),
    )?;
    let both = ["node-a".to_owned(), "node-b".to_owned()];
    let all = |_: &str| Some(budget());
    // One piece each (a job without --cpus takes a whole budget).
    assign_waiting(&connection, &both, all)?;
    run_on(&connection, "node-a", "sa", 2_000)?;
    run_on(&connection, "node-b", "sb", 60_000)?;
    let first_a = job_at(&connection, &batch_id, 1, false);
    record_event(&connection, "node-a", "sa", complete(&first_a))?;
    // node-a: 2 s a piece; node-b: still on its first after 60 s. Two
    // pieces left take node-a 4 s, so node-b gets none of them.
    assign_waiting(&connection, &both, all)?;
    let third = job_at(&connection, &batch_id, 3, false);
    let fourth = job_at(&connection, &batch_id, 4, false);
    assert_eq!(node_of(&connection, &third).0, "node-a");
    let (node, why) = node_of(&connection, &fourth);
    assert_eq!(node, "");
    let why = why.unwrap_or_default();
    assert!(
        why.contains("worker-b: a piece of this batch takes it about "),
        "{why}"
    );
    // Nothing is copied while pieces wait.
    copy_slow_pieces(&connection, &both)?;
    assert_eq!(pieces_of(&connection, &batch_id).len(), 4);
    run_on(&connection, "node-a", "sa", 2_000)?;
    record_event(&connection, "node-a", "sa", complete(&third))?;
    assign_waiting(&connection, &both, all)?;
    assert_eq!(node_of(&connection, &fourth).0, "node-a");
    run_on(&connection, "node-a", "sa", 2_000)?;
    record_event(&connection, "node-a", "sa", complete(&fourth))?;
    // Now node-b's piece holds the batch back: it is copied, and the
    // copy goes to node-a only, never to node-b.
    copy_slow_pieces(&connection, &both)?;
    copy_slow_pieces(&connection, &both)?;
    let slow = job_at(&connection, &batch_id, 2, false);
    let copy = job_at(&connection, &batch_id, 2, true);
    assert_eq!(pieces_of(&connection, &batch_id).len(), 5);
    assign_waiting(&connection, &["node-b".to_owned()], all)?;
    let (node, why) = node_of(&connection, &copy);
    assert_eq!(node, "");
    assert!(
        why.unwrap_or_default()
            .contains("it already runs this piece")
    );
    assign_waiting(&connection, &both, all)?;
    assert_eq!(node_of(&connection, &copy).0, "node-a");
    run_on(&connection, "node-a", "sa", 2_000)?;
    record_event(&connection, "node-a", "sa", complete(&copy))?;
    // The copy counts; node-b's run is stopped, not retried.
    let cancel = collect_commands(&connection, "node-b", "sb")?;
    assert!(
        matches!(cancel.as_slice(), [MasterJobCommand { command: Some(Command::Cancel(c)) }]
                if c.reason.contains("another run of this piece completed first")),
        "{cancel:?}"
    );
    record_event(
        &connection,
        "node-b",
        "sb",
        fail(&slow, JobFailureKind::Cancelled),
    )?;
    assert_eq!(state(&connection, &slow), "cancelled");
    assert!(system_log(&connection, &slow).contains("completed this piece first"));
    let pieces = crate::batch::piece_rows(&connection, &batch_id)?;
    assert_eq!(pieces.len(), 4);
    assert!(pieces.iter().all(|piece| piece.state == "completed"));
    assert_eq!(pieces[1].job_id(), copy);
    // A late result from the slow run changes nothing.
    record_event(&connection, "node-b", "sb", complete(&slow))?;
    assert_eq!(
        crate::batch::piece_rows(&connection, &batch_id)?[1].job_id(),
        copy
    );
    Ok(())
}

/// Completes a job with `files` (path, contents), stored as PutArtifact does.
fn complete_with(
    dir: &Path,
    connection: &Connection,
    node: &str,
    job_id: &str,
    files: &[(&str, &str)],
) -> Result<()> {
    let mut outputs = Vec::new();
    for (path, contents) in files {
        let source = dir.join("result.tmp");
        fs::write(&source, contents)?;
        let (sha256, size) = artifact_store(dir).add_file(&source)?;
        outputs.push(ArtifactEntry {
            path: (*path).to_owned(),
            sha256,
            size,
            executable: false,
        });
    }
    let done = event(Event::Complete(JobComplete {
        job_id: job_id.to_owned(),
        outputs,
        ..JobComplete::default()
    }));
    record_event(connection, node, node, done)
}

/// A batch with one piece per owner, each run by it, all running or
/// completed except those in `running`: piece N leaves `part_N`.
fn batch_done_by(
    dir: &Path,
    connection: &Connection,
    owners: &[&str],
    running: &[usize],
) -> Result<String> {
    let batch_id = crate::batch::submit_batch(
        dir,
        SubmitOptions {
            node: None,
            args: vec!["{first}".to_owned()],
            cpu_millicores: Some(1),
            memory_max_bytes: Some(1 << 20),
            ..options(0)
        },
        (1, owners.len() as u64),
        Some(1),
    )?;
    for (index, owner) in owners.iter().enumerate() {
        let number = index + 1;
        let job = job_at(connection, &batch_id, number as i64, false);
        // Straight to its owner: who gets which piece is not tested here.
        connection.execute(
            "UPDATE jobs SET node_id = ?2, placement = 'chosen' WHERE job_id = ?1",
            params![job, owner],
        )?;
        run_on(connection, owner, owner, 1_000)?;
        if !running.contains(&number) {
            let (path, contents) = (format!("part_{number}"), format!("result {number}"));
            complete_with(dir, connection, owner, &job, &[(&path, &contents)])?;
        }
    }
    Ok(batch_id)
}

fn revoke_and_forget_b(dir: &Path, connection: &Connection) -> Result<()> {
    crate::revoke_node(connection, "node-b", "worker-b", now_unix_ms()?)?;
    crate::forget(dir, "worker-b")?;
    Ok(())
}

fn assert_parts(out: &Path, count: usize) {
    for number in 1..=count {
        let part = out.join(format!("part_{number}"));
        let text = fs::read_to_string(&part).unwrap_or_else(|_| panic!("{part:?} is missing"));
        assert_eq!(text, format!("result {number}"));
    }
    assert_eq!(fs::read_dir(out).expect("folder").count(), count);
}

#[test]
fn forgetting_a_worker_keeps_the_results_of_its_pieces() -> Result<()> {
    let (a, b) = ("node-a", "node-b");
    for owners in [[b, a, a, a], [a, a, b, a], [a, a, a, b], [b, b, b, b]] {
        let (dir, connection) = setup()?;
        let batch = batch_done_by(dir.path(), &connection, &owners, &[])?;
        connection.execute(
                "INSERT INTO jobs (job_id, node_id, job_type, args_json, timeout_secs, state, created_ms)
                 VALUES ('alone', 'node-b', 'echo', '[]', 60, 'completed', 1)",
                [],
            )?;
        revoke_and_forget_b(dir.path(), &connection)?;
        let out = dir.path().join("out");
        crate::batch::fetch_batch(dir.path(), &batch, Some(out.clone()), false)?;
        assert_parts(&out, 4);
        let alone: i64 = connection.query_row(
            "SELECT COUNT(*) FROM jobs WHERE job_id = 'alone'",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(alone, 0, "a job of its own goes with the Worker");
    }
    Ok(())
}

#[test]
fn forgetting_a_worker_with_an_unfinished_piece_is_not_complete() -> Result<()> {
    let (dir, connection) = setup()?;
    let owners = ["node-a", "node-b", "node-a"];
    let batch = batch_done_by(dir.path(), &connection, &owners, &[2])?;
    revoke_and_forget_b(dir.path(), &connection)?;
    let out = dir.path().join("out");
    let error = crate::batch::fetch_batch(dir.path(), &batch, Some(out.clone()), false)
        .expect_err("a piece never finished");
    // Its channel never closed here: the piece is not left as running.
    assert!(error.to_string().contains("2-2 (cancelled)"), "{error}");
    assert!(!out.exists());
    Ok(())
}

#[test]
fn a_batch_keeps_its_files_until_its_last_piece_is_old() -> Result<()> {
    let (dir, connection) = setup()?;
    let batch = batch_done_by(dir.path(), &connection, &["node-a", "node-b"], &[2])?;
    let store = artifact_store(dir.path());
    let first = job_at(&connection, &batch, 1, false);
    let kept = manifest(&connection, &first, "outputs_json")?[0]
        .sha256
        .clone();
    let alone = submit(dir.path(), 0)?;
    run_on(&connection, "node-a", "node-a", 1_000)?;
    complete_with(dir.path(), &connection, "node-a", &alone, &[("x", "alone")])?;
    let gone = manifest(&connection, &alone, "outputs_json")?[0]
        .sha256
        .clone();
    for id in [&kept, &gone] {
        fs::File::options()
            .write(true)
            .open(store.path(id).expect("stored"))?
            .set_modified(std::time::SystemTime::now() - Duration::from_secs(2 * 3600))?;
    }
    let old = now_unix_ms()? - 8 * 86_400_000;
    connection.execute(
        "UPDATE jobs SET finished_ms = ?1 WHERE state = 'completed'",
        [old],
    )?;
    assert_eq!(clean_files(dir.path())?, 1, "only the job of its own");
    assert!(store.path(&gone).is_none());
    assert!(
        store.path(&kept).is_some(),
        "its batch has not finished: still wanted"
    );
    connection.execute(
        "UPDATE jobs SET state = 'completed', finished_ms = ?1 WHERE state = 'running'",
        [old],
    )?;
    assert_eq!(clean_files(dir.path())?, 1);
    assert!(store.path(&kept).is_none());
    Ok(())
}

fn fetch(dir: &Path, batch: &str, partial: bool) -> std::result::Result<PathBuf, String> {
    let out = dir.join(uuid::Uuid::new_v4().to_string());
    match crate::batch::fetch_batch(dir, batch, Some(out.clone()), partial) {
        Ok(()) => Ok(out),
        Err(error) => {
            assert!(!out.exists(), "a refused batch wrote something");
            Err(format!("{error:#}"))
        }
    }
}

#[test]
fn a_batch_may_leave_more_than_a_job() -> Result<()> {
    let (dir, connection) = setup()?;
    let batch = batch_done_by(dir.path(), &connection, &FOUR[..3], &[])?;
    // 6 GiB as far as the manifests say, without writing them.
    let large = connection.execute(
        "UPDATE jobs SET outputs_json = replace(outputs_json, '\"size\":8', '\"size\":2147483648')",
        [],
    )?;
    assert_eq!(large, 3);
    match fetch(dir.path(), &batch, false) {
        Ok(out) => assert_parts(&out, 3),
        // This disk may not have 6 GiB free; the limit is not the reason.
        Err(error) => assert!(error.contains("not enough disk"), "{error}"),
    }
    // A job on its own, and each piece, keep their limit.
    let first = job_at(&connection, &batch, 1, false);
    let mut files = manifest(&connection, &first, "outputs_json")?;
    assert_eq!(files[0].size, artifact::MAX_FILE_BYTES);
    for name in ["x", "y"] {
        files.push(artifact::Entry {
            path: name.to_owned(),
            ..files[0].clone()
        });
    }
    connection.execute(
        "UPDATE jobs SET outputs_json = ?2 WHERE job_id = ?1",
        params![first, serde_json::to_string(&files)?],
    )?;
    let error = fetch(dir.path(), &batch, false).expect_err("a piece over the limit");
    assert!(error.contains("too large"), "{error}");
    let out = dir.path().join("job");
    let error = fetch_outputs(dir.path(), &first, Some(out.clone())).expect_err("a job");
    assert!(error.to_string().contains("too large"), "{error}");
    assert!(!out.exists());
    Ok(())
}

#[test]
fn results_that_do_not_fit_leave_nothing_half_copied() -> Result<()> {
    let (dir, connection) = setup()?;
    let batch = batch_done_by(dir.path(), &connection, &FOUR[..1], &[])?;
    let job = job_at(&connection, &batch, 1, false);
    let one = manifest(&connection, &job, "outputs_json")?.remove(0);
    // About 200 TB, as far as the list says.
    let many: Vec<_> = (0..100_000)
        .map(|number| artifact::Entry {
            path: format!("f{number}"),
            size: artifact::MAX_FILE_BYTES,
            ..one.clone()
        })
        .collect();
    let out = dir.path().join("out");
    let error = write_outputs(dir.path(), &many, &out).expect_err("it cannot fit");
    assert!(error.to_string().contains("not enough disk"), "{error}");
    assert!(!out.exists());
    Ok(())
}

/// The stored file with `part_<number>`.
fn stored_part(dir: &Path, connection: &Connection, batch: &str, number: i64) -> PathBuf {
    let job = job_at(connection, batch, number, false);
    let entries = manifest(connection, &job, "outputs_json").expect("manifest");
    artifact_store(dir)
        .path(&entries[0].sha256)
        .expect("stored")
}

const FOUR: [&str; 4] = ["node-a", "node-b", "node-a", "node-b"];

#[test]
fn a_whole_batch_is_fetched_also_with_reused_copied_and_empty_pieces() -> Result<()> {
    let (dir, connection) = setup()?;
    let batch = batch_done_by(dir.path(), &connection, &FOUR, &[2])?;
    // Piece 1's result came from the cache: it never ran.
    connection.execute(
        "UPDATE jobs SET result_key = 'k', started_ms = finished_ms WHERE batch_first = 1",
        [],
    )?;
    // Piece 2 is finished by its copy.
    connection.execute(
        "UPDATE jobs SET started_ms = started_ms - 60000 WHERE batch_first = 2",
        [],
    )?;
    copy_slow_pieces(&connection, &[])?;
    let copy = job_at(&connection, &batch, 2, true);
    connection.execute(
        "UPDATE jobs SET node_id = 'node-a', placement = 'chosen' WHERE job_id = ?1",
        [&copy],
    )?;
    run_on(&connection, "node-a", "node-a", 1_000)?;
    let two = [("part_2", "result 2")];
    complete_with(dir.path(), &connection, "node-a", &copy, &two)?;
    // Piece 4 only wrote text.
    connection.execute(
        "UPDATE jobs SET outputs_json = NULL WHERE batch_first = 4",
        [],
    )?;
    let sizes: (i64, i64) = connection.query_row(
        "SELECT MIN(batch_pieces), COUNT(batch_pieces) FROM jobs WHERE batch_id = ?1",
        [&batch],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    assert_eq!(sizes, (4, 5), "the copy says its batch's size too");
    assert_parts(&fetch(dir.path(), &batch, false).expect("whole"), 3);
    Ok(())
}

#[test]
fn a_batch_with_fewer_pieces_is_never_complete() -> Result<()> {
    for (gone, hole) in [(1, false), (2, true), (4, false)] {
        let (dir, connection) = setup()?;
        let batch = batch_done_by(dir.path(), &connection, &FOUR, &[])?;
        connection.execute("DELETE FROM jobs WHERE batch_first = ?1", [gone])?;
        let error = fetch(dir.path(), &batch, false).expect_err("a piece is gone");
        assert!(error.contains("only 3 of its 4 pieces"), "{error}");
        assert_eq!(
            error.contains("nothing between 1 and 3"),
            hole,
            "{gone}: {error}"
        );
        let out = fetch(dir.path(), &batch, true).expect("what there is");
        assert_eq!(fs::read_dir(out)?.count(), 3);
        // What it was is not known: nothing to repeat.
        assert!(crate::batch::retry_batch(dir.path(), &batch, false).is_err());
    }
    Ok(())
}

#[test]
fn a_missing_file_is_named_unless_the_pieces_other_run_has_it() -> Result<()> {
    let (dir, connection) = setup()?;
    let batch = batch_done_by(dir.path(), &connection, &FOUR, &[])?;
    fs::remove_file(stored_part(dir.path(), &connection, &batch, 3))?;
    let error = fetch(dir.path(), &batch, false).expect_err("a file is gone");
    assert!(error.contains("part_3 (piece 3-3)"), "{error}");
    // Its copy completed too, with a file that is there.
    connection.execute(
            "INSERT INTO jobs (job_id, node_id, job_type, args_json, timeout_secs, state,
                               created_ms, finished_ms, batch_id, batch_first, batch_last,
                               batch_pieces, copy_of, outputs_json)
             SELECT 'twin', 'node-b', job_type, args_json, 60, 'completed', created_ms + 1,
                    finished_ms + 1, batch_id, 3, 3, batch_pieces, 'x',
                    (SELECT replace(outputs_json, 'part_4', 'part_3') FROM jobs WHERE batch_first = 4)
             FROM jobs WHERE batch_first = 3",
            [],
        )?;
    let out = fetch(dir.path(), &batch, false).expect("the copy has it");
    assert_eq!(fs::read_to_string(out.join("part_3"))?, "result 4");
    Ok(())
}

#[test]
fn a_damaged_file_stops_the_copy_before_it_starts() -> Result<()> {
    let (dir, connection) = setup()?;
    let batch = batch_done_by(dir.path(), &connection, &FOUR, &[])?;
    let good = stored_part(dir.path(), &connection, &batch, 1);
    fs::copy(good, stored_part(dir.path(), &connection, &batch, 4))?;
    let error = fetch(dir.path(), &batch, false).expect_err("damaged");
    assert!(error.contains("part_4"), "{error}");
    assert_parts(&fetch(dir.path(), &batch, true).expect("the good ones"), 3);
    Ok(())
}

#[test]
fn a_batch_whose_files_expired_says_so() -> Result<()> {
    let (dir, connection) = setup()?;
    let batch = batch_done_by(dir.path(), &connection, &FOUR, &[])?;
    for number in 1..=4 {
        fs::remove_file(stored_part(dir.path(), &connection, &batch, number))?;
    }
    connection.execute(
        "UPDATE jobs SET finished_ms = ?1",
        [now_unix_ms()? - 8 * 86_400_000],
    )?;
    for partial in [false, true] {
        let error = fetch(dir.path(), &batch, partial).expect_err("expired");
        assert_eq!(error, results_deleted());
    }
    Ok(())
}

#[test]
fn a_render_piece_without_a_frame_is_not_complete() -> Result<()> {
    let (dir, connection) = setup()?;
    let scene = dir.path().join("s.blend");
    fs::write(&scene, "scene")?;
    let batch = crate::batch::submit_batch(
        dir.path(),
        SubmitOptions {
            job_type: fusion_build::blender::RENDER_TYPE.to_owned(),
            args: ["s.blend", "{first}", "{last}"].map(str::to_owned).to_vec(),
            files: vec![(scene, "s.blend".to_owned())],
            ..options(0)
        },
        (1, 4),
        Some(4),
    )?;
    run_on(&connection, "node-a", "node-a", 1_000)?;
    let job = job_at(&connection, &batch, 1, false);
    let frames = ["frame_000001.png", "frame_000003.png"].map(|name| (name, name));
    complete_with(dir.path(), &connection, "node-a", &job, &frames)?;
    let error = fetch(dir.path(), &batch, false).expect_err("two frames are missing");
    assert!(
        error.contains("frame_000002.png (piece 1-4)")
            && error.contains("frame_000004.png")
            && !error.contains("frame_000003.png"),
        "{error}"
    );
    // Repeated, now with all of them.
    assert_eq!(crate::batch::retry_batch(dir.path(), &batch, false)?, 1);
    run_on(&connection, "node-a", "node-a", 1_000)?;
    let names: Vec<String> = (1..=4).map(fusion_build::blender::frame_file).collect();
    let frames: Vec<(&str, &str)> = names.iter().map(|n| (n.as_str(), n.as_str())).collect();
    complete_with(dir.path(), &connection, "node-a", &job, &frames)?;
    let out = fetch(dir.path(), &batch, false).expect("every frame");
    assert_eq!(fs::read_dir(out)?.count(), 4);
    Ok(())
}

#[test]
fn a_render_whose_scene_changes_the_names_is_whole() -> Result<()> {
    let (dir, connection) = setup()?;
    let scene = dir.path().join("s.blend");
    fs::write(&scene, "scene")?;
    for names in [
        ["frame_000001_L.png", "frame_000001_R.png"],
        ["frame_000001", "other.txt"],
    ] {
        let batch = crate::batch::submit_batch(
            dir.path(),
            SubmitOptions {
                node: None,
                job_type: fusion_build::blender::RENDER_TYPE.to_owned(),
                args: ["s.blend", "{first}", "{last}"].map(str::to_owned).to_vec(),
                files: vec![(scene.clone(), "s.blend".to_owned())],
                ..options(0)
            },
            (1, 1),
            Some(1),
        )?;
        let job = job_at(&connection, &batch, 1, false);
        place(&connection, &job, "node-a")?;
        start_on(&connection, "node-a", false, "p")?;
        let files = names.map(|name| (name, name));
        complete_with(dir.path(), &connection, "node-a", &job, &files)?;
        let out = fetch(dir.path(), &batch, false).expect("whole");
        assert_eq!(fs::read_dir(out)?.count(), 2);
    }
    Ok(())
}

/// One-piece batch, placed on `node`.
fn piece_on(dir: &Path, connection: &Connection, node: &str) -> Result<(String, String)> {
    let batch = crate::batch::submit_batch(
        dir,
        SubmitOptions {
            node: None,
            args: vec!["{first}".to_owned()],
            ..options(0)
        },
        (1, 1),
        Some(1),
    )?;
    let job = job_at(connection, &batch, 1, false);
    place(connection, &job, node)?;
    Ok((batch, job))
}

fn place(connection: &Connection, job: &str, node: &str) -> Result<()> {
    connection.execute(
            "UPDATE jobs SET node_id = ?2, placement = 'chosen', not_before_ms = NULL WHERE job_id = ?1",
            params![job, node],
        )?;
    Ok(())
}

/// What `node` is given starts there, with `program`. Returns how much.
fn start_on(connection: &Connection, node: &str, cacheable: bool, program: &str) -> Result<usize> {
    let types = [fusion_proto::v1::JobTypeInfo {
        name: "echo".to_owned(),
        cacheable,
        program_sha256: if cacheable {
            program.repeat(64)
        } else {
            String::new()
        },
        environment: if cacheable {
            "a".repeat(64)
        } else {
            String::new()
        },
        ..Default::default()
    }];
    let mut commands = collect_commands(connection, node, node)?;
    use_results(connection, &mut commands, &types)?;
    for submit in dispatched(&commands) {
        let start = JobStart {
            job_id: submit.job_id.clone(),
            program_sha256: program.repeat(64),
            ..JobStart::default()
        };
        record_event(connection, node, node, event(Event::Start(start)))?;
    }
    Ok(commands.len())
}

#[test]
fn a_repeated_piece_does_not_keep_the_result_key_of_its_earlier_run() -> Result<()> {
    let (dir, connection) = setup()?;
    let (batch, piece) = piece_on(dir.path(), &connection, "node-a")?;
    assert_eq!(start_on(&connection, "node-a", true, "p")?, 1);
    complete_with(
        dir.path(),
        &connection,
        "node-a",
        &piece,
        &[("r", "from A")],
    )?;
    fs::remove_file(stored_part(dir.path(), &connection, &batch, 1))?;
    assert_eq!(crate::batch::retry_batch(dir.path(), &batch, false)?, 1);
    // Now on B: another program, not cacheable there.
    place(&connection, &piece, "node-b")?;
    assert_eq!(start_on(&connection, "node-b", false, "q")?, 1);
    // The same request on A runs there: it does not wait for B's.
    let (_, other) = piece_on(dir.path(), &connection, "node-a")?;
    assert_eq!(start_on(&connection, "node-a", true, "p")?, 1);
    complete_with(
        dir.path(),
        &connection,
        "node-b",
        &piece,
        &[("r", "from B")],
    )?;
    assert_eq!(state(&connection, &other), "running");
    Ok(())
}

#[test]
fn a_failed_piece_repeated_elsewhere_is_not_recorded_under_the_earlier_key() -> Result<()> {
    let (dir, connection) = setup()?;
    let (batch, piece) = piece_on(dir.path(), &connection, "node-a")?;
    start_on(&connection, "node-a", true, "p")?;
    connection.execute("UPDATE jobs SET state = 'failed', finished_ms = 1", [])?;
    assert_eq!(crate::batch::retry_batch(dir.path(), &batch, false)?, 1);
    place(&connection, &piece, "node-b")?;
    start_on(&connection, "node-b", false, "p")?;
    complete_with(
        dir.path(),
        &connection,
        "node-b",
        &piece,
        &[("r", "from B")],
    )?;
    assert_eq!(state(&connection, &piece), "completed");
    let recorded: i64 =
        connection.query_row("SELECT COUNT(*) FROM executions", [], |row| row.get(0))?;
    assert_eq!(recorded, 0);
    Ok(())
}

#[test]
fn a_repeated_piece_forgets_that_it_was_being_stopped() -> Result<()> {
    let (dir, connection) = setup()?;
    let (batch, piece) = piece_on(dir.path(), &connection, "node-a")?;
    start_on(&connection, "node-a", false, "p")?;
    connection.execute("UPDATE jobs SET cancel_requested = 1, preempted = 1", [])?;
    // It completed before the stop arrived.
    complete_with(dir.path(), &connection, "node-a", &piece, &[("r", "x")])?;
    fs::remove_file(stored_part(dir.path(), &connection, &batch, 1))?;
    crate::batch::retry_batch(dir.path(), &batch, false)?;
    place(&connection, &piece, "node-a")?;
    start_on(&connection, "node-a", false, "p")?;
    let failed = fusion_proto::v1::JobFailed {
        job_id: piece.clone(),
        kind: JobFailureKind::NonzeroExit.into(),
        exit_code: Some(1),
        ..fusion_proto::v1::JobFailed::default()
    };
    record_event(
        &connection,
        "node-a",
        "node-a",
        event(Event::Failed(failed)),
    )?;
    assert_eq!(state(&connection, &piece), "failed");
    Ok(())
}

#[test]
fn a_piece_both_runs_of_which_lost_a_file_is_repeated_once() -> Result<()> {
    let (dir, connection) = setup()?;
    let (batch, piece) = piece_on(dir.path(), &connection, "node-a")?;
    start_on(&connection, "node-a", false, "p")?;
    complete_with(dir.path(), &connection, "node-a", &piece, &[("r", "x")])?;
    connection.execute(
            "INSERT INTO jobs (job_id, node_id, job_type, args_json, timeout_secs, state, created_ms,
                               finished_ms, batch_id, batch_first, batch_last, batch_pieces, copy_of,
                               outputs_json, placement)
             SELECT 'twin', 'node-b', job_type, args_json, 60, 'completed', created_ms + 1,
                    finished_ms + 1, batch_id, 1, 1, 1, job_id, outputs_json, 'chosen' FROM jobs",
            [],
        )?;
    fs::remove_file(stored_part(dir.path(), &connection, &batch, 1))?;
    assert_eq!(crate::batch::retry_batch(dir.path(), &batch, false)?, 1);
    assert_eq!(crate::batch::retry_batch(dir.path(), &batch, false)?, 0);
    let error = fetch(dir.path(), &batch, false).expect_err("it is being repeated");
    assert!(error.contains("1-1 (queued)"), "{error}");
    Ok(())
}

#[test]
fn an_old_batch_with_files_left_can_be_fetched_in_part() -> Result<()> {
    let (dir, connection) = setup()?;
    let batch = batch_done_by(dir.path(), &connection, &FOUR, &[])?;
    connection.execute(
        "UPDATE jobs SET finished_ms = ?1",
        [now_unix_ms()? - 8 * 86_400_000],
    )?;
    let parts = (1..=4)
        .map(|first| stored_part(dir.path(), &connection, &batch, first))
        .collect::<Vec<_>>();
    fs::remove_file(&parts[2])?;
    let out = fetch(dir.path(), &batch, true).expect("the three there are");
    assert_eq!(fs::read_dir(&out)?.count(), 3);
    for part in [0, 1, 3] {
        fs::remove_file(&parts[part])?;
    }
    let error = fetch(dir.path(), &batch, true).expect_err("none left");
    assert!(error.contains("deleted"), "{error}");
    Ok(())
}

#[test]
fn batches_from_before_schema_8_get_a_size_only_if_nothing_was_lost() -> Result<()> {
    let (dir, connection) = setup()?;
    let day = 86_400_000;
    let now = now_unix_ms()?;
    let before = batch_done_by(dir.path(), &connection, &FOUR, &[])?;
    let after = batch_done_by(dir.path(), &connection, &FOUR, &[])?;
    for (batch, sent) in [(&before, now - 10 * day), (&after, now - 2 * day)] {
        connection.execute(
            "UPDATE jobs SET created_ms = ?2 WHERE batch_id = ?1",
            params![batch, sent],
        )?;
    }
    // One forgotten between the two; one revoked and still listed lost nothing.
    connection.execute(
        "INSERT INTO revoked_nodes (node_id, node_name, revoked_ms)
             VALUES ('gone', 'gone', ?1), ('node-b', 'worker-b', ?2)",
        [now - 5 * day, now],
    )?;
    let rows = |connection: &Connection| -> Result<i64> {
        Ok(connection.query_row("SELECT COUNT(*) FROM jobs", [], |row| row.get(0))?)
    };
    let had = rows(&connection)?;
    connection.execute("ALTER TABLE jobs DROP COLUMN batch_pieces", [])?;
    connection.pragma_update(None, "user_version", 7)?;
    drop(connection);
    crate::initialize_database(dir.path())?;
    let connection = open_database(dir.path())?;
    assert_eq!(rows(&connection)?, had);
    assert!(
        fs::read_dir(crate::backup::backups_dir(dir.path()))?
            .flatten()
            .any(|entry| entry
                .file_name()
                .to_string_lossy()
                .contains("before-schema-")),
        "no copy was made"
    );
    assert_parts(&fetch(dir.path(), &after, false).expect("whole"), 4);
    let error = fetch(dir.path(), &before, false).expect_err("it may have lost pieces");
    assert!(error.contains("Size unknown"), "{error}");
    assert_parts(&fetch(dir.path(), &before, true).expect("what there is"), 4);
    Ok(())
}

#[test]
fn batch_retry_repeats_only_what_is_missing() -> Result<()> {
    let (dir, connection) = setup()?;
    let owners = ["node-a"; 4];
    let batch = batch_done_by(dir.path(), &connection, &owners, &[2, 4])?;
    connection.execute(
        "UPDATE jobs SET state = 'cancelled', finished_ms = 1 WHERE batch_first = 2",
        [],
    )?;
    fs::remove_file(stored_part(dir.path(), &connection, &batch, 3))?;
    // Piece 4 still runs, piece 1 is fine.
    assert_eq!(crate::batch::retry_batch(dir.path(), &batch, false)?, 2);
    let states: Vec<String> = pieces_of(&connection, &batch)
        .into_iter()
        .map(|piece| piece.2)
        .collect();
    assert_eq!(states, ["completed", "queued", "queued", "running"]);
    // Else, if it leaves no files this time, the old list would stand.
    let third = job_at(&connection, &batch, 3, false);
    assert!(manifest(&connection, &third, "outputs_json")?.is_empty());
    assert_eq!(crate::batch::retry_batch(dir.path(), &batch, false)?, 0);
    connection.execute(
        "UPDATE jobs SET node_id = 'node-a', placement = 'chosen' WHERE state = 'queued'",
        [],
    )?;
    run_on(&connection, "node-a", "node-a", 1_000)?;
    for number in 2..=4 {
        let job = job_at(&connection, &batch, number, false);
        let (path, contents) = (format!("part_{number}"), format!("result {number}"));
        complete_with(
            dir.path(),
            &connection,
            "node-a",
            &job,
            &[(&path, &contents)],
        )?;
    }
    assert_parts(&fetch(dir.path(), &batch, false).expect("whole"), 4);
    // `job retry` still refuses one that completed.
    assert!(retry(dir.path(), &job_at(&connection, &batch, 1, false)).is_err());
    Ok(())
}

#[test]
fn batch_retry_refuses_what_could_not_run_and_changes_nothing() -> Result<()> {
    let states = |connection: &Connection, batch: &str| -> Vec<String> {
        pieces_of(connection, batch)
            .into_iter()
            .map(|piece| piece.2)
            .collect()
    };
    // Sent with --node to a Worker that is revoked now.
    let (dir, connection) = setup()?;
    let batch = batch_done_by(dir.path(), &connection, &FOUR, &[2, 3])?;
    connection.execute(
        "UPDATE jobs SET state = 'cancelled', placement = NULL WHERE state = 'running'",
        [],
    )?;
    crate::revoke_node(&connection, "node-b", "worker-b", now_unix_ms()?)?;
    let had = states(&connection, &batch);
    let error = crate::batch::retry_batch(dir.path(), &batch, false).expect_err("revoked");
    assert!(error.to_string().contains("worker-b"), "{error}");
    assert_eq!(states(&connection, &batch), had);
    // Its input file is gone.
    connection.execute("DELETE FROM revoked_nodes", [])?;
    connection.execute(
        "UPDATE jobs SET inputs_json = ?1 WHERE batch_first = 3",
        [
            serde_json::json!([{ "path": "in", "sha256": "a".repeat(64), "size": 1,
                                   "executable": false }])
            .to_string(),
        ],
    )?;
    let error = crate::batch::retry_batch(dir.path(), &batch, false).expect_err("no input");
    assert!(error.to_string().contains("input file in"), "{error}");
    assert_eq!(states(&connection, &batch), had);
    Ok(())
}

#[test]
fn batch_retry_check_repairs_a_damaged_file() -> Result<()> {
    let (dir, connection) = setup()?;
    let batch = batch_done_by(dir.path(), &connection, &["node-a"; 4], &[])?;
    let good = stored_part(dir.path(), &connection, &batch, 1);
    fs::copy(good, stored_part(dir.path(), &connection, &batch, 4))?;
    assert_eq!(crate::batch::retry_batch(dir.path(), &batch, false)?, 0);
    assert_eq!(crate::batch::retry_batch(dir.path(), &batch, true)?, 1);
    connection.execute(
        "UPDATE jobs SET node_id = 'node-a', placement = 'chosen' WHERE state = 'queued'",
        [],
    )?;
    run_on(&connection, "node-a", "node-a", 1_000)?;
    let job = job_at(&connection, &batch, 4, false);
    // The same contents: the damaged file must not win over it.
    let four = [("part_4", "result 4")];
    complete_with(dir.path(), &connection, "node-a", &job, &four)?;
    assert_parts(&fetch(dir.path(), &batch, false).expect("repaired"), 4);
    Ok(())
}

#[test]
fn a_damaged_result_of_the_cache_is_computed_again() -> Result<()> {
    let (dir, connection) = setup()?;
    for _ in 0..2 {
        run_cached(dir.path(), &connection, 'a', "x")?;
    }
    let (job, reused) = run_cached(dir.path(), &connection, 'a', "x")?;
    if !reused {
        // It is reused only once the type is qualified.
        connection.execute("UPDATE results SET state = 'confirmed'", [])?;
    }
    let id = manifest(&connection, &job, "outputs_json")?[0]
        .sha256
        .clone();
    let store = artifact_store(dir.path());
    fs::write(store.path(&id).expect("stored"), "damaged")?;
    assert!(store.remove_damaged(&id)?);
    assert!(!store.remove_damaged(&id)?, "nothing left to remove");
    let (again, reused) = run_cached(dir.path(), &connection, 'a', "x")?;
    assert!(!reused, "a result without its file must not be reused");
    assert_eq!(state(&connection, &again), "completed");
    store.check(&id)?;
    assert!(!store.remove_damaged(&id)?, "a good file stays");
    Ok(())
}

/// The last piece, sent to a Worker that died before it started, held the
/// batch for 150 s.
#[test]
fn a_piece_sent_to_a_worker_that_vanished_is_copied() -> Result<()> {
    let (dir, connection) = setup()?;
    let batch_id = crate::batch::submit_batch(
        dir.path(),
        SubmitOptions {
            node: None,
            args: vec!["{first}".to_owned()],
            ..options(0)
        },
        (1, 2),
        Some(1),
    )?;
    let both = ["node-a".to_owned(), "node-b".to_owned()];
    assign_waiting(&connection, &both, |_| Some(budget()))?;
    collect_commands(&connection, "node-b", "sb")?;
    run_on(&connection, "node-a", "sa", 2_000)?;
    let first = job_at(&connection, &batch_id, 1, false);
    record_event(&connection, "node-a", "sa", complete(&first))?;
    let sent = job_at(&connection, &batch_id, 2, false);
    assert_eq!(state(&connection, &sent), "dispatched");
    let copies = |connected: &[String], silent: i64| -> Result<usize> {
        connection.execute(
            "UPDATE nodes SET last_seen_ms = ?1 WHERE node_id = 'node-b'",
            [now_unix_ms()? - silent],
        )?;
        copy_slow_pieces(&connection, connected)?;
        Ok(pieces_of(&connection, &batch_id).len() - 2)
    };
    assert_eq!(copies(&both, 60_000)?, 0, "connected: receiving its files");
    assert_eq!(copies(&both[..1], 5_000)?, 0, "it may come back");
    assert_eq!(copies(&both[..1], 20_000)?, 1);
    assert_eq!(copies(&both[..1], 30_000)?, 1, "only one");
    Ok(())
}

/// A copy left its limits to Fusion as much as the piece it copies: too
/// little memory is not its fault either.
#[test]
fn the_copy_of_a_piece_with_auto_limits_has_them_too() -> Result<()> {
    let (dir, connection) = setup()?;
    let batch_id = crate::batch::submit_batch(
        dir.path(),
        SubmitOptions {
            node: None,
            auto_memory: true,
            auto_cpu: true,
            args: vec!["{first}".to_owned()],
            ..options(0)
        },
        (1, 2),
        Some(1),
    )?;
    let both = ["node-a".to_owned(), "node-b".to_owned()];
    let first = job_at(&connection, &batch_id, 1, false);
    let slow = job_at(&connection, &batch_id, 2, false);
    measured(&connection, &first, 4100, 100)?;
    assign_waiting(&connection, &both[1..], |_| Some(budget()))?;
    run_on(&connection, "node-b", "sb", 60_000)?;
    assert_eq!(state(&connection, &slow), "running");
    copy_slow_pieces(&connection, &both)?;
    let copy = job_at(&connection, &batch_id, 2, true);
    assign_waiting(&connection, &both, |_| Some(budget()))?;
    assert_eq!(node_of(&connection, &copy).0, "node-a");
    dispatched(&collect_commands(&connection, "node-a", "sa")?);
    let oom = event(Event::Failed(fusion_proto::v1::JobFailed {
        job_id: copy.clone(),
        kind: JobFailureKind::MemoryLimit.into(),
        ..Default::default()
    }));
    record_event(&connection, "node-a", "sa", oom)?;
    assert_eq!(state(&connection, &copy), "queued");
    Ok(())
}

/// The first piece of a new type runs alone, the others share the machine:
/// slower than that one is not stuck.
#[test]
fn pieces_that_share_a_worker_are_not_slow_next_to_one_that_had_it_whole() -> Result<()> {
    let (dir, connection) = setup()?;
    let batch_id = crate::batch::submit_batch(
        dir.path(),
        SubmitOptions {
            node: None,
            auto_cpu: true,
            args: vec!["{first}".to_owned()],
            ..options(0)
        },
        (1, 3),
        Some(1),
    )?;
    let both = ["node-a".to_owned(), "node-b".to_owned()];
    let piece = |first| job_at(&connection, &batch_id, first, false);
    let ran = |job: &str, cpu: Option<u32>, state: &str, ms: i64| -> Result<()> {
        connection.execute(
            "UPDATE jobs SET node_id = 'node-b', placement = 'x', state = ?2, cpu_millicores = ?3,
                    started_ms = ?4 - ?5, finished_ms = IIF(?2 = 'completed', ?4, NULL)
             WHERE job_id = ?1",
            params![job, state, cpu, now_unix_ms()?, ms],
        )?;
        Ok(())
    };
    let copies = || -> Result<usize> {
        copy_slow_pieces(&connection, &both)?;
        Ok(pieces_of(&connection, &batch_id).len() - 3)
    };
    ran(&piece(1), None, "completed", 1_000)?;
    ran(&piece(2), Some(1000), "running", 3_000)?;
    ran(&piece(3), Some(1000), "running", 3_000)?;
    assert_eq!(copies()?, 0, "only the one that ran alone to compare with");
    ran(&piece(2), Some(1000), "completed", 3_000)?;
    ran(&piece(3), Some(1000), "running", 5_500)?;
    assert_eq!(copies()?, 0, "as the one like it");
    ran(&piece(3), Some(1000), "running", 6_500)?;
    assert_eq!(copies()?, 1);
    Ok(())
}

#[test]
fn copies_never_preempt_skip_pinned_pieces_and_failures_do_not_look_fast() -> Result<()> {
    let (dir, connection) = setup()?;
    let both = ["node-a".to_owned(), "node-b".to_owned()];
    let all = |_: &str| Some(budget());
    let batch = |range, node: Option<&str>, priority| {
        crate::batch::submit_batch(
            dir.path(),
            SubmitOptions {
                node: node.map(str::to_owned),
                args: vec!["{first}".to_owned()],
                priority,
                // Small enough that freezing could make room for it.
                cpu_millicores: Some(1000),
                memory_max_bytes: Some(1 << 30),
                ..options(0)
            },
            range,
            Some(1),
        )
    };
    // A high-priority batch: node-b's piece is slow, node-a then takes
    // a low-priority job. The copy waits; it does not freeze that job.
    let urgent = batch((1, 2), None, 1)?;
    assign_waiting(&connection, &both, all)?;
    run_on(&connection, "node-a", "sa", 2_000)?;
    run_on(&connection, "node-b", "sb", 60_000)?;
    let first = job_at(&connection, &urgent, 1, false);
    record_event(&connection, "node-a", "sa", complete(&first))?;
    let low = submit_job(
        dir.path(),
        SubmitOptions {
            node: None,
            priority: -1,
            cpu_millicores: Some(4000),
            memory_max_bytes: Some(1 << 30),
            ..options(0)
        },
    )?;
    assign_waiting(&connection, &["node-a".to_owned()], all)?;
    run_on(&connection, "node-a", "sa", 0)?;
    copy_slow_pieces(&connection, &both)?;
    let copy = job_at(&connection, &urgent, 2, true);
    assign_waiting(&connection, &both, all)?;
    assert_eq!(node_of(&connection, &copy).0, "");
    let frozen: i64 = connection.query_row(
        "SELECT COALESCE(freeze_wanted, 0) FROM jobs WHERE job_id = ?1",
        [&low],
        |row| row.get(0),
    )?;
    assert_eq!(frozen, 0);
    // A batch sent with --node stays there: no copy elsewhere.
    let pinned = batch((1, 2), Some("worker-b"), 0)?;
    run_on(&connection, "node-b", "sb2", 60_000)?;
    connection.execute(
        "UPDATE jobs SET started_ms = started_ms + 58000 WHERE batch_id = ?1 AND batch_first = 1",
        [&pinned],
    )?;
    let pinned_first = job_at(&connection, &pinned, 1, false);
    record_event(&connection, "node-b", "sb2", complete(&pinned_first))?;
    copy_slow_pieces(&connection, &both)?;
    assert_eq!(pieces_of(&connection, &pinned).len(), 2);
    // A Worker whose piece failed after 1 s is not taken as fast.
    let failing = batch((1, 3), None, 0)?;
    let candidates = load_candidates(&connection, &both, all)?;
    connection.execute(
        "UPDATE jobs SET node_id = 'node-b', started_ms = ?2 - 1000, finished_ms = ?2,
                    state = 'failed', placement = 'x'
             WHERE batch_id = ?1 AND batch_first = 1",
        params![failing, now_unix_ms()?],
    )?;
    connection.execute(
        "UPDATE jobs SET node_id = 'node-a', started_ms = ?2 - 10000, finished_ms = ?2,
                    state = 'completed', placement = 'x'
             WHERE batch_id = ?1 AND batch_first = 2",
        params![failing, now_unix_ms()?],
    )?;
    let echo = crate::assign::Wanted {
        job_type: "echo".to_owned(),
        ..Default::default()
    };
    let (seconds, left, _) = batch_pace(&connection, &failing, &candidates, &echo)?;
    assert_eq!(left, 1);
    assert_eq!(seconds.len(), 1, "{seconds:?}");
    assert_eq!(seconds[0].0, "node-a");
    // node-a does a piece in 10 s; node-b, 4 times slower by its
    // benchmark, is guessed at 40 s before it runs any.
    for (node, speed) in [("node-a", 400), ("node-b", 100)] {
        connection.execute(
            "INSERT INTO jobs (job_id, node_id, job_type, args_json, timeout_secs, state,
                                   max_attempts, created_ms, finished_ms)
                 VALUES (?1, ?1, 'benchmark', '[]', 60, 'completed', 1, 0, 0)",
            [node],
        )?;
        connection.execute(
            "INSERT INTO job_logs (job_id, stream, data, received_ms) VALUES (?1, 'stdout', ?2, 0)",
            params![
                node,
                format!("FUSION_BENCHMARK {{\"single_mops\":{speed}}}\n").into_bytes()
            ],
        )?;
    }
    let (seconds, _, _) = batch_pace(&connection, &failing, &candidates, &echo)?;
    let b = seconds
        .iter()
        .find(|pace| pace.0 == "node-b")
        .expect("node-b");
    assert!((b.1 - 40.0).abs() < 0.5, "{seconds:?}");
    // Before any piece completes, the one that started last does not
    // look the fastest: node-a, 4 times faster, started earlier.
    let fresh = batch((1, 2), None, 0)?;
    for (first, node, ago) in [(1, "node-a", 3000), (2, "node-b", 100)] {
        connection.execute(
            "UPDATE jobs SET node_id = ?2, started_ms = ?3, state = 'running', placement = 'x'
                 WHERE batch_id = ?1 AND batch_first = ?4",
            params![fresh, node, now_unix_ms()? - ago, first],
        )?;
    }
    let (seconds, _, _) = batch_pace(&connection, &fresh, &candidates, &echo)?;
    let of = |node: &str| seconds.iter().find(|pace| pace.0 == node).expect("paced").1;
    assert!(of("node-a") * 3.9 < of("node-b"), "{seconds:?}");
    // A new batch with 500 MB of input: node-b gets it in 100 s, node-a
    // in 1 s. Until a piece completes, node-b waits; once one has, the
    // transfer is weighed with the rest (and node-a, sooner, never waits).
    connection.execute(
        "UPDATE nodes SET download_bps = CASE node_id WHEN 'node-a' THEN 5e8 ELSE 5e6 END",
        [],
    )?;
    let candidates = load_candidates(&connection, &both, all)?;
    let big = crate::assign::Wanted {
        input_bytes: 500_000_000,
        ..echo.clone()
    };
    let new = batch((1, 2), None, 0)?;
    let (_, _, fetching) = batch_pace(&connection, &new, &candidates, &big)?;
    assert_eq!(fetching.len(), 1, "{fetching:?}");
    assert_eq!(fetching[0].0, "node-b");
    let (_, _, fetching) = batch_pace(&connection, &failing, &candidates, &big)?;
    assert!(fetching.is_empty(), "{fetching:?}");
    // When every Worker must wait as long, none waits.
    connection.execute("UPDATE nodes SET download_bps = 5e6", [])?;
    let candidates = load_candidates(&connection, &both, all)?;
    let (_, _, fetching) = batch_pace(&connection, &new, &candidates, &big)?;
    assert!(fetching.is_empty(), "{fetching:?}");
    Ok(())
}

#[test]
fn a_worker_that_completed_a_job_with_a_file_has_it() -> Result<()> {
    let (_dir, connection) = setup()?;
    for (job, node, state) in [("j1", "node-a", "completed"), ("j2", "node-b", "failed")] {
        connection.execute(
            "INSERT INTO jobs (job_id, node_id, job_type, args_json, timeout_secs, state,
                                   max_attempts, created_ms, inputs_json)
                 VALUES (?1, ?2, 'xz', '[]', 60, ?3, 1, 0,
                         '[{\"path\":\"d\",\"sha256\":\"abc\",\"size\":5}]')",
            params![job, node, state],
        )?;
    }
    assert!(recent_files(&connection, "node-a")?.contains("abc"));
    assert_eq!(recent_files(&connection, "node-a")?.len(), 1);
    assert!(recent_files(&connection, "node-b")?.is_empty());
    Ok(())
}

#[test]
fn a_type_s_last_batches_tell_how_much_slower_a_worker_is() -> Result<()> {
    let (_dir, connection) = setup()?;
    // Pieces of two batches (different sizes); node-c ran in neither
    // with the others, and a copy says nothing.
    for (n, batch, node, ms, copy) in [
        (1, "b1", "node-a", 1000, None),
        (2, "b1", "node-a", 1200, None),
        (3, "b1", "node-b", 2200, None),
        (4, "b2", "node-a", 4000, None),
        (5, "b2", "node-b", 4800, None),
        (6, "b2", "node-b", 100, Some("x")),
        (7, "b3", "node-c", 900, None),
    ] {
        connection.execute(
                "INSERT INTO jobs (job_id, node_id, job_type, args_json, timeout_secs, state,
                                   max_attempts, created_ms, started_ms, finished_ms, batch_id, copy_of)
                 VALUES (?1, ?2, 'xz', '[]', 60, 'completed', 1, 0, 0, ?3, ?4, ?5)",
                params![format!("j{n}"), node, ms, batch, copy],
            )?;
    }
    let nodes = ["node-a", "node-b", "node-c"];
    let factors = type_factors(&connection, "xz", "now", &nodes)?;
    assert_eq!(factors.len(), 2, "{factors:?}");
    // 2200 / 1100 in b1 and 4800 / 4000 in b2: 1.6 against node-a (1.5
    // the other way round, whichever is the reference).
    let slower = factors["node-b"] / factors["node-a"];
    assert!((1.49..=1.61).contains(&slower), "{factors:?}");
    assert!(type_factors(&connection, "xz", "b1", &nodes)?.len() < 2);
    Ok(())
}

#[test]
fn a_group_starts_only_whole_and_starts_again_whole() -> Result<()> {
    let (dir, connection) = setup()?;
    connection.execute(
        "INSERT INTO nodes (node_id, node_name, protocol_version, last_seen_ms)
             VALUES ('node-c', 'worker-c', '2', 0)",
        [],
    )?;
    let run = crate::service::start(
        dir.path(),
        r#"{ "name": "g", "group": true, "restart": 1,
                 "roles": { "rank": { "type": "echo", "count": 3 } } }"#,
        &[],
        &[],
    )?;
    let members = || -> Result<Vec<(String, String, String, String)>> {
        Ok(connection
            .prepare(
                "SELECT job_id, node_id, state, COALESCE(placement, '') FROM jobs
                     WHERE run_id = ?1 ORDER BY member_name",
            )?
            .query_map([&run], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
            })?
            .collect::<rusqlite::Result<_>>()?)
    };
    let support = |_: &str| {
        Some(fusion_proto::v1::JobSupport {
            networks: true,
            ..budget()
        })
    };
    // Each member takes a whole Worker: 3 do not fit in 2, so none goes.
    let two = ["node-a".to_owned(), "node-b".to_owned()];
    place_groups(&connection, &two, support)?;
    assign_waiting(&connection, &two, support)?;
    for (_, node, _, why) in members()? {
        assert_eq!(node, "");
        assert!(
            why.contains("the group waits until all its 3 members fit at once"),
            "{why}"
        );
    }
    assert!(dispatched(&collect_commands(&connection, "node-a", "sa")?).is_empty());
    // With a third Worker all go at once, one on each.
    let three = [
        "node-a".to_owned(),
        "node-b".to_owned(),
        "node-c".to_owned(),
    ];
    place_groups(&connection, &three, support)?;
    let mut nodes = members()?.into_iter().map(|m| m.1).collect::<Vec<_>>();
    nodes.sort();
    assert_eq!(nodes, ["node-a", "node-b", "node-c"]);
    // One goes before its member is sent, and another has its own
    // already: that one is stopped, and all wait to go together again.
    run_on(&connection, "node-a", "sa", 0)?;
    assign_waiting(&connection, &two, support)?;
    crate::service::stop_after_critical(&connection)?;
    crate::service::release(&connection)?;
    for (job_id, node, state, _) in members()? {
        if state == "queued" {
            assert_eq!(node, "");
            continue;
        }
        assert_eq!(node, "node-a");
        assert!(system_log(&connection, &job_id).contains("another member of its group"));
        record_event(
            &connection,
            &node,
            "sa",
            fail(&job_id, JobFailureKind::Cancelled),
        )?;
    }
    place_groups(&connection, &two, support)?;
    assert!(members()?.iter().all(|m| m.1.is_empty()));
    place_groups(&connection, &three, support)?;
    assert!(members()?.iter().all(|m| !m.1.is_empty()));
    for (node, session) in [("node-a", "sa"), ("node-b", "sb"), ("node-c", "sc")] {
        run_on(&connection, node, session, 0)?;
    }
    // One fails: it waits to start again, and the others are stopped.
    let (broken, node, ..) = members()?.remove(1);
    let session = |node: &str| format!("s{}", &node[5..]);
    record_event(
        &connection,
        &node,
        &session(&node),
        fail(&broken, JobFailureKind::NonzeroExit),
    )?;
    assert!(system_log(&connection, &broken).contains("its whole group starts again"));
    crate::service::stop_after_critical(&connection)?;
    for (job_id, node, state, _) in members()? {
        if job_id == broken {
            assert_eq!(state, "queued");
            continue;
        }
        assert!(system_log(&connection, &job_id).contains("another member of its group"));
        record_event(
            &connection,
            &node,
            &session(&node),
            fail(&job_id, JobFailureKind::Cancelled),
        )?;
    }
    // All wait again, none sent until the pause ends; then all go. The
    // pause is 1 s, which a busy machine may take to get here.
    connection.execute(
        "UPDATE jobs SET not_before_ms = not_before_ms + 60000 WHERE run_id = ?1",
        [&run],
    )?;
    assert!(members()?.iter().all(|m| m.1.is_empty() && m.2 == "queued"));
    place_groups(&connection, &three, support)?;
    assert!(members()?.iter().all(|m| m.1.is_empty()));
    connection.execute(
        "UPDATE jobs SET not_before_ms = NULL WHERE run_id = ?1",
        [&run],
    )?;
    place_groups(&connection, &three, support)?;
    assert!(members()?.iter().all(|m| !m.1.is_empty()));
    for (node, session) in [("node-a", "sa"), ("node-b", "sb"), ("node-c", "sc")] {
        run_on(&connection, node, session, 0)?;
    }
    // No restart left: the next failure stops the whole service.
    let (broken, node, ..) = members()?.remove(0);
    record_event(
        &connection,
        &node,
        &session(&node),
        fail(&broken, JobFailureKind::NonzeroExit),
    )?;
    assert_eq!(state(&connection, &broken), "failed");
    crate::service::stop_after_critical(&connection)?;
    let left = connection.query_row(
        "SELECT COUNT(*) FROM jobs WHERE run_id = ?1 AND cancel_requested = 0
             AND state IN ('queued', 'dispatched', 'running')",
        [&run],
        |row| row.get::<_, i64>(0),
    )?;
    assert_eq!(left, 0);
    Ok(())
}

#[test]
fn a_group_that_finds_no_room_in_time_fails() -> Result<()> {
    let (dir, connection) = setup()?;
    let run = crate::service::start(
        dir.path(),
        r#"{ "name": "g", "group": true, "group_wait_secs": 0,
                 "roles": { "rank": { "type": "echo", "count": 3 } } }"#,
        &[],
        &[],
    )?;
    let support = |_: &str| {
        Some(fusion_proto::v1::JobSupport {
            networks: true,
            ..budget()
        })
    };
    place_groups(&connection, &["node-a".to_owned()], support)?;
    let failed: Vec<String> = connection
        .prepare("SELECT message FROM jobs WHERE run_id = ?1 AND state = 'failed'")?
        .query_map([&run], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    assert_eq!(failed.len(), 3);
    assert!(
        failed[0].starts_with("no room in time: the group waits"),
        "{}",
        failed[0]
    );
    Ok(())
}

#[test]
fn a_group_member_is_given_up_sooner_than_other_jobs() -> Result<()> {
    let (dir, connection) = setup()?;
    crate::service::start(
        dir.path(),
        r#"{ "name": "g", "group": true, "restart": 1,
                 "roles": { "rank": { "type": "echo", "nodes": ["worker-a"] } } }"#,
        &[],
        &[],
    )?;
    let support = |_: &str| {
        Some(fusion_proto::v1::JobSupport {
            networks: true,
            ..budget()
        })
    };
    place_groups(&connection, &["node-a".to_owned()], support)?;
    let plain = submit(dir.path(), 0)?;
    run_on(&connection, "node-a", "sa", 0)?;
    let member: String = connection.query_row(
        "SELECT job_id FROM jobs WHERE member_name = 'rank-0'",
        [],
        |row| row.get(0),
    )?;
    assert_eq!(state(&connection, &member), "running");
    interrupt_where(&connection, "sa", GROUP_MEMBERS)?;
    // The member is given up (its group starts again); the plain job
    // still waits for its Worker.
    assert_eq!(state(&connection, &member), "queued");
    assert!(system_log(&connection, &member).contains("its whole group starts again"));
    assert_ne!(state(&connection, &plain), "queued");
    assert_ne!(state(&connection, &plain), "interrupted");
    Ok(())
}

/// Block 3: L2 (files per job), L8 (time per Worker), L9 (the table
/// forgets the entry used longest ago) and nothing decoded inside the
/// transaction for a file that was not prepared.
#[test]
fn png_decoding_is_limited_per_job_worker_and_table() -> Result<()> {
    use crate::png_pixels::tests::Png;
    let (dir, _connection) = setup()?;
    let store = artifact_store(dir.path());
    let mut outputs = Vec::new();
    for i in 0..=PNG_JOB_FILES {
        let file = dir.path().join("frame.png");
        fs::write(&file, Png::rgba(2 + (i / 200) as u32, 2, i as u8).encode())?;
        outputs.push(store.add_file(&file)?.0);
    }
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let rules = crate::png_pixels::NAME;
    let pins = prepare_png_digests(dir.path(), ("node-l2", "l2"), rules, &outputs, &cancel);
    let pinned = |sha256: &String| {
        PNG_DIGESTS
            .lock()
            .unwrap()
            .pinned
            .contains_key(&format!("{rules}:{sha256}"))
    };
    assert!(pinned(&outputs[0]), "kept until its event is recorded");
    drop(pins);
    assert!(!pinned(&outputs[0]));
    let known = |sha256: &String| {
        PNG_DIGESTS
            .lock()
            .unwrap()
            .entries
            .contains_key(&format!("{rules}:{sha256}"))
    };
    assert!(outputs[..PNG_JOB_FILES].iter().all(known));
    assert!(
        !known(&outputs[PNG_JOB_FILES]),
        "file 257 of a job is not decoded"
    );

    // Inside the transaction, a file not prepared counts by its bytes.
    let entry = artifact::Entry {
        path: "frame.png".to_owned(),
        sha256: outputs[PNG_JOB_FILES].clone(),
        size: 1,
        executable: false,
    };
    let compared = compared_outputs(&[&entry], crate::png_pixels::NAME);
    assert_eq!(compared, vec![entry.clone()]);
    assert!(
        !known(&outputs[PNG_JOB_FILES]),
        "nothing decoded in the transaction"
    );

    // L8: a Worker that used its minute goes by bytes.
    assert!(node_may_decode("node-l8"));
    node_decoded("node-l8", "l8", PNG_NODE_TIME + Duration::from_secs(1));
    assert!(!node_may_decode("node-l8"));
    let _ = prepare_png_digests(
        dir.path(),
        ("node-l8", "l8"),
        rules,
        &outputs[PNG_JOB_FILES..],
        &cancel,
    );
    assert!(!known(&outputs[PNG_JOB_FILES]));
    // Another Worker is not affected.
    let _ = prepare_png_digests(
        dir.path(),
        ("node-l8b", "l8b"),
        rules,
        &outputs[PNG_JOB_FILES..],
        &cancel,
    );
    assert!(known(&outputs[PNG_JOB_FILES]));

    // L2 counts decodings: files decoded before do not use it up.
    let file = dir.path().join("frame.png");
    fs::write(&file, Png::rgba(9, 9, 1).encode())?;
    outputs.push(store.add_file(&file)?.0);
    let _ = prepare_png_digests(dir.path(), ("node-l2", "l2"), rules, &outputs, &cancel);
    assert!(known(outputs.last().unwrap()), "file 258, the only new one");

    // L9.
    let mut recent = Recent::default();
    for i in 0..Recent::SIZE {
        recent.insert(&format!("k{i}"), None);
    }
    assert!(recent.get("k0").is_some());
    recent.insert("new", None);
    assert_eq!(recent.entries.len(), Recent::SIZE);
    assert!(recent.get("k0").is_some(), "used lately: kept");
    assert!(recent.get("k1").is_none(), "used longest ago: forgotten");
    // A pinned entry is not forgotten, however old.
    PinnedDigests::pin(&mut recent, "k2", &mut Vec::new());
    recent.insert("newer", None);
    assert!(recent.get("k2").is_some(), "pinned: kept");
    assert!(recent.get("k3").is_none());
    Ok(())
}

/// «Choose» (Elegir): what is switched off there is not done, and what is
/// switched on is.
#[test]
fn what_is_switched_off_in_choose_is_not_done() -> Result<()> {
    let (dir, connection) = setup()?;
    let auto = || {
        submit_job(
            dir.path(),
            SubmitOptions {
                auto_memory: true,
                auto_cpu: true,
                ..options(0)
            },
        )
    };
    let bits = |job: &str| -> Option<i64> {
        connection
            .query_row(
                "SELECT auto_limits FROM jobs WHERE job_id = ?1",
                [job],
                |row| row.get(0),
            )
            .unwrap()
    };
    assert_eq!(bits(&auto()?), Some(3));
    choices::set(&connection, choices::LIMITS, false)?;
    assert_eq!(
        bits(&auto()?).unwrap_or(0),
        0,
        "a whole Worker, as before auto"
    );
    choices::set(&connection, choices::LIMITS, true)?;
    connection.execute("DELETE FROM jobs", [])?;

    // A qualified, confirmed result is served; switched off, it runs.
    let dir = dir.path();
    for _ in 0..2 {
        run_cached(dir, &connection, 'a', "x")?;
    }
    qualify(&connection, QUALIFIED - 1)?;
    assert!(run_cached(dir, &connection, 'a', "x")?.1);
    choices::set(&connection, choices::RESULTS, false)?;
    assert!(!run_cached(dir, &connection, 'a', "x")?.1);
    choices::set(&connection, choices::RESULTS, true)?;
    assert!(run_cached(dir, &connection, 'a', "x")?.1);

    // Which types may be computed ahead: those that ask, all that keep
    // results, or renders too.
    let support = fusion_proto::v1::JobSupport {
        types: ["asks", "keeps", fusion_build::blender::RENDER_TYPE, "runs"]
            .iter()
            .map(|name| fusion_proto::v1::JobTypeInfo {
                name: (*name).to_owned(),
                cacheable: *name != "runs",
                predict: *name == "asks",
                environment: "a".repeat(64),
                ..Default::default()
            })
            .collect(),
        ..budget()
    };
    let names = |chosen| -> Vec<String> {
        foreseen_types(&["node-a".to_owned()], &|_| Some(support.clone()), chosen)
            .into_keys()
            .collect()
    };
    assert_eq!(names((false, false)), ["asks"]);
    assert_eq!(names((false, true)), ["asks", "blender-render"]);
    assert_eq!(names((true, false)), ["asks", "blender-render", "keeps"]);
    Ok(())
}

/// `frames`: a render that goes on from the one before of the same scene
/// gets its next stretch computed ahead, piece by piece.
#[test]
fn a_render_that_goes_on_from_the_last_one_gets_its_next_frames_ahead() -> Result<()> {
    let (dir, connection) = setup()?;
    let render = fusion_build::blender::RENDER_TYPE;
    let support = fusion_proto::v1::JobSupport {
        types: vec![fusion_proto::v1::JobTypeInfo {
            name: render.to_owned(),
            cacheable: true,
            environment: "a".repeat(64),
            ..Default::default()
        }],
        ..budget()
    };
    let types = foreseen_types(
        &["node-a".to_owned()],
        &|_| Some(support.clone()),
        (false, true),
    );
    let rendered = |frames: (u64, u64)| -> Result<()> {
        // Each render created after the one before, as in real use.
        std::thread::sleep(Duration::from_millis(2));
        let batch = crate::batch::submit_batch(
            dir.path(),
            SubmitOptions {
                node: None,
                job_type: render.to_owned(),
                args: ["scene.blend", "{first}", "{last}"]
                    .map(str::to_owned)
                    .to_vec(),
                ..options(0)
            },
            frames,
            Some(2),
        )?;
        connection.execute(
            "UPDATE jobs SET state = 'completed', finished_ms = ?2 WHERE batch_id = ?1",
            params![batch, now_unix_ms()?],
        )?;
        foresee(&connection, &types, now_unix_ms()?)
    };
    let ahead = || -> Result<Vec<String>> {
        Ok(foreseen(&connection, "frames")?
            .into_iter()
            .map(|(_, args, _)| args)
            .collect())
    };
    rendered((1, 4))?;
    assert!(ahead()?.is_empty(), "one render says nothing of the next");
    choices::set(&connection, choices::FRAMES_AHEAD, false)?;
    rendered((5, 8))?;
    assert!(ahead()?.is_empty(), "not chosen");
    // One that does not go on from the one before: nothing.
    rendered((20, 23))?;
    choices::set(&connection, choices::FRAMES_AHEAD, true)?;
    foresee(&connection, &types, now_unix_ms()?)?;
    assert!(
        ahead()?.is_empty(),
        "1-4 and 5-8 are no longer the last render"
    );
    rendered((24, 27))?;
    assert_eq!(
        ahead()?,
        [
            r#"["scene.blend","28","29"]"#,
            r#"["scene.blend","30","31"]"#
        ]
    );
    // Asked again: nothing twice.
    foresee(&connection, &types, now_unix_ms()?)?;
    assert_eq!(ahead()?.len(), 2);
    Ok(())
}
