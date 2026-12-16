//! Command-line and Web GUI entry point for `cities_heightfield_from_gsi`.
//!
//! - Zero arguments (or `--gui`) launches the local Web GUI Studio (`http://127.0.0.1:<port>/`).
//! - `-i` / `--interactive` runs the interactive CUI wizard.
//! - Location flags (`-x` / `-y`, `--coord`, or `--place`) run direct batch generation for CS1 or CS2.

use std::{
	env,
	io::{self, Write},
	path::{Path, PathBuf},
	process,
};

use cities_heightfield_from_gsi::{
	Cs2LayerSelection, Error, GamePreset, GenerateParams, GenerationOutput, GuiServerOptions, OutputLayerKind, SeabedMode,
	detect_heightmaps_dir, generate_heightfields,
	gsi::geocoding::search_address,
	lonlat::{LonLat, dimensions::Angle},
	run_gui_server,
	session::{parse_flexible_lonlat, sanitize_filename_stem, write_output_layers_to_dir},
};
use write_to_file::WriteToFile;

#[derive(Debug)]
enum RunMode {
	Help,
	Version,
	Gui(GuiServerOptions),
	Interactive,
	Batch(Box<BatchOptions>),
}

#[derive(Debug)]
struct BatchOptions {
	longitude: Option<f64>,
	latitude: Option<f64>,
	coord: Option<String>,
	place: Option<String>,
	game: GamePreset,
	cs2_layers: Cs2LayerSelection,
	out: Option<PathBuf>,
	install_to_game: bool,
	sea_level_m: Option<f64>,
	altitude_of_no_data_m: Option<f64>,
	height_scale_m: Option<f64>,
	seabed_mode: SeabedMode,
	seabed_depth_m: Option<f64>,
	shelf_width_m: f64,
	river_depth_m: f64,
	river_half_width_m: f64,
	enable_lake_depth: bool,
}

impl Default for BatchOptions {
	fn default() -> Self {
		Self {
			longitude: None,
			latitude: None,
			coord: None,
			place: None,
			game: GamePreset::Cs1,
			cs2_layers: Cs2LayerSelection::Both,
			out: None,
			install_to_game: false,
			sea_level_m: None,
			altitude_of_no_data_m: None,
			height_scale_m: None,
			seabed_mode: SeabedMode::SmoothShelf,
			seabed_depth_m: None,
			shelf_width_m: 650.0,
			river_depth_m: 4.0,
			river_half_width_m: 12.0,
			enable_lake_depth: true,
		}
	}
}

#[tokio::main]
async fn main() {
	let raw_args: Vec<String> = env::args().skip(1).collect();
	let mode = match parse_cli_args(&raw_args) {
		Ok(m) => m,
		Err(msg) => {
			eprintln!("error: {msg}\nRun `cities_heightfield_from_gsi --help` for usage.");
			process::exit(2);
		}
	};

	let result = match mode {
		RunMode::Help => {
			print_usage();
			Ok(())
		}
		RunMode::Version => {
			println!("cities_heightfield_from_gsi {}", env!("CARGO_PKG_VERSION"));
			Ok(())
		}
		RunMode::Gui(opts) => run_gui_server(opts).await,
		RunMode::Interactive => run_interactive().await,
		RunMode::Batch(opts) => run_batch(*opts).await,
	};

	if let Err(err) = result {
		eprintln!("error: {err}");
		process::exit(1);
	}
}

#[allow(clippy::too_many_lines)]
fn parse_cli_args(args: &[String]) -> Result<RunMode, String> {
	if args.is_empty() {
		return Ok(RunMode::Gui(GuiServerOptions::default()));
	}

	let mut force_gui = false;
	let mut gui_opts = GuiServerOptions::default();
	let mut interactive = false;
	let mut batch = BatchOptions::default();

	let mut idx = 0usize;
	while idx < args.len() {
		let arg = args[idx].as_str();
		match arg {
			"-h" | "--help" => return Ok(RunMode::Help),
			"-v" | "-V" | "--version" => return Ok(RunMode::Version),
			"--gui" => force_gui = true,
			"--no-open" => gui_opts.open_browser = false,
			"--port" => {
				let val = next_val(args, &mut idx, "--port")?;
				gui_opts.port = val.parse::<u16>().map_err(|_| format!("invalid TCP port `{val}`"))?;
			}
			"-i" | "--interactive" => interactive = true,
			"-x" | "--longitude" => {
				let val = next_val(args, &mut idx, arg)?;
				batch.longitude = Some(parse_f64(arg, val)?);
			}
			"-y" | "--latitude" => {
				let val = next_val(args, &mut idx, arg)?;
				batch.latitude = Some(parse_f64(arg, val)?);
			}
			"-c" | "--coord" => {
				batch.coord = Some(next_val(args, &mut idx, arg)?.to_owned());
			}
			"-p" | "--place" => {
				batch.place = Some(next_val(args, &mut idx, arg)?.to_owned());
			}
			"-g" | "--game" => {
				let val = next_val(args, &mut idx, arg)?;
				batch.game = match val.to_ascii_lowercase().as_str() {
					"cs1" | "1" => GamePreset::Cs1,
					"cs2" | "2" => GamePreset::Cs2,
					_ => return Err(format!("unknown `--game` value `{val}` (expected `cs1` or `cs2`)")),
				};
			}
			"--cs2-layers" => {
				let val = next_val(args, &mut idx, arg)?;
				batch.cs2_layers = match val.to_ascii_lowercase().as_str() {
					"both" => Cs2LayerSelection::Both,
					"playable" => Cs2LayerSelection::Playable,
					"worldmap" => Cs2LayerSelection::Worldmap,
					_ => {
						return Err(format!(
							"unknown `--cs2-layers` value `{val}` (expected `both`, `playable`, or `worldmap`)"
						));
					}
				};
			}
			"-o" | "--out" => {
				batch.out = Some(PathBuf::from(next_val(args, &mut idx, arg)?));
			}
			"--install-to-game" => batch.install_to_game = true,
			"-b" | "--altitude_bias" | "--sea-level" => {
				let val = next_val(args, &mut idx, arg)?;
				batch.sea_level_m = Some(parse_f64(arg, val)?);
			}
			"-n" | "--altitude_of_no_data" => {
				let val = next_val(args, &mut idx, arg)?;
				batch.altitude_of_no_data_m = Some(parse_f64(arg, val)?);
			}
			"--height-scale" => {
				let val = next_val(args, &mut idx, arg)?;
				batch.height_scale_m = Some(parse_f64(arg, val)?);
			}
			"--seabed" => {
				let val = next_val(args, &mut idx, arg)?;
				batch.seabed_mode = match val.to_ascii_lowercase().as_str() {
					"smooth" | "smooth_shelf" | "shelf" => SeabedMode::SmoothShelf,
					"gsj" | "gsj_bathymetry" | "bathymetry" => SeabedMode::GsjBathymetry,
					"flat" => SeabedMode::Flat,
					_ => return Err(format!("unknown `--seabed` mode `{val}` (expected `smooth`, `gsj`, or `flat`)")),
				};
			}
			"--seabed-depth" => {
				let val = next_val(args, &mut idx, arg)?;
				batch.seabed_depth_m = Some(parse_f64(arg, val)?);
			}
			"--shelf-width" => {
				let val = next_val(args, &mut idx, arg)?;
				batch.shelf_width_m = parse_f64(arg, val)?;
			}
			"--river-depth" => {
				let val = next_val(args, &mut idx, arg)?;
				batch.river_depth_m = parse_f64(arg, val)?;
			}
			"--river-width" => {
				let val = next_val(args, &mut idx, arg)?;
				batch.river_half_width_m = parse_f64(arg, val)?;
			}
			"--no-rivers" => batch.river_depth_m = 0.0,
			"--no-lakes" => batch.enable_lake_depth = false,
			unknown => return Err(format!("unrecognized option `{unknown}`")),
		}
		idx += 1;
	}

	if (force_gui
		|| (!interactive && batch.longitude.is_none() && batch.latitude.is_none() && batch.coord.is_none() && batch.place.is_none()))
		&& (force_gui || gui_opts.port != 0 || !gui_opts.open_browser)
	{
		return Ok(RunMode::Gui(gui_opts));
	}

	if interactive {
		return Ok(RunMode::Interactive);
	}

	if batch.longitude.is_some() ^ batch.latitude.is_some() {
		return Err(String::from(
			"both `--longitude` (`-x`) and `--latitude` (`-y`) must be provided together",
		));
	}
	if batch.longitude.is_none() && batch.coord.is_none() && batch.place.is_none() {
		return Err(String::from(
			"specify a target location via `--longitude` & `--latitude`, `--coord`, or `--place` (or omit arguments for Web GUI)",
		));
	}

	Ok(RunMode::Batch(Box::new(batch)))
}

fn next_val<'a>(args: &'a [String], idx: &mut usize, flag: &str) -> Result<&'a str, String> {
	*idx += 1;
	args.get(*idx)
		.map(String::as_str)
		.ok_or_else(|| format!("missing value after `{flag}`"))
}

fn parse_f64(flag: &str, raw: &str) -> Result<f64, String> {
	let v = raw.parse::<f64>().map_err(|_| format!("invalid number `{raw}` for `{flag}`"))?;
	if !v.is_finite() {
		return Err(format!("non-finite number `{raw}` for `{flag}`"));
	}
	Ok(v)
}

async fn run_interactive() -> Result<(), Error> {
	println!(
		"<< Cities Heightfield from GSI — Interactive Mode v{} >>",
		env!("CARGO_PKG_VERSION")
	);
	println!("  (Press Ctrl+C at any prompt to exit.)\n");

	let game_input = prompt_line("Target game (`cs1` or `cs2`) [cs1]: ")?;
	let game = if game_input.eq_ignore_ascii_case("cs2") || game_input == "2" {
		GamePreset::Cs2
	} else {
		GamePreset::Cs1
	};

	let loc_raw = prompt_line("Location (place name e.g. `羊蹄山`, `lat, lon`, or DMS) [42.8267, 140.8114]: ")?;
	let loc_query = if loc_raw.is_empty() {
		"42.8267, 140.8114"
	} else {
		loc_raw.as_str()
	};
	let (center, label) = resolve_query_or_coord(loc_query).await?;
	println!(
		"  -> Selected: {label} (lat {:.6}, lon {:.6})",
		center.lat.as_degrees(),
		center.lon.as_degrees()
	);

	let default_sea = game.default_sea_level_m();
	let sea_str = prompt_line(&format!("Sea level bias in meters [{default_sea}]: "))?;
	let sea_level_m = if sea_str.is_empty() {
		default_sea
	} else {
		sea_str
			.parse::<f64>()
			.map_err(|_| Error::InvalidConfig(format!("invalid sea level `{sea_str}`")))?
	};

	let seabed_str = prompt_line("Seabed mode (`smooth`, `gsj`, or `flat`) [smooth]: ")?;
	let seabed_mode = match seabed_str.to_ascii_lowercase().as_str() {
		"" | "smooth" => SeabedMode::SmoothShelf,
		"gsj" => SeabedMode::GsjBathymetry,
		"flat" => SeabedMode::Flat,
		other => return Err(Error::InvalidConfig(format!("unknown seabed mode `{other}`"))),
	};

	let river_str = prompt_line("River carving depth in meters (`0` to disable) [4.0]: ")?;
	let river_depth_m = if river_str.is_empty() {
		4.0
	} else {
		river_str
			.parse::<f64>()
			.map_err(|_| Error::InvalidConfig(format!("invalid river depth `{river_str}`")))?
	};

	let out_str = prompt_line("Output PNG path (or `game` to save into Cities: Skylines Heightmaps folder) [out.png]: ")?;

	let mut params = GenerateParams::for_game(center, game);
	params.sea_level_m = sea_level_m;
	params.seabed_mode = seabed_mode;
	params.river_depth_m = river_depth_m;

	let install_to_game = out_str.eq_ignore_ascii_case("game");
	let out_path = if install_to_game {
		None
	} else if out_str.is_empty() {
		Some(PathBuf::from("out.png"))
	} else {
		Some(PathBuf::from(out_str))
	};

	execute_and_save(&params, &label, out_path.as_deref(), install_to_game).await
}

async fn run_batch(opts: BatchOptions) -> Result<(), Error> {
	let (center, label) = if let (Some(lon), Some(lat)) = (opts.longitude, opts.latitude) {
		(
			LonLat::new(Angle::from_degrees(lon), Angle::from_degrees(lat)),
			format!("{lat:.5}_{lon:.5}"),
		)
	} else if let Some(ref coord_str) = opts.coord {
		let ll = parse_flexible_lonlat(coord_str)?;
		(ll, format!("{:.5}_{:.5}", ll.lat.as_degrees(), ll.lon.as_degrees()))
	} else if let Some(ref query) = opts.place {
		resolve_query_or_coord(query).await?
	} else {
		return Err(Error::InvalidConfig(String::from("no target location specified")));
	};

	let mut params = GenerateParams::for_game(center, opts.game);
	params.cs2_layers = opts.cs2_layers;
	if let Some(scale) = opts.height_scale_m {
		params.height_scale_m = scale;
	}
	if let Some(sea) = opts.sea_level_m {
		params.sea_level_m = sea;
	}
	params.seabed_mode = opts.seabed_mode;
	if let Some(depth) = opts.seabed_depth_m {
		params.seabed_depth_m = depth;
	} else if let Some(no_data_biased) = opts.altitude_of_no_data_m {
		params.seabed_depth_m = (params.sea_level_m - no_data_biased).max(0.0);
	}
	params.shelf_width_m = opts.shelf_width_m;
	params.river_depth_m = opts.river_depth_m;
	params.river_half_width_m = opts.river_half_width_m;
	params.enable_lake_depth = opts.enable_lake_depth;

	execute_and_save(&params, &label, opts.out.as_deref(), opts.install_to_game).await
}

async fn resolve_query_or_coord(input: &str) -> Result<(LonLat, String), Error> {
	if let Ok(ll) = parse_flexible_lonlat(input) {
		let label = format!("{:.5}_{:.5}", ll.lat.as_degrees(), ll.lon.as_degrees());
		return Ok((ll, label));
	}
	let results = search_address(input).await?;
	let Some(first) = results.into_iter().next() else {
		return Err(Error::PlaceNotFound(input.to_owned()));
	};
	Ok((first.location, first.title))
}

async fn execute_and_save(params: &GenerateParams, label: &str, out_path: Option<&Path>, install_to_game: bool) -> Result<(), Error> {
	println!("<< Cities Heightfield from GSI v{} >>", env!("CARGO_PKG_VERSION"));
	println!(
		"  : Target   : {} (lat {:.6}, lon {:.6})",
		label,
		params.center.lat.as_degrees(),
		params.center.lon.as_degrees()
	);
	println!(
		"  : Edition  : {:?} | Sea Level: {:.1} m | Height Scale: {:.1} m | Seabed: {:?} (-{:.1} m) | River Carve: {:.1} m",
		params.game, params.sea_level_m, params.height_scale_m, params.seabed_mode, params.seabed_depth_m, params.river_depth_m
	);

	let output = generate_heightfields(params, None, |upd| {
		println!("  : [{:>5.1}%] {}", upd.fraction * 100.0, upd.message);
	})
	.await?;

	let written_paths = save_cli_outputs(&output, label, out_path, install_to_game)?;

	println!("\n[ Export Complete ]");
	for (layer, path) in output.layers.iter().zip(written_paths.iter()) {
		let kind_name = match layer.kind {
			OutputLayerKind::Cs1Heightmap => "CS1 Heightmap",
			OutputLayerKind::Cs2Playable => "CS2 Playable",
			OutputLayerKind::Cs2Worldmap => "CS2 Worldmap",
		};
		println!(
			"  : {kind_name:<13} -> {} ({}x{} 16-bit PNG, {:.2} km, elev {:.1}..{:.1} m)",
			path.display(),
			layer.resolution_px,
			layer.resolution_px,
			layer.physical_span_m / 1000.0,
			layer.min_elevation_m,
			layer.max_elevation_m,
		);
	}
	println!("\n[ Map Editor Import Settings ]");
	println!("  : Height Scale : {:.1} m", params.height_scale_m);
	println!("  : Sea Level    : {:.1} m", params.sea_level_m);
	Ok(())
}

fn save_cli_outputs(output: &GenerationOutput, label: &str, out_path: Option<&Path>, install_to_game: bool) -> Result<Vec<PathBuf>, Error> {
	let fallback_stem = {
		let s = sanitize_filename_stem(label);
		if s.is_empty() { String::from("out") } else { s }
	};

	if install_to_game {
		let dir = detect_heightmaps_dir(output.params.game).ok_or_else(|| {
			Error::InvalidConfig(String::from(
				"could not auto-detect the game Heightmaps directory; pass `--out <PATH>` explicitly",
			))
		})?;
		let stem = out_path
			.and_then(|p| p.file_stem())
			.and_then(|s| s.to_str())
			.map_or(fallback_stem, sanitize_filename_stem);
		return write_output_layers_to_dir(output, &dir, &stem);
	}

	let target = out_path.unwrap_or_else(|| Path::new("out.png"));
	if output.layers.len() == 1 {
		let final_path = if target.is_dir() {
			target.join(format!("{fallback_stem}.png"))
		} else {
			target.to_path_buf()
		};
		output.layers[0].png_16bit_bytes.write_to_file_atomic(&final_path)?;
		Ok(vec![final_path])
	} else if target.extension().is_some() {
		let dir = target
			.parent()
			.filter(|p| !p.as_os_str().is_empty())
			.unwrap_or_else(|| Path::new("."));
		let stem = target
			.file_stem()
			.and_then(|s| s.to_str())
			.map_or(fallback_stem, sanitize_filename_stem);
		write_output_layers_to_dir(output, dir, &stem)
	} else {
		write_output_layers_to_dir(output, target, &fallback_stem)
	}
}

fn prompt_line(prompt: &str) -> Result<String, Error> {
	print!("{prompt}");
	io::stdout().flush()?;
	let mut buf = String::new();
	io::stdin().read_line(&mut buf)?;
	Ok(buf.trim().to_owned())
}

fn print_usage() {
	println!(
		"\
Cities Heightfield from GSI v{ver}
Heightfield generator for Cities: Skylines I & II from JGD2024 GSI/GSJ elevation, lake, and river tiles.

USAGE:
    cities_heightfield_from_gsi                   Launch local Web GUI Studio in your browser
    cities_heightfield_from_gsi --gui [OPTIONS]   Launch local Web GUI Studio with server options
    cities_heightfield_from_gsi -i                Launch interactive terminal wizard
    cities_heightfield_from_gsi [OPTIONS]         Direct batch CLI generation

GUI OPTIONS:
        --gui                     Launch the local Web GUI Studio (default when no args are given)
        --port <PORT>             Loopback TCP port to bind (default: 0 = automatic free port)
        --no-open                 Do not automatically open the browser window on startup

LOCATION OPTIONS (choose one for batch CLI):
    -x, --longitude <DEG>         Target center longitude in decimal degrees (requires -y / --latitude)
    -y, --latitude <DEG>          Target center latitude in decimal degrees (requires -x / --longitude)
    -c, --coord <COORD>           Flexible coordinate (`\"43.04724, 141.315714\"`, GeoURI, or DMS)
    -p, --place <QUERY>           Japanese place/landmark search via GSI geocoding (e.g. `\"札幌 円山\"`)

GAME & TERRAIN OPTIONS:
    -g, --game <cs1|cs2>          Target game preset [default: cs1]
                                    cs1: 1081x1081 16-bit PNG (17.28 km, 1024 m scale)
                                    cs2: 4096x4096 16-bit PNGs (14.34 km Playable + 57.34 km Worldmap)
        --cs2-layers <MODE>       CS2 output selection: `both`, `playable`, or `worldmap` [default: both]
    -o, --out <PATH>              Output PNG file path (or directory / stem for CS2 dual output) [default: out.png]
        --install-to-game         Save directly into the detected Cities: Skylines I / II Heightmaps folder
    -b, --sea-level <METERS>      In-game sea level bias (`--altitude_bias`) [default: 40.0 CS1 / 100.0 CS2]
    -n, --altitude_of_no_data <M> Legacy v1.x biased floor height for ocean/no-data pixels
        --height-scale <METERS>   Vertical full-scale range [default: 1024.0 CS1 / 4096.0 CS2]
        --seabed <MODE>           Coastal seabed mode: `smooth` (EDT shelf), `gsj` (GEBCO), or `flat` [default: smooth]
        --seabed-depth <METERS>   Maximum ocean depth below 0 m sea level [default: 40.0 CS1 / 80.0 CS2]
        --shelf-width <METERS>    Coastal continental shelf width for `smooth` mode [default: 650.0]
        --river-depth <METERS>    Vector river channel carving depth (`0` disables) [default: 4.0]
        --river-width <METERS>    Half-width in meters for single-line river streams [default: 12.0]
        --no-rivers               Disable vector river channel carving
        --no-lakes                Disable GSI surveyed lake bathymetry integration

GENERAL OPTIONS:
    -i, --interactive             Run interactive terminal prompt mode
    -h, --help                    Print this help message
    -v, --version                 Print version information",
		ver = env!("CARGO_PKG_VERSION")
	);
}
