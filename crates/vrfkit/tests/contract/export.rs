#![forbid(unsafe_code)]

use super::*;
use serde_json::Value;
use std::io::{self, Write};
use vrfkit::export::{CHECKPOINT_TABLES, MAIN_TABLES, MANIFEST, PartialWriter, output_names};
use vrfkit::native::{ExportReceipt, ExportRequest, publish};
use vrfkit::{
    CheckpointEvent, CheckpointMode, ReadOptions, ReplayEvent, ReplayReader, ValidationVerdict,
};

fn entry_count(path: &Path) -> usize {
    fs::read_dir(path).unwrap().count()
}

fn manifest(path: &Path) -> Value {
    serde_json::from_slice(&fs::read(path.join(MANIFEST)).unwrap()).unwrap()
}

fn assert_outputs(dir: &Path, snapshots: bool) {
    assert_eq!(entry_count(dir), if snapshots { 14 } else { 7 });
    for name in output_names(snapshots) {
        let content = fs::read(dir.join(name)).unwrap();
        if name == MANIFEST {
            assert_eq!(manifest(dir)["quality"]["checkpoints_enabled"], snapshots);
        } else {
            assert!(content.starts_with(b"PAR1") && content.ends_with(b"PAR1"));
        }
    }
}

#[test]
fn receipt_sizes_and_table_bytes_match_in_both_modes() {
    let root = TestDir::temp();
    let file = replay(&root);
    let first = root.join("nested/tables");
    let next = root.join("serial");
    let request = ExportRequest::new(&file, &first).with_checkpoints(true);
    let receipt: ExportReceipt = publish(request).unwrap();
    assert_eq!(receipt.destination, first);
    assert!(receipt.retained_backup.is_none());
    assert_eq!(
        (receipt.replay_data_chunks, receipt.checkpoint_chunks),
        (1, 1)
    );
    assert_eq!(receipt.verdict, ValidationVerdict::Passed);
    assert_eq!(receipt.manifest_path(), first.join(MANIFEST));
    assert_outputs(&first, true);
    let main = &receipt.tables;
    assert_eq!(main.events.rows, 2);
    assert_eq!(main.fields.rows, 1);
    let cp = main.checkpoints.unwrap();
    assert_eq!(cp.fields.rows, 1);
    assert_eq!(cp.blocks.rows, 1);
    let stats = [
        main.fields,
        main.movement,
        main.actors,
        main.net_guids,
        main.events,
        main.partials,
        cp.fields,
        cp.actors,
        cp.net_guids,
        cp.blocks,
        cp.guid_entries,
        cp.export_groups,
        cp.export_fields,
    ];
    let serial = vrfkit::export::publish(ExportRequest {
        destination: &next,
        low_resource: true,
        ..request
    })
    .unwrap();
    assert_eq!(receipt.tables, serial.tables);
    for (name, stats) in output_names(true).zip(stats) {
        let bytes = fs::read(first.join(name)).unwrap();
        assert_eq!(bytes.len() as u64, stats.bytes, "{name}");
        assert!(bytes == fs::read(next.join(name)).unwrap(), "{name}");
    }
    let mut primary = manifest(&first);
    let mut other = manifest(&next);
    assert_eq!(primary["source_file"], name(&file));
    assert_eq!(primary["source_size_bytes"], stream().len());
    assert_eq!(primary["quality"]["unknown_chunks"], 1);
    assert_eq!(primary["quality"]["event_rows"], 2);
    for report in [&mut primary, &mut other] {
        assert!(
            report
                .as_object_mut()
                .unwrap()
                .remove("elapsed_ms")
                .is_some()
        );
    }
    assert_eq!(primary, other);
}

#[cfg(unix)]
#[test]
fn quiet_publish_reports_a_backup_that_cannot_be_removed() {
    use std::os::unix::fs::PermissionsExt;

    let root = TestDir::temp();
    let file = replay(&root);
    let dir = root.join("tables");
    let request = ExportRequest::new(&file, &dir);
    publish(request).unwrap();
    let original = fs::read(dir.join(MANIFEST)).unwrap();
    let original_mode = fs::metadata(&dir).unwrap().permissions();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o555)).unwrap();
    // Privileged CI can remove files in a read-only directory. The separate
    // late-foreign-entry test injects a cleanup refusal on every platform.
    let probe = dir.join("probe");
    let privileged = fs::write(&probe, []).is_ok();
    if privileged {
        fs::remove_file(probe).unwrap();
    }
    let receipt = publish(request.with_checkpoints(true)).unwrap();
    let mode = fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
    fs::set_permissions(&dir, original_mode.clone()).unwrap();
    if let Some(backup) = receipt.retained_backup {
        fs::set_permissions(&backup, original_mode).unwrap();
        assert_eq!(fs::read(backup.join(MANIFEST)).unwrap(), original);
        assert_outputs(&backup, false);
        assert!(!privileged);
    } else {
        assert!(privileged);
    }
    assert_eq!(mode, 0o555);
    assert_outputs(&dir, true);
}

#[test]
fn checkpoint_rejections_follow_the_main_drain_even_when_snapshots_arrive_first() {
    let root = TestDir::temp();
    let file = root.join("partials");
    let body = frame(
        1.,
        &[],
        0,
        &[&unresolved_packet(), &unfinished_partial_packet()],
    );
    let mut input = Replay::default();
    input
        .checkpoint(9, 1000, &checkpoint_tables(&body))
        .data(0, 1000, &body)
        .checkpoint(2, 2000, &checkpoint_tables(&body));
    let bytes = input.finish();
    fs::write(&file, &bytes).unwrap();

    let mut main = Vec::new();
    let mut saved = Vec::new();
    let reader =
        ReplayReader::new(ReadOptions::default().with_checkpoints(CheckpointMode::Include));
    reader
        .read(&bytes, &mut |event: ReplayEvent<'_>| {
            match event {
                ReplayEvent::Records(rows) => main.extend_from_slice(rows.partials),
                ReplayEvent::Checkpoint(CheckpointEvent::Records { records, .. }) => {
                    saved.extend_from_slice(records.partials)
                }
                _ => {}
            }
            Ok::<_, ()>(())
        })
        .unwrap();
    assert_eq!(main.len(), 1);
    assert_eq!(saved.len(), 2);
    assert_eq!(saved[0].checkpoint_id.as_deref(), Some("checkpoint9"));
    assert_eq!(saved[1].checkpoint_id.as_deref(), Some("checkpoint2"));
    let mut expected = Vec::new();
    let mut writer = PartialWriter::new(&mut expected).unwrap();
    writer.push_slice(&main).unwrap();
    writer.push_slice(&saved).unwrap();
    writer.finish().unwrap();

    let dest = root.join("tx");
    let request = ExportRequest::new(&file, &dest).with_checkpoints(true);
    for serial in [true, false] {
        let receipt = publish(request.with_low_resource(serial)).unwrap();
        let stats = receipt.tables;
        assert_eq!(stats.partials.rows, 3);
        assert_eq!(stats.main_partials.rows, 1);
        assert_eq!(stats.checkpoints.unwrap().partials.rows, 2);
        let quality = &manifest(&dest)["quality"];
        assert_eq!(quality["partial_rows"], 1);
        assert_eq!(quality["checkpoints"]["checkpoint_partial_rows"], 2);
        assert!(fs::read(dest.join("partials.parquet")).unwrap() == expected);
    }
}

#[test]
fn progress_reports_stage_order_and_replacement_drops_only_old_snapshot_tables() {
    let root = TestDir::temp();
    let file = replay(&root);
    let dir = root.join("output");
    fs::create_dir(&dir).unwrap();
    for serial in [false, true] {
        let mut args = vec![
            "export",
            "--checkpoints",
            "--out",
            name(&dir),
            "--progress",
            name(&file),
        ];
        if serial {
            args.push("--low-resource");
        }
        let run = invoke(&args);
        assert!(run.code(0).out.is_empty());
        assert_outputs(&dir, true);
        let mut phases: Vec<_> = run
            .err
            .lines()
            .filter_map(|line| line.strip_prefix("export: "))
            .collect();
        assert!(phases.iter().any(|s| s.starts_with("main 100% (")));
        phases.retain(|s| !s.starts_with("main "));
        let mut expected = ["main", "checkpoints", "finishing tables", "complete"];
        if serial {
            expected.swap(1, 2);
        }
        assert_eq!(phases, expected);
        assert!(run.err.contains("=== Export complete ==="));
        assert!(!run.err.contains("DROPPED TABLE:"));
    }
    let main = invoke(&["export", "--out", name(&dir), "--", name(&file)]);
    assert!(main.code(0).out.is_empty());
    assert!(!main.err.contains("export: main"));
    assert!(main.err.contains("DROPPED TABLE:"));
    for table in CHECKPOINT_TABLES {
        assert!(main.err.contains(table));
    }
    assert_outputs(&dir, false);
    assert_eq!(
        manifest(&dir)["quality"].get("checkpoints"),
        Some(&Value::Null)
    );
    assert_eq!(entry_count(&root), 2);
}

struct Intercept<'a, F> {
    output: Vec<u8>,
    signal: &'a str,
    action: Option<F>,
}

impl<F: FnOnce()> Write for Intercept<'_, F> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.output.extend_from_slice(bytes);
        if self.output.ends_with(self.signal.as_bytes()) {
            if let Some(f) = self.action.take() {
                f();
            }
        }
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn interrupt(args: &[&str], signal: &str, action: impl FnOnce()) -> Run {
    let mut err = Intercept {
        output: Vec::new(),
        signal,
        action: Some(action),
    };
    let mut out = Vec::new();
    let status = cli::run(&argv(args), &mut out, &mut err);
    assert!(err.action.is_none(), "missing signal {signal}");
    Run {
        status,
        out: String::from_utf8(out).unwrap(),
        err: String::from_utf8(err.output).unwrap(),
    }
}

#[test]
fn cancellation_at_all_progress_boundaries_preserves_the_previous_export() {
    let root = TestDir::temp();
    let file = replay(&root);
    let dest = root.join("tables");
    let stop = root.join("cancel");
    let original = publish(ExportRequest::new(&file, &dest)).unwrap();
    let prior = fs::read(original.manifest_path()).unwrap();
    let message = "export cancelled before publication";
    let mut args = vec![
        "export",
        "--checkpoints",
        "--progress",
        "--out",
        name(&dest),
        "--cancel-file",
        name(&stop),
        name(&file),
    ];
    fs::write(&stop, []).unwrap();
    let early = invoke(&args);
    assert_eq!(early.error(), message);
    assert!(early.out.is_empty() && early.err.is_empty());
    for serial in [false, true] {
        if serial {
            args.push("--low-resource");
        }
        for phase in ["main", "finishing tables", "checkpoints"] {
            fs::remove_file(&stop).unwrap();
            let run = interrupt(&args, &format!("export: {phase}\n"), || {
                fs::write(&stop, []).unwrap()
            });
            assert_eq!(run.error(), message);
            assert!(run.out.is_empty() && !run.err.contains("export: complete"));
            assert_eq!(fs::read(original.manifest_path()).unwrap(), prior);
            assert_outputs(&dest, false);
            assert_eq!(entry_count(&root), 3);
        }
    }
}

#[test]
fn unwinding_in_a_progress_writer_joins_workers_before_discarding_staging() {
    let root = TestDir::temp();
    let file = replay(&root);
    let dir = root.join("table");
    let receipt = publish(ExportRequest::new(&file, &dir)).unwrap();
    let untouched = fs::read(receipt.manifest_path()).unwrap();
    let len = fs::metadata(&file).unwrap().len();
    let stop = format!("export: main 100% ({len}/{len} bytes)\n");
    let args = [
        "export",
        "--progress",
        "--checkpoints",
        "--out",
        name(&dir),
        name(&file),
    ];
    let panic = std::panic::catch_unwind(|| {
        interrupt(&args, &stop, || panic!("progress receiver panicked"));
    })
    .unwrap_err();
    assert_eq!(
        panic.downcast_ref::<&str>(),
        Some(&"progress receiver panicked")
    );
    assert_eq!(entry_count(&root), 2);
    assert_eq!(fs::read(receipt.manifest_path()).unwrap(), untouched);
    assert_outputs(&dir, false);
}

#[test]
fn failed_main_or_checkpoint_pass_cannot_publish_an_incomplete_output() {
    let root = TestDir::temp();
    let source = replay(&root);
    let target = root.join("destination");
    let request = ExportRequest::new(&source, &target);
    let receipt = publish(request).unwrap();
    let original = fs::read(receipt.manifest_path()).unwrap();
    for bad_main in [false, true] {
        let mut input = Replay::default();
        input.checkpoint(0, 1000, b"invalid");
        if bad_main {
            input.push_chunk(1, &[0]);
        }
        fs::write(&source, input.finish()).unwrap();
        let mut messages = Vec::new();
        for serial in [false, true] {
            let error =
                publish(request.with_low_resource(serial).with_checkpoints(true)).unwrap_err();
            messages.push(error.to_string());
            assert_eq!(fs::read(receipt.manifest_path()).unwrap(), original);
            assert_eq!(entry_count(&root), 2);
        }
        assert_eq!(messages[0], messages[1]);
        assert_eq!(messages[0].starts_with("checkpoint "), !bad_main);
    }
}

#[test]
fn changing_the_destination_before_publication_preserves_both_copies() {
    for replacing in [false, true] {
        let root = TestDir::temp();
        let file = replay(&root);
        let dest = root.join("result");
        let original = root.join("original");
        if replacing {
            publish(ExportRequest::new(&file, &dest)).unwrap();
        }
        let args = ["export", "--progress", "--out", name(&dest), name(&file)];
        let run = interrupt(&args, "export: finishing tables\n", || {
            if replacing {
                fs::rename(&dest, &original).unwrap();
            }
            fs::create_dir(&dest).unwrap();
            fs::write(dest.join("keep"), b"mine").unwrap();
        });
        let error = run.error();
        assert!(error.contains("completed export kept at"));
        assert_eq!(fs::read(dest.join("keep")).unwrap(), b"mine");
        if replacing {
            assert_outputs(&original, false);
        }
        let staged = fs::read_dir(&root)
            .unwrap()
            .map(|e| e.unwrap())
            .find(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with(".result.vrfkit-staging-")
            })
            .unwrap();
        assert_outputs(&staged.path(), false);
    }
}

#[cfg(all(target_os = "linux", target_pointer_width = "64"))]
#[test]
fn low_resource_mode_does_not_need_worker_threads() {
    let root = TestDir::temp();
    let file = replay(&root);
    let dest = root.join("tables");
    let run = |serial| {
        let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_vrfkit"));
        cmd.env("RUST_MIN_STACK", (1u64 << 62).to_string()).args([
            "export",
            "--checkpoints",
            "--out",
            name(&dest),
        ]);
        if serial {
            cmd.arg("--low-resource");
        }
        cmd.arg(&file).output().unwrap()
    };
    let parallel = run(false);
    assert_eq!(parallel.status.code(), Some(1));
    let err = String::from_utf8(parallel.stderr).unwrap();
    assert!(!err.contains("panicked"));
    assert!(err.contains("fields.parquet"));
    assert_eq!(entry_count(&root), 1);
    assert!(run(true).status.success());
    assert_outputs(&dest, true);
}

#[test]
fn destination_checks_cover_roots_foreign_entries_and_the_replay_itself() {
    let root = TestDir::temp();
    let file = replay(&root);
    let dir = root.join("output");
    fs::create_dir(&dir).unwrap();
    let error = |dest: &Path| {
        publish(ExportRequest::new(&file, dest))
            .unwrap_err()
            .terminal_message()
            .into_owned()
    };
    for invalid in [Path::new("."), Path::new(".."), Path::new("/")] {
        assert!(error(invalid).contains("does not end in a directory name"));
    }
    assert!(error(&file).contains("exists but is not a directory"));
    for i in (0..12).rev() {
        fs::write(dir.join(format!("item-{i:02}")), b"unrelated").unwrap();
    }
    let message = error(&dir);
    assert!(message.contains("12 entries an export does not write"));
    assert!(message.contains("item-00, item-01") && message.contains("item-07, and 4 more"));
    assert!(!message.contains("item-08"));
    assert_eq!(entry_count(&dir), 12);

    let dir = root.join("candidate");
    fs::create_dir(&dir).unwrap();
    let nested = dir.join(MAIN_TABLES[0]);
    fs::create_dir(&nested).unwrap();
    assert!(error(&dir).contains("1 entry an export does not write"));
    fs::remove_dir(&nested).unwrap();
    fs::write(&nested, stream()).unwrap();
    for malformed in [b"{}".as_slice(), b"[]", b"null"] {
        fs::write(dir.join(MANIFEST), malformed).unwrap();
        assert!(error(&dir).contains("needs a regular vrfkit manifest.json"));
    }
    let reason = publish(ExportRequest::new(&nested, &dir))
        .unwrap_err()
        .to_string();
    assert!(reason.contains("contains the input replay"));
    assert_eq!(fs::read(&nested).unwrap(), stream());
    fs::File::create(dir.join(MANIFEST))
        .unwrap()
        .set_len((128 << 20) + 1)
        .unwrap();
    assert!(error(&dir).contains("exceeds 128 MiB"));
    assert_eq!(entry_count(&root), 3);
}

#[cfg(unix)]
#[test]
fn symlinks_and_hard_linked_members_are_never_export_destinations() {
    use std::os::unix::fs::symlink;
    let root = TestDir::temp();
    let file = replay(&root);
    let dir = root.join("tables");
    let link = root.join("alias");
    symlink(&dir, &link).unwrap();
    let through_link = ExportRequest::new(&file, &link);
    assert!(
        publish(through_link)
            .unwrap_err()
            .to_string()
            .contains("does not exist")
    );
    assert!(!dir.exists());
    fs::create_dir(&dir).unwrap();
    assert!(
        publish(through_link)
            .unwrap_err()
            .to_string()
            .contains("symbolic link")
    );
    assert!(publish(ExportRequest::new(&file, &link.join("new"))).is_err());
    assert_eq!(entry_count(&dir), 0);
    let direct = ExportRequest::new(&file, &dir);
    publish(direct).unwrap();
    for key in [MANIFEST, MAIN_TABLES[0]] {
        let member = dir.join(key);
        let old = root.join("saved");
        fs::rename(&member, &old).unwrap();
        for soft in [true, false] {
            if soft {
                symlink(&old, &member).unwrap();
            } else {
                fs::hard_link(&old, &member).unwrap();
            }
            assert!(publish(direct).unwrap_err().to_string().contains("1 entry"));
            assert_eq!(fs::read(&member).unwrap(), fs::read(&old).unwrap());
            fs::remove_file(&member).unwrap();
        }
        fs::rename(&old, &member).unwrap();
    }
    assert!(link.is_symlink());
    assert_outputs(&dir, false);
}

#[cfg(unix)]
#[test]
fn replacement_stages_privately_then_preserves_the_original_directory_mode() {
    use std::os::unix::fs::PermissionsExt;
    let root = TestDir::temp();
    let file = replay(&root);
    let dir = root.join("out");
    let dot = dir.join(".");
    let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
    let control = root.join("ordinary");
    fs::create_dir(&control).unwrap();
    publish(ExportRequest::new(&file, &dot)).unwrap();
    assert_eq!(mode(&dir), mode(&control));
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o750)).unwrap();
    let args = ["export", "--out", name(&dot), name(&file), "--progress"];
    interrupt(&args, "export: main\n", || {
        let stage = fs::read_dir(&root)
            .unwrap()
            .map(|e| e.unwrap())
            .find(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with(".out.vrfkit-staging-")
            })
            .unwrap();
        assert_eq!(mode(&stage.path()) & 0o077, 0);
    })
    .code(0);
    assert_eq!(mode(&dir), 0o750);
    assert_outputs(&dir, false);
}

#[test]
fn interrupted_siblings_are_reported_without_modifying_them() {
    let root = TestDir::temp();
    let file = replay(&root);
    let dest = root.join("out");
    let stage = root.join(".out.vrfkit-staging-12-4");
    let old = root.join(".out.vrfkit-previous-18-2");
    let other = root.join(".out.vrfkit-previous-18-2-note");
    for dir in [&stage, &old, &other] {
        fs::create_dir(dir).unwrap();
        fs::write(dir.join("keep"), b"keep").unwrap();
    }
    let args = ["export", name(&file), "--out", name(&dest)];
    let first = invoke(&args);
    assert!(first.code(0).err.contains("may be the only copy"));
    assert!(first.err.contains("was interrupted or is still running"));
    assert!(!first.err.contains(name(&other)));
    fs::write(stage.join(MANIFEST), []).unwrap();
    let second = invoke(&args);
    assert!(second.code(0).err.contains("complete, unpublished export"));
    assert!(
        second
            .err
            .contains("1 entry an export does not write (keep)")
    );
    for dir in [stage, old, other] {
        assert_eq!(fs::read(dir.join("keep")).unwrap(), b"keep");
    }
    assert_outputs(&dest, false);
}

#[cfg(windows)]
#[test]
fn windows_refuses_hard_links_to_the_open_replay_and_between_tables() {
    let root = TestDir::temp();
    let file = replay(&root);
    let dest = root.join("out");
    let request = ExportRequest::new(&file, &dest);
    publish(request).unwrap();
    let member = dest.join(MAIN_TABLES[1]);
    for from in [&file, &dest.join(MAIN_TABLES[0])] {
        fs::remove_file(&member).unwrap();
        fs::hard_link(from, &member).unwrap();
        assert!(publish(request).is_err());
        assert_eq!(fs::read(&member).unwrap(), fs::read(from).unwrap());
    }
    assert_eq!(fs::read(&file).unwrap(), stream());
}

#[cfg(windows)]
#[test]
fn windows_embedded_drive_cannot_redirect_export_to_the_working_directory() {
    use std::path::{Component, Prefix};
    let root = TestDir::temp();
    let file = replay(&root);
    let Some(Component::Prefix(prefix)) = root.components().next() else {
        unreachable!()
    };
    let drive = match prefix.kind() {
        Prefix::Disk(drive) | Prefix::VerbatimDisk(drive) => char::from(drive),
        _ => return, // No drive-relative spelling on a share.
    };
    let malformed = format!(r"nested\{drive}:tables");
    let run = std::process::Command::new(env!("CARGO_BIN_EXE_vrfkit"))
        .current_dir(&root)
        .args(["export", "--out", &malformed, "--", name(&file)])
        .output()
        .unwrap();
    assert_eq!(run.status.code(), Some(1));
    assert!(
        String::from_utf8(run.stderr)
            .unwrap()
            .contains("reserved Windows name")
    );
    assert_eq!(entry_count(&root), 1);
}

#[cfg(any(target_os = "linux", windows))]
#[test]
fn a_full_length_directory_name_supports_new_output_and_replacement() {
    let root = TestDir::temp();
    let file = replay(&root);
    let dest = root.join("a".repeat(255));
    let request = ExportRequest::new(&file, &dest);
    publish(request).unwrap();
    assert_outputs(&dest, false);
    publish(request.with_checkpoints(true)).unwrap();
    assert_outputs(&dest, true);
    assert_eq!(entry_count(&root), 2);
}

#[test]
fn conversion_preserves_order_across_batches_interleaved_events_and_the_final_drain() {
    let root = TestDir::temp();
    let file = root.join("long");
    let mut source = Replay::default();
    let packet = unresolved_packet_with(10, &[true, false, true, false, true]);
    // Mix inline, small spilled and large payloads across recycled batches.
    let wide = unresolved_packet_with(10, &[true; 137]);
    let large = unresolved_packet_with(10, &[false; 1025]);
    let opens = [&packet, &wide, &large];
    let close = vrf_testkit::packet::Bunch::close(10, 0).packet();
    // Each open/close pair emits one field and two actor rows. End a full
    // batch immediately before the partial, with no intervening event.
    let per_chunk = 1536;
    for chunk in 0..4 {
        let mut frames = Vec::new();
        for i in 0..per_chunk {
            let id = chunk * per_chunk + i + 10;
            let open = opens[i as usize % opens.len()];
            frames.extend_from_slice(&frame(id as f32, &[], 0, &[open, &close]));
        }
        source
            .event(&EventKind::RoundStarted(0).at(chunk))
            .data(chunk, chunk + 1, &frames);
    }
    let tail = frame(6500., &[], 0, &[&unfinished_partial_packet()]);
    source.data(4, 5, &tail);
    fs::write(&file, source.finish()).unwrap();
    let inline = root.join("inline");
    let queued = root.join("queued");
    let a = publish(ExportRequest::new(&file, &inline).with_low_resource(true)).unwrap();
    let b = publish(ExportRequest::new(&file, &queued)).unwrap();
    assert_eq!(a.tables, b.tables);
    assert_eq!(a.tables.fields.rows, 6144);
    assert_eq!(a.tables.actors.rows, 12288);
    assert_eq!(a.tables.events.rows, 4);
    assert_eq!(a.tables.main_partials.rows, 1);
    for table in MAIN_TABLES {
        assert!(
            fs::read(inline.join(table)).unwrap() == fs::read(queued.join(table)).unwrap(),
            "{table}"
        );
    }
}

#[test]
fn a_packet_larger_than_the_conversion_budget_keeps_both_neighbors_in_order() {
    use vrf_testkit::{BitBuf, BitWrite};
    let root = TestDir::temp();
    let input = root.join("wide");
    let mut replay = Replay::default();
    let path = "schema.".repeat(32 * 1024);
    let mut payload = BitBuf::new();
    payload.int_packed(3);
    for _ in 0..8 {
        payload.bit(false).bit(true).sized(&[false; 7]);
    }
    let middle = reliable_packet(9, &payload, true, None);
    let before = unresolved_packet_with(8, &[false; 7]);
    let after = unresolved_packet_with(10, &[false; 7]);
    replay.data(
        1,
        2,
        &actor_frame(1.0, &[], 3, &path, &[&before, &middle, &after]),
    );
    let bytes = replay.finish();
    let mut charges = Vec::new();
    ReplayReader::default()
        .read(&bytes, &mut |event: ReplayEvent<'_>| {
            if let ReplayEvent::Records(records) = event {
                charges.push(
                    records
                        .fields
                        .iter()
                        .map(|f| f.variable_bytes())
                        .sum::<usize>(),
                );
            }
            Ok::<_, ()>(())
        })
        .unwrap();
    assert_eq!(charges.len(), 3);
    assert!(charges[0] < 1 << 20 && charges[1] > 1 << 20 && charges[2] < 1 << 20);
    fs::write(&input, bytes).unwrap();
    let inline = root.join("inline");
    let queued = root.join("queued");
    let a = publish(ExportRequest::new(&input, &inline).with_low_resource(true)).unwrap();
    let b = publish(ExportRequest::new(&input, &queued)).unwrap();
    assert_eq!(a.tables, b.tables);
    for table in MAIN_TABLES {
        assert!(
            fs::read(inline.join(table)).unwrap() == fs::read(queued.join(table)).unwrap(),
            "{table}"
        );
    }
}
