const replyToTool = (ev, answer) => apiJson(`/api/chats/${encodeURIComponent(pendingReplyChat)}/answer`, 'POST', {
  question_id: ev.question_id, answer,
});

const renderLocationRequest = (assistantEl, ev) => {
  const card = el('div', 'ask-card');
  card.append(el('b', '', 'Share approximate location with the assistant?'));
  const options = el('div');
  const add = (label, getAnswer) => {
    const button = el('button', '', label);
    button.type = 'button';
    button.addEventListener('click', async () => {
      for (const b of options.children) b.disabled = true;
      try {
        await replyToTool(ev, await getAnswer());
        card.remove();
      } catch (err) {
        showError(err.message);
        for (const b of options.children) b.disabled = false;
      }
    });
    options.append(button);
  };
  if (navigator.geolocation && window.isSecureContext) {
    add('Share approximate coordinates', async () => {
      return JSON.stringify(await new Promise((resolve, reject) => navigator.geolocation.getCurrentPosition(
        ({ coords }) => resolve({ latitude: +coords.latitude.toFixed(2), longitude: +coords.longitude.toFixed(2) }),
        () => reject(new Error('Location unavailable.')), { timeout: 10000, enableHighAccuracy: false },
      )));
    });
  } else card.append(el('p', '', 'Browser location is unavailable on this connection.'));
  add('Decline', () => 'decline');
  card.append(options);
  assistantEl.querySelector('.msg-body').before(card);
};

const renderAskCard = (assistantEl, ev) => {
  const card = el('div', 'ask-card');
  card.append(el('b', '', ev.question));
  let sending = false;
  const sendAnswer = async (ans, display) => {
    const text = (ans || '').trim();
    if (!text || !pendingReplyChat || sending) return;
    sending = true;
    try {
      await replyToTool(ev, text);
      card.replaceChildren(el('span', 'tag', `Answered: ${display ?? text}`));
    } catch (err) { showError(err.message); sending = false; }
  };
  if (ev.mode === 'multiple') {
    const form = el('form');
    const submit = el('button', '', 'Reply');
    submit.type = 'submit';
    submit.disabled = true;
    for (const opt of ev.options) {
      const label = el('label');
      const checkbox = el('input');
      checkbox.type = 'checkbox';
      checkbox.value = opt;
      label.append(checkbox, ` ${opt}`);
      const row = el('div');
      row.append(label);
      form.append(row);
    }
    form.append(submit);
    form.addEventListener('change', () => {
      submit.disabled = !form.querySelector('input:checked');
    });
    form.addEventListener('submit', (e) => {
      e.preventDefault();
      const selected = Array.from(form.querySelectorAll('input:checked'), (input) => input.value);
      if (selected.length) sendAnswer(JSON.stringify(selected), selected.join(', '));
    });
    card.append(form);
  } else if (ev.mode !== 'text' && ev.options?.length) {
    const opts = el('div');
    for (const opt of ev.options) {
      const b = el('button', '', opt);
      b.type = 'button';
      b.addEventListener('click', () => sendAnswer(opt));
      opts.append(b);
    }
    card.append(opts);
  }
  assistantEl.querySelector('.msg-body').before(card);
  const f = el('div');
  const inp = el('input');
  inp.type = 'text';
  inp.placeholder = 'Type your answer…';
  const sub = el('button', '', 'Reply');
  sub.type = 'button';
  sub.addEventListener('click', () => sendAnswer(inp.value));
  inp.addEventListener('keydown', (e) => {
    if (e.key === 'Enter') { e.preventDefault(); sendAnswer(inp.value); }
  });
  f.append(inp, sub);
  card.append(f);
  if (ev.mode !== 'single' && ev.mode !== 'multiple') inp.focus();
};

const renderMsgAttachments = (cid, atts) => {
  if (!atts || !atts.length) return null;
  const wrap = el('div', 'msg-atts');
  for (const att of atts) {
    const href = fileHref(cid, att.name);
    if (att.kind === 'image') {
      const a = el('a');
      a.href = href; a.target = '_blank'; a.rel = 'noopener';
      const img = el('img', 'att-img');
      img.src = href; img.alt = att.name;
      a.append(img);
      wrap.append(a);
    } else {
      const a = el('a', 'att-chip', att.name);
      a.href = href; a.download = att.name;
      wrap.append(a);
    }
  }
  return wrap;
};

const updateReasoning = (node, thinking, text) => {
  const details = node.querySelector('.reasoning'), body = details.querySelector('.activity-text');
  if (text !== undefined) body.textContent = text;
  details.hidden = !thinking && !body.textContent;
  details.querySelector('summary').textContent = thinking ? 'Thinking…' : 'Reasoning';
};

const createMsgNode = (role, msg, pending = false) => {
  const art = el('article', `msg msg-${role}`);
  art.dataset.msgId = msg.id;
  const card = el('div', 'msg-card');
  const label = el('div', 'msg-role', role === 'user' ? 'You' : 'Assistant');
  if (role === 'assistant') {
    if (msg.model_name) label.append(el('span', 'msg-model', ` (${msg.model_name})`));
    const activity = el('div', 'msg-activity'), reasoning = el('details', 'activity reasoning');
    reasoning.append(el('summary'), el('div', 'activity-text'));
    activity.append(reasoning);
    card.append(activity);
    updateReasoning(card, pending, msg.reasoning || '');
  }
  const attNode = renderMsgAttachments(chatId, msg.attachments);
  if (attNode) card.append(attNode);
  const body = el('div', 'msg-body');
  body.innerHTML = msg.html || '';
  const rawTa = el('textarea', 'msg-raw');
  rawTa.hidden = true;
  rawTa.value = msg.raw || '';
  card.append(body, rawTa);

  const actions = el('div', 'msg-actions');
  actions.hidden = pending;
  const deleteBtn = el('button', 'danger', 'Delete');
  deleteBtn.type = 'button';
  deleteBtn.dataset.action = 'delete-msg';
  const mkAct = (act, txt) => { const b = el('button', '', txt); b.type = 'button'; b.dataset.action = act; return b; };
  actions.append(mkAct('copy-msg', 'Copy'));
  if (role === 'user') actions.append(mkAct('edit-msg', 'Edit'));
  actions.append(mkAct('retry-msg', 'Retry'));
  if (!temporaryMode && app.dataset.canFork === 'true') actions.append(mkAct('fork-chat', 'Fork here'));
  actions.append(deleteBtn);
  art.append(label, card, actions);
  if (msg.created_at != null) setMsgTime(art, msg.created_at);
  return art;
};

const removeFromNode = (startNode, inclusive) => {
  let cur = inclusive ? startNode : startNode.nextElementSibling;
  while (cur) {
    const next = cur.nextElementSibling;
    if (cur.classList.contains('msg')) cur.remove();
    cur = next;
  }
};
