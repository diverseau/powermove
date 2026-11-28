// The viewer's present pass on Windows: `viewer.metal` in WGSL, line for
// line, into an scRGB swap chain (extended linear Rec. 709, 1.0 = 80 nits)
// instead of an extended linear Display P3 layer (1.0 = SDR white).
// SDR_MIN and SDR_MAX are prepended when the module is built.
struct Line { ends: vec4<f32>, color: vec4<f32> };
struct Params {
    count: u32, reduced: u32, whole: u32, channels: u32,
    output: vec4<f32>, canvas: vec4<f32>, drawable: vec2<f32>, range: vec2<f32>,
    lines: array<Line, 120>,
};
// What the swap chain shows: `white` scales SDR white to scRGB (the
// display's SDR white level over 80 nits; 1 on an SDR display).
struct Display { white: f32, pad0: f32, pad1: f32, pad2: f32 };
@group(0) @binding(0) var src: texture_2d<f32>;
@group(0) @binding(1) var<uniform> u: Params;
@group(0) @binding(2) var<uniform> display: Display;

@vertex fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let q = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    // Metal's clip space has y up, as here; the position's pixel centre is
    // top-left origin in both.
    return vec4<f32>(q * 2.0 - 1.0, 0.0, 1.0);
}
fn dec(v: f32) -> f32 {
    let m = abs(v);
    return sign(v) * select(pow((m + 0.055) / 1.055, 2.4), m / 12.92, m <= 0.04045);
}
fn pq(n: f32) -> f32 {
    let y = pow(max(n, 0.0) / 10000.0, 2610.0 / 16384.0);
    return pow((3424.0 / 4096.0 + 2413.0 / 128.0 * y) / (1.0 + 2392.0 / 128.0 * y), 2523.0 / 32.0);
}
fn unpq(e: f32) -> f32 {
    let p = pow(max(e, 0.0), 32.0 / 2523.0);
    return 10000.0 * pow(max(p - 3424.0 / 4096.0, 0.0) / (2413.0 / 128.0 - 2392.0 / 128.0 * p), 16384.0 / 2610.0);
}
fn eetf(n: f32, source: f32, target_nits: f32) -> f32 {
    let pw = pq(source);
    let m = pq(target_nits) / pw;
    let e = clamp(pq(n) / pw, 0.0, 1.0);
    let k = 1.5 * m - 0.5;
    if (m >= 1.0 || e < k) { return unpq(e * pw); }
    let t = (e - k) / (1.0 - k);
    let t2 = t * t;
    let t3 = t2 * t;
    return unpq(((2.0 * t3 - 3.0 * t2 + 1.0) * k + (t3 - 2.0 * t2 + t) * (1.0 - k) + (-2.0 * t3 + 3.0 * t2) * m) * pw);
}
fn hlg(l: f32) -> f32 {
    if (l <= 1.0 / 12.0) { return sqrt(3.0 * max(l, 0.0)); }
    return 0.17883277 * log(12.0 * l - 0.28466892) + 0.55991073;
}
fn mastering(p: vec3<f32>, o: vec4<f32>) -> vec3<f32> {
    if (o.x == 0.0 || o.x == 3.0) { return p; }
    var c = vec3<f32>(
        0.753833 * p.r + 0.198597 * p.g + 0.047570 * p.b,
        0.045744 * p.r + 0.941777 * p.g + 0.012479 * p.b,
        -0.001210 * p.r + 0.017602 * p.g + 0.983609 * p.b) * o.w;
    c = vec3<f32>(eetf(c.r, o.y, o.z), eetf(c.g, o.y, o.z), eetf(c.b, o.y, o.z));
    if (o.x == 1.0) { return vec3<f32>(pq(c.r), pq(c.g), pq(c.b)); }
    c = max(c / o.z, vec3<f32>(0.0));
    let y = dot(c, vec3<f32>(0.2627, 0.6780, 0.0593));
    let gamma = 1.2 + 0.42 * log(o.z / 1000.0) / log(10.0);
    c = c * select(0.0, pow(y, 1.0 / gamma - 1.0), y > 0.0);
    return vec3<f32>(hlg(c.r), hlg(c.g), hlg(c.b));
}
fn deliver(c: vec4<f32>, o: vec4<f32>) -> vec4<f32> {
    if (o.x != 3.0 || c.a <= 0.0) { return c; }
    return vec4<f32>(clamp(c.rgb / c.a, vec3<f32>(SDR_MIN), vec3<f32>(SDR_MAX)) * c.a, c.a);
}
fn texel(i: vec2<i32>, size: vec2<i32>, o: vec4<f32>) -> vec4<f32> {
    return deliver(textureLoad(src, clamp(i, vec2<i32>(0), size - 1), 0), o);
}
fn tap(uv: vec2<f32>, o: vec4<f32>) -> vec4<f32> {
    let size = vec2<i32>(textureDimensions(src));
    let q = uv * vec2<f32>(size) - 0.5;
    let i = vec2<i32>(floor(q));
    let f = q - floor(q);
    return mix(mix(texel(i, size, o), texel(i + vec2<i32>(1, 0), size, o), f.x),
               mix(texel(i + vec2<i32>(0, 1), size, o), texel(i + vec2<i32>(1, 1), size, o), f.x), f.y);
}
fn scaled(p: vec2<f32>, extent: vec2<f32>, o: vec4<f32>) -> vec4<f32> {
    let ratio = vec2<f32>(textureDimensions(src)) / extent;
    let k = vec2<i32>(clamp(ceil(ratio), vec2<f32>(1.0), vec2<f32>(6.0)));
    if (k.x == 1 && k.y == 1) { return tap(p / extent, o); }
    let corner = p - 0.5;
    var sum = vec4<f32>(0.0);
    for (var j = 0; j < k.y; j++) {
        for (var i = 0; i < k.x; i++) {
            let q = corner + (vec2<f32>(f32(i), f32(j)) + 0.5) / vec2<f32>(k);
            sum += tap(q / extent, o);
        }
    }
    return sum / f32(k.x * k.y);
}
@fragment fn fs(@builtin(position) p: vec4<f32>) -> @location(0) vec4<f32> {
    var c: vec4<f32>;
    if (u.whole != 0u) {
        c = scaled(u.canvas.xy + p.xy, u.canvas.zw, u.output);
    } else if (u.reduced != 0u) {
        c = scaled(p.xy, u.drawable, u.output);
    } else {
        c = deliver(textureLoad(src, vec2<i32>(p.xy), 0), u.output);
    }
    var v = select(vec3<f32>(0.0), c.rgb / c.a, c.a > 0.0);
    if (u.channels >= 1u && u.channels <= 3u) {
        v = vec3<f32>(v[u.channels - 1u]);
        c.a = 1.0;
    } else if (u.channels == 4u) {
        v = vec3<f32>(c.a);
        c.a = 1.0;
    } else if (u.channels == 5u) {
        v = mix(v * c.a, vec3<f32>(1.0, 0.0, 0.0), 0.5 * (1.0 - c.a));
        c.a = 1.0;
    } else if (u.channels == 6u) {
        let size = vec2<f32>(textureDimensions(src));
        var q: vec2<f32>;
        if (u.whole != 0u) {
            q = (u.canvas.xy + p.xy) / u.canvas.zw * size;
        } else if (u.reduced != 0u) {
            q = p.xy / u.drawable * size;
        } else {
            q = p.xy;
        }
        let r = textureLoad(src, vec2<i32>(clamp(q, vec2<f32>(0.0), size - 1.0)), 0);
        let e = select(vec3<f32>(0.0), r.rgb / r.a, r.a > 0.0);
        var l = vec3<f32>(dec(e.r), dec(e.g), dec(e.b));
        if (u.range.y > 0.5) {
            l = vec3<f32>(
                0.6274039 * l.r + 0.3292830 * l.g + 0.0433131 * l.b,
                0.0690973 * l.r + 0.9195404 * l.g + 0.0113623 * l.b,
                0.0163914 * l.r + 0.0880133 * l.g + 0.8955953 * l.b);
        }
        let over = max(l.r, max(l.g, l.b)) > u.range.x * 1.0005;
        let outside = min(l.r, min(l.g, l.b)) < -0.0005;
        if (over) { v = mix(v, vec3<f32>(1.0, 0.0, 1.0), 0.6); }
        if (outside) { v = mix(v, vec3<f32>(0.0, 1.0, 1.0), 0.6); }
    }
    // Linear light in the source's own Rec. 709 primaries: scRGB's, so no
    // primaries conversion (macOS converts to its layer's Display P3 here).
    v = vec3<f32>(dec(v.r), dec(v.g), dec(v.b));
    for (var i = 0u; i < u.count; i++) {
        // Field by field: DXC's unoptimised (debug) build crashes copying a
        // whole struct out of a uniform array at a dynamic index.
        let ends = u.lines[i].ends;
        let a = ends.xy * u.canvas.zw - u.canvas.xy;
        let b = ends.zw * u.canvas.zw - u.canvas.xy;
        let ab = b - a;
        let t = clamp(dot(p.xy - a, ab) / max(dot(ab, ab), 0.0001), 0.0, 1.0);
        if (length(p.xy - (a + t * ab)) <= 1.0) {
            let o = u.lines[i].color;
            let alpha = o.a + c.a * (1.0 - o.a);
            let mixed = o.rgb * o.a + v * c.a * (1.0 - o.a);
            let shown = mastering(select(vec3<f32>(0.0), mixed / alpha, alpha > 0.0), u.output);
            return vec4<f32>(shown * display.white * alpha, alpha);
        }
    }
    return vec4<f32>(mastering(v, u.output) * display.white * c.a, c.a);
}
