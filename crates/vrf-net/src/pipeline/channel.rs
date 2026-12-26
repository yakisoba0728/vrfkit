//! Channel lifecycle: open, close, and the two bunch-level GUID preambles.
//!
//! An open bunch carries the actor GUID (and, for a dynamic actor, the spawn
//! block in [`super::spawn`]) ahead of its content blocks; a close carries only
//! the header flag. This runs at most a few thousand times per replay; the
//! per-block hot path is [`super::framing`].

use vrf_bitio::BitReader;

use crate::bunch::RawBunchHeader;
use crate::error::{NetError, Result};
use crate::net_guid;
use crate::stats::NetStats;
use crate::types::{MAX_GUID_COUNT, NetworkGuid};

use super::spawn;
use super::{ActorChannelState, ChannelTable, OpenActor, PLAYER_CONTROLLER_LEAF, ReplicationSink};

/// Whether `path` names the replay controller, in any of the spellings the
/// same asset arrives under:
///
/// | source | string |
/// |---|---|
/// | net field export group path | `/Game/Characters/_Core/BaseReplayController.BaseReplayController_C` |
/// | NetGUID path (package-map export) | `/Game/Characters/_Core/BaseReplayController` |
/// | archetype GUID path (class default object) | `Default__BaseReplayController_C` |
/// | `/_Core/` elided alias | `/Game/Characters/BaseReplayController` |
///
/// 12.01-12.06 name it BaseJanusController, also accepted. A miss is silent:
/// the byte stays unread and the bunch's blocks shift by 8 bits, surfacing
/// only as one malformed block.
pub(super) fn is_player_controller_path(path: &str) -> bool {
    let segment = path.rsplit('/').next().unwrap_or(path);
    // `Asset.Class_C` -> `Class_C`; a bare segment is unchanged.
    let class = segment.rsplit('.').next().unwrap_or(segment);
    let class = class.strip_prefix("Default__").unwrap_or(class);
    let class = class.strip_suffix("_C").unwrap_or(class);
    matches!(class, PLAYER_CONTROLLER_LEAF | "BaseJanusController")
}

/// Whether this channel's actor or archetype path, from the sink's cache,
/// names the replay controller: Unreal writes a 1-byte player index between
/// the spawn data and the first content block only for a dynamic
/// PlayerController.
fn is_player_controller_channel<S: ReplicationSink + ?Sized>(
    actor_net_guid: NetworkGuid,
    archetype_net_guid: NetworkGuid,
    sink: &S,
) -> bool {
    [archetype_net_guid, actor_net_guid]
        .into_iter()
        .filter_map(|guid| net_guid::object_path(sink, guid))
        .any(is_player_controller_path)
}

/// Read a package-map export bunch: a run of GUID declarations with paths.
///
/// A RepLayout export is an unimplemented variant: skipped whole, counted on
/// its own line, `Ok`. An impossible GUID count loses every declaration
/// after it: `Err`, so the caller counts it and tallies the bits.
pub(super) fn read_package_map_exports<S: ReplicationSink + ?Sized>(
    payload: &mut BitReader<'_>,
    stats: &mut NetStats,
    sink: &mut S,
) -> Result<()> {
    let has_rep_layout_export = payload.read_bit()?;
    if has_rep_layout_export {
        stats.rep_layout_export_bunches += 1;
        stats.framing_residuals.rep_layout_export_bits += payload.len_bits();
        payload.skip_remaining();
        return Ok(());
    }

    let num_guids = payload.read_i32()?;
    // A negative count casts above 2^31, so the one test rejects it too.
    if num_guids as u32 > MAX_GUID_COUNT {
        return Err(NetError::InvalidGuidCount {
            count: num_guids,
            max: MAX_GUID_COUNT,
        });
    }

    for _ in 0..num_guids {
        let _ = net_guid::internal_load_object(payload, true, 0, sink)?;
        stats.exported_guids += 1;
    }
    if !payload.at_end() {
        stats.framing_residuals.package_map_tails += 1;
        stats.framing_residuals.package_map_tail_bits += payload.bits_remaining();
    }
    Ok(())
}

/// Consume the must-be-mapped GUID list that precedes the content blocks.
pub(super) fn read_must_be_mapped_guids(
    payload: &mut BitReader<'_>,
    stats: &mut NetStats,
) -> Result<()> {
    let count = payload.read_u16()?;
    for _ in 0..count {
        let _guid = payload.read_int_packed()?;
        stats.must_be_mapped_guids += 1;
    }
    Ok(())
}

/// Read the actor GUID (and spawn block, when dynamic) that opens a channel.
/// Missing or invalid actor data abandons the same complete bunch window.
pub(super) fn handle_channel_open<S: ReplicationSink + ?Sized>(
    header: &RawBunchHeader,
    payload: &mut BitReader<'_>,
    channels: &mut ChannelTable,
    stats: &mut NetStats,
    sink: &mut S,
) -> Option<()> {
    let ch_index = header.ch_index;

    let actor_net_guid = net_guid::internal_load_object(payload, false, 0, sink).ok()?;

    if !actor_net_guid.is_valid() {
        return None;
    }
    let mut state = ActorChannelState {
        channel_index: ch_index,
        is_open: true,
        actor_net_guid,
        open_packet_id: header.packet_id,
        ..Default::default()
    };

    // A dynamic actor's spawn block is mandatory: a payload that ends here
    // fails the read, and is counted apart.
    if actor_net_guid.is_dynamic() {
        if payload.at_end() {
            stats.actor_opens_missing_spawn += 1;
        }
        spawn::read_dynamic_spawn_data(payload, &mut state, sink).ok()?;
        // ReadNetPlayerIndex is part of the open. A controller can end
        // immediately after spawn, but a partial index fails the open before
        // a callback or channel replacement can make the new actor visible.
        if !payload.at_end()
            && is_player_controller_channel(actor_net_guid, state.archetype_net_guid, sink)
        {
            payload.read_u8().ok()?;
        }
    }

    stats.actor_opens += 1;
    sink.on_actor_open(&state);
    // The row already exists (its bunch counter was bumped): `entry`, since an
    // `insert` would reset it.
    let slot = channels.get_or_insert_default(ch_index);
    // A reopen over a live actor stands and is counted, with no close
    // fabricated (see `NetStats::channel_reopens_while_open`).
    let actor = OpenActor {
        actor_net_guid,
        archetype_net_guid: state.archetype_net_guid,
        pending_reopen: false,
    };
    if slot.actor.replace(actor).is_some() {
        stats.channel_reopens_while_open += 1;
    }
    Some(())
}

/// Mark a channel closed and notify the sink. A channel that is already closed
/// is left alone so a repeated close does not double-count.
pub(super) fn handle_channel_close<S: ReplicationSink + ?Sized>(
    header: &RawBunchHeader,
    channels: &mut ChannelTable,
    stats: &mut NetStats,
    sink: &mut S,
) {
    let Some(ch) = channels
        .get_mut(header.ch_index)
        .and_then(|s| s.actor.take())
    else {
        return;
    };
    stats.actor_closes += 1;
    sink.on_actor_close(header.ch_index, ch.actor_net_guid, header.b_dormant);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every spelling of the controller asset in the corpus must normalise to
    /// the same leaf, and nothing else may.
    #[test]
    fn controller_path_spellings_all_normalise() {
        for path in [
            "/Game/Characters/_Core/BaseReplayController.BaseReplayController_C",
            "/Game/Characters/_Core/BaseReplayController",
            "Default__BaseReplayController_C",
            "/Game/Characters/BaseReplayController",
            "BaseReplayController",
            "/Game/Characters/_Core/BaseJanusController.BaseJanusController_C",
            "/Game/Characters/_Core/BaseJanusController",
            "Default__BaseJanusController_C",
            "BaseJanusController",
        ] {
            assert!(is_player_controller_path(path), "{path}");
        }
        for path in [
            "",
            "/Game/Characters/_Core/BaseReplayControllerExtra",
            "/Game/Characters/_Core/PlayerController.PlayerController_C",
            "Default__BaseReplayController_D",
            "Default__BaseJanusController_D",
            "BaseJanusControllerExtra",
        ] {
            assert!(!is_player_controller_path(path), "{path}");
        }
    }
}
