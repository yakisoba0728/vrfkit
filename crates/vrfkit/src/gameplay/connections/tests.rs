use super::source::MEMBERS;
use super::*;
use crate::gameplay::tests::{batch, declaration, packed, subject};
use crate::groups::{BOMB_PLAYER_STATE as PLAYER, OWNER_EXCLUSIVE_PLAYER_INFO as VIEW};
use crate::{ActorRecord, FieldRecord, FieldValue, PacketSchema, ReplayRecords};
use vrf_schema::{NetFieldExport, NetFieldExportGroup, NetGuidCache, NetworkGuid};
use vrf_testkit::{BitWrite, BitWriter, pack, replay_preamble};

const TEAM: &str = "/Script/ShooterGame.BombTeamComponent";
const A: u32 = 2;
const B: u32 = 4;
const X: u32 = 6;
const Y: u32 = 8;
const FIRST: u32 = 100;
const SECOND: u32 = 300;
const RED: (Option<&str>, Option<bool>, Option<u8>) = (Some("a"), Some(false), Some(4));
const OTHER: (Option<&str>, Option<bool>, Option<u8>) = (Some("b"), Some(false), Some(2));

fn group(cache: &mut NetGuidCache, index: u32, path: &str, handles: &[(u32, &str, u32)]) {
    cache
        .add_export_group(NetFieldExportGroup::new(path.into(), index, 256))
        .unwrap();
    for &(handle, name, compatible_checksum) in handles {
        assert!(
            cache
                .set_field_on_group(
                    index,
                    NetFieldExport {
                        handle,
                        name: name.into(),
                        compatible_checksum
                    }
                )
                .unwrap()
        );
    }
}

fn unique(digit: &str) -> Vec<u8> {
    let mut raw = vec![248, 5, 0, 0, 0];
    raw.extend(b"Riot\0");
    raw.extend(subject(0, digit).raw_bits.unwrap());
    raw
}

struct Fixture {
    cache: NetGuidCache,
    summary: ReplaySummary,
    actors: Vec<ActorRecord>,
    rows: Vec<FieldRecord>,
    handle: u32,
}

impl Fixture {
    fn new(version: &str) -> Self {
        let mut summary = ReplayReader
            .read(&replay_preamble(), |_| Ok::<_, ()>(()))
            .unwrap();
        let branch = format!("++Ares-Core+release-{version}");
        let handle = crate::sink::ArrayRoutePlan::connection_parent(&branch).unwrap();
        summary.metadata.header.replay_version.branch = branch;
        let mut cache = NetGuidCache::new();
        group(
            &mut cache,
            1,
            PLAYER,
            &[
                (11, "Owner", 1022089157),
                (20, "UniqueId", 1496955607),
                (23, "Subject", 739601100),
            ],
        );
        group(&mut cache, 2, TEAM, &[(2, "241", 965928656)]);
        let mut view = vec![(11, "Owner", 1022089157)];
        view.extend(
            MEMBERS
                .iter()
                .enumerate()
                .map(|(i, &(name, crc))| (handle + i as u32, name, crc)),
        );
        group(&mut cache, 3, VIEW, &view);
        let actors =
            [(A, PLAYER), (B, PLAYER), (X, VIEW), (Y, VIEW)].map(|(guid, class)| ActorRecord {
                actor_net_guid: guid,
                channel_index: guid,
                class_path: Some(class.into()),
                event: "open",
                ..ActorRecord::default()
            });
        let mut data = Self {
            cache,
            summary,
            actors: actors.into(),
            rows: Vec::new(),
            handle,
        };
        for (actor, digit) in [(A, "a"), (B, "b")] {
            data.add_player(actor, digit);
        }
        data
    }

    fn add_player(&mut self, actor: u32, digit: &str) {
        let component = actor + 64;
        self.cache
            .set_net_guid_path(component, "BombTeam", Some(NetworkGuid(actor)))
            .unwrap();
        let id = FieldRecord {
            time_ms: 1,
            ..subject(actor, digit)
        };
        self.rows.push(FieldRecord {
            field_name: Some("UniqueId".into()),
            handle: 20,
            compatible_checksum: Some(1496955607),
            bit_count: 408,
            raw_bits: Some(unique(digit).into()),
            value: FieldValue::Str(format!(
                r#"{{"prefix":248,"type":"Riot","id":"{}"}}"#,
                id.value_str().unwrap()
            )),
            ..id.clone()
        });
        self.rows.push(FieldRecord {
            field_name: Some("241".into()),
            handle: 2,
            compatible_checksum: Some(965928656),
            group_path: TEAM.into(),
            object_net_guid: Some(component),
            bit_count: 8,
            raw_bits: Some(vec![0].into()),
            value: FieldValue::None,
            ..id.clone()
        });
        self.rows.push(id);
    }

    fn owner(&mut self, actor: u32, t: u32, controller: u32) -> u64 {
        self.rows.push(FieldRecord {
            time_ms: t,
            packet_id: t,
            handle: 11,
            field_name: Some("Owner".into()),
            group_path: if matches!(actor, X | Y) { VIEW } else { PLAYER }.into(),
            compatible_checksum: Some(1022089157),
            ..declaration(0, actor, controller)
        });
        self.rows.len() as u64 - 1
    }

    fn array(
        &mut self,
        actor: u32,
        t: u32,
        slots: &[(Option<&str>, Option<bool>, Option<u8>)],
    ) -> u64 {
        let parent = FieldRecord {
            time_ms: t,
            packet_id: t,
            group_path: VIEW.into(),
            field_name: Some(MEMBERS[0].0.into()),
            compatible_checksum: Some(MEMBERS[0].1),
            handle: self.handle,
            value: FieldValue::None,
            ..declaration(0, actor, 0)
        };
        let mut bits = BitWriter::new();
        bits.int_packed(slots.len() as u32);
        for (i, &(player, afk, status)) in slots.iter().enumerate() {
            if player.is_none() && afk.is_none() && status.is_none() {
                continue;
            }
            bits.int_packed(i as u32 + 1);
            let mut leaf = |n: usize, width: u32, raw: Vec<u8>| {
                let handle = self.handle + n as u32;
                bits.int_packed(handle + 1).int_packed(width);
                if width == 408 {
                    bits.bytes(&raw);
                } else {
                    bits.bits(u64::from(raw[0]), width);
                }
                if self.handle == 47 {
                    self.rows.push(FieldRecord {
                        handle,
                        compatible_checksum: None,
                        bit_count: width,
                        raw_bits: Some(raw.into()),
                        field_name: Some(format!("{}[{i}].{}", MEMBERS[0].0, MEMBERS[n].0).into()),
                        ..parent.clone()
                    });
                }
            };
            if let Some(s) = player {
                leaf(1, 408, unique(s));
            }
            if let Some(f) = afk {
                leaf(2, 1, vec![u8::from(f)]);
            }
            if let Some(c) = status {
                leaf(3, 3, vec![c]);
            }
            bits.int_packed(0);
        }
        bits.int_packed(0);
        self.rows.push(FieldRecord {
            bit_count: bits.bit_len(),
            raw_bits: Some(pack(&bits).into()),
            ..parent
        });
        self.rows.len() as u64 - 1
    }

    fn collect(mut self) -> Result<History, Error> {
        let mut builder = Builder::default();
        builder.observe(&ReplayEvent::Metadata(&self.summary.metadata))?;
        let schema = PacketSchema(&self.cache);
        builder.observe(&ReplayEvent::Records(ReplayRecords {
            schema,
            actors: &self.actors,
            ..batch(&[], &[])
        }))?;
        for fields in self.rows.chunk_by(|a, b| a.packet_id == b.packet_id) {
            let event = ReplayEvent::Records(ReplayRecords {
                schema,
                fields,
                ..batch(&[], &[])
            });
            if let Err(e) = builder.observe(&event) {
                assert_eq!(builder.observe(&event), Err(e));
                assert_eq!(builder.finish(&self.summary), Err(e));
                return Err(e);
            }
        }
        self.summary.field_rows = self.rows.len() as u64;
        self.summary.actor_rows = self.actors.len() as u64;
        builder.finish(&self.summary)
    }
}

#[test]
fn one_millisecond_includes_later_writes_and_each_member_retains_its_source() {
    for build in ["11.06", "12.03", "12.04", "13.11", "china-13.11"] {
        let mut f = Fixture::new(build);
        let first = f.owner(A, 10, FIRST);
        let full = f.array(X, 10, &[RED, OTHER]);
        f.owner(X, 10, FIRST);
        let second = f.owner(A, 11, 0);
        let updated = f.array(X, 11, &[(None, Some(true), None), (None, None, None)]);
        let code = f.array(X, 12, &[(None, None, Some(3)), (None, None, None)]);
        f.owner(X, 13, 0);
        f.array(X, 14, &[(None, None, Some(2)), (None, None, None)]);
        f.owner(A, 15, FIRST);
        f.owner(X, 15, FIRST);
        let h = f.collect().unwrap();
        assert_eq!(h.players().map(|(p, _)| p).collect::<Vec<_>>(), [A, B]);
        assert_eq!(h.times(), &[10, 11, 12, 13, 14, 15]);
        assert_eq!(h.controllers().len(), 3);
        assert!(h.controllers().iter().map(ControllerWrite::kind).eq([
            Assignment::Initial,
            Assignment::Clear,
            Assignment::AfterClear
        ]));
        assert_eq!(h.controllers()[0].current.raw_bits(), packed(FIRST));
        assert_eq!(h.controllers()[1].previous.unwrap().row_ordinal, first);
        let old = h.controllers()[2].previous.unwrap();
        assert_eq!((old.row_ordinal, old.controller_net_guid), (second, 0));
        assert!(h.owner_at(X, 9).is_none());
        assert_eq!(h.owner_at(X, 14).unwrap().controller_net_guid, 0);
        assert_eq!(h.view_owners().count(), 3);
        assert_eq!(h.votes_at(A, 9), []);
        assert_eq!(
            h.votes_at(A, 10)[0].pair,
            Pair {
                afk: false,
                status: 4
            }
        );
        let v = h.votes_at(A, 12)[0];
        assert_eq!(v.owner.source.actor_net_guid, X);
        assert_eq!(
            v.pair,
            Pair {
                afk: true,
                status: 3
            }
        );
        assert_eq!(
            (
                v.subject_row_ordinal,
                v.afk_row_ordinal,
                v.status_row_ordinal
            ),
            (full, updated, code)
        );
        assert_eq!(h.votes_at(B, 12)[0].afk_row_ordinal, full);
        assert_eq!(h.votes_at(A, 13), []);
        assert_eq!(h.votes_at(0, 15), []);
        assert_eq!(h.next_consensus(A, 12).unwrap().time_ms, 15);
        assert!(h.next_consensus(A, 15).is_none());
        assert_eq!(
            h.changes()
                .iter()
                .filter(|r| r.state == State::Missing)
                .count(),
            2
        );
        assert_eq!(
            (
                h.coverage.owner_arrays,
                h.coverage.without_owner,
                h.coverage.null_owner,
                h.coverage.with_owner
            ),
            (4, 1, 1, 2)
        );
        assert_eq!((h.coverage.changed_slots, h.coverage.leaves), (5, 9));
        assert_eq!(h.coverage.expanded, if full == 7 { 0 } else { 9 });
        assert!(!format!("{h:?}").contains("aaaaaaaa-aaaa"));
    }
}

#[test]
fn pair_set_preserves_changes_between_conflicts_but_ignores_repeated_evidence() {
    let mut f = Fixture::new("13.02");
    f.owner(Y, 10, SECOND);
    f.array(Y, 10, &[RED, OTHER]);
    f.owner(B, 10, SECOND);
    f.owner(X, 10, FIRST);
    f.array(X, 10, &[RED, OTHER]);
    f.owner(A, 10, FIRST);
    for (t, code) in [(11, 1), (12, 3), (13, 3), (14, 4)] {
        f.array(Y, t, &[(None, None, Some(code)), (None, None, None)]);
    }
    f.owner(X, 15, 0);
    let h = f.collect().unwrap();
    let changes = h
        .changes()
        .iter()
        .filter(|r| r.player_state_net_guid == A)
        .map(|r| (r.time_ms, r.state))
        .collect::<Vec<_>>();
    let ok = State::Consensus(Pair {
        afk: false,
        status: 4,
    });
    assert_eq!(
        changes,
        [
            (10, ok),
            (11, State::Conflict),
            (12, State::Conflict),
            (14, ok)
        ]
    );
    let votes = h.votes_at(A, 13);
    assert_eq!(
        (
            votes[0].owner.source.actor_net_guid,
            votes[1].owner.source.actor_net_guid
        ),
        (X, Y)
    );
    assert_eq!(votes[1].array_time_ms, 13);
    assert_eq!(h.votes_at(A, 15).len(), 1);
}

#[test]
fn identity_channel_declarations_and_references_are_independent_checks() {
    for mutation in 0..21 {
        let mut f = Fixture::new("13.11");
        f.owner(A, 2, FIRST);
        f.owner(X, 2, FIRST);
        let end = f.array(X, 2, &[RED]) as usize;
        let want = match mutation {
            0 => {
                f.actors[0].class_path = Some(VIEW.into());
                Error::Actor
            }
            1 => {
                f.rows[6].channel_index = B;
                Error::Actor
            }
            2 => {
                f.rows[end].compatible_checksum = None;
                Error::Declaration
            }
            3 => {
                f.rows[0].value = FieldValue::Str("other".into());
                Error::Identity
            }
            4 => {
                f.rows[2].raw_bits.as_mut().unwrap()[4] = b'c';
                Error::Identity
            }
            5 => {
                f.rows[0].bit_count = 407;
                Error::Identity
            }
            6 => {
                f.rows[1].object_net_guid = f.rows[4].object_net_guid;
                Error::Team
            }
            7 => {
                f.rows[4].raw_bits = Some(vec![2].into());
                Error::Team
            }
            8 => {
                f.rows[1].value = FieldValue::I64(1);
                Error::Team
            }
            9 => {
                f.rows[6].raw_bits = Some(packed(SECOND).into());
                Error::Reference
            }
            10 => {
                f.owner(A, 3, 9);
                Error::Reference
            }
            11 => {
                f.owner(B, 3, FIRST);
                Error::Owner
            }
            12 => {
                f.owner(Y, 3, SECOND);
                Error::Owner
            }
            13 => {
                f.owner(B, 3, SECOND);
                f.owner(X, 3, SECOND);
                Error::Owner
            }
            14 => {
                f.rows[6].time_ms = 0;
                Error::Order
            }
            15 => {
                f.rows.remove(0);
                Error::Identity
            }
            16 => {
                f.rows.insert(0, f.rows[0].clone());
                Error::Identity
            }
            17 => {
                f.rows[3].raw_bits = f.rows[0].raw_bits.clone();
                f.rows[3].value = f.rows[0].value.clone();
                Error::Identity
            }
            18 => {
                f.rows[6].handle += 1;
                Error::Declaration
            }
            19 => {
                f.cache
                    .set_field_on_group(
                        3,
                        NetFieldExport {
                            handle: 50,
                            name: "ConnectionStatus".into(),
                            compatible_checksum: 0,
                        },
                    )
                    .unwrap();
                Error::Declaration
            }
            _ => {
                f.rows[0].object_net_guid = Some(B);
                Error::Actor
            }
        };
        assert_eq!(f.collect(), Err(want), "case {mutation}");
    }
}

#[test]
fn full_parent_and_expanded_children_must_agree_exactly() {
    for mutation in 0..17 {
        let mut f = Fixture::new("13.11");
        let end = f.array(X, 2, &[RED]) as usize;
        let want = match mutation {
            0 => {
                f.rows[end].bit_count += 1;
                Error::Window
            }
            1 => {
                *f.rows[end].raw_bits.as_mut().unwrap().last_mut().unwrap() |= 128;
                Error::Window
            }
            2 => {
                f.rows[end].value = FieldValue::Bool(true);
                Error::Window
            }
            3 => {
                f.rows[end - 3].value = FieldValue::Str("wrong".into());
                Error::Children
            }
            4 => {
                f.rows[end - 2].value = FieldValue::Bool(true);
                Error::Children
            }
            5 => {
                f.rows[end - 1].value = FieldValue::I64(1);
                Error::Children
            }
            6 => {
                f.rows[end - 2].compatible_checksum = Some(1);
                Error::Children
            }
            7 => {
                f.rows[end - 1].bit_count = 4;
                Error::Children
            }
            8 => {
                f.rows[end - 3].raw_bits = Some(unique("b").into());
                Error::Children
            }
            9 => {
                f.rows[end - 2].raw_bits = Some(vec![1].into());
                Error::Children
            }
            10 => {
                f.rows[end - 1].raw_bits = Some(vec![1].into());
                Error::Children
            }
            11 => {
                f.rows[end - 2].field_name = Some(format!("{}[00].bIsAfk", MEMBERS[0].0).into());
                Error::Children
            }
            12 => {
                f.rows[end - 2].handle += 1;
                Error::Children
            }
            13 => {
                f.rows[end - 3].actor_net_guid = Y;
                Error::Children
            }
            14 => {
                f.rows.remove(end - 1);
                Error::Children
            }
            15 => {
                f.rows.pop();
                Error::Children
            }
            _ => {
                f.rows.insert(end, f.rows[end - 1].clone());
                Error::Children
            }
        };
        assert_eq!(f.collect(), Err(want), "case {mutation}");
    }
}

#[test]
fn slots_must_be_complete_and_unique_after_the_whole_update() {
    for mutation in 0..6 {
        let mut f = Fixture::new("13.05");
        let want = match mutation {
            0 => {
                f.array(X, 2, &[(None, None, Some(3))]);
                Error::Slots
            }
            1 => {
                f.array(X, 2, &[RED, RED]);
                Error::Slots
            }
            2 => {
                f.array(X, 2, &[RED, OTHER]);
                f.array(X, 3, &[RED]);
                Error::Slots
            }
            3 => {
                f.array(X, 2, &[(Some("c"), Some(false), Some(4))]);
                Error::Identity
            }
            4 => {
                f.rows[4].raw_bits = Some(vec![1].into());
                f.array(X, 2, &[RED, OTHER]);
                Error::Team
            }
            _ => {
                f.array(X, 2, &[(None, None, None), OTHER]);
                Error::Slots
            }
        };
        assert_eq!(f.collect(), Err(want), "case {mutation}");
    }
    let mut f = Fixture::new("13.05");
    f.owner(A, 2, FIRST);
    f.owner(X, 2, FIRST);
    f.array(X, 2, &[RED, OTHER]);
    let last = f.array(X, 3, &[OTHER, RED]);
    let h = f.collect().unwrap();
    assert_eq!(h.coverage.replacements, 2);
    assert_eq!(h.votes_at(A, 2)[0].index, 0);
    let v = h.votes_at(A, 3)[0];
    assert_eq!((v.index, v.subject_row_ordinal), (1, last));
    assert_eq!(h.changes().len(), 2);
}

#[test]
fn branch_and_completion_checks_prevent_partial_results() {
    let mut f = Fixture::new("13.05");
    let mut b = Builder::default();
    assert_eq!(b.finish(&f.summary), Err(Error::Incomplete));
    b = Builder::default();
    b.observe(&ReplayEvent::Metadata(&f.summary.metadata))
        .unwrap();
    f.summary.actor_rows = 1;
    assert_eq!(b.finish(&f.summary), Err(Error::Incomplete));
    let mut b = Builder::default();
    b.observe(&ReplayEvent::Metadata(&f.summary.metadata))
        .unwrap();
    assert_eq!(
        b.observe(&ReplayEvent::Metadata(&f.summary.metadata)),
        Err(Error::Incomplete)
    );
    let mut b = Builder::default();
    f.summary
        .metadata
        .header
        .replay_version
        .branch
        .push_str("-unknown");
    assert_eq!(
        b.observe(&ReplayEvent::Metadata(&f.summary.metadata)),
        Err(Error::Unsupported)
    );
    assert_eq!(b.finish(&f.summary), Err(Error::Unsupported));
}

fn extra_state(f: &mut Fixture, actor: u32, digit: &str, observer: bool) {
    const OBSERVER: &str =
        "/Game/GameModes/Common/BaseObserverPlayerState.BaseObserverPlayerState_C";
    let class = if observer { OBSERVER } else { PLAYER };
    f.actors.push(ActorRecord {
        actor_net_guid: actor,
        channel_index: actor,
        class_path: Some(class.into()),
        event: "open",
        ..ActorRecord::default()
    });
    f.add_player(actor, digit);
    if observer {
        group(
            &mut f.cache,
            4,
            OBSERVER,
            &[(20, "UniqueId", 1496955607), (23, "Subject", 739601100)],
        );
        f.rows.remove(f.rows.len() - 2);
        for row in f.rows.iter_mut().rev().take(2) {
            row.group_path = OBSERVER.into();
        }
    }
}

#[test]
fn extra_slots_require_an_independent_roster_or_observer_and_observers_do_not_vote_as_players() {
    for build in ["13.02", "13.04", "13.05", "13.11"] {
        let mut f = Fixture::new(build);
        let observer = build == "13.04";
        for (i, digit) in ["c", "d", "e", "1", "2", "3", "4", "5", "f"]
            .into_iter()
            .enumerate()
        {
            extra_state(&mut f, 10 + i as u32 * 2, digit, observer && digit == "f");
        }
        f.owner(A, 1, FIRST);
        f.owner(X, 2, FIRST);
        let slots = ["a", "b", "c", "d", "e", "f"].map(|id| (Some(id), Some(false), Some(4)));
        f.array(X, 2, &slots);
        let mut sparse = [(None, None, None); 6];
        sparse[0] = (None, Some(true), None);
        f.array(X, 3, &sparse);
        let result = f.collect();
        if build == "13.11" {
            assert_eq!(result, Err(Error::Window));
            continue;
        }
        let h = result.unwrap();
        assert_eq!(h.coverage.observers, u64::from(observer));
        assert_eq!(h.coverage.players, if observer { 10 } else { 11 });
        assert_eq!(h.votes_at(26, 3).len(), usize::from(!observer));
        assert_eq!(h.changes().len(), if observer { 6 } else { 7 });
    }
}

#[test]
fn base_slot_replacements_are_checked_independently_and_never_cast_votes() {
    const JANUS: &str = "/Game/GameModes/Common/BaseJanusPlayerState.BaseJanusPlayerState_C";
    const BASE: &str = "/Game/GameModes/Common/BaseReplayPlayerState.BaseReplayPlayerState_C";
    for (build, path, handle) in [
        ("11.07", JANUS, 26),
        ("12.05", JANUS, 26),
        ("12.06", JANUS, 29),
        ("12.07", BASE, 29),
        ("13.05", BASE, 29),
    ] {
        let mut f = Fixture::new(build);
        f.handle = handle;
        let members: Vec<_> = MEMBERS
            .iter()
            .enumerate()
            .map(|(i, &(key, crc))| (handle + i as u32, key, crc))
            .collect();
        group(&mut f.cache, 4, path, &members);
        f.actors[2].class_path = Some(path.into());
        let first = f.array(X, 2, &[RED]) as usize;
        f.rows[first].group_path = path.into();
        let next = f.array(X, 3, &[(Some("b"), None, None)]) as usize;
        f.rows[next].group_path = path.into();
        let h = f.collect().unwrap();
        assert_eq!((h.coverage.base_arrays, h.coverage.replacements), (2, 1));
        assert!(h.times().is_empty());
        assert!(h.votes_at(A, 3).is_empty());
        assert!(h.changes().is_empty());
    }
}

#[test]
fn a_controller_reference_cannot_be_a_checked_player_or_owner_actor() {
    for controller in [A, B, X, Y] {
        let mut f = Fixture::new("13.11");
        f.owner(X, 2, controller);
        f.owner(A, 2, controller);
        f.array(X, 2, &[RED]);
        f.owner(Y, 2, 0);
        assert_eq!(f.collect(), Err(Error::Owner));
    }
}

#[test]
fn near_match_array_names_outside_a_declared_route_are_refused() {
    let mut f = Fixture::new("13.05");
    let mut extra = declaration(0, A, 0);
    extra.field_name = Some(format!("{}.ConnectionStatus", MEMBERS[0].0).into());
    extra.packet_id = 2;
    extra.time_ms = 2;
    f.rows.push(extra);
    assert_eq!(f.collect(), Err(Error::Declaration));
}

#[test]
fn repeated_owner_writes_remain_explicit_at_equal_times() {
    use Assignment::*;
    let mut f = Fixture::new("13.06");
    for value in [0, 0, FIRST, FIRST, SECOND] {
        f.owner(A, 2, value);
    }
    let h = f.collect().unwrap();
    assert!(h.controllers().iter().map(ControllerWrite::kind).eq([
        Clear,
        Clear,
        AfterClear,
        AfterNonzero,
        AfterNonzero
    ]));
    assert_eq!(
        h.controllers()[1].previous.unwrap(),
        h.controllers()[0].current
    );
    assert!(h.controllers()[0].previous.is_none());
    assert!(h.changes().is_empty());
}
