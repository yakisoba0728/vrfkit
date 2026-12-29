//! Each table entry is an edge in the live TArray declaration tree.
//! Inspect only enum payloads. Other scalar windows remain untouched.

use super::{Code, Decoder, Element, Error, Member, Scope, signature};
use crate::{FieldDeclaration, FieldRecord};
use smallvec::SmallVec;
use vrf_bitio::BitReader;
use vrf_schema::NetFieldExportGroup;

macro_rules! roots {
    ($($crc:literal => $name:literal,)+) => {
        pub(super) const ROOTS: &[(u32, &str)] = &[$(($crc, $name),)+];

        pub(super) fn root(crc: u32) -> Option<&'static str> {
            match crc {
                $($crc => Some($name),)+
                _ => None,
            }
        }
    };
}

roots! {
    94312920 => "SlotModifiers",
    2128990497 => "Begin VFX Particle Info",
    641767524 => "Duration VFX Particle Info",
    1307891182 => "End Ground VFX Particle Info",
    3082188509 => "End VFX Particle Info",
    1006746728 => "Get Damage VFX Particle Info",
    3363157907 => "Rounds",
    1349268968 => "AllPlayersObfuscatedPlayerInformation",
    1493759848 => "KillData",
    976048801 => "TrackedRewards",
    1374206702 => "ReplicatedAbilityTunings",
    576266545 => "AbilityCastsThisRound",
    3301618856 => "ServerActiveEffects",
    1690573007 => "RoundResults",
    303536822 => "NodeArray",
    3644336026 => "ModulesCleanedUpByServer",
    785905880 => "AssistsList",
    3860219720 => "TeamComponents",
}

pub(super) fn decode(
    decoder: Decoder<'_>,
    group: &NetFieldExportGroup,
    row: &FieldRecord,
    field: FieldDeclaration<'_>,
    scope: Scope,
) -> Result<Vec<Member>, Error> {
    let Some(raw) = row.raw_bits.as_deref() else {
        return Err(Error::Framing);
    };
    if !vrf_decode::is_zero_padded(raw, row.bit_count) {
        return Err(Error::Framing);
    }
    let mut walk = Walk {
        decoder,
        group,
        scope,
        path: SmallVec::new(),
        values: Vec::new(),
        remaining: vrf_decode::MAX_TOTAL_LEAVES,
    };
    let reader = BitReader::with_bit_len(raw, row.bit_count.into())?;
    walk.array(reader, field.compatible_checksum, field.handle)?;
    Ok(walk.values)
}

struct Walk<'a> {
    decoder: Decoder<'a>,
    group: &'a NetFieldExportGroup,
    scope: Scope,
    path: SmallVec<[Element; 5]>,
    values: Vec<Member>,
    remaining: usize,
}

fn packed(reader: &mut BitReader<'_>) -> Result<u32, Error> {
    reader.read_minimal_int_packed()?.ok_or(Error::Framing)
}

impl Walk<'_> {
    fn array(&mut self, mut r: BitReader<'_>, parent: u32, slot: u32) -> Result<(), Error> {
        let capacity = packed(&mut r)?;
        if capacity > vrf_decode::MAX_ELEMENTS || self.path.len() >= 5 {
            return Err(Error::Limit);
        }
        let mut last = 0;
        loop {
            let index = packed(&mut r)?;
            if index == 0 {
                break;
            }
            if index <= last || index > capacity {
                return Err(Error::Framing);
            }
            last = index;
            self.path.push(Element {
                array_handle: slot,
                index: index - 1,
            });
            let mut previous = 0;
            let mut count = 0;
            loop {
                let encoded = packed(&mut r)?;
                if encoded == 0 {
                    break;
                }
                count += 1;
                if count > vrf_decode::MAX_FIELDS_PER_ELEMENT || self.remaining == 0 {
                    return Err(Error::Limit);
                }
                self.remaining -= 1;
                let bits = packed(&mut r)?;
                if encoded <= previous || bits == 0 {
                    return Err(Error::Framing);
                }
                previous = encoded;
                let child = r.sub_reader(bits.into())?;
                self.member(parent, slot, encoded - 1, child)?;
            }
            self.path.pop();
        }
        if capacity > 0
            && last == 0
            && (self.scope != Scope::Main
                || !matches!(parent, 976048801 | 4177120669 | 1657992962)
                || r.read_u8()? != 0)
        {
            return Err(Error::Framing);
        }
        r.at_end().then_some(()).ok_or(Error::Framing)
    }

    fn member(
        &mut self,
        parent: u32,
        slot: u32,
        handle: u32,
        mut r: BitReader<'_>,
    ) -> Result<(), Error> {
        let field = self.group.get_field(handle).ok_or(Error::Declaration)?;
        let crc = field.compatible_checksum;
        let expected = self.decoder.member(parent, slot, handle);
        if expected.is_some_and(|n| n != crc) {
            return Err(Error::Declaration);
        }
        // The generated container name participates twice, once for the
        // array and once for its element. A matching prefix alone is weak.
        if crc == 4212215710
            && (vrf_schema::property_checksum(&field.name, "TArray", 580831892) != Some(crc)
                || vrf_schema::property_checksum(&field.name, "FCharacterAbilityEffectInfo", crc)
                    != Some(2611805390))
        {
            return Err(Error::Declaration);
        }
        if let Some(sig) = signature(crc) {
            if expected != Some(crc) || !sig.nested || !sig.accepts(&field.name) {
                return Err(Error::Declaration);
            }
            if r.bits_remaining() != u64::from(sig.width) {
                return Err(Error::Value);
            }
            self.values.push(Member {
                path: self.path.clone(),
                handle,
                code: Code {
                    signature: sig,
                    value: r.read_bits(sig.width.into())? as u8,
                },
            });
        } else if let Some(name) = container(crc) {
            let valid = if name.ends_with('_') {
                super::super::generated_name(&field.name, name)
            } else {
                field.name == name
            };
            if expected != Some(crc) || !valid {
                return Err(Error::Declaration);
            }
            self.array(r, crc, handle)?;
        }
        Ok(())
    }
}

fn container(crc: u32) -> Option<&'static str> {
    Some(match crc {
        385022507 => "Reports",
        1722537436 => "Interactions",
        2666639944 => "DealtIteractions",
        3232674248 => "ReceivedInteractions",
        1079137736 | 2511148387 => "RegionalDamageInteractions",
        1689463717 => "AssistingPlayers",
        4177120669 => "EffectLocations_43_",
        4212215710 => "Effects_16_",
        1657992962 => "AffectedTargetsArray_29_",
        3597032544 => "FloatValues",
        3133045507 => "VectorValues",
        865691585 => "ObjectValues",
        2407415955 => "TeamResults",
        2026293610 => "EliminatedTeams",
        _ => return None,
    })
}

impl Decoder<'_> {
    fn member(self, parent: u32, slot: u32, h: u32) -> Option<u32> {
        let shift = u32::from(matches!(self.version, "13.10" | "13.11" | "china-13.11"));
        let expanded = self.rounds.expanded();
        let result = slot + if expanded { 10 } else { 3 };
        Some(match (parent, h) {
            (94312920, _) if h == slot + 1 => 117149320,
            (94312920, _) if h == slot + 2 => 615017706,
            (3363157907, 4) => 385022507,
            (385022507, 9) => 115065496,
            (385022507, 10) => 1722537436,
            (385022507, _) if h == 102 + 2 * shift => 2349523235,
            (385022507, _) if h == 108 + 2 * shift => 1731223731,
            (1722537436, 17) => 4074180758,
            (1722537436, 23) => 1378464178,
            (1722537436, 26) => 2666639944,
            (1722537436, _) if h == 61 + shift => 3232674248,
            (2666639944, 30) => 3500230988,
            (2666639944, 34) => 4144175145,
            (2666639944, _) if h == 44 + shift => 1079137736,
            (3232674248, _) if h == 65 + shift => 1930347418,
            (3232674248, _) if h == 69 + shift => 2063140407,
            (3232674248, _) if h == 79 + 2 * shift => 2511148387,
            (1079137736, _) if h == 45 + shift => 2237993796,
            (2511148387, _) if h == 80 + 2 * shift => 6302035,
            (1349268968, _) if h == slot + 3 => 2394924769,
            (1493759848, 6) => 1689463717,
            (1493759848, 11) => 3229265809,
            (976048801, _) if h == slot + 13 => 3589631714,
            (976048801, _) if h == slot + 14 => 1118571008,
            (1374206702, 4) => 1038463158,
            (576266545, 4) => 4228208913,
            (576266545, 6) => 2267879547,
            (576266545, 9) => 4177120669,
            (576266545, 13) => 4212215710,
            (4212215710, 14) => self.ability_statistic().compatible_checksum,
            (4212215710, 18) => 1657992962,
            (3301618856, 9) => 3597032544,
            (3301618856, 13) => 3133045507,
            (3301618856, 17) => 865691585,
            (3301618856, 34) => 4140995033,
            (1690573007, _) if expanded && h == slot + 1 => 3386225255,
            (1690573007, _) if h == slot + 2 + u32::from(expanded) => 1956960439,
            (1690573007, _) if expanded && h == slot + 4 => 2407415955,
            (1690573007, _) if h == result => 933158172,
            (1690573007, _) if h == result + 1 => 2026293610,
            (2407415955, _) if h == slot + 3 => 2303278884,
            (2407415955, _) if expanded && h == slot + 4 => 188413519,
            (303536822, 13) => 2922277532,
            (3644336026, 2) => 2697682273,
            (785905880, _) if h == slot + 1 => 3629164937,
            (3860219720, _) if h == slot + 2 => 3499119048,
            (3860219720, _) if h == slot + 3 => 1663795092,
            (_, _) if h == slot + 26 => super::particle_variant(parent)?.compatible_checksum,
            (_, _) if h == slot + 27 => super::particle_time_dilation(parent)?.compatible_checksum,

            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vrf_schema::NetFieldExport;

    #[test]
    fn statistic_checks_the_complete_generated_member_and_the_release_boundary() {
        let name = vrf_decode::OVERLAY_TABLE
            .iter()
            .find(|entry| entry.field_name.starts_with("Statistic_2_"))
            .unwrap()
            .field_name;
        for (version, crc) in [
            ("11.06", 2902927578),
            ("12.02", 2902927578),
            ("12.03", 1046360960),
            ("13.11", 1046360960),
            ("china-13.11", 1046360960),
        ] {
            let branch = format!("++Ares-Core+release-{version}");
            let decoder = Decoder::for_branch(&branch).unwrap();
            assert_eq!(decoder.ability_statistic().compatible_checksum, crc);
            for change in 0..5 {
                let mut group = NetFieldExportGroup::new("Synthetic".into(), 1, 25);
                let handle = if change == 3 { 15 } else { 14 };
                group.set_field(NetFieldExport {
                    handle,
                    name: if change == 1 {
                        format!("Statistic_2_{}", "A".repeat(32))
                    } else {
                        name.to_owned()
                    },
                    compatible_checksum: if change == 2 {
                        crc ^ 2902927578 ^ 1046360960
                    } else {
                        crc
                    },
                });
                let mut walk = Walk {
                    decoder,
                    group: &group,
                    scope: Scope::Checkpoint,
                    path: SmallVec::new(),
                    values: Vec::new(),
                    remaining: 1,
                };
                let width = if change == 4 { 8 } else { 7 };
                let value = BitReader::with_bit_len(&[73], width).unwrap();
                let outcome = walk.member(4212215710, 13, handle, value);
                match change {
                    0 => {
                        outcome.unwrap();
                        assert_eq!(walk.values[0].code.value, 73);
                        assert_eq!(walk.values[0].code.observed(), crc == 1046360960);
                    }
                    4 => assert_eq!(outcome, Err(Error::Value)),
                    _ => assert_eq!(outcome, Err(Error::Declaration)),
                }
            }
        }
    }

    #[test]
    fn generated_container_suffix_is_checked_even_for_an_empty_array() {
        let mut group = NetFieldExportGroup::new("Synthetic".into(), 1, 25);
        group.set_field(NetFieldExport {
            handle: 13,
            name: format!("Effects_16_{}", "2".repeat(32)),
            compatible_checksum: 4212215710,
        });
        let mut walk = Walk {
            decoder: Decoder::for_branch("++Ares-Core+release-12.02").unwrap(),
            group: &group,
            scope: Scope::Main,
            path: SmallVec::new(),
            values: Vec::new(),
            remaining: 1,
        };
        assert_eq!(
            walk.member(576266545, 2, 13, BitReader::new(&[0, 0])),
            Err(Error::Declaration)
        );
    }
}
