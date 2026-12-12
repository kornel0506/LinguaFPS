use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Mode {
    #[default]
    Floating,
    Original,
    Above,
    Below,
    Solid,
    Adaptive,
    Blur,
    Pixelate,
    Reconstruct,
}

impl Mode {
    pub const ALL: [Self; 9] = [
        Self::Floating,
        Self::Original,
        Self::Above,
        Self::Below,
        Self::Solid,
        Self::Adaptive,
        Self::Blur,
        Self::Pixelate,
        Self::Reconstruct,
    ];

    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "floating" | "translated" | "both" => Self::Floating,
            "original" => Self::Original,
            "above" => Self::Above,
            "below" => Self::Below,
            "solid" | "cover" => Self::Solid,
            "adaptive" => Self::Adaptive,
            "blur" => Self::Blur,
            "pixelate" => Self::Pixelate,
            "reconstruct" => Self::Reconstruct,
            _ => return None,
        })
    }

    #[cfg(any(test, debug_assertions, feature = "desktop-smoke"))]
    pub fn key(self) -> &'static str {
        match self {
            Self::Floating => "floating",
            Self::Original => "original",
            Self::Above => "above",
            Self::Below => "below",
            Self::Solid => "solid",
            Self::Adaptive => "adaptive",
            Self::Blur => "blur",
            Self::Pixelate => "pixelate",
            Self::Reconstruct => "reconstruct",
        }
    }

    pub fn replacement(self) -> bool {
        matches!(
            self,
            Self::Solid | Self::Adaptive | Self::Blur | Self::Pixelate | Self::Reconstruct
        )
    }

    #[cfg(test)]
    pub fn needs_pixels(self) -> bool {
        self.replacement() && self != Self::Solid
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Position {
    Floating,
    Original,
    Above,
    Below,
}

impl Position {
    pub fn from_mode(mode: Mode) -> Self {
        match mode {
            Mode::Floating => Self::Floating,
            Mode::Above => Self::Above,
            Mode::Below => Self::Below,
            _ => Self::Original,
        }
    }

    #[cfg(any(debug_assertions, feature = "desktop-smoke"))]
    pub fn mode(self) -> Mode {
        match self {
            Self::Floating => Mode::Floating,
            Self::Original => Mode::Original,
            Self::Above => Mode::Above,
            Self::Below => Mode::Below,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Removal {
    Off,
    Black,
    Blur,
    Reconstruct,
}

impl Removal {
    pub fn from_mode(mode: Mode) -> Self {
        match mode {
            Mode::Solid => Self::Black,
            Mode::Adaptive | Mode::Pixelate | Mode::Blur => Self::Blur,
            Mode::Reconstruct => Self::Reconstruct,
            _ => Self::Off,
        }
    }

    pub fn mode(self) -> Mode {
        match self {
            Self::Off => Mode::Floating,
            Self::Black => Mode::Solid,
            Self::Blur => Mode::Blur,
            Self::Reconstruct => Mode::Reconstruct,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StyleMode {
    Automatic,
    #[default]
    Classic,
    Manual,
    Hybrid,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Fit {
    Preserve,
    Inside,
    Expand,
    #[default]
    Balance,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Inpaint {
    #[default]
    Boundary,
    Diffusion,
    Neural,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct MatchStyle {
    pub family: bool,
    pub size: bool,
    pub weight: bool,
    pub italic: bool,
    pub color: bool,
    pub opacity: bool,
    pub outline: bool,
    pub shadow: bool,
    pub spacing: bool,
    pub alignment: bool,
    pub background: bool,
}
impl Default for MatchStyle {
    fn default() -> Self {
        Self {
            family: true,
            size: true,
            weight: true,
            italic: true,
            color: true,
            opacity: true,
            outline: true,
            shadow: true,
            spacing: true,
            alignment: true,
            background: true,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Presentation {
    pub auto_position: bool,
    pub follow_window: bool,
    pub offset_x: i32,
    pub offset_y: i32,
    pub obs_offset_x: i32,
    pub gap: u32,
    pub stabilization: f64,
    pub stable_layout: bool,
    pub mask_padding: u32,
    pub dilation: u32,
    pub feather: u32,
    pub blur: f32,
    pub pixel_size: u32,
    pub pixel_strength: f32,
    pub algorithm: Inpaint,
    pub full_line_mask: bool,
    pub dim_reconstruction: bool,
    pub caption_background: Option<bool>,
    pub quality: u8,
    pub refresh_ms: u64,
    pub reconstruction_fps: Option<u8>,
    pub style_ms: u64,
    pub fallback: bool,
    pub style_mode: StyleMode,
    pub matching: MatchStyle,
    pub italic: bool,
    pub text_opacity: f64,
    pub outline_color: String,
    pub outline_width: f64,
    pub shadow_color: String,
    pub shadow_x: i32,
    pub shadow_y: i32,
    pub shadow_blur: u32,
    pub letter_spacing: f64,
    pub border_color: String,
    pub border_width: u32,
    pub fit: Fit,
    pub min_size: u32,
    pub max_size: u32,
    pub max_width: f64,
    pub wrap: bool,
    pub cycle: Vec<Mode>,
}

impl Default for Presentation {
    fn default() -> Self {
        Self {
            auto_position: true,
            follow_window: true,
            offset_x: 0,
            offset_y: 0,
            obs_offset_x: -18,
            gap: 8,
            stabilization: 0.55,
            stable_layout: true,
            mask_padding: 8,
            dilation: 3,
            feather: 4,
            blur: 12.0,
            pixel_size: 16,
            pixel_strength: 1.0,
            algorithm: Inpaint::Boundary,
            full_line_mask: true,
            dim_reconstruction: false,
            caption_background: None,
            quality: 2,
            refresh_ms: 140,
            reconstruction_fps: None,
            style_ms: 1800,
            fallback: true,
            style_mode: StyleMode::Classic,
            matching: MatchStyle::default(),
            italic: false,
            text_opacity: 1.0,
            outline_color: "#000000".into(),
            outline_width: 0.8,
            shadow_color: "#000000".into(),
            shadow_x: 0,
            shadow_y: 2,
            shadow_blur: 5,
            letter_spacing: 0.0,
            border_color: "#7a65b3".into(),
            border_width: 0,
            fit: Fit::Balance,
            min_size: 17,
            max_size: 54,
            max_width: 0.92,
            wrap: true,
            cycle: Mode::ALL.to_vec(),
        }
    }
}

impl Presentation {
    pub fn uses_line_cover(&self) -> bool {
        self.full_line_mask || self.algorithm == Inpaint::Neural
    }

    pub fn valid(&self) -> bool {
        let color = |s: &str| {
            s.len() == 7
                && s.starts_with('#')
                && s.as_bytes()[1..].iter().all(u8::is_ascii_hexdigit)
        };
        (-600..=600).contains(&self.offset_x)
            && (-600..=600).contains(&self.offset_y)
            && (-30..=30).contains(&self.obs_offset_x)
            && self.gap <= 160
            && (0.0..=0.95).contains(&self.stabilization)
            && self.mask_padding <= 72
            && self.dilation <= 16
            && self.feather <= 32
            && (2.0..=36.0).contains(&self.blur)
            && (4..=64).contains(&self.pixel_size)
            && (0.0..=1.0).contains(&self.pixel_strength)
            && (1..=3).contains(&self.quality)
            && (80..=2000).contains(&self.refresh_ms)
            && matches!(self.reconstruction_fps, None | Some(0 | 30 | 60))
            && (300..=12000).contains(&self.style_ms)
            && (0.05..=1.0).contains(&self.text_opacity)
            && color(&self.outline_color)
            && (0.0..=6.0).contains(&self.outline_width)
            && color(&self.shadow_color)
            && (-20..=20).contains(&self.shadow_x)
            && (-20..=20).contains(&self.shadow_y)
            && self.shadow_blur <= 30
            && (-2.0..=8.0).contains(&self.letter_spacing)
            && color(&self.border_color)
            && self.border_width <= 12
            && self.min_size >= 10
            && self.max_size <= 110
            && self.min_size <= self.max_size
            && (0.15..=1.0).contains(&self.max_width)
            && self.cycle.len() <= 9
    }
}
