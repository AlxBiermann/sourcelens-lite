import { useEffect, useState, type CSSProperties, type FormEvent } from 'react';
import { api, type RerankSettings, type RerankSettingsInput, type RerankTestResult } from '../api';
import { Choice, Field } from '../components/Field';
import { LoadState } from '../components/LoadState';
import { Notice, PageHeader, SettingsTabs } from '../components/Shell';
import { useAction } from '../hooks/useAction';
import { useApi } from '../hooks/useApi';
import { useUser } from '../hooks/useSession';
import { count } from '../format';

const MIN_CANDIDATES = 5;
const MAX_CANDIDATES = 100;
const DEFAULT_CANDIDATES = 40;

type Form = {
  enabled: boolean;
  baseUrl: string;
  model: string;
  candidates: string;
  apiKey: string;
  clearApiKey: boolean;
};

function toForm(s: RerankSettings): Form {
  return {
    enabled: s.enabled,
    baseUrl: s.baseUrl,
    model: s.model,
    candidates: String(s.candidates || DEFAULT_CANDIDATES),
    apiKey: '',
    clearApiKey: false,
  };
}

function candidatesOf(form: Form): number {
  const n = Number.parseInt(form.candidates, 10);
  return Number.isFinite(n) ? Math.min(MAX_CANDIDATES, Math.max(MIN_CANDIDATES, n)) : DEFAULT_CANDIDATES;
}

function toInput(form: Form): RerankSettingsInput {
  return {
    enabled: form.enabled,
    baseUrl: form.baseUrl.trim(),
    model: form.model.trim(),
    candidates: candidatesOf(form),
    apiKey: form.apiKey ? form.apiKey : undefined,
    clearApiKey: form.clearApiKey || undefined,
  };
}

/** Where the reranker sits in a search, with the number of candidates it orders. */
function SearchPath({ enabled, candidates }: { enabled: boolean; candidates: number }) {
  return (
    <ol className="sl-job-steps" style={{ '--steps': 3 } as CSSProperties} aria-label="How a search runs">
      <li className="sl-job-step sl-job-step-done">
        <span className="sl-job-bar" />
        <span className="sl-job-step-name">Find candidates</span>
        <span className="sl-job-step-detail">By name, keyword and meaning</span>
      </li>
      <li className={enabled ? 'sl-job-step sl-job-step-running' : 'sl-job-step sl-job-step-skipped'}>
        <span className="sl-job-bar" style={{ '--p': '100%' } as CSSProperties}>
          {enabled ? <span className="sl-progress-fill" /> : null}
        </span>
        <span className="sl-job-step-name">Rerank the best {count(candidates)}</span>
        <span className="sl-job-step-detail">{enabled ? 'Searches of two or more words' : 'Off'}</span>
      </li>
      <li className="sl-job-step sl-job-step-done">
        <span className="sl-job-bar" />
        <span className="sl-job-step-name">Show results</span>
        <span className="sl-job-step-detail">8 by default, up to 20 per page</span>
      </li>
    </ol>
  );
}

export function SettingsRerank() {
  const user = useUser();
  const owner = user.role === 'owner';
  const settings = useApi<RerankSettings>('/api/settings/rerank', { pollMs: 30000 });
  const action = useAction();
  const [form, setForm] = useState<Form | null>(null);
  const [test, setTest] = useState<RerankTestResult | null>(null);
  const [saveError, setSaveError] = useState<string | null>(null);

  useEffect(() => {
    if (settings.data && form === null) setForm(toForm(settings.data));
  }, [settings.data, form]);

  function update<K extends keyof Form>(key: K, value: Form[K]) {
    setForm((current) => (current ? { ...current, [key]: value } : current));
    setTest(null);
  }

  function runTest() {
    if (!form) return;
    const input = toInput(form);
    setTest(null);
    setSaveError(null);
    void action.run(async () => setTest(await api.post<RerankTestResult>('/api/settings/rerank/test', input)), {
      key: 'test',
      onError: (error) => setTest({ ok: false, error }),
    });
  }

  function save(event: FormEvent) {
    event.preventDefault();
    if (!form) return;
    const input = toInput(form);
    setSaveError(null);
    setTest(null);
    void action.run(
      async () => {
        const saved = await api.put<RerankSettings>('/api/settings/rerank', input);
        setForm(toForm(saved));
        await settings.reload();
      },
      { key: 'save', success: () => 'Saved.', onError: setSaveError },
    );
  }

  const data = settings.data;
  const busy = action.busy !== null;
  const keyHint = !data?.apiKeySet
    ? 'Leave empty for servers without authentication.'
    : form && form.baseUrl.trim() !== data.baseUrl
      ? 'The saved key is only sent to the saved base URL.'
      : 'Leave empty to keep the saved key.';

  return (
    <div className="sl-page sl-page-settings">
      <PageHeader title="Settings" />
      <SettingsTabs owner={owner} />
      <p className="sl-prose sl-muted">
        A reranker reads the best candidates of a search together with the query and puts the ones that answer it first. It helps most with questions and phrases; a search for
        one name keeps its order. SourceLens calls any server that speaks the Cohere rerank API, such as Cohere or a LiteLLM gateway. Providers usually bill per reranked
        search; a repeated search comes from the cache.
      </p>
      {!owner ? <Notice>Only admins can change rerank settings.</Notice> : null}
      <LoadState state={settings} />

      {form && data ? (
        <>
          <SearchPath enabled={form.enabled} candidates={candidatesOf(form)} />
          <dl className="sl-facts">
            <div className="sl-fact">
              <dt className="sl-fact-label">Reranked today</dt>
              <dd className="sl-fact-value">{count(data.rerankedToday)}</dd>
            </div>
            <div className="sl-fact">
              <dt className="sl-fact-label">Last 30 days</dt>
              <dd className="sl-fact-value">{count(data.rerankedLast30Days)}</dd>
            </div>
          </dl>

          <form className="sl-form" onSubmit={save}>
            <fieldset className="sl-fieldset" disabled={!owner}>
              <legend className="sl-visually-hidden">Rerank settings</legend>
              <label className="sl-switch">
                <input type="checkbox" role="switch" className="sl-switch-input" checked={form.enabled} onChange={(e) => update('enabled', e.target.checked)} />
                <span>Use reranking</span>
              </label>
              <Field label="Base URL" hint="SourceLens calls {base URL}/rerank, for example https://api.cohere.com/v2 or the /v1 address of your LiteLLM gateway.">
                {(props) => <input {...props} className="sl-input sl-input-mono" type="url" value={form.baseUrl} onChange={(e) => update('baseUrl', e.target.value)} autoComplete="off" spellCheck={false} />}
              </Field>
              <Field label="API key" hint={keyHint}>
                {(props) => (
                  <input {...props} className="sl-input sl-input-mono" type="password" value={form.apiKey} placeholder={data.apiKeySet ? 'Saved' : undefined} onChange={(e) => update('apiKey', e.target.value)} autoComplete="new-password" disabled={form.clearApiKey} />
                )}
              </Field>
              {data.apiKeySet ? <Choice type="checkbox" checked={form.clearApiKey} onChange={(checked) => update('clearApiKey', checked)} label="Remove saved key" /> : null}
              <Field label="Model" hint="For example rerank-v3.5 or Cohere-rerank-v4.0-fast.">
                {(props) => <input {...props} className="sl-input sl-input-mono" value={form.model} onChange={(e) => update('model', e.target.value)} autoComplete="off" spellCheck={false} />}
              </Field>
              <Field label="Candidates" hint={`Best results of a search that the reranker orders, ${MIN_CANDIDATES} to ${MAX_CANDIDATES}. More find better answers further down and take a little longer; Cohere bills up to 100 as one search.`}>
                {(props) => <input {...props} className="sl-input sl-input-short" type="number" min={MIN_CANDIDATES} max={MAX_CANDIDATES} inputMode="numeric" value={form.candidates} onChange={(e) => update('candidates', e.target.value)} />}
              </Field>
            </fieldset>

            {test ? (
              <p className={test.ok ? 'sl-result-ok' : 'sl-field-error'} role="status">
                {test.ok ? `Connected. ${test.latencyMs} ms.` : test.error}
              </p>
            ) : null}
            {saveError ? (
              <p className="sl-field-error" role="alert">
                {saveError}
              </p>
            ) : null}

            {owner ? (
              <div className="sl-actions">
                <button type="submit" className="sl-button sl-button-primary" disabled={busy}>
                  Save rerank settings
                </button>
                <button type="button" className="sl-button sl-button-secondary" disabled={busy || !form.baseUrl.trim() || !form.model.trim()} onClick={runTest}>
                  Test connection
                </button>
              </div>
            ) : null}
          </form>
        </>
      ) : null}
    </div>
  );
}
