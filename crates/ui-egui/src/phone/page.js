// The phone mixer's page. It shows what the app tells it over /events, and asks for changes over /do.
"use strict";
const $ = (id) => document.getElementById(id);
const words = JSON.parse(document.body.dataset.words);
const own = { "X-Orion": "1" };
let source = null, state = null, sheetOf = null, again = 0;

// ---- Asking the app

let queue = [], sending = false;

function ask(what) {
  const last = queue[queue.length - 1];
  if (what.do === "move") {
    // Only where the finger is now counts.
    const at = queue.findIndex((q) => q.do === "move" && q.finger === what.finger);
    if (at >= 0 && !queue.slice(at).some((q) => q.do !== "move")) { queue[at] = what; return; }
  } else if (last && JSON.stringify(last) === JSON.stringify(what) && what.do === "drop") {
    return;
  }
  queue.push(what);
  send();
}

async function send() {
  if (sending) return;
  sending = true;
  while (queue.length) {
    const now = queue.splice(0, 200);
    try {
      const r = await fetch("/do", { method: "POST", headers: own, body: JSON.stringify(now) });
      if (r.status === 401) { queue = []; connect(); }
    } catch {
      // Gone: what was asked meanwhile would come as a surprise later.
      queue = [];
      lost(true);
    }
  }
  sending = false;
}

// ---- Fingers on faders

const fingers = new Map(); // pointer id -> what it holds

function freeFinger() {
  const used = new Set([...fingers.values()].map((f) => f.finger));
  let n = 0;
  while (used.has(n)) n++;
  return n;
}

/// Lets fingers move `on`, a control of `el`; `across` when it runs from left to right.
function slides(el, on, across, show) {
  let tapped = 0;
  el.set = (way, text) => {
    el.way = way;
    show(way);
    el.setAttribute("aria-valuenow", Math.round(way * 100));
    if (text !== undefined) el.setAttribute("aria-valuetext", text);
  };
  // Not while a finger is on it, nor until the app has caught up with where the finger left it.
  el.follow = (way, text) => {
    const held = [...fingers.values()].some((f) => f.el === el && f.taken);
    if (held || performance.now() < (el.busy || 0)) el.setAttribute("aria-valuetext", text);
    else el.set(way, text);
  };
  el.setAttribute("role", "slider");
  el.setAttribute("aria-valuemin", 0);
  el.setAttribute("aria-valuemax", 100);
  el.setAttribute("aria-orientation", across ? "horizontal" : "vertical");
  el.tabIndex = 0;
  const place = (e) => (across ? e.clientX : -e.clientY);
  const take = (f) => {
    if (f.taken) return;
    f.taken = true;
    el.classList.add("held");
    ask({ do: "hold", finger: f.finger, on });
  };
  el.addEventListener("pointerdown", (e) => {
    if (e.button) return;
    const f = { el, finger: freeFinger(), from: place(e), way: el.way, now: el.way, taken: false, moved: false };
    fingers.set(e.pointerId, f);
    el.setPointerCapture(e.pointerId);
    // A finger that rests on it holds it; one that swipes past doesn't.
    f.rest = setTimeout(() => take(f), 180);
  });
  el.addEventListener("pointermove", (e) => {
    const f = fingers.get(e.pointerId);
    if (!f || f.el !== el) return;
    const by = place(e) - f.from;
    if (!f.moved && Math.abs(by) < 4) return;
    if (!f.moved) { f.moved = true; f.from = place(e); take(f); return; }
    const run = across ? el.clientWidth : (el.querySelector(".run") || el).clientHeight;
    f.now = Math.min(1, Math.max(0, f.way + by / Math.max(run, 1)));
    el.set(f.now);
    ask({ do: "move", finger: f.finger, way: f.now });
  });
  const end = (e) => {
    const f = fingers.get(e.pointerId);
    if (!f || f.el !== el) return;
    clearTimeout(f.rest);
    fingers.delete(e.pointerId);
    if (f.taken) {
      ask({ do: "drop", finger: f.finger });
      if (f.moved) el.busy = performance.now() + 350;
    }
    if (![...fingers.values()].some((o) => o.el === el && o.taken)) el.classList.remove("held");
    if (e.type === "pointerup" && !f.moved) {
      if (e.timeStamp - tapped < 350) { el.busy = 0; ask({ do: "reset", on }); tapped = 0; } else tapped = e.timeStamp;
    }
  };
  for (const kind of ["pointerup", "pointercancel"]) el.addEventListener(kind, end);
  el.addEventListener("keydown", (e) => {
    const by = { ArrowUp: 0.01, ArrowRight: 0.01, ArrowDown: -0.01, ArrowLeft: -0.01, PageUp: 0.1, PageDown: -0.1 }[e.key];
    if (!by) return;
    e.preventDefault();
    const finger = freeFinger();
    ask({ do: "hold", finger, on });
    ask({ do: "move", finger, way: Math.min(1, Math.max(0, el.way + by)) });
    ask({ do: "drop", finger });
  });
}

// The app lets go of what a phone that went silent holds.
setInterval(() => { for (const f of fingers.values()) if (f.taken) ask({ do: "move", finger: f.finger, way: f.now }); }, 1000);

// ---- Drawing

function make(tag, name, inside) {
  const el = document.createElement(tag);
  if (name) el.className = name;
  if (inside) inside.append(el);
  if (tag === "button") el.type = "button";
  return el;
}

const strips = new Map();

function press(button, on) { button.setAttribute("aria-pressed", String(on)); }

function key(letter, name, what, box, id) {
  const b = make("button", name, box);
  b.textContent = letter;
  b.addEventListener("click", () => {
    const value = b.getAttribute("aria-pressed") !== "true";
    press(b, value);
    ask({ do: what, track: id, value });
  });
  return b;
}

function makeStrip(t) {
  const el = make("div", "strip");
  const s = { el };
  el.setAttribute("role", "group");
  const keys = make("div", "keys", el);
  s.mute = key("M", "mute", "mute", keys, t.id);
  s.solo = key("S", "solo", "solo", keys, t.id);
  s.arm = key("", "arm", "arm", keys, t.id);
  s.lane = make("div", "lane", el);
  const run = make("div", "run", s.lane);
  for (const [way, text] of state.marks) {
    const m = make("span", "mark", run);
    m.textContent = text;
    m.style.bottom = way * 100 + "%";
  }
  s.loud = make("i", "", make("div", "meter", run));
  const cap = make("div", "cap", run);
  slides(s.lane, { is: "volume", track: t.id }, false, (way) => { cap.style.bottom = way * 100 + "%"; });
  s.value = make("div", "value", el);
  s.name = make("button", "name", el);
  s.name.addEventListener("click", () => openSheet(t.id));
  return s;
}

function light(color) {
  const n = parseInt(color.slice(1), 16);
  return ((n >> 16) * 299 + ((n >> 8) & 255) * 587 + (n & 255) * 114) / 1000 > 150;
}

function drawStrip(s, t) {
  // The master stays in sight while the others go by.
  s.el.classList.toggle("master", t.master);
  press(s.mute, t.mute);
  press(s.solo, t.solo === true);
  press(s.arm, t.arm === true);
  s.solo.style.visibility = t.solo === null ? "hidden" : "";
  s.arm.style.visibility = t.arm === null ? "hidden" : "";
  if (s.said !== t.name) {
    s.said = t.name;
    s.name.textContent = t.name;
    s.el.setAttribute("aria-label", t.name);
    s.lane.setAttribute("aria-label", t.name);
    for (const [b, w] of [[s.mute, words.mute], [s.solo, words.solo], [s.arm, words.arm]]) b.setAttribute("aria-label", w + ", " + t.name);
  }
  if (s.color !== t.color) {
    s.color = t.color;
    s.name.style.background = t.color;
    s.name.classList.toggle("light", light(t.color));
  }
  s.lane.follow(t.way, t.text);
  if (s.value.textContent !== t.text) s.value.textContent = t.text;
}

function draw() {
  const box = $("strips");
  const ids = new Set(state.tracks.map((t) => t.id));
  for (const [id, s] of strips) if (!ids.has(id)) { s.el.remove(); strips.delete(id); }
  state.tracks.forEach((t, i) => {
    let s = strips.get(t.id);
    if (!s) strips.set(t.id, (s = makeStrip(t)));
    if (box.children[i] !== s.el) box.insertBefore(s.el, box.children[i] || null);
    drawStrip(s, t);
  });
  $("session").textContent = state.session;
  document.body.classList.toggle("musician", state.musician === true);
  $("missing").hidden = !state.missing;
  press(document.querySelector("[data-do=play]"), state.playing && !state.recording);
  press(document.querySelector("[data-do=record]"), state.recording);
  document.querySelector("[data-do=clear_solos]").hidden = !state.tracks.some((t) => t.solo);
  drawSheet();
}

function meters(m) {
  $("at").textContent = m.at;
  if (!state) return;
  state.tracks.forEach((t, i) => {
    const s = strips.get(t.id);
    if (s) s.loud.style.transform = "scaleY(" + (1 - (m.loud[i] || 0) / 100) + ")";
  });
}

// ---- One track's pan, inserts and sends

let sheetShape = "";

function openSheet(id) {
  sheetOf = sheetOf === id ? null : id;
  sheetShape = "";
  drawSheet();
}

function slider(box, name, on, middle) {
  const el = make("div", middle ? "across middle" : "across", box);
  const fill = make("i", "", el);
  const line = make("span", "", el);
  make("b", "", line).textContent = name;
  el.words = make("span", "", line);
  el.words.style.cssText = "position:static;padding:0";
  el.setAttribute("aria-label", name);
  slides(el, on, true, (way) => { fill.style.transform = "scaleX(" + way + ")"; el.style.setProperty("--way", way * 100 + "%"); });
  return el;
}

function drawSheet() {
  const sheet = $("sheet");
  const t = state && state.tracks.find((t) => t.id === sheetOf);
  sheet.hidden = !t;
  if (!t) { sheetOf = null; return; }
  const shape = JSON.stringify([t.id, t.name, t.pan.length, t.inserts.map((i) => [i.slot, i.name]), t.sends.map((s) => [s.slot, s.name])]);
  if (shape !== sheetShape) {
    sheetShape = shape;
    sheet.replaceChildren();
    sheet.setAttribute("aria-label", t.name);
    const head = make("h2", "", sheet);
    head.append(t.name);
    const close = make("button", "", head);
    close.textContent = "×";
    close.setAttribute("aria-label", words.close);
    close.addEventListener("click", () => openSheet(t.id));
    if (t.pan.length) make("h3", "", sheet).textContent = words.pan;
    sheet.pans = t.pan.map((_, side) => slider(sheet, t.pan.length > 1 ? words.pan + (side ? " R" : " L") : words.pan, { is: "pan", track: t.id, side }, true));
    if (!state.musician) make("h3", "", sheet).textContent = words.inserts + (t.inserts.length ? "" : " : " + words.none);
    sheet.inserts = t.inserts.map((i) => {
      const b = make("button", "insert", sheet);
      b.textContent = i.name;
      b.addEventListener("click", () => {
        const value = b.getAttribute("aria-pressed") !== "true";
        press(b, value);
        ask({ do: "insert", track: t.id, slot: i.slot, value });
      });
      return b;
    });
    if (!state.musician) make("h3", "", sheet).textContent = words.sends + (t.sends.length ? "" : " : " + words.none);
    sheet.sends = t.sends.map((s) => slider(sheet, s.name, { is: "send", track: t.id, slot: s.slot }, false));
  }
  t.pan.forEach(([way, text], i) => { sheet.pans[i].follow(way, text); sheet.pans[i].words.textContent = text; });
  t.inserts.forEach((i, n) => press(sheet.inserts[n], i.on));
  t.sends.forEach((s, n) => { sheet.sends[n].follow(s.way, s.text); sheet.sends[n].words.textContent = s.text; });
}

// ---- Pairing and staying connected

function lost(is) { $("lost").hidden = !is; }

function part(name) {
  $("pair").hidden = name !== "pair";
  $("desk").hidden = name !== "desk";
}

function device() {
  const ua = navigator.userAgent;
  if (/iPhone/.test(ua)) return "iPhone";
  if (/iPad/.test(ua) || (/Macintosh/.test(ua) && navigator.maxTouchPoints > 1)) return "iPad";
  const android = /Android [^;)]*; ([^;)]+)/.exec(ua);
  if (android) return android[1] === "K" ? "Android" : android[1].replace(/ Build.*/, "");
  return words.browser;
}

async function pair(code) {
  const r = await fetch("/pair", { method: "POST", headers: own, body: JSON.stringify({ code, name: device() }) });
  return r.ok;
}

async function connect() {
  clearTimeout(again);
  if (source) source.close();
  source = null;
  let paired;
  try {
    paired = (await fetch("/paired")).ok;
    const code = /code=(\d{6})/.exec(location.hash);
    if (code) {
      history.replaceState(null, "", "/");
      // A new code may open something else than the last one did.
      paired = (await pair(code[1])) || paired;
    }
  } catch {
    lost(true);
    again = setTimeout(connect, 1500);
    return;
  }
  if (!paired) { part("pair"); return; }
  part("desk");
  if (document.hidden) return;
  source = new EventSource("/events");
  source.addEventListener("open", () => lost(false));
  source.addEventListener("s", (e) => { state = JSON.parse(e.data); draw(); });
  source.addEventListener("m", (e) => meters(JSON.parse(e.data)));
  source.addEventListener("error", () => { lost(true); source.close(); again = setTimeout(connect, 1500); });
}

$("pair").querySelector("h1").textContent = words.connect;
$("pair").querySelector("label").textContent = words.code;
$("pair").querySelector("button").textContent = words.join;
$("lost").textContent = words.lost;
$("missing").textContent = words.missing;
for (const b of document.querySelectorAll("[data-do]")) {
  b.setAttribute("aria-label", words[b.dataset.do]);
  b.addEventListener("click", () => ask({ do: b.dataset.do }));
}
$("pair").addEventListener("submit", async (e) => {
  e.preventDefault();
  const said = $("pair").querySelector("p");
  said.textContent = "";
  try {
    if (await pair($("code").value)) { $("code").value = ""; connect(); } else { said.textContent = words.wrong; $("code").select(); }
  } catch { said.textContent = words.lost; }
});
document.addEventListener("visibilitychange", () => {
  if (!document.hidden) { connect(); return; }
  for (const f of fingers.values()) if (f.taken) ask({ do: "drop", finger: f.finger });
  fingers.clear();
  if (source) source.close();
  source = null;
});
addEventListener("hashchange", connect);
document.addEventListener("contextmenu", (e) => e.preventDefault());
connect();
