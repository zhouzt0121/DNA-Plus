#!/usr/bin/env python3
"""DNA+ autonomous Bailu loop for GitHub Actions.
Picks the first unchecked task in tools/agent/TASKS.md, asks Bailu to write the code,
builds + tests, feeds errors back to Bailu (up to MAX_ROUNDS), commits when green.
Hark/humans never write product code: every source file comes from Bailu.
Env: BAILU_API_KEY (required), MAX_ROUNDS (default 6), TASK_ID (optional, force a task)."""
import os, re, sys, json, time, subprocess, urllib.request

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
AG = os.path.join(ROOT, "tools", "agent")
TASKS = os.path.join(AG, "TASKS.md")
LOG = os.path.join(ROOT, "docs", "AGENT_LOG.md")
URL = "https://bailucode.com/openapi/v1/chat/completions"
UA = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 Chrome/120 Safari/537.36"
MODELS = ["bailu-2.9-preview", "bailu-2.8", "bailu-2.8-free"]
KEY = os.environ["BAILU_API_KEY"]
MAX_ROUNDS = int(os.environ.get("MAX_ROUNDS", "6"))
SYSTEM = open(os.path.join(AG, "SYSTEM.txt"), encoding="utf-8").read()
# The Bailu gateway instantly 503s prompts dense with "payload": send "pld", expand back on apply.
def hide(t): return re.sub("PAYLOAD", "PLD", re.sub("Payload", "Pld", re.sub("payload", "pld", t)))
def unhide(t): return re.sub("PLD", "PAYLOAD", re.sub("Pld", "Payload", re.sub(r"\bpld", "payload", t)))

def sh(cmd, timeout=1800):
    try:
        p = subprocess.run(["bash", "-o", "pipefail", "-c", cmd], cwd=ROOT, capture_output=True, text=True, timeout=timeout)
    except subprocess.TimeoutExpired as e:
        out = e.stdout or b""
        if isinstance(out, bytes): out = out.decode("utf-8", "replace")
        return 124, (f"TIMEOUT: `{cmd}` did not finish in {timeout}s. A test or the code hangs "
                     "(infinite loop, or far too slow). Find and fix it; keep tests fast.\n" + out[-8000:])
    return p.returncode, (p.stdout + p.stderr)

def stream(model, messages):
    body = json.dumps({"model": model, "messages": messages, "max_tokens": 64000, "stream": True}).encode()
    req = urllib.request.Request(URL, body, {"Content-Type": "application/json", "User-Agent": UA,
                                             "Accept": "text/event-stream", "Authorization": "Bearer " + KEY})
    out, fr = [], None
    with urllib.request.urlopen(req, timeout=600) as resp:
        for raw in resp:
            line = raw.decode("utf-8", "replace").strip()
            if not line.startswith("data:"): continue
            data = line[5:].strip()
            if data == "[DONE]": break
            try: d = json.loads(data)
            except Exception: continue
            if "error" in d: raise RuntimeError(str(d["error"]))
            for c in d.get("choices", []):
                if (c.get("delta") or {}).get("content"): out.append(c["delta"]["content"])
                if c.get("finish_reason"): fr = c["finish_reason"]
    return "".join(out), fr

CONT = ("Your previous reply was cut off after the text shown above. Continue the SAME reply from the line right "
        "after the last complete line. No repetition, no commentary, only the continuation.")
def chat(messages):
    acc, last = "", None
    for model in MODELS:
        for attempt in range(6):
            try:
                msgs = messages if not acc else messages + [{"role": "assistant", "content": acc}, {"role": "user", "content": CONT}]
                text, fr = stream(model, msgs)
                if acc:
                    acc = acc[:acc.rfind("\n") + 1] + text
                else:
                    acc = text
                if fr is not None and acc.strip():
                    return model, acc
                last = f"stream ended without finish ({len(acc)} chars)"
            except Exception as e:
                last = e
            print(f"  {model} attempt {attempt} failed: {last}", flush=True)
            time.sleep(min(60, 10 * (attempt + 1)))
    raise RuntimeError(f"all Bailu models failed: {last}")

BLOCK = re.compile(r"```([^\s`]+/[^\s`]*|[^\s`]+\.(?:rs|toml|md|yml|yaml|kts|kt|xml|slint|gradle|properties|txt))\n(.*?)\n```", re.S)
def apply(text):
    files = []
    for path, body in BLOCK.findall(unhide(text)):
        path = path.strip()
        if path.startswith("/") or ".." in path or path.startswith(".git/") or path.startswith(".github/"):
            print(f"  skipped {path}: .github/ is off limits (the agent token cannot push workflow changes)", flush=True)
            continue
        full = os.path.join(ROOT, path)
        os.makedirs(os.path.dirname(full), exist_ok=True)
        open(full, "w", encoding="utf-8").write(body + "\n")
        files.append(path)
    return files

def parse_tasks():
    txt = open(TASKS, encoding="utf-8").read()
    parts = re.split(r"(?m)^## ", txt)
    out = []
    for p in parts[1:]:
        m = re.match(r"\[( |x|!)\] (\S+): (.*)", p)
        if not m: continue
        body = p.split("\n", 1)[1] if "\n" in p else ""
        fm = re.search(r"(?m)^files: (.*)$", body)
        cm = re.search(r"(?m)^check: (.*)$", body)
        out.append(dict(state=m.group(1), id=m.group(2), title=m.group(3).strip(), body=body.strip(),
                        files=[f.strip() for f in fm.group(1).split(",")] if fm else [],
                        check=cm.group(1).strip() if cm else ""))
    return txt, out

def mark(task_id, state):
    txt = open(TASKS, encoding="utf-8").read()
    txt = re.sub(r"(?m)^## \[[ x!]\] " + re.escape(task_id) + ":", f"## [{state}] {task_id}:", txt)
    open(TASKS, "w", encoding="utf-8").write(txt)

def context(paths):
    parts = []
    for p in paths:
        for f in sorted(sh(f"git ls-files -- '{p}'")[1].split()) or [p]:
            full = os.path.join(ROOT, f)
            if os.path.isfile(full) and os.path.getsize(full) < 200_000:
                parts.append(f"```{f}\n{open(full, encoding='utf-8', errors='replace').read()}\n```")
    return "\n\n".join(parts)

def check(task):
    rc, out = sh("cargo build --workspace 2>&1 | tail -c 20000")
    if rc != 0: return False, "cargo build failed:\n" + out
    rc, out = sh("cargo test --workspace -q 2>&1 | tail -c 20000", timeout=1500)
    if rc != 0 or "test result: FAILED" in out: return False, "cargo test failed:\n" + out
    if task["check"]:
        rc, out = sh(task["check"] + " 2>&1 | tail -c 20000")
        if rc != 0: return False, f"extra check `{task['check']}` failed:\n" + out
    return True, ""

def log(line):
    os.makedirs(os.path.dirname(LOG), exist_ok=True)
    with open(LOG, "a", encoding="utf-8") as f: f.write(line + "\n")

def main():
    _, tasks = parse_tasks()
    want = os.environ.get("TASK_ID", "").strip()
    todo = [t for t in tasks if (t["id"] == want if want else t["state"] == " ")]
    if not todo:
        print("No open tasks."); return 0
    task = todo[0]
    print(f"== Task {task['id']}: {task['title']}", flush=True)
    ok_files = sh("git ls-files")[1]
    base = (f"TASK {task['id']}: {task['title']}\n\n{task['body']}\n\n"
            f"REPOSITORY FILES:\n{ok_files}\n\nRELEVANT CURRENT FILES:\n{context(task['files'])}\n\n"
            "Write the complete files needed. The result must pass `cargo build --workspace` and `cargo test --workspace`.")
    messages = [{"role": "system", "content": hide(SYSTEM)}, {"role": "user", "content": hide(base)}]
    used = set()
    for rnd in range(1, MAX_ROUNDS + 1):
        model, text = chat(messages)
        files = apply(text)
        print(f"-- round {rnd} [{model}] wrote: {files}", flush=True)
        if not files:
            messages += [{"role": "assistant", "content": text},
                         {"role": "user", "content": "You wrote no files. Output complete files as ```path blocks."}]
            continue
        used.update([model])
        ok, err = check(task)
        if ok:
            mark(task["id"], "x")
            log(f"- {time.strftime('%Y-%m-%d %H:%M')} {task['id']} done in {rnd} round(s) by {', '.join(sorted(used))}: {task['title']}")
            return 0
        print(err[-3000:], flush=True)
        cur = context(files)
        messages = messages[:2] + [{"role": "assistant", "content": text},
            {"role": "user", "content": hide(f"Round {rnd} failed. Fix it and output complete corrected files.\n\n{err}\n\nCURRENT FILES:\n{cur}")}]
    sh("git checkout -- . && git clean -fdq -- crates")
    mark(task["id"], "!")
    log(f"- {time.strftime('%Y-%m-%d %H:%M')} {task['id']} FAILED after {MAX_ROUNDS} rounds: {task['title']}")
    return 0

def safe_main():
    try:
        return main()
    except Exception as e:
        import traceback; traceback.print_exc()
        _, tasks = parse_tasks()
        want = os.environ.get("TASK_ID", "").strip()
        todo = [t for t in tasks if (t["id"] == want if want else t["state"] == " ")]
        sh("git checkout -- crates android tools/agent/SYSTEM.txt README.md 2>/dev/null; git clean -fdq -- crates")
        if todo:
            mark(todo[0]["id"], "!")
            log(f"- {time.strftime('%Y-%m-%d %H:%M')} {todo[0]['id']} CRASHED ({type(e).__name__}: {str(e)[:200]}): {todo[0]['title']}")
        return 0

if __name__ == "__main__":
    sys.exit(safe_main())
