//! 将 Sekai 真实 `AtlasTerrainSnapshot` 采样导出为 Voxim `VoxelRegion.SekaiAtlas` 兼容的
//! 平面角点对齐瓦片（`.vxatraw` + `export_meta.json`）。
//!
//! 职责边界（正交 / SSOT）：
//! - 本工具只负责调用 Sekai 权威自然管线与球面投影（Snyder 1987 球心投影 `gnomonic_inverse` /
//!   `gnomonic_forward`），将选定锚点周围的真实陆地、海洋、湖泊、河道、植被、气候与岩带采样到
//!   角点对齐的 10 B/采样点 平面缓冲；
//! - `.vxat` `:zstd` 压缩、SHA-256 校验与 `8×8` `.vxatlas` (`VXFT`) 分片容器继续由
//!   `ex_mmo_cluster` 的 `VoxelRegion.SekaiAtlas` 作为唯一事实源打包，本仓库不引入额外压缩依赖。

use std::{
    env, fs,
    path::{Path, PathBuf},
    process::ExitCode,
    time::Instant,
};

use civ_atlas_terrain::TerrainParams;
use rayon::prelude::*;
use sekai::{
    engine::BuildCancellation,
    generators::natural::{AtlasTerrainGenerator, AtlasTerrainRequest},
    world::{
        natural::{
            climatological_annual_total_mm, climatological_monthly_mean, AtlasTerrainSnapshot,
            NaturalQualityProfile, SurfaceWaterKind, EARTH_WATER_REFERENCE_RADIUS_M,
        },
        spatial::{gnomonic_forward, gnomonic_inverse, latitude_longitude_radians, UnitVector3},
    },
};
use serde::Serialize;

/// 无地表水哨兵（与 `VoxelRegion.SekaiAtlas.no_water_q4/0` 对齐）。
const NO_WATER_Q4: i16 = i16::MIN;

const FLAG_RIVER: u8 = 1 << 0;
const FLAG_LAKE: u8 = 1 << 1;
const FLAG_OCEAN: u8 = 1 << 2;
const FLAG_COASTAL_CLIFF: u8 = 1 << 3;
/// 河谷/滨水过渡带掩码（与 `voxim_sekai_synth::FLAG_VALLEY` 对齐）。
const FLAG_VALLEY: u8 = 1 << 5;

const MAT_SANDSTONE: u8 = 9;
const MAT_STONE: u8 = 11;
const MAT_GRANITE: u8 = 12;
const MAT_BASALT: u8 = 13;

/// 国际标准大气湿绝热/对流层平均气温直减率（6.5 °C/km，ISA 1975）。
const ISA_LAPSE_RATE_C_PER_M: f64 = 0.0065;

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("export_vxatlas: {error}");
            ExitCode::FAILURE
        }
    }
}

#[derive(Debug, Clone)]
struct CliArgs {
    out_dir: PathBuf,
    seed: u32,
    quality: NaturalQualityProfile,
    half_tiles: i32,
    tile_size_m: i32,
    grid_step_m: i32,
    sea_level_m: i32,
    horizontal_scale: f64,
    vertical_scale: f64,
    anchor_lat_deg: Option<f64>,
    anchor_lon_deg: Option<f64>,
    atlas_id: Option<String>,
}

impl Default for CliArgs {
    fn default() -> Self {
        Self {
            out_dir: PathBuf::new(),
            seed: 1337,
            quality: NaturalQualityProfile::Standard,
            half_tiles: 8,
            tile_size_m: 1024,
            grid_step_m: 8,
            sea_level_m: 64,
            horizontal_scale: 1.0,
            vertical_scale: 1.0,
            anchor_lat_deg: None,
            anchor_lon_deg: None,
            atlas_id: None,
        }
    }
}

#[derive(Debug, Serialize)]
struct ExportMeta {
    schema: &'static str,
    atlas_id: String,
    source_fingerprint_hex: String,
    seed: u32,
    quality: String,
    anchor_lat_deg: f64,
    anchor_lon_deg: f64,
    horizontal_scale: f64,
    vertical_scale: f64,
    sea_level_m: i32,
    tile_size_m: i32,
    grid_step_m: i32,
    samples_per_side: usize,
    tile_grid: [i32; 4],
    tile_count: usize,
    raw_bytes_per_tile: usize,
    stats: ExportStats,
}

#[derive(Debug, Default, Serialize)]
struct ExportStats {
    total_samples: u64,
    land_samples: u64,
    ocean_samples: u64,
    lake_samples: u64,
    river_samples: u64,
    min_height_m: f64,
    max_height_m: f64,
    generate_ms: u128,
    export_ms: u128,
}

#[derive(Debug, Clone, Copy)]
struct ProjectedRiver {
    ax: f64,
    az: f64,
    bx: f64,
    bz: f64,
    half_width_m: f64,
    valley_half_width_m: f64,
    depth_m: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct RiverSample {
    /// 处于河道水面内时的水深（米）；河谷坡岸上为 `None`。
    channel_depth_m: Option<f64>,
    /// 河谷下切深度（米，河道中心最深，向 `valley_half_width_m` 平滑衰减至 0）。
    valley_carve_m: f64,
    /// 是否落在河谷缓坡过渡带内（用于置 `FLAG_VALLEY`）。
    in_valley: bool,
}

fn run() -> Result<(), String> {
    let args = parse_args(env::args().skip(1))?;
    if args.out_dir.as_os_str().is_empty() {
        return Err("missing required --out <dir>".to_owned());
    }
    if args.tile_size_m <= 0 || args.grid_step_m <= 0 || args.tile_size_m % args.grid_step_m != 0 {
        return Err("tile_size_m must be a positive multiple of grid_step_m".to_owned());
    }
    if args.half_tiles <= 0 {
        return Err("--half-tiles must be positive".to_owned());
    }
    if !args.horizontal_scale.is_finite() || args.horizontal_scale <= 0.0 {
        return Err("--horizontal-scale must be finite and positive".to_owned());
    }
    if !args.vertical_scale.is_finite() || args.vertical_scale <= 0.0 {
        return Err("--vertical-scale must be finite and positive".to_owned());
    }

    let t_gen = Instant::now();
    let mut request = AtlasTerrainRequest {
        author: TerrainParams::default(),
        quality: args.quality,
        ..AtlasTerrainRequest::default()
    };
    request.author.seed = args.seed;
    let artifact = AtlasTerrainGenerator::generate(&request, &BuildCancellation::new())
        .map_err(|e| format!("AtlasTerrainGenerator::generate failed: {e}"))?;
    let generate_ms = t_gen.elapsed().as_millis();
    let snapshot = artifact.snapshot();

    let anchor = resolve_anchor(snapshot, args.anchor_lat_deg, args.anchor_lon_deg)?;
    let (lat_rad, lon_rad) = latitude_longitude_radians(anchor);
    let anchor_lat_deg = lat_rad.to_degrees();
    let anchor_lon_deg = lon_rad.to_degrees();

    let tx_min = -args.half_tiles;
    let tz_min = -args.half_tiles;
    let tx_max = args.half_tiles - 1;
    let tz_max = args.half_tiles - 1;
    let side = (args.tile_size_m / args.grid_step_m) as usize + 1;
    let world_min_m = f64::from(tx_min * args.tile_size_m);
    let world_max_m = f64::from((tx_max + 1) * args.tile_size_m);

    let projected_rivers = project_local_rivers(
        snapshot,
        anchor,
        args.horizontal_scale,
        world_min_m - 256.0,
        world_max_m + 256.0,
        f64::from(args.grid_step_m),
    );

    let tiles_dir = args.out_dir.join("tiles");
    fs::create_dir_all(&tiles_dir)
        .map_err(|e| format!("create_dir_all {}: {e}", tiles_dir.display()))?;

    let t_exp = Instant::now();
    let coords: Vec<(i32, i32)> = (tz_min..=tz_max)
        .flat_map(|tz| (tx_min..=tx_max).map(move |tx| (tx, tz)))
        .collect();

    let tile_stats: Vec<TileStat> = coords
        .par_iter()
        .map(|&(tx, tz)| {
            export_one_tile(
                snapshot,
                anchor,
                &projected_rivers,
                &tiles_dir,
                tx,
                tz,
                side,
                &args,
            )
        })
        .collect::<Result<Vec<_>, String>>()?;

    let export_ms = t_exp.elapsed().as_millis();

    let mut stats = ExportStats {
        min_height_m: f64::INFINITY,
        max_height_m: f64::NEG_INFINITY,
        generate_ms,
        export_ms,
        ..ExportStats::default()
    };
    for st in tile_stats {
        stats.total_samples += st.total_samples;
        stats.land_samples += st.land_samples;
        stats.ocean_samples += st.ocean_samples;
        stats.lake_samples += st.lake_samples;
        stats.river_samples += st.river_samples;
        stats.min_height_m = stats.min_height_m.min(st.min_height_m);
        stats.max_height_m = stats.max_height_m.max(st.max_height_m);
    }

    let fp_hex = encode_hex(snapshot.fingerprint());
    let atlas_id = args
        .atlas_id
        .unwrap_or_else(|| format!("sekai-seed{}-{}", args.seed, &fp_hex[..12]));
    let meta = ExportMeta {
        schema: "voxim-sekai-raw-export-v1",
        atlas_id,
        source_fingerprint_hex: fp_hex,
        seed: args.seed,
        quality: format!("{:?}", args.quality),
        anchor_lat_deg,
        anchor_lon_deg,
        horizontal_scale: args.horizontal_scale,
        vertical_scale: args.vertical_scale,
        sea_level_m: args.sea_level_m,
        tile_size_m: args.tile_size_m,
        grid_step_m: args.grid_step_m,
        samples_per_side: side,
        tile_grid: [tx_min, tz_min, tx_max, tz_max],
        tile_count: coords.len(),
        raw_bytes_per_tile: side * side * 10,
        stats,
    };

    let meta_path = args.out_dir.join("export_meta.json");
    let meta_json = serde_json::to_vec_pretty(&meta).map_err(|e| format!("serialize meta: {e}"))?;
    fs::write(&meta_path, meta_json).map_err(|e| format!("write {}: {e}", meta_path.display()))?;

    println!(
        "export_vxatlas ok: atlas_id={} tiles={} ({}x{} m, step={} m) anchor=({:.3}°, {:.3}°) h_scale={} v_scale={} gen={}ms export={}ms land={} ocean={} lake={} river={} height=[{:.1}, {:.1}]m",
        meta.atlas_id,
        meta.tile_count,
        (tx_max - tx_min + 1) * args.tile_size_m,
        (tz_max - tz_min + 1) * args.tile_size_m,
        args.grid_step_m,
        meta.anchor_lat_deg,
        meta.anchor_lon_deg,
        meta.horizontal_scale,
        meta.vertical_scale,
        meta.stats.generate_ms,
        meta.stats.export_ms,
        meta.stats.land_samples,
        meta.stats.ocean_samples,
        meta.stats.lake_samples,
        meta.stats.river_samples,
        meta.stats.min_height_m,
        meta.stats.max_height_m
    );
    Ok(())
}

#[derive(Debug, Default)]
struct TileStat {
    total_samples: u64,
    land_samples: u64,
    ocean_samples: u64,
    lake_samples: u64,
    river_samples: u64,
    min_height_m: f64,
    max_height_m: f64,
}

#[allow(clippy::too_many_arguments)]
fn export_one_tile(
    snapshot: &AtlasTerrainSnapshot,
    anchor: UnitVector3,
    rivers: &[ProjectedRiver],
    tiles_dir: &Path,
    tx: i32,
    tz: i32,
    side: usize,
    args: &CliArgs,
) -> Result<TileStat, String> {
    let n = side * side;
    let mut dirs = Vec::with_capacity(n);
    let mut coords_m = Vec::with_capacity(n);
    let scale_rad_per_m = args.horizontal_scale / EARTH_WATER_REFERENCE_RADIUS_M;

    for gz in 0..side {
        let wz = f64::from(tz * args.tile_size_m + (gz as i32) * args.grid_step_m);
        for gx in 0..side {
            let wx = f64::from(tx * args.tile_size_m + (gx as i32) * args.grid_step_m);
            let dir = gnomonic_inverse(anchor, [wx * scale_rad_per_m, wz * scale_rad_per_m]);
            dirs.push(dir.components());
            coords_m.push((wx, wz));
        }
    }

    let samples = snapshot
        .sample_surface_batch(&dirs, &|| false)
        .map_err(|e| format!("sample_surface_batch tile ({tx}, {tz}): {e}"))?;

    let cell_fields = snapshot.fields();
    let tectonics = snapshot.tectonics();
    let biomes = snapshot.potential_biomes();
    let climate_fields = snapshot.climate().fields();
    let temp_months = climate_fields.monthly_air_temperature_c().values();
    let precip_months = climate_fields.monthly_precipitation_mm_day().values();

    let mut h_plane = Vec::with_capacity(n * 2);
    let mut w_plane = Vec::with_capacity(n * 2);
    let mut b_plane = Vec::with_capacity(n);
    let mut r_plane = Vec::with_capacity(n);
    let mut f_plane = Vec::with_capacity(n);
    let mut m_plane = Vec::with_capacity(n);
    let mut t_plane = Vec::with_capacity(n);
    let mut fl_plane = Vec::with_capacity(n);

    let mut stat = TileStat {
        min_height_m: f64::INFINITY,
        max_height_m: f64::NEG_INFINITY,
        ..TileStat::default()
    };

    for (idx, sample) in samples.iter().enumerate() {
        let cell = sample.source_cell;
        let (wx, wz) = coords_m[idx];

        let mut bed_m = sample.bed_elevation_m * args.vertical_scale + f64::from(args.sea_level_m);
        let mut water_m = sample
            .water_surface_elevation_m
            .map(|w| w * args.vertical_scale + f64::from(args.sea_level_m));

        let mut flags = match sample.water {
            SurfaceWaterKind::Ocean => FLAG_OCEAN,
            SurfaceWaterKind::Lake => FLAG_LAKE,
            SurfaceWaterKind::DryLand => 0,
        };

        // 河谷与蜿蜒河道叠加：沿真实 Sekai 河段刻出平滑河谷与曲流河槽，岸坡置 FLAG_VALLEY。
        if sample.water == SurfaceWaterKind::DryLand {
            let rv = river_sample_at(rivers, wx, wz);
            if rv.in_valley {
                flags |= FLAG_VALLEY;
                if let Some(ch_depth) = rv.channel_depth_m {
                    let surface_m = bed_m - rv.valley_carve_m;
                    bed_m = surface_m - ch_depth;
                    water_m = Some(surface_m);
                    flags |= FLAG_RIVER;
                } else if rv.valley_carve_m > 0.0 {
                    bed_m -= rv.valley_carve_m;
                }
            }
        }

        let cell_bed_m = f64::from(cell_fields.bed_elevation_m()[cell]);
        let annual_temp_c = f64::from(climatological_monthly_mean(&temp_months[cell]))
            - (sample.bed_elevation_m - cell_bed_m) * ISA_LAPSE_RATE_C_PER_M;
        let annual_precip_mm = climatological_annual_total_mm(&precip_months[cell]);

        let raw_biome = biomes[cell];
        let voxim_biome = map_biome(
            sample.water,
            sample.bed_elevation_m,
            annual_temp_c,
            raw_biome,
        );
        let rock = map_rock_province(
            tectonics.volcanic_influence()[cell],
            tectonics.boundary_strength()[cell],
            tectonics.crust_kind()[cell],
            voxim_biome,
        );
        let moisture = ((annual_precip_mm / 2400.0).clamp(0.0, 1.0) * 255.0).round() as u8;
        let forest = map_forest_density(
            sample.water,
            flags,
            raw_biome,
            annual_precip_mm,
            cell_fields.dry_fraction()[cell],
        );
        let temp_i8 = annual_temp_c.round().clamp(-128.0, 127.0) as i8;

        if sample.water == SurfaceWaterKind::DryLand
            && sample.bed_elevation_m > 18.0
            && cell_fields.ocean_fraction()[cell] > 0.15
        {
            flags |= FLAG_COASTAL_CLIFF;
        }

        let hq = (bed_m * 16.0).round().clamp(-32_767.0, 32_767.0) as i16;
        let wq = match water_m {
            Some(wm) => (wm * 16.0).round().clamp(-32_767.0, 32_767.0) as i16,
            None => NO_WATER_Q4,
        };

        h_plane.extend_from_slice(&hq.to_le_bytes());
        w_plane.extend_from_slice(&wq.to_le_bytes());
        b_plane.push(voxim_biome);
        r_plane.push(rock);
        f_plane.push(forest);
        m_plane.push(moisture);
        t_plane.push(temp_i8 as u8);
        fl_plane.push(flags);

        stat.total_samples += 1;
        match sample.water {
            SurfaceWaterKind::Ocean => stat.ocean_samples += 1,
            SurfaceWaterKind::Lake => stat.lake_samples += 1,
            SurfaceWaterKind::DryLand => stat.land_samples += 1,
        }
        if flags & FLAG_RIVER != 0 {
            stat.river_samples += 1;
        }
        stat.min_height_m = stat.min_height_m.min(bed_m);
        stat.max_height_m = stat.max_height_m.max(bed_m);
    }

    let mut raw = Vec::with_capacity(n * 10);
    raw.extend_from_slice(&h_plane);
    raw.extend_from_slice(&w_plane);
    raw.extend_from_slice(&b_plane);
    raw.extend_from_slice(&r_plane);
    raw.extend_from_slice(&f_plane);
    raw.extend_from_slice(&m_plane);
    raw.extend_from_slice(&t_plane);
    raw.extend_from_slice(&fl_plane);

    let out_path = tiles_dir.join(format!("t_{tx}_{tz}.vxatraw"));
    fs::write(&out_path, &raw).map_err(|e| format!("write {}: {e}", out_path.display()))?;
    Ok(stat)
}

/// 选定球面锚点：显式指定经纬度时按给定值；未指定时自动挑选一个兼具海岸/陆地与中等海拔的温带格元。
fn resolve_anchor(
    snapshot: &AtlasTerrainSnapshot,
    lat_deg: Option<f64>,
    lon_deg: Option<f64>,
) -> Result<UnitVector3, String> {
    if let (Some(lat), Some(lon)) = (lat_deg, lon_deg) {
        let lat_r = lat.to_radians();
        let lon_r = lon.to_radians();
        return UnitVector3::new(
            lat_r.cos() * lon_r.cos(),
            lat_r.cos() * lon_r.sin(),
            lat_r.sin(),
        )
        .map_err(|e| format!("invalid anchor lat/lon: {e}"));
    }

    let surface = snapshot.surface();
    let fields = snapshot.fields();
    let biomes = snapshot.potential_biomes();
    let mut best: Option<(f64, UnitVector3)> = None;

    for (idx, cell) in surface.cells().iter().enumerate() {
        let dry = f64::from(fields.dry_fraction()[idx]);
        let ocean = f64::from(fields.ocean_fraction()[idx]);
        let lake = f64::from(fields.lake_fraction()[idx]);
        let elev = f64::from(fields.exposed_elevation_m()[idx]);
        if dry < 0.30 || elev < 10.0 || elev > 1200.0 {
            continue;
        }
        let dir = cell.centroid;
        let (lat_r, _) = latitude_longitude_radians(dir);
        let temperate_bonus = 1.0 - (lat_r.to_degrees().abs() - 38.0).abs() / 60.0;
        let coast_bonus = if ocean > 0.08 && ocean < 0.65 {
            1.5
        } else if lake > 0.05 {
            1.2
        } else {
            0.3
        };
        let forest_bonus = if matches!(biomes[idx], 1 | 4 | 5) {
            0.8
        } else {
            0.2
        };
        let relief_bonus = (elev / 400.0).min(1.0);
        let score = temperate_bonus + coast_bonus + forest_bonus + relief_bonus;
        if best.is_none_or(|(b_score, _)| score > b_score) {
            best = Some((score, dir));
        }
    }

    best.map(|(_, d)| d).ok_or_else(|| {
        "could not find a suitable land anchor cell on the generated planet".to_owned()
    })
}

fn project_local_rivers(
    snapshot: &AtlasTerrainSnapshot,
    anchor: UnitVector3,
    horizontal_scale: f64,
    min_m: f64,
    max_m: f64,
    grid_step_m: f64,
) -> Vec<ProjectedRiver> {
    let m_per_rad = EARTH_WATER_REFERENCE_RADIUS_M / horizontal_scale;
    let mut out = Vec::new();
    for seg in snapshot.rivers() {
        let Ok(a_dir) = UnitVector3::new(
            seg.endpoints[0][0],
            seg.endpoints[0][1],
            seg.endpoints[0][2],
        ) else {
            continue;
        };
        let Ok(b_dir) = UnitVector3::new(
            seg.endpoints[1][0],
            seg.endpoints[1][1],
            seg.endpoints[1][2],
        ) else {
            continue;
        };
        let (Some(a_en), Some(b_en)) = (
            gnomonic_forward(anchor, a_dir),
            gnomonic_forward(anchor, b_dir),
        ) else {
            continue;
        };
        let ax = a_en[0] * m_per_rad;
        let az = a_en[1] * m_per_rad;
        let bx = b_en[0] * m_per_rad;
        let bz = b_en[1] * m_per_rad;
        let half_width_m = (f64::from(seg.width_m) / horizontal_scale * 0.5)
            .max(grid_step_m * 0.75)
            .min(96.0);
        let valley_half_width_m = (half_width_m * 4.5).max(grid_step_m * 4.0).min(180.0);
        let depth_m = (1.8 + f64::from(seg.strahler_order) * 0.9).min(6.5);
        let seg_len = (bx - ax).hypot(bz - az);
        // 依据 Leopold & Wolman (1960) 河谷曲流几何：按河段尺度给 1.5–2.5 个自然大弯，
        // 振幅取约 0.22 倍波长并用 sin(πt) 包络钉死起止交汇点，保证多河段交汇处零断口。
        let wavelength_m = (seg_len * 0.55)
            .max(half_width_m * 2.0 * 12.0)
            .clamp(420.0, 1400.0);
        let amp_m = (0.22 * wavelength_m).min(0.24 * seg_len);
        let pad = valley_half_width_m + amp_m + 32.0;
        if ax.max(bx) < min_m - pad
            || ax.min(bx) > max_m + pad
            || az.max(bz) < min_m - pad
            || az.min(bz) > max_m + pad
        {
            continue;
        }

        let seed_hash = (u64::from(seg.from_cell) << 32) ^ u64::from(seg.to_cell);
        let sub_pts = meander_polyline((ax, az), (bx, bz), wavelength_m, amp_m, seed_hash);
        for w in sub_pts.windows(2) {
            let (p0, p1) = (w[0], w[1]);
            if p0.0.max(p1.0) < min_m - valley_half_width_m
                || p0.0.min(p1.0) > max_m + valley_half_width_m
                || p0.1.max(p1.1) < min_m - valley_half_width_m
                || p0.1.min(p1.1) > max_m + valley_half_width_m
            {
                continue;
            }
            out.push(ProjectedRiver {
                ax: p0.0,
                az: p0.1,
                bx: p1.0,
                bz: p1.1,
                half_width_m,
                valley_half_width_m,
                depth_m,
            });
        }
    }
    out
}

/// 将直线 Voronoi 河段细分为确定性、端点钉死的自然曲流折线（Leopold & Wolman 1960）。
fn meander_polyline(
    a: (f64, f64),
    b: (f64, f64),
    wavelength_m: f64,
    amp_m: f64,
    seed_hash: u64,
) -> Vec<(f64, f64)> {
    let dx = b.0 - a.0;
    let dz = b.1 - a.1;
    let len = dx.hypot(dz);
    if len < 16.0 || amp_m <= 1.0 {
        return vec![a, b];
    }
    let nx = -dz / len;
    let nz = dx / len;
    let steps = ((len / 56.0).ceil() as usize).clamp(4, 48);
    let cycles = (len / wavelength_m).max(1.0);
    let h1 = seed_hash.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    let h2 = h1.rotate_left(27).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    let phase1 = ((h1 >> 32) as f64 / f64::from(u32::MAX)) * std::f64::consts::TAU;
    let phase2 = ((h2 >> 32) as f64 / f64::from(u32::MAX)) * std::f64::consts::TAU;

    let mut pts = Vec::with_capacity(steps + 1);
    for i in 0..=steps {
        let t = i as f64 / steps as f64;
        let env = (std::f64::consts::PI * t).sin();
        let wave = 0.72 * (std::f64::consts::TAU * cycles * t + phase1).sin()
            + 0.28 * (std::f64::consts::TAU * 2.0 * cycles * t + phase2).sin();
        let off = env * amp_m * wave;
        pts.push((a.0 + dx * t + nx * off, a.1 + dz * t + nz * off));
    }
    pts[0] = a;
    pts[steps] = b;
    pts
}

fn river_sample_at(rivers: &[ProjectedRiver], wx: f64, wz: f64) -> RiverSample {
    let mut best_channel = 0.0_f64;
    let mut best_valley_carve = 0.0_f64;
    let mut in_valley = false;

    for r in rivers {
        let pad = r.valley_half_width_m;
        if wx < r.ax.min(r.bx) - pad
            || wx > r.ax.max(r.bx) + pad
            || wz < r.az.min(r.bz) - pad
            || wz > r.az.max(r.bz) + pad
        {
            continue;
        }
        let dx = r.bx - r.ax;
        let dz = r.bz - r.az;
        let len2 = dx * dx + dz * dz;
        let t = if len2 > 1e-9 {
            (((wx - r.ax) * dx + (wz - r.az) * dz) / len2).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let px = r.ax + dx * t;
        let pz = r.az + dz * t;
        let dist = (wx - px).hypot(wz - pz);
        if dist <= r.valley_half_width_m {
            in_valley = true;
            let u = ((dist - r.half_width_m) / (r.valley_half_width_m - r.half_width_m).max(1.0))
                .clamp(0.0, 1.0);
            let valley_profile = 1.0 - (u * u * (3.0 - 2.0 * u));
            let carve = (r.depth_m * 1.45) * valley_profile;
            best_valley_carve = best_valley_carve.max(carve);

            if dist <= r.half_width_m {
                let ch_profile = 1.0 - (dist / r.half_width_m).powi(2);
                best_channel = best_channel.max((r.depth_m * ch_profile).max(1.0));
            }
        }
    }

    RiverSample {
        channel_depth_m: if best_channel > 0.0 {
            Some(best_channel)
        } else {
            None
        },
        valley_carve_m: best_valley_carve,
        in_valley,
    }
}

/// 将 Sekai Whittaker–Ricklefs 潜在植被枚举映射到 `voxim_sekai_synth` 的 biome id（0..=9）。
fn map_biome(water: SurfaceWaterKind, bed_elevation_m: f64, temp_c: f64, raw_biome: u32) -> u8 {
    if water == SurfaceWaterKind::Ocean {
        return 0;
    }
    if bed_elevation_m <= 3.0 {
        return 1; // 海岸沙滩
    }
    if bed_elevation_m >= 1600.0 || temp_c <= -4.0 {
        return 9; // 高山岩雪带
    }
    match raw_biome {
        0 => 5, // tundra -> snow/tundra
        1 => 4, // boreal_forest -> taiga
        2 => 3, // temperate_grassland_desert -> dry grass/steppe
        3 => 2, // woodland_shrubland -> temperate grass/woodland
        4 => 7, // temperate_seasonal_forest -> broadleaf forest
        5 => 8, // temperate_rain_forest -> mossy rainforest / wetland
        6 => 8, // tropical_rain_forest -> lush forest
        7 => 3, // tropical_seasonal_forest_savanna -> savanna
        8 => 6, // subtropical_desert -> desert sand/sandstone
        _ => 2,
    }
}

fn map_rock_province(volcanic: f32, boundary: f32, crust_kind: u32, biome: u8) -> u8 {
    if volcanic >= 0.35 || crust_kind == 0 {
        MAT_BASALT
    } else if biome == 6 {
        MAT_SANDSTONE
    } else if boundary >= 0.35 {
        MAT_GRANITE
    } else {
        MAT_STONE
    }
}

fn map_forest_density(
    water: SurfaceWaterKind,
    flags: u8,
    raw_biome: u32,
    annual_precip_mm: f64,
    dry_fraction: f32,
) -> u8 {
    if water != SurfaceWaterKind::DryLand || flags & FLAG_RIVER != 0 {
        return 0;
    }
    let base: f64 = match raw_biome {
        0 => 8.0,   // tundra
        1 => 175.0, // boreal_forest
        2 => 20.0,  // temperate_grassland_desert
        3 => 95.0,  // woodland_shrubland
        4 => 200.0, // temperate_seasonal_forest
        5 => 235.0, // temperate_rain_forest
        6 => 240.0, // tropical_rain_forest
        7 => 70.0,  // savanna
        8 => 4.0,   // desert
        _ => 60.0,
    };
    let precip_factor = (annual_precip_mm / 900.0).clamp(0.4, 1.15);
    let land_factor = f64::from(dry_fraction).clamp(0.25, 1.0);
    (base * precip_factor * land_factor)
        .round()
        .clamp(0.0, 255.0) as u8
}

fn encode_hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

fn parse_args(args: impl IntoIterator<Item = String>) -> Result<CliArgs, String> {
    let mut out = CliArgs::default();
    let mut iter = args.into_iter();
    while let Some(flag) = iter.next() {
        let value = iter
            .next()
            .ok_or_else(|| format!("missing value after {flag}"))?;
        match flag.as_str() {
            "--out" => out.out_dir = PathBuf::from(value),
            "--seed" => {
                out.seed = value
                    .parse()
                    .map_err(|_| format!("invalid --seed {value:?}"))?;
            }
            "--quality" => {
                out.quality = match value.to_ascii_lowercase().as_str() {
                    "draft" => NaturalQualityProfile::Draft,
                    "standard" => NaturalQualityProfile::Standard,
                    "high" => NaturalQualityProfile::High,
                    _ => return Err(format!("invalid --quality {value:?}")),
                };
            }
            "--half-tiles" => {
                out.half_tiles = value
                    .parse()
                    .map_err(|_| format!("invalid --half-tiles {value:?}"))?;
            }
            "--tile-size-m" => {
                out.tile_size_m = value
                    .parse()
                    .map_err(|_| format!("invalid --tile-size-m {value:?}"))?;
            }
            "--grid-step-m" => {
                out.grid_step_m = value
                    .parse()
                    .map_err(|_| format!("invalid --grid-step-m {value:?}"))?;
            }
            "--sea-level-m" => {
                out.sea_level_m = value
                    .parse()
                    .map_err(|_| format!("invalid --sea-level-m {value:?}"))?;
            }
            "--horizontal-scale" => {
                out.horizontal_scale = value
                    .parse()
                    .map_err(|_| format!("invalid --horizontal-scale {value:?}"))?;
            }
            "--vertical-scale" => {
                out.vertical_scale = value
                    .parse()
                    .map_err(|_| format!("invalid --vertical-scale {value:?}"))?;
            }
            "--lat" => {
                out.anchor_lat_deg = Some(
                    value
                        .parse()
                        .map_err(|_| format!("invalid --lat {value:?}"))?,
                );
            }
            "--lon" => {
                out.anchor_lon_deg = Some(
                    value
                        .parse()
                        .map_err(|_| format!("invalid --lon {value:?}"))?,
                );
            }
            "--atlas-id" => out.atlas_id = Some(value),
            _ => return Err(format!("unknown flag {flag:?}")),
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn biome_and_rock_mappings_stay_in_voxim_contract() {
        assert_eq!(map_biome(SurfaceWaterKind::Ocean, -100.0, 15.0, 4), 0);
        assert_eq!(map_biome(SurfaceWaterKind::DryLand, 1.5, 18.0, 4), 1);
        assert_eq!(map_biome(SurfaceWaterKind::DryLand, 1800.0, 2.0, 4), 9);
        assert_eq!(map_biome(SurfaceWaterKind::DryLand, 200.0, 12.0, 4), 7);
        assert_eq!(map_biome(SurfaceWaterKind::DryLand, 200.0, 24.0, 8), 6);

        assert_eq!(map_rock_province(0.5, 0.1, 1, 7), MAT_BASALT);
        assert_eq!(map_rock_province(0.0, 0.0, 1, 6), MAT_SANDSTONE);
        assert_eq!(map_rock_province(0.0, 0.5, 1, 7), MAT_GRANITE);
        assert_eq!(map_rock_province(0.0, 0.1, 1, 7), MAT_STONE);
    }

    #[test]
    fn river_profile_peaks_at_centerline_and_vanishes_outside() {
        let r = [ProjectedRiver {
            ax: 0.0,
            az: 0.0,
            bx: 100.0,
            bz: 0.0,
            half_width_m: 10.0,
            valley_half_width_m: 40.0,
            depth_m: 4.0,
        }];
        let center = river_sample_at(&r, 50.0, 0.0);
        assert_eq!(center.channel_depth_m, Some(4.0));
        assert!(center.in_valley);
        let bank = river_sample_at(&r, 50.0, 20.0);
        assert_eq!(bank.channel_depth_m, None);
        assert!(bank.in_valley && bank.valley_carve_m > 0.0);
        let far = river_sample_at(&r, 50.0, 45.0);
        assert_eq!(far.channel_depth_m, None);
        assert!(!far.in_valley && far.valley_carve_m == 0.0);
    }

    #[test]
    fn meander_polyline_pins_endpoints_and_curves_interior() {
        let pts = meander_polyline((0.0, 0.0), (1000.0, 0.0), 300.0, 60.0, 42);
        assert!(pts.len() >= 10);
        assert_eq!(pts[0], (0.0, 0.0));
        assert_eq!(*pts.last().unwrap(), (1000.0, 0.0));
        let max_dev = pts.iter().map(|p| p.1.abs()).fold(0.0_f64, f64::max);
        assert!(max_dev > 15.0 && max_dev <= 60.5);
    }
}
