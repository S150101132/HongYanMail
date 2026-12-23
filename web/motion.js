'use strict';
/* 动效 (U12): what CSS cannot do alone. The durations and curves are the :root tokens in style.css
   (--t-*, --ease-*); everything here reads them, so the whole app keeps one rhythm.
   - patch: writes new HTML into a box but keeps the elements that are still there, so hover, a turning
     triangle, a star or an unread dot go on from where they are instead of being drawn anew.
   - flip: rows of a re-rendered list move to their new places, new rows settle in, removed rows fade
     where they were. Keyed by data-flip, else data-id.
   - shift / toggle: something comes or goes and its neighbours make room: they slide from where they
     were, the new one is uncovered at their edge. The layout itself changes once, never per frame.
   - text: words or a number replaced in place.
   - swap: content replaced in place (a message, a task, a card) fades up once; a newer swap
     takes over from wherever the last one was.
   - leave: an element on its way out plays its exit, then goes.
   - layout: a change of the layout itself (side panel, conversation column) as a view transition;
     cross: the whole window fades into its new look (theme, surface).
   - bump: a number that changed gives a small nod.
   Everything can be interrupted: the next change starts from where things are on the screen now.
   Only translate, scale, opacity and clip-path are animated, never layout; under reduced motion nothing moves. */
const MOTION = (() => {
  const reduceQ = matchMedia('(prefers-reduced-motion: reduce)');
  const reduced = () => reduceQ.matches || document.hidden;
  const css = getComputedStyle(document.documentElement);
  const token = (name, fallback) => (css.getPropertyValue(name) || '').trim() || fallback;
  const ms = (name, fallback) => parseFloat(token(name, '')) || fallback;
  const T = { press: ms('--t-press', 90), fast: ms('--t-fast', 150), base: ms('--t-base', 220), slow: ms('--t-slow', 320), out: ms('--t-out', 140), liquid: ms('--t-liquid', 300) };
  const E = { out: token('--ease-out', 'cubic-bezier(.22, 1, .36, 1)'), in: token('--ease-in', 'cubic-bezier(.4, 0, 1, 1)'), std: token('--ease', 'cubic-bezier(.2, 0, 0, 1)'), liquid: token('--ease-liquid', 'cubic-bezier(.22, 1.18, .36, 1)') };
  const keyOf = (el) => el.dataset.flip || (el.dataset.id != null ? (el.dataset.child ? 'c:' : '') + el.dataset.id : '');

  // One animation per element and purpose: a newer one takes over from the older.
  const slots = new WeakMap();
  function play(el, slot, frames, opts) {
    if (!el) return null;
    const mine = slots.get(el) || {}; slots.set(el, mine);
    if (mine[slot]) mine[slot].cancel();
    const a = mine[slot] = el.animate(frames, { easing: E.out, ...opts });
    a.onfinish = () => { if (mine[slot] === a) delete mine[slot]; };
    return a;
  }
  function stop(el, slot) { const mine = slots.get(el); if (mine && mine[slot]) { mine[slot].cancel(); delete mine[slot]; } }
  let quiet = 0;  // still(): a whole new content is being built; its parts do not move on their own.
  function still(fn) { quiet++; try { return fn(); } finally { quiet--; } }

  // ---- patch
  const patchKey = (n) => (n.nodeType !== 1 ? '' : keyOf(n) || n.dataset.key || n.dataset.box || n.id || '');
  const alike = (a, b) => a.nodeName === b.nodeName && (a.nodeType !== 1 || a.classList[0] === b.classList[0]);
  const isGhost = (n) => n.nodeType === 1 && !!n.dataset.ghost;
  function sync(a, b, box) {
    if (a.nodeType !== 1) { if (a.data !== b.data) a.data = b.data; return; }
    const icon = a.dataset.icon !== b.dataset.icon;
    for (const { name } of [...a.attributes]) if (!b.hasAttribute(name) && !(name === 'open' && a.tagName === 'DETAILS')) a.removeAttribute(name);
    for (const { name, value } of [...b.attributes]) if (a.getAttribute(name) !== value) a.setAttribute(name, value);
    if (icon) { a.innerHTML = b.innerHTML; pop(a); return; }
    const before = a.matches('.tcount') ? a.textContent : null;
    if (a.matches('.marks') && box.marks-- > 0) shift(a, () => morph(a, b, box), { scope: '.marks', enter: 'pop' }); else morph(a, b, box);
    if (before !== null && before !== a.textContent) bump(a);
    if (a.tagName === 'INPUT') { if (a.type === 'checkbox' || a.type === 'radio') a.checked = b.checked; else if (a.value !== b.value) a.value = b.value; }
    else if ((a.tagName === 'TEXTAREA' || a.tagName === 'SELECT') && a.value !== b.value) a.value = b.value;
  }
  function morph(from, to, box) {
    const old = [...from.childNodes].filter((n) => !isGhost(n)), keyed = new Map(), plain = [], used = new Set(), added = [];
    for (const n of old) { const k = patchKey(n); if (!k) plain.push(n); else if (!keyed.has(k)) keyed.set(k, n); }
    let at = 0;
    const next = [...to.childNodes].map((n) => {
      const k = patchKey(n); let m = null;
      if (k) { m = keyed.get(k); if (m && (used.has(m) || m.nodeName !== n.nodeName)) m = null; }
      else { let i = at; while (i < plain.length && !alike(plain[i], n)) i++; if (i < plain.length) { m = plain[i]; at = i + 1; } }
      if (m) used.add(m);
      return [m, n];
    });
    for (const n of old) if (!used.has(n)) n.remove();
    let ref = from.firstChild;
    const skip = () => { while (ref && isGhost(ref)) ref = ref.nextSibling; };
    for (const [m, n] of next) {
      skip();
      if (!m) { from.insertBefore(n, ref); added.push(n); continue; }
      if (m === ref) ref = ref.nextSibling; else from.insertBefore(m, ref);
      if (!m.isEqualNode(n)) sync(m, n, box);
    }
    return added;
  }
  // Returns the top-level elements that are new.
  function patch(box, html) {
    const t = document.createElement('template'); t.innerHTML = html;
    if (typeof renderIcons === 'function') renderIcons(t.content);
    return morph(box, t.content, { marks: 8 }).filter((n) => n.nodeType === 1);
  }
  // A long list, one HTML string for each of its rows: a row whose string is the same as last time is not even read,
  // unless its classes were changed by hand since (opened, chosen, read).
  const madeFrom = new WeakMap();
  function patchRows(box, rows) {
    const same = new Map(), keyed = new Map(), old = [...box.children].filter((n) => !isGhost(n)), used = new Set();
    for (const el of old) { const h = madeFrom.get(el); if (h && h[1] === el.className && el.dataset.id != null && !same.has(h[0])) same.set(h[0], el); }  // Rows only: a heading or a note may have been written to since.
    const plan = rows.map((h) => { const el = same.get(h); if (el) { same.delete(h); used.add(el); } return el || null; });
    const t = document.createElement('template'); t.innerHTML = rows.filter((h, i) => !plan[i]).join('');
    if (typeof renderIcons === 'function') renderIcons(t.content);
    for (const el of old) { const k = patchKey(el); if (!used.has(el) && k && !keyed.has(k)) keyed.set(k, el); }
    const fresh = [...t.content.children], left = { marks: 8 }, made = (el, html) => { madeFrom.set(el, [html, el.className]); return el; }; let at = 0;
    const next = plan.map((el, i) => {
      if (el) return el;
      const n = fresh[at++], k = patchKey(n), m = k && keyed.get(k);
      if (!m || m.nodeName !== n.nodeName) return made(n, rows[i]);
      keyed.delete(k); used.add(m); sync(m, n, left); return made(m, rows[i]);
    });
    for (const n of [...box.childNodes]) if (!used.has(n) && !isGhost(n)) n.remove();
    let ref = box.firstChild;
    for (const n of next) { while (ref && isGhost(ref)) ref = ref.nextSibling; if (n === ref) ref = ref.nextSibling; else box.insertBefore(n, ref); }
  }

  // ---- shift
  const SCOPE = '.reader-scroll, .modal-card, .composer, .list-pane, .side-scroll, .chat-scroll, .st-main, #tk-detail, .tasks-view, .contacts-view, .toasts';
  let inside = false;  // A change within a change: the outer one shows it.
  const boxes = (el) => { const r = el.getBoundingClientRect(); return r.width && r.height ? r : null; };
  function shift(from, change, opts = {}) {
    const box = typeof from === 'string' ? document.querySelector(from) : from;
    if (!box || quiet || inside || reduced() || !box.isConnected || !box.getClientRects().length) return change();
    const scope = box.closest(opts.scope || SCOPE) || box, levels = [];
    for (let b = box; ; b = b.parentElement) { levels.unshift(b); if (b === scope) break; }
    const kids = () => levels.map((b) => [b, [...b.children].filter((c) => !isGhost(c)).slice(0, 80)]);
    const was = new Map(), ids = new Map();
    was.set(scope, scope.getBoundingClientRect());
    for (const [b, list] of kids()) for (const c of list) { const r = boxes(c); if (!r) continue; was.set(c, r); if (c.id) ids.set(c.id, [c, r]); c._in = b; }
    let out; inside = true; try { out = change(); } finally { inside = false; }
    const now = kids();
    stop(scope, 'move'); for (const [, list] of now) for (const c of list) stop(c, 'move');
    const rects = new Map([[scope, scope.getBoundingClientRect()]]);
    for (const [, list] of now) for (const c of list) { const r = boxes(c); if (r) rects.set(c, r); }
    const gone = [...was].filter(([el]) => el !== scope && !rects.has(el) && !(el.id && document.getElementById(el.id) !== el && document.getElementById(el.id)));
    const off = new Map();  // How far each box on the way down is already carried.
    const move = (el, r, px, py) => {
      const o = was.get(el) || (el.id && ids.has(el.id) ? ids.get(el.id)[1] : null); if (!o) return false;
      const dx = o.left - r.left, dy = o.top - r.top; off.set(el, [dx, dy]);
      if (Math.abs(dx - px) > .5 || Math.abs(dy - py) > .5) play(el, 'move', [{ translate: `${dx - px}px ${dy - py}px` }, { translate: '0px 0px' }], { duration: T.base });
      return true;
    };
    move(scope, rects.get(scope), 0, 0);
    for (const [b, list] of now) {
      const [px, py] = off.get(b) || [0, 0], fresh = [];
      for (const c of list) { const r = rects.get(c); if (r && !move(c, r, px, py)) fresh.push([c, r]); }
      if (!fresh.length || opts.enter === null) continue;
      const top = fresh[0][1].top, all = Math.max(1, fresh.at(-1)[1].bottom - top);
      for (const [c, r] of fresh) if (opts.enter === 'pop') pop(c); else reveal(c, (r.top - top) / all);
    }
    for (const [el, r] of gone.slice(0, 8)) ghost(el, r, opts.enter);
    return out;
  }
  function pop(el) { if (!quiet && !reduced()) play(el, 'in', [{ opacity: 0, scale: .8 }, { opacity: 1, scale: 1 }], { duration: T.base }); }
  // Several at once appear from the top down, as the neighbour below uncovers them (part: how far down this one is).
  function reveal(el, part) { play(el, 'in', [{ opacity: 0, clipPath: 'inset(0 0 100% 0)' }, { opacity: 1, clipPath: 'inset(0 0 0 0)' }], { duration: T.base, delay: T.base * .35 * part * part, fill: 'backwards' }); }
  // What went away, as a picture where it was: no key, no focus, no clicks.
  function ghost(el, r, how) {
    const host = el._in; if (!host || !host.isConnected || r.height > innerHeight) return;
    const g = el.cloneNode(true);
    for (const n of [g, ...g.querySelectorAll('[id], [data-id], [data-flip], [name]')]) ['id', 'data-id', 'data-flip', 'data-key', 'name', 'role'].forEach((a) => n.removeAttribute(a));
    g.classList.remove('hidden', 'sel', 'msel', 'on'); g.classList.add('leaving', 'mo-ghost'); g.dataset.ghost = '1'; g.inert = true; g.setAttribute('aria-hidden', 'true');
    Object.assign(g.style, { position: 'absolute', margin: 0, left: 0, top: 0, width: r.width + 'px', height: r.height + 'px', boxSizing: 'border-box', pointerEvents: 'none', animation: 'none', transition: 'none', transform: 'none' });
    host.appendChild(g);
    const at = g.getBoundingClientRect(); g.style.left = (r.left - at.left) + 'px'; g.style.top = (r.top - at.top) + 'px';
    g.animate(how === 'pop' ? [{ opacity: 1 }, { opacity: 0, scale: .8 }] : [{ opacity: 1 }, { opacity: 0 }], { duration: T.out, easing: E.in, fill: 'forwards' }).onfinish = () => g.remove();
    setTimeout(() => g.remove(), T.out + 400);
  }
  function toggle(el, show, opts) {
    if (!el || el.classList.contains('hidden') === !show) return;
    shift(el.parentElement, () => el.classList.toggle('hidden', !show), opts);
  }
  // Words or a number replaced in place; a number that grew comes from below, one that fell from above.
  function text(el, value) {
    const s = value == null ? '' : String(value); if (!el) return;
    const before = el.textContent; if (before === s) return;
    el.textContent = s;
    if (quiet || reduced() || !s) return;
    const a = parseFloat(before), b = parseFloat(s), d = isNaN(a) || isNaN(b) || a === b ? 0 : b > a ? 4 : -4;
    play(el, 'text', [{ opacity: .15, translate: `0px ${d}px` }, { opacity: 1, translate: '0px 0px' }], { duration: T.fast });
  }
  // New things at the end of a conversation or a list.
  function enter(els) { if (!quiet && !reduced()) [].concat(els).slice(-6).forEach((el) => play(el, 'in', [{ opacity: 0, translate: '0px 6px' }, { opacity: 1, translate: '0px 0px' }], { duration: T.base })); }

  // Where the keyed children of box are now (only those near the visible part: a long list costs nothing extra).
  // Only the list's own children move (a conversation's messages ride along with their group, never twice).
  const own = (box, sel) => [...box.children].filter((el) => el.matches(sel) && !el.dataset.ghost);
  function snapshot(box, sel = '[data-flip], [data-id]') {
    if (!box || !box.isConnected || reduced()) return null;
    const view = box.getBoundingClientRect();
    if (!view.height) return null;
    const map = new Map();
    for (const el of own(box, sel)) {
      const k = keyOf(el); if (!k || map.has(k)) continue;
      const r = el.getBoundingClientRect();
      if (r.top > view.bottom + 80) break;
      if (r.bottom < view.top - 80) continue;
      map.set(k, { el, top: r.top, left: r.left, width: r.width, height: r.height, seen: r.bottom > view.top && r.top < view.bottom });
    }
    return { box, sel, map, view, scroll: box.scrollTop, empty: !own(box, sel).length };
  }

  // After box re-rendered: move what moved, settle what is new, fade what went.
  function flip(snap, opts = {}) {
    if (!snap || reduced() || !snap.box.isConnected) return;
    const { box, sel, map } = snap;
    const view = box.getBoundingClientRect();
    const moves = [], enters = []; let kept = 0;
    for (const old of map.values()) stop(old.el, 'move');  // Measured at rest; the old places were read with any movement in them.
    for (const el of own(box, sel)) {
      const k = keyOf(el); if (!k) continue;
      const r = el.getBoundingClientRect();
      if (r.top > view.bottom + 2000) break;
      const visible = r.bottom > view.top && r.top < view.bottom;
      const old = map.get(k);
      if (old) { kept++; old.kept = true; const dy = old.top - r.top; if (Math.abs(dy) > .5 && (visible || old.seen)) moves.push([el, dy]); }
      else if (visible) enters.push(el);
    }
    // Nothing kept: a different list (another folder, results, a page that finished loading) — one soft fade.
    if (!map.size || kept < map.size * .4) {
      if (opts.fade !== false && (map.size || snap.empty)) play(box, 'swap', [{ opacity: .25 }, { opacity: 1 }], { duration: T.fast });
      return;
    }
    for (const [el, dy] of moves) play(el, 'move', [{ translate: `0px ${dy}px` }, { translate: '0px 0px' }], { duration: T.base });
    if (opts.enter !== false) enters.slice(0, 12).forEach((el) =>
      play(el, 'in', [{ opacity: 0, translate: '0px -4px' }, { opacity: 1, translate: '0px 0px' }], { duration: T.base }));
    // Rows that went away fade out where they were, so the rows closing the gap have a reason to move.
    let ghosts = 0;
    for (const old of map.values()) {
      if (old.kept || !old.seen || ghosts++ >= 8) continue;
      const g = old.el;
      if (g.isConnected) continue;
      // A ghost is a picture only: no key, no row, no focus, no clicks.
      g.dataset.ghost = '1'; g.removeAttribute('data-id'); g.removeAttribute('data-flip'); g.removeAttribute('role'); g.inert = true;
      g.classList.remove('sel', 'msel'); g.classList.add('mo-ghost');
      Object.assign(g.style, { position: 'absolute', margin: 0, pointerEvents: 'none', zIndex: -1, boxSizing: 'border-box',
        top: (old.top - snap.view.top + snap.scroll) + 'px', left: (old.left - snap.view.left) + 'px', width: old.width + 'px', height: old.height + 'px' });
      box.appendChild(g);
      g.animate([{ opacity: 1 }, { opacity: 0, transform: 'scale(.98)' }], { duration: T.out, easing: E.in, fill: 'forwards' }).onfinish = () => g.remove();
      setTimeout(() => g.remove(), T.out + 400);
    }
  }
  // Re-render box with fn() and animate the difference.
  function list(box, fn, opts) { const snap = snapshot(box, opts && opts.sel); fn(); flip(snap, opts); }

  function swap(el, opts = {}) {
    if (!el || quiet || reduced()) return;
    play(el, 'swap', [{ opacity: opts.from == null ? 0 : opts.from, translate: `0px ${opts.lift == null ? 4 : opts.lift}px` }, { opacity: 1, translate: '0px 0px' }], { duration: opts.ms || T.fast });
  }

  function leave(el, cls = 'leaving') {
    if (!el || !el.isConnected) return;
    if (reduced()) { el.remove(); return; }
    if (el.parentElement.matches('.toasts')) { shift(el.parentElement, () => el.remove(), { enter: null }); return; }  // The others close the gap as it goes.
    el.classList.add(cls);
    const done = () => el.remove();
    el.addEventListener('transitionend', done, { once: true });
    setTimeout(done, T.out + 80);  // No transition ran (e.g. the element was never painted).
  }

  // A change of the layout (columns appear, collapse, swap): old and new states cross over as a view transition.
  // Returns a promise that settles once the new layout is in the page (focus can follow it).
  let running = null;
  function layout(change, cls = 'vt') {
    if (reduced() || !document.startViewTransition) { change(); return Promise.resolve(); }
    if (running) running.skipTransition();
    const root = document.documentElement;
    root.classList.remove('vt', 'vt-all'); root.classList.add(cls);
    try {
      const t = running = document.startViewTransition(change);
      t.finished.finally(() => { if (running === t) { running = null; root.classList.remove(cls); } });
      t.ready.catch(() => {});  // Skipped by the next change: the layout is still applied, only its animation is not shown.
      return t.updateCallbackDone.catch(() => {});
    } catch { root.classList.remove(cls); change(); return Promise.resolve(); }
  }

  const cross = (change) => layout(change, 'vt-all');

  function bump(el) {
    if (!el || quiet || reduced()) return;
    play(el, 'bump', [{ scale: 1 }, { scale: 1.18 }, { scale: 1 }], { duration: T.base });
  }
  // Numbers in a container that changed since the last call, by key → bump. Call after re-rendering.
  const lastNums = new Map();
  function bumpChanged(scope, items) {  // items: [[key, el]]
    for (const [k, el] of items) {
      const v = el.textContent.trim(), id = scope + ':' + k, before = lastNums.get(id);
      if (before !== undefined && v && v !== before) bump(el);
      lastNums.set(id, v);
    }
  }

  // A menu or pop-up grows from the point it was opened at (inside its own box).
  function origin(el, x, y) {
    const r = el.getBoundingClientRect();
    el.style.setProperty('--origin', `${Math.max(0, Math.min(r.width, x - r.left))}px ${Math.max(0, Math.min(r.height, y - r.top))}px`);
  }

  // Segmented lens (GlassTabs): one sliding glass capsule follows button.on without touching button selectors.
  function syncSeg(seg, snap = false) {
    if (!seg) return;
    let lens = seg.querySelector(':scope > .seg-lens');
    if (!lens) {
      lens = document.createElement('span');
      lens.className = 'seg-lens';
      lens.setAttribute('aria-hidden', 'true');
      seg.prepend(lens);
      seg.classList.add('has-lens');
    }
    const on = seg.querySelector('button.on');
    if (!seg.isConnected || seg.offsetWidth === 0 || !on || on.offsetWidth === 0) {
      lens.style.opacity = '0';
      seg._lensPlaced = false;
      seg._lastOn = on || null;
      return;
    }
    const instant = snap || !seg._lensPlaced || reduced();
    if (instant) lens.classList.add('snap');
    lens.style.width = on.offsetWidth + 'px';
    lens.style.height = on.offsetHeight + 'px';
    lens.style.transform = `translate3d(${on.offsetLeft}px, ${on.offsetTop}px, 0)`;
    lens.style.opacity = '1';
    if (instant) {
      void lens.offsetWidth;
      lens.classList.remove('snap');
    } else if (seg._lastOn && seg._lastOn !== on) {
      lens.classList.add('moving');
      clearTimeout(seg._moveTimer);
      seg._moveTimer = setTimeout(() => lens.classList.remove('moving'), T.base);
    }
    seg._lensPlaced = true;
    seg._lastOn = on;
  }

  function setupSeg(seg) {
    if (!seg || seg._segBound) return;
    seg._segBound = true;
    syncSeg(seg, true);
    // Not the lens itself: placing it changes its own classes, and that would call this again without end.
    new MutationObserver((all) => { if (all.some((m) => !m.target.classList.contains('seg-lens'))) syncSeg(seg, false); }).observe(seg, { subtree: true, attributes: true, attributeFilter: ['class'], childList: true });
    if (window.ResizeObserver) new ResizeObserver(() => syncSeg(seg, !seg._lensPlaced)).observe(seg);
  }

  function initSegments() {
    document.querySelectorAll('.seg').forEach(setupSeg);
  }
  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', initSegments);
  else initSegments();

  // Liquid Glass Menu morphing: pours out of its anchor button (or pointer) and shrinks back on close.
  const isGlass = () => document.documentElement.dataset.surface === 'glass';
  function unmorphMenu(menuEl) {
    if (!menuEl) return;
    if (menuEl._morphAnim) { try { menuEl._morphAnim.cancel(); } catch {} menuEl._morphAnim = null; }
    if (menuEl._anchor) { menuEl._anchor.classList.remove('glass-open'); menuEl._anchor = null; }
  }

  function morphMenu(menuEl, x, y, anchorEl) {
    if (!menuEl) return;
    origin(menuEl, x, y);
    if (menuEl._morphAnim) { try { menuEl._morphAnim.cancel(); } catch {} menuEl._morphAnim = null; }
    if (menuEl._anchor && menuEl._anchor !== anchorEl) menuEl._anchor.classList.remove('glass-open');
    let idx = 0;
    for (const ch of menuEl.children) {
      if (ch.matches('button, .menu-chips, hr')) ch.style.setProperty('--mi', String(Math.min(idx++, 12)));
    }
    const mr = menuEl.getBoundingClientRect();
    let top = 0, right = 0, bottom = 0, left = 0, dx = 0, dy = -6;
    if (mr.width > 0 && mr.height > 0) {
      const ar = anchorEl && anchorEl.isConnected ? anchorEl.getBoundingClientRect() : null;
      if (ar && ar.width > 0 && ar.height > 0) {
        const w = Math.min(mr.width, Math.max(28, ar.width)), h = Math.min(mr.height, Math.max(28, ar.height));
        const cx = Math.max(mr.left + w / 2, Math.min(mr.right - w / 2, (ar.left + ar.right) / 2));
        const cy = Math.max(mr.top + h / 2, Math.min(mr.bottom - h / 2, (ar.top + ar.bottom) / 2));
        top = Math.max(0, Math.round(cy - h / 2 - mr.top));
        bottom = Math.max(0, Math.round(mr.bottom - (cy + h / 2)));
        left = Math.max(0, Math.round(cx - w / 2 - mr.left));
        right = Math.max(0, Math.round(mr.right - (cx + w / 2)));
        dx = Math.max(-14, Math.min(14, Math.round((ar.left + ar.right) / 2 - cx)));
        dy = Math.max(-14, Math.min(14, Math.round((ar.top + ar.bottom) / 2 - cy)));
        anchorEl.classList.add('glass-open');
        menuEl._anchor = anchorEl;
      } else {
        const w = Math.min(mr.width, 32), h = Math.min(mr.height, 32);
        const cx = Math.max(mr.left + w / 2, Math.min(mr.right - w / 2, x));
        const cy = Math.max(mr.top + h / 2, Math.min(mr.bottom - h / 2, y));
        top = Math.max(0, Math.round(cy - h / 2 - mr.top));
        bottom = Math.max(0, Math.round(mr.bottom - (cy + h / 2)));
        left = Math.max(0, Math.round(cx - w / 2 - mr.left));
        right = Math.max(0, Math.round(mr.right - (cx + w / 2)));
        menuEl._anchor = null;
      }
    }
    const clip = `inset(${top}px ${right}px ${bottom}px ${left}px round 14px)`;
    menuEl.style.setProperty('--m-clip', clip);
    menuEl.style.setProperty('--mx', dx + 'px');
    menuEl.style.setProperty('--my', dy + 'px');
    if (isGlass() && !reduced() && mr.width > 0 && mr.height > 0) {
      menuEl._morphAnim = menuEl.animate(
        [{ clipPath: clip, transform: `translate(${dx}px, ${dy}px) scale(.92)` }, { clipPath: 'inset(0px 0px 0px 0px round 16px)', transform: 'none' }],
        { duration: T.liquid, easing: E.liquid }
      );
      menuEl._morphAnim.onfinish = () => { menuEl._morphAnim = null; };
    }
  }

  // Pointer-reactive specular glint for glass surfaces; zero work at rest.
  function bindGlassLight(el) {
    if (!el || el._glassLight) return;
    el._glassLight = true;
    el.addEventListener('pointermove', (e) => {
      if (reduced() || !isGlass()) return;
      const r = el.getBoundingClientRect();
      if (!r.width || !r.height) return;
      el.style.setProperty('--gx', Math.round(e.clientX - r.left) + 'px');
      el.style.setProperty('--gy', Math.round(e.clientY - r.top) + 'px');
    }, { passive: true });
    el.addEventListener('pointerleave', () => {
      el.style.removeProperty('--gx');
      el.style.removeProperty('--gy');
    }, { passive: true });
  }

  // Keep floating glass toolbar height synced to --tb-h and track scrolled content under it.
  function observeReaderToolbar() {
    const bind = (paneSel, barSel, scrollSel) => {
      const pane = document.querySelector(paneSel), bar = document.querySelector(barSel);
      if (!pane || !bar || bar._tbObserved) return;
      bar._tbObserved = true;
      const sync = () => { const h = bar.offsetHeight; if (h) pane.style.setProperty('--tb-h', h + 'px'); };
      if (window.ResizeObserver) new ResizeObserver(sync).observe(bar);
      sync();
      if (scrollSel) {
        const sc = document.querySelector(scrollSel);
        if (sc) sc.addEventListener('scroll', () => pane.classList.toggle('scrolled', sc.scrollTop > 6), { passive: true });
      }
    };
    bind('#reader-body', '#reader-body .reader-toolbar', '#reader-body .reader-scroll');
    bind('#reader-multi', '#reader-multi .reader-toolbar', null);
  }

  return { T, E, reduced, still, patch, patchRows, shift, toggle, text, enter, pop, snapshot, flip, list, swap, leave, layout, cross, bump, bumpChanged, origin, initSegments, syncSeg, morphMenu, unmorphMenu, bindGlassLight, observeReaderToolbar };
})();
