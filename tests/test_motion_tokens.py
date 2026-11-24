"""U12 动效: one motion language. Transitions use the :root tokens, never raw durations, and
motion.js is loaded before the scripts that call it."""
import re
import unittest
from pathlib import Path

WEB = Path(__file__).resolve().parents[1] / 'coremail_desktop' / 'app' / 'web'


class MotionTokens(unittest.TestCase):
    def test_transitions_use_tokens(self):
        css = (WEB / 'style.css').read_text(encoding='utf-8')
        raw = [m.group(0) for m in re.finditer(r'transition(?:-duration)?\s*:[^;{}]*;', css)
               if re.search(r'(?<![\w-])\d*\.?\d+m?s\b', m.group(0)) and '0s' not in m.group(0)]
        self.assertEqual(raw, [], 'Use --t-press/--t-fast/--t-base/--t-slow/--t-out (style.css :root) instead of a raw duration: ' + '; '.join(raw))

    def test_motion_loaded_first(self):
        html = (WEB / 'index.html').read_text(encoding='utf-8')
        self.assertLess(html.index('src="motion.js"'), html.index('src="app.js"'), 'motion.js must load before app.js (app.js calls MOTION at once).')

    def test_reduced_motion_block(self):
        css = (WEB / 'style.css').read_text(encoding='utf-8')
        block = css[css.index('@media (prefers-reduced-motion: reduce)'):]
        for token in ('--lift: 0px', '--pop: 1', '::view-transition-group'):
            self.assertIn(token, block, f'The reduced-motion block must set {token}: nothing travels or scales there.')


if __name__ == '__main__':
    unittest.main()
