//! What a harness process holds while it runs (R90): its environment and argument vector
//! read from `/proc` while kenari runs it, and the files in kenari's run directory. Linux
//! only; elsewhere the report says it could not look, and the verdict says "skipped".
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
const POLL: Duration = Duration::from_millis(10);
/// A file larger than this is not read (a database of the harness, say).
const MAX_FILE: u64 = 8 << 20;

fn watch(root_pid: u32, key: &str, run_root: &Path, stop: &AtomicBool) -> WatchReport {
    let mut procs: BTreeMap<u32, ProcSeen> = BTreeMap::new();
    let mut files: BTreeMap<String, FileScan> = BTreeMap::new();
    let mut read_at: HashMap<PathBuf, (u64, Option<SystemTime>)> = HashMap::new();
    loop {
        let stopping = stop.load(Ordering::SeqCst)
            || (PROC && !Path::new(&format!("/proc/{root_pid}")).exists());
        if PROC {
            for pid in descendants(&proc_children(), root_pid) {
                scan_process(pid, key, &mut procs);
            }
        }
        scan_dir(run_root, run_root, key, &mut files, &mut read_at);
        if stopping {
            break;
        }
        std::thread::sleep(POLL);
    }
    WatchReport {
        proc_supported: PROC,
        processes: procs.into_values().collect(),
        files,
    }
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
    let seen = procs.entry(pid).or_insert_with(|| ProcSeen {
        pid,
        comm,
        env_vars: 0,
        key_vars: BTreeSet::new(),
        tail_vars: BTreeSet::new(),
        stand_in_vars: BTreeSet::new(),
        launch_vars: BTreeSet::new(),
        key_in_argv: false,
        has_kenari_api_key: false,
    });
    seen.env_vars = seen.env_vars.max(env.vars);
    seen.key_vars.extend(env.key_vars);
    seen.tail_vars.extend(env.tail_vars);
    seen.stand_in_vars.extend(env.stand_in_vars);
    seen.launch_vars.extend(env.launch_vars);
    seen.key_in_argv |= key_in_argv || tail_in_argv;
    seen.has_kenari_api_key |= env.has_kenari_api_key;
}

fn scan_dir(
    root: &Path,
    dir: &Path,
    key: &str,
    files: &mut BTreeMap<String, FileScan>,
    read_at: &mut HashMap<PathBuf, (u64, Option<SystemTime>)>,
) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.is_dir() {
            scan_dir(root, &path, key, files, read_at);
        } else if meta.is_file() && meta.len() <= MAX_FILE {
            let stamp = (meta.len(), meta.modified().ok());
            if read_at.get(&path) == Some(&stamp) {
                continue;
            }
            let Ok(bytes) = std::fs::read(&path) else {
                continue;
            };
            read_at.insert(path.clone(), stamp);
            let found = scan_bytes(&bytes, key);
            let rel = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .into_owned();
            let slot = files.entry(rel).or_default();
            slot.key |= found.key;
            slot.tail |= found.tail;
            slot.stand_in |= found.stand_in;
        }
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
