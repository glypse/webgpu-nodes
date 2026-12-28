//! Passes of GPU fixtures that an earlier run saw pass, so a run draws only what could
//! have changed. A pass is reused only under a key that hashes everything its result
//! depends on; the store keeps the key of each pass that passed, and nothing else.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use sha2::{Digest, Sha256};

/// Passes unused for this long are removed when a run opens the store.
const MAX_AGE: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// Beside Nx's cache, and never an Nx input or output: a stored pass is valid under its key, not under Nx's hash.
pub fn store_dir(repo_root: &Path) -> PathBuf {
    repo_root.join(".nx/gpu-passes")
}

/// How long each fixture took to draw the last time it did, by name, in seconds: the next run
/// starts the longest first. Never an Nx input or output either.
pub fn times_dir(repo_root: &Path) -> PathBuf {
    repo_root.join(".nx/gpu-times")
}

/// What `name` took last time it drew, if it has.
pub fn drawing_seconds(dir: &Path, name: &str) -> Option<f64> {
    fs::read_to_string(dir.join(name)).ok()?.trim().parse().ok()
}

pub fn record_drawing_seconds(dir: &Path, name: &str, seconds: f64) {
    // Only an order depends on it: a time that can't be written is a run in the old order.
    let _ = fs::create_dir_all(dir).and_then(|()| fs::write(dir.join(name), seconds.to_string()));
}

/// The items longest first, those with no time yet before all of them, as `seconds` gives them.
/// The sort is stable, so equal items keep their order.
pub fn longest_first<T>(items: &mut [T], seconds: impl Fn(&T) -> Option<f64>) {
    items.sort_by(|a, b| {
        let key = |item: &T| seconds(item).unwrap_or(f64::INFINITY);
        key(b).total_cmp(&key(a))
    });
}

pub struct Store {
    dir: PathBuf,
    all: bool,
}

impl Store {
    /// `GPU_TESTS_ALL=1` makes every pass draw again; passes are still recorded.
    pub fn open(dir: PathBuf) -> Self {
        Self::open_with(dir, std::env::var("GPU_TESTS_ALL").is_ok_and(|v| v == "1"))
    }

    fn open_with(dir: PathBuf, all: bool) -> Self {
        prune(&dir);
        Store { dir, all }
    }

    /// Whether `key` is a stored pass, which restarts its age. Never true under `GPU_TESTS_ALL`.
    pub fn reuse(&self, key: &str) -> bool {
        if self.all {
            return false;
        }
        let Ok(file) = fs::OpenOptions::new().write(true).open(self.dir.join(key)) else {
            return false;
        };
        // An unwritable mtime only keeps the pass one run older; the pass is still right.
        let _ = file.set_modified(SystemTime::now());
        true
    }

    /// Stores a pass that passed. Written under a temporary name and renamed into place, so
    /// two suites writing at once never leave a half-written entry.
    pub fn record(&self, key: &str) -> std::io::Result<()> {
        fs::create_dir_all(&self.dir)?;
        // Threads of one run can record at once, so each temporary name is unique within the process.
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let temporary = self.dir.join(format!(
            ".{key}.{}.{}.tmp",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::write(&temporary, b"")?;
        fs::rename(&temporary, self.dir.join(key))
    }
}

fn prune(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let now = SystemTime::now();
    for entry in entries.flatten() {
        let Ok(modified) = entry.metadata().and_then(|m| m.modified()) else {
            continue;
        };
        if now.duration_since(modified).is_ok_and(|age| age > MAX_AGE) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// Accumulates the parts of a key. Each part is named and length-prefixed, so no two
/// different sets of parts can feed the same bytes.
#[derive(Default)]
pub struct Key(Sha256);

impl Key {
    pub fn part(&mut self, name: &str, bytes: &[u8]) -> &mut Self {
        self.0.update((name.len() as u64).to_le_bytes());
        self.0.update(name.as_bytes());
        self.0.update((bytes.len() as u64).to_le_bytes());
        self.0.update(bytes);
        self
    }

    pub fn finish(self) -> String {
        self.0
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }
}

/// A digest of files by their path relative to `root`, in sorted order.
pub fn digest_files(root: &Path, files: &[PathBuf]) -> std::io::Result<String> {
    let mut key = Key::default();
    let mut sorted: Vec<&PathBuf> = files.iter().collect();
    sorted.sort();
    for file in sorted {
        let name = file.strip_prefix(root).unwrap_or(file).to_string_lossy();
        key.part("path", name.as_bytes());
        key.part("bytes", &fs::read(file)?);
    }
    Ok(key.finish())
}

/// A digest of everything in a fixture's folder: its assets, and the pictures its checks compare with.
pub fn folder_digest(dir: &Path) -> std::io::Result<String> {
    digest_files(dir, &files_where(vec![dir.to_owned()], |_| true))
}

/// Every file under `dirs` with one of `extensions`.
pub fn files_under(dirs: &[PathBuf], extensions: &[&str]) -> Vec<PathBuf> {
    files_where(dirs.to_vec(), |path| {
        path.extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| extensions.contains(&e))
    })
}

fn files_where(mut pending: Vec<PathBuf>, keep: impl Fn(&Path) -> bool) -> Vec<PathBuf> {
    let mut found = Vec::new();
    while let Some(dir) = pending.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                pending.push(path);
            } else if keep(&path) {
                found.push(path);
            }
        }
    }
    found
}

/// Hashed once per run. `adapter` is the adapter's `Debug` text, which names the device and driver.
pub fn environment(repo_root: &Path, adapter: &str) -> String {
    let crates = repo_root.join("packages/core/crates");
    // The suite's own checking code is in player-wgpu/tests, so it is covered by the first crate.
    let dirs: Vec<PathBuf> = [
        "player-wgpu",
        "player-core",
        "player-plan",
        "frame-ir",
        "graph-math",
    ]
    .iter()
    .map(|name| crates.join(name))
    .collect();
    let mut files = files_under(&dirs, &["rs", "wgsl", "toml"]);
    files.push(repo_root.join("packages/core/Cargo.lock"));

    let mut key = Key::default();
    key.part("version", b"native-pass v1");
    key.part("rustc", command_text("rustc", &["-V"]).as_bytes());
    key.part("os", os_version().as_bytes());
    key.part("adapter", adapter.as_bytes());
    let sources =
        digest_files(repo_root, &files).expect("the sources the pass keys hash can be read");
    key.part("sources", sources.as_bytes());
    key.finish()
}

/// shader-graph's sources, library included. A CPU check's reference and the audio analysis
/// run this code at draw time; the plan and frame program are keyed as their output.
pub fn evaluator_digest(repo_root: &Path) -> std::io::Result<String> {
    let dir = repo_root.join("packages/core/crates/shader-graph/src");
    let files = files_under(std::slice::from_ref(&dir), &["rs", "json", "wgsl", "toml"]);
    digest_files(&dir, &files)
}

/// A digest of the asset bytes a draw reads, by asset id.
pub fn media_digest(media: &HashMap<String, Vec<u8>>) -> String {
    let mut ids: Vec<&String> = media.keys().collect();
    ids.sort();
    let mut key = Key::default();
    for id in ids {
        key.part("asset", id.as_bytes()).part("bytes", &media[id]);
    }
    key.finish()
}

/// The OS version, which the Nx `runtime` input of this suite also reads (`tools/os-version.ts`).
fn os_version() -> String {
    if cfg!(windows) {
        command_text("cmd", &["/c", "ver"])
    } else {
        command_text("uname", &["-srv"])
    }
}

fn command_text(program: &str, args: &[&str]) -> String {
    Command::new(program)
        .args(args)
        .output()
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_owned())
        .unwrap_or_else(|_| "unavailable".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key_of(parts: &[(&str, &[u8])]) -> String {
        let mut key = Key::default();
        for (name, bytes) in parts {
            key.part(name, bytes);
        }
        key.finish()
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("gpu-passes-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn the_longest_start_first_and_the_unknown_before_them() {
        let mut items = vec![("a", Some(1.0)), ("b", None), ("c", Some(9.0)), ("d", None)];
        longest_first(&mut items, |item| item.1);
        let names: Vec<_> = items.iter().map(|item| item.0).collect();
        assert_eq!(names, ["b", "d", "c", "a"]);
    }

    #[test]
    fn a_drawing_time_is_read_back() {
        let dir = scratch("times");
        assert_eq!(drawing_seconds(&dir, "fixture"), None);
        record_drawing_seconds(&dir, "fixture", 2.5);
        assert_eq!(drawing_seconds(&dir, "fixture"), Some(2.5));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn each_part_changed_alone_gives_another_key() {
        let base = [
            ("project", &b"p"[..]),
            ("expect", &b"e"[..]),
            ("plan", &b"l"[..]),
        ];
        let key = key_of(&base);
        for i in 0..base.len() {
            let mut changed = base;
            changed[i].1 = &b"changed"[..];
            assert_ne!(key_of(&changed), key, "part {}", base[i].0);
        }
    }

    #[test]
    fn splitting_bytes_differently_gives_another_key() {
        assert_ne!(
            key_of(&[("a", b"xy"), ("b", b"z")]),
            key_of(&[("a", b"x"), ("b", b"yz")])
        );
    }

    #[test]
    fn a_changed_file_at_any_depth_gives_another_folder_digest() {
        let dir = scratch("folder");
        fs::create_dir_all(dir.join("assets")).unwrap();
        for file in ["reference.png", "assets/source.png"] {
            fs::write(dir.join(file), b"one").unwrap();
            let before = folder_digest(&dir).unwrap();
            fs::write(dir.join(file), b"two").unwrap();
            assert_ne!(folder_digest(&dir).unwrap(), before, "{file}");
        }
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_recorded_pass_is_reused_and_an_unknown_one_is_not() {
        let dir = scratch("reuse");
        let store = Store::open_with(dir.clone(), false);
        assert!(!store.reuse("never-passed"));
        store.record("passed").unwrap();
        assert!(store.reuse("passed"));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn gpu_tests_all_ignores_the_store_but_still_records() {
        let dir = scratch("all");
        let all = Store::open_with(dir.clone(), true);
        all.record("passed").unwrap();
        assert!(!all.reuse("passed"));
        assert!(dir.join("passed").exists());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_record_is_never_a_temporary_file() {
        let dir = scratch("temporary");
        let store = Store::open(dir.clone());
        store.record("k").unwrap();
        let names: Vec<String> = fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["k".to_owned()]);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn old_passes_are_pruned_when_the_store_opens() {
        let dir = scratch("prune");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("old"), b"").unwrap();
        let old = SystemTime::now() - MAX_AGE - Duration::from_secs(60);
        fs::File::options()
            .write(true)
            .open(dir.join("old"))
            .unwrap()
            .set_modified(old)
            .unwrap();
        fs::write(dir.join("recent"), b"").unwrap();
        let _store = Store::open_with(dir.clone(), false);
        assert!(!dir.join("old").exists());
        assert!(dir.join("recent").exists());
        let _ = fs::remove_dir_all(dir);
    }
}
