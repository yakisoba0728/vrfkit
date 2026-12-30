#![forbid(unsafe_code)]

//! Serialization boundary. Rows carry local player numbers, measured labels
//! and typed observations. Source ordinals are used only for stable sorting.

#[cfg(all(feature = "gzip", not(target_arch = "wasm32")))]
mod gzip;
#[cfg(not(target_arch = "wasm32"))]
mod parallel;
#[cfg(not(target_arch = "wasm32"))]
mod pipeline;

use crate::{Counters, motion::Track, provenance::Provenance};
use serde::{Serialize, Serializer, ser::SerializeMap};
use std::collections::BTreeMap;
use std::io::Write;

/// A redacted vrfview v1 bundle. The serde representation and [Self::write_json]
/// agree on field order, optional fields and the precision of all coordinates.
#[derive(Debug, Serialize)]
pub struct Bundle {
    pub(crate) format: &'static str,
    pub(crate) version: u8,
    pub(crate) map: Map,
    pub(crate) players: Vec<Player>,
    pub(crate) rounds: Vec<Round>,
    pub(crate) tracks: Vec<Track>,
    pub(crate) states: Vec<State>,
    pub(crate) events: Vec<Event>,
    pub(crate) provenance: Provenance,
}

impl Bundle {
    /// Counts of published observations, including zeroes for unavailable layers.
    pub fn counts(&self) -> &BTreeMap<&'static str, u64> {
        &self.provenance.counts
    }

    /// Availability of each part of the document.
    pub fn layers(&self) -> &BTreeMap<&'static str, &'static str> {
        &self.provenance.layers
    }

    /// Counts of omissions and other projection decisions.
    pub fn diagnostics(&self) -> &BTreeMap<&'static str, u64> {
        &self.provenance.diagnostics
    }

    fn sample_count(&self) -> u64 {
        self.tracks.iter().map(Track::len).sum()
    }

    /// Write compact JSON without a newline. The caller controls flushing
    /// and, for a plain file or CLI output, appends a single LF.
    pub fn write_json(&self, out: &mut (impl Write + ?Sized)) -> serde_json::Result<()> {
        #[cfg(target_arch = "wasm32")]
        {
            self.serial(out)
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let parallel = self.sample_count() >= 65_536
                && std::thread::available_parallelism().is_ok_and(|n| n.get() > 1);
            let mut writer = out;
            self.native_json(&mut writer, parallel)
        }
    }

    fn serial(&self, out: &mut (impl Write + ?Sized)) -> serde_json::Result<()> {
        let mut serializer =
            serde_json::Serializer::with_formatter(out, Numbers::new(self.sample_count()));
        self.serialize(&mut serializer)
    }
}

// Widened positions and rotations frequently repeat. Cache only exact
// bitwise matches (including the sign of zero) and let serde_json spell
// every miss. A hit still performs a single write, as the stock formatter
// does, so buffering at a gzip block boundary stays deterministic.
struct Numbers {
    entries: Vec<Decimal>,
}

#[derive(Clone, Default)]
struct Decimal {
    bits: u64,
    len: u8,
    bytes: [u8; 24],
}

impl Numbers {
    fn new(samples: u64) -> Self {
        // Short tracks still repeat many positions, but most of that reuse
        // is local. Only large documents benefit from the full table.
        let slots = match samples {
            0..=255 => 0,
            256..=4095 => 64,
            4096..=16_383 => 256,
            _ => 4096,
        };
        Self {
            entries: vec![Decimal::default(); slots],
        }
    }

    #[inline]
    fn decimal(&mut self, n: f64) -> std::io::Result<Option<&Decimal>> {
        use serde_json::ser::Formatter;
        let bits = n.to_bits();
        let hash = ((bits >> 29).wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 52) as usize;
        let index = hash & self.entries.len().wrapping_sub(1);
        let Some(entry) = self.entries.get_mut(index) else {
            return Ok(None);
        };
        if entry.len == 0 || entry.bits != bits {
            let mut free = &mut entry.bytes[..];
            serde_json::ser::CompactFormatter.write_f64(&mut free, n)?;
            entry.len = (24 - free.len()) as u8;
            entry.bits = bits;
        }
        Ok(Some(entry))
    }
}

impl serde_json::ser::Formatter for Numbers {
    #[inline]
    fn write_f64<W: Write + ?Sized>(&mut self, out: &mut W, n: f64) -> std::io::Result<()> {
        match self.decimal(n)? {
            Some(entry) => out.write_all(&entry.bytes[..usize::from(entry.len)]),
            None => serde_json::ser::CompactFormatter.write_f64(out, n),
        }
    }
}

#[derive(Debug, Serialize)]
pub(crate) struct Map {
    pub name: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<&'static str>,
}

#[derive(Debug, Serialize)]
pub(crate) struct Player {
    pub id: u32,
    pub team: Option<&'static str>,
    pub label: String,
    pub agent: Option<&'static str>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Loadout {
    pub p: u32,
    pub primary: Option<&'static str>,
    pub sidearm: Option<&'static str>,
    pub armor_type: Option<&'static str>,
}

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Round {
    pub number: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_number: Option<u32>,
    #[serde(skip)]
    pub declared: Option<u32>,
    pub start: u32,
    pub end: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub live: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub post: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attack: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub winner: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub score_award: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub has_played_result: Option<bool>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub loadouts: Vec<Loadout>,
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Change {
    Hp(f64),
    Overheal(f64),
    RegenPool(f64),
    Armor(Option<f64>),
    ArmorType(Option<&'static str>),
    Credits(i32),
    Weapon(Option<&'static str>),
    MagazineAmmo(Option<u32>),
    ReserveAmmo(Option<u32>),
    Reloading(Option<bool>),
    Ult(i32),
    Assists(i32),
    #[serde(untagged)]
    Equipped {
        weapon: Option<&'static str>,
        #[serde(rename = "equippedSlot")]
        slot: u8,
    },
}

#[derive(Debug, Serialize)]
pub(crate) struct State {
    #[serde(skip)]
    pub order: u64,
    pub t: u32,
    pub p: u32,
    #[serde(flatten)]
    pub change: Change,
}

pub(crate) type Point = [f64; 3];

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Impact {
    pub at: Option<Point>,
    pub weapon: Option<&'static str>,
    pub region: Option<&'static str>,
    pub zoomed: Option<bool>,
    pub wallbang: Option<bool>,
}

#[derive(Debug)]
pub(crate) struct Shot {
    pub at: Option<Point>,
    pub vectors: Box<[Point]>,
    pub count: u8,
    pub ammo: Option<u8>,
    pub burst: Option<u8>,
    pub weapon: &'static str,
}

#[derive(Debug)]
pub(crate) enum Activity {
    Switch,
    Kill {
        target: Option<u32>,
        impact: Impact,
    },
    Damage {
        target: u32,
        impact: Impact,
        amount: f64,
        taken: Option<f64>,
        credit: Option<u32>,
        lethal: bool,
    },
    Revive {
        caster: Option<u32>,
    },
    Shot(Box<Shot>),
    Plant {
        at: Option<Point>,
        site: Option<&'static str>,
    },
    Planting,
    Defuse,
    Defusing(bool),
    Explode,
    Carry(Option<u32>),
    Drop(Option<u32>),
    Progress(f64),
    Section(Option<u8>),
    Fuse(f64),
    Ability {
        at: Option<Point>,
        slot: u8,
    },
    Ultimate(Option<u32>),
    Blind {
        target: u32,
        agent: Option<&'static str>,
        end: Option<u32>,
    },
}

impl Activity {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Switch => "switch",
            Self::Kill { .. } => "kill",
            Self::Damage { .. } => "damage",
            Self::Revive { .. } => "revive",
            Self::Shot(_) => "shot",
            Self::Plant { .. } => "plant",
            Self::Planting => "planting",
            Self::Defuse => "defuse",
            Self::Defusing(_) => "defusing",
            Self::Explode => "explode",
            Self::Carry(_) => "carry",
            Self::Drop(_) => "drop",
            Self::Progress(_) | Self::Section(_) => "progress",
            Self::Fuse(_) => "fuse",
            Self::Ability { .. } => "ability",
            Self::Ultimate(_) => "ultimate",
            Self::Blind { .. } => "blind",
        }
    }
}

#[derive(Debug)]
pub(crate) struct Event {
    pub t: u32,
    pub order: u64,
    pub p: Option<u32>,
    pub action: Activity,
}

impl Serialize for Event {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use Activity::*;
        let mut map = serializer.serialize_map(None)?;
        macro_rules! optional {
            ($key:literal, $val:expr) => {
                if let Some(value) = $val {
                    map.serialize_entry($key, &value)?;
                }
            };
        }
        map.serialize_entry("t", &self.t)?;
        map.serialize_entry("kind", self.action.kind())?;
        optional!("p", self.p);
        match &self.action {
            Kill { impact, .. } | Damage { impact, .. } => {
                match &self.action {
                    Kill { target, .. } => {
                        optional!("target", target);
                    }
                    Damage { target, .. } => map.serialize_entry("target", target)?,
                    _ => unreachable!(),
                }
                optional!("at", impact.at);
                optional!("weapon", impact.weapon);
                if let Damage {
                    amount,
                    taken,
                    credit,
                    ..
                } = &self.action
                {
                    map.serialize_entry("amount", amount)?;
                    optional!("taken", taken);
                    optional!("credit", credit);
                }
                optional!("hitRegion", impact.region);
                optional!("zoomed", impact.zoomed);
                if let Damage { lethal, .. } = &self.action {
                    map.serialize_entry("lethal", lethal)?;
                }
                optional!("head", impact.region.map(|r| r == "head"));
                optional!("wallbang", impact.wallbang);
            }
            Revive { caster } => {
                optional!("caster", caster);
            }
            Shot(shot) => {
                optional!("at", shot.at);
                if let Some((first, extra)) = shot.vectors.split_first() {
                    map.serialize_entry("vector", first)?;
                    if !extra.is_empty() {
                        map.serialize_entry("extraVectors", extra)?;
                    }
                }
                map.serialize_entry("projectileCount", &shot.count)?;
                optional!("ammo", shot.ammo);
                optional!("burst", shot.burst);
                map.serialize_entry("weapon", shot.weapon)?;
            }
            Plant { at, site } => {
                optional!("at", at);
                optional!("site", site);
            }
            Defusing(active) => map.serialize_entry("active", active)?,
            Carry(end) | Drop(end) | Ultimate(end) => {
                optional!("end", end);
            }
            Progress(seconds) | Fuse(seconds) => map.serialize_entry("seconds", seconds)?,
            Section(section) => map.serialize_entry("section", section)?,
            Ability { at, slot } => {
                optional!("at", at);
                map.serialize_entry("slot", slot)?;
            }
            Blind { target, agent, end } => {
                map.serialize_entry("target", target)?;
                optional!("effectAgent", agent);
                optional!("end", end);
            }
            Switch | Explode | Defuse | Planting => {}
        }
        map.end()
    }
}

#[derive(Default)]
pub(crate) struct Timeline {
    pub rounds: Vec<Round>,
    pub states: Vec<State>,
    pub events: Vec<Event>,
    pub uncertain: Vec<u32>,
    pub diagnostics: Counters,
}

impl Timeline {
    pub fn state(&mut self, t: u32, order: u64, p: u32, change: Change) {
        self.states.push(State {
            t,
            order,
            p,
            change,
        });
    }

    pub fn emit(&mut self, t: u32, order: u64, p: Option<u32>, action: Activity) {
        self.events.push(Event {
            t,
            order,
            p,
            action,
        });
    }

    pub fn note(&mut self, name: &'static str) {
        crate::add(&mut self.diagnostics, name, 1);
    }
}

#[cfg(test)]
mod tests;
