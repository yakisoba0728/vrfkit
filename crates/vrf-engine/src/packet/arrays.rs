#![forbid(unsafe_code)]

//! Route a declared parent to at most one expansion. The caller always keeps
//! the parent. A route can attach child rows or just record a refusal.

mod blobs;
mod framing;
mod leaves;
mod measured;
mod objects;
mod rules;

pub(super) use framing::preflight;
pub(super) use leaves::{scalar, vector};

use super::{DecodeStats, Decoder, Field};
use smallvec::SmallVec;
use vrf_base::BitSpan;
use vrf_data::{Catalog, DeclarationKey, DeclarationKind, arrays::ArrayRoute};
use vrf_decode::{FlattenedField, StructArrayDecoder, canonical_group};
use vrf_records::{FieldValue, NetFieldExportGroup as Group, Registry};

#[derive(Clone, Copy)]
pub(super) enum Expansion {
    Rounds,
    Ability,
    Route(ArrayRoute),
    Multi,
    Results,
    Economy,
    Info,
}

impl Expansion {
    pub fn select(
        catalog: Catalog,
        group: &str,
        handle: u32,
        name: &str,
        crc: Option<u32>,
    ) -> Option<Self> {
        const GAME: &str = "/Game/GameModes/Bomb/BombGameState.BombGameState_C";
        let canonical = canonical_group(group);
        let class = || {
            if canonical.contains(':') {
                return "";
            }
            let leaf = canonical.rsplit('.').next().unwrap_or_default();
            leaf.strip_suffix("_C").unwrap_or(leaf)
        };
        Some(match (canonical, name) {
            (GAME, "RoundResults") => Self::Results,
            (GAME, "TeamEconomy") => Self::Economy,
            ("/Script/ShooterGame.OwnerExclusivePlayerInfo", "RoundInfos") => Self::Info,
            ("/Script/ShooterGame.MultiItemSlot", "MultiContents") => Self::Multi,
            (_, "Rounds")
                if class() == "CombatReportComponent"
                    || class().ends_with("_CombatReportComponent") =>
            {
                Self::Rounds
            }
            (_, "AbilityCastsThisRound") if class() == "Comp_AbilityStatisticsReplicator" => {
                Self::Ability
            }
            _ => {
                let key =
                    DeclarationKey::new(group, name, handle, crc?, DeclarationKind::Property)?;
                Self::Route(catalog.expansion(key)?)
            }
        })
    }
}

#[derive(Default)]
pub(super) struct Scratch {
    pub outer: StructArrayDecoder,
    nested: StructArrayDecoder,
    leaves: Vec<Option<leaves::Leaf>>,
    generation: (u64, u64),
    packed: Vec<u8>,
}

type Slots<'a> = SmallVec<[Option<&'a str>; 128]>;

fn slots(group: Option<&Group>) -> Slots<'_> {
    let Some(group) = group else {
        return Slots::new();
    };
    group
        .fields
        .iter()
        .map(|entry| entry.as_ref().map(|d| d.name.as_str()))
        .collect()
}

fn declares(group: &Group, slot: u32, name: &str, crc: u32) -> bool {
    group
        .get_field(slot)
        .is_some_and(|d| d.name == name && d.compatible_checksum == crc)
}

impl Decoder<'_> {
    /// Count-only array decoders need a packed parent only during the call.
    /// Reuse an unaligned copy and always pass the exact zero-padded extent.
    pub(super) fn with_array_bytes(
        &mut self,
        payload: BitSpan<'_>,
        walk: impl FnOnce(&mut Self, &[u8]),
    ) {
        if payload.is_empty() {
            return;
        }
        if let Some(bytes) = payload.as_bytes() {
            return walk(self, bytes);
        }
        let mut bytes = std::mem::take(&mut self.arrays.packed);
        let n = payload.byte_len();
        if bytes.len() < n {
            bytes.resize(n, 0);
        }
        payload.copy_to(&mut bytes[..n]).expect("packed extent");
        walk(self, &bytes[..n]);
        if bytes.capacity() <= 64 << 10 {
            self.arrays.packed = bytes;
        }
    }

    pub(super) fn array_walk<T>(&mut self, walk: impl FnOnce(&mut Self, &mut Scratch) -> T) -> T {
        let mut storage = std::mem::take(&mut self.arrays);
        let result = walk(self, &mut storage);
        storage.outer.trim();
        storage.nested.trim();
        if storage.leaves.capacity() > 2048 {
            storage.leaves = Vec::new();
        }
        self.arrays = storage;
        result
    }

    pub(super) fn child(
        &mut self,
        handle: u32,
        name: &[&str],
        leaf: &FlattenedField,
        value: FieldValue,
    ) {
        self.emit(|names| Field {
            handle,
            name: Some(names.join(name)),
            bits: leaf.bit_count,
            raw: Some(leaf.raw_bits.clone()),
            value,
            ..Field::default()
        });
    }

    pub(super) fn expand(
        &mut self,
        registry: &Registry,
        expansion: Expansion,
        handle: u32,
        parent: &str,
        raw: &[u8],
        bits: u32,
    ) {
        let group = self.binding.index.map(|i| &registry.groups()[i]);
        match expansion {
            Expansion::Multi => self.multi(raw, bits),
            Expansion::Info | Expansion::Results | Expansion::Economy => {
                self.struct_rows(group, expansion, parent, raw, bits);
            }
            _ => self.array_walk(|sink, storage| {
                storage.generation = registry.declaration_generation();
                sink.flattened(storage, group, expansion, (handle, parent), (raw, bits));
            }),
        }
    }
}

impl DecodeStats {
    fn children(&mut self, route: ArrayRoute, n: u64) {
        use ArrayRoute::*;
        let counter = match route {
            AllPlayersObfuscatedPlayerInformation => &mut self.route_children_player_information,
            TrackedRewards => &mut self.route_children_tracked_rewards,
            SelectedV2 => &mut self.route_children_selected_v2,
            KillData => &mut self.route_children_kill_data,
            ServerActiveEffects => &mut self.route_children_server_active_effects,
            RequestedIgnoreActors => &mut self.route_children_requested_ignore_actors,
            ActiveBlinds => &mut self.route_children_active_blinds,
            NetworkedProjectilePath => &mut self.route_children_projectile_path,
            FocusProjectiles => &mut self.route_children_focus_projectiles,
            VisibleCharacterOverrides => &mut self.route_children_visible_character_overrides,
            AuthUsingCharacters => &mut self.route_children_auth_using_characters,
            SpawnedAttributes => &mut self.route_children_spawned_attributes,
            SpottedCharactersOnDeath => &mut self.route_children_spotted_characters,
            AbilityEffectLocations => &mut self.route_children_ability_effect_locations,
            ActorListActors => &mut self.route_children_actor_list_actors,
            PlayspaceAuthPlayspaces => &mut self.route_children_playspace_auth_playspaces,
            AttachChildren => &mut self.route_children_attach_children,
            AttachmentDataAssets => &mut self.route_children_attachment_data_assets,
        };
        *counter += n;
    }
}
