//! Whittaker–Ricklefs potential dry-land vegetation, using Navarro et al. (2025).
mod polygons;

use std::collections::BTreeMap;
use std::sync::LazyLock;

use serde::Serialize;

use super::{climatological_annual_total_mm, climatological_monthly_mean, GlobalCirculationFields};
use polygons::POLYGONS;

struct ClimatePolygon {
    key: &'static str,
    // Closed ring in the source chart's degrees Celsius and centimetres per year.
    ring: &'static [[f64; 2]],
}

pub(super) fn category_labels() -> BTreeMap<u32, String> {
    POLYGONS
        .iter()
        .enumerate()
        .map(|(i, p)| {
            (
                i as u32,
                format!("field.sekai.core.natural.potential_biome.{}", p.key),
            )
        })
        .collect()
}

const KOPPEN_KEYS: [&str; 15] = [
    "ocean", "af", "am", "aw", "bwh", "bwk", "bs", "cs", "cw", "cf", "ds", "dw", "df", "et", "ef",
];

/// Canonical string key for a Peel, Finlayson & McMahon (2007) Köppen–Geiger
/// category (`0` = `"ocean"`, `1..=14` = `"af"`..`"ef"`).
pub(crate) fn koppen_key(category: u32) -> &'static str {
    KOPPEN_KEYS
        .get(category as usize)
        .copied()
        .expect("validated Köppen–Geiger category index")
}

/// Category labels for Peel, Finlayson & McMahon (2007) Köppen–Geiger climate
/// classes (0 = ocean, 1..=14 = Af..EF).
pub(super) fn koppen_category_labels() -> BTreeMap<u32, String> {
    KOPPEN_KEYS
        .iter()
        .enumerate()
        .map(|(i, key)| {
            (
                i as u32,
                format!("field.sekai.core.natural.circulation_koppen_climate.{key}"),
            )
        })
        .collect()
}

/// Classifies one cell into Peel, Finlayson & McMahon (2007, *HESS* 11,
/// 1633–1644, Table 1) Köppen–Geiger climate classes from published 12-month
/// air temperature (°C) and daily precipitation rate (mm/day).
///
/// Category `0` denotes ocean; `1..=14` follow `KOPPEN_KEYS` (`Af..EF`).
pub(crate) fn classify_koppen_peel_2007(
    is_ocean: bool,
    latitude_rad: f64,
    monthly_temp_c: &[f32; super::CLIMATE_MONTH_COUNT],
    monthly_precip_mm_day: &[f32; super::CLIMATE_MONTH_COUNT],
) -> u32 {
    if is_ocean {
        return 0;
    }
    let days_per_month = super::SECONDS_PER_CLIMATOLOGICAL_MONTH / super::MEAN_SOLAR_DAY_SECONDS;
    let mut t_sum = 0.0_f64;
    let mut t_hot = f64::NEG_INFINITY;
    let mut t_cold = f64::INFINITY;
    let mut map = 0.0_f64;
    let mut p_dry = f64::INFINITY;
    let mut p_sum = 0.0_f64;
    let mut p_win = 0.0_f64;
    let mut p_sdry = f64::INFINITY;
    let mut p_swet = 0.0_f64;
    let mut p_wdry = f64::INFINITY;
    let mut p_wwet = 0.0_f64;
    let northern = latitude_rad >= 0.0;

    for m in 0..super::CLIMATE_MONTH_COUNT {
        let t = f64::from(monthly_temp_c[m]);
        let p = (f64::from(monthly_precip_mm_day[m]) * days_per_month).max(0.0);
        t_sum += t;
        t_hot = t_hot.max(t);
        t_cold = t_cold.min(t);
        map += p;
        p_dry = p_dry.min(p);
        let is_summer = if northern {
            (3..9).contains(&m)
        } else {
            !(3..9).contains(&m)
        };
        if is_summer {
            p_sum += p;
            p_sdry = p_sdry.min(p);
            p_swet = p_swet.max(p);
        } else {
            p_win += p;
            p_wdry = p_wdry.min(p);
            p_wwet = p_wwet.max(p);
        }
    }
    let mat = t_sum / super::CLIMATE_MONTH_COUNT as f64;

    // 1. Polar (E)
    if t_hot < 10.0 {
        return if t_hot <= 0.0 { 14 } else { 13 };
    }
    // 2. Arid (B) — Peel et al. (2007) Table 1 threshold in mm/yr.
    let p_thresh = if map > 0.0 && p_win >= 0.7 * map {
        20.0 * mat
    } else if map > 0.0 && p_sum >= 0.7 * map {
        20.0 * mat + 280.0
    } else {
        20.0 * mat + 140.0
    }
    .max(0.0);
    if map < p_thresh {
        if map < 0.5 * p_thresh {
            return if mat >= 18.0 { 4 } else { 5 }; // BWh / BWk
        }
        return 6; // BSh / BSk
    }
    // 3. Tropical (A)
    if t_cold >= 18.0 {
        if p_dry >= 60.0 {
            return 1; // Af
        }
        if p_dry >= 100.0 - map / 25.0 {
            return 2; // Am
        }
        return 3; // Aw / As
    }
    // 4. Temperate (C, 0 < T_cold < 18) vs 5. Continental (D, T_cold <= 0)
    let dry_summer = p_sdry < 40.0 && p_sdry < p_wwet / 3.0;
    let dry_winter = p_wdry < p_swet / 10.0;
    if t_cold > 0.0 {
        if dry_summer {
            7 // Cs
        } else if dry_winter {
            8 // Cw
        } else {
            9 // Cf
        }
    } else if dry_summer {
        10 // Ds
    } else if dry_winter {
        11 // Dw
    } else {
        12 // Df
    }
}

// Lower bounds on polygon distance allow the nearest-region search to skip whole rings.
static BOUNDS: LazyLock<Vec<[[f64; 2]; 2]>> = LazyLock::new(|| {
    POLYGONS
        .iter()
        .map(|polygon| {
            let mut bounds = [polygon.ring[0]; 2];
            for point in polygon.ring {
                for (axis, &value) in point.iter().enumerate() {
                    bounds[0][axis] = bounds[0][axis].min(value);
                    bounds[1][axis] = bounds[1][axis].max(value);
                }
            }
            bounds
        })
        .collect()
});

/// Classifies mean air temperature in °C and annual rain in mm against the
/// Whittaker–Ricklefs chart. The flag marks a nearest-region extrapolation.
pub(crate) fn classify_whittaker(x: f64, annual_mm: f64) -> (u32, bool) {
    let y = annual_mm / 10.0;
    let mut best = f64::INFINITY;
    let mut category = 0;
    for (index, (poly, &[lo, hi])) in POLYGONS.iter().zip(BOUNDS.iter()).enumerate() {
        let dx = x - x.clamp(lo[0], hi[0]);
        let dy = y - y.clamp(lo[1], hi[1]);
        if dx * dx + dy * dy >= best {
            continue;
        }
        let mut inside = false;
        let mut nearest = f64::INFINITY;
        for edge in poly.ring.windows(2) {
            let [ax, ay] = edge[0];
            let [bx, by] = edge[1];
            let vx = bx - ax;
            let vy = by - ay;
            if (ay > y) != (by > y) && x < ax + (y - ay) * vx / vy {
                inside = !inside;
            }
            let length_sq = vx * vx + vy * vy;
            if length_sq == 0.0 {
                continue;
            }
            let t = (((x - ax) * vx + (y - ay) * vy) / length_sq).clamp(0.0, 1.0);
            let dx = (x - ax) - t * vx;
            let dy = (y - ay) - t * vy;
            nearest = nearest.min(dx * dx + dy * dy);
        }
        if inside || nearest == 0.0 {
            return (index as u32, false);
        }
        if nearest < best {
            best = nearest;
            category = index as u32;
        }
    }
    (category, true)
}

const WHITTAKER_LUT_SIZE: usize = 128;
const WHITTAKER_LUT_TEMP_MIN_C: f32 = -15.0;
const WHITTAKER_LUT_TEMP_MAX_C: f32 = 35.0;
const WHITTAKER_LUT_PRECIP_MAX_MM: f32 = 4500.0;
pub(crate) const WHITTAKER_LUT_VEC4_COUNT: usize = WHITTAKER_LUT_SIZE * WHITTAKER_LUT_SIZE / 16;

static WHITTAKER_LUT: LazyLock<[[f32; 4]; WHITTAKER_LUT_VEC4_COUNT]> = LazyLock::new(|| {
    let size = WHITTAKER_LUT_SIZE as f32;
    std::array::from_fn(|group| {
        std::array::from_fn(|component| {
            let mut packed = 0_u16;
            for nibble in 0..4 {
                let bin = group * 16 + component * 4 + nibble;
                let temp_c = WHITTAKER_LUT_TEMP_MIN_C
                    + ((bin % WHITTAKER_LUT_SIZE) as f32 + 0.5) / size
                        * (WHITTAKER_LUT_TEMP_MAX_C - WHITTAKER_LUT_TEMP_MIN_C);
                let precip_mm =
                    ((bin / WHITTAKER_LUT_SIZE) as f32 + 0.5) / size * WHITTAKER_LUT_PRECIP_MAX_MM;
                let (biome, _) = classify_whittaker(f64::from(temp_c), f64::from(precip_mm));
                packed |= (biome as u16) << (4 * nibble);
            }
            f32::from(packed)
        })
    })
});

/// Returns the temperature-fastest Whittaker chart with four lossless nibbles per component.
pub(crate) fn whittaker_lut_packed() -> &'static [[f32; 4]] {
    &*WHITTAKER_LUT
}

/// Reads the same clamped climate bin as the Atlas fragment shader.
pub(crate) fn classify_whittaker_lut(temp_c: f32, precip_mm: f32) -> u32 {
    let bin = |fraction: f32| {
        ((fraction.clamp(0.0, 1.0) * WHITTAKER_LUT_SIZE as f32) as usize)
            .min(WHITTAKER_LUT_SIZE - 1)
    };
    let temp =
        bin((temp_c - WHITTAKER_LUT_TEMP_MIN_C)
            / (WHITTAKER_LUT_TEMP_MAX_C - WHITTAKER_LUT_TEMP_MIN_C));
    let rain = bin(precip_mm / WHITTAKER_LUT_PRECIP_MAX_MM);
    let index = rain * WHITTAKER_LUT_SIZE + temp;
    let word = whittaker_lut_packed()[index / 16][index / 4 % 4] as u32;
    (word >> (4 * (index % 4))) & 15
}

/// Classifies annual mean air temperature (°C) and annual precipitation (mm/yr)
/// into Whittaker–Ricklefs potential dry-land vegetation (Navarro et al. 2025),
/// returning `(biome_key, extrapolated)`.
pub(crate) fn classify_potential_vegetation(
    annual_mean_temp_c: f64,
    annual_precip_mm: f64,
) -> (&'static str, bool) {
    let (id, extrapolated) = classify_whittaker(annual_mean_temp_c, annual_precip_mm);
    (POLYGONS[id as usize].key, extrapolated)
}

/// One candidate per source cell; only a dry fine-bed sample realizes the candidate.
#[derive(Debug, Serialize)]
pub(crate) struct PotentialVegetation {
    pub(crate) categories: Vec<u32>,
    pub(crate) extrapolated: Vec<bool>,
}

impl PotentialVegetation {
    pub(crate) fn from_climate(climate: &GlobalCirculationFields) -> Self {
        let (categories, extrapolated) = climate
            .monthly_air_temperature_c()
            .values()
            .iter()
            .zip(climate.monthly_precipitation_mm_day().values())
            .map(|(temp, rain)| {
                classify_whittaker(
                    f64::from(climatological_monthly_mean(temp)),
                    climatological_annual_total_mm(rain),
                )
            })
            .unzip();
        Self {
            categories,
            extrapolated,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whittaker_lut_preserves_interior_reference_classes() {
        assert_eq!(whittaker_lut_packed().len(), 1024);
        for (temp, rain) in [(-10.0, 200.0), (0.0, 800.0), (10.0, 1200.0), (25.0, 3500.0)] {
            assert_eq!(
                classify_whittaker_lut(temp, rain),
                classify_whittaker(f64::from(temp), f64::from(rain)).0
            );
        }
    }

    #[test]
    fn reference_chart_interiors_and_nearest_extrapolation() {
        let [temp, cm] = POLYGONS[0].ring[0];
        assert!(POLYGONS[2].ring.contains(&[temp, cm]));
        assert_eq!(classify_whittaker(temp, cm * 10.0), (0, false));
        for (temp, mm, key, outside) in [
            (-10.0, 200.0, "tundra", false),
            (0.0, 800.0, "boreal_forest", false),
            (10.0, 200.0, "temperate_grassland_desert", false),
            (15.0, 650.0, "woodland_shrubland", false),
            (10.0, 1200.0, "temperate_seasonal_forest", false),
            (12.0, 2300.0, "temperate_rain_forest", false),
            (25.0, 1600.0, "tropical_seasonal_forest_savanna", false),
            (25.0, 100.0, "subtropical_desert", false),
            (25.0, 3500.0, "tropical_rain_forest", false),
            (25.0, 20000.0, "tropical_rain_forest", true),
        ] {
            let (id, extrapolated) = classify_whittaker(temp, mm);
            assert_eq!((POLYGONS[id as usize].key, extrapolated), (key, outside));
        }
    }

    #[test]
    fn koppen_peel_2007_classifies_major_climate_regimes() {
        let uniform = |v: f32| [v; super::super::CLIMATE_MONTH_COUNT];
        // Ocean always maps to 0.
        assert_eq!(
            classify_koppen_peel_2007(true, 0.0, &uniform(25.0), &uniform(5.0)),
            0
        );
        // Polar ice cap (EF = 14) and tundra (ET = 13).
        assert_eq!(
            classify_koppen_peel_2007(false, 1.4, &uniform(-15.0), &uniform(0.5)),
            14
        );
        assert_eq!(
            classify_koppen_peel_2007(false, 1.2, &uniform(4.0), &uniform(1.0)),
            13
        );
        // Hot desert (BWh = 4), cold desert (BWk = 5), steppe (BS = 6).
        assert_eq!(
            classify_koppen_peel_2007(false, 0.4, &uniform(26.0), &uniform(0.2)),
            4
        );
        assert_eq!(
            classify_koppen_peel_2007(false, 0.7, &uniform(10.0), &uniform(0.2)),
            5
        );
        assert_eq!(
            classify_koppen_peel_2007(false, 0.6, &uniform(16.0), &uniform(1.0)),
            6
        );
        // Tropical rainforest (Af = 1) and monsoon/savanna (Aw = 3).
        assert_eq!(
            classify_koppen_peel_2007(false, 0.0, &uniform(26.0), &uniform(8.0)),
            1
        );
        let savanna_p = [0.2, 0.2, 0.5, 4.0, 7.0, 9.0, 9.0, 7.0, 4.0, 1.0, 0.3, 0.2];
        assert_eq!(
            classify_koppen_peel_2007(false, 0.2, &uniform(25.0), &savanna_p),
            3
        );
        // Mediterranean dry summer (Cs = 7) vs humid subtropical (Cf = 9).
        let med_t = [
            8.0, 9.0, 11.0, 14.0, 18.0, 22.0, 25.0, 25.0, 21.0, 16.0, 12.0, 9.0,
        ];
        let med_p = [4.0, 3.5, 3.0, 1.5, 0.8, 0.3, 0.2, 0.3, 1.0, 2.5, 4.0, 4.5];
        assert_eq!(classify_koppen_peel_2007(false, 0.65, &med_t, &med_p), 7);
        assert_eq!(
            classify_koppen_peel_2007(false, 0.65, &med_t, &uniform(3.0)),
            9
        );
        // Continental humid (Df = 12).
        let cont_t = [
            -8.0, -6.0, 0.0, 8.0, 14.0, 19.0, 22.0, 20.0, 14.0, 7.0, 1.0, -5.0,
        ];
        assert_eq!(
            classify_koppen_peel_2007(false, 0.85, &cont_t, &uniform(2.5)),
            12
        );
    }
}
