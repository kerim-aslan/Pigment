use crate::brush::{BlendMode, Brush, BrushTip, Color};

/// Ready-to-use brush preset combining parameters, stabilizer, and optional tip texture.
#[derive(Clone, Debug)]
pub struct BrushPreset {
    pub name: &'static str,
    pub brush: Brush,
    pub stabilizer: f32,
    pub tip: Option<BrushTip>,
}

impl BrushPreset {
    /// Crisp inking pen for clean lineart, tapered flicks, and smooth crescents.
    pub fn ink_pen(color: Color) -> Self {
        Self {
            name: "Ink Pen",
            brush: Brush {
                radius: 6.0,
                hardness: 0.92,
                spacing: 0.05,
                flow: 1.0,
                color,
                mode: BlendMode::Normal,
                velocity_thinning: 0.45,
                ..Default::default()
            },
            stabilizer: 0.45,
            tip: None,
        }
    }

    /// Silky soft airbrush with low flow for smooth, bead-free shading.
    pub fn soft_airbrush(color: Color) -> Self {
        Self {
            name: "Soft Airbrush",
            brush: Brush {
                radius: 42.0,
                hardness: 0.0,
                spacing: 0.1,
                flow: 0.12,
                color,
                mode: BlendMode::Normal,
                ..Default::default()
            },
            stabilizer: 0.2,
            tip: None,
        }
    }

    /// Textured graphite pencil responsive to pen tilt and subtle value variation.
    pub fn pencil(color: Color) -> Self {
        Self {
            name: "Graphite Pencil",
            brush: Brush {
                radius: 8.0,
                hardness: 0.5,
                spacing: 0.08,
                flow: 0.55,
                color,
                mode: BlendMode::Normal,
                size_jitter: 0.12,
                value_jitter: 0.08,
                ..Default::default()
            },
            stabilizer: 0.2,
            tip: Some(BrushTip::charcoal(48)),
        }
    }

    /// Grainy charcoal stick with organic scatter and soft value dynamics.
    pub fn charcoal(color: Color) -> Self {
        Self {
            name: "Charcoal",
            brush: Brush {
                radius: 28.0,
                hardness: 0.2,
                spacing: 0.12,
                flow: 0.42,
                color,
                mode: BlendMode::Normal,
                scatter: 0.18,
                size_jitter: 0.24,
                value_jitter: 0.1,
                ..Default::default()
            },
            stabilizer: 0.15,
            tip: Some(BrushTip::charcoal(64)),
        }
    }

    /// Wet smudge / blender brush that pulls neighboring pigment along the stroke.
    pub fn blender_smudge() -> Self {
        Self {
            name: "Smudge Blender",
            brush: Brush {
                radius: 24.0,
                hardness: 0.15,
                spacing: 0.1,
                flow: 0.55,
                color: Color::rgba(1.0, 1.0, 1.0, 1.0),
                mode: BlendMode::Smudge,
                follow_direction: true,
                ..Default::default()
            },
            stabilizer: 0.25,
            tip: None,
        }
    }

    /// Soft watercolor wash with low flow and subtle hue/value drift.
    pub fn watercolor(color: Color) -> Self {
        Self {
            name: "Watercolor",
            brush: Brush {
                radius: 36.0,
                hardness: 0.1,
                spacing: 0.11,
                flow: 0.18,
                color,
                mode: BlendMode::Normal,
                size_jitter: 0.15,
                hue_jitter: 0.03,
                value_jitter: 0.06,
                ..Default::default()
            },
            stabilizer: 0.22,
            tip: Some(BrushTip::charcoal(64)),
        }
    }

    /// Angled calligraphy nib that rotates naturally with stroke direction.
    pub fn calligraphy(color: Color) -> Self {
        Self {
            name: "Calligraphy",
            brush: Brush {
                radius: 22.0,
                hardness: 0.9,
                spacing: 0.05,
                flow: 1.0,
                color,
                mode: BlendMode::Normal,
                angle: -0.5,
                follow_direction: true,
                ..Default::default()
            },
            stabilizer: 0.35,
            tip: Some(BrushTip::calligraphy(48, 0.3)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_cover_distinct_modes_and_dynamics() {
        let c = Color::rgb(0.2, 0.3, 0.4);
        assert!(BrushPreset::ink_pen(c).brush.velocity_thinning > 0.0);
        assert!(BrushPreset::soft_airbrush(c).brush.flow < 0.2);
        assert_eq!(BrushPreset::blender_smudge().brush.mode, BlendMode::Smudge);
        assert!(BrushPreset::pencil(c).tip.is_some());
        assert!(BrushPreset::watercolor(c).brush.hue_jitter > 0.0);
        assert!(BrushPreset::calligraphy(c).brush.follow_direction);
    }
}
