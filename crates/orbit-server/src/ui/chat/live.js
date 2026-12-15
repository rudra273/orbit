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
    const button = form.querySelector('button');
    const original = button.textContent;
    const intro = root.querySelector('.chat-intro');
    if (intro) intro.hidden = true;
    root.querySelector('.chat-error')?.remove();
    form.setAttribute('aria-busy', 'true');
    for (const control of form.elements) control.disabled = true;
    button.textContent = 'Sending…';
    field.value = '';

    const pending = document.createElement('article');
    pending.innerHTML = '<div class="chat-question"></div><h2>Orbit <small class="muted"></small></h2><div class="chat-answer"></div><div class="chat-progress" role="status">Thinking…</div>';
    pending.querySelector('.chat-question').textContent = question;
    pending.querySelector('small').textContent = '· ' + form.elements.provider.selectedOptions[0].textContent;
    const output = pending.querySelector('.chat-answer');
    const status = pending.querySelector('.chat-progress');
    form.before(pending);
    status.scrollIntoView({block: 'nearest'});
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
          const follow = status.getBoundingClientRect().top < innerHeight + 48;
          // Only the server's sanitized Markdown renderer produces this field.
          output.innerHTML = update.html;
          status.textContent = 'Writing…';
          button.textContent = 'Replying…';
          if (follow) status.scrollIntoView({block: 'nearest'});
        }
      }
      if (!saved || !saved.startsWith('/ui/chat?id=')) throw new Error();
      // Refresh revision, references and history from the committed turn without a page flash.
      const page = await fetch(saved);
      if (!page.ok || page.redirected) throw new Error();
      const chat = new DOMParser().parseFromString(await page.text(), 'text/html').querySelector('.chat');
      if (!chat) throw new Error();
      const follow = status.getBoundingClientRect().top < innerHeight + 48;
      history.replaceState(null, '', saved.split('#')[0]);
      root.replaceWith(chat);
      if (follow) chat.querySelector('.composer textarea')?.scrollIntoView({block: 'nearest'});
    } catch {
      if (saved) { location.assign(saved); return; }
      pending.remove();
      if (intro) intro.hidden = false;
      form.removeAttribute('aria-busy');
      for (const control of form.elements) control.disabled = false;
      field.value = data.get('question');
      button.textContent = original;
      const warning = document.createElement('p');
      warning.className = 'chat-error warn';
      warning.setAttribute('role', 'alert');
      warning.textContent = error;
      form.before(warning);
      warning.scrollIntoView({block: 'nearest'});
    }
  });
})();
