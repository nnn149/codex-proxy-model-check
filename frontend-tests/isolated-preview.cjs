// Real browser test against the authenticated official Docker preview URL.
// Receives ephemeral synthetic test session cookies only over stdin.
'use strict';
const assert=require('node:assert/strict');
const fs=require('node:fs'), os=require('node:os'), path=require('node:path');
const {spawn,spawnSync}=require('node:child_process');
const {once}=require('node:events');
const pause=ms=>new Promise(r=>setTimeout(r,ms));
async function main(){
  const input=JSON.parse(fs.readFileSync(0,'utf8'));
  const chrome=process.env.CHROME_BIN || ['google-chrome','chromium','chromium-browser'].find(bin=>spawnSync('which',[bin],{stdio:'ignore'}).status===0);
  assert(chrome,'Chrome required for full HTML sandbox verification');
  assert(typeof WebSocket==='function','Node 22+ WebSocket required');
  const profile=fs.mkdtempSync(path.join(os.tmpdir(),'cpr-preview-chrome-'));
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
    await devtools('Network.enable');
    for(const c of input.cookies||[]){
      const r=await devtools('Network.setCookie',{name:c.name,value:c.value,url:input.url,path:c.path||'/',secure:!!c.secure,httpOnly:!!c.httpOnly});
      assert(r.success,'Synthetic session cookie rejected');
    }
    await devtools('Page.enable');
    await devtools('Runtime.enable');
    const nav=await devtools('Page.navigate',{url:input.url});
    assert(!nav.errorText,nav.errorText);
    let state;
    for(let i=0;i<100;i++){
      await pause(100);
      try {
        const r=await devtools('Runtime.evaluate',{expression:"({origin:window.origin,leg:document.getElementById('leg')?.getAttribute('transform'),cookie:document.body?.dataset.cookie,storage:document.body?.dataset.storage,network:document.body?.dataset.network,bridge:typeof window.codexProxyPlugin})",returnByValue:true});
        state=r.result.value;
        if(state?.leg==='rotate(34)'&&state?.network) break;
      } catch{}
    }
    assert.deepEqual(state,{origin:'null',leg:'rotate(34)',cookie:'blocked',storage:'blocked',network:'blocked',bridge:'undefined'});
    console.log('Real Chrome: full page JS animated a leg; preview origin opaque; cookie, storage, fetch and admin bridge inaccessible.');
  } finally {
    if(ws) ws.close();
    proc.kill();
    await Promise.race([once(proc,'exit'),pause(1000)]).catch(()=>{});
    try{fs.rmSync(profile,{recursive:true,force:true});}catch{}
  }
}
main().catch(e=>{console.error(e);process.exitCode=1;});
