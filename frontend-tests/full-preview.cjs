'use strict';
const fs=require('node:fs'),vm=require('node:vm'),assert=require('node:assert/strict');
const code=fs.readFileSync(require('node:path').join(__dirname,'../frontend/full-preview.js'),'utf8');
const id='a'.repeat(32),prefix='/api/admin/plugins/extensions/instance/sha/1/api/api/';
const urls={preview_path:prefix+'html-preview?id='+id,download_path:prefix+'html-download?id='+id,origin:'https://example.test'};
let opened=[],panel=null;
const node=tag=>({tag,children:[],append(...children){this.children.push(...children);},setAttribute(){},focus(){},select(){},addEventListener(){},remove(){panel=null;},scrollIntoView(){}});
const win={location:{ancestorOrigins:[]},codexProxyPlugin:{openExternal:async url=>{opened.push(url);}}};
const document={body:{append:n=>{panel=n;}},createElement:node,getElementById:()=>panel};
const context=vm.createContext({window:win,URL,document,navigator:{clipboard:{writeText:async()=>{}}}});
vm.runInContext(code,context);
(async()=>{
  await context.openFullPreview(urls); await context.downloadFullHtml(urls);
  assert.deepEqual(opened,['https://example.test'+urls.preview_path,'https://example.test'+urls.download_path]);
  win.location.ancestorOrigins=['https://actual.test'];
  assert.equal(context.fullHtmlUrl(urls,false).origin,'https://actual.test');
  win.location.ancestorOrigins=[];
  for(const path of ['//evil.test/'+id,'https://evil.test/'+id,'/api/unsafe?id='+id,prefix+'html-preview?id='+id+'&x=1',prefix+'html-preview?id=../secret']){
    assert.throws(()=>context.fullHtmlUrl({...urls,preview_path:path},false));
  }
  await context.openFullPreview({...urls,origin:'http://127.0.0.1:8080'});
  assert(panel); assert.equal(opened.length,2); assert.equal(panel.children[2].value,'http://127.0.0.1:8080'+urls.preview_path);
  console.log('Full HTML link tests passed: HTTPS host bridge, HTTP copy fallback, path validation.');
})().catch(e=>{console.error(e);process.exitCode=1;});
