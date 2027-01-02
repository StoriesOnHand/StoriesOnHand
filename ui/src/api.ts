import {createDemo} from './demo.ts';
let demo: ReturnType<typeof createDemo> | undefined;
import type { HouseholdRequest, MediaKind, SettingsTab } from './types/glassarr';
import { calendarEvents, issueItem, kinds, mediaItems, mergePages, releaseItems, requestItem, transferQueue, rows, text, validId, video, wantedItems, type Row } from './hub.ts';
import { calendarMonth, pageRows, type Route } from './navigation.ts';

export async function api(path: string, signal?: AbortSignal, mutation?: {csrf:string; body:Row; method?:'POST'|'DELETE'}): Promise<Row> {
  if(demo && mutation)return demo.change(path,mutation.body);
  const response = await fetch(`/api/${path}`, {
    credentials: 'same-origin', cache: 'no-store', signal,
    ...(mutation && {method:mutation.method ?? 'POST', headers:{'content-type':'application/json','x-csrf-token':mutation.csrf}, body:JSON.stringify(mutation.body)}),
  });
  if (response.status === 401) {
    location.replace('/login');
    throw Error('Please sign in again.');
  }
  const data = response.status === 204 ? {} : await response.json();
  if (!response.ok) throw Error(text(data.message) || `Request failed (${response.status}).`);
  if(path==='session'||path==='session?include=preferences') demo=data.demo===true ? createDemo() : undefined;
  return demo ? demo.apply(path,data) : data;
}

// View-only projection. Never change the authenticated account or another tab.
export function viewSessionFor(session:Row, simple:boolean):Row {
  return simple && session.user.admin===true
    ? {...session,user:{...session.user,admin:false,capabilities:{}}} : session;
}

export const allowed = (user:Row, capability:string) => user.admin === true || user.capabilities?.[capability] === true;
export const visible = (session:Row) => kinds.filter(k => session.visibleMediaKinds?.includes(k));
export const toMedia = (items:Row[], session:Row, watched:Set<number>) => mediaItems(
  items.filter(r => visible(session).includes(r.kind)), session.user.canRequest === true, watched, session.user.admin === true,
);

export async function search(term:string, kind:string, signal:AbortSignal) {
  if (term.trim().length < 2) return [];
  const data = await api(`search?${new URLSearchParams({q:term,kind})}`, signal);
  return mergePages([rows(data.items)]);
}

async function loadSettings(tab:SettingsTab, signal:AbortSignal) {
  const get = (path:string) => api(`admin/${path}`,signal);
  switch (tab) {
    case 'connections': return rows((await get('connections/configuration')).items).map(r => ({
      label:text(r.label) || text(r.name) || text(r.id), value:r.configured ? 'Configured' : 'Not configured',
    }));
    case 'libraries': {
      const data = await get('library/setup');
      return [{label:'Library root',value:data.libraryRoot}, ...rows(data.folders).map(r => ({label:text(r.name) || text(r.label),value:text(r.path)}))];
    }
    case 'quality': return rows((await get('profiles')).profiles).map(r => ({label:text(r.name),value:text(r.kind) || text(r.mediaKind)}));
    case 'household': {
      const data = await get('users');
      return rows(data.users ?? data.items ?? data).map(r => ({label:text(r.name) || text(r.username),value:r.disabled ? 'Disabled' : r.admin ? 'Administrator' : 'Member'}));
    }
    case 'system': {
      const data = await get('settings/overview');
      return [{label:'Library imports',value:data.libraryImports ? 'Shared library' : 'Isolated'},
        {label:'Configured services',value:data.configuredServices},{label:'Recycle retention',value:`${data.retentionDays} days`}];
    }
    case 'logs':
    case 'general': return [];
  }
}



export type SearchJob = {id:number; label:string; configured:boolean; protocols:string[]; uncertain:boolean; releaseId:number};
async function releaseResults(requests:HouseholdRequest[], user:Row, signal:AbortSignal, selected:number) {
  const permitted = allowed(user,'requests.manage');
  const jobs = new Map<number,SearchJob>();
  if (!permitted) return {releases:[],searchJobs:[]};
  const results = [];
  for (let i=0; i<requests.length; i+=4) {
    const batch = await Promise.all(requests.slice(i,i+4).map(async req => {
      const path = `requests/${req.id}/releases`;
      let page = await api(path,signal);
      const units = rows(page.jobs).filter(j=>validId(j.id) && j.state !== 'available');
      for (const unit of units) jobs.set(unit.id, {
        id:unit.id, uncertain:unit.state==='uncertain', releaseId:unit.selected_release,
        label:[req.title,text(unit.label),unit.state==='uncertain' ? 'Check download client' : ''].filter(Boolean).join(' · '),
        configured:page.searchConfigured === true, protocols:page.protocols ?? [],
      });
      if (selected && units.some(j=>j.id===selected) && selected !== page.selectedJob)
        page = await api(`${path}?jobId=${selected}`,signal);
      return releaseItems(page,req,permitted);
    }));
    results.push(...batch.flat());
  }
  return {releases:[...new Map(results.map(r => [r.id,r])).values()],
    searchJobs:[...jobs.values()].sort((a,b)=>a.id-b.id)};
}

// Re-read all visible pages together after a write or a return to this tab.
// A superseded request is aborted, never allowed to overwrite newer evidence.
export async function loadView(session: Row, route: Route, depth:number, signal:AbortSignal, selectedJob=0, previous?:{items:Row[];cursor:string},hasLiveQueue=false) {
  const {user} = session;
  const {view,term,kind,tab} = route;
  const enabled = visible(session);
  const warnings = new Set<string>();
  const get = (path:string) => api(path,signal);
  async function section<T>(name:string, work:Promise<T>, fallback:T) {
    try {return await work;} catch (e) {
      if (signal.aborted) throw e;
      warnings.add(`${name}: ${e instanceof Error ? e.message : 'Could not load.'}`);
      return fallback;
    }
  }
  async function pages(url:string, limit=1) {
    let last:Row = {};
    const resume=url.startsWith('library?')&&view==='library'?previous:undefined;
    const items:Row[] = resume?[...resume.items]:[];
    let cursor=resume?.cursor;
    for (let page=resume?limit:1;page<=limit;page++) {
      last = await get(`${url}${url.includes('?') ? '&' : '?'}page=${page}`+(cursor?'&cursor='+encodeURIComponent(cursor):''));
      cursor=typeof last.nextCursor==='string'?last.nextCursor:undefined;
      items.push(...rows(last.items));
      if(url.startsWith('requests?')) for(const group of rows(last.collections)) items.push(...rows(group.items));
      if (!last.hasMore) break;
    }
    return {items,cursor,hasMore:last.hasMore === true,total:last.total};
  }
  const month=calendarMonth(route.month);
  const scope=route.household && allowed(user,'requests.view') ? '&scope=all' : '';
  const empty = {items:[] as Row[],cursor:undefined,hasMore:false,total:undefined};
  // Fetch the selected shelves alongside account data. Commit only the complete view.
  async function discover() {
    if (term) return {items:await search(term,kind,signal),hasMore:false};
    const selected = enabled.filter((k:MediaKind)=>kind === 'all' || kind === k);
    const feeds = await Promise.all(selected.map(k => section(`Discover (${k})`,pages(`discover?kind=${k}&per_page=24&quick=1&shelf=${encodeURIComponent(route.shelf||"")}`,depth),empty)));
    return pageRows([],feeds);
  }
  // These screens only need the approval badge. The live queue polls separately.
  const approvalsOnly = user.admin && ['library','watchlist','wanted','settings','calendar','issues'].includes(view);
  const [library, watchedPage, requestPage, issuesPage, missing, cutoff, calendar, settings, detail, queue, discovery] = await Promise.all([
    ['library', 'detail','issues'].includes(view) ? section('Library',pages(`library?per_page=48${view==='library' ? `&view=available&q=${encodeURIComponent(term)}` : ''}${view === 'library' && kind !== 'all' ? '&kind='+kind : ''}`,view === 'library' ? depth : 1),empty) : empty,
    ['watchlist', 'detail', 'discover', 'library'].includes(view) ? section('Watchlist',pages(view==='watchlist' ? `watchlist?q=${encodeURIComponent(term)}&kind=${kind}` : 'watchlist',view === 'watchlist' ? depth : 1),empty) : empty,
    (user.admin||['requests', 'detail', 'discover', 'releases', 'library', 'wanted'].includes(view)) ? section('Requests',pages(`requests?per_page=100${approvalsOnly ? '&status=pending' : view==='requests' && route.requestStatus ? '&status='+encodeURIComponent(route.requestStatus) : ''}${view==='requests' && kind!=='all' ? '&kind='+kind : ''}${view==='requests' && route.requestTitle ? '&q='+encodeURIComponent(route.requestTitle) : ''}${allowed(user,'requests.view') ? '&scope=all' : ''}`,view === 'requests' || view === 'releases' ? depth : 1),empty) : empty,
    ['issues', 'detail'].includes(view) ? section('Issues',pages('issues?state=all',view === 'issues' ? depth : 1),empty) : empty,
    view==='wanted' && allowed(user,'requests.view') ? section('Wanted',pages('wanted/missing'+(route.removed&&!session.demo?'?removed=1':''),depth),empty) : empty,
    view==='wanted' && allowed(user,'requests.view') ? section('Upgrades',pages('wanted/cutoff'+(route.removed&&!session.demo?'?removed=1':''),depth),empty) : empty,
    view === 'calendar' ? section('Calendar',pages(`calendar?start=${month.key}-01&days=${month.days}${scope}`,depth),empty) : empty,
    [] as Row[],
    route.selected || route.report ? get(`catalog/${route.selected ?? route.report}`) : undefined,
    view==='requests' && !hasLiveQueue ? section('Live queue',pages(`requests?per_page=100&status=downloading${allowed(user,'requests.view') ? '&scope=all' : ''}`),empty) : undefined,
    view==='discover' ? discover() : undefined,
  ]);
  const watched = new Set<number>(watchedPage.items.filter(video).map(r=>r.catalogId));
  const cards = (items:Row[]) => items.filter(r => video(r) && validId(r.id) && enabled.includes(r.kind)).map(r=>requestItem(r,allowed(user,'requests.approve')));
  const requests = cards(requestPage.items);
  const issues = issuesPage.items.filter(r => enabled.includes(r.kind) && validId(r.id)).map(issueItem);
  const wanted = [...wantedItems(missing.items,'missing'),...wantedItems(cutoff.items,'cutoff')].filter(i=>enabled.includes(i.kind));
  let hasMore = ({calendar:calendar.hasMore,library:library.hasMore,watchlist:watchedPage.hasMore,requests:requestPage.hasMore,releases:requestPage.hasMore,
    issues:issuesPage.hasMore,wanted:missing.hasMore || cutoff.hasMore} as Partial<Record<Route['view'],boolean>>)[view] ?? false;
  let items = view === 'watchlist' ? watchedPage.items.map(r=>({...r,watchlisted:true})) : library.items;
  if (discovery) {
    items = discovery.items;
    if (!term) hasMore = discovery.hasMore && depth < 20;
  }
  if (detail && (!video(detail.item) || String(detail.item.catalogId) !== (route.selected ?? route.report))) throw Error('This title is not available.');
  const selectedRows = detail ? [{...detail.item, watchlisted:detail.watchlisted, requestId:detail.requestId}] : [];
  const media = toMedia(mergePages([items,selectedRows]),session,watched);
  const selectedMedia = media.find(i=>i.id===route.selected);
  const candidates = requests.filter(r=> !['pending','declined','ready','waiting'].includes(r.status) && (view!=='detail' || r.mediaId===route.selected));
  const emptyResults = {releases:[],searchJobs:[]};
  const {releases,searchJobs} = user.admin && ['detail','releases'].includes(view) ? await section('Releases',
    releaseResults(candidates,user,signal,view==='releases' ? selectedJob : 0),emptyResults) : emptyResults;
  const activity=selectedMedia && detail?.requestSummary
    ? requestItem({...detail.item,...detail.requestSummary,id:detail.requestId},false)
    : requests.find(r=>r.mediaId===selectedMedia?.id && (r.searchingCount||r.queuedCount||r.transfers.length));
  const continuation=view==='library'&&'cursor' in library&&typeof library.cursor==='string'
    ? {items:library.items,cursor:library.cursor}:undefined;
  return {continuation,media,selectedMedia,activity,watched,requests,issues,wanted,settings,hasMore,releases,searchJobs,warnings:[...warnings],
    transfers:transferQueue(queue ? cards(queue.items) : requests), calendar:calendarEvents(calendar.items.sort((a,b)=>text(a.date).localeCompare(text(b.date)))).filter(e=>enabled.includes(e.kind)),
    };
}