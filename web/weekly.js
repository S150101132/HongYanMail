'use strict';
/* 周报: one editable local record, with AI generation for either part. */
const Weekly = (() => {
  const modal = $('#weekly'), fields = $('#weekly-fields'), paste = $('#weekly-pasted'), plan = $('#weekly-plan');
  const weekButtons = $$('#weekly-week button[data-offset]');
  const days = [T('周一'), T('周二'), T('周三'), T('周四'), T('周五'), T('周六'), T('周日')];
  const slots = [['morning', T('上午')], ['afternoon', T('下午')], ['evening', T('晚上')]];
  let record, trigger, timer, savedTimer, loading = false, closing = false, dirty = false, generating = '', genReq = '', undoable = null;
  let saving = Promise.resolve(true);

  // 「重新」 only when there is something to write over.
  const filled = (v) => typeof v === 'string' ? !!v.trim() : !!v && typeof v === 'object' && Object.values(v).some(filled);
  function labels() {
    $('#weekly-gen-summary').textContent = record && filled(record.days) ? T('重新生成总结') : T('生成总结');
    $('#weekly-gen-plan').textContent = record && filled(record.plan) ? T('重新生成计划') : T('生成计划');
  }
  function controls() {
    labels();
    fields.disabled = !record || loading || !!generating || closing;
    $('#weekly-gen-summary').disabled = $('#weekly-gen-plan').disabled = fields.disabled;
    weekButtons.forEach((b) => { b.disabled = loading || !!generating || closing; });
    $('#weekly-close').disabled = loading || closing;
    if (loading || generating) clearTimeout(savedTimer);
    $('#weekly-status').textContent = loading ? T('正在打开…') : generating ? generating === 'summary' ? T('正在生成总结…') : T('正在生成计划…') : '';
  }

  function showSaved() {
    if (loading || generating || closing || !record) return;
    $('#weekly-status').textContent = T('已保存');
    clearTimeout(savedTimer);
    savedTimer = setTimeout(() => { if (!loading && !generating && !closing) $('#weekly-status').textContent = ''; }, 1600);
  }

  function save() {
    clearTimeout(timer);
    if (!dirty || !record) return saving;
    dirty = false;
    const payload = structuredClone(record);
    const request = api('weeklySave', { record: payload }).then(() => {
      if (saving === request && !dirty) showSaved();
      return true;
    }, (err) => {
      if (saving === request && record?.key === payload.key) dirty = true;
      fail(err);
      return false;
    });
    saving = request;
    return request;
  }

  function changed() {
    dirty = true; undoable = null; labels();
    clearTimeout(timer);
    timer = setTimeout(save, 250);
  }

  function editor(items, index, label, rows, placeholder, onEdit) {
    const cell = document.createElement('div'); cell.className = 'weekly-editor';
    const input = document.createElement('textarea');
    input.rows = rows; input.maxLength = 2000; input.value = items[index] || ''; input.placeholder = placeholder;
    input.setAttribute('aria-label', label);
    const copy = document.createElement('button'); copy.className = 'icon-btn weekly-copy';
    function copied(ok) {
      const has = !!input.value.trim();
      copy.classList.toggle('copied', ok);
      copy.classList.toggle('hidden', !has);
      copy.innerHTML = iconSvg(ok ? 'check' : 'copy');
      copy.title = ok ? T`已复制${label}` : T`复制${label}`;
      copy.setAttribute('aria-label', copy.title);
      copy.disabled = !has;
    }
    copied(false);
    input.oninput = () => { items[index] = input.value; copied(false); onEdit?.(); changed(); };
    copy.onclick = async () => {
      const text = input.value;
      if (await copyText(text, label) && input.value === text) copied(true);
    };
    cell.append(input, copy);
    return cell;
  }

  function renderDays() {
    $('#weekly-days').replaceChildren(...days.map((label, index) => {
      const row = document.createElement('div'); row.className = 'weekly-day';
      const title = document.createElement('b'); title.textContent = label;
      row.append(title, editor(record.days, index, T`${label}总结`, 2, T('日总结')));
      return row;
    }));
  }

  function renderCarried(container, items) {
    const carried = items.filter((text) => text.trim());
    container.classList.toggle('hidden', !carried.length);
    if (!carried.length) { container.replaceChildren(); return; }
    const label = document.createElement('span'); label.textContent = T('系统自动带入');
    const list = document.createElement('ul');
    list.append(...carried.map((text) => {
      const item = document.createElement('li'); item.textContent = text;
      return item;
    }));
    container.replaceChildren(label, list);
  }

  function renderSlot(day, key, name) {
    const items = record.plan[day][key];
    const slot = document.createElement('div'); slot.className = 'weekly-slot';
    const heading = document.createElement('b'); heading.textContent = name; heading.className = 'weekly-slot-label';
    const carry = document.createElement('div'); carry.className = 'weekly-carry'; carry.dataset.carry = `${day}-${key}`;
    renderCarried(carry, record.plan[day - 1]?.[key] || []);
    function updateNext() {
      const next = $(`[data-carry="${day + 1}-${key}"]`, plan);
      if (next) renderCarried(next, items);
    }
    const label = T`${days[day]}${name}`;
    const makeEditor = (i) => {
      const cell = editor(items, i, T`${label}新增第 ${i + 1} 条`, 2, T('计划条目'), updateNext);
      if (i > 0) {
        const del = document.createElement('button'); del.className = 'icon-btn weekly-copy danger';
        del.innerHTML = iconSvg('close'); del.title = T('删除条目'); del.setAttribute('aria-label', del.title);
        del.onclick = () => {
          items.splice(i, 1);
          const fresh = renderSlot(day, key, name);
          slot.replaceWith(fresh);
          updateNext(); changed();
          $$('textarea', fresh)[Math.max(0, i - 1)]?.focus();
        };
        cell.append(del);
      }
      return cell;
    };
    const editors = Array.from({ length: Math.max(1, items.length) }, (_, i) => makeEditor(i));
    const add = document.createElement('button'); add.className = 'btn ghost sm weekly-add';
    add.textContent = T('+ 添加条目');
    add.setAttribute('aria-label', T`${label}添加条目`);
    add.classList.toggle('hidden', editors.length >= 3);
    add.onclick = () => {
      const index = editors.length;
      while (items.length <= index) items.push('');
      const cell = makeEditor(index);
      editors.push(cell); add.before(cell); $('textarea', cell).focus();
      add.classList.toggle('hidden', editors.length >= 3);
      changed();
    };
    slot.append(heading, carry, ...editors, add);
    return slot;
  }

  function renderPlan() {
    plan.replaceChildren(...days.map((label, index) => {
      const row = document.createElement('div'); row.className = 'weekly-grid weekly-plan-day';
      const title = document.createElement('b'); title.textContent = label;
      row.append(title, ...slots.map(([key, name]) => renderSlot(index, key, name)));
      return row;
    }));
  }

  function hide() {
    clearTimeout(savedTimer);
    if (genReq) { const req = genReq; genReq = ''; generating = ''; api('cancelAi', { reqs: [req] }).catch(() => {}); }
    modal.classList.add('hidden'); $('#app').inert = false;
    record = null; dirty = false; saving = Promise.resolve(true);
    if (trigger && !trigger.closest('.hidden')) trigger.focus();
  }

  function renderRecord(next) {
    record = next;
    undoable = null;
    const last = record.offset === 1;
    const short = (d) => d.slice(5).split('-').map(Number).join('.');
    $('#weekly-title').textContent = T`第 ${record.week} 周 · ${short(record.from)}–${short(record.to)}`;
    weekButtons.forEach((b) => {
      const active = Number(b.dataset.offset) === record.offset;
      b.classList.toggle('on', active);
      b.setAttribute('aria-pressed', active ? 'true' : 'false');
    });
    const pasteLabel = last ? T('上周已填的计划（可粘贴）') : T('本周已填的计划（可粘贴）');
    $('#weekly-paste-summary').textContent = pasteLabel;
    paste.setAttribute('aria-label', pasteLabel);
    $('#weekly-days-title').textContent = T`${last ? T('上周总结') : T('本周总结')}（第 ${record.week} 周）`;
    $('#weekly-plan-title').textContent = T`${last ? T('本周计划') : T('下周计划')}（第 ${record.nextWeek} 周）`;
    $('#weekly-paste').classList.toggle('hidden', record.hasCurrentPlan);
    $('#weekly-paste').open = false; paste.value = record.pastedPlan;
    renderDays(); renderPlan();
    fields.classList.remove('hidden'); $('#weekly-body').scrollTop = 0;
  }

  async function open(offset = 'auto') {
    if (!modal.classList.contains('hidden')) return;
    trigger = document.activeElement;
    $('#app').inert = true;
    modal.classList.remove('hidden'); fields.classList.add('hidden');
    $('#weekly-title').textContent = T('周报');
    loading = true; controls();
    try {
      renderRecord(await api('weeklyOpen', { offset }));
    } catch (err) { hide(); fail(err); }
    finally { loading = false; controls(); if (record) $('#weekly-close').focus(); }
  }

  async function switchWeek(offset) {
    if (!record || loading || generating || closing || record.offset === offset) return;
    loading = true; controls();
    try {
      if (!(await save())) {
        if (!(await confirmDialog(T('切换周报'), T('当前周报修改未保存。切换周次会丢失这些修改。'), T('切换'), true))) return;
        dirty = false;
      }
      renderRecord(await api('weeklyOpen', { offset }));
    } catch (err) { fail(err); }
    finally { loading = false; controls(); }
  }

  async function close() {
    if (loading || closing) return;
    if (generating) { hide(); return; }
    closing = true; controls();
    try {
      if (await save() || await confirmDialog(T('关闭周报'), T('周报修改未保存。关闭窗口会丢失这些修改。'), T('关闭'), true)) hide();
    } finally { closing = false; controls(); }
  }

  async function generate(part) {
    if (!record || loading || generating || closing) return;
    const req = 'wk-' + Math.random().toString(36).slice(2, 10);
    generating = part; genReq = req; controls();
    try {
      if (!(await save())) return;
      const before = structuredClone(part === 'summary' ? record.days : record.plan), key = record.key;
      const result = await api('weeklyGenerate', { part, offset: record.offset, req });
      if (genReq !== req || record?.key !== result.key) return;
      // Keep the other part's input values and copy marks intact.
      if (part === 'summary') { record.days = result.days; renderDays(); $('#weekly-body').scrollTop = 0; }
      else { record.plan = result.plan; renderPlan(); $('#weekly-plan-title').scrollIntoView({ block: 'start' }); }
      const mine = undoable = {};
      toast(part === 'summary' ? T('总结已生成') : T('计划已生成'), { action: { label: T('撤销'), run: () => {
        if (record?.key !== key || undoable !== mine) { toast(T('之后又改过，没有撤销')); return; }
        if (part === 'summary') { record.days = before; renderDays(); } else { record.plan = before; renderPlan(); }
        changed();
      } } });
    } catch (err) { if (genReq === req && err?.code !== 'AI_CANCELLED') fail(err); }
    finally { if (genReq === req) { generating = ''; genReq = ''; controls(); } }
  }

  function key(e) {
    if (e.key === 'Escape' && !e.isComposing) { e.preventDefault(); close(); }
    if (e.key !== 'Tab') return;
    const focusable = $$('button:enabled, textarea:enabled, summary', modal).filter((el) => el.offsetParent);
    const index = focusable.indexOf(document.activeElement);
    if (index < 0 || (e.shiftKey ? index === 0 : index === focusable.length - 1)) {
      e.preventDefault(); focusable[e.shiftKey ? focusable.length - 1 : 0]?.focus();
    }
  }

  paste.oninput = () => { record.pastedPlan = paste.value; changed(); };
  weekButtons.forEach((b) => (b.onclick = () => switchWeek(Number(b.dataset.offset))));
  $('#weekly-close').onclick = close;
  $('#weekly-gen-summary').onclick = () => generate('summary');
  $('#weekly-gen-plan').onclick = () => generate('plan');
  return { open, key };
})();
