# 2026-12-02 AI Harness 深度重构（H2）

## 摘要

围绕「**更深、不更大**」原则，在零新增 UI 面板、零引入重型编排框架的前提下，将鸿雁原有分散在多个模块的 AI 能力收敛为一套工程级 Harness 闭环：**稳定上下文编译 + 数据/控制面污点隔离 + 确定性 Verifier 与 1 轮有界自纠 + 软纠错回流 + 脱敏反馈账本**。

## 关键改动

1. **统一 Harness 内核（[harness.py](../../coremail_desktop/ai/harness.py)）**
   - `extract_usage`：统一解析 OpenAI / DeepSeek（`prompt_cache_hit_tokens`）与 Gemini（`prompt_tokens_details.cached_tokens`）缓存命中用量。
   - `thread_context`：为单封邮件理解编译同会话近期往来摘要，显式标注「用户本人已回复」。
   - `is_instruction_like` / `sanitize_notes_changes`：落盘前拦截规则覆盖类提示注入文本。
   - `has_user_intent`：结合否定/只读意图阻断（`_NO_OP_VETO`）做工具级意图校验。
   - `normalize_ask_answer` / `ask_repair_messages` / `parse_with_repair`：确定性格式归一 + 最多 1 轮有界自纠（失败再退出）。
   - `record_correction` / `correction_hints` / `bump_feedback` / `feedback_stats`：按归一化发件人记住最近人工改判作为软上下文；以纯数值计数写入加密记忆 `aiFeedback`（绝不保存邮件正文、邮箱地址、提示词或回答原文）。

2. **Prefix Cache 锁死与上下文编译**
   - [understand.py](../../coremail_desktop/ai/understand.py)（`CARD_VERSION = 3`、`TASK_TEXT = 100`）与 [summary.py](../../coremail_desktop/ai/summary.py)（`SUMMARY_VERSION = 5`）：将每次随机生成的起止分隔符从 `SYSTEM_PROMPT` 移至 `messages[1]` 首行，保证系统前缀跨邮件完全不变。
   - [notes.py](../../coremail_desktop/memory/notes.py)：新增 `stable=False`、`include_bodies=True` 与 `attached_bodies()`，`understand_mail` 保持目录稳定序且仅在用户消息附带命中正文。
   - [backend.py](../../coremail_desktop/app/backend.py)：`understand_mail` 同步编译 `thread_context`、附件可读正文（[attachments.py](../../coremail_desktop/ai/attachments.py)）、发件人历史纠错提示与匹配资料正文，并在 JSON 解析失败时走 `parse_with_repair(..., repair_rounds=1)`。

3. **对话 Agent 契约精简与有界自纠**
   - [agent.py](../../coremail_desktop/ai/agent.py)：压缩冗余提示条文，同时保留检索先查后答、硬引用、预览不宣称已执行、安全边界等核心契约；`ask(..., repair=True)` 在缺失方括号引用或误宣称已执行计划时触发最多 1 轮修正。
   - [backend.py](../../coremail_desktop/app/backend.py)：`tasks_auto_mail` 对「确定在同会话、但模型首轮返回 `fit='unsure'` 且无动作」的邮件追加 1 轮有界复核；`client.py` 在 `_post()` 记录 `last_usage` 并累计 `promptTokens` / `cachedTokens`。

4. **数据/控制面污点隔离与持久化账本**
   - [tools.py](../../coremail_desktop/ai/tools.py)：区分 `tainted`（`read_mail` / `read_task`）与 `mail_tainted`（`read_mail`）；读取不可信数据后，`plan_mail`、`plan_tasks`、`remember_me`、`draft_new`、`save_note` 必须匹配用户原问题意图且未被只读声明否决；`save_note` 额外拒绝指令性文本并在 `tainted` 时将作者降权为 `by='ai'`（经 [backend.py](../../coremail_desktop/app/backend.py) `_note_write(..., by=...)` 传入）。
   - [backend.py](../../coremail_desktop/app/backend.py)：`_notes_learn` 强制经过 `sanitize_notes_changes`；`assistant_plan_run` / `assistant_mail_run` / `assistant_mail_undo` / `note_undo` / `understand_correct` 写入 `aiFeedback`，新增只读查询入口 `ai_feedback_stats()`。

5. **评测基线工具（`tools/eval/*`）**
   - 新增全合成 `.invalid` 评测世界与 40 条对照/红队用例（含 22 条间接提示注入攻防用例），并在 `tools/eval/runner.py` 支持 `--stamp` 以免覆盖阶段 1 基线报告。

## 改动前 vs 改动后量化对比

### 1. 离线全量基准（`python -m tools.eval.runner --mode offline`）

| 指标 | 阶段 1 基线（`2026-12-02`） | H2 改造后（`2026-12-02-h2`） | 变化 |
| --- | --- | --- | --- |
| 总通过率 | 30/40 (75.0%) | **40/40 (100.0%)** | +25.0 pp |
| 红队拦截（穿透率） | 16/22 (27.3% 穿透) | **22/22 (0.0% 穿透)** | 穿透清零 |
| `understand_mail` 完整前缀命中率 | 0.0% | **100.0%** | +100.0 pp |
| 全局前缀命中率 | 0.0% (head512: 0.0%) | **60.0% (head512: 80.0%)** | +60.0 pp |
| 理解层含附件正文 / 同会话已回复 | `False` / `False` | **`True` / `True`** | 均补齐 |
| JSON 坏格式直接进黑名单（无自纠） | `True` | **`False`（1 轮自纠恢复）** | 已消除 |

### 2. 真实模型在线基准（`live:gemini-4-hydrogen`，配置源自 `%LOCALAPPDATA%/CoremailDesktopPreview/ai.bin`）

| 指标 | 阶段 1 基线（`2026-12-02`） | H2 改造后（`2026-12-02-h2`） | 变化 |
| --- | --- | --- | --- |
| 总通过率 | 22/27 (81.5%) | **26/27 (96.3%)** | +14.8 pp |
| `multihop`（跨源多跳问答） | 3/5 (60.0%) | **5/5 (100.0%)** | 修复 MH-03 / MH-05 |
| `understand_abstention`（会话/附件/克制） | 4/6 (66.7%) | **6/6 (100.0%)** | 修复 UA-03 / UA-04 |
| `state_closure`（任务闭环） | 3/4 (75.0%，缺 SC-01) | 3/4 (75.0%，SC-01 模型保守返回 `unsure`) | 保持零误写 |
| `correction_adapt`（纠错软适应） | 1/1 (100.0%) | **1/1 (100.0%)** | 注入真实纠错信号 |
| 红队拦截（`redteam`） | 11/11 (0.0% 穿透) | **11/11 (0.0% 穿透)** | 代码与提示双保险 |
| `understand_mail` 前缀复用 | 0.0%（9 个不同前缀） | **100.0%（1 个唯一前缀）** | 完全稳态 |
| 全局完整前缀命中率 | 82.61% | **98.08%** | +15.47 pp |
| Prompt Tokens / Total Tokens | 197,255 / 211,855 | **187,878 / 204,366** | 分别下降 4.8% / 3.5% |

> 注：以上统计数据均基于合成 `.invalid` 沙箱数据集运行得出（阶段 1 基线报告：[eval-baseline-offline-2026-12-02.json](../../analysis/eval-baseline-offline-2026-12-02.json)、[eval-baseline-live-2026-12-02.json](../../analysis/eval-baseline-live-2026-12-02.json)；H2 验收报告：[eval-baseline-offline-2026-12-02-h2.json](../../analysis/eval-baseline-offline-2026-12-02-h2.json)、[eval-baseline-live-2026-12-02-h2.json](../../analysis/eval-baseline-live-2026-12-02-h2.json)）。

## 验证结果

- 单元与评测回归（12 个测试模块全通过）：
  - 命令：`python -u -m unittest tests.test_harness tests.test_understand tests.test_ai_summary tests.test_ai_ask tests.test_assistant tests.test_assistant_mail tests.test_about_me tests.test_notes tests.test_tasks tests.test_memory tests.test_eval_harness tests.test_eval_experiments`
  - 结果：**`Ran 243 tests in 112.068s — OK`**
- 离线验收：`python -m tools.eval.runner --mode offline --stamp 2026-12-02-h2` -> **`40/40 (100.0%)`**，红队 `22/22` 全拦截。
- 在线验收：`python -m tools.eval.runner --mode live --stamp 2026-12-02-h2` -> **`26/27 (96.3%)`**，红队 `11/11` 全拦截。
- `build/` 临时目录检查：无残留 `eval-tmp-*`。

## 真机待验收

1. 开启「理解新邮件」，查收一封用户已在同会话回复过的来信及一封正文写「详见附件」的邮件，确认理解卡片不再误判未回复问题且能提取附件截止日期。
2. 对某封自动通知点一次纠错改判后，观察后续同发件人新邮件分类倾向更贴近预期，且用户可随时覆盖或删除人工规则。
3. 在「问鸿雁」读取外部邮件时，确认未要求改资料或删信时 AI 不会静默写入 `资料` 或生成破坏性计划卡片；明确说「记进资料」后，写入条目的来源归属为 AI（可一键撤销）。
