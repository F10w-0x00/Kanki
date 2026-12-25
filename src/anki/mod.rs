//! Direct Zero-Copy Official Anki rslib Engine for Kanki
//! - Card-ID-verified review pipeline (eliminates Again / buried sibling / Undo desync)
//! - Accurate deduplicated root due totals & official active-queue underline state
//! - Native Undo, Bury, Suspend, and power-safe SQLite WAL checkpointing
pub mod sync;

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use anki::card::{CardId, CardQueueNumber};
use anki::collection::{Collection, CollectionBuilder};
use anki::decks::DeckId;
use anki::ops::Op;
use anki::prelude::I18n;
use anki::scheduler::answering::{CardAnswer, Rating};
use anki::scheduler::states::{CardState, FilteredState, NormalState, SchedulingStates};
use anki::timestamp::{TimestampMillis, TimestampSecs};
use anki_proto::scheduler::bury_or_suspend_cards_request::Mode as BuryOrSuspendMode;
use anki_proto::scheduler::unbury_deck_request::Mode as UnburyDeckMode;
use serde::{Deserialize, Serialize};

use crate::i18n::UiLang;

/// Return a process-wide cached `anki::prelude::I18n` bundle for `lang` (cheap `Arc` clone),
/// avoiding repeated 195 KB FTL AST parses while localizing `studied_today()` and intervals.
pub fn cached_rslib_i18n(lang: UiLang) -> I18n {
    static EN_I18N: OnceLock<I18n> = OnceLock::new();
    static ZH_I18N: OnceLock<I18n> = OnceLock::new();
    match lang {
        UiLang::En => EN_I18N.get_or_init(|| I18n::new(&["en"])).clone(),
        UiLang::Zh => ZH_I18N.get_or_init(|| I18n::new(&["zh-CN"])).clone(),
    }
}

/// Clamp raw millisecond elapsed time to `u32::MAX` without pre-clamp `u128 as u32` truncation
/// and without hardcoding 60s so rslib's deck preset `cap_answer_time_to_secs` enforces the true cap.
pub fn clamped_elapsed_ms(raw_ms: u128) -> u32 {
    raw_ms.min(u32::MAX as u128) as u32
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeechNotice {
    TaggedOnly,
    Suspended,
}

/// Mirror `CardState::leeched()` (which is `pub(crate)` in rslib) via public state fields.
pub fn card_state_is_leeched(state: CardState) -> bool {
    let normal = match state {
        CardState::Normal(n) => n,
        CardState::Filtered(FilteredState::Rescheduling(f)) => f.original_state,
        CardState::Filtered(FilteredState::Preview(_)) => return false,
    };
    match normal {
        NormalState::Review(r) => r.leeched,
        NormalState::Relearning(rl) => rl.review.leeched,
        NormalState::New(_) | NormalState::Learning(_) => false,
    }
}

pub const SQLITE_BUSY_TIMEOUT_MS: u64 = 3000;
/// Cap SQLite's per-connection page cache to 4 MiB (`-4096` KiB) instead of desktop rslib's
/// 40 MiB (`-40 * 1024`) so Kanki stays comfortably inside KPW3's 512 MB co-resident RAM budget.
pub const SQLITE_CACHE_SIZE_KIB: i64 = -4096;

/// Apply Kanki's SQLite durability and embedded-memory pragmas immediately after opening a collection.
pub(crate) fn configure_sqlite_pragmas(col: &Collection) -> Result<(), String> {
    let db = col.storage.db();
    db.busy_timeout(Duration::from_millis(SQLITE_BUSY_TIMEOUT_MS))
        .map_err(|e| format!("Failed to set SQLite busy_timeout: {:?}", e))?;
    db.pragma_update(None, "cache_size", SQLITE_CACHE_SIZE_KIB)
        .map_err(|e| format!("Failed to set SQLite cache_size: {:?}", e))?;
    Ok(())
}

/// Validate the `(busy, log, checkpointed)` row returned by `PRAGMA wal_checkpoint(TRUNCATE)`.
/// Non-WAL databases (e.g. `:memory:`) return `(0, -1, -1)`, which also satisfies `busy == 0 && checkpointed == log`.
pub(crate) fn validate_wal_checkpoint_result(
    busy: i64,
    log: i64,
    checkpointed: i64,
) -> Result<(), String> {
    if busy != 0 || checkpointed != log {
        return Err(format!(
            "WAL checkpoint incomplete (busy={}, log={}, checkpointed={})",
            busy, log, checkpointed
        ));
    }
    Ok(())
}

/// Run a verified `PRAGMA wal_checkpoint(TRUNCATE)` so every committed frame is flushed
/// out of `-wal` and truncated on Kindle's `fuse.fsp -> vfat` userstore.
pub(crate) fn checkpoint_collection_wal(col: &Collection) -> Result<(), String> {
    let db = col.storage.db();
    if !db.is_autocommit() {
        return Err("WAL checkpoint blocked: active SQLite transaction".to_string());
    }
    let (busy, log, checkpointed): (i64, i64, i64) = db
        .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })
        .map_err(|e| format!("WAL checkpoint query failed: {:?}", e))?;
    validate_wal_checkpoint_result(busy, log, checkpointed)
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct DeckItem {
    pub id: i64,
    pub name: String,
    pub full_name: String,
    pub depth: usize,
    pub has_children: bool,
    pub new_count: u32,
    pub learn_count: u32,
    pub review_count: u32,
    pub due_count: u32,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct DeckListData {
    pub decks: Vec<DeckItem>,
    pub total_due: u32,
    pub studied_today: String,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveQueue {
    New,
    Learn,
    Review,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
pub struct QueueCounts {
    pub new: u32,
    pub learn: u32,
    pub review: u32,
    pub active_queue: ActiveQueue,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct CardContent {
    pub card_id: i64,
    pub question_html: String,
    pub answer_html: String,
    pub css: String,
    pub intervals: [String; 4],
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub enum AdvanceResult {
    /// Actual next card matches frontend's prefetched slot -> <5ms instant swap
    PrefetchHit {
        shown_card_id: i64,
        counts: QueueCounts,
        intervals: [String; 4],
        prefetch_next: Option<CardContent>,
        can_undo: bool,
        deck_name: String,
    },
    /// Queue diverged (Again / buried Cloze sibling / Undo / Bury / Suspend) -> immediate render
    RenderImmediate {
        current: CardContent,
        next: Option<CardContent>,
        counts: QueueCounts,
        can_undo: bool,
        deck_name: String,
    },
    /// Deck has no remaining due cards right now (includes rslib `congrats_info()` details)
    DeckFinished {
        studied_today: String,
        can_undo: bool,
        deck_name: String,
        learn_remaining: u32,
        secs_until_next_learn: u32,
        has_buried: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResumeCardOutcome {
    /// Scheduler head still matches the card already rendered in WebKit;
    /// active states and elapsed viewing timer restored with zero WebKit/MathJax re-typeset.
    KeepRendered {
        counts: QueueCounts,
        intervals: [String; 4],
        can_undo: bool,
        deck_name: String,
        prefetched_still_valid: bool,
    },
    /// Queue head changed (e.g. 4 AM day rollover or empty deck) -> full card update required.
    Rerender(Box<AdvanceResult>),
}

pub struct AnkiService {
    col: Option<Collection>,
    col_path: PathBuf,
    media_dir: PathBuf,
    media_db: PathBuf,
    ui_lang: UiLang,
    current_card_id: Option<CardId>,
    card_timer_started_at: Option<Instant>,
    card_elapsed_accum_ms: u128,
    current_states: Option<SchedulingStates>,
    last_rate_recovered: bool,
    last_leech_notice: Option<LeechNotice>,
}

impl Default for AnkiService {
    fn default() -> Self {
        Self::new()
    }
}

impl AnkiService {
    pub fn new() -> Self {
        Self {
            col: None,
            col_path: PathBuf::new(),
            media_dir: PathBuf::new(),
            media_db: PathBuf::new(),
            ui_lang: UiLang::default(),
            current_card_id: None,
            card_timer_started_at: None,
            card_elapsed_accum_ms: 0,
            current_states: None,
            last_rate_recovered: false,
            last_leech_notice: None,
        }
    }

    /// Update active UI language used to initialize `CollectionBuilder::set_tr(...)`.
    /// Reopens an open file-backed collection cleanly so `studied_today()` and intervals switch locale.
    pub fn set_ui_lang(&mut self, lang: UiLang) {
        if self.ui_lang == lang {
            return;
        }
        self.ui_lang = lang;
        if self.col.is_some() && !self.col_path.as_os_str().is_empty() {
            if let Err(e) = self.reopen_collection() {
                crate::klog_warn!(
                    "ANKI",
                    "Failed to reopen collection on language switch: {}",
                    e
                );
            }
        }
    }

    /// Returns `true` once if the preceding `rate_card()` recovered from stale state
    /// (e.g. day rollover across 4 AM or modified card) by refreshing the active queue.
    pub fn take_rate_recovered(&mut self) -> bool {
        std::mem::take(&mut self.last_rate_recovered)
    }

    /// Returns `Some(LeechNotice)` once if the preceding `rate_card()` triggered a leech threshold.
    pub fn take_leech_notice(&mut self) -> Option<LeechNotice> {
        self.last_leech_notice.take()
    }

    /// Pause per-card elapsed answer tracking (e.g., while Settings, Menu, or device sleep is active).
    pub fn pause_card_timer(&mut self) {
        if let Some(started) = self.card_timer_started_at.take() {
            self.card_elapsed_accum_ms = self
                .card_elapsed_accum_ms
                .saturating_add(started.elapsed().as_millis());
        }
    }

    /// Resume per-card elapsed answer tracking when returning to an active card.
    pub fn resume_card_timer(&mut self) {
        if self.current_card_id.is_some() && self.card_timer_started_at.is_none() {
            self.card_timer_started_at = Some(Instant::now());
        }
    }

    /// Return accumulated active viewing milliseconds prior to a suspend/reopen cycle.
    pub fn accumulated_card_elapsed_ms(&self) -> u128 {
        self.card_elapsed_accum_ms
    }

    /// Total accumulated active viewing time for the current card in milliseconds (clamped to `u32::MAX`).
    pub fn elapsed_card_ms(&self) -> u32 {
        let running = self
            .card_timer_started_at
            .map(|t| t.elapsed().as_millis())
            .unwrap_or(0);
        let total = self.card_elapsed_accum_ms.saturating_add(running);
        if total == 0 && self.card_timer_started_at.is_none() {
            1000
        } else {
            clamped_elapsed_ms(total)
        }
    }

    pub fn is_open(&self) -> bool {
        self.col.is_some()
    }

    pub fn collection_paths(&self) -> (PathBuf, PathBuf, PathBuf) {
        (
            self.col_path.clone(),
            self.media_dir.clone(),
            self.media_db.clone(),
        )
    }

    pub fn open_collection(
        &mut self,
        col_path: &Path,
        media_folder: &Path,
        media_db: &Path,
    ) -> Result<(), String> {
        self.close_collection();
        let mut builder = CollectionBuilder::new(col_path);
        builder.set_media_paths(media_folder, media_db);
        builder.set_tr(cached_rslib_i18n(self.ui_lang));
        let col = builder
            .build()
            .map_err(|e| format!("Failed to open collection {:?}: {:?}", col_path, e))?;
        configure_sqlite_pragmas(&col)?;
        self.col = Some(col);
        self.col_path = col_path.to_path_buf();
        self.media_dir = media_folder.to_path_buf();
        self.media_db = media_db.to_path_buf();
        self.clear_active_card();
        crate::klog_info!("ANKI", "Opened collection {:?}", col_path);
        Ok(())
    }

    pub fn reopen_collection(&mut self) -> Result<(), String> {
        if self.col_path.as_os_str().is_empty() {
            return Err("No collection path recorded".to_string());
        }
        let col_path = self.col_path.clone();
        let media_dir = self.media_dir.clone();
        let media_db = self.media_db.clone();
        self.open_collection(&col_path, &media_dir, &media_db)
    }

    pub fn close_collection(&mut self) {
        if let Err(e) = self.wal_checkpoint() {
            crate::klog_error!("ANKI", "WAL checkpoint before close failed: {}", e);
        }
        if let Some(col) = self.col.take() {
            if let Err(e) = col.close(None) {
                crate::klog_error!("ANKI", "Closing collection failed: {:?}", e);
            }
        }
        self.clear_active_card();
    }

    #[cfg(test)]
    pub fn open_in_memory(&mut self) -> Result<(), String> {
        let mut builder = CollectionBuilder::default();
        builder.set_tr(cached_rslib_i18n(self.ui_lang));
        let col = builder
            .build()
            .map_err(|e| format!("In-memory collection build failed: {:?}", e))?;
        configure_sqlite_pragmas(&col)?;
        self.col = Some(col);
        self.clear_active_card();
        Ok(())
    }

    #[cfg(test)]
    pub fn open_in_memory_with_lang(&mut self, lang: UiLang) -> Result<(), String> {
        self.ui_lang = lang;
        self.open_in_memory()
    }

    #[cfg(test)]
    pub fn collection_mut(&mut self) -> Option<&mut Collection> {
        self.col.as_mut()
    }

    fn clear_active_card(&mut self) {
        self.current_card_id = None;
        self.current_states = None;
        self.card_timer_started_at = None;
        self.card_elapsed_accum_ms = 0;
    }

    pub fn active_card_id(&self) -> Option<i64> {
        self.current_card_id.map(|c| c.0)
    }

    pub fn can_undo(&self) -> bool {
        self.col
            .as_ref()
            .and_then(|c| c.can_undo())
            .map(|op| matches!(op, Op::AnswerCard | Op::Bury | Op::Suspend))
            .unwrap_or(false)
    }

    pub fn get_deck_list_data(&mut self) -> Result<DeckListData, String> {
        let col = self.col.as_mut().ok_or("Collection not open")?;
        let tree = col
            .deck_tree(Some(TimestampSecs::now()))
            .map_err(|e| format!("Failed to get deck tree: {:?}", e))?;

        // Root nodes already aggregate child counts in Anki's deck_tree; sum ONLY roots!
        let total_due: u32 = tree
            .children
            .iter()
            .map(|root| root.new_count + root.learn_count + root.review_count)
            .sum();

        let mut decks = Vec::new();
        flatten_deck_tree(&tree.children, 0, "", &mut decks);

        let fallback = self.ui_lang.studied_today_fallback();
        let studied_today = strip_invisible_bidi(
            &col.studied_today()
                .map(|s| s.replace('\n', " "))
                .unwrap_or_else(|_| fallback.to_string()),
        );

        Ok(DeckListData {
            decks,
            total_due,
            studied_today,
        })
    }

    pub fn studied_today(&mut self) -> String {
        let fallback = self.ui_lang.studied_today_fallback();
        if let Some(col) = self.col.as_mut() {
            let raw = col
                .studied_today()
                .map(|s| s.replace('\n', " "))
                .unwrap_or_else(|_| fallback.to_string());
            strip_invisible_bidi(&raw)
        } else {
            fallback.to_string()
        }
    }

    pub fn enter_deck(&mut self, deck_id: i64) -> Result<AdvanceResult, String> {
        let switched_deck = {
            let col = self.col.as_mut().ok_or("Collection not open")?;
            let target = DeckId(deck_id);
            if col
                .get_deck(target)
                .map_err(|e| format!("Failed to look up deck {}: {:?}", deck_id, e))?
                .is_none()
            {
                return Err(format!("Deck {} not found", deck_id));
            }
            let cur_id = col.get_current_deck().map(|d| d.id).unwrap_or(DeckId(1));
            if cur_id != target {
                // Persist `curDeck` in-place without an undoable `Op::SetCurrentDeck` step
                // and without bumping `col.mod` or marking `config.usn` dirty on read-only browse.
                col.storage
                    .db()
                    .execute_batch(&format!(
                        "INSERT OR REPLACE INTO config (key, usn, mtime_secs, val) \
                         VALUES ('curDeck', \
                                 COALESCE((SELECT usn FROM config WHERE key = 'curDeck'), 0), \
                                 COALESCE((SELECT mtime_secs FROM config WHERE key = 'curDeck'), 0), \
                                 CAST('{}' AS BLOB));",
                        deck_id
                    ))
                    .map_err(|e| format!("Failed to select deck {}: {:?}", deck_id, e))?;
                // Explicitly invalidate rslib's cached study queues (and any prior-deck undo state)
                // via a zero-write rolled-back transaction so `col.mod` stays completely untouched.
                let _ = col.rename_deck(DeckId(-1), "");
                true
            } else {
                false
            }
        };
        crate::klog_info!(
            "ANKI",
            "Selected deck {} (switched={})",
            deck_id,
            switched_deck
        );
        let adv = self.advance_after_mutation(None)?;
        if switched_deck {
            self.wal_checkpoint()?;
        }
        Ok(adv)
    }

    pub fn rate_card(
        &mut self,
        expected_cid: i64,
        rating: Rating,
        prefetched_cid: Option<i64>,
    ) -> Result<AdvanceResult, String> {
        self.rate_card_with_elapsed(expected_cid, rating, prefetched_cid, None)
    }

    pub fn rate_card_with_elapsed(
        &mut self,
        expected_cid: i64,
        rating: Rating,
        prefetched_cid: Option<i64>,
        elapsed_ms_override: Option<u32>,
    ) -> Result<AdvanceResult, String> {
        self.last_rate_recovered = false;
        self.last_leech_notice = None;
        let active_cid = self.current_card_id.ok_or("No active card to rate")?;
        if active_cid.0 != expected_cid {
            return Err(format!(
                "Card ID mismatch: active={} expected={}",
                active_cid.0, expected_cid
            ));
        }
        // Clone rather than `.take()` so a failed `answer_card()` never leaves
        // `current_states == None` and deadlocks subsequent taps.
        let states = self
            .current_states
            .clone()
            .ok_or("No active scheduling states")?;

        let new_state = match rating {
            Rating::Again => states.again,
            Rating::Hard => states.hard,
            Rating::Good => states.good,
            Rating::Easy => states.easy,
        };
        let is_leeched = card_state_is_leeched(new_state);

        let elapsed_ms = elapsed_ms_override.unwrap_or_else(|| self.elapsed_card_ms());

        let mut answer = CardAnswer {
            card_id: active_cid,
            current_state: states.current,
            new_state,
            rating,
            answered_at: TimestampMillis::now(),
            milliseconds_taken: elapsed_ms,
            custom_data: None,
            from_queue: true,
        };

        let answer_res = {
            let col = self.col.as_mut().ok_or("Collection not open")?;
            col.answer_card(&mut answer)
        };

        match answer_res {
            Ok(_) => {
                if is_leeched {
                    let is_suspended = self
                        .col
                        .as_ref()
                        .and_then(|col| {
                            col.storage
                                .db()
                                .query_row(
                                    &format!("SELECT queue FROM cards WHERE id = {}", active_cid.0),
                                    [],
                                    |row| row.get::<_, i64>(0),
                                )
                                .ok()
                        })
                        .is_some_and(|q| q == -1);
                    let notice = if is_suspended {
                        LeechNotice::Suspended
                    } else {
                        LeechNotice::TaggedOnly
                    };
                    self.last_leech_notice = Some(notice);
                    crate::klog_info!(
                        "ANKI",
                        "Leech triggered on card {} ({:?})",
                        active_cid.0,
                        notice
                    );
                }
                self.clear_active_card();
                crate::klog_info!(
                    "ANKI",
                    "Rated card {} as {} (ms={})",
                    active_cid.0,
                    rating_label(rating),
                    answer.milliseconds_taken
                );
                let adv = self.advance_after_mutation(prefetched_cid)?;
                self.wal_checkpoint()?;
                Ok(adv)
            }
            Err(e) => {
                crate::klog_warn!(
                    "ANKI",
                    "answer_card({}) failed ({:?}); refreshing stale queue...",
                    active_cid.0,
                    e
                );
                match self.refresh_current_immediate() {
                    Ok(adv) => {
                        if let Err(cp_err) = self.wal_checkpoint() {
                            crate::klog_warn!(
                                "ANKI",
                                "WAL checkpoint after rollover refresh failed: {}",
                                cp_err
                            );
                        }
                        self.last_rate_recovered = true;
                        Ok(adv)
                    }
                    Err(refresh_err) => Err(format!(
                        "Failed to answer card {}: {:?} (queue refresh failed: {})",
                        active_cid.0, e, refresh_err
                    )),
                }
            }
        }
    }

    pub fn undo(&mut self) -> Result<AdvanceResult, String> {
        if !self.can_undo() {
            return Err("No review action to undo".to_string());
        }
        {
            let col = self.col.as_mut().ok_or("Collection not open")?;
            col.undo().map_err(|e| format!("Undo failed: {:?}", e))?;
        }
        self.clear_active_card();
        crate::klog_info!("ANKI", "Undo succeeded.");
        // Undo always invalidates any prefetched slot -> force RenderImmediate
        let adv = self.advance_after_mutation(None)?;
        self.wal_checkpoint()?;
        Ok(adv)
    }

    pub fn bury_current(&mut self) -> Result<AdvanceResult, String> {
        let cid = self.current_card_id.ok_or("No active card to bury")?;
        {
            let col = self.col.as_mut().ok_or("Collection not open")?;
            col.bury_or_suspend_cards(&[cid], BuryOrSuspendMode::BuryUser)
                .map_err(|e| format!("Bury card {} failed: {:?}", cid.0, e))?;
        }
        self.clear_active_card();
        crate::klog_info!("ANKI", "Buried card {}", cid.0);
        let adv = self.advance_after_mutation(None)?;
        self.wal_checkpoint()?;
        Ok(adv)
    }

    pub fn suspend_current(&mut self) -> Result<AdvanceResult, String> {
        let cid = self.current_card_id.ok_or("No active card to suspend")?;
        {
            let col = self.col.as_mut().ok_or("Collection not open")?;
            col.bury_or_suspend_cards(&[cid], BuryOrSuspendMode::Suspend)
                .map_err(|e| format!("Suspend card {} failed: {:?}", cid.0, e))?;
        }
        self.clear_active_card();
        crate::klog_info!("ANKI", "Suspended card {}", cid.0);
        let adv = self.advance_after_mutation(None)?;
        self.wal_checkpoint()?;
        Ok(adv)
    }

    /// Unbury all user- and scheduler-buried cards in the currently selected deck and return next card.
    pub fn unbury_current_deck(&mut self) -> Result<AdvanceResult, String> {
        {
            let col = self.col.as_mut().ok_or("Collection not open")?;
            let cur_id = col
                .get_current_deck()
                .map(|d| d.id)
                .map_err(|e| format!("Failed to get current deck for unbury: {:?}", e))?;
            col.unbury_deck(cur_id, UnburyDeckMode::All)
                .map_err(|e| format!("Unbury deck {} failed: {:?}", cur_id.0, e))?;
        }
        self.clear_active_card();
        crate::klog_info!("ANKI", "Unburied buried cards in current deck.");
        let adv = self.advance_after_mutation(None)?;
        self.wal_checkpoint()?;
        Ok(adv)
    }

    /// Force an immediate re-render of the head of the current queue (self-healing PREFETCH_MISS).
    pub fn refresh_current_immediate(&mut self) -> Result<AdvanceResult, String> {
        self.advance_after_mutation(None)
    }

    /// Fast-path wake resume: after reopening SQLite following sleep, verify whether the
    /// scheduler's head card still matches `expected_cid`. When identical, restore active
    /// scheduling states and accumulated viewing time in-memory without forcing WebKit/MathJax
    /// to re-typeset an already rendered card (preserving card front/back and scroll state).
    pub fn try_resume_active_card(
        &mut self,
        expected_cid: i64,
        expected_prefetched_cid: Option<i64>,
        prev_elapsed_ms: u128,
    ) -> Result<ResumeCardOutcome, String> {
        let can_undo = self.can_undo();
        let default_title = self.ui_lang.review_default_title();
        let col = self.col.as_mut().ok_or("Collection not open")?;

        let deck_name = col
            .get_current_deck()
            .map(|d| short_deck_name(&d.name.human_name()))
            .unwrap_or_else(|_| default_title.to_string());

        let queued = col
            .get_queued_cards(2, false)
            .map_err(|e| format!("Failed to fetch queued cards: {:?}", e))?;

        if let Some(head) = queued.cards.first() {
            let cur_cid = head.card.id();
            if cur_cid.0 == expected_cid {
                let active_queue = match head.card.queue_number() {
                    CardQueueNumber::New => ActiveQueue::New,
                    CardQueueNumber::Learning => ActiveQueue::Learn,
                    CardQueueNumber::Review | CardQueueNumber::Invalid => ActiveQueue::Review,
                };
                let counts = QueueCounts {
                    new: queued.new_count as u32,
                    learn: queued.learning_count as u32,
                    review: queued.review_count as u32,
                    active_queue,
                };
                let intervals = extract_intervals(col, &head.states);
                let prefetched_still_valid = expected_prefetched_cid.is_some()
                    && queued.cards.get(1).map(|c| c.card.id().0) == expected_prefetched_cid;

                self.current_card_id = Some(cur_cid);
                self.current_states = Some(head.states.clone());
                self.card_elapsed_accum_ms = prev_elapsed_ms;
                self.card_timer_started_at = Some(Instant::now());

                return Ok(ResumeCardOutcome::KeepRendered {
                    counts,
                    intervals,
                    can_undo,
                    deck_name,
                    prefetched_still_valid,
                });
            }
        }

        self.advance_after_mutation(None)
            .map(|adv| ResumeCardOutcome::Rerender(Box::new(adv)))
    }

    fn advance_after_mutation(
        &mut self,
        prefetched_cid: Option<i64>,
    ) -> Result<AdvanceResult, String> {
        let can_undo = self.can_undo();
        let default_title = self.ui_lang.review_default_title();
        let col = self.col.as_mut().ok_or("Collection not open")?;

        let deck_name = col
            .get_current_deck()
            .map(|d| short_deck_name(&d.name.human_name()))
            .unwrap_or_else(|_| default_title.to_string());

        let queued = col
            .get_queued_cards(2, false)
            .map_err(|e| format!("Failed to fetch queued cards: {:?}", e))?;

        if queued.cards.is_empty() {
            let (learn_remaining, secs_until_next_learn, has_buried) = match col.congrats_info() {
                Ok(info) => (
                    info.learn_remaining,
                    info.secs_until_next_learn,
                    info.have_sched_buried || info.have_user_buried,
                ),
                Err(e) => {
                    crate::klog_warn!("ANKI", "congrats_info() failed: {:?}", e);
                    (0, 86_400, false)
                }
            };
            self.clear_active_card();
            let studied_today = self.studied_today();
            return Ok(AdvanceResult::DeckFinished {
                studied_today,
                can_undo,
                deck_name,
                learn_remaining,
                secs_until_next_learn,
                has_buried,
            });
        }

        let current_queued = &queued.cards[0];
        let cur_cid = current_queued.card.id();
        let active_queue = match current_queued.card.queue_number() {
            CardQueueNumber::New => ActiveQueue::New,
            CardQueueNumber::Learning => ActiveQueue::Learn,
            CardQueueNumber::Review | CardQueueNumber::Invalid => ActiveQueue::Review,
        };
        let counts = QueueCounts {
            new: queued.new_count as u32,
            learn: queued.learning_count as u32,
            review: queued.review_count as u32,
            active_queue,
        };
        let cur_intervals = extract_intervals(col, &current_queued.states);

        self.current_card_id = Some(cur_cid);
        self.current_states = Some(current_queued.states.clone());
        self.card_timer_started_at = Some(Instant::now());
        self.card_elapsed_accum_ms = 0;

        let next_payload = if queued.cards.len() > 1 {
            let next_q = &queued.cards[1];
            render_card_content(col, next_q.card.id(), &next_q.states).ok()
        } else {
            None
        };

        // Strict Card-ID check: ONLY use PrefetchHit when scheduler's true next card
        // exactly equals what the frontend already pre-rendered!
        if prefetched_cid == Some(cur_cid.0) {
            return Ok(AdvanceResult::PrefetchHit {
                shown_card_id: cur_cid.0,
                counts,
                intervals: cur_intervals,
                prefetch_next: next_payload,
                can_undo,
                deck_name,
            });
        }

        // Reuse already-computed `cur_intervals` instead of calling `extract_intervals` twice.
        let current_payload = render_card_content_with_intervals(col, cur_cid, cur_intervals)?;
        Ok(AdvanceResult::RenderImmediate {
            current: current_payload,
            next: next_payload,
            counts,
            can_undo,
            deck_name,
        })
    }

    pub fn wal_checkpoint(&mut self) -> Result<(), String> {
        if let Some(col) = self.col.as_ref() {
            checkpoint_collection_wal(col)?;
        }
        Ok(())
    }
}

fn render_card_content(
    col: &mut Collection,
    cid: CardId,
    states: &SchedulingStates,
) -> Result<CardContent, String> {
    let intervals = extract_intervals(col, states);
    render_card_content_with_intervals(col, cid, intervals)
}

fn render_card_content_with_intervals(
    col: &mut Collection,
    cid: CardId,
    intervals: [String; 4],
) -> Result<CardContent, String> {
    let rendered = col
        .render_existing_card(cid, false, false)
        .map_err(|e| format!("Failed to render card {}: {:?}", cid.0, e))?;

    Ok(CardContent {
        card_id: cid.0,
        question_html: rendered.question().into_owned(),
        answer_html: rendered.answer().into_owned(),
        css: rendered.css,
        intervals,
    })
}

fn rating_label(rating: Rating) -> &'static str {
    match rating {
        Rating::Again => "Again",
        Rating::Hard => "Hard",
        Rating::Good => "Good",
        Rating::Easy => "Easy",
    }
}

#[cfg(test)]
thread_local! {
    static TEST_EXTRACT_INTERVALS_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn extract_intervals(col: &mut Collection, states: &SchedulingStates) -> [String; 4] {
    #[cfg(test)]
    TEST_EXTRACT_INTERVALS_CALLS.with(|c| c.set(c.get() + 1));

    let raw = col
        .describe_next_states(states)
        .unwrap_or_else(|_| vec!["<10m".into(), "1d".into(), "3d".into(), "5d".into()]);

    let get = |idx: usize, fallback: &str| -> String {
        raw.get(idx)
            .map(|s| strip_invisible_bidi(s))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| fallback.to_string())
    };
    [get(0, "<10m"), get(1, "1d"), get(2, "3d"), get(3, "5d")]
}

pub fn strip_invisible_bidi(s: &str) -> String {
    s.chars()
        .filter(|&ch| {
            ch != '\u{2068}'
                && ch != '\u{2069}'
                && ch != '\u{200B}'
                && ch != '\u{200E}'
                && ch != '\u{200F}'
                && ch != '\u{FEFF}'
        })
        .collect::<String>()
        .trim()
        .to_string()
}

pub fn short_deck_name(full_name: &str) -> String {
    full_name
        .rsplit("::")
        .next()
        .unwrap_or(full_name)
        .to_string()
}

fn flatten_deck_tree(
    nodes: &[anki_proto::decks::DeckTreeNode],
    depth: usize,
    prefix: &str,
    list: &mut Vec<DeckItem>,
) {
    for child in nodes {
        let due = child.new_count + child.learn_count + child.review_count;
        let full_name = if prefix.is_empty() {
            child.name.clone()
        } else {
            format!("{}::{}", prefix, child.name)
        };
        let has_children = !child.children.is_empty();
        list.push(DeckItem {
            id: child.deck_id,
            name: child.name.clone(),
            full_name: full_name.clone(),
            depth,
            has_children,
            new_count: child.new_count,
            learn_count: child.learn_count,
            review_count: child.review_count,
            due_count: due,
        });
        if has_children {
            flatten_deck_tree(&child.children, depth + 1, &full_name, list);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup_service_with_decks() -> (AnkiService, i64, i64) {
        let mut svc = AnkiService::new();
        svc.open_in_memory().expect("open in-memory collection");
        let (parent_id, child_id) = {
            let col = svc.collection_mut().unwrap();
            let parent = col.get_or_create_normal_deck("STEM").unwrap();
            let child = col.get_or_create_normal_deck("STEM::Calculus").unwrap();
            let nts = col.get_all_notetypes().unwrap();
            let basic = nts
                .iter()
                .find(|nt| {
                    matches!(nt.config.kind(), anki::notetype::NotetypeKind::Normal)
                        && nt.fields.len() >= 2
                })
                .cloned()
                .expect("basic notetype");

            for i in 1..=3 {
                let mut note = basic.new_note();
                note.set_field(0, format!("Q{}", i)).unwrap();
                note.set_field(1, format!("A{}", i)).unwrap();
                col.add_note(&mut note, child.id).unwrap();
            }
            (parent.id.0, child.id.0)
        };
        (svc, parent_id, child_id)
    }

    #[test]
    fn deck_tree_deduplicates_root_total_due() {
        let (mut svc, _parent_id, _child_id) = setup_service_with_decks();
        let data = svc.get_deck_list_data().unwrap();
        // 3 cards live under STEM::Calculus -> root STEM has 3, child Calculus has 3 -> total_due MUST be 3, NOT 6!
        assert_eq!(data.total_due, 3);
        let stem = data.decks.iter().find(|d| d.full_name == "STEM").unwrap();
        let calc = data
            .decks
            .iter()
            .find(|d| d.full_name == "STEM::Calculus")
            .unwrap();
        assert_eq!(stem.depth, 0);
        assert!(stem.has_children);
        assert_eq!(calc.depth, 1);
        assert!(!calc.has_children);
    }

    #[test]
    fn card_id_verified_pipeline_hits_on_good_and_guards_mismatch() {
        let (mut svc, _parent, child_id) = setup_service_with_decks();
        let first = svc.enter_deck(child_id).unwrap();
        let (c1, c2) = match first {
            AdvanceResult::RenderImmediate {
                current,
                next,
                counts,
                ..
            } => {
                assert_eq!(counts.new, 3);
                assert_eq!(counts.active_queue, ActiveQueue::New);
                (current.card_id, next.expect("prefetched card 2").card_id)
            }
            other => panic!("Expected RenderImmediate on enter_deck, got {:?}", other),
        };

        // Rating with wrong card ID must be rejected!
        let err = svc.rate_card(c1 + 999, Rating::Good, Some(c2));
        assert!(err.is_err());

        // Rating c1 as Easy (leaves intraday learning) with prefetched c2 -> PrefetchHit!
        let second = svc.rate_card(c1, Rating::Easy, Some(c2)).unwrap();
        match second {
            AdvanceResult::PrefetchHit {
                shown_card_id,
                can_undo,
                ..
            } => {
                assert_eq!(shown_card_id, c2);
                assert!(can_undo);
            }
            other => panic!("Expected PrefetchHit for card 2, got {:?}", other),
        }
    }

    #[test]
    fn undo_bury_and_suspend_maintain_exact_state() {
        let (mut svc, _parent, child_id) = setup_service_with_decks();
        let c1 = match svc.enter_deck(child_id).unwrap() {
            AdvanceResult::RenderImmediate { current, .. } => current.card_id,
            _ => panic!("expected card"),
        };

        // Bury c1 -> moves to c2
        let c2 = match svc.bury_current().unwrap() {
            AdvanceResult::RenderImmediate {
                current, can_undo, ..
            } => {
                assert_ne!(current.card_id, c1);
                assert!(can_undo);
                current.card_id
            }
            _ => panic!("expected c2"),
        };

        // Undo bury -> brings c1 right back!
        match svc.undo().unwrap() {
            AdvanceResult::RenderImmediate { current, .. } => {
                assert_eq!(current.card_id, c1);
            }
            _ => panic!("expected c1 restored after undo"),
        }

        // Suspend c1 -> moves to c2 permanently
        match svc.suspend_current().unwrap() {
            AdvanceResult::RenderImmediate { current, .. } => {
                assert_eq!(current.card_id, c2);
            }
            _ => panic!("expected c2 after suspend"),
        }
    }

    #[test]
    fn bidi_isolate_stripping_removes_anki_invisible_chars() {
        assert_eq!(strip_invisible_bidi("\u{2068}4d\u{2069}"), "4d");
        assert_eq!(short_deck_name("理科::M1 高等数学"), "M1 高等数学");
    }

    fn wal_file_len(col_path: &Path) -> u64 {
        let mut os = col_path.as_os_str().to_os_string();
        os.push("-wal");
        let wal_path = PathBuf::from(os);
        std::fs::metadata(&wal_path).map(|m| m.len()).unwrap_or(0)
    }

    fn setup_file_backed_service(tag: &str) -> (PathBuf, PathBuf, AnkiService, i64) {
        let dir = std::env::temp_dir().join(format!("kanki_{}_{}", tag, std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let col_path = dir.join("collection.anki2");
        let media_dir = dir.join("collection.media");
        let media_db = dir.join("collection.media.db2");
        std::fs::create_dir_all(&media_dir).unwrap();

        let mut svc = AnkiService::new();
        svc.open_collection(&col_path, &media_dir, &media_db)
            .expect("open file-backed collection");

        let deck_id = {
            let col = svc.collection_mut().unwrap();
            let deck = col.get_or_create_normal_deck("WalTest").unwrap();
            let nts = col.get_all_notetypes().unwrap();
            let basic = nts
                .iter()
                .find(|nt| {
                    matches!(nt.config.kind(), anki::notetype::NotetypeKind::Normal)
                        && nt.fields.len() >= 2
                })
                .cloned()
                .expect("basic notetype");
            for i in 1..=4 {
                let mut note = basic.new_note();
                note.set_field(0, format!("WAL Q{}", i)).unwrap();
                note.set_field(1, format!("WAL A{}", i)).unwrap();
                col.add_note(&mut note, deck.id).unwrap();
            }
            deck.id.0
        };
        svc.wal_checkpoint().expect("initial checkpoint");
        (dir, col_path, svc, deck_id)
    }

    #[test]
    fn wal_checkpoint_truncates_wal_after_every_review_mutation() {
        let (dir, col_path, mut svc, deck_id) = setup_file_backed_service("wal_mutations");
        let c1 = match svc.enter_deck(deck_id).unwrap() {
            AdvanceResult::RenderImmediate { current, .. } => current.card_id,
            other => panic!("Expected RenderImmediate, got {:?}", other),
        };

        // 1. rate_card() must leave WAL truncated to 0 bytes
        let _ = svc.rate_card(c1, Rating::Easy, None).unwrap();
        assert_eq!(
            wal_file_len(&col_path),
            0,
            "WAL must be 0 bytes after rate_card"
        );

        // 2. undo() must leave WAL truncated to 0 bytes
        let _ = svc.undo().unwrap();
        assert_eq!(wal_file_len(&col_path), 0, "WAL must be 0 bytes after undo");

        // 3. bury_current() must leave WAL truncated to 0 bytes
        let _ = svc.bury_current().unwrap();
        assert_eq!(
            wal_file_len(&col_path),
            0,
            "WAL must be 0 bytes after bury_current"
        );

        // 4. suspend_current() must leave WAL truncated to 0 bytes
        let _ = svc.suspend_current().unwrap();
        assert_eq!(
            wal_file_len(&col_path),
            0,
            "WAL must be 0 bytes after suspend_current"
        );

        svc.close_collection();
        assert_eq!(
            wal_file_len(&col_path),
            0,
            "WAL must be 0 bytes after close"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn wal_checkpoint_fails_on_active_transaction_and_locked_reader() {
        assert!(validate_wal_checkpoint_result(0, 0, 0).is_ok());
        assert!(validate_wal_checkpoint_result(0, -1, -1).is_ok());
        assert!(validate_wal_checkpoint_result(0, 5, 5).is_ok());
        assert!(validate_wal_checkpoint_result(1, 5, 5).is_err());
        assert!(validate_wal_checkpoint_result(0, 5, 3).is_err());

        let (dir, col_path, mut svc, _deck_id) = setup_file_backed_service("wal_locked");

        // 1. Explicit active transaction must fail checkpoint immediately
        {
            let col = svc.collection_mut().unwrap();
            col.storage.db().execute_batch("BEGIN IMMEDIATE;").unwrap();
        }
        assert!(
            svc.wal_checkpoint().is_err(),
            "wal_checkpoint must reject active SQLite transaction"
        );
        {
            let col = svc.collection_mut().unwrap();
            col.storage.db().execute_batch("ROLLBACK;").unwrap();
        }
        assert!(svc.wal_checkpoint().is_ok());

        // 2. Active reader holding a WAL read-mark while dirty frames exist must trigger Err
        {
            let col = svc.collection_mut().unwrap();
            col.storage
                .db()
                .busy_timeout(Duration::from_millis(50))
                .unwrap();
            let mut stmt = col.storage.db().prepare("SELECT id FROM cards").unwrap();
            let mut rows = stmt.query([]).unwrap();
            assert!(rows.next().unwrap().is_some());

            // Write a dirty WAL frame while `rows` still holds the earlier read snapshot
            col.storage
                .db()
                .execute_batch("UPDATE col SET mod = mod + 1;")
                .unwrap();
            assert!(
                checkpoint_collection_wal(col).is_err(),
                "wal_checkpoint must return Err when a live reader blocks WAL truncation"
            );
            drop(rows);
            drop(stmt);
            assert!(
                checkpoint_collection_wal(col).is_ok(),
                "wal_checkpoint must succeed after reader releases snapshot"
            );
        }
        assert_eq!(wal_file_len(&col_path), 0);

        svc.close_collection();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rate_card_recovers_cleanly_after_card_modification_or_rollover() {
        let (mut svc, _parent, child_id) = setup_service_with_decks();
        let c1 = match svc.enter_deck(child_id).unwrap() {
            AdvanceResult::RenderImmediate { current, .. } => current.card_id,
            other => panic!("Expected RenderImmediate, got {:?}", other),
        };

        // Simulate a day rollover / state drift while the card sits open on screen:
        // change `c1` from New -> due Review so rslib's `current_state == answer.current_state`
        // check fails with "card was modified".
        {
            let col = svc.collection_mut().unwrap();
            col.storage
                .db()
                .execute_batch(&format!(
                    "UPDATE cards SET type = 2, queue = 2, ivl = 5, due = 0, factor = 2500, mod = mod + 10 WHERE id = {};",
                    c1
                ))
                .unwrap();
        }

        // First rate_card must recover by rebuilding stale queue instead of deadlocking
        let recovered = svc
            .rate_card(c1, Rating::Good, None)
            .expect("rate_card must recover cleanly on stale card state");
        assert!(
            svc.take_rate_recovered(),
            "service must signal stale-queue recovery to UI"
        );
        let refreshed_cid = match recovered {
            AdvanceResult::RenderImmediate { current, .. } => current.card_id,
            other => panic!(
                "Expected RenderImmediate after stale recovery, got {:?}",
                other
            ),
        };
        assert_eq!(svc.active_card_id(), Some(refreshed_cid));
        assert!(svc.current_states.is_some());

        // Subsequent rating on the refreshed card must succeed cleanly (never "No active scheduling states")
        let next = svc
            .rate_card(refreshed_cid, Rating::Good, None)
            .expect("subsequent rate_card after recovery must succeed");
        assert!(!svc.take_rate_recovered());
        assert!(
            matches!(
                next,
                AdvanceResult::RenderImmediate { .. }
                    | AdvanceResult::PrefetchHit { .. }
                    | AdvanceResult::DeckFinished { .. }
            ),
            "expected valid AdvanceResult after retry"
        );
    }

    #[test]
    fn sqlite_cache_size_is_capped_to_4_mib() {
        // 1. In-memory collection
        let mut mem_svc = AnkiService::new();
        mem_svc.open_in_memory().unwrap();
        let mem_cache: i64 = mem_svc
            .collection_mut()
            .unwrap()
            .storage
            .db()
            .pragma_query_value(None, "cache_size", |row| row.get(0))
            .unwrap();
        assert_eq!(mem_cache, -4096);

        // 2. File-backed collection (same path as Kindle production & sync worker)
        let (dir, _col_path, mut svc, _deck_id) = setup_file_backed_service("cache_cap");
        let (cache_size, busy_timeout): (i64, i64) = {
            let db = svc.collection_mut().unwrap().storage.db();
            let cs: i64 = db
                .pragma_query_value(None, "cache_size", |row| row.get(0))
                .unwrap();
            let bt: i64 = db
                .pragma_query_value(None, "busy_timeout", |row| row.get(0))
                .unwrap();
            (cs, bt)
        };
        assert_eq!(cache_size, -4096);
        assert_eq!(busy_timeout, SQLITE_BUSY_TIMEOUT_MS as i64);

        svc.close_collection();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn enter_deck_isolates_undo_preserves_mod_and_rebuilds_queue() {
        let mut svc = AnkiService::new();
        svc.open_in_memory().expect("open in-memory collection");
        let (deck_a_id, deck_b_id) = {
            let col = svc.collection_mut().unwrap();
            let deck_a = col.get_or_create_normal_deck("DeckA").unwrap();
            let deck_b = col.get_or_create_normal_deck("DeckB").unwrap();
            let nts = col.get_all_notetypes().unwrap();
            let basic = nts
                .iter()
                .find(|nt| {
                    matches!(nt.config.kind(), anki::notetype::NotetypeKind::Normal)
                        && nt.fields.len() >= 2
                })
                .cloned()
                .expect("basic notetype");
            for (did, prefix) in [(deck_a.id, "DeckA_Q"), (deck_b.id, "DeckB_Q")] {
                for i in 1..=2 {
                    let mut note = basic.new_note();
                    note.set_field(0, format!("{}{}", prefix, i)).unwrap();
                    note.set_field(1, format!("Ans{}", i)).unwrap();
                    col.add_note(&mut note, did).unwrap();
                }
            }
            (deck_a.id.0, deck_b.id.0)
        };

        let col_mod = |s: &mut AnkiService| -> i64 {
            s.collection_mut()
                .unwrap()
                .storage
                .db()
                .query_row("SELECT mod FROM col", [], |row| row.get(0))
                .unwrap()
        };
        let mod_before = col_mod(&mut svc);

        // 1. Enter Deck A (read-only): must NOT enable undo and must NOT bump col.mod
        match svc.enter_deck(deck_a_id).unwrap() {
            AdvanceResult::RenderImmediate {
                current,
                can_undo,
                deck_name,
                ..
            } => {
                assert_eq!(deck_name, "DeckA");
                assert!(current.question_html.contains("DeckA_Q"));
                assert!(!can_undo);
            }
            other => panic!("Expected DeckA card, got {:?}", other),
        }
        assert!(
            !svc.can_undo(),
            "entering DeckA must not pollute undo stack"
        );
        assert_eq!(
            col_mod(&mut svc),
            mod_before,
            "entering DeckA must not bump col.mod"
        );

        // 2. Switch to Deck B (read-only): must invalidate/rebuild queue, keep can_undo == false, preserve col.mod
        let b1 = match svc.enter_deck(deck_b_id).unwrap() {
            AdvanceResult::RenderImmediate {
                current,
                can_undo,
                deck_name,
                ..
            } => {
                assert_eq!(deck_name, "DeckB");
                assert!(
                    current.question_html.contains("DeckB_Q"),
                    "study queue must rebuild for DeckB (got {:?})",
                    current.question_html
                );
                assert!(!can_undo);
                current.card_id
            }
            other => panic!("Expected DeckB card, got {:?}", other),
        };
        assert!(
            !svc.can_undo(),
            "switching to DeckB must not pollute undo stack"
        );
        assert_eq!(
            col_mod(&mut svc),
            mod_before,
            "switching to DeckB must not bump col.mod"
        );

        // 3. Rate 1 card in Deck B -> can_undo becomes true; undo restores b1 in DeckB without jumping to DeckA
        let _ = svc.rate_card(b1, Rating::Easy, None).unwrap();
        assert!(svc.can_undo(), "rating a card in DeckB must enable undo");

        match svc.undo().unwrap() {
            AdvanceResult::RenderImmediate {
                current,
                can_undo,
                deck_name,
                ..
            } => {
                assert_eq!(
                    deck_name, "DeckB",
                    "undo must stay in DeckB, never jump to DeckA"
                );
                assert_eq!(current.card_id, b1, "undo must restore DeckB card b1");
                assert!(
                    !can_undo,
                    "no stale Op::SetCurrentDeck undo entry should remain"
                );
            }
            other => panic!("Expected RenderImmediate restoring b1, got {:?}", other),
        }
        assert!(!svc.can_undo());
    }

    fn update_default_deck_config<F>(col: &mut Collection, target_deck_id: i64, mutate: F)
    where
        F: FnOnce(&mut anki::deckconfig::DeckConfig),
    {
        let output = col
            .get_deck_configs_for_update(DeckId(target_deck_id))
            .unwrap();
        let mut configs: Vec<anki::deckconfig::DeckConfig> = output
            .all_config
            .into_iter()
            .map(|c| c.config.unwrap().into())
            .collect();
        mutate(&mut configs[0]);
        let limits = output
            .current_deck
            .and_then(|d| d.limits)
            .unwrap_or_default();
        col.update_deck_configs(anki::deckconfig::UpdateDeckConfigsRequest {
            target_deck_id: DeckId(target_deck_id),
            configs,
            removed_config_ids: vec![],
            mode: anki_proto::deck_config::UpdateDeckConfigsMode::Normal,
            card_state_customizer: String::new(),
            limits,
            new_cards_ignore_review_limit: false,
            apply_all_parent_limits: false,
            fsrs: false,
            fsrs_reschedule: false,
            fsrs_health_check: false,
        })
        .unwrap();
    }

    #[test]
    fn answer_time_respects_deck_preset_cap_over_60s() {
        // u128 overflow must clamp to u32::MAX rather than wrapping via `as u32`
        assert_eq!(clamped_elapsed_ms(u128::from(u32::MAX) + 50_000), u32::MAX);
        assert_eq!(clamped_elapsed_ms(95_000), 95_000);

        let (mut svc, _parent, child_id) = setup_service_with_decks();
        update_default_deck_config(svc.collection_mut().unwrap(), child_id, |cfg| {
            cfg.inner.cap_answer_time_to_secs = 120;
        });

        let c1 = match svc.enter_deck(child_id).unwrap() {
            AdvanceResult::RenderImmediate { current, .. } => current.card_id,
            other => panic!("Expected RenderImmediate, got {:?}", other),
        };

        // Pause/resume must freeze accumulation while paused
        svc.pause_card_timer();
        let paused_ms = svc.elapsed_card_ms();
        std::thread::sleep(Duration::from_millis(25));
        assert_eq!(svc.elapsed_card_ms(), paused_ms);
        svc.resume_card_timer();

        // 90s answer must be stored verbatim (NOT clamped to hardcoded 60s)
        let next = svc
            .rate_card_with_elapsed(c1, Rating::Easy, None, Some(90_000))
            .unwrap();
        let c1_time: i64 = svc
            .collection_mut()
            .unwrap()
            .storage
            .db()
            .query_row(
                &format!("SELECT time FROM revlog WHERE cid = {}", c1),
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(c1_time, 90_000);

        // 150s answer must be capped at the deck preset's 120s (120_000 ms)
        let c2 = match next {
            AdvanceResult::RenderImmediate { current, .. } => current.card_id,
            other => panic!("Expected second card, got {:?}", other),
        };
        let _ = svc
            .rate_card_with_elapsed(c2, Rating::Easy, None, Some(150_000))
            .unwrap();
        let c2_time: i64 = svc
            .collection_mut()
            .unwrap()
            .storage
            .db()
            .query_row(
                &format!("SELECT time FROM revlog WHERE cid = {}", c2),
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(c2_time, 120_000);
    }

    #[test]
    fn leech_threshold_lapse_sets_leech_notice() {
        // Case 1: TagOnly leech action
        let (mut svc_tag, _parent, deck_tag) = setup_service_with_decks();
        {
            let col = svc_tag.collection_mut().unwrap();
            update_default_deck_config(col, deck_tag, |cfg| {
                cfg.inner.leech_threshold = 4;
                cfg.inner.leech_action = anki::deckconfig::LeechAction::TagOnly as i32;
            });
            col.storage
                .db()
                .execute_batch(
                    "UPDATE cards SET type = 2, queue = 2, ivl = 10, due = 0, factor = 2500, lapses = 3;",
                )
                .unwrap();
        }
        let cid_tag = match svc_tag.enter_deck(deck_tag).unwrap() {
            AdvanceResult::RenderImmediate { current, .. } => current.card_id,
            other => panic!("Expected review card, got {:?}", other),
        };
        let _ = svc_tag.rate_card(cid_tag, Rating::Again, None).unwrap();
        assert_eq!(svc_tag.take_leech_notice(), Some(LeechNotice::TaggedOnly));
        assert_eq!(svc_tag.take_leech_notice(), None);
        let (q_tag, tags_str): (i64, String) = svc_tag
            .collection_mut()
            .unwrap()
            .storage
            .db()
            .query_row(
                &format!(
                    "SELECT c.queue, n.tags FROM cards c JOIN notes n ON c.nid = n.id WHERE c.id = {}",
                    cid_tag
                ),
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_ne!(q_tag, -1, "TagOnly leech must not suspend the card");
        assert!(
            tags_str.to_ascii_lowercase().contains("leech"),
            "leech tag must be applied (got {:?})",
            tags_str
        );

        // Case 2: Suspend leech action
        let (mut svc_susp, _parent2, deck_susp) = setup_service_with_decks();
        {
            let col = svc_susp.collection_mut().unwrap();
            update_default_deck_config(col, deck_susp, |cfg| {
                cfg.inner.leech_threshold = 4;
                cfg.inner.leech_action = anki::deckconfig::LeechAction::Suspend as i32;
            });
            col.storage
                .db()
                .execute_batch(
                    "UPDATE cards SET type = 2, queue = 2, ivl = 10, due = 0, factor = 2500, lapses = 3;",
                )
                .unwrap();
        }
        let cid_susp = match svc_susp.enter_deck(deck_susp).unwrap() {
            AdvanceResult::RenderImmediate { current, .. } => current.card_id,
            other => panic!("Expected review card, got {:?}", other),
        };
        let _ = svc_susp.rate_card(cid_susp, Rating::Again, None).unwrap();
        assert_eq!(svc_susp.take_leech_notice(), Some(LeechNotice::Suspended));
        let q_susp: i64 = svc_susp
            .collection_mut()
            .unwrap()
            .storage
            .db()
            .query_row(
                &format!("SELECT queue FROM cards WHERE id = {}", cid_susp),
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(q_susp, -1, "Suspend leech action must set card queue to -1");
    }

    #[test]
    fn deck_finished_reports_congrats_info_for_learning_wait_and_buried() {
        let mut svc = AnkiService::new();
        svc.open_in_memory().unwrap();
        let (deck_id, c2_id) = {
            let col = svc.collection_mut().unwrap();
            let deck = col.get_or_create_normal_deck("CongratsDeck").unwrap();
            let nts = col.get_all_notetypes().unwrap();
            let basic = nts
                .iter()
                .find(|nt| {
                    matches!(nt.config.kind(), anki::notetype::NotetypeKind::Normal)
                        && nt.fields.len() >= 2
                })
                .cloned()
                .expect("basic notetype");
            let mut n1 = basic.new_note();
            n1.set_field(0, "LearnWait Q").unwrap();
            n1.set_field(1, "LearnWait A").unwrap();
            col.add_note(&mut n1, deck.id).unwrap();

            let mut n2 = basic.new_note();
            n2.set_field(0, "BuryMe Q").unwrap();
            n2.set_field(1, "BuryMe A").unwrap();
            col.add_note(&mut n2, deck.id).unwrap();

            let cids: Vec<i64> = {
                let mut stmt = col
                    .storage
                    .db()
                    .prepare("SELECT id FROM cards ORDER BY id ASC")
                    .unwrap();
                stmt.query_map([], |row| row.get(0))
                    .unwrap()
                    .map(|r| r.unwrap())
                    .collect()
            };
            let future_due = TimestampSecs::now().0 + 3600;
            col.storage
                .db()
                .execute_batch(&format!(
                    "UPDATE cards SET type = 1, queue = 1, due = {}, left = 1001 WHERE id = {};",
                    future_due, cids[0]
                ))
                .unwrap();
            (deck.id.0, cids[1])
        };

        // Enter deck -> only c2 is immediately due; burying c2 yields DeckFinished with congrats_info
        let active = match svc.enter_deck(deck_id).unwrap() {
            AdvanceResult::RenderImmediate { current, .. } => current.card_id,
            other => panic!("Expected c2 to be shown, got {:?}", other),
        };
        assert_eq!(active, c2_id);

        match svc.bury_current().unwrap() {
            AdvanceResult::DeckFinished {
                learn_remaining,
                secs_until_next_learn,
                has_buried,
                ..
            } => {
                assert_eq!(learn_remaining, 1);
                assert!(
                    (60..86_400).contains(&secs_until_next_learn),
                    "expected pending learning wait seconds in [60, 86400), got {}",
                    secs_until_next_learn
                );
                assert!(has_buried, "buried card must be reported in DeckFinished");
            }
            other => panic!("Expected DeckFinished, got {:?}", other),
        }

        // unbury_current_deck() must restore the buried card for immediate study
        match svc.unbury_current_deck().unwrap() {
            AdvanceResult::RenderImmediate { current, .. } => {
                assert_eq!(current.card_id, c2_id);
            }
            other => panic!("Expected RenderImmediate restoring c2, got {:?}", other),
        }
    }

    #[test]
    fn zh_cn_i18n_localizes_studied_today_and_intervals() {
        let mut en_svc = AnkiService::new();
        en_svc.open_in_memory_with_lang(UiLang::En).unwrap();
        let en_deck_id = {
            let col = en_svc.collection_mut().unwrap();
            let deck = col.get_or_create_normal_deck("LocaleDeck").unwrap();
            let basic = col
                .get_all_notetypes()
                .unwrap()
                .into_iter()
                .find(|nt| {
                    matches!(nt.config.kind(), anki::notetype::NotetypeKind::Normal)
                        && nt.fields.len() >= 2
                })
                .unwrap();
            let mut note = basic.new_note();
            note.set_field(0, "Q").unwrap();
            note.set_field(1, "A").unwrap();
            col.add_note(&mut note, deck.id).unwrap();
            deck.id.0
        };
        let en_studied = en_svc.studied_today();
        let en_intervals = match en_svc.enter_deck(en_deck_id).unwrap() {
            AdvanceResult::RenderImmediate { current, .. } => current.intervals,
            other => panic!("Expected EN card, got {:?}", other),
        };

        let mut zh_svc = AnkiService::new();
        zh_svc.open_in_memory_with_lang(UiLang::Zh).unwrap();
        let zh_deck_id = {
            let col = zh_svc.collection_mut().unwrap();
            let deck = col.get_or_create_normal_deck("LocaleDeck").unwrap();
            let basic = col
                .get_all_notetypes()
                .unwrap()
                .into_iter()
                .find(|nt| {
                    matches!(nt.config.kind(), anki::notetype::NotetypeKind::Normal)
                        && nt.fields.len() >= 2
                })
                .unwrap();
            let mut note = basic.new_note();
            note.set_field(0, "Q").unwrap();
            note.set_field(1, "A").unwrap();
            col.add_note(&mut note, deck.id).unwrap();
            deck.id.0
        };
        let zh_studied = zh_svc.studied_today();
        let zh_intervals = match zh_svc.enter_deck(zh_deck_id).unwrap() {
            AdvanceResult::RenderImmediate { current, .. } => current.intervals,
            other => panic!("Expected ZH card, got {:?}", other),
        };

        let has_cjk = |s: &str| s.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c));
        assert_ne!(zh_studied, en_studied);
        assert!(
            has_cjk(&zh_studied),
            "zh-CN studied_today must contain Chinese text, got {:?}",
            zh_studied
        );
        assert_ne!(zh_intervals, en_intervals);
        assert!(
            zh_intervals.iter().any(|s| has_cjk(s)),
            "zh-CN interval labels must contain Chinese units, got {:?}",
            zh_intervals
        );
    }

    #[test]
    fn render_immediate_calls_extract_intervals_once_per_card() {
        let mut svc = AnkiService::new();
        svc.open_in_memory().unwrap();
        let (deck_one, deck_two) = {
            let col = svc.collection_mut().unwrap();
            let d1 = col.get_or_create_normal_deck("SingleCardDeck").unwrap();
            let d2 = col.get_or_create_normal_deck("TwoCardDeck").unwrap();
            let basic = col
                .get_all_notetypes()
                .unwrap()
                .into_iter()
                .find(|nt| {
                    matches!(nt.config.kind(), anki::notetype::NotetypeKind::Normal)
                        && nt.fields.len() >= 2
                })
                .unwrap();

            let mut n1 = basic.new_note();
            n1.set_field(0, "Q1").unwrap();
            n1.set_field(1, "A1").unwrap();
            col.add_note(&mut n1, d1.id).unwrap();

            for idx in 1..=2 {
                let mut n = basic.new_note();
                n.set_field(0, format!("Q2_{}", idx)).unwrap();
                n.set_field(1, format!("A2_{}", idx)).unwrap();
                col.add_note(&mut n, d2.id).unwrap();
            }
            (d1.id.0, d2.id.0)
        };

        TEST_EXTRACT_INTERVALS_CALLS.with(|c| c.set(0));
        match svc.enter_deck(deck_one).unwrap() {
            AdvanceResult::RenderImmediate { current, next, .. } => {
                assert!(next.is_none());
                assert!(!current.intervals[2].is_empty());
            }
            other => panic!("Expected RenderImmediate, got {:?}", other),
        }
        assert_eq!(
            TEST_EXTRACT_INTERVALS_CALLS.with(|c| c.get()),
            1,
            "1-card RenderImmediate must call extract_intervals exactly once (never duplicate)"
        );

        TEST_EXTRACT_INTERVALS_CALLS.with(|c| c.set(0));
        match svc.enter_deck(deck_two).unwrap() {
            AdvanceResult::RenderImmediate { current, next, .. } => {
                assert!(next.is_some());
                assert!(!current.intervals[2].is_empty());
            }
            other => panic!("Expected RenderImmediate, got {:?}", other),
        }
        assert_eq!(
            TEST_EXTRACT_INTERVALS_CALLS.with(|c| c.get()),
            2,
            "2-card RenderImmediate (current + prefetch next) must call extract_intervals once per card"
        );
    }
}
