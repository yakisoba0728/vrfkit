#![forbid(unsafe_code)]

//! Real checkpoint chunks, including reused checkpoint labels and actor ids.
use vrf_engine::{
    CheckpointEvent as Part, CheckpointMode, MovementMode, ReadOptions, ReplayEvent, ReplayReader,
    Route, Routes,
};
use vrf_game::review::saved::{self, Builder, Error, Selection};
use vrf_testkit::{
    Build, Replay,
    actor::{Actor, Spawn},
    frame::Frame,
    replication::guid,
    schema::{Group, Guid, Snapshot},
};

fn encoded(value: u32) -> Vec<u8> {
    let class = "/Game/Characters/Paprika/S0/Passive/Ability_Paprika_Passive_Telekinesis.Ability_Paprika_Passive_Telekinesis_C";
    let (package, leaf) = class.rsplit_once('.').unwrap();
    let schema = Snapshot {
        guids: vec![
            Guid::new(3, 0, package),
            Guid::new(5, 3, format!("Default__{leaf}")),
        ],
        groups: vec![Group::new(1, class, 62).field(61, "PulledEquippable", 3_530_381_729)],
    };
    let a = Actor::new(Build::V1311, 2, 8);
    let block = a.properties(&[(61, guid(value))]);
    let spawn = Spawn {
        archetype: 5,
        ..Spawn::default()
    };
    let frame = Frame::new(2.).bunch(a.open(Some(spawn), &block)).encode();
    schema.encode(&frame)
}

fn repeated() -> Vec<u8> {
    let mut replay = Replay::stored(Build::V1311);
    replay
        .checkpoint(4, 100, &encoded(12))
        .checkpoint(4, 100, &Snapshot::default().encode(&[]))
        .checkpoint(4, 100, &encoded(0))
        .checkpoint(4, 100, &encoded(7));
    replay.finish()
}

#[test]
fn saved_routes_preserve_existing_movement_and_wire_requests() {
    let base = ReadOptions::default()
        .with_routes(Routes::only(&[Route::BombBeep]))
        .with_movement(MovementMode::RowsWithWire);
    let extended = Selection::default().extend_options(base);
    assert_eq!(extended, base.with_checkpoints(CheckpointMode::Include));
    let full = Selection::all().extend_options(extended);
    assert_eq!(full, Selection::all().extend_options(full));
    assert_eq!(full.movement(), base.movement());
    assert_eq!(
        full.routes(),
        Routes::only(&[Route::BombBeep, Route::ActiveBlinds])
    );
    assert_eq!(
        Builder::default().requirements().movement(),
        MovementMode::Counts
    );
}

#[test]
fn saved_targets_obey_snapshot_scope_and_global_field_coordinates() {
    let bytes = repeated();
    let selected = Selection::all();
    let h = saved::read(&bytes, selected).unwrap().value;
    assert_eq!(
        saved::read_bounded(&mut &bytes[..], bytes.len(), selected)
            .unwrap()
            .value,
        h
    );
    assert_eq!(h.checkpoints.len(), 4);
    let empty = h.checkpoint(1).unwrap();
    assert_eq!(empty.fields, 1..1);
    assert_eq!(empty.actors, 1..1);
    assert!(empty.items.as_ref().unwrap().pulled_writes.is_empty());
    for (index, row, expected) in [(0, 0, 12), (2, 1, 0)] {
        let cp = h.for_field(row).unwrap();
        assert_eq!(cp.index, index);
        assert_eq!(cp.actors, row..row + 1);
        let items = cp.items.as_ref().unwrap();
        assert_eq!(items.pulled_writes.len(), 1);
        assert_eq!(items.pulled_writes[0].position.field_row_ordinal, row);
        assert_eq!(items.pulled_writes[0].value, Some(expected));
        assert!(cp.blind_position(0).is_none());
    }
    let odd = h.checkpoint(3).unwrap().items.as_ref().unwrap();
    assert!(odd.pulled_writes.is_empty());
    assert_eq!(odd.refused, [2]);
    assert!(h.for_field(3).is_none());
    assert!(h.checkpoint(4).is_none());
}

#[test]
fn saved_errors_stay_local_and_poison_subsequent_callbacks() {
    let bytes = repeated();
    for fault in 0..6 {
        let mut b = Builder::new(Selection::default());
        let expected = if fault == 0 {
            Error::Clock
        } else {
            Error::Incomplete
        };
        let mut failed = false;
        let summary = ReplayReader::new(b.requirements())
            .read(&bytes, &mut |event: ReplayEvent<'_>| {
                let result = match event {
                    ReplayEvent::Checkpoint(Part::Summary(summary)) if !failed => {
                        let mut summary = summary.clone();
                        match fault {
                            0 => summary.non_finite_frame_times = 1,
                            1 => summary.field_rows += 1,
                            2 => summary.actor_rows += 1,
                            3 => summary.packets = 0,
                            4 => summary.metadata.identity.checkpoint_index += 1,
                            _ => summary.metadata.identity.checkpoint_id = "another".into(),
                        }
                        failed = true;
                        b.observe(&ReplayEvent::Checkpoint(Part::Summary(&summary)))
                    }
                    _ => b.observe(&event),
                };
                assert_eq!(result, if failed { Err(expected) } else { Ok(()) });
                Ok::<_, ()>(())
            })
            .unwrap();
        assert!(failed);
        assert_eq!(b.finish(&summary), Err(expected));
    }
}
