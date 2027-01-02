import { cardLabel, cardState, libraryState } from './status.ts';
import type { CalendarEvent, HouseholdRequest, IssueItem, MediaItem, MediaKind, ReleaseItem, TransferItem, WantedItem } from './types/glassarr';

// JSON is accepted only at this boundary. Never infer a catalog ID from a provider ID.
export type Row = Record<string, any>;
// POST requires the recommendation pair even when only the interface mode changes.
export function preferenceUpdate(current: Row, patch: Row) {
  const { recommendationsEnabled, hideRequested } = current;
  if (typeof recommendationsEnabled !== 'boolean' || typeof hideRequested !== 'boolean') {
    throw Error('Could not load your preferences. Please refresh.');
  }
  return { recommendationsEnabled, hideRequested, ...patch };
}
export const shelfGroups:Record<string,Record<string,string>>={
  'Around the world':{'asian-movies':'Asian movies','asian-tv':'Asian TV','k-drama':'Korean dramas','c-drama':'Chinese dramas','j-drama':'Japanese dramas','tw-drama':'Taiwanese dramas','thai-drama':'Thai dramas','in-drama':'Indian dramas'},
  'Genres':{action:'Action',adventure:'Adventure',animation:'Animation',comedy:'Comedy',crime:'Crime',drama:'Drama',family:'Family',fantasy:'Fantasy',horror:'Horror',music:'Music',musical:'Musicals',mystery:'Mystery',romance:'Romance','sci-fi':'Science fiction',thriller:'Thrillers',war:'War',western:'Westerns'},
  'Real stories':{biography:'Biography',documentary:'Documentaries',history:'History',sports:'Sports'},
  'Television':{'game-show':'Game shows',news:'News',reality:'Reality TV',talk:'Talk shows'},
};
export const shelves:Record<string,string>=Object.assign({},...Object.values(shelfGroups));
export const shelfKind=(key:string)=>key==='asian-movies'?'movie':key==='asian-tv'||key.endsWith('-drama')||Object.hasOwn(shelfGroups.Television,key)?'tv':'all';
export const chosenShelves=(prefs:Row)=>String(prefs.videoShelves??'asian-movies,asian-tv,k-drama,c-drama,j-drama,family,documentary,action,comedy,drama,sci-fi').split(',').filter(k=>Object.hasOwn(shelves,k));
export const kinds: MediaKind[] = ['movie', 'tv', 'anime'];
export const validId = (value: unknown): value is number => typeof value === 'number' && Number.isSafeInteger(value) && value > 0;
export const video = (r: Row) => r && kinds.includes(r.kind) && validId(r.catalogId);
export const rows = (v: unknown): Row[] => Array.isArray(v) ? v.filter(x => x && typeof x === 'object') : [];
export const text = (x: unknown) => typeof x === 'string' ? x.trim() : '';
const number = (x: unknown) => typeof x === 'number' && Number.isFinite(x) ? x : undefined;
const art = (x: unknown) => /^(?:\/(?!\/)|https:\/\/(?:image\.tmdb\.org|images\.metahub\.space)\/)/i.test(text(x)) ? text(x) : '';
const joined = (parts: unknown[]) => parts.map(text).filter(Boolean).join(' · ');
const label = (x: unknown) => text(x).replaceAll('_', ' ').replace(/^./, c => c.toUpperCase());
const dateLabel = (x: unknown) => {
  const date = new Date(typeof x === 'number' ? x * 1000 : text(x));
  return Number.isFinite(date.valueOf()) ? date.toLocaleString(undefined, { dateStyle: 'medium', timeStyle: 'short' }) : '';
};
export function mergePages(pages: Row[][]) {
  const catalog = new Map<string, Row>();
  for (const page of pages) for (const item of page.filter(video)) catalog.set(`${item.kind}:${item.catalogId}`, item);
  return [...catalog.values()];
}

export function mediaItems(items: Row[], canRequest: boolean, watched = new Set<number>(), admin = false): MediaItem[] {
  return items.filter(video).map((r): MediaItem => {
    const state = libraryState({ ...r, unitsHave: number(r.ready), unitsTotal: number(r.total) });
    const genres = Array.isArray(r.genres) ? r.genres.map((g: unknown) => text(g) || text((g as Row)?.name)).filter(Boolean) : [];
    const summary = r.release?.status ?? r.release;
    return {
      id: String(r.catalogId), title: text(r.title), year: number(r.year) ?? text(r.year), kind: r.kind,
      rating: text(r.certification) || text(r.contentRating) || text(r.rating), score: number(r.rating) ?? 0,
      runtime: number(r.runtime) ? `${r.runtime} min` : text(r.runtime), creatorOrNetwork: text(r.network) || text(r.studio),
      genres, synopsis: text(r.description), posterUrl: art(r.cover), backdrop: art(r.backdrop),
      accentGradient: 'from-primary/25 via-surface-container to-surface-dim',
      cardState: state, status: state === 'requested' && r.state === 'downloading' ? 'downloading' : state,
      canRequest: state === 'requestable' && canRequest, canMonitor: admin && r.canMonitor === true && state !== 'unknown',
      releaseNote: text(summary?.message) || text(summary?.summary), requestId: validId(r.requestId) ? r.requestId : undefined,
      qualityLabel: text(r.quality), qualityProfile: text(r.qualityProfile), fileSize: text(r.fileSize), formatCodec: text(r.codec),
      monitored: r.monitored === true, watchlisted: r.watchlisted ?? watched.has(r.catalogId),
      progress: number(r.progress), seasonsCount: number(r.seasonCount) ?? number(r.seasons) ?? (Array.isArray(r.seasons) ? r.seasons.length : undefined),
      unitsHave: number(r.ready), unitsTotal: number(r.total), unitLabel: r.kind === 'movie' ? 'files' : 'episodes',
      seasonNumbers: r.provider === 'tmdb' && ['tv','anime'].includes(r.kind)
        ? rows(r.seasonList).map(s=>s.number).filter(n=>Number.isInteger(n) && n>=0 && n<=1000) : [],
      nextAiring: text(r.nextAirDate),
    };
  });
}

// One download can serve multiple household requests. Keep it on each request,
// but only count the underlying job once in the live queue.
export function transferQueue(requests: HouseholdRequest[]): TransferItem[] {
  return [...new Map(requests.flatMap(r => r.transfers.map(t => [t.id, t] as const))).values()];
}

export function seasonScope(policy:Row|null|undefined):string|undefined {
  if(!policy)return;
  const parts:string[]=[];
  if(policy.mode==='all'){
    parts.push('All regular seasons',...(policy.includeSpecials?['Specials']:[]));
  }else{
    const numbers:number[]=Array.isArray(policy.seasons)?policy.seasons:[];
    if(numbers.includes(0))parts.push('Specials');
    const regular=numbers.filter(n=>n>0);
    if(regular.length)parts.push(regular.length===1?'Season '+regular[0]:'Seasons '+regular.join(', '));
    if(policy.futureSeasons)parts.push('Future seasons');
  }
  if(Object.keys(policy.episodes||{}).length)parts.push('Individual episodes');
  if(Object.keys(policy.excludedEpisodes||{}).length)parts.push('Some episodes excluded');
  return parts.join(' · ')||undefined;
}

export function requestItem(r: Row, canDecide: boolean): HouseholdRequest {
  const state = ['pending', 'declined'].includes(r.approval) ? r.approval : r.state;
  const hold = r.kind === 'movie' && state === 'unreleased' && r.release?.released === false && !!r.release?.reason;
  const transfers: TransferItem[] = ['downloading','partial'].includes(state) ? rows(r.transfers)
    .filter(t => validId(t.jobId)).map(t => ({
      id:String(t.jobId), title:text(r.title), subtitle:text(t.label) || 'Download', client:text(t.client) || 'Download client',
      progress:typeof t.percent==='number' && t.percent>=0 && t.percent<=100 ? t.percent : undefined, tone:'primary',
      eta:validId(t.secondsLeft) ? (t.secondsLeft<60 ? `~${t.secondsLeft} sec` : `~${Math.ceil(t.secondsLeft/60)} min`) : 'ETA unknown',
    })) : [];
  const status = transfers.length ? 'downloading' : hold || state === 'waiting' ? 'waiting' : state === 'available' ? 'ready' :
    ['pending','downloading','declined','ready'].includes(state) ? state : 'active';
  const partial = ['tv','anime'].includes(r.kind) && Number(r.ready)>0 && Number(r.ready)<Number(r.total);
  const statusText = hold ? text(r.release.message) || `Waiting for home release — ${r.release.reason}` :
    ['pending','declined'].includes(state) ? label(state) :
    joined([partial ? cardLabel.partial : label(state), partial && state !== 'partial' ? label(state) : '', r.message]);
  return {
    id: String(r.id), mediaId: String(r.catalogId), title: text(r.title), kind: r.kind, posterUrl: art(r.cover),
    scopeLabel: seasonScope(r.seasonSelection), requestedBy: text(r.owner) || 'Household', quality: label(r.variant), status, statusText, transfers,
    phase:text(state),issueCode:[r.errorCode,r.code,r.message].map(x=>text(x)).join(' ').match(/\bSOH-[A-Z0-9-]+\b/)?.[0],
    createdAt: text(r.created_at),
    canRemove: r.mine === true && r.canDelete === true && !!text(r.created_at),
    retryDetails: rows(r.retryDetails).map(d=>({unit:text(d.unit),reason:text(d.reason),retryAt:Number(d.retryAt)})),
    canPick: !r.importedHistory && !['available','pending','declined','removed','imported'].includes(state) &&
      (state!=='saved' || r.canStart===true) &&
      (r.kind!=='movie' || !['submitting','uncertain','downloading','importing'].includes(state)),
    canStart: state==='saved' && r.canStart===true && !!text(r.created_at),
    canRetryImport: r.mine === true && r.retryImport === true,
    canManage: canDecide && r.canManage === true, nextCheck: hold ? dateLabel(r.release.nextCheck) : undefined,
    searchingCount: number(r.searchingCount) ?? (state==='searching'?1:0),
    queuedCount: number(r.queuedCount) ?? (state==='queued'?1:0),
    progress: number(r.progress), requestedAt: dateLabel(r.requested_at),
  };
}

export const issueTypes: Record<IssueItem['category'],string> = {
  'Video / Audio': 'video', 'Subtitles': 'subtitles', 'Missing Episode': 'missing', 'Wrong Metadata': 'metadata',
};
export function issueItem(r: Row): IssueItem {
  const category = (Object.keys(issueTypes) as IssueItem['category'][]).find(k => issueTypes[k] === r.type);
  return { id: String(r.id), mediaId: String(r.catalog_id), title: text(r.title), kind: r.kind, category: category ?? 'Video / Audio',
    description: text(r.body), reportedBy: text(r.owner) || 'Household', reportedAt: dateLabel(r.created_at), status: r.state };
}

export function calendarEvents(items: Row[]): CalendarEvent[] {
  return items.filter(video).flatMap((r): CalendarEvent[] => {
    if (!/^\d{4}-\d\d-\d\d$/.test(r.date)) return [];
    const day = new Date(`${r.date}T12:00:00`);
    const unit = r.episode != null ? `S${r.season}E${r.episode}` : text(r.label)||label(r.releaseType);
    return [{ id: `${r.catalogId}:${r.date}:${unit}`, mediaId: String(r.catalogId), title: text(r.title), kind: r.kind,
      dayNumber: day.getDate(), dayGroupLabel: day.toLocaleDateString(undefined, {weekday:'long',month:'short',day:'numeric'}),
      dayTag: day.toLocaleDateString(undefined, {weekday:'short'}), posterUrl: art(r.cover), badgeText: unit || label(r.kind),
      badgeTone: r.kind === 'movie' ? 'tertiary' : 'primary', metaText: joined([unit, r.episodeTitle]),
      statusText: text(r.releaseSummary) || label(r.status??r.state), statusTone: r.state === 'available' ? 'success' : 'neutral', actionType:'detail' }];
  });
}

export function wantedItems(items: Row[], tab: WantedItem['tab']): WantedItem[] {
  return items.filter(r => video(r) && validId(r.jobId)).map(r => ({
    id: String(r.jobId), mediaId: String(r.catalogId), title: text(r.title), kind:r.kind, posterUrl: art(r.cover), tab,
    unit: text(r.unit), message: r.state === 'unreleased' && r.release?.reason ? text(r.release.message) : text(r.message),
    state: tab === 'cutoff' ? 'upgrade' : r.state === 'searching' ? 'searching' : 'waiting',
    currentQuality: text(r.currentQuality) || text(r.quality), cutoffQuality: text(r.cutoff),
    formatScore: number(r.customFormatScore), cutoffScore: number(r.cutoffFormatScore),
  }));
}

export function releaseItems(page: Row, req: HouseholdRequest, allowed: boolean): ReleaseItem[] {
  const job = rows(page.jobs).find(j => j.id === page.selectedJob);
  if (!job || !validId(job.id) || !req.mediaId) return [];
  return rows(page.items).filter(r => validId(r.id)).map(r => {
    const match = r.assessment?.identityMatches === true && r.assessment.selectable === true && r.assessment.eligible === true;
    const active = ['downloading','importing'].includes(job.state);
    const reason = job.pendingRelease === r.id ? 'Selection pending' :
      job.pendingRelease || active || ['submitting','uncertain','available'].includes(job.state) ? 'Check current transfer' :
      !match ? text(r.assessment?.reasons?.[0]) || 'Not selectable' :
      page.searchConfigured !== true ? 'Indexer needed' :
      page.acquisitionEnabled !== true ? 'Acquisition paused' :
      !page.protocols?.includes(r.protocol) ? 'No matching download client' : '';
    const eligible = !reason;
    return { id: `${job.id}:${r.id}`, mediaId: req.mediaId!, title: text(r.title), kind: req.kind,
      resolution: text(r.assessment?.quality) || text(r.title).match(/\b(?:2160|1080|720|480)p\b/i)?.[0] || '—',
      protocol: r.protocol, indexer: text(r.provider), size: number(r.size) ? `${(r.size / 1073741824).toFixed(1)} GB` : '—',
      healthLabel: reason || 'Eligible', healthTone: eligible ? 'success' : 'warning',
      age: '', score: number(r.assessment?.score), grabbed: active && job.selected_release === r.id, targetApp: 'Stories on Hand',
      selectable: eligible && allowed && req.status !== 'waiting' && req.status !== 'pending' && req.status !== 'declined' };
  });
}