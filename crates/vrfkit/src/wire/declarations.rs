//! Group and member signatures for the opt-in companion values. Always
//! consult this pass's live cache, including for explicitly empty arrays.

use super::{AssetId, Error, InputError, Route, Value};
use crate::FieldRecord;
use vrf_decode::input_event::Layout as InputLayout;
use vrf_decode::replicated::{self as decode, ModifierLayout};
use vrf_schema::{NetFieldExportGroup, NetGuidCache};

pub(crate) const INPUT_RPC: &str = "ClientReplayReceiveInputEventProcessingCapture";
const CONTROLLER: &str =
    "/Game/Characters/_Core/BaseReplayController.BaseReplayController_C_ClassNetCache";
const INPUT_PARAMS: &str =
    "/Script/ShooterGame.ReplayPlayerController:ClientReplayReceiveInputEventProcessingCapture";
const INPUT_FIELDS: &[Signature] = &[
    ("PlayerID", 2_396_673_102),
    ("InputEventData", 2_690_731_358),
];

const INVENTORY: &str = "/Script/ShooterGame.AresInventory";
const MULTI: &str = "/Script/ShooterGame.MultiItemSlot";
const FORCE: &str = "/Script/ShooterGame.ForceModuleManagerComponent";
const FORCE_CNC: &str = "/Script/ShooterGame.ForceModuleManagerComponent_ClassNetCache";
const CLEANUP: &str =
    "/Script/ShooterGame.ForceModuleManagerComponent:NetMulticastEnforceEndOfLifeCleanup";
const TEAM: &str = "/Game/Audio/VOComponent/BaseVOComponent.BaseVOComponent_C:TriggerVOLineToTeam";
const ALL: &str = "/Game/Audio/VOComponent/BaseVOComponent.BaseVOComponent_C:TriggerVOLineToAll";
const PROTOTYPE: &str = "/Game/Characters/_Prototypes/SherryPrototypes/Paprika/\
    AudPaprikaVOComponent.AudPaprikaVOComponent_C_ClassNetCache";

type Signature = (&'static str, u32);
const ATTACHMENTS: Signature = ("AttachmentDataAssetIds", 1222263353);
const ATTACHMENT_WORDS: [u32; 4] = [2752137043, 2798927988, 2808200553, 2741521978];
const PREDICTED: &[Signature] = &[
    ("AuthActivePredictedForceModules", 888626701),
    ("Source", 2427081626),
    ("ModuleType", 2309649446),
    ("ModuleDuration", 154958707),
    ("Character", 3957230133),
    ("NetTimestamp", 315767848),
    ("RespawnNumber", 3044239005),
    ("ContextActor", 2789513857),
];
const CLEANED: &[Signature] = &[
    ("ModulesCleanedUpByServer", 3644336026),
    ("HandleNumber", 1457545067),
    ("ModuleType", 2697682273),
];
pub(super) const REWARDS: &[Signature] = &[
    ("TrackedRewards", 976048801),
    ("Rewards", 580216021),
    ("Rewards", 2586379184),
    ("Rewards", 2291969118),
    ("Rewards", 807455547),
    ("Rewards", 2918708098),
    ("Rewards", 357274855),
    ("Rewards", 134101769),
    ("Rewards", 3208797292),
    ("Rewards", 3877719098),
    ("RewardName", 1337472711),
    ("LocalizedRewardName", 483770233),
    ("InstancesOfReward", 2922243316),
    ("RewardGrantStrategy", 3589631714),
    ("Source", 1118571008),
];
const ALLIES: &[Signature] = &[("SpecificAllies", 2068114329), ("SpecificAllies", 32891797)];
const SWITCH: &[Signature] = &[
    ("Group_4_2284C73E48C4CFE92376BB9EBCB23D16", 4015796765),
    ("State_5_0CB1F7E342A29E59B5B9D880FA5BEB5A", 90970890),
];

#[derive(Clone, Copy, Debug)]
pub(super) struct Plan {
    modifiers: ModifierLayout,
    input: Option<InputLayout>,
    rewards: u32,
    skin: u32,
    characters: bool,
    contents: bool,
    predicted: bool,
    cleanup: bool,
    switches: u32,
    allies: Option<u32>,
}

impl Plan {
    pub fn new(branch: &str) -> Option<Self> {
        let modifiers = ModifierLayout::for_branch(branch)?;
        let version = branch.strip_prefix("++Ares-Core+release-")?;
        let characters = !matches!(version, "12.10" | "12.11" | "13.00");
        Some(Self {
            modifiers,
            input: InputLayout::for_branch(branch),
            rewards: match version {
                "11.06" | "11.07" | "11.08" | "11.09" | "11.10" | "11.11" | "12.00" | "12.01"
                | "12.02" | "12.03" => 21,
                _ => 18,
            },
            skin: match version {
                "11.09" | "11.10" | "11.11" => 32,
                "11.06" | "11.07" | "11.08" | "12.00" | "12.01" | "12.02" | "12.03" | "12.04"
                | "12.05" | "12.06" | "12.07" | "12.08" => 31,
                _ => 25,
            },
            characters,
            contents: !matches!(version, "12.10" | "13.00"),
            predicted: !matches!(version, "12.02" | "12.04" | "12.10" | "12.11" | "13.08"),
            cleanup: !matches!(version, "12.10" | "12.11"),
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
        })
    }
}

pub(super) fn property(row: &FieldRecord) -> Option<Route> {
    match row.field_name.as_deref()? {
        "SlotModifiers" => Some(Route::SlotModifiers),
        "MultiContents" => Some(Route::MultiContents),
        "TrackedRewards" => Some(Route::TrackedRewards),
        "AttachmentDataAssetIds" => Some(Route::AttachmentDataAssetIds),
        "AuthActivePredictedForceModules" => Some(Route::PredictedForceModules),
        _ => None,
    }
}

pub(super) fn parameter(row: &FieldRecord) -> Option<Route> {
    match row.field_name.as_deref()? {
        "TriggerVOLineToTeam.AKSwitchArray" => Some(Route::TeamSwitches),
        "TriggerVOLineToAll.AkSwitchArray" => Some(Route::AllSwitches),
        "TriggerVOLineToTeam.SpecificAllies" => Some(Route::SpecificAllies),
        "NetMulticastEnforceEndOfLifeCleanup.ModulesCleanedUpByServer" => Some(Route::ForceCleanup),
        _ => None,
    }
}

fn declares(group: &NetFieldExportGroup, start: u32, fields: &[Signature]) -> bool {
    fields.iter().enumerate().all(|(i, &(name, crc))| {
        group
            .get_field(start + i as u32)
            .is_some_and(|f| f.name == name && f.compatible_checksum == crc)
    })
}

fn words(group: &NetFieldExportGroup, first: u32, checksums: &[u32; 4]) -> bool {
    ["A", "B", "C", "D"]
        .into_iter()
        .zip(checksums)
        .enumerate()
        .all(|(i, (name, &crc))| declares(group, first + i as u32, &[(name, crc)]))
}

fn require(valid: bool) -> Result<(), Error> {
    valid.then_some(()).ok_or(Error::Declaration)
}

fn payload(row: &FieldRecord) -> Result<(&[u8], u32), Error> {
    let raw = row.raw_bits.as_deref().ok_or(decode::Error::Window)?;
    Ok((raw, row.bit_count))
}

fn gun(path: &str) -> bool {
    path.starts_with("/Game/Equippables/Guns/") && path.ends_with("_C") && !path.contains(':')
}

impl Plan {
    pub fn property(
        self,
        cache: &NetGuidCache,
        route: Route,
        row: &FieldRecord,
    ) -> Result<Value, Error> {
        let path = row.group_path.as_ref();
        let group = cache.get_group_by_path(path).ok_or(Error::Declaration)?;
        let h = row.handle;
        let check = |slot, sig: Signature| {
            h == slot && row.compatible_checksum == Some(sig.1) && declares(group, slot, &[sig])
        };
        let (raw, bits) = payload(row)?;
        match route {
            Route::TrackedRewards => {
                require(
                    path == "/Script/ShooterGame.OwnerExclusivePlayerInfo"
                        && check(self.rewards, REWARDS[0])
                        && declares(group, h + 1, &REWARDS[1..]),
                )?;
                Ok(Value::TrackedRewards(decode::tracked_rewards(
                    raw, bits, h,
                )?))
            }
            Route::SlotModifiers => {
                let children: &[Signature] = match self.modifiers {
                    ModifierLayout::Components => &[("SlotModifiers", 92768346)],
                    _ => &[("TargetSlot", 117149320), ("AddedCompatibility", 615017706)],
                };
                require(
                    path == INVENTORY
                        && check(self.modifiers.parent(), ("SlotModifiers", 94312920))
                        && declares(group, h + 1, children),
                )?;
                Ok(Value::SlotModifiers(decode::slot_modifiers(
                    raw,
                    bits,
                    self.modifiers,
                )?))
            }
            Route::MultiContents if self.contents => {
                require(
                    path == MULTI
                        && check(1, ("MultiContents", 3216223256))
                        && declares(group, 2, &[("MultiContents", 31807053)]),
                )?;
                Ok(Value::MultiContents(decode::multi_contents(raw, bits)?))
            }
            Route::AttachmentDataAssetIds if self.characters => {
                require(
                    gun(path)
                        && check(self.skin + 16, ATTACHMENTS)
                        && words(group, h + 1, &ATTACHMENT_WORDS),
                )?;
                Ok(Value::Attachments(decode::attachments(raw, bits, h)?))
            }
            Route::PredictedForceModules if self.predicted => {
                require(
                    path == FORCE && check(2, PREDICTED[0]) && declares(group, 3, &PREDICTED[1..]),
                )?;
                Ok(Value::PredictedForceModule(decode::predicted_force_module(
                    raw,
                    bits,
                    row.actor_net_guid,
                )?))
            }
            _ => Err(Error::Unmeasured),
        }
    }

    /// Verify the live function and parameter group and the exact raw
    /// call. The exported handle alone identifies only the function.
    pub fn input(
        self,
        cache: &NetGuidCache,
        rows: &[FieldRecord],
        parameters: Option<&str>,
        payload: vrf_bitio::BitReader<'_>,
    ) -> Result<Value, Error> {
        let layout = self.input.ok_or(Error::Unmeasured)?;
        require(
            parameters == Some(INPUT_PARAMS)
                && cache.get_group_by_path(CONTROLLER).is_some_and(|group| {
                    group.path == CONTROLLER && declares(group, 0, &[(INPUT_RPC, 1_158_893_449)])
                })
                && cache.get_group_by_path(INPUT_PARAMS).is_some_and(|group| {
                    group.path == INPUT_PARAMS && declares(group, 0, INPUT_FIELDS)
                }),
        )?;
        let bits = payload.bits_remaining();
        let input = layout.decode_rpc(payload)?;
        let (_, data) = input_rows(rows, input.player_id)?;
        // Prefix, two one-byte handle/width pairs, ID and terminator.
        if bits != 1 + 32 + 32 + 8 + u64::from(data.bit_count) {
            return Err(InputError::Framing.into());
        }
        Ok(Value::InputCapture(input))
    }

    pub fn rpc(
        self,
        cache: &NetGuidCache,
        route: Route,
        row: &FieldRecord,
        path: &str,
        h: u32,
    ) -> Result<Value, Error> {
        let cnc = cache
            .get_group_by_path(&row.group_path)
            .ok_or(Error::Declaration)?;
        let group = cache.get_group_by_path(path).ok_or(Error::Declaration)?;
        let function = |slot, sig| row.handle == slot && declares(cnc, slot, &[sig]);
        let check = |slot, signature: &[Signature]| {
            h == slot
                && row.compatible_checksum == Some(signature[0].1)
                && declares(group, slot, signature)
        };
        let (raw, bits) = payload(row)?;
        if route == Route::ForceCleanup {
            if !self.cleanup {
                return Err(Error::Unmeasured);
            }
            require(
                cnc.path == FORCE_CNC
                    && path == CLEANUP
                    && function(2, ("NetMulticastEnforceEndOfLifeCleanup", 2899835460))
                    && check(0, CLEANED),
            )?;
            return Ok(Value::ForceCleanup(decode::force_cleanup(raw, bits)?));
        }
        let team = route != Route::AllSwitches;
        if !team && !self.characters {
            return Err(Error::Unmeasured);
        }
        require(
            (cnc.path.starts_with("/Game/Audio/VOComponent/") || cnc.path == PROTOTYPE)
                && cnc.path.ends_with("_ClassNetCache")
                && if team {
                    path == TEAM && function(2, ("TriggerVOLineToTeam", 2373596187))
                } else {
                    path == ALL && function(1, ("TriggerVOLineToAll", 1677810941))
                },
        )?;
        if route == Route::SpecificAllies {
            require(check(self.allies.ok_or(Error::Unmeasured)?, ALLIES))?;
            return Ok(Value::SpecificAllies(decode::specific_allies(
                raw, bits, h,
            )?));
        }
        let name = if team {
            "AKSwitchArray"
        } else {
            "AkSwitchArray"
        };
        require(check(self.switches, &[(name, 529631908)]) && declares(group, h + 1, SWITCH))?;
        Ok(Value::VoiceSwitches(decode::voice_switches(
            raw, bits, h, team,
        )?))
    }
}

/// These are the chained property checksums for each FGuid's signed A..D
/// members. The same four labels also occur under unrelated parents.
pub(super) struct Asset {
    pub route: Route,
    offset: u32,
    checksums: [u32; 4],
}

const ASSETS: &[Asset] = &[
    Asset {
        route: Route::Skin,
        offset: 0,
        checksums: [2532819111, 2485766016, 2510043805, 2442512846],
    },
    Asset {
        route: Route::SkinLevel,
        offset: 4,
        checksums: [2011439597, 1966745290, 1955584983, 1887840388],
    },
    Asset {
        route: Route::Charm,
        offset: 8,
        checksums: [1821125254, 1850879393, 1877463228, 1810768879],
    },
    Asset {
        route: Route::CharmLevel,
        offset: 12,
        checksums: [1549545052, 1585588603, 1597494374, 1530799925],
    },
    Asset {
        route: Route::Chroma,
        offset: 22,
        checksums: [3254042276, 3274357123, 3265217694, 3331766221],
    },
];

/// The two exported controller parameter rows in call order.
pub(crate) fn input_rows(
    rows: &[FieldRecord],
    id: i32,
) -> Result<(&FieldRecord, &FieldRecord), Error> {
    let [player, data] = rows else {
        return Err(InputError::Framing.into());
    };
    require(
        player.actor_net_guid != 0
            && player.actor_net_guid & 1 == 0
            && player.object_net_guid.is_none()
            && same_source(player, data)
            && rows.iter().zip(INPUT_FIELDS).all(|(row, &(name, crc))| {
                row.group_path.as_ref() == CONTROLLER
                    && row.handle == 0
                    && row.field_name.as_deref().and_then(|s| s.split_once('.'))
                        == Some((INPUT_RPC, name))
                    && row.compatible_checksum == Some(crc)
            }),
    )?;
    if player.bit_count != 32
        || player.value_i64() != Some(i64::from(id))
        || player.raw_bits.as_deref() != Some(id.to_le_bytes().as_slice())
        || !data.value.is_none()
        || data.bit_count % 8 != 0
        || data.raw_bits.as_deref().map(<[u8]>::len) != Some((data.bit_count / 8) as usize)
    {
        return Err(InputError::Framing.into());
    }
    Ok((player, data))
}

fn same_source(first: &FieldRecord, r: &FieldRecord) -> bool {
    r.group_path == first.group_path
        && r.actor_net_guid == first.actor_net_guid
        && r.object_net_guid == first.object_net_guid
        && r.channel_index == first.channel_index
        && r.packet_id == first.packet_id
        && r.time_ms == first.time_ms
}

pub(super) fn asset(fields: &[FieldRecord]) -> Option<(&'static Asset, &[FieldRecord])> {
    let first = fields.first()?;
    if !matches!(first.field_name.as_deref(), Some("A" | "B" | "C" | "D")) {
        return None;
    }
    let crc = first.compatible_checksum?;
    let spec = ASSETS.iter().find(|s| s.checksums.contains(&crc))?;
    let position = spec.checksums.iter().position(|c| *c == crc)?;
    let count = fields
        .iter()
        .zip(&spec.checksums[position..])
        .take_while(|(r, c)| r.compatible_checksum == Some(**c) && same_source(first, r))
        .count();
    Some((spec, &fields[..count]))
}

impl Plan {
    pub fn asset(
        self,
        cache: &NetGuidCache,
        spec: &Asset,
        rows: &[FieldRecord],
    ) -> Result<Value, Error> {
        if rows.len() != 4 {
            return Err(Error::Asset);
        }
        let charm = matches!(spec.route, Route::Charm | Route::CharmLevel);
        if charm && !self.characters {
            return Err(Error::Unmeasured);
        }
        let path = rows[0].group_path.as_ref();
        let group = cache.get_group_by_path(path).ok_or(Error::Declaration)?;
        let first = self.skin + spec.offset;
        require(
            (gun(path)
                || (!charm
                    && path == "/Game/Equippables/Melee/Ability_Melee_Base.Ability_Melee_Base_C"))
                && words(group, first, &spec.checksums),
        )?;
        let mut id = [0; 4];
        for (i, row) in rows.iter().enumerate() {
            require(
                row.handle == first + i as u32
                    && row.field_name.as_deref() == Some(["A", "B", "C", "D"][i]),
            )?;
            let raw = row
                .raw_bits
                .as_deref()
                .filter(|_| row.bit_count == 32)
                .ok_or(Error::Asset)?;
            id[i] = i32::from_le_bytes(raw.try_into().map_err(|_| Error::Asset)?);
        }
        Ok(Value::Asset(AssetId(id)))
    }
}
