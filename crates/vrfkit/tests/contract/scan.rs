#![forbid(unsafe_code)]

use super::*;
use serde_json::{Value, json};
use vrf_testkit::{Header, Info};

fn read(root: &TestDir, flags: &[&str]) -> Value {
    let mut args = vec!["scan", "--json", name(root)];
    args.extend_from_slice(flags);
    let run = invoke(&args);
    assert!(run.code(0).err.is_empty());
    serde_json::from_str(&run.out).unwrap()
}

#[test]
fn scan_skips_payloads_and_isolates_bad_extents() {
    let root = TestDir::temp();
    assert_eq!(read(&root, &[]), json!({"schema_version":1, "files":[]}));
    let mut replay = Replay::from_parts(
        &Info {
            compressed: true,
            ..Info::default()
        },
        &Header::default(),
    );
    // These bodies are deliberately undecodable.
    replay
        .push_chunk(1, &[0])
        .push_chunk(2, &[])
        .push_chunk(3, &[])
        .push_chunk(47, &[1]);
    let data = replay.finish();
    fs::write(root.join("c.VRF"), &data).unwrap();
    fs::write(root.join("b.vrf"), &data[..data.len() - 1]).unwrap();
    fs::write(root.join("a.vrf"), [0]).unwrap();
    fs::write(root.join("example.vrf.tmp"), []).unwrap();
    let doc = read(&root, &[]);
    let rows = doc["files"].as_array().unwrap();
    assert_eq!(rows.len(), 3);
    for bad in &rows[..2] {
        assert_eq!(bad["status"], "invalid");
        assert_eq!(bad["compatibility"], "invalid_container");
        assert_eq!(bad["supported"], false);
        assert!(bad["error"].is_string() && bad["chunks"].is_null());
    }
    assert_eq!(rows[0]["file_size"], 1);
    assert_eq!(rows[1]["error"], "truncated");
    assert_eq!(
        rows[2],
        json!({
            "path":"c.VRF", "status":"ok", "error":null, "file_size":data.len(),
            "branch":Header::default().branch, "build":"12.10", "supported":true,
            "compatibility":"supported", "duration_ms":60000, "map":"Ascent",
            "compressed":true, "encrypted":false,
            "chunks":{"header":1,"replay_data":1,"checkpoint":1,"event":1,"unknown":1}
        })
    );
    let table = invoke(&["scan", name(&root)]);
    assert_eq!(table.code(0).out.lines().count(), 4);
    assert!(table.out.contains("invalid_container") && table.out.contains("c.VRF"));
}

#[test]
fn scan_recurses_in_path_order_and_redacts_untrusted_text() {
    let root = TestDir::temp();
    let dir = root.join("canary");
    fs::create_dir(&dir).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(root.path(), dir.join("loop")).unwrap();
    for (file, branch) in [
        (dir.join("b.vrf"), "++Ares-Core+release-99.00"),
        (dir.join("a.vrf"), "++Ares-Core+release-console-13.11"),
        (root.join("z.vrf"), "++Ares-Core+release-pbe-13.11"),
        (root.join("a.vrf"), "canary"),
    ] {
        let header = Header {
            branch,
            levels: vec![("Ascent?canary", 0)],
            ..Header::default()
        };
        fs::write(file, Replay::from_parts(&Info::default(), &header).finish()).unwrap();
    }
    assert_eq!(read(&root, &[])["files"].as_array().unwrap().len(), 2);
    let doc = read(&root, &["--recursive", "--redact"]);
    assert!(!doc.to_string().contains("canary"));
    assert!(!doc.to_string().contains(".vrf"));
    let rows = doc["files"].as_array().unwrap();
    assert_eq!(rows.len(), 4);
    for (i, row) in rows.iter().enumerate() {
        assert_eq!(row["path"], format!("#{}", i + 1));
        assert_eq!(row["status"], "ok");
        assert_eq!(row["compatibility"], "unsupported_build");
        assert_eq!(row["supported"], false);
        assert!(row["map"].is_null());
    }
    assert!(rows[0]["branch"].is_null());
    assert_eq!(rows[1]["build"], "console-13.11");
    assert_eq!(rows[2]["build"], "99.00");
    assert_eq!(rows[3]["build"], "pbe-13.11");
    assert_eq!(doc, read(&root, &["--redact", "--recursive"]));
    assert!(
        !invoke(&["scan", "--redact", name(&root), "--recursive"])
            .code(0)
            .out
            .contains("canary")
    );
}

#[test]
fn scan_arguments_and_default_directory() {
    assert!(
        invoke(&["scan", "--help"])
            .code(0)
            .out
            .contains("scan     [DIR]")
    );
    assert!(
        invoke(&["scan", "--json", "--json"])
            .error()
            .contains("duplicate")
    );
    assert!(
        !invoke(&["scan", "dir", "canary", "--redact"])
            .error()
            .contains("canary")
    );
    let root = TestDir::temp();
    let path = if cfg!(windows) {
        root.join("VALORANT/Saved/Demos")
    } else {
        root.to_path_buf()
    };
    fs::create_dir_all(&path).unwrap();
    fs::write(path.join("example.vrf"), stream()).unwrap();
    let result = std::process::Command::new(env!("CARGO_BIN_EXE_vrfkit"))
        .current_dir(&root)
        .env("LOCALAPPDATA", root.path())
        .args(["scan", "--json"])
        .output()
        .unwrap();
    assert!(result.status.success());
    let doc: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(doc["files"][0]["path"], "example.vrf");
}

#[test]
fn concurrent_scan_keeps_path_order_and_propagates_output_errors() {
    let root = TestDir::temp();
    for i in (0..43).rev() {
        fs::write(root.join(format!("{i:02}.vrf")), vec![0; i]).unwrap();
    }
    let rows = read(&root, &["--redact"]);
    for (i, row) in rows["files"].as_array().unwrap().iter().enumerate() {
        assert_eq!(row["file_size"], i);
        assert_eq!(row["path"], format!("#{}", i + 1));
    }
    let args = argv(&["scan", "--json", name(&root)]);
    let mut empty = &mut [][..];
    assert!(cli::run(&args, &mut empty, &mut Vec::new()).is_err());
}
