cbuffer Filters : register(b0) {
    float brightness, contrast, gamma, saturation;
    float hue, temperature, tint, grayscale;
    float sepia, invert, posterize, palette;
    float colorblind, curvature, rounded, pixelate;
    float aberration, sharpen, scanlines, grille;
    float mask, vignette, grain, flicker;
    float jitter, glow, time, seed;
    float2 output_size, source_size;
    float4 source_uv;
};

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

float noise(float2 position) {
    float3 p = frac(float3(position.xyx) * 0.1031);
    p += dot(p, p.yzx + 33.33);
    return frac((p.x + p.y) * p.z);
}

float noise(float3 position) {
    float3 p = frac(position * 0.1031);
    p += dot(p, p.zyx + 31.32);
    return frac((p.x + p.y) * p.z);
}

float3 sample_color(float2 uv) {
    return image.Sample(linear_clamp, uv).rgb;
}

float3 rotate_hue(float3 rgb) {
    float y = dot(rgb, float3(0.299, 0.587, 0.114));
    float i = dot(rgb, float3(0.595716, -0.274453, -0.321263));
    float q = dot(rgb, float3(0.211456, -0.522591, 0.311135));
    float s, c;
    sincos(radians(hue), s, c);
    float rotated_i = i*c - q*s;
    q = i*s + q*c;
    i = rotated_i;
    return y + float3(0.9563*i + 0.6210*q, -0.2721*i - 0.6474*q, -1.1070*i + 1.7046*q);
}

float3 simulate_colorblind(float3 c) {
    // Full-severity Machado, Oliveira and Fernandes matrices operate in linear RGB.
    float3 linear_rgb = lerp(c / 12.92, pow((c + 0.055) / 1.055, 2.4), step(0.04045, c));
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
    linear_rgb = saturate(linear_rgb);
    return lerp(linear_rgb * 12.92, 1.055 * pow(linear_rgb, 1.0 / 2.4) - 0.055, step(0.0031308, linear_rgb));
}

float3 map_palette(float3 c) {
    float y = dot(saturate(c), rec709);
    if (palette < 1.5) return lerp(float3(0.07, 0.03, 0.22), float3(0.99, 0.81, 0.42), y);
    if (palette < 2.5) return lerp(float3(0.04, 0.015, 0.0), float3(1.0, 0.69, 0.19), y);
    if (palette < 3.5) return lerp(float3(0.0, 0.035, 0.01), float3(0.40, 1.0, 0.34), y);
    if (y < 0.25) return float3(0.06, 0.22, 0.06);
    if (y < 0.50) return float3(0.19, 0.38, 0.19);
    if (y < 0.75) return float3(0.55, 0.67, 0.06);
    return float3(0.61, 0.74, 0.06);
}

float4 ps_main(Vertex input) : SV_Target {
    float2 uv = source_uv.xy + input.uv * source_uv.zw;
    float2 centered = uv * 2.0 - 1.0;
    centered *= 1.0 + curvature * dot(centered, centered);
    if (any(abs(centered) > 1.0) ||
        (rounded > 0 && length(max(abs(centered) - (1.0 - rounded), 0)) > rounded)) {
        return float4(0, 0, 0, 1);
    }
    uv = centered * 0.5 + 0.5;
    if (pixelate > 1.0) {
        uv = (floor(uv * source_size / pixelate) + 0.5) * pixelate / source_size;
    }
    float2 pixel = floor(input.position.xy);
    if (jitter > 0) {
        uv.x += (noise(float2(floor(pixel.y / 3), floor(time * 36) + seed)) - 0.5)
            * jitter / source_size.x;
    }

    float2 texel = 1.0 / source_size;
    float3 c = sample_color(uv);
    if (aberration > 0) {
        float2 offset = float2(aberration * texel.x, 0);
        c.r = sample_color(uv + offset).r;
        c.b = sample_color(uv - offset).b;
    }
    float3 halo = 0;
    if (sharpen > 0 || glow > 0) {
        float2 radius = texel * (sharpen > 0 ? 1.0 : 2.0);
        float3 blur = (sample_color(uv + float2(radius.x, 0)) + sample_color(uv - float2(radius.x, 0))
                     + sample_color(uv + float2(0, radius.y)) + sample_color(uv - float2(0, radius.y))) * 0.25;
        halo = max(0, blur - 0.5) * glow * 0.35;
        c += (c - blur) * sharpen;
    }
    // Grain is part of the image: grading tints it and the screen effects below shade it.
    // The frame is a separate hash input. Adding it to y would move one pattern up a row per frame.
    if (grain > 0) c += (noise(float3(pixel, floor(time * 60) + seed)) - 0.5) * grain;

    c = ((c + brightness) - 0.5) * contrast + 0.5;
    c = pow(saturate(c), 1.0 / max(gamma, 0.01));
    c = lerp(dot(c, rec709).xxx, c, saturation);
    if (hue != 0) c = rotate_hue(c);
    c += float3(0.18, 0.035, -0.18) * temperature + float3(0.10, -0.16, 0.10) * tint;
    c = lerp(c, dot(c, rec709).xxx, grayscale);
    float3 toned = mul(float3x3(0.393, 0.769, 0.189,
                                 0.349, 0.686, 0.168,
                                 0.272, 0.534, 0.131), c);
    c = lerp(c, toned, sepia);
    c = lerp(c, 1.0 - c, invert);
    if (posterize >= 2.0) c = round(saturate(c) * (posterize - 1.0)) / (posterize - 1.0);
    if (palette >= 1.0) c = map_palette(c);
    if (colorblind >= 1.0) c = simulate_colorblind(saturate(c));

    c *= 1.0 - scanlines * fmod(pixel.y, 2.0);
    float stripe = fmod(pixel.x, 3.0);
    float3 phosphor = 1.0 - abs(stripe.xxx - float3(0, 1, 2));
    phosphor = saturate(phosphor);
    c *= lerp(1.0, phosphor, grille);
    float triad = fmod(pixel.x + fmod(pixel.y, 2.0), 3.0);
    float3 shadow = saturate(1.0 - abs(triad.xxx - float3(0, 1, 2)));
    c *= lerp(1.0, shadow * (1.0 - 0.20 * fmod(pixel.y, 2.0)), mask);
    float2 edge = (input.position.xy / output_size) * 2.0 - 1.0;
    c *= 1.0 - vignette * saturate(dot(edge, edge) * 0.65);
    if (flicker > 0) c *= 1.0 - flicker * noise(float2(seed, floor(time * 48)));
    return float4(saturate(c + halo), 1);
}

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
