import type { AppView, MediaKind, SettingsTab } from './types/glassarr';
import { kinds, mergePages, rows, validId, type Row } from './hub.ts';

const views: AppView[] = ['discover','library','watchlist','requests','calendar','dashboard','wanted','releases','issues','settings'];
const tabs: SettingsTab[] = ['general','updates','connections','indexers','libraries','quality','household','system','logs'];
export type Filter = MediaKind | 'all';
export type Route = { removed?:boolean; view: AppView; tab: SettingsTab; kind: Filter; term: string; month?: string; household?: boolean; requestTitle?: string; requestStatus?: string; selected?: string; shelf?:string; report?: string };
export function readRoute(url: URL): Route {
  const params = url.searchParams;
  const requested = url.pathname.slice(1) as AppView;
  const kind = params.get('kind') as MediaKind;
  const tab = params.get('tab') as SettingsTab;
  const localId = (key: string) => {
    const id = params.get(key);
    return id && /^[1-9]\d*$/.test(id) && validId(Number(id)) ? id : undefined;
  };
  const selected = localId('title');
  const view = selected ? 'detail' : views.includes(requested) ? requested : 'discover';
  const month=params.get('month') || '';
  const calendar=view==='calendar' ? {
    ...(/^[1-9]\d{3}-(0[1-9]|1[0-2])$/.test(month) && month!=='9999-12' ? {month} : {}),
    ...(params.get('scope')==='all' ? {household:true} : {}),
  } : {};
  const shelf=params.get('shelf');
  const status=params.get('status');
  const requestFilter=view==='requests' && status && ['pending','saved','waiting','searching','downloading','importing','attention','ready'].includes(status)
    ? {requestStatus:status} : {};
  return {view,...(view==='wanted'&&params.get('removed')==='1'?{removed:true}:{}),...calendar,...requestFilter,...(view==='requests' && params.get('q') ? {requestTitle:params.get('q')!.trim().slice(0,150)} : {}),...(view==='discover'&&shelf?{shelf}:{}), selected, tab: view === 'settings' && tabs.includes(tab) ? tab : 'general',
    kind: kinds.includes(kind) ? kind : 'all', report: view === 'issues' ? localId('report') : undefined,
    term: view==='library' || view==='watchlist' || url.pathname === '/search' ? (params.get('q') ?? '').trim().slice(0,150) : ''};
}
export function routePath(route: Route): string {
  const params = new URLSearchParams();
  if(route.view==='calendar'){
    if(route.month)params.set('month',route.month);
    if(route.household)params.set('scope','all');
  }
  if(route.shelf)params.set('shelf',route.shelf);
  if (route.view === 'requests' && route.requestStatus) params.set('status',route.requestStatus);
  if (route.view === 'requests' && route.requestTitle) params.set('q',route.requestTitle);
  if (route.view==='wanted'&&route.removed) params.set('removed','1');
  if (route.term) params.set('q',route.term);
  if (route.kind !== 'all') params.set('kind',route.kind);
  if (route.view === 'detail' && route.selected) params.set('title',route.selected);
  if (route.view === 'issues' && route.report) params.set('report',route.report);
  if (route.view === 'settings' && route.tab !== 'general') params.set('tab',route.tab);
  const page = route.term && route.view!=='library' && route.view!=='watchlist' ? 'search' : route.view === 'detail' ? 'discover' : route.view;
  return `/${page}${params.size ? '?' + params : ''}`;
}
export function pageRows(current: Row[], pages: Row[]) {
  return {items:mergePages([current, ...pages.map(p => rows(p.items))]), hasMore:pages.some(p => p.hasMore === true)};
}

export function calendarMonth(value?:string, delta=0, now=new Date()) {
  const anchor=value ? new Date(value+'-01T12:00:00') : now;
  const date=new Date(anchor.getFullYear(),anchor.getMonth()+delta,1,12);
  const key=date.getFullYear()+'-'+String(date.getMonth()+1).padStart(2,'0');
  return {key,date,days:new Date(date.getFullYear(),date.getMonth()+1,0).getDate()};
}
