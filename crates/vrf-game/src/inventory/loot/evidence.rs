#![forbid(unsafe_code)]

//! The two projections use the same main-stream item and round evidence.
//! A failed match join leaves RPC observations intact and rounds unknown.
use super::Error;
use crate::{
    MatchBuilder, MatchError, MatchSummary, context::Context, counters::Origin, items, projection,
};
use vrf_decode::wire::reflection::{Body, Decoder, Scope};
use vrf_engine::{ReplayEvent, ReplaySummary};
use vrf_records::{FieldRecord, PacketSchema};

pub(crate) const ROUTES: vrf_decode::Routes = vrf_decode::Routes::GAMEPLAY
    .union(vrf_decode::Routes::only(crate::lives::Builder::WIRE_ROUTES));

#[derive(Default)]
pub(crate) struct Evidence {
    pub context: Context,
    game: MatchBuilder,
    items: items::Builder,
    events: u64,
    error: Option<Error>,
}

impl Evidence {
    pub fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<Option<u64>, Error> {
        sticky!(self, {
            let base = match (self.context.stream.branch.is_some(), event) {
                (false, ReplayEvent::Metadata(header)) => {
                    self.context
                        .start(&header.header.replay_version.branch)
                        .ok_or(Error::Unsupported)?;
                    None
                }
                (true, ReplayEvent::ContainerEvent(_)) => {
                    self.events += 1;
                    None
                }
                (true, ReplayEvent::Records(rows)) => {
                    Some(self.context.record(*rows).ok_or(Error::Incomplete)?)
                }
                (true, ReplayEvent::Checkpoint(_)) => None,
                _ => return Err(Error::Incomplete),
            };
            // MatchBuilder retains its first error through finish.
            let _ = self.game.observe(event);
            self.items.observe(event, base, &self.context);
            Ok(base)
        })
    }

    pub fn decoder(&self) -> Option<Decoder> {
        Decoder::for_branch(self.context.stream.branch.as_deref()?)
    }

    pub fn finish(
        self,
        replay: &ReplaySummary,
    ) -> Result<(Context, Result<MatchSummary, MatchError>, items::History), Error> {
        projection::check_clock(self.error, replay, Error::Clock)?;
        if self.events != replay.event_chunks
            || !self.context.stream.complete(replay, Origin::FirstWrite)
        {
            return Err(Error::Incomplete);
        }
        let game = self.game.finish(replay);
        let items = self
            .items
            .finish(replay, &self.context, game.as_ref().ok(), None);
        Ok((self.context, game, items))
    }

    pub fn marker(&self, schema: PacketSchema<'_>, row: &FieldRecord, name: &str) -> bool {
        row.object_net_guid.is_none()
            && self.context.actors().class_at(row).is_some_and(|path| {
                row.group_path
                    .strip_suffix(vrf_records::CLASS_NET_CACHE_SUFFIX)
                    == Some(path)
            })
            && row.compatible_checksum.is_none()
            && row.bit_count == 0
            && row.raw_bits.is_none()
            && row.value.is_none()
            && row.field_name.as_deref() == Some(name)
            && self.decoder().is_some_and(|decoder| {
                decoder
                    .method_bindings(&row.group_path, row.handle, Scope::Main)
                    .any(|m| {
                        m.name == name
                            && !m.component
                            && m.body == Body::ZeroBits
                            && schema.slot_count(&row.group_path) == Some(m.slots)
                            && schema.field(&row.group_path, row.handle)
                                == Some((name, m.compatible_checksum))
                    })
            })
    }
}
