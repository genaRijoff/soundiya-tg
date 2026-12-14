#!/usr/bin/env python3
"""Weather, rates and news to Gemini with Google Search, end to end, against a fake soundiya,
Telegram and Gemini (REST + Live).

With search on (access.json) the bot sends soundiya the topics Alice keeps without the fresh ones.
Google words a refused search like any limit ("You exceeded your current quota").
1) A Gemini voice; a key spent for the day and one that refuses Google Search. Both fail with the
   search; asked again at once without it, the spent one fails too and is paused, the other
   answers and is asked without the search from then on; it is not paused.
2) The key without search in Alice's voice: generateContent with the tool is refused, the same
   model and key answer without it, and Alice reads it out.
3) A key with search: "узнай" and a conversation both open Live with the tool and the
   instructions to search; Google's grounding shows in the log.
Keys and the token do not show in the log.
"""
import base64, hashlib, json, os, socket, struct, subprocess, sys, threading, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import urlparse, parse_qs

BIN, WORK = sys.argv[1], sys.argv[2]
TOKEN = "123456:AAbbCCddEEffGGhhIIjjKKllMMnnOOpp_-"
OWNER = 42
NOSEARCH = "AIzaSyA-nosearchnosearchnosearchnose01"
SPENT = "AIzaSyC-spentspentspentspentspentspe03"
GOOD = "AIzaSyB-goodgoodgoodgoodgoodgoodgoo02"
SOCK = os.path.join(WORK, "s.sock")
SPEECH = [b"\x01\x02" * 200, b"\x03\x04" * 200]
KEPT = "таймер,будильник,напомин,что игра,что за песн,какая песн,кто поет,как называется песн,как называется трек"
REFUSAL = "You exceeded your current quota, please check your plan and billing details."
SPENT_REASON = "You exceeded your current quota. Quota exceeded for metric: requests per day"

lock = threading.Lock()
run = {}

def fresh_run(keys, ask, replies):
    for f in ("access.json", "updates.json", "gemini-keys.json", "gemini-limits.json"):
        try: os.remove(os.path.join(WORK, f))
        except FileNotFoundError: pass
    path = os.path.join(WORK, "gemini-keys.json")
    json.dump({"keys": keys}, open(path, "w")); os.chmod(path, 0o600)
    path = os.path.join(WORK, "access.json")
    json.dump({"listeners": [], "ask": ask}, open(path, "w")); os.chmod(path, 0o600)
    with lock:
        run.clear()
        run.update({"questions": [], "said": [], "streams": [], "live": [], "rest": [], "replies": list(replies)})

def answered():
    return len(run["streams"]) + len(run["said"])

def soundiya_session(c):
    data = b""
    while b"\n" not in data:
        chunk = c.recv(4096)
        if not chunk: c.close(); return
        data += chunk
    line, _, rest = data.partition(b"\n")
    cmd, _, arg = line.decode().strip().partition(" ")
    if cmd == "QUESTIONS":
        with lock:
            run["questions"].append(arg)
            nxt = run["replies"].pop(0) if run["replies"] else None
        out = {"warm": False, "questions": []}
        if nxt:
            done, out = nxt
            started = time.time()
            while time.time() - started < 10:
                with lock:
                    if answered() >= done: break
                time.sleep(0.05)
            time.sleep(0.2)
        else:
            time.sleep(0.3)
        reply = "OK " + json.dumps(out, ensure_ascii=False)
    elif cmd == "SAY":
        with lock: run["said"].append(arg)
        reply = "OK say"
    elif cmd == "VOICESTREAM":
        audio = rest
        while True:
            chunk = c.recv(65536)
            if not chunk: break
            audio += chunk
        with lock: run["streams"].append((arg, audio))
        reply = "OK voicestream 0.1 s"
    elif cmd == "ASKOFF":
        reply = "OK askoff"
    else:
        reply = "OK " + json.dumps({"state": "stopped", "queue": [], "volume": 50}, ensure_ascii=False)
    try: c.sendall(reply.encode() + b"\n")
    except OSError: pass
    c.close()

def soundiya():
    if os.path.exists(SOCK): os.remove(SOCK)
    srv = socket.socket(socket.AF_UNIX); srv.bind(SOCK); srv.listen(16)
    while True:
        c, _ = srv.accept()
        threading.Thread(target=soundiya_session, args=(c,), daemon=True).start()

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

def ws_send(wfile, opcode, data):
    n = len(data)
    head = bytes([128 | opcode]) + (bytes([n]) if n < 126 else bytes([126]) + struct.pack(">H", n) if n < 65536 else bytes([127]) + struct.pack(">Q", n))
    wfile.write(head + data); wfile.flush()

def live(handler, key):
    accept = base64.b64encode(hashlib.sha1((handler.headers["Sec-WebSocket-Key"] + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11").encode()).digest()).decode()
    handler.wfile.write(("HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"
                         f"Sec-WebSocket-Accept: {accept}\r\n\r\n").encode()); handler.wfile.flush()
    session = {"key": key, "setup": None, "turn": None}
    with lock: run["live"].append(session)
    while True:
        op, data = ws_read(handler.rfile)
        if op is None or op == 8: return
        if op not in (1, 2): continue
        message = json.loads(data)
        if "setup" in message:
            session["setup"] = message["setup"]
            time.sleep(0.2)
            if key == SPENT:
                ws_send(handler.wfile, 8, struct.pack(">H", 1011) + SPENT_REASON.encode()); return
            if key == NOSEARCH and "tools" in message["setup"]:
                ws_send(handler.wfile, 8, struct.pack(">H", 1011) + REFUSAL.encode()); return
            ws_send(handler.wfile, 2, json.dumps({"setupComplete": {}}).encode())
        elif "clientContent" in message:
            session["turn"] = message["clientContent"]
            if "tools" in session["setup"]:
                grounding = {"serverContent": {"groundingMetadata": {"webSearchQueries": ["погода Берлин"]}}}
                ws_send(handler.wfile, 1, json.dumps(grounding, ensure_ascii=False).encode())
            for i, piece in enumerate(SPEECH):
                part = {"serverContent": {"modelTurn": {"parts": [{"inlineData": {"mimeType": "audio/pcm;rate=24000",
                        "data": base64.b64encode(piece).decode()}}]}, "outputTranscription": {"text": "Плюс пять." if i == 0 else ""}}}
                ws_send(handler.wfile, 1, json.dumps(part, ensure_ascii=False).encode())
                time.sleep(0.05)
            ws_send(handler.wfile, 2, json.dumps({"serverContent": {"turnComplete": True}}).encode())

class H(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    def log_message(self, *a): pass
    def reply(self, code, obj):
        out = json.dumps(obj, ensure_ascii=False).encode()
        try:
            self.send_response(code); self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(out))); self.end_headers(); self.wfile.write(out)
        except OSError: pass  # the bot was stopped mid-request
    def do_GET(self):
        url = urlparse(self.path)
        key = parse_qs(url.query).get("key", [""])[0]
        if url.path.endswith("BidiGenerateContent") and self.headers.get("Upgrade", "").lower() == "websocket":
            return live(self, key)
        self.reply(404, {"error": {"message": "not found"}})
    def do_POST(self):
        length = int(self.headers.get("Content-Length", 0)); body = json.loads(self.rfile.read(length) or b"{}")
        if self.path.startswith("/v1beta/models/"):
            key = self.headers.get("x-goog-api-key", "")
            with lock: run["rest"].append((self.path.split("/")[3].split(":")[0], key, body))
            if key == NOSEARCH and "tools" in body:
                return self.reply(429, {"error": {"code": 429, "message": REFUSAL, "status": "RESOURCE_EXHAUSTED"}})
            candidate = {"content": {"parts": [{"text": "В Берлине плюс пять."}]}}
            if "tools" in body:
                candidate["groundingMetadata"] = {"webSearchQueries": ["погода Берлин"]}
            return self.reply(200, {"candidates": [candidate]})
        m = self.path.rsplit("/", 1)[1]
        res = True
        if m == "getMe": res = {"id": 1, "is_bot": True, "first_name": "b", "username": "b_bot"}
        elif m == "getChat": res = {"id": body["chat_id"], "type": "private", "first_name": "Олег"}
        elif m == "getUpdates":
            time.sleep(0.5); res = []
        elif m in ("sendMessage", "editMessageText"):
            res = {"message_id": 1, "date": 0, "chat": {"id": body["chat_id"], "type": "private"}}
        self.reply(200, {"ok": True, "result": res})

threading.Thread(target=soundiya, daemon=True).start()
http = ThreadingHTTPServer(("127.0.0.1", 0), H); threading.Thread(target=http.serve_forever, daemon=True).start()
port = http.server_address[1]
base = f"http://127.0.0.1:{port}"
cfg = os.path.join(WORK, "config.json")
json.dump({"token": TOKEN, "users": [OWNER], "api": base, "updates": False,
           "gemini_api": base, "gemini_live": f"ws://127.0.0.1:{port}"}, open(cfg, "w")); os.chmod(cfg, 0o600)

def bot(wanted):
    """Runs the bot until `wanted` answers were given (or 25 s); its stderr and stdout."""
    p = subprocess.Popen([BIN, "run", "--config", cfg, "--socket", SOCK], stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    started = time.time()
    while time.time() - started < 25:
        with lock:
            if answered() >= wanted: break
        time.sleep(0.1)
    time.sleep(0.5); p.terminate(); out, err = p.communicate(timeout=10)
    return err, out

fails = []
def check(c, w): print(("ok   " if c else "FAIL ") + w); c or fails.append(w)
logs = []
def tools(setup): return (setup or {}).get("tools")
def told(setup): return json.dumps((setup or {}).get("systemInstruction", {}), ensure_ascii=False)

# 1) A Gemini voice: a key spent for the day, one without search.
fresh_run([SPENT, NOSEARCH], {"on": True, "voice": "ru-ru-podcaster-1", "search": True}, [
    (0, {"warm": False, "questions": ["какая погода в Берлине"]}),
    (1, {"warm": False, "questions": ["а завтра?"]}),
])
err, out = bot(2); logs.append(err + out)
check(run["questions"] and run["questions"][0] == "20000 " + KEPT, f"soundiya keeps only the topics that need no internet ({run['questions'][:1]})")
sessions = [("spent" if s["key"] == SPENT else "nosearch", bool(tools(s["setup"])), s["turn"] is not None) for s in run["live"]]
check(sessions == [("spent", True, False), ("spent", False, False), ("nosearch", True, False), ("nosearch", False, True), ("nosearch", False, True)],
      f"each key fails with the search and is asked again without it; the spent one is left out, the other goes without it ({sessions})")
check(tools(run["live"][0]["setup"]) == [{"googleSearch": {}}], "the tool is Google Search")
check("ищи в Google" in told(run["live"][0]["setup"]), "and Gemini is told to search")
check(len(run["streams"]) == 2, f"both questions are answered ({len(run['streams'])})")
limits = open(os.path.join(WORK, "gemini-limits.json")).read() if os.path.exists(os.path.join(WORK, "gemini-limits.json")) else ""
check(limits.count('"day"') == 1 and SPENT not in limits, f"only the spent key is paused, for the day ({limits!r})")
check("with Google Search: " + REFUSAL in err and "no Google Search here, asked without it for 6 h" in err, "the log says why")

# 2) The same key in Alice's voice.
fresh_run([NOSEARCH], {"on": True, "voice": "alice", "search": True}, [
    (0, {"warm": False, "questions": ["какой курс евро"]}),
])
err, out = bot(1); logs.append(err + out)
asked = [(m, bool(b.get("tools"))) for m, k, b in run["rest"]]
check(asked[:2] == [("gemini-3.5-flash-lite", True), ("gemini-3.5-flash-lite", False)],
      f"generateContent with the tool is refused, the same model answers without it ({asked})")
check(run["rest"] and "ищи в Google" in json.dumps(run["rest"][0][2].get("systemInstruction", {}), ensure_ascii=False)
      and "250 символов" in json.dumps(run["rest"][0][2].get("systemInstruction", {}), ensure_ascii=False), "told to search, briefly")
check(run["said"] == ["В Берлине плюс пять."], f"Alice reads the answer ({run['said']})")

# 3) A key with search: "узнай" and a conversation.
fresh_run([GOOD], {"on": True, "talk": True, "voice": "ru-ru-podcaster-1", "search": True}, [
    (0, {"warm": False, "questions": ["какие новости"]}),
    (1, {"warm": False, "questions": [], "talk": [{"kind": "start", "text": "какой курс доллара"}]}),
])
err, out = bot(2); logs.append(err + out)
check(run["questions"] and run["questions"][0] == "20000 chat=Витя " + KEPT, f"with the agent's name ({run['questions'][:1]})")
setups = [s["setup"] for s in run["live"]]
check(len(setups) == 2 and all(tools(s) == [{"googleSearch": {}}] for s in setups), f"both open Live with Google Search ({len(setups)})")
check(len(setups) == 2 and "Тебя зовут Витя" in told(setups[1]) and "ищи в Google" in told(setups[1]), "the agent is told to search too")
check(err.count("gemini-4-live searched Google") == 2, "Google's grounding shows in the log")
check(len(run["streams"]) == 2, f"both are spoken ({len(run['streams'])})")

for f in ("access.json", "gemini-keys.json", "gemini-limits.json"):
    try: os.remove(os.path.join(WORK, f))
    except FileNotFoundError: pass
everything = "".join(logs)
for secret in (TOKEN, NOSEARCH, GOOD, SPENT):
    check(secret not in everything, f"{secret[:8]}… is not in the log")
print("--- log"); print(logs[0].strip())
print("all passed" if not fails else f"{len(fails)} failed"); sys.exit(1 if fails else 0)
