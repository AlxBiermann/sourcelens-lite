import type { CSSProperties } from 'react';
import type { Repository } from '../api';
import { clockTime, count, plural } from '../format';
import { useEta } from '../hooks/useEta';
import { progressStatus } from './JobProgress';

/** Progress of every running and waiting job, above the repository list. */
export function SyncSummary({ repos, embeddingsOn, pausedUntil }: { repos: Repository[]; embeddingsOn: boolean; pausedUntil: number | null }) {
  const active = repos.filter((repo) => repo.activeJob !== null);
  // Jobs waiting for an embedding slot count as waiting, like queued ones.
  const running = active.filter((repo) => repo.activeJob?.status === 'running' && repo.activeJob.phase !== 'embed_wait').length;
  const waiting = active.length - running;
  // Speed from the embedded chunks of every repository: it does not jump when a job finishes.
  const embedded = repos.reduce((sum, repo) => sum + repo.embeddedCount, 0);
  const activeChunks = active.reduce((sum, repo) => sum + repo.chunkCount, 0);
  const activeEmbedded = active.reduce((sum, repo) => sum + repo.embeddedCount, 0);
  const remaining = activeChunks - activeEmbedded;
  const eta = useEta(embeddingsOn && active.length > 0 ? 'all' : null, embedded, embedded + remaining);
  if (active.length === 0) return null;

  const jobs = waiting > 0 ? `${count(running)} syncing, ${count(waiting)} waiting` : `${count(running)} syncing`;
  if (!embeddingsOn) {
    return (
      <section className="sl-job" aria-label="Sync progress">
        <p className="sl-job-headline">
          Syncing {plural(running, 'repository', 'repositories')}
          {waiting > 0 ? `, ${count(waiting)} waiting` : ''}
        </p>
      </section>
    );
  }

  const share = activeEmbedded / Math.max(activeChunks, 1);
  const status = progressStatus(eta, pausedUntil);
  const headline = remaining === 0 ? 'Indexing files' : status.headline;

  return (
    <section className="sl-job" aria-label="Sync progress">
      <span
        className="sl-job-bar"
        role="progressbar"
        aria-label="Chunks embedded in syncing repositories"
        aria-valuemin={0}
        aria-valuemax={100}
        aria-valuenow={Math.round(share * 100)}
        style={{ '--p': `${Math.min(100, share * 100)}%` } as CSSProperties}
      >
        <span className="sl-progress-fill" />
      </span>
      <p className="sl-job-headline">{headline}</p>
      {remaining > 0 && status.note ? <p className="sl-job-note">{status.note}</p> : null}
      <dl className="sl-facts">
        <div className="sl-fact">
          <dt className="sl-fact-label">Repositories</dt>
          <dd className="sl-fact-value">{jobs}</dd>
        </div>
        <div className="sl-fact">
          <dt className="sl-fact-label">Chunks embedded</dt>
          <dd className="sl-fact-value">
            {count(activeEmbedded)} of {count(activeChunks)}
          </dd>
        </div>
        {eta.rate !== null ? (
          <div className="sl-fact">
            <dt className="sl-fact-label">Speed</dt>
            <dd className="sl-fact-value">{count(Math.round(eta.rate * 60_000))} chunks a minute</dd>
          </div>
        ) : null}
        {eta.finishAt !== null && !status.quiet ? (
          <div className="sl-fact">
            <dt className="sl-fact-label">Finishes around</dt>
            <dd className="sl-fact-value">{clockTime(eta.finishAt)}</dd>
          </div>
        ) : null}
      </dl>
    </section>
  );
}
