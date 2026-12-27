use gpui_kit::*;

#[derive(Clone, Copy)]
pub(super) struct Palette {
    pub(super) bg: Rgba,
    pub(super) bg2: Rgba,
    pub(super) glow: Rgba,
    pub(super) sidebar: Rgba,
    pub(super) card: Rgba,
    pub(super) card_alt: Rgba,
    pub(super) card_hover: Rgba,
    pub(super) border: Rgba,
    pub(super) border_strong: Rgba,
    pub(super) text: Rgba,
    pub(super) muted: Rgba,
    pub(super) faint: Rgba,
    pub(super) accent: Rgba,
    pub(super) accent_bright: Rgba,
    pub(super) accent_soft: Rgba,
    pub(super) accent2: Rgba,
    pub(super) orange: Rgba,
    pub(super) orange_soft: Rgba,
    pub(super) purple: Rgba,
    pub(super) blue: Rgba,
    pub(super) green: Rgba,
    pub(super) pink: Rgba,
    pub(super) danger: Rgba,
    pub(super) input_bg: Rgba,
    pub(super) chip_bg: Rgba,
    pub(super) on_accent: Rgba,
    pub(super) shadow: Rgba,
}

pub(super) fn palette(dark: bool) -> Palette {
    if dark {
        Palette {
            bg: rgb(0x0E0B18),
            bg2: rgb(0x171226),
            glow: rgba(0x8B5CF626),
            sidebar: rgb(0x13101F),
            card: rgb(0x1A1629),
            card_alt: rgb(0x211B35),
            card_hover: rgb(0x282041),
            border: rgb(0x2C2444),
            border_strong: rgb(0x443663),
            text: rgb(0xF6F2FF),
            muted: rgb(0xA49BBE),
            faint: rgb(0x746A93),
            accent: rgb(0x8B5CF6),
            accent_bright: rgb(0xB79BFF),
            accent_soft: rgb(0x2C2350),
            accent2: rgb(0xFFD8A8),
            orange: rgb(0xFFB454),
            orange_soft: rgb(0x3D2A14),
            purple: rgb(0xC08CFF),
            blue: rgb(0x72B6FF),
            green: rgb(0x63E0AE),
            pink: rgb(0xF472B6),
            danger: rgb(0xFF7B7B),
            input_bg: rgb(0x120F1F),
            chip_bg: rgb(0x282044),
            on_accent: rgb(0xFFFFFF),
            shadow: rgba(0x00000066),
        }
    } else {
        Palette {
            bg: rgb(0xF4F1FA),
            bg2: rgb(0xEEF0FF),
            glow: rgba(0x8B5CF61A),
            sidebar: rgb(0xFAF8FF),
            card: rgb(0xFFFFFF),
            card_alt: rgb(0xF8F5FE),
            card_hover: rgb(0xEFE8FB),
            border: rgb(0xE6DFF2),
            border_strong: rgb(0xD3C6ED),
            text: rgb(0x20182F),
            muted: rgb(0x695F82),
            faint: rgb(0x968DAD),
            accent: rgb(0x7B4DDF),
            accent_bright: rgb(0x8E5FEA),
            accent_soft: rgb(0xEEE4FF),
            accent2: rgb(0xB26A0C),
            orange: rgb(0xE08A12),
            orange_soft: rgb(0xFFF1DC),
            purple: rgb(0x8B55E8),
            blue: rgb(0x2F7BD8),
            green: rgb(0x1F9A67),
            pink: rgb(0xDB4E97),
            danger: rgb(0xD94B4B),
            input_bg: rgb(0xFBF9FF),
            chip_bg: rgb(0xEFE9FC),
            on_accent: rgb(0xFFFFFF),
            shadow: rgba(0x2E1B5E1F),
        }
    }
}

pub(super) fn gradient(angle: f32, from: Rgba, to: Rgba) -> Background {
    linear_gradient(
        angle,
        linear_color_stop(from, 0.0),
        linear_color_stop(to, 1.0),
    )
}

pub(super) fn ui_font() -> Font {
    Font {
        family: "Microsoft YaHei UI".into(),
        fallbacks: Some(FontFallbacks::from_fonts(vec![
            "Microsoft YaHei".into(),
            "SimSun".into(),
            "Segoe UI".into(),
        ])),
        ..Default::default()
    }
}


pub(super) fn with_alpha(color: Rgba, alpha: f32) -> Rgba {
    Rgba {
        r: color.r,
        g: color.g,
        b: color.b,
        a: alpha,
    }
}
