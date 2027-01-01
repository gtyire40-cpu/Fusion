//! Predictive Compute, phase 2: hints that nobody has to send. For the
//! types whose owner says `"predict": true` on a connected Worker, the
//! Master looks at what was asked before and computes ahead what usually
//! comes next, as speculative jobs: only in free room, given up when it is
//! needed, and with a brake of its own per rule. Three rules:
//!
//! - `step`: the last three requests advance by the same amount (3, 4, 5):
//!   the next two.
//! - `follow`: the last three files that went through this job then went
//!   through another one: the same for the file that just did.
//! - `again`: asked for often this week, and without a result that is still
//!   good (its program was updated): once more.
//! - `repeat`: a request that just got the first result of its recipe: once
//!   more, which confirms it, so asking again is served at once instead of
//!   running a second time.
//! - `frames`: a whole render that starts where the one before of the same
//!   scene ended (1-50, then 51-100): the next stretch, piece by piece as it
//!   was split. Only when chosen in «Choose» ([`choices::FRAMES_AHEAD`]).
//!
//! A wrong guess only costs idle CPU time, never a wrong result: a hint is
//! only used by a request with exactly its key.

use std::collections::BTreeMap;

use fusion_proto::v1::JobTypeInfo;

use super::*;

/// `foresee` of a request: to look at when it comes, and when it ends.
pub(super) const CAME: i64 = 1;
const ENDED: i64 = 2;

/// Requests that must agree before anything is computed ahead.
const EVIDENCE: usize = 3;
/// Next steps computed ahead of a request.
const AHEAD: i64 = 2;
/// Unfinished hints of one type and rule at a time.
const PENDING: i64 = 4;
/// `again`: popular results computed again per type. More than [`PENDING`]:
/// each was asked for at least [`EVIDENCE`] times, so it is no guess.
const AGAIN: i64 = 8;
/// Requests looked at each time: many that come or end at once do not hold
/// back the queue.
const LOOKED: i64 = 100;
const MINUTE: i64 = 60_000;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;

/// The requests themselves: no batch pieces, copies, hints or services.
const REQUESTS: &str = "hint_until_ms IS NULL AND batch_id IS NULL AND copy_of IS NULL
                        AND run_id IS NULL";

/// The connected Workers' types that may be computed ahead.
pub(super) type Foreseen = BTreeMap<String, Vec<JobTypeInfo>>;

/// `all`: every type whose results can be kept, as chosen in «Choose»
/// ([`choices::AHEAD`]); `frames`: renders too ([`choices::FRAMES_AHEAD`]).
pub(super) fn foreseen_types(
    connected: &[String],
    support: &impl Fn(&str) -> Option<fusion_proto::v1::JobSupport>,
    (all, frames): (bool, bool),
) -> Foreseen {
    let render = fusion_build::blender::RENDER_TYPE;
    let wanted = |info: &JobTypeInfo| info.predict || all || (frames && info.name == render);
    let mut types = Foreseen::new();
    for info in connected
        .iter()
        .filter_map(|node| support(node))
        .flat_map(|support| support.types)
        .filter(|info| wanted(info) && !info.not_idempotent && reusable(info))
    {
        types.entry(info.name.clone()).or_default().push(info);
    }
    types
}

struct Asked {
    job_id: String,
    job_type: String,
    args: Vec<String>,
    inputs: Vec<artifact::Entry>,
    outputs: Vec<artifact::Entry>,
    created_ms: i64,
}

/// The last requests up to `job_id`, newest (itself) first.
fn asked_until(
    connection: &Connection,
    job_id: &str,
    same_type: bool,
    limit: i64,
) -> Result<Vec<Asked>> {
    let entries = |json: Option<String>| {
        json.and_then(|json| serde_json::from_str(&json).ok())
            .unwrap_or_default()
    };
    let kind = if same_type {
        "AND jobs.job_type = this.job_type"
    } else {
        "AND jobs.created_ms > this.created_ms - 7 * 86400000"
    };
    Ok(connection
        .prepare_cached(&format!(
            "SELECT jobs.job_id, jobs.job_type, jobs.args_json, jobs.inputs_json,
                    jobs.outputs_json, jobs.created_ms
             FROM (SELECT rowid AS row, job_type, created_ms FROM jobs WHERE job_id = ?1) AS this
             JOIN jobs ON jobs.created_ms <= this.created_ms {kind}
             WHERE (jobs.created_ms < this.created_ms OR jobs.rowid <= this.row) AND {REQUESTS}
             ORDER BY jobs.created_ms DESC, jobs.rowid DESC LIMIT ?2"
        ))?
        .query_map(params![job_id, limit], |row| {
            Ok(Asked {
                job_id: row.get(0)?,
                job_type: row.get(1)?,
                args: serde_json::from_str(&row.get::<_, String>(2)?).unwrap_or_default(),
                inputs: entries(row.get(3)?),
                outputs: entries(row.get(4)?),
                created_ms: row.get(5)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?)
}

/// Looks at the requests that came or ended since the last time.
pub(super) fn foresee(connection: &Connection, types: &Foreseen, now: i64) -> Result<()> {
    if types.is_empty() {
        connection.execute(
            "UPDATE jobs SET foresee = NULL WHERE foresee IS NOT NULL",
            [],
        )?;
        return Ok(());
    }
    let pending = |which: &str| -> Result<Vec<(String, String)>> {
        Ok(connection
            .prepare_cached(&format!(
                "SELECT job_id, job_type FROM jobs WHERE foresee IS NOT NULL AND {which}
                 LIMIT {LOOKED}"
            ))?
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?)
    };
    for (job_id, job_type) in pending(&format!("foresee = {CAME}"))? {
        connection.execute(
            "UPDATE jobs SET foresee = ?2 WHERE job_id = ?1",
            params![job_id, ENDED],
        )?;
        if types.contains_key(&job_type) {
            step(connection, &job_id, now)?;
        }
    }
    // Nothing is expected after one that did not end well.
    connection
        .prepare_cached(&format!(
            "UPDATE jobs SET foresee = NULL WHERE foresee IS NOT NULL AND foresee = {ENDED}
               AND state NOT IN ('queued', 'dispatched', 'running', 'completed')"
        ))?
        .execute([])?;
    for (job_id, job_type) in pending(&format!("foresee = {ENDED} AND state = 'completed'"))? {
        connection.execute(
            "UPDATE jobs SET foresee = NULL WHERE job_id = ?1",
            [&job_id],
        )?;
        follow(connection, &job_id, types, now)?;
        if types.contains_key(&job_type) {
            repeat(connection, &job_id, now)?;
        }
    }
    if types.contains_key(fusion_build::blender::RENDER_TYPE)
        && choices::on(connection, choices::FRAMES_AHEAD)?
    {
        frames(connection, now)?;
    }
    Ok(())
}

/// `frames`: renders that ended whole within this long are looked at.
const FRAMES_WITHIN: i64 = HOUR;

/// A render (a batch of [`RENDER_TYPE`](fusion_build::blender::RENDER_TYPE))
/// that ended whole and began right after another of the same scene: each
/// of its pieces once more, as far on as the render was long. Looked at on
/// every round while it is recent: [`PENDING`] at a time, and what is already
/// there is not asked again.
fn frames(connection: &Connection, now: i64) -> Result<()> {
    let render = fusion_build::blender::RENDER_TYPE;
    let ended: Vec<(String, i64, i64, Option<String>, i64)> = connection
        .prepare_cached(
            "SELECT batch_id, MIN(batch_first), MAX(batch_last), MAX(inputs_json), MAX(created_ms)
             FROM jobs
             WHERE job_type = ?1 AND batch_id IN (
                 SELECT batch_id FROM jobs WHERE job_type = ?1 AND batch_id IS NOT NULL
                   AND finished_ms > ?2)
             GROUP BY batch_id
             HAVING COUNT(DISTINCT CASE WHEN state = 'completed' THEN batch_first END)
                    = MAX(batch_pieces)",
        )?
        .query_map(params![render, now - FRAMES_WITHIN], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
            ))
        })?
        .collect::<rusqlite::Result<_>>()?;
    let why = t!(
        "computed ahead: the next frames of a render that goes on from the one before",
        "calculado por adelantado: los fotogramas siguientes de un render que sigue al anterior"
    );
    for (batch, first, last, inputs_json, created_ms) in ended {
        let follows: bool = connection
            .prepare_cached(
                "SELECT EXISTS (SELECT 1 FROM jobs WHERE job_type = ?1 AND batch_id IS NOT NULL
                                  AND batch_id != ?2 AND inputs_json IS ?3
                                  AND created_ms > ?4 AND created_ms < ?5
                                GROUP BY batch_id HAVING MAX(batch_last) = ?6 - 1)",
            )?
            .query_row(
                params![render, batch, inputs_json, now - DAY, created_ms, first],
                |row| row.get(0),
            )?;
        // Only the last render of the scene: an older chain was left behind.
        let newer: bool = connection
            .prepare_cached(
                "SELECT EXISTS (SELECT 1 FROM jobs WHERE job_type = ?1 AND batch_id IS NOT NULL
                                  AND batch_id != ?2 AND inputs_json IS ?3 AND created_ms > ?4)",
            )?
            .query_row(params![render, batch, inputs_json, created_ms], |row| {
                row.get(0)
            })?;
        let span = last - first + 1;
        if !follows || newer || last + span > fusion_build::blender::MAX_FRAME as i64 {
            continue;
        }
        let pieces: Vec<(String, String, i64, i64)> = connection
            .prepare_cached(
                "SELECT job_id, args_json, batch_first, batch_last FROM jobs
                 WHERE batch_id = ?1 AND state = 'completed' ORDER BY batch_first",
            )?
            .query_map([&batch], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
            })?
            .collect::<rusqlite::Result<_>>()?;
        let inputs: Vec<artifact::Entry> = inputs_json
            .as_deref()
            .and_then(|json| serde_json::from_str(json).ok())
            .unwrap_or_default();
        for (job_id, args_json, piece_first, piece_last) in pieces {
            let args: Vec<String> = serde_json::from_str(&args_json).unwrap_or_default();
            // `fusion render`'s: the scene, its first frame and its last.
            let [scene, from, to] = args.as_slice() else {
                continue;
            };
            if *from != piece_first.to_string() || *to != piece_last.to_string() {
                continue;
            }
            let model = Asked {
                job_id,
                job_type: render.to_owned(),
                args: args.clone(),
                inputs: inputs.clone(),
                outputs: Vec::new(),
                created_ms,
            };
            let next = [
                scene.clone(),
                (piece_first + span).to_string(),
                (piece_last + span).to_string(),
            ];
            hint(
                connection,
                &model,
                &next,
                &inputs,
                ("frames", &why),
                HOUR,
                now,
            )?;
        }
    }
    Ok(())
}

/// Text and numbers of an argument, in turn: `a07.png` is `a`, 7 (two
/// digits wide), `.png`.
#[derive(Clone, PartialEq)]
enum Part {
    Text(String),
    Number(i64, usize),
}

fn parts(text: &str) -> Vec<Part> {
    let mut parts = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        let digits = rest.starts_with(|c: char| c.is_ascii_digit());
        let end = rest
            .find(|c: char| c.is_ascii_digit() != digits)
            .unwrap_or(rest.len());
        let (part, after) = rest.split_at(end);
        parts.push(match part.parse() {
            // Its width only matters with zeros in front.
            Ok(number) if digits => {
                Part::Number(number, if part.starts_with('0') { part.len() } else { 0 })
            }
            _ => Part::Text(part.to_owned()),
        });
        rest = after;
    }
    parts
}

/// The arguments `ahead` steps after `last`, if the three (newest first)
/// differ only in numbers that advance by the same amount each time.
fn advanced(last: [&[String]; EVIDENCE], ahead: i64) -> Option<Vec<String>> {
    let [new, middle, old] = last;
    if new.len() != middle.len() || new.len() != old.len() || new == middle {
        return None;
    }
    let mut args = Vec::new();
    for ((new, middle), old) in new.iter().zip(middle).zip(old) {
        let (new, middle, old) = (parts(new), parts(middle), parts(old));
        if new.len() != middle.len() || new.len() != old.len() {
            return None;
        }
        let mut arg = String::new();
        for ((new, middle), old) in new.iter().zip(&middle).zip(&old) {
            match (new, middle, old) {
                (Part::Text(a), Part::Text(b), Part::Text(c)) if a == b && b == c => {
                    arg.push_str(a);
                }
                (Part::Number(a, width), Part::Number(b, _), Part::Number(c, _))
                    if a.checked_sub(*b) == b.checked_sub(*c) =>
                {
                    let next = a.checked_add(a.checked_sub(*b)?.checked_mul(ahead)?)?;
                    let text = format!("{next:0width$}");
                    // 0.9 is not followed by 0.10.
                    let carried =
                        arg.ends_with('.') && text.len() > a.to_string().len().max(*width);
                    if next < 0 || carried {
                        return None;
                    }
                    arg.push_str(&text);
                }
                _ => return None,
            }
        }
        args.push(arg);
    }
    Some(args)
}

fn step(connection: &Connection, job_id: &str, now: i64) -> Result<()> {
    let recent = asked_until(connection, job_id, true, 60)?;
    let Some(this) = recent.first() else {
        return Ok(());
    };
    // Requests of another kind may come in between: only those with the
    // same text around their numbers, and the same files.
    let kind = |asked: &Asked| -> Vec<Vec<Option<String>>> {
        let texts = |arg: &String| {
            parts(arg)
                .into_iter()
                .map(|part| match part {
                    Part::Text(text) => Some(text),
                    Part::Number(..) => None,
                })
                .collect()
        };
        asked.args.iter().map(texts).collect()
    };
    let mine = kind(this);
    let last: Vec<&Asked> = recent
        .iter()
        .filter(|asked| asked.inputs == this.inputs && kind(asked) == mine)
        .take(EVIDENCE)
        .collect();
    let [new, middle, old] = last[..] else {
        return Ok(());
    };
    let pace = (new.created_ms - old.created_ms) / 2;
    for ahead in 1..=AHEAD {
        let Some(args) = advanced([&new.args, &middle.args, &old.args], ahead) else {
            break;
        };
        let why = t!(
            "computed ahead: the last {EVIDENCE} requests of this type advance by the same amount",
            "calculado por adelantado: las últimas {EVIDENCE} peticiones de este tipo avanzan lo mismo cada vez"
        );
        let useful = (2 * pace * (ahead + 1)).clamp(MINUTE, HOUR);
        hint(
            connection,
            new,
            &args,
            &new.inputs,
            ("step", &why),
            useful,
            now,
        )?;
    }
    Ok(())
}

/// Requests of its type `repeat` looks back at: a bounded cost per request,
/// however many come in a day.
const LOOKED_BACK: i64 = 200;
/// How long a `repeat` hint waits for the request to come again, to score it.
const REPEATED_WITHIN: i64 = 15 * MINUTE;

/// `repeat`: only the first run of a recipe; a confirmed one is served.
/// Only for a type whose requests do come again: [`EVIDENCE`] recipes asked
/// for more than once among its last [`LOOKED_BACK`] today. One that always
/// gets new files never does.
fn repeat(connection: &Connection, job_id: &str, now: i64) -> Result<()> {
    let first: bool = connection
        .prepare_cached(&format!(
            "SELECT EXISTS (SELECT 1 FROM jobs JOIN results ON results.key = jobs.result_key
                            WHERE jobs.job_id = ?1 AND results.state = 'unconfirmed')
                AND (SELECT COUNT(*) FROM (
                         SELECT 1 FROM (
                             SELECT args_json, inputs_json FROM jobs
                             WHERE job_type = (SELECT job_type FROM jobs WHERE job_id = ?1)
                               AND created_ms > ?2 AND {REQUESTS}
                             ORDER BY created_ms DESC LIMIT {LOOKED_BACK})
                         GROUP BY args_json, inputs_json HAVING COUNT(*) > 1
                         LIMIT {EVIDENCE})) = {EVIDENCE}"
        ))?
        .query_row(params![job_id, now - DAY], |row| row.get(0))?;
    let Some(this) = asked_until(connection, job_id, true, 1)?
        .into_iter()
        .next()
        .filter(|_| first)
    else {
        return Ok(());
    };
    let why = t!(
        "computed ahead: the first result of this request, confirmed so that asking again is served at once",
        "calculado por adelantado: el primer resultado de esta petición, confirmado para que al pedirla otra vez salga al momento"
    );
    hint(
        connection,
        &this,
        &this.args,
        &this.inputs,
        ("repeat", &why),
        REPEATED_WITHIN,
        now,
    )
}

/// Stands for the name of the file a job is about.
const NAME: &str = "\u{1}";

/// The name of its first input file, without folder or extension.
fn stem(asked: &Asked) -> Option<&str> {
    Path::new(&asked.inputs.first()?.path)
        .file_stem()?
        .to_str()
        .filter(|stem| !stem.is_empty())
}

/// Where a job's input comes from, seen from the job before it.
#[derive(Clone, Debug, PartialEq)]
enum Origin {
    Input(usize),
    Output(usize),
    /// The same file every time.
    Fixed(artifact::Entry),
}

/// What came after a job, with the name of that job's file left open.
#[derive(Clone, Debug, PartialEq)]
struct Next {
    job_type: String,
    args: Vec<String>,
    inputs: Vec<(Origin, String)>,
}

fn next(before: &Asked, after: &Asked) -> Option<Next> {
    let name = stem(before)?;
    let open = |text: &String| text.replace(name, NAME);
    let same = |files: &[artifact::Entry], sha256: &str| {
        files.iter().position(|file| file.sha256 == sha256)
    };
    let inputs: Vec<(Origin, String)> = after
        .inputs
        .iter()
        .map(|file| {
            let from = same(&before.inputs, &file.sha256)
                .map(Origin::Input)
                .or_else(|| same(&before.outputs, &file.sha256).map(Origin::Output))
                .unwrap_or_else(|| {
                    Origin::Fixed(artifact::Entry {
                        path: String::new(),
                        ..file.clone()
                    })
                });
            (from, open(&file.path))
        })
        .collect();
    let about_it = inputs
        .iter()
        .any(|(from, _)| matches!(from, Origin::Input(0) | Origin::Output(_)));
    let itself = after.job_type == before.job_type
        && after.args == before.args
        && after.inputs == before.inputs;
    (about_it && !itself).then(|| Next {
        job_type: after.job_type.clone(),
        args: after.args.iter().map(open).collect(),
        inputs,
    })
}

fn follow(connection: &Connection, job_id: &str, types: &Foreseen, now: i64) -> Result<()> {
    let recent = asked_until(connection, job_id, false, 400)?;
    let Some(this) = recent.first() else {
        return Ok(());
    };
    let Some(name) = stem(this) else {
        return Ok(());
    };
    let kind = |asked: &Asked| -> Option<Vec<String>> {
        let name = stem(asked)?;
        Some(
            asked
                .args
                .iter()
                .map(|arg| arg.replace(name, NAME))
                .collect(),
        )
    };
    let mine = kind(this);
    let mut files = vec![&this.inputs[0].sha256];
    let mut found: Vec<(Next, &Asked, i64)> = Vec::new();
    for (at, before) in recent.iter().enumerate().skip(1) {
        if before.job_type != this.job_type
            || kind(before) != mine
            || files.contains(&&before.inputs[0].sha256)
        {
            continue;
        }
        let after: Vec<(Next, &Asked, i64)> = recent[..at]
            .iter()
            .map(|after| (after, after.created_ms - before.created_ms))
            .filter(|(after, delay)| *delay < HOUR && types.contains_key(&after.job_type))
            .filter_map(|(after, delay)| Some((next(before, after)?, after, delay)))
            .collect();
        if files.len() == 1 {
            found = after;
        } else {
            // Only what came after every one of them.
            found.retain_mut(|(next, _, longest)| {
                let same = after.iter().find(|(other, ..)| other == next);
                *longest = same.map_or(*longest, |(.., delay)| *delay.max(longest));
                same.is_some()
            });
        }
        files.push(&before.inputs[0].sha256);
        if files.len() > EVIDENCE || found.is_empty() {
            break;
        }
    }
    if files.len() <= EVIDENCE {
        return Ok(());
    }
    for (next, model, delay) in found {
        let inputs: Option<Vec<artifact::Entry>> = next
            .inputs
            .iter()
            .map(|(from, path)| {
                let file = match from {
                    Origin::Input(at) => this.inputs.get(*at)?,
                    Origin::Output(at) => this.outputs.get(*at)?,
                    Origin::Fixed(file) => file,
                };
                Some(artifact::Entry {
                    path: path.replace(NAME, name),
                    ..file.clone()
                })
            })
            .collect();
        let Some(inputs) = inputs else {
            continue;
        };
        let args: Vec<String> = next
            .args
            .iter()
            .map(|arg| arg.replace(NAME, name))
            .collect();
        let why = t!(
            "computed ahead: it came after job type {} for each of the last {EVIDENCE} files",
            "calculado por adelantado: vino después del tipo de trabajo {} con cada uno de los últimos {EVIDENCE} archivos",
            this.job_type
        );
        let useful = (3 * delay).clamp(5 * MINUTE, 2 * HOUR);
        hint(
            connection,
            model,
            &args,
            &inputs,
            ("follow", &why),
            useful,
            now,
        )?;
    }
    Ok(())
}

/// What was asked for often this week and has no result that is still good.
pub(super) fn again(connection: &Connection, types: &Foreseen, now: i64) -> Result<()> {
    for (job_type, infos) in types {
        let often = connection
            .prepare_cached(&format!(
                "SELECT job_id, args_json, inputs_json, cpu_millicores,
                        COALESCE(auto_limits, 0) & {AUTO_CPU} AS auto, COUNT(*), MAX(created_ms)
                 FROM jobs WHERE job_type = ?1 AND created_ms > ?2 AND state = 'completed'
                   AND {REQUESTS}
                 GROUP BY args_json, inputs_json, auto, IIF(auto, NULL, cpu_millicores)
                 HAVING COUNT(*) >= {EVIDENCE} ORDER BY COUNT(*) DESC LIMIT {AGAIN}"
            ))?
            .query_map(params![job_type, now - 7 * DAY], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, Option<u32>>(3)?,
                    row.get::<_, bool>(4)?,
                    row.get::<_, i64>(5)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (job_id, args, inputs, cpu, auto, times) in often {
            let args: Vec<String> = serde_json::from_str(&args)?;
            let inputs: Vec<artifact::Entry> = inputs
                .as_deref()
                .map_or_else(|| Ok(Vec::new()), serde_json::from_str)?;
            let sent: Vec<ArtifactEntry> = inputs.iter().cloned().map(to_proto).collect();
            // As its next request will look for it (see assign_waiting).
            let cpus = if auto {
                vec![fit(connection, job_type, None, now)?.cpu_millicores, None]
            } else {
                vec![cpu]
            };
            let (mut good, mut keys) = (false, Vec::new());
            for (info, cpu) in infos
                .iter()
                .flat_map(|info| cpus.iter().map(move |cpu| (info, *cpu)))
            {
                let key = result_key(job_type, &args, &sent, cpu, info);
                good |= connection
                    .prepare_cached(
                        "SELECT EXISTS (SELECT 1 FROM results WHERE key = ?1 AND state = 'confirmed')",
                    )?
                    .query_row([&key], |row| row.get::<_, bool>(0))?;
                keys.push(key);
            }
            // Tried a while ago for this same version: one that fails or
            // loses its room is not sent every minute. One made for an older
            // version does not count: it changed again since.
            let tried: bool = connection
                .prepare_cached(
                    "SELECT EXISTS (SELECT 1 FROM jobs WHERE job_type = ?1 AND created_ms > ?2
                                    AND hint_rule = 'again' AND args_json = ?3
                                    AND (result_key IS NULL
                                         OR result_key IN (SELECT value FROM json_each(?4))))",
                )?
                .query_row(
                    params![
                        job_type,
                        now - HOUR,
                        serde_json::to_string(&args)?,
                        serde_json::to_string(&keys)?
                    ],
                    |row| row.get(0),
                )?;
            if good || tried {
                continue;
            }
            let why = t!(
                "computed ahead: asked for {times} times this week, and its result is no longer good (its program or files changed)",
                "calculado por adelantado: se pidió {times} veces esta semana y su resultado ya no vale (cambió su programa o sus archivos)"
            );
            let model = Asked {
                job_id,
                job_type: job_type.clone(),
                args: Vec::new(),
                inputs: Vec::new(),
                outputs: Vec::new(),
                created_ms: 0,
            };
            hint(
                connection,
                &model,
                &args,
                &inputs,
                ("again", &why),
                DAY,
                now,
            )?;
        }
    }
    Ok(())
}

/// Queues a hint like the request `model`, with other arguments and files,
/// unless it was already asked for or its files are gone.
fn hint(
    connection: &Connection,
    model: &Asked,
    args: &[String],
    inputs: &[artifact::Entry],
    (rule, why): (&str, &str),
    useful_ms: i64,
    now: i64,
) -> Result<()> {
    let store = connection
        .path()
        .and_then(|path| Path::new(path).parent())
        .map(artifact_store);
    let there = |file: &artifact::Entry| {
        store
            .as_ref()
            .is_some_and(|store| store.path(&file.sha256).is_some())
    };
    if !inputs.iter().all(there) {
        return Ok(());
    }
    let args = serde_json::to_string(args)?;
    let inputs = (!inputs.is_empty())
        .then(|| serde_json::to_string(inputs))
        .transpose()?;
    let (known, pending): (bool, i64) = connection
        .prepare_cached(
            "SELECT EXISTS (SELECT 1 FROM jobs WHERE job_type = ?1 AND created_ms > ?2
                            AND args_json = ?3 AND inputs_json IS ?4
                            AND state IN ('queued', 'dispatched', 'running', 'completed')),
                    (SELECT COUNT(*) FROM jobs WHERE job_type = ?1 AND hint_rule = ?5
                     AND created_ms > ?2 AND state IN ('queued', 'dispatched', 'running'))",
        )?
        .query_row(
            params![model.job_type, now - DAY, args, inputs, rule],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
    // What was asked for today has its result already; `again` and
    // `repeat` looked themselves.
    let most = if rule == "again" { AGAIN } else { PENDING };
    if (known && !matches!(rule, "again" | "repeat")) || pending >= most {
        return Ok(());
    }
    let job_id = uuid::Uuid::new_v4().to_string();
    connection.execute(
        &format!(
            "INSERT INTO jobs (job_id, node_id, job_type, args_json, timeout_secs, state,
                               max_attempts, created_ms, memory_max_bytes, cpu_millicores,
                               pids_max, req_min_cpus, req_min_memory_bytes, req_architectures,
                               timeout_default, placement, priority, retry_on, inputs_json,
                               req_type_version, useful_until_ms, hint_until_ms, hint_rule,
                               auto_limits)
             SELECT ?2, '', job_type, ?3, timeout_secs, 'queued', 1, ?4, memory_max_bytes,
                    cpu_millicores, pids_max, req_min_cpus, req_min_memory_bytes,
                    req_architectures, timeout_default, '{CHOOSING}', {SPECULATIVE}, retry_on,
                    ?5, req_type_version, ?6, ?6, ?7, auto_limits & 3
             FROM jobs WHERE job_id = ?1"
        ),
        params![
            model.job_id,
            job_id,
            args,
            now,
            inputs,
            now + useful_ms,
            rule
        ],
    )?;
    append_system_log(connection, &job_id, why)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_advance_and_nothing_else_does() {
        let next = |old: &str, middle: &str, new: &str, ahead: i64| {
            let of = |text: &str| -> Vec<String> { text.split(' ').map(str::to_owned).collect() };
            let (old, middle, new) = (of(old), of(middle), of(new));
            advanced([&new, &middle, &old], ahead).map(|args| args.join(" "))
        };
        let some = |text: &str| Some(text.to_owned());
        assert_eq!(
            next("f 3 o/3.png", "f 4 o/4.png", "f 5 o/5.png", 2),
            some("f 7 o/7.png")
        );
        assert_eq!(next("a08.png", "a09.png", "a10.png", 1), some("a11.png"));
        assert_eq!(next("a007", "a008", "a009", 1), some("a010"));
        assert_eq!(next("x 10 90", "x 20 80", "x 30 70", 1), some("x 40 60"));
        assert_eq!(next("0.7", "0.8", "0.9", 1), None, "not 0.10");
        assert_eq!(next("0.5", "0.6", "0.7", 2), some("0.9"));
        assert_eq!(next("2", "1", "0", 1), None, "nothing under zero");
        assert_eq!(next("1", "2", "4", 1), None);
        assert_eq!(next("5", "5", "5", 1), None);
        assert_eq!(next("a 1", "b 2", "c 3", 1), None);
        assert_eq!(next("99999999999999999999", "1", "2", 1), None);
    }
}
