/* Local-only fixture. No upstream requests or credentials. */
const mockJobs = new Map();
window.mockCalls = [];
window.codexProxyPlugin = {
  request: async ({path, method, body}) => {
    const params = body ? JSON.parse(body) : {};
    window.mockCalls.push({path,params});
    const fail = message => send({error:message},400);
    const send = (data,status=200) => ({status,contentType:'application/json',body:new TextEncoder().encode(JSON.stringify(data))});
    switch (path) {
      case 'api/history': return send({records:[],total:0});
      case 'api/accounts':
        return method === 'GET' ? send({accounts:[{id:'mock-a',name:'模拟账号 A',provider:'mock',enabled:true},{id:'mock-b',name:'模拟账号 B',provider:'mock',enabled:true},{id:'mock-disabled',name:'未启用账号',enabled:false}],keys:[{id:'test-key',name:'测试 Key'}]}) : fail('GET required');
      case 'api/models': return method === 'POST' && params.key_id === 'test-key' ? send({models:[{id:'mock-model'},{id:'mock-model-2'}]}) : fail('mock Key mismatch');
      case 'api/pelican-status': {
        const job = mockJobs.get(params.job_id);
        if (!job) return fail('unknown job');
        return job.polls++ ? send({state:'completed',result:job.result}) : send({state:'running'});
      }
      case 'api/pelican':
      case 'api/fingerprint':
        if (method !== 'POST' || params.key_id !== 'test-key' || !['mock-a','mock-b'].includes(params.account_id) || !['mock-model','mock-model-2'].includes(params.model)) return fail('mock target mismatch');
        if (path === 'api/pelican') {
          if (!params.prompt || !/^[a-f0-9]{32}$/.test(params.job_id)) return fail('missing prompt or job id');
          mockJobs.set(params.job_id,{polls:0,result:{model:'mock-model',elapsed_ms:12,html:`<!DOCTYPE html><html><head><style>body { background: #f7eacd }</style></head><body><svg viewBox="0 0 320 180"><circle cx="90" cy="135" r="30" fill="none" stroke="black"/><circle cx="230" cy="135" r="30" fill="none" stroke="black"/><path d="M90 135 130 88 180 135 90 135 160 135 213 80 230 135" fill="none" stroke="black"/><path d="M118 69Q167 26 192 57L175 80Q147 96 118 69" fill="orange"><animateTransform attributeName="transform" type="translate" values="0 0;0 -8;0 0" dur="1s" repeatCount="indefinite"/></path></svg><script>document.body.dataset.executed='yes';</script></body></html>`}});
          return send({state:'queued'});
        }
        return send({prediction:'mock-reference',candidates:[{model:'mock-reference',score:.8}],valid_samples:3,data_version:'fixture-v1',data_status:'cache',decision:'match',elapsed_ms:16});
      default: return fail('unknown route');
    }
  }
};
