// Same pixel-box integral and premultiplied color quantization as pixel_coverage.rs.
// The buffer holds a header, eight floats per column, then five per clipped segment.
@group(0) @binding(0) var<storage, read> data: array<f32>;

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) @interpolate(flat) column: u32,
};

@vertex
fn vertex(@builtin(vertex_index) vertex_index: u32, @builtin(instance_index) instance: u32) -> VertexOutput {
    let corners = array<vec2<f32>, 6>(
        vec2(0.0, 0.0), vec2(1.0, 0.0), vec2(0.0, 1.0),
        vec2(0.0, 1.0), vec2(1.0, 0.0), vec2(1.0, 1.0),
    );
    let i = 8u + instance * 8u;
    let corner = corners[vertex_index];
    let x = data[i] + corner.x;
    let y = mix(data[i + 1u], data[i + 2u], corner.y);
    return VertexOutput(vec4(2.0 * x / data[0] - 1.0, 1.0 - 2.0 * y / data[1], 0.0, 1.0), i);
}

fn below_edge(a: f32, b: f32, y: f32) -> f32 {
    let lo = y + 1.0 - max(a, b);
    let hi = y + 1.0 - min(a, b);
    if hi <= 0.0 { return 0.0; }
    if lo >= 1.0 { return 1.0; }
    if hi - lo <= 0.00000011920929 { return clamp(lo, 0.0, 1.0); }
    let first = max(lo, 0.0);
    let last = min(hi, 1.0);
    let ramp = max(last - first, 0.0) * (first + last) * 0.5;
    return (ramp + max(hi - 1.0, 0.0)) / (hi - lo);
}

fn pixel_color(in: VertexOutput) -> vec4<f32> {
    let i = in.column;
    let y = floor(in.position.y);
    var coverage = data[i + 3u];
    if y < data[i + 4u] || y >= data[i + 5u] {
        coverage = 0.0;
        let offset = u32(data[2]) + u32(data[i + 6u]) * 5u;
        let count = u32(data[i + 7u]);
        for (var part = 0u; part < count; part += 1u) {
            let j = offset + part * 5u;
            let top = below_edge(data[j], data[j + 1u], y);
            let bottom = below_edge(data[j + 2u], data[j + 3u], y);
            coverage += max(top - bottom, 0.0) * data[j + 4u];
        }
    }
    let ink = vec4(data[4], data[5], data[6], data[7]);
    let premultiplied = floor(ink * clamp(coverage, 0.0, 1.0) + 0.5);
    return floor(premultiplied * data[3] + 0.5) / 255.0;
}

@fragment
fn fragment_gamma(in: VertexOutput) -> @location(0) vec4<f32> {
    return pixel_color(in);
}

@fragment
fn fragment_linear(in: VertexOutput) -> @location(0) vec4<f32> {
    let color = pixel_color(in);
    let lower = color.rgb / 12.92;
    let higher = pow((color.rgb + vec3(0.055)) / 1.055, vec3(2.4));
    return vec4(select(higher, lower, color.rgb < vec3(0.04045)), color.a);
}
