//! Declaration-checked projections of retained replication windows.
//!
//! Use this packet's schema, separately for each stream. The methods return
//! the original row ordinal and never synthesize changes for omitted array
//! indices. RPC argument rows describe only their own field. They cannot
//! establish call boundaries. Use the opt-in DeclaredRpc route to retain
//! original calls. For calls with individually routed arguments, select
//! [`crate::wire::Routes::grouped_rpcs`]. Individual scalar and array
//! queries require no route.
//!
//! The checked-in facts use one coverage character per measured build and
//! keep the exact declaration, including enclosing group sizes. Only
//! transmitted children require a live export. A clear can precede them.

pub mod analytics;
mod arrays;
mod calls;
mod ground;
mod instances;
mod methods;
mod particles;
mod points;
mod properties;
mod table;
#[cfg(test)]
mod tests;
mod views;

pub use arrays::ArrayUpdate;
pub(super) use arrays::array_context;
pub use calls::{
    Alarm, AttributeChange, BombEvent, EffectCommand, EffectKey, EffectPose, ForceModule,
    GunRequest, ItemPickup, KillNotice, LifeNotice, LifeParticipants, LifePoint, NodeGrid,
    OrbPickup, Placement, PlacementProjectile, Playspace, PredictionReset, VoiceLine,
};
pub use ground::{Fragment, GroundEntry, fragment_status};
pub use instances::{
    Instance, InstanceArgument, InstanceBinding, InstanceCall, InstanceMethod, InstanceObservation,
    InstancePacket, InstanceProperty, InstanceReader, InstanceSource, PreservedValue,
    PreservedWindow, RoleCounts, RoleProof, RoleReader, RoleSource,
};
pub use methods::{
    ArgumentSource, Body, Method, MethodCall, ModifierChange, Parameter, ParameterBinding,
    ParameterGroup, ParameterKind, ParameterValue,
};
pub use particles::Particle;
pub use points::{NonFinite, PatchPointCounts};
pub use properties::ScalarUpdate;
pub(super) use properties::scalar_context;
pub use properties::{
    AbilityReference, Channel, ChannelValue, ColorWrite, LossStreakWrite, TeamScoreWrite,
};
pub use table::{Argument, Binding};
pub(crate) use table::{Coverage, rows};
pub use views::{
    AffectedTarget, CastEffect, CastWrite, EffectWrite, LevelStatus, Levitation, Path, Point,
    ProjectilePoint, RoundBalance, RoundWrite, Rule, SlotModifierWrite, SlowTime, SpottedCharacter,
    TeamWrite,
};
pub use vrf_decode::continuous_effects::SnapshotScope as Scope;
pub use vrf_decode::replicated::delta::{Delta, Edit, Field, Member, Value as MemberValue};
pub use vrf_decode::replicated::value::{Kind, Name, Value};

/// Refusals are local to the selected source. No partially verified prefix
/// escapes and the caller retains the original row.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("unmeasured build, stream, receiver or slot")]
    Scope,
    #[error("missing or inconsistent live declaration")]
    Declaration,
    #[error("missing raw window or inconsistent typed projection")]
    Projection,
    #[error("invalid call boundary, packed header or argument sequence")]
    Framing,
    #[error("out-of-order instance observations or inconsistent actor lifetime")]
    Order,
    #[error(transparent)]
    GameplayEffect(#[from] vrf_decode::gameplay_effects::Error),
    #[error(transparent)]
    Wire(#[from] vrf_decode::replicated::Error),
}

fn packed(r: &mut vrf_bitio::BitReader<'_>) -> Result<u32, Error> {
    r.read_minimal_int_packed()
        .ok()
        .flatten()
        .ok_or(Error::Framing)
}

/// A branch selector. It retains no actors, objects or field exports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Decoder {
    version: u8,
}

impl Decoder {
    /// Require the exact release branch, including any regional qualifier.
    #[must_use]
    pub fn for_branch(branch: &str) -> Option<Self> {
        Self::for_version(vrf_decode::measured_version(branch)?)
    }

    pub(super) fn for_version(version: &str) -> Option<Self> {
        let index = table::VERSIONS.iter().position(|&v| v == version)?;
        Some(Self {
            version: index as u8,
        })
    }
}
