'use strict';
/* 鸿雁 · 粘贴与清除格式：从网页、OA、ERP、Word、WPS、聊天软件复制过来的文本和富文本，
   去掉来源的字体、字号、颜色、底色、行高和定位样式，只留基本结构（段落、列表、粗斜下划、
   安全链接与图片），使粘贴内容融入当前正文的默认上下文格式。No app.js globals. */

const PASTE_DROP_TAGS = 'style,script,noscript,meta,link,title,head,iframe,object,embed,svg,canvas,video,audio,template';
const PASTE_BLOCK_SEL = 'p,div,h1,h2,h3,h4,h5,h6,li,blockquote,pre,table,hr';
const PASTE_RICH_SEL = 'b,i,u,s,sub,sup,a,ul,ol,li,blockquote,pre,hr,img,table,.hy-mention';
const PASTE_CONTAINER_TAGS = new Set(['P', 'DIV', 'SECTION', 'ARTICLE', 'HEADER', 'FOOTER', 'MAIN', 'ASIDE', 'NAV', 'FIGCAPTION', 'FIGURE', 'ADDRESS', 'DL', 'DT', 'DD']);
const PASTE_INLINE_WRAPPERS = new Set(['SPAN', 'FONT', 'MARK', 'SMALL', 'BIG', 'ABBR', 'CITE', 'TIME', 'LABEL', 'INS', 'Q', 'KBD', 'SAMP', 'VAR', 'CODE']);
const PASTE_EMPH_TAGS = new Set(['B', 'STRONG', 'I', 'EM', 'U', 'S', 'DEL', 'STRIKE', 'SUB', 'SUP']);
const PASTE_SAFE_SRC = /^(data:image\/(?:png|jpe?g|gif|webp|bmp);base64,|https?:\/\/)/i;
const PASTE_SAFE_HREF = /^(https?:\/\/|mailto:)/i;
const PASTE_CLEAR_PROPS = ['font-family', 'font-size', 'font-weight', 'font-style', 'color', 'background', 'background-color', 'text-decoration', 'text-decoration-line', 'line-height', 'letter-spacing', 'word-spacing'];
const PASTE_CLEAR_SKIP_TAGS = new Set(['TABLE', 'THEAD', 'TBODY', 'TFOOT', 'TR', 'TD', 'TH', 'IMG', 'BR', 'HR']);

function pasteKeepAttrs(el, allow) {
  const keep = new Set(allow);
  for (const name of Array.from(el.attributes, (a) => a.name)) {
    if (!keep.has(name.toLowerCase())) el.removeAttribute(name);
  }
}

function pasteUnwrap(el) {
  const parent = el.parentNode;
  if (!parent) return;
  while (el.firstChild) parent.insertBefore(el.firstChild, el);
  parent.removeChild(el);
}

function pasteReplaceTag(el, tagName) {
  const next = el.ownerDocument.createElement(tagName);
  while (el.firstChild) next.appendChild(el.firstChild);
  el.replaceWith(next);
  return next;
}

function pasteParseFragment(html) {
  const doc = new DOMParser().parseFromString(String(html || ''), 'text/html');
  if (!doc || !doc.body) return null;
  const bodyHtml = doc.body.innerHTML;
  const frag = bodyHtml.match(/<!--StartFragment-->([\s\S]*)<!--EndFragment-->/);
  if (frag && !/^\s*<(\/|(tr|td|th|col|colgroup|tbody|thead|tfoot|caption)[\s>])/i.test(frag[1])) {
    const sub = new DOMParser().parseFromString(frag[1], 'text/html');
    if (sub && sub.body) return sub.body;
  }
  return doc.body;
}

function pasteExtractText(root) {
  const blocks = [];
  let inline = '';
  const flush = () => {
    const line = inline.replace(/\u00a0/g, ' ');
    if (line || blocks.length) blocks.push(line);
    inline = '';
  };
  const walk = (node) => {
    if (node.nodeType === 3) {
      inline += node.nodeValue || '';
      return;
    }
    if (node.nodeType !== 1) return;
    const tag = node.tagName.toUpperCase();
    if (tag === 'BR') { inline += '\n'; return; }
    const isBlock = /^(P|DIV|H[1-6]|LI|BLOCKQUOTE|PRE|TR|HR)$/.test(tag);
    if (isBlock && inline) flush();
    for (const child of Array.from(node.childNodes)) walk(child);
    if (isBlock) flush();
  };
  for (const child of Array.from(root.childNodes)) walk(child);
  if (inline) blocks.push(inline.replace(/\u00a0/g, ' '));
  while (blocks.length && !blocks[blocks.length - 1]) blocks.pop();
  return blocks.join('\n').replace(/\r\n?/g, '\n');
}

function cleanPastedHtml(html, opts = {}) {
  const plain = opts.plain ? String(opts.plain) : '';
  const keepTables = Boolean(opts.keepTables);
  if (!html || !String(html).trim()) {
    return plain ? { mode: 'text', text: plain.replace(/\r\n?/g, '\n') } : null;
  }
  const root = pasteParseFragment(html);
  if (!root) return plain ? { mode: 'text', text: plain.replace(/\r\n?/g, '\n') } : null;

  const isPreservedTable = (el) => keepTables && el.nodeType === 1 && (el.matches('table[data-hy-table]') || el.matches('div[data-hy-scroll]'));
  const inPreservedTable = (el) => keepTables && Boolean(el.closest && el.closest('table[data-hy-table], div[data-hy-scroll]'));

  // Remove non-content / dangerous elements outside preserved tables.
  Array.from(root.querySelectorAll(PASTE_DROP_TAGS)).forEach((el) => {
    if (!inPreservedTable(el)) el.remove();
  });

  // Detect whether the pasted selection has multiple leaf blocks (for H1-H6 handling).
  const leafBlocks = Array.from(root.querySelectorAll(PASTE_BLOCK_SEL)).filter((el) => {
    if (el.querySelector(PASTE_BLOCK_SEL)) return false;
    return el.tagName === 'HR' || el.tagName === 'TABLE' || (el.textContent || '').trim() !== '' || Boolean(el.querySelector('img,table,hr'));
  });
  const multiBlock = leafBlocks.length > 1;

  const walk = (node) => {
    if (node.nodeType === 8) { node.remove(); return; }
    if (node.nodeType !== 1) return;
    if (isPreservedTable(node)) return;
    if (node.classList && node.classList.contains('hy-mention')) {
      pasteKeepAttrs(node, ['class', 'data-mention', 'contenteditable', 'style']);
      node.setAttribute('class', 'hy-mention');
      return;
    }

    for (const child of Array.from(node.childNodes)) walk(child);
    if (node === root) return;

    const tag = node.tagName.toUpperCase();

    if (tag === 'IMG') {
      const src = (node.getAttribute('src') || '').trim();
      const wAttr = node.getAttribute('width');
      const hAttr = node.getAttribute('height');
      if (!PASTE_SAFE_SRC.test(src) || (wAttr === '1' && hAttr === '1')) {
        node.remove();
        return;
      }
      const alt = node.getAttribute('alt');
      const w = parseInt(wAttr, 10);
      const h = parseInt(hAttr, 10);
      pasteKeepAttrs(node, []);
      node.setAttribute('src', src);
      if (alt !== null) node.setAttribute('alt', alt);
      if (w > 0) node.setAttribute('width', String(w));
      if (h > 0) node.setAttribute('height', String(h));
      node.setAttribute('style', 'max-width:100%');
      return;
    }

    if (tag === 'A') {
      const href = (node.getAttribute('href') || '').trim();
      if (PASTE_SAFE_HREF.test(href)) {
        pasteKeepAttrs(node, []);
        node.setAttribute('href', href);
        if (!node.textContent && !node.querySelector('img')) node.remove();
      } else {
        pasteUnwrap(node);
      }
      return;
    }

    if (PASTE_EMPH_TAGS.has(tag)) {
      const st = node.style;
      const fw = (st.fontWeight || '').toLowerCase();
      const fs = (st.fontStyle || '').toLowerCase();
      const td = (st.textDecoration || st.textDecorationLine || '').toLowerCase();
      if ((tag === 'B' || tag === 'STRONG') && (fw === 'normal' || fw === 'lighter' || (/^\d+$/.test(fw) && parseInt(fw, 10) < 600))) {
        pasteUnwrap(node);
        return;
      }
      if ((tag === 'I' || tag === 'EM') && fs === 'normal') {
        pasteUnwrap(node);
        return;
      }
      if ((tag === 'U' || tag === 'S' || tag === 'DEL' || tag === 'STRIKE') && td === 'none') {
        pasteUnwrap(node);
        return;
      }
      const map = { STRONG: 'b', EM: 'i', DEL: 's', STRIKE: 's' };
      const target = map[tag] ? pasteReplaceTag(node, map[tag]) : node;
      pasteKeepAttrs(target, []);
      if (!target.textContent && !target.querySelector('img,br')) target.remove();
      return;
    }

    if (PASTE_INLINE_WRAPPERS.has(tag)) {
      const st = node.style;
      const fw = (st.fontWeight || '').toLowerCase();
      const fs = (st.fontStyle || '').toLowerCase();
      const td = (st.textDecoration || st.textDecorationLine || '').toLowerCase();
      const bold = fw === 'bold' || (/^\d+$/.test(fw) && parseInt(fw, 10) >= 700);
      const italic = fs === 'italic' || fs === 'oblique';
      const underline = /\bunderline\b/.test(td) && !node.closest('a');
      const strike = /\bline-through\b/.test(td);
      const flags = [];
      if (bold) flags.push('b');
      if (italic) flags.push('i');
      if (underline) flags.push('u');
      if (strike) flags.push('s');
      if (!flags.length || (!node.textContent && !node.querySelector('img,br'))) {
        pasteUnwrap(node);
        return;
      }
      let outer = node.ownerDocument.createElement(flags[0]);
      let inner = outer;
      for (let k = 1; k < flags.length; k++) {
        const w = node.ownerDocument.createElement(flags[k]);
        inner.appendChild(w);
        inner = w;
      }
      while (node.firstChild) inner.appendChild(node.firstChild);
      node.replaceWith(outer);
      return;
    }

    if (/^H[1-6]$/.test(tag)) {
      const p = pasteReplaceTag(node, 'p');
      if (multiBlock && (p.textContent.trim() || p.querySelector('img'))) {
        const b = p.ownerDocument.createElement('b');
        while (p.firstChild) b.appendChild(p.firstChild);
        p.appendChild(b);
      }
      return;
    }

    if (tag === 'OL') {
      const start = parseInt(node.getAttribute('start'), 10);
      pasteKeepAttrs(node, []);
      if (start > 1) node.setAttribute('start', String(start));
      return;
    }

    if (tag === 'UL' || tag === 'LI' || tag === 'BLOCKQUOTE' || tag === 'BR' || tag === 'HR') {
      pasteKeepAttrs(node, []);
      return;
    }

    if (tag === 'PRE') {
      if (!/\n/.test(node.textContent || '')) pasteUnwrap(node);
      else pasteKeepAttrs(node, []);
      return;
    }

    if (PASTE_CONTAINER_TAGS.has(tag)) {
      let el = tag === 'P' || tag === 'DIV' ? node : pasteReplaceTag(node, 'div');
      pasteKeepAttrs(el, []);
      if (el.tagName === 'DIV') {
        const children = Array.from(el.childNodes);
        const hasBlock = children.some((c) => c.nodeType === 1 && c.matches(PASTE_BLOCK_SEL));
        const hasDirectInline = children.some((c) => (c.nodeType === 3 && c.nodeValue.trim() !== '') || (c.nodeType === 1 && !c.matches(PASTE_BLOCK_SEL)));
        if (hasBlock && !hasDirectInline) pasteUnwrap(el);
      }
      return;
    }

    // Unknown or Word-specific tags (e.g. <o:p>, orphaned <td>/<tr> when !keepTables).
    if (node.parentElement && node.parentElement.tagName === 'P' && !node.textContent.trim() && !node.querySelector('img,br') && !node.parentElement.textContent.trim() && !node.parentElement.querySelector('img,br')) {
      node.replaceWith(node.ownerDocument.createElement('br'));
    } else {
      pasteUnwrap(node);
    }
  };

  walk(root);

  if (!root.querySelector(PASTE_RICH_SEL)) {
    if (plain) return { mode: 'text', text: plain.replace(/\r\n?/g, '\n') };
    const text = pasteExtractText(root);
    return text ? { mode: 'text', text } : null;
  }

  // Single-block inline unwrap so inline rich snippets (e.g. a link in a <div>) stay inline.
  if (!keepTables && root.children.length === 1 && Array.from(root.childNodes).every((n) => n.nodeType === 1 || (n.nodeType === 3 && !n.nodeValue.trim()))) {
    const child = root.firstElementChild;
    if ((child.tagName === 'P' || child.tagName === 'DIV') && !child.matches('div[data-hy-scroll]') &&
        !child.querySelector('p,div,ul,ol,li,blockquote,pre,table,hr,br') && (!plain || !/[\r\n]/.test(plain.trim()))) {
      pasteUnwrap(child);
    }
  }

  return { mode: 'html', html: root.innerHTML };
}

function clearFormatting(editor) {
  if (!editor) return;
  editor.focus();
  document.execCommand('removeFormat', false);
  document.execCommand('unlink', false);
  const sel = getSelection();
  if (sel && sel.rangeCount && editor.contains(sel.anchorNode)) {
    const range = sel.getRangeAt(0);
    const els = Array.from(editor.querySelectorAll('*')).filter((el) => {
      if (PASTE_CLEAR_SKIP_TAGS.has(el.tagName.toUpperCase())) return false;
      if (el.closest('.hy-signature, .hy-quote, .hy-mention')) return false;
      return range.intersectsNode(el);
    });
    for (let i = els.length - 1; i >= 0; i--) {
      const el = els[i];
      if (!el.isConnected) continue;
      if (el.style) {
        PASTE_CLEAR_PROPS.forEach((p) => el.style.removeProperty(p));
        if (!el.getAttribute('style')) el.removeAttribute('style');
      }
      ['color', 'face', 'size', 'bgcolor', 'class'].forEach((a) => el.removeAttribute(a));
      if (/^H[1-6]$/.test(el.tagName)) {
        const style = el.getAttribute('style');
        const p = pasteReplaceTag(el, 'p');
        if (style) p.setAttribute('style', style);
      } else if ((el.tagName === 'SPAN' || el.tagName === 'FONT') && !el.attributes.length) {
        pasteUnwrap(el);
      }
    }
  }
  editor.dispatchEvent(new Event('input', { bubbles: true }));
}
