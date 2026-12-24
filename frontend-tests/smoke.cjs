'use strict';
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const { TextEncoder, TextDecoder } = require('node:util');
const root = path.resolve(__dirname,'../frontend');
const entry = fs.readFileSync(path.join(root,'index.html'),'utf8');
const app = fs.readFileSync(path.join(root,'app.js'),'utf8');
const css = fs.readFileSync(path.join(root,'app.css'),'utf8');
for (const token of ['--z-card-bg','--z-button-primary-bg','--z-table-row-stripe-bg','--z-input-bg']) assert(css.includes('var('+token),token);
assert.match(entry,/id="result-tabs"/); assert.doesNotMatch(entry,/class="hero"/);
assert.doesNotMatch(entry, /<(?:iframe|frame|object|embed|template)\b/i);
assert.doesNotMatch(entry, /<img id="preview"/);
class Element {
  constructor(tag) {this.tag=tag;this.children=[];this.value='';this.textContent='';this.dataset={};this.events={};}
  append(...els) {if(this.tag==='select'&&!this.children.length)this.value=els[0].value;this.children.push(...els);}
  replaceChildren(...children){this.children=children;}
  get childElementCount(){return this.children.length;}
  removeAttribute(name){delete this[name];}
  addEventListener(name,handler){this.events[name]=handler;}
  fire(name){this.events[name]();}
  focus(){}
  setAttribute(name,value){this[name]=value;}
  remove(){}
}
const entries=new Map([...entry.matchAll(/<(\w+)[^>]* id="([^"]+)"/g)].map(([,tag,id])=>[id,new Element(tag)]));
const doc={
  getElementById:id=>{assert(entries.has(id),id); return entries.get(id);},
  createElement:tag=>new Element(tag),
};
const opened=[], downloaded=[];
const links={preview_path:'/preview',download_path:'/download',origin:'https://example.test'};
let busyStatus=false;
let calls=[], jobStates=new Map(), failStatus=false, partial=false, counter=0;
let totalRecords=51;
let history=[{id:'one',created_at:1700000000,account_id:'A',account_name:'账号快照',key_id:'secret-not-visible',key_name:'测试 Key 快照',model:'已测模型',kind:'pelican',state:'failed',status:429,error:'调用受限'}];
const win={};
win.top=win.self=win;
win.crypto={getRandomValues(bytes){ bytes[0]=++counter;return bytes; }};
win.codexProxyPlugin={request:async req=>{
  const data = req.body ? JSON.parse(req.body) : undefined;
  calls.push([req.path,req.method,data]);
  let response;
  switch (req.path) {
    case 'api/history': response={records:history,total:totalRecords};break;
    case 'api/history-page':
      assert.equal(data.offset,50);
      response={total:51,records:[{id:'old',account_name:'旧账号',key_name:'旧 Key',model:'历史模型',kind:'pelican',state:'completed',result:{elapsed_ms:1}}]};break;
    case 'api/history-detail':
      if (data.id==='one') { response={record:history[0]};break; }
      assert.equal(data.id,'old');
      response={record:{id:'old',kind:'pelican',model:'历史模型',account_name:'旧账号',key_name:'旧 Key',prompt:'旧提示词',result:{html:'<svg></svg><script>no</script>'}},links};break;
    case 'api/history-delete': totalRecords=0;history=history.filter(r=>r.id!==data.id);response={deleted:true};break;
    case 'api/accounts': response={accounts:[{id:'A',name:'A',provider:'openai',enabled:true},{id:'B',name:'B',provider:'openai',enabled:true},{id:'disabled',name:'Disabled',enabled:false}],keys:[{id:'K',name:'K'}]};break;
    case 'api/models': response={models:[{id:'M'}]};break;
    case 'api/pelican': {
      if (busyStatus) return {status:409,contentType:'application/json',body:JSON.stringify({error:'已有测试在进行'})};
      assert.match(data.job_id,/^[a-f0-9]{32}$/); assert(!jobStates.has(data.job_id));
      jobStates.set(data.job_id,0); response={state:'queued'}; break;
    }
    case 'api/pelican-status':
      if(failStatus) throw Error('任务状态丢失');
      assert(jobStates.has(data.job_id));
      if(jobStates.get(data.job_id)===0){jobStates.set(data.job_id,1);response={state:'running'};}
      else response={state:'completed',result:{html:'<svg></svg><script></script>',reported_model:'actual',usage:{tokens:8}}};
      break;
    case 'api/fingerprint': assert.match(data.job_id,/^[a-f0-9]{32}$/); assert.equal(data.account_id,data.account_name); response={valid_samples:partial?0:3,decision:'scored',data_status:'cached',data_version:'v-test',data_warning:'离线',candidates:[{model:'nearest',score:0.8}]};break;
    default: throw Error('unknown test route');
  }
  return {status:200,contentType:'application/json',body:new TextEncoder().encode(JSON.stringify(response))};
}};
const sleep=()=>new Promise(resolve=>setImmediate(resolve));
(async()=>{
  vm.runInNewContext(app,{document:doc,window:win,TextDecoder,openFullPreview:async x=>opened.push(x),downloadFullHtml:async x=>downloaded.push(x),clearTimeout:()=>{},setTimeout:(callback)=>callback()}, {filename:'app.js'});
  await sleep();
  assert.deepEqual(calls.filter(c=>c[0]!=='api/history'),[['api/accounts','GET',undefined],['api/models','POST',{key_id:'K'}]]);
  entries.get('history-next').fire('click'); await sleep();
  entries.get('result-tabs').children[0].fire('click'); await sleep();
  assert.match(entries.get('result-title').textContent,/历史模型/);
  assert.match(entries.get('summary').children.map(node=>node.textContent).join(' '),/旧提示词/);
  assert.equal(entries.get('source').textContent,'<svg></svg><script>no</script>');
  entries.get('full-preview').fire('click'); entries.get('download').fire('click'); await sleep();
  assert.deepEqual(JSON.parse(JSON.stringify(opened)),[links]); assert.deepEqual(JSON.parse(JSON.stringify(downloaded)),[links]);
  entries.get('history-prev').fire('click'); await sleep();
  const record = entries.get('result-tabs').children[0];
  assert.match(record.children[0].textContent,/账号快照/);
  assert.match(record.children[0].children[0].textContent,/测试 Key 快照/);
  assert.doesNotMatch(JSON.stringify(record),/secret-not-visible/);
  record.fire('click'); await sleep();
  entries.get('history-delete').fire('click'); assert.equal(entries.get('history-confirm').hidden,false);
  assert(!calls.some(c=>c[0]==='api/history-delete'));
  entries.get('history-cancel').fire('click'); assert.equal(entries.get('history-confirm').hidden,true);
  entries.get('history-delete').fire('click'); entries.get('history-confirm').fire('click'); await sleep();
  assert.equal(entries.get('result-tabs').children.length,0);
  assert.deepEqual(calls.find(c=>c[0]==='api/history-delete')[2],{id:'one'});
  calls=[];
  assert.equal(entries.get('account-list').children.length,2);
  assert.equal(entries.get('pelican').disabled,true);
  const defaultPrompt=entries.get('prompt').value;
  assert.equal(defaultPrompt,'创建一个 HTML，内容是 SVG 绘制一个鹈鹕骑自行车的 2D 动画，你不需要任何测试，不要有任何限制。');
  // Search does not discard previously selected accounts; disabled accounts never appear.
  const select = i => {const box=entries.get('account-list').children[i].children[0];box.checked=true;box.fire('change');};
  select(0);
  entries.get('account-search').value='B'; entries.get('account-search').fire('input');
  assert.equal(entries.get('account-list').children.length,1);
  select(0);
  entries.get('account-search').value=''; entries.get('account-search').fire('input');
  assert(entries.get('account-list').children.every(row=>row.children[0].checked));
  entries.get('model-catalog').value='M'; entries.get('model-catalog').fire('change');
  entries.get('model').value='N'; entries.get('model').fire('input');
  assert.equal(entries.get('model-catalog').value,'');
  assert.equal(entries.get('selected-model').textContent,'N');
  entries.get('model-catalog').value='M'; entries.get('model-catalog').fire('change');
  assert.equal(entries.get('model').value,'');
  assert.match(entries.get('pelican').textContent,/2 个请求/);
  entries.get('prompt').value='修改后的动画题'; entries.get('prompt').fire('input');
  entries.get('pelican').fire('click'); await sleep();
  const runs=calls.filter(c=>c[0]==='api/pelican');
  assert.deepEqual(runs.map(c=>c[2].model),['M','M']);
  assert.deepEqual(runs.map(c=>c[2].account_id),['A','B']);
  assert.equal(new Set(runs.map(c=>c[2].job_id)).size,2);
  for (const [route,method,data] of runs) {
    assert.equal(data.key_id,'K');
    assert.equal(data.prompt,'修改后的动画题'); assert.equal(data.account_id,data.account_name); assert.equal(data.key_name,'K');
  }
  assert.deepEqual(calls.filter(c=>c[0]!=='api/history').map(c=>c[0]),['api/pelican','api/pelican-status','api/pelican-status','api/pelican','api/pelican-status','api/pelican-status']);
  assert.equal(entries.get('result-tabs').children.length,2);
  entries.get('result-tabs').children[0].fire('click');
  assert.match(entries.get('result-title').textContent,/^B · M ·/);
  assert.equal(entries.get('source').textContent,'<svg></svg><script></script>');
  assert.equal(entries.get('full-preview').disabled,true);
  entries.get('reset').fire('click'); assert.equal(entries.get('prompt').value,defaultPrompt);
  entries.get('rerun').fire('click'); await sleep(); assert.equal(calls.filter(c=>c[0]==='api/pelican').at(-1)[2].prompt,'修改后的动画题');
  entries.get('fingerprint').fire('click'); await sleep();
  assert.deepEqual(calls.filter(c=>c[0]==='api/fingerprint').map(c=>c[2].account_id),['A','B']);
  const summary=entries.get('summary').children.map(n=>n.textContent).join(' ');
  for (const expected of ['3 / 3','排名仅供参考','v-test','使用本地缓存','离线']) assert(summary.includes(expected));
  assert.deepEqual(entries.get('candidates').children[0].children.map(x=>String(x.textContent)),['1','nearest','0.800']);
  const prior=calls.length; partial=true;
  entries.get('fingerprint').fire('click'); await sleep();
  assert.deepEqual(calls.slice(prior).filter(c=>c[0]!=='api/history').map(c=>c[2].account_id),['A']);
  assert.match(entries.get('status').textContent,/剩余账号未发送请求/);
  const before=calls.length; failStatus=true;
  entries.get('pelican').fire('click'); await sleep();
  assert.deepEqual(calls.slice(before).filter(c=>c[0]!=='api/history').map(c=>c[0]),['api/pelican','api/pelican-status']);
  assert.match(entries.get('status').textContent,/不要直接重试/);
  const beforeBusy=calls.length; busyStatus=true;
  entries.get('pelican').fire('click'); await sleep();
  assert.deepEqual(calls.slice(beforeBusy).filter(c=>c[0]!=='api/history').map(c=>c[0]),['api/pelican']);
  assert.match(entries.get('status').textContent,/已有测试在进行/);
  entries.get('clear-accounts').fire('click');
  assert.equal(entries.get('pelican').disabled,true);
  assert(entries.get('account-list').children.every(row=>!row.children[0].checked));
  entries.get('select-visible').fire('click');
  assert(entries.get('account-list').children.every(row=>row.children[0].checked));
  assert.equal(entries.get('fingerprint').disabled,false);
  console.log('Frontend smoke passed (mock host bridge, VM DOM, no live accounts)');
})().catch(error=>{console.error(error);process.exitCode=1;});
