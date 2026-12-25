//! Protocol version negotiation between Worker and Master (D1).
//!
//! Each side speaks a range of protocol versions. When a Worker registers it
//! sends its range; the Master picks the highest version both speak and
//! returns it. Without a common version the Master refuses the Worker with a
//! message that says which machine to update.
//!
//! Compatibility with binaries from before the negotiation:
//! - The legacy `protocol_version` string carries the lowest version the
//!   Worker speaks. Old Masters only accept `"2"`, so a Worker that still
//!   speaks version 2 keeps working with them.
//! - An old Worker sends only that string (`"2"`) and no range: it is read as
//!   the range 2–2.
//! - An old Master returns no negotiated version (0): a Worker reads it as 2,
//!   the only version such a Master accepts.
//!
//! Version history:
//! - 2: everything up to Phase 3.5 (registration, heartbeats, resources, job
//!   channel with limits and requirements, code pairing).
//! - 3: compilation units (Phase 4b): `CompileSupport` in the registration,
//!   `CompileUnit` jobs with their object file in the result, and
//!   `GetToolchain`. Units are only sent to nodes that negotiated 3.
//! - 4: jobs survive a short disconnection. The Worker keeps running them
//!   and, when it reconnects, opens the job channel with `JobResume` (the
//!   jobs it still has or finished meanwhile); the Master waits for it
//!   instead of interrupting them at once.
//! - 5: units compressed against an earlier unit (`source_base`,
//!   `keep_as_base`): most of a unit is the same headers as the last one.
//!   Only sent to a Worker, or from a Worker's relay, that negotiated 5.
//! - 6: job output resent with offsets after a reconnection (R6).
//! - 7: job files (Alfa 1a): `JobSubmit.inputs`, `JobComplete.outputs`,
//!   `GetArtifact` and `PutArtifact`. Jobs with files are only sent to
//!   Workers that negotiated 7.
//! - 8: private networks (Alfa 1b): `JobSubmit.run_id` and `net_address`,
//!   and `PeerLink`. Jobs in a network are only sent to Workers that
//!   negotiated 8.

use std::{fmt, ops::RangeInclusive};

/// The protocol of binaries before the negotiation; the oldest supported.
pub const LEGACY_PROTOCOL: u32 = 2;
/// Lowest version this build speaks.
pub const MIN_PROTOCOL: u32 = 2;
/// Highest version this build speaks.
pub const MAX_PROTOCOL: u32 = 9;
/// First version with compilation units.
pub const COMPILE_UNITS: u32 = 3;
/// First version where jobs survive a short disconnection.
pub const RESUMABLE_JOBS: u32 = 4;
/// First version with units compressed against earlier ones.
pub const SOURCE_BASES: u32 = 5;
/// First version where a Worker sends the output it kept again after a
/// reconnection, with offsets, and the Master stores only what it lacks.
pub const OUTPUT_OFFSETS: u32 = 6;
/// First version with job files (Alfa 1a): inputs, results and their
/// transfers.
pub const ARTIFACTS: u32 = 7;
/// First version with private networks between the jobs of a run.
pub const NETWORKS: u32 = 8;
/// First version where each sending of a job has an id of its own (S3-0),
/// so that what a Worker says of an earlier one is not taken for this one's.
pub const ATTEMPTS: u32 = 9;
/// Largest gRPC message: compilation units and objects can be large.
pub const MAX_MESSAGE_BYTES: usize = 256 << 20;
/// Fusion version of this build, shown when versions do not match.
pub const SOFTWARE_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Characters that draw nothing or turn the text around: never in a name
/// that is shown.
pub fn invisible(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}')
}

/// The id of a menu entry, as a Worker sends it and a Master takes it: its
/// file's name without .desktop. Steam's games have spaces and apostrophes
/// in theirs ("Garry's Mod"). One line, and never a path.
pub fn valid_app_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id.trim() == id
        && !id.chars().any(|c| c == '/' || invisible(c))
}

/// The versions this build speaks.
pub fn supported() -> RangeInclusive<u32> {
    MIN_PROTOCOL..=MAX_PROTOCOL
}

/// The range a Worker announced in `NodeRegister`. `None` when the
/// announcement is invalid.
pub fn worker_range(legacy: &str, min: u32, max: u32) -> Option<RangeInclusive<u32>> {
    match (min, max) {
        // An old Worker: only the legacy string.
        (0, 0) => (legacy.trim() == LEGACY_PROTOCOL.to_string())
            .then_some(LEGACY_PROTOCOL..=LEGACY_PROTOCOL),
        (min, max) if min == 0 || min > max => None,
        (min, max) => Some(min..=max),
    }
}

/// The two sides have no version in common.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mismatch {
    pub worker: RangeInclusive<u32>,
    pub master: RangeInclusive<u32>,
    /// Fusion version of the other side, when it sent one.
    pub worker_software: Option<String>,
    pub master_software: Option<String>,
}

impl Mismatch {
    /// Whether the Worker (rather than the Master) is the one to update.
    pub fn worker_is_older(&self) -> bool {
        self.worker.end() < self.master.start()
    }
}

fn describe(range: &RangeInclusive<u32>) -> String {
    if range.start() == range.end() {
        format!("protocol {}", range.start())
    } else {
        format!("protocols {}-{}", range.start(), range.end())
    }
}

fn software(version: &Option<String>) -> String {
    version
        .as_deref()
        .filter(|version| !version.is_empty())
        .map_or_else(String::new, |version| format!(" (Fusion {version})"))
}

impl fmt::Display for Mismatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "incompatible Fusion versions: the Worker{} speaks {} and the Master{} speaks {}; \
             update the {} to the same Fusion version as the {}",
            software(&self.worker_software),
            describe(&self.worker),
            software(&self.master_software),
            describe(&self.master),
            if self.worker_is_older() {
                "Worker"
            } else {
                "Master"
            },
            if self.worker_is_older() {
                "Master"
            } else {
                "Worker"
            },
        )
    }
}

impl std::error::Error for Mismatch {}

/// The highest version in both ranges.
pub fn negotiate(worker: &RangeInclusive<u32>, master: &RangeInclusive<u32>) -> Option<u32> {
    let highest = (*worker.end()).min(*master.end());
    let lowest = (*worker.start()).max(*master.start());
    (highest >= lowest).then_some(highest)
}

/// What the Worker makes of the Master's answer: the negotiated version, or
/// the mismatch when the Master chose something this Worker cannot speak.
/// An old Master answers 0 and only accepts the legacy version.
pub fn accept_master_choice(
    worker: &RangeInclusive<u32>,
    chosen: u32,
    master_software: &str,
) -> Result<u32, Mismatch> {
    let chosen = if chosen == 0 { LEGACY_PROTOCOL } else { chosen };
    if worker.contains(&chosen) {
        Ok(chosen)
    } else {
        Err(Mismatch {
            worker: worker.clone(),
            master: chosen..=chosen,
            worker_software: Some(SOFTWARE_VERSION.to_owned()),
            master_software: Some(master_software.to_owned()).filter(|v| !v.is_empty()),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_highest_common_version_is_chosen() {
        assert_eq!(negotiate(&(2..=2), &(2..=2)), Some(2));
        assert_eq!(negotiate(&(2..=4), &(2..=3)), Some(3));
        assert_eq!(negotiate(&(3..=3), &(2..=5)), Some(3));
        assert_eq!(negotiate(&(2..=3), &(3..=4)), Some(3));
        assert_eq!(negotiate(&(2..=2), &(3..=4)), None);
        assert_eq!(negotiate(&(4..=5), &(2..=3)), None);
    }

    #[test]
    fn workers_from_before_the_negotiation_are_read_as_version_2() {
        assert_eq!(worker_range("2", 0, 0), Some(2..=2));
        assert_eq!(worker_range(" 2 ", 0, 0), Some(2..=2));
        // Anything else without a range is not a Fusion Worker we know.
        assert_eq!(worker_range("1", 0, 0), None);
        assert_eq!(worker_range("", 0, 0), None);
        assert_eq!(worker_range("3", 0, 0), None);
    }

    #[test]
    fn announced_ranges_are_checked() {
        assert_eq!(worker_range("2", 2, 3), Some(2..=3));
        // The legacy string does not matter once a range is sent.
        assert_eq!(worker_range("3", 3, 4), Some(3..=4));
        assert_eq!(worker_range("2", 3, 2), None);
        assert_eq!(worker_range("2", 0, 3), None);
    }

    #[test]
    fn this_build_still_talks_to_binaries_from_before_the_negotiation() {
        // The legacy string sent is MIN_PROTOCOL: old Masters only accept 2.
        assert!(supported().contains(&LEGACY_PROTOCOL));
        assert_eq!(MIN_PROTOCOL, LEGACY_PROTOCOL);
        // An old Worker negotiates with this Master.
        let old_worker = worker_range("2", 0, 0).expect("old Worker");
        assert_eq!(negotiate(&old_worker, &supported()), Some(LEGACY_PROTOCOL));
        // An old Master's answer (no version) is accepted by this Worker.
        assert_eq!(
            accept_master_choice(&supported(), 0, ""),
            Ok(LEGACY_PROTOCOL)
        );
    }

    #[test]
    fn a_worker_refuses_a_version_it_does_not_speak() {
        let mismatch = accept_master_choice(&(3..=4), 0, "").unwrap_err();
        assert!(!mismatch.worker_is_older());
        let mismatch = accept_master_choice(&(2..=2), 5, "0.9.0").unwrap_err();
        assert_eq!(mismatch.master, 5..=5);
        assert!(mismatch.to_string().contains("Fusion 0.9.0"), "{mismatch}");
        assert_eq!(accept_master_choice(&(2..=3), 3, "x"), Ok(3));
    }

    #[test]
    fn the_message_says_which_machine_to_update() {
        let older_worker = Mismatch {
            worker: 2..=2,
            master: 3..=4,
            worker_software: Some("0.1.0".to_owned()),
            master_software: Some("0.3.0".to_owned()),
        };
        let text = older_worker.to_string();
        assert!(
            text.contains("Worker (Fusion 0.1.0) speaks protocol 2"),
            "{text}"
        );
        assert!(
            text.contains("Master (Fusion 0.3.0) speaks protocols 3-4"),
            "{text}"
        );
        assert!(text.contains("update the Worker"), "{text}");

        let older_master = Mismatch {
            worker: 3..=3,
            master: 2..=2,
            worker_software: None,
            master_software: None,
        };
        let text = older_master.to_string();
        assert!(text.contains("the Worker speaks protocol 3"), "{text}");
        assert!(text.contains("update the Master"), "{text}");
    }
}
