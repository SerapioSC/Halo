// Aureola on the phone: the same conversations as the PC's window, live.
"use strict";

const $ = (id) => document.getElementById(id);
const store = {
  get token() { return localStorage.getItem("aureola.token"); },
  set token(v) { v ? localStorage.setItem("aureola.token", v) : localStorage.removeItem("aureola.token"); },
  get session() { return localStorage.getItem("aureola.session"); },
  set session(v) { v ? localStorage.setItem("aureola.session", v) : localStorage.removeItem("aureola.session"); },
};

let current = store.session;       // the conversation shown
const runs = new Map();            // run id -> what Aureola did for one message
let sessions = [];
let socket = null;
let online = false;
let retry = 1000;
let speakAll = localStorage.getItem("aureola.speak") === "1";
const spokenRuns = new Set();      // answers to dictated messages: said out loud
let dictated = false;              // the box holds words said, not typed
let sending = false;

// ---------- talking to the PC ----------

async function api(path, body) {
  const headers = { Authorization: "Bearer " + store.token };
  if (body) headers["Content-Type"] = "application/json";
  const response = await fetch(path, { method: body ? "POST" : "GET", headers, body: body ? JSON.stringify(body) : undefined });
  const data = await response.json().catch(() => ({}));
  if (response.status === 401) { store.token = null; showPair("Este celular foi removido no PC. Peça acesso de novo."); throw new Error("not allowed"); }
  if (!response.ok) throw new Error(data.error || "O PC respondeu " + response.status);
  return data;
}

function connect() {
  if (socket && socket.readyState <= 1) return;
  const scheme = location.protocol === "https:" ? "wss" : "ws";
  socket = new WebSocket(`${scheme}://${location.host}/api/events?token=${encodeURIComponent(store.token)}`);
  socket.onopen = () => {
    online = true; retry = 1000; notice(null);
    tellShown();
    refresh();
  };
  socket.onmessage = (message) => {
    let event;
    try { event = JSON.parse(message.data); } catch { return; }
    if (event.type === "offline") { setOnline(false); return; }
    apply(event);
    if (event.type === "run_started" || event.type === "run_finished") loadSessions();
    draw();
  };
  socket.onclose = () => {
    setOnline(false);
    setTimeout(connect, retry);
    retry = Math.min(retry * 2, 15000);
  };
}

// The PC sends no notices while the app is on screen.
function tellShown() {
  if (socket && socket.readyState === 1) socket.send(JSON.stringify({ visible: !document.hidden }));
}

function setOnline(value) {
  online = value;
  if (!value) notice("Sem conexão com o PC. Ele está ligado, com a Auréola e o Tailscale abertos?", true);
  draw();
}

// Catch up on what happened while away.
async function refresh() {
  await loadSessions();
  if (current) await openSession(current, false);
  draw();
}

async function loadSessions() {
  try { sessions = (await api("/api/sessions")).sessions || []; drawList(); } catch {}
}

async function openSession(id, scroll = true) {
  try {
    const transcript = await api("/api/transcript/" + encodeURIComponent(id));
    for (const [runId, run] of runs) if (run.session === id) runs.delete(runId);
    for (const event of transcript.events || []) apply(event, true);
    current = id; store.session = id;
  } catch (e) {
    if (String(e.message).includes("not allowed")) return;
    current = null; store.session = null;
  }
  draw(scroll);
}

// ---------- what Aureola does, from its events ----------

function apply(event, old = false) {
  const run = runs.get(event.run_id);
  switch (event.type) {
    case "run_started":
      runs.set(event.run_id, { id: event.run_id, session: event.session_id, text: event.text, client: event.client, steps: [], running: true });
      if (!current && sending) { current = event.session_id; store.session = current; }
      return;
    case "text_delta": {
      if (!run) return;
      const last = run.steps[run.steps.length - 1];
      if (last && last.kind === "text") last.text += event.text; else run.steps.push({ kind: "text", text: event.text });
      run.note = null;
      return;
    }
    case "tool_call_started":
      if (run) run.steps.push({ kind: "tool", call: event.call_id, summary: event.summary || event.tool, state: "running" });
      return;
    case "tool_call_finished": {
      const step = run && run.steps.find((s) => s.kind === "tool" && s.call === event.call_id);
      if (step) step.state = event.ok ? "ok" : "bad";
      return;
    }
    case "approval_requested":
      if (run) run.steps.push({ kind: "approval", id: event.approval_id, summary: event.summary || event.tool, state: "waiting" });
      return;
    case "approval_resolved": {
      const step = run && run.steps.find((s) => s.kind === "approval" && s.id === event.approval_id);
      if (step) step.state = event.approved ? "yes" : "no";
      return;
    }
    case "question_asked":
      if (run) run.steps.push({ kind: "question", id: event.question_id, question: event.question, options: event.options || [], answer: undefined });
      return;
    case "question_answered": {
      const step = run && run.steps.find((s) => s.kind === "question" && s.id === event.question_id);
      if (step) step.answer = event.answer || null;
      return;
    }
    case "gemini_waiting":
      if (run) run.note = "Esperando o Gemini";
      return;
    case "run_finished":
      if (!run) return;
      run.running = false; run.outcome = event.outcome; run.message = event.message;
      for (const step of run.steps) if (step.state === "running") step.state = "ok";
      if (!old && event.outcome === "done" && (speakAll || spokenRuns.has(run.id)) && run.session === current) say(lastText(run));
      return;
  }
}

const lastText = (run) => [...run.steps].reverse().find((s) => s.kind === "text" && s.text.trim())?.text || "";
const shown = () => [...runs.values()].filter((r) => r.session === current);
const running = () => shown().find((r) => r.running);
const waitingApproval = () => { for (const r of shown()) for (const s of r.steps) if (s.kind === "approval" && s.state === "waiting") return s; };
const waitingQuestion = () => { for (const r of shown()) for (const s of r.steps) if (s.kind === "question" && s.answer === undefined && r.running) return s; };

// ---------- drawing ----------

let drawing = false;
function draw(scroll = true) {
  if (drawing) return;
  drawing = true;
  requestAnimationFrame(() => { drawing = false; paint(scroll); });
}

function paint(scroll) {
  const chat = $("chat");
  const nearEnd = chat.scrollHeight - chat.scrollTop - chat.clientHeight < 120;
  const list = shown();
  const busy = running();
  document.body.classList.toggle("offline", !online);
  document.body.classList.toggle("busy", online && !!busy && !waitingApproval());
  document.body.classList.toggle("asking", online && !!(waitingApproval() || waitingQuestion()));
  $("state").textContent = !online ? "Sem conexão com o PC"
    : waitingApproval() ? "Esperando sua permissão"
    : waitingQuestion() ? "Esperando sua resposta"
    : busy ? (busy.note || (busy.steps.some((s) => s.state === "running") ? "Trabalhando no PC" : "Pensando"))
    : "No seu PC";

  if (!list.length) {
    chat.innerHTML = `<div class="empty"><div class="orb"></div><h1>E aí! Bora fazer o quê?</h1>
      <p>O que você pedir aqui a Auréola faz no seu PC.</p>
      <div class="chips">${["Como tá o PC?", "Lembra o que a gente falou ontem?", "Anota uma ideia pra mim"].map((t) => `<button class="chip">${esc(t)}</button>`).join("")}</div></div>`;
    chat.querySelectorAll(".chip").forEach((chip) => chip.onclick = () => { $("text").value = chip.textContent; dictated = false; send(); });
  } else {
    chat.innerHTML = list.map(turn).join("");
    chat.querySelectorAll("[data-approve]").forEach((b) => b.onclick = () => respond(b.dataset.approve, b.dataset.yes === "1"));
    chat.querySelectorAll("[data-question]").forEach((b) => b.onclick = () => reply(b.dataset.question, b.textContent));
  }
  if (scroll && nearEnd) chat.scrollTop = chat.scrollHeight;
  composerState();
}

function turn(run) {
  const you = run.client ? `<div class="step"><span>${esc(run.text)}</span></div>` : `<div class="you"><div>${esc(run.text)}</div></div>`;
  const steps = run.steps.map((step) => {
    switch (step.kind) {
      case "text": return `<div class="text">${md(step.text)}</div>`;
      case "tool": return `<div class="step ${step.state}"><i class="dot"></i><span>${esc(step.summary)}</span></div>`;
      case "approval": {
        if (step.state !== "waiting") return `<div class="step ${step.state === "yes" ? "ok" : "bad"}"><i class="dot"></i><span>${step.state === "yes" ? "Permitido" : "Negado"}: ${esc(step.summary)}</span></div>`;
        return `<div class="card waiting"><div class="title">Posso fazer isto?</div><div class="what">${esc(step.summary)}</div>
          <div class="actions"><button class="pill primary" data-approve="${esc(step.id)}" data-yes="1">Permitir</button><button class="pill" data-approve="${esc(step.id)}" data-yes="0">Negar</button></div></div>`;
      }
      case "question": {
        if (step.answer !== undefined || !run.running) return `<div class="card"><div class="what">${esc(step.question)}</div><div class="result">${step.answer ? "Você: " + esc(step.answer) : "Sem resposta"}</div></div>`;
        return `<div class="card waiting"><div class="title">Pergunta</div><div class="what">${esc(step.question)}</div>
          <div class="actions">${step.options.map((o) => `<button class="pill" data-question="${esc(step.id)}">${esc(o)}</button>`).join("")}</div></div>`;
      }
    }
    return "";
  }).join("");
  const thinking = run.running && !run.steps.some((s) => s.kind === "text") && !run.steps.some((s) => s.state === "running" || s.state === "waiting")
    ? `<div class="thinking">${esc(run.note || "Pensando")}</div>` : "";
  const problem = !run.running && run.outcome && run.outcome !== "done"
    ? `<div class="problem">${esc(run.outcome === "cancelled" ? "Parado." : run.message || "Não deu certo.")}</div>` : "";
  return `<div class="turn">${you}<div class="aureola">${steps}${thinking}${problem}</div></div>`;
}

function drawList() {
  const groups = { Hoje: [], Ontem: [], Antes: [] };
  const today = new Date(); today.setHours(0, 0, 0, 0);
  for (const s of sessions) {
    const at = s.updated_ms || s.started_ms;
    groups[at >= today.getTime() ? "Hoje" : at >= today.getTime() - 864e5 ? "Ontem" : "Antes"].push(s);
  }
  $("list").innerHTML = Object.entries(groups).filter(([, l]) => l.length).map(([name, l]) =>
    `<div class="group">${name}</div>` + l.map((s) =>
      `<button class="item ${s.session_id === current ? "current" : ""} ${s.running ? "running" : ""}" data-id="${esc(s.session_id)}">${esc(s.title || "Conversa")}</button>`).join("")).join("")
    || `<div class="group">Nenhuma conversa ainda</div>`;
  $("list").querySelectorAll("[data-id]").forEach((b) => b.onclick = () => { closeDrawer(); openSession(b.dataset.id); });
}

function composerState() {
  const text = $("text").value.trim();
  const busy = running();
  const question = waitingQuestion();
  const stop = !!busy && !text && !question;
  const send = $("send");
  send.disabled = !online || (!text && !stop);
  send.setAttribute("aria-label", stop ? "Parar" : "Enviar");
  send.innerHTML = stop
    ? `<svg viewBox="0 0 24 24"><rect x="7" y="7" width="10" height="10" rx="2" fill="currentColor"/></svg>`
    : `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round"><path d="M12 19V5M6 11l6-6 6 6"/></svg>`;
  $("text").placeholder = question ? "Responda à Auréola" : "Pergunte ou peça algo";
}

function notice(text, bad = false) {
  const n = $("notice");
  n.hidden = !text; n.textContent = text || ""; n.classList.toggle("bad", bad);
}

// ---------- doing things ----------

async function send() {
  const box = $("text");
  const text = box.value.trim();
  const question = waitingQuestion();
  if (!text) { const busy = running(); if (busy) api("/api/cancel", { run_id: busy.id }).catch((e) => notice(e.message, true)); return; }
  if (question) { box.value = ""; reply(question.id, text); return; }
  if (running()) { notice("A Auréola ainda está trabalhando. Espere ou toque em parar."); return; }
  const spoken = dictated;
  dictated = false; box.value = ""; grow(); sending = true;
  stopVoice();
  try {
    const result = await api("/api/send", { session_id: current, text, spoken });
    if (spoken) spokenRuns.add(result.run_id);
    current = result.session_id; store.session = current;
    if (!runs.has(result.run_id)) runs.set(result.run_id, { id: result.run_id, session: current, text, steps: [], running: true });
  } catch (e) {
    box.value = text;
    notice(e.message, true);
  } finally {
    sending = false;
    draw();
  }
}

function respond(id, yes) { api("/api/approve", { approval_id: id, approve: yes }).catch((e) => notice(e.message, true)); }
function reply(id, answer) { api("/api/answer", { question_id: id, answer }).catch((e) => notice(e.message, true)); }

// ---------- voice ----------

const Recognition = window.SpeechRecognition || window.webkitSpeechRecognition;
let listening = null;

function toggleMic() {
  if (listening) { listening.stop(); return; }
  const box = $("text");
  const before = box.value.trim();
  const rec = new Recognition();
  rec.lang = "pt-BR"; rec.interimResults = true; rec.continuous = false;
  let heard = "";
  rec.onresult = (e) => {
    heard = [...e.results].map((r) => r[0].transcript).join(" ").trim();
    box.value = (before ? before + " " : "") + heard; grow(); composerState();
  };
  rec.onerror = (e) => { if (e.error !== "no-speech" && e.error !== "aborted") notice("O microfone não funcionou: " + e.error, true); };
  rec.onend = () => {
    listening = null; $("mic").classList.remove("on");
    if (heard) { dictated = true; send(); }
  };
  stopVoice();
  listening = rec; $("mic").classList.add("on");
  rec.start();
}

let voicePlayer = null;

// Answers in Gemini's voice, the same as on the PC; the phone's own voice when that fails.
async function say(text) {
  if (!text) return;
  stopVoice();
  document.body.classList.add("speaking");
  try {
    const response = await fetch("/api/speech", {
      method: "POST", headers: { Authorization: "Bearer " + store.token, "Content-Type": "application/json" },
      body: JSON.stringify({ text }),
    });
    if (response.status === 204) { document.body.classList.remove("speaking"); return; }
    if (!response.ok) throw new Error("no Gemini voice");
    const url = URL.createObjectURL(await response.blob());
    const player = new Audio(url);
    voicePlayer = player;
    player.onended = player.onerror = () => { URL.revokeObjectURL(url); if (voicePlayer === player) { voicePlayer = null; document.body.classList.remove("speaking"); } };
    await player.play();
  } catch {
    voicePlayer = null;
    phoneVoice(text);
  }
}

function stopVoice() {
  if (voicePlayer) { voicePlayer.pause(); voicePlayer = null; }
  if ("speechSynthesis" in window) speechSynthesis.cancel();
  document.body.classList.remove("speaking");
}

function phoneVoice(text) {
  if (!("speechSynthesis" in window)) { document.body.classList.remove("speaking"); return; }
  const words = text.replace(/```[\s\S]*?```/g, " ").replace(/`([^`]*)`/g, "$1").replace(/\[([^\]]+)\]\([^)]+\)/g, "$1")
    .replace(/https?:\/\/\S+/g, "").replace(/[*_#>|]/g, "").replace(/\p{Extended_Pictographic}/gu, "").slice(0, 1500);
  const speech = new SpeechSynthesisUtterance(words);
  speech.lang = "pt-BR";
  const voice = speechSynthesis.getVoices().find((v) => v.lang.replace("_", "-").startsWith("pt-BR"));
  if (voice) speech.voice = voice;
  speech.onend = speech.onerror = () => document.body.classList.remove("speaking");
  speechSynthesis.cancel();
  speechSynthesis.speak(speech);
}

// ---------- text ----------

function esc(text) {
  return String(text ?? "").replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c]));
}

// Enough Markdown for Aureola's answers; everything is escaped first.
function md(source) {
  const blocks = [];
  let text = esc(source).replace(/```[^\n]*\n?([\s\S]*?)```/g, (_, code) => { blocks.push(code); return `\u0000${blocks.length - 1}\u0000`; });
  const inline = (s) => s
    .replace(/`([^`]+)`/g, "<code>$1</code>")
    .replace(/\*\*([^*]+)\*\*/g, "<strong>$1</strong>")
    .replace(/(^|[\s(])\*([^*\s][^*]*)\*/g, "$1<em>$2</em>")
    .replace(/\[([^\]]+)\]\((https?:\/\/[^\s)]+)\)/g, '<a href="$2" target="_blank" rel="noopener">$1</a>')
    .replace(/(^|\s)(https?:\/\/[^\s<]+)/g, '$1<a href="$2" target="_blank" rel="noopener">$2</a>');
  const out = [];
  let list = null;
  for (const line of text.split("\n")) {
    const item = line.match(/^\s*(?:[-*•]|(\d+)[.)])\s+(.*)$/);
    if (item) {
      const kind = item[1] ? "ol" : "ul";
      if (!list || list.kind !== kind) { if (list) out.push(`</${list.kind}>`); list = { kind }; out.push(`<${kind}>`); }
      out.push(`<li>${inline(item[2])}</li>`);
      continue;
    }
    if (list) { out.push(`</${list.kind}>`); list = null; }
    const block = line.match(/^\u0000(\d+)\u0000$/);
    if (block) out.push(`<pre><code>${blocks[+block[1]]}</code></pre>`);
    else if (/^#{1,6}\s/.test(line)) out.push(`<h3>${inline(line.replace(/^#+\s/, ""))}</h3>`);
    else if (line.trim()) out.push(`<p>${inline(line)}</p>`);
  }
  if (list) out.push(`</${list.kind}>`);
  return out.join("").replace(/\u0000(\d+)\u0000/g, (_, i) => `<code>${blocks[+i]}</code>`);
}

// ---------- screens ----------

function showPair(message) {
  if (socket) { socket.onclose = null; socket.close(); socket = null; }
  for (const id of ["top", "chat", "bottom"]) $(id).hidden = true;
  $("pair").hidden = false;
  document.body.classList.remove("offline");
  if (message) $("pair-text").textContent = message;
  $("pair-name").value = $("pair-name").value || guessName();
}

function showChat() {
  $("pair").hidden = true;
  for (const id of ["top", "chat", "bottom"]) $(id).hidden = false;
  $("mic").hidden = !Recognition;
  connect();
  notifyState();
  draw();
}

function guessName() {
  const ua = navigator.userAgent;
  const model = ua.match(/Android [\d.]+; ([^;)]+)/);
  if (model && !/^K$/.test(model[1])) return model[1].replace(/ Build.*/, "").trim();
  if (/iPhone/.test(ua)) return "iPhone";
  return "Celular";
}

async function askToPair() {
  const button = $("pair-ask");
  button.disabled = true;
  try {
    const response = await fetch("/api/pair", { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ name: $("pair-name").value }) });
    const data = await response.json();
    if (!response.ok) throw new Error(data.error || "O PC recusou");
    $("pair-text").textContent = "Agora, no PC, clique em “Liberar” na janela da Auréola.";
    document.body.classList.add("busy");
    for (;;) {
      await new Promise((r) => setTimeout(r, 1500));
      const answer = await (await fetch("/api/pair/" + data.id)).json();
      if (answer.status === "allowed") { store.token = answer.token; document.body.classList.remove("busy"); showChat(); return; }
      if (answer.status === "refused") throw new Error("O acesso foi recusado no PC.");
    }
  } catch (e) {
    document.body.classList.remove("busy");
    $("pair-text").textContent = e.message.includes("fetch") ? "Não achei o PC. A Auréola está aberto lá?" : e.message;
  } finally {
    button.disabled = false;
  }
}

// ---------- notices ----------

const canNotify = "serviceWorker" in navigator && "PushManager" in window && "Notification" in window;

function key(text) {
  const raw = atob(text.replace(/-/g, "+").replace(/_/g, "/") + "=".repeat((4 - text.length % 4) % 4));
  return Uint8Array.from(raw, (c) => c.charCodeAt(0));
}

async function notifyState() {
  if (!canNotify) return;
  $("notify").hidden = false;
  try {
    const reg = await navigator.serviceWorker.ready;
    const sub = await reg.pushManager.getSubscription();
    const on = !!sub && Notification.permission === "granted";
    $("notify").setAttribute("aria-checked", String(on));
    // The PC may have lost it (this phone let in again): tell it again.
    if (on) api("/api/push", { subscription: sub.toJSON() }).catch(() => {});
  } catch {}
}

async function toggleNotify() {
  const button = $("notify");
  button.disabled = true;
  try {
    const reg = await navigator.serviceWorker.ready;
    const old = await reg.pushManager.getSubscription();
    if (button.getAttribute("aria-checked") === "true") {
      await api("/api/push", { subscription: null });
      if (old) await old.unsubscribe();
      button.setAttribute("aria-checked", "false");
      return;
    }
    const permission = await Notification.requestPermission();
    if (permission !== "granted") {
      notice("Os avisos estão bloqueados. Libere as notificações da Auréola nas configurações do celular.", true);
      return;
    }
    const { key: pcKey } = await api("/api/push/key");
    const sub = old || await reg.pushManager.subscribe({ userVisibleOnly: true, applicationServerKey: key(pcKey) });
    await api("/api/push", { subscription: sub.toJSON() });
    button.setAttribute("aria-checked", "true");
    notice("Avisos ligados: a Auréola te avisa quando responder ou precisar de você.");
    setTimeout(() => notice(null), 4000);
  } catch (e) {
    if (!String(e.message).includes("not allowed")) notice("Não deu para ligar os avisos: " + e.message, true);
  } finally {
    button.disabled = false;
  }
}

// A notice tapped: its conversation.
function openFromLink(href) {
  const id = new URL(href, location.href).searchParams.get("s");
  if (id) { closeDrawer(); openSession(id); }
}

function openDrawer() { $("drawer").hidden = false; loadSessions(); drawList(); }
function closeDrawer() { $("drawer").hidden = true; }

function grow() {
  const box = $("text");
  box.style.height = "auto";
  box.style.height = Math.min(box.scrollHeight, 140) + "px";
}

// ---------- start ----------

$("pair-ask").onclick = askToPair;
$("menu").onclick = openDrawer;
$("shade").onclick = closeDrawer;
$("new").onclick = $("drawer-new").onclick = () => { closeDrawer(); current = null; store.session = null; draw(); $("text").focus(); };
$("send").onclick = send;
$("mic").onclick = toggleMic;
$("text").oninput = () => { dictated = false; grow(); composerState(); };
$("text").onkeydown = (e) => { if (e.key === "Enter" && !e.shiftKey && !e.isComposing) { e.preventDefault(); send(); } };
$("speak").setAttribute("aria-checked", String(speakAll));
$("speak").onclick = () => { speakAll = !speakAll; localStorage.setItem("aureola.speak", speakAll ? "1" : "0"); $("speak").setAttribute("aria-checked", String(speakAll)); };
document.addEventListener("visibilitychange", () => { tellShown(); if (!document.hidden && store.token && !$("top").hidden) { connect(); refresh(); } });
$("notify").onclick = toggleNotify;
// Inside the Android app (2.0 or newer): its own screen for what Aureola may do on the phone.
{
  const params = new URLSearchParams(location.search);
  if (params.has("app")) localStorage.setItem("aureola.app", params.get("app"));
  if (params.has("oldapp")) setTimeout(() => notice("Este app ainda não atualiza sozinho: instale uma vez o arquivo Aureola.apk que a Auréola te mandou. Depois, é só tocar em Atualizar.", true), 800);
  if (params.has("app") || params.has("noapp") || params.has("oldapp")) history.replaceState(null, "", "/" + (params.has("s") ? "?s=" + params.get("s") : ""));
  if (params.has("noapp")) { localStorage.removeItem("aureola.app"); setTimeout(() => notice("Para o controle do celular, instale o app Auréola que a Auréola te mandou.", true), 800); }
  if (Number(localStorage.getItem("aureola.app")) >= 2) {
    $("control").hidden = false;
    // Never the Play Store: without the app, back here with a note.
    const back = encodeURIComponent(location.origin + "/?noapp=1");
    $("control").onclick = () => { location.href = `intent://setup#Intent;scheme=aureola;package=dev.aureola.app;S.browser_fallback_url=${back};end`; };
  }
  // A newer app waiting on the PC: "Atualizar o app" installs it and opens Aureola again.
  const installed = Number(localStorage.getItem("aureola.app") || 0);
  if (installed >= 2 && store.token) {
    api("/api/app").then((about) => {
      if (Number(about.version_code) <= installed) return;
      $("update").hidden = false;
      $("update").textContent = `Atualizar o app (${about.version_name})`;
      $("menu")?.classList.add("dot");
      const back = encodeURIComponent(location.origin + "/?oldapp=1");
      $("update").onclick = () => { location.href = `intent://update#Intent;scheme=aureola;package=dev.aureola.app;S.browser_fallback_url=${back};end`; };
    }).catch(() => {});
  }
}
if ("serviceWorker" in navigator) {
  navigator.serviceWorker.register("/sw.js").catch(() => {});
  navigator.serviceWorker.addEventListener("message", (e) => { if (e.data && e.data.open) openFromLink(e.data.open); });
}
{
  // Opened from a notice: that conversation.
  const linked = new URLSearchParams(location.search).get("s");
  if (linked) { current = linked; store.session = linked; history.replaceState(null, "", "/"); }
}

(async () => {
  if (!store.token) return showPair();
  try {
    const response = await fetch("/api/me", { headers: { Authorization: "Bearer " + store.token } });
    if (response.status === 401) { store.token = null; return showPair(); }
  } catch {}
  showChat();
})();
