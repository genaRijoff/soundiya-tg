#!/usr/bin/env python3
"""soundiya-tg 0.1.27: the panel's «Система», end to end.

The bot writes its log as on the speaker (both outputs appended to a file), every line stamped
with the time. «Графики» get the points of a period. «Логи» show the end of the bot's and
soundiya's logs with everything personal masked on the speaker — Telegram ids, the bot's @name,
addresses, tokens, keys, names the bot knows, what people said to Alice, playlist names — so
none of it reaches the browser; a search and «Только ошибки» filter them. The report has the same
masks, as a file and as a document sent to the owner in Telegram (not twice in a row).
«Обновления» show both releases with the bot's notes; the bot cannot update itself where it was
not installed; soundiya is installed as the button in Telegram does it, and the page learns how
it went. A new PIN signs everyone out and goes to the owner in Telegram.
Pass --keep to leave the bot running for screenshots (prints the PIN; nothing is installed).
"""
import email.parser, email.policy, hashlib, http.client, json, os, re, socket, subprocess, sys, threading, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

BIN, WORK = sys.argv[1], sys.argv[2]
KEEP = "--keep" in sys.argv
TOKEN = "123456:AAbbCCddEEffGGhhIIjjKKllMMnnOOpp_-"
SECRET = "AAbbCCddEEffGGhhIIjjKKllMMnnOOpp_-"
OWNER, LISTENER = 42, 5123456742
PORT, PIN = 18766, "135790"
SOCK = os.path.join(WORK, "s.sock")
BOT_LOG, SDY_LOG = os.path.join(WORK, "bot.log"), os.path.join(WORK, "soundiya.log")
TAG, BOT_TAG = "v0.1.11-bot", "v9.9.9"
AU_DIR = os.path.join(WORK, "autoupdate")
for f in ("access.json", "updates.json", "panel.json", "gemini-keys.json", "gemini-limits.json", "bot.log", "soundiya.log"):
    try: os.remove(os.path.join(WORK, f))
    except FileNotFoundError: pass
os.makedirs(AU_DIR, exist_ok=True)
for f in ("update.log",):
    try: os.remove(os.path.join(AU_DIR, f))
    except FileNotFoundError: pass

def private(path, obj):
    json.dump(obj, open(path, "w")); os.chmod(path, 0o600)
private(os.path.join(WORK, "access.json"), {"listeners": [{"id": LISTENER, "name": "Маша🌸"}], "muted": [], "panel": True})
private(os.path.join(WORK, "panel.json"), {"pin": PIN, "sessions": []})

# Made-up lines, as the bot (before this start) and soundiya write them.
open(BOT_LOG, "w").write(
    "2026-01-02 03:04:05 bot: access request from user 5123456742\n"
    "2026-01-02 03:04:06 panel: signed in from 192.168.1.23\n"
    "2026-01-02 03:04:07 telegram: error for url (https://api.telegram.org/bot123456789:AAbbCCddEEffGGhhIIjjKKllMMnnOOpp_-/getUpdates): failed\n"
    "2026-01-02 03:04:08 gemini: key AIzaSyB-goodgoodgoodgoodgoodgoodgoo02 refused\n"
    "2026-01-02 03:04:09 updates: mail from someone@example.org\n")
open(SDY_LOG, "w").write(
    "soundiya 0.1.10 (v0.1.10-bot)\n"
    "voice: heard 'передай Маше что я скоро' -> Message { to: \"Маше\", text: \"я скоро\" }\n"
    "say: 'Маше: я скоро'\n"
    "playlist: Песни для Нины (12 tracks)\n"
    "speaker: hello Маша🌸\n"
    "soundcloud: playing Quiet Harbour (aac 160)\n"
    "HTTP 403 after 812 ms\n"
    "player: track at 48000 Hz, device stays at 44100 Hz\n")

# The releases, as in update.py: the fork's soundiya and the bot's own.
files = {n: f"#!/bin/sh\n# {n}\n".encode() for n in ("install.sh", "run.sh", "start.sh", "stop.sh", "S99soundiya")}
files["soundiya"] = b"BUILD-" + TAG.encode()
files["SHA256SUMS"] = "".join(f"{hashlib.sha256(b).hexdigest()}  {n}\n" for n, b in files.items()).encode()
soundiya_bin = os.path.join(WORK, "soundiya-bin")
open(soundiya_bin, "w").write("#!/bin/sh\n[ \"$1\" = version ] && echo 'soundiya 0.1.10 (v0.1.10-bot)'\n"); os.chmod(soundiya_bin, 0o755)
autoupdate = os.path.join(AU_DIR, "soundiya-autoupdate.sh")
open(autoupdate, "w").write(f"""#!/bin/sh
here=$(dirname "$0")
[ "$1" = once ] && [ "$SU_AUTO_INSTALL" = 1 ] && [ -d "$SU_SOURCE" ] || exit 2
cd "$SU_SOURCE" && sha256sum -c SHA256SUMS >/dev/null 2>&1 || {{ echo "checksums failed" >> "$here/update.log"; exit 1; }}
echo "installed $(cat soundiya) from 192.168.1.77" >> "$here/update.log"
printf '#!/bin/sh\\necho "soundiya 0.1.11 ({TAG})"\\n' > {soundiya_bin}
""")

player = {"state": "playing", "index": 1, "position": 3, "repeat": False, "sleep": None, "signed_in": True, "volume": 40,
          "voice": False, "queue": [{"id": i, "artist": "Night Ferry", "title": f"Awake {i}", "duration": 100} for i in range(1, 4)]}
received, calls, docs, lock = [], [], [], threading.Lock()

def soundiya():
    if os.path.exists(SOCK): os.remove(SOCK)
    srv = socket.socket(socket.AF_UNIX); srv.bind(SOCK); srv.listen(16)
    while True:
        c, _ = srv.accept()
        try:
            line = c.recv(65536).decode().strip(); cmd = line.split(" ")[0]
            if cmd != "STATE":
                with lock: received.append(line)
            c.sendall(("OK " + json.dumps(player) if cmd == "STATE" else "OK sent").encode() + b"\n")
        except OSError:
            pass
        finally:
            c.close()

def multipart(headers, body):
    msg = email.parser.BytesParser(policy=email.policy.HTTP).parsebytes(
        b"Content-Type: " + headers["Content-Type"].encode() + b"\r\n\r\n" + body)
    out = {}
    for part in msg.iter_parts():
        name = part.get_param("name", header="content-disposition")
        out[name] = (part.get_filename(), part.get_payload(decode=True))
    return out

class H(BaseHTTPRequestHandler):
    def log_message(self, *a): pass
    def reply(self, obj, code=200, raw=None):
        out = raw if raw is not None else json.dumps(obj).encode()
        self.send_response(code); self.send_header("Content-Length", str(len(out))); self.end_headers(); self.wfile.write(out)
    def do_GET(self):
        with lock: calls.append(("GET", self.path, None))
        if self.path == "/repos/genaRijoff/soundiya-tg/releases/latest":
            return self.reply({"tag_name": BOT_TAG, "html_url": f"https://github.com/genaRijoff/soundiya-tg/releases/tag/{BOT_TAG}",
                               "name": "9.9.9 — тест", "body": "- 📈 **Графики** за сутки\n- Логи с `масками`\n\nОбновиться: `/updates` → **🤖 Обновить**.\n"})
        if self.path == "/repos/genaRijoff/soundiya/releases/latest":
            return self.reply({"tag_name": TAG, "html_url": f"https://github.com/genaRijoff/soundiya/releases/tag/{TAG}", "body": None})
        if self.path == f"/genaRijoff/soundiya/{TAG}/src/control.rs":
            return self.reply(None, raw=b'match x { "STATE" => 1 }')
        prefix = f"/genaRijoff/soundiya/releases/download/{TAG}/"
        if self.path.startswith(prefix) and self.path[len(prefix):] in files:
            return self.reply(None, raw=files[self.path[len(prefix):]])
        self.reply({}, 404)
    def do_POST(self):
        m = self.path.rsplit("/", 1)[1]
        raw = self.rfile.read(int(self.headers["Content-Length"]))
        if m == "sendDocument":
            parts = multipart(self.headers, raw)
            with lock: docs.append(parts)
            body = {"chat_id": int(parts["chat_id"][1])}
        else:
            body = json.loads(raw or b"{}")
        with lock: calls.append(("POST", m, body))
        res = True
        if m == "getMe": res = {"id": 1, "is_bot": True, "first_name": "b", "username": "some_home_bot"}
        elif m == "getChat": res = {"id": body["chat_id"], "type": "private", "first_name": "Owner"}
        elif m == "getUpdates": time.sleep(1); res = []
        elif m in ("sendMessage", "editMessageText", "sendDocument"):
            res = {"message_id": 7, "date": 0, "chat": {"id": body["chat_id"], "type": "private"}}
        self.reply({"ok": True, "result": res})

threading.Thread(target=soundiya, daemon=True).start()
srv = ThreadingHTTPServer(("127.0.0.1", 0), H); threading.Thread(target=srv.serve_forever, daemon=True).start()
base = f"http://127.0.0.1:{srv.server_address[1]}"
cfg = os.path.join(WORK, "config.json")
private(cfg, {"token": TOKEN, "users": [OWNER], "api": base, "github_api": base, "github_raw": base, "github_download": base,
              "autoupdate": autoupdate, "soundiya_bin": soundiya_bin, "install_dir": os.path.join(WORK, "not-installed"),
              "panel_port": PORT, "bot_log": BOT_LOG, "soundiya_log": SDY_LOG})
time.sleep(0.3)
# As run.sh starts it: both outputs appended to the log.
logfile = open(BOT_LOG, "a")
p = subprocess.Popen([BIN, "run", "--config", cfg, "--socket", SOCK], stdout=logfile, stderr=logfile)

fails = []
def check(c, w): print(("ok   " if c else "FAIL ") + w); c or fails.append(w)

HOST = f"127.0.0.1:{PORT}"
def req(method, path, body=None, cookie=None):
    h = {"Host": HOST}
    if body is not None: h.update({"Origin": f"http://{HOST}", "Content-Type": "application/json"})
    if cookie: h["Cookie"] = cookie
    c = http.client.HTTPConnection("127.0.0.1", PORT, timeout=60)
    data = json.dumps(body).encode() if body is not None else None
    c.putrequest(method, path, skip_host=True, skip_accept_encoding=True)
    for k, v in h.items(): c.putheader(k, v)
    if data is not None: c.putheader("Content-Length", str(len(data)))
    try:
        c.endheaders(data); r = c.getresponse(); text = r.read().decode(errors="replace")
    except OSError as e:
        return 0, {}, str(e)
    finally:
        c.close()
    return r.status, dict((k.lower(), v) for k, v in r.getheaders()), text

def wait(cond, secs=10):
    end = time.time() + secs
    while time.time() < end:
        if cond(): return True
        time.sleep(0.25)
    return False

def listening():
    try: socket.create_connection(("127.0.0.1", PORT), timeout=1).close(); return True
    except OSError: return False

# Nothing personal may reach the browser, a report or Telegram.
PERSONAL = ["5123456742", "192.168.1.23", "192.168.1.77", SECRET, "AIzaSyB-good", "some_home_bot", "someone@example.org",
            "Маше", "Маша", "Нины", "я скоро"]
def leaks(text): return [w for w in PERSONAL if w in text]

try:
    check(wait(listening, 15), "the panel is on (access.json says so)")
    s, h, body = req("POST", "/api/login", {"pin": PIN})
    sid = re.search(r"sid=([0-9a-f]+)", h.get("set-cookie", ""))
    check(s == 200 and sid, "signed in with the PIN")
    sid = "sid=" + sid.group(1) if sid else ""
    check(req("POST", "/api/logs", {"src": "bot"})[0] == 401, "without a session: no logs")

    # «Графики»
    s, _, body = req("POST", "/api/stats", {"range": 3600}, sid); st = json.loads(body) if s == 200 else {}
    check(s == 200 and isinstance(st.get("points"), list) and len(st["points"]) >= 1 and st.get("range") == 3600, f"the points of an hour ({len(st.get('points', []))})")
    pt = st["points"][-1] if st.get("points") else {}
    check(set(pt) >= {"at", "cpu", "own", "mem", "wifi", "temp"}, "each point: time, processor, our share, memory, Wi-Fi, temperature")
    check(req("POST", "/api/stats", {"range": 1234}, sid)[0] == 400, "an unknown period is refused")
    check(req("POST", "/api/stats", {"range": 3600, "x": 1}, sid)[0] == 400, "unknown fields are refused")

    # «Логи»: the bot's own, stamped lines, and those written before.
    check(wait(lambda: "panel: listening on port" in open(BOT_LOG).read()), "the bot writes its log")
    stamped = [l for l in open(BOT_LOG).read().splitlines() if "panel: listening on port" in l]
    check(stamped and re.match(r"^\d{4}-\d\d-\d\d \d\d:\d\d:\d\d panel: listening", stamped[0]), f"each line starts with the date and time ({stamped[:1]})")
    s, _, body = req("POST", "/api/logs", {"src": "bot"}, sid); lg = json.loads(body) if s == 200 else {}
    lines = lg.get("lines", [])
    xs = [l["x"] for l in lines]
    check(s == 200 and lg.get("file") == BOT_LOG and len(lines) >= 6, f"the bot's log: {len(lines)} lines")
    check(any(l["x"].startswith("panel: listening") and re.match(r"^\d\d:\d\d:\d\d$", l.get("t", "")) for l in lines), "today's lines show the time")
    check(any(l.get("t") == "02.01 03:04:05" for l in lines), "older lines show the day too")
    check(any("running as @•••" in x for x in xs), "the bot's @name is masked")
    check("bot: access request from user •••42" in xs, "a Telegram id is masked")
    check("panel: signed in from •••.23" in xs, "an address is masked")
    check(any("api.telegram.org/bot•••/getUpdates" in x for x in xs), "a token in a link is masked")
    check("gemini: key …oo02 refused" in xs, "a Gemini key is masked as everywhere")
    check("updates: mail from •••@•••" in xs, "e-mail is masked")
    check(any(l["l"] == "e" for l in lines if "failed" in l["x"]), "an error is marked")
    check(not leaks(body), f"nothing personal in the answer {leaks(body)}")

    s, _, body = req("POST", "/api/logs", {"src": "soundiya"}, sid); lg = json.loads(body) if s == 200 else {}
    xs = [l["x"] for l in lg.get("lines", [])]
    check("voice: heard «фраза скрыта, 24 знака» -> Message" in xs, "what Alice heard is hidden, the intent kept")
    check("say: «фраза скрыта, 13 знаков»" in xs, "what was said is hidden")
    check("playlist: «название скрыто» (12 tracks)" in xs, "a playlist's name is hidden")
    check("speaker: hello [имя]" in xs, "a listener's name is masked")
    check("soundcloud: playing Quiet Harbour (aac 160)" in xs, "the rest stays as it is")
    check(all("t" not in l for l in lg.get("lines", [])), "soundiya's lines have no time")
    check(not leaks(body), f"nothing personal in soundiya's lines {leaks(body)}")
    s, _, body = req("POST", "/api/logs", {"src": "soundiya", "problems": True}, sid)
    check([l["x"] for l in json.loads(body)["lines"]] == ["HTTP 403 after 812 ms"], "«Только ошибки»")
    s, _, body = req("POST", "/api/logs", {"src": "soundiya", "q": "QUIET"}, sid)
    check([l["x"] for l in json.loads(body)["lines"]] == ["soundcloud: playing Quiet Harbour (aac 160)"], "a search, in any case")
    s, _, body = req("POST", "/api/logs", {"src": "soundiya", "q": "Маше"}, sid)
    check(json.loads(body)["lines"] == [], "what is masked cannot be searched for")
    check(req("POST", "/api/logs", {"src": "etc"}, sid)[0] == 400, "only the two logs")
    check(req("POST", "/api/logs", {"src": "bot", "q": "x" * 101}, sid)[0] == 400, "a search is short")

    # The report: a file, and a document to the owner in Telegram.
    s, h, body = req("POST", "/api/report", {"to": "file"}, sid)
    name = re.search(r'filename="(soundiya-tg-report-\d{4}-\d\d-\d\d-\d{4}\.txt)"', h.get("content-disposition", ""))
    check(s == 200 and h.get("content-type", "").startswith("text/plain") and name, "«Отчёт файлом»: a .txt to download")
    for part in ("== Версии", "бот: ", "soundiya: 0.1.10-bot", "== Состояние", "плеер: playing", "== Графики за час", "== Лог бота", "== Лог soundiya",
                 "! ", "фраза скрыта"):
        check(part in body, f"the report has «{part.strip()}»")
    check(not leaks(body), f"nothing personal in the report {leaks(body)}")
    s, _, body = req("POST", "/api/report", {"to": "telegram"}, sid)
    check(s == 200 and "Telegram" in json.loads(body).get("ok", ""), "«Отчёт в Telegram»")
    check(wait(lambda: len(docs) == 1), "a document went to Telegram")
    d = docs[0] if docs else {}
    text = d.get("document", (None, b""))[1].decode() if d else ""
    check(d and d["chat_id"][1] == str(OWNER).encode() and d["document"][0].endswith(".txt") and "Отчёт" in d["caption"][1].decode(), "to the owner, as a .txt with a caption")
    check("== Лог soundiya" in text and not leaks(text), f"the same report, masked {leaks(text)}")
    s, _, body = req("POST", "/api/report", {"to": "telegram"}, sid)
    check("только что" in json.loads(body).get("error", "") and len(docs) == 1, "not twice in a row")

    # «Обновления»
    s, _, body = req("GET", "/api/updates", None, sid); up = json.loads(body) if s == 200 else {}
    b, sd = up.get("bot", {}), up.get("soundiya", {})
    check(b.get("latest") == "9.9.9" and b.get("newer") is True and b.get("title") == "9.9.9 — тест", "the bot's latest release, newer")
    check(b.get("notes") == ["📈 Графики за сутки", "Логи с масками"], f"its notes as plain lines ({b.get('notes')})")
    check(b.get("can") is False, "this bot cannot replace itself (not installed)")
    check(sd.get("version") == "v0.1.10-bot" and sd.get("tag") == TAG and sd.get("newer") is True and sd.get("state") is True, "soundiya: installed and the latest")
    gets = len([c for c in calls if c[0] == "GET" and c[1].endswith("/releases/latest")])
    req("GET", "/api/updates", None, sid)
    check(len([c for c in calls if c[0] == "GET" and c[1].endswith("/releases/latest")]) == gets, "GitHub is not asked on every look")
    s, _, body = req("POST", "/api/updates", {"do": "bot"}, sid)
    check("не из папки установки" in json.loads(body).get("error", ""), "the bot's update is refused where it was not installed")
    check(req("POST", "/api/updates", {"do": "rm"}, sid)[0] == 400, "only the known actions")
    if not KEEP:
        s, _, body = req("POST", "/api/updates", {"do": "soundiya"}, sid)
        check(s == 200 and json.loads(body).get("job", {}).get("busy") is True, "soundiya's install starts")
        check(req("POST", "/api/updates", {"do": "soundiya"}, sid)[2].count("уже идёт") == 1, "a second one waits")
        def done():
            j = json.loads(req("GET", "/api/updates", None, sid)[2]).get("job", {})
            return not j.get("busy") and j
        check(wait(done, 40), "it finishes")
        up = json.loads(req("GET", "/api/updates", None, sid)[2]); job = up.get("job", {})
        check(job.get("ok") is True and "Готово, бот работает полностью" in job.get("text", "") and "installed BUILD-" + TAG in job.get("text", ""), f"the page learns how it went ({job.get('text', '')[:80]!r})")
        check("192.168.1.77" not in job.get("text", "") and "•••.77" in job.get("text", ""), "its output is masked too")
        check("PAUSE" in received, "the music paused for it")
        check(up["soundiya"].get("version") == TAG and up["soundiya"].get("newer") is False, "and now the installed one is the latest")

        # A new PIN: everyone out, the owner gets it in Telegram.
        s, h, body = req("POST", "/api/pin", {}, sid)
        new = json.load(open(os.path.join(WORK, "panel.json")))["pin"]
        check(s == 200 and "Max-Age=0" in h.get("set-cookie", "") and new != PIN, "«Новый PIN»: a new one, this browser's cookie cleared")
        check(req("GET", "/api/state", None, sid)[0] == 401, "every browser is out")
        sent = [b for c, m, b in calls if c == "POST" and m == "sendMessage" and "Новый PIN" in b.get("text", "")]
        check(sent and sent[-1]["chat_id"] == OWNER and f"<tg-spoiler>{new}</tg-spoiler>" in sent[-1]["text"], "the owner gets the new PIN in Telegram")
    log = open(BOT_LOG).read()
    check(TOKEN not in log and SECRET not in log.split("\n", 3)[-1], "the token is not in the log the bot wrote")
    if KEEP:
        print("PIN", PIN, flush=True)
        sys.stdin.read()
finally:
    p.terminate()
    try: p.wait(timeout=10)
    except subprocess.TimeoutExpired: p.kill()
    logfile.close()

print("all passed" if not fails else f"{len(fails)} failed"); sys.exit(1 if fails else 0)
