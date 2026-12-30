#![forbid(unsafe_code)]

//! The v1 field order and number spelling are part of the public format.
//! Only explicitly listed fields can cross this privacy boundary.
mod atom;

use crate::{
    CustodyInterval, CustodySource, Death, DeathIdentity, DeathRound, KillMatch, KillObservation,
    MatchError, MatchSummary, PlayedRound, Player, RewardEnd, RewardLedger, RewardLife, RoundWin,
    SiteSource, SpikeHolder, Team,
};
use atom::Atom;
use std::io;
use vrf_base::json::{Optional as Opt, ascii};
use vrf_engine::{ReplaySummary, Verdict};

macro_rules! fields {
    ($out:ident, $($key:ident = $value:expr),+ $(,)?) => {
        $($out.atom(concat!("\"", stringify!($key), "\": "), $value);)+
    };
}

impl MatchSummary {
    /// Redacted gameplay v1 report, including the single final LF. Pass the
    /// summary from the same traversal. Rewards must have been captured.
    pub fn to_json(&self, replay: &ReplaySummary) -> Result<String, MatchError> {
        let rewards = self.rewards.as_ref().ok_or(MatchError::Incomplete)?;
        let ledger = &self.ledger;
        let rows = self.rounds.played.len()
            + self.custody.intervals.len()
            + ledger.deaths.len()
            + ledger.observations.len()
            + rewards.lives.len();
        let mut json = Json::new(rows);
        json.object(|root| {
            fields!(
                root,
                schema_version = 1,
                replay_build = ascii(&replay.metadata.header.replay_version.branch),
            );
            root.section("coverage", |o| coverage(o, self, replay));
            root.section("counts", |o| counts(o, self, rewards));
            root.rows("players", self.roster.players(), player);
            root.list("conflicting_bodies", self.roster.conflicts());
            root.rows("rounds", &self.rounds.played, |o, r| {
                let index = r
                    .spike
                    .plant_ms
                    .and_then(|t| self.custody.carrier_index_at(t));
                played(o, r, index);
            });
            root.rows("custody", &self.custody.intervals, custody);
            root.rows("awarded", &self.rounds.awarded, |o, award| {
                fields!(o, round_number = award.round_number);
                winner(o, Some(award));
            });
            root.rows("deaths", &ledger.deaths, death);
            root.rows("kill_data", &ledger.observations, kill);
            root.rows("rewards", &rewards.lives, reward);
        });
        json.text.push('\n');
        Ok(json.text)
    }

    /// Write exactly the bytes produced by [Self::to_json].
    pub fn write_json(
        &self,
        replay: &ReplaySummary,
        out: &mut (impl io::Write + ?Sized),
    ) -> io::Result<()> {
        let text = self
            .to_json(replay)
            .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
        out.write_all(text.as_bytes())
    }
}

struct Json {
    text: String,
    depth: usize,
}

impl Json {
    fn new(rows: usize) -> Self {
        // Reserve a bounded estimate for the fixed keys and indentation.
        // Actual string and number lengths remain unconstrained.
        Self {
            text: String::with_capacity(4096 + rows.min(2048) * 640),
            depth: 0,
        }
    }
    fn newline(&mut self) {
        // The deepest v1 values are death identities and reward words.
        const PREFIX: [&str; 5] = ["\n", "\n  ", "\n    ", "\n      ", "\n        "];
        self.text.push_str(PREFIX[self.depth]);
    }
    fn object(&mut self, fill: impl FnOnce(&mut Self)) {
        self.text.push('{');
        self.depth += 1;
        fill(self);
        self.depth -= 1;
        self.newline();
        self.text.push('}');
    }
    fn before_key(&mut self) {
        if !self.text.ends_with('{') {
            self.text.push(',');
        }
        self.newline();
    }
    fn key(&mut self, key: &'static str) {
        self.before_key();
        self.text.push('"');
        self.text.push_str(key);
        self.text.push_str("\": ");
    }
    fn atom(&mut self, prefix: &'static str, value: impl Atom) {
        self.before_key();
        self.text.push_str(prefix);
        value.append(&mut self.text);
    }
    fn section(&mut self, key: &'static str, fill: impl FnOnce(&mut Self)) {
        self.key(key);
        self.object(fill);
    }
    fn array<T>(
        &mut self,
        key: &'static str,
        rows: impl IntoIterator<Item = T>,
        mut element: impl FnMut(&mut Self, T),
    ) {
        self.key(key);
        self.text.push('[');
        self.depth += 1;
        let mut any = false;
        for item in rows {
            if any {
                self.text.push(',');
            }
            any = true;
            self.newline();
            element(self, item);
        }
        self.depth -= 1;
        if any {
            self.newline();
        }
        self.text.push(']');
    }
    fn rows<T>(
        &mut self,
        key: &'static str,
        items: impl IntoIterator<Item = T>,
        render: impl Fn(&mut Self, T),
    ) {
        self.array(key, items, |out, item| out.object(|o| render(o, item)));
    }
    fn list<T: Atom>(&mut self, key: &'static str, items: impl IntoIterator<Item = T>) {
        self.array(key, items, |out, item| item.append(&mut out.text));
    }
}

fn coverage(out: &mut Json, game: &MatchSummary, summary: &ReplaySummary) {
    let verdict = match summary.block_verdict() {
        Verdict::Passed => "passed",
        Verdict::ValidationFailed => "failed",
        Verdict::NoContentBlocks => "no_content_blocks",
    };
    fields!(
        out,
        block_verdict = ascii(verdict),
        skipped_checkpoints = summary.skipped_checkpoint_chunks,
        partial_rows = summary.partial_rows,
        decode_errors = summary.decode_error_count,
        unknown_events = game.unknown_events,
        team_reports_supported = game.roster.team_coverage.supported,
        kill_data_supported = game.ledger.kill_data_supported,
        kill_data_parents = game.ledger.kill_data_parents,
    );
}

fn counts(out: &mut Json, game: &MatchSummary, rewards: &RewardLedger) {
    let team = game.roster.team_coverage;
    let r = game.rounds.counts;
    let ledger = &game.ledger;
    let custody = &game.custody;
    fields!(
        out,
        players = game.roster.players().count(),
        team_pairs = team.pairs,
        unmatched_team_pairs = team.unmatched_pairs,
        unpaired_team_fields = team.unpaired_fields,
        played = game.rounds.played.len(),
        awarded = game.rounds.awarded.len(),
        deaths = ledger.deaths.len(),
        matched = ledger.matched(),
        unmatched_observations = ledger.unmatched().count(),
        actor_wakes = ledger.actor_wakes,
        spike_owner_writes = custody.owner_writes,
        spike_inventory_writes = custody.inventory_writes,
        custody_intervals = custody.intervals.len(),
        unknown_holders = custody
            .intervals
            .iter()
            .filter(|s| s.holder == SpikeHolder::Unknown)
            .count(),
        reward_windows = rewards.windows,
        reward_lives = rewards.lives.len(),
        reward_actors = rewards.info_actors,
        linked_reward_actors = rewards.linked_actors,
        unobserved_reward_slots_truncated = rewards.unobserved_slots_truncated,
        unknown_phases = r.unknown_phases,
        repeated_phases = r.repeated_phases,
        repeated_named_rpcs = r.repeated_named_rpcs,
        unstarted_final_rounds = r.unstarted_final_rounds,
        unplaced_starts = r.unplaced_starts,
        repeated_starts = r.repeated_starts,
        repeated_ceremonies = r.repeated_ceremonies,
        unresolved_ceremonies = r.unresolved_ceremonies,
        unplaced_spike_events = r.unplaced_spike_events,
        repeated_spike_values = r.repeated_spike_values,
        recovered_defuse_taps = r.recovered_defuse_taps,
        truncated_plant_calls = r.truncated_plant_calls,
    );
}

fn player(out: &mut Json, p: &Player) {
    fields!(
        out,
        actor_net_guid = p.player_state_net_guid,
        team = Opt(p.team().map(|t| ascii(t.as_str()))),
        blue_reports = p.reports_for(Team::Blue),
        red_reports = p.reports_for(Team::Red),
        character_net_guid = Opt(p.character_net_guid()),
    );
    out.list("character_net_guids", p.character_net_guids.iter().copied());
}

fn winner(out: &mut Json, win: Option<&RoundWin>) {
    fields!(
        out,
        winning_team = Opt(win.map(|w| ascii(w.winning_team.as_str()))),
        winning_role = Opt(win.map(|w| ascii(w.winning_role.as_str()))),
        result = Opt(win.map(|w| ascii(w.result.as_str()))),
    );
}

fn played(out: &mut Json, r: &PlayedRound, index: Option<usize>) {
    let s = &r.spike;
    let win = r.win.as_ref();
    fields!(
        out,
        round_ordinal = r.round_ordinal,
        round_number = Opt(r.round_number()),
        open_ms = r.open_ms,
        next_open_ms = Opt(r.next_open_ms),
        reset_ms = Opt(r.reset_ms),
        start_ms = Opt(r.start_ms),
        native_start_ms = Opt(r.declaration.map(|d| d.time_ms)),
        buy_end_ms = Opt(r.buy_end_ms),
        post_round_ms = Opt(r.post_round_ms),
        side_switch_ms = Opt(r.side_switch_ms),
    );
    winner(out, win);
    let source = s.site.map(|(_, source)| {
        ascii(match source {
            SiteSource::Both => "both",
            SiteSource::PlantRpc => "plant_rpc",
            SiteSource::TimedBomb => "timed_bomb",
            SiteSource::OmittedDefault => "omitted_default",
        })
    });
    fields!(
        out,
        attacker_team = Opt(win
            .and_then(RoundWin::attacker_team)
            .map(|t| ascii(t.as_str()))),
        plant_ms = Opt(s.plant_ms),
        plant_custody_index = Opt(index),
        plant_site = Opt(s.site.map(|(site, _)| site as u8)),
        plant_site_source = Opt(source),
        defuse_ms = Opt(s.defuse_ms),
        explode_ms = Opt(s.explode_ms),
        plant_x = Opt(s.location.map(|v| v[0])),
        plant_y = Opt(s.location.map(|v| v[1])),
        plant_z = Opt(s.location.map(|v| v[2])),
        planter_guid = Opt(s.planter_guid),
        defuser_guid = Opt(s.defuser_guid),
        defuse_reached_half = Opt(s.defuse_reached_half),
        plant_attempts = Opt(s.plant_attempts),
        defuse_taps = Opt(s.defuse_taps),
        ceremony = Opt(r.ceremony.as_deref().map(ascii)),
        ultimates_used = Opt(r.ultimates_used),
        switch_events = r.switch_events,
    );
}

fn custody(out: &mut Json, interval: &CustodyInterval) {
    let (origin, row) = match interval.source {
        CustodySource::Owner(i) => ("owner", i),
        CustodySource::ActorOpen(i) => ("proxy_open", i),
        CustodySource::ActorClose(i) => ("proxy_close", i),
        CustodySource::Instigator(i) => ("instigator", i),
    };
    let (kind, instigator) = match interval.holder {
        SpikeHolder::Loose => ("loose", None),
        SpikeHolder::Player(_) => ("player", None),
        SpikeHolder::Unknown => ("unknown", None),
        SpikeHolder::Proxy {
            instigator_field_row,
            ..
        } => ("proxy", Some(instigator_field_row)),
    };
    let carrier = interval.holder.carrier();
    fields!(
        out,
        round_number = Opt(interval.round_number),
        bomb_net_guid = interval.bomb_net_guid,
        from_ms = interval.from_ms,
        to_ms = Opt(interval.to_ms),
        packet_id = interval.packet_id,
        owner_net_guid = interval.owner_net_guid,
        owner_field_row = interval.owner_field_row,
        source = ascii(origin),
        source_row = row,
        holder_kind = ascii(kind),
        instigator_field_row = Opt(instigator),
        carrier_pawn_guid = Opt(carrier.map(|c| c.pawn_net_guid)),
        carrier_player_state_guid = Opt(carrier.map(|c| c.player_state_net_guid)),
        earlier_body = Opt(carrier.map(|c| c.earlier_body)),
        in_hand = interval.in_hand,
    );
}

fn identity(out: &mut Json, id: &DeathIdentity) {
    fields!(
        out,
        pawn_ref = id.pawn.net_guid,
        player_state_ref = Opt(id.player_state_net_guid),
        status = ascii(id.status.as_str()),
        actor_open_row = Opt(id.actor_open_row),
        mapping_time_ms = Opt(id.mapping_time_ms),
        mapping_packet_id = Opt(id.mapping_packet_id),
    );
}

fn death(out: &mut Json, d: &Death) {
    let (status, round) = match d.round {
        DeathRound::Boundary => ("event_time_round_boundary", None),
        DeathRound::NoPriorRound => ("no_prior_round", None),
        DeathRound::Ambiguous => ("ambiguous_round", None),
        DeathRound::Resolved(start) => ("resolved", Some(start)),
    };
    fields!(
        out,
        event_row_ordinal = d.event_row_ordinal,
        time_ms = d.time_ms,
        round_number = Opt(round.map(|x| x.round_number)),
        round_event_row_ordinal = Opt(round.map(|x| x.event_row_ordinal)),
        round_status = ascii(status),
    );
    out.section("killer", |obj| identity(obj, &d.killer));
    out.section("victim", |obj| identity(obj, &d.victim));
    let (label, count, index, delay) = match d.corroboration {
        KillMatch::NoCandidate => ("no_candidate", 0, None, None),
        KillMatch::Ambiguous { candidates } => ("ambiguous", candidates, None, None),
        KillMatch::Matched {
            observation_index,
            replication_lag_ms,
        } => (
            "matched",
            1,
            Some(observation_index),
            Some(replication_lag_ms),
        ),
    };
    fields!(
        out,
        kill_data_status = ascii(label),
        kill_data_candidates = count,
        observation_index = Opt(index),
        replication_lag_ms = Opt(delay),
    );
}

fn kill(out: &mut Json, obs: &KillObservation) {
    let edit = &obs.update;
    let from = edit.source;
    fields!(
        out,
        parent_row_ordinal = obs.parent_row_ordinal,
        element_index = edit.index,
        packet_id = from.packet_id,
        time_ms = from.time_ms,
        channel_index = from.channel_index,
        actor_net_guid = from.actor_net_guid,
        object_net_guid = Opt(from.object_net_guid),
        victim_ref = Opt(edit.victim.map(|v| v.net_guid)),
        round_number = Opt(edit.round_number),
        damage_region = Opt(edit.damage_region),
        damage_taken = Opt(edit.damage_taken),
        damage_type_ref = Opt(edit.damage_type.map(|v| v.net_guid)),
        killing_equippable_class_ref = Opt(edit.killing_equippable_class.map(|v| v.net_guid)),
        game_time_elapsed = Opt(edit.game_time_elapsed),
        round_timestamp = Opt(edit.round_timestamp),
        triggered_finisher = Opt(edit.triggered_finisher),
    );
    out.list(
        "assisting_players",
        edit.assisting_players.iter().map(|v| v.net_guid),
    );
    fields!(
        out,
        revises = Opt(obs.revises),
        candidate_deaths = obs.candidate_deaths,
        matched_death = Opt(obs.matched_death),
    );
}

fn reward(out: &mut Json, life: &RewardLife) {
    let (label, end) = match life.end {
        RewardEnd::Open => ("open", None),
        RewardEnd::Renamed(at) => ("renamed", Some(at)),
        RewardEnd::Truncated(at) => ("truncated", Some(at)),
    };
    let v = &life.values;
    fields!(
        out,
        info_net_guid = life.info_net_guid,
        player_state_net_guid = Opt(life.player_state_net_guid),
        slot = v.index,
        first_ms = life.first.time_ms,
        first_parent_row = life.first.parent_row_ordinal,
        last_ms = life.last.time_ms,
        last_parent_row = life.last.parent_row_ordinal,
        end = ascii(label),
        end_parent_row = Opt(end.map(|p| p.parent_row_ordinal)),
        reward_name = Opt(v.name.as_deref().map(ascii)),
        instances = Opt(v.instances),
        grant_strategy = Opt(v.grant_strategy),
        source = Opt(v.source),
    );
    out.list(
        "word_bits",
        v.words.map(|word| Opt(word.map(u32::from_le_bytes))),
    );
}
