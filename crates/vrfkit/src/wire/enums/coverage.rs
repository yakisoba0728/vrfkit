//! Independent name and slot selection for coverage. A candidate never
//! supplies a replacement checksum to the decoder.

use super::{Decoder, Error, Scope, Update, arrays, signature, signatures};
use crate::{FieldDeclaration, FieldRecord, PacketSchema, ReplayRecords};
use std::sync::LazyLock;
use vrf_schema::FxHashMap;

static BY_NAME: LazyLock<FxHashMap<&str, Vec<u32>>> = LazyLock::new(|| {
    let mut map = FxHashMap::<_, Vec<_>>::default();
    for &id in signatures::CHECKSUMS {
        let spec = signature(id).unwrap();
        if !spec.nested {
            map.entry(spec.rendered()).or_default().push(id);
        }
    }
    for &(id, name) in arrays::ROOTS {
        map.entry(name).or_default().push(id);
    }
    map
});

/// Source row counts. One array contributes one row even if empty.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Coverage {
    pub accepted: u64,
    /// A recognized checksum failed context, declaration or payload checks.
    pub refused: u64,
    /// A measured name and slot lacked a recognized row checksum.
    pub unmatched: u64,
}

impl Decoder<'_> {
    fn expected(self, schema: PacketSchema<'_>, row: &FieldRecord, scope: Scope) -> bool {
        let Some(name) = row.field_name.as_deref() else {
            return false;
        };
        let label = name
            .split_once('.')
            .map_or(name, |(_, parameter)| parameter);
        let Some(ids) = BY_NAME.get(label) else {
            return false;
        };
        let Some(field) = schema.named_declaration(row, None) else {
            return false;
        };
        field.name == label
            && ids.iter().any(|&compatible_checksum| {
                let candidate = FieldDeclaration {
                    compatible_checksum,
                    ..field
                };
                self.context(schema, row, candidate, scope)
            })
    }

    /// Like [`Self::observations`], also returning [`Error::Unmatched`] for
    /// declared names at measured slots with a missing or unrecognized row
    /// checksum. Ambiguous names and absent declarations cannot be matched.
    pub fn candidates(
        self,
        packet: ReplayRecords<'_>,
        scope: Scope,
    ) -> impl Iterator<Item = (usize, Result<Update, Error>)> {
        packet
            .fields
            .iter()
            .enumerate()
            .filter_map(move |(i, row)| {
                let result = self.decode(packet.schema, row, scope).or_else(|| {
                    self.expected(packet.schema, row, scope)
                        .then_some(Err(Error::Unmatched))
                })?;
                Some((i, result))
            })
    }

    /// Count [`Self::candidates`] for one packet in the selected stream.
    #[must_use]
    pub fn coverage(self, packet: ReplayRecords<'_>, scope: Scope) -> Coverage {
        let mut rows = Coverage::default();
        for (_, result) in self.candidates(packet, scope) {
            match result {
                Ok(_) => rows.accepted += 1,
                Err(Error::Unmatched) => rows.unmatched += 1,
                Err(_) => rows.refused += 1,
            }
        }
        rows
    }
}
