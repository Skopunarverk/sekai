//! Concrete Atlas value source for the existing display subdivision geometry.

use super::atlas_display::AtlasFieldDocument;
use super::atlas_micro_detail::AtlasMicroDetail;
use crate::generators::natural::{
    interior_margin, subdivision_children, HierarchicalEvaluator, HierarchicalPath,
    LocatedPrimitive, HIERARCHICAL_PATH_DEPTH_MAX,
};
use crate::view::{
    AtlasDisplayCategories, AtlasDisplayVertex, AtlasSiteSample, SphericalEntityLocator,
};
use crate::world::natural::{
    atlas_terrain::source_corners,
    biome::{classify_koppen_peel_2007, classify_whittaker_lut},
    climatological_annual_total_mm, climatological_monthly_mean, AtlasTerrainSnapshot,
    CLIMATE_MONTH_COUNT, CLIMATE_OROGRAPHIC_LAPSE_RATE_C_PER_M,
};
use crate::world::{natural::SurfaceWaterKind, spatial::UnitVector3, CellId};
use civ_atlas_terrain::LocatedSurfaceSample;
use std::sync::{Arc, RwLock};

#[cfg(test)]
mod climate_tests {
    use super::*;

    #[test]
    fn downscaled_biome_and_koppen_cool_with_the_display_bed() {
        let climate = AtlasDisplayClimate::from_fields(&[0.0], &[[23.0; CLIMATE_MONTH_COUNT]]);
        let rain = [[6.0; CLIMATE_MONTH_COUNT]];
        let lowland = climate.at([0; 3], [1.0, 0.0], 0.0, 0.2, (&rain, 1.0));
        let summit = climate.at([0; 3], [1.0, 0.0], 1_000.0, 0.2, (&rain, 1.0));
        assert_eq!(lowland.annual_temp_c - summit.annual_temp_c, 6.5);
        assert_eq!(summit.elev_delta_m, 1_000.0);
        let biome = |sample: AtlasDisplayVertex| {
            classify_whittaker_lut(sample.annual_temp_c, sample.annual_precip_mm)
        };
        assert_ne!(biome(lowland), biome(summit));
        assert_eq!(lowland.categories.koppen(), 1);
        assert_eq!(summit.categories.koppen(), 9);
    }
}

pub(super) fn checked_sector_count(count: usize) -> Result<u8, String> {
    u8::try_from(count).map_err(|_| "Atlas display sector limit exceeded".into())
}

fn source_cell_caps(surface: &crate::world::spatial::SphericalSurfaceSnapshot) -> Vec<f64> {
    surface
        .cells()
        .iter()
        .map(|cell| {
            cell.boundary_vertices
                .iter()
                .map(|id| {
                    super::amplified_mesh::angle_between(
                        cell.centroid,
                        surface.vertices()[id.raw() as usize].position,
                    )
                })
                .fold(0.0, f64::max)
        })
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct DisplayElevation {
    pub elevation_m: f32,
}

/// Terrain and water values shared by the display and its installed-leaf inspector.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct DetailReading {
    pub cell: CellId,
    pub value: DisplayElevation,
    pub dry_source: Option<CellId>,
    pub water: SurfaceWaterKind,
    pub initialized_water_m: Option<(f64, f64)>,
    pub display_climate: Option<(AtlasDisplayCategories, f32)>,
}

impl DetailReading {
    /// Classifies interpolated Atlas attributes with the fragment shader's shoreline rule.
    pub(super) fn from_display_bed(cell: CellId, sample: AtlasDisplayVertex) -> Self {
        let (water, level) = display_water(
            sample.bed_m,
            sample.marine > 0.5,
            (sample.lake > 0.5).then_some(sample.lake_surface_m),
        );
        Self {
            cell,
            dry_source: (water == SurfaceWaterKind::DryLand).then_some(cell),
            value: DisplayElevation {
                elevation_m: sample.bed_m,
            },
            water,
            initialized_water_m: level.map(|surface| (surface, surface - f64::from(sample.bed_m))),
            display_climate: (water == SurfaceWaterKind::DryLand).then(|| {
                let biome = classify_whittaker_lut(sample.annual_temp_c, sample.annual_precip_mm);
                (
                    AtlasDisplayCategories::new(biome, sample.categories.koppen()),
                    sample.annual_temp_c,
                )
            }),
        }
    }
}

fn display_water(bed_m: f32, marine: bool, lake_m: Option<f32>) -> (SurfaceWaterKind, Option<f64>) {
    if marine && bed_m < 0.0 {
        (SurfaceWaterKind::Ocean, Some(0.0))
    } else if let Some(surface_m) = lake_m.filter(|&surface_m| bed_m < surface_m) {
        (SurfaceWaterKind::Lake, Some(f64::from(surface_m)))
    } else {
        (SurfaceWaterKind::DryLand, None)
    }
}

fn atlas_display_bed(
    snapshot: &AtlasTerrainSnapshot,
    micro_detail: &AtlasMicroDetail,
    direction: [f64; 3],
    chart: (&LocatedSurfaceSample, [usize; 3]),
    edge_m: f64,
) -> (f32, bool, f32, f32) {
    let (marine, lake_id) = snapshot.display_water_candidates(chart.0);
    let lake_surface_m = lake_id.map(|id| snapshot.lakes()[id].surface_elevation_m());
    let bed_m = micro_detail.display_bed_elevation_m(
        snapshot,
        direction,
        chart,
        edge_m,
        (marine, lake_surface_m),
    ) as f32;
    let (lake, lake_surface_m) = micro_detail.lake_mask(
        snapshot,
        direction,
        chart,
        edge_m,
        (marine && bed_m < 0.0, lake_id),
    );
    (bed_m, marine, lake, lake_surface_m)
}

impl From<crate::generators::natural::DerivedReading> for DetailReading {
    fn from(reading: crate::generators::natural::DerivedReading) -> Self {
        Self {
            cell: reading.cell,
            dry_source: (reading.water == SurfaceWaterKind::DryLand).then_some(reading.cell),
            value: DisplayElevation {
                elevation_m: reading.value.elevation_m,
            },
            water: reading.water,
            initialized_water_m: None,
            display_climate: None,
        }
    }
}

struct SeaLevelClimateSite {
    dry_elev_m: f32,
    temp_at_sea_level_c: [f32; CLIMATE_MONTH_COUNT],
}

struct AtlasDisplayClimate {
    sites: Vec<SeaLevelClimateSite>,
}

impl AtlasDisplayClimate {
    fn from_fields(beds_m: &[f32], temperature: &[[f32; CLIMATE_MONTH_COUNT]]) -> Self {
        let lapse_rate = CLIMATE_OROGRAPHIC_LAPSE_RATE_C_PER_M as f32;
        let sites = beds_m
            .iter()
            .zip(temperature)
            .map(|(bed, temp)| {
                let dry_elev_m = bed.max(0.0);
                SeaLevelClimateSite {
                    dry_elev_m,
                    temp_at_sea_level_c: temp.map(|t| t + lapse_rate * dry_elev_m),
                }
            })
            .collect();
        Self { sites }
    }

    fn at(
        &self,
        cells: [usize; 3],
        weights: [f32; 2],
        bed_m: f32,
        latitude_rad: f64,
        (precipitation, moisture_scale): (&[[f32; CLIMATE_MONTH_COUNT]], f32),
    ) -> AtlasDisplayVertex {
        let [a, b] = weights;
        let c = 1.0 - a - b;
        let interpolate = |[v0, v1, v2]: [f32; 3]| a * v0 + b * v1 + c * v2;
        let dry_elev_m = bed_m.max(0.0);
        let sites = cells.map(|cell| &self.sites[cell]);
        let elev_delta_m = dry_elev_m - interpolate(sites.map(|site| site.dry_elev_m));
        // Display-scale elevation correction following Daly et al. (1994) and Roe (2005).
        let rain_scale = (0.00035 * elev_delta_m.clamp(-2_000.0, 2_000.0)).exp() * moisture_scale;
        let local_correction = CLIMATE_OROGRAPHIC_LAPSE_RATE_C_PER_M as f32 * dry_elev_m;
        let rain = cells.map(|cell| &precipitation[cell]);
        let temperature = std::array::from_fn(|month| {
            interpolate(sites.map(|site| site.temp_at_sea_level_c[month])) - local_correction
        });
        let rain =
            std::array::from_fn(|month| interpolate(rain.map(|site| site[month])) * rain_scale);
        let annual_temp_c = climatological_monthly_mean(&temperature);
        let koppen = classify_koppen_peel_2007(false, latitude_rad, &temperature, &rain);
        AtlasDisplayVertex {
            bed_m,
            source: AtlasSiteSample {
                cells: cells.map(|cell| cell as u32),
                weights,
            },
            elev_delta_m,
            annual_temp_c,
            annual_precip_mm: climatological_annual_total_mm(&rain) as f32,
            categories: AtlasDisplayCategories::new(0, koppen),
            ..AtlasDisplayVertex::default()
        }
    }
}

/// Per-world tables shared by the Atlas detail batch workers.
pub(super) struct AtlasDetailValues {
    micro_detail: AtlasMicroDetail,
    climate: AtlasDisplayClimate,
}

/// Maximum lazy river refinement tier above the global view.
const ATLAS_RIVER_TIER_MAX: usize = 6;
/// Lateral displacement fraction of local segment length (Leopold & Wolman 1960 / A6.2).
const ATLAS_MEANDER_SINUOSITY: f64 = 0.24;
/// Hard corridor half-width as a fraction of the coarse reach chord (A6.4).
const ATLAS_MEANDER_CORRIDOR: f64 = 0.26;
/// Meander wavelength in channel widths (Leopold & Wolman 1960 mid-band `12 w`).
const ATLAS_MEANDER_WAVELENGTH_PER_WIDTH: f64 = 12.0;
/// Seeded elevation jitter (m): yields to mountain valleys, drives free meanders on plains.
const ATLAS_MEANDER_JITTER_M: f64 = 22.0;
/// Water-avoidance penalty (m) keeping overland rivers from cutting across warped coastal bays.
const ATLAS_MEANDER_WATER_PENALTY_M: f64 = 5_000.0;
/// Resolves a crossing to under a metre along typical fine-tier river segments.
const SHORELINE_BISECTION_STEPS: usize = 12;

/// Dry-land polyline pieces cached for a single river reach at a given LOD tier.
type CachedReachPolylines = Arc<Vec<Vec<UnitVector3>>>;

/// Per-tier lazy cache slots for a single river reach.
type TieredReachCache = [RwLock<Option<CachedReachPolylines>>; ATLAS_RIVER_TIER_MAX + 1];

/// Precomputed upstream/downstream neighbors and lazy per-tier polyline caches for Atlas rivers.
pub(super) struct AtlasRiverPaths {
    /// Optional upstream main-stem neighbor direction for smooth tangent continuity at `from_cell`.
    prev_dir: Vec<Option<[f64; 3]>>,
    /// Optional downstream receiver direction for smooth tangent continuity at `to_cell`.
    next_dir: Vec<Option<[f64; 3]>>,
    /// Per-reach, per-tier memoized dry-land polyline pieces.
    cache: Vec<TieredReachCache>,
}

impl AtlasRiverPaths {
    fn new(document: &AtlasFieldDocument) -> Self {
        let snapshot = document.snapshot();
        let rivers = snapshot.rivers();
        let cell_count = snapshot.surface().cells().len();
        let mut outgoing: Vec<Option<usize>> = vec![None; cell_count];
        let mut main_in: Vec<Option<usize>> = vec![None; cell_count];
        for (idx, river) in rivers.iter().enumerate() {
            let from = river.from_cell as usize;
            let to = river.to_cell as usize;
            outgoing[from] = Some(idx);
            let slot = &mut main_in[to];
            let replace = slot.is_none_or(|prev| {
                river
                    .strahler_order
                    .cmp(&rivers[prev].strahler_order)
                    .then_with(|| {
                        river
                            .drainage_area_km2
                            .total_cmp(&rivers[prev].drainage_area_km2)
                    })
                    .then_with(|| rivers[prev].from_cell.cmp(&river.from_cell))
                    .is_gt()
            });
            if replace {
                *slot = Some(idx);
            }
        }
        let prev_dir = rivers
            .iter()
            .map(|r| main_in[r.from_cell as usize].map(|idx| rivers[idx].endpoints[0]))
            .collect();
        let next_dir = rivers
            .iter()
            .map(|r| outgoing[r.to_cell as usize].map(|idx| rivers[idx].endpoints[1]))
            .collect();
        let cache = (0..rivers.len())
            .map(|_| std::array::from_fn(|_| RwLock::new(None)))
            .collect();
        Self {
            prev_dir,
            next_dir,
            cache,
        }
    }

    fn path_pieces(
        &self,
        document: &AtlasFieldDocument,
        micro_detail: &AtlasMicroDetail,
        reach: usize,
        depth: u8,
    ) -> Vec<Vec<UnitVector3>> {
        let tier = usize::from(depth).min(ATLAS_RIVER_TIER_MAX);
        let Some(slots) = self.cache.get(reach) else {
            return Vec::new();
        };
        let lock_msg = "atlas river path cache lock is never poisoned";
        if let Some(hit) = slots[tier].read().expect(lock_msg).as_ref() {
            return (**hit).clone();
        }
        let built = Arc::new(build_atlas_reach_path(
            document,
            micro_detail,
            reach,
            tier,
            [self.prev_dir[reach], self.next_dir[reach]],
        ));
        let mut guard = slots[tier].write().expect(lock_msg);
        if let Some(existing) = guard.as_ref() {
            return (**existing).clone();
        }
        *guard = Some(Arc::clone(&built));
        (*built).clone()
    }
}

pub(super) enum DetailEvaluator {
    Formation(Box<HierarchicalEvaluator>),
    Atlas {
        document: Arc<AtlasFieldDocument>,
        locator: Arc<SphericalEntityLocator>,
        caps: Vec<f64>,
        rivers: AtlasRiverPaths,
        lake_canonical: Vec<u32>,
        values: Box<AtlasDetailValues>,
    },
}

impl From<HierarchicalEvaluator> for DetailEvaluator {
    fn from(value: HierarchicalEvaluator) -> Self {
        Self::Formation(Box::new(value))
    }
}

impl DetailEvaluator {
    pub(super) fn atlas(
        document: Arc<AtlasFieldDocument>,
        locator: Arc<SphericalEntityLocator>,
    ) -> Result<Self, String> {
        let surface = document.surface();
        if locator.source() != &document.presentation_source() {
            return Err("Atlas detail locator has a different publication source".into());
        }
        let caps = source_cell_caps(surface);
        let rivers = AtlasRiverPaths::new(&document);
        let lake_canonical = document.snapshot().lake_canonical_cells();
        let snapshot = document.snapshot();
        let values = Box::new(AtlasDetailValues {
            micro_detail: AtlasMicroDetail::new(snapshot, document.source_cell_spacing_m()),
            climate: AtlasDisplayClimate::from_fields(
                snapshot.fields().bed_elevation_m(),
                snapshot
                    .climate()
                    .fields()
                    .monthly_air_temperature_c()
                    .values(),
            ),
        });
        Ok(Self::Atlas {
            document,
            locator,
            caps,
            rivers,
            lake_canonical,
            values,
        })
    }

    pub(super) fn lake_canonical_cells(&self) -> Option<&[u32]> {
        match self {
            Self::Formation(_) => None,
            Self::Atlas { lake_canonical, .. } => Some(lake_canonical),
        }
    }
    pub(super) fn cell_count(&self) -> usize {
        match self {
            Self::Formation(e) => e.cell_count(),
            Self::Atlas { document, .. } => document.surface().cells().len(),
        }
    }
    pub(super) fn sector_count(&self, cell: CellId) -> usize {
        match self {
            Self::Formation(e) => e.sector_count(cell),
            Self::Atlas { document, .. } => document.surface().cells()[cell.raw() as usize]
                .boundary_vertices
                .len(),
        }
    }
    pub(super) fn radius_m(&self) -> f64 {
        match self {
            Self::Formation(e) => e.radius_m(),
            Self::Atlas { document, .. } => document.surface().radius().get(),
        }
    }
    pub(super) fn cell_spacing_m(&self) -> f64 {
        match self {
            Self::Formation(e) => e.cell_spacing_m(),
            Self::Atlas { document, .. } => document.source_cell_spacing_m(),
        }
    }
    pub(super) fn cell_cap(&self, cell: CellId) -> f64 {
        match self {
            Self::Atlas { caps, .. } => caps[cell.raw() as usize],
            Self::Formation(e) => {
                let c = e.sector_corners(cell, 0);
                super::amplified_mesh::angle_between(c[0], c[1])
                    .max(super::amplified_mesh::angle_between(c[0], c[2]))
                    * 2.0
            }
        }
    }
    pub(super) fn sector_corners(&self, cell: CellId, sector: u8) -> [UnitVector3; 3] {
        match self {
            Self::Formation(e) => e.sector_corners(cell, sector),
            Self::Atlas { document, .. } => {
                let surface = document.surface();
                let cell = &surface.cells()[cell.raw() as usize];
                let i = usize::from(sector);
                [
                    cell.centroid,
                    surface.vertices()[cell.boundary_vertices[i].raw() as usize].position,
                    surface.vertices()[cell.boundary_vertices
                        [(i + 1) % cell.boundary_vertices.len()]
                    .raw() as usize]
                        .position,
                ]
            }
        }
    }
    pub(super) fn locate(&self, direction: UnitVector3, level: u8) -> LocatedPrimitive {
        match self {
            Self::Formation(e) => e.locate(direction, level),
            Self::Atlas { locator, .. } => {
                let cell = locator
                    .locate_cell(direction)
                    .expect("validated source covers every direction");
                if level == 0 {
                    return LocatedPrimitive::Cell(cell);
                }
                let sector = (0..self.sector_count(cell))
                    .max_by(|a, b| {
                        interior_margin(&self.sector_corners(cell, *a as u8), direction).total_cmp(
                            &interior_margin(&self.sector_corners(cell, *b as u8), direction),
                        )
                    })
                    .expect("validated polygon has sectors");
                let sector = u8::try_from(sector).expect("document checked display sector domain");
                let mut corners = self.sector_corners(cell, sector);
                let depth = usize::from(level - 1).min(HIERARCHICAL_PATH_DEPTH_MAX);
                let mut steps = [0; HIERARCHICAL_PATH_DEPTH_MAX];
                for slot in steps.iter_mut().take(depth) {
                    let children = subdivision_children(corners);
                    let child = (0..4)
                        .max_by(|a, b| {
                            interior_margin(&children[*a], direction)
                                .total_cmp(&interior_margin(&children[*b], direction))
                        })
                        .expect("four subdivision children");
                    *slot = child as u8;
                    corners = children[child];
                }
                LocatedPrimitive::Triangle {
                    cell,
                    sector,
                    path: HierarchicalPath::new(&steps[..depth]),
                }
            }
        }
    }
    pub(super) fn atlas_vertex(
        snapshot: &AtlasTerrainSnapshot,
        values: &AtlasDetailValues,
        sampler: &mut civ_atlas_terrain::FineSurfaceSampler<'_>,
        direction: [f64; 3],
        leaf_edge_m: f64,
    ) -> Option<AtlasDisplayVertex> {
        let located = sampler.located_surface(direction).ok()?;
        let cells = source_corners(snapshot.fine_terrain(), located.source_face);
        let (bed_m, marine, lake, lake_surface_m) = atlas_display_bed(
            snapshot,
            &values.micro_detail,
            direction,
            (&located, cells),
            leaf_edge_m,
        );
        let [a, b, _] = located.weights;
        Some(AtlasDisplayVertex {
            marine: f32::from(marine),
            lake,
            lake_surface_m,
            ..values.climate.at(
                cells,
                [a as f32, b as f32],
                bed_m,
                direction[2].asin(),
                (
                    snapshot
                        .climate()
                        .fields()
                        .monthly_precipitation_mm_day()
                        .values(),
                    values.micro_detail.moisture_scale(direction, leaf_edge_m),
                ),
            )
        })
    }

    #[cfg(test)]
    pub(super) fn read(&self, direction: UnitVector3, level: u8) -> DetailReading {
        let Self::Formation(evaluator) = self else {
            unreachable!("Atlas picks read the installed mesh")
        };
        evaluator.read(direction, level).into()
    }
    pub(super) fn river_width_m(&self, reach: u32) -> Option<f32> {
        match self {
            Self::Formation(e) => e.river_width_m(reach),
            Self::Atlas { document, .. } => document
                .snapshot()
                .rivers()
                .get(reach as usize)
                .map(|r| r.width_m),
        }
    }
    pub(super) fn river_path(&self, reach: u32, depth: u8) -> Vec<Vec<UnitVector3>> {
        match self {
            Self::Formation(e) => e.river_path(reach, depth),
            Self::Atlas {
                document,
                rivers,
                values,
                ..
            } => rivers.path_pieces(document, &values.micro_detail, reach as usize, depth),
        }
    }
    #[cfg(test)]
    pub(super) fn river_reach_count(&self) -> usize {
        match self {
            Self::Formation(e) => e.river_reach_count(),
            Self::Atlas { document, .. } => document.snapshot().rivers().len(),
        }
    }
    #[cfg(test)]
    pub(super) fn value(&self, cell: CellId, sector: u8, path: &[u8]) -> DisplayElevation {
        match self {
            Self::Formation(e) => DisplayElevation {
                elevation_m: e.value(cell, sector, path).elevation_m,
            },
            Self::Atlas { document, .. } => DisplayElevation {
                elevation_m: document
                    .snapshot()
                    .sample_surface(
                        leaf_center(
                            super::amplified_mesh::descend_prefix(
                                self.sector_corners(cell, sector),
                                path,
                            )
                            .map(UnitVector3::components),
                        )
                        .components(),
                    )
                    .expect("valid leaf")
                    .bed_elevation_m as f32,
            },
        }
    }
}

/// Returns the unit centroid of the same three `corners` used by the installed leaf.
#[cfg(test)]
pub(super) fn leaf_center([a, b, c]: [[f64; 3]; 3]) -> UnitVector3 {
    UnitVector3::new(a[0] + b[0] + c[0], a[1] + b[1] + c[1], a[2] + b[2] + c[2])
        .expect("valid fan leaf has nonzero center")
}

/// Builds valley-guided meandered, Dyn鈥揕evin鈥揋regory (1987) 4-point smoothed, and
/// fine-shoreline-clipped polyline pieces for one Atlas river reach.
fn build_atlas_reach_path(
    document: &AtlasFieldDocument,
    micro_detail: &AtlasMicroDetail,
    reach_index: usize,
    tier: usize,
    [prev_dir, next_dir]: [Option<[f64; 3]>; 2],
) -> Vec<Vec<UnitVector3>> {
    let snapshot = document.snapshot();
    let river = &snapshot.rivers()[reach_index];
    let radius_m = snapshot.surface().radius().get();
    let from_water = document
        .water
        .get(river.from_cell as usize)
        .unwrap_or(SurfaceWaterKind::DryLand);
    let to_water = document
        .water
        .get(river.to_cell as usize)
        .unwrap_or(SurfaceWaterKind::DryLand);
    let is_overland =
        from_water == SurfaceWaterKind::DryLand && to_water == SurfaceWaterKind::DryLand;

    let seed = snapshot.fine_terrain().coarse_terrain().params().seed;
    let min_meander_arc_m = 0.5 * ATLAS_MEANDER_WAVELENGTH_PER_WIDTH * f64::from(river.width_m);
    let mut sampler = snapshot.fine_sampler();
    let mut sample = |direction, edge_m| {
        let located = sampler.located_surface(direction).ok()?;
        let cells = source_corners(snapshot.fine_terrain(), located.source_face);
        let (bed, marine, lake, lake_surface_m) =
            atlas_display_bed(snapshot, micro_detail, direction, (&located, cells), edge_m);
        Some((
            bed,
            display_water(bed, marine, (lake > 0.5).then_some(lake_surface_m)).0,
        ))
    };
    let controls = refine_reach_controls(
        river.endpoints,
        (radius_m, min_meander_arc_m),
        tier,
        |candidate, seg_arc_m, [level, segment, index], taper| {
            let Some((bed, water)) = sample(candidate, seg_arc_m) else {
                return f64::INFINITY;
            };
            let penalty = if is_overland && water != SurfaceWaterKind::DryLand {
                ATLAS_MEANDER_WATER_PENALTY_M
            } else {
                0.0
            };
            let jitter = ATLAS_MEANDER_JITTER_M
                * taper
                * hash_signed_unit(
                    seed,
                    river.from_cell,
                    river.to_cell,
                    level,
                    segment * 11 + index,
                );
            f64::from(bed) + penalty + jitter
        },
    );
    if controls.is_empty() {
        return Vec::new();
    }

    // One interpolatory pass preserves the selected valley points and junctions.
    let points = four_point_subdivide_sphere(&controls, prev_dir, next_dir);
    // The reach's mean segment arc keeps the spectral cutoff fixed across each
    // shoreline bracket, including its two endpoints and bisection samples.
    let clip_edge_m = points
        .windows(2)
        .map(|p| dot3(p[0], p[1]).clamp(-1.0, 1.0).acos())
        .sum::<f64>()
        * radius_m
        / (points.len() - 1) as f64;
    clip_reach_to_fine_shoreline(&points, from_water, to_water, |direction| {
        sample(direction, clip_edge_m).is_some_and(|(_, water)| water == SurfaceWaterKind::DryLand)
    })
}

/// Inserts valley-guided control points above half a hydraulic meander wavelength.
fn refine_reach_controls(
    [a, b]: [[f64; 3]; 2],
    (radius_m, min_meander_arc_m): (f64, f64),
    tier: usize,
    mut score: impl FnMut([f64; 3], f64, [u32; 3], f64) -> f64,
) -> Vec<[f64; 3]> {
    let chord_angle = dot3(a, b).clamp(-1.0, 1.0).acos();
    if chord_angle <= 1.0e-10 {
        return Vec::new();
    }
    let corridor_sin = (ATLAS_MEANDER_CORRIDOR * chord_angle).sin();
    let chord_normal = normalize_or(cross3(a, b), [0.0, 0.0, 1.0]);
    let meander_levels = (2 + tier).min(8);
    let mut pts = vec![a, b];
    let mut next = Vec::new();
    const CAND_FRACS: [f64; 7] = [-1.0, -0.66, -0.33, 0.0, 0.33, 0.66, 1.0];

    for level in 0..meander_levels {
        let taper = 0.72_f64.powi(level as i32);
        next.clear();
        next.reserve(pts.len() * 2 - 1);
        for (seg_idx, pair) in pts.windows(2).enumerate() {
            let [u, v] = [pair[0], pair[1]];
            next.push(u);
            let seg_angle = dot3(u, v).clamp(-1.0, 1.0).acos();
            let seg_arc_m = seg_angle * radius_m;
            if seg_arc_m < min_meander_arc_m {
                continue;
            }
            let mid = normalize_or([u[0] + v[0], u[1] + v[1], u[2] + v[2]], u);
            let perp = normalize_or(cross3(u, v), chord_normal);
            let amp = ATLAS_MEANDER_SINUOSITY * taper * seg_angle;
            let mut best_pt = mid;
            let mut best_score = f64::INFINITY;
            for (cand_idx, &frac) in CAND_FRACS.iter().enumerate() {
                let offset = frac * amp;
                let candidate = normalize_or(
                    std::array::from_fn(|axis| mid[axis] + offset * perp[axis]),
                    mid,
                );
                if dot3(candidate, chord_normal).abs() > corridor_sin {
                    continue;
                }
                let cost = score(
                    candidate,
                    seg_arc_m,
                    [level as u32, seg_idx as u32, cand_idx as u32],
                    taper,
                );
                if cost < best_score {
                    best_score = cost;
                    best_pt = candidate;
                }
            }
            next.push(best_pt);
        }
        next.push(b);
        if next.len() == pts.len() {
            break;
        }
        std::mem::swap(&mut pts, &mut next);
    }
    pts
}

/// Interpolatory 4-point Dyn鈥揕evin鈥揋regory (1987) subdivision on the unit sphere (`w = 1/16`).
fn four_point_subdivide_sphere(
    pts: &[[f64; 3]],
    prev_ghost: Option<[f64; 3]>,
    next_ghost: Option<[f64; 3]>,
) -> Vec<[f64; 3]> {
    let n = pts.len();
    if n < 2 {
        return pts.to_vec();
    }
    let reflect = |pivot: [f64; 3], other: [f64; 3]| -> [f64; 3] {
        let d = dot3(pivot, other);
        normalize_or(
            [
                2.0 * d * pivot[0] - other[0],
                2.0 * d * pivot[1] - other[1],
                2.0 * d * pivot[2] - other[2],
            ],
            pivot,
        )
    };
    // Place an external neighbor ghost at the same arc-length spacing as the adjacent local
    // sub-segment so uniform 4-point weights (`-1/16, 9/16, 9/16, -1/16`) never overshoot.
    let match_spacing = |pivot: [f64; 3], neighbor: [f64; 3], target: [f64; 3]| -> [f64; 3] {
        let step = dot3(pivot, neighbor).clamp(-1.0, 1.0).acos();
        let d = dot3(pivot, target);
        let raw_t = [
            target[0] - d * pivot[0],
            target[1] - d * pivot[1],
            target[2] - d * pivot[2],
        ];
        let t_norm = (raw_t[0] * raw_t[0] + raw_t[1] * raw_t[1] + raw_t[2] * raw_t[2]).sqrt();
        if t_norm <= 1.0e-12 || step <= 1.0e-12 {
            return reflect(pivot, neighbor);
        }
        let (s, c) = step.sin_cos();
        let inv = s / t_norm;
        normalize_or(
            [
                c * pivot[0] + inv * raw_t[0],
                c * pivot[1] + inv * raw_t[1],
                c * pivot[2] + inv * raw_t[2],
            ],
            pivot,
        )
    };
    let ghost_start = prev_ghost
        .map(|g| match_spacing(pts[0], pts[1], g))
        .unwrap_or_else(|| reflect(pts[0], pts[1]));
    let ghost_end = next_ghost
        .map(|g| match_spacing(pts[n - 1], pts[n - 2], g))
        .unwrap_or_else(|| reflect(pts[n - 1], pts[n - 2]));

    let mut out = Vec::with_capacity(n * 2 - 1);
    for i in 0..n - 1 {
        let p0 = if i == 0 { ghost_start } else { pts[i - 1] };
        let p1 = pts[i];
        let p2 = pts[i + 1];
        let p3 = if i + 2 < n { pts[i + 2] } else { ghost_end };
        out.push(p1);
        let mid = normalize_or(
            [
                0.5625 * (p1[0] + p2[0]) - 0.0625 * (p0[0] + p3[0]),
                0.5625 * (p1[1] + p2[1]) - 0.0625 * (p0[1] + p3[1]),
                0.5625 * (p1[2] + p2[2]) - 0.0625 * (p0[2] + p3[2]),
            ],
            p1,
        );
        out.push(mid);
    }
    out.push(pts[n - 1]);
    out
}

/// Clips a smoothed reach centreline to fine-scale dry land, bisecting shoreline crossings
/// so river mouths and lake outlets terminate accurately on the drawn fine water edge.
fn clip_reach_to_fine_shoreline(
    pts: &[[f64; 3]],
    from_water: SurfaceWaterKind,
    to_water: SurfaceWaterKind,
    mut is_dry: impl FnMut([f64; 3]) -> bool,
) -> Vec<Vec<UnitVector3>> {
    let to_unit = |p: [f64; 3]| UnitVector3::new(p[0], p[1], p[2]).ok();
    let dry_flags: Vec<bool> = pts.iter().copied().map(&mut is_dry).collect();

    // Inflow to ocean/lake: walk from upstream dry start and stop at the first fine shoreline crossing.
    if from_water == SurfaceWaterKind::DryLand && to_water != SurfaceWaterKind::DryLand {
        let Some(first_wet) = dry_flags.iter().position(|&d| !d) else {
            // If fine shoreline warping or delta aggradation pushed the target coarse water
            // site onto dry land, march forward along the arrival tangent (up to one chord
            // length) to meet and bisect the actual fine shoreline.
            let mut chain: Vec<UnitVector3> = pts.iter().filter_map(|&p| to_unit(p)).collect();
            if pts.len() >= 2 {
                let start = pts[0];
                let end = pts[pts.len() - 1];
                let prev = pts[pts.len() - 2];
                let chord = dot3(start, end).clamp(-1.0, 1.0).acos();
                let raw_tangent = [
                    end[0]
                        - prev[0]
                        - dot3([end[0] - prev[0], end[1] - prev[1], end[2] - prev[2]], end)
                            * end[0],
                    end[1]
                        - prev[1]
                        - dot3([end[0] - prev[0], end[1] - prev[1], end[2] - prev[2]], end)
                            * end[1],
                    end[2]
                        - prev[2]
                        - dot3([end[0] - prev[0], end[1] - prev[1], end[2] - prev[2]], end)
                            * end[2],
                ];
                let tangent = normalize_or(raw_tangent, [0.0, 0.0, 0.0]);
                let t_len = dot3(tangent, tangent);
                if chord > 1.0e-7 && t_len > 0.5 {
                    const EXTEND_STEPS: usize = 16;
                    let step = chord / EXTEND_STEPS as f64;
                    let mut last_dry = end;
                    for k in 1..=EXTEND_STEPS {
                        let angle = step * k as f64;
                        let (sa, ca) = angle.sin_cos();
                        let probe = normalize_or(
                            [
                                end[0] * ca + tangent[0] * sa,
                                end[1] * ca + tangent[1] * sa,
                                end[2] * ca + tangent[2] * sa,
                            ],
                            end,
                        );
                        if !is_dry(probe) {
                            let shore = bisect_display_shoreline(last_dry, probe, &mut is_dry);
                            if let Some(u) = to_unit(shore) {
                                chain.push(u);
                            }
                            break;
                        }
                        last_dry = probe;
                    }
                }
            }
            return if chain.len() >= 2 {
                vec![chain]
            } else {
                Vec::new()
            };
        };
        if first_wet == 0 {
            return Vec::new();
        }
        let mut chain: Vec<UnitVector3> = pts[..first_wet]
            .iter()
            .filter_map(|&p| to_unit(p))
            .collect();
        let shore = bisect_display_shoreline(pts[first_wet - 1], pts[first_wet], &mut is_dry);
        if let Some(u) = to_unit(shore) {
            chain.push(u);
        }
        return if chain.len() >= 2 {
            vec![chain]
        } else {
            Vec::new()
        };
    }

    // Outflow from lake to dry land: start at the last fine lake shoreline crossing.
    if from_water != SurfaceWaterKind::DryLand && to_water == SurfaceWaterKind::DryLand {
        let Some(last_wet) = dry_flags.iter().rposition(|&d| !d) else {
            let chain: Vec<UnitVector3> = pts.iter().filter_map(|&p| to_unit(p)).collect();
            return if chain.len() >= 2 {
                vec![chain]
            } else {
                Vec::new()
            };
        };
        if last_wet + 1 >= pts.len() {
            return Vec::new();
        }
        let mut chain = Vec::with_capacity(pts.len() - last_wet);
        let shore = bisect_display_shoreline(pts[last_wet + 1], pts[last_wet], &mut is_dry);
        if let Some(u) = to_unit(shore) {
            chain.push(u);
        }
        chain.extend(pts[last_wet + 1..].iter().filter_map(|&p| to_unit(p)));
        return if chain.len() >= 2 {
            vec![chain]
        } else {
            Vec::new()
        };
    }

    // Overland or water-to-water bridge: emit all contiguous fine-dry runs with bisected shorelines.
    let mut pieces = Vec::new();
    let mut current: Vec<UnitVector3> = Vec::new();
    for i in 0..pts.len() {
        if dry_flags[i] {
            if current.is_empty() && i > 0 && !dry_flags[i - 1] {
                if let Some(u) = to_unit(bisect_display_shoreline(pts[i], pts[i - 1], &mut is_dry))
                {
                    current.push(u);
                }
            }
            if let Some(u) = to_unit(pts[i]) {
                current.push(u);
            }
        } else if !current.is_empty() {
            if let Some(u) = to_unit(bisect_display_shoreline(pts[i - 1], pts[i], &mut is_dry)) {
                current.push(u);
            }
            if current.len() >= 2 {
                pieces.push(std::mem::take(&mut current));
            } else {
                current.clear();
            }
        }
    }
    if current.len() >= 2 {
        pieces.push(current);
    }
    pieces
}

fn bisect_display_shoreline(
    mut dry: [f64; 3],
    mut wet: [f64; 3],
    is_dry: &mut impl FnMut([f64; 3]) -> bool,
) -> [f64; 3] {
    for _ in 0..SHORELINE_BISECTION_STEPS {
        let mid = normalize_or(std::array::from_fn(|axis| dry[axis] + wet[axis]), dry);
        if is_dry(mid) {
            dry = mid;
        } else {
            wet = mid;
        }
    }
    dry
}

#[inline]
fn dot3(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[inline]
fn cross3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

#[inline]
fn normalize_or(v: [f64; 3], fallback: [f64; 3]) -> [f64; 3] {
    let len2 = dot3(v, v);
    if len2 > 1.0e-24 && len2.is_finite() {
        let inv = len2.sqrt().recip();
        [v[0] * inv, v[1] * inv, v[2] * inv]
    } else {
        fallback
    }
}

#[inline]
fn hash_signed_unit(seed: u32, from: u32, to: u32, level: u32, idx: u32) -> f64 {
    let mut h = seed
        ^ from.wrapping_mul(0x9E37_79B9)
        ^ to.wrapping_mul(0x85EB_CA6B)
        ^ level.wrapping_mul(0xC2B2_AE35)
        ^ idx.wrapping_mul(0x27D4_EB2D);
    h = (h ^ (h >> 16)).wrapping_mul(0x7FEB_352D);
    h = (h ^ (h >> 15)).wrapping_mul(0x846C_A68B);
    h ^= h >> 16;
    (h as f64 / (u32::MAX as f64)) * 2.0 - 1.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atlas_micro_detail_river_tiers_stop_at_half_wavelength_and_keep_junctions() {
        let direction = |angle: f64| [angle.cos(), angle.sin(), 0.0];
        let [start, junction, downstream] = [0.0, 0.08, 0.16].map(direction);
        let controls = |a, b, tier| {
            refine_reach_controls([a, b], (10_000.0, 40.0), tier, |candidate, _, _, _| {
                candidate[2].abs()
            })
        };
        let coarse = controls(start, junction, 0);
        let fine = controls(start, junction, 6);
        assert!(fine.len() > coarse.len());
        assert_eq!(fine, controls(start, junction, 3));
        let drawn = |control: &[[f64; 3]]| {
            let smoothed = four_point_subdivide_sphere(control, Some(start), Some(downstream));
            clip_reach_to_fine_shoreline(
                &smoothed,
                SurfaceWaterKind::DryLand,
                SurfaceWaterKind::DryLand,
                |_| true,
            )
        };
        let upstream = drawn(&fine);
        assert_eq!(upstream, drawn(&controls(start, junction, 6)));
        let downstream = drawn(&controls(junction, downstream, 6));
        assert_eq!(upstream[0].last(), downstream[0].first());
    }

    #[test]
    fn source_polygon_caps_cover_all_vertices_and_sector_conversion_is_checked() {
        assert_eq!(checked_sector_count(255).unwrap(), 255);
        assert!(checked_sector_count(256).is_err());
        // The lowest supported source size suffices for irregular 7+ edge polygons.
        // No water support, climate solve or second complete world is needed for this geometry risk.
        let terrain = civ_atlas_terrain::generate_terrain(
            &civ_atlas_terrain::TerrainParams {
                seed: 42,
                shape: civ_atlas_terrain::TerrainShape {
                    cells: 12_000,
                    ..Default::default()
                },
            },
            &|| false,
        )
        .unwrap();
        let directions = terrain
            .site_xyz()
            .chunks_exact(3)
            .map(|p| UnitVector3::new(f64::from(p[0]), f64::from(p[1]), f64::from(p[2])).unwrap())
            .collect::<Vec<_>>();
        let surface = crate::generators::spatial::build_source_voronoi_surface(
            crate::world::Meters::new(crate::world::natural::EARTH_WATER_REFERENCE_RADIUS_M)
                .unwrap(),
            &directions,
            terrain.site_triangles(),
            &mut || false,
        )
        .unwrap();
        let caps = source_cell_caps(&surface);
        let cell = surface
            .cells()
            .iter()
            .find(|cell| cell.boundary_vertices.len() > 6)
            .unwrap();
        assert!(checked_sector_count(cell.boundary_vertices.len()).unwrap() > 6);
        for vertex in &cell.boundary_vertices {
            assert!(
                super::super::amplified_mesh::angle_between(
                    cell.centroid,
                    surface.vertices()[vertex.raw() as usize].position
                ) <= caps[cell.id.raw() as usize]
            );
        }
        let source = crate::view::SphericalPresentationSource::new(
            crate::world::RootSeed::new(42),
            crate::world::spatial::SurfaceRef::for_spherical(&surface),
            crate::engine::BuildResultHash::new([42; 32]),
            1,
        );
        let locator = SphericalEntityLocator::new(source, &surface).unwrap();
        assert_eq!(locator.locate_cell(cell.site), Some(cell.id));
    }
}
