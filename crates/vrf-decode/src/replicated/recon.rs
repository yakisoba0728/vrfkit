use super::{Error, Result, expect, fixed, packed, reference, sparse, wire};

/// The two h2 team reveal lists and the addition of the team member.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum RevealLayout {
    Characters,
    Actors,
    ActorsWithTeam,
}

/// A single list delta, independent of the source property.
#[derive(Clone, Debug, PartialEq)]
pub struct RevealDelta {
    capacity: u8,
    writes: Vec<RevealWrite>,
}

/// A target reference can move without a new duration or team reference.
/// Neither optional field supplies a default for an omitted member.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub struct RevealWrite {
    pub index: u8,
    pub actor_net_guid: u32,
    pub duration: Option<RevealDuration>,
    /// The registered team component of the instigating player.
    pub instigator_team_net_guid: Option<u32>,
}

/// The two duration members are always transmitted together.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub struct RevealDuration {
    pub expected_end_time: f32,
    pub infinite: bool,
}

impl RevealWrite {
    #[must_use]
    pub fn leaf_count(&self) -> u32 {
        1 + 2 * u32::from(self.duration.is_some())
            + u32::from(self.instigator_team_net_guid.is_some())
    }
}

impl RevealDelta {
    #[must_use]
    pub fn capacity(&self) -> u8 {
        self.capacity
    }

    /// Transmitted suffix in increasing, zero-based slot order.
    #[must_use]
    pub fn writes(&self) -> &[RevealWrite] {
        &self.writes
    }

    /// Resize before applying the new targets. Missing history leaves
    /// unknown slots. Compare target sets only after all writes are applied.
    pub fn apply(&self, targets: &mut Vec<Option<u32>>) {
        targets.resize(self.capacity.into(), None);
        for write in &self.writes {
            targets[usize::from(write.index)] = Some(write.actor_net_guid);
        }
    }
}

impl RevealLayout {
    /// Measured list declarations for an exact replay branch.
    pub fn for_branch(branch: &str) -> Option<Self> {
        Some(match wire::measured_version(branch)? {
            "11.08" | "11.10" => Self::Characters,
            "12.02" | "12.03" | "12.05" | "12.06" | "12.07" | "12.08" | "12.09" | "13.01"
            | "13.02" | "13.04" | "13.05" | "13.06" => Self::Actors,
            "13.10" | "13.11" | "china-13.11" => Self::ActorsWithTeam,
            _ => return None,
        })
    }

    /// Zero-based property slot of LastRevealSource on the same component.
    #[must_use]
    pub const fn source_slot(self) -> u32 {
        match self {
            Self::Characters => 5,
            Self::Actors => 7,
            Self::ActorsWithTeam => 8,
        }
    }

    /// Read a complete list window. Verify the owner, child signatures
    /// and target/component identities against the current stream's cache.
    pub fn decode(self, raw: &[u8], bits: u32) -> Result<RevealDelta> {
        let chars = self == Self::Characters;
        let (capacity, writes) = sparse(raw, bits, if chars { 4 } else { 5 }, |r, index| {
            let actor_net_guid = reference(r, 3)?;
            if chars && actor_net_guid >= 1 << 14 {
                return Err(Error::Layout);
            }
            let mut next = packed(r)?;
            let duration = if !chars && next == 5 {
                expect(r, 32)?;
                let expected_end_time = r.read_f32()?;
                fixed(r, 5, 1)?;
                let infinite = r.read_bit()?;
                if expected_end_time.to_bits() != 0 || !infinite {
                    return Err(Error::Value);
                }
                next = packed(r)?;
                Some(RevealDuration {
                    expected_end_time,
                    infinite,
                })
            } else {
                None
            };
            let instigator_team_net_guid = if self == Self::ActorsWithTeam && next == 7 {
                let width = packed(r)?;
                if !matches!(width, 8 | 16) {
                    return Err(Error::Layout);
                }
                let team = wire::exact_packed(r.sub_reader(width.into())?, Error::Window)?;
                if team == 0 || team & 1 != 0 || team == actor_net_guid {
                    return Err(Error::Value);
                }
                next = packed(r)?;
                Some(team)
            } else {
                None
            };
            if next != 0 {
                return Err(Error::Layout);
            }
            Ok(RevealWrite {
                index,
                actor_net_guid,
                duration,
                instigator_team_net_guid,
            })
        })?;
        let prefix = writes.first().map_or(0, |w| w.index);
        if prefix as usize + writes.len() != capacity as usize {
            return Err(Error::Layout);
        }
        for (i, w) in writes.iter().enumerate() {
            if writes[..i]
                .iter()
                .any(|other| other.actor_net_guid == w.actor_net_guid)
            {
                return Err(Error::Value);
            }
        }
        Ok(RevealDelta { capacity, writes })
    }
}

#[cfg(test)]
mod tests;
