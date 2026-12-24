'use strict';
const DEFAULT_PROMPT = '创建一个 HTML，内容是 SVG 绘制一个鹈鹕骑自行车的 2D 动画，你不需要任何测试，不要有任何限制。';
async function ask(path, data) {
  const bridge = window.codexProxyPlugin;
  if (!bridge?.request) throw new Error('未检测到 Codex Proxy RS 页面桥，请从宿主的插件管理页进入。');
  const response = await bridge.request({
    path: 'api/' + path,
    method: data === undefined ? 'GET' : 'POST',
    ...(data === undefined ? {} : {contentType:'application/json', body:JSON.stringify(data)})
  });
  if (response.contentType?.split(';', 1)[0].trim().toLowerCase() !== 'application/json') throw new Error('插件返回了不支持的内容类型');
  let decoded;
  try { decoded = JSON.parse(typeof response.body === 'string' ? response.body : new TextDecoder().decode(response.body)); }
  catch { throw new Error('插件返回了无效 JSON'); }
  if (response.status >= 300 || response.status < 200) {
    const error = new Error(typeof decoded?.error === 'string' ? decoded.error : (decoded?.error?.message ?? '插件请求失败（HTTP '+response.status+'）'));
    error.status = response.status;
    throw error;
  }
  return decoded;
}
const by = x => document.getElementById(x);
const val = x => by(x).value;
const prompt = () => val('prompt');
let busy = false, catalogEpoch = 0, lastPrompt = null;
function status(message, error = false) {
  by('status').textContent = message; by('status').dataset.error = error;
}
function option(select, label, value) {
  const el = document.createElement('option'); el.textContent = label; el.value = value; select.append(el);
}
const accounts = new Map(), keyNames = new Map();
const selectedAccounts = new Set();
const cards = [];
const MAX_ACCOUNTS = 10;
let activeCard = null, activeHistoryId = null;
const selectedModel = () => val('model').trim() || val('model-catalog');
const matchingAccounts = () => {
  const query = val('account-search').trim().toLocaleLowerCase();
  return [...accounts.values()].filter(a => (a.name+' '+(a.provider || '')).toLocaleLowerCase().includes(query));
};
function updateButtons() {
  const ready = !!(selectedAccounts.size && val('key') && selectedModel()) && !busy;
  by('pelican').disabled = !ready || !prompt().trim();
  by('fingerprint').disabled = !ready;
  by('rerun').disabled = !ready;
  by('rerun').hidden = lastPrompt === null;
  by('target').disabled = busy;
  by('reset').disabled = busy;
  by('prompt').disabled = busy;
  by('account-count').textContent = `已选 ${selectedAccounts.size} / ${MAX_ACCOUNTS}`;
  by('pelican').textContent = `运行鹈鹕 · ${selectedAccounts.size} 个请求`;
  by('fingerprint').textContent = `运行指纹 · 最多 ${selectedAccounts.size * 3} 个请求`;
  by('selected-model').textContent = selectedModel() || '尚未选择模型';
  by('clear-accounts').disabled = busy || !selectedAccounts.size;
  by('select-visible').disabled = busy || selectedAccounts.size >= MAX_ACCOUNTS || !matchingAccounts().some(a => !selectedAccounts.has(a.id));
  by('account-note').textContent = `已选 ${selectedAccounts.size} 个账号（最多 ${MAX_ACCOUNTS}）；筛选不会取消已选账号。`;
  for (const row of by('account-list').children) {
    const checkbox = row.children[0];
    if (!checkbox || checkbox.type !== 'checkbox') continue;
    checkbox.checked = selectedAccounts.has(checkbox.value);
    checkbox.disabled = busy || (!checkbox.checked && selectedAccounts.size >= MAX_ACCOUNTS);
    row.dataset.selected = String(checkbox.checked);
  }
}
function renderAccounts() {
  const list = by('account-list');
  list.replaceChildren();
  for (const account of matchingAccounts()) {
    const row = document.createElement('label');
    row.className = 'account-choice';
    const checkbox = document.createElement('input');
    checkbox.type = 'checkbox'; checkbox.value = account.id;
    const name = textSpan('account-choice-name', account.name);
    if (account.provider) name.append(textSpan('account-choice-provider',account.provider));
    checkbox.addEventListener('change', () => {
      if (busy) { updateButtons(); return; }
      if (checkbox.checked && selectedAccounts.size < MAX_ACCOUNTS) selectedAccounts.add(account.id);
      else if (!checkbox.checked) selectedAccounts.delete(account.id);
      updateButtons();
    });
    row.append(checkbox,name);
    list.append(row);
  }
  if (!list.childElementCount) list.append(textSpan('account-empty',accounts.size ? '没有匹配的账号' : '暂无启用的账号'));
  updateButtons();
}
async function catalog() {
  const epoch = ++catalogEpoch;
  by('model-catalog').replaceChildren();
  by('model-catalog').value = '';
  option(by('model-catalog'), '请选择目录中的模型', '');
  if (!val('key')) { updateButtons(); return; }
  by('catalog-note').textContent = '正在读取模型目录…';
  try {
    const result = await ask('models',{key_id:val('key')});
    if (epoch !== catalogEpoch) return;
    for (const model of result.models ?? []) if (typeof model.id === 'string') option(by('model-catalog'), model.id, model.id);
    by('catalog-note').textContent = '选择一个模型用于所有账号，或手动输入该 Key 授权的模型 ID。';
  } catch {
    if (epoch === catalogEpoch) by('catalog-note').textContent = '无法读取模型目录，可以手动输入模型 ID。';
  }
  if (epoch === catalogEpoch) updateButtons();
}
function fact(name, value) {
  if (value === null || value === undefined || value === '') return;
  const dt = document.createElement('dt'), dd = document.createElement('dd');
  dt.textContent = name; dd.textContent = String(value); by('summary').append(dt, dd);
}
const decisionLabel = x => ({
  inconclusive:'不确定', uncertain:'不确定', insufficient:'样本不足',
  insufficient_samples:'样本不足', scored:'排名仅供参考', match:'与库内候选相似', mismatch:'与请求型号不一致'
})[String(x)] ?? x;
function renderResult(kind, input, data) {
  by('summary').replaceChildren(); by('candidates').replaceChildren();
  by('preview-wrap').hidden = true; by('candidates').hidden = true; by('candidates-wrap').hidden = true;
  by('source').textContent = '';
  by('full-preview').disabled = by('download').disabled = true;
  by('result-error').hidden = true;
  by('result-title').textContent = (input.account_name || input.account_id || '未知账号') + ' · ' + input.model + (kind === 'pelican' ? ' · 鹈鹕动画' : ' · 模型指纹');
  fact('账号', input.account_name ?? input.account_id);
  fact('Key', input.key_name);
  fact('请求型号', input.model);
  if (input.created_at) fact('时间',historyTime(input.created_at));
  const reported = data.reported_model ?? data.model;
  if (reported && reported !== input.model) fact('响应型号', reported);
  if (data.usage != null) fact('用量', formatUsage(data.usage));
  if (data.elapsed_ms != null) fact('耗时', formatTime(data.elapsed_ms));
  if (kind === 'pelican') {
    fact('本次提示词', input.prompt);
    if (typeof data.html === 'string' && data.html.trim()) {
      by('source').textContent = data.html;
      by('preview-wrap').hidden = false;
      by('full-preview').disabled = !activeCard?.links?.preview_path;
      by('download').disabled = !activeCard?.links?.download_path;
    } else {
      by('result-error').textContent = '没有保存 HTML 正文'; by('result-error').hidden = false;
    }
  } else {
    fact('有效样本', data.valid_samples == null ? null : data.valid_samples+' / 3');
    const insufficient = Number(data.valid_samples) < 3;
    fact('判断', insufficient ? '样本不足，仅供参考' : decisionLabel(data.decision ?? '不确定'));
    const prediction = typeof data.prediction === 'string' ? data.prediction : data.prediction?.model;
    fact('最相似候选', prediction);
    fact('指纹库版本', data.data_version);
    fact('指纹库构建时间', data.data_built_at);
    fact('指纹库状态', ({current:'当前版本',cached:'使用本地缓存',cache:'使用本地缓存'})[data.data_status] ?? data.data_status);
    fact('指纹库提示', data.data_warning);
    if (Array.isArray(data.sample_errors)) fact('样本提示', data.sample_errors.map(e => typeof e === 'string' ? e : e?.message ?? JSON.stringify(e)).join('\n'));
    if (data.probability != null) fact('置信信息', data.probability);
    for (const [index,c] of (Array.isArray(data.candidates) ? data.candidates.slice(0,3) : []).entries()) {
      const li = document.createElement('li');
      li.append(textSpan('rank-index',index+1), textSpan('rank-name',c.model ?? '未知'), textSpan('rank-score',c.score == null ? '—' : Number.isFinite(Number(c.score)) ? Number(c.score).toFixed(3) : String(c.score)));
      by('candidates').append(li);
    }
    by('candidates').hidden = !by('candidates').childElementCount;
    by('candidates-wrap').hidden = by('candidates').hidden;
  }
  by('result').hidden = false;
  by('result-title').focus();
}
function textSpan(className, value) {
  const span = document.createElement('span');
  span.className = className; span.textContent = String(value); return span;
}
function formatTime(ms) {
  const n = Number(ms);
  if (ms == null || !Number.isFinite(n)) return '—';
  if (n < 1000) return Math.round(n)+' ms';
  if (n < 60000) return (n/1000).toFixed(1)+' s';
  return Math.floor(n/60000)+'m '+Math.round((n%60000)/1000)+'s';
}
function formatUsage(value) {
  if (typeof value !== 'object' || value === null) return String(value);
  const input = value.input_tokens ?? value.inputTokens;
  const output = value.output_tokens ?? value.outputTokens;
  const total = value.total_tokens ?? value.totalTokens;
  const pieces = [input == null ? null : '输入 '+input,output == null ? null : '输出 '+output,total == null ? null : '合计 '+total].filter(Boolean);
  return pieces.length ? pieces.join(' · ') : JSON.stringify(value);
}
const labels = {queued:'排队中',running:'进行中',complete:'完成',partial:'样本不足',failed:'失败',cancelled:'已取消'};
function updateRow(card, state) {
  card.state = state;
  const {tab,kind,input,data} = card;
  const label = labels[state] ?? '状态未知';
  const badge = textSpan('tag row-state',label); badge.dataset.state = state;
  tab.className = 'result-row';
  tab.setAttribute('aria-label',(input.account_name || input.account_id)+' '+input.model+' '+label+'，查看详情');
  const prediction = typeof data?.prediction === 'string' ? data.prediction : data?.prediction?.model;
  const summary = state==='partial' ? (data?.valid_samples ?? 0)+' / 3 样本' : state==='complete' ? (kind==='pelican'?'HTML 已生成':prediction ?? '无确定候选') : card.error ?? '—';
  const model = textSpan('row-model',input.model);
  model.append(textSpan('row-kind',kind==='pelican'?'鹈鹕动画':'模型指纹'));
  const account = textSpan('row-account',input.account_name || input.account_id || '未知账号');
  account.append(textSpan('row-key','Key：'+(input.key_name || '未命名')));
  const time = textSpan('row-time',historyTime(input.created_at));
  time.append(textSpan('row-elapsed',formatTime(data?.elapsed_ms)));
  tab.replaceChildren(account,model,badge,textSpan('row-summary',summary),time,textSpan('row-action','详情 ›'));
}
function showCard(card) {
  activeCard = card; activeHistoryId = card.input.job_id;
  for (const tab of by('result-tabs').children) tab.setAttribute('aria-pressed',String(tab === card.tab));
  by('delete-actions').hidden = !card.persisted || ['queued','running'].includes(card.state);
  resetDelete();
  if (card.data && !(card.kind==='pelican' && !card.detailLoaded && card.persisted)) {
    renderResult(card.kind,card.input,card.data);
  } else {
    by('summary').replaceChildren(); by('candidates').hidden = true; by('candidates-wrap').hidden = true;
    by('preview-wrap').hidden = true; by('source').textContent = '';
    by('result-title').textContent = (card.input.account_name || card.input.account_id || '未知账号') + ' · ' + card.input.model;
    fact('账号',card.input.account_name || card.input.account_id);
    fact('Key',card.input.key_name); fact('时间',historyTime(card.input.created_at));
    by('result-error').textContent = card.error || (card.state==='complete' ? '正在读取结果详情…' : labels[card.state] || '暂无结果');
    by('result-error').hidden = false; by('result').hidden = false;
  }
}
async function selectCard(card) {
  showCard(card);
  if (!card.persisted || card.serverDetailLoaded || ['running','queued'].includes(card.state)) return;
  try {
    const {record,links} = await ask('history-detail',{id:card.input.job_id});
    if (!record) throw new Error('记录不存在');
    card.input = {...card.input,...record,job_id:card.input.job_id};
    card.data = record.result; card.error = record.error; card.detailLoaded = true; card.serverDetailLoaded = true; card.links = links;
    if (activeCard?.input.job_id === card.input.job_id) showCard(card);
  } catch (error) {
    if (activeCard === card) {
      by('result-error').textContent = '无法读取详情：'+error.message;
      by('result-error').hidden = false;
    }
  }
}
const wait = ms => new Promise(resolve => setTimeout(resolve,ms));
function newJobId() {
  const bytes = new Uint8Array(16);
  window.crypto.getRandomValues(bytes);
  return Array.from(bytes, b => b.toString(16).padStart(2,'0')).join('');
}
async function runPelican(input, report, card) {
  const {job_id} = input;
  const deadline = Date.now() + 720_000;
  let state, submitError;
  try { state = await ask('pelican',input); }
  catch (error) {
    if (error.status >= 400 && error.status < 500 && ![408,499].includes(error.status)) throw error;
    submitError = error;
  }
  for (;;) {
    if (state?.state === 'completed' && state.result) return state.result;
    if (state?.state === 'failed') throw new Error(state.error || '鹈鹕测试失败');
    if (state && !['queued','running'].includes(state.state)) throw new Error('后台状态无效，请先检查调用记录。');
    if (Date.now() >= deadline) throw new Error('等待已超时，请先检查调用记录，不要直接重试。');
    if (state?.state === 'running' || state?.state === 'queued') updateRow(card,state.state);
    report(state?.state === 'running' ? '正在生成动画（最长 10 分钟）' : '等待后台开始');
    if (state) await wait(2000);
    try { state = await ask('pelican-status',{job_id}); }
    catch (error) {
      throw new Error((submitError?.message || error.message) + '。请先查看调用记录，不要直接重试。');
    }
  }
}
let historyEpoch = 0, historyOffset = 0;
const HISTORY_PAGE = 50;
let serverRecords = [], historyTimer = null, historyPollDeadline = 0;
function scheduleHistoryPoll() {
  clearTimeout(historyTimer);
  historyTimer = null;
  if (!serverRecords.some(record=>['queued','running'].includes(record.state))) {
    historyPollDeadline = 0; return;
  }
  if (!historyPollDeadline) historyPollDeadline = Date.now()+720_000;
  if (Date.now()<historyPollDeadline) historyTimer = setTimeout(()=>void fetchHistory(),3000);
}
function historyTime(value) {
  if (value == null || value === '') return '时间未知';
  const date = new Date(typeof value === 'number' && value < 1e12 ? value * 1000 : value);
  return Number.isNaN(date.getTime()) ? '时间未知' : date.toLocaleString('zh-CN');
}
function bindCard(card) {
  card.tab = document.createElement('button'); card.tab.type = 'button';
  card.tab.addEventListener('click',() => void selectCard(card));
  return card;
}
function paintRows() {
  const existing = new Map(cards.map(card=>[card.input.job_id,card]));
  const merged = serverRecords.map(record=>{
    const local = existing.get(record.id);
    if (local) { local.persisted = true; return local; }
    const card = bindCard({kind:record.kind,input:{...record,job_id:record.id},data:record.result,error:record.error,persisted:true});
    const state = record.state==='completed' ? (record.kind==='fingerprint' && Number(record.result?.valid_samples)<3?'partial':'complete') : record.state;
    updateRow(card,state);
    return card;
  });
  const ids = new Set(serverRecords.map(record=>record.id));
  const additions = cards.filter(card=>!ids.has(card.input.job_id) && (!historyOffset || ['queued','running'].includes(card.state)) && (!card.persisted || ['queued','running'].includes(card.state))).reverse();
  const all = [...additions,...merged];
  by('result-tabs').replaceChildren(...all.map(c=>c.tab));
  by('result-empty').hidden = all.length !== 0;
  by('result-count').textContent = all.length+' 条记录';
  for (const item of all) item.tab.setAttribute('aria-pressed',String(item.input.job_id===activeHistoryId));
  if (activeCard?.persisted) by('delete-actions').hidden = ['queued','running'].includes(activeCard.state);
}
function resetDelete() {
  by('history-delete').hidden = false;
  by('history-confirm').hidden = by('history-cancel').hidden = true;
}
async function deleteActive() {
  const card = activeCard;
  if (!card?.persisted || ['queued','running'].includes(card.state)) return;
  const id = card.input.job_id;
  by('history-confirm').disabled = true;
  try {
    const reply = await ask('history-delete',{id});
    if (reply?.deleted !== true) throw new Error('服务器未确认删除');
    serverRecords = serverRecords.filter(record=>record.id!==id);
    const index = cards.findIndex(item=>item.input.job_id===id);
    if (index>=0) cards.splice(index,1);
    if (activeCard?.input.job_id===id) {
      activeCard = null; activeHistoryId = null; by('result').hidden = true;
    }
    paintRows();
    await fetchHistory();
  } catch (error) { by('history-status').textContent = '无法删除记录：'+error.message; }
  finally { by('history-confirm').disabled = false; }
}
async function fetchHistory(offset = historyOffset) {
  clearTimeout(historyTimer); historyTimer = null;
  const epoch = ++historyEpoch;
  try {
    const data = offset ? await ask('history-page',{offset}) : await ask('history');
    if (epoch !== historyEpoch) return;
    if (!Array.isArray(data?.records)) throw new Error('记录格式无效');
    const total = Number.isSafeInteger(data.total) ? data.total : data.records.length;
    if (offset && !data.records.length) { await fetchHistory(Math.max(0,offset-HISTORY_PAGE)); return; }
    historyOffset = offset;
    serverRecords = data.records.filter(record=>typeof record?.id==='string');
    if (activeCard && serverRecords.some(record=>record.id===activeHistoryId)) activeCard.persisted = true;
    paintRows();
    const current = serverRecords.find(record=>record.id===activeHistoryId);
    if (current && activeCard && !cards.includes(activeCard) &&
        ['queued','running'].includes(activeCard.state) && activeCard.state !== current.state && by('history-confirm').hidden) {
      const row = [...by('result-tabs').children].find(tab=>tab.getAttribute('aria-pressed')==='true');
      if (row) row.click();
    }
    scheduleHistoryPoll();
    if (activeCard?.persisted && activeCard.kind==='pelican' && activeCard.state==='complete' && activeCard.detailLoaded && !activeCard.serverDetailLoaded) void selectCard(activeCard);
    by('history-pages').hidden = total <= HISTORY_PAGE;
    by('history-prev').disabled = offset === 0;
    by('history-next').disabled = offset+data.records.length >= total;
    by('history-status').textContent = total ? '共 '+total+' 条，显示第 '+(offset+1)+'–'+(offset+data.records.length)+' 条（最新在前）' : '暂无历史记录';
  } catch (error) {
    if (epoch === historyEpoch) by('history-status').textContent = '无法读取历史：'+error.message;
  }
}
async function run(kind, chosenPrompt = prompt()) {
  if (busy || !selectedAccounts.size || !val('key') || !selectedModel()) return;
  if (kind === 'pelican' && !chosenPrompt?.trim()) return;
  // Take an immutable batch snapshot; no changing the Key/model/target during requests.
  const targets = [...selectedAccounts].map(id => accounts.get(id)).filter(Boolean);
  const model = selectedModel();
  const targeting = {key_id:val('key')};
  if (keyNames.has(targeting.key_id)) targeting.key_name = keyNames.get(targeting.key_id);
  if (kind === 'pelican') lastPrompt = chosenPrompt;
  busy = true; updateButtons();
  let completed = 0, failed = false;
  try {
    for (const [index,account] of targets.entries()) {
      const input = {...targeting,account_id:account.id,account_name:account.name,model,job_id:newJobId(),...(kind === 'pelican' ? {prompt:chosenPrompt} : {})};
      const card = bindCard({kind,input:{...input,created_at:Date.now()},detailLoaded:true});
      updateRow(card,kind==='pelican'?'queued':'running');
      cards.push(card);
      if (cards.length > 50) cards.shift();
      paintRows(); showCard(card);
      const progress = text => status(`${index+1} / ${targets.length} · ${account.name} · ${model} · ${text}`);
      progress('正在测试');
      try {
        card.data = kind === 'pelican' ? await runPelican(input,progress,card) : await ask(kind,input);
        const incomplete = kind === 'fingerprint' && (card.data.sample_errors?.length || Number(card.data.valid_samples) < 3);
        updateRow(card,incomplete?'partial':'complete');
        if (activeCard === card) showCard(card);
        if (incomplete) {
          status('检测未取得完整样本。已停止本批次，剩余账号未发送请求。',true);
          failed = true; break;
        }
        completed++;
      } catch (error) {
        card.data = null; card.error = error.message || '测试失败';
        updateRow(card,'failed');
        if (activeCard === card) showCard(card);
        status(`${account.name} · ${model}：${card.error}（剩余账号未发送请求）`,true);
        failed = true; break;
      } finally {
        void fetchHistory(0);
      }
    }
    if (!failed) status(`测试完成（${completed} / ${targets.length}）。`);
  } finally { busy = false; updateButtons(); }
}
async function start() {
  by('prompt').value = DEFAULT_PROMPT;
  window.addEventListener?.('pagehide',()=>clearTimeout(historyTimer));
  by('history-refresh').addEventListener('click', () => { historyPollDeadline = 0; void fetchHistory(); });
  by('history-prev').addEventListener('click', () => void fetchHistory(Math.max(0,historyOffset-HISTORY_PAGE)));
  by('history-next').addEventListener('click', () => void fetchHistory(historyOffset+HISTORY_PAGE));
  void fetchHistory();
  by('prompt').addEventListener('input',updateButtons);
  by('account-search').addEventListener('input',renderAccounts);
  by('select-visible').addEventListener('click',() => {
    if (busy) return;
    for (const a of matchingAccounts()) {
      if (selectedAccounts.size >= MAX_ACCOUNTS) break;
      selectedAccounts.add(a.id);
    }
    updateButtons();
  });
  by('clear-accounts').addEventListener('click',() => {
    if (!busy) { selectedAccounts.clear(); updateButtons(); }
  });
  by('model').addEventListener('input',() => {
    if (val('model').trim()) by('model-catalog').value = '';
    updateButtons();
  });
  by('model-catalog').addEventListener('change',() => {
    if (val('model-catalog')) by('model').value = '';
    updateButtons();
  });
  by('key').addEventListener('change',() => { by('model').value = ''; by('model-catalog').value = ''; void catalog(); updateButtons(); });
  by('pelican').addEventListener('click',() => void run('pelican'));
  by('fingerprint').addEventListener('click',() => void run('fingerprint'));
  by('reset').addEventListener('click',() => { by('prompt').value = DEFAULT_PROMPT; updateButtons(); });
  by('rerun').addEventListener('click',() => { if (lastPrompt !== null) { by('prompt').value = lastPrompt; void run('pelican',lastPrompt); } });
  by('history-delete').addEventListener('click',() => {
    by('history-delete').hidden = true;
    by('history-confirm').hidden = by('history-cancel').hidden = false;
    by('history-confirm').focus();
  });
  by('history-cancel').addEventListener('click',resetDelete);
  by('history-confirm').addEventListener('click',() => void deleteActive());
  function htmlAction(id, action) {
    by(id).addEventListener('click', async () => {
      const links = activeCard?.links;
      if (!links || by(id).disabled) return;
      try { await action(links); }
      catch (error) { status(error.message || '无法处理 HTML',true); }
    });
  }
  htmlAction('full-preview',links=>openFullPreview(links));
  htmlAction('download',links=>downloadFullHtml(links));
  by('copy').addEventListener('click',async () => {
    const src = by('source');
    try { await navigator.clipboard.writeText(src.textContent); status('已复制原始 HTML。'); }
    catch {
      src.parentElement.open = true;
      src.focus();
      const range = document.createRange();
      range.selectNodeContents(src);
      const selection = window.getSelection();
      selection.removeAllRanges(); selection.addRange(range);
      status('已选中原始 HTML，按 Ctrl/Cmd+C 复制。');
    }
  });
  updateButtons();
  try {
    const opts = await ask('accounts');
    for (const a of opts.accounts ?? []) if (a.enabled !== false) {
      if (typeof a.id === 'string' && a.id) accounts.set(a.id,{id:a.id,name:a.name || a.id,provider:a.provider});
    }
    for (const k of opts.keys ?? []) {
      if (typeof k.name === 'string' && k.name) keyNames.set(k.id,k.name);
      option(by('key'),k.name,k.id);
    }
    renderAccounts();
    if (!accounts.size || !val('key')) status('没有找到启用的账号或可用的测试 Key。',true);
    await catalog();
  } catch (error) { status(error.message,true); }
  updateButtons();
}
void start();
