// The palette group as it was before it was split into a table, a search and a lookup cube: every pixel measures
// every color. The GPU fixtures draw the library's Palette and Dithering against it and expect the same pixels.

export const REFERENCE_PALETTE = String.raw`group reference-palette "Reference Palette" {
  in color: vec3f "Color"
  in palette_from: enum { colors "Colors", from_texture "From Texture" } "Palette From" = colors
  in palette: texture "Palette"
  in texture_count: i32 "Count" = 0
  in color_count: i32 "Count" = 4
  in color_1: vec3f "Color 1" = vec3f(0.0048, 0.0395, 0.0048)
  in color_2: vec3f "Color 2" = vec3f(0.0296, 0.1221, 0.0296)
  in color_3: vec3f "Color 3" = vec3f(0.2582, 0.4125, 0.0048)
  in color_4: vec3f "Color 4" = vec3f(0.3278, 0.5029, 0.0048)
  in color_5: vec3f "Color 5" = vec3f(0, 0, 0)
  in color_6: vec3f "Color 6" = vec3f(1, 1, 1)
  in color_7: vec3f "Color 7" = vec3f(0.7, 0.05, 0.04)
  in color_8: vec3f "Color 8" = vec3f(0.03, 0.1, 0.55)
  in space: enum { oklab "OKLab", oklch "OKLch", srgb "sRGB", linear_rgb "Linear RGB", hsv "HSV", luma "Luma" } "Distance In" = oklab
  in weights: vec3f "Weights" = vec3f(1, 1, 1)
  in threshold: f32 "Threshold" = 0.5
  in method: enum { between_two "Between Two", offset "Offset" } "Dither By" = between_two
  in average: enum { light "Light", values "Values" } "Average In" = light
  in pair_penalty: f32 "Pair Penalty" = 0.25
  in spread: f32 "Spread" = 0.5
  frame "Palette" "" {
    let map_size = max(vec2i(texture_size(palette, 0).size), vec2i(1))
    let texels = map_size.x * map_size.y
    let count = match palette_from { colors => clamp(color_count, 1, 8), from_texture => select(min(texture_count, texels), texels, texture_count <= 0) }
    let columns = min(count, 1024)
    let rows = (count + columns - 1) / columns
  }
  frame "Table" "" {
    let table = render @size(px(columns, rows)) {
      @format(rgba32float) out linear: vec4f = match palette_from { colors => vec4f([color_1, color_2, color_3, color_4, color_5, color_6, color_7, color_8][i32(floor((1 - uv().y) * f32(rows))) * columns + i32(floor(uv().x * f32(columns)))], 1), from_texture => load_texel(palette, vec2i((i32(floor((1 - uv().y) * f32(rows))) * columns + i32(floor(uv().x * f32(columns)))) % max(i32(texture_size(palette, 0).size.x), 1), (i32(floor((1 - uv().y) * f32(rows))) * columns + i32(floor(uv().x * f32(columns)))) / max(i32(texture_size(palette, 0).size.x), 1)), 0) }
    }
    let measured = render @size(px(columns, rows)) {
      @format(rgba32float) out components: vec4f = vec4f(color_to_components(load_texel(table.linear, vec2i(floor(vec2f(uv().x, 1 - uv().y) * vec2f(f32(columns), f32(rows)))), 0).xyz, match space { oklab => 3, oklch => 4, srgb => 0, linear_rgb => 1, hsv => 2, luma => 5 }), 1)
    }
  }
  frame "Distance" "" {
    let wrapped = match space { hsv => vec3f(1, 0, 0), oklch => vec3f(0, 0, 1), _ => vec3f(0) }
    let units = match space { oklab => vec3f(1, 0.8, 0.8), oklch => vec3f(1, 0.4, 0.4), luma => vec3f(1, 0, 0), _ => vec3f(1) }
    let scale = units * weights
    let offset_color = srgb_decode(srgb_encode(color) + (threshold - 0.5) * spread)
    let sought = select(color, offset_color, method == offset)
    let target = color_to_components(sought, match space { oklab => 3, oklch => 4, srgb => 0, linear_rgb => 1, hsv => 2, luma => 5 })
  }
  frame "Nearest" "" {
    repeat rows as row {
      @label("Best") state best: f32 = 1e30
      @label("Nearest") state nearest: i32 = 0
      repeat min(count - row * columns, columns) as column {
        @label("Best") state low: f32 = best
        @label("Nearest") state found: i32 = nearest
        let at = vec2i(column, row)
        let delta = load_texel(measured.components, at, 0).xyz - target
        let apart = length((delta - round(delta) * wrapped) * scale)
        let closer = apart < low && load_texel(table.linear, at, 0).w >= 0.5
        low = select(low, apart, closer)
        found = select(found, row * columns + column, closer)
      }
      best = low
      nearest = found
    }
  }
  let near_at = vec2i(nearest % columns, nearest / columns)
  let near_linear = load_texel(table.linear, near_at, 0).xyz
  let near_components = load_texel(measured.components, near_at, 0).xyz
  frame "Partner" "" {
    let to_color = target - near_components
    let toward = (to_color - round(to_color) * wrapped) * scale
    let search = select(rows, 0, threshold == 0.5 || method == offset)
    repeat search as row {
      @label("Score") state score: f32 = 1e30
      @label("Partner") state partner: i32 = nearest
      repeat min(count - row * columns, columns) as column {
        @label("Score") state low: f32 = score
        @label("Partner") state found: i32 = partner
        let at = vec2i(column, row)
        let difference = load_texel(measured.components, at, 0).xyz - near_components
        let line = (difference - round(difference) * wrapped) * scale
        let squared = dot(line, line)
        let along = clamp(dot(toward, line) / max(squared, 0.000001), 0, 1)
        let candidate_line = load_texel(table.linear, at, 0).xyz - near_linear
        let candidate_share = clamp(dot(color - near_linear, candidate_line) / max(dot(candidate_line, candidate_line), 0.000001), 0, 1)
        let mixed = color_to_components(near_linear + candidate_line * candidate_share, match space { oklab => 3, oklch => 4, srgb => 0, linear_rgb => 1, hsv => 2, luma => 5 }) - target
        let missed = match average { light => (mixed - round(mixed) * wrapped) * scale, values => toward - line * along }
        let reaches = match average { light => candidate_share > 0, values => along > 0 }
        let rated = length(missed) + sqrt(squared) * pair_penalty
        let better = rated < low && reaches && load_texel(table.linear, at, 0).w >= 0.5
        low = select(low, rated, better)
        found = select(found, row * columns + column, better)
      }
      score = low
      partner = found
    }
  }
  frame "Mix" "" {
    let far_at = vec2i(partner % columns, partner / columns)
    let far_linear = load_texel(table.linear, far_at, 0).xyz
    let far_offset = load_texel(measured.components, far_at, 0).xyz - near_components
    let far_line = (far_offset - round(far_offset) * wrapped) * scale
    let light_line = far_linear - near_linear
    let light_share = dot(color - near_linear, light_line) / max(dot(light_line, light_line), 0.000001)
    let value_share = dot(toward, far_line) / max(dot(far_line, far_line), 0.000001)
    let share = clamp(match average { light => light_share, values => value_share }, 0, 1)
    let other = share > threshold && partner != nearest
  }
  out color: vec3f "Color" = select(near_linear, far_linear, other)
  out index: i32 "Index" = select(nearest, partner, other)
  out nearest: i32 "Nearest" = nearest
}
`;
