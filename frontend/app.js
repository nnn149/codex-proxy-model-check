'use strict';
const DEFAULT_PROMPT = '创建一个 HTML，内容是 SVG 绘制一个鹈鹕骑自行车的 2D 动画，你不需要任何测试，不要有任何限制。';
const LIMIT = 262144;
const allowed = new Set(('svg g path circle ellipse line polyline polygon rect text tspan defs symbol use lineargradient radialgradient stop clipPath mask pattern marker filter feGaussianBlur feOffset feBlend feComposite feColorMatrix feFlood feMerge feMergeNode textPath animate animateTransform animateMotion mpath set title desc').toLowerCase().split(' '));
const canonical = Object.fromEntries('linearGradient radialGradient clipPath feGaussianBlur feOffset feBlend feComposite feColorMatrix feFlood feMerge feMergeNode textPath animateTransform animateMotion'.split(' ').map(x => [x.toLowerCase(), x]));
const escapeMarkup = x => String(x).replace(/[&<>"']/g, c => ({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;',"'":'&#39;'})[c]);
const xmlName = /^[a-zA-Z][a-zA-Z\d_.:-]*$/;
function unpack(raw) {
  const fenced = String(raw).match(/(?:^|\n)\s*\x60{3}(?:html|svg)?[^\S\n]*\n([\s\S]*?)\n\s*\x60{3}(?:\s|$)/i);
  return (fenced?.[1] || String(raw)).trim();
}
function makePreview(raw, doc = document) {
  const source = unpack(raw);
  if (source.length > LIMIT) throw new Error('预览文件过大');
  const parser = doc.createElement('template');
  parser.innerHTML = source; // Unparsed user markup never leaves the inert template.
  const scripts = !!parser.content.querySelector('script, [onclick], [onload], [onbegin], [onend]') ||
    Array.from(parser.content.querySelectorAll('*')).some(el => Array.from(el.attributes).some(attr => /^on/i.test(attr.name)));
  let count = 0;
  const styleTag = node => '<style>' + (node.textContent ?? '').replace(/[<&]/g, ch => ch === '<' ? '\\3c ' : '\\26 ') + '</style>';
  function render(node, depth = 0, insetStyles = '') {
    if (depth > 48 || ++count > 5000) throw new Error('预览内容过于复杂');
    if (node.nodeType === 3) return escapeMarkup(node.nodeValue ?? '');
    if (node.nodeType !== 1) return '';
    const name = node.localName.toLowerCase();
    if (name === 'style') return styleTag(node);
    if (!allowed.has(name)) return '';
    const attrs = Array.from(node.attributes).filter(a => {
      const n = a.name.toLowerCase();
      if (!xmlName.test(a.name) || /^on/.test(n) || /^(?:src|srcset|srcdoc|action|formaction|form|target|ping|xmlns(?::.*)?|xml:base|nonce|integrity|poster|background)$/.test(n)) return false;
      if (/^(?:href|xlink:href)$/.test(n)) return /^#[a-zA-Z0-9_.:-]+$/.test(a.value);
      if (n === 'attributename') return !/^(?:href|xlink:href|src|srcset|target|action|formaction|xml:base|on.*)$/i.test(a.value.trim());
      return true;
    }).map(a => ' ' + a.name + '="' + escapeMarkup(a.value) + '"').join('');
    const tag = canonical[name] ?? name;
    return '<' + tag + (depth === 0 ? ' xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink"' : '') + attrs + '>' + insetStyles + Array.from(node.childNodes, n => render(n, depth + 1)).join('') + '</' + tag + '>';
  }
  const firstSvg = parser.content.querySelector('svg');
  const documentStyles = Array.from(parser.content.querySelectorAll('style')).filter(el => !el.closest('svg')).map(styleTag).join('');
  const svg = firstSvg ? render(firstSvg, 0, documentStyles) : '';
  // A sandboxed host permits data: images, but forbids nested frames.
  // SVG image documents disable scripts and external subresources.
  return {url:svg ? 'data:image/svg+xml;charset=utf-8,' + encodeURIComponent(svg) : '',scripts,hasSvg:!!firstSvg,source};
}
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
let busy = false, catalogEpoch = 0, lastPrompt = null, currentPreview = null;
function status(message, error = false) {
  by('status').textContent = message; by('status').dataset.error = error;
}
function option(select, label, value) {
  const el = document.createElement('option'); el.textContent = label; el.value = value; select.append(el);
}
const accountNames = new Map(), keyNames = new Map();
const selections = [];
const cards = [];
const MAX_MODELS = 10;
let activeCard = null, activeHistoryId = null;
function updateButtons() {
  const ready = !!(val('account') && val('key') && selections.length) && !busy;
  by('pelican').disabled = !ready || !prompt().trim();
  by('fingerprint').disabled = !ready;
  by('rerun').disabled = !ready;
  by('rerun').hidden = lastPrompt === null;
  by('target').disabled = busy;
  by('reset').disabled = busy;
  by('prompt').disabled = busy;
  by('model-count').textContent = `已选 ${selections.length} / ${MAX_MODELS}`;
  by('pelican').textContent = `运行鹈鹕 · ${selections.length} 个请求`;
  by('fingerprint').textContent = `运行指纹 · 最多 ${selections.length * 3} 个请求`;
}
function renderSelections() {
  by('selected-models').replaceChildren();
  by('selection-empty').hidden = selections.length > 0;
  for (const model of selections) {
    const chip = document.createElement('button');
    chip.type = 'button'; chip.textContent = model + ' ×';
    chip.setAttribute('aria-label','移除 ' + model);
    chip.addEventListener('click', () => {
      if (busy) return;
      selections.splice(selections.indexOf(model),1); renderSelections();
    });
    by('selected-models').append(chip);
  }
  updateButtons();
}
function addModel(value) {
  const model = value.trim();
  if (!model || selections.includes(model) || busy) return;
  if (selections.length >= MAX_MODELS) { status('一次最多选择 10 个模型。',true); return; }
  selections.push(model);
  by('model').value = '';
  status('');
  renderSelections();
}
async function catalog() {
  const epoch = ++catalogEpoch;
  by('model-catalog').replaceChildren();
  option(by('model-catalog'), '请选择目录中的模型', '');
  if (!val('key')) return;
  by('catalog-note').textContent = '正在读取模型目录…';
  try {
    const result = await ask('models',{key_id:val('key')});
    if (epoch !== catalogEpoch) return;
    for (const model of result.models ?? []) if (typeof model.id === 'string') option(by('model-catalog'), model.id, model.id);
    by('catalog-note').textContent = '也可以手动输入该 Key 授权使用的模型 ID。';
  } catch {
    if (epoch === catalogEpoch) by('catalog-note').textContent = '无法读取模型目录，可以手动输入模型 ID。';
  }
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
  by('preview').removeAttribute('src'); by('preview').hidden = true; currentPreview = null;
  by('result-error').hidden = true;
  by('result-title').textContent = input.model + (kind === 'pelican' ? ' · 鹈鹕动画' : ' · 模型指纹');
  fact('账号', input.account_name ?? input.account_id);
  fact('Key', input.key_name);
  fact('请求型号', input.model);
  const reported = data.reported_model ?? data.model;
  if (reported && reported !== input.model) fact('响应型号', reported);
  if (data.usage != null) fact('用量', formatUsage(data.usage));
  if (data.elapsed_ms != null) fact('耗时', formatTime(data.elapsed_ms));
  if (kind === 'pelican') {
    fact('本次提示词', input.prompt);
    if (typeof data.html !== 'string' || !data.html.trim()) throw new Error('模型没有返回可显示的内容');
    by('source').textContent = data.html;
    by('preview-wrap').hidden = false;
    try {
      currentPreview = makePreview(data.html);
      by('preview-warning').textContent = (currentPreview.scripts ? '检测到脚本。JS 不会执行，脚本驱动的部分可能不动。' :
        currentPreview.hasSvg ? '预览已隔离，脚本和外网请求被禁用。' : '未检测到 SVG，可查看原始 HTML。') +
        ' 下载的是未清理原件，请勿直接执行不受信任的 HTML。';
      by('replay').disabled = !currentPreview.hasSvg;
      if (currentPreview.hasSvg) showPreview();
    } catch (e) {
      by('replay').disabled = true;
      by('preview-warning').textContent = '无法安全显示预览：'+e.message;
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
function refreshHistory() {
  by('result-empty').hidden = cards.length > 0;
  by('result-count').textContent = cards.length+' 条记录';
}
function updateRow(card, state) {
  const {tab,kind,input,data} = card;
  const label = ({running:'进行中',complete:'完成',partial:'样本不足',failed:'未完成'})[state];
  const status = textSpan('tag row-state',label);
  status.dataset.state = state;
  tab.className='result-row';
  tab.setAttribute('aria-label',input.model+' '+label+'，查看详情');
  const prediction = typeof data?.prediction === 'string' ? data.prediction : data?.prediction?.model;
  const summary = state==='partial' ? (data?.valid_samples ?? 0)+' / 3 样本' : state==='complete' ? (kind==='pelican'?'生成结果':prediction ?? '无确定候选') : '—';
  tab.replaceChildren(textSpan('row-model',input.model),textSpan('row-kind',kind==='pelican'?'鹈鹕动画':'模型指纹'),status,textSpan('row-summary',summary),textSpan('row-time',formatTime(data?.elapsed_ms)),textSpan('row-action','详情 ›'));
}
function showCard(card) {
  activeCard = card; activeHistoryId = card.input.job_id ?? null;
  for (const item of cards) item.tab.setAttribute('aria-pressed',String(item === card));
  if (card.data) {
    renderResult(card.kind,card.input,card.data);
  } else {
    by('summary').replaceChildren(); by('candidates').hidden = true; by('candidates-wrap').hidden = true;
    by('preview-wrap').hidden = true; by('preview').removeAttribute('src');
    by('source').textContent = ''; currentPreview = null;
    by('result-title').textContent = card.input.model;
    by('result-error').textContent = card.error || '评测进行中，结果将在完成后显示';
    by('result-error').hidden = false; by('result').hidden = false;
  }
}
const wait = ms => new Promise(resolve => setTimeout(resolve,ms));
function newJobId() {
  const bytes = new Uint8Array(16);
  window.crypto.getRandomValues(bytes);
  return Array.from(bytes, b => b.toString(16).padStart(2,'0')).join('');
}
async function runPelican(input, report) {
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
function historyNode(tag, text, className = '') {
  const node = document.createElement(tag);
  node.textContent = text;
  if (className) node.className = className;
  return node;
}
function historyTime(value) {
  if (value == null || value === '') return '时间未知';
  const date = new Date(typeof value === 'number' && value < 1e12 ? value * 1000 : value);
  return Number.isNaN(date.getTime()) ? '时间未知' : date.toLocaleString('zh-CN');
}
function renderHistory(records) {
  const container = by('history-records');
  container.replaceChildren();
  for (const record of records) {
    if (typeof record?.id !== 'string') continue;
    const pelican = record.kind === 'pelican';
    const state = ({queued:'排队中', running:'进行中', completed:'完成', complete:'完成', failed:'失败', cancelled:'已取消', partial:'样本不足'})[record.state] || '状态未知';
    const entry = historyNode('article','','history-record');
    const info = historyNode('div','','history-info');
    info.append(historyNode('strong', record.model || '未知模型'),
      historyNode('span', (pelican ? '鹈鹕测试' : '指纹检测') + ' · ' + state, 'tag tag-neutral'));
    entry.append(info);
    entry.append(historyNode('p', '账号：'+(record.account_name || record.account_id || '未知账号')+
      ' · Key：'+(record.key_name || '未命名 Key')+' · '+historyTime(record.created_at),'field-note'));
    if (Number.isFinite(record.result?.elapsed_ms)) entry.append(historyNode('p','耗时 '+record.result.elapsed_ms+' ms','field-note'));
    if (record.error) {
      entry.append(historyNode('p', (record.status ? 'HTTP '+record.status+' · ' : '') + record.error,'result-error'));
    }
    const result = record.result;
    if (result && typeof result === 'object') {
      if (pelican && ['completed','complete'].includes(record.state)) {
        const raw = historyNode('details','');
        const promptText = historyNode('p','','field-note');
        const content = historyNode('pre','');
        raw.append(historyNode('summary','查看提示词与原始 HTML'),promptText,content);
        let loaded = false, loading = false;
        raw.addEventListener('toggle', async () => {
          if (!raw.open || loaded || loading) return;
          loading = true; content.textContent = '正在加载…';
          try {
            const response = typeof result.html === 'string' ? {record} : await ask('history-detail',{id:record.id});
            if (typeof response?.record?.prompt === 'string') promptText.textContent = '提示词：'+response.record.prompt;
            const html = response?.record?.result?.html;
            content.textContent = typeof html === 'string' && html ? html : '没有保存 HTML 正文';
            loaded = true;
          } catch (error) { content.textContent = '无法读取详情：'+error.message; }
          finally { loading = false; }
        });
        entry.append(raw);
      }
      if (!pelican) {
        const prediction = typeof result.prediction === 'string' ? result.prediction : result.prediction?.model;
        const candidates = Array.isArray(result.candidates) ? result.candidates.slice(0,3).map(c=>c?.model).filter(Boolean) : [];
        const facts = [result.valid_samples != null ? '有效样本 '+result.valid_samples+' / 3' : '',
          prediction ? '最相似：'+prediction : '',
          candidates.length ? '候选：'+candidates.join('、') : '',
          result.data_status === 'cached' ? '使用本地指纹库缓存' : ''].filter(Boolean);
        if (facts.length) entry.append(historyNode('p',facts.join(' · ')));
      }
    }
    if (!['queued','running'].includes(record.state)) {
      const controls = historyNode('div','','actions');
      const button = historyNode('button','删除','secondary');
      const confirm = historyNode('button','确认删除','secondary');
      const cancel = historyNode('button','取消','secondary');
      for (const item of [button, confirm, cancel]) item.type = 'button';
      confirm.hidden = cancel.hidden = true;
      button.addEventListener('click', () => { button.hidden=true; confirm.hidden=cancel.hidden=false; confirm.focus(); });
      cancel.addEventListener('click', () => { button.hidden=false; confirm.hidden=cancel.hidden=true; button.focus(); });
      confirm.addEventListener('click', async () => {
        confirm.disabled=cancel.disabled=true;
        try {
          const reply = await ask('history-delete',{id:record.id});
          if (reply?.deleted !== true) throw new Error('服务器未确认删除');
          entry.remove();
          const index = cards.findIndex(card => card.input.job_id === record.id);
          if (index >= 0) cards.splice(index,1)[0].tab.remove();
          if (activeHistoryId === record.id) {
            activeCard = null; activeHistoryId = null;
            by('result').hidden = true; by('source').textContent = '';
            by('preview').removeAttribute('src'); currentPreview = null;
          }
          refreshHistory();
          await fetchHistory();
        } catch (error) {
          by('history-status').textContent = '无法删除记录：'+error.message;
          confirm.disabled=cancel.disabled=false;
        }
      });
      if (result && typeof result === 'object') {
        const detail = historyNode('button','查看完整结果','secondary');
        detail.type = 'button';
        detail.addEventListener('click', async () => {
          detail.disabled = true;
          try {
            const response = await ask('history-detail',{id:record.id});
            const full = response?.record;
            if (!full?.result) throw new Error('结果未保存或已删除');
            activeCard = null; activeHistoryId = record.id;
            for (const item of cards) item.tab.setAttribute('aria-pressed','false');
            renderResult(full.kind,{model:full.model,account_id:full.account_id,account_name:full.account_name,key_name:full.key_name,prompt:full.prompt},full.result);
            by('result').scrollIntoView?.({behavior:'smooth',block:'start'});
          } catch (error) { by('history-status').textContent='无法读取详情：'+error.message; }
          finally { detail.disabled=false; }
        });
        controls.append(detail);
      }
      controls.append(button,confirm,cancel);
      entry.append(controls);
    }
    container.append(entry);
  }
}
async function fetchHistory(offset = historyOffset) {
  const epoch = ++historyEpoch;
  try {
    const data = offset ? await ask('history-page',{offset}) : await ask('history');
    if (epoch !== historyEpoch) return;
    if (!Array.isArray(data?.records)) throw new Error('记录格式无效');
    const total = Number.isSafeInteger(data.total) ? data.total : data.records.length;
    if (offset && !data.records.length) { await fetchHistory(Math.max(0,offset-HISTORY_PAGE)); return; }
    historyOffset = offset;
    renderHistory(data.records);
    by('history-pages').hidden = total <= HISTORY_PAGE;
    by('history-prev').disabled = offset === 0;
    by('history-next').disabled = offset+data.records.length >= total;
    by('history-status').textContent = total ? '共 '+total+' 条，显示第 '+(offset+1)+'–'+(offset+data.records.length)+' 条（最新在前）' : '暂无历史记录';
  } catch (error) {
    if (epoch === historyEpoch) by('history-status').textContent = '无法读取历史：'+error.message;
  }
}
async function run(kind, chosenPrompt = prompt()) {
  if (busy || !val('account') || !val('key') || !selections.length) return;
  if (kind === 'pelican' && !chosenPrompt?.trim()) return;
  const models = [...selections];
  const targeting = {account_id:val('account'),key_id:val('key')};
  if (accountNames.has(targeting.account_id)) targeting.account_name = accountNames.get(targeting.account_id);
  if (keyNames.has(targeting.key_id)) targeting.key_name = keyNames.get(targeting.key_id);
  if (kind === 'pelican') lastPrompt = chosenPrompt;
  busy = true; updateButtons();
  let completed = 0, failed = false;
  try {
    for (const [index,model] of models.entries()) {
      const input = {...targeting,model,job_id:newJobId(),...(kind === 'pelican' ? {prompt:chosenPrompt} : {})};
      const tab = document.createElement('button'); tab.type = 'button';
      const card = {tab,kind,input};
      updateRow(card,'running');
      tab.addEventListener('click', () => showCard(card));
      cards.push(card); by('result-tabs').append(tab); showCard(card);
      if (cards.length > 30) cards.shift().tab.remove();
      refreshHistory();
      const progress = text => status(`${index+1} / ${models.length} · ${model} · ${text}`);
      progress('正在测试');
      try {
        card.data = kind === 'pelican' ? await runPelican(input,progress) : await ask(kind,input);
        const incomplete = kind === 'fingerprint' && (card.data.sample_errors?.length || Number(card.data.valid_samples) < 3);
        updateRow(card,incomplete?'partial':'complete');
        if (activeCard === card) showCard(card);
        if (incomplete) {
          status('检测未取得完整样本。已停止本批次，剩余模型未发送请求。',true);
          failed = true; break;
        }
        completed++;
      } catch (error) {
        card.data = null; card.error = error.message || '测试失败';
        updateRow(card,'failed');
        if (activeCard === card) showCard(card);
        status(`${model}：${card.error}（剩余模型未发送请求）`,true);
        failed = true; break;
      } finally {
        void fetchHistory(0);
      }
    }
    if (!failed) status(`测试完成（${completed} / ${models.length}）。`);
  } finally { busy = false; updateButtons(); }
}
let replayNumber = 0;
function showPreview() {
  if (!currentPreview?.url) return;
  const preview = by('preview');
  preview.hidden = false;
  preview.src = currentPreview.url + '#preview-' + (++replayNumber);
}
async function start() {
  by('prompt').value = DEFAULT_PROMPT;
  by('history-refresh').addEventListener('click', () => void fetchHistory());
  by('history-prev').addEventListener('click', () => void fetchHistory(Math.max(0,historyOffset-HISTORY_PAGE)));
  by('history-next').addEventListener('click', () => void fetchHistory(historyOffset+HISTORY_PAGE));
  void fetchHistory();
  by('prompt').addEventListener('input',updateButtons);
  by('model').addEventListener('keydown',event => { if (event.key === 'Enter') { event.preventDefault(); addModel(val('model')); } });
  by('add-model').addEventListener('click',() => addModel(val('model')));
  by('add-catalog').addEventListener('click',() => addModel(val('model-catalog')));
  by('account').addEventListener('change',updateButtons);
  by('key').addEventListener('change',() => { by('model').value = ''; selections.length = 0; renderSelections(); void catalog(); });
  by('pelican').addEventListener('click',() => void run('pelican'));
  by('fingerprint').addEventListener('click',() => void run('fingerprint'));
  by('reset').addEventListener('click',() => { by('prompt').value = DEFAULT_PROMPT; updateButtons(); });
  by('rerun').addEventListener('click',() => { if (lastPrompt !== null) { by('prompt').value = lastPrompt; void run('pelican',lastPrompt); } });
  by('replay').addEventListener('click',showPreview);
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
  by('download').hidden = window.top !== window.self;
  by('preview').addEventListener('error',() => {
    if (currentPreview?.hasSvg) by('preview-warning').textContent = '无法预览生成的 SVG。原始 HTML 仍可查看和复制。';
  });
  by('download').addEventListener('click',() => {
    const html = unpack(by('source').textContent);
    const url = URL.createObjectURL(new Blob([html], {type:'text/html;charset=utf-8'}));
    const anchor = document.createElement('a'); anchor.href = url; anchor.download = 'pelican-result.html'; anchor.click();
    setTimeout(() => URL.revokeObjectURL(url),30000);
  });
  updateButtons();
  try {
    const opts = await ask('accounts');
    for (const a of opts.accounts ?? []) if (a.enabled !== false) {
      if (typeof a.name === 'string' && a.name) accountNames.set(a.id,a.name);
      option(by('account'),a.name + (a.provider ? ' · '+a.provider : ''),a.id);
    }
    for (const k of opts.keys ?? []) {
      if (typeof k.name === 'string' && k.name) keyNames.set(k.id,k.name);
      option(by('key'),k.name,k.id);
    }
    if (!val('account') || !val('key')) status('没有找到启用的账号或可用的测试 Key。',true);
    await catalog();
  } catch (error) { status(error.message,true); }
  updateButtons();
}
void start();
