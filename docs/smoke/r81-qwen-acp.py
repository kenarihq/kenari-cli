# Drives `<command> --acp` (Qwen Code) over stdio: initialize, then session/new, and prints the
# model labels the session offers. CWD (environment) is the session directory.
import json, subprocess, sys, time, os, threading
cmd = sys.argv[1:]
p = subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True, cwd=os.environ["CWD"])
out = []
def rd():
    for line in p.stdout:
        out.append(line)
t = threading.Thread(target=rd, daemon=True); t.start()
def send(o):
    p.stdin.write(json.dumps(o) + "\n"); p.stdin.flush()
send({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":1,"clientCapabilities":{}}})
time.sleep(4)
send({"jsonrpc":"2.0","id":2,"method":"session/new","params":{"cwd":os.environ["CWD"],"mcpServers":[]}})
deadline = time.time() + 40
while time.time() < deadline:
    if any('"id":2' in l.replace(' ','') for l in out): break
    time.sleep(0.5)
p.kill()
for l in out:
    try: o = json.loads(l)
    except Exception: continue
    if o.get("id") == 2:
        if "error" in o: print("session/new error:", json.dumps(o["error"])[:300]); continue
        models = o["result"].get("models", {})
        print("currentModelId:", models.get("currentModelId"))
        for m in models.get("availableModels", []):
            print("  modelId=%r name=%r" % (m["modelId"], m["name"]))
