#!/usr/bin/env python3
"""«Алиса, узнай …» without working keys, and the `gemini` command that manages them.

No key: Alice says how to add one and the owner gets the instructions once. `gemini add`
refuses junk and a key Google rejects, saves a good one (600) and the running bot picks it up
without a restart. A key Google takes for the list but whose Live session is refused as invalid
is left out for good: Alice says the keys do not work, the owner hears about it once, `gemini
list` shows it, and `gemini remove` takes it away. The keys never show in a chat or a log.
"""
import base64, hashlib, json, os, socket, struct, subprocess, sys, threading, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import urlparse, parse_qs

BIN, WORK = sys.argv[1], sys.argv[2]
TOKEN = "123456:AAbbCCddEEffGGhhIIjjKKllMMnnOOpp_-"
OWNER = 42
REJECTED = "AIzaSyR-rejectedrejectedrejectedreje03"
DEAD = "AIzaSyD-deaddeaddeaddeaddeaddeaddea04"
SOCK = os.path.join(WORK, "s.sock")
for f in ("access.json", "updates.json", "gemini-keys.json", "gemini-limits.json"):
    try: os.remove(os.path.join(WORK, f))
    except FileNotFoundError: pass
json.dump({"ask": {"on": True}}, open(os.path.join(WORK, "access.json"), "w"))
os.chmod(os.path.join(WORK, "access.json"), 0o600)

lock = threading.Lock()
log = {"said": [], "streams": 0, "live": []}
st = {"next": [], "n": 0, "id": 1}
player = {"state": "idle", "index": 0, "position": 0, "repeat": False, "sleep": None, "signed_in": True, "volume": 50, "voice": False, "queue": []}

def session(c):
    data = b""
    while b"\n" not in data:
        chunk = c.recv(4096)
        if not chunk: c.close(); return
        data += chunk
    cmd, _, arg = data.partition(b"\n")[0].decode().strip().partition(" ")
    if cmd == "QUESTIONS":
        with lock: questions = st["next"]; st["next"] = []
        if not questions: time.sleep(0.3)
        reply = "OK " + json.dumps({"warm": False, "questions": questions}, ensure_ascii=False)
    elif cmd == "SAY":
        with lock: log["said"].append(arg)
        reply = "OK say"
    elif cmd == "VOICESTREAM":
        with lock: log["streams"] += 1
        reply = "OK voicestream"
    else:
        reply = "OK " + json.dumps(player)
    try: c.sendall(reply.encode() + b"\n")
    except OSError: pass
    c.close()

def soundiya():
    if os.path.exists(SOCK): os.remove(SOCK)
    srv = socket.socket(socket.AF_UNIX); srv.bind(SOCK); srv.listen(16)
    while True:
        c, _ = srv.accept(); threading.Thread(target=session, args=(c,), daemon=True).start()

def ws_read(rfile):
    head = rfile.read(2)
    if len(head) < 2: return None, None
    opcode, length = head[0] & 15, head[1] & 127
    if length == 126: length = struct.unpack(">H", rfile.read(2))[0]
    elif length == 127: length = struct.unpack(">Q", rfile.read(8))[0]
    mask = rfile.read(4) if head[1] & 128 else b"\0\0\0\0"
    data = bytearray(rfile.read(length))
    for i in range(len(data)): data[i] ^= mask[i % 4]
    return opcode, bytes(data)

class H(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    calls = []
    def log_message(self, *a): pass
    def reply(self, code, obj):
        out = json.dumps(obj, ensure_ascii=False).encode()
        self.send_response(code); self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(out))); self.end_headers(); self.wfile.write(out)
    def do_GET(self):
        url = urlparse(self.path)
        if url.path.endswith("BidiGenerateContent"):
            key = parse_qs(url.query).get("key", [""])[0]
            with lock: log["live"].append(key)
            accept = base64.b64encode(hashlib.sha1((self.headers["Sec-WebSocket-Key"] + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11").encode()).digest()).decode()
            self.wfile.write(("HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"
                              f"Sec-WebSocket-Accept: {accept}\r\n\r\n").encode()); self.wfile.flush()
            ws_read(self.rfile)  # the setup
            reason = b"API key not valid. Please pass a valid API key."
            self.wfile.write(bytes([0x88, 2 + len(reason)]) + struct.pack(">H", 1008) + reason); self.wfile.flush()
            return
        if url.path == "/v1beta/models":
            if self.headers.get("x-goog-api-key") == REJECTED:
                return self.reply(400, {"error": {"code": 400, "message": "API key not valid. Please pass a valid API key.",
                                                  "details": [{"@type": "type.googleapis.com/google.rpc.ErrorInfo", "reason": "API_KEY_INVALID"}]}})
            return self.reply(200, {"models": []})
        self.reply(404, {})
    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers.get("Content-Length", 0))) or b"{}")
        m = self.path.rsplit("/", 1)[1]
        with lock: H.calls.append((m, body))
        res = True
        if m == "getMe": res = {"id": 1, "is_bot": True, "first_name": "b", "username": "b_bot"}
        elif m == "getChat": res = {"id": body["chat_id"], "type": "private", "first_name": "Олег"}
        elif m == "getUpdates": time.sleep(1); res = []
        elif m == "sendMessage":
            with lock: mid = st["id"]; st["id"] += 1
            res = {"message_id": mid, "date": 0, "chat": {"id": body["chat_id"], "type": "private"}}
        self.reply(200, {"ok": True, "result": res})

threading.Thread(target=soundiya, daemon=True).start()
http = ThreadingHTTPServer(("127.0.0.1", 0), H); threading.Thread(target=http.serve_forever, daemon=True).start()
port = http.server_address[1]
base = f"http://127.0.0.1:{port}"
cfg = os.path.join(WORK, "config.json")
json.dump({"token": TOKEN, "users": [OWNER], "api": base, "updates": False,
           "gemini_api": base, "gemini_live": f"ws://127.0.0.1:{port}"}, open(cfg, "w")); os.chmod(cfg, 0o600)
def cli(*args, stdin=""):
    r = subprocess.run([BIN, "gemini", *args, "--config", cfg], input=stdin, capture_output=True, text=True, timeout=20)
    return r.returncode, r.stdout + r.stderr
def ask(question, wait=3):
    with lock: st["next"] = [question]
    time.sleep(wait)

time.sleep(0.3)
p = subprocess.Popen([BIN, "run", "--config", cfg, "--socket", SOCK], stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
time.sleep(2)
ask("сколько до Луны")                                   # no key at all
ask("а до Марса?")                                       # again: the owner is not told twice
codes = {}
codes["junk"] = cli("add", stdin="not a key\n")
codes["rejected"] = cli("add", stdin=REJECTED + "\n")
codes["dead"] = cli("add", stdin=DEAD + "\n")
codes["again"] = cli("add", stdin=DEAD + "\n")
time.sleep(0.5)
ask("сколько до Юпитера")                                # the key is picked up; Google refuses it
ask("а до Сатурна?")                                     # left out now: no new Live session
codes["list"] = cli("list")
codes["remove"] = cli("remove", "1")
codes["remove_again"] = cli("remove", "1")
p.terminate(); out, err = p.communicate(timeout=10)

fails = []
def check(c, w): print(("ok   " if c else "FAIL ") + w); c or fails.append(w)
sends = [b.get("text", "") for m, b in H.calls if m == "sendMessage"]
said = log["said"]
check(said[:2] == ["Ключ Gemini не добавлен. Как добавить — в боте, в разделе управления."] * 2, f"no key: Alice says so ({said[:2]})")
check(sum("нет ключа Gemini" in t for t in sends) == 1 and any("gemini add" in t for t in sends), "and the owner gets the instructions once")
check(codes["junk"][0] != 0 and "не похоже" in codes["junk"][1], "gemini add refuses junk")
check(codes["rejected"][0] != 0 and "не принял" in codes["rejected"][1], f"and a key Google rejects ({codes['rejected'][1].strip()})")
check(codes["dead"][0] == 0 and "№1 сохранён" in codes["dead"][1], f"and saves one Google takes ({codes['dead'][1].strip()})")
check(codes["again"][0] == 0 and "уже есть" in codes["again"][1], "the same key twice is kept once")
keys_file = os.path.join(WORK, "gemini-keys.json")
check(oct(os.stat(keys_file).st_mode & 0o777) == "0o600" if os.path.exists(keys_file) else False, "the key file is private")
check(log["live"].count(DEAD) == 1, f"the running bot picks the key up, and a refused key is tried once ({log['live'].count(DEAD)})")
check(said[2:4] == ["Gemini не принимает ключи. Проверьте их в боте."] * 2, f"Alice says the keys do not work ({said[2:4]})")
check(sum("не принимает ключи" in t for t in sends) == 1, "the owner hears about it once")
check("…ea04" in codes["list"][1] and "не принят" in codes["list"][1], f"gemini list shows it masked, refused ({codes['list'][1].strip()})")
check(codes["remove"][0] == 0 and "…ea04 удалён" in codes["remove"][1], "gemini remove takes it away")
check(codes["remove_again"][0] != 0, "a key that is not there cannot be removed")
check(log["streams"] == 0, "nothing was streamed to the speaker")
everything = err + out + "".join(t for _, t in codes.values()) + "".join(sends)
for secret in (TOKEN, REJECTED, DEAD):
    check(secret not in everything, f"{secret[:8]}… is in no log, chat or output")
print("--- log"); print(err.strip())
print("all passed" if not fails else f"{len(fails)} failed"); sys.exit(1 if fails else 0)
