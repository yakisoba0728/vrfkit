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

    let args: Result<Vec<_>, _> = std::env::args_os().map(|s| s.into_string()).collect();
    let Ok(args) = args else {
        let _ = writeln!(io::stderr().lock(), "error: argument is not valid UTF-8");
        return ExitCode::from(2);
    };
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
