//! Independent wire checks against the public fixture API.
#![forbid(unsafe_code)]

#[path = "contract/archive.rs"]
mod archive;
#[path = "contract/game.rs"]
mod game;
#[path = "contract/network.rs"]
mod network;

use vrf_testkit::TestDir;

/// Minimal byte reader for checking section boundaries and exact consumption.
struct Bytes<'a>(&'a [u8]);

impl<'a> Bytes<'a> {
    fn take(&mut self, count: usize) -> &'a [u8] {
        let (part, rest) = self.0.split_at(count);
        self.0 = rest;
        part
    }

    fn byte(&mut self) -> u8 {
        self.take(1)[0]
    }

    fn word(&mut self) -> u32 {
        u32::from_le_bytes(self.take(4).try_into().unwrap())
    }

    fn packed(&mut self) -> u32 {
        let mut value = 0;
        for shift in [0, 7, 14, 21, 28] {
            let byte = self.byte();
            value |= u32::from(byte >> 1) << shift;
            if byte & 1 == 0 {
                return value;
            }
        }
        panic!("unterminated packed integer")
    }

    fn blob(&mut self) -> &'a [u8] {
        let size = self.word() as usize;
        self.take(size)
    }

    fn text(&mut self) -> &'a str {
        let body = self.blob().strip_suffix(&[0]).unwrap();
        std::str::from_utf8(body).unwrap()
    }

    fn chunk(&mut self, kind: u32) -> Bytes<'a> {
        assert_eq!(self.word(), kind);
        Bytes(self.blob())
    }

    fn done(&self) {
        assert!(self.0.is_empty(), "{} unexpected bytes", self.0.len());
    }
}

#[test]
fn test_directories_are_unique_and_removed_on_drop() {
    let root = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"));
    let first = TestDir::under(root, "scope");
    let other = TestDir::under(root, "scope");
    assert_ne!(first.path(), other.path());
    let child = TestDir::under(first.as_ref(), "child");
    let path = child.path().to_owned();
    drop(first);
    assert!(!path.exists());
    assert!(other.is_dir());
    drop(child);
}

#[test]
#[should_panic]
fn rejects_nonlocal_directory_labels() {
    let _bad = TestDir::under(
        std::path::Path::new(env!("CARGO_TARGET_TMPDIR")),
        "../outside",
    );
}
