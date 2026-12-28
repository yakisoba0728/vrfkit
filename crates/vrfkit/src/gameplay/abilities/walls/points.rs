//! Validate the receiver and each member of every contiguous split RPC.
//! Pandemic shares a function checksum with Phoenix, but has a different
//! transform envelope, including three independent projectile arguments.
use super::*;
use crate::{PacketSchema, gameplay::review::rpc, wire::health};

pub(super) const PROJECTILE: &str = "/Game/Characters/Pandemic/S0/Ability_E/Projectile_Pandemic_E_SmokeScreen_NoCollision.Projectile_Pandemic_E_SmokeScreen_NoCollision_C";
const SPRINTER: &str = "/Game/Characters/Sprinter/S0/Ability_4/GameObject_Sprinter_4_Tunnel.GameObject_Sprinter_4_Tunnel_C";
const MAGE: &str = "/Game/Characters/Mage/S0/Ability_Q/GameObject_Mage_Q_WallManager.GameObject_Mage_Q_WallManager_C";
const PHOENIX: &str = "/Game/Characters/Phoenix/S0/Ability_Q/Production/GameObject_Phoenix_Q_FlameWallManager_Production.GameObject_Phoenix_Q_FlameWallManager_Production_C";
const PANDEMIC: &str = "/Game/Characters/Pandemic/S0/Ability_E/GameObject_Pandemic_E_SmokeScreenManager.GameObject_Pandemic_E_SmokeScreenManager_C";

impl Wall {
    pub(super) fn class(path: &str) -> Option<Self> {
        Some(match path {
            SPRINTER => Self::Sprinter,
            MAGE => Self::Mage,
            PHOENIX => Self::Phoenix,
            PANDEMIC => Self::Pandemic,
            _ => return None,
        })
    }

    fn supports(self, version: &str) -> bool {
        match self {
            Self::Sprinter => matches!(
                version,
                "11.07"
                    | "12.01"
                    | "12.02"
                    | "12.03"
                    | "12.05"
                    | "12.06"
                    | "12.07"
                    | "13.01"
                    | "13.02"
                    | "13.04"
                    | "13.05"
                    | "13.06"
                    | "13.08"
                    | "13.10"
                    | "13.11"
                    | "china-13.11"
            ),
            Self::Mage => matches!(
                version,
                "12.00" | "13.01" | "13.02" | "13.04" | "13.05" | "13.10" | "13.11" | "china-13.11"
            ),
            Self::Phoenix => matches!(
                version,
                "11.07"
                    | "11.08"
                    | "11.09"
                    | "11.10"
                    | "11.11"
                    | "12.00"
                    | "12.01"
                    | "12.02"
                    | "12.03"
                    | "12.04"
                    | "12.05"
                    | "12.08"
                    | "12.09"
                    | "13.01"
                    | "13.02"
                    | "13.04"
                    | "13.05"
                    | "13.06"
                    | "13.08"
                    | "13.09"
                    | "13.10"
                    | "13.11"
                    | "china-13.11"
            ),
            Self::Pandemic => matches!(
                version,
                "11.09"
                    | "12.00"
                    | "12.06"
                    | "12.09"
                    | "13.01"
                    | "13.02"
                    | "13.04"
                    | "13.05"
                    | "13.10"
                    | "13.11"
                    | "china-13.11"
            ),
        }
    }
    fn signature(self) -> (&'static str, u32) {
        match self {
            Self::Sprinter => ("MulticastAddTunnelPoint", 1127608755),
            Self::Mage => ("MulticastAddAnchor", 256808577),
            Self::Phoenix => ("MulticastAddSmokeScreenPoint", 4206074434),
            Self::Pandemic => ("MulticastAddSmokeScreenPoint", 4206074434),
        }
    }
}

const TRANSFORM: &[(&str, u32)] = &[
    ("249", 3900929965),
    ("Translation", 1558103964),
    ("Scale3D", 4194281276),
];
const VALVE: &[(&str, u32)] = &[
    ("249", 177696787),
    ("Translation", 2794273677),
    ("Scale3D", 1639439377),
    ("ProjectileLocation", 3168914961),
    ("ValveDistance", 2659545020),
    ("CreatingProjectile", 1904779440),
];

fn vector(f: &FieldRecord) -> Option<[f64; 3]> {
    let p = vrf_decode::FVector::from_finite_doubles(f.raw_bits.as_deref()?, f.bit_count)?;
    (f.value.is_none() || f.value_str().is_some_and(|s| s == p.to_string())).then_some(p.to_array())
}

fn double(f: &FieldRecord) -> Option<f64> {
    let value = f64::from_le_bytes(f.raw_bits.as_deref()?.try_into().ok()?);
    (f.bit_count == 64
        && value.is_finite()
        && (f.value.is_none() || f.value_f64()?.to_bits() == value.to_bits()))
    .then_some(value)
}

fn function(f: &FieldRecord) -> &str {
    f.field_name
        .as_deref()
        .unwrap_or_default()
        .split('.')
        .next()
        .unwrap_or_default()
}

fn candidate(f: &FieldRecord) -> bool {
    (f.handle == 1
        && f.group_path
            .strip_suffix("_ClassNetCache")
            .and_then(Wall::class)
            .is_some())
        || f.field_name
            .as_deref()
            .and_then(|s| s.split_once('.'))
            .is_some_and(|(n, _)| {
                matches!(
                    n,
                    "MulticastAddTunnelPoint"
                        | "MulticastAddAnchor"
                        | "MulticastAddSmokeScreenPoint"
                )
            })
}

fn head(f: &FieldRecord) -> bool {
    f.field_name.as_deref().is_some_and(|s| s.ends_with(".249"))
}

impl Wall {
    pub(super) fn members(self) -> &'static [(&'static str, u32)] {
        match self {
            Self::Sprinter => TRANSFORM,
            Self::Pandemic => VALVE,
            _ => &VALVE[..3],
        }
    }
}

fn decode(
    actors: &Actors,
    schema: PacketSchema<'_>,
    version: &str,
    rows: &[FieldRecord],
    at: Position,
) -> Result<Point, Issue> {
    let first = rows.first().ok_or(Issue::Arguments)?;
    let path = first
        .group_path
        .strip_suffix("_ClassNetCache")
        .ok_or(Issue::Route)?;
    let wall = Wall::class(path)
        .filter(|w| w.supports(version))
        .ok_or(Issue::Route)?;
    let (name, crc) = wall.signature();
    if first.handle != 1 || rpc::route(actors, schema, first, name, crc) != Some(path) {
        return Err(Issue::Declaration);
    }
    let lifetime =
        Lifetime::read(actors, first.actor_net_guid, first.channel_index).ok_or(Issue::Lifetime)?;
    let members = wall.members();
    if rows.len() != members.len() {
        return Err(Issue::Arguments);
    }
    let params = format!("{path}:{name}");
    for (slot, (f, &(key, checksum))) in rows.iter().zip(members).enumerate() {
        if !rpc::same(first, f)
            || f.compatible_checksum != Some(checksum)
            || f.field_name.as_deref().and_then(|s| s.split_once('.')) != Some((name, key))
            || !rpc::argument(schema, f, &params, slot as u32, key, checksum)
        {
            return Err(Issue::Declaration);
        }
    }
    let rotation_xyz = vector(first).ok_or(Issue::Geometry)?;
    let translation = vector(&rows[1]).ok_or(Issue::Geometry)?;
    let scale = vector(&rows[2]).ok_or(Issue::Geometry)?;
    if rotation_xyz[0] != 0.
        || rotation_xyz[1] != 0.
        || rotation_xyz[2].abs() > 1.
        || scale != [1.; 3]
    {
        return Err(Issue::Geometry);
    }
    let projectile = if wall == Wall::Pandemic {
        Some(Projectile {
            location: vector(&rows[3]).ok_or(Issue::Geometry)?,
            valve_distance: double(&rows[4]).ok_or(Issue::Geometry)?,
            reference: health::field_guid(&rows[5]).map_err(|_| Issue::Arguments)?,
            target: None,
        })
    } else {
        None
    };
    Ok(Point {
        lifetime,
        first: at,
        last_row: at.field_row_ordinal + rows.len() as u64 - 1,
        wall,
        rotation_xyz,
        translation,
        scale,
        projectile,
        previous_row: None,
    })
}

pub(super) type Call = Result<Point, (Refusal, Vec<u32>)>;

impl Builder {
    pub(super) fn calls(
        &mut self,
        actors: &Actors,
        batch: ReplayRecords<'_>,
        first: u64,
        version: &str,
    ) {
        let fields = batch.fields;
        let mut i = 0;
        while i < fields.len() {
            let f = &fields[i];
            if !candidate(f) {
                i += 1;
                continue;
            }
            let at = Position::new(f, first + i as u64);
            let mut end = i + 1;
            let name = function(f);
            while end < fields.len()
                && candidate(&fields[end])
                && !head(&fields[end])
                && function(&fields[end]) == name
            {
                end += 1;
            }
            let value =
                decode(actors, batch.schema, version, &fields[i..end], at).map_err(|issue| {
                    // If a split call crossed receivers, neither one can
                    // safely link the next point to its previous transform.
                    let actors = fields[i..end].iter().map(|r| r.actor_net_guid).collect();
                    (reject(at, end - i, issue), actors)
                });
            self.calls.push(value);
            i = end;
        }
    }
}

impl History {
    pub(super) fn fold_points(
        &mut self,
        calls: Vec<Call>,
        actors: &Actors,
        channels: &BTreeMap<u32, u32>,
    ) {
        let mut previous = BTreeMap::<u32, usize>::new();
        let mut clocks = BTreeMap::<u32, Position>::new();
        for call in calls {
            let mut p = match call {
                Ok(p) => p,
                Err((e, touched)) => {
                    for actor in touched {
                        previous.remove(&actor);
                    }
                    self.rejected.push(e);
                    continue;
                }
            };
            let id = p.lifetime.actor;
            let prior = previous.remove(&id).map(|i| &self.points[i]);
            let parent = live(actors, channels, id, p.first, &p.lifetime.path);
            let issue = if parent.is_none() {
                Some(Issue::Lifetime)
            } else if clocks
                .get(&id)
                .is_some_and(|before| !before.precedes(p.first))
            {
                Some(Issue::Clock)
            } else if prior.is_some_and(|prev| {
                let [x, y, z] = std::array::from_fn(|n| p.translation[n] - prev.translation[n]);
                !x.hypot(y).is_finite() || !z.is_finite()
            }) {
                Some(Issue::Geometry)
            } else {
                None
            };
            if let Some(issue) = issue {
                self.rejected.push(Refusal {
                    first: p.first,
                    last_row: p.last_row,
                    issue,
                });
                continue;
            }
            if let Some(life) = parent {
                p.lifetime = life;
            }
            p.previous_row = prior.map(|prev| prev.first.field_row_ordinal);
            if let Some(tail) = &mut p.projectile {
                tail.target = live(actors, channels, tail.reference, p.first, PROJECTILE);
            }
            previous.insert(id, self.points.len());
            clocks.insert(id, p.first);
            self.points.push(p);
        }
    }
}
