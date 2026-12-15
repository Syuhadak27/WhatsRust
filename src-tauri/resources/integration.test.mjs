// Run with: node --test src-tauri/resources/integration.test.mjs
//
// Covers the adapter's state handling and the swipe-to-reply gesture.
// Regression context: __whatrustState({ok:true}) used to crash draw()
// (state.accounts was undefined), and the swipe handler was dead code
// (a duplicated handleSwipe reading never-filled variables, calling an
// undefined `invoke`).
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { runInNewContext } from 'node:vm';
import { test } from 'node:test';

const source = readFileSync(new URL('./integration.js', import.meta.url), 'utf8');

function makeEl(tag) {
  return {
    tag, tagName: String(tag || '').toUpperCase(), children: [], style: {}, dataset: {},
    attrs: {}, textContent: '', hidden: false, open: false, isConnected: true,
    className: '', id: '', title: '', type: '', scrollHeight: 100, offsetWidth: 100, offsetHeight: 100,
    parentNode: null,
    setAttribute(k, v) { this.attrs[k] = String(v); if (k === 'id') this.id = v; },
    getAttribute(k) { return k in this.attrs ? this.attrs[k] : null; },
    appendChild(c) { this.children.push(c); c.parentNode = this; return c; },
    append(...cs) { cs.forEach((c) => this.appendChild(c)); },
    replaceChildren() { this.children = []; },
    addEventListener() {}, removeEventListener() {},
    attachShadow() { const s = makeEl('#shadow'); s.host = this; return s; },
    querySelector() { return null; },
    querySelectorAll() { return []; },
    getBoundingClientRect() { return { width: 120, height: 40, left: 0, top: 0, right: 120, bottom: 40 }; },
    getClientRects() { return [{}]; },
    closest() { return null; },
    contains() { return false; },
    click() { this.clicked = (this.clicked || 0) + 1; },
    focus() {}, showModal() { this.open = true; }, close() { this.open = false; },
    dispatchEvent(ev) { this.lastEvent = ev; return true; },
  };
}

function harness() {
  const calls = [];
  const intervals = [];
  const cleared = [];
  const docListeners = {};
  const winListeners = {};
  let contextOpened = false;

  const replyItem = makeEl('div');
  replyItem.textContent = 'Reply';

  const rowEl = makeEl('div');
  rowEl.getAttribute = (k) => (k === 'data-id' ? 'false_123_ABC' : null);
  rowEl.dispatchEvent = (ev) => { rowEl.lastEvent = ev; if (ev.type === 'contextmenu') contextOpened = true; return true; };

  const location = { origin: 'https://web.whatsapp.com' };
  const window = {
    location,
    __WHATRUST_SINGLE__: true,
    __TAURI__: {
      core: {
        invoke(cmd, args) {
          calls.push({ cmd, args });
          // {ok:true} is exactly what the old one-way CEF shim answered
          // for every command, crashing __whatrustState.
          return Promise.resolve(cmd === 'integration_state' ? { ok: true } : {});
        },
      },
    },
    addEventListener(ev, fn) { (winListeners[ev] ||= []).push(fn); },
    removeEventListener(ev, fn) {
      const a = winListeners[ev] || []; const i = a.indexOf(fn); if (i >= 0) a.splice(i, 1);
    },
  };

  const document = {
    documentElement: makeEl('html'),
    body: null,
    head: makeEl('head'),
    createElement: (t) => makeEl(t),
    createElementNS: (ns, t) => makeEl(t),
    getElementById: () => null,
    querySelector: () => null,
    querySelectorAll: (sel) => (String(sel).includes('menuitem') && contextOpened ? [replyItem] : []),
    addEventListener(ev, fn) { (docListeners[ev] ||= []).push(fn); },
    removeEventListener(ev, fn) {
      const a = docListeners[ev] || []; const i = a.indexOf(fn); if (i >= 0) a.splice(i, 1);
    },
  };

  class MutationObserver {
    observe() {}
    disconnect() { this.disconnected = true; }
    takeRecords() { return []; }
  }
  class MouseEvent {
    constructor(type, opts) { this.type = type; Object.assign(this, opts || {}); }
  }

  const ctx = {
    window, document, location, console,
    MutationObserver, MouseEvent,
    matchMedia: () => ({ matches: false }),
    getComputedStyle: () => ({}),
    navigator: { platform: 'Linux' },
    setTimeout: () => 1,
    clearTimeout: () => {},
    setInterval(fn, ms) { intervals.push({ fn, ms, id: intervals.length + 1 }); return intervals.length; },
    clearInterval(id) { cleared.push(id); },
  };
  runInNewContext(source, ctx);
  document.body = makeEl('body');
  for (const fn of [...(docListeners.DOMContentLoaded || [])]) fn();

  return { window, document, calls, intervals, cleared, docListeners, winListeners, replyItem, rowEl, get contextOpened() { return contextOpened; } };
}

const tick = () => new Promise((r) => setImmediate(r));

test('integration_state {ok:true} does not crash the account menu', async () => {
  const h = harness();
  await tick();
  assert.doesNotThrow(() => h.window.__whatrustState({ ok: true }));
  assert.equal(h.window.__WR_ACCOUNT_COUNT__, 0);
  assert.doesNotThrow(() => h.window.__whatrustState(null));
  assert.doesNotThrow(() => h.window.__whatrustState({
    accounts: [{ id: 'default', name: 'WhatsApp', unread: 2 }],
    current_id: 'default',
  }));
  assert.equal(h.window.__WR_ACCOUNT_COUNT__, 1);
});

test('swipe on a message row sends swipe_reply and clicks Reply', async () => {
  const h = harness();
  await tick();
  const down = h.docListeners.pointerdown[0];
  const up = h.docListeners.pointerup[0];
  assert.equal(typeof down, 'function');
  assert.equal(typeof up, 'function');
  down({ button: 0, clientX: 100, target: { closest: () => h.rowEl } });
  up({ clientX: 220, preventDefault() {} });

  const swipe = h.calls.find((c) => c.cmd === 'swipe_reply');
  assert.ok(swipe, 'swipe_reply was sent to the bridge');
  assert.equal(swipe.args.id, 'false_123_ABC');
  assert.equal(swipe.args.direction, 'right');
  assert.equal(h.rowEl.lastEvent?.type, 'contextmenu');

  // Drive the menu-poll interval until it clicks Reply.
  const poll = h.intervals.find((i) => i.ms === 60);
  assert.ok(poll, 'reply polling interval installed');
  poll.fn();
  assert.ok(h.replyItem.clicked >= 1, 'Reply menu item was clicked');
});

test('a short drag is not a swipe', async () => {
  const h = harness();
  await tick();
  const before = h.calls.filter((c) => c.cmd === 'swipe_reply').length;
  h.docListeners.pointerdown[0]({ button: 0, clientX: 100, target: { closest: () => h.rowEl } });
  h.docListeners.pointerup[0]({ clientX: 105, preventDefault() {} });
  assert.equal(h.calls.filter((c) => c.cmd === 'swipe_reply').length, before);
});

test('pagehide clears the polling interval', async () => {
  const h = harness();
  await tick();
  const poll = h.intervals.find((i) => i.ms === 10000);
  assert.ok(poll, 'integration polling interval installed');
  for (const fn of [...(h.winListeners.pagehide || [])]) fn();
  assert.ok(h.cleared.includes(poll.id), 'interval cleared on pagehide');
});
