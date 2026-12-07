import type { CSSProperties } from 'react';
import type { Job } from '../api';
import { clockTime, count, duration, timeLeft } from '../format';
import { useEta, type Eta } from '../hooks/useEta';

type StepState = 'waiting' | 'running' | 'done' | 'skipped';
type Step = { name: string; state: StepState; detail: string; share?: number };

/**
 * Headline of running work, on the repository page and the overview: the provider's rate-limit pause
 * (`pausedUntil`, Unix seconds) first, then a stall, then the time left. `note` explains a pause or a
 * stall of embeddings; `quiet` hides the finish time, which means little while nothing moves.
 */
export function progressStatus(eta: Eta, pausedUntil: number | null): { headline: string; note: string | null; quiet: boolean } {
  const pausedFor = pausedUntil === null ? 0 : pausedUntil - Date.now() / 1000;
  if (pausedFor > 0)
    return {
      headline: `Paused for ${duration(0, pausedFor)}`,
      note: 'The embedding provider is limiting requests. Every job waits and then continues on its own; a job fails only after 10 minutes of limits.',
      quiet: true,
    };
  if (eta.stalled) return { headline: `No progress for ${duration(0, eta.stalledMs / 1000)}`, note: 'The embedding provider is answering slowly.', quiet: true };
  if (eta.finishAt !== null) return { headline: timeLeft(eta.finishAt - Date.now()), note: null, quiet: false };
  return { headline: 'Estimating time left', note: null, quiet: false };
}

function steps(job: Job, embeddingsOn: boolean): Step[] {
  const waiting = job.status === 'queued';
  const phase = job.phase ?? 'resolve';
  const read: Step = {
    name: 'Read branch',
    state: waiting ? 'waiting' : phase === 'resolve' ? 'running' : 'done',
    detail: waiting ? 'Waiting' : phase === 'resolve' ? 'Running' : 'Done',
  };
  let index: Step;
  if (waiting || phase === 'resolve') index = { name: 'Index files', state: 'waiting', detail: 'Waiting' };
  else if (phase === 'index')
    index = {
      name: 'Index files',
      state: 'running',
      detail: `${count(job.filesDone)} of ${count(job.filesTotal)} files`,
      share: job.filesDone / Math.max(job.filesTotal, 1),
    };
  // files_total is set only when the job indexed a new commit.
  else if (job.filesTotal === 0) index = { name: 'Index files', state: 'skipped', detail: 'No file changes' };
  else index = { name: 'Index files', state: 'done', detail: `${count(job.filesTotal)} files` };
  if (!embeddingsOn) return [read, index];
  let embed: Step;
  if (waiting || (phase !== 'embed' && phase !== 'embed_wait')) embed = { name: 'Embed chunks', state: 'waiting', detail: 'Waiting' };
  else if (phase === 'embed_wait') embed = { name: 'Embed chunks', state: 'waiting', detail: `${count(job.embedTotal)} chunks, waiting for a free slot` };
  else
    embed = {
      name: 'Embed chunks',
      state: 'running',
      detail: `${count(job.embedDone)} of ${count(job.embedTotal)} chunks`,
      share: job.embedDone / Math.max(job.embedTotal, 1),
    };
  return [read, index, embed];
}

export function JobProgress({ job, embeddingsOn, pausedUntil }: { job: Job; embeddingsOn: boolean; pausedUntil: number | null }) {
  const list = steps(job, embeddingsOn);
  const counting = job.status === 'running' && (job.phase === 'index' || job.phase === 'embed') ? job.phase : null;
  const done = counting === 'embed' ? job.embedDone : counting === 'index' ? job.filesDone : 0;
  const total = counting === 'embed' ? job.embedTotal : counting === 'index' ? job.filesTotal : 0;
  // Indexing began with the job; embedding may have waited for a slot first, so it gets no seed.
  const seedT = counting === 'index' && job.startedAt !== null ? job.startedAt * 1000 : null;
  const eta = useEta(counting ? `${job.id}:${counting}` : null, done, total, seedT);

  const status = progressStatus(eta, counting === 'embed' ? pausedUntil : null);
  let headline: string;
  if (job.status === 'queued') headline = 'Waiting to start';
  else if (job.phase === 'embed_wait') headline = 'Waiting for other embeddings to finish';
  else if (counting === null) headline = 'Reading the branch';
  else headline = status.headline;

  return (
    <section className="sl-job" aria-label="Indexing progress">
      <ol className="sl-job-steps" style={{ '--steps': list.length } as CSSProperties}>
        {list.map((step) => (
          <li key={step.name} className={`sl-job-step sl-job-step-${step.state}`}>
            {step.share === undefined ? (
              <span className="sl-job-bar" />
            ) : (
              <span
                className="sl-job-bar"
                role="progressbar"
                aria-label={step.name}
                aria-valuemin={0}
                aria-valuemax={100}
                aria-valuenow={Math.round(step.share * 100)}
                style={{ '--p': `${Math.min(100, step.share * 100)}%` } as CSSProperties}
              >
                <span className="sl-progress-fill" />
              </span>
            )}
            <span className="sl-job-step-name">{step.name}</span>
            <span className="sl-job-step-detail">{step.detail}</span>
          </li>
        ))}
      </ol>
      <p className="sl-job-headline">{headline}</p>
      {counting === 'embed' && status.note ? <p className="sl-job-note">{status.note}</p> : null}
      <dl className="sl-facts">
        {eta.finishAt !== null && !status.quiet ? (
          <div className="sl-fact">
            <dt className="sl-fact-label">Finishes around</dt>
            <dd className="sl-fact-value">{clockTime(eta.finishAt)}</dd>
          </div>
        ) : null}
        {eta.rate !== null ? (
          <div className="sl-fact">
            <dt className="sl-fact-label">Speed</dt>
            <dd className="sl-fact-value">
              {count(Math.round(eta.rate * 60_000))} {counting === 'embed' ? 'chunks' : 'files'} a minute
            </dd>
          </div>
        ) : null}
        {job.startedAt !== null ? (
          <div className="sl-fact">
            <dt className="sl-fact-label">Running for</dt>
            <dd className="sl-fact-value">{duration(job.startedAt, null)}</dd>
          </div>
        ) : null}
      </dl>
    </section>
  );
}
