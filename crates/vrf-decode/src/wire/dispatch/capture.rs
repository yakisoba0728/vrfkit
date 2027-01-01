#![forbid(unsafe_code)]

//! A packet is offered as successively longer prefixes of a single field
//! slice. Capture advances a physical offset, even for unselected fields.
//! This prevents reordering equal-time writes and recounting RPC children.

use crate::wire::{
    Counts, Error, GameplayEffectSource, LiveSchema, Observation, Route, Routes, Scope, Value,
    calls, checks::Result as Decoded, gameplay, health, parameters, properties, reflection,
};
use crate::{BuildId, Catalog, reset_pose};
use std::sync::Arc;
use vrf_base::{Cursor, Fault};
use vrf_records::FieldRecord;

pub(in crate::wire) const BOMB: &str =
    "/Game/GameModes/Bomb/BombGameState.BombGameState_C_ClassNetCache";
pub(in crate::wire) const SWIFT: &str = "/Game/GameModes/_Development/Swiftplay_EndOfRoundCredits/Swiftplay_EoRCredits_GameState.Swiftplay_EoRCredits_GameState_C_ClassNetCache";
const ARMOR: &str =
    "/Game/Gear/BasicArmorAttachedDamageSection.BasicArmorAttachedDamageSection_C_ClassNetCache";
const REPLAY: &str = "/Script/ShooterGame.ReplayEffectComponent_ClassNetCache";

/// Original RPC payload, captured before the packet walker reads any fields.
/// Supply the instantiated actor class for health, location and spawn calls.
#[derive(Clone, Debug)]
pub struct Call<'a> {
    pub(in crate::wire) route: Route,
    pub(in crate::wire) payload: Cursor<'a>,
    pub(in crate::wire) actor_class: Option<Arc<str>>,
}

impl<'a> Call<'a> {
    pub const fn route(&self) -> Route {
        self.route
    }

    pub const fn needs_actor_class(&self) -> bool {
        matches!(
            self.route,
            Route::DamageBase
                | Route::DamagePoint
                | Route::Heal
                | Route::OverhealDecay
                | Route::SectionLifeChange
                | Route::ResetForRespawn
                | Route::Resurrect
                | Route::LocationPlay
                | Route::LocationStop
        )
    }

    #[must_use]
    pub fn with_actor_class(mut self, class: Option<Arc<str>>) -> Self {
        self.actor_class = class;
        self
    }

    pub fn payload(&self) -> Cursor<'a> {
        self.payload.clone()
    }
}

/// Each fields slice is the full packet prefix through this input. For a
/// complete call, start is the field index immediately before its arguments.
#[derive(Debug)]
pub enum WireInput<'a> {
    Block(&'a [FieldRecord]),
    Rpc {
        fields: &'a [FieldRecord],
        group: &'a str,
        handle: u32,
    },
    Call {
        fields: &'a [FieldRecord],
        start: usize,
        parameters: Option<&'a str>,
        call: Call<'a>,
    },
    GameplayEffect {
        fields: &'a [FieldRecord],
        source: GameplayEffectSource,
        envelope: Option<Cursor<'a>>,
        trap_class: Option<&'a str>,
    },
}

#[derive(Debug)]
pub struct Capture {
    build: Option<BuildId>,
    initial_scope: Scope,
    scope: Scope,
    next: usize,
    rows: Vec<Observation>,
    counts: Counts,
}

impl Capture {
    /// An unknown branch still records selected candidates as unmeasured.
    pub fn new(build: impl Into<Option<BuildId>>, scope: Scope, routes: Routes) -> Self {
        Self {
            build: build.into(),
            initial_scope: scope,
            scope,
            next: 0,
            rows: Vec::new(),
            counts: Counts::new(routes),
        }
    }

    pub fn for_branch(branch: &str, routes: Routes) -> Self {
        Self::new(BuildId::for_branch(branch), Scope::Main, routes)
    }

    pub const fn routes(&self) -> Routes {
        self.counts.routes
    }
    pub const fn scope(&self) -> Scope {
        self.scope
    }
    pub const fn is_enabled(&self) -> bool {
        !self.routes().is_empty()
    }
    pub fn values(&self) -> &[Observation] {
        &self.rows
    }
    /// Disabled capture has no companion slice, even for a nonempty packet.
    pub fn captured(&self) -> Option<&[Observation]> {
        self.is_enabled().then_some(self.values())
    }
    pub const fn counts(&self) -> &Counts {
        &self.counts
    }
    pub fn into_counts(self) -> Counts {
        self.counts
    }

    pub fn set_checkpoint(&mut self) {
        self.scope = Scope::Checkpoint
    }

    /// Clear just the packet buffer and restore the initial stream scope.
    pub fn clear_packet(&mut self) {
        self.rows.clear();
        self.next = 0;
        self.scope = self.initial_scope;
    }

    fn catalog(&self) -> Decoded<Catalog> {
        self.build
            .map(|b| Catalog::new(b, self.scope))
            .ok_or(Error::Unmeasured)
    }

    /// Classify a receiver before argument expansion. Reserved handles
    /// continue to identify malformed calls whose names have been lost.
    pub fn capture_call<'p>(
        &self,
        group: &str,
        handle: u32,
        name: Option<&str>,
        payload: &Cursor<'p>,
    ) -> Option<Call<'p>> {
        let routes = self.routes();
        // Gameplay requests only parent properties. No receiver, including
        // a reserved handle with a missing name, can contribute a call.
        if routes.is_empty() || routes == Routes::GAMEPLAY {
            return None;
        }
        let name = name.unwrap_or_default();
        let fixed = match (group, handle) {
            (ARMOR, 0) => Some(Route::ArmorClearOwner),
            (ARMOR, 1) => Some(Route::ArmorSetOwner),
            (ARMOR, 2) => Some(Route::ArmorSetLife),
            (REPLAY, 0) => Some(Route::LocationPlay),
            (REPLAY, 2) => Some(Route::LocationStop),
            _ if name == "MulticastResetForRespawn"
                || (matches!(group, BOMB | SWIFT)
                    && self
                        .build
                        .and_then(|b| reset_pose::Layout::for_branch(b.branch()))
                        .is_some_and(|layout| layout.function_handle() == handle)) =>
            {
                Some(Route::ResetForRespawn)
            }
            _ if name == "MulticastReceivePlayerResurrectEvent"
                || (matches!(group, BOMB | SWIFT) && handle == 19) =>
            {
                Some(Route::Resurrect)
            }
            _ => health::identify(self.build, group, handle, name),
        };
        let route = if let Some(r) = fixed {
            routes.contains(r).then_some(r)?
        } else if let Some(r) = calls::identify(name).filter(|&r| routes.contains(r)) {
            r
        } else {
            if !routes.contains(Route::DeclaredRpc)
                || !self.catalog().ok()?.selects_method(group, handle, name)
            {
                return None;
            }
            Route::DeclaredRpc
        };
        Some(Call {
            route,
            payload: payload.clone(),
            actor_class: None,
        })
    }

    /// Decode an input. Refusals are stored alongside valid values. An invalid
    /// call boundary is an error in the supplied packet prefix itself.
    pub fn observe<'s>(
        &mut self,
        input: WireInput<'_>,
        schema: impl Into<LiveSchema<'s>>,
    ) -> Result<(), Fault> {
        if !self.is_enabled() {
            return Ok(());
        }
        let live = schema.into();
        match input {
            WireInput::Block(fields) => self.block(live, fields),
            WireInput::Rpc {
                fields,
                group,
                handle,
            } => self.rpc(live, fields, group, handle),
            WireInput::Call {
                fields,
                start,
                parameters,
                call,
            } => {
                if start > fields.len() {
                    return Err(Fault::InvalidLength {
                        position: fields.len() as u64,
                        length: start as i64,
                    });
                }
                self.call(live, fields, start, parameters, call)
            }
            WireInput::GameplayEffect {
                fields,
                source,
                envelope,
                trap_class,
            } => self.gameplay_effect(live, fields, source, envelope, trap_class),
        }
        Ok(())
    }

    fn push(&mut self, source: &[FieldRecord], route: Route, value: Decoded<Value>) {
        self.counts.get_mut(route).observe(source, &value);
        let fields = self.next..self.next + source.len();
        self.next = fields.end;
        self.rows.push(Observation {
            fields,
            route,
            value,
        });
    }

    pub fn block<'s>(&mut self, live: impl Into<LiveSchema<'s>>, fields: &[FieldRecord]) {
        if !self.is_enabled() {
            return;
        }
        let schema = live.into().schema;
        while let Some(row) = fields.get(self.next) {
            let rest = &fields[self.next..];
            let property = row
                .field_name
                .as_deref()
                .and_then(|name| Route::property(&row.group_path, name));
            let (route, n) = if let Some(r) = property {
                (r, 1)
            } else if let Some(run) = properties::asset_run(rest) {
                run
            } else {
                self.next += 1;
                continue;
            };
            if !self.routes().contains(route) {
                self.next += n;
                continue;
            }
            let source = &rest[..n];
            let result = self.catalog().and_then(|catalog| {
                if property.is_some() {
                    properties::property(catalog, schema, route, row)
                } else {
                    properties::asset(catalog, schema, route, source)
                }
            });
            self.push(source, route, result);
        }
    }

    pub fn rpc<'s>(
        &mut self,
        live: impl Into<LiveSchema<'s>>,
        fields: &[FieldRecord],
        group: &str,
        handle: u32,
    ) {
        // Neither built-in selection observes individual RPC arguments.
        // Leave the prefix untouched for the next block or complete call.
        if matches!(self.routes(), Routes::GAMEPLAY | Routes::VIEW) {
            return;
        }
        let Some((row, prefix)) = fields.split_last() else {
            return;
        };
        let Some(route) = parameters::identify(row).filter(|&r| self.routes().contains(r)) else {
            return;
        };
        if self.next > prefix.len() {
            return;
        }
        let live = live.into();
        self.block(live, prefix);
        let value = self
            .catalog()
            .and_then(|c| parameters::decode(c, live.schema, route, row, group, handle));
        self.push(std::slice::from_ref(row), route, value)
    }

    pub fn gameplay_effect<'s>(
        &mut self,
        live: impl Into<LiveSchema<'s>>,
        fields: &[FieldRecord],
        source: GameplayEffectSource,
        envelope: Option<Cursor<'_>>,
        trap_class: Option<&str>,
    ) {
        let Some((row, prefix)) = fields.split_last() else {
            return;
        };
        let route = Route::GameplayEffects;
        if self.next > prefix.len() || !self.routes().contains(route) {
            return;
        }
        let live = live.into();
        self.block(live, prefix);
        let value = self
            .catalog()
            .and_then(|c| gameplay::decode(c, live.schema, row, source, envelope, trap_class));
        self.push(std::slice::from_ref(row), route, value);
    }

    pub fn call<'s>(
        &mut self,
        live: impl Into<LiveSchema<'s>>,
        fields: &[FieldRecord],
        start: usize,
        parameters: Option<&str>,
        call: Call<'_>,
    ) {
        let route = call.route;
        if self.next > start || !self.routes().contains(route) {
            return;
        }
        let Some((prefix, rows)) = fields.split_at_checked(start) else {
            return;
        };
        if route == Route::DeclaredRpc
            && !self.routes().groups_rpc_arguments()
            && rows.iter().any(|r| parameters::identify(r).is_some())
        {
            return;
        }
        let live = live.into();
        self.block(live, prefix);
        if route == Route::GameplayEffects {
            let Some(row) = rows
                .last()
                .filter(|r| r.group_path.as_ref() == gameplay::CNC)
            else {
                return;
            };
            if row.field_name.as_deref() == Some("ActiveGameplayEffects") {
                self.gameplay_effect(live, fields, GameplayEffectSource::Named, None, None);
                return;
            }
            self.push(rows, route, Err(Error::Declaration));
            return;
        }
        let result = self.catalog().and_then(|catalog| {
            if self.scope != Scope::Main {
                return Err(Error::Unmeasured);
            }
            if route == Route::DeclaredRpc {
                return reflection::Decoder::from(catalog.build)
                    .call_window(live, self.scope, rows, parameters, call.payload)
                    .map(|v| Value::DeclaredRpc(Box::new(v)))
                    .map_err(|e| match e {
                        reflection::Error::Scope | reflection::Error::Declaration => {
                            Error::Declaration
                        }
                        _ => Error::DeclaredRpc(e),
                    });
            }
            calls::decode(catalog, live, rows, parameters, call)
        });
        self.push(rows, route, result)
    }
}
