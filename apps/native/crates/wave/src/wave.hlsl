// Port of distortion-waves 0.1.0 (Jakub Antalik), renderer.ts MAIN_FRAG.
// Copyright (c) 2026 Jakub Antalik. MIT; see ../LICENSE.
// Direct3D 11 twin of wave.metal: the same calculations, line for line.
// Calculations and blending stay in display-encoded sRGB, as in WebGL.
// HLSL's pow is exp2(y * log2(x)), undefined for a negative x where Metal's
// is exact: squares are written as products.
cbuffer Uniforms : register(b0) { float4 V[64]; };
cbuffer Filter : register(b1) { float4 C; };
cbuffer DotParams : register(b3) { float4 DC; };
cbuffer Dots : register(b2) { float4 DOTS[256]; };
SamplerState waveSampler : register(s0);
Texture2D<float4> T0 : register(t0);
Texture2D<float4> T1 : register(t1);
Texture2D<float4> T2 : register(t2);
Texture2D<float4> T3 : register(t3);
Texture2D<float4> T4 : register(t4);
Texture2D<float4> T5 : register(t5);

float U(int i) { return V[i >> 2][i & 3]; }
#define uSize (float2(U(0), U(1)))
#define uPx (float2(U(2), U(3)))
#define uF(i) (U(4 + (i)))
#define uContent (int(U(23)))
#define uRevealed (int(U(24)))
#define uLens (int(U(25)))
#define uLive (int(U(26)))
#define uSame (int(U(27)))
#define uRound (int(U(28)))
#define uFloor (U(29))
#define uAmplitude (U(30))
#define uLensWidth (U(31))
#define uAberration (U(32))
#define uBlur (U(33))
#define uBlurAhead (U(34))
#define uBlurBehind (U(35))
#define uNear (U(36))
#define uPalCount (int(U(64)))
#define uAhead (float3(U(65), U(66), U(67)))
#define uBehind (float3(U(68), U(69), U(70)))
#define uLead (U(71))
#define uTail (U(72))
#define uStrength (U(73))
#define uRimWidth (U(74))
#define uRimSoftness (U(75))
#define uCorner (U(76))
#define uUneven (U(77))
#define uPulse (U(78))
#define uHairW (U(79))
#define uHairO (U(80))
#define uHairWhite (U(81))

static const float coverZone = 60.0;
static const float PI = 3.14159265;

struct Field { float d; float2 n; float2 q; float2 raw; float g; };

float msign(float x) { return x > 0.0 ? 1.0 : (x < 0.0 ? -1.0 : 0.0); }
float sq(float x) { return x * x; }

float heldAt(float2 p) {
  if (uF(16) <= 0.0) return 1.0;
  return smoothstep(uF(16) * 0.9, uF(16) * 1.8, length(p - float2(uF(0), uF(1))));
}

Field fieldAt(float2 p) {
  float2 raw = p - float2(uF(0), uF(1));
  float cs = cos(uF(14)), sn = sin(uF(14));
  float2 q = float2(cs * raw.x + sn * raw.y, -sn * raw.x + cs * raw.y);
  float spine = uF(2), radius = uF(3), squash = uF(4), time = uF(5), swell = uF(7);
  float mx = q.x * squash;
  float2 v = float2(max(abs(mx) - spine, 0.0), q.y);
  float l = max(length(v), 1e-3);
  float2 grad = float2(v.x * msign(q.x) * squash, v.y) / l;
  float g = max(length(grad), 1e-3);
  float bend;
  if (uF(15) > 0.5) {
    float a = atan2(q.y, q.x);
    bend = 0.62 * sin(2.0 * a + time * 1.1) + 0.38 * sin(3.0 * a - time * 1.5 + 1.7);
  } else {
    float s = mx * 0.0058;
    bend = 0.62 * sin(s + time * 1.1) + 0.38 * sin(s * 2.1 - time * 1.5 + 1.7);
  }
  float2 n = grad / g;
  Field o;
  o.d = (l - radius) / g + swell * bend;
  o.n = float2(cs * n.x - sn * n.y, sn * n.x + cs * n.y);
  o.q = q;
  o.raw = raw;
  o.g = g;
  return o;
}

/* The progressive blur, as the stacked blurred copies: near over sharp, far
   over that, each taking over where the last ends. Every read names its
   level (SampleLevel): these reads sit in branches that differ from one
   pixel to the next, where derivatives are undefined. Premultiplied: a
   screen with clear parts keeps them clear through the lens and the blur. */
float4 side(Texture2D<float4> a, Texture2D<float4> b, Texture2D<float4> c, float2 s, float tn, float tf) {
  float2 uv = clamp(s, float2(0.5, 0.5), uSize - 0.5) / uSize;
  float4 col = a.SampleLevel(waveSampler, uv, 0.0);
  if (tn > 0.0) col = lerp(col, b.SampleLevel(waveSampler, uv, 0.0), tn);
  if (tf > 0.0) col = lerp(col, c.SampleLevel(waveSampler, uv, 0.0), tf);
  return col;
}

static const float3 spectrum[5] = {
  float3(0.571, 0.0, 0.0), float3(0.343, 0.206, 0.0), float3(0.086, 0.588, 0.086), float3(0.0, 0.206, 0.343), float3(0.0, 0.0, 0.571)
};

float4 lensed(int which, float2 s, float2 split, float tn, float tf) {
  if (dot(split, split) < 0.0625) {
    return which == 0 ? side(T0, T1, T2, s, tn, tf) : side(T3, T4, T5, s, tn, tf);
  }
  float4 o = float4(0.0, 0.0, 0.0, 0.0);
  [unroll] for (int i = 0; i < 5; i++) {
    float along = float(i) / 4.0 * 2.0 - 1.0;
    float4 c = which == 0 ? side(T0, T1, T2, s + split * along, tn, tf) : side(T3, T4, T5, s + split * along, tn, tf);
    // Each channel's weights sum to one across the spread; coverage is
    // their mean.
    o += float4(c.rgb * spectrum[i], c.a * 0.2);
  }
  return o;
}

float continuousRectSDF(float2 p, float2 halfSize, float radius) {
  float a = min(radius * 1.528665, min(halfSize.x, halfSize.y));
  float2 q = abs(p) - (halfSize - a);
  if (q.x <= 0.0 || q.y <= 0.0) return max(abs(p.x) - halfSize.x, abs(p.y) - halfSize.y);
  const float n = 3.26;
  float2 u = q / a;
  float norm = pow(pow(u.x, n) + pow(u.y, n), 1.0 / n);
  float2 gg = pow(u / max(norm, 1e-4), float2(n - 1.0, n - 1.0));
  return (norm - 1.0) * a / max(length(gg), 1e-3);
}

/* The area's edge: the continuous corners of an iOS screen, or the circular
   ones CSS draws. */
float edgeSDF(float2 p, float2 halfSize, float radius) {
  if (uRound == 0) return continuousRectSDF(p, halfSize, radius);
  float r = min(radius, min(halfSize.x, halfSize.y));
  float2 q = abs(p) - (halfSize - r);
  return length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - r;
}

float2 perimeterAt(float2 p, float2 halfSize, float r) {
  float ex = max(halfSize.x - r, 0.0);
  float ey = max(halfSize.y - r, 0.0);
  float arc = 0.5 * PI * r;
  float P = 4.0 * (ex + ey + arc);
  float ax = abs(p.x), ay = abs(p.y);
  if (ax > ex && ay > ey) {
    float2 v = p - float2(msign(p.x) * ex, msign(p.y) * ey);
    float a, base;
    if (p.x >= 0.0 && p.y < 0.0) { a = atan2(v.x, -v.y); base = ex; }
    else if (p.x >= 0.0) { a = atan2(v.y, v.x); base = ex + arc + 2.0 * ey; }
    else if (p.y >= 0.0) { a = atan2(-v.x, v.y); base = 3.0 * ex + 2.0 * arc + 2.0 * ey; }
    else { a = atan2(-v.y, -v.x); base = 3.0 * ex + 3.0 * arc + 4.0 * ey; }
    return float2(base + r * clamp(a, 0.0, 0.5 * PI), P);
  }
  bool sideHit = ax > ex ? true : (ay > ey ? false : (halfSize.x - ax) < (halfSize.y - ay));
  if (sideHit) return float2(p.x >= 0.0 ? ex + arc + (p.y + ey) : 3.0 * ex + 3.0 * arc + 2.0 * ey + (ey - p.y), P);
  return float2(p.y < 0.0 ? (p.x >= 0.0 ? p.x : P + p.x) : ex + 2.0 * arc + 2.0 * ey + (ex - p.x), P);
}

float rimThickness(float s, float P) {
  float t = 0.08;
  [unroll] for (int i = 0; i < 7; i++) {
    float3 lump = float3(U(82 + i * 3), U(82 + i * 3 + 1), U(82 + i * 3 + 2));
    float ds = s - lump.x;
    ds -= P * floor(ds / P + 0.5);
    float k = ds / lump.y;
    t += lump.z * exp(-k * k);
  }
  return t / 1.0498;
}

float dither(float2 p) { return frac(52.9829189 * frac(dot(p, float2(0.06711056, 0.00583715)))) - 0.5; }

float3 palette(int i) { return float3(U(37 + i * 3), U(37 + i * 3 + 1), U(37 + i * 3 + 2)); }

float3 paletteAt(float u) {
  float x = frac(u) * float(uPalCount);
  int i = min(int(x), uPalCount - 1);
  int j = i + 1 == uPalCount ? 0 : i + 1;
  float m = frac(x);
  m = m * m * (3.0 - 2.0 * m);
  return lerp(palette(i), palette(j), m);
}

float3 oklabToSRGB(float3 c) {
  float l = c.x + 0.3963377774 * c.y + 0.2158037573 * c.z;
  float m = c.x - 0.1055613458 * c.y - 0.0638541728 * c.z;
  float s = c.x - 0.0894841775 * c.y - 1.2914855480 * c.z;
  l = l * l * l; m = m * m * m; s = s * s * s;
  float3 lin = clamp(float3(
    4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s,
    -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s,
    -0.0041960863 * l - 0.7034186147 * m + 1.7076147010 * s
  ), 0.0, 1.0);
  return lerp(12.92 * lin, 1.055 * pow(lin, 1.0 / 2.4) - 0.055, step(0.0031308, lin));
}

float4 wave_picture(float4 position) {
  float4 gl_FragCoord = float4(position.x, uPx.y - position.y, 0.0, 1.0);
  float2 p = float2(gl_FragCoord.x, uPx.y - gl_FragCoord.y) * (uSize.x / uPx.x);

  if (U(103) >= 0.0) {
    return lerp(T0.SampleLevel(waveSampler, p / uSize, 0.0), T3.SampleLevel(waveSampler, p / uSize, 0.0), U(103));
  }
  if (uLive == 0) {
    return uRevealed == 1 ? T3.SampleLevel(waveSampler, p / uSize, 0.0) : T0.SampleLevel(waveSampler, p / uSize, 0.0);
  }

  Field w = fieldAt(p);
  float energy = uF(6), gravity = uF(10);
  float held = heldAt(p);

  // ─── The two screens, through the swell (waveLens) ───
  float2 s = p;
  float2 split = float2(0.0, 0.0);
  if (uLens == 1) {
    float u = w.d / (uLensWidth * (w.d > 0.0 ? 0.85 : 1.5));
    float lift = exp(-u * u);
    float r = max(length(w.raw), 1.0);
    float2 swollen = w.n * energy * uAmplitude * lift * held;
    float2 inward = w.raw / r;
    s = p - swollen + inward * gravity * exp(-r / 900.0) * held;
    split = (swollen - inward * gravity * exp(-r / 240.0) * held) * uAberration;
  }
  // The progressive blur, read where the pixel is (waveBlurMask).
  float bu = w.d / (w.d > 0.0 ? uBlurAhead : uBlurBehind);
  float radius = energy * uBlur * exp(-bu * bu) * held;
  float tn = clamp(radius / max(uNear, 1e-3), 0.0, 1.0);
  tn = tn * tn * (3.0 - 2.0 * tn);
  float tf = clamp((radius - uNear) / max(uBlur - uNear, 1e-3), 0.0, 1.0);
  tf = tf * tf * (3.0 - 2.0 * tf);

  float cover = 1.0;
  if (uContent == 1 && uF(17) > 0.5) cover = smoothstep(-coverZone, coverZone, w.d);
  if (uContent == 0) cover = 0.0;

  // How much of this pixel the canvas owns (see wave.metal).
  float own = uFloor;
  if (own < 1.0) {
    float moved = max(smoothstep(0.03, 0.4, length(s - p)), smoothstep(0.03, 0.4, length(split)));
    own = max(own, max(moved, smoothstep(0.0, 0.6, radius)));
    if (uSame == 0 && uContent == 1) own = max(own, 1.0 - smoothstep(0.9, 1.0, cover));
  }

  float4 col = float4(0.0, 0.0, 0.0, 0.0);
  if (own > 0.0) {
    if (uSame == 1) {
      col = lensed(0, s, split, tn, tf);
    } else {
      bool showRevealed = uRevealed == 1 && w.d <= coverZone + 6.0 && cover < 1.0;
      if (showRevealed) col = lensed(1, s, split, tn, tf);
      if (cover > 0.0) col = lerp(col, lensed(0, s, split, tn, tf), cover);
    }
  }

  // ─── The colour (waveBand) ───
  float d = w.d, time = uF(5), glow = uF(11), rim = uF(13);
  float2 c = p - uSize * 0.5;
  float inset = max(-edgeSDF(c, uSize * 0.5, uCorner), 0.0);
  bool nearEdge = rim > 0.0 && inset < max(uRimWidth * 2.2 * (1.0 + 1.9 * uUneven), uHairW * 0.5 + 0.75);
  if (glow <= 0.0 && !nearEdge) {
    return float4((col.rgb + col.a * dither(gl_FragCoord.xy) / 255.0) * own, col.a * own);
  }
  bool ring = uF(15) > 0.5;
  float turn = atan2(w.q.y, w.q.x);
  float along = w.q.x * 0.0068;
  float lobes = ring
    ? 0.5 + 0.5 * sin(2.0 * turn + time * 1.4) * cos(turn - time * 0.7 + 1.2)
    : 0.5 + 0.5 * sin(along * 1.3 + time * 1.4) * cos(along * 0.6 - time * 0.7 + 1.2);
  float bandA = 0.0;
  if (glow > 0.0 && d < uLead) {
    if (d >= 0.0) {
      float k = 1.0 - d / uLead;
      bandA = k * k * k * (k * (k * 6.0 - 15.0) + 10.0);
    } else {
      bandA = pow(1.0 - clamp(-d / (uTail * lerp(0.6, 1.3, lobes)), 0.0, 1.0), 2.3);
    }
    bandA *= glow * uStrength * lerp(0.6, 1.0, exp(-inset / 140.0)) * held;
  }
  float aroundA = atan2(c.y / uSize.y, c.x / uSize.x);
  float rimA = 0.0;
  float hairA = 0.0;
  float shimmer = 0.5;
  if (nearEdge) {
    float2 edge = perimeterAt(c, uSize * 0.5, uCorner);
    float thickness = 1.0;
    if (uUneven > 0.0) thickness = max(1.0 + (rimThickness(edge.x, edge.y) - 1.0) * uUneven, 0.04);
    float hk = inset / (uRimWidth * thickness);
    float hug = exp(-hk * hk);
    float reached = 1.0 - smoothstep(-uLead * 0.7, uLead * 0.5, d);
    float kept = smoothstep(-uRimSoftness, uRimSoftness, d + (uF(3) - uF(12)) / w.g);
    shimmer = 0.5 + 0.5 * sin(time * 3.4 - edge.x / edge.y * 4.0 * PI);
    rimA = hug * reached * kept * rim * lerp(1.0, 0.7 + 0.3 * shimmer, uPulse);
    if (uHairW > 0.0) {
      float line_ = 1.0 - smoothstep(uHairW * 0.5, uHairW * 0.5 + 0.75, inset);
      float hairKept = smoothstep(-uRimSoftness, uRimSoftness, d + (uF(3) - uF(18)) / w.g);
      hairA = line_ * reached * hairKept * rim * uHairO
        * lerp(0.5, 1.0, smoothstep(0.1, 1.5, thickness))
        * lerp(1.0, 0.55 + 0.45 * shimmer, uPulse);
    }
  }
  float a = 1.0 - (1.0 - bandA) * (1.0 - rimA);
  float total = 1.0 - (1.0 - a) * (1.0 - hairA);
  if (total <= 0.0005) {
    return float4((col.rgb + col.a * dither(gl_FragCoord.xy) / 255.0) * own, col.a * own);
  }
  float flow = 0.62 + (ring ? turn / (2.0 * PI) : along * 0.2) + time * 0.13 + d * 0.0015 + (ring ? 0.0 : 0.05 * sin(w.q.y * 0.009 + time));
  float3 lab = paletteAt(flow);
  lab = lerp(lab, uAhead, 0.5 * exp(-sq((d - 30.0) / 50.0)));
  lab = lerp(lab, uBehind, 0.5 * exp(-sq((d + 84.0) / 72.0)));
  lab.yz *= 1.22;
  lab = lerp(lab, float3(0.99, 0.0, 0.0), 0.7 * exp(-sq((d + 8.0) / 26.0)));
  float3 rimLab = paletteAt(aroundA / (2.0 * PI) + time * (0.12 + 0.25 * uPulse) + inset * 0.0012);
  rimLab.yz *= 1.1;
  lab = lerp(lab, rimLab, rimA / (rimA + bandA + 1e-4));
  float3 rgb = oklabToSRGB(lab);
  if (hairA > 0.0) {
    float3 hair = lerp(oklabToSRGB(rimLab), float3(1.0, 1.0, 1.0), uHairWhite * (0.5 + 0.5 * shimmer));
    rgb = (rgb * a * (1.0 - hairA) + hair * hairA) / total;
  }
  float noise = dither(gl_FragCoord.xy) * 2.0 / 255.0;
  // The colour over the screens, premultiplied.
  float over = clamp(total + noise, 0.0, 1.0);
  return float4(col.rgb * own * (1.0 - over) + clamp(rgb + noise, 0.0, 1.0) * over, col.a * own * (1.0 - over) + over);
}

float cornerCoverage(float2 p) {
  float2 halfSize = uSize * 0.5; float r = min(uCorner, min(halfSize.x, halfSize.y));
  float2 q = abs(p - halfSize) - (halfSize - r);
  float distance = length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - r;
  return clamp(0.5 - distance * (uPx.x / uSize.x), 0.0, 1.0);
}

float4 wave_fragment(float4 position : SV_Position) : SV_Target {
  return wave_picture(position) * cornerCoverage(position.xy * (uSize.x / uPx.x));
}

float4 wave_vertex(uint id : SV_VertexID) : SV_Position {
  const float2 p[4] = { float2(-1, -1), float2(1, -1), float2(-1, 1), float2(1, 1) };
  return float4(p[id], 0, 1);
}

float4 wave_copy(float4 p : SV_Position) : SV_Target {
  return T0.SampleLevel(waveSampler, p.xy / C.xy, C.z);
}

float4 wave_blur(float4 p : SV_Position) : SV_Target {
  float2 uv = p.xy / C.xy;
  float2 stp = C.w == 0 ? float2(1 / C.x, 0) : float2(0, 1 / C.y);
  float4 acc = float4(0, 0, 0, 0); float sum = 0;
  [loop] for (float i = -48; i <= 48; i += 1) {
    if (abs(i) > ceil(C.z * 3)) continue;
    float w = exp(-0.5 * i * i / (C.z * C.z));
    acc += T0.SampleLevel(waveSampler, uv + stp * i, 0) * w; sum += w;
  }
  return acc / sum;
}

// Metal draws the particles as point sprites; Direct3D 11 has none, so each
// is a quad of the same size (an instance of a four-vertex strip).
struct DotOut { float4 position : SV_Position; float2 coord : TEXCOORD0; float alpha : TEXCOORD1; float edge : TEXCOORD2; float size : TEXCOORD3; };
DotOut wave_dot_vertex(uint id : SV_VertexID, uint dot_index : SV_InstanceID) {
  float4 d = DOTS[dot_index];
  const float2 corner[4] = { float2(0, 0), float2(1, 0), float2(0, 1), float2(1, 1) };
  float2 k = corner[id];
  DotOut o;
  float2 centre = float2(d.x / DC.x * 2 - 1, 1 - d.y / DC.y * 2);
  // A point of DC.z pixels: half that either side, in clip space.
  float2 half_ = DC.z / uPx;
  o.position = float4(centre + float2(k.x * 2 - 1, 1 - k.y * 2) * half_, 0, 1);
  o.coord = k;
  o.size = DC.z;
  o.alpha = frac(d.z); o.edge = floor(d.z) / 10 * DC.w * 0.5; return o;
}

float4 wave_dot_fragment(DotOut d) : SV_Target {
  float a = d.alpha * clamp(d.edge - length(d.coord - 0.5) * d.size + 0.5, 0.0, 1.0);
  return float4(a, a, a, a) * cornerCoverage(d.position.xy * (uSize.x / uPx.x));
}
