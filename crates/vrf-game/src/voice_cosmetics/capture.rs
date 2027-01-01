#![forbid(unsafe_code)]

use super::{
    CosmeticCategory, CosmeticEvent, CosmeticSource, KillNotifyEvent, KillNotifyKind,
    VoiceCosmeticsReport, VoiceLineEvent, assets, voice,
};
use crate::{
    MatchBuilder, MatchError, RecordProvenance,
    context::Context,
    counters::{self, Position},
    groups,
    health::EvidenceKind,
};
use vrf_data::Scope;
use vrf_decode::{
    Value, health,
    reflection::{Decoder, MethodCall},
};
use vrf_engine::{ReplayEvent, ReplayRecords, ReplaySummary};
use vrf_records::{ActorRecord, FieldRecord, FxHashMap, FxHashSet};

enum Cue {
    Line(VoiceLineEvent),
    Notice(KillNotifyEvent),
    Cosmetic(CosmeticEvent),
}

impl CosmeticEvent {
    fn new(
        at: RecordProvenance,
        category: CosmeticCategory,
        source: CosmeticSource,
        path: Option<&str>,
    ) -> Self {
        Self {
            round_number: None,
            packet_id: at.packet_id,
            time_ms: at.time_ms,
            actor_guid: at.actor_net_guid,
            category,
            source,
            asset_path: path.map(str::to_owned),
            owner_player: None,
        }
    }
}

#[derive(Default)]
pub(crate) struct Builder {
    game: MatchBuilder,
    context: Context,
    decoder: Option<Decoder>,
    game_states: FxHashMap<u32, ActorRecord>,
    // A player can name its info actor after the initial snapshot. Only
    // use a direct link if one state claims that actor throughout the replay.
    info_states: FxHashMap<u32, Option<u32>>,
    pending: Vec<(Position, Cue)>,
}

sink!(Builder, VoiceCosmeticsReport, MatchError);

impl Builder {
    pub(crate) fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<(), MatchError> {
        self.game.observe(event)?;
        match event {
            ReplayEvent::Metadata(meta) => {
                let branch = &meta.header.replay_version.branch;
                self.decoder = Decoder::for_branch(branch);
                self.context
                    .start(branch)
                    .ok_or(MatchError::Field("voice and cosmetic build"))?;
            }
            ReplayEvent::Records(rows) => self.packet(*rows)?,
            _ => {}
        }
        Ok(())
    }

    fn packet(&mut self, rows: ReplayRecords<'_>) -> Result<(), MatchError> {
        let decoder = self.decoder.ok_or(MatchError::Incomplete)?;
        let first_actor = self.context.actors().rows;
        let base = self.context.record(rows).ok_or(MatchError::Incomplete)?;
        let actors = self.context.actors();
        for (i, a) in rows.actors.iter().enumerate() {
            let Some(path) = a.class_path.as_deref().filter(|_| a.event == "open") else {
                continue;
            };
            if vrf_decode::canonical_group(path) == groups::STATE {
                self.game_states.insert(a.actor_net_guid, a.clone());
            }
            if actors
                .get(a.actor_net_guid)
                .is_none_or(|actor| actor.opened.ordinal != first_actor + i as u64)
            {
                continue;
            }
            if let Some(category) = assets::class(path) {
                let source = RecordProvenance {
                    actor_net_guid: a.actor_net_guid,
                    time_ms: a.time_ms,
                    packet_id: a.packet_id,
                    channel_index: a.channel_index,
                    object_net_guid: None,
                };
                // Spawn ownership can be declared in the opening bunch.
                let pos = Position {
                    source,
                    field_row_ordinal: base + rows.fields.len() as u64,
                };
                let item = CosmeticEvent::new(source, category, CosmeticSource::Spawn, Some(path));
                self.pending.push((pos, Cue::Cosmetic(item)));
            }
        }
        for obs in rows.wire_values.unwrap_or_default() {
            let Ok(value) = &obs.value else { continue };
            let Some(row) = rows.fields.get(obs.fields.start) else {
                continue;
            };
            let pos = Position::new(row, base + obs.fields.start as u64);
            match value {
                Value::DeclaredRpc(call) => {
                    if let Some(cue) = rpc(decoder, rows, row, call) {
                        self.pending.push((pos, cue));
                    }
                }
                Value::SelectedV2(items) if actors.class_at(row) == Some(groups::INFO) => {
                    for item in items {
                        for (id, buddy) in [(item.skin, false), (item.charm, true)] {
                            if let Some((category, path)) =
                                assets::selection(rows.schema, id, buddy)
                            {
                                let item = CosmeticEvent::new(
                                    pos.source,
                                    category,
                                    CosmeticSource::Selection,
                                    Some(path),
                                );
                                self.pending.push((pos, Cue::Cosmetic(item)));
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        let info_slot = if decoder.build().version() <= "12.05" {
            26
        } else {
            29
        };
        for (i, row) in rows.fields.iter().enumerate() {
            if row.handle == info_slot
                && row.object_net_guid.is_none()
                && counters::player(&row.group_path)
                && actors.class_at(row) == Some(&row.group_path)
                && counters::declared(rows.schema, row, info_slot, "PlayerInfo", 2_773_443_645)
            {
                if let Ok(info) = health::field_guid(row) {
                    let state = row.actor_net_guid;
                    if info != 0 && info != state && info & 1 == 0 {
                        let entry = self.info_states.entry(info).or_insert(Some(state));
                        if *entry != Some(state) {
                            *entry = None;
                        }
                    }
                }
            }
            if matches!(
                row.field_name.as_deref(),
                Some("Seed" | "InitialSeed" | "Random Mat Set")
            ) && assets::class(&row.group_path) == Some(CosmeticCategory::MeleeSkin)
                && matches!(decoder.scalar(rows.schema, row, Scope::Main), Some(Ok(_)))
            {
                let pos = Position::new(row, base + i as u64);
                let item = CosmeticEvent::new(
                    pos.source,
                    CosmeticCategory::MeleeSkin,
                    CosmeticSource::SkinUpdate,
                    Some(&row.group_path),
                );
                self.pending.push((pos, Cue::Cosmetic(item)));
            }
            if !matches!(
                row.group_path.as_ref(),
                "AttackerAnnouncer" | "DefenderAnnouncer"
            ) {
                continue;
            }
            let open = self.game_states.get(&row.actor_net_guid);
            if let Some(Ok(call)) = decoder.instance_call(rows.schema, row, Scope::Main, open) {
                if let Some(line) = voice::announcer(rows.schema, row, &call) {
                    self.pending
                        .push((Position::new(row, base + i as u64), Cue::Line(line)));
                }
            }
        }
        for a in rows.actors.iter().filter(|a| a.event != "open") {
            self.game_states.remove(&a.actor_net_guid);
        }
        Ok(())
    }

    fn finish(mut self, replay: &ReplaySummary) -> Result<VoiceCosmeticsReport, MatchError> {
        let game = self.game.finish(replay)?;
        let mut triggered = FxHashSet::default();
        for (i, obs) in game.ledger.observations.iter().enumerate() {
            let update = &obs.update;
            if update.triggered_finisher != Some(true)
                || !triggered.insert(obs.revises.unwrap_or(i))
            {
                continue;
            }
            let pos = Position {
                field_row_ordinal: obs.parent_row_ordinal,
                source: update.source,
            };
            let mut item = CosmeticEvent::new(
                pos.source,
                CosmeticCategory::Finisher,
                CosmeticSource::KillTrigger,
                None,
            );
            item.owner_player = game
                .roster
                .state(item.actor_guid)
                .map(|p| p.player_state_net_guid);
            self.pending.push((pos, Cue::Cosmetic(item)));
        }

        let mut report = VoiceCosmeticsReport::default();
        let mut cursor = self.context.cursor();
        self.pending
            .sort_by_key(|(p, _)| (p.field_row_ordinal, p.source.packet_id));
        for (pos, cue) in self.pending {
            cursor.before(pos.field_row_ordinal);
            let at = pos.source;
            let round = game.rounds.at(at.time_ms).and_then(|r| r.round_number());
            let player = |id| cursor.source(id, at).player();
            match cue {
                Cue::Line(mut line) => {
                    line.speaker_player = player(line.speaker_actor_guid);
                    line.round_number = round;
                    report.voice_lines.push(line);
                }
                Cue::Notice(mut notice) => {
                    notice.player = player(notice.character_guid);
                    notice.round_number = round;
                    report.notifications.push(notice);
                }
                Cue::Cosmetic(mut item) => {
                    item.round_number = round;
                    item.owner_player = match item.source {
                        CosmeticSource::Selection => {
                            let verified = game
                                .rewards
                                .as_ref()
                                .and_then(|ledger| ledger.verified_player_state(item.actor_guid));
                            let shared = cursor.reporter(item.actor_guid, at);
                            let direct = self.info_states.get(&item.actor_guid);
                            let state = direct.copied().unwrap_or(verified.or(shared));
                            state.filter(|&id| {
                                verified.is_none_or(|v| v == id)
                                    && shared.is_none_or(|v| v == id)
                                    && self
                                        .context
                                        .actors()
                                        .get(id)
                                        .is_some_and(|s| counters::player(&s.class))
                            })
                        }
                        CosmeticSource::KillTrigger => item.owner_player,
                        CosmeticSource::InspectCancelled => player(item.actor_guid),
                        CosmeticSource::Spawn | CosmeticSource::SkinUpdate => cursor
                            .prior
                            .reference(item.actor_guid, EvidenceKind::Owner, at)
                            .and_then(|(id, _)| player(id)),
                    };
                    report.cosmetics.push(item);
                }
            }
        }
        report.count();
        Ok(report)
    }
}

fn rpc(
    decoder: Decoder,
    rows: ReplayRecords<'_>,
    row: &FieldRecord,
    call: &MethodCall,
) -> Option<Cue> {
    use KillNotifyKind::*;
    if let Some(object) = row.object_net_guid {
        if rows.schema.guid(object)?.1 != Some(row.actor_net_guid) {
            return None;
        }
    }
    let at = RecordProvenance::of(row);
    let mut notice = KillNotifyEvent {
        round_number: None,
        time_ms: at.time_ms,
        packet_id: at.packet_id,
        actor_guid: at.actor_net_guid,
        character_guid: at.actor_net_guid,
        player: None,
        kind: DeathReaction,
        killed_character: None,
        multikill_level: None,
    };
    match call.method.name {
        "TriggerVOLineToTeam" | "TriggerVOLineToAll" => {
            return voice::character(rows.schema, decoder.catalog(Scope::Main), row, call)
                .map(Cue::Line);
        }
        "MulticastNotifyKilledEnemy" => {
            let k = call.kill_notice()?;
            notice.kind = NotifyKilledEnemy;
            notice.character_guid = k.killer_character;
            notice.killed_character = Some(k.killed_character);
            notice.multikill_level = k.multikill_level;
        }
        "SoundTheAlarm" => {
            notice.kind = SoundTheAlarm;
            notice.character_guid = call.alarm()?.calling_character;
        }
        "MulticastRequestPlayQueuedDeathReaction" => {}
        "CancelInspect_Multicast" => {
            return Some(Cue::Cosmetic(CosmeticEvent::new(
                at,
                CosmeticCategory::Other,
                CosmeticSource::InspectCancelled,
                None,
            )));
        }
        "MulicastUpdateTextures" => {
            let path = call
                .method
                .receiver
                .strip_suffix(vrf_records::CLASS_NET_CACHE_SUFFIX)?;
            return Some(Cue::Cosmetic(CosmeticEvent::new(
                at,
                assets::class(path)?,
                CosmeticSource::SkinUpdate,
                Some(path),
            )));
        }
        _ => return None,
    }
    Some(Cue::Notice(notice))
}
