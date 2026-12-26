//! Pure-Rust testable UI state machines (zero GTK/X11 dependencies):
//! - Built-in 20s iPhone Duo-style circular focus timer (blank hollow ring at 0s)
//! - Auto-expanded paginated Deck Browser state & hit-testing
//! - GDK-level zero-bar swipe & tap-zone gesture classifier
use std::collections::{HashSet, VecDeque};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::time::{Duration, Instant, SystemTime};

use crate::anki::DeckItem;
use crate::config::BUILTIN_FOCUS_TIMER_SECS;

// ============================================================================
// 1. Configurable Circular Focus Timer State Machine (default 20s, 0 = disabled)
// ============================================================================
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusTimerState {
    Hidden,
    Running { remaining: u32, total: u32 },
    Paused { remaining: u32, total: u32 },
    Expired,
}

impl FocusTimerState {
    pub fn start_card_front() -> Self {
        Self::start_with_duration(BUILTIN_FOCUS_TIMER_SECS)
    }

    /// Start a card-front countdown with `total_secs` duration.
    /// `0` disables the timer (`Hidden`, zero 1 Hz wakeups).
    pub fn start_with_duration(total_secs: u32) -> Self {
        if total_secs == 0 {
            Self::Hidden
        } else {
            Self::Running {
                remaining: total_secs,
                total: total_secs,
            }
        }
    }

    pub fn hide() -> Self {
        Self::Hidden
    }

    pub fn is_active(&self) -> bool {
        matches!(self, Self::Running { .. })
    }

    pub fn is_paused(&self) -> bool {
        matches!(self, Self::Paused { .. })
    }

    /// Pause an active timer while preserving exact remaining seconds.
    /// Returns `true` if the state transitioned from `Running` to `Paused`.
    pub fn pause(&mut self) -> bool {
        match *self {
            Self::Running { remaining, total } => {
                *self = Self::Paused { remaining, total };
                true
            }
            Self::Hidden | Self::Paused { .. } | Self::Expired => false,
        }
    }

    /// Resume a paused timer preserving exact remaining seconds.
    /// Returns `true` if a 1 Hz timer source should be scheduled.
    pub fn resume(&mut self) -> bool {
        match *self {
            Self::Paused { remaining, total } => {
                if remaining == 0 {
                    *self = Self::Expired;
                    false
                } else {
                    *self = Self::Running { remaining, total };
                    true
                }
            }
            Self::Hidden | Self::Running { .. } | Self::Expired => false,
        }
    }

    /// Advance by 1 second. Returns `true` if timer should keep ticking (`g_timeout` continues).
    pub fn tick(&mut self) -> bool {
        match *self {
            Self::Running { remaining, total } => {
                if remaining <= 1 {
                    *self = Self::Expired;
                    false
                } else {
                    *self = Self::Running {
                        remaining: remaining - 1,
                        total,
                    };
                    true
                }
            }
            Self::Hidden | Self::Paused { .. } | Self::Expired => false,
        }
    }

    /// Fraction remaining in [0.0, 1.0] for drawing clockwise monochrome pie sector.
    /// Returns `None` when Hidden, `Some(0.0)` when Expired (clean empty hollow ring).
    pub fn remaining_fraction(&self) -> Option<f64> {
        match *self {
            Self::Hidden => None,
            Self::Expired => Some(0.0),
            Self::Running { remaining, total } | Self::Paused { remaining, total } => {
                if total == 0 {
                    Some(0.0)
                } else {
                    Some((remaining as f64 / total as f64).clamp(0.0, 1.0))
                }
            }
        }
    }
}

// ============================================================================
// 2. Auto-Expanded Paginated Deck Browser Logic (10 rows / page)
// ============================================================================
pub const DECK_PAGE_SIZE: usize = 10;

#[derive(Debug, Clone)]
pub struct DeckBrowserState {
    pub decks: Vec<DeckItem>,
    pub total_due: u32,
    pub studied_today: String,
    /// Empty by default -> ALL subdecks are auto-expanded out-of-the-box!
    pub collapsed: HashSet<String>,
    /// Cached indices into `self.decks` matching non-collapsed rows (rebuilt only on
    /// `set_data` / `toggle_collapse` to avoid O(N*C) scans on every draw/press/release).
    visible_indices: Vec<usize>,
    #[cfg(test)]
    visible_rebuilds: usize,
    pub page: usize, // 0-based page index
}

impl Default for DeckBrowserState {
    fn default() -> Self {
        Self::new()
    }
}

impl DeckBrowserState {
    pub fn new() -> Self {
        Self {
            decks: Vec::new(),
            total_due: 0,
            studied_today: String::new(),
            collapsed: HashSet::new(),
            visible_indices: Vec::new(),
            #[cfg(test)]
            visible_rebuilds: 0,
            page: 0,
        }
    }

    fn rebuild_visible_cache(&mut self) {
        self.visible_indices.clear();
        for (idx, d) in self.decks.iter().enumerate() {
            let hidden = self.collapsed.iter().any(|parent| {
                d.full_name.len() > parent.len() + 2
                    && d.full_name.starts_with(parent)
                    && d.full_name[parent.len()..].starts_with("::")
            });
            if !hidden {
                self.visible_indices.push(idx);
            }
        }
        #[cfg(test)]
        {
            self.visible_rebuilds += 1;
        }
    }

    pub fn set_data(&mut self, decks: Vec<DeckItem>, total_due: u32, studied_today: String) {
        self.decks = decks;
        self.total_due = total_due;
        self.studied_today = studied_today;
        self.rebuild_visible_cache();
        self.clamp_page();
    }

    pub fn visible_count(&self) -> usize {
        self.visible_indices.len()
    }

    pub fn visible_decks(&self) -> Vec<&DeckItem> {
        self.visible_indices
            .iter()
            .filter_map(|&i| self.decks.get(i))
            .collect()
    }

    pub fn total_pages(&self) -> usize {
        let count = self.visible_indices.len();
        if count == 0 {
            1
        } else {
            count.div_ceil(DECK_PAGE_SIZE)
        }
    }

    pub fn clamp_page(&mut self) {
        let max_p = self.total_pages().saturating_sub(1);
        if self.page > max_p {
            self.page = max_p;
        }
    }

    pub fn current_page_slice(&self) -> Vec<&DeckItem> {
        let start = self.page * DECK_PAGE_SIZE;
        if start >= self.visible_indices.len() {
            return Vec::new();
        }
        let end = (start + DECK_PAGE_SIZE).min(self.visible_indices.len());
        self.visible_indices[start..end]
            .iter()
            .filter_map(|&i| self.decks.get(i))
            .collect()
    }

    pub fn toggle_collapse(&mut self, full_name: &str) {
        if !self.collapsed.remove(full_name) {
            self.collapsed.insert(full_name.to_string());
        }
        self.rebuild_visible_cache();
        self.clamp_page();
    }

    pub fn next_page(&mut self) -> bool {
        if self.page + 1 < self.total_pages() {
            self.page += 1;
            true
        } else {
            false
        }
    }

    pub fn prev_page(&mut self) -> bool {
        if self.page > 0 {
            self.page -= 1;
            true
        } else {
            false
        }
    }
}

// ============================================================================
// 3. GDK-Level Zero-Bar Swipe & Tap-Zone Gesture Classifier
// ============================================================================
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardGesture {
    PageNext,
    PagePrev,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeckSwipe {
    NextPage,
    PrevPage,
    Tap,
}

pub fn classify_card_gesture(
    start_x: f64,
    start_y: f64,
    end_x: f64,
    end_y: f64,
    viewport_height: f64,
) -> CardGesture {
    let dx = end_x - start_x;
    let dy = end_y - start_y;

    // 1. Vertical swipe (Up -> Next Page, Down -> Prev Page)
    if dy.abs() >= 45.0 && dy.abs() > dx.abs() {
        return if dy < 0.0 {
            CardGesture::PageNext
        } else {
            CardGesture::PagePrev
        };
    }

    // 2. Clean tap in bottom 35% (PageNext) or top 35% (PagePrev); center 30% is safe no-op
    if dx.abs() < 25.0 && dy.abs() < 25.0 && viewport_height > 0.0 {
        let rel_y = end_y / viewport_height;
        if rel_y > 0.65 {
            return CardGesture::PageNext;
        }
        if rel_y < 0.35 {
            return CardGesture::PagePrev;
        }
    }

    CardGesture::None
}

pub fn classify_deck_swipe(start_x: f64, start_y: f64, end_x: f64, end_y: f64) -> DeckSwipe {
    let dx = end_x - start_x;
    let dy = end_y - start_y;

    if dy.abs() >= 60.0 && dy.abs() > dx.abs() {
        return if dy < 0.0 {
            DeckSwipe::NextPage
        } else {
            DeckSwipe::PrevPage
        };
    }
    if dx.abs() >= 60.0 && dx.abs() > dy.abs() {
        return if dx < 0.0 {
            DeckSwipe::NextPage
        } else {
            DeckSwipe::PrevPage
        };
    }
    DeckSwipe::Tap
}

// ============================================================================
// 4. Kindle LIPC Power/USB Lifecycle Event Parser
// ============================================================================
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceLifecycleEvent {
    /// Kindle entering sleep/screensaver or exporting `/mnt/us` over USB ->
    /// checkpoint WAL and close SQLite immediately.
    SuspendStorage,
    /// Kindle waking from screensaver or remounting `/mnt/us` after USB eject ->
    /// transparently reopen SQLite collection.
    ResumeStorage,
}

/// Fine-grained hardware signal parsed from Kindle LIPC daemons (`powerd` / `volumd`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LipcSignal {
    ScreenSleep,
    ScreenWake,
    UsbUnmounting,
    UsbMounted,
}

/// Parse a stdout line emitted by `/usr/bin/lipc-wait-event` for `com.lab126.powerd`
/// or `com.lab126.volumd` into an exact hardware signal.
pub fn parse_lipc_signal(line: &str) -> Option<LipcSignal> {
    for raw_tok in line.split_whitespace() {
        let tok = raw_tok
            .rsplit(':')
            .next()
            .unwrap_or(raw_tok)
            .trim_matches(|c: char| c == ',' || c == ';' || c == '"' || c == '\'');
        match tok {
            "goingToScreenSaver" | "suspending" => return Some(LipcSignal::ScreenSleep),
            "outOfScreenSaver" => return Some(LipcSignal::ScreenWake),
            "userstoreUnmounting" => return Some(LipcSignal::UsbUnmounting),
            "userstoreMounted" => return Some(LipcSignal::UsbMounted),
            _ => {}
        }
    }
    None
}

/// Parse a stdout line emitted by `/usr/bin/lipc-wait-event` for `com.lab126.powerd`
/// or `com.lab126.volumd`. Handles bare event names (`goingToScreenSaver`), prefixed
/// source+event lines (`com.lab126.powerd goingToScreenSaver 0`), and `source:event`.
pub fn parse_lipc_lifecycle_event(line: &str) -> Option<DeviceLifecycleEvent> {
    match parse_lipc_signal(line)? {
        LipcSignal::ScreenSleep | LipcSignal::UsbUnmounting => {
            Some(DeviceLifecycleEvent::SuspendStorage)
        }
        LipcSignal::ScreenWake | LipcSignal::UsbMounted => {
            Some(DeviceLifecycleEvent::ResumeStorage)
        }
    }
}

/// Lock-free 2-bit hardware state machine tracking orthogonal Kindle `powerd` (screen sleep)
/// and `volumd` (USB userstore unmount) subsystems.
///
/// Guarantees:
/// - Repeated nocturnal `suspending "mem"` wakes while asleep are pure no-ops (0 logs, 0 flash writes).
/// - Unplugging USB while the screen is still locked never reopens SQLite or starts timers in background.
/// - Waking the screen while USB is still mounted waits until `userstoreMounted` before reopening DB.
#[derive(Debug, Default)]
pub struct HardwareSuspendMask {
    bits: AtomicU8,
}

impl HardwareSuspendMask {
    const BIT_SCREEN_ASLEEP: u8 = 1 << 0;
    const BIT_USB_UNMOUNTED: u8 = 1 << 1;

    pub const fn new() -> Self {
        Self {
            bits: AtomicU8::new(0),
        }
    }

    pub fn is_suspended(&self) -> bool {
        self.bits.load(Ordering::SeqCst) != 0
    }

    /// Apply a hardware signal atomically and emit a lifecycle transition ONLY when
    /// the combined mask crosses `0 -> non-zero` (`SuspendStorage`) or `non-zero -> 0` (`ResumeStorage`).
    pub fn apply(&self, signal: LipcSignal) -> Option<DeviceLifecycleEvent> {
        match signal {
            LipcSignal::ScreenSleep => {
                let prev = self
                    .bits
                    .fetch_or(Self::BIT_SCREEN_ASLEEP, Ordering::SeqCst);
                if prev == 0 {
                    Some(DeviceLifecycleEvent::SuspendStorage)
                } else {
                    None
                }
            }
            LipcSignal::UsbUnmounting => {
                let prev = self
                    .bits
                    .fetch_or(Self::BIT_USB_UNMOUNTED, Ordering::SeqCst);
                if prev == 0 {
                    Some(DeviceLifecycleEvent::SuspendStorage)
                } else {
                    None
                }
            }
            LipcSignal::ScreenWake => {
                let prev = self
                    .bits
                    .fetch_and(!Self::BIT_SCREEN_ASLEEP, Ordering::SeqCst);
                let next = prev & !Self::BIT_SCREEN_ASLEEP;
                if prev != 0 && next == 0 {
                    Some(DeviceLifecycleEvent::ResumeStorage)
                } else {
                    None
                }
            }
            LipcSignal::UsbMounted => {
                let prev = self
                    .bits
                    .fetch_and(!Self::BIT_USB_UNMOUNTED, Ordering::SeqCst);
                let next = prev & !Self::BIT_USB_UNMOUNTED;
                if prev != 0 && next == 0 {
                    Some(DeviceLifecycleEvent::ResumeStorage)
                } else {
                    None
                }
            }
        }
    }
}

/// Deduplicate repeated LIPC lifecycle events before logging or waking the GTK loop.
/// Prevents nocturnal Kindle RTC `suspending "mem"` wakeups from rewriting `kanki.log`
/// to eMMC flash when storage is already suspended.
pub fn should_dispatch_lifecycle_event(
    currently_suspended: bool,
    ev: DeviceLifecycleEvent,
) -> bool {
    match ev {
        DeviceLifecycleEvent::SuspendStorage => !currently_suspended,
        DeviceLifecycleEvent::ResumeStorage => currently_suspended,
    }
}

/// Lightweight metadata fingerprint of `collection.anki2` captured right after closing
/// SQLite on suspend so wake can skip redundant WebKit/MathJax re-rendering when unchanged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CollectionFileStamp {
    pub len: u64,
    pub modified: Option<SystemTime>,
}

impl CollectionFileStamp {
    pub fn from_path(path: &Path) -> Option<Self> {
        let meta = std::fs::metadata(path).ok()?;
        Some(Self {
            len: meta.len(),
            modified: meta.modified().ok(),
        })
    }
}

// ============================================================================
// 5. ES5-Safe Host->WebView JSON Escaper (WebKitGTK 1.0 / 2012 JavaScriptCore)
// ============================================================================
/// Escape serialized JSON so it is valid inside an ES5 JavaScript expression
/// (ES5 rejects literal U+2028/U+2029 inside string literals), contains no raw
/// NUL bytes, and never emits `</` that could break embedded script boundaries.
pub fn js_safe_json(raw: &str) -> String {
    if !raw.contains(['\u{2028}', '\u{2029}', '\0']) && !raw.contains("</") {
        return raw.to_string();
    }
    let mut out = String::with_capacity(raw.len() + 16);
    let mut prev_lt = false;
    for ch in raw.chars() {
        if prev_lt && ch == '/' {
            out.push_str("\\/");
            prev_lt = false;
            continue;
        }
        prev_lt = ch == '<';
        match ch {
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            '\0' => out.push_str("\\u0000"),
            _ => out.push(ch),
        }
    }
    out
}

// ============================================================================
// 6. E-Ink Post-Transition Tap Debouncer & Primary-Button Event Filter
// ============================================================================
pub const GDK_EVENT_BUTTON_PRESS: i32 = 4;
pub const PRIMARY_MOUSE_BUTTON: u32 = 1;
pub const TRANSITION_DEBOUNCE_MS: u64 = 300;

/// Accept only single primary-button press events (`GDK_BUTTON_PRESS == 4`,
/// `button == 1`), ignoring synthetic `GDK_2BUTTON_PRESS`/`GDK_3BUTTON_PRESS`
/// and non-primary buttons.
pub fn is_primary_button_press(event_type: i32, button: u32) -> bool {
    event_type == GDK_EVENT_BUTTON_PRESS && button == PRIMARY_MOUSE_BUTTON
}

/// Accept only primary-button release events (`button == 1`).
pub fn is_primary_button_release(button: u32) -> bool {
    button == PRIMARY_MOUSE_BUTTON
}

/// Monotonic cooldown guard that rejects bounced E-Ink double-taps immediately
/// after major UI state transitions (`FlipCard`, `Rate`, `SelectDeck`,
/// `BackToDecks`, `Sync`).
#[derive(Debug, Clone)]
pub struct TapDebouncer {
    cooldown: Duration,
    blocked_until: Option<Instant>,
}

impl Default for TapDebouncer {
    fn default() -> Self {
        Self::new(TRANSITION_DEBOUNCE_MS)
    }
}

impl TapDebouncer {
    pub fn new(cooldown_ms: u64) -> Self {
        Self {
            cooldown: Duration::from_millis(cooldown_ms),
            blocked_until: None,
        }
    }

    pub fn record_transition_at(&mut self, now: Instant) {
        self.blocked_until = Some(now + self.cooldown);
    }

    pub fn record_transition(&mut self) {
        self.record_transition_at(Instant::now());
    }

    pub fn allow_at(&self, now: Instant) -> bool {
        match self.blocked_until {
            Some(until) => now >= until,
            None => true,
        }
    }

    pub fn allow(&self) -> bool {
        self.allow_at(Instant::now())
    }
}

// ============================================================================
// 7. Sync Endpoint Fallback Tracker & Re-Entrant Modal Dialog Guard
// ============================================================================
pub const ENDPOINT_FALLBACK_ERROR_THRESHOLD: u32 = 2;

/// Tracks consecutive sync failures against a cached redirected shard endpoint and
/// triggers automatic fallback to `sync_server` / default AnkiWeb after repeated errors.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct EndpointFallbackTracker {
    consecutive_errors: u32,
}

impl EndpointFallbackTracker {
    pub fn record_success(&mut self) {
        self.consecutive_errors = 0;
    }

    /// Record a sync failure. Returns `true` when `has_cached_endpoint` is true and
    /// consecutive errors reached the fallback threshold (resetting counter on trigger).
    pub fn record_error(&mut self, has_cached_endpoint: bool) -> bool {
        if !has_cached_endpoint {
            self.consecutive_errors = 0;
            return false;
        }
        self.consecutive_errors = self.consecutive_errors.saturating_add(1);
        if self.consecutive_errors >= ENDPOINT_FALLBACK_ERROR_THRESHOLD {
            self.consecutive_errors = 0;
            true
        } else {
            false
        }
    }
}

/// RAII re-entrancy guard ensuring nested modal calls cannot clobber an active dialog.
pub struct ModalGuard {
    flag: &'static AtomicBool,
}

impl ModalGuard {
    pub fn try_enter(flag: &'static AtomicBool) -> Option<Self> {
        if flag
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
        {
            Some(Self { flag })
        } else {
            None
        }
    }
}

impl Drop for ModalGuard {
    fn drop(&mut self) {
        self.flag.store(false, Ordering::SeqCst);
    }
}

// ============================================================================
// 8. Configurable N-Card Auto-GC16 Anti-Ghosting Refresh Counter
// ============================================================================
/// Tracks reviewed cards since the last full GC16 anti-ghosting refresh.
/// `interval == 0` disables automatic refreshes (manual-only mode).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct AutoRefreshCounter {
    cards_since_refresh: u32,
}

impl AutoRefreshCounter {
    pub fn reset(&mut self) {
        self.cards_since_refresh = 0;
    }

    pub fn count(&self) -> u32 {
        self.cards_since_refresh
    }

    /// Record one reviewed card. Returns `true` when `interval > 0` and
    /// `cards_since_refresh` reaches `interval` (resetting the counter).
    pub fn record_card_reviewed(&mut self, interval: u32) -> bool {
        if interval == 0 {
            return false;
        }
        self.cards_since_refresh = self.cards_since_refresh.saturating_add(1);
        if self.cards_since_refresh >= interval {
            self.cards_since_refresh = 0;
            true
        } else {
            false
        }
    }
}

// ============================================================================
// 9. Safe Layout & Overflow Guards (Review Counter, Deep Subdecks, Modal Sheet)
// ============================================================================
pub const MAX_DECK_INDENT_DEPTH: usize = 6;
pub const DECK_INDENT_STEP_PX: f64 = 34.0;
pub const DECK_COUNT_COL_W: f64 = 92.0;
pub const DECK_COUNT_COL_STEP: f64 = 96.0;
pub const DECK_COUNTS_TOTAL_W: f64 = 296.0;

pub const CHOICE_DIALOG_W: f64 = 760.0;
pub const CHOICE_DIALOG_PAD_X: f64 = 36.0;
pub const CHOICE_DIALOG_PAD_Y: f64 = 30.0;
pub const CHOICE_DIALOG_BTN_H: f64 = 78.0;
pub const CHOICE_DIALOG_BTN_GAP: f64 = 14.0;
pub const CHOICE_DIALOG_MAX_H_MARGIN: f64 = 120.0;

/// Compute safe horizontal start X for the Review top-bar 3-queue counter without
/// ever panicking in `f64::clamp` when 5/6-digit queue counts exceed `right_limit - min_x`.
pub fn compute_review_counter_start_x(
    screen_w: f64,
    total_w: f64,
    min_x: f64,
    right_limit: f64,
) -> f64 {
    let max_x = (right_limit - total_w).max(min_x);
    let ideal = (screen_w - total_w) / 2.0;
    ideal.clamp(min_x, max_x)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DeckRowLayout {
    pub clamped_depth: usize,
    pub indent_px: f64,
    pub chevron_x: f64,
    pub text_x: f64,
    pub name_w: f64,
    pub count_xs: [f64; 3],
    pub count_col_w: f64,
}

/// Compute non-overlapping horizontal geometry for a Deck Browser row.
/// Clamps nesting depth (`depth.min(6)`) and widens count columns to fit 5-digit numbers.
pub fn compute_deck_row_layout(
    col_x: f64,
    col_w: f64,
    depth: usize,
    has_children: bool,
) -> DeckRowLayout {
    let clamped_depth = depth.min(MAX_DECK_INDENT_DEPTH);
    let indent_px = (clamped_depth as f64) * DECK_INDENT_STEP_PX;
    let chevron_x = col_x + 12.0 + indent_px;
    let text_x = if has_children {
        chevron_x + 38.0
    } else {
        chevron_x
    };
    let counts_left = col_x + col_w - DECK_COUNTS_TOTAL_W;
    let name_w = (counts_left - 12.0 - text_x).max(160.0);
    let c0 = counts_left + 8.0;
    let count_xs = [c0, c0 + DECK_COUNT_COL_STEP, c0 + 2.0 * DECK_COUNT_COL_STEP];
    DeckRowLayout {
        clamped_depth,
        indent_px,
        chevron_x,
        text_x,
        name_w,
        count_xs,
        count_col_w: DECK_COUNT_COL_W,
    }
}

pub fn estimate_wrapped_lines(text: &str, max_w: f64, font_px: f64) -> usize {
    if text.trim().is_empty() {
        return 0;
    }
    let chars_per_line = (max_w / font_px).max(8.0);
    let mut lines: usize = 0;
    for para in text.split('\n') {
        let units: f64 = para
            .chars()
            .map(|c| if c.is_ascii() { 0.58 } else { 1.05 })
            .sum();
        let n = (units / chars_per_line).ceil() as usize;
        lines += n.max(1);
    }
    lines.max(1)
}

/// Truncate `text` cleanly on UTF-8 char boundaries so estimated wrapped height fits
/// within `max_lines`, appending `"..."` if truncated.
pub fn truncate_wrapped_message(text: &str, max_w: f64, font_px: f64, max_lines: usize) -> String {
    if max_lines == 0 || text.trim().is_empty() {
        return String::new();
    }
    if estimate_wrapped_lines(text, max_w, font_px) <= max_lines {
        return text.to_string();
    }
    let chars_per_line = (max_w / font_px).max(8.0);
    let mut out = String::new();
    let mut used_lines: usize = 1;
    let mut cur_units: f64 = 0.0;
    let ellipsis_reserve = 2.5;

    for ch in text.chars() {
        if ch == '\n' {
            if used_lines >= max_lines {
                break;
            }
            out.push('\n');
            used_lines += 1;
            cur_units = 0.0;
            continue;
        }
        let u = if ch.is_ascii() { 0.58 } else { 1.05 };
        let limit = if used_lines == max_lines {
            (chars_per_line - ellipsis_reserve).max(4.0)
        } else {
            chars_per_line
        };
        if cur_units + u > limit {
            if used_lines >= max_lines {
                break;
            }
            used_lines += 1;
            cur_units = u;
            out.push(ch);
        } else {
            cur_units += u;
            out.push(ch);
        }
    }
    let trimmed = out.trim_end().to_string();
    format!("{}...", trimmed)
}

#[derive(Debug, Clone, PartialEq)]
pub struct ChoiceDialogLayout {
    pub dialog_h: f64,
    pub max_msg_h: f64,
    pub display_message: String,
    pub btn_h: f64,
    pub btn_gap: f64,
    pub buttons_top_y: f64,
    pub buttons_bottom_y: f64,
}

/// Plan a bounded modal dialog layout that guarantees all action buttons (including Cancel)
/// stay strictly inside `screen_h - 120` regardless of server message length or button count.
pub fn plan_choice_dialog_layout(
    title: &str,
    message: &str,
    button_count: usize,
    screen_h: f64,
) -> ChoiceDialogLayout {
    let max_dialog_h = (screen_h - CHOICE_DIALOG_MAX_H_MARGIN).max(320.0);
    let inner_w = CHOICE_DIALOG_W - 2.0 * CHOICE_DIALOG_PAD_X;
    let title_lines = estimate_wrapped_lines(title, inner_w, 32.0).clamp(1, 3);
    let title_h = (title_lines as f64) * 44.0;

    let mut btn_h = CHOICE_DIALOG_BTN_H;
    let mut btn_gap = CHOICE_DIALOG_BTN_GAP;
    let calc_btns_h = |count: usize, h: f64, gap: f64| -> f64 {
        if count == 0 {
            0.0
        } else {
            (count as f64) * h + ((count - 1) as f64) * gap
        }
    };
    let chrome_no_msg = CHOICE_DIALOG_PAD_Y + title_h + 10.0 + 18.0 + 20.0 + 26.0;
    let mut buttons_total_h = calc_btns_h(button_count, btn_h, btn_gap);
    if button_count > 0 && chrome_no_msg + buttons_total_h > max_dialog_h {
        btn_gap = 10.0;
        let avail_for_btns = (max_dialog_h - chrome_no_msg - ((button_count - 1) as f64) * btn_gap)
            .max(48.0 * (button_count as f64));
        btn_h = (avail_for_btns / (button_count as f64)).clamp(48.0, CHOICE_DIALOG_BTN_H);
        buttons_total_h = calc_btns_h(button_count, btn_h, btn_gap);
    }

    let avail_msg_h = (max_dialog_h - chrome_no_msg - buttons_total_h).max(0.0);
    let max_msg_lines = (avail_msg_h / 38.0).floor() as usize;
    let display_message = truncate_wrapped_message(message, inner_w, 25.0, max_msg_lines);
    let used_msg_lines = if display_message.trim().is_empty() {
        0
    } else {
        estimate_wrapped_lines(&display_message, inner_w, 25.0).min(max_msg_lines.max(1))
    };
    let msg_h = ((used_msg_lines as f64) * 38.0).min(avail_msg_h);

    let dialog_h = (chrome_no_msg + msg_h + buttons_total_h).min(max_dialog_h);
    let buttons_bottom_y = (dialog_h - 26.0).max(0.0);
    let buttons_top_y = (buttons_bottom_y - buttons_total_h).max(CHOICE_DIALOG_PAD_Y + title_h);

    ChoiceDialogLayout {
        dialog_h,
        max_msg_h: avail_msg_h,
        display_message,
        btn_h,
        btn_gap,
        buttons_top_y,
        buttons_bottom_y,
    }
}

// ============================================================================
// 10. Kindle OSK Invocation & Focus-Out Debounce Helpers
// ============================================================================
pub const OSK_FOCUS_OUT_DEBOUNCE_MS: u32 = 80;

/// Format the `com.lab126.keyboard open` LIPC payload with flag `0` (plain X11 input,
/// disabling `COMPOSITION_ENABLED` (`1`) so Kindle `kb` never attempts D-Bus composition
/// callbacks to an unregistered service name and never spams `ServiceUnknown` in syslog).
pub fn format_kindle_keyboard_open_arg(app_id: &str) -> String {
    let clean = app_id.trim();
    format!("{}:abc:0", clean)
}

// ============================================================================
// 11. FIFO Host->WebView Command Queue & Single-Page WebView Tap Passthrough
// ============================================================================
pub const MAX_PENDING_CARD_SCRIPTS: usize = 64;

/// FIFO queue holding Host->WebView JS commands until `CARD_READY` arrives and
/// drained asynchronously via `g_idle_add` (avoiding dropped commands or re-entrancy).
#[derive(Debug, Default, Clone)]
pub struct CardScriptQueue {
    queue: VecDeque<String>,
}

impl CardScriptQueue {
    pub fn enqueue(&mut self, script: String) {
        if self.queue.len() >= MAX_PENDING_CARD_SCRIPTS {
            self.queue.pop_front();
        }
        self.queue.push_back(script);
    }

    pub fn pop_front(&mut self) -> Option<String> {
        self.queue.pop_front()
    }

    pub fn drain_all(&mut self) -> Vec<String> {
        self.queue.drain(..).collect()
    }

    pub fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }

    pub fn len(&self) -> usize {
        self.queue.len()
    }
}

/// Only intercept WebView pointer events for discrete swipe/tap pagination when a
/// card actually spans multiple screens (`page_total > 1`). Single-page cards pass
/// taps through unmodified so `<details>`, `[hint:]`, and interactive elements work.
pub fn should_intercept_webview_paging(page_total: u32) -> bool {
    page_total > 1
}

// ============================================================================
// 12. Debounced Config Persistence (500ms Flash-Wear Reduction)
// ============================================================================
pub const CONFIG_SAVE_DEBOUNCE_MS: u32 = 500;

/// Coalesces rapid `A+`/`A-` (or timer stepper) config changes into a single
/// `config.ini` write after 500ms idle or on explicit flush (Settings exit / sleep / shutdown).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct DebouncedConfigSaver {
    dirty: bool,
}

impl DebouncedConfigSaver {
    pub fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    pub fn clear_dirty(&mut self) {
        self.dirty = false;
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    pub fn flush_with<E, F: FnOnce() -> Result<(), E>>(
        &mut self,
        save_fn: F,
    ) -> Option<Result<(), E>> {
        if !self.dirty {
            return None;
        }
        self.dirty = false;
        Some(save_fn())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_deck(id: i64, full: &str, depth: usize, has_children: bool) -> DeckItem {
        let name = full.rsplit("::").next().unwrap_or(full).to_string();
        DeckItem {
            id,
            name,
            full_name: full.to_string(),
            depth,
            has_children,
            new_count: 1,
            learn_count: 0,
            review_count: 2,
            due_count: 3,
        }
    }

    #[test]
    fn focus_timer_ticks_20s_to_empty_expired_ring_and_hides_on_flip() {
        let mut t = FocusTimerState::start_card_front();
        assert_eq!(t.remaining_fraction(), Some(1.0));
        for step in 0..19 {
            assert!(t.tick(), "step {} should keep ticking", step);
        }
        assert_eq!(
            t,
            FocusTimerState::Running {
                remaining: 1,
                total: 20
            }
        );
        assert!(
            !t.tick(),
            "20th tick transitions to Expired and stops timer"
        );
        assert_eq!(t, FocusTimerState::Expired);
        assert_eq!(t.remaining_fraction(), Some(0.0));
        t = FocusTimerState::hide();
        assert_eq!(t.remaining_fraction(), None);
    }

    #[test]
    fn focus_timer_disabled_at_zero_stays_hidden_with_zero_wakeups() {
        let mut t = FocusTimerState::start_with_duration(0);
        assert_eq!(t, FocusTimerState::Hidden);
        assert!(!t.is_active());
        assert!(!t.is_paused());
        assert_eq!(t.remaining_fraction(), None);
        assert!(!t.tick());
        assert!(!t.pause());
        assert!(!t.resume());
    }

    #[test]
    fn focus_timer_pause_and_resume_preserves_exact_remaining_seconds() {
        let mut t = FocusTimerState::start_with_duration(20);
        for _ in 0..7 {
            assert!(t.tick());
        }
        assert_eq!(
            t,
            FocusTimerState::Running {
                remaining: 13,
                total: 20
            }
        );

        assert!(t.pause(), "pause should transition Running -> Paused");
        assert!(t.is_paused());
        assert!(!t.is_active());
        assert_eq!(
            t,
            FocusTimerState::Paused {
                remaining: 13,
                total: 20
            }
        );
        assert_eq!(t.remaining_fraction(), Some(13.0 / 20.0));

        // Ticking while paused must not decrement remaining seconds
        assert!(!t.tick());
        assert_eq!(
            t,
            FocusTimerState::Paused {
                remaining: 13,
                total: 20
            }
        );

        assert!(
            t.resume(),
            "resume should restore Running with exact remaining seconds"
        );
        assert_eq!(
            t,
            FocusTimerState::Running {
                remaining: 13,
                total: 20
            }
        );
        for _ in 0..12 {
            assert!(t.tick());
        }
        assert_eq!(
            t,
            FocusTimerState::Running {
                remaining: 1,
                total: 20
            }
        );
        assert!(!t.tick(), "final tick transitions cleanly to Expired");
        assert_eq!(t, FocusTimerState::Expired);
        assert!(!t.pause());
        assert!(!t.resume());
    }

    #[test]
    fn deck_browser_auto_expands_all_subdecks_by_default_and_paginates() {
        let mut st = DeckBrowserState::new();
        let mut items = vec![
            mk_deck(1, "STEM", 0, true),
            mk_deck(2, "STEM::Math", 1, false),
            mk_deck(3, "STEM::Physics", 1, false),
        ];
        for i in 4..=14 {
            items.push(mk_deck(i, &format!("Deck{}", i), 0, false));
        }
        st.set_data(items, 36, "today".into());
        // Auto-expanded by default: all 14 rows visible -> 2 pages
        assert_eq!(st.visible_decks().len(), 14);
        assert_eq!(st.total_pages(), 2);
        assert_eq!(st.current_page_slice().len(), 10);
        assert!(st.next_page());
        assert_eq!(st.current_page_slice().len(), 4);

        // Optional manual collapse hides children cleanly
        st.toggle_collapse("STEM");
        assert_eq!(st.visible_decks().len(), 12);
    }

    #[test]
    fn gesture_classifier_supports_swipe_and_safe_tap_zones() {
        assert_eq!(
            classify_card_gesture(500.0, 800.0, 505.0, 700.0, 1200.0),
            CardGesture::PageNext
        );
        assert_eq!(
            classify_card_gesture(500.0, 400.0, 500.0, 520.0, 1200.0),
            CardGesture::PagePrev
        );
        assert_eq!(
            classify_card_gesture(500.0, 1000.0, 502.0, 1004.0, 1200.0),
            CardGesture::PageNext
        );
        assert_eq!(
            classify_card_gesture(500.0, 200.0, 503.0, 202.0, 1200.0),
            CardGesture::PagePrev
        );
        // Middle 30% tap is a safe no-op
        assert_eq!(
            classify_card_gesture(500.0, 600.0, 501.0, 601.0, 1200.0),
            CardGesture::None
        );
    }

    #[test]
    fn lipc_lifecycle_parser_classifies_sleep_and_usb_events() {
        assert_eq!(
            parse_lipc_lifecycle_event("goingToScreenSaver"),
            Some(DeviceLifecycleEvent::SuspendStorage)
        );
        assert_eq!(
            parse_lipc_lifecycle_event("com.lab126.powerd suspending 0"),
            Some(DeviceLifecycleEvent::SuspendStorage)
        );
        assert_eq!(
            parse_lipc_lifecycle_event("com.lab126.volumd:userstoreUnmounting"),
            Some(DeviceLifecycleEvent::SuspendStorage)
        );
        assert_eq!(
            parse_lipc_lifecycle_event("outOfScreenSaver"),
            Some(DeviceLifecycleEvent::ResumeStorage)
        );
        assert_eq!(
            parse_lipc_lifecycle_event("com.lab126.volumd userstoreMounted"),
            Some(DeviceLifecycleEvent::ResumeStorage)
        );
        assert_eq!(parse_lipc_lifecycle_event("batteryLevelChanged 85"), None);
        assert_eq!(parse_lipc_lifecycle_event("   "), None);
    }

    #[test]
    fn hardware_suspend_mask_tracks_orthogonal_screen_and_usb_states() {
        let mask = HardwareSuspendMask::new();
        assert!(!mask.is_suspended());

        // 1. Nocturnal repeated suspending "mem" while asleep produces 0 duplicate transitions
        assert_eq!(
            mask.apply(LipcSignal::ScreenSleep),
            Some(DeviceLifecycleEvent::SuspendStorage)
        );
        assert!(mask.is_suspended());
        assert_eq!(mask.apply(LipcSignal::ScreenSleep), None);
        assert_eq!(mask.apply(LipcSignal::ScreenSleep), None);

        // 2. USB plug & unplug while screen is still locked must NOT prematurely resume storage
        assert_eq!(mask.apply(LipcSignal::UsbUnmounting), None);
        assert_eq!(mask.apply(LipcSignal::UsbMounted), None);
        assert!(mask.is_suspended());

        // Unlocking screen after USB was already mounted resumes exactly once
        assert_eq!(
            mask.apply(LipcSignal::ScreenWake),
            Some(DeviceLifecycleEvent::ResumeStorage)
        );
        assert!(!mask.is_suspended());
        assert_eq!(mask.apply(LipcSignal::ScreenWake), None);

        // 3. Reverse order: USB unmount -> screen sleep -> screen wake (USB still attached!) -> USB mount
        assert_eq!(
            mask.apply(LipcSignal::UsbUnmounting),
            Some(DeviceLifecycleEvent::SuspendStorage)
        );
        assert_eq!(mask.apply(LipcSignal::ScreenSleep), None);
        assert_eq!(
            mask.apply(LipcSignal::ScreenWake),
            None,
            "must stay suspended while USB userstore is still unmounted"
        );
        assert!(mask.is_suspended());
        assert_eq!(
            mask.apply(LipcSignal::UsbMounted),
            Some(DeviceLifecycleEvent::ResumeStorage)
        );
        assert!(!mask.is_suspended());
    }

    #[test]
    fn lifecycle_dedup_suppresses_repeated_suspending_mem_while_asleep() {
        assert!(should_dispatch_lifecycle_event(
            false,
            DeviceLifecycleEvent::SuspendStorage
        ));
        assert!(!should_dispatch_lifecycle_event(
            true,
            DeviceLifecycleEvent::SuspendStorage
        ));
        assert!(should_dispatch_lifecycle_event(
            true,
            DeviceLifecycleEvent::ResumeStorage
        ));
        assert!(!should_dispatch_lifecycle_event(
            false,
            DeviceLifecycleEvent::ResumeStorage
        ));
    }

    #[test]
    fn collection_file_stamp_tracks_unchanged_and_modified_files() {
        let path = std::env::temp_dir().join(format!("kanki_stamp_{}.bin", std::process::id()));
        std::fs::write(&path, b"initial").expect("write temp stamp file");
        let s1 = CollectionFileStamp::from_path(&path).expect("stamp 1");
        let s2 = CollectionFileStamp::from_path(&path).expect("stamp 2");
        assert_eq!(s1, s2);

        std::fs::write(&path, b"modified-longer").expect("modify temp stamp file");
        let s3 = CollectionFileStamp::from_path(&path).expect("stamp 3");
        assert_ne!(s1, s3);

        let _ = std::fs::remove_file(&path);
        assert_eq!(CollectionFileStamp::from_path(&path), None);
    }

    #[test]
    fn js_safe_json_escapes_es5_line_separators_and_script_close_tags() {
        let html = "Line1\u{2028}Line2\u{2029}<b></script></b>";
        let css = ".card { content: \"\u{2028}\"; }";
        let raw = serde_json::json!({
            "question_html": html,
            "css": css
        })
        .to_string();
        assert!(raw.contains('\u{2028}') && raw.contains('\u{2029}'));

        let safe = js_safe_json(&raw);
        assert!(!safe.contains('\u{2028}'));
        assert!(!safe.contains('\u{2029}'));
        assert!(!safe.contains('\0'));
        assert!(!safe.contains("</"));
        assert!(safe.contains("\\u2028"));
        assert!(safe.contains("\\u2029"));
        assert!(safe.contains("<\\/script>"));

        let parsed: serde_json::Value =
            serde_json::from_str(&safe).expect("escaped JSON must remain valid RFC 8259 JSON");
        assert_eq!(parsed["question_html"].as_str(), Some(html));
        assert_eq!(parsed["css"].as_str(), Some(css));
    }

    #[test]
    fn primary_button_filter_rejects_double_press_and_non_primary_buttons() {
        assert!(is_primary_button_press(GDK_EVENT_BUTTON_PRESS, 1));
        assert!(!is_primary_button_press(5, 1)); // GDK_2BUTTON_PRESS
        assert!(!is_primary_button_press(6, 1)); // GDK_3BUTTON_PRESS
        assert!(!is_primary_button_press(GDK_EVENT_BUTTON_PRESS, 2)); // middle click
        assert!(!is_primary_button_press(GDK_EVENT_BUTTON_PRESS, 3)); // right click
        assert!(is_primary_button_release(1));
        assert!(!is_primary_button_release(3));
    }

    #[test]
    fn tap_debouncer_blocks_rapid_taps_and_allows_after_300ms() {
        let mut debouncer = TapDebouncer::default();
        let t0 = Instant::now();
        assert!(debouncer.allow_at(t0), "initial tap must be allowed");

        debouncer.record_transition_at(t0);
        assert!(
            !debouncer.allow_at(t0),
            "0ms after flip/rate must be blocked"
        );
        assert!(
            !debouncer.allow_at(t0 + Duration::from_millis(150)),
            "150ms double-tap must be blocked"
        );
        assert!(
            !debouncer.allow_at(t0 + Duration::from_millis(299)),
            "299ms double-tap must still be blocked"
        );
        assert!(
            debouncer.allow_at(t0 + Duration::from_millis(300)),
            "300ms normal tap must pass immediately"
        );
        assert!(
            debouncer.allow_at(t0 + Duration::from_millis(500)),
            "500ms normal tap must pass"
        );
    }

    #[test]
    fn endpoint_fallback_tracker_triggers_on_repeated_cached_errors_and_resets() {
        let mut tracker = EndpointFallbackTracker::default();
        assert!(!tracker.record_error(false));
        assert!(!tracker.record_error(false));

        assert!(
            !tracker.record_error(true),
            "first error should not immediately reset"
        );
        tracker.record_success();
        assert!(
            !tracker.record_error(true),
            "success resets consecutive error counter"
        );
        assert!(
            tracker.record_error(true),
            "second consecutive error against cached shard must trigger fallback"
        );
        assert!(
            !tracker.record_error(true),
            "counter resets cleanly after triggering fallback"
        );
    }

    #[test]
    fn modal_guard_blocks_nested_entry_and_releases_on_drop() {
        static TEST_MODAL: AtomicBool = AtomicBool::new(false);
        {
            let _outer =
                ModalGuard::try_enter(&TEST_MODAL).expect("outer modal guard must succeed");
            assert!(
                ModalGuard::try_enter(&TEST_MODAL).is_none(),
                "nested modal entry must be rejected without clobbering active dialog"
            );
        }
        assert!(
            ModalGuard::try_enter(&TEST_MODAL).is_some(),
            "modal guard must allow re-entry after outer dialog drops"
        );
    }

    #[test]
    fn auto_refresh_counter_triggers_every_n_cards_and_respects_manual_only_and_reset() {
        let mut counter = AutoRefreshCounter::default();

        // interval == 0 -> manual-only mode, never triggers
        for _ in 0..50 {
            assert!(!counter.record_card_reviewed(0));
        }
        assert_eq!(counter.count(), 0);

        // Default 20-card cadence triggers strictly on cards 20 and 40
        let mut fired_at = Vec::new();
        for card_num in 1..=45 {
            if counter.record_card_reviewed(20) {
                fired_at.push(card_num);
            }
        }
        assert_eq!(fired_at, vec![20, 40]);
        assert_eq!(counter.count(), 5);

        // Explicit full refresh resets cadence cleanly
        counter.reset();
        assert_eq!(counter.count(), 0);
        for _ in 0..19 {
            assert!(!counter.record_card_reviewed(20));
        }
        assert!(counter.record_card_reviewed(20));

        // interval == 1 fires on every reviewed card
        assert!(counter.record_card_reviewed(1));
        assert!(counter.record_card_reviewed(1));
    }

    #[test]
    fn review_counter_start_x_never_panics_for_six_digit_counts() {
        // Normal counter width centers cleanly on 1072px screen
        let normal = compute_review_counter_start_x(1072.0, 120.0, 310.0, 674.0);
        assert_eq!(normal, 476.0);

        // Huge 6-digit queue counts (total_w > right_limit - min_x) must clamp safely, never panic
        let huge = compute_review_counter_start_x(1072.0, 480.0, 310.0, 674.0);
        assert_eq!(huge, 310.0);

        let extreme = compute_review_counter_start_x(1072.0, 1500.0, 310.0, 674.0);
        assert_eq!(extreme, 310.0);
    }

    #[test]
    fn deck_row_layout_clamps_deep_nesting_and_fits_five_digit_counts() {
        let deep = compute_deck_row_layout(56.0, 960.0, 20, true);
        assert_eq!(deep.clamped_depth, MAX_DECK_INDENT_DEPTH);
        assert_eq!(
            deep.indent_px,
            (MAX_DECK_INDENT_DEPTH as f64) * DECK_INDENT_STEP_PX
        );
        assert!(
            deep.name_w >= 160.0,
            "deep subdeck name must keep readable width"
        );
        assert!(
            deep.text_x + deep.name_w < deep.count_xs[0],
            "deck name must never overlap 5-digit count columns"
        );
        assert!(
            deep.count_col_w >= 90.0,
            "count columns must be wide enough for 5-digit monospace counts"
        );
        assert!(
            deep.count_xs[2] + deep.count_col_w <= 56.0 + 960.0,
            "rightmost count column must stay within deck column bounds"
        );
    }

    #[test]
    fn choice_dialog_layout_bounds_long_server_message_within_screen() {
        let long_msg = "AnkiWeb server error detail: ".repeat(40); // > 1,100 chars
        assert!(long_msg.len() > 1000);
        let layout = plan_choice_dialog_layout("Full Sync Required", &long_msg, 3, 1448.0);
        assert!(
            layout.dialog_h <= 1448.0 - 120.0,
            "dialog height {} must stay <= SCREEN_H - 120",
            layout.dialog_h
        );
        assert!(
            layout.buttons_bottom_y <= layout.dialog_h,
            "all buttons including Cancel must stay inside dialog bounds"
        );
        assert!(
            layout.buttons_top_y >= 0.0 && layout.buttons_bottom_y > layout.buttons_top_y,
            "button stack must have positive visible region"
        );
        assert!(
            layout.display_message.ends_with("..."),
            "oversized server message must truncate cleanly with ellipsis"
        );

        // Many buttons (e.g., 10 options) also stay within SCREEN_H - 120
        let crowded = plan_choice_dialog_layout("Menu", "Pick:", 10, 1448.0);
        assert!(crowded.dialog_h <= 1448.0 - 120.0);
        assert!(crowded.buttons_bottom_y <= crowded.dialog_h);
    }

    #[test]
    fn kindle_keyboard_open_arg_disables_composition_callback_and_status_truncates_utf8() {
        let arg = format_kindle_keyboard_open_arg("com.kanki.app");
        assert_eq!(arg, "com.kanki.app:abc:0");
        assert!(
            !arg.ends_with(":1"),
            "COMPOSITION_ENABLED flag 1 causes kb ServiceUnknown"
        );
        assert_eq!(OSK_FOCUS_OUT_DEBOUNCE_MS, 80);

        let long_cjk = "连接同步服务器失败，请检查网络和自定义同步地址配置。".repeat(8);
        let bounded = truncate_wrapped_message(&long_cjk, 984.0, 24.0, 2);
        assert!(bounded.ends_with("..."));
        assert!(estimate_wrapped_lines(&bounded, 984.0, 24.0) <= 2);
    }

    #[test]
    fn card_script_queue_preserves_fifo_order_and_single_page_passes_taps_through() {
        let mut q = CardScriptQueue::default();
        assert!(q.is_empty());
        q.enqueue("CardEngine.renderImmediate({current:{card_id:1}});".to_string());
        q.enqueue("CardEngine.pageScroll(1);".to_string());
        assert_eq!(q.len(), 2);

        let drained = q.drain_all();
        assert_eq!(
            drained,
            vec![
                "CardEngine.renderImmediate({current:{card_id:1}});".to_string(),
                "CardEngine.pageScroll(1);".to_string(),
            ]
        );
        assert!(q.is_empty());

        // Single-page cards must pass WebView taps through; multi-page cards intercept paging
        assert!(!should_intercept_webview_paging(0));
        assert!(!should_intercept_webview_paging(1));
        assert!(should_intercept_webview_paging(2));
        assert!(should_intercept_webview_paging(5));
    }

    #[test]
    fn deck_browser_caches_visible_indices_across_reads_and_invalidates_on_collapse_or_reload() {
        let mut st = DeckBrowserState::new();
        let items = vec![
            mk_deck(1, "STEM", 0, true),
            mk_deck(2, "STEM::Math", 1, false),
            mk_deck(3, "STEM::Physics", 1, false),
            mk_deck(4, "Lang", 0, false),
        ];
        st.set_data(items.clone(), 12, "today".into());
        assert_eq!(st.visible_rebuilds, 1);
        assert_eq!(st.visible_count(), 4);

        // Repeated reads (draw/press/footer) must use cached indices without rebuilding
        for _ in 0..10 {
            assert_eq!(st.total_pages(), 1);
            assert_eq!(st.current_page_slice().len(), 4);
            assert_eq!(st.visible_decks().len(), 4);
        }
        assert_eq!(st.visible_rebuilds, 1);

        // Collapse invalidates and rebuilds cache cleanly
        st.toggle_collapse("STEM");
        assert_eq!(st.visible_rebuilds, 2);
        assert_eq!(st.visible_count(), 2);
        assert_eq!(st.current_page_slice().len(), 2);

        // Reload via set_data rebuilds cache preserving collapsed state
        st.set_data(items, 12, "today".into());
        assert_eq!(st.visible_rebuilds, 3);
        assert_eq!(st.visible_count(), 2);
    }

    #[test]
    fn debounced_config_saver_coalesces_five_rapid_font_taps_into_one_write() {
        let mut saver = DebouncedConfigSaver::default();
        let mut writes = 0usize;

        for _ in 0..5 {
            saver.mark_dirty();
        }
        assert!(saver.is_dirty());

        let first = saver.flush_with(|| -> Result<(), String> {
            writes += 1;
            Ok(())
        });
        assert!(matches!(first, Some(Ok(()))));
        assert_eq!(
            writes, 1,
            "5 rapid A+ taps must produce exactly 1 config.ini write"
        );
        assert!(!saver.is_dirty());

        let second = saver.flush_with(|| -> Result<(), String> {
            writes += 1;
            Ok(())
        });
        assert!(second.is_none(), "clean saver must not write again");
        assert_eq!(writes, 1);
    }

    #[test]
    fn choice_dialog_layout_handles_zero_buttons_empty_message_and_many_buttons() {
        let empty = plan_choice_dialog_layout("Notice", "", 0, 1448.0);
        assert!(empty.dialog_h <= 1448.0 - CHOICE_DIALOG_MAX_H_MARGIN);
        assert!(empty.display_message.is_empty());
        assert!(empty.buttons_top_y <= empty.buttons_bottom_y);

        let twelve = plan_choice_dialog_layout("Actions", &"Line\n".repeat(30), 12, 1448.0);
        assert!(twelve.dialog_h <= 1448.0 - CHOICE_DIALOG_MAX_H_MARGIN);
        assert!(twelve.btn_h >= 48.0 && twelve.btn_h <= CHOICE_DIALOG_BTN_H);
        assert!(twelve.buttons_bottom_y <= twelve.dialog_h);
        assert!(twelve.buttons_top_y >= CHOICE_DIALOG_PAD_Y);

        let compact = plan_choice_dialog_layout("Title", "Short body", 3, 400.0);
        assert!(compact.dialog_h <= 320.0);
        assert!(compact.buttons_bottom_y <= compact.dialog_h);
    }

    #[test]
    fn debounced_config_saver_and_tap_debouncer_handle_clear_error_and_rearm() {
        let mut saver = DebouncedConfigSaver::default();
        assert_eq!(CONFIG_SAVE_DEBOUNCE_MS, 500);
        saver.mark_dirty();
        saver.clear_dirty();
        assert!(!saver.is_dirty());
        assert!(saver
            .flush_with(|| -> Result<(), &str> { Ok(()) })
            .is_none());

        saver.mark_dirty();
        let err_res = saver.flush_with(|| -> Result<(), &str> { Err("disk full") });
        assert_eq!(err_res, Some(Err("disk full")));
        assert!(!saver.is_dirty(), "dirty flag clears after flush attempt");

        let mut debouncer = TapDebouncer::new(250);
        let t0 = Instant::now();
        debouncer.record_transition_at(t0);
        assert!(!debouncer.allow_at(t0 + Duration::from_millis(249)));
        assert!(debouncer.allow_at(t0 + Duration::from_millis(250)));

        // Re-arming extends cooldown relative to the latest transition timestamp
        debouncer.record_transition_at(t0 + Duration::from_millis(260));
        assert!(!debouncer.allow_at(t0 + Duration::from_millis(400)));
        assert!(debouncer.allow_at(t0 + Duration::from_millis(510)));
    }
}
