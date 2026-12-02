//! What a harness process holds while it runs (R90): its environment and argument vector
//! read from `/proc` while kenari runs it, and the files in kenari's run directory. Linux
//! only; elsewhere the report says it could not look, and the verdict says "skipped".
//!
//! The watcher is light (decision M5-5): it follows the session's own process tree down from
//! the launch (`/proc/<pid>/task/<tid>/children`), looks every 50 ms, and lists a directory of
//! the run directory again only when its mtime has changed; the last look reads everything.
//!
//! Nothing here keeps a value. A finding is the NAME of a variable, never what it held.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime};

use serde::Serialize;

/// The start of every stand-in kenari hands a harness (`kenari-router-<48 hex>`).
pub const STAND_IN: &[u8] = b"kenari-router-";

/// The hex part of a `kn-` key: catches a key spelled again without its prefix.
fn tail(key: &str) -> &str {
    key.strip_prefix("kn-").unwrap_or(key)
}

#[derive(Debug, Default, PartialEq, Eq, Serialize)]
pub struct EnvScan {
    pub vars: usize,
    /// Variables whose value contains the key.
    pub key_vars: Vec<String>,
    /// Variables whose value contains the key's hex part.
    pub tail_vars: Vec<String>,
    /// Variables whose value contains a stand-in.
    pub stand_in_vars: Vec<String>,
    /// Variables named like the per-launch credential variable, `KENARI_KEY_<hex>`.
    pub launch_vars: Vec<String>,
    pub has_kenari_api_key: bool,
}

/// Read a process's raw environment (`NAME=value` separated by NUL).
pub fn scan_environ(environ: &[u8], key: &str) -> EnvScan {
    let mut out = EnvScan::default();
    for item in environ.split(|b| *b == 0) {
        let Some(eq) = item.iter().position(|b| *b == b'=') else {
            continue;
        };
        let (name, value) = (&item[..eq], &item[eq + 1..]);
        out.vars += 1;
        let name = String::from_utf8_lossy(name).into_owned();
        if name == "KENARI_API_KEY" {
            out.has_kenari_api_key = true;
        }
        if contains(value, key.as_bytes()) {
            out.key_vars.push(name.clone());
        }
        if contains(value, tail(key).as_bytes()) && !contains(value, key.as_bytes()) {
            out.tail_vars.push(name.clone());
        }
        if contains(value, STAND_IN) {
            out.stand_in_vars.push(name.clone());
        }
        if name.starts_with("KENARI_KEY_") {
            out.launch_vars.push(name);
        }
    }
    out
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && haystack.windows(needle.len()).any(|w| w == needle)
}

/// Whether an argument vector (NUL separated) holds the key, and its hex part.
pub fn scan_cmdline(cmdline: &[u8], key: &str) -> (bool, bool) {
    (
        contains(cmdline, key.as_bytes()),
        contains(cmdline, tail(key).as_bytes()),
    )
}

/// Whether an argument vector (NUL separated) holds a per-launch stand-in.
pub fn cmdline_has_stand_in(cmdline: &[u8]) -> bool {
    contains(cmdline, STAND_IN)
}

/// Whether arbitrary bytes (for example captured session output) hold a per-launch stand-in.
pub fn bytes_have_stand_in(bytes: &[u8]) -> bool {
    contains(bytes, STAND_IN)
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct FileScan {
    pub key: bool,
    pub tail: bool,
    pub stand_in: bool,
}

pub fn scan_bytes(bytes: &[u8], key: &str) -> FileScan {
    let has_tail = contains(bytes, tail(key).as_bytes());
    FileScan {
        key: has_tail && contains(bytes, key.as_bytes()),
        tail: has_tail,
        stand_in: contains(bytes, STAND_IN),
    }
}

/// Every descendant of `root` in a parent to children map, `root` itself not included.
pub fn descendants(children: &HashMap<u32, Vec<u32>>, root: u32) -> Vec<u32> {
    let mut seen = Vec::new();
    let mut todo = vec![root];
    while let Some(parent) = todo.pop() {
        for kid in children.get(&parent).into_iter().flatten() {
            if !seen.contains(kid) {
                seen.push(*kid);
                todo.push(*kid);
            }
        }
    }
    seen
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProcSeen {
    pub pid: u32,
    pub comm: String,
    pub env_vars: usize,
    pub key_vars: BTreeSet<String>,
    pub tail_vars: BTreeSet<String>,
    pub stand_in_vars: BTreeSet<String>,
    /// The per-launch credential variable (`KENARI_KEY_<hex>`), whatever it holds: a
    /// stand-in, or the capability token of a harness that routes by slot.
    pub launch_vars: BTreeSet<String>,
    pub key_in_argv: bool,
    pub stand_in_in_argv: bool,
    pub has_kenari_api_key: bool,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize)]
pub struct WatchReport {
    /// `false` where there is no `/proc` to read: processes were not looked at. Files are
    /// scanned everywhere.
    pub proc_supported: bool,
    pub processes: Vec<ProcSeen>,
    /// Files under the run root that were read, by path relative to it.
    pub files: BTreeMap<String, FileScan>,
}

pub struct Watcher {
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<WatchReport>>,
}

impl Watcher {
    /// Start watching the descendants of `pid` and the files under `run_root`.
    pub fn start(pid: u32, key: &str, run_root: &Path) -> Watcher {
        let stop = Arc::new(AtomicBool::new(false));
        let (flag, key, root) = (stop.clone(), key.to_owned(), run_root.to_path_buf());
        let handle = std::thread::spawn(move || watch(pid, &key, &root, &flag));
        Watcher {
            stop,
            handle: Some(handle),
        }
    }

    /// Stop and return what was seen.
    pub fn finish(mut self) -> WatchReport {
        self.stop.store(true, Ordering::SeqCst);
        match self.handle.take().map(JoinHandle::join) {
            Some(Ok(report)) => report,
            _ => WatchReport::default(),
        }
    }
}

/// Whether `/proc` is there to read.
const PROC: bool = cfg!(target_os = "linux");
const POLL: Duration = Duration::from_millis(50);
/// A file larger than this is not read (a database of the harness, say).
const MAX_FILE: u64 = 8 << 20;

fn watch(root_pid: u32, key: &str, run_root: &Path, stop: &AtomicBool) -> WatchReport {
    let mut procs: BTreeMap<u32, ProcSeen> = BTreeMap::new();
    let mut scanner = RunScanner::new(run_root, key);
    loop {
        let stopping = stop.load(Ordering::SeqCst)
            || (PROC && !Path::new(&format!("/proc/{root_pid}")).exists());
        if PROC {
            for pid in live_descendants(root_pid).0 {
                scan_process(pid, key, &mut procs);
            }
        }
        scanner.scan(stopping);
        if stopping {
            break;
        }
        std::thread::sleep(POLL);
    }
    WatchReport {
        proc_supported: PROC,
        processes: procs.into_values().collect(),
        files: scanner.files,
    }
}

/// The live descendants of `root`, and how many processes were opened to find them. The
/// walk goes down from `root` through `/proc/<pid>/task/<tid>/children`, so what it costs
/// follows the size of the session's tree and not the number of processes on the host. A
/// kernel without those files gets the full scan of every process instead.
fn live_descendants(root: u32) -> (Vec<u32>, usize) {
    let mut opened = 0;
    let mut seen: Vec<u32> = Vec::new();
    let mut todo = vec![root];
    while let Some(parent) = todo.pop() {
        opened += 1;
        let Some(kids) = children_of(parent) else {
            let map = proc_children();
            let all = map.values().map(Vec::len).sum();
            return (descendants(&map, root), all);
        };
        for kid in kids {
            if !seen.contains(&kid) {
                seen.push(kid);
                todo.push(kid);
            }
        }
    }
    (seen, opened)
}

/// The children of one process, from the `children` file of each of its threads. `None`
/// when the kernel has no such file; empty when the process is gone.
fn children_of(pid: u32) -> Option<Vec<u32>> {
    let Ok(tasks) = std::fs::read_dir(format!("/proc/{pid}/task")) else {
        return Some(Vec::new());
    };
    let mut kids = Vec::new();
    for task in tasks.flatten() {
        match std::fs::read_to_string(task.path().join("children")) {
            Ok(text) => kids.extend(
                text.split_whitespace()
                    .filter_map(|p| p.parse::<u32>().ok()),
            ),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                // The thread ended, or the kernel has no `children` file; tell them apart.
                if task.path().exists() {
                    return None;
                }
            }
            Err(_) => {}
        }
    }
    Some(kids)
}

/// Parent pid to child pids, from `/proc/<pid>/stat`.
fn proc_children() -> HashMap<u32, Vec<u32>> {
    let mut map: HashMap<u32, Vec<u32>> = HashMap::new();
    let Ok(dir) = std::fs::read_dir("/proc") else {
        return map;
    };
    for entry in dir.flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|n| n.parse::<u32>().ok())
        else {
            continue;
        };
        let Ok(stat) = std::fs::read(format!("/proc/{pid}/stat")) else {
            continue;
        };
        // "pid (comm) S ppid ...": comm may hold spaces and parentheses, so cut at the last ')'.
        let Some(close) = stat.iter().rposition(|b| *b == b')') else {
            continue;
        };
        let rest = String::from_utf8_lossy(&stat[close + 1..]).into_owned();
        if let Some(ppid) = rest
            .split_whitespace()
            .nth(1)
            .and_then(|p| p.parse::<u32>().ok())
        {
            map.entry(ppid).or_default().push(pid);
        }
    }
    map
}

fn scan_process(pid: u32, key: &str, procs: &mut BTreeMap<u32, ProcSeen>) {
    let environ = std::fs::read(format!("/proc/{pid}/environ")).unwrap_or_default();
    let cmdline = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
    if environ.is_empty() && cmdline.is_empty() {
        return; // gone, or not ours to read
    }
    let comm = std::fs::read_to_string(format!("/proc/{pid}/comm"))
        .map(|c| c.trim().to_owned())
        .unwrap_or_default();
    let env = scan_environ(&environ, key);
    let (key_in_argv, tail_in_argv) = scan_cmdline(&cmdline, key);
    let stand_in_in_argv = cmdline_has_stand_in(&cmdline);
    let seen = procs.entry(pid).or_insert_with(|| ProcSeen {
        pid,
        comm: comm.clone(),
        env_vars: 0,
        key_vars: BTreeSet::new(),
        tail_vars: BTreeSet::new(),
        stand_in_vars: BTreeSet::new(),
        launch_vars: BTreeSet::new(),
        key_in_argv: false,
        stand_in_in_argv: false,
        has_kenari_api_key: false,
    });
    // A process first seen between fork and exec still carries its parent's name; the name
    // of what it became is the one to report.
    if !comm.is_empty() {
        seen.comm = comm;
    }
    seen.env_vars = seen.env_vars.max(env.vars);
    seen.key_vars.extend(env.key_vars);
    seen.tail_vars.extend(env.tail_vars);
    seen.stand_in_vars.extend(env.stand_in_vars);
    seen.launch_vars.extend(env.launch_vars);
    seen.key_in_argv |= key_in_argv || tail_in_argv;
    seen.stand_in_in_argv |= stand_in_in_argv;
    seen.has_kenari_api_key |= env.has_kenari_api_key;
}

/// A directory younger than this is listed again on the next look: a change that lands in
/// the same clock tick as the listing would otherwise be missed.
const SETTLE: Duration = Duration::from_millis(100);

struct DirState {
    mtime: Option<SystemTime>,
    /// The mtime was old enough, when the directory was listed, to trust.
    settled: bool,
    subdirs: Vec<PathBuf>,
}

/// What has been read of the run directory, and when to look again. A directory is listed
/// (and its files looked at) only when its mtime has changed since it was last listed; the
/// final look, once the session is over, ignores that and reads everything. So a file that
/// is rewritten in place inside an unchanged directory is read at the end, not on the way.
struct RunScanner {
    root: PathBuf,
    key: String,
    files: BTreeMap<String, FileScan>,
    read_at: HashMap<PathBuf, (u64, Option<SystemTime>)>,
    dirs: HashMap<PathBuf, DirState>,
    /// How many directories were listed.
    listings: usize,
}

impl RunScanner {
    fn new(root: &Path, key: &str) -> RunScanner {
        RunScanner {
            root: root.to_path_buf(),
            key: key.to_owned(),
            files: BTreeMap::new(),
            read_at: HashMap::new(),
            dirs: HashMap::new(),
            listings: 0,
        }
    }

    /// Look at the run directory. `full`: ignore what is remembered.
    fn scan(&mut self, full: bool) {
        let root = self.root.clone();
        self.scan_dir(&root, full);
    }

    fn scan_dir(&mut self, dir: &Path, full: bool) {
        let Ok(meta) = std::fs::symlink_metadata(dir) else {
            self.dirs.remove(dir);
            return;
        };
        if !meta.is_dir() {
            return;
        }
        let mtime = meta.modified().ok();
        let unchanged = self
            .dirs
            .get(dir)
            .is_some_and(|d| d.settled && d.mtime == mtime);
        if full || !unchanged {
            self.list(dir, mtime);
        }
        let subdirs = self
            .dirs
            .get(dir)
            .map(|d| d.subdirs.clone())
            .unwrap_or_default();
        for sub in subdirs {
            self.scan_dir(&sub, full);
        }
    }

    /// List one directory, remember what is in it, and read the files that changed.
    fn list(&mut self, dir: &Path, mtime: Option<SystemTime>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            self.dirs.remove(dir);
            return;
        };
        self.listings += 1;
        let settled = mtime
            .and_then(|m| SystemTime::now().duration_since(m).ok())
            .is_some_and(|age| age >= SETTLE);
        let mut subdirs = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.is_dir() {
                subdirs.push(path);
            } else if meta.is_file() && meta.len() <= MAX_FILE {
                self.read_file(&path, &meta);
            }
        }
        self.dirs.insert(
            dir.to_path_buf(),
            DirState {
                mtime,
                settled,
                subdirs,
            },
        );
    }

    fn read_file(&mut self, path: &Path, meta: &std::fs::Metadata) {
        let stamp = (meta.len(), meta.modified().ok());
        if self.read_at.get(path) == Some(&stamp) {
            return;
        }
        let Ok(bytes) = std::fs::read(path) else {
            return;
        };
        self.read_at.insert(path.to_path_buf(), stamp);
        let found = scan_bytes(&bytes, &self.key);
        let rel = path
            .strip_prefix(&self.root)
            .unwrap_or(path)
            .to_string_lossy()
            .replace('\\', "/");
        let slot = self.files.entry(rel).or_default();
        slot.key |= found.key;
        slot.tail |= found.tail;
        slot.stand_in |= found.stand_in;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "kn-0123456789abcdef0123456789abcdef0123456789abcdef";

    fn env(items: &[(&str, &str)]) -> Vec<u8> {
        let mut out = Vec::new();
        for (k, v) in items {
            out.extend_from_slice(k.as_bytes());
            out.push(b'=');
            out.extend_from_slice(v.as_bytes());
            out.push(0);
        }
        out
    }

    #[test]
    fn a_clean_environment_has_no_finding() {
        let e = env(&[
            ("PATH", "/usr/bin"),
            ("HOME", "/h"),
            ("TOKEN", "kenari-router-0123"),
        ]);
        let s = scan_environ(&e, KEY);
        assert_eq!(s.vars, 3);
        assert!(s.key_vars.is_empty() && s.tail_vars.is_empty());
        assert_eq!(s.stand_in_vars, ["TOKEN"]);
        assert!(!s.has_kenari_api_key);
    }

    #[test]
    fn the_key_is_found_by_variable_name_whole_or_inside_a_longer_value() {
        let inside = format!("--flag={KEY}&x=1");
        let e = env(&[("A", KEY), ("B", &inside), ("C", "nothing")]);
        let s = scan_environ(&e, KEY);
        assert_eq!(s.key_vars, ["A", "B"]);
    }

    #[test]
    fn the_key_spelled_without_its_prefix_is_found_too() {
        let hex = KEY.strip_prefix("kn-").unwrap();
        let e = env(&[("LOG", &format!("./x-{hex}.jsonl"))]);
        let s = scan_environ(&e, KEY);
        assert!(s.key_vars.is_empty());
        assert_eq!(s.tail_vars, ["LOG"]);
    }

    #[test]
    fn the_per_launch_credential_variable_is_found_by_its_name_whatever_it_holds() {
        let e = env(&[
            ("KENARI_KEY_0123456789ABCDEF", "opaque-token"),
            ("KENARI_API_KEY", "x"),
            ("OTHER", "y"),
        ]);
        assert_eq!(
            scan_environ(&e, KEY).launch_vars,
            ["KENARI_KEY_0123456789ABCDEF"]
        );
    }

    #[test]
    fn a_variable_called_kenari_api_key_is_flagged_whatever_it_holds() {
        let e = env(&[("KENARI_API_KEY", "")]);
        assert!(scan_environ(&e, KEY).has_kenari_api_key);
    }

    #[test]
    fn the_argument_vector_is_scanned_for_the_key_and_its_hex() {
        let hex = KEY.strip_prefix("kn-").unwrap();
        assert_eq!(
            scan_cmdline(format!("tool\0--k\0{KEY}\0").as_bytes(), KEY),
            (true, true)
        );
        assert_eq!(
            scan_cmdline(format!("tool\0{hex}\0").as_bytes(), KEY),
            (false, true)
        );
        assert_eq!(scan_cmdline(b"tool\0--help\0", KEY), (false, false));
        assert!(cmdline_has_stand_in(
            b"tool\0--api-key\0kenari-router-0123456789\0"
        ));
        assert!(!cmdline_has_stand_in(b"tool\0--help\0"));
        assert!(bytes_have_stand_in(b"token=kenari-router-abcdef"));
        assert!(!bytes_have_stand_in(b"hello world"));
    }

    #[test]
    fn file_contents_are_scanned_for_key_hex_and_stand_in() {
        let hex = KEY.strip_prefix("kn-").unwrap();
        let f = scan_bytes(format!("a {KEY} b").as_bytes(), KEY);
        assert_eq!(
            f,
            FileScan {
                key: true,
                tail: true,
                stand_in: false
            }
        );
        let f = scan_bytes(format!("x{hex}").as_bytes(), KEY);
        assert_eq!(
            f,
            FileScan {
                key: false,
                tail: true,
                stand_in: false
            }
        );
        let f = scan_bytes(b"Bearer kenari-router-abc", KEY);
        assert_eq!(
            f,
            FileScan {
                key: false,
                tail: false,
                stand_in: true
            }
        );
    }

    #[test]
    fn descendants_walk_the_tree_without_the_root() {
        let mut m: HashMap<u32, Vec<u32>> = HashMap::new();
        m.insert(1, vec![2, 3]);
        m.insert(2, vec![4]);
        m.insert(9, vec![10]);
        let mut d = descendants(&m, 1);
        d.sort();
        assert_eq!(d, [2, 3, 4]);
        assert!(descendants(&m, 4).is_empty());
    }

    // M5-5: the watcher is light.
    #[test]
    fn the_watcher_polls_every_fifty_milliseconds() {
        assert_eq!(POLL, Duration::from_millis(50));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_session_s_tree_is_found_without_opening_every_process_of_the_host() {
        use std::process::Command;
        let mut child = Command::new("sh")
            .args(["-c", "sleep 2; true"])
            .spawn()
            .unwrap();
        // Let the shell start its `sleep`.
        std::thread::sleep(Duration::from_millis(300));
        let (found, opened) = live_descendants(child.id());
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(found.len(), 1, "the sleep: {found:?}");
        assert!(
            opened <= 2 * (found.len() + 1),
            "{opened} processes were opened to find {found:?}"
        );
    }

    #[test]
    fn the_run_directory_is_listed_again_only_where_its_mtime_changed() {
        let t = tempfile::tempdir().unwrap();
        let (a, b) = (t.path().join("a"), t.path().join("b"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        std::fs::write(a.join("f"), format!("k={KEY}")).unwrap();
        std::fs::write(b.join("g"), "clean").unwrap();
        // Directories whose mtime is too fresh to trust are listed again, so wait it out.
        std::thread::sleep(Duration::from_millis(300));
        let mut s = RunScanner::new(t.path(), KEY);
        s.scan(false);
        assert_eq!(s.listings, 3, "the root and its two directories");
        assert!(s.files["a/f"].key && !s.files["b/g"].key);
        // Nothing changed: nothing is listed.
        s.scan(false);
        assert_eq!(s.listings, 3);
        // A file appears in `b`: only `b` is listed again, and the new file is read.
        std::fs::write(b.join("h"), format!("again {KEY}")).unwrap();
        s.scan(false);
        assert_eq!(s.listings, 4);
        assert!(s.files["b/h"].key);
        // The final scan ignores what is remembered.
        s.scan(true);
        assert_eq!(s.listings, 7);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_real_process_tree_is_read_from_proc_and_the_run_dir_is_scanned() {
        use std::process::Command;
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("sub")).unwrap();
        std::fs::write(dir.path().join("sub/leak.txt"), format!("k={KEY}")).unwrap();
        std::fs::write(dir.path().join("clean.txt"), "nothing").unwrap();
        // The shell stays alive, so `sleep` is its child (a descendant of the pid we watch).
        let mut child = Command::new("sh")
            .args(["-c", "sleep 1; true"])
            .env("LEAKED", KEY)
            .env("HELD", "kenari-router-0123456789")
            .spawn()
            .unwrap();
        let w = Watcher::start(child.id(), KEY, dir.path());
        child.wait().unwrap();
        let report = w.finish();
        assert!(report.proc_supported);
        let sleep = report
            .processes
            .iter()
            .find(|p| p.comm == "sleep")
            .expect("sleep not seen");
        assert!(sleep.key_vars.contains("LEAKED"));
        assert!(sleep.stand_in_vars.contains("HELD"));
        assert!(report.files["sub/leak.txt"].key);
        assert!(!report.files["clean.txt"].key);
    }
}
