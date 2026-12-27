//! The card that opens under a float bar pill while the mouse rests on it:
//! every window of that account with what is left and when it resets. The bar
//! window is only as big as its pills, so the card is a window of its own. It
//! never takes the focus and goes when the mouse leaves the pill.
use super::*;
use crate::widget::{self, Account, Line};
use chrono::{DateTime, Datelike, Local, Timelike, Utc};
use codexbar::core::format_countdown_until;
use codexbar::locale::dates;
use gpui::{Bounds, Div, Task, relative};
use std::cell::RefCell;
use std::rc::Rc;

/// How long the mouse rests on a pill before its card opens.
const DELAY: Duration = Duration::from_millis(150);
/// How often an open card checks that the mouse is still on its pill.
const POLL: Duration = Duration::from_millis(80);
/// Checks between two redraws of the countdowns.
const POLLS_PER_REDRAW: u32 = 250;
const WIDTH: f32 = 320.0;
const GAP: f32 = 4.0;

/// Which pill the mouse is on.
#[derive(Default)]
pub(super) struct Hover {
    /// Where each pill was last drawn, in window coordinates.
    pub(super) places: Rc<RefCell<Vec<Bounds<Pixels>>>>,
    pub(super) pill: Option<usize>,
    /// Counts changes of `pill`; a card belongs to one of them.
    ticket: u64,
}

fn pill_at(places: &[Bounds<Pixels>], at: gpui::Point<Pixels>) -> Option<usize> {
    places.iter().position(|b| b.contains(&at))
}

impl FloatBar {
    /// Follows the mouse: opens the card of the pill it moved to. The card's own
    /// task closes it once `ticket` moved on.
    pub(super) fn sync_hover(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Leaving the window sends no move, and over the drag handle Windows
        // owns the mouse, so the position alone does not say it left.
        let pill = window
            .is_window_hovered()
            .then(|| pill_at(&self.hover.places.borrow(), window.mouse_position()))
            .flatten();
        if pill == self.hover.pill {
            return;
        }
        self.hover.pill = pill;
        self.hover.ticket += 1;
        cx.notify();
        if pill.is_some() {
            self.show_card(self.hover.ticket, window, cx);
        }
    }

    fn holds(&mut self, ticket: u64, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.sync_hover(window, cx);
        self.hover.ticket == ticket
    }

    fn show_card(&self, ticket: u64, window: &Window, cx: &mut Context<Self>) {
        // Asked by its window: `update_in` follows the window an entity was last
        // used in, which is lost now and then when a card closes.
        let Some(bar) = window.window_handle().downcast::<FloatBar>() else {
            return;
        };
        cx.spawn(async move |_, cx| {
            cx.background_executor().timer(DELAY).await;
            let opening = bar.update(cx, |this, window, cx| {
                this.holds(ticket, window, cx)
                    .then(|| this.open_card(window, cx))
                    .flatten()
            });
            let Ok(Some(opening)) = opening else {
                return;
            };
            let Some(card) = opening.await else {
                return;
            };
            let mut polls = 0;
            // An error means the bar itself closed.
            while bar
                .update(cx, |this, window, cx| this.holds(ticket, window, cx))
                .unwrap_or(false)
            {
                polls += 1;
                if polls % POLLS_PER_REDRAW == 0 {
                    let _ = card.update(cx, |_, _, cx| cx.notify());
                }
                cx.background_executor().timer(POLL).await;
            }
            let _ = card.update(cx, |_, window, _| window.remove_window());
        })
        .detach();
    }

    fn open_card(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<Task<Option<WindowHandle<HoverCard>>>> {
        let index = self.hover.pill?;
        let pill = *self.hover.places.borrow().get(index)?;
        let bar = window.bounds();
        let view = HoverCard {
            settings: self.settings.clone(),
            pill: index,
        };
        let height = view.content(cx).map(|p| height(&p))?;
        let display = window.display(cx)?;
        let origin = place(
            bar,
            pill,
            size(px(WIDTH), px(height)),
            display.visible_bounds(),
            self.settings.float_bar_orientation == "vertical",
        );
        let opened = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    origin,
                    size(px(WIDTH), px(height)),
                ))),
                display_id: Some(display.id()),
                titlebar: None,
                kind: WindowKind::PopUp,
                focus: false,
                show: true,
                is_movable: false,
                is_resizable: false,
                is_minimizable: false,
                window_background: WindowBackgroundAppearance::Transparent,
                ..Default::default()
            },
            move |window, cx| {
                set_native_styles(window, false);
                crate::window_place::pin_origin(window, origin, cx);
                cx.new(|cx| {
                    cx.observe(&crate::store(cx), |_: &mut HoverCard, _, cx| cx.notify())
                        .detach();
                    view
                })
            },
        );
        Some(cx.spawn(async move |_, _| match opened.await {
            Ok(card) => Some(card),
            Err(e) => {
                eprintln!("floatbar card: {e:#}");
                None
            }
        }))
    }
}

/// Under the pill, or above the bar when the screen ends there; beside a
/// vertical bar. Always whole on the screen.
fn place(
    bar: Bounds<Pixels>,
    pill: Bounds<Pixels>,
    card: gpui::Size<Pixels>,
    screen: Bounds<Pixels>,
    vertical: bool,
) -> gpui::Point<Pixels> {
    let (gap, pad) = (px(GAP), px(PAD));
    // After the bar unless only the side before it has the room.
    let beside = |start: Pixels, end: Pixels, len: Pixels, limit: Pixels| {
        if end + gap + len > limit {
            start - gap - len
        } else {
            end + gap
        }
    };
    let (x, y) = if vertical {
        let x = beside(bar.left(), bar.right() - pad, card.width, screen.right());
        (x, bar.top() + pill.top())
    } else {
        let y = beside(bar.top(), bar.bottom() - pad, card.height, screen.bottom());
        (bar.left() + pill.left(), y)
    };
    let fit = |v: Pixels, low: Pixels, high: Pixels| v.min(high).max(low);
    point(
        fit(x, screen.left(), screen.right() - card.width),
        fit(y, screen.top(), screen.bottom() - card.height),
    )
}

const HEADER_H: f32 = 22.0;
const LINE_GAP: f32 = 10.0;
const LINE_H: f32 = 18.0 + 5.0 + 8.0 + 4.0 + 22.0;
const NOTE_H: f32 = 34.0;
const PAD_Y: f32 = 12.0;

/// The card's height, from the fixed heights of its parts.
fn height(pill: &Pill) -> f32 {
    let notes = usize::from(note(&pill.account).is_some());
    let lines: f32 = pill
        .account
        .lines
        .iter()
        .map(|line| LINE_GAP + if line.money { 18.0 + 18.0 } else { LINE_H })
        .sum();
    // The border is 1 px on each side.
    2.0 + 2.0 * PAD_Y + HEADER_H + lines + notes as f32 * (LINE_GAP + NOTE_H)
}

/// The text of a card without usage, or the error above the last known usage.
fn note(account: &Account) -> Option<String> {
    account
        .error
        .clone()
        .or_else(|| account.lines.is_empty().then(|| "No usage yet".to_string()))
}

/// "Mon 28 Dec, 1:30 AM"; other languages keep their own date order.
fn reset_text(target: DateTime<Utc>, lang: Language) -> String {
    let t = target.with_timezone(&Local);
    let clock = dates::clock_time(lang, t.hour(), t.minute());
    if lang == Language::English {
        return format!("{}, {clock}", t.format("%a %-d %b"));
    }
    format!(
        "{} {}, {clock}",
        dates::short_weekday(lang, t.weekday()),
        dates::short_date(lang, t.month(), t.day(), None)
    )
}

fn text(size: f32, line: f32) -> Div {
    div().text_size(px(size)).line_height(px(line))
}

fn line_view(line: &Line, provider: &str, now: DateTime<Utc>, lang: Language) -> Div {
    let value = if line.suffix.is_empty() {
        line.value.clone()
    } else {
        format!("{} {}", line.value, line.suffix)
    };
    let head = div()
        .flex()
        .justify_between()
        .gap(px(8.0))
        .child(
            text(13.0, 18.0)
                .min_w_0()
                .truncate()
                .child(line.label.clone()),
        )
        .child(
            text(13.0, 18.0)
                .flex_none()
                .font_weight(FontWeight::BOLD)
                .text_color(rgb(widget::ink(line)))
                .child(value),
        );
    let out = div().mt(px(LINE_GAP)).flex().flex_col().flex_none();
    if line.money {
        let when = if provider == "deepseek" {
            "Pay as you go, no reset"
        } else {
            "No reset time"
        };
        return out
            .child(head)
            .child(widget::small(when).line_height(px(18.0)));
    }
    let when = match line.resets_at {
        Some(at) => div()
            .flex()
            .justify_between()
            .items_baseline()
            .child(
                text(16.0, 22.0)
                    .font_weight(FontWeight::BOLD)
                    .child(reset_text(at, lang)),
            )
            .child(widget::small(format!("in {}", format_countdown_until(at, now))).flex_none()),
        None => div().child(widget::small("Starts when you use it")),
    };
    out.child(head)
        .child(div().h(px(5.0)))
        .child(widget::bar(line))
        .child(div().h(px(4.0)))
        .child(when.h(px(22.0)))
}

pub(super) struct HoverCard {
    settings: Settings,
    pill: usize,
}

impl HoverCard {
    fn content(&self, cx: &App) -> Option<Pill> {
        current_pills(&self.settings, cx).into_iter().nth(self.pill)
    }
}

impl Render for HoverCard {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let lang = self.settings.ui_language;
        let Some(pill) = self.content(cx) else {
            return div();
        };
        let now = Utc::now();
        let header = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(8.0))
            .h(px(HEADER_H))
            .child(logo(&pill.id, 15.0))
            .child(
                text(14.0, 20.0)
                    .flex_none()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(pill.title()),
            )
            .children(pill.account.name.clone().map(|email| {
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .justify_end()
                    .child(widget::small(email).truncate())
            }));
        div().size_full().child(
            div()
                .w(relative(1.0))
                .h_full()
                .flex()
                .flex_col()
                .overflow_hidden()
                .px(px(14.0))
                .py(px(PAD_Y))
                .rounded(px(10.0))
                .border_1()
                .border_color(hex_alpha(0xffffff, 0.16))
                .bg(rgba(0x1f21_26ff))
                .font_family(crate::FONT)
                .text_color(rgb(widget::TEXT))
                .child(header)
                .children(note(&pill.account).map(|note| {
                    widget::small(note)
                        .mt(px(LINE_GAP))
                        .h(px(NOTE_H))
                        .flex_none()
                        .line_clamp(2)
                        .when(pill.account.error.is_some(), |d| {
                            d.text_color(rgb(crate::theme::DARK.error_row))
                        })
                }))
                .children(
                    pill.account
                        .lines
                        .iter()
                        .map(|line| line_view(line, &pill.id, now, lang)),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(x), px(y)), size(px(w), px(h)))
    }

    #[test]
    fn the_card_stays_on_the_screen_and_off_the_bar() {
        let screen = rect(0.0, 0.0, 1920.0, 1040.0);
        let card = size(px(320.0), px(160.0));
        let pill = rect(70.0, 4.0, 50.0, 18.0);
        let at = |bar, vertical| {
            let p = place(bar, pill, card, screen, vertical);
            (f32::from(p.x), f32::from(p.y))
        };
        // Under its pill.
        assert_eq!(at(rect(500.0, 8.0, 300.0, 26.0), false), (570.0, 34.0));
        // Above a bar at the bottom, and never past the right edge.
        assert_eq!(at(rect(500.0, 1000.0, 300.0, 26.0), false), (570.0, 836.0));
        assert_eq!(at(rect(1620.0, 8.0, 300.0, 26.0), false), (1600.0, 34.0));
        // Beside a vertical bar, on the side with room.
        assert_eq!(at(rect(100.0, 200.0, 80.0, 200.0), true), (180.0, 204.0));
        assert_eq!(at(rect(1840.0, 200.0, 80.0, 200.0), true), (1516.0, 204.0));
    }

    #[test]
    fn the_mouse_finds_its_pill() {
        let places = [rect(20.0, 4.0, 40.0, 18.0), rect(64.0, 4.0, 40.0, 18.0)];
        assert_eq!(pill_at(&places, point(px(30.0), px(10.0))), Some(0));
        assert_eq!(pill_at(&places, point(px(70.0), px(10.0))), Some(1));
        assert_eq!(pill_at(&places, point(px(62.0), px(10.0))), None);
    }

    #[test]
    fn the_reset_names_weekday_date_and_time() {
        let local = chrono::TimeZone::with_ymd_and_hms(&Local, 2026, 12, 28, 1, 30, 0).unwrap();
        assert_eq!(
            reset_text(local.with_timezone(&Utc), Language::English),
            "Mon 28 Dec, 1:30 AM"
        );
    }
}
