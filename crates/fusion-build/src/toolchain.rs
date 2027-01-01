//! Compiler packages (design section 5): the compiler of the machine that
//! builds, with everything it needs to run, so that every node compiles
//! with exactly the same compiler whatever its distribution.
//!
//! A package holds the driver (`gcc`), its real compilers (`cc1`,
//! `cc1plus`), the assembler (`as`) and every shared library they load,
//! including the dynamic loader and the C library, each at its absolute
//! path. On a Worker it becomes the root of a sandbox, so only the Linux
//! kernel is shared with the Worker's own system. No headers: units arrive
//! preprocessed.
//!
//! Format (deterministic, so the same compiler always gives the same id):
//! `FUSIONTC1\n`, the manifest length (u64 LE) and JSON, then the files
//! sorted by path, each as path length (u32 LE), path, mode (u32 LE), size
//! (u64 LE) and content. The id is the SHA-256 of that, before zstd.

use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Write},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use anyhow::{Context, Result, bail, ensure};
use sha2::{Digest, Sha256};

use crate::compiler::{self, hex};

const MAGIC: &[u8] = b"FUSIONTC1\n";
/// Upper bounds that reject nonsense before allocating it.
const MAX_FILES: usize = 4096;
const MAX_FILE_BYTES: u64 = 1 << 30;
const MAX_TOTAL_BYTES: u64 = 4 << 30;

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Manifest {
    /// `gcc` (the only kind compiled remotely for now).
    pub kind: String,
    /// Absolute path of the driver inside the package.
    pub driver: String,
    /// Architecture the binaries run on, as Rust names it.
    pub arch: String,
    /// `gcc -dumpfullversion`.
    pub version: String,
    /// The identity used in cache keys (compiler::identity), so a result
    /// compiled with this package can be cached like a local one.
    pub identity: String,
    /// Directories of the packaged shared libraries. The sandbox has no
    /// /etc/ld.so.cache, so the loader is told where they are: distributions
    /// that find libraries through ld.so.conf would not start otherwise.
    #[serde(default)]
    pub library_dirs: Vec<String>,
}

/// A packed compiler: its id and the zstd-compressed archive.
pub struct Package {
    pub id: String,
    pub manifest: Manifest,
    pub compressed: Vec<u8>,
    pub files: usize,
    pub uncompressed_bytes: u64,
}

/// Whether `compiler` is GCC (from its `--version` text).
pub fn is_gcc(compiler: &Path) -> bool {
    Command::new(compiler)
        .arg("--version")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .is_some_and(|text| {
            let first = text.lines().next().unwrap_or_default();
            !first.contains("clang")
                && (first.contains("gcc")
                    || first.contains("GCC")
                    || text.contains("Free Software Foundation"))
        })
}

pub(crate) fn query(compiler: &Path, option: &str) -> Result<String> {
    let output = ask(compiler, option)
        .with_context(|| format!("running {} {option}", compiler.display()))?;
    ensure!(
        output.status.success(),
        "{}",
        fusion_i18n::t!(
            "{} {option} failed",
            "{} {option} falló",
            compiler.display()
        )
    );
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

/// Runs `compiler option` for its answer. A program just written (being
/// installed, or by another thread's fork still holding it open) cannot be
/// run for a moment: tried again a few times.
pub(crate) fn ask(compiler: &Path, option: &str) -> std::io::Result<std::process::Output> {
    let mut tries = 0;
    loop {
        let output = Command::new(compiler)
            .arg(option)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output();
        match output {
            Err(error) if error.kind() == std::io::ErrorKind::ExecutableFileBusy && tries < 20 => {
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            output => return output,
        }
    }
}

/// Where GCC runs `program` from.
fn gcc_program(compiler: &Path, program: &str) -> Result<Option<PathBuf>> {
    let answer = query(compiler, &format!("-print-prog-name={program}"))?;
    Ok(program_file(&answer))
}

/// The file of GCC's answer about a program: an absolute path, or the name
/// searched in `PATH` (as GCC does for `as` on most distributions).
pub(crate) fn program_file(answer: &str) -> Option<PathBuf> {
    let path = PathBuf::from(answer);
    if path.is_absolute() {
        let path = normalize(&path);
        return path.is_file().then_some(path);
    }
    which(answer)
}

/// `path` without `.` and `..` segments, resolved by text (GCC answers
/// things like `/usr/bin/../libexec/gcc/…/cc1` when it lives outside its
/// configured prefix). The package stores plain paths only, and the
/// sandbox resolves the same text to the same file.
fn normalize(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::from("/");
    for component in path.components() {
        match component {
            Component::Normal(part) => out.push(part),
            Component::ParentDir => {
                out.pop();
            }
            Component::RootDir | Component::CurDir | Component::Prefix(_) => {}
        }
    }
    out
}

fn which(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    // Relative entries (".") depend on where Fusion runs and cannot be
    // package paths.
    std::env::split_paths(&path)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file())
}

/// Shared libraries of an ELF file, as `ldd` lists them (the paths the
/// dynamic loader uses), including the loader itself.
fn shared_libraries(binary: &Path) -> Result<Vec<PathBuf>> {
    let output = Command::new("ldd")
        .arg(binary)
        // Its words are read below: in English, whatever the user's language.
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .output()
        .with_context(|| {
            fusion_i18n::t!(
                "running ldd (needed to package the compiler)",
                "ejecutando ldd (hace falta para empaquetar el compilador)"
            )
        })?;
    let text = String::from_utf8_lossy(&output.stdout);
    if !output.status.success() {
        // Static binaries: nothing to add.
        if text.contains("not a dynamic")
            || String::from_utf8_lossy(&output.stderr).contains("not a dynamic")
        {
            return Ok(Vec::new());
        }
        bail!(fusion_i18n::t!(
            "ldd {} failed",
            "ldd {} falló",
            binary.display()
        ));
    }
    parse_ldd(&text)
}

/// The dynamic loader an ELF file asks for (its `PT_INTERP`), if any.
fn elf_interpreter(binary: &Path) -> Result<Option<PathBuf>> {
    let data = fs::read(binary).with_context(|| format!("reading {}", binary.display()))?;
    parse_elf_interpreter(&data)
        .with_context(|| format!("reading the ELF header of {}", binary.display()))
}

pub fn parse_elf_interpreter(data: &[u8]) -> Result<Option<PathBuf>> {
    ensure!(
        data.len() >= 52 && data.starts_with(b"\x7fELF"),
        "{}",
        fusion_i18n::t!("not an ELF file", "no es un archivo ELF")
    );
    let wide = match data[4] {
        1 => false,
        2 => true,
        _ => bail!(fusion_i18n::t!(
            "unknown ELF class",
            "clase ELF desconocida"
        )),
    };
    let little = match data[5] {
        1 => true,
        2 => false,
        _ => bail!(fusion_i18n::t!(
            "unknown ELF byte order",
            "orden de bytes ELF desconocido"
        )),
    };
    let int = |at: usize, len: usize| -> Result<u64> {
        let bytes = at
            .checked_add(len)
            .and_then(|end| data.get(at..end))
            .with_context(|| fusion_i18n::t!("truncated ELF file", "archivo ELF cortado"))?;
        let mut value = 0u64;
        for i in 0..len {
            let byte = if little { bytes[len - 1 - i] } else { bytes[i] };
            value = (value << 8) | u64::from(byte);
        }
        Ok(value)
    };
    let (phoff, phentsize, phnum) = if wide {
        (int(0x20, 8)?, int(0x36, 2)?, int(0x38, 2)?)
    } else {
        (int(0x1c, 4)?, int(0x2a, 2)?, int(0x2c, 2)?)
    };
    for index in 0..phnum {
        let header = index
            .checked_mul(phentsize)
            .and_then(|at| at.checked_add(phoff))
            .with_context(|| {
                fusion_i18n::t!(
                    "bad ELF program header",
                    "cabecera de programa ELF incorrecta"
                )
            })?;
        let header = usize::try_from(header)?;
        if int(header, 4)? != 3 {
            continue; // not PT_INTERP
        }
        let (offset, size) = if wide {
            (int(header + 8, 8)?, int(header + 32, 8)?)
        } else {
            (int(header + 4, 4)?, int(header + 16, 4)?)
        };
        let start = usize::try_from(offset)?;
        let bytes = start
            .checked_add(usize::try_from(size)?)
            .and_then(|end| data.get(start..end))
            .with_context(|| {
                fusion_i18n::t!("truncated ELF interpreter", "intérprete ELF cortado")
            })?;
        let text = std::str::from_utf8(bytes.split(|b| *b == 0).next().unwrap_or_default())
            .with_context(|| {
                fusion_i18n::t!(
                    "ELF interpreter is not text",
                    "el intérprete ELF no es texto"
                )
            })?;
        ensure!(
            text.starts_with('/'),
            "{}",
            fusion_i18n::t!(
                "ELF interpreter {text:?} is not absolute",
                "el intérprete ELF {text:?} no es absoluto"
            )
        );
        return Ok(Some(PathBuf::from(text)));
    }
    Ok(None)
}

pub fn parse_ldd(text: &str) -> Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with("linux-vdso") || line.starts_with("linux-gate") {
            continue;
        }
        if line.contains("not found") {
            bail!(fusion_i18n::t!(
                "missing shared library: {line}",
                "falta una biblioteca compartida: {line}"
            ));
        }
        let path = match line.split_once("=>") {
            Some((_, rest)) => rest.trim(),
            None => line,
        };
        let path = path.split(" (").next().unwrap_or_default().trim();
        if path.starts_with('/') {
            out.push(PathBuf::from(path));
        }
    }
    Ok(out)
}

/// Packs the GCC at `compiler`.
pub fn pack(compiler_path: &Path) -> Result<Package> {
    let driver = fs::canonicalize(compiler_path)
        .with_context(|| format!("finding {}", compiler_path.display()))?;
    ensure!(
        is_gcc(&driver),
        "{}",
        fusion_i18n::t!(
            "{} is not GCC; only GCC can compile on other nodes for now",
            "{} no es GCC; por ahora solo GCC puede compilar en otros nodos",
            compiler_path.display()
        )
    );
    let mut programs = vec![driver.clone()];
    for program in ["cc1", "cc1plus"] {
        if let Some(path) = gcc_program(&driver, program)? {
            programs.push(path);
        }
    }
    ensure!(
        programs.len() > 1,
        "{}",
        fusion_i18n::t!(
            "cc1 not found for {}",
            "no se encontró cc1 para {}",
            driver.display()
        )
    );
    let assembler = gcc_program(&driver, "as")?.with_context(|| {
        fusion_i18n::t!(
            "the assembler (as) used by GCC was not found",
            "no se encontró el ensamblador (as) que usa GCC"
        )
    })?;

    // path in the package → file on this machine (links followed).
    let mut files: BTreeMap<PathBuf, PathBuf> = BTreeMap::new();
    for program in &programs {
        files.insert(program.clone(), program.clone());
    }
    // GCC finds `as` through PATH (keep it where PATH looks in the
    // sandbox, /usr/bin) or, configured with --with-as, at a fixed path
    // (keep it there too).
    files.insert(PathBuf::from("/usr/bin/as"), assembler.clone());
    files.insert(assembler.clone(), assembler.clone());
    let binaries: Vec<PathBuf> = programs.iter().cloned().chain([assembler]).collect();
    let mut library_dirs = std::collections::BTreeSet::new();
    for binary in &binaries {
        for library in shared_libraries(binary)? {
            if let Some(dir) = library.parent() {
                library_dirs.insert(dir.to_string_lossy().into_owned());
            }
            files.insert(library.clone(), library);
        }
        // The kernel starts a binary through the loader named in its ELF
        // header, at exactly that path. ldd may show another path for the
        // same file (Arch: /lib64/ld-linux… => /usr/lib64/ld-linux…, with
        // /lib64 a link the sandbox does not have).
        if let Some(interpreter) = elf_interpreter(binary)? {
            files.insert(interpreter.clone(), interpreter);
        }
    }
    let manifest = Manifest {
        kind: "gcc".to_owned(),
        driver: driver.to_string_lossy().into_owned(),
        arch: std::env::consts::ARCH.to_owned(),
        version: query(&driver, "-dumpfullversion")?,
        identity: String::new(),
        library_dirs: library_dirs.into_iter().collect(),
    };
    let identity = compiler::identity_uncached(&driver)?;
    let manifest = Manifest {
        identity,
        ..manifest
    };

    let mut archive = Vec::new();
    archive.extend_from_slice(MAGIC);
    let json = serde_json::to_vec(&manifest)?;
    archive.extend_from_slice(&(json.len() as u64).to_le_bytes());
    archive.extend_from_slice(&json);
    for (inside, source) in &files {
        let data = fs::read(source).with_context(|| format!("reading {}", source.display()))?;
        let mode = fs::metadata(source)?.permissions().mode() & 0o755;
        let path = inside.to_string_lossy();
        archive.extend_from_slice(&(path.len() as u32).to_le_bytes());
        archive.extend_from_slice(path.as_bytes());
        archive.extend_from_slice(&mode.to_le_bytes());
        archive.extend_from_slice(&(data.len() as u64).to_le_bytes());
        archive.extend_from_slice(&data);
    }
    let id = hex(&Sha256::digest(&archive));
    let compressed = zstd::encode_all(&archive[..], 3)
        .with_context(|| fusion_i18n::t!("compressing the package", "comprimiendo el paquete"))?;
    Ok(Package {
        id,
        manifest,
        compressed,
        files: files.len(),
        uncompressed_bytes: archive.len() as u64,
    })
}

/// A package path is absolute and plain: segments that are not empty, `.`
/// or `..`, checked on the text itself (before any normalisation).
fn safe_path(path: &str) -> Result<PathBuf> {
    let rest = path
        .strip_prefix('/')
        .with_context(|| format!("package path {path:?} is not absolute"))?;
    ensure!(
        !rest.is_empty()
            && rest
                .split('/')
                .all(|segment| !segment.is_empty() && segment != "." && segment != ".."),
        "{}",
        fusion_i18n::t!(
            "package path {path:?} is not plain",
            "la ruta del paquete {path:?} no es simple"
        )
    );
    Ok(PathBuf::from(path))
}

struct Reader<'a> {
    data: &'a [u8],
}

impl<'a> Reader<'a> {
    fn take(&mut self, count: usize) -> Result<&'a [u8]> {
        ensure!(self.data.len() >= count, "truncated package");
        let (head, rest) = self.data.split_at(count);
        self.data = rest;
        Ok(head)
    }
    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(
            self.take(4)?.try_into().expect("4 bytes"),
        ))
    }
    fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_le_bytes(
            self.take(8)?.try_into().expect("8 bytes"),
        ))
    }
}

/// Checks the archive against `id` and lists its files.
#[allow(clippy::type_complexity)]
pub fn read_archive<'a>(
    archive: &'a [u8],
    id: &str,
) -> Result<(Manifest, Vec<(PathBuf, u32, &'a [u8])>)> {
    ensure!(
        hex(&Sha256::digest(archive)) == id,
        "{}",
        fusion_i18n::t!(
            "the compiler package does not match its id {id}",
            "el paquete del compilador no corresponde a su id {id}"
        )
    );
    let mut reader = Reader { data: archive };
    ensure!(
        reader.take(MAGIC.len())? == MAGIC,
        "{}",
        fusion_i18n::t!(
            "not a Fusion compiler package",
            "no es un paquete de compilador de Fusion"
        )
    );
    let json_len = usize::try_from(reader.u64()?).context("manifest size")?;
    ensure!(
        json_len < 1 << 20,
        "{}",
        fusion_i18n::t!("manifest too large", "manifiesto demasiado grande")
    );
    let manifest: Manifest = serde_json::from_slice(reader.take(json_len)?)?;
    safe_path(&manifest.driver)?;
    let mut files = Vec::new();
    let mut total = 0_u64;
    while !reader.data.is_empty() {
        ensure!(
            files.len() < MAX_FILES,
            "{}",
            fusion_i18n::t!(
                "too many files in the package",
                "demasiados archivos en el paquete"
            )
        );
        let path_len = reader.u32()? as usize;
        ensure!(
            path_len < 4096,
            "{}",
            fusion_i18n::t!("path too long", "ruta demasiado larga")
        );
        let path = std::str::from_utf8(reader.take(path_len)?)
            .with_context(|| fusion_i18n::t!("path is not UTF-8", "la ruta no es UTF-8"))?;
        let path = safe_path(path)?;
        let mode = reader.u32()? & 0o755;
        let size = reader.u64()?;
        ensure!(
            size <= MAX_FILE_BYTES,
            "{}",
            fusion_i18n::t!(
                "file too large in the package",
                "archivo demasiado grande en el paquete"
            )
        );
        total += size;
        ensure!(
            total <= MAX_TOTAL_BYTES,
            "{}",
            fusion_i18n::t!("package too large", "paquete demasiado grande")
        );
        let data = reader.take(usize::try_from(size).context("file size")?)?;
        files.push((path, mode, data));
    }
    Ok((manifest, files))
}

/// Unpacks a package checked against `id` into `dir/<id>`, through a
/// temporary directory and a rename, so a half-written package is never
/// used. Returns the manifest. Does nothing if it is already there.
pub fn install(compressed: &[u8], id: &str, dir: &Path) -> Result<(Manifest, PathBuf)> {
    ensure!(
        is_package_id(id),
        "{}",
        fusion_i18n::t!("invalid package id", "id de paquete no válido")
    );
    let target = dir.join(id);
    if let Some(manifest) = installed(&target)? {
        return Ok((manifest, target));
    }
    let mut archive = Vec::new();
    zstd::stream::read::Decoder::new(compressed)?
        .take(MAX_TOTAL_BYTES + (1 << 20))
        .read_to_end(&mut archive)
        .with_context(|| {
            fusion_i18n::t!(
                "decompressing the compiler package",
                "descomprimiendo el paquete del compilador"
            )
        })?;
    let (manifest, files) = read_archive(&archive, id)?;
    fs::create_dir_all(dir)?;
    let temporary = dir.join(format!(".{id}.{}.tmp", std::process::id()));
    let _ = fs::remove_dir_all(&temporary);
    let result = (|| -> Result<()> {
        let root = temporary.join("root");
        for (path, mode, data) in &files {
            let inside = root.join(path.strip_prefix("/").expect("absolute"));
            fs::create_dir_all(inside.parent().expect("parent"))?;
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&inside)
                .with_context(|| format!("unpacking {}", path.display()))?;
            file.write_all(data)?;
            file.set_permissions(fs::Permissions::from_mode(*mode))?;
        }
        fs::write(
            temporary.join("manifest.json"),
            serde_json::to_vec_pretty(&manifest)?,
        )?;
        fs::rename(&temporary, &target)?;
        Ok(())
    })();
    if let Err(error) = result {
        let _ = fs::remove_dir_all(&temporary);
        // Another process may have installed it meanwhile.
        if let Some(manifest) = installed(&target)? {
            return Ok((manifest, target));
        }
        return Err(error);
    }
    Ok((manifest, target))
}

/// The manifest of an installed package, if it is there.
pub fn installed(target: &Path) -> Result<Option<Manifest>> {
    match fs::read(target.join("manifest.json")) {
        Ok(json) => Ok(Some(serde_json::from_slice(&json)?)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// Stores a package as `<dir>/<id>.ftc` (the Master's store).
pub fn store(package: &Package, dir: &Path) -> Result<PathBuf> {
    fs::create_dir_all(dir)?;
    let path = dir.join(format!("{}.ftc", package.id));
    if !path.exists() {
        crate::cache::write_atomically(&path, &package.compressed, Some(0o644))?;
    }
    fs::write(
        dir.join(format!("{}.json", package.id)),
        serde_json::to_vec_pretty(&package.manifest)?,
    )?;
    Ok(path)
}

/// Stores a package received from another node, after checking it: it
/// must unpack within the limits and match `id` (its SHA-256). Returns its
/// manifest. `dir` should be apart from the store of this machine's own
/// packages, so that a package from elsewhere is never taken for a local
/// compiler (`find_by_identity`).
pub fn store_received(compressed: &[u8], id: &str, dir: &Path) -> Result<Manifest> {
    ensure!(
        is_package_id(id),
        "{}",
        fusion_i18n::t!("invalid package id", "id de paquete no válido")
    );
    let mut archive = Vec::new();
    zstd::stream::read::Decoder::new(compressed)?
        .take(MAX_TOTAL_BYTES + (1 << 20))
        .read_to_end(&mut archive)
        .with_context(|| {
            fusion_i18n::t!(
                "decompressing the compiler package",
                "descomprimiendo el paquete del compilador"
            )
        })?;
    let (manifest, _) = read_archive(&archive, id)?;
    fs::create_dir_all(dir)?;
    let path = dir.join(format!("{id}.ftc"));
    if !path.exists() {
        crate::cache::write_atomically(&path, compressed, Some(0o644))?;
    }
    crate::cache::write_atomically(
        &dir.join(format!("{id}.json")),
        &serde_json::to_vec_pretty(&manifest)?,
        Some(0o644),
    )?;
    Ok(manifest)
}

/// Whether `id` looks like a package id (a SHA-256 in hex).
pub fn is_package_id(id: &str) -> bool {
    id.len() == 64 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Stored packages: (id, manifest).
pub fn list_stored(dir: &Path) -> Result<Vec<(String, Manifest)>> {
    let mut out = Vec::new();
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(out),
        Err(error) => return Err(error.into()),
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if let Some(id) = name.strip_suffix(".json") {
            if dir.join(format!("{id}.ftc")).exists() {
                let manifest = serde_json::from_slice(&fs::read(entry.path())?)?;
                out.push((id.to_owned(), manifest));
            }
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(out)
}

/// The stored package whose compiler has this identity, if any.
pub fn find_by_identity(dir: &Path, identity: &str) -> Result<Option<String>> {
    Ok(list_stored(dir)?
        .into_iter()
        .find(|(_, manifest)| manifest.identity == identity)
        .map(|(id, _)| id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_loader_is_read_from_the_elf_header() {
        // The system compiler is dynamically linked (glibc or musl). This
        // test binary may not be: Rust links statically on Alpine.
        if let Ok(gcc) = crate::compiler::resolve(std::ffi::OsStr::new("gcc")) {
            let real = fs::canonicalize(gcc).expect("gcc");
            let loader = elf_interpreter(&real).expect("elf").expect("PT_INTERP");
            assert!(
                loader.is_absolute() && loader.exists(),
                "{}",
                loader.display()
            );
        }
        assert!(parse_elf_interpreter(b"#!/bin/sh\n").is_err());
        // A minimal 64-bit little-endian ELF with only a PT_INTERP header.
        let mut elf = vec![0u8; 64 + 56];
        elf[..6].copy_from_slice(b"\x7fELF\x02\x01");
        elf[0x20] = 64; // e_phoff
        elf[0x36] = 56; // e_phentsize
        elf[0x38] = 1; // e_phnum
        elf[64] = 3; // p_type = PT_INTERP
        elf[64 + 8] = 120; // p_offset
        elf[64 + 32] = 28; // p_filesz
        elf.extend_from_slice(b"/lib64/ld-linux-x86-64.so.2\0");
        assert_eq!(
            parse_elf_interpreter(&elf).expect("elf"),
            Some(PathBuf::from("/lib64/ld-linux-x86-64.so.2"))
        );
        // Static binaries have none.
        elf[64] = 1;
        assert_eq!(parse_elf_interpreter(&elf).expect("elf"), None);
    }

    #[test]
    fn gcc_program_paths_are_stored_plain() {
        let path = normalize(Path::new(
            "/usr/bin/../libexec/gcc/x86_64-linux-gnu/13/./cc1",
        ));
        assert_eq!(
            path,
            PathBuf::from("/usr/libexec/gcc/x86_64-linux-gnu/13/cc1")
        );
        assert!(safe_path(&path.to_string_lossy()).is_ok());
        assert_eq!(
            normalize(Path::new("/../usr/bin/as")),
            PathBuf::from("/usr/bin/as")
        );
    }

    #[test]
    fn ldd_output_is_read_on_glibc_and_musl() {
        let glibc = "\tlinux-vdso.so.1 (0x00007ffc)\n\
                     \tlibzstd.so.1 => /lib/x86_64-linux-gnu/libzstd.so.1 (0x00007f)\n\
                     \tlibc.so.6 => /lib/x86_64-linux-gnu/libc.so.6 (0x00007f)\n\
                     \t/lib64/ld-linux-x86-64.so.2 (0x00007f)\n";
        assert_eq!(
            parse_ldd(glibc).expect("glibc"),
            vec![
                PathBuf::from("/lib/x86_64-linux-gnu/libzstd.so.1"),
                PathBuf::from("/lib/x86_64-linux-gnu/libc.so.6"),
                PathBuf::from("/lib64/ld-linux-x86-64.so.2"),
            ]
        );
        let musl = "\t/lib/ld-musl-x86_64.so.1 (0x7f)\n\
                    \tlibgmp.so.10 => /usr/lib/libgmp.so.10 (0x7f)\n\
                    \tlibc.musl-x86_64.so.1 => /lib/ld-musl-x86_64.so.1 (0x7f)\n";
        assert_eq!(
            parse_ldd(musl).expect("musl"),
            vec![
                PathBuf::from("/lib/ld-musl-x86_64.so.1"),
                PathBuf::from("/usr/lib/libgmp.so.10"),
                PathBuf::from("/lib/ld-musl-x86_64.so.1"),
            ]
        );
        assert!(parse_ldd("\tlibfoo.so => not found\n").is_err());
    }

    fn archive(manifest_driver: &str, files: &[(&str, &[u8])]) -> (Vec<u8>, String) {
        let manifest = Manifest {
            kind: "gcc".to_owned(),
            driver: manifest_driver.to_owned(),
            arch: "x86_64".to_owned(),
            version: "13".to_owned(),
            identity: "abc".to_owned(),
            library_dirs: vec!["/lib".to_owned()],
        };
        let mut out = MAGIC.to_vec();
        let json = serde_json::to_vec(&manifest).expect("json");
        out.extend_from_slice(&(json.len() as u64).to_le_bytes());
        out.extend_from_slice(&json);
        for (path, data) in files {
            out.extend_from_slice(&(path.len() as u32).to_le_bytes());
            out.extend_from_slice(path.as_bytes());
            out.extend_from_slice(&0o755_u32.to_le_bytes());
            out.extend_from_slice(&(data.len() as u64).to_le_bytes());
            out.extend_from_slice(data);
        }
        let id = hex(&Sha256::digest(&out));
        (out, id)
    }

    #[test]
    fn packages_are_checked_and_installed_atomically() {
        let (raw, id) = archive(
            "/usr/bin/gcc",
            &[("/usr/bin/gcc", b"driver"), ("/lib/libc.so.6", b"libc")],
        );
        let compressed = zstd::encode_all(&raw[..], 3).expect("zstd");
        let dir = tempfile::tempdir().expect("tempdir");
        let (manifest, root) = install(&compressed, &id, dir.path()).expect("install");
        assert_eq!(manifest.driver, "/usr/bin/gcc");
        assert_eq!(
            fs::read(root.join("root/usr/bin/gcc")).expect("driver"),
            b"driver"
        );
        assert_eq!(
            fs::read(root.join("root/lib/libc.so.6")).expect("libc"),
            b"libc"
        );
        // A second install reuses it.
        install(&compressed, &id, dir.path()).expect("again");
        // A package that does not match its id is refused.
        let other = "0".repeat(64);
        assert!(install(&compressed, &other, dir.path()).is_err());
        assert!(!dir.path().join(&other).exists());
    }

    #[test]
    fn received_packages_are_checked_and_kept_apart() {
        let (raw, id) = archive("/usr/bin/gcc", &[("/usr/bin/gcc", b"driver")]);
        let compressed = zstd::encode_all(&raw[..], 3).expect("zstd");
        let own = tempfile::tempdir().expect("tempdir");
        let received = own.path().join("received");
        // Not its id, a bad id, or not a package at all: refused, nothing kept.
        assert!(store_received(&compressed, &"0".repeat(64), &received).is_err());
        assert!(store_received(&compressed, "../x", &received).is_err());
        let junk = zstd::encode_all(&b"not a package"[..], 3).expect("zstd");
        let junk_id = hex(&Sha256::digest(b"not a package"));
        assert!(store_received(&junk, &junk_id, &received).is_err());
        assert!(list_stored(&received).expect("list").is_empty());
        let manifest = store_received(&compressed, &id, &received).expect("store");
        assert_eq!(manifest.identity, "abc");
        assert_eq!(list_stored(&received).expect("list").len(), 1);
        // Never found among this machine's own compilers.
        assert_eq!(find_by_identity(own.path(), "abc").expect("find"), None);
    }

    #[test]
    fn package_paths_cannot_escape() {
        for bad in ["/usr/../../etc/passwd", "relative/file", "/usr/./bin", "/"] {
            let (raw, id) = archive("/usr/bin/gcc", &[(bad, b"x")]);
            assert!(read_archive(&raw, &id).is_err(), "{bad}");
        }
        let (raw, id) = archive("/../gcc", &[("/usr/bin/gcc", b"x")]);
        assert!(read_archive(&raw, &id).is_err());
        // Truncated archives are errors, not panics.
        let (raw, _) = archive("/usr/bin/gcc", &[("/usr/bin/gcc", b"driver")]);
        let cut = &raw[..raw.len() - 3];
        let id = hex(&Sha256::digest(cut));
        assert!(read_archive(cut, &id).is_err());
    }

    #[test]
    fn the_system_gcc_can_be_packed() {
        let Ok(gcc) = compiler::resolve(std::ffi::OsStr::new("gcc")) else {
            eprintln!("skipped: no gcc");
            return;
        };
        if !is_gcc(&gcc) {
            eprintln!("skipped: gcc is not GCC");
            return;
        }
        let package = pack(&gcc).expect("pack");
        let again = pack(&gcc).expect("pack again");
        assert_eq!(package.id, again.id, "packing is not deterministic");
        let dir = tempfile::tempdir().expect("tempdir");
        let (manifest, root) =
            install(&package.compressed, &package.id, dir.path()).expect("install");
        let driver = root
            .join("root")
            .join(manifest.driver.trim_start_matches('/'));
        assert!(driver.is_file());
        assert!(root.join("root/usr/bin/as").is_file());
        println!(
            "GCC {}: {} files, {:.1} MB, {:.1} MB compressed",
            manifest.version,
            package.files,
            package.uncompressed_bytes as f64 / 1e6,
            package.compressed.len() as f64 / 1e6
        );
    }
}
