#![forbid(unsafe_code)]

use std::io::{self, Write};
use vrf_export::{
    ActorRecord, ActorWriter, CheckpointActorRecord, CheckpointActorWriter, CheckpointActorsTable,
    CheckpointIdentity, ExportError, Table,
};

fn actor() -> ActorRecord {
    ActorRecord {
        event: "open",
        ..ActorRecord::default()
    }
}

#[test]
fn repeated_checkpoint_identifiers_are_charged_before_arrow_expansion() {
    let width = 1 << 20;
    let record = CheckpointActorRecord {
        checkpoint: CheckpointIdentity::new(1, "x".repeat(width)),
        actor: actor(),
    };
    assert_eq!(CheckpointActorsTable::retained_bytes(&record), width);
    // Only one backing string. The logical column crosses i32::MAX by
    // one byte, so admission must fail before Arrow allocates its buffer.
    let rows = vec![record; i32::MAX as usize / width + 1];
    let refusal = CheckpointActorsTable::build_batch(&rows).unwrap_err();
    assert!(matches!(refusal, ExportError::Usage(message) if message.contains("offset")));

    let mut output = Vec::new();
    let mut writer = CheckpointActorWriter::new(&mut output).unwrap();
    let per_group = CheckpointActorsTable::MAX_BUFFERED_BYTES / width;
    for (i, row) in rows.iter().take(per_group + 1).enumerate() {
        writer.push_ref(row).unwrap();
        assert_eq!(writer.pending_bytes(), ((i + 1) % per_group) * width);
    }
    let stats = writer.finish().unwrap();
    assert_eq!(stats.row_groups, 2);
    assert_eq!(stats.rows, per_group as u64 + 1);
    assert_eq!(stats.bytes, output.len() as u64);
    assert!(output.starts_with(b"PAR1") && output.ends_with(b"PAR1"));
}

struct ShortWriter {
    remaining: usize,
}

impl Write for ShortWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.remaining == 0 {
            return Err(io::Error::other("synthetic write limit"));
        }
        let accepted = bytes.len().min(self.remaining);
        self.remaining -= accepted;
        Ok(accepted)
    }

    fn flush(&mut self) -> io::Result<()> {
        Err(io::Error::other("synthetic flush failure"))
    }
}

#[test]
fn short_writes_and_failed_flushes_cannot_report_a_completed_table() {
    assert!(matches!(
        ActorWriter::with_row_group_size(Vec::new(), 0),
        Err(ExportError::Usage(_))
    ));
    for threaded in [false, true] {
        for remaining in [0, 17, usize::MAX] {
            let sink = ShortWriter { remaining };
            let mut writer = if threaded {
                ActorWriter::threaded(sink)
            } else {
                ActorWriter::new(sink)
            }
            .unwrap();
            writer.push(actor()).unwrap();
            let error = writer.finish().unwrap_err().to_string();
            assert!(error.contains("actors.parquet"));
            if remaining == usize::MAX {
                assert!(error.contains("synthetic flush failure"));
            } else {
                assert!(error.contains("synthetic write limit"));
            }
        }
    }
}
