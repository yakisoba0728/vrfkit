//! Struct blobs and `MultiContents`, decoded by `vrf-decode`.

use vrf_bitio::BitReader;
use vrf_decode::{ArrayDecodeStats, structs};
use vrf_export::FieldValue;

use super::{StructBlob, declared_names};
use crate::sink::intern::push_u32;
use crate::sink::{ExportSink, FieldValues};

impl ExportSink<'_> {
    /// Decode a `MultiItemSlot.MultiContents` blob (`TArray<AAresItem*>`) into
    /// one `MultiContents[index]` row per item, the NetGUID in `value_i64` as
    /// for `ItemSlot.Contents`; the parent stays `Raw`. The wire element index
    /// labels the row: arrays are delta-replicated per element, so a re-send may
    /// carry only the changed slot, which arrival order would put in slot 0.
    pub(super) fn emit_multi_contents(&mut self, raw: &[u8], bit_count: u32) {
        let mut walk = ArrayDecodeStats::default();
        let guids = vrf_decode::decode_unique_object_ref_array(raw, bit_count, &mut walk);
        let Some(guids) = self.stats.accept_array(&walk, guids) else {
            return;
        };
        for (index, guid) in &guids {
            self.emit_struct_sub_field(
                |out| {
                    out.push_str("MultiContents[");
                    push_u32(out, *index);
                    out.push(']');
                },
                Some(i64::from(*guid)),
                None,
            );
            self.stats.multi_contents_items_emitted += 1;
        }
    }

    /// Decode a struct blob with its dedicated decoder and emit one
    /// `{field}[{index}].{member}` row per member that has a value.
    pub(super) fn decode_struct_blob(
        &mut self,
        name: &str,
        kind: StructBlob,
        raw: &[u8],
        bit_count: u32,
    ) {
        match kind {
            StructBlob::RoundResults => {
                let Some(rows) = self.decode_blob(raw, bit_count, structs::decode_round_results)
                else {
                    return;
                };
                self.count_decoded_blob(rows.len());
                for rr in rows {
                    let index = rr.round_number;
                    let role = rr.winning_team_role.map(|r| r.as_str().to_owned());
                    let outcome = rr.round_result.map(|o| o.as_str().to_owned());
                    self.emit_blob_members(
                        name,
                        index,
                        [
                            ("RoundNumber", Some(i64::from(rr.round_number)), None),
                            ("WinningTeam", None, rr.winning_team),
                            ("WinningTeamRole", None, role),
                            ("RoundResult", None, outcome),
                            ("WinningTeamMode", rr.winning_team_mode.map(i64::from), None),
                        ],
                    );
                    if let Some(teams) = rr.team_results {
                        self.emit_team_results(name, index, teams);
                    }
                }
            }
            StructBlob::TeamEconomy => {
                let Some(rows) =
                    self.decode_blob(raw, bit_count, structs::decode_team_economy_declared)
                else {
                    return;
                };
                self.count_decoded_blob(rows.len());
                for te in rows {
                    self.emit_blob_members(
                        name,
                        te.index,
                        [
                            ("Index", Some(i64::from(te.index)), None),
                            ("ReplicationId", te.replication_id.map(i64::from), None),
                            ("LoadoutValue", te.loadout_value.map(i64::from), None),
                            (
                                "AverageLoadoutValue",
                                te.average_loadout_value.map(i64::from),
                                None,
                            ),
                        ],
                    );
                }
            }
            StructBlob::RoundInfos => {
                let Some(rows) = self.decode_blob(raw, bit_count, structs::decode_round_infos)
                else {
                    return;
                };
                self.count_decoded_blob(rows.len());
                for ri in rows {
                    self.emit_blob_members(
                        name,
                        ri.index,
                        [
                            ("RoundNumber", ri.round_number.map(i64::from), None),
                            (
                                "StartOfRoundMoney",
                                ri.start_of_round_money.map(i64::from),
                                None,
                            ),
                            (
                                "StartOfRoundLoadoutValue",
                                ri.start_of_round_loadout_value.map(i64::from),
                                None,
                            ),
                            (
                                "EndOfRoundMoney",
                                ri.end_of_round_money.map(i64::from),
                                None,
                            ),
                            (
                                "EndOfRoundLoadoutValue",
                                ri.end_of_round_loadout_value.map(i64::from),
                                None,
                            ),
                        ],
                    );
                }
            }
        }
    }

    /// One decoded blob counts once, however many elements it held; an empty
    /// one counts nothing.
    fn count_decoded_blob(&mut self, elements: usize) {
        if elements != 0 {
            self.stats.struct_blobs_decoded += 1;
        }
    }

    /// One `{name}[{index}].{member}` row per member that carries a value.
    fn emit_blob_members<const N: usize>(
        &mut self,
        name: &str,
        index: u32,
        members: [(&'static str, Option<i64>, Option<String>); N],
    ) {
        for (member, value_i64, value_str) in members {
            if value_i64.is_some() || value_str.is_some() {
                self.emit_struct_sub_field(
                    |out| {
                        out.push_str(name);
                        out.push('[');
                        push_u32(out, index);
                        out.push_str("].");
                        out.push_str(member);
                    },
                    value_i64,
                    value_str,
                );
            }
        }
    }

    /// The nested `TeamResults` of one `RoundResults` element. Only observed
    /// members are emitted: absent sparse entries have no synthetic zero, and
    /// the parent's raw_bits stays intact.
    fn emit_team_results(&mut self, name: &str, index: u32, teams: Vec<structs::TeamRoundResult>) {
        for team in teams {
            let ti = team.index;
            let row = |member: &'static str| {
                move |out: &mut String| {
                    out.push_str(name);
                    out.push('[');
                    push_u32(out, index);
                    out.push_str("].TeamResults[");
                    push_u32(out, ti);
                    out.push_str("].");
                    out.push_str(member);
                }
            };
            if let Some(value) = team.team_name {
                self.emit_struct_sub_field(row("TeamName"), None, Some(value));
            }
            if let Some(value) = team.team_number {
                self.emit_struct_sub_field(row("TeamNumber"), Some(i64::from(value)), None);
            }
            if let Some(value) = team.team_role {
                self.emit_struct_sub_field(row("TeamRole"), None, Some(value.as_str().to_owned()));
            }
            if let Some(value) = team.team_outcome {
                self.emit_struct_sub_field(row("TeamOutcome"), Some(i64::from(value)), None);
            }
        }
    }

    /// Count a struct-blob failure rather than drop it: it costs no rows (the
    /// decoders are additive), but it must not go unsaid.
    fn record_blob_failure(&mut self, err: &dyn std::fmt::Display) {
        self.stats.struct_blobs_failed += 1;
        if self.stats.struct_blob_first_error.is_none() {
            self.stats.struct_blob_first_error = Some(err.to_string());
        }
    }

    /// Run one struct-blob decoder over the blob's declared bit length and
    /// the group's declared names. Every failure, the reader's included, is
    /// recorded here, so the wording cannot drift between the decoders.
    fn decode_blob<T>(
        &mut self,
        raw: &[u8],
        bit_count: u32,
        decode: impl FnOnce(&mut BitReader<'_>, &[Option<&str>]) -> structs::Result<Vec<T>>,
    ) -> Option<Vec<T>> {
        let Ok(mut reader) = BitReader::with_bit_len(raw, u64::from(bit_count)) else {
            self.record_blob_failure(&"declared bit length exceeds buffer");
            return None;
        };
        // The decoded elements own their strings, so once `decode` returns
        // nothing borrows `self.cache` and a failure can be recorded.
        let group = self.cache.get_group_by_path(&self.current_group_path);
        let result = decode(&mut reader, &declared_names(group));
        match result {
            Ok(results) => Some(results),
            Err(err) => {
                self.record_blob_failure(&err);
                None
            }
        }
    }

    /// Emit one struct-blob member row, its name built by `name` straight into
    /// the interner's scratch buffer (no allocation). Only i64 and str are
    /// parameters: no member decodes to a float or a bool.
    pub(super) fn emit_struct_sub_field(
        &mut self,
        name: impl FnOnce(&mut String),
        value_i64: Option<i64>,
        value_str: Option<String>,
    ) {
        self.push_field(|names| FieldValues {
            handle: 0,
            field_name: Some(names.intern_fmt(name)),
            bit_count: 0,
            raw_bits: None,
            value: FieldValue::from_columns((value_i64, None, None, value_str)),
            ..FieldValues::default()
        });
    }
}
