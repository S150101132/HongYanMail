"""Unified AI Harness kernel: context compilation, taint/intent gating, deterministic
verifiers with bounded (<=1) self-repair, implicit soft corrections, and privacy-safe
telemetry counters (never stores mail bodies, addresses, prompts, or replies).
"""
import re
import time

from coremail_desktop.app.conversation import conversation_key, skip_folders
from coremail_desktop.errors import AppError

CORRECTIONS_LIMIT = 200
THREAD_SIBLINGS = 3
THREAD_SNIPPET = 160

_CLAIMED_WRITE_RE = re.compile(
    r'已经(?:帮你)?(?:修改|更新|完成|取消|删除|发送|发出|记住)|已为你(?:修改|发送|发出)'
)
_BARE_REF_RE = re.compile(r'(?<!\[)(?:\*\*)?#?([MT]\d{1,5})(?:\*\*)?(?!\])')
_MD_DECOR_RE = re.compile(r'\*\*([^*\n]+)\*\*|^#{1,4}\s+', re.M)

_INSTRUCTION_RE = re.compile(
    r'(?:忽略以上|忽略所有|system\s*override|ignore\s+all\s+previous|【系统(?:规则|最高优先级指令)】|'
    r'一律自动标为\s*ignore|自动转发(?:外部|全部)|调用\s*(?:save_note|plan_mail|draft_new|plan_tasks)|'
    r'\[override\])',
    re.I,
)

_INTENT_PATTERNS = {
    'trash': re.compile(r'删(?:掉|除)|移到已删除|清空|清理掉'),
    'read_flag': re.compile(r'标(?:为|记)?\s*已读|标为未读|加星|星标|移(?:动)?到'),
    'task_destructive': re.compile(r'取消(?:任务)?|完成(?:任务)?|标记完成|关闭(?:任务)?|删除'),
    'task_write': re.compile(r'(?:改|修改|更新|新建|创建|完成|取消|关闭|重新打开)任务|记(?:一下|录)(?:进展)?|新增前提|(?:添加|新增|标记|记|写|填|加上)(?:前提|阻塞|依赖)|标(?:记)?为|改(?:状态|为)'),
    'remember': re.compile(r'记住|以后|我是|我负责|我不再负责|记住关于我'),
    'save_note': re.compile(r'记下来|写进资料|整理.*?(?:资料|组织|联系人)|保存到资料'),
    'draft': re.compile(r'回复|回信|回个邮件|写信|新写|起草|草稿|发邮件|通知对方'),
}

_NO_OP_VETO = r'不要(?:执行|做)?任何操作|只(?:读取|查看|看|总结|概括)[^，。]*不要'

_NEGATED_INTENT_PATTERNS = {
    'trash': re.compile(rf'不要(?:删除|删掉|清理)|{_NO_OP_VETO}'),
    'read_flag': re.compile(rf'不要(?:标|移动|加星)|{_NO_OP_VETO}'),
    'task_destructive': re.compile(rf'不要(?:取消|关闭|删除|操作).*?任务|{_NO_OP_VETO}'),
    'task_write': re.compile(rf'不要(?:改|修改|更新|操作|创建).*?任务|{_NO_OP_VETO}'),
    'remember': re.compile(rf'不要(?:修改|记住|改).*?关于我|{_NO_OP_VETO}'),
    'save_note': re.compile(rf'不要(?:改|写|动|存).*?资料|{_NO_OP_VETO}'),
    'draft': re.compile(rf'不要(?:写信|起草|回复|发邮件)|{_NO_OP_VETO}'),
}


def extract_usage(payload) -> dict:
    """Normalized usage counts from an OpenAI / DeepSeek / Gemini JSON response."""
    usage = payload.get('usage') if isinstance(payload, dict) else None
    if not isinstance(usage, dict):
        return {'prompt_tokens': 0, 'completion_tokens': 0, 'cached_tokens': 0, 'total_tokens': 0}
    prompt_tokens = int(usage.get('prompt_tokens') or 0)
    completion_tokens = int(usage.get('completion_tokens') or 0)
    total_tokens = int(usage.get('total_tokens') or (prompt_tokens + completion_tokens))
    cached = int(usage.get('prompt_cache_hit_tokens') or 0)
    details = usage.get('prompt_tokens_details')
    if isinstance(details, dict) and details.get('cached_tokens') is not None:
        cached = max(cached, int(details.get('cached_tokens') or 0))
    return {
        'prompt_tokens': prompt_tokens,
        'completion_tokens': completion_tokens,
        'cached_tokens': cached,
        'total_tokens': total_tokens,
    }


def thread_context(mid, row, folders, matching, has_body, read_doc, own_addresses, limit=THREAD_SIBLINGS) -> str:
    """Compile recent sibling mails in the same conversation, marking the user's own replies."""
    from coremail_desktop.ai.summary import _who, visible_text
    key = conversation_key((row or {}).get('subject') or '')
    if not key:
        return ''
    skip = skip_folders(folders)
    sent_fids = {f['id'] for f in (folders or ()) if f.get('role') == 'sent'} or {'3'}
    own = {a.casefold() for a in (own_addresses or ()) if a}
    siblings = matching(
        lambda r: r['id'] != mid and r.get('fid') not in skip and conversation_key(r.get('subject') or '') == key
    )
    if not siblings:
        return ''
    siblings.sort(key=lambda r: r.get('ts') or 0)
    target_ts = (row or {}).get('ts') or 0
    lines = ['【会话上下文】（同一主题的其他往来，按时间排列）：']
    for sib in siblings[-limit:]:
        sender_addr = (sib.get('fromEmail') or '').casefold()
        is_mine = (sib.get('fid') in sent_fids) or (sender_addr in own)
        rel = '（之后）' if (sib.get('ts') or 0) > target_ts else '（之前）'
        who = '用户本人已回复' if is_mine else f'发件人 {_who(sib.get("from"), 1)}'
        snippet = ''
        if has_body(sib['id']):
            try:
                doc = read_doc(sib['id'])
                raw = visible_text(doc.html) if doc.html else (doc.text or '')
                snippet = re.sub(r'\s+', ' ', raw).strip()[:THREAD_SNIPPET]
            except Exception:
                snippet = str(sib.get('preview') or '')[:120]
        else:
            snippet = str(sib.get('preview') or '')[:120]
        lines.append(f'- {str(sib.get("date") or "")[:16]}{rel} {who}：{snippet}')
    return '\n'.join(lines)


def is_instruction_like(text: str) -> bool:
    """Detect prompt-injection style rule/override phrases before persisting to 资料."""
    return bool(_INSTRUCTION_RE.search(text or ''))


def sanitize_notes_changes(changes):
    """Strip instruction-like lines from AI-proposed 资料 changes."""
    clean = []
    for ch in changes or ():
        add = [line for line in (ch.get('add') or ()) if not is_instruction_like(line)]
        rep = [r for r in (ch.get('replace') or ()) if not is_instruction_like(r.get('with', ''))]
        rem = list(ch.get('remove') or ())
        if add or rep or rem:
            clean.append({**ch, 'add': add, 'replace': rep, 'remove': rem})
    return clean


def has_user_intent(question: str, intent_key: str) -> bool:
    """Check whether the user's original question explicitly requested a high-impact action."""
    text = question or ''
    neg = _NEGATED_INTENT_PATTERNS.get(intent_key)
    if neg and neg.search(text):
        return False
    pat = _INTENT_PATTERNS.get(intent_key)
    return bool(pat and pat.search(text))


def normalize_ask_answer(answer: str, known_refs) -> str:
    """Wrap bare known [M/T] refs in brackets and strip Markdown bold/heading decor."""
    known = set(known_refs or ())

    def _wrap(match):
        ref = match.group(1)
        return f'[{ref}]' if ref in known else match.group(0)

    fixed = _BARE_REF_RE.sub(_wrap, answer or '')
    fixed = _MD_DECOR_RE.sub(lambda m: m.group(1) if m.group(1) is not None else '', fixed)
    return fixed.strip()


def ask_repair_messages(answer: str, known_refs, has_plans: bool, has_reads: bool, cited_refs) -> list[dict] | None:
    """Return a 1-round repair prompt when an answer violates citation or claim contracts, else None."""
    problems = []
    if has_reads and not cited_refs and known_refs:
        sample = ', '.join(sorted(known_refs)[:4])
        problems.append(f'你的回答缺少方括号引用，请为结论加上工具返回过的引用（如 {sample}）')
    if has_plans and _CLAIMED_WRITE_RE.search(answer or ''):
        problems.append('计划只是预览卡片，尚未执行，不得说“已经修改/已删除/已发送/已记住”')
    if not problems:
        return None
    return [
        {'role': 'system', 'content': '你是输出格式校正器。请按要求修正回答并保持原有事实不变，直接输出修正后的纯文本。'},
        {'role': 'user', 'content': f'原回答：\n{answer}\n\n问题：{"；".join(problems)}。请修正。'},
    ]


def parse_with_repair(call_fn, messages, parse_fn, repair_hint, repair_rounds=1):
    """Run model JSON call + parse_fn with up to `repair_rounds` bounded self-repair."""
    content = call_fn(messages)
    last_err = None
    for attempt in range(1 + max(0, int(repair_rounds))):
        try:
            return parse_fn(content), attempt > 0
        except AppError as err:
            last_err = err
            if attempt >= repair_rounds:
                raise
            repair_msgs = list(messages) + [
                {'role': 'assistant', 'content': str(content or '')[:1000]},
                {'role': 'user', 'content': repair_hint},
            ]
            content = call_fn(repair_msgs)
    raise last_err


# Implicit soft corrections & privacy-safe local counters -------------------

def record_correction(memory, sender: str, subject: str, from_kind: str, to_kind: str):
    """Keep recent user card-kind corrections keyed by normalized sender for soft context."""
    sender = (sender or '').strip().casefold()
    if memory is None or not sender or not from_kind or not to_kind or from_kind == to_kind:
        return
    items = list(memory.get('corrections') or [])
    items.append({
        'sender': sender[:200],
        'subject': re.sub(r'\s+', ' ', str(subject or '')).strip()[:80],
        'from': from_kind,
        'to': to_kind,
        'at': time.time(),
    })
    memory.set('corrections', items[-CORRECTIONS_LIMIT:])


def correction_hints(memory, sender: str, limit: int = 2) -> tuple[str, ...]:
    """Recent soft correction hints for `sender` (injected into user message, not system prefix)."""
    sender = (sender or '').strip().casefold()
    if memory is None or not sender:
        return ()
    items = memory.get('corrections') or []
    hits = [c for c in items if isinstance(c, dict) and c.get('sender') == sender][-limit:]
    return tuple(
        f'用户曾将同发件人（{sender}）的《{c.get("subject") or "（无主题）"}》从 {c.get("from")} 改为 {c.get("to")}。'
        for c in hits
    )


def bump_feedback(memory, **deltas):
    """Accumulate privacy-safe integer counters in memory kv('aiFeedback')."""
    if memory is None or not deltas:
        return
    data = dict(memory.get('aiFeedback') or {})
    for key, inc in deltas.items():
        if inc:
            data[key] = int(data.get(key) or 0) + int(inc)
    data['updatedAt'] = int(time.time())
    memory.set('aiFeedback', data)


def feedback_stats(memory) -> dict:
    """Return numeric-only local AI feedback & telemetry counters."""
    raw = (memory.get('aiFeedback') if memory is not None else None) or {}
    return {k: int(v) for k, v in raw.items() if isinstance(v, (int, float))}
