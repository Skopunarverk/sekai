struct SphericalFrameUniform {
    transform: mat4x4<f32>,
    display_min: f32,
    display_max: f32,
    field_kind: u32,
    palette_len: u32,
    diagnostics_enabled: u32,
    diagnostic_info_index: u32,
    diagnostic_warning_index: u32,
    diagnostic_error_index: u32,
    viewport_pixels: vec2<f32>,
    vector_phase: f32,
    globe_silhouette_clip: u32,
    fill_visible: u32,
    overlay_visible: u32,
    amplified_mode: u32,
    _padding: u32,
    // The camera-relative transform for rebased detail geometry (amplified
    // subdivision and rivers): identical scale columns, translation folded
    // with the rebase anchor in f64 on the CPU, so deep zooms stay crisp.
    detail_transform: mat4x4<f32>,
}

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) color: vec4<f32>,
}

struct AmplifiedOutput {
    @builtin(position) position: vec4<f32>,
    // Flat interpolation reads the provoking vertex, so every subdivision
    // triangle renders as one solid patch like the cell view's units.
    @location(0) @interpolate(flat) color: vec4<f32>,
}

struct OverlayOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) color: vec4<f32>,
    // Fraction along the shaft in [0, 1]; negative marks the solid chevron
    // head so the dash pattern leaves it alone.
    @location(1) along_arrow: f32,
    @location(2) @interpolate(flat) kind: u32,
    @location(3) @interpolate(linear) local_ndc: vec2<f32>,
    // Projected shaft length in pixels, so dashes keep a fixed pixel
    // period whatever the zoom.
    @location(4) @interpolate(flat) shaft_pixels: f32,
    // Signed cross-stroke coordinate in [-1, 1] for crisp vector halo outlines.
    @location(5) cross_arrow: f32,
}

@group(0) @binding(0)
var<storage, read> fill_values: array<u32>;

@group(0) @binding(1)
var<storage, read> diagnostic_severity: array<u32>;

@group(0) @binding(2)
var<storage, read> fill_palette: array<vec4<f32>>;

@group(0) @binding(3)
var<uniform> frame: SphericalFrameUniform;

@group(0) @binding(4)
var<storage, read> composite_colors: array<vec4<f32>>;

// The amplified subdivision mesh carries pre-lit sRGB vertex colors; decode
// exactly the inverse of the CPU encoding so the sRGB target round-trips.
fn srgb_to_linear(encoded: vec3<f32>) -> vec3<f32> {
    let low = encoded / 12.92;
    let high = pow((encoded + vec3<f32>(0.055)) / 1.055, vec3<f32>(2.4));
    return select(high, low, encoded <= vec3<f32>(0.04045));
}

fn sample_palette(t: f32) -> vec4<f32> {
    if frame.palette_len == 1u {
        return fill_palette[0u];
    }
    let scaled = clamp(t, 0.0, 1.0) * f32(frame.palette_len - 1u);
    let lower = u32(floor(scaled));
    let upper = min(lower + 1u, frame.palette_len - 1u);
    return mix(fill_palette[lower], fill_palette[upper], scaled - f32(lower));
}

fn decode_fill_color(cell: u32) -> vec4<f32> {
    let raw = fill_values[cell];
    if frame.field_kind == 0u {
        let value = bitcast<f32>(raw);
        let width = frame.display_max - frame.display_min;
        var t = 0.5;
        if width > 0.0 {
            t = clamp((value - frame.display_min) / width, 0.0, 1.0);
        }
        return sample_palette(t);
    }
    return fill_palette[raw % frame.palette_len];
}

fn apply_diagnostic_overlay(base: vec4<f32>, cell: u32) -> vec4<f32> {
    if frame.diagnostics_enabled == 0u {
        return base;
    }
    let severity = diagnostic_severity[cell];
    if severity == 0u {
        return base;
    }
    if severity == 1u {
        return fill_palette[frame.diagnostic_info_index];
    }
    if severity == 2u {
        return fill_palette[frame.diagnostic_warning_index];
    }
    return fill_palette[frame.diagnostic_error_index];
}

fn vertex_output(position: vec4<f32>, cell: u32) -> VertexOutput {
    var output: VertexOutput;
    output.position = frame.transform * position;
    var base = vec4<f32>(0.0);
    if frame.fill_visible != 0u {
        base = decode_fill_color(cell);
    }
    output.color = apply_diagnostic_overlay(base, cell);
    return output;
}

@vertex
fn vs_map(
    @location(0) position: vec2<f32>,
    @location(1) cell: u32,
) -> VertexOutput {
    return vertex_output(vec4<f32>(position, 0.0, 1.0), cell);
}

@vertex
fn vs_globe(
    @location(0) position: vec3<f32>,
    @location(1) cell: u32,
) -> VertexOutput {
    return vertex_output(vec4<f32>(position, 1.0), cell);
}

@vertex
fn vs_map_composite(
    @location(0) position: vec2<f32>,
    @location(1) cell: u32,
) -> VertexOutput {
    var output: VertexOutput;
    output.position = frame.transform * vec4<f32>(position, 0.0, 1.0);
    output.color = composite_colors[cell * 4u + 3u];
    return output;
}

@vertex
fn vs_globe_composite(
    @location(0) position: vec3<f32>,
    @location(1) cell: u32,
) -> VertexOutput {
    var output: VertexOutput;
    output.position = frame.transform * vec4<f32>(position, 1.0);
    output.color = composite_colors[cell * 4u + 3u];
    return output;
}

@fragment
fn fs_fill(input: VertexOutput) -> @location(0) vec4<f32> {
    return input.color;
}

fn leaf_color(terrain: vec4<f32>, dry_source: u32, owner_cell: u32) -> vec4<f32> {
    // dry_source encoding (SSOT in view::spherical_mesh):
    //   0u     = Ocean fine leaf
    //   1u     = Inland lake fine leaf
    //   >= 2u  = Dry-land fine leaf belonging to source cell (dry_source - 2u)
    if frame.amplified_mode == 2u && dry_source >= 2u {
        return decode_fill_color(dry_source - 2u);
    }
    if frame.amplified_mode == 3u && dry_source == 0u {
        return decode_fill_color(owner_cell);
    }
    return vec4<f32>(srgb_to_linear(terrain.rgb), terrain.a);
}

fn decode_amplified_composite(dry_source: u32, owner_cell: u32) -> vec4<f32> {
    if dry_source >= 2u {
        return composite_colors[(dry_source - 2u) * 4u];
    }
    if dry_source == 1u {
        return composite_colors[owner_cell * 4u + 2u];
    }
    return composite_colors[owner_cell * 4u + 1u];
}

@vertex
fn vs_map_amplified(
    @location(0) position: vec2<f32>,
    @location(1) color: vec4<f32>,
    @location(2) dry_source: u32,
    @location(3) owner_cell: u32,
) -> AmplifiedOutput {
    var output: AmplifiedOutput;
    output.position = frame.detail_transform * vec4<f32>(position, 0.0, 1.0);
    output.color = leaf_color(color, dry_source, owner_cell);
    return output;
}

@vertex
fn vs_globe_amplified(
    @location(0) position: vec3<f32>,
    @location(1) color: vec4<f32>,
    @location(2) dry_source: u32,
    @location(3) owner_cell: u32,
) -> AmplifiedOutput {
    var output: AmplifiedOutput;
    output.position = frame.detail_transform * vec4<f32>(position, 1.0);
    output.color = leaf_color(color, dry_source, owner_cell);
    return output;
}

@vertex
fn vs_map_amplified_composite(
    @location(0) position: vec2<f32>,
    @location(1) _color: vec4<f32>,
    @location(2) dry_source: u32,
    @location(3) owner_cell: u32,
) -> AmplifiedOutput {
    var output: AmplifiedOutput;
    output.position = frame.detail_transform * vec4<f32>(position, 0.0, 1.0);
    output.color = decode_amplified_composite(dry_source, owner_cell);
    return output;
}

@vertex
fn vs_globe_amplified_composite(
    @location(0) position: vec3<f32>,
    @location(1) _color: vec4<f32>,
    @location(2) dry_source: u32,
    @location(3) owner_cell: u32,
) -> AmplifiedOutput {
    var output: AmplifiedOutput;
    output.position = frame.detail_transform * vec4<f32>(position, 1.0);
    output.color = decode_amplified_composite(dry_source, owner_cell);
    return output;
}

@fragment
fn fs_amplified(input: AmplifiedOutput) -> @location(0) vec4<f32> {
    return input.color;
}

fn clipped_overlay(color: vec4<f32>, kind: u32) -> OverlayOutput {
    var output: OverlayOutput;
    output.position = vec4<f32>(0.0, 0.0, 2.0, 1.0);
    output.color = color;
    output.along_arrow = 0.0;
    output.kind = kind;
    output.local_ndc = vec2<f32>(0.0);
    output.shaft_pixels = 0.0;
    output.cross_arrow = 0.0;
    return output;
}

fn quad_along(vertex: u32) -> f32 {
    if vertex == 0u || vertex == 1u || vertex == 3u {
        return 0.0;
    }
    return 1.0;
}

fn quad_side(vertex: u32) -> f32 {
    if vertex == 0u || vertex == 3u || vertex == 5u {
        return -1.0;
    }
    return 1.0;
}

// Vector glyphs are a dashed shaft (vertices 0..6) plus an open chevron head
// drawn as two thin strokes (vertices 6..18). The head scales with the
// projected shaft so a zoomed-out field reads as short dashed arrows rather
// than a screen of fixed-size solid triangles; edges and rivers (kind 0)
// only use the shaft quad.
const VECTOR_HEAD_FRACTION: f32 = 0.35;
const VECTOR_HEAD_MIN_PIXELS: f32 = 3.0;
const VECTOR_HEAD_MAX_PIXELS: f32 = 10.0;
const VECTOR_HEAD_HALF_ANGLE_TAN: f32 = 0.7;
const VECTOR_DASH_PERIOD_PIXELS: f32 = 8.0;
const VECTOR_DASH_FILL: f32 = 0.625;

fn expanded_overlay_vertex(
    start: vec4<f32>,
    end: vec4<f32>,
    width: f32,
    color: vec4<f32>,
    kind: u32,
    vertex: u32,
) -> OverlayOutput {
    if vertex >= 6u && kind != 1u {
        return clipped_overlay(color, kind);
    }
    let start_ndc = start.xy / start.w;
    let end_ndc = end.xy / end.w;
    let delta_pixels = (end_ndc - start_ndc) * frame.viewport_pixels * 0.5;
    let pixel_length = length(delta_pixels);
    if pixel_length <= 0.0001 {
        return clipped_overlay(color, kind);
    }
    let direction_pixels = delta_pixels / pixel_length;
    let perpendicular_pixels = vec2<f32>(-direction_pixels.y, direction_pixels.x);
    let perpendicular_ndc = perpendicular_pixels * width / frame.viewport_pixels;
    var output: OverlayOutput;
    output.color = color;
    output.kind = kind;
    if vertex < 6u {
        let along = quad_along(vertex);
        let side = quad_side(vertex);
        let center = mix(start_ndc, end_ndc, along);
        let ndc = center + perpendicular_ndc * side;
        let clip = mix(start, end, along);
        output.position = vec4<f32>(ndc * clip.w, clip.z, clip.w);
        output.along_arrow = along;
        output.local_ndc = ndc;
        output.shaft_pixels = pixel_length;
        output.cross_arrow = side;
        return output;
    }
    let head_pixels = clamp(
        pixel_length * VECTOR_HEAD_FRACTION,
        VECTOR_HEAD_MIN_PIXELS,
        VECTOR_HEAD_MAX_PIXELS,
    );
    var arm_sign = -1.0;
    if vertex >= 12u {
        arm_sign = 1.0;
    }
    let local = (vertex - 6u) % 6u;
    let side = quad_side(local);
    let arm_pixels = normalize(-direction_pixels + perpendicular_pixels * (arm_sign * VECTOR_HEAD_HALF_ANGLE_TAN));
    let arm_perpendicular_pixels = vec2<f32>(-arm_pixels.y, arm_pixels.x);
    let arm_end_ndc = end_ndc + arm_pixels * head_pixels * 2.0 / frame.viewport_pixels;
    let arm_perpendicular_ndc = arm_perpendicular_pixels * width / frame.viewport_pixels;
    let ndc = mix(end_ndc, arm_end_ndc, quad_along(local)) + arm_perpendicular_ndc * side;
    output.position = vec4<f32>(ndc * end.w, end.z, end.w);
    output.along_arrow = -1.0;
    output.local_ndc = ndc;
    output.shaft_pixels = pixel_length;
    output.cross_arrow = side;
    return output;
}

fn projected_vector_width_pixels(center: vec4<f32>, vector: vec4<f32>) -> f32 {
    let left = center - vector * 0.5;
    let right = center + vector * 0.5;
    if abs(left.w) <= 0.000001 || abs(right.w) <= 0.000001 {
        return 0.0;
    }
    let delta_ndc = right.xy / right.w - left.xy / left.w;
    return length(delta_ndc * frame.viewport_pixels * 0.5);
}

fn globe_overlay_from_clip(
    start_clip0: vec4<f32>,
    end_clip0: vec4<f32>,
    width: f32,
    color: vec4<f32>,
    kind: u32,
    vertex: u32,
) -> OverlayOutput {
    var start_clip = start_clip0;
    var end_clip = end_clip0;
    let start_horizon = start_clip.w * 0.5;
    let end_horizon = end_clip.w * 0.5;
    let start_front = start_clip.z >= start_horizon;
    let end_front = end_clip.z >= end_horizon;
    if kind == 1u && !start_front {
        return clipped_overlay(color, kind);
    }
    if !start_front && !end_front {
        return clipped_overlay(color, kind);
    }
    if start_front != end_front {
        let start_depth = start_clip.z - start_horizon;
        let end_depth = end_clip.z - end_horizon;
        let crossing = clamp(start_depth / (start_depth - end_depth), 0.0, 1.0);
        let clipped = mix(start_clip, end_clip, crossing);
        if !start_front {
            start_clip = clipped;
        } else {
            end_clip = clipped;
        }
    }
    return expanded_overlay_vertex(start_clip, end_clip, width, color, kind, vertex);
}

@vertex
fn vs_map_overlay(
    @location(0) start: vec2<f32>,
    @location(1) end: vec2<f32>,
    @location(2) color: vec4<f32>,
    @location(3) width: f32,
    @location(4) kind: u32,
    @builtin(vertex_index) vertex: u32,
) -> OverlayOutput {
    let start_clip = frame.transform * vec4<f32>(start, 0.0, 1.0);
    let end_clip = frame.transform * vec4<f32>(end, 0.0, 1.0);
    return expanded_overlay_vertex(start_clip, end_clip, width, color, kind, vertex);
}

@vertex
fn vs_globe_overlay(
    @location(0) start: vec3<f32>,
    @location(1) width: f32,
    @location(2) end_or_direction: vec3<f32>,
    @location(3) arrow_length: f32,
    @location(4) color: vec4<f32>,
    @location(5) kind: u32,
    @builtin(vertex_index) vertex: u32,
) -> OverlayOutput {
    var end = end_or_direction;
    if kind == 1u {
        end = start * cos(arrow_length) + end_or_direction * sin(arrow_length);
    }
    let start_clip = frame.transform * vec4<f32>(start, 1.0);
    let end_clip = frame.transform * vec4<f32>(end, 1.0);
    return globe_overlay_from_clip(start_clip, end_clip, width, color, kind, vertex);
}

// Rivers ride the overlay expansion but through the camera-relative
// detail transform: their instances are rebased with the amplified mesh
// so the polylines stay put on the terrain at deep zoom.
@vertex
fn vs_map_river(
    @location(0) start: vec2<f32>,
    @location(1) end: vec2<f32>,
    @location(2) color: vec4<f32>,
    @location(3) width: f32,
    @location(4) kind: u32,
    @location(5) width_vector: vec2<f32>,
    @builtin(vertex_index) vertex: u32,
) -> OverlayOutput {
    let start_clip = frame.detail_transform * vec4<f32>(start, 0.0, 1.0);
    let end_clip = frame.detail_transform * vec4<f32>(end, 0.0, 1.0);
    let vector_clip = frame.detail_transform * vec4<f32>(width_vector, 0.0, 0.0);
    let physical_width = projected_vector_width_pixels((start_clip + end_clip) * 0.5, vector_clip);
    return expanded_overlay_vertex(
        start_clip,
        end_clip,
        max(width, physical_width),
        color,
        kind,
        vertex,
    );
}

@vertex
fn vs_globe_river(
    @location(0) start: vec3<f32>,
    @location(1) width: f32,
    @location(2) end_or_direction: vec3<f32>,
    @location(3) arrow_length: f32,
    @location(4) color: vec4<f32>,
    @location(5) kind: u32,
    @location(6) width_vector: vec3<f32>,
    @builtin(vertex_index) vertex: u32,
) -> OverlayOutput {
    let start_clip = frame.detail_transform * vec4<f32>(start, 1.0);
    let end_clip = frame.detail_transform * vec4<f32>(end_or_direction, 1.0);
    let vector_clip = frame.detail_transform * vec4<f32>(width_vector, 0.0);
    let physical_width = projected_vector_width_pixels((start_clip + end_clip) * 0.5, vector_clip);
    return globe_overlay_from_clip(
        start_clip,
        end_clip,
        max(width, physical_width),
        color,
        kind,
        vertex,
    );
}

// River polylines share the overlay expansion but ignore the overlay
// visibility switch and the vector animation: they belong to the terrain
// presentation itself.
@fragment
fn fs_river(input: OverlayOutput) -> @location(0) vec4<f32> {
    if frame.globe_silhouette_clip != 0u {
        let radius = vec2<f32>(
            length(vec3<f32>(frame.transform[0].x, frame.transform[1].x, frame.transform[2].x)),
            length(vec3<f32>(frame.transform[0].y, frame.transform[1].y, frame.transform[2].y)),
        );
        let normalized = input.local_ndc / radius;
        if dot(normalized, normalized) > 1.0 {
            discard;
        }
    }
    return input.color;
}

@fragment
fn fs_overlay(input: OverlayOutput) -> @location(0) vec4<f32> {
    if input.kind != 2u && frame.overlay_visible == 0u {
        discard;
    }
    if frame.globe_silhouette_clip != 0u {
        let radius = vec2<f32>(
            length(vec3<f32>(frame.transform[0].x, frame.transform[1].x, frame.transform[2].x)),
            length(vec3<f32>(frame.transform[0].y, frame.transform[1].y, frame.transform[2].y)),
        );
        let normalized = input.local_ndc / radius;
        if dot(normalized, normalized) > 1.0 {
            discard;
        }
    }
    if input.kind == 0u || input.kind == 2u {
        return input.color;
    }
    // Refined charcoal-slate ink halo around vector glyph shafts and chevrons so
    // muted wind, monsoon, and ocean-current arrows stay legible on any fill.
    let outlined = select(
        input.color,
        vec4<f32>(0.055, 0.068, 0.088, 0.84),
        abs(input.cross_arrow) > 0.60,
    );
    if input.along_arrow < 0.0 {
        return outlined;
    }
    // Dashes drift along the shaft with the animation phase so the flow
    // direction reads without any brightness pulse.
    let along_pixels = input.along_arrow * input.shaft_pixels;
    let cycle = fract((along_pixels - frame.vector_phase * VECTOR_DASH_PERIOD_PIXELS) / VECTOR_DASH_PERIOD_PIXELS);
    if cycle > VECTOR_DASH_FILL {
        discard;
    }
    return outlined;
}

struct MarkerOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) fill_color: vec4<f32>,
    @location(2) outline_color: vec4<f32>,
    @location(3) @interpolate(flat) shape: u32,
    @location(4) local_ndc: vec2<f32>,
};

fn degenerate_marker(
    fill_color: vec4<f32>,
    outline_color: vec4<f32>,
    shape: u32,
) -> MarkerOutput {
    var out: MarkerOutput;
    out.position = vec4<f32>(0.0, 0.0, 2.0, 1.0);
    out.uv = vec2<f32>(2.0, 2.0);
    out.fill_color = fill_color;
    out.outline_color = outline_color;
    out.shape = shape;
    out.local_ndc = vec2<f32>(0.0, 0.0);
    return out;
}

fn expand_marker_billboard(
    center_clip: vec4<f32>,
    radius_px: f32,
    fill_color: vec4<f32>,
    outline_color: vec4<f32>,
    shape: u32,
    vertex: u32,
) -> MarkerOutput {
    if abs(center_clip.w) <= 0.000001 || radius_px <= 0.0 {
        return degenerate_marker(fill_color, outline_color, shape);
    }
    var corner = vec2<f32>(-1.0, -1.0);
    if vertex == 1u || vertex == 3u {
        corner = vec2<f32>(1.0, -1.0);
    } else if vertex == 2u || vertex == 5u {
        corner = vec2<f32>(-1.0, 1.0);
    } else if vertex == 4u {
        corner = vec2<f32>(1.0, 1.0);
    }
    let center_ndc = center_clip.xy / center_clip.w;
    let offset_ndc = corner * (radius_px * 2.0) / max(frame.viewport_pixels, vec2<f32>(1.0, 1.0));
    let pos_ndc = center_ndc + offset_ndc;
    var out: MarkerOutput;
    out.position = vec4<f32>(pos_ndc * center_clip.w, center_clip.z, center_clip.w);
    out.uv = corner;
    out.fill_color = fill_color;
    out.outline_color = outline_color;
    out.shape = shape;
    out.local_ndc = pos_ndc;
    return out;
}

@vertex
fn vs_map_marker(
    @location(0) center: vec2<f32>,
    @location(1) radius_px: f32,
    @location(2) shape: u32,
    @location(3) fill_color: vec4<f32>,
    @location(4) outline_color: vec4<f32>,
    @builtin(vertex_index) vertex: u32,
) -> MarkerOutput {
    let center_clip = frame.transform * vec4<f32>(center, 0.0, 1.0);
    return expand_marker_billboard(center_clip, radius_px, fill_color, outline_color, shape, vertex);
}

@vertex
fn vs_globe_marker(
    @location(0) center: vec3<f32>,
    @location(1) radius_px: f32,
    @location(2) fill_color: vec4<f32>,
    @location(3) outline_color: vec4<f32>,
    @location(4) shape: u32,
    @builtin(vertex_index) vertex: u32,
) -> MarkerOutput {
    let center_clip = frame.transform * vec4<f32>(center, 1.0);
    let horizon = center_clip.w * 0.5;
    if center_clip.z < horizon {
        return degenerate_marker(fill_color, outline_color, shape);
    }
    return expand_marker_billboard(center_clip, radius_px, fill_color, outline_color, shape, vertex);
}

@fragment
fn fs_marker(input: MarkerOutput) -> @location(0) vec4<f32> {
    if frame.globe_silhouette_clip != 0u {
        let radius = vec2<f32>(
            length(vec3<f32>(frame.transform[0].x, frame.transform[1].x, frame.transform[2].x)),
            length(vec3<f32>(frame.transform[0].y, frame.transform[1].y, frame.transform[2].y)),
        );
        let normalized = input.local_ndc / radius;
        if dot(normalized, normalized) > 1.04 {
            discard;
        }
    }
    if input.shape == 0u {
        // Shape 0: mountain-pass diamond (M1).
        let dist = abs(input.uv.x) + abs(input.uv.y);
        if dist > 1.0 {
            discard;
        }
        let aa = max(fwidth(dist), 0.04);
        let edge_alpha = 1.0 - smoothstep(1.0 - aa, 1.0, dist);
        let border_mix = smoothstep(0.64 - aa, 0.64 + aa, dist);
        let base_color = mix(input.fill_color, input.outline_color, border_mix);
        return vec4<f32>(base_color.rgb, base_color.a * edge_alpha);
    }

    let r = length(input.uv);
    if r > 1.0 {
        discard;
    }
    let aa = max(fwidth(r), 0.04);
    let outer_alpha = 1.0 - smoothstep(1.0 - aa, 1.0, r);

    if input.shape == 1u {
        // Shape 1: Metropolis concentric double-ring emblem (M2).
        let outer_border = smoothstep(0.80 - aa, 0.80 + aa, r);
        let inner_ring = smoothstep(0.42 - aa, 0.42 + aa, r) * (1.0 - smoothstep(0.58 - aa, 0.58 + aa, r));
        let outline_mix = clamp(outer_border + inner_ring, 0.0, 1.0);
        let base_color = mix(input.fill_color, input.outline_color, outline_mix);
        return vec4<f32>(base_color.rgb, base_color.a * outer_alpha);
    }

    if input.shape == 2u {
        // Shape 2: RegionalCenter solid circle with crisp dark outline (M2).
        let border_mix = smoothstep(0.68 - aa, 0.68 + aa, r);
        let base_color = mix(input.fill_color, input.outline_color, border_mix);
        return vec4<f32>(base_color.rgb, base_color.a * outer_alpha);
    }

    if input.shape == 4u {
        // Shape 4: M4 sovereign polity Capital medallion (dark rim, crimson disc, bright golden 5-point star).
        let outer_border = smoothstep(0.76 - aa, 0.76 + aa, r);
        // Polar 5-pointed star SDF centered in uv (points upward at -y in screen space).
        let angle = atan2(input.uv.x, -input.uv.y);
        let sector = 1.25663706; // 2*pi / 5
        let local_a = abs(angle - sector * floor(angle / sector + 0.5));
        let star_r = 0.64 / (cos(local_a) + 1.18 * sin(local_a));
        let star_mask = 1.0 - smoothstep(star_r - aa, star_r + aa, r);
        let star_gold = vec4<f32>(1.00, 0.90, 0.42, 1.0);
        let disc_color = mix(input.fill_color, input.outline_color, outer_border);
        let base_color = mix(disc_color, star_gold, star_mask * (1.0 - outer_border));
        return vec4<f32>(base_color.rgb, base_color.a * outer_alpha);
    }

    // Shape 3: Town soft dot with rotation-invariant shader-side zoom fade (M2),
    // synchronized with Local feeder roads via view_px_per_rad().
    let px_per_rad = view_px_per_rad();
    let zoom_fade = mix(0.28, 1.0, smoothstep(260.0, 560.0, px_per_rad));
    let border_mix = smoothstep(0.60 - aa, 0.60 + aa, r);
    let base_color = mix(input.fill_color, input.outline_color, border_mix);
    return vec4<f32>(base_color.rgb, base_color.a * outer_alpha * zoom_fade);
}

// Rotation-invariant screen scale in physical pixels per radian, shared across
// Map projections and the orthographic 3D Globe so road & town LOD fade evenly.
fn view_px_per_rad() -> f32 {
    if frame.globe_silhouette_clip != 0u {
        let scale_y = length(vec3<f32>(
            frame.transform[0].y,
            frame.transform[1].y,
            frame.transform[2].y,
        ));
        return scale_y * frame.viewport_pixels.y * 0.5;
    }
    return abs(frame.transform[0].x) * frame.viewport_pixels.x * 0.5;
}

struct RoadOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) color: vec4<f32>,
    @location(1) local_ndc: vec2<f32>,
    @location(2) local_px: vec2<f32>,
    @location(3) segment_len_px: f32,
    @location(4) half_width_px: f32,
    @location(5) dash_phase_px: f32,
    @location(6) @interpolate(flat) dash_style: u32,
}

fn clipped_road(color: vec4<f32>) -> RoadOutput {
    var output: RoadOutput;
    output.position = vec4<f32>(0.0, 0.0, 2.0, 1.0);
    output.color = color;
    output.local_ndc = vec2<f32>(0.0);
    output.local_px = vec2<f32>(0.0);
    output.segment_len_px = 0.0;
    output.half_width_px = 0.0;
    output.dash_phase_px = 0.0;
    output.dash_style = 0u;
    return output;
}

fn expanded_road_vertex(
    start: vec4<f32>,
    end: vec4<f32>,
    base_width: f32,
    base_color: vec4<f32>,
    lod_tier: u32,
    arc_start_rad: f32,
    vertex: u32,
) -> RoadOutput {
    // Presentation-only zoom LOD (synced with CPU picking gates):
    //   0/1 (Trunk):    always visible, widens from 1.00x -> 1.42x on zoom
    //   2   (Regional): subordinate (0.46) at global scale -> full opacity by ~2x zoom
    //   3   (Local):    culled below 340 px/rad (~1.8x), fades in smoothly across 340..560
    //   4   (SeaMajor): always visible, continuous nautical dashes
    //   5   (SeaMinor): culled below 300 px/rad, fades in smoothly across 300..520, dashed
    //   6   (River):    always visible when waterways enabled, fine dashed inland channel
    let px_per_rad = view_px_per_rad();
    let zoom_t = smoothstep(260.0, 1050.0, px_per_rad);
    var lod_alpha = 1.0;
    var width_scale = 1.0;
    var dash_style = 0u;
    if lod_tier <= 1u {
        width_scale = mix(1.0, 1.42, zoom_t);
    } else if lod_tier == 2u {
        lod_alpha = mix(0.46, 1.0, smoothstep(190.0, 380.0, px_per_rad));
        width_scale = mix(1.0, 1.45, zoom_t);
    } else if lod_tier == 3u {
        lod_alpha = smoothstep(340.0, 560.0, px_per_rad);
        width_scale = mix(1.0, 1.32, zoom_t);
    } else if lod_tier == 4u {
        lod_alpha = 1.0;
        width_scale = mix(1.0, 1.38, zoom_t);
        dash_style = 1u;
    } else if lod_tier == 5u {
        lod_alpha = smoothstep(280.0, 500.0, px_per_rad);
        width_scale = mix(1.0, 1.32, zoom_t);
        dash_style = 2u;
    } else if lod_tier == 6u {
        lod_alpha = 1.0;
        width_scale = mix(1.0, 1.35, zoom_t);
        dash_style = 3u;
    } else if lod_tier == 7u {
        // M4 international political border: always visible crisp solid line.
        lod_alpha = 1.0;
        width_scale = mix(1.0, 1.45, zoom_t);
    } else {
        // M4 state-to-tribal frontier border: always visible dashed line.
        lod_alpha = 1.0;
        width_scale = mix(1.0, 1.35, zoom_t);
        dash_style = 4u;
    }
    if lod_alpha <= 0.001 {
        return clipped_road(base_color);
    }
    let color = vec4<f32>(base_color.rgb, base_color.a * lod_alpha);
    let width = base_width * width_scale;

    let start_ndc = start.xy / start.w;
    let end_ndc = end.xy / end.w;
    let delta_pixels = (end_ndc - start_ndc) * frame.viewport_pixels * 0.5;
    let pixel_length = length(delta_pixels);
    if pixel_length <= 0.0001 {
        return clipped_road(color);
    }
    let direction_pixels = delta_pixels / pixel_length;
    let perpendicular_pixels = vec2<f32>(-direction_pixels.y, direction_pixels.x);
    let half_w = max(width * 0.5, 0.25);
    // Expand the quad by 1.0 physical pixel beyond half-width on all four sides
    // so analytical round-capsule SDF anti-aliasing never clips against the quad edge.
    let aa_margin = 1.0;
    let quad_half_w = half_w + aa_margin;
    let perpendicular_ndc = perpendicular_pixels * (quad_half_w * 2.0) / frame.viewport_pixels;
    let cap_ndc = direction_pixels * (quad_half_w * 2.0) / frame.viewport_pixels;
    let along = quad_along(vertex);
    let side = quad_side(vertex);
    let end_sign = along * 2.0 - 1.0;
    let center = mix(start_ndc, end_ndc, along) + cap_ndc * end_sign;
    let ndc = center + perpendicular_ndc * side;
    let clip = mix(start, end, along);
    var output: RoadOutput;
    output.position = vec4<f32>(ndc * clip.w, clip.z, clip.w);
    output.color = color;
    output.local_ndc = ndc;
    output.local_px = vec2<f32>(along * pixel_length + end_sign * quad_half_w, side * quad_half_w);
    output.segment_len_px = pixel_length;
    output.half_width_px = half_w;
    output.dash_phase_px = arc_start_rad * px_per_rad;
    output.dash_style = dash_style;
    return output;
}

@vertex
fn vs_map_road(
    @location(0) start: vec2<f32>,
    @location(1) end: vec2<f32>,
    @location(2) color: vec4<f32>,
    @location(3) width: f32,
    @location(4) lod_tier: u32,
    @location(5) arc_meta: vec2<f32>,
    @builtin(vertex_index) vertex: u32,
) -> RoadOutput {
    let start_clip = frame.transform * vec4<f32>(start, 0.0, 1.0);
    let end_clip = frame.transform * vec4<f32>(end, 0.0, 1.0);
    return expanded_road_vertex(start_clip, end_clip, width, color, lod_tier, arc_meta.x, vertex);
}

@vertex
fn vs_globe_road(
    @location(0) start: vec3<f32>,
    @location(1) width: f32,
    @location(2) end: vec3<f32>,
    @location(3) arc_start_rad: f32,
    @location(4) color: vec4<f32>,
    @location(5) lod_tier: u32,
    @builtin(vertex_index) vertex: u32,
) -> RoadOutput {
    var start_clip = frame.transform * vec4<f32>(start, 1.0);
    var end_clip = frame.transform * vec4<f32>(end, 1.0);
    let start_horizon = start_clip.w * 0.5;
    let end_horizon = end_clip.w * 0.5;
    let start_front = start_clip.z >= start_horizon;
    let end_front = end_clip.z >= end_horizon;
    if !start_front && !end_front {
        return clipped_road(color);
    }
    if start_front != end_front {
        let start_depth = start_clip.z - start_horizon;
        let end_depth = end_clip.z - end_horizon;
        let crossing = clamp(start_depth / (start_depth - end_depth), 0.0, 1.0);
        let clipped = mix(start_clip, end_clip, crossing);
        if !start_front {
            start_clip = clipped;
        } else {
            end_clip = clipped;
        }
    }
    return expanded_road_vertex(
        start_clip,
        end_clip,
        width,
        color,
        lod_tier,
        arc_start_rad,
        vertex,
    );
}

@fragment
fn fs_road(input: RoadOutput) -> @location(0) vec4<f32> {
    if frame.globe_silhouette_clip != 0u {
        let radius = vec2<f32>(
            length(vec3<f32>(frame.transform[0].x, frame.transform[1].x, frame.transform[2].x)),
            length(vec3<f32>(frame.transform[0].y, frame.transform[1].y, frame.transform[2].y)),
        );
        let normalized = input.local_ndc / radius;
        if dot(normalized, normalized) > 1.0 {
            discard;
        }
    }
    // Analytical round-capsule SDF in render-target pixel space.
    let clamped_x = clamp(input.local_px.x, 0.0, input.segment_len_px);
    let dist_px = length(vec2<f32>(input.local_px.x - clamped_x, input.local_px.y));
    let aa = 0.55;
    var coverage = 1.0 - smoothstep(
        max(input.half_width_px - aa, 0.0),
        input.half_width_px + aa,
        dist_px,
    );
    // Continuous screen-space dashed SDF for M3a maritime & navigable-river lanes.
    if input.dash_style > 0u {
        var period = 11.5;
        var duty = 7.6;
        if input.dash_style == 2u {
            period = 8.5;
            duty = 5.0;
        } else if input.dash_style == 3u {
            period = 7.5;
            duty = 4.8;
        } else if input.dash_style == 4u {
            period = 9.0;
            duty = 4.6;
        }
        let s = input.dash_phase_px + input.local_px.x;
        let phase = s - period * floor(s / period);
        // Distance to nearest dash interior in [0, duty] with anti-aliased ends.
        let dash_in = smoothstep(0.0, aa, phase) * (1.0 - smoothstep(duty - aa, duty, phase));
        coverage *= dash_in;
    }
    if coverage <= 0.001 {
        discard;
    }
    return vec4<f32>(input.color.rgb, input.color.a * coverage);
}
