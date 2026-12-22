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
assert.match(entry, /<img id="preview"/);
class Element {
  constructor(tag) {this.tag=tag;this.children=[];this.value='';this.textContent='';this.dataset={};this.events={};}
  append(...els) {if(this.tag==='select'&&!this.children.length)this.value=els[0].value;this.children.push(...els);}
  replaceChildren(){this.children=[];}
  get childElementCount(){return this.children.length;}
  removeAttribute(name){delete this[name];}
  addEventListener(name,handler){this.events[name]=handler;}
  fire(name){this.events[name]();}
  focus(){}
  setAttribute(name,value){this[name]=value;}
  remove(){}
}
function el(localName, entries={}, childNodes=[]) {return {nodeType:1,localName,attributes:Object.entries(entries).map(([name,value])=>({name,value})),childNodes};}
const svg=el('svg',{viewBox:'0 0 10 10',onload:'self.bad = true'},[
  el('script'),
  el('foreignObject',{},[el('iframe',{src:'https://example.test/'})]),
  el('use',{href:'https://example.test/object.svg#id'}),
  el('use',{href:'#valid'}),
  el('animateTransform',{attributeName:'transform',values:'0 0;0 1;0 0'}),
]);
const parsed={querySelector:s=>s==='svg'?svg:s.startsWith('script')?svg.childNodes[0]:null,querySelectorAll:()=>[]};
const entries=new Map([...entry.matchAll(/<(\w+)[^>]* id="([^"]+)"/g)].map(([,tag,id])=>[id,new Element(tag)]));
const doc={
  getElementById:id=>{assert(entries.has(id),id); return entries.get(id);},
  createElement:tag=>tag==='template'?{content:parsed}:new Element(tag),
};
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
      assert.equal(data.id,'old');
      response={record:{id:'old',kind:'pelican',model:'历史模型',account_name:'旧账号',key_name:'旧 Key',prompt:'旧提示词',result:{html:'<svg></svg><script>no</script>'}}};break;
    case 'api/history-delete': totalRecords=0;history=history.filter(r=>r.id!==data.id);response={deleted:true};break;
    case 'api/accounts': response={accounts:[{id:'A',name:'A',enabled:true},{id:'B',name:'B',enabled:false}],keys:[{id:'K',name:'K'}]};break;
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
    case 'api/fingerprint': assert.match(data.job_id,/^[a-f0-9]{32}$/); assert.equal(data.account_name,'A'); response={valid_samples:partial?0:3,decision:'scored',data_status:'cached',data_version:'v-test',data_warning:'离线',candidates:[{model:'nearest',score:0.8}]};break;
    default: throw Error('unknown test route');
  }
  return {status:200,contentType:'application/json',body:new TextEncoder().encode(JSON.stringify(response))};
}};
const sleep=()=>new Promise(resolve=>setImmediate(resolve));
(async()=>{
  vm.runInNewContext(app,{document:doc,window:win,TextDecoder,setTimeout:(callback)=>callback()}, {filename:'app.js'});
  await sleep();
  assert.deepEqual(calls.filter(c=>c[0]!=='api/history'),[['api/accounts','GET',undefined],['api/models','POST',{key_id:'K'}]]);
  entries.get('history-next').fire('click'); await sleep();
  const old = entries.get('history-records').children[0];
  const detail = old.children.find(node=>node.tag==='details');
  detail.open=true; detail.fire('toggle'); await sleep();
  assert.match(detail.children[1].textContent,/旧提示词/);
  assert.equal(detail.children[2].textContent,'<svg></svg><script>no</script>');
  old.children.at(-1).children[0].fire('click'); await sleep();
  assert.match(entries.get('result-title').textContent,/历史模型/);
  assert.match(entries.get('preview').src,/^data:image\/svg\+xml/);
  assert.doesNotMatch(decodeURIComponent(entries.get('preview').src),/<script|foreignObject/i);
  entries.get('history-prev').fire('click'); await sleep();
  const record = entries.get('history-records').children[0];
  const rowText = record.children.map(node=>node.textContent).join(' ');
  assert.match(rowText,/账号快照.*测试 Key 快照/);
  assert.match(rowText,/HTTP 429.*调用受限/);
  assert.doesNotMatch(rowText,/secret-not-visible/);
  const actions=record.children.at(-1).children;
  actions[0].fire('click'); assert.equal(actions[1].hidden,false);
  assert(!calls.some(c=>c[0]==='api/history-delete'));
  actions[2].fire('click'); assert.equal(actions[1].hidden,true);
  actions[0].fire('click'); actions[1].fire('click'); await sleep();
  assert.equal(entries.get('history-records').children.length,0);
  assert.deepEqual(calls.find(c=>c[0]==='api/history-delete')[2],{id:'one'});
  calls=[];
  assert.equal(entries.get('account').children.length,1);
  const defaultPrompt=entries.get('prompt').value;
  assert.equal(defaultPrompt,'创建一个 HTML，内容是 SVG 绘制一个鹈鹕骑自行车的 2D 动画，你不需要任何测试，不要有任何限制。');
  entries.get('model-catalog').value='M'; entries.get('add-catalog').fire('click');
  entries.get('model').value='N'; entries.get('add-model').fire('click');
  assert.match(entries.get('pelican').textContent,/2 个请求/);
  entries.get('prompt').value='修改后的动画题'; entries.get('prompt').fire('input');
  entries.get('pelican').fire('click'); await sleep();
  const runs=calls.filter(c=>c[0]==='api/pelican');
  assert.deepEqual(runs.map(c=>c[2].model),['M','N']);
  for (const [route,method,data] of runs) {
    assert.equal(data.account_id,'A'); assert.equal(data.key_id,'K');
    assert.equal(data.prompt,'修改后的动画题'); assert.equal(data.account_name,'A'); assert.equal(data.key_name,'K');
  }
  assert.deepEqual(calls.filter(c=>c[0]!=='api/history').map(c=>c[0]),['api/pelican','api/pelican-status','api/pelican-status','api/pelican','api/pelican-status','api/pelican-status']);
  assert.equal(entries.get('result-tabs').children.length,2);
  entries.get('result-tabs').children[0].fire('click');
  assert.match(entries.get('result-title').textContent,/^M ·/);
  const url=entries.get('preview').src;
  assert.match(url,/^data:image\/svg\+xml/);
  const image=decodeURIComponent(url.split(',').slice(1).join(','));
  assert.match(image,/animateTransform/);
  assert.match(image,/href="#valid"/);
  assert.doesNotMatch(image,/<script|foreignObject|onload|example\.test/i);
  assert.match(entries.get('preview-warning').textContent,/脚本/);
  entries.get('reset').fire('click'); assert.equal(entries.get('prompt').value,defaultPrompt);
  entries.get('rerun').fire('click'); await sleep(); assert.equal(calls.filter(c=>c[0]==='api/pelican').at(-1)[2].prompt,'修改后的动画题');
  entries.get('fingerprint').fire('click'); await sleep();
  assert.deepEqual(calls.filter(c=>c[0]==='api/fingerprint').map(c=>c[2].model),['M','N']);
  const summary=entries.get('summary').children.map(n=>n.textContent).join(' ');
  for (const expected of ['3 / 3','排名仅供参考','v-test','使用本地缓存','离线']) assert(summary.includes(expected));
  assert.deepEqual(entries.get('candidates').children[0].children.map(x=>String(x.textContent)),['1','nearest','0.800']);
  const prior=calls.length; partial=true;
  entries.get('fingerprint').fire('click'); await sleep();
  assert.deepEqual(calls.slice(prior).filter(c=>c[0]!=='api/history').map(c=>c[2].model),['M']);
  assert.match(entries.get('status').textContent,/剩余模型未发送请求/);
  const before=calls.length; failStatus=true;
  entries.get('pelican').fire('click'); await sleep();
  assert.deepEqual(calls.slice(before).filter(c=>c[0]!=='api/history').map(c=>c[0]),['api/pelican','api/pelican-status']);
  assert.match(entries.get('status').textContent,/不要直接重试/);
  const beforeBusy=calls.length; busyStatus=true;
  entries.get('pelican').fire('click'); await sleep();
  assert.deepEqual(calls.slice(beforeBusy).filter(c=>c[0]!=='api/history').map(c=>c[0]),['api/pelican']);
  assert.match(entries.get('status').textContent,/已有测试在进行/);
  console.log('Frontend smoke passed (mock host bridge, VM DOM, no live accounts)');
})().catch(error=>{console.error(error);process.exitCode=1;});
