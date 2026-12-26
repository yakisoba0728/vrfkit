//! Exercise OS argument and standard-error behavior in a child process.

use std::process::Command;

fn cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_extract-component-classes"))
}

#[cfg(unix)]
#[test]
fn a_non_utf8_name_is_a_usage_error() {
    use std::os::unix::ffi::OsStrExt;

    let output = cli()
        .arg("--name")
        .arg(std::ffi::OsStr::from_bytes(b"x\xff"))
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("UTF-8"));
}

#[cfg(target_os = "linux")]
#[test]
fn a_full_stderr_does_not_change_the_usage_status() {
    let full = std::fs::File::options()
        .write(true)
        .open("/dev/full")
        .unwrap();
    assert_eq!(cli().stderr(full).status().unwrap().code(), Some(2));
}

#[test]
fn option_errors_stay_on_one_line() {
    let output = cli().arg("--bad\nOK: forged\x1b").output().unwrap();
    assert_eq!(output.status.code(), Some(2));
    let text = String::from_utf8(output.stderr).unwrap();
    assert!(
        !text.contains("\nOK:") && !text.contains('\x1b'),
        "{text:?}"
    );
    assert!(text.contains("--bad") && text.contains("usage:"));
}
