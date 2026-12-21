'use strict';
/* 鸿雁 · 功能使用周报与两步软隐藏精简（H3）
 * Privacy-safe: records only feature IDs + integer weekly counts.
 * Zero popups; lives inside a collapsed <details> at the bottom of 设置 → 常规.
 */
(function () {
  const ROOT = document.documentElement;
  const TIER_LABEL = { hidden: T('试隐藏中'), high: T('高频'), low: T('低频'), unused: T('近 4 周零使用') };
  const TIER_ORDER = { hidden: 0, candidate: 1, low: 2, unused: 3, high: 4 };
  let activeFilter = 'all';

  function slug(id) { return 'feat-hide-' + String(id || '').replace(/\./g, '-'); }

  function formatPct(rate, emptyText) {
    return rate === null || rate === undefined ? emptyText : `${(rate * 100).toFixed(1)}%`;
  }

  function renderAiBar(ai) {
    if (!ai) return '';
    const accept = T`${ai.plansAccepted}/${ai.proposals}（${formatPct(ai.acceptRate, T('暂无提议'))}）`;
    const cache = T`${ai.cachedTokens}/${ai.promptTokens}（${formatPct(ai.cacheHitRate, T('暂无统计'))}）`;
    return `<div class="usage-ai-bar">` +
      `<div class="usage-ai-title">${T('H2 AI 质量与反馈（脱敏本地累计）')}</div>` +
      `<div class="usage-ai-grid">` +
        `<span><b>${T('采纳率：')}</b>${esc(accept)}</span>` +
        `<span><b>${T('撤销（邮件/资料）：')}</b>${ai.plansUndone} / ${ai.notesUndone}</span>` +
        `<span><b>${T('分类纠错 / 自纠：')}</b>${ai.corrected} / ${ai.repaired}</span>` +
        `<span><b>${T('API 缓存命中：')}</b>${esc(cache)}</span>` +
      `</div></div>`;
  }

  function buildMarkdownClient(rep) {
    const ai = rep.aiFeedback || {};
    const w = rep.weeks || ['', '', '', ''];
    const lines = [
      T`# 鸿雁功能使用周报（${rep.started} 至 ${rep.today}）`,
      '',
      T`- 观察天数：**${rep.daysObserved} 天**（近 4 周：\`${w.join(' / ')}\`）`,
      T`- 功能分档（共 ${rep.counts.total} 项）：高频 **${rep.counts.high}** · 低频 **${rep.counts.low}** · 近 4 周零使用 **${rep.counts.unused}** · 建议试隐藏候选 **${rep.counts.candidates}** · 试隐藏中 **${rep.counts.hidden}**`,
      T`- 永久豁免：${T(rep.exempt)}`,
      '',
      T('## H2 AI 质量与反馈指标'),
      '',
      T`- 计划采纳率：${ai.plansAccepted || 0}/${ai.proposals || 0}（${formatPct(ai.acceptRate, T('暂无提议'))}）`,
      T`- 撤销次数（邮件/资料）：${ai.plansUndone || 0} / ${ai.notesUndone || 0}`,
      T`- 理解分类纠错 / 后台自纠救回：${ai.corrected || 0} / ${ai.repaired || 0}`,
      T`- API 缓存命中率：${ai.cachedTokens || 0}/${ai.promptTokens || 0}（${formatPct(ai.cacheHitRate, T('暂无统计'))}）`,
      '',
      T`| 功能域 | 子功能 | 状态 | 近4周合计 | ${w[0]} | ${w[1]} | ${w[2]} | ${w[3]} | 累计 |`,
      '| --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |',
    ];
    for (const item of rep.items || []) {
      const counts = item.weekly || [0, 0, 0, 0];
      lines.push(`| ${T(item.group)} | ${T(item.name)} (\`${item.id}\`) | ${TIER_LABEL[item.tier] || item.tier} | ${item.recent4} | ${counts[0]} | ${counts[1]} | ${counts[2]} | ${counts[3]} | ${item.total} |`);
    }
    return lines.join('\n') + '\n';
  }

  const HY_USAGE = window.HY_USAGE = {
    hidden: new Set(),
    report: null,
    _sessionTracked: new Set(),

    isHidden(id) { return this.hidden.has(id); },

    apply() {
      for (const cls of [...ROOT.classList]) {
        if (cls.startsWith('feat-hide-')) ROOT.classList.remove(cls);
      }
      for (const id of this.hidden) ROOT.classList.add(slug(id));
    },

    async load() {
      try {
        const rep = await api('usageReport');
        this.report = rep;
        this.hidden = new Set(Object.keys((rep && rep.hidden) || {}));
        this.apply();
        if ($('#st-usage') && $('#st-usage').open) this.draw();
        return rep;
      } catch (e) {
        return null;
      }
    },

    async render() {
      const box = $('#st-usage-body');
      if (!box) return;
      box.innerHTML = `<div class="muted small">${T('正在加载使用统计…')}</div>`;
      try {
        const rep = await api('usageReport');
        this.report = rep;
        this.hidden = new Set(Object.keys((rep && rep.hidden) || {}));
        this.apply();
        this.draw();
      } catch (err) {
        box.innerHTML = `<div class="muted small">${T`加载失败：${esc((err && err.message) || T('未知错误'))}`}</div>`;
      }
    },

    async toggle(id, hide) {
      try {
        const rep = await api('setFeatureHidden', { feature_id: id, hidden: !!hide });
        this.report = rep;
        this.hidden = new Set(Object.keys((rep && rep.hidden) || {}));
        this.apply();
        this.draw();
        toast(hide ? T('已设为试隐藏（入口已收起、后台任务暂停，历史数据保留）') : T('已恢复显示，后台任务照常运行'));
      } catch (err) { fail(err); }
    },

    track(id, oncePerSession = false) {
      if (!id) return;
      if (oncePerSession) {
        if (this._sessionTracked.has(id)) return;
        this._sessionTracked.add(id);
      }
      api('usageTrack', { feature_id: id }).catch(() => {});
    },

    draw() {
      const box = $('#st-usage-body'), rep = this.report;
      if (!box || !rep) return;
      const c = rep.counts || {};
      const tabs = [
        ['all', T`全部 (${c.total || 0})`],
        ['hidden', T`试隐藏 (${c.hidden || 0})`],
        ['candidate', T`4周零使用候选 (${c.candidates || 0})`],
        ['low', T`低频 (${c.low || 0})`],
        ['unused', T`零使用 (${c.unused || 0})`],
        ['high', T`高频 (${c.high || 0})`],
      ];
      const items = (rep.items || []).filter((item) => {
        if (activeFilter === 'all') return true;
        if (activeFilter === 'candidate') return item.candidate;
        return item.tier === activeFilter;
      }).slice().sort((a, b) => {
        const oa = a.candidate ? TIER_ORDER.candidate : (TIER_ORDER[a.tier] ?? 9);
        const ob = b.candidate ? TIER_ORDER.candidate : (TIER_ORDER[b.tier] ?? 9);
        return oa - ob || a.recent4 - b.recent4;
      });

      const rowsHtml = items.map((item) => {
        const badgeCls = item.hiddenSince ? 'hidden-tag' : item.candidate ? 'cand-tag' : item.tier;
        const badgeText = item.hiddenSince
          ? (item.readyToRemove ? T`试隐 ${item.hiddenDays} 天·可删` : T`试隐 ${item.hiddenDays} 天`)
          : (item.candidate ? T('连续4周0次·建议试隐') : TIER_LABEL[item.tier]);
        const bgHint = item.pausesBg ? T(' · 试隐停后台') : '';
        const btn = item.hiddenSince
          ? `<button class="btn ghost sm usage-toggle" data-fid="${esc(item.id)}" data-hide="0">${T('恢复')}</button>`
          : `<button class="btn ghost sm usage-toggle" data-fid="${esc(item.id)}" data-hide="1">${T('试隐藏')}</button>`;
        return `<div class="usage-row">` +
          `<div class="usage-main">` +
            `<div class="usage-name"><span class="usage-group">${esc(T(item.group))}</span><b>${esc(T(item.name))}</b>` +
              `<span class="usage-badge ${esc(badgeCls)}">${esc(badgeText)}</span></div>` +
            `<div class="muted small">${esc(T(item.desc))}${esc(bgHint)}</div>` +
          `</div>` +
          `<div class="usage-nums muted small" title="${T`近 4 周各自次数：${(item.weekly || []).join(' / ')}`}">` +
            `${T('近4周')} <b>${item.recent4}</b> ${T`次 · 累计 ${item.total}`}` +
          `</div>` +
          `<div class="usage-act">${btn}</div>` +
        `</div>`;
      }).join('') || `<div class="muted small usage-empty">${T('该分类暂无项目。')}</div>`;

      box.innerHTML =
        renderAiBar(rep.aiFeedback) +
        `<div class="usage-head-bar">` +
          `<span class="muted small">${T('已记录')} <b>${rep.daysObserved}</b> ${T`天（${esc(rep.started)} 起）· 连续 4 周零使用标为试隐藏候选 · 绝不存邮件内容`}</span>` +
          `<span class="spacer"></span>` +
          `<button class="btn ghost sm" id="usage-refresh">${T('刷新')}</button>` +
          `<button class="btn ghost sm" id="usage-copy">${T('复制报告')}</button>` +
          `<button class="btn ghost sm" id="usage-export">${T('导出 .md')}</button>` +
        `</div>` +
        `<div class="usage-tabs">${tabs.map(([k, label]) => `<button class="btn ghost sm${activeFilter === k ? ' on' : ''}" data-utab="${k}">${esc(label)}</button>`).join('')}</div>` +
        `<div class="usage-list">${rowsHtml}</div>` +
        `<p class="muted small usage-exempt">${esc(T(rep.exempt))}</p>`;
    },
  };

  document.addEventListener('DOMContentLoaded', () => {
    const details = $('#st-usage');
    if (details) {
      details.addEventListener('toggle', () => { if (details.open) HY_USAGE.render(); });
    }
    const body = $('#st-usage-body');
    if (body) {
      body.addEventListener('click', (e) => {
        const tab = e.target.closest('[data-utab]');
        if (tab) { activeFilter = tab.dataset.utab; HY_USAGE.draw(); return; }
        const tog = e.target.closest('.usage-toggle');
        if (tog) { HY_USAGE.toggle(tog.dataset.fid, tog.dataset.hide === '1'); return; }
        if (e.target.closest('#usage-refresh')) { HY_USAGE.render(); return; }
        if (e.target.closest('#usage-copy') && HY_USAGE.report) {
          api('copyText', { text: buildMarkdownClient(HY_USAGE.report) }).then(() => toast(T('已复制本周功能使用报告'))).catch(fail);
          return;
        }
        if (e.target.closest('#usage-export')) {
          api('usageExport').then((saved) => { if (saved) toast(T('已导出功能使用周报 (.md)')); }).catch(fail);
        }
      });
    }

    // Passive click listeners for pure-frontend features (without polling or touching exempt actions)
    document.addEventListener('click', (e) => {
      if (e.target.closest('#btn-search-filters') || e.target.closest('#sp-run')) HY_USAGE.track('mail.adv_search');
      else if (e.target.closest('#tk-report')) HY_USAGE.track('weekly.plan');
      else if (e.target.closest('#cmp-table')) HY_USAGE.track('compose.tables');
    });
  });
})();
