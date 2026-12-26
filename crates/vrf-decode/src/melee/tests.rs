use super::*;
use vrf_testkit::replay::{melee_hit, melee_rpc};
use vrf_testkit::{BitWrite, BitWriter, pack};

fn read(bits: &[bool]) -> Result<HitResult, Error> {
    decode(&pack(bits), bits.len() as u32)
}

fn call(bits: &BitWriter) -> Result<MeleeImpact, Error> {
    let (raw, len) = bits.finish();
    decode_rpc(BitReader::with_bit_len(&raw, len.into()).unwrap())
}

#[test]
fn eight_shapes_preserve_presence_signed_coordinates_and_names() {
    for flags in [0x79, 0x71, 0x69, 0x61, 0x3b, 0x2b, 0x7f, 0x6f] {
        let start = flags & 2 != 0;
        let x = if start { 300 } else { 360 };
        for bone in [None, Some("R_Elbow")] {
            let bits = melee_hit(flags, bone);
            let hit = read(&bits).unwrap();
            assert_eq!(
                hit,
                HitResult {
                    flags,
                    trace_fraction: if start { 0.0 } else { 0.5 },
                    location: [x, -7, 9],
                    normal: [-32767, 0, 0],
                    impact_point: (flags & 4 == 0).then_some([x + 30, -7, 9]),
                    impact_normal: (flags & 8 == 0).then_some([0, 32767, 0]),
                    trace_start: [300, -7, 9],
                    trace_end: [420, -7, 9],
                    penetration_depth: (flags & 64 == 0).then_some(2.25),
                    item: (flags & 16 == 0).then_some(3),
                    physical_material_net_guid: 301,
                    actor_net_guid: 500,
                    component_net_guid: 502,
                    bone_name: bone.map(str::to_string),
                    element_index: 2,
                }
            );
            for backstab in [None, Some(true)] {
                let impact = call(&melee_rpc(&bits, backstab)).unwrap();
                assert_eq!(impact.hit, hit);
                assert_eq!(impact.was_backstab, backstab);
            }
        }
    }
}

#[test]
fn every_cut_and_appended_bit_is_refused_at_every_alignment() {
    for (flags, bone, backstab) in [(0x61, Some("Head"), Some(true)), (0x7f, None, None)] {
        let hit = melee_hit(flags, bone);
        let rpc = melee_rpc(&hit, backstab);
        for offset in 0..8 {
            let (bytes, _) = BitWriter::new()
                .bits(127, offset)
                .extend_bits(&rpc)
                .u8(0)
                .finish();
            let mut envelope = BitReader::new(&bytes);
            envelope.skip_bits(offset.into()).unwrap();
            for size in 0..=rpc.len() + 8 {
                let r = envelope.clone().sub_reader(size as u64).unwrap();
                assert_eq!(decode_rpc(r).is_ok(), size == rpc.len(), "{offset} {size}");
            }
        }
        for end in 0..hit.len() {
            assert!(read(&hit[..end]).is_err(), "{end}");
        }
        let (mut raw, n) = hit.finish();
        raw.push(0);
        assert_eq!(decode(&raw, n), Err(Error::Framing));
        raw.pop();
        for pad in 0..(8 - n % 8) % 8 {
            let mut padded = raw.clone();
            *padded.last_mut().unwrap() |= 0x80 >> pad;
            assert_eq!(decode(&padded, n), Err(Error::Framing));
        }
    }
}

#[test]
fn call_requires_exact_headers_backstab_and_terminator() {
    let hit = melee_hit(0x69, None);
    assert!(call(&melee_rpc(&hit, Some(false))).is_err());
    let mut rpc = melee_rpc(&hit, Some(true));
    for bit in (0..25).chain(25 + hit.len()..rpc.len()) {
        rpc[bit] ^= true;
        assert!(call(&rpc).is_err(), "{bit}");
        rpc[bit] ^= true;
    }
    for end in [9, 25, 33 + hit.len(), 41 + hit.len(), rpc.len()] {
        let mut extended = rpc.clone();
        extended[end - 8] = true;
        extended.splice(end..end, [false; 8]);
        assert_eq!(call(&extended), Err(Error::Framing));
    }
    for extra in [false, true] {
        let mut longer = hit.clone();
        longer.push(extra);
        assert!(call(&melee_rpc(&longer, None)).is_err());
    }
}

#[test]
fn result_rejects_unmeasured_flags_geometry_and_suffixes() {
    let hit = melee_hit(0x2b, None);
    let zero = |p: &mut [bool], start: usize, n: usize| p[start..start + n].fill(false);
    // 40-bit prefix, 37-bit points, 48-bit normal, then depth and item.
    let depth = 40 + 4 * 37 + 48;
    let refs = depth + 64;
    for bit in [
        0,
        1,
        2,
        3,
        4,
        5,
        6,
        7,
        46,
        55,
        depth + 31,
        depth + 63,
        refs + 1,
        refs + 17,
        refs + 33,
        refs + 40,
        refs + 73,
        refs + 89,
    ] {
        let mut broken = hit.clone();
        broken[bit] ^= true;
        assert!(read(&broken).is_err(), "{bit}");
    }
    for (start, n) in [(47, 10), (77, 48), (depth, 32)] {
        let mut broken = hit.clone();
        zero(&mut broken, start, n);
        assert!(read(&broken).is_err());
    }
    for value in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -1.0, 1.0, 0.5] {
        let mut broken = hit.clone();
        broken[8..40].copy_from_slice(BitWriter::new().f32(value));
        assert!(read(&broken).is_err());
    }
    for name in ["", "R\0Arm", "R-Arm", "abcdefghijklmnopq"] {
        assert!(read(&melee_hit(0x69, Some(name))).is_err());
    }
    let mut named = melee_hit(0x69, Some("Arm"));
    for bit in [named.len() - 9, named.len() - 41] {
        named[bit] ^= true;
        assert!(read(&named).is_err());
        named[bit] ^= true;
    }
}

#[test]
fn a_null_component_does_not_erase_the_hit_actor() {
    let mut hit = melee_hit(0x79, None);
    let comp = hit.len() - 8 - 9 - 16;
    hit.splice(comp..comp + 16, [false; 8]);
    let v = read(&hit).unwrap();
    assert_eq!((v.actor_net_guid, v.component_net_guid), (500, 0));
    let actor = comp - 32 - 8 - 16;
    hit.splice(actor..actor + 16, [false; 8]);
    let v = read(&hit).unwrap();
    assert_eq!((v.actor_net_guid, v.component_net_guid), (0, 0));
    // Extending a zero actor by a redundant group is still malformed.
    hit[actor] = true;
    hit.splice(actor + 8..actor + 8, [false; 8]);
    assert_eq!(read(&hit), Err(Error::Framing));
}

#[test]
fn component_reference_cannot_be_the_hit_actor_itself() {
    let mut hit = melee_hit(0x79, None);
    let comp = hit.len() - 8 - 9 - 16;
    hit[comp..comp + 16].copy_from_slice(BitWriter::new().int_packed(500));
    assert_eq!(read(&hit), Err(Error::Value));
}

#[test]
fn fixed_normals_require_a_quantized_unit_vector() {
    let read = |x: u16, y: u16, z: u16| {
        let (raw, _) = BitWriter::new().u16(x).u16(y).u16(z).finish();
        normal(&mut BitReader::new(&raw))
    };
    assert_eq!(read(1, 32768, 32768), Ok([-32767, 0, 0]));
    assert_eq!(read(65535, 32768, 32768), Ok([32767, 0, 0]));
    assert_eq!(read(65534, 32768, 32768), Err(Error::Value));
    assert_eq!(read(0, 32768, 32768), Err(Error::Value));
    assert_eq!(read(0, 0, 0), Err(Error::Value));
}

#[test]
fn point_width_is_minimal_for_positive_and_negative_extremes() {
    for width in 9..=17 {
        let half = 1_i32 << (width - 2);
        for x in [-2 * half, -half - 1, -half, 0, half - 1, half, 2 * half - 1] {
            let (raw, _) = BitWriter::new()
                .serialized_int(64 + width, 128)
                .bits(x as u64, width)
                .bits(0, 2 * width)
                .finish();
            let p = point(&mut BitReader::new(&raw));
            if (-half..half).contains(&x) {
                assert_eq!(p, Err(Error::Framing));
            } else {
                assert_eq!(p, Ok([x, 0, 0]));
            }
        }
    }
}
