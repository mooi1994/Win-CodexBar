use super::*;

fn provider(seed: &str) -> Provider {
    model::load_providers_from(&format!("[{seed}]"))
        .into_iter()
        .next()
        .expect("one provider")
}

fn claude(email: &str, used: f64) -> Provider {
    provider(&format!(
        r#"{{"providerId":"claude","displayName":"Claude","accountEmail":"{email}",
            "primaryLabel":"Session (5h)","primary":{{"usedPercent":{used},"windowMinutes":300,"resetsAt":"2026-12-27T13:20:00Z"}},
            "secondaryLabel":"Weekly","secondary":{{"usedPercent":0,"windowMinutes":10080,"resetsAt":"2027-01-03T09:00:00Z"}}}}"#
    ))
}

fn names(section: &Section) -> Vec<Option<&str>> {
    section.accounts.iter().map(|a| a.name.as_deref()).collect()
}

#[test]
fn both_claude_accounts_share_one_section_with_their_emails() {
    let s = Settings::default();
    let others = vec![
        ("two@example.com".to_string(), Ok(claude("", 92.0))),
        // Shown by the row already, so it is not repeated.
        ("ONE@example.com".to_string(), Ok(claude("", 1.0))),
        (
            "three@example.com".to_string(),
            Err("Sign in again".to_string()),
        ),
    ];
    let out = sections(&[claude("one@example.com", 61.0)], &others, &s);
    assert_eq!(out.len(), 1);
    assert_eq!(
        names(&out[0]),
        [
            Some("one@example.com"),
            Some("two@example.com"),
            Some("three@example.com")
        ]
    );
    let line = |account: usize| &out[0].accounts[account].lines[0];
    assert_eq!((line(0).value.as_str(), line(0).suffix), ("39%", "left"));
    assert_eq!(line(0).level, Some(Level::Fair));
    assert_eq!(line(1).level, Some(Level::Critical));
    assert_eq!(out[0].accounts[2].error.as_deref(), Some("Sign in again"));

    let hidden = Settings {
        hide_personal_info: true,
        ..Settings::default()
    };
    let out = sections(&[claude("one@example.com", 61.0)], &others, &hidden);
    assert_eq!(names(&out[0])[..2], [Some("Account 1"), Some("Account 2")]);
}

#[test]
fn codex_free_reads_monthly_and_deepseek_shows_its_money() {
    let s = Settings::default();
    let codex = provider(
        r#"{"providerId":"codex","displayName":"Codex","primaryLabel":"Session",
            "primary":{"usedPercent":0,"windowMinutes":43200,"resetsAt":"2027-01-26T11:37:00Z"}}"#,
    );
    let out = sections(&[codex], &[], &s);
    assert_eq!(out[0].accounts[0].lines[0].label, "Monthly");

    let mut deepseek = provider(
        r#"{"providerId":"deepseek","displayName":"DeepSeek","primaryLabel":"Balance",
            "primary":{"usedPercent":0,"resetDescription":"¥3.92"}}"#,
    );
    deepseek.balance_text = Some("¥3.92".into());
    let out = sections(&[deepseek], &[], &s);
    let line = &out[0].accounts[0].lines[0];
    assert_eq!(line.value, "¥3.92");
    assert!(line.money && line.level == Some(Level::Low));
}

#[test]
fn the_reset_names_its_day() {
    use chrono::TimeZone;
    let at = |day: u32, hour: u32, minute: u32| {
        Local
            .with_ymd_and_hms(2026, 12, day, hour, minute, 0)
            .single()
            .expect("valid time")
            .with_timezone(&Utc)
    };
    let parts = |target| reset_parts(target, at(27, 19, 38), Language::English);
    assert_eq!(parts(at(27, 21, 20)), ("9:20 PM".into(), "Today".into()));
    assert_eq!(parts(at(28, 0, 37)), ("12:37 AM".into(), "Tomorrow".into()));
    assert_eq!(
        parts(at(31, 10, 14)),
        ("10:14 AM".into(), "Thu, Dec 31".into())
    );
}

#[test]
fn choices_survive_a_restart_and_a_missing_file_shows_the_widget() {
    let old: Config = serde_json::from_str("{}").expect("empty file");
    assert_eq!(old, Config::default());
    assert!(old.enabled && old.on_top);
    let config = Config {
        style: Style::Compact,
        on_top: false,
        x: Some(12.0),
        ..Config::default()
    };
    let raw = serde_json::to_string(&config).expect("json");
    assert!(raw.contains("\"compact\""));
    assert_eq!(serde_json::from_str::<Config>(&raw).expect("back"), config);
}
