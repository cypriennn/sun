const renderStaged = () => {
  attSlot.replaceChildren();
  attSlot.hidden = !staged.length;
  for (const name of staged) {
    const chip = el('span', 'shared-item');
    const rm = el('button', 'icon-btn danger', '×');
    rm.type = 'button';
    rm.addEventListener('click', () => {
      staged = staged.filter((s) => s !== name);
      renderStaged();
    });
    chip.append(el('span', 'shared-link', name), rm);
    attSlot.append(chip);
  }
};

const renderSharedItems = (items) => {
  sharedList.replaceChildren();
  sharedCount.textContent = String(items.length);
  for (const sf of items) {
    const row = el('div', 'shared-item');
    row.dataset.name = sf.name;
    const link = el('a', 'shared-link', sf.name);
    link.href = fileHref(chatId, sf.name);
    link.download = sf.name;
    const sizePrefix = sf.kind === 'image' ? 'vision · ' : sf.kind === 'file' ? 'file · ' : '';
    const addB = el('button', 'icon-btn', '+');
    addB.type = 'button';
    addB.dataset.action = 'attach-shared';
    addB.dataset.name = sf.name;
    const delB = el('button', 'icon-btn danger', '×');
    delB.type = 'button';
    delB.dataset.action = 'delete-shared';
    delB.dataset.name = sf.name;
    row.append(link, el('span', 'tag', sizePrefix + fmtBytes(sf.size)), addB, delB);
    sharedList.append(row);
  }
};

const refreshShared = async () => {
  if (!chatId) return;
  const items = await apiJson(`/api/chats/${encodeURIComponent(chatId)}/files`, 'GET');
  renderSharedItems(items);
};

let uploadQueue = Promise.resolve();
let activeUploads = 0;

const uploadFiles = (files, stageForMsg) => {
  const batch = [...(files || [])];
  if (!batch.length) return;
  if (temporaryMode) { showError('Temporary chats do not support attachments.'); return; }
  activeUploads += 1;
  tempToggle.disabled = true;
  sendBtn.disabled = true;
  attachBtn.textContent = '…';
  uploadQueue = uploadQueue.then(async () => {
    showError('');
    try {
      const id = await ensureChat();
      const fd = new FormData();
      for (const f of batch) fd.append('file', f);
      const res = await fetch(`/api/chats/${encodeURIComponent(id)}/files`, { method: 'POST', body: fd });
      const data = await res.json().catch(() => ({}));
      if (!res.ok) throw new Error(data.error || `HTTP ${res.status}`);
      if (stageForMsg) {
        for (const sf of data) if (!staged.includes(sf.name)) staged.push(sf.name);
        renderStaged();
      } else if (sharedBar) {
        sharedBar.open = true;
      }
      await refreshShared();
    } catch (err) {
      showError(err.message);
      if (chatId) await refreshShared().catch(() => {});
    } finally {
      activeUploads -= 1;
      if (!activeUploads) {
        attachBtn.textContent = '+';
        sendBtn.disabled = false;
        if (!controller && !chatId) tempToggle.disabled = false;
      }
    }
  });
};

if (attachBtn && fileInput) {
  attachBtn.addEventListener('click', () => fileInput.click());
  fileInput.addEventListener('change', () => { uploadFiles(fileInput.files, true); fileInput.value = ''; });
}
if (sharedUploadBtn && sharedFileInput) {
  sharedUploadBtn.addEventListener('click', () => sharedFileInput.click());
  sharedFileInput.addEventListener('change', () => { uploadFiles(sharedFileInput.files, false); sharedFileInput.value = ''; });
}
if (mainPane) {
  mainPane.addEventListener('dragover', (e) => { if (e.dataTransfer?.types?.includes('Files')) { e.preventDefault(); mainPane.classList.add('drag-over'); } });
  mainPane.addEventListener('dragleave', (e) => { if (!mainPane.contains(e.relatedTarget)) mainPane.classList.remove('drag-over'); });
  mainPane.addEventListener('drop', (e) => {
    mainPane.classList.remove('drag-over');
    if (e.dataTransfer?.files?.length) { e.preventDefault(); uploadFiles(e.dataTransfer.files, true); }
  });
}
if (input) {
  input.addEventListener('paste', (e) => {
    const files = [...(e.clipboardData?.items || [])].filter((i) => i.kind === 'file').map((i) => i.getAsFile()).filter(Boolean);
    if (files.length) { e.preventDefault(); uploadFiles(files, true); }
  });
}
