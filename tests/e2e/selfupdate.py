#!/usr/bin/env python3
"""soundiya-tg 0.1.20: the bot updates itself from its own release, end to end.

The bot runs from its install folder; /updates shows the newer release with "Обновить бота". A
release whose SHA256SUMS does not match is refused and nothing changes. A good one is checked,
the installed files go to prev/, a note is left and the watchdog runs the new install.sh; the new
version's word (self-update.ok) keeps it. Without the word in time the watchdog puts the saved
files back with their own install.sh, and the bot that starts next reports why. The new version,
started with the note, gives the word and reports success. "Пропустить" is remembered. A bot run
from elsewhere has no button.
"""
import hashlib, io, json, os, shutil, socket, subprocess, sys, tarfile, threading, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

BIN, WORK = os.path.abspath(sys.argv[1]), sys.argv[2]
TOKEN = "123456:AAbbCCddEEffGGhhIIjjKKllMMnnOOpp_-"
OWNER = 42
NEW = "9.9.9"
TAG = "v" + NEW
PACKAGE = f"soundiya-tg-armv7-{TAG}.tar.gz"
DIR = os.path.join(WORK, "install")
EVENTS = os.path.join(WORK, "events")
SOCK = os.path.join(WORK, "s.sock")
STAGE, LOG = "/tmp/soundiya-tg-self", "/tmp/soundiya-tg-self.log"
VERSION = subprocess.run([BIN, "version"], capture_output=True, text=True).stdout.split()[-1]
for path in (EVENTS, LOG, os.path.join(WORK, "updates.json")):
    try: os.remove(path)
    except FileNotFoundError: pass
shutil.rmtree(STAGE, ignore_errors=True)

def script(path, body):
    open(path, "w").write("#!/bin/sh\n" + body); os.chmod(path, 0o755)

# The installed bot: this binary and stand-ins for its scripts; install.sh only records a run.
shutil.rmtree(DIR, ignore_errors=True); os.makedirs(DIR, mode=0o700)
shutil.copy2(BIN, os.path.join(DIR, "soundiya-tg"))
for name in ("run.sh", "start.sh", "stop.sh", "S99soundiya-tg"):
    script(os.path.join(DIR, name), "true\n")
script(os.path.join(DIR, "install.sh"), f'echo "previous install.sh from $(basename "$(dirname "$0")")" >> {EVENTS}\n')

def release(word, bad_sum=False):
    """The release files: the stand-in binary answers `version`; its install.sh records the
    install and, with `word`, says the new version runs, as the new bot would."""
    files = {
        "soundiya-tg": f"#!/bin/sh\n[ \"$1\" = version ] && echo 'soundiya-tg {NEW}'\n".encode(),
        "install.sh": (f"#!/bin/sh\necho 'installed {NEW}' >> {EVENTS}\n" + (f"touch {DIR}/self-update.ok\n" if word else "")).encode(),
    }
    files.update({n: b"#!/bin/sh\ntrue\n" for n in ("run.sh", "start.sh", "stop.sh", "S99soundiya-tg")})
    files["SHA256SUMS"] = "".join(f"{hashlib.sha256(b).hexdigest()}  {n}\n" for n, b in files.items()).encode()
    buf = io.BytesIO()
    with tarfile.open(fileobj=buf, mode="w:gz") as tar:
        folder = tarfile.TarInfo("soundiya-tg"); folder.type = tarfile.DIRTYPE; folder.mode = 0o755
        tar.addfile(folder)
        for n, b in files.items():
            info = tarfile.TarInfo("soundiya-tg/" + n); info.size = len(b); info.mode = 0o755
            tar.addfile(info, io.BytesIO(b))
    archive = buf.getvalue()
    digest = hashlib.sha256(b"something else" if bad_sum else archive).hexdigest()
    return {PACKAGE: archive, "SHA256SUMS": f"{digest}  {PACKAGE}\n".encode()}

gh = {"files": release(True, bad_sum=True)}
calls, lock = [], threading.Lock()
st = {"n": 0, "id": 100, "queue": []}
player = {"state": "playing", "index": 1, "position": 3, "repeat": False, "sleep": None, "signed_in": True,
          "volume": 50, "queue": [{"id": 1, "artist": "A", "title": "T", "duration": 100}]}

def soundiya():
    if os.path.exists(SOCK): os.remove(SOCK)
    srv = socket.socket(socket.AF_UNIX); srv.bind(SOCK); srv.listen(8)
    while True:
        c, _ = srv.accept()
        try:
            line = c.recv(4096).decode().strip()
            c.sendall(("OK " + json.dumps(player) if line.startswith("STATE") else "OK sent").encode() + b"\n")
        except OSError:
            pass  # the bot hung up: it is being stopped
        finally:
            c.close()

def user(uid): return {"id": uid, "is_bot": False, "first_name": "X"}
def msg(text): return {"message": {"message_id": 1, "date": 0, "chat": {"id": OWNER, "type": "private"}, "from": user(OWNER), "text": text}}
def cb(data, mid): return {"callback_query": {"id": "q-" + data, "from": user(OWNER), "chat_instance": "1", "data": data,
                                              "message": {"message_id": mid, "date": 0, "chat": {"id": OWNER, "type": "private"}}}}
def tg(update):
    with lock: st["queue"].append(update)

class H(BaseHTTPRequestHandler):
    def log_message(self, *a): pass
    def reply(self, obj, code=200, raw=None):
        out = raw if raw is not None else json.dumps(obj).encode()
        self.send_response(code); self.send_header("Content-Length", str(len(out))); self.end_headers(); self.wfile.write(out)
    def do_GET(self):
        with lock: calls.append(("GET", self.path, None))
        if self.path == "/repos/genaRijoff/soundiya-tg/releases/latest":
            return self.reply({"tag_name": TAG, "html_url": f"https://github.com/genaRijoff/soundiya-tg/releases/tag/{TAG}"})
        prefix = f"/genaRijoff/soundiya-tg/releases/download/{TAG}/"
        if self.path.startswith(prefix) and self.path[len(prefix):] in gh["files"]:
            self.send_response(302); self.send_header("Location", "/storage/" + self.path[len(prefix):])
            self.send_header("Content-Length", "0"); self.end_headers(); return
        if self.path.startswith("/storage/") and self.path[9:] in gh["files"]:
            return self.reply(None, raw=gh["files"][self.path[9:]])
        self.reply({}, 404)
    def do_POST(self):
        m = self.path.rsplit("/", 1)[1]; body = json.loads(self.rfile.read(int(self.headers["Content-Length"])) or b"{}")
        with lock: calls.append((time.time(), m, body))
        res = True
        if m == "getMe": res = {"id": 1, "is_bot": True, "first_name": "b", "username": "b_bot"}
        elif m == "getUpdates":
            time.sleep(0.3)
            with lock: q, st["queue"] = st["queue"], []
            res = []
            for u in q:
                st["n"] += 1; u["update_id"] = st["n"]; res.append(u)
        elif m in ("sendMessage", "editMessageText"):
            with lock: mid = st["id"]; st["id"] += 1
            res = {"message_id": body.get("message_id", mid), "date": 0, "chat": {"id": body["chat_id"], "type": "private"}}
        self.reply({"ok": True, "result": res})

class Server(ThreadingHTTPServer):
    def handle_error(self, request, address):
        # A bot stopped in the middle of a long poll hangs up: not a failure of the test.
        if not isinstance(sys.exc_info()[1], (BrokenPipeError, ConnectionResetError)):
            super().handle_error(request, address)

threading.Thread(target=soundiya, daemon=True).start()
http = Server(("127.0.0.1", 0), H); threading.Thread(target=http.serve_forever, daemon=True).start()
base = f"http://127.0.0.1:{http.server_address[1]}"
cfg = os.path.join(WORK, "config.json")
json.dump({"token": TOKEN, "users": [OWNER], "api": base, "github_api": base, "github_raw": base,
           "github_download": base, "install_dir": DIR, "update_wait": 5}, open(cfg, "w")); os.chmod(cfg, 0o600)

fails, logs = [], []
def check(c, w): print(("ok   " if c else "FAIL ") + w); c or fails.append(w)
def wait(cond, seconds=15):
    end = time.time() + seconds
    while time.time() < end:
        if cond(): return True
        time.sleep(0.1)
    return False
def posts(method):
    with lock: return [b for c in calls if c[0] != "GET" for (_, m, b) in [c] if m == method]
def texts(): return [b.get("text", "") for b in posts("sendMessage") + posts("editMessageText")]
def events(): return open(EVENTS).read() if os.path.exists(EVENTS) else ""
def exists(name): return os.path.exists(os.path.join(DIR, name))

class Bot:
    def __init__(self, binary):
        self.met = len(posts("getMe"))
        self.p = subprocess.Popen([binary, "run", "--config", cfg, "--socket", SOCK], stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        wait(lambda: len(posts("getMe")) > self.met); time.sleep(1)
    def stop(self):
        self.p.terminate(); _, err = self.p.communicate(timeout=10); logs.append(err)

time.sleep(0.3)
installed = os.path.join(DIR, "soundiya-tg")

# 1: the offer; a release with a wrong SHA-256 changes nothing; a good one is installed and kept.
bot = Bot(installed)
tg(msg("/updates"))
check(wait(lambda: any("u:b:" + TAG in json.dumps(b.get("reply_markup", {})) for b in posts("sendMessage"))),
      "/updates offers the newer bot release with a button")
offer = next(b for b in posts("sendMessage") if "u:b:" + TAG in json.dumps(b.get("reply_markup", {})))
check(f"🤖 Бот: {VERSION} → 🆕" in offer["text"] and NEW in offer["text"], f"and shows both versions ({VERSION} → {NEW})")
MID = 555
tg(cb("u:b:" + TAG, MID))
check(wait(lambda: any("❌ Бот не обновлён" in t for t in texts())), "a wrong SHA-256: the update is refused")
check(any("SHA256SUMS" in t for t in texts() if "❌" in t), "and says why")
check(not events() and not exists("prev") and not exists("self-update.json") and not os.path.exists(STAGE),
      "nothing installed, saved or left behind")
gh["files"] = release(True)
tg(cb("u:b:" + TAG, MID))
check(wait(lambda: any(t.startswith("⏳ Ставлю " + NEW) for t in texts())), "a good release: «ставлю, бот перезапускается»")
check(wait(lambda: "installed " + NEW in events() and not os.path.exists(STAGE)), "the watchdog ran the new install.sh")
log = open(LOG).read() if os.path.exists(LOG) else ""
check(NEW + " is running" in log and not exists("prev") and not exists("self-update.ok"), "the new version's word keeps it; prev/ is dropped")
note = json.load(open(os.path.join(DIR, "self-update.json"))) if exists("self-update.json") else {}
check(note == {"from": VERSION, "to": NEW, "chat": OWNER, "message": MID}, f"the note says what and where to report ({note})")
check(oct(os.stat(os.path.join(DIR, "self-update.json")).st_mode & 0o777) == "0o600" if note else False, "the note is private")
check(sum(1 for c in calls if c[0] == "GET" and c[1] == "/storage/" + PACKAGE) == 2, "the package was downloaded for each press")
bot.stop()

# 2: the new version never gives its word: the saved files go back with their own install.sh.
open(EVENTS, "w").close()
bot = Bot(installed)
check(exists("self-update.json"), "a bot that is neither version leaves an update under way alone")
gh["files"] = release(False)
tg(cb("u:b:" + TAG, MID))
check(wait(lambda: "previous install.sh from prev" in events(), 20), "no word in 5 s: the previous install.sh runs from prev/")
check(events().startswith("installed " + NEW), "after the new one")
failed = open(os.path.join(DIR, "self-update.failed")).read() if exists("self-update.failed") else ""
check("не отозвалась за 5 с" in failed, f"why is written down ({failed.strip()})")
check(wait(lambda: not exists("prev") and not os.path.exists(STAGE)), "prev/ and the stage folder are removed")
bot.stop()

# 3: the bot put back reports it in the same message.
edits_before = len(posts("editMessageText"))
bot = Bot(installed)
check(wait(lambda: any(b["message_id"] == MID and "❌ Бот не обновлён до " + NEW in b["text"] for b in posts("editMessageText")[edits_before:])),
      "the previous version reports the rollback in the button's message")
report = next((b["text"] for b in posts("editMessageText")[edits_before:] if "❌" in b["text"]), "")
check("не отозвалась за 5 с" in report and f"прежняя версия, {VERSION}" in report, "with why and which version runs")
check(not exists("self-update.json") and not exists("self-update.failed"), "and forgets the update")
tg(cb("u:k:" + TAG, MID))
check(wait(lambda: any("не обновляю" in t for t in texts())), "«Пропустить»: not offered again")
seen = json.load(open(os.path.join(WORK, "updates.json"))) if os.path.exists(os.path.join(WORK, "updates.json")) else {}
check(seen.get("bot_skipped") == TAG, "the skip is remembered")
bot.stop()

# 4: the new version, started with the note, gives the word and reports success. Run from
# elsewhere, the bot has no update button.
json.dump({"from": "0.1.0", "to": VERSION, "chat": OWNER, "message": 777}, open(os.path.join(DIR, "self-update.json"), "w"))
bot = Bot(BIN)
check(wait(lambda: any(b["message_id"] == 777 and b["text"] == f"✅ Бот обновлён: 0.1.0 → {VERSION}" for b in posts("editMessageText"))),
      "the new version reports success in the button's message")
check(exists("self-update.ok") and not exists("self-update.json"), "and gives the watchdog its word")
sent = len(posts("sendMessage"))
tg(msg("/updates"))
check(wait(lambda: len(posts("sendMessage")) > sent), "/updates answers")
last = posts("sendMessage")[-1]
check("Кнопкой не обновить" in last["text"] and "u:b:" not in json.dumps(last.get("reply_markup", {})),
      "run from elsewhere: no update button")
bot.stop()

err = "\n".join(logs)
check(TOKEN not in err, "the token is not in the log")
check("self-update: " + VERSION + " → " + NEW + ": handed to the watchdog" in err, "the log tells the handover")
print("--- log"); print(err.strip())
print("all passed" if not fails else f"{len(fails)} failed"); sys.exit(1 if fails else 0)
