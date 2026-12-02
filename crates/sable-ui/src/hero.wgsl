// Hero stage: dual-filter Kawase blur and the composited backdrop.

struct Params {
    // Downsample/upsample: half-texel offset in source UV units (xy).
    // Composite: UV scale (xy) and offset (zw) for cover fitting.
    a: vec4<f32>,
    // Composite: canvas colour (rgb) and overall dim (w).
    b: vec4<f32>,
    // Composite: bounds origin (xy) and size (zw) in physical pixels.
    c: vec4<f32>,
};

@group(0) @binding(0) var src: texture_2d<f32>;
@group(0) @binding(1) var samp: sampler;
@group(0) @binding(2) var<uniform> p: Params;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) i: u32) -> VsOut {
    // One triangle covering the viewport.
    let xy = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    var out: VsOut;
    out.pos = vec4<f32>(xy * 2.0 - 1.0, 0.0, 1.0);
    out.uv = vec2<f32>(xy.x, 1.0 - xy.y);
    return out;
}

@fragment
fn fs_down(in: VsOut) -> @location(0) vec4<f32> {
    let o = p.a.xy;
    var sum = textureSample(src, samp, in.uv) * 4.0;
    sum += textureSample(src, samp, in.uv - o);
    sum += textureSample(src, samp, in.uv + o);
    sum += textureSample(src, samp, in.uv + vec2<f32>(o.x, -o.y));
    sum += textureSample(src, samp, in.uv - vec2<f32>(o.x, -o.y));
    return sum / 8.0;
}

@fragment
fn fs_up(in: VsOut) -> @location(0) vec4<f32> {
    let o = p.a.xy;
    var sum = textureSample(src, samp, in.uv + vec2<f32>(-o.x * 2.0, 0.0));
    sum += textureSample(src, samp, in.uv + vec2<f32>(-o.x, o.y)) * 2.0;
    sum += textureSample(src, samp, in.uv + vec2<f32>(0.0, o.y * 2.0));
    sum += textureSample(src, samp, in.uv + vec2<f32>(o.x, o.y)) * 2.0;
    sum += textureSample(src, samp, in.uv + vec2<f32>(o.x * 2.0, 0.0));
    sum += textureSample(src, samp, in.uv + vec2<f32>(o.x, -o.y)) * 2.0;
    sum += textureSample(src, samp, in.uv + vec2<f32>(0.0, -o.y * 2.0));
    sum += textureSample(src, samp, in.uv + vec2<f32>(-o.x, -o.y)) * 2.0;
    return sum / 12.0;
}

// Interleaved gradient noise: cheap, high-frequency noise that hides 8-bit banding.
fn ign(px: vec2<f32>) -> f32 {
    return fract(52.9829189 * fract(dot(px, vec2<f32>(0.06711056, 0.00583715))));
}

@fragment
fn fs_composite(in: VsOut) -> @location(0) vec4<f32> {
    let local = (in.pos.xy - p.c.xy) / p.c.zw;
    let uv = local * p.a.xy + p.a.zw;
    let art = textureSample(src, samp, uv).rgb;
    let canvas = p.b.rgb;
    // Lower horizon: the backdrop resolves into the canvas so text there stays readable.
    let horizon = smoothstep(0.28, 0.96, local.y);
    // Reading side: a soft left falloff behind the cover, title, and metadata.
    let side = (1.0 - smoothstep(0.0, 0.56, local.x)) * 0.48;
    var colour = mix(art * p.b.w, canvas, clamp(horizon + side * (1.0 - horizon), 0.0, 1.0));
    colour += vec3<f32>((ign(in.pos.xy) - 0.5) / 255.0);
    return vec4<f32>(colour, 1.0);
}
