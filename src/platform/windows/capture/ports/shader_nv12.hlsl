Texture2D<float4> rgb : register(t0);
SamplerState linear_clamp : register(s0);
Texture2D<uint4> pointer_shape : register(t1);

cbuffer Pointer : register(b1) {
    int2 pointer_origin;
    int2 pointer_size;
    int pointer_kind;
    int2 source_size;
    int pointer_padding;
};

cbuffer Conversion : register(b0) {
    float3 y_dot;
    float y_offset;
    float3 u_dot;
    float uv_offset;
    float3 v_dot;
    float padding;
};

struct Vertex {
    float4 position : SV_Position;
    float2 uv : TEXCOORD0;
};

Vertex vertex(uint id : SV_VertexID) {
    Vertex v;
    v.uv = float2(id == 1 ? 2.0 : 0.0, id == 2 ? 2.0 : 0.0);
    v.position = float4(2.0 * v.uv.x - 1.0, 1.0 - 2.0 * v.uv.y, 0, 1);
    return v;
}

float luma(Vertex v) : SV_Target {
    return dot(rgb.SampleLevel(linear_clamp, v.uv, 0).rgb, y_dot) + y_offset;
}

// H.264 and HEVC streams do not signal the chroma location, so a decoder takes the
// default: chroma sits on the left luma column, halfway between the two rows. A chroma
// pixel covers 2×2 luma pixels; that column is a quarter of a chroma pixel left of its
// center. The HDR pass shifts by the same half luma texel.
float2 sited(float2 uv) {
    return uv - float2(0.25 * ddx(uv.x), 0.0);
}

float2 chroma(Vertex v) : SV_Target {
    float3 color = rgb.SampleLevel(linear_clamp, sited(v.uv), 0).rgb;
    return float2(dot(color, u_dot), dot(color, v_dot)) + uv_offset;
}

float3 compose_sdr(float3 background, uint4 cursor_pixel, int kind) {
    // These color, monochrome and masked-color operations match cursor.hlsl.
    if (kind == 2)
        return lerp(background, float3(cursor_pixel.rgb) / 255., cursor_pixel.a / 255.);
    uint3 rgb8 = uint3(round(background * 255.));
    if (kind == 1)
        rgb8 = (rgb8 & (cursor_pixel.a != 0 ? 255u : 0u)) ^ cursor_pixel.rgb;
    else
        rgb8 = cursor_pixel.a != 0 ? rgb8 ^ cursor_pixel.rgb : cursor_pixel.rgb;
    return float3(rgb8) / 255.;
}

float3 composed_texel(int2 xy) {
    float3 background = rgb.Load(int3(xy, 0)).rgb;
    int2 offset = xy - pointer_origin;
    if (all(offset >= 0) && all(offset < pointer_size)) {
        uint4 cursor_pixel = pointer_shape.Load(int3(offset, 0));
        // The separate cursor pass writes an 8-bit UNORM target before conversion.
        return round(saturate(compose_sdr(background, cursor_pixel, pointer_kind)) * 255.) / 255.;
    }
    return background;
}

float3 sample_composed(float2 uv) {
    float2 position = uv * source_size - 0.5;
    int2 low = int2(floor(position));
    int2 a = clamp(low, 0, source_size - 1);
    int2 b = clamp(low + 1, 0, source_size - 1);
    if (any(b < pointer_origin) || any(a >= pointer_origin + pointer_size))
        return rgb.SampleLevel(linear_clamp, uv, 0).rgb;
    float2 weight = frac(position);
    return lerp(lerp(composed_texel(a), composed_texel(int2(b.x, a.y)), weight.x),
                lerp(composed_texel(int2(a.x, b.y)), composed_texel(b), weight.x), weight.y);
}

float luma_cursor(Vertex v) : SV_Target {
    return dot(sample_composed(v.uv), y_dot) + y_offset;
}

float2 chroma_cursor(Vertex v) : SV_Target {
    float3 color = sample_composed(sited(v.uv));
    return float2(dot(color, u_dot), dot(color, v_dot)) + uv_offset;
}

float3 scrgb_to_pq(float2 uv) {
    // Windows scRGB is linear sRGB with white 1.0 at 80 cd/m².
    const float3x3 rec709_to_2020 = float3x3(
        0.6274039, 0.3292830, 0.0433131,
        0.0690973, 0.9195404, 0.0113623,
        0.0163914, 0.0880133, 0.8955953);
    float3 linear2020 = mul(rec709_to_2020, rgb.SampleLevel(linear_clamp, uv, 0).rgb);
    float3 p = pow(saturate(linear2020 * (80.0 / 10000.0)), 2610.0 / 16384.0);
    return pow((3424.0 / 4096.0 + (2413.0 / 128.0) * p) /
               (1.0 + (2392.0 / 128.0) * p), 2523.0 / 32.0);
}

static const float3 rec2020_luma = float3(0.2627, 0.6780, 0.0593);

float hdr_luma(Vertex v) : SV_Target {
    float signal = dot(scrgb_to_pq(v.uv), rec2020_luma);
    // A static, zero-mean Bayer tile spreads the 10-bit rounding error
    // without turning a still desktop into frame-to-frame encoder noise.
    uint2 pixel = uint2(v.position.xy);
    uint xor_xy = pixel.x ^ pixel.y;
    uint coarse = 2 * (xor_xy & 1) + (pixel.y & 1);
    uint fine = (xor_xy & 2) + ((pixel.y >> 1) & 1);
    float dither = (4 * coarse + fine + 0.5) * (1.0 / 16.0) - 0.5;
    float code = 64.0 + 876.0 * saturate(signal);
    // Fade the tile out where the signal already crosses a code every few
    // pixels. Adding high-frequency detail there costs bits without breaking broad bands.
    float strength = 1.0 - smoothstep(0.125, 0.1875, fwidth(code));
    return clamp(round(code + strength * dither), 64.0, 940.0) * (64.0 / 65535.0);
}

float2 hdr_chroma(Vertex v) : SV_Target {
    // HEVC's default chroma location is left-aligned and vertically centered.
    float2 delta = y_dot.xy;
    float3 pq = 0.5 * (scrgb_to_pq(v.uv - delta) +
                       scrgb_to_pq(v.uv + float2(-delta.x, delta.y)));
    float l = dot(pq, rec2020_luma);
    float2 cbcr = (pq.br - l) / float2(1.8814, 1.4746);
    return round(512.0 + 896.0 * clamp(cbcr, -0.5, 0.5)) * (64.0 / 65535.0);
}
