use gpui_kit::component::v_flex;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use teams_core::{ChatSection, ChatSettingChange};

use super::account::{DENSITY, ENTER_KEY, Labeled, account_select, label_of};
use crate::app_state::AppState;
use crate::chat_settings_actions::{ChannelPostOrder, StatusIcons};
use crate::i18n::tr;
use crate::theme;
use crate::views::settings_rows::{Choice, caption, control_row, select, toggle_row};

const CHANNEL_POST_ORDER: [Labeled<ChannelPostOrder>; 2] = [
    Labeled {
        label: "settings.chats.channel_newest_first",
        value: ChannelPostOrder::NewestFirst,
    },
    Labeled {
        label: "settings.chats.channel_oldest_first",
        value: ChannelPostOrder::OldestFirst,
    },
];

const STATUS_ICONS: [Labeled<StatusIcons>; 2] = [
    Labeled {
        label: "settings.chats.status_icons_teams",
        value: StatusIcons::Teams,
    },
    Labeled {
        label: "settings.chats.status_icons_ticks",
        value: StatusIcons::Ticks,
    },
];

fn labeled_choices<T: PartialEq + Copy + 'static>(
    app: &Entity<AppState>,
    options: &'static [Labeled<T>],
    current: T,
    set: fn(&mut AppState, T, &mut Context<AppState>),
) -> Vec<Choice> {
    options
        .iter()
        .map(|option| {
            let (app, value) = (app.clone(), option.value);
            Choice::new(tr(option.label), value == current, move |cx| {
                app.update(cx, |state, cx| set(state, value, cx))
            })
        })
        .collect()
}

fn status_icons_row(app: &Entity<AppState>, current: StatusIcons) -> Div {
    control_row(
        tr("settings.chats.status_icons"),
        tr("settings.chats.status_icons_detail"),
        select(
            "settings-message-status-icons",
            label_of(&STATUS_ICONS, current),
            false,
            labeled_choices(app, &STATUS_ICONS, current, AppState::set_status_icons),
        ),
    )
}

pub fn render(app: &Entity<AppState>, cx: &App) -> Div {
    let state = app.read(cx);
    let combined = state.combined_chat_view();
    let show_chat_layout = state.mode.capabilities().teams_and_channels;
    let read_only = state.mode.read_only;
    let section_settings = &state.directory.section_settings;
    let message_previews = section_settings.enabled(ChatSection::MessagePreviews);
    let muted_section = section_settings.enabled(ChatSection::Muted);
    let settings = state.account_chat_settings();
    let markdown_mode = state.markdown_mode;
    let actions_on_right_click = state.actions_on_right_click;
    let actions_beside = state.actions_beside;
    let beside_app = app.clone();
    let show_quick_views = state.show_quick_views;
    let show_favorites = !state.directory.hide_favorites;
    let (copilot_app, show_copilot) = (app.clone(), state.show_copilot);
    let search_icon = state.filter_search_icon;
    let (quick_views_app, favorites_app, search_icon_app) = (app.clone(), app.clone(), app.clone());
    let channel_post_order = state.channel_post_order;
    let previews_app = app.clone();
    let (section_app, markdown_app, receipts_app, actions_app) =
        (app.clone(), app.clone(), app.clone(), app.clone());
    let channel_order_choices = labeled_choices(
        app,
        &CHANNEL_POST_ORDER,
        channel_post_order,
        AppState::set_channel_post_order,
    );
    v_flex()
        .w_full()
        .child(caption(tr("settings.caption.chat_list")))
        .when(show_chat_layout, |panel| {
            let options = [
                ("settings.chats.combined", true),
                ("settings.chats.separate", false),
            ];
            let choices = options
                .into_iter()
                .map(|(label, enabled)| {
                    let app = app.clone();
                    Choice::new(tr(label), enabled == combined, move |cx| {
                        app.update(cx, |state, cx| {
                            state.set_chat_section(ChatSection::CombinedView, enabled, cx)
                        })
                    })
                })
                .collect();
            panel.child(control_row(
                tr("settings.chats.viewing_chats_channels"),
                tr("settings.chats.viewing_chats_channels_detail"),
                select(
                    "settings-chat-list-layout",
                    tr(if combined { options[0].0 } else { options[1].0 }),
                    read_only,
                    choices,
                ),
            ))
        })
        .child(
            toggle_row(
                "settings-message-previews",
                tr("sidebar.show_message_previews"),
                tr("settings.chats.read_from_account"),
                theme::text_muted(),
                message_previews,
            )
            .on_click(move |_, _, cx| {
                previews_app.update(cx, |state, cx| {
                    state.set_chat_section(ChatSection::MessagePreviews, !message_previews, cx)
                })
            }),
        )
        .child(
            toggle_row(
                "settings-muted-section",
                tr("settings.chats.muted_section"),
                tr("settings.chats.read_from_account"),
                theme::text_muted(),
                muted_section,
            )
            .on_click(move |_, _, cx| {
                section_app.update(cx, |state, cx| {
                    state.set_chat_section(ChatSection::Muted, !muted_section, cx)
                })
            }),
        )
        .child(
            toggle_row(
                "settings-quick-views",
                tr("settings.chats.quick_views"),
                tr("settings.chats.quick_views_detail"),
                theme::text_muted(),
                show_quick_views,
            )
            .on_click(move |_, _, cx| {
                quick_views_app.update(cx, |state, cx| {
                    state.set_show_quick_views(!show_quick_views, cx)
                })
            }),
        )
        .child(
            toggle_row(
                "settings-favorites",
                tr("settings.chats.favorites"),
                tr("settings.chats.favorites_detail"),
                theme::text_muted(),
                show_favorites,
            )
            .on_click(move |_, _, cx| {
                favorites_app.update(cx, |state, cx| {
                    state.set_show_favorites(!show_favorites, cx)
                })
            }),
        )
        .child(
            toggle_row(
                "settings-filter-search-icon",
                tr("settings.chats.search_icon"),
                tr("settings.chats.search_icon_detail"),
                theme::text_muted(),
                search_icon,
            )
            .on_click(move |_, _, cx| {
                search_icon_app.update(cx, |state, cx| {
                    state.set_filter_search_icon(!search_icon, cx)
                })
            }),
        )
        .child(caption(tr("settings.caption.chats")))
        .child(account_select(
            app,
            (
                "settings-message-density",
                tr("settings.chats.density"),
                tr("settings.chats.density_detail"),
            ),
            &DENSITY,
            settings.message_density,
            ChatSettingChange::MessageDensity,
        ))
        .child(control_row(
            tr("settings.chats.channel_posts"),
            tr("settings.chats.channel_posts_detail"),
            select(
                "settings-channel-post-order",
                label_of(&CHANNEL_POST_ORDER, channel_post_order),
                false,
                channel_order_choices,
            ),
        ))
        .child(account_select(
            app,
            (
                "settings-enter-key",
                tr("settings.chats.enter_to"),
                tr("settings.chats.enter_detail"),
            ),
            &ENTER_KEY,
            settings.enter_key,
            ChatSettingChange::EnterKey,
        ))
        .child(
            toggle_row(
                "settings-markdown",
                tr("settings.chats.markdown"),
                tr("settings.chats.markdown_detail"),
                theme::text_muted(),
                markdown_mode,
            )
            .on_click(move |_, _, cx| {
                markdown_app.update(cx, |state, cx| state.set_markdown_mode(!markdown_mode, cx))
            }),
        )
        .child(
            toggle_row(
                "settings-actions-on-right-click",
                tr("settings.chats.message_actions"),
                tr("settings.chats.message_actions_detail"),
                theme::text_muted(),
                actions_on_right_click,
            )
            .on_click(move |_, _, cx| {
                actions_app.update(cx, |state, cx| {
                    state.set_actions_on_right_click(!actions_on_right_click, cx)
                })
            }),
        )
        .child(
            toggle_row(
                "settings-actions-beside",
                tr("settings.chats.actions_beside"),
                tr("settings.chats.actions_beside_detail"),
                theme::text_muted(),
                actions_beside,
            )
            .on_click(move |_, _, cx| {
                beside_app.update(cx, |state, cx| {
                    state.set_actions_beside(!actions_beside, cx)
                })
            }),
        )
        .child(
            toggle_row(
                "settings-copilot-button",
                tr("settings.chats.copilot_button"),
                tr("settings.chats.copilot_button_detail"),
                theme::text_muted(),
                show_copilot,
            )
            .on_click(move |_, _, cx| {
                copilot_app.update(cx, |state, cx| state.set_show_copilot(!show_copilot, cx))
            }),
        )
        .child(
            toggle_row(
                "settings-read-receipts",
                tr("settings.chats.read_receipts"),
                tr("settings.chats.read_receipts_detail"),
                theme::text_muted(),
                settings.read_receipts,
            )
            .on_click(move |_, _, cx| {
                receipts_app.update(cx, |state, cx| {
                    state.save_chat_setting(
                        ChatSettingChange::ReadReceipts(!settings.read_receipts),
                        cx,
                    )
                })
            }),
        )
        .child(status_icons_row(app, state.status_icons))
}
