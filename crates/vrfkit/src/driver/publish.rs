//! Same-volume staging and publication of one complete export directory.
//!
//! A run writes into `.{out}.vrfkit-staging-{pid}-{nonce}` beside the
//! destination and publishes by renaming it over `--out`, moving any prior
//! output aside to `.{out}.vrfkit-previous-{pid}-{nonce}` in between. When
//! the component would be too long, `{out}` is the reserved name `.` and
//! the decimal nonce begins with a destination tag. `Drop`
//! removes incomplete output after a failed decode only if the directory
//! contains regular export files alone. Publication checks the full set
//! before moving any prior export and leaves staging on failure. A killed
//! process (`Stop-Process -Force`, power loss, a console Ctrl+C: no handler is
//! installed) runs no destructor and can leave incomplete tables. A kill
//! between `publish`'s two renames strands the prior output, a
//! complete export, in its `previous` sibling.
//!
//! A `--out` that is a symbolic link is resolved first and published at its
//! target, so the link survives and both siblings sit on the target's volume.
//!
//! The next export to the same destination names each such sibling and
//! deletes nothing ([`report_leftovers`]). `tools/export_scan.py` recognises
//! the same names, and `tools/tests/test_export_scan.py` reads
//! [`GENERATED_INFIX`], [`STAGING`], [`PREVIOUS`] and `generated_name`'s
//! format string out of this file: keep them verbatim.

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use super::{CHECKPOINT_TABLES, MAIN_TABLES, MANIFEST};
use crate::diagnose::usable_parent;
use crate::error::io_at;
use crate::terminal::safe;

static NEXT_OUTPUT_PATH: AtomicU64 = AtomicU64::new(0);

/// What sits between the destination name and the kind in every sibling this
/// module names: `.{destination}.vrfkit-{kind}-{pid}-{nonce}`.
const GENERATED_INFIX: &str = ".vrfkit-";
/// The kind of the directory a run writes into before it publishes.
const STAGING: &str = "staging";
/// The kind of the prior destination, moved aside for one publication.
const PREVIOUS: &str = "previous";

/// The last component of a destination this run may replace: it names a
/// directory, holds only export output and does not contain `input`. Creates
/// nothing, so a refusal leaves the filesystem as it was.
fn replaceable_name<'a>(destination: &'a Path, input: &Path) -> io::Result<&'a OsStr> {
    // Staging and the prior-output backup are siblings named after the last
    // component, so `.`, `..` and a root (no such component) are refused.
    let file_name = destination.file_name().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "export destination {} does not end in a directory name: `.`, `..` and \
                 filesystem roots are refused because the export is staged in a sibling \
                 named after the last path component and renamed into place; name the \
                 directory itself or a new subdirectory (e.g. --out export)",
                destination.display()
            ),
        )
    })?;
    if destination.exists() && !destination.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "export destination exists but is not a directory: {}",
                destination.display()
            ),
        ));
    }
    let nonempty = refuse_foreign_entries(destination)?;
    refuse_input_inside(destination, input)?;
    if nonempty {
        check_manifest(destination)?;
    }
    Ok(file_name)
}

/// Refuse a destination holding unrelated entries before decoding or
/// creating anything. A second check protects the backup at cleanup.
fn refuse_foreign_entries(destination: &Path) -> io::Result<bool> {
    let entries = directory_entries(destination).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!(
                "could not list export destination {} to check that it holds only \
                 export output: {error}",
                destination.display()
            ),
        )
    })?;
    if entries.foreign == 0 {
        return Ok(!entries.outputs.is_empty());
    }
    let them = if entries.foreign == 1 { "it" } else { "them" };
    Err(io::Error::new(
        io::ErrorKind::InvalidInput,
        format!(
            "export destination {} holds {entries}; publishing \
             replaces the whole directory and would delete {them} -- choose a new or \
             empty directory, or remove {them} from this one",
            destination.display()
        ),
    ))
}

fn check_manifest(directory: &Path) -> io::Result<()> {
    crate::manifest::check_prior(&directory.join(MANIFEST)).map_err(|error| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "non-empty export destination {} needs a regular vrfkit manifest.json ({error}); \
                 choose a new or empty directory",
                directory.display()
            ),
        )
    })
}

/// A replay can have an export-owned filename, so the name allowlist alone
/// cannot protect it. Resolves aliases on both sides.
fn refuse_input_inside(destination: &Path, input: &Path) -> io::Result<()> {
    let directory = match fs::canonicalize(destination) {
        Ok(directory) => directory,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(io_at(destination, error)),
    };
    let resolved_input = fs::canonicalize(input).map_err(|error| io_at(input, error))?;
    if !resolved_input.starts_with(&directory) {
        return Ok(());
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidInput,
        format!(
            "export destination {} contains the input replay {}; choose a different \
             output directory",
            destination.display(),
            input.display()
        ),
    ))
}

/// Owns a unique sibling staging directory until it is published or
/// abandoned. The destination is never opened for writing, so a failed run
/// removes only staging; same-parent renames never cross volumes.
pub(super) struct OutputTransaction {
    destination: PathBuf,
    /// `--out` was a link, so `destination` is what it resolved to.
    through_link: bool,
    staging: PathBuf,
    discard_staging: bool,
}

impl OutputTransaction {
    /// Create an empty, uniquely named staging directory beside `destination`,
    /// after refusing a destination that holds anything an export does not
    /// write ([`directory_entries`]), protecting `input` from replacement, and
    /// naming what earlier exports left beside it ([`report_leftovers`]).
    pub(super) fn begin(destination: &Path, input: &Path) -> io::Result<Self> {
        Self::begin_reporting_to(destination, input, &mut io::stderr())
    }

    /// [`begin`](Self::begin), with the leftover warnings written to
    /// `warnings`, so a test reads exactly the lines an operator would.
    fn begin_reporting_to(
        destination: &Path,
        input: &Path,
        warnings: &mut dyn Write,
    ) -> io::Result<Self> {
        // `out/.` names `out`, but a rename to the literal spelling fails with
        // the whole export already decoded: rebuild the path from its
        // components, which drops every `.` and any trailing separator.
        let spelled = destination.components().collect::<PathBuf>();
        let resolved = resolve_link(&spelled)?;
        let destination = resolved.as_deref().unwrap_or(&spelled);
        let file_name = replaceable_name(destination, input)?;

        let parent = usable_parent(destination);
        fs::create_dir_all(parent).map_err(|error| io_at(parent, error))?;
        // Before this run's staging exists, so a run never reports itself.
        report_leftovers(destination, parent, file_name, warnings);
        // The failing path is a generated sibling; name what the user passed too.
        let staging =
            create_unique_directory(destination, file_name, STAGING).map_err(|error| {
                io::Error::new(
                    error.kind(),
                    format!(
                        "export destination {}: could not create its staging directory: {error}",
                        destination.display()
                    ),
                )
            })?;
        Ok(Self {
            destination: destination.to_path_buf(),
            through_link: resolved.is_some(),
            staging,
            discard_staging: true,
        })
    }

    /// Where publication goes when `--out` was a link: its resolved target,
    /// which is what an operator-facing path then has to name.
    pub(super) fn link_target(&self) -> Option<&Path> {
        self.through_link.then_some(&self.destination)
    }

    /// Directory into which every output file must be written and finalised.
    pub(super) fn path(&self) -> &Path {
        &self.staging
    }

    /// Publish the completed staging directory as one directory rename.
    ///
    /// A prior destination is first moved to a unique sibling; if the staging
    /// rename then fails, it is moved straight back. Only once the new
    /// directory is in place is the backup removed. Every error names the step,
    /// its paths and what became of the run's output, and keeps the OS error's
    /// kind.
    pub(super) fn publish(self, checkpoints: bool) -> io::Result<()> {
        self.publish_with(checkpoints, &mut io::stderr(), rename, sync_directory)
    }

    fn publish_with(
        mut self,
        checkpoints: bool,
        warnings: &mut dyn Write,
        mut move_dir: impl FnMut(&Path, &Path) -> io::Result<()>,
        mut sync: impl FnMut(&Path) -> io::Result<()>,
    ) -> io::Result<()> {
        // Writers have closed. Keep staging even on a changed directory,
        // failed rename, sync failure or unsuccessful rollback.
        self.discard_staging = false;
        directory_entries(&self.staging)
            .and_then(|entries| entries.check_staging(checkpoints))
            .map_err(|error| io_at(&self.staging, error))?;
        self.commit(warnings, &mut move_dir, &mut sync)
            .map_err(|error| {
                if matches!(self.staging.try_exists(), Ok(false)) {
                    return error;
                }
                io::Error::new(
                    error.kind(),
                    format!(
                        "{error}; completed export kept at {}",
                        self.staging.display()
                    ),
                )
            })
    }

    /// Before moving anything, inherit prior permissions and choose the
    /// backup path. Recheck the destination after the potentially long run.
    fn prepare_prior(&self) -> io::Result<Option<PathBuf>> {
        let destination = &self.destination;
        match fs::symlink_metadata(destination) {
            Ok(info) if info.is_dir() => {
                #[cfg(unix)]
                fs::set_permissions(&self.staging, info.permissions())
                    .map_err(|error| io_at(&self.staging, error))?;
                unique_sibling(destination, PREVIOUS).map(Some)
            }
            Ok(_) => Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "publish: {} is no longer a directory",
                    destination.display()
                ),
            )),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(io_at(destination, error)),
        }
    }

    fn commit(
        &self,
        warnings: &mut dyn Write,
        move_dir: &mut dyn FnMut(&Path, &Path) -> io::Result<()>,
        sync: &mut dyn FnMut(&Path) -> io::Result<()>,
    ) -> io::Result<()> {
        let destination = &self.destination;
        let parent = usable_parent(destination);
        let prior = self.prepare_prior()?;
        // All files were synced through their original handles. Persist their
        // names, then the sibling itself, before touching the old output.
        sync(&self.staging)?;
        sync(parent)?;
        if let Some(backup) = &prior {
            move_dir(destination, backup).map_err(|error| {
                io::Error::new(
                    error.kind(),
                    format!(
                        "publish: could not move the prior output {} aside to {}: {error}",
                        destination.display(),
                        backup.display()
                    ),
                )
            })?;
        }

        // Check the directory actually moved aside. The old destination may
        // have changed since begin. A failed check takes the rollback path.
        let mut replace = || {
            if let Some(backup) = &prior {
                sync(parent)?;
                if fs::read_dir(backup)?.next().transpose()?.is_some() {
                    check_manifest(backup)?;
                }
            }
            move_dir(&self.staging, destination)
        };
        if let Err(error) = replace() {
            let outcome = match prior {
                None => String::from("no prior output"),
                Some(backup) => match move_dir(&backup, destination) {
                    Ok(()) => {
                        let mut message =
                            format!("the prior output was restored to {}", destination.display());
                        if let Err(error) = sync(parent) {
                            message.push_str(&format!(" but could not be synced: {error}"));
                        }
                        message
                    }
                    Err(restore) => format!(
                        "the prior output could not be moved back ({restore}) and remains at {}",
                        backup.display()
                    ),
                },
            };
            return Err(io::Error::new(
                error.kind(),
                format!(
                    "publish: could not move the staged export {} to {}: {error}; {outcome}",
                    self.staging.display(),
                    destination.display()
                ),
            ));
        }

        self.finish_publication(prior.as_deref(), warnings, sync)
    }

    /// Keep the previous complete copy until the rename is durable. Only
    /// cleanup failures after that point are non-fatal.
    fn finish_publication(
        &self,
        prior: Option<&Path>,
        warnings: &mut dyn Write,
        sync: &mut dyn FnMut(&Path) -> io::Result<()>,
    ) -> io::Result<()> {
        let parent = usable_parent(&self.destination);
        sync(parent).map_err(|error| {
            let kept = prior.map_or_else(String::new, |backup| {
                format!("; prior output kept at {}", backup.display())
            });
            io::Error::new(
                error.kind(),
                format!(
                    "published {} but could not sync its parent: {error}{kept}",
                    self.destination.display()
                ),
            )
        })?;
        if let Some(backup) = prior {
            let problem = discard_prior_output(backup).or_else(|| {
                sync(parent)
                    .err()
                    .map(|error| format!("backup removal could not be synced: {error}"))
            });
            if let Some(problem) = problem {
                warning(
                    warnings,
                    &format!("warning: export published, but {problem}"),
                );
            }
        }
        Ok(())
    }
}

/// Directory handles are not portable. File syncs are required on every
/// platform. Unix also orders the directory changes around publication.
fn sync_directory(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    return fs::File::open(path)
        .and_then(|file| file.sync_all())
        .map_err(|error| io_at(path, error));
    #[cfg(not(unix))]
    {
        let _ = path;
        Ok(())
    }
}

fn rename(from: &Path, to: &Path) -> io::Result<()> {
    #[cfg(windows)]
    return retry_rename(|| fs::rename(from, to), std::thread::sleep);
    #[cfg(not(windows))]
    fs::rename(from, to)
}

/// A Windows reader, scanner or indexer can briefly hold a handle without
/// FILE_SHARE_DELETE. Retry only these errors, at most 630 ms in all.
#[cfg(any(windows, test))]
fn retry_rename(
    mut attempt: impl FnMut() -> io::Result<()>,
    mut wait: impl FnMut(std::time::Duration),
) -> io::Result<()> {
    for ms in [10, 20, 40, 80, 160, 320] {
        match attempt() {
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::PermissionDenied | io::ErrorKind::AlreadyExists
                ) || matches!(error.raw_os_error(), Some(32 | 33)) =>
            {
                wait(std::time::Duration::from_millis(ms));
            }
            result => return result,
        }
    }
    attempt()
}

/// The directory a linked `destination` names, or `None` when it is not a
/// link (or cannot be examined: the checks that follow report that). Renaming
/// onto the link itself would replace it with a real directory and leave its
/// target holding the previous export. A link to nothing is refused here,
/// before anything is decoded.
fn resolve_link(destination: &Path) -> io::Result<Option<PathBuf>> {
    if !fs::symlink_metadata(destination).is_ok_and(|found| found.file_type().is_symlink()) {
        return Ok(None);
    }
    fs::canonicalize(destination).map(Some).map_err(|error| {
        let message = if error.kind() == io::ErrorKind::NotFound {
            let target = fs::read_link(destination).unwrap_or_default();
            format!(
                "export destination {} is a symbolic link to {}, which does not exist; create \
                 that directory or choose another --out",
                destination.display(),
                target.display()
            )
        } else {
            format!(
                "export destination {} is a symbolic link that could not be resolved: {error}",
                destination.display()
            )
        };
        io::Error::new(error.kind(), message)
    })
}

/// Delete the prior output `publish` moved aside, or say why it was kept.
///
/// `begin` checked the destination, but the whole decode runs in between, so
/// the backup is checked again as exactly what is about to be deleted: a
/// foreign entry in it, or a listing that fails, keeps all of it.
fn discard_prior_output(backup: &Path) -> Option<String> {
    let entries = match directory_entries(backup) {
        Ok(entries) => entries,
        Err(error) => {
            return Some(format!(
                "prior-output backup {} could not be listed to check that it holds only export \
                 output ({error}); it was kept -- delete it once you have checked it",
                backup.display()
            ));
        }
    };
    if entries.foreign != 0 {
        return Some(format!(
            "the prior output it replaced gained {entries} while this \
             export ran; it was kept, not deleted, at {} -- move what you need out of it, then \
             delete it",
            backup.display()
        ));
    }
    if !entries.outputs.is_empty() {
        if let Err(error) = check_manifest(backup) {
            return Some(format!(
                "kept prior output at {}: {error}",
                backup.display()
            ));
        }
    }
    entries.remove(backup).err().map(|error| {
        format!(
            "prior-output backup {} could not be removed: {error}",
            backup.display()
        )
    })
}

impl Drop for OutputTransaction {
    fn drop(&mut self) {
        self.discard(&mut io::stderr());
    }
}

impl OutputTransaction {
    /// Remove incomplete output at most once and report cleanup failures.
    fn discard(&mut self, warnings: &mut dyn Write) {
        if !std::mem::take(&mut self.discard_staging) {
            return;
        }
        if let Err(error) =
            directory_entries(&self.staging).and_then(|entries| entries.remove(&self.staging))
        {
            warning(
                warnings,
                &format!(
                    "warning: unpublished staging directory {} could not be removed: {error}; \
                     check the contents once no export to {} is running",
                    self.staging.display(),
                    self.destination.display()
                ),
            );
        }
    }
}

/// Paths and I/O errors can contain terminal controls or line breaks.
/// Failure to print a warning must not fail the export or panic in Drop.
fn warning(out: &mut dyn Write, message: &str) {
    let _ = writeln!(out, "{}", safe(message));
}

/// Name, on `warnings`, every sibling an earlier export to `destination` left
/// behind; delete and restore nothing. A staging sibling may belong to an
/// export still running (in another process or another thread of this one,
/// so not even this PID proves it dead), which deleting it would fail at its
/// last rename. A `previous` sibling beside a missing destination may be the
/// only copy, and restoring it could undo a deliberate removal or pick the
/// wrong one of several. An unlistable parent is a warning, not an error: the
/// check must neither fail the export nor pretend it ran.
fn report_leftovers(
    destination: &Path,
    parent: &Path,
    destination_name: &OsStr,
    warnings: &mut dyn Write,
) {
    let entries = match fs::read_dir(parent) {
        Ok(entries) => entries,
        Err(error) => {
            warning(
                warnings,
                &format!(
                    "warning: could not list {} to look for leftovers of an interrupted export: {error}",
                    parent.display()
                ),
            );
            return;
        }
    };
    let mut leftovers = Vec::new();
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                warning(
                    warnings,
                    &format!(
                        "warning: could not read an entry of {} while looking for leftovers of an \
                         interrupted export: {error}",
                        parent.display()
                    ),
                );
                continue;
            }
        };
        let Some(kind) = generated_kind(&entry.file_name(), destination_name) else {
            continue;
        };
        // Only directories are ever generated; a file with the name is not ours.
        match entry.file_type() {
            Ok(file_type) if file_type.is_dir() => leftovers.push((entry.path(), kind)),
            Ok(_) => {}
            Err(error) => {
                warning(
                    warnings,
                    &format!(
                        "warning: could not tell whether {} is a leftover of an interrupted export: \
                         {error}",
                        entry.path().display()
                    ),
                );
            }
        }
    }
    leftovers.sort();
    let destination_missing = !destination.exists();
    for (path, kind) in leftovers {
        warning(
            warnings,
            &leftover_warning(&path, kind, destination, destination_missing),
        );
    }
}

/// One line per leftover, shaped so
/// no `check_export_baseline.py` counter pattern (`Label:  123`) can match it.
fn leftover_warning(
    path: &Path,
    kind: &str,
    destination: &Path,
    destination_missing: bool,
) -> String {
    if kind == STAGING && path.join(MANIFEST).is_file() {
        format!(
            "warning: {} may hold a complete, unpublished export to {}; check it for recovery \
             once no export to that destination is running",
            path.display(),
            destination.display()
        )
    } else if kind == STAGING {
        format!(
            "warning: {} is the staging directory of an export to {} that was interrupted or \
             is still running; it is not an export and is left in place -- check the contents \
             once no export to that destination is running",
            path.display(),
            destination.display()
        )
    } else if destination_missing {
        format!(
            "warning: {} holds output that an earlier export to {} moved aside and did not \
             remove, and {} does not exist, so this may be the only copy of it; it is left in \
             place -- move it elsewhere to keep it",
            path.display(),
            destination.display(),
            destination.display()
        )
    } else {
        // A backup `discard_prior_output` kept can hold the user's files: name
        // them, and do not advise deleting it like a backup of export output.
        let (also, advice) = match directory_entries(path) {
            Ok(entries)
                if entries.foreign == 0
                    && !entries.outputs.is_empty()
                    && check_manifest(path).is_err() =>
            {
                (
                    String::from(", with no recognised vrfkit manifest.json"),
                    "check the contents before deleting it",
                )
            }
            Ok(entries) if entries.foreign == 0 => (
                String::new(),
                "delete it once no export to that destination is running",
            ),
            Ok(entries) => (
                format!(", and {entries}"),
                "move what you need out of it, then delete it once no export to that \
                 destination is running",
            ),
            Err(error) => (
                format!(", and could not be listed to check for anything else ({error})"),
                "look inside it before deleting it",
            ),
        };
        format!(
            "warning: {} holds output that an earlier export to {} moved aside and did not \
             remove{also}; it is not the current export and is left in place -- {advice}",
            path.display(),
            destination.display()
        )
    }
}

/// Every name an export writes into its directory.
fn output_names(checkpoints: bool) -> impl Iterator<Item = &'static str> {
    MAIN_TABLES
        .into_iter()
        .chain(CHECKPOINT_TABLES.into_iter().filter(move |_| checkpoints))
        .chain([MANIFEST])
}

/// Record regular export files and count all other entries. Keep only
/// the first eight unrelated names, compared before any lossy conversion.
#[derive(Default)]
struct DirectoryEntries {
    outputs: Vec<&'static str>,
    foreign: usize,
    first: Vec<OsString>,
}

impl DirectoryEntries {
    /// The writer closed every required file. Verify the exact set again
    /// before moving any previous output or changing staging permissions.
    fn check_staging(&self, checkpoints: bool) -> io::Result<()> {
        let reason = if self.foreign != 0 {
            format!("staging holds {self}")
        } else if let Some(name) = output_names(checkpoints).find(|n| !self.outputs.contains(n)) {
            format!("staging is missing {name}")
        } else if self.outputs.len() != output_names(checkpoints).count() {
            String::from("staging holds unexpected checkpoint output")
        } else {
            return Ok(());
        };
        Err(io::Error::new(io::ErrorKind::InvalidData, reason))
    }

    /// Never recursively remove a directory. A new entry appearing after
    /// this listing prevents directory removal and survives for inspection.
    fn remove(self, path: &Path) -> io::Result<()> {
        if self.foreign != 0 {
            return Err(io::Error::other(self.to_string()));
        }
        for name in self.outputs {
            fs::remove_file(path.join(name))?;
        }
        match fs::remove_dir(path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            result => result,
        }
    }

    fn push(&mut self, name: OsString) {
        const SHOWN: usize = 8;
        self.foreign += 1;
        let index = self.first.partition_point(|seen| seen < &name);
        if index < SHOWN {
            if self.first.len() == SHOWN {
                self.first.pop();
            }
            self.first.insert(index, name);
        }
    }
}

impl fmt::Display for DirectoryEntries {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let noun = if self.foreign == 1 {
            "entry"
        } else {
            "entries"
        };
        write!(f, "{} {noun} an export does not write (", self.foreign)?;
        for (index, name) in self.first.iter().enumerate() {
            if index != 0 {
                f.write_str(", ")?;
            }
            f.write_str(&name.to_string_lossy())?;
        }
        if self.foreign > self.first.len() {
            write!(f, ", and {} more", self.foreign - self.first.len())?;
        }
        f.write_str(")")
    }
}

/// Summarize files and directories outside the export set. A missing
/// directory contributes no entries. The allowed files are [`MAIN_TABLES`],
/// [`CHECKPOINT_TABLES`] or [`MANIFEST`], so anything else is foreign: other
/// files, a subdirectory (its whole tree would go too), a directory or
/// symlink bearing a table's name, and Explorer's `desktop.ini` and
/// `Thumbs.db`. Names compare exactly, case included. The leftovers this
/// module names are siblings of the destination, never entries of it.
fn directory_entries(directory: &Path) -> io::Result<DirectoryEntries> {
    match fs::symlink_metadata(directory) {
        Ok(info) if info.is_dir() => {}
        Ok(_) => return Err(io::Error::from(io::ErrorKind::NotADirectory)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(DirectoryEntries::default());
        }
        Err(error) => return Err(error),
    }
    let mut entries = DirectoryEntries::default();
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let name = entry.file_name();
        match output_names(true).find(|&output| name == output) {
            Some(output) if entry.file_type()?.is_file() => entries.outputs.push(output),
            _ => entries.push(name),
        }
    }
    Ok(entries)
}

// Leave 49 bytes in a 255-byte component for the leading dot, infix,
// "previous", two hyphens and the largest decimal u32 PID and u64 nonce.
const MAX_STEM: usize = 206;

/// Stable FNV-1a over the native name. Used only to identify potential
/// leftovers in warnings. Creation still claims an unused PID/nonce path
/// and publication never removes paths discovered by a scan.
fn destination_tag(name: &OsStr) -> String {
    let hash = name
        .as_encoded_bytes()
        .iter()
        .fold(0xcbf29ce484222325u64, |hash, &byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
        });
    format!("{hash:020}")
}

fn generated_name(destination_name: &OsStr, kind: &str, nonce: u64) -> OsString {
    if destination_name.len() > MAX_STEM {
        // No usable destination has "." as its final component. Keep the
        // scanner's exact grammar, including the two decimal runs.
        return format!(
            "..{GENERATED_INFIX}{kind}-{}-{}{nonce}",
            std::process::id(),
            destination_tag(destination_name)
        )
        .into();
    }
    let mut name = OsString::from(".");
    name.push(destination_name);
    name.push(format!(
        "{GENERATED_INFIX}{kind}-{}-{nonce}",
        std::process::id()
    ));
    name
}

/// The kind of sibling `name` is, when it is exactly what [`generated_name`]
/// writes for `destination_name`: `.{destination_name}.vrfkit-{kind}-` and
/// then `{pid}-{nonce}`, two runs of ASCII digits.
///
/// Compared as encoded bytes, so a non-Unicode destination name still
/// matches, and case-sensitively: an export to `Out` does not see the
/// leftovers of one to `out` (`tools/export_scan.py` skips both anyway).
fn generated_kind(name: &OsStr, destination_name: &OsStr) -> Option<&'static str> {
    let body = name.as_encoded_bytes().strip_prefix(b".")?;
    // Some long names fit with small PIDs in older releases. Still report
    // those full names, even when a new run uses the compact spelling.
    let rest = if let Some(rest) = body.strip_prefix(destination_name.as_encoded_bytes()) {
        rest
    } else if destination_name.len() > MAX_STEM {
        let rest = body
            .strip_prefix(b".")?
            .strip_prefix(GENERATED_INFIX.as_bytes())?;
        return suffix_kind(rest, destination_tag(destination_name).as_bytes());
    } else {
        return None;
    };
    suffix_kind(rest.strip_prefix(GENERATED_INFIX.as_bytes())?, &[])
}

/// Match a kind and two nonempty runs of ASCII digits, with the fixed
/// destination tag at the front of the second run for a compact name.
fn suffix_kind(rest: &[u8], tag: &[u8]) -> Option<&'static str> {
    let mut parts = rest.split(|&byte| byte == b'-');
    let (Some(kind), Some(pid), Some(tail), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return None;
    };
    let nonce = tail.strip_prefix(tag)?;
    if ![pid, nonce]
        .iter()
        .all(|part| !part.is_empty() && part.iter().all(u8::is_ascii_digit))
    {
        return None;
    }
    [STAGING, PREVIOUS]
        .into_iter()
        .find(|k| k.as_bytes() == kind)
}

/// The next nonce's path; each caller claims it its own way.
fn next_candidate(parent: &Path, destination_name: &OsStr, kind: &str) -> PathBuf {
    let nonce = NEXT_OUTPUT_PATH.fetch_add(1, Ordering::Relaxed);
    parent.join(generated_name(destination_name, kind, nonce))
}

fn create_unique_directory(
    destination: &Path,
    destination_name: &OsStr,
    kind: &str,
) -> io::Result<PathBuf> {
    let parent = usable_parent(destination);
    let builder = &mut fs::DirBuilder::new();
    #[cfg(unix)]
    if destination.try_exists()? {
        // A previous 0700 export must never be staged in a 0755 sibling.
        // Install the destination's exact mode after the files are complete.
        std::os::unix::fs::DirBuilderExt::mode(builder, 0o700);
    }
    loop {
        let candidate = next_candidate(parent, destination_name, kind);
        match builder.create(&candidate) {
            Ok(()) => return Ok(candidate),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(io_at(&candidate, error)),
        }
    }
}

fn unique_sibling(destination: &Path, kind: &str) -> io::Result<PathBuf> {
    let name = destination.file_name().ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "destination has no file name")
    })?;
    let parent = usable_parent(destination);
    loop {
        let candidate = next_candidate(parent, name, kind);
        if !candidate.try_exists()? && !candidate.is_symlink() {
            return Ok(candidate);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        CHECKPOINT_TABLES, DirectoryEntries, MANIFEST, OutputTransaction, PREVIOUS, STAGING,
        generated_kind, generated_name, output_names,
    };
    use std::ffi::{OsStr, OsString};
    use std::fs;
    use std::io;
    use std::path::{Path, PathBuf};
    use vrf_testkit::TestDir;

    const PRIOR: &[u8] = br#"{
        "source_file":"prior.vrf","source_size_bytes":123,"replay_build":"test",
        "quality":{"movement_rows":0},"net_field_export_groups":[]
    }"#;

    fn staging_entries(parent: &Path) -> Vec<PathBuf> {
        fs::read_dir(parent)
            .expect("read test directory")
            .map(|entry| entry.expect("read directory entry").path())
            .filter(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.contains(".vrfkit-staging-"))
            })
            .collect()
    }

    fn stage(path: &Path, manifest: &[u8]) {
        for name in super::MAIN_TABLES {
            fs::write(path.join(name), b"table").unwrap();
        }
        fs::write(path.join(MANIFEST), manifest).unwrap();
    }

    /// `root/{name}`, holding the manifest of a prior complete export.
    fn prior_output(root: &TestDir, name: &str) -> PathBuf {
        let destination = root.path().join(name);
        fs::create_dir(&destination).unwrap();
        fs::write(destination.join(MANIFEST), PRIOR).unwrap();
        destination
    }

    /// `begin`, with the leftover warnings captured instead of printed.
    fn begin_capturing(destination: &Path) -> (OutputTransaction, String) {
        let mut warnings = Vec::new();
        let transaction = OutputTransaction::begin_reporting_to(
            destination,
            &std::env::current_exe().unwrap(),
            &mut warnings,
        )
        .expect("begin an export transaction");
        let warnings = String::from_utf8(warnings).expect("warnings are UTF-8");
        (transaction, warnings)
    }

    #[test]
    fn a_destination_spelled_with_a_trailing_dot_publishes_to_the_directory_it_names() {
        let root = TestDir::temp();
        let spelled = root.path().join("export").join(".");
        assert!(spelled.as_os_str().to_string_lossy().ends_with('.'));

        let (transaction, _) = begin_capturing(&spelled);
        // The rename target is what Unix rejects for `export/.`; Windows
        // normalizes it away, so the stored spelling is asserted directly.
        // `Path` equality ignores `.`, so compare the spelling itself.
        assert_eq!(
            transaction.destination.as_os_str(),
            root.path().join("export").as_os_str()
        );
        stage(transaction.path(), b"complete");
        transaction
            .publish(false)
            .expect("`export/.` must publish like `export`");

        assert_eq!(
            fs::read(root.path().join("export").join("manifest.json")).unwrap(),
            b"complete"
        );
        assert!(staging_entries(root.path()).is_empty());
    }

    /// Staging beside the link would cross volumes at the final rename.
    #[cfg(unix)]
    #[test]
    fn a_linked_destination_stages_and_publishes_beside_its_target() {
        let root = TestDir::temp();
        let disk = root.path().join("disk");
        fs::create_dir_all(disk.join("target")).unwrap();
        let link = root.path().join("out");
        std::os::unix::fs::symlink(disk.join("target"), &link).unwrap();

        let (transaction, _) = begin_capturing(&link);
        let target = fs::canonicalize(disk.join("target")).unwrap();
        assert_eq!(transaction.link_target(), Some(target.as_path()));
        assert_eq!(transaction.path().parent(), target.parent());
        stage(transaction.path(), b"new complete");
        transaction.publish(false).unwrap();

        assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
        assert_eq!(fs::read(target.join(MANIFEST)).unwrap(), b"new complete");
        assert!(staging_entries(&disk).is_empty());
    }

    #[test]
    fn a_bare_dot_destination_is_still_refused_before_any_decode() {
        let error = OutputTransaction::begin(Path::new("./."), &std::env::current_exe().unwrap())
            .err()
            .expect("`./.` names no directory to stage beside");
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    fn oversized_manifests_are_refused_before_reading_the_body() {
        let root = TestDir::temp();
        let destination = prior_output(&root, "export");
        fs::OpenOptions::new()
            .write(true)
            .open(destination.join(MANIFEST))
            .unwrap()
            .set_len(128 * 1024 * 1024 + 1)
            .unwrap();
        let error = OutputTransaction::begin(&destination, &std::env::current_exe().unwrap())
            .err()
            .expect("oversized manifest was accepted");
        assert!(error.to_string().contains("128 MiB"), "{error}");
        assert!(staging_entries(root.path()).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn staging_a_private_replacement_never_grants_group_or_other_access() {
        use std::os::unix::fs::PermissionsExt;
        let root = TestDir::temp();
        let destination = prior_output(&root, "export");
        fs::set_permissions(&destination, fs::Permissions::from_mode(0o700)).unwrap();
        let (transaction, _) = begin_capturing(&destination);
        let permissions = fs::metadata(transaction.path()).unwrap().permissions();
        assert_eq!(permissions.mode() & 0o077, 0);
    }

    #[test]
    fn an_aborted_export_preserves_the_prior_output_and_cleans_staging() {
        let root = TestDir::temp();
        let destination = prior_output(&root, "export");

        {
            let transaction =
                OutputTransaction::begin(&destination, &std::env::current_exe().unwrap()).unwrap();
            fs::write(transaction.path().join("manifest.json"), b"new partial").unwrap();
            // Fault injection: returning before publication drops the guard.
        }

        assert_eq!(fs::read(destination.join("manifest.json")).unwrap(), PRIOR);
        assert!(staging_entries(root.path()).is_empty());
    }

    #[test]
    fn an_aborted_export_leaves_unrelated_staging_entries_alone() {
        let root = TestDir::temp();
        let destination = prior_output(&root, "export");
        let (mut transaction, _) = begin_capturing(&destination);
        let staging = transaction.path().to_owned();
        let notes = staging.join(CHECKPOINT_TABLES[0]).join("notes.txt");
        fs::create_dir(notes.parent().unwrap()).unwrap();
        fs::write(&notes, b"keep me").unwrap();
        fs::write(staging.join(super::MAIN_TABLES[0]), b"partial").unwrap();
        let mut warnings = Vec::new();
        transaction.discard(&mut warnings);
        assert!(
            String::from_utf8(warnings)
                .unwrap()
                .contains("check the contents")
        );
        drop(transaction);
        assert_eq!(fs::read(&notes).unwrap(), b"keep me");
        let (_, warnings) = begin_capturing(&destination);
        assert!(warnings.contains("check the contents"), "{warnings}");
        assert!(!warnings.contains("delete it once"), "{warnings}");
        assert_eq!(fs::read(destination.join(MANIFEST)).unwrap(), PRIOR);
    }

    #[test]
    fn a_file_replacing_staging_survives_an_abort() {
        let root = TestDir::temp();
        let (mut transaction, _) = begin_capturing(&root.path().join("export"));
        let staging = transaction.path().to_owned();
        fs::remove_dir(&staging).unwrap();
        fs::write(&staging, b"keep me").unwrap();
        let mut warnings = Vec::new();
        transaction.discard(&mut warnings);
        assert!(
            String::from_utf8(warnings)
                .unwrap()
                .contains("check the contents")
        );
        drop(transaction);
        assert_eq!(fs::read(staging).unwrap(), b"keep me");
    }

    #[test]
    fn incomplete_or_unrelated_staging_is_never_published_over_a_prior_export() {
        for missing in [false, true] {
            let root = TestDir::temp();
            let destination = prior_output(&root, "export");
            let (transaction, _) = begin_capturing(&destination);
            let staging = transaction.path().to_owned();
            if !missing {
                stage(&staging, b"new complete");
                fs::write(staging.join("notes.txt"), b"keep me").unwrap();
            }
            let error = transaction.publish(false).unwrap_err();
            assert!(error.to_string().contains(&staging.display().to_string()));
            assert_eq!(fs::read(destination.join(MANIFEST)).unwrap(), PRIOR);
            assert!(staging.is_dir());
            if !missing {
                assert_eq!(fs::read(staging.join("notes.txt")).unwrap(), b"keep me");
            }
        }
    }

    #[test]
    fn publication_requires_every_requested_table_and_no_extra_checkpoint_output() {
        for checkpoints in [false, true] {
            for missing in output_names(checkpoints) {
                let root = TestDir::temp();
                let destination = prior_output(&root, "export");
                let (transaction, _) = begin_capturing(&destination);
                for name in output_names(checkpoints).filter(|&name| name != missing) {
                    fs::write(transaction.path().join(name), b"complete").unwrap();
                }
                let error = transaction.publish(checkpoints).unwrap_err();
                assert!(error.to_string().contains(missing), "{error}");
                assert_eq!(fs::read(destination.join(MANIFEST)).unwrap(), PRIOR);
            }
        }
        let root = TestDir::temp();
        let destination = root.path().join("export");
        let (transaction, _) = begin_capturing(&destination);
        stage(transaction.path(), b"complete");
        fs::write(transaction.path().join(CHECKPOINT_TABLES[0]), b"stale").unwrap();
        assert!(transaction.publish(false).is_err());
        assert!(!destination.exists());
    }

    #[test]
    fn cleanup_never_descends_into_an_entry_created_after_the_listing() {
        let root = TestDir::temp();
        let path = prior_output(&root, "backup");
        let files = super::directory_entries(&path).unwrap();
        let notes = path.join("after").join("notes.txt");
        fs::create_dir(notes.parent().unwrap()).unwrap();
        fs::write(&notes, b"keep me").unwrap();
        assert!(files.remove(&path).is_err());
        assert_eq!(fs::read(notes).unwrap(), b"keep me");
    }

    #[cfg(unix)]
    #[test]
    fn staging_replaced_by_a_directory_link_is_neither_published_nor_cleaned() {
        let root = TestDir::temp();
        let target = prior_output(&root, "unrelated");
        stage(&target, PRIOR);
        for abort in [true, false] {
            let destination = root.path().join("export");
            let (mut transaction, _) = begin_capturing(&destination);
            let staging = transaction.path().to_owned();
            fs::remove_dir(&staging).unwrap();
            std::os::unix::fs::symlink(&target, &staging).unwrap();
            if abort {
                let mut warnings = Vec::new();
                transaction.discard(&mut warnings);
                assert!(
                    String::from_utf8(warnings)
                        .unwrap()
                        .contains("check the contents")
                );
                drop(transaction);
            } else {
                assert!(transaction.publish(false).is_err());
            }
            assert!(staging.is_symlink());
            assert!(!destination.exists());
            assert_eq!(fs::read(target.join(MANIFEST)).unwrap(), PRIOR);
        }
    }

    #[test]
    fn a_failed_rename_keeps_completed_staging_and_restores_any_prior_output() {
        for failure in [1, 2] {
            let root = TestDir::temp();
            let destination = prior_output(&root, "export");
            let (transaction, _) = begin_capturing(&destination);
            let staging = transaction.path().to_owned();
            stage(&staging, b"new complete");
            let mut renames = 0;
            let error = transaction
                .publish_with(
                    false,
                    &mut Vec::new(),
                    |from, to| {
                        renames += 1;
                        if renames == failure {
                            Err(io::Error::from(io::ErrorKind::PermissionDenied))
                        } else {
                            fs::rename(from, to)
                        }
                    },
                    super::sync_directory,
                )
                .unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
            assert_eq!(fs::read(destination.join(MANIFEST)).unwrap(), PRIOR);
            assert_eq!(fs::read(staging.join(MANIFEST)).unwrap(), b"new complete");
            let message = error.to_string();
            for expected in [
                "completed export kept at".to_owned(),
                staging.display().to_string(),
                destination.display().to_string(),
                if failure == 1 {
                    "could not move the prior output"
                } else {
                    "the prior output was restored"
                }
                .to_owned(),
            ] {
                assert!(
                    message.contains(&expected),
                    "missing {expected:?}: {message}"
                );
            }
            let (_, warnings) = begin_capturing(&destination);
            assert!(warnings.contains("check it for recovery"), "{warnings}");
        }
    }

    #[test]
    fn a_failed_publication_without_prior_output_still_names_the_completed_directory() {
        let root = TestDir::temp();
        let destination = root.path().join("export");
        let (transaction, _) = begin_capturing(&destination);
        let staging = transaction.path().to_owned();
        stage(&staging, b"new complete");
        let error = transaction
            .publish_with(
                false,
                &mut Vec::new(),
                |_, _| Err(io::ErrorKind::NotFound.into()),
                super::sync_directory,
            )
            .unwrap_err();
        let message = error.to_string();
        for expected in [
            "could not move the staged export".to_owned(),
            staging.display().to_string(),
            destination.display().to_string(),
            "completed export kept at".to_owned(),
        ] {
            assert!(
                message.contains(&expected),
                "missing {expected:?}: {message}"
            );
        }
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        assert!(!destination.exists());
        assert_eq!(fs::read(staging.join(MANIFEST)).unwrap(), b"new complete");
    }

    #[test]
    fn a_failed_rollback_names_both_recovery_paths() {
        let root = TestDir::temp();
        let destination = prior_output(&root, "export");
        let (transaction, _) = begin_capturing(&destination);
        let staging = transaction.path().to_owned();
        stage(&staging, b"new complete");
        let mut backup = PathBuf::new();
        let error = transaction
            .publish_with(
                false,
                &mut Vec::new(),
                |from, to| {
                    if from == destination {
                        backup = to.to_owned();
                        fs::rename(from, to)
                    } else {
                        Err(io::ErrorKind::PermissionDenied.into())
                    }
                },
                super::sync_directory,
            )
            .unwrap_err();
        for path in [&backup, &staging] {
            assert!(
                error.to_string().contains(&path.display().to_string()),
                "{error}"
            );
        }
        assert_eq!(fs::read(backup.join(MANIFEST)).unwrap(), PRIOR);
        assert_eq!(fs::read(staging.join(MANIFEST)).unwrap(), b"new complete");
    }

    #[test]
    fn a_manifest_changed_mid_run_is_restored_and_never_discarded() {
        let root = TestDir::temp();
        let destination = prior_output(&root, "export");
        let (transaction, _) = begin_capturing(&destination);
        let staging = transaction.path().to_owned();
        stage(&staging, b"new complete");
        fs::write(destination.join(MANIFEST), b"unrelated").unwrap();
        let error = transaction.publish(false).unwrap_err();
        assert!(
            error.to_string().contains("vrfkit manifest.json"),
            "{error}"
        );
        assert_eq!(fs::read(destination.join(MANIFEST)).unwrap(), b"unrelated");
        assert_eq!(fs::read(staging.join(MANIFEST)).unwrap(), b"new complete");
    }

    #[test]
    fn directory_sync_orders_publication_and_never_discards_an_uncommitted_backup() {
        for fail_at in 1..=5 {
            let root = TestDir::temp();
            let destination = prior_output(&root, "export");
            let (transaction, _) = begin_capturing(&destination);
            let staging = transaction.path().to_owned();
            stage(&staging, b"new complete");
            let mut calls = 0;
            let mut warnings = Vec::new();
            let result = transaction.publish_with(false, &mut warnings, super::rename, |path| {
                calls += 1;
                assert_eq!(path, if calls == 1 { &staging } else { root.path() });
                if calls == fail_at {
                    Err(io::Error::other("directory sync failed"))
                } else {
                    Ok(())
                }
            });
            if fail_at <= 3 {
                assert!(
                    result
                        .unwrap_err()
                        .to_string()
                        .contains("directory sync failed")
                );
                assert_eq!(fs::read(destination.join(MANIFEST)).unwrap(), PRIOR);
                assert_eq!(fs::read(staging.join(MANIFEST)).unwrap(), b"new complete");
                continue;
            }
            assert_eq!(
                fs::read(destination.join(MANIFEST)).unwrap(),
                b"new complete"
            );
            if fail_at == 4 {
                let backup = fs::read_dir(root.path())
                    .unwrap()
                    .map(|p| p.unwrap().path())
                    .find(|path| path != &destination)
                    .unwrap();
                let message = result.unwrap_err().to_string();
                assert!(message.contains(&backup.display().to_string()), "{message}");
                assert_eq!(fs::read(backup.join(MANIFEST)).unwrap(), PRIOR);
            } else {
                result.unwrap();
                assert!(
                    String::from_utf8(warnings)
                        .unwrap()
                        .contains("backup removal")
                );
                assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
            }
        }
    }

    #[test]
    fn windows_rename_retries_only_transient_errors_with_a_bounded_delay() {
        use std::time::Duration;
        for failure in [
            io::Error::from(io::ErrorKind::AlreadyExists),
            io::ErrorKind::PermissionDenied.into(),
            io::Error::from_raw_os_error(32),
            io::Error::from_raw_os_error(33),
        ] {
            let mut first = Some(failure);
            let mut waits = Vec::new();
            super::retry_rename(
                || first.take().map_or(Ok(()), Err),
                |delay| waits.push(delay),
            )
            .unwrap();
            assert_eq!(waits, [Duration::from_millis(10)]);
        }
        let mut waited = Duration::ZERO;
        let mut attempts = 0;
        let error = super::retry_rename(
            || {
                attempts += 1;
                Err(io::ErrorKind::PermissionDenied.into())
            },
            |delay| waited += delay,
        )
        .unwrap_err();
        assert_eq!(attempts, 7);
        assert_eq!(waited, Duration::from_millis(630));
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        let error = super::retry_rename(
            || Err(io::ErrorKind::NotFound.into()),
            |_| panic!("permanent error retried"),
        )
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
    }

    /// The first rename fails with os error 32: another handle (a process
    /// whose working directory it is) holds the destination without
    /// `FILE_SHARE_DELETE`. Windows-only, like that refusal; every Rust CI job
    /// runs on Windows.
    #[cfg(windows)]
    #[test]
    fn a_destination_held_open_elsewhere_fails_naming_it_and_keeps_the_prior_output() {
        use std::os::windows::fs::OpenOptionsExt;
        // winbase.h; required for CreateFileW to open a directory at all.
        const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;

        let root = TestDir::temp();
        let destination = prior_output(&root, "export");

        let (transaction, _) = begin_capturing(&destination);
        stage(transaction.path(), b"new complete");
        let holder = fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(&destination)
            .expect("hold the destination directory open without sharing");
        let error = transaction
            .publish(false)
            .expect_err("a destination held without FILE_SHARE_DELETE cannot be moved aside");
        drop(holder);

        let message = error.to_string();
        for expected in [
            "could not move the prior output".to_owned(),
            destination.display().to_string(),
            "completed export kept at".to_owned(),
        ] {
            assert!(
                message.contains(&expected),
                "missing {expected:?}: {message}"
            );
        }
        assert_eq!(fs::read(destination.join("manifest.json")).unwrap(), PRIOR);
        let kept = staging_entries(root.path());
        assert_eq!(kept.len(), 1);
        assert!(message.contains(&kept[0].display().to_string()));
        assert_eq!(fs::read(kept[0].join(MANIFEST)).unwrap(), b"new complete");
    }

    #[test]
    fn a_failed_leftover_scan_keeps_the_warning_on_one_line() {
        let root = TestDir::temp();
        let missing = root.path().join("missing\nparent\x1b");
        let mut warnings = Vec::new();
        super::report_leftovers(
            &missing.join("export"),
            &missing,
            OsStr::new("export"),
            &mut warnings,
        );
        let message = String::from_utf8(warnings).unwrap();
        assert_eq!(message.lines().count(), 1, "{message:?}");
        assert!(message.contains("missing\\nparent"), "{message:?}");
        assert!(!message.contains('\x1b'), "{message:?}");
    }

    /// A killed export's leftover: a footerless table and no manifest.
    #[test]
    fn a_staging_directory_left_by_a_killed_export_is_reported_and_kept() {
        let root = TestDir::temp();
        let destination = prior_output(&root, "pub2");
        let leftover = root.path().join(".pub2.vrfkit-staging-55396-0");
        fs::create_dir(&leftover).unwrap();
        fs::write(leftover.join("fields.parquet"), b"PAR1 no footer").unwrap();

        let (transaction, warnings) = begin_capturing(&destination);
        assert_eq!(
            warnings.lines().count(),
            1,
            "one line per leftover: {warnings}"
        );
        assert!(
            warnings.contains(&leftover.display().to_string()),
            "the warning must name the leftover: {warnings}"
        );
        assert!(warnings.contains("not an export"), "{warnings}");

        stage(transaction.path(), b"new complete");
        transaction.publish(false).unwrap();
        assert_eq!(
            fs::read(destination.join("manifest.json")).unwrap(),
            b"new complete"
        );
        assert_eq!(
            fs::read(leftover.join("fields.parquet")).unwrap(),
            b"PAR1 no footer",
            "report only: the leftover must be left exactly as it was"
        );
    }

    #[test]
    fn a_prior_output_stranded_between_the_renames_is_reported_not_restored() {
        let root = TestDir::temp();
        let destination = root.path().join("export");
        let stranded = root.path().join(".export.vrfkit-previous-4242-7");
        fs::create_dir(&stranded).unwrap();
        fs::write(stranded.join("manifest.json"), PRIOR).unwrap();

        let (transaction, warnings) = begin_capturing(&destination);
        assert_eq!(
            warnings.lines().count(),
            1,
            "one line per leftover: {warnings}"
        );
        assert!(
            warnings.contains(&stranded.display().to_string()),
            "the warning must name the leftover: {warnings}"
        );
        assert!(
            warnings.contains("does not exist"),
            "a missing destination must be called out: {warnings}"
        );
        assert!(!destination.exists(), "begin must not resurrect a backup");

        stage(transaction.path(), b"new complete");
        transaction.publish(false).unwrap();
        assert_eq!(fs::read(stranded.join("manifest.json")).unwrap(), PRIOR);
    }

    /// Report-only keeps two exports to one destination safe: both publish,
    /// and the last writer wins.
    #[test]
    fn a_concurrent_exports_staging_is_reported_and_left_to_publish() {
        let root = TestDir::temp();
        let destination = root.path().join("export");

        let (first, quiet) = begin_capturing(&destination);
        assert_eq!(quiet, "", "a clean parent has nothing to report");
        let (second, warnings) = begin_capturing(&destination);
        assert!(
            warnings.contains(&first.path().display().to_string()),
            "the second export must see the first's staging: {warnings}"
        );

        stage(first.path(), PRIOR);
        stage(second.path(), b"second");
        first.publish(false).unwrap();
        second.publish(false).unwrap();
        assert_eq!(
            fs::read(destination.join("manifest.json")).unwrap(),
            b"second"
        );
        assert!(staging_entries(root.path()).is_empty());
    }

    #[test]
    fn only_this_destinations_generated_shapes_are_reported() {
        let root = TestDir::temp();
        let destination = root.path().join("export");
        for near_miss in [
            ".exports.vrfkit-staging-1-0",    // a destination this name prefixes
            ".other.vrfkit-previous-1-0",     // another destination
            ".import.vrfkit-staging-1-0",     // another one of the same length
            "export.vrfkit-staging-1-0",      // no leading dot
            ".export.vrfkit-staging-1",       // no nonce
            ".export.vrfkit-staging-1-",      // empty nonce
            ".export.vrfkit-staging--1-0",    // empty pid
            ".export.vrfkit-staging-x-0",     // pid is not a number
            ".export.vrfkit-staging-1-0-2",   // one part too many
            ".export.vrfkit-staging-1-0.bak", // a suffix
            ".export.vrfkit-draft-1-0",       // a kind this module never makes
        ] {
            fs::create_dir(root.path().join(near_miss)).unwrap();
        }
        // The right name on a file: this module only ever makes directories.
        fs::write(root.path().join(".export.vrfkit-staging-2-0"), b"file").unwrap();

        let (_transaction, warnings) = begin_capturing(&destination);
        assert_eq!(warnings, "", "near misses must not be reported");
    }

    #[test]
    fn long_components_leave_room_for_both_kinds_and_the_largest_nonce() {
        let long = "a".repeat(255);
        let other = format!("{}b", &long[..254]);
        for kind in [STAGING, PREVIOUS] {
            let name = generated_name(OsStr::new(&long), kind, u64::MAX);
            assert!(name.len() <= 255, "{}", name.len());
            assert_eq!(generated_kind(&name, OsStr::new(&long)), Some(kind));
            assert_eq!(generated_kind(&name, OsStr::new(&other)), None);
            let legacy = format!(".{}.vrfkit-{kind}-3-5", &long[..216]);
            assert_eq!(
                generated_kind(OsStr::new(&legacy), OsStr::new(&long[..216])),
                Some(kind)
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_full_length_destination_can_stage_replace_and_find_an_interrupted_export() {
        let root = TestDir::temp();
        let long = "a".repeat(255);
        let destination = prior_output(&root, &long);
        let (first, quiet) = begin_capturing(&destination);
        assert!(quiet.is_empty());
        let (second, warnings) = begin_capturing(&destination);
        assert!(
            warnings.contains(&first.path().display().to_string()),
            "{warnings}"
        );
        let other = root.path().join(format!("{}b", &long[..254]));
        let (_third, quiet) = begin_capturing(&other);
        assert!(quiet.is_empty(), "{quiet}");
        stage(second.path(), b"replacement");
        second.publish(false).unwrap();
        assert_eq!(
            fs::read(destination.join(MANIFEST)).unwrap(),
            b"replacement"
        );
        assert!(first.path().exists());
    }

    #[test]
    fn every_generated_name_is_recognised_as_its_own_kind() {
        for kind in [STAGING, PREVIOUS] {
            let name = generated_name(OsStr::new("export"), kind, u64::MAX);
            assert_eq!(generated_kind(&name, OsStr::new("export")), Some(kind));
            assert_eq!(generated_kind(&name, OsStr::new("expor")), None);
            assert_eq!(generated_kind(&name, OsStr::new("exports")), None);
            assert_eq!(generated_kind(&name, OsStr::new("import")), None);
        }
    }

    /// A prior export holding every output name; a table this run does not
    /// rewrite is gone afterwards, not mixed into the new set.
    #[test]
    fn a_successful_publication_replaces_the_directory_as_one_complete_set() {
        let root = TestDir::temp();
        let destination = root.path().join("export");
        fs::create_dir(&destination).unwrap();
        for name in output_names(true) {
            fs::write(destination.join(name), b"old").unwrap();
        }
        fs::write(destination.join(MANIFEST), PRIOR).unwrap();

        let (transaction, warnings) = begin_capturing(&destination);
        assert_eq!(warnings, "", "a prior export is not a leftover");
        stage(transaction.path(), b"new complete");
        let mut warnings = Vec::new();
        transaction
            .publish_with(false, &mut warnings, super::rename, super::sync_directory)
            .unwrap();

        assert_eq!(
            fs::read(destination.join(MANIFEST)).unwrap(),
            b"new complete"
        );
        assert!(!destination.join(CHECKPOINT_TABLES[0]).exists());
        assert_eq!(
            fs::read_dir(root.path()).unwrap().count(),
            1,
            "only the destination remains: no staging and no prior-output backup"
        );
        assert!(
            warnings.is_empty(),
            "{}",
            String::from_utf8_lossy(&warnings)
        );
    }

    #[test]
    fn a_directory_named_like_a_table_is_a_foreign_entry() {
        let root = TestDir::temp();
        let destination = root.path().join("export");
        let impostor = destination.join(CHECKPOINT_TABLES[0]);
        fs::create_dir_all(&impostor).unwrap();
        fs::write(impostor.join("part-0.parquet"), b"someone else's dataset").unwrap();
        fs::write(destination.join(MANIFEST), PRIOR).unwrap();

        let error = OutputTransaction::begin_reporting_to(
            &destination,
            &std::env::current_exe().unwrap(),
            &mut Vec::new(),
        )
        .err()
        .expect("a directory is never export output");
        assert!(
            error.to_string().contains(&format!(
                "1 entry an export does not write ({})",
                CHECKPOINT_TABLES[0]
            )),
            "{error}"
        );
        assert_eq!(
            fs::read(impostor.join("part-0.parquet")).unwrap(),
            b"someone else's dataset"
        );
        assert_eq!(fs::read(destination.join(MANIFEST)).unwrap(), PRIOR);
    }

    #[test]
    fn an_entry_that_appears_during_the_run_keeps_the_prior_output() {
        let root = TestDir::temp();
        let destination = prior_output(&root, "export");

        let (transaction, _) = begin_capturing(&destination);
        stage(transaction.path(), b"new complete");
        fs::write(destination.join("notes.txt"), b"saved mid-run").unwrap();
        let mut warnings = Vec::new();
        transaction
            .publish_with(false, &mut warnings, super::rename, super::sync_directory)
            .unwrap();

        assert_eq!(
            fs::read(destination.join(MANIFEST)).unwrap(),
            b"new complete"
        );
        let kept: Vec<PathBuf> = fs::read_dir(root.path())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path != &destination)
            .collect();
        assert_eq!(kept.len(), 1, "the prior output must survive: {kept:?}");
        assert_eq!(
            generated_kind(kept[0].file_name().unwrap(), OsStr::new("export")),
            Some(PREVIOUS)
        );
        assert_eq!(
            fs::read(kept[0].join("notes.txt")).unwrap(),
            b"saved mid-run"
        );
        let warnings = String::from_utf8(warnings).unwrap();
        assert_eq!(warnings.lines().count(), 1, "{warnings}");
        for expected in [
            "1 entry an export does not write (notes.txt)".to_owned(),
            kept[0].display().to_string(),
        ] {
            assert!(
                warnings.contains(&expected),
                "missing {expected:?}: {warnings}"
            );
        }
    }

    /// A backup kept by the test above holds the user's files: named, and not
    /// advised for deletion like one holding export output only.
    #[test]
    fn a_kept_prior_output_is_reported_with_what_it_holds_besides_export_output() {
        let root = TestDir::temp();
        let destination = root.path().join("export");
        fs::create_dir(&destination).unwrap();
        fs::write(destination.join(MANIFEST), PRIOR).unwrap();
        let kept = root.path().join(".export.vrfkit-previous-4242-7");
        let plain = root.path().join(".export.vrfkit-previous-4242-8");
        for backup in [&kept, &plain] {
            fs::create_dir(backup).unwrap();
            fs::write(backup.join(MANIFEST), PRIOR).unwrap();
        }
        fs::write(kept.join("notes.txt"), b"saved mid-run").unwrap();

        let (_transaction, warnings) = begin_capturing(&destination);
        let lines: Vec<&str> = warnings.lines().collect();
        assert_eq!(lines.len(), 2, "one line per leftover: {warnings}");
        assert!(lines[0].contains(&kept.display().to_string()), "{warnings}");
        assert!(
            lines[0].contains("1 entry an export does not write (notes.txt)"),
            "{warnings}"
        );
        assert!(
            lines[0].contains("move what you need out of it"),
            "{warnings}"
        );
        assert!(
            lines[1].contains(&plain.display().to_string()),
            "{warnings}"
        );
        assert!(
            lines[1].ends_with("delete it once no export to that destination is running"),
            "{warnings}"
        );
        assert_eq!(fs::read(kept.join("notes.txt")).unwrap(), b"saved mid-run");
    }

    /// The list stops after a few names; the count never does.
    #[test]
    fn a_long_list_of_foreign_entries_names_the_first_and_counts_the_rest() {
        let mut names = DirectoryEntries::default();
        names.push(OsString::from("f9"));
        assert_eq!(names.to_string(), "1 entry an export does not write (f9)");
        for index in (0..9).rev() {
            names.push(OsString::from(format!("f{index}")));
        }
        assert_eq!(names.first.len(), 8);
        assert_eq!(
            names.to_string(),
            "10 entries an export does not write (f0, f1, f2, f3, f4, f5, f6, f7, and 2 more)"
        );
    }
}
