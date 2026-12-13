#!/usr/bin/env python3
"""YouTube in the bot, end to end, against a fake soundiya and Telegram.

/admin -> YouTube: not signed in, "🔑 Войти" asks soundiya for a code (YTLOGIN) and the menu
shows the link and the code; the bot keeps asking soundiya (YTAUTH) and, once the code was
entered, turns the menu into the signed-in one by itself. "❤️ Включить мои лайки" is YTLIKES,
"🚪 Выйти" YTLOGOUT. In the chat "ютуб Сплин" is a YouTube search (YTPLAY), "ютуб" alone the
liked videos, and plain text stays a SoundCloud search. A soundiya that does not know YouTube
gets an update hint. No token ever reaches the bot.
"""
import json, os, socket, subprocess, sys, threading, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

BIN, WORK = sys.argv[1], sys.argv[2]
TOKEN = "123456:AAbbCCddEEffGGhhIIjjKKllMMnnOOpp_-"
OWNER = 42
SOCK = os.path.join(WORK, "s.sock")
for f in ("access.json", "updates.json"):
    try: os.remove(os.path.join(WORK, f))
    except FileNotFoundError: pass

lock = threading.Lock()
log = {"commands": []}
yt = {"signed_in": False, "name": "", "code": "", "url": "", "expires_in": 0, "error": "", "polls": 0, "old": False}
st = {"n": 0, "id": 1, "MENU": 0}
player = {"state": "playing", "index": 1, "position": 3, "repeat": False, "sleep": None, "signed_in": True,
          "volume": 50, "voice": False, "queue": [{"id": 1, "artist": "Маша", "title": "Тест", "duration": 100}]}

def soundiya_session(c):
    data = b""
    while b"\n" not in data:
        chunk = c.recv(4096)
        if not chunk: c.close(); return
        data += chunk
    line = data.partition(b"\n")[0].decode().strip()
    cmd, _, arg = line.partition(" ")
    with lock:
        log["commands"].append((cmd, arg))
        if cmd.startswith("YT") and yt["old"]:
            reply = "ERROR unknown command"
        elif cmd == "YTLOGIN":
            yt.update(code="ABCD-EFGH", url="https://www.google.com/device", expires_in=1800, polls=0)
            reply = "OK " + json.dumps({k: yt[k] for k in ("signed_in", "name", "code", "url", "expires_in", "error")})
        elif cmd == "YTAUTH":
            if yt["code"]:
                yt["polls"] += 1
                if yt["polls"] >= 3:  # entered on the phone meanwhile
                    yt.update(signed_in=True, name="Олег", code="", url="", expires_in=0)
            reply = "OK " + json.dumps({k: yt[k] for k in ("signed_in", "name", "code", "url", "expires_in", "error")}, ensure_ascii=False)
        elif cmd == "YTLOGOUT":
            yt.update(signed_in=False, name="")
            reply = "OK ytlogout"
        elif cmd in ("YTLIKES", "YTPLAY", "PLAY"):
            reply = "OK"
        else:
            reply = "OK " + json.dumps(player, ensure_ascii=False)
    try: c.sendall(reply.encode() + b"\n")
    except OSError: pass
    c.close()

def soundiya():
    if os.path.exists(SOCK): os.remove(SOCK)
    srv = socket.socket(socket.AF_UNIX); srv.bind(SOCK); srv.listen(16)
    while True:
        c, _ = srv.accept()
        threading.Thread(target=soundiya_session, args=(c,), daemon=True).start()

def user(uid): return {"id": uid, "is_bot": False, "first_name": "Олег"}
def msg(uid, text): return {"message": {"message_id": 1, "date": 0, "chat": {"id": uid, "type": "private"}, "from": user(uid), "text": text}}
def cb(uid, data): return {"callback_query": {"id": "q-" + data, "from": user(uid), "chat_instance": "1", "data": data,
                                              "message": {"message_id": "MENU", "date": 0, "chat": {"id": uid, "type": "private"}}}}
script = {2: [msg(OWNER, "/admin")], 3: [cb(OWNER, "x:yt")], 4: [cb(OWNER, "x:ytl")],
          # the bot notices the sign-in by itself (polls every 4 s)
          40: [cb(OWNER, "x:ytp")], 41: [cb(OWNER, "x:ytx")],
          42: [msg(OWNER, "ютуб Сплин")], 43: [msg(OWNER, "Ютуб")], 44: [msg(OWNER, "Кино")],
          45: ["OLD"], 46: [cb(OWNER, "x:yt")]}
calls = []

class H(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    def log_message(self, *a): pass
    def reply(self, code, obj):
        out = json.dumps(obj, ensure_ascii=False).encode()
        self.send_response(code); self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(out))); self.end_headers(); self.wfile.write(out)
    def do_POST(self):
        length = int(self.headers.get("Content-Length", 0)); body = json.loads(self.rfile.read(length) or b"{}")
        m = self.path.rsplit("/", 1)[1]
        with lock: calls.append((time.time(), m, body))
        res = True
        if m == "getMe": res = {"id": 1, "is_bot": True, "first_name": "b", "username": "b_bot"}
        elif m == "getChat": res = {"id": body["chat_id"], "type": "private", "first_name": "Олег"}
        elif m == "getUpdates":
            time.sleep(0.5)
            with lock: n = st["n"]; st["n"] += 1
            res = []
            for i, u in enumerate(json.loads(json.dumps(script.get(n, [])))):
                if u == "OLD":
                    with lock: yt["old"] = True
                    continue
                mm = u.get("callback_query", {}).get("message")
                if mm: mm["message_id"] = st["MENU"]
                u["update_id"] = n * 10 + i + 1; res.append(u)
        elif m in ("sendMessage", "editMessageText"):
            with lock:
                if m == "sendMessage":
                    mid = st["id"]; st["id"] += 1
                    if "x:yt" in json.dumps(body.get("reply_markup", {})): st["MENU"] = mid
                else:
                    mid = body.get("message_id")
            res = {"message_id": mid, "date": 0, "chat": {"id": body["chat_id"], "type": "private"}}
        self.reply(200, {"ok": True, "result": res})

threading.Thread(target=soundiya, daemon=True).start()
http = ThreadingHTTPServer(("127.0.0.1", 0), H); threading.Thread(target=http.serve_forever, daemon=True).start()
cfg = os.path.join(WORK, "config.json")
json.dump({"token": TOKEN, "users": [OWNER], "api": f"http://127.0.0.1:{http.server_address[1]}", "updates": False}, open(cfg, "w"))
os.chmod(cfg, 0o600)
time.sleep(0.3)
p = subprocess.Popen([BIN, "run", "--config", cfg, "--socket", SOCK], stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
time.sleep(27); p.terminate(); out, err = p.communicate(timeout=10)

fails = []
def check(c, w): print(("ok   " if c else "FAIL ") + w); c or fails.append(w)
sends = [b.get("text", "") for _, m, b in calls if m == "sendMessage"]
edits = [b.get("text", "") for _, m, b in calls if m == "editMessageText"]
toasts = [b.get("text", "") for _, m, b in calls if m == "answerCallbackQuery"]
cmds = [c for c, _ in log["commands"]]
check(any("▶️ YouTube ▸" in json.dumps(b.get("reply_markup", {}), ensure_ascii=False) for _, m, b in calls if m == "sendMessage"),
      "/admin leads to YouTube")
check(any("вход не выполнен" in t for t in edits), "not signed in at first")
check("YTLOGIN" in cmds, "«🔑 Войти» asks soundiya for a code")
check(any("<code>ABCD-EFGH</code>" in t and "https://www.google.com/device" in t for t in edits), "the menu shows the link and the code")
check(cmds.count("YTAUTH") >= 4, f"the bot keeps asking whether the code was entered ({cmds.count('YTAUTH')})")
check(any(t.startswith("✅ Вход в YouTube выполнен.") and "Аккаунт: <b>Олег</b>" in t for t in edits),
      "and turns the menu into the signed-in one by itself")
check("❤️ Включаю лайки YouTube" in toasts and "YTLIKES" in cmds, "«❤️ Включить мои лайки» plays the liked videos")
check("🚪 Вышли из YouTube" in toasts and "YTLOGOUT" in cmds, "«🚪 Выйти» signs out")
check(("YTPLAY", "Сплин") in log["commands"] and any("▶️ Ищу на YouTube «Сплин»…" in t for t in sends), "«ютуб Сплин» in the chat is a YouTube search")
check(cmds.count("YTLIKES") >= 2 and any("❤️ Включаю лайки YouTube…" in t for t in sends), "«ютуб» alone, the liked videos")
check(("PLAY", "Кино") in log["commands"], "plain text stays a SoundCloud search")
check(any("Эта soundiya не знает YouTube — обновите её (/updates)" in t for t in edits), "an old soundiya gets an update hint")
check(TOKEN not in err and TOKEN not in out, "the bot token is not in the log")
print("--- log"); print(err.strip()[-2000:])
print("all passed" if not fails else f"{len(fails)} failed"); sys.exit(1 if fails else 0)
