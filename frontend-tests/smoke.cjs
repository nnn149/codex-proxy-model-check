'use strict';
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const { TextEncoder, TextDecoder } = require('node:util');
const root = path.resolve(__dirname,'../frontend');
const entry = fs.readFileSync(path.join(root,'index.html'),'utf8');
const app = fs.readFileSync(path.join(root,'app.js'),'utf8');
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
let calls=[];
const win={};
win.top=win.self=win;
win.codexProxyPlugin={request:async req=>{
  const data = req.body ? JSON.parse(req.body) : undefined;
  calls.push([req.path,req.method,data]);
  let response;
  switch (req.path) {
    case 'api/accounts': response={accounts:[{id:'A',name:'A',enabled:true},{id:'B',name:'B',enabled:false}],keys:[{id:'K',name:'K'}]};break;
    case 'api/models': response={models:[{id:'M'}]};break;
    case 'api/pelican': response={html:'<svg></svg><script></script>',reported_model:'actual',usage:{tokens:8}};break;
    case 'api/fingerprint': response={valid_samples:3,decision:'scored',data_status:'cached',data_version:'v-test',data_warning:'离线',sample_errors:['一个样本有提示'],candidates:[{model:'nearest',score:0.8}]};break;
    default: throw Error('unknown test route');
  }
  return {status:200,contentType:'application/json',body:new TextEncoder().encode(JSON.stringify(response))};
}};
const sleep=()=>new Promise(resolve=>setImmediate(resolve));
(async()=>{
  vm.runInNewContext(app,{document:doc,window:win,TextDecoder}, {filename:'app.js'});
  await sleep();
  assert.deepEqual(calls,[['api/accounts','GET',undefined],['api/models','POST',{key_id:'K'}]]);
  assert.equal(entries.get('account').children.length,1);
  const defaultPrompt=entries.get('prompt').value;
  assert.equal(defaultPrompt,'创建一个 HTML，内容是 SVG 绘制一个鹈鹕骑自行车的 2D 动画，你不需要任何测试，不要有任何限制。');
  entries.get('model').value='M'; entries.get('model').fire('input');
  entries.get('prompt').value='修改后的动画题'; entries.get('prompt').fire('input');
  entries.get('pelican').fire('click'); await sleep();
  assert.deepEqual(calls.at(-1),['api/pelican','POST',{account_id:'A',key_id:'K',model:'M',prompt:'修改后的动画题'}]);
  const url=entries.get('preview').src;
  assert.match(url,/^data:image\/svg\+xml/);
  const image=decodeURIComponent(url.split(',').slice(1).join(','));
  assert.match(image,/animateTransform/);
  assert.match(image,/href="#valid"/);
  assert.doesNotMatch(image,/<script|foreignObject|onload|example\.test/i);
  assert.match(entries.get('preview-warning').textContent,/脚本/);
  entries.get('reset').fire('click'); assert.equal(entries.get('prompt').value,defaultPrompt);
  entries.get('rerun').fire('click'); await sleep(); assert.equal(calls.at(-1)[2].prompt,'修改后的动画题');
  entries.get('fingerprint').fire('click'); await sleep();
  assert.deepEqual(calls.at(-1),['api/fingerprint','POST',{account_id:'A',key_id:'K',model:'M'}]);
  const summary=entries.get('summary').children.map(n=>n.textContent).join(' ');
  for (const expected of ['3 / 3','排名仅供参考','v-test','使用本地缓存','离线','一个样本有提示']) assert(summary.includes(expected));
  assert.equal(entries.get('candidates').children[0].textContent,'nearest · 0.8');
  console.log('Frontend smoke passed (mock host bridge, VM DOM, no live accounts)');
})().catch(error=>{console.error(error);process.exitCode=1;});
