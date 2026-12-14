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
use std::{ffi::OsStr, fs::File, io, os::fd::OwnedFd, path::Path};

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

/// Open `root/relative` without following a symlink in any component.
pub fn open(root: &Path, relative: &Path) -> io::Result<File> {
    let root = rustix::fs::open(
        root,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    let components: Vec<&OsStr> = relative
        .components()
        .map(|component| component.as_os_str())
        .collect();
    if components.is_empty() {
        return Err(invalid("the path names the root directory"));
    }
    let mut current: OwnedFd = root;
    for (index, name) in components.iter().enumerate() {
        if *name == "." || *name == ".." {
            return Err(invalid("the path contains a traversal component"));
        }
        let last = index + 1 == components.len();
        let mut flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        flags |= if last {
            // A FIFO opened for reading blocks until a writer appears.
            OFlags::NONBLOCK
        } else {
            OFlags::DIRECTORY
        };
        current = openat(&current, *name, flags, Mode::empty())?;
    }
    let file = File::from(current);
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
        let root = dir.path().join("work");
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
        let root = dir.path().join("work");
        fs::create_dir(&root).unwrap();
        let outside = dir.path().join("outside");
        fs::write(&outside, b"private").unwrap();
        symlink(&outside, root.join("link")).unwrap();
        for path in ["../outside", "link", ".", ""] {
            assert!(open(&root, Path::new(path)).is_err(), "{path}");
        }
        let fifo = root.join("fifo");
        let status = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap();
        assert!(status.success());
        assert!(open(&root, Path::new("fifo")).is_err());
    }
}
