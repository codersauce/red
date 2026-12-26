struct Settings {
    screen: vec2f,
    origin: vec2f,
    cell: vec2f,
    linear: f32,
    scale: f32,
}

@group(0) @binding(0) var<uniform> view: Settings;
@group(0) @binding(1) var surface: texture_2d<f32>;
@group(0) @binding(2) var smooth_sampler: sampler;

struct Drop {
    @builtin(position) position: vec4f,
    @location(0) from_center: vec2f,
    @location(1) strength: f32,
}

// A drop is measured like a cell: one unit is a column wide and half a row tall.
@vertex
fn add_vertex(@builtin(vertex_index) index: u32, @location(0) drop: vec4f) -> Drop {
    var corners = array<vec2f, 6>(
        vec2f(-1.0, -1.0), vec2f(1.0, -1.0), vec2f(-1.0, 1.0),
        vec2f(-1.0, 1.0), vec2f(1.0, -1.0), vec2f(1.0, 1.0),
    );
    let corner = corners[index];
    let pixel = view.origin + (drop.xy + corner * drop.z) * view.cell * vec2f(1.0, 0.5);
    let clip = pixel / view.screen * 2.0 - 1.0;
    return Drop(vec4f(clip.x, -clip.y, 0.0, 1.0), corner, drop.w);
}

@fragment
fn add_fragment(drop: Drop) -> @location(0) vec4f {
    let falloff = max(1.0 - dot(drop.from_center, drop.from_center), 0.0);
    return vec4f(drop.strength * falloff * falloff, 0.0, 0.0, 1.0);
}

@vertex
fn shade_vertex(@builtin(vertex_index) index: u32) -> @builtin(position) vec4f {
    let corner = vec2f(f32((index << 1u) & 2u), f32(index & 2u));
    return vec4f(corner * 2.0 - 1.0, 0.0, 1.0);
}

fn amount(pixel: vec2f) -> f32 {
    return textureSampleLevel(surface, smooth_sampler, pixel / view.screen, 0.0).r;
}

// Deep blood gets flat on top, so only its edges are round.
fn rise(pixel: vec2f) -> f32 {
    return 1.0 - exp(-1.5 * amount(pixel));
}

const EDGE: f32 = 0.46;

@fragment
fn shade_fragment(@builtin(position) position: vec4f) -> @location(0) vec4f {
    let at = position.xy;
    let depth = amount(at);
    let reach = view.cell.x * 0.28;
    let slope = vec2f(
        rise(at + vec2f(reach, 0.0)) - rise(at - vec2f(reach, 0.0)),
        rise(at + vec2f(0.0, reach)) - rise(at - vec2f(0.0, reach)),
    );
    let soft = max(length(vec2f(dpdx(depth), dpdy(depth))), 0.004);
    let cover = smoothstep(EDGE - soft, EDGE + soft, depth);

    let normal = normalize(vec3f(-slope * 2.6, 1.0));
    let light = normalize(vec3f(-0.45, -0.75, 0.62));
    let halfway = normalize(light + vec3f(0.0, 0.0, 1.0));
    let facing = max(dot(normal, light), 0.0);
    let glance = max(dot(normal, halfway), 0.0);

    let fresh = vec3f(0.80, 0.07, 0.16);
    let deep = vec3f(0.36, 0.015, 0.06);
    var color = mix(fresh, deep, smoothstep(0.7, 3.4, depth) * 0.75);
    color *= 0.50 + 0.75 * facing;
    // Thin edges let the light through, and the lower side lies in shadow.
    color += vec3f(0.30, 0.03, 0.05) * (1.0 - smoothstep(EDGE, EDGE + 0.5, depth));
    // A wide sheen, the reflection of a window above, and a sharp spark.
    let mirror = reflect(vec3f(0.0, 0.0, -1.0), normal);
    let window = smoothstep(0.42, 0.50, -mirror.y) * (1.0 - smoothstep(0.80, 0.90, -mirror.y))
        * (1.0 - smoothstep(0.30, 0.42, abs(mirror.x + 0.12)));
    color += vec3f(1.0, 0.80, 0.78) * (0.16 * pow(glance, 10.0) + 0.38 * window);
    color += vec3f(1.0, 0.95, 0.92) * 0.85 * pow(glance, 90.0) * smoothstep(0.02, 0.10, length(slope));

    // The liquid lies on the page and throws a small shadow.
    let above = amount(at - vec2f(1.5, 3.0) * view.scale);
    let shadow = 0.42 * smoothstep(0.25, 0.75, above) * (1.0 - cover);
    var shown = clamp(color, vec3f(0.0), vec3f(1.0));
    if view.linear > 0.5 {
        shown = pow(shown, vec3f(2.2));
    }
    return vec4f(shown * cover, cover + shadow);
}
