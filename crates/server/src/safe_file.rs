//! Race-resistant reads under an authorized root.
//!
//! Canonicalizing a path and then opening it leaves a window: a component can
//! be replaced with a symlink between the check and the open. This walks the
//! already-canonical relative path one component per `openat`, refusing a
//! symlink at every step. The final descriptor must be a regular file. Because
//! it is the descriptor that is read, a later rename of the path cannot change
//! what the caller received.
//!
//! Supported: ordinary files and directories, plus symlinks that were already
//! resolved inside a root before the walk began. Not supported: symlinks that
//! appear during the walk, FIFOs, devices and sockets. A hard link inside the
//! root is an ordinary file; Unix gives a path walk no way to tell where the
//! inode came from. A mount point inside the root is treated as part of it.

use rustix::fs::{Mode, OFlags, openat};
use std::{
    ffi::OsStr,
    fs::File,
    io,
    os::fd::OwnedFd,
    path::{Component, Path},
};

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

/// A root that grants the whole disk is never a containment boundary.
pub fn usable_root(root: &Path) -> bool {
    root.is_absolute() && root != Path::new("/")
}

/// Only plain names. A root, prefix, `.` or `..` would let `openat` leave the
/// directory it was given.
fn names(path: &Path) -> io::Result<Vec<&OsStr>> {
    path.components()
        .map(|component| match component {
            Component::Normal(name) => Ok(name),
            _ => Err(invalid("the path contains a non-plain component")),
        })
        .collect()
}

fn directory(parent: &OwnedFd, name: &OsStr) -> io::Result<OwnedFd> {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    Ok(openat(parent, name, flags, Mode::empty())?)
}

/// Walk from `/` so a symlink swapped into an ancestor of the root cannot
/// move the walk into another tree. The caller passes a canonical root.
fn open_root(root: &Path) -> io::Result<OwnedFd> {
    if !usable_root(root) {
        return Err(invalid("the root is not a usable absolute directory"));
    }
    let relative = root
        .strip_prefix("/")
        .map_err(|_| invalid("the root is not absolute"))?;
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let mut current = rustix::fs::open("/", flags, Mode::empty())?;
    for name in names(relative)? {
        current = directory(&current, name)?;
    }
    Ok(current)
}

/// Open `root/relative` without following a symlink in any component of
/// either part.
pub fn open(root: &Path, relative: &Path) -> io::Result<File> {
    let components = names(relative)?;
    let Some((last, parents)) = components.split_last() else {
        return Err(invalid("the path names the root directory"));
    };
    let mut current = open_root(root)?;
    for name in parents {
        current = directory(&current, name)?;
    }
    // A FIFO opened for reading blocks until a writer appears.
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
    let file = File::from(openat(&current, *last, flags, Mode::empty())?);
    if !file.metadata()?.is_file() {
        return Err(invalid("the path is not a regular file"));
    }
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::symlink};

    #[test]
    fn ordinary_files_and_inside_links_are_readable() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let root = base.join("work");
        fs::create_dir(&root).unwrap();
        fs::create_dir(root.join("sub")).unwrap();
        fs::write(root.join("sub/file"), b"ok").unwrap();
        assert_eq!(
            std::io::read_to_string(open(&root, Path::new("sub/file")).unwrap()).unwrap(),
            "ok"
        );
        symlink(root.join("sub/file"), root.join("link")).unwrap();
        // The caller resolves inside-root links first; the final component may
        // not itself be a symlink.
        assert!(open(&root, Path::new("link")).is_err());
    }

    #[test]
    fn traversal_symlinks_and_special_files_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let root = base.join("work");
        fs::create_dir(&root).unwrap();
        let outside = base.join("outside");
        fs::write(&outside, b"private").unwrap();
        symlink(&outside, root.join("link")).unwrap();
        fs::create_dir(root.join("sub")).unwrap();
        fs::write(root.join("file"), b"inside").unwrap();
        let absolute_inside = root.join("file");
        let absolute_inside = absolute_inside.to_str().unwrap();
        for path in [
            "../outside",
            "link",
            ".",
            "",
            "/etc/hosts",
            absolute_inside,
            "sub/../file",
            "./file",
        ] {
            assert!(open(&root, Path::new(path)).is_err(), "{path}");
        }
        assert!(open(Path::new("/"), Path::new("etc/hosts")).is_err());
        assert!(open(Path::new("relative"), Path::new("file")).is_err());
        let fifo = root.join("fifo");
        let status = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap();
        assert!(status.success());
        assert!(open(&root, Path::new("fifo")).is_err());
    }

    #[test]
    fn a_symlink_in_an_ancestor_of_the_root_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        for (tree, text) in [("real", "real"), ("alt", "alt")] {
            fs::create_dir_all(base.join(tree).join("work")).unwrap();
            fs::write(base.join(tree).join("work/file"), text).unwrap();
        }
        assert!(open(&base.join("real/work"), Path::new("file")).is_ok());
        symlink(base.join("real"), base.join("link")).unwrap();
        // A canonical root never holds a symlink, so meeting one means an
        // ancestor changed after the caller resolved it.
        assert!(open(&base.join("link/work"), Path::new("file")).is_err());
    }
}
