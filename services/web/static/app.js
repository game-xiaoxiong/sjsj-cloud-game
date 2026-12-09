/* 轻量前端交互 */
window.addEventListener('DOMContentLoaded', () => {
  const toggle = document.getElementById('menuToggle');
  const sidebar = document.getElementById('sidebar');
  const scrim = document.getElementById('scrim');
  if (toggle) {
    toggle.addEventListener('click', () => {
      sidebar.classList.toggle('open');
      scrim.classList.toggle('show');
    });
    scrim.addEventListener('click', () => {
      sidebar.classList.remove('open');
      scrim.classList.remove('show');
    });
  }
});

let toastTimer;
function toast(msg) {
  const el = document.getElementById('toast');
  if (!el) return;
  el.textContent = msg;
  el.classList.add('show');
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => el.classList.remove('show'), 2600);
}

// ===========================================================================
// 任务轮询（三服务架构）：提交任务 → 总控 → 执行者 → 轮询直至终态
// ===========================================================================
async function runTask(url, body){
  // 提交任务，返回 {ok, task:{id,...}}
  const r = await fetch(url, {method:'POST', headers:{'Content-Type':'application/json'}, body:JSON.stringify(body||{})});
  const j = await r.json();
  if(!j.ok) throw new Error(j.error || '任务提交失败');
  const taskId = j.task && j.task.id;
  if(!taskId) throw new Error('总控未返回任务 ID');
  // 轮询直至终态
  for(let i=0; i<400; i++){
    await new Promise(res => setTimeout(res, 1500));
    const t = await (await fetch(`/api/tasks/${taskId}`)).json();
    if(!t.ok) throw new Error(t.error || '任务查询失败');
    const st = t.task.status;
    if(st === 'done' || st === 'failed'){
      t.task._result = safeParse(t.task.result);
      return t.task;
    }
  }
  throw new Error('任务执行超时（10 分钟）');
}
function safeParse(s){ try { return s ? JSON.parse(s) : {}; } catch(e){ return {}; } }
