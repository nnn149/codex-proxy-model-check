// Real browser test against the local mock management bridge; no model calls.
'use strict';
const assert=require('node:assert/strict');
const fs=require('node:fs'), os=require('node:os'), path=require('node:path');
const {spawn,spawnSync}=require('node:child_process');
const {once}=require('node:events');
const pause=ms=>new Promise(r=>setTimeout(r,ms));
async function main(){
  const chrome=process.env.CHROME_BIN || ['google-chrome','chromium','chromium-browser'].find(bin=>spawnSync('which',[bin],{stdio:'ignore'}).status===0);
  assert(chrome,'Chrome required for account batch test');
  assert(typeof WebSocket==='function','Node 22+ WebSocket required');
  const profile=fs.mkdtempSync(path.join(os.tmpdir(),'cpr-account-chrome-'));
  const proc=spawn(chrome,['--headless','--no-sandbox','--disable-dev-shm-usage','--remote-debugging-port=0','--user-data-dir='+profile,'about:blank'],{stdio:['ignore','ignore','pipe']});
  let startupLog=''; proc.stderr.on('data',chunk=>{startupLog=(startupLog+chunk.toString()).slice(-4000);});
  let ws,devtools;
  try{
    const file=path.join(profile,'DevToolsActivePort');
    for(let i=0;i<300&&!fs.existsSync(file)&&proc.exitCode===null;i++) await pause(100);
    assert(fs.existsSync(file),'Chrome DevTools failed to initialize: '+startupLog);
    const port=fs.readFileSync(file,'utf8').split('\n')[0];
    const list=await (await fetch('http://127.0.0.1:'+port+'/json/list')).json();
    ws=new WebSocket(list.find(t=>t.type==='page').webSocketDebuggerUrl);
    await once(ws,'open');
    let seq=0; const pending=new Map();
    ws.addEventListener('message',event=>{
      const msg=JSON.parse(event.data);
      if(!msg.id) return; const slot=pending.get(msg.id); if(!slot) return;
      pending.delete(msg.id); if(msg.error) slot.reject(new Error(msg.error.message)); else slot.resolve(msg.result);
    });
    devtools=(method,params={})=>new Promise((resolve,reject)=>{
      const id=++seq;
      const timeout=setTimeout(()=>{pending.delete(id);reject(new Error('DevTools call timed out: '+method));},10000);
      pending.set(id,{resolve:v=>{clearTimeout(timeout);resolve(v);},reject:e=>{clearTimeout(timeout);reject(e);}});
      ws.send(JSON.stringify({id,method,params}));
    });
    await devtools('Page.enable');
    await devtools('Runtime.enable');
    const url = process.argv[2] || 'http://127.0.0.1:8876/';
    const nav = await devtools('Page.navigate',{url});
    assert(!nav.errorText,nav.errorText);
    async function evaluate(expression) {
      const result=await devtools('Runtime.evaluate',{expression,returnByValue:true,awaitPromise:true});
      assert(!result.exceptionDetails,JSON.stringify(result.exceptionDetails));
      return result.result.value;
    }
    async function until(expression) {
      for(let i=0;i<100;i++){if(await evaluate(expression)) return; await pause(100);}
      throw Error('Browser condition timed out: '+expression);
    }
    await until("document.querySelectorAll('#account-list input').length===2 && document.querySelector('#model-catalog').options.length===3");
    assert.equal(await evaluate("document.querySelector('#pelican').disabled"),true);
    await evaluate(`(() => {
      document.querySelector('#account-list input').click();
      const search=document.querySelector('#account-search');
      search.value='B';search.dispatchEvent(new Event('input'));
      document.querySelector('#account-list input').click();
      search.value='';search.dispatchEvent(new Event('input'));
      const model=document.querySelector('#model-catalog');
      model.value='mock-model';model.dispatchEvent(new Event('change'));
    })()`);
    assert.equal(await evaluate("document.querySelectorAll('#account-list input:checked').length"),2);
    assert.equal(await evaluate("document.querySelector('#pelican').disabled"),false);
    await evaluate("document.querySelector('#fingerprint').click()");
    await until("document.querySelector('#status').textContent.includes('2 / 2')");
    const runs=await evaluate("window.mockCalls.filter(c=>c.path==='api/fingerprint').map(c=>[c.params.account_id,c.params.model,c.params.key_id,c.params.job_id])");
    assert.deepEqual(runs.map(x=>x.slice(0,3)),[['mock-a','mock-model','test-key'],['mock-b','mock-model','test-key']]);
    assert.notEqual(runs[0][3],runs[1][3]);
    assert.equal(await evaluate("document.querySelectorAll('#result-tabs button').length"),2);
    assert.match(await evaluate("document.querySelector('#result-tabs button .row-account').textContent"),/模拟账号 B/);
    await devtools('Emulation.setDeviceMetricsOverride',{width:360,height:800,deviceScaleFactor:1,mobile:false});
    assert.equal(await evaluate("document.documentElement.scrollWidth <= innerWidth"),true);
    await evaluate("document.querySelector('#clear-accounts').click()");
    assert.equal(await evaluate("document.querySelector('#fingerprint').disabled"),true);
    console.log('Real Chrome: account checkboxes, search persistence, single model and two exact-account calls; mobile layout passed.');
  } finally {
    if(ws) ws.close();
    proc.kill();
    await Promise.race([once(proc,'exit'),pause(1000)]).catch(()=>{});
    try{fs.rmSync(profile,{recursive:true,force:true});}catch{}
  }
}
main().catch(e=>{console.error(e);process.exitCode=1;});
