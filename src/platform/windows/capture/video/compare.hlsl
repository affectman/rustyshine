Texture2D<float4> currentFrame : register(t0);
Texture2D<float4> referenceFrame : register(t1);
RWTexture2D<uint> difference : register(u0);
groupshared uint changed;

[numthreads(16, 16, 1)]
void main(uint3 pixel : SV_DispatchThreadID, uint index : SV_GroupIndex) {
    if (index == 0) changed = 0;
    GroupMemoryBarrierWithGroupSync();
    if (any(currentFrame.Load(int3(pixel.xy, 0)).rgb != referenceFrame.Load(int3(pixel.xy, 0)).rgb)) {
        InterlockedOr(changed, 1);
    }
    GroupMemoryBarrierWithGroupSync();
    if (index == 0 && changed) InterlockedOr(difference[uint2(0, 0)], 1);
}
