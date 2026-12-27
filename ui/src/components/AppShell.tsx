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
  ChevronDown,
  ChevronRight,
  HardDrive,
  Radio,
  Pause,
  SlidersHorizontal,
  User,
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
  libraryCount?: number;
  readyCount: number;
  activeSettingsTab: SettingsTab;
  kindFilter: MediaKind | 'all';
  interfaceMode: InterfaceMode;
  enabledKinds: Record<MediaKind, boolean>;
  pendingRequestsCount: number;
  wantedCount: number;
  openIssuesCount: number;
  enabledIndexersCount?: number;
  transfers: TransferItem[];
  onNavigate: (view: AppView, opts?: { kind?: MediaKind | 'all'; settingsTab?: SettingsTab }) => void;
  onChangeKindFilter: (kind: MediaKind | 'all') => void;
  onToggleInterfaceMode: (mode: InterfaceMode) => void;
  onOpenCommandPalette: () => void;
  onCancelTransfer: (id: string) => void;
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
  libraryCount,
  readyCount,
  kindFilter,
  interfaceMode,
  enabledKinds,
  pendingRequestsCount,
  wantedCount,
  openIssuesCount,
  enabledIndexersCount,
  transfers,
  onNavigate,
  onChangeKindFilter,
  onToggleInterfaceMode,
  onOpenCommandPalette,
  onCancelTransfer,
  children,
}) => {
  const [browseOpen, setBrowseOpen] = useState(true);
  const [queueOpen, setQueueOpen] = useState(false);
  const queueRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    const handleClickOutside = (e: MouseEvent) => {
      if (queueRef.current && !queueRef.current.contains(e.target as Node)) {
        setQueueOpen(false);
      }
    };
    if (queueOpen) {
      document.addEventListener('mousedown', handleClickOutside);
    }
    return () => document.removeEventListener('mousedown', handleClickOutside);
  }, [queueOpen]);


  const isNavActive = (view: AppView) => {
    if (view === 'settings') {
      return activeView === 'settings' && activeSettingsTab !== 'system';
    }
    if (view === 'library') {
      return activeView === 'library' && kindFilter === 'all';
    }
    return activeView === view;
  };

  return (
    <div className="relative min-h-screen bg-surface text-on-surface flex flex-col lg:flex-row overflow-x-clip">
      {/* Ambient frosted glass light blooms */}
      <div
        aria-hidden="true"
        className="pointer-events-none fixed inset-0 overflow-hidden z-0"
      >
        <div className="absolute -top-40 -left-32 w-[520px] h-[520px] rounded-full bg-primary/[0.07] blur-[140px]" />
        <div className="absolute top-1/3 -right-40 w-[460px] h-[460px] rounded-full bg-tertiary/[0.06] blur-[150px]" />
        <div className="absolute -bottom-48 left-1/3 w-[540px] h-[380px] rounded-full bg-primary/[0.04] blur-[140px]" />
      </div>

      {/* Desktop Left Sidebar */}
      <aside className="hidden lg:flex lg:flex-col lg:w-64 lg:fixed lg:inset-y-0 lg:left-0 z-30 bg-surface-container-low/80 backdrop-blur-2xl border-r border-outline-variant/30">
        {/* Brand Header */}
        <div className="h-16 px-5 flex items-center gap-3 border-b border-outline-variant/20 shrink-0">
          <button
            type="button"
            onClick={() => onNavigate('discover', { kind: 'all' })}
            className="flex items-center gap-3 text-left group focus:outline-none"
          >
            <div className="w-9 h-9 rounded-xl bg-gradient-to-br from-primary/30 via-primary/15 to-tertiary/25 border border-primary/35 shadow-[0_0_20px_rgba(137,206,255,0.18)] flex items-center justify-center shrink-0 group-hover:scale-[1.03] transition-transform">
              <Sparkles className="w-4 h-4 text-primary" />
            </div>
            <div className="min-w-0">
              <div className="font-display font-semibold text-[15px] tracking-tight text-on-surface leading-tight truncate">
                Stories on Hand
              </div>
              <div className="text-[11px] text-on-surface-variant/80 tracking-wide uppercase font-mono">
                Video Hub
              </div>
            </div>
          </button>
        </div>

        {/* Sidebar Scroll Area */}
        <nav className="flex-1 overflow-y-auto px-3 py-4 space-y-5">
          {/* Primary Section */}
          <div className="space-y-1">
            <SidebarButton
              icon={Compass}
              label="Discover"
              active={isNavActive('discover')}
              onClick={() => onNavigate('discover', { kind: 'all' })}
            />
            <SidebarButton
              icon={Inbox}
              label="Requests"
              active={isNavActive('requests')}
              badge={pendingRequestsCount > 0 ? pendingRequestsCount : undefined}
              badgeTone="tertiary"
              onClick={() => onNavigate('requests')}
            />
            <SidebarButton
              icon={Library}
              label="My Library"
              active={isNavActive('library')}
              onClick={() => onNavigate('library', { kind: 'all' })}
            />
            <SidebarButton
              icon={Bookmark}
              label="Watchlist"
              active={isNavActive('watchlist')}
              onClick={() => onNavigate('watchlist')}
            />
          </div>

          {/* Collapsible Browse All Section */}
          <div>
            <button
              type="button"
              onClick={() => setBrowseOpen((prev) => !prev)}
              className="w-full px-3 py-1.5 flex items-center justify-between text-[11px] font-mono uppercase tracking-wider text-on-surface-variant/75 hover:text-on-surface transition-colors"
            >
              <span>Browse</span>
              {browseOpen ? (
                <ChevronDown className="w-3.5 h-3.5" />
              ) : (
                <ChevronRight className="w-3.5 h-3.5" />
              )}
            </button>
            {browseOpen && (
              <div className="mt-1 space-y-1">
                {BROWSE_KINDS.filter((k) => enabledKinds[k.kind]).map(({ kind, label, icon }) => (
                  <SidebarButton
                    key={kind}
                    icon={icon}
                    label={label}
                    active={activeView === 'library' && kindFilter === kind}
                    onClick={() => onNavigate('library', { kind })}
                  />
                ))}
              </div>
            )}
          </div>

          {/* Manage Section */}
          <div>
            <div className="px-3 py-1.5 text-[11px] font-mono uppercase tracking-wider text-on-surface-variant/75">
              Manage
            </div>
            <div className="mt-1 space-y-1">
              <SidebarButton
                icon={ListChecks}
                label="Wanted"
                active={isNavActive('wanted')}
                badge={wantedCount > 0 ? wantedCount : undefined}
                badgeTone="primary"
                onClick={() => onNavigate('wanted')}
              />
              <SidebarButton
                icon={Calendar}
                label="Calendar"
                active={isNavActive('calendar')}
                onClick={() => onNavigate('calendar')}
              />
              {interfaceMode === 'pro' && (
                <SidebarButton
                  icon={Download}
                  label="Releases"
                  active={isNavActive('releases')}
                  onClick={() => onNavigate('releases')}
                />
              )}
              <SidebarButton
                icon={AlertCircle}
                label="Issues"
                active={isNavActive('issues')}
                badge={openIssuesCount > 0 ? openIssuesCount : undefined}
                badgeTone="warning"
                onClick={() => onNavigate('issues')}
              />
              <SidebarButton
                icon={Activity}
                label="Activity"
                active={activeView === 'settings' && activeSettingsTab === 'system'}
                onClick={() => onNavigate('settings', { settingsTab: 'system' })}
              />
            </div>
          </div>
        </nav>

        {/* Footer Settings + Storage Pool Glass Card */}
        <div className="p-3 border-t border-outline-variant/25 space-y-3 shrink-0">
          <SidebarButton
            icon={Settings}
            label="Settings"
            active={isNavActive('settings')}
            onClick={() => onNavigate('settings', { settingsTab: 'general' })}
          />

          <button
            type="button"
            onClick={() => onNavigate('settings', { settingsTab: 'libraries' })}
            className="w-full text-left rounded-2xl p-3 bg-surface-container/65 border border-outline-variant/30 hover:border-primary/40 transition-colors"
          >
            <div className="flex items-center justify-between text-xs mb-2">
              <span className="flex items-center gap-1.5 text-on-surface font-medium">
                <HardDrive className="w-3.5 h-3.5 text-primary" />
                Library
              </span>
              <span className="font-mono text-[11px] text-primary">{libraryCount ?? '—'}</span>
            </div>
            <div className="h-1.5 rounded-full bg-surface-container-highest overflow-hidden mb-2">
              <div
                className="h-full rounded-full bg-gradient-to-r from-primary to-tertiary"
                style={{ width: `${libraryCount ? Math.min(100, 100 * readyCount / libraryCount) : 0}%` }}
              />
            </div>
            <div className="flex items-center justify-between text-[11px] text-on-surface-variant font-mono">
              <span>{readyCount} available on page</span>
              <span className="flex items-center gap-1 text-success">
                <span className="w-1.5 h-1.5 rounded-full bg-success" />
                {enabledIndexersCount ?? '—'} idx
              </span>
            </div>
          </button>
        </div>
      </aside>

      {/* Main Content Area */}
      <div className="relative z-10 flex-1 flex flex-col lg:pl-64 min-w-0">
        {/* Sticky Frosted Top Bar */}
        <header className="sticky top-0 z-20 px-4 lg:px-8 py-2.5 xl:py-0 xl:min-h-16 flex flex-wrap xl:flex-nowrap items-center justify-between gap-x-3 gap-y-2 bg-surface/75 backdrop-blur-2xl border-b border-outline-variant/25">
          {/* Left: Mobile Brand + Media Kind Switcher */}
          <div className="contents">
            <button
              type="button"
              onClick={() => onNavigate('discover', { kind: 'all' })}
              className="lg:hidden w-8 h-8 rounded-xl bg-primary/20 border border-primary/35 flex items-center justify-center shrink-0"
              aria-label="Stories on Hand Home"
            >
              <Sparkles className="w-4 h-4 text-primary" />
            </button>

            <div role="group" aria-label="Media type" className="inline-flex items-center p-1 rounded-xl glass-well order-last basis-full flex-wrap xl:order-none xl:basis-auto xl:shrink-0">
              {(
                [
                  { id: 'all', label: 'All' },
                  ...(enabledKinds.movie ? [{ id: 'movie' as const, label: 'Movies' }] : []),
                  ...(enabledKinds.tv ? [{ id: 'tv' as const, label: 'TV Shows' }] : []),
                  ...(enabledKinds.anime ? [{ id: 'anime' as const, label: 'Anime' }] : []),
                ] as { id: MediaKind | 'all'; label: string }[]
              ).map((tab) => {
                const active = kindFilter === tab.id;
                return (
                  <button
                    key={tab.id}
                    type="button"
                    aria-pressed={active}
                    onClick={() => onChangeKindFilter(tab.id)}
                    className={`flex-1 xl:flex-none min-h-9 xl:min-h-0 px-2.5 sm:px-3 py-1 rounded-lg text-xs font-medium whitespace-nowrap transition-all ${
                      active
                        ? 'bg-primary/20 text-primary border border-primary/40 shadow-[inset_0_1px_0_rgba(255,255,255,0.14),0_0_14px_rgba(137,206,255,0.18)]'
                        : 'text-on-surface-variant hover:text-on-surface border border-transparent'
                    }`}
                  >
                    {tab.label}
                  </button>
                );
              })}
            </div>
          </div>

          {/* Center: Global Search / Command Palette Trigger */}
          <button
            type="button"
            onClick={onOpenCommandPalette}
            className="hidden md:flex flex-1 min-w-0 items-center justify-between gap-3 max-w-md px-3.5 py-2 rounded-xl bg-surface-container/70 hover:bg-surface-container-high/75 border border-outline-variant/35 hover:border-primary/40 text-sm text-on-surface-variant transition-all"
          >
            <span className="flex items-center gap-2.5 truncate">
              <Search className="w-4 h-4 text-on-surface-variant/80 shrink-0" />
              <span className="truncate">Search titles, releases, or settings…</span>
            </span>
            <kbd className="px-1.5 py-0.5 rounded-md bg-surface-container-highest/80 border border-outline-variant/40 text-[11px] font-mono text-on-surface-variant shrink-0">
              ⌘K
            </kbd>
          </button>

          {/* Right Controls: Mobile Search, Live Queue, Pro/Simple Mode, Account */}
          <div className="flex items-center gap-2 shrink-0">
            <button
              type="button"
              onClick={onOpenCommandPalette}
              className="md:hidden p-2 rounded-xl bg-surface-container/70 border border-outline-variant/35 text-on-surface-variant hover:text-on-surface"
              aria-label="Search"
            >
              <Search className="w-4 h-4" />
            </button>

            {/* Live Queue Popover */}
            <div className="relative" ref={queueRef}>
              <button
                type="button"
                onClick={() => setQueueOpen((prev) => !prev)}
                className={`flex items-center gap-2 px-3 py-1.5 rounded-xl border text-xs font-medium transition-all ${
                  queueOpen || transfers.length > 0
                    ? 'bg-surface-container/80 border-primary/35 text-on-surface hover:border-primary/55'
                    : 'bg-surface-container/60 border-outline-variant/30 text-on-surface-variant hover:text-on-surface'
                }`}
              >
                <span className="relative flex h-2 w-2">
                  {transfers.length > 0 && (
                    <span className="animate-ping absolute inline-flex h-full w-full rounded-full bg-primary opacity-75" />
                  )}
                  <span
                    className={`relative inline-flex rounded-full h-2 w-2 ${
                      transfers.length > 0 ? 'bg-primary' : 'bg-on-surface-variant/50'
                    }`}
                  />
                </span>
                <span className="hidden sm:inline">Live queue</span>
                <span className="font-mono text-[11px] px-1.5 py-0.5 rounded-md bg-primary/15 text-primary">
                  {transfers.length}
                </span>
              </button>

              {queueOpen && (
                <div className="absolute right-0 mt-2 w-80 sm:w-96 rounded-2xl bg-surface-container-high/95 backdrop-blur-2xl border border-outline-variant/45 shadow-2xl p-4 z-50">
                  <div className="flex items-center justify-between mb-3">
                    <div>
                      <div className="text-sm font-display font-semibold text-on-surface">
                        Live Download Queue
                      </div>
                      <div className="text-[11px] font-mono text-on-surface-variant">
                        {transfers.length > 0
                          ? `${transfers.length} in queue`
                          : 'No transfers to display'}
                      </div>
                    </div>
                    <button
                      type="button"
                      onClick={() => {
                        setQueueOpen(false);
                        onNavigate('settings', { settingsTab: 'system' });
                      }}
                      className="text-xs text-primary hover:underline"
                    >
                      Activity
                    </button>
                  </div>

                  {transfers.length === 0 ? (
                    <div className="rounded-xl bg-surface-container/60 border border-outline-variant/25 p-5 text-center text-xs text-on-surface-variant">
                      No active downloads right now. Grab a release or approve a request to start.
                    </div>
                  ) : (
                    <div className="space-y-2.5 max-h-72 overflow-y-auto">
                      {transfers.map((tr) => (
                        <div
                          key={tr.id}
                          className="rounded-xl bg-surface-container/80 border border-outline-variant/30 p-3"
                        >
                          <div className="flex items-start justify-between gap-2">
                            <div className="min-w-0">
                              <div className="text-xs font-medium text-on-surface truncate">
                                {tr.title}
                              </div>
                              <div className="text-[11px] text-on-surface-variant flex items-center gap-1.5 mt-0.5">
                                <Radio className="w-3 h-3 text-primary" />
                                <span>{tr.client}</span>
                                <span>·</span>
                                <span className="font-mono">{tr.eta}</span>
                              </div>
                            </div>
                            <button
                              type="button"
                              onClick={() => onCancelTransfer(tr.id)}
                              className="p-1 rounded-lg text-on-surface-variant hover:text-error hover:bg-error/10 transition-colors"
                              title="Pause transfer"
                            >
                              <Pause className="w-3.5 h-3.5" />
                            </button>
                          </div>
                          <div className="mt-2.5">
                            <div className="flex items-center justify-between text-[11px] font-mono text-on-surface-variant mb-1">
                              <span>
                                {tr.downloadedGB} / {tr.totalGB} GB
                              </span>
                              <span className="text-primary">
                                {tr.progress}% · {tr.subtitle}
                              </span>
                            </div>
                            <div className="h-1.5 rounded-full bg-surface-container-highest overflow-hidden">
                              <div
                                className={`h-full rounded-full transition-all ${
                                  tr.tone === 'tertiary' ? 'bg-tertiary' : 'bg-primary'
                                }`}
                                style={{ width: `${tr.progress}%` }}
                              />
                            </div>
                          </div>
                        </div>
                      ))}
                    </div>
                  )}
                </div>
              )}
            </div>

            {/* Pro / Simple Mode Toggle */}
            <div className="hidden sm:inline-flex items-center p-0.5 rounded-xl bg-surface-container/70 border border-outline-variant/30">
              <button
                type="button"
                onClick={() => onToggleInterfaceMode('pro')}
                className={`px-2.5 py-1 rounded-lg text-[11px] font-medium flex items-center gap-1 transition-all ${
                  interfaceMode === 'pro'
                    ? 'bg-primary/20 text-primary'
                    : 'text-on-surface-variant hover:text-on-surface'
                }`}
              >
                <SlidersHorizontal className="w-3 h-3" />
                Pro
              </button>
              <button
                type="button"
                onClick={() => onToggleInterfaceMode('simple')}
                className={`px-2.5 py-1 rounded-lg text-[11px] font-medium transition-all ${
                  interfaceMode === 'simple'
                    ? 'bg-tertiary/20 text-tertiary'
                    : 'text-on-surface-variant hover:text-on-surface'
                }`}
              >
                Simple
              </button>
            </div>

            {/* Account Button */}
            <button
              type="button"
              onClick={() => onNavigate('settings', { settingsTab: 'general' })}
              className="flex items-center gap-2 pl-1.5 pr-2.5 py-1 rounded-xl bg-surface-container/75 border border-outline-variant/35 hover:border-primary/45 transition-colors"
              title="General & Account settings"
            >
              <div className="w-6 h-6 rounded-lg bg-gradient-to-br from-primary/30 to-tertiary/30 border border-primary/40 flex items-center justify-center text-[11px] font-semibold text-on-surface">
                <User className="w-3.5 h-3.5 text-primary" />
              </div>
              <span className="hidden xl:inline max-w-32 truncate text-xs font-medium text-on-surface">{userName}</span>
            </button>
          </div>
        </header>

        {/* Page Body */}
        <main className="flex-1 w-full max-w-[1440px] mx-auto px-4 sm:px-6 lg:px-8 py-6 pb-24 lg:pb-10">
          <div key={`${activeView}-${activeSettingsTab}`} className="animate-view-in">
            {children}
          </div>
        </main>
      </div>

      {/* Mobile 5-Tab Frosted Bottom Bar */}
      <nav className="lg:hidden fixed bottom-0 inset-x-0 z-30 h-16 px-2 bg-surface-container-low/90 backdrop-blur-2xl border-t border-outline-variant/30 flex items-center justify-around">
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
        ).map(({ view, label, icon: Icon, badge }) => {
          const active =
            view === 'settings' ? activeView === 'settings' : activeView === view;
          return (
            <button
              key={view}
              type="button"
              onClick={() =>
                onNavigate(
                  view,
                  view === 'settings' ? { settingsTab: 'general' } : { kind: 'all' }
                )
              }
              className={`relative flex flex-col items-center justify-center gap-0.5 px-3 py-1.5 rounded-xl transition-colors ${
                active ? 'text-primary' : 'text-on-surface-variant'
              }`}
            >
              <Icon className="w-5 h-5" />
              <span className="text-[10px] font-medium">{label}</span>
              {badge !== undefined && badge > 0 && (
                <span className="absolute top-1 right-1.5 min-w-[16px] h-4 px-1 rounded-full bg-tertiary text-[#101418] text-[9px] font-mono font-bold flex items-center justify-center">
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

interface SidebarButtonProps {
  icon: React.ComponentType<{ className?: string }>;
  label: string;
  active: boolean;
  badge?: number;
  badgeTone?: 'primary' | 'tertiary' | 'warning';
  onClick: () => void;
}

const SidebarButton: React.FC<SidebarButtonProps> = ({
  icon: Icon,
  label,
  active,
  badge,
  badgeTone = 'primary',
  onClick,
}) => {
  const badgeStyles =
    badgeTone === 'tertiary'
      ? 'bg-tertiary/20 text-tertiary border-tertiary/30'
      : badgeTone === 'warning'
      ? 'bg-warning/20 text-warning border-warning/30'
      : 'bg-primary/20 text-primary border-primary/30';

  return (
    <button
      type="button"
      onClick={onClick}
      className={`w-full flex items-center justify-between gap-2.5 px-3 py-2 rounded-xl text-[13px] font-medium transition-all ${
        active
          ? 'bg-primary/15 text-primary border border-primary/30 shadow-[inset_0_1px_0_rgba(255,255,255,0.06)]'
          : 'text-on-surface-variant hover:text-on-surface hover:bg-surface-container/70 border border-transparent'
      }`}
    >
      <span className="flex items-center gap-2.5 truncate">
        <Icon className={`w-4 h-4 shrink-0 ${active ? 'text-primary' : 'text-on-surface-variant/85'}`} />
        <span className="truncate">{label}</span>
      </span>
      {badge !== undefined && (
        <span
          className={`px-1.5 py-0.5 rounded-md text-[10px] font-mono font-semibold border ${badgeStyles}`}
        >
          {badge}
        </span>
      )}
    </button>
  );
};
