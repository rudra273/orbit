(() => {
  'use strict';
  if (!window.ReadableStream || !window.TextDecoder || !window.fetch) return;

  // JSON records can span reads, including inside a UTF-8 character.
  async function* records(body) {
    const reader = body.getReader();
    const decoder = new TextDecoder();
    let buffer = '';
    try {
      while (true) {
        const {done, value} = await reader.read();
        if (done) break;
        buffer += decoder.decode(value, {stream: true});
        const lines = buffer.split('\n');
        buffer = lines.pop();
        for (const line of lines) if (line) yield JSON.parse(line);
      }
    } finally {
      reader.releaseLock();
    }
  }

  function resize(field) {
    if (!field) return;
    field.style.height = 'auto';
    field.style.height = Math.min(field.scrollHeight, 192) + 'px';
  }

  document.addEventListener('input', event => {
    if (event.target.matches('.chat .composer textarea')) resize(event.target);
  });

  document.addEventListener('keydown', event => {
    const field = event.target;
    if (!field.matches?.('.chat .composer textarea')) return;
    if (event.key !== 'Enter' || event.isComposing) return;
    const isTouch = window.matchMedia('(pointer: coarse)').matches;
    if ((event.metaKey || event.ctrlKey) || (!isTouch && !event.shiftKey)) {
      event.preventDefault();
      field.form?.requestSubmit();
    }
  });

  // The chip names the model that the options sheet has selected.
  document.addEventListener('change', event => {
    if (!event.target.matches('.chat select[name=provider]')) return;
    const label = event.target.form?.querySelector('.chat-model');
    if (label) label.textContent = event.target.selectedOptions[0].textContent;
  });

  document.addEventListener('click', event => {
    const starter = event.target.closest?.('.chat-starter');
    if (!starter) return;
    const field = document.querySelector('.chat .composer textarea');
    if (!field) return;
    field.value = starter.dataset.prompt || '';
    resize(field);
    field.focus();
  });

  // Outside the chat, which is replaced when an answer is saved.
  const news = document.createElement('p');
  news.className = 'sr-only';
  news.setAttribute('role', 'status');
  document.body.append(news);

  document.addEventListener('submit', async event => {
    const form = event.target;
    if (!form.matches('.chat .composer')) return;
    event.preventDefault();
    if (form.hasAttribute('aria-busy')) return;

    const data = new URLSearchParams(new FormData(form));
    const question = data.get('question').trim();
    const field = form.elements.question;
    if (!question) { field.focus(); return; }

    const root = form.closest('.chat');
    const stream = root.querySelector('.chat-stream');
    const inner = root.querySelector('.chat-stream-inner');
    const button = form.querySelector('.composer-send');
    const intro = root.querySelector('.chat-intro');
    if (intro) intro.hidden = true;
    root.querySelector('.chat-error')?.remove();

    form.setAttribute('aria-busy', 'true');
    // The field stays focusable for a keyboard. On a touch screen, letting go closes the keys.
    const held = form.contains(document.activeElement), touch = matchMedia('(pointer: coarse)').matches;
    news.textContent = '';
    for (const control of form.elements) if (control !== field) control.disabled = true;
    field.readOnly = true;
    if (held && touch) document.activeElement.blur();
    else if (held) field.focus({preventScroll: true});
    button.setAttribute('aria-label', 'Sending');
    field.value = '';
    resize(field);

    const pending = document.createElement('article');
    pending.innerHTML = '<div class="chat-question"></div><h2 class="sr-only">Orbit</h2><div class="chat-answer"></div><div class="chat-progress" role="status">Thinking…</div>';
    pending.querySelector('.chat-question').textContent = question;
    const output = pending.querySelector('.chat-answer');
    const status = pending.querySelector('.chat-progress');
    inner.append(pending);
    if (stream) stream.scrollTop = stream.scrollHeight;

    let error = 'Connection interrupted. Check Recent chats before resending.';
    let saved;
    try {
      const response = await fetch(form.action, {
        method: 'POST', body: data, headers: {Accept: 'application/x-ndjson'}
      });
      if (response.redirected || response.status === 403) {
        error = 'Session expired. Copy your draft and sign in again.';
        throw new Error();
      }
      if (!response.ok || !response.headers.get('content-type')?.startsWith('application/x-ndjson')) throw new Error();
      for await (const update of records(response.body)) {
        if (update.error) { error = update.error; throw new Error(); }
        if (update.done) { saved = update.done; break; }
        if (typeof update.html === 'string') {
          const nearBottom = !stream || (stream.scrollHeight - stream.scrollTop - stream.clientHeight < 96);
          // Only the server's sanitized Markdown renderer produces this field.
          output.innerHTML = update.html;
          status.textContent = 'Writing…';
          if (nearBottom && stream) stream.scrollTop = stream.scrollHeight;
        }
      }
      if (!saved || !saved.startsWith('/ui/chat?id=')) throw new Error();
      // Refresh revision, references and history from the committed turn without a page flash.
      const page = await fetch(saved);
      if (!page.ok || page.redirected) throw new Error();
      const next = new DOMParser().parseFromString(await page.text(), 'text/html');
      const chat = next.querySelector('.chat');
      if (!chat) throw new Error();
      const nearBottom = !stream || (stream.scrollHeight - stream.scrollTop - stream.clientHeight < 120);
      history.replaceState(null, '', saved.split('#')[0]);
      root.replaceWith(chat);
      news.textContent = 'Answer ready.';
      // A started chat hides the bottom bar on phones, which the body's class decides.
      document.body.className = next.body.className;
      const nextStream = chat.querySelector('.chat-stream');
      if (nearBottom && nextStream) nextStream.scrollTop = nextStream.scrollHeight;
      if (held && !touch) chat.querySelector('.composer textarea')?.focus({preventScroll: true});
    } catch {
      if (saved) { location.assign(saved); return; }
      pending.remove();
      if (intro) intro.hidden = false;
      form.removeAttribute('aria-busy');
      for (const control of form.elements) control.disabled = false;
      field.readOnly = false;
      field.value = data.get('question');
      resize(field);
      button.setAttribute('aria-label', 'Send');
      const warning = document.createElement('div');
      warning.className = 'callout danger chat-error';
      warning.setAttribute('role', 'alert');
      warning.textContent = error;
      inner.append(warning);
      if (stream) stream.scrollTop = stream.scrollHeight;
    }
  });
})();
