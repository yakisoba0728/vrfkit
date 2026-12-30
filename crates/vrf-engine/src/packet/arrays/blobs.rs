#![forbid(unsafe_code)]

//! The struct decoders return sparse edits. A missing member means it was
//! unwritten, so it contributes no child. Each edit preserves wire order.

use super::{Decoder, Expansion, Field, Group, slots};
use vrf_base::Cursor;
use vrf_decode::{ArrayDecodeStats, decode_unique_object_ref_array, structs};
use vrf_records::FieldValue;

fn integer(n: impl Into<i64>) -> FieldValue {
    FieldValue::I64(n.into())
}

impl Decoder<'_> {
    pub(super) fn multi(&mut self, raw: &[u8], bits: u32) {
        let mut stats = ArrayDecodeStats::default();
        let entries = decode_unique_object_ref_array(raw, bits, &mut stats);
        if let Some(items) = self.stats.accept_array(&stats, entries) {
            for (i, guid) in items {
                self.emit(|names| Field {
                    name: Some(names.format(format_args!("MultiContents[{i}]"))),
                    value: integer(guid),
                    ..Field::default()
                });
                self.stats.multi_contents_items_emitted += 1;
            }
        }
    }

    fn members<const N: usize>(
        &mut self,
        parent: &str,
        index: u32,
        values: [(&str, Option<FieldValue>); N],
    ) {
        for (key, value) in values {
            if let Some(value) = value {
                self.emit(|names| Field {
                    name: Some(names.format(format_args!("{parent}[{index}].{key}"))),
                    value,
                    ..Field::default()
                });
            }
        }
    }

    fn results(&mut self, parent: &str, row: structs::RoundResult) {
        let rows = self.mode.rows();
        // A present enum still counts as a child in diagnostics, but it
        // needs neither an owned label nor a formatted team prefix.
        let label = |s: &str| {
            if rows {
                FieldValue::Str(s.into())
            } else {
                FieldValue::None
            }
        };
        let index = row.round_number;
        self.members(
            parent,
            index,
            [
                ("RoundNumber", Some(integer(index))),
                ("WinningTeam", row.winning_team.map(FieldValue::Str)),
                (
                    "WinningTeamRole",
                    row.winning_team_role.map(|r| label(r.as_str())),
                ),
                ("RoundResult", row.round_result.map(|r| label(r.as_str()))),
                ("WinningTeamMode", row.winning_team_mode.map(integer)),
            ],
        );
        if let Some(teams) = row.team_results {
            let prefix = if rows {
                format!("{parent}[{index}].TeamResults")
            } else {
                String::new()
            };
            for team in teams {
                self.members(
                    &prefix,
                    team.index,
                    [
                        ("TeamName", team.team_name.map(FieldValue::Str)),
                        ("TeamNumber", team.team_number.map(integer)),
                        ("TeamRole", team.team_role.map(|r| label(r.as_str()))),
                        ("TeamOutcome", team.team_outcome.map(integer)),
                    ],
                );
            }
        }
    }

    fn blob<T>(&mut self, rows: structs::Result<Vec<T>>, mut emit: impl FnMut(&mut Self, T)) {
        match rows {
            Ok(entries) => {
                self.stats.struct_blobs_decoded += u64::from(!entries.is_empty());
                for entry in entries {
                    emit(self, entry);
                }
            }
            Err(error) => {
                self.stats.struct_blobs_failed += 1;
                self.stats
                    .struct_blob_first_error
                    .get_or_insert_with(|| error.to_string());
            }
        }
    }

    pub(super) fn struct_rows(
        &mut self,
        group: Option<&Group>,
        kind: Expansion,
        parent: &str,
        raw: &[u8],
        bits: u32,
    ) {
        let Ok(mut cursor) = Cursor::with_bit_len(raw, bits.into()) else {
            self.stats.struct_blobs_failed += 1;
            self.stats
                .struct_blob_first_error
                .get_or_insert_with(|| "declared bit length exceeds buffer".into());
            return;
        };
        let names = slots(group);
        match kind {
            Expansion::Results => self.blob(
                structs::decode_round_results(&mut cursor, &names),
                |d, row| {
                    d.results(parent, row);
                },
            ),
            Expansion::Economy => self.blob(
                structs::decode_team_economy_declared(&mut cursor, &names),
                |d, row| {
                    d.members(
                        parent,
                        row.index,
                        [
                            ("Index", Some(integer(row.index))),
                            ("ReplicationId", row.replication_id.map(integer)),
                            ("LoadoutValue", row.loadout_value.map(integer)),
                            (
                                "AverageLoadoutValue",
                                row.average_loadout_value.map(integer),
                            ),
                        ],
                    );
                },
            ),
            Expansion::Info => self.blob(
                structs::decode_round_infos(&mut cursor, &names),
                |d, row| {
                    d.members(
                        parent,
                        row.index,
                        [
                            ("RoundNumber", row.round_number.map(integer)),
                            ("StartOfRoundMoney", row.start_of_round_money.map(integer)),
                            (
                                "StartOfRoundLoadoutValue",
                                row.start_of_round_loadout_value.map(integer),
                            ),
                            ("EndOfRoundMoney", row.end_of_round_money.map(integer)),
                            (
                                "EndOfRoundLoadoutValue",
                                row.end_of_round_loadout_value.map(integer),
                            ),
                        ],
                    );
                },
            ),
            _ => unreachable!(),
        }
    }
}
