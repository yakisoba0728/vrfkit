#![forbid(unsafe_code)]

use super::Bytes;
use vrf_testkit::actor::{Actor, Spawn, SpawnVector, Target, delete};
use vrf_testkit::frame::{External, Frame, Level};
use vrf_testkit::packet::{Bunch, packet};
use vrf_testkit::replay::*;
use vrf_testkit::replication::{array, calls, layout, uint};
use vrf_testkit::schema::{ExportField, Group, Guid, Name, Snapshot, export_command};
use vrf_testkit::{BitBuf, Build, pack, unpack};

struct Bits<'a>(&'a [bool]);

impl<'a> Bits<'a> {
    fn take(&mut self, n: usize) -> &'a [bool] {
        let (bits, rest) = self.0.split_at(n);
        self.0 = rest;
        bits
    }

    fn read(&mut self, n: usize) -> u64 {
        self.take(n)
            .iter()
            .enumerate()
            .fold(0, |word, (i, &b)| word | (u64::from(b) << i))
    }

    fn packed(&mut self) -> u32 {
        let mut byte = self.read(8) as u32;
        let mut out = byte >> 1;
        let mut shift = 7;
        while byte & 1 != 0 {
            byte = self.read(8) as u32;
            out |= (byte >> 1) << shift;
            shift += 7;
        }
        out
    }

    fn window(&mut self) -> &'a [bool] {
        let n = self.packed();
        self.take(n as usize)
    }

    fn done(&self) {
        assert!(self.0.is_empty(), "{} unexpected bits", self.0.len());
    }
}

fn packet_bits(bytes: &[u8]) -> BitBuf {
    let mut bits = unpack(bytes);
    while !bits.pop().expect("missing sentinel") {}
    bits
}

#[test]
fn one_sentinel_covers_reliable_open_unreliable_data_and_close() {
    let mut open = Bunch::new(128, vec![true, false, true]);
    open.open = true;
    open.name = Name::Text("Actor".into(), 3);
    let mut next = Bunch::new(128, vec![false; 9]);
    next.reliable = false;
    next.paused = true;
    next.valorant_bit = true;
    let bytes = packet(&[open, next, Bunch::close(128, 1)]);
    let bits = packet_bits(&bytes);
    let mut r = Bits(&bits);
    assert_eq!(r.read(5), 0b10011);
    assert_eq!(r.packed(), 128);
    assert_eq!(r.read(5), 0); // four flags and a text name
    assert_eq!(r.read(32), 6);
    assert_eq!(pack(r.take(48)), b"Actor\0");
    assert_eq!(r.read(32), 3);
    assert_eq!(r.read(14), 3);
    assert_eq!(r.read(3), 5);
    assert_eq!(r.read(3), 2);
    assert_eq!(r.packed(), 128);
    assert_eq!(r.read(4), 8);
    assert_eq!(r.read(14), 9);
    assert_eq!(r.read(9), 0);
    assert_eq!(r.read(3), 5);
    assert_eq!(r.read(4), 1);
    assert_eq!(r.read(2), 2);
    assert_eq!(r.packed(), 128);
    assert_eq!(r.read(5), 16);
    assert_eq!(r.packed(), 1);
    assert_eq!(r.read(14), 0);
    r.done();
    assert_eq!(packet(&[]), [1]);
}

#[test]
fn large_payloads_split_at_the_transport_limit_and_reassemble_bit_for_bit() {
    // A reliable one-byte channel and indexed name take 38 header bits.
    let exact = 16_384 - 38 - 1;
    for n in [
        0,
        exact - 1,
        exact,
        exact + 1,
        16384,
        2 * 16384 + 5,
        256 * 1024 * 8,
    ] {
        let bits: Vec<_> = (0..n).map(|i| (i % 13) < 5).collect();
        let mut f = Frame::new(1.);
        f.bunch(Bunch::new(2, bits.clone()));
        assert_eq!(f.packets.len() == 1, n <= exact);
        let mut assembled = Vec::new();
        for (i, (_, packet)) in f.packets.iter().enumerate() {
            assert!(packet.len() <= 2048);
            let data = packet_bits(packet);
            let mut r = Bits(&data);
            assert_eq!((r.read(3), r.packed()), (4, 2));
            let flags = r.read(4);
            let last = i + 1 == f.packets.len();
            if n > exact {
                assert_eq!(flags, 4);
                assert_eq!(r.read(1) > 0, i == 0);
                assert_eq!(r.read(1) > 0, last);
            } else {
                assert_eq!(flags, 0);
            }
            assert_eq!((r.read(1), r.packed()), (1, 1));
            let len = r.read(14) as usize;
            assert!(last || len % 8 == 0);
            assembled.extend_from_slice(r.take(len));
            r.done();
        }
        assert_eq!(assembled, bits);
    }
}

#[test]
fn nested_package_exports_place_outer_paths_before_inner_paths() {
    let package = Guid::new(3, 0, "Package").export(None);
    let class = Guid::new(5, 3, "Class").export_nested(Some(7), Some(&package));
    let mut r = Bytes(&class);
    assert_eq!((r.packed(), r.byte()), (5, 5));
    assert_eq!((r.packed(), r.byte(), r.packed()), (3, 1, 0));
    assert_eq!((r.text(), r.text(), r.word()), ("Package", "Class", 7));
    r.done();
}

#[test]
fn limits_larger_than_the_bunch_do_not_wrap_or_create_a_partial() {
    let mut bunch = Bunch::new(5, [true; 9]);
    bunch.open = true;
    bunch.close = Some(1);
    for max in [2, usize::MAX / 8, usize::MAX / 8 + 1, usize::MAX] {
        let parts = bunch.clone().fragments(max);
        assert_eq!(parts.len(), 1);
        assert_eq!(parts[0].packet(), bunch.packet());
    }
}

#[test]
fn unsplit_transport_keeps_the_exact_variable_length_header() {
    for reliable in [false, true] {
        for offset in 0..8 {
            let mut bunch = Bunch::new(16_384, vec![true; offset]).requiring(&[128]);
            bunch.reliable = reliable;
            bunch.open = true;
            bunch.close = Some(7);
            bunch.name = Name::text("Dynamic");
            let direct = bunch.packet();
            assert_eq!(bunch.packets(), [direct]);
        }
    }
}

#[test]
fn partial_fragment_boundaries_preserve_open_and_final_close() {
    let mut bunch = Bunch::new(130, (0..43).map(|i| i % 3 == 0).collect::<Vec<_>>());
    bunch.open = true;
    bunch.close = Some(7);
    let bunch = bunch.requiring(&[3, 128]);
    let original = bunch.payload.clone();
    let fragments = bunch.fragments(3);
    assert_eq!(fragments.len(), 4);
    let mut reconstructed = Vec::new();
    for (i, fragment) in fragments.iter().enumerate() {
        let initial = i == 0;
        let last = i == 3;
        assert_eq!(fragment.partial, Some((initial, last)));
        assert_eq!(fragment.must_map, initial);
        assert_eq!(fragment.open, initial);
        assert_eq!(fragment.close, last.then_some(7));
        assert_eq!(fragment.payload.len(), if last { 11 } else { 24 });
        let bits = packet_bits(&fragment.packet());
        let mut r = Bits(&bits);
        assert_eq!(r.read(1) != 0, initial || last);
        if initial || last {
            assert_eq!(r.read(1) != 0, initial);
            assert_eq!(r.read(1) != 0, last);
        }
        if last {
            assert_eq!(r.read(3), 7); // SerializeInt(7, 15) has no high bit
        }
        assert_eq!(r.read(2), 2);
        assert_eq!(r.packed(), 130);
        assert_eq!(r.read(4), if initial { 6 } else { 4 });
        assert_eq!(r.read(1) != 0, initial);
        assert_eq!(r.read(1) != 0, last);
        assert_eq!(r.read(1), 1);
        assert_eq!(r.packed(), 1);
        let len = r.read(14) as usize;
        reconstructed.extend_from_slice(r.take(len));
        r.done();
    }
    assert_eq!(reconstructed, original);
    let mut r = Bits(&reconstructed);
    assert_eq!((r.read(16), r.packed(), r.packed()), (2, 3, 128));
    assert_eq!(r.0.len(), 43);
}

#[test]
fn dynamic_spawn_carries_all_axes_and_the_player_index_before_blocks() {
    let actor = Actor::new(Build::V1311, 8, 20);
    let spawn = Spawn {
        archetype: 3,
        level: 5,
        location: Some(SpawnVector::Tenths([-4, 0, 3])),
        rotation: Some([None, Some(16384), Some(0)]),
        scale: Some(SpawnVector::Exact([1., 2., 3.])),
        velocity: Some(SpawnVector::Tenths([0, 0, 0])),
        player_index: Some(9),
    };
    let block = actor.properties(&[(7, vec![false])]);
    let opened = actor.open(Some(spawn), &block);
    assert!(opened.open);
    let mut r = Bits(&opened.payload);
    assert_eq!((r.packed(), r.packed(), r.packed()), (20, 3, 5));
    assert_eq!((r.read(2), r.read(7)), (3, 67));
    assert_eq!((r.read(3), r.read(3), r.read(3)), (4, 0, 3));
    assert_eq!(r.read(3), 5);
    assert_eq!(r.read(16), 16384);
    assert_eq!(r.read(17), 1);
    assert_eq!(r.read(2), 1);
    for n in [1f64, 2., 3.] {
        assert_eq!(r.read(64), n.to_bits());
    }
    assert_eq!((r.read(2), r.read(7), r.read(3)), (3, 65, 0));
    assert_eq!(r.read(8), 9);
    assert_eq!(r.0, block);
    assert_eq!(actor.destroy().close, Some(0));
}

#[test]
fn transformed_subobjects_and_deletions_preserve_their_neighbours() {
    let a = Actor::new(Build::V1210, 7, 3);
    let mut data = a.block(Target::Stable(41), false, &[true; 7]);
    data.extend(delete(40, Some(5)));
    data.extend(delete(42, None));
    let target = Target::Subobject {
        id: 301,
        class: 17,
        outer: Some(9),
    };
    data.extend(a.block(target, true, &[false; 7]));
    let mut r = Bits(&data);
    assert_eq!((r.read(2), r.packed(), r.read(1)), (0, 41, 1));
    assert_eq!(pack(r.window()), [0x1e]); // low 7 bits of 0x7f ^ (7 ^ 3) ^ 0xe5
    assert_eq!((r.read(2), r.packed(), r.read(2), r.read(8)), (0, 40, 2, 5));
    assert_eq!(
        (r.read(2), r.packed(), r.read(2), r.packed()),
        (0, 42, 0, 0)
    );
    assert_eq!((r.read(2), r.packed(), r.read(2)), (1, 301, 0));
    assert_eq!((r.packed(), r.read(1), r.packed()), (17, 0, 9));
    assert_eq!(pack(r.window()), [0x61]);
    r.done();
}

#[test]
fn ordered_edits_replay_repeated_indices_and_preserve_rpc_tails() {
    let edits = array(
        5,
        &[
            (4, vec![(2, uint(7, 3))]),
            (4, vec![]),
            (0, vec![(0, vec![false])]),
        ],
    );
    let mut body = layout(&[(9, edits.clone()), (9, vec![])]);
    body.extend(calls(5, &[(4, vec![]), (3, vec![true])]));
    let mut r = Bits(&body);
    assert_eq!((r.read(1), r.packed()), (0, 10));
    let mut arr = Bits(r.window());
    assert_eq!(arr.0, edits);
    assert_eq!(
        (
            arr.packed(),
            arr.packed(),
            arr.packed(),
            arr.packed(),
            arr.read(3)
        ),
        (5, 5, 3, 3, 7)
    );
    assert_eq!((arr.packed(), arr.packed(), arr.packed()), (0, 5, 0));
    assert_eq!(
        (arr.packed(), arr.packed(), arr.packed(), arr.read(1)),
        (1, 1, 1, 0)
    );
    assert_eq!((arr.packed(), arr.packed()), (0, 0));
    arr.done();
    assert_eq!((r.packed(), r.packed(), r.packed()), (10, 0, 0));
    assert_eq!(
        (r.read(3), r.packed(), r.read(2), r.packed(), r.read(1)),
        (4, 0, 3, 1, 1)
    );
    r.done();
}

#[test]
fn frame_export_and_checkpoint_guid_formats_are_independent() {
    let mut first = Guid::new(7, 3, "Actor");
    first.flags = 17;
    let repeated = Guid::indexed(9, 7, 0);
    let mut group = Group::new(130, "Class", 3).field(2, "Visible", 0x1234);
    group.fields.insert(
        0,
        ExportField {
            handle: 0,
            checksum: 123,
            name: Name::Index(25),
        },
    );
    let saved = Snapshot {
        guids: vec![first.clone(), repeated],
        groups: vec![group.clone()],
    };
    let frames = frame(2., &[], 0, &[]);
    let bytes = saved.encode(&frames);
    let mut r = Bytes(&bytes);
    let offset = r.word() as usize + 8;
    assert_eq!(&bytes[offset..], frames);
    assert_eq!(r.take(12), [0; 12]);
    assert_eq!(r.word(), 2);
    assert_eq!(
        (r.packed(), r.packed(), r.byte(), r.text(), r.byte()),
        (7, 3, 1, "Actor", 17)
    );
    assert_eq!(
        (r.packed(), r.packed(), r.byte(), r.packed(), r.byte()),
        (9, 7, 0, 0, 0)
    );
    assert_eq!(
        (r.word(), r.text(), r.packed(), r.packed()),
        (1, "Class", 130, 3)
    );
    assert_eq!(
        (r.byte(), r.packed(), r.word(), r.byte(), r.packed()),
        (1, 0, 123, 1, 25)
    );
    assert_eq!(r.byte(), 0);
    assert_eq!(
        (r.byte(), r.packed(), r.word(), r.byte(), r.text(), r.word()),
        (1, 2, 0x1234, 0, "Visible", 0)
    );
    assert_eq!(r.0, frames);

    let cmds = group.commands();
    assert_eq!(cmds.len(), 3);
    assert_eq!(cmds[0], declare_export_group(130, "Class", 3));
    assert_eq!(
        cmds[2],
        export_field_with_checksum(130, 2, "Visible", 0x1234)
    );
    let combined = export_command(130, Some(("Class", 3)), group.fields.get(&0));
    let mut r = Bytes(&combined);
    assert_eq!(
        (r.packed(), r.packed(), r.text(), r.packed()),
        (130, 1, "Class", 3)
    );
    assert_eq!(
        (r.byte(), r.packed(), r.word(), r.byte(), r.packed()),
        (1, 0, 123, 1, 25)
    );
    r.done();

    let exported = first.export(Some(31));
    let mut r = Bytes(&exported);
    assert_eq!(
        (
            r.packed(),
            r.byte(),
            r.packed(),
            r.byte(),
            r.text(),
            r.word()
        ),
        (7, 5, 3, 0, "Actor", 31)
    );
    r.done();
    let package = Bunch::exports(4, std::slice::from_ref(&first));
    assert!(package.package_map);
    let mut bits = Bits(&package.payload);
    assert_eq!((bits.read(1), bits.read(32)), (0, 1));
    assert_eq!(pack(bits.0), first.export(None));
}

#[test]
fn compact_and_verbose_frames_share_only_the_required_sections() {
    for flags in [0, 2, 8, 10] {
        let mut f = Frame::new(0.5);
        f.flags = flags;
        f.level = 7;
        f.levels.push(Level::new("Level"));
        f.external_offset = 42;
        f.external.push(External {
            guid: 128,
            bit_len: 9,
            bytes: vec![0xa5, 0x81],
        });
        f.game_data = vec![9, 8];
        f.packets.push((17, vec![1]));
        let encoded = f.encode();
        let mut r = Bytes(&encoded);
        assert_eq!((r.word(), r.word()), (7, 0.5f32.to_bits()));
        assert_eq!(
            (r.packed(), r.packed(), r.packed(), r.text()),
            (0, 0, 1, "Level")
        );
        if flags & 2 != 0 {
            assert_eq!(r.take(8), 42u64.to_le_bytes());
        } else {
            assert_eq!(r.text(), "Level");
            assert_eq!(r.take(40), [0; 40]);
        }
        assert_eq!(
            (r.packed(), r.packed(), r.take(2), r.packed()),
            (9, 128, &[0xa5, 0x81][..], 0)
        );
        if flags & 8 != 0 {
            assert_eq!(r.take(8), 2u64.to_le_bytes());
            assert_eq!(r.take(2), [9, 8]);
        }
        if flags & 2 != 0 {
            assert_eq!(r.packed(), 17);
        }
        assert_eq!(r.blob(), [1]);
        if flags & 2 != 0 {
            assert_eq!(r.packed(), 0);
        }
        assert!(r.blob().is_empty());
        r.done();
    }
}
