//! Rejected fragments and abandoned partial payloads.

table! {
    PartialsTable, PartialWriter, PartialRecord, partials_schema_ref,
    group: 131_072,
    // No measured rows. Only strings use a dictionary.
    dictionary: ["source", "checkpoint_id", "payload_kind", "reason"],
    budget_mib: 8,
    bytes: |row| row.raw_bits
        .len()
        .saturating_add(row.checkpoint_id.as_deref().map_or(0, str::len)),
    initial_capacity: 256,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PartialRecord;

    fn row(bytes: usize) -> PartialRecord {
        PartialRecord {
            source: "main",
            checkpoint_id: None,
            payload_kind: "current_fragment",
            reason: "missing_initial",
            source_packet_id: 0,
            source_payload_bit_offset: 0,
            rejection_packet_id: Some(0),
            channel_index: 1,
            channel_sequence: 1,
            open: false,
            close: false,
            dormant: false,
            replication_paused: false,
            reliable: false,
            partial: true,
            partial_initial: false,
            partial_final: true,
            has_package_map_exports: false,
            has_must_be_mapped_guids: false,
            close_reason: 0,
            source_payload_bit_count: (bytes * 8) as i32,
            bit_count: (bytes * 8) as u64,
            raw_bits: vec![0; bytes],
        }
    }

    #[test]
    fn raw_payload_budget_flushes_before_growth_and_immediately_after_an_oversized_row() {
        use parquet::file::reader::{FileReader, SerializedFileReader};
        let path = std::env::temp_dir().join(format!(
            "vrfkit-partial-budget-{}.parquet",
            std::process::id()
        ));
        let file = std::fs::File::create(&path).unwrap();
        let mut writer = PartialWriter::new(file).unwrap();
        writer.push(row(5 * 1024 * 1024)).unwrap();
        assert_eq!(writer.buffered_rows(), 1);
        writer.push(row(5 * 1024 * 1024)).unwrap();
        assert_eq!(
            writer.buffered_rows(),
            1,
            "the first row flushed before adding the second"
        );
        writer.push(row(9 * 1024 * 1024)).unwrap();
        assert_eq!(
            writer.buffered_rows(),
            0,
            "an individually oversized row flushes immediately"
        );
        writer.finish().unwrap();
        let reader = SerializedFileReader::new(std::fs::File::open(&path).unwrap()).unwrap();
        assert_eq!(
            reader.num_row_groups(),
            3,
            "each byte-budget flush closes its row group"
        );
        std::fs::remove_file(path).unwrap();
    }
}
