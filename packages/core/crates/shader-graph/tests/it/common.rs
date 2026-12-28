use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

/// Formats generated files as the repository's formatter does, so exporting
/// leaves checked-in files unchanged. Without Bun they stay as written.
pub fn format(out: &Path) {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../..");
    match std::process::Command::new("bun")
        .arg("fmt")
        .arg(out)
        .current_dir(&repo)
        .output()
    {
        Ok(output) => assert!(
            output.status.success(),
            "bun fmt failed: {}",
            String::from_utf8_lossy(&output.stderr)
        ),
        Err(error) => eprintln!("the generated files aren't formatted, as bun can't run: {error}"),
    }
}

/// Runs `work` on every item, over as many threads as there are cores. A panic is the caller's.
pub fn on_every_core<T: Sync>(items: &[T], work: impl Fn(&T) + Sync) {
    let next = AtomicUsize::new(0);
    let workers = thread::available_parallelism()
        .map_or(1, usize::from)
        .min(items.len());
    thread::scope(|scope| {
        let handles: Vec<_> = (0..workers)
            .map(|_| {
                scope.spawn(|| {
                    while let Some(item) = items.get(next.fetch_add(1, Ordering::Relaxed)) {
                        work(item);
                    }
                })
            })
            .collect();
        for handle in handles {
            if let Err(panic) = handle.join() {
                std::panic::resume_unwind(panic);
            }
        }
    });
}
