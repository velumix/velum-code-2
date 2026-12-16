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
async function main() {
  if (tool === 'browser_close') {
    const version = await read('/json/version'); const cdp = await connect(version.webSocketDebuggerUrl);
    // Browser.close commonly closes the socket before acknowledging.
    socket.send(JSON.stringify({ id: 1, method: 'Browser.close' })); return { closed: true };
  }
  if (tool === 'browser_open') {
    const version = await read('/json/version'); const browser = await connect(version.webSocketDebuggerUrl);
    const url = new URL(args.url);
    if (!['http:', 'https:'].includes(url.protocol) || url.username || url.password) throw Error('Use an HTTP/HTTPS URL without embedded credentials.');
    const target = await browser('Target.createTarget', { url: url.href });
    return { tab_id: target.targetId, url: url.href, profile: 'Velum persistent profile; stays open between turns' };
  }
  const targets = await read('/json/list');
  if (tool === 'browser_tabs') return { tabs: targets.filter(t => t.type === 'page').map(t => ({ tab_id: t.id, title: t.title, url: t.url })) };
  const target = targets.find(t => t.type === 'page' && t.id === args.tab_id);
  if (!target) throw Error('This tab is unavailable or belongs to another turn. Use browser_open.');
  const cdp = await connect(target.webSocketDebuggerUrl);
  const evaluate = async expression => {
    const result = await cdp('Runtime.evaluate', { expression, awaitPromise: true, returnByValue: true, userGesture: true });
    if (result.exceptionDetails) throw Error('Page evaluation failed; check the selector or expression.');
    return result.result.value ?? null;
  };
  if (tool === 'browser_screenshot') {
    const result = await cdp('Page.captureScreenshot', { format: 'png', captureBeyondViewport: false });
    if (result.data.length > 8 * 1024 * 1024) throw Error('Preview screenshot exceeds 8 MiB.');
    return { image_base64: result.data };
  }
  if (tool === 'browser_snapshot') return evaluate(`(() => {
    const visible = e => e.getClientRects().length && getComputedStyle(e).visibility !== 'hidden';
    const selector = e => { if(e.id && document.querySelectorAll('#'+CSS.escape(e.id)).length===1) return '#'+CSS.escape(e.id); const path=[]; while(e && e!==document.documentElement){let n=1;for(let p=e.previousElementSibling;p;p=p.previousElementSibling)n++;path.unshift(e.localName+':nth-child('+n+')');e=e.parentElement;}return 'html>'+path.join('>'); };
    const all=[...document.querySelectorAll('h1,h2,h3,button,a,input,textarea,select,[role],[contenteditable="true"]')].filter(visible);
    const offset=${Number.isInteger(args.offset) && args.offset >= 0 ? args.offset : 0};
    return {title:document.title,url:location.href,ready_state:document.readyState,text:(document.body?.innerText||'').slice(0,10000),total:all.length,next_offset:offset+80<all.length?offset+80:null,elements:all.slice(offset,offset+80).map(e=>({selector:selector(e),tag:e.tagName,role:e.getAttribute('role'),label:(e.getAttribute('aria-label')||[...(e.labels||[])].map(l=>l.innerText).join(' ')||e.getAttribute('placeholder')||e.innerText||'').slice(0,180),type:e.type,disabled:!!e.disabled,readonly:!!e.readOnly,required:!!e.required,checked:e.checked,value:e.type==='password'?undefined:e.value?.slice(0,200),options:e.tagName==='SELECT'?[...e.options].slice(0,80).map(o=>({value:o.value,label:o.label,selected:o.selected})):undefined}))};
  })()`);
  if (tool !== 'browser_action') throw Error('Unknown browser operation.');
  if (args.action === 'navigate') {
    const url = new URL(args.url);
    if (!['http:', 'https:'].includes(url.protocol) || url.username || url.password) throw Error('Use an HTTP/HTTPS URL without embedded credentials.');
    const result = await cdp('Page.navigate', { url: url.href });
    if (result.errorText) throw Error('Navigation failed.');
    return { performed: true, url: url.href };
  }
  if (args.action === 'scroll') {
    if (!Number.isInteger(args.delta_y) || Math.abs(args.delta_y)>4000) throw Error('Supply delta_y between -4000 and 4000.');
    const point = { x: args.x ?? 100, y: args.y ?? 100 };
    const viewport = await evaluate('({width:innerWidth,height:innerHeight})');
    if (!Number.isInteger(point.x) || !Number.isInteger(point.y) || point.x<0 || point.y<0 || point.x>=viewport.width || point.y>=viewport.height) throw Error('Scroll coordinates leave the viewport.');
    await cdp('Input.dispatchMouseEvent', { type: 'mouseWheel', ...point, deltaX: 0, deltaY: args.delta_y });
    return { performed: true };
  }
  if (args.action === 'evaluate') {
    if (!args.expression || args.expression.length > 16000) throw Error('Supply a page expression up to 16 KiB.');
    const value = await evaluate(args.expression); const json = JSON.stringify(value);
    return { result: json?.slice(0,18000), truncated: (json?.length ?? 0) > 18000 };
  }
  if (args.action === 'press') {
    const codes = { Enter: 13, Tab: 9, Escape: 27, Backspace: 8, ArrowDown: 40, ArrowUp: 38, ArrowLeft: 37, ArrowRight: 39, Home: 36, End: 35, PageUp: 33, PageDown: 34, Delete: 46, Space: 32 };
    if (!codes[args.key]) throw Error('Unsupported browser key.');
    const key = args.key === 'Space' ? ' ' : args.key;
    await cdp('Input.dispatchKeyEvent', { type: 'keyDown', key, windowsVirtualKeyCode: codes[args.key], ...(['Enter','Space'].includes(args.key) ? { text: args.key==='Enter'?'\r':' ' } : {}) });
    await cdp('Input.dispatchKeyEvent', { type: 'keyUp', key, windowsVirtualKeyCode: codes[args.key] });
    return { performed: true };
  }
  if (!args.selector || args.selector.length > 1000) throw Error('Supply a CSS selector up to 1000 characters.');
  const selector = JSON.stringify(args.selector);
  // Reject ambiguous selectors rather than silently editing the first matching field.
  const element = `const matches=document.querySelectorAll(${selector});if(matches.length!==1)throw Error('Selector must match one element');const e=matches[0];if(!e.getClientRects().length||e.disabled||e.readOnly)throw Error('Unavailable element');`;
  if (args.action === 'click' || args.action === 'check') {
    if (args.action === 'check' && typeof args.checked !== 'boolean') throw Error('Supply checked as a boolean.');
    const point = await evaluate(`(()=>{${element} ${args.action === 'check' ? `if(!['checkbox','radio'].includes(e.type))throw Error('Not a checkable field');if(e.checked===${args.checked})return null;` : ''} e.scrollIntoView({block:'center',inline:'center'});const r=e.getBoundingClientRect();const x=Math.max(0,r.left)+Math.min(r.width,innerWidth-Math.max(0,r.left))/2,y=Math.max(0,r.top)+Math.min(r.height,innerHeight-Math.max(0,r.top))/2;const hit=document.elementFromPoint(x,y);if(hit!==e&&!e.contains(hit))throw Error('Element is covered');return {x,y};})()`);
    if (point) {
      await cdp('Input.dispatchMouseEvent', { type: 'mousePressed', ...point, button: 'left', clickCount: 1 });
      await cdp('Input.dispatchMouseEvent', { type: 'mouseReleased', ...point, button: 'left', clickCount: 1 });
    }
    if (args.action === 'check' && !await evaluate(`document.querySelector(${selector})?.checked===${args.checked}`)) throw Error('Checkbox state did not change.');
    return { performed: true };
  }
  if (args.action === 'select') {
    if (typeof args.value !== 'string') throw Error('Supply an option value.');
    return { performed: await evaluate(`(()=>{${element}if(e.tagName!=='SELECT'||![...e.options].some(o=>o.value===${JSON.stringify(args.value)}&&!o.disabled))throw Error('Unavailable option');e.value=${JSON.stringify(args.value)};e.dispatchEvent(new Event('input',{bubbles:true}));e.dispatchEvent(new Event('change',{bubbles:true}));return true})()`) };
  }
  if (args.action === 'fill') {
    if (typeof args.text !== 'string' || args.text.length > 16000) throw Error('Supply text up to 16000 characters.');
    const editable = await evaluate(`(()=>{${element}if(!e.isContentEditable)return false;e.focus();const range=document.createRange();range.selectNodeContents(e);const selection=getSelection();selection.removeAllRanges();selection.addRange(range);return true;})()`);
    if (editable) {
      if (args.text) await cdp('Input.insertText', { text: args.text });
      else { await cdp('Input.dispatchKeyEvent', { type: 'keyDown', key: 'Backspace', windowsVirtualKeyCode: 8 }); await cdp('Input.dispatchKeyEvent', { type: 'keyUp', key: 'Backspace', windowsVirtualKeyCode: 8 }); }
      return { performed: true };
    }
    return { performed: await evaluate(`(()=>{${element}if(!['INPUT','TEXTAREA'].includes(e.tagName)||['file','checkbox','radio','button','submit','reset','hidden'].includes(e.type))throw Error('Unavailable field');e.focus();const setter=Object.getOwnPropertyDescriptor(e.tagName==='INPUT'?HTMLInputElement.prototype:HTMLTextAreaElement.prototype,'value').set;setter.call(e,${JSON.stringify(args.text)});e.dispatchEvent(new Event('input',{bubbles:true}));e.dispatchEvent(new Event('change',{bubbles:true}));return e.value===${JSON.stringify(args.text)}})()`) };
  }
  throw Error('Unsupported browser action.');
}
main().then(result => process.stdout.write(JSON.stringify(result))).catch(error => process.stdout.write(JSON.stringify({ error: ['Invalid preview endpoint.','Invalid preview socket.','Preview connection failed.','Preview browser did not respond.','This tab is unavailable or belongs to another turn. Use browser_open.','Use an HTTP/HTTPS URL without embedded credentials.','Page evaluation failed; check the selector or expression.','Unsupported browser key.','Supply a CSS selector up to 1000 characters.'].includes(error.message) ? error.message : 'Preview operation failed (' + error.name + '). Check the URL, tab, selector and browser availability.' }))).finally(() => { clearTimeout(timer); if (socket && socket.readyState === WebSocket.OPEN) socket.close(); });
