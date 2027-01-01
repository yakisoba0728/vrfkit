#![forbid(unsafe_code)]

//! Both feature configurations share the core help and its spacing.

pub(super) fn usage() -> String {
    let mut help = String::from(
        "vrfkit -- VALORANT replay (.vrf) toolkit

USAGE:
    vrfkit scan     [DIR] [--recursive] [--json] [--redact]
    vrfkit inspect  <file.vrf> [--redact-identifiers] [--json]
    vrfkit validate <file.vrf> [--json | --diagnostics] [--redact-identifiers]
    vrfkit gameplay <file.vrf> [--json]
    vrfkit timeline <file.vrf> --json --categories <csv> [--partial]
    vrfkit diag     <file.vrf> [--json <path>] [--include-payloads | --redact-identifiers]
",
    );
    #[cfg(feature = "export")]
    help.push_str(
        "    vrfkit vrfview  <file.vrf> [--sample-hz <rate>] [--gzip] [--out <file> [--force]]
    vrfkit export   <file.vrf> --out <dir> [--checkpoints] [--low-resource]
                    [--progress] [--cancel-file <path>]
",
    );
    help.push_str(
        "    vrfkit --help | -h       Print this text (also `vrfkit <subcommand> --help`)
    vrfkit --version | -V    Print the vrfkit version (also after a subcommand)

SUBCOMMANDS:
    scan      List replay headers without decompressing replay data.
              DIR defaults to %LOCALAPPDATA%\\VALORANT\\Saved\\Demos on Windows
              and the current directory elsewhere.
              CE marks compressed and encrypted files. H/D/C/E/U counts
              header, ReplayData, checkpoint, event and unknown chunks.
              --recursive  Include subdirectories
              --json       Print a schema version 1 file list
              --redact     Replace paths with indices and omit private labels
    inspect   Print replay info, header, branch, and chunk summary
              --redact-identifiers  Hide friendly name, session GUID and timestamp
              --json  Print every header and info field as one JSON document
                      instead of the text summary
    validate  Run the RepLayout grammar oracle on every ReplayData content
              block. Exits 0 on a pass, 1 on any counted failure, and 2
              when the file carried no content blocks to check.
              --redact-identifiers  Hide paths, branch and detailed event text
              --json  Print a compact verdict and counts without private data
              --diagnostics  Print full context for every malformed/skipped event.
                             Conflicts with --json and --redact-identifiers.
    gameplay  Summarize the roster, rounds, spike, deaths and reward updates
              --json  Print a main-stream report with replay-local references.
                      Account identifiers and player names are omitted.
    timeline  Collect chronological main-stream observations in one read.
              --json  Print one public JSON report. Required.
              --partial  Keep completed categories and name refusals on stderr.
              --categories  Supply unique names separated by commas, or use
                  all for the original 23 categories (JSON v1) or everything
                  for all 34. Selecting any additional category uses JSON v2.
                  Available names are
",
    );
    for group in crate::gameplay::timeline::Category::ALL.chunks(4) {
        help.push_str("                  ");
        for (index, category) in group.iter().enumerate() {
            if index != 0 {
                help.push_str(", ");
            }
            help.push_str(category.as_str());
        }
        help.push('\n');
    }
    help.push_str(
        "    diag      Walk ReplayData and every Checkpoint chunk and aggregate every
              stream failure (kind, cause, group, function count, handle)
              into one bounded JSON document. Writes no table.
              --json  Write the aggregate to a file instead of stdout
              --redact-identifiers  Hide paths and branch and omit raw samples
              --include-payloads  Include bounded raw payload samples
",
    );
    #[cfg(feature = "export")]
    help.push_str(
        "    vrfview   Write a redacted vrfview v1 JSON bundle to stdout
              --sample-hz  Integer 1 to 1000 for movement sampling (default 12)
                           or 0 for all distinct timestamps
              --gzip       Write reproducible gzip (terminal output is refused)
              --out        Stage and publish a new file instead of using stdout.
                           Only --gzip selects compression, regardless of suffix.
              --force      Replace an existing regular file with --out.
                           Replay files and symbolic links are refused.
    export    Write six Parquet tables (fields, movement, actors,
              net_guids, events, partials) + manifest.json into --out,
              which must be new, empty or hold only export output:
              anything else in it is refused, never deleted
              --low-resource  Decode and write serially on one thread
              --progress     Print file progress and export stages to stderr
              --cancel-file  Stop before publication if this path appears
              --checkpoints  Also parse Checkpoint chunks into
                             checkpoint_fields, checkpoint_actors,
                             checkpoint_net_guids, checkpoint_blocks,
                             checkpoint_guid_entries, checkpoint_export_groups and
                             checkpoint_export_fields
                             Parquet tables. Off by default: the
                             snapshots are ~10% of the file and a separate
                             read. fields, movement, actors, net_guids and
                             events are unaffected either way; checkpoint
                             partial rejections, if any, are added to
                             partials.
",
    );
    help
}
