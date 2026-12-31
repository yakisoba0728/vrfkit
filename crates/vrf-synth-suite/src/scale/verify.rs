#![forbid(unsafe_code)]

//! Compare the encoded stream with the independently authored workload.
use super::{MAX_BLOCKS, TICKS, Work};
use vrf_container::{
    ChunkIter, ChunkType, EventValidation, parse_checkpoint_chunk, parse_event_chunk,
    parse_replay_data_meta, preamble, validate_known_event,
};
use vrf_decode::{Value, health::Update};
use vrf_engine::{
    CheckpointEvent, CheckpointMode, Observation, ReadOptions, ReplayEvent, ReplayReader,
    ReplayRecords, Route, Routes, Verdict,
};
use vrf_records::MovementRecord;
use vrf_testkit::Build;

type Check = Result<(), &'static str>;

pub(super) fn clock(tick: u32) -> u32 {
    1000 + 31 * tick + (tick + 2) / 4
}

fn schedule(bytes: &[u8], blocks: u32) -> Check {
    let meta = preamble(bytes).map_err(|_| "invalid workload header")?;
    let branch = &meta.header.replay_version.branch;
    if branch != Build::V1311.branch()
        || !meta.info.compressed
        || meta.info.encrypted
        || meta.info.is_live
        || meta.info.length_in_ms != clock(blocks * TICKS) as i32
    {
        return Err("workload metadata mismatch");
    }
    let mut chunks = ChunkIter::new(bytes, meta.remaining_offset);
    let mut take = |kind| {
        chunks
            .next_chunk()
            .ok()
            .flatten()
            .filter(|chunk| chunk.chunk_type == kind)
            .and_then(|chunk| chunk.payload(bytes))
            .ok_or("invalid workload chunk order")
    };
    let mut ordinal = 0;
    for block in 0..blocks {
        let start = block * TICKS;
        for quarter in 0..4 {
            if quarter == 0 || (block == 11 && quarter == 3) {
                let (name, offset) = if quarter == 0 {
                    ("roundStarted", 4)
                } else {
                    ("switchTeams", 992)
                };
                let event =
                    parse_event_chunk(take(ChunkType::Event)?).map_err(|_| "invalid event")?;
                let payload = validate_known_event(&event, EventValidation::Strict)
                    .map_err(|_| "invalid native payload")?;
                if event.group != name
                    || event.id != format!("synthetic-{ordinal}")
                    || event.trailing_bytes != 0
                    || payload.words != [block]
                    || event.time1 != clock(start + offset)
                    || event.time1 != event.time2
                {
                    return Err("native event mismatch");
                }
                ordinal += 1;
            }
            let first = start + quarter * 250;
            let data = parse_replay_data_meta(take(ChunkType::ReplayData)?)
                .map_err(|_| "invalid workload data header")?;
            if data.time1 != clock(first)
                || data.time2 != clock(first + 249)
                || data.trailing_bytes != 0
                || data.memory_size_in_bytes <= 0
            {
                return Err("workload chunk clock or extent mismatch");
            }
            if quarter == 1 {
                let saved = parse_checkpoint_chunk(take(ChunkType::Checkpoint)?)
                    .map_err(|_| "invalid checkpoint envelope")?;
                let pos = saved
                    .position(branch)
                    .ok_or("invalid checkpoint metadata")?;
                if pos.checkpoint_index != block || pos.time_ms != clock(start + 499) {
                    return Err("checkpoint order or clock mismatch");
                }
            }
        }
    }
    if chunks.position() != bytes.len() {
        return Err("unexpected workload suffix");
    }
    Ok(())
}

pub(super) fn sample(tick: u32, slot: u32) -> [u32; 6] {
    let wave = |n: u32| (n % 128).min(128 - n % 128);
    [
        clock(tick),
        200 * slot + 4 * wave(tick + 7 * slot),
        100 * (1 + slot % 5) + 2 * wave(tick + 17 * slot),
        0,
        90 * (slot % 2),
        0,
    ]
}

fn pose(row: &MovementRecord, ordinal: u32, saved: bool) -> Check {
    let (tick, slot) = (ordinal / 10, ordinal % 10);
    if tick
        >= if saved {
            MAX_BLOCKS
        } else {
            MAX_BLOCKS * TICKS
        }
    {
        return Err("extra movement rows");
    }
    let (ms, timestamp, x, y, yaw) = if saved {
        let time = clock(tick * TICKS + 499);
        (time, time, 2000 + 100 * tick + slot, 100, 90)
    } else {
        let [ms, x, y, _, yaw, _] = sample(tick, slot);
        (ms, tick + 1, x, y, yaw)
    };
    if (row.time_ms, row.timestamp, row.character_net_guid) != (ms, timestamp, 40 + 2 * slot)
        || (row.movement_state, row.move_type) != (3, 1)
        || [
            row.pos_x, row.pos_y, row.pos_z, row.yaw, row.pitch, row.vel_x, row.vel_y, row.vel_z,
        ]
        .map(f32::to_bits)
            != [x as f32, y as f32, 0., yaw as f32, 0., 0., 0., 0.].map(f32::to_bits)
    {
        return Err(if saved {
            "saved pose mismatch"
        } else {
            "movement mismatch"
        });
    }
    Ok(())
}

#[derive(Default)]
struct Census {
    moves: u32,
    saved: u32,
    ticks: u32,
    serials: u32,
    damage: u32,
    life: u32,
    rounds: u32,
    phases: u32,
    balances: u32,
    scores: u32,
    declarations: [u32; 3],
}

impl Census {
    fn packet(&mut self, rows: ReplayRecords<'_>) -> Check {
        if !rows.movement.is_empty() && rows.movement.len() != 10 {
            return Err("incomplete movement packet");
        }
        for m in rows.movement {
            pose(m, self.moves, false)?;
            self.moves += 1;
        }
        let mut pulses = 0;
        for row in rows.fields {
            match row.field_name.as_deref() {
                Some("SyntheticTick.Serial") => {
                    self.serials += 1;
                    pulses += 1;
                    if row.raw_bits.as_deref() != Some(self.serials.to_le_bytes().as_slice())
                        || row.bit_count != 32
                        || row.time_ms != clock(self.ticks)
                        || row.actor_net_guid != 6
                    {
                        return Err("serial mismatch");
                    }
                }
                Some("MulticastSetPhase.NewPhase") => {
                    if self.phases > 4 * MAX_BLOCKS {
                        return Err("extra phases");
                    }
                    let index = self.phases - u32::from(self.phases > 48);
                    let (tick, value) = if self.phases == 48 {
                        (11992, 6)
                    } else {
                        let offset = [0, 4, 64, 960][index as usize % 4];
                        (index / 4 * TICKS + offset, index % 4 + 2)
                    };
                    if row.time_ms != clock(tick) || row.value_i64() != Some(value.into()) {
                        return Err("phase mismatch");
                    }
                    self.phases += 1;
                }
                Some("Money" | "Score") => {
                    let (block, slot, base, expected) =
                        if row.field_name.as_deref() == Some("Money") {
                            let i = self.balances;
                            self.balances += 1;
                            (i / 10, i % 10, 600, 800 + 100 * (i / 10) + i % 10)
                        } else {
                            let block = (self.scores / 10).saturating_sub(1);
                            let slot = self.scores % 10;
                            self.scores += 1;
                            (block, slot, 380, block * 10)
                        };
                    if block >= MAX_BLOCKS
                        || row.time_ms != clock(block * TICKS)
                        || row.actor_net_guid != 20 + 2 * slot
                        || row.object_net_guid != Some(base + 2 * slot)
                        || row.value_i64() != Some(expected.into())
                    {
                        return Err("score or balance mismatch");
                    }
                }
                _ => {}
            }
        }
        if pulses != 0 {
            let tick = self.ticks;
            let reserved = match tick % TICKS {
                0 | 4 | 64 => 2,
                1 | 2 => 5,
                960 => 1,
                i if (96..=888).contains(&i) && i % 8 == 0 => 1,
                _ if tick == 11992 => 2,
                _ => 0,
            };
            if pulses + reserved != 7 + tick % 2 || self.moves != (tick + 1) * 10 {
                return Err("tick budget mismatch");
            }
            self.ticks += 1;
        }
        for obs in rows.wire_values.ok_or("capture disabled")? {
            let source = obs
                .source(rows.fields)
                .and_then(|fields| fields.first())
                .ok_or("unbound observation")?;
            self.observation(obs, source.time_ms)?;
        }
        Ok(())
    }

    fn observation(&mut self, obs: &Observation, ms: u32) -> Check {
        match (
            obs.route,
            obs.value
                .as_ref()
                .map_err(|_| "typed observation refused")?,
        ) {
            (Route::DamagePoint, Value::Health(call)) => {
                let Update::Damage(hit) = &call.update else {
                    return Err("wrong health call");
                };
                let (block, i) = (self.damage / 100, self.damage % 100);
                let slot = i % 10;
                let at = hit.point.as_ref().ok_or("missing impact")?.impact_location;
                let [change] = call.update.changes() else {
                    return Err("missing damage change");
                };
                if block >= MAX_BLOCKS
                    || ms != clock(block * TICKS + 96 + 8 * i)
                    || hit.character != 40 + 2 * slot
                    || hit.damager_player_state != 20 + 2 * ((slot + 5) % 10)
                    || hit.killed_target
                    || !hit.alive_after_damage
                    || [hit.damage_dealt, hit.damage_taken] != [1., 1.]
                    || [at.x, at.y, at.z] != [120., 100., 70.]
                    || change.component_net_guid != 420 + 2 * slot
                    || change.life_result != (99 - i / 10) as f32
                    || change.delta_life != -1.
                {
                    return Err("damage mismatch");
                }
                self.damage += 1;
            }
            (Route::SectionLifeChange, Value::Health(call)) => {
                let Update::SectionLifeChange(life) = &call.update else {
                    return Err("wrong life call");
                };
                let (block, slot) = (self.life / 10, self.life % 10);
                let [hp, shield] = life.changes.as_slice() else {
                    return Err("missing restore");
                };
                if block >= MAX_BLOCKS
                    || ms != clock(block * TICKS + 1 + slot / 5)
                    || life.character != 40 + 2 * slot
                    || !life.alive_on_server
                    || hp.life_result != 100.
                    || shield.life_result != 0.
                    || hp.component_net_guid != 420 + 2 * slot
                    || shield.component_net_guid != 440 + 2 * slot
                {
                    return Err("life mismatch");
                }
                self.life += 1;
            }
            (Route::RoundResults, Value::RoundResults(results)) => {
                let [update] = results.as_slice() else {
                    return Err("wrong round count");
                };
                let round = &update.result;
                let winner = if self.rounds < 12 { "Blue" } else { "Red" };
                if self.rounds >= MAX_BLOCKS
                    || ms != clock(self.rounds * TICKS + 960)
                    || round.round_number != self.rounds
                    || round.winning_team.as_deref() != Some(winner)
                    || round.round_result.map(|r| r.as_str()) != Some("time_expired")
                {
                    return Err("round result mismatch");
                }
                self.rounds += 1;
            }
            _ => return Err("unexpected typed observation"),
        }
        Ok(())
    }

    fn checkpoint(&mut self, event: CheckpointEvent<'_>) -> Check {
        match event {
            CheckpointEvent::GuidEntry(_) => self.declarations[0] += 1,
            CheckpointEvent::ExportGroup(_) => self.declarations[1] += 1,
            CheckpointEvent::ExportField(_) => self.declarations[2] += 1,
            CheckpointEvent::Records { records, .. } => {
                for row in records.movement {
                    pose(row, self.saved, true)?;
                    self.saved += 1;
                }
            }
            CheckpointEvent::Summary(saved) => {
                let index = saved.metadata.identity.checkpoint_index;
                if index >= MAX_BLOCKS
                    || self.saved != (index + 1) * 10
                    || self.declarations != [37, 13, 59]
                    || saved.frame_time_ms() != Some(clock(index * TICKS + 499))
                    || saved.frames != 1
                    || saved.movement_rows != 10
                    || saved.field_rows != 100
                    || saved.actor_rows != 25
                    || saved.net_guids.len() != 37
                    || saved.block_rows != 54
                    || saved.non_finite_frame_times != 0
                    || saved.decode_error_count != 0
                    || saved.partial_rows != 0
                    || !saved.stream_failures.is_empty()
                {
                    return Err("checkpoint census mismatch");
                }
                self.declarations = [0; 3];
            }
            CheckpointEvent::Metadata(_) => {}
        }
        Ok(())
    }
}

/// Verify the complete fixed workload independently of the encoders.
pub fn witness(bytes: &[u8], blocks: u32) -> Result<Work, &'static str> {
    if !(1..=MAX_BLOCKS).contains(&blocks) {
        return Err("invalid block count");
    }
    schedule(bytes, blocks)?;
    let reader = ReplayReader::new(
        ReadOptions::default()
            .with_checkpoints(CheckpointMode::Include)
            .with_routes(Routes::only(&[
                Route::DamagePoint,
                Route::SectionLifeChange,
                Route::RoundResults,
            ])),
    );
    let mut seen = Census::default();
    let summary = reader
        .read(bytes, &mut |event: ReplayEvent<'_>| match event {
            ReplayEvent::Records(rows) => seen.packet(rows),
            ReplayEvent::Checkpoint(cp) => seen.checkpoint(cp),
            _ => Ok(()),
        })
        .map_err(|e| match e {
            vrf_base::ReadError::Consumer(message) => message,
            _ => "workload read failed",
        })?;
    let b = u64::from(blocks);
    let switch = u32::from(blocks >= 12);
    let cp = summary.checkpoints;
    if summary.block_verdict() != Verdict::Passed
        || summary.decode_error_count != 0
        || summary.partial_rows != 0
        || summary.non_finite_frame_times != 0
        || !summary.stream_failures.is_empty()
        || summary.frames != blocks * TICKS
        || seen.ticks != summary.frames
        || summary.replay_data_chunks != 4 * b
        || summary.event_chunks != b + u64::from(switch)
        || summary.network.rpcs != 17500 * b
        || summary.movement_rows != 10000 * b
        || summary.actor_rows != 56
        || summary.net_guids.len() != 124
        || summary.field_rows != 160 + 21635 * b + 2 * u64::from(switch)
        || cp.chunks != b
        || cp.frames != b
        || cp.block_rows != 54 * b
        || cp.field_rows != 100 * b
        || cp.actor_rows != 25 * b
        || cp.movement_rows != 10 * b
        || cp.partial_rows != 0
        || cp.trailing_bytes != 0
        || (seen.moves, seen.saved, seen.life, seen.damage, seen.rounds)
            != (
                10000 * blocks,
                10 * blocks,
                10 * blocks,
                100 * blocks,
                blocks,
            )
        || seen.phases != blocks * 4 + switch
        || seen.balances != 10 * blocks
        || seen.scores != 10 * (1 + blocks)
        || seen.serials != 7383 * blocks - 2 * switch
        || summary.players.len() != 10
    {
        return Err("workload census mismatch");
    }
    Ok(Work {
        blocks,
        ticks: summary.frames,
        motion: summary.movement_rows,
        rpcs: summary.network.rpcs,
        serials: seen.serials,
        damage: seen.damage,
        life: seen.life,
        fields: summary.field_rows,
        actors: summary.actor_rows,
        chunks: summary.replay_data_chunks,
        checkpoints: cp.chunks,
        saved_motion: cp.movement_rows,
        saved_fields: cp.field_rows,
    })
}
