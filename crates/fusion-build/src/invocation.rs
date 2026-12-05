//! Deciding what to do with one compiler invocation, without running it
//! (design section 3.1).

use std::path::{Path, PathBuf};

/// A compilation that produces one object file from one C or C++ source:
/// the only kind Fusion caches (and, later, distributes).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Compilation {
    /// The arguments as the build passed them (without the compiler).
    pub args: Vec<String>,
    /// Index of the source file in `args`.
    pub source_index: usize,
    /// The object file, as given with `-o` or the compiler's default.
    pub output: PathBuf,
    pub language: Language,
    /// The build asked for a dependency file (`-MD` or `-MMD`).
    pub dependencies: Option<Dependencies>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Language {
    C,
    Cxx,
}

/// How the dependency file must be written so that it is identical to the
/// one the compiler would write by itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Dependencies {
    /// `-MF` to add: the compiler's default file name (`foo.o` → `foo.d`).
    pub add_file: Option<PathBuf>,
    /// `-MQ` to add: the compiler's default target (the object file).
    pub add_target: Option<String>,
}

/// Why an invocation is run as it is, untouched.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Passthrough {
    /// Not a compilation to an object (linking, `-E`, `-S`, `--version`…).
    NotCompiling,
    /// An option Fusion does not handle (it writes extra files, loads
    /// external code, or changes the language): the reason names it.
    Unsupported(String),
    /// No source, several sources, standard input or an unknown extension.
    Sources(String),
    /// Arguments that are not valid UTF-8.
    NotUtf8,
}

/// Options followed by a separate value (`-I dir`, `-o file`…).
const WITH_VALUE: &[&str] = &[
    "-o",
    "-I",
    "-isystem",
    "-iquote",
    "-idirafter",
    "-include",
    "-imacros",
    "-iprefix",
    "-iwithprefix",
    "-iwithprefixbefore",
    "-isysroot",
    "-imultilib",
    "-D",
    "-U",
    "-x",
    "-MF",
    "-MT",
    "-MQ",
    "-L",
    "-l",
    "-T",
    "-u",
    "-z",
    "-Xpreprocessor",
    "-Xassembler",
    "-Xlinker",
    "-Xclang",
    "-aux-info",
    "--param",
    "-arch",
    "-target",
    "--target",
    "-include-pch",
    "-MJ",
];

/// Options that stop caching, by prefix: they write files the cache does
/// not keep, read files it cannot see, or are not single compilations.
pub(crate) const UNSUPPORTED_PREFIXES: &[&str] = &[
    "--coverage",
    "-ftest-coverage",
    "-fprofile-",
    "-fauto-profile",
    "-fstack-usage",
    "-gsplit-dwarf",
    "-save-temps",
    "-fdump-",
    "-fcallgraph-info",
    "-aux-info",
    "-fplugin",
    "-specs",
    "-wrapper",
    "-fsave-optimization-record",
    "-ftime-trace",
    "-fmodules",
    "-fcxx-modules",
    "-MJ",
    "-x",
    "-arch",
    "-include-pch",
    "-fsyntax-only",
    "-fpass-plugin",
];

const C_EXTENSIONS: &[&str] = &["c"];
const CXX_EXTENSIONS: &[&str] = &["cc", "cp", "cxx", "cpp", "CPP", "c++", "C"];

fn language_of(path: &str) -> Option<Language> {
    let extension = Path::new(path).extension()?.to_str()?;
    if C_EXTENSIONS.contains(&extension) {
        Some(Language::C)
    } else if CXX_EXTENSIONS.contains(&extension) {
        Some(Language::Cxx)
    } else {
        None
    }
}

/// Classifies the arguments of one compiler invocation (without the
/// compiler itself).
pub fn classify(args: &[std::ffi::OsString]) -> Result<Compilation, Passthrough> {
    let args: Vec<String> = args
        .iter()
        .map(|arg| arg.to_str().map(str::to_owned))
        .collect::<Option<_>>()
        .ok_or(Passthrough::NotUtf8)?;
    classify_str(args)
}

fn unsupported(option: &str) -> Passthrough {
    Passthrough::Unsupported(option.to_owned())
}

pub fn classify_str(args: Vec<String>) -> Result<Compilation, Passthrough> {
    let mut compile_only = false;
    let mut output: Option<String> = None;
    let mut sources: Vec<usize> = Vec::new();
    let mut deps_requested = false;
    let mut has_mf = false;
    let mut has_target = false;

    let mut index = 0;
    while index < args.len() {
        let arg = args[index].as_str();
        if arg.starts_with('@') {
            return Err(unsupported(arg));
        }
        if let Some(option) = UNSUPPORTED_PREFIXES
            .iter()
            .find(|prefix| arg.starts_with(**prefix))
        {
            return Err(unsupported(option));
        }
        // -B<dir> changes where the compiler finds its own programs.
        if arg.starts_with("-B") {
            return Err(unsupported("-B"));
        }
        match arg {
            "-c" => compile_only = true,
            "-E" | "-S" | "-M" | "-MM" | "-v" | "-###" | "--version" | "--help" => {
                return Err(Passthrough::NotCompiling);
            }
            "-" => return Err(Passthrough::Sources("standard input".to_owned())),
            "-MD" | "-MMD" => deps_requested = true,
            _ => {}
        }
        if let Some(preprocessor) = arg.strip_prefix("-Wp,") {
            for item in preprocessor.split(',') {
                if matches!(item, "-M" | "-MM" | "-E") {
                    return Err(unsupported("-Wp,-M"));
                }
            }
        }
        // Assembler listings (-Wa,-a…=file) are extra output files.
        if arg.starts_with("-Wa,") && arg.split(',').any(|item| item.starts_with("-a")) {
            return Err(unsupported("-Wa,-a"));
        }
        if arg.starts_with("-fopt-info") && arg.contains('=') {
            return Err(unsupported("-fopt-info=file"));
        }

        if WITH_VALUE.contains(&arg) {
            let Some(value) = args.get(index + 1) else {
                return Err(unsupported(arg));
            };
            // Clang plugins loaded through -Xclang: code the key cannot see.
            if arg == "-Xclang" && (value.starts_with("-load") || value.contains("plugin")) {
                return Err(unsupported("-Xclang -load"));
            }
            match arg {
                "-o" => {
                    if output.replace(value.clone()).is_some() {
                        return Err(unsupported("several -o"));
                    }
                }
                "-MF" => has_mf = true,
                "-MT" | "-MQ" => has_target = true,
                _ => {}
            }
            index += 2;
            continue;
        }
        if let Some(value) = arg.strip_prefix("-o").filter(|value| !value.is_empty()) {
            if output.replace(value.to_owned()).is_some() {
                return Err(unsupported("several -o"));
            }
        } else if arg.starts_with("-MF") {
            has_mf = true;
        } else if arg.starts_with("-MT") || arg.starts_with("-MQ") {
            has_target = true;
        } else if !arg.starts_with('-') {
            sources.push(index);
        }
        index += 1;
    }

    if !compile_only {
        return Err(Passthrough::NotCompiling);
    }
    let [source_index] = sources[..] else {
        return Err(Passthrough::Sources(format!(
            "{} input files",
            sources.len()
        )));
    };
    let source = &args[source_index];
    let language = language_of(source)
        .ok_or_else(|| Passthrough::Sources(format!("unknown source type: {source}")))?;
    // Without -o the object goes to the current directory: foo.c → foo.o.
    let output = PathBuf::from(output.unwrap_or_else(|| {
        let stem = Path::new(source)
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_default();
        format!("{stem}.o")
    }));
    let dependencies = deps_requested.then(|| Dependencies {
        add_file: (!has_mf).then(|| output.with_extension("d")),
        add_target: (!has_target).then(|| output.to_string_lossy().into_owned()),
    });
    Ok(Compilation {
        args,
        source_index,
        output,
        language,
        dependencies,
    })
}

impl Compilation {
    /// Arguments to preprocess this unit to standard output, writing the
    /// dependency file exactly as the compilation itself would.
    pub fn preprocess_args(&self) -> Vec<String> {
        let mut out = Vec::with_capacity(self.args.len() + 4);
        let mut index = 0;
        while index < self.args.len() {
            let arg = &self.args[index];
            if arg == "-o" {
                index += 2;
                continue;
            }
            // An option and its value stay together (`-Xlinker -o`).
            if WITH_VALUE.contains(&arg.as_str()) {
                out.extend(
                    self.args[index..(index + 2).min(self.args.len())]
                        .iter()
                        .cloned(),
                );
                index += 2;
                continue;
            }
            if arg == "-c" || (arg.starts_with("-o") && arg.len() > 2) {
                index += 1;
                continue;
            }
            out.push(arg.clone());
            index += 1;
        }
        out.push("-E".to_owned());
        if let Some(dependencies) = &self.dependencies {
            // With -E, GCC would read -o as the dependency file; it is
            // removed above, so name the file and target explicitly.
            if let Some(file) = &dependencies.add_file {
                out.push("-MF".to_owned());
                out.push(file.to_string_lossy().into_owned());
            }
            if let Some(target) = &dependencies.add_target {
                out.push("-MQ".to_owned());
                out.push(target.clone());
            }
        }
        out
    }

    /// The arguments that change the object file, for the cache key: all of
    /// them except the output name, the source path (its content is in the
    /// preprocessed code) and the dependency-file options.
    pub fn key_args(&self) -> Vec<&str> {
        let mut out = Vec::with_capacity(self.args.len());
        let mut index = 0;
        while index < self.args.len() {
            let arg = self.args[index].as_str();
            if index == self.source_index {
                index += 1;
                continue;
            }
            if matches!(arg, "-o" | "-MF" | "-MT" | "-MQ") {
                index += 2;
                continue;
            }
            // An option and its value stay together (`-Xlinker -o`).
            if WITH_VALUE.contains(&arg) {
                out.extend(
                    self.args[index..(index + 2).min(self.args.len())]
                        .iter()
                        .map(String::as_str),
                );
                index += 2;
                continue;
            }
            let dependency_option = matches!(arg, "-c" | "-MD" | "-MMD" | "-MP" | "-MG")
                || (arg.starts_with("-o") && arg.len() > 2)
                || ((arg.starts_with("-MF") || arg.starts_with("-MT") || arg.starts_with("-MQ"))
                    && arg.len() > 3)
                || arg.starts_with("-Wp,-MD,")
                || arg.starts_with("-Wp,-MMD,");
            if !dependency_option {
                out.push(arg);
            }
            index += 1;
        }
        out
    }

    /// Whether the object file will carry debug information, which records
    /// the working directory.
    pub fn has_debug_info(&self) -> bool {
        let mut debug = false;
        for arg in self.key_args() {
            if arg == "-g0" {
                debug = false;
            } else if arg.starts_with("-g") || arg.starts_with("-ggdb") {
                debug = true;
            }
        }
        debug
    }

    /// Whether the build chose the colour of the messages itself.
    pub fn sets_color(&self) -> bool {
        self.args.iter().any(|arg| {
            arg.starts_with("-fdiagnostics-color")
                || arg.starts_with("-fno-diagnostics-color")
                || arg.starts_with("-fcolor-diagnostics")
                || arg.starts_with("-fno-color-diagnostics")
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(text: &str) -> Vec<String> {
        text.split_whitespace().map(str::to_owned).collect()
    }

    fn compiles(text: &str) -> Compilation {
        classify_str(args(text)).unwrap_or_else(|reason| panic!("{text}: {reason:?}"))
    }

    fn passes(text: &str) -> Passthrough {
        classify_str(args(text)).expect_err(text)
    }

    #[test]
    fn ordinary_compilations_are_recognised() {
        let unit = compiles("-O2 -g -Wall -Iinclude -DX=1 -c src/foo.c -o build/foo.o");
        assert_eq!(unit.output, PathBuf::from("build/foo.o"));
        assert_eq!(unit.language, Language::C);
        assert_eq!(unit.args[unit.source_index], "src/foo.c");
        assert_eq!(unit.dependencies, None);

        let unit = compiles("-c -std=c++17 widget.cpp");
        assert_eq!(unit.output, PathBuf::from("widget.o"));
        assert_eq!(unit.language, Language::Cxx);

        // Joined forms and values that look like files.
        let unit = compiles("-c -obuild/x.o -I dir.c -include config.h x.c");
        assert_eq!(unit.output, PathBuf::from("build/x.o"));
        assert_eq!(unit.args[unit.source_index], "x.c");
    }

    #[test]
    fn other_invocations_run_untouched() {
        assert_eq!(passes("-o app main.o util.o"), Passthrough::NotCompiling);
        assert_eq!(passes("-E foo.c"), Passthrough::NotCompiling);
        assert_eq!(passes("-S -c foo.c"), Passthrough::NotCompiling);
        assert_eq!(passes("--version"), Passthrough::NotCompiling);
        assert_eq!(passes("-M foo.c"), Passthrough::NotCompiling);
        assert!(matches!(passes("-c a.c b.c"), Passthrough::Sources(_)));
        assert!(matches!(passes("-c foo.s"), Passthrough::Sources(_)));
        assert!(matches!(passes("-c -"), Passthrough::Sources(_)));
        assert!(matches!(passes("-c"), Passthrough::Sources(_)));
        for option in [
            "--coverage",
            "-fprofile-arcs",
            "-fprofile-generate",
            "-ftest-coverage",
            "-fstack-usage",
            "-gsplit-dwarf",
            "-save-temps",
            "-fdump-tree-all",
            "-fplugin=x.so",
            "-B/opt/bin",
            "-specs=x",
            "@args.rsp",
            "-x c",
            "-Wa,-adhln=foo.lst",
            "-Wp,-M",
            "-fopt-info-vec=opt.txt",
            "-fpass-plugin=x.so",
            "-Xclang -load -Xclang x.so",
            "-Xclang -add-plugin -Xclang x",
        ] {
            let text = format!("-c foo.c {option}");
            assert!(
                matches!(passes(&text), Passthrough::Unsupported(_)),
                "{text}"
            );
        }
        // An option that needs a value but has none.
        assert!(matches!(passes("-c foo.c -o"), Passthrough::Unsupported(_)));
        assert!(matches!(
            passes("-c foo.c -o a.o -o b.o"),
            Passthrough::Unsupported(_)
        ));
    }

    #[test]
    fn dependency_files_get_the_compilers_default_names() {
        let unit = compiles("-MMD -MP -c src/foo.c -o build/foo.o");
        assert_eq!(
            unit.dependencies,
            Some(Dependencies {
                add_file: Some(PathBuf::from("build/foo.d")),
                add_target: Some("build/foo.o".to_owned()),
            })
        );
        let pre = unit.preprocess_args();
        assert_eq!(
            pre,
            args("-MMD -MP src/foo.c -E -MF build/foo.d -MQ build/foo.o")
        );

        // Given explicitly: nothing added.
        let unit = compiles("-MD -MF deps/foo.dep -MT foo -c foo.c");
        assert_eq!(
            unit.dependencies,
            Some(Dependencies {
                add_file: None,
                add_target: None,
            })
        );
        // Without -o the object (and so the .d) is in the current directory.
        let unit = compiles("-MD -c src/foo.c");
        assert_eq!(
            unit.dependencies.and_then(|d| d.add_file),
            Some(PathBuf::from("foo.d"))
        );
        // -Wp,-MD,file (Linux kernel style) is a preprocessor option: it
        // works with -E as it is.
        let unit = compiles("-Wp,-MD,.foo.o.d -c foo.c -o foo.o");
        assert_eq!(unit.dependencies, None);
        assert!(
            unit.preprocess_args()
                .contains(&"-Wp,-MD,.foo.o.d".to_owned())
        );
    }

    #[test]
    fn the_key_ignores_names_but_not_options() {
        let a = compiles("-O2 -MMD -MF a.d -c src/a.c -o out/a.o");
        let b = compiles("-O2 -c other/b.c -obuild/b.o -MD -MQ b.o");
        assert_eq!(a.key_args(), vec!["-O2"]);
        assert_eq!(b.key_args(), vec!["-O2"]);
        let c = compiles("-O3 -c a.c");
        assert_eq!(c.key_args(), vec!["-O3"]);
        let d = compiles("-O2 -DNDEBUG -c a.c -Wp,-MD,.a.d");
        assert_eq!(d.key_args(), vec!["-O2", "-DNDEBUG"]);
    }

    #[test]
    fn option_values_are_never_read_as_options() {
        // "-o" here is the linker's option, not the output.
        let unit = compiles("-O2 -Xlinker -o -Xlinker x -c foo.c -o foo.o");
        assert_eq!(unit.output, PathBuf::from("foo.o"));
        assert_eq!(
            unit.key_args(),
            vec!["-O2", "-Xlinker", "-o", "-Xlinker", "x"]
        );
        assert_eq!(
            unit.preprocess_args(),
            args("-O2 -Xlinker -o -Xlinker x foo.c -E")
        );
        // A value that looks like the compile flag.
        let unit = compiles("-D -c -c foo.c");
        assert_eq!(unit.key_args(), vec!["-D", "-c"]);
    }

    #[test]
    fn debug_information_and_colour_are_detected() {
        assert!(compiles("-g -c a.c").has_debug_info());
        assert!(compiles("-ggdb3 -c a.c").has_debug_info());
        assert!(!compiles("-g -g0 -c a.c").has_debug_info());
        assert!(!compiles("-O2 -c a.c").has_debug_info());
        assert!(compiles("-fdiagnostics-color=never -c a.c").sets_color());
        assert!(!compiles("-c a.c").sets_color());
    }
}
