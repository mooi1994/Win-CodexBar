//! Per-provider switch for the upcoming-reset reminder. It is on unless switched
//! off here; Settings > Notifications holds the switch for all providers, and
//! this one is dimmed while that one or all alerts are off.
use super::*;

/// Saves the switch for the provider on screen.
fn set_enabled(this: &mut SettingsView, on: bool, cx: &mut Context<SettingsView>) {
    let Some(id) = this
        .nav
        .provider
        .as_deref()
        .and_then(ProviderId::from_cli_name)
    else {
        return;
    };
    this.update(cx, |s| s.set_provider_upcoming_reset_enabled(id, on));
}

impl SettingsView {
    pub(crate) fn prov_upcoming_reset(&self, id: ProviderId, cx: &mut Context<Self>) -> Div {
        let s = &self.settings;
        let muted = !s.show_notifications || !s.upcoming_reset_notifications_enabled;
        let label = self.t(K::UpcomingResetNotifications);
        let control = disabled_if(muted, || {
            self.toggle(
                "provider-upcoming-reset",
                label.clone(),
                s.provider_upcoming_reset_enabled(id),
                set_enabled,
                cx,
            )
        });
        Self::group(
            None,
            vec![Self::field(
                label.clone(),
                Some(self.t(K::UpcomingResetNotificationsHelper)),
                control,
            )],
            None,
        )
    }
}
