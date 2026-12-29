import type { AppView, MediaKind, SettingsTab } from './types/glassarr';
import { kinds, mergePages, rows, validId, type Row } from './hub.ts';

const views: AppView[] = ['discover','library','watchlist','requests','calendar','wanted','releases','issues','settings'];
const tabs: SettingsTab[] = ['general','connections','indexers','libraries','quality','household','system'];
export type Filter = MediaKind | 'all';
export type Route = { view: AppView; tab: SettingsTab; kind: Filter; term: string; requestTitle?: string; selected?: string; shelf?:string; report?: string };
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
  const shelf=params.get('shelf');
  return {view,...(view==='requests' && params.get('q') ? {requestTitle:params.get('q')!.trim().slice(0,150)} : {}),...(view==='discover'&&shelf?{shelf}:{}), selected, tab: view === 'settings' && tabs.includes(tab) ? tab : 'general',
    kind: kinds.includes(kind) ? kind : 'all', report: view === 'issues' ? localId('report') : undefined,
    term: url.pathname === '/search' ? (params.get('q') ?? '').trim().slice(0,150) : ''};
}
export function routePath(route: Route): string {
  const params = new URLSearchParams();
  if(route.shelf)params.set('shelf',route.shelf);
  if (route.view === 'requests' && route.requestTitle) params.set('q',route.requestTitle);
  if (route.term) params.set('q',route.term);
  if (route.kind !== 'all') params.set('kind',route.kind);
  if (route.view === 'detail' && route.selected) params.set('title',route.selected);
  if (route.view === 'issues' && route.report) params.set('report',route.report);
  if (route.view === 'settings' && route.tab !== 'general') params.set('tab',route.tab);
  const page = route.term ? 'search' : route.view === 'detail' ? 'discover' : route.view;
  return `/${page}${params.size ? '?' + params : ''}`;
}
export function pageRows(current: Row[], pages: Row[]) {
  return {items:mergePages([current, ...pages.map(p => rows(p.items))]), hasMore:pages.some(p => p.hasMore === true)};
}
