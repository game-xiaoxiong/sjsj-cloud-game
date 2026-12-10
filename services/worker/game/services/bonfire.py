"""煮酒答题服务（bonFire，协议 9006/9007/9008/9009）。

纯网络交互（不依赖 Flash 页面），流程对照 ElectronHost src/hook/farm/DailyTasks.as
的 dtBonFire / dtLearnBonfireAnswer / dtSubmitQuizAnswer：

  1. 9008(1,0) 开启答题 → 收 9009（result=1 已开启）
  2. 循环：
     a. 发 9006 请求题目数据 → 收 9007（answerStatus/questionId/answerIndex/...）
     b. answerStatus==3 → 15 题全部完成，结束
     c. 服务端已判题（answerIndex 1~4）→ 写本地知识库（学习正确答案）
     d. answerStatus==1 且出现新题目 → 选答案（知识库命中，否则随机兜底）
        → 发 9008(0, selected) → 收 9009（result=0 回答成功）
     e. 已答等待下一题 → 等 3s 后再请求

题库：官方 propBonfireAskAward（data/bonfire_questions.json）只含题干+4 选项，
正确答案由服务端 9007 的 answerIndex 实时下发，题库本身不含答案。故答题策略为
「本地知识库命中 → 随机兜底」，知识库由每次服务端判题结果持续学习积累。
"""
from __future__ import annotations

import asyncio
import json
import logging
import os
import random
import struct
import threading
import time
from dataclasses import dataclass
from pathlib import Path

from .. import config
from ..protocol.client import GameClient
from ..protocol import commands
from .auth import TaskLogger

log = logging.getLogger("sjsj.bonfire")

# 回包协议号（见 config.BONFIRE）
ANSWER_DATA_RET = 9007
QUESTION_ANSWER_RET = 9009

# 答题状态（answerStatus）
ANS_ANSWERING = config.BONFIRE_ANS_ANSWERING   # 1 正在答题
ANS_WAIT_NEXT = config.BONFIRE_ANS_WAIT_NEXT   # 2 已答等待下一题
ANS_DONE = config.BONFIRE_ANS_DONE             # 3 全部完成

# 9009 result 语义（BonFireCallback.receiveQuestionAnswer）
_ANSWER_RESULT_MSG = {
    0: "回答成功", 1: "已开启答题", 2: "题目不存在",
    3: "已回答过该问题", 4: "已回答过该问题",
}

_KB_LOCK = threading.Lock()
_KB_PATH: Path | None = None
_KB_CACHE: dict[str, int] | None = None


@dataclass
class AnswerStatus:
    """9007 题目数据回包。"""
    answer_status: int = 0       # 1=答题中 2=等待下一题 3=完成
    status_end_time: int = 0     # 状态截止时间戳（秒）
    question_id: int = 0         # 当前题目 ID（题库 dict key）
    select_answer_index: int = 0  # 服务端记录的我方选择
    answer_index: int = 0        # 服务端正确答案（判题后下发）
    answer_reward: int = 0       # 答对奖励
    question_index: int = 0      # 当前第几题（1~15）


@dataclass
class AnswerResult:
    """9009 回答回包。"""
    result: int = 0
    select_answer_index: int = 0


@dataclass
class QuizOutcome:
    ok: bool
    message: str
    answered: int = 0
    correct: int = 0
    learned: int = 0
    source_counts: dict | None = None
    final_status: int = 0


# ---------------------------------------------------------------------------
# 题库 / 知识库
# ---------------------------------------------------------------------------
_QUESTION_BANK: dict[str, dict] | None = None


def question_bank() -> dict[str, dict]:
    """题库 {qid(str): {question_id, question, choices}}（懒加载）。"""
    global _QUESTION_BANK
    if _QUESTION_BANK is None:
        f = config.DATA_DIR / "bonfire_questions.json"
        try:
            _QUESTION_BANK = json.loads(f.read_text("utf-8"))
        except Exception:  # noqa: BLE001
            log.exception("加载题库失败: %s", f)
            _QUESTION_BANK = {}
    return _QUESTION_BANK


def knowledge_path() -> Path:
    global _KB_PATH
    if _KB_PATH is None:
        _KB_PATH = Path(os.environ.get(
            "SJSJ_QUIZ_KB_FILE", config.DATA_DIR / "quiz_answers.json"))
    return _KB_PATH


def _kb_load() -> dict[str, int]:
    global _KB_CACHE
    if _KB_CACHE is None:
        try:
            _KB_CACHE = {str(k): int(v) for k, v in
                         json.loads(knowledge_path().read_text("utf-8")).items()}
        except Exception:  # noqa: BLE001
            _KB_CACHE = {}
    return _KB_CACHE


def kb_get(question_id: int) -> int | None:
    """返回已学到的正确答案（1~4），未学到返回 None。"""
    return _kb_load().get(str(question_id))


def kb_learn(question_id: int, answer_index: int) -> bool:
    """记录/更新某题正确答案；返回是否新增或变化。"""
    if answer_index not in (1, 2, 3, 4):
        return False
    with _KB_LOCK:
        kb = _kb_load()
        if kb.get(str(question_id)) == answer_index:
            return False
        kb[str(question_id)] = answer_index
        _save_kb(kb)
        return True


def _save_kb(kb: dict[str, int]) -> None:
    p = knowledge_path()
    p.parent.mkdir(parents=True, exist_ok=True)
    tmp = p.with_suffix(".tmp")
    tmp.write_text(json.dumps(kb, ensure_ascii=False, indent=1), "utf-8")
    tmp.replace(p)


# ---------------------------------------------------------------------------
# 回包解析
# ---------------------------------------------------------------------------
def parse_answer_data(payload: bytes) -> AnswerStatus:
    """9007：answerStatus(statusEndTime)(questionId)(selectAnswerIndex)(answerIndex)(answerReward)(questionIndex)，7×readInt。"""
    st = AnswerStatus()
    if len(payload) < 28:
        return st
    (st.answer_status, st.status_end_time, st.question_id,
     st.select_answer_index, st.answer_index, st.answer_reward,
     st.question_index) = struct.unpack_from("<7i", payload, 0)
    return st


def parse_question_answer(payload: bytes) -> AnswerResult:
    """9009：result(readInt) ？(readInt) selectAnswerIndex(readInt)。"""
    r = AnswerResult()
    if len(payload) >= 4:
        r.result = struct.unpack_from("<i", payload, 0)[0]
    if len(payload) >= 12:
        _, r.select_answer_index = struct.unpack_from("<ii", payload, 4)
    return r


def answer_result_msg(result: int) -> str:
    return _ANSWER_RESULT_MSG.get(result, f"回答失败({result})")


# ---------------------------------------------------------------------------
# 答题选择
# ---------------------------------------------------------------------------
def choose_answer(question_id: int, question: dict | None) -> tuple[int, str]:
    """选择答案：知识库命中优先，否则随机兜底（1~4）。

    返回 (selected, source)。source 供日志诊断：knowledge / random。
    """
    learned = kb_get(question_id)
    if learned:
        return learned, "knowledge"
    return random.randint(1, 4), "random"


# ---------------------------------------------------------------------------
# 主流程
# ---------------------------------------------------------------------------
async def _wait_ret(client: GameClient, cmd: int, timeout: float) -> bytes | None:
    try:
        return await client.wait_for(cmd, timeout)
    except asyncio.TimeoutError:
        log.warning("等待协议 %d 回包超时", cmd)
        return None


async def run_quiz(client: GameClient, logger: TaskLogger,
                   max_questions: int = 15, req_timeout: float = 6.0,
                   wait_next: float = 3.0, overall_timeout: float = 900.0) -> QuizOutcome:
    """执行一轮煮酒答题，直到 15 题完成或达到上限/超时。"""
    bank = question_bank()
    my_answers: dict[int, int] = {}       # qid -> 我选择的选项
    counted_correct: set[int] = set()     # 已计答对（防重复计数）
    source_counts = {"knowledge": 0, "random": 0}
    started = time.monotonic()

    # 1. 开启答题
    await client.send(commands.bonfire_start())
    payload = await _wait_ret(client, QUESTION_ANSWER_RET, req_timeout)
    if payload is None:
        return QuizOutcome(False, "开启答题：等待服务端回包超时")
    r = parse_question_answer(payload)
    if r.result != 1:
        msg = answer_result_msg(r.result)
        logger.log("quiz_start", "warn", msg)
        return QuizOutcome(False, f"开启答题失败：{msg}")

    logger.log("quiz_start", "success", "已开启答题（9008 开启成功）")

    # 2. 主循环
    current_qid = 0
    answered = 0
    correct = 0
    learned = 0
    final_status = 0
    while answered < max_questions:
        if time.monotonic() - started > overall_timeout:
            logger.log("quiz", "warn", "本轮答题整体超时，提前结束")
            break
        # a. 请求题目数据
        await client.send(commands.bonfire_answer_data())
        payload = await _wait_ret(client, ANSWER_DATA_RET, req_timeout)
        if payload is None:
            logger.log("quiz", "warn", "请求题目数据超时，重试下一轮")
            await asyncio.sleep(1.0)
            continue
        st = parse_answer_data(payload)
        final_status = st.answer_status

        # b. 全部完成
        if st.answer_status == ANS_DONE:
            logger.log("quiz", "success", f"服务端确认完成全部题目（questionIndex={st.question_index}）")
            break

        # c. 服务端已判题 → 学习正确答案
        if st.answer_index in (1, 2, 3, 4) and st.question_id > 0:
            if kb_learn(st.question_id, st.answer_index):
                learned += 1
            if (st.question_id in my_answers
                    and st.question_id not in counted_correct
                    and my_answers[st.question_id] == st.answer_index):
                correct += 1
                counted_correct.add(st.question_id)

        # d. 出现新题 → 提交答案
        if (st.answer_status == ANS_ANSWERING and st.question_id > 0
                and st.question_id != current_qid):
            q = bank.get(str(st.question_id))
            selected, source = choose_answer(st.question_id, q)
            source_counts[source] = source_counts.get(source, 0) + 1
            await client.send(commands.bonfire_answer(selected))
            rp = await _wait_ret(client, QUESTION_ANSWER_RET, req_timeout)
            if rp is None:
                logger.log("quiz", "warn",
                           f"第{answered + 1}题提交后未收到回包（qid={st.question_id}），继续")
            else:
                rr = parse_question_answer(rp)
                if rr.result != 0:
                    logger.log("quiz", "warn",
                               f"第{answered + 1}题提交失败：{answer_result_msg(rr.result)}")
            current_qid = st.question_id
            answered += 1
            my_answers[st.question_id] = selected
            logger.log("quiz", "info",
                       f"第{answered}题 qid={st.question_id} 选择={selected} 来源={source}")

        # e. 等待下一题：优先按服务端倒计时（statusEndTime），避免高频轮询
        else:
            if st.answer_status == ANS_WAIT_NEXT and st.status_end_time > 0:
                remaining = st.status_end_time - int(time.time())
                if remaining > 0:
                    await asyncio.sleep(min(remaining, 30.0))
                    continue
            await asyncio.sleep(wait_next)

    if final_status == ANS_DONE and answered == 0:
        # 服务端直接返回已结束（今日已完成或活动窗口未开启）
        msg = "今日答题已结束（服务端 answerStatus=3），无需作答"
        logger.log("quiz_done", "info", msg)
        return QuizOutcome(True, msg, answered=0, correct=0, learned=learned,
                           source_counts=source_counts, final_status=final_status)
    ok = answered >= max_questions or final_status == ANS_DONE
    msg = f"完成 {answered}/{max_questions} 题，答对 {correct} 题，新增学习 {learned} 条"
    if final_status == ANS_DONE:
        msg = f"全部 {answered} 题完成，答对 {correct} 题，新增学习 {learned} 条"
    logger.log("quiz_done", "success" if ok else "warn", msg)
    return QuizOutcome(ok, msg, answered=answered, correct=correct,
                       learned=learned, source_counts=source_counts,
                       final_status=final_status)
