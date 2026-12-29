#![forbid(unsafe_code)]

//! Versioned RoundResults layout. In the expanded version the entire pair
//! of per-team results precedes the outcome, even for a single-round edit.

use crate::replicated::{Error, Result, dense, end, field, fixed, guid, small, sparse, window};
use vrf_base::Cursor;
use vrf_data::{BuildId, RoundLayout};

macro_rules! codes {
    ($ty:ident, $($variant:ident : $text:literal),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        #[repr(u8)]
        pub enum $ty {$($variant),+}
        impl $ty {
            const VALUES:&'static [Self]=&[$(Self::$variant),+];
            pub const fn from_code(value:u8)->Option<Self>{
                if (value as usize)<Self::VALUES.len(){Some(Self::VALUES[value as usize])}else{None}
            }
            pub const fn as_str(self)->&'static str{
                match self {$(Self::$variant=>$text),+}
            }
            pub fn from_label(label:&str)->Option<Self>{
                Self::VALUES.iter().copied().find(|v|v.as_str()==label)
            }
        }
    }
}

codes!(AresTeamRole, None:"none",Attacker:"attacker",Defender:"defender",FreeForAll:"free_for_all",Any:"any",RoleCount:"role_count");
codes!(AresRoundOutcome, Elimination:"elimination",Defuse:"defuse",Detonate:"detonate",TimeExpired:"time_expired",Cheat:"cheat",Surrendered:"surrendered",RoundOutcomeCount:"round_outcome_count",Invalid:"invalid");

#[derive(Default, Clone, Debug, Eq, PartialEq)]
pub struct RoundResult {
    pub round_number: u32,
    pub winning_team: Option<String>,
    pub winning_team_role: Option<AresTeamRole>,
    pub round_result: Option<AresRoundOutcome>,
    pub winning_team_mode: Option<u8>,
    pub team_results: Option<Vec<TeamRoundResult>>,
}

#[derive(Default, Clone, Debug, Eq, PartialEq)]
pub struct TeamRoundResult {
    pub index: u32,
    pub team_name: Option<String>,
    pub team_number: Option<i32>,
    pub team_role: Option<AresTeamRole>,
    pub team_outcome: Option<u8>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RoundResultLayout(RoundLayout);

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RoundResultUpdate {
    pub result: RoundResult,
    pub eliminated_teams: Option<Vec<EliminatedTeam>>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EliminatedTeam {
    pub index: u32,
    pub component_net_guid: u32,
}

impl RoundResultUpdate {
    pub fn leaf_count(&self) -> usize {
        let teams = self.result.team_results.as_deref().unwrap_or_default();
        let removed = self.eliminated_teams.as_deref().unwrap_or_default();
        3 + usize::from(self.result.winning_team_mode.is_some()) + teams.len() * 4 + removed.len()
    }
}

impl From<BuildId> for RoundResultLayout {
    fn from(build: BuildId) -> Self {
        Self(build.rounds())
    }
}

impl RoundResultLayout {
    pub fn for_branch(branch: &str) -> Option<Self> {
        BuildId::for_branch(branch).map(Self::from)
    }
    pub const fn parent(self) -> u32 {
        self.0.parent
    }
    pub const fn expanded(self) -> bool {
        self.0.expanded
    }
    pub fn decode(self, raw: &[u8], bits: u32) -> Result<Vec<RoundResultUpdate>> {
        let mut input = window(raw, bits)?;
        let (capacity, updates) = sparse(&mut input, 128, |r, i| self.round(r, u32::from(i)))?;
        if capacity == 0 {
            return Err(Error::Layout);
        }
        end(&input)?;
        if updates.is_empty() {
            return Err(Error::Window);
        }
        Ok(updates)
    }

    fn round(self, r: &mut Cursor<'_>, round_number: u32) -> Result<RoundResultUpdate> {
        let h = self.parent();
        let winning_team_mode = self.expanded().then(|| code(r, h + 1)).transpose()?;
        let start = h + 1 + u32::from(self.expanded());
        let winning_team = Some(name(r, start)?);
        let winning_team_role = Some(role(r, start + 1)?);
        let team_results = if self.expanded() {
            Some(dense(field(r, h + 4)?, 2..=2, |r, prior| {
                let team_name = Some(name(r, h + 5)?);
                fixed(r, h + 6, 32)?;
                Ok(TeamRoundResult {
                    index: prior.len() as u32,
                    team_name,
                    team_number: Some(r.read_i32()?),
                    team_role: Some(role(r, h + 7)?),
                    team_outcome: Some(code(r, h + 8)?),
                })
            })?)
        } else {
            None
        };
        let h = h + if self.expanded() { 10 } else { 3 };
        fixed(r, h, 4)?;
        let outcome = AresRoundOutcome::from_code(r.read_bits(4)? as u8).ok_or(Error::Value)?;
        let eliminated_teams = match r.clone().read_u8()? {
            0 => None,
            _ if self.0.lists => Some(eliminated(field(r, h + 1)?, h + 2)?),
            _ => return Err(Error::Scope),
        };
        small(r, 0)?;
        let result = RoundResult {
            round_number,
            winning_team,
            winning_team_mode,
            winning_team_role,
            team_results,
            round_result: Some(outcome),
        };
        Ok(RoundResultUpdate {
            result,
            eliminated_teams,
        })
    }
}

fn code(r: &mut Cursor<'_>, h: u32) -> Result<u8> {
    fixed(r, h, 3)?;
    Ok(r.read_bits(3)? as u8)
}

fn role(r: &mut Cursor<'_>, h: u32) -> Result<AresTeamRole> {
    AresTeamRole::from_code(code(r, h)?).ok_or(Error::Value)
}

fn name(r: &mut Cursor<'_>, h: u32) -> Result<String> {
    let mut value = field(r, h)?;
    let width = value.remaining();
    let expected = match width {
        97 => "Red",
        105 => "Blue",
        _ => return Err(Error::Layout),
    };
    let text = crate::scalar::name::<true>(&mut value, 5).map_err(|_| Error::Value)?;
    (value.at_end() && text == expected)
        .then_some(text)
        .ok_or(Error::Value)
}

fn eliminated(input: Cursor<'_>, h: u32) -> Result<Vec<EliminatedTeam>> {
    if !matches!(input.remaining(), 56 | 64 | 112) {
        return Err(Error::Layout);
    }
    dense(input, 1..=2, |r, seen: &[EliminatedTeam]| {
        let id = guid(r, h, &[8, 16])?;
        if id == 0 || id & 1 != 0 || seen.iter().any(|v| v.component_net_guid == id) {
            return Err(Error::Value);
        }
        Ok(EliminatedTeam {
            index: seen.len() as u32,
            component_net_guid: id,
        })
    })
}
