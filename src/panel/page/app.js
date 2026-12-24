'use strict';
// soundiya-tg's web panel. Everything shown comes from the speaker as data and goes into the
// page as text (textContent), never as markup.

const $ = id => document.getElementById(id);
const GLYPH_NOTE = '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8"><path d="M9 18V5l11-2v13"/><circle cx="6" cy="18" r="3"/><circle cx="17" cy="16" r="3"/></svg>';
const GLYPH_LIKES = '<svg viewBox="0 0 24 24" fill="currentColor"><path d="M12 21s-7.5-4.6-9.5-9.3C1.2 8.6 3.3 5 6.8 5c2 0 3.4 1.1 4.2 2.3h2C13.8 6.1 15.2 5 17.2 5c3.5 0 5.6 3.6 4.3 6.7C19.5 16.4 12 21 12 21z"/></svg>';
const GLYPH_WAVE = '<svg viewBox="0 0 24 24" fill="currentColor"><path d="M12 2l2.2 6.3L20.5 10l-6.3 2.2L12 18.5l-2.2-6.3L3.5 10l6.3-1.7z"/><path d="M19 15l.9 2.4 2.4.9-2.4.9L19 21.6l-.9-2.4-2.4-.9 2.4-.9z"/></svg>';
const GLYPH_SIMILAR = '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><circle cx="12" cy="12" r="2"/><path d="M16.2 7.8a6 6 0 0 1 0 8.4"/><path d="M7.8 16.2a6 6 0 0 1 0-8.4"/><path d="M19 5a10 10 0 0 1 0 14"/><path d="M5 19A10 10 0 0 1 5 5"/></svg>';
const GLYPH_MIX = '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><circle cx="12" cy="12" r="8.5"/><circle cx="12" cy="12" r="2.5"/><path d="M12 3.5v3M20.5 12h-3"/></svg>';
const GLYPH_STAR = '<svg viewBox="0 0 24 24" fill="currentColor"><path d="M12 3l2.7 5.6 6.1.9-4.4 4.3 1 6.1L12 17l-5.4 2.9 1-6.1-4.4-4.3 6.1-.9z"/></svg>';
// The words soundiya knows for genres (its voice commands use the same).
const GENRES = [['Всё', ''], ['Хип-хоп', 'хип-хоп'], ['Электроника', 'электроника'], ['Хаус', 'хаус'], ['Техно', 'техно'],
  ['Рок', 'рок'], ['Поп', 'поп'], ['Джаз', 'джаз'], ['Эмбиент', 'эмбиент'], ['Классика', 'классика']];
const QUEUE = 25;
const SHOWN = 5;          // rows of a list before «Показать все»
const RECENT = 6;         // searches kept per source
const SOURCES = { soundcloud: 'SoundCloud', youtube: 'YouTube', yandex: 'Яндекс Музыка' };
const VIEWS = ['home', 'player', 'assistant', 'station', 'connections', 'charts', 'logs', 'updates'];
// «Колонка»'s parts: one item in the menu; tabs at the top of the page, on a phone a list on the first of them.
const STATION = ['station', 'connections', 'charts', 'logs', 'updates'];
// Parts of the assistant's page that links on other pages point at: the card it scrolls to.
const PARTS = { talk: 'talkcard', ask: 'askcard', keys: 'keyscard' };
// Pages with the settings' save bar: no mini player over it.
const FORMS = ['assistant'];
const PHONE = matchMedia('(max-width: 860px)');

let player = null;        // the last /api/state
let clock = { pos: 0, at: 0, dur: 0, running: false };
let queueSig = '';
let genre = '';
let chartTracks = [], likeTracks = [], resultTracks = [], resultSource = 'sc';
let signedIn = null;      // SoundCloud account on the speaker
let polling = null, stationPolling = null, systemPolling = null;
let view = 'home';
let source = 'sc';        // the source the player's page shows: sc, yt or ya

// The browser's own storage is a convenience (the source chosen, recent searches): it may be
// missing or full, and nothing breaks then.
function stored(key, fallback) { try { const v = localStorage.getItem(key); return v === null ? fallback : JSON.parse(v); } catch (e) { return fallback; } }
function store(key, value) { try { localStorage.setItem(key, JSON.stringify(value)); } catch (e) { /* not kept */ } }

// ---- talking to the speaker ----
async function api(path, body) {
  const opts = body === undefined
    ? { cache: 'no-store', credentials: 'same-origin' }
    : { method: 'POST', credentials: 'same-origin', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) };
  let r;
  try { r = await fetch(path, opts); } catch (e) { return { error: 'нет связи с колонкой' }; }
  if (r.status === 401 && path !== '/api/login') { showLogin(); return { error: 'нужен PIN' }; }
  try { return await r.json(); } catch (e) { return { error: 'ошибка ' + r.status }; }
}
const cmd = body => api('/api/cmd', body);
const list = body => api('/api/list', body);

function show(el, text, isErr) {
  el.textContent = text || '';
  el.className = 'msg' + (text ? (isErr ? ' err' : ' ok') : '');
}
function busy(el, text) { el.className = 'msg'; el.textContent = text; }
async function run(el, label, body, done) {
  busy(el, label);
  const r = await cmd(body);
  if (r.error) show(el, r.error, true); else show(el, done || '');
  setTimeout(refresh, 400);
  setTimeout(refresh, 1500);
  return r;
}

function mmss(sec) {
  sec = Math.max(0, Math.floor(sec || 0));
  const h = Math.floor(sec / 3600), m = Math.floor(sec % 3600 / 60), s = String(sec % 60).padStart(2, '0');
  return h ? h + ':' + String(m).padStart(2, '0') + ':' + s : m + ':' + s;
}
// "3 ключа", "5 ключей": the word a number asks for.
function plural(n, one, few, many) {
  const d = n % 10, h = n % 100;
  return n + ' ' + (d === 1 && h !== 11 ? one : d >= 2 && d <= 4 && (h < 12 || h > 14) ? few : many);
}
// The bot's words come in small letters (its menus use them inside a sentence).
function cap(text) { return text ? text[0].toUpperCase() + text.slice(1) : ''; }
// Covers only from SoundCloud's, YouTube's and Yandex's image servers (the page's CSP says the same).
function okArt(url) { return /^https:\/\/([a-z0-9.-]+\.sndcdn\.com|i\.ytimg\.com|avatars\.(mds\.)?yandex\.net)\//.test(url || ''); }
// SoundCloud covers come in sizes: the list size is small, the player wants a bigger one.
function artSize(url, size) { return url ? url.replace(/-large\.(jpg|png)$/, '-' + size + '.$1') : ''; }
function okPage(url) { return /^https:\/\/(soundcloud\.com\/|www\.youtube\.com\/watch\?v=|music\.yandex\.ru\/)/.test(url || ''); }
function setIcon(button, name) {
  if (button.dataset.icon === name) return;
  button.dataset.icon = name;
  button.querySelector('use').setAttribute('href', '#i-' + name);
}
// An <img> that shows `url`, or hides itself (the glyph under it shows) when there is none.
function setCover(img, url) {
  if (!url) { img.hidden = true; img.removeAttribute('src'); delete img.dataset.src; return; }
  if (img.dataset.src === url) return;
  img.dataset.src = url;
  img.referrerPolicy = 'no-referrer';
  img.onload = () => { img.hidden = false; };
  img.onerror = () => { img.hidden = true; };
  img.src = url;
}

// ---- motion ----
// A spring without overshoot. It starts from where the thing is now, with the speed it has, so
// any move can be caught and turned half-way. With "less motion" set, things just change place.
const CALM = matchMedia('(prefers-reduced-motion: reduce)');
function spring(values, response, draw) {
  const w = 2 * Math.PI / response;
  const s = { x: values.slice(), v: values.map(() => 0), to: values.slice(), frame: 0 };
  let last = 0, done = null;
  const tick = now => {
    const dt = Math.max(0, Math.min(.064, (now - last) / 1000)); last = now;
    let still = true;
    for (let i = 0; i < s.x.length; i++) {
      const a = s.x[i] - s.to[i], b = s.v[i] + w * a, e = Math.exp(-w * dt);
      s.x[i] = s.to[i] + (a + b * dt) * e;
      s.v[i] = (b - w * (a + b * dt)) * e;
      if (Math.abs(s.x[i] - s.to[i]) > .3 || Math.abs(s.v[i]) > 8) still = false;
    }
    if (!still) { s.frame = requestAnimationFrame(tick); draw(s.x); return; }
    const after = done;
    s.set(s.to);
    if (after) after();
  };
  s.set = to => { cancelAnimationFrame(s.frame); s.frame = 0; done = null; s.x = to.slice(); s.to = to.slice(); s.v.fill(0); draw(s.x); };
  s.go = (to, after) => {
    if (CALM.matches) { s.set(to); if (after) after(); return; }
    s.to = to.slice(); done = after || null;
    if (!s.frame) { last = performance.now(); s.frame = requestAnimationFrame(tick); }
  };
  return s;
}
// The mark under the chosen one of a few: it slides there.
const thumbs = new Map();
function slide(box) {
  let t = thumbs.get(box);
  if (!t) {
    const el = document.createElement('span'); el.className = 'thumb'; el.setAttribute('aria-hidden', 'true');
    box.prepend(el);
    t = { el, placed: false, at: spring([0, 0, 0, 0], .35, ([x, y, w, h]) => {
      el.style.transform = 'translate(' + x + 'px, ' + y + 'px)'; el.style.width = w + 'px'; el.style.height = h + 'px';
    }) };
    thumbs.set(box, t);
    // Its page is shown, or the window changes.
    new ResizeObserver(() => slide(box)).observe(box);
  }
  const on = box.querySelector('.on');
  t.el.hidden = !on;
  if (!on || !on.offsetWidth) { t.placed = false; return; }
  const to = [on.offsetLeft, on.offsetTop, on.offsetWidth, on.offsetHeight];
  if (t.placed) t.at.go(to); else { t.placed = true; t.at.set(to); }
}
// A row of buttons, one of them chosen.
function choose(box, chosen) {
  box.querySelectorAll('button').forEach(b => {
    const on = chosen(b);
    b.dataset.w = b.textContent; // keeps the width of the bold word (app.css)
    b.classList.toggle('on', on);
    b.setAttribute('aria-pressed', String(on));
  });
  slide(box);
}

// ---- sign-in ----
function showLogin() {
  stopPolling();
  $('app').hidden = true;
  $('login').hidden = false;
  setTimeout(() => $('pin').focus(), 50);
}
$('loginform').addEventListener('submit', async e => {
  e.preventDefault();
  const pin = $('pin').value.trim();
  if (!pin) return;
  busy($('loginmsg'), 'Проверяю…');
  const r = await api('/api/login', { pin });
  $('pin').value = '';
  if (r.error) { show($('loginmsg'), r.error, true); return; }
  show($('loginmsg'), '');
  start();
});
document.querySelectorAll('.logout').forEach(b => b.addEventListener('click', async () => { await api('/api/logout', {}); showLogin(); }));

// ---- pages ----
function go(name) {
  // Older links: the music pages are the player now, Gemini is the conversation.
  if (['soundcloud', 'youtube', 'yandex', 'music'].includes(name)) { setSource({ youtube: 'yt', yandex: 'ya' }[name] || stored('source', 'sc')); name = 'player'; }
  if (name === 'gemini') name = 'assistant';
  const part = PARTS[name], from = view;
  view = part ? 'assistant' : VIEWS.includes(name) ? name : 'home';
  const mark = (a, on) => {
    a.classList.toggle('on', on);
    if (on) a.setAttribute('aria-current', 'page'); else a.removeAttribute('aria-current');
  };
  const section = STATION.includes(view) ? 'station' : view;
  $('app').classList.toggle('athome', view === 'home');
  document.querySelectorAll('[data-view]').forEach(a => mark(a, a.dataset.view === section));
  document.querySelectorAll('[data-tab]').forEach(a => mark(a, a.dataset.tab.split(' ').includes(view)));
  // Between «Колонка»'s parts the heading and the tabs stay as they are; only what is under them changes.
  const within = section === 'station' && STATION.includes(from);
  document.querySelectorAll('.page').forEach(p => {
    p.classList.toggle('on', p.id === 'page-' + view);
    p.classList.toggle('part', within);
    p.classList.toggle('up', within && view === 'station');
  });
  if (section === 'station') placeTabs();
  closeSheet();
  foldMini(false); foldAt = null;
  renderMini();
  refreshStation();
  if (view === 'home') { loadSettings(); loadChat(); }
  if (view === 'station') loadZone();
  if (view === 'station' || view === 'connections') { refreshYouTube(); refreshYandex(); loadSettings(); }
  if (view === 'assistant') { loadSettings(); loadKeys(); }
  if (view === 'charts') loadCharts();
  if (view === 'logs') { logSig = ''; loadLogs(true); }
  if (view === 'updates') loadUpdates();
  if (part && name !== 'talk') requestAnimationFrame(() => $(part).scrollIntoView({ block: 'start' }));
  else window.scrollTo({ top: 0 });
}
// «Колонка»'s tabs go under the open part's heading.
function placeTabs() {
  const bar = $('ktabs');
  $('page-' + view).querySelector('.ph').after(bar);
  bar.querySelectorAll('a').forEach(a => {
    const on = a.dataset.part === view;
    a.classList.toggle('on', on);
    if (on) a.setAttribute('aria-current', 'page'); else a.removeAttribute('aria-current');
  });
  slide(bar);
}
window.addEventListener('hashchange', () => go(location.hash.slice(1)));
// On a phone a part opens from the list, and «‹ Колонка» goes back to it by the same step as the
// phone's own back button: the two don't pile pages up in the history.
document.querySelectorAll('#klist a, .linkrow').forEach(a => a.addEventListener('click', e => {
  if (!PHONE.matches || e.ctrlKey || e.metaKey || e.shiftKey) return;
  e.preventDefault();
  history.pushState({ list: true }, '', a.getAttribute('href'));
  go(location.hash.slice(1));
}));
document.querySelectorAll('.back').forEach(a => a.addEventListener('click', e => {
  if (!history.state || !history.state.list) return;
  e.preventDefault();
  history.back();
}));
// The list: in a word, what is behind each. The connections as their own page shows them.
function renderParts() {
  const all = ['c-sc', 'c-yt', 'c-ya', 'c-keys', 'c-bot'].map($), ok = all.filter(c => c.classList.contains('ok')).length;
  $('k-conn').textContent = all.some(c => c.textContent === '–') ? '' : ok === all.length ? 'Всё работает' : ok + ' из ' + all.length;
  $('k-charts').textContent = station && has(station.cpu) ? 'Процессор ' + station.cpu + ' %' : '';
  const newer = upd && ((upd.bot || {}).newer || (upd.soundiya || {}).newer);
  $('k-upd').textContent = newer ? 'Есть новая' : station ? bare(station.bot) : '';
}

// ---- the whole player as a sheet over the page (on a phone) ----
// It comes out of the mini player and goes back into it. A finger moves it one to one; let go,
// it carries on with the finger's speed to where that was heading.
let sheetOpen = false, sheetHome = 0;
const panel = spring([0], .35, ([y]) => {
  const el = $('player').style;
  el.transform = y ? 'translateY(' + y + 'px)' : '';
  el.borderRadius = y > 0 ? '28px 28px 0 0' : '';
  el.opacity = y > sheetHome - 90 ? String(Math.max(0, (sheetHome - y) / 90)) : '';
});
function raiseSheet() {
  if ($('app').classList.contains('sheet')) return;
  sheetHome = $('mini').hidden ? innerHeight - 80 : $('mini').getBoundingClientRect().top;
  $('app').classList.add('sheet');
  document.body.style.overflow = 'hidden';
  $('player').scrollTop = 0;
  panel.set([sheetHome]);
}
function dropSheet() {
  sheetOpen = false;
  $('app').classList.remove('sheet');
  document.body.style.overflow = '';
  panel.set([0]);
  renderMini();
}
function settleSheet(open, speed) {
  sheetOpen = open;
  if (!open) renderMini();
  if (speed) panel.v[0] = speed;
  panel.go([open ? 0 : sheetHome], open ? renderMini : dropSheet);
}
function openSheet() {
  if (!PHONE.matches) { if (view !== 'player') location.hash = '#player'; return; }
  raiseSheet();
  settleSheet(true);
}
function closeSheet() { if ($('app').classList.contains('sheet')) settleSheet(false); }
$('miniopen').addEventListener('click', openSheet);
$('sheetclose').addEventListener('click', closeSheet);
PHONE.addEventListener('change', dropSheet);

// Dragging: up from the mini player, down by the sheet's top part.
function dragSheet(handle) {
  let d = null;
  const grab = y => { d.moved = true; d.y = y; raiseSheet(); d.from = panel.x[0]; panel.set(panel.x); handle.setPointerCapture(d.id); };
  handle.addEventListener('pointerdown', e => {
    if (!PHONE.matches || !e.isPrimary || e.button) return;
    d = { id: e.pointerId, x: e.clientX, y: e.clientY, from: 0, moved: false, track: [[e.timeStamp, e.clientY]] };
    if (panel.frame) grab(e.clientY); // caught on its way
  });
  handle.addEventListener('pointermove', e => {
    if (!d || e.pointerId !== d.id) return;
    const dy = e.clientY - d.y;
    if (!d.moved) {
      if (Math.max(Math.abs(dy), Math.abs(e.clientX - d.x)) < 8) return;
      if (Math.abs(e.clientX - d.x) > Math.abs(dy)) { d = null; return; }
      grab(e.clientY);
    }
    d.track.push([e.timeStamp, e.clientY]);
    while (d.track.length > 2 && e.timeStamp - d.track[0][0] > 100) d.track.shift();
    let y = d.from + e.clientY - d.y;
    // Past the top it gives way less and less.
    if (y < 0) y = y * innerHeight * .55 / (innerHeight - .55 * y);
    d.at = Math.min(y, sheetHome);
    if (!CALM.matches) panel.set([d.at]);
  });
  const end = e => {
    if (!d || e.pointerId !== d.id) return;
    const g = d; d = null;
    if (!g.moved) return;
    // The click that ends a drag is not a press.
    const eat = c => { c.stopPropagation(); c.preventDefault(); };
    handle.addEventListener('click', eat, { capture: true });
    setTimeout(() => handle.removeEventListener('click', eat, { capture: true }), 60);
    const [t0, y0] = g.track[0], [t1, y1] = g.track[g.track.length - 1];
    const speed = e.type === 'pointerup' && t1 > t0 && e.timeStamp - t1 < 80 ? (y1 - y0) / (t1 - t0) * 1000 : 0;
    const at = g.at === undefined ? g.from : g.at;
    settleSheet(at + speed * .499 < sheetHome / 2, speed);
  };
  handle.addEventListener('pointerup', end);
  handle.addEventListener('pointercancel', end);
  handle.addEventListener('dragstart', e => e.preventDefault());
}
dragSheet($('miniopen'));
dragSheet($('player').querySelector('.np-sheet'));
dragSheet($('player').querySelector('.np-top'));

// ---- the player ----
function current() { return player && player.index > 0 ? player.queue[player.index - 1] : null; }

// The rings around the covers: how much of the track has gone.
function ring(id, pct) {
  const c = $(id);
  c.style.strokeDashoffset = 100 - pct;
  c.classList.toggle('some', pct > 0);
}
function drawPosition() {
  const t = clock.running ? clock.pos + (Date.now() - clock.at) / 1000 : clock.pos;
  const pos = clock.dur ? Math.min(t, clock.dur) : t;
  $('pos').textContent = mmss(pos);
  const pct = clock.dur ? Math.min(100, pos / clock.dur * 100) : 0;
  if (!seekDrag) { $('progress').style.width = pct + '%'; $('seekdot').style.left = pct + '%'; ring('npring', pct); }
  $('miniprogress').style.width = pct + '%'; ring('miniring', pct);
  ring('hpring', pct);
  $('hppos').textContent = mmss(pos);
}
setInterval(drawPosition, 500);

function stateText(s) {
  if (s.voice) return 'голосовое сообщение';
  if (s.state === 'loading') return 'загружаю…';
  if (s.state === 'paused') return 'пауза';
  return s.sleep ? 'сон через ' + s.sleep + ' мин' : '';
}

function renderPlayer(s) {
  player = s;
  const t = current();
  const idle = !t || s.state === 'idle';
  $('player').dataset.state = idle ? 'idle' : s.state;
  $('mini').dataset.state = $('player').dataset.state;
  $('source').textContent = t ? SOURCES[t.source] || SOURCES.soundcloud : '';
  $('state').textContent = stateText(s);
  $('seek').querySelector('.bar').classList.toggle('busy', s.state === 'loading');
  $('title').textContent = t ? t.title : 'Ничего не играет';
  renderArtist(s, t);
  const art = t && okArt(t.art) ? artSize(t.art, 't500x500') : '';
  setCover($('cover'), art);
  $('dur').textContent = mmss(t ? t.duration : 0);
  renderHomePlayer(t, s, idle, art);
  clock = { pos: s.position || 0, at: Date.now(), dur: t ? t.duration : 0, running: s.state === 'playing' };
  drawPosition();
  const want = s.state === 'playing' ? 'pause' : 'play';
  setIcon($('toggle'), want);
  setIcon($('minitoggle'), want);
  setIcon($('hptoggle'), want);
  $('repeatbtn').classList.toggle('on', !!s.repeat);
  $('repeatbtn').setAttribute('aria-pressed', String(!!s.repeat));
  $('openbtn').disabled = !(t && okPage(t.url));
  $('openbtn').title = 'Открыть ' + ({ youtube: 'на YouTube', yandex: 'в Яндекс Музыке' }[t && t.source] || 'на SoundCloud');
  if (!volDragging && typeof s.volume === 'number') setVolume(s.volume);
  choose($('sleepseg'), b => Number(b.dataset.min) === 0 && !s.sleep);
  $('sleeptext').textContent = s.sleep ? 'Сон через ' + s.sleep + ' мин' : 'Таймер сна';
  $('sleepbtn').classList.toggle('on', !$('sleeppop').hidden || !!s.sleep);
  $('sheetq').textContent = s.queue.length && s.index ? s.index + ' из ' + s.queue.length : '';
  renderQueue(s);
  renderMini();
  renderLike(s);
  renderWave();
  markPlaying();
  if (signedIn !== s.signed_in) { signedIn = s.signed_in; renderForYou(); loadMine(); }
  setState($('c-sc'), s.signed_in ? 'Вход выполнен' : 'Без входа', s.signed_in ? true : null);
  $('c-schow').hidden = !!s.signed_in;
  renderParts();
  renderAbout(s);
  renderYtForYou();
  online(true);
}

// The track on the home page's card.
function renderHomePlayer(t, s, idle, art) {
  $('hplayer').dataset.state = idle ? 'idle' : s.state;
  $('hpsrc').textContent = t ? (SOURCES[t.source] || SOURCES.soundcloud) + (s.state === 'paused' ? ' · пауза' : '') : '';
  $('hptitle').textContent = t ? t.title : 'Ничего не играет';
  $('hpartist').textContent = t ? t.artist : 'Включи что-нибудь или скажи Алисе';
  setCover($('hpcover'), art);
  $('hpdur').textContent = mmss(t ? t.duration : 0);
  $('naveq').hidden = idle || s.state !== 'playing';
}

// The mini player: on a phone it floats over every page but the settings with their save bar (a tap
// opens the whole player); on a computer it is a card in the menu, on the pages without a player.
function placeMini() {
  if (PHONE.matches) document.querySelector('.tabs').before($('mini'));
  else document.querySelector('.side .spacer').after($('mini'));
}
placeMini();
PHONE.addEventListener('change', placeMini);
function renderMini() {
  const t = current();
  const playing = !!t && !!player && player.state !== 'idle';
  const show = playing && !sheetOpen && !(PHONE.matches ? FORMS : ['home', 'player']).includes(view);
  $('mini').hidden = !show;
  $('app').classList.toggle('withmini', show);
  if (!show) return;
  $('minititle').textContent = t.title;
  $('miniartist').textContent = !PHONE.matches ? t.artist : t.artist + ' · ' + (t.source === 'yandex' ? 'Яндекс' : SOURCES[t.source] || SOURCES.soundcloud) + (player.state === 'paused' ? ' · пауза' : '');
  setCover($('minicover'), okArt(t.art) ? t.art : '');
}

// On a phone it folds into a circle while the page scrolls down; a little way up, or the top of
// the page, opens it again.
let foldAt = null;        // the farthest the page went the way it is not going now
function foldMini(on) { $('mini').classList.toggle('small', on); }
window.addEventListener('scroll', () => {
  // Pulled past its end, a page springs back: that is not scrolling up.
  const y = Math.max(0, Math.min(scrollY, document.documentElement.scrollHeight - innerHeight));
  if (foldAt === null || !PHONE.matches || $('mini').hidden) { foldAt = y; return; }
  const small = $('mini').classList.contains('small');
  foldAt = small ? Math.max(foldAt, y) : Math.min(foldAt, y);
  if (small ? foldAt - y > 12 || y < 8 : y - foldAt > 24) { foldMini(!small); foldAt = y; }
}, { passive: true });

function renderQueue(s) {
  const sig = s.index + '|' + s.state + '|' + s.queue.map(q => q.id).join(',');
  if (sig === queueSig) return;
  queueSig = sig;
  const q = $('queue');
  q.replaceChildren(...s.queue.map((t, i) => trackItem(t, String(i + 1), () => jump(i + 1),
    i + 1 === s.index && s.state !== 'idle' ? 'now' : '')));
  $('qempty').style.display = s.queue.length ? 'none' : 'block';
  $('qcount').textContent = s.queue.length && s.index ? ' ' + s.index + '/' + s.queue.length : '';
}
// The track that plays is marked wherever it is listed: search, likes, charts, the queue.
let markedId = null;
function markPlaying() {
  const t = current();
  const id = t && player.state !== 'idle' ? String(t.id) : null;
  if (id === markedId && !document.querySelector('[data-id]:not(.marked)')) return;
  markedId = id;
  document.querySelectorAll('[data-id]').forEach(el => {
    el.classList.add('marked');
    el.classList.toggle('playing', el.dataset.id === id);
  });
}
async function jump(n) { await run($('actmsg'), 'Включаю…', { do: 'jump', n }); }

// One line under the heading of the home page and of «Колонка»'s parts, the same everywhere.
let reachable = true;
function online(ok) {
  reachable = ok;
  $('logo').classList.toggle('off', !ok);
  renderStatus();
  renderHomeState();
}
function renderStatus() {
  const up = station && has(station.uptime) ? ' · работает ' + uptimeText(station.uptime) : '';
  document.querySelectorAll('.sub, .sub .dot').forEach(e => e.classList.toggle('off', !reachable));
  document.querySelectorAll('.sub .line').forEach(l => { l.textContent = reachable ? 'На связи' + up : 'Нет связи с колонкой'; });
}

async function refresh() {
  const s = await api('/api/state');
  if (s.error) {
    if ($('app').hidden) return;
    online(false);
    $('state').textContent = s.error === 'нужен PIN' ? '' : s.error;
    return;
  }
  renderPlayer(s);
}
function startPolling() {
  stopPolling();
  polling = setInterval(() => { if (!document.hidden) refresh(); }, 1500);
  stationPolling = setInterval(() => { if (!document.hidden) refreshStation(); }, 5000);
  systemPolling = setInterval(() => { if (!document.hidden) refreshSystem(); }, 4000);
}
function stopPolling() {
  if (polling) clearInterval(polling);
  if (stationPolling) clearInterval(stationPolling);
  if (systemPolling) clearInterval(systemPolling);
  polling = stationPolling = systemPolling = null;
}
document.addEventListener('visibilitychange', () => { if (!document.hidden && polling) refresh(); });

// Buttons with data-cmd: prev, toggle, next, similar (in the player and the mini player).
document.querySelectorAll('[data-cmd]').forEach(b => b.addEventListener('click', async () => {
  b.classList.add('pending');
  const labels = { similar: 'Подбираю похожие…' };
  await run($('actmsg'), labels[b.dataset.cmd] || '', { do: b.dataset.cmd });
  b.classList.remove('pending');
}));
$('repeatbtn').addEventListener('click', () => run($('actmsg'), '', { do: 'repeat', on: !(player && player.repeat) }));
$('openbtn').addEventListener('click', () => {
  const t = current();
  if (t && okPage(t.url)) window.open(t.url, '_blank', 'noopener,noreferrer');
});

// The heart: the playing track into its source's likes or out of them. It turns
// at once and back if refused; until the panel knows (s.liked null) it shows as not liked.
let likeBusy = false;
const HEARTS = ['likebtn', 'hplike'];
function renderLike(s) {
  const t = current();
  const can = !!t && s.state !== 'idle' && (t.source === 'youtube' ? !!videoOf(t) : t.source === 'yandex' ? !!yandexOf(t) : true);
  for (const id of HEARTS) {
    const b = $(id);
    b.parentElement.classList.toggle('has-like', can);
    b.hidden = !can;
    if (likeBusy) continue;
    b.setAttribute('aria-pressed', String(s.liked === true));
    b.title = s.liked === true ? 'Убрать из лайков' : 'Нравится';
  }
  // «Не нравится»: only Yandex Music listens to it.
  const two = can && t.source === 'yandex';
  $('dislikebtn').parentElement.classList.toggle('has-two', two);
  $('dislikebtn').hidden = !two;
}
$('dislikebtn').addEventListener('click', async () => {
  const b = $('dislikebtn');
  if (b.disabled) return;
  b.disabled = true;
  const r = await run($('actmsg'), 'Говорю Яндексу…', { do: 'dislike' });
  b.disabled = false;
  if (r.error) return;
  show($('actmsg'), r.ok);
  yaLoaded = 0; if (source === 'ya') loadYandex();
});
async function toggleLike(b) {
  if (likeBusy) return;
  const on = b.getAttribute('aria-pressed') !== 'true';
  const t = current();
  const press = v => HEARTS.forEach(id => $(id).setAttribute('aria-pressed', String(v)));
  likeBusy = true;
  press(on);
  const r = await run($('actmsg'), on ? 'Ставлю лайк…' : 'Убираю лайк…', { do: 'like', on });
  likeBusy = false;
  if (r.error) { press(!on); return; }
  show($('actmsg'), r.ok);
  // "Мои лайки" are read again.
  if (t && t.source === 'youtube') ytLoaded = 0;
  else if (t && t.source === 'yandex') { yaLoaded = 0; if (source === 'ya') loadYandex(); }
  else if (signedIn) loadMine();
}
HEARTS.forEach(id => $(id).addEventListener('click', () => toggleLike($(id))));

// Seek: press or drag on the bar.
let seekDrag = false;
function showSeek(f) {
  $('progress').style.width = f * 100 + '%'; $('seekdot').style.left = f * 100 + '%';
  ring('npring', f * 100);
}
function seekFraction(e) {
  const r = $('seek').getBoundingClientRect();
  return Math.min(1, Math.max(0, (e.clientX - r.left) / r.width));
}
$('seek').addEventListener('pointerdown', e => {
  if (!clock.dur) return;
  seekDrag = true; $('seek').classList.add('drag'); $('seek').setPointerCapture(e.pointerId);
  showSeek(seekFraction(e));
});
$('seek').addEventListener('pointermove', e => {
  if (!seekDrag) return;
  const f = seekFraction(e); showSeek(f);
  $('pos').textContent = mmss(f * clock.dur);
});
$('seek').addEventListener('pointerup', async e => {
  if (!seekDrag) return;
  seekDrag = false; $('seek').classList.remove('drag');
  const to = Math.round(seekFraction(e) * clock.dur);
  clock = { ...clock, pos: to, at: Date.now() };
  await run($('actmsg'), '', { do: 'seek', to });
});
$('seek').addEventListener('pointercancel', () => { seekDrag = false; $('seek').classList.remove('drag'); });

// Volume: the slider, − and +; sent once it stops moving.
let volDragging = false, volTimer = null;
function setVolume(level) {
  const r = $('volrange');
  r.value = level;
  r.style.setProperty('--p', level + '%');
  $('volval').textContent = level;
  const ten = Math.round(level / 10);
  $('hvolrange').value = ten;
  $('hvolrange').style.setProperty('--p', ten * 10 + '%');
  $('hvolval').textContent = ten;
}
function sendVolume(level) {
  volDragging = true;
  setVolume(level);
  clearTimeout(volTimer);
  volTimer = setTimeout(async () => {
    await cmd({ do: 'volume', level: Number($('volrange').value) });
    volDragging = false;
  }, 250);
}
$('volrange').addEventListener('input', () => sendVolume(Number($('volrange').value)));
$('voldown').addEventListener('click', () => sendVolume(Math.max(0, Number($('volrange').value) - 5)));
$('volup').addEventListener('click', () => sendVolume(Math.min(100, Number($('volrange').value) + 5)));
// The home card: Alice's steps, 0–10.
$('hvolrange').addEventListener('input', () => sendVolume(Number($('hvolrange').value) * 10));
$('hvoldown').addEventListener('click', () => sendVolume(Math.max(0, Number($('hvolrange').value) - 1) * 10));
$('hvolup').addEventListener('click', () => sendVolume(Math.min(10, Number($('hvolrange').value) + 1) * 10));

// The sleep timer.
$('sleepbtn').addEventListener('click', () => {
  const open = $('sleeppop').hidden;
  $('sleeppop').hidden = !open; $('sleepbtn').setAttribute('aria-expanded', String(open));
  $('player').classList.toggle('sleeping', open);
  $('sleepbtn').classList.toggle('on', open || !!(player && player.sleep));
});
$('sleepseg').addEventListener('click', e => {
  const b = e.target.closest('button'); if (!b) return;
  const minutes = Number(b.dataset.min);
  run($('actmsg'), '', { do: 'sleep', minutes }, minutes ? 'Колонка уснёт через ' + minutes + ' мин' : 'Таймер выключен');
});

// The queue or an artist's songs open under the player; in the phone's opened player, in the
// cover's place.
function below(id) {
  $('qpop').hidden = id !== 'qpop'; $('whopop').hidden = id !== 'whopop';
  $('qbtn').setAttribute('aria-expanded', String(id === 'qpop')); $('qbtn').classList.toggle('on', id === 'qpop');
  $('player').classList.toggle('qopen', !!id);
  if (id !== 'whopop') whoOpen = null;
  markWho();
}
function showQueue(on) {
  below(on ? 'qpop' : '');
  // The playing track in sight: in the opened player, in the middle, with what comes next.
  const now = on && $('queue').querySelector('li.now');
  if (now) now.scrollIntoView({ block: $('app').classList.contains('sheet') ? 'center' : 'nearest' });
}
$('qbtn').addEventListener('click', () => showQueue($('qpop').hidden));
document.addEventListener('keydown', e => {
  if (e.key !== 'Escape') return;
  if (sheetOpen) closeSheet();
  else if ($('player').classList.contains('qopen')) below('');
});

// Whose the track is: a tap on the name opens the songs. Yandex Music names each artist of the
// track; at SoundCloud and YouTube it is the one whose page the track is on.
let whoOpen = null, whoSig = null, whoTracks = [];
function artistsOf(s, t) {
  if (t.source === 'yandex') return (s.artists || []).map(a => ({ src: 'ya', key: 'ya ' + a.id, name: a.name, ask: { kind: 'ymartist', id: a.id }, all: { do: 'ymopen', of: 'artist', id: a.id } }));
  if (t.source === 'youtube') {
    const video = videoOf(t);
    return video ? [{ src: 'yt', key: 'yt ' + t.artist, name: t.artist, ask: { kind: 'ytchannel', video } }] : [];
  }
  const page = /^https:\/\/soundcloud\.com\/[A-Za-z0-9_-]+(?=\/[^/?#])/.exec(t.url || '');
  return page ? [{ src: 'sc', key: 'sc ' + page[0], name: t.artist, ask: { kind: 'find', q: page[0] }, all: { do: 'search', q: page[0] } }] : [];
}
function renderArtist(s, t) {
  const el = $('artist'), whose = t ? artistsOf(s, t) : [];
  const sig = (t ? t.artist : '') + '|' + whose.map(a => a.key).join('|');
  if (sig === whoSig) return;
  whoSig = sig;
  el.classList.toggle('lnk', whose.length > 0);
  if (!whose.length) { el.textContent = t ? t.artist : 'Включи что-нибудь или скажи Алисе'; return; }
  // The names in the text as it is, each a button; the rest (commas, one without a page) stays.
  const text = x => { const e = document.createElement('span'); e.textContent = x; if (x === ', ') e.className = 'sep'; return e; };
  const parts = []; let rest = t.artist;
  for (const a of whose) {
    const at = rest.indexOf(a.name);
    if (at < 0) continue;
    const b = document.createElement('button'); b.type = 'button'; b.className = 'whob'; b.dataset.key = a.key;
    b.textContent = a.name; b.title = 'Песни: ' + a.name; b.onclick = () => openWho(a);
    if (at) parts.push(text(rest.slice(0, at)));
    parts.push(b); rest = rest.slice(at + a.name.length);
  }
  if (rest) parts.push(text(rest));
  el.replaceChildren(...parts);
  markWho();
}
function markWho() {
  $('artist').classList.toggle('open', !!whoOpen);
  $('artist').querySelectorAll('.whob').forEach(b => b.setAttribute('aria-expanded', String(!!whoOpen && whoOpen.key === b.dataset.key)));
}
// The arrow after the names belongs to the last of them.
$('artist').addEventListener('click', e => {
  const names = $('artist').querySelectorAll('.whob');
  if (e.target === $('artist') && names.length) names[names.length - 1].click();
});
async function openWho(a) {
  if (whoOpen && whoOpen.key === a.key) { below(''); return; }
  whoOpen = a; whoTracks = [];
  below('whopop');
  $('whoname').textContent = a.name; $('whocount').textContent = ''; $('whoall').hidden = true; $('wholist').replaceChildren();
  busy($('whomsg'), 'Открываю…');
  const r = await list(a.ask);
  if (whoOpen !== a) return;
  if (r.error || !r.length) { show($('whomsg'), r.error ? cap(r.error) : 'Песен не нашлось', true); return; }
  show($('whomsg'), '');
  whoTracks = r;
  $('whocount').textContent = ' · ' + r.length;
  $('wholist').replaceChildren(...r.map((t, i) => trackItem(t, mmss(t.duration), () => SEARCH[a.src].play(r, i, $('whomsg')))));
  $('whobody').scrollTop = 0;
  $('whoall').hidden = false;
  markPlaying();
}
$('whoall').addEventListener('click', () => {
  if (whoOpen.all) run($('whomsg'), 'Включаю…', whoOpen.all);
  else SEARCH[whoOpen.src].play(whoTracks, 0, $('whomsg'));
});

// ---- the speaker's numbers: tiles on the home page ----
let station = null;
function tile(id, number, unit, caption, level) {
  const el = $(id);
  const n = el.querySelector('.n');
  n.textContent = number;
  if (unit) { const u = document.createElement('small'); u.textContent = unit; n.append(u); }
  el.querySelector('.c').textContent = caption || '';
  el.classList.toggle('warn', level === 'warn');
  el.classList.toggle('bad', level === 'bad');
}
function wifiWord(dbm) {
  if (dbm >= -55) return 'Сигнал отличный';
  if (dbm >= -67) return 'Сигнал хороший';
  if (dbm >= -75) return 'Сигнал слабый';
  return 'Сигнал очень слабый';
}
function uptimeText(sec) {
  const d = Math.floor(sec / 86400), h = Math.floor(sec % 86400 / 3600), m = Math.floor(sec % 3600 / 60);
  return d ? d + ' д ' + h + ' ч' : h ? h + ' ч ' + m + ' мин' : m + ' мин';
}
const has = v => typeof v === 'number';
// A tile's small graph: the last points of one number, scaled to themselves, with `room` around
// them at least (a steady number stays a calm line).
function spark(id, values, room) {
  const svg = $(id).querySelector('.spark');
  if (!svg) return;
  const pts = values.map((v, i) => [i, v]).filter(([, v]) => has(v));
  if (pts.length < 2) { svg.style.visibility = 'hidden'; return; }
  svg.style.visibility = '';
  const all = pts.map(p => p[1]), min = Math.min(...all), max = Math.max(...all), pad = Math.max(room, (max - min) * .3);
  const lo = min - pad, hi = max + pad;
  const n = values.length - 1 || 1;
  const xy = pts.map(([i, v]) => (i / n * 200).toFixed(1) + ',' + (34 - (v - lo) / (hi - lo) * 28).toFixed(1)).join(' ');
  svg.querySelector('polyline').setAttribute('points', xy);
  svg.querySelector('polygon').setAttribute('points', pts[0][0] / n * 200 + ',34 ' + xy + ' ' + (pts[pts.length - 1][0] / n * 200) + ',34');
}
function renderStation(s) {
  station = s;
  const hist = Array.isArray(s.hist) ? s.hist : [];
  const col = k => hist.map(p => p[k]);
  // The temperature when the speaker has a sensor; free space on /data in its place otherwise.
  $('t-temp').hidden = !has(s.temp);
  $('t-data').hidden = has(s.temp);
  if (has(s.temp)) {
    tile('t-temp', String(Math.round(s.temp)), '°C', s.temp > 80 ? 'Высокая' : 'В норме', s.temp > 80 ? 'warn' : '');
    spark('t-temp', col('temp'), 1);
  }
  spark('t-mem', col('mem'), 1);
  spark('t-cpu', col('cpu'), 3);
  spark('t-wifi', col('wifi'), 3);
  if (has(s.mem_used) && has(s.mem_total)) {
    const full = s.mem_used / s.mem_total > .9;
    tile('t-mem', String(s.mem_used), 'МБ', 'Из ' + s.mem_total + ' МБ' + (full ? ', почти вся' : ''), full ? 'warn' : '');
  } else tile('t-mem', '–', '', 'Нет данных');
  if (has(s.cpu)) tile('t-cpu', String(s.cpu), '%', has(s.own) ? 'Бот и soundiya: ' + s.own + ' %' : 'Вся колонка', s.cpu > 90 ? 'warn' : '');
  else tile('t-cpu', '–', '', 'Считаю…');
  if (has(s.wifi)) tile('t-wifi', minus(s.wifi), 'дБм', wifiWord(s.wifi), s.wifi < -75 ? 'warn' : '');
  else tile('t-wifi', '–', '', 'Нет данных');
  if (has(s.data_free) && has(s.data_total)) {
    const low = s.data_free < 5;
    tile('t-data', String(s.data_free), 'МБ', low ? 'Мало места для обновлений' : 'Из ' + s.data_total + ' МБ', low ? 'bad' : '');
  } else tile('t-data', '–', '', 'Нет данных');
  $('ver').textContent = s.bot ? 'v' + s.bot : '';
  setState($('c-bot'), 'Работает', true);
  facts($('device'), [
    ['Модель', 'Станция Мини'],
    ['Бот', bare(s.bot) || '–'],
    ['soundiya', bare(s.soundiya) || '–'],
    ['Без перезапуска', has(s.uptime) ? uptimeText(s.uptime) : '–'],
  ]);
  renderParts();
  renderStatus();
  renderHomeState();
}
// A version without its "v".
function bare(v) { return String(v || '').replace(/^v(?=\d)/, ''); }
// Rows of a name and a value (`bad` when it needs a look), drawn again only when they change.
function facts(el, rows) {
  const sig = JSON.stringify(rows);
  if (el.dataset.sig === sig) return;
  el.dataset.sig = sig;
  el.replaceChildren(...rows.flatMap(([name, value, bad]) => {
    const dt = document.createElement('dt'); dt.textContent = name;
    const dd = document.createElement('dd'); dd.textContent = value; if (bad) dd.className = 'bad';
    return [dt, dd];
  }));
}
// «Состояние» on the home page: soundiya, «узнай», the conversation, the keys, the space. On a
// computer it is a row of pills in the heading (soundiya itself is in the line under it).
function pills(rows) {
  const el = $('hpills'), sig = JSON.stringify(rows);
  if (el.dataset.sig === sig) return;
  el.dataset.sig = sig;
  el.replaceChildren(...rows.map(([name, value, level]) => {
    const li = document.createElement('li'); li.className = level;
    const dot = document.createElement('i'); dot.setAttribute('aria-hidden', 'true');
    li.append(dot, name);
    if (value) { const em = document.createElement('em'); em.textContent = value; li.append(em); }
    return li;
  }));
}
function renderHomeState() {
  const s = station || {}, g = gemini;
  const rows = [['soundiya', reachable ? 'На связи' : 'Нет связи', !reachable]], top = [];
  if (g) {
    const k = g.keys, ok = k.count - k.paused;
    top.push(['«Алиса, узнай»', g.ask.on ? '' : 'выключено', g.ask.on ? 'ok' : '']);
    top.push(['Разговор с ' + g.talk.with, g.talk.on ? '' : 'выключен', g.talk.on ? 'ok' : '']);
    top.push(['Ключи Gemini', k.count ? ok + ' из ' + k.count : 'нет', ok > 0 ? 'ok' : 'bad']);
    rows.push(['«Алиса, узнай»', g.ask.on ? 'Включено' : 'Выключено']);
    rows.push(['Разговор с ' + g.talk.with, g.talk.on ? 'Включён' : 'Выключен']);
    rows.push(['Ключи Gemini', k.count ? ok + ' из ' + k.count : 'Нет', !ok]);
  }
  if (has(s.data_free) && has(s.data_total)) {
    rows.push(['Свободно на диске', s.data_free + ' из ' + s.data_total + ' МБ', s.data_free < 5]);
    top.push(['Диск', s.data_free + ' МБ', s.data_free < 5 ? 'bad' : 'ok']);
  }
  facts($('hstate'), rows);
  pills(top);
}
// ---- time zone ----
function renderZone(z) {
  $('tzsel').replaceChildren(...z.zones.map(o => option(o.id, o.name + ' · ' + o.utc, o.id === z.zone)),
    option('', 'Как на часах колонки · ' + z.station, !z.zone));
  // "среда, 23 декабря 2026, 09:51" → "23 декабря, 09:51"
  $('tznow').textContent = 'Сейчас ' + z.now.replace(/^[^,]+, /, '').replace(/ \d{4},/, ',');
}
async function loadZone() {
  const z = await api('/api/zone');
  if (!z.error) renderZone(z);
}
$('tzsel').addEventListener('change', async () => {
  busy($('tzmsg'), 'Сохраняю…');
  const z = await api('/api/zone', { zone: $('tzsel').value || null });
  if (z.error) { show($('tzmsg'), z.error, true); loadZone(); return; }
  renderZone(z); show($('tzmsg'), 'Сохранено');
});

async function refreshStation() {
  const s = await api('/api/station');
  if (!s.error) renderStation(s);
}

// ---- lists and cards ----
function artBox(url, cls) {
  if (okArt(url)) {
    const img = document.createElement('img');
    img.className = cls; img.alt = ''; img.loading = 'lazy'; img.decoding = 'async';
    img.referrerPolicy = 'no-referrer';
    img.src = url;
    img.onerror = () => { const g = glyphBox(cls); img.replaceWith(g); };
    return img;
  }
  return glyphBox(cls);
}
function glyphBox(cls) { const d = document.createElement('div'); d.className = cls + ' none'; d.innerHTML = GLYPH_NOTE; return d; }

function trackItem(t, right, onclick, cls) {
  const li = document.createElement('li');
  li.className = 'tr' + (cls ? ' ' + cls : '');
  const tx = document.createElement('div'); tx.className = 't'; tx.textContent = t.title;
  const sm = document.createElement('small'); sm.textContent = t.artist; tx.append(sm);
  const d = document.createElement('div'); d.className = 'd'; d.textContent = right || '';
  li.append(artBox(t.art, 'art'), tx, d);
  li.dataset.id = t.id;
  li.onclick = onclick;
  return li;
}

// A low button of «Для вас»: a glyph, a title, a line under it.
function quick(glyph, title, sub, onclick) {
  const b = document.createElement('button'); b.className = 'qb'; b.type = 'button'; b.onclick = onclick; b.title = title;
  const g = document.createElement('span'); g.className = 'qg'; g.innerHTML = glyph;
  const t = document.createElement('span'); t.className = 'qt';
  const tb = document.createElement('b'); tb.textContent = title;
  const sm = document.createElement('small'); sm.textContent = sub || '';
  t.append(tb, sm); b.append(g, t);
  return b;
}

function card(art, title, sub, onclick, glyph) {
  const b = document.createElement('button'); b.className = 'item'; b.type = 'button'; b.onclick = onclick; b.title = title;
  const c = document.createElement('div'); c.className = 'cv';
  if (okArt(art)) {
    const img = document.createElement('img'); img.alt = ''; img.loading = 'lazy'; img.referrerPolicy = 'no-referrer';
    img.src = artSize(art, 't300x300');
    img.onerror = () => { c.innerHTML = glyph || GLYPH_NOTE; };
    c.append(img);
  } else c.innerHTML = glyph || GLYPH_NOTE;
  const tb = document.createElement('b'); tb.textContent = title;
  const sm = document.createElement('small'); sm.textContent = sub || '';
  b.append(c, tb, sm);
  return b;
}

// ‹ › and «Все» next to a shelf's title.
function shelfNav(box) {
  const row = box.querySelector('.shelf'), head = box.querySelector('.card-h');
  const by = d => () => row.scrollBy({ left: d * row.clientWidth * .85, behavior: 'smooth' });
  const btn = (text, label, fn, cls) => {
    const b = document.createElement('button'); b.type = 'button'; b.className = cls; b.textContent = text;
    b.setAttribute('aria-label', label); b.onclick = fn; return b;
  };
  const all = btn('Все', 'Показать все', () => {
    box.classList.toggle('all'); all.textContent = box.classList.contains('all') ? 'Свернуть' : 'Все';
  }, 'btn sm');
  const nav = document.createElement('div'); nav.className = 'shelfnav';
  nav.append(btn('‹', 'Назад', by(-1), 'icon sm'), btn('›', 'Дальше', by(1), 'icon sm'), all);
  head.append(nav);
}
['playlistbox', 'ytplbox', 'yaplbox'].forEach(id => shelfNav($(id)));

// Plays a listing from track `i` on: that track and the ones after it — SoundCloud tracks by
// id, YouTube videos and Yandex Music's tracks by the id in their link.
function playFrom(tracks, i, el) {
  const ids = tracks.slice(i, i + QUEUE).map(t => t.id);
  return run(el, 'Включаю…', { do: 'play', ids });
}
function videoOf(t) { const m = /^https:\/\/www\.youtube\.com\/watch\?v=([A-Za-z0-9_-]{11})$/.exec(t.url || ''); return m ? m[1] : null; }
function playVideos(tracks, i, el) {
  const videos = tracks.slice(i, i + QUEUE).map(videoOf).filter(Boolean);
  return run(el, 'Включаю…', { do: 'ytplay', videos });
}

function yandexOf(t) { const m = /^https:\/\/music\.yandex\.ru\/(?:album\/[A-Za-z0-9-]+\/)?track\/([A-Za-z0-9-]{1,64})$/.exec(t.url || ''); return m ? m[1] : null; }
function playYandex(tracks, i, el) {
  const ids = tracks.slice(i, i + QUEUE).map(yandexOf).filter(Boolean);
  return run(el, 'Включаю…', { do: 'ymplay', tracks: ids });
}

// A list in a card: the first rows, «Показать все», «Включить все», a count. `playAll` when all
// of it is not simply the list from its first row on (null: no such button).
function fillList(box, tracks, play, empty, playAll) {
  const ul = box.querySelector('.list'), none = box.querySelector('.empty'), more = box.querySelector('.more');
  const msg = box.querySelector('.msg'), all = box.querySelector('.playall'), count = box.querySelector('.cnt');
  box.tracks = tracks;
  none.hidden = tracks.length > 0; none.textContent = empty;
  if (count) count.textContent = tracks.length ? String(tracks.length) : '';
  if (all) { all.hidden = !tracks.length || playAll === null; all.onclick = () => (playAll || play)(tracks, 0, msg); }
  const draw = () => {
    const open = box.classList.contains('open');
    const shown = open ? tracks : tracks.slice(0, SHOWN);
    ul.replaceChildren(...shown.map((t, i) => trackItem(t, has(t.duration) ? mmss(t.duration) : '', () => play(tracks, i, msg))));
    more.hidden = tracks.length <= SHOWN;
    more.textContent = open ? 'Свернуть' : 'Показать все ' + tracks.length;
    markPlaying();
  };
  more.onclick = () => { box.classList.toggle('open'); draw(); };
  draw();
}
function listFailed(box, error, who) {
  box.querySelector('.list').replaceChildren();
  box.querySelector('.more').hidden = true;
  const none = box.querySelector('.empty');
  none.hidden = false; none.textContent = (who || 'YouTube') + ' это не отдал: ' + error;
  const all = box.querySelector('.playall'); if (all) all.hidden = true;
}
function listLoading(box) {
  const none = box.querySelector('.empty');
  none.hidden = false; none.textContent = 'Загружаю…';
}

// ---- the source: SoundCloud, YouTube or Yandex Music ----
// Each: the search's placeholder, the name over what it found, its listing, how that is played.
const SEARCH = {
  sc: { hint: 'Поиск или ссылка', name: 'SoundCloud', kind: 'find', play: playFrom },
  yt: { hint: 'Поиск на YouTube', name: 'YouTube', kind: 'ytfind', play: playVideos },
  ya: { hint: 'Поиск музыки', name: 'Яндекс Музыка', kind: 'ymfind', play: playYandex },
};
function setSource(src) {
  source = SEARCH[src] ? src : 'sc';
  store('source', source);
  choose($('srcswitch'), b => b.dataset.src === source);
  $('src-sc').hidden = source !== 'sc';
  $('src-yt').hidden = source !== 'yt';
  $('src-ya').hidden = source !== 'ya';
  $('query').placeholder = SEARCH[source].hint;
  $('resultsbox').hidden = true;
  renderRecent();
  if (source === 'yt') loadYouTubeLists(false);
  if (source === 'ya') { choose($('yakinds'), b => b.dataset.kind === yaKind); loadYandex(); }
}
$('srcswitch').addEventListener('click', e => { const b = e.target.closest('button'); if (b) setSource(b.dataset.src); });

// ---- search, in the source shown ----
function renderRecent() {
  const key = 'recent-' + source;
  const queries = stored(key, []);
  const chips = queries.map(q => {
    const b = document.createElement('button'); b.type = 'button'; b.textContent = q;
    b.onclick = () => { $('query').value = q; syncClear(); search(); };
    return b;
  });
  if (queries.length) {
    const clear = document.createElement('button'); clear.type = 'button'; clear.className = 'clr';
    clear.title = 'Стереть историю поиска';
    clear.innerHTML = '<svg class="ic"><use href="#i-x"/></svg>Очистить';
    clear.onclick = () => { store(key, []); renderRecent(); };
    chips.push(clear);
  }
  $('recent').replaceChildren(...chips);
}
// ✕ in the field: shown while there is text; it takes the text and the results away.
function syncClear() { $('qclear').hidden = !$('query').value; }
$('query').addEventListener('input', syncClear);
$('qclear').addEventListener('click', () => {
  $('query').value = ''; syncClear();
  $('resultsbox').hidden = true;
  $('query').focus();
});
function remember(q) {
  if (q.startsWith('https://')) return;
  const key = 'recent-' + source;
  store(key, [q, ...stored(key, []).filter(x => x !== q)].slice(0, RECENT));
  renderRecent();
}
async function search() {
  const q = $('query').value.trim();
  if (!q) return;
  const from = SEARCH[source];
  resultSource = source;
  $('resultsbox').hidden = false;
  $('results').replaceChildren();
  $('resultsall').hidden = true;
  $('resultstitle').textContent = from.name + ': ' + q;
  busy($('searchmsg'), q.startsWith('https://') ? 'Открываю ссылку…' : 'Ищу…');
  remember(q);
  const r = await list({ kind: from.kind, q });
  if (resultSource !== source) return;
  if (r.error) { show($('searchmsg'), r.error, true); return; }
  if (!r.length) { show($('searchmsg'), 'Ничего не нашлось', true); return; }
  show($('searchmsg'), '');
  resultTracks = r;
  const play = from.play;
  $('results').replaceChildren(...r.map((t, i) => trackItem(t, mmss(t.duration), () => play(r, i, $('searchmsg')))));
  $('resultsall').hidden = false;
  markPlaying();
}
$('searchform').addEventListener('submit', e => { e.preventDefault(); search(); });
$('resultsall').addEventListener('click', () => SEARCH[resultSource].play(resultTracks, 0, $('searchmsg')));
$('resultsclose').addEventListener('click', () => { $('resultsbox').hidden = true; });

// ---- SoundCloud ----
function renderForYou() {
  const el = $('homemsg');
  const buttons = [
    quick(GLYPH_WAVE, 'Волна', signedIn ? 'По твоим лайкам' : 'По треку', () => run(el, 'Подбираю волну…', { do: 'wave' })),
  ];
  if (signedIn) buttons.push(quick(GLYPH_LIKES, 'Мои лайки', 'Включить все', () => run(el, 'Включаю лайки…', { do: 'likes' })));
  buttons.push(quick(GLYPH_SIMILAR, 'Похожее', 'На то, что играет', () => run(el, 'Подбираю похожие…', { do: 'similar' })));
  $('foryou').replaceChildren(...buttons);
}
function renderGenres() {
  const box = $('genres');
  if (!box.children.length) box.append(...GENRES.map(([label, word]) => {
    const b = document.createElement('button'); b.type = 'button'; b.textContent = label; b.dataset.word = word;
    b.onclick = () => { genre = word; renderGenres(); loadChart(); };
    return b;
  }));
  choose(box, b => b.dataset.word === genre);
}
async function loadChart() {
  const box = $('chartbox');
  listLoading(box);
  $('chart').replaceChildren();
  box.querySelector('.more').hidden = true;
  const want = genre;
  const r = await list({ kind: 'chart', trending: true, genre: want || null });
  if (want !== genre) return;
  if (r.error) { const none = $('chartempty'); none.hidden = false; none.textContent = r.error; return; }
  chartTracks = r;
  fillList(box, r, playFrom, 'Пусто');
}

async function loadMine() {
  $('mineout').hidden = signedIn !== false;
  $('minein').hidden = !signedIn;
  $('likesbox').hidden = !signedIn;
  if (!signedIn) return;
  $('playlistsempty').hidden = false; $('playlistsempty').textContent = 'Загружаю…';
  listLoading($('likesbox'));
  const [pl, likes] = await Promise.all([list({ kind: 'playlists' }), list({ kind: 'likes' })]);
  if (pl.error) $('playlistsempty').textContent = pl.error;
  else {
    $('playlistsempty').hidden = pl.length > 0; $('playlistsempty').textContent = 'Плейлистов нет';
    $('playlists').replaceChildren(...pl.map(p => card(p.art, p.title || 'Без названия', plural(p.count, 'трек', 'трека', 'треков') + (p.user ? ' · ' + p.user : ''),
      () => run($('minemsg'), 'Включаю «' + (p.title || 'плейлист') + '»…', { do: 'playlist', id: p.id }))));
  }
  if (likes.error) { const none = $('likesempty'); none.hidden = false; none.textContent = likes.error; }
  else { likeTracks = likes; fillList($('likesbox'), likes, playFrom, 'Лайков пока нет'); }
}

// ---- YouTube ----
let yt = null;              // the last /api/youtube
let ytLoaded = 0, ytLikes = [], ytLoginTimer = null;
function renderYtForYou() {
  const el = $('ytmsg');
  const t = current();
  const video = t && t.source === 'youtube' ? videoOf(t) : null;
  const signed = !!(yt && yt.signed_in);
  const sig = (video || '') + '|' + signed;
  if ($('ytforyou').dataset.sig === sig) return;
  $('ytforyou').dataset.sig = sig;
  const buttons = [
    quick(GLYPH_MIX, 'Микс по треку', video ? 'По этому видео' : 'По видео с YouTube', async () => {
      const v = current() && current().source === 'youtube' ? videoOf(current()) : null;
      if (!v) { show(el, 'Сначала включи видео с YouTube, микс подберётся к нему', true); return; }
      busy(el, 'Подбираю микс…');
      const r = await list({ kind: 'ytmix', video: v });
      if (r.error || !r.length) { show(el, r.error || 'YouTube не дал микс', true); return; }
      playVideos(r, 0, el);
    }),
    quick(GLYPH_LIKES, 'Мои лайки', signed ? 'Включить все' : 'После входа', async () => {
      if (!signed) { show(el, 'Нужен вход в YouTube: «Колонка» → YouTube → «Войти»', true); return; }
      const r = ytLikes.length ? ytLikes : await list({ kind: 'ytliked' });
      if (r.error || !r.length) { show(el, r.error || 'Лайков пока нет', true); return; }
      playVideos(r, 0, el);
    }),
    quick(GLYPH_STAR, 'Рекомендации', signed ? 'Что советует YouTube' : 'После входа', async () => {
      if (!signed) { show(el, 'Нужен вход в YouTube: «Колонка» → YouTube → «Войти»', true); return; }
      busy(el, 'Беру рекомендации…');
      const r = await list({ kind: 'ytrecs' });
      if (r.error || !r.length) { show(el, r.error ? 'YouTube это не отдал: ' + r.error : 'Рекомендаций нет', true); return; }
      playVideos(r, 0, el);
    }),
  ];
  $('ytforyou').replaceChildren(...buttons);
}
// The account's lists, loaded when YouTube is first shown and again after five minutes.
async function loadYouTubeLists(force) {
  if (!force && Date.now() - ytLoaded < 5 * 60 * 1000) return;
  ytLoaded = Date.now();
  const status = await api('/api/youtube');
  if (!status.error) yt = status;
  renderYtForYou();
  const signed = !!(yt && yt.signed_in);
  $('ytout').hidden = signed; $('ytin').hidden = !signed;
  if (!signed) return;
  const boxes = { ytsubsbox: 'ytsubs', ytlikesbox: 'ytliked', ythistbox: 'ythistory' };
  Object.keys(boxes).forEach(id => listLoading($(id)));
  $('ytplempty').hidden = false; $('ytplempty').textContent = 'Загружаю…'; $('ytplaylists').replaceChildren();
  const empty = { ytsubsbox: 'Новых видео в подписках нет', ytlikesbox: 'Лайков пока нет', ythistbox: 'История пуста' };
  histEmpty = false; renderHistory();
  await Promise.all([
    ...Object.entries(boxes).map(async ([id, kind]) => {
      const r = await list({ kind });
      if (r.error) listFailed($(id), r.error);
      else { if (kind === 'ytliked') ytLikes = r; fillList($(id), r, playVideos, empty[id]); }
      if (kind === 'ythistory') { histEmpty = !r.error && !r.length; renderHistory(); }
    }),
    (async () => {
      const r = await list({ kind: 'ytplaylists' });
      if (r.error) { $('ytplempty').textContent = 'YouTube это не отдал: ' + r.error; return; }
      $('ytplempty').hidden = r.length > 0; $('ytplempty').textContent = 'Плейлистов нет';
      $('ytplaylists').replaceChildren(...r.map(p => card(p.art, p.title, p.count,
        () => run($('ytmsg'), 'Включаю «' + p.title + '»…', { do: 'ytopenpl', id: p.id }))));
    })(),
  ]);
}

// ---- a status line with a dot: ok (green), a problem (amber) or nothing yet ----
function setState(el, text, ok) {
  el.textContent = text;
  el.className = 'state' + (ok === true ? ' ok' : ok === false ? ' bad' : '');
}

// ---- what plays goes to the YouTube account's watch history: the switch with the sign-in, and
// a button in «Недавно» while the history is empty. An older soundiya does not know of it. ----
let histEmpty = false;
function renderHistory() {
  const on = yt && yt.signed_in && typeof yt.history === 'boolean' ? yt.history : null;
  $('ythist').hidden = $('ythistnote').hidden = on === null;
  $('ythiston').setAttribute('aria-checked', String(!!on));
  $('ythistgo').hidden = !(histEmpty && on === false);
  if (histEmpty && on !== null) $('ythistbox').querySelector('.empty').textContent = on
    ? 'Пока пусто. Видео появится здесь, когда поиграет полминуты.' : 'История пуста: колонка не говорит YouTube, что играло.';
}
async function setHistory(on, msg) {
  const was = yt;
  yt = Object.assign({}, yt, { history: on }); renderHistory(); show(msg, '');
  const r = await api('/api/youtube', { do: 'history', on });
  if (r.error) { yt = was; renderHistory(); show(msg, cap(r.error), true); } else renderYouTube(r);
}
$('ythiston').addEventListener('click', () => setHistory($('ythiston').getAttribute('aria-checked') !== 'true', $('ytloginmsg')));
$('ythistgo').addEventListener('click', () => setHistory(true, $('ythistbox').querySelector('.msg')));

// ---- the YouTube sign-in on the speaker's page ----
async function refreshYouTube() {
  renderYouTube(await api('/api/youtube'));
}
function renderYouTube(r) {
  if (r.error) {
    setState($('c-yt'), cap(r.error), false); $('ytlogin').hidden = true; $('ytcode').hidden = true;
    renderParts();
    return;
  }
  const was = yt && yt.signed_in;
  yt = r;
  if (was !== undefined && was !== r.signed_in) { ytLoaded = 0; ytLikes = []; if (source === 'yt') loadYouTubeLists(true); }
  renderYtForYou(); renderHistory();
  const who = r.name ? ' · ' + r.name : '';
  setState($('c-yt'), r.signed_in ? 'Вход выполнен' + who : r.code ? 'Жду код…' : 'Без входа', r.signed_in ? true : null);
  renderParts();
  $('ytlogin').hidden = false;
  $('ytlogin').textContent = r.signed_in ? 'Выйти' : r.code ? 'Новый код' : 'Войти';
  const waiting = !r.signed_in && !!r.code;
  $('ytcode').hidden = !waiting;
  if (waiting) {
    $('ytcodetext').textContent = r.code;
    const url = /^https:\/\/(www\.)?google\.com\/[A-Za-z0-9/_-]*$/.test(r.url || '') ? r.url : 'https://www.google.com/device';
    $('ytcodeurl').href = url; $('ytcodeurl').textContent = url.replace(/^https:\/\/(www\.)?/, '');
    $('ytcodeleft').textContent = r.expires_in ? 'Код действует ещё ' + Math.max(1, Math.round(r.expires_in / 60)) + ' мин' : '';
  }
  if (r.problem && !r.signed_in && !waiting) show($('ytloginmsg'), 'Вход не удался: ' + r.problem, true);
  clearTimeout(ytLoginTimer);
  if (waiting) ytLoginTimer = setTimeout(refreshYouTube, 4000);
}
$('ytlogin').addEventListener('click', async () => {
  const out = yt && yt.signed_in;
  busy($('ytloginmsg'), out ? 'Выхожу…' : 'Прошу код у Google…');
  const r = await api('/api/youtube', { do: out ? 'logout' : 'login' });
  show($('ytloginmsg'), r.error || '', !!r.error);
  if (!r.error) renderYouTube(r);
});

// ---- Yandex Music ----
let ya = null;              // the last /api/yandex
let yaLoaded = 0, yaKind = 'ymliked', yaLoginTimer = null, yaCodeEnds = 0;
let yaLists = {};           // «Мне нравится» by what is shown: tracks, albums, artists

// «Моя волна»: music without an end, and what kind of it. The settings go to the speaker once
// the choosing stops; while the wave plays, the next tracks follow them.
const WAVE = {
  diversity: ['Характер', { default: 'Любой', favorite: 'Любимое', discover: 'Незнакомое', popular: 'Популярное' }],
  mood: ['Настроение', { all: 'Любое', active: 'Бодрое', fun: 'Весёлое', calm: 'Спокойное', sad: 'Грустное' }],
  language: ['Язык', { any: 'Любой', russian: 'Русский', 'not-russian': 'Иностранный' }],
};
let waveSet = null, waveTimer = null;
for (const [name, [title, words]] of Object.entries(WAVE)) {
  const part = document.createElement('div'), head = document.createElement('b'), row = document.createElement('div');
  head.textContent = title; row.className = 'opts'; row.setAttribute('role', 'group'); row.setAttribute('aria-label', title);
  row.append(...Object.entries(words).map(([word, text]) => {
    const b = document.createElement('button'); b.type = 'button'; b.className = 'chip'; b.textContent = text;
    b.dataset.name = name; b.dataset.word = word;
    b.onclick = () => tuneWave(name, word);
    return b;
  }));
  part.append(head, row); $('yaset').append(part);
}
function renderWave() {
  const on = !!(player && player.wave), playing = on && player.state === 'playing', b = $('yawaveplay');
  setIcon(b, playing ? 'pause' : 'play');
  b.setAttribute('aria-label', playing ? 'Пауза' : on ? 'Продолжить' : 'Включить «Мою волну»');
  b.title = b.getAttribute('aria-label');
  if (!waveSet) return;
  $('yaset').querySelectorAll('button').forEach(c => {
    const chosen = waveSet[c.dataset.name] === c.dataset.word;
    c.classList.toggle('on', chosen); c.setAttribute('aria-pressed', String(chosen));
  });
  const chosen = Object.entries(WAVE).filter(([name, [, words]]) => waveSet[name] !== Object.keys(words)[0])
    .map(([name, [, words]]) => (words[waveSet[name]] || '').toLowerCase()).filter(Boolean);
  $('yawavesum').textContent = cap(chosen.join(' · ')) || 'Любая музыка';
}
function tuneWave(name, word) {
  if (!waveSet || waveSet[name] === word) return;
  waveSet = { ...waveSet, [name]: word };
  renderWave();
  clearTimeout(waveTimer);
  waveTimer = setTimeout(async () => {
    waveTimer = null;
    const r = await api('/api/yandex', { do: 'tune', ...waveSet });
    if (waveTimer) return; // chosen again meanwhile
    if (r.error) { if (ya && ya.wave) waveSet = ya.wave; show($('yawavemsg'), cap(r.error), true); }
    else { ya = { ...ya, wave: r.wave }; waveSet = r.wave; show($('yawavemsg'), player && player.wave ? 'Дальше — по новым настройкам' : ''); }
    renderWave();
  }, 700);
}
$('yatune').addEventListener('click', () => {
  const open = $('yaset').hidden;
  $('yaset').hidden = !open;
  $('yatune').setAttribute('aria-expanded', String(open));
  $('yatune').querySelector('.ic').style.display = open ? 'none' : '';
  $('yatune').querySelector('span').textContent = open ? 'Готово' : 'Настроить';
});
$('yawaveplay').addEventListener('click', async () => {
  const b = $('yawaveplay');
  if (b.disabled) return;
  b.disabled = true;
  if (player && player.wave) await run($('yawavemsg'), '', { do: 'toggle' });
  else await run($('yawavemsg'), 'Включаю «Мою волну»…', { do: 'ymwave' });
  b.disabled = false;
});
async function loadYandexPlaylists() {
  const box = $('yaplbox'), row = box.querySelector('.shelf'), none = box.querySelector('.empty');
  if (!row.children.length) { none.hidden = false; none.textContent = 'Загружаю…'; }
  const r = await list({ kind: 'ymplaylists' });
  none.hidden = !r.error && r.length > 0;
  none.textContent = !r.error ? 'Плейлистов пока нет' : r.error.startsWith('эта версия') ? cap(r.error) : 'Яндекс это не отдал: ' + r.error;
  row.replaceChildren(...(r.error ? [] : r).map(p => card(p.art, p.title, p.count ? plural(p.count, 'трек', 'трека', 'треков') : '',
    () => run(box.querySelector('.msg'), 'Включаю «' + p.title + '»…', { do: 'ymopen', of: 'playlist', id: p.id }))));
}
const YA_EMPTY = { ymliked: 'Лайков пока нет', ymalbums: 'Альбомов пока нет', ymartists: 'Артистов пока нет' };
function openShelf(of) {
  return (items, i, el) => run(el, 'Включаю «' + items[i].title + '»…', { do: 'ymopen', of, id: items[i].ref });
}
function renderYandexLikes(r) {
  const box = $('yalikesbox');
  if (yaKind === 'ymliked') { fillList(box, r, playYandex, YA_EMPTY.ymliked, (_, i, el) => run(el, 'Включаю «Мне нравится»…', { do: 'ymlikes' })); return; }
  const of = yaKind === 'ymalbums' ? 'album' : 'artist';
  // An album's number may be some track's number too: the rows get names of their own.
  const rows = r.map(s => ({ id: of + '-' + s.id, ref: s.id, title: s.title, art: s.art,
    artist: [s.artist, s.count ? plural(s.count, 'трек', 'трека', 'треков') : ''].filter(Boolean).join(' · ') }));
  fillList(box, rows, openShelf(of), YA_EMPTY[yaKind], null);
}
// The likes shown, read when the tab is first opened, after five minutes and after a like.
async function loadYandex() {
  const fresh = Date.now() - yaLoaded < 5 * 60 * 1000;
  if (!fresh) {
    yaLoaded = Date.now(); yaLists = {};
    const status = await api('/api/yandex');
    if (status.error) { yaLoaded = 0; ya = null; } else ya = status;
    const [why, enter] = $('yaout').children;
    why.textContent = status.error ? cap(status.error) : 'Волна, «Мне нравится» и плейлисты появятся после входа в Яндекс. Нужна подписка Плюс.';
    enter.hidden = !!status.error;
    $('yaout').hidden = !!(ya && ya.signed_in);
    $('yalikesbox').hidden = $('yaplbox').hidden = !(ya && ya.signed_in);
    // A soundiya without the wave: no card; the playlists say what to do.
    $('yawave').hidden = !(ya && ya.signed_in && ya.wave);
    if (ya && ya.wave && !waveTimer) { waveSet = ya.wave; renderWave(); }
    if (ya && ya.signed_in) loadYandexPlaylists();
    choose($('yakinds'), b => b.dataset.kind === yaKind);
  }
  if (!ya || !ya.signed_in) return;
  const box = $('yalikesbox'), kind = yaKind;
  if (yaLists[kind]) { renderYandexLikes(yaLists[kind]); return; }
  if (box.dataset.kind !== kind) { box.querySelector('.list').replaceChildren(); box.querySelector('.more').hidden = true; box.classList.remove('open'); box.querySelector('.cnt').textContent = ''; }
  box.dataset.kind = kind;
  listLoading(box);
  const r = await list({ kind });
  if (r.error) yaLoaded = 0; else yaLists[kind] = r;
  if (kind !== yaKind) return;
  if (r.error) listFailed(box, r.error, 'Яндекс'); else renderYandexLikes(r);
}
$('yakinds').addEventListener('click', e => {
  const b = e.target.closest('button');
  if (!b || b.dataset.kind === yaKind) return;
  yaKind = b.dataset.kind;
  $('yalikesbox').classList.remove('open');
  show($('yalikesbox').querySelector('.msg'), '');
  choose($('yakinds'), x => x.dataset.kind === yaKind);
  loadYandex();
});

// The sign-in: a code to enter at ya.ru/device; it holds for minutes, so the seconds are shown.
async function refreshYandex() {
  renderYandex(await api('/api/yandex'));
}
function renderYandex(r) {
  clearTimeout(yaLoginTimer);
  if (r.error) {
    setState($('c-ya'), cap(r.error), false); $('yalogin').hidden = true; $('yacode').hidden = true;
    renderParts();
    return;
  }
  const was = ya && ya.signed_in;
  ya = r;
  if (was !== null && was !== r.signed_in) { yaLoaded = 0; if (source === 'ya') loadYandex(); }
  const waiting = !r.signed_in && !!r.code;
  setState($('c-ya'), r.signed_in ? 'Вход выполнен' + (r.plus === true ? ' · Плюс' : r.plus === false ? ' · нет Плюса' : '') : waiting ? 'Жду вход' : 'Без входа',
    r.signed_in ? r.plus !== false : null);
  renderParts();
  $('yalogin').hidden = false;
  $('yalogin').textContent = r.signed_in ? 'Выйти' : waiting ? 'Отмена' : 'Войти';
  $('yacode').hidden = !waiting;
  if (waiting) {
    $('yacodetext').textContent = r.code;
    const url = /^https:\/\/(ya\.ru|([a-z]+\.)?yandex\.(ru|com))\/[A-Za-z0-9/_-]*$/.test(r.url || '') ? r.url : 'https://ya.ru/device';
    $('yacodeurl').href = url; $('yacodeurl').textContent = url.replace('https://', '');
    yaCodeEnds = Date.now() + (r.expires_in || 0) * 1000;
    tickYandexCode();
    yaLoginTimer = setTimeout(refreshYandex, 4000);
  }
  show($('yaloginmsg'), r.problem && !r.signed_in && !waiting ? 'Вход не удался: ' + r.problem : '', true);
}
function tickYandexCode() {
  const left = Math.max(0, Math.round((yaCodeEnds - Date.now()) / 1000));
  $('yacodeleft').textContent = left ? 'Код действует ' + mmss(left) : '';
}
setInterval(() => { if (!$('yacode').hidden) tickYandexCode(); }, 1000);
$('yalogin').addEventListener('click', async () => {
  const out = ya && (ya.signed_in || ya.code);
  busy($('yaloginmsg'), !out ? 'Прошу код у Яндекса…' : ya.signed_in ? 'Выхожу…' : 'Отменяю…');
  const r = await api('/api/yandex', { do: out ? 'logout' : 'login' });
  show($('yaloginmsg'), r.error || '', !!r.error);
  if (!r.error) renderYandex(r);
});

// ---- the speaker's state ----
function renderAbout(s) {
  const names = { playing: 'Играет', paused: 'Пауза', loading: 'Загружает трек', idle: 'Ничего не играет' };
  facts($('about'), [
    ['Плеер', names[s.state] || s.state],
    ['Громкость', has(s.volume) ? Math.round(s.volume / 10) + ' из 10' : '–'],
    ['Таймер сна', s.sleep ? 'Через ' + s.sleep + ' мин' : 'Выключен'],
    ['В очереди', s.queue.length ? plural(s.queue.length, 'трек', 'трека', 'треков') : 'Пусто'],
  ]);
}

// ---- Gemini: the conversation and «узнай» ----
let gemini = null;          // the last /api/settings
let form = null;            // what the form holds, not yet saved
let formDirty = false;
async function loadSettings() {
  if (formDirty && FORMS.includes(view)) return;
  const r = await api('/api/settings');
  if (r.error) { show($('gload'), r.error, true); return; }
  show($('gload'), '');
  applySettings(r);
}
function applySettings(r) {
  gemini = r;
  form = JSON.parse(JSON.stringify({ talk: r.talk, ask: r.ask }));
  formDirty = false;
  $('gform').hidden = false;
  renderSettings();
  const { count, paused } = r.keys, keys = plural(count, 'ключ', 'ключа', 'ключей');
  const rest = ', ' + (paused < count ? paused + ' ' : count > 1 ? 'все ' : '') + 'на паузе';
  setState($('c-keys'), !count ? 'Нет ключей' : paused ? keys + rest : keys, count > paused);
  $('gsub').textContent = !count ? 'Ключей пока нет' : keys + (paused ? rest : count > 1 ? ', все работают' : ', работает');
  $('chatsub').textContent = chatSub();
  renderHomeState();
  renderParts();
}
function option(value, label, selected) {
  const o = document.createElement('option'); o.value = value; o.textContent = label; o.selected = selected; return o;
}
// The same buttons stay (and keep the keyboard's focus); only the choice moves.
function segButtons(el, items, current, onpick) {
  const sig = JSON.stringify(items);
  if (el.dataset.sig !== sig) {
    el.dataset.sig = sig;
    el.querySelectorAll('button').forEach(b => b.remove());
    el.append(...items.map(([, label]) => { const b = document.createElement('button'); b.type = 'button'; b.textContent = label; return b; }));
  }
  const buttons = [...el.querySelectorAll('button')];
  buttons.forEach((b, i) => { b.onclick = () => { onpick(items[i][0]); dirty(); renderSettings(); }; });
  choose(el, b => items[buttons.indexOf(b)][0] === current);
}
function minutesLabel(m) { return m === 0 ? 'Без лимита' : m < 60 ? m + ' мин' : m / 60 + ' ч'; }
function renderSettings() {
  if (!gemini || !form) return;
  const c = gemini.choices, t = form.talk, a = form.ask;
  const name = t.name;
  $('talkon').setAttribute('aria-checked', String(!!t.on));
  $('askon').setAttribute('aria-checked', String(!!a.on));
  $('acopy').setAttribute('aria-checked', String(!!a.copy));
  if (document.activeElement !== $('tname')) $('tname').value = name;
  choose($('tshe'), b => (b.dataset.she === '1') === !!t.she);
  $('tvoice').replaceChildren(...c.voices.map(v => option(v.id, v.name + ' — ' + v.note, v.id === t.voice)));
  $('avoice').replaceChildren(option(c.alice, 'Алиса — её обычный голос', a.voice === c.alice),
    ...c.voices.map(v => option(v.id, v.name + ' — ' + v.note, v.id === a.voice)));
  $('tchar').replaceChildren(...c.characters.map(ch => {
    const b = document.createElement('button'); b.type = 'button'; b.className = 'rc'; b.setAttribute('role', 'radio');
    b.setAttribute('aria-checked', String(ch.id === t.character));
    const tb = document.createElement('b'); tb.textContent = t.she ? ch.she : ch.he;
    const sm = document.createElement('small'); sm.textContent = cap(ch.note);
    b.append(tb, sm);
    b.onclick = () => { t.character = ch.id; dirty(); renderSettings(); };
    return b;
  }));
  segButtons($('tage'), [[0, 'Выкл'], ...c.ages.map(n => [n, String(n)])], t.child_age, v => { t.child_age = v; });
  segButtons($('tmin'), c.minutes.map(m => [m, minutesLabel(m)]), t.minutes, v => { t.minutes = v; });
  if (document.activeElement !== $('trules')) $('trules').value = t.rules || '';
  $('trules').maxLength = c.max_rules;
  $('tcount').textContent = ($('trules').value.length) + ' / ' + c.max_rules;
  const saved = gemini.talk;
  $('talktitle').textContent = 'Разговор с ' + saved.with;
  $('talkhint').textContent = 'Скажи «Алиса, позови ' + saved.called + '» и просто говори.';
  $('tprompt').textContent = 'Что знает ' + saved.name;
  $('tprompttext').textContent = saved.prompt;
  $('greset').hidden = !formDirty;
  $('gsave').disabled = !formDirty;
}
function dirty() { formDirty = true; show($('gmsg'), ''); $('greset').hidden = false; $('gsave').disabled = false; }
function toggleSwitch(id, get, set) {
  $(id).addEventListener('click', () => { set(!get()); dirty(); renderSettings(); });
}
toggleSwitch('talkon', () => form.talk.on, v => { form.talk.on = v; });
toggleSwitch('askon', () => form.ask.on, v => { form.ask.on = v; });
toggleSwitch('acopy', () => form.ask.copy, v => { form.ask.copy = v; });
$('tshe').addEventListener('click', e => { const b = e.target.closest('button'); if (!b) return; form.talk.she = b.dataset.she === '1'; dirty(); renderSettings(); });
$('tname').addEventListener('input', () => { form.talk.name = $('tname').value.trim(); dirty(); });
$('tvoice').addEventListener('change', () => { form.talk.voice = $('tvoice').value; dirty(); });
$('avoice').addEventListener('change', () => { form.ask.voice = $('avoice').value; dirty(); });
$('trules').addEventListener('input', () => { form.talk.rules = $('trules').value; $('tcount').textContent = $('trules').value.length + ' / ' + gemini.choices.max_rules; dirty(); });
$('tprompt').addEventListener('click', () => {
  const open = $('tprompttext').hidden;
  $('tprompttext').hidden = !open; $('tprompt').setAttribute('aria-expanded', String(open));
});
$('greset').addEventListener('click', () => { if (gemini) applySettings(gemini); show($('gmsg'), ''); });
$('gform').addEventListener('submit', async e => {
  e.preventDefault();
  if (!form) return;
  const msg = $('gmsg');
  if (!/^\p{L}{2,20}$/u.test(form.talk.name)) { show(msg, 'Имя — одно слово из букв, от 2 до 20', true); $('tname').focus(); return; }
  busy(msg, 'Сохраняю…');
  const t = form.talk, a = form.ask;
  const r = await api('/api/settings', {
    talk: { on: !!t.on, name: t.name, she: !!t.she, voice: t.voice, character: t.character, child_age: t.child_age, minutes: t.minutes, rules: t.rules || '' },
    ask: { on: !!a.on, voice: a.voice, copy: !!a.copy },
  });
  if (r.error) { show(msg, r.error, true); return; }
  applySettings(r);
  show(msg, 'Сохранено. Колонка узнает новое за 20 секунд.');
});

// ---- the Gemini keys: masks and states; a new key is checked with Google and saved ----
function renderKeys(r) {
  const checks = {};
  for (const c of r.checks || []) checks[c.mask] = c;
  $('keycount').textContent = r.keys.length ? r.keys.length + ' из ' + r.max : '';
  $('keylist').replaceChildren(...(r.keys.length ? r.keys.map(k => {
    const li = document.createElement('li');
    const m = document.createElement('code'); m.textContent = k.n + '. ' + k.mask;
    const c = checks[k.mask];
    const st = document.createElement('span');
    st.className = 'state ' + (c ? (c.ok ? 'ok' : 'bad') : k.state === 'ok' ? 'ok' : 'bad');
    st.textContent = cap(c ? c.text : k.text);
    const del = document.createElement('button');
    del.type = 'button'; del.className = 'icon sm keydel'; del.title = 'Удалить ключ ' + k.mask; del.setAttribute('aria-label', del.title);
    del.innerHTML = '<svg class="ic"><use href="#i-trash"/></svg>';
    // Two presses: the first asks, the second removes.
    del.onclick = async () => {
      if (!del.classList.contains('sure')) { del.classList.add('sure'); del.textContent = 'Удалить?'; setTimeout(() => { if (del.isConnected) { del.classList.remove('sure'); del.innerHTML = '<svg class="ic"><use href="#i-trash"/></svg>'; } }, 4000); return; }
      busy($('keymsg'), 'Удаляю…');
      const res = await api('/api/keys', { do: 'remove', n: k.n });
      if (res.error) { show($('keymsg'), res.error, true); return; }
      renderKeys(res); show($('keymsg'), res.ok); loadSettings();
    };
    li.append(m, st, del);
    return li;
  }) : [Object.assign(document.createElement('li'), { className: 'empty', textContent: 'Ключей пока нет, добавь первый ниже.' })]));
  $('keycheck').disabled = !r.keys.length;
}
async function loadKeys() {
  const r = await api('/api/keys');
  if (r.error && !r.keys) { show($('keymsg'), r.error, true); return; }
  renderKeys(r);
}
$('keyform').addEventListener('submit', async e => {
  e.preventDefault();
  const key = $('keyin').value.trim();
  if (!key) return;
  $('keyadd').disabled = true;
  busy($('keymsg'), 'Проверяю у Google…');
  const r = await api('/api/keys', { do: 'add', key });
  $('keyadd').disabled = false;
  if (r.error) { show($('keymsg'), r.error, true); return; }
  $('keyin').value = '';
  renderKeys(r); show($('keymsg'), r.ok); loadSettings();
});
$('keycheck').addEventListener('click', async () => {
  $('keycheck').disabled = true;
  busy($('keymsg'), 'Спрашиваю Google о каждом ключе…');
  const r = await api('/api/keys', { do: 'check' });
  $('keycheck').disabled = false;
  if (r.error) { show($('keymsg'), r.error, true); return; }
  renderKeys(r);
  const bad = (r.checks || []).filter(c => !c.ok).length;
  show($('keymsg'), bad ? 'Не принимает Google: ' + bad : 'Все ключи Google принимает', !!bad);
});
async function voiceTest(agent, el) {
  if (formDirty) { show(el, 'Сначала сохрани изменения', true); return; }
  busy(el, 'Говорю на колонке…');
  const r = await api('/api/voicetest', { agent });
  show(el, r.error || 'Сказано', !!r.error);
}
$('ttest').addEventListener('click', () => voiceTest(true, $('ttestmsg')));
$('atest').addEventListener('click', () => voiceTest(false, $('atestmsg')));
window.addEventListener('beforeunload', e => { if (formDirty) { e.preventDefault(); e.returnValue = ''; } });

// ---- the chat on the home page: a question to Gemini, answered aloud on the speaker or here ----
let chatSig = '';
const CHAT_EMPTY = $('chatempty');
function chatSub() {
  const speak = $('chatspeak').getAttribute('aria-checked') === 'true';
  return speak ? 'Ответит вслух' : 'Ответит здесь, колонка промолчит';
}
function hhmm(at) { const d = new Date(at * 1000); return String(d.getHours()).padStart(2, '0') + ':' + String(d.getMinutes()).padStart(2, '0'); }
function renderChat(r, pending) {
  $('chatsub').textContent = chatSub();
  const lines = r.lines || [];
  const sig = JSON.stringify(lines) + '|' + (pending || '');
  if (sig === chatSig) return;
  chatSig = sig;
  const els = [];
  if (lines.length || pending) { const d = document.createElement('div'); d.className = 'day'; d.textContent = 'Сегодня'; els.push(d); }
  for (const l of lines) {
    const m = document.createElement('div'); m.className = 'm ' + l.who; m.textContent = l.text;
    const sm = document.createElement('small');
    sm.textContent = hhmm(l.at) + (l.voiced ? ' · вслух' : '');
    m.append(sm); els.push(m);
  }
  if (pending) {
    const me = document.createElement('div'); me.className = 'm me'; me.textContent = pending; els.push(me);
    const w = document.createElement('div'); w.className = 'm ai wait'; w.textContent = 'Думаю…'; els.push(w);
  }
  $('msgs').replaceChildren(...(els.length ? els : [CHAT_EMPTY]));
  $('msgs').scrollTop = $('msgs').scrollHeight;
}
async function loadChat() {
  const r = await api('/api/chat');
  if (!r.error) renderChat(r);
}
$('chatspeak').setAttribute('aria-checked', String(stored('chatspeak', true)));
$('chatspeak').addEventListener('click', () => {
  const on = $('chatspeak').getAttribute('aria-checked') !== 'true';
  $('chatspeak').setAttribute('aria-checked', String(on));
  store('chatspeak', on);
  $('chatsub').textContent = chatSub();
});
$('chatform').addEventListener('submit', async e => {
  e.preventDefault();
  const text = $('chatq').value.trim();
  if (!text || $('chatsend').disabled) return;
  const speak = $('chatspeak').getAttribute('aria-checked') === 'true';
  $('chatq').value = '';
  $('chatsend').disabled = true;
  $('chatform').closest('.chat').classList.add('busy');
  const shown = await api('/api/chat');
  renderChat(shown.error ? { lines: [] } : shown, text);
  const r = await api('/api/chat', { text, speak });
  $('chatsend').disabled = false;
  $('chatform').closest('.chat').classList.remove('busy');
  if (r.error) { $('chatq').value = text; chatSig = ''; const now = await api('/api/chat'); renderChat(now.error ? { lines: [] } : now); const m = document.createElement('div'); m.className = 'm err'; m.textContent = r.error; $('msgs').append(m); return; }
  renderChat(r);
});

// ---- «Графики»: a day of points, one every 30 s ----
const RANGES = [900, 3600, 21600, 86400];
let chartRange = RANGES.includes(stored('range', 3600)) ? stored('range', 3600) : 3600;
let chartData = null, chartsAt = 0;
const SVGNS = 'http://www.w3.org/2000/svg';
function svgEl(tag, attrs, text) {
  const el = document.createElementNS(SVGNS, tag);
  for (const k in attrs) el.setAttribute(k, attrs[k]);
  if (text !== undefined) el.textContent = text;
  return el;
}
const minus = v => String(v).replace('-', '−').replace('.', ',');
// The graphs, by the card they are drawn in: what they show and how.
const GRAPHS = [
  { id: 'g-cpu', key: 'cpu', key2: 'own', unit: '%', lo: 0, hi: 100, digits: 0 },
  { id: 'g-temp', key: 'temp', unit: '°C', pad: 1, span: 4, digits: 1 },
  { id: 'g-mem', key: 'mem', unit: '%', pad: 2, span: 10, digits: 0 },
  { id: 'g-wifi', key: 'wifi', unit: 'дБм', pad: 2, span: 8, digits: 0 },
];
// One graph in the card's own pixels (text is not stretched): `g.key` (and `g.key2`) over the
// points, a gap where a number is missing.
function drawChart(svg, points, g) {
  const W = Math.max(200, Math.round(svg.getBoundingClientRect().width) || 600), H = Math.round(svg.getBoundingClientRect().height) || 150;
  const L = 34, B = 18, T = 6;
  svg.setAttribute('viewBox', '0 0 ' + W + ' ' + H);
  svg.removeAttribute('preserveAspectRatio');
  const vals = points.map(p => p[g.key]).filter(has);
  if (vals.length < 2) {
    svg.replaceChildren(svgEl('text', { x: W / 2, y: H / 2, 'text-anchor': 'middle', class: 'none' }, vals.length ? 'Мало точек, подожди минуту' : 'Нет данных'));
    return;
  }
  let lo = g.lo ?? Math.floor(Math.min(...vals) - g.pad), hi = g.hi ?? Math.ceil(Math.max(...vals) + g.pad);
  if (hi - lo < (g.span || 1)) { const mid = (hi + lo) / 2; lo = Math.floor(mid - g.span / 2); hi = Math.ceil(mid + g.span / 2); }
  const t0 = points[0].at, span = Math.max(1, points[points.length - 1].at - t0);
  const x = at => L + (W - L - 6) * (at - t0) / span;
  const y = v => T + (H - T - B) * (1 - (Math.max(lo, Math.min(hi, v)) - lo) / (hi - lo));
  const parts = [];
  for (let j = 0; j <= 3; j++) {
    const v = lo + (hi - lo) * j / 3, yy = y(v).toFixed(1);
    parts.push(svgEl('line', { class: 'grid', x1: L, x2: W, y1: yy, y2: yy }), svgEl('text', { x: L - 6, y: (y(v) + 3.5).toFixed(1), 'text-anchor': 'end' }, minus(Math.round(v))));
  }
  const runs = k => {
    const out = []; let cur = [];
    for (const p of points) { if (has(p[k])) cur.push(p); else if (cur.length) { out.push(cur); cur = []; } }
    if (cur.length) out.push(cur);
    return out;
  };
  const xy = (run, k) => run.map(p => x(p.at).toFixed(1) + ',' + y(p[k]).toFixed(1)).join(' ');
  for (const run of runs(g.key)) {
    parts.push(svgEl('polygon', { class: 'area', points: x(run[0].at).toFixed(1) + ',' + (H - B) + ' ' + xy(run, g.key) + ' ' + x(run[run.length - 1].at).toFixed(1) + ',' + (H - B) }));
    parts.push(svgEl('polyline', { class: 'ln', points: xy(run, g.key) }));
  }
  if (g.key2) for (const run of runs(g.key2)) parts.push(svgEl('polyline', { class: 'ln2', points: xy(run, g.key2) }));
  const ticks = W < 420 ? 2 : 4;
  for (let j = 0; j <= ticks; j++) {
    const at = t0 + span * j / ticks;
    parts.push(svgEl('text', { x: x(at).toFixed(1), y: H - 4, 'text-anchor': j === 0 ? 'start' : j === ticks ? 'end' : 'middle' }, hhmm(at)));
  }
  svg.replaceChildren(...parts);
}
function renderCharts(r) {
  chartData = r;
  const points = Array.isArray(r.points) ? r.points : [];
  const note = $('chartsnote');
  note.hidden = points.length >= 3;
  note.textContent = 'Точки только начали копиться: бот запущен недавно.';
  for (const g of GRAPHS) {
    const card = $(g.id), vals = points.map(p => p[g.key]).filter(has);
    if (g.key === 'temp') { card.hidden = !vals.length; if (card.hidden) continue; }
    const n = card.querySelector('.ch-n'), last = vals.length ? vals[vals.length - 1] : null;
    n.textContent = last === null ? '–' : minus(last.toFixed(g.digits));
    if (last !== null) { const u = document.createElement('small'); u.textContent = g.unit; n.append(u); }
    const mm = card.querySelector('.mm');
    if (vals.length) {
      const f = v => minus(v.toFixed(g.digits));
      const avg = vals.reduce((a, b) => a + b, 0) / vals.length;
      mm.textContent = 'Мин. ' + f(Math.min(...vals)) + ' · средн. ' + f(avg) + ' · макс. ' + f(Math.max(...vals));
    } else mm.textContent = '';
    drawChart(card.querySelector('.chart'), points, g);
  }
}
async function loadCharts() {
  chartsAt = Date.now();
  choose($('rangeseg'), b => Number(b.dataset.range) === chartRange);
  const r = await api('/api/stats', { range: chartRange });
  if (r.error) { const note = $('chartsnote'); note.hidden = false; note.textContent = r.error; return; }
  if (view === 'charts') renderCharts(r);
}
document.querySelectorAll('#rangeseg button').forEach(b => b.addEventListener('click', () => {
  chartRange = Number(b.dataset.range); store('range', chartRange); loadCharts();
}));
let resizeTimer = null;
window.addEventListener('resize', () => {
  clearTimeout(resizeTimer);
  resizeTimer = setTimeout(() => { if (view === 'charts' && chartData) renderCharts(chartData); }, 150);
});

// ---- «Логи»: masked on the speaker; the masks are marked here ----
let logSrc = stored('logsrc', 'bot') === 'soundiya' ? 'soundiya' : 'bot';
let logProblems = false, logAuto = true, logLines = [], logSig = '', logAsking = false, logSearch = null;
const MASK = /(•••[\w.]*|«фраза скрыта[^»]*»|«название скрыто»|\[имя\]|…[A-Za-z0-9_-]{4}(?![A-Za-z0-9_-]))/;
function logText(x) {
  const frag = document.createDocumentFragment();
  String(x).split(MASK).forEach((part, i) => {
    if (!part) return;
    if (i % 2) { const m = document.createElement('span'); m.className = 'mk'; m.textContent = part; frag.append(m); } else frag.append(part);
  });
  return frag;
}
function markLogControls() {
  choose($('logsrc'), b => b.dataset.src === logSrc);
  choose($('logkind'), b => (b.dataset.problems === '1') === logProblems);
  $('logauto').setAttribute('aria-checked', String(logAuto));
}
function renderLogs(r, first) {
  const box = $('logbox');
  const lines = Array.isArray(r.lines) ? r.lines : [];
  $('loginfo').textContent = lines.length ? 'Строк: ' + lines.length + (r.total > lines.length ? ' из ' + r.total : '') : '';
  const sig = JSON.stringify([lines, r.empty || '']);
  if (sig === logSig) return;
  logSig = sig;
  const pinned = first || box.scrollHeight - box.scrollTop - box.clientHeight < 40;
  logLines = lines;
  if (!lines.length) {
    const p = document.createElement('p');
    p.className = 'empty';
    p.textContent = r.empty || ($('logq').value.trim() ? 'Ничего не нашлось' : logProblems ? 'Ошибок и предупреждений нет' : 'Пока пусто');
    box.replaceChildren(p);
    return;
  }
  box.replaceChildren(...lines.map(l => {
    const d = document.createElement('div');
    if (l.l === 'e' || l.l === 'w') d.className = l.l;
    if (l.t) { const t = document.createElement('span'); t.className = 't'; t.textContent = l.t; d.append(t); }
    d.append(logText(l.x));
    return d;
  }));
  if (pinned) box.scrollTop = box.scrollHeight;
}
async function loadLogs(first) {
  if (logAsking) return;
  logAsking = true;
  markLogControls();
  const r = await api('/api/logs', { src: logSrc, q: $('logq').value.trim(), problems: logProblems });
  logAsking = false;
  if (r.error) { show($('logmsg'), r.error, true); return; }
  if (view === 'logs') renderLogs(r, first);
}
document.querySelectorAll('#logsrc button').forEach(b => b.addEventListener('click', () => {
  logSrc = b.dataset.src; store('logsrc', logSrc); logSig = ''; loadLogs(true);
}));
document.querySelectorAll('#logkind button').forEach(b => b.addEventListener('click', () => {
  logProblems = b.dataset.problems === '1'; logSig = ''; loadLogs(true);
}));
$('logauto').addEventListener('click', () => { logAuto = !logAuto; markLogControls(); if (logAuto) loadLogs(); });
$('logq').addEventListener('input', () => { clearTimeout(logSearch); logSearch = setTimeout(() => { logSig = ''; loadLogs(true); }, 300); });
// Copying works without HTTPS too: the old way, through a selection, where the new one is not allowed.
async function copyText(text) {
  if (navigator.clipboard && window.isSecureContext) {
    try { await navigator.clipboard.writeText(text); return true; } catch (e) { /* the old way below */ }
  }
  const ta = document.createElement('textarea');
  ta.value = text; ta.setAttribute('readonly', ''); ta.style.position = 'fixed'; ta.style.top = '0'; ta.style.opacity = '0';
  document.body.append(ta); ta.select();
  let ok = false;
  try { ok = document.execCommand('copy'); } catch (e) { ok = false; }
  ta.remove();
  return ok;
}
$('logcopy').addEventListener('click', async () => {
  const text = logLines.map(l => (l.t ? l.t + ' ' : '') + l.x).join('\n');
  if (!text) { show($('logmsg'), 'Копировать нечего', true); return; }
  if (await copyText(text)) show($('logmsg'), 'Скопировано строк: ' + logLines.length);
  else show($('logmsg'), 'Браузер не дал скопировать: выдели строки сам', true);
});
$('reportfile').addEventListener('click', async () => {
  const b = $('reportfile');
  b.disabled = true; busy($('logmsg'), 'Собираю отчёт…');
  try {
    const r = await fetch('/api/report', { method: 'POST', credentials: 'same-origin', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ to: 'file' }) });
    if (r.status === 401) { showLogin(); return; }
    if (!r.ok || (r.headers.get('Content-Type') || '').startsWith('application/json')) {
      const e = await r.json().catch(() => ({}));
      show($('logmsg'), e.error || 'ошибка ' + r.status, true);
      return;
    }
    const blob = await r.blob();
    const name = ((r.headers.get('Content-Disposition') || '').match(/filename="([\w.-]+)"/) || [])[1] || 'soundiya-tg-report.txt';
    const url = URL.createObjectURL(blob);
    const a = document.createElement('a');
    a.href = url; a.download = name; document.body.append(a); a.click(); a.remove();
    setTimeout(() => URL.revokeObjectURL(url), 10000);
    show($('logmsg'), 'Отчёт скачан: ' + name);
  } catch (e) {
    show($('logmsg'), 'нет связи с колонкой', true);
  } finally { b.disabled = false; }
});
$('reporttg').addEventListener('click', async () => {
  const b = $('reporttg');
  b.disabled = true; busy($('logmsg'), 'Собираю и отправляю…');
  const r = await api('/api/report', { to: 'telegram' });
  b.disabled = false;
  if (r.error) show($('logmsg'), r.error, true); else show($('logmsg'), r.ok);
});

// ---- «Обновления»: the bot's and soundiya's releases, the panel's PIN ----
let upd = null, restartTo = null, restartSince = 0;
const okGitHub = url => typeof url === 'string' && /^https:\/\/github\.com\/[\w.-]+\/[\w.-]+\/releases(\/tag\/[\w.-]+)?$/.test(url);
function pill(el, text, cls) { el.hidden = !text; el.textContent = text || ''; el.className = 'pill' + (cls ? ' ' + cls : ''); }
function agoText(at) {
  const s = Math.max(0, Math.floor(Date.now() / 1000) - at);
  return s < 60 ? 'только что' : s < 3600 ? Math.floor(s / 60) + ' мин назад' : 'в ' + hhmm(at);
}
function renderUpdates(r) {
  upd = r;
  const b = r.bot || {}, s = r.soundiya || {}, job = r.job || {};
  $('updsub').textContent = r.checked ? 'Проверено ' + agoText(r.checked) : '';
  $('ubotv').textContent = bare(b.version) || '–';
  if (b.error) pill($('ubotpill'), 'Не проверить', 'warn');
  else if (b.newer) pill($('ubotpill'), 'Доступна ' + bare(b.latest));
  else pill($('ubotpill'), 'Актуальная', 'ok');
  const notes = Array.isArray(b.notes) ? b.notes : [];
  $('ubotnotes').hidden = !(b.newer && notes.length);
  $('ubotnotelist').replaceChildren(...notes.map(n => { const li = document.createElement('li'); li.textContent = n; return li; }));
  const go = $('ubotgo');
  go.hidden = !b.newer || restartTo !== null;
  go.textContent = 'Обновить';
  go.disabled = !b.can;
  if (restartTo === null) {
    if (b.error) show($('ubotmsg'), b.error, true);
    else if (b.newer && !b.can) show($('ubotmsg'), 'Кнопкой не обновить: бот запущен не из папки установки', true);
    else show($('ubotmsg'), '');
  }
  if (okGitHub(b.url)) $('ubotgh').href = b.url;
  $('usdyv').textContent = bare(s.version) || 'Неизвестна';
  if (s.error) pill($('usdypill'), 'Не проверить', 'warn');
  else if (s.newer) pill($('usdypill'), 'Доступна ' + bare(s.tag));
  else pill($('usdypill'), 'Актуальная', 'ok');
  if (okGitHub(s.url)) $('usdygh').href = s.url;
  const sgo = $('usdygo');
  sgo.hidden = !s.newer || job.busy;
  sgo.textContent = 'Обновить';
  const out = $('usdyout');
  if (job.busy) {
    busy($('usdymsg'), 'Ставлю ' + bare(job.tag) + '… Это до 5 минут, музыка пока стоит');
    out.hidden = true;
  } else if (job.ok !== undefined) {
    show($('usdymsg'), job.ok ? 'Установлена ' + bare(job.tag) : 'Не установилась ' + bare(job.tag), !job.ok);
    out.hidden = !job.text; out.textContent = job.text || '';
  } else if (s.error) show($('usdymsg'), s.error, true);
  else if (s.newer && s.state === false) show($('usdymsg'), 'В этой версии нет STATE: карточка и очередь в боте работать не будут', true);
  else show($('usdymsg'), '');
}
async function loadUpdates(check) {
  const r = await api('/api/updates', check ? { do: 'check' } : undefined);
  if (r.error) { show($('updmsg'), r.error, true); return false; }
  show($('updmsg'), '');
  renderUpdates(r);
  return true;
}
$('updcheck').addEventListener('click', async () => {
  const b = $('updcheck');
  b.disabled = true; busy($('updmsg'), 'Проверяю…');
  const ok = await loadUpdates(true);
  b.disabled = false;
  if (ok) show($('updmsg'), '');
});
// The bot's update: it restarts, the page waits for the new version and reloads (its script may be new).
async function waitRestart() {
  if (restartTo === null) return;
  const s = await api('/api/station');
  if (s.bot === restartTo) {
    show($('ubotmsg'), 'Бот обновлён до ' + restartTo + '. Обновляю страницу…');
    setTimeout(() => location.reload(), 1500);
    return;
  }
  if (Date.now() - restartSince > 180000) {
    show($('ubotmsg'), 'Новая версия не ответила за 3 минуты: итог — в Telegram', true);
    restartTo = null;
    return;
  }
  setTimeout(waitRestart, 3000);
}
$('ubotgo').addEventListener('click', async () => {
  const b = $('ubotgo');
  b.disabled = true; busy($('ubotmsg'), 'Скачиваю и проверяю SHA-256…');
  const r = await api('/api/updates', { do: 'bot' });
  if (r.error && r.error !== 'нет связи с колонкой') { show($('ubotmsg'), r.error, true); b.disabled = false; return; }
  restartTo = r.restart || (upd && upd.bot && upd.bot.latest) || null;
  restartSince = Date.now();
  b.hidden = true;
  busy($('ubotmsg'), r.ok || 'Бот перезапускается…');
  setTimeout(waitRestart, 4000);
});
$('usdygo').addEventListener('click', async () => {
  const b = $('usdygo');
  b.disabled = true;
  const r = await api('/api/updates', { do: 'soundiya' });
  b.disabled = false;
  if (r.error) { show($('usdymsg'), r.error, true); return; }
  renderUpdates(r);
});
// A new PIN: two presses; every browser, this one too, is signed out.
$('newpin').addEventListener('click', async () => {
  const b = $('newpin');
  if (!b.classList.contains('sure')) {
    b.classList.add('sure'); b.lastChild.textContent = 'Точно? Все браузеры выйдут';
    setTimeout(() => { b.classList.remove('sure'); b.lastChild.textContent = 'Новый PIN'; }, 4000);
    return;
  }
  b.disabled = true; busy($('pinmsg'), 'Меняю PIN…');
  const r = await api('/api/pin', {});
  b.disabled = false; b.classList.remove('sure'); b.lastChild.textContent = 'Новый PIN';
  if (r.error) { show($('pinmsg'), r.error, true); return; }
  show($('pinmsg'), '');
  showLogin();
  show($('loginmsg'), r.ok);
});

// What the open page of «Система» keeps current.
function refreshSystem() {
  if (view === 'charts' && Date.now() - chartsAt > 30000) loadCharts();
  if (view === 'logs' && logAuto) loadLogs();
  if (view === 'updates' && upd && upd.job && upd.job.busy) loadUpdates();
}

// ---- start ----
let started = false;
function start() {
  $('login').hidden = true;
  $('app').hidden = false;
  if (!started) {
    started = true;
    renderGenres();
    renderForYou();
    renderYtForYou();
    loadChart();
    setSource(stored('source', 'sc'));
  }
  go(location.hash.slice(1));
  refresh();
  startPolling();
}
(async () => {
  const me = await api('/api/me');
  if (me.signed_in) start(); else showLogin();
})();
