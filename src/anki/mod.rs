//! Direct Zero-Copy Official Anki rslib Engine for Kanki
//! - Card-ID-verified review pipeline (eliminates Again / buried sibling / Undo desync)
//! - Accurate deduplicated root due totals & official active-queue underline state
//! - Native Undo, Bury, Suspend, and power-safe SQLite WAL checkpointing
pub mod sync;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anki::card::{CardId, CardQueueNumber};
use anki::collection::{Collection, CollectionBuilder};
use anki::decks::DeckId;
use anki::ops::Op;
use anki::scheduler::answering::{CardAnswer, Rating};
use anki::scheduler::states::SchedulingStates;
use anki::timestamp::{TimestampMillis, TimestampSecs};
use anki_proto::scheduler::bury_or_suspend_cards_request::Mode as BuryOrSuspendMode;
use serde::{Deserialize, Serialize};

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
    /// Deck has no remaining due cards today
    DeckFinished {
        studied_today: String,
        can_undo: bool,
        deck_name: String,
    },
}

pub struct AnkiService {
    col: Option<Collection>,
    col_path: PathBuf,
    media_dir: PathBuf,
    media_db: PathBuf,
    current_card_id: Option<CardId>,
    card_shown_at: Option<Instant>,
    current_states: Option<SchedulingStates>,
    last_rate_recovered: bool,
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
            current_card_id: None,
            card_shown_at: None,
            current_states: None,
            last_rate_recovered: false,
        }
    }

    /// Returns `true` once if the preceding `rate_card()` recovered from stale state
    /// (e.g. day rollover across 4 AM or modified card) by refreshing the active queue.
    pub fn take_rate_recovered(&mut self) -> bool {
        std::mem::take(&mut self.last_rate_recovered)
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
        let col = builder
            .build()
            .map_err(|e| format!("Failed to open collection {:?}: {:?}", col_path, e))?;
        configure_sqlite_pragmas(&col)?;
        self.col = Some(col);
        self.col_path = col_path.to_path_buf();
        self.media_dir = media_folder.to_path_buf();
        self.media_db = media_db.to_path_buf();
        self.clear_active_card();
        println!("[ANKI] Opened collection {:?}", col_path);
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
            eprintln!("[ANKI] ERROR WAL checkpoint before close: {}", e);
        }
        if let Some(col) = self.col.take() {
            if let Err(e) = col.close(None) {
                eprintln!("[ANKI] ERROR closing collection: {:?}", e);
            }
        }
        self.clear_active_card();
    }

    #[cfg(test)]
    pub fn open_in_memory(&mut self) -> Result<(), String> {
        let col = CollectionBuilder::default()
            .build()
            .map_err(|e| format!("In-memory collection build failed: {:?}", e))?;
        configure_sqlite_pragmas(&col)?;
        self.col = Some(col);
        self.clear_active_card();
        Ok(())
    }

    #[cfg(test)]
    pub fn collection_mut(&mut self) -> Option<&mut Collection> {
        self.col.as_mut()
    }

    fn clear_active_card(&mut self) {
        self.current_card_id = None;
        self.current_states = None;
        self.card_shown_at = None;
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

        let studied_today = strip_invisible_bidi(
            &col.studied_today()
                .map(|s| s.replace('\n', " "))
                .unwrap_or_else(|_| "Studied 0 cards in 0 seconds today".to_string()),
        );

        Ok(DeckListData {
            decks,
            total_due,
            studied_today,
        })
    }

    pub fn studied_today(&mut self) -> String {
        if let Some(col) = self.col.as_mut() {
            let raw = col
                .studied_today()
                .map(|s| s.replace('\n', " "))
                .unwrap_or_else(|_| "Studied 0 cards in 0 seconds today".to_string());
            strip_invisible_bidi(&raw)
        } else {
            "Studied 0 cards in 0 seconds today".to_string()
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
            let cur_id = col
                .get_current_deck()
                .map(|d| d.id)
                .unwrap_or(DeckId(1));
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
        println!("[ANKI] Selected deck {} (switched={})", deck_id, switched_deck);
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
        self.last_rate_recovered = false;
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

        let elapsed_ms = self
            .card_shown_at
            .map(|t| (t.elapsed().as_millis() as u32).min(60_000))
            .unwrap_or(1000);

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
                self.clear_active_card();
                println!(
                    "[ANKI] Rated card {} as {}",
                    active_cid.0,
                    rating_label(rating)
                );
                let adv = self.advance_after_mutation(prefetched_cid)?;
                self.wal_checkpoint()?;
                Ok(adv)
            }
            Err(e) => {
                eprintln!(
                    "[ANKI] answer_card({}) failed ({:?}); refreshing stale queue...",
                    active_cid.0, e
                );
                match self.refresh_current_immediate() {
                    Ok(adv) => {
                        if let Err(cp_err) = self.wal_checkpoint() {
                            eprintln!(
                                "[ANKI] Warning: WAL checkpoint after rollover refresh failed: {}",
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
            col.undo()
                .map_err(|e| format!("Undo failed: {:?}", e))?;
        }
        self.clear_active_card();
        println!("[ANKI] Undo succeeded.");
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
        println!("[ANKI] Buried card {}", cid.0);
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
        println!("[ANKI] Suspended card {}", cid.0);
        let adv = self.advance_after_mutation(None)?;
        self.wal_checkpoint()?;
        Ok(adv)
    }

    /// Force an immediate re-render of the head of the current queue (self-healing PREFETCH_MISS).
    pub fn refresh_current_immediate(&mut self) -> Result<AdvanceResult, String> {
        self.advance_after_mutation(None)
    }

    fn advance_after_mutation(
        &mut self,
        prefetched_cid: Option<i64>,
    ) -> Result<AdvanceResult, String> {
        let can_undo = self.can_undo();
        let col = self.col.as_mut().ok_or("Collection not open")?;

        let deck_name = col
            .get_current_deck()
            .map(|d| short_deck_name(&d.name.human_name()))
            .unwrap_or_else(|_| "Review".to_string());

        let queued = col
            .get_queued_cards(2, false)
            .map_err(|e| format!("Failed to fetch queued cards: {:?}", e))?;

        if queued.cards.is_empty() {
            self.clear_active_card();
            let studied_today = self.studied_today();
            return Ok(AdvanceResult::DeckFinished {
                studied_today,
                can_undo,
                deck_name,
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
        self.card_shown_at = Some(Instant::now());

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

        let current_payload = render_card_content(col, cur_cid, &current_queued.states)?;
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

fn extract_intervals(col: &mut Collection, states: &SchedulingStates) -> [String; 4] {
    let raw = col
        .describe_next_states(states)
        .unwrap_or_else(|_| vec!["<10m".into(), "1d".into(), "3d".into(), "5d".into()]);

    let get = |idx: usize, fallback: &str| -> String {
        raw.get(idx)
            .map(|s| strip_invisible_bidi(s))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| fallback.to_string())
    };
    [
        get(0, "<10m"),
        get(1, "1d"),
        get(2, "3d"),
        get(3, "5d"),
    ]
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
            AdvanceResult::RenderImmediate { current, next, counts, .. } => {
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
            AdvanceResult::PrefetchHit { shown_card_id, can_undo, .. } => {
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
            AdvanceResult::RenderImmediate { current, can_undo, .. } => {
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
        assert_eq!(wal_file_len(&col_path), 0, "WAL must be 0 bytes after rate_card");

        // 2. undo() must leave WAL truncated to 0 bytes
        let _ = svc.undo().unwrap();
        assert_eq!(wal_file_len(&col_path), 0, "WAL must be 0 bytes after undo");

        // 3. bury_current() must leave WAL truncated to 0 bytes
        let _ = svc.bury_current().unwrap();
        assert_eq!(wal_file_len(&col_path), 0, "WAL must be 0 bytes after bury_current");

        // 4. suspend_current() must leave WAL truncated to 0 bytes
        let _ = svc.suspend_current().unwrap();
        assert_eq!(
            wal_file_len(&col_path),
            0,
            "WAL must be 0 bytes after suspend_current"
        );

        svc.close_collection();
        assert_eq!(wal_file_len(&col_path), 0, "WAL must be 0 bytes after close");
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
            other => panic!("Expected RenderImmediate after stale recovery, got {:?}", other),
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
        assert!(!svc.can_undo(), "entering DeckA must not pollute undo stack");
        assert_eq!(col_mod(&mut svc), mod_before, "entering DeckA must not bump col.mod");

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
        assert!(!svc.can_undo(), "switching to DeckB must not pollute undo stack");
        assert_eq!(col_mod(&mut svc), mod_before, "switching to DeckB must not bump col.mod");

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
                assert_eq!(deck_name, "DeckB", "undo must stay in DeckB, never jump to DeckA");
                assert_eq!(current.card_id, b1, "undo must restore DeckB card b1");
                assert!(!can_undo, "no stale Op::SetCurrentDeck undo entry should remain");
            }
            other => panic!("Expected RenderImmediate restoring b1, got {:?}", other),
        }
        assert!(!svc.can_undo());
    }
}
