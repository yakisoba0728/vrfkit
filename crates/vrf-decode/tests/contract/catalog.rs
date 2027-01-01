#![forbid(unsafe_code)]

use serde_json::Value;
use vrf_data::{BUILDS, BuildId, DeclarationKind, Route, Scope, TABLES, enums, overlay};

fn snapshot() -> Value {
    let data = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../vrfkit_tools/contracts/routes.v1.json"
    ))
    .unwrap();
    assert_eq!(data.last(), Some(&b'\n'));
    assert_eq!(data.iter().filter(|b| **b == b'\n').count(), 1);
    assert!(!data.contains(&b'\r'));
    serde_json::from_slice(&data).unwrap()
}

#[test]
fn portable_catalog_preserves_rows_order_masks_and_live_requirements() {
    let c = snapshot();
    assert_eq!(c["schema_version"], 1);
    assert_eq!(c["builds"], serde_json::to_value(BUILDS).unwrap());
    let tables = c["tables"].as_array().unwrap();
    assert_eq!(tables.len(), 20);
    for (table, expected) in tables.iter().zip(TABLES) {
        assert_eq!(table["path"], expected.path);
        assert_eq!(table["sha256"], expected.sha256);
        assert!(!expected.path.contains("dormant"));
        assert_eq!(
            table["header"],
            serde_json::to_value(expected.header).unwrap()
        );
        let rows = table["rows"].as_array().unwrap();
        assert_eq!(rows.len(), expected.row_count);
        for (actual, row) in rows.iter().zip(expected.rows()) {
            assert!(
                actual
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|s| s.as_str().unwrap())
                    .eq(row)
            );
        }
    }
    let mut decisions = c["routes"].as_array().unwrap().iter();
    let mut enabled = 0usize;
    for b in BuildId::ALL {
        for scope in Scope::ALL {
            for r in Route::all() {
                let row = decisions.next().unwrap();
                let a = r.admission(b, scope);
                assert_eq!(row["branch"], b.branch());
                assert_eq!(
                    row["scope"],
                    if scope == Scope::Main {
                        "main"
                    } else {
                        "checkpoint"
                    }
                );
                assert_eq!(row["name"], r.name());
                assert_eq!(row["enabled"], a.enabled);
                assert_eq!(row["profile"], a.profile);
                enabled += usize::from(a.enabled);
                for (key, spec) in [("required", a.required), ("watch", a.watch)] {
                    let values = row[key].as_array().unwrap();
                    assert_eq!(values.len(), spec.len());
                    for (d, e) in values.iter().zip(spec) {
                        assert_eq!(d["crc"], e.crc);
                        assert_eq!(d["handle"], e.handle);
                        assert_eq!(d["name"], e.name);
                        assert_eq!(d["alternative"], e.alternative);
                        assert_eq!(
                            d["kind"],
                            match e.kind {
                                DeclarationKind::Member => "member",
                                DeclarationKind::Function => "function",
                                DeclarationKind::Parameter => "parameter",
                                DeclarationKind::Property => "property",
                            }
                        );
                    }
                }
            }
        }
    }
    assert_eq!(enabled, 1932);
    assert!(decisions.next().is_none());
    assert_eq!(
        c["enums"].as_array().unwrap().len(),
        enums::SIGNATURES.len()
    );
    for (e, s) in c["enums"].as_array().unwrap().iter().zip(enums::SIGNATURES) {
        assert_eq!(e["crc"], s.compatible_checksum);
        assert_eq!(e["width"], s.width);
        assert_eq!(e["codes"], serde_json::to_value(s.codes).unwrap());
    }
    let o = &c["overlay"];
    for (key, n) in [
        ("entries", overlay::ENTRIES.len()),
        ("handles", overlay::HANDLES.len()),
        ("checksums", overlay::CHECKSUMS.len()),
        ("scoped", overlay::SCOPED.len()),
    ] {
        let rows = o[key].as_array().unwrap();
        assert_eq!(rows.len(), n);
        if key != "handles" {
            for row in rows {
                assert!(
                    c["field_types"]
                        .as_array()
                        .unwrap()
                        .contains(&row["field_type"])
                );
            }
        }
    }
    let branches: Vec<_> = BUILDS.into_iter().chain(BuildId::SHARED_BRANCHES).collect();
    assert_eq!(c["browser_policy"]["builds"], serde_json::json!(branches));
    assert_eq!(c["browser_policy"]["limits"]["inputBytes"], 256 << 20);
    assert_eq!(c["browser_policy"]["limits"]["outputBytes"], 48 << 20);
    assert_eq!(c["browser_policy"]["limits"]["events"], 131_072);
    assert_eq!(c["browser_policy"]["weapons"].as_array().unwrap().len(), 38);
    assert_eq!(c["browser_policy"]["agents"].as_array().unwrap().len(), 30);
    for event in c["valplay"]["events"].as_array().unwrap() {
        let bytes: Vec<u8> = serde_json::from_value(event["payload"].clone()).unwrap();
        let mut input = vrf_base::Cursor::new(bytes.as_slice());
        assert_eq!(event["payload_tag"], input.read_u32().unwrap());
        input
            .skip_bits(event["word_count"].as_u64().unwrap() * 32)
            .unwrap();
        assert_eq!(
            event["payload_name"],
            input.read_terminated_fstring(128).unwrap()
        );
        assert_eq!(event["time_ms"], (input.read_f32().unwrap() * 1000.) as u32);
        assert!(input.at_end());
    }
}
