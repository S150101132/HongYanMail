"""Real Gemini check (U13): the saved AI settings against Google's OpenAI-compatible API.

Sends only synthetic prompts (no mail), prints only codes, counts and booleans — never the
key or reply text. Usage: python -m tools.verify.verify_gemini_real [data dir]
"""
import json
import sys
from pathlib import Path

from coremail_desktop.ai.agent import ask
from coremail_desktop.ai.tools import MailboxTools
from coremail_desktop.ai.client import GEMINI_HOST, ChatClient
from coremail_desktop.errors import AppError
from coremail_desktop.storage.dpapi import DataProtector

ROOT = Path(__file__).resolve().parents[2]
TOOL = [{'type': 'function', 'function': {
    'name': 'get_weather', 'description': 'Weather of a city.',
    'parameters': {'type': 'object', 'properties': {'city': {'type': 'string'}}, 'required': ['city']}}}]


def check(name, fn):
    try:
        print(f'{name}: OK {fn()}')
        return True
    except AppError as error:
        print(f'{name}: FAILED {error.code}')
    except Exception as error:  # Shape only.
        print(f'{name}: FAILED {type(error).__name__}')
    return False


def tool_round(chat, keep_extra):
    messages = [{'role': 'user', 'content': 'Use the tool to get the weather in Riyadh, then answer in one short sentence.'}]
    first, _ = chat.complete(messages, tools=TOOL, max_tokens=300)
    calls = first['tool_calls']
    if not calls:
        return {'tool_called': False}
    messages.append({'role': 'assistant', 'content': first['content'], 'tool_calls': [
        {'id': c['id'], 'type': 'function', 'function': {'name': c['name'], 'arguments': c['arguments']},
         **({'extra_content': c['extra']} if keep_extra and c.get('extra') else {})} for c in calls]})
    for c in calls:
        messages.append({'role': 'tool', 'tool_call_id': c['id'], 'content': json.dumps({'city': 'Riyadh', 'celsius': 31})})
    second, tokens = chat.complete(messages, tools=TOOL, max_tokens=300)
    return {'tool_called': True, 'extra_returned': bool(calls[0].get('extra')), 'answered': bool(second['content'].strip()), 'tokens': tokens}


def _empty_mailbox():
    """A mailbox with nothing in it: the model searches and has to say so."""
    return MailboxTools(lambda *a: {'rows': [], 'total': 0}, lambda mid: None, lambda name: [],
                        {'inbox': '1', 'sent': '3', 'names': {'1': '收件箱'}})


def main():
    data = Path(sys.argv[1]) if len(sys.argv) > 1 else ROOT / 'HongyanData'
    record = json.loads(DataProtector().unprotect((data / 'ai.bin').read_bytes()).decode('utf-8'))
    base, model, key = record.get('baseUrl', ''), record.get('model', ''), record.get('key', '')
    print(f'service is Gemini: {GEMINI_HOST in base}; model: {model}; key saved: {bool(key)}')
    if not key or GEMINI_HOST not in base:
        return 1
    chat = ChatClient(base, model, key)
    results = [
        check('models', lambda: (lambda ids: {'count': len(ids), 'saved_model_listed': model in ids})(chat.models())),
        check('test connection (max_tokens 5)', lambda: {'tokens': chat.chat([{'role': 'user', 'content': '只回复一个字：好'}], max_tokens=5)[1]}),
        check('json_mode', lambda: (lambda r: {'json_object': isinstance(json.loads(r[0]), dict), 'tokens': r[1]})(chat.chat(
            [{'role': 'system', 'content': '只输出 JSON：{"conclusion": 一句话, "points": [字符串]}'},
             {'role': 'user', 'content': '会议改到周三上午十点，地点不变，请大家带上季度数据。'}], max_tokens=400, json_mode=True))),
        check('stream', lambda: (lambda pieces: (lambda r: {'pieces': len(pieces), 'text': bool(r[0].strip()), 'tokens': r[1]})(
            chat.stream([{'role': 'user', 'content': '用三句话介绍一下利雅得。'}], pieces.append, max_tokens=300)))([])),
        check('tool round, signature sent back', lambda: tool_round(chat, True)),
        check('ask loop (agent.ask)', lambda: (lambda r: {'answered': bool(r['answer'].strip()), 'rounds': r['rounds']})(ask(
            '我有没有关于预算的邮件？', lambda m, s: chat.complete(m, tools=s, max_tokens=600)[0], _empty_mailbox()))),
    ]
    check('tool round, signature dropped (old behaviour)', lambda: tool_round(chat, False))
    check('bad key', lambda: ChatClient(base, model, 'AIza-not-a-real-key-000000000000').chat([{'role': 'user', 'content': 'hi'}], max_tokens=5))
    print('all required checks passed' if all(results) else 'some required checks FAILED')
    return 0 if all(results) else 1


if __name__ == '__main__':
    sys.exit(main())
