//! M4: Natural geographic regions (~900), climate-constrained ecological cultures,
//! and Boulding-decay sovereign polities on truth layer T.
//!
//! Provenance:
//! - Natural regions & cellular border normalization: `Civ Atlas` `regions.ts` (`4b66a21`),
//!   `Azgaar` `states-generator.ts:normalize` (`d28e477`), Bridson (2007) / Wei (2008).
//! - Climate acclimatization barrier & ecological archetypes: Turchin, Adams & Hall (2006),
//!   *J. World-Systems Research* 12(2), 219–229; `Civ Atlas` `cultures.ts`; `Azgaar` `cultures-generator.ts`.
//! - Exponential distance decay & territorial value gating: Boulding, K. E. (1962),
//!   *Conflict and Defense* (Loss-of-Strength Gradient); `Civ Atlas` `polities.ts`.
//! - Adjacent territory contrast: Welsh & Powell (1967) greedy graph coloring.

use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap, VecDeque};

use thiserror::Error;

use crate::engine::BuildCancellation;
use crate::world::human::constants::{
    CIVILIZATION_PALETTE_SLOTS, CULTURE_CLIMATE_DOUBLING_STEP_C, CULTURE_CLIMATE_TOLERANCE_C,
    CULTURE_HEARTH_AREA_PER_CULTURE_KM2, CULTURE_HEARTH_MIN_HABITABILITY,
    CULTURE_HEARTH_MIN_SPACING_KM, CULTURE_MAX_EXPANSION_COST_KM, CULTURE_SETTLED_MIN_HABITABILITY,
    LAKE_UNFROZEN_MIN_MAT_C, MAJOR_RIVER_DISCHARGE_M3_S, POLITY_AREA_PER_CAPITAL_KM2,
    POLITY_CAPITAL_MIN_HABITABILITY, POLITY_CAPITAL_MIN_SPACING_KM, POLITY_FOREIGN_CULTURE_PENALTY,
    POLITY_MAX_GOVERNANCE_COST_KM, POLITY_MIN_CLAIM_VALUE_PER_REACH, POLITY_REACH_KM,
    REGION_BASE_RADIUS_KM, REGION_BIOME_CHANGE_PENALTY, REGION_MAJOR_RIVER_PENALTY,
    REGION_NARROW_STRAIT_MAX_STEPS, REGION_NORMALIZE_PASSES, REGION_RADIUS_SCALE_MAX,
    REGION_RADIUS_SCALE_MIN, REGION_SEA_HOP_MAX_STEPS, SETTLEMENT_HABITABILITY_SATURATION,
    SETTLEMENT_JITTER_MAX, SETTLEMENT_JITTER_MIN,
};
use crate::world::human::{
    classify_culture_archetype, ocean_cell_is_ice_free, CivilizationSnapshot,
    CivilizationValidationError, Culture, CultureArchetype, CultureId, HabitatSnapshot,
    HumanGeographyMode, NaturalRegion, Polity, PolityId, RegionId,
};
use crate::world::natural::{
    climatological_annual_total_mm, climatological_monthly_mean, AtlasTerrainSnapshot,
    LandOceanKind,
};
use crate::world::spatial::{central_angle, SphericalSurfaceSnapshot};
use crate::world::CellId;

const REGION_SEED_SALT: u64 = 0x5245_4749_4F4E_4D34;
const CULTURE_SEED_SALT: u64 = 0x4355_4C54_5552_4D34;
const POLITY_SEED_SALT: u64 = 0x504F_4C49_5459_4D34;

/// Errors returned while generating the M4 [`CivilizationSnapshot`].
#[derive(Debug, Error)]
pub enum CivilizationGenerationError {
    /// Generation stopped because the caller cancelled the build.
    #[error("civilization generation cancelled")]
    Cancelled,
    /// Produced snapshot failed domain or cross-layer validation.
    #[error("civilization snapshot validation failed: {0}")]
    Validation(#[from] CivilizationValidationError),
}

/// Pure M4 generator reading validated [`AtlasTerrainSnapshot`] and M1 [`HabitatSnapshot`].
pub struct CivilizationGenerator;

impl CivilizationGenerator {
    /// Generates natural geographic regions, climate-constrained cultures, and sovereign
    /// polities on truth layer T (or an empty snapshot in [`HumanGeographyMode::Geographic`]).
    ///
    /// # Errors
    ///
    /// Returns [`CivilizationGenerationError::Cancelled`] on cancellation, or
    /// [`CivilizationGenerationError::Validation`] if any cross-layer invariant fails.
    pub fn generate(
        atlas: &AtlasTerrainSnapshot,
        habitat: &HabitatSnapshot,
        mode: HumanGeographyMode,
        root_seed: u64,
        cancellation: &BuildCancellation,
    ) -> Result<CivilizationSnapshot, CivilizationGenerationError> {
        if cancellation.is_cancelled() {
            return Err(CivilizationGenerationError::Cancelled);
        }
        let surface = atlas.surface();
        let cell_count = surface.cells().len();
        if mode == HumanGeographyMode::Geographic {
            let snap = CivilizationSnapshot::try_new_geographic(
                *atlas.fingerprint(),
                *habitat.fingerprint(),
                cell_count,
            )?;
            snap.validate_against(atlas, habitat)?;
            return Ok(snap);
        }

        let region_result = build_natural_regions(
            atlas,
            habitat,
            root_seed,
            REGION_BASE_RADIUS_KM,
            cancellation,
        )?;
        if cancellation.is_cancelled() {
            return Err(CivilizationGenerationError::Cancelled);
        }

        let mut regions = region_result.regions;
        let region_adj = &region_result.region_adj;
        let cultures = expand_cultures(
            surface,
            &mut regions,
            region_adj,
            &region_result.coastal_fraction,
            &region_result.landmass_region_counts,
            &region_result.cell_is_harbor,
            &region_result.cell_has_major_river,
            root_seed,
        );
        if cancellation.is_cancelled() {
            return Err(CivilizationGenerationError::Cancelled);
        }

        let polities = expand_polities(
            surface,
            habitat,
            &mut regions,
            &cultures,
            region_adj,
            &region_result.cell_region,
            &region_result.cell_is_harbor,
            root_seed,
        );
        if cancellation.is_cancelled() {
            return Err(CivilizationGenerationError::Cancelled);
        }

        let snapshot = CivilizationSnapshot::try_new(
            mode,
            *atlas.fingerprint(),
            *habitat.fingerprint(),
            regions,
            cultures,
            polities,
            region_result.cell_region,
        )?;
        snapshot.validate_against(atlas, habitat)?;
        Ok(snapshot)
    }
}

/// Directed adjacency entry in the M4 region graph (land border or coastal sea hop).
#[derive(Debug, Clone, Copy)]
struct RegionNeighbor {
    to: usize,
    /// Terrain-weighted or sea-distance traversal cost in km equivalent.
    cost_km: f64,
    /// `0` for direct land border; `1..=REGION_SEA_HOP_MAX_STEPS` for ocean crossing hops.
    sea_steps: u8,
}

struct NaturalRegionsOutput {
    regions: Vec<NaturalRegion>,
    cell_region: Vec<Option<RegionId>>,
    region_adj: Vec<Vec<RegionNeighbor>>,
    coastal_fraction: Vec<f32>,
    landmass_region_counts: Vec<usize>,
    cell_is_harbor: Vec<bool>,
    cell_has_major_river: Vec<bool>,
}

/// Phase 1: Variable-radius geodesic Poisson region seeding + terrain/river/biome crystal growth
/// + 2-pass Azgaar border normalization + strict single-component connectedness repair.
fn build_natural_regions(
    atlas: &AtlasTerrainSnapshot,
    habitat: &HabitatSnapshot,
    root_seed: u64,
    base_radius_km: f64,
    cancellation: &BuildCancellation,
) -> Result<NaturalRegionsOutput, CivilizationGenerationError> {
    let surface = atlas.surface();
    let cells = surface.cells();
    let edges = surface.edges();
    let n = cells.len();
    let m = edges.len();
    let hab = habitat.habitability();
    let edge_cost = habitat.land_edge_cost();
    let biomes = atlas.potential_biomes();
    let exposed = atlas.fields().exposed_elevation_m();
    let land_ocean = atlas.fields().land_ocean();
    let climate = atlas.climate().fields();
    let air_temp = climate.monthly_air_temperature_c().values();
    let sst = climate.monthly_sea_surface_temperature_c().values();
    let precip = climate.monthly_precipitation_mm_day().values();

    // Mark major-river canonical edges and cells for river-bounded region crystal growth.
    let mut edge_is_major_river = vec![false; m];
    let mut cell_has_major_river = vec![false; n];
    for reach in atlas.rivers() {
        if reach.mean_discharge_m3_s < MAJOR_RIVER_DISCHARGE_M3_S {
            continue;
        }
        let u = reach.from_cell as usize;
        let v = reach.to_cell as usize;
        if u >= n || v >= n {
            continue;
        }
        cell_has_major_river[u] = true;
        for &eid in &cells[u].boundary_edges {
            let ei = eid.raw() as usize;
            let e = &edges[ei];
            let other = if e.cells[0].raw() as usize == u {
                e.cells[1].raw() as usize
            } else {
                e.cells[0].raw() as usize
            };
            if other == v {
                edge_is_major_river[ei] = true;
                break;
            }
        }
    }

    // Build compact CSR traversable land adjacency with physical distance and growth cost.
    let mut deg = vec![0u32; n];
    let mut is_traversable_land = vec![false; n];
    for (ei, edge) in edges.iter().enumerate() {
        if !edge_cost[ei].is_finite() {
            continue;
        }
        let u = edge.cells[0].raw() as usize;
        let v = edge.cells[1].raw() as usize;
        deg[u] += 1;
        deg[v] += 1;
        is_traversable_land[u] = true;
        is_traversable_land[v] = true;
    }
    // Include isolated single-cell habitable islands (`hab > 0` with 0 land edges).
    for i in 0..n {
        if !is_traversable_land[i] && hab[i] > 0.0 {
            is_traversable_land[i] = true;
        }
    }

    let mut adj_offsets = Vec::with_capacity(n + 1);
    let mut total_dir = 0u32;
    adj_offsets.push(0);
    for &d in &deg {
        total_dir += d;
        adj_offsets.push(total_dir);
    }
    let mut cursor = adj_offsets[..n].to_vec();
    let mut adj_nb = vec![0u32; total_dir as usize];
    let mut adj_dist_km = vec![0.0_f64; total_dir as usize];
    let mut adj_growth_cost = vec![0.0_f64; total_dir as usize];
    let mut adj_static_cost = vec![0.0_f64; total_dir as usize];

    for (ei, edge) in edges.iter().enumerate() {
        if !edge_cost[ei].is_finite() {
            continue;
        }
        let u = edge.cells[0].raw() as usize;
        let v = edge.cells[1].raw() as usize;
        let dist_km = edge.center_distance.get() / 1_000.0;
        let static_cost = f64::from(edge_cost[ei]);
        let river_mult = if edge_is_major_river[ei] {
            REGION_MAJOR_RIVER_PENALTY
        } else {
            1.0
        };
        let biome_mult = if biomes[u] != biomes[v] {
            REGION_BIOME_CHANGE_PENALTY
        } else {
            1.0
        };
        let growth_cost = static_cost * river_mult * biome_mult;

        let su = cursor[u] as usize;
        adj_nb[su] = v as u32;
        adj_dist_km[su] = dist_km;
        adj_growth_cost[su] = growth_cost;
        adj_static_cost[su] = static_cost;
        cursor[u] += 1;

        let sv = cursor[v] as usize;
        adj_nb[sv] = u as u32;
        adj_dist_km[sv] = dist_km;
        adj_growth_cost[sv] = growth_cost;
        adj_static_cost[sv] = static_cost;
        cursor[v] += 1;
    }

    // Connected landmass components over traversable land.
    let mut cell_comp = vec![u32::MAX; n];
    let mut comp_best_cell: Vec<(usize, f32)> = Vec::new();
    let mut queue = VecDeque::new();
    for start in 0..n {
        if !is_traversable_land[start] || cell_comp[start] != u32::MAX {
            continue;
        }
        let cid = comp_best_cell.len() as u32;
        cell_comp[start] = cid;
        queue.push_back(start);
        let mut best = (start, hab[start]);
        while let Some(u) = queue.pop_front() {
            let hu = hab[u];
            if hu > best.1 || (hu == best.1 && u < best.0) {
                best = (u, hu);
            }
            let s0 = adj_offsets[u] as usize;
            let s1 = adj_offsets[u + 1] as usize;
            for &nb in &adj_nb[s0..s1] {
                let v = nb as usize;
                if cell_comp[v] == u32::MAX {
                    cell_comp[v] = cid;
                    queue.push_back(v);
                }
            }
        }
        comp_best_cell.push(best);
    }

    // Symmetric variable-radius geodesic Poisson region seed placement.
    let mut candidates: Vec<(usize, f64)> = Vec::new();
    for i in 0..n {
        if is_traversable_land[i] {
            let score = (f64::from(hab[i]) + 5.0)
                * deterministic_jitter(root_seed ^ REGION_SEED_SALT, i as u64);
            candidates.push((i, score));
        }
    }
    candidates.sort_by(|&(ia, sa), &(ib, sb)| sb.total_cmp(&sa).then_with(|| ia.cmp(&ib)));

    let max_radius_km = base_radius_km * REGION_RADIUS_SCALE_MAX;
    let mut blocked = vec![false; n];
    let mut nearest_dist = vec![f64::INFINITY; n];
    let mut local_dist = vec![f64::INFINITY; n];
    let mut touched = Vec::new();
    let mut heap: BinaryHeap<MinCostNode> = BinaryHeap::new();
    let mut seed_cells: Vec<usize> = Vec::new();
    let mut comp_seeded = vec![false; comp_best_cell.len()];

    for &(cell_idx, _) in &candidates {
        if cancellation.is_cancelled() {
            return Err(CivilizationGenerationError::Cancelled);
        }
        let r_i = region_spacing_radius_km(hab[cell_idx], base_radius_km);
        if blocked[cell_idx] || nearest_dist[cell_idx] < r_i {
            continue;
        }
        mark_poisson_exclusion(
            cell_idx,
            r_i,
            max_radius_km,
            &adj_offsets,
            &adj_nb,
            &adj_dist_km,
            &mut blocked,
            &mut nearest_dist,
            &mut local_dist,
            &mut touched,
            &mut heap,
        );
        seed_cells.push(cell_idx);
        let cid = cell_comp[cell_idx] as usize;
        comp_seeded[cid] = true;
    }

    // Guarantee every traversable landmass component hosts at least 1 region seed.
    for (cid, &(best_cell, _)) in comp_best_cell.iter().enumerate() {
        if !comp_seeded[cid] {
            seed_cells.push(best_cell);
        }
    }
    seed_cells.sort_unstable();
    let region_count = seed_cells.len();

    // Multi-source terrain/river/biome crystal growth from all region seeds.
    let mut cell_owner = vec![usize::MAX; n];
    let mut cell_cost = vec![f64::INFINITY; n];
    let mut vor_heap: BinaryHeap<VoronoiState> = BinaryHeap::with_capacity(region_count * 4);
    let mut is_seed_cell = vec![false; n];
    for (ri, &sc) in seed_cells.iter().enumerate() {
        is_seed_cell[sc] = true;
        cell_owner[sc] = ri;
        cell_cost[sc] = 0.0;
        vor_heap.push(VoronoiState {
            cost: 0.0,
            owner: ri,
            node: sc,
        });
    }
    while let Some(VoronoiState { cost, owner, node }) = vor_heap.pop() {
        if cost > cell_cost[node] || (cost == cell_cost[node] && owner > cell_owner[node]) {
            continue;
        }
        let s0 = adj_offsets[node] as usize;
        let s1 = adj_offsets[node + 1] as usize;
        for pos in s0..s1 {
            let nb = adj_nb[pos] as usize;
            let nc = cost + adj_growth_cost[pos];
            if nc < cell_cost[nb] || (nc == cell_cost[nb] && owner < cell_owner[nb]) {
                cell_cost[nb] = nc;
                cell_owner[nb] = owner;
                vor_heap.push(VoronoiState {
                    cost: nc,
                    owner,
                    node: nb,
                });
            }
        }
    }

    // Azgaar cellular border normalization (`REGION_NORMALIZE_PASSES` passes).
    let mut counts: Vec<(usize, u32)> = Vec::with_capacity(8);
    for _ in 0..REGION_NORMALIZE_PASSES {
        let prev = cell_owner.clone();
        for i in 0..n {
            let own = prev[i];
            if own == usize::MAX || is_seed_cell[i] {
                continue;
            }
            counts.clear();
            let mut own_nb = 0u32;
            let s0 = adj_offsets[i] as usize;
            let s1 = adj_offsets[i + 1] as usize;
            for &nb_u32 in &adj_nb[s0..s1] {
                let nb_own = prev[nb_u32 as usize];
                if nb_own == usize::MAX {
                    continue;
                }
                if nb_own == own {
                    own_nb += 1;
                } else if let Some(entry) = counts.iter_mut().find(|(r, _)| *r == nb_own) {
                    entry.1 += 1;
                } else {
                    counts.push((nb_own, 1));
                }
            }
            if own_nb <= 2 {
                if let Some(&(best_foreign, best_cnt)) = counts
                    .iter()
                    .max_by(|&(ra, ca), &(rb, cb)| ca.cmp(cb).then_with(|| rb.cmp(ra)))
                {
                    if best_cnt >= 2 && best_cnt > own_nb {
                        cell_owner[i] = best_foreign;
                    }
                }
            }
        }
    }

    // Guarantee every natural region is a strictly single connected component containing its seed.
    repair_disconnected_region_fragments(
        region_count,
        &seed_cells,
        &adj_offsets,
        &adj_nb,
        &mut cell_owner,
    );

    // Precompute per-cell ocean/lake/harbor flags for region physical aggregation.
    let mut is_ice_free_ocean = vec![false; n];
    for i in 0..n {
        if land_ocean.get(i) == Some(LandOceanKind::Ocean) && ocean_cell_is_ice_free(&sst[i]) {
            is_ice_free_ocean[i] = true;
        }
    }
    let mut cell_is_coastal = vec![false; n];
    let mut cell_is_harbor = vec![false; n];
    let mut cell_has_unfrozen_lake = vec![false; n];
    for i in 0..n {
        if cell_owner[i] == usize::MAX {
            continue;
        }
        let mut ocean_n = 0u32;
        let mut unfrozen_ocean = false;
        let mut has_lake = atlas.cell_lake_id(i).is_some();
        for &eid in &cells[i].boundary_edges {
            let e = &edges[eid.raw() as usize];
            let nb = if e.cells[0].raw() as usize == i {
                e.cells[1].raw() as usize
            } else {
                e.cells[0].raw() as usize
            };
            if land_ocean.get(nb) == Some(LandOceanKind::Ocean) {
                ocean_n += 1;
                unfrozen_ocean |= is_ice_free_ocean[nb];
            } else if atlas.cell_lake_id(nb).is_some() {
                has_lake = true;
            }
        }
        cell_is_coastal[i] = unfrozen_ocean;
        cell_is_harbor[i] = unfrozen_ocean && ocean_n == 1;
        let mat = climatological_monthly_mean(&air_temp[i]);
        cell_has_unfrozen_lake[i] = has_lake && mat > LAKE_UNFROZEN_MIN_MAT_C;
    }

    // Aggregate physical properties per natural region.
    let mut r_cells = vec![0u32; region_count];
    let mut r_coastal_cells = vec![0u32; region_count];
    let mut r_area = vec![0.0_f64; region_count];
    let mut r_hab_area = vec![0.0_f64; region_count];
    let mut r_temp_area = vec![0.0_f64; region_count];
    let mut r_precip_area = vec![0.0_f64; region_count];
    let mut r_elev_area = vec![0.0_f64; region_count];
    let mut r_biome_area = vec![[0.0_f64; 9]; region_count];
    let mut r_coastal = vec![false; region_count];
    let mut r_harbor = vec![false; region_count];
    let mut r_major_river = vec![false; region_count];
    let mut r_lake = vec![false; region_count];

    for i in 0..n {
        let ri = cell_owner[i];
        if ri == usize::MAX {
            continue;
        }
        let area_km2 = cells[i].area.get() / 1_000_000.0;
        let mat = f64::from(climatological_monthly_mean(&air_temp[i]));
        let map = climatological_annual_total_mm(&precip[i]);
        let elev = f64::from(exposed[i]);
        r_cells[ri] += 1;
        if cell_is_coastal[i] {
            r_coastal_cells[ri] += 1;
            r_coastal[ri] = true;
        }
        r_harbor[ri] |= cell_is_harbor[i];
        r_major_river[ri] |= cell_has_major_river[i];
        r_lake[ri] |= cell_has_unfrozen_lake[i];
        r_area[ri] += area_km2;
        r_hab_area[ri] += f64::from(hab[i]) * area_km2;
        r_temp_area[ri] += mat * area_km2;
        r_precip_area[ri] += map * area_km2;
        r_elev_area[ri] += elev * area_km2;
        let b = (biomes[i] as usize).min(8);
        r_biome_area[ri][b] += area_km2;
    }

    let mut landmass_region_counts = vec![0usize; comp_best_cell.len()];
    for &sc in &seed_cells {
        landmass_region_counts[cell_comp[sc] as usize] += 1;
    }

    let mut regions = Vec::with_capacity(region_count);
    let mut coastal_fraction = Vec::with_capacity(region_count);
    let mut reg_landmass_counts = Vec::with_capacity(region_count);
    for ri in 0..region_count {
        let area = r_area[ri].max(1e-6);
        let dominant_biome = r_biome_area[ri]
            .iter()
            .enumerate()
            .max_by(|&(ia, a), &(ib, b)| a.total_cmp(b).then_with(|| ib.cmp(&ia)))
            .map_or(0u32, |(idx, _)| idx as u32);
        let sc = seed_cells[ri];
        let comp = cell_comp[sc];
        regions.push(NaturalRegion {
            id: RegionId::new(ri as u32),
            seed_cell: CellId::from_raw(sc as u32),
            landmass_component: comp,
            cell_count: r_cells[ri],
            area_km2: area as f32,
            total_habitability_area: r_hab_area[ri] as f32,
            mean_habitability: (r_hab_area[ri] / area) as f32,
            mean_annual_temp_c: (r_temp_area[ri] / area) as f32,
            mean_annual_precip_mm: (r_precip_area[ri] / area) as f32,
            mean_elevation_m: (r_elev_area[ri] / area) as f32,
            dominant_biome,
            is_coastal: r_coastal[ri],
            has_natural_harbor: r_harbor[ri],
            has_major_river: r_major_river[ri],
            has_unfrozen_lake: r_lake[ri],
            culture_id: None,
            polity_id: None,
        });
        coastal_fraction.push(r_coastal_cells[ri] as f32 / r_cells[ri].max(1) as f32);
        reg_landmass_counts.push(landmass_region_counts[comp as usize]);
    }

    // Build region adjacency graph:
    // 1. Direct land border edges weighted by Mehlhorn terrain cost `min(d[u] + static_cost(e) + d[v])`.
    let mut land_pairs: HashMap<(usize, usize), f64> = HashMap::new();
    for u in 0..n {
        let ru = cell_owner[u];
        if ru == usize::MAX {
            continue;
        }
        let s0 = adj_offsets[u] as usize;
        let s1 = adj_offsets[u + 1] as usize;
        for pos in s0..s1 {
            let v = adj_nb[pos] as usize;
            let rv = cell_owner[v];
            if rv == usize::MAX || ru >= rv {
                continue;
            }
            let pair_cost = (cell_cost[u] + adj_static_cost[pos] + cell_cost[v]).max(1.0);
            land_pairs
                .entry((ru, rv))
                .and_modify(|cur| *cur = cur.min(pair_cost))
                .or_insert(pair_cost);
        }
    }

    // 2. Bounded ice-free ocean multi-source BFS connecting coastal regions across straits & bays.
    let mut sea_owner = vec![usize::MAX; n];
    let mut sea_steps = vec![u8::MAX; n];
    let mut sea_q: VecDeque<usize> = VecDeque::new();
    for i in 0..n {
        if !is_ice_free_ocean[i] {
            continue;
        }
        let mut best_reg = usize::MAX;
        for &eid in &cells[i].boundary_edges {
            let e = &edges[eid.raw() as usize];
            let nb = if e.cells[0].raw() as usize == i {
                e.cells[1].raw() as usize
            } else {
                e.cells[0].raw() as usize
            };
            let r_nb = cell_owner[nb];
            if r_nb != usize::MAX && r_nb < best_reg {
                best_reg = r_nb;
            }
        }
        if best_reg != usize::MAX {
            sea_owner[i] = best_reg;
            sea_steps[i] = 1;
            sea_q.push_back(i);
        }
    }

    let mut sea_pairs: HashMap<(usize, usize), u8> = HashMap::new();
    let mut record_sea = |ra: usize, rb: usize, steps: u8| {
        if ra == rb || steps == 0 || steps > REGION_SEA_HOP_MAX_STEPS {
            return;
        }
        let key = if ra < rb { (ra, rb) } else { (rb, ra) };
        sea_pairs
            .entry(key)
            .and_modify(|s| *s = (*s).min(steps))
            .or_insert(steps);
    };

    // Single-ocean-cell narrow straits where two coastal regions touch the exact same ocean cell.
    for i in 0..n {
        if !is_ice_free_ocean[i] {
            continue;
        }
        let mut touching: Vec<usize> = Vec::new();
        for &eid in &cells[i].boundary_edges {
            let e = &edges[eid.raw() as usize];
            let nb = if e.cells[0].raw() as usize == i {
                e.cells[1].raw() as usize
            } else {
                e.cells[0].raw() as usize
            };
            let r_nb = cell_owner[nb];
            if r_nb != usize::MAX && !touching.contains(&r_nb) {
                touching.push(r_nb);
            }
        }
        for a in 0..touching.len() {
            for b in (a + 1)..touching.len() {
                record_sea(touching[a], touching[b], 1);
            }
        }
    }

    while let Some(u) = sea_q.pop_front() {
        let su = sea_steps[u];
        let own_u = sea_owner[u];
        for &eid in &cells[u].boundary_edges {
            let e = &edges[eid.raw() as usize];
            let v = if e.cells[0].raw() as usize == u {
                e.cells[1].raw() as usize
            } else {
                e.cells[0].raw() as usize
            };
            if !is_ice_free_ocean[v] {
                continue;
            }
            if sea_owner[v] == usize::MAX {
                if su < REGION_SEA_HOP_MAX_STEPS {
                    sea_owner[v] = own_u;
                    sea_steps[v] = su + 1;
                    sea_q.push_back(v);
                }
            } else if sea_owner[v] != own_u {
                let combined = su.saturating_add(sea_steps[v]);
                if combined <= REGION_SEA_HOP_MAX_STEPS {
                    record_sea(own_u, sea_owner[v], combined);
                }
            }
        }
    }

    let radius_km = surface.radius().get() / 1_000.0;
    let mut region_adj: Vec<Vec<RegionNeighbor>> = vec![Vec::new(); region_count];
    for (&(ra, rb), &cost) in &land_pairs {
        region_adj[ra].push(RegionNeighbor {
            to: rb,
            cost_km: cost,
            sea_steps: 0,
        });
        region_adj[rb].push(RegionNeighbor {
            to: ra,
            cost_km: cost,
            sea_steps: 0,
        });
    }
    for (&(ra, rb), &steps) in &sea_pairs {
        if land_pairs.contains_key(&(ra, rb)) {
            continue;
        }
        let dir_a = cells[seed_cells[ra]].centroid;
        let dir_b = cells[seed_cells[rb]].centroid;
        let sea_km = (central_angle(dir_a, dir_b) * radius_km).max(100.0);
        region_adj[ra].push(RegionNeighbor {
            to: rb,
            cost_km: sea_km,
            sea_steps: steps,
        });
        region_adj[rb].push(RegionNeighbor {
            to: ra,
            cost_km: sea_km,
            sea_steps: steps,
        });
    }
    for list in &mut region_adj {
        list.sort_unstable_by_key(|nb| (nb.to, nb.sea_steps));
    }

    let cell_region = cell_owner
        .into_iter()
        .map(|o| (o != usize::MAX).then(|| RegionId::new(o as u32)))
        .collect();

    Ok(NaturalRegionsOutput {
        regions,
        cell_region,
        region_adj,
        coastal_fraction,
        landmass_region_counts: reg_landmass_counts,
        cell_is_harbor,
        cell_has_major_river,
    })
}

/// Phase 2: Climate-constrained ecological culture hearth seeding, expansion, and graph coloring.
#[allow(clippy::too_many_arguments)]
fn expand_cultures(
    surface: &SphericalSurfaceSnapshot,
    regions: &mut [NaturalRegion],
    region_adj: &[Vec<RegionNeighbor>],
    coastal_fraction: &[f32],
    landmass_region_counts: &[usize],
    cell_is_harbor: &[bool],
    cell_has_major_river: &[bool],
    root_seed: u64,
) -> Vec<Culture> {
    let r_count = regions.len();
    if r_count == 0 {
        return Vec::new();
    }
    let cells = surface.cells();
    let radius_km = surface.radius().get() / 1_000.0;

    // Total habitable land area determines global target culture count (~16..=26 on Earth scale).
    let habitable_area_km2: f64 = regions
        .iter()
        .filter(|r| r.mean_habitability >= CULTURE_SETTLED_MIN_HABITABILITY)
        .map(|r| f64::from(r.area_km2))
        .sum();
    let target_cultures =
        ((habitable_area_km2 / CULTURE_HEARTH_AREA_PER_CULTURE_KM2).round() as usize).clamp(6, 32);

    // Rank eligible cradle regions by carrying capacity * deterministic jitter.
    let mut ranked: Vec<(usize, f64)> = regions
        .iter()
        .enumerate()
        .filter(|(_, r)| r.mean_habitability >= CULTURE_HEARTH_MIN_HABITABILITY)
        .map(|(ri, r)| {
            let score = f64::from(r.total_habitability_area)
                * deterministic_jitter(root_seed ^ CULTURE_SEED_SALT, ri as u64);
            (ri, score)
        })
        .collect();
    ranked.sort_by(|&(ia, sa), &(ib, sb)| sb.total_cmp(&sa).then_with(|| ia.cmp(&ib)));

    let mut hearths: Vec<usize> = Vec::with_capacity(target_cultures);
    let mut spacing = CULTURE_HEARTH_MIN_SPACING_KM;
    for _ in 0..4 {
        for &(ri, _) in &ranked {
            if hearths.len() >= target_cultures {
                break;
            }
            if hearths.contains(&ri) {
                continue;
            }
            let dir = cells[regions[ri].seed_cell.raw() as usize].centroid;
            let too_close = hearths.iter().any(|&other| {
                let o_dir = cells[regions[other].seed_cell.raw() as usize].centroid;
                central_angle(dir, o_dir) * radius_km < spacing
            });
            if !too_close {
                hearths.push(ri);
            }
        }
        if hearths.len() >= target_cultures {
            break;
        }
        spacing *= 0.8;
    }

    // Ensure every major continental landmass (>= 12 regions) with an eligible cradle hosts >= 1 culture.
    let mut comp_has_hearth: HashMap<u32, bool> = HashMap::new();
    for &h in &hearths {
        comp_has_hearth.insert(regions[h].landmass_component, true);
    }
    for &(ri, _) in &ranked {
        let comp = regions[ri].landmass_component;
        if landmass_region_counts[ri] >= 12 && !comp_has_hearth.contains_key(&comp) {
            hearths.push(ri);
            comp_has_hearth.insert(comp, true);
        }
    }
    hearths.sort_unstable();

    let culture_count = hearths.len();
    if culture_count == 0 {
        return Vec::new();
    }

    let mut archetypes = Vec::with_capacity(culture_count);
    let mut hearth_temps = Vec::with_capacity(culture_count);
    for &hr in &hearths {
        let reg = &regions[hr];
        let seed_idx = reg.seed_cell.raw() as usize;
        archetypes.push(classify_culture_archetype(
            reg.dominant_biome,
            reg.mean_elevation_m,
            reg.mean_annual_precip_mm,
            reg.is_coastal,
            coastal_fraction[hr],
            cell_is_harbor[seed_idx],
            cell_has_major_river[seed_idx],
            reg.has_unfrozen_lake,
            landmass_region_counts[hr],
        ));
        hearth_temps.push(f64::from(reg.mean_annual_temp_c));
    }

    // Multi-source Dijkstra over region graph with climate acclimatization + archetype affinities.
    let mut dist = vec![f64::INFINITY; r_count];
    let mut owner = vec![usize::MAX; r_count];
    let mut heap: BinaryHeap<VoronoiState> = BinaryHeap::with_capacity(r_count * 2);
    for (ci, &hr) in hearths.iter().enumerate() {
        dist[hr] = 0.0;
        owner[hr] = ci;
        heap.push(VoronoiState {
            cost: 0.0,
            owner: ci,
            node: hr,
        });
    }

    while let Some(VoronoiState {
        cost,
        owner: ci,
        node: u,
    }) = heap.pop()
    {
        if cost > dist[u] || (cost == dist[u] && ci > owner[u]) {
            continue;
        }
        let arch = archetypes[ci];
        let t_hearth = hearth_temps[ci];
        for nb in &region_adj[u] {
            let step = culture_step_cost(arch, t_hearth, &regions[nb.to], *nb);
            if !step.is_finite() {
                continue;
            }
            let nc = cost + step;
            if nc > CULTURE_MAX_EXPANSION_COST_KM {
                continue;
            }
            if nc < dist[nb.to] || (nc == dist[nb.to] && ci < owner[nb.to]) {
                dist[nb.to] = nc;
                owner[nb.to] = ci;
                heap.push(VoronoiState {
                    cost: nc,
                    owner: ci,
                    node: nb.to,
                });
            }
        }
    }

    // Assign cultures only to reached habitable regions (unsettled desert/polar peaks stay None).
    for (ri, reg) in regions.iter_mut().enumerate() {
        let ci = owner[ri];
        if ci != usize::MAX
            && (hearths[ci] == ri || reg.mean_habitability >= CULTURE_SETTLED_MIN_HABITABILITY)
        {
            reg.culture_id = Some(CultureId::new(ci as u32));
        } else {
            reg.culture_id = None;
        }
    }

    // Build culture adjacency graph for Welsh-Powell contrast coloring.
    let mut cult_adj: Vec<Vec<usize>> = vec![Vec::new(); culture_count];
    for (u, nbs) in region_adj.iter().enumerate() {
        let Some(cu) = regions[u].culture_id else {
            continue;
        };
        for nb in nbs {
            if nb.sea_steps != 0 {
                continue;
            }
            if let Some(cv) = regions[nb.to].culture_id {
                if cu != cv {
                    cult_adj[cu.raw() as usize].push(cv.raw() as usize);
                }
            }
        }
    }
    let colors = welsh_powell_color(&mut cult_adj, CIVILIZATION_PALETTE_SLOTS);

    let mut reg_cnt = vec![0u32; culture_count];
    let mut cell_cnt = vec![0u32; culture_count];
    let mut area_sum = vec![0.0_f64; culture_count];
    let mut hab_sum = vec![0.0_f64; culture_count];
    for r in regions.iter() {
        if let Some(cid) = r.culture_id {
            let ci = cid.raw() as usize;
            reg_cnt[ci] += 1;
            cell_cnt[ci] += r.cell_count;
            area_sum[ci] += f64::from(r.area_km2);
            hab_sum[ci] += f64::from(r.total_habitability_area);
        }
    }

    (0..culture_count)
        .map(|ci| {
            let hr = hearths[ci];
            Culture {
                id: CultureId::new(ci as u32),
                archetype: archetypes[ci],
                hearth_region: RegionId::new(hr as u32),
                hearth_cell: regions[hr].seed_cell,
                hearth_mean_temp_c: regions[hr].mean_annual_temp_c,
                region_count: reg_cnt[ci],
                cell_count: cell_cnt[ci],
                area_km2: area_sum[ci] as f32,
                total_habitability_area: hab_sum[ci] as f32,
                color_index: colors[ci],
            }
        })
        .collect()
}

/// Phase 3: Polity capital founding, Boulding (1962) distance-decay governance expansion,
/// territorial `wants()` gating (leaving stateless tribal frontiers), border smoothing,
/// exclave pruning, and Welsh-Powell graph coloring.
#[allow(clippy::too_many_arguments)]
fn expand_polities(
    surface: &SphericalSurfaceSnapshot,
    habitat: &HabitatSnapshot,
    regions: &mut [NaturalRegion],
    cultures: &[Culture],
    region_adj: &[Vec<RegionNeighbor>],
    cell_region: &[Option<RegionId>],
    cell_is_harbor: &[bool],
    root_seed: u64,
) -> Vec<Polity> {
    let r_count = regions.len();
    if r_count == 0 || cultures.is_empty() {
        return Vec::new();
    }
    let cells = surface.cells();
    let hab = habitat.habitability();
    let radius_km = surface.radius().get() / 1_000.0;

    // Precompute best (highest habitability) cell inside each region as candidate capital site.
    let mut region_best_cell = vec![usize::MAX; r_count];
    let mut region_best_hab = vec![-1.0_f32; r_count];
    for (c, &rid_opt) in cell_region.iter().enumerate() {
        if let Some(rid) = rid_opt {
            let ri = rid.raw() as usize;
            let hc = hab[c];
            if hc > region_best_hab[ri] || (hc == region_best_hab[ri] && c < region_best_cell[ri]) {
                region_best_hab[ri] = hc;
                region_best_cell[ri] = c;
            }
        }
    }

    // Mark regions hosting an M1 mountain pass (strategic chokepoint bonus in `wants()`).
    let mut region_has_pass = vec![false; r_count];
    for pass in habitat.mountain_passes() {
        if let Some(rid) = cell_region[pass.cell.raw() as usize] {
            region_has_pass[rid.raw() as usize] = true;
        }
    }

    let settled_area_km2: f64 = regions
        .iter()
        .filter(|r| r.culture_id.is_some())
        .map(|r| f64::from(r.area_km2))
        .sum();
    let target_polities =
        ((settled_area_km2 / POLITY_AREA_PER_CAPITAL_KM2).round() as usize).clamp(6, 36);

    let mut ranked: Vec<(usize, f64)> = regions
        .iter()
        .enumerate()
        .filter(|(_, r)| {
            r.culture_id.is_some() && r.mean_habitability >= POLITY_CAPITAL_MIN_HABITABILITY
        })
        .map(|(ri, r)| {
            let strategic_boost = 1.0
                + if r.has_major_river { 0.15 } else { 0.0 }
                + if r.has_natural_harbor { 0.15 } else { 0.0 };
            let score = f64::from(r.total_habitability_area)
                * strategic_boost
                * deterministic_jitter(root_seed ^ POLITY_SEED_SALT, ri as u64);
            (ri, score)
        })
        .collect();
    ranked.sort_by(|&(ia, sa), &(ib, sb)| sb.total_cmp(&sa).then_with(|| ia.cmp(&ib)));

    let mut cap_regions: Vec<usize> = Vec::with_capacity(target_polities);
    let mut spacing = POLITY_CAPITAL_MIN_SPACING_KM;
    for _ in 0..4 {
        for &(ri, _) in &ranked {
            if cap_regions.len() >= target_polities {
                break;
            }
            if cap_regions.contains(&ri) {
                continue;
            }
            let dir = cells[region_best_cell[ri]].centroid;
            let too_close = cap_regions.iter().any(|&other| {
                let o_dir = cells[region_best_cell[other]].centroid;
                central_angle(dir, o_dir) * radius_km < spacing
            });
            if !too_close {
                cap_regions.push(ri);
            }
        }
        if cap_regions.len() >= target_polities {
            break;
        }
        spacing *= 0.8;
    }
    cap_regions.sort_unstable();

    let polity_count = cap_regions.len();
    if polity_count == 0 {
        return Vec::new();
    }

    let mut cap_cells = Vec::with_capacity(polity_count);
    let mut primary_cultures = Vec::with_capacity(polity_count);
    let mut archetypes = Vec::with_capacity(polity_count);
    let mut is_maritime = Vec::with_capacity(polity_count);
    for &cr in &cap_regions {
        let reg = &regions[cr];
        let cid = reg.culture_id.expect("capital region is settled");
        let arch = cultures[cid.raw() as usize].archetype;
        let cc = if region_best_cell[cr] != usize::MAX {
            region_best_cell[cr]
        } else {
            reg.seed_cell.raw() as usize
        };
        cap_cells.push(cc);
        primary_cultures.push(cid);
        archetypes.push(arch);
        is_maritime.push(arch == CultureArchetype::Maritime || cell_is_harbor[cc]);
    }

    // Multi-source Dijkstra with Boulding (1962) exponential loss-of-strength gradient.
    let mut gov_cost = vec![f64::INFINITY; r_count];
    let mut claimant = vec![usize::MAX; r_count];
    let mut heap: BinaryHeap<VoronoiState> = BinaryHeap::with_capacity(r_count * 2);
    for (pi, &cr) in cap_regions.iter().enumerate() {
        gov_cost[cr] = 0.0;
        claimant[cr] = pi;
        heap.push(VoronoiState {
            cost: 0.0,
            owner: pi,
            node: cr,
        });
    }

    while let Some(VoronoiState {
        cost,
        owner: pi,
        node: u,
    }) = heap.pop()
    {
        if cost > gov_cost[u] || (cost == gov_cost[u] && pi > claimant[u]) {
            continue;
        }
        let cap_dir = cells[cap_cells[pi]].centroid;
        let p_cult = primary_cultures[pi];
        let p_arch = archetypes[pi];
        let p_maritime = is_maritime[pi];
        for nb in &region_adj[u] {
            let v = nb.to;
            let sea_mult = if nb.sea_steps == 0 {
                1.0
            } else if p_arch == CultureArchetype::Nomadic {
                continue;
            } else if p_maritime {
                0.75
            } else if nb.sea_steps <= REGION_NARROW_STRAIT_MAX_STEPS {
                1.85
            } else {
                continue;
            };
            let v_reg = &regions[v];
            let cult_mult = match v_reg.culture_id {
                Some(c) if c == p_cult => 1.0,
                Some(_) => POLITY_FOREIGN_CULTURE_PENALTY,
                None => 4.0,
            };
            let v_dir = cells[v_reg.seed_cell.raw() as usize].centroid;
            let d_cap_km = central_angle(cap_dir, v_dir) * radius_km;
            let los_mult = (d_cap_km / POLITY_REACH_KM).exp();
            let nc = cost + nb.cost_km * sea_mult * cult_mult * los_mult;
            if nc > POLITY_MAX_GOVERNANCE_COST_KM {
                continue;
            }
            if nc < gov_cost[v] || (nc == gov_cost[v] && pi < claimant[v]) {
                gov_cost[v] = nc;
                claimant[v] = pi;
                heap.push(VoronoiState {
                    cost: nc,
                    owner: pi,
                    node: v,
                });
            }
        }
    }

    // Apply territorial `wants(polity, region)` gate: marginal or overstretched frontier regions
    // remain stateless tribal lands (`polity_id = None`).
    let mut is_cap_region = vec![false; r_count];
    for &cr in &cap_regions {
        is_cap_region[cr] = true;
    }
    let mut assigned = vec![usize::MAX; r_count];
    for ri in 0..r_count {
        let pi = claimant[ri];
        if pi == usize::MAX || regions[ri].culture_id.is_none() {
            continue;
        }
        if is_cap_region[ri] {
            assigned[ri] = pi;
            continue;
        }
        if polity_wants_region(
            archetypes[pi],
            is_maritime[pi],
            primary_cultures[pi],
            &regions[ri],
            region_has_pass[ri],
            gov_cost[ri],
        ) {
            assigned[ri] = pi;
        }
    }

    // One pass of region-level border smoothing (never touching capitals or wilderness).
    let prev = assigned.clone();
    let mut counts: Vec<(usize, u32)> = Vec::with_capacity(8);
    for ri in 0..r_count {
        if is_cap_region[ri] || regions[ri].culture_id.is_none() {
            continue;
        }
        let own = prev[ri];
        counts.clear();
        let mut own_nb = 0u32;
        for nb in &region_adj[ri] {
            if nb.sea_steps != 0 {
                continue;
            }
            let nb_p = prev[nb.to];
            if nb_p == own {
                own_nb += 1;
            } else if nb_p != usize::MAX {
                if let Some(entry) = counts.iter_mut().find(|(p, _)| *p == nb_p) {
                    entry.1 += 1;
                } else {
                    counts.push((nb_p, 1));
                }
            }
        }
        if own != usize::MAX && own_nb <= 1 {
            if let Some(&(best_p, best_cnt)) = counts
                .iter()
                .max_by(|&(pa, ca), &(pb, cb)| ca.cmp(cb).then_with(|| pb.cmp(pa)))
            {
                if best_cnt >= 3 && best_cnt > own_nb {
                    assigned[ri] = best_p;
                }
            }
        }
    }

    // Prune unreachable exclaves (BFS from each capital along land + permitted sea hops).
    let mut reachable = vec![false; r_count];
    let mut bfs = VecDeque::new();
    for (pi, &cr) in cap_regions.iter().enumerate() {
        reachable[cr] = true;
        bfs.push_back(cr);
        while let Some(u) = bfs.pop_front() {
            for nb in &region_adj[u] {
                if assigned[nb.to] != pi || reachable[nb.to] {
                    continue;
                }
                let can_cross = nb.sea_steps == 0
                    || (archetypes[pi] != CultureArchetype::Nomadic
                        && (is_maritime[pi] || nb.sea_steps <= REGION_NARROW_STRAIT_MAX_STEPS));
                if can_cross {
                    reachable[nb.to] = true;
                    bfs.push_back(nb.to);
                }
            }
        }
    }
    for ri in 0..r_count {
        if assigned[ri] != usize::MAX && !reachable[ri] {
            assigned[ri] = usize::MAX;
        }
        regions[ri].polity_id =
            (assigned[ri] != usize::MAX).then(|| PolityId::new(assigned[ri] as u32));
    }

    // Build polity land-border adjacency graph for Welsh-Powell contrast coloring.
    let mut pol_adj: Vec<Vec<usize>> = vec![Vec::new(); polity_count];
    for (u, nbs) in region_adj.iter().enumerate() {
        let Some(pu) = regions[u].polity_id else {
            continue;
        };
        for nb in nbs {
            if nb.sea_steps != 0 {
                continue;
            }
            if let Some(pv) = regions[nb.to].polity_id {
                if pu != pv {
                    pol_adj[pu.raw() as usize].push(pv.raw() as usize);
                }
            }
        }
    }
    let colors = welsh_powell_color(&mut pol_adj, CIVILIZATION_PALETTE_SLOTS);

    let mut reg_cnt = vec![0u32; polity_count];
    let mut cell_cnt = vec![0u32; polity_count];
    let mut area_sum = vec![0.0_f64; polity_count];
    let mut hab_sum = vec![0.0_f64; polity_count];
    for r in regions.iter() {
        if let Some(pid) = r.polity_id {
            let pi = pid.raw() as usize;
            reg_cnt[pi] += 1;
            cell_cnt[pi] += r.cell_count;
            area_sum[pi] += f64::from(r.area_km2);
            hab_sum[pi] += f64::from(r.total_habitability_area);
        }
    }

    (0..polity_count)
        .map(|pi| {
            let cr = cap_regions[pi];
            Polity {
                id: PolityId::new(pi as u32),
                primary_culture: primary_cultures[pi],
                archetype: archetypes[pi],
                capital_region: RegionId::new(cr as u32),
                capital_cell: CellId::from_raw(cap_cells[pi] as u32),
                region_count: reg_cnt[pi],
                cell_count: cell_cnt[pi],
                area_km2: area_sum[pi] as f32,
                total_habitability_area: hab_sum[pi] as f32,
                is_maritime: is_maritime[pi],
                color_index: colors[pi],
            }
        })
        .collect()
}

/// Evaluates whether a polity finds a reached settled region worth governing rather than
/// leaving it as a stateless tribal frontier (Civ Atlas `polities.ts:wants`).
fn polity_wants_region(
    archetype: CultureArchetype,
    is_maritime: bool,
    primary_culture: CultureId,
    region: &NaturalRegion,
    has_pass: bool,
    gov_cost_km: f64,
) -> bool {
    let pref = match archetype {
        CultureArchetype::Nomadic if matches!(region.dominant_biome, 2 | 7) => 1.55,
        CultureArchetype::Maritime if region.is_coastal => 1.45,
        CultureArchetype::Highland if region.mean_elevation_m >= 800.0 => 1.45,
        CultureArchetype::Riverine if region.has_major_river => 1.35,
        CultureArchetype::Lacustrine if region.has_unfrozen_lake => 1.35,
        CultureArchetype::Woodland if matches!(region.dominant_biome, 1 | 5 | 6) => 1.35,
        _ => 1.0,
    };
    let strategic_bonus = if region.has_natural_harbor && is_maritime {
        18.0
    } else if region.has_major_river || has_pass {
        12.0
    } else if region.is_coastal {
        6.0
    } else {
        0.0
    };
    let culture_factor = if region.culture_id == Some(primary_culture) {
        1.0
    } else {
        0.72
    };
    let value = (f64::from(region.mean_habitability) * pref + strategic_bonus) * culture_factor;
    let hurdle = POLITY_MIN_CLAIM_VALUE_PER_REACH * (gov_cost_km / POLITY_REACH_KM);
    value >= hurdle
}

/// Computes weighted cultural expansion step cost into `target` region, incorporating
/// Turchin et al. (2006) / Civ Atlas climate acclimatization penalty and archetype affinity.
fn culture_step_cost(
    archetype: CultureArchetype,
    hearth_temp_c: f64,
    target: &NaturalRegion,
    edge: RegionNeighbor,
) -> f64 {
    let sea_mult = if edge.sea_steps == 0 {
        1.0
    } else {
        match archetype {
            CultureArchetype::Maritime => 0.55,
            CultureArchetype::Nomadic => return f64::INFINITY,
            _ if edge.sea_steps <= REGION_NARROW_STRAIT_MAX_STEPS => 2.4,
            _ => return f64::INFINITY,
        }
    };

    let dt = (f64::from(target.mean_annual_temp_c) - hearth_temp_c).abs();
    let climate_mult = if dt > CULTURE_CLIMATE_TOLERANCE_C {
        2.0_f64.powf((dt - CULTURE_CLIMATE_TOLERANCE_C) / CULTURE_CLIMATE_DOUBLING_STEP_C)
    } else {
        1.0
    };

    let b = target.dominant_biome;
    let elev = target.mean_elevation_m;
    let affinity_mult = match archetype {
        CultureArchetype::Agrarian => {
            if matches!(b, 3 | 4 | 7) && elev < 800.0 {
                0.85
            } else if matches!(b, 0 | 8) {
                2.5
            } else if elev >= 1_000.0 {
                1.8
            } else {
                1.15
            }
        }
        CultureArchetype::Nomadic => {
            if matches!(b, 2 | 7) && target.mean_annual_precip_mm < 800.0 {
                0.55
            } else if b == 8 {
                1.15
            } else if matches!(b, 1 | 4 | 5 | 6) {
                2.2
            } else {
                1.25
            }
        }
        CultureArchetype::Highland => {
            if elev >= 800.0 {
                0.65
            } else if elev < 300.0 && target.is_coastal {
                1.7
            } else {
                1.15
            }
        }
        CultureArchetype::Riverine => {
            if target.has_major_river {
                0.60
            } else if matches!(b, 0 | 8) {
                2.4
            } else {
                1.05
            }
        }
        CultureArchetype::Lacustrine => {
            if target.has_unfrozen_lake {
                0.60
            } else if matches!(b, 0 | 8) {
                2.4
            } else {
                1.0
            }
        }
        CultureArchetype::Maritime => {
            if target.is_coastal {
                0.75
            } else {
                1.85
            }
        }
        CultureArchetype::Woodland => {
            if matches!(b, 1 | 3 | 5 | 6) {
                0.70
            } else if b == 4 {
                0.90
            } else if matches!(b, 2 | 8) {
                2.2
            } else {
                1.15
            }
        }
    };

    let wilderness_mult = if target.mean_habitability < CULTURE_SETTLED_MIN_HABITABILITY {
        2.5
    } else {
        1.0
    };

    edge.cost_km * sea_mult * climate_mult * affinity_mult * wilderness_mult
}

/// Welsh & Powell (1967) deterministic greedy graph coloring assigning contrasting palette
/// slots (`0..palette_slots`) so adjacent territories avoid sharing the same fill hue.
pub(crate) fn welsh_powell_color(adj: &mut [Vec<usize>], palette_slots: u8) -> Vec<u8> {
    let n = adj.len();
    let slots = usize::from(palette_slots.max(1));
    for list in adj.iter_mut() {
        list.sort_unstable();
        list.dedup();
    }
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|&a, &b| adj[b].len().cmp(&adj[a].len()).then_with(|| a.cmp(&b)));

    let mut colors = vec![u8::MAX; n];
    let mut used = vec![false; slots];
    let mut color_usage = vec![0usize; slots];
    for u in order {
        used.fill(false);
        for &v in &adj[u] {
            let c = colors[v];
            if c != u8::MAX {
                used[c as usize] = true;
            }
        }
        // Among unused colors, pick the globally least-used slot to balance atlas hues evenly.
        let chosen = (0..slots)
            .filter(|&c| !used[c])
            .min_by_key(|&c| (color_usage[c], c))
            .unwrap_or_else(|| (0..slots).min_by_key(|&c| (color_usage[c], c)).unwrap_or(0));
        colors[u] = chosen as u8;
        color_usage[chosen] += 1;
    }
    colors
}

fn repair_disconnected_region_fragments(
    region_count: usize,
    seed_cells: &[usize],
    adj_offsets: &[u32],
    adj_nb: &[u32],
    cell_owner: &mut [usize],
) {
    let n = cell_owner.len();
    let mut visited = vec![false; n];
    let mut queue = VecDeque::new();
    let mut counts: Vec<(usize, u32)> = Vec::with_capacity(8);

    for _pass in 0..8 {
        visited.fill(false);
        for (ri, &sc) in seed_cells.iter().enumerate() {
            if cell_owner[sc] != ri {
                cell_owner[sc] = ri;
            }
            visited[sc] = true;
            queue.push_back(sc);
            while let Some(u) = queue.pop_front() {
                let s0 = adj_offsets[u] as usize;
                let s1 = adj_offsets[u + 1] as usize;
                for &nb_u32 in &adj_nb[s0..s1] {
                    let v = nb_u32 as usize;
                    if !visited[v] && cell_owner[v] == ri {
                        visited[v] = true;
                        queue.push_back(v);
                    }
                }
            }
        }

        let mut reassigned = 0usize;
        for i in 0..n {
            if cell_owner[i] == usize::MAX || visited[i] {
                continue;
            }
            counts.clear();
            let s0 = adj_offsets[i] as usize;
            let s1 = adj_offsets[i + 1] as usize;
            for &nb_u32 in &adj_nb[s0..s1] {
                let nb = nb_u32 as usize;
                if visited[nb] {
                    let r_nb = cell_owner[nb];
                    if r_nb < region_count {
                        if let Some(entry) = counts.iter_mut().find(|(r, _)| *r == r_nb) {
                            entry.1 += 1;
                        } else {
                            counts.push((r_nb, 1));
                        }
                    }
                }
            }
            if let Some(&(best_r, _)) = counts
                .iter()
                .max_by(|&(ra, ca), &(rb, cb)| ca.cmp(cb).then_with(|| rb.cmp(ra)))
            {
                cell_owner[i] = best_r;
                reassigned += 1;
            }
        }
        if reassigned == 0 {
            break;
        }
    }
}

fn region_spacing_radius_km(habitability: f32, base_radius_km: f64) -> f64 {
    let t =
        (f64::from(habitability) / f64::from(SETTLEMENT_HABITABILITY_SATURATION)).clamp(0.0, 1.0);
    let scale = REGION_RADIUS_SCALE_MAX + (REGION_RADIUS_SCALE_MIN - REGION_RADIUS_SCALE_MAX) * t;
    base_radius_km * scale
}

fn deterministic_jitter(seed: u64, index: u64) -> f64 {
    let mut z = seed
        .wrapping_add(index.wrapping_mul(0x9E37_79B9_7F4A_7C15))
        .wrapping_add(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^= z >> 31;
    let unit = (z >> 11) as f64 * (1.0 / ((1u64 << 53) as f64));
    SETTLEMENT_JITTER_MIN + unit * (SETTLEMENT_JITTER_MAX - SETTLEMENT_JITTER_MIN)
}

#[derive(Clone, Copy)]
struct MinCostNode {
    cost: f64,
    node: usize,
}

impl PartialEq for MinCostNode {
    fn eq(&self, other: &Self) -> bool {
        self.cost.to_bits() == other.cost.to_bits() && self.node == other.node
    }
}
impl Eq for MinCostNode {}
impl Ord for MinCostNode {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .cost
            .total_cmp(&self.cost)
            .then_with(|| other.node.cmp(&self.node))
    }
}
impl PartialOrd for MinCostNode {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Clone, Copy)]
struct VoronoiState {
    cost: f64,
    owner: usize,
    node: usize,
}

impl PartialEq for VoronoiState {
    fn eq(&self, other: &Self) -> bool {
        self.cost.to_bits() == other.cost.to_bits()
            && self.owner == other.owner
            && self.node == other.node
    }
}
impl Eq for VoronoiState {}
impl Ord for VoronoiState {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .cost
            .total_cmp(&self.cost)
            .then_with(|| other.owner.cmp(&self.owner))
            .then_with(|| other.node.cmp(&self.node))
    }
}
impl PartialOrd for VoronoiState {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[allow(clippy::too_many_arguments)]
fn mark_poisson_exclusion(
    start: usize,
    own_radius_km: f64,
    max_radius_km: f64,
    adj_offsets: &[u32],
    adj_nb: &[u32],
    adj_km: &[f64],
    blocked: &mut [bool],
    nearest_dist: &mut [f64],
    local_dist: &mut [f64],
    touched: &mut Vec<usize>,
    heap: &mut BinaryHeap<MinCostNode>,
) {
    touched.clear();
    heap.clear();
    local_dist[start] = 0.0;
    touched.push(start);
    heap.push(MinCostNode {
        cost: 0.0,
        node: start,
    });
    while let Some(MinCostNode { cost, node }) = heap.pop() {
        if cost > local_dist[node] {
            continue;
        }
        if cost < own_radius_km {
            blocked[node] = true;
        }
        if cost < nearest_dist[node] {
            nearest_dist[node] = cost;
        }
        let s0 = adj_offsets[node] as usize;
        let s1 = adj_offsets[node + 1] as usize;
        for pos in s0..s1 {
            let next = adj_nb[pos] as usize;
            let nd = cost + adj_km[pos];
            if nd <= max_radius_km && nd < local_dist[next] {
                if local_dist[next].is_infinite() {
                    touched.push(next);
                }
                local_dist[next] = nd;
                heap.push(MinCostNode {
                    cost: nd,
                    node: next,
                });
            }
        }
    }
    for &u in touched.iter() {
        local_dist[u] = f64::INFINITY;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn welsh_powell_graph_coloring_assigns_distinct_colors_to_all_neighbors() {
        // K4 clique + attached cycle (chromatic number 4)
        let mut adj = vec![
            vec![1, 2, 3],
            vec![0, 2, 3, 4],
            vec![0, 1, 3],
            vec![0, 1, 2, 5],
            vec![1, 5],
            vec![3, 4],
        ];
        let colors = welsh_powell_color(&mut adj, CIVILIZATION_PALETTE_SLOTS);
        for (u, nbs) in adj.iter().enumerate() {
            assert!(colors[u] < CIVILIZATION_PALETTE_SLOTS);
            for &v in nbs {
                assert_ne!(
                    colors[u], colors[v],
                    "adjacent territories {u} and {v} must not share color {}",
                    colors[u]
                );
            }
        }
    }

    #[test]
    fn climate_acclimatization_doubles_cost_every_five_degrees_past_deadband() {
        let base_region = NaturalRegion {
            id: RegionId::new(1),
            seed_cell: CellId::from_raw(1),
            landmass_component: 0,
            cell_count: 10,
            area_km2: 100_000.0,
            total_habitability_area: 5_000_000.0,
            mean_habitability: 50.0,
            mean_annual_temp_c: 15.0,
            mean_annual_precip_mm: 800.0,
            mean_elevation_m: 200.0,
            dominant_biome: 4,
            is_coastal: false,
            has_natural_harbor: false,
            has_major_river: false,
            has_unfrozen_lake: false,
            culture_id: None,
            polity_id: None,
        };
        let edge = RegionNeighbor {
            to: 1,
            cost_km: 100.0,
            sea_steps: 0,
        };
        let c_same = culture_step_cost(CultureArchetype::Agrarian, 15.0, &base_region, edge);
        let c_edge_deadband =
            culture_step_cost(CultureArchetype::Agrarian, 9.0, &base_region, edge);
        let c_plus_5 = culture_step_cost(CultureArchetype::Agrarian, 4.0, &base_region, edge);
        let c_plus_10 = culture_step_cost(CultureArchetype::Agrarian, -1.0, &base_region, edge);
        assert!((c_same - c_edge_deadband).abs() < 1e-9);
        assert!((c_plus_5 / c_same - 2.0).abs() < 1e-9);
        assert!((c_plus_10 / c_same - 4.0).abs() < 1e-9);

        // Nomads strictly cannot cross sea edges; Maritime crosses at 0.55x.
        let sea_edge = RegionNeighbor {
            to: 1,
            cost_km: 300.0,
            sea_steps: 3,
        };
        assert!(
            culture_step_cost(CultureArchetype::Nomadic, 15.0, &base_region, sea_edge)
                .is_infinite()
        );
        assert!(
            culture_step_cost(CultureArchetype::Agrarian, 15.0, &base_region, sea_edge)
                .is_infinite()
        );
        assert!(
            culture_step_cost(CultureArchetype::Maritime, 15.0, &base_region, sea_edge).is_finite()
        );
    }

    #[test]
    #[ignore = "Release baseline probe measuring M4 regions, cultures, polities on seeds 42 and 27276201"]
    fn m4_civilization_baseline_probe() {
        use crate::generators::human::HabitatGenerator;
        use crate::generators::natural::{AtlasTerrainGenerator, AtlasTerrainRequest};
        use crate::world::natural::NaturalQualityProfile;

        for seed in [42u32, 27_276_201u32] {
            let mut req = AtlasTerrainRequest::default();
            req.author.seed = seed;
            req.quality = NaturalQualityProfile::Standard;
            let cancel = BuildCancellation::new();
            let atlas = AtlasTerrainGenerator::generate(&req, &cancel).expect("atlas");
            let habitat = HabitatGenerator::generate(atlas.snapshot(), &cancel).expect("habitat");

            let t0 = std::time::Instant::now();
            let civ = CivilizationGenerator::generate(
                atlas.snapshot(),
                &habitat,
                HumanGeographyMode::Civilization,
                u64::from(seed),
                &cancel,
            )
            .expect("civilization");
            let civ_ms = t0.elapsed().as_secs_f64() * 1000.0;

            let total_reg = civ.regions().len();
            let total_land_cells: u32 = civ.regions().iter().map(|r| r.cell_count).sum();
            let settled_regs = civ
                .regions()
                .iter()
                .filter(|r| r.culture_id.is_some())
                .count();
            let settled_cells: u32 = civ
                .regions()
                .iter()
                .filter(|r| r.culture_id.is_some())
                .map(|r| r.cell_count)
                .sum();
            let polity_regs = civ
                .regions()
                .iter()
                .filter(|r| r.polity_id.is_some())
                .count();
            let polity_cells: u32 = civ
                .regions()
                .iter()
                .filter(|r| r.polity_id.is_some())
                .map(|r| r.cell_count)
                .sum();
            let tribal_regs = settled_regs - polity_regs;
            let wilderness_regs = total_reg - settled_regs;

            let mut arch_counts = [0usize; 7];
            for c in civ.cultures() {
                arch_counts[c.archetype as usize] += 1;
            }
            let mut pol_sizes: Vec<u32> = civ.polities().iter().map(|p| p.region_count).collect();
            pol_sizes.sort_unstable();
            let pol_min = pol_sizes.first().copied().unwrap_or(0);
            let pol_med = pol_sizes.get(pol_sizes.len() / 2).copied().unwrap_or(0);
            let pol_max = pol_sizes.last().copied().unwrap_or(0);
            let maritime_polities = civ.polities().iter().filter(|p| p.is_maritime).count();

            // Count adjacent polity borders with identical color (must be 0).
            let edges = atlas.snapshot().surface().edges();
            let mut border_edges = 0usize;
            let mut frontier_edges = 0usize;
            let mut same_color_conflicts = 0usize;
            for e in edges {
                let u = e.cells[0].raw() as usize;
                let v = e.cells[1].raw() as usize;
                match (civ.cell_polity()[u], civ.cell_polity()[v]) {
                    (Some(pu), Some(pv)) if pu != pv => {
                        border_edges += 1;
                        if civ.polity(pu).unwrap().color_index
                            == civ.polity(pv).unwrap().color_index
                        {
                            same_color_conflicts += 1;
                        }
                    }
                    (Some(_), None) | (None, Some(_))
                        if civ.cell_region()[u].is_some() && civ.cell_region()[v].is_some() =>
                    {
                        frontier_edges += 1;
                    }
                    _ => {}
                }
            }

            println!(
                "M4 PROBE seed={} civ_ms={:.2} regions={} (land_cells={}, avg_cells={:.1}) cultures={} polities={} (maritime={}) | settled_cells={:.1}% polity_cells={:.1}% tribal_regs={} ({:.1}%) wilderness_regs={} ({:.1}%) | pol_regs(min/med/max)=({}/{}/{}) | arch[Agr,Nom,Hig,Riv,Lac,Mar,Woo]={:?} | borders={} frontiers={} color_conflicts={}",
                seed,
                civ_ms,
                total_reg,
                total_land_cells,
                total_land_cells as f64 / total_reg.max(1) as f64,
                civ.cultures().len(),
                civ.polities().len(),
                maritime_polities,
                100.0 * settled_cells as f64 / total_land_cells.max(1) as f64,
                100.0 * polity_cells as f64 / total_land_cells.max(1) as f64,
                tribal_regs,
                100.0 * tribal_regs as f64 / total_reg.max(1) as f64,
                wilderness_regs,
                100.0 * wilderness_regs as f64 / total_reg.max(1) as f64,
                pol_min,
                pol_med,
                pol_max,
                arch_counts,
                border_edges,
                frontier_edges,
                same_color_conflicts,
            );
            assert_eq!(same_color_conflicts, 0);
        }
    }
}
