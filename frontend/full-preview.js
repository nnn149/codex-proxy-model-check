'use strict';
// Host iframe sandbox forbids nested frames, popups and download attributes.
// The only host-sanctioned opener is openExternal (HTTPS + user confirmation).
// For private HTTP deployments, use the same authenticated URL manually.
function fullHtmlUrl(links, download) {
  const key = download ? 'download_path' : 'preview_path';
  const path = links?.[key];
  const endpoint = download ? 'html-download' : 'html-preview';
  if (typeof path !== 'string' || !path.startsWith('/') || path.startsWith('//') || /[\\#]/.test(path)) {
    throw new Error('无法取得独立 HTML 地址，请刷新评测详情');
  }
  const parentOrigin = window.location?.ancestorOrigins?.[0];
  const origin = (parentOrigin && parentOrigin !== 'null') ? parentOrigin : links?.origin;
  if (!origin) throw new Error('宿主未提供访问地址，请刷新插件页面');
  const base = new URL(origin);
  if (!['https:','http:'].includes(base.protocol) || base.username || base.password || base.pathname !== '/' || base.search || base.hash) {
    throw new Error('宿主地址无效');
  }
  const url = new URL(path,base);
  if (url.origin !== base.origin || !url.pathname.includes('/api/admin/plugins/extensions/') ||
      !url.pathname.endsWith('/api/api/'+endpoint) || !/^[0-9a-f]{32}$/.test(url.searchParams.get('id')||'') ||
      [...url.searchParams].length !== 1) {
    throw new Error('HTML 预览地址无效');
  }
  return url;
}
function showFullHtmlLink(url, download, reason) {
  // No HTML from the model is ever inserted. Only an authenticated URL is shown.
  document.getElementById('full-html-link-panel')?.remove();
  const panel=document.createElement('section');
  panel.id='full-html-link-panel'; panel.className='panel full-html-link-panel';
  panel.setAttribute('role','dialog'); panel.setAttribute('aria-label',download?'下载 HTML':'打开完整 HTML');
  const title=document.createElement('h3'); title.textContent=download?'下载 HTML 文件':'在新标签页打开完整 HTML';
  const note=document.createElement('p');
  note.textContent=(reason ? reason+'。' : '')+'复制下面的地址，在当前已登录的浏览器新标签页地址栏粘贴并回车。'+(download?'浏览器将下载原始 HTML，请谨慎打开。':'页面会在隔离环境中播放完整动画。');
  const input=document.createElement('input');
  input.readOnly=true; input.value=url.href; input.setAttribute('aria-label','HTML 地址');
  const controls=document.createElement('div'); controls.className='actions';
  const copy=document.createElement('button'); copy.type='button'; copy.className='secondary'; copy.textContent='复制地址';
  copy.addEventListener('click',async()=>{
    try { await navigator.clipboard.writeText(input.value); copy.textContent='已复制'; }
    catch { input.focus(); input.select(); try { if(document.execCommand('copy')) copy.textContent='已复制'; } catch {} }
  });
  const close=document.createElement('button'); close.type='button'; close.className='secondary'; close.textContent='关闭'; close.addEventListener('click',()=>panel.remove());
  controls.append(copy,close); panel.append(title,note,input,controls);
  document.body.append(panel); panel.scrollIntoView?.({block:'end',behavior:'smooth'}); input.focus(); input.select();
}
async function navigateFullHtml(links, download) {
  const url=fullHtmlUrl(links,download);
  if (url.protocol==='https:' && typeof window.codexProxyPlugin?.openExternal==='function') {
    try { await window.codexProxyPlugin.openExternal(url.href); return; }
    catch { showFullHtmlLink(url,download,'宿主没有直接打开该链接'); return; }
  }
  showFullHtmlLink(url,download,'当前宿主管理页仅允许直接打开 HTTPS 地址');
}
async function openFullPreview(links) { return navigateFullHtml(links,false); }
async function downloadFullHtml(links) { return navigateFullHtml(links,true); }
