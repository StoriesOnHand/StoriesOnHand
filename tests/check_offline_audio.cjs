
const {spawn,execFileSync}=require('node:child_process');
const fs=require('node:fs'),os=require('node:os'),path=require('node:path'),http=require('node:http'),assert=require('node:assert/strict');
const delay=ms=>new Promise(r=>setTimeout(r,ms));
const browser=process.env.SOH_CHROMIUM_PATH;
if(!browser){console.error('Set SOH_CHROMIUM_PATH to a Chromium-based browser executable.');process.exit(2);}
const profile=fs.mkdtempSync(path.join(os.tmpdir(),'soh-offline-browser-'));
const mp3=execFileSync('ffmpeg',['-v','error','-f','lavfi','-i','sine=frequency=400:duration=3','-c:a','libmp3lame','-f','mp3','pipe:1']);
const a='a'.repeat(64),b='b'.repeat(64);
const saved=[];let conflict=false,authenticatedUser=1,serverProgress={position:0,duration:0,finished:false,revision:null};
const base=path.join(process.cwd(),'storiesonhand_web','static');
const assets={
 '/assets/offline-audio-ui.js':['offline-audio-ui.js','text/javascript'],
 '/assets/offline-audio-store.js':['offline-audio-store.js','text/javascript'],
 '/assets/offline-audio-player.js':['offline-audio-player.js','text/javascript'],
 '/assets/offline-audio.css':['offline-audio.css','text/css'],
 '/offline-audiobooks/worker.js':['offline-audio-worker.js','text/javascript'],
 '/offline-audiobooks/':['offline-audio.html','text/html; charset=utf-8']
};
const app='<!doctype html><meta charset="utf-8"><div id="account-menu"></div><script src="/boot.js"></script><script src="/assets/offline-audio-store.js"></script><script src="/assets/offline-audio-ui.js"></script>';
const boot=`const state={user:{id:1},authEpoch:10,demo:false}; let lastToast='';
const toast=text=>lastToast=text;
const api=async (url,options)=>{
 const response=await fetch(url,options?{method:options.method,headers:options.headers,body:JSON.stringify(options.body)}:undefined);
 const result=await response.json();
 if(!response.ok)throw Object.assign(Error(result.message),{status:response.status});
 return result;
};`;
const server=http.createServer(async(req,res)=>{
 const url=new URL(req.url,'http://localhost');
 if(assets[url.pathname]){
   const [name,type]=assets[url.pathname];res.setHeader('Content-Type',type);res.end(fs.readFileSync(path.join(base,name)));return;
 }
 if(url.pathname==='/api/session'){res.setHeader('Content-Type','application/json');res.end(JSON.stringify({user:{id:authenticatedUser}}));return;}
 if(url.pathname==='/boot.js'){res.writeHead(200,{'Content-Type':'text/javascript'});res.end(boot);return;}
 if(url.pathname.endsWith('/stream')){res.writeHead(200,{'Content-Type':'audio/mpeg','Content-Length':mp3.length,'X-SOH-Audio-Owner':String(authenticatedUser)});res.end(mp3);return;}
 if(url.pathname.endsWith('/position')){
   res.setHeader('Content-Type','application/json');
   if(req.method==='POST'){
     if(req.headers['x-soh-audio-owner']!==String(authenticatedUser)){
       res.statusCode=403;res.end(JSON.stringify({message:'Wrong account'}));return;
     }
     const parts=[];for await(const chunk of req)parts.push(chunk);
     if(conflict){res.statusCode=409;res.end(JSON.stringify({message:'Newer device position'}));return;}
     saved.push(JSON.parse(Buffer.concat(parts)));res.end(JSON.stringify({revision:'new-revision',owner:String(authenticatedUser)}));
   }else res.end(JSON.stringify({owner:String(authenticatedUser),...serverProgress}));
   return;
 }
 if(url.pathname==='/'){res.writeHead(200,{'Content-Type':'text/html; charset=utf-8'});res.end(app);return;}
 res.writeHead(404);res.end();
});
let edge,ws;
(async()=>{
 await new Promise(r=>server.listen(0,'127.0.0.1',r));
 const origin='http://127.0.0.1:'+server.address().port;
 edge=spawn(browser,['--headless=new','--disable-gpu','--disable-dev-shm-usage','--no-first-run','--no-default-browser-check','--no-proxy-server','--remote-debugging-port=0','--autoplay-policy=no-user-gesture-required','--user-data-dir='+profile,origin+'/'],{stdio:['ignore','ignore','pipe'],windowsHide:true});
 let startupError=null,stderr='';
 edge.once('error',err=>{startupError=err.code||err.name;});
 edge.stderr.on('data',chunk=>{stderr=(stderr+chunk.toString()).slice(-8192);});
 const address=path.join(profile,'DevToolsActivePort');
 for(let i=0;i<160&&!fs.existsSync(address);i++){
   if(startupError||edge.exitCode!==null||edge.signalCode!==null)break;
   await delay(150);
 }
 if(!fs.existsSync(address)){
   const hint=stderr.split(/\r?\n/).filter(line=>/fatal|zygote|profile singleton|sandbox|remote debugging/i.test(line))
     .slice(-3).map(line=>line.replace(/https?:\/\/[^\s]+/g,'<url>').slice(0,240)).join(' | ');
   throw Error('Chromium did not open its test port. Exit '+(startupError??edge.exitCode??edge.signalCode??'pending')+(hint?' · '+hint:''));
 }
 const port=parseInt(fs.readFileSync(address,'utf8'));
 let tab;
 for(let i=0;i<60;i++){
   const tabs=await (await fetch('http://127.0.0.1:'+port+'/json/list')).json();
   tab=tabs.find(t=>t.type==='page'&&t.url.startsWith(origin));
   if(tab)break;
   await delay(200);
 }
 assert.ok(tab,'loopback test page opened');
 ws=new WebSocket(tab.webSocketDebuggerUrl);
 await new Promise((resolve,reject)=>{ws.addEventListener('open',resolve,{once:true});ws.addEventListener('error',reject,{once:true});});
 let seq=0;
 function rpc(method,params={}){
   return new Promise((resolve,reject)=>{
     const id=++seq;const listen=event=>{
       const result=JSON.parse(event.data);if(result.id!==id)return;
       ws.removeEventListener('message',listen);result.error?reject(Error(result.error.message)):resolve(result.result);
     };
     ws.addEventListener('message',listen);ws.send(JSON.stringify({id,method,params}));
   });
 }
 async function value(expression){
   const result=await rpc('Runtime.evaluate',{expression,awaitPromise:true,returnByValue:true});
   if(result.exceptionDetails)throw Error(result.exceptionDetails.exception?.description||'Browser exception');
   return result.result.value;
 }
 async function waitFor(expression){
   for(let i=0;i<50;i++){if(await value(expression))return;await delay(150);}
   throw Error('Timed out waiting for browser test condition');
 }
 await waitFor("typeof OfflineAudioUI!=='undefined'");
 const files=[{edition:a,label:'Part 1'},{edition:b,label:'Part 2'}];
 await value("OfflineAudioUI.download(7,"+JSON.stringify(files)+",'Fictional recording').then(()=>true)");
 assert.equal(await value('OfflineAudio.list().then(rows=>rows.length)'),2);
 await value("state.user=null;state.authEpoch++;window.dispatchEvent(new Event('storiesonhand:account-changed'));true");
 await delay(150);
 assert.equal(await value('OfflineAudio.list().then(rows=>rows.length)'),2,'Null state during login cannot purge offline audio');
 await value("state.user={id:1};state.authEpoch++;true");
 await rpc('Network.enable');
 const conditions=offline=>rpc('Network.emulateNetworkConditions',{offline,latency:0,downloadThroughput:offline?0:-1,uploadThroughput:offline?0:-1});
 await conditions(true);
 const nav=await rpc('Page.navigate',{url:origin+'/offline-audiobooks/'});
 if(nav.errorText)throw Error('Offline navigation: '+nav.errorText);
 await waitFor("document.querySelectorAll('#offline-parts article').length===2");
 await value("document.querySelector('#offline-parts button').click()");
 await waitFor("document.querySelector('audio')?.currentTime>0.3");
 await waitFor("document.querySelector('#offline-title')?.textContent.includes('Part 2')");
 assert.ok(await value("OfflineAudio.list().then(rows=>rows.some(entry=>entry.finished&&entry.dirty))"));
 await conditions(false);
 await rpc('Page.navigate',{url:origin+'/'});
 await waitFor("typeof OfflineAudioUI!=='undefined'");
 authenticatedUser=2;
 await value('OfflineAudioUI.sync().then(()=>true)');
 assert.ok(await value("OfflineAudio.list().then(rows=>rows.some(row=>row.dirty&&!row.conflict))"));
 assert.equal(saved.length,0,'A different signed-in account must not receive stale offline progress');
 authenticatedUser=1;
 conflict=true;
 await value('OfflineAudioUI.sync().then(()=>true)');
 assert.ok(await value("OfflineAudio.list().then(rows=>rows.some(row=>row.dirty))"));
 assert.equal(saved.length,0);
 conflict=false;
 serverProgress={position:1,duration:3,finished:false,revision:'newer-server'};
 await value("window.confirm=()=>true; OfflineAudioUI.resolveConflicts().then(()=>true)");
 assert.ok(await value("OfflineAudio.list().then(rows=>rows.some(row=>row.position===1&&row.revision==='newer-server'&&!row.dirty))"));
 await value("OfflineAudio.list().then(async rows=>{const row=rows[0];return OfflineAudio.update(row.key,row.owner,current=>{current.position=2;current.duration=3;current.finished=false;current.dirty=true;current.sequence++;return true;});})");
 await value('OfflineAudioUI.sync().then(()=>true)');
 assert.ok(saved.some(row=>row.position===2&&row.revision==='newer-server'));
 const initial = await value('OfflineAudioUI.snapshotForLogout()');
 await value("Promise.all([OfflineAudio.list(),OfflineAudio.snapshot()]).then(async ([rows,before])=>{await OfflineAudio.putMany([{...rows[0],owner:'2',dirty:false}],before);return true;})");
 await value("OfflineAudioUI.clear("+JSON.stringify(initial)+").then(()=>true)");
 assert.equal(await value("OfflineAudio.list().then(rows=>rows[0]?.owner)"),'2','Earlier logout must not clear the new account');
 const staleReplace=await value("OfflineAudio.list().then(rows=>OfflineAudio.putMany([{...rows[0],owner:'1'}],"+JSON.stringify(initial)+").then(()=>true,()=>false))");
 assert.equal(staleReplace,false,'An earlier download must not replace the new account');
 authenticatedUser=2;
 await value("window.dispatchEvent(new Event('storiesonhand:account-changed'));true");
 await delay(150);
 assert.equal(await value("OfflineAudio.list().then(rows=>rows[0]?.owner)"),'2','Stale UI must not purge the active browser account');
 assert.ok(await value("OfflineAudioUI.download(7,"+JSON.stringify(files)+",'Stale browser').then(()=>false,()=>true)"));
 assert.equal(await value("OfflineAudio.list().then(rows=>rows[0]?.owner)"),'2');
 await value("state.user={id:2};state.authEpoch++; OfflineAudioUI.snapshotForLogout().then(OfflineAudioUI.clear).then(()=>true)");
 assert.equal(await value('OfflineAudio.list().then(rows=>rows.length)'),0);
 console.log('The browser cold-opened two synthetic MP3 parts offline, advanced, preserved a sync conflict, synced permitted progress and cleared files on logout.');
})().catch(error=>{console.error(error.message);process.exitCode=1;}).finally(async()=>{
 if(ws)ws.close();server.closeAllConnections();server.close();
 if(edge){
   const stopped=edge.exitCode!==null?Promise.resolve():new Promise(resolve=>edge.once('exit',resolve));
   edge.kill();await Promise.race([stopped,delay(2500)]);
 }
 const resolved=path.resolve(profile);
 if(path.dirname(resolved)===path.resolve(os.tmpdir())&&path.basename(resolved).startsWith('soh-offline-browser-')){
   for(let i=0;i<20;i++){try{fs.rmSync(resolved,{recursive:true,force:true});break;}catch{if(i===19){console.error('Temporary offline browser remains in use');process.exitCode=1;}else await delay(200);}}
 }
});
