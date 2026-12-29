#![forbid(unsafe_code)]

//! Declared economy and round rows. Sparse reads retain wire order without
//! assigning a value to an unwritten slot. See RoundResultLayout for strict
//! capture of complete, version-specific updates.

mod rounds;
use StructBlobError as E;
pub use rounds::*;
use vrf_base::{Cursor, Fault};

pub type Result<T> = std::result::Result<T, StructBlobError>;

#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum StructBlobError {
    #[error("bit read: {0}")]
    BitIo(#[from] Fault),
    #[error("field decode: {0}")]
    Decode(#[from] crate::DecodeError),
    #[error("array count {count} exceeds maximum {max}")]
    ArrayCountTooLarge { count: u32, max: u32 },
    #[error("element index {index} >= declared count {count}")]
    IndexOutOfBounds { index: u32, count: u32 },
    #[error("field payload {bits} bits exceeds remaining {remaining}")]
    PayloadTooLarge { bits: u32, remaining: u64 },
    #[error("undeclared field handle {handle} in {context}")]
    UndeclaredHandle { handle: u32, context: &'static str },
    #[error("unsupported member {name} (handle {handle}) in {context}")]
    UnsupportedMember {
        name: String,
        handle: u32,
        context: &'static str,
    },
    #[error("element index {index} is repeated in {context}")]
    DuplicateIndex { index: u32, context: &'static str },
    #[error("member {name} (handle {handle}) is repeated in one element of {context}")]
    DuplicateMember {
        name: String,
        handle: u32,
        context: &'static str,
    },
    #[error("too many fields in element ({context})")]
    TooManyFields { context: &'static str },
    #[error("{enum_name} has no variant for value {value} in {context}")]
    UnknownEnumValue {
        enum_name: &'static str,
        value: u8,
        context: &'static str,
    },
    #[error("{name} enum width {bits} is invalid in {context}")]
    InvalidEnumWidth {
        name: String,
        bits: u64,
        context: &'static str,
    },
    #[error("not fully consumed: {remaining} bits left")]
    NotFullyConsumed { remaining: u64 },
    #[error("{name} (handle {handle}) left {remaining} of its {declared} bits unread in {context}")]
    MemberNotFullyConsumed {
        name: String,
        handle: u32,
        declared: u32,
        remaining: u64,
        context: &'static str,
    },
}

struct Member<'a> {
    context: &'static str,
    handle: u32,
    name: &'a str,
}

impl Member<'_> {
    fn unsupported(&self) -> E {
        E::UnsupportedMember {
            name: self.name.to_owned(),
            handle: self.handle,
            context: self.context,
        }
    }
    fn duplicate(&self) -> E {
        E::DuplicateMember {
            name: self.name.to_owned(),
            handle: self.handle,
            context: self.context,
        }
    }
    fn byte(&self, value: &mut Cursor<'_>) -> Result<u8> {
        let bits = value.remaining();
        if !(1..=8).contains(&bits) {
            return Err(E::InvalidEnumWidth {
                name: self.name.to_owned(),
                bits,
                context: self.context,
            });
        }
        Ok(value.read_bits(bits as u32)? as u8)
    }
    fn role(&self, value: &mut Cursor<'_>) -> Result<AresTeamRole> {
        let value = self.byte(value)?;
        AresTeamRole::from_code(value).ok_or(E::UnknownEnumValue {
            enum_name: "AresTeamRole",
            value,
            context: self.context,
        })
    }
}

fn rows<T: Clone + PartialEq>(
    r: &mut Cursor<'_>,
    declared: &[Option<&str>],
    context: &'static str,
    init: impl Fn(u32) -> T,
    apply: impl Fn(&mut T, &Member<'_>, &mut Cursor<'_>) -> Result<()>,
) -> Result<Vec<T>> {
    let count = r.packed()?;
    if count > u128::BITS {
        return Err(E::ArrayCountTooLarge {
            count,
            max: u128::BITS,
        });
    }
    let mut indices = 0u128;
    let mut output = Vec::new();
    while let Some(index) = r.packed()?.checked_sub(1) {
        if index >= count {
            return Err(E::IndexOutOfBounds { index, count });
        }
        let bit = 1_u128 << index;
        if indices & bit != 0 {
            return Err(E::DuplicateIndex { index, context });
        }
        indices |= bit;
        let mut row = init(index);
        let mut history = [(0, ""); 8];
        let mut used = 0;
        while let Some((handle, bits)) = r.read_packed_field_header()? {
            if bits > 65536 || u64::from(bits) > r.remaining() {
                return Err(E::PayloadTooLarge {
                    bits,
                    remaining: r.remaining(),
                });
            }
            if used == history.len() {
                return Err(E::TooManyFields { context });
            }
            let mut payload = r.sub_reader(bits.into())?;
            let name = declared
                .get(handle as usize)
                .and_then(|s| *s)
                .ok_or(E::UndeclaredHandle { handle, context })?;
            let member = Member {
                context,
                name,
                handle,
            };
            let seen = &history[..used];
            if seen.iter().any(|s| s.0 == handle) {
                return Err(member.duplicate());
            }
            // Two distinct handles can alias one member with identical value.
            let old = seen.iter().any(|s| s.1 == name).then(|| row.clone());
            apply(&mut row, &member, &mut payload)?;
            if !payload.at_end() {
                let label = if context == "TeamEconomy" && name == "241" {
                    "ReplicationId"
                } else {
                    name
                };
                return Err(E::MemberNotFullyConsumed {
                    name: label.to_owned(),
                    handle,
                    declared: bits,
                    remaining: payload.remaining(),
                    context,
                });
            }
            if old.as_ref().is_some_and(|v| v != &row) {
                return Err(member.duplicate());
            }
            history[used] = (handle, name);
            used += 1;
        }
        output.push(row);
    }
    if !r.at_end() {
        return Err(E::NotFullyConsumed {
            remaining: r.remaining(),
        });
    }
    Ok(output)
}

#[derive(Default, Clone, Debug, Eq, PartialEq)]
pub struct PlayerRoundInfo {
    pub index: u32,
    pub round_number: Option<i32>,
    pub start_of_round_money: Option<i32>,
    pub start_of_round_loadout_value: Option<i32>,
    pub end_of_round_money: Option<i32>,
    pub end_of_round_loadout_value: Option<i32>,
}

pub fn decode_round_infos(
    r: &mut Cursor<'_>,
    declared: &[Option<&str>],
) -> Result<Vec<PlayerRoundInfo>> {
    rows(
        r,
        declared,
        "RoundInfos",
        |index| PlayerRoundInfo {
            index,
            ..Default::default()
        },
        |entry, key, v| {
            let field = match key.name {
                "RoundNumber" => &mut entry.round_number,
                "StartOfRoundMoney" => &mut entry.start_of_round_money,
                "StartOfRoundLoadoutValue" => &mut entry.start_of_round_loadout_value,
                "EndOfRoundMoney" => &mut entry.end_of_round_money,
                "EndOfRoundLoadoutValue" => &mut entry.end_of_round_loadout_value,
                _ => return Err(key.unsupported()),
            };
            *field = Some(v.read_i32()?);
            Ok(())
        },
    )
}

#[derive(Default, Clone, Debug, Eq, PartialEq)]
pub struct TeamEconomyUpdate {
    pub index: u32,
    pub replication_id: Option<u32>,
    pub loadout_value: Option<i32>,
    pub average_loadout_value: Option<i32>,
}

impl TeamEconomyUpdate {
    pub fn team_component_net_guid(&self) -> Option<u32> {
        self.replication_id.filter(|n| *n > 0 && n & 1 == 0)
    }
}

pub fn decode_team_economy_declared(
    r: &mut Cursor<'_>,
    declared: &[Option<&str>],
) -> Result<Vec<TeamEconomyUpdate>> {
    rows(
        r,
        declared,
        "TeamEconomy",
        |index| TeamEconomyUpdate {
            index,
            ..Default::default()
        },
        |entry, key, v| {
            match key.name {
                "241" => entry.replication_id = Some(v.packed()?),
                "LoadoutValue" => entry.loadout_value = Some(v.read_i32()?),
                "AverageLoadoutValue" => entry.average_loadout_value = Some(v.read_i32()?),
                _ => return Err(key.unsupported()),
            }
            Ok(())
        },
    )
}

pub fn decode_round_results(
    r: &mut Cursor<'_>,
    declared: &[Option<&str>],
) -> Result<Vec<RoundResult>> {
    rows(
        r,
        declared,
        "RoundResults",
        |round_number| RoundResult {
            round_number,
            ..Default::default()
        },
        |entry, key, v| {
            match key.name {
                "WinningTeam" => entry.winning_team = Some(crate::scalar::name::<true>(v, 1024)?),
                "WinningTeamRole" => entry.winning_team_role = Some(key.role(v)?),
                "RoundResult" => {
                    let value = key.byte(v)?;
                    entry.round_result = Some(AresRoundOutcome::from_code(value).ok_or(
                        E::UnknownEnumValue {
                            enum_name: "AresRoundOutcome",
                            value,
                            context: key.context,
                        },
                    )?);
                }
                "WinningTeamMode" => entry.winning_team_mode = Some(key.byte(v)?),
                "TeamResults" => entry.team_results = Some(teams(v, declared)?),
                "EliminatedTeams" => v.skip_remaining(),
                _ => return Err(key.unsupported()),
            }
            Ok(())
        },
    )
}

fn teams(r: &mut Cursor<'_>, declared: &[Option<&str>]) -> Result<Vec<TeamRoundResult>> {
    rows(
        r,
        declared,
        "TeamResults",
        |index| TeamRoundResult {
            index,
            ..Default::default()
        },
        |entry, key, v| {
            match key.name {
                "TeamName" => entry.team_name = Some(crate::scalar::name::<true>(v, 1024)?),
                "TeamNumber" => entry.team_number = Some(v.read_i32()?),
                "TeamRole" => entry.team_role = Some(key.role(v)?),
                "TeamOutcome" => entry.team_outcome = Some(key.byte(v)?),
                _ => return Err(key.unsupported()),
            }
            Ok(())
        },
    )
}
