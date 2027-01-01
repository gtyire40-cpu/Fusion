//! «Choose by hand»: what can be used for an application on one machine,
//! what is on, and which of it is worth it. Everything can be switched on;
//! what would not be noticed says so and why, from the diagnosis if there is
//! one and otherwise from what kind of application it is.

use anyhow::{Result, bail};
use fusion_proto::v1::{DetectedApp, SetApp};
use rusqlite::{Connection, OptionalExtension as _, params};
use serde_json::{Value, json};

use super::super::{Dashboard, accelerate, apps::known_key};

/// What the machine stood still waiting for its disk: from here on, having
/// it read before is noticed. Bytes do not tell: a game that read 580 MB from
/// a SATA SSD opened no sooner.
const DISK_WAITS_MS: u64 = 2000;

/// What the choice goes by.
struct About<'a> {
    /// The library's key, or empty.
    known: &'a str,
    game: bool,
    /// On this Master's own machine.
    here: bool,
    /// Machines that help with it now.
    helpers: usize,
    seen: Option<&'a Value>,
    /// The last time it was watched with nothing switched on.
    before: Option<&'a Value>,
    /// What is chosen on its machine.
    on: &'a DetectedApp,
    accelerate: &'a Value,
    everywhere: &'a Everywhere,
}

/// What all of Fusion does now, for the rows that are not of one application.
#[derive(Default)]
struct Everywhere {
    /// As chosen (see `jobs::choices`).
    limits: bool,
    results: bool,
    ahead: bool,
    frames_ahead: bool,
    /// Machines that render, and those of them that keep the frames.
    rendering: usize,
    keeping: usize,
    /// Job types the machines offer, and those whose results can be kept.
    types: usize,
    kept: usize,
}

/// `good`: worth it, not worth it, or not known until it is tried. `why`
/// and `n` are for the page to say it.
fn tech(key: &str, on: bool, good: Option<bool>, why: &str, n: Value) -> Value {
    json!({ "key": key, "on": on, "good": good, "why": why, "n": n })
}

fn techs(about: &About) -> Vec<Value> {
    let seen = about.seen;
    // Watched with its help it says how well it goes, not whether it needs
    // it: for that, what was seen without any, if it was.
    let helped = |key: &str| seen.is_some_and(|seen| seen["on"][key] == true);
    let without = |key: &str| if helped(key) { about.before } else { seen };
    let number =
        |of: Option<&Value>, part: &str, key: &str| of.and_then(|of| of[part][key].as_f64());
    let on = |key: &str| about.accelerate[key] == true;
    let mut all = Vec::new();
    match about.known {
        "blender" if about.here => {
            let why = if about.helpers > 0 { "helped" } else { "alone" };
            let helpers = json!(about.helpers);
            all.push(tech(
                "blender",
                on("blender"),
                Some(about.helpers > 0),
                why,
                helpers,
            ));
        }
        "vscode" if about.here => {
            let compiles = seen.map(|seen| seen["compiles"].as_u64().unwrap_or(0) > 0);
            let why = match compiles {
                Some(true) => "compiled",
                Some(false) => "no_compile",
                None => "compiles",
            };
            let good = Some(compiles.unwrap_or(true));
            all.push(tech("vscode", on("vscode"), good, why, Value::Null));
            all.push(tech(
                "ahead",
                on("ahead"),
                good,
                why,
                about.accelerate["counts"].clone(),
            ));
        }
        _ => {}
    }

    // Blender's frames: kept where a machine that renders keeps them, which
    // its owner ticks there («Help with Blender»); ahead, chosen here.
    let fusion = about.everywhere;
    if about.known == "blender" {
        let count = json!({ "n": fusion.keeping, "total": fusion.rendering });
        let why = match (fusion.keeping, fusion.rendering) {
            (_, 0) => "nobody",
            (0, _) => "none",
            (kept, all) if kept < all => "some",
            _ => "all",
        };
        all.push(tech(
            "frames",
            fusion.keeping > 0,
            Some(fusion.keeping > 0),
            why,
            count,
        ));
        let (good, why) = if fusion.keeping > 0 {
            (None, "stretches")
        } else {
            (Some(false), "nowhere")
        };
        all.push(tech(
            "framesahead",
            fusion.frames_ahead,
            good,
            why,
            Value::Null,
        ));
    }

    let plain = without("fcm");
    let wait = number(plain, "fcm", "wait");
    let card = number(plain, "card", "drawing");
    let slow = plain.is_some_and(|seen| {
        seen["machine"]["plugged"] == true
            && ["balanced", "power-saver"]
                .contains(&seen["machine"]["speed"].as_str().unwrap_or(""))
    });
    let busy = number(plain, "fcm", "cores").unwrap_or(0.0) >= 0.5;
    let (good, why, n) = match (plain, wait) {
        (None, _) if helped("fcm") && !about.game => (None, "on", None),
        (None, _) if about.game => (Some(true), "game", None),
        (None, _) => (Some(false), "usual", None),
        (_, Some(wait)) if wait >= 0.1 => (Some(true), "waited", Some(wait)),
        _ if slow && busy => (Some(true), "slow", None),
        _ if card.is_some_and(|card| card >= 0.9) => (Some(false), "card", card),
        (_, Some(wait)) => (Some(false), "calm", Some(wait)),
        (_, None) if about.game => (Some(true), "game", None),
        (_, None) => (Some(false), "usual", None),
    };
    all.push(tech("prefer", about.on.prefer, good, why, json!(n)));

    let (good, why, n) = match without("files").map(|seen| seen["disk"]["wait_ms"].as_u64()) {
        None if helped("files") => (None, "on", 0),
        None => (None, "unseen", 0),
        Some(None) => (None, "unknown", 0),
        Some(Some(ms)) if ms >= DISK_WAITS_MS => (Some(true), "waited", ms),
        Some(Some(ms)) => (Some(false), "little", ms),
    };
    all.push(tech("files", about.on.ahead, good, why, json!(n)));

    let plain = without("shaders");
    let kept = |key: &str| plain.map(|seen| seen["shaders"][key].as_u64().unwrap_or(0));
    let (kept, most) = (kept("kept"), kept("most").unwrap_or(0));
    let (good, why) = match kept {
        None if helped("shaders") => (None, "on"),
        None => (Some(false), "unseen"),
        Some(kept) if most > 0 && kept >= most / 10 * 8 => (Some(true), "full"),
        Some(_) => (Some(false), "fits"),
    };
    all.push(tech(
        "shaders",
        about.on.shaders,
        good,
        why,
        json!({ "kept": kept, "most": most }),
    ));

    let heavy = number(seen, "fcm", "cores").is_some_and(|cores| cores >= 1.0);
    let (good, why) = match () {
        () if about.game => (true, "game"),
        () if heavy => (true, "heavy"),
        () => (false, "light"),
    };
    all.push(tech("room", about.on.room, Some(good), why, Value::Null));

    // For every job, whatever the application.
    all.push(tech(
        "limits",
        fusion.limits,
        Some(true),
        "measured",
        Value::Null,
    ));
    let count = json!({ "n": fusion.kept, "total": fusion.types });
    let why = if fusion.kept > 0 { "types" } else { "no_types" };
    all.push(tech(
        "results",
        fusion.results,
        Some(fusion.kept > 0),
        why,
        count.clone(),
    ));
    let (good, why) = if fusion.kept > 0 {
        (None, "cost")
    } else {
        (Some(false), "no_types")
    };
    all.push(tech("jobsahead", fusion.ahead, good, why, count));
    all
}

impl Dashboard {
    /// `POST /api/v1/admin/app-look`: what can be chosen for `app` (a row's
    /// id) on `node`; without one, the list to choose from if there are
    /// several.
    pub(in crate::dashboard) fn look_app(&self, app: &str, node: &str) -> Result<Value> {
        let connection = crate::open_database(&self.data_dir)?;
        let (row, mut having) = self.having(&connection, app)?;
        having.retain(|(one, _)| node.is_empty() || one.id == node);
        if having.len() > 1 {
            return Ok(json!({ "ok": true, "choose": super::names(&having) }));
        }
        let Some((one, found)) = having.pop() else {
            bail!("e_check_app");
        };
        let known = known_key(&found.id).unwrap_or_default();
        let key = if known.is_empty() { &found.id } else { known };
        let kept: Option<(String, Option<String>)> = connection
            .query_row(
                "SELECT seen_json, plain_json FROM app_diagnoses WHERE app = ?1 AND node_id = ?2",
                params![key, one.id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let read = |text: Option<String>| -> Option<Value> { serde_json::from_str(&text?).ok() };
        let (seen, before) = kept.map_or((None, None), |(seen, plain)| {
            (read(Some(seen)), read(plain))
        });
        let features = self.hub.features(&one.id);
        let here = features
            .as_ref()
            .is_some_and(|features| crate::placement::same_machine(&features.compile.machine));
        let accelerate = accelerate::view(&self.data_dir);
        let list = features
            .and_then(|features| features.apps)
            .unwrap_or_default();
        let everywhere = self.everywhere(&connection)?;
        let techs = techs(&About {
            known,
            game: found.category == "game",
            here,
            helpers: self.helpers(&connection, known)?,
            seen: seen.as_ref(),
            before: before.as_ref(),
            on: &found,
            accelerate: &accelerate,
            everywhere: &everywhere,
        });
        Ok(json!({
            "ok": true,
            "app": row,
            "known": known,
            "name": found.name,
            "category": found.category,
            "node": one.id,
            "node_name": one.alias.unwrap_or(one.name),
            "here": here,
            "usable": list.usable,
            // Untold until its owner lets it be used: then it may.
            "can_speed": list.can_speed || !list.usable,
            "techs": techs,
            "seen": seen,
            "before": before,
        }))
    }

    /// Other machines that help with one of the library's now: not those that
    /// would take nothing.
    fn helpers(&self, connection: &Connection, known: &str) -> Result<usize> {
        let render = fusion_build::blender::RENDER_TYPE;
        let nodes = self.nodes(connection, crate::now_unix_ms()?)?;
        let online = nodes
            .iter()
            .filter(|node| node.state == "online" && !node.paused && !node.drained && !node.busy);
        Ok(online
            .filter_map(|node| self.hub.features(&node.id))
            .filter(|features| !crate::placement::same_machine(&features.compile.machine))
            .filter(|features| match known {
                "blender" => features
                    .jobs
                    .iter()
                    .flat_map(|jobs| &jobs.types)
                    .any(|kind| kind.name == render),
                "vscode" => features.compile.available,
                _ => false,
            })
            .count())
    }

    /// What the online machines offer, with what is chosen for all of Fusion.
    fn everywhere(&self, connection: &Connection) -> Result<Everywhere> {
        use crate::jobs::choices;
        let render = fusion_build::blender::RENDER_TYPE;
        let nodes = self.nodes(connection, crate::now_unix_ms()?)?;
        let offered: Vec<Vec<fusion_proto::v1::JobTypeInfo>> = nodes
            .iter()
            .filter(|node| node.state == "online")
            .filter_map(|node| self.hub.features(&node.id)?.jobs)
            .map(|jobs| jobs.types)
            .collect();
        let rendering = || {
            offered
                .iter()
                .filter_map(|types| types.iter().find(|kind| kind.name == render))
        };
        // Fusion's own are not the owner's jobs.
        let mut types = std::collections::BTreeMap::new();
        for kind in offered
            .iter()
            .flatten()
            .filter(|kind| !["echo", "sleep", "benchmark"].contains(&kind.name.as_str()))
        {
            *types.entry(kind.name.as_str()).or_insert(false) |= kind.cacheable;
        }
        Ok(Everywhere {
            limits: choices::on(connection, choices::LIMITS)?,
            results: choices::on(connection, choices::RESULTS)?,
            ahead: choices::on(connection, choices::AHEAD)?,
            frames_ahead: choices::on(connection, choices::FRAMES_AHEAD)?,
            rendering: rendering().count(),
            keeping: rendering().filter(|kind| kind.cacheable).count(),
            types: types.len(),
            kept: types.values().filter(|kept| **kept).count(),
        })
    }

    /// `POST /api/v1/admin/app-use`: switches one of them on or off.
    pub(in crate::dashboard) fn use_for_app(
        &self,
        app: &str,
        node: &str,
        key: &str,
        on: bool,
    ) -> Result<Value> {
        // For all of Fusion: in its database. The frames are kept where its
        // owner ticks it, never from here.
        let everywhere = [
            ("limits", crate::jobs::choices::LIMITS),
            ("results", crate::jobs::choices::RESULTS),
            ("jobsahead", crate::jobs::choices::AHEAD),
            ("framesahead", crate::jobs::choices::FRAMES_AHEAD),
        ];
        if let Some((_, choice)) = everywhere.iter().find(|(name, _)| *name == key) {
            let connection = crate::open_database(&self.data_dir)?;
            crate::jobs::choices::set(&connection, choice, on)?;
            return Ok(json!({ "ok": true }));
        }
        if ["blender", "vscode", "ahead"].contains(&key) {
            // One needs the other: both, instead of saying so.
            if key == "ahead" && on && accelerate::view(&self.data_dir)["vscode"] != true {
                accelerate::set(&self.data_dir, "vscode", true)?;
            }
            return accelerate::set(&self.data_dir, key, on);
        }
        let connection = crate::open_database(&self.data_dir)?;
        let (_, having) = self.having(&connection, app)?;
        let Some((_, found)) = having.into_iter().find(|(one, _)| one.id == node) else {
            bail!("e_check_app");
        };
        let features = self.hub.features(node);
        if !features.is_some_and(|features| features.apps.is_some_and(|list| list.usable)) {
            bail!("e_app_use");
        }
        let mut asked = SetApp {
            app: found.id,
            ..SetApp::default()
        };
        match key {
            "prefer" => asked.prefer = Some(on),
            "files" => asked.ahead = Some(on),
            "shaders" => asked.shaders = Some(on),
            "room" => asked.room = Some(on),
            _ => bail!("e_request"),
        }
        self.hub.request_set_app(node, asked);
        Ok(json!({ "ok": true }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn says(about: &About) -> Vec<(String, Value, String)> {
        let text = |one: &Value, key: &str| one[key].as_str().expect("text").to_owned();
        techs(about)
            .iter()
            .map(|one| (text(one, "key"), one["good"].clone(), text(one, "why")))
            .collect()
    }

    #[test]
    fn everything_can_be_chosen_and_says_whether_it_is_worth_it() {
        let on = DetectedApp {
            prefer: true,
            ..DetectedApp::default()
        };
        let mut about = About {
            known: "",
            game: true,
            here: true,
            helpers: 0,
            seen: None,
            before: None,
            on: &on,
            accelerate: &json!({}),
            everywhere: &Everywhere::default(),
        };
        let row = |key: &str, good: Value, why: &str| (key.to_owned(), good, why.to_owned());
        assert_eq!(
            says(&about)[..4],
            [
                row("prefer", json!(true), "game"),
                row("files", Value::Null, "unseen"),
                row("shaders", json!(false), "unseen"),
                row("room", json!(true), "game"),
            ]
        );
        assert_eq!(techs(&about)[0]["on"], true);

        let watched = |wait: f64, drawing: Value, speed: &str| {
            json!({
                "compiles": 0,
                "fcm": { "wait": wait, "cores": 1.5 },
                "card": { "drawing": drawing },
                "disk": { "read": 900 << 20, "wait_ms": 3000 },
                "shaders": { "kept": 900 << 20, "most": 1 << 30 },
                "machine": { "speed": speed, "plugged": true },
            })
        };
        let first = |about: &About| says(about)[0].clone();
        let seen = watched(0.02, json!(0.97), "performance");
        about.seen = Some(&seen);
        assert_eq!(
            says(&about)[..4],
            [
                row("prefer", json!(false), "card"),
                row("files", json!(true), "waited"),
                row("shaders", json!(true), "full"),
                row("room", json!(true), "game"),
            ]
        );
        let calm = watched(0.02, Value::Null, "performance");
        about.seen = Some(&calm);
        assert_eq!(first(&about), row("prefer", json!(false), "calm"));
        let slow = watched(0.02, json!(0.97), "power-saver");
        about.seen = Some(&slow);
        assert_eq!(first(&about), row("prefer", json!(true), "slow"));
        let waits = watched(0.4, json!(0.97), "performance");
        about.seen = Some(&waits);
        assert_eq!(first(&about), row("prefer", json!(true), "waited"));

        // Watched with its help: what tells is how it went without it.
        let mut better = watched(0.01, Value::Null, "performance");
        better["disk"]["wait_ms"] = json!(100);
        better["on"] = json!({ "fcm": true, "files": true });
        (about.seen, about.before) = (Some(&better), Some(&waits));
        assert_eq!(first(&about), row("prefer", json!(true), "waited"));
        assert_eq!(says(&about)[1], row("files", json!(true), "waited"));
        (about.before, about.game) = (None, false);
        assert_eq!(first(&about), row("prefer", Value::Null, "on"));
        assert_eq!(says(&about)[1], row("files", Value::Null, "on"));
        (about.seen, about.game) = (Some(&waits), true);

        // The library's own, only where this Master can switch them on.
        (about.known, about.helpers) = ("blender", 2);
        assert_eq!(first(&about), row("blender", json!(true), "helped"));
        about.known = "vscode";
        assert_eq!(says(&about)[1], row("ahead", json!(false), "no_compile"));
        about.here = false;
        assert_eq!(says(&about).len(), 7);
    }

    #[test]
    fn what_goes_for_all_of_fusion_is_in_every_application_and_the_frames_in_blender() {
        let on = DetectedApp::default();
        let fusion = Everywhere {
            limits: true,
            results: true,
            rendering: 3,
            keeping: 2,
            types: 5,
            kept: 3,
            ..Everywhere::default()
        };
        let mut about = About {
            known: "",
            game: true,
            here: true,
            helpers: 0,
            seen: None,
            before: None,
            on: &on,
            accelerate: &json!({}),
            everywhere: &fusion,
        };
        let keys = |about: &About| -> Vec<String> {
            techs(about)
                .iter()
                .map(|one| one["key"].as_str().unwrap().to_owned())
                .collect()
        };
        assert_eq!(
            keys(&about),
            [
                "prefer",
                "files",
                "shaders",
                "room",
                "limits",
                "results",
                "jobsahead"
            ]
        );
        let all = techs(&about);
        assert_eq!(
            (
                all[4]["on"].clone(),
                all[5]["on"].clone(),
                all[6]["on"].clone()
            ),
            (json!(true), json!(true), json!(false))
        );
        assert_eq!(all[5]["n"], json!({ "n": 3, "total": 5 }));
        about.known = "blender";
        assert_eq!(keys(&about)[..3], ["blender", "frames", "framesahead"]);
        let frames = &techs(&about)[1];
        assert_eq!(
            (frames["on"].clone(), frames["why"].clone()),
            (json!(true), json!("some"))
        );
        // Nowhere kept: nothing to compute ahead into.
        let none = Everywhere {
            rendering: 1,
            ..Everywhere::default()
        };
        about.everywhere = &none;
        assert_eq!(techs(&about)[1]["why"], "none");
        assert_eq!(techs(&about)[2]["good"], json!(false));
    }
}
