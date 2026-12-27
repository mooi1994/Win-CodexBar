use super::*;
use crate::notifications::LimitResetAccount;

const BOUNDARY: i64 = 1_900_000_000;
const HOUR: i64 = 3_600;

fn at(seconds: i64) -> DateTime<Utc> {
    DateTime::<Utc>::from_timestamp(seconds, 0).expect("valid timestamp")
}

fn weekly(resets_at: i64, remaining_percent: f64) -> UpcomingResetWeekly {
    UpcomingResetWeekly {
        window_minutes: Some(WEEKLY_WINDOW_MINUTES),
        resets_at: Some(at(resets_at)),
        remaining_percent,
    }
}

fn owner() -> LimitResetAccount {
    LimitResetAccount {
        key: "synthetic-account".to_string(),
        label: Some("user@example.com".to_string()),
        requires_low_confirmation: false,
    }
}

fn enabled_settings() -> Settings {
    Settings {
        upcoming_reset_notifications_enabled: true,
        ..Default::default()
    }
}

fn store_file(dir: &tempfile::TempDir) -> std::path::PathBuf {
    dir.path().join(STORE_RELATIVE_PATH)
}

#[test]
fn early_warning_fires_once_inside_24h() {
    let now = at(BOUNDARY - 23 * HOUR);
    let observation = Some(weekly(BOUNDARY, 40.0));

    let (stage, state) =
        decide_upcoming_reset(None, observation, now).expect("early warning due inside 24 h");
    assert_eq!(stage, UpcomingResetStage::EarlyWarning);
    assert_eq!(state.fired, vec![UpcomingResetStage::EarlyWarning]);

    // The same boundary stays silent for the rest of the early window, and a
    // later call inside the same boundary does not replay the stage.
    for remaining_hours in [22, 12, 2] {
        let later = at(BOUNDARY - remaining_hours * HOUR);
        assert!(
            decide_upcoming_reset(Some(&state), observation, later).is_none(),
            "{remaining_hours} h remaining must stay silent"
        );
    }
}

#[test]
fn late_first_refresh_sends_only_last_call() {
    let now = at(BOUNDARY - 30 * 60);
    let observation = Some(weekly(BOUNDARY, 40.0));

    let (stage, state) =
        decide_upcoming_reset(None, observation, now).expect("last call due inside 1 h");
    assert_eq!(stage, UpcomingResetStage::LastCall);
    // Every stage at or before LastCall is recorded, so the early warning can
    // never replay after a late first sighting.
    assert_eq!(
        state.fired,
        vec![
            UpcomingResetStage::EarlyWarning,
            UpcomingResetStage::LastCall
        ]
    );
    assert!(decide_upcoming_reset(Some(&state), observation, now).is_none());
}

#[test]
fn boundary_change_rearms() {
    let first = BOUNDARY;
    let second = BOUNDARY + 7 * 24 * HOUR;
    let (_, fired) = decide_upcoming_reset(None, Some(weekly(first, 40.0)), at(first - 23 * HOUR))
        .expect("first boundary fires");

    let (stage, _) = decide_upcoming_reset(
        Some(&fired),
        Some(weekly(second, 40.0)),
        at(second - 23 * HOUR),
    )
    .expect("a new boundary re-arms the early warning");
    assert_eq!(stage, UpcomingResetStage::EarlyWarning);
}

#[test]
fn past_boundary_silent() {
    let observation = Some(weekly(BOUNDARY, 40.0));
    assert!(decide_upcoming_reset(None, observation, at(BOUNDARY)).is_none());
    assert!(decide_upcoming_reset(None, observation, at(BOUNDARY + HOUR)).is_none());
}

#[test]
fn zero_remaining_silent() {
    for remaining in [0.0, -5.0, f64::NAN, f64::INFINITY] {
        assert!(
            decide_upcoming_reset(
                None,
                Some(weekly(BOUNDARY, remaining)),
                at(BOUNDARY - 23 * HOUR),
            )
            .is_none(),
            "remaining {remaining} must stay silent"
        );
    }
}

#[test]
fn non_weekly_window_silent() {
    for minutes in [Some(300), Some(43_200), None] {
        let observation = UpcomingResetWeekly {
            window_minutes: minutes,
            resets_at: Some(at(BOUNDARY)),
            remaining_percent: 40.0,
        };
        assert!(
            decide_upcoming_reset(None, Some(observation), at(BOUNDARY - 23 * HOUR)).is_none(),
            "window {minutes:?} must stay silent"
        );
    }
}

#[test]
fn missing_resets_at_silent() {
    let observation = UpcomingResetWeekly {
        window_minutes: Some(WEEKLY_WINDOW_MINUTES),
        resets_at: None,
        remaining_percent: 40.0,
    };
    assert!(decide_upcoming_reset(None, Some(observation), at(BOUNDARY - 23 * HOUR)).is_none());
}

#[test]
fn missing_owner_silent() {
    let dir = tempfile::tempdir().unwrap();
    let mut manager = NotificationManager::with_config_root(dir.path());
    let observation = Some(weekly(BOUNDARY, 40.0));

    manager.observe_upcoming_reset(
        ProviderId::Codex,
        observation,
        None,
        &enabled_settings(),
        at(BOUNDARY - 23 * HOUR),
    );

    assert!(manager.toasts.borrow().is_empty());
    assert!(!store_file(&dir).exists());
}

#[test]
fn rejected_toast_does_not_commit() {
    let dir = tempfile::tempdir().unwrap();
    let mut manager = NotificationManager::with_config_root(dir.path());
    let observation = Some(weekly(BOUNDARY, 40.0));
    let settings = enabled_settings();
    let now = at(BOUNDARY - 23 * HOUR);
    let account = owner();

    manager.toast_failures.set(1);
    manager.observe_upcoming_reset(
        ProviderId::Codex,
        observation,
        Some(&account),
        &settings,
        now,
    );
    assert!(manager.toasts.borrow().is_empty());
    assert!(!store_file(&dir).exists());

    // The rejected stage stays due: the next observation fires again, and a
    // shown toast is not repeated.
    manager.observe_upcoming_reset(
        ProviderId::Codex,
        observation,
        Some(&account),
        &settings,
        now,
    );
    manager.observe_upcoming_reset(
        ProviderId::Codex,
        observation,
        Some(&account),
        &settings,
        now,
    );

    let toasts = manager.toasts.borrow();
    assert_eq!(toasts.len(), 1, "{toasts:?}");
    assert!(
        toasts[0].starts_with("Codex weekly reset soon: "),
        "{}",
        toasts[0]
    );
}

#[test]
fn state_survives_a_reload_from_disk() {
    let dir = tempfile::tempdir().unwrap();
    let observation = Some(weekly(BOUNDARY, 40.0));
    let settings = enabled_settings();
    let now = at(BOUNDARY - 23 * HOUR);
    let account = owner();

    NotificationManager::with_config_root(dir.path()).observe_upcoming_reset(
        ProviderId::Codex,
        observation,
        Some(&account),
        &settings,
        now,
    );
    assert!(store_file(&dir).exists());

    // A fresh manager reads the file back, so the same moment is silent.
    let mut manager = NotificationManager::with_config_root(dir.path());
    manager.observe_upcoming_reset(
        ProviderId::Codex,
        observation,
        Some(&account),
        &settings,
        now,
    );
    assert!(manager.toasts.borrow().is_empty());
}

#[test]
fn stored_state_holds_hashes_not_raw_account_keys() {
    let dir = tempfile::tempdir().unwrap();
    let mut account = owner();
    account.key = "user@example.com".to_string();
    NotificationManager::with_config_root(dir.path()).observe_upcoming_reset(
        ProviderId::Codex,
        Some(weekly(BOUNDARY, 40.0)),
        Some(&account),
        &enabled_settings(),
        at(BOUNDARY - 23 * HOUR),
    );

    // The file is DPAPI-wrapped on Windows, so check the decrypted payload.
    let contents = crate::secure_file::read_string(&store_file(&dir)).unwrap();
    assert!(!contents.contains("user@example.com"));
}

#[test]
fn hide_personal_info_omits_account() {
    let settings = Settings {
        hide_personal_info: true,
        ..enabled_settings()
    };
    let (title, body) = upcoming_reset_notification_copy(
        &settings,
        ProviderId::Codex,
        "weekly",
        at(BOUNDARY),
        40.0,
        Some("user@example.com"),
        at(BOUNDARY - HOUR),
    );
    assert_eq!(title, "Codex weekly reset soon");
    assert!(!body.contains("user@example.com"), "{body}");
    assert!(!body.contains("Account"), "{body}");

    // Without the setting the same label produces the account variant.
    let (_, shown) = upcoming_reset_notification_copy(
        &enabled_settings(),
        ProviderId::Codex,
        "weekly",
        at(BOUNDARY),
        40.0,
        Some("user@example.com"),
        at(BOUNDARY - HOUR),
    );
    assert!(shown.contains("user@example.com"), "{shown}");
}

// ── All-provider lanes ────────────────────────────────────────────────

const MINUTE: i64 = 60;

fn lane(id: &str, label: &str, minutes: u32, resets_at: i64, remaining: f64) -> UpcomingResetLane {
    UpcomingResetLane {
        id: id.to_string(),
        label: label.to_string(),
        extra: false,
        window_minutes: Some(minutes),
        resets_at: Some(at(resets_at)),
        remaining_percent: remaining,
    }
}

fn observe(
    manager: &mut NotificationManager,
    provider: ProviderId,
    lanes: &[UpcomingResetLane],
    seconds: i64,
) -> Vec<String> {
    manager.toasts.borrow_mut().clear();
    manager.observe_upcoming_resets(
        provider,
        "owner",
        None,
        lanes,
        &enabled_settings(),
        at(seconds),
    );
    manager.toasts.borrow().clone()
}

#[test]
fn stages_follow_the_window_length() {
    // (window minutes, seconds before the boundary at which a toast appears)
    let cases: [(u32, &[i64]); 5] = [
        (300, &[30 * MINUTE]),
        (1_440, &[HOUR]),
        (10_080, &[24 * HOUR, HOUR]),
        (43_200, &[24 * HOUR, HOUR]),
        (60, &[]),
    ];
    for (minutes, expected) in cases {
        let dir = tempfile::tempdir().unwrap();
        let mut manager = NotificationManager::with_config_root(dir.path());
        let lanes = [lane("primary", "Quota", minutes, BOUNDARY, 40.0)];
        let mut fired = Vec::new();
        // One refresh a minute, from two days out until after the reset.
        for before in (-10..=2 * 24 * 60).rev().map(|m| m * MINUTE) {
            if !observe(&mut manager, ProviderId::Cursor, &lanes, BOUNDARY - before).is_empty() {
                fired.push(before);
            }
        }
        assert_eq!(fired, expected, "window of {minutes} minutes");
    }
}

#[test]
fn every_named_provider_uses_the_plain_english_body() {
    for provider in [
        ProviderId::Claude,
        ProviderId::Codex,
        ProviderId::Gemini,
        ProviderId::Cursor,
    ] {
        let dir = tempfile::tempdir().unwrap();
        let mut manager = NotificationManager::with_config_root(dir.path());
        let toasts = observe(
            &mut manager,
            provider,
            &[lane("secondary", "weekly", 10_080, BOUNDARY, 40.0)],
            BOUNDARY - 23 * HOUR,
        );
        assert_eq!(
            toasts,
            [format!(
                "{} weekly reset soon: 40% of the quota is still unused. It resets in {} and unused quota is lost.",
                provider.display_name(),
                format_countdown_until(at(BOUNDARY), at(BOUNDARY - 23 * HOUR)),
            )]
        );
    }
}

#[test]
fn a_reset_time_that_shifts_by_seconds_does_not_repeat() {
    let dir = tempfile::tempdir().unwrap();
    let mut manager = NotificationManager::with_config_root(dir.path());
    let mut count = 0;
    for (i, jitter) in [0, 1, -2, 45, -30].into_iter().enumerate() {
        let lanes = [lane("primary", "session", 300, BOUNDARY + jitter, 40.0)];
        let now = BOUNDARY - 25 * MINUTE + i as i64 * MINUTE;
        count += observe(&mut manager, ProviderId::Claude, &lanes, now).len();
    }
    assert_eq!(count, 1);
    // The next session is a new boundary.
    let next = BOUNDARY + 5 * HOUR;
    let lanes = [lane("primary", "session", 300, next, 40.0)];
    assert_eq!(
        observe(&mut manager, ProviderId::Claude, &lanes, next - 20 * MINUTE).len(),
        1
    );
}

#[test]
fn windows_that_end_together_make_one_toast() {
    let dir = tempfile::tempdir().unwrap();
    let mut manager = NotificationManager::with_config_root(dir.path());
    let mut lanes = [
        lane("primary", "Total", 43_200, BOUNDARY, 40.0),
        lane("secondary", "Auto", 43_200, BOUNDARY, 70.0),
    ];
    let now = BOUNDARY - 23 * HOUR;
    assert_eq!(
        observe(&mut manager, ProviderId::Cursor, &lanes, now).len(),
        1
    );
    // Using up the first pool must not make the second one repeat it.
    lanes[0].remaining_percent = 0.0;
    assert!(observe(&mut manager, ProviderId::Cursor, &lanes, now + HOUR).is_empty());
}

#[test]
fn a_model_limit_stays_quiet_when_its_main_limit_is_used_up() {
    let dir = tempfile::tempdir().unwrap();
    let mut manager = NotificationManager::with_config_root(dir.path());
    let mut opus = lane("opus", "Opus weekly", 10_080, BOUNDARY, 80.0);
    opus.extra = true;
    let weekly = lane("secondary", "weekly", 10_080, BOUNDARY, 0.0);
    let now = BOUNDARY - 23 * HOUR;
    assert!(
        observe(
            &mut manager,
            ProviderId::Claude,
            &[weekly, opus.clone()],
            now
        )
        .is_empty()
    );
    // Alone at its boundary it does remind.
    assert_eq!(
        observe(&mut manager, ProviderId::Claude, &[opus], now).len(),
        1
    );
}

#[test]
fn switches_silence_one_provider_or_all() {
    let dir = tempfile::tempdir().unwrap();
    let mut manager = NotificationManager::with_config_root(dir.path());
    let lanes = [lane("primary", "session", 300, BOUNDARY, 40.0)];
    let now = at(BOUNDARY - 20 * MINUTE);
    let mut settings = Settings::default();
    settings.set_provider_upcoming_reset_enabled(ProviderId::Claude, false);
    let json = serde_json::to_string(&settings).unwrap();
    let settings: Settings = serde_json::from_str(&json).unwrap();
    manager.observe_upcoming_resets(ProviderId::Claude, "owner", None, &lanes, &settings, now);
    assert!(manager.toasts.borrow().is_empty());
    manager.observe_upcoming_resets(ProviderId::Gemini, "owner", None, &lanes, &settings, now);
    assert_eq!(manager.toasts.borrow().len(), 1, "other providers stay on");

    let off = Settings {
        upcoming_reset_notifications_enabled: false,
        ..Settings::default()
    };
    manager.observe_upcoming_resets(ProviderId::Cursor, "owner", None, &lanes, &off, now);
    assert_eq!(manager.toasts.borrow().len(), 1);
}

#[test]
fn the_sample_reminder_shows_a_toast_and_stores_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let manager = NotificationManager::with_config_root(dir.path());
    assert!(manager.send_sample_upcoming_reset(&Settings::default()));
    assert!(manager.toasts.borrow()[0].starts_with("Claude session reset soon: 40% of the quota"));
    assert!(!store_file(&dir).exists());
}

#[test]
fn two_accounts_each_remind_and_name_themselves() {
    let dir = tempfile::tempdir().unwrap();
    let mut manager = NotificationManager::with_config_root(dir.path());
    let lanes = [lane("primary", "session", 300, BOUNDARY, 40.0)];
    let now = at(BOUNDARY - 20 * MINUTE);
    let settings = enabled_settings();
    for _ in 0..2 {
        for email in ["one@example.com", "two@example.com"] {
            manager.observe_upcoming_resets(
                ProviderId::Claude,
                email,
                Some(email),
                &lanes,
                &settings,
                now,
            );
        }
    }
    let toasts = manager.toasts.borrow();
    assert_eq!(toasts.len(), 2, "{toasts:?}");
    assert!(toasts[0].contains("Account one@example.com. 40% of the quota"));
    assert!(toasts[1].contains("Account two@example.com. 40% of the quota"));
}
