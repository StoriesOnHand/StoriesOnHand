const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const {webcrypto} = require('node:crypto');
const path = require('node:path');
const vm = require('node:vm');

const script = fs.readFileSync(path.join(__dirname, '..', 'storiesonhand_web', 'static', 'reading-transfer-ui.js'), 'utf8');
function browser(file, responses, source=null) {
  const actions = [], written = [], callbacks = {};
  const status = {}, button = {}, queue = {}, batch = {}, batchStatus = {}, windowEvents = {};
  const preview = {html:'', replaceChildren(){this.html=''; button.onclick=null;},
                   set innerHTML(value){this.html=value;}, querySelector(selector){return selector==='[data-queue-reading-import]'?queue:button;}};
  const form = {isConnected:true, dataset:{readingTransfer:'51'},
    elements:{edition:{value:'a'.repeat(64)},file:{files:[file]},sourceEpub:{files:source?[source]:[]}},
    querySelector:selector=>({'[data-transfer-status]':status,'[data-batch-status]':batchStatus,'[data-reading-batch]':batch,'[data-transfer-preview]':preview})[selector]};
  const state = {demo:false,authEpoch:1};
  vm.runInNewContext(script,{
    state,TextEncoder,crypto:webcrypto,window:{addEventListener:(name,fn)=>{windowEvents[name]=fn;}},document:{addEventListener:(name,fn)=>{(callbacks[name]||=[]).push(fn);}},
    escape:value=>String(value).replaceAll('&','&amp;').replaceAll('<','&lt;').replaceAll('>','&gt;'),
    api:async (url,options)=>{
      written.push([url,JSON.parse(JSON.stringify(options.body))]);
      return responses[actions.push(url)-1];
    }
  });
  const event={target:{closest:()=>form},preventDefault(){}};
  const submitBatch=()=>Promise.all(callbacks.click.map(fn=>fn({target:{closest:selector=>selector.includes('data-import-reading-batch')?
    {closest:()=>form,hasAttribute:()=>false}:null}})));
  return {state,form,status,button,queue,batch,preview,written,submitBatch,submit:()=>callbacks.submit[0](event),
          signOut:()=>windowEvents['storiesonhand:account-changed']()};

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

test('Grimmory JSON sends a browser-computed fingerprint and only reviewed fields',async()=>{
  const raw=JSON.stringify({primaryFile:{bookType:'EPUB',filePath:'/fictional/path'},epubProgress:{href:'book/ch2.xhtml#marker',cfi:'epubcfi(/6/4[chapter2]!/4/1:22)'},
    shelves:[{name:'Fictional shelf',userId:123}],metadata:{description:'not sent'}});
  const bytes=new Uint8Array([97,98,99]);
  const ctx=browser({name:'grimmory-book.json',size:raw.length,text:async()=>raw},[
    {title:'Fictional',grimmory:true,position:{chapter:1,offset:0},shelfNames:['Fictional shelf'],shelvesAdded:1,preview:'fixture-token'}
  ],{name:'origin.epub',size:3,arrayBuffer:async()=>bytes.buffer});
  await ctx.submit();
  assert.deepEqual(ctx.written[0][1],{bundle:{format:'grimmory-epub-details-v1',
    sha256:'ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad',href:'book/ch2.xhtml',cfi:'/6/4[chapter2]',shelves:['Fictional shelf']}});
  assert.match(ctx.preview.html,/start of section 2/);
});

test('reviewed data can be queued without writes and a sign-out clears it',async()=>{
  const ctx=browser({name:'notes.md',size:20,text:async()=>'# Fixture notes'},[
    {title:'Fictional',external:true,notebooksAdded:1,preview:'fixture-token'}
  ]);
  await ctx.submit();
  ctx.queue.onclick();
  assert.equal(ctx.written.length,1);
  assert.match(ctx.batch.innerHTML,/Import 1 reviewed edition/);
  ctx.signOut();
  await ctx.submitBatch();
  assert.equal(ctx.written.length,1);
});

test('batch confirmation sends only the reviewed edition and document',async()=>{
  const ctx=browser({name:'notes.md',size:20,text:async()=>'# Fixture notes'},[
    {title:'Fictional',external:true,notebooksAdded:1,preview:'fixture-token'},
    {message:'Reviewed reading data imported.',items:[{notebooksAdded:1}]}
  ]);
  await ctx.submit();
  ctx.queue.onclick();
  await ctx.submitBatch();
  assert.deepEqual(ctx.written[1],['/api/reading/edition-transfer/batch',{items:[{catalogId:51,edition:'a'.repeat(64),
    bundle:{format:'grimmory-notebook-markdown-v1',markdown:'# Fixture notes'},preview:'fixture-token'}]}]);
});

test('automatic Grimmory matching sends only normalized reading fields and the EPUB digest',async()=>{
  const files=[{name:'Fixture.epub',size:3,arrayBuffer:async()=>new Uint8Array([97,98,99]).buffer}];
  const raw={metadata:{title:'Fixture book'},primaryFile:{bookType:'EPUB',fileName:'Fixture.epub',filePath:'/fictional/original'},
    epubProgress:{href:'ch2.xhtml#chapter'},shelves:[{name:'Fixture shelf',ownerId:999}]};
  const vmContext={crypto:webcrypto,window:{addEventListener(){}},document:{addEventListener(){}}};
  vm.runInNewContext(script,vmContext);
  const input={text:async()=>JSON.stringify(raw)};
  const result=JSON.parse(JSON.stringify(await vmContext.readerMatchEntry(input,files)));
  assert.deepEqual(result,{title:'Fixture book',bundle:{format:'grimmory-epub-details-v1',
    sha256:'ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad',href:'ch2.xhtml',cfi:'',shelves:['Fixture shelf']}});
  await assert.rejects(()=>vmContext.readerMatchEntry(input,[...files,...files]),/Select one original EPUB/);
});
