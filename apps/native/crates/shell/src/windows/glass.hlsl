// Liquid Glass for a surface over another window of the app (a menu, the
// palette over the editor): what that window shows under the surface,
// frosted, its colour kept, bent by the glass's rim (content near an edge
// is drawn from further in, magnified, as through the edge of a lens, its
// colours parting a little), and lit along the rim. Two passes over the
// source (the window's last frame, premultiplied B8G8R8A8_UNORM): a
// horizontal Gaussian into a scratch texture, then the vertical one at the
// bent position. Output premultiplied, transparent outside the rounded
// shape and wherever the source is (the host's frost shows there).
cbuffer Glass : register(b0) {
    float2 size;       // output, device pixels
    float2 origin;     // the output's top-left in the source, device pixels
    float2 source;     // the source's size, device pixels
    float radius;      // corner radius, device pixels
    float lens;        // the bending band's width from the edge, device pixels
    float bend;        // how far in the edge draws from, as a share of `lens`
    float sigma;       // the frost's deviation, device pixels
    float saturation;  // colour kept: 1 unchanged
    float rim;         // the rim light's strength (0–1)
    float density;     // device pixels per point
    float margin;      // rows above and below the output in the scratch
    float2 pad;
};
Texture2D<float4> src : register(t0);
Texture2D<float4> scratch : register(t1);  // pass 1's rows
SamplerState s : register(s0);

float4 glass_vertex(uint i : SV_VertexID) : SV_Position {
    float2 q = float2(float((i << 1) & 2), float(i & 2));
    return float4(q * 2. - 1., 0., 1.);
}

// A Gaussian along `axis` at `at` (texels of `t`, `extent` its size), its
// taps paired into bilinear fetches.
float4 gauss(Texture2D<float4> t, float2 extent, float2 at, float2 axis) {
    if (sigma < 0.5) return t.SampleLevel(s, at / extent, 0.);
    float reach = ceil(sigma * 3.);
    float4 sum = t.SampleLevel(s, at / extent, 0.);
    float total = 1.;
    for (float i = 1.; i <= reach; i += 2.) {
        float w0 = exp(-(i * i) / (2. * sigma * sigma));
        float j = i + 1.;
        float w1 = exp(-(j * j) / (2. * sigma * sigma));
        float w = w0 + w1;
        float o = (i * w0 + j * w1) / w;
        sum += (t.SampleLevel(s, (at + axis * o) / extent, 0.) +
                t.SampleLevel(s, (at - axis * o) / extent, 0.)) * w;
        total += 2. * w;
    }
    return sum / total;
}

// Pass 1: rows of the source under the output, `margin` more above and
// below, blurred across.
float4 glass_across(float4 position : SV_Position) : SV_Target {
    float2 at = origin + position.xy - float2(0., margin);
    return gauss(src, source, at, float2(1., 0.));
}

// The rounded rectangle's signed distance (negative inside) and outward
// normal at `p`.
float shape(float2 p, out float2 normal) {
    float2 half_size = size * 0.5;
    float2 rel = p - half_size;
    float2 sgn = float2(rel.x < 0. ? -1. : 1., rel.y < 0. ? -1. : 1.);
    float r = min(radius, min(half_size.x, half_size.y));
    float2 q = abs(rel) - (half_size - r);
    if (q.x > 0. && q.y > 0.) {
        normal = sgn * normalize(q);
    } else if (q.x > q.y) {
        normal = float2(sgn.x, 0.);
    } else {
        normal = float2(0., sgn.y);
    }
    return length(max(q, 0.)) + min(max(q.x, q.y), 0.) - r;
}

float3 saturate_by(float3 c, float k) {
    float l = dot(c, float3(0.2125, 0.7154, 0.0721));
    return max(lerp(float3(l, l, l), c, k), 0.);
}

// Pass 2: down the scratch at the bent position, then the rim.
float4 glass_down(float4 position : SV_Position) : SV_Target {
    float2 p = position.xy;
    float2 n;
    float d = shape(p, n);
    float cover = saturate(0.5 - d);
    if (cover <= 0.) return 0.;
    float2 extent = float2(size.x, size.y + 2. * margin);
    // Through the rim: an edge pixel draws from `bend * lens` further in,
    // easing to none at the band's inner side.
    float t = saturate(1. + d / lens);
    float pull = bend * lens * t * t;
    float2 at = p + float2(0., margin);
    float4 c;
    if (pull > 0.01) {
        // Red bends least, blue most: a faint parting at the very edge.
        float4 r = gauss(scratch, extent, at - n * pull * 0.94, float2(0., 1.));
        float4 g = gauss(scratch, extent, at - n * pull, float2(0., 1.));
        float4 b = gauss(scratch, extent, at - n * pull * 1.06, float2(0., 1.));
        c = float4(r.r, g.g, b.b, g.a);
    } else {
        c = gauss(scratch, extent, at, float2(0., 1.));
    }
    // Colour kept (premultiplied: about the straight colour).
    if (c.a > 0.0001) {
        c.rgb = saturate_by(c.rgb / c.a, saturation) * c.a;
    }
    // The rim: light along the top-left of the edge, a fainter bounce
    // along the bottom-right, a hairline at the very edge.
    float2 light = normalize(float2(-0.45, -1.));
    float facing = max(dot(n, light), 0.);
    float bounce = max(dot(n, -light), 0.);
    float band = saturate(1. + d / (2.5 * density));
    float hairline = saturate(1. + d / density);
    float h = rim * (band * band * (0.35 + 0.65 * facing + 0.35 * bounce) * 0.5 + hairline * 0.25);
    c = float4(h, h, h, h) + c * (1. - h);
    return c * cover;
}
