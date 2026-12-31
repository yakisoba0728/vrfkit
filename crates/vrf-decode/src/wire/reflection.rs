#![forbid(unsafe_code)]

//! Reflection binds physical declarations to a measured build and stream.
//! Unknown checksums are ignored. A candidate with missing live evidence
//! produces a refusal, so an absent value never implies a successful read.

mod bindings;
mod methods;
mod particles;
pub use crate::replicated::{
    delta::{Delta, Edit, Field, Member, Value as MemberValue},
    value::{Kind, Name, Value},
};
pub use bindings::{ArrayUpdate, ScalarUpdate};
pub use methods::*;
pub use particles::Particle;
use vrf_base::Cursor;
use vrf_data::{BuildId, Catalog};
pub use vrf_data::{
    Scope,
    reflection::{Argument, Binding, Body, Method, ParameterGroup, ParameterKind},
};

#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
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
    GameplayEffect(#[from] crate::gameplay_effects::Error),
    #[error(transparent)]
    Wire(#[from] crate::replicated::Error),
}

type Result<T> = std::result::Result<T, Error>;

fn packed(r: &mut Cursor<'_>) -> Result<u32> {
    r.read_minimal_int_packed()
        .ok()
        .flatten()
        .ok_or(Error::Framing)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Decoder(BuildId);

impl From<BuildId> for Decoder {
    fn from(id: BuildId) -> Self {
        Self(id)
    }
}

impl Decoder {
    pub fn for_branch(branch: &str) -> Option<Self> {
        BuildId::for_branch(branch).map(Self)
    }
    pub const fn build(self) -> BuildId {
        self.0
    }
    pub const fn catalog(self, scope: Scope) -> Catalog {
        Catalog::new(self.0, scope)
    }
}
pub(super) use bindings::live;
mod ground;
mod nested;
mod views;
pub use ground::*;
pub use nested::*;
pub use views::*;
mod calls;
pub use calls::*;
pub mod analytics;
mod instances;
pub use instances::*;
