//! Main-stream gameplay summary on stdout. No account subjects, native IDs,
//! file paths or names from the replay metadata enter the output.

use std::io::{self, Write};

use crate::gameplay::{
    self, CustodyInterval, CustodySource, Death, DeathIdentity, DeathRound, KillMatch,
    KillObservation, MatchSummary, PlayedRound, RewardEnd, RewardLedger, RewardLife, SiteSource,
    SpikeHolder, Team,
};
use crate::json::{Object, Optional, ascii};
use crate::{ReadError, ReplayError, ReplaySummary, ValidationVerdict};

pub(crate) fn run(file: &str, json: bool) -> Result<(), ReplayError> {
    let (game, replay) = gameplay::read_path(file).map_err(|e| match e {
        ReadError::Replay(e) => e,
        ReadError::Consumer(e) => e.into(),
        ReadError::InputLimit { .. } => io::Error::other(e).into(),
    })?;
    let rewards = game
        .rewards
        .as_ref()
        .ok_or(gameplay::MatchError::Incomplete)?;
    let mut out = io::stdout().lock();
    if json {
        writeln!(out, "{}", report(&game, rewards, &replay))?;
    } else {
        let rounds = &game.rounds;
        let ledger = &game.ledger;
        writeln!(out, "ReplayData blocks  {:?}", replay.block_verdict())?;
        writeln!(out, "Players            {}", game.roster.players().count())?;
        writeln!(
            out,
            "Teams observed     {}",
            game.roster.players().filter(|p| p.team().is_some()).count()
        )?;
        writeln!(out, "Played rounds      {}", rounds.played.len())?;
        writeln!(out, "Unplayed awards    {}", rounds.awarded.len())?;
        writeln!(out, "Native deaths      {}", ledger.deaths.len())?;
        writeln!(out, "KillData matches   {}", ledger.matched())?;
        writeln!(out, "Reward lives       {}", rewards.lives.len())?;
        writeln!(out, "Spike intervals    {}", game.custody.intervals.len())?;
        if !ledger.kill_data_supported {
            writeln!(out, "KillData has no measured route on this build.")?;
        } else if ledger.kill_data_parents == 0 {
            writeln!(out, "No KillData updates were observed.")?;
        }
        for round in &rounds.played {
            let (winner, result) = round
                .win
                .as_ref()
                .map_or(("-", "-"), |w| (w.winning_team.as_str(), w.result.as_str()));
            writeln!(
                out,
                "Played {:>2}  {:>8} ms  {winner:<4}  {result}",
                round.round_ordinal + 1,
                round.open_ms
            )?;
        }
    }
    Ok(())
}

fn number(out: &mut String, _: usize, value: u32) {
    use std::fmt::Write as _;
    let _ = write!(out, "{value}");
}

fn report(game: &MatchSummary, rewards: &RewardLedger, replay: &ReplaySummary) -> String {
    let mut out = String::new();
    let mut root = Object::begin(&mut out, 0);
    let ledger = &game.ledger;
    let counts = game.rounds.counts;
    let teams = game.roster.team_coverage;
    let verdict = match replay.block_verdict() {
        ValidationVerdict::Passed => "passed",
        ValidationVerdict::ValidationFailed => "failed",
        ValidationVerdict::NoContentBlocks => "no_content_blocks",
    };
    root.add("schema_version", 1)
        .add(
            "replay_build",
            ascii(&replay.metadata.header.replay_version.branch),
        )
        .object("coverage", |o| {
            o.add("block_verdict", ascii(verdict))
                .add("skipped_checkpoints", replay.skipped_checkpoint_chunks)
                .add("partial_rows", replay.partial_rows)
                .add("decode_errors", replay.decode_error_count)
                .add("unknown_events", game.unknown_events)
                .add("team_reports_supported", teams.supported)
                .add("kill_data_supported", ledger.kill_data_supported)
                .add("kill_data_parents", ledger.kill_data_parents);
        })
        .object("counts", |o| {
            o.add("players", game.roster.players().count())
                .add("team_pairs", teams.pairs)
                .add("unmatched_team_pairs", teams.unmatched_pairs)
                .add("unpaired_team_fields", teams.unpaired_fields)
                .add("played", game.rounds.played.len())
                .add("awarded", game.rounds.awarded.len())
                .add("deaths", ledger.deaths.len())
                .add("matched", ledger.matched())
                .add("unmatched_observations", ledger.unmatched().count())
                .add("actor_wakes", ledger.actor_wakes)
                .add("spike_owner_writes", game.custody.owner_writes)
                .add("spike_inventory_writes", game.custody.inventory_writes)
                .add("custody_intervals", game.custody.intervals.len())
                .add(
                    "unknown_holders",
                    game.custody
                        .intervals
                        .iter()
                        .filter(|r| r.holder == SpikeHolder::Unknown)
                        .count(),
                )
                .add("reward_windows", rewards.windows)
                .add("reward_lives", rewards.lives.len())
                .add("reward_actors", rewards.info_actors)
                .add("linked_reward_actors", rewards.linked_actors)
                .add(
                    "unobserved_reward_slots_truncated",
                    rewards.unobserved_slots_truncated,
                )
                .add("unknown_phases", counts.unknown_phases)
                .add("repeated_phases", counts.repeated_phases)
                .add("repeated_named_rpcs", counts.repeated_named_rpcs)
                .add("unstarted_final_rounds", counts.unstarted_final_rounds)
                .add("unplaced_starts", counts.unplaced_starts)
                .add("repeated_starts", counts.repeated_starts)
                .add("repeated_ceremonies", counts.repeated_ceremonies)
                .add("unresolved_ceremonies", counts.unresolved_ceremonies)
                .add("unplaced_spike_events", counts.unplaced_spike_events)
                .add("repeated_spike_values", counts.repeated_spike_values)
                .add("recovered_defuse_taps", counts.recovered_defuse_taps)
                .add("truncated_plant_calls", counts.truncated_plant_calls);
        })
        .array("players", game.roster.players(), |out, level, player| {
            let mut o = Object::begin(out, level);
            o.add("actor_net_guid", player.player_state_net_guid)
                .add(
                    "team",
                    Optional(player.team().map(|team| ascii(team.as_str()))),
                )
                .add("blue_reports", player.reports_for(Team::Blue))
                .add("red_reports", player.reports_for(Team::Red))
                .add("character_net_guid", Optional(player.character_net_guid()))
                .array(
                    "character_net_guids",
                    player.character_net_guids.iter().copied(),
                    number,
                );
            o.finish();
        })
        .array("conflicting_bodies", game.roster.conflicts(), number)
        .array("rounds", &game.rounds.played, |out, level, r| {
            let index = r
                .spike
                .plant_ms
                .and_then(|t| game.custody.carrier_index_at(t));
            round(out, level, r, index);
        })
        .array("custody", &game.custody.intervals, custody)
        .array("awarded", &game.rounds.awarded, |out, level, w| {
            let mut o = Object::begin(out, level);
            o.add("round_number", w.round_number)
                .add("winning_team", ascii(w.winning_team.as_str()))
                .add("winning_role", ascii(w.winning_role.as_str()))
                .add("result", ascii(w.result.as_str()));
            o.finish();
        })
        .array("deaths", &ledger.deaths, death)
        .array("kill_data", &ledger.observations, kill)
        .array("rewards", &rewards.lives, reward);
    root.finish();
    out
}

fn reward(out: &mut String, level: usize, row: &RewardLife) {
    use std::fmt::Write as _;
    let (reason, end) = match row.end {
        RewardEnd::Open => ("open", None),
        RewardEnd::Renamed(at) => ("renamed", Some(at)),
        RewardEnd::Truncated(at) => ("truncated", Some(at)),
    };
    let values = &row.values;
    let mut o = Object::begin(out, level);
    o.add("info_net_guid", row.info_net_guid)
        .add("player_state_net_guid", Optional(row.player_state_net_guid))
        .add("slot", values.index)
        .add("first_ms", row.first.time_ms)
        .add("first_parent_row", row.first.parent_row_ordinal)
        .add("last_ms", row.last.time_ms)
        .add("last_parent_row", row.last.parent_row_ordinal)
        .add("end", ascii(reason))
        .add(
            "end_parent_row",
            Optional(end.map(|p| p.parent_row_ordinal)),
        )
        .add("reward_name", Optional(values.name.as_deref().map(ascii)))
        .add("instances", Optional(values.instances))
        .add("grant_strategy", Optional(values.grant_strategy))
        .add("source", Optional(values.source))
        .array("word_bits", values.words, |out, _, word| {
            let _ = write!(out, "{}", Optional(word.map(u32::from_le_bytes)));
        });
    o.finish();
}

fn custody(out: &mut String, level: usize, row: &CustodyInterval) {
    let (source, ordinal) = match row.source {
        CustodySource::Owner(r) => ("owner", r),
        CustodySource::Instigator(r) => ("instigator", r),
        CustodySource::ActorOpen(r) => ("proxy_open", r),
        CustodySource::ActorClose(r) => ("proxy_close", r),
    };
    let (kind, instigator) = match row.holder {
        SpikeHolder::Player(_) => ("player", None),
        SpikeHolder::Proxy {
            instigator_field_row,
            ..
        } => ("proxy", Some(instigator_field_row)),
        SpikeHolder::Loose => ("loose", None),
        SpikeHolder::Unknown => ("unknown", None),
    };
    let carrier = row.holder.carrier();
    let mut o = Object::begin(out, level);
    o.add("round_number", Optional(row.round_number))
        .add("bomb_net_guid", row.bomb_net_guid)
        .add("from_ms", row.from_ms)
        .add("to_ms", Optional(row.to_ms))
        .add("packet_id", row.packet_id)
        .add("owner_net_guid", row.owner_net_guid)
        .add("owner_field_row", row.owner_field_row)
        .add("source", ascii(source))
        .add("source_row", ordinal)
        .add("holder_kind", ascii(kind))
        .add("instigator_field_row", Optional(instigator))
        .add(
            "carrier_pawn_guid",
            Optional(carrier.map(|c| c.pawn_net_guid)),
        )
        .add(
            "carrier_player_state_guid",
            Optional(carrier.map(|c| c.player_state_net_guid)),
        )
        .add("earlier_body", Optional(carrier.map(|c| c.earlier_body)))
        .add("in_hand", row.in_hand);
    o.finish();
}

fn round(out: &mut String, level: usize, row: &PlayedRound, plant_custody_index: Option<usize>) {
    let mut o = Object::begin(out, level);
    let win = row.win.as_ref();
    let s = &row.spike;
    let site_source = s.site.map(|(_, source)| {
        ascii(match source {
            SiteSource::TimedBomb => "timed_bomb",
            SiteSource::PlantRpc => "plant_rpc",
            SiteSource::Both => "both",
            SiteSource::OmittedDefault => "omitted_default",
        })
    });
    o.add("round_ordinal", row.round_ordinal)
        .add("round_number", Optional(row.round_number()))
        .add("open_ms", row.open_ms)
        .add("next_open_ms", Optional(row.next_open_ms))
        .add("reset_ms", Optional(row.reset_ms))
        .add("start_ms", Optional(row.start_ms))
        .add(
            "native_start_ms",
            Optional(row.declaration.map(|s| s.time_ms)),
        )
        .add("buy_end_ms", Optional(row.buy_end_ms))
        .add("post_round_ms", Optional(row.post_round_ms))
        .add("side_switch_ms", Optional(row.side_switch_ms))
        .add(
            "winning_team",
            Optional(win.map(|w| ascii(w.winning_team.as_str()))),
        )
        .add(
            "winning_role",
            Optional(win.map(|w| ascii(w.winning_role.as_str()))),
        )
        .add("result", Optional(win.map(|w| ascii(w.result.as_str()))))
        .add(
            "attacker_team",
            Optional(
                win.and_then(|w| w.attacker_team())
                    .map(|t| ascii(t.as_str())),
            ),
        )
        .add("plant_ms", Optional(s.plant_ms))
        .add("plant_custody_index", Optional(plant_custody_index))
        .add("plant_site", Optional(s.site.map(|(site, _)| site as u8)))
        .add("plant_site_source", Optional(site_source))
        .add("defuse_ms", Optional(s.defuse_ms))
        .add("explode_ms", Optional(s.explode_ms))
        .add("plant_x", Optional(s.location.map(|v| v[0])))
        .add("plant_y", Optional(s.location.map(|v| v[1])))
        .add("plant_z", Optional(s.location.map(|v| v[2])))
        .add("planter_guid", Optional(s.planter_guid))
        .add("defuser_guid", Optional(s.defuser_guid))
        .add("defuse_reached_half", Optional(s.defuse_reached_half))
        .add("plant_attempts", Optional(s.plant_attempts))
        .add("defuse_taps", Optional(s.defuse_taps))
        .add("ceremony", Optional(row.ceremony.as_deref().map(ascii)))
        .add("ultimates_used", Optional(row.ultimates_used))
        .add("switch_events", row.switch_events);
    o.finish();
}

fn identity(o: &mut Object<'_>, who: &DeathIdentity) {
    o.add("pawn_ref", who.pawn.net_guid)
        .add("player_state_ref", Optional(who.player_state_net_guid))
        .add("status", ascii(who.status.as_str()))
        .add("actor_open_row", Optional(who.actor_open_row))
        .add("mapping_time_ms", Optional(who.mapping_time_ms))
        .add("mapping_packet_id", Optional(who.mapping_packet_id));
}

fn death(out: &mut String, level: usize, row: &Death) {
    let mut o = Object::begin(out, level);
    let (reason, start) = match row.round {
        DeathRound::NoPriorRound => ("no_prior_round", None),
        DeathRound::Boundary => ("event_time_round_boundary", None),
        DeathRound::Ambiguous => ("ambiguous_round", None),
        DeathRound::Resolved(start) => ("resolved", Some(start)),
    };
    let (status, index, lag, count) = match row.corroboration {
        KillMatch::NoCandidate => ("no_candidate", None, None, 0),
        KillMatch::Ambiguous { candidates } => ("ambiguous", None, None, candidates),
        KillMatch::Matched {
            observation_index,
            replication_lag_ms,
        } => (
            "matched",
            Some(observation_index),
            Some(replication_lag_ms),
            1,
        ),
    };
    o.add("event_row_ordinal", row.event_row_ordinal)
        .add("time_ms", row.time_ms)
        .add("round_number", Optional(start.map(|r| r.round_number)))
        .add(
            "round_event_row_ordinal",
            Optional(start.map(|r| r.event_row_ordinal)),
        )
        .add("round_status", ascii(reason))
        .object("killer", |o| identity(o, &row.killer))
        .object("victim", |o| identity(o, &row.victim))
        .add("kill_data_status", ascii(status))
        .add("kill_data_candidates", count)
        .add("observation_index", Optional(index))
        .add("replication_lag_ms", Optional(lag));
    o.finish();
}

fn kill(out: &mut String, level: usize, row: &KillObservation) {
    let mut o = Object::begin(out, level);
    let u = &row.update;
    let source = &u.source;
    o.add("parent_row_ordinal", row.parent_row_ordinal)
        .add("element_index", u.index)
        .add("packet_id", source.packet_id)
        .add("time_ms", source.time_ms)
        .add("channel_index", source.channel_index)
        .add("actor_net_guid", source.actor_net_guid)
        .add("object_net_guid", Optional(source.object_net_guid))
        .add("victim_ref", Optional(u.victim.map(|r| r.net_guid)))
        .add("round_number", Optional(u.round_number))
        .add("damage_region", Optional(u.damage_region))
        .add("damage_taken", Optional(u.damage_taken))
        .add(
            "damage_type_ref",
            Optional(u.damage_type.map(|r| r.net_guid)),
        )
        .add(
            "killing_equippable_class_ref",
            Optional(u.killing_equippable_class.map(|r| r.net_guid)),
        )
        .add("game_time_elapsed", Optional(u.game_time_elapsed))
        .add("round_timestamp", Optional(u.round_timestamp))
        .add("triggered_finisher", Optional(u.triggered_finisher))
        .array(
            "assisting_players",
            u.assisting_players.iter().map(|r| r.net_guid),
            number,
        )
        .add("revises", Optional(row.revises))
        .add("candidate_deaths", row.candidate_deaths)
        .add("matched_death", Optional(row.matched_death));
    o.finish();
}
