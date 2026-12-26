//! The directory index inside a `.utoc`, which names the chunks: a mount point,
//! then directory, file and string tables. Directories and files are singly
//! linked by index (first child / next sibling, first file / next file), a
//! file's user data is its TOC entry, and `u32::MAX` ends a list or means no name.

use std::collections::HashSet;

use crate::reader::{Cursor, Result, fail};

const NONE: u32 = u32::MAX;

/// Most path bytes one [`DirectoryIndex::files`] walk may build, file paths and
/// the directory prefixes it keeps for children together (256 MiB). Every path
/// repeats its ancestors' names, so a deep chain of long names turns an index
/// of n bytes into on the order of n squared bytes of paths; real containers
/// build tens of MiB.
pub const MAX_PATH_BYTES: usize = 256 * 1024 * 1024;

#[derive(Debug, Clone, Copy)]
struct DirEntry {
    name: u32,
    first_child: u32,
    next_sibling: u32,
    first_file: u32,
}

#[derive(Debug, Clone, Copy)]
struct FileEntry {
    name: u32,
    next_file: u32,
    user_data: u32,
}

#[derive(Debug, Clone)]
pub struct DirectoryIndex {
    mount_point: String,
    dirs: Vec<DirEntry>,
    files: Vec<FileEntry>,
    strings: Vec<String>,
}

pub fn parse_directory_index(bytes: &[u8]) -> Result<DirectoryIndex> {
    let mut c = Cursor::new(bytes, "directory index");
    let mount_point = c.fstring()?;
    let nd = c.count(16)?;
    let mut dirs = Vec::with_capacity(nd);
    for _ in 0..nd {
        dirs.push(DirEntry {
            name: c.u32()?,
            first_child: c.u32()?,
            next_sibling: c.u32()?,
            first_file: c.u32()?,
        });
    }
    let nf = c.count(12)?;
    let mut files = Vec::with_capacity(nf);
    for _ in 0..nf {
        files.push(FileEntry {
            name: c.u32()?,
            next_file: c.u32()?,
            user_data: c.u32()?,
        });
    }
    let ns = c.count(4)?;
    let mut strings = Vec::with_capacity(ns);
    for _ in 0..ns {
        strings.push(c.fstring()?);
    }
    if c.remaining() != 0 {
        return fail(format!(
            "directory index: {} bytes left over after the string table",
            c.remaining()
        ));
    }
    Ok(DirectoryIndex {
        mount_point,
        dirs,
        files,
        strings,
    })
}

impl DirectoryIndex {
    fn name(&self, index: u32) -> Result<&str> {
        match self.strings.get(index as usize) {
            Some(s) => Ok(s.as_str()),
            None => fail(format!(
                "directory index: name {index} out of range ({} strings)",
                self.strings.len()
            )),
        }
    }

    /// Every file as `(mount point + path, TOC entry index)`, in index order.
    ///
    /// Out-of-range links, cycles, repeated table entries and unreachable
    /// files are errors: the listing would otherwise be incomplete or endless.
    pub fn files(&self) -> Result<Vec<(String, u32)>> {
        self.files_within(MAX_PATH_BYTES)
    }

    /// [`Self::files`] with the path-byte budget as a parameter.
    fn files_within(&self, max_path_bytes: usize) -> Result<Vec<(String, u32)>> {
        let mut path_bytes = 0usize;
        let mut spend = |bytes: usize| -> Result<()> {
            path_bytes = path_bytes.saturating_add(bytes);
            if path_bytes > max_path_bytes {
                return fail(format!(
                    "directory index: paths exceed the {max_path_bytes}-byte limit"
                ));
            }
            Ok(())
        };
        let mut out = Vec::with_capacity(self.files.len());
        if self.dirs.is_empty() && self.files.is_empty() {
            return Ok(out);
        }
        spend(self.mount_point.len())?;
        let mut files_seen = HashSet::with_capacity(self.files.len());
        let mut dirs_seen = HashSet::from([0]);
        let mut stack: Vec<(u32, String)> = vec![(0, self.mount_point.clone())];
        while let Some((d, prefix)) = stack.pop() {
            let dir = self.dir(d)?;
            self.push_files(
                dir.first_file,
                &prefix,
                &mut files_seen,
                &mut out,
                &mut spend,
            )?;
            // Children are pushed in reverse so they pop in list order.
            let children = self.child_dirs(dir.first_child, &prefix, &mut dirs_seen, &mut spend)?;
            stack.extend(children.into_iter().rev());
        }
        if out.len() != self.files.len() {
            return fail(format!(
                "directory index: walk reached {} of {} files",
                out.len(),
                self.files.len()
            ));
        }
        Ok(out)
    }

    fn dir(&self, index: u32) -> Result<DirEntry> {
        match self.dirs.get(index as usize) {
            Some(e) => Ok(*e),
            None => fail(format!("directory index: directory {index} out of range")),
        }
    }

    /// Append the file list starting at `f`, charging each path to `spend`.
    fn push_files(
        &self,
        mut f: u32,
        prefix: &str,
        seen: &mut HashSet<u32>,
        out: &mut Vec<(String, u32)>,
        spend: &mut impl FnMut(usize) -> Result<()>,
    ) -> Result<()> {
        while f != NONE {
            let file = match self.files.get(f as usize) {
                Some(e) => *e,
                None => return fail(format!("directory index: file {f} out of range")),
            };
            if !seen.insert(f) {
                return fail(format!("directory index: file {f} visited more than once"));
            }
            let name = self.name(file.name)?;
            spend(prefix.len() + name.len())?;
            out.push((format!("{prefix}{name}"), file.user_data));
            f = file.next_file;
        }
        Ok(())
    }

    /// The sibling list starting at `child` as `(index, prefix)`, in list
    /// order, charging each kept prefix to `spend`.
    fn child_dirs(
        &self,
        mut child: u32,
        prefix: &str,
        seen: &mut HashSet<u32>,
        spend: &mut impl FnMut(usize) -> Result<()>,
    ) -> Result<Vec<(u32, String)>> {
        let mut children = Vec::new();
        while child != NONE {
            if !seen.insert(child) {
                return fail(format!(
                    "directory index: directory {child} visited more than once"
                ));
            }
            let entry = self.dir(child)?;
            if entry.name == NONE {
                return fail(format!(
                    "directory index: child directory {child} has no name"
                ));
            }
            let name = self.name(entry.name)?;
            spend(prefix.len() + name.len() + 1)?;
            children.push((child, format!("{prefix}{name}/")));
            child = entry.next_sibling;
        }
        Ok(children)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn fstring(out: &mut Vec<u8>, s: &str) {
        out.extend_from_slice(&((s.len() + 1) as i32).to_le_bytes());
        out.extend_from_slice(s.as_bytes());
        out.push(0);
    }

    /// Serialize a directory index. `dirs` are `(name, first_child,
    /// next_sibling, first_file)` and `files` are `(name, next_file,
    /// user_data)`, both as raw indices.
    pub fn build_index(
        mount: &str,
        dirs: &[(u32, u32, u32, u32)],
        files: &[(u32, u32, u32)],
        strings: &[&str],
    ) -> Vec<u8> {
        let mut out = Vec::new();
        fstring(&mut out, mount);
        out.extend_from_slice(&(dirs.len() as i32).to_le_bytes());
        for d in dirs {
            for v in [d.0, d.1, d.2, d.3] {
                out.extend_from_slice(&v.to_le_bytes());
            }
        }
        out.extend_from_slice(&(files.len() as i32).to_le_bytes());
        for f in files {
            for v in [f.0, f.1, f.2] {
                out.extend_from_slice(&v.to_le_bytes());
            }
        }
        out.extend_from_slice(&(strings.len() as i32).to_le_bytes());
        for s in strings {
            fstring(&mut out, s);
        }
        out
    }

    /// root/ holds a.uasset; root/Sub/ holds b.uasset and c.umap.
    fn sample() -> Vec<u8> {
        build_index(
            "../../../Game/",
            &[(NONE, 1, NONE, 0), (0, NONE, NONE, 1)],
            &[(1, NONE, 7), (2, 2, 8), (3, NONE, 9)],
            &["Sub", "a.uasset", "b.uasset", "c.umap"],
        )
    }

    /// A chain of directories, each named by one `len`-byte string, ending in
    /// one file: path length grows with depth, so total path bytes grow with
    /// its square.
    fn chain(depth: u32, len: usize) -> Vec<u8> {
        let dirs: Vec<(u32, u32, u32, u32)> = (0..depth)
            .map(|d| {
                let name = if d == 0 { NONE } else { 0 };
                let child = if d + 1 < depth { d + 1 } else { NONE };
                let file = if d + 1 == depth { 0 } else { NONE };
                (name, child, NONE, file)
            })
            .collect();
        let long = "d".repeat(len);
        build_index("/", &dirs, &[(1, NONE, 0)], &[&long, "f"])
    }

    #[test]
    fn mounting_the_root_spends_the_path_budget_even_without_children() {
        let bytes = build_index("/a/", &[(NONE, NONE, NONE, NONE)], &[], &[]);
        let idx = parse_directory_index(&bytes).unwrap();
        assert_eq!(idx.files_within(3).unwrap(), []);
        assert!(idx.files_within(2).is_err());
    }

    #[test]
    fn one_empty_directory_cannot_occupy_two_places_in_the_tree() {
        // The shape has five visits for five slots, but slot 3 is reached
        // through both 1 and 2 while slot 4 is unreachable.
        let dirs = [
            (NONE, 1, NONE, NONE),
            (0, 3, 2, NONE),
            (1, 3, NONE, NONE),
            (2, NONE, NONE, NONE),
            (2, NONE, NONE, NONE),
        ];
        let bytes = build_index("/", &dirs, &[], &["A", "B", "C"]);
        assert!(parse_directory_index(&bytes).unwrap().files().is_err());
    }

    #[test]
    fn a_deep_chain_of_long_names_is_cut_off_at_the_path_byte_limit() {
        let idx = parse_directory_index(&chain(50, 1000)).unwrap();
        // About 1.3 MB of prefixes and paths, quadratic in the 50 KB index.
        let err = idx.files_within(100_000).unwrap_err();
        assert!(err.0.contains("100000-byte limit"), "{err}");
        let files = idx.files_within(10_000_000).unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].0.len(), 1 + 49 * 1001 + 1);
    }

    #[test]
    fn the_production_limit_admits_a_realistic_walk() {
        const _: () = assert!(MAX_PATH_BYTES == 256 * 1024 * 1024);
        let idx = parse_directory_index(&sample()).unwrap();
        assert_eq!(idx.files().unwrap().len(), 3);
    }

    #[test]
    fn the_walk_yields_every_file_with_its_toc_entry() {
        let idx = parse_directory_index(&sample()).unwrap();
        assert_eq!(
            idx.files().unwrap(),
            [
                ("../../../Game/a.uasset".to_owned(), 7),
                ("../../../Game/Sub/b.uasset".to_owned(), 8),
                ("../../../Game/Sub/c.umap".to_owned(), 9),
            ]
        );
    }

    #[test]
    fn trailing_bytes_are_an_error() {
        let mut bytes = sample();
        bytes.push(0);
        assert!(parse_directory_index(&bytes).is_err());
    }

    #[test]
    fn a_file_cycle_is_an_error_not_an_endless_walk() {
        let bytes = build_index(
            "/",
            &[(NONE, NONE, NONE, 0)],
            &[(0, 1, 0), (0, 0, 1)],
            &["x"],
        );
        let idx = parse_directory_index(&bytes).unwrap();
        assert!(idx.files().is_err());
    }

    #[test]
    fn an_out_of_range_link_is_an_error() {
        let bytes = build_index("/", &[(NONE, NONE, NONE, 5)], &[(0, NONE, 0)], &["x"]);
        let idx = parse_directory_index(&bytes).unwrap();
        assert!(idx.files().is_err());
    }

    #[test]
    fn an_unreachable_file_is_reported() {
        // Two files, but the directory only links the first.
        let bytes = build_index(
            "/",
            &[(NONE, NONE, NONE, 0)],
            &[(0, NONE, 0), (0, NONE, 1)],
            &["x"],
        );
        let idx = parse_directory_index(&bytes).unwrap();
        assert!(idx.files().unwrap_err().0.contains("1 of 2"));
    }

    #[test]
    fn duplicate_file_visits_cannot_balance_an_unreachable_file() {
        // Given the recorded two-directory shape with both naming file 0.
        let bytes = build_index(
            "/",
            &[(NONE, 1, NONE, 0), (0, NONE, NONE, 0)],
            &[(1, NONE, 0), (2, NONE, 1)],
            &["Sub", "a.uasset", "b.uasset"],
        );
        let idx = parse_directory_index(&bytes).unwrap();
        // When walking the listing.
        let result = idx.files();
        // Then visiting file 0 twice cannot conceal unreachable file 1.
        assert!(result.is_err(), "{result:?}");
    }

    #[test]
    fn distinct_file_entries_can_share_a_name_and_toc_entry() {
        // Given distinct file identities with identical names and user data.
        let bytes = build_index(
            "/",
            &[(NONE, 1, NONE, 0), (0, NONE, NONE, 1)],
            &[(1, NONE, 7), (1, NONE, 7)],
            &["Sub", "a.uasset"],
        );
        let idx = parse_directory_index(&bytes).unwrap();
        // When walking the complete listing.
        let files = idx.files().unwrap();
        // Then identity is the file-table index, not its name or TOC entry.
        assert_eq!(
            files,
            [("/a.uasset".to_owned(), 7), ("/Sub/a.uasset".to_owned(), 7)]
        );
    }

    #[test]
    fn directory_and_sibling_cycles_are_rejected() {
        // Given a child cycle or a sibling cycle, without any file entries.
        for dirs in [
            [(NONE, 1, NONE, NONE), (0, 1, NONE, NONE)],
            [(NONE, 1, NONE, NONE), (0, NONE, 1, NONE)],
        ] {
            let bytes = build_index("/", &dirs, &[], &["Sub"]);
            let idx = parse_directory_index(&bytes).unwrap();
            // When walking either directory graph.
            let result = idx.files();
            // Then traversal terminates with an error.
            assert!(result.is_err());
        }
    }

    #[test]
    fn files_without_any_directory_are_unreachable() {
        // Given a file table with no directory from which to reach it.
        let bytes = build_index("/", &[], &[(0, NONE, 0)], &["a.uasset"]);
        let idx = parse_directory_index(&bytes).unwrap();
        // When walking the listing.
        let result = idx.files();
        // Then the nonempty file table cannot produce a complete empty listing.
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert!(err.0.contains("directory 0 out of range"), "{err}");
    }

    #[test]
    fn empty_directory_and_file_tables_have_an_empty_listing() {
        // Given a genuinely empty index.
        let bytes = build_index("/", &[], &[], &[]);
        let idx = parse_directory_index(&bytes).unwrap();
        // When walking the listing.
        let files = idx.files().unwrap();
        // Then an empty listing is complete.
        assert!(files.is_empty());
    }
}
