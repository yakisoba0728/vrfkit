use super::source::{CHILD, CHILDREN, FLAG, ID, PARENT, POINT, POINTS, SEEKER, SKELETAL};
use super::*;
use crate::ReplayReader;
use crate::gameplay::tests::{batch, declaration, group, packed};
use crate::{
    ActorRecord, CheckpointSummary, FieldRecord, FieldValue, NetGuidRecord, PacketSchema,
    ReplayRecords,
};
use vrf_schema::{NetGuidCache, NetworkGuid};
use vrf_testkit::{
    chunk,
    replay::{checkpoint, checkpoint_tables},
    replay_preamble,
};

const BRANCH: &str = "++Ares-Core+release-13.05";
const POINT_KIND: Kind = Kind::Points {
    point_net_guid: 20_000,
};

struct Fixture {
    summary: ReplaySummary,
    actors: Vec<ActorRecord>,
    fields: Vec<FieldRecord>,
    cache: NetGuidCache,
}

impl Fixture {
    fn new(kind: Kind, actor: u32, id: u8, packet: u32) -> Self {
        let mut summary = ReplayReader
            .read(&replay_preamble(), |_| Ok::<_, ()>(()))
            .unwrap();
        summary.metadata.header.replay_version.branch = BRANCH.into();
        summary.packets = packet + 5;
        let (class, path) = match kind {
            Kind::Skeletal => ("/Game/Characters/Test_PC.Test_PC_C", SKELETAL),
            Kind::Seeker => (SEEKER, SKELETAL),
            Kind::Points { .. } => ("/Game/Characters/Test.Test_C", POINTS),
        };
        let channel = 7;
        let open = ActorRecord {
            actor_net_guid: actor,
            channel_index: channel,
            time_ms: packet * 100,
            packet_id: packet,
            event: "open",
            class_path: Some(class.into()),
            ..ActorRecord::default()
        };
        let mut cache = NetGuidCache::new();
        group(&mut cache, 1, path, &[PARENT, CHILDREN, CHILD, FLAG, ID]);
        let object = actor + 200;
        let parent = actor + 300;
        let mut component = |guid, name: &str| {
            cache
                .set_net_guid_path(guid, name, Some(NetworkGuid(actor)))
                .unwrap();
            summary.net_guids.push(NetGuidRecord {
                net_guid: guid,
                path: name.into(),
                outer_net_guid: Some(actor),
            });
        };
        component(object, kind.component_name());
        component(parent, "CollisionCylinder");
        let field =
            |(handle, name, checksum): (u32, &str, u32), raw: Vec<u8>, bits, value| FieldRecord {
                handle,
                field_name: Some(name.into()),
                compatible_checksum: Some(checksum),
                group_path: path.into(),
                bit_count: bits,
                raw_bits: Some(raw.into()),
                value,
                object_net_guid: Some(object),
                time_ms: open.time_ms,
                channel_index: channel,
                ..declaration(packet, actor, 0)
            };
        let mut fields = vec![field(
            PARENT,
            packed(parent),
            16,
            FieldValue::I64(i64::from(parent)),
        )];
        if let Kind::Points { point_net_guid: p } = kind {
            component(p, POINT);
            let raw = packed(p);
            let bits = raw.len() as u32 * 8;
            let mut value = field(CHILD, raw.clone(), bits, FieldValue::I64(i64::from(p)));
            value.field_name = Some("AttachChildren[0].AttachChildren".into());
            value.compatible_checksum = None;
            fields.push(value);
            let mut array = vec![2, 2, 12, (bits * 2) as u8];
            array.extend(raw);
            array.extend([0, 0]);
            fields.push(field(CHILDREN, array, bits + 48, FieldValue::None));
        }
        fields.push(field(FLAG, vec![1], 1, FieldValue::Bool(true)));
        fields.push(field(ID, vec![id], 8, FieldValue::None));
        summary.net_guids.sort_by_key(|n| n.net_guid);
        summary.field_rows = fields.len() as u64;
        summary.actor_rows = 1;
        Self {
            summary,
            actors: vec![open],
            fields,
            cache,
        }
    }

    fn close(&mut self, packet: u32) {
        self.actors.push(ActorRecord {
            packet_id: packet,
            time_ms: packet * 100,
            event: "close",
            ..self.actors[0].clone()
        });
        self.summary.actor_rows += 1;
        self.summary.packets = self.summary.packets.max(packet + 1);
    }

    fn packet(&self) -> ReplayRecords<'_> {
        ReplayRecords {
            schema: PacketSchema(&self.cache),
            fields: &self.fields,
            actors: &self.actors,
            ..batch(&[], &[])
        }
    }

    fn observe(&self) -> Result<Builder, Error> {
        let mut b = Builder::default();
        b.observe(&ReplayEvent::Metadata(&self.summary.metadata))?;
        b.observe(&ReplayEvent::Records(self.packet()))?;
        Ok(b)
    }

    fn read(&self) -> Result<History, Error> {
        self.observe()?.finish(&self.summary)
    }

    fn replacement(&mut self, second: &Self) -> Result<History, Error> {
        let mut b = self.observe()?;
        b.observe(&ReplayEvent::Records(second.packet()))?;
        self.summary.field_rows += second.summary.field_rows;
        self.summary.actor_rows += second.summary.actor_rows;
        self.summary.packets = second.summary.packets;
        self.summary
            .net_guids
            .extend_from_slice(&second.summary.net_guids);
        self.summary.net_guids.sort_by_key(|n| n.net_guid);
        b.finish(&self.summary)
    }
}

#[test]
fn registration_shapes_and_physical_ordinals() {
    for kind in [Kind::Skeletal, Kind::Seeker, POINT_KIND] {
        let mut f = Fixture::new(kind, 2, 0, 1);
        f.fields.insert(0, declaration(1, 32, 50));
        f.actors.insert(
            0,
            ActorRecord {
                actor_net_guid: 32,
                event: "open",
                ..ActorRecord::default()
            },
        );
        f.summary.field_rows += 1;
        f.summary.actor_rows += 1;
        let history = f.read().unwrap();
        let row = &history.registrations()[0];
        let points = kind == POINT_KIND;
        assert_eq!(row.fields, 1..if points { 6 } else { 4 });
        assert_eq!(row.open_ordinal, 1);
        assert_eq!(row.kind, kind);
        assert_eq!(row.target_id, 0);
        assert_eq!(row.source.object_net_guid, Some(202));
        assert_eq!(row.parent_net_guid, 302);
        assert_eq!(history.main.bits, if points { 97 } else { 25 });
        assert_eq!(history.main.rows, if points { 5 } else { 3 });
        assert_eq!(history.main.points, u64::from(points));
        assert_eq!(history.main.seeker, u64::from(kind == Kind::Seeker));
        assert_eq!(history.main.skeletal, u64::from(kind == Kind::Skeletal));
        assert_eq!(history.checkpoints, Coverage::default());
        assert!(history.snapshots().is_empty());
    }
}

#[test]
fn repeated_bytes_lookup_only_the_observed_lifetime() {
    let mut a = Fixture::new(Kind::Skeletal, 2, 254, 1);
    a.close(3);
    let b = Fixture::new(Kind::Seeker, 4, 254, 7);
    let h = a.replacement(&b).unwrap();
    assert_eq!(h.main.closes, 1);
    assert_eq!(h.reuse_count(), 1);
    assert_eq!(h.uses(254).len(), 2);
    assert_eq!(h.uses(255).len(), 0);
    assert!(h.uses(254).eq(h.registrations()));
    assert_eq!(
        h.registrations()[0].close,
        Some(Close {
            ordinal: 1,
            time_ms: 300,
            packet_id: 3
        })
    );
    assert_eq!(h.registrations()[1].open_ordinal, 2);
    for p in 0..=12 {
        let expected = match p {
            1..=3 => Some(2),
            7..=11 => Some(4),
            _ => None,
        };
        assert_eq!(
            h.at_packet(254, p).map(|r| r.source.actor_net_guid),
            expected
        );
        assert!(h.at_packet(0, p).is_none());
    }
}

#[test]
fn earlier_close_is_required_even_at_the_same_millisecond() {
    for close in [None, Some(3), Some(4)] {
        let mut a = Fixture::new(Kind::Skeletal, 2, 0, 1);
        if let Some(p) = close {
            a.close(p);
        }
        let b = Fixture::new(Kind::Skeletal, 4, 0, 3);
        assert_eq!(a.replacement(&b).unwrap_err(), Error::Reuse);
    }
    let mut a = Fixture::new(Kind::Skeletal, 2, 0, 1);
    a.close(2);
    a.actors[1].time_ms = 300;
    let b = Fixture::new(Kind::Skeletal, 4, 0, 3);
    assert!(a.replacement(&b).is_ok());
}

#[test]
fn actor_open_and_close_must_be_unique_and_match_channel() {
    for bad in 0..8 {
        let mut f = Fixture::new(Kind::Skeletal, 2, 9, 1);
        f.close(2);
        match bad {
            0 => f.actors[0].channel_index += 1,
            1 => f.actors[1].channel_index += 1,
            2 => f.actors[0].packet_id += 1,
            3 => f.actors[1].time_ms = 0,
            4 => f.actors.push(f.actors[0].clone()),
            5 => f.actors.push(f.actors[1].clone()),
            6 => f.actors.swap(0, 1),
            _ => f.actors[0].class_path = None,
        }
        assert_eq!(f.read().unwrap_err(), Error::Actor);
    }
}

#[test]
fn rare_component_and_attachment_shapes_require_their_own_build() {
    for (kind, version) in [
        (POINT_KIND, "12.10"),
        (Kind::Seeker, "11.06"),
        (Kind::Skeletal, "99.99"),
    ] {
        let mut f = Fixture::new(kind, 2, 3, 1);
        f.summary.metadata.header.replay_version.branch = format!("++Ares-Core+release-{version}");
        assert_eq!(f.read().unwrap_err(), Error::Unsupported);
    }
}

#[test]
fn exact_member_declarations_and_attachment_windows() {
    for row in 0..5 {
        let mut f = Fixture::new(POINT_KIND, 2, 0, 1);
        f.fields[row].compatible_checksum = Some(0);
        assert_eq!(f.read().unwrap_err(), Error::Declaration);
        let mut f = Fixture::new(POINT_KIND, 2, 0, 1);
        f.fields.remove(row);
        assert_eq!(f.read().unwrap_err(), Error::Declaration);
        let mut f = Fixture::new(POINT_KIND, 2, 0, 1);
        f.fields[row].bit_count -= 1;
        assert_eq!(f.read().unwrap_err(), Error::Window);
    }
    for j in 0..9 {
        let mut f = Fixture::new(POINT_KIND, 2, 0, 1);
        let mut raw = f.fields[2].raw_bits.as_deref().unwrap().to_vec();
        raw[j] ^= 1;
        f.fields[2].raw_bits = Some(raw.into());
        assert_eq!(f.read().unwrap_err(), Error::Window);
    }
    for id in 0..=255 {
        let mut f = Fixture::new(Kind::Skeletal, 2, id, 0);
        f.fields[2].value = FieldValue::I64(i64::from(id));
        assert_eq!(f.read().is_ok(), id != 255);
        f.fields[2].value = FieldValue::I64(i64::from(id.wrapping_add(1)));
        assert_eq!(f.read().unwrap_err(), Error::Window);
    }
}

#[test]
fn misplaced_or_missing_components_in_either_registry_are_rejected() {
    for i in 0..3 {
        let mut f = Fixture::new(POINT_KIND, 2, 23, 1);
        let component = &f.summary.net_guids[i];
        f.cache
            .set_net_guid_path(component.net_guid, &component.path, Some(NetworkGuid(4)))
            .unwrap();
        assert_eq!(f.read().unwrap_err(), Error::Component);
        let mut f = Fixture::new(POINT_KIND, 2, 23, 1);
        f.summary.net_guids.remove(i);
        assert_eq!(f.read().unwrap_err(), Error::Component);
    }
    let mut f = Fixture::new(POINT_KIND, 2, 23, 1);
    f.fields.clear();
    f.summary.field_rows = 0;
    assert_eq!(f.read().unwrap_err(), Error::Component);
}

#[test]
fn unmeasured_widths_and_contradictory_actor_roles_are_refused() {
    for guid in [6, 1 << 22] {
        let f = Fixture::new(
            Kind::Points {
                point_net_guid: guid,
            },
            2,
            0,
            1,
        );
        assert_eq!(f.read().unwrap_err(), Error::Window);
    }
    let mut f = Fixture::new(Kind::Skeletal, 2, 12, 1);
    f.actors[0].class_path = Some("/Game/Characters/Other.Other_C".into());
    assert_eq!(f.read().unwrap_err(), Error::Actor);
}

#[test]
fn a_component_cannot_also_identify_an_actor_in_the_population() {
    for i in 0..3 {
        let mut f = Fixture::new(POINT_KIND, 2, 23, 1);
        f.actors.push(ActorRecord {
            actor_net_guid: f.summary.net_guids[i].net_guid,
            event: "open",
            ..ActorRecord::default()
        });
        f.summary.actor_rows += 1;
        assert_eq!(f.read().unwrap_err(), Error::Component);
    }
}

// Obtain the independent summary from a real empty snapshot callback, then
// replace only the row counts and final registry for a synthetic packet.
fn snapshot(f: &Fixture, index: u32) -> CheckpointSummary {
    let mut data = replay_preamble();
    data.extend(chunk(2, &checkpoint(0, &checkpoint_tables(&[]), 0)));
    let mut result = None;
    ReplayReader
        .read_with_options(
            &data,
            ReadOptions::default().with_checkpoints(true),
            |event| {
                if let ReplayEvent::Checkpoint(CheckpointEvent::Summary(summary)) = event {
                    result = Some(summary.clone());
                }
                Ok::<(), ()>(())
            },
        )
        .unwrap();
    let mut summary = result.unwrap();
    summary.metadata.identity.checkpoint_index = index;
    summary.net_guids.clone_from(&f.summary.net_guids);
    summary.actor_rows = f.summary.actor_rows;
    summary.field_rows = f.summary.field_rows;
    summary.packets = f.summary.packets;
    summary
}

fn observe_snapshot(
    b: &mut Builder,
    cp: &Fixture,
    summary: &CheckpointSummary,
) -> Result<(), Error> {
    b.observe(&ReplayEvent::Checkpoint(CheckpointEvent::Metadata(
        &summary.metadata,
    )))?;
    b.observe(&ReplayEvent::Checkpoint(CheckpointEvent::Records {
        checkpoint: &summary.metadata,
        records: cp.packet(),
        blocks: &[],
    }))?;
    b.observe(&ReplayEvent::Checkpoint(CheckpointEvent::Summary(summary)))
}

#[test]
fn repeated_checkpoint_ids_keep_independent_packets_channels_and_global_offsets() {
    let mut f = Fixture::new(Kind::Skeletal, 2, 0, 9);
    f.close(11);
    let mut b = Builder::default();
    b.observe(&ReplayEvent::Metadata(&f.summary.metadata))
        .unwrap();
    for (index, stamp) in [900, 1100].into_iter().enumerate() {
        let mut cp = Fixture::new(Kind::Skeletal, 2, 0, 0);
        cp.actors[0].time_ms = stamp;
        cp.actors[0].channel_index = 19;
        for row in &mut cp.fields {
            row.time_ms = stamp;
            row.channel_index = 19;
        }
        let summary = snapshot(&cp, index as u32);
        observe_snapshot(&mut b, &cp, &summary).unwrap();
        f.summary.checkpoints.chunks += 1;
        f.summary.checkpoints.field_rows += summary.field_rows;
        f.summary.checkpoints.actor_rows += summary.actor_rows;
    }
    b.observe(&ReplayEvent::Records(f.packet())).unwrap();
    let h = b.finish(&f.summary).unwrap();
    assert_eq!(h.snapshots().len(), 2);
    let entry = &h.snapshots()[1];
    assert_eq!(entry.checkpoint_index, 1);
    assert_eq!(entry.registration.fields, 3..6);
    assert_eq!(entry.registration.open_ordinal, 1);
    assert_eq!(entry.registration.source.channel_index, 19);
    assert_eq!(entry.main_index, 0);
    assert_eq!(h.registrations()[0].source.channel_index, 7);
    assert_eq!(h.checkpoints.bits, 50);
    assert_eq!(h.checkpoints.closes, 0);
}

#[test]
fn snapshot_requires_the_main_identity_time_and_value() {
    for (id, packet, actor) in [(7, 2, 2), (0, 0, 2), (0, 4, 2), (0, 2, 4)] {
        let mut f = Fixture::new(Kind::Skeletal, 2, 0, 1);
        f.close(3);
        let mut b = f.observe().unwrap();
        let cp = Fixture::new(Kind::Skeletal, actor, id, packet);
        let summary = snapshot(&cp, 0);
        observe_snapshot(&mut b, &cp, &summary).unwrap();
        f.summary.checkpoints.chunks = 1;
        f.summary.checkpoints.field_rows = summary.field_rows;
        f.summary.checkpoints.actor_rows = summary.actor_rows;
        assert_eq!(b.finish(&f.summary).unwrap_err(), Error::Snapshot);
    }
}

#[test]
fn checkpoints_do_not_admit_main_only_shapes_or_an_incomplete_summary() {
    let f = Fixture::new(Kind::Skeletal, 2, 0, 1);
    for kind in [Kind::Seeker, POINT_KIND] {
        let mut b = f.observe().unwrap();
        let cp = Fixture::new(kind, 2, 0, 1);
        let summary = snapshot(&cp, 0);
        assert_eq!(
            observe_snapshot(&mut b, &cp, &summary),
            Err(Error::Unsupported)
        );
        assert_eq!(b.finish(&f.summary).unwrap_err(), Error::Unsupported);
    }
    let mut b = f.observe().unwrap();
    let mut summary = snapshot(&f, 0);
    summary.field_rows -= 1;
    assert_eq!(
        observe_snapshot(&mut b, &f, &summary),
        Err(Error::Incomplete)
    );
    assert_eq!(
        b.observe(&ReplayEvent::Records(f.packet())),
        Err(Error::Incomplete)
    );
    assert_eq!(b.finish(&f.summary).unwrap_err(), Error::Incomplete);
}

#[test]
fn checkpoint_identity_and_summary_overflow_fail_closed() {
    for mismatch in [false, true] {
        let f = Fixture::new(Kind::Skeletal, 2, 0, 1);
        let mut b = f.observe().unwrap();
        let first = snapshot(&f, 0);
        observe_snapshot(&mut b, &f, &first).unwrap();
        let mut summary = snapshot(&f, 1);
        let earlier = summary.metadata.clone();
        b.observe(&ReplayEvent::Checkpoint(CheckpointEvent::Metadata(
            &earlier,
        )))
        .unwrap();
        if mismatch {
            summary.metadata.identity.checkpoint_id = "changed".into();
        } else {
            summary.field_rows = u64::MAX;
        }
        b.observe(&ReplayEvent::Checkpoint(CheckpointEvent::Records {
            checkpoint: &earlier,
            records: f.packet(),
            blocks: &[],
        }))
        .unwrap();
        assert_eq!(
            b.observe(&ReplayEvent::Checkpoint(CheckpointEvent::Summary(&summary))),
            Err(Error::Incomplete)
        );
    }
}
