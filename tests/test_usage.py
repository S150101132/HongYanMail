"""Tests for weekly feature usage tracking and two-step soft-hide (H3)."""
from datetime import date, timedelta
import json
from pathlib import Path
import shutil
import tempfile
import unittest

from coremail_desktop.app.backend import MailBackend
from coremail_desktop.app.usage import (
    CANDIDATE_ZERO_WEEKS,
    EXEMPT_SUMMARY,
    FEATURES,
    FEATURE_BY_ID,
    METHOD_TO_FEATURE,
    TRIAL_REMOVE_DAYS,
    UsageTracker,
    iso_week,
    resolve_feature,
)
from coremail_desktop.errors import AppError
from tools.eval.fixtures import EvalWorld


class UsageCatalogAndRoutingTest(unittest.TestCase):
    def test_catalog_unique_and_method_mappings_valid(self):
        ids = [f['id'] for f in FEATURES]
        self.assertEqual(len(ids), len(set(ids)))
        self.assertGreaterEqual(len(FEATURES), 35)
        for fid in METHOD_TO_FEATURE.values():
            self.assertIn(fid, FEATURE_BY_ID)

    def test_background_polling_and_exempt_calls_are_never_counted(self):
        ignored = (
            'poll', 'prefetch', 'cachedView', 'folders', 'messages', 'openMessage',
            'understandPending', 'understandCards', 'understandFetch',
            'tasksMailIndex', 'tasksNewMail', 'tasksAutoMail',
            'usageReport', 'usageTrack', 'setFeatureHidden',
            'profile', 'prefs', 'savedLogin', 'autoLogin', 'login', 'logout',
            'sharedMailboxes', 'aiSettings', 'mcpStatus', 'tasksStatus',
        )
        for method in ignored:
            self.assertIsNone(resolve_feature(method))
        # Plain search & plain send are exempt; filtered search & scheduled send are tracked.
        self.assertIsNone(resolve_feature('searchServer', {'query': 'UAT'}))
        self.assertEqual(resolve_feature('searchServer', {'query': 'UAT', 'filters': {'unread': True}}), 'mail.adv_search')
        self.assertIsNone(resolve_feature('send', {'to': ['a@b.invalid']}))
        self.assertEqual(resolve_feature('send', {'to': ['a@b.invalid'], 'scheduleAt': 123456789}), 'mail.scheduled')
        self.assertEqual(resolve_feature('setPrefs', {'values': {'threads': True}}), 'mail.threads')
        self.assertEqual(resolve_feature('setPrefs', {'values': {'theme': 'dark'}}), 'tools.appearance')
        self.assertEqual(resolve_feature('setPrefs', {'values': {'notesFromMail': False}}), 'ai.notes')


class UsageTrackerReportAndSoftHideTest(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp(prefix='usage-test-'))
        self.addCleanup(shutil.rmtree, self.tmp, True)

    def test_weekly_tiers_candidates_trial_days_and_markdown_export(self):
        path = self.tmp / 'usage.json'
        tracker = UsageTracker(path)
        today = date(2026, 12, 2)
        four_weeks_ago = today - timedelta(days=28)

        # Record earliest activity 28 days ago so observation started then, then record
        # high-frequency (5 calls across recent 4 weeks) and low-frequency usage.
        tracker.record('weekly.plan', now=four_weeks_ago)
        for i in range(5):
            tracker.record('ask.chat', now=today - timedelta(days=i))
        tracker.record('weekly.plan', now=today)
        tracker.set_hidden('tools.archive', True, now=today - timedelta(days=TRIAL_REMOVE_DAYS))

        # Reload from disk to verify persistence and schema privacy.
        reloaded = UsageTracker(path)
        raw_text = path.read_text(encoding='utf-8')
        self.assertIn(iso_week(today), raw_text)
        self.assertNotIn('@', raw_text)

        ai_stats = {
            'proposals': 10, 'plansAccepted': 8, 'plansUndone': 1, 'notesUndone': 0,
            'corrected': 2, 'understandRepaired': 1, 'askRepaired': 1, 'autoMailRepaired': 0,
            'promptTokens': 1000, 'cachedTokens': 750,
        }
        rep = reloaded.report(ai_stats=ai_stats, now=today)
        self.assertTrue(rep['mature'])
        self.assertGreaterEqual(rep['daysObserved'], 28)
        self.assertEqual(len(rep['weeks']), CANDIDATE_ZERO_WEEKS)
        self.assertEqual(rep['exempt'], EXEMPT_SUMMARY)

        by_id = {i['id']: i for i in rep['items']}
        self.assertEqual(by_id['ask.chat']['tier'], 'high')
        self.assertEqual(by_id['weekly.plan']['tier'], 'low')
        self.assertEqual(by_id['tools.archive']['tier'], 'hidden')
        self.assertTrue(by_id['tools.archive']['readyToRemove'])
        self.assertEqual(by_id['mail.autoreply']['tier'], 'unused')
        self.assertTrue(by_id['mail.autoreply']['candidate'])
        self.assertEqual(rep['aiFeedback']['acceptRate'], 0.8)
        self.assertEqual(rep['aiFeedback']['cacheHitRate'], 0.75)

        filename, md = reloaded.export_markdown(ai_stats=ai_stats, now=today)
        self.assertEqual(filename, 'hongyan-usage-2026-12-02.md')
        self.assertIn('H2 AI 质量与反馈指标', md)
        self.assertIn('试隐已满 14 天', md)
        self.assertIn('建议「试隐藏」候选', md)
        self.assertIn('自动回复', md)

    def test_set_hidden_rejects_unknown_feature_id(self):
        tracker = UsageTracker(self.tmp / 'usage.json')
        with self.assertRaises(AppError):
            tracker.set_hidden('unknown.feature', True)


class BackendSoftHideIntegrationTest(unittest.TestCase):
    def test_soft_hide_pauses_background_work_without_losing_data(self):
        with EvalWorld() as world:
            b = world.backend
            # Seed understand + notes + MCP-like behavior and verify initial working state.
            notes_before = list(b._notes_items())
            b.usage_track('ask.chat')
            self.assertEqual(b.usage_report()['counts']['low'], 1)

            # 1. Pause 理解新邮件 while preserving existing cards.
            b.memory.put_card('m-cc-sync', {'kind': 'know', 'sure': True, 'gist': 'ok', 'tag': 'ok', 'ask': '', 'due': '', 'project': '', 'facts': []})
            b.set_feature_hidden('ai.understand', True)
            pending = b.understand_pending()
            self.assertEqual(pending, {'ids': [], 'missing': [], 'left': 0})
            self.assertIsNotNone(b.memory.card('m-cc-sync'))

            # 2. Pause 资料库自动整理 without touching existing notes.
            b.set_feature_hidden('ai.notes', True)
            b._notes_learn('m-cc-sync', [{
                'note': '', 'title': '不应写入', 'folder': '客户',
                'about': '测试', 'domains': ['client-ng.invalid'],
                'add': ['测试条目'], 'replace': [], 'remove': [],
            }], 'salem@client-ng.invalid', False, {})
            self.assertEqual(len(b._notes_items()), len(notes_before))

            # 3. Pause 自动更新新邮件 & shared mailboxes & MCP cleanly.
            b.set_feature_hidden('tasks.auto_mail', True)
            self.assertEqual(b.tasks_new_mail(), [])
            b.set_feature_hidden('mail.shared', True)
            self.assertEqual(b.shared_mailboxes(), [])
            b.set_feature_hidden('ask.mcp', True)
            self.assertIsNone(b.mcp_record())

            # 4. Restore pauses cleanly.
            b.set_feature_hidden('ai.understand', False)
            b.set_feature_hidden('ai.notes', False)
            b.set_feature_hidden('tasks.auto_mail', False)
            b.set_feature_hidden('mail.shared', False)
            b.set_feature_hidden('ask.mcp', False)
            self.assertEqual(b.usage_report()['hidden'], {})


if __name__ == '__main__':
    unittest.main()
