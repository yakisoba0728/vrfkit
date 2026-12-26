use super::*;
use crate::{
    CheckpointEvent, CheckpointIdentity, CheckpointMetadata, FieldValue, ReadOptions, ReplayReader,
    ReplayRecords,
};
use vrf_bitio::BitReader;
use vrf_testkit::{BitWrite, BitWriter, replay_preamble};

const BUILD: &str = "++Ares-Core+release-13.11";
const CONTROLLER: &str =
    "/Game/Characters/_Core/BaseReplayController.BaseReplayController_C_ClassNetCache";

fn tracker(branch: &str) -> InputTimeline {
    let mut timeline = InputTimeline::default();
    let mut meta = vrf_container::parse_preamble(&replay_preamble()).unwrap();
    meta.header.replay_version.branch = branch.to_owned();
    assert!(
        timeline
            .observe(&ReplayEvent::Metadata(&meta))
            .unwrap()
            .is_empty()
    );
    timeline
}

fn field(actor: u32, name: &str, handle: u32, crc: u32, raw: Vec<u8>, value: i64) -> FieldRecord {
    FieldRecord {
        time_ms: 500,
        packet_id: 44,
        channel_index: 15,
        actor_net_guid: actor,
        object_net_guid: None,
        group_path: BOMB_PLAYER_STATE.into(),
        handle,
        field_name: Some(name.into()),
        compatible_checksum: Some(crc),
        bit_count: 8 * raw.len() as u32,
        raw_bits: Some(raw.into()),
        value: FieldValue::I64(value),
    }
}

fn id(state: u32, id: i32) -> FieldRecord {
    field(
        state,
        "PlayerId",
        14,
        2396673102,
        id.to_le_bytes().to_vec(),
        id.into(),
    )
}

fn spawn(state: u32, body: u8) -> FieldRecord {
    field(
        state,
        "SpawnedCharacter",
        198,
        1413303948,
        vec![body << 1],
        body.into(),
    )
}

fn slot() -> FieldRecord {
    let mut row = field(36, "ItemSlots", 2, 3092365079, vec![80], 40);
    row.group_path = "/Script/ShooterGame.AresInventory".into();
    row.object_net_guid = Some(38);
    row
}

fn single(item: u8) -> FieldRecord {
    let mut row = field(36, "Contents", 0, 914122246, vec![item << 1], item.into());
    row.group_path = "/Script/ShooterGame.ItemSlot".into();
    row.object_net_guid = Some(40);
    row
}

#[derive(Default)]
struct Batch {
    fields: Vec<FieldRecord>,
    values: Vec<Observation>,
}

impl Batch {
    fn append(
        &mut self,
        fields: impl IntoIterator<Item = FieldRecord>,
        route: Route,
        value: Value,
    ) {
        let start = self.fields.len();
        self.fields.extend(fields);
        self.values.push(Observation {
            fields: start..self.fields.len(),
            route,
            value: Ok(value),
        });
    }

    // One slot-0 press. Construct the actual typed value through its public decoder.
    fn capture(&mut self, pid: i32) {
        let mut player = id(48, pid);
        player.group_path = CONTROLLER.into();
        player.handle = 0;
        player.field_name = Some(format!("{}.PlayerID", crate::wire::INPUT_RPC).into());
        let mut data = player.clone();
        let bytes = [30, 17, 0, 0];
        data.field_name = Some(format!("{}.InputEventData", crate::wire::INPUT_RPC).into());
        data.compatible_checksum = Some(2690731358);
        data.value = FieldValue::None;
        data.raw_bits = Some(bytes.to_vec().into());
        let (raw, n) = BitWriter::new()
            .bit(false)
            .int_packed(1)
            .int_packed(32)
            .i32(pid)
            .int_packed(2)
            .int_packed(32)
            .bytes(&bytes)
            .int_packed(0)
            .finish();
        let value = Layout::for_branch(BUILD)
            .unwrap()
            .decode_rpc(BitReader::with_bit_len(&raw, n.into()).unwrap())
            .unwrap();
        self.append(
            [player, data],
            Route::InputCapture,
            Value::InputCapture(value),
        );
    }

    fn multi(&mut self, capacity: u32, writes: &[(u32, u32)]) {
        let mut w = BitWriter::new();
        w.int_packed(capacity);
        for &(i, guid) in writes {
            w.int_packed(i + 1)
                .int_packed(3)
                .int_packed(16)
                .int_packed(guid)
                .int_packed(0);
        }
        let (raw, bits) = w.int_packed(0).finish();
        let value = vrf_decode::replicated::multi_contents(&raw, bits).unwrap();
        let mut row = field(36, "MultiContents", 1, 3216223256, raw, 0);
        row.object_net_guid = Some(40);
        row.group_path = "/Script/ShooterGame.MultiItemSlot".into();
        row.value = FieldValue::None;
        self.append([row], Route::MultiContents, Value::MultiContents(value));
    }

    fn records(&self) -> ReplayRecords<'_> {
        ReplayRecords {
            schema: crate::PacketSchema::empty(),
            fields: &self.fields,
            wire_routes: crate::wire::Routes::ALL,
            wire_values: Some(&self.values),
            actors: &[],
            partials: &[],
            movement_count: 0,
            movement: &[],
            movement_provenance: &[],
            movement_wire: None,
        }
    }

    fn event(&self) -> ReplayEvent<'_> {
        ReplayEvent::Records(self.records())
    }
}

#[test]
fn exact_preceding_state_handles_duplicates_reassignment_and_clear_in_one_packet() {
    let mut b = Batch::default();
    b.capture(-5);
    b.fields.push(id(20, -5));
    b.capture(-5);
    b.fields.push(spawn(20, 36));
    b.capture(-5);
    b.fields.push(id(22, -5));
    b.capture(-5);
    b.fields.extend([id(22, 6), id(20, -5)]);
    b.capture(-5);
    b.fields.push(spawn(20, 0));
    b.capture(-5);
    let mut timeline = tracker(BUILD);
    let seen = timeline.observe(&b.event()).unwrap();
    assert_eq!(
        seen.iter()
            .map(|r| r.player_row_ordinal)
            .collect::<Vec<_>>(),
        [0, 3, 6, 9, 13, 16]
    );
    assert!(
        seen.iter()
            .all(|r| r.source.actor_net_guid == 48 && r.slot.is_none())
    );
    let claim = |ordinal, spawn| InputAssociation::PlayerState {
        player_state_net_guid: 20,
        state_id_row_ordinal: ordinal,
        spawn,
    };
    let body = Some(InputSpawn {
        character_net_guid: 36,
        spawn_row_ordinal: 5,
    });
    assert_eq!(
        seen.iter().map(|r| r.association).collect::<Vec<_>>(),
        [
            InputAssociation::UnknownPlayerId,
            claim(2, None),
            claim(2, body),
            InputAssociation::AmbiguousPlayerId,
            claim(12, body),
            claim(
                12,
                Some(InputSpawn {
                    character_net_guid: 0,
                    spawn_row_ordinal: 15
                })
            ),
        ]
    );
    assert_eq!(seen[5].association.character_net_guid(), None);
    assert_eq!(
        (
            timeline.summary.calls,
            timeline.summary.mapped,
            timeline.summary.slot_lookups
        ),
        (6, 2, 2)
    );
}

#[test]
fn bindings_and_explicit_clears_are_scoped_to_the_body_and_to_field_order() {
    let mut b = Batch::default();
    b.fields.extend([spawn(20, 36), id(20, 2)]);
    b.capture(2);
    b.fields.push(slot());
    let mut other = single(66);
    other.actor_net_guid = 42;
    b.fields.push(other);
    b.capture(2);
    b.fields.push(single(62));
    b.capture(2);
    b.fields.push(single(0));
    b.capture(2);
    let mut timeline = tracker(BUILD);
    let inputs = timeline.observe(&b.event()).unwrap();
    assert_eq!(inputs[0].slot, None);
    let selection = |contents| {
        Some(SlotSelection {
            inventory_net_guid: 38,
            slot_net_guid: 40,
            slot_row_ordinal: 4,
            contents,
        })
    };
    assert_eq!(inputs[1].slot, selection(SlotContents::Unknown));
    assert_eq!(
        inputs[2].slot,
        selection(SlotContents::Item {
            contents_row_ordinal: 8,
            item_net_guid: 62
        })
    );
    assert_eq!(
        inputs[3].slot,
        selection(SlotContents::Item {
            contents_row_ordinal: 11,
            item_net_guid: 0
        })
    );
    let inventory = timeline.inventory().unwrap();
    assert_eq!(inventory.slots().collect::<Vec<_>>(), [(36, 0)]);
    assert_eq!(
        inventory.lookup(36, 0, 1),
        selection(SlotContents::IndexUnavailable {
            contents_row_ordinal: 11
        })
    );
    assert_eq!(inventory.lookup(42, 0, 0), None);
}

#[test]
fn multi_replacement_preserves_the_tail_write_and_shrink_forgets_it() {
    let mut b = Batch::default();
    b.fields.extend([id(20, 1), spawn(20, 36), slot()]);
    b.multi(2, &[(0, 130), (1, 132)]);
    b.capture(1);
    b.multi(3, &[(2, 134)]);
    b.multi(3, &[(0, 136)]);
    b.capture(1);
    let mut timeline = tracker(BUILD);
    let mut hold = timeline
        .observe(&b.event())
        .unwrap()
        .iter()
        .map(|r| r.slot.unwrap().contents);
    let item = |contents_row_ordinal, item_net_guid| SlotContents::Item {
        contents_row_ordinal,
        item_net_guid,
    };
    assert_eq!(hold.next(), Some(item(3, 130)));
    assert_eq!(hold.next(), Some(item(7, 136)));
    let inventory = timeline.inventory().unwrap();
    assert_eq!(inventory.lookup(36, 0, 1).unwrap().contents, item(3, 132));
    assert_eq!(inventory.lookup(36, 0, 2).unwrap().contents, item(6, 134));
    let mut clear = Batch::default();
    clear.multi(0, &[]);
    clear.capture(1);
    for row in &mut clear.fields {
        row.packet_id += 1;
        row.time_ms -= 1;
    }
    let input = timeline.observe(&clear.event()).unwrap();
    assert_eq!(input[0].player_row_ordinal, 11);
    assert_eq!(
        input[0].slot.unwrap().contents,
        SlotContents::IndexUnavailable {
            contents_row_ordinal: 10
        }
    );
}

#[test]
fn no_silent_recovery_after_invalid_state_data_or_missing_sparse_base() {
    for bad in 0..16 {
        let mut batch = Batch::default();
        batch
            .fields
            .extend([id(20, 1), spawn(20, 36), slot(), single(18)]);
        batch.capture(1);
        match bad {
            0 => batch.fields[0].handle = 1,
            1 => batch.fields[0].value = FieldValue::I64(99),
            2 => batch.fields[1].handle = 195,
            3 => batch.fields[1].raw_bits = Some(vec![73, 0].into()),
            4 => batch.fields[0].object_net_guid = Some(10),
            5 => batch.fields[1].actor_net_guid = 0,
            6 => batch.fields[2].handle = u32::MAX,
            7 => batch.fields[2].compatible_checksum = Some(15587442),
            8 => batch.fields[3].object_net_guid = None,
            9 => batch.fields[3].value = FieldValue::Bool(true),
            10 => batch.multi(3, &[(2, 138)]),
            11 => batch.multi(2, &[(0, 130)]),
            12 => batch.values[0].value = Err(crate::wire::Error::Declaration),
            13 => batch.fields[5].channel_index = 27,
            14 => batch.fields[4].raw_bits = None,
            _ => batch.fields[5].value = FieldValue::I64(1),
        }
        let error = match bad {
            0..=5 => Error::State,
            6..=11 => Error::Inventory,
            _ => Error::Capture,
        };
        let mut timeline = tracker(BUILD);
        assert_eq!(timeline.observe(&batch.event()), Err(error), "case {bad}");
        assert_eq!(timeline.inventory(), Err(error));
        assert_eq!(timeline.observe(&Batch::default().event()), Err(error));
    }
}

#[test]
fn checkpoint_callbacks_and_old_state_layouts_cannot_supply_inputs() {
    let mut b = Batch::default();
    b.fields.extend([id(20, 1), spawn(20, 36), slot()]);
    let checkpoint = CheckpointMetadata {
        identity: CheckpointIdentity::new(0, "test"),
        group: String::new(),
        metadata: String::new(),
        time1: 0,
        time2: 0,
        archive_size_bytes: 0,
        trailing_bytes: 0,
    };
    let mut timeline = tracker(BUILD);
    timeline
        .observe(&ReplayEvent::Checkpoint(CheckpointEvent::Records {
            checkpoint: &checkpoint,
            records: b.records(),
            blocks: &[],
        }))
        .unwrap();
    assert_eq!(timeline.fields, 0);
    assert_eq!(timeline.inventory().unwrap().slots().len(), 0);
    let mut call = Batch::default();
    call.capture(1);
    assert_eq!(
        timeline.observe(&call.event()).unwrap()[0].association,
        InputAssociation::UnknownPlayerId
    );
    let mut old = tracker("++Ares-Core+release-11.07");
    b.fields[1].handle = 195;
    old.observe(&b.event()).unwrap();
    assert_eq!(old.summary.state_writes, 0);
    assert_eq!(old.summary.slot_writes, 1);
    assert!(!old.summary.supported);
    assert_eq!(
        tracker("++Ares-Core+release-11.07").observe(&call.event()),
        Err(Error::Capture)
    );
}

#[test]
fn shifted_last_slot_rejects_the_previous_branch_and_the_adjacent_checksum() {
    let mut b = Batch::default();
    b.fields.push(slot());
    b.fields[0].handle = 18;
    b.fields[0].compatible_checksum = Some(3897092232);
    let mut shifted = tracker(BUILD);
    shifted.observe(&b.event()).unwrap();
    assert!(shifted.inventory().unwrap().lookup(36, 16, 0).is_some());
    assert_eq!(
        tracker("++Ares-Core+release-13.08").observe(&b.event()),
        Err(Error::Inventory)
    );
    b.fields[0].compatible_checksum = Some(3761418049);
    assert_eq!(tracker(BUILD).observe(&b.event()), Err(Error::Inventory));
}

#[test]
fn packet_order_ranges_and_wire_opt_in_are_checked() {
    let mut b = Batch::default();
    b.capture(7);
    let mut timeline = tracker(BUILD);
    assert_eq!(
        InputTimeline::default().observe(&b.event()),
        Err(Error::Incomplete)
    );
    let mut disabled = b.records();
    disabled.wire_values = None;
    assert_eq!(
        tracker(BUILD).observe(&ReplayEvent::Records(disabled)),
        Err(Error::MissingWire)
    );
    assert_eq!(timeline.observe(&b.event()).unwrap().len(), 1);
    assert_eq!(timeline.observe(&b.event()), Err(Error::Incomplete));
    b.values.push(b.values[0].clone());
    assert_eq!(tracker(BUILD).observe(&b.event()), Err(Error::Incomplete));
    b.values[0].fields = 0..usize::MAX;
    assert_eq!(tracker(BUILD).observe(&b.event()), Err(Error::Incomplete));
}

#[test]
fn end_of_read_requires_both_route_counts_and_the_same_field_total() {
    for change in 0..6 {
        let mut timeline = InputTimeline::default();
        let replay = ReplayReader
            .read_with_options(
                &replay_preamble(),
                ReadOptions::default().with_wire_values(change != 5),
                |e| timeline.observe(&e).map(|_| ()),
            )
            .unwrap();
        match change {
            0 => {}
            1 => timeline.fields += 1,
            2 => timeline.summary.multi_writes += 1,
            3 => timeline.summary.calls += 1,
            4 => timeline.branch = None,
            _ => {}
        }
        match change {
            0 => assert!(timeline.finish(&replay).unwrap().supported),
            5 => assert_eq!(timeline.finish(&replay), Err(Error::MissingWire)),
            _ => assert_eq!(timeline.finish(&replay), Err(Error::Incomplete)),
        }
    }
}

#[test]
fn a_partial_selection_cannot_yield_a_provisional_association() {
    let mut b = Batch::default();
    b.capture(3);
    for route in InputTimeline::WIRE_ROUTES {
        let mut records = b.records();
        records.wire_routes = crate::wire::Routes::only(&[*route]);
        let mut tracker = tracker(BUILD);
        assert_eq!(
            tracker.observe(&ReplayEvent::Records(records)),
            Err(Error::MissingWire)
        );
        assert_eq!(tracker.observe(&b.event()), Err(Error::MissingWire));
    }
}
