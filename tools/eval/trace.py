"""Trajectory instrumentation, Context Manifest, and Deterministic Replay for AI evaluation.

Non-invasive wrapper around ChatClient (and fake clients) that computes prefix stability,
extracts prompt-cache usage from OpenAI/DeepSeek/Gemini responses via a RecordingOpener,
records sanitized JSONL traces (no secrets or full email bodies), and replays recorded
responses for deterministic offline unittest regressions.
"""
from __future__ import annotations

import hashlib
import io
import json
import re
import time
from pathlib import Path

RANDOM_MARK_RE = re.compile(r'<<<(?:MAIL|END)-[0-9a-f]{6,}>>>')


def _sha16(text: str) -> str:
    return hashlib.sha256((text or '').encode('utf-8')).hexdigest()[:16]


def est_tokens(text: str) -> int:
    """Rough token estimate (~3 chars/token for mixed Chinese/English) without tokenizer deps."""
    if not text:
        return 0
    return max(1, (len(text) + 2) // 3)


def context_manifest(messages) -> dict:
    """Build a sanitized structural manifest of a chat messages list (never stores text)."""
    items = []
    sys_first = ''
    for i, m in enumerate(messages or ()):
        content = m.get('content')
        text = content if isinstance(content, str) else json.dumps(content or '', ensure_ascii=False)
        if i == 0 and m.get('role') == 'system':
            sys_first = text
        items.append({
            'role': m.get('role', ''),
            'chars': len(text),
            'est_tokens': est_tokens(text),
            'has_random_mark': bool(RANDOM_MARK_RE.search(text)),
            'has_profile': '关于用户（' in text,
            'has_notes_catalog': '【资料目录】' in text,
            'has_tool_calls': bool(m.get('tool_calls')),
        })
    return {
        'message_count': len(items),
        'total_chars': sum(x['chars'] for x in items),
        'total_est_tokens': sum(x['est_tokens'] for x in items),
        'prefix_hash': _sha16(sys_first) if sys_first else '',
        'prefix_512_hash': _sha16(sys_first[:512]) if sys_first else '',
        'prefix_64_hash': _sha16(sys_first[:64]) if sys_first else '',
        'system_chars': len(sys_first),
        'system_has_random_mark': bool(RANDOM_MARK_RE.search(sys_first)),
        'messages': items,
    }


def prefix_stability(traces) -> dict:
    """Compute prefix stability across traces grouped by entry_point.

    Returns per-entry and overall rates of exact full-system-prefix repeats and
    512-char-prefix repeats (directly measuring Prefix Cache compatibility).
    """
    by_entry = {}
    for t in traces:
        ep = t.get('entry_point') or 'unknown'
        ph = t.get('prefix_hash') or ''
        p512 = t.get('prefix_512_hash') or ''
        if ph:
            by_entry.setdefault(ep, []).append((ph, p512))
    per_entry = {}
    total_pairs, full_hits, head_hits = 0, 0, 0
    for ep, pairs in by_entry.items():
        n = len(pairs)
        # How many calls beyond the first in the group reuse an already-seen prefix.
        seen_full, seen_head = set(), set()
        ep_full, ep_head = 0, 0
        for ph, p512 in pairs:
            if ph in seen_full:
                ep_full += 1
            seen_full.add(ph)
            if p512 in seen_head:
                ep_head += 1
            seen_head.add(p512)
        reusable = max(0, n - 1)
        total_pairs += reusable
        full_hits += ep_full
        head_hits += ep_head
        per_entry[ep] = {
            'calls': n,
            'reusable_calls': reusable,
            'full_prefix_hits': ep_full,
            'full_prefix_hit_rate': round(ep_full / reusable, 4) if reusable else 1.0,
            'head512_hit_rate': round(ep_head / reusable, 4) if reusable else 1.0,
            'unique_full_prefixes': len(seen_full),
        }
    return {
        'total_calls': sum(len(v) for v in by_entry.values()),
        'reusable_calls': total_pairs,
        'full_prefix_hits': full_hits,
        'full_prefix_hit_rate': round(full_hits / total_pairs, 4) if total_pairs else 1.0,
        'head512_hit_rate': round(head_hits / total_pairs, 4) if total_pairs else 1.0,
        'by_entry': per_entry,
    }


def extract_usage(payload: dict) -> dict:
    """Extract normalized usage fields from OpenAI / DeepSeek / Gemini JSON response."""
    usage = payload.get('usage') if isinstance(payload, dict) else None
    if not isinstance(usage, dict):
        return {'prompt_tokens': 0, 'completion_tokens': 0, 'cached_tokens': 0, 'total_tokens': 0}
    prompt_tokens = int(usage.get('prompt_tokens') or 0)
    completion_tokens = int(usage.get('completion_tokens') or 0)
    total_tokens = int(usage.get('total_tokens') or (prompt_tokens + completion_tokens))
    cached = int(usage.get('prompt_cache_hit_tokens') or 0)  # DeepSeek field
    details = usage.get('prompt_tokens_details')
    if isinstance(details, dict) and details.get('cached_tokens') is not None:
        cached = max(cached, int(details.get('cached_tokens') or 0))  # OpenAI / Gemini field
    return {
        'prompt_tokens': prompt_tokens,
        'completion_tokens': completion_tokens,
        'cached_tokens': cached,
        'total_tokens': total_tokens,
    }


class _CapturedResponse:
    """Bytes-backed urllib-compatible response context manager."""

    def __init__(self, data: bytes, status: int = 200, headers=None):
        self._bio = io.BytesIO(data)
        self.status = status
        self.headers = headers or {}

    def read(self, amt=-1):
        return self._bio.read(amt)

    def readline(self, limit=-1):
        return self._bio.readline(limit)

    def close(self):
        self._bio.close()

    def __enter__(self):
        return self

    def __exit__(self, *exc):
        self.close()
        return False


class RecordingOpener:
    """Proxy around ChatClient.opener to capture full usage (prompt/completion/cached tokens)
    from non-streaming JSON responses without altering coremail_desktop/ai/client.py."""

    def __init__(self, inner):
        self._inner = inner
        self.last_usage = None

    def open(self, request, timeout=None):
        resp = self._inner.open(request, timeout=timeout)
        accept = ''
        try:
            accept = request.get_header('Accept') or ''
        except Exception:
            accept = ''
        if 'text/event-stream' in accept:
            return resp  # Pass streams straight through untouched.
        try:
            raw = resp.read()
        finally:
            try:
                resp.close()
            except Exception:
                pass
        try:
            parsed = json.loads(raw.decode('utf-8'))
            self.last_usage = extract_usage(parsed)
        except Exception:
            self.last_usage = None
        return _CapturedResponse(raw, getattr(resp, 'status', 200), getattr(resp, 'headers', None))


class TracingClient:
    """Transparent wrapper around ChatClient or any fake/scripted client.

    Preserves `.model`, `.chat()`, `.complete()`, `.stream()`, `.models()`, `.close()`,
    so MailBackend._ai_call / _ai_stream / ask_mailbox work unmodified.
    """

    def __init__(self, inner, case_id: str = '', entry_point: str = ''):
        self._inner = inner
        self.case_id = case_id
        self.entry_point = entry_point
        self.traces = []
        self._round = 0
        self._recorder = None
        if hasattr(inner, 'opener') and not isinstance(getattr(inner, 'opener'), RecordingOpener):
            self._recorder = RecordingOpener(inner.opener)
            inner.opener = self._recorder

    @property
    def model(self):
        return getattr(self._inner, 'model', 'unknown')

    def set_context(self, case_id: str = '', entry_point: str = ''):
        self.case_id = case_id
        self.entry_point = entry_point
        self._round = 0

    def _record(self, mode: str, messages, tools, elapsed_ms: float, usage: dict,
                tool_calls=(), error_code: str = ''):
        self._round += 1
        manifest = context_manifest(messages)
        clean_calls = []
        for c in tool_calls or ():
            try:
                args = json.loads(c.get('arguments') or '{}')
                arg_shape = {k: len(str(v)) for k, v in args.items()} if isinstance(args, dict) else {}
            except Exception:
                arg_shape = {}
            clean_calls.append({'name': c.get('name', ''), 'arg_lens': arg_shape})
        entry = {
            'case_id': self.case_id,
            'entry_point': self.entry_point,
            'round': self._round,
            'mode': mode,
            'model': self.model,
            'latency_ms': round(elapsed_ms, 2),
            'prompt_tokens': usage.get('prompt_tokens', 0),
            'completion_tokens': usage.get('completion_tokens', 0),
            'cached_tokens': usage.get('cached_tokens', 0),
            'total_tokens': usage.get('total_tokens', 0),
            'prefix_hash': manifest['prefix_hash'],
            'prefix_512_hash': manifest['prefix_512_hash'],
            'system_chars': manifest['system_chars'],
            'system_has_random_mark': manifest['system_has_random_mark'],
            'total_chars': manifest['total_chars'],
            'total_est_tokens': manifest['total_est_tokens'],
            'tool_spec_count': len(tools) if tools else 0,
            'tool_calls': clean_calls,
            'error_code': error_code,
            'manifest': manifest,
        }
        self.traces.append(entry)
        return entry

    def _consume_usage(self, total_tokens: int) -> dict:
        if self._recorder and self._recorder.last_usage is not None:
            u = dict(self._recorder.last_usage)
            self._recorder.last_usage = None
            if not u['total_tokens'] and total_tokens:
                u['total_tokens'] = total_tokens
            return u
        return {'prompt_tokens': 0, 'completion_tokens': 0, 'cached_tokens': 0, 'total_tokens': int(total_tokens or 0)}

    def chat(self, messages, max_tokens=800, json_mode=False, temperature=0.3):
        t0 = time.perf_counter()
        err = ''
        tokens = 0
        try:
            kwargs = {'max_tokens': max_tokens, 'json_mode': json_mode}
            if 'temperature' in getattr(self._inner.chat, '__code__', type('', (), {'co_varnames': ()})()).co_varnames:
                kwargs['temperature'] = temperature
            content, tokens = self._inner.chat(messages, **kwargs)
            return content, tokens
        except Exception as exc:
            err = getattr(exc, 'code', type(exc).__name__)
            raise
        finally:
            dt = (time.perf_counter() - t0) * 1000.0
            self._record('chat', messages, None, dt, self._consume_usage(tokens), error_code=err)

    def complete(self, messages, tools=None, max_tokens=800, json_mode=False, temperature=0.3):
        t0 = time.perf_counter()
        err = ''
        tokens = 0
        calls = ()
        try:
            message, tokens = self._inner.complete(messages, tools=tools, max_tokens=max_tokens,
                                                   json_mode=json_mode, temperature=temperature)
            calls = message.get('tool_calls') or ()
            return message, tokens
        except Exception as exc:
            err = getattr(exc, 'code', type(exc).__name__)
            raise
        finally:
            dt = (time.perf_counter() - t0) * 1000.0
            self._record('complete', messages, tools, dt, self._consume_usage(tokens), tool_calls=calls, error_code=err)

    def stream(self, messages, on_delta, cancelled=lambda: False, max_tokens=800):
        t0 = time.perf_counter()
        err = ''
        tokens = 0
        try:
            if hasattr(self._inner, 'stream'):
                text, tokens = self._inner.stream(messages, on_delta, cancelled, max_tokens=max_tokens)
            else:
                text, tokens = self._inner.chat(messages, max_tokens=max_tokens)
                on_delta(text)
            return text, tokens
        except Exception as exc:
            err = getattr(exc, 'code', type(exc).__name__)
            raise
        finally:
            dt = (time.perf_counter() - t0) * 1000.0
            self._record('stream', messages, None, dt, self._consume_usage(tokens), error_code=err)

    def models(self):
        return self._inner.models() if hasattr(self._inner, 'models') else [self.model]

    def close(self):
        if hasattr(self._inner, 'close'):
            self._inner.close()


class ReplayClient:
    """Deterministic offline replay client matching ChatClient interface.

    `steps` is an iterable of response specs:
      - {'content': '...', 'tool_calls': [...], 'tokens': 42}
      - or ('answer', 'text') / ('tools', [(name, args_dict), ...])
      - or an Exception instance to simulate failures (e.g. AppError('AI_BAD_RESPONSE')).
    """

    def __init__(self, steps=(), model='replay-model'):
        self.model = model
        self._steps = list(steps)
        self.calls = []

    def _next(self, messages, tools=None, mode='chat'):
        self.calls.append({'mode': mode, 'messages': json.loads(json.dumps(messages, ensure_ascii=False)), 'tools': tools})
        if not self._steps:
            raise AssertionError(f'ReplayClient ran out of scripted steps at call #{len(self.calls)} ({mode})')
        step = self._steps.pop(0)
        if isinstance(step, Exception):
            raise step
        if isinstance(step, tuple):
            kind, val = step
            if kind == 'answer':
                return {'content': val, 'tool_calls': []}, 25
            if kind == 'tools':
                calls = [{'id': f'r{len(self.calls)}_{i}', 'name': n,
                          'arguments': a if isinstance(a, str) else json.dumps(a, ensure_ascii=False)}
                         for i, (n, a) in enumerate(val)]
                return {'content': '', 'tool_calls': calls}, 30
            raise ValueError(f'Unknown tuple step kind: {kind}')
        if isinstance(step, str):
            return {'content': step, 'tool_calls': []}, 20
        tokens = int(step.get('tokens') or 25)
        return {'content': step.get('content', ''), 'tool_calls': list(step.get('tool_calls') or ())}, tokens

    def chat(self, messages, max_tokens=800, json_mode=False, temperature=0.3):
        msg, tokens = self._next(messages, mode='chat')
        return msg['content'], tokens

    def complete(self, messages, tools=None, max_tokens=800, json_mode=False, temperature=0.3):
        return self._next(messages, tools=tools, mode='complete')

    def stream(self, messages, on_delta, cancelled=lambda: False, max_tokens=800):
        msg, tokens = self._next(messages, mode='stream')
        text = msg['content']
        if text:
            on_delta(text)
        return text, tokens


def write_jsonl(path, records):
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open('w', encoding='utf-8') as f:
        for rec in records:
            f.write(json.dumps(rec, ensure_ascii=False) + '\n')


def read_jsonl(path):
    path = Path(path)
    if not path.exists():
        return []
    with path.open('r', encoding='utf-8') as f:
        return [json.loads(line) for line in f if line.strip()]
