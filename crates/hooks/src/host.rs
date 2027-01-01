//! The name of this machine in event files and rows.
//!
//! macOS can take a new name from the network when no fixed one is set. Every rule about local
//! and remote rows compares names, so the first name is saved and then kept. Each machine has its
//! own file, because a cloned disk or a shared home folder holds the state of another machine too.
use std::{
    ffi::CStr,
    fs::{self, DirBuilder, OpenOptions},
    io::{self, Read, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::Path,
    sync::atomic::{AtomicU32, Ordering},
};

const FOLDER: &str = "host-names";
/// The longest host name in DNS.
const LONGEST: usize = 253;

/// The name that the system reports now.
pub fn live() -> io::Result<String> {
    let mut buffer = [0; 256];
    // SAFETY: buffer is writable, and the last byte stays zero.
    if unsafe { libc::gethostname(buffer.as_mut_ptr(), buffer.len() - 1) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the buffer ends in a zero, also when the name fills it.
    let full = unsafe { CStr::from_ptr(buffer.as_ptr()) }
        .to_str()
        .map_err(io::Error::other)?;
    let name = full.strip_suffix(".local").unwrap_or(full);
    if name.is_empty() || name.contains('/') {
        return Err(io::Error::other("invalid local hostname"));
    }
    Ok(name.to_owned())
}

/// The saved name of this machine in the state folder `root`, or the live one. It never writes.
pub fn read(root: &Path) -> io::Result<String> {
    read_as(root, machine().as_deref(), live)
}

/// The same as `read`, but it saves the live name first when this machine has no saved name.
pub fn fix(root: &Path) -> io::Result<String> {
    fix_as(root, machine().as_deref(), live)
}

type Live = fn() -> io::Result<String>;

fn read_as(root: &Path, machine: Option<&str>, live: Live) -> io::Result<String> {
    match machine.and_then(|machine| saved(root, machine)) {
        Some(name) => Ok(name),
        None => live(),
    }
}

fn fix_as(root: &Path, machine: Option<&str>, live: Live) -> io::Result<String> {
    let Some(machine) = machine else {
        return live();
    };
    if let Some(name) = saved(root, machine) {
        return Ok(name);
    }
    let name = live()?;
    // A folder that takes no file must not lose the event, so the live name still counts.
    if valid(&name).is_none() || save(root, machine, &name).is_err() {
        return Ok(name);
    }
    // Another process can have saved its name first. Then that one counts.
    Ok(saved(root, machine).unwrap_or(name))
}

/// A name that is safe in a file name, in a shell and in a remote lookup.
fn valid(text: &str) -> Option<&str> {
    let text = text.trim();
    let name = text.strip_suffix(".local").unwrap_or(text);
    let plain = |byte: u8| byte.is_ascii_alphanumeric() || b"._-".contains(&byte);
    (name.len() <= LONGEST
        && name.starts_with(|first: char| first.is_ascii_alphanumeric())
        && name.bytes().all(plain))
    .then_some(name)
}

fn saved(root: &Path, machine: &str) -> Option<String> {
    let folder = root.join(FOLDER);
    if !fs::symlink_metadata(&folder).ok()?.is_dir() {
        return None;
    }
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(folder.join(machine))
        .ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut text = String::new();
    file.take(512).read_to_string(&mut text).ok()?;
    valid(&text).map(str::to_owned)
}

fn save(root: &Path, machine: &str, name: &str) -> io::Result<()> {
    static DRAFTS: AtomicU32 = AtomicU32::new(0);
    let folder = root.join(FOLDER);
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&folder)?;
    if !fs::symlink_metadata(&folder)?.is_dir() {
        return Err(io::Error::other("host names need a real folder"));
    }
    let number = DRAFTS.fetch_add(1, Ordering::Relaxed);
    let draft = folder.join(format!(".{machine}.{}.{number}", std::process::id()));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&draft)?;
    // A link appears with its whole content and never replaces a name that is already there.
    let linked = writeln!(file, "{name}")
        .and_then(|()| file.sync_data())
        .and_then(|()| fs::hard_link(&draft, folder.join(machine)));
    fs::remove_file(&draft)?;
    match linked {
        Err(error) if error.kind() != io::ErrorKind::AlreadyExists => Err(error),
        _ => Ok(()),
    }
}

/// An identity of the hardware or the installation that a network cannot change.
#[cfg(target_os = "macos")]
fn machine() -> Option<String> {
    let mut id = [0_u8; 16];
    let wait = libc::timespec {
        tv_sec: 1,
        tv_nsec: 0,
    };
    // SAFETY: id has the 16 bytes of a uuid_t, and both pointers are valid for the call.
    if unsafe { libc::gethostuuid(id.as_mut_ptr(), &wait) } != 0 {
        return None;
    }
    Some(id.iter().map(|byte| format!("{byte:02x}")).collect())
}

#[cfg(not(target_os = "macos"))]
fn machine() -> Option<String> {
    let text = fs::read_to_string("/etc/machine-id").ok()?;
    let id = text.trim();
    (id.len() == 32 && id.bytes().all(|byte| byte.is_ascii_hexdigit())).then(|| id.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};

    fn first() -> io::Result<String> {
        Ok("My-Mac".into())
    }
    fn network() -> io::Result<String> {
        Ok("dhcp-10-0-0-7.example.org".into())
    }
    fn fixed(root: &Path, machine: &str, live: Live) -> String {
        fix_as(root, Some(machine), live).unwrap()
    }

    #[test]
    fn a_new_name_from_the_network_keeps_the_saved_one() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().join("state");
        assert_eq!(read_as(&root, Some("a"), first).unwrap(), "My-Mac");
        assert!(!root.exists(), "a reader never writes");
        assert_eq!(fixed(&root, "a", first), "My-Mac");
        assert_eq!(fixed(&root, "a", network), "My-Mac");
        assert_eq!(read_as(&root, Some("a"), network).unwrap(), "My-Mac");
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&root.join(FOLDER)), 0o700);
        assert_eq!(mode(&root.join(FOLDER).join("a")), 0o600);
        assert_eq!(
            fs::read_dir(root.join(FOLDER)).unwrap().count(),
            1,
            "no draft stays"
        );
    }

    #[test]
    fn two_machines_in_one_folder_keep_their_own_names() {
        let root = tempfile::tempdir().unwrap();
        assert_eq!(fixed(root.path(), "a", first), "My-Mac");
        assert_eq!(fixed(root.path(), "b", network), network().unwrap());
        assert_eq!(fixed(root.path(), "a", network), "My-Mac");
        assert_eq!(
            fix_as(root.path(), None, network).unwrap(),
            network().unwrap(),
            "no machine id"
        );
    }

    #[test]
    fn processes_that_start_together_agree_on_one_name() {
        let root = tempfile::tempdir().unwrap();
        let start = std::sync::Barrier::new(16);
        let names = std::thread::scope(|scope| {
            let workers: Vec<_> = (0..16)
                .map(|number| {
                    let (root, start) = (root.path(), &start);
                    scope.spawn(move || {
                        start.wait();
                        fixed(root, "a", if number % 2 == 0 { first } else { network })
                    })
                })
                .collect();
            workers
                .into_iter()
                .map(|worker| worker.join().unwrap())
                .collect::<std::collections::BTreeSet<_>>()
        });
        assert_eq!(names.len(), 1, "{names:?}");
    }

    #[test]
    fn a_damaged_or_foreign_file_means_the_live_name() {
        let root = tempfile::tempdir().unwrap();
        fixed(root.path(), "a", first);
        let file = root.path().join(FOLDER).join("a");
        for text in ["", "\n", "../outside", "one\ntwo", "two words", ".local"] {
            fs::write(&file, text).unwrap();
            assert_eq!(
                fixed(root.path(), "a", network),
                network().unwrap(),
                "{text:?}"
            );
            assert_eq!(fs::read_to_string(&file).unwrap(), text, "left as it is");
        }
        fs::write(&file, "Chosen.local\n").unwrap();
        assert_eq!(fixed(root.path(), "a", network), "Chosen");
        let other = root.path().join("other");
        fs::write(&other, "Elsewhere\n").unwrap();
        fs::remove_file(&file).unwrap();
        symlink(&other, &file).unwrap();
        assert_eq!(fixed(root.path(), "a", network), network().unwrap());
    }

    #[test]
    fn a_folder_that_takes_no_file_still_gives_the_live_name() {
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join(FOLDER), "in the way").unwrap();
        assert_eq!(fixed(root.path(), "a", first), "My-Mac");
        let root = tempfile::tempdir().unwrap();
        fs::set_permissions(root.path(), fs::Permissions::from_mode(0o500)).unwrap();
        assert_eq!(fixed(root.path(), "a", first), "My-Mac");
        fs::set_permissions(root.path(), fs::Permissions::from_mode(0o700)).unwrap();
    }

    #[test]
    fn this_machine_has_an_identity_that_stays_the_same() {
        if cfg!(target_os = "macos") {
            assert_eq!(machine().unwrap().len(), 32);
        }
        assert_eq!(machine(), machine());
    }
}
