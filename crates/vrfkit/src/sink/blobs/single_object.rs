//! Arrays whose elements hold one object reference.

use smallvec::SmallVec;
use vrf_decode::{ArrayDecodeStats, FieldType, FlattenedField, StructArrayDecoder};
use vrf_export::FieldValue;
use vrf_schema::NetFieldExportGroup;

use super::declared_names;
use super::framing::single_object_array_bits;
use super::leaves::decode_leaf_with_stats;
use crate::sink::{ExportSink, ExportStats, MeasuredArrayRoute};

/// One measured single-object-member array route: the parent property and its
/// element member share `name`, with the measured parent/member checksums and
/// live declaration handle pairs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct SingleObjectArraySpec {
    route: MeasuredArrayRoute,
    name: &'static str,
    parent_checksum: u32,
    member_checksum: u32,
    layouts: &'static [(u32, u32)],
}

pub(super) fn single_object_array_spec(route: MeasuredArrayRoute) -> Option<SingleObjectArraySpec> {
    let spec = match route {
        MeasuredArrayRoute::FocusProjectiles => SingleObjectArraySpec {
            route,
            name: "FocusProjectiles",
            parent_checksum: 957_945_936,
            member_checksum: 831_657_485,
            layouts: &[(45, 46), (47, 48)],
        },
        MeasuredArrayRoute::ActorListActors => SingleObjectArraySpec {
            route,
            name: "Actors",
            parent_checksum: 898_531_397,
            member_checksum: 4_246_115_841,
            layouts: &[(0, 1), (1, 2)],
        },
        MeasuredArrayRoute::PlayspaceAuthPlayspaces => SingleObjectArraySpec {
            route,
            name: "AuthPlayspaces",
            parent_checksum: 3_019_321_445,
            member_checksum: 2_423_962_200,
            layouts: &[(2, 3)],
        },
        MeasuredArrayRoute::AttachChildren => SingleObjectArraySpec {
            route,
            name: "AttachChildren",
            parent_checksum: 810_359_350,
            member_checksum: 204_961_225,
            layouts: &[(4, 5)],
        },
        MeasuredArrayRoute::AttachmentDataAssets => SingleObjectArraySpec {
            route,
            name: "AttachmentDataAssets",
            parent_checksum: 1_096_870_928,
            member_checksum: 412_140_949,
            layouts: &[(18, 19), (19, 20)],
        },
        _ => return None,
    };
    Some(spec)
}

impl ExportSink<'_> {
    /// Expand only the measured parent and member declarations, before the
    /// unchanged raw parent. A malformed array emits no partial child list.
    /// A routed parent whose handles or member declaration differ is counted,
    /// so a refused route cannot read as "no array in the match".
    ///
    /// The array is inherited by every character PC (and the possessable
    /// camera pawn), so the group is not part of the route identity; the live
    /// declarations must both carry the measured checksums and match the row's
    /// parent handle.
    pub(super) fn emit_single_object_array(
        &mut self,
        decoder: &mut StructArrayDecoder,
        parent_handle: u32,
        raw: &[u8],
        bit_count: u32,
        spec: SingleObjectArraySpec,
    ) {
        let group = self.cache.get_group_by_path(&self.current_group_path);
        let Some(member) = declared_member(spec, parent_handle, group) else {
            let (_, declaration_refusals) = empty_trailers_and_refusals(self.stats, spec.route);
            *declaration_refusals += 1;
            return;
        };
        let Some(array_bits) = single_object_array_bits(raw, bit_count, member + 1) else {
            self.stats.array.errors += 1;
            return;
        };
        let mut walk = ArrayDecodeStats::default();
        let flattened = decoder.decode_exact(raw, array_bits, &declared_names(group), &mut walk);
        self.stats.array.merge_from(&walk);
        if !walk.is_clean() {
            return;
        }
        let failures = &mut self.stats.array_leaf_decode_errors;
        let Some(guids) = decode_object_guids(flattened, failures) else {
            return;
        };
        // A spared trailer counts only for a clean walk of decoded references.
        let (empty_trailers, _) = empty_trailers_and_refusals(self.stats, spec.route);
        *empty_trailers += u64::from(array_bits != bit_count);
        *self.stats.route_children(spec.route) += flattened.len() as u64;
        for (field, guid) in flattened.iter().zip(guids) {
            self.push_child(
                field.handle,
                &[spec.name, &field.path],
                field,
                FieldValue::I64(guid),
            );
        }
    }
}

/// The two counters only the single-object routes have.
fn empty_trailers_and_refusals(
    stats: &mut ExportStats,
    route: MeasuredArrayRoute,
) -> (&mut u64, &mut u64) {
    match route {
        MeasuredArrayRoute::FocusProjectiles => (
            &mut stats.focus_projectiles_empty_trailers,
            &mut stats.focus_projectiles_declaration_refusals,
        ),
        MeasuredArrayRoute::ActorListActors => (
            &mut stats.actor_list_actors_empty_trailers,
            &mut stats.actor_list_actors_declaration_refusals,
        ),
        MeasuredArrayRoute::PlayspaceAuthPlayspaces => (
            &mut stats.playspace_auth_playspaces_empty_trailers,
            &mut stats.playspace_auth_playspaces_declaration_refusals,
        ),
        MeasuredArrayRoute::AttachChildren => (
            &mut stats.attach_children_empty_trailers,
            &mut stats.attach_children_declaration_refusals,
        ),
        MeasuredArrayRoute::AttachmentDataAssets => (
            &mut stats.attachment_data_assets_empty_trailers,
            &mut stats.attachment_data_assets_declaration_refusals,
        ),
        _ => unreachable!("not a single-object array route"),
    }
}

/// The member handle of `spec`'s array when `parent_handle` is one of its
/// measured layouts and both live declarations in `group` still carry the
/// measured name and checksum.
fn declared_member(
    spec: SingleObjectArraySpec,
    parent_handle: u32,
    group: Option<&NetFieldExportGroup>,
) -> Option<u32> {
    let &(parent, member) = spec.layouts.iter().find(|(p, _)| *p == parent_handle)?;
    [
        (parent, spec.parent_checksum),
        (member, spec.member_checksum),
    ]
    .into_iter()
    .all(|(handle, checksum)| {
        group
            .and_then(|group| group.get_field(handle))
            .is_some_and(|field| {
                field.name.as_str() == spec.name && field.compatible_checksum == checksum
            })
    })
    .then_some(member)
}

/// Every element's NetGUID, or none: the first member that does not decode is
/// counted and refuses the whole array.
fn decode_object_guids(
    members: &[FlattenedField],
    failures: &mut u64,
) -> Option<SmallVec<[i64; 16]>> {
    members
        .iter()
        .map(|field| {
            match decode_leaf_with_stats(FieldType::ObjectNetGuid, field, failures, true) {
                FieldValue::I64(guid) => Some(guid),
                _ => None,
            }
        })
        .collect()
}
