import {allSystemTasks,indexerTasks,taskUrl} from '../settingsTasks';
import {ReleaseHistory} from './ReleaseHistory';
import {Newspaper} from 'lucide-react';
import {CategoryPicker} from './CategoryPicker';
import {ErrorsLog} from './ErrorsLog';
import {Admin} from './Admin';
import React, { useMemo, useState } from 'react';
import { Check, ChevronRight, Database, FileWarning, FolderOpen, Search, Server, SlidersHorizontal, Sparkles, Users, X } from 'lucide-react';
import type { InterfaceMode, SettingsTab } from '../types/glassarr';
import { chosenShelves, text, type Row } from '../hub';
import {Inbox} from './Inbox';

interface SettingsViewProps {
  csrf:string;
  activeTab: SettingsTab;
  onSelectTab: (tab: SettingsTab) => void;
  user: Row;
  preferences: Row;
  settings: Row[];
  loading: boolean;
  saving: boolean;
  savedVisible: boolean;
  openReports?: number;
  save: (patch: Partial<{ videoShelves:string; interfaceMode: InterfaceMode; hideRequested: boolean; recommendationsEnabled: boolean; discoveryRegion: string }>) => void;
  onSignOut: () => void;
}

const TABS: {
  id: SettingsTab;
  label: string;
  hint: string;
  icon: React.ComponentType<{ className?: string }>;
  keywords: string;
}[] = [
  { id: 'general', label: 'General', hint: 'Account, notifications, discovery', icon: SlidersHorizontal, keywords: 'account profile mode pro simple notifications movies tv anime sections categories discovery recommendations region' },
  { id:'updates',label:'What’s New', hint:'Release notes and versions', icon:Newspaper,keywords:'updates versions changes release notes changelog history'},
  { id: 'connections', label: 'Connections', hint: 'Media server and download client', icon: Server, keywords: 'plex jellyfin tmdb opensubtitles indexers usenet torrent newznab torznab download wireguard' },
  { id: 'indexers', label: 'Indexers', hint: 'Catalog, direct indexers, migration', icon: Search, keywords: 'direct newznab torznab indexer' },
  { id: 'libraries', label: 'Libraries', hint: 'Media folders, access, recycle bin', icon: FolderOpen, keywords: 'folders paths storage scan auto-import recycle bin delete restore radarr sonarr seerr migrate import' },
  { id: 'quality', label: 'Quality', hint: 'Profiles, guide presets, updates', icon: Sparkles, keywords: 'profiles 4k 1080p remux anime dual-audio subtitles languages sdh import lists trakt anilist imdb blocklist' },
  { id: 'household', label: 'Household', hint: 'Members, limits, request rules', icon: Users, keywords: 'users members invite roles auto-approve quota policies rules webhook discord alerts' },
  { id: 'logs', label: 'Errors & Logs', hint: 'Warnings and errors, last 30 days', icon: FileWarning, keywords: 'error history warning problems diagnostics log events' },
  { id: 'system', label: 'System', hint: 'Downloads, naming, backups, diagnostics', icon: Database, keywords: 'health database uptime queue transfers scheduled tasks backups snapshot restore library tools duplicates editions manual bulk import seerr naming files subtitles sonarr radarr migration import settings' },
];

const PAGE_COPY: Record<SettingsTab, { title: string; blurb: string }> = {
  general: { title: 'General', blurb: 'Your account, notifications and what Discover shows you.' },
  updates: { title: 'What’s New', blurb: 'Installed version and earlier updates.' },
  connections: { title: 'Connections', blurb: 'Media servers and download clients.' },
  indexers: { title: 'Indexers', blurb: 'Catalog providers, direct indexers and migration.' },
  libraries: { title: 'Libraries', blurb: 'Where movies, TV shows and anime are stored, and how removed files are kept.' },
  quality: { title: 'Quality', blurb: 'Profiles, guide presets and catalog updates.' },
  household: { title: 'Household', blurb: 'Members, what each person can do, viewing limits and request rules.' },
  logs: { title: 'Errors & Logs', blurb: 'Open reports, explanations and next steps.' },
  system: { title: 'System', blurb: 'Downloads, library tools and server maintenance.' },
};

export const SettingsView: React.FC<SettingsViewProps> = ({
  activeTab, csrf, onSelectTab, user, preferences, settings, loading, saving, savedVisible, save, onSignOut, openReports = 0,
}) => {
  const [filterQuery, setFilterQuery] = useState('');
  const [region, setRegion] = useState(text(preferences.discoveryRegion));
  const [mobileContent, setMobileContent] = useState(() => typeof window !== 'undefined' && (window.innerWidth >= 1024 || new URLSearchParams(location.search).has('tab')));
  const displayName = text(user.name) || text(user.username);
  const tabs = user.admin ? TABS : TABS.filter(t=>t.id==='general'||t.id==='updates');
  const groups = user.admin
    ? [['You',['general','updates']],['Library and sources',['connections','indexers','libraries','quality']],['Administration',['household','logs','system']]] as const
    : [['You',['general','updates']]] as const;
  const sections=groups.map(([title,ids])=>({title,items:tabs.filter(t=>(ids as readonly string[]).includes(t.id))})).filter(g=>g.items.length);
  const tasks=user.admin?[...allSystemTasks.map(([panel,label,hint])=>({panel,label,hint,tab:'system'})),...indexerTasks.map(([panel,label,hint])=>({panel,label,hint,tab:'indexers'}))]:[];
  const term=filterQuery.trim().toLowerCase();
  const hits=term?tasks.filter(t=>(t.label+' '+t.hint).toLowerCase().includes(term)):[];
  const matchedTabs = useMemo(() => {
    const q = filterQuery.trim().toLowerCase();
    if (!q) return [];
    return tabs.filter((t) => t.label.toLowerCase().includes(q) || t.keywords.toLowerCase().includes(q) || t.hint.toLowerCase().includes(q));
  }, [filterQuery, user.admin]);
  const page = PAGE_COPY[activeTab];
  const choose = (tab: SettingsTab) => { setFilterQuery(''); setMobileContent(true); onSelectTab(tab); };

  const nav = (
    <nav className="settings-nav glass-panel" aria-label="Settings sections">
      <label className="find">
        <Search className="w-4 h-4" />
        <input value={filterQuery} onChange={e=>setFilterQuery(e.target.value)} onKeyDown={e=>{if(e.key==='Escape')setFilterQuery('')}}
          placeholder="Find a setting…" aria-label="Find a setting" className="bg-transparent outline-none w-full text-on-surface" />
        {filterQuery && <button type="button" aria-label="Clear settings search" onClick={()=>setFilterQuery('')}><X className="w-3.5 h-3.5" /></button>}
      </label>
      {term && (
        <div className="mb-2 max-h-48 overflow-y-auto">
          {hits.map(t=><a key={t.tab+t.panel} href={taskUrl(t.tab,t.panel)} className="flex justify-between items-center gap-2 rounded-xl p-2 text-sm hover:bg-primary/15">
            {t.label}<small className="capitalize text-on-surface-variant">{t.tab}</small></a>)}
          {!hits.length&&!matchedTabs.length&&<p className="p-2 text-sm">No matching settings</p>}
          {matchedTabs.map(({ id, label }) => (
            <button key={id} type="button" onClick={() => choose(id)} className="w-full text-left rounded-xl p-2 text-sm hover:bg-primary/15">Jump to {label}</button>
          ))}
        </div>
      )}
      {tabs.map(({ id, label, hint, icon: Icon }) => (
        <button key={id} type="button" className={`item ${activeTab===id && mobileContent ? 'on' : ''}`} aria-current={activeTab===id ? 'page' : undefined} onClick={() => choose(id)}>
          <span className="si"><Icon className="w-4 h-4" /></span>
          <span className="st"><b>{label}</b><small>{id==='logs' && openReports ? `${openReports} open reports` : hint}</small></span>
          {id==='logs' && openReports > 0 && <span className="side-count warn">{openReports}</span>}
        </button>
      ))}
      {user.admin && <div className="settings-foot"><span className="status-badge blue">Pro</span><span>Members in Simple see only General and What’s New.</span></div>}
    </nav>
  );

  const mobileList = (
    <div className="lg:hidden space-y-3">
      <div className="flex items-center gap-3">
        <h1 className="text-2xl font-bold tracking-tight">Settings</h1>
        <span role="status" className={`ml-auto text-sm font-semibold text-success ${savedVisible ? '' : 'opacity-0'}`}><Check className="inline w-4 h-4" /> Saved</span>
      </div>
      <div className="glass-panel rounded-2xl p-3 flex items-center gap-3">
        <span className="w-10 h-10 rounded-full grid place-items-center text-white font-semibold" style={{background:'linear-gradient(135deg,#5082FD,#2B4DB8)'}}>{displayName.slice(0,1).toUpperCase()}</span>
        <div className="min-w-0 flex-1"><b className="block">{displayName}</b><small className="text-on-surface-variant">{user.admin ? 'Administrator' : 'Member'}</small></div>
        <button type="button" className="btn-secondary !h-9" onClick={onSignOut}>Sign out</button>
      </div>
      <label className="find glass-well flex items-center gap-2 h-10 px-3 rounded-xl">
        <Search className="w-4 h-4 text-on-surface-variant" />
        <input value={filterQuery} onChange={e=>setFilterQuery(e.target.value)} placeholder="Find a setting…" aria-label="Find a setting" className="bg-transparent outline-none w-full" />
      </label>
      {sections.map(group => (
        <section key={group.title} className="mobile-settings-group">
          <h2>{group.title}</h2>
          <div className="glass-panel rounded-2xl overflow-hidden">
            {group.items.map(({ id, label, hint, icon: Icon }) => (
              <button key={id} type="button" className="mobile-settings-row" onClick={() => choose(id)}>
                <span className="si w-8 h-8 rounded-lg grid place-items-center bg-[var(--blue-soft)] text-[var(--blue-300)]"><Icon className="w-4 h-4" /></span>
                <span className="min-w-0 flex-1"><b className="block text-[14.5px]">{label}</b><small className="block text-xs text-on-surface-variant truncate">{id==='logs' && openReports ? `${openReports} open reports` : hint}</small></span>
                {id==='logs' && openReports > 0 && <span className="side-count warn">{openReports}</span>}
                <ChevronRight className="w-4 h-4 text-on-surface-variant" />
              </button>
            ))}
          </div>
        </section>
      ))}
      {!user.admin && <p className="text-sm text-on-surface-variant px-1">Simple shows General and What’s New. Administrators use Pro for library and household controls.</p>}
    </div>
  );

  return (
    <div className="space-y-4">
      {!mobileContent && mobileList}
      <div className={`settings-layout ${mobileContent ? '' : 'settings-desktop-only'}`}>
        <div className="hidden lg:block">{nav}</div>
        <div className="min-w-0">
          <div className="flex items-end gap-3 mb-4">
            <div>
              <button type="button" className="lg:hidden text-sm text-primary mb-2" onClick={() => setMobileContent(false)}>← Settings</button>
              <div className="text-[12px] font-semibold tracking-[.08em] uppercase text-on-surface-variant">Settings</div>
              <h1 className="text-[28px] font-bold tracking-tight">{page.title}</h1>
              <p className="text-sm text-on-surface-variant mt-1">{page.blurb}</p>
            </div>
            <div className="ml-auto flex items-center gap-3">
              <span role="status" aria-hidden={!savedVisible} className={`text-sm font-semibold text-success inline-flex items-center gap-1 ${savedVisible ? '' : 'hidden'}`}>
                <Check className="w-4 h-4" /> Saved
              </span>
              <a href="/help" className="btn-secondary !h-9 text-sm">Help</a>
            </div>
          </div>

          {activeTab === 'general' && (
            <div className="space-y-4">
              <div className="glass-panel rounded-2xl p-4 flex items-center gap-3 flex-wrap">
                <span className="w-11 h-11 rounded-full grid place-items-center text-white font-semibold" style={{background:'linear-gradient(135deg,#5082FD,#2B4DB8)'}}>{displayName.slice(0, 1).toUpperCase()}</span>
                <div className="min-w-0 flex-1">
                  <div className="font-semibold">{displayName}</div>
                  <div className="text-xs text-on-surface-variant">{user.admin ? 'Administrator' : 'Member'}</div>
                </div>
                {user.admin && <span className="status-badge blue">Pro view</span>}
                <button type="button" className="btn-secondary !h-9" onClick={onSignOut}>Sign out</button>
              </div>

              <div className="grid gap-4 xl:grid-cols-2">
                <div className="glass-panel rounded-2xl p-4">
                  <Inbox key={String(user.id)+'-'+String(user.admin)} csrf={csrf} admin={user.admin===true}/>
                </div>
                <div className="glass-panel rounded-2xl p-4">
                  <h2 className="font-semibold mb-3">Discovery preferences</h2>
                  <fieldset className="divide-y divide-white/[0.06]" disabled={saving}>
                    <ToggleRow label="Recommendations" description="Personalize discovery with your activity."
                      checked={preferences.recommendationsEnabled === true} onChange={recommendationsEnabled => save({ recommendationsEnabled })} />
                    <ToggleRow label="Hide requested titles" description="Omit existing requests from recommendations."
                      checked={preferences.hideRequested === true} onChange={hideRequested => save({ hideRequested })} />
                    <form className="flex gap-3 items-end pt-4" onSubmit={event => { event.preventDefault(); save({ discoveryRegion: region }); }}>
                      <label className="text-xs space-y-2 flex-1 min-w-0">Discovery region · recommendations only
                        <input aria-label="Discovery region" required pattern="[A-Z]{2}" maxLength={2} value={region}
                          onChange={e => setRegion(e.target.value.toUpperCase())} className="block w-full glass-well px-3 py-2.5 rounded-xl font-mono" />
                      </label>
                      <button type="submit" className="btn-primary !h-10">Save</button>
                    </form>
                    {user.admin&&<a className="text-sm text-primary underline" href="/settings?tab=system&panel=server">Change movie release country in System</a>}
                  </fieldset>
                </div>
              </div>

              <div className="glass-panel rounded-2xl p-4">
                <div className="flex items-center justify-between gap-3 mb-3">
                  <h2 className="font-semibold">Discover categories</h2>
                  <span className="status-badge blue">{chosenShelves(preferences).length} enabled</span>
                </div>
                <CategoryPicker compact selected={chosenShelves(preferences)} change={keys=>save({videoShelves:keys.join(',')})} busy={saving}/>
              </div>

              <div className="text-sm text-on-surface-variant">
                {user.admin && <a className="inline-flex items-center text-primary min-h-11" href="/setup">Open guided setup →</a>}
                <details className="space-y-3 border-t border-white/10">
                  <summary className="cursor-pointer py-3">Metadata, privacy and credits</summary>
                  <img alt="TMDB" width="64" src={new URL('../tmdb.svg',import.meta.url).href}/>
                  <p>This product uses the TMDB API but is not endorsed or certified by TMDB.</p>
                  <p>Without a personal TMDB connection, shared metadata sends title searches, catalog IDs and filters to Stories on Hand for lookup. Server owners can disable this in Compose.</p>
                  <small><a href="https://commons.wikimedia.org/wiki/File:Tmdb.new.logo.svg">TMDB logo via Wikimedia Commons</a> · <a href="https://creativecommons.org/licenses/by-sa/4.0/">CC BY-SA 4.0</a></small>
                </details>
              </div>
            </div>
          )}
          {activeTab==='updates'&&<ReleaseHistory/>}
          {user.admin && activeTab==='logs' && <ErrorsLog csrf={csrf}/>}
          {user.admin && activeTab!=='logs' && activeTab!=='updates' && activeTab!=='general' && <Admin key={activeTab} tab={activeTab} user={user} csrf={csrf}/>}
        </div>
      </div>
    </div>
  );
};

const ToggleRow: React.FC<{
  label: string;
  description: string;
  checked: boolean;
  onChange: (next: boolean) => void;
}> = ({ label, description, checked, onChange }) => (
  <div className="py-3 first:pt-0 last:pb-0 flex items-center justify-between gap-4">
    <div className="min-w-0">
      <div className="text-sm font-medium text-on-surface">{label}</div>
      <div className="text-xs text-on-surface-variant mt-0.5">{description}</div>
    </div>
    <SwitchButton label={label} checked={checked} onChange={() => onChange(!checked)} />
  </div>
);

const SwitchButton: React.FC<{ label: string; checked: boolean; onChange: () => void }> = ({
  label, checked, onChange,
}) => (
  <button type="button" role="switch" aria-label={label} aria-checked={checked} onClick={onChange}
    className={`relative inline-flex h-6 w-11 shrink-0 rounded-full border transition-colors ${checked ? 'bg-primary border-primary' : 'bg-white/10 border-white/15'}`}>
    <span className={`inline-block h-4 w-4 rounded-full transform transition-transform mt-0.5 bg-white ${checked ? 'translate-x-5' : 'translate-x-1'}`} />
  </button>
);
