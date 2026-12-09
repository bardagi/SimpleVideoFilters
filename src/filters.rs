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

    pub bleed: f32,
    pub tape_noise: f32,
    pub dust: f32,
    pub dither: f32,

    #[serde(skip)]
    pub output_size: [f32; 2],
    #[serde(skip)]
    pub source_size: [f32; 2],

    /// Average seconds between bad stretches of VHS tape. Zero turns them off.
    pub glitch_every: f32,
    /// Seconds each bad stretch lasts.
    pub glitch_length: f32,
    #[serde(skip)]
    pub _reserved: [f32; 2],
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
            glitch_length: 3.0,
            ..Self::zeroed()
        }
    }
}

impl FilterParams {
    /// Whether the output changes over time even when the source does not.
    pub fn animated(self) -> bool {
        self.image_animated() || self.flicker > 0.0
    }

    /// Whether the graded image (the shader's first pass) changes over time.
    fn image_animated(self) -> bool {
        self.grain > 0.0
            || self.jitter > 0.0
            || self.tape_noise > 0.0
            || self.dust > 0.0
            || (self.glitch_every > 0.0 && self.glitch_length > 0.0)
    }

    /// The values the graded image depends on. Equal keys over an unchanged source give the same image.
    /// Display-only effects are cleared, and time becomes the 60 Hz field the first pass uses.
    pub fn image_key(self) -> Self {
        Self {
            time: if self.image_animated() {
                (self.time * 60.0).floor()
            } else {
                0.0
            },
            curvature: 0.0,
            rounded: 0.0,
            aberration: 0.0,
            scanlines: 0.0,
            grille: 0.0,
            mask: 0.0,
            vignette: 0.0,
            flicker: 0.0,
            glow: 0.0,
            output_size: [0.0; 2],
            ..self
        }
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
        curvature: 0.10,
        rounded: 0.04,
        scanlines: 0.6,
        grille: 0.5,
        aberration: 1.0,
        vignette: 0.25,
        glow: 0.35,
        ..neutral
    };
    // Monochrome tubes have a continuous phosphor coat, so no color mask.
    let mono_crt = FilterParams {
        grille: 0.0,
        glow: 0.5,
        ..crt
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
                contrast: 1.6,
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
                ..mono_crt
            },
        ),
        (
            "CRT Green",
            FilterParams {
                palette: 3.0,
                ..mono_crt
            },
        ),
        (
            "VHS",
            FilterParams {
                jitter: 2.5,
                bleed: 0.7,
                tape_noise: 0.25,
                glitch_every: 40.0,
                glitch_length: 3.0,
                saturation: 0.85,
                sharpen: 0.3,
                ..neutral
            },
        ),
        (
            "Old Film",
            FilterParams {
                sepia: 0.9,
                contrast: 1.1,
                grain: 0.22,
                flicker: 0.25,
                vignette: 0.3,
                dust: 0.5,
                ..neutral
            },
        ),
        (
            "Night Vision",
            FilterParams {
                palette: 3.0,
                grain: 0.35,
                glow: 0.6,
                vignette: 0.8,
                ..neutral
            },
        ),
        (
            "4-Shade Green Handheld",
            FilterParams {
                palette: 4.0,
                pixelate: 4.0,
                dither: 0.5,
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
        assert_eq!(std::mem::size_of::<FilterParams>(), 160);
        assert_eq!(std::mem::align_of::<FilterParams>(), 16);
        assert_eq!(std::mem::offset_of!(FilterParams, bleed), 112);
        assert_eq!(std::mem::offset_of!(FilterParams, output_size), 128);
        assert_eq!(std::mem::offset_of!(FilterParams, glitch_every), 144);
    }

    #[test]
    fn animation_covers_every_time_based_effect() {
        let neutral = FilterParams::default();
        assert!(!neutral.animated());
        for params in [
            FilterParams {
                grain: 0.1,
                ..neutral
            },
            FilterParams {
                flicker: 0.1,
                ..neutral
            },
            FilterParams {
                jitter: 0.1,
                ..neutral
            },
            FilterParams {
                tape_noise: 0.1,
                ..neutral
            },
            FilterParams {
                dust: 0.1,
                ..neutral
            },
            FilterParams {
                glitch_every: 30.0,
                ..neutral
            },
        ] {
            assert!(params.animated(), "{params:?}");
        }
    }

    #[test]
    fn image_key_ignores_display_effects_and_unused_time() {
        let base = FilterParams {
            time: 2.0,
            ..FilterParams::default()
        };
        let display = FilterParams {
            time: 7.0,
            scanlines: 1.0,
            flicker: 0.5,
            glow: 0.4,
            output_size: [10.0, 10.0],
            ..base
        };
        assert_eq!(base.image_key(), display.image_key());
        let grainy = FilterParams { grain: 0.2, ..base };
        let same_field = FilterParams {
            time: 2.005,
            ..grainy
        };
        let next_field = FilterParams {
            time: 2.02,
            ..grainy
        };
        assert_eq!(grainy.image_key(), same_field.image_key());
        assert_ne!(grainy.image_key(), next_field.image_key());
        assert_ne!(
            base.image_key(),
            FilterParams { sepia: 0.5, ..base }.image_key()
        );
    }
}
