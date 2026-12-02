const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

const script = fs.readFileSync(path.join(__dirname, '..', 'storiesonhand_web', 'static', 'reading-transfer-ui.js'), 'utf8');
function browser(file, responses) {
  const actions = [], written = [], callbacks = {};
  const status = {}, button = {};
  const preview = {html:'', replaceChildren(){this.html=''; button.onclick=null;},
                   set innerHTML(value){this.html=value;}, querySelector(){return button;}};
  const form = {isConnected:true, dataset:{readingTransfer:'51'},
    elements:{edition:{value:'a'.repeat(64)},file:{files:[file]}},
    querySelector:selector=>selector==='[data-transfer-status]'?status:preview};
  const state = {demo:false,authEpoch:1};
  vm.runInNewContext(script,{
    state,document:{addEventListener:(name,fn)=>{callbacks[name]=fn;}},
    escape:value=>String(value).replaceAll('&','&amp;').replaceAll('<','&lt;').replaceAll('>','&gt;'),
    api:async (url,options)=>{
      written.push([url,JSON.parse(JSON.stringify(options.body))]);
      return responses[actions.push(url)-1];
    }
  });
  const event={target:{closest:()=>form},preventDefault(){}};
  return {state,form,status,button,preview,written,submit:()=>callbacks.submit(event)};
}

test('Markdown is an inert preview and never saved until confirmed', async()=>{
  const markdown='# Fixture\n\n<em>literal text</em>';
  const context=browser({name:'notebook-export.md',size:markdown.length,text:async()=>markdown},[
    {title:'Fictional',external:true,notebooksAdded:1,preview:'confirmed-token'},
    {message:'Reading data imported.',notebooksAdded:1}
  ]);
  await context.submit();
  assert.equal(context.written.length,1);
  assert.match(context.preview.html,/&lt;em&gt;literal text/);
  assert.doesNotMatch(context.preview.html,/<em>/);
  assert.deepEqual(context.written[0][1],{bundle:{format:'grimmory-notebook-markdown-v1',markdown}});
  await context.button.onclick({currentTarget:context.button});
  assert.deepEqual(context.written[1][1],{bundle:{format:'grimmory-notebook-markdown-v1',markdown},preview:'confirmed-token'});
  assert.equal(context.status.textContent,'Reading data imported.');
});

test('an account switch while the file is read prevents any request',async()=>{
  let finish;
  const context=browser({name:'notebook-export.md',size:8,text:()=>new Promise(resolve=>{finish=resolve;})},[]);
  const pending=context.submit();
  context.state.authEpoch++;
  finish('# Old private notebook');
  await pending;
  assert.deepEqual(context.written,[]);
});

test('an already displayed preview cannot submit a file from an earlier account',async()=>{
  const context=browser({name:'notebook-export.md',size:8,text:async()=>'# Private fixture'},[
    {title:'Fictional',external:true,notebooksAdded:1,preview:'old-account-token'}
  ]);
  await context.submit();
  context.state.authEpoch++;
  await context.button.onclick({currentTarget:context.button});
  assert.equal(context.written.length,1);
});
