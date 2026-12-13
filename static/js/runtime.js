const syncTemporary = () => {
  temporaryMode = !chatId && (temporaryOnly || tempToggle.checked);
  if (temporaryOnly && !chatId) {
    tempToggle.checked = true;
    tempToggle.disabled = true;
  }
  attachBtn.disabled = temporaryMode;
  sharedUploadBtn.disabled = temporaryMode;
  titleInput.readOnly = temporaryMode;
  if (!chatId) titleInput.value = temporaryMode ? 'Temporary chat' : 'New chat';
};
tempToggle.checked = temporaryOnly && !chatId;
syncTemporary();
tempToggle.addEventListener('change', syncTemporary);
window.addEventListener('pagehide', () => {
  if (!temporaryMode) return;
  controller?.abort();
  temporaryHistory = [];
  messagesEl.replaceChildren();
  tokenEstimate.textContent = '0';
  showEmptyState();
  input.value = '';
  sysInput.value = '';
});
window.addEventListener('pageshow', (event) => {
  if (event.persisted && temporaryMode) {
    tempToggle.checked = temporaryOnly && !chatId;
    tempToggle.disabled = temporaryOnly && !chatId;
    syncTemporary();
    syncFolderSearch();
  }
});

profilePill?.addEventListener('click', () => {
  if (narrowLayout.matches) setDrawer(runtimePanel);
  profileSelect?.focus();
});

profileSelect?.addEventListener('change', async () => {
  if (controller) {
    profileSelect.value = activeProfile;
    return;
  }
  const next = profileSelect.value;
  profileSelect.disabled = true;
  showError('');
  try {
    const res = await apiJson('/api/profile', 'POST', {
      profile: next,
      chat_id: chatId || null,
    });
    location.assign(res.redirect || '/');
  } catch (err) {
    profileSelect.value = activeProfile;
    profileSelect.disabled = false;
    showError(err.message);
  }
});

const refreshSchedules = async () => {
  const res = await fetch('/api/schedules');
  if (!res.ok) throw new Error(`Could not load schedules (HTTP ${res.status}).`);
  scheduleList.innerHTML = await res.text();
  for (const time of scheduleList.querySelectorAll('time')) time.textContent = new Date(time.dateTime).toLocaleString();
};
schedules.addEventListener('toggle', () => {
  if (schedules.open) refreshSchedules().catch((err) => showError(err.message));
});
scheduleForm?.addEventListener('submit', async (event) => {
  event.preventDefault();
  if (temporaryMode) { showError('Leave temporary chat before scheduling a prompt.'); return; }
  const data = new FormData(scheduleForm);
  const submit = scheduleForm.querySelector('button');
  submit.disabled = true;
  try {
    await apiJson('/api/schedules', 'POST', {
      profile: activeProfile || null,
      prompt: data.get('prompt'), run_at: new Date(data.get('run_at')).toISOString(),
      every_minutes: data.get('every_minutes') ? Number(data.get('every_minutes')) : null,
      model: modelSelect?.value || null, reasoning: reasoningSelect?.value ?? null,
    });
    scheduleForm.reset();
    await refreshSchedules();
  } catch (err) { showError(err.message); }
  finally { submit.disabled = false; }
});

const updateMcpCount = () => {
  if (!mcpActiveCount) return;
  mcpActiveCount.textContent = String(document.querySelectorAll('.mcp-toggle:checked').length);
};

const saveMcpKeyInput = async (inputEl, saveBtn) => {
  const val = inputEl.value.trim();
  if (!val) return;
  await apiJson('/api/mcp', 'POST', { profile: activeProfile || null, name: inputEl.dataset.mcp, auth_key: val });
  inputEl.value = '';
  inputEl.placeholder = 'Key set (type to update)';
  const row = inputEl.closest('.mcp-row');
  const clearB = row?.querySelector('.mcp-clear-key');
  if (clearB) clearB.hidden = false;
  if (saveBtn) flashBtn(saveBtn, 'Saved');
};

const flushPendingMcpKeys = async () => {
  for (const inputEl of document.querySelectorAll('.mcp-key')) {
    if (inputEl.value.trim()) await saveMcpKeyInput(inputEl, inputEl.closest('.mcp-row')?.querySelector('.mcp-save-btn'));
  }
};

const syncFolderSearch = () => {
  if (!folderSearch) return;
  const folder = temporaryMode ? '' : folderSelect?.value;
  $('root-search-label').hidden = !!folder || temporaryMode;
  $('folder-search').hidden = !folder;
  folderSearch.value = folder ? folderSelect.selectedOptions[0].dataset.searchScope : 'off';
};
tempToggle.addEventListener('change', syncFolderSearch);
syncFolderSearch();
folderSearch?.addEventListener('change', async () => {
  const option = folderSelect.selectedOptions[0], scope = folderSearch.value;
  if (!option.value) return;
  folderSearch.disabled = true;
  const save = apiJson('/api/folders/search', 'PATCH', { profile: activeProfile || null, name: option.value, scope });
  pendingToolSaves.add(save);
  try { await save; option.dataset.searchScope = scope; }
  catch (err) { showError(err.message); }
  finally {
    pendingToolSaves.delete(save);
    folderSearch.disabled = false;
    syncFolderSearch();
  }
});

runtimePanel.addEventListener('change', async ({ target }) => {
  if (!target.matches('.tool-toggle, .mcp-toggle')) return;
  const { tool, mcp } = target.dataset;
  const enabled = target.checked;
  showError('');
  target.disabled = true;
  const save = apiJson(tool ? '/api/tools' : '/api/mcp', 'POST', { profile: activeProfile || null, name: tool || mcp, enabled }, true);
  pendingToolSaves.add(save);
  try { await save; }
  catch (err) { target.checked = !enabled; showError(err.message); }
  finally {
    pendingToolSaves.delete(save);
    target.disabled = false;
    if (mcp) updateMcpCount();
  }
});

document.addEventListener('keydown', async (e) => {
  if (e.key === 'Enter' && e.target.classList.contains('mcp-key')) {
    e.preventDefault();
    try { await saveMcpKeyInput(e.target, e.target.closest('.mcp-row')?.querySelector('.mcp-save-btn')); }
    catch (err) { showError(err.message); }
  }
});

const syncModelMeta = (useInitial) => {
  const opt = modelSelect && modelSelect.selectedOptions[0];
  if (!opt) return;
  modelTagsEl.replaceChildren(
    ...JSON.parse(opt.dataset.tags || '[]').map(([k, v]) => el('span', 'tag', k === 'price' ? v : `${k}: ${v}`))
  );
  const rTags = JSON.parse(opt.dataset.reasoning || '[]');
  const desired = useInitial ? (reasoningSelect.dataset.initial || '') : (opt.dataset.defaultReasoning || '');
  reasoningSelect.replaceChildren();
  reasoningGroup.hidden = !rTags.length;
  if (!rTags.length) return;
  reasoningSelect.append(new Option('auto', ''), ...rTags.map((r) => new Option(r, r)));
  reasoningSelect.value = rTags.includes(desired) ? desired : '';
};

const persistSelection = async () => {
  if (temporaryMode) return;
  const model = modelSelect ? modelSelect.value : '';
  const reasoning = reasoningSelect?.value || '';
  try {
    if (chatId) await apiJson(`/api/chats/${encodeURIComponent(chatId)}`, 'PATCH', { model, reasoning });
    else await apiJson('/api/preferences', 'POST', { profile: activeProfile || null, model, reasoning });
  } catch (e) { showError(e.message); }
};

if (modelSelect) {
  syncModelMeta(true);
  modelSelect.addEventListener('change', () => { syncModelMeta(false); persistSelection(); });
}
if (reasoningSelect) reasoningSelect.addEventListener('change', persistSelection);

if (saveSysBtn && sysInput) {
  saveSysBtn.addEventListener('click', async () => {
    if (!chatId) return;
    try {
      await apiJson(`/api/chats/${encodeURIComponent(chatId)}`, 'PATCH', { system_prompt: sysInput.value });
      flashBtn(saveSysBtn, 'Saved');
    } catch (err) { showError(err.message); }
  });
}
if (stopBtn) stopBtn.addEventListener('click', () => controller && controller.abort());
if (compactBtn) {
  compactBtn.addEventListener('click', async () => {
    if (!chatId || controller) return;
    showError('');
    const prev = compactBtn.textContent;
    compactBtn.textContent = 'Compacting…';
    compactBtn.disabled = true;
    try {
      const res = await apiJson(`/api/chats/${encodeURIComponent(chatId)}/compact`, 'POST');
      messagesEl.replaceChildren(
        createMsgNode('user', res.user_msg),
        createMsgNode('assistant', res.assistant_msg),
      );
      tokenEstimate.textContent = res.estimated_tokens;
      scrollBottom();
    } catch (err) {
      showError(err.message);
    } finally {
      compactBtn.textContent = prev;
      compactBtn.disabled = false;
    }
  });
}
