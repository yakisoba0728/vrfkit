#![forbid(unsafe_code)]

//! Opt-in round and restore state. `History::main` contains live observations
//! only. Every [Snapshot] starts with an empty population, including the first
//! checkpoint when no round has started. Equal values across streams do not
//! establish a shared actor lifetime or a completed restore.
//!
//! Use [read_checkpoint] for a single snapshot, [read] or `read_path` for a
//! full traversal, or offer the events from [Builder::requirements] to
//! [Builder::observe] in physical order.

use crate::support::stream::capture::{self, Extract, Packet};
use crate::{groups, rpc};
use vrf_data::Scope;
use vrf_decode::{
    replicated::delta::{self, Delta, Field, Layout, Resize},
    wire::{
        health::{field_bool, field_int},
        reflection::{Kind, MemberValue, Value as Scalar},
    },
};
use vrf_records::FieldRecord;

capture::reader!();

const ROUND: u32 = 3_835_531_187;
const ELAPSED: u32 = 1_053_591_435;
const SAVED_TEAMS: u32 = 2_574_452_279;
const END_TEAMS: u32 = 3_749_552_011;
const IDS: u32 = 755_671_117;
const RESETS: u32 = 1_094_152_307;
const RESET_MONEY: u32 = 1_016_232_885;
const MATCH_POINT: u32 = 234_538_167;
const RESTORE: &str = "/Script/ShooterGame.RoundRestoreManagerComponent";
const END_ROUND: &str = "/Script/ShooterGame.ShooterGameState:MulticastEndRound";

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Value {
    /// The saved GameState word. No conversion to a zero-based index.
    RoundNumber(i32),
    /// Native elapsed word, independent of the replay and envelope clocks.
    ElapsedTime(i32),
    /// Checkpoint property, distinct from the live RPC argument below.
    TeamsOnMatchPoint(Array<i32>),
    EndRoundTeamsOnMatchPoint(Array<i32>),
    /// Written restore entries alone do not imply a restore took place.
    SavedSnapshotIds(Array<i32>),
    /// Per-character counter, keyed by the actor in the observation.
    NumResetsForRespawn(i32),
    WillResetMoneyNextRound(bool),
    MatchPoint(bool),
}

impl Extract for Value {
    fn field(packet: &Packet<'_>, index: usize) -> Option<(&'static str, Result<Self, Refusal>)> {
        let row = &packet.rows.fields[index];
        let crc = row.compatible_checksum?;
        let name = match crc {
            ROUND => "RoundNumber",
            ELAPSED => "ElapsedTime",
            SAVED_TEAMS => "TeamsOnMatchPoint",
            END_TEAMS => "MulticastEndRound.TeamsOnMatchPoint",
            IDS => "SavedSnapshotIDs",
            RESETS => "NumResetsForRespawn",
            RESET_MONEY => "WillResetMoneyNextRound",
            MATCH_POINT => "MatchPoint",
            _ => return None,
        };
        let value = if row.field_name.as_deref() != Some(name)
            || packet.rows.schema.declaration(row).is_none()
        {
            Err(Refusal::Declaration)
        } else {
            decode(packet, row, crc)
        };
        Some((name, value))
    }
}

fn decode(packet: &Packet<'_>, row: &FieldRecord, crc: u32) -> Result<Value, Refusal> {
    let schema = packet.rows.schema;
    let path = row.group_path.as_ref();
    match crc {
        RESETS => {
            packet.actor(row, path)?;
            let Scalar::I32(value) = packet.scalar(row)?.value else {
                return Err(Refusal::Payload);
            };
            return Ok(Value::NumResetsForRespawn(value));
        }
        IDS => {
            if path != RESTORE || packet.actors.class_at(row) != Some(groups::STATE) {
                return Err(Refusal::Receiver);
            }
            packet.component(row, "RoundRestoreManager")?;
            let delta = if packet.decoder.build().version() == "13.11" {
                if row.handle != 2 || schema.slot_count(path) != Some(6) {
                    return Err(Refusal::Declaration);
                }
                repeated_int(packet, row, 2_612_986_043)?
            } else {
                packet.array(row)?.delta
            };
            return Ok(Value::SavedSnapshotIds(integers(delta)?));
        }
        END_TEAMS => return end_teams(packet, row),
        _ => {}
    }

    packet.actor(row, path)?;
    let skirmish = path == groups::SKIRMISH_STATE;
    let slots = schema.slot_count(path).ok_or(Refusal::Declaration)?;
    let version = packet.decoder.build().version();
    if skirmish {
        if version != "13.11" || slots != 130 {
            return Err(Refusal::Scope);
        }
    } else if vrf_decode::canonical_group(path) != groups::STATE {
        return Err(Refusal::Receiver);
    }
    match crc {
        ROUND | ELAPSED => {
            let (expected_slots, round_handle) = if skirmish {
                (130, 97)
            } else {
                match version {
                    "11.06" => (156, 116),
                    v if v <= "12.05" => (158, 117),
                    "12.09" | "12.10" | "12.11" => (164, 123),
                    v if v <= "13.01" => (161, 120),
                    "13.02" => (149, 108),
                    "13.04" => (150, 109),
                    "13.05" | "13.06" => (154, 109),
                    "13.08" => (135, 90),
                    "13.09" | "13.10" | "13.11" | "china-13.11" => (142, 97),
                    _ => return Err(Refusal::Scope),
                }
            };
            if crc == ROUND && packet.scope != Scope::Checkpoint {
                return Err(Refusal::Scope);
            }
            if slots != expected_slots || row.handle != if crc == ROUND { round_handle } else { 26 }
            {
                return Err(Refusal::Declaration);
            }
            let value = field_int(row).map_err(|_| Refusal::Payload)?;
            Ok(if crc == ROUND {
                Value::RoundNumber(value)
            } else {
                Value::ElapsedTime(value)
            })
        }
        SAVED_TEAMS if packet.scope == Scope::Checkpoint => {
            let delta = if skirmish {
                if row.handle != 99 {
                    return Err(Refusal::Declaration);
                }
                repeated_int(packet, row, 872_622_565)?
            } else {
                packet.array(row)?.delta
            };
            Ok(Value::TeamsOnMatchPoint(integers(delta)?))
        }
        RESET_MONEY => {
            let Scalar::Flag(value) = packet.scalar(row)?.value else {
                return Err(Refusal::Payload);
            };
            Ok(Value::WillResetMoneyNextRound(value))
        }
        MATCH_POINT if skirmish && row.handle == 128 => Ok(Value::MatchPoint(
            field_bool(row).map_err(|_| Refusal::Payload)?,
        )),
        _ => Err(Refusal::Scope),
    }
}

fn end_teams(packet: &Packet<'_>, row: &FieldRecord) -> Result<Value, Refusal> {
    if packet.scope != Scope::Main {
        return Err(Refusal::Scope);
    }
    let schema = packet.rows.schema;
    let class = rpc::route(packet.actors, schema, row, "MulticastEndRound", 838_897_005)
        .ok_or(Refusal::Receiver)?;
    let delta = if class == groups::SKIRMISH_STATE {
        if packet.decoder.build().version() != "13.11"
            || row.handle != 11
            || schema.slot_count(groups::SKIRMISH_RPC) != Some(33)
            || schema.slot_count(END_ROUND) != Some(6)
            || !rpc::argument(schema, row, END_ROUND, 2, "TeamsOnMatchPoint", END_TEAMS)
        {
            return Err(Refusal::Declaration);
        }
        repeated_int(packet, row, 3_383_395_063)?
    } else {
        packet.array(row)?.delta
    };
    Ok(Value::EndRoundTeamsOnMatchPoint(integers(delta)?))
}

// Global 13.11 has additional measured receivers outside the historical
// array masks. Bind the actual repeated element to its own parent (the
// parameter slot for a call), then apply the same bounded delta reader.
fn repeated_int(packet: &Packet<'_>, row: &FieldRecord, child_crc: u32) -> Result<Delta, Refusal> {
    let schema = packet.rows.schema;
    let root = schema.declaration(row).ok_or(Refusal::Declaration)?;
    let child = schema
        .group(root.group_path)
        .and_then(|g| g.repeated_array_element(root.handle, "int32", None))
        .filter(|f| f.compatible_checksum == child_crc)
        .ok_or(Refusal::Declaration)?;
    if !row.value.is_none() {
        return Err(Refusal::Payload);
    }
    delta::decode(
        row.raw_bits.as_deref().ok_or(Refusal::Payload)?,
        row.bit_count,
        Field {
            handle: root.handle,
            compatible_checksum: root.compatible_checksum,
        },
        Resize::RequireEdits,
        |_, handle| (handle == child.handle).then_some((child_crc, Layout::Scalar(Kind::I32))),
    )
    .map_err(|_| Refusal::Payload)
}

fn integers(delta: Delta) -> Result<Array<i32>, Refusal> {
    let mut edits = Vec::with_capacity(delta.edits.len());
    for edit in delta.edits {
        let [member] = edit.members.as_slice() else {
            return Err(Refusal::Payload);
        };
        let MemberValue::Scalar(Scalar::I32(value)) = member.value else {
            return Err(Refusal::Payload);
        };
        edits.push((edit.index, value));
    }
    Ok(Array {
        capacity: delta.capacity,
        edits,
    })
}
