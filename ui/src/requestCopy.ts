import type { HouseholdRequest } from './types/glassarr';

export const PIPELINE_STEPS = ['Requested', 'Approved', 'Downloading', 'Importing', 'Available'] as const;

export type PipelineState = {
  current: number;
  failed: boolean;
  label: string;
  tone: 'blue' | 'amber' | 'green' | 'red';
};

const technical: [RegExp, string][] = [
  [/search interrupted during shutdown/i, 'Search paused after a restart. Stories on Hand will try again automatically.'],
  [/full subtitles missing or unverified/i, 'Some subtitles are still missing. Another check is scheduled.'],
  [/waiting for home release/i, 'Waiting for the home release before downloading.'],
  [/client offline/i, 'The download client is offline. Stories on Hand will retry when it is back.'],
  [/illustrative pending request/i, 'Waiting for a matching release.'],
  [/simulated episode downloads/i, 'Downloading the requested episodes.'],
  [/ready in the fictional library/i, 'Ready in your library.'],
];

export function errorCode(text: string | undefined): string | undefined {
  const match = text?.match(/\bSOH-[A-Z0-9-]+\b/);
  return match?.[0];
}

export function plainRequestStatus(req: Pick<HouseholdRequest, 'status' | 'statusText' | 'transfers' | 'retryDetails'>): string {
  const source = [req.statusText, ...(req.retryDetails ?? []).map(d => d.reason)].filter(Boolean).join(' · ');
  for (const [pattern, copy] of technical) {
    if (pattern.test(source)) return copy;
  }
  if (req.status === 'pending') return 'Waiting for approval.';
  if (req.status === 'declined') return 'This request was declined.';
  if (req.status === 'waiting') return 'Approved. Waiting to start the download.';
  if (req.status === 'downloading') {
    const progress = req.transfers.find(t => t.progress != null)?.progress;
    return progress != null ? `Downloading · ${progress}%` : 'Downloading.';
  }
  if (req.status === 'ready') return 'Available in your library.';
  if (/import/i.test(req.statusText)) return 'Moving the download into your library.';
  if (/partial/i.test(req.statusText)) return 'Some episodes are ready. The rest are still in progress.';
  if (/attention|fail|error|stopped/i.test(req.statusText)) return 'This request needs attention.';
  return req.statusText || 'Request in progress.';
}

export function pipelineFor(req: Pick<HouseholdRequest, 'status' | 'statusText' | 'canRetryImport'>): PipelineState {
  const text = req.statusText || '';
  const failed = req.canRetryImport || /attention|fail|error|stopped|permission/i.test(text);
  if (req.status === 'declined') return { current: 0, failed: true, label: 'Declined', tone: 'red' };
  if (failed) {
    const current = /import/i.test(text) ? 3 : /download/i.test(text) ? 2 : 1;
    return { current, failed: true, label: 'Needs attention', tone: 'red' };
  }
  if (req.status === 'pending') return { current: 0, failed: false, label: 'Waiting for approval', tone: 'amber' };
  if (req.status === 'waiting') return { current: 1, failed: false, label: 'Approved', tone: 'blue' };
  if (req.status === 'downloading') return { current: 2, failed: false, label: 'Downloading', tone: 'blue' };
  if (/import/i.test(text)) return { current: 3, failed: false, label: 'Importing', tone: 'blue' };
  if (req.status === 'ready') return { current: 4, failed: false, label: 'Available', tone: 'green' };
  if (/partial/i.test(text)) return { current: 3, failed: false, label: 'Partially available', tone: 'blue' };
  return { current: 1, failed: false, label: 'In progress', tone: 'blue' };
}

export function pipelineCounts(requests: HouseholdRequest[]) {
  const counts = { requested: 0, approved: 0, downloading: 0, importing: 0, available: 0, attention: 0 };
  for (const req of requests) {
    const pipe = pipelineFor(req);
    if (pipe.failed) counts.attention += 1;
    else if (pipe.current === 0) counts.requested += 1;
    else if (pipe.current === 1) counts.approved += 1;
    else if (pipe.current === 2) counts.downloading += 1;
    else if (pipe.current === 3) counts.importing += 1;
    else counts.available += 1;
  }
  return counts;
}
