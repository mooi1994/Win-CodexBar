//! Upcoming-reset reminders for every saved Claude Code login. The provider row
//! shows one Claude account; a second subscription's quota runs out unseen
//! unless it is asked for on its own. Only the reminder uses it: the row, the
//! warnings and the active login stay as they are.
use super::*;
use codexbar::providers::claude::accounts::{self, AccountManager, ClaudeAccount};
use std::sync::Mutex;
use std::time::Instant;

/// The other logins are asked at most this often, well inside the 30-minute lead
/// of a session reminder and gentle on Claude's usage endpoint.
const OTHER_LOGINS_EVERY: Duration = Duration::from_secs(9 * 60);
static LAST_ASKED: Mutex<Option<Instant>> = Mutex::new(None);

/// Saved Claude logins, read from disk without any request.
#[derive(Debug, Default)]
pub(crate) struct ClaudeLogins {
    active: Option<String>,
    /// Account id and email of each login Claude Code is not using now.
    others: Vec<(String, String)>,
}

impl ClaudeLogins {
    /// Empty unless Claude, its reminder and reading its logins are all switched on.
    pub(crate) fn load(settings: &Settings) -> Self {
        let wanted = settings.show_notifications
            && settings.upcoming_reset_notifications_enabled
            && settings.provider_upcoming_reset_enabled(ProviderId::Claude)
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
/// and sends their reminders. A failed login is skipped until the next round.
pub(crate) fn observe_other_claude_logins(logins: ClaudeLogins, cx: &mut App) {
    if logins.others.is_empty() || !due(&LAST_ASKED, Instant::now()) {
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
            for (email, row) in &rows {
                manager.observe_upcoming_resets(
                    ProviderId::Claude,
                    &login_key(email),
                    Some(email),
                    &upcoming_reset_lanes(row, settings.ui_language),
                    &settings,
                    Utc::now(),
                );
            }
        });
    })
    .detach();
}

/// True when the last ask is long enough ago; then this moment becomes the last ask.
fn due(last: &Mutex<Option<Instant>>, now: Instant) -> bool {
    let mut last = last
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if last.is_some_and(|at| now.saturating_duration_since(at) < OTHER_LOGINS_EVERY) {
        return false;
    }
    *last = Some(now);
    true
}

fn fetch_others(others: &[(String, String)]) -> Vec<(String, Provider)> {
    let Ok(rt) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return Vec::new();
    };
    others
        .iter()
        .filter_map(|(id, email)| {
            let result = rt.block_on(accounts::fetch_usage(id)).ok()?;
            let row = crate::live::to_provider(ProviderId::Claude, Ok(result), None, Utc::now());
            Some((email.clone(), row))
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
        assert!(due(&last, start));
        assert!(!due(&last, start + Duration::from_secs(5 * 60)));
        assert!(due(&last, start + Duration::from_secs(10 * 60)));
        assert!(!due(&last, start + Duration::from_secs(15 * 60)));
    }
}
