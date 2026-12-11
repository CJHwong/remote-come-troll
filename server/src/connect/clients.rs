//! Approvals are empty files named by the public key. All writes use the checked directory descriptor.
use std::{
    collections::HashSet,
    fs::{DirBuilder, File, OpenOptions},
    io,
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

pub(super) fn valid(key: &str) -> bool {
    key.strip_prefix("nodekey:").is_some_and(|s| {
        s.len() == 64
            && s.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

pub(super) struct Clients {
    dir: PathBuf,
    configured: Vec<String>,
}
impl Clients {
    pub(super) fn new(key: &Path, configured: &[String]) -> Self {
        let mut dir = key.as_os_str().to_owned();
        dir.push(".clients");
        Self {
            dir: dir.into(),
            configured: configured.to_owned(),
        }
    }

    fn open(&self, create: bool) -> Result<Option<File>, String> {
        if create {
            match DirBuilder::new().mode(0o700).create(&self.dir) {
                Ok(()) => (),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
                Err(e) => return Err(e.to_string()),
            }
        }
        let directory = match OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(&self.dir)
        {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.to_string()),
        };
        let meta = directory.metadata().map_err(|e| e.to_string())?;
        if meta.uid() != unsafe { libc::getuid() } || meta.mode() & 0o077 != 0 {
            return Err("The paired device directory must be owner-only.".into());
        }
        Ok(Some(directory))
    }

    pub(super) fn keys(&self) -> Result<Vec<String>, String> {
        let mut keys = self.configured.clone();
        if let Some(dir) = self.open(false)? {
            let mut paired = Vec::new();
            // Enumerate the opened directory, even if its path is concurrently replaced.
            for entry in
                rustix::fs::Dir::new(dir).map_err(|_| "Could not read the paired device list.")?
            {
                let entry = entry.map_err(|_| "Could not read the paired device list.")?;
                let name = entry.file_name().to_string_lossy();
                if name != "." && name != ".." {
                    paired.push(format!("nodekey:{name}"));
                }
            }
            paired.sort();
            keys.extend(paired);
        }
        if keys.iter().any(|s| !valid(s)) {
            return Err(
                "connect.allow and paired devices must contain client node public keys".into(),
            );
        }
        let mut seen = HashSet::new();
        keys.retain(|k| seen.insert(k.clone()));
        Ok(keys)
    }

    pub(super) fn save(&self, key: &str) -> Result<(), String> {
        if !valid(key) {
            return Err("Invalid client node public key.".into());
        }
        let dir = self
            .open(true)?
            .ok_or("The paired device directory disappeared.")?;
        use rustix::fs::{Mode, OFlags, openat};
        match openat(
            dir,
            &key[8..],
            OFlags::CREATE | OFlags::EXCL | OFlags::WRONLY | OFlags::CLOEXEC,
            Mode::RUSR | Mode::WUSR,
        ) {
            Ok(_) => Ok(()),
            Err(rustix::io::Errno::EXIST) => Ok(()),
            Err(e) => Err(e.to_string()),
        }
    }
}
