import React, { useState, useRef, useEffect } from 'react';
import {
  Compass,
  Library,
  Bookmark,
  Inbox,
  ListChecks,
  Calendar,
  Download,
  AlertCircle,
  Activity,
  Settings,
  Film,
  Tv,
  Sparkles,
  Search,
  Bell,
} from 'lucide-react';
import {
  AppView,
  InterfaceMode,
  MediaKind,
  SettingsTab,
  TransferItem,
} from '../types/glassarr';

interface AppShellProps {
  activeView: AppView;
  userName: string;
  activeSettingsTab: SettingsTab;
  kindFilter: MediaKind | 'all';
  interfaceMode: InterfaceMode;
  enabledKinds: Record<MediaKind, boolean>;
  pendingRequestsCount: number;
  wantedCount: number;
  openIssuesCount: number;
  transfers: TransferItem[];
  onNavigate: (view: AppView, opts?: { kind?: MediaKind | 'all'; settingsTab?: SettingsTab }) => void;
  onChangeKindFilter: (kind: MediaKind | 'all') => void;
  onToggleInterfaceMode?: (mode: InterfaceMode) => void;
  onOpenCommandPalette: () => void;
  children: React.ReactNode;
}

const BROWSE_KINDS: { kind: MediaKind; label: string; icon: React.ComponentType<{ className?: string }> }[] = [
  { kind: 'movie', label: 'Movies', icon: Film },
  { kind: 'tv', label: 'TV Shows', icon: Tv },
  { kind: 'anime', label: 'Anime', icon: Sparkles },
];

export const AppShell: React.FC<AppShellProps> = ({
  activeView,
  activeSettingsTab,
  userName,
  kindFilter,
  interfaceMode,
  enabledKinds,
  pendingRequestsCount,
  wantedCount,
  openIssuesCount,
  transfers,
  onNavigate,
  onChangeKindFilter,
  onToggleInterfaceMode,
  onOpenCommandPalette,
  children,
}) => {
  const [queueOpen, setQueueOpen] = useState(false);
  const queueRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    const handleClickOutside = (e: MouseEvent) => {
      if (queueRef.current && !queueRef.current.contains(e.target as Node)) {
        setQueueOpen(false);
      }
    };
    if (queueOpen) document.addEventListener('mousedown', handleClickOutside);
    return () => document.removeEventListener('mousedown', handleClickOutside);
  }, [queueOpen]);

  const isNavActive = (view: AppView) => {
    if (view === 'settings') return activeView === 'settings' && activeSettingsTab !== 'system';
    if (view === 'library') return activeView === 'library' && kindFilter === 'all';
    return activeView === view;
  };

  const showKinds = ['discover', 'library', 'watchlist', 'requests', 'wanted', 'releases'].includes(activeView);
  const downloading = transfers.length;
  const initial = (userName || 'S').slice(0, 1).toUpperCase();
  const role = interfaceMode === 'pro' ? 'Administrator' : 'Household member';

  return (
    <div className="relative min-h-screen bg-surface text-on-surface flex flex-col lg:flex-row overflow-x-clip">
      <aside className="app-rail hidden lg:flex lg:flex-col lg:fixed lg:inset-y-0 lg:left-0 z-30">
        <div className="px-4 pt-5 pb-4 flex items-center gap-3 shrink-0">
          <button
            type="button"
            onClick={() => onNavigate('discover', { kind: 'all' })}
            className="flex items-center gap-3 text-left"
          >
            <img src="/assets/stories-mark.png" className="w-11 h-11 object-contain" alt="" />
            <div className="min-w-0">
              <div className="font-semibold text-[16px] tracking-tight text-on-surface leading-tight truncate">
                Stories on Hand
              </div>
              <div className="text-[12px] text-on-surface-variant mt-0.5">
                {interfaceMode === 'pro' ? 'Pro · Administrator' : 'Your household library'}
              </div>
            </div>
          </button>
        </div>

        <nav className="flex-1 overflow-y-auto px-3.5 py-1" aria-label="Primary">
          <SidebarButton icon={Compass} label="Discover" active={isNavActive('discover')} onClick={() => onNavigate('discover', { kind: 'all' })} />
          <SidebarButton icon={Calendar} label="Release calendar" active={isNavActive('calendar')} onClick={() => onNavigate('calendar')} />
          <SidebarButton icon={Inbox} label="Requests" active={isNavActive('requests')} badge={pendingRequestsCount > 0 ? pendingRequestsCount : undefined} onClick={() => onNavigate('requests')} />
          <SidebarButton icon={Library} label="My Library" active={isNavActive('library')} onClick={() => onNavigate('library', { kind: 'all' })} />
          <SidebarButton icon={Bookmark} label="Watchlist" active={isNavActive('watchlist')} onClick={() => onNavigate('watchlist')} />

          <div className="nav-label">Browse</div>
          {BROWSE_KINDS.filter((k) => enabledKinds[k.kind]).map(({ kind, label, icon }) => (
            <SidebarButton
              key={kind}
              icon={icon}
              label={label}
              active={activeView === 'library' && kindFilter === kind}
              onClick={() => onNavigate('library', { kind })}
            />
          ))}

          <div className="nav-label">Manage</div>
          {interfaceMode === 'pro' && (
            <><SidebarButton icon={Activity} label="Dashboard" active={isNavActive('dashboard')} onClick={() => onNavigate('dashboard')} />
            <SidebarButton icon={ListChecks} label="Wanted" active={isNavActive('wanted')} badge={wantedCount > 0 ? wantedCount : undefined} onClick={() => onNavigate('wanted')} /></>
          )}
          {interfaceMode === 'pro' && (
            <SidebarButton icon={Download} label="Releases" active={isNavActive('releases')} onClick={() => onNavigate('releases')} />
          )}
          <SidebarButton icon={AlertCircle} label="Issues" active={isNavActive('issues')} badge={openIssuesCount > 0 ? openIssuesCount : undefined} badgeTone="warning" onClick={() => onNavigate('issues')} />
          {interfaceMode === 'pro' && (
            <SidebarButton icon={Activity} label="System" active={activeView === 'settings' && activeSettingsTab === 'system'} onClick={() => onNavigate('settings', { settingsTab: 'system' })} />
          )}
        </nav>

        <div className="p-3.5 border-t border-[var(--line)] space-y-2 shrink-0">
          <SidebarButton icon={Settings} label="Settings" active={isNavActive('settings')} onClick={() => onNavigate('settings', { settingsTab: 'general' })} />
          <button
            type="button"
            onClick={() => onNavigate('settings', { settingsTab: 'general' })}
            className="w-full flex items-center gap-2.5 text-left rounded-xl px-3 py-2.5"
          >
            <span className="w-[34px] h-[34px] rounded-full grid place-items-center text-[13px] font-semibold text-white" style={{ background: 'linear-gradient(135deg,#5082FD,#2B4DB8)' }}>{initial}</span>
            <span className="min-w-0">
              <span className="block text-[13.5px] font-semibold truncate">{userName}</span>
              <span className="block text-[12px] text-on-surface-variant">{role}</span>
            </span>
          </button>
        </div>
      </aside>

      <div className="relative z-10 flex-1 flex flex-col lg:pl-[248px] min-w-0">
        <header className="app-toolbar sticky top-0 z-20 flex flex-wrap lg:flex-nowrap items-center gap-x-3 gap-y-2">
          <button
            type="button"
            onClick={() => onNavigate('discover', { kind: 'all' })}
            className="lg:hidden flex items-center gap-2 shrink-0"
            aria-label="Stories on Hand Home"
          >
            <img src="/assets/stories-mark.png" className="w-9 h-9 object-contain" alt="" />
            <span className="font-semibold text-[15px] lg:hidden">Stories on Hand</span>
          </button>

          {showKinds && (
            <div role="group" aria-label="Media type" className="type-chips order-last basis-full lg:order-none lg:basis-auto lg:shrink-0">
              {(
                [
                  { id: 'all', label: 'All' },
                  ...(enabledKinds.movie ? [{ id: 'movie' as const, label: 'Movies' }] : []),
                  ...(enabledKinds.tv ? [{ id: 'tv' as const, label: 'TV Shows' }] : []),
                  ...(enabledKinds.anime ? [{ id: 'anime' as const, label: 'Anime' }] : []),
                ] as { id: MediaKind | 'all'; label: string }[]
              ).map((tab) => (
                <button
                  key={tab.id}
                  type="button"
                  aria-pressed={kindFilter === tab.id}
                  className={kindFilter === tab.id ? 'on' : ''}
                  onClick={() => onChangeKindFilter(tab.id)}
                >
                  {tab.label}
                </button>
              ))}
            </div>
          )}

          <button
            type="button"
            onClick={onOpenCommandPalette}
            className="hidden md:flex flex-1 min-w-0 items-center justify-between gap-3 max-w-xl h-[42px] px-3.5 rounded-xl bg-[var(--navy-900)] border border-[var(--line-2)] text-sm text-on-surface-variant"
          >
            <span className="flex items-center gap-2.5 truncate">
              <Search className="w-4 h-4 shrink-0" />
              <span className="truncate">Search titles, people or genres</span>
            </span>
            <kbd className="px-1.5 py-0.5 rounded-md border border-[var(--line-2)] text-[11px] font-mono shrink-0">⌘K</kbd>
          </button>

          <div className="flex items-center gap-2 shrink-0 ml-auto">
            <button
              type="button"
              onClick={onOpenCommandPalette}
              className="md:hidden w-10 h-10 grid place-items-center rounded-xl bg-[var(--navy-900)] border border-[var(--line-2)] text-on-surface-variant"
              aria-label="Search"
            >
              <Search className="w-4 h-4" />
            </button>

            {interfaceMode === 'pro' && (
              <div className="sm:relative" ref={queueRef}>
                <button
                  type="button"
                  aria-label="Live download queue"
                  aria-expanded={queueOpen}
                  onClick={() => setQueueOpen((prev) => !prev)}
                  className="live-pill"
                >
                  <span className="dot" />
                  <span className="hidden sm:inline">{downloading ? `${downloading} downloading` : 'Live queue'}</span>
                  <span className="sm:hidden font-mono text-[12px]">{downloading}</span>
                </button>
                {queueOpen && (
                  <div className="queue-popover absolute inset-x-3 top-full mt-2 max-h-[65dvh] overflow-y-auto overscroll-contain sm:left-auto sm:right-0 sm:w-96 p-4 z-50">
                    <div className="flex items-center justify-between mb-3">
                      <div>
                        <div className="text-sm font-semibold">Live Download Queue</div>
                        <div className="text-[11px] font-mono text-on-surface-variant">
                          {transfers.length > 0 ? `${transfers.length} in queue` : 'No transfers to display'}
                        </div>
                      </div>
                      <button type="button" onClick={() => { setQueueOpen(false); onNavigate('requests'); }} className="text-xs text-primary hover:underline">
                        Requests
                      </button>
                    </div>
                    {transfers.length === 0 ? (
                      <div className="rounded-xl bg-[var(--navy-900)] border border-[var(--line)] p-5 text-center text-xs text-on-surface-variant">
                        No active downloads right now. Grab a release or approve a request to start.
                      </div>
                    ) : (
                      <div className="space-y-2.5 max-h-72 overflow-y-auto">
                        {transfers.map((tr) => (
                          <div key={tr.id} className="rounded-2xl bg-[var(--navy-900)] border border-[var(--line)] p-3">
                            <div className="text-xs font-medium truncate">{tr.title}</div>
                            <div className="text-[11px] text-on-surface-variant mt-0.5">{tr.client} · {tr.eta === 'ETA unknown' ? 'ETA unknown' : 'ETA ' + tr.eta}</div>
                            <div className="mt-2.5">
                              <div className="flex items-center justify-between text-[11px] font-mono text-on-surface-variant mb-1">
                                <span className="min-w-0 truncate">{tr.subtitle === tr.title ? '' : tr.subtitle}</span>
                                <span className="text-primary shrink-0">{tr.progress == null ? 'Downloading' : `${tr.progress}%`}</span>
                              </div>
                              <div className="h-1.5 rounded-full bg-white/10 overflow-hidden">
                                <div className="h-full rounded-full bg-primary" style={{ width: `${tr.progress ?? 0}%` }} />
                              </div>
                            </div>
                          </div>
                        ))}
                      </div>
                    )}
                  </div>
                )}
              </div>
            )}

            {onToggleInterfaceMode && (
              <div className="mode-switch" role="group" aria-label="Pro view">
                <button type="button" className={interfaceMode === 'simple' ? 'on' : ''} aria-pressed={interfaceMode === 'simple'} title="Switch to Simple member view" onClick={() => onToggleInterfaceMode('simple')}>Simple</button>
                <button type="button" className={interfaceMode === 'pro' ? 'on' : ''} aria-pressed={interfaceMode === 'pro'} title="Return to Pro admin view" onClick={() => onToggleInterfaceMode('pro')}>Pro</button>
              </div>
            )}

            <button
              type="button"
              onClick={() => onNavigate('settings', { settingsTab: 'general' })}
              className="hidden sm:grid w-[42px] h-[42px] place-items-center rounded-xl bg-[var(--navy-900)] border border-[var(--line-2)] text-on-surface-variant"
              aria-label="Notifications"
            >
              <Bell className="w-4 h-4" />
            </button>

            <button
              type="button"
              onClick={() => onNavigate('settings', { settingsTab: 'general' })}
              className="w-9 h-9 rounded-full grid place-items-center text-[13px] font-semibold text-white"
              style={{ background: 'linear-gradient(135deg,#5082FD,#2B4DB8)' }}
              title="General & Account settings"
              aria-label={`${userName} account`}
            >
              {initial}
            </button>
          </div>
        </header>

        <main className="flex-1 w-full max-w-[1440px] mx-auto px-4 sm:px-6 lg:px-8 py-5 pb-24 lg:pb-10">
          <div key={`${activeView}-${activeSettingsTab}`} className="animate-view-in">
            {children}
          </div>
        </main>
      </div>

      <nav className="app-dock lg:hidden fixed bottom-0 inset-x-0 z-30 flex items-center justify-around" aria-label="Mobile">
        {(
          [
            { view: 'discover', label: 'Discover', icon: Compass },
            { view: 'library', label: 'Library', icon: Library },
            { view: 'requests', label: 'Requests', icon: Inbox, badge: pendingRequestsCount },
            { view: 'wanted', label: 'Wanted', icon: ListChecks, badge: wantedCount },
            { view: 'settings', label: 'Settings', icon: Settings },
          ] as {
            view: AppView;
            label: string;
            icon: React.ComponentType<{ className?: string }>;
            badge?: number;
          }[]
        ).filter(i => interfaceMode === 'pro' || i.view !== 'wanted').map(({ view, label, icon: Icon, badge }) => {
          const active = activeView === view || (view === 'discover' && activeView === 'calendar');
          return (
            <button
              key={view}
              aria-current={active ? 'page' : undefined}
              type="button"
              onClick={() => onNavigate(view, view === 'settings' ? { settingsTab: 'general' } : { kind: 'all' })}
              className={`relative flex flex-col items-center justify-center gap-1 px-2 py-1.5 ${active ? 'text-[var(--blue-300)]' : 'text-on-surface-variant'}`}
            >
              <Icon className="w-5 h-5" />
              <span className="text-[11px] font-medium">{label}</span>
              {badge !== undefined && badge > 0 && (
                <span className="absolute top-0.5 right-1 min-w-[16px] h-4 px-1 rounded-full bg-[var(--blue)] text-white text-[9px] font-semibold flex items-center justify-center">
                  {badge}
                </span>
              )}
            </button>
          );
        })}
      </nav>
    </div>
  );
};

const SidebarButton: React.FC<{
  icon: React.ComponentType<{ className?: string }>;
  label: string;
  active: boolean;
  badge?: number;
  badgeTone?: 'primary' | 'warning';
  onClick: () => void;
}> = ({ icon: Icon, label, active, badge, badgeTone = 'primary', onClick }) => (
  <button type="button" onClick={onClick} className={`side-link ${active ? 'active' : ''}`}>
    <Icon className="w-4 h-4 shrink-0" />
    <span className="truncate">{label}</span>
    {badge !== undefined && <span className={`side-count ${badgeTone === 'warning' ? 'warn' : ''}`}>{badge}</span>}
  </button>
);
