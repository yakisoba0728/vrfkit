#![forbid(unsafe_code)]

//! Project public results with the same builders and writers as the SDKs.

use super::CommandError;
use crate::{
    Fault, ReadError,
    command::{at, safe},
    gameplay::{self, timeline},
};
use std::io::{self, Write};
use std::path::Path;

#[inline(never)]
pub(super) fn timeline(
    file: &str,
    mask: timeline::EventMask,
    partial: bool,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<(), CommandError> {
    let failed = |error| match error {
        ReadError::Replay(fault) => CommandError::Replay(fault),
        ReadError::Consumer(timeline::Error::Projection { .. }) => {
            CommandError::Redacted("timeline category refused the replay (try --partial)")
        }
        ReadError::Consumer(timeline::Error::Limit) | ReadError::InputLimit { .. } => {
            CommandError::Redacted("timeline limit exceeded")
        }
        _ => CommandError::Redacted("timeline evidence error"),
    };
    let report = if partial {
        let report = timeline::read_timeline_partial_path(file, mask).map_err(failed)?;
        for refusal in report.refusals {
            let _ = writeln!(
                err,
                "timeline omitted unavailable category {}",
                refusal.category.as_str()
            );
        }
        report.timeline
    } else {
        timeline::read_timeline_path(file, mask).map_err(failed)?
    };
    out.write_all(report.to_json().as_bytes())?;
    out.flush()?;
    Ok(())
}

fn match_error(error: gameplay::MatchError, json: bool) -> CommandError {
    if json {
        return CommandError::Redacted("gameplay evidence error");
    }
    // The text command includes the specific evidence diagnostic. The
    // dispatcher's owned text variant expects terminal-safe content.
    CommandError::Usage(format!(
        "gameplay evidence error: {}",
        safe(&error.to_string())
    ))
}

#[inline(never)]
pub(super) fn gameplay(file: &str, json: bool, out: &mut dyn Write) -> Result<(), CommandError> {
    let decoded = gameplay::read_path(file).map_err(|err| match err {
        ReadError::Consumer(e) => match_error(e, json),
        ReadError::Replay(Fault::Io(e)) => {
            let cause = match e.kind() {
                io::ErrorKind::IsADirectory => {
                    io::Error::new(e.kind(), "is a directory, not a replay file")
                }
                kind => io::Error::new(kind, e),
            };
            CommandError::Io(at(Path::new(file), cause))
        }
        ReadError::Replay(e) => e.into(),
        ReadError::InputLimit { .. } => io::Error::other(err).into(),
    })?;
    let game = decoded.value;
    let rewards = game
        .rewards
        .as_ref()
        .ok_or_else(|| match_error(gameplay::MatchError::Incomplete, json))?;
    if json {
        return Ok(game.write_json(&decoded.summary, out)?);
    }
    writeln!(
        out,
        "ReplayData blocks  {:?}",
        decoded.summary.block_verdict()
    )?;
    for (label, count) in [
        ("Players", game.roster.players().count()),
        ("Players with team", game.roster.players_with_team().count()),
        ("Played rounds", game.rounds.played.len()),
        ("Unplayed awards", game.rounds.awarded.len()),
        ("Native deaths", game.ledger.deaths.len()),
        ("KillData matches", game.ledger.matched()),
        ("Reward lives", rewards.lives.len()),
        ("Spike intervals", game.custody.intervals.len()),
    ] {
        writeln!(out, "{label:<19}{count}")?;
    }
    if !game.ledger.kill_data_supported {
        writeln!(out, "KillData has no measured route on this build.")?;
    } else if game.ledger.kill_data_parents == 0 {
        writeln!(out, "No KillData updates were observed.")?;
    }
    for round in &game.rounds.played {
        let (winner, result) = round.win.as_ref().map_or(("-", "-"), |win| {
            (win.winning_team.as_str(), win.result.as_str())
        });
        writeln!(
            out,
            "Played {:>2}  {:>8} ms  {winner:<4}  {result}",
            round.round_ordinal + 1,
            round.open_ms
        )?;
    }
    Ok(())
}

#[cfg(feature = "export")]
fn view_error(error: ReadError<crate::vrfview::ViewError>) -> CommandError {
    use crate::vrfview::ViewError;
    match error {
        ReadError::Consumer(e) => CommandError::Redacted(match e {
            ViewError::Roster => "no players with verified roster identities",
            ViewError::Movement => "no movement with verified player identities",
            _ => "viewer evidence error",
        }),
        ReadError::Replay(fault) => CommandError::Replay(fault).redacted(),
        ReadError::InputLimit { .. } => CommandError::Io(io::Error::other(error)).redacted(),
    }
}

#[cfg(feature = "export")]
#[inline(never)]
pub(super) fn viewer(
    request: super::args::Viewer<'_>,
    out: &mut dyn Write,
    terminal: bool,
) -> Result<(), CommandError> {
    use super::files::ViewFile;
    use crate::vrfview::Options;

    if request.gzip && terminal && request.out.is_none() {
        return Err(CommandError::Usage(
            "refusing --gzip output to a terminal, redirect stdout to a file or pipe".into(),
        ));
    }
    let target = request
        .out
        .map(|path| ViewFile::prepare(request.file, path, request.force))
        .transpose()?;
    let options = Options::default().with_sample_rate(request.rate);
    let bundle = options.read_path(request.file).map_err(view_error)?.value;
    let write = |sink: &mut dyn Write| -> io::Result<()> {
        let mut buffer = io::BufWriter::new(sink);
        if request.gzip {
            bundle.write_gzip(&mut buffer)
        } else {
            bundle.write_json(&mut buffer)?;
            buffer.write_all(b"\n")?;
            buffer.flush()
        }
    };
    match target {
        None => write(out).map_err(CommandError::stdout),
        Some(file) => file.publish(write),
    }
}

#[cfg(all(feature = "export", test))]
#[test]
fn terminal_refusal_precedes_opening_the_input() {
    let request = super::args::Viewer {
        file: "absent",
        out: None,
        rate: crate::vrfview::SampleRate::default(),
        gzip: true,
        force: false,
    };
    let mut out = Vec::new();
    let error = viewer(request, &mut out, true).unwrap_err();
    assert_eq!(
        error.terminal_message(),
        "refusing --gzip output to a terminal, redirect stdout to a file or pipe"
    );
    assert!(out.is_empty());
}
