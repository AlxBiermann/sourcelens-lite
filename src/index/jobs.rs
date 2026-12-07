use std::time::Duration;

use rusqlite::{params, Connection, OptionalExtension};
use tokio::sync::OwnedSemaphorePermit;

use crate::error::{ApiError, ApiResult};
use crate::index::pipeline::{self, ClaimedJob, JobOutcome};
use crate::index::{embed, store};
use crate::model::{JobStatus, RepoState, Trigger};
use crate::repositories::{self, CONNECTED_IDS};
use crate::state::{now, AppState};

/// How long an idle worker waits for a notification before looking for jobs again.
const IDLE_POLL: Duration = Duration::from_secs(5);
/// Finished jobs kept per repository.
const KEEP_FINISHED_JOBS: i64 = 50;
/// A purge waits at most this long for a running job of the repository to stop.
const PURGE_WAIT: Duration = Duration::from_secs(900);
const PURGE_POLL: Duration = Duration::from_millis(250);
/// Retries of a failed write of a job's result; the pause doubles from `FINISH_FIRST_PAUSE`.
const FINISH_RETRIES: u32 = 5;
const FINISH_FIRST_PAUSE: Duration = Duration::from_secs(1);
/// Error of a job whose real result could not be written.
const RESULT_NOT_SAVED: &str = "The job result could not be saved.";
/// Longest internal error cause stored with a failed job, in characters.
const ERROR_CAUSE_CHARS: usize = 300;

/// Queues a job; a repository has at most one queued job, a newer request replaces its target.
/// A `schedule` or `startup` request keeps the trigger of an already queued job, so a job queued
/// by a user or a webhook keeps its label and is not discarded as an idle background run.
pub async fn enqueue(
    state: &AppState,
    repo_id: i64,
    trigger: Trigger,
    target_commit: Option<&str>,
    force: bool,
) -> ApiResult<i64> {
    let target_commit = target_commit.map(str::to_string);
    let id = state
        .db
        .write(move |conn| {
            conn.query_row(
                "INSERT INTO jobs (repo_id, trigger, target_commit, force, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT (repo_id) WHERE status = 'queued' DO UPDATE SET
                   trigger = CASE WHEN excluded.trigger IN ('schedule', 'startup')
                     THEN jobs.trigger ELSE excluded.trigger END,
                   target_commit = excluded.target_commit,
                   force = max(force, excluded.force),
                   created_at = excluded.created_at
                 RETURNING id",
                params![repo_id, trigger, target_commit, force, now()],
                |row| row.get(0),
            )
        })
        .await?;
    state.job_notify.notify_waiters();
    Ok(id)
}

/// Queues a job for every connected repository; a failure for one does not stop the others.
pub async fn enqueue_all(state: &AppState, trigger: Trigger) -> ApiResult<usize> {
    let connected = state.db.read(repositories::connected_ids).await?;
    let mut queued = 0;
    for repo_id in connected {
        match enqueue(state, repo_id, trigger, None, false).await {
            Ok(_) => queued += 1,
            Err(err) => tracing::error!(repo_id, "queueing the {trigger} job failed: {err}"),
        }
    }
    Ok(queued)
}

/// Startup: fails interrupted jobs, queues a `startup` job per connected repository (not in dev
/// mode) and starts pending deletions in the background. A failure for one repository does not
/// stop the others.
pub async fn recover_and_reconcile(state: &AppState) -> ApiResult<()> {
    let finished_at = now();
    let deleting = state
        .db
        .write(move |conn| {
            conn.execute(
                "UPDATE jobs SET status = ?2, error = 'Interrupted by a restart.', finished_at = ?1
                 WHERE status = ?3",
                params![finished_at, JobStatus::Failed, JobStatus::Running],
            )?;
            repositories::ids_in_state(conn, RepoState::Deleting)
        })
        .await?;
    // Dev mode's demo repositories have no GitHub installation behind them: startup jobs would
    // fail on every start.
    if !state.cfg.dev_mode {
        if let Err(err) = enqueue_all(state, Trigger::Startup).await {
            tracing::error!("queueing the startup jobs failed: {err}");
        }
    }
    for repo_id in deleting {
        let task_state = state.clone();
        tokio::spawn(async move {
            if let Err(err) = purge_repository(&task_state, repo_id).await {
                tracing::error!(repo_id, "deleting repository index failed: {err}");
            }
        });
    }
    Ok(())
}

/// Starts `cfg.index_concurrency` workers that run queued jobs until the process exits. A job with
/// chunks to embed moves on to one of `cfg.embed_concurrency` embedding slots, so long embeddings
/// do not hold up checking and indexing other repositories.
pub fn spawn_workers(state: AppState) {
    for worker in 0..state.cfg.index_concurrency {
        let state = state.clone();
        tokio::spawn(async move {
            // A job whose result could not be written stays `running` and blocks its repository
            // until this worker manages to mark it failed.
            let mut unfinished: Option<i64> = None;
            loop {
                if let Some(job_id) = unfinished {
                    if let Err(err) = mark_failed(&state, job_id).await {
                        tracing::error!(worker, job_id, "recording the job failure failed: {err}");
                        tokio::time::sleep(IDLE_POLL).await;
                        continue;
                    }
                    unfinished = None;
                }
                let mut notified = std::pin::pin!(state.job_notify.notified());
                notified.as_mut().enable();
                match step(&state, true).await {
                    Ok(true) => {}
                    Ok(false) => {
                        let _ = tokio::time::timeout(IDLE_POLL, notified).await;
                    }
                    Err(err) => {
                        tracing::error!(worker, "index worker failed: {}", err.error);
                        unfinished = err.unfinished_job;
                        tokio::time::sleep(IDLE_POLL).await;
                    }
                }
            }
        });
    }
}

/// Claims one queued job, runs it to the end, embedding included, and records the result. `false`
/// when nothing was claimable.
pub async fn run_next(state: &AppState) -> ApiResult<bool> {
    step(state, false).await.map_err(|err| err.error)
}

/// Whether the repository has a queued job, which takes over from a running one.
pub(crate) fn queued_job_exists(conn: &Connection, repo_id: i64) -> rusqlite::Result<bool> {
    conn.prepare_cached("SELECT 1 FROM jobs WHERE repo_id = ?1 AND status = ?2")?
        .exists(params![repo_id, JobStatus::Queued])
}

struct StepError {
    error: ApiError,
    /// The claimed job whose result could not be written.
    unfinished_job: Option<i64>,
}

impl From<ApiError> for StepError {
    fn from(error: ApiError) -> Self {
        Self {
            error,
            unfinished_job: None,
        }
    }
}

/// Claims one queued job and runs it. With `hand_off`, a job with chunks to embed is left to
/// [`embed_in_background`] after indexing and this returns at once.
async fn step(state: &AppState, hand_off: bool) -> Result<bool, StepError> {
    let Some(job) = claim(state).await? else {
        return Ok(false);
    };
    let (job_id, repo_id, trigger) = (job.id, job.repo_id, job.trigger);
    let task_state = state.clone();
    // A separate task so a panic inside the pipeline fails the job instead of killing the worker.
    let result = match tokio::spawn(
        async move { run_until_embed(&task_state, job, hand_off).await },
    )
    .await
    {
        Ok(result) => result,
        Err(err) => Err(ApiError::internal(format!(
            "index job {job_id} aborted: {err}"
        ))),
    };
    if let Ok((outcome, true)) = result {
        tokio::spawn(embed_in_background(
            state.clone(),
            job_id,
            repo_id,
            trigger,
            outcome,
        ));
        return Ok(true);
    }
    let result = result.map(|(outcome, _)| outcome);
    if let Err(err) = &result {
        tracing::warn!(job_id, repo_id, "index job failed: {}", job_error(err));
    }
    finish(state, job_id, repo_id, trigger, result)
        .await
        .map_err(|error| StepError {
            error,
            unfinished_job: Some(job_id),
        })?;
    Ok(true)
}

/// Indexes the job's commit, then embeds its chunks, or with `hand_off` moves a job with chunks to
/// embed to `embed_wait` and returns `true` for it.
async fn run_until_embed(
    state: &AppState,
    job: ClaimedJob,
    hand_off: bool,
) -> ApiResult<(JobOutcome, bool)> {
    let (job_id, repo_id) = (job.id, job.repo_id);
    let mut outcome = pipeline::index_job(state, job).await?;
    if hand_off {
        let wait = embed::enter_wait(state, repo_id, job_id).await?;
        return Ok((outcome, wait));
    }
    outcome.embedded = embed::embed_pending(state, repo_id, job_id).await?;
    Ok((outcome, false))
}

/// Waits for an embedding slot, embeds the job's chunks and records the result.
async fn embed_in_background(
    state: AppState,
    job_id: i64,
    repo_id: i64,
    trigger: Trigger,
    mut outcome: JobOutcome,
) {
    let result = async {
        if let Some(_slot) = wait_for_embed_slot(&state, repo_id).await? {
            let task_state = state.clone();
            // A separate task so a panic fails the job instead of leaving it running.
            outcome.embedded = match tokio::spawn(async move {
                embed::embed_pending(&task_state, repo_id, job_id).await
            })
            .await
            {
                Ok(embedded) => embedded?,
                Err(err) => {
                    return Err(ApiError::internal(format!(
                        "embedding of job {job_id} aborted: {err}"
                    )))
                }
            };
        }
        Ok(outcome)
    }
    .await;
    if let Err(err) = &result {
        tracing::warn!(job_id, repo_id, "index job failed: {}", job_error(err));
    }
    if let Err(err) = finish(&state, job_id, repo_id, trigger, result).await {
        tracing::error!(job_id, "saving the job result failed: {err}");
        while let Err(err) = mark_failed(&state, job_id).await {
            tracing::error!(job_id, "recording the job failure failed: {err}");
            tokio::time::sleep(IDLE_POLL).await;
        }
    }
}

/// A free embedding slot, or `None` when the job should end without embedding: another job of the
/// repository was queued (it embeds the chunks after its own index phase) or the repository is no
/// longer connected.
async fn wait_for_embed_slot(
    state: &AppState,
    repo_id: i64,
) -> ApiResult<Option<OwnedSemaphorePermit>> {
    // Created once, so the job keeps its place in the queue of the semaphore.
    let mut acquire = std::pin::pin!(state.embed_slots.clone().acquire_owned());
    loop {
        let mut notified = std::pin::pin!(state.job_notify.notified());
        notified.as_mut().enable();
        let step_aside = state
            .db
            .read(move |conn| {
                Ok::<_, rusqlite::Error>(
                    queued_job_exists(conn, repo_id)?
                        || !repositories::is_connected(conn, repo_id)?,
                )
            })
            .await?;
        if step_aside {
            return Ok(None);
        }
        tokio::select! {
            slot = &mut acquire => return Ok(Some(slot.map_err(ApiError::internal)?)),
            _ = tokio::time::timeout(IDLE_POLL, notified) => {}
        }
    }
}

/// Waits until no job of the repository is running, then deletes its index and row, one batch
/// per writer turn so other writes can run in between.
pub async fn purge_repository(state: &AppState, repo_id: i64) -> ApiResult<()> {
    let started = tokio::time::Instant::now();
    loop {
        let running: bool = state
            .db
            .read(move |conn| {
                conn.query_row(
                    "SELECT EXISTS (SELECT 1 FROM jobs WHERE repo_id = ?1 AND status = ?2)",
                    params![repo_id, JobStatus::Running],
                    |row| row.get(0),
                )
            })
            .await?;
        if !running || started.elapsed() >= PURGE_WAIT {
            break;
        }
        tokio::time::sleep(PURGE_POLL).await;
    }
    loop {
        let done = state
            .db
            .write(move |conn| store::purge_batch(conn, repo_id))
            .await?;
        if done {
            return Ok(());
        }
    }
}

async fn claim(state: &AppState) -> ApiResult<Option<ClaimedJob>> {
    let started_at = now();
    let job = state
        .db
        .write(move |conn| {
            conn.query_row(
                &format!(
                    "UPDATE jobs SET status = 'running', started_at = ?1, phase = 'resolve'
                     WHERE id = (
                       SELECT j.id FROM jobs j
                       WHERE j.status = 'queued' AND j.repo_id IN ({CONNECTED_IDS})
                         AND NOT EXISTS (
                           SELECT 1 FROM jobs x WHERE x.repo_id = j.repo_id AND x.status = 'running'
                         )
                       ORDER BY j.id
                       LIMIT 1
                     )
                     RETURNING id, repo_id, trigger, target_commit, force"
                ),
                [started_at],
                |row| {
                    Ok(ClaimedJob {
                        id: row.get(0)?,
                        repo_id: row.get(1)?,
                        trigger: row.get(2)?,
                        target_commit: row.get(3)?,
                        force: row.get(4)?,
                    })
                },
            )
            .optional()
        })
        .await?;
    Ok(job)
}

/// Records the result of a job, retrying the write with growing pauses (a full disk can free up).
async fn finish(
    state: &AppState,
    job_id: i64,
    repo_id: i64,
    trigger: Trigger,
    result: ApiResult<JobOutcome>,
) -> ApiResult<()> {
    let discard = matches!(trigger, Trigger::Startup | Trigger::Schedule)
        && matches!(&result, Ok(o) if o.files_changed == 0 && o.files_deleted == 0 && o.files_skipped == 0 && o.embedded == 0);
    let (status, error) = match &result {
        Ok(_) => (JobStatus::Succeeded, None),
        Err(err) => (JobStatus::Failed, Some(job_error(err))),
    };
    let finished_at = now();
    let mut pause = FINISH_FIRST_PAUSE;
    let mut retries = 0;
    loop {
        let error = error.clone();
        let written = state
            .db
            .write(move |conn| {
                record_result(conn, job_id, repo_id, discard, status, error, finished_at)
            })
            .await;
        match written {
            Ok(()) => break,
            Err(err) if retries < FINISH_RETRIES => {
                tracing::warn!(job_id, "saving the job result failed, retrying: {err}");
                tokio::time::sleep(pause).await;
                pause *= 2;
                retries += 1;
            }
            Err(err) => return Err(err.into()),
        }
    }
    // A queued job of the same repository may have waited for this one.
    state.job_notify.notify_waiters();
    Ok(())
}

/// Error text of a failed job: the cause of an internal error, otherwise the error's message.
fn job_error(err: &ApiError) -> String {
    match &err.cause {
        Some(cause) => {
            let cause: String = cause.chars().take(ERROR_CAUSE_CHARS).collect();
            format!("Internal error: {cause}")
        }
        None => err.message.clone(),
    }
}

fn record_result(
    conn: &Connection,
    job_id: i64,
    repo_id: i64,
    discard: bool,
    status: JobStatus,
    error: Option<String>,
    finished_at: i64,
) -> rusqlite::Result<()> {
    if discard {
        conn.execute("DELETE FROM jobs WHERE id = ?1", [job_id])?;
    } else {
        conn.execute(
            "UPDATE jobs SET status = ?2, error = ?3, finished_at = ?4 WHERE id = ?1",
            params![job_id, status, error, finished_at],
        )?;
    }
    conn.execute(
        "DELETE FROM jobs
         WHERE repo_id = ?1 AND status IN ('succeeded', 'failed')
           AND id NOT IN (
             SELECT id FROM jobs
             WHERE repo_id = ?1 AND status IN ('succeeded', 'failed')
             ORDER BY id DESC
             LIMIT ?2
           )",
        params![repo_id, KEEP_FINISHED_JOBS],
    )?;
    Ok(())
}

/// Fallback after `finish` gave up: the smallest write that frees the repository for new jobs.
async fn mark_failed(state: &AppState, job_id: i64) -> ApiResult<()> {
    let finished_at = now();
    state
        .db
        .write(move |conn| {
            conn.execute(
                "UPDATE jobs SET status = ?2, finished_at = ?3, error = COALESCE(error, ?4)
                 WHERE id = ?1 AND status = ?5",
                params![
                    job_id,
                    JobStatus::Failed,
                    finished_at,
                    RESULT_NOT_SAVED,
                    JobStatus::Running
                ],
            )
        })
        .await?;
    state.job_notify.notify_waiters();
    Ok(())
}
