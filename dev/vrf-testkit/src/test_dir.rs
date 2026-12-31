//! Scoped scratch directories for CLI, export and binding tests.
#![forbid(unsafe_code)]

use std::fs;
use std::io::ErrorKind;
use std::ops::Deref;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Debug)]
#[must_use = "the guard removes the directory on drop"]
pub struct TestDir {
    path: PathBuf,
}

impl TestDir {
    pub fn temp() -> Self {
        Self::under(&std::env::temp_dir(), "vrfkit-test")
    }

    /// Create a fresh child. Atomic creation also guards against stale names
    /// from a previous run, even when the process identifier was reused.
    pub fn under(parent: &Path, label: &str) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let mut parts = Path::new(label).components();
        assert!(matches!(parts.next(), Some(Component::Normal(name)) if name == label));
        assert!(parts.next().is_none());
        // Keep cleanup anchored if a CLI test changes its working directory.
        let parent = std::path::absolute(parent).expect("resolve test directory parent");
        fs::create_dir_all(&parent).expect("create test directory parent");
        let pid = std::process::id();
        loop {
            let ticket = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = parent.join(format!("{label}-{pid}-{ticket}"));
            match fs::create_dir(&path) {
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                other => other.expect("create fresh test directory"),
            }
            return Self { path };
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Deref for TestDir {
    type Target = Path;

    fn deref(&self) -> &Self::Target {
        &self.path
    }
}

impl AsRef<Path> for TestDir {
    fn as_ref(&self) -> &Path {
        &self.path
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        if let Err(e) = fs::remove_dir_all(&self.path) {
            assert!(
                std::thread::panicking() || e.kind() == ErrorKind::NotFound,
                "test directory cleanup failed: {e}"
            );
        }
    }
}
