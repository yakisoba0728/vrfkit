#![forbid(unsafe_code)]

use super::*;
use crate::{ndjson, writer::MAX_BUFFERED_ROWS};
use arrow_schema::DataType;
use parquet::{arrow::arrow_reader::ParquetRecordBatchReaderBuilder, basic::Compression};
use serde::{Serialize, Serializer, ser::SerializeSeq};
use serde_json::{Value, json};
use std::{cell::Cell, fs, io};
use vrf_testkit::TestDir;

#[derive(Serialize)]
struct Bundle<T> {
    format: &'static str,
    version: u8,
    map: Value,
    players: Vec<Value>,
    rounds: Vec<Value>,
    tracks: Vec<Track<T>>,
    states: Vec<Value>,
    events: Vec<Value>,
    provenance: (),
}

#[derive(Serialize)]
struct Track<T> {
    p: u32,
    samples: T,
    cuts: Vec<u32>,
}

fn bundle<T>(samples: T) -> Bundle<T> {
    Bundle {
        format: "vrfview",
        version: 1,
        map: json!({"name":"Unknown map","url":"suppressed"}),
        players: vec![
            json!({"id":1,"team":"Blue","agent":"a,\"b\"\r\nc","label":"suppressed"}),
            json!({"id":2,"team":null,"agent":""}),
        ],
        rounds: vec![
            json!({"number":1,"start":10,"live":12,"post":17,"end":20,"winner":"Blue","sourceNumber":0}),
            json!({"number":2,"start":20,"end":30}),
        ],
        tracks: vec![Track {
            p: 1,
            samples,
            cuts: vec![],
        }],
        states: vec![
            json!({"t":10,"p":1,"credits":0}),
            json!({"t":12,"p":1,"hp":98}),
        ],
        events: vec![
            json!({"kind":"shot","t":12,"p":1,"projectileCount":2,"vector":[1,0,0],"ammo":9}),
            json!({"kind":"damage","t":12,"p":1,"target":2,"amount":150.5,"lethal":true,"wallbang":false}),
            json!({"kind":"kill","t":12,"target":2,"hitRegion":"head"}),
            json!({"kind":"plant","t":14,"p":1,"at":[1,2,3],"site":"A"}),
            json!({"kind":"defuse","t":17,"p":2}),
            json!({"kind":"explode","t":27}),
            json!({"kind":"carry","t":29}),
        ],
        provenance: (),
    }
}

#[derive(Serialize)]
#[serde(untagged)]
enum Scalar {
    Time(u32),
    Coordinate(f64),
}

fn fixture() -> Bundle<Vec<Scalar>> {
    use Scalar::{Coordinate, Time};
    bundle(
        [9, 10, 19, 20, 30]
            .into_iter()
            .flat_map(|t| {
                [
                    Time(t),
                    Coordinate(1.25),
                    Coordinate(-2.5),
                    Coordinate(0.),
                    Coordinate(45.),
                    Coordinate(-10.),
                ]
            })
            .collect(),
    )
}

fn run(sink: &mut impl Sink) {
    project(&fixture(), 8, Some(&[221, 222]), sink).unwrap();
}

fn lines(redact: bool) -> String {
    let mut out = vec![];
    let mut writer = ndjson::Writer::new(&mut out, redact);
    run(&mut writer);
    let count = writer.finish().unwrap();
    assert_eq!(count as usize, out.iter().filter(|&&b| b == b'\n').count());
    String::from_utf8(out).unwrap()
}

#[test]
fn ndjson_is_deterministic_redacted_and_preserves_ties_and_half_open_joins() {
    let text = lines(true);
    assert!(text.ends_with('\n'));
    assert_eq!(text, lines(true));
    assert!(!text.contains("suppressed"));
    assert!(!text.contains("221"));
    assert!(lines(false).contains("\"player_state_net_guid\":221"));
    let rows: Vec<Value> = text
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
    assert_eq!(rows[0]["format"], "ndjson-v10");
    assert_eq!(rows[0]["version"], 10);
    assert_eq!(rows[1]["agent"], "a,\"b\"\r\nc");
    assert_eq!(rows[4]["phase"], "live");
    assert_eq!(rows[5]["phase"], "post");
    assert_eq!(rows[6]["winner"], "Blue");
    let tags: Vec<_> = rows.iter().map(|r| r["type"].as_str().unwrap()).collect();
    assert_eq!(
        tags,
        [
            "match_header",
            "player_roster",
            "player_roster",
            "round_started",
            "round_phase_changed",
            "round_phase_changed",
            "round_ended",
            "round_started",
            "round_ended",
            "movement_tick",
            "movement_tick",
            "movement_tick",
            "movement_tick",
            "movement_tick",
            "economy_snapshot",
            "shot",
            "damage",
            "kill",
            "spike_planted",
            "spike_defused",
            "spike_exploded",
        ]
    );
    let rounds: Vec<_> = rows[9..14]
        .iter()
        .map(|r| r["round_number"].as_u64())
        .collect();
    assert_eq!(rounds, [None, Some(1), Some(1), Some(2), None]);
    assert_eq!(rows[14]["credits"], 0);
    assert_eq!(rows[15]["vector_x"], 1.0);
    assert_eq!(rows[16]["amount"], 150.5);
    assert_eq!(rows[16]["wallbang"], false);
    assert!(rows[17]["killer_id"].is_null());
    assert_eq!(rows[18]["z"], 3.0);
}

fn parquet<T: Table>(dir: &Path, rows: &[T::Row]) {
    let file = File::open(dir.join(T::FILE_NAME)).unwrap();
    let reader = ParquetRecordBatchReaderBuilder::try_new(file).unwrap();
    assert_eq!(reader.schema(), &T::schema());
    for column in reader.metadata().row_group(0).columns() {
        assert!(matches!(column.compression(), Compression::ZSTD(_)));
    }
    let mut batches = reader.build().unwrap();
    assert_eq!(
        batches.next().unwrap().unwrap(),
        T::build_batch(rows).unwrap()
    );
    assert!(batches.next().is_none());
    let csv = fs::read_to_string(dir.join(T::FILE_NAME).with_extension("csv")).unwrap();
    let names: Vec<_> = T::schema()
        .fields()
        .iter()
        .map(|f| f.name().clone())
        .collect();
    assert_eq!(csv.lines().next(), Some(names.join(",").as_str()));
}

#[test]
fn all_eight_tables_roundtrip_and_match_csv_headers() {
    let root = TestDir::temp();
    for format in [Format::Parquet, Format::Csv] {
        let mut files = Tables::create(&root, format, true).unwrap();
        run(&mut files);
        files.finish().unwrap();
        assert!(Tables::create(&root, format, true).is_err());
    }
    let mut rows = vec![];
    run(&mut |mut row: Row| {
        row.redact();
        rows.push(row);
        Ok(())
    });
    macro_rules! check {
        ($table:ty, $variant:ident, $n:expr) => {{
            let batch: Vec<_> = rows
                .iter()
                .filter_map(|r| match r {
                    Row::$variant(v) => Some(v.clone()),
                    _ => None,
                })
                .collect();
            assert_eq!(batch.len(), $n);
            parquet::<$table>(&root, &batch);
        }};
    }
    check!(Players, Player, 2);
    check!(Rounds, Round, 2);
    check!(Kills, Kill, 1);
    check!(DamageTable, Damage, 1);
    check!(Shots, Shot, 1);
    check!(EconomyTable, Economy, 1);
    check!(SpikeEvents, Spike, 3);
    check!(Ticks, Tick, 5);
    let schema = Ticks::schema();
    assert_eq!(schema.field(0).data_type(), &DataType::UInt32);
    assert!(!schema.field(0).is_nullable());
    assert!(schema.field(1).is_nullable());
    assert_eq!(schema.field(3).data_type(), &DataType::Float64);
    assert_eq!(Rounds::schema().field(3).data_type(), &DataType::UInt64);
    assert_eq!(
        fs::read_to_string(root.join("players.csv")).unwrap(),
        "player_id,team,agent,player_state_net_guid\n1,\"Blue\",\"a,\"\"b\"\"\r\nc\",\n2,,\"\",\n"
    );
    // Opt-in handoff to an external reader, following the raw interop tests.
    if let Some(dir) = std::env::var_os("VRFKIT_INTEROP_DIR") {
        let out = Path::new(&dir).join("analytics");
        fs::create_dir_all(&out).unwrap();
        for entry in fs::read_dir(&root).unwrap() {
            let file = entry.unwrap();
            fs::copy(file.path(), out.join(file.file_name())).unwrap();
        }
    }
}

struct Samples<'a>(&'a Cell<u32>);
impl Serialize for Samples<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(None)?;
        for t in 0..100_000 {
            self.0.set(t + 1);
            seq.serialize_element(&t)?;
            for _ in 0..5 {
                seq.serialize_element(&1.0)?;
            }
        }
        seq.end()
    }
}

#[test]
fn ticks_stream_with_bounded_batches_and_stop_at_first_refusal() {
    let count = Cell::new(0);
    let mut writer = TableWriter::<Ticks, _>::new(io::sink()).unwrap();
    let error = project(&bundle(Samples(&count)), 128, None, &mut |row| {
        if let Row::Tick(t) = row {
            if t.time_ms == 70_000 {
                return Err(io::Error::from(io::ErrorKind::BrokenPipe).into());
            }
            writer.push(t)?;
            assert!(writer.buffered_rows() < MAX_BUFFERED_ROWS);
        }
        Ok(())
    })
    .unwrap_err();
    assert!(matches!(error, ExportError::Io(e) if e.kind() == io::ErrorKind::BrokenPipe));
    assert_eq!(count.get(), 70_001);
    let stats = writer.finish().unwrap();
    assert_eq!((stats.rows, stats.row_groups), (70_000, 2));
}

#[test]
fn reject_malformed_inputs_and_poison_partial_streams() {
    let header = || Row::Header {
        map: String::new(),
        sample_hz: 0,
    };
    let mut out = ndjson::Writer::new(io::sink(), true);
    out.push(header()).unwrap();
    assert!(out.push(header()).is_err());
    assert!(out.finish().is_err());
    let mut short = [0; 3];
    let mut out = ndjson::Writer::new(short.as_mut_slice(), true);
    assert!(matches!(out.push(header()), Err(ExportError::Io(_))));
    assert!(out.finish().is_err());
    let mut sink = |_: Row| Ok(());
    assert!(project(&fixture(), 8, Some(&[1]), &mut sink).is_err());
    let mut f = fixture();
    f.tracks[0].samples.pop();
    assert!(project(&f, 8, None, &mut sink).is_err());
    let mut f = fixture();
    f.rounds[1]["start"] = json!(19);
    assert!(project(&f, 8, None, &mut sink).is_err());
    let mut f = fixture();
    f.events[1]["amount"] = Value::Null;
    assert!(project(&f, 8, None, &mut sink).is_err());
}
