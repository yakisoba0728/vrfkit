use std::fs;
use std::io;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

/// A unique scratch directory removed when the guard goes out of scope.
#[must_use]
pub struct TestDir(PathBuf);

impl TestDir {
    /// Create a directory under the system temporary directory.
    pub fn temp() -> Self {
        Self::under(&std::env::temp_dir(), "vrfkit-test")
    }

    /// Create a new child of `parent`. The label must be a single file name.
    pub fn under(parent: &Path, label: &str) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        assert_eq!(Path::new(label).file_name(), Some(label.as_ref()));
        fs::create_dir_all(parent).expect("create scratch parent");
        loop {
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = parent.join(format!("{label}-{}-{id}", std::process::id()));
            match fs::create_dir(&path) {
                Ok(()) => return Self(path),
                // A previous process with the same PID may have left files.
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("create {}: {error}", path.display()),
            }
        }
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Deref for TestDir {
    type Target = Path;

    fn deref(&self) -> &Path {
        self.path()
    }
}

impl AsRef<Path> for TestDir {
    fn as_ref(&self) -> &Path {
        self.path()
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_dir_all(self.path()) {
            if error.kind() != io::ErrorKind::NotFound && !std::thread::panicking() {
                panic!("remove {}: {error}", self.display());
            }
        }
    }
}
