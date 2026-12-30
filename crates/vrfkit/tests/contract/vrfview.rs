#![forbid(unsafe_code)]

use vrf_testkit::{Build, movement::viewer_replay};
use vrfkit::{
    Decoded, ReadError,
    vrfview::{self as api, Bundle, Options, SampleRate, ViewError},
};

#[test]
fn viewer_feature_can_be_used_independently_of_the_cli() {
    let bytes = viewer_replay(Build::V1210);
    let options = Options::default().with_sample_rate(SampleRate::try_from(4).unwrap());
    let decoded: Result<Decoded<Bundle>, ReadError<ViewError>> = api::read(&bytes, options);
    let bundle = decoded.unwrap().value;
    assert_eq!(bundle.counts()["movement"], 1);
    let mut sink = Vec::new();
    bundle.write_json(&mut sink).unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&sink).unwrap()["provenance"]["sampleHz"],
        4
    );
    assert!(!sink.ends_with(b"\n"));
}

#[cfg(feature = "vrfview-browser")]
#[test]
fn bounded_adapter_uses_the_same_json_writer_as_native() {
    use api::browser::{self, Phase};
    let bytes = viewer_replay(Build::V1210);
    let mut last = None;
    let bundle = browser::convert(&mut std::io::Cursor::new(&bytes), |phase, _, _| {
        last = Some(phase);
        Ok(())
    })
    .unwrap();
    assert_eq!(last, Some(Phase::Build));
    let mut result = Vec::new();
    bundle.write_json(&mut result).unwrap();
    let expected = api::read(&bytes, Options::default()).unwrap().value;
    assert_eq!(serde_json::to_vec(&expected).unwrap(), result);
}

#[cfg(feature = "export")]
mod cli_contract {
    use super::*;
    use crate::{Replay, TestDir, argv, cli, fs, invoke, name};
    use std::{path::PathBuf, process::ExitCode};

    fn input(dir: &TestDir) -> PathBuf {
        let replay = dir.join("private-input");
        fs::write(&replay, viewer_replay(Build::V1210)).unwrap();
        replay
    }

    #[test]
    fn default_stdout_and_explicit_sampling_match_the_sdk_with_one_lf() {
        let dir = TestDir::temp();
        let replay = input(&dir);
        let defaults = invoke(&["vrfview", "--", name(&replay)]);
        assert!(defaults.code(0).err.is_empty());
        for rate in [0, 1, 4, 12, 1000] {
            let options = Options::default().with_sample_rate(SampleRate::try_from(rate).unwrap());
            let document = api::read_path(&replay, options).unwrap().value;
            let mut expected = vec![];
            document.write_json(&mut expected).unwrap();
            expected.push(b'\n');
            let run = invoke(&["vrfview", &format!("--sample-hz={rate}"), name(&replay)]);
            assert_eq!(run.code(0).out.as_bytes(), expected);
            assert!(run.err.is_empty());
            if rate == 12 {
                assert_eq!(defaults.out, run.out);
            }
        }
    }

    #[test]
    fn file_creation_requires_force_to_replace_and_gzip_is_byte_exact() {
        let dir = TestDir::temp();
        let file = input(&dir);
        let output = dir.join("view");
        let args = ["vrfview", "--out", name(&output), "--", name(&file)];
        let run = invoke(&args);
        assert!(run.code(0).out.is_empty() && run.err.is_empty());
        assert_eq!(
            fs::read_to_string(&output).unwrap(),
            invoke(&["vrfview", name(&file)]).out
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&output).unwrap().permissions().mode() & 0o077,
                0
            );
        }
        assert_eq!(
            invoke(&args).error(),
            "--out already exists, use --force to replace a regular file"
        );

        let mut encoded = Vec::new();
        Options::default()
            .read_path(&file)
            .unwrap()
            .value
            .write_gzip(&mut encoded)
            .unwrap();
        let run = invoke(&[
            "vrfview",
            "--gzip",
            "--force",
            "--out",
            name(&output),
            name(&file),
        ]);
        assert!(run.code(0).out.is_empty() && run.err.is_empty());
        assert_eq!(fs::read(&output).unwrap(), encoded);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);

        // Captured stdout may itself be a terminal during a local test run.
        let piped = std::process::Command::new(env!("CARGO_BIN_EXE_vrfkit"))
            .args(["vrfview", "--gzip", "--", name(&file)])
            .output()
            .unwrap();
        assert!(piped.status.success() && piped.stderr.is_empty());
        assert_eq!(piped.stdout, encoded);
    }

    #[test]
    fn protected_input_and_existing_destinations_survive_failed_jobs() {
        let dir = TestDir::temp();
        let source = input(&dir);
        let force = |file: &std::path::Path| {
            invoke(&["vrfview", "--force", "--out", name(file), name(&source)]).error()
        };
        let alias = dir.join("hard-link");
        fs::hard_link(&source, &alias).unwrap();
        for target in [
            &source,
            &alias,
            &dir.join("sample.VRF"),
            &dir.join("report.rePlay. "),
        ] {
            assert_eq!(force(target), "--out must not overwrite a replay");
        }
        assert_eq!(
            force(&dir),
            "--out must name a regular file, symbolic links are refused"
        );
        assert_eq!(
            force(&dir.join("missing").join("view")),
            "cannot access --out destination"
        );
        #[cfg(unix)]
        {
            let link = dir.join("link");
            std::os::unix::fs::symlink(&source, &link).unwrap();
            assert_eq!(
                force(&link),
                "--out must name a regular file, symbolic links are refused"
            );
        }
        assert_eq!(fs::read(&source).unwrap(), viewer_replay(Build::V1210));
        let output = dir.join("existing");
        fs::write(&output, b"retained").unwrap();
        fs::write(&source, b"invalid").unwrap();
        assert_eq!(force(&output), "invalid replay container");
        assert_eq!(fs::read(&output).unwrap(), b"retained");
        fs::write(&source, Replay::default().finish()).unwrap();
        assert_eq!(force(&output), "no players with verified roster identities");
        assert_eq!(fs::read(&output).unwrap(), b"retained");
    }

    #[test]
    fn stdout_reports_a_broken_pipe_without_writer_or_path_details() {
        use std::io::{self, Write};
        struct Closed;
        impl Write for Closed {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                Err(io::Error::new(io::ErrorKind::BrokenPipe, "private-output"))
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let dir = TestDir::temp();
        let replay = input(&dir);
        let args = argv(&["vrfview", "--", name(&replay)]);
        let error = cli::run(&args, &mut Closed, &mut Vec::new()).unwrap_err();
        assert_eq!(error.terminal_message(), "I/O error: Broken pipe");
        assert!(!format!("{error:?}").contains("private-output"));
        #[cfg(unix)]
        {
            let (mut writer, reader) = std::os::unix::net::UnixStream::pair().unwrap();
            drop(reader);
            let error = cli::run(&args, &mut writer, &mut Vec::new()).unwrap_err();
            let vrfkit::CommandError::Io(error) = error else {
                panic!()
            };
            assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
            assert!(error.raw_os_error().is_some());
            assert!(!error.to_string().contains("private-input"));
        }
    }

    #[test]
    fn completed_document_flush_errors_are_returned() {
        struct RefuseFlush;
        impl std::io::Write for RefuseFlush {
            fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
                Ok(data.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Err(std::io::Error::new(
                    std::io::ErrorKind::WriteZero,
                    "private-output",
                ))
            }
        }
        let dir = TestDir::temp();
        let replay = input(&dir);
        for args in [
            argv(&["vrfview", name(&replay)]),
            argv(&["vrfview", "--gzip", name(&replay)]),
        ] {
            let mut errors = vec![];
            let status: Result<ExitCode, _> = cli::run(&args, &mut RefuseFlush, &mut errors);
            let error = status.unwrap_err();
            assert!(!format!("{error:?}").contains("private-output"));
            assert!(
                matches!(error, vrfkit::CommandError::Io(e) if e.kind() == std::io::ErrorKind::WriteZero)
            );
            assert!(errors.is_empty());
        }
    }
}
