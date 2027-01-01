#![forbid(unsafe_code)]

//! Stage and rename within one parent. Validate the original directory, the
//! actual directory moved aside, and the staged writers' file identities.
//! No directory handles or iterators live across a rename.

mod inventory;
mod siblings;
#[cfg(test)]
mod tests;

use super::{CommandError, ExportRequest};
use crate::command::{at, parent};
pub(super) use inventory::Sink;
use inventory::{Identity, Inventory, Writers, changed, direct, exists, invalid};
use siblings::warn;
use std::fs;
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};
use vrf_export::{CHECKPOINT_TABLES, ExportError, MANIFEST, Manifest};

struct Prior {
    id: Identity,
    contents: Inventory,
}

impl Prior {
    fn inspect(dir: &Path, input: &Path) -> io::Result<Option<Self>> {
        if !exists(dir)? {
            return Ok(None);
        }
        if !dir.is_dir() {
            return Err(invalid(format!(
                "export destination exists but is not a directory: {}",
                dir.display()
            )));
        }
        let id = Identity::directory(dir)?;
        let contents = Inventory::read(dir).map_err(|e| io::Error::new(e.kind(), format!(
            "could not list export destination {} to check that it holds only export output: {e}",
            dir.display()
        )))?;
        contents.check_foreign(dir)?;
        let resolved = fs::canonicalize(dir).map_err(|e| at(dir, e))?;
        let source = fs::canonicalize(input).map_err(|e| at(input, e))?;
        if source.starts_with(&resolved) {
            return Err(invalid(format!(
                "export destination {} contains the input replay {}; choose a different output directory",
                dir.display(),
                input.display()
            )));
        }
        contents.check_manifest(dir)?;
        #[cfg(windows)]
        contents.check_aliases(dir, input)?;
        Ok(Some(Self { id, contents }))
    }

    fn verify(&self, path: &Path) -> io::Result<()> {
        self.id.verify(path)?;
        let actual = Inventory::read(path)?;
        actual.check_foreign(path)?;
        actual.check_manifest(path)?;
        if actual != self.contents {
            return Err(changed(path));
        }
        Ok(())
    }
}

pub(super) struct Transaction {
    dest: PathBuf,
    parent_id: Identity,
    prior: Option<Prior>,
    stage: PathBuf,
    stage_id: Identity,
    writers: Writers,
    cleanup: bool,
}

impl Transaction {
    pub fn begin(destination: &Path, input: &Path, err: &mut dyn Write) -> io::Result<Self> {
        let dest: PathBuf = destination.components().collect();
        let name = dest.file_name().ok_or_else(|| {
            invalid(format!(
                "export destination {} does not end in a directory name: `.`, `..` and \
             filesystem roots are refused because the export is staged in a sibling \
             named after the last path component and renamed into place; name the \
             directory itself or a new subdirectory (e.g. --out export)",
                destination.display()
            ))
        })?;
        // Inspect the original components. Collecting them into a PathBuf
        // can discard the parent when a later component looks like a drive.
        direct(destination)?;
        let containing = parent(&dest);
        fs::create_dir_all(containing).map_err(|e| at(containing, e))?;
        direct(&dest)?;
        let parent_id = Identity::directory(containing)?;
        #[cfg(unix)]
        let dest = siblings::anchor(containing, parent_id)?.join(name);
        let prior = Prior::inspect(&dest, input)?;
        siblings::scan(&dest, name, prior.is_none(), err);
        parent_id.verify(parent(&dest))?;
        let stage = siblings::stage(&dest, name, prior.is_some()).map_err(|e| {
            io::Error::new(
                e.kind(),
                format!(
                    "export destination {}: could not create its staging directory: {e}",
                    dest.display()
                ),
            )
        })?;
        let stage_id = Identity::directory(&stage)?;
        Ok(Self {
            dest,
            parent_id,
            prior,
            stage,
            stage_id,
            writers: Writers::default(),
            cleanup: true,
        })
    }

    #[cfg(test)]
    fn path(&self) -> &Path {
        &self.stage
    }

    pub fn check_stage(&self) -> io::Result<()> {
        direct(parent(&self.dest))?;
        self.parent_id.verify(parent(&self.dest))?;
        self.stage_id.verify(&self.stage)
    }

    pub fn table(&mut self, name: &'static str) -> Result<Sink, ExportError> {
        self.writers
            .create(&self.stage, name)
            .map_err(|e| at(Path::new(name), e).into())
    }

    pub fn manifest(&mut self, doc: &Manifest<'_>) -> io::Result<()> {
        self.check_stage()?;
        let mut write = || {
            let file = self.writers.create(&self.stage, MANIFEST)?;
            let mut out = io::BufWriter::with_capacity(64 << 10, file);
            doc.write_json(&mut out)?;
            out.flush()
        };
        write().map_err(|e| at(&self.stage.join(MANIFEST), e))
    }

    pub fn dropped_tables(&self, with_checkpoints: bool) -> Vec<PathBuf> {
        let Some(old) = &self.prior else {
            return Vec::new();
        };
        CHECKPOINT_TABLES
            .into_iter()
            .filter(|name| !with_checkpoints && old.contents.contains(name))
            .map(|name| self.dest.join(name))
            .collect()
    }

    fn cleanup(&mut self) -> io::Result<()> {
        if !std::mem::take(&mut self.cleanup) {
            return Ok(());
        }
        self.check_stage()?;
        // A cancelled install may already have copied a read-only mode
        // from the prior output. Restore private access only on our own
        // unpublished staging directory, never on the restored output.
        #[cfg(unix)]
        if self.prior.is_some() {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&self.stage, fs::Permissions::from_mode(0o700))?;
        }
        let files = Inventory::read(&self.stage)?;
        self.writers.verify(&files, &self.stage)?;
        files.remove(&self.stage)
    }

    pub fn discard(&mut self, err: &mut dyn Write) {
        if let Err(error) = self.cleanup() {
            warn(
                err,
                format!(
                    "unpublished staging directory {} could not be removed: {error}; \
                 check the contents once no export to {} is running",
                    self.stage.display(),
                    self.dest.display()
                ),
            );
        }
    }

    pub fn commit(
        self,
        request: ExportRequest<'_>,
        err: &mut dyn Write,
    ) -> Result<Option<PathBuf>, CommandError> {
        self.commit_with(request, err, move_dir, sync_dir)
    }

    fn commit_with(
        mut self,
        request: ExportRequest<'_>,
        err: &mut dyn Write,
        mut rename: impl FnMut(&Path, &Path) -> io::Result<()>,
        mut sync: impl FnMut(&Path) -> io::Result<()>,
    ) -> Result<Option<PathBuf>, CommandError> {
        if let Err(error) = request.check() {
            self.discard(err);
            return Err(error);
        }
        // Once complete, preserve the staging copy on a publication error.
        self.cleanup = false;
        let published = self.install(request, &mut rename, &mut sync);
        match published {
            Ok(Some(backup)) => Ok(self.release_backup(backup, err, &mut sync)),
            Ok(None) => Ok(None),
            Err(CommandError::Io(error)) if exists(&self.stage).unwrap_or(true) => {
                Err(io::Error::new(
                    error.kind(),
                    format!("{error}; completed export kept at {}", self.stage.display()),
                )
                .into())
            }
            Err(error) => {
                // A late cancellation still discards the newly built tables.
                if matches!(error, CommandError::Usage(_)) {
                    self.cleanup = true;
                    self.discard(err);
                }
                Err(error)
            }
        }
    }

    fn install(
        &self,
        request: ExportRequest<'_>,
        rename: &mut impl FnMut(&Path, &Path) -> io::Result<()>,
        sync: &mut impl FnMut(&Path) -> io::Result<()>,
    ) -> Result<Option<PathBuf>, CommandError> {
        let dir = parent(&self.dest);
        self.check_stage()?;
        let staged = Inventory::read(&self.stage)?;
        staged
            .check_complete(request.checkpoints)
            .map_err(|e| at(&self.stage, e))?;
        self.writers.verify(&staged, &self.stage)?;
        direct(&self.dest)?;
        if let Some(old) = &self.prior {
            old.verify(&self.dest)?;
            #[cfg(unix)]
            fs::set_permissions(&self.stage, fs::symlink_metadata(&self.dest)?.permissions())
                .map_err(|e| at(&self.stage, e))?;
        } else if exists(&self.dest)? {
            return Err(changed(&self.dest).into());
        }
        sync(&self.stage)?;
        sync(dir)?;
        request.check()?;

        let backup = if let Some(old) = &self.prior {
            let path = siblings::backup(&self.dest)?;
            self.parent_id.verify(dir)?;
            old.id.verify(&self.dest)?;
            rename(&self.dest, &path).map_err(|e| {
                io::Error::new(
                    e.kind(),
                    format!(
                        "publish: could not move the prior output {} aside to {}: {e}",
                        self.dest.display(),
                        path.display()
                    ),
                )
            })?;
            Some(path)
        } else {
            None
        };

        let mut publish = || -> Result<(), CommandError> {
            if let (Some(old), Some(aside)) = (&self.prior, &backup) {
                sync(dir)?;
                old.verify(aside)?;
            }
            self.check_stage()?;
            if exists(&self.dest)? {
                return Err(changed(&self.dest).into());
            }
            if Inventory::read(&self.stage)? != staged {
                return Err(changed(&self.stage).into());
            }
            request.check()?;
            rename(&self.stage, &self.dest)?;
            Ok(())
        };
        if let Err(cause) = publish() {
            let restored = self.restore(backup.as_deref(), rename, sync);
            if matches!(cause, CommandError::Usage(_)) && restored.is_ok() {
                return Err(cause);
            }
            let kind = match &cause {
                CommandError::Io(e) => e.kind(),
                _ => ErrorKind::Other,
            };
            let outcome = restored.unwrap_or_else(|e| e);
            let reason = match cause {
                CommandError::Io(e) => e.to_string(),
                e => e.to_string(),
            };
            return Err(io::Error::new(
                kind,
                format!(
                    "publish: could not move the staged export {} to {}: {reason}; {outcome}",
                    self.stage.display(),
                    self.dest.display()
                ),
            )
            .into());
        }
        // The new directory is visible. A durability failure here must leave
        // both copies available, with no attempt to delete the old one.
        sync(dir).map_err(|e| {
            let kept = backup.as_ref().map_or_else(String::new, |p| {
                format!("; prior output kept at {}", p.display())
            });
            io::Error::new(
                e.kind(),
                format!(
                    "published {} but could not sync its parent: {e}{kept}",
                    self.dest.display()
                ),
            )
        })?;
        Ok(backup)
    }

    fn restore(
        &self,
        backup: Option<&Path>,
        rename: &mut impl FnMut(&Path, &Path) -> io::Result<()>,
        sync: &mut impl FnMut(&Path) -> io::Result<()>,
    ) -> Result<String, String> {
        let (Some(old), Some(path)) = (&self.prior, backup) else {
            return Ok("no prior output".into());
        };
        // Restore the directory that we moved, even if its contents changed.
        // Never install a different directory or link left at the backup name.
        old.id.verify(path).map_err(|e| {
            format!(
                "the prior output could not be identified at {} ({e}); check the backup location",
                path.display()
            )
        })?;
        let mut attempt = || {
            self.parent_id.verify(parent(&self.dest))?;
            if exists(&self.dest)? {
                return Err(changed(&self.dest));
            }
            rename(path, &self.dest)
        };
        attempt().map_err(|e| {
            format!(
                "the prior output could not be moved back ({e}) and remains at {}",
                path.display()
            )
        })?;
        let restored = format!("the prior output was restored to {}", self.dest.display());
        sync(parent(&self.dest)).map_err(|e| format!("{restored} but could not be synced: {e}"))?;
        Ok(restored)
    }

    fn release_backup(
        &self,
        backup: PathBuf,
        err: &mut dyn Write,
        sync: &mut impl FnMut(&Path) -> io::Result<()>,
    ) -> Option<PathBuf> {
        let old = self.prior.as_ref()?;
        let remove = || {
            self.parent_id.verify(parent(&self.dest))?;
            old.verify(&backup)?;
            old.contents.remove(&backup)
        };
        if let Err(e) = remove() {
            warn(
                err,
                format!(
                    "export published, but prior-output backup {} could not be removed: {e}",
                    backup.display()
                ),
            );
            return Some(backup);
        }
        if let Err(e) = sync(parent(&self.dest)) {
            warn(
                err,
                format!("export published, but backup removal could not be synced: {e}"),
            );
        }
        None
    }
}

impl Drop for Transaction {
    fn drop(&mut self) {
        let _ = self.cleanup();
    }
}

fn sync_dir(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    fs::File::open(path)
        .and_then(|dir| dir.sync_all())
        .map_err(|e| at(path, e))?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

fn move_dir(from: &Path, to: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        retry_move(|| fs::rename(from, to), std::thread::sleep)
    }
    #[cfg(not(windows))]
    {
        fs::rename(from, to)
    }
}

#[cfg(any(windows, test))]
fn retry_move(
    mut attempt: impl FnMut() -> io::Result<()>,
    mut wait: impl FnMut(std::time::Duration),
) -> io::Result<()> {
    // An indexer can briefly hold a handle without FILE_SHARE_DELETE.
    for delay in [10, 20, 40, 80, 160, 320] {
        match attempt() {
            Err(e)
                if matches!(
                    e.kind(),
                    ErrorKind::PermissionDenied | ErrorKind::AlreadyExists
                ) || matches!(e.raw_os_error(), Some(32 | 33)) =>
            {
                wait(std::time::Duration::from_millis(delay));
            }
            outcome => return outcome,
        }
    }
    attempt()
}
