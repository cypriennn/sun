const narrowLayout = matchMedia('(max-width: 1024px)');
const setDrawer = (next, restoreFocus = true) => {
  const previous = openDrawer;
  openDrawer = next;
  sidebar.classList.toggle('open', next === sidebar);
  runtimePanel.classList.toggle('open', next === runtimePanel);
  menuBtn.setAttribute('aria-expanded', next === sidebar);
  runtimeBtn.setAttribute('aria-expanded', next === runtimePanel);
  backdrop.classList.toggle('open', !!next);
  mainPane.inert = !!next;
  sidebar.inert = next === runtimePanel;
  runtimePanel.inert = next === sidebar;
  if (next) next.focus({ preventScroll: true });
  else if (previous && restoreFocus) (previous === sidebar ? menuBtn : runtimeBtn).focus();
};
menuBtn.addEventListener('click', () => setDrawer(sidebar));
runtimeBtn.addEventListener('click', () => setDrawer(runtimePanel));
$('runtime-close').addEventListener('click', () => setDrawer(null));
backdrop.addEventListener('click', () => setDrawer(null));
document.addEventListener('keydown', (e) => {
  if (e.key === 'Escape' && openDrawer) setDrawer(null);
});
narrowLayout.addEventListener('change', () => { if (openDrawer) setDrawer(null, false); });

const openFoldersKey = 'sun-open-folders';
const readOpenFolders = () => {
  try {
    const parsed = JSON.parse(localStorage.getItem(openFoldersKey));
    return Array.isArray(parsed) ? new Set(parsed) : null;
  } catch { return null; }
};
const writeOpenFolders = (names) => {
  try { localStorage.setItem(openFoldersKey, JSON.stringify([...names])); } catch {}
};
const saveOpenFolders = () => writeOpenFolders(
  [...document.querySelectorAll('.folder[open]')].map((d) => d.dataset.folder),
);
{
  const folders = [...document.querySelectorAll('.folder')];
  const saved = readOpenFolders();
  if (saved) for (const d of folders) d.open = saved.has(d.dataset.folder);
  for (const d of folders) d.addEventListener('toggle', saveOpenFolders);
}

const months = ['January', 'February', 'March', 'April', 'May', 'June', 'July', 'August', 'September', 'October', 'November', 'December'];
const dayNum = (d) => Date.UTC(d.getFullYear(), d.getMonth(), d.getDate()) / 86400000;
const chatGroupLabel = (ts, now = new Date()) => {
  if (ts === '' || ts == null) return '';
  const d = new Date(Number(ts));
  if (Number.isNaN(d.getTime())) return '';
  const days = dayNum(now) - dayNum(d);
  if (days <= 0) return 'Today';
  if (days === 1) return 'Yesterday';
  if (days <= 7) return 'Last 7 days';
  if (days <= 30) return 'Last 30 days';
  return d.getFullYear() === now.getFullYear() ? months[d.getMonth()] : `${months[d.getMonth()]} ${d.getFullYear()}`;
};
const syncChatGroups = (list) => {
  if (!list) return;
  const now = new Date();
  list.querySelectorAll('.chat-group').forEach((n) => n.remove());
  let last = '';
  for (const item of list.querySelectorAll('.chat-item')) {
    const label = chatGroupLabel(item.dataset.updatedAt, now);
    if (label && label !== last) {
      item.before(el('div', 'chat-group', label));
      last = label;
    }
  }
};
for (const list of document.querySelectorAll('#root-chats, .folder > div')) syncChatGroups(list);

const ensureSidebarEntry = (id, title, folder) => {
  const list = folder ? document.querySelector(`.folder[data-folder="${CSS.escape(folder)}"] > div`) : $('root-chats');
  if (!list) return;
  const now = String(Date.now());
  const existing = document.querySelector(`.chat-item[data-chat-id="${CSS.escape(id)}"]`);
  if (existing) {
    const prev = existing.parentElement;
    existing.querySelector('.chat-link').textContent = title;
    existing.dataset.updatedAt = now;
    list.prepend(existing);
    syncChatGroups(list);
    if (prev && prev !== list) syncChatGroups(prev);
    return;
  }
  document.querySelectorAll('.chat-item.active').forEach((n) => n.classList.remove('active'));
  const row = el('div', 'chat-item active');
  row.dataset.chatId = id;
  row.dataset.updatedAt = now;
  const a = el('a', 'chat-link', title);
  a.href = `/c/${encodeURIComponent(id)}`;
  const btns = el('span', 'row-btns');
  const del = el('button', 'icon-btn danger', '×');
  del.type = 'button';
  del.dataset.action = 'delete-chat';
  del.dataset.id = id;
  del.title = 'Delete chat';
  btns.append(del);
  row.append(a, btns);
  list.prepend(row);
  syncChatGroups(list);
};

const activateChat = (id, title, folder) => {
  if (!chatId && id) {
    chatId = id;
    app.dataset.chatId = id;
    if (saveSysBtn) saveSysBtn.hidden = false;
    compactBtn.disabled = false;
    $('temporary-label').hidden = true;
    if (folderSelect) folderSelect.value = folder || '';
    syncFolderSearch();
    history.replaceState(null, '', `/c/${encodeURIComponent(id)}`);
  }
  if (title && titleInput) titleInput.value = title;
  ensureSidebarEntry(id, title || 'New chat', folder);
};

const ensureChat = async () => {
  if (chatId) return chatId;
  const folder = folderSelect ? (folderSelect.value || null) : null;
  const created = await apiJson('/api/chats', 'POST', { folder, profile: activeProfile || null });
  activateChat(created.id, created.title, created.folder);
  return created.id;
};

if (newFolderBtn && folderForm) {
  newFolderBtn.addEventListener('click', () => {
    folderForm.hidden = !folderForm.hidden;
    if (!folderForm.hidden) folderNameInput.focus();
  });
  folderForm.addEventListener('submit', async (e) => {
    e.preventDefault();
    const name = folderNameInput.value.trim();
    if (!name) return;
    try { await apiJson('/api/folders', 'POST', { name }); location.reload(); }
    catch (err) { showError(err.message); }
  });
}

if (titleInput) {
  titleInput.addEventListener('change', async () => {
    const title = titleInput.value.trim();
    if (!chatId || !title) return;
    try {
      await apiJson(`/api/chats/${encodeURIComponent(chatId)}`, 'PATCH', { title });
      const link = document.querySelector(`.chat-item[data-chat-id="${CSS.escape(chatId)}"] .chat-link`);
      if (link) link.textContent = title;
    } catch (err) { showError(err.message); }
  });
}

if (folderSelect) {
  let savedFolder = folderSelect.value;
  folderSelect.addEventListener('change', async () => {
    if (!chatId) { savedFolder = folderSelect.value; syncFolderSearch(); return; }
    folderSelect.disabled = true;
    const move = apiJson(`/api/chats/${encodeURIComponent(chatId)}`, 'PATCH', { folder: folderSelect.value });
    pendingToolSaves.add(move);
    try { await move; savedFolder = folderSelect.value; location.reload(); }
    catch (err) { folderSelect.value = savedFolder; showError(err.message); }
    finally { pendingToolSaves.delete(move); folderSelect.disabled = false; syncFolderSearch(); }
  });
}
