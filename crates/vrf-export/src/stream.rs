#![forbid(unsafe_code)]

//! Callback adapters and completion order for the two export passes.

mod events;
mod partials;

use std::fs::File;
use std::io::{self, Write};
use std::path::Path;

use vrf_container::EventChunk;
use vrf_records::{CheckpointDeclaration, Registry};

use crate::record::*;
use crate::tables::*;
use crate::{ExportError, FileStats, Table, TableWriter};

pub use events::EventStats;
use partials::SavedPartials;
pub use partials::{MAX_CHECKPOINT_PARTIAL_BYTES, PartialStats};

type Result<T = ()> = std::result::Result<T, ExportError>;

/// A file in an existing, caller-owned staging directory. Parquet buffers
/// writes internally and flushes once after its footer. Sync that exact
/// handle, including when it belongs to an encoder thread.
pub struct StagedFile(File);

impl Write for StagedFile {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.0.write(data)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()?;
        self.0.sync_all()
    }
}

fn create_in(directory: &Path) -> impl FnMut(&'static str) -> Result<StagedFile> + '_ {
    |name| {
        File::create_new(directory.join(name))
            .map(StagedFile)
            .map_err(|error| ExportError::Io(error).at(name))
    }
}

fn open<T: Table, W: Write + Send + 'static>(
    create: &mut impl FnMut(&'static str) -> Result<W>,
    serial: bool,
) -> Result<TableWriter<T, W>> {
    let sink = create(T::FILE_NAME)?;
    if serial {
        TableWriter::new(sink)
    } else if matches!(
        T::FILE_NAME,
        FieldsTable::FILE_NAME | MovementTable::FILE_NAME
    ) {
        // Absorb short bursts while the encoder compresses a row group.
        // The worker handles batches above 2 MiB synchronously.
        TableWriter::with_queue(sink, 4)
    } else {
        TableWriter::threaded(sink)
    }
}

/// Per-file receipts for a complete output, with both partial sources
/// accounted separately even though they share a physical file.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct TableStats {
    pub fields: FileStats,
    pub movement: FileStats,
    pub actors: FileStats,
    pub net_guids: FileStats,
    pub events: FileStats,
    pub partials: FileStats,
    pub main_partials: PartialStats,
    pub event_stats: EventStats,
    pub checkpoints: Option<CheckpointFileStats>,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct CheckpointFileStats {
    pub fields: FileStats,
    pub actors: FileStats,
    pub net_guids: FileStats,
    pub blocks: FileStats,
    pub guid_entries: FileStats,
    pub export_groups: FileStats,
    pub export_fields: FileStats,
    pub partials: PartialStats,
}

/// Main output. Only fields and movement use threads in parallel mode.
pub struct MainWriters<W: Write + Send = StagedFile> {
    fields: FieldWriter<W>,
    movement: MovementWriter<W>,
    actors: ActorWriter<W>,
    events: EventWriter<W>,
    net_guids: NetGuidWriter<W>,
    partials: PartialWriter<W>,
    main_partials: PartialStats,
    event_stats: EventStats,
}

/// The main stream has ended. Only saved partials may still be appended.
#[must_use = "finish the shared partials table before publishing"]
pub struct PendingPartials<W: Write + Send = StagedFile> {
    partials: PartialWriter<W>,
    stats: TableStats,
}

impl MainWriters {
    /// Create new files exclusively. The caller owns staging and rollback.
    pub fn create(directory: &Path, serial: bool) -> Result<Self> {
        Self::new(create_in(directory), serial)
    }
}

impl<W: Write + Send + 'static> MainWriters<W> {
    /// Use a caller-supplied sink factory keyed by the full table filename.
    pub fn new(mut create: impl FnMut(&'static str) -> Result<W>, serial: bool) -> Result<Self> {
        Ok(Self {
            fields: open(&mut create, serial)?,
            movement: open(&mut create, serial)?,
            actors: open(&mut create, true)?,
            events: open(&mut create, true)?,
            net_guids: open(&mut create, true)?,
            partials: open(&mut create, true)?,
            main_partials: PartialStats::default(),
            event_stats: EventStats::default(),
        })
    }

    /// Append one borrowed packet, including any final partial-only callback.
    pub fn records(
        &mut self,
        fields: &[FieldRecord],
        movement: &[MovementRecord],
        actors: &[ActorRecord],
        partials: &[PartialRecord],
    ) -> Result {
        self.fields.push_slice(fields)?;
        self.movement.push_moves(movement)?;
        self.actors.push_slice(actors)?;
        for row in partials {
            if row.checkpoint_id.is_some() {
                return Err(ExportError::Usage(
                    "checkpoint partial in main stream".into(),
                ));
            }
            self.partials.push_main(row)?;
            self.main_partials.record(row);
        }
        Ok(())
    }

    pub fn event(&mut self, event: EventChunk<'_>) -> Result {
        let payload = event.payload;
        self.events
            .push_event(&self.event_stats.metadata(event), payload)
    }

    /// Complete the main pass using final mappings in ascending GUID order.
    pub fn finish(self, net_guids: &[NetGuidRecord]) -> Result<PendingPartials<W>> {
        self.finish_tables(|writer| writer.push_slice(net_guids))
    }

    /// Sort borrowed registry entries, detaching one path at a time.
    pub fn finish_registry(self, registry: &Registry) -> Result<PendingPartials<W>> {
        self.finish_tables(|writer| writer.push_batch(sorted_guids(registry)))
    }

    fn finish_tables(
        mut self,
        write_guids: impl FnOnce(&mut NetGuidWriter<W>) -> Result,
    ) -> Result<PendingPartials<W>> {
        // Let both encoders drain and sync while we write the smaller tables.
        // Each join still takes precedence over any subsequent table error.
        let (fields, (movement, (actors, events, net_guids))) = self.fields.finish_while(|| {
            self.movement.finish_while(|| {
                let actors = self.actors.finish()?;
                let events = self.events.finish()?;
                write_guids(&mut self.net_guids)?;
                Ok((actors, events, self.net_guids.finish()?))
            })
        })?;
        let stats = TableStats {
            fields,
            movement,
            actors,
            events,
            net_guids,
            event_stats: self.event_stats,
            main_partials: self.main_partials,
            ..Default::default()
        };
        Ok(PendingPartials {
            partials: self.partials,
            stats,
        })
    }
}

fn sorted_guids(registry: &Registry) -> impl Iterator<Item = NetGuidRecord> + '_ {
    let mut entries = registry.net_guid_entries();
    entries.sort_unstable_by_key(|entry| entry.net_guid);
    entries.into_iter().map(NetGuidRecord::from)
}

impl<W: Write + Send> PendingPartials<W> {
    /// Pass None for main-only export and Some even for an empty saved pass.
    pub fn finish(mut self, checkpoints: Option<CompletedCheckpoints>) -> Result<TableStats> {
        if let Some(mut saved) = checkpoints {
            saved.stats.partials = saved.partials.append_to(&mut self.partials)?;
            self.stats.checkpoints = Some(saved.stats);
        }
        self.stats.partials = self.partials.finish()?;
        Ok(self.stats)
    }
}

/// One writer set for all snapshots in physical order. The decoder owns
/// per-snapshot registries, channels, and cumulative block row offsets.
pub struct CheckpointWriters<W: Write + Send = StagedFile> {
    fields: CheckpointFieldWriter<W>,
    actors: CheckpointActorWriter<W>,
    net_guids: CheckpointNetGuidWriter<W>,
    blocks: CheckpointBlockWriter<W>,
    guid_entries: CheckpointGuidEntryWriter<W>,
    export_groups: CheckpointExportGroupWriter<W>,
    export_fields: CheckpointExportFieldWriter<W>,
    partials: SavedPartials,
}

#[must_use = "pass this to PendingPartials::finish"]
pub struct CompletedCheckpoints {
    stats: CheckpointFileStats,
    partials: SavedPartials,
}

impl CheckpointWriters {
    /// Create new checkpoint files in the caller's staging directory.
    pub fn create(directory: &Path, serial: bool) -> Result<Self> {
        Self::new(create_in(directory), serial)
    }
}

impl<W: Write + Send + 'static> CheckpointWriters<W> {
    /// Only checkpoint fields use a thread in parallel mode.
    pub fn new(mut create: impl FnMut(&'static str) -> Result<W>, serial: bool) -> Result<Self> {
        Ok(Self {
            fields: open(&mut create, serial)?,
            actors: open(&mut create, true)?,
            net_guids: open(&mut create, true)?,
            blocks: open(&mut create, true)?,
            guid_entries: open(&mut create, true)?,
            export_groups: open(&mut create, true)?,
            export_fields: open(&mut create, true)?,
            partials: SavedPartials::default(),
        })
    }

    pub fn declaration(&mut self, declaration: &CheckpointDeclaration) -> Result {
        match declaration {
            CheckpointDeclaration::GuidEntry(row) => self.guid_entry(row),
            CheckpointDeclaration::ExportGroup(row) => self.export_group(row),
            CheckpointDeclaration::ExportField(row) => self.export_field(row),
        }
    }

    pub fn guid_entry(&mut self, row: &CheckpointGuidEntryRecord) -> Result {
        self.guid_entries.push_ref(row)
    }

    pub fn export_group(&mut self, row: &CheckpointExportGroupRecord) -> Result {
        self.export_groups.push_ref(row)
    }

    pub fn export_field(&mut self, row: &CheckpointExportFieldRecord) -> Result {
        self.export_fields.push_ref(row)
    }

    /// Movement remains a checkpoint quality counter and has no saved table.
    pub fn records(
        &mut self,
        id: &CheckpointIdentity,
        fields: &[FieldRecord],
        actors: &[ActorRecord],
        blocks: &[CheckpointBlockRecord],
        partials: &[PartialRecord],
    ) -> Result {
        self.packet(id, fields, actors, blocks)?;
        self.partials.store(id, partials)
    }

    /// Like [Self::records], moving the rejected payloads into the deferred
    /// buffer. A refused packet leaves the caller's partials intact.
    pub fn records_draining_partials(
        &mut self,
        id: &CheckpointIdentity,
        fields: &[FieldRecord],
        actors: &[ActorRecord],
        blocks: &[CheckpointBlockRecord],
        partials: &mut Vec<PartialRecord>,
    ) -> Result {
        self.packet(id, fields, actors, blocks)?;
        self.partials.drain(id, partials)
    }

    fn packet(
        &mut self,
        id: &CheckpointIdentity,
        fields: &[FieldRecord],
        actors: &[ActorRecord],
        blocks: &[CheckpointBlockRecord],
    ) -> Result {
        self.blocks.push_slice(blocks)?;
        self.fields.push_checkpoint(id, fields)?;
        self.actors.push_checkpoint(id, actors)
    }

    /// Append one completed snapshot's final GUID-sorted mappings.
    pub fn net_guids(&mut self, id: &CheckpointIdentity, rows: &[NetGuidRecord]) -> Result {
        self.net_guids.push_checkpoint(id, rows)
    }

    pub fn registry(&mut self, id: &CheckpointIdentity, registry: &Registry) -> Result {
        for row in sorted_guids(registry) {
            self.net_guids
                .push_checkpoint(id, std::slice::from_ref(&row))?;
        }
        Ok(())
    }

    /// Release the small encoders before flushing the remaining field group.
    pub fn finish(self) -> Result<CompletedCheckpoints> {
        let stats = CheckpointFileStats {
            actors: self.actors.finish()?,
            net_guids: self.net_guids.finish()?,
            blocks: self.blocks.finish()?,
            guid_entries: self.guid_entries.finish()?,
            export_groups: self.export_groups.finish()?,
            export_fields: self.export_fields.finish()?,
            fields: self.fields.finish()?,
            partials: PartialStats::default(),
        };
        Ok(CompletedCheckpoints {
            stats,
            partials: self.partials,
        })
    }
}
