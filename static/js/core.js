const $ = (id) => document.getElementById(id);
const el = (tag, cls, text) => {
  const n = document.createElement(tag);
  if (cls) n.className = cls;
  if (text != null) n.textContent = text;
  return n;
};
const apiJson = async (url, method, body, keepalive = false) => {
  const res = await fetch(url, {
    method,
    headers: { 'content-type': 'application/json' },
    body: body ? JSON.stringify(body) : undefined,
    keepalive,
  });
  if (!res.ok) {
    const data = await res.json().catch(() => ({}));
    throw new Error(data.error || `HTTP ${res.status}`);
  }
  return res.status === 204 ? null : res.json();
};

document.addEventListener('click', async (e) => {
  const btn = e.target.closest('[data-action="logout"]');
  if (!btn) return;
  btn.disabled = true;
  try {
    const result = await apiJson('/auth/logout', 'POST');
    location.assign(result.url);
  } catch (err) {
    const banner = $('runtime-error') || $('error-banner');
    if (banner) { banner.textContent = err.message; banner.hidden = false; }
    btn.disabled = false;
  }
});

const app = $('app');
if (!app) return;

let chatId = app.dataset.chatId || '';
const activeProfile = app.dataset.profile || '';
const temporaryOnly = app.dataset.temporaryOnly === 'true';
let controller = null;
let staged = [];
let temporaryHistory = [];
let pendingReplyChat = '';
let temporaryMode = false;
let openDrawer = null;

const mainPane = $('main-pane'), sidebar = $('sidebar'), backdrop = $('backdrop'), menuBtn = $('menu-btn');
const runtimePanel = $('runtime-panel'), runtimeBtn = $('runtime-btn'), runtimeError = $('runtime-error');
const messagesEl = $('messages'), errorEl = $('error-banner');
const tokenEstimate = $('token-estimate');
const form = $('composer'), input = $('prompt-input');
const sendBtn = $('send-btn'), stopBtn = $('stop-btn');
const attachBtn = $('attach-btn'), fileInput = $('file-input'), attSlot = $('attachment-slot');
const sharedList = $('shared-list'), sharedCount = $('shared-count'), sharedBar = $('shared-bar');
const sharedUploadBtn = $('shared-upload-btn'), sharedFileInput = $('shared-file-input');
const mcpActiveCount = $('mcp-active-count');
const profileSelect = $('profile-select'), profilePill = $('profile-pill');
const modelSelect = $('model-select'), modelTagsEl = $('model-tags');
const reasoningGroup = $('reasoning-group'), reasoningSelect = $('reasoning-select');
const compactBtn = $('compact-btn');
const tempToggle = $('temporary-chat');
const schedules = $('schedules'), scheduleForm = $('schedule-form'), scheduleList = $('schedule-list');
const titleInput = $('chat-title'), folderSelect = $('chat-folder');
const folderSearch = $('folder-search-scope');
const sysInput = $('system-prompt'), saveSysBtn = $('save-sys');
const newFolderBtn = $('new-folder-btn'), folderForm = $('folder-form'), folderNameInput = $('folder-name-input');
const pendingToolSaves = new Set();

const showError = (msg) => {
  const inRuntime = runtimePanel.classList.contains('open');
  errorEl.textContent = inRuntime ? '' : msg;
  runtimeError.textContent = inRuntime ? msg : '';
  errorEl.hidden = inRuntime || !msg;
  runtimeError.hidden = !inRuntime || !msg;
};
const scrollBottom = () => { messagesEl.scrollTop = messagesEl.scrollHeight; };
const showEmptyState = () => {
  if (!messagesEl.querySelector('.msg, #empty-state')) {
    const empty = el('div', 'empty-state', app.dataset.welcomeMessage);
    empty.id = 'empty-state';
    messagesEl.append(empty);
  }
};
const flashBtn = (btn, label) => {
  const orig = btn.textContent;
  btn.textContent = label;
  setTimeout(() => { btn.textContent = orig; }, 900);
};
const fmtBytes = (n) => n >= 1048576 ? `${(n / 1048576).toFixed(1)} MB` : n >= 1024 ? `${(n / 1024).toFixed(1)} KB` : `${n} B`;
const fmtMsgTime = (value) => {
  const d = new Date(value);
  return Number.isNaN(d.getTime()) ? '' : d.toLocaleString(undefined, { month: 'short', day: 'numeric', hour: '2-digit', minute: '2-digit' });
};
const setMsgTime = (node, value) => {
  const d = new Date(value);
  if (Number.isNaN(d.getTime())) return;
  let time = node.querySelector('.msg-time');
  if (!time) {
    time = el('time', 'msg-time');
    node.querySelector('.msg-role')?.append(time);
  }
  time.dateTime = d.toISOString();
  time.textContent = fmtMsgTime(d);
};
for (const time of messagesEl.querySelectorAll('time.msg-time')) {
  const text = fmtMsgTime(time.dateTime);
  if (text) time.textContent = text;
}
const fileHref = (cid, name) => `/api/chats/${encodeURIComponent(cid)}/files/${encodeURIComponent(name)}`;
