#![forbid(unsafe_code)]

//! Independently bound views contribute one current vote each. The three
//! sparse slot members retain the physical positions of their own writes.
use super::support::*;
use vrf_decode::Routes;
use vrf_engine::{ReplayEvent, ReplayRecords};
use vrf_game::connections::{Assignment, Builder, Error, History, Pair, State};
use vrf_records::{FieldRecord, FieldValue};
use vrf_testkit::{
    BitWrite,
    replication::uint,
    schema::{Group, Guid, Snapshot},
};

const INFO: &str = "/Script/ShooterGame.OwnerExclusivePlayerInfo";
const TEAM: &str = "/Script/ShooterGame.BombTeamComponent";
const ROOT: &str = "AllPlayersObfuscatedPlayerInformation";
const CHILDREN: [(&str, u32); 3] = [
    ("SubjectUniqueId", 436_080_552),
    ("bIsAfk", 2_128_726_062),
    ("ConnectionStatus", 2_394_924_769),
];

fn identity_bits(digit: char) -> Vec<bool> {
    let s = subject(2, digit);
    let mut bits = Vec::new();
    bits.u8(248).fstring("Riot").fstring(s.value_str().unwrap());
    bits
}
fn schema_rows() -> Snapshot {
    let mut info = Group::new(3, INFO, 51)
        .field(11, "Owner", 1_022_089_157)
        .field(47, ROOT, 1_349_268_968);
    for (i, (name, crc)) in CHILDREN.into_iter().enumerate() {
        info = info.field(48 + i as u32, name, crc);
    }
    Snapshot {
        guids: vec![Guid::new(22, 2, "BombTeam")],
        groups: vec![
            Group::new(1, PLAYER, 24)
                .field(11, "Owner", 1_022_089_157)
                .field(20, "UniqueId", 1_496_955_607)
                .field(23, "Subject", 739_601_100),
            Group::new(2, TEAM, 3).field(2, "241", 965_928_656),
            info,
        ],
    }
}
fn raw(mut row: FieldRecord, bits: &[bool]) -> FieldRecord {
    row.bit_count = bits.len() as u32;
    row.raw_bits = Some(vrf_testkit::pack(bits).into());
    row
}
fn owner(id: u32, target: u32, time: u32) -> FieldRecord {
    let path = if id == 2 { PLAYER } else { INFO };
    at(
        reference(field(id, path, 11, "Owner", 1_022_089_157), target),
        time,
    )
}
fn account() -> Vec<FieldRecord> {
    let mut team = raw(field(2, TEAM, 2, "241", 965_928_656), &uint(0, 8));
    team.object_net_guid = Some(22);
    vec![
        subject(2, 'c'),
        team,
        raw(
            field(2, PLAYER, 20, "UniqueId", 1_496_955_607),
            &identity_bits('c'),
        ),
        owner(2, 32, 501),
    ]
}
fn patch(
    rows: &mut Vec<FieldRecord>,
    view: u32,
    t: u32,
    initial: bool,
    flag: Option<bool>,
    code: Option<u8>,
) -> u64 {
    let parts = [
        initial.then(|| identity_bits('c')),
        flag.map(|b| vec![b]),
        code.map(|c| uint(c.into(), 3)),
    ];
    let mut body = Vec::new();
    body.int_packed(1).int_packed(1);
    for (i, part) in parts.into_iter().enumerate() {
        let Some(part) = part else { continue };
        let handle = 48 + i as u32;
        body.field(handle, &part);
        let path = format!("{ROOT}[0].{}", CHILDREN[i].0);
        let mut child = raw(field(view, INFO, handle, &path, 0), &part);
        child.compatible_checksum = None;
        rows.push(at(child, t));
    }
    body.int_packed(0).int_packed(0);
    let index = rows.len() as u64;
    rows.push(at(
        raw(field(view, INFO, 47, ROOT, 1_349_268_968), &body),
        t,
    ));
    index
}
fn collect(fields: &[FieldRecord]) -> Result<History, Error> {
    let schema = schema(&schema_rows());
    let actors = [open(2, PLAYER), open(4, INFO), open(6, INFO)];
    let mut replay = summary(Routes::NONE);
    let mut builder = Builder::default();
    builder.observe(&ReplayEvent::Metadata(&replay.metadata))?;
    builder.observe(&ReplayEvent::Records(ReplayRecords {
        actors: &actors,
        ..Default::default()
    }))?;
    for rows in fields.chunk_by(|a, b| a.packet_id == b.packet_id) {
        if let Err(e) = builder.observe(&ReplayEvent::Records(ReplayRecords {
            fields: rows,
            schema: schema.packet_schema(),
            ..Default::default()
        })) {
            assert_eq!(
                builder.observe(&ReplayEvent::Metadata(&replay.metadata)),
                Err(e)
            );
            return builder.finish(&replay);
        }
    }
    count(&mut replay, fields, &actors, &[]);
    builder.finish(&replay)
}
#[test]
fn one_view_keeps_independent_member_origins_through_a_clear() {
    let mut rows = account();
    let base = patch(&mut rows, 4, 505, true, Some(false), Some(4));
    rows.push(owner(4, 32, 505));
    let flag = patch(&mut rows, 4, 520, false, Some(true), None);
    let code = patch(&mut rows, 4, 530, false, None, Some(2));
    rows.extend([
        owner(4, 0, 535),
        owner(2, 0, 535),
        owner(2, 32, 540),
        owner(4, 32, 540),
    ]);
    let out = collect(&rows).unwrap();
    assert!(out.votes_at(2, 504).is_empty());
    assert_eq!(
        out.votes_at(2, 505)[0].pair,
        Pair {
            afk: false,
            status: 4
        }
    );
    let v = out.votes_at(2, 530)[0];
    assert_eq!(
        (
            v.subject_row_ordinal,
            v.afk_row_ordinal,
            v.status_row_ordinal
        ),
        (base, flag, code)
    );
    assert_eq!(
        v.pair,
        Pair {
            afk: true,
            status: 2
        }
    );
    assert_eq!(out.votes_at(2, 535), []);
    assert_eq!(out.votes_at(2, 540)[0].pair, v.pair);
    assert_eq!(out.times(), [505, 520, 530, 535, 540]);
    assert_eq!(
        out.controllers()
            .iter()
            .map(|c| c.kind())
            .collect::<Vec<_>>(),
        [
            Assignment::Initial,
            Assignment::Clear,
            Assignment::AfterClear
        ]
    );
    assert_eq!(out.controllers()[1].previous.unwrap().row_ordinal, 3);
    assert_eq!(out.controllers()[1].current.raw_bits(), [0]);
    assert_eq!(out.coverage.owner_arrays, 3);
    assert_eq!(out.coverage.expanded, 5);
}
#[test]
fn conflicting_views_collapse_only_at_the_end_of_the_millisecond() {
    let mut rows = account();
    for (id, status) in [(4, 4), (6, 3)] {
        rows.push(owner(id, 32, 510));
        patch(&mut rows, id, 510, true, Some(false), Some(status));
    }
    patch(&mut rows, 4, 520, false, None, Some(3));
    patch(&mut rows, 4, 520, false, None, Some(2));
    patch(&mut rows, 6, 530, false, None, Some(2));
    patch(&mut rows, 4, 540, false, None, Some(2));
    rows.extend([owner(4, 0, 550), owner(6, 0, 550)]);
    let out = collect(&rows).unwrap();
    let at: Vec<_> = out.changes().iter().map(|c| (c.time_ms, c.state)).collect();
    assert_eq!(
        at,
        [
            (510, State::Conflict),
            (520, State::Conflict),
            (
                530,
                State::Consensus(Pair {
                    afk: false,
                    status: 2
                })
            ),
            (550, State::Missing)
        ]
    );
    assert_eq!(out.votes_at(2, 520).len(), 2);
    assert_eq!(out.next_consensus(2, 510).unwrap().time_ms, 530);
    assert!(out.next_consensus(2, 530).is_none());
    assert_eq!(out.votes_at(32, 520), []);
}
#[test]
fn a_status_vote_requires_a_complete_base_and_matching_parent() {
    let mut rows = account();
    patch(&mut rows, 4, 510, false, None, Some(3));
    assert_eq!(collect(&rows), Err(Error::Slots));
    rows.truncate(4);
    let index = patch(&mut rows, 4, 510, true, Some(false), Some(4)) as usize;
    let mut broken = rows.clone();
    broken[index - 2].value = FieldValue::Bool(true);
    assert_eq!(collect(&broken), Err(Error::Children));
    broken = rows.clone();
    broken[index - 1].raw_bits = Some(vec![0].into());
    assert_eq!(collect(&broken), Err(Error::Children));
    broken = rows.clone();
    broken[index].raw_bits.as_mut().unwrap().push(0);
    assert_eq!(collect(&broken), Err(Error::Window));
    rows.pop();
    assert_eq!(collect(&rows), Err(Error::Children));
}
#[test]
fn local_ownership_does_not_confer_identity_or_bypass_team_evidence() {
    let mut rows = account();
    rows.push(owner(4, 34, 510));
    assert_eq!(collect(&rows), Err(Error::Owner));
    rows.pop();
    rows[0] = subject(2, 'd');
    assert_eq!(collect(&rows), Err(Error::Identity));
    rows = account();
    rows[1].object_net_guid = Some(24);
    assert_eq!(collect(&rows), Err(Error::Team));
    rows = account();
    rows[2].channel_index += 1;
    assert_eq!(collect(&rows), Err(Error::Actor));
    rows = account();
    rows[3] = owner(2, 33, 510);
    assert_eq!(collect(&rows), Err(Error::Reference));
}
