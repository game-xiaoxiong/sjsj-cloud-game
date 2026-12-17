//! 煮酒答题服务（移植 bonfire.py，协议 9006/9007/9008/9009）。
use std::collections::HashMap;
use std::sync::Mutex;

use rand::Rng;

use crate::common::TaskLogger;
use crate::proto::client::GameClient;
use crate::proto::commands;

const ANSWER_DATA_RET: u16 = 9007;
const QUESTION_ANSWER_RET: u16 = 9009;
const ANS_ANSWERING: i32 = 1;
const ANS_WAIT_NEXT: i32 = 2;
const ANS_DONE: i32 = 3;

// ---------------------------------------------------------------------------
// 题库 / 知识库
// ---------------------------------------------------------------------------
static QUESTION_BANK: Mutex<Option<HashMap<String, serde_json::Value>>> = Mutex::new(None);
static KB: Mutex<Option<HashMap<String, i32>>> = Mutex::new(None);

fn bank() -> HashMap<String, serde_json::Value> {
    let mut g = QUESTION_BANK.lock().unwrap();
    if g.is_none() {
        let path = crate::common::data_dir().join("bonfire_questions.json");
        let loaded = std::fs::read_to_string(&path)
            .ok()
            .and_then(|t| serde_json::from_str::<HashMap<String, serde_json::Value>>(&t).ok())
            .unwrap_or_default();
        *g = Some(loaded);
    }
    g.clone().unwrap_or_default()
}

fn kb_path() -> std::path::PathBuf {
    if let Ok(p) = std::env::var("SJSJ_QUIZ_KB_FILE") {
        if !p.is_empty() {
            return p.into();
        }
    }
    crate::common::data_dir().join("quiz_answers.json")
}

fn kb() -> HashMap<String, i32> {
    let mut g = KB.lock().unwrap();
    if g.is_none() {
        let loaded = std::fs::read_to_string(kb_path())
            .ok()
            .and_then(|t| serde_json::from_str::<HashMap<String, i32>>(&t).ok())
            .unwrap_or_default();
        *g = Some(loaded);
    }
    g.clone().unwrap_or_default()
}

fn kb_get(question_id: i64) -> Option<i32> {
    kb().get(&question_id.to_string()).copied()
}

fn kb_learn(question_id: i64, answer: i32) -> bool {
    if !(1..=4).contains(&answer) {
        return false;
    }
    let mut g = KB.lock().unwrap();
    let m = g.get_or_insert_with(Default::default);
    let key = question_id.to_string();
    if m.get(&key).copied() == Some(answer) {
        return false;
    }
    m.insert(key, answer);
    let p = kb_path();
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(&p, serde_json::to_string(&m).unwrap_or_default());
    true
}

// ---------------------------------------------------------------------------
// 回包解析
// ---------------------------------------------------------------------------
#[derive(Clone, Debug, Default)]
pub struct AnswerStatus {
    pub answer_status: i32,
    pub status_end_time: i32,
    pub question_id: i32,
    pub select_answer_index: i32,
    pub answer_index: i32,
    pub answer_reward: i32,
    pub question_index: i32,
}

fn parse_answer_data(payload: &[u8]) -> AnswerStatus {
    let mut st = AnswerStatus::default();
    if payload.len() < 28 {
        return st;
    }
    let vals: [i32; 7] = std::array::from_fn(|i|
        i32::from_le_bytes(payload[i * 4..i * 4 + 4].try_into().unwrap()));
    st.answer_status = vals[0];
    st.status_end_time = vals[1];
    st.question_id = vals[2];
    st.select_answer_index = vals[3];
    st.answer_index = vals[4];
    st.answer_reward = vals[5];
    st.question_index = vals[6];
    st
}

fn parse_question_answer(payload: &[u8]) -> (i32, i32) {
    let mut result = 0;
    let mut selected = 0;
    if payload.len() >= 4 {
        result = i32::from_le_bytes(payload[..4].try_into().unwrap());
    }
    if payload.len() >= 12 {
        selected = i32::from_le_bytes(payload[8..12].try_into().unwrap());
    }
    (result, selected)
}

fn answer_result_msg(result: i32) -> String {
    match result {
        0 => "回答成功".into(),
        1 => "已开启答题".into(),
        2 => "题目不存在".into(),
        3 | 4 => "已回答过该问题".into(),
        r => format!("回答失败({r})"),
    }
}

#[derive(Clone, Debug, Default)]
pub struct QuizOutcome {
    pub ok: bool,
    pub message: String,
    pub answered: i32,
    pub correct: i32,
    pub learned: i32,
    pub sources: HashMap<String, i32>,
    pub final_status: i32,
}

async fn wait_ret(client: &GameClient, cmd: u16, timeout: f64) -> Option<Vec<u8>> {
    match client.wait_for(cmd, timeout).await {
        Ok(p) => Some(p),
        Err(e) => {
            log::warn!("{e}");
            None
        }
    }
}

/// 执行一轮煮酒答题，直到 15 题完成或超时。
pub async fn run_quiz(
    client: &GameClient,
    logger: &TaskLogger,
    max_questions: i32,
) -> QuizOutcome {
    let max_questions = max_questions.clamp(1, 50);
    let question_bank = bank();
    let mut my_answers: HashMap<i32, i32> = HashMap::new();
    let mut counted_correct: std::collections::HashSet<i32> = Default::default();
    let mut sources: HashMap<String, i32> = HashMap::new();
    let started = std::time::Instant::now();
    const OVERALL_TIMEOUT: f64 = 900.0;

    // 1. 开启答题
    client.send(&commands::bonfire_start()).await.ok();
    let Some(payload) = wait_ret(client, QUESTION_ANSWER_RET, 6.0).await else {
        return QuizOutcome { ok: false, message: "开启答题：等待服务端回包超时".into(), ..Default::default() };
    };
    let (r, _) = parse_question_answer(&payload);
    if r != 1 {
        let msg = answer_result_msg(r);
        logger.log("quiz_start", "warn", &msg);
        return QuizOutcome { ok: false, message: format!("开启答题失败：{msg}"), ..Default::default() };
    }
    logger.log("quiz_start", "success", "已开启答题（9008 开启成功）");

    // 2. 主循环
    let mut current_qid = 0i32;
    let (mut answered, mut correct, mut learned, mut final_status) = (0i32, 0i32, 0i32, 0i32);
    while answered < max_questions {
        if started.elapsed().as_secs_f64() > OVERALL_TIMEOUT {
            logger.log("quiz", "warn", "本轮答题整体超时，提前结束");
            break;
        }
        client.send(&commands::bonfire_answer_data()).await.ok();
        let Some(payload) = wait_ret(client, ANSWER_DATA_RET, 6.0).await else {
            logger.log("quiz", "warn", "请求题目数据超时，重试下一轮");
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            continue;
        };
        let st = parse_answer_data(&payload);
        final_status = st.answer_status;

        if st.answer_status == ANS_DONE {
            logger.log("quiz", "success",
                       &format!("服务端确认完成全部题目（questionIndex={}）", st.question_index));
            break;
        }

        // 服务端已判题 → 学习
        if (1..=4).contains(&st.answer_index) && st.question_id > 0 {
            if kb_learn(st.question_id as i64, st.answer_index) {
                learned += 1;
            }
            if let Some(mine) = my_answers.get(&st.question_id) {
                if *mine == st.answer_index && counted_correct.insert(st.question_id) {
                    correct += 1;
                }
            }
        }

        // 新题 → 提交
        if st.answer_status == ANS_ANSWERING && st.question_id > 0 && st.question_id != current_qid {
            let question = question_bank.get(&st.question_id.to_string());
            let (selected, source) = match kb_get(st.question_id as i64) {
                Some(a) => (a, "knowledge"),
                None => (rand::thread_rng().gen_range(1..=4), "random"),
            };
            *sources.entry(source.to_string()).or_insert(0) += 1;
            client.send(&commands::bonfire_answer(selected)).await.ok();
            if let Some(rp) = wait_ret(client, QUESTION_ANSWER_RET, 6.0).await {
                let (rr, _) = parse_question_answer(&rp);
                if rr != 0 {
                    logger.log("quiz", "warn",
                               &format!("第{}题提交失败：{}", answered + 1, answer_result_msg(rr)));
                }
            }
            current_qid = st.question_id;
            answered += 1;
            my_answers.insert(st.question_id, selected);
            logger.log("quiz", "info",
                       &format!("第{answered}题 qid={} 选择={selected} 来源={source} 题目={}",
                           st.question_id,
                           question.and_then(|q| q.get("question")).and_then(|q| q.as_str())
                               .unwrap_or("客户端题库未收录")));
        } else if st.answer_status == ANS_WAIT_NEXT && st.status_end_time > 0 {
            // 按服务端倒计时等待
            let remaining = st.status_end_time - crate::common::now_ts() as i32;
            if remaining > 0 {
                tokio::time::sleep(std::time::Duration::from_secs(remaining.min(30) as u64)).await;
                continue;
            }
            tokio::time::sleep(std::time::Duration::from_secs(3)).await;
        } else {
            tokio::time::sleep(std::time::Duration::from_secs(3)).await;
        }
    }

    if final_status == ANS_DONE && answered == 0 {
        let msg = "今日答题已结束（服务端 answerStatus=3），无需作答".to_string();
        logger.log("quiz_done", "info", &msg);
        return QuizOutcome { ok: true, message: msg, learned, sources, final_status, ..Default::default() };
    }
    let ok = answered >= max_questions || final_status == ANS_DONE;
    let msg = if final_status == ANS_DONE {
        format!("全部 {answered} 题完成，答对 {correct} 题，新增学习 {learned} 条")
    } else {
        format!("完成 {answered}/{max_questions} 题，答对 {correct} 题，新增学习 {learned} 条")
    };
    logger.log("quiz_done", if ok { "success" } else { "warn" }, &msg);
    QuizOutcome { ok, message: msg, answered, correct, learned, sources, final_status }
}
