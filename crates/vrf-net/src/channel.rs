#![forbid(unsafe_code)]

//! Preambles and actor channel lifetimes. Only a complete open can replace an
//! actor. A pending partial open is associated with the actor it displaced,
//! even when another open arrives in the same packet.

use crate::replication::Packet;
use crate::{ActorChannelState, BlockEvent, BlockSink, BunchHeader, NetStats};
use vrf_base::{Cursor, Fault, MAX_GUID_COUNT};
use vrf_records::{NetGuid, SchemaError};

pub const PLAYER_CONTROLLER_LEAF: &str = "BaseReplayController";

#[derive(Clone, Copy)]
pub(crate) struct Actor {
    pub(crate) guid: NetGuid,
    pub(crate) archetype: NetGuid,
    opening: bool,
}

#[derive(Default)]
pub(crate) struct Channel {
    pub(crate) bunches: u64,
    actor: Option<Actor>,
}

impl Channel {
    /// Bind a pending partial to the current actor, if any. Opening a new
    /// actor replaces this marker, independently of packet identity.
    pub(crate) fn mark_opening(&mut self) {
        if let Some(actor) = self.actor.as_mut() {
            actor.opening = true;
        }
    }

    pub(crate) fn discard_opening(&mut self, stats: &mut NetStats) {
        if self.actor.is_some_and(|actor| actor.opening) {
            self.failed_open(stats);
        }
    }

    pub(crate) fn failed_open(&mut self, stats: &mut NetStats) {
        stats.failed_reopens_while_open += u64::from(self.actor.take().is_some());
    }

    pub(crate) fn abandon_open(&mut self, header: &BunchHeader, stats: &mut NetStats) {
        if header.open && (!header.partial || header.partial_initial) {
            if header.partial_completed {
                self.discard_opening(stats);
            } else {
                self.failed_open(stats);
            }
        }
    }

    pub(crate) fn close(&mut self) -> Option<NetGuid> {
        self.actor.take().map(|actor| actor.guid)
    }

    /// Consume any declared preamble, including in a zero-length window.
    /// A failed read charges the entire bunch, while a valid GUID list on
    /// an unopened channel leaves only the remaining content unclassified.
    #[inline]
    pub(crate) fn prepare<S: BlockSink + ?Sized>(
        &mut self,
        header: &BunchHeader,
        input: &mut Cursor<'_>,
        stats: &mut NetStats,
        packet: &mut Packet<'_, S>,
    ) -> Result<Option<Actor>, S::Error> {
        if !(header.open || header.has_package_map_exports || header.has_must_be_mapped_guids) {
            return Ok(self.content(input, stats));
        }
        match preamble(header, input, stats, packet) {
            Err(()) => {
                stats.bunch_header_failures += 1;
                stats.skipped_bits += input.len_bits();
                self.abandon_open(header, stats);
                return Ok(None);
            }
            Ok(Preamble::Export) => {
                stats.package_map_exports += 1;
                self.abandon_open(header, stats);
                return Ok(None);
            }
            Ok(Preamble::Open(state)) => {
                stats.actor_opens += 1;
                packet.emit(BlockEvent::ActorOpen(&state))?;
                stats.channel_reopens_while_open += u64::from(self.actor.is_some());
                self.actor = Some(Actor {
                    guid: state.actor_net_guid,
                    archetype: state.archetype_net_guid,
                    opening: false,
                });
            }
            Ok(Preamble::Data) => {}
        }
        Ok(self.content(input, stats))
    }

    #[inline]
    fn content(&self, input: &Cursor<'_>, stats: &mut NetStats) -> Option<Actor> {
        if self.actor.is_none() && !input.at_end() {
            stats.bunches_on_unopened_channel += 1;
            stats.unopened_channel_bits += input.remaining();
        }
        self.actor
    }
}

enum Preamble {
    Data,
    Export,
    Open(ActorChannelState),
}

#[cold]
fn preamble<S: BlockSink + ?Sized>(
    header: &BunchHeader,
    input: &mut Cursor<'_>,
    stats: &mut NetStats,
    packet: &mut Packet<'_, S>,
) -> Result<Preamble, ()> {
    if header.has_package_map_exports {
        package_map(input, stats, packet)?;
        return Ok(Preamble::Export);
    }
    if header.has_must_be_mapped_guids {
        let count = input.read_u16().map_err(|_| ())?;
        for _ in 0..count {
            input.packed().map_err(|_| ())?;
            stats.must_be_mapped_guids += 1;
        }
    }
    if !header.open {
        return Ok(Preamble::Data);
    }
    let actor = packet.object(input, false).map_err(|_| ())?;
    if !actor.is_valid() {
        return Err(());
    }
    let mut state = ActorChannelState {
        actor_net_guid: actor,
        channel_index: header.channel_index,
        open_packet_id: header.packet_id,
        ..ActorChannelState::default()
    };
    if actor.is_dynamic() {
        stats.actor_opens_missing_spawn += u64::from(input.at_end());
        spawn(&mut state, input, packet).map_err(|_| ())?;
    }
    Ok(Preamble::Open(state))
}

fn package_map<S: BlockSink + ?Sized>(
    input: &mut Cursor<'_>,
    stats: &mut NetStats,
    packet: &mut Packet<'_, S>,
) -> Result<(), ()> {
    if input.read_bit().map_err(|_| ())? {
        stats.rep_layout_export_bunches += 1;
        stats.framing_residuals.rep_layout_export_bits += input.len_bits();
        return Ok(());
    }
    let count = input.read_u32().map_err(|_| ())?;
    if count > MAX_GUID_COUNT {
        return Err(());
    }
    for _ in 0..count {
        packet.object(input, true).map_err(|_| ())?;
        stats.exported_guids += 1;
    }
    if !input.at_end() {
        stats.framing_residuals.package_map_tails += 1;
        stats.framing_residuals.package_map_tail_bits += input.remaining();
    }
    Ok(())
}

fn spawn<S: BlockSink + ?Sized>(
    state: &mut ActorChannelState,
    input: &mut Cursor<'_>,
    packet: &mut Packet<'_, S>,
) -> Result<(), SchemaError> {
    state.archetype_net_guid = packet.object(input, false)?;
    state.level_guid = packet.object(input, false)?;
    state.spawn_location = Some(vector(input, 0.)?);
    if input.read_bit()? {
        state.spawn_rotation = Some(input.read_rotator(16)?);
    }
    state.spawn_scale = Some(vector(input, 1.)?);
    state.spawn_velocity = Some(vector(input, 0.)?);

    // The controller may end immediately after spawn. If any bits remain,
    // its full player-index byte is part of the open, before any blocks.
    if !input.at_end()
        && [state.archetype_net_guid, state.actor_net_guid]
            .into_iter()
            .filter_map(|guid| packet.path(guid))
            .any(controller_path)
    {
        input.skip_bits(8)?;
    }
    Ok(())
}

fn vector(input: &mut Cursor<'_>, default: f64) -> Result<[f64; 3], Fault> {
    if !input.read_bit()? {
        return Ok([default; 3]);
    }
    if input.read_bit()? {
        input.read_packed_vector(10)
    } else {
        input.read_vector()
    }
}

fn controller_path(path: &str) -> bool {
    let leaf = path.rsplit(['/', '.']).next().unwrap_or_default();
    let name = leaf.strip_prefix("Default__").unwrap_or(leaf);
    matches!(
        name.strip_suffix("_C").unwrap_or(name),
        PLAYER_CONTROLLER_LEAF | "BaseJanusController"
    )
}

#[cfg(test)]
mod tests {
    use super::controller_path;

    #[test]
    fn only_exact_controller_spellings_trigger_the_extra_byte() {
        for name in ["BaseReplayController", "BaseJanusController"] {
            for prefix in [
                "",
                "Default__",
                "/Game/Actors/",
                "/Game/Actors/Other.Default__",
            ] {
                for suffix in ["", "_C"] {
                    assert!(controller_path(&format!("{prefix}{name}{suffix}")));
                }
            }
        }
        for path in [
            "BasePlayerController",
            "BaseReplayController2",
            "BaseReplayController.Child",
            "basejanuscontroller",
            "BaseReplayController_C_0",
        ] {
            assert!(!controller_path(path));
        }
    }
}
