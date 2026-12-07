import { useEffect, useState } from 'react';

/** Progress older than this does not count towards the speed, so the estimate follows rate limits. */
const WINDOW_MS = 5 * 60_000;
/** Shortest span of samples that gives an estimate. */
const MIN_SPAN_MS = 20_000;
/** No progress for this long reads as stalled. */
const STALL_MS = 90_000;

type Sample = { t: number; done: number };

export type Eta = {
  /** Units per millisecond over the window; null until there is enough to go on. */
  rate: number | null;
  /** Unix milliseconds at which `total` is reached at `rate`. */
  finishAt: number | null;
  /** Milliseconds since `done` last changed. */
  stalledMs: number;
  stalled: boolean;
};

/**
 * Speed and finish time of a count that grows towards `total`, from samples taken while the page
 * is open. Samples reset when `key` changes; null `key` stops sampling. `seedT` (Unix ms) is when
 * `done` was 0, if known, so the first estimate does not wait for the window to fill.
 */
export function useEta(key: string | null, done: number, total: number, seedT: number | null = null): Eta {
  const [state, setState] = useState<{ key: string | null; samples: Sample[] }>({ key: null, samples: [] });
  useEffect(() => {
    if (key === null) return;
    const now = Date.now();
    setState((prev) => {
      const base = prev.key === key ? prev.samples : seedT !== null ? [{ t: seedT, done: 0 }] : [];
      if (base.length > 0 && base[base.length - 1].done === done) return prev.key === key ? prev : { key, samples: base };
      const next = [...base, { t: now, done }];
      // Keep the newest sample at or before the window start, so the window spans its full length.
      let start = 0;
      while (start + 1 < next.length && next[start + 1].t <= now - WINDOW_MS) start++;
      return { key, samples: next.slice(start) };
    });
  }, [key, done, seedT]);

  const samples = state.key === key ? state.samples : [];
  const now = Date.now();
  const first = samples[0];
  const last = samples[samples.length - 1];
  const span = first ? now - first.t : 0;
  const rate = first && last && span >= MIN_SPAN_MS && last.done > first.done ? (last.done - first.done) / span : null;
  const stalledMs = last ? now - last.t : 0;
  return {
    rate,
    finishAt: rate ? now + Math.max(0, total - done) / rate : null,
    stalledMs,
    stalled: key !== null && stalledMs >= STALL_MS && done < total,
  };
}
