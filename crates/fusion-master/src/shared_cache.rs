//! The Master's cache of units compiled by Workers, shared by every node
//! that builds through it: a unit one machine had compiled is not compiled
//! again for another (or for the same one after its own cache was cleared).
//!
//! The key is the Master's own, never one a client sends: the compiler
//! package, the options, the language and the preprocessed source. A Worker
//! compiles exactly that in its sandbox, with a fixed environment, so the
//! object and the messages follow from it alone; a node cannot store an
//! object under the key of another unit.

use std::{
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
};

use fusion_build::cache::{Cache, Entry};
use fusion_proto::v1::{CompileUnit, UnitResult};
use sha2::{Digest, Sha256};

/// Largest size of the cache.
const MAX_BYTES: u64 = 2 << 30;
/// Stores between two trims.
const TRIM_EVERY: u64 = 256;
/// Largest object or messages kept for a unit.
const MAX_OBJECT_BYTES: u64 = 256 << 20;
/// Changes when what the key covers changes.
const KEY_VERSION: &str = "fusion-shared-unit-1";
/// The name results from the cache are reported with.
pub const FROM_CACHE: &str = "the Master's cache";

pub struct SharedCache {
    cache: Cache,
    stores: AtomicU64,
    /// Units served from here since the Master started (dashboard).
    hits: AtomicU64,
}

impl SharedCache {
    pub fn open(data_dir: &Path) -> Self {
        Self {
            cache: Cache::open(data_dir.join("shared-cache")),
            stores: AtomicU64::new(0),
            hits: AtomicU64::new(0),
        }
    }

    /// The key of a unit as the Master holds it (compressed alone, with its
    /// package), or why there is none.
    pub fn key(unit: &CompileUnit) -> Result<String, String> {
        if unit.toolchain_id.is_empty() {
            return Err("no compiler package".to_owned());
        }
        // A tree: its result carries what the client needs to file it
        // (TreeResult), which this cache does not keep.
        if unit.tree.is_some() {
            return Err(fusion_i18n::t!("a file tree", "un árbol de archivos"));
        }
        let source = fusion_build::delta::decompress(&unit.source_zstd, None, unit.source_size)?;
        let mut hash = Sha256::new();
        let mut field = |bytes: &[u8]| {
            hash.update((bytes.len() as u64).to_le_bytes());
            hash.update(bytes);
        };
        field(KEY_VERSION.as_bytes());
        field(unit.toolchain_id.as_bytes());
        field(if unit.cxx { b"c++" } else { b"c" });
        field(&(unit.args.len() as u64).to_le_bytes());
        for arg in &unit.args {
            field(arg.as_bytes());
        }
        field(&source);
        Ok(fusion_build::compiler::hex(&hash.finalize()))
    }

    /// Deletes every stored unit (the dashboard's button).
    pub fn clear(&self) -> Result<(), String> {
        self.cache.clear().map_err(|error| format!("{error:#}"))
    }

    /// Forgets one unit (a client found its object wrong).
    pub fn forget(&self, key: &str) {
        let _ = self.cache.remove(key);
    }

    pub fn hits(&self) -> u64 {
        self.hits.load(Ordering::Relaxed)
    }

    /// Entries and bytes stored (lists the whole cache: not for every request).
    pub fn stats(&self) -> Option<(u64, u64)> {
        self.cache
            .usage()
            .ok()
            .map(|usage| (usage.entries, usage.bytes))
    }

    /// The result of a unit compiled before, ready to send.
    pub fn lookup(&self, key: &str) -> Option<UnitResult> {
        let entry = self.cache.get(key).ok().flatten()?;
        let object_zstd = zstd::encode_all(&entry.object[..], 1).ok()?;
        self.hits.fetch_add(1, Ordering::Relaxed);
        Some(UnitResult {
            node_id: FROM_CACHE.to_owned(),
            error: String::new(),
            exit_code: 0,
            object_zstd,
            diagnostics: entry.stderr,
            run_millis: 0,
            from_cache: true,
            tree: None,
        })
    }

    /// Keeps a unit a Worker compiled well (failures are not kept: they
    /// cost nothing to repeat and may have been the Worker's).
    pub fn store(&self, key: &str, result: &UnitResult) {
        if !result.error.is_empty() || result.exit_code != 0 || result.from_cache {
            return;
        }
        let mut object = Vec::new();
        let read =
            zstd::stream::read::Decoder::with_buffer(&result.object_zstd[..]).and_then(|decoder| {
                use std::io::Read;
                decoder.take(MAX_OBJECT_BYTES + 1).read_to_end(&mut object)
            });
        if read.is_err() || object.len() as u64 > MAX_OBJECT_BYTES {
            return;
        }
        let entry = Entry {
            stderr: result.diagnostics.clone(),
            object,
        };
        if self.cache.put(key, &entry).is_err() {
            return;
        }
        if self.stores.fetch_add(1, Ordering::Relaxed) % TRIM_EVERY == TRIM_EVERY - 1 {
            let _ = self.cache.trim(MAX_BYTES);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unit(source: &str, args: &[&str]) -> CompileUnit {
        CompileUnit {
            toolchain_id: "a".repeat(64),
            args: args.iter().map(|arg| (*arg).to_owned()).collect(),
            cxx: false,
            source_zstd: zstd::encode_all(source.as_bytes(), 1).expect("zstd"),
            source_size: source.len() as u64,
            source_base: String::new(),
            keep_as_base: false,
            tree: None,
        }
    }

    fn compiled(object: &[u8]) -> UnitResult {
        UnitResult {
            node_id: "w".to_owned(),
            error: String::new(),
            exit_code: 0,
            object_zstd: zstd::encode_all(object, 3).expect("zstd"),
            diagnostics: b"warning: x".to_vec(),
            run_millis: 5,
            from_cache: false,
            tree: None,
        }
    }

    #[test]
    fn a_unit_compiled_once_comes_from_the_cache_for_anyone() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cache = SharedCache::open(dir.path());
        let key = SharedCache::key(&unit("int a;", &["-O2"])).expect("key");
        assert!(cache.lookup(&key).is_none());
        cache.store(&key, &compiled(b"OBJECT"));
        let result = cache.lookup(&key).expect("hit");
        assert!(result.from_cache && result.error.is_empty() && result.exit_code == 0);
        assert_eq!(result.diagnostics, b"warning: x");
        assert_eq!(
            zstd::decode_all(&result.object_zstd[..]).expect("zstd"),
            b"OBJECT"
        );
        // The same unit compressed otherwise has the same key.
        let again = CompileUnit {
            source_zstd: zstd::encode_all(&b"int a;"[..], 9).expect("zstd"),
            ..unit("int a;", &["-O2"])
        };
        assert_eq!(SharedCache::key(&again).expect("key"), key);
    }

    #[test]
    fn everything_the_object_depends_on_is_in_the_key() {
        let key = |unit: CompileUnit| SharedCache::key(&unit).expect("key");
        let base = key(unit("int a;", &["-O2"]));
        assert_ne!(key(unit("int b;", &["-O2"])), base, "source");
        assert_ne!(key(unit("int a;", &["-O1"])), base, "options");
        assert_ne!(key(unit("int a;", &["-O2", "-g"])), base, "options");
        assert_ne!(
            key(CompileUnit {
                cxx: true,
                ..unit("int a;", &["-O2"])
            }),
            base,
            "language"
        );
        assert_ne!(
            key(CompileUnit {
                toolchain_id: "b".repeat(64),
                ..unit("int a;", &["-O2"])
            }),
            base,
            "compiler package"
        );
        // Options are not run together: ["-O", "2"] is not ["-O2"].
        assert_ne!(
            key(unit("int a;", &["-O", "2"])),
            key(unit("int a;", &["-O2"]))
        );
    }

    #[test]
    fn failures_and_results_from_the_cache_are_not_kept() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cache = SharedCache::open(dir.path());
        let key = SharedCache::key(&unit("int a;", &[])).expect("key");
        cache.store(
            &key,
            &UnitResult {
                exit_code: 1,
                ..compiled(b"")
            },
        );
        cache.store(
            &key,
            &UnitResult {
                error: "the Worker could not".to_owned(),
                ..compiled(b"x")
            },
        );
        cache.store(
            &key,
            &UnitResult {
                from_cache: true,
                ..compiled(b"x")
            },
        );
        assert!(cache.lookup(&key).is_none());
        // A unit whose source is not what it says has no key.
        let broken = CompileUnit {
            source_size: 99,
            ..unit("int a;", &[])
        };
        assert!(SharedCache::key(&broken).is_err());
    }
}
