// The forms script (P4, decision 11): runs in the `EmblemVault` content world, at document end, in
// the main frame only, and talks to the `emblemVault` handler of that world only. A port of
// Search's Forms.swift heuristics (`pair`, `judge`, `firstStep`, `looksLikeSignIn`, `put`), less
// what is not the vault (typing, full screen). The page's own scripts cannot see anything here: not
// `__emblemVault`, not the handler, not the prototypes this world uses.
(() => {
  if (window.__emblemVault) return;
  // Nothing longer than the handler takes is posted: WebKit would copy it across processes first.
  const fits = (m) => !(typeof m.user === 'string' && m.user.length > 512)
    && !(typeof m.password === 'string' && m.password.length > 4096);
  const post = (m) => {
    if (!fits(m)) return;
    try { window.webkit.messageHandlers.emblemVault.postMessage(m); } catch (_) {}
  };

  // The password box, and the last box before it that could hold a name.
  function pair() {
    const boxes = document.querySelectorAll('input[type="password"]');
    let pass = null;
    for (let p = 0; p < boxes.length; p++) {
      const r = boxes[p].getBoundingClientRect();
      if (r.width > 0 && r.height > 0) { pass = boxes[p]; break; }
    }
    if (!pass) return null;
    const scope = pass.form || (pass.closest && pass.closest('form')) || document;
    const all = scope.querySelectorAll('input');
    let user = null;
    for (let i = 0; i < all.length; i++) {
      if (all[i] === pass) break;
      const kind = (all[i].type || 'text').toLowerCase();
      if (kind === 'text' || kind === 'email' || kind === 'tel') user = all[i];
    }
    return { user, pass };
  }

  // Which boxes a saved account is offered in: strict on purpose (Search #631). A password box,
  // unless it is for a new password; a name box beside a password; or, with no password box, a
  // first step's name box (impots.gouv.fr, Google, Microsoft, Okta ask for the name first).
  function texty(el) {
    if (!el || (el.tagName || '').toLowerCase() !== 'input' || el.disabled || el.readOnly) return false;
    const kind = (el.type || 'text').toLowerCase();
    if (['text', 'email', 'tel', 'number'].indexOf(kind) < 0) return false;
    const r = el.getBoundingClientRect();
    return r.width > 0 && r.height > 0;
  }
  function tokens(el) {
    return (el.getAttribute('autocomplete') || '').toLowerCase().split(/\s+/).filter(Boolean);
  }
  const foreign = /^(name|honorific-prefix|given-name|additional-name|family-name|honorific-suffix|nickname|organization|organization-title|one-time-code|new-password|street-address|postal-code|country|country-name|bday(-.*)?|sex|url|photo|language|impp|transaction-.*|cc-.*|address-.*|shipping|billing)$/;
  function elsewhere(el) { return tokens(el).some((t) => foreign.test(t)); }
  function vouched(el) { return tokens(el).some((t) => /^(username|email|webauthn)$/.test(t)); }
  function labels(el) {
    const out = [];
    try { (el.labels || []).forEach((l) => out.push(l.textContent || '')); } catch (_) {}
    const by = el.getAttribute('aria-labelledby');
    if (by) by.split(/\s+/).forEach((id) => {
      const l = document.getElementById(id);
      if (l) out.push(l.textContent || '');
    });
    return out.join(' ').slice(0, 200);
  }
  function words(el) {
    return [el.name, el.id, el.getAttribute('aria-label'), el.getAttribute('placeholder'), labels(el)]
      .join(' ').toLowerCase();
  }
  function aside(el) {
    if (/^(q|to|cc|bcc|subject)$/.test(String(el.name || '').toLowerCase()) || /^(q|to|cc|bcc|subject)$/.test((el.id || '').toLowerCase())) return true;
    if (/(^|[\s_\-\[])title($|[\s_\-\]])|query|search|recherche|suche|buscar|otp|otc|one-time|captcha|code|coupon|promo|voucher|gift|recipient|destinataire|comment|message|description|project|projet/.test(words(el))) return true;
    return !!(el.closest && el.closest('[role="search"], [role="combobox"] input, form[role="search"]'))
      || (el.getAttribute('role') || '') === 'combobox' && !vouched(el);
  }
  // What a box says it takes: a name to sign in with, in a few languages.
  const who = /user|login|log-in|logon|e-?mail|courriel|correo|identifi|account|compte|cuenta|konto|phone|mobile|portable|t[eé]l[eé]phone|benutzer|nutzer|anmelde|usuario|utente|utilizador|gebruiker|nom d.utilisateur|fiscal|(^|[\s_\-])spi($|[\s_\-])/;
  function claimsName(el) {
    return vouched(el) || (el.type || '').toLowerCase() === 'email' || who.test(words(el));
  }
  // A form, or a page, that is clearly about something else.
  const otherForm = /project|projet|title|titre|descri|comment|message|compose|reply|(?<!e-?mail[\s_\-]?)address|adresse|coupon|promo|newsletter|subscri|abonn|checkout|cart|basket|panier|shipping|billing|payment|paiement|search|contact|feedback|survey|invite|share/;
  const otherPage = /checkout|\/cart|basket|panier|commande|payment|paiement|newsletter|subscribe|abonnement/;
  function about(scope) {
    if (!scope || scope === document || !scope.getAttribute) return '';
    return [scope.id, scope.getAttribute('name'), scope.getAttribute('class'), scope.getAttribute('aria-label'),
      scope.getAttribute('action')].join(' ').toLowerCase();
  }
  // The page looks like a sign-in: its address or its form's says so, or a button near the box is
  // a sign-in's.
  const signInPath = /log-?in|log-?on|sign-?in|sign_in|signon|auth(?!or)|account|identif|connexion|connect|session|sso|saml|idp/;
  const signInHost = /^(login|signin|auth|accounts?|sso|id|idp|identity|connexion|connect|secure|compte)\./;
  const signInButton = /^(next|continue|continuer|suivant|sign ?in|log ?in|login|log on|se connecter|connexion|me connecter|s.identifier|weiter|anmelden|einloggen|siguiente|continuar|iniciar sesi[oó]n|entrar|acceder|avanti|accedi|volgende|inloggen|doorgaan|dalej|zaloguj)(\s|$)/;
  const pressable = 'button, input[type="submit"], [role="button"]';
  // What a button or a link says, less its signs (the marks stay: Thai writes vowels with them).
  function caption(b) {
    const text = ((b.tagName || '').toLowerCase() === 'input' ? b.value : b.textContent) || b.getAttribute('aria-label') || '';
    return text.replace(/[^\p{L}\p{M}\s']/gu, ' ').replace(/\s+/g, ' ').trim().toLowerCase();
  }
  function looksLikeSignIn(el, scope) {
    if (signInHost.test(location.hostname) || signInPath.test(location.pathname.toLowerCase())) return true;
    const action = scope && scope.getAttribute ? scope.getAttribute('action') : '';
    if (action) {
      try { if (signInPath.test(new URL(action, location.href).pathname.toLowerCase())) return true; } catch (_) {}
    }
    let near = el;
    for (let up = 0; near && up < 5; up++, near = near.parentElement) {
      const buttons = near.querySelectorAll(pressable);
      for (let i = 0; i < buttons.length && i < 20; i++) {
        const words = caption(buttons[i]);
        if (words.length <= 40 && signInButton.test(words)) return true;
      }
      if (near === scope) break;
    }
    return false;
  }
  // The name box of a sign-in that asks for the password on the next page: "wide", "exact" (only
  // this site's accounts), or nothing.
  function firstStep(el) {
    if (!texty(el) || aside(el) || elsewhere(el) || !claimsName(el)) return null;
    const scope = el.form || (el.closest && el.closest('form')) || document;
    if (otherForm.test(about(scope)) || otherPage.test(location.pathname.toLowerCase())) return null;
    const all = scope.querySelectorAll('input');
    let others = 0;
    for (let i = 0; i < all.length; i++) {
      if (all[i] !== el && texty(all[i]) && !aside(all[i])) others++;
    }
    if (others > (vouched(el) ? 1 : 0)) return null;
    if (!vouched(el) && !scope.querySelector('button, input[type="submit"], input[type="image"], [role="button"]')) return null;
    return looksLikeSignIn(el, scope) ? 'wide' : 'exact';
  }
  function newPassword(el) { return tokens(el).indexOf('new-password') >= 0; }
  // What the box the caret is in is offered: null for nothing.
  function judge(el) {
    if (!el || (el.tagName || '').toLowerCase() !== 'input') return null;
    const both = pair();
    if (both) {
      if (el === both.pass) return newPassword(el) ? null : { field: 'password', wide: true };
      if (el !== both.user || newPassword(both.pass)) return null;
      if (aside(el) || elsewhere(el)) return null;
      const together = !!el.form && el.form === both.pass.form;
      return together || claimsName(el) ? { field: 'username', wide: true } : null;
    }
    const step = firstStep(el);
    return step ? { field: 'firstStep', wide: step === 'wide' } : null;
  }
  // The name box of a first step: the box the caret is in, or else the one box on the page that
  // is. A page with more than a handful of boxes to type in is not a first step.
  function named() {
    if (pair()) return null;
    const el = document.activeElement;
    if (firstStep(el)) return el;
    const all = document.querySelectorAll('input'), seen = [];
    for (let i = 0; i < all.length; i++) {
      if (texty(all[i]) && !aside(all[i])) seen.push(all[i]);
      if (seen.length > 6) return null;
    }
    for (let j = 0; j < seen.length; j++) { if (firstStep(seen[j])) return seen[j]; }
    return null;
  }

  // The native setter (this world's own prototype, which the page cannot replace), then the events
  // a keystroke would fire, so React-style forms see the value.
  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set;
  function put(box, value) {
    setter.call(box, value);
    box.dispatchEvent(new Event('input', { bubbles: true }));
    box.dispatchEvent(new Event('change', { bubbles: true }));
  }
  // The page is still the one the fill was meant for (`expected`: `scheme://host[:port]`).
  function here(expected) {
    return typeof expected === 'string' && location.protocol + '//' + location.host === expected;
  }

  window.__emblemVault = Object.freeze({
    // The name into an empty name box, the password always; never a new-password box.
    fill(user, password, expected) {
      if (!here(expected) || typeof user !== 'string' || typeof password !== 'string') return false;
      const both = pair();
      if (!both || newPassword(both.pass)) return false;
      if (both.user && !both.user.value && user) put(both.user, user);
      put(both.pass, password);
      return true;
    },
    // A first step: the name alone.
    name(user, expected) {
      if (!here(expected) || typeof user !== 'string' || !user) return false;
      const box = named();
      if (!box) return false;
      put(box, user);
      return true;
    },
    // Is there still a sign-in on the page (asked after a password went out)?
    hasPassword() { return !!pair(); },
    // What a box would be offered (for the tests): null, or {field, wide}.
    verdict(el) { return judge(el || document.activeElement); }
  });

  // Buttons that give the sign-in up never send it. Not "Reset password": it sends a new one.
  const lost = /forg[eo]t|trouble (sign|log)|can(no|'| )?t (sign|log|access)|lost (your |my )?password|oubli|vergessen|olvid|esquec|dimenticat|vergeten|zapomnia|забыл|ลืม|忘|잊/;
  const otherWay = /((^| )(with|via|using|avec|mit|con|com|met) |ด้วย ?|ผ่าน ?)(an? |your )?(google|apple|facebook|microsoft|github|linkedin|okta|line|sso|saml|passkeys?|qr)( |$)/;
  const closes = /^(cancel|close|dismiss|back|go back|annuler|fermer|retour|abbrechen|schließen|zurück|cancelar|cerrar|volver|fechar|voltar|annulla|chiudi|indietro|annuleren|sluiten|terug|anuluj|zamknij|ยกเลิก|ปิด|กลับ|ย้อนกลับ)( |$)/;
  function givesUp(b) {
    const words = caption(b);
    if (!words || words === 'x') return /^[x×✕✖✗]$/i.test((b.textContent || '').trim());
    return words.length <= 60 && (lost.test(words) || otherWay.test(words) || closes.test(words));
  }
  function goesAway(link) {
    try {
      const to = new URL(link.href);
      return /^https?:$/.test(to.protocol) && to.href.split('#')[0] !== location.href.split('#')[0];
    } catch (_) { return false; }
  }
  // The box whose password was sent last. The person (not a script) moving on, box still there:
  // the page refused it in place (#15).
  let sentFrom = null;
  function movesOn(e) {
    if (!sentFrom || !e.isTrusted || !pair()) return;
    sentFrom = null;
    post({ kind: 'refused' });
  }

  // What is in the boxes when they are sent: a submit, Enter in the pair, a click on a button.
  function offer() {
    const both = pair();
    if (!both) {
      const box = named();
      const name = box ? box.value.trim() : '';
      if (name) post({ kind: 'name', user: name });
      return;
    }
    if (!both.pass.value) return;
    sentFrom = both.pass;
    post({ kind: 'sent', user: both.user ? both.user.value : '', password: both.pass.value });
  }
  document.addEventListener('submit', (e) => { if (!e.submitter || !givesUp(e.submitter)) offer(); }, true);
  document.addEventListener('input', (e) => { if (sentFrom && e.target === sentFrom) movesOn(e); }, true);
  document.addEventListener('keydown', (e) => {
    if (e.key === 'Escape') {
      movesOn(e);
      if (judged.verdict) { said = 'left'; post({ kind: 'left' }); }
      return;
    }
    if (e.key !== 'Enter') return;
    const both = pair();
    const el = document.activeElement;
    if (both ? el === both.pass || el === both.user : !!firstStep(el)) offer();
  }, true);
  document.addEventListener('click', (e) => {
    const el = e.target;
    if (!el || !el.closest) return;
    const button = el.closest(pressable), link = el.closest('a[href]'), hit = button || link;
    if (!hit) return;
    if (givesUp(hit) || (link && goesAway(link) && !(button && signInButton.test(caption(hit))))) movesOn(e);
    else if (button) setTimeout(offer, 0);
  }, true);

  // The boxes going away without a new page (a sign-in done in place). Looked at 250 ms after the
  // page changes, not at every change: a chat writing its answer changes the page on every word.
  let had = !!pair(), settling = null, looking = null;
  function look() {
    looking = null;
    if (pair()) { had = true; return; }
    if (!had) return;
    had = false;
    clearTimeout(settling);
    settling = setTimeout(() => { if (!pair()) post({ kind: 'gone' }); }, 400);
  }
  new MutationObserver(() => {
    if (!looking) looking = setTimeout(look, 250);
  }).observe(document.documentElement, { childList: true, subtree: true });

  // Where the sign-in box with the caret is: said only when it changes. The box is judged again
  // when the caret moves, not on every frame of a scroll.
  let said = 'left', judged = { el: null, verdict: null };
  function caret(scrolled) {
    const el = document.activeElement;
    if (scrolled !== true || judged.el !== el) judged = { el, verdict: judge(el) };
    const v = judged.verdict;
    let m = null;
    if (v) {
      const r = el.getBoundingClientRect();
      const vw = window.innerWidth, vh = window.innerHeight;
      // Seen at all: what is out of the viewport is cut off (the rect never goes below 0).
      if (r.width > 0 && r.height > 0 && r.bottom > 0 && r.right > 0 && r.top < vh && r.left < vw) {
        const x = Math.max(0, r.left), y = Math.max(0, r.top);
        m = { kind: 'focus', field: v.field, wide: v.wide, rect: { x, y, w: r.right - x, h: r.bottom - y } };
      }
    }
    const now = m ? [m.field, m.wide, m.rect.x, m.rect.y, m.rect.w, m.rect.h].join(' ') : 'left';
    if (now === said) return;
    said = now;
    post(m || { kind: 'left' });
  }
  // The box moves when the page scrolls or the window changes size: once a frame at most, and
  // only while a sign-in box has the caret (no frame callback otherwise).
  let moving = false;
  function moved() {
    if (moving || !judged.verdict || document.activeElement !== judged.el) return;
    moving = true;
    requestAnimationFrame(() => { moving = false; caret(true); });
  }
  window.addEventListener('scroll', moved, { capture: true, passive: true });
  window.addEventListener('resize', moved);
  document.addEventListener('focusin', caret, true);
  document.addEventListener('focusout', () => { setTimeout(caret, 0); }, true);
  document.addEventListener('mouseup', () => { setTimeout(caret, 0); }, true);
  caret();
})();
