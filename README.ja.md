# Cities Heightfield from GSI

[English](README.md) / **日本語**

[![Crates.io](https://img.shields.io/crates/v/cities_heightfield_from_gsi.svg)](https://crates.io/crates/cities_heightfield_from_gsi)
[![Docs.rs](https://docs.rs/cities_heightfield_from_gsi/badge.svg)](https://docs.rs/cities_heightfield_from_gsi)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

日本の実在地形から **[Cities: Skylines](https://store.steampowered.com/app/255710/)**（CS1）および **[Cities: Skylines II](https://store.steampowered.com/app/949230/)**（CS2）向けの 16-bit ハイトマップ（標高 PNG）を生成するツール＆Rust ライブラリです。

起動するとブラウザで **Web GUI スタジオ**が開きます。[国土地理院（地理院タイル）](https://maps.gsi.go.jp/)の陰影起伏図や全国最新写真の上で切り出し範囲を合わせ、測地成果2024（JGD2024）マルチ解像度標高・湖水深・ベクトル河川・なだらかな海底地形を合成し、2D 段彩陰影図と 3D 地形ビューで立体感を確かめてからゲームの `Heightmaps` フォルダーへ直接保存できます。バッチ処理やスクリプト向けの **CLI（コマンドライン）** も同梱しています。

![陰影起伏図で羊蹄山と洞爺湖周辺の切り出し範囲を確認し、CS2 向けハイトマップを 3D 表示した画面](image/v2/yotei_cs2_3d.png)

---

## 何ができるか（v2.0.0）

### 1. 地図上で切り出し枠を見ながら、CS1 / CS2 両対応のハイトマップを作る

中央のインタラクティブ地理院地図（標準地図・淡色地図・全国最新写真・色別標高図・陰影起伏図）に、ゲーム内の実寸に合わせた切り出しフレームが表示されます。

| 対象ゲーム | 出力レイヤ | 解像度（形式） | 実寸範囲（地上解像度） | 既定 Height Scale / Sea Level |
| --- | --- | --- | --- | --- |
| **Cities: Skylines (CS1)** | Heightmap | `1081 × 1081` (16-bit PNG) | `17.28 km` 四方（9×9 = 81 タイル、`16.0 m/px`） | `1,024 m` / `40 m` |
| **Cities: Skylines II (CS2)** | Playable（プレイ領域） | `4096 × 4096` (16-bit PNG) | `14.336 km` 四方（`3.5 m/px`、`Z15` 高精細合成） | `4,096 m` / `100 m` |
| **Cities: Skylines II (CS2)** | Worldmap（外周背景） | `4096 × 4096` (16-bit PNG) | `57.344 km` 四方（`14.0 m/px`、`Z14` 広域合成） | `4,096 m` / `100 m`（Playable と共通） |

- **場所の探し方**: 地名・ランドマーク検索（例: `羊蹄山`、`桜島`、`横浜 みなとみらい`）、Google マップ形式の `"緯度, 経度"` ペースト、GeoURI、度分秒（DMS）、または日本各地の代表プリセットから選べます。地図のクリックでも中心を移動できます。
- **CS2 の 2 枚同時生成**: Playable と Worldmap を同じ `Height Scale`・`Sea Level` で同時出力するため、マップエディタに読み込んだ際にプレイ領域と外周の山並み・海岸線が段差なく繋がります。

### 2. 海辺の砂浜や内陸の河川・湖沼を、街づくりしやすい地形に整える

標高データだけでは海面下が欠損（`0 m` 平坦）になったり、川筋が埋まって水を流しにくくなったりします。`v2.0.0` では次の地形補正を自動で行います。

- **測地成果2024（JGD2024）マルチ解像度 DEM 自動合成**: `DEM1A`（1 m）→ `DEM5A/5B/5C`（5 m）→ `DEM10B`（10 m）→ `DEMGM` をピクセル単位で優先合成し、高ズーム未整備域は親タイルから滑らかに補間します。
- **傾斜適応型のなだらかな海底棚（Smooth Coastal Shelf）**: 厳密な 2 次元ユークリッド距離変換（EDT）により、砂浜や平野に接する海岸では遠浅でなだらかな海底を、断崖に接する海岸では急峻な海底を生成します。[産総研シームレス標高タイル](https://tiles.gsj.jp/tiles/elev/tiles.html)の実測系海底地形（GEBCO + 沿岸水深）に切り替えることもできます。
- **ベクトル河川の自動掘削と湖水深統合**: 国土地理院 `optimal_bvmap-v1` ベクトルタイルから河川・水面ポリゴン（`WA`）と河川中心線（`RvrCL`、暗渠を除く）を読み取って滑らかな河道を彫り込み、主要湖沼には湖水深タイル（`lakedepth`）の実測水深を反映します。

![全国最新写真で桜島と錦江湾の CS1 切り出し枠（81タイル / 25タイル / 初期タイル）を合わせ、半透明の海面つき 3D ビューで確認した画面](image/v2/sakurajima_cs1_3d.png)

![東京丸の内・隅田川・荒川・東京湾を CS2 Playable（14.34 km / 1m DEM + ベクトル河川掘削）で生成し、2D 段彩陰影図で確認した画面](image/v2/tokyo_bay_cs2_2d.png)

### 3. 2D 段彩図と 3D 地形ビューで確かめて、ゲームのフォルダーへ直接保存する

- **2D 段彩 ⇄ 3D 地形ビュー**: 生成直後に段彩陰影プレビューと、ドラッグ回転・ズーム・高さ強調倍率スライダー付きの **3D 地形＋半透明海面ビュー**（WebGL 1 / 2D Canvas フォールバック対応のため旧世代 GPU やノート PC でも軽快に動作）で海岸線や山の立体感を検査できます。
- **ワンクリック導入と設定値案内**: OS ごとの Cities: Skylines I / II `Heightmaps` フォルダーを自動検出し、ワンクリックで保存できます。マップエディタ側に入力すべき `Height Scale` と `Sea Level` の数値も画面右下にそのまま表示されます。
- **日英バイリンガル UI**: 右上の `EN` / `日本語` ボタンで表示言語をいつでも切り替えられます。

![英語 UI に切り替えて富士山・富士五湖・駿河湾の CS2 Worldmap（57.34 km / 900タイル）を生成した画面](image/v2/fuji_kawaguchi_en_3d.png)

---

## インストールと起動（GUI）

### Windows リリースバイナリを使う場合

1. [Releases](https://github.com/usagi/cities_heightfield_from_gsi/releases) から最新の ZIP をダウンロードして展開します。
2. **`cities_heightfield_from_gsi.exe` をダブルクリック**（または引数なしで実行）すると、ローカル Web GUI スタジオが起動し既定のブラウザが自動で開きます。
3. 使い終わったら画面右上の **「終了」** ボタンを押すか、コンソールで `Ctrl+C` を押してください。

### Rust (`cargo`) でインストール・ビルドする場合

```sh
cargo install cities_heightfield_from_gsi
cities_heightfield_from_gsi
```

ソースからビルドする場合:

```sh
cargo build --release
./target/release/cities_heightfield_from_gsi
```

---

## マップエディタへの読み込み手順

1. 本ツールの **「ゲームの Heightmaps フォルダへ直接保存」** を押します（またはダウンロードした 16-bit PNG を下記の `Heightmaps` フォルダーに配置します）。
   - **Cities: Skylines 1 (Windows)**: `%LOCALAPPDATA%\Colossal Order\Cities_Skylines\Addons\MapEditor\Heightmaps`
   - **Cities: Skylines II (Windows)**: `%USERPROFILE%\AppData\LocalLow\Colossal Order\Cities Skylines II\Heightmaps`
2. ゲームの Map Editor を開き、画面右下のガイド欄に表示された **`Height Scale`**（CS2 既定: `4096 m`）と **`Sea Level`**（CS1 既定: `40 m` / CS2 既定: `100 m`）を設定してハイトマップをインポートします（CS2 では `*_playable.png` を Import Heightmap、`*_worldmap.png` を Import Worldmap に指定します）。

---

## コマンドライン（CLI）での使い方

GUI を使わず、コマンドラインからバッチ生成や対話生成を行うこともできます。

```sh
# Cities: Skylines 1 — 地名検索から生成
cities_heightfield_from_gsi --place "羊蹄山" --out Mt_Yotei_CS1.png

# Cities: Skylines 1 — 経緯度を指定して生成（v1.x 互換オプション）
cities_heightfield_from_gsi --longitude 141.315714 --latitude 43.04724 --out Maruyama_Sapporo_Hokkaido_Japan.png

# Cities: Skylines II — Playable (14.34 km) + Worldmap (57.34 km) を生成し、CS2 の Heightmaps フォルダーへ直接保存
cities_heightfield_from_gsi --game cs2 --place "横浜 みなとみらい" --out Yokohama --install-to-game

# ターミナル対話ウィザードを起動
cities_heightfield_from_gsi --interactive
```

主なオプション一覧（`cities_heightfield_from_gsi --help`）:

```text
GUI OPTIONS:
        --gui                     ローカル Web GUI スタジオを起動（引数なし時の既定動作）
        --port <PORT>             バインドするループバック TCP ポート（既定: 0 = 空きポート自動選択）
        --no-open                 起動時にブラウザを自動で開かない

LOCATION OPTIONS:
    -x, --longitude <DEG>         中心経度（度、-y / --latitude と併用）
    -y, --latitude <DEG>          中心緯度（度、-x / --longitude と併用）
    -c, --coord <COORD>           柔軟な座標指定（"42.8267, 140.8114"、GeoURI、度分秒 DMS 等）
    -p, --place <QUERY>           地名・ランドマーク検索（例: "羊蹄山"、"桜島"）

GAME & TERRAIN OPTIONS:
    -g, --game <cs1|cs2>          対象ゲーム [既定: cs1]
        --cs2-layers <MODE>       CS2 出力対象: `both`, `playable`, `worldmap` [既定: both]
    -o, --out <PATH>              出力 PNG パス（CS2 2枚出力時はフォルダーまたはベース名）[既定: out.png]
        --install-to-game         自動検出したゲームの Heightmaps フォルダーへ直接保存
    -b, --sea-level <METERS>      海面バイアス値 (`--altitude_bias`) [既定: CS1 40.0 / CS2 100.0]
    -n, --altitude_of_no_data <M> v1.x 互換のデータなし領域バイアス後標高値(m)
        --height-scale <METERS>   最大高さスケール [既定: CS1 1024.0 / CS2 4096.0]
        --seabed <MODE>           海底生成モード: `smooth`（なだらか大陸棚）, `gsj`（実測系水深）, `flat` [既定: smooth]
        --seabed-depth <METERS>   最大水深(m) [既定: CS1 40.0 / CS2 80.0]
        --shelf-width <METERS>    `smooth` モードの標準大陸棚幅(m) [既定: 650.0]
        --river-depth <METERS>    河川掘削深さ(m)（`0` で無効）[既定: 4.0]
        --river-width <METERS>    単線河川の半幅(m) [既定: 12.0]
        --no-rivers               ベクトル河川掘削を無効化
        --no-lakes                湖水深タイルの統合を無効化
```

<details>
<summary>Cities: Skylines 1 出力ハイトマップ例（クリックで展開）</summary>

### 北海道・札幌・円山
```sh
cities_heightfield_from_gsi --longitude 141.315714 --latitude 43.04724 --out Maruyama_Sapporo_Hokkaido_Japan.png
```
![Maruyama, Sapporo, Hokkaido, Japan](image/Maruyama_Sapporo_Hokkaido_Japan.png)

### 岩手・久慈湾
```sh
cities_heightfield_from_gsi --longitude 141.775583 --latitude 40.190524 --out Kuji_Iwate_Japan.png
```
![Kuji, Iwate, Japan](image/Kuji_Iwate_Japan.png)

### 北海道・礼文島
```sh
cities_heightfield_from_gsi --latitude 45.30302 --longitude 141.047689 --out Rebun_Hokkaido_Japan.png
```
![Rebun, Hokkaido, Japan](image/Rebun_Hokkaido_Japan.png)

### 北海道・弟子屈・摩周湖
```sh
cities_heightfield_from_gsi --latitude 43.580411 --longitude 144.533489 --out Mashuuko_Teshikaga_Hokkaido_Japan.png
```
![Mashuuko, Teshikaga, Hokkaido, Japan](image/Mashuuko_Teshikaga_Hokkaido_Japan.png)

### 青森・むつ
```sh
cities_heightfield_from_gsi --latitude 41.292746 --longitude 141.183476 --out Mutsu_Aomori_Japan.png
```
![Mutsu, Aomori, Japan](image/Mutsu_Aomori_Japan.png)

### 長崎・五島列島・若松島
```sh
cities_heightfield_from_gsi --latitude 32.89027 --longitude 129.013749 --out Wakamatsu_Goto_Nagasaki_Japan.png
```
![Wakamatsu, Goto, Nagasaki, Japan](image/Wakamatsu_Goto_Nagasaki_Japan.png)

### 沖縄・石垣島
```sh
cities_heightfield_from_gsi --latitude 24.340661 --longitude 124.15558 --out Ishigaki_Okinawa_Japan.png
```
![Ishigaki, Okinawa, Japan](image/Ishigaki_Okinawa_Japan.png)

</details>

---

## ライセンスと出典表示

- **ソフトウェア本体**: [MIT License](LICENSE) — Copyright (c) 2018-2026 USAGI.NETWORK / Usagi Ito
- **地図・標高データの出典**: 本ツールが取得するタイルは国土地理院および産総研地質調査総合センターの公開データです。生成したマップを Steam Workshop や Paradox Mods 等で公開・配布される際は、各提供元の利用規約・出典記載方法をご確認ください。
  - **地理院タイル**: [地理院タイルのご利用について](https://maps.gsi.go.jp/help/howtouse.html) / [国土地理院コンテンツ利用規約](https://www.gsi.go.jp/LAW/2930-index.html)
  - **産総研シームレス標高タイル**: [産総研シームレス標高タイル](https://tiles.gsj.jp/tiles/elev/tiles.html)

## 作者・謝辞

- **作者**: USAGI.NETWORK / 伊藤 兎 (`the@usagi.network`) — 北海道札幌産
- **Special Thanks**: 長濱 龍一郎（バグレポートおよび機能提案）
