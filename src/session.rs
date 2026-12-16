//! Rust-authoritative UI state, typed `UiCommand` dispatcher, and `UiViewModel` projector.
//!
//! Follows the `CoreSight` / `GeoSeam` discipline:
//! - Rust holds the sole source of truth for coordinates, WGS84/Web Mercator capture-box projections,
//!   parameter validation, background job orchestration, and atomic disk writes.
//! - Binary/image artifacts (`preview.png`, 16-bit `heightmap.png`, and `mesh.json`) are never base64-embedded
//!   in `UiViewModel`; instead they are referenced via short immutable `/assets/{gen_id}/{slug}/...` URLs.

use std::{
	path::{Path, PathBuf},
	str::FromStr,
	sync::{
		Arc, Mutex,
		atomic::{AtomicBool, Ordering},
	},
};

use gsi::geocoding::search_address;
use lonlat::{
	LonLat,
	dimensions::Angle,
	web_mercator::{PixelCoord, lonlat_to_pixel, meters_per_pixel, pixel_to_lonlat},
};
use serde::{Deserialize, Serialize};
use write_to_file::WriteToFile;

use crate::{
	cities_skylines::{Cs2LayerSelection, GamePreset, detect_heightmaps_dir},
	engine::{GenerateParams, GeneratedLayer, GenerationOutput, MESH_PREVIEW_GRID, ProgressUpdate, SeabedMode, generate_heightfields},
	lib_error::Error,
};

/// Curated landmark preset for quick map framing across Japan.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlacePreset {
	/// Stable preset identifier.
	pub id: &'static str,
	/// Japanese label.
	pub name_ja: &'static str,
	/// English label.
	pub name_en: &'static str,
	/// Default map filename stem.
	pub default_stem: &'static str,
	/// Latitude in decimal degrees.
	pub lat: f64,
	/// Longitude in decimal degrees.
	pub lon: f64,
}

const PRESETS: &[PlacePreset] = &[
	PlacePreset {
		id: "mt_yotei",
		name_ja: "北海道・羊蹄山（蝦夷富士・ニセコ・倶知安）",
		name_en: "Mt. Yotei & Niseko, Hokkaido",
		default_stem: "Mt_Yotei_Hokkaido",
		lat: 42.826_700,
		lon: 140.811_400,
	},
	PlacePreset {
		id: "sapporo_maruyama",
		name_ja: "北海道・札幌（円山・石狩川）",
		name_en: "Sapporo Maruyama, Hokkaido",
		default_stem: "Maruyama_Sapporo",
		lat: 43.047_240,
		lon: 141.315_714,
	},
	PlacePreset {
		id: "tokyo_bay",
		name_ja: "東京（丸の内・隅田川・東京湾）",
		name_en: "Tokyo Station & Sumida River",
		default_stem: "Tokyo_Bay",
		lat: 35.681_236,
		lon: 139.767_125,
	},
	PlacePreset {
		id: "yokohama",
		name_ja: "神奈川・横浜（みなとみらい）",
		name_en: "Yokohama Minatomirai",
		default_stem: "Yokohama_Minatomirai",
		lat: 35.454_950,
		lon: 139.636_200,
	},
	PlacePreset {
		id: "mt_fuji_kawaguchi",
		name_ja: "山梨/静岡・富士山と河口湖",
		name_en: "Mt. Fuji & Lake Kawaguchi",
		default_stem: "Mt_Fuji",
		lat: 35.430_000,
		lon: 138.740_000,
	},
	PlacePreset {
		id: "kuji_iwate",
		name_ja: "岩手・久慈湾",
		name_en: "Kuji Bay, Iwate",
		default_stem: "Kuji_Iwate",
		lat: 40.190_524,
		lon: 141.775_583,
	},
	PlacePreset {
		id: "mashuuko",
		name_ja: "北海道・摩周湖",
		name_en: "Lake Mashu, Hokkaido",
		default_stem: "Mashuuko_Hokkaido",
		lat: 43.580_411,
		lon: 144.533_489,
	},
	PlacePreset {
		id: "rebun",
		name_ja: "北海道・礼文島",
		name_en: "Rebun Island, Hokkaido",
		default_stem: "Rebun_Hokkaido",
		lat: 45.303_020,
		lon: 141.047_689,
	},
	PlacePreset {
		id: "mutsu",
		name_ja: "青森・むつ（陸奥湾・恐山）",
		name_en: "Mutsu Bay, Aomori",
		default_stem: "Mutsu_Aomori",
		lat: 41.292_746,
		lon: 141.183_476,
	},
	PlacePreset {
		id: "wakamatsu_goto",
		name_ja: "長崎・五島列島（若松島）",
		name_en: "Wakamatsu, Goto Islands",
		default_stem: "Wakamatsu_Goto",
		lat: 32.890_270,
		lon: 129.013_749,
	},
	PlacePreset {
		id: "sakurajima",
		name_ja: "鹿児島・桜島と錦江湾",
		name_en: "Sakurajima, Kagoshima",
		default_stem: "Sakurajima_Kagoshima",
		lat: 31.585_000,
		lon: 130.657_000,
	},
	PlacePreset {
		id: "ishigaki",
		name_ja: "沖縄・石垣島",
		name_en: "Ishigaki Island, Okinawa",
		default_stem: "Ishigaki_Okinawa",
		lat: 24.340_661,
		lon: 124.155_580,
	},
];

/// Typed UI commands accepted from the browser frontend.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum UiCommand {
	/// Moves the capture center coordinate.
	SetCenter {
		/// Latitude in decimal degrees.
		lat: f64,
		/// Longitude in decimal degrees.
		lon: f64,
		/// Optional display label.
		label: Option<String>,
	},
	/// Selects one of the built-in Japanese location presets.
	SelectPreset {
		/// Preset ID.
		id: String,
	},
	/// Parses a coordinate (`GeoURI` / DMS / Japanese DMS / decimal) or queries GSI `AddressSearch`.
	SearchLocation {
		/// User query string.
		query: String,
	},
	/// Switches between `Cs1` and `Cs2`, resetting vertical scales to that game's defaults.
	SetGame {
		/// Target game preset.
		game: GamePreset,
	},
	/// Updates terrain synthesis parameters and output base name.
	UpdateSettings {
		/// Output filename stem (without `.png`).
		map_name: String,
		/// CS2 layer selection (`both`, `playable`, `worldmap`).
		cs2_layers: Cs2LayerSelection,
		/// Sea-level bias in meters.
		sea_level_m: f64,
		/// Full-scale height range in meters.
		height_scale_m: f64,
		/// Ocean / no-data synthesis mode.
		seabed_mode: SeabedMode,
		/// Maximum ocean floor depth below sea level in meters.
		seabed_depth_m: f64,
		/// Characteristic coastal shelf width in meters.
		shelf_width_m: f64,
		/// River channel carving depth in meters (`0` disables).
		river_depth_m: f64,
		/// Single-line river half-width in meters.
		river_half_width_m: f64,
		/// Whether to apply GSI surveyed lake bathymetry.
		enable_lake_depth: bool,
	},
	/// Starts asynchronous heightfield generation.
	StartGenerate,
	/// Cancels an in-flight generation run.
	CancelGenerate,
	/// Saves generated 16-bit PNG(s) directly to the detected Cities: Skylines I or II `Heightmaps` directory.
	SaveToGameDir,
	/// Saves generated 16-bit PNG(s) into a user-specified local directory.
	SaveToDir {
		/// Target directory path on the local filesystem.
		dir: String,
	},
}

/// Rust-projected geographic bounding rectangle for map overlay rendering.
#[derive(Debug, Clone, Serialize)]
pub struct CaptureFrameView {
	/// Frame role (`"cs1_outer_81"`, `"cs1_vanilla_25"`, `"cs2_worldmap"`, `"cs2_playable"`, `"center_tile"`).
	pub role: &'static str,
	/// Human-readable label (`"17.28 km (81 tiles)"`, `"14.34 km Playable"`, etc.).
	pub label: &'static str,
	/// Northern latitude bound in degrees.
	pub north: f64,
	/// Southern latitude bound in degrees.
	pub south: f64,
	/// Western longitude bound in degrees.
	pub west: f64,
	/// Eastern longitude bound in degrees.
	pub east: f64,
	/// CSS stroke style hint (`"solid"` or `"dashed"`).
	pub style: &'static str,
	/// CSS hex/rgba color hint.
	pub color: &'static str,
}

/// Search candidate projected for the UI dropdown.
#[derive(Debug, Clone, Serialize)]
pub struct SearchHitView {
	/// Place title.
	pub title: String,
	/// Latitude in decimal degrees.
	pub lat: f64,
	/// Longitude in decimal degrees.
	pub lon: f64,
}

/// Background job lifecycle state projected to the UI.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum JobStatusView {
	/// Idle (ready to generate).
	Idle,
	/// Generation in progress.
	Running {
		/// Completion fraction (`0.0 ..= 1.0`).
		fraction: f32,
		/// Current step description.
		message: String,
	},
	/// Generation completed with downloadable/exportable layers.
	Succeeded {
		/// Monotonic generation ID used in `/assets/{gen_id}/...` URLs.
		gen_id: u64,
	},
	/// Generation failed or was cancelled.
	Failed {
		/// Error message.
		error: String,
	},
}

/// Metadata & short asset URLs for one generated heightmap layer (no base64 blobs!).
#[derive(Debug, Clone, Serialize)]
pub struct GeneratedLayerView {
	/// Layer slug (`"heightmap"`, `"playable"`, `"worldmap"`).
	pub slug: &'static str,
	/// Display title (`"CS1 Heightmap (1081×1081)"`, `"CS2 Playable (4096×4096)"`, etc.).
	pub title_ja: String,
	/// English display title.
	pub title_en: String,
	/// Edge pixel resolution.
	pub resolution_px: usize,
	/// Physical edge span in meters.
	pub physical_span_m: f64,
	/// Source Web Mercator zoom level.
	pub source_zoom: u8,
	/// Stitched tile count.
	pub tiles_fetched: usize,
	/// Minimum real-world elevation in meters (relative to `0 m` sea level).
	pub min_elevation_m: f64,
	/// Maximum real-world elevation in meters (relative to `0 m` sea level).
	pub max_elevation_m: f64,
	/// Sea-level bias in meters.
	pub sea_level_m: f64,
	/// Full-scale height range in meters.
	pub height_scale_m: f64,
	/// Fraction of pixels at or below sea level (`0.0 ..= 1.0`).
	pub water_ratio: f32,
	/// Suggested download filename.
	pub download_filename: String,
	/// Short URL to the `512 × 512` hypsometric + hillshade preview PNG.
	pub preview_url: String,
	/// Short URL to the 16-bit Grayscale heightmap PNG.
	pub heightmap_url: String,
	/// Short URL to the `129 × 129` 3D preview mesh JSON.
	pub mesh_url: String,
}

/// Complete read-only UI projection serialized as JSON by `/api/state` and `/api/command`.
#[derive(Debug, Clone, Serialize)]
pub struct UiViewModel {
	/// Crate version string.
	pub version: &'static str,
	/// Current center latitude in degrees.
	pub lat: f64,
	/// Current center longitude in degrees.
	pub lon: f64,
	/// Current place display label.
	pub place_label: String,
	/// Output filename stem.
	pub map_name: String,
	/// Current generation parameters.
	pub params: GenerateParams,
	/// Exact Web Mercator capture frames for the current center & game preset.
	pub capture_frames: Vec<CaptureFrameView>,
	/// Auto-detected game `Heightmaps` directory on this machine, if available.
	pub detected_game_dir: Option<String>,
	/// Recent place-search hits.
	pub search_results: Vec<SearchHitView>,
	/// Built-in landmark presets.
	pub presets: &'static [PlacePreset],
	/// Current job status.
	pub job: JobStatusView,
	/// Summary & asset URLs of the latest completed generation run.
	pub layers: Vec<GeneratedLayerView>,
	/// Recently written local file paths (after `SaveToGameDir` or `SaveToDir`).
	pub saved_paths: Vec<String>,
	/// Non-fatal status or toast message.
	pub notice: Option<String>,
}

/// Compact JSON payload served at `/assets/{gen_id}/{slug}/mesh.json` for the 3D terrain orbit preview.
#[derive(Debug, Serialize)]
pub struct MeshAssetJson<'a> {
	/// Grid dimension (`129`).
	pub grid: usize,
	/// Physical edge span in meters.
	pub span_m: f64,
	/// Minimum elevation in meters.
	pub min_elev_m: f64,
	/// Maximum elevation in meters.
	pub max_elev_m: f64,
	/// Row-major `129 × 129` real-world elevations in meters (`0.0` = sea level).
	pub elevations: &'a [f32],
}

struct SessionInner {
	place_label: String,
	map_name: String,
	params: GenerateParams,
	search_results: Vec<SearchHitView>,
	job: JobStatusView,
	next_gen_id: u64,
	active_cancel: Option<Arc<AtomicBool>>,
	latest_gen: Option<(u64, Arc<GenerationOutput>)>,
	saved_paths: Vec<String>,
	notice: Option<String>,
}

/// Thread-safe Rust-authoritative session controller shared across HTTP handlers and background workers.
#[derive(Clone)]
pub struct SessionController {
	inner: Arc<Mutex<SessionInner>>,
}

impl Default for SessionController {
	fn default() -> Self {
		Self::new()
	}
}

impl SessionController {
	/// Initializes a new session centered on Mt. Yotei, Hokkaido (`PRESETS[0]`).
	#[must_use]
	pub fn new() -> Self {
		let p = &PRESETS[0];
		let center = LonLat::new(Angle::from_degrees(p.lon), Angle::from_degrees(p.lat));
		Self {
			inner: Arc::new(Mutex::new(SessionInner {
				place_label: String::from(p.name_ja),
				map_name: String::from(p.default_stem),
				params: GenerateParams::for_game(center, GamePreset::Cs2),
				search_results: Vec::new(),
				job: JobStatusView::Idle,
				next_gen_id: 1,
				active_cancel: None,
				latest_gen: None,
				saved_paths: Vec::new(),
				notice: None,
			})),
		}
	}

	/// Projects the current state into a [`UiViewModel`].
	#[must_use]
	pub fn view_model(&self) -> UiViewModel {
		let guard = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
		build_view_model(&guard)
	}

	/// Applies a typed [`UiCommand`] and returns the updated [`UiViewModel`].
	///
	/// # Errors
	///
	/// Returns [`Error`] on invalid parameters, failed place lookup, or disk export failure.
	#[allow(clippy::too_many_lines)]
	pub async fn apply(&self, command: UiCommand) -> Result<UiViewModel, Error> {
		match command {
			UiCommand::SetCenter { lat, lon, label } => {
				if !lat.is_finite() || !lon.is_finite() || !(-85.0..=85.0).contains(&lat) || !(-180.0..=180.0).contains(&lon) {
					return Err(Error::InvalidConfig(format!("coordinate out of bounds: ({lat}, {lon})")));
				}
				let mut guard = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
				guard.params.center = LonLat::new(Angle::from_degrees(lon), Angle::from_degrees(lat));
				guard.place_label = label.unwrap_or_else(|| format!("{lat:.5}°N, {lon:.5}°E"));
				guard.notice = None;
				Ok(build_view_model(&guard))
			}
			UiCommand::SelectPreset { id } => {
				let Some(preset) = PRESETS.iter().find(|p| p.id == id) else {
					return Err(Error::InvalidConfig(format!("unknown preset `{id}`")));
				};
				let mut guard = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
				guard.params.center = LonLat::new(Angle::from_degrees(preset.lon), Angle::from_degrees(preset.lat));
				guard.place_label = String::from(preset.name_ja);
				guard.map_name = String::from(preset.default_stem);
				guard.notice = None;
				Ok(build_view_model(&guard))
			}
			UiCommand::SearchLocation { query } => {
				let trimmed = query.trim();
				if trimmed.is_empty() {
					return Err(Error::InvalidConfig(String::from("search query is empty")));
				}
				// 1. Try direct coordinate parsing via `lonlat 2.0` (GeoURI, DMS, Japanese DMS, decimal)
				if let Ok(coord) = parse_flexible_lonlat(trimmed) {
					let mut guard = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
					guard.params.center = coord;
					trimmed.clone_into(&mut guard.place_label);
					guard.search_results.clear();
					guard.notice = Some(format!(
						"座標を解釈しました: {:.5}°, {:.5}°",
						coord.lat.as_degrees(),
						coord.lon.as_degrees()
					));
					return Ok(build_view_model(&guard));
				}

				// 2. Query GSI AddressSearch Web API
				let candidates = search_address(trimmed).await?;
				if candidates.is_empty() {
					return Err(Error::PlaceNotFound(trimmed.to_owned()));
				}
				let hits: Vec<SearchHitView> = candidates
					.into_iter()
					.take(12)
					.map(|c| SearchHitView {
						title: c.title,
						lat: c.location.lat.as_degrees(),
						lon: c.location.lon.as_degrees(),
					})
					.collect();
				let first = hits[0].clone();
				let mut guard = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
				guard.params.center = LonLat::new(Angle::from_degrees(first.lon), Angle::from_degrees(first.lat));
				guard.place_label.clone_from(&first.title);
				guard.search_results = hits;
				guard.notice = None;
				Ok(build_view_model(&guard))
			}
			UiCommand::SetGame { game } => {
				let mut guard = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
				let center = guard.params.center;
				let old_seabed_mode = guard.params.seabed_mode;
				let old_river_depth = guard.params.river_depth_m;
				let old_river_width = guard.params.river_half_width_m;
				let old_lakes = guard.params.enable_lake_depth;
				let mut fresh = GenerateParams::for_game(center, game);
				fresh.seabed_mode = old_seabed_mode;
				fresh.river_depth_m = old_river_depth;
				fresh.river_half_width_m = old_river_width;
				fresh.enable_lake_depth = old_lakes;
				guard.params = fresh;
				guard.notice = None;
				Ok(build_view_model(&guard))
			}
			UiCommand::UpdateSettings {
				map_name,
				cs2_layers,
				sea_level_m,
				height_scale_m,
				seabed_mode,
				seabed_depth_m,
				shelf_width_m,
				river_depth_m,
				river_half_width_m,
				enable_lake_depth,
			} => {
				let mut guard = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
				let candidate = GenerateParams {
					center: guard.params.center,
					game: guard.params.game,
					cs2_layers,
					custom_span_m: None,
					sea_level_m,
					height_scale_m,
					seabed_mode,
					seabed_depth_m,
					shelf_width_m,
					river_depth_m,
					river_half_width_m: river_half_width_m.clamp(2.0, 200.0),
					enable_lake_depth,
				};
				candidate.validate()?;
				guard.params = candidate;
				let clean_stem = sanitize_filename_stem(&map_name);
				if !clean_stem.is_empty() {
					guard.map_name = clean_stem;
				}
				Ok(build_view_model(&guard))
			}
			UiCommand::StartGenerate => {
				let (params, cancel_flag, gen_id) = {
					let mut guard = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
					guard.params.validate()?;
					if let Some(prev) = guard.active_cancel.take() {
						prev.store(true, Ordering::Relaxed);
					}
					let flag = Arc::new(AtomicBool::new(false));
					let gen_id = guard.next_gen_id;
					guard.next_gen_id += 1;
					guard.active_cancel = Some(Arc::clone(&flag));
					guard.saved_paths.clear();
					guard.notice = None;
					guard.job = JobStatusView::Running {
						fraction: 0.01,
						message: String::from("Starting terrain synthesis..."),
					};
					(guard.params.clone(), flag, gen_id)
				};

				let inner_ref = Arc::clone(&self.inner);
				tokio::spawn(async move {
					let progress_inner = Arc::clone(&inner_ref);
					let progress_flag = Arc::clone(&cancel_flag);
					let res = generate_heightfields(&params, Some(&cancel_flag), move |upd: ProgressUpdate| {
						if progress_flag.load(Ordering::Relaxed) {
							return;
						}
						let mut g = progress_inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
						if matches!(g.job, JobStatusView::Running { .. }) {
							g.job = JobStatusView::Running {
								fraction: upd.fraction,
								message: upd.message,
							};
						}
					})
					.await;

					let mut g = inner_ref.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
					if cancel_flag.load(Ordering::Relaxed) {
						return;
					}
					g.active_cancel = None;
					match res {
						Ok(output) => {
							g.latest_gen = Some((gen_id, Arc::new(output)));
							g.job = JobStatusView::Succeeded { gen_id };
						}
						Err(err) => {
							g.job = JobStatusView::Failed { error: err.to_string() };
						}
					}
				});

				Ok(self.view_model())
			}
			UiCommand::CancelGenerate => {
				let mut guard = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
				if let Some(flag) = guard.active_cancel.take() {
					flag.store(true, Ordering::Relaxed);
				}
				guard.job = JobStatusView::Idle;
				guard.notice = Some(String::from("生成をキャンセルしました。"));
				Ok(build_view_model(&guard))
			}
			UiCommand::SaveToGameDir => {
				let game = {
					let guard = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
					guard.params.game
				};
				let Some(dir) = detect_heightmaps_dir(game) else {
					return Err(Error::InvalidConfig(String::from(
						"ゲームの Heightmaps フォルダを自動検出できませんでした。保存先フォルダを指定してください。",
					)));
				};
				self.export_latest_to_dir(&dir)
			}
			UiCommand::SaveToDir { dir } => {
				let trimmed = dir.trim();
				if trimmed.is_empty() {
					return Err(Error::InvalidConfig(String::from("保存先フォルダパスが空です。")));
				}
				self.export_latest_to_dir(Path::new(trimmed))
			}
		}
	}

	fn export_latest_to_dir(&self, dir: &Path) -> Result<UiViewModel, Error> {
		let (stem, output) = {
			let guard = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
			let Some((_, ref out)) = guard.latest_gen else {
				return Err(Error::InvalidConfig(String::from("先にハイトマップを生成してください。")));
			};
			(sanitize_filename_stem(&guard.map_name), Arc::clone(out))
		};
		let base = if stem.is_empty() { "heightmap" } else { stem.as_str() };
		let written = write_output_layers_to_dir(&output, dir, base)?;

		let mut guard = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
		guard.saved_paths = written.iter().map(|p| p.display().to_string()).collect();
		guard.notice = Some(format!("{} 件の 16-bit PNG を保存しました。", guard.saved_paths.len()));
		Ok(build_view_model(&guard))
	}

	/// Looks up a generated layer by `(gen_id, slug)` for serving `/assets/{gen_id}/{slug}/...`.
	#[must_use]
	pub fn find_asset_layer(&self, gen_id: u64, slug: &str) -> Option<GeneratedLayer> {
		let guard = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
		let (stored_id, ref out) = *guard.latest_gen.as_ref()?;
		if stored_id != gen_id {
			return None;
		}
		out.layers.iter().find(|l| l.kind.slug() == slug).cloned()
	}

	/// Looks up `(download_filename, GeneratedLayer)` for `/assets/{gen_id}/{slug}/heightmap.png`.
	#[must_use]
	pub fn find_download_layer(&self, gen_id: u64, slug: &str) -> Option<(String, GeneratedLayer)> {
		let guard = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
		let (stored_id, ref out) = *guard.latest_gen.as_ref()?;
		if stored_id != gen_id {
			return None;
		}
		let layer = out.layers.iter().find(|l| l.kind.slug() == slug)?.clone();
		let stem = sanitize_filename_stem(&guard.map_name);
		let base = if stem.is_empty() { "heightmap" } else { stem.as_str() };
		let fname = layer_filename(base, layer.kind, out.layers.len());
		Some((fname, layer))
	}
}

/// Atomically writes all layers of `output` into `dir` using `write-to-file` 2.0.
///
/// # Errors
///
/// Returns [`Error::IOError`] if creating directories or writing files fails.
pub fn write_output_layers_to_dir(output: &GenerationOutput, dir: &Path, stem: &str) -> Result<Vec<PathBuf>, Error> {
	let mut paths = Vec::with_capacity(output.layers.len());
	for layer in &output.layers {
		let fname = layer_filename(stem, layer.kind, output.layers.len());
		let path = dir.join(fname);
		layer.png_16bit_bytes.write_to_file_atomic(&path)?;
		paths.push(path);
	}
	Ok(paths)
}

/// Parses a user location string via `lonlat 2.0`, also supporting `"lat, lon"` decimal pairs in Japanese/Google Maps order.
///
/// # Errors
///
/// Returns [`Error::LonLat`] if the string cannot be interpreted as geographic coordinates.
pub fn parse_flexible_lonlat(input: &str) -> Result<LonLat, Error> {
	let trimmed = input.trim();
	// Check plain `"lat, lon"` two-float pair (e.g. pasted from Google Maps `"43.04724, 141.315714"`)
	if !trimmed.as_bytes().get(..4).is_some_and(|p| p.eq_ignore_ascii_case(b"geo:"))
		&& let Some((a_str, b_str)) = trimmed.split_once(',')
		&& !b_str.contains(',')
		&& let (Ok(a), Ok(b)) = (a_str.trim().parse::<f64>(), b_str.trim().parse::<f64>())
		&& a.is_finite()
		&& b.is_finite()
	{
		// In Japan/global usage: if `|a| <= 90 && |b| > 90`, `a` is latitude and `b` is longitude!
		// Even when both `<= 90`, Google Maps / GSI copy-paste convention is `lat, lon`.
		if a.abs() <= 90.0 && b.abs() <= 180.0 {
			return Ok(LonLat::new(Angle::from_degrees(b), Angle::from_degrees(a)));
		}
		if b.abs() <= 90.0 && a.abs() <= 180.0 {
			return Ok(LonLat::new(Angle::from_degrees(a), Angle::from_degrees(b)));
		}
	}
	Ok(LonLat::from_str(trimmed)?)
}

fn layer_filename(stem: &str, kind: crate::cities_skylines::OutputLayerKind, total_layers: usize) -> String {
	match kind {
		crate::cities_skylines::OutputLayerKind::Cs1Heightmap => format!("{stem}.png"),
		crate::cities_skylines::OutputLayerKind::Cs2Playable if total_layers == 1 => format!("{stem}.png"),
		crate::cities_skylines::OutputLayerKind::Cs2Playable => format!("{stem}_playable.png"),
		crate::cities_skylines::OutputLayerKind::Cs2Worldmap => format!("{stem}_worldmap.png"),
	}
}

/// Sanitizes an arbitrary user string into a safe cross-platform filename stem.
#[must_use]
pub fn sanitize_filename_stem(raw: &str) -> String {
	let trimmed = raw.trim();
	let without_ext = trimmed
		.strip_suffix(".png")
		.or_else(|| trimmed.strip_suffix(".PNG"))
		.unwrap_or(trimmed);
	without_ext
		.chars()
		.map(|c| {
			if matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || c.is_control() {
				'_'
			} else {
				c
			}
		})
		.collect::<String>()
		.trim()
		.to_owned()
}

fn build_view_model(inner: &SessionInner) -> UiViewModel {
	let center = inner.params.center;
	let capture_frames = compute_capture_frames(center, inner.params.game);
	let detected_game_dir = detect_heightmaps_dir(inner.params.game).map(|p| p.display().to_string());

	let stem = sanitize_filename_stem(&inner.map_name);
	let base = if stem.is_empty() { "heightmap" } else { stem.as_str() };

	let layers = match inner.latest_gen {
		Some((gen_id, ref out)) => out
			.layers
			.iter()
			.map(|l| {
				let slug = l.kind.slug();
				let (title_ja, title_en) = match l.kind {
					crate::cities_skylines::OutputLayerKind::Cs1Heightmap => (
						String::from("CS1 ハイトマップ (1081×1081 / 17.28 km)"),
						String::from("CS1 Heightmap (1081×1081 / 17.28 km)"),
					),
					crate::cities_skylines::OutputLayerKind::Cs2Playable => (
						String::from("CS2 プレイ領域 (4096×4096 / 14.34 km)"),
						String::from("CS2 Playable Area (4096×4096 / 14.34 km)"),
					),
					crate::cities_skylines::OutputLayerKind::Cs2Worldmap => (
						String::from("CS2 ワールドマップ背景 (4096×4096 / 57.34 km)"),
						String::from("CS2 Worldmap Backdrop (4096×4096 / 57.34 km)"),
					),
				};
				GeneratedLayerView {
					slug,
					title_ja,
					title_en,
					resolution_px: l.resolution_px,
					physical_span_m: l.physical_span_m,
					source_zoom: l.source_zoom,
					tiles_fetched: l.tiles_fetched,
					min_elevation_m: l.min_elevation_m,
					max_elevation_m: l.max_elevation_m,
					sea_level_m: l.sea_level_m,
					height_scale_m: l.height_scale_m,
					water_ratio: l.water_ratio,
					download_filename: layer_filename(base, l.kind, out.layers.len()),
					preview_url: format!("/assets/{gen_id}/{slug}/preview.png"),
					heightmap_url: format!("/assets/{gen_id}/{slug}/heightmap.png"),
					mesh_url: format!("/assets/{gen_id}/{slug}/mesh.json"),
				}
			})
			.collect(),
		None => Vec::new(),
	};

	UiViewModel {
		version: env!("CARGO_PKG_VERSION"),
		lat: center.lat.as_degrees(),
		lon: center.lon.as_degrees(),
		place_label: inner.place_label.clone(),
		map_name: inner.map_name.clone(),
		params: inner.params.clone(),
		capture_frames,
		detected_game_dir,
		search_results: inner.search_results.clone(),
		presets: PRESETS,
		job: inner.job.clone(),
		layers,
		saved_paths: inner.saved_paths.clone(),
		notice: inner.notice.clone(),
	}
}

fn compute_capture_frames(center: LonLat, game: GamePreset) -> Vec<CaptureFrameView> {
	let make_box =
		|role: &'static str, label: &'static str, span_m: f64, style: &'static str, color: &'static str| -> Option<CaptureFrameView> {
			let zoom = 14u8;
			let m_per_px = meters_per_pixel(center.lat, zoom);
			let c_px = lonlat_to_pixel(center, zoom).ok()?;
			let half_px = (span_m * 0.5) / m_per_px;
			let max_px = 256.0 * f64::from(1_u32 << zoom);
			let nw = pixel_to_lonlat(PixelCoord {
				z: zoom,
				x: (c_px.x - half_px).clamp(0.0, max_px),
				y: (c_px.y - half_px).clamp(0.0, max_px),
			})
			.ok()?;
			let se = pixel_to_lonlat(PixelCoord {
				z: zoom,
				x: (c_px.x + half_px).clamp(0.0, max_px),
				y: (c_px.y + half_px).clamp(0.0, max_px),
			})
			.ok()?;
			Some(CaptureFrameView {
				role,
				label,
				north: nw.lat.as_degrees(),
				south: se.lat.as_degrees(),
				west: nw.lon.as_degrees(),
				east: se.lon.as_degrees(),
				style,
				color,
			})
		};

	match game {
		GamePreset::Cs1 => [
			make_box("cs1_outer_81", "17.28 km (9×9 = 81 tiles)", 17_280.0, "solid", "#38bdf8"),
			make_box("cs1_vanilla_25", "9.60 km (5×5 = 25 tiles)", 9_600.0, "dashed", "#fbbf24"),
			make_box("center_tile", "1.92 km (Start tile)", 1_920.0, "dashed", "#f472b6"),
		]
		.into_iter()
		.flatten()
		.collect(),
		GamePreset::Cs2 => [
			make_box("cs2_worldmap", "57.34 km (Worldmap)", 57_344.0, "dashed", "#a78bfa"),
			make_box("cs2_playable", "14.34 km (Playable)", 14_336.0, "solid", "#38bdf8"),
			make_box("center_tile", "Start area", 1_593.0, "dashed", "#f472b6"),
		]
		.into_iter()
		.flatten()
		.collect(),
	}
}

/// Builds the JSON payload for `/assets/{gen_id}/{slug}/mesh.json`.
#[must_use]
pub fn serialize_layer_mesh_json(layer: &GeneratedLayer) -> String {
	let payload = MeshAssetJson {
		grid: MESH_PREVIEW_GRID,
		span_m: layer.physical_span_m,
		min_elev_m: layer.min_elevation_m,
		max_elev_m: layer.max_elevation_m,
		elevations: &layer.mesh_129_elev_m,
	};
	serde_json::to_string(&payload).unwrap_or_else(|_| String::from("{}"))
}
