(() => {
  const feedback = document.querySelector('#feedback');
  const codeBox = document.querySelector('#pair-code');
  const csrf = document.querySelector('[name=csrf]')?.value;
  const post = (url, body) => fetch(url, {
    method: 'POST', headers: {'Content-Type': 'application/json'}, body: JSON.stringify(body)
  });
  const handoff = document.querySelector('#handoff');
  if (handoff) return location.replace(handoff.href);
  const setup = location.pathname === '/ui/enroll';
  const proof = setup ? location.hash.slice(1) : undefined;
  if (setup) history.replaceState(null, '', '/ui/enroll');
  let pending;
  const key = document.querySelector('[data-key]');
  key?.addEventListener('click', async () => {
    key.disabled = true;
    const action = key.dataset.key;
    const adding = action === 'register' || setup;
    try {
      if (!window.PublicKeyCredential || !PublicKeyCredential.parseCreationOptionsFromJSON) {
        feedback.textContent = 'Open Orbit in a current version of Chrome or Safari over HTTPS.';
        return;
      }
      feedback.textContent = 'Waiting for your device…';
      if (!pending) {
        const begin = await post('/ui/passkey/' + action, {csrf, proof});
        if (begin.status === 404 || (setup && !begin.ok)) {
          feedback.textContent = 'Setup expired. Return to sign-in to start again.';
          key.hidden = true;
          return;
        }
        if (!begin.ok) throw Error();
        pending = await begin.json();
      }
      const {options, id} = pending;
      const credential = adding ?
        await navigator.credentials.create({publicKey: PublicKeyCredential.parseCreationOptionsFromJSON(options)}) :
        await navigator.credentials.get({publicKey: PublicKeyCredential.parseRequestOptionsFromJSON(options)});
      pending = null;
      const result = await post('/ui/passkey/finish', {
        id, credential: credential.toJSON(), csrf, remember: document.querySelector('#remember')?.checked
      });
      if (!result.ok) throw Error();
      const live = action === 'login' && document.querySelector('[name=destination]')?.value === 'live';
      location.replace(action === 'register' ? '/ui/settings/security' : live ? '/ui/live' : '/ui');
    } catch {
      feedback.textContent = setup ? 'Passkey setup did not finish. Try again or return to sign-in.' : adding ? 'Could not add a passkey. Verify your identity again or check for an existing key.' : 'Sign-in cancelled or unavailable. Try again or use another method.';
    } finally { key.disabled = false; }
  });

  const invite = document.querySelector('#invite');
  const wait = () => new Promise(resolve => setTimeout(resolve, 1500));
  async function approve() {
    const body = new URLSearchParams(new FormData(invite));
    body.set('action', 'status');
    while (true) {
      await wait();
      const response = await fetch('/ui/invite', {method: 'POST', body});
      if (!response.ok) throw Error();
      const claim = await response.json();
      if (!claim) continue;
      feedback.textContent = claim.device + ' · Approve only if this code matches your device.';
      if (codeBox) { codeBox.textContent = claim.code; codeBox.hidden = false; }
      invite.elements.code.value = claim.code;
      invite.querySelector('[value=approve]').hidden = false;
      document.querySelector('.pair-qr').hidden = true;
      return;
    }
  }
  async function connect() {
    const secret = location.hash.slice(1);
    history.replaceState(null, '', '/ui/connect');
    const response = await post('/ui/connect', {secret});
    if (!response.ok) throw Error();
    const {receipt, code} = await response.json();
    if (codeBox) { codeBox.textContent = code; codeBox.hidden = false; }
    feedback.textContent = 'Check that this code matches on your Mac and tap Approve.';
    while (true) {
      await wait();
      const result = await post('/ui/connect', {receipt});
      if (result.status === 204) return location.replace('/ui/settings/security');
      if (result.status !== 202) throw Error();
    }
  }
  function expired() {
    if (codeBox) codeBox.hidden = true;
    feedback.textContent = 'Pairing ended. Start again from Security on your Mac.';
  }
  if (invite) approve().catch(expired);
  if (location.pathname === '/ui/connect') connect().catch(expired);
})();
