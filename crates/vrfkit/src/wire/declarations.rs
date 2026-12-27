//! Group and member signatures for the opt-in companion values. Always
//! consult this pass's live cache, including for explicitly empty arrays.

use super::{
    AbilityTuning, AssetId, EffectError, EffectStop, Error, InputError, MeleeError, Route, Value,
};
use crate::FieldRecord;
use crate::groups::{ARES_INVENTORY, declares};
use vrf_bitio::BitReader;
use vrf_decode::continuous_effects::{Layout as EffectLayout, SnapshotScope};
use vrf_decode::input_event::Layout as InputLayout;
use vrf_decode::replicated::{self as decode, ModifierLayout};
use vrf_schema::{NetFieldExportGroup, NetGuidCache};

mod active;
pub(super) mod armor;
pub(super) mod gameplay;
pub mod health;
pub(super) mod hits;
mod life;
pub(super) mod location;
pub(super) mod notifications;
mod recon;
mod references;
pub(super) mod rift;
mod rounds;
pub(super) mod voice;
mod zoom;

pub(crate) const INPUT_RPC: &str = "ClientReplayReceiveInputEventProcessingCapture";
const CONTROLLER: &str =
    "/Game/Characters/_Core/BaseReplayController.BaseReplayController_C_ClassNetCache";
const INPUT_PARAMS: &str =
    "/Script/ShooterGame.ReplayPlayerController:ClientReplayReceiveInputEventProcessingCapture";
const INPUT_FIELDS: &[Signature] = &[
    ("PlayerID", 2_396_673_102),
    ("InputEventData", 2_690_731_358),
];

pub(crate) const MELEE_RPC: &str = "MulticastHitImpact";
const MELEE: &str = "/Script/ShooterGame.MeleeAttackStateComponent_ClassNetCache";
const MELEE_PARAMS: &str = "/Script/ShooterGame.MeleeAttackStateComponent:MulticastHitImpact";
const MELEE_FIELDS: &[Signature] = &[("HitResult", 39_301_996), ("bWasBackstab", 1_816_745_053)];

pub(crate) const STOP_RPC: &str = "MulticastStopContinuousEffect";
const MANAGER: &str = "/Script/ShooterGame.EffectManagerComponent_ClassNetCache";
const STOP_PARAMS: &str =
    "/Script/ShooterGame.EffectManagerComponent:MulticastStopContinuousEffect";

const TAGS: &str = "NetworkGameplayTagNodeIndex";
const TUNING: &str = "/Script/ShooterGame.AbilityTuningComponent";
const TUNINGS: &[Signature] = &[
    ("ReplicatedAbilityTunings", 1_374_206_702),
    ("AbilityTuningTag", 469_025_759),
    ("Type", 1_038_463_158),
    ("BoolValue", 2_934_329_932),
    ("IntValue", 1_796_445_795),
    ("FloatValue", 2_892_091_147),
    ("ClassValue", 542_250_176),
];
const MULTI: &str = "/Script/ShooterGame.MultiItemSlot";
const FORCE: &str = "/Script/ShooterGame.ForceModuleManagerComponent";
const FORCE_CNC: &str = "/Script/ShooterGame.ForceModuleManagerComponent_ClassNetCache";
const CLEANUP: &str =
    "/Script/ShooterGame.ForceModuleManagerComponent:NetMulticastEnforceEndOfLifeCleanup";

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

#[derive(Clone, Copy, Debug)]
pub(super) struct Plan {
    modifiers: ModifierLayout,
    selection: decode::SelectionLayout,
    rounds: vrf_decode::structs::RoundResultLayout,
    recon: Option<decode::RevealLayout>,
    references: references::Layout,
    pub(super) rift: bool,
    zoom: zoom::Layout,
    input: Option<InputLayout>,
    effects: EffectLayout,
    pub(super) gameplay: gameplay::Layout,
    pub(super) health: health::Layout,
    pub(super) hits: hits::Layout,
    life: life::Layout,
    empty_vectors_without_children: bool,
    rewards: u32,
    skin: u32,
    characters: bool,
    janus: bool,
    tunings: bool,
    bomb_tick: bool,
    contents: bool,
    predicted: bool,
    cleanup: bool,
    voice: voice::Layout,
}

impl Plan {
    pub fn new(branch: &str) -> Option<Self> {
        let modifiers = ModifierLayout::for_branch(branch)?;
        let version = branch.strip_prefix("++Ares-Core+release-")?;
        let characters = !matches!(version, "12.10" | "12.11" | "13.00");
        Some(Self {
            modifiers,
            selection: decode::SelectionLayout::for_branch(branch)?,
            rounds: vrf_decode::structs::RoundResultLayout::for_branch(branch)?,
            recon: decode::RevealLayout::for_branch(branch),
            references: references::Layout::new(version),
            rift: rift::measured(version),
            zoom: zoom::Layout::new(version),
            input: InputLayout::for_branch(branch),
            effects: EffectLayout::for_branch(branch)?,
            gameplay: gameplay::Layout::new(version, characters),
            health: health::Layout::new(branch, version),
            hits: hits::Layout::new(version),
            life: life::Layout::new(branch, version),
            empty_vectors_without_children: matches!(
                version,
                "13.01" | "13.02" | "13.04" | "13.05"
            ),
            rewards: reward_slot(version),
            skin: match version {
                "11.09" | "11.10" | "11.11" => 32,
                "11.06" | "11.07" | "11.08" | "12.00" | "12.01" | "12.02" | "12.03" | "12.04"
                | "12.05" | "12.06" | "12.07" | "12.08" => 31,
                _ => 25,
            },
            characters,
            janus: version.starts_with("11.")
                || matches!(
                    version,
                    "12.00" | "12.01" | "12.02" | "12.03" | "12.04" | "12.05" | "12.06"
                ),
            bomb_tick: version != "13.09",
            tunings: matches!(
                version,
                "12.09"
                    | "12.11"
                    | "13.01"
                    | "13.02"
                    | "13.04"
                    | "13.05"
                    | "13.06"
                    | "13.08"
                    | "13.09"
                    | "13.10"
                    | "13.11"
                    | "china-13.11"
            ),
            contents: !matches!(version, "12.10" | "13.00"),
            predicted: !matches!(version, "12.02" | "12.04" | "12.10" | "12.11" | "13.08"),
            cleanup: !matches!(version, "12.10" | "12.11"),
            voice: voice::Layout::new(version),
        })
    }
}

pub(super) fn reward_slot(version: &str) -> u32 {
    match version {
        "11.06" | "11.07" | "11.08" | "11.09" | "11.10" | "11.11" | "12.00" | "12.01" | "12.02"
        | "12.03" => 21,
        _ => 18,
    }
}

pub(super) fn property(row: &FieldRecord) -> Option<Route> {
    match row.field_name.as_deref()? {
        "TransitionState" => Some(Route::ZoomTransition),
        "CooldownOption" => Some(Route::ZoomCooldown),
        "SlotModifiers" => Some(Route::SlotModifiers),
        "MultiContents" => Some(Route::MultiContents),
        "TrackedRewards" => Some(Route::TrackedRewards),
        "ReplicatedAbilityTunings" => Some(Route::AbilityTunings),
        "ServerActiveEffects" => Some(Route::ActiveEffects),
        "ActiveBlinds" => Some(Route::ActiveBlinds),
        "SelectedV2" => Some(Route::SelectedV2),
        "RoundResults" => Some(Route::RoundResults),
        "Actors" if row.group_path.as_ref() == references::CONTEXT => Some(Route::ActorList),
        "RequestedIgnoreActors" => Some(Route::RequestedIgnoreActors),
        "DebuffRevealedCharacters" => Some(Route::DebuffRevealedCharacters),
        "DebuffRevealedActors" => Some(Route::DebuffRevealedActors),
        "LastRevealSource" => Some(Route::LastRevealSource),
        "RiftReplenishTimesWithCD" => Some(Route::RiftReplenishTimes),
        "EntranceResults" => Some(Route::EntranceResults),
        "ExitResults" => Some(Route::ExitResults),
        "AttachmentDataAssetIds" => Some(Route::AttachmentDataAssetIds),
        "AuthActivePredictedForceModules" => Some(Route::PredictedForceModules),
        _ => None,
    }
}

pub(super) fn parameter(row: &FieldRecord) -> Option<Route> {
    match row.field_name.as_deref()? {
        "TriggerVOLineToTeam.Event" | "TriggerVOLineToAll.Event" => Some(Route::VoiceEvent),
        "TriggerVOLineToTeam.Priority" | "TriggerVOLineToAll.Priority" => {
            Some(Route::VoicePriority)
        }
        "TriggerVOLineToTeam.AKSwitchArray" => Some(Route::TeamSwitches),
        "TriggerVOLineToAll.AkSwitchArray" => Some(Route::AllSwitches),
        "TriggerVOLineToTeam.SpecificAllies" => Some(Route::SpecificAllies),
        "NetMulticastEnforceEndOfLifeCleanup.ModulesCleanedUpByServer" => Some(Route::ForceCleanup),
        name => life::parameter(name),
    }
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

fn call_group<'a>(
    cache: &'a NetGuidCache,
    parameters: Option<&str>,
    path: &str,
    slot: u32,
    function: Signature,
    expected: &str,
) -> Result<&'a NetFieldExportGroup, Error> {
    require(
        parameters == Some(expected)
            && cache
                .get_group_by_path(path)
                .is_some_and(|group| group.path == path && declares(group, slot, &[function])),
    )?;
    cache
        .get_group_by_path(expected)
        .filter(|group| group.path == expected)
        .ok_or(Error::Declaration)
}

fn argument(
    first: &FieldRecord,
    row: &FieldRecord,
    handle: u32,
    function: &str,
    signature: Signature,
) -> bool {
    same_source(first, row) && row.handle == handle && matches_parameter(row, function, signature)
}

// Compare without allocating another unaligned copy of a potentially
// large array. The last byte of a retained child is always zero padded.
pub(crate) fn matches_payload(mut body: BitReader<'_>, raw: &[u8], bits: u32) -> bool {
    if body.bits_remaining() != u64::from(bits) || raw.len() != (bits as usize).div_ceil(8) {
        return false;
    }
    let mut buf = [0u8; 256];
    raw.chunks(buf.len()).all(|part| {
        let n = body.bits_remaining().min(part.len() as u64 * 8);
        body.copy_bits_to(&mut buf, n).is_ok() && &buf[..part.len()] == part
    })
}

fn matches_call(payload: BitReader<'_>, rows: &[FieldRecord]) -> bool {
    matches_from(payload, rows, 0)
}

// Some calls omit the leading default-valued arguments.
fn matches_from(payload: BitReader<'_>, rows: &[FieldRecord], first: u32) -> bool {
    matches_arguments(payload, (first..).zip(rows))
}

fn matches_arguments<'a>(
    mut payload: BitReader<'_>,
    args: impl IntoIterator<Item = (u32, &'a FieldRecord)>,
) -> bool {
    if payload.read_bit() != Ok(false) {
        return false;
    }
    for (h, row) in args {
        let Some(raw) = row.raw_bits.as_deref() else {
            return false;
        };
        if payload.read_minimal_int_packed() != Ok(Some(h + 1))
            || payload.read_minimal_int_packed() != Ok(Some(row.bit_count))
            || !payload
                .sub_reader(row.bit_count.into())
                .is_ok_and(|p| matches_payload(p, raw, row.bit_count))
        {
            return false;
        }
    }
    payload.read_u8() == Ok(0) && payload.at_end()
}

fn matches_parameter(row: &FieldRecord, function: &str, (name, crc): Signature) -> bool {
    row.field_name.as_deref().and_then(|s| s.split_once('.')) == Some((function, name))
        && row.compatible_checksum == Some(crc)
}

fn payload(row: &FieldRecord) -> Result<(&[u8], u32), Error> {
    let raw = row.raw_bits.as_deref().ok_or(decode::Error::Window)?;
    Ok((raw, row.bit_count))
}

/// One fully occupied, zero-padded code of the declared width. A typed
/// projection of this field, if present, must match the original value.
pub(super) fn code(row: &FieldRecord, width: u32) -> Result<u8, Error> {
    match row.raw_bits.as_deref() {
        Some([value])
            if row.bit_count == width
                && u32::from(*value) < 1 << width
                && (row.value.is_none() || row.value_i64() == Some(i64::from(*value))) =>
        {
            Ok(*value)
        }
        _ => Err(Error::Code),
    }
}

pub(super) fn gun(path: &str) -> bool {
    path.starts_with("/Game/Equippables/Guns/") && path.ends_with("_C") && !path.contains(':')
}

impl Plan {
    pub fn property(
        self,
        cache: &NetGuidCache,
        route: Route,
        row: &FieldRecord,
        scope: SnapshotScope,
    ) -> Result<Value, Error> {
        if matches!(route, Route::ZoomTransition | Route::ZoomCooldown) {
            return self.zoom.read(cache, row, route, scope);
        }
        let path = row.group_path.as_ref();
        let group = cache.get_group_by_path(path).ok_or(Error::Declaration)?;
        let h = row.handle;
        let check = |slot, sig: Signature| {
            h == slot && row.compatible_checksum == Some(sig.1) && declares(group, slot, &[sig])
        };
        let (raw, bits) = payload(row)?;
        match route {
            Route::EntranceResults | Route::ExitResults => {
                self.hits.property(cache, group, row, route, scope, raw)
            }
            Route::AbilityTunings if self.tunings => {
                require(
                    row.actor_net_guid & 1 == 0
                        && row.value.is_none()
                        && source_component(cache, row, TUNING, |name| name == "AbilityTuning")
                        && check(2, TUNINGS[0])
                        && declares(group, 3, &TUNINGS[1..]),
                )?;
                tunings(cache, raw, bits)
            }
            Route::ActorList | Route::RequestedIgnoreActors if self.characters => {
                self.references.decode(cache, group, row, scope, raw)
            }
            Route::DebuffRevealedCharacters
            | Route::DebuffRevealedActors
            | Route::LastRevealSource => recon::decode(
                self.recon.ok_or(Error::Unmeasured)?,
                cache,
                group,
                row,
                scope,
                raw,
            ),
            Route::RiftReplenishTimes if self.rift => rift::property(cache, group, row, scope, raw),
            Route::ActiveEffects => {
                require(check(2, ("ServerActiveEffects", 3_301_618_856)))?;
                active::snapshot(self, scope, cache, group, row, raw)
            }
            Route::RoundResults => {
                require(check(self.rounds.parent(), ("RoundResults", 1_690_573_007)))?;
                rounds::decode(self.rounds, cache, group, row, raw)
            }
            Route::SelectedV2 => {
                require(check(2, ("SelectedV2", 4_218_721_055)))?;
                selection(self.selection, cache, group, row, raw)
            }
            Route::ActiveBlinds if self.characters => {
                require(check(2, ("ActiveBlinds", 3_853_965_310)))?;
                active::blinds(self, cache, group, row, raw)
            }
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
                    path == ARES_INVENTORY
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
        let group = call_group(
            cache,
            parameters,
            CONTROLLER,
            0,
            (INPUT_RPC, 1_158_893_449),
            INPUT_PARAMS,
        )?;
        require(declares(group, 0, INPUT_FIELDS))?;
        let bits = payload.bits_remaining();
        let input = layout.decode_rpc(payload)?;
        let (_, data) = input_rows(rows, input.player_id)?;
        // Prefix, two one-byte handle/width pairs, ID and terminator.
        if bits != 1 + 32 + 32 + 8 + u64::from(data.bit_count) {
            return Err(InputError::Framing.into());
        }
        Ok(Value::InputCapture(input))
    }

    pub fn melee(
        self,
        cache: &NetGuidCache,
        rows: &[FieldRecord],
        parameters: Option<&str>,
        payload: vrf_bitio::BitReader<'_>,
    ) -> Result<Value, Error> {
        if !self.characters {
            return Err(Error::Unmeasured);
        }
        let group = call_group(
            cache,
            parameters,
            MELEE,
            1,
            (MELEE_RPC, 1_443_370_584),
            MELEE_PARAMS,
        )?;
        let impact = vrf_decode::melee::decode_rpc(payload.clone())?;
        let first = rows.first().ok_or(MeleeError::Framing)?;
        let optional = impact.was_backstab.is_some();
        let members = &MELEE_FIELDS[..1 + usize::from(optional)];
        require(
            first.actor_net_guid & 1 == 0
                && source_component(cache, first, MELEE, |name| {
                    matches!(
                        name.strip_prefix("MeleeAttackState"),
                        Some("_Alt" | "1" | "2" | "3" | "4" | "5")
                    )
                })
                && declares(group, 0, members)
                && rows.len() == members.len()
                && rows
                    .iter()
                    .zip(members)
                    .all(|(row, &sig)| argument(first, row, 1, MELEE_RPC, sig)),
        )?;
        if !first.value.is_none()
            || rows
                .get(1)
                .is_some_and(|r| r.value_bool() != impact.was_backstab)
            || !matches_call(payload, rows)
        {
            return Err(MeleeError::Framing.into());
        }
        require(hits::references(cache, &impact.hit))?;
        Ok(Value::MeleeImpact(Box::new(impact)))
    }

    pub fn stop(
        self,
        cache: &NetGuidCache,
        rows: &[FieldRecord],
        parameters: Option<&str>,
        payload: vrf_bitio::BitReader<'_>,
    ) -> Result<Value, Error> {
        let group = call_group(
            cache,
            parameters,
            MANAGER,
            2,
            (STOP_RPC, 3_464_519_559),
            STOP_PARAMS,
        )?;
        let stop = self.effects.decode_stop(payload)?;
        let first = rows.first().ok_or(EffectError::Framing)?;
        require(source_component(cache, first, MANAGER, |name| {
            name == "EffectManager"
        }))?;
        check_stop_members(group, self.effects.source_first(), first, rows, stop)?;
        Ok(Value::EffectStop(stop))
    }

    pub fn rpc(
        self,
        cache: &NetGuidCache,
        route: Route,
        row: &FieldRecord,
        path: &str,
        h: u32,
    ) -> Result<Value, Error> {
        if route.is_life_notification() {
            return self.life.decode(cache, route, row, path, h);
        }
        if route != Route::ForceCleanup {
            return self.voice(cache, route, row, path, h);
        }
        if !self.cleanup {
            return Err(Error::Unmeasured);
        }
        let group = call_group(
            cache,
            Some(path),
            FORCE_CNC,
            2,
            ("NetMulticastEnforceEndOfLifeCleanup", 2899835460),
            CLEANUP,
        )?;
        require(
            row.group_path.as_ref() == FORCE_CNC
                && row.handle == 2
                && h == 0
                && row.compatible_checksum == Some(CLEANED[0].1)
                && declares(group, 0, CLEANED),
        )?;
        let (raw, bits) = payload(row)?;
        Ok(Value::ForceCleanup(decode::force_cleanup(raw, bits)?))
    }
}

/// A component reference belongs to the declaring actor in this pass.
fn source_component(
    cache: &NetGuidCache,
    row: &FieldRecord,
    group: &str,
    name: impl FnOnce(&str) -> bool,
) -> bool {
    row.group_path.as_ref() == group && owned_component(cache, row, name)
}

fn owned_component(
    cache: &NetGuidCache,
    row: &FieldRecord,
    name: impl FnOnce(&str) -> bool,
) -> bool {
    let actor = row.actor_net_guid;
    let Some(component) = row.object_net_guid else {
        return false;
    };
    actor != 0
        && component != 0
        && component != actor
        && (actor ^ component) & 1 == 0
        && cache.get_path_by_guid(component).is_some_and(name)
        && cache.get_outer_guid(component).map(|g| g.0) == Some(actor)
}

fn game_class(cache: &NetGuidCache, guid: u32) -> bool {
    let Some(class) = cache
        .get_path_by_guid(guid)
        .and_then(|name| name.strip_suffix("_C"))
    else {
        return false;
    };
    let Some(parent) = cache.get_outer_guid(guid) else {
        return false;
    };
    !class.is_empty()
        && parent.0 & 1 == 1
        && cache.get_outer_guid(parent.0).is_none()
        && cache.get_path_by_guid(parent.0).is_some_and(|path| {
            path.starts_with("/Game/")
                && path
                    .rsplit('/')
                    .next()
                    .is_some_and(|base| base.eq_ignore_ascii_case(class))
        })
}

fn tag_name(group: &NetFieldExportGroup, index: u32) -> Result<&str, Error> {
    let tag = group.get_field(index).ok_or(Error::Declaration)?;
    require(group.path == TAGS && tag.compatible_checksum == 0)?;
    Ok(&tag.name)
}

fn tunings(cache: &NetGuidCache, raw: &[u8], bits: u32) -> Result<Value, Error> {
    let table = cache.get_group_by_path(TAGS).ok_or(Error::Declaration)?;
    let items = decode::ability_tunings(raw, bits)?;
    let mut result = Vec::with_capacity(items.len());
    for values in items {
        let name = tag_name(table, values.tag_index)?;
        require(
            name.len() <= 256
                && name.starts_with("AbilityTuning.")
                && name.split('.').all(|part| {
                    !part.is_empty() && part.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
                })
                && !result
                    .iter()
                    .any(|item: &AbilityTuning| item.tag_name == name),
        )?;
        let guid = values.class_net_guid;
        let class_package = if guid == 0 {
            None
        } else {
            require(game_class(cache, guid))?;
            cache.get_outer_path_arc(guid)
        };
        result.push(AbilityTuning {
            tag_name: name.into(),
            values,
            class_package,
        });
    }
    Ok(Value::AbilityTunings(result))
}

fn selection(
    layout: decode::SelectionLayout,
    cache: &NetGuidCache,
    group: &NetFieldExportGroup,
    row: &FieldRecord,
    raw: &[u8],
) -> Result<Value, Error> {
    const PATH: &str = "/Script/ShooterGame.PersonalizationComponent";
    const MEMBERS: &[Signature] = &[
        ("EquippableDataAsset", 1_793_937_854),
        ("EquippableSkinDataAsset", 3_765_038_216),
        ("EquippableSkinLevelDataAsset", 603_923_741),
        ("EquippableSkinChromaDataAsset", 3_166_589_204),
        ("EquippableCharmDataAsset", 3_345_806_642),
        ("EquippableCharmLevelDataAsset", 1_087_985_310),
        ("A", 3_055_317_389),
        ("B", 3_032_643_242),
        ("C", 3_044_510_647),
        ("D", 2_977_855_716),
    ];
    const ATTACHED: &[Signature] = &[
        ("EquippableAttachments", 3_137_596_882),
        ("SocketAsset", 3_666_994_016),
        ("AttachmentAsset", 856_446_005),
    ];
    require(
        row.actor_net_guid & 1 == 0
            && row.value.is_none()
            && source_component(cache, row, PATH, |name| name == "PersonalizationComponent")
            && declares(group, 3, MEMBERS)
            && (layout != decode::SelectionLayout::WithMappings
                || declares(group, 13, &[("DynamicMappings", 149_045_687)]))
            && declares(group, u32::from(layout.attachments()), ATTACHED),
    )?;
    let items = layout.decode(raw, row.bit_count)?;
    require(items.iter().flat_map(|item| item.references()).all(|id| {
        cache
            .get_path_by_guid(id)
            .is_some_and(|name| !name.is_empty())
    }))?;
    Ok(Value::SelectedV2(items))
}

fn physical_material(cache: &NetGuidCache, guid: u32) -> bool {
    let Some(package) = cache.get_outer_path(guid) else {
        return false;
    };
    let Some((path, name)) = package.rsplit_once('/') else {
        return false;
    };
    cache.get_path_by_guid(guid) == Some(name)
        && match path {
            "/Game/Environment/PhysicalMaterials" => name.starts_with("M_"),
            "/Engine/EngineMaterials" => {
                matches!(name, "DefaultPhysicalMaterial" | "PhysMat_Rubber")
            }
            "/Game/Materials" => name == "SoundBlocker_Pys_Mat",
            _ => false,
        }
}

const STOP_ID: Signature = ("EffectID", 2_340_855_891);
const STOP_SOURCE: Signature = ("SourceID", 3_091_751_246);
const STOP_LOCAL: Signature = ("bLocalEffect", 3_706_366_729);
const STOP_TRANSIENT: Signature = ("bTransient", 2_114_604_817);
const STOP_CLOCK: Signature = ("StopMovementTime", 244_888_268);

fn check_stop_members(
    group: &NetFieldExportGroup,
    source_first: bool,
    first: &FieldRecord,
    rows: &[FieldRecord],
    stop: EffectStop,
) -> Result<(), Error> {
    // Check each transmitted member, including the optional slots only
    // when present. Early calls can precede a later slot's declaration.
    let mut iter = rows.iter();
    let mut member = |slot, sig: Signature, bits| {
        let row = iter.next().ok_or(EffectError::Framing)?;
        require(argument(first, row, 2, STOP_RPC, sig) && declares(group, slot, &[sig]))?;
        if row.bit_count != bits {
            return Err(EffectError::Framing.into());
        }
        Ok::<_, Error>(row)
    };
    let width = stop.source_id.bit_count();
    let (id, source) = if source_first {
        let source = member(0, STOP_SOURCE, width)?;
        (member(1, STOP_ID, 64)?, source)
    } else {
        (member(0, STOP_ID, 64)?, member(1, STOP_SOURCE, width)?)
    };
    let local = member(2, STOP_LOCAL, 1)?;
    let transient = member(3, STOP_TRANSIENT, 1)?;
    if id.value_i64() != Some(stop.effect_id)
        || source.value_str() != Some(stop.source_id.as_str())
        || local.value_bool() != Some(stop.local)
        || transient.value_bool() != Some(stop.transient)
    {
        return Err(EffectError::Value.into());
    }
    if let Some(code) = stop.stop_effect_type {
        let row = member(5, ("StopEffectType", 2_591_136_279), 2)?;
        if row.raw_bits.as_deref() != Some(&[code][..])
            || (!row.value.is_none() && row.value_i64() != Some(i64::from(code)))
        {
            return Err(EffectError::Value.into());
        }
    }
    if let Some(clock) = stop.stop_movement_time {
        let row = member(6, STOP_CLOCK, 32)?;
        if row.value_f64().map(f64::to_bits) != Some(f64::from(clock).to_bits()) {
            return Err(EffectError::Value.into());
        }
    }
    if iter.next().is_some() {
        return Err(EffectError::Framing.into());
    }
    Ok(())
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
            && player.group_path.as_ref() == CONTROLLER
            && rows
                .iter()
                .zip(INPUT_FIELDS)
                .all(|(row, &sig)| argument(player, row, 0, INPUT_RPC, sig)),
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
