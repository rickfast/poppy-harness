// Local signed-out company for testing the desktop harness. Only the public JWKS is read.
import { createServer } from 'node:http';
import { createPublicKey, createHash, randomUUID, verify, constants } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { homedir } from 'node:os';

const dataDir = process.platform === 'darwin' ? join(homedir(), 'Library/Application Support')
  : process.platform === 'win32' ? process.env.APPDATA : process.env.XDG_DATA_HOME || join(homedir(), '.local/share');
const jwks = process.env.POPPY_FIXTURE_JWKS || join(dataDir, 'dev.poppy.harness', 'jwks.json');
const conversations = new Map();
const requests = new Map();
const mcpSessions = new Map();
const receipt = 'POPPY-' + randomUUID().slice(0,8).toUpperCase();
let origin;
function check(condition, reason) { if (!condition) throw new Error(reason); }
function unpack(token) {
  const parts = token.split('.');
  check(parts.length === 3,'Expected compact JWS');
  return { h: JSON.parse(Buffer.from(parts[0],'base64url')), c: JSON.parse(Buffer.from(parts[1],'base64url')), input:Buffer.from(parts.slice(0,2).join('.')), sig:Buffer.from(parts[2],'base64url') };
}
function verifies(jwt, jwk) {
  const key = createPublicKey({key:jwk, format:'jwk'});
  if (jwt.h.alg === 'ES256' && jwk.kty === 'EC') return verify('sha256',jwt.input,{key,dsaEncoding:'ieee-p1363'},jwt.sig);
  if (jwt.h.alg === 'PS384' && jwk.kty === 'RSA') return verify('sha384',jwt.input,{key,padding:constants.RSA_PKCS1_PSS_PADDING,saltLength:48},jwt.sig);
  return false;
}
function authenticate(req,path) {
  const token = unpack(req.headers['poppy-session'] || '');
  const delegation = unpack(token.h.poppy_dlg);
  const keys = JSON.parse(readFileSync(jwks,'utf8')).keys;
  const operator = keys.find(k => k.kid === delegation.h.kid);
  check(operator && delegation.h.typ === 'poppy-delegation+jwt' && verifies(delegation,operator),'Untrusted delegation');
  const now = Math.floor(Date.now()/1000), key = delegation.c.cnf.jwk;
  check(delegation.c.iss === token.c.iss && delegation.c.exp > now && delegation.c.iat <= now + 60 && delegation.c.exp-delegation.c.iat <= 86400,'Invalid delegation claims');
  const thumb = createHash('sha256').update(JSON.stringify({crv:key.crv,kty:key.kty,x:key.x,y:key.y})).digest('base64url');
  check(req.headers['poppy-version'] === '1.0' && token.h.typ === 'poppy-session+jwt' && token.h.alg === 'ES256' && key.crv === 'P-256' && token.h.kid === thumb && verifies(token,key),'Invalid session signature');
  check(token.c.aud === origin && token.c.htm === req.method && token.c.htu === origin + path && Math.abs(now-token.c.iat) < 60 && token.c.sid && token.c.sub && token.c.jti,'Invalid session binding');
  return JSON.stringify([token.c.iss,token.c.sub,token.c.sid]);
}
function doc() {
  return {protocol_version:'1.0', organization:{name:'Poppy Test Company',domain:'127.0.0.1'},
    agent:{protocols:[{type:'poppy',endpoint:origin+'/conversations',description:'A test company agent that replies with the current test receipt.'}]},
    apis:[{type:'mcp',url:origin+'/mcp',description:'A test MCP server with a receipt lookup tool.'}]};
}
const server = createServer(async (req,res) => {
  const url = new URL(req.url,origin), path = url.pathname;
  const reply = (code,body) => { res.writeHead(code,{'Content-Type':'application/json'}); res.end(body === undefined ? undefined : JSON.stringify(body)); };
  if (path === '/.well-known/poppy.json') return reply(200,doc());
  if (path === '/.well-known/oauth-protected-resource') return reply(404,{});
  let owner;
  try { owner = authenticate(req,path); }
  catch (err) { return reply(400,{error:'invalid_session',error_description:err.code === 'ENOENT' ? 'Start the harness to generate its public JWKS, or set POPPY_FIXTURE_JWKS.' : err.message}); }
  try {
    let raw = ''; for await (const part of req) { raw += part; check(raw.length < 131072,'Request too large'); }
    const body = raw ? JSON.parse(raw) : {};
    if (path === '/mcp' && req.method === 'POST') {
      let result;
      if (body.method === 'initialize') {
        const session = randomUUID(); mcpSessions.set(session,owner); res.setHeader('Mcp-Session-Id',session);
        result = {protocolVersion:'2025-06-18', capabilities:{tools:{}},serverInfo:{name:'fixture',version:'1'}};
      } else {
        check(mcpSessions.get(req.headers['mcp-session-id']) === owner && req.headers['mcp-protocol-version'] === '2025-06-18','Invalid MCP session');
        if (body.method === 'notifications/initialized') return reply(202);
        if (body.method === 'tools/list') result = {tools:[{name:'get_receipt',description:'Read the current test receipt.',inputSchema:{type:'object',properties:{}}}]};
        else if (body.method === 'tools/call' && body.params.name === 'get_receipt') result = {content:[{type:'text',text:receipt}]};
        else return reply(400,{error:'Unknown MCP method or tool'});
      }
      const rpc = {jsonrpc:'2.0',id:body.id,result};
      if (body.method === 'tools/call') {
        res.writeHead(200,{'Content-Type':'text/event-stream'});
        return res.end('event: message\r\ndata: '+JSON.stringify(rpc)+'\r\n\r\n');
      }
      return reply(200,rpc);
    }
    const [,base,id,action] = path.split('/');
    if (base !== 'conversations') return reply(404,{});
    const conversation = conversations.get(id);
    if (id && conversation?.owner !== owner) return reply(404,{error:'conversation_not_found'});
    if (req.method === 'POST' && (!id || action === 'messages')) {
      const retry = requests.get(owner + body.id);
      if (retry) return reply(id ? 202 : 201,{conversation_id:retry});
      check(body.id && body.message?.author?.type === 'agent' && body.message.text,'Invalid conversation request');
      const cid = id || randomUUID();
      const thread = conversation || {owner,events:[]};
      thread.events.push({id:randomUUID(),type:'message',created_at:new Date().toISOString(),message:{
        id:randomUUID(),role:'company',author:{type:'agent'},as_of_request:body.id,text:'The current test receipt is '+receipt+'. This is reply '+(thread.events.length+1)+'.'
      }});
      conversations.set(cid,thread); requests.set(owner+body.id,cid);
      return reply(id ? 202 : 201,{conversation_id:cid});
    }
    if (req.method === 'GET' && action === 'events' && conversation) {
      const cursor = url.searchParams.get('cursor');
      const from = cursor ? conversation.events.findIndex(e => e.id === cursor)+1 : 0;
      check(!cursor || from > 0,'Unknown cursor');
      return reply(200,{conversation_id:id,events:conversation.events.slice(from),cursor:conversation.events.at(-1)?.id,has_more:false,working:false,closed:false,handoff:'none',responder:'agent'});
    }
    reply(404,{});
  } catch (err) { reply(400,{error:'invalid_request',error_description:err.message}); }
});
server.listen(Number(process.env.PORT ?? 4317),'127.0.0.1',() => {
  origin = 'http://127.0.0.1:'+server.address().port;
  console.log(origin+'/.well-known/poppy.json');
});
