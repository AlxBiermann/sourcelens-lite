import { useEffect, useMemo, useRef, useState } from 'react';
import { api, type GhRepository, type Installation, type Repository } from '../api';
import { Dialog } from '../components/Dialog';
import { Field } from '../components/Field';
import { LoadState } from '../components/LoadState';
import { count } from '../format';
import { useAction } from '../hooks/useAction';
import { useApi } from '../hooks/useApi';
import { useSession } from '../hooks/useSession';

/** Rows rendered per installation, active repositories first; the filter narrows the rest. */
const MAX_ROWS = 200;

export function AddRepositories({ open, onClose, onConnected }: { open: boolean; onClose: () => void; onConnected: (repo: Repository) => void }) {
  const { state } = useSession();
  const installations = useApi<Installation[]>(open ? '/api/github/repositories' : null);
  const [filter, setFilter] = useState('');
  const [connected, setConnected] = useState<Record<string, true>>({});
  const action = useAction();
  const filterInput = useRef<HTMLInputElement>(null);

  const groups = useMemo(() => {
    const needle = filter.trim().toLowerCase();
    return (installations.data ?? []).map((installation) => {
      const active: GhRepository[] = [];
      const archived: GhRepository[] = [];
      for (const repo of installation.repositories) {
        if (needle && !repo.fullName.toLowerCase().includes(needle)) continue;
        (repo.archived ? archived : active).push(repo);
      }
      return { installation, active, archived };
    });
  }, [installations.data, filter]);

  // The list arrives after the dialog opened, when "Close" already has focus; move it to the filter.
  const hasList = (installations.data?.length ?? 0) > 0;
  useEffect(() => {
    if (hasList) filterInput.current?.focus();
  }, [hasList]);

  function connect(fullName: string) {
    void action.run(
      async () => {
        const repo = await api.post<Repository>('/api/repositories', { fullName });
        setConnected((current) => ({ ...current, [fullName]: true }));
        onConnected(repo);
      },
      { key: fullName, success: `Connected ${fullName}` },
    );
  }

  const installUrl = state?.setup.installUrl;
  const empty = installations.data !== null && installations.data.length === 0;
  const visible = groups.reduce((sum, group) => sum + group.active.length + group.archived.length, 0);

  function row(repo: GhRepository) {
    const isConnected = repo.connected || connected[repo.fullName] === true;
    return (
      <li key={repo.githubId} className="sl-pick">
        <span className="sl-pick-name">
          {repo.fullName}
          {repo.private ? <span className="sl-private">Private</span> : null}
        </span>
        <span className="sl-pick-branch">{repo.defaultBranch}</span>
        <button
          type="button"
          className={isConnected ? 'sl-button sl-button-quiet sl-button-small sl-pick-button' : 'sl-button sl-button-secondary sl-button-small sl-pick-button'}
          disabled={isConnected || action.busy !== null}
          onClick={() => connect(repo.fullName)}
        >
          {isConnected ? 'Connected' : 'Connect'}
        </button>
      </li>
    );
  }

  return (
    <Dialog
      open={open}
      title="Add repositories"
      onClose={onClose}
      wide
      actions={
        <button type="button" className="sl-button sl-button-secondary" onClick={onClose}>
          Close
        </button>
      }
    >
      <LoadState state={installations} />
      {empty ? (
        <div className="sl-empty">
          <p className="sl-empty-text">The GitHub App is not installed anywhere you can access.</p>
          {installUrl ? (
            <a className="sl-button sl-button-primary" href={installUrl} target="_blank" rel="noreferrer">
              Install on GitHub
            </a>
          ) : null}
        </div>
      ) : null}
      {hasList ? (
        <div className="sl-stack">
          <Field label="Filter repositories">
            {(props) => <input {...props} ref={filterInput} type="search" className="sl-input" value={filter} onChange={(e) => setFilter(e.target.value)} autoComplete="off" spellCheck={false} />}
          </Field>
          {filter && visible === 0 ? <p className="sl-muted">No repository matches "{filter.trim()}".</p> : null}
          {groups.map(({ installation, active, archived }) => {
            const total = active.length + archived.length;
            const shownArchived = archived.slice(0, Math.max(0, MAX_ROWS - active.length));
            return (
              <section key={installation.installationId} className="sl-account" aria-label={installation.account.login}>
                <div className="sl-account-head">
                  {installation.account.avatarUrl ? <img className="sl-avatar" src={installation.account.avatarUrl} alt="" width={32} height={32} /> : null}
                  <h3 className="sl-account-name">{installation.account.login}</h3>
                  <a className="sl-link sl-account-manage" href={installation.manageUrl} target="_blank" rel="noreferrer">
                    Change which repositories GitHub shares
                  </a>
                </div>
                {installation.truncated ? <p className="sl-hint">Showing the first 1,000 repositories. Filter on GitHub to narrow access.</p> : null}
                {active.length > 0 ? <ul className="sl-picklist">{active.slice(0, MAX_ROWS).map(row)}</ul> : null}
                {shownArchived.length > 0 ? (
                  <>
                    <h4 className="sl-picklist-heading">Archived</h4>
                    <ul className="sl-picklist sl-picklist-archived">{shownArchived.map(row)}</ul>
                  </>
                ) : null}
                {total > MAX_ROWS ? (
                  <p className="sl-muted">
                    Showing {count(MAX_ROWS)} of {count(total)}. Type in the filter to narrow.
                  </p>
                ) : null}
              </section>
            );
          })}
        </div>
      ) : null}
    </Dialog>
  );
}
