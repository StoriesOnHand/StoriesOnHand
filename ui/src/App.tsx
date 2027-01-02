import { ImportDialog } from './components/ImportDialog';
import {WelcomeCategories} from './components/CategoryPicker';
import React from 'react';
import {ChevronDown,ListFilter} from 'lucide-react';
import './components/Discover.css';
import './components/Redesign.css';
import {Dashboard} from './components/Dashboard';
import { useState, useEffect, useCallback, useRef } from 'react';
import type { AppView, InterfaceMode, IssueItem, MediaItem, MediaKind, SettingsTab, ToastMessage, WantedItem } from './types/glassarr';
import { viewSessionFor, allowed, api, loadView, search, toMedia, visible } from './api';
import { readRoute, routePath, type Filter, type Route } from './navigation';
import { transferQueue, requestItem, calendarEvents, shelfKind, shelves, chosenShelves, issueTypes, kinds, preferenceUpdate, rows, text, validId, type Row } from './hub';
import { MediaPoster } from './components/MediaPoster';
import { AppShell } from './components/AppShell';
import { CommandPalette } from './components/CommandPalette';
import { DiscoverView } from './components/DiscoverView';
import { RequestDialog } from './components/RequestDialog';
import {MissingRequests} from './missingRequests';
import { ToastContainer } from './components/Toast';


// Start the route module and its data together. Only cache code, never household data.
function page<Props extends object>(load:()=>Promise<React.ComponentType<Props>>){
  let component:React.ComponentType<Props>|undefined;
  let pending:Promise<void>|undefined;
  const preload=()=>pending??=load().then(value=>{component=value}).catch(error=>{pending=undefined;throw error});
  function Page(props:Props){
    const Component=component;
    if(!Component)throw preload();
    return <Component {...props}/>;
  }
  return Object.assign(Page,{preload});
}
const SettingsView = page(() => import('./components/SettingsView').then(m => m.SettingsView));
const Removal = React.lazy(() => import('./components/Setup').then(m => ({default: m.Removal})));
const Setup = React.lazy(() => import('./components/Setup').then(m => ({default: m.Setup})));
const LocalSubtitles = React.lazy(() => import('./components/LocalSubtitles').then(m => ({default: m.LocalSubtitles})));
const EpisodeOrder = React.lazy(() => import('./components/EpisodeOrder').then(m => ({default: m.EpisodeOrder})));
const MediaDetailView = page(() => import('./components/MediaDetailView').then(m => m.MediaDetailView));
const WantedView = page(() => import('./components/WantedView').then(m => m.WantedView));
const IssuesView = page(() => import('./components/IssuesView').then(m => m.IssuesView));
const RequestsView = page(() => import('./components/RequestsView').then(m => m.RequestsView));
const ReleasesView = page(() => import('./components/ReleasesView').then(m => m.ReleasesView));
const CalendarView = page(() => import('./components/CalendarView').then(m => m.CalendarView));
const LibraryView = page(() => import('./components/LibraryView').then(m => m.LibraryView));

const screens:Record<string,{preload:()=>Promise<void>}|undefined>={requests:RequestsView,library:LibraryView,watchlist:LibraryView,calendar:CalendarView,settings:SettingsView,wanted:WantedView,issues:IssuesView,detail:MediaDetailView,releases:ReleasesView};

class ViewLoader extends React.Component<React.PropsWithChildren, {failed:boolean}> {
  state = {failed:false};
  static getDerivedStateFromError() { return {failed:true}; }
  render() {
    if (this.state.failed) return <div role="alert">
      This page could not load. Check your connection or reload to get the latest version.
      <button className={actionStyle} onClick={() => location.reload()}>Reload</button>
    </div>;
    return <React.Suspense fallback={<p role="status">Loading…</p>}>{this.props.children}</React.Suspense>;
  }
}

type Data = Awaited<ReturnType<typeof loadView>>;
const currentRoute = () => readRoute(new URL(location.href));
const message = (e:unknown) => e instanceof Error ? e.message : 'Could not reach Stories on Hand.';
const actionStyle = 'rounded-xl px-4 py-2.5 text-primary border border-primary/30 bg-primary/10 hover:bg-primary/20 disabled:opacity-60';

export default function App() {
  const [simple,setSimple]=useState(false);
  const [session, setSession] = useState<Row>();
  const [preferences, setPreferences] = useState<Row>();
  const [error,setError] = useState('');
  useEffect(() => {
    const controller = new AbortController();
    async function start() {
      // Only fetch public component code here. Account data waits for the session.
      void screens[currentRoute().view]?.preload().catch(()=>undefined);
      const active = await api('session?include=preferences',controller.signal);
      if (!active.user) { location.replace('/login'); return; }
      const prefs = active.preferences ?? await api('preferences',controller.signal);
      if (!controller.signal.aborted) { setSimple(active.user.admin===true && sessionStorage.getItem('simple-view')===String(active.user.id)); setSession(active); setPreferences(prefs); }
    }
    start().catch(e=>{if (!controller.signal.aborted) setError(message(e));});
    return ()=>controller.abort();
  },[]);
  const viewSession=React.useMemo(()=>session && viewSessionFor(session,simple),[session,simple]);
  if (!viewSession || !session || !preferences) return <main className="grid min-h-screen place-items-center text-on-surface p-6"><div role="status">
    {error || 'Loading Stories on Hand…'} {error && <button className={actionStyle} onClick={()=>location.reload()}>Try again</button>}
  </div></main>;
  if(session.user.admin && (location.pathname==='/setup'||new URLSearchParams(location.search).get('setup')==='1'||(session.setupRequired&&!sessionStorage.getItem('setup-later'))))return <ViewLoader><Setup csrf={session.csrf} user={session.user} preferences={preferences}/></ViewLoader>;
  function changeView(mode:InterfaceMode) {
    if(mode==='simple') sessionStorage.setItem('simple-view',String(session!.user.id));
    else sessionStorage.removeItem('simple-view');
    setSimple(mode==='simple');
  }
  return <Hub key={simple?'simple':'default'} onChangeView={session.user.admin===true?changeView:undefined} session={viewSession} preferences={preferences} onPreferences={setPreferences} />;
}

function Hub({session,preferences,onPreferences,onChangeView}:{onChangeView?:(mode:InterfaceMode)=>void;session:Row;preferences:Row;onPreferences:(p:Row)=>void}) {
  const user = session.user;
  const [requestedRoute,setRoute] = useState(currentRoute);
  const route:Route = React.useMemo(():Route=>user.admin ? requestedRoute :
    ['dashboard','wanted','releases'].includes(requestedRoute.view) ? {...requestedRoute,view:'discover',tab:'general'} :
    {...requestedRoute,tab:requestedRoute.tab==='updates'?'updates':'general'},[user.admin,requestedRoute]);
  const {view:activeView,kind:kindFilter,term} = route;
  const activeSettingsTab = route.tab;
  const [depth,setDepth] = useState(1);
  const libraryPage=useRef<{session:typeof session;route:typeof route;revision:number;depth:number;continuation:Data['continuation']}|null>(null);
  const [draft,setDraft]=useState<{id:string;title:string;episode?:Row;series?:boolean}>();
  const [selectedJob,setSelectedJob] = useState(0);
  const [weekState,setWeekState]=useState<'loading'|'ready'|'failed'>('loading');
  const [week,weekChanged]=useState<ReturnType<typeof calendarEvents>>([]);
  const [revision,setRevision] = useState(0);
  const [snapshot,setSnapshot] = useState<{key:string;data:Data}>();
  const [loading,setLoading] = useState(true);
  const [failure,setFailure] = useState('');
  const [commandOpen, setCommandOpen] = useState(false);
  const [demoRemoved,setDemoRemoved]=useState<string[]>([]);
  const [toasts, setToasts] = useState<ToastMessage[]>([]);
  const [matchedQuery,doneSearching]=useState('');
  const [matches,setMatches] = useState<Row[]>();
  const [saved,setSaved] = useState(false);
  const [saving,setSaving] = useState(false);
  const [source,setSource] = useState<WantedItem>();
  const saveTimer = useRef<number>(0);
  const sequence = useRef(0);
  const pending = useRef(new Set<string>());
  const popup = useRef<AbortController | null>(null);
  const key = routePath(route);
  const [removal, setRemoval] = useState<{key:string;item:MediaItem}>();
  React.useEffect(()=>setRemoval(undefined),[key, user.admin]);
  const baseData = snapshot?.key === key ? snapshot.data : undefined;
  const [charts,showCharts]=useState<{snapshot:typeof snapshot;lists:Record<string,MediaItem[]>;local:boolean}>();
  const currentCharts=charts?.snapshot===snapshot?charts:undefined;
  const [samples,setSamples]=useState<{session:Row;list:ReturnType<typeof requestItem>[]}>();
  const data=React.useMemo(()=>{
    const merged=baseData&&currentCharts?{...baseData,media:[...new Map([...baseData.media,...Object.values(currentCharts.lists).flat()].map(item=>[item.id,item])).values()]}:baseData;
    const live=samples?.session===session?samples.list:undefined;
    const byRequest=new Map(live?.map(r=>[r.id,r.transfers]));
    const updateTransfer=(r:ReturnType<typeof requestItem>)=>live?{...r,transfers:byRequest.get(r.id)??[]}:r;
    return merged&&live?{...merged,transfers:transferQueue(live),
      requests:merged.requests.map(updateTransfer),activity:merged.activity&&updateTransfer(merged.activity)}:merged;
  },[baseData,currentCharts,samples,session]);
  // The live poll owns the queue from mount. Only fall back to request history after a poll failure.
  const queueFallback=useRef(false);
  useEffect(()=>{
    const controller=new AbortController();
    let timer=0,running=false;
    async function poll(){
      timer=0;
      if(running||document.hidden||controller.signal.aborted)return;
      running=true;
      let delay=6000;
      try{
        const response=await api('requests/transfers'+(allowed(user,'requests.view')?'?scope=all':''),controller.signal);
        if(controller.signal.aborted)return;
        const list=rows(response.items).map(r=>requestItem(r,false));
        queueFallback.current=false;
        setSamples({session,list});
        if(list.length)delay=2000;
      }catch{if(!controller.signal.aborted){queueFallback.current=true;setSamples(undefined)}}
      running=false;
      if(!document.hidden&&!controller.signal.aborted)timer=window.setTimeout(poll,delay);
    }
    const resume=()=>{if(!document.hidden&&!timer)void poll()};
    const visibleAgain=()=>{if(document.hidden){clearTimeout(timer);timer=0}else resume()};
    document.addEventListener('visibilitychange',visibleAgain);
    void poll();
    return ()=>{controller.abort();clearTimeout(timer);document.removeEventListener('visibilitychange',visibleAgain)};
  },[session,user]);
  useEffect(()=>{
    if(!baseData||activeView!=='discover'||term||route.shelf)return;
    const ctrl=new AbortController();
    async function chart(name:string){
      try{
        const r=await api('discover/spotlight?chart='+name+'&kind='+kindFilter,ctrl.signal);
        if(ctrl.signal.aborted||!r.source)return;
        const list=toMedia(rows(r.items),session,baseData!.watched);
        showCharts(prev=>({snapshot,local:r.source==='cinemeta',lists:{...(prev?.snapshot===snapshot?prev?.lists:{}),[name]:list}}));
      }catch{ /* Main catalog remains usable if the chart provider is offline. */ }
    }
    void Promise.all([chart('trending'),chart('recent')]).then(()=>{if(!ctrl.signal.aborted)void chart('top')});
    return ()=>ctrl.abort();
  },[snapshot,session,key]);
  const refresh = useCallback(()=>setRevision(n=>n+1),[]);
  // Schedule after the last response, so slow servers never accumulate polls.
  useEffect(()=>{
    if(loading)return;
    const detail=baseData?.activity;
    if(activeView==='detail' && detail && (detail.searchingCount||detail.queuedCount||detail.transfers.length)){
      const timer=window.setTimeout(()=>{if(!document.hidden)refresh()},8000);
      return ()=>window.clearTimeout(timer);
    }
    if(activeView!=='requests')return;
    const busy=baseData?.transfers.length || baseData?.requests.some(r=>r.searchingCount||r.queuedCount||r.transfers.length);
    const timer=window.setTimeout(()=>{if(!document.hidden)refresh()},busy||route.requestStatus==='searching'?8000:30000);
    return ()=>window.clearTimeout(timer);
  },[activeView,loading,baseData,refresh,route.requestStatus]);
  const toast = useCallback((message:string,tone:ToastMessage['tone']='success',undo?:()=>void)=>{
    const id = ++sequence.current;
    setToasts(prev=>[...prev.slice(-2),{id,message,tone,undo}]);
    setTimeout(()=>setToasts(prev=>prev.filter(t=>t.id!==id)),5000);
  },[]);
  // Global Cmd+K / Ctrl+K shortcut for Command Palette
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'k') {
        e.preventDefault();
        if (e.repeat || (!commandOpen && document.querySelector('dialog[open]'))) return;
        setCommandOpen((prev) => !prev);
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [commandOpen]);

  useEffect(()=>{
    const onHistory = () => {setRoute(currentRoute());setDepth(history.state?.depth ?? 1);setCommandOpen(false);setSource(undefined);};
    const onFocus = () => { if (document.visibilityState==='visible') refresh(); };
    const timer = window.setInterval(()=>{if (!document.hidden && ['discover','library','watchlist','detail','wanted','releases'].includes(activeView)) refresh();},60000);
    window.addEventListener('popstate',onHistory);
    window.addEventListener('focus',onFocus);
    window.addEventListener('pageshow',onFocus);
    return ()=>{clearInterval(timer);window.removeEventListener('popstate',onHistory);window.removeEventListener('focus',onFocus);window.removeEventListener('pageshow',onFocus);};
  },[refresh,activeView]);
  useEffect(()=>()=>{clearTimeout(saveTimer.current);popup.current?.abort();},[]);
  useEffect(()=>{
    if (!commandOpen) { popup.current?.abort(); setMatches(undefined); }
  },[commandOpen]);
  useEffect(()=>{
    const controller = new AbortController();
    setLoading(true); setFailure('');
    const last=libraryPage.current;
    const resume=last&&last.session===session&&last.route===route&&last.revision===revision&&last.depth+1===depth?last.continuation:undefined;
    libraryPage.current=null;
    Promise.all([
      loadView(session,route,depth,controller.signal,selectedJob,resume,!queueFallback.current),
      screens[activeView]?.preload()
    ]).then(([data])=>{
      if (!controller.signal.aborted){
        if(data.continuation)libraryPage.current={session,route,revision,depth,continuation:data.continuation};
        setSnapshot({key,data});
      }
    }).catch(e=>{if (!controller.signal.aborted) setFailure(message(e));})
      .finally(()=>{if (!controller.signal.aborted) setLoading(false);});
    return ()=>controller.abort();
  },[session,route,depth,revision,key,selectedJob,activeView]);

  useEffect(()=>{
    if(activeView!=='discover'||!data||term)return;
    const ctrl=new AbortController();
    weekChanged([]);
    setWeekState('loading');
    const timer=window.setTimeout(async()=>{
      const events:Row[]=[];
      try {
        for(let page=1;page<=10000&&!ctrl.signal.aborted;page++){
          const r=await api('calendar?days=7'+(page===1?'':'&page='+page),ctrl.signal);
          if(ctrl.signal.aborted)return;
          events.push(...rows(r.items));
          weekChanged(calendarEvents(events).filter(e=>visible(session).includes(e.kind)));
          if(!r.hasMore||r.page!==page)break;
        }
        if(!ctrl.signal.aborted)setWeekState('ready');
      } catch {
        if(!ctrl.signal.aborted)setWeekState('failed');
      }
    },0);
    return ()=>{window.clearTimeout(timer);ctrl.abort()};
  },[activeView,session,!!data,term]);
  const navigate = (next:Route) => {
    history.replaceState({...history.state,depth},'',location.href);
    history.pushState({fromHub:true,depth:1},'',routePath(next));
    setCommandOpen(false); setSource(undefined);setFailure('');setLoading(true);setDepth(1);setRoute(next);
    document.querySelector('main')?.scrollTo(0,0); window.scrollTo(0,0);
  };
  const handleNavigate = (view:AppView,opts?:{kind?:Filter;settingsTab?:SettingsTab}) => navigate({view,kind:opts?.kind ?? 'all',tab:opts?.settingsTab ?? 'general',term:''});
  const setKindFilter = (kind:Filter) => navigate({...route,kind,shelf:undefined});
  const handleSelectMedia = (id:string) => {
    if (validId(Number(id))) navigate({view:'detail',kind:kindFilter,selected:id,term:'',tab:'general'});
  };
  const showSearch = (query:string) => navigate({view:'discover',kind:'all',term:query,tab:'general'});
  const searchPopup = useCallback((query:string)=>{
    popup.current?.abort();doneSearching('');
    if (query.length < 2) {setMatches(undefined);return;}
    const controller = new AbortController(); popup.current = controller;
    search(query,'all',controller.signal).then(items=>{if (!controller.signal.aborted){setMatches(items);doneSearching(query);}})
      .catch(e=>{if (!controller.signal.aborted) {setMatches([]);doneSearching(query);toast(message(e),'warning');}});
  },[toast]);

  const post = (path:string,body:Row) => api(path,undefined,{csrf:session.csrf,body});
  async function change(path:string,body:Row,success:string,method:'POST'|'DELETE'='POST',undo?:()=>void) {
    const id = `${method}:${path}:${JSON.stringify(body)}`;
    if (pending.current.has(id)) return false;
    pending.current.add(id);
    try {
      const result = await api(path,undefined,{csrf:session.csrf,body,method});
      toast(text(result.message) || success,"success",undo);return true;
    } catch(e) {toast(message(e),'warning');return false;}
    finally {pending.current.delete(id);refresh();}
  }
  const save = async (patch:Row) => {
    if (pending.current.has('preferences')) return;
    pending.current.add('preferences'); setSaving(true);setSaved(false);
    try {
      const update = preferenceUpdate(await api('preferences'), patch);
      await post('preferences',update);
      const prefs = await api('preferences');
      if (Object.entries(update).some(([k,v])=>prefs[k]!==v)) throw Error('The setting was not saved.');
      onPreferences(prefs);setSaved(true);clearTimeout(saveTimer.current);
      saveTimer.current = window.setTimeout(()=>setSaved(false),2500);
    } catch(e) {toast(message(e),'warning');}
    finally {pending.current.delete('preferences');setSaving(false);}
  };
  const handleToggleWatchlist = (id:string) => {
    const item = data?.media.find(i=>i.id===id);
    if (item) void change(`catalog/${id}/watchlist`,{enabled:!item.watchlisted},item.watchlisted?'Removed from watchlist':'Added to watchlist','POST',
      ()=>void change(`catalog/${id}/watchlist`,{enabled:item.watchlisted},'Watchlist restored.'));
  };
  const handleRequestMedia = (id:string) => {
    const item = data?.media.find(i=>i.id===id);
    if (!item?.canRequest || item.cardState!=='requestable') {toast('Refresh the title to check request availability.','warning');return;}
    if(user.admin||item.kind!=='movie'){setDraft({id,title:item.title,series:item.kind!=='movie'});return}
    void change('requests',{catalogId:Number(id)},'Request submitted.').then(ok=>{if(ok)handleNavigate('requests')});
  };
  const handleToggleMonitor = (id:string) => {
    const item = data?.media.find(i=>i.id===id);
    if (item?.canMonitor) void change(`admin/titles/${id}/monitor`,{policy:item.monitored?'none':'all',monitorNew:item.monitored?'none':'all'},'Monitoring updated.');
  };
  const handleToggleEpisodeMonitor = (id:string,episode:import('./types/glassarr').Episode) => {
    if (data?.selectedMedia?.id!==id || !episode.canMonitor) return;
    const {season,number,page} = episode;
    if (episode.monitored) {
      if (confirm(`Stop monitoring S${season}E${number}?`)) {
        void change(`catalog/${id}/episodes/unmonitor`,{season,episode:number,page},'Monitoring stopped.');
      }
    } else if(user.admin){
      setDraft({id,title:`${data.selectedMedia.title} · S${season}E${number}`,episode:{seasons:[],episodeSelection:{season,page,numbers:[number]}}});
    } else if (confirm(`Request S${season}E${number} for your account?`)) {
      void change('requests',{catalogId:Number(id),seasonSelection:{seasons:[],episodeSelection:{season,page,numbers:[number]}}},'Episode requested.');
    }
  };
  const decide = (id:string,decision:string) => {
    if (data?.requests.some(r=>r.id===id && r.status==='pending' && r.canManage)) void change(`admin/requests/${id}/decision`,{decision},'Request updated.');
  };
  const handleApproveRequest = (id:string)=>decide(id,'approved');
  const handleDeclineRequest = (id:string)=>decide(id,'declined');
  const handleCreateRequest = ()=>setCommandOpen(true);
  const handleReportIssueFromDetail = (item:MediaItem)=>navigate({view:'issues',report:item.id,kind:'all',tab:'general',term:''});
  const handleToggleResolveIssue = (id:string) => {
    const issue = data?.issues.find(i=>i.id===id);
    if (issue && allowed(user,'issues.resolve')) void change(`issues/${id}/state`,{state:issue.status==='open'?'resolved':'open'},'Issue updated.');
  };
  const handleCreateIssue = ({catalogId,category,description}:{catalogId:number;category:IssueItem['category'];description:string}) =>
    change('issues',{catalogId,type:issueTypes[category],body:description},'Issue reported.');
  const handleGrabRelease = (id:string)=>{
    const rel = data?.releases.find(r=>r.id===id);
    if (!rel?.selectable || rel.grabbed) return;
    const [jobId,releaseId] = id.split(':').map(Number);
    if (validId(jobId) && validId(releaseId) && confirm(`Select ${rel.title} for download?`)) void change(`admin/jobs/${jobId}/select`,{releaseId},'Release selected.');
  };
  const handleSearchWanted = (ids:string[])=>{
    const wanted = data?.wanted.filter(i=>ids.includes(i.id)) ?? [];
    if (wanted.length && wanted.every(i=>i.tab===wanted[0].tab)) void change('wanted/search',{jobIds:wanted.map(i=>Number(i.id)),upgrades:wanted[0].tab==='cutoff'},'Search scheduled.');
  };
  const handleUpgrade = async (id:string)=>{
    try {
      const jobIds:number[]=[];
      for(let page=1;page<=5;page++){
        const results=await api(`wanted/cutoff?per_page=100&catalog_id=${encodeURIComponent(id)}&page=${page}`);
        jobIds.push(...rows(results.items).filter(r=>String(r.catalogId)===id && validId(r.jobId)).map(r=>r.jobId));
        if(!results.hasMore)break;
        if(page===5){toast('Select up to 500 episodes at a time in Wanted.','warning');return;}
      }
      if (!jobIds.length) {toast('No eligible upgrades for this title.','primary');return;}
      await change('wanted/search',{jobIds,upgrades:true},'Upgrade check scheduled.');
    } catch(e) {toast(message(e),'warning');}
  };
  const signOut = async ()=>{
    try {await post('logout',{}); sessionStorage.removeItem('simple-view'); location.replace('/login');} catch(e) {toast(message(e),'warning');}
  };
  const interfaceMode:InterfaceMode = user.admin ? 'pro' : 'simple';
  const enabledKinds = Object.fromEntries(kinds.map(k=>[k,visible(session).includes(k)])) as Record<MediaKind,boolean>;
  const state = {media:data?.media ?? [],releases:data?.releases ?? [],transfers:data?.transfers ?? [],requests:data?.requests ?? [],
    calendar:data?.calendar ?? [],issues:data?.issues ?? [],wanted:data?.wanted ?? [],interfaceMode,enabledKinds};
  const selectedMedia = data?.selectedMedia;
  const pendingRequestsCount = state.requests.filter((r) => r.status === 'pending').length;
  const openIssuesCount = state.issues.filter((i) => i.status === 'open').length;

  return (
    <>
      {draft && (user.admin||draft.series) && <RequestDialog admin={user.admin} series={!!draft.series} id={draft.id} title={draft.title} close={()=>setDraft(undefined)}
        submit={async options=>{
          const ok=await change('requests',{catalogId:Number(draft.id),...options,...(draft.episode?{seasonSelection:draft.episode}:{})},'Request submitted.');
          if(ok){setDraft(undefined);handleNavigate('requests')}
          return ok;
        }}/>}
      <MissingRequests.Provider value={async (id,seasons,savedSeries)=>{
        const ok=await change('requests',{catalogId:Number(id),missingOnly:true,savedSeries,seasonSelection:{seasons}},'Missing episodes requested.');
        if(ok)handleNavigate('requests');
        return ok;
      }}>
      <AppShell
        activeView={activeView}
        userName={text(user.name) || text(user.username)}
        activeSettingsTab={activeSettingsTab}
        kindFilter={kindFilter}
        interfaceMode={state.interfaceMode}
        enabledKinds={state.enabledKinds}
        pendingRequestsCount={pendingRequestsCount}
        wantedCount={state.wanted.length}
        openIssuesCount={openIssuesCount}
        transfers={state.transfers}
        onNavigate={handleNavigate}
        onChangeKindFilter={setKindFilter}
        onToggleInterfaceMode={onChangeView}
        onOpenCommandPalette={() => setCommandOpen(true)}
      >

        {session.demo && <aside className="flex flex-wrap items-center gap-x-3 gap-y-1 mb-3 text-xs text-on-surface-variant">
          <strong className="text-primary">Demo · {interfaceMode==='pro'?'Pro':'Simple'}</strong>
          <span className="hidden sm:inline">Use fictional data only. Try Ctrl+K or ⌘K to search.</span>
          <button className="ml-auto underline" onClick={()=>location.assign('/discover')}>Reset demo</button>
        </aside>}
        {user.admin&&activeView==='settings'&&<button className="text-primary mb-3 lg:hidden" onClick={()=>handleNavigate('dashboard')}>Open dashboard →</button>}
        {user.admin&&activeView==='dashboard'&&<Dashboard requests={state.requests} approve={handleApproveRequest} decline={handleDeclineRequest} stale={!!failure||loading} demo={!!session.demo}/>}
        {activeView==='discover'&&!term&&!session.demo&&preferences.videoShelves==null&&<WelcomeCategories save={save} busy={saving}/>}
        {failure && <p role="alert" className="glass-panel p-4 mb-5 rounded-2xl text-error">{failure} <button className={actionStyle} onClick={refresh}>Try again</button></p>}
        {data?.warnings.map(w=><p role="alert" className="text-sm text-tertiary my-2" key={w}>{w}</p>)}
        {!data && loading && <p role="status" className="text-sm text-on-surface-variant">Loading…</p>}
        {data && <ViewLoader key={activeView}>
        {term && activeView === 'discover' && <div className="flex flex-wrap gap-3 items-center justify-between mb-5">
          <h1 className="text-xl font-display break-words min-w-0">Search results for “{term}”</h1>
          <button className={actionStyle} onClick={()=>handleNavigate('discover')}>Clear search</button>
        </div>}
        {activeView === 'discover' && !state.media.length && <div className="glass-panel rounded-2xl p-6 mb-6">
          <h2 className="font-display text-lg">{term ? 'No matching titles' : 'No titles to show yet'}</h2>
          <button className={actionStyle+' mt-3'} onClick={()=>setCommandOpen(true)}>Search titles</button>
        </div>}
        {term&&activeView==='discover'&&<section aria-label="Search results" className="grid grid-cols-2 sm:grid-cols-3 md:grid-cols-4 xl:grid-cols-6 gap-4">
          {state.media.map(item=><button key={item.id} className="text-left min-w-0 self-start" onClick={()=>handleSelectMedia(item.id)}>
            <div className="aspect-[2/3] rounded-xl overflow-hidden bg-surface-container"><MediaPoster src={item.posterUrl} alt="" title={item.title}/></div>
            <strong className="block mt-2 line-clamp-2">{item.title}</strong><span className="text-xs text-on-surface-variant">{item.year} · {item.kind==='movie'?'Movie':item.kind==='tv'?'TV':'Anime'}</span>
          </button>)}
        </section>}
        {activeView === 'discover' && !term && (
          <DiscoverView
            categories={<>
          {chosenShelves(preferences).length>0&&<label><ListFilter size={17}/><span>{shelves[route.shelf||'']||'Categories'}</span><ChevronDown size={15}/>
            <select aria-label="Browse categories" value={route.shelf||''} onChange={event=>{
              const k=event.target.value;
              navigate({view:'discover',tab:'general',term:'',kind:shelfKind(k),shelf:k||undefined});
            }}>
              {['',...chosenShelves(preferences)].map(k=><option key={k} value={k}>{shelves[k]||'Browse all'}</option>)}
            </select>
          </label>}
            </>}
            key={key}
            charts={currentCharts?.lists}
            local={currentCharts?.local}
            media={baseData?.media??[]}
            releases={user.admin?state.releases:[]}
            transfers={state.transfers}
            requests={state.requests}
            calendar={week} weekState={weekState}
            kindFilter={kindFilter}
            interfaceMode={state.interfaceMode}
            enabledKinds={state.enabledKinds}
            onSelectMedia={handleSelectMedia}
            onToggleWatchlist={handleToggleWatchlist}
            onGrabRelease={handleGrabRelease}
            onRequestMedia={handleRequestMedia}
            onApproveRequest={handleApproveRequest}
            onNavigate={handleNavigate}
          />
        )}

        {(activeView === 'library' || activeView === 'watchlist') && (
          <LibraryView key={key}
            onRemove={user.admin && !session.demo ? item=>setRemoval({key,item}) : undefined}
            initialSearch={term}
            onSearch={q=>navigate({...route,term:q.trim().slice(0,150)})}
            mode={activeView === 'watchlist' ? 'watchlist' : 'library'}
            media={state.media}
            kindFilter={kindFilter}
            enabledKinds={state.enabledKinds}
            onChangeKindFilter={setKindFilter}
            onSelectMedia={handleSelectMedia}
            onToggleWatchlist={handleToggleWatchlist}
            onToggleMonitor={handleToggleMonitor}
            onRequestUpgrade={handleUpgrade}
          />
        )}

        {activeView === 'detail' && selectedMedia && (
          <MediaDetailView key={'MediaDetailView:'+selectedMedia.id}
            item={selectedMedia} activity={data?.activity} stale={!!failure}
            releases={user.admin?state.releases:[]}
            onRequest={handleRequestMedia}
            onBack={() => history.state?.fromHub ? history.back() : handleNavigate('discover')}
            onToggleWatchlist={handleToggleWatchlist}
            onToggleMonitor={handleToggleMonitor}
            onToggleEpisodeMonitor={handleToggleEpisodeMonitor}
            onGrabRelease={handleGrabRelease}
            onReportIssue={handleReportIssueFromDetail}
          />
        )}

        {activeView==='library' && user.admin && !session.demo && removal?.key===key &&
          <Removal key={removal.item.id} id={removal.item.id} csrf={session.csrf}
            dismiss={()=>setRemoval(undefined)} refresh={msg=>{setRemoval(undefined);toast(msg || 'Library updated');refresh()}}/>}
        {activeView==='detail'&&user.admin&&selectedMedia&&['available','partial'].includes(selectedMedia.cardState)&&<Removal key={'Removal:'+selectedMedia.id} csrf={session.csrf} id={selectedMedia.id} refresh={refresh}/>}
        {activeView==='detail'&&user.admin&&selectedMedia&&['tv','anime'].includes(selectedMedia.kind)&&<EpisodeOrder key={'EpisodeOrder:'+selectedMedia.id} csrf={session.csrf} id={selectedMedia.id}/>}
        {activeView==='detail'&&user.admin&&selectedMedia&&<LocalSubtitles key={'LocalSubtitles:'+selectedMedia.id} id={selectedMedia.id} csrf={session.csrf}/>}
        {activeView === 'requests' && (
          <RequestsView
            adminCsrf={user.admin ? session.csrf : undefined} onRefresh={refresh} stale={!!failure}
            query={route.requestTitle || ''}
            status={route.requestStatus || 'all'}
            onStatus={value=>navigate({...route, requestStatus:value==='all'?undefined:value})}
            onSearch={requestTitle=>navigate({...route,requestTitle})}
            requests={state.requests}
            onStart={(id,savedAt,mediaId)=>void change(`requests/${id}/start`,{savedAt,catalogId:Number(mediaId)},'Request queued.')}
            onRemove={(id,mineCreatedAt) => void change(`requests/${id}`,{mineCreatedAt},'Request removed.','DELETE')}
            onRetryImport={(id,mineCreatedAt) => void change(`requests/${id}/retry-import`,{mineCreatedAt},'Import queued.')}
            onApprove={handleApproveRequest}
            onDecline={handleDeclineRequest}
            onCreateRequest={handleCreateRequest}
            onSelectMedia={handleSelectMedia}
          />
        )}

        {activeView === 'wanted' && !allowed(user,'requests.view') && (
          <p role="status">Wanted requires access to the household queue. Open Requests to see your own items.</p>
        )}
        {activeView === 'wanted' && allowed(user,'requests.view') && (
          <WantedView
            wanted={session.demo?state.wanted.filter(item=>demoRemoved.includes(item.tab+':'+item.id)===!!route.removed):state.wanted}
            canSearch={allowed(user,'requests.manage')}
            key={key}
            removed={!!route.removed}
            onShowRemoved={()=>navigate({...route,removed:!route.removed})}
            onRemoval={async(jobIds,tab)=>{
              if(session.demo){
                const ids=jobIds.map(id=>tab+':'+id);
                setDemoRemoved(old=>route.removed?old.filter(id=>!ids.includes(id)):[...old,...ids]);
                return true;
              }
              return change('wanted/removal',{jobIds:jobIds.map(Number),tab,removed:!route.removed},
              route.removed?'Restored to Wanted.':'Removed from Wanted.')}}
            onSearchItems={handleSearchWanted}
            onImportFile={user.admin ? item=>setSource(item) : undefined}
            onSelectMedia={handleSelectMedia}
          />
        )}

        {activeView === 'calendar' && (
          <CalendarView
            month={route.month}
            household={allowed(user,'requests.view') ? !!route.household : undefined}
            onChange={(month,household)=>navigate({...route,month,household})}
            events={state.calendar}
            onSelectMedia={handleSelectMedia}
            onOpenReleases={() => handleNavigate('releases')}
          />
        )}

        {activeView === 'releases' && (
          <ReleasesView
            jobs={data?.searchJobs ?? []}
            selected={selectedJob}
            onSelect={setSelectedJob}
            onRecover={async (job,confirmAbsent)=>{
              try {
                const result = await post(`admin/jobs/${job.id}/recover`,{releaseId:job.releaseId,confirmAbsent});
                if (result.needsConfirmation) return true;
                toast(text(result.message));
              } catch(e) { toast(message(e),'warning'); }
              finally { refresh(); }
              return false;
            }}
            onSearch={id=>change(`admin/jobs/${id}/search`,{},'Indexer search complete.')}
            releases={user.admin?state.releases:[]}
            onGrabRelease={handleGrabRelease}
            onOpenIndexerSettings={() =>
              handleNavigate('settings', { settingsTab: 'indexers' })
            }
          />
        )}

        {activeView === 'issues' && (
          <IssuesView
            issues={state.issues}
            choices={state.media}
            selectedId={route.report}
            canResolve={allowed(user,'issues.resolve')}
            onToggleResolve={handleToggleResolveIssue}
            onReply={(id,body)=>change('issues/'+id+'/comments',{body},'Reply added.')}
            onCreateIssue={handleCreateIssue}
          />
        )}


        {activeView === 'settings' && (
          <SettingsView csrf={session.csrf} activeTab={activeSettingsTab} user={user} preferences={preferences} settings={data.settings}
            loading={loading} saving={saving} savedVisible={saved} save={save} onSignOut={signOut}
            onSelectTab={settingsTab=>handleNavigate('settings',{settingsTab})} />
        )}
        {data.hasMore && <div className="flex justify-center py-6">
          <button className={actionStyle} disabled={loading} onClick={()=>setDepth(n=>n+1)}>{loading ? 'Loading…' : activeView==='calendar' ? 'Check more tracked titles' : 'Load more'}</button>
        </div>}
        </ViewLoader>}
        {source && user.admin && <ImportDialog title={source.title} demo={!!session.demo}
          close={()=>setSource(undefined)}
          save={async path=>{
            const done=await change('admin/manual-import',{jobId:Number(source.id),mount:'downloads',path},'File imported.');
            if(done)setSource(current=>current===source?undefined:current);
            return done;
          }}/>}
      </AppShell>
      </MissingRequests.Provider>

      <CommandPalette admin={!!user.admin}
        open={commandOpen}
        media={matches ? toMedia(matches,session,data?.watched ?? new Set<number>()) : state.media}
        remoteQuery={matchedQuery} onSearch={searchPopup}
        onFullSearch={showSearch}
        releases={user.admin?state.releases:[]}
        onClose={() => setCommandOpen(false)}
        onSelectMedia={handleSelectMedia}
        onNavigate={handleNavigate}
      />

      <ToastContainer
        toasts={toasts}
        onDismiss={(id) => setToasts((prev) => prev.filter((t) => t.id !== id))}
      />
    </>
  );
}
