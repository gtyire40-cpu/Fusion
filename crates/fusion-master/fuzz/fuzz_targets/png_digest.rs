//! Blocks 3 and 4: png-pixels-1 and -2 must never panic, hang or use more
//! memory than their budget, whatever bytes a Worker sends as a PNG result.
#![no_main]

use fusion_master::png_pixels::{NAME_2, digest, digest_as};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let first = digest(data);
    let second = digest_as(NAME_2, data);
    // Both read the same files whole: only text decides between them.
    assert_eq!(first.is_some(), second.is_some());
});
