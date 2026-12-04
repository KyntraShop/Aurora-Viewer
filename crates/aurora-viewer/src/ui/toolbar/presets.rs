// Original copyright notices of the code this file ports or follows, from the
// Second Life viewer and Firestorm sources (indra/):
//   newview/llviewermenufile.cpp
//     Copyright (C) 2010, Linden Research, Inc.
//     originally LGPL 2.1 only
//   newview/app_settings/settings_phoenix.xml,
//   newview/skins/vintage/xui/en/panel_toolbar_view.xml,
//   newview/skins/vintage/toolbars.xml
//     No copyright notice in these files; originally LGPL 2.1 (sources' LICENSE).
// Firestorm's changes to these sources: Copyright (C) The Phoenix Firestorm
// Project, Inc. Translated to Rust and modified by the Aurora Viewer
// contributors from October 2026 on (dates in the Git history). LGPL 2.1 code
// is distributed here under GPL-3.0-or-later.
// See NOTICE.md.

//! User-requested layouts over the shared toolbar and interface-look settings.
//! The traditional command order follows skins/default/toolbars.xml and the
//! native upload types follow indra/newview/llviewermenufile.cpp.

use std::sync::LazyLock;

use super::ToolbarSettings;
use crate::{settings::Settings, ui::skin::Layout};

// The built-in interfaces are the human's saved layouts (2026-11-26), in the
// interface notecard format, validated by the preset and profile tests. Keep
// captions live through the catalogue, rather than freezing an export's
// locale. The Aurora Builder interface is gone with them.
static AURORA: LazyLock<ToolbarSettings> = LazyLock::new(|| bundled(include_str!("../../../assets/toolbar/aurora.json")));
static OLD_SCHOOL: LazyLock<ToolbarSettings> = LazyLock::new(|| bundled(include_str!("../../../assets/toolbar/aurora-old-school.json")));
static PHOTOGRAPHER: LazyLock<ToolbarSettings> =
    LazyLock::new(|| bundled(include_str!("../../../assets/toolbar/aurora-photographer.json")));
static LEGACY: LazyLock<ToolbarSettings> = LazyLock::new(|| bundled(include_str!("../../../assets/toolbar/legacy.json")));
static PHOENIX: LazyLock<ToolbarSettings> = LazyLock::new(|| bundled(include_str!("../../../assets/toolbar/phoenix-classic.json")));

fn bundled(text: &str) -> ToolbarSettings {
    let mut toolbar = super::profile::read(text)
        .expect("bundled toolbar preset must be a valid interface profile")
        .toolbar;
    toolbar.migrate_interfaces();
    toolbar
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Preset {
    Light,
    OldSchool,
    Photographer,
    Legacy,
    PhoenixClassic,
}

impl Preset {
    pub const ALL: [Self; 5] = [Self::Light, Self::OldSchool, Self::Photographer, Self::Legacy, Self::PhoenixClassic];

    pub fn classic(self) -> bool {
        matches!(self, Self::Legacy | Self::PhoenixClassic)
    }

    pub fn label(self) -> &'static str {
        aurora_i18n::text(match self {
            Self::Light => "toolbar-preset-light",
            Self::OldSchool => "toolbar-preset-old-school",
            Self::Photographer => "toolbar-preset-photographer",
            Self::Legacy => "toolbar-preset-legacy",
            Self::PhoenixClassic => "toolbar-preset-phoenix-classic",
        })
    }

    /// Its key in `ToolbarSettings::hidden_interfaces` and in its button's
    /// command in an Interfaces block (`drawers::INTERFACES`).
    pub fn key(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::OldSchool => "old_school",
            Self::Photographer => "photographer",
            Self::Legacy => "legacy",
            Self::PhoenixClassic => "phoenix_classic",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|preset| preset.key() == key)
    }

    pub fn icon(self) -> &'static str {
        match self {
            Self::Light => "sparkles-filled",
            Self::OldSchool => "layout-align-bottom-filled",
            Self::Photographer => "camera-filled",
            Self::Legacy => "layout-grid-filled",
            Self::PhoenixClassic => "layout-grid-filled",
        }
    }

    /// The same for every skin: the bundled layouts name their bars' buttons.
    pub fn layout(self, _skin: &Layout) -> ToolbarSettings {
        match self {
            Self::Light => AURORA.clone(),
            Self::OldSchool => OLD_SCHOOL.clone(),
            Self::Photographer => PHOTOGRAPHER.clone(),
            Self::Legacy => LEGACY.clone(),
            Self::PhoenixClassic => PHOENIX.clone(),
        }
    }

    pub(crate) fn apply_look(self, settings: &mut Settings) {
        crate::ui::options::set_look(
            settings,
            if self.classic() {
                crate::ui::options::Look::Legacy
            } else {
                crate::ui::options::Look::Aurora
            },
        );
        settings.chat_thumbnails = crate::settings::ChatThumbnails::TopRight;
        settings.interface_skin = if self == Self::PhoenixClassic {
            // Firestorm's settings_phoenix.xml: Vintage / Classic, no chiclets
            // or message popups, friends' presence in the chat console.
            settings.chat_thumbnails = crate::settings::ChatThumbnails::Off;
            settings.show_net_stats = true;
            settings.conversations_own_windows = false;
            settings.toast_im = false;
            settings.toast_group_im = false;
            settings.toast_friends_online = false;
            settings.friends_online_in_chat = true;
            crate::ui::skin::Choice::PhoenixClassic
        } else {
            crate::ui::skin::Choice::Aurora
        };
    }

    /// Keep the interface lock and global interface shortcuts when switching.
    pub fn apply(self, settings: &mut Settings, skin: &Layout) -> bool {
        self.apply_look(settings);
        let mut toolbar = self.layout(skin);
        toolbar.keep_interface_choices(settings.toolbar.as_ref());
        settings.toolbar = Some(toolbar);
        settings.toolbar_selection = Some(super::selection::Selection::builtin(self, skin));
        settings.show_bug_report = true;
        true
    }
}

pub const IMPORTS: [(&str, crate::imports::Choice); 6] = [
    ("import_texture", crate::imports::Choice::Texture),
    ("import_sound", crate::imports::Choice::Sound),
    ("import_animation", crate::imports::Choice::Animation),
    ("import_material", crate::imports::Choice::Material),
    ("import_mesh", crate::imports::Choice::Mesh),
    ("import_local", crate::imports::Choice::Local),
];

pub fn import_choice(command: &str) -> Option<crate::imports::Choice> {
    IMPORTS.iter().find(|(id, _)| *id == command).map(|(_, choice)| *choice)
}

pub fn demo_mode(mode: &str) -> Option<Preset> {
    match mode.trim_end_matches("-edit").trim_end_matches("-advanced") {
        "preset-light" => Some(Preset::Light),
        "preset-old-school" => Some(Preset::OldSchool),
        "preset-photographer" => Some(Preset::Photographer),
        "preset-legacy" => Some(Preset::Legacy),
        "preset-phoenix-classic" => Some(Preset::PhoenixClassic),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        settings::{ChatStyle, ChatThumbnails},
        ui::{
            Panels, bars,
            toolbar::{Bar, catalogue, catalogue_view, drawers, profile},
        },
    };

    #[test]
    fn phoenix_skin_survives_restart_and_leaves_with_an_aurora_preset() {
        let layout = Layout::default();
        let mut settings = Settings::default();
        Preset::PhoenixClassic.apply(&mut settings, &layout);
        let saved = serde_json::to_string(&settings).expect("save settings");
        let mut restored: Settings = serde_json::from_str(&saved).expect("load settings");
        assert_eq!(restored.interface_skin, crate::ui::skin::Choice::PhoenixClassic);
        assert_eq!(restored.chat_thumbnails, ChatThumbnails::Off);
        assert!(!restored.toast_im && !restored.toast_group_im && !restored.toast_friends_online);
        assert!(restored.friends_online_in_chat);
        Preset::Light.apply(&mut restored, &layout);
        assert_eq!(restored.interface_skin, crate::ui::skin::Choice::Aurora);
        assert!(!restored.classic_bars);
    }

    #[test]
    fn presets_apply_the_shared_look_and_keep_non_interface_preferences() {
        for preset in Preset::ALL {
            assert!(crate::ui::icons::embedded(preset.icon()));
            let mut settings = Settings {
                draw_distance: 222.0,
                language: "ja".into(),
                ..Default::default()
            };
            assert!(preset.apply(&mut settings, &Layout::default()));
            assert_eq!(settings.classic_bars, preset.classic());
            assert_eq!(settings.classic_inventory, preset.classic());
            assert_eq!(
                settings.chat_style,
                if preset.classic() { ChatStyle::Legacy } else { ChatStyle::Aurora }
            );
            assert_eq!(settings.draw_distance, 222.0);
            assert_eq!(settings.language, "ja");
            assert_eq!(
                settings.chat_thumbnails,
                if preset == Preset::PhoenixClassic {
                    ChatThumbnails::Off
                } else {
                    ChatThumbnails::TopRight
                }
            );
            let toolbar = settings.toolbar.as_ref().expect("preset layout");
            // every interface reaches the others through its Interfaces block
            assert!(toolbar.drawers.contains_key(drawers::INTERFACES), "{preset:?}");
            assert!(toolbar.placed(drawers::INTERFACES, &Layout::default()), "{preset:?}");
            if preset.classic() {
                let top: Vec<_> = toolbar.top.iter().map(|button| button.command.as_str()).collect();
                assert_eq!(
                    top[..3],
                    ["aurora_menu", "report_bug", drawers::INTERFACES],
                    "the Interfaces block right of Report a bug"
                );
            }
            let all = Bar::ALL
                .into_iter()
                .flat_map(|bar| toolbar.bar(bar, &Layout::default()).to_vec())
                .collect::<Vec<_>>();
            let commands = all.iter().map(|button| &button.command).collect::<std::collections::HashSet<_>>();
            assert_eq!(all.len(), commands.len(), "no duplicate commands in {preset:?}");
            let restored: ToolbarSettings = serde_json::from_str(&serde_json::to_string(toolbar).expect("save")).expect("load");
            assert_eq!(&restored, toolbar);
        }
        let mut settings = Settings {
            toolbar: Some(ToolbarSettings {
                locked: true,
                ..Default::default()
            }),
            ..Default::default()
        };
        // the lock never stops a change of interface, which keeps it (human
        // request, 2026-11-26)
        assert!(Preset::Legacy.apply(&mut settings, &Layout::default()));
        assert!(settings.classic_bars);
        let toolbar = settings.toolbar.as_ref().expect("the Legacy layout");
        assert!(toolbar.locked, "still locked");
        assert_eq!(toolbar.left, Preset::Legacy.layout(&Layout::default()).left);
    }

    /// An interface changes the interface only, never the colors, opacities
    /// or color vision aid chosen by the user (reported 2026-12-01).
    #[test]
    fn no_interface_touches_the_chosen_colors() {
        let mut chosen = Settings::default();
        chosen.interface_colors.accent = Some([1, 2, 3, 255]);
        chosen.interface_colors.surface = Some([4, 5, 6, 255]);
        chosen.interface_colors.text = Some([7, 8, 9, 255]);
        chosen.colors.chat_direct = [10, 11, 12, 255];
        chosen.color_blindness_strength = 0.5;
        chosen.window_opacity_active = 0.5;
        chosen.bar_opacity = 0.5;
        chosen.menu_opacity = 0.5;
        let kept = |s: &Settings| {
            serde_json::json!([
                s.interface_colors,
                s.colors,
                s.color_blindness,
                s.color_blindness_strength,
                s.window_opacity_active,
                s.window_opacity_inactive,
                s.bar_opacity,
                s.menu_opacity,
            ])
        };
        let mut settings = chosen.clone();
        for preset in Preset::ALL.into_iter().chain(Preset::ALL) {
            assert!(preset.apply(&mut settings, &Layout::default()));
            assert_eq!(kept(&settings), kept(&chosen), "{preset:?}");
        }
    }

    /// The built-in interfaces are the human's saved layouts (2026-11-26),
    /// each on its own base, the personal interfaces of whoever saved them
    /// left out; the Aurora Builder interface is gone.
    #[test]
    fn the_built_in_interfaces_are_the_bundled_saved_layouts() {
        let files = [
            (Preset::Light, include_str!("../../../assets/toolbar/aurora.json")),
            (Preset::OldSchool, include_str!("../../../assets/toolbar/aurora-old-school.json")),
            (
                Preset::Photographer,
                include_str!("../../../assets/toolbar/aurora-photographer.json"),
            ),
            (Preset::Legacy, include_str!("../../../assets/toolbar/legacy.json")),
            (Preset::PhoenixClassic, include_str!("../../../assets/toolbar/phoenix-classic.json")),
        ];
        assert_eq!(files.map(|(preset, _)| preset), Preset::ALL);
        for (preset, text) in files {
            let saved = profile::read(text).expect("a valid interface");
            assert_eq!(saved.base, profile::Base::from_islands(!preset.classic()), "{preset:?}");
            assert!(saved.toolbar.hidden_interfaces.is_empty(), "{preset:?}");
            assert!(!saved.toolbar.locked, "{preset:?}");
            assert_eq!(preset.layout(&Layout::default()), bundled(text), "{preset:?}");
        }
        assert!(Preset::from_key("build").is_none());
    }

    /// Like the default bar (`ui::skin`), no built-in interface places the
    /// texture library (human request, 2026-11-28): skins/default/toolbars.xml
    /// has no such button, and the saved layouts the interfaces come from
    /// carried it. Customize still offers it.
    #[test]
    fn no_built_in_interface_places_the_texture_library() {
        let skin = Layout::default();
        for preset in Preset::ALL {
            let toolbar = preset.layout(&skin);
            let on_bars = Bar::ALL.into_iter().flat_map(|bar| toolbar.bar(bar, &skin).to_vec());
            let in_blocks = toolbar.drawers.values().flat_map(|drawer| drawer.buttons.clone());
            assert!(
                on_bars.chain(in_blocks).all(|button| button.command != "texture_library"),
                "{preset:?}"
            );
        }
        assert!(catalogue::find("texture_library").is_some_and(|command| command.ready));
    }

    #[test]
    fn imports_are_advanced_native_type_actions() {
        let skin = Layout::default();
        let tiles = catalogue_view::entries(&skin, &Preset::Light.layout(&skin), &Default::default());
        let ctx = egui::Context::default();
        let mut panels = Panels::from_settings(&Settings::default());
        for (id, expected) in IMPORTS {
            let tile = tiles.iter().find(|tile| tile.button.command == id).expect("advanced import option");
            assert!(tile.in_view(true, "") && !tile.in_view(false, ""));
            assert!(catalogue::find(id).is_some_and(|command| command.ready));
            assert!(matches!(bars::run_command(&ctx, id, &mut panels), bars::BarAction::ImportType(choice) if choice == expected));
        }
    }
}
