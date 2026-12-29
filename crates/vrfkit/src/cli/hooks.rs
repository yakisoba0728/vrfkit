#![forbid(unsafe_code)]

//! Wave 3C integration points. Keep parsing and privacy policy in the
//! dispatcher. Replace the preflight calls with the game and view builders.

use super::{CommandError, open};
use std::io::Write;
use std::path::Path;

fn preflight(file: &str) -> Result<(), CommandError> {
    let input = open(Path::new(file))?;
    vrf_net::Transform::require(&input.metadata().header.replay_version.branch)
        .map_err(crate::Fault::from)?;
    Ok(())
}

pub(super) fn gameplay(file: &str, _json: bool, _out: &mut dyn Write) -> Result<(), CommandError> {
    preflight(file)?;
    Err(CommandError::Redacted(
        "gameplay support is not yet available",
    ))
}

#[cfg(feature = "export")]
pub(super) fn viewer(
    request: super::args::Viewer<'_>,
    _out: &mut dyn Write,
    terminal: bool,
) -> Result<(), CommandError> {
    if terminal && request.gzip && request.out.is_none() {
        return Err(CommandError::Usage(
            "refusing --gzip output to a terminal, redirect stdout to a file or pipe".into(),
        ));
    }
    let _options = (request.hz, request.force);
    preflight(request.file).map_err(CommandError::redacted)?;
    Err(CommandError::Redacted(
        "vrfview support is not yet available",
    ))
}
