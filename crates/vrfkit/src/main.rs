#![forbid(unsafe_code)]

#[cfg(not(target_arch = "wasm32"))]
fn main() -> std::process::ExitCode {
    use std::io::{self, Write};
    use std::process::ExitCode;

    // The codec catches panics and returns a typed failure. Only this process
    // entry point may suppress the duplicate, potentially sensitive panic dump.
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic| {
        if !panic
            .location()
            .is_some_and(|p| p.file().contains("oozextract"))
        {
            previous(panic);
        }
    }));

    // Keep ordinary argument lists inline. For longer commands preserve
    // the exact count through fallible UTF-8 conversion.
    let input = std::env::args_os();
    let mut args = smallvec::SmallVec::<[String; 8]>::with_capacity(input.len());
    for raw in input {
        let Ok(arg) = raw.into_string() else {
            let _ = writeln!(io::stderr().lock(), "error: argument is not valid UTF-8");
            return ExitCode::from(2);
        };
        args.push(arg);
    }
    match vrfkit::cli::run_cli(&args) {
        Ok(code) => ExitCode::from(code),
        Err(error) => {
            let _ = writeln!(io::stderr().lock(), "error: {}", error.terminal_message());
            ExitCode::FAILURE
        }
    }
}

#[cfg(target_arch = "wasm32")]
fn main() {}
