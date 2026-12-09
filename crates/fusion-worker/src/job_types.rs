//! Registry of job types a Worker is willing to run.
//!
//! The Master only names a job type and passes arguments. The Worker decides
//! which program that type maps to, so a compromised or misconfigured Master
//! cannot run arbitrary commands. Programs are executed directly (no shell),
//! so arguments are never interpreted as shell syntax.

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};

pub const JOB_TYPES_FILE: &str = "job-types.json";
const MAX_ARGS: usize = 256;
const MAX_ARG_BYTES: usize = 4096;

#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct JobTypeSpec {
    /// Absolute path of the program to execute.
    pub program: PathBuf,
    /// Arguments always placed before the ones sent by the Master.
    #[serde(default)]
    pub fixed_args: Vec<String>,
    /// Whether the Master may append its own arguments.
    #[serde(default)]
    pub allow_args: bool,
    /// Upper bound for the job timeout requested by the Master.
    #[serde(default)]
    pub max_timeout_secs: Option<u64>,
    /// Version of the job type, recorded with every job it processes, to
    /// know later which results came from which version (D2).
    #[serde(default)]
    pub version: Option<String>,
    /// Whether running it again after a failure is safe (default: yes).
    /// If not, the Master never retries it by itself (Phase 5b).
    #[serde(default)]
    pub idempotent: Option<bool>,
}

#[derive(Clone, Debug)]
pub struct JobRegistry {
    types: BTreeMap<String, JobTypeSpec>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct ResolvedJob {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub timeout_secs: u64,
    pub version: Option<String>,
}

impl JobRegistry {
    /// Loads `job-types.json` from the Worker data directory, or the built-in
    /// harmless defaults when the file does not exist.
    pub fn load(data_dir: &Path) -> Result<Self> {
        let path = data_dir.join(JOB_TYPES_FILE);
        let mut registry = match fs::read_to_string(&path) {
            Ok(contents) => Self::from_json(&contents)
                .with_context(|| format!("invalid job type registry {}", path.display()))?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Self::defaults(),
            Err(error) => {
                return Err(error).with_context(|| format!("reading {}", path.display()));
            }
        };
        // Phase 6: the dashboard's benchmark is Fusion's own test, always
        // there unless job-types.json names that type itself.
        if let Ok(program) = std::env::current_exe() {
            registry.add_benchmark(program);
        }
        Ok(registry)
    }

    /// The `benchmark` type: this same binary with the hidden argument.
    fn add_benchmark(&mut self, program: PathBuf) {
        self.types
            .entry(crate::benchmark::BENCHMARK_TYPE.to_owned())
            .or_insert(JobTypeSpec {
                program,
                fixed_args: vec![crate::benchmark::BENCHMARK_ARG.to_owned()],
                allow_args: false,
                max_timeout_secs: Some(120),
                version: Some(crate::benchmark::BENCHMARK_VERSION.to_string()),
                idempotent: Some(true),
            });
    }

    pub fn defaults() -> Self {
        let mut types = BTreeMap::new();
        for (name, program) in [("echo", "/bin/echo"), ("sleep", "/bin/sleep")] {
            types.insert(
                name.to_owned(),
                JobTypeSpec {
                    program: PathBuf::from(program),
                    fixed_args: Vec::new(),
                    allow_args: true,
                    max_timeout_secs: None,
                    version: None,
                    idempotent: None,
                },
            );
        }
        Self { types }
    }

    pub fn from_json(contents: &str) -> Result<Self> {
        let types: BTreeMap<String, JobTypeSpec> = serde_json::from_str(contents)?;
        for (name, spec) in &types {
            validate_type_name(name)?;
            if !spec.program.is_absolute() {
                bail!("job type {name:?}: program must be an absolute path");
            }
            if spec.fixed_args.len() > MAX_ARGS {
                bail!("job type {name:?}: too many fixed arguments");
            }
            for argument in &spec.fixed_args {
                validate_argument(argument)
                    .with_context(|| format!("job type {name:?}: invalid fixed argument"))?;
            }
            if let Some(version) = &spec.version {
                if version.is_empty()
                    || version.len() > 128
                    || version.chars().any(char::is_control)
                {
                    bail!("job type {name:?}: version must be 1-128 printable characters");
                }
            }
        }
        Ok(Self { types })
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.types.keys().map(String::as_str)
    }

    /// Phase 5: the types and their longest timeout (0: no limit), for the
    /// Master to choose this Worker.
    pub fn announced(&self) -> Vec<fusion_proto::v1::JobTypeInfo> {
        self.types
            .iter()
            .map(|(name, spec)| fusion_proto::v1::JobTypeInfo {
                name: name.clone(),
                max_timeout_secs: spec.max_timeout_secs.unwrap_or(0),
                not_idempotent: spec.idempotent == Some(false),
            })
            .collect()
    }

    /// Checks a request from the Master against the registry.
    pub fn resolve(
        &self,
        job_type: &str,
        args: &[String],
        timeout_secs: u64,
        timeout_default: bool,
    ) -> Result<ResolvedJob> {
        let spec = self
            .types
            .get(job_type)
            .with_context(|| format!("job type {job_type:?} is not allowed on this Worker"))?;
        if !args.is_empty() && !spec.allow_args {
            bail!("job type {job_type:?} does not accept arguments");
        }
        if spec.fixed_args.len() + args.len() > MAX_ARGS {
            bail!("too many arguments (maximum {MAX_ARGS})");
        }
        for argument in args {
            validate_argument(argument)?;
        }
        if timeout_secs == 0 {
            bail!("timeout must be greater than zero");
        }
        // Nobody asked for the default: the type's maximum is what it allows.
        let timeout_secs = match spec.max_timeout_secs {
            Some(max) if timeout_default => timeout_secs.min(max),
            _ => timeout_secs,
        };
        if let Some(max) = spec.max_timeout_secs {
            if timeout_secs > max {
                bail!(
                    "timeout {timeout_secs}s exceeds the {max}s allowed for {job_type:?} \
                     (submit it with --timeout {max} or less)"
                );
            }
        }
        if !spec.program.is_file() {
            bail!(
                "program {} for job type {job_type:?} does not exist on this Worker",
                spec.program.display()
            );
        }
        Ok(ResolvedJob {
            program: spec.program.clone(),
            args: spec.fixed_args.iter().chain(args).cloned().collect(),
            timeout_secs,
            version: spec.version.clone(),
        })
    }
}

fn validate_type_name(name: &str) -> Result<()> {
    if name.is_empty()
        || name.len() > 64
        || !name.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"-_.".contains(&byte)
        })
    {
        bail!("invalid job type name {name:?} (use 1-64 characters: a-z, 0-9, '-', '_', '.')");
    }
    Ok(())
}

fn validate_argument(argument: &str) -> Result<()> {
    if argument.len() > MAX_ARG_BYTES {
        bail!("argument exceeds {MAX_ARG_BYTES} bytes");
    }
    if argument.contains('\0') {
        bail!("argument contains a NUL byte");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_types_are_rejected() {
        let registry = JobRegistry::defaults();
        let error = registry
            .resolve("bash", &["-c".into(), "rm -rf ~".into()], 10, false)
            .expect_err("unregistered types must be rejected");
        assert!(error.to_string().contains("not allowed"));
    }

    #[test]
    fn fixed_arguments_come_first_and_args_can_be_forbidden() -> Result<()> {
        let registry = JobRegistry::from_json(
            r#"{
                "greet": { "program": "/bin/echo", "fixed_args": ["hello"], "allow_args": true },
                "fixed": { "program": "/bin/echo", "max_timeout_secs": 5 }
            }"#,
        )?;
        let resolved = registry.resolve("greet", &["world".into()], 10, false)?;
        assert_eq!(resolved.args, vec!["hello", "world"]);
        assert!(registry.resolve("fixed", &["x".into()], 1, false).is_err());
        // Too long: the refusal says which timeout would do.
        let refusal = registry
            .resolve("fixed", &[], 6, false)
            .expect_err("too long");
        assert!(
            refusal.to_string().contains("--timeout 5 or less"),
            "{refusal}"
        );
        assert!(registry.resolve("fixed", &[], 5, false).is_ok());
        // Without --timeout the default fits in the type's maximum.
        assert_eq!(registry.resolve("fixed", &[], 3600, true)?.timeout_secs, 5);
        assert_eq!(
            registry
                .resolve("greet", &["x".into()], 3600, true)?
                .timeout_secs,
            3600
        );
        Ok(())
    }

    #[test]
    fn a_declared_version_travels_with_the_job() -> Result<()> {
        let registry = JobRegistry::from_json(
            r#"{
                "primes": { "program": "/bin/echo", "allow_args": true, "version": "2.1" },
                "plain": { "program": "/bin/echo" }
            }"#,
        )?;
        assert_eq!(
            registry
                .resolve("primes", &[], 5, false)?
                .version
                .as_deref(),
            Some("2.1")
        );
        assert_eq!(registry.resolve("plain", &[], 5, false)?.version, None);
        for bad in ["\"\"", "\"a\\nb\"", &format!("\"{}\"", "v".repeat(129))] {
            let json = format!(r#"{{ "x": {{ "program": "/bin/echo", "version": {bad} }} }}"#);
            assert!(JobRegistry::from_json(&json).is_err(), "{bad}");
        }
        Ok(())
    }

    #[test]
    fn relative_programs_and_bad_names_are_invalid() {
        assert!(JobRegistry::from_json(r#"{ "x": { "program": "echo" } }"#).is_err());
        assert!(JobRegistry::from_json(r#"{ "Bad Name": { "program": "/bin/echo" } }"#).is_err());
        assert!(
            JobRegistry::from_json(r#"{ "x": { "program": "/bin/echo", "shell": true } }"#)
                .is_err()
        );
    }

    #[test]
    fn every_worker_has_the_benchmark_unless_it_names_that_type_itself() {
        let dir = tempfile::tempdir().expect("tempdir");
        let registry = JobRegistry::load(dir.path()).expect("defaults");
        let test = registry
            .resolve("benchmark", &[], 60, false)
            .expect("benchmark");
        assert_eq!(test.args, [crate::benchmark::BENCHMARK_ARG]);
        // The Master may not add arguments to it.
        assert!(
            registry
                .resolve("benchmark", &["x".into()], 60, false)
                .is_err()
        );
        std::fs::write(
            dir.path().join(JOB_TYPES_FILE),
            r#"{ "benchmark": { "program": "/bin/true" } }"#,
        )
        .expect("file");
        let own = JobRegistry::load(dir.path()).expect("own");
        assert_eq!(
            own.resolve("benchmark", &[], 60, false)
                .expect("own")
                .program,
            PathBuf::from("/bin/true")
        );
    }
}
