'use strict';
const assert=require('node:assert/strict'),fs=require('node:fs'),path=require('node:path'),vm=require('node:vm');
const {test}=require('node:test');
const root=path.join(__dirname,'../storiesonhand_web/static');
const labels={all:'Everything',movie:'Movies',tv:'TV Shows',anime:'Anime',book:'Books',audiobook:'Audiobooks',manga:'Manga',manhwa:'Manhwa',comic:'Comics',webtoon:'Webtoons'};
async function fixture(save){
 const inputs=Object.keys(labels).filter(kind=>kind!=='all').map(value=>({value,checked:true})),calls=[],state={authEpoch:1,renderId:1,user:{admin:true}},notice={hidden:true,textContent:''},button={disabled:false};let renders=0;
 const form={listeners:{},addEventListener(type,fn){this.listeners[type]=fn;},querySelector(selector){return selector==='[data-media-error]'?notice:button;},querySelectorAll(selector){return selector.endsWith(':checked')?inputs.filter(input=>input.checked):inputs;}};
 const holder={isConnected:true,innerHTML:'',listeners:{},addEventListener(type,fn){this.listeners[type]=fn;},querySelector(){return form;},querySelectorAll(){return inputs;}};
 const context={state,labels,window:{},escape:String,Event,document:{dispatchEvent(){}},cancelSearch(){},renderNavigation(){},toast(){},render(){renders++;},api:async(url,options)=>{calls.push({url,options});return options?save?save(options):{visibleKinds:options.body.visibleKinds,message:'Saved'}:{visibleKinds:inputs.map(input=>input.value)};}};
 vm.createContext(context);vm.runInContext(fs.readFileSync(path.join(root,'media-types-ui.js'),'utf8'),context);
 await context.window.mountMediaTypes(holder,1);
 return {state,holder,form,inputs,notice,calls,button,renders:()=>renders,preset(name){holder.listeners.click({target:{closest:()=>({dataset:{mediaPreset:name}})}});},submit(){return form.listeners.submit({preventDefault(){}});}};
}
test('watch-only preset persists through the administrator endpoint for everyone',async()=>{
 const f=await fixture();f.preset('watch');assert.deepEqual(f.inputs.filter(input=>input.checked).map(input=>input.value),['movie','tv','anime']);
 await f.submit();const saved=f.calls[1];assert.equal(saved.url,'/api/admin/media-types');assert.equal(saved.options.method,'PUT');
 assert.deepEqual(Array.from(saved.options.body.visibleKinds),['movie','tv','anime']);assert.equal(f.renders(),1);
});
test('reading-only and restore-everything presets remain distinct',async()=>{
 const f=await fixture();f.preset('reading');assert.deepEqual(f.inputs.filter(input=>input.checked).map(input=>input.value),['book','audiobook','manga','manhwa','comic','webtoon']);
 f.preset('all');assert.equal(f.inputs.filter(input=>input.checked).length,9);
 for(const input of f.inputs)input.checked=false;await f.submit();assert.equal(f.calls.length,1);assert.equal(f.notice.hidden,false);
});
test('a lost administrator role prevents a stale form from saving',async()=>{
 const f=await fixture();f.state.user.admin=false;await f.submit();assert.equal(f.calls.length,1);
});
test('late save responses cannot change the next signed-in account',async()=>{
 let resolve;const pending=new Promise(done=>resolve=done),f=await fixture(()=>pending);const saving=f.submit();f.state.authEpoch++;
 resolve({visibleKinds:['movie'],message:'Saved'});await saving;assert.equal(f.renders(),0);assert.equal(f.state.visibleMediaKinds,undefined);
});
test('hidden reading types remove the empty group and reader links without expanding account access',()=>{
 const source=fs.readFileSync(path.join(root,'app.js'),'utf8'),nodes=new Map();
 const state={view:'home',kind:'all',visibleMediaKinds:['movie','tv','anime'],contentPolicy:{allowedKinds:['movie','book']},readingLibraries:[{name:'Fictional Reader',provider:'kavita',url:'https://reader.example.invalid'}]};
 const node=key=>{if(!nodes.has(key))nodes.set(key,{innerHTML:'',dataset:{},querySelector(){return null;},append(){}});return nodes.get(key);};
 const context={state,labels,$:node,document:{querySelectorAll:()=>[]},icon:()=>'',escape:String};vm.createContext(context);
 vm.runInContext(source.slice(source.indexOf('const availableKinds='),source.indexOf('let searchTimer'))+'\n'+source.slice(source.indexOf('function navLink('),source.indexOf('\nfunction navigate('))+';this.kinds=availableKinds;this.paint=renderNavigation;',context);
 assert.deepEqual(Array.from(context.kinds()),['movie']);context.paint();const sidebar=node('#sidebar').innerHTML;
 assert.doesNotMatch(sidebar,/data-sidebar-group="read"|Fictional Reader|Free books/);assert.match(sidebar,/Free films/);
});
