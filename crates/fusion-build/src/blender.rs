//! Alfa 1a: the Blender adapter, shared by the machine that launches a
//! render (which checks the scene) and the Worker (which renders it).
//!
//! The Master never sends a Blender command: it sends the scene's name and
//! a frame range, and the Worker builds the command itself, always with
//! `--disable-autoexec`, CPU only, and run inside bubblewrap.

use std::{
    path::Path,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};

/// The job type a render's pieces use.
pub const RENDER_TYPE: &str = "blender-render";
/// Blender's highest frame number.
pub const MAX_FRAME: u64 = 1_048_574;

/// The version in `blender --version`'s first line (`Blender 4.2.3 LTS`
/// gives `4.2.3 LTS`): the same text as `bpy.app.version_string`.
pub fn parse_version(stdout: &str) -> Option<String> {
    stdout
        .lines()
        .find_map(|line| line.trim().strip_prefix("Blender "))
        .map(|version| version.trim().to_owned())
        .filter(|version| !version.is_empty() && version.len() <= 128)
}

/// Runs `program args`, killed after `limit`: its standard output.
pub fn run(
    program: &Path,
    args: &[impl AsRef<std::ffi::OsStr>],
    limit: Duration,
) -> Result<String> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("running {}", program.display()))?;
    // Read while it runs: a full pipe would block it.
    let mut stdout = child.stdout.take().expect("piped");
    let reader = std::thread::spawn(move || {
        let mut text = String::new();
        let _ = std::io::Read::read_to_string(&mut stdout, &mut text);
        text
    });
    let mut stderr = child.stderr.take().expect("piped");
    let errors = std::thread::spawn(move || {
        let mut text = String::new();
        let _ = std::io::Read::read_to_string(&mut stderr, &mut text);
        text
    });
    let deadline = Instant::now() + limit;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            bail!(fusion_i18n::t!(
                "{} took more than {} s",
                "{} tardó más de {} s",
                program.display(),
                limit.as_secs()
            ));
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let stdout = reader.join().unwrap_or_default();
    let stderr = errors.join().unwrap_or_default();
    if !status.success() {
        let tail: Vec<&str> = stderr
            .lines()
            .chain(stdout.lines())
            .rev()
            .take(10)
            .collect();
        let tail: Vec<&str> = tail.into_iter().rev().collect();
        bail!(fusion_i18n::t!(
            "{} failed ({status}):\n{}",
            "{} falló ({status}):\n{}",
            program.display(),
            tail.join("\n")
        ));
    }
    Ok(stdout)
}

/// The version of the Blender at `program`.
pub fn version(program: &Path) -> Result<String> {
    let stdout = run(program, &["--version"], Duration::from_secs(60))?;
    parse_version(&stdout)
        .with_context(|| format!("{} --version did not say its version", program.display()))
}

/// Checks the Master's arguments for a render piece: the scene's path in
/// in/, and the first and last frames.
pub fn check_args(args: &[String]) -> Result<(&str, u64, u64)> {
    let [scene, first, last] = args else {
        bail!(fusion_i18n::t!(
            "a render piece takes three arguments: the scene, the first and the last frame",
            "un trozo de render lleva tres argumentos: la escena, el primer fotograma y el último"
        ));
    };
    crate::artifact::check_path(scene)?;
    if !scene.ends_with(".blend") {
        bail!(fusion_i18n::t!(
            "{scene:?} is not a .blend file",
            "{scene:?} no es un archivo .blend"
        ));
    }
    let frame = |text: &str| -> Result<u64> {
        let value: u64 = text
            .parse()
            .with_context(|| format!("frame {text:?} is not a number"))?;
        if value > MAX_FRAME {
            bail!(fusion_i18n::t!(
                "frame {value} is larger than Blender's last ({MAX_FRAME})",
                "el fotograma {value} es mayor que el último de Blender ({MAX_FRAME})"
            ));
        }
        Ok(value)
    };
    let (first, last) = (frame(first)?, frame(last)?);
    if first > last {
        bail!(fusion_i18n::t!(
            "frames {first}-{last}: the first is after the last",
            "fotogramas {first}-{last}: el primero va después del último"
        ));
    }
    Ok((scene, first, last))
}

const FRAME_PREFIX: &str = "frame_";

/// The file [`render_args`] leaves for `frame`.
pub fn frame_file(frame: u64) -> String {
    format!("{FRAME_PREFIX}{frame:06}.png")
}

/// The frame of a file [`render_args`] left. The scene has a say in the rest
/// of the name: a stereo one leaves `frame_000001_L.png` and `…_R.png`, one
/// saved without file extensions `frame_000001`.
pub fn frame_of(path: &str) -> Option<u64> {
    let name = path.strip_prefix(FRAME_PREFIX)?;
    let end = name
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(name.len());
    name[..end].parse().ok()
}

/// The Blender command for frames `first..=last` of `input/scene`, written
/// as PNG to `output`. Never runs a script of the scene, and CPU only.
/// How Blender is told the threads it may use (A1): it does not read
/// `OMP_NUM_THREADS`, and on its own it uses every CPU, quota or not.
pub const THREADS_ARG: &str = "--threads";

pub fn render_args(scene: &str, first: u64, last: u64, input: &str, output: &str) -> Vec<String> {
    [
        "--background",
        "--factory-startup",
        "--disable-autoexec",
        "-noaudio",
        &format!("{input}/{scene}"),
        "--render-output",
        &format!("{output}/{FRAME_PREFIX}######"),
        "--render-format",
        "PNG",
        "--frame-start",
        &first.to_string(),
        "--frame-end",
        &last.to_string(),
        // The scene may be saved with a step: every frame is wanted here.
        "--frame-jump",
        "1",
        "--render-anim",
        "--",
        "--cycles-device",
        "CPU",
    ]
    .iter()
    .map(|arg| (*arg).to_owned())
    .collect()
}

/// Run by the launching machine's Blender on the scene (its own file,
/// trusted there): what it needs from outside the file, and what this
/// version does not render.
const CHECK_SCRIPT: &str = r#"
import bpy
problems = []
def say(kind, what):
    problems.append(kind + ": " + str(what).replace("\n", " "))
def baked(cache):
    return cache is not None and cache.is_baked and not cache.use_disk_cache
for image in bpy.data.images:
    if image.source in {"FILE", "SEQUENCE", "MOVIE", "TILED"} and image.filepath and not image.packed_file:
        say("image not packed", image.filepath)
for font in bpy.data.fonts:
    if font.filepath and font.filepath != "<builtin>" and not font.packed_file:
        say("font not packed", font.filepath)
for sound in bpy.data.sounds:
    if not sound.packed_file:
        say("sound not packed", sound.filepath)
for volume in getattr(bpy.data, "volumes", []):
    if not volume.packed_file:
        say("volume not packed", volume.filepath)
for library in bpy.data.libraries:
    say("linked library", library.filepath)
for clip in bpy.data.movieclips:
    say("movie clip (cannot be packed)", clip.filepath)
for cache in bpy.data.cache_files:
    say("cache file", cache.filepath)
for text in bpy.data.texts:
    if text.use_module:
        say("script that runs when the file opens", text.name)
for collection in (bpy.data.objects, bpy.data.meshes, bpy.data.materials, bpy.data.scenes,
                   bpy.data.node_groups, bpy.data.worlds, bpy.data.lights, bpy.data.cameras,
                   bpy.data.shape_keys):
    for block in collection:
        animation = getattr(block, "animation_data", None)
        for driver in (animation.drivers if animation else []):
            if driver.driver.type == "SCRIPTED" and not driver.driver.is_simple_expression:
                say("Python driver", block.name + " " + driver.data_path)
for obj in bpy.data.objects:
    for modifier in obj.modifiers:
        if modifier.type in {"CLOTH", "SOFT_BODY", "FLUID", "DYNAMIC_PAINT"} and not baked(getattr(modifier, "point_cache", None)):
            say("simulation (each frame needs the ones before)", obj.name + " " + modifier.name)
    for system in obj.particle_systems:
        if system.settings.physics_type != "NO" and not baked(system.point_cache):
            say("particle simulation (each frame needs the ones before)", obj.name + " " + system.name)
scene = bpy.context.scene
world = scene.rigidbody_world
if world is not None and world.enabled and not baked(world.point_cache):
    say("rigid body simulation (each frame needs the ones before)", scene.name)
if scene.render.engine != "CYCLES":
    say("render engine (only Cycles on CPU for now)", scene.render.engine)
print("FUSION-VERSION:" + bpy.app.version_string)
print("FUSION-FRAMES:%d-%d" % (scene.frame_start, scene.frame_end))
for problem in problems:
    print("FUSION-PROBLEM:" + problem)
"#;

/// What [`check_scene`] found.
#[derive(Debug)]
pub struct Scene {
    pub version: String,
    pub frames: (u64, u64),
    /// What keeps it from rendering the same on every Worker.
    pub problems: Vec<String>,
}

/// Opens `scene` with the Blender at `program` (never running its
/// scripts) and checks it can be rendered elsewhere.
pub fn check_scene(program: &Path, scene: &Path) -> Result<Scene> {
    let scene = scene.to_str().with_context(|| {
        fusion_i18n::t!(
            "the scene's path is not UTF-8",
            "la ruta de la escena no es UTF-8"
        )
    })?;
    let stdout = run(
        program,
        &[
            "--background",
            "--factory-startup",
            "--disable-autoexec",
            "-noaudio",
            scene,
            "--python-exit-code",
            "1",
            "--python-expr",
            CHECK_SCRIPT,
        ],
        Duration::from_secs(300),
    )?;
    parse_check(&stdout)
}

fn parse_check(stdout: &str) -> Result<Scene> {
    let mut version = None;
    let mut frames = None;
    let mut problems = Vec::new();
    for line in stdout.lines() {
        if let Some(value) = line.strip_prefix("FUSION-VERSION:") {
            version = Some(value.trim().to_owned());
        } else if let Some(value) = line.strip_prefix("FUSION-FRAMES:") {
            frames = value.trim().split_once('-').and_then(|(first, last)| {
                Some((first.parse::<u64>().ok()?, last.parse::<u64>().ok()?))
            });
        } else if let Some(value) = line.strip_prefix("FUSION-PROBLEM:") {
            problems.push(value.to_owned());
        }
    }
    Ok(Scene {
        version: version.with_context(|| {
            fusion_i18n::t!(
                "Blender did not check the scene (is it a .blend file?)",
                "Blender no revisó la escena (¿es un archivo .blend?)"
            )
        })?,
        frames: frames.unwrap_or((1, 1)),
        problems,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frame_is_known_whatever_the_scene_adds_to_its_name() {
        assert_eq!(frame_of(&frame_file(1)), Some(1));
        assert_eq!(frame_of("frame_000001_L.png"), Some(1));
        assert_eq!(frame_of("frame_000012"), Some(12));
        assert_eq!(frame_of("frame_1000001.png"), Some(1_000_001));
        for other in [
            "frame_.png",
            "frame_x1.png",
            "passes/frame_000001.png",
            "log",
        ] {
            assert_eq!(frame_of(other), None, "{other}");
        }
    }

    #[test]
    fn the_worker_builds_the_command_and_refuses_anything_else() {
        let args = |list: &[&str]| list.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>();
        let given = args(&["scene.blend", "3", "7"]);
        let (scene, first, last) = check_args(&given).unwrap();
        let command = render_args(scene, first, last, "/in", "/out");
        assert!(command.contains(&"--disable-autoexec".to_owned()));
        assert!(command.contains(&"/in/scene.blend".to_owned()));
        assert_eq!(command.last().unwrap(), "CPU");
        // A scene saved with a step would skip frames.
        let place = |arg: &str| command.iter().position(|given| given == arg).unwrap();
        assert_eq!(command[place("--frame-jump") + 1], "1");
        assert!(place("--frame-jump") < place("--render-anim"));
        for bad in [
            &["scene.blend", "3"][..],
            &["scene.blend", "3", "7", "--python-expr"],
            &["../scene.blend", "1", "2"],
            &["/etc/scene.blend", "1", "2"],
            &["scene.py", "1", "2"],
            &["scene.blend", "7", "3"],
            &["scene.blend", "-1", "3"],
            &["scene.blend", "1", "9999999"],
        ] {
            assert!(check_args(&args(bad)).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn versions_and_checks_are_read_from_blenders_output() {
        assert_eq!(
            parse_version("Blender 4.2.3 LTS\n\tbuild date: x\n").as_deref(),
            Some("4.2.3 LTS")
        );
        assert_eq!(parse_version("nothing"), None);
        let scene = parse_check(
            "Blender 4.2.3\nFUSION-VERSION:4.2.3 LTS\nFUSION-FRAMES:1-250\nFUSION-PROBLEM:image not packed: //a.png\n",
        )
        .unwrap();
        assert_eq!(scene.version, "4.2.3 LTS");
        assert_eq!(scene.frames, (1, 250));
        assert_eq!(scene.problems, ["image not packed: //a.png"]);
        assert!(parse_check("Error: not a blend file").is_err());
    }
}
