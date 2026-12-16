//! Zero-dependency, zero-`unsafe` Mapbox Vector Tile (`.pbf`) decoder and rasterizer for GSI `optimal_bvmap-v1`
//! inland water bodies (`WA`) and river centerlines (`RvrCL`).
//!
//! Used to automatically carve river channels into generated heightfields (resolving Issue #8).

/// Extracted river / inland-water geometries from a single `256 × 256` vector tile, normalized to `[0.0, 256.0]` tile pixels.
#[derive(Debug, Default, Clone)]
pub struct TileWaterVectors {
	/// Closed polygon rings (exterior + interior holes with even-odd / winding fill) of inland water areas (`WA`, `vt_code != 5000`).
	pub polygons: Vec<Vec<Vec<(f32, f32)>>>,
	/// Polylines of surface river centerlines (`RvrCL`, excluding underground culverts `5302` / `5322`).
	pub centerlines: Vec<Vec<(f32, f32)>>,
}

impl TileWaterVectors {
	/// Returns `true` if neither polygons nor centerlines were found in the tile.
	#[must_use]
	pub fn is_empty(&self) -> bool {
		self.polygons.is_empty() && self.centerlines.is_empty()
	}
}

/// Decodes inland water polygons (`WA`) and river centerlines (`RvrCL`) from a raw GSI `optimal_bvmap-v1` `.pbf` buffer.
#[must_use]
pub fn decode_gsi_water_mvt(pbf: &[u8]) -> TileWaterVectors {
	let mut out = TileWaterVectors::default();
	let mut cursor = 0usize;
	while let Some((field_num, wire_type, next)) = read_tag(pbf, cursor) {
		cursor = next;
		if field_num == 3 && wire_type == 2 {
			let Some((layer_bytes, after)) = read_bytes(pbf, cursor) else {
				break;
			};
			cursor = after;
			parse_layer(layer_bytes, &mut out);
		} else {
			let Some(after) = skip_field(pbf, cursor, wire_type) else {
				break;
			};
			cursor = after;
		}
	}
	out
}

#[derive(Clone, Copy)]
enum PropVal {
	Int(i64),
	Other,
}

fn parse_layer(buf: &[u8], out: &mut TileWaterVectors) {
	let mut name: &str = "";
	let mut extent: u32 = 4096;
	let mut keys: Vec<&str> = Vec::new();
	let mut values: Vec<PropVal> = Vec::new();
	let mut raw_features: Vec<&[u8]> = Vec::new();

	let mut cursor = 0usize;
	while let Some((field_num, wire_type, next)) = read_tag(buf, cursor) {
		cursor = next;
		match (field_num, wire_type) {
			(1, 2) => {
				let Some((b, after)) = read_bytes(buf, cursor) else { return };
				cursor = after;
				name = std::str::from_utf8(b).unwrap_or("");
			}
			(2, 2) => {
				let Some((b, after)) = read_bytes(buf, cursor) else { return };
				cursor = after;
				raw_features.push(b);
			}
			(3, 2) => {
				let Some((b, after)) = read_bytes(buf, cursor) else { return };
				cursor = after;
				keys.push(std::str::from_utf8(b).unwrap_or(""));
			}
			(4, 2) => {
				let Some((b, after)) = read_bytes(buf, cursor) else { return };
				cursor = after;
				values.push(parse_value(b));
			}
			(5, 0) => {
				let Some((v, after)) = read_varint(buf, cursor) else { return };
				cursor = after;
				extent = u32::try_from(v).unwrap_or(4096).max(1);
			}
			_ => {
				let Some(after) = skip_field(buf, cursor, wire_type) else { return };
				cursor = after;
			}
		}
	}

	let is_wa = name == "WA";
	let is_rvr = name == "RvrCL";
	if !is_wa && !is_rvr {
		return;
	}

	let vt_code_key_idx = keys.iter().position(|&k| k == "vt_code");
	#[allow(clippy::cast_precision_loss)]
	let scale = 256.0_f32 / (extent as f32);

	for feat_bytes in raw_features {
		parse_feature(feat_bytes, is_wa, vt_code_key_idx, &values, scale, out);
	}
}

fn parse_value(buf: &[u8]) -> PropVal {
	let mut cursor = 0usize;
	while let Some((field_num, wire_type, next)) = read_tag(buf, cursor) {
		cursor = next;
		match (field_num, wire_type) {
			// int_value (4) or uint_value (5)
			(4 | 5, 0) => {
				let Some((v, _)) = read_varint(buf, cursor) else {
					return PropVal::Other;
				};
				#[allow(clippy::cast_possible_wrap)]
				return PropVal::Int(v as i64);
			}
			// sint_value (6, zigzag)
			(6, 0) => {
				let Some((v, _)) = read_varint(buf, cursor) else {
					return PropVal::Other;
				};
				return PropVal::Int(zigzag_decode_64(v));
			}
			_ => {
				let Some(after) = skip_field(buf, cursor, wire_type) else {
					return PropVal::Other;
				};
				cursor = after;
			}
		}
	}
	PropVal::Other
}

fn parse_feature(buf: &[u8], is_wa: bool, vt_code_key_idx: Option<usize>, values: &[PropVal], scale: f32, out: &mut TileWaterVectors) {
	let mut geom_type: u64 = 0;
	let mut tags_packed: &[u8] = &[];
	let mut geom_packed: &[u8] = &[];

	let mut cursor = 0usize;
	while let Some((field_num, wire_type, next)) = read_tag(buf, cursor) {
		cursor = next;
		match (field_num, wire_type) {
			(2, 2) => {
				let Some((b, after)) = read_bytes(buf, cursor) else { return };
				cursor = after;
				tags_packed = b;
			}
			(3, 0) => {
				let Some((v, after)) = read_varint(buf, cursor) else { return };
				cursor = after;
				geom_type = v;
			}
			(4, 2) => {
				let Some((b, after)) = read_bytes(buf, cursor) else { return };
				cursor = after;
				geom_packed = b;
			}
			_ => {
				let Some(after) = skip_field(buf, cursor, wire_type) else { return };
				cursor = after;
			}
		}
	}

	let vt_code = extract_vt_code(tags_packed, vt_code_key_idx, values);

	if is_wa {
		// Polygon (type 3); exclude Sea (`vt_code == 5000`)
		if geom_type != 3 || vt_code == Some(5000) {
			return;
		}
		let rings = decode_geometry_rings(geom_packed, scale, true);
		if !rings.is_empty() {
			out.polygons.push(rings);
		}
	} else {
		// RvrCL: LineString (type 2); exclude underground culverts / dashed underground sections (`5302`, `5322`)
		if geom_type != 2 || matches!(vt_code, Some(5302 | 5322)) {
			return;
		}
		let lines = decode_geometry_rings(geom_packed, scale, false);
		for line in lines {
			if line.len() >= 2 {
				out.centerlines.push(line);
			}
		}
	}
}

fn extract_vt_code(tags_packed: &[u8], vt_code_key_idx: Option<usize>, values: &[PropVal]) -> Option<i64> {
	let target_key = vt_code_key_idx?;
	let mut cursor = 0usize;
	while cursor < tags_packed.len() {
		let (k_idx, after_k) = read_varint(tags_packed, cursor)?;
		let (v_idx, after_v) = read_varint(tags_packed, after_k)?;
		cursor = after_v;
		if usize::try_from(k_idx).ok() == Some(target_key)
			&& let Some(PropVal::Int(code)) = usize::try_from(v_idx).ok().and_then(|i| values.get(i))
		{
			return Some(*code);
		}
	}
	None
}

#[allow(clippy::similar_names)]
fn decode_geometry_rings(geom_packed: &[u8], scale: f32, close_rings: bool) -> Vec<Vec<(f32, f32)>> {
	let mut rings: Vec<Vec<(f32, f32)>> = Vec::new();
	let mut current: Vec<(f32, f32)> = Vec::new();
	let mut cursor = 0usize;
	let mut x: i64 = 0;
	let mut y: i64 = 0;

	while cursor < geom_packed.len() {
		let Some((cmd_int, after_cmd)) = read_varint(geom_packed, cursor) else {
			break;
		};
		cursor = after_cmd;
		let cmd_id = cmd_int & 0x7;
		let count = cmd_int >> 3;

		match cmd_id {
			// MoveTo
			1 => {
				for _ in 0..count {
					if !current.is_empty() {
						if close_rings && current.len() >= 3 && current.first() != current.last() {
							current.push(current[0]);
						}
						rings.push(std::mem::take(&mut current));
					}
					let Some((dx_raw, c1)) = read_varint(geom_packed, cursor) else {
						return rings;
					};
					let Some((dy_raw, c2)) = read_varint(geom_packed, c1) else {
						return rings;
					};
					cursor = c2;
					x += zigzag_decode_64(dx_raw);
					y += zigzag_decode_64(dy_raw);
					#[allow(clippy::cast_precision_loss)]
					current.push(((x as f32) * scale, (y as f32) * scale));
				}
			}
			// LineTo
			2 => {
				for _ in 0..count {
					let Some((dx_raw, c1)) = read_varint(geom_packed, cursor) else {
						return rings;
					};
					let Some((dy_raw, c2)) = read_varint(geom_packed, c1) else {
						return rings;
					};
					cursor = c2;
					x += zigzag_decode_64(dx_raw);
					y += zigzag_decode_64(dy_raw);
					#[allow(clippy::cast_precision_loss)]
					current.push(((x as f32) * scale, (y as f32) * scale));
				}
			}
			// ClosePath
			7 => {
				if close_rings && current.len() >= 3 && current.first() != current.last() {
					current.push(current[0]);
				}
				if !current.is_empty() {
					rings.push(std::mem::take(&mut current));
				}
			}
			_ => break,
		}
	}

	if !current.is_empty() {
		if close_rings && current.len() >= 3 && current.first() != current.last() {
			current.push(current[0]);
		}
		rings.push(current);
	}
	rings
}

/// Rasterizes decoded [`TileWaterVectors`] onto a global stitched mask grid (`grid_w × grid_h`),
/// placing tile `(tile_offset_x, tile_offset_y)` (in pixels) with `scale_factor` (`1.0` when vector zoom == DEM zoom,
/// `2.0` when `z=14` vector tile is projected onto a `z=15` DEM grid).
#[allow(
	clippy::too_many_arguments,
	clippy::cast_possible_truncation,
	clippy::cast_sign_loss,
	clippy::cast_precision_loss
)]
pub fn rasterize_tile_water_into_mask(
	vectors: &TileWaterVectors,
	mask: &mut [f32],
	grid_w: usize,
	grid_h: usize,
	tile_offset_x: f32,
	tile_offset_y: f32,
	scale_factor: f32,
	centerline_half_width_px: f32,
) {
	// 1. Scanline even-odd fill for WA polygons
	let mut x_intersections: Vec<f32> = Vec::new();
	for rings in &vectors.polygons {
		let mut min_y = f32::INFINITY;
		let mut max_y = f32::NEG_INFINITY;
		for ring in rings {
			for &(_, ly) in ring {
				let gy = tile_offset_y + ly * scale_factor;
				min_y = min_y.min(gy);
				max_y = max_y.max(gy);
			}
		}
		if !min_y.is_finite() || max_y < 0.0 || min_y >= (grid_h as f32) {
			continue;
		}
		let y_start = (min_y.floor().max(0.0) as usize).min(grid_h.saturating_sub(1));
		let y_end = (max_y.ceil().max(0.0) as usize).min(grid_h.saturating_sub(1));

		for row in y_start..=y_end {
			let scan_y = (row as f32) + 0.5;
			x_intersections.clear();
			for ring in rings {
				for seg in ring.windows(2) {
					let x0 = tile_offset_x + seg[0].0 * scale_factor;
					let y0 = tile_offset_y + seg[0].1 * scale_factor;
					let x1 = tile_offset_x + seg[1].0 * scale_factor;
					let y1 = tile_offset_y + seg[1].1 * scale_factor;
					if (y0 <= scan_y && y1 > scan_y) || (y1 <= scan_y && y0 > scan_y) {
						let t = (scan_y - y0) / (y1 - y0);
						x_intersections.push(x0 + t * (x1 - x0));
					}
				}
			}
			x_intersections.sort_by(f32::total_cmp);
			for pair in x_intersections.as_chunks::<2>().0 {
				let col_start = (pair[0].floor().max(0.0) as usize).min(grid_w);
				let col_end = (pair[1].ceil().max(0.0) as usize).min(grid_w);
				let row_base = row * grid_w;
				for col in col_start..col_end {
					mask[row_base + col] = 1.0;
				}
			}
		}
	}

	// 2. Smooth parabolic channel brush for RvrCL river centerlines
	let radius = centerline_half_width_px.max(1.0);
	let radius_sq = radius * radius;
	for line in &vectors.centerlines {
		for seg in line.windows(2) {
			let ax = tile_offset_x + seg[0].0 * scale_factor;
			let ay = tile_offset_y + seg[0].1 * scale_factor;
			let bx = tile_offset_x + seg[1].0 * scale_factor;
			let by = tile_offset_y + seg[1].1 * scale_factor;

			let min_x = (ax.min(bx) - radius).floor();
			let max_x = (ax.max(bx) + radius).ceil();
			let min_y = (ay.min(by) - radius).floor();
			let max_y = (ay.max(by) + radius).ceil();
			if max_x < 0.0 || max_y < 0.0 || min_x >= (grid_w as f32) || min_y >= (grid_h as f32) {
				continue;
			}

			let x0 = (min_x.max(0.0) as usize).min(grid_w.saturating_sub(1));
			let x1 = (max_x.max(0.0) as usize).min(grid_w.saturating_sub(1));
			let y0 = (min_y.max(0.0) as usize).min(grid_h.saturating_sub(1));
			let y1 = (max_y.max(0.0) as usize).min(grid_h.saturating_sub(1));

			let abx = bx - ax;
			let aby = by - ay;
			let ab_len_sq = abx * abx + aby * aby;

			for py in y0..=y1 {
				let fy = (py as f32) + 0.5;
				let row_base = py * grid_w;
				for px in x0..=x1 {
					let fx = (px as f32) + 0.5;
					let t = if ab_len_sq > 1e-6 {
						(((fx - ax) * abx + (fy - ay) * aby) / ab_len_sq).clamp(0.0, 1.0)
					} else {
						0.0
					};
					let cx = ax + t * abx;
					let cy = ay + t * aby;
					let dist_sq = (fx - cx) * (fx - cx) + (fy - cy) * (fy - cy);
					if dist_sq < radius_sq {
						// Smooth parabolic channel profile: 1.0 at center, 0.0 at bank edge
						let weight = 1.0 - (dist_sq / radius_sq);
						if weight > mask[row_base + px] {
							mask[row_base + px] = weight;
						}
					}
				}
			}
		}
	}
}

fn read_varint(buf: &[u8], mut idx: usize) -> Option<(u64, usize)> {
	let mut result = 0u64;
	let mut shift = 0u32;
	while idx < buf.len() && shift < 64 {
		let byte = buf[idx];
		idx += 1;
		result |= u64::from(byte & 0x7F) << shift;
		if (byte & 0x80) == 0 {
			return Some((result, idx));
		}
		shift += 7;
	}
	None
}

fn read_tag(buf: &[u8], idx: usize) -> Option<(u32, u8, usize)> {
	let (tag, next) = read_varint(buf, idx)?;
	let wire_type = (tag & 0x7) as u8;
	let field_num = u32::try_from(tag >> 3).ok()?;
	Some((field_num, wire_type, next))
}

fn read_bytes(buf: &[u8], idx: usize) -> Option<(&[u8], usize)> {
	let (len_u64, start) = read_varint(buf, idx)?;
	let len = usize::try_from(len_u64).ok()?;
	let end = start.checked_add(len)?;
	if end <= buf.len() { Some((&buf[start..end], end)) } else { None }
}

fn skip_field(buf: &[u8], idx: usize, wire_type: u8) -> Option<usize> {
	match wire_type {
		0 => read_varint(buf, idx).map(|(_, next)| next),
		1 => idx.checked_add(8).filter(|&end| end <= buf.len()),
		2 => read_bytes(buf, idx).map(|(_, next)| next),
		5 => idx.checked_add(4).filter(|&end| end <= buf.len()),
		_ => None,
	}
}

#[allow(clippy::cast_possible_wrap)]
const fn zigzag_decode_64(n: u64) -> i64 {
	((n >> 1) as i64) ^ (-((n & 1) as i64))
}
