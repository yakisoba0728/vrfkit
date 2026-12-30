#![forbid(unsafe_code)]

//! The synthetic component exercises agreements between the embedded sparse
//! array, physical child rows and live packet declarations.
use super::support::*;
use vrf_decode::{FVector, Routes};
use vrf_engine::{ReadError, ReplayEvent, ReplayReader, ReplayRecords};
use vrf_game::abilities::{self, Builder, Error, History, Label, Prefix, Reason, Statistic};
use vrf_records::{FieldRecord, FieldValue, Registry};
use vrf_testkit::{
    BitBuf, BitWrite, Build, Replay,
    event::EventKind,
    replication::{Members, array, dense, float, guid, uint},
    schema::{Group, Guid, Snapshot},
};

const GROUP: &str =
    "/Game/Characters/_Core/Comp_AbilityStatisticsReplicator.Comp_AbilityStatisticsReplicator_C";
const ROOT: &str = "AbilityCastsThisRound";
const PAWN: &str = "/Game/Example/Unit_PC.Unit_PC_C";
const FIELDS: &[(u32, &str, u32)] = &[
    (2, ROOT, 576266545),
    (3, "Player_11_0963330440D68BDF1A8E34B035420342", 1654862958),
    (4, "Slot_12_22D571914FAFD5F0EBD400B7E2F28B36", 4228208913),
    (5, "Round_22_905E6CC0448D2C6270A94C9690101E49", 2136933654),
    (
        6,
        "RoundPhase_25_84478C0047988409FEEC9E95C15DFB02",
        2267879547,
    ),
    (7, "CastTime_4_5AE288704801A9B74D6D159DFC2BD147", 3411988874),
    (
        8,
        "CastLocation_21_61F4B6BC47A10FE8CD34D29141FC9B88",
        2086392256,
    ),
    (
        9,
        "EffectLocations_43_87E1E5154C2FB9C8A2D7FABF07AB5AF2",
        4177120669,
    ),
    (
        10,
        "EffectLocations_43_87E1E5154C2FB9C8A2D7FABF07AB5AF2",
        157437919,
    ),
    (
        12,
        "DestroyedCount_36_5936AB33418F8A2AB3A52DBF4492CF7F",
        3570241064,
    ),
    (
        13,
        "Effects_16_261D1D464B8B155AEE02A58E843AACB8",
        4212215710,
    ),
    (
        14,
        "Statistic_2_0868666A4F6501815AB301BB615B2B5C",
        1046360960,
    ),
    (
        15,
        "LocalizedStat_14_C3A26F5E46CDAD94571AE6B0EDEA058B",
        1501442154,
    ),
    (16, "Value_7_E46F38AE4D245059AF7BB09E301C3C65", 1381242086),
    (17, "Time_8_6CD58DD7441CBD0407DD1F89FDD05167", 3277153980),
    (
        18,
        "AffectedTargetsArray_29_CA57B47B4F4CB9D69F7E61865EB48BD4",
        1657992962,
    ),
    (
        19,
        "AffectedPlayer_2_BAF988E34EAAE6B7A1D4758455186559",
        1155505403,
    ),
    (20, "Value_5_203891704B7EF064EDB5528BFECC4807", 1449763166),
];

fn declarations(corrupt: bool) -> Registry {
    let mut component = Group::new(1, GROUP, 25);
    for &(handle, name, crc) in FIELDS {
        component = component.field(handle, name, crc + u32::from(corrupt && handle == 20));
    }
    schema(&Snapshot {
        guids: vec![Guid::new(6, 4, "Comp_AbilityStatisticsReplicator")],
        groups: vec![
            component,
            Group::new(2, PLAYER, 199)
                .field(20, "UniqueId", 1496955607)
                .field(198, "SpawnedCharacter", 1413303948),
            Group::new(3, PAWN, 15).field(14, "PlayerState", 3964024390),
        ],
    })
}

fn identity() -> Vec<FieldRecord> {
    let mut id = field(2, PLAYER, 20, "UniqueId", 1496955607);
    let mut data = vec![248];
    vrf_testkit::add_fstring(&mut data, "Riot");
    data.extend_from_slice(subject(2, 'c').raw_bits.as_deref().unwrap());
    id.bit_count = data.len() as u32 * 8;
    id.raw_bits = Some(data.into());
    vec![
        id,
        spawned(2, 4),
        reference(field(4, PAWN, 14, "PlayerState", 3964024390), 2),
    ]
}

fn write(handle: u32, mut name: String, bits: &BitBuf, value: FieldValue) -> FieldRecord {
    let &(_, label, crc) = FIELDS.iter().find(|f| f.0 == handle).unwrap();
    if handle != 2 {
        name.push('.');
        name.push_str(label);
    }
    let mut row = field(4, GROUP, handle, &name, crc);
    row.object_net_guid = Some(6);
    row.compatible_checksum = (handle == 2).then_some(crc);
    let (raw, width) = bits.finish();
    row.bit_count = width;
    row.raw_bits = Some(raw.into());
    row.value = value;
    row
}

fn parent(bits: &BitBuf) -> FieldRecord {
    write(2, ROOT.to_owned(), bits, FieldValue::None)
}

fn cast(out: &mut Vec<FieldRecord>, i: u8, healing: bool) -> Members {
    use FieldValue::{F64, I64, Str};
    let path = format!("{ROOT}[{i}]");
    let subject = subject(2, 'c');
    let mut id = BitBuf::new();
    id.bytes(subject.raw_bits.as_deref().unwrap());
    let mut members = Vec::new();
    for (h, payload, typed) in [
        (3, id, subject.value),
        (4, uint(3, 8), I64(3)),
        (5, uint(0, 32), I64(0)),
        (6, uint(4, 8), I64(4)),
        (7, float(1.5), F64(1.5)),
        (8, vec![false; 192], Str(FVector::default().to_string())),
        (12, uint(0, 32), I64(0)),
    ] {
        out.push(write(h, path.clone(), &payload, typed));
        members.push((h, payload));
    }
    if healing {
        let mut text = BitBuf::new();
        text.u32(0)
            .u8(11)
            .bit(false)
            .fstring(Statistic::HealingDone.table())
            .i32(0)
            .fstring("HealingDone");
        let mut effect = Vec::new();
        let prefix = format!("{path}.Effects[0]");
        for (h, payload, typed) in [
            (14, uint(9, 7), I64(9)),
            (15, text, Str("HealingDone".to_string())),
            (16, float(5.), F64(5.)),
            (17, float(2.), F64(2.)),
        ] {
            out.push(write(h, prefix.clone(), &payload, typed));
            effect.push((h, payload));
        }
        let target = format!("{prefix}.AffectedTargetsArray[0]");
        let mut targets = Vec::new();
        for (h, payload, typed) in [(19, guid(2), I64(2)), (20, float(5.), F64(5.))] {
            out.push(write(h, target.clone(), &payload, typed));
            targets.push((h, payload));
        }
        effect.push((18, dense(&[targets])));
        members.push((13, dense(&[effect])));
    }
    members
}

fn replay(fields: &[FieldRecord], registry: &Registry) -> Result<History, Error> {
    let mut data = Replay::new(Build::V1311);
    data.event(&EventKind::RoundStarted(0).at(100));
    let mut builder = Builder::default();
    let routes = builder.requirements().routes();
    let mut r = ReplayReader::new(builder.requirements())
        .read(&data.finish(), &mut builder)
        .unwrap();
    let actors = [open(2, PLAYER), open(4, PAWN)];
    count(&mut r, fields, &actors, &[]);
    let update = ReplayEvent::Records(ReplayRecords {
        schema: registry.packet_schema(),
        fields,
        actors: &actors,
        wire_routes: routes,
        wire_values: Some(&[]),
        ..Default::default()
    });
    if let Err(e) = builder.observe(&update) {
        assert_eq!(builder.observe(&update), Err(e));
        assert_eq!(builder.finish(&r), Err(e));
        return Err(e);
    }
    builder.finish(&r)
}

#[test]
fn sparse_shrink_ranks_duplicate_casts_from_the_end() {
    let mut fields = identity();
    let a = cast(&mut fields, 0, false);
    let b = cast(&mut fields, 1, false);
    fields.push(parent(&dense(&[a, b])));
    fields.push(write(
        12,
        format!("{ROOT}[0]"),
        &uint(7, 32),
        FieldValue::I64(7),
    ));
    fields.push(parent(&dense(&[vec![(12, uint(7, 32))]])));
    fields.push(parent(&dense(&[])));
    let history = replay(&fields, &declarations(false)).unwrap();
    assert_eq!(history.casts().len(), 2);
    assert_eq!(history.cast_frames(0).count(), 1);
    assert_eq!(history.cast_frames(1).count(), 2);
    let now = &history.frames()[2];
    assert_eq!(now.position, 0);
    assert_eq!(now.values.destroyed.value, 7);
    assert_eq!(now.values.player.ordinal, 3);
    assert_eq!(now.source.unwrap().player_state_net_guid, 2);
    assert_eq!(history.update_at(4, 6, 499), None);
    assert_eq!(history.update_at(4, 6, 500), Some(2));
    assert_eq!(history.coverage.empty_updates, 1);
    assert_eq!(history.coverage.verified_frames, 3);
}

#[test]
fn nested_effect_retains_physical_evidence_and_requires_a_prior_call() {
    let mut fields = identity();
    let first = cast(&mut fields, 0, true);
    fields.push(parent(&dense(&[first])));
    let second = cast(&mut fields, 0, false);
    fields.push(parent(&dense(&[second])));
    let history = replay(&fields, &declarations(false)).unwrap();
    let first = history.presence(0).unwrap();
    assert!(!first.locations && first.effects && first.targets(0));
    assert!(!first.targets(3));
    assert!(!history.presence(1).unwrap().effects);
    assert_eq!(history.changes_for(Statistic::HealingDone).count(), 1);
    assert_eq!(history.unresolved(Reason::NoPrecedingCall), 1);
    let change = &history.changes()[0];
    assert_eq!(change.delta.difference(), None);
    assert!(matches!(
        change.targets[0].healing,
        Some(Prefix::Unresolved(Reason::NoPrecedingCall, Some(_)))
    ));
    assert_eq!(history.updates()[0].shapes.len(), 3);
    assert_eq!(history.coverage.healing_targets, 1);
}

#[test]
fn missing_prior_corrupt_member_and_wrong_declaration_stay_rejected() {
    let registry = declarations(false);
    let hole = parent(&array(2, &[(1, vec![(12, uint(0, 32))])]));
    assert_eq!(replay(&[hole], &registry), Err(Error::Baseline));
    let too_many = parent(&array(17, &[]));
    assert_eq!(replay(&[too_many], &registry), Err(Error::Window));
    let mut fields = Vec::new();
    let entry = cast(&mut fields, 0, false);
    fields.push(parent(&dense(&[entry])));
    assert_eq!(
        replay(&fields, &declarations(true)),
        Err(Error::Declaration)
    );
    let h = replay(&fields, &registry).unwrap();
    assert_eq!(h.frames()[0].values.player.value, None);
    fields[1].raw_bits = Some(vec![2].into());
    fields[1].value = FieldValue::I64(2);
    assert_eq!(replay(&fields, &registry), Err(Error::Window));
    fields.pop();
    assert_eq!(replay(&fields, &registry), Err(Error::Window));
}

#[test]
fn exact_statistic_mapping_and_misgrouped_round() {
    for &s in Statistic::ALL {
        let mut label = Label {
            table: s.table(),
            key: s.key().into(),
        };
        assert_eq!(Statistic::resolve(s.code(), &label), Some(s));
        label.table = "Other";
        assert_eq!(Statistic::resolve(s.code(), &label), None);
    }
    assert_eq!(Statistic::ShotsFired.key(), "AbilityStat_ShotsFired");
    assert_eq!(Statistic::from_code(11), None);
    let mut data = Replay::new(Build::V1311);
    let mut event = EventKind::RoundStarted(0).at(100);
    event.group = String::from("other");
    data.event(&event);
    assert!(matches!(
        abilities::read(&data.finish()),
        Err(ReadError::Consumer(Error::Round))
    ));
    assert!(Routes::VIEW.contains(vrf_decode::Route::MultiContents));
}

#[test]
fn portable_checkpoint_driver_accepts_an_unannotated_callback() {
    let branch = summary(Routes::NONE).metadata.header.replay_version.branch;
    let result = abilities::read_checkpoint(&branch, 2, |index, opts, _visit| {
        assert_eq!(index, 2);
        assert!(opts.routes().is_empty());
        Err(ReadError::Consumer(Error::Round))
    });
    assert!(matches!(result, Err(ReadError::Consumer(Error::Round))));
}
