'use strict';
const test=require('node:test');
const assert=require('node:assert/strict');
const fs=require('node:fs'),path=require('node:path'),vm=require('node:vm');
const source=fs.readFileSync(path.join(__dirname,'../storiesonhand_web/static/video-tools.js'),'utf8');

function fixture(){
  const dialog={open:true},feedback={textContent:''},content={innerHTML:''},calls=[];
  const context={dialogVersion:0,state:{authEpoch:1,user:{id:4},cards:new Map([[8,{title:'Example'}]])},
    document:{addEventListener(){}},icon:()=>'',escape:s=>String(s??''),toast:()=>{},
    $:id=>({'#detail-dialog':dialog,'#episode-feedback':feedback,'#detail-content':content})[id],
    beginDialog:()=>++context.dialogVersion};
  context.api=async(url,options)=>{
    calls.push({url,options});
    return options?{message:'Saved'}:{items:[{number:51,name:'Episode 51',aired:true,requestedByYou:true}],canMonitor:true,total:51,season:1,page:2};
  };
  vm.createContext(context);vm.runInContext(source,context);
  const list={isConnected:true,dataset:{season:'1',page:'2',title:'8',manual:'true'}};
  const button={closest:()=>list,disabled:false,dataset:{episodeToggle:'51',monitored:'false'}};
  return {context,calls,button,list,feedback,content};
}

test('monitor and stop preserve catalog, episode, manual mode and page',async()=>{
  const {context,calls,button,content}=fixture();
  await context.changeEpisodeMonitoring(button);
  assert.deepEqual(JSON.parse(JSON.stringify(calls[0].options.body)),{
    catalogId:8,manual:true,seasonSelection:{seasons:[],episodeSelection:{season:1,page:2,numbers:[51]}}});
  assert.equal(calls[1].url,'/api/catalog/8/episodes?season=1&page=2');
  assert.match(content.innerHTML,/Stop monitoring/);
  button.dataset.monitored='true';await context.changeEpisodeMonitoring(button);
  assert.equal(calls[2].url,'/api/catalog/8/episodes/unmonitor');
  assert.deepEqual(JSON.parse(JSON.stringify(calls[2].options.body)),{season:1,episode:51,page:2});
});

test('double click sends only one change and old response cannot reopen another account dialog',async()=>{
  const {context,button,content}=fixture();let count=0,finish;
  context.api=()=>{count++;return new Promise(resolve=>{finish=resolve;});};
  const pending=context.changeEpisodeMonitoring(button);
  await context.changeEpisodeMonitoring(button);assert.equal(count,1);
  context.state.authEpoch++;finish({message:'Saved'});await pending;
  assert.equal(count,1);assert.equal(content.innerHTML,'');assert.equal(button.disabled,false);
});
