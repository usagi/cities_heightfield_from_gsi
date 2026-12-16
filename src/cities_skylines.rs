//! Game specifications and 16-bit heightmap quantization for **Cities: Skylines** (CS1) and **Cities: Skylines II** (CS2).

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// Legacy `v1.x` Cities: Skylines 1 constants retained for backward compatibility.
pub mod consts {
	/// Output image edge resolution for Cities: Skylines 1 (`1081` pixels).
	pub const PIXELS_PER_TILE_ARRIS: usize = 1081;
	/// Total pixel count for Cities: Skylines 1 (`1081 × 1081 = 1,168,561`).
	pub const PIXELS_PER_TILE: usize = PIXELS_PER_TILE_ARRIS * PIXELS_PER_TILE_ARRIS;
	/// Physical map edge span in meters for Cities: Skylines 1 (`9 × 1,920 m = 17,280.0 m`).
	pub const METERS_PER_TILE_ARRIS: f64 = 17_280.0;
	/// Ground resolution per heightmap interval in meters (`16.0` m).
	#[allow(clippy::cast_precision_loss)]
	pub const METERS_PER_PIXEL: f64 = METERS_PER_TILE_ARRIS / ((PIXELS_PER_TILE_ARRIS - 1) as f64);
	/// Maximum representable height in Cities: Skylines 1 (`1024.0` m).
	pub const HEIGHT_MAX_IN_METER: f64 = 1024.0;
	/// Backward-compatible spelling alias from `v1.x`.
	pub const HEIGHT_MAX_IN_MATER: f64 = HEIGHT_MAX_IN_METER;
	/// Maximum 16-bit unsigned integer height sample (`65,535`).
	pub const HEIGHT_MAX_IN_VALUE: u16 = u16::MAX;

	/// Cities: Skylines II heightmap edge resolution (`4096` pixels).
	pub const CS2_PIXELS_PER_ARRIS: usize = 4096;
	/// Cities: Skylines II playable map edge span in meters (`14,336.0` m, `3.5` m/px).
	pub const CS2_PLAYABLE_METERS: f64 = 14_336.0;
	/// Cities: Skylines II worldmap backdrop edge span in meters (`57,344.0` m = `4 × 14,336.0` m, `14.0` m/px).
	pub const CS2_WORLDMAP_METERS: f64 = 57_344.0;
	/// Default Cities: Skylines II vertical height scale (`4,096.0` m).
	pub const CS2_DEFAULT_HEIGHT_SCALE_METERS: f64 = 4096.0;
}

/// Target game edition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GamePreset {
	/// *Cities: Skylines* (2015): `1081 × 1081` 16-bit PNG covering `17,280 m` (`1024 m` height scale).
	#[default]
	Cs1,
	/// *Cities: Skylines II* (2023): `4096 × 4096` 16-bit PNGs for Playable (`14,336 m`) and/or Worldmap (`57,344 m`).
	Cs2,
}

impl GamePreset {
	/// Default vertical height scale (`1024.0` m for CS1, `4096.0` m for CS2).
	#[must_use]
	pub const fn default_height_scale_m(self) -> f64 {
		match self {
			Self::Cs1 => consts::HEIGHT_MAX_IN_METER,
			Self::Cs2 => consts::CS2_DEFAULT_HEIGHT_SCALE_METERS,
		}
	}

	/// Default sea-level bias in meters (`40.0` m for CS1, `100.0` m for CS2 so coastal seabed up to 100 m depth fits cleanly).
	#[must_use]
	pub const fn default_sea_level_m(self) -> f64 {
		match self {
			Self::Cs1 => 40.0,
			Self::Cs2 => 100.0,
		}
	}
}

/// Which heightmap layer(s) to generate when targeting **Cities: Skylines II**.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Cs2LayerSelection {
	/// Generate both Playable (`14,336 m`) and Worldmap (`57,344 m`) heightmaps with shared vertical scale.
	#[default]
	Both,
	/// Generate only the Playable (`14,336 m`, `4096 × 4096`) heightmap.
	Playable,
	/// Generate only the Worldmap (`57,344 m`, `4096 × 4096`) backdrop heightmap.
	Worldmap,
}

/// Identifies a specific output heightmap artifact within a generation run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputLayerKind {
	/// Cities: Skylines 1 `1081 × 1081` (`17,280 m`) heightmap.
	Cs1Heightmap,
	/// Cities: Skylines II `4096 × 4096` (`14,336 m`) playable area heightmap.
	Cs2Playable,
	/// Cities: Skylines II `4096 × 4096` (`57,344 m`) worldmap backdrop heightmap.
	Cs2Worldmap,
}

impl OutputLayerKind {
	/// Short URL/filename slug (`"heightmap"`, `"playable"`, `"worldmap"`).
	#[must_use]
	pub const fn slug(self) -> &'static str {
		match self {
			Self::Cs1Heightmap => "heightmap",
			Self::Cs2Playable => "playable",
			Self::Cs2Worldmap => "worldmap",
		}
	}

	/// Edge resolution in pixels (`1081` or `4096`).
	#[must_use]
	pub const fn resolution_px(self) -> usize {
		match self {
			Self::Cs1Heightmap => consts::PIXELS_PER_TILE_ARRIS,
			Self::Cs2Playable | Self::Cs2Worldmap => consts::CS2_PIXELS_PER_ARRIS,
		}
	}

	/// Physical edge span in meters (`17,280.0`, `14,336.0`, or `57,344.0`).
	#[must_use]
	pub const fn default_span_m(self) -> f64 {
		match self {
			Self::Cs1Heightmap => consts::METERS_PER_TILE_ARRIS,
			Self::Cs2Playable => consts::CS2_PLAYABLE_METERS,
			Self::Cs2Worldmap => consts::CS2_WORLDMAP_METERS,
		}
	}

	/// Recommended GSI Web Mercator zoom level (`14` for CS1 / CS2 Worldmap, `15` for CS2 Playable `3.5 m/px`).
	#[must_use]
	pub const fn recommended_zoom(self) -> u8 {
		match self {
			Self::Cs1Heightmap | Self::Cs2Worldmap => 14,
			Self::Cs2Playable => 15,
		}
	}
}

/// Converts a biased height in meters (`0.0 ..= 1024.0` m) to a Cities: Skylines 1 `u16` grayscale value.
#[must_use]
pub fn height_from_meter_to_value(height_in_meter: f64) -> u16 {
	meter_to_u16(height_in_meter, consts::HEIGHT_MAX_IN_METER)
}

/// Quantizes `biased_height_m` into `0..=65535` given `height_scale_m` (`0.0` → `0`, `height_scale_m` → `65535`),
/// clamping out-of-range values safely.
#[must_use]
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub fn meter_to_u16(biased_height_m: f64, height_scale_m: f64) -> u16 {
	if !biased_height_m.is_finite() || !height_scale_m.is_finite() || height_scale_m <= 0.0 {
		return 0;
	}
	let normalized = (biased_height_m / height_scale_m).clamp(0.0, 1.0);
	(normalized * f64::from(u16::MAX)).round() as u16
}

/// Detects the standard user `Heightmaps` import directory for `game` on the host operating system.
///
/// Returns `Some(path)` with the conventional OS path (even if the `Heightmaps` leaf directory has not yet been created,
/// provided the user's profile/AppData root exists so saving can create it automatically).
#[must_use]
pub fn detect_heightmaps_dir(game: GamePreset) -> Option<PathBuf> {
	match game {
		GamePreset::Cs1 => {
			#[cfg(target_os = "windows")]
			{
				let local = std::env::var_os("LOCALAPPDATA")?;
				Some(
					PathBuf::from(local)
						.join("Colossal Order")
						.join("Cities_Skylines")
						.join("Addons")
						.join("MapEditor")
						.join("Heightmaps"),
				)
			}
			#[cfg(target_os = "macos")]
			{
				let home = std::env::var_os("HOME")?;
				Some(
					PathBuf::from(home)
						.join("Library")
						.join("Application Support")
						.join("Colossal Order")
						.join("Cities_Skylines")
						.join("Addons")
						.join("MapEditor")
						.join("Heightmaps"),
				)
			}
			#[cfg(not(any(target_os = "windows", target_os = "macos")))]
			{
				let home = std::env::var_os("HOME")?;
				Some(
					PathBuf::from(home)
						.join(".local")
						.join("share")
						.join("Colossal Order")
						.join("Cities_Skylines")
						.join("Addons")
						.join("MapEditor")
						.join("Heightmaps"),
				)
			}
		}
		GamePreset::Cs2 => {
			#[cfg(target_os = "windows")]
			{
				let profile = std::env::var_os("USERPROFILE")?;
				Some(
					PathBuf::from(profile)
						.join("AppData")
						.join("LocalLow")
						.join("Colossal Order")
						.join("Cities Skylines II")
						.join("Heightmaps"),
				)
			}
			#[cfg(not(target_os = "windows"))]
			{
				let home = std::env::var_os("HOME")?;
				Some(
					PathBuf::from(home)
						.join(".local")
						.join("share")
						.join("Colossal Order")
						.join("Cities Skylines II")
						.join("Heightmaps"),
				)
			}
		}
	}
}
