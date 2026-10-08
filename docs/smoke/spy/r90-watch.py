#!/usr/bin/env python3
"""R90 smoke helper: what does the harness process hold while it runs?

usage: r90-watch.py <kenari pid> <run root> <report file>      (key in $R90_KEY, never printed)

Polls every ~10 ms until <kenari pid> exits. For every descendant of that pid it reads
/proc/<pid>/environ and /proc/<pid>/cmdline, and it reads every regular file under <run root>
(kenari's run directory: shadow home, temp files, env files). Writes a JSON report with
masked results only: which processes were seen, how many environment variables each had,
the NAMES (never the values) of the variables whose value contains the Kenari key, the
stand-in prefix or the key's hex tail, whether the key is in argv, and which run-dir files
contain the key (path relative to the run root). A "stand-in-shaped" value is reported by
variable name and its length only.
"""
import json, os, sys, time

pid0, root, out = int(sys.argv[1]), sys.argv[2], sys.argv[3]
key = os.environ["R90_KEY"].encode()
tail = key[3:]                     # the hex part: catches a key re-spelled without "kn-"
STAND = b"kenari-router-"

def children():
    kids = {}
    for d in os.listdir("/proc"):
        if not d.isdigit():
            continue
        try:
            with open(f"/proc/{d}/stat", "rb") as f:
                s = f.read()
            ppid = int(s[s.rindex(b")") + 2:].split()[1])
        except Exception:
            continue
        kids.setdefault(ppid, []).append(int(d))
    return kids

def descendants(p):
    kids, seen, todo = children(), [], [p]
    while todo:
        c = todo.pop()
        for k in kids.get(c, []):
            seen.append(k)
            todo.append(k)
    return seen

procs, files, order = {}, {}, []
def scan_proc(p):
    try:
        env = open(f"/proc/{p}/environ", "rb").read()
        cmd = open(f"/proc/{p}/cmdline", "rb").read()
        comm = open(f"/proc/{p}/comm").read().strip()
        exe = os.readlink(f"/proc/{p}/exe")
    except Exception:
        return
    rec = procs.get(p)
    if rec is None:
        rec = procs[p] = {"pid": p, "comm": comm, "exe": exe, "argv": [a.decode("utf8", "replace") for a in cmd.split(b"\0") if a][:6] + (["..."] if cmd.count(b"\0") > 6 else []),
                          "env_vars": 0, "key_in_vars": set(), "tail_in_vars": set(), "stand_in_vars": {}, "key_in_argv": False, "tail_in_argv": False,
                          "has_KENARI_API_KEY": False, "environ_reads": 0, "ppid": 0, "kenari_vars": {}}
        order.append(p)
    rec["environ_reads"] += 1
    try:
        rec["ppid"] = int(open(f"/proc/{p}/stat","rb").read().rsplit(b")",1)[1].split()[1])
    except Exception:
        pass
    if not env:
        return
    n = 0
    for item in env.split(b"\0"):
        if not item or b"=" not in item:
            continue
        n += 1
        name, _, val = item.partition(b"=")
        nm = name.decode("utf8", "replace")
        if nm.startswith("KENARI"):
            rec["kenari_vars"][nm] = len(val)
        if nm == "KENARI_API_KEY":
            rec["has_KENARI_API_KEY"] = True
        if key in val:
            rec["key_in_vars"].add(nm)
        if tail in val:
            rec["tail_in_vars"].add(nm)
        if STAND in val:
            rec["stand_in_vars"][nm] = len(val)
    rec["env_vars"] = max(rec["env_vars"], n)
    if key in cmd:
        rec["key_in_argv"] = True
    if tail in cmd:
        rec["tail_in_argv"] = True

def scan_files():
    for dp, dns, fns in os.walk(root, followlinks=False):
        for fn in fns:
            p = os.path.join(dp, fn)
            rel = os.path.relpath(p, root)
            try:
                if not os.path.isfile(p) or os.path.islink(p):
                    continue
                if os.path.getsize(p) > 8 << 20:
                    continue
                b = open(p, "rb").read()
            except Exception:
                continue
            f = files.setdefault(rel, {"size": len(b), "key": False, "tail": False, "stand_in": False, "mode": oct(os.stat(p).st_mode & 0o777)})
            f["size"] = max(f["size"], len(b))
            f["key"] |= key in b
            f["tail"] |= tail in b
            f["stand_in"] |= STAND in b

t0, alive = time.time(), True
while alive:
    for p in descendants(pid0):
        scan_proc(p)
    scan_files()
    alive = os.path.exists(f"/proc/{pid0}")
    time.sleep(0.01)
    if time.time() - t0 > 600:
        break
rep = {"processes": [], "run_dir_files": files}
for p in order:
    r = dict(procs[p])
    r["key_in_vars"] = sorted(r["key_in_vars"]); r["tail_in_vars"] = sorted(r["tail_in_vars"])
    rep["processes"].append(r)
json.dump(rep, open(out, "w"), indent=1)
