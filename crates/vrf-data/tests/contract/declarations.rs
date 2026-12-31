use super::streams;
use std::collections::BTreeSet;
use vrf_data::reflection::*;
use vrf_data::{DeclarationKey as Key, DeclarationKind as KindOf, Route, TABLES};

#[test]
fn concurrent_indexes_share_stable_rows() {
    use std::{ptr, sync::Barrier, thread};

    let first = &ARRAYS[0];
    let crc = first.compatible_checksum;
    let start = Barrier::new(4);
    thread::scope(|scope| {
        let readers = std::array::from_fn::<_, 4, _>(|i| {
            let start = &start;
            scope.spawn(move || {
                start.wait();
                let arrays = Bindings::Arrays;
                if i % 2 == 0 {
                    arrays.by_checksum(crc).next().unwrap()
                } else {
                    arrays.by_receiver(crc, first.receiver).next().unwrap()
                }
            })
        });
        let rows = readers.map(|thread| thread.join().unwrap());
        assert_eq!(rows[0], first);
        assert!(rows.into_iter().all(|row| ptr::eq(row, rows[0])));
    });
}

fn evidence(b: &Binding) -> LiveBinding<'static> {
    let crc = b.compatible_checksum;
    let (receiver, parameter) = match b.argument {
        Some(a) => {
            let (func, name) = b.name.split_once('.').unwrap();
            let outer = Key::new(
                b.receiver,
                func,
                b.handle,
                a.function_checksum,
                KindOf::Function,
            )
            .unwrap();
            let inner = Key::new(a.group, name, a.handle, crc, KindOf::Parameter).unwrap();
            (outer, Some((inner, a.slots)))
        }
        None => (
            Key::new(b.receiver, b.name, b.handle, crc, KindOf::Property).unwrap(),
            None,
        ),
    };
    LiveBinding {
        receiver,
        parameter,
        slots: b.slots,
        row_name: b.name,
        actor: 1,
        object: b.component.then_some(2),
    }
}

#[test]
fn lookup_uses_the_physical_field_and_preserves_ties() {
    let mut count = 0;
    let mut fingerprints = 0;
    for (source, rows) in [
        (Bindings::Analytics, ANALYTICS),
        (Bindings::Properties, PROPERTIES),
        (Bindings::Arrays, ARRAYS),
    ] {
        let mut checksums = BTreeSet::new();
        let mut receivers = BTreeSet::new();
        for b in rows {
            count += 1;
            let crc = b.compatible_checksum;
            if checksums.insert(crc) {
                assert!(
                    source
                        .by_checksum(crc)
                        .eq(rows.iter().filter(|r| r.compatible_checksum == crc))
                );
            }
            if receivers.insert((crc, b.receiver)) {
                assert!(
                    source.by_receiver(crc, b.receiver).eq(rows
                        .iter()
                        .filter(|r| r.compatible_checksum == crc && r.receiver == b.receiver))
                );
            }
            let live = evidence(b);
            let key = live.field();
            assert_eq!(b.field_name(), key.name());
            assert_eq!(b.field_group(), key.group());
            assert_eq!(b.field_handle(), key.handle());
            assert_eq!(b.kind().is_none(), source == Bindings::Arrays);
            if b.name.ends_with('*') {
                fingerprints += 1;
                assert!(spelling_crc(crc).is_some());
                assert!(!b.matches(key));
                continue;
            }
            assert!(b.matches_live(live));
            for bad in [
                LiveBinding { actor: 0, ..live },
                LiveBinding {
                    object: Some(0),
                    ..live
                },
                LiveBinding {
                    object: Some(1),
                    ..live
                },
                LiveBinding {
                    object: (!b.component).then_some(2),
                    ..live
                },
                LiveBinding {
                    slots: b.slots + 1,
                    ..live
                },
                LiveBinding {
                    row_name: "Wrong",
                    ..live
                },
            ] {
                assert!(!b.matches_live(bad));
            }
            if let Some((field, n)) = live.parameter {
                assert!(!b.matches(live.receiver));
                assert!(!b.matches_live(LiveBinding {
                    parameter: Some((field, n + 1)),
                    ..live
                }));
                assert!(!b.matches_live(LiveBinding {
                    parameter: None,
                    ..live
                }));
            }
            for c in streams() {
                let covered = c.admits(b.coverage);
                assert_eq!(c.lookup(source, key).any(|r| r == b), covered);
                assert_eq!(c.resolve(source, live) == Some(b), covered);
            }
        }
        assert_eq!(source.by_checksum(0).len(), 0);
    }
    assert_eq!((count, fingerprints), (2942, 8));
}

#[test]
fn member_edges_require_exact_names_and_fingerprints() {
    let mut generated = 0;
    for m in MEMBERS {
        let crc = m.compatible_checksum;
        if let Some(fp) = m.spelling_crc {
            generated += 1;
            let actual = m.name.replace('*', &"a".repeat(32));
            assert!(!spelling(&actual, m.name, Some(fp)));
            assert!(!spelling(m.name, m.name, Some(fp)));
        }
        for c in streams() {
            let found = c.member(m.root, m.parent, m.relative_handle, crc, m.name);
            assert_eq!(
                found,
                (c.admits(m.coverage) && m.spelling_crc.is_none()).then_some(m)
            );
            assert!(
                c.member(m.root, m.parent, m.relative_handle, crc, "")
                    .is_none()
            );
        }
    }
    assert!(generated > 0);
    for s in SPELLINGS {
        assert_eq!(spelling_crc(s.compatible_checksum), Some(s.spelling_crc));
    }
    assert!(spelling_crc(0).is_none());
    assert!(!parameter_name("key", "key*", 0));
    let field = "Generated_aabbccdd1234567890ABCDEF12345678";
    let fp = vrf_data::property_checksum(field, "TArray", 0);
    assert!(spelling(field, "Generated_*", fp));
    assert!(!spelling(field, "generated_*", fp));
    assert!(!spelling(field, "Generated_*", fp.map(|v| v ^ 1)));
    assert!(!spelling(&field[0..field.len() - 1], "Generated_*", fp));
}

#[test]
fn function_shapes_and_arguments_retain_slots_and_scope() {
    for m in METHODS {
        let key = Key::new(
            m.receiver,
            m.name,
            m.handle,
            m.compatible_checksum,
            KindOf::Function,
        )
        .unwrap();
        let wrong = Key::new(
            m.receiver,
            m.name,
            m.handle,
            m.compatible_checksum,
            KindOf::Property,
        )
        .unwrap();
        assert_eq!(m.handles().count(), m.transmitted.count_ones() as usize);
        assert_eq!(m.body == Body::Parameters, m.parameters.is_some());
        for c in streams() {
            let covered = c.admits(m.coverage);
            assert_eq!(c.functions(key).any(|v| v == m), covered);
            assert_eq!(c.methods(m.receiver, m.handle).any(|v| v == m), covered);
            assert_eq!(c.functions(wrong).count(), 0);
            for h in m.handles() {
                let p = c.parameter(m, h);
                assert_eq!(p.is_some(), covered);
                if let Some(p) = p {
                    assert_eq!(p.handle, h);
                    assert_eq!(p.group, m.parameters.unwrap().path);
                }
            }
            assert!(c.parameter(m, 64).is_none());
        }
    }
    for p in ARGUMENTS {
        let group = ParameterGroup {
            path: p.group,
            slots: p.slots,
        };
        for c in streams() {
            assert_eq!(c.argument(group, p.handle) == Some(p), c.admits(p.coverage));
        }
    }
    assert!(METHODS.iter().any(|m| m.name.starts_with(' ')));
}

#[test]
fn instance_indexes_separate_parents_and_placements() {
    let mut placed = 0;
    for m in INSTANCE_METHODS {
        let name = m.instance.name;
        if m.instance.source == InstanceSource::Placed {
            placed += 1;
            assert!(
                m.instance
                    .matches_name(&format!("{name}_UAID_0123456789ABCDEF01_0123456789"))
            );
            assert!(!m.instance.matches_name(name));
            for suffix in [
                "0123456789abcdef01_0123456789",
                "0123456789ABCDEF01_012345678",
                "0123456789ABCDEF01_012345678Z",
            ] {
                assert!(!m.instance.matches_name(&format!("{name}_UAID_{suffix}")));
            }
        } else {
            assert!(m.instance.matches_name(name));
        }
        for c in streams() {
            let covered = c.admits(m.coverage);
            assert_eq!(c.instance_methods(name).any(|r| r == m), covered);
            assert_eq!(c.instance_calls(name, m.handle).any(|r| r == m), covered);
            for h in m.handles() {
                if covered {
                    assert!(
                        c.instance_parameter(m.parameters.unwrap(), None, h)
                            .is_some()
                    );
                }
            }
        }
    }
    assert!(placed > 0);
    for p in INSTANCE_PARAMETERS {
        let group = ParameterGroup {
            path: p.group,
            slots: p.slots,
        };
        for c in streams() {
            assert_eq!(
                c.instance_parameter(group, p.parent, p.handle) == Some(p),
                c.admits(p.coverage)
            );
        }
    }
    for v in INSTANCE_VALUES {
        assert_eq!(instance_value(v.compatible_checksum), Some(v));
        assert!(!v.widths.is_empty());
    }
    for row in INSTANCE_PROPERTIES {
        for &(h, crc) in row.fields {
            assert_eq!(row.value(h).unwrap().compatible_checksum, crc);
        }
        assert!(row.value(row.slots).is_none());
        for c in streams() {
            assert_eq!(
                c.instance_properties(row.instance.name).any(|r| r == row),
                c.admits(row.coverage)
            );
        }
    }
}

#[test]
fn ground_labels_rewards_and_resizes_are_independent() {
    for c in streams() {
        for g in GROUND {
            assert_eq!(
                c.ground(g.slots, g.handle),
                c.admits(g.coverage).then_some(g)
            );
        }
        for s in GROUND_SOURCES {
            assert_eq!(
                c.ground_source(s.receiver, s.handle) == Some(s),
                c.admits(s.coverage)
            );
        }
        for r in REWARD_SHAPES {
            assert_eq!(
                c.reward_shape(r.name, r.key),
                c.admits(r.coverage).then_some(r)
            );
        }
        for l in LABELS {
            assert_eq!(
                c.label(l.compatible_checksum, l.raw),
                c.admits(l.coverage).then_some(l.observed_behavior)
            );
        }
        for r in RESIZES {
            assert_eq!(
                c.resize(r.compatible_checksum) == Resize::AllowDoubleZero,
                c.admits(r.coverage)
            );
        }
        assert_eq!(c.resize(0), Resize::RequireEdits);
    }
}

#[test]
fn dormant_declarations_never_enter_any_runtime_catalog() {
    let text = include_str!("../../data/reflection/tests/dormant.tsv");
    let mut tested = 0;
    assert!(!TABLES.iter().any(|t| t.path.contains("dormant")));
    for row in text.lines().filter(|s| !s.starts_with('#')) {
        let cols: Vec<_> = row.split('\t').collect();
        let (path, name, crc) = (cols[0], cols[1], cols[2].parse::<u32>().unwrap());
        let dormant = (path, name, crc);
        assert!(
            METHODS
                .iter()
                .all(|m| (m.receiver, m.name, m.compatible_checksum) != dormant)
        );
        assert!(
            INSTANCE_METHODS
                .iter()
                .all(|m| (m.receiver, m.name, m.compatible_checksum) != dormant)
        );
        for b in ANALYTICS.iter().chain(ARRAYS).chain(PROPERTIES) {
            if let Some(a) = b.argument {
                assert_ne!(
                    (
                        b.receiver,
                        b.name.split_once('.').unwrap().0,
                        a.function_checksum
                    ),
                    dormant
                );
            }
        }
        for c in streams() {
            for &route in Route::ALL {
                let admission = c.route(route);
                for key in admission.required.iter().chain(admission.watch) {
                    assert!(!key.group.matches(path) || (key.name, key.crc) != (name, crc));
                }
            }
        }
        tested += 1;
    }
    assert_eq!(tested, 8);
}
