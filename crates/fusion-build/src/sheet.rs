//! Phase 7a: a job type as a data sheet, the JSON file of format 1. It
//! describes a command, never runs one: [`read`] checks it whole and
//! [`Sheet::build`] turns a job's values into its arguments. No shell, no
//! conditions, and nothing it does not know is ever skipped: it could be a
//! stricter rule. Every refusal carries its fixed code (F01, F02…).

use std::{collections::BTreeSet, fmt};

use serde::{Deserialize, Deserializer};
use sha2::{Digest, Sha256};

use crate::artifact::MAX_FILES;

pub const MAX_BYTES: usize = 64 * 1024;
const FORMAT: u64 = 1;
const MAX_NUMBER: u64 = 1 << 53;
const MAX_ARG_BYTES: usize = 4096;
/// Comparators this Fusion knows (see fusion_master::png_pixels).
const COMPARATORS: [&str; 2] = ["png-pixels-1", "png-pixels-2"];

/// Why a sheet, its authorisation or a job of it is refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refused {
    pub code: &'static str,
    pub why: String,
}

impl Refused {
    pub fn new(code: &'static str, why: impl Into<String>) -> Self {
        Self {
            code,
            why: why.into(),
        }
    }
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.why)
    }
}

impl std::error::Error for Refused {}

macro_rules! refuse {
    ($code:literal, $($text:tt)*) => {
        return Err(Refused::new($code, fusion_i18n::t!($($text)*)))
    };
}

/// How to ask the program for its version: its arguments, and the start of
/// the line that has it.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VersionQuery {
    pub args: Vec<String>,
    pub line_starts: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Param {
    pub name: String,
    pub kind: Kind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    Input {
        ends_with: Option<String>,
    },
    /// `not_below`: the position of an earlier integer.
    Integer {
        min: u64,
        max: u64,
        not_below: Option<usize>,
    },
    Choice {
        of: Vec<String>,
    },
    Text {
        max: usize,
    },
}

/// How many files each piece leaves in out/.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outputs {
    Files(u64),
    /// One per number of its range.
    Range,
}

/// How the Master will split the work (7c); parameters by position.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Split {
    None,
    Range { first: usize, last: usize },
    Files { input: usize },
    Blocks { input: usize, mib: u64 },
}

/// How the Master will join the results (7c).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Collect {
    Folder,
    Concat,
}

/// A limit without which the job must not run.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Limit {
    Cpu,
    Memory,
    Processes,
}

/// A piece of one argument.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Piece {
    Text(String),
    In,
    Out,
    Threads,
    Value { param: usize, how: How },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum How {
    Plain,
    Next,
    Zeros(usize),
    Stem,
}

/// A checked sheet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sheet {
    pub name: String,
    pub idempotent: bool,
    pub version: VersionQuery,
    pub params: Vec<Param>,
    /// As written, with its marks.
    pub command: Vec<String>,
    pieces: Vec<Vec<Piece>>,
    pub outputs: Outputs,
    pub split: Split,
    pub collect: Collect,
    pub requires_limits: Vec<Limit>,
    pub inner_threads: Option<u32>,
    pub cacheable: Option<bool>,
    pub hardware_sensitive: Option<bool>,
    pub comparator: Option<String>,
    /// Of the file's bytes, in hex: what an authorisation approves.
    pub sha256: String,
}

/// A job's command, `{threads}` still to be filled in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Built {
    pub args: Vec<String>,
    /// The input files it names.
    pub inputs: Vec<String>,
    /// The files it must leave.
    pub outputs: u64,
}

// What the file says, before checking it. No `flatten` and no step through
// serde_json::Value for objects: both lose a repeated key without a word.

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    #[serde(rename = "format")]
    _format: u64,
    name: String,
    idempotent: bool,
    version: VersionQuery,
    params: Vec<RawParam>,
    command: Vec<String>,
    outputs: RawOutputs,
    split: RawSplit,
    collect: RawCollect,
    #[serde(default, deserialize_with = "present")]
    requires_limits: Option<Vec<Limit>>,
    #[serde(default, deserialize_with = "present")]
    inner_threads: Option<u32>,
    #[serde(default, deserialize_with = "present")]
    cacheable: Option<bool>,
    #[serde(default, deserialize_with = "present")]
    hardware_sensitive: Option<bool>,
    #[serde(default, deserialize_with = "present")]
    comparator: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawParam {
    name: String,
    kind: String,
    #[serde(default, deserialize_with = "present")]
    ends_with: Option<String>,
    #[serde(default, deserialize_with = "present")]
    min: Option<u64>,
    #[serde(default, deserialize_with = "present")]
    max: Option<u64>,
    #[serde(default, deserialize_with = "present")]
    not_below: Option<String>,
    #[serde(default, deserialize_with = "present")]
    of: Option<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawOutputs {
    /// A number or "range"; anything else is refused.
    files: serde_json::Value,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSplit {
    by: String,
    #[serde(default, deserialize_with = "present")]
    first: Option<String>,
    #[serde(default, deserialize_with = "present")]
    last: Option<String>,
    #[serde(default, deserialize_with = "present")]
    input: Option<String>,
    #[serde(default, deserialize_with = "present")]
    mib: Option<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawCollect {
    #[serde(rename = "as")]
    way: String,
}

/// An optional key that is there: `null` is a value of another type, not
/// the key left out.
pub fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(deserializer).map(Some)
}

/// What serde_json found: a file that is not JSON, or a key of its own.
pub fn unreadable(error: &serde_json::Error) -> Refused {
    use serde_json::error::Category;
    let code = match error.classify() {
        Category::Data => "F02",
        Category::Io | Category::Syntax | Category::Eof => "F01",
    };
    // It quotes the file, which may come from anyone: no terminal codes.
    let safe = |c: char| if c.is_control() { '?' } else { c };
    Refused::new(
        code,
        error.to_string().chars().map(safe).collect::<String>(),
    )
}

/// The rules of a job type's name.
pub fn valid_type_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"-_.".contains(&b))
}

/// Reads and checks a whole sheet.
pub fn read(bytes: &[u8]) -> Result<Sheet, Refused> {
    if bytes.len() > MAX_BYTES {
        refuse!(
            "F01",
            "larger than {} KiB",
            "ocupa más de {} KiB",
            MAX_BYTES / 1024
        );
    }
    let Ok(text) = std::str::from_utf8(bytes) else {
        refuse!("F01", "not UTF-8", "no está en UTF-8");
    };
    // First only this: a newer format has keys unknown here, and saying so
    // would hide the reason.
    #[derive(Deserialize)]
    struct Format {
        format: Option<serde_json::Value>,
    }
    let format: Format = serde_json::from_str(text).map_err(|error| unreadable(&error))?;
    if let Some(serde_json::Value::Number(other)) = format.format {
        if other.as_u64() != Some(FORMAT) {
            refuse!(
                "F03",
                "\"format\": {other} is not known here (known: 1); a newer Fusion may",
                "\"format\": {other} no se conoce aquí (se conoce el 1); quizá un Fusion más nuevo"
            );
        }
    }
    let raw: Raw = serde_json::from_str(text).map_err(|error| unreadable(&error))?;
    check(raw, crate::compiler::hex(&Sha256::digest(bytes)))
}

fn check(raw: Raw, sha256: String) -> Result<Sheet, Refused> {
    let name = &raw.name;
    if !valid_type_name(name) || name.starts_with('.') {
        refuse!(
            "F02",
            "invalid name {name:?} (1-64 characters: a-z, 0-9, '-', '_', '.', not first)",
            "nombre no válido {name:?} (de 1 a 64 caracteres: a-z, 0-9, '-', '_', '.', y no empieza por punto)"
        );
    }
    // foo.local.json would be the authorisation of foo.
    if name.ends_with(".local") {
        refuse!(
            "F02",
            "the name {name:?} cannot end in .local",
            "el nombre {name:?} no puede acabar en .local"
        );
    }
    check_version(&raw.version)?;
    if raw.inner_threads == Some(0) {
        refuse!(
            "F02",
            "\"inner_threads\" must be 1 or more",
            "\"inner_threads\" tiene que ser 1 o más"
        );
    }
    if raw.cacheable != Some(true) && (raw.hardware_sensitive.is_some() || raw.comparator.is_some())
    {
        refuse!(
            "F02",
            "\"hardware_sensitive\" and \"comparator\" are for a \"cacheable\" type",
            "\"hardware_sensitive\" y \"comparator\" son para un tipo \"cacheable\""
        );
    }
    if let Some(other) = raw
        .comparator
        .as_deref()
        .filter(|name| !COMPARATORS.contains(name))
    {
        refuse!(
            "F02",
            "unknown comparator {other:?} (known: {})",
            "comparador desconocido {other:?} (conocidos: {})",
            COMPARATORS.join(", ")
        );
    }
    let params = check_params(raw.params)?;
    let pieces = check_command(&raw.command, &params)?;
    let (outputs, split, collect) =
        check_contracts(&raw.outputs, &raw.split, &raw.collect, &params)?;
    Ok(Sheet {
        name: raw.name,
        idempotent: raw.idempotent,
        version: raw.version,
        params,
        command: raw.command,
        pieces,
        outputs,
        split,
        collect,
        requires_limits: raw.requires_limits.unwrap_or_default(),
        inner_threads: raw.inner_threads,
        cacheable: raw.cacheable,
        hardware_sensitive: raw.hardware_sensitive,
        comparator: raw.comparator,
        sha256,
    })
}

fn check_version(version: &VersionQuery) -> Result<(), Refused> {
    if version.args.len() > 8 || version.args.iter().any(|arg| !valid_argument(arg)) {
        refuse!(
            "F02",
            "\"version\" takes at most 8 arguments, of up to {MAX_ARG_BYTES} bytes",
            "\"version\" admite como mucho 8 argumentos, de hasta {MAX_ARG_BYTES} bytes"
        );
    }
    let start = &version.line_starts;
    if start.trim().is_empty() || start.len() > 128 || start.chars().any(char::is_control) {
        refuse!(
            "F02",
            "\"line_starts\" must be 1-128 printable characters",
            "\"line_starts\" tiene que tener de 1 a 128 caracteres imprimibles"
        );
    }
    Ok(())
}

fn valid_argument(argument: &str) -> bool {
    argument.len() <= MAX_ARG_BYTES && !argument.contains('\0')
}

fn valid_param_name(name: &str) -> bool {
    name.len() <= 32
        && name.starts_with(|c: char| c.is_ascii_lowercase())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        && !["in", "out", "threads"].contains(&name)
}

fn check_params(raw: Vec<RawParam>) -> Result<Vec<Param>, Refused> {
    if !(1..=32).contains(&raw.len()) {
        refuse!(
            "F04",
            "a sheet has 1 to 32 parameters",
            "una ficha tiene de 1 a 32 parámetros"
        );
    }
    let mut params: Vec<Param> = Vec::with_capacity(raw.len());
    for one in raw {
        let name = one.name;
        if !valid_param_name(&name) || params.iter().any(|other| other.name == name) {
            refuse!(
                "F04",
                "parameter name {name:?} is repeated, reserved (in, out, threads) or not valid (a-z, 0-9, _, a letter first, up to 32)",
                "el nombre de parámetro {name:?} está repetido, reservado (in, out, threads) o no vale (a-z, 0-9, _, empieza por letra, hasta 32)"
            );
        }
        // The keys that are there, for a kind that does not take them.
        let given: BTreeSet<&str> = [
            ("ends_with", one.ends_with.is_some()),
            ("min", one.min.is_some()),
            ("max", one.max.is_some()),
            ("not_below", one.not_below.is_some()),
            ("of", one.of.is_some()),
        ]
        .into_iter()
        .filter_map(|(key, there)| there.then_some(key))
        .collect();
        let takes = |allowed: &[&str], needed: &[&str]| {
            given.iter().all(|key| allowed.contains(key))
                && needed.iter().all(|key| given.contains(key))
        };
        let (fits, takes_text) = match one.kind.as_str() {
            "input" => (takes(&["ends_with"], &[]), "[ends_with]"),
            "integer" => (
                takes(&["min", "max", "not_below"], &["min", "max"]),
                "min, max, [not_below]",
            ),
            "choice" => (takes(&["of"], &["of"]), "of"),
            "text" => (takes(&["max"], &["max"]), "max"),
            other => refuse!(
                "F04",
                "parameter {name:?}: unknown kind {other:?} (input, integer, choice, text)",
                "parámetro {name:?}: \"kind\" desconocido {other:?} (input, integer, choice, text)"
            ),
        };
        if !fits {
            refuse!(
                "F04",
                "parameter {name:?}: kind {:?} takes these keys: {takes_text}",
                "parámetro {name:?}: el \"kind\" {:?} lleva estas claves: {takes_text}",
                one.kind
            );
        }
        let kind = match one.kind.as_str() {
            "input" => {
                if let Some(end) = &one.ends_with {
                    if !(1..=64).contains(&end.len()) || !end.chars().all(plain) {
                        refuse!(
                            "F04",
                            "parameter {name:?}: no valid file name ends in {end:?}",
                            "parámetro {name:?}: ningún nombre de archivo válido acaba en {end:?}"
                        );
                    }
                }
                Kind::Input {
                    ends_with: one.ends_with,
                }
            }
            "integer" => {
                let (min, max) = (one.min.unwrap_or(0), one.max.unwrap_or(0));
                if min > max || max > MAX_NUMBER {
                    refuse!(
                        "F04",
                        "parameter {name:?}: \"min\" and \"max\" go from 0 to {MAX_NUMBER}, min first",
                        "parámetro {name:?}: \"min\" y \"max\" van de 0 a {MAX_NUMBER}, el menor en \"min\""
                    );
                }
                let not_below = match &one.not_below {
                    None => None,
                    Some(other) => match integer(&params, other) {
                        Some(earlier) => Some(earlier),
                        None => refuse!(
                            "F04",
                            "parameter {name:?}: \"not_below\" must name an earlier integer, not {other:?}",
                            "parámetro {name:?}: \"not_below\" tiene que nombrar un \"integer\" anterior, no {other:?}"
                        ),
                    },
                };
                Kind::Integer {
                    min,
                    max,
                    not_below,
                }
            }
            "choice" => {
                let of = one.of.unwrap_or_default();
                // A brace could make {threads}, filled in later.
                let good = |value: &String| {
                    (1..=256).contains(&value.len())
                        && !value.chars().any(|c| c.is_control() || "{}".contains(c))
                };
                if !(1..=64).contains(&of.len()) || !of.iter().all(good) {
                    refuse!(
                        "F04",
                        "parameter {name:?}: \"of\" takes 1 to 64 values, of 1 to 256 bytes, without braces",
                        "parámetro {name:?}: \"of\" lleva de 1 a 64 valores, de 1 a 256 bytes, sin llaves"
                    );
                }
                Kind::Choice { of }
            }
            _ => match one.max {
                Some(max @ 1..=256) => Kind::Text { max: max as usize },
                _ => refuse!(
                    "F04",
                    "parameter {name:?}: \"max\" goes from 1 to 256",
                    "parámetro {name:?}: \"max\" va de 1 a 256"
                ),
            },
        };
        params.push(Param { name, kind });
    }
    Ok(params)
}

fn position(params: &[Param], name: &str) -> Option<usize> {
    params.iter().position(|param| param.name == name)
}

fn integer(params: &[Param], name: &str) -> Option<usize> {
    position(params, name).filter(|at| matches!(params[*at].kind, Kind::Integer { .. }))
}

fn input(params: &[Param], name: &str) -> Option<usize> {
    position(params, name).filter(|at| matches!(params[*at].kind, Kind::Input { .. }))
}

fn check_command(command: &[String], params: &[Param]) -> Result<Vec<Vec<Piece>>, Refused> {
    if !(1..=256).contains(&command.len()) || command.iter().any(|arg| !valid_argument(arg)) {
        refuse!(
            "F05",
            "\"command\" takes 1 to 256 arguments, of up to {MAX_ARG_BYTES} bytes",
            "\"command\" lleva de 1 a 256 argumentos, de hasta {MAX_ARG_BYTES} bytes"
        );
    }
    let mut used = vec![false; params.len()];
    let mut all = Vec::with_capacity(command.len());
    for argument in command {
        let pieces = split_argument(argument, params)?;
        for (at, piece) in pieces.iter().enumerate() {
            let Piece::Value { param, how } = piece else {
                continue;
            };
            used[*param] = true;
            let Param { name, kind } = &params[*param];
            let before = &pieces[..at];
            // Right after `{in}/` or, to name a result, further on in an
            // argument that starts a path in `{out}/`.
            let folder = |mark: &Piece, pair: &[Piece]| {
                pair[0] == *mark && matches!(&pair[1], Piece::Text(text) if text.starts_with('/'))
            };
            let right_after_in = before.ends_with(&[Piece::In, Piece::Text("/".to_owned())]);
            let in_out = before.windows(2).any(|pair| folder(&Piece::Out, pair));
            match kind {
                Kind::Input { .. } if !right_after_in && !in_out => refuse!(
                    "F05",
                    "{argument:?}: the input {name:?} goes right after {{in}}/ (or in a name in {{out}}/)",
                    "{argument:?}: el archivo de entrada {name:?} va justo detrás de {{in}}/ (o en un nombre de {{out}}/)"
                ),
                Kind::Text { .. }
                    if !before
                        .iter()
                        .any(|piece| matches!(piece, Piece::Text(_) | Piece::In | Piece::Out)) =>
                {
                    refuse!(
                        "F05",
                        "{argument:?}: the text {name:?} needs fixed text before it",
                        "{argument:?}: el texto {name:?} necesita texto fijo delante"
                    )
                }
                _ => {}
            }
            let suits = match how {
                How::Plain => true,
                How::Next | How::Zeros(_) => matches!(kind, Kind::Integer { .. }),
                How::Stem => matches!(kind, Kind::Input { .. }),
            };
            if !suits {
                refuse!(
                    "F05",
                    "{argument:?}: +1 and :06 are for an integer, :stem for an input ({name:?} is neither)",
                    "{argument:?}: +1 y :06 son para un \"integer\", y :stem para un \"input\" ({name:?} no lo es)"
                );
            }
        }
        all.push(pieces);
    }
    if let Some(at) = used.iter().position(|used| !used) {
        refuse!(
            "F05",
            "the parameter {:?} is not in \"command\"",
            "el parámetro {:?} no aparece en \"command\"",
            params[at].name
        );
    }
    Ok(all)
}

fn split_argument(argument: &str, params: &[Param]) -> Result<Vec<Piece>, Refused> {
    let mut pieces = Vec::new();
    let mut rest = argument;
    while let Some(open) = rest.find('{') {
        if open > 0 {
            pieces.push(Piece::Text(rest[..open].to_owned()));
        }
        let mark = rest[open + 1..].split_once('}');
        let Some((piece, after)) =
            mark.and_then(|(mark, after)| Some((piece(mark, params)?, after)))
        else {
            refuse!(
                "F05",
                "{argument:?}: a {{ that does not open a known mark ({{in}}, {{out}}, {{threads}}, {{name}}, {{name+1}}, {{name:06}}, {{name:stem}})",
                "{argument:?}: una {{ que no abre una marca conocida ({{in}}, {{out}}, {{threads}}, {{nombre}}, {{nombre+1}}, {{nombre:06}}, {{nombre:stem}})"
            );
        };
        pieces.push(piece);
        rest = after;
    }
    if !rest.is_empty() {
        pieces.push(Piece::Text(rest.to_owned()));
    }
    Ok(pieces)
}

/// What is inside a mark's braces.
fn piece(mark: &str, params: &[Param]) -> Option<Piece> {
    let (name, how) = if let Some(name) = mark.strip_suffix("+1") {
        (name, How::Next)
    } else if let Some((name, format)) = mark.split_once(':') {
        let how = match format.as_bytes() {
            b"stem" => How::Stem,
            [b'0', digits @ b'2'..=b'9'] => How::Zeros(usize::from(digits - b'0')),
            _ => return None,
        };
        (name, how)
    } else {
        match mark {
            "in" => return Some(Piece::In),
            "out" => return Some(Piece::Out),
            "threads" => return Some(Piece::Threads),
            _ => (mark, How::Plain),
        }
    };
    position(params, name).map(|param| Piece::Value { param, how })
}

fn check_contracts(
    outputs: &RawOutputs,
    split: &RawSplit,
    collect: &RawCollect,
    params: &[Param],
) -> Result<(Outputs, Split, Collect), Refused> {
    let outputs = if outputs.files == "range" {
        Outputs::Range
    } else {
        match outputs.files.as_u64() {
            Some(files) if (1..=MAX_FILES as u64).contains(&files) => Outputs::Files(files),
            Some(_) => refuse!(
                "F06",
                "\"outputs\": \"files\" goes from 1 to {MAX_FILES}",
                "\"outputs\": \"files\" va de 1 a {MAX_FILES}"
            ),
            None => refuse!(
                "F02",
                "\"outputs\": \"files\" is a number or \"range\"",
                "\"outputs\": \"files\" es un número o \"range\""
            ),
        }
    };
    let RawSplit {
        by,
        first,
        last,
        input: file,
        mib,
    } = split;
    let split = match (by.as_str(), first, last, file, mib) {
        ("none", None, None, None, None) => Split::None,
        ("range", Some(first), Some(last), None, None) => {
            let (Some(first), Some(last)) = (integer(params, first), integer(params, last)) else {
                refuse!(
                    "F06",
                    "\"split\": \"first\" and \"last\" must name integers",
                    "\"split\": \"first\" y \"last\" tienen que nombrar parámetros \"integer\""
                );
            };
            // Without it a piece could end before it starts.
            if !matches!(params[last].kind, Kind::Integer { not_below, .. } if not_below == Some(first))
            {
                refuse!(
                    "F06",
                    "\"split\": {:?} needs \"not_below\": {:?}",
                    "\"split\": a {:?} le falta \"not_below\": {:?}",
                    params[last].name,
                    params[first].name
                );
            }
            Split::Range { first, last }
        }
        ("files", None, None, Some(file), None) => match input(params, file) {
            Some(input) => Split::Files { input },
            None => refuse!(
                "F06",
                "\"split\": {file:?} is not an input",
                "\"split\": {file:?} no es un parámetro \"input\""
            ),
        },
        ("blocks", None, None, Some(file), Some(mib @ 1..=1024)) => match input(params, file) {
            // The blocks are called 000000, 000001…
            Some(input) if matches!(&params[input].kind, Kind::Input { ends_with: Some(_) }) => {
                refuse!(
                    "F06",
                    "\"split\" by blocks: the input {file:?} cannot have \"ends_with\", a block has no extension",
                    "\"split\" por blocks: el \"input\" {file:?} no puede llevar \"ends_with\", un bloque no tiene extensión"
                )
            }
            Some(input) => Split::Blocks { input, mib: *mib },
            None => refuse!(
                "F06",
                "\"split\": {file:?} is not an input",
                "\"split\": {file:?} no es un parámetro \"input\""
            ),
        },
        _ => refuse!(
            "F06",
            "\"split\" by {by:?}: it is none, range (first, last), files (input) or blocks (input, mib from 1 to 1024), with just those keys",
            "\"split\" por {by:?}: es none, range (first, last), files (input) o blocks (input, mib de 1 a 1024), con esas claves y ninguna más"
        ),
    };
    if outputs == Outputs::Range && !matches!(split, Split::Range { .. }) {
        refuse!(
            "F06",
            "\"outputs\": \"range\" is for a \"split\" by range",
            "\"outputs\": \"range\" es para un \"split\" por range"
        );
    }
    let collect = match collect.way.as_str() {
        "folder" => Collect::Folder,
        "concat" if outputs == Outputs::Files(1) => Collect::Concat,
        "concat" => refuse!(
            "F06",
            "\"collect\" as concat needs \"outputs\": {{ \"files\": 1 }}",
            "\"collect\" como concat necesita \"outputs\": {{ \"files\": 1 }}"
        ),
        other => refuse!(
            "F06",
            "\"collect\" as {other:?}: it is folder or concat",
            "\"collect\" como {other:?}: es folder o concat"
        ),
    };
    Ok((outputs, split, collect))
}

/// A character of a file name no program gives a meaning to.
fn plain(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '.' | '_' | '-')
}

/// A text. No spaces: it goes inside another argument, and to some programs
/// a space there starts another instruction.
fn plain_text(value: &str, max: usize) -> bool {
    (1..=max).contains(&value.len()) && !value.starts_with(['.', '-']) && value.chars().all(plain)
}

/// An input's name: spaces inside it too, and `( ) & +`, as files have at
/// home ("film (1).mp4"). The command is a list of arguments and no shell
/// reads it, so they split nothing. Not `,` or `'`: ffmpeg's filters do.
pub fn plain_name(value: &str) -> bool {
    value.trim_matches(' ') == value
        && plain_text(&value.replace([' ', '(', ')', '&', '+'], "_"), 128)
}

impl Kind {
    /// What its values are, for whoever sends the job.
    pub fn describe(&self) -> String {
        match self {
            Self::Input { ends_with } => {
                let end = ends_with.as_ref().map(|end| format!(" *{end}"));
                let end = end.unwrap_or_default();
                fusion_i18n::t!(
                    "a file of the job{end}: letters, numbers, spaces inside and . _ - ( ) & +",
                    "un archivo del trabajo{end}: letras, números, espacios por dentro y . _ - ( ) & +"
                )
            }
            Self::Integer { min, max, .. } => {
                fusion_i18n::t!("a number, {min}-{max}", "un número, {min}-{max}")
            }
            // Escaped: whoever wrote the sheet may not be who reads this.
            Self::Choice { of } => fusion_i18n::t!("one of {of:?}", "uno de {of:?}"),
            Self::Text { max } => fusion_i18n::t!(
                "a text of up to {max}: letters, numbers and . _ -",
                "un texto de hasta {max}: letras, números y . _ -"
            ),
        }
    }
}

impl Sheet {
    /// The version in what the program says: the rest of the first line
    /// that starts as the sheet tells.
    pub fn version_in(&self, stdout: &str) -> Option<String> {
        stdout
            .lines()
            .find_map(|line| line.trim_start().strip_prefix(&self.version.line_starts))
            .map(|version| version.trim().chars().take(128).collect::<String>())
            .filter(|version| !version.is_empty() && !version.chars().any(char::is_control))
    }

    /// The command for a job's `values`, one per parameter and in their
    /// order. Every one is checked here, whoever checked it before. A value
    /// is put in once and never read again as a mark.
    pub fn build(&self, values: &[String], input: &str, output: &str) -> Result<Built, Refused> {
        let names = || {
            let names: Vec<&str> = self.params.iter().map(|one| one.name.as_str()).collect();
            names.join(", ")
        };
        if values.len() != self.params.len() {
            refuse!(
                "F11",
                "{} value(s) for {}: they are {}",
                "{} valor(es) para {}: son {}",
                values.len(),
                self.name,
                names()
            );
        }
        let mut numbers = vec![0; values.len()];
        for (at, (param, value)) in self.params.iter().zip(values).enumerate() {
            let good = match &param.kind {
                Kind::Input { ends_with } => {
                    plain_name(value) && ends_with.as_ref().is_none_or(|end| value.ends_with(end))
                }
                Kind::Text { max } => plain_text(value, *max),
                Kind::Choice { of } => of.contains(value),
                Kind::Integer {
                    min,
                    max,
                    not_below,
                } => {
                    let written = value.bytes().all(|b| b.is_ascii_digit())
                        && (value == "0" || !value.starts_with('0'));
                    let number = value.parse::<u64>().ok().filter(|_| written);
                    numbers[at] = number.unwrap_or(0);
                    if let (Some(number), Some(other)) = (number, not_below) {
                        if number < numbers[*other] {
                            refuse!(
                                "F11",
                                "{} = {number} is below {} = {}",
                                "{} = {number} es menor que {} = {}",
                                param.name,
                                self.params[*other].name,
                                numbers[*other]
                            );
                        }
                    }
                    number.is_some_and(|number| (*min..=*max).contains(&number))
                }
            };
            if !good {
                refuse!(
                    "F11",
                    "{} = {value:?} is not {} (values, in order: {})",
                    "{} = {value:?} no es {} (valores, en orden: {})",
                    param.name,
                    param.kind.describe(),
                    names()
                );
            }
        }
        let outputs = match (self.outputs, &self.split) {
            (Outputs::Files(files), _) => files,
            (Outputs::Range, Split::Range { first, last }) => numbers[*last] - numbers[*first] + 1,
            (Outputs::Range, _) => 0,
        };
        if outputs > MAX_FILES as u64 {
            refuse!(
                "F11",
                "that range leaves {outputs} files (at most {MAX_FILES} per job)",
                "ese rango deja {outputs} archivos (como mucho {MAX_FILES} por trabajo)"
            );
        }
        let fill = |piece: &Piece| match piece {
            Piece::Text(text) => text.clone(),
            Piece::In => input.to_owned(),
            Piece::Out => output.to_owned(),
            Piece::Threads => "{threads}".to_owned(),
            Piece::Value { param, how } => match how {
                How::Plain => values[*param].clone(),
                How::Next => (numbers[*param] + 1).to_string(),
                How::Zeros(digits) => format!("{:0digits$}", numbers[*param]),
                How::Stem => {
                    let name = &values[*param];
                    name.rsplit_once('.')
                        .map_or(name.as_str(), |(stem, _)| stem)
                        .to_owned()
                }
            },
        };
        Ok(Built {
            args: self
                .pieces
                .iter()
                .map(|pieces| pieces.iter().map(fill).collect())
                .collect(),
            inputs: self
                .params
                .iter()
                .zip(values)
                .filter(|(param, _)| matches!(param.kind, Kind::Input { .. }))
                .map(|(_, value)| value.clone())
                .collect(),
            outputs,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BLENDER: &str = r#"{
  "format": 1,
  "name": "blender-render",
  "idempotent": true,
  "version": { "args": ["--version"], "line_starts": "Blender " },
  "params": [
    { "name": "scene", "kind": "input", "ends_with": ".blend" },
    { "name": "first", "kind": "integer", "min": 0, "max": 1048574 },
    { "name": "last", "kind": "integer", "min": 0, "max": 1048574, "not_below": "first" }
  ],
  "command": [
    "--threads", "{threads}", "--background", "--factory-startup", "--disable-autoexec", "-noaudio",
    "{in}/{scene}", "--render-output", "{out}/frame_######", "--render-format", "PNG",
    "--frame-start", "{first}", "--frame-end", "{last}", "--frame-jump", "1",
    "--render-anim", "--", "--cycles-device", "CPU"
  ],
  "outputs": { "files": "range" },
  "split": { "by": "range", "first": "first", "last": "last" },
  "collect": { "as": "folder" }
}"#;

    const ZSTD: &str = r#"{
  "format": 1,
  "name": "zstd-bloques",
  "idempotent": true,
  "version": { "args": ["--version"], "line_starts": "*** Zstandard CLI (64-bit) v" },
  "params": [
    { "name": "block", "kind": "input" },
    { "name": "level", "kind": "integer", "min": 1, "max": 19 }
  ],
  "command": ["-q", "-{level}", "-T{threads}", "{in}/{block}", "-o", "{out}/{block}.zst"],
  "outputs": { "files": 1 },
  "split": { "by": "blocks", "input": "block", "mib": 16 },
  "collect": { "as": "concat" }
}"#;

    const VIDEO: &str = r#"{
  "format": 1,
  "name": "video-tramos",
  "idempotent": true,
  "version": { "args": ["-version"], "line_starts": "ffmpeg version " },
  "params": [
    { "name": "video", "kind": "input" },
    { "name": "first", "kind": "integer", "min": 0, "max": 604800 },
    { "name": "last", "kind": "integer", "min": 0, "max": 604800, "not_below": "first" },
    { "name": "height", "kind": "choice", "of": ["480", "720", "1080"] }
  ],
  "command": [
    "-loglevel", "error", "-ss", "{first}", "-to", "{last+1}", "-i", "{in}/{video}",
    "-vf", "scale=-2:{height}", "-c:v", "libx264", "-threads", "{threads}", "{out}/parte_{first:06}.mp4"
  ],
  "outputs": { "files": 1 },
  "split": { "by": "range", "first": "first", "last": "last" },
  "collect": { "as": "folder" }
}"#;

    const WEBP: &str = r#"{
  "format": 1,
  "name": "imagen-webp",
  "idempotent": true,
  "version": { "args": ["-version"], "line_starts": "Version: ImageMagick " },
  "params": [
    { "name": "image", "kind": "input" },
    { "name": "quality", "kind": "integer", "min": 1, "max": 100 }
  ],
  "command": ["{in}/{image}", "-quality", "{quality}", "{out}/{image:stem}.webp"],
  "outputs": { "files": 1 },
  "split": { "by": "files", "input": "image" },
  "collect": { "as": "folder" }
}"#;

    fn sheet(text: &str) -> Sheet {
        read(text.as_bytes()).unwrap_or_else(|error| panic!("{error}\n{text}"))
    }

    fn code(text: &str) -> &'static str {
        read(text.as_bytes()).map_or_else(|refused| refused.code, |_| "accepted")
    }

    fn values(list: &[&str]) -> Vec<String> {
        list.iter().map(|value| (*value).to_owned()).collect()
    }

    /// The sheets of the guide are copied as they are.
    #[test]
    fn the_guides_sheets_are_good() {
        for guide in [
            include_str!("../../../docs/tipos-de-trabajo.md"),
            include_str!("../../../docs/en/job-types.md"),
        ] {
            let sheets = guide.split("```json\n").skip(1);
            let sheets = sheets.filter_map(|rest| rest.split("```").next());
            let sheets: Vec<_> = sheets.filter(|text| text.contains("\"format\"")).collect();
            assert_eq!(sheets.len(), 1);
            read(sheets[0].as_bytes()).expect("the guide's sheet");
        }
    }

    #[test]
    fn the_four_example_sheets_are_valid() {
        assert_eq!(sheet(BLENDER).outputs, Outputs::Range);
        let split = Split::Blocks { input: 0, mib: 16 };
        assert_eq!(sheet(ZSTD).split, split);
        assert_eq!(sheet(VIDEO).split, Split::Range { first: 1, last: 2 });
        let webp = sheet(WEBP);
        assert_eq!(webp.split, Split::Files { input: 0 });
        // The fingerprint is of the bytes: a space more is another sheet.
        assert_ne!(sheet(&format!("{WEBP} ")).sha256, webp.sha256);
    }

    /// T1: one change per rule, each with its code.
    #[test]
    fn each_broken_rule_gives_its_code() {
        let input = r#"{ "name": "video", "kind": "input" }"#;
        let first = r#""name": "first", "kind": "integer", "min": 0, "max": 604800"#;
        let last = r#""max": 604800, "not_below": "first""#;
        let choice = r#"["480", "720", "1080"]"#;
        let split = r#""by": "range", "first": "first", "last": "last""#;
        let many = format!(r#"{input}, {}"#, vec![input; 32].join(", "));
        let cases: &[(&str, &str, &str)] = &[
            // F01: not a file to read at all.
            ("{", "{,", "F01"),
            ("\"folder\" }\n}", "", "F01"),
            ("\"folder\" }\n}", "\"folder\" }\n} {}", "F01"),
            ("{", "\u{feff}{", "F01"),
            // F02: keys and their types, at every level.
            ("\"format\"", "\"extra\": 1, \"format\"", "F02"),
            ("\"format\": 1,", "\"format\": 1, \"format\": 1,", "F02"),
            ("\"format\": 1,", "", "F02"),
            ("\"format\": 1,", "\"format\": \"1\",", "F02"),
            ("\"format\": 1,", "\"format\": null,", "F02"),
            ("\"idempotent\": true,", "", "F02"),
            ("\"idempotent\": true", "\"idempotent\": \"yes\"", "F02"),
            ("true,", "true, \"idempotent\": false,", "F02"),
            ("true,", "true, \"cacheable\": null,", "F02"),
            ("true,", "true, \"inner_threads\": 0,", "F02"),
            ("true,", "true, \"sandbox\": \"off\",", "F02"),
            ("true,", "true, \"requires_limits\": [\"disk\"],", "F02"),
            ("true,", "true, \"comparator\": \"png-pixels-1\",", "F02"),
            ("true,", "true, \"hardware_sensitive\": true,", "F02"),
            (
                "true,",
                "true, \"cacheable\": true, \"comparator\": \"x\",",
                "F02",
            ),
            ("video-tramos", "video.local", "F02"),
            ("video-tramos", ".video", "F02"),
            ("video-tramos", "Video/../x", "F02"),
            ("\"ffmpeg version \"", "\" \"", "F02"),
            (
                "\"ffmpeg version \"",
                "\"x\", \"line_starts\": \"y\"",
                "F02",
            ),
            (
                "[\"-version\"]",
                "[\"\",\"\",\"\",\"\",\"\",\"\",\"\",\"\",\"\"]",
                "F02",
            ),
            (
                input,
                r#"{ "name": "video", "kind": "input", "x": 1 }"#,
                "F02",
            ),
            (
                input,
                r#"{ "name": "video", "kind": "input", "kind": "input" }"#,
                "F02",
            ),
            (
                input,
                r#"{ "name": "video", "kind": "input", "ends_with": null }"#,
                "F02",
            ),
            ("\"min\": 0", "\"min\": 0.0", "F02"),
            ("\"min\": 0", "\"min\": -1", "F02"),
            ("\"files\": 1", "\"files\": \"many\"", "F02"),
            ("\"files\": 1", "\"files\": 1, \"files\": 1", "F02"),
            (split, r#""by": "none", "x": 1"#, "F02"),
            (split, r#""by": "none", "by": "none""#, "F02"),
            ("\"as\": \"folder\"", "\"as\": \"folder\", \"x\": 1", "F02"),
            (
                "\"as\": \"folder\"",
                "\"as\": \"folder\", \"as\": \"folder\"",
                "F02",
            ),
            // F03 before anything a newer format may bring.
            ("\"format\": 1,", "\"format\": 0,", "F03"),
            ("\"format\": 1,", "\"format\": 2, \"steps\": [],", "F03"),
            // F04: parameters.
            (input, &many, "F04"),
            ("\"name\": \"video\"", "\"name\": \"threads\"", "F04"),
            ("\"name\": \"video\"", "\"name\": \"first\"", "F04"),
            ("\"name\": \"video\"", "\"name\": \"Video\"", "F04"),
            ("\"kind\": \"input\"", "\"kind\": \"file\"", "F04"),
            (
                "\"kind\": \"input\"",
                "\"kind\": \"input\", \"max\": 3",
                "F04",
            ),
            (
                "\"kind\": \"input\"",
                "\"kind\": \"input\", \"ends_with\": \"a b\"",
                "F04",
            ),
            (
                first,
                r#""name": "first", "kind": "integer", "min": 0"#,
                "F04",
            ),
            (
                first,
                r#""name": "first", "kind": "integer", "min": 2, "max": 1"#,
                "F04",
            ),
            (
                first,
                r#""name": "first", "kind": "integer", "min": 2, "max": 9007199254740993"#,
                "F04",
            ),
            (
                first,
                r#""name": "first", "kind": "integer", "min": 0, "max": 9, "not_below": "last""#,
                "F04",
            ),
            (last, r#""max": 604800, "not_below": "video""#, "F04"),
            (choice, "[]", "F04"),
            (choice, "[\"{threads}\"]", "F04"),
            (choice, "[\"\"]", "F04"),
            // F05: marks.
            ("{height}", "{width}", "F05"),
            ("{height}", "{height", "F05"),
            ("{height}", "{{height}}", "F05"),
            ("{height}", "720", "F05"),
            ("{height}", "{height+1}", "F05"),
            ("{height}", "{}{height}", "F05"),
            ("{threads}", "{threads+1}", "F05"),
            ("{first:06}", "{first:01}", "F05"),
            ("{first:06}", "{first:6}", "F05"),
            ("{first:06}", "{first:10}", "F05"),
            ("{first:06}", "{first:stem}", "F05"),
            ("{first:06}", "{first+2}", "F05"),
            ("{in}/{video}", "{video}", "F05"),
            ("{in}/{video}", "{in}{video}", "F05"),
            ("{in}/{video}", "{in}/x{video}", "F05"),
            ("{in}/{video}", "{in}/{video:06}", "F05"),
            // F06: contracts.
            ("\"as\": \"folder\"", "\"as\": \"zip\"", "F06"),
            (
                split,
                r#""by": "range", "first": "last", "last": "first""#,
                "F06",
            ),
            (split, r#""by": "range", "first": "first""#, "F06"),
            (
                split,
                r#""by": "range", "first": "video", "last": "last""#,
                "F06",
            ),
            (split, r#""by": "none", "first": "first""#, "F06"),
            (split, r#""by": "files", "input": "first""#, "F06"),
            (
                split,
                r#""by": "blocks", "input": "video", "mib": 0"#,
                "F06",
            ),
            (
                split,
                r#""by": "blocks", "input": "video", "mib": 1025"#,
                "F06",
            ),
            (split, r#""by": "pages""#, "F06"),
            ("\"files\": 1", "\"files\": 0", "F06"),
            ("\"files\": 1", "\"files\": 10001", "F06"),
            // And these are fine.
            ("{in}/{video}", "{in}/{video}[0]", "accepted"),
            ("\"files\": 1", "\"files\": \"range\"", "accepted"),
            (
                "true,",
                "true, \"cacheable\": true, \"comparator\": \"png-pixels-2\",",
                "accepted",
            ),
            (
                "true,",
                "true, \"requires_limits\": [\"cpu\", \"memory\", \"processes\"],",
                "accepted",
            ),
        ];
        for (from, to, wanted) in cases {
            assert!(VIDEO.contains(from), "{from}");
            let text = VIDEO.replacen(from, to, 1);
            assert_eq!(code(&text), *wanted, "{from} -> {to}");
        }
        let text = ZSTD.replace("\"files\": 1", "\"files\": 2");
        assert_eq!(code(&text), "F06");
        let text = ZSTD.replace("\"files\": 1", "\"files\": \"range\"");
        assert_eq!(code(&text), "F06");
        assert_eq!(code(""), "F01");
        assert_eq!(read(b"{\"format\": 1, \xff}").unwrap_err().code, "F01");
        let mut long = VIDEO.to_owned();
        long.extend(std::iter::repeat_n(' ', MAX_BYTES - VIDEO.len()));
        assert_eq!(code(&long), "accepted");
        assert_eq!(code(&format!("{long} ")), "F01");
        // No parameters, and a text that would be a whole argument.
        let start = VIDEO.find("\"params\": [").unwrap() + 11;
        let end = VIDEO.find("],\n  \"command\"").unwrap();
        let params = |list: &str, command: &str| {
            let (_, after) = VIDEO[end..].split_once("\"outputs\"").unwrap();
            let after = after.replace(split, r#""by": "none""#);
            let head = &VIDEO[..start];
            format!("{head}{list}], \"command\": [{command}], \"outputs\"{after}")
        };
        assert_eq!(code(&params("", "\"x\"")), "F04");
        let text = r#"{ "name": "tag", "kind": "text", "max": 8 }"#;
        assert_eq!(code(&params(text, "\"{tag}\"")), "F05");
        assert_eq!(code(&params(text, "\"{tag}x\"")), "F05");
        assert_eq!(code(&params(text, "\"--tag={tag}\"")), "accepted");
        assert_eq!(code(&params(text, "")), "F05");
    }

    /// A small generator, so no dependency is needed and a failure can be
    /// repeated from its printed seed.
    struct Random(u64);

    impl Random {
        fn below(&mut self, limit: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 % limit as u64) as usize
        }
    }

    /// T2: whatever the file has, an answer and never a panic; and what is
    /// accepted also builds without one.
    fn torture(seconds: u64) {
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |now| now.as_nanos() as u64 | 1);
        println!("seed {seed}");
        let mut random = Random(seed);
        let bits: [&[u8]; 12] = [
            b"{",
            b"}",
            b"[",
            b"\"",
            b",",
            b":",
            b"{in}",
            b"\\u0000",
            b"9999999999999999999",
            b"null",
            b"\"format\": 1,",
            b"+1}",
        ];
        let end = std::time::Instant::now() + std::time::Duration::from_secs(seconds);
        let (mut tried, mut accepted) = (0_u64, 0_u64);
        while std::time::Instant::now() < end {
            let base = [BLENDER, ZSTD, VIDEO, WEBP][random.below(4)];
            let mut bytes = base.as_bytes().to_vec();
            for _ in 0..=random.below(4) {
                let at = random.below(bytes.len());
                let to = (at + random.below(40)).min(bytes.len());
                match random.below(5) {
                    0 => bytes[at] = random.below(256) as u8,
                    1 => drop(bytes.drain(at..to)),
                    2 => {
                        let again = bytes[at..to].to_vec();
                        bytes.splice(at..at, again);
                    }
                    3 => {
                        let bit = bits[random.below(bits.len())];
                        bytes.splice(at..at, bit.iter().copied());
                    }
                    _ => bytes[at] = b"0123456789{}\"abc"[random.below(16)],
                }
                if bytes.is_empty() {
                    bytes.push(b'{');
                }
            }
            tried += 1;
            if let Ok(sheet) = read(&bytes) {
                accepted += 1;
                let _ = sheet.build(&values(&["a.blend", "1", "2"]), "/in", "/out");
                let _ = sheet.build(&values(&["a", "1"]), "/in", "/out");
                let _ = sheet.version_in("Blender 4\nffmpeg version 8");
            }
        }
        println!("{tried} tried, {accepted} accepted");
        assert!(tried > 100 && accepted > 0);
        let deep = "[".repeat(10_000);
        assert_eq!(code(&deep), "F01");
        let deep = format!("{{\"format\": 1, \"x\": {}}}", deep + &"]".repeat(10_000));
        assert!(["F01", "F02"].contains(&code(&deep)));
    }

    #[test]
    fn no_input_breaks_the_reader() {
        torture(2);
    }

    #[test]
    #[ignore = "ten minutes, by hand"]
    fn no_input_breaks_the_reader_for_long() {
        torture(600);
    }

    #[test]
    fn a_block_has_no_extension() {
        let with = r#""name": "block", "kind": "input", "ends_with": ".tar""#;
        let text = ZSTD.replace(r#""name": "block", "kind": "input""#, with);
        assert_eq!(read(text.as_bytes()).unwrap_err().code, "F06");
    }

    #[test]
    fn values_out_of_their_rules_are_refused() {
        let video = sheet(VIDEO);
        let good = ["v.mp4", "0", "59", "720"];
        assert!(video.build(&values(&good), "/in", "/out").is_ok());
        assert_eq!(
            video
                .build(&values(&good[..3]), "/in", "/out")
                .unwrap_err()
                .code,
            "F11"
        );
        let five = ["v.mp4", "0", "59", "720", "x"];
        assert!(video.build(&values(&five), "/in", "/out").is_err());
        let long = "a".repeat(129);
        for (at, bad) in [
            (0, ""),
            (0, "../x"),
            (0, "a/b"),
            (0, ".x"),
            (0, "-x"),
            (0, " a"),
            (0, "a "),
            (0, " "),
            (0, " .x"),
            (0, "- x"),
            (0, "a\tb"),
            (0, "a\u{a0}b"),
            (0, "%d.png"),
            (0, "x[0]"),
            (0, "{threads}"),
            (0, "a\n"),
            (0, long.as_str()),
            (1, ""),
            (1, "007"),
            (1, "00"),
            (1, "-1"),
            (1, "+1"),
            (1, "1.0"),
            (1, " 1"),
            (1, "60"),
            (2, "604801"),
            (2, "99999999999999999999999"),
            (3, "721"),
            (3, ""),
        ] {
            let mut list = good;
            list[at] = bad;
            let refused = video.build(&values(&list), "/in", "/out").unwrap_err();
            assert_eq!(refused.code, "F11", "{bad:?}");
        }
        // As files are called at home.
        let home = video.build(
            &values(&["mi vídeo, 2.mp4", "0", "0", "480"]),
            "/in",
            "/out",
        );
        assert!(home.is_err());
        let home = video
            .build(
                &values(&["mi  vídeo & más (2).mp4", "0", "0", "480"]),
                "/in",
                "/out",
            )
            .unwrap();
        assert!(
            home.args
                .contains(&"/in/mi  vídeo & más (2).mp4".to_owned())
        );
        assert_eq!(home.inputs, ["mi  vídeo & más (2).mp4"]);
        // But a text goes inside another argument.
        assert!(plain_text("a.b", 9) && !plain_text("a b", 9));
        // Accents are letters.
        assert!(
            video
                .build(&values(&["año_1.mp4", "0", "0", "480"]), "/in", "/out")
                .is_ok()
        );
        let blender = sheet(BLENDER);
        let build = |list: &[&str]| blender.build(&values(list), "/in", "/out");
        assert!(build(&["s.png", "1", "8"]).is_err());
        assert!(build(&["s.blend", "1", "10000"]).is_ok());
        // More files than a job may leave: said before the work, not after.
        assert!(build(&["s.blend", "1", "10001"]).is_err());
    }

    #[test]
    fn a_command_has_its_marks_filled_in() {
        let built = sheet(VIDEO)
            .build(&values(&["v.mp4", "60", "119", "720"]), "/in", "/out")
            .unwrap();
        assert_eq!(
            built.args,
            [
                "-loglevel",
                "error",
                "-ss",
                "60",
                "-to",
                "120",
                "-i",
                "/in/v.mp4",
                "-vf",
                "scale=-2:720",
                "-c:v",
                "libx264",
                "-threads",
                "{threads}",
                "/out/parte_000060.mp4"
            ]
        );
        assert_eq!((built.inputs, built.outputs), (values(&["v.mp4"]), 1));
        let built = sheet(WEBP)
            .build(&values(&["a.tar.png", "80"]), "/in", "/out")
            .unwrap();
        assert_eq!(built.args[3], "/out/a.tar.webp");
    }

    /// T3: the arguments are always as many, and a value only changes
    /// those with its own mark.
    #[test]
    fn a_value_only_changes_its_own_marks() {
        let mut random = Random(0x5eed);
        for text in [BLENDER, ZSTD, VIDEO, WEBP] {
            let sheet = sheet(text);
            let mut one = |param: &Param, low: u64| match &param.kind {
                Kind::Input { ends_with } => format!(
                    "f{}in{}",
                    random.below(1000),
                    ends_with.as_deref().unwrap_or("out.x")
                ),
                Kind::Integer { min, max, .. } => {
                    let min = (*min).max(low);
                    (min + random.below((max - min).min(5000) as usize + 1) as u64).to_string()
                }
                Kind::Choice { of } => of[random.below(of.len())].clone(),
                Kind::Text { .. } => "threads".to_owned(),
            };
            for _ in 0..500 {
                let list: Vec<String> = sheet
                    .params
                    .iter()
                    .map(|param| one(param, if param.name == "last" { 5000 } else { 0 }))
                    .collect();
                let before = sheet.build(&list, "/in", "/out").unwrap();
                assert_eq!(before.args.len(), sheet.command.len());
                for (at, param) in sheet.params.iter().enumerate() {
                    let mut other = list.clone();
                    other[at] = one(param, if param.name == "last" { 5000 } else { 0 });
                    let after = sheet.build(&other, "/in", "/out").unwrap();
                    for (index, mark) in sheet.command.iter().enumerate() {
                        if !mark.contains(&format!("{{{}", param.name)) {
                            assert_eq!(before.args[index], after.args[index], "{mark}");
                        }
                    }
                }
            }
        }
    }

    /// T4: a Worker with the sheet runs what the adapter would.
    #[test]
    fn the_blender_sheet_gives_the_adapter_s_command() {
        let built = sheet(BLENDER)
            .build(&values(&["s.blend", "1", "8"]), "/in", "/out")
            .unwrap();
        let mut adapter = values(&[crate::blender::THREADS_ARG, "{threads}"]);
        adapter.extend(crate::blender::render_args("s.blend", 1, 8, "/in", "/out"));
        assert_eq!(built.args, adapter);
        assert_eq!(built.outputs, 8);
        let said = "Blender 4.2.3 LTS\n\tbuild date: 2024-10-14\n";
        assert_eq!(
            sheet(BLENDER).version_in(said),
            crate::blender::parse_version(said)
        );
        assert_eq!(sheet(BLENDER).version_in("Blend\n"), None);
    }
}
