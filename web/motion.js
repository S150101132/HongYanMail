'use strict';
/* 动效 (U12): what CSS cannot do alone. The durations and curves are the :root tokens in style.css
   (--t-*, --ease-*); everything here reads them, so the whole app keeps one rhythm.
   - flip: lists that re-render (innerHTML) keep their rows moving to the new places, new rows
     settle in, removed rows fade where they were. Keyed by data-flip, else data-id.
   - swap: content replaced in place (a message, a task, a card) fades up once; a newer swap
     takes over from wherever the last one was.
   - leave: an element on its way out plays its exit, then goes.
   - layout: a change of the layout itself (side panel, conversation column) as a view transition.
   - bump: a number that changed gives a small nod.
   Only transform and opacity are animated, never layout; under reduced motion nothing moves. */
const MOTION = (() => {
  const reduceQ = matchMedia('(prefers-reduced-motion: reduce)');
  const reduced = () => reduceQ.matches || document.hidden;
  const css = getComputedStyle(document.documentElement);
  const token = (name, fallback) => (css.getPropertyValue(name) || '').trim() || fallback;
  const ms = (name, fallback) => parseFloat(token(name, '')) || fallback;
  const T = { press: ms('--t-press', 90), fast: ms('--t-fast', 150), base: ms('--t-base', 220), slow: ms('--t-slow', 320), out: ms('--t-out', 140), liquid: ms('--t-liquid', 300) };
  const E = { out: token('--ease-out', 'cubic-bezier(.22, 1, .36, 1)'), in: token('--ease-in', 'cubic-bezier(.4, 0, 1, 1)'), std: token('--ease', 'cubic-bezier(.2, 0, 0, 1)'), liquid: token('--ease-liquid', 'cubic-bezier(.22, 1.18, .36, 1)') };
  const keyOf = (el) => el.dataset.flip || (el.dataset.id != null ? (el.dataset.child ? 'c:' : '') + el.dataset.id : '');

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
      if (r.bottom < view.top - 80 || r.top > view.bottom + 80) continue;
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
    for (const el of own(box, sel)) {
      const k = keyOf(el); if (!k) continue;
      const r = el.getBoundingClientRect();
      const visible = r.bottom > view.top && r.top < view.bottom;
      const old = map.get(k);
      if (old) { kept++; old.kept = true; const dy = old.top - r.top; if (Math.abs(dy) > .5 && (visible || old.seen)) moves.push([el, dy]); }
      else if (visible) enters.push(el);
    }
    // Nothing kept: a different list (another folder, results, a page that finished loading) — one soft fade.
    if (!map.size || kept < map.size * .4) {
      if (opts.fade !== false && (map.size || snap.empty)) box.animate([{ opacity: 0 }, { opacity: 1 }], { duration: T.fast, easing: E.out });
      return;
    }
    for (const [el, dy] of moves) el.animate([{ transform: `translateY(${dy}px)` }, { transform: 'none' }], { duration: T.base, easing: E.out });
    if (opts.enter !== false) enters.slice(0, 12).forEach((el) =>
      el.animate([{ opacity: 0, transform: 'translateY(-4px)' }, { opacity: 1, transform: 'none' }], { duration: T.base, easing: E.out, fill: 'backwards' }));
    // Rows that went away fade out where they were, so the rows closing the gap have a reason to move.
    let ghosts = 0;
    for (const old of map.values()) {
      if (old.kept || !old.seen || ghosts++ >= 8) continue;
      const g = old.el;
      if (g.isConnected) continue;
      // A ghost is a picture only: no key, no row, no focus, no clicks.
      g.dataset.ghost = '1'; g.removeAttribute('data-id'); g.removeAttribute('data-flip'); g.removeAttribute('role'); g.inert = true;
      g.classList.remove('sel', 'msel');
      Object.assign(g.style, { position: 'absolute', margin: 0, pointerEvents: 'none', zIndex: 0, boxSizing: 'border-box',
        top: (old.top - snap.view.top + snap.scroll) + 'px', left: (old.left - snap.view.left) + 'px', width: old.width + 'px', height: old.height + 'px' });
      box.appendChild(g);
      g.animate([{ opacity: 1 }, { opacity: 0, transform: 'scale(.98)' }], { duration: T.out, easing: E.in, fill: 'forwards' }).onfinish = () => g.remove();
    }
  }
  // Re-render box with fn() and animate the difference.
  function list(box, fn, opts) { const snap = snapshot(box, opts && opts.sel); fn(); flip(snap, opts); }

  const swaps = new WeakMap();
  function swap(el, opts = {}) {
    if (!el || reduced()) return;
    const prev = swaps.get(el); if (prev) prev.cancel();
    const lift = opts.lift == null ? 4 : opts.lift;
    const a = el.animate([{ opacity: opts.from == null ? 0 : opts.from, transform: `translateY(${lift}px)` }, { opacity: 1, transform: 'none' }],
      { duration: opts.ms || T.fast, easing: E.out });
    swaps.set(el, a);
  }

  function leave(el, cls = 'leaving') {
    if (!el || !el.isConnected) return;
    if (reduced()) { el.remove(); return; }
    el.classList.add(cls);
    const done = () => el.remove();
    el.addEventListener('transitionend', done, { once: true });
    setTimeout(done, T.out + 80);  // No transition ran (e.g. the element was never painted).
  }

  // A change of the layout (columns appear, collapse, swap): old and new states cross over as a view transition.
  // Returns a promise that settles once the new layout is in the page (focus can follow it).
  let running = null;
  function layout(change) {
    if (reduced() || !document.startViewTransition) { change(); return Promise.resolve(); }
    if (running) running.skipTransition();
    const root = document.documentElement;
    root.classList.add('vt');
    try {
      const t = running = document.startViewTransition(change);
      t.finished.finally(() => { if (running === t) { running = null; root.classList.remove('vt'); } });
      t.ready.catch(() => {});  // Skipped by the next change: the layout is still applied, only its animation is not shown.
      return t.updateCallbackDone.catch(() => {});
    } catch { root.classList.remove('vt'); change(); return Promise.resolve(); }
  }

  function bump(el) {
    if (!el || reduced()) return;
    el.animate([{ transform: 'scale(1)' }, { transform: 'scale(1.18)' }, { transform: 'scale(1)' }], { duration: T.base, easing: E.out });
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
    new MutationObserver(() => syncSeg(seg, false)).observe(seg, { subtree: true, attributes: true, attributeFilter: ['class'], childList: true });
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

  return { T, E, reduced, snapshot, flip, list, swap, leave, layout, bump, bumpChanged, origin, initSegments, syncSeg, morphMenu, unmorphMenu, bindGlassLight, observeReaderToolbar };
})();
