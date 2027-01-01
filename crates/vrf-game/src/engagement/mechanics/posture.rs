#![forbid(unsafe_code)]

use super::{Agent, Builder, Posture, Transition, component, rpc};
use vrf_decode::wire::health::field_bool;
use vrf_records::{FieldRecord, MovementRecord, PacketSchema};

#[derive(Default)]
pub(super) struct State {
    last: Option<Posture>,
    speed: f32,
    crouched: bool,
    airborne: bool,
    pub rope: bool,
    downed: bool,
}

impl State {
    fn posture(&self) -> Posture {
        if self.downed {
            Posture::Downed
        } else if self.rope {
            Posture::RopeAscender
        } else if self.airborne {
            Posture::Airborne
        } else if self.crouched {
            Posture::Crouching
        } else if self.speed < 1.0 {
            Posture::Standing
        } else if self.speed <= 320.0 {
            Posture::Walking
        } else {
            Posture::Running
        }
    }
}

impl Builder {
    pub(super) fn change(
        &mut self,
        pawn: u32,
        packet: u32,
        time_ms: u32,
        edit: impl FnOnce(&mut State),
    ) {
        let state = self.postures.entry(pawn).or_default();
        edit(state);
        let to_state = state.posture();
        let Some(from_state) = state.last.replace(to_state) else {
            return;
        };
        if from_state != to_state {
            self.history.transitions.push(Transition {
                time_ms,
                round: None,
                character_net_guid: pawn,
                player_state_net_guid: self.timeline.player(pawn, packet),
                from_state,
                to_state,
            });
        }
    }

    pub(super) fn movement(&mut self, m: &MovementRecord) {
        let id = m.character_net_guid;
        let Some(class) = self.timeline.class(id, m.packet_id) else {
            return;
        };
        if !self.postures.contains_key(&id) && Agent::from_character_class(class).is_none() {
            return;
        }
        // Variant zero carries no velocity. Its zero-filled columns are not
        // evidence that the character stopped moving.
        if m.move_type != 1 {
            return;
        }
        let speed = m.vel_x.hypot(m.vel_y);
        if speed.is_finite() {
            self.change(id, m.packet_id, m.time_ms, |s| s.speed = speed);
        }
    }

    pub(super) fn posture(&mut self, schema: PacketSchema<'_>, row: &FieldRecord) {
        if row.object_net_guid.is_some()
            || self.timeline.stream.actors.class_at(row) != Some(&row.group_path)
            || Agent::from_character_class(&row.group_path).is_none()
            || schema.declaration(row).is_none()
        {
            return;
        }
        let id = row.actor_net_guid;
        match (row.field_name.as_deref(), row.compatible_checksum) {
            (Some("bCrouchHeld"), Some(1_111_509_696)) => {
                if let Ok(value) = field_bool(row) {
                    self.change(id, row.packet_id, row.time_ms, |s| s.crouched = value);
                }
            }
            (Some("ReplicatedMovementMode"), Some(2_666_583_754)) => {
                if let Some(code @ (1 | 3 | 5)) = rpc::raw_byte(row, 8) {
                    self.change(id, row.packet_id, row.time_ms, |s| {
                        s.airborne = code != 1;
                        if code == 1 {
                            s.rope = false;
                        }
                    });
                }
            }
            _ => {}
        }
    }

    pub(super) fn downed(&mut self, schema: PacketSchema<'_>, row: &FieldRecord) {
        const DOWNED: &str = "/Game/Characters/Components/Comp_PlayerState_DownedState.Comp_PlayerState_DownedState_C_ClassNetCache";
        if self.timeline.stream.actors.class_at(row).is_none() {
            return;
        }
        let downed = if row.group_path.as_ref() == DOWNED && row.object_net_guid.is_some() {
            match schema.field(DOWNED, row.handle) {
                Some(("MulticastStartDownedTimer", 1_341_309_486))
                    if row.field_name.as_deref()
                        == Some("MulticastStartDownedTimer.DownedTimeLimit")
                        && schema.declaration(row).is_some()
                        && rpc::double(row).is_some_and(|s| s > 0.) =>
                {
                    true
                }
                Some(
                    ("MulticastPauseDownedTimer", 1_857_983_263 | 1_921_708_258)
                    | ("MulticastUnpauseDownedTimer", 2_757_841_889 | 3_092_590_620),
                ) if row.bit_count == 0 => true,
                Some(("MulticastEndDownedTimer", 3_522_842_909)) if row.bit_count == 0 => false,
                _ => return,
            }
        } else if row.group_path.as_ref() == "/Script/ShooterGame.DownedComponent"
            && component(schema, row) == Some("Downed")
            && schema.declaration(row).is_some()
        {
            match rpc::raw_byte(row, 2) {
                Some(0) => false,
                Some(1 | 2) => true,
                _ => return,
            }
        } else {
            return;
        };
        let Some(id) = self.timeline.pawn(row.actor_net_guid, row.packet_id) else {
            return;
        };
        self.change(id, row.packet_id, row.time_ms, |s| s.downed = downed);
    }
}
