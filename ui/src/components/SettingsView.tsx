import {allSystemTasks,indexerTasks,taskUrl} from '../settingsTasks';
import {ReleaseHistory} from './ReleaseHistory';
import {Newspaper} from 'lucide-react';
import {CategoryPicker} from './CategoryPicker';
import {ErrorsLog} from './ErrorsLog';
import {Admin} from './Admin';
import React, { useMemo, useState } from 'react';
import { Check, ChevronDown, CheckCircle2, Database, FileWarning, FolderOpen, Search, Server, SlidersHorizontal, Sparkles, Users, X } from 'lucide-react';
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
  save: (patch: Partial<{ videoShelves:string; interfaceMode: InterfaceMode; hideRequested: boolean; recommendationsEnabled: boolean; discoveryRegion: string }>) => void;
  onSignOut: () => void;
}

const TABS: {
  id: SettingsTab;
  label: string;
  icon: React.ComponentType<{ className?: string }>;
  keywords: string;
}[] = [
  { id: 'general', label: 'General', icon: SlidersHorizontal, keywords: 'account profile mode pro simple notifications movies tv anime sections categories discovery recommendations region' },
  { id:'updates',label:'What’s New',icon:Newspaper,keywords:'updates versions changes release notes changelog history'},
  { id: 'connections', label: 'Connections', icon: Server, keywords: 'plex jellyfin tmdb opensubtitles indexers usenet torrent newznab torznab download wireguard' },
  { id: 'indexers', label: 'Indexers', icon: Search, keywords: 'direct newznab torznab indexer' },
  { id: 'libraries', label: 'Libraries', icon: FolderOpen, keywords: 'folders paths storage scan auto-import recycle bin delete restore radarr sonarr seerr migrate import' },
  { id: 'quality', label: 'Quality', icon: Sparkles, keywords: 'profiles 4k 1080p remux anime dual-audio subtitles languages sdh import lists trakt anilist imdb blocklist' },
  { id: 'household', label: 'Household', icon: Users, keywords: 'users members invite roles auto-approve quota policies rules webhook discord alerts' },
  { id: 'logs', label: 'Errors & Logs', icon: FileWarning, keywords: 'error history warning problems diagnostics log events' },
  { id: 'system', label: 'System', icon: Database, keywords: 'health database uptime queue transfers scheduled tasks backups snapshot restore library tools duplicates editions manual bulk import seerr naming files subtitles sonarr radarr migration import settings' },
];

export const SettingsView: React.FC<SettingsViewProps> = ({
  activeTab, csrf, onSelectTab, user, preferences, settings, loading, saving, savedVisible, save, onSignOut,
}) => {
  const [filterQuery, setFilterQuery] = useState('');
  const [region, setRegion] = useState(text(preferences.discoveryRegion));
  const displayName = text(user.name) || text(user.username);
  const tabs = user.admin ? TABS : TABS.filter(t=>t.id==='general'||t.id==='updates');
  const groups=[['Personal',['general','updates']],['Media',['libraries','quality','connections','indexers']],['Administration',['household','system','logs']]] as const;
  const sections=groups.map(([title,ids])=>({title,items:tabs.filter(t=>(ids as readonly string[]).includes(t.id))})).filter(g=>g.items.length);
  const tasks=user.admin?[...allSystemTasks.map(([panel,label,hint])=>({panel,label,hint,tab:'system'})),...indexerTasks.map(([panel,label,hint])=>({panel,label,hint,tab:'indexers'}))]:[];
  const term=filterQuery.trim().toLowerCase();
  const hits=term?tasks.filter(t=>(t.label+' '+t.hint).toLowerCase().includes(term)):[];
  const matchedTabs = useMemo(() => {
    const q = filterQuery.trim().toLowerCase();
    if (!q) return [];
    return tabs.filter(
      (t) => t.label.toLowerCase().includes(q) || t.keywords.toLowerCase().includes(q)
    );
  }, [filterQuery, user.admin]);
  return (
    <div className={activeTab==='general'?'mx-auto max-w-3xl space-y-5':'space-y-5'}>
      {/* Header + Saved Indicator + In-Page Filter */}
      <div className="flex flex-col xl:flex-row xl:items-center justify-between gap-3">
        <div>
          <div className="flex items-center gap-3">
            <h1 className="font-display text-2xl sm:text-3xl font-semibold text-on-surface tracking-tight">
              Settings
            </h1>
            <a href="/help" className="text-sm text-primary hover:underline">Help</a>
            <span role="status" aria-hidden={!savedVisible}
              className={`px-2.5 py-0.5 rounded-lg bg-success/15 border border-success/35 text-success text-[11px] font-mono inline-flex items-center gap-1 transition-all duration-200 ${
                savedVisible ? 'opacity-100 translate-y-0' : 'hidden'
              }`}
            >
              <Check className="w-3 h-3" />
              Saved
            </span>
          </div>
        </div>
        <div className="grid gap-2 sm:grid-cols-[minmax(12rem,1fr)_minmax(16rem,1.2fr)] items-center">
          <nav aria-label="Settings sections">
            <select className="w-full rounded-xl glass-well text-sm px-3 min-h-11" aria-label="Settings section" value={activeTab}
              onChange={e=>{setFilterQuery(''); onSelectTab(e.target.value as SettingsTab)}}>
              {sections.map(g=><optgroup key={g.title} label={g.title} className="bg-surface-container-high">{g.items.map(t=><option key={t.id} value={t.id}>{t.label}</option>)}</optgroup>)}
            </select>
          </nav>
        {/* In-page Settings Filter */}
        <div className="relative w-full min-w-0">
          <Search className="w-4 h-4 text-on-surface-variant absolute left-3.5 top-1/2 -translate-y-1/2" />
          <input
            type="text"
            value={filterQuery} onKeyDown={e=>{if(e.key==='Escape')setFilterQuery('')}}
            onChange={(e) => setFilterQuery(e.target.value)}
            placeholder="Find a setting…" aria-label="Find a setting"
            className="w-full min-h-11 pl-10 pr-8 py-2 rounded-xl glass-well text-xs sm:text-sm text-on-surface placeholder:text-on-surface-variant/70 focus:outline-none focus:border-primary/50"
          />
          {filterQuery && (
            <button
              type="button"
              aria-label="Clear settings search" onClick={() => setFilterQuery('')}
              className="absolute right-2.5 top-1/2 -translate-y-1/2 text-on-surface-variant hover:text-on-surface"
            >
              <X className="w-3.5 h-3.5" />
            </button>
          )}
          {term && (
            <div className="absolute max-h-64 overflow-y-auto right-0 left-0 mt-1.5 rounded-2xl bg-surface-container-high/95 backdrop-blur-2xl border border-white/[0.12] shadow-2xl p-1.5 z-30">
              {hits.map(t=><a key={t.tab+t.panel} href={taskUrl(t.tab,t.panel)} className="flex justify-between items-center gap-2 rounded-xl p-3 text-sm hover:bg-primary/15">
                {t.label}<small className="capitalize text-on-surface-variant">{t.tab}</small></a>)}
              {!hits.length&&!matchedTabs.length&&<p className="p-3 text-sm">No matching settings</p>}
              {matchedTabs.map(({ id, label, icon: Icon }) => (
                <button
                  key={id}
                  type="button"
                  onClick={() => {
                    onSelectTab(id);
                    setFilterQuery('');
                  }}
                  className="w-full flex items-center gap-2.5 px-3 py-2 rounded-xl text-xs font-medium text-on-surface hover:bg-primary/15 hover:text-primary transition-colors text-left"
                >
                  <Icon className="w-3.5 h-3.5 text-primary" />
                  <span>Jump to {label}</span>
                </button>
              ))}
            </div>
          )}
        </div>
      </div>
      </div>
      {/* 1. GENERAL */}
      {activeTab === 'general' && (
        <div className="mx-auto max-w-3xl space-y-4">
          <div className="space-y-4">
            <GlassCard className="space-y-5">
              <div className="flex items-center justify-between gap-3 flex-wrap">
                <div className="flex items-center gap-3 min-w-0 break-all">
                  <div className="w-11 h-11 rounded-2xl bg-gradient-to-br from-primary/30 to-tertiary/30 border border-primary/40 flex items-center justify-center font-display font-bold text-base text-on-surface">
                    {displayName.slice(0, 1).toUpperCase()}
                  </div>
                  <div>
                    <div className="font-display font-semibold text-base text-on-surface">
                      {displayName}
                    </div>
                    <div className="text-xs font-mono text-on-surface-variant">
                      {user.admin ? 'Administrator' : 'Member'}
                    </div>
                  </div>
                </div>
                <button type="button" className="glass-well px-3 py-2 rounded-xl text-sm" onClick={onSignOut}>Sign out</button>
              </div>
            </GlassCard>

            <GlassCard className="!py-2.5">
              <Inbox key={String(user.id)+'-'+String(user.admin)} csrf={csrf} admin={user.admin===true}/>
            </GlassCard>

            <GlassCard className="!py-2.5">
              <details className="group/discovery">
              <summary className="cursor-pointer flex justify-between items-center gap-3 min-h-11 font-semibold">
                Discovery preferences <span className="flex items-center gap-2 text-sm text-primary font-normal">{text(preferences.discoveryRegion)}<ChevronDown size={16} aria-hidden="true" className="group-open/discovery:rotate-180"/></span>
              </summary>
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
                  <button type="submit" className="rounded-xl bg-primary/15 px-4 py-2.5 text-primary text-xs">Save</button>
                </form>
                {user.admin&&<a className="text-sm text-primary underline" href="/settings?tab=system&panel=server">Change movie release country in System</a>}
              </fieldset>
              </details>
            </GlassCard>
          </div>
          <div className="space-y-4">
            <GlassCard className="!py-2.5">
              <details className="group/categories">
                <summary className="cursor-pointer flex items-center justify-between gap-3 min-h-11">
                  <span className="font-semibold">Discover categories</span>
                  <span className="text-sm text-primary flex items-center gap-2">
                    {chosenShelves(preferences).length} enabled
                    <ChevronDown size={16} aria-hidden="true" className="group-open/categories:rotate-180"/>
                  </span>
                </summary>
                <CategoryPicker compact selected={chosenShelves(preferences)} change={keys=>save({videoShelves:keys.join(',')})} busy={saving}/>
              </details>
            </GlassCard>
          </div>
        </div>
      )}
      {activeTab==='general'&&<div className="mx-auto max-w-3xl text-sm text-on-surface-variant">
        {user.admin && <a className="inline-flex items-center text-primary min-h-11" href="/setup">Open guided setup →</a>}
        <details className="space-y-3 border-t border-white/10">
        <summary className="cursor-pointer py-3">Metadata, privacy and credits</summary>
        <img alt="TMDB" width="64" src={new URL('../tmdb.svg',import.meta.url).href}/>
        <p>This product uses the TMDB API but is not endorsed or certified by TMDB.</p>
        <p>Without a personal TMDB connection, shared metadata sends title searches, catalog IDs and filters to Stories on Hand for lookup. Server owners can disable this in Compose.</p>
        <small><a href="https://commons.wikimedia.org/wiki/File:Tmdb.new.logo.svg">TMDB logo via Wikimedia Commons</a> · <a href="https://creativecommons.org/licenses/by-sa/4.0/">CC BY-SA 4.0</a></small>
      </details></div>}
      {activeTab==='updates'&&<ReleaseHistory/>}
      {user.admin && activeTab==='logs' && <ErrorsLog csrf={csrf}/>}
      {user.admin && activeTab!=='logs' && activeTab!=='updates' && activeTab!=='general' && <Admin key={activeTab} tab={activeTab} user={user} csrf={csrf}/>}
    </div>
  );
};

const GlassCard: React.FC<{ children: React.ReactNode; className?: string }> = ({
  children,
  className = '',
}) => (
  <div className={`glass-panel rounded-3xl p-5 ${className}`}>{children}</div>
);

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
  label,
  checked,
  onChange,
}) => (
  <button
    type="button"
    role="switch" aria-label={label}
    aria-checked={checked}
    onClick={onChange}
    className={`relative inline-flex h-6 w-11 shrink-0 rounded-full border transition-colors ${
      checked
        ? 'bg-primary/35 border-primary/60'
        : 'bg-surface-container-highest border-white/[0.15]'
    }`}
  >
    <span
      className={`inline-block h-4 w-4 rounded-full transform transition-transform mt-0.5 ${
        checked ? 'translate-x-5 bg-primary' : 'translate-x-1 bg-on-surface-variant'
      }`}
    />
  </button>
);
