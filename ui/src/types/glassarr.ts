export type AppView =
  | 'discover'
  | 'library'
  | 'requests'
  | 'watchlist'
  | 'dashboard'
  | 'wanted'
  | 'calendar'
  | 'releases'
  | 'issues'
  | 'detail'
  | 'settings';

export type SettingsTab =
  | 'updates'
  | 'general'
  | 'indexers'
  | 'connections'
  | 'libraries'
  | 'quality'
  | 'household'
  | 'system'
  | 'logs';

export type InterfaceMode = 'pro' | 'simple';

export type MediaKind = 'movie' | 'tv' | 'anime';

export type MediaStatus =
  | 'available'
  | 'downloading'
  | 'upgrade_wanted'
  | 'requested'
  | 'partial'
  | 'unknown'
  | 'requestable';

export interface Episode {
  page: number;
  canMonitor: boolean;
  id: string;
  season: number;
  number: number;
  title: string;
  airDate: string;
  downloaded: boolean;
  monitored: boolean;
  quality?: string;
  size?: string;
}

export interface MediaItem {
  id: string;
  title: string;
  year: number | string;
  kind: MediaKind;
  rating: string;
  score: number;
  runtime: string;
  creatorOrNetwork?: string;
  genres: string[];
  synopsis: string;
  posterUrl: string;
  accentGradient: string;
  status: MediaStatus;
  cardState: import('../status').CardState;
  canMonitor?: boolean;
  canRequest?: boolean;
  backdrop?: string;
  releaseNote?: string;
  requestId?: number;
  qualityLabel: string;
  qualityProfile: string;
  cutoffTarget?: string;
  fileSize: string;
  formatCodec: string;
  monitored: boolean;
  watchlisted: boolean;
  progress?: number;
  seasonsCount?: number;
  unitsHave?: number;
  unitsTotal?: number;
  unitLabel?: string;
  nextAiring?: string;
  episodes?: Episode[];
  seasonNumbers?: number[];
}

export interface ReleaseItem {
  id: string;
  mediaId: string;
  title: string;
  kind: MediaKind;
  resolution: string;
  protocol: 'usenet' | 'torrent';
  indexer: string;
  size: string;
  healthLabel: string;
  healthTone: 'success' | 'warning';
  age: string;
  score?: number;
  freeleech?: boolean;
  installed?: boolean;
  grabbed?: boolean;
  selectable?: boolean;
  targetApp: string;
}

export interface TransferItem {
  id: string;
  title: string;
  subtitle: string;
  client: string;
  progress?: number;
  eta: string;
  tone: 'primary' | 'tertiary';
}

export interface HouseholdRequest {
  phase?: string;
  issueCode?: string;
  scopeLabel?: string;
  id: string;
  mediaId?: string;
  title: string;
  kind: MediaKind;
  posterUrl: string;
  requestedBy: string;
  quality: string;
  status: 'pending' | 'downloading' | 'ready' | 'declined' | 'waiting' | 'active';
  canManage: boolean;
  createdAt: string;
  canRemove: boolean;
  retryDetails?: {unit:string;reason:string;retryAt:number}[];
  canStart: boolean;
  canPick?: boolean;
  canRetryImport: boolean;
  statusText: string;
  searchingCount?: number;
  queuedCount?: number;
  nextCheck?: string;
  transfers: TransferItem[];
  progress?: number;
  requestedAt: string;
  note?: string;
}

export interface WantedItem {
  id: string;
  mediaId: string;
  title: string;
  kind: MediaKind;
  posterUrl: string;
  tab: 'missing' | 'cutoff';
  unit?: string;
  message: string;
  state: 'waiting' | 'searching' | 'upgrade';
  currentQuality?: string;
  cutoffQuality?: string;
  formatScore?: number;
  cutoffScore?: number;
}

export interface CalendarEvent {
  id: string;
  mediaId: string;
  title: string;
  posterUrl: string;
  kind: MediaKind;
  dayNumber: number;
  dayGroupLabel: string;
  dayTag?: string;
  badgeText: string;
  badgeTone: 'primary' | 'warning' | 'tertiary';
  metaText: string;
  statusText: string;
  statusTone: 'primary' | 'success' | 'neutral' | 'tertiary';
  actionType?: 'releases' | 'detail';
}

export interface IssueItem {
  id: string;
  mediaId?: string;
  title: string;
  kind: MediaKind;
  category: 'Video / Audio' | 'Subtitles' | 'Missing Episode' | 'Wrong Metadata';
  description: string;
  reportedBy: string;
  reportedAt: string;
  status: 'open' | 'resolved';
}

export interface IndexerItem {
  id: string;
  name: string;
  protocol: 'usenet' | 'torrent';
  tierLabel: string;
  priority: number;
  enabled: boolean;
  latencyMs: number;
  status: 'healthy' | 'warning';
  statusTag?: string;
  metaText: string;
  url: string;
}

export interface QualityProfile {
  id: string;
  name: string;
  cutoff: string;
  description: string;
  isDefault: boolean;
}

export interface ServiceConnection {
  id: string;
  name: string;
  category: 'Media Server' | 'Catalog' | 'Subtitles';
  url: string;
  status: 'connected' | 'warning' | 'disconnected';
  detail: string;
  enabled: boolean;
}

export interface LibraryFolder {
  id: string;
  label: string;
  kind: MediaKind;
  path: string;
  itemCount: number;
  sizeLabel: string;
  autoImport: boolean;
  lastScan: string;
}

export interface RecycleBinItem {
  id: string;
  title: string;
  kind: MediaKind;
  filePath: string;
  size: string;
  deletedAt: string;
  expiresInDays: number;
}

export interface BlocklistEntry {
  id: string;
  releaseTitle: string;
  indexer: string;
  reason: string;
  blockedAt: string;
  mediaTitle: string;
}

export interface HouseholdUser {
  id: string;
  name: string;
  email: string;
  role: 'Administrator' | 'Member' | 'Kids';
  linkedProvider: 'Local' | 'Plex' | 'Jellyfin';
  autoApprove: boolean;
  weeklyLimit: number;
  requestsThisWeek: number;
}

export interface BackupEntry {
  id: string;
  filename: string;
  createdAt: string;
  size: string;
  trigger: 'Scheduled' | 'Manual';
}

export interface ScheduledTask {
  id: string;
  name: string;
  interval: string;
  lastRun: string;
  nextRun: string;
  status: 'idle' | 'running';
}

export interface ImportListEntry {
  id: string;
  name: string;
  source: 'Trakt' | 'IMDb' | 'AniList' | 'Letterboxd';
  kind: MediaKind;
  enabled: boolean;
  autoRequest: boolean;
  matchedCount: number;
}

export interface ToastMessage {
  undo?:()=>void;
  id: number;
  message: string;
  tone: 'success' | 'primary' | 'warning';
}

export interface GlassarrState {
  media: MediaItem[];
  releases: ReleaseItem[];
  transfers: TransferItem[];
  requests: HouseholdRequest[];
  wanted: WantedItem[];
  calendar: CalendarEvent[];
  issues: IssueItem[];
  indexers: IndexerItem[];
  profiles: QualityProfile[];
  connections: ServiceConnection[];
  libraryFolders: LibraryFolder[];
  recycleBin: RecycleBinItem[];
  recycleRetentionDays: number;
  blocklist: BlocklistEntry[];
  users: HouseholdUser[];
  backups: BackupEntry[];
  backupSettings: {
    enabled: boolean;
    intervalHours: number;
    keep: number;
  };
  tasks: ScheduledTask[];
  importLists: ImportListEntry[];
  enabledKinds: Record<MediaKind, boolean>;
  subtitleSettings: {
    autoDownload: boolean;
    languages: string[];
    hearingImpaired: boolean;
    providers: string[];
  };
  policies: {
    autoApproveMovies: boolean;
    autoApproveSeries: boolean;
    allow4KRequests: boolean;
    weeklyQuota: number;
  };
  notificationPrefs: {
    requestApproved: boolean;
    mediaAvailable: boolean;
    episodeAired: boolean;
    issueReported: boolean;
    browserPush: boolean;
  };
  interfaceMode: InterfaceMode;
}