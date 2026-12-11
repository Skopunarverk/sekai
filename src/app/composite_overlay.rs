//! Pure presentation compositor for multi-selected semi-transparent data
//! overlays and Voronoi-edge isolines.
//!
//! Emits four RGBA slots per Voronoi cell (`COMPOSITE_SLOTS_PER_CELL = 4`):
//! - `[cell * 4 + 0]` = fine-LOD dry land (land-only + global layers)
//! - `[cell * 4 + 1]` = fine-LOD ocean (ocean-only + global layers)
//! - `[cell * 4 + 2]` = fine-LOD inland lake (global layers + air-temp lake ice)
//! - `[cell * 4 + 3]` = coarse fallback cell (resolved from the cell's coarse water class)
//!
//! This keeps coastal peninsulas, islands, bays, and inland lakes aligned with
//! the amplified LOD shoreline with zero cross-coastline or lake-vs-ocean bleed.

use crate::app::PublishedSphericalPresentation;
use crate::view::{
    built_in_palette, category_color, sample_palette, terrain_water_color, CompositeOverlayLayer,
    PaletteId, ARIDITY_INDEX_DISPLAY_MAX, BASE_MAP_LAKE_LINEAR, BASE_MAP_LAND_LINEAR,
    BASE_MAP_OCEAN_LINEAR, BUDYKO_RUNOFF_DISPLAY_MAX_MM_YR, EADY_STORM_DISPLAY_MAX_PER_DAY,
    ELEVATION_CONTOUR_LEVELS_M, ELEVATION_CONTOUR_LINEAR, ELEVATION_CONTOUR_WIDTH_PX,
    FROST_ISOLINE_LINEAR, FROST_ISOLINE_WIDTH_PX, HYPSOMETRIC_DISPLAY_RADIUS_M,
    MONSOON_REVERSAL_DISPLAY_MAX_M_S, POLITY_ATLAS_PALETTE, POLITY_TRIBAL_FRONTIER_TINT_LINEAR,
    PRECIPITATION_DISPLAY_MAX_MM_YR, PRESSURE_HEIGHT_DISPLAY_RADIUS_M,
    SSH_ANOMALY_DISPLAY_RADIUS_M, SST_ANOMALY_DISPLAY_RADIUS_C, TEMPERATURE_DISPLAY_MAX_C,
    TEMPERATURE_DISPLAY_MIN_C, TERRAIN_SLOPE_DISPLAY_MAX_DEG, WATER_BALANCE_DISPLAY_RADIUS_MM_YR,
};
use crate::world::natural::{
    circulation_annual_orographic_precipitation_mm_field_id,
    circulation_annual_precipitation_mm_field_id, circulation_aridity_index_field_id,
    circulation_budyko_runoff_mm_field_id, circulation_eady_storm_activity_per_day_field_id,
    circulation_july_pressure_height_m_field_id, circulation_koppen_climate_field_id,
    circulation_mean_air_temperature_c_field_id, circulation_mean_relative_humidity_pct_field_id,
    circulation_monsoon_reversal_m_s_field_id, circulation_sea_surface_height_anomaly_m_field_id,
    circulation_sst_zonal_anomaly_c_field_id, circulation_water_balance_mm_field_id,
    classify_koppen_peel_2007, climatological_annual_total_mm, potential_biome_field_id,
    saturation_specific_humidity_kg_kg, surface_elevation_m_field_id,
    surface_terrain_slope_deg_field_id, surface_water_kind_field_id, SurfaceWaterKind,
    CLIMATE_MONTH_COUNT,
};
use crate::world::spatial::SphericalSurfaceSnapshot;

/// Per-cell RGBA slot stride in `composite_colors` (`[DryLand, Ocean, Lake, Coarse]`).
pub(crate) const COMPOSITE_SLOTS_PER_CELL: usize = 4;

/// Sea-ice freezing point of standard seawater (°C) for seasonal ice cover mask.
pub(crate) const SEA_ICE_FREEZING_C: f32 = -1.8;
const SNOW_COVER_RGB: [f32; 3] = [0.82, 0.85, 0.87];
const SEA_ICE_RGB: [f32; 3] = [0.72, 0.80, 0.86];

/// Porter-Duff source-over accumulation in premultiplied linear RGBA.
#[inline]
fn composite_over(acc: &mut [f32; 4], rgb: [f32; 3], alpha: f32) {
    let a = alpha.clamp(0.0, 1.0);
    if a <= 1e-5 {
        return;
    }
    let inv = 1.0 - a;
    acc[0] = rgb[0] * a + acc[0] * inv;
    acc[1] = rgb[1] * a + acc[1] * inv;
    acc[2] = rgb[2] * a + acc[2] * inv;
    acc[3] = a + acc[3] * inv;
}

/// Applies one global atmospheric overlay color to DryLand, Ocean, and Lake slots.
#[inline]
fn composite_over_all_surfaces(accum: &mut [[f32; 4]], cell: usize, rgb: [f32; 3], alpha: f32) {
    let base = cell * COMPOSITE_SLOTS_PER_CELL;
    composite_over(&mut accum[base], rgb, alpha);
    composite_over(&mut accum[base + 1], rgb, alpha);
    composite_over(&mut accum[base + 2], rgb, alpha);
}

/// Parameters controlling the mineral thematic overlay (neutral relief backdrop + optional
/// metallogenic province / single-species potential heatmap).
pub(crate) struct MineralOverlayRequest<'a> {
    pub(crate) mute_backdrop: bool,
    pub(crate) show_heatmap: bool,
    pub(crate) layer: &'a crate::world::natural::MineralLayerSnapshot,
    pub(crate) focused_species_id: Option<&'a str>,
    pub(crate) category_filter: Option<crate::world::natural::MineralCategory>,
}

/// Builds the 4-slot per-cell linear RGBA composite buffer (`4 * cell_count`):
/// - `[cell * 4 + 0]` = fine-LOD dry-land composite (land + global layers)
/// - `[cell * 4 + 1]` = fine-LOD ocean composite (ocean + global layers)
/// - `[cell * 4 + 2]` = fine-LOD lake composite (global layers + air-temp lake ice)
/// - `[cell * 4 + 3]` = coarse fallback cell composite (selected by coarse water class)
///
/// Returns `None` when no clean base map, translucent layer, or mineral overlay is active.
pub(crate) fn build_composite_overlay_rgba(
    presentation: &PublishedSphericalPresentation,
    clean_base_map: bool,
    active_layers: &[CompositeOverlayLayer],
    layer_opacity: f32,
    selected_month: Option<usize>,
    mineral_overlay: Option<MineralOverlayRequest<'_>>,
) -> Option<Vec<[f32; 4]>> {
    let has_mineral = mineral_overlay
        .as_ref()
        .is_some_and(|m| m.mute_backdrop || m.show_heatmap);
    if !clean_base_map && active_layers.is_empty() && !has_mineral {
        return None;
    }
    let surface = presentation.document().surface_for_ui();
    let n = surface.cells().len();
    let Ok(catalog) = presentation.document().catalog_for_ui() else {
        return None;
    };
    let climate = presentation.document().climate_snapshot();

    let water_kinds = catalog
        .get(&surface_water_kind_field_id())
        .and_then(|e| e.view())
        .and_then(|v| v.category_values());
    let elevation = catalog
        .get(&surface_elevation_m_field_id())
        .and_then(|e| e.view())
        .and_then(|v| v.scalar_values());
    let coarse_water: Vec<SurfaceWaterKind> = (0..n)
        .map(|i| {
            if let Some(wk) = water_kinds {
                match wk[i] {
                    v if v == SurfaceWaterKind::Ocean as u32 => SurfaceWaterKind::Ocean,
                    v if v == SurfaceWaterKind::Lake as u32 => SurfaceWaterKind::Lake,
                    _ => SurfaceWaterKind::DryLand,
                }
            } else if let Some(el) = elevation {
                if el[i] < 0.0 {
                    SurfaceWaterKind::Ocean
                } else {
                    SurfaceWaterKind::DryLand
                }
            } else {
                SurfaceWaterKind::DryLand
            }
        })
        .collect();
    let is_ocean: Vec<bool> = coarse_water
        .iter()
        .map(|&w| w == SurfaceWaterKind::Ocean)
        .collect();

    let month_idx = selected_month.map(|m| m.min(CLIMATE_MONTH_COUNT - 1));
    let monthly_sst_anomalies = if active_layers.contains(&CompositeOverlayLayer::SstAnomaly) {
        if let (Some(m), Some(clim)) = (month_idx, climate) {
            Some(monthly_sst_zonal_anomalies(surface, clim, &is_ocean, m))
        } else {
            None
        }
    } else {
        None
    };

    // 4-slot premultiplied accumulator: [DryLand, Ocean, Lake, CoarseFallback].
    let mut accum = vec![[0.0_f32; 4]; n * COMPOSITE_SLOTS_PER_CELL];
    if clean_base_map {
        for i in 0..n {
            let base = i * COMPOSITE_SLOTS_PER_CELL;
            accum[base] = [
                BASE_MAP_LAND_LINEAR[0],
                BASE_MAP_LAND_LINEAR[1],
                BASE_MAP_LAND_LINEAR[2],
                1.0,
            ];
            accum[base + 1] = [
                BASE_MAP_OCEAN_LINEAR[0],
                BASE_MAP_OCEAN_LINEAR[1],
                BASE_MAP_OCEAN_LINEAR[2],
                1.0,
            ];
            accum[base + 2] = [
                BASE_MAP_LAKE_LINEAR[0],
                BASE_MAP_LAKE_LINEAR[1],
                BASE_MAP_LAKE_LINEAR[2],
                1.0,
            ];
        }
    }
    let opacity = layer_opacity.clamp(0.10, 0.95);

    let scalar_slice = |id| {
        catalog
            .get(&id)
            .and_then(|e| e.view())
            .and_then(|v| v.scalar_values())
    };
    let category_slice = |id| {
        catalog
            .get(&id)
            .and_then(|e| e.view())
            .and_then(|v| v.category_values())
    };

    let normalize = |v: f32, lo: f32, hi: f32| -> f32 {
        if hi <= lo || !v.is_finite() {
            0.5
        } else {
            ((v - lo) / (hi - lo)).clamp(0.0, 1.0)
        }
    };

    for &layer in active_layers {
        match layer {
            CompositeOverlayLayer::Heightmap => {
                if let Some(vals) = elevation {
                    let radius = f64::from(HYPSOMETRIC_DISPLAY_RADIUS_M);
                    for (i, &val) in vals.iter().enumerate().take(n) {
                        let base = i * COMPOSITE_SLOTS_PER_CELL;
                        let land = terrain_water_color(val, 0.0, radius, SurfaceWaterKind::DryLand)
                            .components();
                        let ocean = terrain_water_color(val, 0.0, radius, SurfaceWaterKind::Ocean)
                            .components();
                        let lake = terrain_water_color(val, 0.0, radius, SurfaceWaterKind::Lake)
                            .components();
                        composite_over(&mut accum[base], [land[0], land[1], land[2]], opacity);
                        composite_over(
                            &mut accum[base + 1],
                            [ocean[0], ocean[1], ocean[2]],
                            opacity,
                        );
                        composite_over(&mut accum[base + 2], [lake[0], lake[1], lake[2]], opacity);
                    }
                }
            }
            CompositeOverlayLayer::Temperature => {
                let pal = built_in_palette(PaletteId::Temperature);
                if let (Some(m), Some(clim)) = (month_idx, climate) {
                    let temps = clim.fields().monthly_air_temperature_c().values();
                    for (i, row) in temps.iter().enumerate().take(n) {
                        let c = sample_palette(
                            pal,
                            normalize(row[m], TEMPERATURE_DISPLAY_MIN_C, TEMPERATURE_DISPLAY_MAX_C),
                        )
                        .components();
                        composite_over_all_surfaces(&mut accum, i, [c[0], c[1], c[2]], opacity);
                    }
                } else if let Some(vals) =
                    scalar_slice(circulation_mean_air_temperature_c_field_id())
                {
                    for (i, &val) in vals.iter().enumerate().take(n) {
                        let c = sample_palette(
                            pal,
                            normalize(val, TEMPERATURE_DISPLAY_MIN_C, TEMPERATURE_DISPLAY_MAX_C),
                        )
                        .components();
                        composite_over_all_surfaces(&mut accum, i, [c[0], c[1], c[2]], opacity);
                    }
                }
            }
            CompositeOverlayLayer::Precipitation => {
                let pal = built_in_palette(PaletteId::Precipitation);
                if let (Some(m), Some(clim)) = (month_idx, climate) {
                    let precip = clim.fields().monthly_precipitation_mm_day().values();
                    for (i, row) in precip.iter().enumerate().take(n) {
                        let annual_rate =
                            (climatological_annual_total_mm(&[row[m]; CLIMATE_MONTH_COUNT]) as f32)
                                .max(0.0);
                        let c = sample_palette(
                            pal,
                            normalize(annual_rate, 0.0, PRECIPITATION_DISPLAY_MAX_MM_YR),
                        )
                        .components();
                        composite_over_all_surfaces(&mut accum, i, [c[0], c[1], c[2]], opacity);
                    }
                } else if let Some(vals) =
                    scalar_slice(circulation_annual_precipitation_mm_field_id())
                {
                    for (i, &val) in vals.iter().enumerate().take(n) {
                        let c = sample_palette(
                            pal,
                            normalize(val, 0.0, PRECIPITATION_DISPLAY_MAX_MM_YR),
                        )
                        .components();
                        composite_over_all_surfaces(&mut accum, i, [c[0], c[1], c[2]], opacity);
                    }
                }
            }
            CompositeOverlayLayer::Koppen => {
                // Land slot ONLY — always classified as dry-land Köppen (1..=14) so
                // fine-LOD coastal peninsulas and islands never have holes.
                let pal = built_in_palette(PaletteId::Koppen);
                let cats = category_slice(circulation_koppen_climate_field_id());
                for i in 0..n {
                    let mut cat = cats.map_or(0, |slice| slice[i]);
                    if cat == 0 {
                        if let Some(clim) = climate {
                            let lat_rad = surface.cells()[i].centroid.components()[2]
                                .clamp(-1.0, 1.0)
                                .asin();
                            cat = classify_koppen_peel_2007(
                                false,
                                lat_rad,
                                &clim.fields().monthly_air_temperature_c().values()[i],
                                &clim.fields().monthly_precipitation_mm_day().values()[i],
                            );
                        }
                    }
                    if cat != 0 {
                        let c = category_color(cat, pal).components();
                        composite_over(
                            &mut accum[i * COMPOSITE_SLOTS_PER_CELL],
                            [c[0], c[1], c[2]],
                            opacity,
                        );
                    }
                }
            }
            CompositeOverlayLayer::Biome => {
                // Land slot ONLY — PotentialVegetation is defined for every cell.
                let pal = built_in_palette(PaletteId::Biome);
                if let Some(cats) = category_slice(potential_biome_field_id()) {
                    for i in 0..n {
                        let c = category_color(cats[i], pal).components();
                        composite_over(
                            &mut accum[i * COMPOSITE_SLOTS_PER_CELL],
                            [c[0], c[1], c[2]],
                            opacity,
                        );
                    }
                }
            }
            CompositeOverlayLayer::SnowIce => {
                // Land slot: air-temp snow cover.
                // Ocean slot: SST freezing mask modulated by overlying air temperature
                // (since liquid mixed-layer SST is clamped at -2.0 °C under thick pack ice).
                // Lake slot: freshwater lake ice driven by air temperature <= 0 °C.
                if let Some(clim) = climate {
                    let temps = clim.fields().monthly_air_temperature_c().values();
                    let ssts = clim.fields().monthly_sea_surface_temperature_c().values();
                    let m = month_idx.unwrap_or(0);
                    for i in 0..n {
                        let base = i * COMPOSITE_SLOTS_PER_CELL;
                        let t = if month_idx.is_some() {
                            temps[i][m]
                        } else {
                            temps[i].iter().copied().sum::<f32>() / CLIMATE_MONTH_COUNT as f32
                        };
                        if t <= 0.0 {
                            let strength = ((-t) / 10.0).clamp(0.25, 1.0);
                            composite_over(
                                &mut accum[base],
                                SNOW_COVER_RGB,
                                opacity * 0.95 * strength,
                            );
                            composite_over(
                                &mut accum[base + 2],
                                SEA_ICE_RGB,
                                opacity * 0.90 * strength,
                            );
                        }
                        let sst = if month_idx.is_some() {
                            ssts[i][m]
                        } else {
                            ssts[i].iter().copied().sum::<f32>() / CLIMATE_MONTH_COUNT as f32
                        };
                        if sst <= SEA_ICE_FREEZING_C {
                            let strength = ((-t).max(0.0) / 15.0).clamp(0.40, 1.0);
                            composite_over(
                                &mut accum[base + 1],
                                SEA_ICE_RGB,
                                opacity * 0.95 * strength,
                            );
                        }
                    }
                }
            }
            CompositeOverlayLayer::Aridity => {
                // Land slot ONLY — computed for every cell so coastal land has 100% coverage.
                let pal = built_in_palette(PaletteId::Precipitation);
                if let Some(vals) = scalar_slice(circulation_aridity_index_field_id()) {
                    for i in 0..n {
                        let c =
                            sample_palette(pal, normalize(vals[i], 0.0, ARIDITY_INDEX_DISPLAY_MAX))
                                .components();
                        composite_over(
                            &mut accum[i * COMPOSITE_SLOTS_PER_CELL],
                            [c[0], c[1], c[2]],
                            opacity,
                        );
                    }
                }
            }
            CompositeOverlayLayer::RelativeHumidity => {
                let pal = built_in_palette(PaletteId::Precipitation);
                if let (Some(m), Some(clim)) = (month_idx, climate) {
                    let q = clim.fields().monthly_specific_humidity().values();
                    let t = clim.fields().monthly_air_temperature_c().values();
                    for i in 0..n {
                        let rh = monthly_relative_humidity_pct(q[i][m], t[i][m]);
                        let c = sample_palette(pal, normalize(rh, 0.0, 100.0)).components();
                        composite_over_all_surfaces(&mut accum, i, [c[0], c[1], c[2]], opacity);
                    }
                } else if let Some(vals) =
                    scalar_slice(circulation_mean_relative_humidity_pct_field_id())
                {
                    for (i, &val) in vals.iter().enumerate().take(n) {
                        let c = sample_palette(pal, normalize(val, 0.0, 100.0)).components();
                        composite_over_all_surfaces(&mut accum, i, [c[0], c[1], c[2]], opacity);
                    }
                }
            }
            CompositeOverlayLayer::WaterBalance => {
                let pal = built_in_palette(PaletteId::Anomaly);
                if let Some(vals) = scalar_slice(circulation_water_balance_mm_field_id()) {
                    for (i, &val) in vals.iter().enumerate().take(n) {
                        let c = sample_palette(
                            pal,
                            normalize(
                                val,
                                -WATER_BALANCE_DISPLAY_RADIUS_MM_YR,
                                WATER_BALANCE_DISPLAY_RADIUS_MM_YR,
                            ),
                        )
                        .components();
                        composite_over_all_surfaces(&mut accum, i, [c[0], c[1], c[2]], opacity);
                    }
                }
            }
            CompositeOverlayLayer::Runoff => {
                // Land slot ONLY — potential Budyko runoff defined for every cell.
                let pal = built_in_palette(PaletteId::Precipitation);
                if let Some(vals) = scalar_slice(circulation_budyko_runoff_mm_field_id()) {
                    for i in 0..n {
                        let c = sample_palette(
                            pal,
                            normalize(vals[i], 0.0, BUDYKO_RUNOFF_DISPLAY_MAX_MM_YR),
                        )
                        .components();
                        composite_over(
                            &mut accum[i * COMPOSITE_SLOTS_PER_CELL],
                            [c[0], c[1], c[2]],
                            opacity,
                        );
                    }
                }
            }
            CompositeOverlayLayer::OrographicRain => {
                // Land slot ONLY.
                let pal = built_in_palette(PaletteId::Precipitation);
                if let Some(vals) =
                    scalar_slice(circulation_annual_orographic_precipitation_mm_field_id())
                {
                    for i in 0..n {
                        let c = sample_palette(
                            pal,
                            normalize(vals[i], 0.0, PRECIPITATION_DISPLAY_MAX_MM_YR),
                        )
                        .components();
                        composite_over(
                            &mut accum[i * COMPOSITE_SLOTS_PER_CELL],
                            [c[0], c[1], c[2]],
                            opacity,
                        );
                    }
                }
            }
            CompositeOverlayLayer::MonsoonReversal => {
                let pal = built_in_palette(PaletteId::Sequential);
                if let Some(vals) = scalar_slice(circulation_monsoon_reversal_m_s_field_id()) {
                    for (i, &val) in vals.iter().enumerate().take(n) {
                        let c = sample_palette(
                            pal,
                            normalize(val, 0.0, MONSOON_REVERSAL_DISPLAY_MAX_M_S),
                        )
                        .components();
                        composite_over_all_surfaces(&mut accum, i, [c[0], c[1], c[2]], opacity);
                    }
                }
            }
            CompositeOverlayLayer::PressureHeight => {
                let pal = built_in_palette(PaletteId::Anomaly);
                if let (Some(m), Some(clim)) = (month_idx, climate) {
                    let h = clim
                        .fields()
                        .monthly_lower_atmosphere_height_anomaly_m()
                        .values();
                    for (i, row) in h.iter().enumerate().take(n) {
                        let c = sample_palette(
                            pal,
                            normalize(
                                row[m],
                                -PRESSURE_HEIGHT_DISPLAY_RADIUS_M,
                                PRESSURE_HEIGHT_DISPLAY_RADIUS_M,
                            ),
                        )
                        .components();
                        composite_over_all_surfaces(&mut accum, i, [c[0], c[1], c[2]], opacity);
                    }
                } else if let Some(vals) =
                    scalar_slice(circulation_july_pressure_height_m_field_id())
                {
                    for (i, &val) in vals.iter().enumerate().take(n) {
                        let c = sample_palette(
                            pal,
                            normalize(
                                val,
                                -PRESSURE_HEIGHT_DISPLAY_RADIUS_M,
                                PRESSURE_HEIGHT_DISPLAY_RADIUS_M,
                            ),
                        )
                        .components();
                        composite_over_all_surfaces(&mut accum, i, [c[0], c[1], c[2]], opacity);
                    }
                }
            }
            CompositeOverlayLayer::StormTrack => {
                let pal = built_in_palette(PaletteId::Sequential);
                if let Some(vals) = scalar_slice(circulation_eady_storm_activity_per_day_field_id())
                {
                    for (i, &val) in vals.iter().enumerate().take(n) {
                        let c = sample_palette(
                            pal,
                            normalize(val, 0.0, EADY_STORM_DISPLAY_MAX_PER_DAY),
                        )
                        .components();
                        composite_over_all_surfaces(&mut accum, i, [c[0], c[1], c[2]], opacity);
                    }
                }
            }
            CompositeOverlayLayer::SstAnomaly => {
                // Ocean slot ONLY (slot 1) — coastal coarse-land cells inherit adjacent
                // ocean SST anomaly so fine-LOD coastal bays match annual SST without land bleed.
                let pal = built_in_palette(PaletteId::Anomaly);
                if let Some(anoms) = &monthly_sst_anomalies {
                    for i in 0..n {
                        let c = sample_palette(
                            pal,
                            normalize(
                                anoms[i],
                                -SST_ANOMALY_DISPLAY_RADIUS_C,
                                SST_ANOMALY_DISPLAY_RADIUS_C,
                            ),
                        )
                        .components();
                        composite_over(
                            &mut accum[i * COMPOSITE_SLOTS_PER_CELL + 1],
                            [c[0], c[1], c[2]],
                            opacity,
                        );
                    }
                } else if let Some(vals) = scalar_slice(circulation_sst_zonal_anomaly_c_field_id())
                {
                    for i in 0..n {
                        let c = sample_palette(
                            pal,
                            normalize(
                                vals[i],
                                -SST_ANOMALY_DISPLAY_RADIUS_C,
                                SST_ANOMALY_DISPLAY_RADIUS_C,
                            ),
                        )
                        .components();
                        composite_over(
                            &mut accum[i * COMPOSITE_SLOTS_PER_CELL + 1],
                            [c[0], c[1], c[2]],
                            opacity,
                        );
                    }
                }
            }
            CompositeOverlayLayer::SshAnomaly => {
                // Ocean slot ONLY (slot 1).
                let pal = built_in_palette(PaletteId::Anomaly);
                if let Some(vals) =
                    scalar_slice(circulation_sea_surface_height_anomaly_m_field_id())
                {
                    for i in 0..n {
                        let c = sample_palette(
                            pal,
                            normalize(
                                vals[i],
                                -SSH_ANOMALY_DISPLAY_RADIUS_M,
                                SSH_ANOMALY_DISPLAY_RADIUS_M,
                            ),
                        )
                        .components();
                        composite_over(
                            &mut accum[i * COMPOSITE_SLOTS_PER_CELL + 1],
                            [c[0], c[1], c[2]],
                            opacity,
                        );
                    }
                }
            }
            CompositeOverlayLayer::TerrainSlope => {
                // Land slot ONLY (slot 0).
                let pal = built_in_palette(PaletteId::Sequential);
                if let Some(vals) = scalar_slice(surface_terrain_slope_deg_field_id()) {
                    for i in 0..n {
                        let c = sample_palette(
                            pal,
                            normalize(vals[i], 0.0, TERRAIN_SLOPE_DISPLAY_MAX_DEG),
                        )
                        .components();
                        composite_over(
                            &mut accum[i * COMPOSITE_SLOTS_PER_CELL],
                            [c[0], c[1], c[2]],
                            opacity,
                        );
                    }
                }
            }
            CompositeOverlayLayer::Polities => {
                // Land slot ONLY (slot 0): fine-LOD coastlines stay razor-sharp with zero ocean bleed.
                if let Some(civ) = presentation.document().civilization() {
                    if civ.mode().is_civilization() {
                        let cell_polity = civ.cell_polity();
                        let cell_culture = civ.cell_culture();
                        let polity_alpha = (opacity * 1.42).clamp(0.24, 0.86);
                        let tribal_alpha = (opacity * 0.46).clamp(0.10, 0.44);
                        for i in 0..n {
                            if let Some(pid) = cell_polity[i] {
                                if let Some(pol) = civ.polity(pid) {
                                    let rgb = POLITY_ATLAS_PALETTE
                                        [usize::from(pol.color_index) % POLITY_ATLAS_PALETTE.len()];
                                    composite_over(
                                        &mut accum[i * COMPOSITE_SLOTS_PER_CELL],
                                        rgb,
                                        polity_alpha,
                                    );
                                }
                            } else if cell_culture[i].is_some() {
                                // Settled stateless tribal frontier: subtle neutral tint distinct from wilderness.
                                composite_over(
                                    &mut accum[i * COMPOSITE_SLOTS_PER_CELL],
                                    POLITY_TRIBAL_FRONTIER_TINT_LINEAR,
                                    tribal_alpha,
                                );
                            }
                        }
                    }
                }
            }
            CompositeOverlayLayer::Cultures => {
                // Land slot ONLY (slot 0): graph-colored climate-constrained ecological cultures.
                if let Some(civ) = presentation.document().civilization() {
                    if civ.mode().is_civilization() {
                        let cell_culture = civ.cell_culture();
                        let culture_alpha = (opacity * 1.42).clamp(0.24, 0.86);
                        for i in 0..n {
                            if let Some(cid) = cell_culture[i] {
                                if let Some(cult) = civ.culture(cid) {
                                    let rgb = POLITY_ATLAS_PALETTE[usize::from(cult.color_index)
                                        % POLITY_ATLAS_PALETTE.len()];
                                    composite_over(
                                        &mut accum[i * COMPOSITE_SLOTS_PER_CELL],
                                        rgb,
                                        culture_alpha,
                                    );
                                }
                            }
                        }
                    }
                }
            }
            CompositeOverlayLayer::NaturalRegions => {
                // Land slot ONLY (slot 0): ~900 terrain- and river-bounded geographic regions.
                if let Some(civ) = presentation.document().civilization() {
                    if civ.mode().is_civilization() {
                        let cell_region = civ.cell_region();
                        let reg_alpha = (opacity * 1.18).clamp(0.18, 0.80);
                        for i in 0..n {
                            if let Some(rid) = cell_region[i] {
                                // Deterministic hash scatter across atlas palette slots.
                                let slot = ((rid.raw().wrapping_mul(2_654_435_761)) >> 28) as usize
                                    % POLITY_ATLAS_PALETTE.len();
                                composite_over(
                                    &mut accum[i * COMPOSITE_SLOTS_PER_CELL],
                                    POLITY_ATLAS_PALETTE[slot],
                                    reg_alpha,
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    if let Some(m_req) = mineral_overlay {
        if m_req.mute_backdrop || m_req.show_heatmap {
            let backdrop_alpha = if m_req.show_heatmap {
                crate::view::MINERAL_BACKDROP_HEATMAP_ALPHA
            } else {
                crate::view::MINERAL_BACKDROP_MARKERS_ALPHA
            };
            composite_mineral_backdrop(&mut accum, n, elevation, backdrop_alpha);
        }
        if m_req.show_heatmap {
            composite_mineral_overlay(&mut accum, n, &m_req, opacity);
        }
    }

    // Fill slot 3 (coarse fallback) from each cell's coarse water class.
    for (i, &water) in coarse_water.iter().enumerate() {
        let base = i * COMPOSITE_SLOTS_PER_CELL;
        let src = match water {
            SurfaceWaterKind::DryLand => base,
            SurfaceWaterKind::Ocean => base + 1,
            SurfaceWaterKind::Lake => base + 2,
        };
        accum[base + 3] = accum[src];
    }

    // Unpremultiply for straight-alpha GPU blend state.
    for acc in &mut accum {
        let a = acc[3];
        if a > 1e-5 {
            acc[0] = (acc[0] / a).clamp(0.0, 1.0);
            acc[1] = (acc[1] / a).clamp(0.0, 1.0);
            acc[2] = (acc[2] / a).clamp(0.0, 1.0);
        } else {
            *acc = [0.0; 4];
        }
    }
    Some(accum)
}

fn composite_mineral_backdrop(
    accum: &mut [[f32; 4]],
    n: usize,
    elevation: Option<&[f32]>,
    alpha: f32,
) {
    for i in 0..n {
        let elev = elevation.and_then(|e| e.get(i).copied()).unwrap_or(0.0);
        let base = i * COMPOSITE_SLOTS_PER_CELL;
        composite_over(
            &mut accum[base],
            crate::view::mineral_backdrop_land_linear(elev),
            alpha,
        );
        composite_over(
            &mut accum[base + 1],
            crate::view::mineral_backdrop_ocean_linear(elev),
            alpha,
        );
        composite_over(
            &mut accum[base + 2],
            crate::view::MINERAL_BACKDROP_LAKE_LINEAR,
            alpha,
        );
    }
}

/// Renders either:
/// - Focused single-species full-range suitability gradient (down to `MINERAL_DISPLAY_MIN_SUITABILITY`), or
/// - Multi-species dominant metallogenic provinces using each species' own `min_suitability`
///   threshold and a Top-2 power-weighted species-color blend (prevents 13-color grey muddiness
///   while preserving smooth overlap transitions and 1:1 legend color correspondence).
fn composite_mineral_overlay(
    accum: &mut [[f32; 4]],
    n: usize,
    req: &MineralOverlayRequest<'_>,
    opacity: f32,
) {
    let max_alpha = (opacity + 0.34).clamp(0.72, 0.94);

    if let Some(focused_id) = req.focused_species_id {
        if let Some((idx, spec)) = req
            .layer
            .catalog()
            .species
            .iter()
            .enumerate()
            .find(|(_, s)| s.id == focused_id)
        {
            if let Some(suitability) = req.layer.species_suitability(idx) {
                let min_vis = crate::view::MINERAL_DISPLAY_MIN_SUITABILITY;
                let span = (1.0 - min_vis).max(1.0e-5);
                for (i, &score) in suitability.iter().enumerate().take(n) {
                    if score >= min_vis {
                        let norm = ((score - min_vis) / span).clamp(0.0, 1.0);
                        let rgb = crate::view::sample_mineral_species_heatmap_linear(
                            spec.color_srgb,
                            norm,
                        );
                        let alpha = (0.34 + 0.66 * norm.powf(0.65)) * max_alpha;
                        composite_over_all_surfaces(accum, i, rgb, alpha.clamp(0.0, 0.94));
                    }
                }
                return;
            }
        }
    }

    // Collect enabled candidate species (filtered by category if set) with their authored
    // min_suitability thresholds and pre-lifted linear swatches.
    struct Candidate<'a> {
        suitability: &'a [f32],
        threshold: f32,
        inv_span: f32,
        rgb: [f32; 3],
    }
    let candidates: Vec<Candidate<'_>> = req
        .layer
        .catalog()
        .species
        .iter()
        .enumerate()
        .filter(|(_, s)| s.enabled && req.category_filter.is_none_or(|cat| s.category == cat))
        .filter_map(|(idx, s)| {
            let suitability = req.layer.species_suitability(idx)?;
            let threshold = s.min_suitability.clamp(0.18, 0.92);
            let inv_span = 1.0 / (1.0 - threshold).max(0.15);
            Some(Candidate {
                suitability,
                threshold,
                inv_span,
                rgb: crate::view::mineral_province_swatch_linear(s.color_srgb),
            })
        })
        .collect();
    if candidates.is_empty() {
        return;
    }

    let power = crate::view::MINERAL_PROVINCE_BLEND_POWER;
    for i in 0..n {
        let mut best_e = 0.0_f32;
        let mut best_rgb = [0.0_f32; 3];
        let mut second_e = 0.0_f32;
        let mut second_rgb = [0.0_f32; 3];

        for cand in &candidates {
            let score = cand.suitability.get(i).copied().unwrap_or(0.0);
            if score <= cand.threshold {
                continue;
            }
            let excess = ((score - cand.threshold) * cand.inv_span).clamp(0.0, 1.0);
            if excess > best_e {
                second_e = best_e;
                second_rgb = best_rgb;
                best_e = excess;
                best_rgb = cand.rgb;
            } else if excess > second_e {
                second_e = excess;
                second_rgb = cand.rgb;
            }
        }

        if best_e <= 0.04 {
            continue;
        }
        let mixed = if second_e > 0.04 {
            let w1 = best_e.powf(power);
            let w2 = second_e.powf(power);
            let inv_sum = 1.0 / (w1 + w2);
            [
                (best_rgb[0] * w1 + second_rgb[0] * w2) * inv_sum,
                (best_rgb[1] * w1 + second_rgb[1] * w2) * inv_sum,
                (best_rgb[2] * w1 + second_rgb[2] * w2) * inv_sum,
            ]
        } else {
            best_rgb
        };
        let strength = ((best_e - 0.04) / 0.96).clamp(0.0, 1.0);
        // Subtle brightness lift toward province cores while preserving exact species hue.
        let core_lift = 0.20 * strength * strength;
        let shade = 0.62 + 0.38 * strength.powf(0.65);
        let rgb = [
            (mixed[0] * shade + (0.98 - mixed[0] * shade) * core_lift).clamp(0.0, 1.0),
            (mixed[1] * shade + (0.98 - mixed[1] * shade) * core_lift).clamp(0.0, 1.0),
            (mixed[2] * shade + (0.98 - mixed[2] * shade) * core_lift).clamp(0.0, 1.0),
        ];
        let alpha = (0.24 + 0.76 * strength.powf(0.65)) * max_alpha;
        composite_over_all_surfaces(accum, i, rgb, alpha.clamp(0.0, 0.92));
    }
}

/// Computes relative humidity (%) for one cell/month from specific humidity and air temperature.
pub(crate) fn monthly_relative_humidity_pct(q: f32, temp_c: f32) -> f32 {
    let q_sat = saturation_specific_humidity_kg_kg(f64::from(temp_c));
    if q_sat > 1e-9 {
        (f64::from(q) / q_sat * 100.0).clamp(0.0, 100.0) as f32
    } else {
        0.0
    }
}

/// Computes monthly zonal SST anomaly (°C) for one cell (propagating adjacent ocean anomalies
/// onto coastal coarse-land cells so fine-LOD coastal bays match the composite overlay).
pub(crate) fn monthly_sst_zonal_anomaly_for_cell(
    surface: &SphericalSurfaceSnapshot,
    climate: &crate::world::natural::GlobalCirculationSnapshot,
    is_ocean: &[bool],
    month: usize,
    cell: usize,
) -> f32 {
    let zonal = zonal_mean_sst_for_month(surface, climate, is_ocean, month);
    let ssts = climate
        .fields()
        .monthly_sea_surface_temperature_c()
        .values();
    if is_ocean.get(cell).copied().unwrap_or(false) {
        let band = latitude_band(surface.cells()[cell].centroid.components()[2]);
        return ssts[cell][month] - zonal[band];
    }
    // Coastal fallback: average adjacent ocean cells' anomalies.
    let mut sum = 0.0_f32;
    let mut count = 0u32;
    for &edge_id in &surface.cells()[cell].boundary_edges {
        let edge = &surface.edges()[edge_id.raw() as usize];
        let nb = if edge.cells[0].raw() as usize == cell {
            edge.cells[1].raw() as usize
        } else {
            edge.cells[0].raw() as usize
        };
        if is_ocean.get(nb).copied().unwrap_or(false) {
            let band = latitude_band(surface.cells()[nb].centroid.components()[2]);
            sum += ssts[nb][month] - zonal[band];
            count += 1;
        }
    }
    if count > 0 {
        sum / count as f32
    } else {
        0.0
    }
}

/// Extracts discrete Voronoi-edge cartographic isolines:
/// - 0 °C freezing isotherm (dynamic with `selected_month`)
/// - 1,500 m & 3,000 m highland contours on dry land.
pub(crate) fn build_isoline_edge_styles(
    presentation: &PublishedSphericalPresentation,
    selected_month: Option<usize>,
) -> Vec<Option<([f32; 4], f32)>> {
    let surface = presentation.document().surface_for_ui();
    let edge_count = surface.edges().len();
    let mut styles = vec![None; edge_count];
    let Ok(catalog) = presentation.document().catalog_for_ui() else {
        return styles;
    };
    let climate = presentation.document().climate_snapshot();
    let water_kinds = catalog
        .get(&surface_water_kind_field_id())
        .and_then(|e| e.view())
        .and_then(|v| v.category_values());
    let elevation = catalog
        .get(&surface_elevation_m_field_id())
        .and_then(|e| e.view())
        .and_then(|v| v.scalar_values());
    let annual_temp = catalog
        .get(&circulation_mean_air_temperature_c_field_id())
        .and_then(|e| e.view())
        .and_then(|v| v.scalar_values());
    let month_idx = selected_month.map(|m| m.min(CLIMATE_MONTH_COUNT - 1));
    let monthly_temp = climate.map(|c| c.fields().monthly_air_temperature_c().values());

    let temp_at = |cell: usize| -> Option<f32> {
        if let (Some(m), Some(mt)) = (month_idx, monthly_temp) {
            mt.get(cell).map(|row| row[m])
        } else {
            annual_temp.and_then(|t| t.get(cell).copied())
        }
    };

    for (edge_idx, edge) in surface.edges().iter().enumerate() {
        let [a, b] = edge.cells;
        let ia = a.raw() as usize;
        let ib = b.raw() as usize;
        if let (Some(ta), Some(tb)) = (temp_at(ia), temp_at(ib)) {
            if (ta < 0.0) != (tb < 0.0) {
                styles[edge_idx] = Some((FROST_ISOLINE_LINEAR, FROST_ISOLINE_WIDTH_PX));
                continue;
            }
        }
        if let Some(el) = elevation {
            let dry_a = water_kinds.map_or(el[ia] >= 0.0, |wk| {
                wk[ia] == SurfaceWaterKind::DryLand as u32
            });
            let dry_b = water_kinds.map_or(el[ib] >= 0.0, |wk| {
                wk[ib] == SurfaceWaterKind::DryLand as u32
            });
            if dry_a && dry_b {
                let ea = el[ia];
                let eb = el[ib];
                if ELEVATION_CONTOUR_LEVELS_M
                    .iter()
                    .any(|&lvl| (ea < lvl) != (eb < lvl))
                {
                    styles[edge_idx] = Some((ELEVATION_CONTOUR_LINEAR, ELEVATION_CONTOUR_WIDTH_PX));
                }
            }
        }
    }
    styles
}

const SST_LAT_BANDS: usize = 36;

fn latitude_band(z: f64) -> usize {
    let lat_deg = z.clamp(-1.0, 1.0).asin().to_degrees();
    (((lat_deg + 90.0) / 180.0 * SST_LAT_BANDS as f64).floor() as isize)
        .clamp(0, SST_LAT_BANDS as isize - 1) as usize
}

fn zonal_mean_sst_for_month(
    surface: &SphericalSurfaceSnapshot,
    climate: &crate::world::natural::GlobalCirculationSnapshot,
    is_ocean: &[bool],
    month: usize,
) -> [f32; SST_LAT_BANDS] {
    let ssts = climate
        .fields()
        .monthly_sea_surface_temperature_c()
        .values();
    let mut sum = [0.0_f64; SST_LAT_BANDS];
    let mut weight = [0.0_f64; SST_LAT_BANDS];
    for (i, cell) in surface.cells().iter().enumerate() {
        if !is_ocean[i] {
            continue;
        }
        let b = latitude_band(cell.centroid.components()[2]);
        let w = cell.area.get();
        sum[b] += f64::from(ssts[i][month]) * w;
        weight[b] += w;
    }
    let mut mean = [0.0_f32; SST_LAT_BANDS];
    for b in 0..SST_LAT_BANDS {
        if weight[b] > 0.0 {
            mean[b] = (sum[b] / weight[b]) as f32;
        }
    }
    // Fill any land-locked latitude band (e.g., polar continent) from the nearest ocean band.
    for b in 0..SST_LAT_BANDS {
        if weight[b] > 0.0 {
            continue;
        }
        if let Some(nearest) = (0..SST_LAT_BANDS)
            .filter(|&k| weight[k] > 0.0)
            .min_by_key(|&k| k.abs_diff(b))
        {
            mean[b] = mean[nearest];
        }
    }
    mean
}

/// Computes per-cell monthly zonal SST anomaly (°C) for the ocean slot, propagating
/// adjacent ocean anomalies onto coastal coarse-land cells so fine-LOD coastal bays
/// never show land-temperature artifacts.
fn monthly_sst_zonal_anomalies(
    surface: &SphericalSurfaceSnapshot,
    climate: &crate::world::natural::GlobalCirculationSnapshot,
    is_ocean: &[bool],
    month: usize,
) -> Vec<f32> {
    let n = surface.cells().len();
    let zonal = zonal_mean_sst_for_month(surface, climate, is_ocean, month);
    let ssts = climate
        .fields()
        .monthly_sea_surface_temperature_c()
        .values();
    let mut anoms = vec![0.0_f32; n];
    for i in 0..n {
        if is_ocean[i] {
            let band = latitude_band(surface.cells()[i].centroid.components()[2]);
            anoms[i] = ssts[i][month] - zonal[band];
        }
    }
    let mut nb_sum = vec![0.0_f32; n];
    let mut nb_cnt = vec![0u32; n];
    for edge in surface.edges() {
        let a = edge.cells[0].raw() as usize;
        let b = edge.cells[1].raw() as usize;
        if !is_ocean[a] && is_ocean[b] {
            nb_sum[a] += anoms[b];
            nb_cnt[a] += 1;
        } else if is_ocean[a] && !is_ocean[b] {
            nb_sum[b] += anoms[a];
            nb_cnt[b] += 1;
        }
    }
    for i in 0..n {
        if nb_cnt[i] > 0 {
            anoms[i] = nb_sum[i] / nb_cnt[i] as f32;
        }
    }
    anoms
}
