import type {Row} from './hub';

// The demo API has no write routes. Keep each visitor's examples in memory.
export function createDemo() {
  const comments:Row[]=[];
  let seen=false;
  let issueState='open';
  let preferences:Row={};
  const titles=new Map<number,Row>();
  const requests=new Map<number,Row>();
  const additions=new Map<number,Set<number>>();
  const organizer=new Map<number,Row>();
  const watches=new Map<number,boolean>();
  function apply(path:string,data:Row) {
    const [route,query]=path.split('?');
    const params=new URLSearchParams(query);
    if(route==='notifications'&&seen)return {...data,unread:0,items:data.items.map((r:Row)=>({...r,isRead:true}))};
    if(route==='issues/1')return {...data,comments:[...comments]};
    if(route==='issues')return {...data,items:data.items.map((i:Row)=>({...i,state:issueState}))};
    if(route==='admin/library/organize')for(const item of data.items)organizer.set(item.id,item);
    if(route.endsWith('/seasons') && data.canAddMissing){
      const chosen=additions.get(Number(route.split('/')[1]));
      return {...data,items:data.items.map((s:Row)=>({...s,coveredByYou:chosen?.has(s.number)}))};
    }
    if(route==='preferences')return {...data,...preferences};
    function decorate(r:Row) {
      if(!r?.catalogId)return r;
      titles.set(r.catalogId,r);
      const req=requests.get(r.catalogId);
      return {...r,watchlisted:watches.get(r.catalogId)??r.watchlisted,
        ...(req?{requestedByYou:true,requestedGlobally:true,requestId:req.id}:{})};
    }
    if(route==='admin/connections/configuration')return {...data,items:[
      {id:'plex',name:'Demo cinema',configured:true,group:'Service status',fields:{url:'https://cinema.invalid'}},
      {id:'qbittorrent',name:'Demo downloads',configured:false,group:'Downloads',fields:{url:'https://downloads.invalid',save_path:'/demo/incoming'}}
    ]};
    if(/^catalog\/\d+$/.test(route)) {
      const item=decorate(data.item);
      return {...data,item,requestId:item.requestId??data.requestId,watchlisted:item.watchlisted};
    }
    if(!['discover','search','requests','watchlist','library'].includes(route))return data;
    let items:Row[]=data.items.map(decorate);
    if(route==='watchlist'){
      items=items.filter(i=>i.watchlisted);
      for(const [id,on] of watches)if(on&&!items.some(i=>i.catalogId===id))items.unshift(decorate(titles.get(id)!));
      const kind=params.get('kind'),q=(params.get('q')||'').toLowerCase();
      const key=(s:string)=>s.toLowerCase().replace(/['‘’ʼ＇]/gu,'').replace(/[.\s]+/gu,' ').trim();
      items=items.filter(i=>(!kind||kind==='all'||i.kind===kind)&&(!q||
        [i.title,i.network,i.studio,...(i.genres||[])].some(v=>key(q)?key(String(v?.name||v||'')).includes(key(q)):String(v||'').includes(q))));
    }
    if(route==='requests' && ['all','waiting'].includes(params.get('status')||'all')){
      const kind=params.get('kind');
      for(const r of requests.values())if((!kind||kind==='all'||kind===r.kind)&&r.title.toLowerCase().includes((params.get('q')||'').toLowerCase()))items.unshift(r);
    }
    return {...data,items,total:items.length};
  }
  function change(path:string,body:Row) {
    const removal=/^admin\/catalog\/(\d+)\/(removal-preview|remove-library)$/.exec(path);
    if(removal){
      const id=Number(removal[1]), item=titles.get(id);
      if(!item)throw Error('Open a sample library title first.');
      if(removal[2]==='remove-library')return {message:'Demo complete. No library files or requests were changed.'};
      const series=item.kind==='tv'||item.kind==='anime';
      const files=series?(id===101?[1]:[1,2,3]).flatMap(season=>
        Array.from({length:id===101?3:10},(_,i)=>({season,name:item.title+' S0'+season+'E'+String(i+1).padStart(2,'0')+'.mkv'}))
      ):[{name:item.title+'.mkv'}];
      return {demo:true,title:item.title,series,files,canDelete:true,retentionDays:7,planId:'sample',requestCount:0};
    }
    if(path==='admin/guides/sample' && body.demo){
      const title=String(body.title).replace(/[._]/g,' ');
      const heights=new Set(Array.from(title.matchAll(/\b(?:4k|(1080|2160|720|576|480)[pi]|(?:1920|3840|1280)\s*[x×]\s*(1080|2160|720))\b/gi),
        match=>match[1]||match[2]||'2160'));
      if(heights.size>1)return {message:'Conflicting resolution labels'};
      const hd=heights.has('1080');
      const formatReview=[
        {name:'Full HD',points:50,failures:hd?[]:[{condition:'Resolution',required:['1080p']}]},
        {name:'Freeleech',points:10,failures:body.indexerFlags.includes('freeleech')?[]:[{condition:'IndexerFlag',required:['Freeleech']}]}
      ];
      const customFormats=formatReview.filter(r=>!r.failures.length).map(r=>({name:r.name,score:r.points}));
      const customFormatScore=customFormats.reduce((total,r)=>total+r.score,0);
      return {message:'Fictional sample only',result:{quality:hd?'1080p':'Other',qualityRank:hd?1:0,customFormatScore,minFormatScore:50,meetsMinimum:customFormatScore>=50,customFormats,formatReview}};
    }
    if(path==='admin/subtitles/translation')return {cues:['El faro sigue encendido.']};
    if(/^admin\/catalog\/\d+\/subtitles\/speech$/.test(path)&&body.video==='demo-video'){
      if(body.track===0)return {content:'Fictional transcript · The lighthouse is still on.'};
      return {demo:true,connection:'fictional',tracks:[{index:0,language:'eng'}]};
    }
    if(/^admin\/catalog\/\d+\/subtitles\/embedded$/.test(path)&&body.video==='demo-video'){
      const samples=['[Waves breaking] The lighthouse is still on.','[Harbor sign] Welcome home.','We filmed this scene at dusk.'];
      if(body.preview===true&&samples[body.track-1])return {sample:samples[body.track-1]};
      if(body.ocr&&body.track===4)return {sample:'Fictional OCR sample. The lighthouse is still on.'};
      return {tracks:[...samples.map((_,i)=>({index:i+1,language:'en',codec:'subrip',hearingImpaired:i===0,forced:i===1,commentary:i===2,exportable:true,readOnly:true})),
        {index:4,language:'en',codec:'hdmv_pgs_subtitle',ocrLanguages:['eng'],readOnly:true}]};
    }
    if(path==='notifications/read'&&body.id===1){seen=true;return {ok:true}}
    if(path==='issues/1/comments'){
      comments.push({body:body.body,byYou:true,created_at:new Date().toISOString()});
      return {ok:true,message:'Demo reply saved for this visit.'};
    }
    if(path==='issues/1/state'){issueState=body.state;return {ok:true,message:'Demo issue updated.'}}
    const operation=/^admin\/catalog\/(\d+)\/organize-(preview|apply)$/.exec(path);
    if(operation){
      const item=organizer.get(Number(operation[1]));
      if(!item)throw Error('Select a sample video first.');
      if(operation[2]==='apply')return {message:'Demo complete. No files were moved or renamed.'};
      const label=item.title+(item.kind==='movie'?' ('+item.year+')':' - S01E01');
      const files=['.mkv','.en.srt'].map(ext=>({from:'Sample/video'+ext,
        to:body.destinationId?'Library/'+item.kind+'/video'+ext:'Sample/'+label+ext}));
      return {title:item.title,planId:'demo-plan',fileCount:files.length,canApply:true,files,message:'Fictional preview. No actual media is used.'};
    }
    if(path.startsWith('admin/subtitles/example/'))return {message:'Demo only. No subtitle checks or downloads started.'};
    if(path==='admin/activity/history/32/reconnect')return {message:'Demo only. The original transfer was found. No download started.'};
    if(path==='admin/video-repair/1'){
      if(body.preview==='demo-preview')return {message:'Demo complete. No library details were changed.'};
      return {preview:'demo-preview',current:{rating:7},changes:{rating:8.2,description:'A lighthouse keeper follows a signal from an abandoned island.'}};
    }
    if(path==='admin/library/bulk-import/preview')return {
      batchId:'sample',matchCount:0,ambiguousCount:0,unmatchedCount:1,total:1,offset:0,limit:20,
      items:[{ordinal:1,state:'unmatched',path:'sample.mkv',detail:'Fictional file for practice'}]
    };
    if(path==='admin/library/bulk-import/sample/1/match'){
      if(body.preview==='sample')return {message:'Demo complete. No files were changed.'};
      const suffix=body.filenamePreset==='Plex'?' {tmdb-4242} [1080p]':body.filenamePreset==='Jellyfin / Emby'?' [tmdbid-4242] [1080p]':'';
      return {title:'Fictional Film',shared:false,preview:'sample',files:[{source:'sample.mkv',destination:'Movies/Fictional Film (2025)/Fictional Film (2025)'+suffix+'.mkv'}]};
    }
    if(path==='admin/provider-catalog/alpine/test')return {ok:true,simulated:true};
    if(path==='admin/video-indexers/test'&&body.id===1)throw Error('Demo simulation. Beacon Index denied API access. Check provider permissions.');
    if(path==='preferences' && typeof body.videoShelves==='string'){
      preferences={videoShelves:body.videoShelves};
      return {ok:true};
    }
    const match=/^catalog\/(\d+)\/watchlist$/.exec(path);
    if(match && titles.has(Number(match[1]))) {
      watches.set(Number(match[1]),!!body.enabled);
      return {ok:true};
    }
    const title=titles.get(body.catalogId);
    if(path==='requests' && body.missingOnly){
      const chosen=additions.get(body.catalogId)??new Set<number>();
      for(const n of body.seasonSelection.seasons)chosen.add(n);
      additions.set(body.catalogId,chosen);
      return {ok:true,message:'Demo request saved for this visit. No downloads will start.'};
    }
    if(path==='requests' && title && !title.inLibrary && !title.requestedByYou) {
      const id=10000+body.catalogId;
      requests.set(body.catalogId,{...title,id,seasonSelection:body.seasonSelection?{...body.seasonSelection,mode:'selected'}:null,importedHistory:true,state:'waiting',owner:'Demo Visitor',mine:true,
        variant:body.profileId===2?'4k':'standard',created_at:new Date().toISOString(),message:'Demo request. No download will start.'});
      return {id,ok:true};
    }
    throw Error('This action is disabled in the demo. No changes were made.');
  }
  return {apply,change};
}
