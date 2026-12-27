use super::*;
use vrf_testkit::replay::melee_hit;
use vrf_testkit::{BitWrite, BitWriter, pack};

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

fn read(kind: Kind, bits: &[bool]) -> Result<HitResult, Error> {
    kind.decode(&pack(bits), bits.len() as u32)
}

fn window(flags: u8, x: u64, material: u32, face: Option<i32>) -> BitWriter {
    let mut hit = melee_hit(flags, None);
    hit[8..40].copy_from_slice(BitWriter::new().f32(0.25));
    hit[47..57].copy_from_slice(BitWriter::new().bits(x, 10));
    let material_offset = hit.len() - (16 + 16 + 8 + 32 + 16 + 9 + 8);
    hit[material_offset + 17] = true;
    hit[material_offset + 73] = true;
    hit.splice(
        material_offset..material_offset + 16,
        BitWriter::new().int_packed(material).iter().copied(),
    );
    if let Some(face) = face {
        let code = hit.split_off(hit.len() - 8);
        hit.i32(face).extend_bits(&code);
    }
    hit
}

#[test]
fn exit_traces_measure_from_the_other_endpoint() {
    for item in [0x10, 0] {
        let entry = window(0x69 | item, 330, 0, None);
        let exit = window(0x68 | item, 390, 0, None);
        for (kind, bits, x) in [(Kind::Entrance, &entry, 330), (Kind::Exit, &exit, 390)] {
            let hit = read(kind, bits).unwrap();
            assert_eq!(hit.item, (item == 0).then_some(3));
            assert_eq!(hit.location, [x, -7, 9]);
            assert_eq!(hit.impact_point(), [390, -7, 9]);
            assert_eq!(hit.trace_fraction, 0.25);
            assert!(read(Kind::Melee, bits).is_err());
            for end in 0..bits.len() {
                assert!(read(kind, &bits[..end]).is_err());
            }
        }
        assert!(read(Kind::Exit, &entry).is_err());
        assert!(read(Kind::Entrance, &exit).is_err());
        assert!(read(Kind::Exit, &window(0x68 | item, 330, 0, None)).is_err());
        assert!(read(Kind::Entrance, &window(0x69 | item, 390, 0, None)).is_err());
        assert!(read(Kind::Exit, &window(0x68 | item, 390, 301, None)).is_err());
    }
}

#[test]
fn optional_face_and_implicit_coordinates_survive_unaligned_marker_pairs() {
    let first = window(0x5d, 330, 301, Some(0));
    let second = window(0x61, 330, 0, None);
    let mut rpc = BitWriter::new();
    rpc.bit(false);
    for (h, bits) in [(1, &first), (2, &second)] {
        rpc.int_packed(h)
            .int_packed(bits.bit_len())
            .extend_bits(bits);
    }
    rpc.int_packed(0);
    for offset in 0..8 {
        let mut sent = BitWriter::new();
        sent.bits(0, offset).extend_bits(&rpc).bit(false);
        let (raw, n) = sent.finish();
        let mut envelope = BitReader::with_bit_len(&raw, n.into()).unwrap();
        envelope.skip_bits(offset.into()).unwrap();
        for len in 0..=rpc.len() + 1 {
            let result = trip_wire(envelope.clone().sub_reader(len as u64).unwrap());
            if len != rpc.len() {
                assert!(result.is_err());
                continue;
            }
            let [a, b] = result.unwrap();
            assert_eq!(a.face_index, Some(0));
            assert_eq!(b.face_index, None);
            assert_eq!(a.impact_point, None);
            assert_eq!(a.impact_point(), a.location);
            assert_eq!(a.impact_normal(), a.normal);
            assert_ne!(b.impact_point(), b.location);
            assert_ne!(b.impact_normal(), b.normal);
            assert_eq!(a, read(Kind::TripWireMarker, &first).unwrap());
            assert_eq!(b, read(Kind::TripWireMarker, &second).unwrap());
        }
    }
    for pos in [0, 1, 9, 25 + first.len(), 33 + first.len(), rpc.len() - 1] {
        rpc[pos] ^= true;
        let (raw, n) = rpc.finish();
        assert!(trip_wire(BitReader::with_bit_len(&raw, n.into()).unwrap()).is_err());
        rpc[pos] ^= true;
    }
}

#[test]
fn route_flags_sentinels_and_payload_boundaries_are_independent() {
    for flags in [0x49, 0x59, 0x5d] {
        let hit = window(flags, 330, 301, Some(123));
        for material in [0, 300] {
            assert!(
                read(
                    Kind::TripWireMarker,
                    &window(flags, 330, material, Some(123))
                )
                .is_err()
            );
        }
        assert_eq!(
            read(Kind::TripWireMarker, &hit).unwrap().face_index,
            Some(123)
        );
        for face in [None, Some(-1)] {
            assert!(read(Kind::TripWireMarker, &window(flags, 330, 301, face)).is_err());
        }
        assert!(
            read(
                Kind::TripWireMarker,
                &window(flags | 128, 330, 301, Some(123))
            )
            .is_err()
        );
        assert!(read(Kind::Melee, &hit).is_err());
    }
    for flags in [0x61, 0x69, 0x71, 0x79] {
        assert!(read(Kind::TripWireMarker, &window(flags, 330, 0, None)).is_ok());
        assert!(read(Kind::TripWireMarker, &window(flags, 330, 300, None)).is_err());
        assert!(read(Kind::TripWireMarker, &window(flags, 330, 0, Some(1))).is_err());
    }
}

#[test]
fn tripwire_calls_have_one_surface_face_in_either_parameter_order() {
    let mut markers = Vec::new();
    for (flags, x, material, face, actor) in [
        (0x49, 330, 301, Some(2), 501),
        (0x5d, 331, 303, Some(0), 511),
        (0x79, 330, 0, None, 521),
        (0x61, 329, 0, None, 531),
    ] {
        let mut bits = window(flags, x, material, face);
        let offset = bits.len() - (16 + 8 + 32 + 16 + 9 + 8 + 32 * usize::from(face.is_some()));
        let component = actor + 2;
        bits[offset..offset + 16].copy_from_slice(BitWriter::new().int_packed(actor));
        bits[offset + 56..offset + 72].copy_from_slice(BitWriter::new().int_packed(component));
        let marker = read(Kind::TripWireMarker, &bits).unwrap();
        assert_eq!(marker.face_index, face);
        assert_eq!(marker.physical_material_net_guid, material);
        assert_eq!(marker.location, [x as i32, -7, 9]);
        assert_eq!(
            (marker.actor_net_guid, marker.component_net_guid),
            (actor, component)
        );
        markers.push((bits, marker));
    }
    for (first, a) in &markers {
        for (second, b) in &markers {
            let mut call = BitWriter::new();
            call.bit(false);
            for (h, bits) in [(1, first), (2, second)] {
                call.int_packed(h)
                    .int_packed(bits.bit_len())
                    .extend_bits(bits);
            }
            call.int_packed(0);
            let decode = |bits: &BitWriter| {
                let (raw, n) = bits.finish();
                trip_wire(BitReader::with_bit_len(&raw, n.into()).unwrap())
            };
            if a.face_index.is_some() == b.face_index.is_some() {
                assert_eq!(decode(&call), Err(Error::Value));
            } else {
                assert_eq!(decode(&call), Ok([a.clone(), b.clone()]));
            }
            *call.last_mut().unwrap() = true;
            assert_eq!(decode(&call), Err(Error::Framing));
        }
    }
}

#[test]
fn trace_tolerance_includes_one_unit_per_axis_and_requires_a_finite_fraction() {
    for (kind, flags, x, reversed) in [
        (Kind::Entrance, 0x69, 330, 390),
        (Kind::Exit, 0x68, 390, 330),
    ] {
        let bits = window(flags, x, 0, None);
        for (axis, value) in [x as i32, -7, 9].into_iter().enumerate() {
            let offset = 47 + 10 * axis;
            for delta in [-2, -1, 1, 2] {
                let mut edited = bits.clone();
                edited[offset..offset + 10]
                    .copy_from_slice(BitWriter::new().bits((value + delta) as u64, 10));
                let result = read(kind, &edited);
                if delta.abs() == 1 {
                    assert_eq!(result.unwrap().location[axis], value + delta);
                } else {
                    assert_eq!(result, Err(Error::Value));
                }
            }
        }
        assert_eq!(
            read(kind, &window(flags, reversed, 0, None)),
            Err(Error::Value)
        );
        for fraction in [1., f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let mut edited = bits.clone();
            edited[8..40].copy_from_slice(BitWriter::new().f32(fraction));
            assert_eq!(read(kind, &edited), Err(Error::Value));
        }
        let mut residual = bits;
        residual.push(false);
        assert_eq!(read(kind, &residual), Err(Error::Framing));
    }
}
