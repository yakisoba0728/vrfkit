//! Individual parameters of TriggerVOLineToTeam and TriggerVOLineToAll.
//! The function names establish the request. Playback is unknown.

use super::{
    Error, FieldRecord, NetGuidCache, Plan, Route, Signature, Value, call_group, code, declares,
    decode, payload, require, source_component,
};
use crate::wire::{VoiceEvent, VoiceRequest};

const TEAM: &str = "/Game/Audio/VOComponent/BaseVOComponent.BaseVOComponent_C:TriggerVOLineToTeam";
const ALL: &str = "/Game/Audio/VOComponent/BaseVOComponent.BaseVOComponent_C:TriggerVOLineToAll";
const PROTOTYPE: &str = "/Game/Characters/_Prototypes/SherryPrototypes/Paprika/\
    AudPaprikaVOComponent.AudPaprikaVOComponent_C_ClassNetCache";
const BOUNTY: &str =
    "/Game/Audio/VOComponent/AudBountyHunterVOComponent.AudBountyHunterVOComponent_C_ClassNetCache";
const CHAT: &str = "Play_VO_BountyHunter_MatchS_Chat_BountyHunterSmonk";

const ALLIES: &[Signature] = &[("SpecificAllies", 2068114329), ("SpecificAllies", 32891797)];
const SWITCH: &[Signature] = &[
    ("Group_4_2284C73E48C4CFE92376BB9EBCB23D16", 4015796765),
    ("State_5_0CB1F7E342A29E59B5B9D880FA5BEB5A", 90970890),
];

#[derive(Clone, Copy, Debug)]
pub(in crate::wire) struct Layout {
    switches: u32,
    allies: Option<u32>,
    early_priority: bool,
    bounty_chat: bool,
}

impl Layout {
    pub(in crate::wire) fn new(version: &str) -> Self {
        Self {
            switches: match version {
                "11.06" | "11.07" | "11.08" | "11.09" => 7,
                _ => 8,
            },
            allies: match version {
                "12.05" | "12.06" | "12.07" => Some(16),
                "12.08" | "12.09" | "13.01" | "13.02" | "13.04" | "13.05" | "13.10" | "13.11"
                | "china-13.11" => Some(17),
                _ => None,
            },
            early_priority: matches!(
                version,
                "11.06"
                    | "11.07"
                    | "11.08"
                    | "11.09"
                    | "11.10"
                    | "11.11"
                    | "12.00"
                    | "12.01"
                    | "12.02"
                    | "12.03"
                    | "12.04"
                    | "12.05"
                    | "12.06"
                    | "12.07"
            ),
            bounty_chat: matches!(
                version,
                "13.01" | "13.02" | "13.04" | "13.05" | "13.10" | "13.11"
            ),
        }
    }

    pub(in crate::wire) fn priority_crc(self) -> u32 {
        if self.early_priority {
            3_577_416_193
        } else {
            2_146_801_015
        }
    }

    fn priority(self, request: VoiceRequest, row: &FieldRecord) -> Result<Value, Error> {
        let code = code(row, 3)?;
        let valid = match (request, self.early_priority) {
            (VoiceRequest::ToTeam, true) => matches!(code, 1..=3),
            (VoiceRequest::ToTeam, false) => matches!(code, 1..=4),
            (VoiceRequest::ToAll, true) => matches!(code, 1 | 3 | 5),
            (VoiceRequest::ToAll, false) => matches!(code, 1 | 3..=6),
        };
        valid
            .then_some(Value::VoicePriority { request, code })
            .ok_or(Error::Code)
    }

    fn event(
        self,
        cache: &NetGuidCache,
        request: VoiceRequest,
        row: &FieldRecord,
    ) -> Result<Value, Error> {
        let (raw, bits) = payload(row)?;
        let net_guid = decode::net_guid(raw, bits)?;
        if bits != 16
            || net_guid & 1 == 0
            || !(row.value.is_none() || row.value_i64() == Some(i64::from(net_guid)))
        {
            return Err(Error::Code);
        }
        let name = cache
            .get_path_arc_by_guid(net_guid)
            .ok_or(Error::Declaration)?;
        let outer = cache.get_outer_guid(net_guid).ok_or(Error::Declaration)?.0;
        let package = cache
            .get_path_arc_by_guid(outer)
            .ok_or(Error::Declaration)?;
        let (directory, base) = package.rsplit_once('/').ok_or(Error::Declaration)?;
        // One measured team request lives outside the VO subtree.
        let chat = self.bounty_chat
            && request == VoiceRequest::ToTeam
            && row.group_path.as_ref() == BOUNTY
            && name.as_ref() == CHAT
            && directory == "/Game/WwiseAudio/Events/Default_Work_Unit";
        require(
            outer & 1 == 1
                && cache.get_outer_guid(outer).is_none()
                && name.starts_with("Play_")
                && name.as_ref() == base
                && (package.starts_with("/Game/WwiseAudio/Events/VO/") || chat),
        )?;
        Ok(Value::VoiceEvent(VoiceEvent {
            request,
            net_guid,
            name,
            package,
        }))
    }
}

pub(in crate::wire) fn receiver(path: &str) -> bool {
    (path.starts_with("/Game/Audio/VOComponent/") || path == PROTOTYPE)
        && path.ends_with("_ClassNetCache")
}

fn origin(cache: &NetGuidCache, row: &FieldRecord) -> bool {
    let path = row.group_path.as_ref();
    row.actor_net_guid & 1 == 0
        && source_component(cache, row, path, |label| {
            label.ends_with("VOComponent")
                && path
                    .rsplit_once('.')
                    .and_then(|(_, class)| class.strip_suffix("_C_ClassNetCache"))
                    == Some(label)
        })
}

impl Plan {
    pub(super) fn voice(
        self,
        cache: &NetGuidCache,
        route: Route,
        row: &FieldRecord,
        path: &str,
        h: u32,
    ) -> Result<Value, Error> {
        let (request, slot, function, params) = match row
            .field_name
            .as_deref()
            .and_then(|s| s.split_once('.'))
            .map(|(f, _)| f)
        {
            Some("TriggerVOLineToTeam") => (
                VoiceRequest::ToTeam,
                2,
                ("TriggerVOLineToTeam", 2373596187),
                TEAM,
            ),
            Some("TriggerVOLineToAll") if self.characters => (
                VoiceRequest::ToAll,
                1,
                ("TriggerVOLineToAll", 1677810941),
                ALL,
            ),
            _ => return Err(Error::Unmeasured),
        };
        let cnc = row.group_path.as_ref();
        require(row.handle == slot && receiver(cnc))?;
        let group = call_group(cache, Some(path), cnc, slot, function, params)?;
        let check = |slot, signature: &[Signature]| {
            h == slot
                && row.compatible_checksum == Some(signature[0].1)
                && declares(group, slot, signature)
        };
        let layout = self.voice;
        let team = request == VoiceRequest::ToTeam;
        match route {
            Route::VoiceEvent => {
                require(check(0, &[("Event", 2_578_340_958)]) && origin(cache, row))?;
                layout.event(cache, request, row)
            }
            Route::VoicePriority => {
                let crc = layout.priority_crc();
                require(check(1, &[("Priority", crc)]) && origin(cache, row))?;
                layout.priority(request, row)
            }
            Route::SpecificAllies => {
                require(check(layout.allies.ok_or(Error::Unmeasured)?, ALLIES))?;
                let (raw, bits) = payload(row)?;
                Ok(Value::SpecificAllies(decode::specific_allies(
                    raw, bits, h,
                )?))
            }
            Route::TeamSwitches | Route::AllSwitches => {
                let name = if team {
                    "AKSwitchArray"
                } else {
                    "AkSwitchArray"
                };
                require(
                    check(layout.switches, &[(name, 529631908)]) && declares(group, h + 1, SWITCH),
                )?;
                let (raw, bits) = payload(row)?;
                Ok(Value::VoiceSwitches(decode::voice_switches(
                    raw, bits, h, team,
                )?))
            }
            _ => Err(Error::Unmeasured),
        }
    }
}
