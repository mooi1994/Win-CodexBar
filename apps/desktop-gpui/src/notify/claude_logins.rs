//! Usage of every saved Claude Code login, for the upcoming-reset reminder and
//! the desktop widget and the float bar. The provider row shows one Claude account; a second
//! subscription is unseen unless it is asked for on its own. The row, the other
//! warnings and the active login stay as they are.
use super::*;
use codexbar::providers::claude::accounts::{self, AccountManager, ClaudeAccount};
use std::sync::Mutex;
use std::time::Instant;

/// The other logins are asked at most this often, well inside the 30-minute lead
/// of a session reminder and gentle on Claude's usage endpoint.
const OTHER_LOGINS_EVERY: Duration = Duration::from_secs(9 * 60);
static LAST_ASKED: LastAsked = Mutex::new(None);
/// When, and for which account ids.
type LastAsked = Mutex<Option<(Instant, Vec<String>)>>;

/// Saved Claude logins, read from disk without any request.
#[derive(Debug, Default)]
pub(crate) struct ClaudeLogins {
    active: Option<String>,
    /// Account id and email of each login Claude Code is not using now.
    others: Vec<(String, String)>,
}

impl ClaudeLogins {
    /// Empty unless Claude and reading its logins are switched on, and the reminder,
    /// the float bar or the widget needs them.
    pub(crate) fn load(settings: &Settings) -> Self {
        let reminds = settings.show_notifications
            && settings.upcoming_reset_notifications_enabled
            && settings.provider_upcoming_reset_enabled(ProviderId::Claude);
        let wanted = (reminds || settings.float_bar_enabled || crate::widget::config().enabled)
            && settings.claude_allow_reading_claude_code_credentials
            && settings
                .enabled_providers
                .contains(ProviderId::Claude.cli_name());
        if !wanted || cfg!(test) || seed_data_present() {
            return Self::default();
        }
        match AccountManager::new().and_then(|manager| manager.list()) {
            Ok(accounts) => Self::from_accounts(accounts),
            Err(_) => Self::default(),
        }
    }

    pub(super) fn from_accounts(accounts: Vec<ClaudeAccount>) -> Self {
        let mut logins = Self::default();
        for account in accounts {
            if account.is_active {
                logins.active = Some(account.email);
            } else {
                logins.others.push((account.id, account.email));
            }
        }
        logins
    }

    /// Receipt key and toast label of a provider row. Claude's row is named only
    /// when there is another login to tell it from. A row without an email takes
    /// the active login's, so a later switch does not repeat its reminder.
    pub(super) fn reminder_account(
        &self,
        id: ProviderId,
        p: &Provider,
        identity: &WarningIdentity,
    ) -> (String, Option<String>) {
        let key = identity.upcoming_reset_key();
        if id != ProviderId::Claude || self.others.is_empty() {
            return (key, None);
        }
        match (&p.email, &self.active) {
            (Some(email), _) => (key, Some(email.clone())),
            (None, Some(email)) if p.token_account_id.is_none() => {
                (login_key(email), Some(email.clone()))
            }
            _ => (key, None),
        }
    }
}

/// The key a Claude row with this email has, so both paths share one receipt.
fn login_key(email: &str) -> String {
    email.trim().to_ascii_lowercase()
}

/// Asks for the usage of the logins the row does not show, off the main thread,
/// sends their reminders and hands them to the widget. A login that fails keeps
/// its last reading there, if it has one.
pub(crate) fn observe_other_claude_logins(logins: ClaudeLogins, cx: &mut App) {
    if logins.others.is_empty() {
        cx.set_global(crate::widget::OtherClaude::default());
        return;
    }
    let ids = logins.others.iter().map(|(id, _)| id.clone()).collect();
    if !due(&LAST_ASKED, ids, Instant::now()) {
        return;
    }
    let task = cx
        .background_executor()
        .spawn(async move { fetch_others(&logins.others) });
    cx.spawn(async move |cx| {
        let rows = task.await;
        cx.update(|cx| {
            ensure_manager(cx);
            let settings = Settings::load();
            let manager = &mut cx.global_mut::<Manager>().0;
            for (email, reading) in &rows {
                let Ok(row) = reading else {
                    continue;
                };
                manager.observe_upcoming_resets(
                    ProviderId::Claude,
                    &login_key(email),
                    Some(email),
                    &upcoming_reset_lanes(row, settings.ui_language),
                    &settings,
                    Utc::now(),
                );
            }
            let before = std::mem::take(cx.default_global::<crate::widget::OtherClaude>()).0;
            let rows = rows.into_iter().map(|(email, reading)| {
                let last = before.iter().find(|(e, r)| *e == email && r.is_ok());
                match (reading, last) {
                    // An expired login needs its message; a passing failure does not.
                    (Err((_, false)), Some((_, last))) => (email, last.clone()),
                    (reading, _) => (email, reading.map_err(|(text, _)| text)),
                }
            });
            let rows = rows.collect();
            cx.set_global(crate::widget::OtherClaude(rows));
            crate::settings_changed(cx);
        });
    })
    .detach();
}

/// True when the last ask is long enough ago or was for other accounts; then
/// this moment becomes the last ask.
fn due(last: &LastAsked, ids: Vec<String>, now: Instant) -> bool {
    let mut last = last
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if last.as_ref().is_some_and(|(at, asked)| {
        *asked == ids && now.saturating_duration_since(*at) < OTHER_LOGINS_EVERY
    }) {
        return false;
    }
    *last = Some((now, ids));
    true
}

/// A login's reading, or its message and whether only a new sign-in helps.
type Reading = Result<Provider, (String, bool)>;

fn fetch_others(others: &[(String, String)]) -> Vec<(String, Reading)> {
    let Ok(rt) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return Vec::new();
    };
    others
        .iter()
        .map(|(id, email)| {
            let reading = match rt.block_on(accounts::fetch_usage(id)) {
                Ok(result) => Ok(crate::live::to_provider(
                    ProviderId::Claude,
                    Ok(result),
                    None,
                    Utc::now(),
                )),
                Err(error) => Err(crate::widget::login_error(&error)),
            };
            (email.clone(), reading)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use codexbar::core::{ProviderFetchResult, RateWindow as CoreWindow, UsageSnapshot};

    fn account(id: &str, email: &str, is_active: bool) -> ClaudeAccount {
        ClaudeAccount {
            id: id.into(),
            email: email.into(),
            organization: None,
            plan: None,
            is_active,
            is_saved: true,
        }
    }

    fn claude_row(email: Option<&str>) -> Provider {
        let mut usage = UsageSnapshot::new(CoreWindow::new(10.0));
        usage.account_email = email.map(str::to_owned);
        crate::live::to_provider(
            ProviderId::Claude,
            Ok(ProviderFetchResult::new(usage, "oauth")),
            None,
            Utc::now(),
        )
    }

    fn named(logins: &ClaudeLogins, row: &Provider) -> (String, Option<String>) {
        let identity = WarningIdentity::from_provider(ProviderId::Claude, row);
        logins.reminder_account(ProviderId::Claude, row, &identity)
    }

    #[test]
    fn a_second_login_makes_the_toast_name_the_account() {
        let one = ClaudeLogins::from_accounts(vec![account("a", "One@example.com", true)]);
        let row = claude_row(Some("One@example.com"));
        assert_eq!(named(&one, &row), ("one@example.com".into(), None));

        let two = ClaudeLogins::from_accounts(vec![
            account("a", "One@example.com", true),
            account("b", "Two@example.com", false),
        ]);
        assert_eq!(two.others, [("b".into(), "Two@example.com".into())]);
        let expected = (
            "one@example.com".to_string(),
            Some("One@example.com".into()),
        );
        assert_eq!(named(&two, &row), expected);
        // A row that reports no email is the active login's.
        assert_eq!(named(&two, &claude_row(None)), expected);
    }

    #[test]
    fn other_logins_are_asked_at_most_every_nine_minutes() {
        let last = Mutex::new(None);
        let start = Instant::now();
        let ask = |ids: &[&str], minutes: u64| {
            let ids = ids.iter().map(|id| id.to_string()).collect();
            due(&last, ids, start + Duration::from_secs(minutes * 60))
        };
        assert!(ask(&["b"], 0));
        assert!(!ask(&["b"], 5));
        assert!(ask(&["b"], 10));
        assert!(!ask(&["b"], 15));
        // A new or switched account does not wait.
        assert!(ask(&["a"], 16));
    }
}
