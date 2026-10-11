"""M4 targets A, Kilo, paste placement, against the real Kilo CLI.

`kenari setup --persist kilo` on a pseudo-terminal, answering "n" to the plain-text copy so the
module falls through to the paste placement; then `kilo providers login -p kenari` on a
pseudo-terminal with the key kenari showed; then a plain `kilo run`; then `kenari remove kilo`.
Usage: python3 -I m4a-kilo-paste.py   (P, REPO, KILO optional environment overrides)
"""
import json, os, re, shutil, subprocess, sys, tempfile, time

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "spy"))
from ptyrun import run  # noqa: E402

P = os.environ["P"]  # a scratch directory on disk
REPO = os.environ.get("REPO", os.path.abspath(os.path.join(os.path.dirname(__file__), "../..")))
KILO = os.environ.get("KILO", P + "/prefix-kilo/node_modules/.bin")
os.makedirs(P + "/tmp", exist_ok=True)
T = tempfile.mkdtemp(prefix="run-kilo-paste.", dir=P + "/tmp")
for d in ("home", "kenari", "work"):
    os.makedirs(f"{T}/{d}")
fakegw = f"{T}/fakegw-m4a-kilo-paste-{os.getpid()}"
shutil.copy(REPO + "/target/debug/kenari-fakegw", fakegw)
gw = subprocess.Popen(
    [fakegw, "--fixture", REPO + "/crates/kenari-core/fixtures/catalog/live-2026-10-07.json",
     "--port", "0", "--record", T + "/rec.jsonl", "--script", "text:pong"],
    stdout=open(T + "/gw.out", "w"), stderr=subprocess.STDOUT)
try:
    while "listening" not in open(T + "/gw.out").read():
        time.sleep(0.1)
    port = re.search(r"127.0.0.1:(\d+)", open(T + "/gw.out").read()).group(1)
    base = {"PATH": KILO + ":/usr/local/bin:/usr/bin:/bin", "HOME": T + "/home", "TERM": "xterm"}
    kenv = dict(base, KENARI_HOME=T + "/kenari", KENARI_BASE_URL="http://127.0.0.1:" + port,
                KENARI_ALLOW_HTTP="1", KENARI_CREDENTIAL_STORE="file", HOSTNAME="smokehost", NO_COLOR="1")
    K = REPO + "/target/debug/kenari"
    login = "kn-" + os.urandom(24).hex()
    subprocess.run([K, "login", "--api-key"], input=(login + "\n").encode(), env=kenv, check=True,
                   stdout=subprocess.DEVNULL)
    out, st, n = run([K, "setup", "--persist", "kilo"], kenv,
                     [(r"Store it there\?", "n\r"), (r"Apply this\?", "y\r")], cwd=T + "/work")
    shown = re.sub(r"\n\s+[+-] .*", "", out)
    print("== setup (answering n to the plain-text copy)\n" + re.sub(r"kn-[0-9a-f]{40,}", "kn-<key shown once>", shown[-1500:]))
    key = re.search(r"(kn-[0-9a-f]{40,})", out).group(1)
    print("== files holding the key after setup:",
          subprocess.run(["grep", "-rl", key, T + "/home", T + "/kenari"], capture_output=True, text=True).stdout.split() or "none")
    # M4-15: before the person has pasted anything, a shell that exports the login key (kenari's own
    # variable, which Kilo's built-in `kenari` provider also reads) must not hand it to Kilo.
    r = subprocess.run(["kilo", "run", "-m", "kenari/glm-5-2", "say hi"], env=dict(base, KENARI_API_KEY=login),
                       cwd=T + "/work", capture_output=True, text=True, timeout=120)
    print("== plain kilo before the paste, KENARI_API_KEY=<login key> exported:",
          re.sub(r"\x1b\[[0-9;]*m", "", r.stdout + r.stderr).strip().splitlines()[-1:])
    before = open(T + "/rec.jsonl").read().splitlines()
    for line in before:
        rec = json.loads(line)
        if rec["path"] == "/v1/chat/completions":
            h = dict(rec["headers"])
            print("   gateway:", rec["method"], rec["path"], rec["status"], "authorization=" + str(h.get("authorization")))
    out, st, n = run(["kilo", "providers", "login", "-p", "kenari"], base, [(r"Enter your API key", key + "\r")],
                     cwd=T + "/work", timeout=40)
    print("== kilo providers login -p kenari: typed the key at the prompt, exit status", st, "steps", n)
    auth = json.load(open(T + "/home/.local/share/kilo/auth.json"))
    print("   auth.json written by Kilo:", {k: {"type": v["type"], "key": v["key"][:6] + "..."} for k, v in auth.items()},
          oct(os.stat(T + "/home/.local/share/kilo/auth.json").st_mode & 0o777))
    r = subprocess.run(["kilo", "run", "-m", "kenari/glm-5-2", "say hi"], env=base, cwd=T + "/work",
                       capture_output=True, text=True, timeout=120)
    print("== plain kilo run:", re.sub(r"\x1b\[[0-9;]*m", "", r.stdout).strip().splitlines()[-1:])
    for line in open(T + "/rec.jsonl").read().splitlines()[len(before):]:
        rec = json.loads(line)
        if rec["path"] == "/v1/chat/completions":
            print("   gateway:", rec["method"], rec["path"], rec["status"], "key_id=" + str(rec.get("key_id")))
    r = subprocess.run([K, "remove", "kilo"], env=kenv, capture_output=True, text=True)
    print("== remove:", r.returncode, r.stdout.strip().replace("\n", " | "), r.stderr.strip().replace("\n", " | "))
    left = subprocess.run(["grep", "-rl", key, T + "/home", T + "/kenari"], capture_output=True, text=True).stdout.split()
    print("   files still holding the (revoked) pasted key:", left or "none")
finally:
    gw.kill()
    shutil.rmtree(T, ignore_errors=True)
