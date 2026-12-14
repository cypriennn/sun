document.addEventListener('click', async (e) => {
  const copyCodeBtn = e.target.closest('.copy-code');
  if (copyCodeBtn) {
    const codeEl = copyCodeBtn.closest('.code-block')?.querySelector('pre code');
    if (codeEl) { await navigator.clipboard.writeText(codeEl.textContent || ''); flashBtn(copyCodeBtn, 'Copied'); }
    return;
  }
  const btn = e.target.closest('[data-action]');
  if (!btn) return;
  const act = btn.dataset.action, msgEl = btn.closest('.msg');
  if (act === 'copy-msg' && msgEl) {
    await navigator.clipboard.writeText(msgEl.querySelector('.msg-raw')?.value || '');
    flashBtn(btn, 'Copied');
  } else if (act === 'delete-msg' && msgEl && !controller && (chatId || temporaryMode)) {
    if (!confirm('Delete this message?')) return;
    btn.disabled = true;
    const id = msgEl.dataset.msgId;
    try {
      if (temporaryMode) {
        temporaryHistory = temporaryHistory.filter((message) => message.id !== id);
        const encoder = new TextEncoder();
        const bytes = temporaryHistory.reduce((sum, message) => sum + encoder.encode(message.content).length, 0);
        tokenEstimate.textContent = Math.ceil(bytes / 4);
      } else {
        const result = await apiJson(`/api/chats/${encodeURIComponent(chatId)}/messages/${encodeURIComponent(id)}`, 'DELETE');
        tokenEstimate.textContent = result.estimated_tokens;
      }
      msgEl.remove();
      showEmptyState();
    } catch (err) { showError(err.message); btn.disabled = false; }
  } else if (act === 'fork-chat' && msgEl && chatId && !controller) {
    btn.disabled = true;
    try {
      const fork = await apiJson(`/api/chats/${encodeURIComponent(chatId)}/fork`, 'POST', { through: msgEl.dataset.msgId });
      location.href = `/c/${encodeURIComponent(fork.id)}`;
    } catch (err) { showError(err.message); btn.disabled = false; }
  } else if (act === 'delete-schedule') {
    try { await apiJson(`/api/schedules/${encodeURIComponent(btn.dataset.id)}`, 'DELETE'); await refreshSchedules(); }
    catch (err) { showError(err.message); }
  } else if (act === 'retry-msg' && msgEl && !controller) {
    await runStream({ type: 'retry', message_id: msgEl.dataset.msgId }, msgEl);
  } else if (act === 'edit-msg' && msgEl && !controller && !msgEl.querySelector('.edit-box')) {
    const bodyEl = msgEl.querySelector('.msg-body');
    const box = el('div', 'edit-box'), ta = el('textarea'), btns = el('div');
    const saveB = el('button', '', 'Save & Send'), cancelB = el('button', '', 'Cancel');
    saveB.type = cancelB.type = 'button';
    ta.value = msgEl.querySelector('.msg-raw')?.value || '';
    btns.append(saveB, cancelB);
    box.append(ta, btns);
    bodyEl.hidden = true;
    bodyEl.after(box);
    ta.focus();
    cancelB.addEventListener('click', () => { box.remove(); bodyEl.hidden = false; });
    saveB.addEventListener('click', async () => {
      const nextText = ta.value.trim();
      if (!nextText) return;
      box.remove();
      bodyEl.hidden = false;
      await runStream({ type: 'edit', message_id: msgEl.dataset.msgId, content: nextText }, msgEl);
    });
  } else if (act === 'save-mcp-key') {
    const inputEl = btn.closest('.mcp-row')?.querySelector('.mcp-key');
    if (inputEl) {
      try { await saveMcpKeyInput(inputEl, btn); }
      catch (err) { showError(err.message); }
    }
  } else if (act === 'clear-mcp-key') {
    const name = btn.dataset.mcp;
    try {
      await apiJson('/api/mcp', 'POST', { profile: activeProfile || null, name, auth_key: '' });
      btn.hidden = true;
      const inputEl = btn.closest('.mcp-row')?.querySelector('.mcp-key');
      if (inputEl) { inputEl.value = ''; inputEl.placeholder = 'Bearer auth key'; }
    } catch (err) { showError(err.message); }
  } else if (act === 'connect-mcp-oauth' || act === 'disconnect-mcp-oauth') {
    const url = `/api/mcp/${encodeURIComponent(btn.dataset.mcp)}/oauth`;
    btn.disabled = true;
    try {
      if (act === 'connect-mcp-oauth') {
        const result = await apiJson(url, 'POST', { chat_id: chatId || null, profile: activeProfile || null });
        location.assign(result.url);
      } else {
        const query = activeProfile ? `?profile=${encodeURIComponent(activeProfile)}` : '';
        await apiJson(`${url}${query}`, 'DELETE');
        location.reload();
      }
    } catch (err) { showError(err.message); btn.disabled = false; }
  } else if (act === 'attach-shared') {
    const name = btn.dataset.name;
    if (name && !staged.includes(name)) {
      staged.push(name);
      renderStaged();
      if (openDrawer === runtimePanel) setDrawer(null, false);
      input.focus();
    }
  } else if (act === 'delete-shared') {
    const name = btn.dataset.name;
    if (!chatId || !name) return;
    try {
      await apiJson(fileHref(chatId, name), 'DELETE');
      staged = staged.filter((s) => s !== name);
      renderStaged();
      await refreshShared();
    } catch (err) { showError(err.message); }
  } else if (act === 'delete-chat') {
    e.preventDefault();
    await apiJson(`/api/chats/${encodeURIComponent(btn.dataset.id)}`, 'DELETE');
    location.href = chatId === btn.dataset.id ? '/' : location.pathname;
  } else if (act === 'new-in-folder') {
    e.preventDefault(); e.stopPropagation();
    const folder = btn.dataset.folder;
    try {
      const created = await apiJson('/api/chats', 'POST', { folder, profile: activeProfile || null });
      const open = readOpenFolders();
      if (open) { open.add(folder); writeOpenFolders(open); }
      location.href = `/c/${encodeURIComponent(created.id)}`;
    } catch (err) { showError(err.message); }
  } else if (act === 'rename-folder') {
    e.preventDefault(); e.stopPropagation();
    const oldName = btn.dataset.folder;
    const newName = prompt('Rename folder:', oldName);
    if (newName && newName.trim() && newName.trim() !== oldName) {
      const nextName = newName.trim();
      await apiJson('/api/folders', 'PATCH', { old_name: oldName, new_name: nextName });
      const open = readOpenFolders();
      if (open?.delete(oldName)) { open.add(nextName); writeOpenFolders(open); }
      location.reload();
    }
  } else if (act === 'delete-folder') {
    e.preventDefault(); e.stopPropagation();
    await apiJson('/api/folders', 'DELETE', { name: btn.dataset.folder });
    const open = readOpenFolders();
    if (open?.delete(btn.dataset.folder)) writeOpenFolders(open);
    location.reload();
  }
});

if (input && form) {
  const resize = () => { input.style.height = 'auto'; input.style.height = `${Math.min(input.scrollHeight, 200)}px`; };
  input.addEventListener('input', resize);
  input.addEventListener('keydown', (e) => { if (e.key === 'Enter' && !e.shiftKey) { e.preventDefault(); form.requestSubmit(); } });
  form.addEventListener('submit', async (e) => {
    e.preventDefault();
    if (controller || activeUploads) return;
    const content = input.value.trim();
    if (!content && !staged.length) return;
    const attachments = [...staged];
    staged = [];
    renderStaged();
    input.value = '';
    resize();
    await runStream({ type: 'send', content, attachments }, null);
  });
}
scrollBottom();
