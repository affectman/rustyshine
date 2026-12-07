// Fullscreen procedural scene for an independent, bounded WDDM graphics workload.
float4 vertex(uint id : SV_VertexID) : SV_Position {
    float2 uv = float2((id << 1) & 2, id & 2);
    return float4(uv * float2(2, -2) + float2(-1, 1), 0, 1);
}

float4 pixel(float4 position : SV_Position) : SV_Target {
    float2 p = position.xy * 0.002;
    [loop] for (int i = 0; i < 48; ++i) {
        p = float2(sin(p.x + p.y + i * 0.04), cos(p.y - p.x)) + 0.8 * p;
    }
    return float4(frac(p), frac(p.x + p.y), 1);
}
