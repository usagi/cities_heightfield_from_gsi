#![cfg_attr(docsrs, feature(doc_cfg))]
//! Heightfield generator for **Cities: Skylines** (CS1) and **Cities: Skylines II** (CS2) powered by
//! JGD2024 multi-resolution DEM, surveyed lake bathymetry, and vector river tiles from
//! GSI (Geospatial Information Authority of Japan) and GSJ (Geological Survey of Japan).
//!
//! # Key Capabilities
//!
//! - **Cities: Skylines I & II**:
//!   - **CS1**: `1081 × 1081` 16-bit grayscale PNG (`17,280 m` span, `1,024 m` height scale).
//!   - **CS2**: `4096 × 4096` 16-bit grayscale PNGs for both **Playable Area** (`14,336 m` at `3.5 m/px`, `z = 15`)
//!     and **Worldmap Backdrop** (`57,344 m` at `14.0 m/px`, `z = 14`) sharing a consistent `4,096 m` height scale.
//! - **Multi-Resolution JGD2024 DEM Stitching**: automatically composites `DEM1A` (1 m) → `DEM5A` / `DEM5B` / `DEM5C` (5 m)
//!   → `DEM10B` (10 m) → `DEMGM` per pixel with parent-zoom fallback.
//! - **Lake Bathymetry & Vector River Carving**: excavates surveyed lakes (`lakedepth` / `lakedepth_standard`) and carves
//!   inland river channels from GSI `optimal_bvmap-v1` vector tiles (`WA` water polygons and `RvrCL` centerlines).
//! - **Slope-Adaptive Coastal Seabed**: synthesizes gentle sandy beaches and realistic continental shelves via an exact
//!   linear-time 2D Euclidean Distance Transform ([`SeabedMode::SmoothShelf`]) or real offshore bathymetry from GSJ
//!   ([`SeabedMode::GsjBathymetry`]).
//! - **Embedded Local Web GUI Studio & CLI**: zero-dependency loopback HTTP studio ([`gui::run_gui_server`]) with an interactive
//!   2D GSI slippy map, 2D relief preview, and WebGL 1 / 2D Canvas 3D terrain orbit viewer alongside batch and interactive CLI modes.
//!
//! # Quick Example
//!
//! ```no_run
//! use cities_heightfield_from_gsi::{GamePreset, GenerateParams, generate_heightfields};
//! use lonlat::{LonLat, dimensions::Angle};
//!
//! # #[tokio::main]
//! # async fn main() -> Result<(), cities_heightfield_from_gsi::Error> {
//! let center = LonLat::new(Angle::from_degrees(141.315_714), Angle::from_degrees(43.047_240));
//! let params = GenerateParams::for_game(center, GamePreset::Cs1);
//! let output = generate_heightfields(&params, None, |progress| {
//!     println!("{:>5.1}% — {}", progress.fraction * 100.0, progress.message);
//! })
//! .await?;
//! std::fs::write("Maruyama_Sapporo.png", &output.layers[0].png_16bit_bytes)?;
//! # Ok(())
//! # }
//! ```

pub mod cities_skylines;
pub mod engine;
pub mod gui;
pub mod lib_error;
pub mod mvt;
pub mod session;

pub use cities_skylines::{Cs2LayerSelection, GamePreset, OutputLayerKind, detect_heightmaps_dir};
pub use engine::{GenerateParams, GeneratedLayer, GenerationOutput, ProgressUpdate, SeabedMode, generate_heightfields};
pub use gui::{GuiServerOptions, run_gui_server};
pub use lib_error::Error;
pub use {gsi, gsj, image, lonlat};

use lonlat::{LonLat, dimensions::Angle};
use write_to_file::WriteToFile;

/// Synchronously executes [`generate_heightfields`] for `params`, creating or reusing a multi-threaded Tokio runtime.
///
/// # Errors
///
/// Returns [`Error`] if parameter validation, tile fetching, or image encoding fails.
pub fn generate_heightfields_blocking<F>(params: &GenerateParams, on_progress: F) -> Result<GenerationOutput, Error>
where
	F: FnMut(ProgressUpdate) + Send,
{
	if let Ok(handle) = tokio::runtime::Handle::try_current() {
		if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread {
			tokio::task::block_in_place(|| handle.block_on(generate_heightfields(params, None, on_progress)))
		} else {
			std::thread::scope(|scope| {
				scope
					.spawn(|| {
						let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
						rt.block_on(generate_heightfields(params, None, on_progress))
					})
					.join()
					.unwrap_or_else(|_| Err(Error::IOError(std::io::Error::other("worker thread panicked"))))
			})
		}
	} else {
		let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
		rt.block_on(generate_heightfields(params, None, on_progress))
	}
}

/// Legacy-compatible convenience function: generates a Cities: Skylines 1 (`1081 × 1081`) heightfield centered at
/// `(longitude, latitude)` (in decimal degrees) and atomically saves the 16-bit PNG to `out_path`.
///
/// - `altitude_bias`: in-game sea level in meters (e.g. `40.0`).
/// - `altitude_of_no_data`: biased target height in meters for ocean floor / no-data pixels (e.g. `0.0` yields `40.0 m` depth below sea level).
///
/// # Errors
///
/// Returns [`Error`] if coordinates are invalid, network/tile fetching fails, or writing `out_path` fails.
pub fn invoke_with_save_to_file(
	longitude: f64,
	latitude: f64,
	out_path: &str,
	altitude_bias: f64,
	altitude_of_no_data: f64,
) -> Result<(), Error> {
	let params = legacy_cs1_params(longitude, latitude, altitude_bias, altitude_of_no_data);
	let output = generate_heightfields_blocking(&params, |_| {})?;
	let Some(layer) = output.layers.first() else {
		return Err(Error::InvalidConfig(String::from("no heightmap layer produced")));
	};
	layer.png_16bit_bytes.write_to_file_atomic(out_path)?;
	Ok(())
}

/// Legacy-compatible convenience function: generates a Cities: Skylines 1 (`1081 × 1081`) heightfield centered at
/// `(longitude, latitude)` (in decimal degrees) and returns the raw row-major 16-bit height samples (`Vec<u16>`).
///
/// # Errors
///
/// Returns [`Error`] if coordinates are invalid or network/tile fetching fails.
pub fn invoke(longitude: f64, latitude: f64, altitude_bias: f64, altitude_of_no_data: f64) -> Result<Vec<u16>, Error> {
	let params = legacy_cs1_params(longitude, latitude, altitude_bias, altitude_of_no_data);
	let output = generate_heightfields_blocking(&params, |_| {})?;
	output
		.layers
		.into_iter()
		.next()
		.map(|layer| layer.samples_u16)
		.ok_or_else(|| Error::InvalidConfig(String::from("no heightmap layer produced")))
}

fn legacy_cs1_params(longitude: f64, latitude: f64, altitude_bias: f64, altitude_of_no_data: f64) -> GenerateParams {
	let center = LonLat::new(Angle::from_degrees(longitude), Angle::from_degrees(latitude));
	let mut params = GenerateParams::for_game(center, GamePreset::Cs1);
	params.sea_level_m = altitude_bias;
	params.seabed_depth_m = (altitude_bias - altitude_of_no_data).max(0.0);
	params
}
