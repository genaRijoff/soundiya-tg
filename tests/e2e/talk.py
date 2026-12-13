#!/usr/bin/env python3
"""«Алиса, позови Витю», end to end, against a fake soundiya, Telegram and Gemini Live.

Conversations are on and "узнай" off (access.json), child mode at 5: the bot asks soundiya with
the agent's name and ask=0. A warm-up hint for the conversation opens a Live session with the
agent's instructions and voice; the call ("start", nothing said yet) uses it, and the agent is
told to greet; the answer goes as a VOICESTREAM with "listen". The next phrase carries the
greeting as history; a goodbye is answered without "listen", and a phrase after it starts a new
conversation. The owner gets quiet copies. In /admin the owner changes child mode, length and
voice, renames the agent (/askname) and turns conversations off: with "узнай" off too, that is
ASKOFF. The key does not show in the log.
"""
import base64, hashlib, json, os, socket, struct, subprocess, sys, threading, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import urlparse, parse_qs

BIN, WORK = sys.argv[1], sys.argv[2]
TOKEN = "123456:AAbbCCddEEffGGhhIIjjKKllMMnnOOpp_-"
OWNER = 42
GOOD = "AIzaSyB-goodgoodgoodgoodgoodgoodgoo02"
SOCK = os.path.join(WORK, "s.sock")
for f in ("access.json", "updates.json", "gemini-keys.json", "gemini-limits.json"):
    try: os.remove(os.path.join(WORK, f))
    except FileNotFoundError: pass
keys = os.path.join(WORK, "gemini-keys.json")
json.dump({"keys": [GOOD]}, open(keys, "w")); os.chmod(keys, 0o600)
access = os.path.join(WORK, "access.json")
json.dump({"listeners": [], "ask": {"on": False, "talk": True, "child_age": 5, "copy": True, "talk_minutes": 30,
                                    "character": "calm", "rules": "Ребёнка зовут Олег."}}, open(access, "w"))
os.chmod(access, 0o600)

lock = threading.Lock()
log = {"questions": [], "askoff": 0, "said": [], "streams": [], "live": [], "plays": []}
st = {"n": 0, "id": 1, "MENU": 0}
SPEECH = [b"\x01\x02" * 200, b"\x03\x04" * 200]
# What soundiya hands over, in order; each waits until the answer before it was played.
REPLIES = [
    (0, {"warm": True, "warm_talk": True, "questions": []}),
    (0, {"warm": False, "questions": [], "talk": [{"kind": "start", "text": ""}]}),
    (1, {"warm": False, "questions": [], "talk": [{"kind": "say", "text": "почему небо синее"}]}),
    (2, {"warm": False, "questions": [], "talk": [{"kind": "bye", "text": "пока"}]}),
    (3, {"warm": False, "questions": [], "talk": [{"kind": "start", "text": "а сколько лап у паука"}]}),
]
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
            nxt = REPLIES.pop(0) if REPLIES else None
        out = {"warm": False, "questions": []}
        if nxt:
            played, out = nxt
            started = time.time()
            while time.time() - started < 8:
                with lock:
                    if len(log["streams"]) >= played: break
                time.sleep(0.05)
            time.sleep(0.2)
        else:
            time.sleep(0.3)
        reply = "OK " + json.dumps(out, ensure_ascii=False)
    elif cmd == "PLAY":
        with lock: log["plays"].append(arg)
        reply = "OK " + json.dumps(player, ensure_ascii=False)
    elif cmd == "ASKOFF":
        with lock: log["askoff"] += 1
        reply = "OK askoff"
    elif cmd == "SAY":
        with lock: log["said"].append(arg)
        reply = "OK say"
    elif cmd == "VOICESTREAM":
        audio = rest
        while True:
            chunk = c.recv(65536)
            if not chunk: break
            audio += chunk
        time.sleep(0.5)  # soundiya answers once the speech has played
        with lock: log["streams"].append((arg, audio))
        reply = "OK voicestream 0.1 s"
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
    session = {"key": key, "setup": None, "turn": None, "opened": time.time()}
    with lock: log["live"].append(session)
    while True:
        op, data = ws_read(handler.rfile)
        if op is None or op == 8: return
        if op not in (1, 2): continue
        message = json.loads(data)
        if "setup" in message:
            session["setup"] = message["setup"]
            time.sleep(0.3)
            ws_send(handler.wfile, 2, json.dumps({"setupComplete": {}}).encode())
        elif "clientContent" in message:
            session["turn"] = message["clientContent"]
            text = message["clientContent"]["turns"][-1]["parts"][0]["text"]
            words = "Привет, я Витя!" if "Поздоровайся" in text else "Пока-пока!" if "Попрощайся" in text else "Потому что так рассеивается свет."
            for i, piece in enumerate(SPEECH):
                part = {"serverContent": {"modelTurn": {"parts": [{"inlineData": {"mimeType": "audio/pcm;rate=24000",
                        "data": base64.b64encode(piece).decode()}}]}, "outputTranscription": {"text": words if i == 0 else ""}}}
                ws_send(handler.wfile, 1, json.dumps(part, ensure_ascii=False).encode())
                time.sleep(0.05)
            ws_send(handler.wfile, 2, json.dumps({"serverContent": {"turnComplete": True}}).encode())

def user(uid): return {"id": uid, "is_bot": False, "first_name": "Олег"}
def msg(uid, text): return {"message": {"message_id": 1, "date": 0, "chat": {"id": uid, "type": "private"}, "from": user(uid), "text": text}}
def cb(uid, data): return {"callback_query": {"id": "q-" + data, "from": user(uid), "chat_instance": "1", "data": data,
                                              "message": {"message_id": "MENU", "date": 0, "chat": {"id": uid, "type": "private"}}}}
script = {20: [msg(OWNER, "/admin")], 21: [cb(OWNER, "x:ai")], 22: [cb(OWNER, "x:ach")], 23: [cb(OWNER, "x:acha")],
          24: [cb(OWNER, "x:achas:6")], 25: [cb(OWNER, "x:achas:99")], 26: [cb(OWNER, "x:achm")], 27: [cb(OWNER, "x:achv")],
          28: [cb(OWNER, "x:achvs:Puck")], 29: [cb(OWNER, "x:achvs:alice")], 30: [msg(OWNER, "/askname тоша")],
          31: [msg(OWNER, "/askname R2-D2")], 32: [cb(OWNER, "x:achm")], 33: [cb(OWNER, "x:achm")],
          34: [cb(OWNER, "x:achc")], 35: [cb(OWNER, "x:achcs:joker")], 36: [cb(OWNER, "x:achcs:pirate")],
          37: [cb(OWNER, "x:achr")], 38: [cb(OWNER, "x:achre")], 39: [msg(OWNER, "Он любит поезда\n\nи космос")],
          40: [msg(OWNER, "дождь")], 41: [cb(OWNER, "x:achre")], 42: [msg(OWNER, "/help")], 43: [msg(OWNER, "снег")],
          44: [cb(OWNER, "x:achp")], 46: [cb(OWNER, "x:ach")], 47: [cb(OWNER, "x:acho")],
          48: [cb(OWNER, "x:achg")], 49: [cb(OWNER, "x:achgs:she")], 50: [cb(OWNER, "x:achgs:it")],
          51: [cb(OWNER, "x:achp")]}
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
        self.reply(404, {"error": {"message": "not found"}})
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
                mm = u.get("callback_query", {}).get("message")
                if mm: mm["message_id"] = st["MENU"]
                u["update_id"] = n * 10 + i + 1; res.append(u)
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
time.sleep(30)
with lock: polls_before_end = len(log["questions"])
time.sleep(3); p.terminate(); out, err = p.communicate(timeout=10)

fails = []
def check(c, w): print(("ok   " if c else "FAIL ") + w); c or fails.append(w)
sends = [(b["chat_id"], b.get("text", ""), b.get("disable_notification")) for _, m, b in calls if m == "sendMessage"]
edits = [b.get("text", "") for _, m, b in calls if m == "editMessageText"]
toasts = [b.get("text", "") for _, m, b in calls if m == "answerCallbackQuery"]
args = [a for _, a in log["questions"]]
check(args and args[0] == "20000 chat=Витя ask=0 *", f"the bot asks with the agent's name, without «узнай» ({args[:1]})")
sessions = [s for s in log["live"] if s["setup"]]
system = json.dumps(sessions[0]["setup"].get("systemInstruction", {}), ensure_ascii=False) if sessions else ""
check("Тебя зовут Витя" in system and "Твоему собеседнику 5 лет" in system and "Алиса" in system,
      "the early session has the agent's instructions, child mode at 5 and the wake-word rule")
check("Ты спокойный и ласковый" in system and "Правила от родителей" in system and "Ребёнка зовут Олег." in system,
      "with the agent's character and the owner's rules")
voice = sessions[0]["setup"]["generationConfig"]["speechConfig"]["voiceConfig"]["prebuiltVoiceConfig"]["voiceName"] if sessions else ""
check(voice == "ru-ru-concierge-1", f"in the agent's voice ({voice})")
turns = [s["turn"] for s in sessions if s["turn"]]
check(len(turns) == 4, f"four phrases, four answers ({len(turns)})")
greet = turns[0]["turns"] if turns else []
check(greet and "Поздоровайся" in greet[-1]["parts"][0]["text"] and len(greet) == 1, "called with nothing said: the agent greets")
check("opened while it was said" in err, "the call uses the session opened early")
second = turns[1]["turns"] if len(turns) > 1 else []
check(len(second) == 3 and second[1]["parts"][0]["text"] == "Привет, я Витя!" and second[2]["parts"][0]["text"] == "почему небо синее",
      "the next phrase carries the greeting")
bye = turns[2]["turns"] if len(turns) > 2 else []
check(bye and bye[-1]["parts"][0]["text"].startswith("пока\n") and "Попрощайся" in bye[-1]["parts"][0]["text"] and len(bye) == 5,
      "a goodbye is answered with the whole conversation")
fresh = turns[3]["turns"] if len(turns) > 3 else []
check(len(fresh) == 1 and fresh[0]["parts"][0]["text"] == "а сколько лап у паука", "after it, a new conversation starts")
heads = [a for a, _ in log["streams"]]
check(heads == ["24000 listen", "24000 listen", "24000", "24000 listen"], f"Alice listens again after each answer but the goodbye ({heads})")
check(all(audio == b"".join(SPEECH) for _, audio in log["streams"]), "the speech reaches soundiya whole")
check((OWNER, "👋 Позвали: Витя\n💬 <b>Витя:</b> Привет, я Витя!", True) in sends, "the owner gets a quiet copy of the call")
check((OWNER, "🗨 почему небо синее\n💬 <b>Витя:</b> Потому что так рассеивается свет.", True) in sends, "and of each phrase")
check(any("Разговор с Витей" in t and "«Алиса, позови Витю»" in t and "Детский режим: 5 лет" in t for t in edits), "/admin shows the conversation menu")
check("👶 Детский режим: 6 лет" in toasts and "🗣 Голос: Puck" in toasts and "🎭 Характер: Весельчак" in toasts,
      f"its buttons confirm ({[t for t in toasts if t]})")
check(["⏱ Разговор: до 1 ч", "⏱ Разговор: до 2 ч", "⏱ Разговор: без ограничения"] == [t for t in toasts if t.startswith("⏱")],
      "the length goes on to an hour, two and no limit")
check(any("✅ Правила сохранены — Тоша учтёт их со следующей фразы." in t and "Он любит поезда\nи космос" in t for _, t, _ in sends),
      "the owner's next message after «Изменить» becomes the rules")
check(log["plays"] == ["дождь", "снег"], f"after that, and after a command, plain text is a search again ({log['plays']})")
check(any(t.startswith("📜 <b>Что знает Тоша</b>") and "Весельчак" not in t and "Ты весельчак" in t and "Он любит поезда" in t for t in edits),
      "«Что знает» shows the instructions as Gemini gets them")
check(not any("alice" in t.lower() for t in toasts if t.startswith("🗣")), "Alice's voice is no voice for the agent")
check(any("<b>Тоша: он или она</b>" in t and "«я рада»" in t for t in edits) and "👤 Тоша: она" in toasts,
      "«он или она» switches the agent to a she")
check(any(t.startswith("📜 <b>Что знает Тоша</b>") and "в женском роде" in t and "Ты хохотушка" in t and "Ты весельчак" not in t for t in edits),
      "and Gemini then gets her instructions, with the feminine character")
check(any("Теперь собеседника зовут Тоша" in t for _, t, _ in sends), "/askname renames the agent")
check(any("одно слово из букв" in t for _, t, _ in sends), "a name that cannot be said is refused")
saved = json.load(open(access)).get("ask", {})
check((saved.get("child_age"), saved.get("talk_minutes"), saved.get("talk_voice"), saved.get("name"), saved.get("talk"),
       saved.get("character"), saved.get("rules"), saved.get("she")) == (6, 0, "Puck", "Тоша", False, "joker", "Он любит поезда\nи космос", True),
      f"the settings are saved ({saved})")
check(any(a.startswith("20000 chat=Тоша ask=0") for a in args), "the new name goes to soundiya")
check(log["askoff"] >= 1, "turned off with «узнай» off too: ASKOFF")
check(len(log["questions"]) <= polls_before_end + 1, "and the polls stop")
check(not log["said"], f"nothing for Alice to say ({log['said']})")
for secret in (TOKEN, GOOD):
    check(secret not in err and secret not in out, f"{secret[:8]}… is not in the log")
print("--- log"); print(err.strip())
print("all passed" if not fails else f"{len(fails)} failed"); sys.exit(1 if fails else 0)
