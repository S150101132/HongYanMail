"""Performance & concurrency regression tests for transport, cache, crypto, send, AI and shell."""
import gzip
import http.client
import json
import shutil
import tempfile
import threading
import time
import unittest
from pathlib import Path
from unittest import mock
from urllib.request import Request, build_opener

from coremail_desktop.ai.agent import ask
from coremail_desktop.ai.tools import MailboxTools
from coremail_desktop.app.backend import MailBackend
from coremail_desktop.app.cache import MailCache
from coremail_desktop.app.demo import DemoAdapter, demo_certificate
from coremail_desktop.crypto.service import CryptoService
from coremail_desktop.drafts.store import DraftStore
from coremail_desktop.errors import AppError
from coremail_desktop.models import DraftAttachment, DraftDocument
from coremail_desktop.protocol import keepalive
from coremail_desktop.protocol.coremail import CoremailAdapter, DesktopSession
from coremail_desktop.protocol.keepalive import KeepAliveHTTPSHandler
from probe.coremail_transport import CoremailError, decode_extended_json
from tests.test_app_backend import XorProtector, local_services_stub


class ExtendedJsonTests(unittest.TestCase):
    def test_decode_extended_json_handles_strings_dates_and_errors(self):
        src = '{"msg":"literal !!date \'2026-01-01 00:00:00\'","at":!!date \'2026-11-30 14:00:00\',"n":1}'
        decoded = decode_extended_json(src)
        self.assertEqual(decoded['msg'], "literal !!date '2026-01-01 00:00:00'")
        self.assertEqual(decoded['at'], '2026-11-30 14:00:00')
        self.assertEqual(decoded['n'], 1)
        self.assertEqual(decode_extended_json('{"plain":true}'), {'plain': True})
        with self.assertRaises(CoremailError):
            decode_extended_json('{"bad": !!date invalid}')

    def test_decode_extended_json_fast_on_large_payload(self):
        rows = [f'{{"id":"m{i}","at":!!date \'2026-11-30 12:00:00\',"subject":"hello !!date world {i}"}}' for i in range(1500)]
        payload = '{"code":"S_OK","var":[' + ','.join(rows) + ']}'
        start = time.perf_counter()
        result = decode_extended_json(payload)
        elapsed = time.perf_counter() - start
        self.assertEqual(len(result['var']), 1500)
        self.assertLess(elapsed, 0.5)


class KeepAliveGzipAndStreamTests(unittest.TestCase):
    def test_gzip_decompression_and_sse_streaming(self):
        class FakeResp:
            def __init__(self, body, status=200, headers=None, stream_chunks=None):
                self._body = body
                self._chunks = list(stream_chunks or [])
                self.status = status
                self.reason = 'OK'
                self.will_close = False
                self._closed = False
                self.msg = http.client.HTTPMessage()
                for k, v in (headers or {}).items():
                    self.msg[k] = v

            def read(self, amt=None):
                self._closed = True
                return self._body

            def readline(self, size=-1):
                if not self._chunks:
                    self._closed = True
                    return b''
                chunk = self._chunks.pop(0)
                if not self._chunks:
                    self._closed = True
                return chunk

            def isclosed(self):
                return self._closed

        class FakeConn:
            debuglevel, _http_vsn = 0, 11
            made = []
            responses = []

            def __init__(self, host, timeout=None, context=None):
                self.host, self.sock, self.closed, self.reqs = host, mock.Mock(), False, []
                FakeConn.made.append(self)

            def connect(self):
                pass

            def request(self, method, selector, data, headers):
                self.reqs.append(dict(headers))

            def getresponse(self):
                return FakeConn.responses.pop(0)

            def close(self):
                self.closed = True

        FakeConn.made = []
        gz = gzip.compress(b'{"code":"S_OK"}')
        FakeConn.responses = [
            FakeResp(gz, headers={'Content-Encoding': 'gzip'}),
            FakeResp(b'', stream_chunks=[b'data: {"choices":[{"delta":{"content":"hi"}}]}\n\n', b'data: [DONE]\n\n']),
        ]
        with mock.patch.object(keepalive.http.client, 'HTTPSConnection', FakeConn), \
             mock.patch.object(keepalive, '_dropped', lambda c: c.closed):
            opener = build_opener(KeepAliveHTTPSHandler())
            with opener.open(Request('https://api.example.test/rpc', data=b'{}'), timeout=5) as resp:
                self.assertEqual(resp.read(), b'{"code":"S_OK"}')
            self.assertEqual(FakeConn.made[0].reqs[0].get('Accept-Encoding'), 'gzip')

            stream_req = Request('https://api.example.test/chat', data=b'{}', headers={'Accept': 'text/event-stream'})
            with opener.open(stream_req, timeout=5) as stream_resp:
                lines = []
                while True:
                    line = stream_resp.readline()
                    if not line:
                        break
                    lines.append(line)
            self.assertEqual(len(lines), 2)
            # Reused the same pooled connection for both requests!
            self.assertEqual(len(FakeConn.made), 1)
            self.assertNotIn('Accept-Encoding', FakeConn.made[0].reqs[1])


class StorageOptimizationTests(unittest.TestCase):
    def test_mail_cache_skips_unchanged_writes_and_tracks_bodies(self):
        with tempfile.TemporaryDirectory() as tmp:
            cache = MailCache(Path(tmp) / 'mail.db', XorProtector())
            row = {'id': 'm1', 'fid': '1', 'ts': 100.0, 'subject': 'hi', 'from': 'a@b.c',
                   'to': 'x@y.z', 'preview': 'p', 'flags': {'read': False}}
            cache.put_summaries('1', [row], window_complete=True)
            with mock.patch.object(cache, '_seal', side_effect=AssertionError('re-encrypted unchanged row')):
                cache.put_summaries('1', [dict(row)], window_complete=True)
            cache.set('prefs', {'a': 1})
            with mock.patch.object(cache, '_seal', side_effect=AssertionError('re-encrypted unchanged kv')):
                cache.set('prefs', {'a': 1})
            got = cache.get('prefs')
            got['a'] = 999
            self.assertEqual(cache.get('prefs'), {'a': 1})  # Mutating returned dict does not poison cache.

            self.assertFalse(cache.has_body('m1'))
            cache.put_body('m1', b'From: a@b.c\r\nSubject: hi\r\n\r\nhello')
            self.assertTrue(cache.has_body('m1'))
            self.assertEqual(cache.get_body('m1'), b'From: a@b.c\r\nSubject: hi\r\n\r\nhello')
            cache.close()

    def test_draft_store_uses_mtime_cache(self):
        with tempfile.TemporaryDirectory() as tmp:
            store = DraftStore(Path(tmp) / 'drafts', XorProtector())
            draft = DraftDocument('d1', 1, 'new', 'me@a.test', ('to@a.test',), (), (), 'sub', 'body', {})
            store.save(draft)
            with mock.patch.object(store, '_read', side_effect=AssertionError('disk read on cached draft')):
                loaded = store.load('d1')
                self.assertEqual(loaded.subject, 'sub')
                summaries = store.list_summaries()
                self.assertEqual(summaries[0]['subject'], 'sub')


class ProtocolAndBackendPerformanceTests(unittest.TestCase):
    def test_compose_requests_are_never_repeated(self):
        s = DesktopSession('https://mail.example.test/coremail/')
        s.sid = 'sid'
        for data in (b'{"action":"continue","attrs":{}}', b'{"action":"deliver","id":"1"}'):
            self.assertFalse(s._repeatable(Request('https://mail.example.test/coremail/common/mbox/compose.jsp?sid=sid', data=data)),
                             'compose.jsp 不能自动重发：continue 也会在服务器上新开一个写信会话')
        self.assertFalse(s._repeatable(Request('https://mail.example.test/coremail/s/json?sid=sid&func=mbox:compose', data=b'{}')))
        self.assertTrue(s._repeatable(Request('https://mail.example.test/coremail/s/json?sid=sid&func=mbox:listMessages', data=b'{}')))

    def test_adapter_caches_folders_and_uses_cached_reply_source(self):
        adapter = CoremailAdapter()
        calls = []

        class Sess:
            def call(self, op, params):
                calls.append(op)
                if op == 'mbox:getAllFolders':
                    return {'code': 'S_OK', 'var': [{'id': '1', 'name': '收件箱', 'flags': {'system': True}}]}
                if op == 'mbox:updateMessageInfos':
                    return {'code': 'S_OK', 'originalMsgInfos': [{'id': 'm1'}]}
                raise AssertionError(op)

            def prepare_reply(self, source_id, reply_all=False):
                calls.append('prepare_reply')
                return {'id': 'rc1'}

            def get_message(self, mid, **kw):
                raise AssertionError('fetched mime despite cached raw')

        adapter._session = Sess()
        adapter.list_folders()
        calls.clear()
        adapter.move_message('m1', '1')
        self.assertEqual(calls, ['mbox:updateMessageInfos'])  # No redundant list_folders RPC.

        adapter._cached_raw = lambda mid: b'From: a@b.c\r\nMessage-ID: <id1@b.c>\r\n\r\nhi'
        draft = DraftDocument('d', 1, 'reply', 'me@b.c', ('a@b.c',), (), (), 'Re: s', 'hi',
                              {'In-Reply-To': '<id1@b.c>'}, reply_source_id='m1')
        self.assertEqual(adapter.create_compose(draft), 'rc1')

    def test_encrypted_send_queries_certificates_once_and_caches_ai_client(self):
        tmp = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, tmp, True)
        backend = MailBackend(tmp, adapter_factory=DemoAdapter, protector=XorProtector(),
                              services_factory=local_services_stub, crypto=CryptoService())
        backend.login('https://demo.invalid/coremail/', 'demo@example.invalid', 'pw')
        self.addCleanup(backend.logout)
        cert_calls = []
        orig_pub = backend.adapter.public_certificates

        def counted_pub(emails):
            cert_calls.append(list(emails))
            return orig_pub(emails)

        backend.adapter.public_certificates = counted_pub
        draft = backend.compose('new')
        draft.update(to=['zhangxm@example.invalid'], subject='s', html='<p>secret</p>', encrypt=True)
        self.assertEqual(backend.send(draft)['state'], 'Accepted')
        self.assertEqual(len(cert_calls), 1)
        self.assertIn('demo@example.invalid', cert_calls[0])

        backend.set_ai_settings(base_url='https://api.deepseek.com', model='deepseek-chat', key='sk-test-0123456789')
        c1 = backend._ai()
        c2 = backend._ai()
        self.assertIs(c1, c2)
        backend.set_ai_settings(model='deepseek-reasoner')
        c3 = backend._ai()
        self.assertIsNot(c1, c3)


class ParallelAgentAndShellPoolTests(unittest.TestCase):
    def test_agent_runs_read_only_tools_in_parallel_preserving_order(self):
        started = []
        both_started = threading.Event()

        def slow_search(pattern, offset, limit, filters):
            started.append(pattern)
            if len(started) >= 2:
                both_started.set()
            both_started.wait(1.0)
            return {'rows': [{'id': f'id-{pattern}', 'subject': pattern, 'from': 'a@b.c', 'date': '2026-11-30', 'fid': '1'}], 'total': 1}

        tools = MailboxTools(slow_search, lambda mid: None, lambda n: [], {'inbox': '1', 'sent': '3', 'names': {'1': '收件箱'}})
        rounds = [
            {'content': '', 'tool_calls': [
                {'id': 'c1', 'name': 'search_mail', 'arguments': '{"keywords":"alpha"}'},
                {'id': 'c2', 'name': 'search_mail', 'arguments': '{"keywords":"beta"}'},
            ]},
            {'content': '答案 [M1] [M2]', 'tool_calls': []},
        ]
        seen_msgs = []

        def fake_call(messages, specs):
            seen_msgs.append(list(messages))
            return rounds.pop(0)

        out = ask('test', fake_call, tools)
        self.assertTrue(both_started.is_set())
        self.assertEqual(len(out['steps']), 2)
        tool_msgs = [m for m in seen_msgs[1] if m['role'] == 'tool']
        self.assertEqual([m['tool_call_id'] for m in tool_msgs], ['c1', 'c2'])

    def test_shell_isolates_background_ai_and_fetch(self):
        from coremail_desktop.app import shell
        self.assertTrue(shell.AI_BACKGROUND_METHODS <= shell.AI_METHODS)
        self.assertIn('understandMail', shell.AI_BACKGROUND_METHODS)
        self.assertIn('understandFetch', shell.BACKGROUND_METHODS)
        self.assertNotIn('understandFetch', shell.FAST_METHODS | shell.AI_METHODS)



class ConcurrencyReviewFixTests(unittest.TestCase):
    """Fixes from the review of the concurrency work: each guards one way parallel calls went wrong."""

    def _backend(self):
        tmp = tempfile.mkdtemp(dir=str(Path(__file__).resolve().parent))
        self.addCleanup(shutil.rmtree, tmp, True)
        backend = MailBackend(tmp, adapter_factory=DemoAdapter, protector=XorProtector(),
                              services_factory=local_services_stub)
        backend.login('https://demo.invalid/coremail/', 'demo@example.invalid', 'pw', remember=True)
        self.addCleanup(backend.logout)
        return backend

    def test_expired_session_seen_by_two_threads_signs_in_once(self):
        backend = self._backend()
        state, logins, barrier = {'session': 0}, [], threading.Barrier(2)

        def login(account, password):
            time.sleep(0.05)
            logins.append(1)
            state['session'] += 1

        def operation():
            if state['session'] == 0:
                barrier.wait(2)  # Both threads saw the expired session before either signs in.
                raise AppError('SESSION_EXPIRED')
            return state['session']

        backend.adapter.login = login
        results = []
        threads = [threading.Thread(target=lambda: results.append(backend._online(operation))) for _ in range(2)]
        for t in threads: t.start()
        for t in threads: t.join(5)
        self.assertEqual(len(logins), 1, '两个线程同时发现会话过期时只能重新登录一次，否则后一次登录会关掉前一次的会话')
        self.assertEqual(results, [1, 1])

    def test_ai_record_callers_cannot_change_the_cached_record(self):
        backend = self._backend()
        backend.set_ai_settings(base_url='https://api.deepseek.com', key='sk-test-0123456789')
        backend.set_ai_settings(base_url='https://generativelanguage.googleapis.com/v1beta/openai')
        record = backend._ai_record()
        record['keys'].clear()
        record.setdefault('usage', {})['tokens'] = 999
        again = backend._ai_record()
        self.assertEqual(again['keys'], {'https://api.deepseek.com': 'sk-test-0123456789'},
                         '_ai_record 必须返回深拷贝：调用方改嵌套的 keys 不能改到缓存，否则另一服务商的 Key 会在下次保存时丢失')
        self.assertNotEqual((again.get('usage') or {}).get('tokens'), 999)

    def test_attachments_upload_one_at_a_time_in_order(self):
        adapter = CoremailAdapter()
        active, order = [], []

        class Sess:
            def call(self, op, params):
                return {'code': 'S_OK', 'var': 'c1'}

            def upload_attachment(self, compose_id, item, inlined=False):
                active.append(1)
                self_active = len(active)
                time.sleep(0.02)
                active.pop()
                order.append((item.name, self_active))
                return {'id': item.name}

            def compose_data_url(self, compose_id, attachment_id):
                return ''

        adapter._session = Sess()
        files = tuple(DraftAttachment(f'f{i}.txt', 'text/plain', b'x') for i in range(3))
        draft = DraftDocument('d', 1, 'new', 'me@b.c', ('a@b.c',), (), (), 's', 'hi', {}, attachments=files)
        adapter.create_compose(draft)
        self.assertEqual(order, [('f0.txt', 1), ('f1.txt', 1), ('f2.txt', 1)],
                         '同一 compose 会话的附件只按顺序上传（并发上传未在服务器上验证）')

    def test_warmed_documents_never_push_out_opened_mail(self):
        from coremail_desktop.app import backend as backend_module
        backend = self._backend()
        doc = lambda: mock.Mock(html='x', text='', attachment_payloads={})
        with mock.patch.object(backend_module, 'DOC_KEEP', 2):
            backend._keep_doc('opened-1', doc())
            backend._keep_doc('opened-2', doc())
            gen = backend._docs_gen
            self.assertFalse(backend._warm_doc('warm-1', doc(), gen))
            self.assertEqual(list(backend._docs), ['opened-2', 'opened-1'])
            backend._docs.pop('opened-1')
            self.assertTrue(backend._warm_doc('warm-1', doc(), gen))
            self.assertEqual(list(backend._docs), ['opened-2', 'warm-1'], '预解析的邮件只排在最旧的位置')

    def test_mail_parsed_before_a_clear_is_not_kept(self):
        backend = self._backend()
        doc = lambda: mock.Mock(html='x', text='', attachment_payloads={})
        gen = backend._docs_gen
        backend._clear_docs()  # Sign-out, or the certificate locked, while a parse was running.
        self.assertFalse(backend._warm_doc('warm-1', doc(), gen))
        backend._keep_doc('opened-1', doc(), gen)
        self.assertEqual(backend._docs, {}, '证书锁上或登出之后，之前解析出的（可能已解密的）邮件不能再放回内存')

    def test_a_failed_ai_settings_read_is_not_cached(self):
        backend = self._backend()
        backend.set_ai_settings(base_url='https://api.deepseek.com', key='sk-test-0123456789')
        backend._ai_rec_cache = None
        real = backend.protector.unprotect
        with mock.patch.object(backend.protector, 'unprotect', side_effect=OSError('file busy')):
            self.assertEqual(backend._ai_record(), {})
        backend.protector.unprotect = real
        backend._count_ai(10)  # A later save must start from the real record, not the failed read.
        self.assertEqual(backend._ai_record().get('key'), 'sk-test-0123456789',
                         '读 ai.bin 失败时不能把空记录缓存下来，否则下一次保存会清掉 Key')
        self.assertEqual(list(Path(backend.data_dir).glob('ai.*.tmp')), [])

    def test_understanding_writes_memory_one_mail_at_a_time(self):
        backend = self._backend()
        self.assertTrue(hasattr(backend, '_understand_write'))
        import inspect
        source = inspect.getsource(MailBackend.understand_mail)
        self.assertIn('with self._understand_write:', source,
                      '理解层最多 3 封同时跑：写记忆（卡片、关于我、资料、事实、用量）必须一封一封来')

    def test_fast_write_methods_run_on_one_thread(self):
        from coremail_desktop.app import shell
        self.assertLessEqual({'weeklySave', 'setMcp'}, shell.FAST_WRITE_METHODS)
        self.assertLessEqual(shell.FAST_WRITE_METHODS, shell.FAST_METHODS)
        source = Path(shell.__file__).read_text(encoding='utf-8')
        self.assertIn("ThreadPoolExecutor(max_workers=1, thread_name_prefix='hongyan-fast-write')", source,
                      'FAST 池是多线程的：会写数据的快速方法必须走单线程池，保证后发的保存不被先发的覆盖')


    def test_truncated_gzip_is_an_error(self):
        whole = gzip.compress(b'From: a@b.c\r\n\r\n' + b'x' * 5000)
        self.assertTrue(keepalive._decompress_gzip(whole).startswith(b'From:'))
        from urllib.error import URLError
        with self.assertRaises(URLError, msg='截断的 gzip 正文不能当成完整邮件'):
            keepalive._decompress_gzip(whole[:len(whole) // 2])
        two = gzip.compress(b'part one;') + gzip.compress(b'part two')
        self.assertEqual(keepalive._decompress_gzip(two), b'part one;part two', '多段 gzip 要全部解出')
        self.assertEqual(keepalive._decompress_gzip(gzip.compress(b'abc') + bytes(8)), b'abc')

    def test_encrypted_send_without_identity_gives_a_fixed_code(self):
        backend = self._backend()
        draft = DraftDocument('d', 1, 'new', '', ('a@b.c',), (), (), 's', 'hi', {}, encryption_required=True)
        with self.assertRaises(AppError) as caught:
            backend._prepare_encrypted(draft)
        self.assertEqual(caught.exception.code, 'INVALID_RECIPIENT')

    def test_synced_list_compares_every_row_field(self):
        source = (Path(__file__).resolve().parent.parent / 'coremail_desktop/app/web/app.js').read_text(encoding='utf-8')
        body = source[source.index('function rowsSame'):source.index("on('synced'")]
        self.assertIn('JSON.stringify', body, 'rowsSame 必须比较行的全部字段，否则定时、发件人等变化不会重绘列表')


if __name__ == '__main__':
    unittest.main()
