const runStream = async (action, targetMsgEl) => {
  if (controller) return;
  showError('');
  const emptyEl = $('empty-state');
  if (emptyEl) emptyEl.remove();

  controller = new AbortController();
  tempToggle.disabled = true;
  sendBtn.hidden = true;
  stopBtn.hidden = false;
  let assistantEl = null, toolEl = null, modelName = '';
  const appendAssistant = (id) => {
    assistantEl = createMsgNode('assistant', { id, model_name: modelName, created_at: Date.now() }, true);
    messagesEl.append(assistantEl);
  };
  const finishTool = (output) => {
    toolEl.querySelector('summary').textContent = `Tool: ${toolEl.dataset.toolName}`;
    toolEl.querySelector('.tool-output').textContent = output;
    toolEl = null;
  };

  try {
    await Promise.all(pendingToolSaves);
    if (!temporaryMode) await flushPendingMcpKeys();
    const res = await fetch('/api/stream', {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({
        chat_id: chatId || null,
        profile: activeProfile || null,
        folder: folderSelect ? (folderSelect.value || null) : null,
        system_prompt: sysInput ? sysInput.value : null,
        model: modelSelect ? modelSelect.value : null,
        reasoning: reasoningSelect?.value ?? null,
        temporary: temporaryMode ? temporaryHistory : null,
        browser_time_zone: document.querySelector('[data-tool="current_timestamp"]:checked') ? {
          timezone: Intl.DateTimeFormat().resolvedOptions().timeZone,
          utc_offset_minutes: -new Date().getTimezoneOffset(),
        } : null,
        action,
      }),
      signal: controller.signal,
    });
    if (!res.ok) {
      const errData = await res.json().catch(() => ({}));
      throw new Error(errData.error || `HTTP ${res.status}`);
    }

    const reader = res.body.getReader();
    const decoder = new TextDecoder();
    let buf = '';
    while (true) {
      const { value, done } = await reader.read();
      if (done) break;
      buf += decoder.decode(value, { stream: true });
      let idx;
      while ((idx = buf.indexOf('\n')) !== -1) {
        const line = buf.slice(0, idx).trim();
        buf = buf.slice(idx + 1);
        if (!line) continue;
        const ev = JSON.parse(line);
        if (ev.estimated_tokens != null) tokenEstimate.textContent = ev.estimated_tokens;
        const follow = messagesEl.scrollHeight - messagesEl.scrollTop - messagesEl.clientHeight < 40;
        if (ev.type === 'init') {
          pendingReplyChat = ev.chat_id;
          if (temporaryMode) {
            const at = temporaryHistory.findIndex(({ id }) => id === action.message_id);
            if (at >= 0) temporaryHistory.length = at + (action.type === 'retry' && temporaryHistory[at].role === 'user' ? 1 : 0);
            if (ev.user_msg) temporaryHistory.push({ id: ev.user_msg.id, role: 'user', content: ev.user_msg.raw });
          } else activateChat(ev.chat_id, ev.title, ev.folder);
          if (action.type === 'send' && ev.user_msg) {
            messagesEl.append(createMsgNode('user', ev.user_msg));
          } else if (action.type === 'edit' && targetMsgEl && ev.user_msg) {
            removeFromNode(targetMsgEl, false);
            targetMsgEl.querySelector('.msg-body').innerHTML = ev.user_msg.html;
            targetMsgEl.querySelector('.msg-raw').value = ev.user_msg.raw;
          } else if (action.type === 'retry' && targetMsgEl) {
            removeFromNode(targetMsgEl, !targetMsgEl.classList.contains('msg-user'));
          }
          modelName = ev.model_name;
          appendAssistant(ev.assistant_id);
          scrollBottom();
        } else if (ev.type === 'continue') {
          const actions = assistantEl?.querySelector('.msg-actions');
          if (actions) {
            actions.replaceChildren(actions.querySelector('[data-action="delete-msg"]'));
            actions.hidden = false;
          }
          appendAssistant(ev.assistant_id);
        } else if (ev.type === 'tool_start' && assistantEl) {
          updateReasoning(assistantEl, false);
          const activity = assistantEl.querySelector('.msg-activity');
          activity.insertAdjacentHTML('beforeend', ev.html);
          toolEl = activity.lastElementChild;
        } else if (ev.type === 'tool_end' && toolEl) {
          finishTool(ev.output);
        } else if (ev.type === 'ask_user' && assistantEl) {
          renderAskCard(assistantEl, ev);
          scrollBottom();
        } else if (ev.type === 'current_location' && assistantEl) {
          renderLocationRequest(assistantEl, ev);
          scrollBottom();
        } else if (ev.type === 'shared_updated') {
          refreshShared().catch(() => {});
        } else if ((ev.type === 'render' || ev.type === 'done') && assistantEl) {
          assistantEl.querySelector('.msg-body').innerHTML = ev.html;
          updateReasoning(assistantEl, ev.type === 'render' && !ev.html, ev.reasoning);
          if (ev.type === 'done' && (ev.raw || ev.reasoning)) {
            if (ev.created_at != null) setMsgTime(assistantEl, ev.created_at);
            if (temporaryMode) temporaryHistory.push({ id: ev.id, role: 'assistant', content: ev.raw });
            assistantEl.querySelector('.msg-raw').value = ev.raw;
            assistantEl.querySelector('.msg-actions').hidden = false;
            assistantEl = null;
          }
        } else if (ev.type === 'error') {
          showError(ev.message);
        }
        if (follow) scrollBottom();
      }
    }
  } catch (err) {
    if (err.name !== 'AbortError') showError(err.message);
  } finally {
    if (toolEl) finishTool('No result received.');
    if (assistantEl) {
      updateReasoning(assistantEl, false);
      if (!assistantEl.querySelector('.msg-body').innerHTML && !assistantEl.querySelector('.activity:not([hidden])')) {
        assistantEl.remove();
      }
    }
    showEmptyState();
    controller = null;
    pendingReplyChat = '';
    if (!chatId && !temporaryHistory.length && !temporaryOnly) tempToggle.disabled = false;
    sendBtn.hidden = false;
    stopBtn.hidden = true;
  }
};
