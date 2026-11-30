'use strict';
const assert=require('node:assert/strict'),fs=require('node:fs'),path=require('node:path'),vm=require('node:vm');
const {test}=require('node:test');
async function fixture(step,configured){
 const nodes=new Map(),calls=[],state={authEpoch:1,renderId:1,demo:false};let navigated;
 function node(selector){if(!nodes.has(selector))nodes.set(selector,{isConnected:true,innerHTML:'',textContent:'',disabled:false,checked:false,listeners:{},addEventListener(type,fn){this.listeners[type]=fn;},querySelector:node});return nodes.get(selector);}
 const holder=node('#onboarding'),content=node('[data-onboarding-content]');
 const context={state,window:{scrollTo(){}},document:{querySelector:node},settingsPage:()=>'',escape:String,labels:{movie:'Movies',tv:'TV Shows',anime:'Anime',book:'Books',audiobook:'Audiobooks',manga:'Manga',manhwa:'Manhwa',comic:'Comics',webtoon:'Webtoons'},toast(){},render(){},navigate(where){navigated=where;},api:async(url,options)=>{calls.push({url,options});return url==='/api/admin/setup'?{step,connections:[{id:'tmdb',name:'TMDB',configured},{id:'prowlarr',name:'Prowlarr',configured:false}],folders:[],downloadsEnabled:false}:{};}};
 vm.createContext(context);vm.runInContext(fs.readFileSync(path.join(__dirname,'../storiesonhand_web/static/onboarding-ui.js'),'utf8'),context);
 await context.window.mountOnboarding({innerHTML:''},1);
 return {node,holder,content,calls,state,navigated:()=>navigated};
}
test('catalog setup presents direct TMDB instructions before download services',async()=>{
 const f=await fixture(1,false);assert.match(f.content.innerHTML,/Required for movies, TV &amp; anime|Required for movies, TV & anime/);
 assert.match(f.content.innerHTML,/https:\/\/www.themoviedb.org\/settings\/api/);
 assert.match(f.content.innerHTML,/API Read Access Token/);assert.match(f.content.innerHTML,/Connect TMDB/);
 assert.ok(f.content.innerHTML.indexOf('Connect TMDB')<f.content.innerHTML.indexOf('Downloads & other catalogs'));
});
test('review cannot silently skip TMDB, but explicit reading-only completion works',async()=>{
 const f=await fixture(4,false),finish=f.node('[data-setup-next]'),skip=f.node('[data-skip-video]');
 assert.equal(finish.disabled,true);await finish.listeners.click({target:finish});assert.equal(f.calls.length,1);
 skip.checked=true;skip.listeners.change();assert.equal(finish.disabled,false);
 await finish.listeners.click({target:finish});const saved=f.calls.find(call=>call.url.endsWith('/finish'));
 assert.equal(saved.options.body.skipVideoCatalog,true);assert.equal(f.navigated(),'home');
});
test('configured video setup finishes normally without a skip flag',async()=>{
 const f=await fixture(4,true),finish=f.node('[data-setup-next]');assert.equal(finish.disabled,false);
 await finish.listeners.click({target:finish});const saved=f.calls.find(call=>call.url.endsWith('/finish'));
 assert.equal(Object.hasOwn(saved.options.body,'skipVideoCatalog'),false);assert.equal(f.navigated(),'home');
});
test('an account change prevents an obsolete finish action',async()=>{
 const f=await fixture(4,true);f.state.authEpoch++;await f.node('[data-setup-next]').listeners.click({target:f.node('[data-setup-next]')});
 assert.equal(f.calls.length,1);
});
