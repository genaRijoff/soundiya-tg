#!/usr/bin/env python3
"""soundiya-tg 0.1.16: the web panel, end to end.

Off by default: nothing listens. The owner turns it on in /admin and sees the address and the
PIN there. Without a session every API call is refused; a wrong PIN counts down, five in a row
lock the sign-in and the owners are told. Changes must come from the panel's own page (Origin,
JSON) and to a local name (Host); oversized requests are refused. Signed in, the page gets the
player state (covers only from SoundCloud's CDN), likes, playlists, charts, search results, and
its commands reach soundiya as PLAYIDS, SEEK, PAUSE, VOLUME, OPENPL; the wave mixes tracks like
the likes but not the likes themselves. A new PIN signs everyone out.
Pass --keep to leave the bot running for screenshots (prints the PIN). 0.1.22: the heart (likes).
"""
import http.client, json, os, socket, subprocess, sys, threading, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

BIN, WORK = sys.argv[1], sys.argv[2]
KEEP = "--keep" in sys.argv
TOKEN = "123456:AAbbCCddEEffGGhhIIjjKKllMMnnOOpp_-"
OWNER = 42
PORT = 18765
SOCK = os.path.join(WORK, "s.sock")
for f in ("access.json", "updates.json", "panel.json", "gemini-keys.json", "gemini-limits.json"):
    try: os.remove(os.path.join(WORK, f))
    except FileNotFoundError: pass
json.dump({"listeners": [], "muted": []}, open(os.path.join(WORK, "access.json"), "w"))
os.chmod(os.path.join(WORK, "access.json"), 0o600)

ART = "https://i1.sndcdn.com/artworks-%d-large.jpg"
# Made-up artists and titles (no real catalogue in the tests or the screenshots).
NAMES = [("Lumen Drift", "Kestrel"), ("Night Ferry", "Awake at Four"), ("Paper Moons", "Quiet Harbour"),
         ("Hollow Pines", "Says Nothing"), ("Velvet Static", "Green Hours"), ("Low Orbit", "Shapes in Fog"),
         ("Glasshouse", "Baby Blue"), ("Neon Atlas", "Copper Line"), ("Coastline", "Small Kingdom"), ("Marlow", "Late Train"),
         ("Ashgrove", "Lantern"), ("Polar Club", "Persona"), ("Kite Season", "Blurred"), ("Aurel", "Remember")]
def track(i, art=True):
    a, t = NAMES[i % len(NAMES)]
    return {"id": 1000 + i, "artist": a, "title": t, "duration": 180 + i * 7,
            "art": ART % i if art else "", "url": "https://soundcloud.com/x/t%d" % i}
LIKES = [track(i) for i in range(30)]
player = {"state": "playing", "index": 2, "position": 61, "repeat": False, "sleep": None, "signed_in": True, "volume": 50,
          "voice": False, "queue": [track(0), dict(track(1), art="https://evil.example/x.jpg"), track(2),
                                    {"id": 4503599627370600, "artist": "Glasshouse", "title": "Copper Line", "duration": 225,
                                     "art": "https://i.ytimg.com/vi/abc/hqdefault.jpg", "url": "https://www.youtube.com/watch?v=abc"}]}
received, lock = [], threading.Lock()

def reply_for(cmd, arg):
    if cmd == "STATE": return json.dumps(player)
    if cmd == "LIKES": return json.dumps(LIKES)
    if cmd == "PLAYLISTS": return json.dumps([{"id": 500 + i, "title": t, "count": 10 + i, "art": ART % (40 + i), "user": "me"}
                                              for i, t in enumerate(["Утро", "Дорога", "Вечер", "Работа"])])
    if cmd == "CHART": return json.dumps([track(i) for i in range(3, 15)])
    if cmd == "FIND": return json.dumps([dict(track(5), title="Rain &amp; Fog")] + [track(i) for i in range(6, 11)])
    if cmd == "SIMILAR":
        seed = int(arg)
        # Each seed: two liked tracks (must be skipped) and new ones.
        return json.dumps([track(0), track(1)] + [dict(track(0), id=seed * 10 + k) for k in range(8)])
    if cmd == "PAUSE": player["state"] = "paused"; return "sent"
    if cmd == "RESUME": player["state"] = "playing"; return "sent"
    if cmd == "VOLUME": player["volume"] = int(arg); return "volume %s%%" % arg
    if cmd == "YMFIND": return json.dumps([YM(100 + i, "Song %d" % i) for i in range(4)])
    if cmd == "YMLIST": return json.dumps([YM(300 + i, "Song %d" % i) for i in range(7)])
    if cmd == "YMLIKED": return json.dumps([YM(200 + i, "Liked %d" % i) for i in range(6)])
    if cmd in ("YMALBUMS", "YMARTISTS"):
        return json.dumps([{"id": str(900 + i), "title": "Shelf %d &amp; co" % i, "artist": "Lantern", "count": 9, "art": "https://evil.example/x.jpg"} for i in range(3)])
    if cmd == "YMPLAYLISTS":
        return json.dumps([{"id": "5:1000", "title": "Плейлист дня", "artist": "", "count": 60, "art": "https://avatars.yandex.net/get-music-user-playlist/1/a/400x400"},
                           {"id": "77:3/..", "title": "x"}])
    if cmd == "YMTUNE":
        if arg: ym_wave.update(zip(("diversity", "mood", "language"), arg.split()))
        return json.dumps(ym_wave)
    if cmd == "YMWAVE": player["wave"] = True; return "sent"
    if cmd == "YMAUTH": return json.dumps(ym_state)
    if cmd == "YMLOGIN":
        ym_state.update(signed_in=False, plus=None, code="abcd1234", url="https://ya.ru/device", expires_in=300); return json.dumps(ym_state)
    if cmd == "YMLOGOUT": ym_state.update(signed_in=False, plus=None, code="", url="", expires_in=0); return "ymlogout"
    if cmd == "YTFIND": return json.dumps([YT("a%010d" % i, "Clip %d" % i) for i in range(5)])
    if cmd == "YTLIKED": return json.dumps([YT("l%010d" % i, "Liked %d" % i) for i in range(3)])
    if cmd == "YTSUBS": return json.dumps([YT("s%010d" % i, "New from a channel %d" % i) for i in range(8)])
    if cmd == "YTRECS": return json.dumps([YT("r%010d" % i, "Recommended %d" % i) for i in range(12)])
    if cmd == "YTHISTORY": return json.dumps([YT("h%010d" % i, "Watched %d" % i) for i in range(6)])
    if cmd == "YTMIX": return json.dumps([YT("m%010d" % i, "Mix song %d" % i) for i in range(20)])
    if cmd == "YTPLAYLISTS": return json.dumps([{"id": "PLcar%d" % i, "title": t, "count": "%d видео" % (10 + i), "art": "https://i.ytimg.com/vi/p%d/hq.jpg" % i}
                                                for i, t in enumerate(["Для машины", "Рок", "Смотреть позже"])] + [{"id": "bad id", "title": "x"}])
    if cmd == "YTCHANNEL": return json.dumps([YT("c%010d" % i, "Channel song %d" % i) for i in range(3)])
    if cmd == "YTPLAYLIST": return json.dumps([YT("p%010d" % i, "Playlist song %d" % i) for i in range(4)])
    if cmd == "YTAUTH": return json.dumps(yt_state)
    if cmd == "YTLOGIN":
        yt_state.update(code="ABCD-EFGH", url="https://www.google.com/device", expires_in=1800); return json.dumps(yt_state)
    if cmd == "YTWATCH": yt_state.update(history=arg == "on"); return "ytwatch " + arg
    if cmd == "YTLOGOUT": yt_state.update(signed_in=False, code="", name=""); return "ytlogout"
    return "sent"
def YT(video, title):
    return {"id": 4503599627370000 + int(video[1:]), "artist": "Coastline", "title": title, "duration": 200,
            "art": "https://i.ytimg.com/vi/%s/hqdefault.jpg" % video, "url": "https://www.youtube.com/watch?v=" + video}
def YM(i, title):
    return {"id": (1 << 51) + i, "artist": "Lantern", "title": title, "duration": 190,
            "art": "https://avatars.yandex.net/get-music-content/%d/a/400x400" % i, "url": "https://music.yandex.ru/album/9/track/%d" % i}
ym_wave = {"diversity": "default", "mood": "all", "language": "any"}
ym_state = {"signed_in": True, "plus": True, "code": "", "url": "", "expires_in": 0, "error": ""}
yt_state = {"signed_in": True, "name": "", "code": "", "url": "", "expires_in": 0, "error": ""}

def soundiya():
    if os.path.exists(SOCK): os.remove(SOCK)
    srv = socket.socket(socket.AF_UNIX); srv.bind(SOCK); srv.listen(16)
    while True:
        c, _ = srv.accept()
        try:
            line = c.recv(65536).decode().strip(); cmd, _, arg = line.partition(" ")
            if cmd != "STATE":
                with lock: received.append(line)
            c.sendall(("OK " + reply_for(cmd, arg) + "\n").encode())
        except OSError:
            pass  # the bot hung up: it is being stopped (a traceback then can crash Python's exit)
        finally:
            c.close()

calls = []
def user(uid): return {"id": uid, "is_bot": False, "first_name": "Owner"}
def msg(uid, text): return {"message": {"message_id": 1, "date": 0, "chat": {"id": uid, "type": "private"}, "from": user(uid), "text": text}}
def cb(uid, data): return {"callback_query": {"id": "q-" + data, "from": user(uid), "chat_instance": "1", "data": data,
                                              "message": {"message_id": "MENU", "date": 0, "chat": {"id": uid, "type": "private"}}}}
st = {"n": 0, "id": 1, "MENU": 0, "queue": []}

GOOD_KEY = "AIzaSyB-goodgoodgoodgoodgoodgoodgoo02"
BAD_KEY = "AIzaSyC-badbadbadbadbadbadbadbadbad03"

class H(BaseHTTPRequestHandler):
    def log_message(self, *a): pass
    def do_GET(self):
        # Gemini's model list: how the bot checks a key without spending anything.
        if self.path.startswith("/v1beta/models"):
            key = self.headers.get("x-goog-api-key", "")
            if key == GOOD_KEY:
                code, out = 200, {"models": [{"name": "models/gemini-4-live"}]}
            else:
                code, out = 400, {"error": {"code": 400, "message": "API key not valid. Please pass a valid API key.", "status": "INVALID_ARGUMENT",
                                            "details": [{"@type": "type.googleapis.com/google.rpc.ErrorInfo", "reason": "API_KEY_INVALID"}]}}
            body = json.dumps(out).encode()
            self.send_response(code); self.send_header("Content-Length", str(len(body))); self.end_headers(); self.wfile.write(body)
            return
        self.send_response(404); self.send_header("Content-Length", "0"); self.end_headers()
    def do_POST(self):
        m = self.path.rsplit("/", 1)[1]; body = json.loads(self.rfile.read(int(self.headers["Content-Length"])) or b"{}")
        with lock: calls.append((time.time(), m, body))
        res = True
        if m == "getMe": res = {"id": 1, "is_bot": True, "first_name": "b", "username": "b_bot"}
        elif m == "getChat": res = {"id": body["chat_id"], "type": "private", "first_name": "Owner"}
        elif m == "getUpdates":
            time.sleep(0.4)
            with lock: q = st["queue"]; st["queue"] = []
            res = []
            for u in q:
                u = json.loads(json.dumps(u))
                mm = u.get("callback_query", {}).get("message")
                if mm: mm["message_id"] = st["MENU"]
                st["n"] += 1; u["update_id"] = st["n"]; res.append(u)
        elif m in ("sendMessage", "editMessageText"):
            with lock:
                mid = st["id"]; st["id"] += 1
                if "x:pn" in json.dumps(body.get("reply_markup", {})) and m == "sendMessage": st["MENU"] = mid
            res = {"message_id": mid, "date": 0, "chat": {"id": body["chat_id"], "type": "private"}}
        out = json.dumps({"ok": True, "result": res}).encode()
        self.send_response(200); self.send_header("Content-Length", str(len(out))); self.end_headers(); self.wfile.write(out)

def tg(update):
    with lock: st["queue"].append(update)

threading.Thread(target=soundiya, daemon=True).start()
srv = ThreadingHTTPServer(("127.0.0.1", 0), H); threading.Thread(target=srv.serve_forever, daemon=True).start()
cfg = os.path.join(WORK, "config.json")
json.dump({"token": TOKEN, "users": [OWNER], "api": f"http://127.0.0.1:{srv.server_address[1]}", "updates": False,
           "gemini_api": f"http://127.0.0.1:{srv.server_address[1]}", "panel_port": PORT}, open(cfg, "w")); os.chmod(cfg, 0o600)
time.sleep(0.3)
p = subprocess.Popen([BIN, "run", "--config", cfg, "--socket", SOCK], stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)

fails = []
def check(c, w): print(("ok   " if c else "FAIL ") + w); c or fails.append(w)

HOST = f"127.0.0.1:{PORT}"
def req(method, path, body=None, headers=None, raw=None):
    h = {"Host": HOST}
    if body is not None:
        h.update({"Origin": f"http://{HOST}", "Content-Type": "application/json"})
    h.update(headers or {})
    c = http.client.HTTPConnection("127.0.0.1", PORT, timeout=10)
    data = raw if raw is not None else (json.dumps(body).encode() if body is not None else None)
    c.putrequest(method, path, skip_host=True, skip_accept_encoding=True)
    for k, v in h.items():
        if v is not None: c.putheader(k, v)
    if data is not None: c.putheader("Content-Length", str(len(data)))
    try:
        c.endheaders(data)
        r = c.getresponse(); text = r.read().decode(errors="replace")
    except OSError as e:
        return 0, {}, str(e)
    finally:
        c.close()
    return r.status, dict((k.lower(), v) for k, v in r.getheaders()), text

def listening():
    try: socket.create_connection(("127.0.0.1", PORT), timeout=1).close(); return True
    except OSError: return False

def wait(cond, secs=8):
    end = time.time() + secs
    while time.time() < end:
        if cond(): return True
        time.sleep(0.2)
    return False

try:
    time.sleep(3.5)
    check(not listening(), "off by default: nothing listens")
    tg(msg(OWNER, "/admin"))
    check(wait(lambda: st["MENU"] != 0), "the owner opens /admin")
    tg(cb(OWNER, "x:pn"))
    check(wait(listening), "the owner turns the panel on: it listens")
    pin = json.load(open(os.path.join(WORK, "panel.json")))["pin"]
    check(oct(os.stat(os.path.join(WORK, "panel.json")).st_mode & 0o777) == "0o600", "panel.json is 0600")
    edits = [b for _, m, b in calls if m == "editMessageText" and "Веб-панель: включена" in b.get("text", "")]
    check(any(f"PIN <tg-spoiler>{pin}</tg-spoiler>" in b["text"] and f":{PORT}" in b["text"] for b in edits), "/admin shows the address and the PIN")
    check(json.load(open(os.path.join(WORK, "access.json"))).get("panel") is True, "the switch is saved")

    s, h, body = req("GET", "/")
    check(s == 200 and "soundiya" in body and "default-src 'none'" in h.get("content-security-policy", ""), "the page, with a strict CSP")
    check(req("GET", "/app.js")[0] == 200 and req("GET", "/app.css")[0] == 200, "script and styles")
    s, theme_h, theme = req("GET", "/theme.js")
    check(s == 200 and "javascript" in theme_h.get("content-type", "") and body.index("/theme.js") < body.index("/app.css"), "the theme is set before the page is drawn")
    csp = h.get("content-security-policy", "")
    check("font-src 'self'" in csp and "https://i.ytimg.com" in csp and "https://*.sndcdn.com" in csp, "the CSP lets in the own font and covers from SoundCloud and YouTube only")
    fs, fh, _ = req("GET", "/inter-cyrillic.woff2")
    check(fs == 200 and fh.get("content-type") == "font/woff2" and req("GET", "/inter-latin.woff2")[0] == 200, "the font is served by the bot itself")
    check(req("GET", "/api/station")[0] == 401, "no session: the speaker's numbers are refused")
    check(req("GET", "/api/state")[0] == 401, "no session: the state is refused")
    check(req("POST", "/api/cmd", {"do": "next"})[0] == 401, "no session: commands are refused")
    check(req("GET", "/api/me")[2] == '{"signed_in":false}', "/api/me says signed out")

    # Wrong PIN once, then the right one.
    wrong = "000000" if pin != "000000" else "111111"
    s, _, body = req("POST", "/api/login", {"pin": wrong})
    check(s == 401 and "Осталось попыток: 4" in body, "a wrong PIN counts down")
    s, h, _ = req("POST", "/api/login", {"pin": pin})
    cookie = h.get("set-cookie", "")
    check(s == 200 and "HttpOnly" in cookie and "SameSite=Strict" in cookie, "the right PIN: an HttpOnly, SameSite cookie")
    sid = cookie.split(";")[0]
    A = {"Cookie": sid}

    # Requests from elsewhere.
    check(req("POST", "/api/cmd", {"do": "next"}, {**A, "Origin": None})[0] == 403, "a change without Origin is refused")
    check(req("POST", "/api/cmd", {"do": "next"}, {**A, "Origin": "http://evil.example"})[0] == 403, "a change from another site is refused")
    check(req("POST", "/api/cmd", {"do": "next"}, {**A, "Content-Type": "text/plain"})[0] == 415, "a form-like body is refused")
    check(req("GET", "/api/state", None, {**A, "Host": "evil.example:%d" % PORT})[0] == 421, "another site's name (DNS rebinding) is refused")
    check(req("POST", "/api/cmd", None, A, raw=b"x" * 5000)[0] in (413, 403), "a big body is refused")
    big = req("GET", "/", None, {"X-Big": "y" * 9000})
    # Answered 431 and closed; the client may see the close before the answer.
    check(big[0] in (431, 0) and "soundiya" not in big[2], f"a huge head is refused ({big[0]})")
    check(req("PUT", "/api/state", None, A)[0] == 405, "other methods are refused")
    with lock: received.clear()

    # Signed in.
    s, _, body = req("GET", "/api/state", None, A); state = json.loads(body)
    check(s == 200 and state["queue"][0]["art"] == ART % 0 and state["queue"][1]["art"] == "", "state: covers only from sndcdn.com")
    yt = state["queue"][3]
    check((yt["source"], yt["art"], yt["url"]) == ("youtube", "https://i.ytimg.com/vi/abc/hqdefault.jpg", "https://www.youtube.com/watch?v=abc")
          and state["queue"][0]["source"] == "soundcloud", "a YouTube track comes with its cover, link and source, like a SoundCloud one")
    s, _, body = req("GET", "/api/station", None, A); numbers = json.loads(body) if s == 200 else {}
    check(s == 200 and numbers.get("bot") and isinstance(numbers.get("mem_total"), int) and numbers["mem_used"] <= numbers["mem_total"]
          and isinstance(numbers.get("uptime"), int) and "cpu" in numbers and "wifi" in numbers, f"the speaker's numbers for the tiles ({numbers})")
    s, _, body = req("POST", "/api/list", {"kind": "likes"}, A)
    check(s == 200 and len(json.loads(body)) == 30, "likes are listed")
    s, _, body = req("POST", "/api/list", {"kind": "playlists"}, A)
    check(s == 200 and json.loads(body)[0]["title"] == "Утро", "playlists are listed")
    s, _, body = req("POST", "/api/list", {"kind": "chart", "trending": True, "genre": "рок"}, A)
    check(s == 200 and len(json.loads(body)) == 12, "a chart is listed")
    s, _, body = req("POST", "/api/list", {"kind": "find", "q": "bonobo\nNEXT"}, A)
    check(s == 200 and len(json.loads(body)) == 6, "search results")
    check(json.loads(body)[0]["title"] == "Rain & Fog", "escaped titles are shown as typed")
    req("POST", "/api/cmd", {"do": "play", "ids": [1005, 1006, 1007]}, A)
    req("POST", "/api/cmd", {"do": "seek", "to": 90}, A)
    req("POST", "/api/cmd", {"do": "toggle"}, A)
    req("POST", "/api/cmd", {"do": "volume", "level": 40}, A)
    req("POST", "/api/cmd", {"do": "playlist", "id": 501}, A)
    req("POST", "/api/cmd", {"do": "sleep", "minutes": 30}, A)
    req("POST", "/api/cmd", {"do": "jump", "n": 3}, A)
    s, _, body = req("POST", "/api/cmd", {"do": "rm", "path": "/"}, A)
    check(s == 400, "an unknown command is refused")
    s, _, body = req("POST", "/api/cmd", {"do": "wave"}, A)
    # YouTube: lists, playing by id, the sign-in.
    s, _, body = req("POST", "/api/list", {"kind": "ytfind", "q": "кино"}, A); found = json.loads(body) if s == 200 else []
    check(len(found) == 5 and found[0]["source"] == "youtube" and found[0]["art"].startswith("https://i.ytimg.com/"), "a YouTube search is listed, covers and all")
    s, _, body = req("POST", "/api/list", {"kind": "ytliked"}, A)
    check(s == 200 and len(json.loads(body)) == 3, "the liked YouTube videos are listed")
    s, _, body = req("POST", "/api/cmd", {"do": "ytplay", "videos": ["a0000000001", "a0000000002"]}, A)
    check(s == 200 and "ok" in json.loads(body), "YouTube videos play by id")
    s, _, body = req("POST", "/api/cmd", {"do": "ytplay", "videos": ["a0000000001", "x\nNEXT"]}, A)
    check(s == 200 and "error" in json.loads(body), "a bad video id is refused, not passed on")
    for kind, n in [("ytsubs", 8), ("ytrecs", 12), ("ythistory", 6)]:
        s, _, body = req("POST", "/api/list", {"kind": kind}, A)
        check(s == 200 and len(json.loads(body)) == n, f"YouTube {kind} is listed")
    s, _, body = req("POST", "/api/list", {"kind": "ytmix", "video": "a0000000001"}, A)
    check(s == 200 and len(json.loads(body)) == 20, "a video's mix is listed")
    check("error" in json.loads(req("POST", "/api/list", {"kind": "ytmix", "video": "bad"}, A)[2]), "a mix of a bad id is refused")
    s, _, body = req("POST", "/api/list", {"kind": "ytchannel", "video": "a0000000001"}, A)
    check(s == 200 and len(json.loads(body)) == 3, "the videos of a video's channel are listed")
    check("error" in json.loads(req("POST", "/api/list", {"kind": "ytchannel", "video": "a000000000\n"}, A)[2]), "a channel of a bad id is refused")
    s, _, body = req("POST", "/api/list", {"kind": "ytplaylists"}, A); pls = json.loads(body) if s == 200 else []
    check([p["id"] for p in pls] == ["PLcar0", "PLcar1", "PLcar2"] and pls[0]["count"] == "10 видео", "the account's playlists, bad ids left out")
    s, _, body = req("POST", "/api/cmd", {"do": "ytopenpl", "id": "PLcar0"}, A)
    check(s == 200 and "ok" in json.loads(body), "a YouTube playlist plays")
    check("error" in json.loads(req("POST", "/api/cmd", {"do": "ytopenpl", "id": "PL x\nNEXT"}, A)[2]), "a bad playlist id is refused")
    many = ["a%010d" % i for i in range(40)]
    req("POST", "/api/cmd", {"do": "ytplay", "videos": many}, A)
    s, _, body = req("GET", "/api/youtube", None, A)
    check(s == 200 and json.loads(body).get("signed_in") is True and "problem" in json.loads(body), "the YouTube sign-in is shown")
    check(json.loads(body).get("history", 0) is None, "an older soundiya: nothing of the watch history")
    s, _, body = req("POST", "/api/youtube", {"do": "history", "on": True}, A)
    check(s == 200 and json.loads(body).get("history") is True, "the watch history turns on")
    s, _, body = req("POST", "/api/youtube", {"do": "history", "on": False}, A)
    check(s == 200 and json.loads(body).get("history") is False, "and off")
    check(req("POST", "/api/youtube", {"do": "history", "on": "on\nNEXT"}, A)[0] == 400, "on or off, nothing else")
    s, _, body = req("POST", "/api/youtube", {"do": "login"}, A)
    check(s == 200 and json.loads(body).get("code") == "ABCD-EFGH", "«Войти» gives the code to enter")
    s, _, body = req("POST", "/api/youtube", {"do": "logout"}, A)
    check(s == 200 and json.loads(body).get("signed_in") is False, "«Выйти» signs out")
    check(req("POST", "/api/youtube", {"do": "rm"}, A)[0] == 400, "other YouTube actions are refused")

    # Yandex Music: the search, the likes, an album or an artist whole, the sign-in with a code.
    def listed(kind, **more): return json.loads(req("POST", "/api/list", {"kind": kind, **more}, A)[2])
    def told(**cmd): return json.loads(req("POST", "/api/cmd", cmd, A)[2])
    found = listed("ymfind", q="кино\nNEXT")
    check(len(found) == 4 and found[0]["source"] == "yandex" and found[0]["art"].startswith("https://avatars.yandex.net/")
          and found[0]["url"] == "https://music.yandex.ru/album/9/track/100", f"a search in Yandex Music ({str(found)[:120]})")
    check(len(listed("ymliked")) == 6, "«Мне нравится» is listed")
    shelf = listed("ymalbums")
    check(len(shelf) == 3 and shelf[0] == {"id": "900", "title": "Shelf 0 & co", "artist": "Lantern", "count": 9, "art": ""} and len(listed("ymartists")) == 3,
          f"liked albums and artists, without a cover from elsewhere ({str(shelf)[:120]})")
    check("ok" in told(do="ymplay", tracks=["101", "102"]) and "ok" in told(do="ymlikes") and "ok" in told(do="ymopen", of="album", id="900")
          and "ok" in told(do="ymopen", of="artist", id="901"), "tracks, all the likes, an album and an artist play")
    pl = listed("ymplaylists")
    check([p["id"] for p in pl] == ["5:1000"] and pl[0]["art"].startswith("https://avatars.yandex.net/"), "the playlists of Yandex Music, a bad id left out")
    check("ok" in told(do="ymopen", of="playlist", id="5:1000") and "ok" in told(do="ymwave"), "a playlist and the wave play")
    s, _, body = req("GET", "/api/yandex", None, A)
    check(json.loads(body).get("wave") == {"diversity": "default", "mood": "all", "language": "any"}, f"the wave's settings ({body[:200]})")
    s, _, body = req("POST", "/api/yandex", {"do": "tune", "diversity": "favorite", "mood": "calm", "language": "any"}, A)
    check(json.loads(body) == {"wave": {"diversity": "favorite", "mood": "calm", "language": "any"}}, f"new settings ({body[:200]})")
    s, _, body = req("POST", "/api/yandex", {"do": "tune", "diversity": "favorite", "mood": "calm\nNEXT", "language": "any"}, A)
    check("error" in json.loads(body), "a setting with a line break is refused")
    check(wait(lambda: json.loads(req("GET", "/api/state", None, A)[2]).get("wave") is True), "the page knows that the wave plays")
    check(len(listed("ymartist", id="901")) == 7 and "error" in listed("ymartist", id="9\nNEXT"), "an artist's songs by the artist's id, a bad id refused")
    check(json.loads(req("GET", "/api/state", None, A)[2]).get("artists") == [], "an older soundiya does not name the artists")
    player["artists"] = [{"id": "901", "name": "Lantern"}, {"id": "9/..", "name": "x"}]
    check(wait(lambda: json.loads(req("GET", "/api/state", None, A)[2]).get("artists") == [{"id": "901", "name": "Lantern"}]),
          "whose the track is, without an id that cannot be asked for")
    check("error" in told(do="ymplay", tracks=["101", "x\nNEXT"]) and "error" in told(do="ymopen", of="album", id="9\nNEXT")
          and req("POST", "/api/cmd", {"do": "ymopen", "of": "x", "id": "9"}, A)[0] == 400, "bad ids are refused")
    s, _, body = req("GET", "/api/yandex", None, A); y = json.loads(body) if s == 200 else {}
    check(y.get("signed_in") is True and y.get("plus") is True and y.get("problem") == "", f"the state of the sign-in ({body[:120]})")
    s, _, body = req("POST", "/api/yandex", {"do": "logout"}, A); check(json.loads(body).get("signed_in") is False, "signed out")
    s, _, body = req("POST", "/api/yandex", {"do": "login"}, A); y = json.loads(body)
    check(y.get("code") == "abcd1234" and y.get("url") == "https://ya.ru/device" and y.get("expires_in") == 300, "a sign-in: the code and where to enter it")
    check(req("POST", "/api/yandex", {"do": "rm"}, A)[0] == 400 and req("GET", "/api/yandex", None, {})[0] == 401, "other actions, or no session, are refused")
    # Gemini settings: the same checks as the menus; a change is taken whole or not at all.
    s, _, body = req("GET", "/api/settings", None, A); g = json.loads(body) if s == 200 else {}
    check(s == 200 and g["talk"]["name"] == "Витя" and len(g["choices"]["characters"]) == 5 and g["keys"]["count"] == 0
          and "AIza" not in body, "the Gemini settings, their choices and the keys' count (never the keys)")
    s, _, body = req("POST", "/api/settings", {"talk": {"on": True, "name": "вика", "she": True, "character": "calm", "child_age": 5,
                                                         "minutes": 60, "rules": "Ребёнок любит поезда."}, "ask": {"voice": "alice"}}, A)
    g = json.loads(body) if s == 200 else {}
    check(s == 200 and g.get("talk", {}).get("name") == "Вика" and "в женском роде" in g["talk"]["prompt"] and "Ты спокойная" in g["talk"]["prompt"],
          "a change is saved and the agent is told so at once")
    saved = json.load(open(os.path.join(WORK, "access.json"))).get("ask", {})
    check((saved.get("name"), saved.get("she"), saved.get("talk"), saved.get("talk_minutes"), saved.get("voice")) == ("Вика", True, True, 60, "alice"),
          f"and kept in access.json ({saved})")
    s, _, body = req("POST", "/api/settings", {"talk": {"on": False, "minutes": 7}}, A)
    saved = json.load(open(os.path.join(WORK, "access.json"))).get("ask", {})
    check(s == 200 and "error" in json.loads(body) and saved.get("talk") is True, "one bad field leaves everything as it was")
    check(req("POST", "/api/settings", {"talk": {"admin": True}}, A)[0] == 400, "unknown settings are refused")
    # The chat on the home page: without keys the answer says so; empty and unknown are refused.
    s, _, body = req("GET", "/api/chat", None, A); c = json.loads(body) if s == 200 else {}
    check(s == 200 and c.get("lines") == [] and c.get("busy") is False and c.get("voice"), f"the chat starts empty ({body[:80]})")
    s, _, body = req("POST", "/api/chat", {"text": "  сколько\u0007 лететь   до Луны?  ", "speak": False}, A)
    lines = json.loads(body).get("lines", []) if s == 200 else []
    check(len(lines) == 2 and (lines[0]["who"], lines[0]["text"]) == ("me", "сколько лететь до Луны?")
          and lines[1]["who"] == "err" and "Ключ Gemini" in lines[1]["text"] and lines[1]["at"] > 0,
          f"a question and why there is no answer ({lines})")
    s, _, body = req("POST", "/api/chat", {"text": "   "}, A)
    check(s == 200 and json.loads(body).get("error") == "пустой вопрос", "an empty question is refused")
    check(req("POST", "/api/chat", {"text": "x", "admin": 1}, A)[0] == 400, "unknown chat fields are refused")
    # Gemini keys: masks only; a new key is checked with Google and saved, a refused one is not.
    s, _, body = req("GET", "/api/keys", None, A); k = json.loads(body) if s == 200 else {}
    check(s == 200 and k.get("keys") == [] and k.get("max") == 20, f"no keys yet ({body[:80]})")
    s, _, body = req("POST", "/api/keys", {"do": "add", "key": BAD_KEY}, A); k = json.loads(body) if s == 200 else {}
    check("не принял" in k.get("error", "") and BAD_KEY not in body, f"a key Google refuses is not saved ({body[:120]})")
    s, _, body = req("POST", "/api/keys", {"do": "add", "key": " " + GOOD_KEY + " "}, A); k = json.loads(body) if s == 200 else {}
    saved_keys = json.load(open(os.path.join(WORK, "gemini-keys.json"))).get("keys", [])
    check(k.get("ok", "").startswith("Ключ №1 сохранён, Google принял") and saved_keys == [GOOD_KEY]
          and GOOD_KEY not in body and k["keys"][0]["mask"].endswith("oo02") and k["keys"][0]["state"] == "ok",
          f"a good key is saved and shown only masked ({body[:160]})")
    s, _, body = req("POST", "/api/keys", {"do": "add", "key": GOOD_KEY}, A)
    check("уже есть" in json.loads(body).get("ok", ""), "the same key is kept once")
    s, _, body = req("POST", "/api/keys", {"do": "add", "key": "привет"}, A)
    check("не похоже на ключ" in json.loads(body).get("error", ""), "text that is not a key is refused")
    s, _, body = req("POST", "/api/keys", {"do": "check"}, A); k = json.loads(body) if s == 200 else {}
    check([c.get("ok") for c in k.get("checks", [])] == [True] and GOOD_KEY not in body, f"the keys are checked with Google ({body[:120]})")
    check(req("POST", "/api/keys", {"do": "show"}, A)[0] == 400 and req("POST", "/api/keys", {"do": "check", "all": 1}, A)[0] == 400,
          "unknown key actions are refused")
    s, _, body = req("POST", "/api/keys", {"do": "remove", "n": 1}, A); k = json.loads(body) if s == 200 else {}
    saved_keys = json.load(open(os.path.join(WORK, "gemini-keys.json"))).get("keys", [])
    check(k.get("keys") == [] and saved_keys == [] and "удалён" in k.get("ok", ""), "a key is removed")
    s, _, body = req("POST", "/api/keys", {"do": "remove", "n": 5}, A)
    check("нет ключа" in json.loads(body).get("error", ""), "a key that is not there cannot be removed")
    s, _, body = req("GET", "/api/station", None, A); tiles = json.loads(body) if s == 200 else {}
    check(isinstance(tiles.get("hist"), list) and len(tiles["hist"]) >= 1 and all(k in tiles for k in ("own", "temp", "soundiya")),
          f"the tiles' numbers come with their graph points ({str(tiles)[:160]})")
    # Time zone: the speaker's clock until one is chosen; a zone off the list is refused.
    s, _, body = req("GET", "/api/zone", None, A); z = json.loads(body) if s == 200 else {}
    check(s == 200 and z.get("zone") is None and any(o["id"] == "berlin" for o in z.get("zones", [])) and z.get("now"),
          f"the time zones and the bot's time ({body[:120]})")
    s, _, body = req("POST", "/api/zone", {"zone": "berlin"}, A); z = json.loads(body) if s == 200 else {}
    saved = json.load(open(os.path.join(WORK, "access.json")))
    check(s == 200 and z.get("zone") == "berlin" and saved.get("tz") == "berlin", f"a zone is chosen and kept ({saved.get('tz')})")
    s, _, body = req("POST", "/api/zone", {"zone": "../etc/passwd"}, A)
    saved = json.load(open(os.path.join(WORK, "access.json")))
    check(s == 200 and "error" in json.loads(body) and saved.get("tz") == "berlin", "a zone off the list is refused")
    check(req("POST", "/api/zone", {"zone": "utc", "x": 1}, A)[0] == 400, "unknown fields are refused")
    s, _, body = req("POST", "/api/zone", {"zone": None}, A)
    saved = json.load(open(os.path.join(WORK, "access.json")))
    check(s == 200 and json.loads(body).get("zone") is None and "tz" not in saved, "back to the speaker's clock")
    check(req("POST", "/api/settings", {"talk": {"on": False}}, {**A, "Origin": "http://evil.example"})[0] == 403, "settings from another site are refused")
    s, _, body = req("POST", "/api/voicetest", {"agent": False}, A)
    check(s == 200 and json.loads(body).get("ok"), "«Проверить голос» with Alice's voice: she says it")
    with lock: got = list(received)
    print("   soundiya got:", got)
    check("FIND bonobo NEXT" in got, "a search stays one line")
    for want in ["PLAYIDS 1005,1006,1007", "SEEK 29", "PAUSE", "VOLUME 40", "OPENPL 501", "SLEEP 30", "JUMP 3",
                 "YTFIND кино", "YTLIKED", "YTPLAYIDS a0000000001,a0000000002", "YTWATCH on", "YTWATCH off", "YTLOGIN", "YTLOGOUT",
                 "YTSUBS", "YTRECS", "YTHISTORY", "YTMIX a0000000001", "YTCHANNEL a0000000001", "YTPLAYLISTS", "YTOPENPL PLcar0"]:
        check(want in got, "→ " + want)
    check(not any("NEXT" in l and l.startswith("YT") for l in got), "nothing smuggled into a YouTube command")
    for want in ["YMFIND кино NEXT", "YMLIKED", "YMALBUMS", "YMARTISTS", "YMPLAYIDS 101,102", "YMLIKES", "YMOPEN album 900", "YMOPEN artist 901", "YMLIST artist 901", "YMPLAYLISTS", "YMOPEN playlist 5:1000", "YMWAVE", "YMTUNE favorite calm any", "YMLOGIN", "YMLOGOUT"]:
        check(want in got, "→ " + want)
    check(not any("NEXT" in l for l in got if l.startswith("YM") and not l.startswith("YMFIND ")), "nothing smuggled into a Yandex command")
    long = [l for l in got if l.startswith("YTPLAYIDS a0000000000")]
    check(long and len(long[0]) <= 300 and long[0].count(",") == 23, f"a long list is cut to what fits one line ({len(long[0]) if long else 0})")
    check(any(l.startswith("SAY Привет") for l in got), "→ SAY for Alice's voice test")
    wave = [l for l in got if l.startswith("PLAYIDS ") and l != "PLAYIDS 1005,1006,1007"]
    ids = [int(x) for x in wave[0].split(" ", 1)[1].split(",")] if wave else []
    liked = {t["id"] for t in LIKES}
    check(len(ids) == 25 and not (set(ids) & liked) and len(set(ids)) == 25, f"the wave: 25 new tracks, no likes ({len(ids)})")
    check(len({i // 10 for i in ids[:5]}) == 5, "the wave mixes its sources")

    # The heart: from the likes the panel keeps (1001 is among them), pressed off and on; a
    # YouTube video by its id, from the liked videos or not.
    def liked(): return json.loads(req("GET", "/api/state", None, A)[2]).get("liked")
    def press(on): return json.loads(req("POST", "/api/cmd", {"do": "like", "on": on}, A)[2])
    def sent(line):
        with lock: return line in received
    check(wait(lambda: liked() is True), "the heart: a liked track shows as liked")
    r = press(False)
    check(r.get("ok") == "убрано из лайков" and sent("UNLIKE sc 1001") and liked() is False, f"pressed: unliked at once ({r})")
    r = press(True)
    check(r.get("ok") == "♥ в лайках SoundCloud" and sent("LIKE sc 1001") and liked() is True, "pressed again: liked")
    queue = list(player["queue"])
    player["queue"] = queue + [YT("l0000000001", "Liked 1"), YT("z0000000009", "Not liked")]
    player["index"] = len(queue) + 1
    check(wait(lambda: liked() is True), "a liked YouTube video shows as liked")
    player["index"] = len(queue) + 2
    check(wait(lambda: liked() is False), "another one does not")
    r = press(True)
    check(r.get("ok") == "♥ в «Понравившихся» YouTube" and sent("LIKE yt z0000000009"), "liked by its video id")
    player["queue"] = queue + [YM(203, "Liked 3"), YM(777, "Not liked")]
    player["index"] = len(queue) + 1
    check(wait(lambda: liked() is True), "a liked track of Yandex Music shows as liked")
    r = press(False)
    check(r.get("ok") == "убрано из лайков" and sent("UNLIKE ym 203") and liked() is False, "unliked by its id")
    player["index"] = len(queue) + 2
    check(wait(lambda: liked() is False), "another one does not")
    r = press(True)
    check(r.get("ok") == "♥ в «Мне нравится» Яндекс Музыки" and sent("LIKE ym 777"), "liked by its id")
    r = json.loads(req("POST", "/api/cmd", {"do": "dislike"}, A)[2])
    check("не будет" in r.get("ok", "") and sent("DISLIKE ym 777"), f"not to be recommended any more ({r})")
    player["index"] = 1
    check(wait(lambda: json.loads(req("GET", "/api/state", None, A)[2]).get("index") == 1), "a track of SoundCloud plays")
    check("error" in json.loads(req("POST", "/api/cmd", {"do": "dislike"}, A)[2]), "only Yandex Music's tracks are disliked")
    player["queue"], player["index"] = queue, 2

    # Logout, then the lock.
    s, h, _ = req("POST", "/api/logout", {}, A)
    check(req("GET", "/api/state", None, A)[0] == 401, "after logout the session is gone")
    s, h, _ = req("POST", "/api/login", {"pin": pin}); sid2 = h.get("set-cookie", "").split(";")[0]
    for _ in range(4): req("POST", "/api/login", {"pin": wrong})
    s, _, body = req("POST", "/api/login", {"pin": wrong})
    check(s == 429 and "Попробуйте через 15 мин" in body, "five wrong PINs in a row lock the sign-in")
    s, _, _ = req("POST", "/api/login", {"pin": pin})
    check(s == 429, "locked: even the right PIN waits")
    check(wait(lambda: any(m == "sendMessage" and "неверных PIN" in b.get("text", "") for _, m, b in calls)), "the owner is told")
    check(req("GET", "/api/state", None, {"Cookie": sid2})[0] == 200, "a browser signed in before keeps working")

    if KEEP:
        # A fresh PIN (and no lock) for the screenshots; playing, with a cover.
        player.update(state="playing", position=74)
        player["queue"][1]["art"] = ART % 1
        tg(cb(OWNER, "x:pin")); time.sleep(2)
        print("PIN", json.load(open(os.path.join(WORK, "panel.json")))["pin"], flush=True)
        input()
    else:
        tg(cb(OWNER, "x:pin"))
        check(wait(lambda: req("GET", "/api/state", None, {"Cookie": sid2})[0] == 401), "a new PIN signs everyone out")
        tg(cb(OWNER, "x:pn"))
        check(wait(lambda: not listening()), "turned off: it stops listening")
finally:
    p.terminate(); out, err = p.communicate(timeout=10)

check(TOKEN not in err and pin not in err, "neither the token nor the PIN is in the log")
check(GOOD_KEY not in err + out and BAD_KEY not in err + out, "no Gemini key is in the log")
check("panel: listening" in err and "panel: turned off" in err or KEEP, "the log tells on and off")
print("--- log"); print(err.strip())
print("all passed" if not fails else f"{len(fails)} failed"); sys.exit(1 if fails else 0)
