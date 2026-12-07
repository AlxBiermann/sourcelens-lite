import type { CSSProperties, ReactNode } from 'react';
import { Link } from 'react-router';
import type { Repository } from '../api';
import { ago, count, plural, shortSha } from '../format';
import { StatusBlock, clampedProgress, jobProgressText, repoStatus, type RepoStatus } from './StatusBlock';

function detail(repo: Repository, status: RepoStatus, embeddingsOn: boolean): ReactNode {
  switch (status) {
    case 'indexing':
      return repo.activeJob ? jobProgressText(repo.activeJob) : null;
    case 'failed': {
      const error = repo.lastJob?.error ?? 'Indexing failed.';
      return (
        <span className="sl-row-error" title={error}>
          {error}
        </span>
      );
    }
    case 'disconnected':
      return repo.stateReason ?? 'No access on GitHub';
    case 'queued':
      return repo.indexedCommit ? plural(repo.fileCount, 'file') : 'Waiting to index';
    case 'ready':
      return (
        <>
          {plural(repo.fileCount, 'file')}
          {repo.indexedAt ? <span className="sl-row-time">{ago(repo.indexedAt)}</span> : null}
          {embeddingsOn && repo.chunkCount > 0 && repo.embeddedCount < repo.chunkCount ? (
            <span className="sl-row-time">
              {count(repo.embeddedCount)} of {count(repo.chunkCount)} chunks embedded
            </span>
          ) : null}
        </>
      );
  }
}

export function RepoRow({ repo, embeddingsOn, onSync, syncing }: { repo: Repository; embeddingsOn: boolean; onSync: (repo: Repository) => void; syncing: boolean }) {
  const status = repoStatus(repo);
  const progress = status === 'indexing' && repo.activeJob ? clampedProgress(repo.activeJob, embeddingsOn) : null;

  return (
    <li className="sl-row" style={progress === null ? undefined : ({ '--p': `${progress}%` } as CSSProperties)}>
      <div className="sl-row-grid">
        <span className="sl-row-status">
          <StatusBlock status={status} />
        </span>
        <span className="sl-row-name">
          <Link className="sl-row-link" to={`/repositories/${repo.id}`}>
            {repo.fullName}
          </Link>
          {repo.private ? <span className="sl-private">Private</span> : null}
        </span>
        <span className="sl-row-meta">
          <span className="sl-row-branch" title={repo.effectiveBranch}>
            {repo.effectiveBranch}
          </span>
          <span className="sl-row-commit">{shortSha(repo.indexedCommit)}</span>
          <span className="sl-row-detail">{detail(repo, status, embeddingsOn)}</span>
        </span>
        <span className="sl-row-action">
          {repo.activeJob ? null : (
            <button type="button" className="sl-button sl-button-secondary sl-button-small sl-row-button" disabled={syncing} onClick={() => onSync(repo)}>
              {status === 'disconnected' ? 'Check access' : 'Sync now'}
            </button>
          )}
        </span>
      </div>
      {progress === null ? null : (
        <span className="sl-row-bar" role="progressbar" aria-label={`Indexing ${repo.fullName}`} aria-valuemin={0} aria-valuemax={100} aria-valuenow={Math.round(progress)}>
          <span className="sl-progress-fill" />
        </span>
      )}
    </li>
  );
}
