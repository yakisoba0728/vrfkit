//! Synthetic late roster in a second frame. The encoded fields use the same
//! schema and test encoders as vrfkit's movement_reader integration test.

use vrf_testkit::{replay::*, *};
use vrf_transform::helpers::{advance_state, initial_prng_b, swap_adjacent_bits_u64};
use vrf_transform::versions::V12_10;
use vrf_transform::{SeededTransform, TransformVersion, seed_for};

/// `actor`'s own ClassNetCache content block around `plain`, a whole number of
/// 64-bit words, encoded with the 12.10 transform `replay_preamble` declares.
/// Only aligned words are encoded, and the block is round-tripped before
/// framing, isolating Reader failures from a malformed test encoder. Transform
/// correctness has separate golden tests.
fn actor_block(plain: &[bool], actor: u32) -> BitWriter {
    assert_eq!(plain.len() % 64, 0);
    let bit_count = plain.len();
    let mut encoded = pack(plain);
    let seed = seed_for(bit_count, actor);
    let mut state = seed;
    let mut prng_a = V12_10::initial_prng_a(seed);
    let mut prng_b = initial_prng_b(seed);
    for bytes in encoded.chunks_exact_mut(8) {
        let wanted = u64::from_le_bytes(bytes.try_into().unwrap());
        let mut value = swap_adjacent_bits_u64(wanted);
        value ^= !u64::from(state.rotate_right(4));
        value = value.rotate_left(state.rotate_right(5) % 63 + 1);
        value = value.wrapping_add(u64::from(state.rotate_right(6)));
        value = swap_adjacent_bits_u64(value);
        value = value.rotate_left(state.rotate_right(8) % 63 + 1);
        assert_eq!(V12_10::word64(value, state), wanted);
        bytes.copy_from_slice(&value.to_le_bytes());
        advance_state(&mut state, &mut prng_a, &mut prng_b);
    }
    let mut decoded = encoded.clone();
    TransformVersion::V1210
        .apply(&mut decoded, bit_count, seed)
        .unwrap();
    assert_eq!(decoded, pack(plain));
    let mut block = BitWriter::new();
    block
        .extend_bits(&[false, true]) // ClassNetCache, actor block
        .int_packed(bit_count as u32)
        .bytes(&encoded);
    block
}

const ACTOR: u32 = 3;
const CHARACTER: u32 = 54;
const RPC: &str = "ReplaysClientReceiveRemoteCharacterUpdatesSingleArrayNoAutonomous";
const CLASS: &str = "/Script/Test.ReaderMovement";

fn movement_rpc(input_body: &[bool]) -> BitWriter {
    let mut data = BitWriter::new();
    data.u8(0x52);
    for index in 0..2 {
        data.bits(index + 1, 3)
            .bit(true)
            .u8(16 + 2 * index as u8)
            .u8(3)
            .u8(1 + 2 * index as u8)
            .u16(32_768)
            .u16(65_535 - index as u16)
            .u16(32_768)
            .int_packed(500 + index as u32)
            .serialized_int(0, 128)
            .f32(1.0 + index as f32)
            .f32(-2.0)
            .f32(3.0)
            .bit(index == 1);
        if index == 1 {
            data.u8(7);
        }
        data.bit(index == 0)
            .u16(8_192)
            .u16(16_384)
            .bit(index == 1)
            .serialized_int(0, 128)
            .f32(4.0)
            .f32(5.0)
            .f32(6.0)
            .bit(false);
    }
    data.bits(0, 3);
    // The input end is absolute within the native component.
    let input_end = data.len() + 16 + 8 + input_body.len();
    data.u16(input_end as u16)
        .u8(0xA3)
        .extend_bits(input_body)
        .u8(0xA4);
    let unused = (8 - data.len() % 8) % 8;
    data.repeat(false, unused);
    let mut component = BitWriter::new();
    component
        .i32((data.len() / 8) as i32)
        .extend_bits(&data)
        .u8(unused as u8);
    let mut update = BitWriter::new();
    update
        .int_packed(3)
        .int_packed(32)
        .u32(CHARACTER)
        .int_packed(4)
        .int_packed(component.bit_len())
        .extend_bits(&component)
        .int_packed(0);
    let mut array = BitWriter::new();
    array
        .int_packed(8)
        .int_packed(5)
        .extend_bits(&update)
        .int_packed(0);
    let mut rpc = BitWriter::new();
    rpc.bit(false)
        .int_packed(2)
        .int_packed(array.bit_len())
        .extend_bits(&array)
        .int_packed(0);
    rpc
}

fn content_block(input_body: &[bool]) -> BitWriter {
    let rpc = movement_rpc(input_body);
    let mut plain = BitWriter::new();
    plain
        .serialized_int(0, 2)
        .int_packed(rpc.bit_len())
        .extend_bits(&rpc);
    // Empty RPCs advance nine bits, reaching every residue modulo 64.
    while plain.len() % 64 != 0 {
        plain.serialized_int(0, 2).int_packed(0);
    }
    actor_block(&plain, ACTOR)
}

fn movement(repeats: usize) -> Vec<u8> {
    let block = content_block(&[]);
    let mut opened = BitWriter::new();
    opened.int_packed(ACTOR).extend_bits(&block);
    // Skip packet IDs without breaking the channel sequence, then send a complete bunch.
    let packets = [
        reliable_packet(2, &opened[..8], true, Some((true, false))),
        vec![1],
        reliable_packet(2, &opened[8..16], false, Some((false, false))),
        vec![1],
        vec![1],
        reliable_packet(2, &opened[16..], false, Some((false, true))),
        reliable_packet(2, &block, false, None),
    ];
    let mut refs: Vec<_> = packets.iter().map(Vec::as_slice).collect();
    refs.extend(std::iter::repeat_n(packets[6].as_slice(), repeats));
    // The optional one-bit fast-forward flag is absent in this schema.
    actor_frame(
        1.25,
        &[
            declare_export_group(7, &format!("{CLASS}_ClassNetCache"), 1),
            export_field_with_checksum(7, 0, RPC, 1_292_596_038),
            declare_export_group(
                8,
                &format!("/Script/ShooterGame.ReplayPlayerController:{RPC}"),
                6,
            ),
            export_field_with_checksum(8, 1, "RemoteCharacterUpdates", 3_517_287_995),
            export_field_with_checksum(8, 2, "ShooterCharacterNetGuidValue", 1_346_155_746),
            export_field_with_checksum(8, 3, "ComponentDataStream", 639_077_222),
        ],
        ACTOR,
        CLASS,
        &refs,
    )
}

fn roster(character: u32, subject: &str) -> Vec<u8> {
    const STATE: &str = "/Game/GameModes/Bomb/BombPlayerState.BombPlayerState_C";
    let mut plain = BitWriter::new();
    plain
        .bit(false)
        .int_packed(24)
        .int_packed(328)
        .fstring(subject)
        .int_packed(199)
        .int_packed(8)
        .int_packed(character)
        .int_packed(0);
    while plain.len() % 64 != 0 {
        plain.serialized_int(0, 2).int_packed(0);
    }
    let mut block = actor_block(&plain, 12);
    block[0] = true; // RepLayout before the empty calls
    let mut open = BitWriter::new();
    open.int_packed(12)
        .int_packed(5)
        .int_packed(0)
        .repeat(false, 4)
        .extend_bits(&block);
    actor_frame(
        1.5,
        &[
            declare_export_group(9, STATE, 199),
            export_field_with_checksum(9, 23, "Subject", 739_601_100),
            export_field_with_checksum(9, 198, "SpawnedCharacter", 1_413_303_948),
            declare_export_group(10, &format!("{STATE}_ClassNetCache"), 1),
            export_field(10, 0, "Empty"),
        ],
        5,
        STATE,
        &[&reliable_packet(4, &open, true, None)],
    )
}

pub const PRIVATE: &str = "VRFKIT_PRIVATE_CANARY";

pub fn subject() -> String {
    [8, 4, 4, 4, 12].map(|n| "f".repeat(n)).join("-")
}

pub fn replay(compressed: bool, bound: bool) -> Vec<u8> {
    with_corrections(compressed, bound, 0)
}

pub fn with_corrections(compressed: bool, bound: bool, repeats: usize) -> Vec<u8> {
    let info = Info {
        compressed,
        friendly_name: PRIVATE,
        ..Info::default()
    };
    let mut data = replay_info(&info);
    data.extend(chunk(0, &header_payload()));
    let payload = |frames: &[u8]| {
        if compressed {
            replay_data(&archive_with_unread_input(frames, 0), frames.len())
        } else {
            replay_data(frames, frames.len())
        }
    };
    let frames = movement(repeats);
    data.extend(chunk(1, &payload(&frames)));
    for index in 0..2 {
        data.extend(chunk(2, &checkpoint(index, &checkpoint_tables(&frames), 0)));
    }
    let late = roster(if bound { CHARACTER } else { CHARACTER + 2 }, &subject());
    data.extend(chunk(1, &payload(&late)));
    data
}
