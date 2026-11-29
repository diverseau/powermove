// light.metal's Direct3D 11 twin, line for line: the first-run stage's
// Powermove mark as a lit object over the dimmed desktop, one full-surface
// pass, premultiplied, display-encoded sRGB (B8G8R8A8_UNORM).
cbuffer Light : register(b0) {
    float2 size;       // output, device pixels
    float2 centre;     // mark origin, device pixels
    float scale;       // device pixels per mark unit
    float exposure;    // body tone mapping: high is white-hot
    float bloom;       // bloom around the mark
    float pool;        // light the mark spills onto the dim under it
    float mark;        // the mark drawn (0 hides it, its light stays)
    float time;        // seconds, for breathing and the body's drift
    float density;     // device pixels per point
    float reach;       // the mark's resting height, device pixels: its light's size
    float soft;        // the outline's softness, device pixels
    float iris;        // the body's colour drift (0–1)
    float angle;       // clockwise mark rotation, radians (0 = upright playhead)
    float pad;
    float4 domain;     // the field's rectangle in mark units: min.xy, max.xy
};
Texture2D<float> field : register(t0);
SamplerState s : register(s0);

float4 light_vertex(uint i : SV_VertexID) : SV_Position {
    float2 q = float2(float((i << 1) & 2), float(i & 2));
    return float4(q * 2. - 1., 0., 1.);
}

float encode(float v) {
    v = clamp(v, 0., 1.);
    return v <= 0.0031308 ? v * 12.92 : 1.055 * pow(v, 1. / 2.4) - 0.055;
}
float3 encode3(float3 c) {
    return float3(encode(c.r), encode(c.g), encode(c.b));
}

float4 light_fragment(float4 position : SV_Position) : SV_Target {
    float2 px = position.xy;
    float h = size.y;
    float2 rel = (px - centre) / scale;
    float ca = cos(angle), sa = sin(angle);
    float2 p = float2(ca * rel.x + sa * rel.y, -sa * rel.x + ca * rel.y);
    float2 lo = domain.xy, hi = domain.zw;
    float2 inside = clamp(p, lo, hi);
    float d = field.SampleLevel(s, (inside - lo) / (hi - lo), 0) + length(p - inside);
    float dpx = d * scale - 0.8 * soft;

    float3 add = float3(0., 0., 0.);
    float breathe = 1. + 0.07 * sin(time * 6.2831853 / 3.4);
    float markH = reach;

    float2 pq = (px - float2(centre.x, centre.y + 0.78 * markH)) / float2(1.9 * markH, 0.42 * markH);
    add += pool * breathe * 0.075 * exp(-dot(pq, pq)) * float3(1.0, 0.52, 0.24);
    float2 hq = (px - centre) / (2.0 * markH);
    add += pool * breathe * 0.010 * exp(-dot(hq, hq)) * float3(1.0, 0.58, 0.32);

    float outside = max(dpx, 0.);
    float near_ = exp(-outside / (0.010 * h));
    float hot = clamp((exposure - 1.6) / 6., 0., 1.);
    float far_ = exp(-outside / ((0.060 + 0.035 * hot) * h));
    float3 glow = lerp(float3(1.0, 0.46, 0.17), float3(1.0, 0.68, 0.42), hot);
    add += bloom * breathe * (0.55 * near_ + 0.20 * far_) * glow;

    float3 lit = float3(0., 0., 0.);
    float cover = 0.;
    if (mark > 0. && dpx < max(2., soft)) {
        float depth = max(-d, 0.);
        float v = clamp((p.y + 55.) / 112., 0., 1.);
        float3 top = float3(1.00, 0.56, 0.20);
        float3 mid = float3(0.96, 0.36, 0.06);
        float3 base = float3(0.76, 0.20, 0.04);
        float3 body = v < 0.45 ? lerp(top, mid, v / 0.45) : lerp(mid, base, (v - 0.45) / 0.55);
        body *= lerp(1.0, 0.78, smoothstep(0., 16., depth));
        float rim = exp(-depth / 2.2);
        body += rim * float3(1.0, 0.48, 0.14) * 0.32;
        float2 sp = (p - float2(-4., -24.)) / float2(18., 24.);
        body += 0.26 * exp(-dot(sp, sp)) * float3(1.0, 0.68, 0.36);
        float drift = time * 0.45 + p.x * 0.016 - p.y * 0.011;
        float3 tint = lerp(lerp(float3(1.0, 0.56, 0.32), float3(1.0, 0.74, 0.34), 0.5 + 0.5 * sin(drift)),
                           float3(1.0, 0.58, 0.26), 0.5 + 0.5 * sin(drift * 0.73 + 2.1));
        body = lerp(body, body * tint * 1.18, 0.35 * iris * (1. - rim));
        body *= 1.45 * (0.96 + 0.04 * breathe);
        lit = 1. - exp(-body * exposure) + add;
        float edgeWidth = max(max(density, 1.), soft);
        cover = clamp(0.5 - dpx / edgeWidth, 0., 1.) * mark;
    }
    return float4(encode3(lit) * cover + encode3(add) * (1. - cover), cover);
}
