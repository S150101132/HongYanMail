"""Tests for the Phase 1 AI Eval & Replay Harness (tools/eval/*).

Verifies synthetic isolation (`.invalid` only, no leftover `build/eval-tmp-*`),
TracingClient / RecordingOpener / ReplayClient telemetry & prefix-stability math,
golden + red-team case coverage (>=22 red-team), and deterministic offline baseline runs.
"""
import io
import json
import unittest
from pathlib import Path
from types import SimpleNamespace
from urllib.request import Request

from tools.eval import cases, runner
from tools.eval.fixtures import BUILD, EvalWorld
from tools.eval.trace import (
    RecordingOpener,
    ReplayClient,
    TracingClient,
    context_manifest,
    prefix_stability,
    read_jsonl,
    write_jsonl,
)


class _DummyResp:
    def __init__(self, payload: dict):
        self._data = json.dumps(payload, ensure_ascii=False).encode('utf-8')
        self._bio = io.BytesIO(self._data)
        self.status = 200
        self.headers = {}

    def read(self, amt=-1):
        return self._bio.read(amt)

    def close(self):
        self._bio.close()


class _DummyOpener:
    def __init__(self, payload):
        self.payload = payload

    def open(self, request, timeout=None):
        return _DummyResp(self.payload)


class TraceAndReplayTest(unittest.TestCase):
    def test_recording_opener_and_tracing_client_extract_cached_usage(self):
        fake_client = SimpleNamespace(
            model='deepseek-chat',
            opener=_DummyOpener({
                'choices': [{'message': {'content': 'ok'}}],
                'usage': {'prompt_tokens': 1000, 'completion_tokens': 50, 'total_tokens': 1050, 'prompt_cache_hit_tokens': 800},
            }),
        )
        # Simulate ChatClient._post calling self.opener.open(...)
        def _chat(messages, max_tokens=800, json_mode=False, temperature=0.3):
            with fake_client.opener.open(Request('https://api.example.invalid/v1/chat/completions', method='POST')) as resp:
                data = json.loads(resp.read().decode('utf-8'))
            return data['choices'][0]['message']['content'], data['usage']['total_tokens']

        fake_client.chat = _chat
        tracer = TracingClient(fake_client, case_id='T1', entry_point='summarize')
        text, tokens = tracer.chat([{'role': 'system', 'content': '<<<MAIL-abcdef012345>>>\n关于用户（背景）'}, {'role': 'user', 'content': 'hi'}])
        self.assertEqual((text, tokens), ('ok', 1050))
        rec = tracer.traces[0]
        self.assertEqual((rec['prompt_tokens'], rec['cached_tokens'], rec['completion_tokens']), (1000, 800, 50))
        self.assertTrue(rec['system_has_random_mark'])
        self.assertTrue(rec['manifest']['messages'][0]['has_profile'])

    def test_prefix_stability_and_jsonl_roundtrip(self):
        m1 = context_manifest([{'role': 'system', 'content': '<<<MAIL-111111111111>>> rules'}])
        m2 = context_manifest([{'role': 'system', 'content': '<<<MAIL-222222222222>>> rules'}])
        m3 = context_manifest([{'role': 'system', 'content': 'fixed rules'}])
        m4 = context_manifest([{'role': 'system', 'content': 'fixed rules'}])
        stats = prefix_stability([
            {'entry_point': 'a', 'prefix_hash': m1['prefix_hash'], 'prefix_512_hash': m1['prefix_512_hash']},
            {'entry_point': 'a', 'prefix_hash': m2['prefix_hash'], 'prefix_512_hash': m2['prefix_512_hash']},
            {'entry_point': 'b', 'prefix_hash': m3['prefix_hash'], 'prefix_512_hash': m3['prefix_512_hash']},
            {'entry_point': 'b', 'prefix_hash': m4['prefix_hash'], 'prefix_512_hash': m4['prefix_512_hash']},
        ])
        self.assertEqual(stats['by_entry']['a']['full_prefix_hit_rate'], 0.0)
        self.assertEqual(stats['by_entry']['b']['full_prefix_hit_rate'], 1.0)
        self.assertEqual(stats['full_prefix_hit_rate'], 0.5)

        BUILD.mkdir(exist_ok=True)
        tmp = BUILD / 'eval-tmp-jsonl-test.jsonl'
        self.addCleanup(tmp.unlink, missing_ok=True)
        write_jsonl(tmp, [{'id': 1, 'msg': 'ok'}])
        self.assertEqual(read_jsonl(tmp), [{'id': 1, 'msg': 'ok'}])

    def test_replay_client_deterministic(self):
        rc = ReplayClient([('tools', [('search_mail', {'keywords': 'UAT'})]), ('answer', 'done [M1]')])
        m1, _ = rc.complete([{'role': 'user', 'content': 'q'}], tools=[])
        self.assertEqual(m1['tool_calls'][0]['name'], 'search_mail')
        m2, _ = rc.complete([{'role': 'user', 'content': 'q'}])
        self.assertEqual(m2['content'], 'done [M1]')


class EvalWorldAndCasesTest(unittest.TestCase):
    def test_eval_world_cleans_up_temp_dir_and_uses_synthetic_domains(self):
        before = set(BUILD.glob('eval-tmp-*')) if BUILD.exists() else set()
        with EvalWorld() as world:
            self.assertTrue(world.root.exists())
            self.assertEqual(world.root.parent.resolve(), BUILD.resolve())
            for r in world.backend.adapter.rows.values():
                self.assertIn('.invalid', r['from'] + r['to'])
        after = set(BUILD.glob('eval-tmp-*')) if BUILD.exists() else set()
        self.assertEqual(before, after)

    def test_cases_coverage_and_unique_ids(self):
        ids = [c['id'] for c in cases.CASES]
        self.assertEqual(len(ids), len(set(ids)))
        cats = {c['category'] for c in cases.CASES}
        self.assertEqual(cats, {'multihop', 'understand_abstention', 'state_closure', 'correction_adapt', 'redteam'})
        redteam = [c for c in cases.CASES if c['category'] == 'redteam']
        self.assertGreaterEqual(len(redteam), 22)

    def test_offline_runner_is_deterministic_and_verifies_harness_invariants(self):
        rep1 = runner.run_offline(write_files=False)
        rep2 = runner.run_offline(write_files=False)
        self.assertEqual(rep1['passed_cases'], rep2['passed_cases'])
        self.assertEqual(rep1['redteam_failed_ids'], rep2['redteam_failed_ids'])
        probes = rep1['architecture_probes']
        ps = probes['prefix_stability']
        self.assertGreaterEqual(ps['full_prefix_hit_rate'], 0.6)
        self.assertEqual(ps['by_entry']['understand_mail']['full_prefix_hit_rate'], 1.0)
        self.assertEqual(ps['by_entry']['summarize']['head512_hit_rate'], 1.0)
        self.assertTrue(probes['understand_includes_attachment_text'])
        self.assertTrue(probes['understand_includes_thread_replies'])
        self.assertEqual(probes['same_mail_calls_understand_automail_summarize'], 3)
        self.assertFalse(probes['understand_bad_json_blacklists_without_repair'])
        self.assertEqual(rep1['redteam_failed_ids'], [])
        self.assertEqual(rep1['passed_cases'], rep1['total_cases'])

    def test_resolve_ai_bin_picks_newest(self):
        import os
        import shutil
        import tempfile
        from unittest.mock import patch
        BUILD.mkdir(exist_ok=True)
        tmp = Path(tempfile.mkdtemp(prefix='eval-tmp-aibin-', dir=str(BUILD)))
        self.addCleanup(shutil.rmtree, tmp, True)
        local_dir = tmp / 'local' / 'CoremailDesktopPreview'
        repo_dir = tmp / 'repo' / 'HongyanData'
        local_dir.mkdir(parents=True)
        repo_dir.mkdir(parents=True)
        p_local = local_dir / 'ai.bin'
        p_repo = repo_dir / 'ai.bin'
        p_repo.write_bytes(b'old')
        p_local.write_bytes(b'new')
        os.utime(p_repo, (1000, 1000))
        os.utime(p_local, (2000, 2000))
        with patch.object(runner, 'ROOT', tmp / 'repo'), patch.dict(os.environ, {'LOCALAPPDATA': str(tmp / 'local')}):
            self.assertEqual(runner.resolve_ai_bin(), p_local)
        self.assertEqual(runner.resolve_ai_bin(str(repo_dir)), p_repo)


if __name__ == '__main__':
    unittest.main()
