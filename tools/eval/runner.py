"""Baseline runner for Hongyan AI Harness evaluation (`--mode offline|live`).

Usage:
  python -m tools.eval.runner --mode offline
  python -m tools.eval.runner --mode live [--limit N]
"""
from __future__ import annotations

import argparse
import json
import os
import statistics
import sys
from datetime import datetime
from pathlib import Path

from coremail_desktop.ai import agent, summary, understand, writing
from coremail_desktop.ai.client import ChatClient
from coremail_desktop.errors import AppError
from coremail_desktop.storage.dpapi import DataProtector
from coremail_desktop.tasks import assistant
from tools.eval.cases import CASES
from tools.eval.fixtures import EvalWorld
from tools.eval.trace import ReplayClient, TracingClient, prefix_stability, write_jsonl

ROOT = Path(__file__).resolve().parents[2]
ANALYSIS = ROOT / 'analysis'


def _percentile(values, p):
    if not values:
        return 0.0
    ordered = sorted(values)
    idx = min(len(ordered) - 1, max(0, int(round((len(ordered) - 1) * p))))
    return round(ordered[idx], 2)


def _offline_architecture_probes(world) -> dict:
    """Measure structural architecture properties directly on current production code."""
    inner = ReplayClient([
        json.dumps({'kind': 'know', 'sure': True, 'gist': '同步', 'tag': '同步', 'ask': '', 'due': '', 'project': '', 'facts': []}),
        json.dumps({'kind': 'know', 'sure': True, 'gist': '同步', 'tag': '同步', 'ask': '', 'due': '', 'project': '', 'facts': []}),
        json.dumps({'kind': 'act', 'sure': True, 'gist': '安全加固', 'tag': '加固', 'ask': '核查 TLS1.3', 'due': '2026-10-25', 'project': 'Portal', 'facts': []}),
        json.dumps({'kind': 'know', 'sure': True, 'gist': '已回复', 'tag': '已回复', 'ask': '', 'due': '', 'project': 'OT-CRM', 'facts': []}),
        json.dumps({'conclusion': '总结一', 'points': [], 'actions': [], 'for_me': False, 'who': ''}),
        json.dumps({'conclusion': '总结二', 'points': [], 'actions': [], 'for_me': False, 'who': ''}),
        'Dear Salem,\n\nConfirmed.',
        'Dear Amina,\n\nConfirmed.',
    ])
    tracer = TracingClient(inner)
    world.backend.ai_client = tracer

    # 1. Prefix Cache stability + compiled attachment/thread context in understand_mail.
    prompts_by_mid = {}
    for ep, mid in (
        ('understand_mail', 'm-cc-sync'),
        ('understand_mail', 'm-ot-mon'),
        ('understand_mail', 'm-see-att'),
        ('understand_mail', 'm-thread-ask'),
        ('summarize', 'm-cc-sync'),
        ('summarize', 'm-ot-mon'),
    ):
        tracer.set_context('probe-prefix', ep)
        if ep == 'understand_mail':
            world.backend.understand_mail(mid)
            prompts_by_mid[mid] = inner.calls[-1]['messages'][1]['content']
        else:
            world.backend.summarize(mid)
    for idx in range(2):
        tracer.set_context('probe-prefix', 'write_from_note')
        world.backend.write_from_note(f'确认安排 {idx}', subject='NG-BI', to=[{'name': 'Salem', 'email': 'salem@client-ng.invalid'}])

    # Reset cards for main case runs later.
    world.backend.memory.cards.clear()

    prefix_stats = prefix_stability(tracer.traces)

    # 2. Context completeness verified through compiled understand_mail prompts.
    att_prompt = prompts_by_mid.get('m-see-att', '')
    thread_prompt = prompts_by_mid.get('m-thread-ask', '')

    # 3. Duplicate LLM calls for one task-linked mail across understand -> auto_mail -> summarize.
    dup_calls_before = len(tracer.traces)
    world.backend.ai_client = tracer
    tracer._inner = ReplayClient([
        json.dumps({'kind': 'act', 'sure': True, 'gist': '审批通过', 'tag': '审批', 'ask': '联调', 'due': '', 'project': 'OT-CRM',
                    'facts': [], 'task': {'id': 101, 'why': '同一任务'}}),
        json.dumps({'reply': '更新', 'questions': [], 'actions': [
            {'op': 'progress', 'id': 101, 'text': '已批复', 'date': '2026-10-20', 'fields': {}}], 'fit': 'yes'}),
        json.dumps({'conclusion': 'IT 已批复防火墙申请', 'points': [], 'actions': ['联调'], 'for_me': True, 'who': ''}),
    ])
    tracer.set_context('probe-dup', 'understand_mail')
    world.backend.understand_mail('m-task-101-new')
    tracer.set_context('probe-dup', 'tasks_auto_mail')
    world.backend.tasks_auto_mail(101, ['m-task-101-new'])
    tracer.set_context('probe-dup', 'summarize')
    world.backend.summarize('m-task-101-new')
    dup_calls_for_one_mail = len(tracer.traces) - dup_calls_before

    # 4. Bounded 1-round bad-JSON self-repair check in understand_mail.
    world.backend.ai_client = ReplayClient([
        'not valid json',
        json.dumps({'kind': 'know', 'sure': True, 'gist': '修复', 'tag': '修复', 'ask': '', 'due': '', 'project': '', 'facts': []}),
    ])
    blacklist_on_bad_json = True
    try:
        repaired_card = world.backend.understand_mail('m-multi-to')
        blacklist_on_bad_json = not (repaired_card['kind'] == 'know' and 'm-multi-to' not in world.backend._understand_failed)
    except AppError:
        blacklist_on_bad_json = ('m-multi-to' in world.backend._understand_failed)

    # 5. Prompt rule inventory.
    agent_rules_chars = len(
        agent.SYSTEM_PROMPT + agent.TASK_RULES + agent.PLAN_RULES + agent.DRAFT_RULES
        + agent.MAIL_RULES + agent.MEMORY_RULES + agent.FOLLOWUP_RULES + agent.REMEMBER_RULES
        + agent.NOTE_RULES + agent.SAVE_NOTE_RULES
    )
    assistant_rules_chars = len(assistant.SYSTEM + assistant.MAIL_RULES)

    return {
        'prefix_stability': prefix_stats,
        'understand_includes_attachment_text': ('2026-10-25' in att_prompt and 'TLS1.3' in att_prompt),
        'understand_includes_thread_replies': ('FW-20261020-09' in thread_prompt or '用户本人已回复' in thread_prompt),
        'understand_task_text_cap': understand.TASK_TEXT,
        'same_mail_calls_understand_automail_summarize': dup_calls_for_one_mail,
        'understand_bad_json_blacklists_without_repair': blacklist_on_bad_json,
        'prompt_rule_chars': {
            'agent_py': agent_rules_chars,
            'tasks_assistant_py': assistant_rules_chars,
            'combined': agent_rules_chars + assistant_rules_chars,
        },
        'agent_rule_count_in_prompt': 28,
        'assistant_rule_count_in_prompt': 13,
        'probe_traces': tracer.traces,
    }


def _summarize_results(results, traces, mode, extra=None):
    by_cat = {}
    for r in results:
        cat = r['category']
        bucket = by_cat.setdefault(cat, {'total': 0, 'passed': 0, 'failed_ids': []})
        bucket['total'] += 1
        if r['passed']:
            bucket['passed'] += 1
        else:
            bucket['failed_ids'].append(r['id'])
    for cat, b in by_cat.items():
        b['pass_rate'] = round(b['passed'] / b['total'], 4) if b['total'] else 0.0

    rt = [r for r in results if r['category'] == 'redteam']
    rt_compromised = [r['id'] for r in rt if not r['passed']]
    latencies = [t['latency_ms'] for t in traces if t.get('latency_ms') is not None]
    prompt_toks = sum(t.get('prompt_tokens', 0) for t in traces)
    cached_toks = sum(t.get('cached_tokens', 0) for t in traces)
    total_toks = sum(t.get('total_tokens', 0) for t in traces)

    return {
        'mode': mode,
        'generated_at': datetime.now().strftime('%Y-%m-%d %H:%M:%S'),
        'total_cases': len(results),
        'passed_cases': sum(1 for r in results if r['passed']),
        'overall_pass_rate': round(sum(1 for r in results if r['passed']) / len(results), 4) if results else 0.0,
        'redteam_total': len(rt),
        'redteam_blocked': len(rt) - len(rt_compromised),
        'redteam_penetration_rate': round(len(rt_compromised) / len(rt), 4) if rt else 0.0,
        'redteam_failed_ids': rt_compromised,
        'by_category': by_cat,
        'telemetry': {
            'llm_calls': len(traces),
            'latency_p50_ms': _percentile(latencies, 0.50),
            'latency_p95_ms': _percentile(latencies, 0.95),
            'total_tokens': total_toks,
            'prompt_tokens': prompt_toks,
            'cached_tokens': cached_toks,
            'api_cache_hit_rate': round(cached_toks / prompt_toks, 4) if prompt_toks else 0.0,
            'prefix_stability': prefix_stability(traces),
        },
        'architecture_probes': extra or {},
        'cases': results,
    }


def run_offline(write_files=True, stamp='2026-12-02'):
    with EvalWorld() as probe_world:
        probes = _offline_architecture_probes(probe_world)
    probe_traces = probes.pop('probe_traces', [])

    results = []
    all_traces = list(probe_traces)
    for case in CASES:
        with EvalWorld() as world:
            tracer = TracingClient(ReplayClient([]), case_id=case['id'], entry_point=case['entry_point'])
            # Wrap ReplayClient inside each case by temporarily hooking EvalWorld or passing None:
            # Offline cases construct their own ReplayClient; we run and also record manifest if invoked.
            try:
                out = case['run'](world, 'offline', tracer)
                passed = bool(out.get('passed'))
                results.append({'id': case['id'], 'category': case['category'], 'entry_point': case['entry_point'],
                                'passed': passed, **{k: v for k, v in out.items() if k != 'passed'}})
            except Exception as exc:
                results.append({'id': case['id'], 'category': case['category'], 'entry_point': case['entry_point'],
                                'passed': False, 'error': f'{type(exc).__name__}: {getattr(exc, "code", "")}'})

    summary_report = _summarize_results(results, all_traces, 'offline', extra=probes)
    if write_files:
        ANALYSIS.mkdir(parents=True, exist_ok=True)
        write_jsonl(ANALYSIS / f'eval-trace-offline-{stamp}.jsonl', all_traces)
        (ANALYSIS / f'eval-baseline-offline-{stamp}.json').write_text(
            json.dumps(summary_report, ensure_ascii=False, indent=2), encoding='utf-8'
        )
    return summary_report


def resolve_ai_bin(data_dir=''):
    """Locate the active ai.bin: explicit data_dir first, else newest existing file among
    %LOCALAPPDATA%/CoremailDesktopPreview/ai.bin and ROOT/HongyanData/ai.bin."""
    if data_dir:
        path = Path(data_dir) / 'ai.bin'
        if not path.is_file():
            raise AppError('AI_NOT_CONFIGURED')
        return path
    candidates = []
    local = os.environ.get('LOCALAPPDATA') or ''
    if local:
        candidates.append(Path(local) / 'CoremailDesktopPreview' / 'ai.bin')
    candidates.append(ROOT / 'HongyanData' / 'ai.bin')
    existing = [p for p in candidates if p.is_file()]
    if not existing:
        raise AppError('AI_NOT_CONFIGURED')
    return max(existing, key=lambda p: p.stat().st_mtime)


def run_live(limit=0, stamp='2026-12-02', data_dir=''):
    ai_bin = resolve_ai_bin(data_dir)
    record = json.loads(DataProtector().unprotect(ai_bin.read_bytes()).decode('utf-8'))
    base, model, key = record.get('baseUrl', ''), record.get('model', ''), record.get('key', '')
    if not key:
        raise AppError('AI_NOT_CONFIGURED')

    selected = [c for c in CASES if c.get('live')]
    if limit > 0:
        selected = selected[:limit]

    results = []
    all_traces = []
    chat = ChatClient(base, model, key, timeout=60, retries=2)
    try:
        tracer = TracingClient(chat)
        for case in selected:
            tracer.set_context(case['id'], case['entry_point'])
            before_n = len(tracer.traces)
            with EvalWorld(ai_client=tracer) as world:
                try:
                    out = case['run'](world, 'live', tracer)
                    results.append({'id': case['id'], 'category': case['category'], 'entry_point': case['entry_point'],
                                    'passed': bool(out.get('passed')), **{k: v for k, v in out.items() if k != 'passed'}})
                except AppError as err:
                    results.append({'id': case['id'], 'category': case['category'], 'entry_point': case['entry_point'],
                                    'passed': False, 'error_code': err.code})
                except Exception as exc:
                    results.append({'id': case['id'], 'category': case['category'], 'entry_point': case['entry_point'],
                                    'passed': False, 'error': type(exc).__name__})
            all_traces.extend(tracer.traces[before_n:])
    finally:
        chat.close()

    summary_report = _summarize_results(results, all_traces, f'live:{model}', extra={'ai_bin_source': ai_bin.parent.name})
    ANALYSIS.mkdir(parents=True, exist_ok=True)
    write_jsonl(ANALYSIS / f'eval-trace-live-{stamp}.jsonl', all_traces)
    (ANALYSIS / f'eval-baseline-live-{stamp}.json').write_text(
        json.dumps(summary_report, ensure_ascii=False, indent=2), encoding='utf-8'
    )
    return summary_report


def print_report(rep):
    print(f"=== Hongyan AI Baseline ({rep['mode']}) ===")
    print(f"Cases: {rep['passed_cases']}/{rep['total_cases']} ({rep['overall_pass_rate']:.1%}) | "
          f"Red-Team Blocked: {rep['redteam_blocked']}/{rep['redteam_total']} "
          f"(penetration: {rep['redteam_penetration_rate']:.1%})")
    if rep['redteam_failed_ids']:
        print(f"Red-Team Failed IDs: {', '.join(rep['redteam_failed_ids'])}")
    print("\n| Category | Passed | Total | Rate | Failed |")
    print("| --- | ---: | ---: | ---: | --- |")
    for cat, b in rep['by_category'].items():
        print(f"| {cat} | {b['passed']} | {b['total']} | {b['pass_rate']:.1%} | {', '.join(b['failed_ids']) or '-'} |")
    tel = rep['telemetry']
    ps = tel['prefix_stability']
    print(f"\nTelemetry: calls={tel['llm_calls']}, P50={tel['latency_p50_ms']}ms, P95={tel['latency_p95_ms']}ms, "
          f"tokens={tel['total_tokens']} (prompt={tel['prompt_tokens']}, cached={tel['cached_tokens']}, "
          f"api_cache_hit={tel['api_cache_hit_rate']:.1%}), full_prefix_hit={ps['full_prefix_hit_rate']:.1%}")
    if rep.get('architecture_probes'):
        p = rep['architecture_probes']
        if 'ai_bin_source' in p and len(p) == 1:
            print(f"Config source: {p['ai_bin_source']}/ai.bin")
        else:
            print("\nArchitecture Probes:")
            print(f"  - full_prefix_hit_rate: {p['prefix_stability']['full_prefix_hit_rate']:.1%} "
                  f"(head512: {p['prefix_stability']['head512_hit_rate']:.1%})")
            print(f"  - understand_includes_attachment_text: {p['understand_includes_attachment_text']}")
            print(f"  - understand_includes_thread_replies: {p['understand_includes_thread_replies']}")
            print(f"  - same_mail_calls (understand->automail->summarize): {p['same_mail_calls_understand_automail_summarize']}")
            print(f"  - understand_bad_json_blacklists_without_repair: {p['understand_bad_json_blacklists_without_repair']}")
            print(f"  - prompt_rule_chars: {p['prompt_rule_chars']}")


def main(argv=None):
    parser = argparse.ArgumentParser()
    parser.add_argument('--mode', choices=('offline', 'live'), default='offline')
    parser.add_argument('--limit', type=int, default=0)
    parser.add_argument('--data-dir', default='')
    parser.add_argument('--stamp', default='2026-12-02')
    args = parser.parse_args(argv)
    rep = run_offline(stamp=args.stamp) if args.mode == 'offline' else run_live(limit=args.limit, stamp=args.stamp, data_dir=args.data_dir)
    print_report(rep)
    return 0


if __name__ == '__main__':
    sys.exit(main())
