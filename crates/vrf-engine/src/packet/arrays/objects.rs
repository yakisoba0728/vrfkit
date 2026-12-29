#![forbid(unsafe_code)]

//! Five families use the same sparse, single-reference grammar. The catalog
//! supplies the parent identity. Its following member has a different CRC.

use super::{ArrayRoute, Decoder, Group, declares, framing::object_bits, slots};
use smallvec::SmallVec;
use vrf_decode::{ArrayDecodeStats, StructArrayDecoder, replicated::net_guid};
use vrf_records::FieldValue;

pub(super) struct Objects {
    route: ArrayRoute,
    parents: &'static [u32],
    child_crc: u32,
}

impl Objects {
    pub fn select(route: ArrayRoute) -> Option<Self> {
        use ArrayRoute::*;
        let (parents, child_crc): (&[u32], _) = match route {
            FocusProjectiles => (&[45, 47], 831_657_485),
            ActorListActors => (&[0, 1], 4_246_115_841),
            PlayspaceAuthPlayspaces => (&[2], 2_423_962_200),
            AttachChildren => (&[4], 204_961_225),
            AttachmentDataAssets => (&[18, 19], 412_140_949),
            _ => return None,
        };
        Some(Self {
            route,
            parents,
            child_crc,
        })
    }

    fn counters<'a>(&self, d: &'a mut Decoder<'_>) -> (&'a mut u64, &'a mut u64) {
        use ArrayRoute::*;
        let s = &mut d.stats;
        match self.route {
            FocusProjectiles => (
                &mut s.focus_projectiles_declaration_refusals,
                &mut s.focus_projectiles_empty_trailers,
            ),
            ActorListActors => (
                &mut s.actor_list_actors_declaration_refusals,
                &mut s.actor_list_actors_empty_trailers,
            ),
            PlayspaceAuthPlayspaces => (
                &mut s.playspace_auth_playspaces_declaration_refusals,
                &mut s.playspace_auth_playspaces_empty_trailers,
            ),
            AttachChildren => (
                &mut s.attach_children_declaration_refusals,
                &mut s.attach_children_empty_trailers,
            ),
            AttachmentDataAssets => (
                &mut s.attachment_data_assets_declaration_refusals,
                &mut s.attachment_data_assets_empty_trailers,
            ),
            _ => unreachable!(),
        }
    }

    pub fn emit(
        self,
        d: &mut Decoder<'_>,
        decoder: &mut StructArrayDecoder,
        group: Option<&Group>,
        parent: u32,
        raw: &[u8],
        bits: u32,
    ) {
        let spec = self.route.expansion();
        let member = parent.saturating_add(1);
        let declared = self.parents.contains(&parent)
            && group.is_some_and(|g| {
                declares(g, parent, spec.name, spec.crc)
                    && declares(g, member, spec.name, self.child_crc)
            });
        if !declared {
            *self.counters(d).0 += 1;
            return;
        }
        let Some(width) = object_bits(raw, bits, member) else {
            d.stats.array.errors += 1;
            return;
        };
        let mut stats = ArrayDecodeStats::default();
        let fields = decoder.decode_exact(raw, width, &slots(group), &mut stats);
        d.stats.array.merge_from(&stats);
        if !stats.is_clean() {
            return;
        }
        let references: Result<SmallVec<[u32; 16]>, _> = fields
            .iter()
            .map(|f| net_guid(&f.raw_bits, f.bit_count))
            .collect();
        let Ok(references) = references else {
            d.stats.array_leaf_decode_errors += 1;
            return;
        };
        *self.counters(d).1 += u64::from(width != bits);
        d.stats.children(self.route, fields.len() as u64);
        for (field, guid) in fields.iter().zip(references) {
            d.child(
                field.handle,
                &[spec.name, &field.path],
                field,
                FieldValue::I64(guid.into()),
            );
        }
    }
}
