
@vertex
fn vs_external_punch(@builtin(vertex_index) vertex_id: u32, @builtin(instance_index) instance_id: u32) -> PolySpriteVarying {
    let unit_vertex = vec2<f32>(f32(vertex_id & 1u), 0.5 * f32(vertex_id & 2u));
    let sprite = load_poly_sprite(instance_id);

    var out = PolySpriteVarying();
    let clipped = clip_to_mask(unit_vertex, sprite.bounds, sprite.content_mask);
    out.position = to_device_position_impl(clipped.position);
    out.tile_position = vec2<f32>(0.0, 0.0);
    let simple = !has_rounded_corners(sprite.corner_radii);
    out.sprite_id = instance_id | select(0u, SIMPLE_PRIMITIVE_FLAG, simple);
    out.opacity = 1.0;
    return out;
}

@fragment
fn fs_external_punch(input: PolySpriteVarying) -> @location(0) vec4<f32> {
    if ((input.sprite_id & SIMPLE_PRIMITIVE_FLAG) != 0u) {
        return vec4<f32>(0.0, 0.0, 0.0, 1.0);
    }
    let sprite = load_poly_sprite(input.sprite_id);
    let distance = quad_sdf(input.position.xy, sprite.bounds, sprite.corner_radii);
    return vec4<f32>(0.0, 0.0, 0.0, saturate(0.5 - distance));
}
