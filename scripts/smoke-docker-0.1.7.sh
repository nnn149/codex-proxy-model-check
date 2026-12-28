#!/usr/bin/env bash
# Local isolated integration test, with empty database and synthetic IDs only.
set -euo pipefail
package="$(realpath "$1")"
work="$(mktemp -d)"
prefix="cpr-model-check-smoke-$$"
cleanup() {
  docker logs "$prefix-gateway" > "$work/gateway.log" 2>&1 || :
  if [ "${passed:-0}" != 1 ]; then tail -80 "$work/gateway.log" >&2; fi
  docker rm -f -v "$prefix-gateway" "$prefix-redis" "$prefix-postgres" >/dev/null 2>&1 || :
  docker network rm "$prefix" >/dev/null 2>&1 || :
  docker volume rm "$prefix-data" >/dev/null 2>&1 || :
  rm -rf "$work"
}
trap cleanup EXIT
curl -fsSL https://raw.githubusercontent.com/zyycn/codex-proxy-rs/v3.70.0/deploy/config.example.yaml -o "$work/config.example.yaml"
sed -e "s/\&postgres_password ''/\&postgres_password 'smoke-db-only-9q21p6'/" \
    -e "s/\&redis_password ''/\&redis_password 'smoke-cache-only-v8p2s'/" \
    -e "s/default_password: ''/default_password: 'smoke-admin-only-8k3p2'/" \
    "$work/config.example.yaml" > "$work/config.yaml"
chmod 644 "$work/config.yaml"
docker network create "$prefix" >/dev/null
docker run -d --name "$prefix-postgres" --network "$prefix" --network-alias postgres \
  -e POSTGRES_USER=codex_proxy -e POSTGRES_DB=codex_proxy -e POSTGRES_PASSWORD=smoke-db-only-9q21p6 \
  postgres:18-bookworm@sha256:194e55feb2597b1465dbee81cc9fd8d204566cd2eb42c8d22fd6c931a38781b1 >/dev/null
docker run -d --name "$prefix-redis" --network "$prefix" --network-alias redis \
  redis:8-alpine@sha256:7958cfbb9d152f87dadfbc89f1b0b15938f0b81ff8982feb327476f4911935c3 \
  redis-server --save '' --appendonly no --requirepass smoke-cache-only-v8p2s >/dev/null
for i in {1..90}; do
  docker exec "$prefix-postgres" pg_isready -h 127.0.0.1 -U codex_proxy -d codex_proxy >/dev/null 2>&1 && break
  sleep 1
done
docker volume create "$prefix-data" >/dev/null
cat > "$work/start-gateway.sh" <<'SH'
#!/usr/bin/env bash
set -euo pipefail
prefix="$1"
work="$2"
docker run -d --name "$prefix-gateway" --network "$prefix" --publish 127.0.0.1::8080 \
  --mount "type=bind,source=$work/config.yaml,target=/app/deploy/config.yaml,readonly" \
  --volume "$prefix-data:/app/.runtime/data" \
  -e CPR_DATABASE_URL=postgres://codex_proxy@postgres:5432/codex_proxy \
  -e CPR_REDIS_URL=redis://redis:6379/ -e CPR_SERVER_HOST=0.0.0.0 -e CPR_SERVER_PORT=8080 \
  -e CPR_WEB_DIST_DIR=/app/web/dist \
  ghcr.io/zyycn/codex-proxy-rs@sha256:699779ef373ff50fc0ed3675155545b9f705355a59cfec4db23961385db65c8d >/dev/null
SH
bash "$work/start-gateway.sh" "$prefix" "$work"
base="http://$(docker port "$prefix-gateway" 8080/tcp | head -1)"
for i in {1..90}; do
  curl -fsS "$base/healthz" >/dev/null 2>&1 && break
  sleep 1
done
python3 - "$base" "$package" "$prefix" "$work" <<'PY'
import hashlib, http.cookiejar, io, json, pathlib, subprocess, sys, tarfile, time, urllib.error, urllib.request
base, package, scope, work=sys.argv[1:5]
container=scope+"-gateway"
blob=pathlib.Path(package).read_bytes()
sha=hashlib.sha256(blob).hexdigest()
with tarfile.open(fileobj=io.BytesIO(blob),mode='r:gz') as archive:
    manifest=json.load(archive.extractfile('plugin.json'))
assert manifest['version']=='0.1.7'
assert manifest['package']['protocolVersion']==9,manifest['package']
assert manifest['engines']['codex-proxy-rs']=='>=3.70.0, <4.0.0'

opener=urllib.request.build_opener(urllib.request.ProxyHandler({}), urllib.request.HTTPCookieProcessor(http.cookiejar.CookieJar()))
def get(path, data=None, kind=None, allowed_error=None):
    headers={"Origin":base}
    if kind: headers["Content-Type"]=kind
    if isinstance(data, dict): data=json.dumps(data).encode()
    try:
        with opener.open(urllib.request.Request(base+path,data=data,headers=headers),timeout=15) as r:
            return r.status,json.loads(r.read())
    except urllib.error.HTTPError as e:
        if e.code==allowed_error: return e.code,json.loads(e.read())
        raise AssertionError((path,e.code,e.read()[:500])) from e
_, r=get('/api/auth/login',{'mode':'admin','username':'admin@cpr.local','password':'smoke-admin-only-8k3p2'},'application/json')
assert r['data']['role']=='admin'
# Seed unchanged old-version history before installing the RPC v9 package.
legacy_id='d'*32
legacy_dir='/app/.runtime/data/nnn149-model-check/history'
legacy={'id':legacy_id,'created_at':1700000000000,'account_id':'old','account_name':'Legacy Account','key_id':'old-key','key_name':'Legacy Key','model':'old-model','kind':'pelican','state':'completed','prompt':'legacy fixture','result':{'html':'<svg></svg>','elapsed_ms':1},'error':None,'status':None,'owner':'test'}
subprocess.run(['docker','exec',container,'mkdir','-p',legacy_dir],check=True)
subprocess.run(['docker','exec','-i',container,'sh','-c','umask 077; cat > "$1"','sh',legacy_dir+'/'+legacy_id+'.json'],input=json.dumps(legacy).encode(),check=True)
assert get('/api/admin/plugins/artifacts/upload/verify',blob,'application/gzip')[0]==200
assert get('/api/admin/plugins/artifacts/upload?sha256='+sha,blob,'application/gzip')[0] in (200,201)
ext=None
for _ in range(30):
    _, r=get('/api/admin/plugins/extensions')
    items=r['data']
    if not isinstance(items,list): items=items['items']
    ext=next((x for x in items if x['target']['artifactSha256']==sha),None)
    if ext: break
    time.sleep(1)
assert ext, 'Plugin management extension did not start'
t=ext['target']
prefix=f"/api/admin/plugins/extensions/{t['instanceId']}/{sha}/{t['revision']}/api/api/"
assert get(prefix+'accounts')[1]=={'accounts':[],'keys':[]}
assert get(prefix+'history')[1]['total']==1
legacy_record=get(prefix+'history-detail',{'id':legacy_id},'application/json')[1]['record']
assert legacy_record['account_name']=='Legacy Account' and legacy_record['result']['html']=='<svg></svg>'
assert get(prefix+'history-delete',{'id':legacy_id},'application/json')[1]=={'deleted':True}
assert get(prefix+'history')[1]['total']==0
# Invalid local account: background handler must run and fail before sending any model request.
job={'account_id':'synthetic-missing-account','key_id':'synthetic-missing-key','model':'synthetic-model','prompt':'test','job_id':'a'*32,'account_name':'Smoke Account','key_name':'Smoke Key'}
for _ in range(2):
    _, state=get(prefix+'pelican',job,'application/json')
    assert state['state'] in ('queued','running','failed'),state
end=time.monotonic()+75
while time.monotonic()<end:
    _, state=get(prefix+'pelican-status',{'job_id':job['job_id']},'application/json')
    if state['state']=='failed': break
    time.sleep(2)
assert state['state']=='failed' and state['status']==404 and '账号不存在' in state['error'],state
history=get(prefix+'history')[1]
assert history['total']==1 and history['records'][0]['account_name']=='Smoke Account' and history['records'][0]['key_name']=='Smoke Key',history
record=get(prefix+'history-detail',{'id':job['job_id']},'application/json')[1]['record']
assert record['model']=='synthetic-model' and record['prompt']=='test' and record['status']==404,record
# A second evaluation fails authorization before dispatch; verifies that
# deleting one record doesn't clear unrelated history.
second=dict(job,job_id='b'*32,model='second-model',account_name='Second Account')
second.pop('prompt')
assert get(prefix+'fingerprint',second,'application/json',allowed_error=404)[0]==404
assert get(prefix+'history')[1]['total']==2
# Check that records are actually in the mounted data volume.
for id in (job['job_id'],second['job_id']):
    subprocess.run(['docker','exec',container,'test','-f','/app/.runtime/data/nnn149-model-check/history/'+id+'.json'],check=True)

def recreate():
    global base,prefix,opener
    subprocess.run(['docker','rm','-f',container],check=True,stdout=subprocess.DEVNULL)
    subprocess.run(['bash',work+'/start-gateway.sh',scope,work],check=True)
    base='http://'+subprocess.check_output(['docker','port',container,'8080/tcp'],text=True).splitlines()[0]
    # Match the image health check: success is any 2xx, including 204 No Content.
    # Use a fresh cookie jar after the published port changes.
    opener=urllib.request.build_opener(urllib.request.ProxyHandler({}), urllib.request.HTTPCookieProcessor(http.cookiejar.CookieJar()))
    for _ in range(90):
        probe=subprocess.run(['curl','-fsS','--max-time','3',base+'/healthz'],capture_output=True,text=True)
        if probe.returncode==0: break
        time.sleep(1)
    else: raise AssertionError(('Gateway not healthy after container recreation',base,probe.stderr))
    _, r=get('/api/auth/login',{'mode':'admin','username':'admin@cpr.local','password':'smoke-admin-only-8k3p2'},'application/json')
    assert r['data']['role']=='admin'
    last_error=None
    for _ in range(45):
        try:
            _, r=get('/api/admin/plugins/extensions')
            items=r['data']
            if not isinstance(items,list): items=items['items']
            ext=next((x for x in items if x['target']['artifactSha256']==sha),None)
            if ext:
                t=ext['target']
                prefix=f"/api/admin/plugins/extensions/{t['instanceId']}/{sha}/{t['revision']}/api/api/"
                return get(prefix+'history')[1]
        except Exception as e: last_error=e
        time.sleep(1)
    raise AssertionError(('Durable history not loaded after gateway container recreation',str(last_error)))
history=recreate()
assert history['total']==2,history
record=get(prefix+'history-detail',{'id':job['job_id']},'application/json')[1]['record']
assert record['status']==404 and record['account_name']=='Smoke Account',record
assert get(prefix+'history-delete',{'id':job['job_id']},'application/json')[1]=={'deleted':True}
assert get(prefix+'history')[1]['total']==1
history=recreate()
assert history['total']==1 and history['records'][0]['id']==second['job_id'],history
assert get(prefix+'history-detail',{'id':job['job_id']},'application/json',allowed_error=404)[0]==404
# Seed a successful synthetic HTML record in the mounted test data volume.
# No live model credentials, dispatch, or arbitrary filesystem input.
html="""<!doctype html><html lang="zh"><head><meta charset="utf-8"><style>body{color:navy}</style></head>
<body><svg viewBox="0 0 100 100"><g id="leg" transform="rotate(0)"><path d="M50 50L65 80"/></g></svg>
<script>setTimeout(()=>document.getElementById('leg').setAttribute('transform','rotate(34)'),100);
try{document.cookie;document.body.dataset.cookie='accessible'}catch(e){document.body.dataset.cookie='blocked'}
try{localStorage;document.body.dataset.storage='accessible'}catch(e){document.body.dataset.storage='blocked'}
fetch('/api/admin/plugins/extensions').then(()=>document.body.dataset.network='accessible').catch(()=>document.body.dataset.network='blocked');
</script></body></html>"""
fixture_id='c'*32
fixture={'id':fixture_id,'created_at':int(time.time()*1000),'account_id':'synthetic','account_name':'Synthetic Account','key_id':'synthetic-key','key_name':'Synthetic Key','model':'mock-html','kind':'pelican','state':'completed','prompt':'test','result':{'html':'```html\n'+html+'\n```','elapsed_ms':1},'error':None,'status':None,'owner':'test'}
fixture_path='/app/.runtime/data/nnn149-model-check/history/'+fixture_id+'.json'
subprocess.run(['docker','exec','-i',container,'sh','-c','umask 077; cat > "$1"','sh',fixture_path],input=json.dumps(fixture).encode(),check=True)
detail=get(prefix+'history-detail',{'id':fixture_id},'application/json')[1]
assert detail['links']['preview_path']==prefix+'html-preview?id='+fixture_id,detail.get('links')
assert detail['links']['download_path']==prefix+'html-download?id='+fixture_id,detail.get('links')
url=base+detail['links']['preview_path']
for endpoint,disposition in [('preview_path','inline'),('download_path','attachment')]:
    with opener.open(base+detail['links'][endpoint],timeout=15) as r:
        assert r.status==200 and r.read().decode()==html
        assert r.headers['Content-Type'].startswith('text/html')
        assert r.headers['Content-Disposition'].startswith(disposition)
        csp=r.headers['Content-Security-Policy']
        assert 'sandbox allow-scripts' in csp and 'allow-same-origin' not in csp and "connect-src 'none'" in csp,csp
        assert 'no-store' in r.headers['Cache-Control']
# The preview is not public: an unauthenticated caller must not get document bytes.
anonymous=urllib.request.build_opener(urllib.request.ProxyHandler({}))
try:
    with anonymous.open(url,timeout=15) as r: assert html.encode() not in r.read()
except urllib.error.HTTPError as e: assert e.code in (401,403,404),e.code
cookies=[]
for handler in opener.handlers:
    if isinstance(handler,urllib.request.HTTPCookieProcessor):
        cookies=[{'name':c.name,'value':c.value,'path':c.path,'secure':c.secure,'httpOnly':True} for c in handler.cookiejar]
assert cookies,'Synthetic admin session not found'
subprocess.run(['node','frontend-tests/isolated-preview.cjs'],input=json.dumps({'url':url,'cookies':cookies}).encode(),check=True)
assert get(prefix+'history-delete',{'id':fixture_id},'application/json')[1]=={'deleted':True}
assert get(prefix+'html-preview?id='+fixture_id,allowed_error=404)[0]==404

print('Official v3.70.0 Docker: RPC v9 installed; legacy history loaded; management and maintenance confirmed; history survived container recreation and selective deletion remained durable; no model requests sent.')
PY
passed=1
