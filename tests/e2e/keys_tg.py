#!/usr/bin/env python3
"""soundiya-tg 0.1.21: a Gemini key added in Telegram, end to end.

"🔑 Добавить ключ" in the «узнай» menu awaits the key. Whatever holds a key ("AIza…", asked for or
not, among other words) is deleted from the chat at once and never becomes a search; an owner's
key is checked with Google and saved (600), a rejected one is not, the same key is kept once. A
listener's key is deleted but not saved. Junk after the button is deleted and refused; "✖ Отмена"
ends the wait. Only masks show in the chat and the log.
"""
import json, os, socket, subprocess, sys, threading, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import urlparse

BIN, WORK = sys.argv[1], sys.argv[2]
TOKEN = "123456:AAbbCCddEEffGGhhIIjjKKllMMnnOOpp_-"
OWNER, LISTENER = 42, 77
GOOD = "AIzaSyG-goodgoodgoodgoodgoodgoodgoo01"
SECOND = "AIzaSyS-secondsecondsecondsecondsec02"
REJECTED = "AIzaSyR-rejectedrejectedrejectedreje03"
FOREIGN = "AIzaSyL-listenerlistenerlistenerlist04"
SOCK = os.path.join(WORK, "s.sock")
KEYS = os.path.join(WORK, "gemini-keys.json")
for f in ("access.json", "updates.json", "gemini-keys.json", "gemini-limits.json"):
    try: os.remove(os.path.join(WORK, f))
    except FileNotFoundError: pass
json.dump({"listeners": [{"id": LISTENER, "name": "Маша"}], "muted": []}, open(os.path.join(WORK, "access.json"), "w"))
os.chmod(os.path.join(WORK, "access.json"), 0o600)

lock = threading.Lock()
calls, received = [], []
st = {"n": 0, "id": 1, "queue": []}
player = {"state": "idle", "index": 0, "position": 0, "repeat": False, "sleep": None, "signed_in": True, "volume": 50, "queue": []}

def soundiya():
    if os.path.exists(SOCK): os.remove(SOCK)
    srv = socket.socket(socket.AF_UNIX); srv.bind(SOCK); srv.listen(16)
    while True:
        c, _ = srv.accept()
        try:
            line = c.recv(4096).decode().strip()
            cmd = line.split(" ")[0]
            if cmd not in ("STATE", "QUESTIONS"):
                with lock: received.append(line)
            reply = {"STATE": "OK " + json.dumps(player), "QUESTIONS": 'OK {"warm":false,"questions":[]}'}.get(cmd, "OK sent")
            c.sendall(reply.encode() + b"\n")
        except OSError:
            pass  # the bot hung up: it is being stopped
        finally:
            c.close()

def user(uid): return {"id": uid, "is_bot": False, "first_name": "X"}
def msg(uid, text, mid): return {"message": {"message_id": mid, "date": 0, "chat": {"id": uid, "type": "private"}, "from": user(uid), "text": text}}
def cb(uid, data, mid=500): return {"callback_query": {"id": "q-" + data, "from": user(uid), "chat_instance": "1", "data": data,
                                                       "message": {"message_id": mid, "date": 0, "chat": {"id": uid, "type": "private"}}}}
def tg(update):
    with lock: st["queue"].append(update)

class H(BaseHTTPRequestHandler):
    def log_message(self, *a): pass
    def reply(self, code, obj):
        out = json.dumps(obj, ensure_ascii=False).encode()
        self.send_response(code); self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(out))); self.end_headers(); self.wfile.write(out)
    def do_GET(self):
        if urlparse(self.path).path == "/v1beta/models":
            if self.headers.get("x-goog-api-key") == REJECTED:
                return self.reply(400, {"error": {"code": 400, "message": "API key not valid. Please pass a valid API key.",
                                                  "details": [{"@type": "type.googleapis.com/google.rpc.ErrorInfo", "reason": "API_KEY_INVALID"}]}})
            return self.reply(200, {"models": []})
        self.reply(404, {})
    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers.get("Content-Length", 0))) or b"{}")
        m = self.path.rsplit("/", 1)[1]
        with lock: calls.append((m, body))
        res = True
        if m == "getMe": res = {"id": 1, "is_bot": True, "first_name": "b", "username": "b_bot"}
        elif m == "getChat": res = {"id": body["chat_id"], "type": "private", "first_name": "Олег"}
        elif m == "getUpdates":
            time.sleep(0.3)
            with lock: q, st["queue"] = st["queue"], []
            res = []
            for u in q:
                st["n"] += 1; u["update_id"] = st["n"]; res.append(u)
        elif m == "sendMessage":
            with lock: mid = st["id"]; st["id"] += 1
            res = {"message_id": mid, "date": 0, "chat": {"id": body["chat_id"], "type": "private"}}
        self.reply(200, {"ok": True, "result": res})

class Server(ThreadingHTTPServer):
    def handle_error(self, request, address):
        if not isinstance(sys.exc_info()[1], (BrokenPipeError, ConnectionResetError)):
            super().handle_error(request, address)

threading.Thread(target=soundiya, daemon=True).start()
http = Server(("127.0.0.1", 0), H); threading.Thread(target=http.serve_forever, daemon=True).start()
base = f"http://127.0.0.1:{http.server_address[1]}"
cfg = os.path.join(WORK, "config.json")
json.dump({"token": TOKEN, "users": [OWNER], "api": base, "updates": False,
           "gemini_api": base, "gemini_live": f"ws://127.0.0.1:{http.server_address[1]}"}, open(cfg, "w")); os.chmod(cfg, 0o600)

fails = []
def check(c, w): print(("ok   " if c else "FAIL ") + w); c or fails.append(w)
def wait(cond, seconds=8):
    end = time.time() + seconds
    while time.time() < end:
        if cond(): return True
        time.sleep(0.1)
    return False
def posted(method):
    with lock: return [b for m, b in calls if m == method]
def deleted(mid): return any(b.get("message_id") == mid for b in posted("deleteMessage"))
def keys():
    try: return json.load(open(KEYS))["keys"]
    except (FileNotFoundError, ValueError, KeyError): return None
def said_after(n, chat=OWNER):
    return [b["text"] for b in posted("sendMessage")[n:] if b["chat_id"] == chat]

time.sleep(0.3)
p = subprocess.Popen([BIN, "run", "--config", cfg, "--socket", SOCK], stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
wait(lambda: posted("getMe")); time.sleep(1)

tg(cb(OWNER, "x:ai"))
check(wait(lambda: any("x:aka" in json.dumps(b.get("reply_markup", {})) for b in posted("editMessageText"))), "the «узнай» menu has «🔑 Добавить ключ»")
tg(cb(OWNER, "x:aka"))
check(wait(lambda: any("следующим сообщением" in b["text"] for b in posted("editMessageText"))), "the button asks for the key")
n = len(posted("sendMessage"))
tg(msg(OWNER, GOOD, 601))
check(wait(lambda: deleted(601)), "the key's message is deleted at once")
check(wait(lambda: any("✅ Ключ №1" in t and "…oo01" in t for t in said_after(n))), "checked with Google and saved; only the mask is shown")
check(keys() == [GOOD], "the key is in the key file")
check(oct(os.stat(KEYS).st_mode & 0o777) == "0o600" if os.path.exists(KEYS) else False, "which is private")

n = len(posted("sendMessage"))
tg(msg(OWNER, REJECTED, 602))
check(wait(lambda: deleted(602) and any("не принял" in t for t in said_after(n))), "a key Google rejects, pasted without the button: deleted, not saved")
n = len(posted("sendMessage"))
tg(msg(OWNER, f"вот ещё ключ: {SECOND}", 603))
check(wait(lambda: deleted(603) and any("✅ Ключ №2" in t for t in said_after(n))), "a key among other words, without the button: deleted and saved")

n = len(posted("sendMessage"))
tg(cb(OWNER, "x:aka")); time.sleep(0.8)
tg(msg(OWNER, "привет", 604))
check(wait(lambda: deleted(604) and any("не похоже" in t for t in said_after(n))), "junk after the button: deleted and refused")

tg(cb(OWNER, "x:aka")); time.sleep(0.8)
tg(cb(OWNER, "x:ai")); time.sleep(0.8)
tg(msg(OWNER, "Сплин", 605))
check(wait(lambda: any(r.startswith("PLAY Сплин") for r in received)), "after «✖ Отмена» a message is a search again")
check(not deleted(605), "and stays in the chat")

n = len(posted("sendMessage"))
tg(msg(LISTENER, FOREIGN, 701))
check(wait(lambda: deleted(701) and any("владелец" in t for t in said_after(n, LISTENER))), "a listener's key: deleted, owners add keys")
n = len(posted("sendMessage"))
tg(msg(OWNER, GOOD, 606))
check(wait(lambda: deleted(606) and any("уже есть" in t for t in said_after(n))), "the same key again is kept once")
time.sleep(0.5)
check(keys() == [GOOD, SECOND], f"the key file holds the two good keys ({len(keys() or [])})")
p.terminate(); out, err = p.communicate(timeout=10)

check(not any("AIza" in r for r in received), "no key ever reached soundiya as a search")
chat = json.dumps(posted("sendMessage") + posted("editMessageText"), ensure_ascii=False)
for secret in (TOKEN, GOOD, SECOND, REJECTED, FOREIGN):
    check(secret not in chat and secret not in err + out, f"{secret[:8]}… is in no chat message or log")
check("ask: key …oo01 added in Telegram" in err, "the log names the added key by its mask")
print("--- log"); print(err.strip())
print("all passed" if not fails else f"{len(fails)} failed"); sys.exit(1 if fails else 0)
