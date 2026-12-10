import {renderMarkdown} from './generated/markdown.js';

const $ = (id) => document.getElementById(id);
const core = window.__TAURI__?.core;
const chats = [];
let active = null;
let view = 'chat';
let mode = 'url';
let connecting = false;
let ready = false;
let identity = '';
const source = () => $(mode === 'url' ? 'source-url' : 'source-json').value.trim();
let modelSettings = {model:'', baseUrl:'', hasKey:false};
let removeKey = false;

function element(tag, className, text) {
  const el = document.createElement(tag);
  if (className) el.className = className;
  if (text != null) el.textContent = text;
  return el;
}
function showError(message = '') {
  $('config-error').textContent = message;
  $('config-error').hidden = !message;
}
function inputs() {
  const same = active && source() === active.source;
  $('connect').disabled = !ready || connecting || same || !modelSettings.model || !source();
  $('connect').textContent = connecting ? 'Connecting…' : active ? (same ? 'Connected' : 'Start new chat →') : 'Connect →';
  $('edit-model').disabled = !ready || connecting || chats.some(chat => chat.busy);
  $('current-model').textContent = modelSettings.model || 'Configure model';
  $('new-chat').disabled = !active || connecting;
  const busy = Boolean(active?.busy);
  $('prompt').disabled = !active || busy;
  $('send').hidden = busy;
  $('send').disabled = !active || !$('prompt').value.trim();
  $('stop').hidden = !busy;
  $('stop').disabled = active?.stopping || false;
  $('status').dataset.state = busy ? 'busy' : active ? 'ready' : '';
  $('status').lastElementChild.textContent = busy ? 'Running' : active ? 'Manifest loaded' : 'Disconnected';
  $('compose-hint').hidden = !active || busy;
  const activity = $('activity');
  const label = busy ? (active.stopping ? 'Stopping…' : active.activity) : '';
  activity.hidden = !busy;
  if (activity.textContent !== label) activity.textContent = label;
}
function setMode(selected) {
  mode = selected;
  for (const v of ['url','json']) {
    $('mode-' + v).setAttribute('aria-pressed', String(v === selected));
    $('source-' + v).hidden = v !== selected;
  }
  $('manifest-label').htmlFor = 'source-' + selected;
  inputs();
}
function selectView(next) {
  view = next;
  for (const v of ['chat','log']) {
    $(v + '-view').hidden = v !== next;
    const tab = $(v + '-tab');
    if (v === next) tab.setAttribute('aria-current','page'); else tab.removeAttribute('aria-current');
  }
  $('view-title').textContent = next === 'log' ? 'Protocol log' : active?.title || 'New chat';
}
function chatList() {
  $('no-chats').hidden = chats.length > 0;
  $('chat-list').replaceChildren(...chats.map(chat => {
    const link = element('button', 'chat-link' + (chat === active ? ' active' : ''), chat.title);
    link.title = chat.title;
    if (chat === active) link.setAttribute('aria-current','true');
    link.onclick = () => switchChat(chat);
    link.disabled = connecting;
    return link;
  }));
}
function bubble(message) {
  const row = element('div','bubble-row ' + message.role);
  const box = element('div','bubble');
  const who = message.role === 'user' ? 'You' : message.role === 'issue' ? 'Harness' : message.model;
  box.append(element('div','bubble-meta',who));
  const body = element('div','bubble-text');
  if (message.role === 'issue') {
    body.textContent = message.text;
  } else {
    body.classList.add('markdown');
    body.innerHTML = renderMarkdown(message.text);
  }
  box.append(body);
  if (message.traces) {
    const btn = element('button','turn-trace','View protocol activity →');
    btn.onclick = () => { selectView('log'); $('log-list').children[message.start]?.scrollIntoView({block:'start'}); };
    box.append(btn);
  }
  row.append(box);
  return row;
}
function highlightLogJson(pre) {
  const json = pre.textContent;
  const tokens = /"(?:\\.|[^"\\])*"|(-?\d+(?:\.\d+)?(?:e[+-]?\d+)?)|true|false|null/g;
  const fragment = document.createDocumentFragment();
  let end = 0;
  for (const match of json.matchAll(tokens)) {
    fragment.append(json.slice(end, match.index));
    const [token, number] = match;
    end = match.index + token.length;
    let kind = 'literal';
    if (token.startsWith('"')) kind = json[end] === ':' ? 'key' : 'string';
    else if (number) kind = 'number';
    fragment.append(element('span', 'json-' + kind, token));
  }
  fragment.append(json.slice(end));
  pre.replaceChildren(fragment);
}
function appendLog(event) {
  const item = element('details');
  const prefix = event.method || (event.status ? 'HTTP ' + event.status : '');
  item.append(element('summary','',[prefix,event.label].filter(Boolean).join(' · ')));
  const payload = element('pre', '', JSON.stringify(event, null, 2));
  item.append(payload);
  item.ontoggle = () => {
    if (!item.open) return;
    highlightLogJson(payload);
    item.ontoggle = null;
  };
  $('log-list').append(item);
  $('no-log').hidden = true;
}
function renderChat() {
  chatList();
  selectView(view);
  $('breadcrumb').textContent = active?.document.organization.name || 'Workspace';
  $('manifest').hidden = !active;
  $('empty').hidden = Boolean(active?.messages.length);
  $('empty-title').textContent = active ? 'How can I help?' : 'Start a conversation';
  $('empty-help').textContent = active ? 'Ask about ' + active.document.organization.name + ' or inspect its discovery document.' : 'Connect a company’s poppy.json to chat with your personal agent.';
  if (active && !active.agents && !active.mcps) {
    $('empty-help').textContent = 'Ask about this manifest. It has no Poppy conversation or MCP endpoint.';
  }
  $('transcript').hidden = !active?.messages.length;
  $('messages').replaceChildren(...(active?.messages || []).map(bubble));
  $('log-list').replaceChildren();
  $('no-log').hidden = false;
  active?.log.forEach(appendLog);
  inputs();
  $('scroll').scrollTop = $('scroll').scrollHeight;
}
function switchChat(chat) {
  if (active) active.draft = $('prompt').value;
  active = chat;
  $('source-' + chat.mode).value = chat.source;
  setMode(chat.mode);
  $('prompt').value = chat.draft || '';
  showError();
  renderChat();
}
async function startChat(e, reuse = false) {
  e?.preventDefault();
  if (connecting) return;
  const settings = reuse && active ? {source:active.source,mode:active.mode} : {source:source(),mode};
  connecting = true;
  showError();
  inputs();
  chatList();
  $('settings').querySelectorAll('input,textarea,.segmented button').forEach(el => el.disabled = true);
  try {
    const info = await core.invoke('connect', {source:settings.source});
    const summary = [info.agents + ' company agent' + (info.agents === 1 ? '' : 's'), info.mcps + ' MCP endpoint' + (info.mcps === 1 ? '' : 's')].join(' · ');
    const chat = {...info,...settings,title:'New chat',draft:'',messages:[],log:[{kind:'discovery',label:'Loaded poppy.json',company:info.document.organization.name,version:info.document.protocol_version,surfaces:summary,identity}]};
    chats.unshift(chat);
    selectView('chat');
    switchChat(chat);
    try { localStorage.setItem('poppy.connection', JSON.stringify(settings)); } catch { /* Storage is optional. */ }
    $('prompt').focus();
  } catch (err) { showError(String(err)); }
  finally {
    connecting = false;
    $('settings').querySelectorAll('input,textarea,.segmented button').forEach(el => el.disabled = false);
    inputs(); chatList();
  }
}
async function send(e) {
  e.preventDefault();
  const chat = active, message = $('prompt').value.trim();
  if (!chat || chat.busy || !message) return;
  const start = chat.log.length;
  const replyModel = modelSettings.model;
  if (!chat.messages.length) chat.title = message.length > 52 ? message.slice(0,51) + '…' : message;
  chat.messages.push({role:'user',text:message});
  chat.busy = true;
  chat.activity = 'Waiting for model';
  chat.draft = $('prompt').value = '';
  renderChat();
  const progress = new core.Channel();
  progress.onmessage = (event) => {
    if (event.kind !== 'activity') {
      chat.log.push(event);
      if (active === chat) appendLog(event);
    }
    chat.activity = event.label || 'Working…';
    if (active === chat) inputs();
  };
  try {
    const answer = await core.invoke('send_message', {chatId:chat.id,message,progress});
    chat.messages.push({role:'assistant',model:replyModel,text:answer,start,traces:chat.log.length > start});
  } catch (err) {
    chat.messages.push({role:'issue',text:String(err),start,traces:chat.log.length > start});
  } finally {
    chat.busy = false; chat.stopping = false;
    if (active === chat) { renderChat(); if (view === 'chat') $('prompt').focus(); }
  }
}
async function openChatLink(event) {
  const link = event.target.closest('a[href]');
  if (!link || event.button > 1) return;
  event.preventDefault();
  if (!event.isTrusted) return;
  try { await core.invoke('open_chat_link', {url: link.href}); }
  catch (err) { showError(String(err)); }
}
$('messages').addEventListener('click', openChatLink);
$('messages').addEventListener('auxclick', openChatLink);

const modelDialog = $('model-dialog');
function keyPlaceholder() {
  const same = $('model-url').value.trim().replace(/\/+$/, '') === modelSettings.baseUrl.replace(/\/+$/, '');
  const keep = same && modelSettings.hasKey && !removeKey;
  $('model-key').placeholder = keep ? 'Leave blank to keep current key' : 'Enter a key if required';
  $('clear-key').hidden = !keep;
}
$('edit-model').onclick = () => {
  $('model-name').value = modelSettings.model;
  $('model-url').value = modelSettings.baseUrl;
  $('model-key').value = '';
  $('model-error').hidden = true;
  removeKey = false;
  keyPlaceholder();
  modelDialog.showModal();
};
$('model-url').oninput = keyPlaceholder;
$('clear-key').onclick = () => { removeKey = true; $('model-key').value = ''; keyPlaceholder(); };
$('cancel-model').onclick = () => modelDialog.close();
modelDialog.onclose = () => { $('model-key').value = ''; };
$('model-form').onsubmit = async e => {
  e.preventDefault();
  const save = $('save-model');
  if (save.disabled) return;
  save.disabled = true;
  try {
    modelSettings = await core.invoke('save_model',{
      model:$('model-name').value, baseUrl:$('model-url').value,
      apiKey:$('model-key').value || (removeKey ? '' : null)
    });
    modelDialog.close();
    showError();
    inputs();
  } catch (error) {
    $('model-error').textContent = String(error);
    $('model-error').hidden = false;
  } finally { save.disabled = false; }
};
$('settings').onsubmit = startChat;
$('new-chat').onclick = e => startChat(e,true);
$('composer').onsubmit = send;
$('stop').onclick = async () => {
  const chat = active;
  chat.stopping = true; inputs();
  try { await core.invoke('stop_turn',{chatId:chat.id}); }
  catch (err) { showError(String(err)); chat.stopping = false; inputs(); }
};
$('settings').oninput = () => { showError(); inputs(); };
$('prompt').oninput = inputs;
$('prompt').onkeydown = e => {
  if (e.key === 'Enter' && !e.shiftKey && !e.isComposing) { e.preventDefault(); $('composer').requestSubmit(); }
};
for (const v of ['url','json']) $('mode-' + v).onclick = () => { setMode(v); $('source-' + v).focus(); showError(); };
for (const v of ['chat','log']) $(v + '-tab').onclick = () => selectView(v);
$('manifest').onclick = () => { $('manifest-body').textContent = JSON.stringify(active.document,null,2); $('document').showModal(); };
$('close-doc').onclick = () => $('document').close();
inputs();
try {
  if (!core) throw new Error('Open Poppy Harness in the desktop app to connect.');
  const defaults = await core.invoke('defaults');
  identity = defaults.identity;
  modelSettings = defaults.modelSettings;
  if (defaults.error) showError(defaults.error);
  let saved;
  try { saved = JSON.parse(localStorage.getItem('poppy.connection')); } catch { /* Use runtime defaults. */ }
  if (saved && typeof saved.source === 'string' && ['url','json'].includes(saved.mode)) {
    $('source-' + saved.mode).value = saved.source; setMode(saved.mode);
    if (!defaults.saved && modelSettings.model && saved.model && saved.model !== modelSettings.model) {
      modelSettings = await core.invoke('save_model', {model:saved.model, baseUrl:modelSettings.baseUrl, apiKey:null});
    }
  }
  ready = true;
} catch (err) { showError(String(err)); }
inputs();
