// Original copyright notices of the code this file ports or follows, from the
// Second Life viewer and Firestorm sources (indra/):
//   newview/skins/vintage/colors.xml, newview/skins/vintage/textures/textures.xml,
//   newview/skins/vintage/xui/en/widgets/button.xml,
//   newview/skins/vintage/xui/en/widgets/floater.xml,
//   newview/app_settings/settings_phoenix.xml
//     No copyright notice in these files; originally LGPL 2.1 (sources' LICENSE).
//   llrender/llrender2dutils.cpp, newview/llviewertexturelist.cpp, llui/llfloater.cpp
//     Copyright (C) 2010, Linden Research, Inc.
//     originally LGPL 2.1 only
//   llrender/lluiimage.cpp
//     Copyright (C) 2026, Linden Research, Inc.
//     originally LGPL 2.1 only
// Firestorm's changes to these sources: Copyright (C) The Phoenix Firestorm
// Project, Inc. Translated to Rust and modified by the Aurora Viewer
// contributors from October 2026 on (dates in the Git history). LGPL 2.1 code
// is distributed here under GPL-3.0-or-later.
// See NOTICE.md.

//! Phoenix mode selects Vintage / Classic in Firestorm. Skin artwork is
//! embedded, decoded once per egui context and drawn with the source's
//! stretch regions; selecting this skin never writes a user's skin files.

use super::Theme;
use egui::{Color32, Context, Id, Rect, TextureHandle, pos2};

pub fn theme() -> Theme {
    Theme {
        phoenix_classic: true,
        // UIControlBGSelected, DefaultHighlightLight, LabelTextColor,
        // DkGray, ltgrey123 and ButtonLabelColor, rounded to 8-bit channels.
        violet: "#8D90C2".into(),
        indigo: "#73849B".into(),
        violet_light: "#93A9D5".into(),
        violet_pale: "#C8CFCC".into(),
        indigo_light: "#93A9D5".into(),
        teal: "#93A9D5".into(),
        navy: "#1A1A1A".into(),
        panel: "#3E3E3E".into(),
        bar: "#555555".into(),
        field: "#3E3E3E".into(),
        raised: "#555555".into(),
        ink: "#DCDCDC".into(),
        muted: "#93A9D5".into(),
        muted_dim: "#8C90C2".into(),
        on_accent: "#000000".into(),
        panel_alpha: 255,
        button_radius: 0,
        window_radius: 0,
        ..Theme::default()
    }
}

/// TextBgWriteableColor, also used behind inputs with separate chrome.
pub(crate) const INPUT_FACE: Color32 = Color32::from_rgb(186, 195, 190);
pub(crate) const INPUT_INK: Color32 = Color32::BLACK;

pub(super) fn field(field: &mut egui::widget_style::TextEditStyle, args: &egui::widget_style::StyleArgs<'_>) {
    // TextBgFocusColor / TextBgWriteableColor and TextFgColor.
    field.atom_layout.frame.fill = if args.state == egui::widget_style::WidgetState::Active {
        Color32::from_rgb(200, 207, 204)
    } else {
        INPUT_FACE
    };
    field.atom_layout.text_style.color = INPUT_INK;
    field.hint_text_color = Color32::from_gray(64);
    field.prefix_suffix_color = INPUT_INK;
}

#[derive(Clone)]
struct Artwork {
    idle: TextureHandle,
    pressed: TextureHandle,
    disabled: TextureHandle,
    header: TextureHandle,
}

fn key() -> Id {
    Id::unique("phoenix_classic_artwork")
}

pub(super) fn set(ctx: &Context, enabled: bool) {
    ctx.data_mut(|d| d.insert_temp(key().with("enabled"), enabled));
    if !enabled || ctx.data(|d| d.get_temp::<Artwork>(key()).is_some()) {
        return;
    }
    let load = |name, bytes: &[u8], format| {
        let image = image::load_from_memory_with_format(bytes, format).ok()?.into_rgba8();
        let size = [image.width() as usize, image.height() as usize];
        Some(ctx.load_texture(
            name,
            egui::ColorImage::from_rgba_unmultiplied(size, image.as_raw()),
            egui::TextureOptions::LINEAR,
        ))
    };
    let artwork = (|| {
        Some(Artwork {
            idle: load(
                "phoenix-button",
                include_bytes!("../../assets/phoenix-classic/PushButton_Off.png"),
                image::ImageFormat::Png,
            )?,
            pressed: load(
                "phoenix-pressed",
                include_bytes!("../../assets/phoenix-classic/PushButton_Selected.png"),
                image::ImageFormat::Png,
            )?,
            disabled: load(
                "phoenix-disabled",
                include_bytes!("../../assets/phoenix-classic/PushButton_Disabled.png"),
                image::ImageFormat::Png,
            )?,
            header: load(
                "phoenix-header",
                include_bytes!("../../assets/phoenix-classic/floater_background_header.tga"),
                image::ImageFormat::Tga,
            )?,
        })
    })();
    if let Some(artwork) = artwork {
        ctx.data_mut(|d| d.insert_temp(key(), artwork));
    } else {
        log::warn!("Phoenix Classic artwork could not be decoded");
    }
}

pub fn enabled(ctx: &Context) -> bool {
    ctx.data(|d| d.get_temp::<bool>(key().with("enabled")).unwrap_or(false))
}

/// LLUIImage / gl_draw_scaled_image_with_border: source coordinates start
/// at the bottom left, and borders shrink together when either axis is
/// smaller than their sum. Keep even the button's inverted one-pixel
/// centre strip: it is written that way in Vintage's textures.xml.
fn stretch(texture: &TextureHandle, rect: Rect, source: [f32; 4]) -> egui::Shape {
    let [width, height] = texture.size().map(|n| n as f32);
    let [left, bottom, right, top] = source;
    let fit_x = (rect.width() / (left + width - right)).min(1.0);
    let fit_y = (rect.height() / (bottom + height - top)).min(1.0);
    let fit_x = fit_x.min(fit_y);
    let fit_y = fit_x;
    let x = [
        rect.left(),
        rect.left() + left * fit_x,
        rect.right() - (width - right) * fit_x,
        rect.right(),
    ];
    let y = [
        rect.top(),
        rect.top() + (height - top) * fit_y,
        rect.bottom() - bottom * fit_y,
        rect.bottom(),
    ];
    let u = [0.0, left / width, right / width, 1.0];
    let v = [0.0, 1.0 - top / height, 1.0 - bottom / height, 1.0];
    let mut mesh = egui::Mesh::with_texture(texture.id());
    for row in 0..3 {
        for col in 0..3 {
            mesh.add_rect_with_uv(
                Rect::from_min_max(pos2(x[col], y[row]), pos2(x[col + 1], y[row + 1])),
                Rect::from_min_max(pos2(u[col], v[row]), pos2(u[col + 1], v[row + 1])),
                Color32::WHITE,
            );
        }
    }
    egui::Shape::mesh(mesh)
}

pub fn button(ctx: &Context, rect: Rect, pressed: bool, active: bool) -> Option<egui::Shape> {
    if !enabled(ctx) {
        return None;
    }
    ctx.data(|d| d.get_temp::<Artwork>(key())).map(|art| {
        let texture = if !active {
            &art.disabled
        } else if pressed {
            &art.pressed
        } else {
            &art.idle
        };
        stretch(texture, rect, [12.0, 13.0, 18.0, 12.0])
    })
}

pub fn has_floater_backdrop(ctx: &Context, panel: Color32) -> bool {
    // The artwork has its own opaque panel colour. Custom panels keep the
    // normal surface, which follows the user's palette.
    panel == Color32::from_gray(62) && enabled(ctx) && ctx.data(|d| d.get_temp::<Artwork>(key()).is_some())
}

/// LLFloater::draw stretches bg_opaque_image over the whole floater. Only
/// the gray centre grows; the header and the black outline are fixed edges.
pub fn floater_backdrop(ctx: &Context, rect: Rect) -> Option<egui::Shape> {
    ctx.data(|d| d.get_temp::<Artwork>(key()))
        .map(|art| stretch(&art.header, rect, [2.0, 2.0, 30.0, 6.0]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phoenix_artwork_is_embedded_and_stretching_stays_inside_small_buttons() {
        let ctx = Context::default();
        set(&ctx, true);
        for size in [egui::vec2(80.0, 23.0), egui::vec2(10.0, 8.0)] {
            let rect = Rect::from_min_size(pos2(4.0, 7.0), size);
            for (pressed, enabled) in [(false, true), (true, true), (false, false)] {
                let egui::Shape::Mesh(mesh) = button(&ctx, rect, pressed, enabled).expect("embedded artwork") else {
                    panic!("expected a textured mesh");
                };
                assert_eq!(mesh.indices.len(), 54);
                assert!(mesh.vertices.iter().all(|v| rect.expand(0.001).contains(v.pos)));
                assert!(
                    mesh.vertices
                        .iter()
                        .all(|v| Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)).contains(v.uv))
                );
            }
        }
        set(&ctx, false);
        assert!(button(&ctx, Rect::EVERYTHING, false, true).is_none());
    }

    #[test]
    fn phoenix_fields_use_the_reference_background_and_dark_text() {
        use egui::theme::StyleProvider;
        let ctx = Context::default();
        let mut output = ctx.run_ui(Default::default(), |ui| {
            let mut field = super::super::FieldSize { phoenix: true };
            let classes = egui::class::Classes::default();
            let args = egui::widget_style::StyleArgs {
                classes: &classes,
                state: egui::widget_style::WidgetState::Active,
                stack: ui.stack(),
                style: ui.style(),
                ctx: &ctx,
            };
            let style = field.style(&args);
            assert_eq!(style.atom_layout.frame.fill, Color32::from_rgb(200, 207, 204));
            assert_eq!(style.atom_layout.text_style.color, Color32::BLACK);
        });
        output.textures_delta.clear();
    }
}
