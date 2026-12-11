//! Observe the directory entry so editor saves that replace the file remain visible.
use notify::{RecommendedWatcher, RecursiveMode, Watcher};
use std::{
    collections::BTreeMap,
    fs, io,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::{
        Arc, RwLock,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};

/// A filesystem subscription for one configuration file. No periodic reads occur while idle.
/// Register before the initial load. The callback should schedule a reload, or load and validate
/// the configuration itself. Multiple writes from one editor save may produce a single callback.
pub struct ConfigWatcher {
    stop: Arc<AtomicBool>,
    wake: mpsc::SyncSender<()>,
    worker: Option<thread::JoinHandle<()>>,
}

impl ConfigWatcher {
    pub fn new(path: Option<&Path>, on_change: impl Fn() + Send + 'static) -> Result<Self, String> {
        let path = match path {
            Some(p) => std::path::absolute(p).map_err(|e| e.to_string())?,
            None => super::default_path()?,
        };
        let mut paths = Paths::new(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let observed = Arc::new(RwLock::new(paths.targets.clone()));
        let (wake, rx) = mpsc::sync_channel(1);
        let mut watcher = listener(observed.clone(), wake.clone()).map_err(|e| e.to_string())?;
        let mut subscribed = BTreeMap::new();
        subscribe(&mut watcher, &mut subscribed, &paths.directories).map_err(|e| e.to_string())?;
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        let run = move || {
            while rx.recv().is_ok() {
                if stopping.load(Ordering::Acquire) {
                    return;
                }
                // Debounce only after a matching native event.
                while rx.recv_timeout(Duration::from_millis(50)).is_ok() {
                    if stopping.load(Ordering::Acquire) {
                        return;
                    }
                }
                match refresh(&path, &observed, &mut watcher, &mut subscribed) {
                    Ok(next) => {
                        let changed = next.file != paths.file || next.targets != paths.targets;
                        paths = next;
                        if changed {
                            on_change();
                        }
                    }
                    Err(e) => {
                        eprintln!("Cannot watch {}: {e}", path.display());
                        on_change();
                    }
                }
            }
        };
        let worker = thread::Builder::new()
            .name("rc-troll-config-watch".into())
            .spawn(run)
            .map_err(|e| e.to_string())?;
        // Cover creation or a replace between the initial stat and subscription.
        let _ = wake.try_send(());
        Ok(Self {
            stop,
            wake,
            worker: Some(worker),
        })
    }
}
impl Drop for ConfigWatcher {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let _ = self.wake.try_send(());
        if let Some(worker) = self.worker.take()
            && worker.thread().id() != thread::current().id()
        {
            let _ = worker.join();
        }
    }
}

fn listener(
    targets: Arc<RwLock<Vec<PathBuf>>>,
    wake: mpsc::SyncSender<()>,
) -> notify::Result<RecommendedWatcher> {
    notify::recommended_watcher(move |result: notify::Result<notify::Event>| {
        let changed = match result {
            Ok(event) => {
                event.need_rescan()
                    || (!event.kind.is_access()
                        && event.paths.iter().any(|path| {
                            targets
                                .read()
                                .expect("config watch paths")
                                .iter()
                                .any(|target| target.starts_with(path))
                        }))
            }
            Err(e) => {
                eprintln!("Configuration watcher: {e}");
                true
            }
        };
        if changed {
            let _ = wake.try_send(());
        }
    })
}

#[derive(PartialEq, Eq)]
struct Stamp {
    dev: u64,
    inode: u64,
    size: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}
fn stamp(path: &Path) -> Result<Stamp, io::ErrorKind> {
    fs::metadata(path)
        .map(|m| Stamp {
            dev: m.dev(),
            inode: m.ino(),
            size: m.len(),
            modified: (m.mtime(), m.mtime_nsec()),
            changed: (m.ctime(), m.ctime_nsec()),
        })
        .map_err(|e| e.kind())
}

type Directories = BTreeMap<PathBuf, (u64, u64)>;
struct Paths {
    targets: Vec<PathBuf>,
    directories: Directories,
    file: Result<Stamp, io::ErrorKind>,
}
impl Paths {
    fn new(path: &Path) -> io::Result<Self> {
        let mut result = Self {
            targets: vec![],
            directories: BTreeMap::new(),
            file: stamp(path),
        };
        result.add(path)?;
        // Also monitor the referent when a selected config is a symlink.
        let mut current = path.to_owned();
        for _ in 0..40 {
            let Ok(link) = fs::read_link(&current) else {
                break;
            };
            current = current.parent().unwrap_or(Path::new("/")).join(link);
            result.add(&current)?;
        }
        Ok(result)
    }
    fn add(&mut self, target: &Path) -> io::Result<()> {
        let parent = target
            .parent()
            .ok_or_else(|| io::Error::other("expected a configuration file path"))?;
        let nearest = parent
            .ancestors()
            .find(|p| p.is_dir())
            .ok_or_else(|| io::Error::other("no configuration directory to watch"))?;
        let real = nearest.canonicalize()?;
        let tail = target.strip_prefix(nearest).map_err(io::Error::other)?;
        self.targets.push(real.join(tail));
        // The parent catches replacement of the directory that contains the file.
        for dir in [Some(real.as_path()), real.parent()].into_iter().flatten() {
            let m = fs::metadata(dir)?;
            self.directories.insert(dir.to_owned(), (m.dev(), m.ino()));
        }
        Ok(())
    }
}

fn refresh(
    path: &Path,
    observed: &RwLock<Vec<PathBuf>>,
    watcher: &mut RecommendedWatcher,
    subscribed: &mut Directories,
) -> Result<Paths, String> {
    // If a directory is created or replaced while we subscribe, place watches on the new
    // directories before returning. One stat pass suffices when the watches already match.
    loop {
        let next = Paths::new(path).map_err(|e| e.to_string())?;
        *observed.write().expect("config watch paths") = next.targets.clone();
        if *subscribed == next.directories {
            return Ok(next);
        }
        subscribe(watcher, subscribed, &next.directories).map_err(|e| e.to_string())?;
    }
}

fn subscribe(
    watcher: &mut RecommendedWatcher,
    active: &mut Directories,
    wanted: &Directories,
) -> notify::Result<()> {
    active.retain(|dir, id| {
        if wanted.get(dir) == Some(id) {
            return true;
        }
        let _ = watcher.unwatch(dir);
        false
    });
    for (dir, id) in wanted {
        if active.contains_key(dir) {
            continue;
        }
        watcher.watch(dir, RecursiveMode::NonRecursive)?;
        active.insert(dir.clone(), *id);
    }
    Ok(())
}
