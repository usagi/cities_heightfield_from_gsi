//! Pure-Rust terrain synthesis engine:
//!
//! 1. Multi-resolution JGD2024 GSI DEM stitching (`DEM1A` 1 m → `DEM5A/5B/5C` 5 m → `DEM10B` 10 m → `DEMGM`) with parent-zoom fallback.
//! 2. Surveyed lake bathymetry integration (`lakedepth` + `lakedepth_standard`).
//! 3. Vector river channel carving from GSI `optimal_bvmap-v1` (`WA` polygons + `RvrCL` centerlines, Issue #8).
//! 4. Slope-adaptive Euclidean-distance-transform (Meijster O(N) EDT) coastal seabed shelf or GSJ GEBCO real bathymetry (Issue #7).
//! 5. Sub-pixel `f64` Mitchell-Netravali bicubic resampling to 16-bit PNG (`1081 × 1081` CS1 / `4096 × 4096` CS2) + hillshade preview & 3D mesh grid.

use std::{
	collections::HashMap,
	io::Cursor,
	sync::{
		Arc,
		atomic::{AtomicBool, Ordering},
	},
};

use gsi::{GsiClient, constant::TILE_SIZE, tile::DemSource};
use gsj::{
	client::GsjClient,
	elev::{ElevSource, ElevTileVariant},
};
use image::{DynamicImage, ImageBuffer, ImageFormat, Luma, Rgba};
use lonlat::{
	LonLat,
	web_mercator::{TileCoord, lonlat_to_pixel, meters_per_pixel},
};
use serde::{Deserialize, Serialize};

use crate::{
	cities_skylines::{Cs2LayerSelection, GamePreset, OutputLayerKind, meter_to_u16},
	lib_error::Error,
	mvt::{decode_gsi_water_mvt, rasterize_tile_water_into_mask},
};

const CONCURRENT_TILE_BATCH: usize = 16;
const PREVIEW_SIZE_PX: u32 = 512;
/// Edge vertex count (`129 × 129`) of the compact 3D preview mesh sent to the `WebGL1` / Canvas orbit viewer.
pub const MESH_PREVIEW_GRID: usize = 129;

/// Strategy used to synthesize ocean / no-data (`NaN`) elevations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SeabedMode {
	/// Smooth slope-adaptive continental shelf computed via exact 2D Euclidean Distance Transform (resolves Issue #7).
	#[default]
	SmoothShelf,
	/// Real bathymetry from GSJ's Seamless Elevation Tile `mixed` (GEBCO + coastal surveys), feathered into `SmoothShelf` near shore.
	GsjBathymetry,
	/// Flat floor at `-seabed_depth_m` (legacy `v1.x` behavior).
	Flat,
}

/// Complete generation parameters for a Cities: Skylines I or II heightfield run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GenerateParams {
	/// Target center coordinate `(lon, lat)`.
	pub center: LonLat,
	/// Target game edition (`Cs1` or `Cs2`).
	pub game: GamePreset,
	/// Which layer(s) to build when `game == GamePreset::Cs2`.
	pub cs2_layers: Cs2LayerSelection,
	/// Optional override for physical map span in meters (applies when generating a single layer).
	pub custom_span_m: Option<f64>,
	/// In-game sea level (`altitude_bias`) in meters added to real-world `0 m` elevation (`40.0` m CS1, `100.0` m CS2).
	pub sea_level_m: f64,
	/// Maximum representable height (`1024.0` m CS1, `4096.0` m CS2).
	pub height_scale_m: f64,
	/// Ocean / no-data synthesis mode.
	pub seabed_mode: SeabedMode,
	/// Maximum ocean depth below `0 m` sea level in meters (default `40.0` m CS1, `80.0` m CS2).
	pub seabed_depth_m: f64,
	/// Characteristic horizontal coastal shelf width in meters for [`SeabedMode::SmoothShelf`] (default `650.0` m).
	pub shelf_width_m: f64,
	/// Depth in meters carved along inland rivers (`0.0` disables river carving; default `4.0` m).
	pub river_depth_m: f64,
	/// Half-width in meters of single-line river centerlines (`RvrCL`; default `12.0` m).
	pub river_half_width_m: f64,
	/// Whether to apply GSI surveyed lake bathymetry (`lakedepth` + `lakedepth_standard`; default `true`).
	pub enable_lake_depth: bool,
}

impl GenerateParams {
	/// Creates default parameters for `game` centered on `center` (Sapporo Maruyama by default).
	#[must_use]
	pub fn for_game(center: LonLat, game: GamePreset) -> Self {
		let sea_level_m = game.default_sea_level_m();
		let seabed_depth_m = match game {
			GamePreset::Cs1 => 40.0,
			GamePreset::Cs2 => 80.0,
		};
		Self {
			center,
			game,
			cs2_layers: Cs2LayerSelection::Both,
			custom_span_m: None,
			sea_level_m,
			height_scale_m: game.default_height_scale_m(),
			seabed_mode: SeabedMode::SmoothShelf,
			seabed_depth_m,
			shelf_width_m: 650.0,
			river_depth_m: 4.0,
			river_half_width_m: 12.0,
			enable_lake_depth: true,
		}
	}

	/// Validates parameter ranges before launching network work.
	///
	/// # Errors
	///
	/// Returns [`Error::InvalidConfig`] if coordinates or numeric scales are non-finite or out of valid bounds.
	pub fn validate(&self) -> Result<(), Error> {
		let lon = self.center.lon.as_degrees();
		let lat = self.center.lat.as_degrees();
		if !lon.is_finite() || !lat.is_finite() || !(-180.0..=180.0).contains(&lon) || !(-85.0..=85.0).contains(&lat) {
			return Err(Error::InvalidConfig(format!("invalid center coordinate ({lat}, {lon})")));
		}
		if !self.height_scale_m.is_finite() || !(64.0..=16_384.0).contains(&self.height_scale_m) {
			return Err(Error::InvalidConfig(format!(
				"height_scale_m ({}) must be in 64..=16384 m",
				self.height_scale_m
			)));
		}
		if !self.sea_level_m.is_finite() || !(0.0..=self.height_scale_m).contains(&self.sea_level_m) {
			return Err(Error::InvalidConfig(format!(
				"sea_level_m ({}) must be in 0..=height_scale_m ({})",
				self.sea_level_m, self.height_scale_m
			)));
		}
		if !self.seabed_depth_m.is_finite() || self.seabed_depth_m < 0.0 {
			return Err(Error::InvalidConfig(String::from("seabed_depth_m must be >= 0")));
		}
		if !self.shelf_width_m.is_finite() || self.shelf_width_m < 10.0 {
			return Err(Error::InvalidConfig(String::from("shelf_width_m must be >= 10 m")));
		}
		if !self.river_depth_m.is_finite() || self.river_depth_m < 0.0 {
			return Err(Error::InvalidConfig(String::from("river_depth_m must be >= 0")));
		}
		Ok(())
	}

	/// Ordered list of output heightmap layers requested by this configuration.
	#[must_use]
	pub fn requested_layers(&self) -> Vec<OutputLayerKind> {
		match self.game {
			GamePreset::Cs1 => vec![OutputLayerKind::Cs1Heightmap],
			GamePreset::Cs2 => match self.cs2_layers {
				Cs2LayerSelection::Both => vec![OutputLayerKind::Cs2Playable, OutputLayerKind::Cs2Worldmap],
				Cs2LayerSelection::Playable => vec![OutputLayerKind::Cs2Playable],
				Cs2LayerSelection::Worldmap => vec![OutputLayerKind::Cs2Worldmap],
			},
		}
	}
}

/// Live progress update emitted during heightfield generation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProgressUpdate {
	/// Normalized overall completion fraction in `0.0 ..= 1.0`.
	pub fraction: f32,
	/// Human-readable status text.
	pub message: String,
}

/// One generated heightmap layer (e.g. CS1 heightmap, CS2 playable, or CS2 worldmap).
#[derive(Debug, Clone)]
pub struct GeneratedLayer {
	/// Layer kind (`Cs1Heightmap`, `Cs2Playable`, or `Cs2Worldmap`).
	pub kind: OutputLayerKind,
	/// Edge pixel resolution (`1081` or `4096`).
	pub resolution_px: usize,
	/// Physical map edge span in meters.
	pub physical_span_m: f64,
	/// Source Web Mercator zoom level fetched (`14` or `15`).
	pub source_zoom: u8,
	/// Number of `256 × 256` tiles stitched.
	pub tiles_fetched: usize,
	/// Minimum real-world elevation in meters (relative to `0 m` sea level, after seabed & river synthesis).
	pub min_elevation_m: f64,
	/// Maximum real-world elevation in meters (relative to `0 m` sea level).
	pub max_elevation_m: f64,
	/// Sea-level bias in meters applied before 16-bit quantization.
	pub sea_level_m: f64,
	/// Full-scale height range in meters corresponding to `u16::MAX`.
	pub height_scale_m: f64,
	/// Fraction of pixels (`0.0 ..= 1.0`) at or below `0 m` sea level.
	pub water_ratio: f32,
	/// Raw row-major 16-bit heightmap values (`resolution_px × resolution_px`, native endian).
	pub samples_u16: Vec<u16>,
	/// Encoded 16-bit Grayscale PNG file bytes ready to write to disk.
	pub png_16bit_bytes: Vec<u8>,
	/// Encoded `512 × 512` RGBA color-relief + hillshade + shoreline preview PNG bytes.
	pub preview_png_bytes: Vec<u8>,
	/// Subsampled `129 × 129` real-meter elevations (`f32`) for the 3D terrain + sea-plane preview.
	pub mesh_129_elev_m: Vec<f32>,
}

/// Complete output of a generation run (1 layer for CS1, 1 or 2 layers for CS2).
#[derive(Debug, Clone)]
pub struct GenerationOutput {
	/// Validated parameters used to produce these layers.
	pub params: GenerateParams,
	/// Generated heightmap layers.
	pub layers: Vec<GeneratedLayer>,
}

/// Executes the complete heightfield generation pipeline asynchronously.
///
/// # Errors
///
/// Returns [`Error`] on invalid parameters, network/tile failures, image encoding failures, or cancellation.
#[allow(clippy::similar_names)]
pub async fn generate_heightfields<F>(
	params: &GenerateParams,
	cancel_flag: Option<&Arc<AtomicBool>>,
	mut on_progress: F,
) -> Result<GenerationOutput, Error>
where
	F: FnMut(ProgressUpdate) + Send,
{
	params.validate()?;
	let gsi_client = GsiClient::shared();
	let gsj_client = GsjClient::new();

	let requested = params.requested_layers();
	let total_layers = requested.len();
	let mut layers = Vec::with_capacity(total_layers);

	for (layer_idx, &kind) in requested.iter().enumerate() {
		check_cancel(cancel_flag)?;
		#[allow(clippy::cast_precision_loss)]
		let base_frac = (layer_idx as f32) / (total_layers as f32);
		#[allow(clippy::cast_precision_loss)]
		let layer_weight = 1.0_f32 / (total_layers as f32);

		let span_m = params.custom_span_m.unwrap_or_else(|| kind.default_span_m());
		let layer = build_single_layer(gsi_client, &gsj_client, params, kind, span_m, cancel_flag, &mut |sub_frac, msg| {
			on_progress(ProgressUpdate {
				fraction: (base_frac + sub_frac * layer_weight).clamp(0.0, 1.0),
				message: msg,
			});
		})
		.await?;
		layers.push(layer);
	}

	on_progress(ProgressUpdate {
		fraction: 1.0,
		message: String::from("Completed heightfield generation."),
	});

	Ok(GenerationOutput {
		params: params.clone(),
		layers,
	})
}

fn check_cancel(cancel_flag: Option<&Arc<AtomicBool>>) -> Result<(), Error> {
	if cancel_flag.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
		Err(Error::Cancelled)
	} else {
		Ok(())
	}
}

#[allow(
	clippy::too_many_lines,
	clippy::similar_names,
	clippy::cast_possible_truncation,
	clippy::cast_sign_loss,
	clippy::cast_precision_loss
)]
async fn build_single_layer(
	gsi_client: &GsiClient,
	gsj_client: &GsjClient,
	params: &GenerateParams,
	kind: OutputLayerKind,
	span_m: f64,
	cancel_flag: Option<&Arc<AtomicBool>>,
	report: &mut (dyn FnMut(f32, String) + Send),
) -> Result<GeneratedLayer, Error> {
	let zoom = kind.recommended_zoom();
	let m_per_grid_px = meters_per_pixel(params.center.lat, zoom);
	let center_px = lonlat_to_pixel(params.center, zoom)?;
	let half_span_px = (span_m * 0.5) / m_per_grid_px;

	// Expand by 3 pixels around ROI so 4-tap Mitchell-Netravali bicubic kernel never hits boundary clamping
	let max_map_px = f64::from(TILE_SIZE) * f64::from(1_u32 << zoom) - 1.0;
	let px_min = (center_px.x - half_span_px - 3.0).clamp(0.0, max_map_px);
	let px_max = (center_px.x + half_span_px + 3.0).clamp(0.0, max_map_px);
	let py_min = (center_px.y - half_span_px - 3.0).clamp(0.0, max_map_px);
	let py_max = (center_px.y + half_span_px + 3.0).clamp(0.0, max_map_px);

	let max_tile = (1_u32 << zoom) - 1;
	let tx0 = ((px_min / f64::from(TILE_SIZE)).floor() as u32).min(max_tile);
	let tx1 = ((px_max / f64::from(TILE_SIZE)).floor() as u32).min(max_tile);
	let ty0 = ((py_min / f64::from(TILE_SIZE)).floor() as u32).min(max_tile);
	let ty1 = ((py_max / f64::from(TILE_SIZE)).floor() as u32).min(max_tile);

	let tiles_w = (tx1 - tx0 + 1) as usize;
	let tiles_h = (ty1 - ty0 + 1) as usize;
	let grid_w = tiles_w * (TILE_SIZE as usize);
	let grid_h = tiles_h * (TILE_SIZE as usize);
	let total_tiles = tiles_w * tiles_h;

	let mut coords = Vec::with_capacity(total_tiles);
	for ty in ty0..=ty1 {
		for tx in tx0..=tx1 {
			coords.push(TileCoord { x: tx, y: ty, z: zoom });
		}
	}

	// 1. Fetch composite JGD2024 DEM tiles in concurrent batches
	let mut grid = vec![f64::NAN; grid_w * grid_h];
	let mut completed_tiles = 0usize;
	let mut tiles_needing_z14_fallback: Vec<TileCoord> = Vec::new();

	for batch in coords.chunks(CONCURRENT_TILE_BATCH) {
		check_cancel(cancel_flag)?;
		let mut handles = Vec::with_capacity(batch.len());
		for &coord in batch {
			let client = gsi_client.clone();
			handles.push(tokio::spawn(async move {
				let res = client.fetch_composite_dem_tile(&DemSource::BEST_AVAILABLE_PRIORITY, coord).await;
				(coord, res)
			}));
		}
		for handle in handles {
			let (coord, res) = handle.await.map_err(|e| Error::IOError(std::io::Error::other(e)))?;
			let tile_dem = res?;
			if zoom == 15 && tile_dem.iter().any(|v| v.is_nan()) {
				tiles_needing_z14_fallback.push(coord);
			}
			blit_tile(&tile_dem, &mut grid, grid_w, (coord.x - tx0) as usize, (coord.y - ty0) as usize);
			completed_tiles += 1;
		}
		let frac = 0.50 * ((completed_tiles as f32) / (total_tiles.max(1) as f32));
		report(
			frac,
			format!("[{}] DEM tiles {completed_tiles}/{total_tiles} (z={zoom})", kind.slug()),
		);
	}

	// 1b. Parent z=14 DEM10B fallback for z=15 CS2 Playable tiles in areas without 1m/5m LiDAR
	if zoom == 15 && !tiles_needing_z14_fallback.is_empty() {
		check_cancel(cancel_flag)?;
		report(0.54, format!("[{}] Filling z=15 DEM gaps from z=14 DEM10B...", kind.slug()));
		let mut unique_parents: Vec<TileCoord> = tiles_needing_z14_fallback
			.iter()
			.map(|c| TileCoord {
				x: c.x / 2,
				y: c.y / 2,
				z: 14,
			})
			.collect();
		unique_parents.sort_by_key(|c| (c.y, c.x));
		unique_parents.dedup();

		let mut parent_map: HashMap<(u32, u32), Vec<f64>> = HashMap::with_capacity(unique_parents.len());
		for batch in unique_parents.chunks(CONCURRENT_TILE_BATCH) {
			let mut handles = Vec::with_capacity(batch.len());
			for &pcoord in batch {
				let client = gsi_client.clone();
				handles.push(tokio::spawn(async move {
					let res = client.fetch_dem_tile(DemSource::Dem10b, pcoord).await;
					(pcoord, res)
				}));
			}
			for handle in handles {
				let (pcoord, res) = handle.await.map_err(|e| Error::IOError(std::io::Error::other(e)))?;
				if let Ok(ptile) = res {
					parent_map.insert((pcoord.x, pcoord.y), ptile);
				}
			}
		}

		for child in tiles_needing_z14_fallback {
			if let Some(parent_dem) = parent_map.get(&(child.x / 2, child.y / 2)) {
				upsample_parent_quadrant_into_nans(
					parent_dem,
					(child.x % 2) as usize,
					(child.y % 2) as usize,
					&mut grid,
					grid_w,
					(child.x - tx0) as usize,
					(child.y - ty0) as usize,
				);
			}
		}
	}

	// 2. Surveyed Lake Bathymetry (`lakedepth` + `lakedepth_standard` at z=14)
	let mut surveyed_lake_mask = vec![false; grid_w * grid_h];
	if params.enable_lake_depth {
		check_cancel(cancel_flag)?;
		report(0.60, format!("[{}] Checking GSI lake bathymetry...", kind.slug()));
		apply_lake_bathymetry(gsi_client, zoom, tx0, tx1, ty0, ty1, &mut grid, &mut surveyed_lake_mask, grid_w).await?;
	}

	// 3. Issue #8: Automatic River Carving from GSI `optimal_bvmap-v1` (`WA` + `RvrCL`)
	if params.river_depth_m > 0.0 {
		check_cancel(cancel_flag)?;
		report(0.68, format!("[{}] Carving rivers from GSI vector tiles...", kind.slug()));
		apply_river_carving(
			gsi_client,
			zoom,
			tx0,
			tx1,
			ty0,
			ty1,
			m_per_grid_px,
			params.river_depth_m,
			params.river_half_width_m,
			&surveyed_lake_mask,
			&mut grid,
			grid_w,
			grid_h,
		)
		.await?;
	}

	// 4. Issue #7: Coastal Seabed & Ocean Bathymetry Synthesis
	if grid.iter().any(|v| v.is_nan()) {
		check_cancel(cancel_flag)?;
		report(0.78, format!("[{}] Synthesizing coastal seabed...", kind.slug()));
		match params.seabed_mode {
			SeabedMode::SmoothShelf => {
				apply_smooth_coastal_shelf(
					&mut grid,
					grid_w,
					grid_h,
					m_per_grid_px,
					params.seabed_depth_m,
					params.shelf_width_m,
				);
			}
			SeabedMode::GsjBathymetry => {
				apply_gsj_bathymetry(
					gsj_client,
					zoom,
					tx0,
					tx1,
					ty0,
					ty1,
					&mut grid,
					grid_w,
					grid_h,
					m_per_grid_px,
					params.seabed_depth_m,
					params.shelf_width_m,
				)
				.await?;
			}
			SeabedMode::Flat => {
				let floor = -params.seabed_depth_m;
				for val in &mut grid {
					if val.is_nan() {
						*val = floor;
					}
				}
			}
		}
	}

	// 5. Sub-pixel `f64` Mitchell-Netravali Bicubic Resampling to output resolution
	check_cancel(cancel_flag)?;
	let out_res = kind.resolution_px();
	report(
		0.88,
		format!("[{}] Resampling to {out_res}x{out_res} (Mitchell-Netravali)...", kind.slug()),
	);

	let origin_px_x = f64::from(tx0) * f64::from(TILE_SIZE);
	let origin_px_y = f64::from(ty0) * f64::from(TILE_SIZE);
	let roi_start_x = center_px.x - half_span_px - origin_px_x;
	let roi_start_y = center_px.y - half_span_px - origin_px_y;
	let roi_span_px = 2.0 * half_span_px;

	let resampled_m = resample_roi_mitchell(&grid, grid_w, grid_h, roi_start_x, roi_start_y, roi_span_px, out_res);

	// 6. Compute statistics, quantize to 16-bit PNG, render 2D relief preview & 129x129 3D mesh
	report(0.95, format!("[{}] Encoding 16-bit PNG & relief preview...", kind.slug()));
	let mut min_elev = f64::INFINITY;
	let mut max_elev = f64::NEG_INFINITY;
	let mut water_count = 0usize;
	let mut samples_u16 = Vec::with_capacity(resampled_m.len());

	for &elev_m in &resampled_m {
		min_elev = min_elev.min(elev_m);
		max_elev = max_elev.max(elev_m);
		if elev_m <= 0.05 {
			water_count += 1;
		}
		samples_u16.push(meter_to_u16(elev_m + params.sea_level_m, params.height_scale_m));
	}

	let water_ratio = (water_count as f32) / (resampled_m.len().max(1) as f32);
	let png_16bit_bytes = encode_luma16_png(&samples_u16, out_res as u32)?;
	let preview_png_bytes = render_hypsometric_preview_png(&resampled_m, out_res, span_m / (out_res as f64))?;
	let mesh_129_elev_m = build_preview_mesh_129(&resampled_m, out_res);

	Ok(GeneratedLayer {
		kind,
		resolution_px: out_res,
		physical_span_m: span_m,
		source_zoom: zoom,
		tiles_fetched: total_tiles,
		min_elevation_m: if min_elev.is_finite() { min_elev } else { 0.0 },
		max_elevation_m: if max_elev.is_finite() { max_elev } else { 0.0 },
		sea_level_m: params.sea_level_m,
		height_scale_m: params.height_scale_m,
		water_ratio,
		samples_u16,
		png_16bit_bytes,
		preview_png_bytes,
		mesh_129_elev_m,
	})
}

fn blit_tile(tile: &[f64], grid: &mut [f64], grid_w: usize, tile_col: usize, tile_row: usize) {
	let ts = TILE_SIZE as usize;
	let base_x = tile_col * ts;
	let base_y = tile_row * ts;
	for py in 0..ts {
		let src_start = py * ts;
		let dst_start = (base_y + py) * grid_w + base_x;
		grid[dst_start..dst_start + ts].copy_from_slice(&tile[src_start..src_start + ts]);
	}
}

#[allow(clippy::cast_precision_loss)]
fn upsample_parent_quadrant_into_nans(
	parent_tile: &[f64],
	quad_x: usize,
	quad_y: usize,
	grid: &mut [f64],
	grid_w: usize,
	tile_col: usize,
	tile_row: usize,
) {
	let ts = TILE_SIZE as usize;
	let p_off_x = (quad_x * 128) as f64;
	let p_off_y = (quad_y * 128) as f64;
	let base_x = tile_col * ts;
	let base_y = tile_row * ts;

	for py in 0..ts {
		let gy = base_y + py;
		let src_y = (p_off_y + f64::midpoint(py as f64, 0.5) - 0.5).clamp(0.0, 255.0);
		#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
		let y0 = (src_y.floor() as usize).min(255);
		let y1 = (y0 + 1).min(255);
		let fy = src_y - (y0 as f64);

		for px in 0..ts {
			let dst_idx = gy * grid_w + base_x + px;
			if !grid[dst_idx].is_nan() {
				continue;
			}
			let src_x = (p_off_x + f64::midpoint(px as f64, 0.5) - 0.5).clamp(0.0, 255.0);
			#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
			let x0 = (src_x.floor() as usize).min(255);
			let x1 = (x0 + 1).min(255);
			let fx = src_x - (x0 as f64);

			let v00 = parent_tile[y0 * ts + x0];
			let v10 = parent_tile[y0 * ts + x1];
			let v01 = parent_tile[y1 * ts + x0];
			let v11 = parent_tile[y1 * ts + x1];
			if !v00.is_nan() && !v10.is_nan() && !v01.is_nan() && !v11.is_nan() {
				let top = v00 * (1.0 - fx) + v10 * fx;
				let bot = v01 * (1.0 - fx) + v11 * fx;
				grid[dst_idx] = top * (1.0 - fy) + bot * fy;
			} else if !v00.is_nan() {
				grid[dst_idx] = v00;
			}
		}
	}
}

#[allow(clippy::too_many_arguments, clippy::similar_names)]
async fn apply_lake_bathymetry(
	gsi_client: &GsiClient,
	zoom: u8,
	tx0: u32,
	tx1: u32,
	ty0: u32,
	ty1: u32,
	grid: &mut [f64],
	surveyed_lake_mask: &mut [bool],
	grid_w: usize,
) -> Result<(), Error> {
	let z14_tx0 = if zoom == 15 { tx0 / 2 } else { tx0 };
	let z14_tx1 = if zoom == 15 { tx1 / 2 } else { tx1 };
	let z14_ty0 = if zoom == 15 { ty0 / 2 } else { ty0 };
	let z14_ty1 = if zoom == 15 { ty1 / 2 } else { ty1 };

	let mut z14_coords = Vec::new();
	for ly in z14_ty0..=z14_ty1 {
		for lx in z14_tx0..=z14_tx1 {
			z14_coords.push((lx, ly));
		}
	}

	let ts = TILE_SIZE as usize;
	for batch in z14_coords.chunks(CONCURRENT_TILE_BATCH) {
		let mut handles = Vec::with_capacity(batch.len());
		for &(lx, ly) in batch {
			let client = gsi_client.clone();
			handles.push(tokio::spawn(async move {
				let res = client.fetch_lake_bathymetry_tile(lx, ly).await;
				((lx, ly), res)
			}));
		}
		for handle in handles {
			let ((lx, ly), res) = handle.await.map_err(|e| Error::IOError(std::io::Error::other(e)))?;
			let Some(lake) = res? else { continue };
			if zoom == 14 {
				let base_x = ((lx - tx0) as usize) * ts;
				let base_y = ((ly - ty0) as usize) * ts;
				for py in 0..ts {
					for px in 0..ts {
						let bed = lake.bed_elevation_m[py * ts + px];
						if !bed.is_nan() {
							let idx = (base_y + py) * grid_w + base_x + px;
							grid[idx] = bed;
							surveyed_lake_mask[idx] = true;
						}
					}
				}
			} else if zoom == 15 {
				for qy in 0..2u32 {
					for qx in 0..2u32 {
						let cx = lx * 2 + qx;
						let cy = ly * 2 + qy;
						if cx < tx0 || cx > tx1 || cy < ty0 || cy > ty1 {
							continue;
						}
						let base_x = ((cx - tx0) as usize) * ts;
						let base_y = ((cy - ty0) as usize) * ts;
						for py in 0..ts {
							let sy = ((qy as usize) * 128 + py / 2).min(255);
							for px in 0..ts {
								let sx = ((qx as usize) * 128 + px / 2).min(255);
								let bed = lake.bed_elevation_m[sy * ts + sx];
								if !bed.is_nan() {
									let idx = (base_y + py) * grid_w + base_x + px;
									grid[idx] = bed;
									surveyed_lake_mask[idx] = true;
								}
							}
						}
					}
				}
			}
		}
	}
	Ok(())
}

#[allow(clippy::too_many_arguments, clippy::similar_names, clippy::cast_precision_loss)]
async fn apply_river_carving(
	gsi_client: &GsiClient,
	zoom: u8,
	tx0: u32,
	tx1: u32,
	ty0: u32,
	ty1: u32,
	m_per_grid_px: f64,
	river_depth_m: f64,
	river_half_width_m: f64,
	surveyed_lake_mask: &[bool],
	grid: &mut [f64],
	grid_w: usize,
	grid_h: usize,
) -> Result<(), Error> {
	let vec_z = zoom.min(14);
	let shift = zoom - vec_z;
	let v_tx0 = tx0 >> shift;
	let v_tx1 = tx1 >> shift;
	let v_ty0 = ty0 >> shift;
	let v_ty1 = ty1 >> shift;

	let mut v_coords = Vec::new();
	for vy in v_ty0..=v_ty1 {
		for vx in v_tx0..=v_tx1 {
			v_coords.push(TileCoord { x: vx, y: vy, z: vec_z });
		}
	}

	let scale_factor = (1_u32 << shift) as f32;
	#[allow(clippy::cast_possible_truncation)]
	let half_width_px = ((river_half_width_m / m_per_grid_px) as f32).max(1.2);
	let mut river_mask = vec![0.0_f32; grid_w * grid_h];

	for batch in v_coords.chunks(CONCURRENT_TILE_BATCH) {
		let mut handles = Vec::with_capacity(batch.len());
		for &vcoord in batch {
			let client = gsi_client.clone();
			handles.push(tokio::spawn(async move {
				let res = client.get_optimal_bvmap_pbf(vcoord).await;
				(vcoord, res)
			}));
		}
		for handle in handles {
			let (vcoord, res) = handle.await.map_err(|e| Error::IOError(std::io::Error::other(e)))?;
			let pbf = match res {
				Ok(bytes) => bytes,
				Err(err) if err.is_not_found() => continue,
				Err(err) => return Err(Error::Gsi(err)),
			};
			let vectors = decode_gsi_water_mvt(&pbf);
			if vectors.is_empty() {
				continue;
			}
			let tile_px_x = (f64::from(vcoord.x << shift) - f64::from(tx0)) * f64::from(TILE_SIZE);
			let tile_px_y = (f64::from(vcoord.y << shift) - f64::from(ty0)) * f64::from(TILE_SIZE);
			#[allow(clippy::cast_possible_truncation)]
			rasterize_tile_water_into_mask(
				&vectors,
				&mut river_mask,
				grid_w,
				grid_h,
				tile_px_x as f32,
				tile_px_y as f32,
				scale_factor,
				half_width_px,
			);
		}
	}

	// Separable [1, 2, 1] / 4 smoothing pass on river mask so polygon riverbanks slope naturally
	let smoothed = smooth_mask_3x3(&river_mask, grid_w, grid_h);
	for idx in 0..grid.len() {
		let w = f64::from(smoothed[idx]);
		if w > 1e-3 && !grid[idx].is_nan() && !surveyed_lake_mask[idx] {
			grid[idx] -= w * river_depth_m;
		}
	}
	Ok(())
}

fn smooth_mask_3x3(src: &[f32], width: usize, height: usize) -> Vec<f32> {
	let mut tmp = vec![0.0_f32; width * height];
	for y in 0..height {
		let row = y * width;
		for x in 0..width {
			let left = src[row + x.saturating_sub(1)];
			let center = src[row + x];
			let right = src[row + (x + 1).min(width - 1)];
			tmp[row + x] = 0.25 * (left + 2.0 * center + right);
		}
	}
	let mut out = vec![0.0_f32; width * height];
	for y in 0..height {
		let y0 = y.saturating_sub(1) * width;
		let y1 = y * width;
		let y2 = (y + 1).min(height - 1) * width;
		for x in 0..width {
			out[y1 + x] = 0.25 * (tmp[y0 + x] + 2.0 * tmp[y1 + x] + tmp[y2 + x]);
		}
	}
	out
}

/// Exact linear-time O(N) 2D Euclidean Distance Transform (Meijster–Roerdink–Hesselink)
/// synthesizing a slope-adaptive coastal seabed shelf for all `NaN` ocean pixels (Issue #7).
#[allow(
	clippy::too_many_lines,
	clippy::cast_precision_loss,
	clippy::cast_possible_truncation,
	clippy::cast_possible_wrap,
	clippy::cast_sign_loss
)]
pub fn apply_smooth_coastal_shelf(
	grid: &mut [f64],
	grid_w: usize,
	grid_h: usize,
	m_per_grid_px: f64,
	seabed_depth_m: f64,
	shelf_width_m: f64,
) {
	let inf = (grid_w + grid_h) * (grid_w + grid_h) + 1;
	// If the entire grid is ocean (`NaN`), fill uniformly with `-seabed_depth_m`.
	if grid.iter().all(|v| v.is_nan()) {
		grid.fill(-seabed_depth_m);
		return;
	}

	// Pass 1: 1D vertical distance squared `g[y * w + x]` + nearest land Y `near_y[y * w + x]`
	let mut g = vec![inf; grid_w * grid_h];
	let mut near_y = vec![0usize; grid_w * grid_h];

	for x in 0..grid_w {
		if !grid[x].is_nan() {
			g[x] = 0;
			near_y[x] = 0;
		}
		for y in 1..grid_h {
			let idx = y * grid_w + x;
			if grid[idx].is_nan() {
				let prev_g = g[(y - 1) * grid_w + x];
				if prev_g < inf {
					let ny = near_y[(y - 1) * grid_w + x];
					let dy = y.abs_diff(ny);
					g[idx] = dy * dy;
					near_y[idx] = ny;
				}
			} else {
				g[idx] = 0;
				near_y[idx] = y;
			}
		}
		for y in (0..grid_h.saturating_sub(1)).rev() {
			let idx = y * grid_w + x;
			let next_g = g[(y + 1) * grid_w + x];
			if next_g < inf {
				let ny = near_y[(y + 1) * grid_w + x];
				let dy = y.abs_diff(ny);
				let cand = dy * dy;
				if cand < g[idx] {
					g[idx] = cand;
					near_y[idx] = ny;
				}
			}
		}
	}

	// Precompute local coastal relief at every land pixel (3x3 max positive altitude)
	let mut coastal_relief = vec![0.0_f64; grid_w * grid_h];
	for y in 0..grid_h {
		for x in 0..grid_w {
			let idx = y * grid_w + x;
			if grid[idx].is_nan() {
				continue;
			}
			let mut max_h = 0.0_f64;
			for ny in y.saturating_sub(2)..=(y + 2).min(grid_h - 1) {
				for nx in x.saturating_sub(2)..=(x + 2).min(grid_w - 1) {
					let v = grid[ny * grid_w + nx];
					if !v.is_nan() && v > max_h {
						max_h = v;
					}
				}
			}
			coastal_relief[idx] = max_h;
		}
	}

	// Pass 2: Lower envelope of parabolas along each row -> exact squared Euclidean distance + nearest `(lx, ly)`
	let mut s = vec![0usize; grid_w];
	let mut t = vec![0usize; grid_w];

	for y in 0..grid_h {
		let row = y * grid_w;
		let mut q = 0usize;
		s[0] = 0;
		t[0] = 0;

		let f_eval = |x_idx: usize, u_idx: usize| -> usize {
			let gu = g[row + u_idx];
			if gu >= inf {
				inf
			} else {
				let dx = x_idx.abs_diff(u_idx);
				dx * dx + gu
			}
		};

		let sep = |i_idx: usize, u_idx: usize| -> usize {
			let gi = g[row + i_idx] as i64;
			let gu = g[row + u_idx] as i64;
			let ii = i_idx as i64;
			let uu = u_idx as i64;
			let num = (uu * uu - ii * ii) + (gu - gi);
			let den = 2 * (uu - ii);
			if num < 0 { 0 } else { (num / den) as usize }
		};

		for u in 1..grid_w {
			if g[row + u] >= inf {
				continue;
			}
			while q > 0 && f_eval(t[q], s[q]) > f_eval(t[q], u) {
				q -= 1;
			}
			if g[row + s[q]] >= inf {
				s[0] = u;
				t[0] = 0;
			} else if f_eval(t[q], s[q]) <= f_eval(t[q], u) {
				let w_pos = sep(s[q], u) + 1;
				if w_pos < grid_w {
					q += 1;
					s[q] = u;
					t[q] = w_pos;
				}
			} else {
				s[0] = u;
				t[0] = 0;
			}
		}

		for x in (0..grid_w).rev() {
			let idx = row + x;
			if !grid[idx].is_nan() {
				while q > 0 && x < t[q] {
					q -= 1;
				}
				continue;
			}
			while q > 0 && x < t[q] {
				q -= 1;
			}
			let lx = s[q];
			let dist_sq = f_eval(x, lx);
			if dist_sq >= inf {
				grid[idx] = -seabed_depth_m;
				continue;
			}
			let ly = near_y[row + lx];
			let dist_m = (dist_sq as f64).sqrt() * m_per_grid_px;

			// Slope-adaptive shelf width: gentle sandy beaches (`relief <= 2 m`) stretch 1.6x wider;
			// steep rocky cliffs (`relief >= 45 m`) drop in 0.45x width!
			let relief = coastal_relief[ly * grid_w + lx].clamp(0.0, 50.0);
			let slope_factor = 1.6 - 1.15 * (relief / 50.0);
			let effective_shelf_m = (shelf_width_m * slope_factor).max(25.0);

			let u_norm = (dist_m / effective_shelf_m).clamp(0.0, 1.0);
			// Smoothstep easing: zero derivative at shoreline & seabed floor, minimum -0.35 m wet margin right off shore
			let ease = u_norm * u_norm * (3.0 - 2.0 * u_norm);
			grid[idx] = (-0.35 - (seabed_depth_m - 0.35).max(0.0) * ease).min(-0.15);
		}
	}
}

#[allow(clippy::too_many_arguments, clippy::similar_names)]
async fn apply_gsj_bathymetry(
	gsj_client: &GsjClient,
	zoom: u8,
	tx0: u32,
	tx1: u32,
	ty0: u32,
	ty1: u32,
	grid: &mut [f64],
	grid_w: usize,
	grid_h: usize,
	m_per_grid_px: f64,
	seabed_depth_m: f64,
	shelf_width_m: f64,
) -> Result<(), Error> {
	let g_z = zoom.min(14);
	let shift = zoom - g_z;
	let g_tx0 = tx0 >> shift;
	let g_tx1 = tx1 >> shift;
	let g_ty0 = ty0 >> shift;
	let g_ty1 = ty1 >> shift;

	let mut g_coords = Vec::new();
	for gy in g_ty0..=g_ty1 {
		for gx in g_tx0..=g_tx1 {
			g_coords.push((gx, gy));
		}
	}

	let ts = TILE_SIZE as usize;
	for batch in g_coords.chunks(CONCURRENT_TILE_BATCH) {
		let mut handles = Vec::with_capacity(batch.len());
		for &(gx, gy) in batch {
			let client = gsj_client.clone();
			handles.push(tokio::spawn(async move {
				let res = client
					.fetch_elev_altitudes(ElevSource::Mixed, ElevTileVariant::StandardPng, g_z, gx, gy)
					.await;
				((gx, gy), res)
			}));
		}
		for handle in handles {
			let ((gx, gy), res) = handle.await.map_err(|e| Error::IOError(std::io::Error::other(e)))?;
			let Ok(mixed) = res else { continue };
			if shift == 0 {
				let base_x = ((gx - tx0) as usize) * ts;
				let base_y = ((gy - ty0) as usize) * ts;
				for py in 0..ts {
					for px in 0..ts {
						let idx = (base_y + py) * grid_w + base_x + px;
						if grid[idx].is_nan() && !mixed[py * ts + px].is_nan() {
							grid[idx] = mixed[py * ts + px].min(-0.35);
						}
					}
				}
			} else {
				for qy in 0..2u32 {
					for qx in 0..2u32 {
						let cx = gx * 2 + qx;
						let cy = gy * 2 + qy;
						if cx < tx0 || cx > tx1 || cy < ty0 || cy > ty1 {
							continue;
						}
						upsample_parent_quadrant_into_nans(
							&mixed,
							qx as usize,
							qy as usize,
							grid,
							grid_w,
							(cx - tx0) as usize,
							(cy - ty0) as usize,
						);
					}
				}
			}
		}
	}

	// Fill any remaining NaNs transparently via SmoothShelf
	if grid.iter().any(|v| v.is_nan()) {
		apply_smooth_coastal_shelf(grid, grid_w, grid_h, m_per_grid_px, seabed_depth_m, shelf_width_m);
	}
	Ok(())
}

#[derive(Clone, Copy)]
struct Tap4 {
	idx: [usize; 4],
	w: [f64; 4],
}

/// Evaluates the Mitchell-Netravali (`B = 1/3, C = 1/3`) cubic reconstruction kernel.
fn mitchell_netravali_weight(x: f64) -> f64 {
	let ax = x.abs();
	if ax < 1.0 {
		((7.0 * ax - 12.0) * ax * ax + (16.0 / 3.0)) / 6.0
	} else if ax < 2.0 {
		(((-7.0 / 3.0) * ax + 12.0) * ax - 20.0) * ax / 6.0 + (32.0 / 18.0)
	} else {
		0.0
	}
}

#[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn precompute_mitchell_taps(start: f64, span: f64, out_len: usize, src_limit: usize) -> Vec<Tap4> {
	let denom = (out_len.saturating_sub(1)).max(1) as f64;
	let max_i = src_limit.saturating_sub(1).cast_signed();
	let mut taps = Vec::with_capacity(out_len);

	for out_i in 0..out_len {
		let pos = start + ((out_i as f64) / denom) * span - 0.5;
		let base = pos.floor() as isize;
		let frac = pos - (base as f64);

		let idx = [
			(base - 1).clamp(0, max_i) as usize,
			base.clamp(0, max_i) as usize,
			(base + 1).clamp(0, max_i) as usize,
			(base + 2).clamp(0, max_i) as usize,
		];
		let mut w = [
			mitchell_netravali_weight(frac + 1.0),
			mitchell_netravali_weight(frac),
			mitchell_netravali_weight(1.0 - frac),
			mitchell_netravali_weight(2.0 - frac),
		];
		let sum = w[0] + w[1] + w[2] + w[3];
		if sum.abs() > 1e-12 {
			for weight in &mut w {
				*weight /= sum;
			}
		}
		taps.push(Tap4 { idx, w });
	}
	taps
}

/// Resamples a floating-point sub-region `[start_x .. start_x + span_px] × [start_y .. start_y + span_px]`
/// of `grid` (`grid_w × grid_h`) into `out_res × out_res` using separable 2D Mitchell-Netravali bicubic interpolation.
#[must_use]
pub fn resample_roi_mitchell(
	grid: &[f64],
	grid_w: usize,
	grid_h: usize,
	start_x: f64,
	start_y: f64,
	span_px: f64,
	out_res: usize,
) -> Vec<f64> {
	let x_taps = precompute_mitchell_taps(start_x, span_px, out_res, grid_w);
	let y_taps = precompute_mitchell_taps(start_y, span_px, out_res, grid_h);

	// Horizontal pass only across the source rows actually referenced by `y_taps`
	let mut min_src_y = grid_h.saturating_sub(1);
	let mut max_src_y = 0usize;
	for yt in &y_taps {
		min_src_y = min_src_y.min(yt.idx[0]);
		max_src_y = max_src_y.max(yt.idx[3]);
	}
	let band_rows = max_src_y - min_src_y + 1;
	let mut horiz = vec![0.0_f64; band_rows * out_res];

	for sy in min_src_y..=max_src_y {
		let src_row = &grid[sy * grid_w..(sy + 1) * grid_w];
		let dst_row = &mut horiz[(sy - min_src_y) * out_res..(sy - min_src_y + 1) * out_res];
		for (ox, xt) in x_taps.iter().enumerate() {
			dst_row[ox] =
				src_row[xt.idx[0]] * xt.w[0] + src_row[xt.idx[1]] * xt.w[1] + src_row[xt.idx[2]] * xt.w[2] + src_row[xt.idx[3]] * xt.w[3];
		}
	}

	// Vertical pass -> final `out_res × out_res`
	let mut out = vec![0.0_f64; out_res * out_res];
	for (oy, yt) in y_taps.iter().enumerate() {
		let r0 = &horiz[(yt.idx[0] - min_src_y) * out_res..(yt.idx[0] - min_src_y + 1) * out_res];
		let r1 = &horiz[(yt.idx[1] - min_src_y) * out_res..(yt.idx[1] - min_src_y + 1) * out_res];
		let r2 = &horiz[(yt.idx[2] - min_src_y) * out_res..(yt.idx[2] - min_src_y + 1) * out_res];
		let r3 = &horiz[(yt.idx[3] - min_src_y) * out_res..(yt.idx[3] - min_src_y + 1) * out_res];
		let dst = &mut out[oy * out_res..(oy + 1) * out_res];
		for ox in 0..out_res {
			dst[ox] = r0[ox] * yt.w[0] + r1[ox] * yt.w[1] + r2[ox] * yt.w[2] + r3[ox] * yt.w[3];
		}
	}
	out
}

fn encode_luma16_png(samples: &[u16], edge_px: u32) -> Result<Vec<u8>, Error> {
	let Some(buf) = ImageBuffer::<Luma<u16>, Vec<u16>>::from_raw(edge_px, edge_px, samples.to_vec()) else {
		return Err(Error::InvalidConfig(String::from("failed to construct 16-bit Luma image buffer")));
	};
	let mut bytes = Vec::new();
	DynamicImage::ImageLuma16(buf).write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png)?;
	Ok(bytes)
}

#[allow(
	clippy::similar_names,
	clippy::cast_precision_loss,
	clippy::cast_possible_truncation,
	clippy::cast_sign_loss
)]
fn render_hypsometric_preview_png(elev_m: &[f64], res: usize, cell_size_m: f64) -> Result<Vec<u8>, Error> {
	let psize = PREVIEW_SIZE_PX as usize;
	let mut rgba = Vec::with_capacity(psize * psize * 4);
	let step = ((res - 1) as f64) / ((psize - 1) as f64);
	let step_m = (step * cell_size_m).max(1.0);

	// Northwest sun vector (-1, -1, 1.4) normalized
	let lx = -0.5145_f64;
	let ly = -0.5145_f64;
	let lz = 0.6860_f64;

	for py in 0..psize {
		let sy = ((py as f64) * step).round() as usize;
		let sy_u = sy.saturating_sub(1);
		let sy_d = (sy + 1).min(res - 1);

		for px in 0..psize {
			let sx = ((px as f64) * step).round() as usize;
			let sx_l = sx.saturating_sub(1);
			let sx_r = (sx + 1).min(res - 1);

			let h = elev_m[sy * res + sx];
			let dz_dx = (elev_m[sy * res + sx_r] - elev_m[sy * res + sx_l]) / (2.0 * step_m);
			let dz_dy = (elev_m[sy_d * res + sx] - elev_m[sy_u * res + sx]) / (2.0 * step_m);

			// Surface normal (-dz_dx * exag, -dz_dy * exag, 1.0)
			let exag = 2.2;
			let nx = -dz_dx * exag;
			let ny = -dz_dy * exag;
			let nz = 1.0;
			let inv_len = 1.0 / (nx * nx + ny * ny + nz * nz).sqrt();
			let shade = ((nx * lx + ny * ly + nz * lz) * inv_len).clamp(0.15, 1.0);
			let light = 0.42 + 0.72 * shade;

			let base_rgb = hypsometric_color(h);
			// Crisp shoreline highlight right at 0..0.8 m
			let is_shore = (-0.25..=0.55).contains(&h)
				&& (elev_m[sy * res + sx_l] * elev_m[sy * res + sx_r] <= 0.0 || elev_m[sy_u * res + sx] * elev_m[sy_d * res + sx] <= 0.0);

			let pixel = if is_shore {
				[235, 246, 255, 255]
			} else {
				[
					(f64::from(base_rgb[0]) * light).clamp(0.0, 255.0) as u8,
					(f64::from(base_rgb[1]) * light).clamp(0.0, 255.0) as u8,
					(f64::from(base_rgb[2]) * light).clamp(0.0, 255.0) as u8,
					255,
				]
			};
			rgba.extend_from_slice(&pixel);
		}
	}

	let Some(buf) = ImageBuffer::<Rgba<u8>, Vec<u8>>::from_raw(PREVIEW_SIZE_PX, PREVIEW_SIZE_PX, rgba) else {
		return Err(Error::InvalidConfig(String::from("failed to build preview RGBA buffer")));
	};
	let mut bytes = Vec::new();
	DynamicImage::ImageRgba8(buf).write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png)?;
	Ok(bytes)
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn hypsometric_color(h: f64) -> [u8; 3] {
	let lerp = |a: [u8; 3], b: [u8; 3], t: f64| -> [u8; 3] {
		let tc = t.clamp(0.0, 1.0);
		[
			(f64::from(a[0]) + (f64::from(b[0]) - f64::from(a[0])) * tc) as u8,
			(f64::from(a[1]) + (f64::from(b[1]) - f64::from(a[1])) * tc) as u8,
			(f64::from(a[2]) + (f64::from(b[2]) - f64::from(a[2])) * tc) as u8,
		]
	};

	if h <= 0.0 {
		// Shallow turquoise coast -> deep marine blue
		let depth_t = (-h / 60.0).clamp(0.0, 1.0).sqrt();
		lerp([74, 168, 216], [19, 58, 112], depth_t)
	} else if h < 35.0 {
		lerp([110, 182, 118], [148, 198, 116], h / 35.0)
	} else if h < 200.0 {
		lerp([148, 198, 116], [216, 206, 132], (h - 35.0) / 165.0)
	} else if h < 800.0 {
		lerp([216, 206, 132], [176, 132, 92], (h - 200.0) / 600.0)
	} else if h < 2000.0 {
		lerp([176, 132, 92], [136, 118, 112], (h - 800.0) / 1200.0)
	} else {
		lerp([136, 118, 112], [244, 246, 250], (h - 2000.0) / 1600.0)
	}
}

#[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn build_preview_mesh_129(elev_m: &[f64], res: usize) -> Vec<f32> {
	let mut out = Vec::with_capacity(MESH_PREVIEW_GRID * MESH_PREVIEW_GRID);
	let step = ((res - 1) as f64) / ((MESH_PREVIEW_GRID - 1) as f64);
	for gy in 0..MESH_PREVIEW_GRID {
		let sy = (((gy as f64) * step).round() as usize).min(res - 1);
		for gx in 0..MESH_PREVIEW_GRID {
			let sx = (((gx as f64) * step).round() as usize).min(res - 1);
			out.push(elev_m[sy * res + sx] as f32);
		}
	}
	out
}
