//! Recursive directory walks that end however symlinks are laid out.

use crate::collections::HashSet;
use std::path::Path;

/// The directories a recursive walk has entered, by filesystem identity, so it
/// enters none twice by the same kind of route.
///
/// A walk following symlinks (and Windows junctions) into directories otherwise
/// need not end: a link to an ancestor nests forever, and two such links in one
/// directory double the walk at every level. The path-length and link-depth
/// limits that stop a single path don't help, since they allow 2^40 of them.
///
/// A directory reached along real directories only is entered unless such a
/// route entered it already (a bind mount of an ancestor); one reached through a
/// link is entered unless any route did, or it is above the walk's root. Each
/// directory is walked at most twice that way — along real directories, and
/// through a link — and a library linked into the workspace that's also there
/// for real is still walked at its real path, which the scan prefers among a
/// file's aliases.
#[derive(Default)]
pub struct DirWalk {
    real: HashSet<file_id::FileId>,
    any: HashSet<file_id::FileId>,
}

impl DirWalk {
    /// A walk of `root`, which counts the folders above it as entered: a link to
    /// one of them would walk `root` again, and everything beside it.
    pub fn below(root: &Path) -> DirWalk {
        let mut walk = DirWalk::default();
        walk.any.extend(root.ancestors().skip(1).filter_map(identity));
        walk
    }

    /// Whether to enter `dir`, recording that it was. `via_link` when the walk
    /// reached it through a link: `dir` itself, or a directory above it. A
    /// directory whose identity can't be read is entered along real directories
    /// only.
    pub fn enter(&mut self, dir: &Path, via_link: bool) -> bool {
        let Some(id) = identity(dir) else { return !via_link };
        let first = self.any.insert(id);
        if via_link { first } else { self.real.insert(id) }
    }
}

/// A directory's filesystem identity, following links: `(device, inode)` on
/// Unix, the volume serial and file index on Windows.
#[cfg(any(unix, windows))]
fn identity(dir: &Path) -> Option<file_id::FileId> {
    file_id::get_file_id(dir).ok()
}

#[cfg(not(any(unix, windows)))]
fn identity(_dir: &Path) -> Option<file_id::FileId> {
    None
}

/// Whether a directory entry is itself a link (a symlink, or a Windows junction),
/// read without following it.
pub fn is_link(entry: &std::fs::DirEntry) -> bool {
    entry.file_type().is_ok_and(|kind| kind.is_symlink())
}
