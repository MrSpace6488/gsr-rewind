// Rewind frontend — vanilla JS, talks to the Rust backend through Tauri.
'use strict';

const T = window.__TAURI__;
const invoke = T.core.invoke;
const listen = T.event.listen;
let mediaBase = '';
// Files are served by Rewind's loopback media server (proper HTTP range streaming).
const fileSrc = (p) => mediaBase + '/f' + p.split('/').map(encodeURIComponent).join('/');

const $ = (s, el = document) => el.querySelector(s);
const $$ = (s, el = document) => [...el.querySelectorAll(s)];
const esc = (s) => String(s ?? '').replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));

// ------------------------------------------------------------------ formatting
function fmtTime(t, dec = 1) {
  if (!isFinite(t) || t < 0) t = 0;
  const m = Math.floor(t / 60);
  const s = t - m * 60;
  return `${m}:${s.toFixed(dec).padStart(dec ? 3 + dec : 2, '0')}`;
}
function parseTime(str) {
  str = String(str).trim();
  if (!str) return NaN;
  const parts = str.split(':').map(Number);
  if (parts.some(isNaN)) return NaN;
  return parts.reduce((acc, v) => acc * 60 + v, 0);
}
function fmtSize(b) {
  if (b >= 1e9) return (b / 1e9).toFixed(2) + ' GB';
  if (b >= 1e6) return (b / 1e6).toFixed(1) + ' MB';
  return Math.round(b / 1e3) + ' KB';
}
function fmtDate(secs) {
  const d = new Date(secs * 1000);
  const now = new Date();
  const time = d.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' });
  if (d.toDateString() === now.toDateString()) return `Today ${time}`;
  const y = new Date(now); y.setDate(now.getDate() - 1);
  if (d.toDateString() === y.toDateString()) return `Yesterday ${time}`;
  return d.toLocaleDateString([], { day: 'numeric', month: 'short', year: d.getFullYear() === now.getFullYear() ? undefined : 'numeric' }) + ' ' + time;
}

// ------------------------------------------------------------------ toasts / dialogs / menus
function toast(title, body = '', err = false) {
  const el = document.createElement('div');
  el.className = 'toast' + (err ? ' err' : '');
  el.innerHTML = `<b>${esc(title)}</b>${body ? `<span>${esc(body)}</span>` : ''}`;
  $('#toasts').appendChild(el);
  setTimeout(() => el.remove(), err ? 7000 : 3500);
}
const fail = (e) => toast('Something went wrong', String(e), true);

function dialog({ title, html = '', okText = 'OK', danger = false, onOpen, value }) {
  return new Promise((resolve) => {
    const d = $('#dialog');
    $('#dlg-title').textContent = title;
    $('#dlg-body').innerHTML = html;
    const ok = $('#dlg-ok');
    ok.textContent = okText;
    ok.className = 'btn ' + (danger ? 'danger' : 'primary');
    ok.hidden = okText === null;
    d.hidden = false;
    const close = (v) => { d.hidden = true; cleanup(); resolve(v); };
    const onOk = () => close(value ? value() : true);
    const onCancel = () => close(null);
    const onKey = (e) => {
      if (e.key === 'Escape') { e.stopPropagation(); onCancel(); }
      if (e.key === 'Enter' && !ok.hidden) { e.preventDefault(); e.stopPropagation(); onOk(); }
    };
    const cleanup = () => {
      ok.removeEventListener('click', onOk);
      $('#dlg-cancel').removeEventListener('click', onCancel);
      document.removeEventListener('keydown', onKey, true);
    };
    ok.addEventListener('click', onOk);
    $('#dlg-cancel').addEventListener('click', onCancel);
    document.addEventListener('keydown', onKey, true);
    onOpen?.(close);
    const first = $('#dlg-body input');
    if (first) setTimeout(() => { first.focus(); first.select(); }, 20);
  });
}
async function promptText(title, initial = '', placeholder = '') {
  return dialog({
    title,
    html: `<input id="dlg-input" value="${esc(initial)}" placeholder="${esc(placeholder)}" />`,
    value: () => $('#dlg-input').value.trim(),
  });
}
async function confirmBox(title, text, okText = 'OK', danger = false) {
  return dialog({ title, html: `<p class="muted" style="margin:0">${esc(text)}</p>`, okText, danger });
}
/** Category picker: existing categories + "new". Resolves to name, '' (uncategorized) or null. */
async function pickCategory(title = 'Move to…') {
  const cats = state.lib?.categories ?? [];
  const html = `
    <input id="dlg-input" placeholder="New category name, or pick one below" />
    <div class="pick-list">
      <button class="side-item" data-v=""><span>Uncategorized</span></button>
      ${cats.map((c) => `<button class="side-item" data-v="${esc(c.name)}"><span>${esc(c.name)}</span><span class="count">${c.count}</span></button>`).join('')}
    </div>`;
  return dialog({
    title, html, okText: 'Move',
    value: () => $('#dlg-input').value.trim() || null,
    onOpen: (close) => $$('#dlg-body .pick-list button').forEach((b) => b.addEventListener('click', () => close(b.dataset.v))),
  });
}

function contextMenu(x, y, items) {
  const m = $('#ctx');
  m.innerHTML = '';
  for (const it of items) {
    if (it === '-') { m.appendChild(document.createElement('hr')); continue; }
    if (it.label && !it.action) {
      const l = document.createElement('div'); l.className = 'ctx-label'; l.textContent = it.label; m.appendChild(l); continue;
    }
    const b = document.createElement('button');
    b.innerHTML = `<span>${esc(it.text)}</span>${it.hint ? `<span class="muted small">${esc(it.hint)}</span>` : ''}`;
    if (it.danger) b.className = 'danger';
    b.addEventListener('click', () => { m.hidden = true; it.action(); });
    m.appendChild(b);
  }
  m.hidden = false;
  const r = m.getBoundingClientRect();
  m.style.left = Math.min(x, innerWidth - r.width - 8) + 'px';
  m.style.top = Math.min(y, innerHeight - r.height - 8) + 'px';
}
document.addEventListener('mousedown', (e) => { if (!$('#ctx').contains(e.target)) $('#ctx').hidden = true; });

// ------------------------------------------------------------------ state
const state = {
  tab: 'library',
  lib: null,
  cat: '__all',
  filter: 'all',
  sort: 'new',
  search: '',
  selected: new Set(),
  lastClicked: null,
  settings: null,
  sys: null,
  status: null,
  game: null,
  trim: { clip: null, dur: 0, inT: 0, outT: 0, fps: 60, keyframes: [], mode: 'precise', busy: false },
  queueCat: '__all',
};
const clipByPath = (p) => state.lib?.clips.find((c) => c.path === p);

// ------------------------------------------------------------------ tabs
function setTab(tab) {
  state.tab = tab;
  $$('.tab').forEach((b) => b.classList.toggle('active', b.dataset.tab === tab));
  $$('.view').forEach((v) => v.classList.toggle('active', v.id === 'view-' + tab));
  if (tab !== 'trim') $('#trim-video').pause();
  if (tab === 'trim') renderQueue();
  if (tab === 'settings') renderSettings();
}
$$('.tab').forEach((b) => b.addEventListener('click', () => setTab(b.dataset.tab)));

// ------------------------------------------------------------------ recorder status / game
function renderStatus() {
  const s = state.status;
  const pill = $('#rec-pill');
  pill.className = 'pill rec-pill';
  let text = 'Replay off';
  if (!s) { $('#rec-text').textContent = text; return; }
  if (s.state === 'running') { pill.classList.add('running'); text = `Replay · ${s.replaySeconds}s`; }
  else if (s.state === 'external') { pill.classList.add('external'); text = 'Replay (external)'; }
  else if (s.state === 'missing') { pill.classList.add('missing'); text = 'gpu-screen-recorder missing'; }
  else if (s.error) { pill.classList.add('error'); text = 'Replay stopped'; }
  $('#rec-text').textContent = text;
  pill.title = s.state === 'missing' ? 'Click to set up gpu-screen-recorder.' : s.error || ({ running: 'Replay buffer running. Click to stop.', external: 'A gpu-screen-recorder started outside Rewind is running. Click to take over.', stopped: 'Click to start the replay buffer.' }[s.state] || '');
  $('#save-btn').disabled = !(s.state === 'running' || s.state === 'external');
  if (state.tab === 'settings') updateRecorderCard();
}
$('#rec-pill').addEventListener('click', async () => {
  const s = state.status?.state;
  try {
    if (s === 'missing') { setTab('settings'); setTimeout(() => $('#gsr-setup')?.scrollIntoView({ block: 'center' }), 400); return; }
    if (s === 'running') await invoke('recorder_stop');
    else if (s === 'external') {
      if (await confirmBox('Take over replay buffer?', 'Another gpu-screen-recorder is running (for example from an old autostart script). Rewind will stop it and start its own replay buffer with your settings. Anything in the current buffer is lost.', 'Take over')) await invoke('recorder_take_over');
    } else await invoke('recorder_start');
  } catch (e) { fail(e); }
});
$('#save-btn').addEventListener('click', async () => {
  try { await invoke('recorder_save'); toast('Saving replay…', state.game ? state.game.game : ''); } catch (e) { fail(e); }
});
$('#game-pill').addEventListener('click', (e) => {
  const g = state.game;
  if (!g) return;
  const r = $('#game-pill').getBoundingClientRect();
  contextMenu(r.left, r.bottom + 6, [
    { label: `${g.game} · ${g.source}${g.process ? ' · ' + g.process : ''}` },
    g.source === 'rule'
      ? { text: 'Edit rules…', action: () => setTab('settings') }
      : { text: 'Not a game', action: notAGame },
    { text: 'Detection settings…', action: () => setTab('settings') },
  ]);
});
function renderGame() {
  const g = state.game;
  $('#game-pill').hidden = !g;
  if (g) {
    $('#game-name').textContent = g.game;
    $('#game-pill').title = `Detected via ${g.source} (${g.process})`;
  }
}

// ------------------------------------------------------------------ library
let refreshTimer = null;
function refreshLibrary() {
  clearTimeout(refreshTimer);
  refreshTimer = setTimeout(loadLibrary, 150);
}
async function loadLibrary() {
  try {
    state.lib = await invoke('library_scan');
  } catch (e) { return fail(e); }
  const paths = new Set(state.lib.clips.map((c) => c.path));
  for (const p of [...state.selected]) if (!paths.has(p)) state.selected.delete(p);
  renderLibrary();
  renderQueueBadge();
  if (state.tab === 'trim') renderQueue();
}

function visibleClips() {
  let clips = state.lib?.clips ?? [];
  if (state.cat === '__none') clips = clips.filter((c) => !c.category);
  else if (state.cat !== '__all') clips = clips.filter((c) => c.category === state.cat);
  if (state.filter === 'untrimmed') clips = clips.filter((c) => !c.trimmed && !c.isTrim);
  if (state.filter === 'trims') clips = clips.filter((c) => c.isTrim);
  if (state.search) {
    const q = state.search.toLowerCase();
    clips = clips.filter((c) => c.name.toLowerCase().includes(q) || (c.category || '').toLowerCase().includes(q) || (c.game || '').toLowerCase().includes(q));
  }
  const cmp = {
    new: (a, b) => b.mtime - a.mtime,
    old: (a, b) => a.mtime - b.mtime,
    big: (a, b) => b.size - a.size,
    long: (a, b) => (b.duration || 0) - (a.duration || 0),
    name: (a, b) => a.name.localeCompare(b.name, undefined, { numeric: true }),
  }[state.sort];
  return [...clips].sort(cmp);
}

function renderSidebar() {
  const lib = state.lib;
  $('#count-all').textContent = lib.clips.length;
  $('#count-none').textContent = lib.clips.filter((c) => !c.category).length;
  $('#cat-list').innerHTML = lib.categories.map((c) =>
    `<button class="side-item${state.cat === c.name ? ' active' : ''}" data-cat="${esc(c.name)}"><span>${esc(c.name)}</span><span class="count">${c.count}</span></button>`
  ).join('') || '<div class="muted small" style="padding:6px 10px">No categories yet. Clips land in a folder named after the detected game, or click + to make one.</div>';
  $$('.sidebar .side-item[data-cat]').forEach((b) => b.classList.toggle('active', b.dataset.cat === state.cat));
  $('#lib-root').textContent = lib.root;
  $('#lib-root').title = 'Clips folder. Click to open: ' + lib.root;
}

const thumbObserver = new IntersectionObserver((entries) => {
  for (const e of entries) {
    if (!e.isIntersecting) continue;
    thumbObserver.unobserve(e.target);
    loadThumb(e.target);
  }
}, { rootMargin: '300px' });
const thumbCache = new Map();
async function loadThumb(el) {
  const path = el.dataset.path;
  const clip = clipByPath(path);
  const key = path + ':' + (clip?.mtime ?? '');
  try {
    let url = thumbCache.get(key);
    if (!url) {
      url = fileSrc(await invoke('thumbnail', { path, duration: clip?.duration ?? null }));
      thumbCache.set(key, url);
    }
    el.style.backgroundImage = `url("${url}")`;
  } catch { /* unreadable file: leave black */ }
}

function cardHTML(c) {
  const tags = [];
  if (c.isTrim) tags.push('<span class="tag red">Trim</span>');
  else if (!c.trimmed) tags.push('<span class="tag">New</span>');
  return `
  <div class="card${state.selected.has(c.path) ? ' selected' : ''}" data-path="${esc(c.path)}" draggable="true">
    <div class="thumb" data-path="${esc(c.path)}">
      <div class="tags">${tags.join('')}</div>
      <div class="play-ico"><div><svg viewBox="0 0 24 24" width="20" height="20"><path fill="#fff" d="M8 5v14l11-7z"/></svg></div></div>
      <span class="dur" data-dur="${esc(c.path)}">${c.duration ? fmtTime(c.duration, 0) : ''}</span>
    </div>
    <div class="info">
      <div class="name" title="${esc(c.file)}">${esc(c.name)}</div>
      <div class="sub"><span>${esc(c.category || 'Uncategorized')}</span><span>${fmtDate(c.mtime)} · ${fmtSize(c.size)}</span></div>
    </div>
  </div>`;
}

function renderLibrary() {
  if (!state.lib) return;
  renderSidebar();
  const clips = visibleClips();
  const grid = $('#grid');
  grid.innerHTML = clips.map(cardHTML).join('');
  $$('.thumb', grid).forEach((t) => {
    const clip = clipByPath(t.dataset.path);
    const url = thumbCache.get(t.dataset.path + ':' + (clip?.mtime ?? ''));
    if (url) t.style.backgroundImage = `url("${url}")`;
    else thumbObserver.observe(t);
  });
  const empty = $('#lib-empty');
  empty.hidden = clips.length > 0;
  grid.hidden = clips.length === 0;
  if (!clips.length) {
    empty.innerHTML = !state.lib.exists
      ? `<div><h2>Clips folder not found</h2><p>${esc(state.lib.root)}</p><button class="btn primary" onclick="setTab('settings')">Choose folder</button></div>`
      : state.search || state.filter !== 'all'
        ? '<div><h2>No matches</h2><p>Try another search or filter.</p></div>'
        : '<div><h2>No clips here yet</h2><p>Hit <b>Save replay</b> (or your hotkey) while playing and the clip shows up here.</p></div>';
  }
  renderSelectionBar();
}

function renderSelectionBar() {
  const n = state.selected.size;
  $('#sel-bar').hidden = n === 0;
  $('#sel-count').textContent = `${n} selected`;
  $$('.card').forEach((c) => c.classList.toggle('selected', state.selected.has(c.dataset.path)));
}

// sidebar interactions
$('#view-library .sidebar').addEventListener('click', (e) => {
  const b = e.target.closest('.side-item[data-cat]');
  if (!b) return;
  state.cat = b.dataset.cat;
  state.selected.clear();
  renderLibrary();
});
$('#view-library .sidebar').addEventListener('contextmenu', (e) => {
  const b = e.target.closest('.side-item[data-cat]');
  if (!b || b.dataset.cat.startsWith('__')) return;
  e.preventDefault();
  const name = b.dataset.cat;
  contextMenu(e.clientX, e.clientY, [
    { text: 'Rename category', action: async () => {
      const n = await promptText('Rename category', name);
      if (n && n !== name) { try { await invoke('rename_category', { old: name, name: n }); if (state.cat === name) state.cat = n; } catch (err) { fail(err); } }
    } },
    { text: 'Delete category', danger: true, action: async () => {
      if (await confirmBox('Delete category?', `"${name}" is removed and its clips move back to Uncategorized. No clips are deleted.`, 'Delete', true)) {
        try { await invoke('delete_category', { name }); if (state.cat === name) state.cat = '__all'; } catch (err) { fail(err); }
      }
    } },
  ]);
});
// drag clips onto categories
$('#view-library .sidebar').addEventListener('dragover', (e) => {
  const b = e.target.closest('.side-item[data-cat]');
  if (!b || b.dataset.cat === '__all') return;
  e.preventDefault();
  $$('.side-item.drop').forEach((x) => x !== b && x.classList.remove('drop'));
  b.classList.add('drop');
});
$('#view-library .sidebar').addEventListener('dragleave', (e) => e.target.closest('.side-item')?.classList.remove('drop'));
$('#view-library .sidebar').addEventListener('drop', async (e) => {
  const b = e.target.closest('.side-item[data-cat]');
  $$('.side-item.drop').forEach((x) => x.classList.remove('drop'));
  if (!b || b.dataset.cat === '__all') return;
  e.preventDefault();
  const paths = JSON.parse(e.dataTransfer.getData('application/x-gsr-rewind') || '[]');
  if (!paths.length) return;
  try {
    await invoke('move_clips', { paths, category: b.dataset.cat === '__none' ? null : b.dataset.cat });
    state.selected.clear();
    toast(`Moved ${paths.length} clip${paths.length > 1 ? 's' : ''}`, b.dataset.cat === '__none' ? 'Uncategorized' : b.dataset.cat);
  } catch (err) { fail(err); }
});
$('#new-cat').addEventListener('click', async () => {
  const n = await promptText('New category', '', 'e.g. Counter-Strike 2');
  if (n) { try { await invoke('create_category', { name: n }); } catch (e) { fail(e); } }
});
$('#lib-root').addEventListener('click', () => state.lib && invoke('open_external', { path: state.lib.root }));

// grid interactions
const grid = $('#grid');
grid.addEventListener('click', (e) => {
  const card = e.target.closest('.card');
  if (!card) return;
  const path = card.dataset.path;
  if (e.ctrlKey || e.metaKey) {
    state.selected.has(path) ? state.selected.delete(path) : state.selected.add(path);
    state.lastClicked = path;
    return renderSelectionBar();
  }
  if (e.shiftKey && state.lastClicked) {
    const list = visibleClips().map((c) => c.path);
    const [a, b] = [list.indexOf(state.lastClicked), list.indexOf(path)].sort((x, y) => x - y);
    list.slice(a, b + 1).forEach((p) => state.selected.add(p));
    return renderSelectionBar();
  }
  if (state.selected.size) { state.selected.clear(); renderSelectionBar(); }
  state.lastClicked = path;
  openPlayer(path);
});
grid.addEventListener('dragstart', (e) => {
  const card = e.target.closest('.card');
  if (!card) return;
  const paths = state.selected.has(card.dataset.path) ? [...state.selected] : [card.dataset.path];
  e.dataTransfer.setData('application/x-gsr-rewind', JSON.stringify(paths));
  e.dataTransfer.effectAllowed = 'move';

  // Compact, translucent drag preview instead of a snapshot of the whole card. It hangs
  // below-right of the cursor so the category under the pointer stays visible.
  const clip = clipByPath(card.dataset.path);
  const ghost = document.createElement('div');
  ghost.className = 'drag-ghost';
  const thumb = card.querySelector('.thumb')?.style.backgroundImage || '';
  ghost.innerHTML = `<span class="dg-thumb" style="background-image:${thumb.replace(/"/g, "'")}"></span>`
    + `<span class="dg-text">${paths.length > 1 ? `${paths.length} clips` : esc(clip?.name ?? '')}</span>`;
  // WebKit snapshots the element, so it must be on screen for a moment.
  ghost.style.left = e.clientX + 'px';
  ghost.style.top = e.clientY + 'px';
  document.body.appendChild(ghost);
  e.dataTransfer.setDragImage(ghost, -16, -16);
  setTimeout(() => ghost.remove(), 0);

  paths.forEach((p) => $(`.card[data-path="${CSS.escape(p)}"]`)?.classList.add('dragging'));
});
grid.addEventListener('dragend', () => $$('.card.dragging').forEach((c) => c.classList.remove('dragging')));
grid.addEventListener('contextmenu', (e) => {
  const card = e.target.closest('.card');
  if (!card) return;
  e.preventDefault();
  const path = card.dataset.path;
  const multi = state.selected.has(path) && state.selected.size > 1;
  const paths = multi ? [...state.selected] : [path];
  const clip = clipByPath(path);
  const items = multi ? [
    { label: `${paths.length} clips` },
    { text: 'Move to…', action: () => moveClips(paths) },
    { text: 'Mark as trimmed', action: () => invoke('set_trimmed', { paths, trimmed: true }).catch(fail) },
    '-',
    { text: 'Move to trash', danger: true, action: () => trashClips(paths) },
  ] : [
    { text: 'Play', action: () => openPlayer(path) },
    { text: 'Trim', action: () => openTrim(path) },
    '-',
    { text: 'Move to…', action: () => moveClips([path]) },
    { text: 'Rename', action: () => renameClip(path) },
    clip?.trimmed
      ? { text: 'Back to trim queue', action: () => invoke('set_trimmed', { paths, trimmed: false }).catch(fail) }
      : { text: 'Mark as trimmed', action: () => invoke('set_trimmed', { paths, trimmed: true }).catch(fail) },
    '-',
    { text: 'Show in folder', action: () => invoke('show_in_folder', { path }) },
    { text: 'Open externally', action: () => invoke('open_external', { path }) },
    '-',
    { text: 'Move to trash', danger: true, action: () => trashClips([path]) },
  ];
  contextMenu(e.clientX, e.clientY, items);
});

$('#search').addEventListener('input', (e) => { state.search = e.target.value; renderLibrary(); });
$('#sort').addEventListener('change', (e) => { state.sort = e.target.value; renderLibrary(); });
$$('#lib-filter button').forEach((b) => b.addEventListener('click', () => {
  state.filter = b.dataset.f;
  $$('#lib-filter button').forEach((x) => x.classList.toggle('active', x === b));
  renderLibrary();
}));
$('#zoom').addEventListener('input', (e) => { grid.style.setProperty('--card', e.target.value + 'px'); localStorage.zoom = e.target.value; });
if (localStorage.zoom) { $('#zoom').value = localStorage.zoom; grid.style.setProperty('--card', localStorage.zoom + 'px'); }

$('#sel-move').addEventListener('click', () => moveClips([...state.selected]));
$('#sel-done').addEventListener('click', () => invoke('set_trimmed', { paths: [...state.selected], trimmed: true }).then(() => toast('Marked as trimmed')).catch(fail));
$('#sel-trash').addEventListener('click', () => trashClips([...state.selected]));
$('#sel-clear').addEventListener('click', () => { state.selected.clear(); renderSelectionBar(); });

async function moveClips(paths) {
  const cat = await pickCategory(paths.length > 1 ? `Move ${paths.length} clips to…` : 'Move to…');
  if (cat === null) return null;
  try {
    const out = await invoke('move_clips', { paths, category: cat || null });
    state.selected.clear();
    toast(`Moved ${paths.length} clip${paths.length > 1 ? 's' : ''}`, cat || 'Uncategorized');
    return out;
  } catch (e) { fail(e); return null; }
}
async function trashClips(paths) {
  const ok = await confirmBox(paths.length > 1 ? `Move ${paths.length} clips to trash?` : 'Move clip to trash?', 'You can restore them from your desktop trash.', 'Move to trash', true);
  if (!ok) return false;
  try { await invoke('trash_clips', { paths }); state.selected.clear(); return true; } catch (e) { fail(e); return false; }
}
async function renameClip(path) {
  const clip = clipByPath(path);
  const n = await promptText('Rename clip', clip?.name ?? '');
  if (!n || n === clip?.name) return null;
  try { return await invoke('rename_clip', { path, name: n }); } catch (e) { fail(e); return null; }
}

// ------------------------------------------------------------------ player modal
let pmPath = null;
function openPlayer(path) {
  const c = clipByPath(path);
  if (!c) return;
  pmPath = path;
  $('#pm-title').textContent = c.name;
  $('#pm-meta').textContent = [c.category || 'Uncategorized', fmtDate(c.mtime), fmtSize(c.size), c.duration ? fmtTime(c.duration) : ''].filter(Boolean).join(' · ');
  const v = $('#pm-video');
  v.src = fileSrc(path);
  v.volume = Number(localStorage.volume ?? 0.8);
  $('#player-modal').hidden = false;
}
function closePlayer() {
  const v = $('#pm-video');
  v.pause();
  v.removeAttribute('src');
  v.load();
  $('#player-modal').hidden = true;
  pmPath = null;
}
$('#pm-video').addEventListener('volumechange', (e) => { localStorage.volume = e.target.volume; });
$('#pm-close').addEventListener('click', closePlayer);
$('#player-modal').addEventListener('mousedown', (e) => { if (e.target.id === 'player-modal') closePlayer(); });
$('#pm-trim').addEventListener('click', () => { const p = pmPath; closePlayer(); openTrim(p); });
$('#pm-move').addEventListener('click', async () => { const p = pmPath; if (await moveClips([p])) closePlayer(); });
$('#pm-rename').addEventListener('click', async () => {
  const p = pmPath;
  $('#pm-video').pause();
  const np = await renameClip(p);
  if (np) closePlayer();
});
$('#pm-folder').addEventListener('click', () => invoke('show_in_folder', { path: pmPath }));
$('#pm-open').addEventListener('click', () => { invoke('open_external', { path: pmPath }); $('#pm-video').pause(); });
$('#pm-trash').addEventListener('click', async () => { const p = pmPath; $('#pm-video').pause(); if (await trashClips([p])) closePlayer(); });

// ------------------------------------------------------------------ trim queue
const queueClips = () => {
  let q = (state.lib?.clips ?? []).filter((c) => !c.trimmed && !c.isTrim);
  if (state.queueCat === '__none') q = q.filter((c) => !c.category);
  else if (state.queueCat !== '__all') q = q.filter((c) => c.category === state.queueCat);
  return q.sort((a, b) => b.mtime - a.mtime);
};
function renderQueueBadge() {
  const n = (state.lib?.clips ?? []).filter((c) => !c.trimmed && !c.isTrim).length;
  $('#trim-badge').hidden = n === 0;
  $('#trim-badge').textContent = n > 999 ? '999+' : n;
}
function renderQueue() {
  const sel = $('#queue-cat');
  const cats = state.lib?.categories ?? [];
  sel.innerHTML = `<option value="__all">All categories</option><option value="__none">Uncategorized</option>` +
    cats.map((c) => `<option value="${esc(c.name)}">${esc(c.name)}</option>`).join('');
  sel.value = [...sel.options].some((o) => o.value === state.queueCat) ? state.queueCat : '__all';
  const q = queueClips();
  $('#queue-count').textContent = q.length ? `(${q.length})` : '';
  const list = $('#queue-list');
  list.innerHTML = q.map((c) => `
    <div class="q-item${state.trim.clip?.path === c.path ? ' active' : ''}" data-path="${esc(c.path)}">
      <div class="q-thumb" data-path="${esc(c.path)}"><span class="dur" data-dur="${esc(c.path)}">${c.duration ? fmtTime(c.duration, 0) : ''}</span></div>
      <div class="q-info"><div class="q-name" title="${esc(c.file)}">${esc(c.name)}</div><div class="q-sub">${esc(c.category || 'Uncategorized')} · ${fmtDate(c.mtime)}</div></div>
    </div>`).join('') || '<div class="muted small" style="padding:10px">All caught up.</div>';
  $$('.q-thumb', list).forEach((t) => {
    const c = clipByPath(t.dataset.path);
    const url = thumbCache.get(t.dataset.path + ':' + (c?.mtime ?? ''));
    if (url) t.style.backgroundImage = `url("${url}")`;
    else thumbObserver.observe(t);
  });
  // keep the trimmer in sync with the library
  if (state.trim.clip && !clipByPath(state.trim.clip.path)) closeTrim();
  if (!state.trim.clip) {
    $('#trim-empty').hidden = false;
    $('#trimmer').hidden = true;
  }
}
$('#queue-cat').addEventListener('change', (e) => { state.queueCat = e.target.value; renderQueue(); });
$('#queue-list').addEventListener('click', (e) => {
  const it = e.target.closest('.q-item');
  if (it) openTrim(it.dataset.path);
});
$('#queue-list').addEventListener('contextmenu', (e) => {
  const it = e.target.closest('.q-item');
  if (!it) return;
  e.preventDefault();
  const path = it.dataset.path;
  contextMenu(e.clientX, e.clientY, [
    { text: 'Mark as trimmed', action: () => invoke('set_trimmed', { paths: [path], trimmed: true }).catch(fail) },
    { text: 'Show in folder', action: () => invoke('show_in_folder', { path }) },
    '-',
    { text: 'Move to trash', danger: true, action: () => trashClips([path]) },
  ]);
});
$('#queue-all-done').addEventListener('click', async () => {
  const q = queueClips();
  if (!q.length) return;
  if (await confirmBox('Clear the trim queue?', `Marks ${q.length} clip${q.length > 1 ? 's' : ''} in this list as trimmed. Files are not changed.`, 'Clear all')) {
    invoke('set_trimmed', { paths: q.map((c) => c.path), trimmed: true }).catch(fail);
  }
});

// ------------------------------------------------------------------ trimmer
const tv = $('#trim-video');
const tl = $('#timeline');

async function openTrim(path) {
  const c = clipByPath(path);
  if (!c) return;
  setTab('trim');
  const t = state.trim;
  t.clip = c;
  t.keyframes = [];
  t.mode = state.settings?.trim.mode || 'precise';
  $('#trash-orig').checked = state.settings?.trim.afterTrim === 'trash';
  $('#trim-empty').hidden = true;
  $('#trimmer').hidden = false;
  $('#trim-title').textContent = c.name;
  $('#trim-meta').textContent = `${c.category || 'Uncategorized'} · ${fmtDate(c.mtime)} · ${fmtSize(c.size)}`;
  $('#out-name').value = '';
  $('#strip').style.backgroundImage = '';
  $('#kf').innerHTML = '';
  $('#trim-progress').hidden = true;
  $$('.q-item').forEach((q) => q.classList.toggle('active', q.dataset.path === path));
  $$('#mode-seg button').forEach((b) => b.classList.toggle('active', b.dataset.m === t.mode));
  tv.pause();
  tv.src = fileSrc(path);
  playIcon();
  tv.volume = Number(localStorage.volume ?? 0.8);
  $('#t-vol').value = tv.volume;

  t.dur = c.duration || 0;
  t.inT = 0;
  t.outT = t.dur;
  try {
    const info = await invoke('probe', { path });
    if (state.trim.clip !== c) return;
    t.dur = info.duration || t.dur;
    t.fps = info.fps || 60;
    t.outT = t.dur;
    $('#trim-meta').textContent += ` · ${info.width}×${info.height} · ${Math.round(t.fps)} fps · ${info.vcodec}`;
  } catch {}
  $('#t-dur').textContent = fmtTime(t.dur);
  updateTimeline();
  if (t.dur > 0) {
    invoke('filmstrip', { path, duration: t.dur, count: Math.max(4, Math.min(40, Math.round(tl.clientWidth / (tl.clientHeight * 16 / 9)))) })
      .then((p) => { if (state.trim.clip === c) $('#strip').style.backgroundImage = `url("${fileSrc(p)}")`; })
      .catch(() => {});
  }
  if (t.mode === 'fast') loadKeyframes();
}
function closeTrim() {
  state.trim.clip = null;
  tv.pause();
  tv.removeAttribute('src');
  tv.load();
  $('#trimmer').hidden = true;
  $('#trim-empty').hidden = false;
}
async function loadKeyframes() {
  const t = state.trim;
  const c = t.clip;
  if (!c || t.keyframes.length) return renderKeyframes();
  t.keyframes = await invoke('keyframes', { path: c.path });
  if (state.trim.clip === c) { renderKeyframes(); updateTimeline(); }
}
function renderKeyframes() {
  const t = state.trim;
  $('#kf').innerHTML = t.mode === 'fast' && t.dur
    ? t.keyframes.map((k) => `<i style="left:${(k / t.dur) * 100}%"></i>`).join('')
    : '';
}
/** In fast mode the cut starts at the last keyframe at or before the chosen start. */
function effectiveStart() {
  const t = state.trim;
  if (t.mode !== 'fast' || !t.keyframes.length) return t.inT;
  let k = 0;
  for (const kf of t.keyframes) { if (kf <= t.inT + 0.001) k = kf; else break; }
  return k;
}

function updateTimeline() {
  const t = state.trim;
  const pct = (x) => (t.dur ? (x / t.dur) * 100 : 0);
  $('#h-in').style.left = pct(t.inT) + '%';
  $('#h-out').style.left = pct(t.outT) + '%';
  $('#shade-l').style.width = pct(t.inT) + '%';
  $('#shade-r').style.width = (100 - pct(t.outT)) + '%';
  $('#sel-region').style.left = pct(t.inT) + '%';
  $('#sel-region').style.width = pct(t.outT - t.inT) + '%';
  $('#playhead').style.left = pct(tv.currentTime || 0) + '%';
  if (document.activeElement !== $('#in-field')) $('#in-field').value = fmtTime(t.inT, 2);
  if (document.activeElement !== $('#out-field')) $('#out-field').value = fmtTime(t.outT, 2);
  const es = effectiveStart();
  $('#sel-len').textContent = fmtTime(t.outT - es);
  const hint = $('#fast-hint');
  if (t.mode === 'fast' && t.keyframes.length && Math.abs(es - t.inT) > 0.05) {
    hint.hidden = false;
    hint.textContent = `Fast mode starts the clip at the keyframe at ${fmtTime(es, 2)}, which is ${(t.inT - es).toFixed(2)} s before your start point. Switch to Precise for a frame-exact cut.`;
  } else hint.hidden = true;
}
function setIn(x) {
  const t = state.trim;
  t.inT = Math.max(0, Math.min(x, t.outT - 0.1));
  updateTimeline();
}
function setOut(x) {
  const t = state.trim;
  t.outT = Math.min(t.dur, Math.max(x, t.inT + 0.1));
  updateTimeline();
}
function seek(x) {
  const t = state.trim;
  tv.currentTime = Math.max(0, Math.min(t.dur, x));
  updateTimeline();
}
const timeAt = (clientX) => {
  const r = tl.getBoundingClientRect();
  return Math.max(0, Math.min(1, (clientX - r.left) / r.width)) * state.trim.dur;
};

// drag handles / scrub
let drag = null;
tl.addEventListener('mousedown', (e) => {
  if (!state.trim.dur) return;
  if (e.target.closest('#h-in')) drag = 'in';
  else if (e.target.closest('#h-out')) drag = 'out';
  else { drag = 'scrub'; seek(timeAt(e.clientX)); }
  e.preventDefault();
});
window.addEventListener('mousemove', (e) => {
  if (!drag) return;
  const x = timeAt(e.clientX);
  if (drag === 'in') { setIn(x); tv.currentTime = state.trim.inT; }
  else if (drag === 'out') { setOut(x); tv.currentTime = state.trim.outT; }
  else seek(x);
});
window.addEventListener('mouseup', () => { drag = null; });

tv.addEventListener('timeupdate', () => {
  const t = state.trim;
  $('#t-cur').textContent = fmtTime(tv.currentTime);
  if ($('#t-loop').checked && !tv.paused && !drag && tv.currentTime >= t.outT) tv.currentTime = effectiveStart();
  updateTimeline();
});
tv.addEventListener('loadedmetadata', () => {
  const t = state.trim;
  if (!t.dur && tv.duration && isFinite(tv.duration)) { t.dur = tv.duration; t.outT = t.dur; $('#t-dur').textContent = fmtTime(t.dur); updateTimeline(); }
});
tv.addEventListener('error', () => {
  if (state.trim.clip) toast('Preview unavailable', 'The built-in player cannot decode this file. Install the GStreamer libav / VA plugins (see README). Trimming still works.', true);
});
// smooth playhead while playing
(function raf() {
  if (!tv.paused && state.tab === 'trim') {
    $('#playhead').style.left = (state.trim.dur ? (tv.currentTime / state.trim.dur) * 100 : 0) + '%';
    $('#t-cur').textContent = fmtTime(tv.currentTime);
    const t = state.trim;
    if ($('#t-loop').checked && tv.currentTime >= t.outT) tv.currentTime = effectiveStart();
  }
  requestAnimationFrame(raf);
})();
const playIcon = () => $('#t-play-icon').setAttribute('d', tv.paused ? 'M8 5v14l11-7z' : 'M6 5h4v14H6zm8 0h4v14h-4z');
for (const ev of ['play', 'playing', 'pause', 'ended', 'emptied', 'loadstart', 'abort']) tv.addEventListener(ev, playIcon);
function togglePlay() {
  const t = state.trim;
  if (tv.paused) {
    if (tv.currentTime < t.inT - 0.05 || tv.currentTime >= t.outT - 0.05) tv.currentTime = effectiveStart();
    tv.play().catch(() => {});
  } else tv.pause();
}
$('#t-play').addEventListener('click', togglePlay);
tv.addEventListener('click', togglePlay);
const step = (dir, big) => { tv.pause(); seek(tv.currentTime + dir * (big ? 1 : 1 / (state.trim.fps || 60))); };
$('#t-back').addEventListener('click', (e) => step(-1, e.shiftKey));
$('#t-fwd').addEventListener('click', (e) => step(1, e.shiftKey));
$('#t-vol').addEventListener('input', (e) => { tv.volume = Number(e.target.value); localStorage.volume = tv.volume; });
$('#set-in').addEventListener('click', () => setIn(tv.currentTime));
$('#set-out').addEventListener('click', () => setOut(tv.currentTime));
const fieldCommit = (el, fn) => {
  const apply = () => { const v = parseTime(el.value); if (!isNaN(v)) fn(v); updateTimeline(); };
  el.addEventListener('change', apply);
  el.addEventListener('keydown', (e) => { if (e.key === 'Enter') { e.stopPropagation(); apply(); el.blur(); } });
};
fieldCommit($('#in-field'), setIn);
fieldCommit($('#out-field'), setOut);
$$('#mode-seg button').forEach((b) => b.addEventListener('click', () => {
  state.trim.mode = b.dataset.m;
  $$('#mode-seg button').forEach((x) => x.classList.toggle('active', x === b));
  if (state.trim.mode === 'fast') loadKeyframes(); else renderKeyframes();
  updateTimeline();
}));
$('#trim-skip').addEventListener('click', async () => {
  const c = state.trim.clip;
  if (!c) return;
  const next = nextInQueue(c.path);
  await invoke('set_trimmed', { paths: [c.path], trimmed: true }).catch(fail);
  if (next) openTrim(next); else closeTrim();
});
$('#trim-folder').addEventListener('click', () => state.trim.clip && invoke('show_in_folder', { path: state.trim.clip.path }));

function nextInQueue(path) {
  const q = queueClips();
  const i = q.findIndex((c) => c.path === path);
  return (q[i + 1] || q[i - 1])?.path ?? null;
}

async function exportTrim() {
  const t = state.trim;
  const c = t.clip;
  if (!c || t.busy) return;
  if (t.outT - t.inT < 0.1) return toast('Selection too short', '', true);
  t.busy = true;
  tv.pause();
  const btn = $('#export-btn');
  btn.disabled = true;
  btn.textContent = 'Exporting…';
  $('#trim-progress').hidden = false;
  $('#trim-progress div').style.width = '0%';
  const next = nextInQueue(c.path);
  try {
    const out = await invoke('trim_clip', {
      job: {
        path: c.path,
        start: t.mode === 'fast' ? effectiveStart() : t.inT,
        end: t.outT,
        mode: t.mode,
        name: $('#out-name').value.trim(),
        afterTrim: $('#trash-orig').checked ? 'trash' : 'keep',
      },
    });
    toast('Clip exported', out.split('/').pop());
    await loadLibrary();
    if (next && clipByPath(next)) openTrim(next); else closeTrim();
  } catch (e) {
    fail(e);
  } finally {
    t.busy = false;
    btn.disabled = false;
    btn.textContent = 'Export clip';
    setTimeout(() => { $('#trim-progress').hidden = true; }, 600);
  }
}
$('#export-btn').addEventListener('click', exportTrim);

// ------------------------------------------------------------------ keyboard
document.addEventListener('keydown', (e) => {
  const typing = ['INPUT', 'SELECT', 'TEXTAREA'].includes(document.activeElement?.tagName);
  if (e.key === 'Escape') {
    if (!$('#ctx').hidden) { $('#ctx').hidden = true; return; }
    if (!$('#player-modal').hidden) { closePlayer(); return; }
    if (state.selected.size) { state.selected.clear(); renderSelectionBar(); }
    return;
  }
  if (typing || !$('#dialog').hidden) return;
  if (!$('#player-modal').hidden) return;
  if (e.ctrlKey && e.key === 'a' && state.tab === 'library') {
    e.preventDefault();
    visibleClips().forEach((c) => state.selected.add(c.path));
    return renderSelectionBar();
  }
  if (e.key === 'Delete' && state.tab === 'library' && state.selected.size) return trashClips([...state.selected]);
  if (state.tab !== 'trim' || !state.trim.clip) return;
  const t = state.trim;
  switch (e.key) {
    case ' ': e.preventDefault(); togglePlay(); break;
    case 'i': case 'I': setIn(tv.currentTime); break;
    case 'o': case 'O': setOut(tv.currentTime); break;
    case 'ArrowLeft': e.preventDefault(); step(-1, e.shiftKey); break;
    case 'ArrowRight': e.preventDefault(); step(1, e.shiftKey); break;
    case '[': seek(t.inT); break;
    case ']': seek(t.outT); break;
    case 'Enter': exportTrim(); break;
    case 'Home': seek(0); break;
    case 'End': seek(t.dur); break;
  }
});

// ------------------------------------------------------------------ settings
const opt = (v, label, cur) => `<option value="${esc(v)}"${String(v) === String(cur) ? ' selected' : ''}>${esc(label)}</option>`;
const row = (label, help, ctl) => `<div class="set-row"><div class="lbl"><b>${label}</b>${help ? `<small>${help}</small>` : ''}</div><div class="ctl">${ctl}</div></div>`;
const v_ = (id) => $('#' + id).value;
const sw = (id, on) => `<label class="switch"><input type="checkbox" id="${id}"${on ? ' checked' : ''}/><span></span></label>`;
let settingsDirty = false;
let ignoreList = [];

/** "Not games" chips: the user's own ignore entries + an Add button. */
function renderIgnoreChips() {
  const el = $('#ign-chips');
  if (!el) return;
  el.innerHTML = ignoreList.map((x, i) => `<span class="chip">${esc(x)}<button title="Remove" data-i="${i}">✕</button></span>`).join('')
    + `<button class="btn small" id="ign-add">Add…</button>`;
  $$('#ign-chips .chip button').forEach((b) => b.addEventListener('click', () => {
    ignoreList.splice(Number(b.dataset.i), 1);
    settingsDirty = true;
    renderIgnoreChips();
  }));
  $('#ign-add').addEventListener('click', async () => {
    const name = await pickProcess('Ignore a program', 'Type a name, or pick a running program');
    if (name && !ignoreList.some((x) => x.toLowerCase() === name.toLowerCase())) {
      ignoreList.push(name);
      settingsDirty = true;
      renderIgnoreChips();
    }
  });
}

/** "Not a game": ignore whatever is detected right now. */
async function notAGame() {
  const g = state.game;
  if (!g) return;
  try {
    const list = await invoke('ignore_detected');
    ignoreList = [...list];
    if (state.settings) state.settings.detection.ignore = [...list];
    renderIgnoreChips();
    toast('Ignored', `${g.game} won't count as a game anymore. Undo under Settings → Game detection.`);
  } catch (e) { fail(e); }
}

const saveCmd = (sys) => (!sys.exe || sys.exe === '/usr/bin/gsr-rewind' ? 'gsr-rewind' : sys.exe) + ' --save';

/** Save-shortcut controls: the desktop's own key picker (portal), or its settings app. */
async function renderHotkey(status) {
  const el = $('#hk-ctl');
  if (!el) return;
  const h = status || await invoke('hotkey_status');
  state.hotkey = h;
  renderSaveTitle();
  let html = '';
  if (h.portal) {
    html += h.trigger ? `<span class="keycap">${esc(h.trigger)}</span>` : `<span class="muted small">${h.active ? 'No key set' : 'Not set up'}</span>`;
    html += h.active
      ? (h.version >= 2 ? `<button class="btn small" id="hk-change">Change…</button>` : '')
      : `<button class="btn small primary" id="hk-setup">Set shortcut…</button>`;
  } else if (h.configHint) {
    html += `<span class="muted small">Add to your config:</span> <span class="code">${esc(h.configHint)}</span>`;
  } else if (!h.settingsApp) {
    html += `<span class="muted small">Your desktop doesn't support app shortcuts. Use the command below.</span>`;
  }
  if (h.settingsApp) html += `<button class="btn small" id="hk-open">${h.portal ? 'Desktop settings' : 'Open shortcut settings'}</button>`;
  el.innerHTML = html;
  const busy = async (btn, fn) => {
    btn.disabled = true;
    try { await fn(); } catch (e) { if (String(e) !== 'Cancelled') fail(e); }
    btn.disabled = false;
    renderHotkey();
  };
  $('#hk-setup')?.addEventListener('click', (e) => busy(e.target, async () => {
    toast('Set your shortcut', 'Your desktop will ask you to confirm or pick a key.');
    const s = await invoke('hotkey_setup');
    if (s.trigger) toast('Shortcut set', `Press ${s.trigger} to save a replay.`);
  }));
  $('#hk-change')?.addEventListener('click', (e) => busy(e.target, () => invoke('hotkey_configure')));
  $('#hk-open')?.addEventListener('click', () => invoke('open_shortcut_settings').catch(fail));
}
function renderSaveTitle() {
  const t = state.hotkey?.trigger;
  $('#save-btn').title = 'Save the replay buffer' + (t ? ` (${t})` : '');
}

/** Microphone dropdown: none, system default, then every input device (monitors left out). */
function micOptions(mics, cur) {
  let html = opt('', 'None', cur) + opt('default_input', 'Default microphone', cur);
  html += mics.map(([id, name]) => opt(id, name, cur)).join('');
  if (cur && cur !== 'default_input' && !mics.some(([id]) => id === cur)) {
    html += opt(cur, 'Disconnected microphone (uses default until it is back)', cur);
  }
  return html;
}

// Getting gpu-screen-recorder installed (and, for the Flatpak, allowed to capture).
function gsrSetupHtml(sys) {
  const g = sys.gsrSetup;
  const cmdLine = (cmd) => `<div class="setup-cmd"><span class="code">${esc(cmd)}</span><button class="btn small" data-copy="${esc(cmd)}">Copy</button></div>`;
  if (sys.gsr) {
    if (g.source !== 'flatpak' || state.settings.recorder.captureTarget === 'portal') return '';
    if (g.flatpakScope === 'user') return `
      <div class="banner" id="gsr-setup"><div class="grow"><b>GPU Screen Recorder is installed for your user only.</b><br>
      <span class="muted small">That version can't record a monitor directly. Choose <i>Desktop portal</i> under Capture below, or reinstall it system-wide.</span></div></div>`;
    if (g.captureReady === false) return `
      <div class="banner" id="gsr-setup"><div class="grow"><b>One more step: allow screen capture</b><br>
      <span class="muted small">The Flatpak needs a one-time permission to record your monitor. Your system asks for your password once; after that, recording starts without asking.</span>
      <div class="setup-progress muted small" id="gsr-progress"></div></div>
      <button class="btn primary" id="gsr-allow">Allow screen capture</button></div>`;
    return '';
  }
  let how = '';
  if (g.nativeCmd) how += `<div class="small">Install it from your distro's repositories:</div>${cmdLine(g.nativeCmd)}`;
  if (g.flatpakCli) {
    how += `<div class="setup-actions"><button class="btn ${g.nativeCmd ? '' : 'primary'}" id="gsr-install">Install via Flatpak</button>
      <span class="muted small">From Flathub. If it's your first Flatpak, this can be a 1 GB+ download.</span></div>`;
  } else {
    how += g.flatpakInstallCmd
      ? `<div class="small">${g.nativeCmd ? 'Or install' : 'Install'} Flatpak, then come back to install GPU Screen Recorder from Flathub with one click:</div>${cmdLine(g.flatpakInstallCmd)}`
      : `<div class="small">${g.nativeCmd ? 'Or set' : 'Set'} up Flatpak (<a href="#" data-ext="https://flathub.org/setup">flathub.org/setup</a>), then come back to install GPU Screen Recorder with one click.</div>`;
  }
  return `
    <div class="banner setup" id="gsr-setup"><div class="grow">
      <b>Rewind needs gpu-screen-recorder to record.</b>${g.distro ? ` <span class="muted small">(${esc(g.distro)})</span>` : ''}
      ${how}
      <div class="setup-progress muted small" id="gsr-progress"></div>
    </div><button class="btn" id="gsr-recheck">Check again</button></div>`;
}

function wireGsrSetup() {
  $$('[data-copy]').forEach((b) => b.addEventListener('click', () => navigator.clipboard.writeText(b.dataset.copy).then(() => toast('Copied'))));
  $$('[data-ext]').forEach((a) => a.addEventListener('click', (e) => { e.preventDefault(); invoke('open_external', { path: a.dataset.ext }).catch(fail); }));
  $('#gsr-recheck')?.addEventListener('click', async () => {
    await renderSettings();
    toast(state.sys.gsr ? 'gpu-screen-recorder found' : 'Still not installed');
  });
  $('#gsr-install')?.addEventListener('click', async (e) => {
    const btn = e.currentTarget;
    btn.disabled = true; btn.textContent = 'Installing…';
    $('#gsr-recheck').disabled = true;
    try {
      await invoke('install_gsr_flatpak');
      toast('GPU Screen Recorder installed');
      await renderSettings();
    } catch (err) {
      $('#gsr-progress').textContent = '';
      btn.disabled = false; btn.textContent = 'Install via Flatpak';
      $('#gsr-recheck').disabled = false;
      fail(err);
    }
  });
  $('#gsr-allow')?.addEventListener('click', async (e) => {
    const btn = e.currentTarget;
    btn.disabled = true;
    $('#gsr-progress').textContent = 'Waiting for your password…';
    try {
      await invoke('setup_gsr_capture');
      toast('Screen capture allowed');
      await renderSettings();
    } catch (err) {
      $('#gsr-progress').textContent = '';
      btn.disabled = false;
      fail(err);
    }
  });
}
listen('gsr-install', (e) => { const p = $('#gsr-progress'); if (p) p.textContent = e.payload.line; });

async function renderSettings() {
  const s = state.settings = await invoke('get_settings');
  state.sys = await invoke('system_info');
  const sys = state.sys;
  const r = s.recorder, d = s.detection, tr = s.trim;
  const targets = sys.captureOptions.length ? sys.captureOptions : [['portal', 'portal']];
  const targetOpts = [opt('', 'First monitor (auto)', r.captureTarget)]
    .concat(targets.filter(([id]) => id !== 'region').map(([id, label]) => opt(id, id === 'portal' ? 'Desktop portal (choose window/screen)' : id === 'focused' ? 'Focused window' : label, r.captureTarget)));
  const legacy = sys.legacyAutostart.map((l) => `
    <div class="banner"><div class="grow"><b>${esc(l.name || 'Autostart entry')}</b> also starts gpu-screen-recorder at login.<br><span class="muted small">${esc(l.file)}</span></div>
    <button class="btn" data-legacy="${esc(l.file)}">Disable it</button></div>`).join('');
  const missing = [!sys.ffmpeg && 'ffmpeg', !sys.ffprobe && 'ffprobe'].filter(Boolean);

  $('#settings-form').innerHTML = `
    ${gsrSetupHtml(sys)}
    ${missing.length ? `<div class="banner"><div class="grow"><b>Missing:</b> ${missing.join(', ')}. Install with your distro's package manager. See the README.</div></div>` : ''}
    ${legacy}
    <div class="set-group"><h3>Replay buffer</h3><div class="set-card">
      ${row('Status', '', `<div class="status-line" id="rec-card"></div>`)}
      ${row('Start replay buffer with Rewind', 'Starts recording into the buffer as soon as Rewind starts, at login too if Start at login is on.', sw('r-auto', r.autoStart))}
      ${row('Capture', 'Monitor to record. The portal option lets you pick a window or screen (GNOME, or KDE without KMS permissions).', `<select id="r-target">${targetOpts.join('')}</select>`)}
      ${row('Replay length', 'Seconds kept in the buffer.', `<input type="number" id="r-secs" min="5" max="1800" value="${r.replaySeconds}" style="min-width:100px;width:100px"/>`)}
      ${row('Frame rate', '', `<select id="r-fps">${[30, 60, 90, 120, 144, 165, 240].map((f) => opt(f, f + ' fps', r.fps)).join('')}</select>`)}
      ${row('Quality', '', `<select id="r-quality">${[['medium', 'Medium'], ['high', 'High'], ['very_high', 'Very high'], ['ultra', 'Ultra']].map(([v, l]) => opt(v, l, r.quality)).join('')}</select>`)}
      ${row('Video codec', 'Auto lets gpu-screen-recorder choose (usually H.264, which plays everywhere).', `<select id="r-codec">${[['auto', 'Auto'], ['h264', 'H.264'], ['hevc', 'HEVC'], ['av1', 'AV1']].map(([v, l]) => opt(v, l, r.codec)).join('')}</select>`)}
      ${row('Container', '', `<select id="r-container">${['mp4', 'mkv'].map((v) => opt(v, v, r.container)).join('')}</select>`)}
      ${row('Desktop audio', 'Record what you hear (your default output device).', sw('r-desktop', r.desktopAudio))}
      ${row('Microphone', 'Pick a microphone, or none.', `<select id="r-mic">${micOptions(sys.microphones, r.microphone)}</select><button class="icon-btn" id="r-mic-refresh" title="Refresh device list">⟳</button>`)}
      <div id="r-sep-row">${row('Separate audio tracks', 'Desktop and mic on their own tracks so an editor can mix them. Most players only play the first track.', sw('r-separate', r.separateTracks))}</div>
      ${row('Record cursor', '', sw('r-cursor', r.cursor))}
      ${row('Buffer storage', 'RAM is fastest; disk uses less memory for long buffers.', `<select id="r-storage">${[['ram', 'RAM'], ['disk', 'Disk']].map(([v, l]) => opt(v, l, r.replayStorage)).join('')}</select>`)}
      ${row('Extra arguments', 'Passed to gpu-screen-recorder as-is.', `<input id="r-extra" class="wide" value="${esc(r.extraArgs)}" placeholder="e.g. -bm cbr -q 40000"/>`)}
    </div></div>

    <div class="set-group"><h3>Saving clips</h3><div class="set-card">
      ${row('Clips folder', 'Each category is a sub-folder in here.', `<input id="s-dir" class="wide" value="${esc(s.clipsDir)}"/><button class="btn" id="s-dir-pick">Browse</button>`)}
      ${row('Save shortcut', 'A key that saves a replay from anywhere, even in a game. Your desktop picks and stores the key.', `<div class="status-line" id="hk-ctl"><span class="muted small">Checking…</span></div>`)}
      ${row('Save command', 'For desktops without shortcut support, or your own scripts: bind this command to a key.', `<span class="code">${esc(saveCmd(sys))}</span><button class="btn small" id="copy-cmd">Copy</button>`)}
      ${row('Sound on save', 'Plays a short sound the moment a replay starts saving.', `<input type="range" id="a-vol" min="0" max="1" step="0.05" value="${s.app.soundVolume}" style="min-width:110px;width:110px" title="Volume"/><button class="btn small" id="a-sound-test">Test</button>${sw('a-sound', s.app.sound)}`)}
      ${row('Custom sound', 'WAV/OGG/FLAC file. Leave empty for the built-in chime.', `<input id="a-sound-file" class="wide" value="${esc(s.app.soundFile)}" placeholder="Built-in chime"/><button class="btn" id="a-sound-pick">Browse</button>`)}
      ${row('Notifications', 'Shows a desktop notification when a clip is saved.' + (sys.notifySend ? '' : ' <b>notify-send not found.</b>'), sw('a-notify', s.app.notifications))}
    </div></div>

    <div class="set-group"><h3>Game detection</h3><div class="set-card">
      ${row('Detect running games', 'Checks running processes every few seconds, like Discord does.<br>Detected now: <b id="det-now">…</b> <a href="#" id="det-notgame" hidden>Not a game</a>', sw('d-enabled', d.enabled))}
      ${row('Auto-categorize clips', 'Moves new clips into a folder named after the game.', sw('d-auto', d.autoCategorize))}
      ${row('Steam games', 'Reads the Steam app id of running games (native, Flatpak or Snap Steam).', sw('d-steam', d.steam))}
      ${row('Wine / Proton / Lutris / Heroic', 'Treats running Windows .exe programs as games, named after the executable.', sw('d-wine', d.wine))}
      <div class="set-row" style="display:block">
        <div class="lbl" style="margin-bottom:10px"><b>Custom rules</b><small>If a process name, path or command line contains the text, clips go to that category. Rules come before Steam and Wine detection. Use them for native games, emulators or renaming.</small></div>
        <div class="rules" id="rules"></div>
        <div style="display:flex;gap:8px;margin-top:8px">
          <button class="btn small" id="rule-add">Add rule</button>
          <button class="btn small" id="rule-from-proc">Add from running process…</button>
        </div>
      </div>
      <div class="set-row" style="display:block">
        <div class="lbl" style="margin-bottom:10px"><b>Not games</b><small>Programs that should never count as a game. Common launchers and helpers are already ignored (<a href="#" id="ign-builtin">${sys.builtinIgnore.length} built-in</a>). Tip: click the game name in the top bar and choose <i>Not a game</i>.</small></div>
        <div class="chips" id="ign-chips"></div>
        <div class="muted small" id="ign-builtin-list" hidden style="margin-top:8px"></div>
      </div>
    </div></div>

    <div class="set-group"><h3>Trimming</h3><div class="set-card">
      ${row('Default mode', 'Precise re-encodes and cuts on the exact frame. Fast copies the stream: instant and lossless, but starts on a keyframe.', `<select id="t-mode">${[['precise', 'Precise'], ['fast', 'Fast (lossless)']].map(([v, l]) => opt(v, l, tr.mode)).join('')}</select>`)}
      ${row('After trimming', 'What happens to the original clip.', `<select id="t-after">${[['keep', 'Keep original'], ['trash', 'Move original to trash']].map(([v, l]) => opt(v, l, tr.afterTrim)).join('')}</select>`)}
      ${row('Encoder (precise mode)', 'Auto uses NVENC on NVIDIA, VAAPI on AMD/Intel, and falls back to x264 (CPU).' + (sys.renderNode ? ` VAAPI device: <span class="code">${esc(sys.renderNode)}</span>` : ''), `<select id="t-enc">${[['auto', 'Auto'], ['vaapi', 'VAAPI (AMD / Intel)'], ['nvenc', 'NVENC (NVIDIA)'], ['x264', 'x264 (CPU)']].map(([v, l]) => opt(v, l, tr.encoder)).join('')}</select>`)}
      ${row('Quality', 'Lower is better quality and bigger files (QP / CRF). 18–23 is a good range.', `<input type="number" id="t-q" min="10" max="40" value="${tr.quality}" style="min-width:100px;width:100px"/>`)}
    </div></div>

    <div class="set-group"><h3>App</h3><div class="set-card">
      ${row('Start at login', `Adds Rewind to your desktop's autostart (KDE, GNOME, Xfce, Cinnamon, MATE, LXQt, Budgie…). It starts in the tray. Tiling WMs without XDG autostart: add <span class="code">exec-once = gsr-rewind --background</span> or the equivalent.`, sw('a-login', sys.autostart))}
      ${row('Close to tray', 'Closing the window keeps Rewind (and the replay buffer) running in the tray.', sw('a-tray', s.app.closeToTray))}
      ${row('Session', '', `<span class="muted">${esc(sys.desktop || 'unknown desktop')} · ${esc(sys.session || '?')}</span>`)}
    </div></div>

    <div class="save-bar">
      <button class="btn ghost" id="s-reset">Reset to defaults</button>
      <button class="btn primary" id="s-save">Save settings</button>
    </div>`;

  renderRules(d.rules);
  updateRecorderCard();
  ignoreList = [...d.ignore];
  renderIgnoreChips();
  $('#ign-builtin').addEventListener('click', (e) => {
    e.preventDefault();
    const el = $('#ign-builtin-list');
    el.hidden = !el.hidden;
    el.textContent = sys.builtinIgnore.join(', ');
  });
  const showDetected = (g) => {
    const el = $('#det-now');
    if (!el) return;
    el.textContent = g ? `${g.game} (${g.source})` : 'nothing';
    $('#det-notgame').hidden = !(g && g.source !== 'rule');
  };
  invoke('detect_now').then(showDetected);
  $('#det-notgame').addEventListener('click', async (e) => {
    e.preventDefault();
    await notAGame();
    showDetected(state.game);
  });
  settingsDirty = false;

  const form = $('#settings-form');
  form.oninput = () => { settingsDirty = true; };
  const syncSep = () => {
    const both = $('#r-desktop').checked && $('#r-mic').value !== '';
    $('#r-separate').disabled = !both;
    $('#r-sep-row').style.opacity = both ? '' : '0.45';
  };
  $('#r-desktop').addEventListener('change', syncSep);
  $('#r-mic').addEventListener('change', syncSep);
  syncSep();
  $('#r-mic-refresh').addEventListener('click', async () => {
    const cur = $('#r-mic').value;
    state.sys = await invoke('system_info');
    $('#r-mic').innerHTML = micOptions(state.sys.microphones, cur);
    syncSep();
    toast('Device list refreshed');
  });
  $('#s-dir-pick').addEventListener('click', async () => {
    try {
      const dir = T.dialog?.open
        ? await T.dialog.open({ directory: true, defaultPath: $('#s-dir').value })
        : await invoke('plugin:dialog|open', { options: { directory: true, defaultPath: $('#s-dir').value } });
      if (dir) { $('#s-dir').value = dir; settingsDirty = true; }
    } catch (e) { fail(e); }
  });
  $('#a-sound-test').addEventListener('click', async () => {
    // test with the values currently in the form
    const s2 = structuredClone(state.settings);
    Object.assign(s2.app, { soundVolume: Number(v_('a-vol')), soundFile: v_('a-sound-file').trim() });
    await invoke('save_settings', { settings: s2 }).catch(fail);
    state.settings = s2;
    invoke('test_sound');
  });
  $('#a-sound-pick').addEventListener('click', async () => {
    try {
      const opts = { multiple: false, filters: [{ name: 'Audio', extensions: ['wav', 'ogg', 'oga', 'flac', 'mp3', 'opus'] }] };
      const f = T.dialog?.open ? await T.dialog.open(opts) : await invoke('plugin:dialog|open', { options: opts });
      if (f) { $('#a-sound-file').value = f; settingsDirty = true; }
    } catch (e) { fail(e); }
  });
  $('#copy-cmd').addEventListener('click', () => navigator.clipboard.writeText(saveCmd(sys)).then(() => toast('Copied')));
  renderHotkey();
  wireGsrSetup();
  $('#a-login').addEventListener('change', async (e) => {
    try { e.target.checked = await invoke('set_autostart', { on: e.target.checked }); toast(e.target.checked ? 'Rewind starts at login' : 'Removed from autostart'); } catch (err) { fail(err); }
  });
  $$('[data-legacy]').forEach((b) => b.addEventListener('click', async () => {
    try { await invoke('disable_legacy_autostart', { file: b.dataset.legacy }); toast('Disabled', 'It will not start at next login. The running recorder is still active; use Take over to switch to Rewind now.'); renderSettings(); } catch (e) { fail(e); }
  }));
  $('#rule-add').addEventListener('click', () => { addRuleRow({ match: '', game: '' }); settingsDirty = true; });
  $('#rule-from-proc').addEventListener('click', pickProcessRule);
  $('#s-save').addEventListener('click', saveSettings);
  $('#s-reset').addEventListener('click', async () => {
    if (!(await confirmBox('Reset all settings?', 'Your clips and categories stay as they are.', 'Reset', true))) return;
    const def = await invoke('default_settings');
    await invoke('save_settings', { settings: def }).catch(fail);
    renderSettings();
  });
}

function renderRules(rules) {
  $('#rules').innerHTML = '';
  rules.forEach(addRuleRow);
}
function addRuleRow(r) {
  const div = document.createElement('div');
  div.className = 'rule-row';
  div.innerHTML = `<input class="r-match" placeholder="Process contains… (e.g. java, cs2, yuzu)" value="${esc(r.match)}"/><input class="r-game" placeholder="Category (e.g. Minecraft)" value="${esc(r.game)}"/><button class="icon-btn" title="Remove">✕</button>`;
  div.querySelector('button').addEventListener('click', () => { div.remove(); settingsDirty = true; });
  $('#rules').appendChild(div);
  return div;
}
/** Running-process picker; typing a name and pressing OK works too. */
async function pickProcess(title, placeholder = 'Filter processes…', allowText = true) {
  const procs = await invoke('list_processes');
  const html = `<input id="dlg-input" placeholder="${esc(placeholder)}"/><div class="pick-list" id="proc-list"></div>`;
  return dialog({
    title, html, okText: allowText ? 'Add' : null,
    value: () => $('#dlg-input').value.trim() || null,
    onOpen: (close) => {
      const render = () => {
        const q = $('#dlg-input').value.toLowerCase();
        $('#proc-list').innerHTML = procs.filter((p) => !q || p.name.toLowerCase().includes(q) || p.exe.toLowerCase().includes(q)).slice(0, 200)
          .map((p) => `<button class="side-item" data-v="${esc(p.name)}" title="${esc(p.exe)}"><span>${esc(p.name)}</span></button>`).join('');
        $$('#proc-list button').forEach((b) => b.addEventListener('click', () => close(b.dataset.v)));
      };
      $('#dlg-input').addEventListener('input', render);
      render();
    },
  });
}
async function pickProcessRule() {
  const chosen = await pickProcess('Pick a running process', 'Filter processes…', false);
  if (!chosen) return;
  const row = addRuleRow({ match: chosen, game: chosen.replace(/\.exe$/i, '') });
  row.querySelector('.r-game').focus();
  row.querySelector('.r-game').select();
  settingsDirty = true;
}

function updateRecorderCard() {
  const el = $('#rec-card');
  if (!el) return;
  const s = state.status;
  if (!s) return;
  const map = {
    running: ['ok', `Recording into a ${s.replaySeconds}s buffer (pid ${s.pid})`, `<button class="btn small" data-rec="restart">Restart</button><button class="btn small" data-rec="stop">Stop</button>`],
    external: ['warn', `Started outside Rewind (pid ${s.pid})`, `<button class="btn small primary" data-rec="takeover">Take over</button>`],
    stopped: [s.error ? 'bad' : '', s.error ? 'Stopped. ' + s.error : 'Stopped', `<button class="btn small primary" data-rec="start">Start</button>`],
    missing: ['bad', 'gpu-screen-recorder is not installed', `<button class="btn small primary" data-rec="setup">Set up</button>`],
  }[s.state] || ['', s.state, ''];
  el.innerHTML = `<span class="status-dot ${map[0]}"></span><span class="muted small" style="max-width:380px">${esc(map[1])}</span>${map[2]}`;
  $$('[data-rec]', el).forEach((b) => b.addEventListener('click', async () => {
    if (b.dataset.rec === 'setup') { $('#gsr-setup')?.scrollIntoView({ behavior: 'smooth', block: 'center' }); return; }
    const cmd = { start: 'recorder_start', stop: 'recorder_stop', restart: 'recorder_restart', takeover: 'recorder_take_over' }[b.dataset.rec];
    try { await invoke(cmd); } catch (e) { fail(e); }
  }));
}

async function saveSettings() {
  const s = structuredClone(state.settings);
  const v = (id) => $('#' + id).value;
  const c = (id) => $('#' + id).checked;
  Object.assign(s.recorder, {
    autoStart: c('r-auto'), captureTarget: v('r-target'), replaySeconds: Math.max(5, parseInt(v('r-secs')) || 90),
    fps: parseInt(v('r-fps')), quality: v('r-quality'), codec: v('r-codec'), container: v('r-container'),
    desktopAudio: c('r-desktop'), microphone: v('r-mic'), separateTracks: c('r-separate'), cursor: c('r-cursor'), replayStorage: v('r-storage'),
    extraArgs: v('r-extra'),
  });
  s.clipsDir = v('s-dir').trim();
  s.app.notifications = c('a-notify');
  s.app.sound = c('a-sound');
  s.app.soundVolume = Number(v('a-vol'));
  s.app.soundFile = v('a-sound-file').trim();
  s.app.closeToTray = c('a-tray');
  Object.assign(s.detection, {
    enabled: c('d-enabled'), autoCategorize: c('d-auto'), steam: c('d-steam'), wine: c('d-wine'),
    ignore: [...ignoreList],
    rules: $$('#rules .rule-row').map((r) => ({ match: r.querySelector('.r-match').value.trim(), game: r.querySelector('.r-game').value.trim() })).filter((r) => r.match && r.game),
  });
  Object.assign(s.trim, { mode: v('t-mode'), afterTrim: v('t-after'), encoder: v('t-enc'), quality: parseInt(v('t-q')) || 20 });
  try {
    const needsRestart = await invoke('save_settings', { settings: s });
    state.settings = s;
    settingsDirty = false;
    if (needsRestart) {
      if (await confirmBox('Restart the replay buffer?', 'Recorder settings changed. Restarting applies them now, but whatever is in the current buffer is lost.', 'Restart now')) {
        await invoke('recorder_restart').catch(fail);
      }
    }
    toast('Settings saved');
    loadLibrary();
  } catch (e) { fail(e); }
}

// ------------------------------------------------------------------ events from the backend
listen('recorder-status', (e) => { state.status = e.payload; renderStatus(); });
listen('game-detected', (e) => { state.game = e.payload; renderGame(); });
listen('library-changed', refreshLibrary);
listen('settings-changed', async () => {
  state.settings = await invoke('get_settings');
  if (state.tab === 'settings' && !settingsDirty) renderSettings();
});
listen('hotkey-changed', (e) => {
  state.hotkey = { ...(state.hotkey || {}), trigger: e.payload };
  renderSaveTitle();
  if (state.tab === 'settings') renderHotkey();
});
listen('clip-saved', (e) => toast('Replay saved', [e.payload.game, e.payload.path.split('/').pop()].filter(Boolean).join(' · ')));
listen('durations', (e) => {
  for (const [path, d] of Object.entries(e.payload)) {
    const c = clipByPath(path);
    if (c) c.duration = d;
    $$(`[data-dur="${CSS.escape(path)}"]`).forEach((el) => { el.textContent = fmtTime(d, 0); });
  }
});
listen('trim-progress', (e) => {
  if (state.trim.clip?.path === e.payload.path) $('#trim-progress div').style.width = (e.payload.progress * 100).toFixed(1) + '%';
});

// ------------------------------------------------------------------ boot
(async function boot() {
  try {
    mediaBase = await invoke('media_base');
    state.settings = await invoke('get_settings');
    state.status = await invoke('recorder_status');
    state.game = await invoke('current_game');
  } catch (e) { fail(e); }
  renderStatus();
  renderGame();
  invoke('hotkey_status').then((h) => { state.hotkey = h; renderSaveTitle(); }).catch(() => {});
  await loadLibrary();
})();
window.setTab = setTab;
