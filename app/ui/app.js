"use strict";

const invoke = (cmd, args) => window.__TAURI__.core.invoke(cmd, args);
const $ = (id) => document.getElementById(id);

const S = {
  status: null,
  query: "in:inbox",
  results: [],
  highlight: [],
  sel: -1,
  openId: null,
  lastCount: -1,
  seq: 0,
  gPending: false,
  loginAttempt: 0,
  signingIn: false,
};

// ---------- pomocné funkce ----------

function fold(s) {
  return (s || "").normalize("NFD").replace(/[̀-ͯ]/g, "").toLowerCase();
}

function esc(s) {
  return (s || "").replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c]));
}

function hl(text, terms) {
  if (!terms || !terms.length) return esc(text);
  return (text || "")
    .split(/([\p{L}\p{N}]+)/u)
    .map((part) => {
      if (!/^[\p{L}\p{N}]+$/u.test(part)) return esc(part);
      const f = fold(part);
      const hit = terms.some((t) => f === t || (t.length >= 3 && f.startsWith(t)));
      return hit ? `<mark>${esc(part)}</mark>` : esc(part);
    })
    .join("");
}

function fmtDate(ts) {
  const d = new Date(ts * 1000);
  const n = new Date();
  if (d.toDateString() === n.toDateString()) {
    return d.toLocaleTimeString("cs-CZ", { hour: "2-digit", minute: "2-digit" });
  }
  if (d.getFullYear() === n.getFullYear()) return `${d.getDate()}. ${d.getMonth() + 1}.`;
  return `${d.getDate()}. ${d.getMonth() + 1}. ${d.getFullYear()}`;
}

function fmtFull(ts) {
  return new Date(ts * 1000).toLocaleString("cs-CZ", {
    weekday: "long", day: "numeric", month: "numeric", year: "numeric", hour: "2-digit", minute: "2-digit",
  });
}

function fmtNum(n) {
  return (n || 0).toLocaleString("cs-CZ");
}

// 1 zpráva, 2–4 zprávy, 5 a více zpráv
function plural(n, forms) {
  const f = n === 1 ? forms[0] : n >= 2 && n <= 4 ? forms[1] : forms[2];
  return `${fmtNum(n)} ${f}`;
}

function quoteValue(v) {
  return /[\s"()]/.test(v) ? `"${v.replace(/"/g, "")}"` : v;
}

function person(a) {
  if (!a) return "";
  return a.name && a.addr ? `${a.name} <${a.addr}>` : a.name || a.addr || "";
}

// ---------- stav a synchronizace ----------

async function refreshStatus() {
  try {
    S.status = await invoke("status");
  } catch (e) {
    S.status = null;
  }
  renderSync();
  return S.status;
}

function canOutlook() {
  const s = S.status;
  return !!(s && s.outlook_available && s.connected && !s.demo);
}

function renderSync() {
  const el = $("syncBtn");
  const s = S.status;
  el.classList.remove("run", "err");
  $("composeBtn").classList.toggle("hidden", !canOutlook());
  if (!s) { el.textContent = ""; return; }
  if (s.demo) { el.textContent = "Ukázková schránka"; return; }
  const p = s.progress || {};
  if (p.running) {
    el.classList.add("run");
    const where = p.folder ? ` – ${p.folder}` : "";
    const fd = p.folders_total ? ` (${p.folders_done}/${p.folders_total})` : "";
    el.textContent = `${p.phase}${where}${fd}, uloženo ${fmtNum(p.messages_saved)}`;
  } else if (p.error) {
    el.classList.add("err");
    el.textContent = "Synchronizace selhala – podrobnosti";
    el.title = `${p.error}\n(klikněte pro diagnostiku)`;
  } else if (p.last_sync) {
    el.textContent = `Aktualizováno ${fmtDate(p.last_sync)} · ${plural(s.message_count, ["zpráva", "zprávy", "zpráv"])}`;
    el.title = "Synchronizovat teď";
  } else {
    el.textContent = s.connected ? "Připraveno k synchronizaci" : "";
  }
}

async function syncNow() {
  const s = S.status;
  if (!s || s.demo) return;
  if (s.progress && s.progress.error && !s.progress.running) {
    alertInList(`Chyba synchronizace: ${s.progress.error}`);
  }
  try {
    await invoke("start_sync");
  } catch (e) {
    alertInList(String(e));
  }
  refreshStatus();
}

function alertInList(text) {
  $("listhead").innerHTML = `<span class="warn">${esc(text)}</span>`;
}

// ---------- boční panel ----------

const FIXED = [
  ["Doručená pošta", "in:inbox"],
  ["S příznakem", "is:starred"],
  ["Odeslaná pošta", "in:sent"],
  ["Archiv", "in:archive"],
  ["Všechna pošta", ""],
  ["Koš", "in:trash"],
  ["Nevyžádaná", "in:spam"],
];

async function renderSide() {
  let folders = [];
  let labels = [];
  try {
    folders = await invoke("folders");
    labels = await invoke("labels");
  } catch (e) {
    /* schránka ještě není otevřená */
  }
  const unreadInbox = folders.filter((f) => f.well_known === "inbox").reduce((a, f) => a + f.unread, 0);
  let html = "";
  for (const [name, q] of FIXED) {
    const n = q === "in:inbox" && unreadInbox ? `<span class="n">${unreadInbox}</span>` : "";
    html += `<div class="nav" data-q="${esc(q)}"><span>${esc(name)}</span>${n}</div>`;
  }
  const other = folders.filter((f) => !f.well_known);
  if (other.length) {
    // strom složek: doplnit chybějící nadřazené úrovně (např. název archivu PST)
    const wkPaths = new Set(folders.filter((f) => f.well_known).map((f) => f.path));
    const nodes = new Map(other.map((f) => [f.path, f]));
    for (const f of other) {
      const parts = f.path.split("/");
      for (let i = 1; i < parts.length; i++) {
        const p = parts.slice(0, i).join("/");
        if (!nodes.has(p) && !wkPaths.has(p)) nodes.set(p, { name: parts[i - 1], path: p, unread: 0 });
      }
    }
    const list = [...nodes.values()].sort((a, b) => (fold(a.path) < fold(b.path) ? -1 : 1));
    html += `<h4>Složky</h4>`;
    for (const f of list) {
      const parts = f.path.split("/");
      let depth = 0;
      for (let i = 1; i < parts.length; i++) if (nodes.has(parts.slice(0, i).join("/"))) depth++;
      const n = f.unread ? `<span class="n">${f.unread}</span>` : "";
      html += `<div class="nav" style="padding-left:${10 + depth * 12}px" data-q="${esc("in:" + quoteValue(f.path))}" title="${esc(f.path)}"><span>${esc(f.name)}</span>${n}</div>`;
    }
  }
  if (labels.length) {
    // strom štítků: doplnit nadřazené úrovně („Klienti“ pro „Klienti/Novák“)
    const byName = new Map(labels.map((l) => [l.name, l]));
    for (const l of labels) {
      const parts = l.name.split("/");
      for (let i = 1; i < parts.length; i++) {
        const p = parts.slice(0, i).join("/");
        if (!byName.has(p)) byName.set(p, { name: p, count: 0, unread: 0, virtual: true });
      }
    }
    const tree = [...byName.values()].sort((a, b) => {
      const pa = fold(a.name).split("/"), pb = fold(b.name).split("/");
      for (let i = 0; i < Math.min(pa.length, pb.length); i++) {
        if (pa[i] !== pb[i]) return pa[i] < pb[i] ? -1 : 1;
      }
      return pa.length - pb.length;
    });
    html += `<h4>Štítky</h4>`;
    for (const l of tree) {
      const depth = (l.name.match(/\//g) || []).length;
      const short = l.name.split("/").pop();
      const n = l.virtual ? "" : l.unread ? `<span class="n">${l.unread}</span>` : `<span class="n">${l.count}</span>`;
      html += `<div class="nav" style="padding-left:${10 + depth * 14}px" data-q="${esc("label:" + quoteValue(l.name))}" title="${esc(l.name)}"><span><i class="dot"></i>${esc(short)}</span>${n}</div>`;
    }
  }
  $("side").innerHTML = html;
  markActiveNav();
}

function markActiveNav() {
  for (const el of document.querySelectorAll(".nav")) {
    el.classList.toggle("active", el.dataset.q === S.query);
  }
}

$("side").addEventListener("click", (e) => {
  const el = e.target.closest(".nav");
  if (!el) return;
  S.query = el.dataset.q;
  $("q").value = S.query;
  runSearch(S.query, false);
});

// ---------- hledání a seznam ----------

let typingTimer = null;

async function runSearch(q, live, keepId) {
  const my = ++S.seq;
  S.query = q;
  markActiveNav();
  let r;
  try {
    r = await invoke("search", { q, opts: { limit: 300, live: !!live, group_conversations: true } });
  } catch (e) {
    if (my === S.seq) alertInList(String(e));
    return;
  }
  if (my !== S.seq) return;
  S.results = r.hits;
  S.highlight = r.highlight;
  const keep = keepId != null ? r.hits.findIndex((h) => h.id === keepId) : -1;
  S.sel = keep >= 0 ? keep : r.hits.length ? 0 : -1;
  const warn = r.warnings.length ? ` · <span class="warn">${esc(r.warnings.join("; "))}</span>` : "";
  const convs = r.hits.length < r.total ? `${plural(r.hits.length, ["konverzace", "konverzace", "konverzací"])} · ` : "";
  const label = `${convs}${plural(r.total, ["zpráva", "zprávy", "zpráv"])} · ${r.took_ms} ms`;
  $("listhead").innerHTML = label + warn;
  renderRows();
}

function renderRows() {
  const rows = S.results.map((h, i) => {
    const who = h.well_known === "sentitems" ? `Komu: ${h.to_first}` : h.from_name || h.from_addr;
    const chips = h.categories.map((c) => `<span class="chip">${esc(c.split("/").pop())}</span>`).join("");
    const folder = h.well_known && h.well_known !== "inbox" ? `<span class="chip folder">${esc(h.folder)}</span>` : "";
    const count = h.thread_count > 1 ? `<span class="count">${h.thread_count}</span>` : "";
    const att = h.has_att ? `<span class="att"> 📎</span>` : "";
    return `<div class="row ${h.is_read ? "" : "unread"} ${i === S.sel ? "sel" : ""}" data-i="${i}">
      <span class="star ${h.flagged ? "on" : ""}">★</span>
      <span class="who">${esc(who)}${count}</span>
      <span class="date">${fmtDate(h.received)}${att}</span>
      <span class="line2">${folder}${chips}<span class="subj">${hl(h.subject || "(bez předmětu)", S.highlight)}</span> <span class="snip">– ${hl(h.snippet, S.highlight)}</span></span>
    </div>`;
  });
  $("rows").innerHTML = rows.join("") || `<div class="empty muted" style="padding:30px;text-align:center">Nic nenalezeno.</div>`;
}

function select(i, open) {
  if (!S.results.length) return;
  S.sel = Math.max(0, Math.min(S.results.length - 1, i));
  for (const el of document.querySelectorAll(".row")) {
    el.classList.toggle("sel", Number(el.dataset.i) === S.sel);
  }
  const el = document.querySelector(`.row[data-i="${S.sel}"]`);
  if (el) el.scrollIntoView({ block: "nearest" });
  if (open) openMessage(S.results[S.sel].id);
}

$("rows").addEventListener("click", (e) => {
  const el = e.target.closest(".row");
  if (el) select(Number(el.dataset.i), true);
});

$("q").addEventListener("input", () => {
  clearTimeout(typingTimer);
  typingTimer = setTimeout(() => runSearch($("q").value, true), 160);
});

// ---------- čtení zprávy ----------

async function openMessage(id) {
  S.openId = id;
  let m;
  try {
    m = await invoke("message", { id });
  } catch (e) {
    $("reader").innerHTML = `<div class="note">${esc(String(e))}</div>`;
    return;
  }
  if (S.openId !== id) return;
  const meta = [
    ["Od", person(m.from)],
    ["Komu", m.to.map(person).join(", ")],
    m.cc.length ? ["Kopie", m.cc.map(person).join(", ")] : null,
    ["Datum", fmtFull(m.received)],
    ["Složka", m.folder],
  ].filter(Boolean);
  const chips = m.categories.map((c) => `<span class="chip">${esc(c)}</span>`).join("");
  const atts = m.attachments.length
    ? `<div class="msg-atts">${m.attachments.map((a) => `<span>📎 ${esc(a.name)}</span>`).join("")}</div>`
    : m.has_att ? `<div class="msg-atts"><span class="muted">Příloha (název se načte při synchronizaci)</span></div>` : "";
  const acts = [];
  if (m.source !== "demo" && canOutlook()) {
    acts.push(`<button data-act="reply" class="primary">Odpovědět</button>`);
    acts.push(`<button data-act="replyAll">Odpovědět všem</button>`);
    acts.push(`<button data-act="forward">Přeposlat</button>`);
    acts.push(`<button data-act="open">Otevřít v Outlooku</button>`);
  } else if (m.source !== "demo" && m.web_link) {
    acts.push(`<button data-act="open">Otevřít v Outlooku na webu</button>`);
  }
  if (m.source !== "demo") acts.push(`<button id="htmlBtn">Původní podoba</button>`);
  acts.push(`<button id="threadBtn">Celá konverzace</button>`);
  $("reader").innerHTML = `
    <div class="msg-head">
      <h1>${hl(m.subject || "(bez předmětu)", S.highlight)}</h1>
      <div>${chips}</div>
      <div class="msg-meta">${meta.map(([k, v]) => `<span class="k">${k}</span><span>${esc(v)}</span>`).join("")}</div>
    </div>
    <div class="msg-actions">${acts.join("")}</div>
    <div id="actMsg"></div>
    ${atts}
    <div id="msgBody" class="msg-body">${hl(m.body, S.highlight)}</div>`;
  const hb = $("htmlBtn");
  if (hb) hb.onclick = () => showHtml(m.id);
  for (const b of document.querySelectorAll(".msg-actions [data-act]")) {
    b.onclick = () => outlookAction(m.id, b.dataset.act);
  }
  $("threadBtn").onclick = () => showThread(m.id);
}

function actNote(text, isErr) {
  const el = $("actMsg");
  if (!el) { if (text) alertInList(text); return; }
  el.innerHTML = text ? `<div class="note ${isErr ? "err" : ""}">${esc(text)}</div>` : "";
}

async function outlookAction(id, action) {
  if (id == null) return;
  const labels = { open: "Otevírám zprávu v Outlooku…", reply: "Otevírám odpověď v Outlooku…", replyAll: "Otevírám odpověď všem v Outlooku…", forward: "Otevírám přeposlání v Outlooku…" };
  actNote(labels[action] || "");
  try {
    const note = await invoke("outlook_action", { id, action });
    actNote(note || "");
  } catch (e) {
    actNote(String(e), true);
  }
}

async function composeNew() {
  if (!canOutlook()) return;
  try {
    await invoke("outlook_new_message");
  } catch (e) {
    alertInList(String(e));
  }
}

async function showHtml(id) {
  const body = $("msgBody");
  body.innerHTML = `<span class="muted">Načítám původní podobu…</span>`;
  let html;
  try {
    html = await invoke("message_html", { id });
  } catch (e) {
    body.innerHTML = `<div class="note">${esc(String(e))}</div>`;
    return;
  }
  const doc = `<!doctype html><meta charset="utf-8"><style>body{font-family:"Segoe UI",sans-serif;font-size:14px;color:#1d2430;margin:16px;word-wrap:break-word}img{max-width:100%}</style>${html}`;
  const frame = document.createElement("iframe");
  frame.className = "html-frame";
  frame.setAttribute("sandbox", "");
  frame.setAttribute("referrerpolicy", "no-referrer");
  frame.srcdoc = doc;
  body.classList.remove("msg-body");
  body.innerHTML = `<div class="note">Obrázky z internetu a skripty jsou blokované; odkazy otevřete v Outlooku.</div>`;
  body.appendChild(frame);
}

async function showThread(id) {
  let items;
  try {
    items = await invoke("thread", { id });
  } catch (e) {
    alertInList(String(e));
    return;
  }
  $("reader").innerHTML =
    `<div class="msg-head"><h1>Konverzace (${items.length})</h1></div>` +
    items
      .map((h) => `<div class="thread-item" data-id="${h.id}"><span class="who">${esc(h.from_name || h.from_addr)}</span>
        <span class="muted"> · ${fmtFull(h.received)}</span><div class="muted">${esc(h.snippet)}</div></div>`)
      .join("");
  for (const el of document.querySelectorAll(".thread-item")) {
    el.onclick = () => openMessage(Number(el.dataset.id));
  }
}

// ---------- klávesnice ----------

document.addEventListener("keydown", (e) => {
  const overlayOpen = ["setup", "help", "diag"].some((id) => !$(id).classList.contains("hidden"));
  if (overlayOpen) {
    if (e.key === "Escape") {
      if (!$("diag").classList.contains("hidden")) { $("diag").classList.add("hidden"); return; }
      $("help").classList.add("hidden");
      if (S.status && S.status.connected) $("setup").classList.add("hidden");
    }
    return;
  }
  if (e.target.tagName === "INPUT") {
    if (e.key === "Escape") e.target.blur();
    if (e.key === "Enter") {
      e.preventDefault();
      clearTimeout(typingTimer);
      runSearch($("q").value, false);
      e.target.blur();
    }
    if (e.key === "ArrowDown") {
      e.preventDefault();
      e.target.blur();
      select(0, false);
    }
    return;
  }
  if (e.ctrlKey || e.metaKey || e.altKey) return;
  const openId = S.openId != null ? S.openId : S.sel >= 0 && S.results[S.sel] ? S.results[S.sel].id : null;
  if (S.gPending) {
    S.gPending = false;
    const map = { i: "in:inbox", s: "is:starred", t: "in:sent", a: "" };
    if (e.key in map) {
      S.query = map[e.key];
      $("q").value = S.query;
      runSearch(S.query, false);
    }
    return;
  }
  switch (e.key) {
    case "/": e.preventDefault(); $("q").focus(); $("q").select(); break;
    case "j": select(S.sel + 1, true); break;
    case "k": select(S.sel - 1, true); break;
    case "Enter": case "o": if (S.sel >= 0) openMessage(S.results[S.sel].id); break;
    case "u": $("reader").innerHTML = `<div class="empty">Vyberte zprávu (klávesy j / k, Enter).</div>`; S.openId = null; break;
    case "?": $("help").classList.remove("hidden"); break;
    case "r": if (canOutlook()) outlookAction(openId, "reply"); break;
    case "a": if (canOutlook()) outlookAction(openId, "replyAll"); break;
    case "f": if (canOutlook()) outlookAction(openId, "forward"); break;
    case "c": composeNew(); break;
    case "O": outlookAction(openId, "open"); break;
    case "g": S.gPending = true; setTimeout(() => (S.gPending = false), 1200); break;
    case "Escape": $("q").value = ""; runSearch("in:inbox", false); break;
  }
});

// ---------- nastavení a přihlášení ----------

function setupMsg(text, isErr) {
  const el = $("setupMsg");
  el.textContent = text || "";
  el.classList.toggle("err", !!isErr);
}

function showSetup(message, isErr) {
  const s = S.status || {};
  $("tenantId").value = s.tenant_id || "";
  $("clientId").value = s.client_id || "";
  $("choiceOutlook").classList.toggle("hidden", !s.outlook_available);
  $("choiceOutlook").classList.toggle("current", s.connected && s.source === "outlook");
  $("choiceM365").classList.toggle("current", s.connected && s.source === "m365");
  $("useOutlookBtn").textContent = s.connected && s.source === "outlook" ? "Znovu připojit Outlook" : "Připojit Outlook";
  $("leaveDemoBtn").classList.toggle("hidden", !s.demo);
  $("demoBtn").classList.toggle("hidden", !!s.demo);
  const out = s.connected && !s.demo && (s.source === "outlook" || s.signed_in);
  $("signOutBtn").classList.toggle("hidden", !out);
  $("signOutBtn").textContent = s.source === "outlook" ? "Odpojit Outlook" : "Odhlásit se";
  $("wipeBtn").classList.toggle("hidden", !(s.message_count > 0 && !s.demo) && !s.db_error);
  $("closeSetupBtn").classList.toggle("hidden", !s.connected);
  $("accountInfo").textContent = s.account && s.connected ? `Připojeno: ${s.account}` : "";
  setupMsg(message || (s.db_error ? `Místní data nelze otevřít: ${s.db_error}` : ""), isErr || !!s.db_error);
  $("setup").classList.remove("hidden");
}

async function afterLogin() {
  $("setup").classList.add("hidden");
  await refreshStatus();
  await renderSide();
  $("q").value = "in:inbox";
  await runSearch("in:inbox", false);
}

function setSigningIn(on) {
  S.signingIn = on;
  $("signInBtn").textContent = on ? "Zrušit přihlášení" : "Uložit a přihlásit se";
  $("demoBtn").disabled = on;
}

$("signInBtn").onclick = async () => {
  if (S.signingIn) {
    await invoke("cancel_sign_in").catch(() => {});
    return;
  }
  setupMsg("");
  try {
    await invoke("save_config", { tenantId: $("tenantId").value, clientId: $("clientId").value });
  } catch (e) {
    setupMsg(String(e), true);
    return;
  }
  const attempt = ++S.loginAttempt;
  setSigningIn(true);
  setupMsg("Dokončete přihlášení v okně prohlížeče, které se právě otevřelo. Poté se sem vraťte.");
  let failure = null;
  try {
    await invoke("sign_in");
  } catch (e) {
    failure = String(e);
  }
  if (attempt !== S.loginAttempt) return; // mezitím začalo jiné přihlášení
  setSigningIn(false);
  if (failure) {
    setupMsg(failure, true);
    return;
  }
  await afterLogin();
  syncNow();
};

$("useOutlookBtn").onclick = async () => {
  const btn = $("useOutlookBtn");
  btn.disabled = true;
  setupMsg("Připojuji se k Outlooku… Pokud se Outlook teprve spouští, může to chvíli trvat.");
  try {
    await invoke("use_outlook");
  } catch (e) {
    btn.disabled = false;
    setupMsg(String(e), true);
    return;
  }
  btn.disabled = false;
  await afterLogin();
  syncNow();
};

$("demoBtn").onclick = async () => {
  try {
    await invoke("use_demo");
  } catch (e) {
    setupMsg(String(e), true);
    return;
  }
  await afterLogin();
};

$("leaveDemoBtn").onclick = async () => {
  await invoke("leave_demo").catch(() => {});
  await refreshStatus();
  if (S.status.connected) await afterLogin();
  else showSetup();
};

$("signOutBtn").onclick = async () => {
  const wasOutlook = S.status && S.status.source === "outlook";
  await invoke("sign_out").catch(() => {});
  await refreshStatus();
  showSetup(wasOutlook ? "Outlook je odpojený. Místní data zůstala uložena (šifrovaně)." : "Odhlášeno. Místní data zůstala uložena (šifrovaně).");
};

let wipeArmed = false;
$("wipeBtn").onclick = async () => {
  if (!wipeArmed) {
    wipeArmed = true;
    $("wipeBtn").textContent = "Opravdu smazat? Klikněte znovu";
    setTimeout(() => { wipeArmed = false; $("wipeBtn").textContent = "Smazat místní data"; }, 5000);
    return;
  }
  wipeArmed = false;
  $("wipeBtn").textContent = "Smazat místní data";
  try {
    await invoke("wipe_local_data");
  } catch (e) {
    setupMsg(String(e), true);
    return;
  }
  await refreshStatus();
  $("rows").innerHTML = "";
  $("side").innerHTML = "";
  $("reader").innerHTML = "";
  showSetup("Místní data byla smazána. Pošta v Outlooku a v Microsoft 365 zůstala beze změny.");
};

$("closeSetupBtn").onclick = () => $("setup").classList.add("hidden");

async function openDiag() {
  $("diag").classList.remove("hidden");
  $("diagMsg").textContent = "";
  $("diagText").value = "Načítám…";
  try {
    $("diagText").value = await invoke("diagnostics");
  } catch (e) {
    $("diagText").value = String(e);
  }
}

$("diagBtn").onclick = () => openDiag();
$("refreshDiagBtn").onclick = () => openDiag();
$("closeDiagBtn").onclick = () => $("diag").classList.add("hidden");
$("copyDiagBtn").onclick = async () => {
  const t = $("diagText");
  let ok = false;
  try {
    await navigator.clipboard.writeText(t.value);
    ok = true;
  } catch (e) {
    t.focus();
    t.select();
    ok = document.execCommand("copy");
  }
  $("diagMsg").textContent = ok ? "Zkopírováno do schránky." : "Kopírování se nezdařilo – označte text a stiskněte Ctrl+C.";
};
$("composeBtn").onclick = () => composeNew();
$("settingsBtn").onclick = async () => { await refreshStatus(); showSetup(); };
$("helpBtn").onclick = () => $("help").classList.remove("hidden");
$("closeHelpBtn").onclick = () => $("help").classList.add("hidden");
$("syncBtn").onclick = () => {
  const p = S.status && S.status.progress;
  if (p && p.error && !p.running) openDiag();
  else syncNow();
};

// ---------- start a pravidelná obnova ----------

let lastAutoSync = 0;

async function tick() {
  const s = await refreshStatus();
  if (!s) return;
  const running = s.progress && s.progress.running;
  if (S.lastCount !== s.message_count) {
    const first = S.lastCount < 0;
    S.lastCount = s.message_count;
    if (!first && document.activeElement !== $("q")) {
      const keep = S.sel >= 0 && S.results[S.sel] ? S.results[S.sel].id : null;
      renderSide();
      runSearch(S.query, false, keep);
    }
  }
  const now = Date.now();
  if (s.connected && !s.demo && !running && now - lastAutoSync > 3 * 60 * 1000) {
    lastAutoSync = now;
    invoke("start_sync").catch(() => {});
  }
  setTimeout(tick, running ? 1000 : 10000);
}

async function boot() {
  const s = await refreshStatus();
  if (!s || s.db_error || !s.connected) {
    showSetup();
  } else {
    await renderSide();
    $("q").value = "in:inbox";
    await runSearch("in:inbox", false);
    if (!s.demo) {
      lastAutoSync = Date.now();
      invoke("start_sync").catch(() => {});
    }
  }
  setTimeout(tick, 1000);
}

boot();
