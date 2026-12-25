// Colours that stay lively when they are mixed. The same as `mix_colors` in the brush engine,
// where it is explained.
const AROUND: f32 = 0.65;
const HALF_TURN: f32 = 3.1415927;

fn cube_root(v: vec3f) -> vec3f {
    return pow(max(v, vec3f(0.0)), vec3f(1.0 / 3.0));
}

fn to_lab(rgb: vec3f) -> vec3f {
    let curved = pow((rgb + 0.055) / 1.055, vec3f(2.4));
    let c = select(curved, rgb / 12.92, rgb <= vec3f(0.04045));
    let lms = cube_root(vec3f(
        dot(c, vec3f(0.41222146, 0.53633255, 0.051445995)),
        dot(c, vec3f(0.2119035, 0.6806995, 0.10739696)),
        dot(c, vec3f(0.08830246, 0.28171885, 0.6299787)),
    ));
    return vec3f(
        dot(lms, vec3f(0.21045426, 0.7936178, -0.004072047)),
        dot(lms, vec3f(1.9779985, -2.4285922, 0.4505937)),
        dot(lms, vec3f(0.025904037, 0.78277177, -0.80867577)),
    );
}

fn from_lab(lab: vec3f) -> vec3f {
    let root = vec3f(
        lab.x + 0.39633778 * lab.y + 0.21580376 * lab.z,
        lab.x - 0.105561346 * lab.y - 0.06385417 * lab.z,
        lab.x - 0.08948418 * lab.y - 1.2914855 * lab.z,
    );
    let lms = root * root * root;
    let c = clamp(vec3f(
        dot(lms, vec3f(4.0767417, -3.3077116, 0.23096994)),
        dot(lms, vec3f(-1.268438, 2.6097574, -0.34131938)),
        dot(lms, vec3f(-0.0041960863, -0.7034186, 1.7076147)),
    ), vec3f(0.0), vec3f(1.0));
    let curved = 1.055 * pow(c, vec3f(1.0 / 2.4)) - 0.055;
    return select(curved, c * 12.92, c <= vec3f(0.0031308));
}

// The angle of a colour on the wheel. Not even defined for grey, where it does not matter.
fn hue(ab: vec2f) -> f32 {
    if dot(ab, ab) < 1e-10 {
        return 0.0;
    }
    return atan2(ab.y, ab.x);
}

fn mix_colors(a: vec3f, b: vec3f, share: f32) -> vec3f {
    if share <= 0.0 {
        return a;
    }
    let p = to_lab(a);
    let q = to_lab(b);
    let strong = vec2f(length(p.yz), length(q.yz));
    let around = AROUND * min(strong.x, strong.y) / max(max(strong.x, strong.y), 1e-4);
    let start = hue(p.yz);
    var turn = hue(q.yz) - start;
    if turn > HALF_TURN {
        turn -= 2.0 * HALF_TURN;
    } else if turn < -HALF_TURN {
        turn += 2.0 * HALF_TURN;
    }
    let angle = start + turn * share;
    let wheel = mix(strong.x, strong.y, share) * vec2f(cos(angle), sin(angle));
    let straight = mix(p, q, share);
    return from_lab(vec3f(straight.x, mix(straight.yz, wheel, around)));
}
