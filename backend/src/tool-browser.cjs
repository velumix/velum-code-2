// Runs with Node >=22. Receives one JSON request on stdin. This browser is
// owned by Velum, never an attachment to the user's everyday browser.
const fs = require('node:fs');
const request = JSON.parse(fs.readFileSync(0, 'utf8'));
const { endpoint, tool, args } = request;
const parsed = new URL(endpoint);
if (parsed.protocol !== 'http:' || parsed.hostname !== '127.0.0.1') throw Error('Invalid preview endpoint.');
let socket;
const controller = new AbortController();
const timer = setTimeout(() => { controller.abort(); if (socket) socket.close(); }, 18000);
const sleep = ms => new Promise(resolve => setTimeout(resolve, ms));
const read = async path => {
  const response = await fetch(endpoint + path, { signal: controller.signal });
  if (!response.ok) throw Error('Preview browser did not respond.');
  return response.json();
};
async function connect(url) {
  const wsUrl = new URL(url);
  if (wsUrl.hostname !== '127.0.0.1' || wsUrl.port !== parsed.port || wsUrl.protocol !== 'ws:') throw Error('Invalid preview socket.');
  socket = new WebSocket(url);
  const pending = new Map(); let id = 0;
  socket.addEventListener('close', () => { for (const job of pending.values()) job.reject(Error('Preview connection closed.')); pending.clear(); });
  socket.addEventListener('message', event => {
    const value = JSON.parse(event.data);
    const job = pending.get(value.id);
    if (job) { pending.delete(value.id); value.error ? job.reject(Error(value.error.message)) : job.resolve(value.result); }
  });
  await new Promise((resolve, reject) => { socket.addEventListener('open', resolve, { once: true }); socket.addEventListener('error', () => reject(Error('Preview connection failed.')), { once: true }); });
  return (method, params = {}) => new Promise((resolve, reject) => {
    const key = ++id; pending.set(key, { resolve, reject }); socket.send(JSON.stringify({ id: key, method, params }));
  });
}
const isTransientNavError = msg => /Execution context was destroyed|Cannot find context with specified id|Inspected target navigated or closed/i.test(String(msg || ''));
async function evalSafe(cdp, expression, retries = 3) {
  for (let attempt = 0; attempt < retries; attempt++) {
    try {
      const result = await cdp('Runtime.evaluate', { expression, awaitPromise: true, returnByValue: true, userGesture: true });
      if (result.exceptionDetails) {
        const desc = result.exceptionDetails.exception?.description || result.exceptionDetails.text || '';
        const firstLine = String(desc).split('\n')[0].replace(/^Error:\s*/i, '').trim();
        if (isTransientNavError(desc) && attempt + 1 < retries) { await sleep(250); continue; }
        throw Error(firstLine || 'Page evaluation failed; check the selector or expression.');
      }
      return result.result?.value ?? null;
    } catch (err) {
      if (isTransientNavError(err?.message) && attempt + 1 < retries) { await sleep(250); continue; }
      throw err;
    }
  }
  throw Error('Page evaluation failed; check the selector or expression.');
}
async function waitSettled(cdp, maxMs = 2500) {
  const deadline = Date.now() + Math.min(Math.max(Number(maxMs) || 0, 0), 8000);
  while (Date.now() < deadline) {
    try {
      const state = await evalSafe(cdp, '({rs:document.readyState,len:(document.body?.innerText||"").trim().length})', 1);
      if (state && state.rs === 'complete' && (state.len > 0 || Date.now() + 600 >= deadline)) {
        await sleep(120);
        return;
      }
    } catch (_) {}
    await sleep(150);
  }
}
function snapshotExpr(opts = {}) {
  const offset = Number.isInteger(opts.offset) && opts.offset >= 0 ? opts.offset : 0;
  const interactiveOnly = opts.interactive_only !== false;
  const textLimit = Number.isInteger(opts.text_limit) ? Math.min(Math.max(opts.text_limit, 0), 10000) : 4000;
  const filter = typeof opts.filter === 'string' ? opts.filter.trim().toLowerCase() : '';
  return `(() => {
    const visible = e => {
      try {
        const rects = e.getClientRects();
        if (!rects.length) return false;
        const r = e.getBoundingClientRect();
        if (r.width <= 0 || r.height <= 0) return false;
        const cs = getComputedStyle(e);
        return cs.visibility !== 'hidden' && cs.display !== 'none' && cs.opacity !== '0';
      } catch { return false; }
    };
    const isUnique = sel => { try { return document.querySelectorAll(sel).length === 1; } catch { return false; } };
    const selector = el => {
      if (el.id) { const s = '#' + CSS.escape(el.id); if (isUnique(s)) return s; }
      for (const attr of ['data-testid', 'data-test', 'name']) {
        const v = el.getAttribute?.(attr);
        if (v && v.length <= 80) {
          const s = el.localName + '[' + attr + '=' + JSON.stringify(v) + ']';
          if (isUnique(s)) return s;
        }
      }
      const path = [];
      let cur = el;
      while (cur && cur !== document.documentElement) {
        if (cur !== el && cur.id) {
          const anc = '#' + CSS.escape(cur.id);
          if (isUnique(anc)) {
            const candidate = anc + '>' + path.join('>');
            if (isUnique(candidate)) return candidate;
          }
        }
        let n = 1;
        for (let p = cur.previousElementSibling; p; p = p.previousElementSibling) n++;
        path.unshift(cur.localName + ':nth-child(' + n + ')');
        cur = cur.parentElement;
      }
      return 'html>' + path.join('>');
    };
    const query = ${interactiveOnly
      ? `'button,a[href],input:not([type="hidden"]),textarea,select,[contenteditable="true"],[role="button"],[role="link"],[role="textbox"],[role="combobox"],[role="listbox"],[role="option"],[role="checkbox"],[role="radio"],[role="switch"],[role="tab"],[role="menuitem"]'`
      : `'h1,h2,h3,button,a,input:not([type="hidden"]),textarea,select,[role],[contenteditable="true"]'`};
    const raw = [...document.querySelectorAll(query)].filter(visible);
    const items = [];
    for (const e of raw) {
      try {
        const tag = e.tagName;
        const role = e.getAttribute('role') || '';
        const lbl = (e.getAttribute('aria-label') || [...(e.labels || [])].map(l => (l.innerText || '').trim()).filter(Boolean).join(' ') || e.getAttribute('placeholder') || e.getAttribute('title') || e.innerText || e.querySelector?.('img[alt]')?.getAttribute('alt') || '').replace(/\\s+/g, ' ').trim().slice(0, 140);
        const href = tag === 'A' && typeof e.href === 'string' && e.href && !e.href.startsWith('javascript:') ? e.href.slice(0, 220) : '';
        if (${interactiveOnly} && !lbl && !href && tag === 'A') continue;
        const type = typeof e.type === 'string' && e.type ? e.type : '';
        const val = type === 'password' ? undefined : (typeof e.value === 'string' && e.value ? e.value.slice(0, 200) : undefined);
        const sel = selector(e);
        if (${JSON.stringify(filter)}) {
          const hay = (lbl + ' ' + sel + ' ' + href + ' ' + role + ' ' + type + ' ' + (val || '')).toLowerCase();
          if (!hay.includes(${JSON.stringify(filter)})) continue;
        }
        const row = { selector: sel, tag, label: lbl };
        if (role) row.role = role;
        if (type) row.type = type;
        if (href) row.href = href;
        if (e.disabled) row.disabled = true;
        if (e.readOnly) row.readonly = true;
        if (e.required) row.required = true;
        if (type === 'checkbox' || type === 'radio') row.checked = !!e.checked;
        if (val !== undefined) row.value = val;
        if (tag === 'SELECT') row.options = [...e.options].slice(0, 80).map(o => ({ value: o.value, label: o.label, ...(o.selected ? { selected: true } : {}) }));
        items.push(row);
      } catch {}
    }
    const offset = ${offset};
    const rawText = ${textLimit} > 0 ? (document.body?.innerText || '').replace(/[ \\t]+/g, ' ').replace(/\\n{3,}/g, '\\n\\n').trim().slice(0, ${textLimit}) : '';
    const out = { title: document.title, url: location.href, ready_state: document.readyState, total: items.length, next_offset: offset + 80 < items.length ? offset + 80 : null, elements: items.slice(offset, offset + 80) };
    if (rawText) out.text = rawText;
    return out;
  })()`;
}
async function runSingleAction(cdp, act) {
  const evaluate = expr => evalSafe(cdp, expr);
  if (act.action === 'wait') {
    const ms = Math.min(Math.max(Number(act.wait_ms ?? 500) || 500, 50), 5000);
    await sleep(ms);
    return { performed: true, waited_ms: ms };
  }
  if (act.action === 'navigate') {
    const url = new URL(act.url);
    if (!['http:', 'https:'].includes(url.protocol) || url.username || url.password) throw Error('Use an HTTP/HTTPS URL without embedded credentials.');
    const result = await cdp('Page.navigate', { url: url.href });
    if (result.errorText) throw Error('Navigation failed.');
    if (act.wait_ms !== 0) await waitSettled(cdp, act.wait_ms ?? 2500);
    const cur = await evaluate('({url:location.href,title:document.title,ready_state:document.readyState})').catch(() => ({ url: url.href }));
    return { performed: true, ...cur };
  }
  if (act.action === 'scroll') {
    if (!Number.isInteger(act.delta_y) || Math.abs(act.delta_y) > 4000) throw Error('Supply delta_y between -4000 and 4000.');
    const point = { x: act.x ?? 100, y: act.y ?? 100 };
    const viewport = await evaluate('({width:innerWidth,height:innerHeight})');
    if (!Number.isInteger(point.x) || !Number.isInteger(point.y) || point.x < 0 || point.y < 0 || point.x >= viewport.width || point.y >= viewport.height) throw Error('Scroll coordinates leave the viewport.');
    await cdp('Input.dispatchMouseEvent', { type: 'mouseWheel', ...point, deltaX: 0, deltaY: act.delta_y });
    return { performed: true };
  }
  if (act.action === 'evaluate') {
    if (!act.expression || act.expression.length > 16000) throw Error('Supply a page expression up to 16 KiB.');
    const value = await evaluate(act.expression); const json = JSON.stringify(value);
    return { result: json?.slice(0, 18000), truncated: (json?.length ?? 0) > 18000 };
  }
  if (act.action === 'press') {
    const codes = { Enter: 13, Tab: 9, Escape: 27, Backspace: 8, ArrowDown: 40, ArrowUp: 38, ArrowLeft: 37, ArrowRight: 39, Home: 36, End: 35, PageUp: 33, PageDown: 34, Delete: 46, Space: 32 };
    if (!codes[act.key]) throw Error('Unsupported browser key.');
    const key = act.key === 'Space' ? ' ' : act.key;
    await cdp('Input.dispatchKeyEvent', { type: 'keyDown', key, windowsVirtualKeyCode: codes[act.key], ...(['Enter', 'Space'].includes(act.key) ? { text: act.key === 'Enter' ? '\r' : ' ' } : {}) });
    await cdp('Input.dispatchKeyEvent', { type: 'keyUp', key, windowsVirtualKeyCode: codes[act.key] });
    return { performed: true };
  }
  if (!act.selector || act.selector.length > 1000) throw Error('Supply a CSS selector up to 1000 characters.');
  const selector = JSON.stringify(act.selector);
  // Reject ambiguous selectors rather than silently editing the first matching field.
  const element = `const matches=document.querySelectorAll(${selector});if(matches.length!==1)throw Error('Selector must match one element');const e=matches[0];if(!e.getClientRects().length||e.disabled||e.readOnly)throw Error('Unavailable element');`;
  if (act.action === 'click' || act.action === 'check') {
    if (act.action === 'check' && typeof act.checked !== 'boolean') throw Error('Supply checked as a boolean.');
    const point = await evaluate(`(()=>{${element} ${act.action === 'check' ? `if(!['checkbox','radio'].includes(e.type))throw Error('Not a checkable field');if(e.checked===${act.checked})return null;` : ''} e.scrollIntoView({block:'center',inline:'center'});const r=e.getBoundingClientRect();const x=Math.max(0,r.left)+Math.min(r.width,innerWidth-Math.max(0,r.left))/2,y=Math.max(0,r.top)+Math.min(r.height,innerHeight-Math.max(0,r.top))/2;const hit=document.elementFromPoint(x,y);if(hit&&hit!==e&&!e.contains(hit)&&!hit.contains(e))throw Error('Element is covered');return {x,y};})()`);
    if (point) {
      await cdp('Input.dispatchMouseEvent', { type: 'mousePressed', ...point, button: 'left', clickCount: 1 });
      await cdp('Input.dispatchMouseEvent', { type: 'mouseReleased', ...point, button: 'left', clickCount: 1 });
    }
    if (act.action === 'check' && !await evaluate(`document.querySelector(${selector})?.checked===${act.checked}`)) throw Error('Checkbox state did not change.');
    return { performed: true };
  }
  if (act.action === 'select') {
    if (typeof act.value !== 'string') throw Error('Supply an option value.');
    return { performed: await evaluate(`(()=>{${element}if(e.tagName!=='SELECT'||![...e.options].some(o=>o.value===${JSON.stringify(act.value)}&&!o.disabled))throw Error('Unavailable option');e.value=${JSON.stringify(act.value)};e.dispatchEvent(new Event('input',{bubbles:true}));e.dispatchEvent(new Event('change',{bubbles:true}));return true})()`) };
  }
  if (act.action === 'fill') {
    if (typeof act.text !== 'string' || act.text.length > 16000) throw Error('Supply text up to 16000 characters.');
    const editable = await evaluate(`(()=>{${element}if(!e.isContentEditable)return false;e.focus();const range=document.createRange();range.selectNodeContents(e);const selection=getSelection();selection.removeAllRanges();selection.addRange(range);return true;})()`);
    if (editable) {
      if (act.text) await cdp('Input.insertText', { text: act.text });
      else { await cdp('Input.dispatchKeyEvent', { type: 'keyDown', key: 'Backspace', windowsVirtualKeyCode: 8 }); await cdp('Input.dispatchKeyEvent', { type: 'keyUp', key: 'Backspace', windowsVirtualKeyCode: 8 }); }
      return { performed: true };
    }
    return { performed: await evaluate(`(()=>{${element}if(!['INPUT','TEXTAREA'].includes(e.tagName)||['file','checkbox','radio','button','submit','reset','hidden'].includes(e.type))throw Error('Unavailable field');e.focus();const setter=Object.getOwnPropertyDescriptor(e.tagName==='INPUT'?HTMLInputElement.prototype:HTMLTextAreaElement.prototype,'value').set;setter.call(e,${JSON.stringify(act.text)});e.dispatchEvent(new Event('input',{bubbles:true}));e.dispatchEvent(new Event('change',{bubbles:true}));return e.value===${JSON.stringify(act.text)}})()`) };
  }
  throw Error('Unsupported browser action.');
}
async function main() {
  if (tool === 'browser_close') {
    const version = await read('/json/version'); await connect(version.webSocketDebuggerUrl);
    // Browser.close commonly closes the socket before acknowledging.
    socket.send(JSON.stringify({ id: 1, method: 'Browser.close' })); return { closed: true };
  }
  if (tool === 'browser_open') {
    const version = await read('/json/version'); const browser = await connect(version.webSocketDebuggerUrl);
    const url = new URL(args.url);
    if (!['http:', 'https:'].includes(url.protocol) || url.username || url.password) throw Error('Use an HTTP/HTTPS URL without embedded credentials.');
    const target = await browser('Target.createTarget', { url: url.href });
    const out = { tab_id: target.targetId, url: url.href, profile: 'Velum persistent profile; stays open between turns' };
    if (args.wait_ms !== 0) {
      try {
        socket.close();
        const targets = await read('/json/list');
        const page = targets.find(t => t.type === 'page' && t.id === target.targetId);
        if (page) {
          const cdp = await connect(page.webSocketDebuggerUrl);
          await waitSettled(cdp, args.wait_ms ?? 2500);
          if (args.snapshot) out.snapshot = await evalSafe(cdp, snapshotExpr(args));
          else {
            const cur = await evalSafe(cdp, '({url:location.href,title:document.title,ready_state:document.readyState})', 2).catch(() => null);
            if (cur) { out.url = cur.url; out.title = cur.title; out.ready_state = cur.ready_state; }
          }
        }
      } catch (_) {}
    }
    return out;
  }
  const targets = await read('/json/list');
  if (tool === 'browser_tabs') return { tabs: targets.filter(t => t.type === 'page').map(t => ({ tab_id: t.id, title: t.title, url: t.url })) };
  const target = targets.find(t => t.type === 'page' && t.id === args.tab_id);
  if (!target) throw Error('This tab is unavailable or belongs to another turn. Use browser_open.');
  const cdp = await connect(target.webSocketDebuggerUrl);
  if (tool === 'browser_screenshot') {
    const result = await cdp('Page.captureScreenshot', { format: 'png', captureBeyondViewport: false });
    if (result.data.length > 8 * 1024 * 1024) throw Error('Preview screenshot exceeds 8 MiB.');
    return { image_base64: result.data };
  }
  if (tool === 'browser_snapshot') return evalSafe(cdp, snapshotExpr(args));
  if (tool !== 'browser_action') throw Error('Unknown browser operation.');
  if (args.action === 'batch') {
    if (!Array.isArray(args.actions) || args.actions.length === 0 || args.actions.length > 25) throw Error('Supply 1 to 25 actions for batch.');
    const results = [];
    for (let i = 0; i < args.actions.length; i++) {
      const step = args.actions[i];
      if (!step || typeof step !== 'object' || step.action === 'batch') throw Error('Invalid batch step.');
      results.push(await runSingleAction(cdp, step));
    }
    const out = { performed: true, completed: results.length, results };
    if (args.snapshot) {
      await waitSettled(cdp, args.wait_ms ?? 1200);
      out.snapshot = await evalSafe(cdp, snapshotExpr(args));
    }
    return out;
  }
  const res = await runSingleAction(cdp, args);
  if (args.snapshot) {
    await waitSettled(cdp, args.wait_ms ?? 1200);
    res.snapshot = await evalSafe(cdp, snapshotExpr(args));
  }
  return res;
}
const SAFE_ERRORS = new Set([
  'Invalid preview endpoint.', 'Invalid preview socket.', 'Preview connection failed.',
  'Preview browser did not respond.', 'This tab is unavailable or belongs to another turn. Use browser_open.',
  'Use an HTTP/HTTPS URL without embedded credentials.', 'Page evaluation failed; check the selector or expression.',
  'Unsupported browser key.', 'Supply a CSS selector up to 1000 characters.',
  'Selector must match one element', 'Unavailable element', 'Element is covered',
  'Not a checkable field', 'Checkbox state did not change.', 'Unavailable option',
  'Unavailable field', 'Navigation failed.', 'Supply 1 to 25 actions for batch.',
  'Invalid batch step.', 'Unsupported browser action.'
]);
main().then(result => process.stdout.write(JSON.stringify(result))).catch(error => process.stdout.write(JSON.stringify({ error: SAFE_ERRORS.has(error.message) ? error.message : 'Preview operation failed (' + error.name + '). Check the URL, tab, selector and browser availability.' }))).finally(() => { clearTimeout(timer); if (socket && socket.readyState === WebSocket.OPEN) socket.close(); });
