#!/usr/bin/env python3
"""«Алиса, узнай …», end to end, against a fake soundiya, Telegram and Gemini (REST + Live).

Off by default: the bot does not ask soundiya for questions. The owner turns it on in /admin
and asks for copies. A warm-up hint opens a Live session early; the first key is spent for
the day (the Live API closes with a quota reason), so the bot pauses it, writes that down and
answers with the second key: the speech goes to soundiya as one VOICESTREAM, the owner gets a
copy. In Alice's voice the follow-up goes to generateContent with the first exchange as
context, and Alice reads it out (SAY). /askskip changes the topics sent to soundiya; turning it
off sends ASKOFF. Neither the keys nor the token show in the log.
"""
import base64, hashlib, json, os, socket, struct, subprocess, sys, threading, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import urlparse, parse_qs

BIN, WORK = sys.argv[1], sys.argv[2]
TOKEN = "123456:AAbbCCddEEffGGhhIIjjKKllMMnnOOpp_-"
OWNER = 42
SPENT = "AIzaSyA-spentspentspentspentspentsp01"
GOOD = "AIzaSyB-goodgoodgoodgoodgoodgoodgoo02"
SOCK = os.path.join(WORK, "s.sock")
for f in ("access.json", "updates.json", "gemini-keys.json", "gemini-limits.json"):
    try: os.remove(os.path.join(WORK, f))
    except FileNotFoundError: pass
keys = os.path.join(WORK, "gemini-keys.json")
json.dump({"keys": [SPENT, GOOD]}, open(keys, "w")); os.chmod(keys, 0o600)

lock = threading.Lock()
log = {"questions": [], "askoff": 0, "said": [], "streams": [], "live": [], "rest": [], "checks": 0}
st = {"n": 0, "id": 1, "MENU": 0, "phase": 0}
SPEECH = [bytes(range(0, 200, 2)) * 4, bytes(range(1, 201, 2)) * 4, b"\x10\x20" * 300]
player = {"state": "playing", "index": 1, "position": 3, "repeat": False, "sleep": None, "signed_in": True,
          "volume": 50, "voice": False, "queue": [{"id": 1, "artist": "Маша", "title": "Тест", "duration": 100}]}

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
            log["questions"].append((time.time(), arg))
            phase = st["phase"]
            out = {"warm": False, "questions": []}
            if phase == 1:
                out = {"warm": True, "questions": []}; st["phase"] = 2
            elif phase == 2:
                out = {"warm": False, "questions": ["сколько лететь до Луны"]}; st["phase"] = 3
            elif phase == 5:
                out = {"warm": False, "questions": ["а на ракете?"]}; st["phase"] = 6; st["asked_text"] = time.time()
            elif phase == 7:
                out = {"warm": True, "questions": []}; st["phase"] = 8
            elif phase == 8:
                time.sleep(0.3)  # more of the phrase: soundiya hints again
                out = {"warm": True, "questions": []}; st["phase"] = 9
            elif phase == 9:
                time.sleep(0.6)  # the rest of the phrase: the session opens meanwhile
                out = {"warm": False, "questions": ["а на самолёте?"]}; st["phase"] = 10
        if not out["warm"] and not out["questions"]:
            time.sleep(0.3)
        reply = "OK " + json.dumps(out, ensure_ascii=False)
    elif cmd == "ASKOFF":
        with lock: log["askoff"] += 1
        reply = "OK askoff"
    elif cmd == "SAY":
        with lock: log["said"].append(arg); log.setdefault("said_at", []).append(time.time())
        reply = "OK say"
    elif cmd == "VOICESTREAM":
        audio = rest
        while True:
            chunk = c.recv(65536)
            if not chunk: break
            audio += chunk
        with lock: log["streams"].append((arg, audio))
        reply = "OK voicestream"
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

# ---- a minimal WebSocket server side for the Live API ----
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
    with lock: log["live"].append(session)
    while True:
        op, data = ws_read(handler.rfile)
        if op is None or op == 8: return
        if op not in (1, 2): continue
        message = json.loads(data)
        if "setup" in message:
            session["setup"] = message["setup"]
            time.sleep(0.4)  # Google takes a while to set a session up
            if key == SPENT:
                reason = b"You exceeded your current quota. Quota exceeded for metric: requests per day"
                ws_send(handler.wfile, 8, struct.pack(">H", 1011) + reason); return
            ws_send(handler.wfile, 2, json.dumps({"setupComplete": {}}).encode())
        elif "clientContent" in message:
            session["turn"] = message["clientContent"]
            for i, piece in enumerate(SPEECH):
                part = {"serverContent": {"modelTurn": {"parts": [{"inlineData": {"mimeType": "audio/pcm;rate=24000",
                        "data": base64.b64encode(piece).decode()}}]}, "outputTranscription": {"text": ["Около ", "трёх ", "дней."][i]}}}
                ws_send(handler.wfile, 2 if i % 2 else 1, json.dumps(part, ensure_ascii=False).encode())
                time.sleep(0.05)
            ws_send(handler.wfile, 2, json.dumps({"serverContent": {"turnComplete": True}}).encode())

def user(uid): return {"id": uid, "is_bot": False, "first_name": "Олег"}
def msg(uid, text): return {"message": {"message_id": 1, "date": 0, "chat": {"id": uid, "type": "private"}, "from": user(uid), "text": text}}
def cb(uid, data): return {"callback_query": {"id": "q-" + data, "from": user(uid), "chat_instance": "1", "data": data,
                                              "message": {"message_id": "MENU", "date": 0, "chat": {"id": uid, "type": "private"}}}}
# Telegram updates, one batch per getUpdates; `phase` moves the soundiya script along.
script = {3: [msg(OWNER, "/admin")], 4: [cb(OWNER, "x:ai")], 5: [cb(OWNER, "x:aic")], 6: [cb(OWNER, "x:aio")],
          14: [cb(OWNER, "x:aiv")], 15: [cb(OWNER, "x:aivs:alice")], 16: [msg(OWNER, "/askskip погода, курс доллара")],
          25: [cb(OWNER, "x:aivs:ru-ru-concierge-1")],
          31: [cb(OWNER, "x:ai")], 32: [cb(OWNER, "x:aio")]}
phase_at = {6: 1, 16: 5, 26: 7}
calls = []

class H(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    def log_message(self, *a): pass
    def reply(self, code, obj):
        out = json.dumps(obj, ensure_ascii=False).encode()
        self.send_response(code); self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(out))); self.end_headers(); self.wfile.write(out)
    def do_GET(self):
        url = urlparse(self.path)
        key = parse_qs(url.query).get("key", [self.headers.get("x-goog-api-key", "")])[0]
        if url.path.endswith("BidiGenerateContent") and self.headers.get("Upgrade", "").lower() == "websocket":
            return live(self, key)
        if url.path == "/v1beta/models":
            with lock: log["checks"] += 1
            return self.reply(200, {"models": [{"name": "models/gemini-4-live"}]})
        self.reply(404, {"error": {"message": "not found"}})
    def do_POST(self):
        length = int(self.headers.get("Content-Length", 0)); body = json.loads(self.rfile.read(length) or b"{}")
        if self.path.startswith("/v1beta/models/"):
            key = self.headers.get("x-goog-api-key", "")
            with lock: log["rest"].append((self.path, key, body))
            if key == SPENT:
                return self.reply(429, {"error": {"code": 429, "message": "You exceeded your current quota.", "details": [
                    {"@type": "type.googleapis.com/google.rpc.QuotaFailure", "violations": [{"quotaId": "GenerateRequestsPerDayPerProjectPerModel-FreeTier", "quotaValue": "20"}]}]}})
            if "flash-lite" in self.path:
                time.sleep(6)  # overloaded: the bot asks the next model meanwhile
                return self.reply(200, {"candidates": [{"content": {"parts": [{"text": "Слишком поздно."}]}}]})
            return self.reply(200, {"candidates": [{"content": {"parts": [{"text": "**На ракете** — около трёх дней, как и на «Аполлоне»."}]}}]})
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
                mm = u.get("callback_query", {}).get("message")
                if mm: mm["message_id"] = st["MENU"]
                u["update_id"] = n * 10 + i + 1; res.append(u)
            if n in phase_at:
                with lock: st["phase"] = max(st["phase"], phase_at[n])
        elif m in ("sendMessage", "editMessageText"):
            with lock:
                if m == "sendMessage":
                    mid = st["id"]; st["id"] += 1
                    if "x:ai" in json.dumps(body.get("reply_markup", {})): st["MENU"] = mid
                else:
                    mid = body.get("message_id")
            res = {"message_id": mid, "date": 0, "chat": {"id": body["chat_id"], "type": "private"}}
        self.reply(200, {"ok": True, "result": res})

threading.Thread(target=soundiya, daemon=True).start()
http = ThreadingHTTPServer(("127.0.0.1", 0), H); threading.Thread(target=http.serve_forever, daemon=True).start()
port = http.server_address[1]
base = f"http://127.0.0.1:{port}"
cfg = os.path.join(WORK, "config.json")
json.dump({"token": TOKEN, "users": [OWNER], "api": base, "updates": False,
           "gemini_api": base, "gemini_live": f"ws://127.0.0.1:{port}"}, open(cfg, "w")); os.chmod(cfg, 0o600)
time.sleep(0.3)
p = subprocess.Popen([BIN, "run", "--config", cfg, "--socket", SOCK], stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
time.sleep(21)
with lock: polls_before_off = len(log["questions"])
time.sleep(4); p.terminate(); out, err = p.communicate(timeout=10)

fails = []
def check(c, w): print(("ok   " if c else "FAIL ") + w); c or fails.append(w)
sends = [(b["chat_id"], b.get("text", ""), b.get("disable_notification")) for _, m, b in calls if m == "sendMessage"]
edits = [b.get("text", "") for _, m, b in calls if m == "editMessageText"]
toasts = [b.get("text", "") for _, m, b in calls if m == "answerCallbackQuery"]
first_on = min((t for t, m, b in calls if m == "answerCallbackQuery" and "включено" in b.get("text", "")), default=None)
check(first_on is not None and log["questions"] and min(t for t, _ in log["questions"]) > first_on - 0.5,
      "off by default: no QUESTIONS before the owner turns it on")
check(log["questions"] and log["questions"][0][1] == "20000 *", f"the first poll waits 20 s with soundiya's topics ({log['questions'][:1]})")
check(any("Ключи Gemini" in t and "…sp01" in t for t in edits), "/admin shows the keys, masked")
check(not any(SPENT in t or GOOD in t for _, t, _ in sends) and not any(SPENT in t or GOOD in t for t in edits), "no key in any chat")
spent = [s for s in log["live"] if s["key"] == SPENT]
good = [s for s in log["live"] if s["key"] == GOOD]
check(len(spent) == 1, f"the spent key is tried once, then left out ({len(spent)})")
check(good and good[0]["setup"]["model"] == "models/gemini-4-live", "the good key opens gemini-4-live")
voice = good[0]["setup"]["generationConfig"]["speechConfig"] if good else {}
check(voice.get("voiceConfig", {}).get("prebuiltVoiceConfig", {}).get("voiceName") == "ru-ru-podcaster-1" and voice.get("languageCode") == "ru-RU",
      "in the default Russian voice")
turn = good[0]["turn"] if good else None
check(turn and turn["turns"][-1]["parts"][0]["text"] == "сколько лететь до Луны" and turn["turnComplete"], "the question goes as a client turn")
check(len(log["streams"]) >= 1 and log["streams"][0][0] == "24000" and log["streams"][0][1] == b"".join(SPEECH),
      f"the speech reaches soundiya whole, as one 24 kHz stream ({[(a, len(b)) for a, b in log['streams']]})")
limits = open(os.path.join(WORK, "gemini-limits.json")).read() if os.path.exists(os.path.join(WORK, "gemini-limits.json")) else ""
check('"day"' in limits and SPENT not in limits and GOOD not in limits, "the daily pause is written down, without the key")
check((OWNER, "🧠 <b>Узнай:</b> сколько лететь до Луны\n💬 Около трёх дней.", True) in sends, "the owner gets a quiet copy of the spoken answer")
order = [(r[0].split("/")[3].split(":")[0], "spent" if r[1] == SPENT else "good") for r in log["rest"]]
check(order == [("gemini-3.5-flash-lite", "spent"), ("gemini-3.5-flash-lite", "good"), ("gemini-3.8-flash", "spent"), ("gemini-3.8-flash", "good")],
      f"Alice's voice: flash-lite first; slow, so 3.8 Flash is asked as well ({order})")
lite = [r for r in log["rest"] if r[1] == GOOD and "flash-lite" in r[0]]
check(lite and "thinkingConfig" not in lite[0][2].get("generationConfig", {}), "flash-lite without a thinking setting")
rest = [r for r in log["rest"] if r[1] == GOOD and "3.8-flash" in r[0]]
body = rest[0][2] if rest else {}
waited = (log.get("said_at") or [0])[0] - st.get("asked_text", 0)
check(2.5 < waited < 4.5, f"the slow answer is not waited for: Alice speaks after {waited:.1f} s")
contents = body.get("contents", [])
check(len(contents) == 3 and contents[0]["parts"][0]["text"] == "сколько лететь до Луны" and contents[1]["parts"][0]["text"] == "Около трёх дней."
      and contents[2]["parts"][0]["text"] == "а на ракете?", "the follow-up carries the first exchange")
check(body.get("generationConfig", {}).get("thinkingConfig") == {"thinkingLevel": "low"}, "with little thinking")
check("250 символов" in json.dumps(body.get("systemInstruction", {}), ensure_ascii=False), "and a length for Alice")
check(log["said"] == ["На ракете — около трёх дней, как и на «Аполлоне»."], f"Alice reads the answer, without markup ({log['said']})")
check(any(arg.startswith("20000 погода,курс доллара") for _, arg in log["questions"]), "/askskip goes to soundiya")
check(json.load(open(os.path.join(WORK, "access.json"))).get("ask", {}).get("voice") == "ru-ru-concierge-1", "the settings are saved")
check(log["askoff"] >= 1, "turning it off lets Alice answer again (ASKOFF)")
check(len(log["questions"]) <= polls_before_off + 1, "and the polls stop")
check(any("Голос: Алиса" in t for t in toasts), "the voice button confirms")
check(len(good) == 2 and good[1]["setup"]["generationConfig"]["speechConfig"]["voiceConfig"]["prebuiltVoiceConfig"]["voiceName"] == "ru-ru-concierge-1",
      f"a warm-up hint opens the session for the next question early ({len(good)} sessions)")
check("opened while it was said" in err and len(log["streams"]) == 2, "and the question uses it")
check(good[1]["turn"] and good[1]["turn"]["turns"][-1]["parts"][0]["text"] == "а на самолёте?" if len(good) == 2 else False,
      "with the question it was opened for")
for secret in (TOKEN, SPENT, GOOD):
    check(secret not in err and secret not in out, f"{secret[:8]}… is not in the log")
print("--- log"); print(err.strip())
print("all passed" if not fails else f"{len(fails)} failed"); sys.exit(1 if fails else 0)
