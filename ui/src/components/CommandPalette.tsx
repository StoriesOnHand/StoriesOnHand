import { matchesTitle } from '../titleSearch';
import React, { useState, useEffect, useRef, useMemo } from 'react';
import {
  Search,
  X,
  Film,
  Tv,
  Sparkles,
  Settings,
  Download,
  Compass,
  ArrowRight,
} from 'lucide-react';
import { AppView, MediaItem, MediaKind, ReleaseItem, SettingsTab } from '../types/glassarr';
import { KIND_SINGULAR } from '../data/labels';

interface CommandPaletteProps {
  admin:boolean;
  remoteQuery?: string;
  open: boolean;
  media: MediaItem[];
  releases: ReleaseItem[];
  onClose: () => void;
  onSelectMedia: (id: string) => void;
  onNavigate: (view: AppView, opts?: { kind?: MediaKind | 'all'; settingsTab?: SettingsTab }) => void;
  onSearch: (term: string) => void;
  onFullSearch: (term: string) => void;
}

const ALL_SETTINGS: { tab: SettingsTab; label: string; hint: string }[] = [
  { tab:'updates',label:'What’s New',hint:'Release notes, versions and changes' },
  { tab: 'general', label: 'General & Account', hint: 'Profile, Pro/Simple mode, notifications' },
  { tab: 'connections', label: 'Connections & Indexers', hint: 'Plex, Jellyfin, Usenet & Torrent indexers' },
  { tab: 'libraries', label: 'Libraries & Storage', hint: 'Media folders, recycle bin & Sonarr/Radarr/Seerr import' },
  { tab: 'quality', label: 'Quality & Subtitles', hint: '4K/1080p/Anime profiles, subtitles, lists & blocklist' },
  { tab: 'household', label: 'Household & Requests', hint: 'Users, invites, auto-approve policies & webhooks' },
  { tab: 'logs', label: 'Errors & Logs', hint: 'Diagnostics, warnings and service failures' },
  { tab: 'system', label: 'System & Backups', hint: 'Active queue, scheduled tasks, diagnostics & backups' },
];

const ALL_NAV: { view: AppView; label: string; hint: string }[] = [
  { view: 'discover', label: 'Discover Hub', hint: 'Spotlight & library shelves' },
  { view: 'library', label: 'My Library', hint: 'Movies, TV Shows & Anime' },
  { view: 'watchlist', label: 'Watchlist', hint: 'Your saved titles' },
  { view: 'requests', label: 'Household Requests', hint: 'Approve or submit requests' },
  { view: 'wanted', label: 'Wanted Queue', hint: 'Missing items & quality cutoff upgrades' },
  { view: 'calendar', label: 'Calendar & Airings', hint: 'Upcoming episodes & digital drops' },
  { view: 'releases', label: 'Release Index', hint: 'Usenet & Torrent release search' },
  { view: 'issues', label: 'Reported Issues', hint: 'Audio, subtitle, and playback fixes' },
];

export const CommandPalette: React.FC<CommandPaletteProps> = ({
  admin,open,
  media,
  releases,
  onClose,
  onSelectMedia,
  onNavigate, onSearch, onFullSearch,remoteQuery,
}) => {
  const [query, setQuery] = useState('');
  const inputRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    if (open) {
      setQuery('');
      setTimeout(() => inputRef.current?.focus(), 30);
    }
  }, [open]);

  useEffect(() => {
    if (!open) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape') onClose();
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [open, onClose]);

  const q = query.trim().toLowerCase();

  useEffect(() => {
    if (!open) return;
    const timer = window.setTimeout(() => onSearch(query.trim()), 250);
    return () => window.clearTimeout(timer);
  }, [open, query, onSearch]);

  const matchedMedia = useMemo(() => {
    if (!q) return media.slice(0, 4);
    if(q.length>=2)return remoteQuery===query.trim()?media.slice(0,12):[];
    return media
      .filter(
        (m) =>
          matchesTitle(m.title, q) ||
          m.genres.some((g) => g.toLowerCase().includes(q)) ||
          KIND_SINGULAR[m.kind].toLowerCase().includes(q)
      )
      .slice(0, 6);
  }, [media, q,remoteQuery,query]);

  const matchedSettings = useMemo(() => {
    const SETTINGS_QUICK_LINKS = admin ? ALL_SETTINGS : ALL_SETTINGS.filter(i=>i.tab==='general'||i.tab==='updates');
    if (!q) return SETTINGS_QUICK_LINKS;
    return SETTINGS_QUICK_LINKS.filter(
      (s) => s.label.toLowerCase().includes(q) || s.hint.toLowerCase().includes(q)
    );
  }, [q,admin]);

  const matchedReleases = useMemo(() => {
    if (!q) return [];
    return releases
      .filter(
        (r) =>
          matchesTitle(r.title, q) ||
          r.indexer.toLowerCase().includes(q) ||
          r.resolution.toLowerCase().includes(q)
      )
      .slice(0, 4);
  }, [releases, q]);

  const matchedNav = useMemo(() => {
    const NAV_QUICK_LINKS = admin ? ALL_NAV : ALL_NAV.filter(i=>!['wanted','releases'].includes(i.view));
    if (!q) return NAV_QUICK_LINKS.slice(0, 4);
    return NAV_QUICK_LINKS.filter(
      (n) => n.label.toLowerCase().includes(q) || n.hint.toLowerCase().includes(q)
    );
  }, [q,admin]);

  if (!open) return null;

  const KindIcon = ({ kind }: { kind: MediaKind }) => {
    if (kind === 'movie') return <Film className="w-4 h-4 text-primary" />;
    if (kind === 'tv') return <Tv className="w-4 h-4 text-primary" />;
    return <Sparkles className="w-4 h-4 text-tertiary" />;
  };

  const hasResults =
    matchedMedia.length > 0 ||
    matchedSettings.length > 0 ||
    matchedReleases.length > 0 ||
    matchedNav.length > 0;

  return (
    <div
      className="fixed inset-0 z-50 flex items-start justify-center pt-[10vh] px-4 bg-[#070A0D]/75 backdrop-blur-md"
      onClick={onClose}
    >
      <div
        className="w-full max-w-2xl rounded-3xl bg-surface-container/95 backdrop-blur-2xl border border-outline-variant/45 shadow-[0_24px_80px_rgba(0,0,0,0.65)] overflow-hidden"
        onClick={(e) => e.stopPropagation()}
      >
        <div className="flex items-center gap-3 px-5 py-4 border-b border-outline-variant/30">
          <Search className="w-5 h-5 text-primary shrink-0" />
          <input
            ref={inputRef}
            type="text"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
              onKeyDown={event => {
                if (event.key === 'Enter' && !event.nativeEvent.isComposing && query.trim().length>=2) {
                  event.preventDefault(); onFullSearch(query.trim()); onClose();
                }
              }}
            placeholder="Jump to a title, release, or setting…"
            maxLength={150} enterKeyHint="search" className="min-w-0 flex-1 bg-transparent text-base text-on-surface placeholder:text-on-surface-variant/70 focus:outline-none"
          />
          <button
            type="button"
            onClick={onClose}
            className="p-1.5 rounded-lg text-on-surface-variant hover:text-on-surface hover:bg-surface-container-highest/60"
          >
            <X className="w-4 h-4" />
          </button>
        </div>

        <div className="max-h-[62vh] overflow-y-auto p-3 space-y-4">
          {q.length>=2&&<button type="button" className="flex w-full items-center justify-between gap-2 rounded-xl px-3 py-3 text-primary bg-primary/10 text-left" onClick={()=>{onFullSearch(query.trim());onClose()}}><span className="truncate">Search all titles for “{query.trim()}”</span><ArrowRight className="shrink-0" size={18}/></button>}
          {q.length>=2&&remoteQuery!==query.trim()&&<p role="status" className="px-3">Searching…</p>}
          {!hasResults && remoteQuery===query.trim() && (
            <div className="py-10 text-center text-sm text-on-surface-variant">
              No matching titles, releases, or settings for “{query}”.
            </div>
          )}

          {matchedMedia.length > 0 && (
            <div>
              <div className="px-3 py-1 text-[11px] font-mono uppercase tracking-wider text-on-surface-variant/75">
                Library & Catalog
              </div>
              <div className="mt-1 space-y-0.5">
                {matchedMedia.map((item) => (
                  <button
                    key={item.id}
                    type="button"
                    onClick={() => {
                      onSelectMedia(item.id);
                      onClose();
                    }}
                    className="w-full flex items-center justify-between gap-3 px-3 py-2.5 rounded-xl hover:bg-primary/12 text-left transition-colors group"
                  >
                    <div className="flex items-center gap-3 min-w-0">
                      <div className="w-8 h-8 rounded-lg bg-surface-container-highest/80 border border-outline-variant/35 flex items-center justify-center shrink-0">
                        <KindIcon kind={item.kind} />
                      </div>
                      <div className="min-w-0">
                        <div className="text-sm font-medium text-on-surface truncate">
                          {item.title}
                        </div>
                        <div className="text-xs text-on-surface-variant truncate">
                          {KIND_SINGULAR[item.kind]} · {item.year} · {item.qualityLabel}
                        </div>
                      </div>
                    </div>
                    <ArrowRight className="w-4 h-4 text-on-surface-variant opacity-0 group-hover:opacity-100 transition-opacity shrink-0" />
                  </button>
                ))}
              </div>
            </div>
          )}

          {matchedSettings.length > 0 && (
            <div>
              <div className="px-3 py-1 text-[11px] font-mono uppercase tracking-wider text-on-surface-variant/75">
                Settings
              </div>
              <div className="mt-1 space-y-0.5">
                {matchedSettings.map((s) => (
                  <button
                    key={s.tab}
                    type="button"
                    onClick={() => {
                      onNavigate('settings', { settingsTab: s.tab });
                      onClose();
                    }}
                    className="w-full flex items-center justify-between gap-3 px-3 py-2 rounded-xl hover:bg-primary/12 text-left transition-colors group"
                  >
                    <div className="flex items-center gap-3 min-w-0">
                      <Settings className="w-4 h-4 text-on-surface-variant group-hover:text-primary shrink-0" />
                      <div className="min-w-0">
                        <div className="text-sm text-on-surface truncate">{s.label}</div>
                        <div className="text-[11px] text-on-surface-variant truncate">{s.hint}</div>
                      </div>
                    </div>
                    <ArrowRight className="w-4 h-4 text-on-surface-variant opacity-0 group-hover:opacity-100 transition-opacity shrink-0" />
                  </button>
                ))}
              </div>
            </div>
          )}

          {matchedReleases.length > 0 && (
            <div>
              <div className="px-3 py-1 text-[11px] font-mono uppercase tracking-wider text-on-surface-variant/75">
                Indexed Releases
              </div>
              <div className="mt-1 space-y-0.5">
                {matchedReleases.map((r) => (
                  <button
                    key={r.id}
                    type="button"
                    onClick={() => {
                      onNavigate('releases');
                      onClose();
                    }}
                    className="w-full flex items-center justify-between gap-3 px-3 py-2 rounded-xl hover:bg-primary/12 text-left transition-colors"
                  >
                    <div className="flex items-center gap-3 min-w-0">
                      <Download className="w-4 h-4 text-tertiary shrink-0" />
                      <div className="min-w-0">
                        <div className="text-xs font-mono text-on-surface truncate">{r.title}</div>
                        <div className="text-[11px] text-on-surface-variant">
                          {r.indexer} · {r.size} · {r.healthLabel}
                        </div>
                      </div>
                    </div>
                  </button>
                ))}
              </div>
            </div>
          )}

          {matchedNav.length > 0 && (
            <div>
              <div className="px-3 py-1 text-[11px] font-mono uppercase tracking-wider text-on-surface-variant/75">
                Quick Views
              </div>
              <div className="mt-1 grid grid-cols-1 sm:grid-cols-2 gap-1">
                {matchedNav.map((n) => (
                  <button
                    key={n.view}
                    type="button"
                    onClick={() => {
                      onNavigate(n.view, { kind: 'all' });
                      onClose();
                    }}
                    className="flex items-center gap-2.5 px-3 py-2 rounded-xl hover:bg-surface-container-high/80 text-left transition-colors"
                  >
                    <Compass className="w-4 h-4 text-primary shrink-0" />
                    <div className="min-w-0">
                      <div className="text-xs font-medium text-on-surface truncate">{n.label}</div>
                      <div className="text-[11px] text-on-surface-variant truncate">{n.hint}</div>
                    </div>
                  </button>
                ))}
              </div>
            </div>
          )}
        </div>

        <div className="px-5 py-2.5 border-t border-outline-variant/25 flex items-center justify-between text-[11px] font-mono text-on-surface-variant">
          <span>Stories on Hand · Movies, TV Shows & Anime</span>
          <span>ESC to close</span>
        </div>
      </div>
    </div>
  );
};
