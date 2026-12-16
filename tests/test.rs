//! Unit and live integration tests for `cities_heightfield_from_gsi` v2.0.0.

use cities_heightfield_from_gsi::{
	Cs2LayerSelection, GamePreset, GenerateParams, OutputLayerKind, SeabedMode,
	cities_skylines::{consts, detect_heightmaps_dir, height_from_meter_to_value, meter_to_u16},
	engine::{MESH_PREVIEW_GRID, apply_smooth_coastal_shelf, generate_heightfields, resample_roi_mitchell},
	gsi::GsiClient,
	image::DynamicImage,
	lonlat::{LonLat, dimensions::Angle, web_mercator::lonlat_to_tile},
	mvt::{decode_gsi_water_mvt, rasterize_tile_water_into_mask},
	session::{SessionController, UiCommand, parse_flexible_lonlat, sanitize_filename_stem},
};
use tokio::{
	io::{AsyncReadExt, AsyncWriteExt},
	net::{TcpListener, TcpStream},
};

#[test]
fn cities_skylines_quantization_and_specs() {
	assert_eq!(meter_to_u16(0.0, 1024.0), 0);
	assert_eq!(meter_to_u16(1024.0, 1024.0), u16::MAX);
	assert_eq!(meter_to_u16(-50.0, 1024.0), 0);
	assert_eq!(meter_to_u16(2500.0, 1024.0), u16::MAX);
	assert_eq!(meter_to_u16(f64::NAN, 1024.0), 0);
	assert_eq!(height_from_meter_to_value(512.0), 32768);

	assert_eq!(OutputLayerKind::Cs1Heightmap.resolution_px(), consts::PIXELS_PER_TILE_ARRIS);
	assert_eq!(OutputLayerKind::Cs2Playable.resolution_px(), consts::CS2_PIXELS_PER_ARRIS);
	assert_eq!(OutputLayerKind::Cs2Worldmap.resolution_px(), consts::CS2_PIXELS_PER_ARRIS);
	assert_eq!(OutputLayerKind::Cs2Playable.recommended_zoom(), 15);
	assert_eq!(OutputLayerKind::Cs2Worldmap.recommended_zoom(), 14);

	assert!(detect_heightmaps_dir(GamePreset::Cs1).is_some());
	assert!(detect_heightmaps_dir(GamePreset::Cs2).is_some());
}

#[test]
fn smooth_coastal_shelf_is_slope_adaptive_and_nan_free() {
	let w = 128usize;
	let h = 32usize;
	let m_per_px = 10.0; // 1,280 m wide strip

	// Case A: Gentle sandy beach (land elevation = 1.2 m on x < 32, ocean NaN on x >= 32)
	let mut sandy = vec![f64::NAN; w * h];
	for y in 0..h {
		for x in 0..32 {
			sandy[y * w + x] = 1.2;
		}
	}
	apply_smooth_coastal_shelf(&mut sandy, w, h, m_per_px, 40.0, 500.0);
	assert!(sandy.iter().all(|v| v.is_finite()), "sandy grid must have zero NaNs");

	// Case B: Steep rocky cliff (land elevation = 48.0 m on x < 32, ocean NaN on x >= 32)
	let mut cliff = vec![f64::NAN; w * h];
	for y in 0..h {
		for x in 0..32 {
			cliff[y * w + x] = 48.0;
		}
	}
	apply_smooth_coastal_shelf(&mut cliff, w, h, m_per_px, 40.0, 500.0);
	assert!(cliff.iter().all(|v| v.is_finite()), "cliff grid must have zero NaNs");

	// Verify monotonic descent away from shore and that sandy beaches stay shallower than cliffs at 200 m offshore (`x = 52`)
	let mid_row = (h / 2) * w;
	for x in 33..(w - 1) {
		assert!(
			sandy[mid_row + x + 1] <= sandy[mid_row + x] + 1e-9,
			"depth should increase monotonically offshore"
		);
	}
	let sandy_200m = sandy[mid_row + 52];
	let cliff_200m = cliff[mid_row + 52];
	assert!(
		sandy_200m > cliff_200m + 5.0,
		"sandy beach ({sandy_200m:.2} m) must slope much more gently than rocky cliff ({cliff_200m:.2} m)"
	);

	// Case C: North-to-south coastline (land on y < 10, ocean NaN on y >= 10 -> exercises vertical EDT backward pass)
	let mut south_ocean = vec![f64::NAN; w * h];
	for y in 0..10 {
		for x in 0..w {
			south_ocean[y * w + x] = 3.0;
		}
	}
	apply_smooth_coastal_shelf(&mut south_ocean, w, h, m_per_px, 40.0, 500.0);
	assert!(south_ocean.iter().all(|v| v.is_finite()));
	assert!(south_ocean[15 * w + 10] < -0.35 && south_ocean[30 * w + 10] < south_ocean[15 * w + 10]);
}

#[test]
fn mitchell_netravali_resampler_preserves_constants_and_ramps() {
	let w = 64usize;
	let h = 64usize;
	let constant_grid = vec![123.45_f64; w * h];
	let out = resample_roi_mitchell(&constant_grid, w, h, 8.25, 10.75, 32.0, 25);
	assert_eq!(out.len(), 25 * 25);
	for v in out {
		assert!((v - 123.45).abs() < 1e-9);
	}

	let mut ramp = vec![0.0_f64; w * h];
	for y in 0..h {
		for x in 0..w {
			#[allow(clippy::cast_precision_loss)]
			{
				ramp[y * w + x] = (x as f64) * 2.0 + (y as f64) * 0.5;
			}
		}
	}
	let ramp_out = resample_roi_mitchell(&ramp, w, h, 10.0, 10.0, 20.0, 21);
	assert!(ramp_out[21 * 21 - 1] > ramp_out[0] + 40.0);
}

#[test]
fn flexible_coordinate_parsing_and_filename_sanitization() {
	// Google Maps `lat, lon` copy-paste
	let gm = parse_flexible_lonlat("43.04724, 141.315714").expect("Google Maps lat, lon");
	assert!((gm.lat.as_degrees() - 43.04724).abs() < 1e-6);
	assert!((gm.lon.as_degrees() - 141.315_714).abs() < 1e-6);

	// GeoURI
	let geo = parse_flexible_lonlat("geo:35.681236,139.767125").expect("GeoURI");
	assert!((geo.lat.as_degrees() - 35.681_236).abs() < 1e-6);
	assert!((geo.lon.as_degrees() - 139.767_125).abs() < 1e-6);

	assert_eq!(sanitize_filename_stem("  Tokyo:Bay/Map?.png "), "Tokyo_Bay_Map_");
}

#[tokio::test]
async fn session_controller_commands_and_capture_frames() {
	let session = SessionController::new();
	let vm0 = session.view_model();
	assert_eq!(vm0.params.game, GamePreset::Cs2);
	assert_eq!(vm0.params.cs2_layers, Cs2LayerSelection::Both);
	assert_eq!(vm0.capture_frames.len(), 3);

	let vm1 = session
		.apply(UiCommand::SelectPreset {
			id: String::from("kuji_iwate"),
		})
		.await
		.expect("select kuji preset");
	assert!((vm1.lat - 40.190_524).abs() < 1e-5);
	assert_eq!(vm1.map_name, "Kuji_Iwate");

	let vm2 = session
		.apply(UiCommand::SetGame { game: GamePreset::Cs1 })
		.await
		.expect("switch to cs1");
	assert_eq!(vm2.params.game, GamePreset::Cs1);
	assert!((vm2.params.height_scale_m - 1024.0).abs() < 1e-6);
	assert_eq!(vm2.capture_frames.len(), 3);
}

#[tokio::test]
async fn gui_loopback_http_smoke_test() {
	// Verify the embedded HTTP protocol handler end-to-end over a real loopback socket
	let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind ephemeral loopback");
	let addr = listener.local_addr().expect("local_addr");
	drop(listener);

	let server_task = tokio::spawn(async move {
		cities_heightfield_from_gsi::run_gui_server(cities_heightfield_from_gsi::GuiServerOptions {
			port: addr.port(),
			open_browser: false,
		})
		.await
	});
	tokio::time::sleep(std::time::Duration::from_millis(60)).await;

	// 1. GET /
	let mut s1 = TcpStream::connect(addr).await.expect("connect /");
	s1.write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\n\r\n").await.expect("write /");
	let mut resp1 = String::new();
	s1.read_to_string(&mut resp1).await.expect("read /");
	assert!(resp1.starts_with("HTTP/1.1 200 OK"));
	assert!(resp1.contains("Cities Heightfield from GSI"));

	// 2. GET /api/state
	let mut s2 = TcpStream::connect(addr).await.expect("connect /api/state");
	s2.write_all(b"GET /api/state HTTP/1.1\r\nHost: localhost\r\n\r\n")
		.await
		.expect("write /api/state");
	let mut resp2 = String::new();
	s2.read_to_string(&mut resp2).await.expect("read /api/state");
	assert!(resp2.starts_with("HTTP/1.1 200 OK"));
	assert!(resp2.contains("\"capture_frames\""));

	// 3. POST /api/shutdown
	let mut s3 = TcpStream::connect(addr).await.expect("connect /api/shutdown");
	s3.write_all(b"POST /api/shutdown HTTP/1.1\r\nHost: localhost\r\nContent-Length: 2\r\n\r\n{}")
		.await
		.expect("write /api/shutdown");
	let mut resp3 = String::new();
	s3.read_to_string(&mut resp3).await.expect("read /api/shutdown");
	assert!(resp3.starts_with("HTTP/1.1 200 OK"));

	server_task.await.expect("join server").expect("clean server exit");
}

#[tokio::test]
async fn live_gsi_mvt_water_decoding_and_coastal_heightfield_generation() {
	// 1. Verify live GSI `optimal_bvmap-v1` river decoding over Tokyo Sumida River (`z = 14`)
	let tokyo = LonLat::new(Angle::from_degrees(139.785), Angle::from_degrees(35.685));
	let tile = lonlat_to_tile(tokyo, 14).expect("tokyo tile");
	let pbf = GsiClient::shared()
		.get_optimal_bvmap_pbf(tile)
		.await
		.expect("fetch live optimal_bvmap-v1 pbf");
	let vectors = decode_gsi_water_mvt(&pbf);
	assert!(
		!vectors.is_empty(),
		"Tokyo Sumida River tile should yield WA polygons or RvrCL centerlines"
	);
	let mut mask = vec![0.0_f32; 256 * 256];
	rasterize_tile_water_into_mask(&vectors, &mut mask, 256, 256, 0.0, 0.0, 1.0, 1.5);
	assert!(mask.iter().any(|&v| v > 0.5), "rasterized river mask should have wet pixels");

	// 2. End-to-end generation on Kuji Bay, Iwate (coastline + Kuji River -> exercises DEM composite, rivers, and SmoothShelf)
	let kuji = LonLat::new(Angle::from_degrees(141.775_583), Angle::from_degrees(40.190_524));
	let mut params = GenerateParams::for_game(kuji, GamePreset::Cs1);
	params.seabed_mode = SeabedMode::SmoothShelf;
	let output = generate_heightfields(&params, None, |_| {})
		.await
		.expect("live CS1 heightfield generation for Kuji Bay");

	assert_eq!(output.layers.len(), 1);
	let layer = &output.layers[0];
	assert_eq!(layer.resolution_px, 1081);
	assert_eq!(layer.samples_u16.len(), 1081 * 1081);
	assert_eq!(layer.mesh_129_elev_m.len(), MESH_PREVIEW_GRID * MESH_PREVIEW_GRID);
	assert!(
		layer.min_elevation_m < -5.0,
		"expected ocean depth < -5 m, got {}",
		layer.min_elevation_m
	);
	assert!(
		layer.max_elevation_m > 50.0,
		"expected inland hills > 50 m, got {}",
		layer.max_elevation_m
	);
	assert!(layer.water_ratio > 0.05 && layer.water_ratio < 0.95);

	// Verify encoded 16-bit PNG decodes back to 1081x1081 Luma16 matching `samples_u16`
	let decoded = cities_heightfield_from_gsi::image::load_from_memory(&layer.png_16bit_bytes).expect("decode 16-bit PNG");
	match decoded {
		DynamicImage::ImageLuma16(buf) => {
			assert_eq!(buf.width(), 1081);
			assert_eq!(buf.height(), 1081);
			assert_eq!(buf.as_raw().as_slice(), layer.samples_u16.as_slice());
		}
		other => panic!("expected 16-bit grayscale PNG (ImageLuma16), got {:?}", other.color()),
	}

	// Verify preview PNG decodes to 512x512 RGBA8
	let preview = cities_heightfield_from_gsi::image::load_from_memory(&layer.preview_png_bytes).expect("decode preview PNG");
	assert_eq!(preview.width(), 512);
	assert_eq!(preview.height(), 512);
}
