//! Which quota windows of a native-app provider row reach the reminder.
use super::*;
use codexbar::core::{
    NamedRateWindow, ProviderFetchResult, ProviderStateKind, RateWindow as CoreWindow,
    UsageSnapshot,
};

fn at(minutes: i64) -> Option<DateTime<Utc>> {
    Some(DateTime::from_timestamp(1_900_000_000, 0)? + chrono::Duration::minutes(minutes))
}

fn core(used: f64, minutes: u32, resets_in: i64) -> CoreWindow {
    CoreWindow::with_details(used, Some(minutes), at(resets_in), None)
}

fn row(id: ProviderId, usage: UsageSnapshot) -> Provider {
    let result: Result<ProviderFetchResult, (String, ProviderStateKind)> =
        Ok(ProviderFetchResult::new(usage, "test"));
    crate::live::to_provider(id, result, None, at(0).expect("valid time"))
}

fn lanes(id: ProviderId, usage: UsageSnapshot) -> Vec<(String, String, bool)> {
    upcoming_reset_lanes(&row(id, usage), Language::English)
        .into_iter()
        .map(|l| (l.id, l.label, l.extra))
        .collect()
}

#[test]
fn claude_session_and_weekly_both_reach_the_reminder() {
    let mut usage = UsageSnapshot::new(core(20.0, 300, 29)).with_secondary(core(30.0, 10_080, 600));
    usage.extra_rate_windows.push(NamedRateWindow::new(
        "claude-weekly-scoped-opus",
        "Opus only",
        core(10.0, 10_080, 600),
    ));
    let lanes = lanes(ProviderId::Claude, usage);
    assert_eq!(lanes[0], ("primary".into(), "session".into(), false));
    assert_eq!(lanes[1], ("secondary".into(), "weekly".into(), false));
    assert!(lanes[2].2, "a model limit is a side window");
}

#[test]
fn codex_gemini_and_cursor_windows_reach_the_reminder() {
    let codex = UsageSnapshot::new(core(20.0, 300, 29)).with_secondary(core(30.0, 10_080, 600));
    assert_eq!(lanes(ProviderId::Codex, codex).len(), 2);

    let gemini =
        UsageSnapshot::new(core(20.0, 1_440, 50)).with_model_specific(core(5.0, 1_440, 50));
    let gemini = lanes(ProviderId::Gemini, gemini);
    assert_eq!(gemini.len(), 2);
    assert_ne!(gemini[0].1, gemini[1].1, "each model keeps its own name");

    let cursor = UsageSnapshot::new(core(20.0, 43_200, 600));
    assert_eq!(lanes(ProviderId::Cursor, cursor).len(), 1);
}

#[test]
fn unreported_informational_and_refilling_windows_stay_out() {
    let unknown = UsageSnapshot::new(core(0.0, 10_080, 600).with_usage_known(false));
    assert!(lanes(ProviderId::Codex, unknown).is_empty());
    let idle = UsageSnapshot::new(CoreWindow::no_active_session());
    assert!(lanes(ProviderId::Claude, idle).is_empty());
    let refilling = UsageSnapshot::new(core(10.0, 300, 20).with_regenerating_reset());
    assert!(lanes(ProviderId::Codex, refilling).is_empty());
}

#[test]
fn a_provider_without_an_account_still_has_a_receipt_key() {
    let id = WarningIdentity::new(ProviderId::Cursor, "web", None, None, None);
    assert_eq!(id.upcoming_reset_key(), "cursor");
    let named = WarningIdentity::new(ProviderId::Cursor, "web", Some("A@b.co"), None, None);
    assert_eq!(named.upcoming_reset_key(), "a@b.co");
}
