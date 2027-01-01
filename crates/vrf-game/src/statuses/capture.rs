#![forbid(unsafe_code)]

use super::{
    StatusesReport, definitions, recon,
    signals::{self, Attachment},
    timeline::{Pending, assemble},
};
use crate::{GameplayKind, effects, health, native_event};
use vrf_decode::{
    Route, Routes, Value,
    wire::{ArmorUpdate, Counts, reflection::Decoder},
};
use vrf_engine::{ReplayEvent, ReplayRecords, ReplaySummary};
use vrf_records::{ActorRecord, FxHashMap};

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error(transparent)]
    Health(#[from] health::Error),
    #[error(transparent)]
    Effects(#[from] effects::Error),
    #[error("missing or inconsistent status observations")]
    Incomplete,
    #[error("invalid round start")]
    Round,
}

const EXTRA: Routes = Routes::ARMOR
    .union(Routes::grouped_rpcs())
    .union(recon::ROUTES);

/// Observer for use with a shared main-stream traversal.
pub struct Builder {
    health: health::Builder,
    effects: effects::Builder,
    decoder: Option<Decoder>,
    extra: Vec<health::Evidence>,
    rounds: Vec<(u32, u32)>,
    fields: u64,
    chunks: u64,
    counts: Counts,
    pending: Vec<Pending>,
    recon: recon::Lists,
    armor: FxHashMap<u32, Attachment>,
    vampires: FxHashMap<u32, ActorRecord>,
    magnitudes: Vec<Option<f64>>,
    error: Option<Error>,
}

impl Default for Builder {
    fn default() -> Self {
        Self {
            health: health::Builder::default(),
            effects: effects::Builder::with_changes(),
            decoder: None,
            extra: Vec::new(),
            rounds: Vec::new(),
            fields: 0,
            chunks: 0,
            counts: Counts::new(EXTRA),
            pending: Vec::new(),
            recon: recon::Lists::default(),
            armor: FxHashMap::default(),
            vampires: FxHashMap::default(),
            magnitudes: Vec::new(),
            error: None,
        }
    }
}

sink!(Builder, StatusesReport, Error);

impl Builder {
    pub fn requirements(&self) -> vrf_engine::ReadOptions {
        crate::counts_only().with_routes(
            EXTRA
                .union(Routes::only(health::Builder::WIRE_ROUTES))
                .union(Routes::only(effects::Builder::WIRE_ROUTES)),
        )
    }

    pub fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        sticky!(self, {
            self.health.observe(event)?;
            self.effects.observe(event)?;
            match event {
                ReplayEvent::Metadata(m) => {
                    self.decoder = Decoder::for_branch(&m.header.replay_version.branch)
                }
                ReplayEvent::ContainerEvent(chunk) => {
                    self.chunks += 1;
                    if chunk.group == "roundStarted" {
                        let event = native_event(chunk).ok().flatten().ok_or(Error::Round)?;
                        let GameplayKind::RoundStarted { round_number } = event.kind else {
                            return Err(Error::Round);
                        };
                        if self
                            .rounds
                            .last()
                            .is_some_and(|&(ms, n)| ms >= chunk.time1 || n >= round_number)
                        {
                            return Err(Error::Round);
                        }
                        self.rounds.push((chunk.time1, round_number));
                    }
                }
                ReplayEvent::Records(rows) => self.packet(*rows)?,
                _ => {}
            }
            Ok(())
        })
    }

    fn packet(&mut self, rows: ReplayRecords<'_>) -> Result<(), Error> {
        if !rows.wire_routes.groups_rpc_arguments()
            || !EXTRA.iter().all(|r| rows.wire_routes.contains(r))
        {
            return Err(Error::Incomplete);
        }
        let decoder = self.decoder.ok_or(Error::Incomplete)?;
        for actor in rows.actors {
            if actor.event == "open"
                && actor.class_path.as_deref()
                    == Some(crate::classes::Agent::Vampire.character_class())
            {
                self.vampires.insert(actor.actor_net_guid, actor.clone());
            }
        }
        let actors = self.health.actors();
        // A pool property and an owner change can share a packet. Advance
        // the attachment at the first row of each checked call.
        let mut observations = rows.wire_values.ok_or(Error::Incomplete)?.iter().peekable();
        for (i, row) in rows.fields.iter().enumerate() {
            let ordinal = self.fields + i as u64;
            if let Some(write) = self
                .health
                .ownership(row, rows.schema, ordinal, |kind, class| {
                    kind == health::EvidenceKind::Instigator
                        && !kind.relevant(class)
                        && (crate::classes::lookup(class).is_some()
                            || matches!(
                                crate::classes::Asset::identify(class),
                                Some(crate::classes::Asset::Armor(_))
                            ))
                })
            {
                self.extra.push(write);
            }
            if let Some(mut p) = signals::property(
                decoder,
                rows.schema,
                row,
                ordinal,
                actors,
                self.vampires.get(&row.actor_net_guid),
            ) {
                if p.event.kind_label == "regen_pool" {
                    p.event.target_actor_guid =
                        self.armor.get(&row.actor_net_guid).and_then(|a| a.owner);
                }
                self.pending.push(p);
            }
            let Some(obs) = observations.next_if(|obs| obs.fields.start == i) else {
                continue;
            };
            if let Ok(Value::GameplayEffects { delta, .. }) = &obs.value {
                for item in &delta.changed_items {
                    self.magnitudes.push(definitions::magnitude(item));
                }
            }
            if !EXTRA.contains(obs.route) {
                continue;
            }
            let fields = obs.source(rows.fields).ok_or(Error::Incomplete)?;
            let first = fields.first().ok_or(Error::Incomplete)?;
            self.counts.get_mut(obs.route).observe(fields, &obs.value);
            if recon::ROUTES.contains(obs.route) {
                self.recon.observe(first, ordinal, obs, &mut self.pending)?;
                continue;
            }
            let actor = first.actor_net_guid;
            match &obs.value {
                Ok(Value::DeclaredRpc(call)) if obs.route == Route::DeclaredRpc => {
                    signals::call(
                        call,
                        actors,
                        first,
                        ordinal,
                        self.armor.get(&actor).copied().unwrap_or_default(),
                        &mut self.pending,
                    );
                }
                Ok(Value::Armor(update)) if Routes::ARMOR.contains(obs.route) => {
                    let attachment = self.armor.entry(actor).or_default();
                    let (label, target, life) = match *update {
                        ArmorUpdate::SetOwner { actor_net_guid, .. } => {
                            attachment.owner = Some(actor_net_guid);
                            attachment.changed = Some(ordinal);
                            ("shield_attach", attachment.owner, None)
                        }
                        ArmorUpdate::ClearOwner => {
                            attachment.changed = Some(ordinal);
                            ("shield_clear", attachment.owner.take(), None)
                        }
                        ArmorUpdate::SetLife { life, .. } => {
                            ("shield_life", attachment.owner, life)
                        }
                        _ => return Err(Error::Incomplete),
                    };
                    if let Some(p) = signals::armor(actors, first, ordinal, label, target, life) {
                        self.pending.push(p);
                    }
                }
                Err(_) if Routes::ARMOR.contains(obs.route) => {
                    self.armor.insert(
                        actor,
                        Attachment {
                            owner: None,
                            changed: Some(ordinal),
                        },
                    );
                }
                Err(_) => {}
                _ => return Err(Error::Incomplete),
            }
        }
        if observations.next().is_some() {
            return Err(Error::Incomplete);
        }
        self.fields += rows.fields.len() as u64;
        Ok(())
    }

    pub fn finish(mut self, summary: &ReplaySummary) -> Result<StatusesReport, Error> {
        if let Some(error) = self.error {
            return Err(error);
        }
        let counts = summary.wire_counts.as_ref().ok_or(Error::Incomplete)?;
        if self.chunks != summary.event_chunks
            || !counts.routes.groups_rpc_arguments()
            || !EXTRA
                .iter()
                .all(|r| counts.routes.contains(r) && counts.get(r) == self.counts.get(r))
        {
            return Err(Error::Incomplete);
        }
        let (history, actors) = self.health.finish_with_actors(summary)?;
        let effects = self.effects.finish(summary)?;
        definitions::effects(&actors, &effects, &self.magnitudes, &mut self.pending)?;
        definitions::health(&history, &mut self.pending);
        let evidence = history
            .evidence()
            .iter()
            .filter(|e| e.kind != health::EvidenceKind::TransformTime)
            .chain(&self.extra)
            .collect();
        Ok(assemble(self.pending, &actors, evidence, &self.rounds))
    }
}
