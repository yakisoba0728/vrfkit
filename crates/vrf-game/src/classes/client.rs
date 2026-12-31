#![forbid(unsafe_code)]

//! Unversioned client metadata and versioned packet evidence. Only an exact
//! live group size and both declared role fields establish registration.
use super::{Agent, Class, Slot, data};
pub use data::{CLIENT_BUILD, Category, Evidence, Measurement, Metric, Tuning, Unit, tuning};
use vrf_decode::wire::{
    enums::{Code, signature},
    reflection::{Decoder, Scope, Value},
};
use vrf_engine::ReplayRecords;
use vrf_records::{ActorRecord, PacketSchema};

#[derive(Debug, Clone, Copy)]
pub struct Spec {
    pub path: &'static str,
    pub agent: Agent,
    pub live: Option<&'static Class>,
    pub ui_slot: Option<Slot>,
    pub client_category: Option<Category>,
    pub client_ability: Option<&'static str>,
    pub blueprint: bool,
    source: &'static data::Spec,
}

impl Spec {
    const fn from_row(source: &'static data::Spec, live: Option<&'static Class>) -> Self {
        Self {
            source,
            live,
            path: source.path,
            agent: Agent::adapt(source.agent),
            ui_slot: source.ui_slot,
            client_category: source.client_category,
            client_ability: source.client_ability,
            blueprint: source.blueprint,
        }
    }
    pub fn measurements(&self) -> &'static [Measurement] {
        self.source.measurements()
    }
    pub fn measurement(&self, metric: Metric) -> Option<&'static Measurement> {
        self.source.measurement(metric)
    }
    pub fn evidence(&self, decoder: Decoder, scope: Scope) -> Evidence {
        self.source.evidence(decoder.build(), scope)
    }
}

static SPECS: &[Spec] = &{
    let mut out = [Spec::from_row(&data::CLASSES[0], None); data::CLASSES.len()];
    let (mut i, mut next_live) = (0, 0);
    while i < out.len() {
        let row = &data::CLASSES[i];
        let class = if row.live.is_some() {
            next_live += 1;
            Some(&super::CLASSES[next_live - 1])
        } else {
            None
        };
        out[i] = Spec::from_row(row, class);
        i += 1;
    }
    out
};

pub fn specs() -> &'static [Spec] {
    SPECS
}

pub fn lookup(path: &str) -> Option<&'static Spec> {
    Some(&SPECS[SPECS.binary_search_by_key(&path, |s| s.path).ok()?])
}

pub fn registered(
    path: &str,
    schema: PacketSchema<'_>,
    decoder: Decoder,
    scope: Scope,
) -> Option<&'static Spec> {
    let spec = lookup(path)?;
    spec.live?;
    spec.source
        .groups
        .registered(decoder.build(), scope, schema.slot_count(path), |slot| {
            schema.field(path, slot)
        })
        .then_some(spec)
}

pub fn registered_agent(
    path: &str,
    schema: PacketSchema<'_>,
    decoder: Decoder,
    scope: Scope,
) -> Option<Agent> {
    data::registered_agent(
        path,
        decoder.catalog(scope),
        schema.slot_count(path),
        |slot| schema.field(path, slot),
    )
    .map(Agent::adapt)
}

pub fn opens(
    rows: ReplayRecords<'_>,
    decoder: Decoder,
    scope: Scope,
) -> impl Iterator<Item = (&ActorRecord, &'static Spec)> {
    super::opens(rows).filter_map(move |(actor, class)| {
        let spec = registered(class.path, rows.schema, decoder, scope)?;
        (actor.actor_net_guid != 0 && spec.source.groups.opens.contains(decoder.build(), scope))
            .then_some((actor, spec))
    })
}

#[derive(Clone, Copy, Debug)]
pub struct OpeningCode<'a> {
    pub row_index: usize,
    pub actor: &'a ActorRecord,
    pub spec: &'static Spec,
    pub code: Code,
}

/// Bind each code to a single matching open in its own packet.
pub fn opening_codes(
    rows: ReplayRecords<'_>,
    decoder: Decoder,
    scope: Scope,
) -> impl Iterator<Item = OpeningCode<'_>> {
    rows.fields
        .iter()
        .enumerate()
        .filter_map(move |(row_index, row)| {
            let checksum = row.compatible_checksum?;
            let path = data::opening_class(&row.group_path, checksum)?;
            let mut opens = rows.actors.iter().filter(|a| {
                a.event == "open"
                    && (a.packet_id, a.channel_index, a.actor_net_guid)
                        == (row.packet_id, row.channel_index, row.actor_net_guid)
            });
            let actor = opens.next()?;
            if opens.next().is_some() || actor.class_path.as_deref()? != path {
                return None;
            }
            let spec = registered(path, rows.schema, decoder, scope)?;
            if !spec.source.groups.opens.contains(decoder.build(), scope) {
                return None;
            }
            let update = decoder.scalar(rows.schema, row, scope)?.ok()?;
            let Value::Code(value) = update.value else {
                return None;
            };
            let code = Code {
                signature: signature(checksum)?,
                value,
            };
            Some(OpeningCode {
                row_index,
                actor,
                spec,
                code,
            })
        })
}
