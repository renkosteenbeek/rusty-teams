use chrono::{Local, Utc};
use gpui_kit::assets::IconName;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::{
    Side,
    button::{Button, ButtonVariants as _},
    h_flex,
    menu::{DropdownMenu as _, PopupMenu, PopupMenuItem},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use teams_core::{ForcedAvailability, ForcedKind, PresenceStatus, WorkLocationKind};

use super::avatar::{person_avatar, status_glyph, with_presence, with_presence_badge};
use super::widgets::{count_badge, menu_icon, symbol};
use crate::account_actions::AccountSection;
use crate::app_state::AppState;
use crate::data::{Person, PresenceKind};
use crate::i18n::tr;
use crate::notify::pause;
use crate::org_actions::OrgRow;
use crate::own_status::{
    STATUS_CHOICES, STATUS_DURATIONS, StateSummary, StatusDuration, choice_label, duration_target,
    presence_kind_for, state_summary, work_location_label,
};
use crate::scope::AccountId;
use crate::settings_section::SettingsSection;
use crate::theme;

pub const MENU_WIDTH: f32 = 250.;
pub(crate) const TITLE_AVATAR_SIZE: f32 = 28.;
pub(crate) const OWN_AVATAR_DISC: &str = "shell/title-bar/own-status/avatar/disc";
pub(crate) const SETTINGS_MORE_TAG: &str = "shell/title-bar/settings-more";
const VIEW_ACCOUNT_URL: &str = "https://myaccount.microsoft.com";
const TITLE_PRESENCE_SIZE: f32 = 14.;
const HEADER_AVATAR_SIZE: f32 = 40.;
const PRESENCE_OVERHANG: f32 = 2.;
const TITLE_BUTTON_INSET: f32 = 2.;
const OWN_STATUS_BUTTON_SIZE: f32 =
    TITLE_AVATAR_SIZE + 2. * (PRESENCE_OVERHANG + TITLE_BUTTON_INSET);
const PRESENCE_ICON_SIZE: f32 = 14.;
const ICON_COLUMN: f32 = 16.;
const HEADER_INSET: f32 = 24.;

#[derive(Clone)]
struct MenuContext {
    app: Entity<AppState>,
    person: Person,
    email: String,
    note: Option<String>,
    status: PresenceStatus,
    own: StatusRow,
}

/// The status of one account, as its status row shows and sets it.
#[derive(Clone)]
struct StatusRow {
    app: Entity<AppState>,
    account: AccountId,
    status: PresenceStatus,
    summary: StateSummary,
}

impl StatusRow {
    fn of(app: &Entity<AppState>, state: &AppState, account: AccountId) -> StatusRow {
        let status = state
            .status_of(account)
            .map(|scope| scope.own_status.clone())
            .unwrap_or_default();
        let summary = state_summary(&status, state.own_presence_kind(account), &Local::now());
        StatusRow {
            app: app.clone(),
            account,
            status,
            summary,
        }
    }
}

/// The avatar of the account the window chrome belongs to, with that account's status.
pub fn own_status_button(app: &Entity<AppState>, state: &AppState) -> Option<AnyElement> {
    let account = state.chrome_account();
    let scope = state.status_of(account)?;
    let person = scope.directory.me.clone()?;
    let presence = scope.directory.presence_of(&person.user_id);
    let context = MenuContext {
        app: app.clone(),
        email: scope.own_email.clone(),
        note: scope.own_status.note.as_ref().map(|note| note.text.clone()),
        status: scope.own_status.clone(),
        own: StatusRow::of(app, state, account),
        person: person.clone(),
    };
    let avatar = with_presence_badge(
        person_avatar(
            &scope.directory,
            Some(&person.user_id),
            &person.display_name,
            TITLE_AVATAR_SIZE,
        ),
        presence,
        TITLE_AVATAR_SIZE,
        TITLE_PRESENCE_SIZE,
        theme::background(),
    )
    .debug_selector(|| OWN_AVATAR_DISC.into());
    let toggle = app.clone();
    Some(
        div()
            .debug_selector(|| "shell/title-bar/own-status".into())
            .flex_none()
            .child(
                Button::new("title-own-status")
                    .tooltip(version_tooltip())
                    .ghost()
                    .p_0()
                    .size(px(OWN_STATUS_BUTTON_SIZE))
                    .rounded_full()
                    .child(
                        div()
                            .debug_selector(|| "shell/title-bar/own-status/avatar".into())
                            .p(px(PRESENCE_OVERHANG))
                            .child(avatar),
                    )
                    .dropdown_menu_with_anchor(Anchor::TopRight, move |popup, window, cx| {
                        status_menu(popup, window, cx, &context)
                    })
                    .on_open_change(move |open, _, cx| {
                        let open = *open;
                        toggle.update(cx, |state, cx| state.set_status_menu_open(open, cx));
                    }),
            )
            .into_any_element(),
    )
}

fn version_tooltip() -> String {
    let build_id = crate::updater::running_version();
    format!(
        "{} {}\nBuild {build_id}",
        app_base::APP_NAME,
        crate::format::short_version(build_id, env!("CARGO_PKG_VERSION")),
    )
}

fn status_icon(kind: PresenceKind) -> gpui_kit::component::Icon {
    let (name, color) = status_glyph(kind).unwrap_or(("status_ring", theme::text_faint()));
    symbol(name, PRESENCE_ICON_SIZE, color)
}

fn header(context: &MenuContext, cx: &App) -> Div {
    let state = context.app.read(cx);
    let directory = &state
        .status_of(context.own.account)
        .unwrap_or_else(|| state.shown())
        .directory;
    let presence = directory.presence_of(&context.person.user_id);
    let avatar = with_presence(
        person_avatar(
            directory,
            Some(&context.person.user_id),
            &context.person.display_name,
            HEADER_AVATAR_SIZE,
        ),
        presence,
        HEADER_AVATAR_SIZE,
        theme::surface(),
    );
    let line = |text: String, color: Hsla| {
        div()
            .w_full()
            .truncate()
            .text_size(px(12.))
            .text_color(color)
            .child(text)
    };
    h_flex()
        .w(px(MENU_WIDTH - HEADER_INSET))
        .ml(px(-(ICON_COLUMN + 4.)))
        .py(px(6.))
        .gap(px(10.))
        .items_center()
        .child(avatar)
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .w_full()
                        .truncate()
                        .text_size(px(14.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::text())
                        .child(context.person.display_name.clone()),
                )
                .child(line(context.email.clone(), theme::text_muted()))
                .child(
                    h_flex()
                        .id("status-menu-view-account")
                        .gap(px(4.))
                        .items_center()
                        .cursor_pointer()
                        .text_size(px(12.))
                        .text_color(theme::text_soft())
                        .hover(|link| link.text_color(theme::accent_text()))
                        .child(tr("status_menu.view_account"))
                        .child(menu_icon(IconName::ExternalLink).size(px(12.)))
                        .on_click(|_, _, cx| app_base::open_link::open_url(cx, VIEW_ACCOUNT_URL)),
                )
                .children(
                    context
                        .note
                        .clone()
                        .map(|note| line(note, theme::text_soft())),
                ),
        )
}

/// One account keeps the status row of Teams under its orgs. Several accounts each get their own
/// status and status message rows in their section, as each account has its own presence.
fn status_menu(
    popup: PopupMenu,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
    context: &MenuContext,
) -> PopupMenu {
    let header_context = context.clone();
    let several = context.app.read(cx).accounts.list.len() > 1;
    let popup = popup
        .min_w(px(MENU_WIDTH))
        .item(PopupMenuItem::element(move |_, cx| {
            header(&header_context, cx)
        }))
        .separator();
    let popup = account_items(popup, &context.app, several, window, cx);
    if several {
        return popup
            .item(pause_item(&context.app, window, cx))
            .item(work_location_item(context, window, cx));
    }
    popup
        .item(status_item(&context.own, window, cx))
        .item(pause_item(&context.app, window, cx))
        .item(work_location_item(context, window, cx))
        .item(status_message_item(&context.app, context.own.account))
}

/// The status of one account, opening its choices.
fn status_item(row: &StatusRow, window: &mut Window, cx: &mut Context<PopupMenu>) -> PopupMenuItem {
    let label = match &row.summary.until {
        Some(until) => format!("{} {until}", row.summary.label),
        None => row.summary.label.to_owned(),
    };
    let submenu_row = row.clone();
    let submenu = PopupMenu::build(window, cx, move |menu, window, cx| {
        state_menu(menu, window, cx, &submenu_row)
    });
    PopupMenuItem::submenu(label, submenu).icon(status_icon(row.summary.presence))
}

fn status_message_item(app: &Entity<AppState>, account: AccountId) -> PopupMenuItem {
    let app = app.clone();
    PopupMenuItem::new(tr("status_menu.set_status_message"))
        .icon(menu_icon(IconName::Pencil))
        .on_click(move |_, _, cx| {
            app.update(cx, |state, cx| state.request_status_message(account, cx));
        })
}

/// "All accounts" first while the window holds more than one org, then one section per account,
/// headed by its email when there are several, with a row per org: the shown one checked, the
/// others with their count of chats with unread messages or the sign-in they wait for. Picking one
/// shows it in place. With several accounts each section also holds that account's status rows.
/// "Add account" ends the list where every account can get a browser of its own.
fn account_items(
    popup: PopupMenu,
    app: &Entity<AppState>,
    several: bool,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let state = app.read(cx);
    let sections = state.account_sections();
    let can_add = state.can_add_account();
    let all = state.offers_all_view().then(|| state.view.is_all());
    let rows: Vec<Option<StatusRow>> = sections
        .iter()
        .map(|section| several.then(|| StatusRow::of(app, state, section.account)))
        .collect();
    let mut popup = popup;
    if let Some(shown) = all {
        popup = popup.item(all_accounts_item(app, shown)).separator();
    }
    let mut listed = false;
    for (section, row) in sections.into_iter().zip(rows) {
        if listed && section.title.is_some() {
            popup = popup.separator();
        }
        listed |= section.title.is_some()
            || section.other_user
            || section.removable
            || !section.orgs.is_empty();
        popup = account_section(popup, app, section, row, window, cx);
    }
    if can_add {
        if listed {
            popup = popup.separator();
        }
        let app = app.clone();
        popup = popup.item(
            PopupMenuItem::new(tr("status_menu.add_account"))
                .icon(menu_icon(IconName::UserPlus))
                .on_click(move |_, _, cx| {
                    app.update(cx, |state, cx| state.add_account(cx));
                }),
        );
        listed = true;
    }
    if listed { popup.separator() } else { popup }
}

fn account_section(
    popup: PopupMenu,
    app: &Entity<AppState>,
    section: AccountSection,
    status: Option<StatusRow>,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let mut popup = match &section.title {
        Some(title) => popup.item(PopupMenuItem::label(title.clone())),
        None => popup,
    };
    if section.other_user {
        popup = popup.item(other_user_item(section.account));
    }
    for row in section.orgs {
        popup = popup.item(org_item(app, row));
    }
    if let Some(status) = status {
        popup = popup
            .item(status_item(&status, window, cx))
            .item(status_message_item(app, section.account));
    }
    if section.removable {
        let app = app.clone();
        let account = section.account;
        let title = section.title.unwrap_or_default();
        popup = popup.item(
            PopupMenuItem::new(tr("status_menu.remove_account"))
                .icon(menu_icon(IconName::Trash))
                .on_click(move |_, window, cx| {
                    confirm_remove_account(&app, account, &title, window, cx);
                }),
        );
    }
    popup
}

/// The account's browser is signed in as another user; on Linux and macOS the row opens the
/// account's sign-in window to change that.
fn other_user_item(account: AccountId) -> PopupMenuItem {
    let item =
        PopupMenuItem::new(tr("status_menu.other_user")).icon(menu_icon(IconName::TriangleAlert));
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        item.on_click(move |_, _, _| {
            crate::linux_browser::request_login_window(account, None, true);
        })
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = account;
        item.disabled(true)
    }
}

/// Every org of every account in one window: an extra of Rusty Teams beside the per-org view.
fn all_accounts_item(app: &Entity<AppState>, shown: bool) -> PopupMenuItem {
    let app = app.clone();
    PopupMenuItem::element(|_, _| {
        v_flex()
            .w_full()
            .min_w_0()
            .child(div().truncate().child(tr("status_menu.all_accounts")))
            .child(
                div()
                    .truncate()
                    .text_xs()
                    .text_color(theme::text_muted())
                    .child(tr("status_menu.all_accounts_detail")),
            )
    })
    .checked(shown)
    .on_click(move |_, _, cx| {
        app.update(cx, |state, cx| state.show_all(cx));
    })
}

fn org_item(app: &Entity<AppState>, row: OrgRow) -> PopupMenuItem {
    let app = app.clone();
    let label = if row.guest {
        tr("status_menu.guest_org").replace("%{name}", &row.name)
    } else {
        row.name.clone()
    };
    let (unread, needs_sign_in, shown) = (row.unread, row.needs_sign_in, row.shown);
    PopupMenuItem::element(move |_, _| {
        h_flex()
            .w_full()
            .gap(px(8.))
            .items_center()
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(div().truncate().child(label.clone()))
                    .when(needs_sign_in, |column| {
                        column.child(
                            div()
                                .truncate()
                                .text_xs()
                                .text_color(theme::text_muted())
                                .child(tr("status_menu.org_needs_sign_in")),
                        )
                    }),
            )
            .when(unread > 0, |row| {
                row.child(count_badge(unread.min(u32::MAX as usize) as u32, false))
            })
    })
    .checked(shown)
    .on_click(move |_, _, cx| {
        app.update(cx, |state, cx| state.show_scope(&row.key, cx));
    })
}

fn confirm_remove_account(
    app: &Entity<AppState>,
    account: AccountId,
    title: &str,
    window: &mut Window,
    cx: &mut App,
) {
    let app = app.clone();
    let heading = tr("accounts.remove_title").replace("%{account}", title);
    window.open_alert_dialog(cx, move |alert, _, _| {
        let app = app.clone();
        let cancel = Button::new("remove-account-cancel")
            .label(tr("common.cancel"))
            .on_click(|_, window, cx| window.close_dialog(cx));
        let remove = Button::new("remove-account-confirm")
            .label(tr("common.remove"))
            .danger()
            .on_click(move |_, window, cx| {
                app.update(cx, |state, cx| state.remove_account(account, cx));
                window.close_dialog(cx);
            });
        alert
            .title(heading.clone())
            .description(tr("accounts.remove_text"))
            .footer(DialogFooter::new().child(cancel).child(remove))
            .on_ok(|_, _, _| false)
    });
}

fn pause_item(
    app: &Entity<AppState>,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenuItem {
    let paused_until = app.read(cx).notifications_paused_until;
    let paused = pause::is_paused(paused_until, Utc::now());
    let label = pause::menu_label(paused_until, Local::now());
    let app = app.clone();
    let submenu = PopupMenu::build(window, cx, move |menu, _, _| {
        let resume_app = app.clone();
        let menu = STATUS_DURATIONS.iter().fold(menu, |menu, duration| {
            let app = app.clone();
            let duration = *duration;
            menu.item(
                PopupMenuItem::new(duration.label()).on_click(move |_, _, cx| {
                    let until = duration.expires_at(Local::now());
                    app.update(cx, |state, cx| state.pause_notifications(until, cx));
                }),
            )
        });
        if !paused {
            return menu;
        }
        menu.separator().item(
            PopupMenuItem::new(tr("status_menu.resume_notifications"))
                .icon(menu_icon(IconName::BellRing))
                .on_click(move |_, _, cx| {
                    resume_app.update(cx, |state, cx| state.resume_notifications(cx));
                }),
        )
    });
    PopupMenuItem::submenu(label, submenu).icon(menu_icon(if paused {
        IconName::BellOff
    } else {
        IconName::Bell
    }))
}

pub fn settings_more_button(app: &Entity<AppState>) -> AnyElement {
    let app = app.clone();
    div()
        .debug_selector(|| SETTINGS_MORE_TAG.into())
        .flex_none()
        .child(
            Button::new("title-settings-more")
                .ghost()
                .icon(IconName::Ellipsis)
                .tooltip(tr("shell.settings_and_more"))
                .dropdown_menu_with_anchor(Anchor::TopRight, move |popup, window, cx| {
                    settings_more_menu(popup, window, cx, &app)
                }),
        )
        .into_any_element()
}

fn settings_more_menu(
    popup: PopupMenu,
    _window: &mut Window,
    cx: &mut Context<PopupMenu>,
    app: &Entity<AppState>,
) -> PopupMenu {
    let settings_app = app.clone();
    let chat_list_app = app.clone();
    let translation_app = app.clone();
    let notification_app = app.clone();
    let call_app = app.clone();
    let zoom_app = app.clone();
    let ring_app = app.clone();
    let demo = app.read(cx).mode.demo;
    let popup = popup
        .min_w(px(MENU_WIDTH))
        .item(
            PopupMenuItem::new(tr("common.settings"))
                .icon(menu_icon(IconName::Settings))
                .on_click(move |_, _, cx| {
                    settings_app.update(cx, |state, cx| {
                        state.open_settings(SettingsSection::General, cx)
                    });
                }),
        )
        .separator()
        .item(
            PopupMenuItem::new(tr("status_menu.chat_list"))
                .icon(menu_icon(IconName::LayoutList))
                .on_click(move |_, _, cx| {
                    chat_list_app.update(cx, |state, cx| {
                        state.open_settings(SettingsSection::Chats, cx)
                    });
                }),
        )
        .item(
            PopupMenuItem::new(tr("status_menu.translation"))
                .icon(menu_icon(IconName::Languages))
                .on_click(move |_, _, cx| {
                    translation_app.update(cx, |state, cx| {
                        state.open_settings(SettingsSection::General, cx)
                    });
                }),
        )
        .item(
            PopupMenuItem::new(tr("status_menu.notification_settings"))
                .icon(menu_icon(IconName::Bell))
                .on_click(move |_, _, cx| {
                    notification_app.update(cx, |state, cx| {
                        state.open_settings(SettingsSection::Notifications, cx)
                    });
                }),
        )
        .item(
            PopupMenuItem::new(tr("status_menu.test_call"))
                .icon(menu_icon(IconName::Phone))
                .on_click(move |_, _, cx| {
                    call_app.update(cx, |state, cx| state.start_test_call(cx));
                }),
        )
        .item(PopupMenuItem::element(move |_, cx| {
            super::window_zoom::menu_row(&zoom_app, cx)
        }));
    if !demo {
        return popup;
    }
    popup.item(
        PopupMenuItem::new(tr("status_menu.simulate_incoming"))
            .icon(menu_icon(IconName::Phone))
            .on_click(move |_, _, cx| {
                ring_app.update(cx, |state, cx| state.demo_incoming_ring(cx));
            }),
    )
}

fn work_location_icon(kind: Option<WorkLocationKind>) -> gpui_kit::component::Icon {
    menu_icon(match kind {
        Some(WorkLocationKind::Office) => IconName::Building2,
        Some(WorkLocationKind::Remote) => IconName::House,
        None => IconName::MapPin,
    })
}

fn work_location_item(
    context: &MenuContext,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenuItem {
    let current = context.status.work_location;
    let app = context.app.clone();
    let submenu = PopupMenu::build(window, cx, move |menu, _, _| {
        let pick = |label: String, kind: WorkLocationKind| {
            let app = app.clone();
            PopupMenuItem::new(label)
                .icon(work_location_icon(Some(kind)))
                .on_click(move |_, _, cx| {
                    app.update(cx, |state, cx| state.set_own_work_location(Some(kind), cx));
                })
        };
        let clear_app = app.clone();
        let menu = menu
            .item(PopupMenuItem::label(tr("status_menu.work_location_today")))
            .item(pick(tr("status_menu.office"), WorkLocationKind::Office))
            .item(pick(tr("status_menu.remote"), WorkLocationKind::Remote));
        if current.is_none() {
            return menu;
        }
        menu.separator().item(
            PopupMenuItem::new(tr("status_menu.clear_work_location"))
                .icon(menu_icon(IconName::X))
                .on_click(move |_, _, cx| {
                    clear_app.update(cx, |state, cx| state.set_own_work_location(None, cx));
                }),
        )
    });
    PopupMenuItem::submenu(work_location_label(current), submenu)
        .icon(work_location_icon(current.map(|location| location.kind)))
}

fn state_menu(
    popup: PopupMenu,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
    row: &StatusRow,
) -> PopupMenu {
    let account = row.account;
    let current = row.status.forced.map(|forced| forced.kind);
    let mut popup = popup.check_side(Side::Right);
    for kind in STATUS_CHOICES {
        let app = row.app.clone();
        popup = popup.item(
            PopupMenuItem::new(choice_label(kind))
                .icon(status_icon(presence_kind_for(kind)))
                .checked(current == Some(kind))
                .on_click(move |_, _, cx| {
                    let forced = ForcedAvailability {
                        kind,
                        expires_at: None,
                    };
                    app.update(cx, |state, cx| {
                        state.set_own_availability(account, Some(forced), cx)
                    });
                }),
        );
    }
    let target = duration_target(&row.status);
    let app = row.app.clone();
    let durations = PopupMenu::build(window, cx, move |menu, _, _| {
        STATUS_DURATIONS.iter().fold(menu, |menu, duration| {
            menu.item(duration_item(&app, account, target, *duration))
        })
    });
    let reset_app = row.app.clone();
    popup
        .separator()
        .item(
            PopupMenuItem::submenu(tr("status_menu.duration"), durations)
                .icon(menu_icon(IconName::Clock))
                .disabled(target.is_none()),
        )
        .item(
            PopupMenuItem::new(tr("status_menu.reset_status"))
                .icon(menu_icon(IconName::RotateCcw))
                .on_click(move |_, _, cx| {
                    reset_app.update(cx, |state, cx| {
                        state.set_own_availability(account, None, cx)
                    });
                }),
        )
}

fn duration_item(
    app: &Entity<AppState>,
    account: AccountId,
    target: Option<ForcedKind>,
    duration: StatusDuration,
) -> PopupMenuItem {
    let app = app.clone();
    PopupMenuItem::new(duration.label())
        .disabled(target.is_none())
        .on_click(move |_, _, cx| {
            let Some(kind) = target else {
                return;
            };
            let forced = ForcedAvailability {
                kind,
                expires_at: Some(duration.expires_at(Local::now())),
            };
            app.update(cx, |state, cx| {
                state.set_own_availability(account, Some(forced), cx)
            });
        })
}
