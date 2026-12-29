//! Original ClassNetCache call boundaries. Retained argument rows alone
//! cannot establish whether a second call started between two arguments.

mod framing;
mod modifiers;
mod registry;
#[cfg(test)]
mod tests;

use super::table::Coverage;
use super::{ArrayUpdate, Decoder, Error, Kind, Scope, Value};
use crate::{FieldRecord, PacketSchema};
pub use modifiers::{ArgumentSource, ModifierChange};
use vrf_bitio::BitReader;

/// Physical payload of a declared method. A zero-bit marker is distinct
/// from the nine-bit parameter stream with no transmitted arguments.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Body {
    ZeroBits,
    Omitted,
    Parameters,
}

/// The parameter group can belong to a base class of the receiver.
/// A missing group on a marker makes no claim about a formal argument list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct ParameterGroup {
    pub path: &'static str,
    pub slots: u32,
}

/// One measured declaration and transmitted argument layout. Different
/// omitted arguments can give the same method several valid layouts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Method {
    pub name: &'static str,
    pub receiver: &'static str,
    pub component: bool,
    pub handle: u32,
    pub compatible_checksum: u32,
    pub slots: u32,
    /// A supporting parameter declaration. For handle-only labels see
    /// [MethodCall::argument_source] before attributing a declaring class.
    pub parameters: Option<ParameterGroup>,
    pub body: Body,
    handles: u64,
    coverage: Coverage,
}

impl Method {
    /// Transmitted zero-based argument handles in original wire order.
    pub fn handles(&self) -> impl Iterator<Item = u32> + '_ {
        (0..64).filter(|&h| self.handles & (1u64 << h) != 0)
    }
}

/// The representation selected by the parameter declaration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParameterKind {
    Scalar(Kind),
    Array,
    Enum(u8),
}

/// Expected argument in a particular transmitted method layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct ParameterBinding {
    pub handle: u32,
    pub name: &'static str,
    pub compatible_checksum: u32,
    pub kind: ParameterKind,
}

/// Each argument keeps its own name, compatible checksum and handle.
/// Generated suffixes are checked before being replaced by an asterisk.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Parameter {
    pub name: &'static str,
    pub compatible_checksum: u32,
    pub handle: u32,
    pub kind: ParameterKind,
    /// Index of the parent row within the call's source slice. Preceding
    /// derived children, if any, are excluded from the argument count.
    pub row_index: usize,
    /// Bits from the start of the original RPC payload, past the header.
    pub bit_offset: u32,
    pub bit_count: u32,
    pub value: ParameterValue,
}

#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum ParameterValue {
    Scalar(Value),
    Array(ArrayUpdate),
}

/// A fully checked call, with no invented defaults for missing arguments.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct MethodCall {
    pub method: &'static Method,
    pub argument_source: ArgumentSource,
    /// Original payload size, including the checksum flag, packed headers
    /// and terminator when present.
    pub payload_bits: u32,
    /// Sum of the supplied argument windows. Array children never add bits.
    pub parameter_bits: u32,
    pub arguments: Vec<Parameter>,
}

impl MethodCall {
    /// Use the argument's handle when names repeat, for example X and Y
    /// in the two corners of a node grid.
    #[must_use]
    pub fn argument(&self, handle: u32) -> Option<&Parameter> {
        let i = self
            .arguments
            .binary_search_by_key(&handle, |a| a.handle)
            .ok()?;
        self.arguments.get(i)
    }

    /// All arguments with this exact display name in wire order.
    pub fn named<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Parameter> {
        self.arguments.iter().filter(move |a| a.name == name)
    }
}

impl Decoder {
    /// Candidate original call layouts. Require a live receiver and verify
    /// the complete payload with the original rows before using a layout.
    pub fn method_bindings(
        self,
        receiver: &str,
        handle: u32,
        scope: Scope,
    ) -> impl Iterator<Item = &'static Method> + use<> {
        registry::methods(receiver, handle).filter(move |m| m.coverage.contains(self, scope))
    }

    pub(in crate::wire) fn selects_method(self, receiver: &str, h: u32, name: &str) -> bool {
        self.method_bindings(receiver, h, Scope::Main)
            .any(|m| m.name == name)
    }

    /// Look up one transmitted handle. Other handles in the group may
    /// describe omitted arguments or array members.
    #[must_use]
    pub fn parameter_binding(
        self,
        method: &Method,
        handle: u32,
        scope: Scope,
    ) -> Option<ParameterBinding> {
        if !method.coverage.contains(self, scope)
            || handle >= 64
            || method.handles & (1u64 << handle) == 0
        {
            return None;
        }
        let spec = registry::argument(self, scope, method.parameters?, handle)?;
        Some(ParameterBinding {
            handle,
            name: spec.name,
            compatible_checksum: spec.crc,
            kind: spec.kind,
        })
    }

    /// Check an original, byte-packed payload against its own exact source
    /// slice, including any derived rows. Ordinarily the reader retains this
    /// boundary for you with the DeclaredRpc route. Never concatenate rows
    /// to supply a payload. The last argument could belong to another call.
    pub fn method_call(
        self,
        schema: PacketSchema<'_>,
        scope: Scope,
        source: &[FieldRecord],
        raw: &[u8],
        bits: u32,
    ) -> Result<MethodCall, Error> {
        let payload = BitReader::with_bit_len(raw, bits.into()).map_err(|_| Error::Framing)?;
        if !payload.matches_remaining(raw, bits.into()) {
            return Err(Error::Framing);
        }
        let path = source
            .iter()
            .find(|r| r.compatible_checksum.is_some())
            .and_then(|r| schema.declaration(r))
            .map(|f| f.group_path);
        self.call_window(schema, scope, source, path, payload)
    }
}
