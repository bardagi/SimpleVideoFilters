// Two passes, in the order light takes through a real chain:
//   ps_image   (source size): signal and film damage, then the color grade and stylize steps.
//              It writes linear light into an sRGB texture, so filtering and mips blend correctly.
//   ps_display (output size): the screen the image is shown on, in linear light: curvature,
//              lens aberration, scanlines, phosphor mask, glow, vignette and flicker.
// Sizes written "at 1080p" scale with the image height, so presets look alike at any window size.

cbuffer Filters : register(b0) {
    float brightness, contrast, gamma, saturation;
    float hue, temperature, tint, grayscale;
    float sepia, invert, posterize, palette;
    float colorblind, curvature, rounded, pixelate;
    float aberration, sharpen, scanlines, grille;
    float mask, vignette, grain, flicker;
    float jitter, glow, time, seed;
    float bleed, tape_noise, dust, dither;
    float2 output_size, source_size;
    float glitch_every, glitch_length;
};

// ps_image reads the captured frame here. ps_display reads the graded image through an sRGB view,
// so its samples are already linear.
Texture2D<float4> image : register(t0);
SamplerState linear_clamp : register(s0);

struct Vertex {
    float4 position : SV_Position;
    float2 uv : TEXCOORD0;
};

Vertex vs_main(uint id : SV_VertexID) {
    Vertex output;
    output.uv = float2((id << 1) & 2, id & 2);
    output.position = float4(output.uv * float2(2, -2) + float2(-1, 1), 0, 1);
    return output;
}

static const float3 rec709 = float3(0.2126, 0.7152, 0.0722);

float luma(float3 c) {
    return dot(c, rec709);
}

float3 to_linear(float3 c) {
    c = saturate(c);
    return c <= 0.04045 ? c / 12.92 : pow((c + 0.055) / 1.055, 2.4);
}

float3 to_srgb(float3 c) {
    c = saturate(c);
    return c <= 0.0031308 ? c * 12.92 : 1.055 * pow(c, 1.0 / 2.4) - 0.055;
}

float3 rgb_to_yiq(float3 c) {
    return float3(dot(c, float3(0.299, 0.587, 0.114)),
                  dot(c, float3(0.595716, -0.274453, -0.321263)),
                  dot(c, float3(0.211456, -0.522591, 0.311135)));
}

float3 yiq_to_rgb(float3 c) {
    return c.x + float3(0.9563 * c.y + 0.6210 * c.z,
                        -0.2721 * c.y - 0.6474 * c.z,
                        -1.1070 * c.y + 1.7046 * c.z);
}

// ---------------------------------------------------------------------------------------------
// Noise. Integer hashing keeps its quality at any time or position, where float hashes of large
// frame counts turn patterned.

uint3 pcg3d(uint3 v) {
    v = v * 1664525u + 1013904223u;
    v.x += v.y * v.z;
    v.y += v.z * v.x;
    v.z += v.x * v.y;
    v ^= v >> 16u;
    v.x += v.y * v.z;
    v.y += v.z * v.x;
    v.z += v.x * v.y;
    return v;
}

// Three uniform values in [0, 1) for a lattice point, a frame and a salt that separates uses.
float3 hash3(int2 cell, uint frame, uint salt) {
    uint3 h = pcg3d(uint3(asuint(cell), frame * 0x9E3779B9u ^ (salt + uint(seed) * 0x85EBCA6Bu)));
    return float3(h >> 8u) * (1.0 / 16777216.0);
}

float hash1(int2 cell, uint frame, uint salt) {
    return hash3(cell, frame, salt).x;
}

// Smooth noise in [0, 1): lattice hashes blended with a smoothstep.
float value_noise(float2 p, uint frame, uint salt) {
    float2 i = floor(p);
    float2 f = p - i;
    f = f * f * (3.0 - 2.0 * f);
    int2 c = int2(i);
    float a = hash1(c, frame, salt);
    float b = hash1(c + int2(1, 0), frame, salt);
    float d = hash1(c + int2(0, 1), frame, salt);
    float e = hash1(c + int2(1, 1), frame, salt);
    return lerp(lerp(a, b, f.x), lerp(d, e, f.x), f.y);
}

// Ordered-dither threshold in (0, 1) from an 8x8 Bayer matrix.
float bayer(uint2 p) {
    uint x = p.x & 7u;
    uint v = x ^ (p.y & 7u);
    uint m = ((v & 1u) << 5) | ((x & 1u) << 4) | ((v & 2u) << 2) | ((x & 2u) << 1)
           | ((v & 4u) >> 1) | ((x & 4u) >> 2);
    return (m + 0.5) / 64.0;
}

// ---------------------------------------------------------------------------------------------
// Color grade and stylize. These work on display-encoded values, where the sliders feel even.

float3 apply_contrast(float3 c) {
    if (contrast > 1.0) {
        // A film-like S-curve with slope `contrast` at mid-gray. It rolls off instead of clipping.
        float3 x = saturate(c);
        float3 low = 0.5 * pow(2.0 * x, contrast);
        float3 high = 1.0 - 0.5 * pow(2.0 - 2.0 * x, contrast);
        return x < 0.5 ? low : high;
    }
    return lerp(0.5, c, contrast);
}

float3 apply_saturation(float3 c) {
    float y = luma(c);
    float3 d = c - y;
    if (saturation <= 1.0) return y + d * saturation;
    // The largest scale that keeps every channel in [0, 1]. Approaching it smoothly keeps the hue,
    // where clipping single channels would shift it and flatten gradients.
    float3 room = d > 0.0 ? (1.0 - y) / max(d, 1e-6) : (d < 0.0 ? y / max(-d, 1e-6) : 1e6);
    float limit = clamp(min(room.x, min(room.y, room.z)) - 1.0, 0.0, 100.0);
    float boost = saturation - 1.0;
    float scale = 1.0 + limit * (1.0 - exp(-boost / max(limit, 1e-4)));
    return y + d * scale;
}

float3 rotate_hue(float3 rgb) {
    float3 yiq = rgb_to_yiq(rgb);
    float s, c;
    sincos(radians(hue), s, c);
    yiq.yz = float2(yiq.y * c - yiq.z * s, yiq.y * s + yiq.z * c);
    return yiq_to_rgb(yiq);
}

// White balance: channel gains in linear light, like a camera. Black stays black and the
// luminance of neutral tones is kept.
float3 white_balance(float3 c) {
    float3 gain = exp2(float3(0.8, 0.0, -0.8) * temperature + float3(0.3, -0.45, 0.3) * tint);
    gain /= dot(gain, rec709);
    return to_srgb(to_linear(c) * gain);
}

// Toned print: deep brown shadows, warm midtones, cream highlights. Each tint has a luma of about 1,
// so toning keeps the image's brightness.
float3 sepia_tone(float y) {
    const float3 shadow = float3(1.45, 0.90, 0.52);
    const float3 middle = float3(1.30, 0.94, 0.60);
    const float3 light = float3(1.06, 1.00, 0.85);
    float3 tone = y < 0.5 ? lerp(shadow, middle, y * 2.0) : lerp(middle, light, y * 2.0 - 1.0);
    return saturate(y * tone);
}

static const float3 handheld[4] = {
    float3(0.06, 0.22, 0.06),
    float3(0.19, 0.38, 0.19),
    float3(0.55, 0.67, 0.06),
    float3(0.61, 0.74, 0.06),
};

float3 map_palette(float3 c, float threshold) {
    float y = luma(saturate(c));
    if (palette < 1.5) return lerp(float3(0.07, 0.03, 0.22), float3(0.99, 0.81, 0.42), y);
    if (palette < 3.5) {
        // Monochrome tube: one phosphor color whose emission follows the signal in linear light,
        // over the faint glow of an unlit screen.
        float3 phosphor = palette < 2.5 ? float3(1.0, 0.434, 0.030) : float3(0.133, 1.0, 0.095);
        return to_srgb(phosphor * lerp(0.006, 1.0, to_linear(y.xxx).x));
    }
    return handheld[(int)clamp(floor(y * 3.0 + threshold), 0.0, 3.0)];
}

float3 simulate_colorblind(float3 c) {
    // Full-severity Machado, Oliveira and Fernandes matrices operate in linear RGB.
    float3 linear_rgb = to_linear(c);
    if (colorblind < 1.5) {
        linear_rgb = mul(float3x3(0.152286, 1.052583, -0.204868,
                                  0.114503, 0.786281, 0.099216,
                                 -0.003882, -0.048116, 1.051998), linear_rgb);
    } else if (colorblind < 2.5) {
        linear_rgb = mul(float3x3(0.367322, 0.860646, -0.227968,
                                  0.280085, 0.672501, 0.047413,
                                 -0.011820, 0.042940, 0.968881), linear_rgb);
    } else {
        linear_rgb = mul(float3x3(1.255528, -0.076749, -0.178779,
                                 -0.078411, 0.930809, 0.147602,
                                  0.004733, 0.691367, 0.303900), linear_rgb);
    }
    return to_srgb(linear_rgb);
}

float3 grade(float3 c, uint2 dither_cell) {
    c += brightness;
    c = apply_contrast(c);
    c = pow(saturate(c), 1.0 / max(gamma, 0.01));
    if (saturation != 1.0) c = apply_saturation(c);
    if (hue != 0.0) c = rotate_hue(c);
    if (temperature != 0.0 || tint != 0.0) c = white_balance(c);
    c = lerp(c, luma(c).xxx, grayscale);
    if (sepia > 0.0) c = lerp(c, sepia_tone(luma(saturate(c))), sepia);
    c = lerp(c, 1.0 - c, invert);
    // Without dither, levels round to the nearest step. With it, a Bayer pattern spreads them.
    float threshold = lerp(0.5, bayer(dither_cell), dither);
    if (posterize >= 2.0) {
        float steps = posterize - 1.0;
        c = saturate(floor(saturate(c) * steps + threshold) / steps);
    }
    if (palette >= 1.0) c = map_palette(c, threshold);
    if (colorblind >= 1.0) c = simulate_colorblind(saturate(c));
    return saturate(c);
}

// ---------------------------------------------------------------------------------------------
// Pass 1: the image.

float3 fetch(float2 px) {
    return image.SampleLevel(linear_clamp, px / source_size, 0).rgb;
}

// The average of the pixelate block around `px`. Taps sit between texels, so each bilinear tap
// averages four of them. Averaging keeps blocks steady on moving video, where one tap shimmers.
float3 block(float2 px) {
    if (pixelate <= 1.0) return fetch(px);
    float2 origin = floor(px / pixelate) * pixelate;
    int taps = (int)clamp(ceil(pixelate * 0.5), 1.0, 4.0);
    float3 sum = 0;
    [loop] for (int y = 0; y < taps; y++) {
        [loop] for (int x = 0; x < taps; x++) {
            sum += fetch(origin + (float2(x, y) + 0.5) * pixelate / taps);
        }
    }
    return sum / (taps * taps);
}

float4 ps_image(Vertex input) : SV_Target {
    float2 size = source_size;
    float scale = size.y / 1080.0;
    // Pass 1 changes at most once per 60 Hz field, so the renderer can reuse it between fields.
    uint field = uint(time * 60.0);
    float t = field / 60.0;
    uint film = field * 2u / 5u;   // 24 fps
    float2 cell = floor(input.position.xy);
    float2 px = input.position.xy;
    float blocks = max(pixelate, 1.0);

    // Gate weave: the film frame sits a little differently in the projector gate each time.
    if (dust > 0.0) {
        float2 drift = float2(value_noise(float2(film * 0.11, 0.5), 0, 11),
                              value_noise(float2(film * 0.07, 3.5), 0, 12)) - 0.5;
        float2 shake = hash3(int2(0, 0), film, 13).xy - 0.5;
        px += (drift * float2(2.0, 3.0) + shake * float2(0.6, 0.8)) * dust * scale;
    }

    // A bad stretch of tape: once in a while the deck loses tracking and vertical hold for a few
    // seconds. Each stretch has its own start, severity, roll and noise band.
    float trouble = 0.0;
    float band = 0.0;
    bool blanked = false;
    float3 traits = 0;
    if (glitch_every > 0.0 && glitch_length > 0.0) {
        float span = glitch_length;
        float window = max(glitch_every, span + 1.0);
        float k = floor(t / window);
        float3 when = hash3(int2(k, 0), 0, 71);
        float age = t - (k * window + when.x * (window - span));
        if (age >= 0.0 && age <= span) {
            traits = hash3(int2(k, 1), 0, 72);
            float edge = min(0.25, span * 0.3);
            trouble = smoothstep(0.0, edge, age) * smoothstep(0.0, edge, span - age);
            // The damage comes and goes in bursts.
            trouble *= (0.6 + 0.4 * traits.x) * (0.55 + 0.45 * value_noise(float2(t * 4.0, k), 0, 73));
            // Some stretches lose vertical hold: the picture rolls a whole number of frames and
            // locks back where it started. The black blanking bar between frames rolls with it.
            float rolls = floor(when.y * 3.0) * (when.z < 0.5 ? -1.0 : 1.0);
            float signal = px.y / size.y + rolls * smoothstep(0.0, 1.0, age / span) * 1.08;
            float v = signal - 1.08 * floor(signal / 1.08);
            blanked = v > 1.0;
            // A band of noise drifts through the picture and tears the lines inside it sideways.
            float center = frac(traits.y + age * (0.1 + 0.3 * traits.z));
            float distance = abs(frac(v - center + 0.5) - 0.5);
            band = (1.0 - smoothstep(0.0, 0.1 + 0.08 * traits.x, distance)) * trouble;
            float tear = hash1(int2(floor(v * 240.0), 3), field, 74) - 0.5;
            float sway = value_noise(float2(v * 3.0, t * 6.0), 0, 75) - 0.5;
            px.x += (tear * 60.0 * band + sway * 14.0 * trouble) * scale;
            px.y = min(v, 1.0) * size.y;
        }
    }

    // VHS timebase error: every tape line lands a little left or right, with a slow wobble down
    // the frame and the head-switching tear in the last lines. All rows of a pixelate block share
    // one offset, so blocks stay whole.
    if (jitter > 0.0) {
        float v = (floor(px.y / blocks) + 0.5) * blocks / size.y;
        float tape_line = floor(v * 240.0);
        float wobble = value_noise(float2(v * 7.0, t * 1.7), 0, 21) - 0.5;
        float tear = hash1(int2(tape_line, 0), field, 22) - 0.5;
        float head = saturate((v - 0.97) / 0.03);
        float skew = head * head * (4.0 + 3.0 * hash1(int2(tape_line, 1), field, 23));
        px.x += (wobble * 1.2 + tear * 0.35 + skew) * jitter * scale;
    }

    float3 c;
    if (bleed > 0.0) {
        // VHS records color at a fraction of the luma bandwidth and a little late: soft luma,
        // smeared and delayed chroma.
        float reach = bleed * 1.2 * scale;
        float3 center = block(px);
        float y = rgb_to_yiq(center).x * 0.5
                + (rgb_to_yiq(block(px - float2(reach, 0))).x
                   + rgb_to_yiq(block(px + float2(reach, 0))).x) * 0.25;
        float width = bleed * 16.0 * scale;
        float delay = bleed * 3.0 * scale;
        float2 iq = 0;
        [unroll] for (int k = -2; k <= 2; k++) {
            iq += rgb_to_yiq(block(px - float2(delay + k * width * 0.25, 0))).yz * (3.0 - abs(k));
        }
        c = yiq_to_rgb(float3(y, iq / 9.0));
    } else {
        c = block(px);
    }

    // Contrast-adaptive sharpening on luma: strong on soft detail, gentle where it would clip.
    // Working on luma keeps color fringes out. Neighbors are whole blocks when pixelated.
    if (sharpen > 0.0) {
        float yn = luma(block(px - float2(0, blocks)));
        float ys = luma(block(px + float2(0, blocks)));
        float yw = luma(block(px - float2(blocks, 0)));
        float ye = luma(block(px + float2(blocks, 0)));
        float yc = luma(c);
        float lo = min(yc, min(min(yn, ys), min(yw, ye)));
        float hi = max(yc, max(max(yn, ys), max(yw, ye)));
        float amp = sqrt(saturate(min(lo, 1.0 - hi) / max(hi, 1e-4)));
        float w = -amp * min(sharpen, 2.0) * 0.1;
        c += (yc + w * (yn + ys + yw + ye)) / (1.0 + 4.0 * w) - yc;
    }

    // Tape noise: faint streaks along a few tape lines, fine snow, wandering chroma noise and
    // occasional dropouts.
    if (tape_noise > 0.0) {
        float2 uv = px / size;
        float row = uv.y * 240.0;
        float tape_line = floor(row);
        // Light fades toward the top and bottom of each tape line, so streaks read as thin glints
        // rather than hard-edged bars.
        float profile = sin(3.14159 * frac(row));
        profile *= profile;
        // Only a few lines carry streaks, and only where the noise peaks.
        float busy = hash1(int2(tape_line, 2), field, 36) < 0.04 + 0.16 * tape_noise ? 1.0 : 0.0;
        float streak = value_noise(float2(uv.x * 28.0, tape_line), field, 31);
        streak = busy * profile * smoothstep(0.7, 1.0, streak);
        // Dropouts: a brief white fleck whose tail fades to the right, where dropout compensation
        // smears it along the line.
        float3 dropout = hash3(int2(tape_line, 0), field, 33);
        float along = (uv.x - dropout.y) / (0.02 + 0.08 * dropout.z);
        float fleck = dropout.x < 0.0025 * tape_noise
            ? smoothstep(0.0, 0.08, along) * pow(saturate(1.0 - along), 2.0) * profile
            : 0.0;
        float snow = hash1(int2(cell), field, 32) - 0.5;
        float2 chroma = float2(value_noise(float2(uv.x * 24.0, tape_line), field, 34),
                               value_noise(float2(uv.x * 24.0, tape_line), field, 35)) - 0.5;
        c += snow * 0.1 * tape_noise + yiq_to_rgb(float3(0, chroma * 0.1 * tape_noise));
        // Blend toward white instead of adding, so bright areas don't clip into flat white bars.
        float light = streak * 0.35 * tape_noise + fleck * 0.8 * min(1.0, 0.4 + tape_noise);
        c = lerp(c, 1.0, saturate(light));
    }

    // Inside the bad patch's band the picture drowns in snow. Elsewhere it turns grainy and washed
    // out, and color drops out when the deck's color killer trips on the weak signal.
    if (trouble > 0.0) {
        float2 uv = px / size;
        float snow = hash1(int2(cell), field, 76);
        float streak = smoothstep(0.5, 1.0, value_noise(float2(uv.x * 20.0, floor(uv.y * 240.0)), field, 77));
        c = lerp(c, (snow * 0.7 + streak * 0.5).xxx, saturate(band * 0.9 + trouble * 0.12));
        c = lerp(c, luma(c).xxx, trouble * traits.z);
        c = lerp(c, 0.54 + (c - 0.5) * 0.75, trouble);
        if (blanked) c = 0.02 + 0.04 * hash1(int2(cell), field, 78);
    }

    // Film grain: roughly Gaussian, mostly in luma with some color, strongest in the midtones.
    // Grain clumps grow with resolution, so it reads as grain rather than pixel noise.
    if (grain > 0.0) {
        float2 q = cell / max(1.0, scale);
        float2 i = floor(q);
        float2 f = q - i;
        f = f * f * (3.0 - 2.0 * f);
        int2 k = int2(i);
        float3 v = lerp(lerp(hash3(k, field, 41), hash3(k + int2(1, 0), field, 41), f.x),
                        lerp(hash3(k + int2(0, 1), field, 41), hash3(k + int2(1, 1), field, 41), f.x),
                        f.y) - 0.5;
        float y = saturate(luma(c));
        float response = 0.35 + 2.6 * y * (1.0 - y);
        c += ((v.x + v.y + v.z) * 0.55 + v * 0.3) * grain * response;
    }

    // Dust and scratches on the print, a new set of specks each film frame. Scratches drift slowly
    // and last a couple of seconds.
    if (dust > 0.0) {
        float cell_size = max(size.y / 9.0, 8.0);
        int2 k = int2(floor(px / cell_size));
        float3 h = hash3(k, film, 51);
        if (h.x < dust * 0.25) {
            float3 g = hash3(k, film, 52);
            float2 center = (float2(k) + 0.2 + 0.6 * h.yz) * cell_size;
            float radius = (1.0 + 5.0 * g.x * g.x) * max(scale, 0.5);
            float2 d = (px - center) * float2(1.0, 1.0 + 2.0 * g.y);
            float cover = saturate(radius + 0.5 - length(d));
            c = lerp(c, g.z < 0.7 ? 0.03 : 0.92, cover * 0.85);
        }
        [unroll] for (uint s = 0; s < 2; s++) {
            uint life = (film + s * 29u) / 40u;
            float3 h2 = hash3(int2(s, life), 0, 53);
            if (h2.x < dust * 0.7 && hash1(int2(s, 7), film, 54) > 0.2) {
                float x = (0.1 + 0.8 * h2.y) * size.x
                        + (value_noise(float2(film * 0.05, s * 5.0), 0, 55) - 0.5) * 40.0 * scale;
                float width = (1.0 + 1.5 * h2.z) * max(scale, 0.6);
                float along = value_noise(float2(px.y / size.y * 4.0, life + s * 11.0), 0, 56);
                float cover = saturate(width * 0.5 + 0.5 - abs(px.x - x)) * smoothstep(0.35, 0.55, along);
                c = lerp(c, h2.z < 0.5 ? 0.85 : 0.08, cover * 0.6);
            }
        }
    }

    // Damage and noise come first, so the grade tints them and the screen effects shade them.
    c = grade(c, uint2(cell / blocks));
    return float4(to_linear(c), 1);
}

// ---------------------------------------------------------------------------------------------
// Pass 2: the display.

// A wide, smooth sample of one mip level: four bilinear taps in a tent around `uv`.
float3 mip_tent(float2 uv, float level) {
    level = max(level, 0.0);
    float2 o = exp2(level) * 0.75 / source_size;
    return (image.SampleLevel(linear_clamp, uv + float2(o.x, o.y), level).rgb
          + image.SampleLevel(linear_clamp, uv + float2(-o.x, o.y), level).rgb
          + image.SampleLevel(linear_clamp, uv + float2(o.x, -o.y), level).rgb
          + image.SampleLevel(linear_clamp, uv + float2(-o.x, -o.y), level).rgb) * 0.25;
}

float3 erf_approx(float3 x) {
    float3 x2 = x * x;
    return sqrt(1.0 - exp(-x2 * (1.2732 + 0.147 * x2) / (1.0 + 0.147 * x2)));
}

float4 ps_display(Vertex input) : SV_Target {
    float2 size = output_size;
    float scale = size.y / 1080.0;
    float2 pixel = floor(input.position.xy);
    float2 centered = input.uv * 2.0 - 1.0;
    // Physical proportions, with the corners at length 1, keep the bulge and corners round on
    // any aspect ratio.
    float2 shape = size / length(size);

    float cover = 1.0;
    if (curvature > 0.0 || rounded > 0.0) {
        float2 physical = centered * shape;
        centered *= 1.0 + curvature * 2.0 * dot(physical, physical);
        // Distance to the rounded screen edge in pixels, anti-aliased over one output pixel.
        float2 half_size = size * 0.5;
        float radius = rounded * min(half_size.x, half_size.y);
        float2 q = abs(centered) * half_size - (half_size - radius);
        float edge = length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - radius;
        float aa = max(length(float2(ddx(edge), ddy(edge))), 1e-3);
        cover = saturate(0.5 - edge / aa);
    }
    float2 uv = centered * 0.5 + 0.5;

    // Lens and convergence error grow from the center: red lands outward, blue inward.
    float3 c;
    if (aberration > 0.0) {
        float2 shift = centered * aberration * scale / size;
        c = float3(image.SampleLevel(linear_clamp, uv + shift, 0).r,
                   image.SampleLevel(linear_clamp, uv, 0).g,
                   image.SampleLevel(linear_clamp, uv - shift, 0).b);
    } else {
        c = image.SampleLevel(linear_clamp, uv, 0).rgb;
    }

    // Scanlines follow the tube's curve. Each channel's beam widens with its brightness, so the
    // gaps show in dark areas and close in highlights, as on a real CRT. Dividing by the beam's
    // mean keeps the average brightness.
    if (scanlines > 0.0) {
        float period = max(2.0, round(size.y / 360.0));
        float position = (uv.y * size.y - 0.5) / period;
        // Two samples a quarter pixel apart smooth the lines where curvature bends them across rows.
        float spread = 0.25 * ddy(position);
        float2 d = frac(position + float2(-spread, spread)) - 0.5;
        float3 sigma = lerp(0.15, 0.5, sqrt(saturate(c)));
        float3 beam = (exp(-0.5 * (d.x / sigma) * (d.x / sigma))
                     + exp(-0.5 * (d.y / sigma) * (d.y / sigma))) * 0.5;
        float3 mean = sigma * 2.5066 * erf_approx(0.3536 / sigma);
        c *= lerp(1.0, beam / mean, scanlines);
    }

    // Phosphor masks boost the lit phosphor and dim the others, so each channel keeps its average.
    if (grille > 0.0 || mask > 0.0) {
        uint2 phosphor = uint2(pixel / (size.y > 1800.0 ? 2.0 : 1.0));
        uint stripe = phosphor.x % 3u;
        float3 lit_phosphor = float3(stripe == 0u, stripe == 1u, stripe == 2u);
        if (grille > 0.0) c *= lerp(1.0 - 0.65 * grille, 1.0 + 1.3 * grille, lit_phosphor);
        if (mask > 0.0) {
            // Slot mask: the same stripes, broken by a dark row staggered between neighboring triads.
            float gap = 1.0 - 0.7 * mask;
            uint row = (phosphor.y + ((phosphor.x / 3u) & 1u) * 2u) % 4u;
            c *= lerp(1.0 - 0.65 * mask, 1.0 + 1.3 * mask, lit_phosphor)
               * ((row == 3u ? gap : 1.0) * 4.0 / (3.0 + gap));
        }
    }

    // Glow: light scattered in the glass or lens, taken from the graded image's mips. It is not
    // masked, and bright light scatters most.
    if (glow > 0.0) {
        float lod = log2(max(scale, 1e-3));
        float3 light = mip_tent(uv, 2.0 + lod) * 0.45
                     + mip_tent(uv, 4.0 + lod) * 0.35
                     + mip_tent(uv, 6.0 + lod) * 0.20;
        float level = luma(light);
        c += light * (level / (level + 0.25)) * glow * 0.9;
    }

    // Natural vignetting follows the cos^4 law.
    if (vignette > 0.0) {
        float2 r = centered * shape;
        float falloff = 1.0 + 2.0 * vignette * dot(r, r);
        c /= falloff * falloff;
    }

    // Projector flicker: a jump per film frame plus a slow drift, averaging to no change.
    if (flicker > 0.0) {
        float jump = hash1(int2(0, 0), uint(time * 24.0), 61) - 0.5;
        float drift = value_noise(float2(time * 1.3, 0.5), 0, 62) - 0.5;
        c *= 1.0 + flicker * (jump * 0.6 + drift * 0.5);
    }

    return float4(to_srgb(c * cover), 1);
}

// ---------------------------------------------------------------------------------------------
// Desktop Duplication reports every overlay present as a change under the overlay.
// Comparing a new capture with the displayed one separates those echoes from real changes.
Texture2D<float4> displayed : register(t1);
RWBuffer<uint> difference : register(u0);

[numthreads(8, 8, 1)]
void cs_compare(uint3 id : SV_DispatchThreadID) {
    uint width, height;
    image.GetDimensions(width, height);
    if (id.x < width && id.y < height && any(image[id.xy] != displayed[id.xy])) {
        difference[0] = 1;
    }
}
