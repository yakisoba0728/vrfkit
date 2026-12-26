use super::*;

#[test]
fn reject_damaged_child_projection_or_parent_without_returning_a_prefix() {
    for variant in 0..19 {
        let mut f = Fixture::new();
        let end = f.add(array(1, [(0, cast(2.))])) as usize;
        let child = |h| {
            f.fields
                .iter()
                .position(|r| r.handle == h && r.group_path.as_ref() == window::GROUP)
                .unwrap()
        };
        let scalar = child(16);
        let label = child(15);
        let vector = child(10);
        let statistic = child(14);
        let owner = child(3);
        let rows = &mut f.fields;
        match variant {
            0 => rows[scalar].value = FieldValue::F64(-2.),
            1 => rows[scalar].raw_bits.as_mut().unwrap()[1] ^= 1,
            2 => rows[scalar].bit_count -= 1,
            3 => rows[scalar].field_name = None,
            4 => rows[scalar].compatible_checksum = Some(1381242086),
            5 => rows[statistic].raw_bits.as_mut().unwrap()[0] |= 0x80,
            6 => rows[vector].value = FieldValue::Str("0".into()),
            7 => rows[label].value = FieldValue::Str("Other".into()),
            8 => rows[owner].value = FieldValue::None,
            9 => rows[owner].time_ms -= 1,
            10 => rows[end].raw_bits.as_mut().unwrap().push(0),
            11 => rows[end].value = FieldValue::I64(1),
            12 => rows[end].channel_index += 1,
            13 => rows[end].compatible_checksum = None,
            14 => {
                rows.remove(end);
            }
            15 => {
                rows.remove(scalar);
            }
            16 => rows[statistic].group_path = "Different".into(),
            17 => rows[end].object_net_guid = Some(2),
            _ => rows.swap(scalar, statistic),
        }
        assert!(f.collect().is_err(), "variant {variant}");
    }
}

#[test]
fn blank_array_deltas_keep_only_the_measured_extra_terminator() {
    let mut delta = array(1, []);
    delta.int_packed(0);
    let mut f = Fixture::new();
    f.add(array(1, [(0, cast(2.))]));
    f.add(one(9, delta.clone()));
    f.add(one(13, one(18, delta.clone())));
    let h = f.collect().unwrap();
    assert_eq!(h.coverage.extra_zero_arrays, 2);
    assert!(h.updates[1].shapes[1].extra_zero);
    assert!(h.updates[2].shapes[2].extra_zero);
    assert_eq!(h.frames[2].values, h.frames[0].values);

    let mut populated = one(10, point());
    populated.int_packed(0);
    let mut too_long = delta.clone();
    too_long.int_packed(0);
    let mut bad = delta.clone();
    *bad.last_mut().unwrap() = true;
    for bits in [
        delta.clone(),
        one(13, delta),
        one(9, populated),
        one(9, bad),
        one(9, too_long),
    ] {
        let mut f = Fixture::new();
        f.add(array(1, [(0, cast(1.))]));
        f.add(bits);
        assert!(f.collect().is_err());
    }
}

#[test]
fn reject_empty_elements_missing_positions_or_noncanonical_order_and_sizes() {
    let mut long = unpack(&[3, 0]);
    long.extend_from_slice(&array(1, [(0, initial())])[8..]);
    let mut shuffled = initial();
    shuffled.swap(0, 2);
    let mut dup = initial();
    dup.push((12, amount(0.)));
    let mut nan = initial();
    nan[4].1 = amount(f32::NAN);
    for bits in [
        long,
        array(17, []),
        array(1, [(0, Vec::new())]),
        array(1, [(1, initial())]),
        array(2, [(1, initial())]),
        array(2, [(0, initial())]),
        array(1, [(0, shuffled)]),
        array(1, [(0, dup)]),
        array(1, [(0, nan)]),
        array(1, [(0, initial()), (0, initial())]),
        one(20, amount(0.)),
    ] {
        let mut f = Fixture::new();
        f.add(bits);
        assert!(f.collect().is_err());
    }
}

#[test]
fn branch_and_every_present_declaration_have_to_match() {
    for (branch, checksum, success) in [
        ("11.06", 2902927578, true),
        ("12.02", 1046360960, false),
        ("12.03", 1046360960, true),
        ("12.03", 2902927578, false),
        ("13.11", 2902927578, false),
        ("13.12", 1046360960, false),
    ] {
        let mut f = Fixture::new();
        f.fields.truncate(1); // The test does not need a version-specific spawn slot.
        f.summary.metadata.header.replay_version.branch = format!("++Ares-Core+release-{branch}");
        let name = window::signature(14, false).unwrap().0;
        assert!(
            f.cache
                .set_field_on_group(
                    1,
                    NetFieldExport {
                        handle: 14,
                        name: name.into(),
                        compatible_checksum: checksum
                    }
                )
                .unwrap()
        );
        f.add(array(1, [(0, initial())]));
        assert_eq!(f.collect().is_ok(), success, "{branch} {checksum}");
    }

    for payload in [
        text("Unmeasured", "key"),
        text(window::REPORT, ""),
        text(window::REPORT, "A\0B"),
    ] {
        let mut f = Fixture::new();
        let mut v = initial();
        let mut e = effect(0.);
        e[1].1 = payload;
        v.push((13, array(1, [(0, e)])));
        f.add(array(1, [(0, v)]));
        assert!(f.collect().is_err());
    }
}

#[test]
fn require_a_complete_read_with_ordered_rounds_and_all_selected_routes() {
    let f = Fixture::new();
    let mut builder = Builder::default();
    let metadata = ReplayEvent::Metadata(&f.summary.metadata);
    builder.observe(&metadata).unwrap();
    let records = ReplayRecords {
        wire_routes: Routes::only(health::Builder::WIRE_ROUTES),
        wire_values: Some(&[]),
        ..batch(&[], &[])
    };
    assert_eq!(
        builder.observe(&ReplayEvent::Records(records)),
        Err(Error::Incomplete)
    );
    assert_eq!(builder.observe(&metadata), Err(Error::Incomplete));
    assert_eq!(builder.finish(&f.summary), Err(Error::Incomplete));
    let h = Fixture::new().collect().unwrap();
    assert_eq!(h.coverage, Coverage::default());
    assert!(h.updates.is_empty());
    for rounds in [
        vec![],
        vec![round(100, 1)],
        vec![round(100, 0), round(100, 1)],
        vec![round(100, 0), round(400, 2)],
    ] {
        let mut f = Fixture::new();
        f.events = rounds;
        assert_eq!(f.collect(), Err(Error::Round));
    }
    let mut f = Fixture::new();
    f.summary
        .wire_counts
        .as_mut()
        .unwrap()
        .get_mut(Route::MultiContents)
        .observed += 1;
    assert_eq!(f.collect(), Err(Error::Incomplete));
}

#[test]
fn invalid_account_or_subsequent_misplaced_form_claim_never_leaves_an_earlier_link() {
    let mut f = Fixture::new();
    let mut bad = account(12, "b");
    bad.field_name = None;
    f.fields.push(bad);
    f.add(array(1, [(0, initial())]));
    assert_eq!(f.collect(), Err(Error::Actor));
    const PAWN: &str = "/Game/Characters/Smonk/Smonk_PostDeath_PC.Smonk_PostDeath_PC_C";
    for kind in [OWNER, INSTIGATOR] {
        let mut f = Fixture::new();
        f.actors.push(actor(32, PAWN));
        group(&mut f.cache, 8, PAWN, &[OWNER, INSTIGATOR]);
        f.fields.push(field(32, PAWN, kind, 6));
        let mut wrong = field(32, PAWN, kind, 0);
        wrong.handle = 12;
        f.fields.push(wrong);
        assert!(matches!(f.collect(), Err(Error::Actor)));
    }
}

#[test]
fn an_empty_nonzero_delta_needs_the_measured_branch_capacity_and_terminator() {
    let mut cleared = array(0, []);
    cleared.int_packed(0);
    for bits in [
        array(1, []),
        one(9, array(1, [])),
        one(13, array(1, [])),
        one(13, one(18, array(1, []))),
        one(9, cleared.clone()),
        one(13, one(18, cleared)),
    ] {
        let mut f = Fixture::new();
        f.add(array(1, [(0, cast(1.))]));
        f.add(bits);
        assert_eq!(f.collect(), Err(Error::Window));
    }
}

#[test]
fn terminal_layout_must_cover_unused_members_too() {
    for (branch, last, success) in [
        ("13.01", 12, true),
        ("13.01", 17, true),
        ("13.01", 19, false),
        ("13.02", 12, false),
        ("13.11", 17, false),
        ("13.11", 20, true),
    ] {
        let mut f = Fixture::schema(|g| g.fields[last + 1..].fill(None));
        f.fields.truncate(1);
        f.summary.metadata.header.replay_version.branch = format!("++Ares-Core+release-{branch}");
        f.add(array(1, [(0, initial())]));
        assert_eq!(f.collect().is_ok(), success, "{branch} {last}");
    }
    for gap in [9, 10, 13, 14, 17, 19] {
        let mut f = Fixture::schema(|g| g.fields[gap] = None);
        f.add(array(1, [(0, initial())]));
        assert_eq!(f.collect(), Err(Error::Declaration));
    }
}
