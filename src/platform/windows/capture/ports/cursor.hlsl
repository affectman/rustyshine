cbuffer Pointer : register(b0) { int2 pos; int kind; int linear_hdr; }
Texture2D<float4> desktop : register(t0);
Texture2D<uint4> shape : register(t1);
float4 vertex(uint id:SV_VertexID):SV_Position {
    return float4(id==1?3:-1,id==2?-3:1,0,1);
}
float3 to_linear(float3 c) {
    return lerp(c / 12.92, pow((c + 0.055) / 1.055, 2.4), step(0.04045, c));
}

float3 to_srgb(float3 c) {
    c = saturate(c);
    return lerp(c * 12.92, 1.055 * pow(c, 1.0 / 2.4) - 0.055, step(0.0031308, c));
}

float4 pixel(float4 p:SV_Position):SV_Target{
    int2 xy=int2(p.xy); float3 bg=desktop.Load(int3(xy,0)).rgb;
    uint4 c=shape.Load(int3(xy-pos,0));
    if(linear_hdr!=0) {
        if(kind==2) return float4(lerp(bg,to_linear(float3(c.rgb)/255.),c.a/255.),1);
        if(c.a==0) return float4(to_linear(float3(c.rgb)/255.),1);
        if(all(c.rgb==0)) return float4(bg,1);
        uint3 legacy=uint3(round(to_srgb(bg)*255));
        return float4(to_linear(float3(legacy ^ c.rgb)/255.),1);
    }
    if(kind==2) return float4(lerp(bg,float3(c.rgb)/255.,c.a/255.),1);
    uint3 b=uint3(round(bg*255));
    if(kind==1) b=(b & (c.a != 0 ? 255u : 0u)) ^ c.rgb;
    else b=c.a != 0 ? b ^ c.rgb : c.rgb;
    return float4(float3(b)/255.,1);
}
