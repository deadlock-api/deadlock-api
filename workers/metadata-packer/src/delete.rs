//! Deletes loose files whose pack was published at least `delete_grace` ago, behind the
//! `metadata_packer_delete` flag. A row is deleted only while the index still has an entry for
//! its match and kind (`queue::due_deletions`), so every deleted file stays readable. Once an
//! hour it also drops the queue rows of files deleted more than a day ago.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Instant;

use futures::StreamExt as _;
use metrics::counter;
use object_store::path::Path;
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};

use crate::{Ctx, queue};

const BATCH: usize = 5000;
/// Keys per `DeleteObjects` request.
const KEYS_PER_REQUEST: usize = 1000;
/// Rows of deleted (or vanished) files are kept this long, for debugging, then purged.
const PURGE_AFTER_S: u64 = 24 * 3600;
/// How often the purge runs (each run scans the queue).
const PURGE_EVERY: core::time::Duration = core::time::Duration::from_secs(3600);
/// Rows per purge statement.
const PURGE_BATCH: usize = 50_000;

pub(crate) async fn delete_loop(ctx: Arc<Ctx>, shutdown: CancellationToken) {
    let mut tick = tokio::time::interval(core::time::Duration::from_secs(20));
    let mut last_purge: Option<Instant> = None;
    loop {
        tokio::select! {
            () = shutdown.cancelled() => return,
            _ = tick.tick() => {}
        }
        if last_purge.is_none_or(|t| t.elapsed() >= PURGE_EVERY) {
            last_purge = Some(Instant::now());
            purge(&ctx, &shutdown).await;
        }
        if !ctx.flag(queue::FLAG_DELETE).await {
            continue;
        }
        loop {
            match delete_batch(&ctx).await {
                Ok(0) => break,
                Ok(deleted) => info!("Deleted {deleted} packed loose files"),
                Err(e) => {
                    warn!("Deleting packed files failed: {e}");
                    break;
                }
            }
            if shutdown.is_cancelled() || !ctx.flag(queue::FLAG_DELETE).await {
                break;
            }
        }
    }
}

async fn purge(ctx: &Ctx, shutdown: &CancellationToken) {
    let mut purged = 0_u64;
    while !shutdown.is_cancelled() {
        match queue::purge_done(ctx.pg(), PURGE_AFTER_S, PURGE_BATCH).await {
            Ok(0) => break,
            Ok(n) => purged = purged.saturating_add(n),
            Err(e) => {
                warn!("Purging deleted queue rows failed: {e}");
                break;
            }
        }
    }
    if purged > 0 {
        info!("Purged {purged} queue rows of deleted files");
    }
}

async fn delete_batch(ctx: &Ctx) -> Result<usize, sqlx::Error> {
    let due = queue::due_deletions(ctx.pg(), ctx.cfg.delete_grace.as_secs(), BATCH).await?;
    if due.is_empty() {
        return Ok(0);
    }
    let mut by_bucket: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (bucket, key) in due {
        by_bucket.entry(bucket).or_default().push(key);
    }
    let mut deleted = Vec::new();
    for (bucket_name, keys) in by_bucket {
        let Some(bucket) = ctx.bucket(&bucket_name) else {
            warn!("Packed rows in unknown bucket {bucket_name}");
            continue;
        };
        for chunk in keys.chunks(KEYS_PER_REQUEST) {
            ctx.limiter.acquire().await;
            let paths: Vec<_> = chunk.iter().map(|k| Ok(Path::from(k.as_str()))).collect();
            let paths = futures::stream::iter(paths).boxed();
            let results: Vec<_> = bucket.store.delete_stream(paths).collect().await;
            for result in results {
                match result {
                    Ok(path) => deleted.push((bucket_name.clone(), path.to_string())),
                    Err(object_store::Error::NotFound { path, .. }) => {
                        deleted.push((bucket_name.clone(), path));
                    }
                    Err(e) => {
                        counter!("metadata_packer.delete_errors").increment(1);
                        warn!("A delete in {bucket_name} failed: {e}");
                    }
                }
            }
        }
    }
    queue::set_state(ctx.pg(), &deleted, queue::DELETED).await?;
    counter!("metadata_packer.deleted").increment(u64::try_from(deleted.len()).unwrap_or_default());
    Ok(deleted.len())
}
