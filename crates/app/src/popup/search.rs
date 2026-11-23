//! Debounced search engine with background search thread and flush mechanism (TASK-2.3.2; SCR-01).

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use async_channel::{Receiver, Sender};
use coppy_core::search::{
    FoldedTitle, SearchHit, SearchItem, SearchMode, Section, fold_title, search_prepared,
};
use coppy_desktop::store_worker::Snapshot;
use gtk4::glib;
use tracing::{error, info, warn};

/// Each title's case fold, kept across snapshots by item id so a new capture refolds one title, not
/// ten thousand (§14 search budget, TASK-2.4.2).
#[derive(Default)]
struct FoldCache {
    snapshot: Option<Arc<Snapshot>>,
    folded: Vec<FoldedTitle>,
    index_of: std::collections::HashMap<i64, usize>,
}

impl FoldCache {
    fn for_snapshot(&mut self, snapshot: &Arc<Snapshot>) -> &[FoldedTitle] {
        if self.snapshot.as_ref().map(|s| s.generation) != Some(snapshot.generation) {
            let mut old = std::mem::take(&mut self.folded);
            let previous = self.snapshot.take();
            self.folded =
                snapshot
                    .rows
                    .iter()
                    .map(|row| {
                        let reused = previous.as_ref().zip(self.index_of.get(&row.id)).and_then(
                            |(prev, &i)| {
                                (prev.rows[i].title == row.title)
                                    .then(|| std::mem::take(&mut old[i]))
                            },
                        );
                        reused.unwrap_or_else(|| fold_title(&row.title))
                    })
                    .collect();
            self.index_of = snapshot
                .rows
                .iter()
                .enumerate()
                .map(|(i, r)| (r.id, i))
                .collect();
            self.snapshot = Some(snapshot.clone());
        }
        &self.folded
    }
}

/// Trailing debounce duration for search field input (SCR-01; §5.6).
pub const SEARCH_DEBOUNCE_MS: u64 = 200;

/// Request sent to the background search thread.
pub struct SearchJob {
    pub generation: u64,
    pub query: String,
    pub mode: SearchMode,
    pub snapshot: Arc<Snapshot>,
    pub reply: Sender<SearchResults>,
}

/// Results produced by the background search thread.
#[derive(Clone, Debug)]
pub struct SearchResults {
    pub generation: u64,
    pub query: String,
    pub hits: Vec<SearchHit>,
}

/// Search controller running on the GTK main context.
pub struct SearchController {
    job_tx: Sender<SearchJob>,
    pending_source: Option<glib::Source>,
    generation_counter: AtomicU64,
    latest_dispatched: u64,
    latest_applied: u64,
    pending_query: Option<(String, SearchMode, Arc<Snapshot>)>,
    result_tx: Sender<SearchResults>,
    result_rx: Receiver<SearchResults>,
}

impl SearchController {
    pub fn new() -> Self {
        let (job_tx, job_rx) = async_channel::unbounded::<SearchJob>();
        let (result_tx, result_rx) = async_channel::unbounded::<SearchResults>();

        // Spawn coppy-search thread
        if let Err(e) = std::thread::Builder::new()
            .name("coppy-search".to_string())
            .spawn(move || {
                let mut folds = FoldCache::default();
                while let Ok(job) = job_rx.recv_blocking() {
                    let started = crate::timing::enabled().then(std::time::Instant::now);
                    let items: Vec<SearchItem> = job
                        .snapshot
                        .rows
                        .iter()
                        .map(|row| SearchItem {
                            id: row.id,
                            title: &row.title,
                            section: if row.pin.is_some() {
                                Section::Pinned
                            } else {
                                Section::Unpinned
                            },
                        })
                        .collect();

                    let folded = folds.for_snapshot(&job.snapshot);
                    // A panicking search (a thread that cannot start, a bug) answers no hits for
                    // this query instead of ending the thread every later search needs.
                    let hits = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        search_prepared(&job.query, job.mode, &items, Some(folded))
                    }))
                    .unwrap_or_else(|_| {
                        warn!(mode = ?job.mode, "search panicked; answered no hits");
                        Vec::new()
                    });
                    if let Some(started) = started {
                        info!(
                            mode = ?job.mode,
                            items = items.len(),
                            hits = hits.len(),
                            us = started.elapsed().as_micros() as u64,
                            "timing search compute"
                        );
                    }
                    let _ = job.reply.send_blocking(SearchResults {
                        generation: job.generation,
                        query: job.query,
                        hits,
                    });
                }
            })
        {
            error!("failed to spawn coppy-search thread: {e}");
        }

        Self {
            job_tx,
            pending_source: None,
            generation_counter: AtomicU64::new(1),
            latest_dispatched: 0,
            latest_applied: 0,
            pending_query: None,
            result_tx,
            result_rx,
        }
    }

    pub fn result_receiver(&self) -> Receiver<SearchResults> {
        self.result_rx.clone()
    }

    /// Schedules a debounced search. Cancels any pending search timer.
    /// Returns Some(results) immediately if the query is empty.
    pub fn schedule_search(
        &mut self,
        query: String,
        mode: SearchMode,
        snapshot: Arc<Snapshot>,
    ) -> Option<SearchResults> {
        if let Some(source) = self.pending_source.take() {
            source.destroy();
        }

        if query.trim().is_empty() {
            self.pending_query = None;
            // Empty query needs no thread: the snapshot order is the result (§5.6)
            let generation = self.generation_counter.fetch_add(1, Ordering::SeqCst);
            self.latest_dispatched = generation;
            self.latest_applied = generation;
            let hits = snapshot
                .rows
                .iter()
                .map(|r| SearchHit {
                    id: r.id,
                    ranges: Vec::new(),
                })
                .collect();
            return Some(SearchResults {
                generation,
                query,
                hits,
            });
        }

        self.pending_query = Some((query.clone(), mode, snapshot.clone()));
        let job_tx = self.job_tx.clone();
        let result_tx = self.result_tx.clone();
        let generation = self.generation_counter.fetch_add(1, Ordering::SeqCst);
        self.latest_dispatched = generation;

        let mut payload = Some((query, snapshot, result_tx));
        let source = glib::timeout_source_new(
            Duration::from_millis(SEARCH_DEBOUNCE_MS),
            None,
            glib::Priority::default(),
            move || {
                if let Some((q, snap, tx)) = payload.take() {
                    let _ = job_tx.send_blocking(SearchJob {
                        generation,
                        query: q,
                        mode,
                        snapshot: snap,
                        reply: tx,
                    });
                }
                glib::ControlFlow::Break
            },
        );
        source.attach(Some(&glib::MainContext::ref_thread_default()));
        self.pending_source = Some(source);
        None
    }

    /// Takes any pending search job without blocking, for D19 flush.
    pub fn take_pending(
        &mut self,
    ) -> Option<(SearchJob, Sender<SearchJob>, Receiver<SearchResults>)> {
        if let Some(source) = self.pending_source.take() {
            source.destroy();
        }
        let (query, mode, snapshot) = self.pending_query.take()?;
        let generation = self.latest_dispatched;
        let (tx, rx) = async_channel::bounded(1);
        let job = SearchJob {
            generation,
            query,
            mode,
            snapshot,
            reply: tx,
        };
        Some((job, self.job_tx.clone(), rx))
    }

    #[cfg(test)]
    pub fn latest_applied(&self) -> u64 {
        self.latest_applied
    }

    #[cfg(test)]
    pub fn latest_dispatched(&self) -> u64 {
        self.latest_dispatched
    }

    /// Checks whether an arriving search result should be applied.
    pub fn should_apply(&mut self, generation: u64) -> bool {
        if generation >= self.latest_applied {
            self.latest_applied = generation;
            if generation >= self.latest_dispatched {
                self.pending_query = None;
            }
            true
        } else {
            false
        }
    }

    pub fn clear(&mut self) {
        if let Some(source) = self.pending_source.take() {
            source.destroy();
        }
        self.pending_query = None;
    }
}

impl Default for SearchController {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for SearchController {
    fn drop(&mut self) {
        self.clear();
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use super::*;
    use coppy_core::store::Summary;

    #[test]
    fn test_older_generation_discarded() {
        let mut controller = SearchController::new();
        assert!(controller.should_apply(5));
        assert_eq!(controller.latest_applied, 5);

        // Older generation is discarded
        assert!(!controller.should_apply(4));
        assert!(!controller.should_apply(3));

        // Equal or newer is accepted
        assert!(controller.should_apply(5));
        assert!(controller.should_apply(6));
        assert_eq!(controller.latest_applied, 6);
    }

    #[test]
    fn test_debounce_cancels_previous_and_emits_single_job() {
        let ctx = glib::MainContext::new();
        let _guard = ctx.acquire().unwrap();
        ctx.with_thread_default(|| {
            let mut controller = SearchController::new();
            let rows = vec![Summary {
                id: 1,
                title: "git log".to_string(),
                pin: None,
                application: None,
                first_copied_at: 100,
                last_copied_at: 100,
                number_of_copies: 1,
                kinds: coppy_core::store::ContentKinds {
                    text: true,
                    ..Default::default()
                },
                ocr_text: false,
            }];
            let snapshot = Arc::new(Snapshot {
                generation: 1,
                rows,
            });

            // 1. First keystroke
            assert!(
                controller
                    .schedule_search("git".to_string(), SearchMode::Exact, snapshot.clone())
                    .is_none()
            );
            assert!(controller.pending_source.is_some());

            // 2. Second keystroke immediately cancels first
            assert!(
                controller
                    .schedule_search("git l".to_string(), SearchMode::Exact, snapshot.clone())
                    .is_none()
            );
            assert!(controller.pending_source.is_some());

            // Wait for debounce timer (200ms) to fire in this MainContext
            std::thread::sleep(Duration::from_millis(250));
            while ctx.iteration(false) {}

            // Result receiver should receive exactly one result with the second query
            let rx = controller.result_receiver();
            let res = rx.recv_blocking().expect("should receive search result");
            assert_eq!(res.query, "git l");
            // Give time for any unexpected extra jobs, then assert no further jobs arrived
            std::thread::sleep(Duration::from_millis(50));
            assert!(
                rx.try_recv().is_err(),
                "only one job should have been dispatched"
            );
        })
        .unwrap();
    }

    #[test]
    fn test_take_pending_clears_timer_and_returns_job() {
        let ctx = glib::MainContext::new();
        let _guard = ctx.acquire().unwrap();
        ctx.with_thread_default(|| {
            let mut controller = SearchController::new();
            let snapshot = Arc::new(Snapshot {
                generation: 1,
                rows: Vec::new(),
            });

            controller.schedule_search("pending".to_string(), SearchMode::Exact, snapshot);
            assert!(controller.pending_source.is_some());
            assert!(controller.pending_query.is_some());

            let taken = controller.take_pending();
            assert!(taken.is_some());
            let (job, _tx, _rx) = taken.unwrap();
            assert_eq!(job.query, "pending");

            // Source and pending_query must be cleared
            assert!(controller.pending_source.is_none());
            assert!(controller.pending_query.is_none());

            // Second call returns None
            assert!(controller.take_pending().is_none());
        })
        .unwrap();
    }

    #[test]
    fn applied_latest_result_leaves_nothing_to_flush() {
        let ctx = glib::MainContext::new();
        let _guard = ctx.acquire().unwrap();
        ctx.with_thread_default(|| {
            let mut controller = SearchController::new();
            let snapshot = Arc::new(Snapshot {
                generation: 1,
                rows: Vec::new(),
            });
            controller.schedule_search("old".to_string(), SearchMode::Exact, snapshot.clone());
            let older = controller.latest_dispatched;
            controller.schedule_search("new".to_string(), SearchMode::Exact, snapshot);

            assert!(controller.should_apply(older));
            assert!(
                controller.pending_query.is_some(),
                "a stale result settles nothing"
            );

            assert!(controller.should_apply(controller.latest_dispatched));
            assert!(
                controller.take_pending().is_none(),
                "Return re-ran a search already shown, and its results reset the selection"
            );
        })
        .unwrap();
    }

    #[test]
    fn fold_cache_refolds_only_new_or_changed_titles() {
        let row = |id: i64, title: &str| Summary {
            id,
            title: title.to_string(),
            pin: None,
            application: None,
            first_copied_at: 0,
            last_copied_at: 0,
            number_of_copies: 1,
            kinds: Default::default(),
            ocr_text: false,
        };
        let mut cache = FoldCache::default();
        let first = Arc::new(Snapshot {
            generation: 1,
            rows: vec![row(1, "Straße"), row(2, "ÉCOLE")],
        });
        let texts = |f: &[FoldedTitle]| f.iter().map(|t| t.text.clone()).collect::<Vec<_>>();
        assert_eq!(texts(cache.for_snapshot(&first)), ["strasse", "école"]);
        let ecole = cache.folded[1].text.as_ptr();
        let second = Arc::new(Snapshot {
            generation: 2,
            rows: vec![row(2, "ÉCOLE"), row(3, "NEW"), row(1, "Changed")],
        });
        assert_eq!(
            texts(cache.for_snapshot(&second)),
            ["école", "new", "changed"]
        );
        assert_eq!(cache.index_of.get(&1), Some(&2));
        assert_eq!(
            cache.folded[0].text.as_ptr(),
            ecole,
            "the unchanged title was refolded"
        );
    }
}
