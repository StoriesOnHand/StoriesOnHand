import React, { useMemo, useState } from 'react';
import { Check, CheckCircle2, Database, FolderOpen, Search, Server, SlidersHorizontal, Sparkles, Users, X } from 'lucide-react';
import type { InterfaceMode, SettingsTab } from '../types/glassarr';
import { text, type Row } from '../hub';

interface SettingsViewProps {
  activeTab: SettingsTab;
  onSelectTab: (tab: SettingsTab) => void;
  user: Row;
  preferences: Row;
  settings: Row[];
  loading: boolean;
  saving: boolean;
  savedVisible: boolean;
  save: (patch: Partial<{ interfaceMode: InterfaceMode; hideRequested: boolean; recommendationsEnabled: boolean; discoveryRegion: string }>) => void;
  onSignOut: () => void;
}

const TABS: {
  id: SettingsTab;
  label: string;
  icon: React.ComponentType<{ className?: string }>;
  keywords: string;
}[] = [
  { id: 'general', label: 'General', icon: SlidersHorizontal, keywords: 'account profile mode pro simple notifications updates movies tv anime sections' },
  { id: 'connections', label: 'Connections', icon: Server, keywords: 'plex jellyfin tmdb opensubtitles indexers usenet torrent newznab torznab download wireguard' },
  { id: 'libraries', label: 'Libraries', icon: FolderOpen, keywords: 'folders paths storage scan auto-import recycle bin delete restore radarr sonarr seerr migrate import' },
  { id: 'quality', label: 'Quality', icon: Sparkles, keywords: 'profiles 4k 1080p remux anime dual-audio subtitles languages sdh import lists trakt anilist imdb blocklist' },
  { id: 'household', label: 'Household', icon: Users, keywords: 'users members invite roles auto-approve quota policies rules webhook discord alerts' },
  { id: 'system', label: 'System', icon: Database, keywords: 'health database uptime queue transfers scheduled tasks backups snapshot restore' },
];

export const SettingsView: React.FC<SettingsViewProps> = ({
  activeTab, onSelectTab, user, preferences, settings, loading, saving, savedVisible, save, onSignOut,
}) => {
  const [filterQuery, setFilterQuery] = useState('');
  const [region, setRegion] = useState(text(preferences.discoveryRegion));
  const displayName = text(user.name) || text(user.username);
  const tabs = user.admin ? TABS : TABS.slice(0, 1);
  const matchedTabs = useMemo(() => {
    const q = filterQuery.trim().toLowerCase();
    if (!q) return [];
    return tabs.filter(
      (t) => t.label.toLowerCase().includes(q) || t.keywords.toLowerCase().includes(q)
    );
  }, [filterQuery, user.admin]);
  return (
    <div className="space-y-6">
      {/* Header + Saved Indicator + In-Page Filter */}
      <div className="flex flex-col lg:flex-row lg:items-end justify-between gap-4">
        <div>
          <div className="flex items-center gap-3">
            <h1 className="font-display text-2xl sm:text-3xl font-semibold text-on-surface tracking-tight">
              Settings
            </h1>
            <span
              className={`px-2.5 py-0.5 rounded-lg bg-success/15 border border-success/35 text-success text-[11px] font-mono inline-flex items-center gap-1 transition-all duration-200 ${
                savedVisible ? 'opacity-100 translate-y-0' : 'opacity-0 -translate-y-1 pointer-events-none'
              }`}
            >
              <Check className="w-3 h-3" />
              Saved
            </span>
          </div>
          <p className="text-sm text-on-surface-variant mt-1">
            {user.admin ? 'Server, libraries, quality rules, and household' : 'Your account and discovery preferences'}
          </p>
        </div>

        {/* In-page Settings Filter */}
        <div className="relative w-full lg:w-72">
          <Search className="w-4 h-4 text-on-surface-variant absolute left-3.5 top-1/2 -translate-y-1/2" />
          <input
            type="text"
            value={filterQuery}
            onChange={(e) => setFilterQuery(e.target.value)}
            placeholder="Find a setting…" aria-label="Find a setting"
            className="w-full pl-10 pr-8 py-2 rounded-xl glass-well text-xs sm:text-sm text-on-surface placeholder:text-on-surface-variant/70 focus:outline-none focus:border-primary/50"
          />
          {filterQuery && (
            <button
              type="button"
              onClick={() => setFilterQuery('')}
              className="absolute right-2.5 top-1/2 -translate-y-1/2 text-on-surface-variant hover:text-on-surface"
            >
              <X className="w-3.5 h-3.5" />
            </button>
          )}
          {matchedTabs.length > 0 && (
            <div className="absolute right-0 left-0 mt-1.5 rounded-2xl bg-surface-container-high/95 backdrop-blur-2xl border border-white/[0.12] shadow-2xl p-1.5 z-30">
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
      {/* Streamlined 6-Tab Frosted Navigation Bar */}
      <div className="flex items-center gap-1.5 p-1.5 rounded-2xl glass-well overflow-x-auto no-scrollbar">
        {tabs.map(({ id, label, icon: Icon }) => {
          const active = activeTab === id;
          return (
            <button
              key={id}
              type="button"
              onClick={() => onSelectTab(id)}
              className={`flex items-center gap-2 px-4 py-2 rounded-xl text-xs sm:text-sm font-medium whitespace-nowrap transition-all ${
                active
                  ? 'bg-primary/20 text-primary border border-primary/40 shadow-[inset_0_1px_0_rgba(255,255,255,0.14),0_0_16px_rgba(137,206,255,0.16)]'
                  : 'text-on-surface-variant hover:text-on-surface hover:bg-white/[0.04] border border-transparent'
              }`}
            >
              <Icon className="w-4 h-4 shrink-0" />
              <span>{label}</span>
            </button>
          );
        })}
      </div>

      {/* 1. GENERAL */}
      {activeTab === 'general' && (
        <div className="grid grid-cols-1 lg:grid-cols-12 gap-5">
          <div className="lg:col-span-7 space-y-5">
            <GlassCard className="space-y-5">
              <div className="flex items-center justify-between gap-3">
                <div className="flex items-center gap-3">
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
                <span className="px-2.5 py-1 rounded-lg bg-primary/15 border border-primary/35 text-primary text-[11px] font-mono">
                  Stories on Hand
                </span>
              </div>

              <div className="space-y-2.5 pt-3 border-t border-white/[0.06]">
                <div className="text-xs font-mono uppercase tracking-wider text-on-surface-variant">
                  Interface Density
                </div>
                <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
                  {(
                    [
                      {
                        id: 'pro',
                        title: 'Pro Mode',
                        desc: 'Shows Releases tab, indexer search, and download metrics.',
                      },
                      {
                        id: 'simple',
                        title: 'Simple Mode',
                        desc: 'Clean streaming hub focused on Discover, Library & Requests.',
                      },
                    ] as const
                  ).map((m) => {
                    const active = preferences.interfaceMode === m.id;
                    return (
                      <button
                        key={m.id} disabled={saving} aria-pressed={active}
                        type="button"
                        onClick={() => {
                          save({ interfaceMode: m.id });
                        }}
                        className={`text-left rounded-2xl p-3.5 border transition-all ${
                          active
                            ? 'bg-primary/15 border-primary/45 shadow-[inset_0_1px_0_rgba(255,255,255,0.1)]'
                            : 'glass-well hover:border-white/[0.15]'
                        }`}
                      >
                        <div className="flex items-center justify-between">
                          <span className="font-display font-semibold text-sm text-on-surface">
                            {m.title}
                          </span>
                          {active && <CheckCircle2 className="w-4 h-4 text-primary" />}
                        </div>
                        <p className="text-xs text-on-surface-variant mt-1">{m.desc}</p>
                      </button>
                    );
                  })}
                </div>
              </div>
            </GlassCard>

            <button type="button" className="glass-well px-4 py-3 rounded-xl text-sm" onClick={onSignOut}>Sign out</button>
          </div>
          <div className="lg:col-span-5 space-y-5">
            <GlassCard className="space-y-3">
              <h2 className="font-display font-semibold text-base">Discovery</h2>
              <fieldset className="divide-y divide-white/[0.06]" disabled={saving}>
                <ToggleRow label="Recommendations" description="Personalize discovery with your activity."
                  checked={preferences.recommendationsEnabled === true} onChange={recommendationsEnabled => save({ recommendationsEnabled })} />
                <ToggleRow label="Hide requested titles" description="Omit existing requests from recommendations."
                  checked={preferences.hideRequested === true} onChange={hideRequested => save({ hideRequested })} />
                <form className="flex gap-3 items-end pt-4" onSubmit={event => { event.preventDefault(); save({ discoveryRegion: region }); }}>
                  <label className="text-xs space-y-2 flex-1 min-w-0">Discovery region
                    <input aria-label="Discovery region" required pattern="[A-Z]{2}" maxLength={2} value={region}
                      onChange={e => setRegion(e.target.value.toUpperCase())} className="block w-full glass-well px-3 py-2.5 rounded-xl font-mono" />
                  </label>
                  <button type="submit" className="rounded-xl bg-primary/15 px-4 py-2.5 text-primary text-xs">Save</button>
                </form>
              </fieldset>
            </GlassCard>
          </div>
        </div>
      )}
      {activeTab !== 'general' && user.admin && (
        <GlassCard className="space-y-4">
          <h2 className="font-display text-lg font-semibold">{TABS.find(tab => tab.id === activeTab)?.label}</h2>
          <div className="divide-y divide-white/[0.06]">
            {loading ? <p role="status">Loading…</p> : settings.length ? settings.map((row, index) => (
              <div key={index} className="flex items-center justify-between gap-4 py-3">
                <div className="text-sm font-medium break-words min-w-0">{row.label}</div>
                <div className="text-xs text-on-surface-variant text-right break-words min-w-0">{row.value}</div>
              </div>
            )) : <p className="text-sm text-on-surface-variant">No entries to display.</p>}
          </div>
        </GlassCard>
      )}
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
