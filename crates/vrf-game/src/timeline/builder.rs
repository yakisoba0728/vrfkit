#![forbid(unsafe_code)]

use super::{
    Category, EventMask, MAX_EVENTS, NO_PACKET, Payload, TimelineReport, collect::Collect,
};
use crate::{
    GameplayEvent, GameplayKind, ability_casts, agent_mechanics, buy_requests, crosshair, doors,
    firing, footsteps, gadgets, interactables, loot, match_flow, mechanics, pings, review,
    spike_actions, spotting, statuses, vision_effects, voice_cosmetics, zoom,
};
use vrf_engine::{
    MovementMode, ReadOptions, RecordOrder, RecordSink, ReplayEvent, ReplaySummary, ReplayVisitor,
};
use vrf_records::FxHashMap;

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("non-finite timeline clock")]
    Clock,
    #[error("timeline event limit or allocation capacity exceeded")]
    Limit,
    #[error("missing or inconsistent timeline packet coordinates")]
    Incomplete,
    #[error("{category:?} projection failed: {source}")]
    Projection {
        category: Category,
        #[source]
        source: Box<dyn std::error::Error + Send + Sync>,
    },
    #[error("shared review failed: {0}")]
    Review(#[from] review::Error),
}

impl Error {
    pub(super) fn projection(
        category: Category,
        source: impl std::error::Error + Send + Sync + 'static,
    ) -> Self {
        Self::Projection {
            category,
            source: Box::new(source),
        }
    }
}

/// One dispatch entry per selected observer. Disabled observers are neither
/// constructed nor visited. The engine owns all packet and schema borrows.
trait Layer: Send {
    fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error>;
    fn collect(
        self: Box<Self>,
        summary: &ReplaySummary,
        out: &mut TimelineReport,
    ) -> Result<(), Error>;
}

macro_rules! layer {
    ($builder:ty, $category:ident) => {
        impl Layer for $builder {
            fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
                self.observe(event)
                    .map(|_| ())
                    .map_err(|e| Error::projection(Category::$category, e))
            }
            fn collect(
                self: Box<Self>,
                summary: &ReplaySummary,
                out: &mut TimelineReport,
            ) -> Result<(), Error> {
                RecordSink::finish(*self, summary)
                    .map_err(|e| Error::projection(Category::$category, e))?
                    .collect_into(out)
            }
        }
    };
}

layer!(firing::Builder, Firing);
layer!(spike_actions::Builder, SpikeActions);
layer!(footsteps::Builder, Footsteps);
layer!(vision_effects::Builder, VisionEffects);
layer!(crosshair::Builder, Crosshair);
layer!(pings::Builder, Pings);
layer!(zoom::Builder, Zoom);
layer!(ability_casts::Builder, AbilityCasts);
layer!(interactables::Builder, Interactables);
layer!(doors::Builder, Doors);
layer!(statuses::Builder, Statuses);
layer!(spotting::Capture, Spotting);
layer!(buy_requests::Builder, BuyRequests);
layer!(loot::Builder, Loot);
layer!(voice_cosmetics::Builder, VoiceCosmetics);

impl Layer for review::Builder {
    fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        Ok(self.observe(event)?)
    }
    fn collect(
        self: Box<Self>,
        summary: &ReplaySummary,
        out: &mut TimelineReport,
    ) -> Result<(), Error> {
        self.finish(summary)?.collect_into(out)
    }
}

// These observers append rows during a packet, then resolve their rounds
// in place at EOF. Save actual packet IDs now, never infer them from time.
#[derive(Default)]
struct Anchored<B> {
    inner: B,
    first: Vec<u32>,
    second: Vec<u32>,
}

macro_rules! anchored {
    ($module:ident, $category:ident, $a:ident => $ta:ident, $b:ident => $tb:ident) => {
        impl Layer for Anchored<$module::Builder> {
            fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
                self.inner
                    .observe(event)
                    .map_err(|e| Error::projection(Category::$category, e))?;
                if let ReplayEvent::Records(rows) = event {
                    let history = &self.inner.history;
                    if self.first.len() != history.$a.len() || self.second.len() != history.$b.len()
                    {
                        let packet = rows
                            .fields
                            .first()
                            .map(|r| r.packet_id)
                            .or_else(|| rows.actors.first().map(|r| r.packet_id))
                            .or_else(|| rows.movement.first().map(|r| r.packet_id))
                            .ok_or(Error::Incomplete)?;
                        // RecordOrder covers fields and actors. Movement-only
                        // packets must also leave the native sentinel free.
                        if packet == NO_PACKET
                            || rows.movement.iter().any(|m| m.packet_id != packet)
                        {
                            return Err(Error::Incomplete);
                        }
                        self.first.resize(history.$a.len(), packet);
                        self.second.resize(history.$b.len(), packet);
                    }
                }
                Ok(())
            }

            fn collect(
                self: Box<Self>,
                summary: &ReplaySummary,
                out: &mut TimelineReport,
            ) -> Result<(), Error> {
                let h = self
                    .inner
                    .finish(summary)
                    .map_err(|e| Error::projection(Category::$category, e))?;
                if self.first.len() != h.$a.len() || self.second.len() != h.$b.len() {
                    return Err(Error::Incomplete);
                }
                for (row, packet) in h.$a.into_iter().zip(self.first) {
                    out.push(row.time_ms, packet, Payload::$ta(row))?;
                }
                for (row, packet) in h.$b.into_iter().zip(self.second) {
                    out.push(row.time_ms, packet, Payload::$tb(row))?;
                }
                Ok(())
            }
        }
    };
}

anchored!(match_flow, MatchFlow, events => Flow, orbs => Orb);
anchored!(mechanics, Mechanics, transitions => Posture, weapons => Weapon);

#[derive(Default)]
struct Gadgets {
    inner: gadgets::Builder,
    openings: FxHashMap<u32, (u32, u32)>,
}

impl Layer for Gadgets {
    fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        self.inner
            .observe(event)
            .map_err(|e| Error::projection(Category::Gadgets, e))?;
        if let ReplayEvent::Records(rows) = event {
            for (actor, class) in crate::classes::opens(*rows) {
                if gadgets::GadgetKind::from_class_path(class.path).is_some() {
                    self.openings
                        .entry(actor.actor_net_guid)
                        .or_insert((actor.time_ms, actor.packet_id));
                }
            }
        }
        Ok(())
    }
    fn collect(
        self: Box<Self>,
        summary: &ReplaySummary,
        out: &mut TimelineReport,
    ) -> Result<(), Error> {
        let report = self
            .inner
            .finish(summary)
            .map_err(|e| Error::projection(Category::Gadgets, e))?;
        for row in report.gadgets {
            let &(time, packet) = self
                .openings
                .get(&row.actor_net_guid)
                .filter(|(ms, _)| *ms == row.spawn_ms)
                .ok_or(Error::Incomplete)?;
            out.push(time, packet, Payload::Gadget(Box::new(row)))?;
        }
        Ok(())
    }
}

/// A single-use record sink. Use [Self::requirements] when sharing the reader.
/// Results are deferred until the reader calls [RecordSink::finish].
pub struct Builder {
    options: ReadOptions,
    branch: Option<String>,
    order: RecordOrder,
    native: u64,
    failed: bool,
    layers: Vec<Box<dyn Layer>>,
    agent: Option<Box<agent_mechanics::Collector>>,
    report: TimelineReport,
}

impl Builder {
    pub fn new(mask: EventMask) -> Self {
        let mut plan = Self {
            options: crate::counts_only(),
            branch: None,
            order: RecordOrder::default(),
            native: 0,
            failed: false,
            layers: Vec::new(),
            agent: None,
            report: TimelineReport {
                enabled: mask,
                counts: Category::ALL
                    .iter()
                    .copied()
                    .filter(|c| mask.contains(c.mask()))
                    .map(|c| (c, 0))
                    .collect(),
                events: Vec::new(),
            },
        };
        if mask.intersects(EventMask::DAMAGE | EventMask::SPIKE | EventMask::ECONOMY) {
            let selection = review::Selection {
                combat: mask.contains(EventMask::DAMAGE),
                spike: mask.contains(EventMask::SPIKE),
                economy: mask.contains(EventMask::ECONOMY),
                ..Default::default()
            };
            plan.include(selection.options());
            plan.layers.push(Box::new(review::Builder::new(selection)));
        }
        macro_rules! add {
            ($flag:ident, $ty:ty, $builder:ident => $options:expr) => {
                if mask.contains(EventMask::$flag) {
                    let $builder = Box::<$ty>::default();
                    plan.include($options);
                    plan.layers.push($builder);
                }
            };
            ($flag:ident, $module:ident) => {
                add!($flag, $module::Builder, b => b.requirements());
            };
        }
        add!(FIRING, firing);
        add!(SPIKE_ACTIONS, spike_actions::Builder, b => spike_actions::reader().options());
        add!(FOOTSTEPS, footsteps);
        add!(VISION_EFFECTS, vision_effects);
        add!(CROSSHAIR, crosshair);
        add!(PINGS, pings);
        add!(ZOOM, zoom);
        add!(ABILITY_CASTS, ability_casts);
        add!(INTERACTABLES, interactables);
        add!(DOORS, doors);
        add!(STATUSES, statuses);
        add!(GADGETS, Gadgets, b => b.inner.requirements());
        add!(MATCH_FLOW, Anchored<match_flow::Builder>, b => b.inner.requirements());
        add!(MECHANICS, Anchored<mechanics::Builder>, b => b.inner.requirements());
        add!(SPOTTING, spotting::Capture, b => spotting::reader().options());
        add!(BUY_REQUESTS, buy_requests);
        add!(LOOT, loot);
        add!(VOICE_COSMETICS, voice_cosmetics::Builder, b => voice_cosmetics::reader().options());
        if mask.contains(EventMask::AGENT_MECHANICS) {
            plan.include(agent_mechanics::reader().options());
            plan.agent = Some(Box::default());
        }
        plan
    }

    fn include(&mut self, other: ReadOptions) {
        use MovementMode::*;
        let movement = match (self.options.movement(), other.movement()) {
            (RowsWithWire, _) | (_, RowsWithWire) => RowsWithWire,
            (Rows, _) | (_, Rows) => Rows,
            _ => Counts,
        };
        self.options = self
            .options
            .with_movement(movement)
            .with_routes(self.options.routes().union(other.routes()));
    }

    pub fn requirements(&self) -> ReadOptions {
        self.options
    }
}

impl ReplayVisitor for Builder {
    type Error = Error;
    fn visit(&mut self, event: ReplayEvent<'_>) -> Result<(), Error> {
        // A caller driving the sink manually cannot publish a prefix after an
        // observer rejects a notification. The reader itself stops immediately.
        if self.failed {
            return Err(Error::Incomplete);
        }
        self.failed = true;
        crate::projection::enter(&mut self.branch, &event, Error::Incomplete)?;
        match &event {
            ReplayEvent::ContainerEvent(_) => {
                self.native = self.native.checked_add(1).ok_or(Error::Limit)?;
            }
            ReplayEvent::Records(rows) => {
                self.order.record(*rows).ok_or(Error::Incomplete)?;
            }
            _ => {}
        }
        if self.report.enabled.contains(EventMask::GAMEPLAY) {
            self.report.gameplay(&event)?;
        }
        for layer in &mut self.layers {
            layer.observe(&event)?;
        }
        // The collector takes ownership of the notification. Move it last
        // so the other observers need no clones of native event metadata.
        if let Some(agent) = &mut self.agent {
            agent
                .visit(event)
                .map_err(|e| Error::projection(Category::AgentMechanics, e))?;
        }
        self.failed = false;
        Ok(())
    }
}

impl RecordSink for Builder {
    type Output = TimelineReport;
    fn finish(mut self, summary: &ReplaySummary) -> Result<TimelineReport, Error> {
        if summary.non_finite_frame_times != 0 {
            return Err(Error::Clock);
        }
        if self.failed
            || self.branch.as_deref() != Some(crate::projection::branch(summary))
            || self.native != summary.event_chunks
            || !self
                .order
                .covers(summary.field_rows, summary.actor_rows, summary.packets)
        {
            return Err(Error::Incomplete);
        }
        for layer in self.layers {
            layer.collect(summary, &mut self.report)?;
        }
        if let Some(agent) = self.agent {
            agent.finish().collect_into(&mut self.report)?;
        }
        self.report
            .events
            .sort_unstable_by_key(super::TimelineEvent::key);
        Ok(self.report)
    }
}

impl TimelineReport {
    fn gameplay(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        let mut emit = |time_ms, packet_id, kind| {
            let ordinal = self.events.len() as u64;
            self.push(
                time_ms,
                packet_id,
                Payload::Gameplay(GameplayEvent {
                    ordinal,
                    time_ms,
                    kind,
                }),
            )
        };
        let invalid = |e| Error::projection(Category::Gameplay, e);
        match event {
            ReplayEvent::ContainerEvent(chunk) => {
                if let Some(observation) =
                    crate::native_event_with_activity(chunk).map_err(invalid)?
                {
                    emit(observation.time_ms(), NO_PACKET, observation.kind)?;
                }
            }
            ReplayEvent::Records(rows) => {
                for row in rows.fields {
                    if let Some(phase) = crate::events::phase(row).map_err(invalid)? {
                        emit(
                            row.time_ms,
                            row.packet_id,
                            GameplayKind::RoundPhaseObserved(phase),
                        )?;
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }

    pub(super) fn push(
        &mut self,
        time_ms: u32,
        packet_id: u32,
        payload: Payload,
    ) -> Result<(), Error> {
        if self.events.len() >= MAX_EVENTS {
            return Err(Error::Limit);
        }
        self.events.try_reserve(1).map_err(|_| Error::Limit)?;
        let count = self
            .counts
            .get_mut(&payload.tag().category())
            .ok_or(Error::Incomplete)?;
        let sequence = *count as u64;
        *count += 1;
        self.events.push(super::TimelineEvent {
            time_ms,
            packet_id,
            sequence,
            payload,
        });
        Ok(())
    }
}
