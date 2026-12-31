import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { runInNewContext } from 'node:vm';

const asset = file => readFileSync(new URL('./participation/' + file, import.meta.url), 'utf8');
const source = asset('app.js');

function harness(query = '', height = 640) {
  const elements = {};
  const timers = new Map();
  const sockets = [];
  class Element {
    hidden = true;
    children = [];
    textContent = '';
    append(child) { this.children.push(child); }
    replaceChildren(...children) { this.children = children; }
  }
  const get = id => elements[id] ??= new Element();
  const window = {
    innerHeight: height,
    addEventListener(type, handler) { this[type] = handler; },
  };
  runInNewContext(source, {
    URL, TextEncoder, window,
    location: { href: 'https://localhost:1234/participation/' + query },
    document: { querySelector: get, getElementById: get, createElement: () => new Element() },
    WebSocket: class {
      constructor(url) { this.url = new URL(url); sockets.push(this); }
    },
    clearTimeout: id => timers.delete(id),
    setTimeout(fn, delay) { timers.set(fn, delay); return fn; },
  });
  const send = data => sockets.at(-1).onmessage({ data });
  const show = (active, waiting, fields = {}) => send(JSON.stringify({ participation: {
    open: true, active, waiting, activeTotal: active.length, waitingTotal: waiting.length, ...fields,
  } }));
  return {
    get, sockets, send, show, timers,
    rows: id => get(id).children.map(row => row.children[0].textContent),
    resize(h) { window.innerHeight = h; window.resize(); },
    retry() {
      assert.equal(timers.size, 1);
      const [[fn, delay]] = timers;
      timers.delete(fn);
      fn();
      return delay;
    },
  };
}

test('bundled relative assets and isolated literal names', () => {
  const html = asset('index.html');
  assert.match(html, /<main hidden>/);
  assert.match(html, /href="style.css"/);
  assert.match(html, /src="app.js"/);
  assert.doesNotMatch(html + asset('style.css') + source, /innerHTML|insertAdjacentHTML|https?:\/\/|fetch\(|@import|\burl\(/);
  const h = harness();
  assert.equal(h.get('main').hidden, true);
  const names = ['<img src=x onerror=alert(1)>', '星野'.repeat(16) + '👩‍👩‍👧‍👦'];
  h.show(names, []);
  assert.deepEqual(h.rows('active'), names);
  assert.equal(h.get('waiting-note').textContent, 'なし');
  assert.equal(h.get('main').hidden, false);
  h.show([], ['みずき']);
  assert.equal(h.get('active-note').textContent, 'なし');
  assert.deepEqual(h.rows('waiting'), ['みずき']);
  for (const open of [false, true]) {
    h.show(names, ['みずき']);
    h.show([], [], { open });
    assert.equal(h.get('main').hidden, true);
    assert.deepEqual(h.rows('active'), []);
    assert.deepEqual(h.rows('waiting'), []);
  }
});

test('opt-in preserves custom query and follows page protocol by default', () => {
  assert.equal(harness().sockets[0].url.href, 'wss://localhost:1234/ws?participation=1');
  const ws = 'ws://127.0.0.1:54321/ws?channel=test&participation=0';
  assert.equal(harness('?ws=' + encodeURIComponent(ws)).sockets[0].url.href, ws.slice(0, -1) + '1');
});

const names = Array.from({ length: 20 }, (_, i) => '視聴者' + i);
test('viewport bands and exact overflow include people beyond the wire cap', () => {
  const h = harness();
  h.show(names, names, { waitingTotal: 75 });
  for (const [height, active, waiting] of [[640, 6, 8], [480, 3, 5], [360, 2, 3]]) {
    h.resize(height);
    assert.deepEqual(h.rows('active'), names.slice(0, active));
    assert.deepEqual(h.rows('waiting'), names.slice(0, waiting));
    assert.equal(h.get('active-note').textContent, `ほか ${20 - active} 人`);
    assert.equal(h.get('waiting-note').textContent, `ほか ${75 - waiting} 人`);
    assert.equal(h.get('waiting-total').textContent, '75 人');
  }
});

test('maxQueue validates integers, clamps and allows tall sources', () => {
  for (const [value, limit] of [['', 8], ['2.5', 8], ['5x', 8], ['0', 1], ['-3', 1], ['11', 11], ['999', 20]]) {
    const h = harness('?maxQueue=' + value, 1080);
    h.show([], names);
    assert.equal(h.rows('waiting').length, limit);
    h.resize(360);
    assert.equal(h.rows('waiting').length, Math.min(limit, 3));
  }
});

test('invalid, unrelated, binary and oversized frames leave the last valid state intact', () => {
  const h = harness();
  h.show(['保持'], []);
  for (const data of ['{', 'null', '[]', '{"effects":[]}', new Uint8Array(2),
    JSON.stringify({ participation: { open: true, active: [], waiting: [], activeTotal: 0, waitingTotal: 0 }, pad: 'あ'.repeat(12000) })]) {
    h.send(data);
  }
  for (const fields of [{ open: 1 }, { active: null }, { active: [2] }, { active: ['a'.repeat(129)] },
    { waitingTotal: -1 }, { activeTotal: 0 }, { waitingTotal: 0.5 }, { waitingTotal: '0' },
    { waiting: [...names, '超過'], waitingTotal: 21 }]) {
    h.show(['無効'], [], fields);
  }
  assert.deepEqual(h.rows('active'), ['保持']);
});

test('disconnect clears immediately, backoff is capped and valid replay resets it', () => {
  const h = harness();
  h.show(['前'], ['次']);
  for (const delay of [1000, 2000, 4000, 8000, 16000, 30000, 30000]) {
    h.sockets.at(-1).onclose();
    assert.deepEqual(h.rows('active'), []);
    assert.deepEqual(h.rows('waiting'), []);
    assert.equal(h.retry(), delay);
    h.send('[]');
    assert.equal(h.get('main').hidden, true);
  }
  h.show(['再開'], []);
  assert.deepEqual(h.rows('active'), ['再開']);
  h.sockets.at(-1).onclose();
  assert.equal(h.retry(), 1000);
});
