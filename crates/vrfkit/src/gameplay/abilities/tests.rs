//! Start with artificial array bits, let the ordinary sink project the
//! children and then give the same callbacks to the ability reader.

mod effects;
mod healing;
mod snapshots;
mod windows;

use super::*;
use crate::ReplayReader;
use crate::gameplay::tests::{batch, declaration, group, subject};
use crate::groups::{ARES_INVENTORY, BOMB_PLAYER_STATE as STATE};
use crate::sink::{ArrayRoutePlan, ChannelState, ExportSink, ExportStats, RecordBuffers};
use crate::wire::{self, Observation, Routes, Value};
use crate::{ActorRecord, FieldRecord, FieldValue, PacketSchema};
use vrf_bitio::BitReader;
use vrf_container::parse_event_chunk;
use vrf_net::field::FieldSink;
use vrf_schema::{NetFieldExport, NetFieldExportGroup, NetGuidCache, NetworkGuid};
use vrf_testkit::{BitWrite, BitWriter, pack, replay_preamble, unpack};

const HERO: &str = "/Game/Characters/Vampire/Vampire_PC.Vampire_PC_C";
const ABILITY: &str =
    "/Game/Characters/Vampire/S0/Ability_Q/Ability_Vampire_Q_Heal.Ability_Vampire_Q_Heal_C";
const COMPONENT: &str = "Comp_AbilityStatisticsReplicator";
const SINGLE: &str = "/Script/ShooterGame.ItemSlot";
const MULTI: &str = "/Script/ShooterGame.MultiItemSlot";
const OWNER: (u32, &str, u32) = (11, "Owner", 1022089157);
const INSTIGATOR: (u32, &str, u32) = (13, "Instigator", 220456479);
const PLAYER: (u32, &str, u32) = (14, "PlayerState", 3964024390);
const SPAWN: (u32, &str, u32) = (198, "SpawnedCharacter", 1413303948);
const SLOT: (u32, &str, u32) = (6, "ItemSlots", 926099520);
const MULTIPLE: (u32, &str, u32) = (1, "MultiContents", 3216223256);

type Members = Vec<(u32, BitWriter)>;

fn array(capacity: u32, writes: impl IntoIterator<Item = (u32, Members)>) -> BitWriter {
    let mut bits = BitWriter::new();
    bits.int_packed(capacity);
    for (i, members) in writes {
        bits.int_packed(i + 1);
        for (h, b) in members {
            bits.int_packed(h + 1)
                .int_packed(b.bit_len())
                .extend_bits(&b);
        }
        bits.int_packed(0);
    }
    bits.int_packed(0);
    bits
}

fn one(h: u32, bits: BitWriter) -> BitWriter {
    array(1, [(0, vec![(h, bits)])])
}

fn amount(n: f32) -> BitWriter {
    unpack(&n.to_le_bytes())
}

fn guid(id: u32) -> BitWriter {
    let mut b = BitWriter::new();
    b.int_packed(id);
    b
}

fn point() -> BitWriter {
    unpack(&[0.25_f64, -13.5, 4.].map(f64::to_le_bytes).concat())
}

fn initial() -> Members {
    vec![
        (3, unpack(subject(12, "a").raw_bits.as_deref().unwrap())),
        (4, unpack(&[4])),
        (5, unpack(&0_i32.to_le_bytes())),
        (6, unpack(&[3])),
        (7, amount(1.5)),
        (8, point()),
        (12, unpack(&2_i32.to_le_bytes())),
    ]
}

fn text(table: &str, key: &str) -> BitWriter {
    let mut b = BitWriter::new();
    b.i32(0)
        .u8(11)
        .bit(false)
        .fstring(table)
        .i32(0)
        .fstring(key);
    b
}

fn effect(total: f32) -> Members {
    vec![
        (14, unpack(&[9])[..7].to_vec()),
        (15, text(window::REPORT, "HealingDone")),
        (16, amount(total)),
        (17, amount(0.25)),
    ]
}

fn cast(total: f32) -> Members {
    let mut members = initial();
    members.insert(6, (9, one(10, point())));
    let mut e = effect(total);
    e.push((
        18,
        array(1, [(0, vec![(19, guid(12)), (20, amount(total))])]),
    ));
    members.push((13, array(1, [(0, e)])));
    members
}

fn target(n: f32) -> BitWriter {
    one(13, one(18, one(20, amount(n))))
}

fn actor(id: u32, class: &str) -> ActorRecord {
    ActorRecord {
        actor_net_guid: id,
        channel_index: id,
        class_path: Some(class.into()),
        event: "open",
        ..Default::default()
    }
}

fn field(actor: u32, class: &str, (h, name, crc): (u32, &str, u32), value: u32) -> FieldRecord {
    FieldRecord {
        group_path: class.into(),
        handle: h,
        field_name: Some(name.into()),
        compatible_checksum: Some(crc),
        ..declaration(0, actor, value)
    }
}

fn account(state: u32, digit: &str) -> FieldRecord {
    let row = subject(state, digit);
    let mut raw = vec![0xf8, 5, 0, 0, 0];
    raw.extend(b"Riot\0");
    raw.extend(row.raw_bits.unwrap());
    FieldRecord {
        raw_bits: Some(raw.into()),
        value: FieldValue::None,
        bit_count: 408,
        ..field(state, STATE, (20, "UniqueId", 1496955607), 0)
    }
}

fn round(ms: u32, number: u32) -> Vec<u8> {
    let mut data = BitWriter::new();
    data.u32(2)
        .u32(number)
        .fstring("EReplayEventGroup::RoundStart")
        .f32(ms as f32 / 1000.);
    let mut chunk = BitWriter::new();
    chunk
        .fstring("event")
        .fstring("roundStarted")
        .fstring("match")
        .u32(ms)
        .u32(ms)
        .u32(data.bit_len() / 8)
        .extend_bits(&data);
    pack(&chunk)
}

struct Fixture {
    summary: ReplaySummary,
    cache: NetGuidCache,
    actors: Vec<ActorRecord>,
    fields: Vec<FieldRecord>,
    calls: Vec<Observation>,
    events: Vec<Vec<u8>>,
}

impl Fixture {
    fn new() -> Self {
        Self::schema(|_| {})
    }
    fn schema(edit: impl FnOnce(&mut NetFieldExportGroup)) -> Self {
        let mut summary = ReplayReader
            .read_with_options(
                &replay_preamble(),
                ReadOptions::default().with_wire_routes(contexts::Builder::WIRE_ROUTES),
                |_| Ok::<_, ()>(()),
            )
            .unwrap();
        summary.metadata.header.replay_version.branch = "++Ares-Core+release-13.11".into();
        let mut cache = NetGuidCache::new();
        let mut stats = NetFieldExportGroup::new(window::GROUP.into(), 1, 25);
        for handle in 2..=20 {
            if let Some((name, compatible_checksum)) = window::signature(handle, false) {
                assert!(stats.set_field(NetFieldExport {
                    handle,
                    name: name.into(),
                    compatible_checksum
                }));
            }
        }
        edit(&mut stats);
        cache.add_export_group(stats).unwrap();
        group(&mut cache, 2, HERO, &[PLAYER, OWNER]);
        group(
            &mut cache,
            3,
            STATE,
            &[SPAWN, OWNER, (20, "UniqueId", 1496955607)],
        );
        group(&mut cache, 4, ABILITY, &[OWNER, INSTIGATOR]);
        group(
            &mut cache,
            5,
            ARES_INVENTORY,
            &[SLOT, (7, "ItemSlots", 2408533797)],
        );
        group(&mut cache, 6, SINGLE, &[(0, "Contents", 914122246)]);
        group(
            &mut cache,
            7,
            MULTI,
            &[MULTIPLE, (2, "MultiContents", 31807053)],
        );
        cache
            .set_net_guid_path(4, COMPONENT, Some(NetworkGuid(2)))
            .unwrap();
        cache
            .set_net_guid_path(10, "InventoryComponent", Some(NetworkGuid(2)))
            .unwrap();
        let actors = vec![actor(2, HERO), actor(12, STATE), actor(8, ABILITY)];
        let fields = vec![
            account(12, "a"),
            field(2, HERO, PLAYER, 12),
            field(12, STATE, SPAWN, 2),
        ];
        Self {
            summary,
            cache,
            actors,
            fields,
            calls: Vec::new(),
            events: vec![round(100, 0)],
        }
    }

    fn add(&mut self, bits: BitWriter) -> u64 {
        self.add_on(2, 4, bits)
    }

    fn add_on(&mut self, actor: u32, component: u32, bits: BitWriter) -> u64 {
        let mut records = RecordBuffers::default();
        let mut state = ChannelState::default();
        let mut stats = ExportStats::default();
        let mut sink = ExportSink::new(&mut self.cache, &mut state, &mut records, &mut stats);
        sink.set_array_routes(ArrayRoutePlan::for_branch(
            &self.summary.metadata.header.replay_version.branch,
        ));
        sink.test_block(actor, component, window::GROUP);
        sink.time_ms = 1000;
        let raw = pack(&bits);
        sink.on_field(
            2,
            bits.bit_len(),
            BitReader::with_bit_len(&raw, bits.len() as u64).unwrap(),
        );
        self.fields.extend(records.fields);
        self.fields.len() as u64 - 1
    }

    fn feed<E: Copy + PartialEq + std::fmt::Debug>(
        &mut self,
        mut observe: impl FnMut(&ReplayEvent<'_>) -> std::result::Result<(), E>,
    ) -> std::result::Result<(), E> {
        observe(&ReplayEvent::Metadata(&self.summary.metadata))?;
        let first = self.actors.partition_point(|a| a.packet_id == 0);
        let records = ReplayRecords {
            schema: PacketSchema(&self.cache),
            actors: &self.actors[..first],
            fields: &self.fields,
            wire_routes: Routes::only(contexts::Builder::WIRE_ROUTES),
            wire_values: Some(&self.calls),
            ..batch(&[], &[])
        };
        let event = ReplayEvent::Records(records);
        if let Err(e) = observe(&event) {
            assert_eq!(observe(&event), Err(e));
            return Err(e);
        }
        if first < self.actors.len() {
            observe(&ReplayEvent::Records(ReplayRecords {
                actors: &self.actors[first..],
                fields: &[],
                wire_values: Some(&[]),
                ..records
            }))?;
        }
        // Round declarations may follow the affected field callbacks.
        for body in &self.events {
            observe(&ReplayEvent::ContainerEvent(
                parse_event_chunk(body).unwrap(),
            ))?;
        }
        for obs in &self.calls {
            self.summary
                .wire_counts
                .as_mut()
                .unwrap()
                .get_mut(obs.route)
                .observe(&self.fields[obs.fields.clone()], &obs.value);
        }
        self.summary.field_rows = self.fields.len() as u64;
        self.summary.actor_rows = self.actors.len() as u64;
        self.summary.event_chunks = self.events.len() as u64;
        self.summary.packets = 1 + u32::from(first < self.actors.len());
        Ok(())
    }

    fn collect(mut self) -> Result<History> {
        let mut builder = Builder::default();
        if let Err(e) = self.feed(|event| builder.observe(event)) {
            assert_eq!(builder.finish(&self.summary), Err(e));
            return Err(e);
        }
        builder.finish(&self.summary)
    }
}

#[test]
fn actual_sink_children_preserve_ordinals_and_only_written_values_change() {
    let mut f = Fixture::new();
    let parent = f.add(array(1, [(0, cast(5.))]));
    let next = f.add(target(0.));
    let last = f.add(one(12, unpack(&0_i32.to_le_bytes())));
    let h = f.collect().unwrap();
    assert_eq!(h.updates[0].fields, 3..parent + 1);
    assert_eq!(h.updates[1].fields, parent + 1..next + 1);
    assert_eq!(h.updates[2].fields, next + 1..last + 1);
    assert_eq!(h.coverage.cast_rows, last - 2);
    assert!(h.coverage.projected_bits > h.coverage.parent_bits);
    assert_eq!(h.coverage.empty_updates, 0);
    assert_eq!(h.updates()[0].widths.last().unwrap().handle, 2);
    assert_eq!(
        h.updates()[1].widths[0],
        FieldWidth {
            handle: 20,
            bit_count: 32
        }
    );
    assert_eq!(h.rounds()[0].round_number, 0);
    assert_eq!(h.unresolved(Reason::NoPrecedingCall), 1);
    assert_eq!(h.unresolved(Reason::NoCaster), 0);
    assert_eq!(h.unresolved(Reason::PriorUnresolved), 1);
    assert_eq!(h.casts, [Cast { first: 0, last: 2 }]);
    assert_eq!(h.updates[0].shapes.len(), 4);
    assert_eq!(h.coverage.verified_frames, 3);
    assert_eq!(
        h.frames[0].values.player.value,
        Some(Player {
            player_state_net_guid: 12,
            identity_row_ordinal: 0
        })
    );
    let body = h.frames[0].source.unwrap();
    assert_eq!(
        (body.player_state_row_ordinal, body.spawned_row_ordinal),
        (1, 2)
    );
    assert_eq!(h.changes.len(), 2);
    let value = h.changes[1].targets[0].delta;
    assert_eq!(value.difference(), Some(-5.));
    assert_eq!(
        value.current,
        Write {
            ordinal: next - 1,
            value: 0.
        }
    );
    assert_eq!(
        h.frames[2].values.effects[0].targets[0].value,
        value.current
    );
    assert_eq!(h.frames[2].values.locations, h.frames[0].values.locations);
    assert_eq!(h.frames[2].values.destroyed.value, 0);
    assert_eq!(h.coverage.healing_targets, 2);
    assert!(!format!("{h:?}").contains(subject(12, "a").value_str().unwrap()));
}

#[test]
fn replacement_clears_descendants_and_an_empty_update_drops_the_previous_cast() {
    let mut f = Fixture::new();
    f.add(array(1, [(0, cast(4.))]));
    let mut second = initial();
    second.push((13, array(1, [(0, effect(4.))])));
    f.add(array(1, [(0, second)]));
    f.add(array(0, []));
    f.add(array(1, [(0, initial())]));
    let h = f.collect().unwrap();
    assert_eq!(h.updates[2].frames, 2..2);
    assert_eq!(h.coverage.empty_updates, 1);
    assert_eq!(
        h.casts,
        [Cast { first: 0, last: 1 }, Cast { first: 2, last: 2 }]
    );
    assert!(h.frames[1].values.locations.is_empty());
    assert!(h.frames[1].values.effects[0].targets.is_empty());
    assert_eq!(h.changes.len(), 2);
    assert_eq!(h.changes[1].delta.difference(), Some(0.));
    assert!(h.changes[1].targets.is_empty());

    for clear in [true, false] {
        let mut f = Fixture::new();
        f.add(array(1, [(0, cast(3.))]));
        if clear {
            f.add(array(0, []));
            f.add(target(4.));
        } else {
            let mut full = initial();
            full.push((13, one(16, amount(5.))));
            f.add(array(1, [(0, full)]));
        }
        assert_eq!(f.collect(), Err(Error::Baseline));
    }
}

#[test]
fn equal_identifiers_match_by_rank_from_the_end_and_follow_positions() {
    let mut f = Fixture::new();
    f.add(array(2, [(0, cast(2.)), (1, cast(6.))]));
    f.add(array(1, [(0, cast(7.))]));
    let h = f.collect().unwrap();
    assert_eq!(
        h.casts,
        [Cast { first: 0, last: 0 }, Cast { first: 1, last: 2 }]
    );
    assert_eq!(
        h.frames
            .iter()
            .map(|x| (x.cast, x.position, x.rank_from_end))
            .collect::<Vec<_>>(),
        [(0, 0, 1), (1, 1, 0), (1, 0, 0)]
    );
    assert_eq!(
        h.cast_frames(1).map(|f| f.position).collect::<Vec<_>>(),
        [1, 0]
    );
    assert_eq!(h.cast_frames(2).count(), 0);
    assert_eq!(h.changes[2].delta.difference(), Some(1.));
    assert_eq!(h.changes[2].targets[0].delta.difference(), Some(1.));
}

#[test]
fn ambiguous_effect_or_target_never_supplies_a_predecessor() {
    for duplicate_effect in [false, true] {
        let mut f = Fixture::new();
        f.add(array(1, [(0, cast(3.))]));
        let mut e = effect(4.);
        let vals = vec![(19, guid(12)), (20, amount(4.))];
        let mut targets = vec![(0, vals.clone())];
        if !duplicate_effect {
            targets.push((1, vals))
        }
        e.push((18, array(targets.len() as u32, targets)));
        let mut effects = vec![(0, e.clone())];
        if duplicate_effect {
            effects.push((1, e))
        }
        f.add(one(13, array(effects.len() as u32, effects)));
        f.add(array(1, [(0, cast(5.))]));
        let h = f.collect().unwrap();
        assert_eq!(h.changes.len(), if duplicate_effect { 4 } else { 3 });
        for change in &h.changes[1..] {
            assert_eq!(change.delta.ambiguous, duplicate_effect);
            assert_eq!(change.previous_effect.is_none(), duplicate_effect);
            for t in &change.targets {
                assert!(t.delta.ambiguous);
                assert_eq!((t.delta.previous, t.previous_index), (None, None));
            }
        }
    }
}

#[test]
fn player_and_body_are_independent_and_only_earlier_claims_count() {
    for variant in 0..5 {
        let mut f = Fixture::new();
        let mut later = None;
        match variant {
            0 => later = Some(f.fields.remove(0)),
            1 => {
                f.actors.push(actor(14, STATE));
                f.fields.push(account(14, "a"));
            }
            2 => f.fields.push(account(12, "b")),
            3 => f.fields.push(field(2, HERO, PLAYER, 0)),
            _ => f.fields[0].time_ms = 1200,
        }
        f.add(array(1, [(0, cast(3.))]));
        if let Some(row) = later {
            f.fields.push(row)
        }
        f.add(one(12, amount(0.)));
        let h = f.collect().unwrap();
        assert_eq!(h.frames.len(), 2);
        assert_eq!(h.casts.len(), if variant == 3 { 1 } else { 2 });
        assert_eq!(h.updates[0].body.is_none(), variant == 3);
        assert_eq!(h.frames[0].values.player.value.is_some(), variant == 3);
        assert_eq!(h.coverage.verified_frames, 0);
        assert!(matches!(
            h.changes[0].targets[0].healing,
            Some(Prefix::Unresolved(Reason::NoCaster, None))
        ));
    }
}

#[test]
fn a_controlled_pawn_requires_its_own_state_instigator_and_all_three_owners() {
    const PAWN: &str = "/Game/Characters/Rift/S0/Ability_X/WorldTargeting/Rift_TargetingForm_PC.Rift_TargetingForm_PC_C";
    const BODY: &str = "/Game/Characters/Rift/Rift_PC.Rift_PC_C";
    for (invalid, owner) in (0..5)
        .map(|i| (Some(i), 6))
        .chain([0, 2, 3, 12, 14, 6].map(|owner| (None, owner)))
    {
        let mut f = Fixture::new();
        group(&mut f.cache, 8, PAWN, &[PLAYER, INSTIGATOR, OWNER]);
        group(&mut f.cache, 9, BODY, &[PLAYER, OWNER]);
        f.actors[0] = actor(2, PAWN);
        f.actors.push(actor(14, BODY));
        f.fields[1] = field(14, BODY, PLAYER, 12);
        f.fields[2] = field(12, STATE, SPAWN, 14);
        let mut writes = [
            field(2, PAWN, PLAYER, 12),
            field(2, PAWN, INSTIGATOR, 14),
            field(2, PAWN, OWNER, owner),
            field(14, BODY, OWNER, owner),
            field(12, STATE, OWNER, owner),
        ];
        if let Some(index) = invalid {
            let row = &mut writes[index];
            row.value = FieldValue::I64(0);
            row.raw_bits = Some(vec![0].into());
        }
        f.fields.extend(writes);
        f.add(array(1, [(0, cast(1.))]));
        if owner & 1 != 0 {
            assert_eq!(f.collect(), Err(Error::Actor));
            continue;
        }
        let h = f.collect().unwrap();
        if invalid.is_some() || owner != 6 {
            assert_eq!(h.coverage.controlled_updates, 0, "{owner} {invalid:?}");
            assert!(h.updates[0].possession.is_none());
            assert!(h.frames[0].source.is_none());
        } else {
            assert_eq!(h.coverage.controlled_updates, 1);
            let p = h.updates[0].possession.as_ref().unwrap();
            assert_eq!(p.pawn_open_ordinal, 0);
            assert_eq!(
                (
                    p.pawn_player_state_row_ordinal,
                    p.instigator_row_ordinal,
                    p.pawn_owner_row_ordinal
                ),
                (3, 4, 5)
            );
            assert_eq!(
                (
                    p.shared_owner.controller_net_guid,
                    p.shared_owner.body_owner_row_ordinal,
                    p.shared_owner.state_owner_row_ordinal
                ),
                (6, 6, 7)
            );
            assert_eq!(h.frames[0].source.unwrap().character_net_guid, 14);
        }
    }
}

#[test]
fn generated_enum_checksums_use_complete_live_member_names() {
    for h in [4, 6] {
        let (name, crc) = window::signature(h, false).unwrap();
        let signature = crate::wire::enums::signature(crc).unwrap();
        assert!(signature.verifies(name));
        assert!(!signature.verifies(signature.property));
    }
}

#[test]
fn statistic_identity_requires_the_code_full_table_and_wire_key() {
    use Statistic as S;
    const GLOBAL: &str =
        "/Game/Characters/Global/StringTables/Characters_Global_Strings.Characters_Global_Strings";
    const REPORT: &str =
        "/Game/UI/InGame/CombatReport/AbilityEffects_Strings.AbilityEffects_Strings";
    const MATCH: &str =
        "/Game/UI/Screens/OutOfGame/MainMenu/MatchDetails/UI_Match_Strings.UI_Match_Strings";
    #[rustfmt::skip]
    let expected = [
        (0, S::EnemiesBlinded, GLOBAL, "EnemiesBlinded"),
        (1, S::DamageDealt, REPORT, "DamageDealt"),
        (2, S::Kills, REPORT, "Kills"),
        (3, S::Assists, MATCH, "Assists"),
        (4, S::EnemiesDazed, REPORT, "EnemiesDazed"),
        (5, S::EnemiesDisplaced, REPORT, "EnemiesDisplaced"),
        (6, S::EnemiesRevealed, REPORT, "EnemiesRevealed"),
        (7, S::EnemiesBlocked, REPORT, "EnemiesBlocked"),
        (8, S::EnemiesNearsighted, GLOBAL, "EnemiesNearsighted"),
        (9, S::HealingDone, REPORT, "HealingDone"),
        (10, S::AlliesStimmed, REPORT, "AlliesStimmed"),
        (12, S::EnemiesSlowed, REPORT, "EnemiesSlowed"),
        (13, S::DamageReceived, MATCH, "DamageReceived"),
        (14, S::BoostKills, REPORT, "BoostKills"),
        (15, S::EnemiesSpotted, REPORT, "EnemiesSpotted"),
        (16, S::EnemiesVulnerabled, GLOBAL, "EnemiesVulnerabled"),
        (17, S::AlliesBlinded, GLOBAL, "AlliesBlinded"),
        (18, S::EnemiesDetained, REPORT, "EnemiesDetained"),
        (19, S::EnemiesSuppressed, GLOBAL, "EnemiesSuppressed"),
        (25, S::ShotsFired, GLOBAL, "AbilityStat_ShotsFired"),
        (27, S::TimeSprinting, REPORT, "TimeSprinting"),
        (35, S::EnemiesMarked, REPORT, "EnemiesMarked"),
        (36, S::EnemiesSeized, REPORT, "EnemiesSeized"),
        (50, S::AlliesConcussed, REPORT, "AlliesConcussed"),
        (51, S::AlliesSeized, REPORT, "AlliesSeized"),
        (53, S::AlliesMarked, REPORT, "AlliesMarked"),
        (56, S::AlliesSlowed, GLOBAL, "AlliesSlowed"),
        (57, S::EnemiesJammed, GLOBAL, "EnemiesJammed"),
        (62, S::UtilDestroyed, GLOBAL, "UtilDestroyed"),
        (65, S::DebuffResisted, GLOBAL, "DebuffResisted"),
        (67, S::AlliesHealed, GLOBAL, "AlliesHealed"),
        (68, S::EnemiesHealed, GLOBAL, "EnemiesHealed"),
        (73, S::AlliesDetained, GLOBAL, "AlliesDetained"),
    ];
    assert_eq!(expected.len(), 33);
    assert_eq!(S::ALL, expected.map(|(_, kind, _, _)| kind));
    for code in 0..=u8::MAX {
        let kind = expected.iter().find(|e| e.0 == code).map(|e| e.1);
        assert_eq!(S::from_code(code), kind, "code {code}");
    }
    for (code, kind, table, key) in expected {
        assert_eq!((kind.code(), kind.table(), kind.key()), (code, table, key));
        let mut label = Label {
            table,
            key: key.into(),
        };
        assert_eq!(S::resolve(code, &label), Some(kind));
        assert_eq!(S::resolve(code ^ 1, &label), None);
        label.table = if table == GLOBAL { REPORT } else { GLOBAL };
        assert_eq!(S::resolve(code, &label), None);
        label.table = table.rsplit('.').next().unwrap();
        assert_eq!(S::resolve(code, &label), None);
        label.table = table;
        label.key = key.to_ascii_lowercase().into();
        assert_eq!(S::resolve(code, &label), None);
    }
}

#[test]
fn statistics_queries_retain_unknown_labels_and_sparse_changes() {
    let mut f = Fixture::bound();
    f.add(array(1, [(0, cast(2.))]));
    f.add(target(3.));
    f.add(one(13, one(15, text(window::GLOBAL, "HealingDone"))));
    let h = f.collect().unwrap();
    assert_eq!(h.changes().len(), 3);
    let results = h
        .changes_for(Statistic::HealingDone)
        .map(|(change, effect)| (change.frame, effect.targets[0].value.value))
        .collect::<Vec<_>>();
    assert_eq!(results, [(0, 2.), (1, 3.)]);
    assert_eq!(h.changes_for(Statistic::EnemiesHealed).count(), 0);
    let mut change = h.changes()[2].clone();
    let effect = h.effect(&change).unwrap();
    assert_eq!(effect.statistic_kind(), None);
    assert_eq!(effect.statistic.value, 9);
    assert_eq!(effect.label.value.table, window::GLOBAL);
    change.effect = u8::MAX;
    assert_eq!(h.effect(&change), None);
    change.frame = usize::MAX;
    assert_eq!(h.effect(&change), None);
}

#[test]
fn empty_targets_are_a_change_once_and_replacement_drops_presence() {
    let mut f = Fixture::new();
    let mut start = initial();
    start.push((13, array(1, [(0, effect(4.))])));
    f.add(array(1, [(0, start.clone())]));
    f.add(one(13, one(18, array(0, []))));
    f.add(one(13, one(18, array(0, []))));
    f.add(one(12, unpack(&3_i32.to_le_bytes())));
    f.add(array(1, [(0, start)]));
    f.add(one(13, array(0, [])));
    f.add(array(1, [(0, initial())]));
    let h = f.collect().unwrap();
    assert!(h.changes().iter().map(|c| c.frame).eq([0, 1, 4]));
    for c in &h.changes()[1..] {
        assert_eq!(c.delta.difference(), Some(0.));
        assert!(c.targets.is_empty());
    }
    for i in 0..7 {
        let p = h.presence(i).unwrap();
        assert_eq!(p.effects, i != 6);
        assert!(!p.locations);
        assert_eq!(p.targets(0), (1..=3).contains(&i));
        assert!(!p.targets(usize::MAX));
    }
    assert!(h.presence(7).is_none());
}

#[test]
fn trimming_an_effect_drops_target_presence_before_an_append() {
    let mut f = Fixture::new();
    let mut second = effect(5.);
    second[0].1 = unpack(&[1])[..7].to_vec();
    second[1].1 = text(window::REPORT, "DamageDealt");
    let mut with_targets = second.clone();
    with_targets.push((18, array(0, [])));
    let mut start = initial();
    start.push((13, array(2, [(0, effect(3.)), (1, with_targets)])));
    f.add(array(1, [(0, start)]));
    f.add(one(13, one(16, amount(4.))));
    f.add(one(13, array(2, [(1, second)])));
    let h = f.collect().unwrap();
    assert!(h.presence(0).unwrap().targets(1));
    assert!(!h.presence(1).unwrap().targets(1));
    assert!(!h.presence(2).unwrap().targets(1));
}

pub(crate) fn example_cast(phase: u8, offset: f32) -> (History, crate::gameplay::RoundTable) {
    use crate::gameplay::{PhaseTransition, PlayedRound, RoundPhase, RoundTable};
    let mut f = Fixture::new();
    let mut members = cast(1.);
    members[3] = (6, unpack(&[phase]));
    members[4] = (7, amount(offset));
    f.add(array(1, [(0, members)]));
    let h = f.collect().unwrap();
    let declaration = h.rounds()[0];
    let round = PlayedRound {
        declaration: Some(declaration),
        open_ms: 90,
        reset_ms: Some(90),
        start_ms: Some(100),
        buy_end_ms: Some(201),
        post_round_ms: Some(1000),
        ..Default::default()
    };
    let transitions = [(0, 90, 2), (1, 100, 3), (2, 201, 4), (4, 1000, 5)]
        .map(|(field_row_ordinal, time_ms, value)| PhaseTransition {
            field_row_ordinal,
            time_ms,
            phase: RoundPhase::from_wire(value),
        })
        .to_vec();
    (
        h,
        RoundTable {
            played: vec![round],
            starts: vec![declaration],
            transitions,
            ..Default::default()
        },
    )
}

#[test]
fn cast_estimates_keep_phases_separate_and_round_only_the_sum() {
    use crate::gameplay::RoundPhase;
    for code in 0..=255 {
        assert_eq!(RoundPhase::from_wire(code).wire_value(), code);
    }
    for (phase, origin) in [(2, 90), (3, 100), (4, 201), (5, 1000)] {
        let (h, table) = example_cast(phase, 0.0625);
        let clock = h.cast_clock(0, &table).unwrap();
        assert_eq!(clock.reported_phase.wire_value(), phase);
        assert_eq!(clock.before_update.unwrap().phase, RoundPhase::BuyPhaseEnd);
        assert_eq!(
            clock.through_ms.unwrap().phase,
            RoundPhase::UnnamedPostRound
        );
        assert_eq!(clock.observed_ms, 1000);
        assert_eq!(clock.buy_end.unwrap().time_ms, 263.5);
        let estimate = clock.reported.unwrap();
        assert_eq!(estimate.origin_ms, origin);
        assert_eq!(estimate.time_ms, f64::from(origin) + 62.5);
        assert_eq!(estimate.observation_lag_ms, 937.5 - f64::from(origin));
        assert_eq!(clock.agreed_ms(), (phase == 4).then_some(264));
    }
    for (origin, offset, expected) in [
        (200, 0.0625, Some(262)),
        (201, 0.0625, Some(264)),
        (u32::MAX - 125, 0.125, Some(u32::MAX)),
        (u32::MAX - 124, 0.125, None),
    ] {
        let (h, mut table) = example_cast(4, offset);
        table.played[0].buy_end_ms = Some(origin);
        let clock = h.cast_clock(0, &table).unwrap();
        assert_eq!(clock.agreed_ms(), expected, "{origin} {offset}");
    }
}

#[test]
fn cast_estimates_refuse_ambiguous_or_missing_origins_and_unusable_offsets() {
    let (h, mut table) = example_cast(3, 0.);
    table.played[0].buy_end_ms = None;
    let clock = h.cast_clock(0, &table).unwrap();
    assert_eq!(clock.reported.unwrap().time_ms, 100.);
    assert_eq!(clock.buy_end, None);
    assert_eq!(clock.agreed_ms(), None);
    assert_eq!(h.cast_clock(1, &table), None);
    table.played.push(table.played[0].clone());
    assert_eq!(h.cast_clock(0, &table), None);
    table.played.pop();
    table.played[0].declaration.as_mut().unwrap().time_ms += 1;
    assert_eq!(h.cast_clock(0, &table), None);
    for phase in [6, 255] {
        let (h, table) = example_cast(phase, 0.);
        let clock = h.cast_clock(0, &table).unwrap();
        assert!(clock.reported.is_none() && clock.buy_end.is_some());
        assert_eq!(clock.agreed_ms(), None);
    }
    for (offset, expected) in [(0., Some(201)), (-0.0625, None), (5_000_000., None)] {
        let (h, table) = example_cast(4, offset);
        assert_eq!(h.cast_clock(0, &table).unwrap().agreed_ms(), expected);
    }
}
