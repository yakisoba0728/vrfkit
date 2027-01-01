#![forbid(unsafe_code)]

use super::*;
use vrf_export::{MAIN_TABLES, MANIFEST};
use vrf_testkit::TestDir;

// Capture a one-shot fault at creation, before the sink moves to an encoder.
type FlushHook = fn() -> io::Result<()>;
thread_local! {
    static FIELDS_FLUSH: std::cell::Cell<Option<FlushHook>> = const { std::cell::Cell::new(None) };
}

pub(super) fn flush_hook(name: &str) -> Option<FlushHook> {
    (name == MAIN_TABLES[0])
        .then(|| FIELDS_FLUSH.take())
        .flatten()
}

#[test]
fn main_footer_error_precedes_a_malformed_snapshot_in_both_modes() {
    use crate::native::publish;
    let root = TestDir::temp();
    let input = root.join("input");
    let dest = root.join("out");
    let mut replay = vrf_testkit::Replay::default();
    replay.checkpoint(1, 500, b"invalid");
    fs::write(&input, replay.finish()).unwrap();
    let request = ExportRequest::new(&input, &dest).with_checkpoints(true);
    fs::create_dir(&dest).unwrap();
    fs::write(dest.join(MANIFEST), OLD).unwrap();
    assert!(
        publish(request)
            .unwrap_err()
            .to_string()
            .starts_with("checkpoint ")
    );
    let errors = [true, false].map(|serial| {
        FIELDS_FLUSH.set(Some(|| Err(io::Error::other("fields footer failed"))));
        let error = publish(request.with_low_resource(serial)).unwrap_err();
        assert_eq!(contents(&dest), OLD);
        assert_eq!(fs::read_dir(&root).unwrap().count(), 2);
        error.to_string()
    });
    assert!(errors[0].contains("fields footer failed"), "{errors:?}");
    assert_eq!(errors[0], errors[1]);
}

#[test]
fn worker_panic_hooks_can_write_to_process_streams_during_publication() {
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    const CHILD: &str = "VRFKIT_PROGRESS_TEST_CHILD";
    const MARKER: &str = "encoder panic hook";
    if std::env::var_os(CHILD).is_none() {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                std::thread::current().name().unwrap(),
                "--nocapture",
            ])
            .env(CHILD, "1")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let start = Instant::now();
        while child.try_wait().unwrap().is_none() {
            if start.elapsed() > Duration::from_secs(20) {
                child.kill().unwrap();
                child.wait().unwrap();
                panic!("encoder could not unwind before the deadline");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success(), "{output:?}");
        for bytes in [output.stdout, output.stderr] {
            assert_eq!(String::from_utf8(bytes).unwrap().matches(MARKER).count(), 2);
        }
        return;
    }

    let root = TestDir::temp();
    let input = root.join("input");
    let dest = root.join("out");
    fs::write(&input, vrf_testkit::replay_preamble()).unwrap();
    std::panic::set_hook(Box::new(|_| {
        println!("{MARKER}");
        eprintln!("{MARKER}");
    }));
    for cli in [false, true] {
        FIELDS_FLUSH.set(Some(|| panic!("injected encoder panic")));
        let failure = if cli {
            let args = [
                "vrfkit",
                "export",
                "--progress",
                "--out",
                dest.to_str().unwrap(),
                "--",
                input.to_str().unwrap(),
            ]
            .map(str::to_owned);
            crate::run_cli(&args).unwrap_err()
        } else {
            let request = ExportRequest::new(&input, &dest).with_progress(true);
            crate::native::publish(request).unwrap_err()
        };
        assert!(failure.to_string().contains("writer thread panicked"));
        assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
    }
}

const OLD: &[u8] = br#"{"source_file":"synthetic","source_size_bytes":0,"replay_build":"test","quality":{"movement_rows":0},"net_field_export_groups":[]}"#;

fn setup(root: &TestDir) -> (PathBuf, PathBuf, Transaction) {
    setup_with(root, root.join("out"))
}

fn setup_with(root: &TestDir, dest: PathBuf) -> (PathBuf, PathBuf, Transaction) {
    let source = root.join("input");
    fs::write(&source, b"input").unwrap();
    fs::create_dir(root.join("out")).unwrap();
    fs::write(dest.join(MANIFEST), OLD).unwrap();
    let mut tx = Transaction::begin(&dest, &source, &mut Vec::new()).unwrap();
    for name in MAIN_TABLES {
        tx.table(name).unwrap().write_all(b"staged").unwrap();
    }
    tx.table(MANIFEST).unwrap().write_all(b"completed").unwrap();
    (source, dest, tx)
}

#[cfg(unix)]
#[test]
fn rename_and_rollback_survive_a_parent_that_traverses_the_output() {
    for fail_install in [false, true] {
        let root = TestDir::temp();
        let (src, dest, tx) = setup_with(&root, root.join("out/../out"));
        let stage = tx.path().to_owned();
        let resolved = root.join("out").canonicalize().unwrap();
        assert_eq!(tx.dest, resolved);
        assert_eq!(stage.parent(), resolved.parent());
        let mut calls = 0;
        let result = tx.commit_with(
            ExportRequest::new(&src, &dest),
            &mut Vec::new(),
            |from, to| {
                calls += 1;
                if fail_install && calls == 2 {
                    return Err(ErrorKind::PermissionDenied.into());
                }
                fs::rename(from, to)
            },
            sync_dir,
        );
        if fail_install {
            let reason = result.unwrap_err().to_string();
            assert!(reason.contains(&format!("restored to {}", resolved.display())));
            assert!(reason.ends_with(&format!("kept at {}", stage.display())));
            assert_eq!(calls, 3);
            assert_eq!(contents(&resolved), OLD);
            assert_eq!(contents(&stage), b"completed");
        } else {
            assert_eq!(result.unwrap(), None);
            assert_eq!(calls, 2);
            assert_eq!(contents(&resolved), b"completed");
            assert!(!stage.exists());
        }
    }
}

#[test]
fn only_a_post_close_directory_entry_can_complete_a_staged_writer() {
    let root = TestDir::temp();
    let mut writers = Writers::default();
    let mut sink = writers.create(&root, MANIFEST).unwrap();
    sink.write_all(OLD).unwrap();
    sink.flush().unwrap();
    assert!(
        writers
            .verify(&Inventory::read(&root).unwrap(), &root)
            .is_err()
    );
    drop(sink);
    writers
        .verify(&Inventory::read(&root).unwrap(), &root)
        .unwrap();
}

#[cfg(unix)]
#[test]
fn missing_entry_at_close_cannot_be_restored_afterwards() {
    let root = TestDir::temp();
    let mut writers = Writers::default();
    // Even restoring the very same file cannot supply a missing close stamp.
    let path = root.join(MAIN_TABLES[0]);
    let moved = root.join("moved");
    let sink = writers.create(&root, MAIN_TABLES[0]).unwrap();
    fs::rename(&path, &moved).unwrap();
    drop(sink);
    fs::rename(&moved, &path).unwrap();
    assert!(
        writers
            .verify(&Inventory::read(&root).unwrap(), &root)
            .is_err()
    );
}

fn contents(dir: &Path) -> Vec<u8> {
    fs::read(dir.join(MANIFEST)).unwrap()
}

#[test]
fn windows_transient_rename_retries_are_bounded_and_only_delay_on_conflict() {
    let mut waits = Vec::new();
    let mut attempts = 0;
    let error = retry_move(
        || {
            attempts += 1;
            Err(io::Error::from_raw_os_error(32))
        },
        |delay| waits.push(delay.as_millis()),
    )
    .unwrap_err();
    assert_eq!(error.raw_os_error(), Some(32));
    assert_eq!(attempts, 7);
    assert_eq!(waits, [10, 20, 40, 80, 160, 320]);
    let mut failures = [
        io::Error::from_raw_os_error(33),
        ErrorKind::AlreadyExists.into(),
        ErrorKind::PermissionDenied.into(),
    ]
    .into_iter();
    waits.clear();
    retry_move(
        || failures.next().map_or(Ok(()), Err),
        |d| waits.push(d.as_millis()),
    )
    .unwrap();
    assert_eq!(waits, [10, 20, 40]);
    let failure = retry_move(
        || Err(ErrorKind::InvalidInput.into()),
        |_| panic!("unexpected retry"),
    );
    assert_eq!(failure.unwrap_err().kind(), ErrorKind::InvalidInput);
}

#[test]
fn failed_move_and_failed_install_keep_the_only_copy_of_each_output() {
    for fail in [1, 2] {
        let root = TestDir::temp();
        let (src, dest, tx) = setup(&root);
        let stage = tx.path().to_owned();
        let mut calls = 0;
        let result = tx.commit_with(
            ExportRequest::new(&src, &dest),
            &mut Vec::new(),
            |a, b| {
                calls += 1;
                if calls == fail {
                    return Err(ErrorKind::PermissionDenied.into());
                }
                fs::rename(a, b)
            },
            sync_dir,
        );
        let message = result.unwrap_err().to_string();
        assert!(message.contains("completed export kept at"));
        assert_eq!(calls, if fail == 1 { 1 } else { 3 });
        assert_eq!(contents(&dest), OLD);
        assert_eq!(contents(&stage), b"completed");
        assert_eq!(fs::read_dir(&root).unwrap().count(), 3);
    }
}

#[cfg(windows)]
#[test]
fn windows_sharing_violation_on_install_restores_the_prior_directory() {
    use std::os::windows::fs::OpenOptionsExt;

    let root = TestDir::temp();
    let (src, dest, tx) = setup(&root);
    let stage = tx.path().to_owned();
    // Permit reads and writes, but withhold FILE_SHARE_DELETE on the stage.
    let guard = fs::File::options()
        .read(true)
        .share_mode(3)
        .custom_flags(0x0200_0000) // FILE_FLAG_BACKUP_SEMANTICS for a directory
        .open(&stage)
        .unwrap();
    let error = tx
        .commit(ExportRequest::new(&src, &dest), &mut Vec::new())
        .unwrap_err();
    drop(guard);
    let message = error.to_string();
    assert!(message.contains("the prior output was restored"));
    assert!(message.ends_with(&format!("kept at {}", stage.display())));
    assert_eq!(contents(&dest), OLD);
    assert_eq!(contents(&stage), b"completed");
    assert_eq!(fs::read_dir(&root).unwrap().count(), 3);
}

#[test]
fn rollback_never_replaces_a_newcomer_and_names_both_recovery_paths() {
    let root = TestDir::temp();
    let (src, dest, tx) = setup(&root);
    let stage = tx.path().to_owned();
    let mut backup = PathBuf::new();
    let error = tx
        .commit_with(
            ExportRequest::new(&src, &dest),
            &mut Vec::new(),
            |a, b| {
                fs::rename(a, b)?;
                backup = b.to_owned();
                fs::create_dir(&dest)?;
                fs::write(dest.join("keep"), b"new owner")
            },
            sync_dir,
        )
        .unwrap_err();
    let text = error.to_string();
    assert!(text.contains(&stage.display().to_string()));
    assert!(text.contains(&backup.display().to_string()));
    assert_eq!(contents(&backup), OLD);
    assert_eq!(contents(&stage), b"completed");
    assert_eq!(fs::read(dest.join("keep")).unwrap(), b"new owner");
}

#[test]
fn rollback_restores_edits_to_the_prior_directory_but_never_installs_a_substitute() {
    for replace in [false, true] {
        let root = TestDir::temp();
        let (src, dest, tx) = setup(&root);
        let stage = tx.path().to_owned();
        let original = root.join("moved");
        let mut aside = PathBuf::new();
        let error = tx
            .commit_with(
                ExportRequest::new(&src, &dest),
                &mut Vec::new(),
                |a, b| {
                    fs::rename(a, b)?;
                    if a == dest {
                        aside = b.to_owned();
                        if replace {
                            fs::rename(&aside, &original)?;
                            fs::create_dir(&aside)?;
                        }
                        fs::write(aside.join("added"), b"keep")?;
                    }
                    Ok(())
                },
                sync_dir,
            )
            .unwrap_err();
        assert_eq!(contents(&stage), b"completed");
        if replace {
            assert!(!dest.exists());
            assert!(error.to_string().contains("could not be identified"));
            assert_eq!(contents(&original), OLD);
            assert_eq!(fs::read(aside.join("added")).unwrap(), b"keep");
        } else {
            assert_eq!(contents(&dest), OLD);
            assert!(!aside.exists());
            assert_eq!(fs::read(dest.join("added")).unwrap(), b"keep");
        }
    }
}

#[test]
fn sync_failures_before_and_after_the_commit_point_preserve_recovery() {
    for fail_on in 1..=5 {
        let root = TestDir::temp();
        let (src, dest, tx) = setup(&root);
        let stage = tx.path().to_owned();
        let mut count = 0;
        let mut err = Vec::new();
        let mut backup = PathBuf::new();
        let result = tx.commit_with(
            ExportRequest::new(&src, &dest),
            &mut err,
            |a, b| {
                if a == dest {
                    backup = b.to_owned();
                }
                fs::rename(a, b)
            },
            |dir| {
                count += 1;
                assert_eq!(dir, if count == 1 { &stage } else { root.path() });
                if count == fail_on {
                    Err(io::Error::other("flush failed"))
                } else {
                    Ok(())
                }
            },
        );
        assert_eq!(result.is_ok(), fail_on == 5);
        match fail_on {
            1..=3 => {
                assert_eq!(contents(&dest), OLD);
                assert_eq!(contents(&stage), b"completed");
            }
            4 => {
                assert_eq!(contents(&dest), b"completed");
                assert_eq!(contents(&backup), OLD);
                assert!(
                    result
                        .unwrap_err()
                        .to_string()
                        .contains(&backup.display().to_string())
                );
            }
            _ => {
                assert_eq!(contents(&dest), b"completed");
                assert!(!backup.exists());
                assert!(String::from_utf8(err).unwrap().contains("backup removal"));
            }
        }
    }
}

#[test]
fn cancellation_after_move_aside_rolls_back_and_cleans_staging() {
    let root = TestDir::temp();
    let (src, dest, tx) = setup(&root);
    let stage = tx.path().to_owned();
    let cancel = root.join("stop");
    let error = tx
        .commit_with(
            ExportRequest::new(&src, &dest).with_cancel_file(Some(&cancel)),
            &mut Vec::new(),
            |a, b| {
                fs::rename(a, b)?;
                if a == dest {
                    fs::write(&cancel, [])?;
                }
                Ok(())
            },
            sync_dir,
        )
        .unwrap_err();
    assert_eq!(error.to_string(), "export cancelled before publication");
    assert_eq!(contents(&dest), OLD);
    assert!(!stage.exists());
}

#[cfg(unix)]
#[test]
fn late_cancellation_can_discard_a_stage_with_read_only_destination_mode() {
    use std::os::unix::fs::PermissionsExt;

    let root = TestDir::temp();
    let (src, dest, tx) = setup(&root);
    let stage = tx.path().to_owned();
    let cancel = root.join("stop");
    let prior_mode = fs::metadata(&dest).unwrap().permissions();
    fs::set_permissions(&dest, fs::Permissions::from_mode(0o555)).unwrap();
    let mut warnings = Vec::new();
    let error = tx
        .commit_with(
            ExportRequest::new(&src, &dest).with_cancel_file(Some(&cancel)),
            &mut warnings,
            |a, b| {
                fs::rename(a, b)?;
                if a == dest {
                    fs::write(&cancel, [])?;
                }
                Ok(())
            },
            sync_dir,
        )
        .unwrap_err();
    let restored = fs::metadata(&dest).unwrap().permissions().mode() & 0o777;
    fs::set_permissions(&dest, prior_mode).unwrap();
    assert_eq!(restored, 0o555);
    assert_eq!(error.to_string(), "export cancelled before publication");
    assert_eq!(contents(&dest), OLD);
    assert!(!stage.exists());
    assert!(warnings.is_empty());
}

#[test]
fn cancellation_before_install_warns_if_cleanup_cannot_proceed() {
    let root = TestDir::temp();
    let (src, dest, tx) = setup(&root);
    let stage = tx.path().to_owned();
    let cancel = root.join("stop");
    fs::write(&cancel, []).unwrap();
    fs::write(stage.join("foreign"), b"keep").unwrap();
    let mut warnings = Vec::new();
    let error = tx
        .commit(
            ExportRequest::new(&src, &dest).with_cancel_file(Some(&cancel)),
            &mut warnings,
        )
        .unwrap_err();
    assert_eq!(error.to_string(), "export cancelled before publication");
    assert_eq!(contents(&dest), OLD);
    assert_eq!(fs::read(stage.join("foreign")).unwrap(), b"keep");
    assert!(
        String::from_utf8(warnings)
            .unwrap()
            .contains("could not be removed")
    );
}

#[test]
fn replacement_of_a_writer_file_or_destination_is_detected() {
    // Same-tick rename-and-recreate with identical length relies on Unix
    // (dev, ino) identity; Windows NTFS tunneling preserves CreationTime for
    // 15 seconds and safe Rust 1.86 std::fs::Metadata does not expose
    // file_index().
    let targets: &[&str] = if cfg!(unix) {
        &[
            "dir",
            "file",
            "unknown",
            "manifest",
            "extra",
            "missing",
            "truncated",
            "rewritten",
        ]
    } else {
        &[
            "dir_extra",
            "file_grown",
            "unknown",
            "manifest",
            "extra",
            "missing",
            "truncated",
        ]
    };
    for &target in targets {
        let root = TestDir::temp();
        let (src, dest, tx) = setup(&root);
        let stage = tx.path().to_owned();
        let file = stage.join(MAIN_TABLES[0]);
        match target {
            "dir" => {
                fs::rename(&dest, root.join("original")).unwrap();
                fs::create_dir(&dest).unwrap();
                fs::write(dest.join(MANIFEST), OLD).unwrap();
            }
            "dir_extra" => {
                fs::write(dest.join("foreign"), b"keep").unwrap();
            }
            "file" => {
                fs::rename(&file, root.join("original")).unwrap();
                fs::write(&file, b"staged").unwrap();
            }
            "file_grown" => {
                fs::write(&file, b"staged-longer").unwrap();
            }
            "unknown" => fs::write(stage.join("note"), b"keep").unwrap(),
            "manifest" => fs::write(dest.join(MANIFEST), b"unrelated").unwrap(),
            "extra" => fs::write(stage.join(CHECKPOINT_TABLES[1]), b"unexpected").unwrap(),
            "missing" => fs::remove_file(&file).unwrap(),
            "truncated" => fs::write(&file, b"x").unwrap(),
            "rewritten" => {
                fs::write(&file, b"edited").unwrap();
                // Ensure a distinct time even with a coarse filesystem clock.
                fs::File::options()
                    .write(true)
                    .open(&file)
                    .unwrap()
                    .set_modified(std::time::UNIX_EPOCH)
                    .unwrap();
            }
            _ => unreachable!(),
        }
        let error = tx
            .commit(ExportRequest::new(&src, &dest), &mut Vec::new())
            .unwrap_err();
        assert!(
            error.to_string().contains(&stage.display().to_string()),
            "{target}"
        );
        assert_eq!(contents(&stage), b"completed");
        assert_eq!(
            contents(&dest),
            if target == "manifest" {
                b"unrelated"
            } else {
                OLD
            }
        );
    }
}

#[test]
fn cleanup_cannot_claim_a_file_that_preempted_its_writer() {
    for name in [MAIN_TABLES[3], CHECKPOINT_TABLES[6], MANIFEST] {
        let root = TestDir::temp();
        let mut tx =
            Transaction::begin(&root.join("tables"), &root.join("input"), &mut Vec::new()).unwrap();
        let stage = tx.path().to_owned();
        tx.table(MAIN_TABLES[0]).unwrap().write_all(b"own").unwrap();
        fs::write(stage.join(name), b"other").unwrap();
        assert!(tx.table(name).is_err());
        let mut warnings = Vec::new();
        tx.discard(&mut warnings);
        assert!(!warnings.is_empty());
        assert_eq!(fs::read(stage.join(name)).unwrap(), b"other");
    }
}

#[test]
fn late_foreign_entries_are_never_deleted_on_success_or_abort() {
    let root = TestDir::temp();
    let (src, dest, tx) = setup(&root);
    let stage = tx.path().to_owned();
    let mut backup = PathBuf::new();
    let mut err = Vec::new();
    let retained = tx
        .commit_with(
            ExportRequest::new(&src, &dest),
            &mut err,
            |a, b| {
                fs::rename(a, b)?;
                if a == dest {
                    backup = b.to_owned();
                } else if a == stage {
                    fs::write(backup.join("keep"), b"note")?;
                }
                Ok(())
            },
            sync_dir,
        )
        .unwrap();
    assert_eq!(retained.as_ref(), Some(&backup));
    assert_eq!(contents(&dest), b"completed");
    assert_eq!(contents(&backup), OLD);
    assert_eq!(fs::read(backup.join("keep")).unwrap(), b"note");
    assert!(
        String::from_utf8(err)
            .unwrap()
            .contains("warning: export published")
    );

    let root = TestDir::temp();
    let (_, _, mut tx) = setup(&root);
    let stage = tx.path().to_owned();
    fs::create_dir(stage.join("foreign")).unwrap();
    let mut err = Vec::new();
    tx.discard(&mut err);
    assert!(!err.is_empty());
    assert!(stage.join("foreign").is_dir());
    assert_eq!(contents(&stage), b"completed");
}
