#![forbid(unsafe_code)]

//! Validate a whole call atomically. A malformed run can affect several
//! actors, so invalidate every touched segment before resuming.
use super::*;
use crate::rpc;
use vrf_decode::wire::health;
use vrf_records::{CLASS_NET_CACHE_SUFFIX, PacketSchema};

pub(super) const PROJECTILE: &str = "/Game/Characters/Pandemic/S0/Ability_E/Projectile_Pandemic_E_SmokeScreen_NoCollision.Projectile_Pandemic_E_SmokeScreen_NoCollision_C";
const TUNNEL: &str = "/Game/Characters/Sprinter/S0/Ability_4/GameObject_Sprinter_4_Tunnel.GameObject_Sprinter_4_Tunnel_C";
const ANCHOR: &str = "/Game/Characters/Mage/S0/Ability_Q/GameObject_Mage_Q_WallManager.GameObject_Mage_Q_WallManager_C";
const FIRE: &str = "/Game/Characters/Phoenix/S0/Ability_Q/Production/GameObject_Phoenix_Q_FlameWallManager_Production.GameObject_Phoenix_Q_FlameWallManager_Production_C";
const SMOKE: &str = "/Game/Characters/Pandemic/S0/Ability_E/GameObject_Pandemic_E_SmokeScreenManager.GameObject_Pandemic_E_SmokeScreenManager_C";

type Field = (&'static str, u32);
const TUNNEL_FIELDS: [Field; 3] = [
    ("249", 3_900_929_965),
    ("Translation", 1_558_103_964),
    ("Scale3D", 4_194_281_276),
];
const FIELDS: [Field; 6] = [
    ("249", 177_696_787),
    ("Translation", 2_794_273_677),
    ("Scale3D", 1_639_439_377),
    ("ProjectileLocation", 3_168_914_961),
    ("ValveDistance", 2_659_545_020),
    ("CreatingProjectile", 1_904_779_440),
];

impl Wall {
    pub(super) fn class(path: &str) -> Option<Self> {
        match path {
            TUNNEL => Some(Self::Sprinter),
            ANCHOR => Some(Self::Mage),
            FIRE => Some(Self::Phoenix),
            SMOKE => Some(Self::Pandemic),
            _ => None,
        }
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
            Self::Mage => mage(version),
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
            Self::Pandemic => mage(version) || matches!(version, "11.09" | "12.06" | "12.09"),
        }
    }
    fn declaration(self) -> (Field, &'static [Field]) {
        let smoke = ("MulticastAddSmokeScreenPoint", 4_206_074_434);
        match self {
            Self::Sprinter => (("MulticastAddTunnelPoint", 1_127_608_755), &TUNNEL_FIELDS),
            Self::Mage => (("MulticastAddAnchor", 256_808_577), &FIELDS[..3]),
            Self::Phoenix => (smoke, &FIELDS[..3]),
            Self::Pandemic => (smoke, &FIELDS),
        }
    }
}

fn function(row: &FieldRecord) -> Option<&str> {
    let label = row.field_name.as_deref()?;
    Some(label.split_once('.').map_or(label, |(name, _)| name))
}
fn candidate(row: &FieldRecord) -> bool {
    (row.handle == 1
        && row
            .group_path
            .strip_suffix(CLASS_NET_CACHE_SUFFIX)
            .and_then(Wall::class)
            .is_some())
        || matches!(
            row.field_name.as_deref().and_then(|s| s.split_once('.')),
            Some((
                "MulticastAddTunnelPoint" | "MulticastAddAnchor" | "MulticastAddSmokeScreenPoint",
                _
            ))
        )
}
impl Point {
    fn parse(
        actors: &Actors,
        schema: PacketSchema<'_>,
        rows: &[FieldRecord],
        first: Position,
        version: &str,
    ) -> Result<Self, Issue> {
        let start = rows.first().ok_or(Issue::Arguments)?;
        let path = start
            .group_path
            .strip_suffix(CLASS_NET_CACHE_SUFFIX)
            .ok_or(Issue::Route)?;
        let wall = Wall::class(path)
            .filter(|w| w.supports(version))
            .ok_or(Issue::Route)?;
        let ((name, crc), args) = wall.declaration();
        if start.handle != 1 || rpc::route(actors, schema, start, name, crc) != Some(path) {
            return Err(Issue::Declaration);
        }
        let lifetime = Lifetime::read(actors, start.actor_net_guid, start.channel_index)
            .ok_or(Issue::Lifetime)?;
        if rows.len() != args.len() {
            return Err(Issue::Arguments);
        }
        let rpc_path = format!("{path}:{name}");
        for (slot, (row, &(member, checksum))) in rows.iter().zip(args).enumerate() {
            if !rpc::same(start, row)
                || row.compatible_checksum != Some(checksum)
                || row.field_name.as_deref().and_then(|s| s.split_once('.')) != Some((name, member))
                || !rpc::argument(schema, row, &rpc_path, slot as u32, member, checksum)
            {
                return Err(Issue::Declaration);
            }
        }
        let vector = |i: usize| rpc::vector(&rows[i]).ok_or(Issue::Geometry);
        let rotation_xyz = vector(0)?;
        let translation = vector(1)?;
        let scale = vector(2)?;
        if rotation_xyz[..2] != [0., 0.] || rotation_xyz[2].abs() > 1. || scale != [1.; 3] {
            return Err(Issue::Geometry);
        }
        let projectile = if wall == Wall::Pandemic {
            Some(Projectile {
                location: vector(3)?,
                valve_distance: rpc::double(&rows[4]).ok_or(Issue::Geometry)?,
                reference: health::field_guid(&rows[5]).map_err(|_| Issue::Arguments)?,
                target: None,
            })
        } else {
            None
        };
        let last_row = first.field_row_ordinal + rows.len() as u64 - 1;
        Ok(Self {
            lifetime,
            first,
            last_row,
            wall,
            rotation_xyz,
            translation,
            scale,
            projectile,
            previous_row: None,
        })
    }
    fn connect(
        &mut self,
        actors: &Table<'_>,
        prior: Option<&Point>,
        clock: Option<Position>,
    ) -> Result<(), Issue> {
        self.lifetime = actors
            .live(self.lifetime.actor, self.first, &self.lifetime.path)
            .ok_or(Issue::Lifetime)?;
        if clock.is_some_and(|last| !last.precedes(self.first)) {
            return Err(Issue::Clock);
        }
        if let Some(before) = prior {
            let [dx, dy, dz] = std::array::from_fn(|n| self.translation[n] - before.translation[n]);
            if !dx.hypot(dy).is_finite() || !dz.is_finite() {
                return Err(Issue::Geometry);
            }
            self.previous_row = Some(before.first.field_row_ordinal);
        }
        if let Some(projectile) = &mut self.projectile {
            projectile.target = actors.live(projectile.reference, self.first, PROJECTILE);
        }
        Ok(())
    }
}

pub(super) type Call = Result<Point, (Refusal, Vec<u32>)>;
impl Builder {
    pub(super) fn capture_points(
        &mut self,
        actors: &Actors,
        batch: ReplayRecords<'_>,
        base: u64,
        version: &str,
    ) {
        let mut rows = batch.fields;
        while let Some((row, rest)) = rows.split_first() {
            if !candidate(row) {
                rows = rest;
                continue;
            }
            let first = Position::new(row, base + (batch.fields.len() - rows.len()) as u64);
            let name = function(row).unwrap_or_default();
            let count = 1 + rest
                .iter()
                .take_while(|f| {
                    candidate(f)
                        && !f.field_name.as_deref().is_some_and(|n| n.ends_with(".249"))
                        && function(f).unwrap_or_default() == name
                })
                .count();
            let (call, tail) = rows.split_at(count);
            let parsed = Point::parse(actors, batch.schema, call, first, version);
            self.calls.push(parsed.map_err(|issue| {
                (
                    reject(first, count, issue),
                    call.iter().map(|r| r.actor_net_guid).collect(),
                )
            }));
            rows = tail;
        }
    }
}

impl History {
    pub(super) fn points(&mut self, calls: Vec<Call>, actors: &Table<'_>) {
        let mut last = BTreeMap::<u32, usize>::new();
        let mut clocks = BTreeMap::new();
        for call in calls {
            let mut point = match call {
                Ok(v) => v,
                Err((refusal, ids)) => {
                    for id in ids {
                        last.remove(&id);
                    }
                    self.rejected.push(refusal);
                    continue;
                }
            };
            let id = point.lifetime.actor;
            let previous = last.remove(&id).map(|i| &self.points[i]);
            if let Err(issue) = point.connect(actors, previous, clocks.get(&id).copied()) {
                self.rejected.push(Refusal {
                    first: point.first,
                    last_row: point.last_row,
                    issue,
                });
                continue;
            }
            clocks.insert(id, point.first);
            last.insert(id, self.points.len());
            self.points.push(point);
        }
    }
}
