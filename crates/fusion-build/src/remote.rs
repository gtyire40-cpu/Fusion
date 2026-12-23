//! Compiling a unit away from the machine that builds (design section 5).
//!
//! The unit is preprocessed with `-E -fdirectives-only`: includes resolved,
//! macros left as written. Compiled with `-fpreprocessed -fdirectives-only`,
//! it gives the same machine code and debug information as compiling the
//! source, column numbers included; the only difference is that, with -g,
//! GCC lists `-fdirectives-only` among the options it records in the debug
//! information (none with `-gno-record-gcc-switches`). Measured with GCC 16,
//! see docs/compilacion-distribuida.md; with Git on GCC 16.2, one unit in 518
//! also got slightly different variable location lists (GCC's own doing:
//! the same without Fusion, docs/resultados-compilacion.md). Units with macro debug information
//! (`-g3`) are compiled locally.
//!
//! On the Worker the compiler runs in bubblewrap: the compiler package as a
//! read-only root, no network, a private /tmp and one writable directory.

use std::{
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use crate::invocation::{Compilation, Language};

/// Options added to compile a directives-only preprocessed unit.
pub const COMPILE_PREPROCESSED: &[&str] = &["-fpreprocessed", "-fdirectives-only"];
/// Inside the sandbox: the writable directory and the file names.
pub const SANDBOX_WORK: &str = "/work";
pub const OUTPUT_NAME: &str = "unit.o";

/// Options that only matter to the preprocessor, followed by a value.
const PREPROCESSOR_WITH_VALUE: &[&str] = &[
    "-I",
    "-D",
    "-U",
    "-include",
    "-imacros",
    "-isystem",
    "-iquote",
    "-idirafter",
    "-iprefix",
    "-iwithprefix",
    "-iwithprefixbefore",
    "-isysroot",
    "-imultilib",
    "-MF",
    "-MT",
    "-MQ",
    "-Xpreprocessor",
];
/// Preprocessor-only options in one piece, by prefix.
const PREPROCESSOR_PREFIXES: &[&str] = &[
    "-I",
    "-D",
    "-U",
    "-Wp,",
    "-MF",
    "-MT",
    "-MQ",
    "-isystem",
    "-iquote",
    "-idirafter",
    "-include",
    "-imacros",
    "-iprefix",
    "-iwithprefix",
    "-isysroot",
    "-imultilib",
];
const PREPROCESSOR_FLAGS: &[&str] = &[
    "-MD",
    "-MMD",
    "-MP",
    "-MG",
    "-nostdinc",
    "-nostdinc++",
    "-undef",
    "-trigraphs",
    "-C",
    "-CC",
    "-P",
    "-H",
];

/// Why a unit is compiled locally instead of on another node.
pub fn local_only_reason(unit: &Compilation) -> Option<String> {
    use fusion_i18n::t;
    unit.args.iter().find_map(|arg| match arg.as_str() {
        "-g3" | "-ggdb3" => Some(t!(
            "macro debug information (-g3)",
            "información de depuración de macros (-g3)"
        )),
        "-fdebug-macro" => Some(t!(
            "macro debug information",
            "información de depuración de macros"
        )),
        "-fdirectives-only" | "-fpreprocessed" => {
            Some(t!("already preprocessed", "ya preprocesado"))
        }
        "-traditional" | "-traditional-cpp" => {
            Some(t!("traditional preprocessing", "preprocesado tradicional"))
        }
        // The compiler picks the CPU it runs on: another node would build
        // for its own (AVX-512 objects crash on a CPU without it).
        // -mtune=native only reorders instructions: safe anywhere.
        "-march=native" | "-mcpu=native" => Some(t!(
            "code for this machine's CPU (-march=native)",
            "código para la CPU de este equipo (-march=native)"
        )),
        _ => None,
    })
}

/// Arguments to preprocess for another node (to standard output), writing
/// the dependency file as the compilation would.
pub fn preprocess_args(unit: &Compilation) -> Vec<String> {
    let mut args = unit.preprocess_args();
    args.push("-fdirectives-only".to_owned());
    args
}

/// The compiler options that travel: everything that changes the object
/// file, without the preprocessor options (the code arrives preprocessed).
pub fn remote_args(unit: &Compilation) -> Vec<String> {
    let args = unit.key_args();
    let mut out = Vec::with_capacity(args.len());
    let mut index = 0;
    while index < args.len() {
        let arg = args[index];
        if PREPROCESSOR_WITH_VALUE.contains(&arg) {
            index += 2;
            continue;
        }
        let preprocessor_only = PREPROCESSOR_FLAGS.contains(&arg)
            || PREPROCESSOR_PREFIXES
                .iter()
                .any(|prefix| arg.starts_with(prefix) && arg.len() > prefix.len());
        if !preprocessor_only {
            out.push(arg.to_owned());
        }
        index += 1;
    }
    out
}

/// Most options a unit may bring, and the longest one: bounds that reject
/// nonsense on the Worker.
pub const MAX_ARGS: usize = 1024;
pub const MAX_ARG_BYTES: usize = 4096;

/// Checks the options a unit brings: only compiler options, none that
/// names files, loads code or writes extra output, within the bounds. The
/// Worker refuses what fails it; the machine that compiles checks the same
/// first, so it never sends a unit a Worker would refuse (and the Master
/// does not take the refusal for a broken Worker).
pub fn check_remote_args(args: &[String]) -> Result<(), String> {
    if args.len() > MAX_ARGS {
        return Err(format!(
            "too many compiler options for a unit ({}, at most {MAX_ARGS})",
            args.len()
        ));
    }
    if let Some(long) = args.iter().find(|arg| arg.len() > MAX_ARG_BYTES) {
        return Err(format!(
            "a compiler option is too long for a unit ({} bytes, at most {MAX_ARG_BYTES}): {}…",
            long.len(),
            long.chars().take(40).collect::<String>()
        ));
    }
    for arg in args {
        let bad = !arg.starts_with('-')
            || arg.starts_with('@')
            || arg.starts_with("-B")
            || arg.starts_with("-o")
            || matches!(
                arg.as_str(),
                "-c" | "-E" | "-S" | "-fpreprocessed" | "-fdirectives-only"
            )
            || crate::invocation::UNSUPPORTED_PREFIXES
                .iter()
                .any(|prefix| arg.starts_with(prefix));
        if bad {
            return Err(format!("compiler option not allowed in a unit: {arg}"));
        }
    }
    Ok(())
}

pub fn input_name(cxx: bool) -> &'static str {
    if cxx { "unit.ii" } else { "unit.i" }
}

pub fn is_cxx(unit: &Compilation) -> bool {
    unit.language == Language::Cxx
}

/// The arguments for the driver to compile the unit in `work`.
pub fn compile_args(remote: &[String], cxx: bool, work: &str) -> Vec<String> {
    let mut args = remote.to_vec();
    args.extend(COMPILE_PREPROCESSED.iter().map(|arg| (*arg).to_owned()));
    args.push("-c".to_owned());
    args.push(format!("{work}/{}", input_name(cxx)));
    args.push("-o".to_owned());
    args.push(format!("{work}/{OUTPUT_NAME}"));
    args
}

/// Mounts every sandbox gets besides the package. No `/proc`: the
/// compiler does not need it, it would show the Worker's processes, and
/// containers (Docker, Podman, LXC) often forbid mounting it.
const SANDBOX_MOUNTS: &[&str] = &["--dev", "/dev", "--tmpfs", "/tmp"];

/// Which machine this is, for the Master to tell whether a Worker runs on
/// its own machine: a hash (the machine-id itself is not sent) of
/// `/etc/machine-id`, or of `FUSION_MACHINE_ID` when set (containers or
/// cloned systems that share one machine-id). Empty if unknown.
pub fn machine_id() -> String {
    // An empty value (set but blank, or an empty file in a container)
    // says nothing: the next source is asked.
    let given = |id: String| {
        let id = id.trim().to_owned();
        (!id.is_empty()).then_some(id)
    };
    let id = std::env::var("FUSION_MACHINE_ID")
        .ok()
        .and_then(given)
        .or_else(|| {
            ["/etc/machine-id", "/var/lib/dbus/machine-id"]
                .iter()
                .find_map(|path| std::fs::read_to_string(path).ok().and_then(given))
        });
    match id {
        Some(id) => {
            use sha2::{Digest, Sha256};
            crate::compiler::hex(&Sha256::digest(format!("fusion-machine\n{id}")))
        }
        None => String::new(),
    }
}

/// Finds bubblewrap and checks that it can create a sandbox here: it needs
/// user namespaces (or a setuid bwrap). Returns why not, otherwise.
pub fn probe_sandbox() -> Result<PathBuf, String> {
    let Some(bwrap) = ["/usr/bin/bwrap", "/bin/bwrap", "/usr/local/bin/bwrap"]
        .iter()
        .map(PathBuf::from)
        .find(|path| path.is_file())
    else {
        return Err(fusion_i18n::t!(
            "bubblewrap (bwrap) is not installed",
            "bubblewrap (bwrap) no está instalado"
        ));
    };
    // The same namespaces and mounts as a real unit (sandbox_command), so
    // that a Worker never offers a sandbox that then fails on every unit.
    let output = Command::new(&bwrap)
        .args(["--unshare-all", "--die-with-parent", "--new-session"])
        .args(["--ro-bind", "/", "/"])
        .args(SANDBOX_MOUNTS)
        .arg("/bin/true")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .output();
    match output {
        Ok(output) if output.status.success() => Ok(bwrap),
        Ok(output) => Err(format!(
            "bubblewrap cannot create a sandbox on this system (user namespaces disabled?): {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )),
        Err(error) => Err(format!("running bubblewrap: {error}")),
    }
}

/// The bubblewrap command that runs `driver args` with the package at
/// `root` as the whole file system and `work` mounted at /work.
pub fn sandbox_command(
    bwrap: &Path,
    root: &Path,
    manifest: &crate::toolchain::Manifest,
    args: &[String],
    work: &Path,
) -> std::io::Result<(PathBuf, Vec<OsString>)> {
    let driver = manifest.driver.as_str();
    let mut out: Vec<OsString> = [
        "--unshare-all",
        "--die-with-parent",
        "--new-session",
        "--clearenv",
        "--setenv",
        "PATH",
        "/usr/bin:/bin",
        "--setenv",
        "LC_ALL",
        "C",
    ]
    .iter()
    .map(OsString::from)
    .collect();
    if !manifest.library_dirs.is_empty() {
        out.push("--setenv".into());
        out.push("LD_LIBRARY_PATH".into());
        out.push(manifest.library_dirs.join(":").into());
    }
    let mut tops: Vec<PathBuf> = fs::read_dir(root)?
        .flatten()
        .map(|entry| entry.path())
        .collect();
    tops.sort();
    for top in tops {
        let name = top.file_name().expect("entry name").to_owned();
        out.push("--ro-bind".into());
        out.push(top.into_os_string());
        out.push(Path::new("/").join(name).into_os_string());
    }
    out.extend(SANDBOX_MOUNTS.iter().map(OsString::from));
    out.push("--bind".into());
    out.push(work.as_os_str().to_owned());
    out.push(SANDBOX_WORK.into());
    out.push("--chdir".into());
    out.push(SANDBOX_WORK.into());
    out.push("--".into());
    out.push(driver.into());
    out.extend(args.iter().map(OsString::from));
    Ok((bwrap.to_path_buf(), out))
}

/// Where a tree unit's dependency file is written on the Worker.
pub const TREE_DEPFILE: &str = "/work/unit.d";

/// Part 4g: the preprocessor command a Worker runs on the unit's tree, in
/// the unit's directory: [`preprocess_args`], with the dependency file (if
/// any) written to [`TREE_DEPFILE`] instead.
pub fn tree_preprocess_args(unit: &Compilation) -> Vec<String> {
    let mut args = preprocess_args(unit);
    let mut index = 0;
    while index < args.len() {
        if args[index] == "-MF" && index + 1 < args.len() {
            args[index + 1] = TREE_DEPFILE.to_owned();
            index += 2;
            continue;
        }
        if args[index].starts_with("-MF") {
            args[index] = format!("-MF{TREE_DEPFILE}");
        }
        index += 1;
    }
    args
}

/// Checks a tree unit's preprocessor command on the Worker: the bounds of
/// [`check_remote_args`] and nothing that writes elsewhere or loads code.
pub fn check_preprocess_args(args: &[String]) -> Result<(), String> {
    if args.len() > MAX_ARGS || args.iter().any(|arg| arg.len() > MAX_ARG_BYTES) {
        return Err(fusion_i18n::t!(
            "the preprocessor command is too long",
            "la orden del preprocesador es demasiado larga"
        ));
    }
    let refused = args.iter().find(|arg| {
        arg.starts_with('@')
            || arg.starts_with("-B")
            || arg.starts_with("-o")
            || crate::invocation::UNSUPPORTED_PREFIXES
                .iter()
                .any(|prefix| arg.starts_with(prefix))
    });
    match refused {
        Some(arg) => Err(format!("option {arg} is not allowed in a tree unit")),
        None if !args.iter().any(|arg| arg == "-E") => Err(fusion_i18n::t!(
            "a tree unit's command must preprocess (-E)",
            "la orden de una unidad de árbol tiene que preprocesar (-E)"
        )),
        None => Ok(()),
    }
}

/// [`sandbox_command`] for preprocessing a tree: the package and the tree
/// at `tree` as one file system (see [`crate::tree::merged_mounts`]),
/// `work` at /work, run in `cwd`.
pub fn tree_command(
    bwrap: &Path,
    root: &Path,
    manifest: &crate::toolchain::Manifest,
    tree: &Path,
    cwd: &str,
    args: &[String],
    work: &Path,
) -> Result<(PathBuf, Vec<OsString>), String> {
    let mut out: Vec<OsString> = [
        "--unshare-all",
        "--die-with-parent",
        "--new-session",
        "--clearenv",
        "--setenv",
        "PATH",
        "/usr/bin:/bin",
        "--setenv",
        "LC_ALL",
        "C",
    ]
    .iter()
    .map(OsString::from)
    .collect();
    if !manifest.library_dirs.is_empty() {
        out.push("--setenv".into());
        out.push("LD_LIBRARY_PATH".into());
        out.push(manifest.library_dirs.join(":").into());
    }
    // First: what the tree has under /tmp goes inside this tmpfs.
    out.extend(SANDBOX_MOUNTS.iter().map(OsString::from));
    out.extend(crate::tree::merged_mounts(root, tree)?);
    out.push("--bind".into());
    out.push(work.as_os_str().to_owned());
    out.push(SANDBOX_WORK.into());
    out.push("--chdir".into());
    out.push(cwd.into());
    out.push("--".into());
    out.push(manifest.driver.as_str().into());
    out.extend(args.iter().map(OsString::from));
    Ok((bwrap.to_path_buf(), out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::invocation::classify_str;

    fn unit(text: &str) -> Compilation {
        classify_str(text.split_whitespace().map(str::to_owned).collect()).expect("unit")
    }

    #[test]
    fn preprocessor_options_do_not_travel() {
        let unit = unit(
            "-O2 -g -Wall -I include -Isrc -DX=1 -D Y -UZ -include config.h -isystem /opt/inc \
             -Wp,-MD,.foo.d -MMD -MP -std=c11 -fPIC -c foo.c -o foo.o",
        );
        assert_eq!(
            remote_args(&unit),
            vec!["-O2", "-g", "-Wall", "-std=c11", "-fPIC"]
        );
        assert_eq!(
            compile_args(&remote_args(&unit), false, "/work"),
            vec![
                "-O2",
                "-g",
                "-Wall",
                "-std=c11",
                "-fPIC",
                "-fpreprocessed",
                "-fdirectives-only",
                "-c",
                "/work/unit.i",
                "-o",
                "/work/unit.o"
            ]
        );
        assert!(preprocess_args(&unit).ends_with(&["-fdirectives-only".to_owned()]));
    }

    /// The real thing: the system GCC packed, run in bubblewrap with only
    /// the package as its file system, gives the object a local compile of
    /// the same preprocessed unit gives. Skipped without gcc or sandbox.
    #[test]
    fn a_sandboxed_packed_gcc_compiles_like_the_local_one() {
        use crate::{compiler, toolchain};
        let Ok(gcc) = compiler::resolve(std::ffi::OsStr::new("gcc")) else {
            eprintln!("skipped: no gcc");
            return;
        };
        let bwrap = match probe_sandbox() {
            Ok(bwrap) => bwrap,
            Err(reason) => {
                // CI sets this where the sandbox must work: no silent skip.
                assert!(
                    std::env::var_os("FUSION_REQUIRE_SANDBOX").is_none(),
                    "FUSION_REQUIRE_SANDBOX is set but: {reason}"
                );
                eprintln!("skipped: {reason}");
                return;
            }
        };
        let dir = tempfile::tempdir().expect("tempdir");
        let source = dir.path().join("foo.c");
        fs::write(
            &source,
            "#include <stdio.h>\n#define SQ(x) ((x)*(x))\n\
             static int helper(int v) { return SQ(v) + 1; }\n\
             int foo(int n) { int s = 0; for (int i = 0; i < n; i++) s += helper(i);\n\
             printf(\"%d\\n\", s); return s; }\n",
        )
        .expect("source");
        let package = toolchain::pack(&gcc).expect("pack");
        let (manifest, installed) =
            toolchain::install(&package.compressed, &package.id, &dir.path().join("tc"))
                .expect("install");
        for flags in ["-O2", "-O2 -g", "-O0 -g -Wall"] {
            let text = format!("{flags} -c {} -o foo.o", source.display());
            let unit = unit(&text);
            let preprocessed = Command::new(&gcc)
                .args(preprocess_args(&unit))
                .current_dir(dir.path())
                .output()
                .expect("preprocess");
            assert!(preprocessed.status.success());
            let work = dir.path().join("work");
            let _ = fs::remove_dir_all(&work);
            fs::create_dir(&work).expect("work");
            fs::write(work.join(input_name(false)), &preprocessed.stdout).expect("input");
            // Local: the same unit, the same options, compiled here.
            let local = Command::new(&gcc)
                .args(compile_args(
                    &remote_args(&unit),
                    false,
                    work.to_str().expect("utf8"),
                ))
                .output()
                .expect("local compile");
            assert!(
                local.status.success(),
                "{}",
                String::from_utf8_lossy(&local.stderr)
            );
            let local_object = fs::read(work.join(OUTPUT_NAME)).expect("local object");
            fs::remove_file(work.join(OUTPUT_NAME)).expect("remove");
            // Sandboxed: the packed compiler, nothing else of this system.
            let (program, args) = sandbox_command(
                &bwrap,
                &installed.join("root"),
                &manifest,
                &compile_args(&remote_args(&unit), false, SANDBOX_WORK),
                &work,
            )
            .expect("command");
            let sandboxed = Command::new(program).args(args).output().expect("sandbox");
            assert!(
                sandboxed.status.success(),
                "{}",
                String::from_utf8_lossy(&sandboxed.stderr)
            );
            let remote_object = fs::read(work.join(OUTPUT_NAME)).expect("sandboxed object");
            // Byte for byte, with -g too: the recorded working directory
            // comes from the preprocessed unit, not from where it compiles.
            assert!(
                local_object == remote_object,
                "{flags}: the sandboxed object differs from the local one"
            );
            println!(
                "{flags}: sandboxed compile OK ({} bytes)",
                remote_object.len()
            );
        }
    }

    #[test]
    fn workers_refuse_options_that_name_files_or_load_code() {
        assert!(check_remote_args(&["-O2".into(), "-g".into(), "-std=c11".into()]).is_ok());
        for bad in [
            "foo.c",
            "@args",
            "-B/tmp",
            "-o",
            "-ofile",
            "-c",
            "-E",
            "-fplugin=x.so",
            "-specs=x",
            "-wrapper",
            "--coverage",
            "-fprofile-generate",
            "-save-temps",
            "-fdump-tree-all",
            "-x",
        ] {
            assert!(check_remote_args(&[bad.into()]).is_err(), "{bad}");
        }
        // What a real unit sends passes the Worker's check.
        let unit = unit("-O2 -g -Wall -Iinc -DX -c foo.c -o foo.o");
        assert!(check_remote_args(&remote_args(&unit)).is_ok());
    }

    #[test]
    fn units_beyond_the_workers_bounds_are_not_sent() {
        let long = format!("-ffile-prefix-map={}=.", "d/".repeat(MAX_ARG_BYTES));
        let reason = check_remote_args(&[long]).expect_err("too long");
        assert!(reason.contains("too long"), "{reason}");
        assert!(check_remote_args(&vec!["-g".to_owned(); MAX_ARGS]).is_ok());
        let reason = check_remote_args(&vec!["-g".to_owned(); MAX_ARGS + 1]).expect_err("too many");
        assert!(reason.contains("too many"), "{reason}");
        // A long -D is fine: it stays in the preprocessor, on this machine.
        let define = format!("-DVERSION=\"{}\"", "x".repeat(2 * MAX_ARG_BYTES));
        let unit = unit(&format!("-O2 {define} -c foo.c -o foo.o"));
        assert!(check_remote_args(&remote_args(&unit)).is_ok());
    }

    #[test]
    fn macro_debug_information_stays_local() {
        assert!(local_only_reason(&unit("-g3 -c a.c")).is_some());
        assert!(local_only_reason(&unit("-ggdb3 -c a.c")).is_some());
        assert!(local_only_reason(&unit("-g -c a.c")).is_none());
        assert!(local_only_reason(&unit("-O2 -c a.c")).is_none());
    }

    #[test]
    fn code_for_this_cpu_stays_local() {
        assert!(local_only_reason(&unit("-O3 -march=native -c a.c")).is_some());
        assert!(local_only_reason(&unit("-O2 -mcpu=native -c a.c")).is_some());
        assert!(local_only_reason(&unit("-O2 -march=x86-64-v3 -c a.c")).is_none());
        assert!(local_only_reason(&unit("-O2 -mtune=native -c a.c")).is_none());
    }
}
