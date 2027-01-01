#![forbid(unsafe_code)]

//! Native opt-in analytics. Decode once and reuse the projection for
//! Parquet, CSV and ndjson-v10. Movement follows [SampleRate] semantics,
//! including discontinuities and the last observation. This is a completed
//! match projection. The output writers stream from the compact vrfview
//! bundle without allocating a second copy of its tracks.
//!
//! ```
//! #![forbid(unsafe_code)]
//! use vrfkit::analytics_export::{read, Format, SampleRate};
//! # let bytes = vrf_testkit::movement::viewer_replay(vrf_testkit::Build::V1210);
//! # let staging = vrf_testkit::TestDir::temp();
//! let projection = read(&bytes, SampleRate::try_from(8)?)?;
//! projection.write_tables(&staging, Format::Parquet, true)?;
//! projection.write_tables(&staging, Format::Csv, true)?;
//! let mut lines = Vec::new();
//! projection.write_ndjson(&mut lines, true)?;
//! assert!(lines.ends_with(b"\n"));
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

use crate::{
    ReadError, RecordSink, ReplayEvent, ReplayReader, ReplaySummary, ReplayVisitor, gameplay,
    vrfview,
};
use std::io::Write;
use std::path::Path;
pub use vrf_export::analytics::Format;
use vrf_export::{
    ExportError,
    analytics::{self, Sink, Tables},
    ndjson,
};
pub use vrf_view::SampleRate;

/// The view's local numbers follow the verified gameplay roster order.
/// Capture just the corresponding replay-local keys for private joins.
pub struct Projection {
    bundle: vrfview::Bundle,
    rate: SampleRate,
    states: Vec<u32>,
}

impl Projection {
    /// Emit rows to a custom consumer. Redaction omits player state GUIDs.
    pub fn stream(&self, sink: &mut impl Sink, redact: bool) -> Result<(), ExportError> {
        analytics::project(
            &self.bundle,
            self.rate.hz(),
            (!redact).then_some(self.states.as_slice()),
            sink,
        )
    }

    /// Create all eight files in an existing staging directory. Discard
    /// staging on failure. Existing files are never overwritten.
    pub fn write_tables(
        &self,
        directory: impl AsRef<Path>,
        format: Format,
        redact: bool,
    ) -> Result<(), ExportError> {
        let mut tables = Tables::create(directory, format, redact)?;
        self.stream(&mut tables, redact)?;
        tables.finish()
    }

    /// Flush the stream and return the line count. Use a buffered sink for files.
    pub fn write_ndjson(&self, out: impl Write, redact: bool) -> Result<u64, ExportError> {
        let mut writer = ndjson::Writer::new(out, redact);
        self.stream(&mut writer, redact)?;
        writer.finish()
    }
}

struct Builder {
    view: vrfview::Builder,
    roster: gameplay::RosterBuilder,
    rate: SampleRate,
}

impl Builder {
    fn new(rate: SampleRate) -> Self {
        Self {
            view: vrfview::Builder::new(vrfview::Options::default().with_sample_rate(rate)),
            roster: gameplay::RosterBuilder::default(),
            rate,
        }
    }
}

impl ReplayVisitor for Builder {
    type Error = vrfview::ViewError;

    fn visit(&mut self, event: ReplayEvent<'_>) -> Result<(), Self::Error> {
        self.roster
            .observe(&event)
            .map_err(gameplay::MatchError::from)?;
        self.view.visit(event)
    }
}

impl RecordSink for Builder {
    type Output = Projection;

    fn finish(self, summary: &ReplaySummary) -> Result<Self::Output, Self::Error> {
        let roster = self.roster.finish().map_err(gameplay::MatchError::from)?;
        let states = roster.players().map(|p| p.player_state_net_guid).collect();
        Ok(Projection {
            bundle: self.view.finish(summary)?,
            rate: self.rate,
            states,
        })
    }
}

/// Decode a replay using the same evidence and movement requirements as vrfview.
pub fn read(bytes: &[u8], rate: SampleRate) -> Result<Projection, ReadError<vrfview::ViewError>> {
    let builder = Builder::new(rate);
    Ok(ReplayReader::new(builder.view.requirements())
        .project(bytes, builder)?
        .value)
}

/// Decode a stable native replay file in a single traversal.
pub fn read_path(
    path: impl AsRef<Path>,
    rate: SampleRate,
) -> Result<Projection, ReadError<vrfview::ViewError>> {
    let builder = Builder::new(rate);
    Ok(ReplayReader::new(builder.view.requirements())
        .project_path(path, builder)?
        .value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;
    use vrf_testkit::{Build, TestDir, movement::viewer_replay};

    #[test]
    fn native_and_memory_projections_match_at_supported_rates() {
        let bytes = viewer_replay(Build::V1210);
        let dir = TestDir::temp();
        let input = dir.join("synthetic");
        std::fs::write(&input, &bytes).unwrap();
        for hz in [0, 2, 8, 16, 128, 1000] {
            let rate = SampleRate::try_from(hz).unwrap();
            let projection = read(&bytes, rate).unwrap();
            let mut data = vec![];
            let n = projection.write_ndjson(&mut data, true).unwrap();
            let mut disk = vec![];
            read_path(&input, rate)
                .unwrap()
                .write_ndjson(&mut disk, true)
                .unwrap();
            assert_eq!(data, disk);
            let lines: Vec<Value> = std::str::from_utf8(&data)
                .unwrap()
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect();
            assert_eq!(lines.len() as u64, n);
            assert_eq!(lines[0]["sample_hz"], hz);
            assert_eq!(lines[1]["type"], "player_roster");
            assert!(lines[1]["player_state_net_guid"].is_null());
            let ticks: Vec<_> = lines
                .iter()
                .filter(|row| row["type"] == "movement_tick")
                .collect();
            // Both corrections belong to the same frame. The last one wins.
            assert_eq!(ticks.len(), 1);
            assert_eq!(ticks[0]["time_ms"], 1250);
            assert_eq!(ticks[0]["x"], 2.0);
            assert_eq!(ticks[0]["yaw"], 180.0);
            assert_eq!(ticks[0]["round_number"], 1);
            assert_eq!(ticks[0]["player_id"], lines[1]["player_id"]);
            let mut private = vec![];
            projection.write_ndjson(&mut private, false).unwrap();
            let player: Value =
                serde_json::from_slice(private.split(|&b| b == b'\n').nth(1).unwrap()).unwrap();
            assert!(player["player_state_net_guid"].is_number());
        }
        assert!(SampleRate::try_from(1001).is_err());
        assert!(read(&[], SampleRate::ALL).is_err());
    }

    #[test]
    fn sampled_files_retain_endpoints_and_empty_layers() {
        use vrf_testkit::{
            Replay,
            actor::Actor,
            frame::Frame,
            movement::{self, Move, Update},
        };
        let build = Build::V1210;
        let mut input = viewer_replay(build);
        let controller = Actor::new(build, 2, 4);
        let mut frames = vec![];
        for ms in (1600..=2600).step_by(10) {
            let pose = Move::new(ms, [3., -2., 3.], 32768);
            let rpc = movement::rpc(1, &[(0, Update::new(54, [pose]))], None);
            let update = controller.calls(movement::SLOTS, &[(0, rpc)]);
            Frame::new(ms as f32 / 1000.)
                .bunch(controller.update(update))
                .write_to(&mut frames);
        }
        let mut extra = Replay::new(build);
        extra.data(1600, 2600, &frames);
        input.extend_from_slice(&extra.finish()[Replay::new(build).finish().len()..]);
        let counts = [2, 8, 16, 128].map(|hz| {
            let projection = read(&input, SampleRate::try_from(hz).unwrap()).unwrap();
            let root = TestDir::temp();
            projection.write_tables(&root, Format::Csv, true).unwrap();
            projection
                .write_tables(&root, Format::Parquet, true)
                .unwrap();
            let ticks = std::fs::read_to_string(root.join("ticks.csv")).unwrap();
            let times: Vec<u32> = ticks
                .lines()
                .skip(1)
                .map(|s| s.split_once(',').unwrap().0.parse().unwrap())
                .collect();
            assert_eq!(times.first(), Some(&1250));
            assert_eq!(times.last(), Some(&2600));
            assert!(times.windows(2).all(|p| p[0] < p[1]));
            let empty = std::fs::read_to_string(root.join("kills.csv")).unwrap();
            assert_eq!(empty.lines().count(), 1);
            assert!(
                std::fs::read(root.join("kills.parquet"))
                    .unwrap()
                    .ends_with(b"PAR1")
            );
            times.len()
        });
        assert!(counts.windows(2).all(|p| p[0] < p[1]));
        assert_eq!(counts[3], 102);
    }
}
