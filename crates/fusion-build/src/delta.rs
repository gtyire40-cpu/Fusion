//! Units of one build share most of their preprocessed source (the same
//! headers, again and again): a unit of Git is about 1.2 MB, 200 KB
//! compressed alone, but 15-30 KB compressed against another unit of the
//! same build. Over a Wi-Fi that is most of the time a unit takes.
//!
//! The sender marks a unit to keep ([`Packed::keep`]); the receiver keeps
//! its source ([`Bases`]). Once the sender knows it arrived
//! ([`Sender::arrived`]), the next units are compressed with that source as
//! a reference (zstd's reference prefix), and say which one
//! ([`Packed::base`]). A receiver that does not have it refuses the unit
//! with [`UNKNOWN_BASE`]; the sender then forgets it ([`Sender::forget`])
//! and sends the unit alone.

use std::{
    collections::{HashMap, VecDeque},
    io::{self, Read, Write},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU8, Ordering},
    },
    time::{Duration, Instant},
};

use sha2::{Digest, Sha256};

/// Largest source kept as a reference (each receiver keeps [`KEPT`]).
pub const MAX_BASE_BYTES: usize = 8 << 20;
/// Largest source compressed against a reference.
const MAX_DELTA_SOURCE: usize = 64 << 20;
/// References a receiver keeps per sender: twice the [`MAX_SLOTS`] of a
/// sender (each uses one and may be sending the next).
const KEPT: usize = 8;
/// Kinds of units a sender keeps a reference for (compiler, C or C++).
const MAX_SLOTS: usize = 4;
/// Largest window: the reference and the unit must fit in it. zstd's
/// default limit for decoders, so nothing larger is ever accepted.
const WINDOW_LOG_MAX: u32 = 27;
/// A kept unit whose arrival was never confirmed (it failed, or its client
/// went away) stops blocking a new one after this.
const PENDING_FOR: Duration = Duration::from_secs(30);
/// Compressed against its reference, a unit larger than 1/POOR of its
/// source no longer resembles it: it becomes the next reference.
const POOR: usize = 10;

/// Compressed against its reference, a unit larger than this brings enough
/// new files to grow the reference ([`Sender::pack_grown`]).
const GROW_AFTER: usize = 32 << 10;

/// The level units are compressed at against a reference: with long
/// distance matching, level 1 finds the reference about as well as higher
/// levels for a third less time (measured on units of Git: 128 KB against
/// 116 KB at level 3, from 2.8 MB).
pub const LEVEL: i32 = 1;

/// Start of the refusal of a unit whose reference the receiver lacks.
pub const UNKNOWN_BASE: &str = "unknown reference unit";

/// Response header in which the Master says how fast the units of a node
/// reach it, in bytes per second ([`Throughput`]): the node decides with
/// it whether compressing against a reference pays.
pub const LINK_HEADER: &str = "fusion-link-bytes-per-second";
/// Time with units arriving per sample of the speed.
const SAMPLE_SECONDS: f64 = 0.2;
/// Bytes received per sample of the speed, if that comes first: on a fast
/// link units arrive in no time, and waiting for [`SAMPLE_SECONDS`] of it
/// would leave the link unmeasured for whole builds.
const SAMPLE_BYTES: f64 = 16.0 * 1024.0 * 1024.0;
/// Shortest busy time a sample divides by (a link this fast is fast
/// enough for any decision).
const MIN_BUSY: f64 = 0.001;

/// How fast a link carries units: the bytes received over the time at
/// least one unit was arriving. Many units share the link at once, so one
/// unit's bytes over its own time would count the link many times slower
/// than it is; and only the arrival counts, not what the receiver does
/// with a unit afterwards (on a busy machine, that would look like a slow
/// link).
#[derive(Debug, Default)]
pub struct Throughput {
    /// Bytes per second (moving average).
    bandwidth: Option<f64>,
    /// Units arriving now.
    in_transit: usize,
    /// Last time `in_transit` changed.
    last: Option<Instant>,
    /// Seconds with a unit arriving, and bytes received, since the last
    /// sample.
    busy: f64,
    taken: f64,
    /// The last sample, if it was under half the speed: one more like it
    /// and the speed drops to the better of the two.
    slow: Option<f64>,
}

impl Throughput {
    /// Bytes per second, once measured.
    pub fn bandwidth(&self) -> Option<f64> {
        self.bandwidth
    }

    /// Counts the time since the last change if a unit was arriving.
    fn advance(&mut self, now: Instant) {
        if let (Some(last), true) = (self.last, self.in_transit > 0) {
            self.busy += now.saturating_duration_since(last).as_secs_f64();
        }
        self.last = Some(now);
    }

    /// A unit starts arriving.
    pub fn arriving(&mut self, now: Instant) {
        self.advance(now);
        self.in_transit += 1;
    }

    /// A unit has arrived: `bytes` (0 if it failed).
    pub fn arrived(&mut self, bytes: usize, now: Instant) {
        self.advance(now);
        self.in_transit = self.in_transit.saturating_sub(1);
        self.taken += bytes as f64;
        // When the link empties the count is exact (every byte of the time
        // counted has been received); a link never empty is sampled anyway.
        let due = (self.in_transit == 0
            && (self.busy >= SAMPLE_SECONDS || self.taken >= SAMPLE_BYTES))
            || self.busy >= 5.0 * SAMPLE_SECONDS;
        if due && self.taken > 0.0 {
            let sample = self.taken / self.busy.max(MIN_BUSY);
            // Down fast, up slowly: a link that got much slower (the cable
            // unplugged, a worse Wi-Fi) must be seen before many units
            // queue on it, so two slow samples in a row are taken as they
            // are (the better of them); one alone is a peak of delay, as a
            // Wi-Fi has many, and only counts in the average. A faster link
            // costs little to trust late.
            self.bandwidth = Some(match (self.bandwidth, self.slow.take()) {
                (None, _) => sample,
                (Some(old), _) if sample >= old / 2.0 => old * 0.8 + sample * 0.2,
                (Some(_), Some(earlier)) => sample.max(earlier),
                (Some(old), None) => {
                    self.slow = Some(sample);
                    old * 0.8 + sample * 0.2
                }
            });
            self.busy = 0.0;
            self.taken = 0.0;
        }
    }
}

/// What identifies a source as a reference: its SHA-256.
pub fn source_id(raw: &[u8]) -> String {
    crate::compiler::hex(&Sha256::digest(raw))
}

fn window_log(total: usize) -> u32 {
    let bits = usize::BITS - total.max(2).saturating_sub(1).leading_zeros();
    bits.clamp(10, WINDOW_LOG_MAX)
}

/// Compresses `raw`, against `base` if given.
pub fn compress(raw: &[u8], base: Option<&[u8]>, level: i32) -> io::Result<Vec<u8>> {
    let Some(base) = base else {
        return zstd::encode_all(raw, level);
    };
    use zstd::stream::raw::CParameter;
    let mut encoder = zstd::stream::write::Encoder::with_ref_prefix(Vec::new(), level, base)?;
    // The whole reference must stay reachable (as `zstd --patch-from`).
    encoder.set_parameter(CParameter::WindowLog(window_log(base.len() + raw.len())))?;
    encoder.set_parameter(CParameter::EnableLongDistanceMatching(true))?;
    encoder.set_pledged_src_size(Some(raw.len() as u64))?;
    encoder.write_all(raw)?;
    encoder.finish()
}

/// Decompresses a unit of `size` bytes (against `base` if it was
/// compressed so); anything else is an error.
pub fn decompress(data: &[u8], base: Option<&[u8]>, size: u64) -> Result<Vec<u8>, String> {
    let decoder = match base {
        Some(base) => zstd::stream::read::Decoder::with_ref_prefix(data, base),
        None => zstd::stream::read::Decoder::with_buffer(data),
    };
    let mut decoder = decoder.map_err(|error| format!("decompressing the unit: {error}"))?;
    decoder
        .window_log_max(WINDOW_LOG_MAX)
        .map_err(|error| format!("decompressing the unit: {error}"))?;
    let mut source = Vec::new();
    decoder
        .take(size.saturating_add(1))
        .read_to_end(&mut source)
        .map_err(|error| format!("decompressing the unit: {error}"))?;
    if source.len() as u64 != size {
        return Err(fusion_i18n::t!(
            "the unit does not have the announced size",
            "la unidad no tiene el tamaño anunciado"
        ));
    }
    Ok(source)
}

/// The references a receiver keeps from one sender.
#[derive(Default)]
pub struct Bases {
    kept: Mutex<VecDeque<(String, Arc<Vec<u8>>)>>,
    /// 0: no unit opened against a reference yet; 1: one was; 2: said.
    referenced: AtomicU8,
}

impl Bases {
    /// The source of a unit received as `data`: against the reference
    /// `base` (empty: none), kept as one if `keep`.
    pub fn open(&self, data: &[u8], size: u64, base: &str, keep: bool) -> Result<Vec<u8>, String> {
        let reference =
            if base.is_empty() {
                None
            } else {
                let kept = self.kept.lock().expect("bases lock");
                let found = kept
                    .iter()
                    .find(|(id, _)| id == base)
                    .map(|(_, raw)| Arc::clone(raw));
                Some(found.ok_or_else(|| {
                    format!("{UNKNOWN_BASE} (this machine restarted or forgot it)")
                })?)
            };
        let source = decompress(data, reference.as_deref().map(Vec::as_slice), size)?;
        if reference.is_some() {
            let _ = self
                .referenced
                .compare_exchange(0, 1, Ordering::Relaxed, Ordering::Relaxed);
        }
        if keep && source.len() <= MAX_BASE_BYTES {
            let id = source_id(&source);
            let mut kept = self.kept.lock().expect("bases lock");
            if !kept.iter().any(|(kept_id, _)| *kept_id == id) {
                kept.push_back((id, Arc::new(source.clone())));
                while kept.len() > KEPT {
                    kept.pop_front();
                }
            }
        }
        Ok(source)
    }
}

impl Bases {
    /// True once: after the first unit opened against a reference.
    pub fn first_reference(&self) -> bool {
        self.referenced
            .compare_exchange(1, 2, Ordering::Relaxed, Ordering::Relaxed)
            .is_ok()
    }
}

/// See [`Sender::pack_grown`].
pub type Grow = fn(&[u8], &[u8]) -> Option<Vec<u8>>;

/// A unit ready to send.
#[derive(Debug)]
pub struct Packed {
    pub data: Vec<u8>,
    /// The reference it was compressed against (empty: none).
    pub base: String,
    /// Set when the receiver must keep it: its id, for [`Sender::arrived`].
    pub keep: Option<String>,
    /// What was compressed, when `grow` replaced the unit
    /// ([`Sender::pack_grown`]).
    pub raw: Option<Vec<u8>>,
}

#[derive(Default)]
struct Slot {
    current: Option<(String, Arc<Vec<u8>>)>,
    pending: Option<(String, Arc<Vec<u8>>, Instant)>,
    used: u64,
}

/// What a sender knows its receiver keeps, per kind of unit (`slot`).
#[derive(Default)]
pub struct Sender {
    slots: Mutex<(HashMap<String, Slot>, u64)>,
    said: AtomicBool,
}

impl Sender {
    /// Compresses `raw` for the receiver, against the reference of `slot`
    /// that the receiver has; marks it as the next reference if there is
    /// none yet or it no longer resembles this unit.
    pub fn pack(&self, slot: &str, raw: &[u8], level: i32) -> io::Result<Packed> {
        self.pack_grown(slot, raw, level, None)
    }

    /// [`Sender::pack`], with `grow` choosing the next reference instead of
    /// the [`POOR`] rule: given the unit and the current reference, it
    /// returns what to send in place of the unit when the unit brings
    /// something new, made so that the receiver keeps more than the unit
    /// alone (part 4g trees: the files already sent travel once).
    /// [`Packed::raw`] then holds what was sent.
    pub fn pack_grown(
        &self,
        slot: &str,
        raw: &[u8],
        level: i32,
        grow: Option<Grow>,
    ) -> io::Result<Packed> {
        let reference = if raw.len() <= MAX_DELTA_SOURCE {
            let mut slots = self.slots.lock().expect("slots lock");
            let (slots, clock) = &mut *slots;
            *clock += 1;
            let now = *clock;
            slots.get_mut(slot).and_then(|slot| {
                slot.used = now;
                slot.current.clone()
            })
        } else {
            None
        };
        let base = reference.as_ref().map(|(_, base)| base.as_slice());
        let mut data = compress(raw, base, level)?;
        // Grown only when the unit brings much the reference lacks (its
        // own source alone is always new).
        let grown = match (grow, base) {
            (Some(grow), Some(base)) if data.len() > GROW_AFTER && self.free(slot) => {
                grow(raw, base).filter(|grown| grown.len() <= MAX_BASE_BYTES)
            }
            _ => None,
        };
        if let Some(grown) = &grown {
            data = compress(grown, base, level)?;
        }
        let raw = grown.as_deref().unwrap_or(raw);
        let poor = match (grow, &reference) {
            (Some(_), Some(_)) => grown.is_some(),
            _ => reference.is_none() || data.len().saturating_mul(POOR) > raw.len(),
        };
        let mut keep = None;
        if poor && raw.len() <= MAX_BASE_BYTES {
            let id = source_id(raw);
            let mut slots = self.slots.lock().expect("slots lock");
            let (slots, clock) = &mut *slots;
            if !slots.contains_key(slot) && slots.len() >= MAX_SLOTS {
                // The kind used longest ago gives way.
                if let Some(oldest) = slots
                    .iter()
                    .min_by_key(|(_, slot)| slot.used)
                    .map(|(key, _)| key.clone())
                {
                    slots.remove(&oldest);
                }
            }
            let entry = slots.entry(slot.to_owned()).or_default();
            entry.used = *clock;
            let free = entry
                .pending
                .as_ref()
                .is_none_or(|(_, _, since)| since.elapsed() > PENDING_FOR);
            if free {
                entry.pending = Some((id.clone(), Arc::new(raw.to_vec()), Instant::now()));
                keep = Some(id);
            }
        }
        Ok(Packed {
            data,
            base: reference.map(|(id, _)| id).unwrap_or_default(),
            keep,
            raw: grown,
        })
    }

    /// No kept unit of `slot` waiting to be confirmed.
    fn free(&self, slot: &str) -> bool {
        let slots = self.slots.lock().expect("slots lock");
        slots.0.get(slot).is_none_or(|slot| {
            slot.pending
                .as_ref()
                .is_none_or(|(_, _, since)| since.elapsed() > PENDING_FOR)
        })
    }

    /// The unit kept as `id` reached the receiver: the next units of
    /// `slot` refer to it.
    pub fn arrived(&self, slot: &str, id: &str) {
        let mut slots = self.slots.lock().expect("slots lock");
        if let Some(slot) = slots.0.get_mut(slot) {
            if slot
                .pending
                .as_ref()
                .is_some_and(|(pending, _, _)| pending == id)
            {
                if let Some((id, raw, _)) = slot.pending.take() {
                    slot.current = Some((id, raw));
                }
            }
        }
    }

    /// True once: the first time a unit sent against a reference was
    /// opened by the receiver (for a message that says it works).
    pub fn first_success(&self) -> bool {
        !self.said.swap(true, Ordering::Relaxed)
    }

    /// The receiver lacks the reference of `slot`: start over.
    pub fn forget(&self, slot: &str) {
        self.slots.lock().expect("slots lock").0.remove(slot);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tree_grows_the_reference_only_with_many_new_files() {
        use crate::tree::{Tree, grow};
        // Bytes that do not compress: a header the reference lacks.
        let noise = |seed: u64, len: usize| -> Vec<u8> {
            let mut state = seed;
            (0..len)
                .map(|_| {
                    state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
                    (state >> 33) as u8
                })
                .collect()
        };
        let tree = |files: Vec<(&str, Vec<u8>)>| {
            Tree {
                cwd: "/src".to_owned(),
                dirs: vec![],
                files: files.into_iter().map(|(p, c)| (p.to_owned(), c)).collect(),
            }
            .encode()
        };
        let headers = noise(1, 200_000);
        let sender = Sender::default();
        let receiver = Bases::default();
        let send = |raw: &[u8]| {
            let packed = sender.pack_grown("gcc", raw, 1, Some(grow)).expect("pack");
            let sent = packed.raw.clone().unwrap_or_else(|| raw.to_vec());
            let opened = receiver
                .open(
                    &packed.data,
                    sent.len() as u64,
                    &packed.base,
                    packed.keep.is_some(),
                )
                .expect("open");
            assert_eq!(
                Tree::decode(&opened).expect("tree"),
                Tree::decode(raw).expect("tree")
            );
            if let Some(id) = &packed.keep {
                sender.arrived("gcc", id);
            }
            packed
        };
        assert!(
            send(&tree(vec![
                ("/src/a.c", b"a".to_vec()),
                ("/inc/x.h", headers.clone())
            ]))
            .keep
            .is_some()
        );
        // A new source only: against the reference, not grown.
        let small = send(&tree(vec![
            ("/src/b.c", noise(2, 2_000)),
            ("/inc/x.h", headers.clone()),
        ]));
        assert!(
            small.keep.is_none() && small.data.len() < 8_000,
            "{}",
            small.data.len()
        );
        // A large new header: grown, and the next unit with it is small.
        let other = noise(3, 100_000);
        let grown = send(&tree(vec![
            ("/src/c.c", b"c".to_vec()),
            ("/inc/y.h", other.clone()),
        ]));
        assert!(grown.keep.is_some() && grown.raw.is_some());
        let both = send(&tree(vec![
            ("/src/d.c", b"d".to_vec()),
            ("/inc/x.h", headers),
            ("/inc/y.h", other),
        ]));
        assert!(
            both.keep.is_none() && both.data.len() < 4_000,
            "{}",
            both.data.len()
        );
    }

    /// A unit as a build makes them: the same long header part, then its
    /// own code.
    fn unit(own: &str) -> Vec<u8> {
        let mut source = String::new();
        for i in 0..20_000 {
            source.push_str(&format!(
                "extern int header_function_{i}(const char *name, unsigned long size);\n"
            ));
        }
        for i in 0..400 {
            source.push_str(&format!(
                "int {own}_{i}(void) {{ return {i} * {}; }}\n",
                own.len()
            ));
        }
        source.into_bytes()
    }

    #[test]
    fn units_go_against_the_first_one_once_it_arrived() {
        let sender = Sender::default();
        let receiver = Bases::default();
        let first = unit("first");
        // Nothing kept yet: alone, and kept.
        let packed = sender.pack("gcc", &first, 3).expect("pack");
        assert!(packed.base.is_empty());
        let id = packed.keep.clone().expect("kept");
        let alone = packed.data.len();
        let opened = receiver
            .open(&packed.data, first.len() as u64, &packed.base, true)
            .expect("open");
        assert_eq!(opened, first);
        // Until it arrives, the next ones go alone, and not kept (one at
        // a time).
        let second = unit("second");
        let packed = sender.pack("gcc", &second, 3).expect("pack");
        assert!(
            packed.base.is_empty() && packed.keep.is_none(),
            "{packed:?}"
        );
        sender.arrived("gcc", &id);
        // Then against it: far smaller, and the same source on arrival.
        let packed = sender.pack("gcc", &second, 3).expect("pack");
        assert_eq!(packed.base, id);
        assert!(packed.keep.is_none());
        assert!(
            packed.data.len() * 10 < alone,
            "{} against the first, {alone} alone",
            packed.data.len()
        );
        let opened = receiver
            .open(&packed.data, second.len() as u64, &packed.base, false)
            .expect("open");
        assert_eq!(opened, second);
    }

    #[test]
    fn a_receiver_without_the_reference_refuses_and_the_sender_starts_over() {
        let sender = Sender::default();
        let first = unit("first");
        let id = sender
            .pack("gcc", &first, 3)
            .expect("pack")
            .keep
            .expect("kept");
        sender.arrived("gcc", &id);
        let second = unit("second");
        let packed = sender.pack("gcc", &second, 3).expect("pack");
        // A receiver that restarted.
        let error = Bases::default()
            .open(&packed.data, second.len() as u64, &packed.base, false)
            .expect_err("unknown");
        assert!(error.starts_with(UNKNOWN_BASE), "{error}");
        sender.forget("gcc");
        let packed = sender.pack("gcc", &second, 3).expect("pack");
        assert!(packed.base.is_empty());
        assert!(packed.keep.is_some());
    }

    #[test]
    fn a_wrong_size_or_reference_is_an_error_not_a_wrong_source() {
        let first = unit("first");
        let second = unit("second");
        let data = compress(&second, Some(&first), 3).expect("compress");
        assert_eq!(
            decompress(&data, Some(&first), second.len() as u64).expect("same"),
            second
        );
        assert!(decompress(&data, Some(&first), second.len() as u64 - 1).is_err());
        assert!(decompress(&data, Some(&first), second.len() as u64 + 1).is_err());
        // The wrong reference never yields a plausible source silently.
        match decompress(&data, Some(&second), second.len() as u64) {
            Err(_) => {}
            Ok(source) => assert_ne!(source, second),
        }
        // Units of older senders: compressed alone.
        let alone = zstd::encode_all(&second[..], 1).expect("compress");
        assert_eq!(
            decompress(&alone, None, second.len() as u64).expect("alone"),
            second
        );
    }

    #[test]
    fn a_unit_unlike_the_reference_becomes_the_next_one() {
        let sender = Sender::default();
        let first = unit("first");
        let id = sender
            .pack("gcc", &first, 3)
            .expect("pack")
            .keep
            .expect("kept");
        sender.arrived("gcc", &id);
        // Nothing in common with the first, and compressing like real code
        // does alone (to well over a tenth).
        let mut state = 0x2545_f491_4f6c_dd1d_u64;
        let other: Vec<u8> = (0..100_000)
            .flat_map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                format!("long v{:x};\n", state).into_bytes()
            })
            .collect();
        let packed = sender.pack("gcc", &other, 3).expect("pack");
        assert_eq!(packed.base, id, "still sent against what the receiver has");
        let next = packed.keep.expect("the next reference");
        sender.arrived("gcc", &next);
        assert_eq!(sender.pack("gcc", &other, 3).expect("pack").base, next);
    }

    #[test]
    fn receivers_keep_a_bounded_number_of_references() {
        let receiver = Bases::default();
        let mut ids = Vec::new();
        for i in 0..KEPT + 2 {
            let source = unit(&format!("u{i}"));
            let data = compress(&source, None, 1).expect("compress");
            receiver
                .open(&data, source.len() as u64, "", true)
                .expect("open");
            ids.push(source_id(&source));
        }
        let kept = receiver.kept.lock().expect("bases lock");
        assert_eq!(kept.len(), KEPT);
        assert!(kept.iter().all(|(id, _)| *id != ids[0] && *id != ids[1]));
    }

    #[test]
    fn the_speed_of_a_link_counts_the_units_that_share_it() {
        // A cable: 16 units of 640 KB arriving together, all received
        // 50 ms later: 205 MB/s, not the 12.8 MB/s of one unit over its
        // own time.
        let mut link = Throughput::default();
        let start = Instant::now();
        for round in 0..8 {
            let at = start + Duration::from_millis(50 * round);
            for _ in 0..16 {
                link.arriving(at);
            }
            for _ in 0..16 {
                link.arrived(640_000, at + Duration::from_millis(50));
            }
        }
        let bandwidth = link.bandwidth().expect("measured");
        assert!(
            (190e6..220e6).contains(&bandwidth),
            "{bandwidth} bytes per second"
        );
        // Idle time between units does not count.
        let mut idle = Throughput::default();
        for round in 0..8 {
            let at = start + Duration::from_secs(round);
            idle.arriving(at);
            idle.arrived(1_000_000, at + Duration::from_millis(100));
        }
        let bandwidth = idle.bandwidth().expect("measured");
        assert!((9e6..11e6).contains(&bandwidth), "{bandwidth}");
        // One peak of delay (333 KB/s) between fast samples only counts in
        // the average: the link is still taken as fast.
        let peak = start + Duration::from_secs(20);
        idle.arriving(peak);
        idle.arrived(100_000, peak + Duration::from_millis(300));
        let bandwidth = idle.bandwidth().expect("measured");
        assert!((7.5e6..8.5e6).contains(&bandwidth), "{bandwidth}");
        let fast = peak + Duration::from_secs(1);
        idle.arriving(fast);
        idle.arrived(2_500_000, fast + Duration::from_millis(250));
        // The cable is unplugged: two samples of a bad Wi-Fi in a row
        // (400 and 333 KB/s) are taken as they are, the better of them, not
        // averaged with the cable's speed for many samples.
        let later = start + Duration::from_secs(30);
        idle.arriving(later);
        idle.arrived(120_000, later + Duration::from_millis(300));
        let later = later + Duration::from_secs(1);
        idle.arriving(later);
        idle.arrived(100_000, later + Duration::from_millis(300));
        let bandwidth = idle.bandwidth().expect("measured");
        assert!((3.9e5..4.1e5).contains(&bandwidth), "{bandwidth}");
        // Back on the cable: trusted step by step.
        let back = later + Duration::from_secs(1);
        idle.arriving(back);
        idle.arrived(2_500_000, back + Duration::from_millis(250));
        let bandwidth = idle.bandwidth().expect("measured");
        assert!((2.2e6..2.5e6).contains(&bandwidth), "{bandwidth}");
        // A link so fast that units arrive in no time: measured anyway,
        // after enough bytes, as very fast.
        let mut instant = Throughput::default();
        for round in 0..40 {
            let at = start + Duration::from_millis(10 * round);
            instant.arriving(at);
            instant.arrived(640_000, at);
        }
        let bandwidth = instant.bandwidth().expect("measured");
        assert!(bandwidth > 1e9, "{bandwidth}");
    }
}
