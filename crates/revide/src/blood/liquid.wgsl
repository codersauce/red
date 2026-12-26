struct Settings {
    screen: vec2f,
    origin: vec2f,
    cell: vec2f,
    linear: f32,
    scale: f32,
    // Seconds since the last picture.
    elapsed: f32,
    // 0 for the first picture of a motion, otherwise 1.
    running: f32,
    hold: f32,
    rate: f32,
    full: f32,
    // 1 for the calm look, where drops leave trails, otherwise 0.
    calm: f32,
}

@group(0) @binding(0) var<uniform> view: Settings;
@group(0) @binding(1) var surface: texture_2d<f32>;
@group(0) @binding(2) var smooth_sampler: sampler;
@group(0) @binding(3) var before: texture_2d<f32>;

struct Drop {
    @builtin(position) position: vec4f,
    // In radiuses.
    @location(0) from_center: vec2f,
    @location(1) path: vec2f,
    @location(2) strength: vec3f,
}

// A drop is measured like a cell: one unit is a column wide and half a row tall.
// Its shape covers the way that it came since the last picture.
@vertex
fn add_vertex(
    @builtin(vertex_index) index: u32,
    @location(0) drop: vec4f,
    // The path, and 1 for a drop that flies.
    @location(1) motion: vec3f,
) -> Drop {
    var corners = array<vec2f, 6>(
        vec2f(0.0, 0.0), vec2f(1.0, 0.0), vec2f(0.0, 1.0),
        vec2f(0.0, 1.0), vec2f(1.0, 0.0), vec2f(1.0, 1.0),
    );
    let way = motion.xy / drop.z;
    let place = mix(min(-way, vec2f(0.0)) - 1.0, max(-way, vec2f(0.0)) + 1.0, corners[index]);
    let pixel = view.origin + (drop.xy + place * drop.z) * view.cell * vec2f(1.0, 0.5);
    let clip = pixel / view.screen * 2.0 - 1.0;
    let strength = drop.w * vec3f(1.7 * motion.z, 1.0 - motion.z, 1.0);
    return Drop(vec4f(clip.x, -clip.y, 0.0, 1.0), place, way, strength);
}

// Drops that fly, slow blood, and the trail of both in alpha.
@fragment
fn add_fragment(drop: Drop) -> @location(0) vec4f {
    let back = clamp(-dot(drop.from_center, drop.path) / max(dot(drop.path, drop.path), 1e-6), 0.0, 1.0);
    let away = drop.from_center + drop.path * back;
    let falloff = max(1.0 - dot(away, away), 0.0);
    return vec4f(drop.strength.xy, 0.0, drop.strength.z) * falloff * falloff;
}

fn everywhere(index: u32) -> vec4f {
    let corner = vec2f(f32((index << 1u) & 2u), f32(index & 2u));
    return vec4f(corner * 2.0 - 1.0, 0.0, 1.0);
}

@vertex
fn dry_vertex(@builtin(vertex_index) index: u32) -> @builtin(position) vec4f {
    return everywhere(index);
}

// Seconds in which slow blood rises and sinks. A wave that comes back soon finds the
// surface still up.
const RISE: f32 = 0.08;
const FALL: f32 = 0.5;

// The trail follows the rules of `Field::settle`: wet at once, wet for a while, then
// slowly dry. Red: its height. Green: its age. Blue: slow blood. Alpha: fast drops.
@fragment
fn dry_fragment(@builtin(position) position: vec4f) -> @location(0) vec4f {
    let place = vec2i(position.xy);
    let drops = textureLoad(surface, place, 0);
    let height = min(drops.a, view.full);
    let old = textureLoad(before, place, 0) * view.running;
    var film = old.r;
    var age = min(old.g + view.elapsed, 60.0);
    if height >= film {
        film = height;
        age = 0.0;
    } else if age > view.hold {
        film = max(film - view.rate * view.elapsed, height);
    }
    // Without a limit, deep blood would still be there when the words are dry.
    let deep = min(drops.g, view.full);
    let time = select(FALL, RISE, deep > old.b);
    let slow = mix(old.b, deep, 1.0 - exp(-view.elapsed / time));
    return vec4f(film, age, slow, drops.r);
}

@vertex
fn shade_vertex(@builtin(vertex_index) index: u32) -> @builtin(position) vec4f {
    return everywhere(index);
}

fn film(pixel: vec2f) -> vec4f {
    return textureSampleLevel(surface, smooth_sampler, pixel / view.screen, 0.0);
}

// In the calm look, fast drops disappear in slow blood instead of making waves in it.
// Otherwise this reads the drops themselves, and none of them counts as fast.
fn amount(pixel: vec2f) -> f32 {
    let here = film(pixel);
    if view.calm < 0.5 {
        return here.g;
    }
    return max(here.a * (1.0 - smoothstep(0.1, 0.45, here.b)), here.b);
}

// The trail, without the steps of its smaller texture.
fn trail(pixel: vec2f) -> f32 {
    let near = 1.8 * view.screen / vec2f(textureDimensions(surface));
    let far = near * 2.0;
    let beside = film(pixel + vec2f(near.x, 0.0)).r + film(pixel - vec2f(near.x, 0.0)).r
        + film(pixel + vec2f(0.0, near.y)).r + film(pixel - vec2f(0.0, near.y)).r;
    let corners = film(pixel + far).r + film(pixel - far).r
        + film(pixel + vec2f(far.x, -far.y)).r + film(pixel - vec2f(far.x, -far.y)).r;
    return 0.2 * film(pixel).r + 0.12 * beside + 0.08 * corners;
}

// Deep blood gets flat on top, so only its edges are round.
fn rise(pixel: vec2f) -> f32 {
    return 1.0 - exp(-1.5 * amount(pixel));
}

const EDGE: f32 = 0.46;
// Calm drops have almost the color of the trail. Light makes them round, and a drop
// that crosses a trail changes little.
const TRAIL = vec3f(0.60, 0.02, 0.07);
const BODY = vec3f(0.63, 0.02, 0.07);

fn body(depth: f32, facing: f32) -> vec3f {
    if view.calm > 0.5 {
        return BODY * (0.5 + 0.8 * facing);
    }
    let fresh = vec3f(0.80, 0.07, 0.16);
    let deep = vec3f(0.36, 0.015, 0.06);
    let color = mix(fresh, deep, smoothstep(0.7, 3.4, depth) * 0.75) * (0.50 + 0.75 * facing);
    // Thin edges let the light through, and the lower side lies in shadow.
    return color + vec3f(0.30, 0.03, 0.05) * (1.0 - smoothstep(EDGE, EDGE + 0.5, depth));
}

fn on_screen(color: vec3f) -> vec3f {
    let shown = clamp(color, vec3f(0.0), vec3f(1.0));
    return select(shown, pow(shown, vec3f(2.2)), view.linear > 0.5);
}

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

    var color = body(depth, facing);
    // A wide sheen, the reflection of a window above, and a sharp spark.
    let mirror = reflect(vec3f(0.0, 0.0, -1.0), normal);
    let window = smoothstep(0.42, 0.50, -mirror.y) * (1.0 - smoothstep(0.80, 0.90, -mirror.y))
        * (1.0 - smoothstep(0.30, 0.42, abs(mirror.x + 0.12)));
    color += vec3f(1.0, 0.80, 0.78) * (0.16 * pow(glance, 10.0) + 0.38 * window);
    color += vec3f(1.0, 0.95, 0.92) * 0.85 * pow(glance, 90.0) * smoothstep(0.02, 0.10, length(slope));

    // The liquid lies on the page, or on its trail, and throws a small shadow.
    let above = amount(at - vec2f(1.5, 3.0) * view.scale);
    let shadow = mix(0.42, 0.3, view.calm) * smoothstep(0.25, 0.75, above);
    var wet = 0.0;
    if view.calm > 0.5 {
        // Words are only painted again where `Field` is wet, so the trail has to be gone
        // before that.
        wet = smoothstep(0.38, 0.6, trail(at));
    }
    let under = wet + shadow * (1.0 - wet);
    let shown = mix(on_screen(TRAIL * (1.0 - shadow)) * wet, on_screen(color), cover);
    return vec4f(shown, mix(under, 1.0, cover));
}
