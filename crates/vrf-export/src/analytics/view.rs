#![forbid(unsafe_code)]

//! vrf-view exposes Bundle through Serialize. Visit its top-level sequences
//! directly, expanding just one observation or one six-number pose at a time.
//! The only retained index is the ordered list of round windows.

use super::{
    Damage, Economy, Kill, Player, Result, Round, Row, Shot, Sink, SpikeEvent, SpikeKind, Tick,
};
use crate::ExportError;
use serde::{
    Deserialize, Serialize, Serializer,
    de::DeserializeOwned,
    ser::{Impossible, SerializeSeq, SerializeStruct},
};

/// Stream a vrfview v1 Bundle in its declared order (roster, rounds,
/// movement by player, credit changes, then combat and objective events).
/// Supply the sampling rate used to build it and, for private joins only,
/// the matching gameplay roster's player-state GUIDs in roster order.
/// Prefer the native facade to keep these inputs synchronized.
pub fn project(
    bundle: &impl Serialize,
    sample_hz: u16,
    states: Option<&[u32]>,
    sink: &mut impl Sink,
) -> Result<()> {
    if sample_hz > 1000 {
        return Err(ExportError::Usage("sample rate must be in 0..=1000".into()));
    }
    let mut visitor = Visitor {
        sink,
        sample_hz,
        states,
        players: 0,
        windows: Vec::new(),
        section: "",
        fields: 0,
        player: 0,
        time: 0,
        values: [0.; 5],
        index: 0,
    };
    bundle.serialize(&mut visitor)?;
    if visitor.fields != FIELDS.len() {
        return Err(invalid());
    }
    Ok(())
}

const FIELDS: &[&str] = &[
    "format",
    "version",
    "map",
    "players",
    "rounds",
    "tracks",
    "states",
    "events",
    "provenance",
];

struct Visitor<'a, S> {
    sink: &'a mut S,
    sample_hz: u16,
    states: Option<&'a [u32]>,
    players: usize,
    windows: Vec<(u32, u64)>,
    section: &'static str,
    fields: usize,
    player: u32,
    time: u32,
    values: [f64; 5],
    index: usize,
}

fn invalid() -> ExportError {
    ExportError::Usage("inconsistent vrfview v1 analytics input".into())
}

impl serde::ser::Error for ExportError {
    fn custom<T: std::fmt::Display>(_: T) -> Self {
        invalid()
    }
}

// Only called on a scalar or one small row, never a track or the bundle.
fn read<T: DeserializeOwned>(value: &(impl Serialize + ?Sized)) -> Result<T> {
    serde_json::to_value(value)
        .and_then(serde_json::from_value)
        .map_err(|_| invalid())
}

#[derive(Deserialize)]
struct Map {
    name: String,
}

#[derive(Deserialize)]
struct Roster {
    id: u32,
    team: Option<String>,
    agent: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Window {
    number: u32,
    source_number: Option<u32>,
    start: u32,
    end: u64,
    live: Option<u32>,
    post: Option<u32>,
    attack: Option<String>,
    winner: Option<String>,
    result: Option<String>,
    score_award: Option<bool>,
}

#[derive(Deserialize)]
struct State {
    t: u32,
    p: u32,
    credits: Option<i32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Event {
    t: u32,
    kind: String,
    p: Option<u32>,
    target: Option<u32>,
    weapon: Option<String>,
    at: Option<[f64; 3]>,
    vector: Option<[f64; 3]>,
    hit_region: Option<String>,
    wallbang: Option<bool>,
    zoomed: Option<bool>,
    amount: Option<f64>,
    taken: Option<f64>,
    credit: Option<u32>,
    lethal: Option<bool>,
    projectile_count: Option<u32>,
    ammo: Option<u32>,
    burst: Option<u32>,
    site: Option<String>,
}

fn point(at: Option<[f64; 3]>) -> [Option<f64>; 3] {
    at.map_or([None; 3], |p| p.map(Some))
}

impl<S: Sink> Visitor<'_, S> {
    fn round(&self, time: u32) -> Option<u32> {
        let n = self.windows.partition_point(|&(start, _)| start <= time);
        let &(_, end) = self.windows.get(n.checked_sub(1)?)?;
        (u64::from(time) < end).then_some(n as u32)
    }

    fn event(&mut self, e: Event) -> Result<()> {
        let time_ms = e.t;
        let round_number = self.round(time_ms);
        let [x, y, z] = point(e.at);
        let row = match e.kind.as_str() {
            "kill" => Row::Kill(Kill {
                time_ms,
                round_number,
                killer_id: e.p,
                victim_id: e.target,
                weapon: e.weapon,
                hit_region: e.hit_region,
                wallbang: e.wallbang,
                zoomed: e.zoomed,
                x,
                y,
                z,
            }),
            "damage" => Row::Damage(Damage {
                time_ms,
                round_number,
                attacker_id: e.p,
                victim_id: e.target.ok_or_else(invalid)?,
                amount: e.amount.ok_or_else(invalid)?,
                taken: e.taken,
                credit_id: e.credit,
                lethal: e.lethal.ok_or_else(invalid)?,
                weapon: e.weapon,
                hit_region: e.hit_region,
                wallbang: e.wallbang,
                zoomed: e.zoomed,
                x,
                y,
                z,
            }),
            "shot" => {
                let [vector_x, vector_y, vector_z] = point(e.vector);
                Row::Shot(Shot {
                    time_ms,
                    round_number,
                    player_id: e.p,
                    weapon: e.weapon,
                    projectile_count: e.projectile_count.ok_or_else(invalid)?,
                    ammo: e.ammo,
                    burst: e.burst,
                    x,
                    y,
                    z,
                    vector_x,
                    vector_y,
                    vector_z,
                })
            }
            name => {
                let kind = match name {
                    "plant" => SpikeKind::Planted,
                    "defuse" => SpikeKind::Defused,
                    "explode" => SpikeKind::Exploded,
                    _ => return Ok(()),
                };
                Row::Spike(SpikeEvent {
                    time_ms,
                    round_number,
                    player_id: e.p,
                    kind,
                    site: e.site,
                    x,
                    y,
                    z,
                })
            }
        };
        self.sink.push(row)
    }

    fn coordinate(&mut self, value: f64) -> Result<()> {
        if self.section != "samples" || self.index == 0 || !value.is_finite() {
            return Err(invalid());
        }
        self.values[self.index - 1] = value;
        self.index = (self.index + 1) % 6;
        if self.index == 0 {
            let [x, y, z, yaw, pitch] = self.values;
            self.sink.push(Row::Tick(Tick {
                time_ms: self.time,
                round_number: self.round(self.time),
                player_id: self.player,
                x,
                y,
                z,
                yaw,
                pitch,
            }))?;
        }
        Ok(())
    }
}

impl<S: Sink> SerializeSeq for &mut Visitor<'_, S> {
    type Ok = ();
    type Error = ExportError;
    fn serialize_element<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<()> {
        match self.section {
            "players" => {
                let r: Roster = read(value)?;
                self.players += 1;
                if r.id as usize != self.players {
                    return Err(invalid());
                }
                let player_state_net_guid = self
                    .states
                    .map(|s| s.get(self.players - 1).copied().ok_or_else(invalid))
                    .transpose()?;
                self.sink.push(Row::Player(Player {
                    player_id: r.id,
                    team: r.team,
                    agent: r.agent,
                    player_state_net_guid,
                }))
            }
            "rounds" => {
                let r: Window = read(value)?;
                if r.number as usize != self.windows.len() + 1
                    || u64::from(r.start) >= r.end
                    || self
                        .windows
                        .last()
                        .is_some_and(|&(_, end)| end > u64::from(r.start))
                {
                    return Err(invalid());
                }
                self.windows.push((r.start, r.end));
                self.sink.push(Row::Round(Round {
                    round_number: r.number,
                    source_number: r.source_number,
                    start_ms: r.start,
                    end_ms: r.end,
                    live_ms: r.live,
                    post_ms: r.post,
                    attack: r.attack,
                    winner: r.winner,
                    result: r.result,
                    score_award: r.score_award,
                }))
            }
            "tracks" => {
                self.player = 0;
                value.serialize(&mut **self)
            }
            "samples" => value.serialize(&mut **self),
            "states" => {
                let r: State = read(value)?;
                if let Some(credits) = r.credits {
                    self.sink.push(Row::Economy(Economy {
                        time_ms: r.t,
                        round_number: self.round(r.t),
                        player_id: r.p,
                        credits,
                    }))?;
                }
                Ok(())
            }
            "events" => self.event(read(value)?),
            _ => Err(invalid()),
        }
    }
    fn end(self) -> Result<()> {
        if self.index != 0
            || (self.section == "players" && self.states.is_some_and(|s| s.len() != self.players))
        {
            return Err(invalid());
        }
        Ok(())
    }
}

impl<S: Sink> SerializeStruct for &mut Visitor<'_, S> {
    type Ok = ();
    type Error = ExportError;
    fn serialize_field<T: ?Sized + Serialize>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<()> {
        if self.section.is_empty() {
            if FIELDS.get(self.fields) != Some(&key) {
                return Err(invalid());
            }
            self.fields += 1;
        }
        match (self.section, key) {
            ("", "format") if read::<String>(value)? == "vrfview" => Ok(()),
            ("", "version") if read::<u8>(value)? == 1 => Ok(()),
            ("", "map") => self.sink.push(Row::Header {
                map: read::<Map>(value)?.name,
                sample_hz: self.sample_hz,
            }),
            ("", "provenance") | ("tracks", "cuts" | "gaps") => Ok(()),
            ("tracks", "p") => {
                self.player = read(value)?;
                if self.player == 0 || self.player as usize > self.players {
                    return Err(invalid());
                }
                Ok(())
            }
            ("", "players" | "rounds" | "tracks" | "states" | "events") | ("tracks", "samples")
                if key != "samples" || self.player != 0 =>
            {
                let old = std::mem::replace(&mut self.section, key);
                value.serialize(&mut **self)?;
                self.section = old;
                Ok(())
            }
            _ => Err(invalid()),
        }
    }
    fn end(self) -> Result<()> {
        Ok(())
    }
}

// Only Bundle and Track structs, their sequences and pose scalars reach this serializer.
macro_rules! reject {
    ($($method:ident($($arg:ty),*) => $out:ty),+ $(,)?) => {
        $(fn $method(self, $(_: $arg),*) -> Result<$out> { Err(invalid()) })+
    };
}

impl<S: Sink> Serializer for &mut Visitor<'_, S> {
    type Ok = ();
    type Error = ExportError;
    type SerializeSeq = Self;
    type SerializeStruct = Self;
    type SerializeTuple = Impossible<(), ExportError>;
    type SerializeTupleStruct = Impossible<(), ExportError>;
    type SerializeTupleVariant = Impossible<(), ExportError>;
    type SerializeMap = Impossible<(), ExportError>;
    type SerializeStructVariant = Impossible<(), ExportError>;

    fn serialize_struct(self, _: &'static str, _: usize) -> Result<Self> {
        Ok(self)
    }
    fn serialize_seq(self, _: Option<usize>) -> Result<Self> {
        Ok(self)
    }
    // vrfview sends a u32 time followed by five f64 coordinates per sample.
    // This hot path never materializes a JSON number or an intermediate array.
    fn serialize_u32(self, time: u32) -> Result<()> {
        if self.section != "samples" || self.index != 0 {
            return Err(invalid());
        }
        self.time = time;
        self.index = 1;
        Ok(())
    }
    fn serialize_f64(self, value: f64) -> Result<()> {
        self.coordinate(value)
    }
    reject! {
        serialize_bool(bool) => (), serialize_i8(i8) => (), serialize_i16(i16) => (),
        serialize_i32(i32) => (), serialize_i64(i64) => (), serialize_u8(u8) => (),
        serialize_u16(u16) => (), serialize_u64(u64) => (),
        serialize_f32(f32) => (), serialize_char(char) => (),
        serialize_str(&str) => (), serialize_bytes(&[u8]) => (), serialize_none() => (),
        serialize_unit() => (), serialize_unit_struct(&'static str) => (),
        serialize_unit_variant(&'static str, u32, &'static str) => (),
        serialize_tuple(usize) => Self::SerializeTuple,
        serialize_tuple_struct(&'static str, usize) => Self::SerializeTupleStruct,
        serialize_tuple_variant(&'static str, u32, &'static str, usize) => Self::SerializeTupleVariant,
        serialize_map(Option<usize>) => Self::SerializeMap,
        serialize_struct_variant(&'static str, u32, &'static str, usize) => Self::SerializeStructVariant,
    }
    fn serialize_some<T: Serialize + ?Sized>(self, _: &T) -> Result<()> {
        Err(invalid())
    }
    fn serialize_newtype_struct<T: Serialize + ?Sized>(self, _: &'static str, _: &T) -> Result<()> {
        Err(invalid())
    }
    fn serialize_newtype_variant<T: Serialize + ?Sized>(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
        _: &T,
    ) -> Result<()> {
        Err(invalid())
    }
}
