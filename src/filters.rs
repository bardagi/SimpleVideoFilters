use bytemuck::{Pod, Zeroable};
use serde::{Deserialize, Serialize};

#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable, Serialize, Deserialize)]
#[serde(default)]
pub struct FilterParams {
    pub brightness: f32,
    pub contrast: f32,
    pub gamma: f32,
    pub saturation: f32,

    pub hue: f32,
    pub temperature: f32,
    pub tint: f32,
    pub grayscale: f32,

    pub sepia: f32,
    pub invert: f32,
    pub posterize: f32,
    pub palette: f32,

    pub colorblind: f32,
    pub curvature: f32,
    pub rounded: f32,
    pub pixelate: f32,

    pub aberration: f32,
    pub sharpen: f32,
    pub scanlines: f32,
    pub grille: f32,

    pub mask: f32,
    pub vignette: f32,
    pub grain: f32,
    pub flicker: f32,

    pub jitter: f32,
    pub glow: f32,
    #[serde(skip)]
    pub time: f32,
    #[serde(skip)]
    pub seed: f32,

    #[serde(skip)]
    pub output_size: [f32; 2],
    #[serde(skip)]
    pub source_size: [f32; 2],
    #[serde(skip)]
    pub source_uv: [f32; 4],
}

impl Default for FilterParams {
    fn default() -> Self {
        Self {
            contrast: 1.0,
            gamma: 1.0,
            saturation: 1.0,
            posterize: 1.0,
            pixelate: 1.0,
            seed: 17.0,
            source_uv: [0.0, 0.0, 1.0, 1.0],
            ..Self::zeroed()
        }
    }
}

impl FilterParams {
    pub fn animated(self) -> bool {
        self.grain > 0.0 || self.flicker > 0.0 || self.jitter > 0.0
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Preset {
    pub name: String,
    pub params: FilterParams,
}

pub fn builtins() -> Vec<Preset> {
    let neutral = FilterParams::default();
    let crt = FilterParams {
        curvature: 0.12,
        rounded: 0.06,
        scanlines: 0.34,
        grille: 0.20,
        aberration: 0.65,
        vignette: 0.30,
        glow: 0.25,
        ..neutral
    };
    [
        ("None", neutral),
        (
            "Black & White",
            FilterParams {
                grayscale: 1.0,
                ..neutral
            },
        ),
        (
            "Noir",
            FilterParams {
                grayscale: 1.0,
                contrast: 1.65,
                vignette: 0.35,
                ..neutral
            },
        ),
        (
            "Sepia",
            FilterParams {
                sepia: 1.0,
                ..neutral
            },
        ),
        (
            "Vivid",
            FilterParams {
                saturation: 1.55,
                ..neutral
            },
        ),
        (
            "Muted",
            FilterParams {
                saturation: 0.45,
                ..neutral
            },
        ),
        (
            "Warm",
            FilterParams {
                temperature: 0.45,
                ..neutral
            },
        ),
        (
            "Cool",
            FilterParams {
                temperature: -0.45,
                ..neutral
            },
        ),
        (
            "Invert",
            FilterParams {
                invert: 1.0,
                ..neutral
            },
        ),
        ("CRT", crt),
        (
            "CRT Amber",
            FilterParams {
                palette: 2.0,
                ..crt
            },
        ),
        (
            "CRT Green",
            FilterParams {
                palette: 3.0,
                ..crt
            },
        ),
        (
            "VHS",
            FilterParams {
                jitter: 4.0,
                aberration: 2.0,
                grain: 0.14,
                saturation: 0.75,
                flicker: 0.08,
                ..neutral
            },
        ),
        (
            "Old Film",
            FilterParams {
                sepia: 0.75,
                grain: 0.24,
                flicker: 0.20,
                vignette: 0.60,
                ..neutral
            },
        ),
        (
            "Night Vision",
            FilterParams {
                palette: 3.0,
                grain: 0.15,
                glow: 0.35,
                vignette: 0.42,
                ..neutral
            },
        ),
        (
            "4-Shade Green Handheld",
            FilterParams {
                palette: 4.0,
                pixelate: 4.0,
                ..neutral
            },
        ),
        (
            "Pixelate",
            FilterParams {
                pixelate: 8.0,
                ..neutral
            },
        ),
        (
            "Posterize",
            FilterParams {
                posterize: 5.0,
                ..neutral
            },
        ),
        (
            "Protanopia",
            FilterParams {
                colorblind: 1.0,
                ..neutral
            },
        ),
        (
            "Deuteranopia",
            FilterParams {
                colorblind: 2.0,
                ..neutral
            },
        ),
        (
            "Tritanopia",
            FilterParams {
                colorblind: 3.0,
                ..neutral
            },
        ),
    ]
    .into_iter()
    .map(|(name, params)| Preset {
        name: name.into(),
        params,
    })
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constant_buffer_layout() {
        assert_eq!(std::mem::size_of::<FilterParams>(), 144);
        assert_eq!(std::mem::align_of::<FilterParams>(), 16);
        assert_eq!(std::mem::offset_of!(FilterParams, output_size), 112);
        assert_eq!(std::mem::offset_of!(FilterParams, source_uv), 128);
    }
}
