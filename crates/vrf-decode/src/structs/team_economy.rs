//! `BombGameState.TeamEconomy` -- team loadout value per round.

use vrf_bitio::BitReader;

use super::Result;
use super::framing::{decode_elements, member_name};

/// Names this blob in error messages.
const CONTEXT: &str = "TeamEconomy";

/// A single team economy update.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TeamEconomyUpdate {
    /// Zero-based team index (0 = first team, 1 = second team).
    pub index: u32,
    /// Team component NetGUID, retained under the historical export label.
    pub replication_id: Option<u32>,
    /// Total loadout value for the team this round.
    pub loadout_value: Option<i32>,
    /// Average loadout value per player for the team this round.
    pub average_loadout_value: Option<i32>,
}

impl TeamEconomyUpdate {
    /// The measured Team pointer is a nonzero dynamic component reference.
    /// Resolve it under the enclosing game state in the same stream.
    #[must_use]
    pub fn team_component_net_guid(&self) -> Option<u32> {
        self.replication_id.filter(|id| *id != 0 && id & 1 == 0)
    }
}

/// Decode a `BombGameState.TeamEconomy` blob by declared name. Hardcoded
/// FName index `241` is Team, a packed component reference.
pub fn decode_team_economy_declared(
    reader: &mut BitReader<'_>,
    declared: &[Option<&str>],
) -> Result<Vec<TeamEconomyUpdate>> {
    decode_elements(
        reader,
        CONTEXT,
        |handle| member_name(declared, handle, CONTEXT),
        |index| TeamEconomyUpdate {
            index,
            ..TeamEconomyUpdate::default()
        },
        // Each member owes its whole window; the IntPacked one, declared as
        // `241`, is reported as `ReplicationId`.
        |row, name, sub| {
            Ok(Some(match name {
                "241" => {
                    row.replication_id = Some(sub.read_int_packed()?);
                    "ReplicationId"
                }
                "LoadoutValue" => {
                    row.loadout_value = Some(sub.read_i32()?);
                    "LoadoutValue"
                }
                "AverageLoadoutValue" => {
                    row.average_loadout_value = Some(sub.read_i32()?);
                    "AverageLoadoutValue"
                }
                _ => return Ok(None),
            }))
        },
    )
}

#[cfg(test)]
mod tests {
    use super::super::StructBlobError;
    use super::*;

    // 12.01 sample-1, first TeamEconomy update. No player identifiers.
    const INITIAL: [u8; 36] = [
        4, 2, 108, 16, 124, 110, 64, 0, 0, 0, 0, 112, 64, 0, 0, 0, 0, 0, 4, 108, 16, 128, 110, 64,
        0, 0, 0, 0, 112, 64, 0, 0, 0, 0, 0, 0,
    ];

    #[test]
    fn legacy_economy_uses_declared_handles_and_preserves_values() {
        let mut names = [None; 59];
        names[53] = Some("241");
        names[54] = Some("LoadoutValue");
        names[55] = Some("AverageLoadoutValue");
        let rows = decode_team_economy_declared(&mut BitReader::new(&INITIAL), &names).unwrap();
        assert_eq!(rows[0].team_component_net_guid(), Some(62));
        assert_eq!(rows[1].team_component_net_guid(), Some(64));
        assert_eq!(
            rows,
            vec![
                TeamEconomyUpdate {
                    index: 0,
                    replication_id: Some(62),
                    loadout_value: Some(0),
                    average_loadout_value: Some(0)
                },
                TeamEconomyUpdate {
                    index: 1,
                    replication_id: Some(64),
                    loadout_value: Some(0),
                    average_loadout_value: Some(0)
                },
            ]
        );
        // Next captured update: independently read little-endian Int32 values.
        let update = [
            4, 2, 110, 64, 48, 17, 0, 0, 112, 64, 112, 3, 0, 0, 0, 4, 110, 64, 248, 17, 0, 0, 112,
            64, 152, 3, 0, 0, 0, 0,
        ];
        let rows = decode_team_economy_declared(&mut BitReader::new(&update), &names).unwrap();
        assert_eq!(rows[0].replication_id, None);
        assert_eq!(rows[0].team_component_net_guid(), None);
        assert_eq!(rows[0].loadout_value, Some(4400));
        assert_eq!(rows[0].average_loadout_value, Some(880));
        assert_eq!(rows[1].loadout_value, Some(4600));
        assert_eq!(rows[1].average_loadout_value, Some(920));
        // Renaming a declared member must fail rather than use its old handle.
        names[54] = Some("UnrecognizedMember");
        assert!(matches!(
            decode_team_economy_declared(&mut BitReader::new(&INITIAL), &names),
            Err(StructBlobError::UnsupportedMember { handle: 54, .. })
        ));
        assert!(matches!(
            decode_team_economy_declared(&mut BitReader::new(&INITIAL), &[]),
            Err(StructBlobError::UndeclaredHandle { handle: 53, .. })
        ));
    }
}
