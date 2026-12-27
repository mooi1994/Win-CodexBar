//! The desktop widget: every enabled provider's quota on one card that stays on
//! the desktop, with the reset time as the loudest text. Two styles, switched on
//! the card itself: "large" puts two columns side by side, "compact" gives each
//! window one line. Every saved Claude login has its own block inside Claude's
//! section. It floats above other windows, or with "On top" off it belongs to
//! the desktop: other windows cover it and Show Desktop leaves it visible.
//!
//! Its choices and position live in desktop-widget.json in the settings folder.
//! The Tauri app has no widget, so they are not part of the shared settings.
use crate::KeyboardFocus;
use crate::model::{self, Lane, Level, Provider, RateWindow};
use crate::press::Press;
use chrono::{DateTime, Datelike, Local, Timelike, Utc};
use codexbar::core::{ProviderError, format_countdown_until};
use codexbar::locale::dates;
use codexbar::settings::{Language, Settings};
use gpui::{
    AnyElement, App, Context, Div, FontWeight, Hsla, Pixels, Render, Role, SharedString, Toggled,
    Window, WindowBackgroundAppearance, WindowBounds, WindowControlArea, WindowHandle, WindowKind,
    WindowOptions, canvas, div, point, prelude::*, px, relative, rgb, rgba, size,
};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::time::{Duration, Instant};

const FILE: &str = "desktop-widget.json";
/// Moves in the first seconds after open are the app placing the window.
const SETTLE: Duration = Duration::from_secs(3);
const SAVE_DEBOUNCE: Duration = Duration::from_millis(500);
/// Redraw pace for the countdowns, and how soon a lost window comes back.
const TICK: Duration = Duration::from_secs(30);
const LARGE_W: f32 = 640.0;
/// Large style with a single column of content.
const LARGE_ONE_W: f32 = 340.0;
const COMPACT_W: f32 = 580.0;
const PAD_X: f32 = 18.0;
const COLUMN_GAP: f32 = 28.0;
const BORDER: f32 = 1.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Style {
    #[default]
    Large,
    Compact,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Config {
    pub(crate) enabled: bool,
    pub(crate) style: Style,
    pub(crate) on_top: bool,
    x: Option<f32>,
    y: Option<f32>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            enabled: true,
            style: Style::Large,
            on_top: true,
            x: None,
            y: None,
        }
    }
}

pub(crate) fn config_path() -> Option<PathBuf> {
    codexbar::settings::config_store_dir().map(|dir| dir.join(FILE))
}

pub(crate) fn config() -> Config {
    config_path()
        .and_then(|path| std::fs::read_to_string(path).ok())
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

fn save(config: &Config) {
    let Some(path) = config_path() else {
        return;
    };
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let Ok(body) = serde_json::to_string_pretty(config) else {
        return;
    };
    if let Err(error) = codexbar::atomic_file::write_atomic(&path, body.as_bytes()) {
        eprintln!("widget: save: {error:#}");
    }
}

/// Changes the saved choices and shows the result at once.
pub(crate) fn change(edit: impl FnOnce(&mut Config), cx: &mut App) {
    let mut next = config();
    edit(&mut next);
    save(&next);
    if !next.enabled {
        close(cx);
        return;
    }
    match handle(cx) {
        Some(open) => {
            let _ = open.update(cx, |view, window, cx| {
                place_in_stack(window, next.on_top, cx);
                view.config = next;
                cx.notify();
            });
        }
        None => open(cx),
    }
}

// ── What the card says ────────────────────────────────────────────────

/// The Claude logins the provider row does not show, with their latest reading.
#[derive(Default)]
pub(crate) struct OtherClaude(pub(crate) Vec<(String, Result<Provider, String>)>);
impl gpui::Global for OtherClaude {}

/// The short line for a login whose usage could not be read, and whether only
/// signing in again helps.
pub(crate) fn login_error(error: &ProviderError) -> (String, bool) {
    let sign_in = matches!(
        error,
        ProviderError::AuthRequired
            | ProviderError::NoCookies
            | ProviderError::OAuthRevoked(_)
            | ProviderError::OAuthExpired(_)
    );
    let text = if sign_in {
        "Sign in again in Settings > Claude"
    } else {
        "Could not check, will try again"
    };
    (text.to_string(), sign_in)
}

#[derive(Debug, PartialEq)]
struct Section {
    title: String,
    accounts: Vec<Account>,
}

#[derive(Debug, PartialEq)]
pub(crate) struct Account {
    pub(crate) name: Option<String>,
    pub(crate) error: Option<String>,
    pub(crate) lines: Vec<Line>,
}

#[derive(Debug, PartialEq)]
pub(crate) struct Line {
    pub(crate) label: String,
    /// "39%", or the money of a prepaid balance.
    pub(crate) value: String,
    /// "left" or "used"; empty for money.
    pub(crate) suffix: &'static str,
    fill: f64,
    level: Option<Level>,
    pub(crate) resets_at: Option<DateTime<Utc>>,
    pub(crate) money: bool,
}

fn line(p: &Provider, label: &str, w: &RateWindow, lane: Lane, s: &Settings) -> Option<Line> {
    if w.informational || w.hidden {
        return None;
    }
    let kind = if lane == Lane::Primary {
        "session"
    } else {
        "weekly"
    };
    let thresholds = codexbar::core::ProviderId::from_cli_name(&p.id).map_or(
        (s.high_usage_threshold, s.critical_usage_threshold),
        |id| {
            let t = s.usage_thresholds(id, kind);
            (t.high, t.critical)
        },
    );
    let level = model::level(w, &p.id, thresholds);
    if w.minutes.is_none()
        && w.resets_at.is_none()
        && let Some(balance) = p.balance()
    {
        return Some(Line {
            label: "Balance".into(),
            value: balance.to_string(),
            suffix: "",
            fill: 100.0 - w.used.clamp(0.0, 100.0),
            level,
            resets_at: None,
            money: true,
        });
    }
    let used = w.used.clamp(0.0, 100.0);
    let shown = if s.show_as_used { used } else { 100.0 - used };
    // Codex Free reports its 30-day window in the session slot.
    let label = match w.minutes {
        Some(minutes) if minutes >= 28.0 * 1_440.0 && label == "Session" => "Monthly".into(),
        _ => model::window_label(label, w, lane, s.ui_language),
    };
    Some(Line {
        label,
        value: if w.usage_known {
            format!("{}%", shown.round())
        } else {
            "–".into()
        },
        suffix: if s.show_as_used { "used" } else { "left" },
        fill: shown,
        level,
        resets_at: w.resets_at,
        money: false,
    })
}

pub(crate) fn account(p: &Provider, name: Option<String>, s: &Settings) -> Account {
    let mut lines: Vec<Line> = p
        .windows
        .iter()
        .filter_map(|(label, w, lane)| line(p, label, w, *lane, s))
        .collect();
    if lines.is_empty()
        && p.error.is_none()
        && let Some(balance) = p.balance()
    {
        lines.push(Line {
            label: "Balance".into(),
            value: balance.to_string(),
            suffix: "",
            fill: 100.0,
            level: None,
            resets_at: None,
            money: true,
        });
    }
    Account {
        name,
        error: p.error.clone(),
        lines,
    }
}

/// One section per provider in the app's order. Rows of one provider, and the
/// Claude logins its row does not show, are accounts of the same section.
fn sections(
    providers: &[Provider],
    others: &[(String, Result<Provider, String>)],
    s: &Settings,
) -> Vec<Section> {
    let mut out: Vec<(String, Section)> = Vec::new();
    for p in providers {
        let entry = account(p, p.email.clone(), s);
        match out.iter_mut().find(|(id, _)| *id == p.id) {
            Some((_, section)) => section.accounts.push(entry),
            None => out.push((
                p.id.clone(),
                Section {
                    title: p.name.clone(),
                    accounts: vec![entry],
                },
            )),
        }
    }
    if let Some((_, claude)) = out.iter_mut().find(|(id, _)| id == "claude") {
        for (email, reading) in others {
            // Right after a switch the row already shows this login.
            let shown = claude.accounts.iter().any(|a| {
                a.name
                    .as_deref()
                    .is_some_and(|name| name.eq_ignore_ascii_case(email))
            });
            if shown {
                continue;
            }
            claude.accounts.push(match reading {
                Ok(p) => account(p, Some(email.clone()), s),
                Err(error) => Account {
                    name: Some(email.clone()),
                    error: Some(error.clone()),
                    lines: Vec::new(),
                },
            });
        }
    }
    let mut sections: Vec<Section> = out.into_iter().map(|(_, section)| section).collect();
    if s.hide_personal_info {
        for section in &mut sections {
            let several = section.accounts.len() > 1;
            for (index, account) in section.accounts.iter_mut().enumerate() {
                account.name = several.then(|| format!("Account {}", index + 1));
            }
        }
    }
    sections
}

/// The reset as clock time and day: ("9:20 PM", "Today"), ("5:00 PM", "Sun, Jan 3").
fn reset_parts(target: DateTime<Utc>, now: DateTime<Utc>, lang: Language) -> (String, String) {
    let (t, n) = (target.with_timezone(&Local), now.with_timezone(&Local));
    let clock = dates::clock_time(lang, t.hour(), t.minute());
    let english = lang == Language::English;
    let day = if english && t.date_naive() == n.date_naive() {
        "Today".to_string()
    } else if english && n.date_naive().succ_opt() == Some(t.date_naive()) {
        "Tomorrow".to_string()
    } else {
        format!(
            "{}, {}",
            dates::short_weekday(lang, t.weekday()),
            dates::short_date(lang, t.month(), t.day(), None)
        )
    };
    (clock, day)
}

/// Splits sections over two columns, each next one into the shorter column.
fn columns(sections: Vec<Section>) -> [Vec<Section>; 2] {
    let height = |s: &Section| {
        2 + s
            .accounts
            .iter()
            .map(|a| 1 + 3 * a.lines.len())
            .sum::<usize>()
    };
    let mut out = [Vec::new(), Vec::new()];
    let mut tall = [0, 0];
    for section in sections {
        let to = usize::from(tall[1] < tall[0]);
        tall[to] += height(&section);
        out[to].push(section);
    }
    out
}

// ── Drawing ───────────────────────────────────────────────────────────

pub(crate) const TEXT: u32 = 0xf5f5f7;
const MUTED: u32 = 0xa1a1a8;
const DAY: u32 = 0xe4e4e8;

fn white(alpha: f32) -> Hsla {
    rgba(0xffff_ff00 | (alpha * 255.0).round() as u32).into()
}

pub(crate) fn ink(line: &Line) -> u32 {
    line.level
        .map_or(TEXT, |level| level.color(crate::theme::DARK))
}

pub(crate) fn bar(line: &Line) -> Div {
    div()
        .relative()
        .w_full()
        .h(px(8.0))
        .rounded(px(4.0))
        .bg(white(0.12))
        .child(
            div()
                .absolute()
                .top_0()
                .left_0()
                .h_full()
                .w(relative((line.fill as f32 / 100.0).clamp(0.0, 1.0)))
                .rounded(px(4.0))
                .bg(rgb(line
                    .level
                    .map_or(0x0a84ff, |level| level.color(crate::theme::DARK)))),
        )
}

pub(crate) fn small(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(12.0))
        .line_height(px(16.0))
        .text_color(rgb(MUTED))
        .child(text.into())
}

/// The clock time and day, the loudest text of a line.
fn when(line: &Line, clock_size: f32, day_size: f32, now: DateTime<Utc>, lang: Language) -> Div {
    let row = div().flex().items_baseline().gap(px(8.0));
    let Some(target) = line.resets_at else {
        return row.child(small("Starts when you use it"));
    };
    let (clock, day) = reset_parts(target, now, lang);
    row.child(
        div()
            .flex_none()
            .text_size(px(clock_size))
            .line_height(px(clock_size + 5.0))
            .font_weight(FontWeight::BOLD)
            .child(clock),
    )
    .child(
        div()
            .flex_none()
            .text_size(px(day_size))
            .line_height(px(clock_size + 2.0))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(rgb(DAY))
            .child(day),
    )
}

fn large_line(line: &Line, now: DateTime<Utc>, lang: Language) -> Div {
    let value = div()
        .flex()
        .items_end()
        .gap(px(4.0))
        .child(
            div()
                .text_size(px(15.0))
                .line_height(px(18.0))
                .font_weight(FontWeight::BOLD)
                .text_color(rgb(ink(line)))
                .child(line.value.clone()),
        )
        .when(!line.suffix.is_empty(), |d| d.child(small(line.suffix)));
    let mut out = div()
        .py(px(6.0))
        .flex()
        .flex_col()
        .gap(px(5.0))
        .child(
            div()
                .flex()
                .justify_between()
                .items_end()
                .gap(px(8.0))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(13.0))
                        .line_height(px(17.0))
                        .child(line.label.clone()),
                )
                .child(value.flex_none()),
        )
        .child(bar(line));
    if !line.money {
        out = out.child(
            div()
                .flex()
                .justify_between()
                .items_end()
                .gap(px(8.0))
                .child(when(line, 20.0, 14.0, now, lang))
                .children(line.resets_at.map(|at| {
                    small(format!("in {}", format_countdown_until(at, now))).flex_none()
                })),
        );
    }
    out
}

fn compact_line(line: &Line, now: DateTime<Utc>, lang: Language) -> Div {
    let row = div()
        .py(px(4.0))
        .flex()
        .items_center()
        .gap(px(10.0))
        .child(
            div()
                .flex_none()
                .w(px(118.0))
                .truncate()
                .text_size(px(13.0))
                .line_height(px(18.0))
                .child(line.label.clone()),
        )
        .child(div().flex_1().min_w_0().child(bar(line)))
        .child(
            div()
                .flex_none()
                .w(px(56.0))
                .flex()
                .justify_end()
                .text_size(px(15.0))
                .line_height(px(18.0))
                .font_weight(FontWeight::BOLD)
                .text_color(rgb(ink(line)))
                .child(line.value.clone()),
        );
    let time = div().flex_none().w(px(178.0));
    let count = div().flex_none().w(px(58.0)).flex().justify_end();
    if line.money {
        return row.child(time).child(count);
    }
    row.child(time.child(when(line, 16.0, 13.0, now, lang)))
        .child(
            count.children(
                line.resets_at
                    .map(|at| small(format_countdown_until(at, now))),
            ),
        )
}

fn account_view(account: &Account, style: Style, now: DateTime<Utc>, lang: Language) -> Div {
    let mut out = div().flex().flex_col();
    if let Some(name) = &account.name {
        out = out.child(small(name.clone()).truncate());
    }
    if let Some(error) = &account.error {
        out = out.child(
            small(error.clone())
                .py(px(4.0))
                .line_clamp(3)
                .text_color(rgb(crate::theme::DARK.error_row)),
        );
    }
    out.children(account.lines.iter().map(|line| match style {
        Style::Large => large_line(line, now, lang),
        Style::Compact => compact_line(line, now, lang),
    }))
}

fn heading(title: &str) -> Div {
    div()
        .text_size(px(15.0))
        .line_height(px(20.0))
        .font_weight(FontWeight::SEMIBOLD)
        .child(title.to_string())
}

fn section_view(section: &Section, style: Style, now: DateTime<Utc>, lang: Language) -> Div {
    div()
        .py(px(9.0))
        .flex()
        .flex_col()
        .gap(px(2.0))
        .child(heading(&section.title))
        .children(
            section
                .accounts
                .iter()
                .map(|account| account_view(account, style, now, lang)),
        )
}

fn rule() -> Div {
    div().w_full().h(px(1.0)).bg(white(0.12))
}

/// Sections under each other with a line between them.
fn stack(sections: &[Section], style: Style, now: DateTime<Utc>, lang: Language) -> Div {
    let mut out = div().flex().flex_col();
    for (index, section) in sections.iter().enumerate() {
        if index > 0 {
            out = out.child(rule());
        }
        out = out.child(section_view(section, style, now, lang));
    }
    out
}

/// Large style: a provider with several accounts takes the full width with its
/// accounts side by side; the others share two columns below.
fn large_body(sections: Vec<Section>, now: DateTime<Utc>, lang: Language) -> (Div, f32) {
    let (wide, narrow): (Vec<Section>, Vec<Section>) =
        sections.into_iter().partition(|s| s.accounts.len() > 1);
    if wide.is_empty() && narrow.len() <= 1 {
        return (stack(&narrow, Style::Large, now, lang), LARGE_ONE_W);
    }
    let column = (LARGE_W - 2.0 * (PAD_X + BORDER) - COLUMN_GAP) / 2.0;
    let mut out = div().flex().flex_col();
    let mut first = true;
    for section in &wide {
        if !first {
            out = out.child(rule());
        }
        first = false;
        let grid =
            div()
                .flex()
                .flex_wrap()
                .gap_x(px(COLUMN_GAP))
                .children(section.accounts.iter().map(|account| {
                    account_view(account, Style::Large, now, lang)
                        .flex_none()
                        .w(px(column))
                }));
        out = out.child(
            div()
                .py(px(9.0))
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(heading(&section.title))
                .child(grid),
        );
    }
    if !narrow.is_empty() {
        if !first {
            out = out.child(rule());
        }
        let [left, right] = columns(narrow);
        out = out.child(
            div()
                .flex()
                .items_start()
                .gap(px(COLUMN_GAP))
                .child(
                    stack(&left, Style::Large, now, lang)
                        .flex_none()
                        .w(px(column)),
                )
                .child(
                    stack(&right, Style::Large, now, lang)
                        .flex_none()
                        .w(px(column)),
                ),
        );
    }
    (out, LARGE_W)
}

pub struct Widget {
    config: Config,
    settings: Settings,
    loading: bool,
    changed_again: bool,
    opened_at: Instant,
    last_origin: Option<(f32, f32)>,
    save_gen: u64,
    _bounds: Option<gpui::Subscription>,
}

impl Widget {
    fn new(config: Config, settings: Settings) -> Self {
        Self {
            config,
            settings,
            loading: false,
            changed_again: false,
            opened_at: Instant::now(),
            last_origin: None,
            save_gen: 0,
            _bounds: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn for_test(style: Style) -> Self {
        let config = Config {
            style,
            ..Config::default()
        };
        Self::new(config, Settings::load())
    }

    /// Re-reads settings off the UI thread, then redraws; one load at a time.
    fn reload(&mut self, cx: &mut Context<Self>) {
        if self.loading {
            self.changed_again = true;
            return;
        }
        self.loading = true;
        cx.spawn(async move |this, cx| {
            let settings = cx
                .background_executor()
                .spawn(async { Settings::load() })
                .await;
            this.update(cx, |this, cx| {
                this.loading = false;
                this.settings = settings;
                cx.notify();
                if std::mem::take(&mut this.changed_again) {
                    this.reload(cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Remembers where the user dragged the widget.
    fn on_bounds(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if crate::proof_origin().is_some() {
            return;
        }
        let origin = window.bounds().origin;
        let now = (f32::from(origin.x), f32::from(origin.y));
        let moved = self.last_origin != Some(now);
        self.last_origin = Some(now);
        if !moved || self.opened_at.elapsed() < SETTLE {
            return;
        }
        self.save_gen += 1;
        let ticket = self.save_gen;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SAVE_DEBOUNCE).await;
            this.update(cx, |this, _| {
                if this.save_gen == ticket {
                    this.config.x = Some(now.0);
                    this.config.y = Some(now.1);
                    save(&this.config);
                }
            })
            .ok();
        })
        .detach();
    }

    /// One small text button of the header strip.
    fn choice(
        &self,
        id: &'static str,
        text: &'static str,
        name: &'static str,
        on: bool,
        cx: &mut Context<Self>,
        edit: fn(&mut Config),
    ) -> AnyElement {
        div()
            .id(id)
            .focus_ring(crate::theme::DARK.accent)
            .role(Role::Button)
            .aria_label(name)
            .aria_toggled(if on { Toggled::True } else { Toggled::False })
            .flex_none()
            .px(px(8.0))
            .py(px(2.0))
            .rounded(px(5.0))
            .cursor_pointer()
            .text_size(px(12.0))
            .line_height(px(16.0))
            .text_color(rgb(if on { TEXT } else { MUTED }))
            .when(on, |d| d.bg(white(0.14)))
            .hover(|d| d.bg(white(0.2)))
            .child(text)
            // `change` updates this window, so it runs after this update ends.
            .on_press(cx.listener(move |_, _, _, cx| cx.defer(move |cx| change(edit, cx))))
            .into_any_element()
    }

    fn header(&self, cx: &mut Context<Self>) -> Div {
        let style = self.config.style;
        div()
            .flex()
            .items_center()
            .gap(px(4.0))
            .h(px(30.0))
            .child(
                div()
                    .id("widget-move")
                    .role(Role::Group)
                    .aria_label("Move widget")
                    .flex_1()
                    .h_full()
                    .flex()
                    .items_center()
                    .child(small("Usage"))
                    // Windows runs its own move loop from a caption area.
                    .window_control_area(WindowControlArea::Drag),
            )
            .child(self.choice(
                "widget-large",
                "Large",
                "Large style",
                style == Style::Large,
                cx,
                |c| c.style = Style::Large,
            ))
            .child(self.choice(
                "widget-compact",
                "Compact",
                "Compact style",
                style == Style::Compact,
                cx,
                |c| c.style = Style::Compact,
            ))
            .child(div().flex_none().w(px(1.0)).h(px(14.0)).bg(white(0.2)))
            .child(self.choice(
                "widget-on-top",
                "On top",
                "Keep above other windows",
                self.config.on_top,
                cx,
                |c| c.on_top = !c.on_top,
            ))
            .child(
                self.choice("widget-hide", "×", "Hide widget", false, cx, |c| {
                    c.enabled = false
                }),
            )
    }
}

impl Render for Widget {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = Utc::now();
        let lang = self.settings.ui_language;
        let sections = {
            let others = cx
                .try_global::<OtherClaude>()
                .map_or(&[][..], |others| &others.0);
            sections(&crate::store(cx).read(cx).providers, others, &self.settings)
        };
        let (body, width) = if sections.is_empty() {
            (
                div().py(px(12.0)).child(small("Loading usage…")),
                LARGE_ONE_W,
            )
        } else {
            match self.config.style {
                Style::Large => large_body(sections, now, lang),
                Style::Compact => (stack(&sections, Style::Compact, now, lang), COMPACT_W),
            }
        };

        let viewport = window.viewport_size();
        let on_top = self.config.on_top;
        // The window follows the card's height and the style's width.
        let measure = canvas(
            move |bounds, window, cx| {
                let off = |a: Pixels, b: Pixels| (f32::from(a) - f32::from(b)).abs() > 1.0;
                if off(bounds.size.width, viewport.width)
                    || off(bounds.size.height, viewport.height)
                {
                    window.resize(bounds.size);
                    place_in_stack(window, on_top, cx);
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();

        let card = div()
            .w(px(width))
            .flex()
            .flex_col()
            .px(px(PAD_X))
            .pt(px(4.0))
            .pb(px(8.0))
            .rounded(px(12.0))
            .border(px(BORDER))
            .border_color(white(0.1))
            .bg(rgba(0x1c1c_1ef5))
            .font_family(crate::FONT)
            .text_color(rgb(TEXT))
            .child(self.header(cx))
            .child(body);
        // Measured around the card, so its border counts too.
        div()
            .focus_nav()
            .size_full()
            .flex()
            .items_start()
            .child(div().relative().flex_none().child(card).child(measure))
    }
}

// ── The window ────────────────────────────────────────────────────────

struct WidgetWindow {
    handle: Option<WindowHandle<Widget>>,
    opening: bool,
}
impl gpui::Global for WidgetWindow {}

fn handle(cx: &App) -> Option<WindowHandle<Widget>> {
    cx.try_global::<WidgetWindow>().and_then(|w| w.handle)
}

/// Above every window, or part of the desktop. A window owned by the desktop's
/// own window sits right above the wallpaper and icons, under every app, and
/// Show Desktop does not hide it.
#[cfg(windows)]
fn place_in_stack(window: &Window, on_top: bool, cx: &mut App) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{
        FindWindowW, GWL_EXSTYLE, GWLP_HWNDPARENT, GetWindowLongPtrW, HWND_BOTTOM, HWND_NOTOPMOST,
        HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetWindowLongPtrW, SetWindowPos,
        WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    };
    use windows::core::{PCWSTR, w};
    let Some(hwnd) = crate::window_place::raw_hwnd(window) else {
        return;
    };
    // SetWindowPos sends messages to the window, so it waits for this update to end.
    cx.spawn(async move |_| {
        let hwnd = HWND(hwnd as *mut core::ffi::c_void);
        let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
        // SAFETY: plain Win32 calls on this process's own window; a window that
        // closed meanwhile makes them fail without effect.
        unsafe {
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE)
                | (WS_EX_NOACTIVATE.0 | WS_EX_TOOLWINDOW.0) as isize;
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex);
            if on_top {
                SetWindowLongPtrW(hwnd, GWLP_HWNDPARENT, 0);
                let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, flags);
            } else {
                let desktop = FindWindowW(w!("Progman"), PCWSTR::null()).unwrap_or_default();
                SetWindowLongPtrW(hwnd, GWLP_HWNDPARENT, desktop.0 as isize);
                let _ = SetWindowPos(hwnd, Some(HWND_NOTOPMOST), 0, 0, 0, 0, flags);
                let _ = SetWindowPos(hwnd, Some(HWND_BOTTOM), 0, 0, 0, 0, flags);
            }
        }
    })
    .detach();
}

#[cfg(not(windows))]
fn place_in_stack(_: &Window, _: bool, _: &mut App) {}

/// The saved spot when its middle is on a display, else the top right corner.
fn origin(config: &Config, w: f32, h: f32, cx: &App) -> gpui::Point<Pixels> {
    if let Some(p) = crate::proof_origin() {
        return p;
    }
    if let (Some(x), Some(y)) = (config.x, config.y)
        && cx.displays().iter().any(|d| {
            d.bounds()
                .contains(&point(px(x + w / 2.0), px(y + h.min(200.0) / 2.0)))
        })
    {
        return point(px(x), px(y));
    }
    cx.primary_display().map_or(point(px(0.0), px(0.0)), |d| {
        let b = d.bounds();
        point(
            b.origin.x + b.size.width - px(w + 24.0),
            b.origin.y + px(24.0),
        )
    })
}

/// Opens the widget when it is switched on, and brings it back if Windows
/// destroyed it: a restarted Explorer takes the windows its desktop owned along.
pub(crate) fn start(cx: &mut App) {
    open(cx);
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(TICK).await;
            cx.update(|cx| {
                let alive =
                    handle(cx).is_some_and(|h| h.update(cx, |_, _, cx| cx.notify()).is_ok());
                if !alive && let Some(w) = cx.try_global::<WidgetWindow>() {
                    let opening = w.opening;
                    cx.set_global(WidgetWindow {
                        handle: None,
                        opening,
                    });
                }
                if !alive {
                    open(cx);
                }
            });
        }
    })
    .detach();
}

fn open(cx: &mut App) {
    let config = config();
    let busy = cx
        .try_global::<WidgetWindow>()
        .is_some_and(|w| w.opening || w.handle.is_some());
    if busy || !config.enabled {
        return;
    }
    cx.set_global(WidgetWindow {
        handle: None,
        opening: true,
    });
    let (w, h) = match config.style {
        Style::Large => (LARGE_W, 460.0),
        Style::Compact => (COMPACT_W, 460.0),
    };
    let bounds = gpui::Bounds::new(origin(&config, w, h, cx), size(px(w), px(h)));
    let settings = Settings::load();
    let opened = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: None,
            kind: WindowKind::PopUp,
            focus: false,
            show: true,
            is_resizable: false,
            is_minimizable: false,
            window_background: WindowBackgroundAppearance::Transparent,
            ..Default::default()
        },
        move |window, cx| {
            place_in_stack(window, config.on_top, cx);
            crate::window_place::pin_origin(window, bounds.origin, cx);
            let view = cx.new(|cx| {
                cx.observe(&crate::store(cx), |this: &mut Widget, _, cx| {
                    this.reload(cx)
                })
                .detach();
                Widget::new(config, settings)
            });
            view.update(cx, |this, cx| {
                this._bounds = Some(
                    cx.observe_window_bounds(window, |this: &mut Widget, window, cx| {
                        this.on_bounds(window, cx)
                    }),
                );
            });
            view
        },
    );
    cx.spawn(async move |cx| {
        let opened = opened.await;
        cx.update(|cx| {
            let handle = match opened {
                Ok(handle) => Some(handle),
                Err(error) => {
                    eprintln!("widget: {error:#}");
                    None
                }
            };
            cx.set_global(WidgetWindow {
                handle,
                opening: false,
            });
        })
    })
    .detach();
}

fn close(cx: &mut App) {
    if let Some(open) = handle(cx) {
        let _ = open.update(cx, |_, window, _| window.remove_window());
    }
    cx.set_global(WidgetWindow {
        handle: None,
        opening: false,
    });
}

#[cfg(test)]
mod tests;
