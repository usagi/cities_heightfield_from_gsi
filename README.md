# Cities Heightfield from GSI

**English** / [日本語](README.ja.md)

[![Crates.io](https://img.shields.io/crates/v/cities_heightfield_from_gsi.svg)](https://crates.io/crates/cities_heightfield_from_gsi)
[![Docs.rs](https://docs.rs/cities_heightfield_from_gsi/badge.svg)](https://docs.rs/cities_heightfield_from_gsi)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

Real-world Japanese terrain heightfield generator (and Rust library) for **[Cities: Skylines](https://store.steampowered.com/app/255710/)** (CS1) and **[Cities: Skylines II](https://store.steampowered.com/app/949230/)** (CS2), powered by JGD2024 multi-resolution elevation, surveyed lake bathymetry, and vector river tiles from [GSI (Geospatial Information Authority of Japan)](https://www.gsi.go.jp/ENGLISH/) and [GSJ (Geological Survey of Japan)](https://www.gsj.jp/en/).

Launch the app to open the built-in **Web GUI Studio** in your browser: frame your map over GSI Hillshade, Color Relief, or Aerial Imagery, synthesize 1 m / 5 m / 10 m DEMs with carved river channels and smooth coastal shelves, inspect the terrain in 2D relief or interactive **3D Terrain + Sea-Level Orbit View**, and export 16-bit PNGs straight into your game's `Heightmaps` folder. A full **CLI** is also included for batch automation.

![Web GUI Studio in English showing Mt. Fuji & Lake Kawaguchi CS2 Worldmap (57.34 km) over GSI Color Relief and 3D Terrain Inspector](image/v2/fuji_kawaguchi_en_3d.png)

---

## Highlights (`v2.0.0`)

### 1. Interactive GSI Map Framing for Both Cities: Skylines I & II

Frame exact in-game capture bounds over live GSI base maps (`GSI Standard`, `GSI Pale`, `Aerial Photo`, `Color Relief`, and `Hillshade`) with place-name search, Google Maps `"lat, lon"` paste, GeoURI / DMS coordinates, and curated regional presets starting at **Mt. Yotei (Ezo-Fuji), Hokkaido**.

| Target Game | Output Layer | Resolution (Format) | Physical Span (Ground Pitch) | Default Height Scale / Sea Level |
| --- | --- | --- | --- | --- |
| **Cities: Skylines (CS1)** | Heightmap | `1081 × 1081` (16-bit PNG) | `17.28 km` (9×9 = 81 tiles, `16.0 m/px`) | `1,024 m` / `40 m` |
| **Cities: Skylines II (CS2)** | Playable Area | `4096 × 4096` (16-bit PNG) | `14.336 km` (`3.5 m/px`, `Z15` DEM composite) | `4,096 m` / `100 m` |
| **Cities: Skylines II (CS2)** | Worldmap Backdrop | `4096 × 4096` (16-bit PNG) | `57.344 km` (`14.0 m/px`, `Z14` DEM composite) | `4,096 m` / `100 m` (shared with Playable) |

![Mt. Yotei & Lake Toya framed on GSI Hillshade map with CS2 Playable (14.34 km) and Worldmap (57.34 km) capture bounds and 3D Terrain preview](image/v2/yotei_cs2_3d.png)

### 2. Builder-Friendly Coastal Shelves, Carved Rivers & Surveyed Lakes

Raw elevation tiles leave ocean pixels blank (`NaN`) and small riverbeds flush with surrounding banks. `v2.0.0` synthesizes map-editor-ready hydrology automatically:

- **JGD2024 Multi-Resolution DEM Composite**: stitches the sharpest available GSI DEM pixel-by-pixel (`DEM1A` 1 m → `DEM5A/5B/5C` 5 m → `DEM10B` 10 m → `DEMGM`) with parent-zoom bilinear fallback.
- **Slope-Adaptive Smooth Coastal Seabed**: uses an exact linear-time 2D Euclidean Distance Transform (EDT) so low-lying sandy beaches slope gently offshore while steep cliffs drop off naturally — or optionally blends real offshore bathymetry from [GSJ Seamless Elevation Tiles](https://tiles.gsj.jp/tiles/elev/tiles.html).
- **Vector River Carving & Lake Bathymetry**: decodes GSI `optimal_bvmap-v1` vector tiles (`WA` water polygons and `RvrCL` surface river centerlines, excluding underground culverts) to carve smooth channels, and applies GSI surveyed lake bathymetry (`lakedepth`).

![Sakurajima & Kagoshima Bay framed on GSI Aerial Photo with CS1 81-tile / 25-tile / Start-tile bounds and 3D translucent sea-level view](image/v2/sakurajima_cs1_3d.png)

![Tokyo Station, Sumida/Arakawa Rivers & Tokyo Bay generated as CS2 Playable (14.34 km) with 1m DEM1A, vector river carving, and 2D relief preview](image/v2/tokyo_bay_cs2_2d.png)

### 3. 2D Relief & 3D Orbit Inspector + 1-Click Game Export

- **Universal 3D Terrain Viewer**: orbit, zoom, and adjust vertical exaggeration with a translucent sea-level plane (built on WebGL 1 with a 2D Canvas fallback so even older GPUs and laptops run smoothly).
- **1-Click Export & Map Editor Guide**: auto-detects your OS `Heightmaps` directory for CS1 and CS2, writes 16-bit PNGs atomically, and displays the exact `Height Scale` and `Sea Level` values to enter in Map Editor.
- **Bilingual UI**: switch between Japanese (`日本語`) and English (`EN`) anytime in the top bar.

---

## Quick Start (Web GUI Studio)

### Prebuilt Binary (Windows)

1. Download and extract the latest release archive from [GitHub Releases](https://github.com/usagi/cities_heightfield_from_gsi/releases).
2. **Double-click `cities_heightfield_from_gsi.exe`** (or run it with no arguments). Your default browser opens the local studio automatically.
3. Click **Quit** in the top-right corner (or press `Ctrl+C` in the console) when finished.

### Install via Cargo / Build from Source

```sh
cargo install cities_heightfield_from_gsi
cities_heightfield_from_gsi
```

Or build from source:

```sh
cargo build --release
./target/release/cities_heightfield_from_gsi
```

---

## Importing into Map Editor

1. Click **Save Directly to Game Heightmaps Folder** in the Web GUI (or place the downloaded 16-bit PNGs into):
   - **Cities: Skylines 1 (Windows)**: `%LOCALAPPDATA%\Colossal Order\Cities_Skylines\Addons\MapEditor\Heightmaps`
   - **Cities: Skylines II (Windows)**: `%USERPROFILE%\AppData\LocalLow\Colossal Order\Cities Skylines II\Heightmaps`
2. Open the in-game Map Editor, enter the **`Height Scale`** (CS2 default: `4096 m`) and **`Sea Level`** (CS1 default: `40 m` / CS2 default: `100 m`) shown in the studio's Export Guide, and import `*.png` (in CS2, import `*_playable.png` via *Import Heightmap* and `*_worldmap.png` via *Import Worldmap*).

---

## Command-Line (CLI) Usage

For batch scripting or headless workflows, pass location and terrain options directly:

```sh
# Cities: Skylines 1 — by Japanese place name
cities_heightfield_from_gsi --place "羊蹄山" --out Mt_Yotei_CS1.png

# Cities: Skylines 1 — by decimal coordinates (v1.x compatible flags)
cities_heightfield_from_gsi --longitude 141.315714 --latitude 43.04724 --out Maruyama_Sapporo_Hokkaido_Japan.png

# Cities: Skylines II — generate both Playable (14.34 km) + Worldmap (57.34 km) directly into CS2's Heightmaps folder
cities_heightfield_from_gsi --game cs2 --place "横浜 みなとみらい" --out Yokohama --install-to-game

# Interactive terminal wizard
cities_heightfield_from_gsi --interactive
```

CLI Reference (`cities_heightfield_from_gsi --help`):

```text
GUI OPTIONS:
        --gui                     Launch the local Web GUI Studio (default when no args are given)
        --port <PORT>             Loopback TCP port to bind (default: 0 = automatic free port)
        --no-open                 Do not automatically open the browser window on startup

LOCATION OPTIONS:
    -x, --longitude <DEG>         Target center longitude in decimal degrees (requires -y / --latitude)
    -y, --latitude <DEG>          Target center latitude in decimal degrees (requires -x / --longitude)
    -c, --coord <COORD>           Flexible coordinate ("42.8267, 140.8114", GeoURI, or DMS)
    -p, --place <QUERY>           Japanese place/landmark search via GSI geocoding (e.g. "羊蹄山")

GAME & TERRAIN OPTIONS:
    -g, --game <cs1|cs2>          Target game preset [default: cs1]
        --cs2-layers <MODE>       CS2 output selection: `both`, `playable`, or `worldmap` [default: both]
    -o, --out <PATH>              Output PNG file path (or directory / stem for CS2 dual output) [default: out.png]
        --install-to-game         Save directly into the detected Cities: Skylines I / II Heightmaps folder
    -b, --sea-level <METERS>      In-game sea level bias (`--altitude_bias`) [default: 40.0 CS1 / 100.0 CS2]
    -n, --altitude_of_no_data <M> Legacy v1.x biased floor height for ocean/no-data pixels
        --height-scale <METERS>   Vertical full-scale range [default: 1024.0 CS1 / 4096.0 CS2]
        --seabed <MODE>           Coastal seabed mode: `smooth`, `gsj`, or `flat` [default: smooth]
        --seabed-depth <METERS>   Maximum ocean depth below 0 m sea level [default: 40.0 CS1 / 80.0 CS2]
        --shelf-width <METERS>    Coastal continental shelf width for `smooth` mode [default: 650.0]
        --river-depth <METERS>    Vector river channel carving depth (`0` disables) [default: 4.0]
        --river-width <METERS>    Half-width in meters for single-line river streams [default: 12.0]
        --no-rivers               Disable vector river channel carving
        --no-lakes                Disable GSI surveyed lake bathymetry integration
```

<details>
<summary>Classic Cities: Skylines 1 Output Gallery (click to expand)</summary>

### Maruyama, Sapporo, Hokkaido, Japan
```sh
cities_heightfield_from_gsi --longitude 141.315714 --latitude 43.04724 --out Maruyama_Sapporo_Hokkaido_Japan.png
```
![Maruyama, Sapporo, Hokkaido, Japan](image/Maruyama_Sapporo_Hokkaido_Japan.png)

### Kuji, Iwate, Japan
```sh
cities_heightfield_from_gsi --longitude 141.775583 --latitude 40.190524 --out Kuji_Iwate_Japan.png
```
![Kuji, Iwate, Japan](image/Kuji_Iwate_Japan.png)

### Rebun, Hokkaido, Japan
```sh
cities_heightfield_from_gsi --latitude 45.30302 --longitude 141.047689 --out Rebun_Hokkaido_Japan.png
```
![Rebun, Hokkaido, Japan](image/Rebun_Hokkaido_Japan.png)

### Mashuuko, Teshikaga, Hokkaido, Japan
```sh
cities_heightfield_from_gsi --latitude 43.580411 --longitude 144.533489 --out Mashuuko_Teshikaga_Hokkaido_Japan.png
```
![Mashuuko, Teshikaga, Hokkaido, Japan](image/Mashuuko_Teshikaga_Hokkaido_Japan.png)

### Mutsu, Aomori, Japan
```sh
cities_heightfield_from_gsi --latitude 41.292746 --longitude 141.183476 --out Mutsu_Aomori_Japan.png
```
![Mutsu, Aomori, Japan](image/Mutsu_Aomori_Japan.png)

### Wakamatsu, Goto, Nagasaki, Japan
```sh
cities_heightfield_from_gsi --latitude 32.89027 --longitude 129.013749 --out Wakamatsu_Goto_Nagasaki_Japan.png
```
![Wakamatsu, Goto, Nagasaki, Japan](image/Wakamatsu_Goto_Nagasaki_Japan.png)

### Ishigaki-shi, Okinawa, Japan
```sh
cities_heightfield_from_gsi --latitude 24.340661 --longitude 124.15558 --out Ishigaki_Okinawa_Japan.png
```
![Ishigaki, Okinawa, Japan](image/Ishigaki_Okinawa_Japan.png)

</details>

---

## License & Data Attribution

- **Software**: [MIT License](LICENSE) — Copyright (c) 2018-2026 USAGI.NETWORK / Usagi Ito
- **Geospatial Source Tiles**: Generated heightfields derive from public GSI and GSJ tiles. When publishing derived maps (e.g. on Steam Workshop or Paradox Mods), please review their attribution terms:
  - **GSI Tiles (国土地理院タイル)**: [GSI Tile Terms of Use](https://maps.gsi.go.jp/help/howtouse.html) / [GSI Content Terms](https://www.gsi.go.jp/LAW/2930-index.html)
  - **GSJ Seamless Elevation Tiles (産総研シームレス標高タイル)**: [GSJ Seamless Elevation Tiles](https://tiles.gsj.jp/tiles/elev/tiles.html)

## Author & Acknowledgements

- **Author**: USAGI.NETWORK / Usagi Ito (`the@usagi.network`) — Made in Sapporo, Hokkaido, Japan
- **Special Thanks**: Ryuichiro Nagahama — bug reports and feature proposals
