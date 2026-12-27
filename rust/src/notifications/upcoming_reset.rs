//! Upcoming-reset warnings for every provider that reports a reset time.
//!
//! [`due_lanes`] is the all-provider path: 24 h and 1 h before weekly and
//! monthly boundaries, 1 h before daily ones and 30 min before a session's.
//! The single weekly lane below it is the older Codex-only path, ported from upstream CodexBar's
//! `UpcomingResetNotifications` (steipete/CodexBar #4849).
//!
//! Two stages lead the weekly boundary: an early warning 24 hours out and a
//! last call 1 hour out. A stage fires only while the weekly quota still has
//! unused remainder; an exhausted window is silent. State is one entry per
//! hashed account owner, so accounts never share receipts and a changed
//! boundary re-arms every stage.
//!
//! The module decides and records only. It returns the stage due and the
//! state that records it; the caller commits the state once the toast was
//! actually shown, so a rejected toast stays retryable — our receipt model,
//! where upstream persists state before posting.

use std::collections::BTreeMap;
use std::path::PathBuf;

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};

use super::NotificationManager;
use super::limit_reset::{hashed_state_key, write_atomically};
use crate::core::{ProviderId, UpcomingResetWeekly, format_countdown_until};
use crate::locale::{self, LocaleKey};
use crate::secure_file;
use crate::settings::Settings;

/// The weekly window length this notifier watches (7 days).
const WEEKLY_WINDOW_MINUTES: u32 = 10_080;
const EARLY_WARNING_LEAD: Duration = Duration::hours(24);
const LAST_CALL_LEAD: Duration = Duration::hours(1);
const SESSION_LAST_CALL_LEAD: Duration = Duration::minutes(30);
/// Longest window treated as a session, as the limit-reset detector does.
const SESSION_MAX_MINUTES: u32 = 360;
const DAILY_MAX_MINUTES: u32 = 1_440;
/// Providers recompute `resets_at` on each fetch, so the same boundary can
/// move by seconds. Closer than this is one boundary.
const BOUNDARY_TOLERANCE: Duration = Duration::minutes(5);

const STORE_VERSION: u32 = 1;
const STORE_RELATIVE_PATH: &str = "notifications/upcoming-reset-state-v1.json";

/// Which reminder is due.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum UpcomingResetStage {
    /// 24 hours before the boundary.
    EarlyWarning,
    /// 1 hour before the boundary.
    LastCall,
    /// 30 minutes before a session boundary.
    SessionLastCall,
}

impl UpcomingResetStage {
    /// Lead time before the reset boundary at which this stage fires.
    fn lead(self) -> Duration {
        match self {
            Self::EarlyWarning => EARLY_WARNING_LEAD,
            Self::LastCall => LAST_CALL_LEAD,
            Self::SessionLastCall => SESSION_LAST_CALL_LEAD,
        }
    }

    /// Weekly and monthly stages in firing order, earliest first.
    const LONG: &'static [Self] = &[Self::EarlyWarning, Self::LastCall];
    const DAILY: &'static [Self] = &[Self::LastCall];
    const SESSION: &'static [Self] = &[Self::SessionLastCall];

    /// Stages for a window of `minutes`, earliest first. A window no longer
    /// than an hour gets none: it would warn almost all the time. A provider
    /// that reports a reset but no length gets the 1 h stage only.
    fn for_window(minutes: Option<u32>) -> &'static [Self] {
        match minutes {
            Some(0..=60) => &[],
            Some(61..=SESSION_MAX_MINUTES) => Self::SESSION,
            Some(minutes) if minutes > DAILY_MAX_MINUTES => Self::LONG,
            _ => Self::DAILY,
        }
    }
}

/// Fired stages for one reset boundary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpcomingResetState {
    pub resets_at: DateTime<Utc>,
    #[serde(default)]
    pub fired: Vec<UpcomingResetStage>,
}

/// Disk key for one owner's state: the same SHA-256 owner hash the limit
/// reset detector uses, so raw account identifiers never reach the file.
pub fn state_key(provider: ProviderId, account_key: &str) -> String {
    hashed_state_key(provider, account_key)
}

/// Deepest stage due at `now` for boundary `resets_at`, plus the state that
/// records it. `previous` only counts when it describes the same boundary —
/// a changed `resets_at` re-arms every stage. A boundary at or before `now`
/// never fires. When a stage fires, every stage at or before it (longer or
/// equal lead) is recorded as fired, so a late first refresh sends only the
/// closest reminder and never replays the earlier one.
pub fn crossed_stage(
    previous: Option<&UpcomingResetState>,
    resets_at: DateTime<Utc>,
    now: DateTime<Utc>,
) -> Option<(UpcomingResetStage, UpcomingResetState)> {
    crossed_stage_of(UpcomingResetStage::LONG, previous, resets_at, now)
}

fn same_boundary(a: DateTime<Utc>, b: DateTime<Utc>) -> bool {
    a.signed_duration_since(b).abs() <= BOUNDARY_TOLERANCE
}

/// [`crossed_stage`] over `stages`, which run earliest first.
fn crossed_stage_of(
    stages: &[UpcomingResetStage],
    previous: Option<&UpcomingResetState>,
    resets_at: DateTime<Utc>,
    now: DateTime<Utc>,
) -> Option<(UpcomingResetStage, UpcomingResetState)> {
    if resets_at <= now {
        return None;
    }
    let remaining = resets_at.signed_duration_since(now);
    let fired: &[UpcomingResetStage] = previous
        .filter(|state| same_boundary(state.resets_at, resets_at))
        .map(|state| state.fired.as_slice())
        .unwrap_or(&[]);
    // Deepest first: the 1 h stage wins when both leads have elapsed.
    for &stage in stages.iter().rev() {
        if remaining > stage.lead() || fired.contains(&stage) {
            continue;
        }
        let mut recorded = fired.to_vec();
        for &earlier in stages {
            if earlier.lead() >= stage.lead() && !recorded.contains(&earlier) {
                recorded.push(earlier);
            }
        }
        return Some((
            stage,
            UpcomingResetState {
                resets_at,
                fired: recorded,
            },
        ));
    }
    None
}

/// Stage due for `weekly` at `now`, or `None` for every silent case: no
/// weekly lane, a non-weekly window, a missing `resets_at`, exhausted or
/// non-finite quota, or a boundary already past.
pub fn decide_upcoming_reset(
    previous: Option<&UpcomingResetState>,
    weekly: Option<UpcomingResetWeekly>,
    now: DateTime<Utc>,
) -> Option<(UpcomingResetStage, UpcomingResetState)> {
    let weekly = weekly?;
    if weekly.window_minutes != Some(WEEKLY_WINDOW_MINUTES) {
        return None;
    }
    let resets_at = weekly.resets_at?;
    if !weekly.remaining_percent.is_finite() || weekly.remaining_percent <= 0.0 {
        return None;
    }
    crossed_stage(previous, resets_at, now)
}

/// One quota window of a provider, as the all-provider reminder reads it.
#[derive(Debug, Clone, PartialEq)]
pub struct UpcomingResetLane {
    /// Stable id of the window within its provider, part of the receipt key.
    pub id: String,
    /// Window name for the title; `session` and `weekly` are localized.
    pub label: String,
    /// A model-scoped or other side window. It only speaks for a boundary that
    /// no main window shares.
    pub extra: bool,
    pub window_minutes: Option<u32>,
    pub resets_at: Option<DateTime<Utc>>,
    /// Percent still unused; `0` or non-finite is silent.
    pub remaining_percent: f64,
}

/// A reminder that is due, with the receipts to store once it was shown.
#[derive(Debug, PartialEq)]
pub struct DueReset {
    pub label: String,
    pub resets_at: DateTime<Utc>,
    pub remaining_percent: f64,
    pub receipts: Vec<(String, UpcomingResetState)>,
}

/// Receipt key of one window. The main weekly window keeps the plain owner key
/// the Codex-only path writes, so both desktop apps share its receipt.
fn lane_state_key(provider: ProviderId, account_key: &str, lane: &UpcomingResetLane) -> String {
    if !lane.extra && lane.label == "weekly" {
        state_key(provider, account_key)
    } else {
        state_key(provider, &format!("{account_key}|{}", lane.id))
    }
}

/// Reminders due now for one provider account. Windows that end together are
/// one reminder: Cursor's pools share a billing cycle and Claude's model limits
/// end with the weekly one, and nobody needs three toasts for that. The first
/// main window with unused quota speaks for the group, and every window in the
/// group is recorded so none of them repeats it.
pub fn due_lanes(
    provider: ProviderId,
    account_key: &str,
    lanes: &[UpcomingResetLane],
    store: &mut UpcomingResetStore,
    now: DateTime<Utc>,
) -> Vec<DueReset> {
    let mut groups: Vec<(
        DateTime<Utc>,
        &[UpcomingResetStage],
        Vec<&UpcomingResetLane>,
    )> = Vec::new();
    for lane in lanes {
        let stages = UpcomingResetStage::for_window(lane.window_minutes);
        let Some(resets_at) = lane.resets_at.filter(|_| !stages.is_empty()) else {
            continue;
        };
        match groups
            .iter_mut()
            .find(|(at, group, _)| *group == stages && same_boundary(*at, resets_at))
        {
            Some((_, _, members)) => members.push(lane),
            None => groups.push((resets_at, stages, vec![lane])),
        }
    }

    let mut due = Vec::new();
    for (_, stages, members) in groups {
        let has_main = members.iter().any(|lane| !lane.extra);
        let Some((lane, resets_at)) = members
            .iter()
            .filter(|lane| !(has_main && lane.extra))
            .find(|lane| lane.remaining_percent.is_finite() && lane.remaining_percent > 0.0)
            .and_then(|lane| Some((*lane, lane.resets_at?)))
        else {
            continue;
        };
        let previous = store.state(&lane_state_key(provider, account_key, lane));
        let Some((_, state)) = crossed_stage_of(stages, previous.as_ref(), resets_at, now) else {
            continue;
        };
        due.push(DueReset {
            label: lane.label.clone(),
            resets_at,
            remaining_percent: lane.remaining_percent,
            receipts: members
                .iter()
                .map(|lane| (lane_state_key(provider, account_key, lane), state.clone()))
                .collect(),
        });
    }
    due
}

/// Title and body of the upcoming-reset toast. The account label is omitted
/// when personal info is hidden or the label is blank.
pub fn upcoming_reset_notification_copy(
    settings: &Settings,
    provider: ProviderId,
    window: &str,
    resets_at: DateTime<Utc>,
    remaining_percent: f64,
    account_label: Option<&str>,
    now: DateTime<Utc>,
) -> (String, String) {
    let language = settings.ui_language;
    let window_label = NotificationManager::window_label(window, language);
    let title = locale::format_locale(
        language,
        LocaleKey::UpcomingResetNotificationTitle,
        &[provider.display_name(), &window_label],
    );
    let remaining = format!("{remaining_percent:.0}%");
    let countdown = format_countdown_until(resets_at, now);
    let label = account_label
        .map(str::trim)
        .filter(|label| !label.is_empty() && !settings.hide_personal_info);
    let body = match label {
        Some(label) => locale::format_locale(
            language,
            LocaleKey::UpcomingResetNotificationBodyWithAccount,
            &[label, remaining.as_str(), countdown.as_str()],
        ),
        None => locale::format_locale(
            language,
            LocaleKey::UpcomingResetNotificationBody,
            &[remaining.as_str(), countdown.as_str()],
        ),
    };
    (title, body)
}

#[derive(Debug, Serialize, Deserialize)]
struct UpcomingResetStoreFile {
    version: u32,
    #[serde(default)]
    states: BTreeMap<String, UpcomingResetState>,
}

/// Per-owner upcoming-reset state, persisted as hashes in a versioned JSON
/// file under the config root. One entry per `(provider, account)` pair.
#[derive(Debug)]
pub struct UpcomingResetStore {
    path: Option<PathBuf>,
    states: BTreeMap<String, UpcomingResetState>,
    loaded: bool,
}

impl UpcomingResetStore {
    /// `config_root` is the app config directory. `None` keeps state in memory only.
    pub fn new(config_root: Option<PathBuf>) -> Self {
        Self {
            path: config_root.map(|root| root.join(STORE_RELATIVE_PATH)),
            states: BTreeMap::new(),
            loaded: false,
        }
    }

    fn ensure_loaded(&mut self) {
        if self.loaded {
            return;
        }
        self.loaded = true;
        let Some(path) = &self.path else {
            return;
        };
        let raw = match secure_file::read_string(path) {
            Ok(raw) => raw,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
            Err(error) => {
                tracing::warn!(%error, "failed to read upcoming reset notification state; starting empty");
                return;
            }
        };
        match serde_json::from_str::<UpcomingResetStoreFile>(&raw) {
            Ok(file) if file.version == STORE_VERSION => {
                self.states = file.states;
            }
            Ok(file) => tracing::warn!(
                version = file.version,
                "unsupported upcoming reset notification state version; starting empty"
            ),
            Err(error) => tracing::warn!(
                line = error.line(),
                column = error.column(),
                "failed to decode upcoming reset notification state; starting empty"
            ),
        }
    }

    /// Stored state for `key`, if this boundary already fired stages.
    pub fn state(&mut self, key: &str) -> Option<UpcomingResetState> {
        self.ensure_loaded();
        self.states.get(key).cloned()
    }

    /// Records `state` for `key` and persists the file. Call only after the
    /// toast was shown; an unshown stage must stay due.
    pub fn commit(&mut self, key: String, state: UpcomingResetState) {
        self.ensure_loaded();
        self.states.insert(key, state);
        self.save();
    }

    fn save(&self) {
        let Some(path) = &self.path else {
            return;
        };
        let file = UpcomingResetStoreFile {
            version: STORE_VERSION,
            states: self.states.clone(),
        };
        let contents = match serde_json::to_string_pretty(&file) {
            Ok(contents) => contents,
            Err(error) => {
                tracing::warn!(%error, "failed to encode upcoming reset notification state");
                return;
            }
        };
        if let Err(error) = write_atomically(path, &contents) {
            tracing::warn!(%error, "failed to persist upcoming reset notification state");
        }
    }
}

#[cfg(test)]
mod tests;
