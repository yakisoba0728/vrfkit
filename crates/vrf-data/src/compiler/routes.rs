//! Specializations outside the TSV registry. Intern a small set of distinct
//! layouts and store one index for each (route, build, stream) combination.

mod combat;
mod effects;
mod equipment;
mod events;
mod world;

use super::{Strings, intern_slice};
use crate::key::{DeclarationKey, DeclarationKind, DeclarationKind::*};
use crate::route_facts::{Group, Group::*, Route, Route::*};
use crate::versions::{BuildId, Scope, VERSIONS};
use std::fmt::Write;

type Signature = (&'static str, u32);

#[derive(Clone, Copy)]
struct Context {
    build: BuildId,
    version: &'static str,
    main: bool,
    characters: bool,
}

impl Context {
    fn new(build: BuildId, scope: Scope) -> Self {
        let version = build.version();
        Self {
            build,
            version,
            main: scope == Scope::Main,
            characters: build.characters(),
        }
    }
}

#[derive(PartialEq)]
struct Evidence {
    group: Group,
    kind: DeclarationKind,
    handle: u32,
    signature: Signature,
    spelling: Option<(&'static str, u32)>,
    alternative: u8,
}

#[derive(Default, PartialEq)]
struct Plan {
    profile: &'static str,
    required: Vec<Evidence>,
    watch: Vec<Evidence>,
    groups: Vec<(&'static str, Option<u32>, &'static [u32])>,
    choice: u8,
}

impl Plan {
    fn named(profile: &'static str) -> Self {
        Self {
            profile,
            ..Self::default()
        }
    }

    fn group(&mut self, group: Group, slots: Option<u32>, holes: &'static [u32]) {
        let Exact(path) = group else {
            panic!("group constraint needs an exact class")
        };
        assert!(slots.is_some() || !holes.is_empty());
        assert!(holes.windows(2).all(|pair| pair[0] < pair[1]));
        assert!(holes.iter().all(|&h| slots.is_none_or(|s| h < s)));
        assert!(self.groups.iter().all(|g| g.0 != path));
        self.groups.push((path, slots, holes));
    }

    fn add(
        &mut self,
        group: Group,
        kind: DeclarationKind,
        start: u32,
        fields: &[Signature],
        watch: bool,
    ) {
        for (i, &signature) in fields.iter().enumerate() {
            let handle = start + i as u32;
            let (name, crc) = signature;
            let path = match group {
                Exact(s) => s,
                _ => "family",
            };
            assert!(DeclarationKey::new(path, name, handle, crc, kind).is_some());
            let alternative = self.choice;
            let entry = Evidence {
                group,
                kind,
                handle,
                signature,
                alternative,
                spelling: None,
            };
            assert!(!self.required.contains(&entry) && !self.watch.contains(&entry));
            if watch {
                self.watch.push(entry);
            } else {
                self.required.push(entry);
            }
        }
    }

    fn field(&mut self, group: Group, kind: DeclarationKind, handle: u32, sig: Signature) {
        self.add(group, kind, handle, &[sig], false);
    }

    fn generated(
        &mut self,
        group: Group,
        handle: u32,
        sig: Signature,
        ty: &'static str,
        direct: u32,
    ) {
        assert!(sig.0.ends_with('*'));
        self.field(group, Member, handle, sig);
        self.required.last_mut().unwrap().spelling = Some((ty, direct));
    }

    fn fields(&mut self, group: Group, kind: DeclarationKind, start: u32, fields: &[Signature]) {
        self.add(group, kind, start, fields, false);
    }

    fn watch(&mut self, group: Group, kind: DeclarationKind, start: u32, fields: &[Signature]) {
        self.add(group, kind, start, fields, true);
    }

    fn array(&mut self, group: Group, kind: DeclarationKind, handle: u32, fields: &[Signature]) {
        self.field(group, kind, handle, fields[0]);
        self.fields(group, Member, handle + 1, &fields[1..]);
    }
}

const BOMB: &str = "/Game/GameModes/Bomb/BombGameState.BombGameState_C";
const SWIFT: &str = "/Game/GameModes/_Development/Swiftplay_EndOfRoundCredits/Swiftplay_EoRCredits_GameState.Swiftplay_EoRCredits_GameState_C";
const BOMB_CNC: Group = Exact("/Game/GameModes/Bomb/BombGameState.BombGameState_C_ClassNetCache");
const SWIFT_CNC: Group = Exact(
    "/Game/GameModes/_Development/Swiftplay_EndOfRoundCredits/Swiftplay_EoRCredits_GameState.Swiftplay_EoRCredits_GameState_C_ClassNetCache",
);

fn plan(route: Route, ctx: Context) -> Option<Plan> {
    if !ctx.main
        && matches!(
            route,
            InputCapture
                | MeleeImpact
                | EffectStop
                | HaloAction
                | BombBeep
                | VoiceEvent
                | VoicePriority
                | DamageBase
                | DamagePoint
                | Heal
                | OverhealDecay
                | SectionLifeChange
                | TripWire
                | EntranceResults
                | ExitResults
                | RequestedIgnoreActors
                | TemporaryDeathBase
                | TemporaryDeathPoint
                | DownedBase
                | DownedPoint
                | RiftStartTimer
                | ArmorClearOwner
                | ArmorSetOwner
                | ArmorSetLife
                | LocationPlay
                | LocationStop
                | ResetForRespawn
                | Resurrect
                | DeclaredRpc
        )
    {
        return None;
    }
    if !ctx.characters
        && matches!(
            route,
            AttachmentDataAssetIds
                | Charm
                | CharmLevel
                | AllSwitches
                | MeleeImpact
                | HaloAction
                | BombBeep
                | ZoomTransition
                | ActiveBlinds
                | ActorList
                | RequestedIgnoreActors
                | ArmorClearOwner
                | ArmorSetOwner
                | ArmorSetLife
                | Resurrect
                | DamageBase
                | DamagePoint
                | Heal
                | OverhealDecay
        )
    {
        return None;
    }
    match route {
        SlotModifiers
        | MultiContents
        | AttachmentDataAssetIds
        | PredictedForceModules
        | ForceCleanup
        | Skin
        | SkinLevel
        | Charm
        | CharmLevel
        | Chroma
        | TrackedRewards
        | AbilityTunings
        | ZoomTransition
        | ZoomCooldown
        | SelectedV2 => equipment::plan(route, ctx),
        InputCapture | MeleeImpact | HaloAction | BombBeep | TeamSwitches | AllSwitches
        | SpecificAllies | VoiceEvent | VoicePriority | ResetForRespawn | Resurrect => {
            events::plan(route, ctx)
        }
        ActiveEffects | EffectStop | ActiveBlinds | GameplayEffects | LocationPlay
        | LocationStop => effects::plan(route, ctx),
        DamageBase | DamagePoint | Heal | OverhealDecay | SectionLifeChange
        | TemporaryDeathBase | TemporaryDeathPoint | DownedBase | DownedPoint | ArmorClearOwner
        | ArmorSetOwner | ArmorSetLife => combat::plan(route, ctx),
        RoundResults
        | TripWire
        | EntranceResults
        | ExitResults
        | ActorList
        | RequestedIgnoreActors
        | RiftReplenishTimes
        | RiftStartTimer
        | DebuffRevealedCharacters
        | DebuffRevealedActors
        | LastRevealSource => world::plan(route, ctx),
        // The methods registry holds the exact, mutually exclusive call shapes.
        DeclaredRpc => Some(Plan::named("methods")),
    }
}

pub(super) fn emit(strings: &mut Strings) -> String {
    let mut profiles = vec![Plan::named("disabled")];
    let mut masks = Vec::new();
    let mut rows = Vec::new();
    for &route in Route::ALL {
        let mut bits = 0u64;
        let mut row = Vec::new();
        for build in BuildId::ALL {
            for scope in Scope::ALL {
                if let Some(p) = plan(route, Context::new(build, scope)) {
                    assert!(
                        !p.profile.is_empty() && (route == DeclaredRpc || !p.required.is_empty())
                    );
                    bits |= (scope as u64) << (2 * build.index());
                    let index = profiles
                        .iter()
                        .position(|other| other == &p)
                        .unwrap_or_else(|| {
                            profiles.push(p);
                            profiles.len() - 1
                        });
                    row.push(u16::try_from(index).unwrap());
                } else {
                    row.push(0);
                }
            }
        }
        assert_ne!(bits, 0, "unreachable route {route:?}");
        masks.push(super::mask(bits));
        rows.push(row);
    }
    let columns = 2 * VERSIONS.len();
    let mut out = format!(
        "pub(super) const COVERAGE: &[BuildMask] = &[{}];\nstatic PLANS: &[[u16;{columns}]] = &{rows:?};\nstatic PROFILES: [PackedAdmission;{}] = [\n",
        masks.join(","),
        profiles.len()
    );
    let mut rules = Vec::new();
    let mut requirements = Vec::new();
    let mut longest = 0;
    for p in profiles {
        for &(path, slots, holes) in &p.groups {
            for field in p
                .required
                .iter()
                .chain(&p.watch)
                .filter(|r| r.group == Exact(path))
            {
                assert!(slots.is_none_or(|n| field.handle < n));
                assert!(!holes.contains(&field.handle));
            }
        }
        let profile = strings.intern(p.profile);
        let groups = intern_slice(&mut rules, p.groups);
        longest = longest.max(p.required.len()).max(p.watch.len());
        let required = intern_slice(&mut requirements, p.required);
        let watch = intern_slice(&mut requirements, p.watch);
        writeln!(out, "PackedAdmission {{profile:{profile}, groups:{groups}, required:{required}, watch:{watch}}},").unwrap();
    }
    let mut reserved = Vec::new();
    writeln!(out, "];\nstatic RULES: [PackedRule;{}] = [", rules.len()).unwrap();
    for (path, slots, holes) in rules {
        let path = strings.intern(path);
        let holes = intern_slice(&mut reserved, holes.to_vec());
        writeln!(
            out,
            "PackedRule {{path:{path}, slots:{slots:?}, holes:{holes}}},"
        )
        .unwrap();
    }
    writeln!(out, "];\nstatic HOLES: &[u32] = &{reserved:?};").unwrap();
    writeln!(out, "const LONGEST_RUN: usize = {longest};").unwrap();
    writeln!(
        out,
        "static FIELDS: [PackedField;{}] = [",
        requirements.len()
    )
    .unwrap();
    for Evidence {
        group,
        kind,
        handle,
        signature: (name, crc),
        alternative,
        spelling,
    } in requirements
    {
        assert_eq!(name.ends_with('*'), spelling.is_some());
        let group = match group {
            Exact(path) => format!("Exact({})", strings.intern(path)),
            family => format!("{family:?}"),
        };
        let name = strings.intern(name);
        let spelling = match spelling {
            Some((ty, checksum)) => format!("Some(({}, {checksum}))", strings.intern(ty)),
            None => "None".into(),
        };
        writeln!(out, "PackedField {{alternative:{alternative},group:PackedGroup::{group},kind:DeclarationKind::{kind:?},handle:{handle},name:{name},crc:{crc},spelling:{spelling}}},").unwrap();
    }
    out.push_str("];\n");
    out
}
