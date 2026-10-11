"""M4-17: what Goose 1.54.0 does when the key is pasted, and what kenari does after it.

Persistent Goose provider files in the Paste placement (answering "n" to the plain-text copy on a
pseudo-terminal), then the real Goose is asked, over ACP (`goose acp`, spy/goose-acp.py), to do what
its desktop app does:

  paste   Settings > Models > Configure providers > Kenari > API key  ->  providers/config/save
  edit    the custom provider form (Configure, type the key, Update)  ->  providers/custom/read + custom/update
  edit-literal  the same form on the files of the plain-text placement (--yes), nothing typed

After each: are kenari's files byte for byte what kenari wrote, where did Goose put the key, do
`kenari sync goose` and `kenari remove goose` go through, and does a plain `goose run` reach the
fake gateway with the child key.

Usage: P=<scratch prefix on disk> GOOSE=<goose 1.54.0 CLI> [REPO=<checkout>] python3 -I m4f-goose-paste.py [paste|edit|edit-literal]
"""
import hashlib, json, os, re, shutil, subprocess, sys, tempfile, time

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "spy"))
from ptyrun import run  # noqa: E402

MODE = sys.argv[1] if len(sys.argv) > 1 else "paste"
P = os.environ["P"]  # a scratch directory on disk
REPO = os.environ.get("REPO", os.path.abspath(os.path.join(os.path.dirname(__file__), "../..")))
GOOSE = os.environ.get("GOOSE", P + "/goose-cli/goose")
ACP = os.path.join(os.path.dirname(os.path.abspath(__file__)), "spy", "goose-acp.py")
os.makedirs(P + "/tmp", exist_ok=True)
T = tempfile.mkdtemp(prefix="run-goose-f.", dir=P + "/tmp")
for d in ("home", "kenari", "work"):
    os.makedirs(f"{T}/{d}")
fakegw = f"{T}/fakegw-m4f-goose-{os.getpid()}"
shutil.copy(REPO + "/target/debug/kenari-fakegw", fakegw)
gw = subprocess.Popen(
    [fakegw, "--fixture", REPO + "/crates/kenari-core/fixtures/catalog/live-2026-10-07.json",
     "--port", "0", "--record", T + "/rec.jsonl", "--script", "text:pong"],
    stdout=open(T + "/gw.out", "w"), stderr=subprocess.STDOUT)


def sums(root, skip=("/.local/", "/work/")):
    out = {}
    for d, _, files in os.walk(root):
        for f in files:
            p = os.path.join(d, f)
            if not any(s in p for s in skip):
                out[os.path.relpath(p, root)] = hashlib.sha256(open(p, "rb").read()).hexdigest()[:12]
    return out


try:
    while "listening" not in open(T + "/gw.out").read():
        time.sleep(0.1)
    port = re.search(r"127.0.0.1:(\d+)", open(T + "/gw.out").read()).group(1)
    gooseenv = {"PATH": os.path.dirname(GOOSE) + ":/usr/local/bin:/usr/bin:/bin", "HOME": T + "/home", "GOOSE_DISABLE_KEYRING": "1",
                "XDG_DATA_HOME": T + "/home/.local/share", "XDG_STATE_HOME": T + "/home/.local/state"}
    kenv = dict(gooseenv, TERM="xterm", KENARI_HOME=T + "/kenari", KENARI_BASE_URL="http://127.0.0.1:" + port,
                KENARI_ALLOW_HTTP="1", KENARI_CREDENTIAL_STORE="file", HOSTNAME="smokehost", NO_COLOR="1")
    K = REPO + "/target/debug/kenari"
    login = "kn-" + os.urandom(24).hex()
    subprocess.run([K, "login", "--api-key"], input=(login + "\n").encode(), env=kenv, check=True,
                   stdout=subprocess.DEVNULL)

    def kenari(*args):
        r = subprocess.run([K, *args], env=kenv, capture_output=True, text=True, cwd=T + "/work", timeout=120)
        return r.returncode, (r.stdout + r.stderr).strip()

    def acp(*args):
        r = subprocess.run(["python3", "-I", ACP, GOOSE, *args], env=gooseenv, capture_output=True, text=True,
                           cwd=T + "/work", timeout=120)
        return (r.stdout + r.stderr).strip()

    def goose_run(provider, model):
        r = subprocess.run([GOOSE, "run", "-t", "say hi", "--no-session", "--no-profile"],
                           env=dict(gooseenv, GOOSE_PROVIDER=provider, GOOSE_MODEL=model),
                           cwd=T + "/work", capture_output=True, text=True, timeout=120)
        rows = [json.loads(l) for l in open(T + "/rec.jsonl")]
        rows = [x for x in rows if x["path"].endswith(("/chat/completions", "/responses", "/messages"))]
        last = rows[-1] if rows else {}
        return (r.stdout.strip().splitlines() or ["(no output) " + r.stderr[-200:]])[-1], \
            f'{last.get("path")} {last.get("status")} key_id={last.get("key_id")}'

    if MODE == "edit-literal":
        kenari("setup", "goose", "--persist", "--yes")
        key = re.search(r"(kn-[0-9a-f]{40,})", open(T + "/home/.config/goose/custom_providers/kenari.json").read()).group(1)
        print("== setup --persist goose --yes: the key is in the Authorization header of each provider file")
    else:
        out, st, n = run([K, "setup", "goose", "--persist"], kenv,
                         [(r"Store it there\?", "n\r"), (r"Apply this\?", "y\r")], cwd=T + "/work")
        key = re.search(r"(kn-[0-9a-f]{40,})", out).group(1)
        print("== setup --persist goose, answering n to the plain-text copy; the key was shown once")
    cfg = T + "/home/.config/goose"
    before = sums(T + "/home")
    shutil.copytree(cfg + "/custom_providers", T + "/orig-providers")
    print("   provider files:", sorted(os.listdir(cfg + "/custom_providers")))
    typed = "" if MODE == "edit-literal" else key
    if MODE == "paste":
        print("== the paste step (Configure providers > Kenari > API key): providers/config/save KENARI_GOOSE_KEY")
        print("  ", acp("_goose/unstable/providers/config/save",
                        json.dumps({"providerId": "kenari", "fields": [{"key": "KENARI_GOOSE_KEY", "value": key}]})))
    else:
        print("== the custom provider form: Configure on a Custom provider opens it (ProviderGrid.tsx), the app reads the provider")
        print("   and Update sends it back with the typed key: providers/custom/read, then providers/custom/update")
        for pid in sorted(p[:-5] for p in os.listdir(cfg + "/custom_providers")):
            raw = acp("_goose/unstable/providers/custom/read", json.dumps({"providerId": pid}))
            cur = json.loads(raw.split("->", 1)[1])["provider"]
            print("  ", pid, "read:", {k: v for k, v in cur.items() if k != "models"})
            print("  ", acp("_goose/unstable/providers/custom/update", json.dumps({
                "providerId": pid, "engine": cur["engine"], "displayName": cur["displayName"],
                "apiUrl": cur["apiUrl"], "apiKey": typed, "models": cur["models"],
                "supportsStreaming": cur.get("supportsStreaming", True), "headers": cur.get("headers") or {},
                "requiresAuth": cur.get("requiresAuth", True), "toolshim": cur.get("toolshim", False),
                "catalogProviderId": cur.get("catalogProviderId"), "basePath": cur.get("basePath")}))[:140])
    if os.environ.get("KEEP_REWRITE"):
        for f in os.listdir(cfg + "/custom_providers"):
            shutil.copy(cfg + "/custom_providers/" + f, os.environ["KEEP_REWRITE"] + "/after-" + f)
            shutil.copy(T + "/orig-providers/" + f, os.environ["KEEP_REWRITE"] + "/before-" + f)
    after = sums(T + "/home")
    changed = sorted(f for f in after if before.get(f) != after[f])
    print("   files changed by Goose:", changed or "none")
    secrets = T + "/home/.config/goose/secrets.yaml"
    print("   secrets.yaml has KENARI_GOOSE_KEY:", os.path.exists(secrets) and "KENARI_GOOSE_KEY" in open(secrets).read())
    for f in changed:
        if f.endswith(".json") and "custom_providers" in f:
            a = json.load(open(T + "/orig-providers/" + os.path.basename(f)))
            b = json.load(open(T + "/home/" + f))
            print("   what Goose's rewrite changed in", f, "(parsed; the text also changes order and layout):")
            for k in sorted(set(a) | set(b)):
                if k == "models":
                    continue
                if k not in a:
                    print("      added   ", k, "=", json.dumps(b[k]))
                elif k not in b:
                    print("      removed ", k, "(was", json.dumps(a[k])[:60] + ")")
                elif a[k] != b[k]:
                    print("      changed ", k, ":", json.dumps(a[k])[:60], "->", json.dumps(b[k])[:60])
            ma = {m["name"]: m for m in a["models"]}
            mb = {m["name"]: m for m in b["models"]}
            print("      models: same names:", list(ma) == list(mb), "; keys added per model:",
                  sorted({k for m in mb.values() for k in m} - {k for m in ma.values() for k in m}),
                  "; a value changed:", any(ma[n].get(k) != mb[n].get(k) for n in ma for k in ma[n]))
    print("== plain goose run with the pasted secret:", goose_run("kenari", "glm-5-2"))
    print("== kenari sync goose:", *kenari("sync", "goose"))
    print("== kenari remove goose:", *kenari("remove", "goose"))
    left = subprocess.run(["grep", "-rl", key, T + "/home", T + "/kenari"], capture_output=True, text=True).stdout.split()
    print("   files still holding the (revoked) key:", [os.path.relpath(x, T) for x in left] or "none")
    print("   custom_providers left:", sorted(os.listdir(cfg + "/custom_providers")) if os.path.isdir(cfg + "/custom_providers") else "(directory gone)")
finally:
    gw.kill()
    shutil.rmtree(T, ignore_errors=True)
