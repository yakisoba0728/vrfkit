use vrf_testkit::{
    Info, add_f32, add_fstring, add_i32, add_u32, chunk, header_payload,
    replay::{
        actor_frame, declare_export_group, export_field, export_field_with_checksum, replay_data,
    },
    replay_info, replay_preamble,
};
use vrfkit::{
    ReadError, ReadOptions, ReplayReader,
    gameplay::{MatchBuilder, MatchError, MatchSummary},
};

pub const FRIENDLY: &str = "PrivateName731";
pub const EVENT: &str = "PrivateEvent819";
pub const SUBJECT: &str = "1234abcd-5678-4abc-9def-123456789abc";

pub fn match_summary(data: &[u8]) -> Result<MatchSummary, ReadError<MatchError>> {
    let mut builder = MatchBuilder::default();
    let opts = ReadOptions::default().with_wire_routes(MatchBuilder::WIRE_ROUTES);
    let summary = ReplayReader.read_with_options(data, opts, |event| builder.observe(&event))?;
    builder.finish(&summary).map_err(ReadError::Consumer)
}

pub fn replay(frames: &[u8]) -> Vec<u8> {
    let mut data = replay_preamble();
    data.extend(chunk(1, &replay_data(frames, frames.len())));
    data
}

pub fn round_event(seconds: f32) -> Vec<u8> {
    let mut payload = Vec::new();
    add_u32(&mut payload, 2);
    add_u32(&mut payload, 0); // zero-based round number
    add_fstring(&mut payload, "EReplayEventGroup::RoundStart");
    add_f32(&mut payload, seconds);

    let mut event = Vec::new();
    for field in [EVENT, "roundStarted", ""] {
        add_fstring(&mut event, field);
    }
    add_u32(&mut event, 1000);
    add_u32(&mut event, 1000);
    add_i32(&mut event, payload.len() as i32);
    event.extend(payload);
    event
}

// Synthetic 12.10 golden packets generated with vrfkit/tests/movement_reader.rs.
// MOVES is reliable_packet(2, [packed actor 3, content_block(&[])], true, None).
// ROSTER is the opening packet from with_roster(_, 54, SUBJECT). Keeping only
// the encoded packets here avoids a second copy of the test-only wire encoder.
const MOVES: &[u8] = &[
    147, 0, 10, 104, 23, 6, 6, 90, 236, 117, 124, 213, 248, 245, 50, 243, 135, 193, 225, 111, 88,
    161, 194, 130, 255, 255, 188, 218, 59, 191, 69, 254, 7, 33, 6, 28, 57, 89, 72, 63, 148, 70, 77,
    253, 255, 175, 225, 233, 178, 82, 187, 167, 220, 238, 111, 120, 82, 101, 209, 253, 190, 161,
    186, 96, 152, 4, 164, 223, 218, 79, 51, 91, 27, 147, 60, 94, 0, 192, 165, 235, 239, 43, 118,
    87, 255, 255, 63, 79, 52, 119, 59, 178, 102, 11, 156, 245, 109, 197, 235, 73, 55, 93, 12, 24,
    253, 255, 159, 89, 11, 39, 247, 107, 203, 29, 129, 4, 116, 147, 172, 197, 125, 7, 148, 251,
    255, 255, 255, 191, 46, 244, 97, 108, 5, 0, 0, 146, 46, 0, 0, 192, 36, 202, 148, 67, 249, 255,
    255, 255, 7, 0, 0, 0, 252, 255, 15, 81, 31, 178, 212, 253, 79, 145, 38, 118, 141, 247, 64, 237,
    160, 59, 154, 8, 255, 191, 73, 93, 252, 255, 255, 79, 128, 206, 10, 241, 31, 115, 86, 236, 255,
    191, 240, 152, 6,
];
const ROSTER: &[u8] = &[
    19, 1, 10, 184, 15, 24, 10, 0, 112, 160, 195, 255, 221, 245, 216, 231, 181, 254, 127, 231, 184,
    160, 214, 101, 162, 104, 55, 220, 45, 235, 239, 188, 105, 233, 1, 175, 58, 243, 102, 122, 171,
    167, 166, 251, 157, 253, 76, 70, 110, 81, 168, 211, 20, 22, 226, 42, 193, 15, 253, 165, 179,
    235, 49, 0, 0, 0, 224, 39, 241, 166, 43, 97, 100, 241, 63, 192, 255, 255, 255, 63, 0, 0, 128,
    14, 200, 24, 30, 233, 100, 0, 8, 32, 167, 211, 10, 102, 3, 0, 0, 255, 12, 0, 128, 100, 132, 56,
    246, 206, 251, 230, 8, 65, 214, 14, 224, 144, 158, 15, 0, 94, 77, 219, 214, 90, 255, 255, 139,
    76, 145, 218, 89,
];

pub fn viewer_replay() -> Vec<u8> {
    const RPC: &str = "ReplaysClientReceiveRemoteCharacterUpdatesSingleArrayNoAutonomous";
    const CLASS: &str = "/Script/Test.ReaderMovement";
    const STATE: &str = "/Game/GameModes/Bomb/BombPlayerState.BombPlayerState_C";
    let mut frames = actor_frame(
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
        3,
        CLASS,
        &[MOVES],
    );
    frames.extend(actor_frame(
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
        &[ROSTER],
    ));
    let mut data = replay_info(&Info {
        friendly_name: FRIENDLY,
        ..Info::default()
    });
    data.extend(chunk(0, &header_payload()));
    data.extend(chunk(3, &round_event(1.)));
    data.extend(chunk(1, &replay_data(&frames, frames.len())));
    data
}
