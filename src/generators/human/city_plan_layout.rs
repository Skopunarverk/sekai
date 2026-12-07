//! Watabou-grounded shared-vertex topological city layout engine adapted to Sekai's
//! truth-layer-T terrain, coastline, river, macro road bearings, and causal morphology.
//!
//! Provenance (explicitly cited in `docs/superpowers/specs/2026-12-05-m6-local-city-plan-design.md`):
//! - Oleg Dolya (Watabou), *TownGeneratorOS* (`Model.hx`, `CurtainWall.hx`, `Topology.hx`,
//!   `Cutter.hx`, `Polygon.hx`, `wards/Ward.hx`, `wards/CommonWard.hx`, `wards/Castle.hx`,
//!   `wards/Cathedral.hx`, `wards/Market.hx`, `wards/Park.hx`, `wards/Farm.hx`):
//!   non-uniform spiral Voronoi seeding, selective central Lloyd relaxation, short-edge
//!   junction optimization, in-place shared-vertex curtain-wall & artery smoothing,
//!   outer-ward gate splitting, functional ward assignment, negative-space per-edge street
//!   insetting, `createAlleys` hierarchical bisection, `createOrthoBuilding` compound
//!   silhouettes, and `filterOutskirts` road-ribbon suburban falloff.
//! - Vanegas et al. (2012), *CGF* 31(2), 681-690: terrain-slope buildability (`<= 20.5 deg`).

use std::cmp::Ordering;
use std::collections::{BTreeMap, BinaryHeap, HashMap, HashSet, VecDeque};
use std::f32::consts::{FRAC_PI_2, PI, TAU};

use rand::Rng;
use rand_chacha::ChaCha8Rng;

use crate::world::human::{
    CityBoundaryConditions, CityBridgeSegment, CityBuildingFootprint, CityBuildingZone,
    CityDistrict, CityFarmPatch, CityFeatureTag, CityGatehouse, CityHarborPier, CityLandmark,
    CityLandmarkKind, CityMorphology, CityParkPatch, CityPoint2, CityRoadKind, CityRoadPolyline,
    CitySurfaceKind, CityWallChain, CultureArchetype, IncomingMacroRoad, SettlementTier,
    CITY_PLAN_MAX_ARABLE_SLOPE_DEG, CITY_PLAN_MAX_BUILDABLE_SLOPE_DEG,
    CITY_PLAN_MAX_HARBOR_SLOPE_DEG, CITY_PLAN_QUAY_EDGE_DISTANCE_M, CITY_PLAN_WALL_TOWER_SPACING_M,
};

const DIRS_8: [(isize, isize, f32); 8] = [
    (-1, 0, 1.0),
    (1, 0, 1.0),
    (0, -1, 1.0),
    (0, 1, 1.0),
    (-1, -1, std::f32::consts::SQRT_2),
    (1, -1, std::f32::consts::SQRT_2),
    (-1, 1, std::f32::consts::SQRT_2),
    (1, 1, std::f32::consts::SQRT_2),
];

/// Watabou `Ward.MAIN_STREET / 2` scaled to metric metres (`~6.3 m` sweeping main boulevards).
const MAIN_STREET_HALF_M: f32 = 3.15;
/// Watabou `Ward.REGULAR_STREET / 2` scaled to metric metres (`~2.3 m` historic narrow lanes).
const REGULAR_STREET_HALF_M: f32 = 1.15;
/// Tight parapet clearance inside stone curtain walls and citadel walls.
const WALL_CLEARANCE_M: f32 = 2.35;
/// Waterfront stone quay promenade clearance.
const QUAY_CLEARANCE_M: f32 = 3.4;
/// Watabou `Ward.ALLEY` internal block-splitting alley width in metres.
const ALLEY_GAP_M: f32 = 1.05;
/// Watabou `gap = 0.0` shared party-wall separation between adjacent medieval rowhouses.
const HOUSE_EAVES_GAP_M: f32 = 0.0;
/// Watabou `Model.optimizeJunctions` minimum ward-edge threshold in metres.
const MIN_JUNCTION_EDGE_M: f32 = 14.5;

#[derive(Debug, Clone, Copy)]
struct HeapNode {
    cost: f32,
    index: usize,
}

impl PartialEq for HeapNode {
    fn eq(&self, other: &Self) -> bool {
        self.index == other.index && self.cost.to_bits() == other.cost.to_bits()
    }
}

impl Eq for HeapNode {}

impl Ord for HeapNode {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .cost
            .total_cmp(&self.cost)
            .then_with(|| other.index.cmp(&self.index))
    }
}

impl PartialOrd for HeapNode {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Borrowed view of the local physical terrain field produced in Stage 1.
pub(super) struct TerrainView<'a> {
    pub(super) gw: usize,
    pub(super) gh: usize,
    pub(super) world_w: f32,
    pub(super) world_h: f32,
    pub(super) cell_m: f32,
    pub(super) elevation_m: &'a [f32],
    pub(super) slope_deg: &'a [f32],
    pub(super) grad_x: &'a [f32],
    pub(super) grad_y: &'a [f32],
    pub(super) surface: &'a [CitySurfaceKind],
    pub(super) dist_water_m: &'a [f32],
}

impl<'a> TerrainView<'a> {
    #[inline]
    fn idx(&self, x_m: f32, y_m: f32) -> usize {
        let gx = ((x_m / self.cell_m).floor() as isize).clamp(0, self.gw as isize - 1) as usize;
        let gy = ((y_m / self.cell_m).floor() as isize).clamp(0, self.gh as isize - 1) as usize;
        gy * self.gw + gx
    }

    #[inline]
    fn is_dry_buildable(&self, p: CityPoint2, min_water_dist_m: f32) -> bool {
        if p.x_m < 6.0 || p.x_m > self.world_w - 6.0 || p.y_m < 6.0 || p.y_m > self.world_h - 6.0 {
            return false;
        }
        let i = self.idx(p.x_m, p.y_m);
        self.surface[i] == CitySurfaceKind::DryLand
            && self.slope_deg[i] <= CITY_PLAN_MAX_BUILDABLE_SLOPE_DEG
            && self.dist_water_m[i] >= min_water_dist_m
    }
}

/// Complete urban geometry output assembled by the Watabou topological layout engine.
pub(super) struct GeneratedUrbanLayout {
    pub(super) plaza_center: CityPoint2,
    pub(super) inner_radius: f32,
    pub(super) urban_dist_m: Vec<f32>,
    pub(super) roads: Vec<CityRoadPolyline>,
    pub(super) bridges: Vec<CityBridgeSegment>,
    pub(super) wall_chains: Vec<CityWallChain>,
    pub(super) gates: Vec<CityGatehouse>,
    pub(super) landmarks: Vec<CityLandmark>,
    pub(super) piers: Vec<CityHarborPier>,
    pub(super) buildings: Vec<CityBuildingFootprint>,
    pub(super) parks: Vec<CityParkPatch>,
    pub(super) farms: Vec<CityFarmPatch>,
    pub(super) districts: Vec<CityDistrict>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WardTerrain {
    Buildable,
    Water,
    Cliff,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WardArchetype {
    Water,
    Cliff,
    Wild,
    Market,
    Castle,
    Cathedral,
    Park,
    Administration,
    Military,
    Patriciate,
    Merchant,
    Craftsmen,
    Slum,
    Dockside,
    GateSuburb,
    Farmstead,
}

impl WardArchetype {
    const fn is_inner(self) -> bool {
        matches!(
            self,
            Self::Market
                | Self::Castle
                | Self::Cathedral
                | Self::Park
                | Self::Administration
                | Self::Military
                | Self::Patriciate
                | Self::Merchant
                | Self::Craftsmen
                | Self::Slum
                | Self::Dockside
        )
    }
}

struct WardPatch {
    vertex_ids: Vec<usize>,
    centroid: CityPoint2,
    area: f32,
    compactness: f32,
    terrain: WardTerrain,
    mean_elev: f32,
    mean_slope: f32,
    min_dist_water: f32,
    neighbors: Vec<usize>,
    archetype: WardArchetype,
}

#[derive(Debug, Clone, Copy)]
struct SharedEdge {
    u: usize,
    v: usize,
    ward_a: Option<usize>,
    ward_b: Option<usize>,
    length_m: f32,
    mean_slope: f32,
    is_river_crossing: bool,
    is_ocean_or_lake: bool,
}

struct SharedWardComplex {
    /// Single mutable shared vertex arena (mirrors Watabou's shared `Point` references).
    vertices: Vec<CityPoint2>,
    wards: Vec<WardPatch>,
    edges: Vec<SharedEdge>,
    vertex_edges: Vec<Vec<usize>>,
}

impl SharedWardComplex {
    fn ward_polygon(&self, wid: usize) -> Vec<CityPoint2> {
        self.wards[wid]
            .vertex_ids
            .iter()
            .map(|&vid| self.vertices[vid])
            .collect()
    }

    fn borders(&self, a: usize, b: usize) -> bool {
        self.wards[a].neighbors.contains(&b)
    }

    fn refresh_geometry(&mut self, terrain: &TerrainView<'_>) {
        // Recompute centroids, areas, compactness, and terrain stats after any in-place vertex move.
        for w in &mut self.wards {
            let poly: Vec<CityPoint2> = w.vertex_ids.iter().map(|&id| self.vertices[id]).collect();
            let (area, centroid) = polygon_area_and_centroid(&poly);
            w.area = area.abs();
            w.centroid = centroid;
            w.compactness = polygon_compactness(&poly, w.area);
            let (t_class, mean_elev, mean_slope, min_dw) =
                classify_patch_terrain(&poly, centroid, terrain);
            w.terrain = t_class;
            w.mean_elev = mean_elev;
            w.mean_slope = mean_slope;
            w.min_dist_water = min_dw;
        }
        self.rebuild_edges(terrain);
    }

    fn rebuild_edges(&mut self, terrain: &TerrainView<'_>) {
        let n_verts = self.vertices.len();
        let mut edge_map: HashMap<(usize, usize), usize> = HashMap::new();
        let mut edges: Vec<SharedEdge> = Vec::new();
        let mut neighbors_sets: Vec<HashSet<usize>> = vec![HashSet::new(); self.wards.len()];

        for (wid, w) in self.wards.iter().enumerate() {
            let m = w.vertex_ids.len();
            if m < 3 {
                continue;
            }
            for i in 0..m {
                let u = w.vertex_ids[i];
                let v = w.vertex_ids[(i + 1) % m];
                if u == v {
                    continue;
                }
                let key = if u < v { (u, v) } else { (v, u) };
                if let Some(&ei) = edge_map.get(&key) {
                    if let Some(other) = edges[ei].ward_a {
                        if other != wid && edges[ei].ward_b.is_none() {
                            edges[ei].ward_b = Some(wid);
                            neighbors_sets[other].insert(wid);
                            neighbors_sets[wid].insert(other);
                        }
                    }
                } else {
                    let pa = self.vertices[key.0];
                    let pb = self.vertices[key.1];
                    let (length_m, mean_slope, is_river_crossing, is_ocean_or_lake) =
                        sample_edge_terrain(pa, pb, terrain);
                    let ei = edges.len();
                    edge_map.insert(key, ei);
                    edges.push(SharedEdge {
                        u: key.0,
                        v: key.1,
                        ward_a: Some(wid),
                        ward_b: None,
                        length_m,
                        mean_slope,
                        is_river_crossing,
                        is_ocean_or_lake,
                    });
                }
            }
        }

        let mut vertex_edges = vec![Vec::new(); n_verts];
        for (ei, e) in edges.iter().enumerate() {
            vertex_edges[e.u].push(ei);
            vertex_edges[e.v].push(ei);
        }
        for (wid, set) in neighbors_sets.into_iter().enumerate() {
            let mut nbs: Vec<usize> = set.into_iter().collect();
            nbs.sort_unstable();
            self.wards[wid].neighbors = nbs;
        }
        self.edges = edges;
        self.vertex_edges = vertex_edges;
    }

    fn is_safe_vertex_move(
        &self,
        vid: usize,
        new_pos: CityPoint2,
        incident_wards: &[usize],
        require_dry: bool,
        allow_outer_concave: bool,
        allow_gentle_inner_curve: bool,
        terrain: &TerrainView<'_>,
    ) -> bool {
        if !new_pos.x_m.is_finite()
            || !new_pos.y_m.is_finite()
            || new_pos.x_m < 10.0
            || new_pos.x_m > terrain.world_w - 10.0
            || new_pos.y_m < 10.0
            || new_pos.y_m > terrain.world_h - 10.0
        {
            return false;
        }
        if require_dry {
            let ti = terrain.idx(new_pos.x_m, new_pos.y_m);
            if terrain.surface[ti].is_water() {
                return false;
            }
        }
        for &wid in incident_wards {
            if !self.wards[wid].archetype.is_inner()
                && self.wards[wid].terrain == WardTerrain::Water
            {
                // Unused water-classified Voronoi cells never host buildings, roads, or farms;
                // do not let them block a waterfront quay from gliding flush to the riverbank.
                continue;
            }
            let vids = &self.wards[wid].vertex_ids;
            if vids.len() < 3 {
                continue;
            }
            let poly: Vec<CityPoint2> = vids
                .iter()
                .map(|&id| {
                    if id == vid {
                        new_pos
                    } else {
                        self.vertices[id]
                    }
                })
                .collect();
            let area = signed_area(&poly);
            if area < 180.0 || polygon_self_intersects(&poly) {
                return false;
            }
            let is_inner = self.wards[wid].archetype.is_inner();
            if is_inner {
                if allow_gentle_inner_curve {
                    if !is_gently_curved(&poly) {
                        return false;
                    }
                } else if !is_nearly_convex(&poly) {
                    return false;
                }
            } else if !allow_outer_concave && !is_nearly_convex(&poly) {
                return false;
            }
        }
        true
    }
}

/// Runs the complete Watabou-grounded shared-vertex urban layout pipeline on `terrain`.
pub(super) fn build_watabou_city_layout(
    boundary: &CityBoundaryConditions,
    terrain: &TerrainView<'_>,
    primary_axis: f32,
    rng: &mut ChaCha8Rng,
) -> GeneratedUrbanLayout {
    // 1. Dry urban core anchor.
    let core_center = find_dry_core_center(terrain);

    // 2. Non-uniform Watabou spiral / morphology-adaptive Voronoi seeding + selective central Lloyd.
    let target_inner = target_inner_ward_count(boundary);
    let seeds = generate_watabou_morphology_seeds(
        boundary.morphology,
        primary_axis,
        core_center,
        target_inner,
        terrain,
        rng,
    );
    let mut complex = build_shared_ward_complex(seeds, boundary.morphology, terrain);

    // 3. Watabou `Model.optimizeJunctions`: collapse sliver edges < MIN_JUNCTION_EDGE_M.
    optimize_junctions(&mut complex, MIN_JUNCTION_EDGE_M, terrain);

    // 4. Single-connected inner city growth + hole & riverbank rescue + optional Citadel selection.
    let (plaza_ward, citadel_ward, inner_radius, same_bank) = grow_connected_inner_city(
        &mut complex,
        boundary,
        primary_axis,
        core_center,
        target_inner,
        terrain,
    );

    // 5. Snap any inner-ward vertex protruding over water or far bank onto near dry shoreline,
    //    absorb tiny dry waterfront V-notch wedges, and prune indefensible acute needle salients.
    snap_inner_waterfront_vertices(&mut complex, plaza_ward, &same_bank, terrain);
    absorb_post_snap_waterfront_notches(
        &mut complex,
        plaza_ward,
        inner_radius,
        &same_bank,
        terrain,
    );
    prune_acute_perimeter_salients(&mut complex, plaza_ward, citadel_ward, terrain);

    // 6. Extract single continuous curtain wall + IN-PLACE shared-vertex wall smoothing
    //    + real-road-aligned Gates + Watabou outer-ward gate splitting!
    let is_walled = boundary.has_tag(CityFeatureTag::Walled);
    let (wall_loops, wall_edge_keys, gate_candidates, citadel_wall_loop) =
        extract_and_smooth_walls_and_gates(
            &mut complex,
            boundary,
            plaza_ward,
            citadel_ward,
            is_walled,
            &same_bank,
            terrain,
        );

    // 7. Route inner arteries on shared ward edges + IN-PLACE `smoothVertexEq(3.0)` boulevard
    //    smoothing (every adjacent ward bends cleanly with the street!) + outer terrain A*
    //    approach highways & stone bridges.
    let (roads, arterial_edge_keys, bridges, outer_road_polylines, gate_vids) =
        route_and_smooth_streets(
            &mut complex,
            boundary,
            plaza_ward,
            citadel_ward,
            &gate_candidates,
            &wall_edge_keys,
            wall_loops.first().map_or(&[], Vec::as_slice),
            terrain,
        );

    // 8. Build final `CityWallChain`s and `CityGatehouse`s AFTER all in-place smoothing so
    //    walls, towers, gates, roads, and blocks share the exact final coordinates!
    let plaza_center_for_gates = complex.wards[plaza_ward].centroid;
    let (wall_chains, gates) = finalize_walls_and_gates(
        &complex,
        boundary,
        plaza_center_for_gates,
        &wall_loops,
        citadel_wall_loop.as_deref(),
        &gate_vids,
        &outer_road_polylines,
        &bridges,
        is_walled,
        terrain,
    );

    // 9. Watabou functional ward assignment (`Market`, `Castle`, `Cathedral`, `Park`,
    //    `Administration`, `Military`, `Patriciate`, `Merchant`, `Craftsmen`, `Slum`,
    //    `Dockside`, `GateSuburb`, `Farmstead`).
    let (temple_ward, park_wards) = assign_watabou_ward_archetypes(
        &mut complex,
        boundary,
        plaza_ward,
        citadel_ward,
        &arterial_edge_keys,
        &wall_edge_keys,
        &gate_vids,
        inner_radius,
        terrain,
        rng,
    );

    // 10. Rasterize urban_dist_m for terrain tint & hover readouts.
    let plaza_center = complex.wards[plaza_ward].centroid;
    let urban_dist_m = rasterize_ward_urban_distance(&complex, plaza_center, inner_radius, terrain);

    // 11. Generate Parks, Landmarks (with Watabou ortho compound parts), Harbor Piers,
    //     Buildings (`createAlleys` + `createOrthoBuilding` + `filterOutskirts`), and subtle Farms.
    let landmarks = build_watabou_landmarks(
        &complex,
        boundary,
        plaza_ward,
        citadel_ward,
        temple_ward,
        &arterial_edge_keys,
        &wall_edge_keys,
        terrain,
        rng,
    );
    let mut parks = build_watabou_parks(
        &complex,
        &park_wards,
        &arterial_edge_keys,
        &wall_edge_keys,
        terrain,
        rng,
    );
    let piers = build_harbor_piers_on_quays(&complex, boundary, terrain, rng);
    let buildings = build_watabou_buildings(
        &complex,
        boundary,
        &arterial_edge_keys,
        &wall_edge_keys,
        &gates,
        &outer_road_polylines,
        terrain,
        rng,
    );
    let farms = build_restrained_countryside_farms(
        &complex,
        plaza_center,
        inner_radius,
        &urban_dist_m,
        &outer_road_polylines,
        &buildings,
        terrain,
        rng,
    );
    let woodlands = build_hillside_and_cliff_woodlands(
        &complex,
        boundary,
        &wall_chains,
        &landmarks,
        &parks,
        &buildings,
        &farms,
        &outer_road_polylines,
        terrain,
        rng,
    );
    parks.extend(woodlands);

    let districts = build_city_districts(
        &complex,
        boundary,
        plaza_center,
        citadel_ward,
        temple_ward,
        &buildings,
        &bridges,
        terrain,
    );

    GeneratedUrbanLayout {
        plaza_center,
        inner_radius,
        urban_dist_m,
        roads,
        bridges,
        wall_chains,
        gates,
        landmarks,
        piers,
        buildings,
        parks,
        farms,
        districts,
    }
}

// ============================================================================
// Stage 2: Watabou Spiral / Morphology Seeding & Shared-Vertex Complex
// ============================================================================

fn target_inner_ward_count(boundary: &CityBoundaryConditions) -> usize {
    let base: f32 = match boundary.tier {
        SettlementTier::Metropolis => 30.0,
        SettlementTier::RegionalCenter => 22.0,
        SettlementTier::Town => 16.0,
    };
    let size_mult = (0.78 + boundary.size_index * 0.16).clamp(0.80, 1.25);
    let morph_mult = match boundary.morphology {
        CityMorphology::PlannedGrid => 1.08,
        CityMorphology::WaterfrontSpine => 0.96,
        CityMorphology::PassRibbon => 0.85,
        CityMorphology::OrganicMarket => 1.0,
        CityMorphology::NomadicCamp => 0.82,
    };
    (base * size_mult * morph_mult).round().clamp(13.0, 38.0) as usize
}

fn find_dry_core_center(terrain: &TerrainView<'_>) -> CityPoint2 {
    let cx = terrain.world_w * 0.5;
    let cy = terrain.world_h * 0.5;
    let mut best = CityPoint2::new(cx, cy);
    let mut best_score = f32::INFINITY;

    for gy in (terrain.gh / 5)..(terrain.gh * 4 / 5) {
        for gx in (terrain.gw / 5)..(terrain.gw * 4 / 5) {
            let idx = gy * terrain.gw + gx;
            if terrain.surface[idx] != CitySurfaceKind::DryLand
                || terrain.slope_deg[idx] > CITY_PLAN_MAX_BUILDABLE_SLOPE_DEG * 0.82
            {
                continue;
            }
            let wx = (gx as f32 + 0.5) * terrain.cell_m;
            let wy = (gy as f32 + 0.5) * terrain.cell_m;
            let d = (wx - cx).hypot(wy - cy);
            let water_pen = if terrain.dist_water_m[idx] < 55.0 {
                (55.0 - terrain.dist_water_m[idx]) * 2.2
            } else {
                0.0
            };
            let score = d + terrain.slope_deg[idx] * 5.0 + water_pen;
            if score < best_score {
                best_score = score;
                best = CityPoint2::new(wx, wy);
            }
        }
    }
    best
}

fn generate_watabou_morphology_seeds(
    morphology: CityMorphology,
    primary_axis: f32,
    core_center: CityPoint2,
    target_inner: usize,
    terrain: &TerrainView<'_>,
    rng: &mut ChaCha8Rng,
) -> Vec<CityPoint2> {
    let mut seeds = Vec::with_capacity(target_inner * 7);
    let margin = 16.0;
    let scale = terrain.world_w / 1_120.0;
    let cos_a = primary_axis.cos();
    let sin_a = primary_axis.sin();

    match morphology {
        CityMorphology::PlannedGrid => {
            // Imperial Planned Metropolis: concentric sweeping oval rings + brick-staggered
            // radial sectors aligned to the coastal/valley axis (orderly planned hierarchy with
            // graceful curving boulevards — ZERO rigid 90-degree Cartesian checkerboards!).
            seeds.push(core_center);
            let ring_steps = [54.0_f32, 62.0, 58.0, 68.0, 64.0, 72.0];
            let mut r_acc = 0.0_f32;
            let base_rot = primary_axis + rng.random_range(-0.18..0.18);
            let aspect_x = 1.16_f32;
            let aspect_y = 0.88_f32;
            let phase_w: f32 = rng.random_range(0.0..TAU);
            for (ri, &dr) in ring_steps.iter().enumerate() {
                r_acc += dr * scale;
                if r_acc > terrain.world_w.min(terrain.world_h) * 0.44 {
                    break;
                }
                let circ = TAU * r_acc;
                let target_arc = (52.0 + (ri as f32) * 4.5) * scale;
                let n_sec = ((circ / target_arc).round() as usize).clamp(6, 26);
                // Half-sector brick stagger on alternating rings breaks straight radial spokes
                // while keeping concentric ring boulevards sweeping smoothly around the core!
                let stagger = if ri % 2 == 1 { PI / n_sec as f32 } else { 0.0 };
                for k in 0..n_sec {
                    let theta =
                        (k as f32 / n_sec as f32) * TAU + stagger + rng.random_range(-0.11..0.11);
                    let r_wave = 1.0 + 0.08 * (theta * 2.0 + phase_w).sin();
                    let r = r_acc * r_wave * rng.random_range(0.92..1.08);
                    let lx = theta.cos() * r * aspect_x;
                    let ly = theta.sin() * r * aspect_y;
                    let px = core_center.x_m + lx * base_rot.cos() - ly * base_rot.sin();
                    let py = core_center.y_m + lx * base_rot.sin() + ly * base_rot.cos();
                    let cand = CityPoint2::new(px, py);
                    if px > margin
                        && px < terrain.world_w - margin
                        && py > margin
                        && py < terrain.world_h - margin
                        && seeds.iter().all(|s| s.distance_to(cand) > 30.0 * scale)
                    {
                        seeds.push(cand);
                    }
                }
            }
            // Organic spiral outer framing outside the imperial rings.
            let sa = rng.random_range(0.0..TAU);
            for i in 12..140 {
                let fi = i as f32;
                let a = sa + fi.sqrt() * 5.0 + rng.random_range(-0.35..0.35);
                let r = (38.0 * fi.sqrt() + fi * (2.2 + rng.random_range(0.0..1.4))) * scale;
                let px = core_center.x_m + a.cos() * r;
                let py = core_center.y_m + a.sin() * r;
                if px > margin
                    && px < terrain.world_w - margin
                    && py > margin
                    && py < terrain.world_h - margin
                    && seeds
                        .iter()
                        .all(|s| s.distance_to(CityPoint2::new(px, py)) > 40.0 * scale)
                {
                    seeds.push(CityPoint2::new(px, py));
                }
            }
        }
        CityMorphology::WaterfrontSpine | CityMorphology::PassRibbon => {
            // Non-uniform Watabou-style organic irregular spiral (high angular & radial variance so
            // Voronoi wards naturally vary in size, elongation, and shape — ZERO uniform honeycomb!).
            let (sx, sy) = if morphology == CityMorphology::PassRibbon {
                (1.38_f32, 0.74_f32)
            } else {
                (1.28_f32, 0.80_f32)
            };
            let sa = rng.random_range(0.0..TAU);
            let total_n = (target_inner * 5).clamp(115, 180);
            seeds.push(core_center);
            for i in 1..total_n {
                let fi = i as f32;
                // Watabou `sqrt(i) * 5` spiral + organic angular & radial irregularity!
                let a = sa + fi.sqrt() * 5.0 + rng.random_range(-0.42..0.42);
                let r_base = (38.0 * fi.sqrt() + fi * 1.9) * scale;
                let r = r_base * rng.random_range(0.76..1.24);
                let lx = a.cos() * r * sx;
                let ly = a.sin() * r * sy;
                let px = core_center.x_m + lx * cos_a - ly * sin_a;
                let py = core_center.y_m + lx * sin_a + ly * cos_a;
                let cand = CityPoint2::new(px, py);
                if px > margin
                    && px < terrain.world_w - margin
                    && py > margin
                    && py < terrain.world_h - margin
                    && seeds.iter().all(|s| s.distance_to(cand) > 26.0 * scale)
                {
                    seeds.push(cand);
                }
            }
        }
        CityMorphology::OrganicMarket | CityMorphology::NomadicCamp => {
            // Non-uniform Watabou irregular spiral with natural ward-size diversity.
            let sa = rng.random_range(0.0..TAU);
            let total_n = (target_inner * 5).clamp(115, 180);
            seeds.push(core_center);
            for i in 1..total_n {
                let fi = i as f32;
                let a = sa + fi.sqrt() * 5.0 + rng.random_range(-0.45..0.45);
                let r_base = (39.0 * fi.sqrt() + fi * 2.0) * scale;
                let r = r_base * rng.random_range(0.76..1.24);
                let px = core_center.x_m + a.cos() * r;
                let py = core_center.y_m + a.sin() * r;
                let cand = CityPoint2::new(px, py);
                if px > margin
                    && px < terrain.world_w - margin
                    && py > margin
                    && py < terrain.world_h - margin
                    && seeds.iter().all(|s| s.distance_to(cand) > 26.0 * scale)
                {
                    seeds.push(cand);
                }
            }
        }
    }

    // Add sparse perimeter anchor seeds so outer Voronoi cells stay bounded cleanly.
    for k in 0..16 {
        let a = (k as f32 / 16.0) * TAU + 0.17;
        let px = (terrain.world_w * 0.5 + a.cos() * terrain.world_w * 0.48)
            .clamp(margin, terrain.world_w - margin);
        let py = (terrain.world_h * 0.5 + a.sin() * terrain.world_h * 0.48)
            .clamp(margin, terrain.world_h - margin);
        let pt = CityPoint2::new(px, py);
        if seeds.iter().all(|s| s.distance_to(pt) > 70.0 * scale) {
            seeds.push(pt);
        }
    }

    seeds
}

fn build_shared_ward_complex(
    mut seeds: Vec<CityPoint2>,
    morphology: CityMorphology,
    terrain: &TerrainView<'_>,
) -> SharedWardComplex {
    // Watabou selective central Lloyd relaxation (`Model.hx` L107-120):
    // relax ONLY the central 4 seeds (3 passes) so the plaza & inner core are crisp
    // while outer blocks preserve authentic irregular medieval polygon variety!
    let relax_passes = if morphology == CityMorphology::PlannedGrid {
        0
    } else {
        3
    };
    let relax_count = 4.min(seeds.len());
    for _ in 0..relax_passes {
        let polys = compute_voronoi_polygons(&seeds, terrain.world_w, terrain.world_h);
        for i in 0..relax_count {
            if polys[i].len() >= 3 {
                let (_, c) = polygon_area_and_centroid(&polys[i]);
                seeds[i] = CityPoint2::new(
                    c.x_m.clamp(20.0, terrain.world_w - 20.0),
                    c.y_m.clamp(20.0, terrain.world_h - 20.0),
                );
            }
        }
    }

    let raw_polys = compute_voronoi_polygons(&seeds, terrain.world_w, terrain.world_h);

    // Weld vertices with 3x3 spatial bucket tolerance (0.75 m) into the single shared vertex arena.
    const WELD_TOL: f32 = 0.75;
    let mut vertices: Vec<CityPoint2> = Vec::new();
    let mut buckets: HashMap<(i32, i32), Vec<usize>> = HashMap::new();
    let mut wards: Vec<WardPatch> = Vec::with_capacity(raw_polys.len());

    for mut poly in raw_polys {
        ensure_positive_winding(&mut poly);
        if poly.len() < 3 {
            continue;
        }
        let mut vids = Vec::with_capacity(poly.len());
        for p in &poly {
            let vid = intern_welded_vertex(&mut vertices, &mut buckets, *p, WELD_TOL);
            if vids.last().copied() != Some(vid) {
                vids.push(vid);
            }
        }
        if vids.len() >= 2 && vids.first() == vids.last() {
            vids.pop();
        }
        if vids.len() < 3 {
            continue;
        }
        let resolved: Vec<CityPoint2> = vids.iter().map(|&id| vertices[id]).collect();
        let (area, centroid) = polygon_area_and_centroid(&resolved);
        if area.abs() < 220.0 {
            continue;
        }
        let compactness = polygon_compactness(&resolved, area.abs());
        let (t_class, mean_elev, mean_slope, min_dw) =
            classify_patch_terrain(&resolved, centroid, terrain);
        wards.push(WardPatch {
            vertex_ids: vids,
            centroid,
            area: area.abs(),
            compactness,
            terrain: t_class,
            mean_elev,
            mean_slope,
            min_dist_water: min_dw,
            neighbors: Vec::new(),
            archetype: match t_class {
                WardTerrain::Water => WardArchetype::Water,
                WardTerrain::Cliff => WardArchetype::Cliff,
                WardTerrain::Buildable => WardArchetype::Wild,
            },
        });
    }

    let mut complex = SharedWardComplex {
        vertices,
        wards,
        edges: Vec::new(),
        vertex_edges: Vec::new(),
    };
    complex.rebuild_edges(terrain);
    complex
}

/// Watabou `Model.optimizeJunctions`: collapses ward edges shorter than `min_len_m` to their
/// midpoint across ALL sharing patches, eliminating sliver edges and pinched micro-triangles.
fn optimize_junctions(complex: &mut SharedWardComplex, min_len_m: f32, terrain: &TerrainView<'_>) {
    for _pass in 0..2 {
        let mut merged_any = false;
        // Collect short interior edges (avoid collapsing window-border corners).
        let short_edges: Vec<(usize, usize)> = complex
            .edges
            .iter()
            .filter(|e| {
                e.length_m < min_len_m
                    && e.ward_a.is_some()
                    && e.ward_b.is_some()
                    && !is_near_window_border(complex.vertices[e.u], terrain)
                    && !is_near_window_border(complex.vertices[e.v], terrain)
            })
            .map(|e| (e.u, e.v))
            .collect();

        let mut merged_verts: HashSet<usize> = HashSet::new();
        for (u, v) in short_edges {
            if merged_verts.contains(&u) || merged_verts.contains(&v) {
                continue;
            }
            let mid = CityPoint2::new(
                (complex.vertices[u].x_m + complex.vertices[v].x_m) * 0.5,
                (complex.vertices[u].y_m + complex.vertices[v].y_m) * 0.5,
            );
            // Check no incident ward would collapse below 3 distinct vertices.
            let mut safe = true;
            for w in &complex.wards {
                if w.vertex_ids.contains(&u) || w.vertex_ids.contains(&v) {
                    let mut sim: Vec<usize> = w
                        .vertex_ids
                        .iter()
                        .map(|&id| if id == v { u } else { id })
                        .collect();
                    sim.dedup();
                    if sim.len() >= 2 && sim.first() == sim.last() {
                        sim.pop();
                    }
                    if sim.len() < 3 {
                        safe = false;
                        break;
                    }
                }
            }
            if !safe {
                continue;
            }
            complex.vertices[u] = mid;
            for w in &mut complex.wards {
                for id in &mut w.vertex_ids {
                    if *id == v {
                        *id = u;
                    }
                }
                w.vertex_ids.dedup();
                if w.vertex_ids.len() >= 2 && w.vertex_ids.first() == w.vertex_ids.last() {
                    w.vertex_ids.pop();
                }
            }
            merged_verts.insert(u);
            merged_verts.insert(v);
            merged_any = true;
        }
        if merged_any {
            complex.refresh_geometry(terrain);
        } else {
            break;
        }
    }
}

fn is_near_window_border(p: CityPoint2, terrain: &TerrainView<'_>) -> bool {
    p.x_m < 8.0 || p.x_m > terrain.world_w - 8.0 || p.y_m < 8.0 || p.y_m > terrain.world_h - 8.0
}

// ============================================================================
// Stage 3: Single-Connected Inner City Growth & Waterfront Vertex Snapping
// ============================================================================

fn grow_connected_inner_city(
    complex: &mut SharedWardComplex,
    boundary: &CityBoundaryConditions,
    primary_axis: f32,
    core_center: CityPoint2,
    target_inner: usize,
    terrain: &TerrainView<'_>,
) -> (usize, Option<usize>, f32, Vec<bool>) {
    // Pick compact central buildable patch as Plaza (`Market`).
    let plaza_ward = (0..complex.wards.len())
        .filter(|&i| {
            complex.wards[i].terrain == WardTerrain::Buildable
                && !ward_touches_window_border(complex, i, terrain)
        })
        .min_by(|&a, &b| {
            let sa = complex.wards[a].centroid.distance_to(core_center)
                - complex.wards[a].compactness * 26.0;
            let sb = complex.wards[b].centroid.distance_to(core_center)
                - complex.wards[b].compactness * 26.0;
            sa.total_cmp(&sb)
        })
        .unwrap_or(0);

    let plaza_c = complex.wards[plaza_ward].centroid;
    // 4-connected dry-land component of the plaza separates the city's bank from far banks across rivers.
    let same_bank = compute_same_bank_mask(plaza_c, core_center, terrain);
    let cos_a = primary_axis.cos();
    let sin_a = primary_axis.sin();

    // Anisotropic growth metric honoring CityMorphology.
    let (aniso_x, aniso_y) = match boundary.morphology {
        CityMorphology::PassRibbon => (0.68_f32, 1.48_f32),
        CityMorphology::WaterfrontSpine => (0.76_f32, 1.32_f32),
        CityMorphology::PlannedGrid => (0.94_f32, 1.06_f32),
        CityMorphology::OrganicMarket | CityMorphology::NomadicCamp => (1.0_f32, 1.0_f32),
    };

    let mut selected: HashSet<usize> = HashSet::new();
    let mut rescued_water_wards: HashSet<usize> = HashSet::new();
    let mut heap = BinaryHeap::new();
    selected.insert(plaza_ward);
    for &nb in &complex.wards[plaza_ward].neighbors {
        heap.push(HeapNode {
            cost: ward_growth_score(
                complex, nb, plaza_c, cos_a, sin_a, aniso_x, aniso_y, boundary,
            ),
            index: nb,
        });
    }

    while selected.len() < target_inner {
        let Some(top) = heap.pop() else {
            break;
        };
        let wid = top.index;
        let c = complex.wards[wid].centroid;
        if selected.contains(&wid)
            || complex.wards[wid].terrain != WardTerrain::Buildable
            || !same_bank[terrain.idx(c.x_m, c.y_m)]
            || ward_touches_window_border(complex, wid, terrain)
        {
            continue;
        }
        // Keep the city well framed inside the canvas margin (leaving space for gates & suburbs).
        if c.x_m < terrain.world_w * 0.10
            || c.x_m > terrain.world_w * 0.90
            || c.y_m < terrain.world_h * 0.09
            || c.y_m > terrain.world_h * 0.91
        {
            continue;
        }
        selected.insert(wid);
        for &nb in &complex.wards[wid].neighbors {
            if !selected.contains(&nb) {
                heap.push(HeapNode {
                    cost: ward_growth_score(
                        complex, nb, plaza_c, cos_a, sin_a, aniso_x, aniso_y, boundary,
                    ),
                    index: nb,
                });
            }
        }
    }

    // Defensive perimeter convexification & riverbank/shoreline pocket rescue (3 passes):
    // 1. Absorb buildable concave pockets & narrow dry strips wedged between the wall and water.
    // 2. Rescue river/coast-straddling Voronoi wards that were classified `Water` only because
    //    their far half overhangs the channel, yet contain a substantial flat dry bench on the
    //    city's bank (eliminates 25-65 m empty bays/notches between the wall and the riverbank!).
    let mut approx_r = 120.0_f32;
    for &wid in &selected {
        approx_r = approx_r.max(complex.wards[wid].centroid.distance_to(plaza_c));
    }
    for _pass in 0..3 {
        let mut pockets: Vec<(usize, bool)> = Vec::new();
        for wid in 0..complex.wards.len() {
            if selected.contains(&wid) || ward_touches_window_border(complex, wid, terrain) {
                continue;
            }
            let w = &complex.wards[wid];
            let inner_nbs = w
                .neighbors
                .iter()
                .filter(|nb| selected.contains(nb))
                .count();
            if inner_nbs == 0 {
                continue;
            }
            if w.terrain == WardTerrain::Buildable {
                let c = w.centroid;
                if w.mean_slope > CITY_PLAN_MAX_BUILDABLE_SLOPE_DEG * 0.78
                    || !same_bank[terrain.idx(c.x_m, c.y_m)]
                    || c.x_m < terrain.world_w * 0.08
                    || c.x_m > terrain.world_w * 0.92
                    || c.y_m < terrain.world_h * 0.08
                    || c.y_m > terrain.world_h * 0.92
                {
                    continue;
                }
                let all_inner = !w.neighbors.is_empty() && inner_nbs == w.neighbors.len();
                let concave_pocket = inner_nbs >= 2 && c.distance_to(plaza_c) <= approx_r * 1.14;
                let water_nbs = w
                    .neighbors
                    .iter()
                    .filter(|&&nb| complex.wards[nb].terrain == WardTerrain::Water)
                    .count();
                let trapped_waterfront_strip = (water_nbs >= 1 || w.min_dist_water < 18.0)
                    && (inner_nbs + water_nbs) >= 2
                    && c.distance_to(plaza_c) <= approx_r * 0.96;
                if all_inner || concave_pocket || trapped_waterfront_strip {
                    pockets.push((wid, false));
                }
            } else if w.terrain == WardTerrain::Water {
                let poly = complex.ward_polygon(wid);
                let (dry_area_m2, buildable_ratio, dry_c) =
                    ward_same_bank_dry_stats(&poly, &same_bank, terrain);
                if buildable_ratio < 0.68
                    || dry_c.x_m < terrain.world_w * 0.08
                    || dry_c.x_m > terrain.world_w * 0.92
                    || dry_c.y_m < terrain.world_h * 0.08
                    || dry_c.y_m > terrain.world_h * 0.92
                {
                    continue;
                }
                let d_plaza = dry_c.distance_to(plaza_c);
                let bay_notch =
                    inner_nbs >= 2 && dry_area_m2 >= 360.0 && d_plaza <= approx_r * 1.22;
                let bank_shelf =
                    inner_nbs >= 1 && dry_area_m2 >= 1_100.0 && d_plaza <= approx_r * 0.96;
                if bay_notch || bank_shelf {
                    pockets.push((wid, true));
                }
            }
        }
        if pockets.is_empty() {
            break;
        }
        for (wid, is_rescued) in pockets {
            selected.insert(wid);
            if is_rescued {
                rescued_water_wards.insert(wid);
            }
        }
    }

    // Mark temporary inner role (refined later in assign_watabou_ward_archetypes).
    for &wid in &selected {
        complex.wards[wid].archetype = WardArchetype::Craftsmen;
    }
    complex.wards[plaza_ward].archetype = WardArchetype::Market;

    // Select Citadel (`Castle`) if tagged: highest-elevation compact perimeter inner ward
    // (or bordering outer high-ground ward), just like Watabou `Model.hx` L129-135!
    let citadel_ward = if boundary.has_tag(CityFeatureTag::Citadel) && selected.len() >= 6 {
        let candidate = selected
            .iter()
            .copied()
            .filter(|&wid| {
                wid != plaza_ward
                    && !rescued_water_wards.contains(&wid)
                    && complex.wards[wid].compactness >= 0.56
                    && complex.wards[wid].neighbors.iter().any(|nb| {
                        !selected.contains(nb) && complex.wards[*nb].terrain != WardTerrain::Water
                    })
            })
            .max_by(|&a, &b| {
                let sa = complex.wards[a].mean_elev
                    + complex.wards[a].centroid.distance_to(plaza_c) * 0.08
                    + complex.wards[a].compactness * 14.0;
                let sb = complex.wards[b].mean_elev
                    + complex.wards[b].centroid.distance_to(plaza_c) * 0.08
                    + complex.wards[b].compactness * 14.0;
                sa.total_cmp(&sb)
            });
        if let Some(cw) = candidate {
            complex.wards[cw].archetype = WardArchetype::Castle;
        }
        candidate
    } else {
        None
    };

    let mut max_r = 120.0_f32;
    for &wid in &selected {
        for &vid in &complex.wards[wid].vertex_ids {
            max_r = max_r.max(complex.vertices[vid].distance_to(plaza_c));
        }
    }
    let inner_radius = (max_r * 0.88).clamp(130.0, terrain.world_h * 0.44);
    (plaza_ward, citadel_ward, inner_radius, same_bank)
}

/// 4-connected dry-land flood fill from `plaza_center`, separating the city's bank from
/// water bodies and far banks across narrow rivers.
fn compute_same_bank_mask(
    plaza_center: CityPoint2,
    core_center: CityPoint2,
    terrain: &TerrainView<'_>,
) -> Vec<bool> {
    let gw = terrain.gw;
    let gh = terrain.gh;
    let mut mask = vec![false; gw * gh];
    let mut seed = terrain.idx(plaza_center.x_m, plaza_center.y_m);
    if terrain.surface[seed] != CitySurfaceKind::DryLand {
        seed = terrain.idx(core_center.x_m, core_center.y_m);
    }
    if terrain.surface[seed] != CitySurfaceKind::DryLand {
        if let Some(i) = terrain
            .surface
            .iter()
            .position(|&s| s == CitySurfaceKind::DryLand)
        {
            seed = i;
        } else {
            return mask;
        }
    }
    let mut q = VecDeque::new();
    mask[seed] = true;
    q.push_back(seed);
    while let Some(cur) = q.pop_front() {
        let cx = (cur % gw) as isize;
        let cy = (cur / gw) as isize;
        for (dx, dy) in [(-1_isize, 0_isize), (1, 0), (0, -1), (0, 1)] {
            let nx = cx + dx;
            let ny = cy + dy;
            if nx < 0 || nx >= gw as isize || ny < 0 || ny >= gh as isize {
                continue;
            }
            let ni = ny as usize * gw + nx as usize;
            if !mask[ni] && terrain.surface[ni] == CitySurfaceKind::DryLand {
                mask[ni] = true;
                q.push_back(ni);
            }
        }
    }
    mask
}

/// Measures the buildable dry area (`m^2`), buildable fraction, and centroid of `poly`
/// strictly on the city's `same_bank` dry-land component.
fn ward_same_bank_dry_stats(
    poly: &[CityPoint2],
    same_bank: &[bool],
    terrain: &TerrainView<'_>,
) -> (f32, f32, CityPoint2) {
    if poly.len() < 3 {
        return (0.0, 0.0, CityPoint2::new(0.0, 0.0));
    }
    let (min_x, max_x, min_y, max_y) = poly_bounds(poly);
    let gx0 =
        ((min_x / terrain.cell_m).floor() as isize).clamp(0, terrain.gw as isize - 1) as usize;
    let gx1 = ((max_x / terrain.cell_m).ceil() as isize).clamp(0, terrain.gw as isize - 1) as usize;
    let gy0 =
        ((min_y / terrain.cell_m).floor() as isize).clamp(0, terrain.gh as isize - 1) as usize;
    let gy1 = ((max_y / terrain.cell_m).ceil() as isize).clamp(0, terrain.gh as isize - 1) as usize;

    let mut same_bank_cells = 0usize;
    let mut buildable_cells = 0usize;
    let mut sx = 0.0_f32;
    let mut sy = 0.0_f32;

    for gy in gy0..=gy1 {
        let wy = (gy as f32 + 0.5) * terrain.cell_m;
        for gx in gx0..=gx1 {
            let wx = (gx as f32 + 0.5) * terrain.cell_m;
            let p = CityPoint2::new(wx, wy);
            if !point_in_polygon(p, poly) {
                continue;
            }
            let idx = gy * terrain.gw + gx;
            if same_bank[idx] {
                same_bank_cells += 1;
                if terrain.slope_deg[idx] <= CITY_PLAN_MAX_BUILDABLE_SLOPE_DEG {
                    buildable_cells += 1;
                    sx += wx;
                    sy += wy;
                }
            }
        }
    }
    if buildable_cells == 0 {
        return (0.0, 0.0, CityPoint2::new(0.0, 0.0));
    }
    let cell_area = terrain.cell_m * terrain.cell_m;
    let dry_area_m2 = buildable_cells as f32 * cell_area;
    let ratio = buildable_cells as f32 / same_bank_cells.max(1) as f32;
    let centroid = CityPoint2::new(sx / buildable_cells as f32, sy / buildable_cells as f32);
    (dry_area_m2, ratio, centroid)
}

#[allow(clippy::too_many_arguments)]
fn ward_growth_score(
    complex: &SharedWardComplex,
    wid: usize,
    plaza_c: CityPoint2,
    cos_a: f32,
    sin_a: f32,
    aniso_x: f32,
    aniso_y: f32,
    boundary: &CityBoundaryConditions,
) -> f32 {
    let w = &complex.wards[wid];
    let dx = w.centroid.x_m - plaza_c.x_m;
    let dy = w.centroid.y_m - plaza_c.y_m;
    let lx = dx * cos_a + dy * sin_a;
    let ly = -dx * sin_a + dy * cos_a;
    let dist = (lx * aniso_x).hypot(ly * aniso_y);
    let slope_pen = w.mean_slope * 4.5;
    let port_bonus =
        if boundary.morphology == CityMorphology::WaterfrontSpine && w.min_dist_water < 42.0 {
            -32.0
        } else {
            0.0
        };
    dist + slope_pen + port_bonus
}

fn ward_touches_window_border(
    complex: &SharedWardComplex,
    wid: usize,
    terrain: &TerrainView<'_>,
) -> bool {
    complex.wards[wid]
        .vertex_ids
        .iter()
        .any(|&vid| is_near_window_border(complex.vertices[vid], terrain))
}

fn snap_inner_waterfront_vertices(
    complex: &mut SharedWardComplex,
    plaza_ward: usize,
    same_bank: &[bool],
    terrain: &TerrainView<'_>,
) {
    let mut inner_verts: Vec<usize> = {
        let mut set: HashSet<usize> = HashSet::new();
        for w in &complex.wards {
            if w.archetype.is_inner() {
                for &vid in &w.vertex_ids {
                    set.insert(vid);
                }
            }
        }
        let mut v: Vec<usize> = set.into_iter().collect();
        v.sort_unstable();
        v
    };
    let plaza_c = complex.wards[plaza_ward].centroid;
    let quay_snap_dw = terrain.cell_m * 1.05;

    let mut changed = false;
    for vid in inner_verts.drain(..) {
        let p = complex.vertices[vid];
        let ti = terrain.idx(p.x_m, p.y_m);
        if same_bank[ti] {
            continue;
        }
        // Compute a strictly near-bank dry anchor from the incident inner wards so rescued
        // riverbank-straddling wards always pull back to the city's bank, never across the river.
        let mut sx = 0.0_f32;
        let mut sy = 0.0_f32;
        let mut cnt = 0.0_f32;
        for (wid, w) in complex.wards.iter().enumerate() {
            if !w.archetype.is_inner() || !w.vertex_ids.contains(&vid) {
                continue;
            }
            let mut wsx = 0.0_f32;
            let mut wsy = 0.0_f32;
            let mut wcnt = 0.0_f32;
            for &other_vid in &w.vertex_ids {
                let op = complex.vertices[other_vid];
                if same_bank[terrain.idx(op.x_m, op.y_m)] {
                    wsx += op.x_m;
                    wsy += op.y_m;
                    wcnt += 1.0;
                }
            }
            if wcnt > 0.0 {
                sx += wsx / wcnt;
                sy += wsy / wcnt;
                cnt += 1.0;
            } else {
                let poly = complex.ward_polygon(wid);
                let (area, _, dry_c) = ward_same_bank_dry_stats(&poly, same_bank, terrain);
                if area > 0.0 {
                    sx += dry_c.x_m;
                    sy += dry_c.y_m;
                    cnt += 1.0;
                }
            }
        }
        let candidate_target = if cnt > 0.0 {
            CityPoint2::new(sx / cnt, sy / cnt)
        } else {
            plaza_c
        };
        let target = if same_bank[terrain.idx(candidate_target.x_m, candidate_target.y_m)] {
            candidate_target
        } else {
            plaza_c
        };

        // If any non-inner dry/far-bank ward also shares `vid`, detach a fresh vertex for inner
        // wards so far-bank suburbs/farms are never dragged across the river channel!
        let shared_with_outer_dry = complex.wards.iter().any(|w| {
            !w.archetype.is_inner()
                && w.terrain != WardTerrain::Water
                && w.vertex_ids.contains(&vid)
        });

        let mut snapped: Option<CityPoint2> = None;
        for step in 1..=48 {
            let t = step as f32 / 48.0;
            let cand = CityPoint2::new(
                p.x_m + (target.x_m - p.x_m) * t,
                p.y_m + (target.y_m - p.y_m) * t,
            );
            let ci = terrain.idx(cand.x_m, cand.y_m);
            if same_bank[ci] && sample_dist_water_bilinear(cand, terrain) >= quay_snap_dw {
                snapped = Some(cand);
                break;
            }
        }
        if snapped.is_none() {
            for step in 1..=48 {
                let t = step as f32 / 48.0;
                let cand = CityPoint2::new(
                    p.x_m + (target.x_m - p.x_m) * t,
                    p.y_m + (target.y_m - p.y_m) * t,
                );
                if same_bank[terrain.idx(cand.x_m, cand.y_m)] {
                    snapped = Some(cand);
                    break;
                }
            }
        }
        let Some(cand) = snapped else {
            continue;
        };

        if shared_with_outer_dry {
            let new_vid = complex.vertices.len();
            complex.vertices.push(cand);
            for w in &mut complex.wards {
                if w.archetype.is_inner() {
                    for id in &mut w.vertex_ids {
                        if *id == vid {
                            *id = new_vid;
                        }
                    }
                }
            }
        } else {
            complex.vertices[vid] = cand;
        }
        changed = true;
    }

    if changed {
        complex.refresh_geometry(terrain);
        // Drop any rescued straddling ward that collapsed into a degenerate sliver after snapping.
        let mut dropped_any = false;
        for wid in 0..complex.wards.len() {
            if wid == plaza_ward || !complex.wards[wid].archetype.is_inner() {
                continue;
            }
            let poly = complex.ward_polygon(wid);
            let c = complex.wards[wid].centroid;
            let all_on_bank = poly
                .iter()
                .all(|&pt| same_bank[terrain.idx(pt.x_m, pt.y_m)]);
            if signed_area(&poly) < 200.0
                || !all_on_bank
                || polygon_self_intersects(&poly)
                || !same_bank[terrain.idx(c.x_m, c.y_m)]
            {
                complex.wards[wid].archetype = WardArchetype::Water;
                dropped_any = true;
            }
        }
        if dropped_any {
            complex.refresh_geometry(terrain);
        }
    }
}

/// After `snap_inner_waterfront_vertices` pulls shared vertices onto the near shoreline,
/// small straddling `Water` wedges wedged between two inner wards and the river/coast shrink
/// into tiny dry triangles (flipping to `Buildable`). Absorbing those concave waterfront wedges
/// eliminates residual V-notches along the quay without protruding past the city envelope.
fn absorb_post_snap_waterfront_notches(
    complex: &mut SharedWardComplex,
    plaza_ward: usize,
    inner_radius: f32,
    same_bank: &[bool],
    terrain: &TerrainView<'_>,
) {
    let plaza_c = complex.wards[plaza_ward].centroid;
    for _pass in 0..2 {
        let mut to_absorb: Vec<usize> = Vec::new();
        for wid in 0..complex.wards.len() {
            let w = &complex.wards[wid];
            if w.archetype.is_inner() || ward_touches_window_border(complex, wid, terrain) {
                continue;
            }
            let inner_nbs = w
                .neighbors
                .iter()
                .filter(|&&nb| complex.wards[nb].archetype.is_inner())
                .count();
            if inner_nbs < 2 {
                continue;
            }
            let poly = complex.ward_polygon(wid);
            let (dry_area_m2, buildable_ratio, dry_c) =
                ward_same_bank_dry_stats(&poly, same_bank, terrain);
            if dry_area_m2 < 180.0
                || dry_area_m2 < w.area * 0.50
                || buildable_ratio < 0.65
                || dry_c.distance_to(plaza_c) > inner_radius * 1.32
            {
                continue;
            }
            let near_water = w.terrain == WardTerrain::Water
                || w.min_dist_water < 28.0
                || w.neighbors
                    .iter()
                    .any(|&nb| complex.wards[nb].terrain == WardTerrain::Water);
            if near_water {
                to_absorb.push(wid);
            }
        }
        if to_absorb.is_empty() {
            break;
        }
        for wid in to_absorb {
            complex.wards[wid].archetype = WardArchetype::Craftsmen;
        }
        snap_inner_waterfront_vertices(complex, plaza_ward, same_bank, terrain);
    }
}

/// Drops perimeter inner wards that collapse into indefensible acute needle salients
/// (compactness `< 0.36` with a `< 35 deg` outer spike and `<= 2` inner neighbors),
/// keeping the remaining walled core strictly single-connected.
fn prune_acute_perimeter_salients(
    complex: &mut SharedWardComplex,
    plaza_ward: usize,
    citadel_ward: Option<usize>,
    terrain: &TerrainView<'_>,
) {
    let mut dropped_any = false;
    for wid in 0..complex.wards.len() {
        if wid == plaza_ward
            || Some(wid) == citadel_ward
            || !complex.wards[wid].archetype.is_inner()
        {
            continue;
        }
        let inner_nbs = complex.wards[wid]
            .neighbors
            .iter()
            .filter(|&&nb| complex.wards[nb].archetype.is_inner())
            .count();
        if inner_nbs > 2 || complex.wards[wid].compactness >= 0.36 {
            continue;
        }
        let poly = complex.ward_polygon(wid);
        let m = poly.len();
        if m < 3 {
            continue;
        }
        let mut min_interior_angle = PI;
        for i in 0..m {
            let prev = poly[(i + m - 1) % m];
            let curr = poly[i];
            let next = poly[(i + 1) % m];
            let d1 = norm2(prev.x_m - curr.x_m, prev.y_m - curr.y_m);
            let d2 = norm2(next.x_m - curr.x_m, next.y_m - curr.y_m);
            let ang = (d1.0 * d2.0 + d1.1 * d2.1).clamp(-1.0, 1.0).acos();
            min_interior_angle = min_interior_angle.min(ang);
        }
        if min_interior_angle >= 0.61 {
            // >= 35 deg: not a needle salient.
            continue;
        }
        // Only prune if removing `wid` keeps the inner city single-connected.
        let prev_arch = complex.wards[wid].archetype;
        complex.wards[wid].archetype = WardArchetype::Wild;
        let inner_total = complex
            .wards
            .iter()
            .filter(|w| w.archetype.is_inner())
            .count();
        let mut visited = HashSet::new();
        let mut q = VecDeque::new();
        visited.insert(plaza_ward);
        q.push_back(plaza_ward);
        while let Some(u) = q.pop_front() {
            for &nb in &complex.wards[u].neighbors {
                if complex.wards[nb].archetype.is_inner() && visited.insert(nb) {
                    q.push_back(nb);
                }
            }
        }
        if visited.len() == inner_total {
            dropped_any = true;
        } else {
            complex.wards[wid].archetype = prev_arch;
        }
    }
    if dropped_any {
        complex.refresh_geometry(terrain);
    }
}

// ============================================================================
// Stage 4: Curtain Wall Extraction, In-Place Shared-Vertex Smoothing & Gates
// ============================================================================

struct GateCandidate {
    vertex: usize,
    incoming: Option<IncomingMacroRoad>,
}

/// Wall loops, wall edge keys, gate candidates, and optional citadel wall loop.
type WallsAndGates = (
    Vec<Vec<usize>>,
    HashSet<(usize, usize)>,
    Vec<GateCandidate>,
    Option<Vec<usize>>,
);

fn extract_and_smooth_walls_and_gates(
    complex: &mut SharedWardComplex,
    boundary: &CityBoundaryConditions,
    plaza_ward: usize,
    citadel_ward: Option<usize>,
    is_walled: bool,
    same_bank: &[bool],
    terrain: &TerrainView<'_>,
) -> WallsAndGates {
    // 1. Collect directed outer boundary edges of all inner wards (inner ward on left / positive winding).
    let mut directed: Vec<(usize, usize)> = Vec::new();
    let mut wall_edge_keys: HashSet<(usize, usize)> = HashSet::new();

    for (wid, w) in complex.wards.iter().enumerate() {
        if !w.archetype.is_inner() {
            continue;
        }
        let m = w.vertex_ids.len();
        for i in 0..m {
            let u = w.vertex_ids[i];
            let v = w.vertex_ids[(i + 1) % m];
            let key = edge_key(u, v);
            let is_outer = complex.vertex_edges[u]
                .iter()
                .map(|&ei| complex.edges[ei])
                .find(|e| edge_key(e.u, e.v) == key)
                .is_none_or(|e| {
                    let other = if e.ward_a == Some(wid) {
                        e.ward_b
                    } else {
                        e.ward_a
                    };
                    other.is_none_or(|oid| !complex.wards[oid].archetype.is_inner())
                });
            if is_outer {
                directed.push((u, v));
                wall_edge_keys.insert(key);
            }
        }
    }

    // Also include Citadel's inner bailey edges in wall_edge_keys so buildings stay clear!
    let citadel_wall_loop = citadel_ward.map(|cw| {
        let vids = complex.wards[cw].vertex_ids.clone();
        for i in 0..vids.len() {
            wall_edge_keys.insert(edge_key(vids[i], vids[(i + 1) % vids.len()]));
        }
        vids
    });

    // Stitch directed edges into closed loop(s).
    let mut wall_loops = stitch_closed_loops(&directed);
    // Keep the primary loop first (largest perimeter).
    wall_loops.sort_by(|a, b| {
        let la = loop_perimeter(a, &complex.vertices);
        let lb = loop_perimeter(b, &complex.vertices);
        lb.total_cmp(&la)
    });

    // Build incident-ward lookup for safe in-place smoothing.
    let mut vert_wards: Vec<Vec<usize>> = vec![Vec::new(); complex.vertices.len()];
    for (wid, w) in complex.wards.iter().enumerate() {
        for &vid in &w.vertex_ids {
            vert_wards[vid].push(wid);
        }
    }

    // 2. Unified Curvilinear Curtain-Wall & Embankment Arc Engine:
    //    Replaces ad-hoc corner chamfering with ONE clean topological algorithm on ALL outer wall
    //    edges (1-ward corners, 2-ward junctions, concave notches, AND land<->waterfront corners!):
    //    (a) 2-pass topological midpoint subdivision of every outer wall edge >= 22 m directly in
    //        `SharedWardComplex` so NO 60-85 m straight Voronoi ruler segments remain!
    //    (b) 14-pass curvature-driven arc relaxation with `allow_gentle_inner_curve = true`
    //        (supported natively by miter-based `inset_polygon_per_edge` + ear-clipping UI),
    //        aggressively pulling inward V-notches taut, rounding every corner > 15 deg into a
    //        sweeping arc, blending land<->waterfront transitions smoothly, and fitting waterfront
    //        quays cleanly along the dry river/coastal contour (`dist_water_m ~ 7.5 m`, >= 4.5 m).
    if is_walled {
        let citadel_verts: HashSet<usize> = citadel_wall_loop.iter().flatten().copied().collect();
        // Bilinear distance target (`sqrt(2) * cell_m`): clears diagonal raster water corners
        // across 45-degree riverbanks so front-row buildings stay strictly dry while the stone quay
        // hugs the Marching Squares shoreline ink (~0.9 cell inland, well under 18 m quay limit).
        let quay_target_dw = terrain.cell_m * 1.42;
        let quay_min_dw = terrain.cell_m * 1.12;

        // 2a. Subdivide EVERY long outer wall edge (both land walls & waterfront quays!) in place.
        for &min_seg_len in &[28.0_f32, 22.0_f32] {
            if let Some(main_lp) = wall_loops.first_mut() {
                let snapshot = main_lp.clone();
                let n = snapshot.len();
                let mut new_lp = Vec::with_capacity(n * 2);
                let mut did_split = false;

                for i in 0..n {
                    let u = snapshot[i];
                    let v = snapshot[(i + 1) % n];
                    new_lp.push(u);
                    if citadel_verts.contains(&u) && citadel_verts.contains(&v) {
                        continue;
                    }
                    let pu = complex.vertices[u];
                    let pv = complex.vertices[v];
                    if pu.distance_to(pv) < min_seg_len {
                        continue;
                    }
                    let is_wf = is_waterfront_wall_edge(complex, u, v, terrain);
                    let raw_mid = CityPoint2::new((pu.x_m + pv.x_m) * 0.5, (pu.y_m + pv.y_m) * 0.5);
                    let mid = if is_wf {
                        nudge_to_quay_contour(
                            raw_mid,
                            quay_target_dw,
                            quay_min_dw,
                            52.0,
                            same_bank,
                            terrain,
                        )
                    } else {
                        raw_mid
                    };
                    let mi = terrain.idx(mid.x_m, mid.y_m);
                    if !same_bank[mi] {
                        continue;
                    }
                    let key = edge_key(u, v);
                    let mid_id = complex.vertices.len();
                    complex.vertices.push(mid);
                    for ward in &mut complex.wards {
                        let m = ward.vertex_ids.len();
                        if m < 3 {
                            continue;
                        }
                        let mut patched = Vec::with_capacity(m + 1);
                        let mut changed = false;
                        for k in 0..m {
                            let a = ward.vertex_ids[k];
                            let b = ward.vertex_ids[(k + 1) % m];
                            patched.push(a);
                            if edge_key(a, b) == key {
                                patched.push(mid_id);
                                changed = true;
                            }
                        }
                        if changed {
                            ward.vertex_ids = patched;
                        }
                    }
                    wall_edge_keys.remove(&key);
                    wall_edge_keys.insert(edge_key(u, mid_id));
                    wall_edge_keys.insert(edge_key(mid_id, v));
                    new_lp.push(mid_id);
                    did_split = true;
                }
                if did_split {
                    *main_lp = new_lp;
                    complex.refresh_geometry(terrain);
                } else {
                    break;
                }
            }
        }

        // Refresh incident-ward lookup after topological perimeter subdivision.
        vert_wards = vec![Vec::new(); complex.vertices.len()];
        for (wid, w) in complex.wards.iter().enumerate() {
            for &vid in &w.vertex_ids {
                vert_wards[vid].push(wid);
            }
        }

        // 2b. 16 passes of unified curvature-driven spline relaxation across the ENTIRE wall loop!
        for _pass in 0..16 {
            for lp in &wall_loops {
                let n = lp.len();
                if n < 6 {
                    continue;
                }
                let updates: Vec<(usize, CityPoint2)> = (0..n)
                    .filter_map(|i| {
                        let prev_id = lp[(i + n - 1) % n];
                        let vid = lp[i];
                        let next_id = lp[(i + 1) % n];
                        if citadel_verts.contains(&vid) {
                            return None;
                        }
                        let p0 = complex.vertices[prev_id];
                        let p1 = complex.vertices[vid];
                        let p2 = complex.vertices[next_id];
                        let prev_wf = is_waterfront_wall_edge(complex, prev_id, vid, terrain);
                        let next_wf = is_waterfront_wall_edge(complex, vid, next_id, terrain);

                        let d1 = norm2(p1.x_m - p0.x_m, p1.y_m - p0.y_m);
                        let d2 = norm2(p2.x_m - p1.x_m, p2.y_m - p1.y_m);
                        let dot = (d1.0 * d2.0 + d1.1 * d2.1).clamp(-1.0, 1.0);
                        let turn = dot.acos();
                        let cross = d1.0 * d2.1 - d1.1 * d2.0;

                        let cand = if prev_wf && next_wf {
                            // Pure river/coastal quay: smooth tangentially & glide flush to riverbank!
                            let sm = CityPoint2::new(
                                (p0.x_m + p1.x_m * 1.4 + p2.x_m) / 3.4,
                                (p0.y_m + p1.y_m * 1.4 + p2.y_m) / 3.4,
                            );
                            nudge_to_quay_contour(
                                sm,
                                quay_target_dw,
                                quay_min_dw,
                                52.0,
                                same_bank,
                                terrain,
                            )
                        } else if prev_wf || next_wf {
                            // Land<->waterfront bastion corner: keep pinned squarely to the bank
                            // instead of rounding inland and leaving a triangular corner beach!
                            let sm = CityPoint2::new(
                                (p0.x_m + p1.x_m * 3.0 + p2.x_m) / 5.0,
                                (p0.y_m + p1.y_m * 3.0 + p2.y_m) / 5.0,
                            );
                            nudge_to_quay_contour(
                                sm,
                                quay_target_dw,
                                quay_min_dw,
                                38.0,
                                same_bank,
                                terrain,
                            )
                        } else {
                            // Pure land curtain wall: unfold inward V-notches aggressively,
                            // melt every sharp corner > 15 deg into a broad sweeping arc,
                            // and lightly tension gentle arcs without shrinking the city!
                            let f = if cross < -0.02 {
                                0.25_f32
                            } else if turn > 0.26 {
                                0.65_f32
                            } else {
                                2.4_f32
                            };
                            CityPoint2::new(
                                (p0.x_m + p1.x_m * f + p2.x_m) / (2.0 + f),
                                (p0.y_m + p1.y_m * f + p2.y_m) / (2.0 + f),
                            )
                        };
                        Some((vid, cand))
                    })
                    .collect();

                for (vid, cand) in updates {
                    let ci = terrain.idx(cand.x_m, cand.y_m);
                    if same_bank[ci]
                        && complex.is_safe_vertex_move(
                            vid,
                            cand,
                            &vert_wards[vid],
                            true,
                            true,
                            true,
                            terrain,
                        )
                    {
                        complex.vertices[vid] = cand;
                    }
                }
            }
            complex.refresh_geometry(terrain);
        }
    }

    // 3. Select Gates aligned with Sekai's real incoming macro road bearings!
    let plaza_c = complex.wards[plaza_ward].centroid;
    let citadel_verts: HashSet<usize> = citadel_wall_loop.iter().flatten().copied().collect();
    let main_loop = wall_loops.first().cloned().unwrap_or_default();

    let mut land_candidates: Vec<(usize, f32)> = Vec::new();
    let n_main = main_loop.len();
    for i in 0..n_main {
        let prev_id = main_loop[(i + n_main - 1) % n_main];
        let vid = main_loop[i];
        let next_id = main_loop[(i + 1) % n_main];
        if citadel_verts.contains(&vid)
            || is_waterfront_wall_vertex(complex, prev_id, vid, next_id, terrain)
        {
            continue;
        }
        let p = complex.vertices[vid];
        if !terrain.is_dry_buildable(p, 8.0) {
            continue;
        }
        let ang = (p.y_m - plaza_c.y_m).atan2(p.x_m - plaza_c.x_m);
        land_candidates.push((vid, ang));
    }

    let mut gates: Vec<GateCandidate> = Vec::new();
    let mut gate_angles: Vec<f32> = Vec::new();
    let min_sep = 0.62_f32; // ~35.5 deg minimum separation between gates

    // First match every real Sekai incoming macro road bearing.
    for road in &boundary.incoming_roads {
        if let Some(&(best_vid, best_ang)) = land_candidates
            .iter()
            .filter(|&&(vid, ang)| {
                !gates.iter().any(|gate| gate.vertex == vid)
                    && gate_angles.iter().all(|&ga| angle_diff(ang, ga) >= min_sep)
            })
            .min_by(|a, b| {
                angle_diff(a.1, road.bearing_rad).total_cmp(&angle_diff(b.1, road.bearing_rad))
            })
        {
            gates.push(GateCandidate {
                vertex: best_vid,
                incoming: Some(road.clone()),
            });
            gate_angles.push(best_ang);
        }
    }

    // Add the opposite approach when it has a dry exit from the window.
    while gates.len() < 2 && land_candidates.len() >= 2 {
        let target_ang = gate_angles.first().map_or(0.0, |&a| wrap_angle(a + PI));
        if let Some(&(best_vid, best_ang)) = land_candidates
            .iter()
            .filter(|&&(vid, ang)| {
                !gates.iter().any(|gate| gate.vertex == vid)
                    && gate_angles.iter().all(|&ga| angle_diff(ang, ga) >= min_sep)
                    && ray_to_window_border(complex.vertices[vid], ang, false, terrain).is_some()
            })
            .min_by(|a, b| angle_diff(a.1, target_ang).total_cmp(&angle_diff(b.1, target_ang)))
        {
            gates.push(GateCandidate {
                vertex: best_vid,
                incoming: None,
            });
            gate_angles.push(best_ang);
        } else {
            break;
        }
    }

    // 4. Watabou `CurtainWall` gate smoothing (straighten wall flanks at each gate) +
    //    outer-ward splitting when a gate only borders 1 outer ward (`CurtainWall.hx` L63-87).
    if is_walled && n_main >= 4 {
        for gate in &gates {
            let gvid = gate.vertex;
            if let Some(pos) = main_loop.iter().position(|&v| v == gvid) {
                let p0 = complex.vertices[main_loop[(pos + n_main - 1) % n_main]];
                let p1 = complex.vertices[gvid];
                let p2 = complex.vertices[main_loop[(pos + 1) % n_main]];
                let cand = CityPoint2::new(
                    (p0.x_m + p1.x_m + p2.x_m) / 3.0,
                    (p0.y_m + p1.y_m + p2.y_m) / 3.0,
                );
                if complex.is_safe_vertex_move(
                    gvid,
                    cand,
                    &vert_wards[gvid],
                    true,
                    true,
                    false,
                    terrain,
                ) {
                    complex.vertices[gvid] = cand;
                }
            }
        }
        complex.refresh_geometry(terrain);

        // Split any single outer ward touching a gate so a road edge radiates straight outward!
        for gate in &gates {
            let gvid = gate.vertex;
            let outer_touching: Vec<usize> = complex
                .wards
                .iter()
                .enumerate()
                .filter(|(_, w)| {
                    !w.archetype.is_inner()
                        && w.terrain == WardTerrain::Buildable
                        && w.vertex_ids.contains(&gvid)
                })
                .map(|(i, _)| i)
                .collect();
            if outer_touching.len() == 1 {
                let ow = outer_touching[0];
                let vids = complex.wards[ow].vertex_ids.clone();
                if let Some(gi) = vids.iter().position(|&v| v == gvid) {
                    if vids.len() >= 4 {
                        // Pick the vertex roughly opposite `gvid` on the outer ward polygon.
                        let gp = complex.vertices[gvid];
                        let out_dir = norm2(gp.x_m - plaza_c.x_m, gp.y_m - plaza_c.y_m);
                        let opp_idx = (0..vids.len())
                            .filter(|&k| {
                                k != gi
                                    && k != (gi + 1) % vids.len()
                                    && k != (gi + vids.len() - 1) % vids.len()
                            })
                            .max_by(|&a, &b| {
                                let pa = complex.vertices[vids[a]];
                                let pb = complex.vertices[vids[b]];
                                let da =
                                    (pa.x_m - gp.x_m) * out_dir.0 + (pa.y_m - gp.y_m) * out_dir.1;
                                let db =
                                    (pb.x_m - gp.x_m) * out_dir.0 + (pb.y_m - gp.y_m) * out_dir.1;
                                da.total_cmp(&db)
                            });
                        if let Some(oi) = opp_idx {
                            let (i1, i2) = if gi < oi { (gi, oi) } else { (oi, gi) };
                            let half1: Vec<usize> = vids[i1..=i2].to_vec();
                            let mut half2: Vec<usize> = vids[i2..].to_vec();
                            half2.extend_from_slice(&vids[..=i1]);
                            if half1.len() >= 3 && half2.len() >= 3 {
                                let p1: Vec<CityPoint2> =
                                    half1.iter().map(|&id| complex.vertices[id]).collect();
                                let p2: Vec<CityPoint2> =
                                    half2.iter().map(|&id| complex.vertices[id]).collect();
                                if signed_area(&p1) > 400.0 && signed_area(&p2) > 400.0 {
                                    complex.wards[ow].vertex_ids = half1;
                                    complex.wards.push(WardPatch {
                                        vertex_ids: half2,
                                        centroid: CityPoint2::new(0.0, 0.0),
                                        area: 0.0,
                                        compactness: 0.0,
                                        terrain: WardTerrain::Buildable,
                                        mean_elev: 0.0,
                                        mean_slope: 0.0,
                                        min_dist_water: 0.0,
                                        neighbors: Vec::new(),
                                        archetype: WardArchetype::Wild,
                                    });
                                }
                            }
                        }
                    }
                }
            }
        }
        complex.refresh_geometry(terrain);
    }

    (wall_loops, wall_edge_keys, gates, citadel_wall_loop)
}

fn is_waterfront_wall_vertex(
    complex: &SharedWardComplex,
    prev_id: usize,
    vid: usize,
    next_id: usize,
    terrain: &TerrainView<'_>,
) -> bool {
    is_waterfront_wall_edge(complex, prev_id, vid, terrain)
        || is_waterfront_wall_edge(complex, vid, next_id, terrain)
}

fn is_waterfront_wall_edge(
    complex: &SharedWardComplex,
    u: usize,
    v: usize,
    terrain: &TerrainView<'_>,
) -> bool {
    let pa = complex.vertices[u];
    let pb = complex.vertices[v];
    let mid = CityPoint2::new((pa.x_m + pb.x_m) * 0.5, (pa.y_m + pb.y_m) * 0.5);
    let mid_dw = terrain.dist_water_m[terrain.idx(mid.x_m, mid.y_m)];
    let key = edge_key(u, v);
    if let Some(e) = complex.vertex_edges[u]
        .iter()
        .map(|&ei| complex.edges[ei])
        .find(|e| edge_key(e.u, e.v) == key)
    {
        if e.is_ocean_or_lake || e.is_river_crossing {
            return true;
        }
        let has_water_nb = [e.ward_a, e.ward_b]
            .into_iter()
            .flatten()
            .any(|wid| complex.wards[wid].terrain == WardTerrain::Water);
        if has_water_nb {
            return true;
        }
        // Detached riverfront edge after splitting from a far-bank ward has `ward_b == None`.
        if e.ward_b.is_none() && mid_dw < 48.0 {
            return true;
        }
    }
    mid_dw < CITY_PLAN_QUAY_EDGE_DISTANCE_M
}

/// Bilinearly interpolated water-distance field across grid cell centers (`0.5 * cell_m` aligns
/// with the rendered Marching Squares shoreline ink).
fn sample_dist_water_bilinear(p: CityPoint2, terrain: &TerrainView<'_>) -> f32 {
    let fx = (p.x_m / terrain.cell_m - 0.5).clamp(0.0, (terrain.gw - 1) as f32);
    let fy = (p.y_m / terrain.cell_m - 0.5).clamp(0.0, (terrain.gh - 1) as f32);
    let x0 = (fx.floor() as usize).min(terrain.gw - 1);
    let y0 = (fy.floor() as usize).min(terrain.gh - 1);
    let x1 = (x0 + 1).min(terrain.gw - 1);
    let y1 = (y0 + 1).min(terrain.gh - 1);
    let tx = fx - x0 as f32;
    let ty = fy - y0 as f32;
    let gw = terrain.gw;
    let d00 = terrain.dist_water_m[y0 * gw + x0];
    let d10 = terrain.dist_water_m[y0 * gw + x1];
    let d01 = terrain.dist_water_m[y1 * gw + x0];
    let d11 = terrain.dist_water_m[y1 * gw + x1];
    let top = d00 + (d10 - d00) * tx;
    let bot = d01 + (d11 - d01) * tx;
    top + (bot - top) * ty
}

/// Nudges a waterfront embankment point along the continuous bilinear `dist_water_m` gradient
/// toward `target_dw` while staying strictly on `same_bank` dry land (zero bare strip outside
/// the quay and zero overshoot into the river channel).
fn nudge_to_quay_contour(
    p: CityPoint2,
    target_dw: f32,
    min_dw: f32,
    max_capture_dw: f32,
    same_bank: &[bool],
    terrain: &TerrainView<'_>,
) -> CityPoint2 {
    let mut cur = p;
    let eps = terrain.cell_m * 0.75;
    for _ in 0..6 {
        let i = terrain.idx(cur.x_m, cur.y_m);
        let on_bank = same_bank[i];
        let dw = sample_dist_water_bilinear(cur, terrain);
        if on_bank && dw > max_capture_dw {
            break;
        }
        let err = if !on_bank {
            target_dw + terrain.cell_m * 0.5
        } else {
            target_dw - dw
        };
        if on_bank && err.abs() < 0.55 && dw >= min_dw {
            break;
        }
        let d_xp = sample_dist_water_bilinear(
            CityPoint2::new((cur.x_m + eps).min(terrain.world_w - 2.0), cur.y_m),
            terrain,
        );
        let d_xm =
            sample_dist_water_bilinear(CityPoint2::new((cur.x_m - eps).max(2.0), cur.y_m), terrain);
        let d_yp = sample_dist_water_bilinear(
            CityPoint2::new(cur.x_m, (cur.y_m + eps).min(terrain.world_h - 2.0)),
            terrain,
        );
        let d_ym =
            sample_dist_water_bilinear(CityPoint2::new(cur.x_m, (cur.y_m - eps).max(2.0)), terrain);
        let (gx, gy) = norm2(d_xp - d_xm, d_yp - d_ym);
        if gx.abs() < 1e-4 && gy.abs() < 1e-4 {
            break;
        }
        let mut step = (err * 0.65).clamp(-6.5, 6.5);
        let mut next = CityPoint2::new(
            (cur.x_m + gx * step).clamp(12.0, terrain.world_w - 12.0),
            (cur.y_m + gy * step).clamp(12.0, terrain.world_h - 12.0),
        );
        // If `cur` is already on `same_bank`, halve step if it would dip into water or cross banks.
        if on_bank && !same_bank[terrain.idx(next.x_m, next.y_m)] {
            for _ in 0..3 {
                step *= 0.5;
                next = CityPoint2::new(
                    (cur.x_m + gx * step).clamp(12.0, terrain.world_w - 12.0),
                    (cur.y_m + gy * step).clamp(12.0, terrain.world_h - 12.0),
                );
                if same_bank[terrain.idx(next.x_m, next.y_m)] {
                    break;
                }
            }
            if !same_bank[terrain.idx(next.x_m, next.y_m)] {
                break;
            }
        }
        cur = next;
    }
    cur
}

// ============================================================================
// Stage 5: Watabou Arterials + In-Place Boulevard Smoothing + Outer Highways
// ============================================================================

/// Roads, arterial edge keys, bridges, outer approach polylines, and active gate vertices.
type RoutedStreets = (
    Vec<CityRoadPolyline>,
    HashSet<(usize, usize)>,
    Vec<CityBridgeSegment>,
    Vec<Vec<CityPoint2>>,
    Vec<usize>,
);

#[allow(clippy::too_many_arguments)]
fn route_and_smooth_streets(
    complex: &mut SharedWardComplex,
    boundary: &CityBoundaryConditions,
    plaza_ward: usize,
    citadel_ward: Option<usize>,
    gate_candidates: &[GateCandidate],
    wall_edge_keys: &HashSet<(usize, usize)>,
    outer_wall: &[usize],
    terrain: &TerrainView<'_>,
) -> RoutedStreets {
    let plaza_targets: HashSet<usize> = complex.wards[plaza_ward]
        .vertex_ids
        .iter()
        .copied()
        .collect();
    let inner_verts: HashSet<usize> = complex
        .wards
        .iter()
        .filter(|w| w.archetype.is_inner())
        .flat_map(|w| w.vertex_ids.iter().copied())
        .collect();
    let wall_verts: HashSet<usize> = wall_edge_keys.iter().flat_map(|&(u, v)| [u, v]).collect();

    let plaza_center = complex.wards[plaza_ward].centroid;
    let path_to_plaza = |vid| {
        shortest_vertex_path_inner(complex, vid, &plaza_targets, &inner_verts, wall_edge_keys)
    };
    let inner_mask = rasterize_inner_ward_mask(complex, terrain);
    let mut approaches = Vec::new();
    let mut gate_vids = Vec::new();
    let mut inner_artery_chains = Vec::new();

    for gate in gate_candidates {
        let point = complex.vertices[gate.vertex];
        let bearing = gate.incoming.as_ref().map_or_else(
            || (point.y_m - plaza_center.y_m).atan2(point.x_m - plaza_center.x_m),
            |road| road.bearing_rad,
        );
        if let Some(approach) =
            trace_outer_approach(point, bearing, gate.incoming.as_ref(), &inner_mask, terrain)
        {
            approaches.push(approach);
            gate_vids.push(gate.vertex);
            inner_artery_chains.extend(path_to_plaza(gate.vertex));
        }
    }

    if boundary.river.is_some() && approaches.iter().all(|(_, bridges)| bridges.is_empty()) {
        let citadel_verts =
            citadel_ward.map_or(&[][..], |wid| complex.wards[wid].vertex_ids.as_slice());
        let mut crossings = Vec::new();
        for &vid in outer_wall {
            let point = complex.vertices[vid];
            if citadel_verts.contains(&vid)
                || gate_vids.contains(&vid)
                || !terrain.is_dry_buildable(point, 0.0)
            {
                continue;
            }
            let outward = (point.y_m - plaza_center.y_m).atan2(point.x_m - plaza_center.x_m);
            for offset in [0.0_f32, 0.35, -0.35, 0.70, -0.70] {
                let bearing = wrap_angle(outward + offset);
                if ray_to_window_border(point, bearing, false, terrain).is_none() {
                    continue;
                }
                let (dy, dx) = bearing.sin_cos();
                // The river must lie between the wall and dry land in the exit direction.
                let mut seen_river = false;
                for step in 1..=16 {
                    let distance = step as f32 * 10.0;
                    let p = CityPoint2::new(point.x_m + dx * distance, point.y_m + dy * distance);
                    if p.x_m < 14.0
                        || p.x_m > terrain.world_w - 14.0
                        || p.y_m < 14.0
                        || p.y_m > terrain.world_h - 14.0
                    {
                        break;
                    }
                    match terrain.surface[terrain.idx(p.x_m, p.y_m)] {
                        CitySurfaceKind::Ocean | CitySurfaceKind::Lake => break,
                        CitySurfaceKind::River => seen_river = true,
                        CitySurfaceKind::DryLand if seen_river => {
                            let score = point.distance_to(plaza_center) + offset.abs() * 60.0;
                            crossings.push((score, vid, bearing));
                            break;
                        }
                        CitySurfaceKind::DryLand => {}
                    }
                }
            }
        }
        crossings.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut fallback_crossing = None;
        for (_, vid, bearing) in crossings {
            let Some(path) = path_to_plaza(vid).filter(|path| path.len() >= 2) else {
                continue;
            };
            let point = complex.vertices[vid];
            let Some(approach) = trace_outer_approach(point, bearing, None, &inner_mask, terrain)
                .filter(|(_, bridges)| !bridges.is_empty())
            else {
                continue;
            };
            let direct = approach
                .1
                .first()
                .and_then(|b| b.points.first())
                .is_some_and(|p| p.distance_to(point) <= 48.0);
            if direct {
                approaches.push(approach);
                gate_vids.push(vid);
                inner_artery_chains.push(path);
                fallback_crossing = None;
                break;
            }
            if fallback_crossing.is_none() {
                fallback_crossing = Some((approach, vid, path));
            }
        }
        if let Some((approach, vid, path)) = fallback_crossing {
            approaches.push(approach);
            gate_vids.push(vid);
            inner_artery_chains.push(path);
        }
    }

    // Unwalled settlements can connect directly from the plaza.
    if !boundary.has_tag(CityFeatureTag::Walled) && approaches.is_empty() {
        let unmasked = vec![false; terrain.gw * terrain.gh];
        approaches.extend(boundary.incoming_roads.iter().filter_map(|road| {
            trace_outer_approach(
                plaza_center,
                road.bearing_rad,
                Some(road),
                &unmasked,
                terrain,
            )
        }));
    }

    // All connected gates share the same interior path and insetting machinery.
    let mut arterial_edge_keys = HashSet::new();
    for chain in &inner_artery_chains {
        arterial_edge_keys.extend(chain.windows(2).map(|w| edge_key(w[0], w[1])));
    }

    if let Some(cw) = citadel_ward {
        let plaza_c = complex.wards[plaza_ward].centroid;
        if let Some(&c_entry) = complex.wards[cw].vertex_ids.iter().min_by(|&&a, &&b| {
            complex.vertices[a]
                .distance_to(plaza_c)
                .total_cmp(&complex.vertices[b].distance_to(plaza_c))
        }) {
            if let Some(path) = shortest_vertex_path_inner(
                complex,
                c_entry,
                &plaza_targets,
                &inner_verts,
                wall_edge_keys,
            ) {
                for w in path.windows(2) {
                    arterial_edge_keys.insert(edge_key(w[0], w[1]));
                }
                inner_artery_chains.push(path);
            }
        }
    }

    // 2. Top-level topological arterial curve unfolding + subdivision + spline smoothing!
    //    Order matters mathematically:
    //    (2a) Unfold sharp 75-100 deg raw Voronoi zigzags BEFORE subdivision so corner junctions
    //         swing smoothly into sweeping arcs instead of freezing behind adjacent midpoints!
    //    (2b) Subdivide long interior arterial edges (>= 22 m) directly in SharedWardComplex
    //         (updating BOTH adjacent wards cleanly) to give 7-12 vertex sweeping curves.
    //    (2c) Apply coherent gentle lateral bowing (`sin(pi * t)`) to overly ruler-straight chains.
    //    (2d) Run 10 passes of cubic B-spline relaxation on BOTH arteries and the concentric inner
    //         ring, supported by miter-based concave-safe ward insetting (`inset_polygon_per_edge`).
    {
        let build_vert_wards = |complex: &SharedWardComplex| -> Vec<Vec<usize>> {
            let mut vw = vec![Vec::new(); complex.vertices.len()];
            for (wid, w) in complex.wards.iter().enumerate() {
                for &vid in &w.vertex_ids {
                    vw[vid].push(wid);
                }
            }
            vw
        };

        // Identify concentric inner ring edges (bordering perimeter wall-wards vs core wards).
        let collect_ring_edges = |complex: &SharedWardComplex,
                                  wall_keys: &HashSet<(usize, usize)>|
         -> Vec<(usize, usize)> {
            let is_perim: Vec<bool> = complex
                .wards
                .iter()
                .map(|w| {
                    w.archetype.is_inner()
                        && (0..w.vertex_ids.len()).any(|i| {
                            wall_keys.contains(&edge_key(
                                w.vertex_ids[i],
                                w.vertex_ids[(i + 1) % w.vertex_ids.len()],
                            ))
                        })
                })
                .collect();
            let mut ring = Vec::new();
            for e in &complex.edges {
                if let (Some(a), Some(b)) = (e.ward_a, e.ward_b) {
                    if complex.wards[a].archetype.is_inner()
                        && complex.wards[b].archetype.is_inner()
                        && is_perim[a] != is_perim[b]
                    {
                        ring.push((e.u, e.v));
                    }
                }
            }
            ring
        };

        // 2a. Unfold sharp raw Voronoi elbows BEFORE subdividing edges (6 passes)!
        let vert_wards_raw = build_vert_wards(complex);
        let ring_raw = collect_ring_edges(complex, wall_edge_keys);
        for _pass in 0..6 {
            let mut proposed: BTreeMap<usize, (f32, f32, f32)> = BTreeMap::new();
            for chain in &inner_artery_chains {
                if chain.len() < 3 {
                    continue;
                }
                for i in 1..(chain.len() - 1) {
                    let prev_id = chain[i - 1];
                    let vid = chain[i];
                    let next_id = chain[i + 1];
                    if wall_verts.contains(&vid) || plaza_targets.contains(&vid) {
                        continue;
                    }
                    let p0 = complex.vertices[prev_id];
                    let p1 = complex.vertices[vid];
                    let p2 = complex.vertices[next_id];
                    let entry = proposed.entry(vid).or_insert((0.0, 0.0, 0.0));
                    entry.0 += (p0.x_m + p1.x_m + p2.x_m) / 3.0;
                    entry.1 += (p0.y_m + p1.y_m + p2.y_m) / 3.0;
                    entry.2 += 1.0;
                }
            }
            let mut ring_adj: HashMap<usize, Vec<usize>> = HashMap::new();
            for &(u, v) in &ring_raw {
                ring_adj.entry(u).or_default().push(v);
                ring_adj.entry(v).or_default().push(u);
            }
            for (vid, nbs) in ring_adj {
                if nbs.len() != 2 || wall_verts.contains(&vid) || plaza_targets.contains(&vid) {
                    continue;
                }
                let p0 = complex.vertices[nbs[0]];
                let p1 = complex.vertices[vid];
                let p2 = complex.vertices[nbs[1]];
                let entry = proposed.entry(vid).or_insert((0.0, 0.0, 0.0));
                entry.0 += (p0.x_m + p1.x_m * 1.5 + p2.x_m) / 3.5;
                entry.1 += (p0.y_m + p1.y_m * 1.5 + p2.y_m) / 3.5;
                entry.2 += 1.0;
            }
            for (vid, (sx, sy, cnt)) in proposed {
                let cand = CityPoint2::new(sx / cnt, sy / cnt);
                if complex.is_safe_vertex_move(
                    vid,
                    cand,
                    &vert_wards_raw[vid],
                    true,
                    true,
                    true,
                    terrain,
                ) {
                    complex.vertices[vid] = cand;
                }
            }
        }
        complex.refresh_geometry(terrain);

        // 2b. Topologically subdivide long interior arterial edges (>= 22 m) in SharedWardComplex.
        let mut subdivided_map: HashMap<(usize, usize), usize> = HashMap::new();
        for chain in &mut inner_artery_chains {
            if chain.len() < 2 {
                continue;
            }
            let mut next_chain = Vec::with_capacity(chain.len() * 2);
            next_chain.push(chain[0]);
            for w in chain.windows(2) {
                let u = w[0];
                let v = w[1];
                let key = edge_key(u, v);
                if let Some(&mid_id) = subdivided_map.get(&key) {
                    next_chain.push(mid_id);
                    next_chain.push(v);
                    continue;
                }
                let pu = complex.vertices[u];
                let pv = complex.vertices[v];
                let len = pu.distance_to(pv);
                if len >= 22.0 && !wall_edge_keys.contains(&key) {
                    let mid = CityPoint2::new((pu.x_m + pv.x_m) * 0.5, (pu.y_m + pv.y_m) * 0.5);
                    if terrain.is_dry_buildable(mid, 4.0) {
                        let mid_id = complex.vertices.len();
                        complex.vertices.push(mid);
                        // Splice `mid_id` into EVERY ward containing edge `(u, v)` or `(v, u)`.
                        for ward in &mut complex.wards {
                            let m = ward.vertex_ids.len();
                            if m < 3 {
                                continue;
                            }
                            let mut patched = Vec::with_capacity(m + 1);
                            let mut changed = false;
                            for i in 0..m {
                                let a = ward.vertex_ids[i];
                                let b = ward.vertex_ids[(i + 1) % m];
                                patched.push(a);
                                if edge_key(a, b) == key {
                                    patched.push(mid_id);
                                    changed = true;
                                }
                            }
                            if changed {
                                ward.vertex_ids = patched;
                            }
                        }
                        arterial_edge_keys.remove(&key);
                        arterial_edge_keys.insert(edge_key(u, mid_id));
                        arterial_edge_keys.insert(edge_key(mid_id, v));
                        subdivided_map.insert(key, mid_id);
                        next_chain.push(mid_id);
                    }
                }
                next_chain.push(v);
            }
            *chain = next_chain;
        }
        if !subdivided_map.is_empty() {
            complex.refresh_geometry(terrain);
        }

        let vert_wards = build_vert_wards(complex);
        let ring_directed = collect_ring_edges(complex, wall_edge_keys);

        // 2c. 8 passes of cubic B-spline relaxation on BOTH arteries and concentric inner ring
        //     (melts every remaining Voronoi elbow into a smooth curve BEFORE checking straightness!).
        for _pass in 0..8 {
            let mut proposed: BTreeMap<usize, (f32, f32, f32)> = BTreeMap::new();
            for chain in &inner_artery_chains {
                if chain.len() < 3 {
                    continue;
                }
                for i in 1..(chain.len() - 1) {
                    let prev_id = chain[i - 1];
                    let vid = chain[i];
                    let next_id = chain[i + 1];
                    if wall_verts.contains(&vid) || plaza_targets.contains(&vid) {
                        continue;
                    }
                    let p0 = complex.vertices[prev_id];
                    let p1 = complex.vertices[vid];
                    let p2 = complex.vertices[next_id];
                    let entry = proposed.entry(vid).or_insert((0.0, 0.0, 0.0));
                    entry.0 += (p0.x_m + p1.x_m * 1.6 + p2.x_m) / 3.6;
                    entry.1 += (p0.y_m + p1.y_m * 1.6 + p2.y_m) / 3.6;
                    entry.2 += 1.0;
                }
            }
            let mut ring_adj: HashMap<usize, Vec<usize>> = HashMap::new();
            for &(u, v) in &ring_directed {
                ring_adj.entry(u).or_default().push(v);
                ring_adj.entry(v).or_default().push(u);
            }
            for (vid, nbs) in ring_adj {
                if nbs.len() != 2 || wall_verts.contains(&vid) || plaza_targets.contains(&vid) {
                    continue;
                }
                let p0 = complex.vertices[nbs[0]];
                let p1 = complex.vertices[vid];
                let p2 = complex.vertices[nbs[1]];
                let entry = proposed.entry(vid).or_insert((0.0, 0.0, 0.0));
                entry.0 += (p0.x_m + p1.x_m * 2.0 + p2.x_m) * 0.25;
                entry.1 += (p0.y_m + p1.y_m * 2.0 + p2.y_m) * 0.25;
                entry.2 += 1.0;
            }
            for (vid, (sx, sy, cnt)) in proposed {
                let cand = CityPoint2::new(sx / cnt, sy / cnt);
                if complex.is_safe_vertex_move(
                    vid,
                    cand,
                    &vert_wards[vid],
                    true,
                    true,
                    true,
                    terrain,
                ) {
                    complex.vertices[vid] = cand;
                }
            }
        }

        // 2d. Analytical C-infinity arc bow (`sin(pi * t)`) applied AFTER spline smoothing so the
        //     Laplacian heat decay never flattens short 5-7 vertex chains back into straight rulers!
        let mut bowed: HashSet<usize> = HashSet::new();
        for (ci, chain) in inner_artery_chains.iter().enumerate() {
            let n = chain.len();
            if n < 4 {
                continue;
            }
            let p_start = complex.vertices[chain[0]];
            let p_end = complex.vertices[chain[n - 1]];
            let chord = p_start.distance_to(p_end);
            if chord < 40.0 {
                continue;
            }
            let arc_len: f32 = chain
                .windows(2)
                .map(|w| complex.vertices[w[0]].distance_to(complex.vertices[w[1]]))
                .sum();
            let sinuosity = arc_len / chord.max(1.0);
            if sinuosity >= 1.08 {
                continue;
            }
            let (dx, dy) = norm2(p_end.x_m - p_start.x_m, p_end.y_m - p_start.y_m);
            let (nx, ny) = (-dy, dx);
            let sign = if ci % 2 == 0 { 1.0_f32 } else { -1.0_f32 };
            let amp = (chord * 0.085).clamp(8.0, 16.0) * sign;
            for (i, &vid) in chain.iter().enumerate().take(n - 1).skip(1) {
                if wall_verts.contains(&vid) || plaza_targets.contains(&vid) || !bowed.insert(vid) {
                    continue;
                }
                let t = i as f32 / (n - 1) as f32;
                let shift = (t * PI).sin() * amp;
                let cur = complex.vertices[vid];
                let cand = CityPoint2::new(cur.x_m + nx * shift, cur.y_m + ny * shift);
                if complex.is_safe_vertex_move(
                    vid,
                    cand,
                    &vert_wards[vid],
                    true,
                    true,
                    true,
                    terrain,
                ) {
                    complex.vertices[vid] = cand;
                }
            }
        }
        // One gentle continuity pass to blend any junction where bowed & unbowed chains meet.
        {
            let mut proposed: BTreeMap<usize, (f32, f32, f32)> = BTreeMap::new();
            for chain in &inner_artery_chains {
                if chain.len() < 3 {
                    continue;
                }
                for i in 1..(chain.len() - 1) {
                    let vid = chain[i];
                    if wall_verts.contains(&vid) || plaza_targets.contains(&vid) {
                        continue;
                    }
                    let p0 = complex.vertices[chain[i - 1]];
                    let p1 = complex.vertices[vid];
                    let p2 = complex.vertices[chain[i + 1]];
                    let entry = proposed.entry(vid).or_insert((0.0, 0.0, 0.0));
                    entry.0 += (p0.x_m + p1.x_m * 3.0 + p2.x_m) * 0.2;
                    entry.1 += (p0.y_m + p1.y_m * 3.0 + p2.y_m) * 0.2;
                    entry.2 += 1.0;
                }
            }
            for (vid, (sx, sy, cnt)) in proposed {
                let cand = CityPoint2::new(sx / cnt, sy / cnt);
                if complex.is_safe_vertex_move(
                    vid,
                    cand,
                    &vert_wards[vid],
                    true,
                    true,
                    true,
                    terrain,
                ) {
                    complex.vertices[vid] = cand;
                }
            }
        }
        complex.refresh_geometry(terrain);
    }

    // 3. Collect inner arterial polylines (stored as `SecondaryInner` — rendered subtly so
    //    negative space stays clean, while full street topology remains queryable!).
    let mut roads: Vec<CityRoadPolyline> = Vec::new();
    for chain in &inner_artery_chains {
        if chain.len() >= 2 {
            roads.push(CityRoadPolyline {
                kind: CityRoadKind::SecondaryInner,
                points: chain.iter().map(|&id| complex.vertices[id]).collect(),
                entry_label: None,
            });
        }
    }

    let mut bridges = Vec::new();
    let mut outer_road_polylines = Vec::with_capacity(approaches.len());
    for (road, road_bridges) in approaches {
        outer_road_polylines.push(road.points.clone());
        roads.push(road);
        bridges.extend(road_bridges);
    }
    (
        roads,
        arterial_edge_keys,
        bridges,
        outer_road_polylines,
        gate_vids,
    )
}

fn trace_outer_approach(
    start: CityPoint2,
    bearing: f32,
    incoming: Option<&IncomingMacroRoad>,
    inner_mask: &[bool],
    terrain: &TerrainView<'_>,
) -> Option<(CityRoadPolyline, Vec<CityBridgeSegment>)> {
    let goal = ray_to_window_border(start, bearing, incoming.is_some(), terrain)?;
    let raw = astar_outer_approach(start, goal, inner_mask, terrain);
    let end = raw.last()?;
    if raw.len() < 2
        || (incoming.is_none() && terrain.idx(end.x_m, end.y_m) != terrain.idx(goal.x_m, goal.y_m))
    {
        return None;
    }
    let points = smooth_polyline_pinned(&raw, 3);
    let bridges = collect_river_bridges(&points, terrain)?;
    let entry_label = incoming.map_or_else(
        || directional_road_label(bearing).to_owned(),
        IncomingMacroRoad::label_zh,
    );
    let road = CityRoadPolyline {
        kind: CityRoadKind::MajorArterial,
        points,
        entry_label: Some(entry_label),
    };
    Some((road, bridges))
}

fn shortest_vertex_path_inner(
    complex: &SharedWardComplex,
    start: usize,
    targets: &HashSet<usize>,
    inner_verts: &HashSet<usize>,
    wall_edge_keys: &HashSet<(usize, usize)>,
) -> Option<Vec<usize>> {
    if targets.contains(&start) {
        return Some(vec![start]);
    }
    let n = complex.vertices.len();
    let mut dist = vec![f32::INFINITY; n];
    let mut prev = vec![usize::MAX; n];
    let mut heap = BinaryHeap::new();
    dist[start] = 0.0;
    heap.push(HeapNode {
        cost: 0.0,
        index: start,
    });

    let mut reached = None;
    while let Some(top) = heap.pop() {
        let u = top.index;
        if top.cost > dist[u] {
            continue;
        }
        if targets.contains(&u) {
            reached = Some(u);
            break;
        }
        for &ei in &complex.vertex_edges[u] {
            let e = complex.edges[ei];
            let v = if e.u == u { e.v } else { e.u };
            if !inner_verts.contains(&v) || e.is_ocean_or_lake {
                continue;
            }
            // Prefer cutting inward through the city rather than hugging the curtain wall.
            let wall_pen = if wall_edge_keys.contains(&edge_key(u, v)) {
                2.8
            } else {
                1.0
            };
            let w = e.length_m * wall_pen * (1.0 + (e.mean_slope / 18.0).powi(2));
            let nc = top.cost + w;
            if nc < dist[v] {
                dist[v] = nc;
                prev[v] = u;
                heap.push(HeapNode { cost: nc, index: v });
            }
        }
    }

    let mut cur = reached?;
    let mut path = vec![cur];
    while cur != start {
        let p = prev[cur];
        if p == usize::MAX {
            return None;
        }
        path.push(p);
        cur = p;
    }
    path.reverse();
    Some(path)
}

fn rasterize_inner_ward_mask(complex: &SharedWardComplex, terrain: &TerrainView<'_>) -> Vec<bool> {
    let mut mask = vec![false; terrain.gw * terrain.gh];
    for wid in 0..complex.wards.len() {
        if !complex.wards[wid].archetype.is_inner() {
            continue;
        }
        let poly = complex.ward_polygon(wid);
        let (min_x, max_x, min_y, max_y) = poly_bounds(&poly);
        let gx0 =
            ((min_x / terrain.cell_m).floor() as isize).clamp(0, terrain.gw as isize - 1) as usize;
        let gx1 =
            ((max_x / terrain.cell_m).ceil() as isize).clamp(0, terrain.gw as isize - 1) as usize;
        let gy0 =
            ((min_y / terrain.cell_m).floor() as isize).clamp(0, terrain.gh as isize - 1) as usize;
        let gy1 =
            ((max_y / terrain.cell_m).ceil() as isize).clamp(0, terrain.gh as isize - 1) as usize;
        for gy in gy0..=gy1 {
            for gx in gx0..=gx1 {
                let p = CityPoint2::new(
                    (gx as f32 + 0.5) * terrain.cell_m,
                    (gy as f32 + 0.5) * terrain.cell_m,
                );
                if point_in_polygon(p, &poly) {
                    mask[gy * terrain.gw + gx] = true;
                }
            }
        }
    }
    mask
}

fn astar_outer_approach(
    start: CityPoint2,
    goal: CityPoint2,
    inner_mask: &[bool],
    terrain: &TerrainView<'_>,
) -> Vec<CityPoint2> {
    let gw = terrain.gw;
    let gh = terrain.gh;
    let total = gw * gh;
    let s_idx = terrain.idx(start.x_m, start.y_m);
    let g_idx = terrain.idx(goal.x_m, goal.y_m);
    let gx_goal = (g_idx % gw) as f32;
    let gy_goal = (g_idx / gw) as f32;

    let mut g_score = vec![f32::INFINITY; total];
    let mut came_from = vec![usize::MAX; total];
    let mut heap = BinaryHeap::new();
    g_score[s_idx] = 0.0;
    heap.push(HeapNode {
        cost: 0.0,
        index: s_idx,
    });

    let mut best_idx = s_idx;
    let mut best_h = f32::INFINITY;
    let mut steps = 0usize;

    while let Some(top) = heap.pop() {
        let u = top.index;
        steps += 1;
        if u == g_idx || steps > 12_000 {
            best_idx = u;
            break;
        }
        let ux = (u % gw) as isize;
        let uy = (u / gw) as isize;
        let h_cur = (ux as f32 - gx_goal).hypot(uy as f32 - gy_goal);
        if h_cur < best_h {
            best_h = h_cur;
            best_idx = u;
        }
        if top.cost > g_score[u] + h_cur * 1.05 + 1.0 {
            continue;
        }

        for &(dx, dy, step_len) in &DIRS_8 {
            let nx = ux + dx;
            let ny = uy + dy;
            if nx < 0 || nx >= gw as isize || ny < 0 || ny >= gh as isize {
                continue;
            }
            let v = ny as usize * gw + nx as usize;
            let surf = terrain.surface[v];
            if matches!(surf, CitySurfaceKind::Ocean | CitySurfaceKind::Lake) {
                continue;
            }
            let slope = terrain.slope_deg[v];
            let mut cost_mult = 1.0 + (slope / 13.0).powi(2) * 1.4;
            if surf == CitySurfaceKind::River {
                cost_mult += 5.5; // Encourage crossing rivers cleanly at the narrowest point!
            }
            if inner_mask[v] && v != s_idx {
                cost_mult += 28.0; // Stay outside the city walls!
            } else if surf == CitySurfaceKind::DryLand {
                let px = (nx as f32 + 0.5) * terrain.cell_m;
                let py = (ny as f32 + 0.5) * terrain.cell_m;
                if start.distance_to(CityPoint2::new(px, py)) > terrain.cell_m * 2.5 {
                    // Discourage skirting long distances along a narrow strip outside the quay wall
                    // instead of bridging directly across the river at the bridge gate.
                    let touches_wall = [(-1_isize, 0_isize), (1, 0), (0, -1), (0, 1)]
                        .into_iter()
                        .any(|(wx, wy)| {
                            let ax = nx + wx;
                            let ay = ny + wy;
                            ax >= 0
                                && ax < gw as isize
                                && ay >= 0
                                && ay < gh as isize
                                && inner_mask[ay as usize * gw + ax as usize]
                        });
                    if touches_wall {
                        cost_mult += 2.6;
                    }
                }
            }
            let tentative = g_score[u] + step_len * cost_mult;
            if tentative < g_score[v] {
                g_score[v] = tentative;
                came_from[v] = u;
                let h = (nx as f32 - gx_goal).hypot(ny as f32 - gy_goal);
                heap.push(HeapNode {
                    cost: tentative + h * 1.05,
                    index: v,
                });
            }
        }
    }

    let mut pts = Vec::new();
    let mut cur = best_idx;
    while cur != usize::MAX {
        let px = ((cur % gw) as f32 + 0.5) * terrain.cell_m;
        let py = ((cur / gw) as f32 + 0.5) * terrain.cell_m;
        pts.push(CityPoint2::new(px, py));
        if cur == s_idx {
            break;
        }
        cur = came_from[cur];
    }
    pts.reverse();
    if let Some(first) = pts.first_mut() {
        *first = start;
    }
    // Decimate slightly so smoothing produces clean sweeping curves.
    let mut decimated = Vec::with_capacity(pts.len() / 2 + 2);
    for (i, &p) in pts.iter().enumerate() {
        if i == 0 || i + 1 == pts.len() || i % 2 == 0 {
            decimated.push(p);
        }
    }
    decimated
}

fn ray_to_window_border(
    origin: CityPoint2,
    angle: f32,
    allow_coastal_end: bool,
    terrain: &TerrainView<'_>,
) -> Option<CityPoint2> {
    let dx = angle.cos();
    let dy = angle.sin();
    let pad = terrain.cell_m * 1.5;
    let mut t_max = f32::INFINITY;
    if dx > 1e-4 {
        t_max = t_max.min((terrain.world_w - pad - origin.x_m) / dx);
    } else if dx < -1e-4 {
        t_max = t_max.min((pad - origin.x_m) / dx);
    }
    if dy > 1e-4 {
        t_max = t_max.min((terrain.world_h - pad - origin.y_m) / dy);
    } else if dy < -1e-4 {
        t_max = t_max.min((pad - origin.y_m) / dy);
    }
    let t = t_max.clamp(20.0, terrain.world_w.max(terrain.world_h));
    let end = CityPoint2::new(
        (origin.x_m + dx * t).clamp(pad, terrain.world_w - pad),
        (origin.y_m + dy * t).clamp(pad, terrain.world_h - pad),
    );
    if !allow_coastal_end {
        // A generated approach can choose an outlet off the cliffs.
        return terrain.is_dry_buildable(end, 0.0).then_some(end);
    }
    if terrain.surface[terrain.idx(end.x_m, end.y_m)] == CitySurfaceKind::DryLand {
        return Some(end);
    }
    // The world road still has a bearing when its exact local endpoint is offshore.
    (1..20)
        .rev()
        .map(|s| {
            let f = s as f32 / 20.0;
            CityPoint2::new(
                origin.x_m + (end.x_m - origin.x_m) * f,
                origin.y_m + (end.y_m - origin.y_m) * f,
            )
        })
        .find(|p| terrain.surface[terrain.idx(p.x_m, p.y_m)] == CitySurfaceKind::DryLand)
}

fn collect_river_bridges(
    pts: &[CityPoint2],
    terrain: &TerrainView<'_>,
) -> Option<Vec<CityBridgeSegment>> {
    let mut bridges = Vec::new();
    let mut river_start = None;
    for (i, &p) in pts.iter().enumerate() {
        match terrain.surface[terrain.idx(p.x_m, p.y_m)] {
            CitySurfaceKind::Ocean | CitySurfaceKind::Lake => return None,
            CitySurfaceKind::River => {
                river_start.get_or_insert(i);
            }
            CitySurfaceKind::DryLand => {
                if let Some(start) = river_start.take() {
                    let near = bridge_landing(pts, (0..start).rev(), terrain)?;
                    let far = bridge_landing(pts, i..pts.len(), terrain)?;
                    bridges.push(CityBridgeSegment {
                        points: pts[near..=far].to_vec(),
                    });
                }
            }
        }
    }
    river_start.is_none().then_some(bridges)
}

fn bridge_landing(
    pts: &[CityPoint2],
    mut indices: impl Iterator<Item = usize>,
    terrain: &TerrainView<'_>,
) -> Option<usize> {
    let bank = pts[indices.next()?];
    // Require one resolved cell of dry approach past the first dry point.
    indices
        .take_while(|&i| {
            let p = pts[i];
            terrain.surface[terrain.idx(p.x_m, p.y_m)] == CitySurfaceKind::DryLand
        })
        .find(|&i| {
            bank.distance_to(pts[i]) >= terrain.cell_m && terrain.is_dry_buildable(pts[i], 0.0)
        })
}

fn smooth_polyline_pinned(pts: &[CityPoint2], passes: usize) -> Vec<CityPoint2> {
    if pts.len() < 3 {
        return pts.to_vec();
    }
    let mut cur = pts.to_vec();
    for _ in 0..(passes + 3) {
        let mut next = cur.clone();
        for i in 1..(cur.len() - 1) {
            next[i] = CityPoint2::new(
                (cur[i - 1].x_m + cur[i].x_m * 2.0 + cur[i + 1].x_m) * 0.25,
                (cur[i - 1].y_m + cur[i].y_m * 2.0 + cur[i + 1].y_m) * 0.25,
            );
        }
        cur = next;
    }
    // One pinned Chaikin subdivision pass for silky countryside highway curves.
    let mut sub = Vec::with_capacity(cur.len() * 2);
    sub.push(cur[0]);
    for w in cur.windows(2) {
        sub.push(CityPoint2::new(
            w[0].x_m * 0.75 + w[1].x_m * 0.25,
            w[0].y_m * 0.75 + w[1].y_m * 0.25,
        ));
        sub.push(CityPoint2::new(
            w[0].x_m * 0.25 + w[1].x_m * 0.75,
            w[0].y_m * 0.25 + w[1].y_m * 0.75,
        ));
    }
    sub.push(*cur.last().unwrap());
    sub
}

fn directional_road_label(ang: f32) -> &'static str {
    let deg = ang.to_degrees().rem_euclid(360.0);
    if !(22.5..337.5).contains(&deg) {
        "东向驿道"
    } else if deg < 67.5 {
        "东南驿道"
    } else if deg < 112.5 {
        "南向驿道"
    } else if deg < 157.5 {
        "西南驿道"
    } else if deg < 202.5 {
        "西向驿道"
    } else if deg < 247.5 {
        "西北驿道"
    } else if deg < 292.5 {
        "北向驿道"
    } else {
        "东北驿道"
    }
}

// ============================================================================
// Stage 6: Finalize Curtain Walls, Citadel Bailey Wall, Towers & Gatehouses
// ============================================================================

#[allow(clippy::too_many_arguments)]
fn finalize_walls_and_gates(
    complex: &SharedWardComplex,
    boundary: &CityBoundaryConditions,
    plaza_center: CityPoint2,
    wall_loops: &[Vec<usize>],
    citadel_loop: Option<&[usize]>,
    gate_vids: &[usize],
    outer_roads: &[Vec<CityPoint2>],
    bridges: &[CityBridgeSegment],
    is_walled: bool,
    terrain: &TerrainView<'_>,
) -> (Vec<CityWallChain>, Vec<CityGatehouse>) {
    if !is_walled {
        return (Vec::new(), Vec::new());
    }
    let gate_set: HashSet<usize> = gate_vids.iter().copied().collect();
    let mut chains = Vec::new();

    // Primary outer curtain wall loop (guaranteed single connected outer perimeter!).
    if let Some(main_loop) = wall_loops.first() {
        if main_loop.len() >= 3 {
            chains.push(build_wall_chain_from_loop(
                complex, main_loop, &gate_set, false, terrain,
            ));
        }
    }

    // Citadel inner bailey wall separating the fortified Castle ward from the town.
    if let Some(cloop) = citadel_loop {
        if cloop.len() >= 3 {
            chains.push(build_wall_chain_from_loop(
                complex, cloop, &gate_set, true, terrain,
            ));
        }
    }

    // Build Gatehouse descriptors oriented along each gate's outgoing road tangent.
    let mut gates = Vec::new();
    let mut used_gate_names: HashSet<String> = HashSet::new();
    let is_pass = boundary.has_tag(CityFeatureTag::PassFortress);
    for (gi, &gvid) in gate_vids.iter().enumerate() {
        let pos = complex.vertices[gvid];
        let angle_rad = outer_roads
            .get(gi)
            .and_then(|pts| {
                if pts.len() >= 2 {
                    Some((pts[1].y_m - pts[0].y_m).atan2(pts[1].x_m - pts[0].x_m))
                } else {
                    None
                }
            })
            .unwrap_or(0.0);
        let dir = compass_8_zh((pos.y_m - plaza_center.y_m).atan2(pos.x_m - plaza_center.x_m));
        let near_bridge = bridges
            .iter()
            .any(|br| br.points.iter().any(|p| p.distance_to(pos) <= 95.0));
        let base_name = if near_bridge {
            format!("{dir}桥门")
        } else if is_pass {
            format!("{dir}关门")
        } else {
            format!("{dir}门")
        };
        let name_zh = if used_gate_names.insert(base_name.clone()) {
            base_name
        } else {
            let alt = if terrain.dist_water_m[terrain.idx(pos.x_m, pos.y_m)] < 35.0 {
                format!("{dir}水门")
            } else {
                format!("外{dir}门")
            };
            if used_gate_names.insert(alt.clone()) {
                alt
            } else {
                let indexed = format!("{dir}门{}", gi + 1);
                used_gate_names.insert(indexed.clone());
                indexed
            }
        };
        gates.push(CityGatehouse {
            position: pos,
            angle_rad,
            name_zh,
        });
    }

    (chains, gates)
}

fn build_wall_chain_from_loop(
    complex: &SharedWardComplex,
    lp: &[usize],
    gate_set: &HashSet<usize>,
    is_citadel: bool,
    terrain: &TerrainView<'_>,
) -> CityWallChain {
    let n = lp.len();
    let mut points = Vec::with_capacity(n + 1);
    let mut waterfront_flags = Vec::with_capacity(n);
    let mut towers = Vec::new();
    let is_quay = |a: CityPoint2, b: CityPoint2| {
        let mid = CityPoint2::new((a.x_m + b.x_m) * 0.5, (a.y_m + b.y_m) * 0.5);
        !is_citadel
            && [a, mid, b].iter().all(|p| {
                terrain.dist_water_m[terrain.idx(p.x_m, p.y_m)] < CITY_PLAN_QUAY_EDGE_DISTANCE_M
            })
    };

    for i in 0..n {
        let u = lp[i];
        let v = lp[(i + 1) % n];
        let pu = complex.vertices[u];
        let pv = complex.vertices[v];
        points.push(pu);
        let is_wf = is_quay(pu, pv);
        waterfront_flags.push(is_wf);

        // Place round masonry watchtowers cleanly spaced along land wall arcs (avoiding
        // bunching two towers right next to each other across short chamfered arc segments!).
        if !is_wf {
            let prev_wf = is_quay(complex.vertices[lp[(i + n - 1) % n]], pu);
            let min_tower_sep = if is_citadel { 22.0 } else { 42.0 };
            if !gate_set.contains(&u)
                && !prev_wf
                && towers
                    .iter()
                    .all(|t: &CityPoint2| t.distance_to(pu) >= min_tower_sep)
            {
                towers.push(pu);
            }
            let seg_len = pu.distance_to(pv);
            let spacing = if is_citadel {
                CITY_PLAN_WALL_TOWER_SPACING_M * 0.85
            } else {
                CITY_PLAN_WALL_TOWER_SPACING_M
            };
            if seg_len > spacing * 1.35 {
                let divs = (seg_len / spacing).round().max(2.0) as usize;
                for k in 1..divs {
                    let t = k as f32 / divs as f32;
                    let tp = CityPoint2::new(
                        pu.x_m + (pv.x_m - pu.x_m) * t,
                        pu.y_m + (pv.y_m - pu.y_m) * t,
                    );
                    if terrain.surface[terrain.idx(tp.x_m, tp.y_m)] == CitySurfaceKind::DryLand
                        && towers
                            .iter()
                            .all(|tw: &CityPoint2| tw.distance_to(tp) >= min_tower_sep)
                    {
                        towers.push(tp);
                    }
                }
            }
        }
    }
    points.push(complex.vertices[lp[0]]);

    CityWallChain {
        points,
        waterfront_flags,
        towers,
    }
}

// ============================================================================
// Stage 7: Watabou Functional Ward Assignment (`Model.buildWards`)
// ============================================================================

#[allow(clippy::too_many_arguments)]
fn assign_watabou_ward_archetypes(
    complex: &mut SharedWardComplex,
    boundary: &CityBoundaryConditions,
    plaza_ward: usize,
    citadel_ward: Option<usize>,
    arterial_edge_keys: &HashSet<(usize, usize)>,
    wall_edge_keys: &HashSet<(usize, usize)>,
    gate_vids: &[usize],
    inner_radius: f32,
    terrain: &TerrainView<'_>,
    rng: &mut ChaCha8Rng,
) -> (Option<usize>, Vec<usize>) {
    let plaza_c = complex.wards[plaza_ward].centroid;

    // Collect unassigned inner wards (all start as `Craftsmen`, except Plaza & Castle).
    let mut unassigned: Vec<usize> = (0..complex.wards.len())
        .filter(|&i| {
            complex.wards[i].archetype.is_inner() && i != plaza_ward && Some(i) != citadel_ward
        })
        .collect();

    if boundary.morphology == CityMorphology::NomadicCamp {
        // Nomadic camps have no masonry landmarks/parks — keep all inner wards open for yurts.
        return (None, Vec::new());
    }

    let touches_wall = |wid: usize, c: &SharedWardComplex| -> bool {
        let vids = &c.wards[wid].vertex_ids;
        (0..vids.len())
            .any(|i| wall_edge_keys.contains(&edge_key(vids[i], vids[(i + 1) % vids.len()])))
    };
    let touches_artery = |wid: usize, c: &SharedWardComplex| -> bool {
        let vids = &c.wards[wid].vertex_ids;
        (0..vids.len())
            .any(|i| arterial_edge_keys.contains(&edge_key(vids[i], vids[(i + 1) % vids.len()])))
    };

    // 1. Cathedral (`Temple` tag): compact ward overlooking or nearest Plaza (`Cathedral.rateLocation`).
    let temple_ward = if boundary.has_tag(CityFeatureTag::Temple) && !unassigned.is_empty() {
        let best_pos = unassigned
            .iter()
            .enumerate()
            .min_by(|(_, &a), (_, &b)| {
                let sa = (if complex.borders(a, plaza_ward) {
                    0.0
                } else {
                    45.0
                }) + complex.wards[a].centroid.distance_to(plaza_c)
                    - complex.wards[a].compactness * 35.0;
                let sb = (if complex.borders(b, plaza_ward) {
                    0.0
                } else {
                    45.0
                }) + complex.wards[b].centroid.distance_to(plaza_c)
                    - complex.wards[b].compactness * 35.0;
                sa.total_cmp(&sb)
            })
            .map(|(idx, _)| idx);
        if let Some(pos) = best_pos {
            let tw = unassigned.remove(pos);
            complex.wards[tw].archetype = WardArchetype::Cathedral;
            Some(tw)
        } else {
            None
        }
    } else {
        None
    };

    // 2. Dockside waterfront wards (when SeaPort, RiverPort, or adjacent to water).
    if boundary.has_tag(CityFeatureTag::SeaPort)
        || boundary.has_tag(CityFeatureTag::RiverPort)
        || boundary.coast.is_some()
    {
        let mut keep = Vec::new();
        for wid in unassigned {
            let borders_water = complex.wards[wid]
                .neighbors
                .iter()
                .any(|&nb| complex.wards[nb].terrain == WardTerrain::Water)
                || complex.wards[wid].min_dist_water < 24.0;
            if borders_water {
                complex.wards[wid].archetype = WardArchetype::Dockside;
            } else {
                keep.push(wid);
            }
        }
        unassigned = keep;
    }

    // 3. Administration ward overlooking Plaza (`AdministrationWard.rateLocation`).
    if boundary.tier != SettlementTier::Town || boundary.is_capital {
        let admin_n = if boundary.is_capital { 2 } else { 1 };
        for _ in 0..admin_n {
            if let Some(pos) = unassigned
                .iter()
                .enumerate()
                .filter(|(_, &w)| complex.borders(w, plaza_ward) || touches_artery(w, complex))
                .min_by(|(_, &a), (_, &b)| {
                    let sa = (if complex.borders(a, plaza_ward) {
                        0.0
                    } else {
                        60.0
                    }) + complex.wards[a].centroid.distance_to(plaza_c);
                    let sb = (if complex.borders(b, plaza_ward) {
                        0.0
                    } else {
                        60.0
                    }) + complex.wards[b].centroid.distance_to(plaza_c);
                    sa.total_cmp(&sb)
                })
                .map(|(idx, _)| idx)
            {
                let aw = unassigned.remove(pos);
                complex.wards[aw].archetype = WardArchetype::Administration;
            }
        }
    }

    // 4. Civic Parks (`Park.hx`): proportional fantasy gardens (1 in towns/passes, up to 2 in
    //    larger cities), preferring compact medium wards so parks never dwarf the Market Plaza!
    let inner_total = complex
        .wards
        .iter()
        .filter(|w| w.archetype.is_inner())
        .count();
    let target_parks = if boundary.morphology == CityMorphology::PassRibbon {
        usize::from(inner_total >= 12)
    } else if inner_total >= 22 {
        2
    } else if inner_total >= 10 {
        1
    } else {
        0
    };
    let plaza_area = complex.wards[plaza_ward].area.max(1_200.0);
    let mut park_wards: Vec<usize> = Vec::new();
    for _ in 0..target_parks {
        let best_pos = unassigned
            .iter()
            .enumerate()
            .filter(|(_, &w)| {
                complex.wards[w].area >= 480.0
                    && !complex.borders(w, plaza_ward)
                    && park_wards.iter().all(|&pw| !complex.borders(w, pw))
            })
            .max_by(|(_, &a), (_, &b)| {
                let score_park = |wid: usize| -> f32 {
                    let w = &complex.wards[wid];
                    let min_sep = park_wards
                        .iter()
                        .map(|&pw| w.centroid.distance_to(complex.wards[pw].centroid))
                        .fold(200.0_f32, f32::min);
                    let oversize_pen = ((w.area - plaza_area * 1.15).max(0.0) / plaza_area) * 58.0;
                    w.compactness * 60.0 + min_sep.min(220.0) * 0.35 - oversize_pen
                };
                score_park(a).total_cmp(&score_park(b))
            })
            .map(|(idx, _)| idx);
        if let Some(pos) = best_pos {
            let pw = unassigned.remove(pos);
            complex.wards[pw].archetype = WardArchetype::Park;
            park_wards.push(pw);
        }
    }

    // 5. Military barracks bordering Citadel or curtain wall (`MilitaryWard.rateLocation`).
    let military_n = if boundary.has_tag(CityFeatureTag::PassFortress)
        || boundary.has_tag(CityFeatureTag::BorderBastion)
    {
        2
    } else if citadel_ward.is_some() {
        1
    } else {
        0
    };
    for _ in 0..military_n {
        let best_pos = unassigned
            .iter()
            .enumerate()
            .filter(|(_, &w)| {
                citadel_ward.is_some_and(|cw| complex.borders(w, cw)) || touches_wall(w, complex)
            })
            .min_by(|(_, &a), (_, &b)| {
                let sa: f32 = if citadel_ward.is_some_and(|cw| complex.borders(a, cw)) {
                    0.0
                } else {
                    50.0
                };
                let sb: f32 = if citadel_ward.is_some_and(|cw| complex.borders(b, cw)) {
                    0.0
                } else {
                    50.0
                };
                sa.total_cmp(&sb)
            })
            .map(|(idx, _)| idx);
        if let Some(pos) = best_pos {
            let mw = unassigned.remove(pos);
            complex.wards[mw].archetype = WardArchetype::Military;
        }
    }

    // 6. Patriciate (Noble villas): prefer bordering Parks & inner core (`PatriciateWard.rateLocation`).
    let patriciate_n = (inner_total / 8).clamp(1, 4);
    for _ in 0..patriciate_n {
        let best_pos = unassigned
            .iter()
            .enumerate()
            .min_by(|(_, &a), (_, &b)| {
                let park_a = if park_wards.iter().any(|&pw| complex.borders(a, pw)) {
                    -70.0
                } else {
                    0.0
                };
                let park_b = if park_wards.iter().any(|&pw| complex.borders(b, pw)) {
                    -70.0
                } else {
                    0.0
                };
                let wall_a = if touches_wall(a, complex) { 45.0 } else { 0.0 };
                let wall_b = if touches_wall(b, complex) { 45.0 } else { 0.0 };
                let sa = park_a + wall_a + complex.wards[a].centroid.distance_to(plaza_c) * 0.4;
                let sb = park_b + wall_b + complex.wards[b].centroid.distance_to(plaza_c) * 0.4;
                sa.total_cmp(&sb)
            })
            .map(|(idx, _)| idx);
        if let Some(pos) = best_pos {
            let nw = unassigned.remove(pos);
            complex.wards[nw].archetype = WardArchetype::Patriciate;
        }
    }

    // 7. Merchant quarter: wards overlooking Plaza or lining main inner arteries (`MerchantWard`).
    let merchant_n = (inner_total / 5).clamp(2, 6);
    for _ in 0..merchant_n {
        let best_pos = unassigned
            .iter()
            .enumerate()
            .min_by(|(_, &a), (_, &b)| {
                let sa = (if complex.borders(a, plaza_ward) {
                    -50.0
                } else {
                    0.0
                }) + (if touches_artery(a, complex) {
                    -25.0
                } else {
                    0.0
                }) + complex.wards[a].centroid.distance_to(plaza_c);
                let sb = (if complex.borders(b, plaza_ward) {
                    -50.0
                } else {
                    0.0
                }) + (if touches_artery(b, complex) {
                    -25.0
                } else {
                    0.0
                }) + complex.wards[b].centroid.distance_to(plaza_c);
                sa.total_cmp(&sb)
            })
            .map(|(idx, _)| idx);
        if let Some(pos) = best_pos {
            let mw = unassigned.remove(pos);
            complex.wards[mw].archetype = WardArchetype::Merchant;
        }
    }

    // 8. Slum wards: perimeter wards touching the curtain wall furthest from plaza & parks (`Slum`).
    let slum_n = (inner_total / 7).clamp(1, 5);
    for _ in 0..slum_n {
        let best_pos = unassigned
            .iter()
            .enumerate()
            .filter(|(_, &w)| touches_wall(w, complex))
            .max_by(|(_, &a), (_, &b)| {
                let sa = complex.wards[a].centroid.distance_to(plaza_c)
                    - if park_wards.iter().any(|&pw| complex.borders(a, pw)) {
                        80.0
                    } else {
                        0.0
                    };
                let sb = complex.wards[b].centroid.distance_to(plaza_c)
                    - if park_wards.iter().any(|&pw| complex.borders(b, pw)) {
                        80.0
                    } else {
                        0.0
                    };
                sa.total_cmp(&sb)
            })
            .map(|(idx, _)| idx);
        if let Some(pos) = best_pos {
            let sw = unassigned.remove(pos);
            complex.wards[sw].archetype = WardArchetype::Slum;
        }
    }
    // Remaining inner wards stay `Craftsmen` (the rich medieval artisan fabric!).

    // 9. Outer GateSuburb (`GateWard`) & Farmstead (`Farm`) wards!
    let gate_set: HashSet<usize> = gate_vids.iter().copied().collect();
    let mut gate_pts: Vec<CityPoint2> = gate_vids.iter().map(|&id| complex.vertices[id]).collect();
    // Also include bridgehead landing points across rivers so far-bank bridgehead suburbs form!
    for w in &complex.wards {
        if w.archetype == WardArchetype::Wild && w.terrain == WardTerrain::Buildable {
            // Checked below via distance to gate_pts / outer_roads.
        }
    }
    let _ = &mut gate_pts;
    for wid in 0..complex.wards.len() {
        let w = &complex.wards[wid];
        if w.archetype != WardArchetype::Wild || w.terrain != WardTerrain::Buildable {
            continue;
        }
        let touches_gate = w.vertex_ids.iter().any(|vid| gate_set.contains(vid));
        let near_gate = gate_pts
            .iter()
            .any(|&gp| w.centroid.distance_to(gp) < inner_radius * 0.85);
        let near_bridgehead = boundary.river.is_some()
            && w.centroid.distance_to(plaza_c) < inner_radius * 1.68
            && w.min_dist_water < 64.0;
        let touches_outer_wall = w
            .neighbors
            .iter()
            .any(|&nb| complex.wards[nb].archetype.is_inner());
        let suburban_shanty = boundary.has_tag(CityFeatureTag::Shantytown) && touches_outer_wall;
        if (touches_gate || near_gate || near_bridgehead || suburban_shanty)
            && !ward_touches_window_border(complex, wid, terrain)
        {
            complex.wards[wid].archetype = WardArchetype::GateSuburb;
        } else if w.compactness >= 0.42
            && w.mean_slope <= CITY_PLAN_MAX_ARABLE_SLOPE_DEG
            && !ward_touches_window_border(complex, wid, terrain)
            && rng.random::<f32>() < 0.36
        {
            // Rural arable sectors host hatched contour-aligned field mosaics + scattered farmsteads.
            complex.wards[wid].archetype = WardArchetype::Farmstead;
        }
    }

    (temple_ward, park_wards)
}

// ============================================================================
// Stage 8: Watabou Per-Edge Insetting, Landmarks, Parks, `createAlleys`,
//          `createOrthoBuilding`, and `filterOutskirts`
// ============================================================================

fn compute_ward_block(
    complex: &SharedWardComplex,
    wid: usize,
    arterial_edge_keys: &HashSet<(usize, usize)>,
    wall_edge_keys: &HashSet<(usize, usize)>,
    terrain: &TerrainView<'_>,
) -> Vec<CityPoint2> {
    let w = &complex.wards[wid];
    let poly = complex.ward_polygon(wid);
    let m = w.vertex_ids.len();
    if m < 3 {
        return Vec::new();
    }
    let mut insets = Vec::with_capacity(m);
    for i in 0..m {
        let u = w.vertex_ids[i];
        let v = w.vertex_ids[(i + 1) % m];
        let key = edge_key(u, v);
        let is_wf = is_waterfront_wall_edge(complex, u, v, terrain);
        let is_wall = wall_edge_keys.contains(&key);
        let is_art = arterial_edge_keys.contains(&key);

        // Find neighbor across this edge.
        let nb_arch = complex.vertex_edges[u]
            .iter()
            .map(|&ei| complex.edges[ei])
            .find(|e| edge_key(e.u, e.v) == key)
            .and_then(|e| {
                if e.ward_a == Some(wid) {
                    e.ward_b
                } else {
                    e.ward_a
                }
            })
            .map(|nid| complex.wards[nid].archetype);

        let d = if is_wf {
            QUAY_CLEARANCE_M
        } else if is_wall {
            WALL_CLEARANCE_M
        } else if is_art {
            MAIN_STREET_HALF_M
        } else if nb_arch == Some(WardArchetype::Market) {
            MAIN_STREET_HALF_M * 0.90
        } else if w.archetype == WardArchetype::GateSuburb
            && nb_arch.is_none_or(|a| {
                matches!(
                    a,
                    WardArchetype::Wild | WardArchetype::Farmstead | WardArchetype::Cliff
                )
            })
        {
            1.2
        } else {
            REGULAR_STREET_HALF_M
        };
        insets.push(d);
    }
    inset_polygon_per_edge(&poly, &insets)
}

#[allow(clippy::too_many_arguments)]
fn build_watabou_landmarks(
    complex: &SharedWardComplex,
    boundary: &CityBoundaryConditions,
    plaza_ward: usize,
    citadel_ward: Option<usize>,
    temple_ward: Option<usize>,
    arterial_edge_keys: &HashSet<(usize, usize)>,
    wall_edge_keys: &HashSet<(usize, usize)>,
    terrain: &TerrainView<'_>,
    rng: &mut ChaCha8Rng,
) -> Vec<CityLandmark> {
    let mut landmarks = Vec::new();

    // 1. Market Plaza (`Market.hx` L22-41): open paved square + offset fountain/market hall!
    let plaza_block = compute_ward_block(
        complex,
        plaza_ward,
        arterial_edge_keys,
        wall_edge_keys,
        terrain,
    );
    if plaza_block.len() >= 3 {
        let (area, center) = polygon_area_and_centroid(&plaza_block);
        let obb = compute_min_area_obb(&plaza_block);
        let radius_m = (area.abs() / PI).sqrt().clamp(16.0, 52.0);
        // Offset market hall / monument (~26% of square extent, slightly off-center like Watabou Market.hx).
        let mw = (obb.half_w * 0.36).clamp(6.5, 14.5);
        let mh = (obb.half_h * 0.26).clamp(5.0, 10.5);
        let off_x = obb.half_w * 0.14 * (if rng.random::<bool>() { 1.0 } else { -1.0 });
        let off_y = obb.half_h * 0.10 * (if rng.random::<bool>() { 1.0 } else { -1.0 });
        let mc = CityPoint2::new(
            center.x_m + obb.ux * off_x - obb.uy * off_y,
            center.y_m + obb.uy * off_x + obb.ux * off_y,
        );
        let mut monument = oriented_rect(mc, obb.ux, obb.uy, mw, mh);
        if !monument.iter().all(|&p| point_in_polygon(p, &plaza_block)) {
            monument = oriented_rect(
                center,
                obb.ux,
                obb.uy,
                (radius_m * 0.38).clamp(5.5, 11.0),
                (radius_m * 0.26).clamp(4.5, 8.0),
            );
        }
        let plaza_name = if boundary.is_capital {
            "御前大集市"
        } else if boundary.has_tag(CityFeatureTag::SeaPort) {
            "港市广场"
        } else if boundary.has_tag(CityFeatureTag::RiverPort) {
            "河市广场"
        } else {
            "中央集市"
        };
        let parts = vec![monument];
        landmarks.push(CityLandmark {
            kind: CityLandmarkKind::Plaza,
            name_zh: plaza_name.to_owned(),
            polygon: plaza_block,
            parts,
            center,
            angle_rad: obb.uy.atan2(obb.ux),
            radius_m,
        });
    }

    // 2. Citadel / Castle (`Castle.hx` L21-35): compound multi-wing ortho Keep inside citadel walls!
    if let Some(cw) = citadel_ward {
        let raw = complex.ward_polygon(cw);
        let inner_bailey = inset_uniform_convex(&raw, WALL_CLEARANCE_M * 1.35);
        if inner_bailey.len() >= 3 {
            let (area, center) = polygon_area_and_centroid(&inner_bailey);
            let obb = compute_min_area_obb(&inner_bailey);
            let mut parts = create_watabou_ortho_building(&inner_bailey, 85.0, 0.72, rng);
            let total_part_area: f32 = parts.iter().map(|p| signed_area(p).abs()).sum();
            if parts.len() < 2 || total_part_area < area.abs() * 0.20 {
                // Guaranteed proud L-shaped twin-wing stone Keep centered inside the bailey.
                let r = (area.abs() / PI).sqrt();
                let main_w = (r * 0.56).clamp(8.5, 22.0);
                let main_h = (r * 0.34).clamp(6.0, 14.0);
                let wing_c = CityPoint2::new(
                    center.x_m + obb.ux * (main_w * 0.42) - obb.uy * (main_h * 0.55),
                    center.y_m + obb.uy * (main_w * 0.42) + obb.ux * (main_h * 0.55),
                );
                parts = vec![
                    oriented_rect(center, obb.ux, obb.uy, main_w, main_h),
                    oriented_rect(wing_c, obb.ux, obb.uy, main_h * 0.92, main_w * 0.65),
                ];
            }
            let citadel_name = if boundary.is_capital {
                "王城内堡"
            } else if boundary.has_tag(CityFeatureTag::PassFortress) {
                "镇关要塞"
            } else if boundary.has_tag(CityFeatureTag::BorderBastion) {
                "边防要塞"
            } else {
                "高地要塞"
            };
            landmarks.push(CityLandmark {
                kind: CityLandmarkKind::Citadel,
                name_zh: citadel_name.to_owned(),
                polygon: raw,
                parts,
                center,
                angle_rad: obb.uy.atan2(obb.ux),
                radius_m: (area.abs() / PI).sqrt().clamp(20.0, 64.0),
            });
        }
    }

    // 3. Cathedral / Temple (`Cathedral.hx` L17-24): bold cruciform basilica!
    if let Some(tw) = temple_ward {
        let block = compute_ward_block(complex, tw, arterial_edge_keys, wall_edge_keys, terrain);
        let inner = inset_uniform_convex(&block, 3.0);
        if inner.len() >= 3 {
            let (area, center) = polygon_area_and_centroid(&inner);
            let obb = compute_min_area_obb(&inner);
            let r = (area.abs() / PI).sqrt();
            let nave_l = (r * 0.84).clamp(11.0, 26.0);
            let nave_w = (r * 0.34).clamp(5.2, 11.5);
            let trans_l = (r * 0.68).clamp(9.0, 21.0);
            let trans_w = (r * 0.32).clamp(4.8, 10.5);
            let trans_c = CityPoint2::new(
                center.x_m + obb.ux * (nave_l * 0.16),
                center.y_m + obb.uy * (nave_l * 0.16),
            );
            let parts = vec![
                oriented_rect(center, obb.ux, obb.uy, nave_l, nave_w),
                oriented_rect(trans_c, obb.ux, obb.uy, trans_w, trans_l),
            ];
            let temple_name = match boundary.culture_archetype {
                Some(CultureArchetype::Maritime) => "海潮圣殿",
                Some(CultureArchetype::Highland) => "山岳圣堂",
                Some(CultureArchetype::Woodland) => "林荫圣殿",
                Some(CultureArchetype::Riverine) => "江川圣殿",
                Some(CultureArchetype::Lacustrine) => "澄湖圣堂",
                Some(CultureArchetype::Nomadic) => "苍穹祭坛",
                Some(CultureArchetype::Agrarian) | None => "大圣殿",
            };
            landmarks.push(CityLandmark {
                kind: CityLandmarkKind::Temple,
                name_zh: temple_name.to_owned(),
                polygon: block,
                parts,
                center,
                angle_rad: obb.uy.atan2(obb.ux),
                radius_m: r.clamp(16.0, 50.0),
            });
        }
    }

    landmarks
}

fn build_watabou_parks(
    complex: &SharedWardComplex,
    park_wards: &[usize],
    arterial_edge_keys: &HashSet<(usize, usize)>,
    wall_edge_keys: &HashSet<(usize, usize)>,
    terrain: &TerrainView<'_>,
    rng: &mut ChaCha8Rng,
) -> Vec<CityParkPatch> {
    let mut parks = Vec::new();
    for &pw in park_wards {
        let block = compute_ward_block(complex, pw, arterial_edge_keys, wall_edge_keys, terrain);
        if block.len() < 3 {
            continue;
        }
        let (area, center) = polygon_area_and_centroid(&block);
        if area.abs() < 350.0 {
            continue;
        }
        // Watabou `Cutter.radial` adapted to subdivided curved walls: place radial walkways
        // between structural corners (preserving all curved wall vertices along each bed's arc)
        // instead of slicing skinny dropped pizza wedges for every 14 m subdivided wall segment!
        let m = block.len();
        let mut corners: Vec<usize> = Vec::new();
        for i in 0..m {
            let prev = block[(i + m - 1) % m];
            let curr = block[i];
            let next = block[(i + 1) % m];
            let d1 = norm2(curr.x_m - prev.x_m, curr.y_m - prev.y_m);
            let d2 = norm2(next.x_m - curr.x_m, next.y_m - curr.y_m);
            let turn = (d1.0 * d2.0 + d1.1 * d2.1).clamp(-1.0, 1.0).acos();
            if turn >= 0.36 {
                let too_close = corners
                    .last()
                    .is_some_and(|&prev_c| block[prev_c].distance_to(curr) < 16.0);
                if !too_close {
                    corners.push(i);
                }
            }
        }
        if corners.len() >= 2
            && block[*corners.first().unwrap_or(&0)]
                .distance_to(block[*corners.last().unwrap_or(&0)])
                < 16.0
        {
            corners.pop();
        }
        if corners.len() < 3 {
            let k = m.min(5);
            corners = (0..k).map(|j| (j * m) / k).collect();
            corners.dedup();
        }
        if corners.len() < 3 {
            continue;
        }

        // Compute the midpoint along each curved arc between consecutive structural corners.
        let nc = corners.len();
        let mut arc_mids: Vec<(CityPoint2, Vec<CityPoint2>, Vec<CityPoint2>)> =
            Vec::with_capacity(nc);
        for k in 0..nc {
            let i0 = corners[k];
            let i1 = corners[(k + 1) % nc];
            let mut chain: Vec<CityPoint2> = vec![block[i0]];
            let mut idx = i0;
            while idx != i1 {
                idx = (idx + 1) % m;
                chain.push(block[idx]);
                if chain.len() > m + 1 {
                    break;
                }
            }
            let total_len: f32 = chain.windows(2).map(|w| w[0].distance_to(w[1])).sum();
            let half = total_len * 0.5;
            let mut acc = 0.0_f32;
            let mut mid_pt = chain[chain.len() / 2];
            let mut first_half: Vec<CityPoint2> = vec![chain[0]];
            let mut second_half: Vec<CityPoint2> = Vec::new();
            let mut split_done = false;
            for w in chain.windows(2) {
                let seg = w[0].distance_to(w[1]);
                if !split_done && acc + seg >= half && seg > 1e-4 {
                    let t = ((half - acc) / seg).clamp(0.0, 1.0);
                    mid_pt = CityPoint2::new(
                        w[0].x_m + (w[1].x_m - w[0].x_m) * t,
                        w[0].y_m + (w[1].y_m - w[0].y_m) * t,
                    );
                    second_half.push(w[1]);
                    split_done = true;
                } else if !split_done {
                    first_half.push(w[1]);
                } else {
                    second_half.push(w[1]);
                }
                acc += seg;
            }
            arc_mids.push((mid_pt, first_half, second_half));
        }

        let mut beds = Vec::new();
        let mut trees = Vec::new();
        for k in 0..nc {
            let (prev_mid, _, ref prev_tail) = arc_mids[(k + nc - 1) % nc];
            let (next_mid, ref next_head, _) = arc_mids[k];
            let mut sector: Vec<CityPoint2> =
                Vec::with_capacity(prev_tail.len() + next_head.len() + 3);
            sector.push(center);
            sector.push(prev_mid);
            for &p in prev_tail {
                if sector.last().is_none_or(|last| last.distance_to(p) > 0.4) {
                    sector.push(p);
                }
            }
            for &p in next_head {
                if sector.last().is_none_or(|last| last.distance_to(p) > 0.4) {
                    sector.push(p);
                }
            }
            if sector
                .last()
                .is_none_or(|last| last.distance_to(next_mid) > 0.4)
            {
                sector.push(next_mid);
            }
            if sector.len() < 3 {
                continue;
            }
            let reversed = signed_area(&sector) < 0.0;
            if reversed {
                sector.reverse();
            }
            // Inset internal walkway spokes by 1.25 m and outer perimeter (already street-inset) by 0.65 m.
            let sm = sector.len();
            let mut insets = vec![0.65_f32; sm];
            if !reversed {
                insets[0] = 1.25;
                insets[sm - 1] = 1.25;
            } else {
                insets[0] = 1.25;
                insets[1] = 1.25;
            }
            let bed = inset_polygon_per_edge(&sector, &insets);
            if bed.len() >= 3 {
                let (ba, bc) = polygon_area_and_centroid(&bed);
                if ba.abs() >= 38.0 && terrain.is_dry_buildable(bc, 0.0) {
                    let n_trees = if ba.abs() > 260.0 { 2 } else { 1 };
                    for _ in 0..n_trees {
                        let vi = rng.random_range(0..bed.len());
                        let t = rng.random_range(0.22..0.52);
                        let tp = CityPoint2::new(
                            bc.x_m + (bed[vi].x_m - bc.x_m) * t,
                            bc.y_m + (bed[vi].y_m - bc.y_m) * t,
                        );
                        if point_in_polygon(tp, &bed) {
                            let r = rng.random_range(3.2..5.8);
                            trees.push((tp, r));
                        }
                    }
                    beds.push(bed);
                }
            }
        }
        if !beds.is_empty() {
            parks.push(CityParkPatch { beds, trees });
        }
    }
    parks
}

fn build_harbor_piers_on_quays(
    complex: &SharedWardComplex,
    boundary: &CityBoundaryConditions,
    terrain: &TerrainView<'_>,
    rng: &mut ChaCha8Rng,
) -> Vec<CityHarborPier> {
    let is_sea_port = boundary.has_tag(CityFeatureTag::SeaPort);
    let is_river_port = boundary.has_tag(CityFeatureTag::RiverPort);
    if !is_sea_port && !is_river_port {
        return Vec::new();
    }
    let mut piers: Vec<CityHarborPier> = Vec::new();
    for e in &complex.edges {
        let Some(wa) = e.ward_a else { continue };
        let inner_w = match (complex.wards[wa].archetype.is_inner(), e.ward_b) {
            (true, None) => wa,
            (true, Some(wb)) if !complex.wards[wb].archetype.is_inner() => wa,
            (false, Some(wb)) if complex.wards[wb].archetype.is_inner() => wb,
            _ => continue,
        };
        let pa = complex.vertices[e.u];
        let pb = complex.vertices[e.v];
        let seg_len = pa.distance_to(pb);
        if seg_len < 10.0 {
            continue;
        }
        let mid = CityPoint2::new((pa.x_m + pb.x_m) * 0.5, (pa.y_m + pb.y_m) * 0.5);
        let mi = terrain.idx(mid.x_m, mid.y_m);
        if terrain.dist_water_m[mi] > 24.0 {
            continue;
        }
        // Outward perpendicular pointing away from the inner ward into the bay/river.
        let dx = pb.x_m - pa.x_m;
        let dy = pb.y_m - pa.y_m;
        let mut nx = -dy / seg_len;
        let mut ny = dx / seg_len;
        let to_out = (
            mid.x_m - complex.wards[inner_w].centroid.x_m,
            mid.y_m - complex.wards[inner_w].centroid.y_m,
        );
        if nx * to_out.0 + ny * to_out.1 < 0.0 {
            nx = -nx;
            ny = -ny;
        }
        let ang = ny.atan2(nx);
        let count = ((seg_len / 32.0).ceil() as usize).clamp(1, 3);
        for k in 0..count {
            let t = (k as f32 + 0.5) / count as f32;
            let wall_pt = CityPoint2::new(pa.x_m + dx * t, pa.y_m + dy * t);
            // March outward up to 24 m to locate the shoreline transition attached directly to the quay.
            let mut shore_d: Option<f32> = None;
            let mut water_kind = CitySurfaceKind::DryLand;
            for step in 1..=12 {
                let d = step as f32 * 2.0;
                let probe = CityPoint2::new(wall_pt.x_m + nx * d, wall_pt.y_m + ny * d);
                if probe.x_m < 8.0
                    || probe.x_m > terrain.world_w - 8.0
                    || probe.y_m < 8.0
                    || probe.y_m > terrain.world_h - 8.0
                {
                    break;
                }
                let surf = terrain.surface[terrain.idx(probe.x_m, probe.y_m)];
                if surf.is_water() {
                    shore_d = Some(d);
                    water_kind = surf;
                    break;
                }
            }
            let Some(sd) = shore_d else {
                continue;
            };
            let is_open_sea = matches!(water_kind, CitySurfaceKind::Ocean | CitySurfaceKind::Lake);
            if !is_open_sea && !is_river_port {
                continue;
            }
            // Anchor pier slightly on dry shoreline so it visually connects cleanly to the bank.
            let anchor_d = (sd - 4.0).max(0.0);
            let base = CityPoint2::new(wall_pt.x_m + nx * anchor_d, wall_pt.y_m + ny * anchor_d);
            let bi = terrain.idx(base.x_m, base.y_m);
            if terrain.surface[bi].is_water()
                || terrain.slope_deg[bi] > CITY_PLAN_MAX_HARBOR_SLOPE_DEG
            {
                continue;
            }
            if piers.iter().any(|p| p.base.distance_to(base) < 22.0) {
                continue;
            }
            let length_m = if is_open_sea {
                rng.random_range(28.0..48.0)
            } else {
                rng.random_range(12.0..18.0)
            };
            let tip = CityPoint2::new(base.x_m + nx * length_m, base.y_m + ny * length_m);
            let mid_out = CityPoint2::new(
                base.x_m + nx * (length_m * 0.62),
                base.y_m + ny * (length_m * 0.62),
            );
            if tip.x_m < 8.0
                || tip.x_m > terrain.world_w - 8.0
                || tip.y_m < 8.0
                || tip.y_m > terrain.world_h - 8.0
            {
                continue;
            }
            let tip_surf = terrain.surface[terrain.idx(tip.x_m, tip.y_m)];
            let mid_surf = terrain.surface[terrain.idx(mid_out.x_m, mid_out.y_m)];
            let valid_water = if is_open_sea {
                matches!(tip_surf, CitySurfaceKind::Ocean | CitySurfaceKind::Lake)
                    && mid_surf.is_water()
            } else {
                tip_surf == CitySurfaceKind::River && mid_surf == CitySurfaceKind::River
            };
            if valid_water {
                piers.push(CityHarborPier {
                    base,
                    angle_rad: ang,
                    length_m,
                });
                if piers.len() >= 8 {
                    return piers;
                }
            }
        }
    }
    piers
}

#[allow(clippy::too_many_arguments)]
fn build_watabou_buildings(
    complex: &SharedWardComplex,
    boundary: &CityBoundaryConditions,
    arterial_edge_keys: &HashSet<(usize, usize)>,
    wall_edge_keys: &HashSet<(usize, usize)>,
    gates: &[CityGatehouse],
    outer_roads: &[Vec<CityPoint2>],
    terrain: &TerrainView<'_>,
    rng: &mut ChaCha8Rng,
) -> Vec<CityBuildingFootprint> {
    let mut buildings = Vec::new();
    let mut next_compound_id = 1u32;

    let is_planned = boundary.morphology == CityMorphology::PlannedGrid;
    let is_nomad = boundary.morphology == CityMorphology::NomadicCamp;

    for wid in 0..complex.wards.len() {
        let arch = complex.wards[wid].archetype;
        if matches!(
            arch,
            WardArchetype::Water
                | WardArchetype::Cliff
                | WardArchetype::Wild
                | WardArchetype::Market
                | WardArchetype::Castle
                | WardArchetype::Cathedral
                | WardArchetype::Park
        ) {
            continue;
        }

        // Nomadic camps place circular felt yurts, never masonry rowhouses.
        if is_nomad {
            if !arch.is_inner() {
                continue;
            }
            let block =
                compute_ward_block(complex, wid, arterial_edge_keys, wall_edge_keys, terrain);
            if block.len() < 3 {
                continue;
            }
            let (_, bc) = polygon_area_and_centroid(&block);
            let n_yurts = rng.random_range(4..9);
            for _ in 0..n_yurts {
                let k = rng.random_range(0..block.len());
                let t = rng.random_range(0.18..0.72);
                let p = CityPoint2::new(
                    bc.x_m + (block[k].x_m - bc.x_m) * t + rng.random_range(-5.0..5.0),
                    bc.y_m + (block[k].y_m - bc.y_m) * t + rng.random_range(-5.0..5.0),
                );
                let r = rng.random_range(4.2..7.2);
                let poly = regular_polygon(p, r, 10);
                if poly.iter().all(|&v| terrain.is_dry_buildable(v, 4.5))
                    && buildings
                        .iter()
                        .all(|b: &CityBuildingFootprint| b.center.distance_to(p) > r * 2.2)
                {
                    buildings.push(CityBuildingFootprint {
                        footprint: poly,
                        center: p,
                        zone: CityBuildingZone::NomadTent,
                        tone: rng.random::<f32>(),
                        compound_id: 0,
                    });
                }
            }
            continue;
        }

        // Watabou `Farm.hx`: tiny clustered ortho farmstead cottages inside 25% of compact rural patches!
        if arch == WardArchetype::Farmstead {
            let w_poly = complex.ward_polygon(wid);
            let center = complex.wards[wid].centroid;
            if !terrain.is_dry_buildable(center, 12.0) {
                continue;
            }
            // Keep farmsteads well away from main approach roads.
            if outer_roads
                .iter()
                .any(|r| dist_to_polyline(center.x_m, center.y_m, r) < 18.0)
            {
                continue;
            }
            let angle = rng.random_range(0.0..TAU);
            let env = oriented_rect(center, angle.cos(), angle.sin(), 11.0, 9.5);
            let parts = create_watabou_ortho_building(&env, 24.0, 0.56, rng);
            let cid = next_compound_id;
            next_compound_id += 1;
            let tone = rng.random::<f32>();
            for part in parts {
                if polygon_all_buildable(&part, &w_poly, terrain, 8.0) {
                    let (_, c) = polygon_area_and_centroid(&part);
                    buildings.push(CityBuildingFootprint {
                        footprint: part,
                        center: c,
                        zone: CityBuildingZone::Farmstead,
                        tone,
                        compound_id: cid,
                    });
                }
            }
            continue;
        }

        // Urban & GateSuburb wards: Watabou `Ward.getCityBlock` + `Ward.createAlleys`!
        let block = compute_ward_block(complex, wid, arterial_edge_keys, wall_edge_keys, terrain);
        if block.len() < 3 {
            continue;
        }
        let block_area = signed_area(&block);
        if block_area < 45.0 {
            continue;
        }

        // Watabou-density historic medieval lot scales `(min_sq_m2, grid_chaos, size_chaos, empty_prob, zone)`:
        // achieves ~72% figure-ground roof coverage inside the walls via zero-gap party walls,
        // restrained 2-6% interior courtyards, and crisp historic lot proportions!
        let (min_sq, mut grid_chaos, size_chaos, empty_prob, zone) = match arch {
            WardArchetype::Merchant => (
                52.0 + 34.0 * rng.random::<f32>().powi(2),
                0.08 + 0.16 * rng.random::<f32>(),
                0.46,
                0.03,
                CityBuildingZone::Merchant,
            ),
            WardArchetype::Craftsmen => (
                42.0 + 36.0 * rng.random::<f32>().powi(2),
                0.22 + 0.30 * rng.random::<f32>(),
                0.58,
                0.04,
                CityBuildingZone::Craftsmen,
            ),
            WardArchetype::Patriciate => (
                118.0 + 68.0 * rng.random::<f32>().powi(2),
                0.10 + 0.18 * rng.random::<f32>(),
                0.44,
                0.08,
                CityBuildingZone::Patriciate,
            ),
            WardArchetype::Administration => (
                136.0 + 66.0 * rng.random::<f32>().powi(2),
                0.08 + 0.12 * rng.random::<f32>(),
                0.30,
                0.05,
                CityBuildingZone::Administration,
            ),
            WardArchetype::Military => (
                96.0 + 54.0 * rng.random::<f32>(),
                0.08 + 0.12 * rng.random::<f32>(),
                0.28,
                0.09,
                CityBuildingZone::Military,
            ),
            WardArchetype::Slum => (
                28.0 + 24.0 * rng.random::<f32>().powi(2),
                0.44 + 0.30 * rng.random::<f32>(),
                0.72,
                0.02,
                CityBuildingZone::Slum,
            ),
            WardArchetype::Dockside => (
                66.0 + 46.0 * rng.random::<f32>(),
                0.08 + 0.14 * rng.random::<f32>(),
                0.38,
                0.05,
                CityBuildingZone::Dockside,
            ),
            WardArchetype::GateSuburb => (
                40.0 + 38.0 * rng.random::<f32>().powi(2),
                0.30 + 0.28 * rng.random::<f32>(),
                0.62,
                0.03,
                CityBuildingZone::Suburb,
            ),
            _ => continue,
        };

        if is_planned && arch != WardArchetype::Slum && arch != WardArchetype::GateSuburb {
            // Keep imperial axial rhythm without degenerating into a sterile concrete chessboard.
            grid_chaos *= 0.48;
        }

        // Identify the full contiguous curtain-wall frontage chord on this ward so Stage A carves
        // a clean concentric wall-parallel street strip (not skewed to one short 14 m segment!).
        let wall_edge_seg: Option<(CityPoint2, CityPoint2)> = {
            let vids = &complex.wards[wid].vertex_ids;
            let vm = vids.len();
            let flags: Vec<bool> = (0..vm)
                .map(|i| wall_edge_keys.contains(&edge_key(vids[i], vids[(i + 1) % vm])))
                .collect();
            let mut best_seg: Option<(CityPoint2, CityPoint2, f32)> = None;
            if flags.iter().any(|&f| f) && !flags.iter().all(|&f| f) {
                for start in 0..vm {
                    if flags[start] && !flags[(start + vm - 1) % vm] {
                        let mut end = (start + 1) % vm;
                        let mut steps = 1usize;
                        while flags[end] && steps < vm {
                            end = (end + 1) % vm;
                            steps += 1;
                        }
                        let a = complex.vertices[vids[start]];
                        let b = complex.vertices[vids[end]];
                        let len = a.distance_to(b);
                        if best_seg.is_none_or(|s| len > s.2) {
                            best_seg = Some((a, b, len));
                        }
                    }
                }
            }
            best_seg.map(|(a, b, _)| (a, b))
        };

        // Two-stage historic urban subdivision:
        // Stage A: carve chunky wards into slender irregular trapezoidal / curved-ribbon sub-blocks
        //          (`14-24 m` deep) separated by genuine crooked medieval alleys (NO boxy mini-grids!).
        // Stage B: slice each slender sub-block lengthwise (2 rows deep) and transversely into
        //          wall-to-wall elongated townhouses that naturally follow each skewed street!
        let alley_chaos = if is_planned
            && !matches!(
                arch,
                WardArchetype::Slum | WardArchetype::GateSuburb | WardArchetype::Dockside
            ) {
            (grid_chaos * 0.85).clamp(0.16, 0.36)
        } else {
            (grid_chaos * 1.45 + 0.24).clamp(0.32, 0.92)
        };
        let mut subblocks = Vec::new();
        carve_organic_subblocks(&block, wall_edge_seg, alley_chaos, 0, rng, &mut subblocks);

        let mut lots = Vec::new();
        for sb in &subblocks {
            slice_strip_to_rowhouses(
                sb, sb, min_sq, grid_chaos, size_chaos, empty_prob, 0, rng, &mut lots,
            );
        }

        // Cohesive dense `filterOutskirts`: continuous suburbs hugging outer curtain walls (when
        // `Shantytown` is present), city gates, approach highways, and river bridgeheads,
        // feathering organically outward into the countryside!
        if arch == WardArchetype::GateSuburb {
            let is_shanty = boundary.has_tag(CityFeatureTag::Shantytown);
            let wall_pts: Vec<(CityPoint2, CityPoint2)> = wall_edge_keys
                .iter()
                .map(|&(u, v)| (complex.vertices[u], complex.vertices[v]))
                .collect();
            lots.retain(|lot| {
                let (_, c) = polygon_area_and_centroid(lot);
                let d_road = outer_roads
                    .iter()
                    .map(|r| dist_to_polyline(c.x_m, c.y_m, r))
                    .fold(f32::INFINITY, f32::min);
                let d_gate = gates
                    .iter()
                    .map(|g| g.position.distance_to(c))
                    .fold(f32::INFINITY, f32::min);
                if d_road < 4.2 {
                    return false; // Keep highway roadbed completely clear!
                }
                let d_wall = if is_shanty {
                    wall_pts
                        .iter()
                        .map(|&(a, b)| dist_to_polyline(c.x_m, c.y_m, &[a, b]))
                        .fold(f32::INFINITY, f32::min)
                } else {
                    f32::INFINITY
                };
                if (is_shanty && d_wall < 42.0) || (d_road < 34.0 && d_gate < 165.0) {
                    return rng.random::<f32>() < 0.94;
                }
                let t_road = (d_road / 110.0).clamp(0.0, 1.0);
                let t_gate = (d_gate / 260.0).clamp(0.0, 1.0);
                let t_wall = (d_wall / 95.0).clamp(0.0, 1.0);
                let road_gate_p = (1.0 - t_road).powf(0.95) * (1.0 - t_gate * 0.52);
                let wall_p = if is_shanty {
                    (1.0 - t_wall).powf(1.2) * 0.92
                } else {
                    0.0
                };
                let keep_p = road_gate_p.max(wall_p).clamp(0.0, 1.0);
                rng.random::<f32>() < keep_p * 1.25
            });
        }

        for lot in lots {
            let (lot_area, lot_c) = polygon_area_and_centroid(&lot);
            if !terrain.is_dry_buildable(lot_c, 3.2)
                || !lot.iter().all(|&p| terrain.is_dry_buildable(p, 2.2))
            {
                continue;
            }

            // Upgrade compact Patriciate villas & Administration halls into Watabou compound ortho
            // silhouettes, while keeping triangular/wedge corner lots solid wall-to-wall buildings!
            let make_compound = matches!(
                arch,
                WardArchetype::Patriciate | WardArchetype::Administration | WardArchetype::Military
            ) && lot_area >= 135.0
                && polygon_compactness(&lot, lot_area) >= 0.56
                && rng.random::<f32>() < 0.68;

            if make_compound {
                let parts = create_watabou_ortho_building(&lot, 42.0, 0.68, rng);
                let parts_area: f32 = parts.iter().map(|p| signed_area(p).abs()).sum();
                if parts.len() >= 2
                    && parts_area >= lot_area * 0.52
                    && parts
                        .iter()
                        .all(|p| p.iter().all(|&v| terrain.is_dry_buildable(v, 3.5)))
                {
                    let cid = next_compound_id;
                    next_compound_id += 1;
                    let tone = rng.random::<f32>();
                    for part in parts {
                        let (_, pc) = polygon_area_and_centroid(&part);
                        if terrain.is_dry_buildable(pc, 4.0) {
                            buildings.push(CityBuildingFootprint {
                                footprint: part,
                                center: pc,
                                zone,
                                tone,
                                compound_id: cid,
                            });
                        }
                    }
                    continue;
                }
            }

            buildings.push(CityBuildingFootprint {
                footprint: lot,
                center: lot_c,
                zone,
                tone: rng.random::<f32>(),
                compound_id: 0,
            });
        }
    }

    buildings
}

/// Stage A of historic urban subdivision: carves chunky Voronoi wards into slender irregular
/// trapezoidal, flatiron, and wall-hugging curved sub-blocks (`~14-24 m` deep) separated by
/// genuine crooked medieval lanes (`~1.85 m`). Eliminates rigid orthogonal mini-chessboards!
fn carve_organic_subblocks(
    poly: &[CityPoint2],
    wall_edge: Option<(CityPoint2, CityPoint2)>,
    alley_chaos: f32,
    depth: usize,
    rng: &mut ChaCha8Rng,
    out: &mut Vec<Vec<CityPoint2>>,
) {
    if poly.len() < 3 {
        return;
    }
    let area = signed_area(poly);
    let obb = compute_min_area_obb(poly);
    let min_w = obb.half_w.min(obb.half_h) * 2.0;
    let max_w = obb.half_w.max(obb.half_h) * 2.0;

    // Stop carving alleys once the sub-block is a slender ~2-house-deep street ribbon!
    if depth >= 4 || (min_w <= 24.0 && area <= 720.0) || area < 340.0 {
        out.push(poly.to_vec());
        return;
    }

    // 1. Concentric wall-parallel ring cut on deep perimeter wards (Watabou ring-street effect!).
    if depth == 0 && min_w > 26.0 {
        if let Some((wa, wb)) = wall_edge {
            let wlen = wa.distance_to(wb);
            if wlen > 14.0 {
                let dx = (wb.x_m - wa.x_m) / wlen;
                let dy = (wb.y_m - wa.y_m) / wlen;
                // Inward normal of positive-winding wall edge `(wa -> wb)`.
                let nx = -dy;
                let ny = dx;
                let strip_depth = rng.random_range(17.5_f32..23.5);
                let p_cut = CityPoint2::new(
                    (wa.x_m + wb.x_m) * 0.5 + nx * strip_depth,
                    (wa.y_m + wb.y_m) * 0.5 + ny * strip_depth,
                );
                let tilt = rng.random_range(-0.14_f32..0.14) * alley_chaos;
                let (ct, st) = (tilt.cos(), tilt.sin());
                let dir = (dx * ct - dy * st, dx * st + dy * ct);
                let (h1, h2) = cut_convex_with_gap(poly, p_cut, dir, 1.95);
                if h1.len() >= 3
                    && h2.len() >= 3
                    && signed_area(&h1) > 220.0
                    && signed_area(&h2) > 220.0
                {
                    carve_organic_subblocks(&h1, None, alley_chaos, depth + 1, rng, out);
                    carve_organic_subblocks(&h2, None, alley_chaos, depth + 1, rng, out);
                    return;
                }
            }
        }
    }

    // 2. Crooked medieval alley bisection: split across the longer dimension with deliberate
    //    organic angular skew (`±14°..34°`) and asymmetric ratio (`0.33..0.67`) so sub-blocks
    //    become varied trapezoids, wedges, and irregular ribbons!
    let (_, c) = polygon_area_and_centroid(poly);
    let base_dir = if obb.half_w >= obb.half_h {
        (-obb.uy, obb.ux) // cut across the long axis
    } else {
        (obb.ux, obb.uy)
    };
    let max_tilt = (0.24 + 0.36 * alley_chaos).min(0.62); // up to ~35 deg organic alley skew!
    let tilt = (normal_rand(rng) - 0.5) * 2.0 * max_tilt;
    let (ct, st) = (tilt.cos(), tilt.sin());
    let dir = (
        base_dir.0 * ct - base_dir.1 * st,
        base_dir.0 * st + base_dir.1 * ct,
    );
    let offset = (normal_rand(rng) - 0.5) * (max_w * 0.28);
    let p_cut = CityPoint2::new(c.x_m - dir.1 * offset, c.y_m + dir.0 * offset);

    let alley_w = if depth == 0 { 1.95 } else { ALLEY_GAP_M + 0.45 };
    let (h1, h2) = cut_convex_with_gap(poly, p_cut, dir, alley_w);
    if h1.len() >= 3 && h2.len() >= 3 && signed_area(&h1) > 160.0 && signed_area(&h2) > 160.0 {
        carve_organic_subblocks(&h1, None, alley_chaos, depth + 1, rng, out);
        carve_organic_subblocks(&h2, None, alley_chaos, depth + 1, rng, out);
    } else {
        out.push(poly.to_vec());
    }
}

/// Stage B: slices a slender irregular sub-block ribbon into back-to-back rows of elongated,
/// zero-gap party-wall townhouses that naturally fan and curve along the sub-block's street edges!
#[allow(clippy::too_many_arguments)]
fn slice_strip_to_rowhouses(
    poly: &[CityPoint2],
    parent_block: &[CityPoint2],
    min_sq: f32,
    grid_chaos: f32,
    size_chaos: f32,
    empty_prob: f32,
    depth: usize,
    rng: &mut ChaCha8Rng,
    out: &mut Vec<Vec<CityPoint2>>,
) {
    if poly.len() < 3 || depth >= 12 {
        return;
    }
    let area = signed_area(poly);
    if area < 14.0 {
        return;
    }
    // If a compact corner/dockside sub-block is already single-house sized, keep it whole
    // rather than slicing it into rejected slivers!
    if depth == 0 && area <= min_sq * 1.45 {
        let comp = polygon_compactness(poly, area);
        if comp >= 0.13 && !is_needle_sliver_with(poly, 1.85, 6.2) {
            out.push(poly.to_vec());
            return;
        }
    }

    // If the strip is still >= 2 houses deep (`min_w > 13.5 m`) and elongated, split lengthwise
    // along its spine first into front & back townhouse rows (just like real medieval plots!).
    let obb = compute_min_area_obb(poly);
    let min_w = obb.half_w.min(obb.half_h) * 2.0;
    let max_w = obb.half_w.max(obb.half_h) * 2.0;
    if depth == 0 && min_w > 13.5 && max_w > min_w * 1.25 {
        let spine_dir = if obb.half_w >= obb.half_h {
            (obb.ux, obb.uy)
        } else {
            (-obb.uy, obb.ux)
        };
        let (_, c) = polygon_area_and_centroid(poly);
        let shift = (normal_rand(rng) - 0.5) * (min_w * 0.16);
        let p_mid = CityPoint2::new(c.x_m - spine_dir.1 * shift, c.y_m + spine_dir.0 * shift);
        let (r1, r2) = cut_convex_with_gap(poly, p_mid, spine_dir, HOUSE_EAVES_GAP_M);
        if r1.len() >= 3 && r2.len() >= 3 && signed_area(&r1) > 40.0 && signed_area(&r2) > 40.0 {
            slice_strip_to_rowhouses(
                &r1,
                parent_block,
                min_sq,
                grid_chaos,
                size_chaos,
                empty_prob,
                depth + 1,
                rng,
                out,
            );
            slice_strip_to_rowhouses(
                &r2,
                parent_block,
                min_sq,
                grid_chaos,
                size_chaos,
                empty_prob,
                depth + 1,
                rng,
                out,
            );
            return;
        }
    }

    // Find longest edge `(a, b)` of this narrow row and slice transversely (perpendicular to the
    // skewed/curved street edge with slight organic lot-boundary jitter!).
    let m = poly.len();
    let mut best_i = 0usize;
    let mut best_len = -1.0_f32;
    for i in 0..m {
        let len = poly[i].distance_to(poly[(i + 1) % m]);
        if len > best_len {
            best_len = len;
            best_i = i;
        }
    }
    if best_len < 3.0 {
        return;
    }
    let a = poly[best_i];
    let b = poly[(best_i + 1) % m];

    let spread = (0.72 * grid_chaos + 0.18).min(0.65);
    let ratio = (0.5 + (normal_rand(rng) - 0.5) * spread).clamp(0.26, 0.74);
    let p_cut = CityPoint2::new(
        a.x_m + (b.x_m - a.x_m) * ratio,
        a.y_m + (b.y_m - a.y_m) * ratio,
    );

    let ex = (b.x_m - a.x_m) / best_len;
    let ey = (b.y_m - a.y_m) / best_len;
    let mut dir_x = -ey;
    let mut dir_y = ex;
    // Gentle lot-wall organic jitter even on medium pieces so rows feel hand-built, never sterile!
    let tilt_scale = if area >= min_sq * 3.0 { 0.42 } else { 0.12 };
    let tilt = (normal_rand(rng) - 0.5) * tilt_scale * (grid_chaos + 0.25);
    let (ct, st) = (tilt.cos(), tilt.sin());
    let rx = dir_x * ct - dir_y * st;
    let ry = dir_x * st + dir_y * ct;
    dir_x = rx;
    dir_y = ry;

    let (h1, h2) = cut_convex_with_gap(poly, p_cut, (dir_x, dir_y), HOUSE_EAVES_GAP_M);

    for half in [h1, h2] {
        if half.len() < 3 {
            continue;
        }
        let ha = signed_area(&half);
        if ha < 14.0 {
            continue;
        }
        let target_sq = min_sq * 2.0_f32.powf(3.0 * size_chaos * (rng.random::<f32>() - 0.5));
        if ha < target_sq || depth >= 11 {
            let comp = polygon_compactness(&half, ha);
            let touches_street = polygon_touches_block_edge(&half, parent_block, 1.8);
            let effective_empty = if touches_street {
                // Never randomly punch missing-tooth holes into small street/wall corner wedges.
                if ha < min_sq * 0.78 {
                    0.0
                } else {
                    empty_prob * 0.15
                }
            } else {
                (empty_prob * 1.55).min(0.24)
            };
            let min_comp = if touches_street { 0.12 } else { 0.16 };
            let sliver = if touches_street {
                is_needle_sliver_with(&half, 1.55, 6.2)
            } else {
                is_needle_sliver(&half)
            };
            if rng.random::<f32>() > effective_empty && comp >= min_comp && !sliver {
                out.push(half);
            }
        } else {
            slice_strip_to_rowhouses(
                &half,
                parent_block,
                min_sq,
                grid_chaos,
                size_chaos,
                empty_prob,
                depth + 1,
                rng,
                out,
            );
        }
    }
}

fn polygon_touches_block_edge(poly: &[CityPoint2], parent: &[CityPoint2], tol: f32) -> bool {
    let pn = parent.len();
    for &v in poly {
        for i in 0..pn {
            let a = parent[i];
            let b = parent[(i + 1) % pn];
            if dist_to_polyline(v.x_m, v.y_m, &[a, b]) <= tol {
                return true;
            }
        }
    }
    false
}

/// Exact Rust port of Watabou `Ward.createOrthoBuilding` (`Ward.hx` L162-197):
/// inscribes an OBB-aligned rectangle inside `poly`, recursively slices it along orthogonal axes,
/// and keeps a face-connected subset (`fill` fraction) -> produces authentic L/U/T-shaped Castles,
/// Cathedrals, Noble Manors, and Farmsteads!
fn create_watabou_ortho_building(
    poly: &[CityPoint2],
    min_block_sq: f32,
    fill: f32,
    rng: &mut ChaCha8Rng,
) -> Vec<Vec<CityPoint2>> {
    if poly.len() < 3 {
        return Vec::new();
    }
    let obb = compute_min_area_obb(poly);
    // Find largest inscribed scale along OBB axes so compound NEVER pokes outside `poly`.
    let mut lo = 0.20_f32;
    let mut hi = 0.98_f32;
    for _ in 0..8 {
        let mid = (lo + hi) * 0.5;
        let rect = oriented_rect(
            obb.center,
            obb.ux,
            obb.uy,
            obb.half_w * mid,
            obb.half_h * mid,
        );
        if rect.iter().all(|&p| point_in_polygon(p, poly)) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    let hw = obb.half_w * lo;
    let hh = obb.half_h * lo;
    if hw * hh * 4.0 < 36.0 {
        return Vec::new();
    }

    // Recursively slice local axis-aligned rectangles `[x0, y0, x1, y1]`.
    let mut rects: Vec<[f32; 4]> = vec![[-hw, -hh, hw, hh]];
    for _ in 0..10 {
        let Some((idx, _)) = rects.iter().enumerate().max_by(|(_, a), (_, b)| {
            let aa = (a[2] - a[0]) * (a[3] - a[1]);
            let ab = (b[2] - b[0]) * (b[3] - b[1]);
            aa.total_cmp(&ab)
        }) else {
            break;
        };
        let r = rects[idx];
        let w = r[2] - r[0];
        let h = r[3] - r[1];
        if w * h < min_block_sq * 1.9 || rects.len() >= 8 {
            break;
        }
        let t = rng.random_range(0.36..0.64);
        rects.swap_remove(idx);
        if w >= h {
            let xm = r[0] + w * t;
            rects.push([r[0], r[1], xm, r[3]]);
            rects.push([xm, r[1], r[2], r[3]]);
        } else {
            let ym = r[1] + h * t;
            rects.push([r[0], r[1], r[2], ym]);
            rects.push([r[0], ym, r[2], r[3]]);
        }
    }

    // Keep a face-connected subset of size `ceil(rects.len() * fill)` to carve L/U/T wings!
    let target_keep =
        ((rects.len() as f32 * fill).ceil() as usize).clamp(2.min(rects.len()), rects.len());
    while rects.len() > target_keep {
        // Pick a removable rectangle whose removal leaves the remaining rectangles face-connected.
        let mut candidates: Vec<usize> = (0..rects.len())
            .filter(|&drop_i| rects_are_connected(&rects, drop_i))
            .collect();
        if candidates.is_empty() {
            break;
        }
        let pick = candidates.swap_remove(rng.random_range(0..candidates.len()));
        rects.swap_remove(pick);
    }

    // Convert local sub-rects back to world coordinates (slightly overlapped by 0.08 m along shared
    // joints so double-stroke silhouette fusion never leaks hairline subpixel gaps!).
    let mut out = Vec::with_capacity(rects.len());
    for [x0, y0, x1, y1] in rects {
        let cx = (x0 + x1) * 0.5;
        let cy = (y0 + y1) * 0.5;
        let rx = (x1 - x0) * 0.5 + 0.06;
        let ry = (y1 - y0) * 0.5 + 0.06;
        let world_c = CityPoint2::new(
            obb.center.x_m + obb.ux * cx - obb.uy * cy,
            obb.center.y_m + obb.uy * cx + obb.ux * cy,
        );
        let mut quad = oriented_rect(world_c, obb.ux, obb.uy, rx, ry);
        ensure_positive_winding(&mut quad);
        out.push(quad);
    }
    out
}

fn rects_are_connected(rects: &[[f32; 4]], skip: usize) -> bool {
    let n = rects.len();
    if n <= 2 {
        return true;
    }
    let start = if skip == 0 { 1 } else { 0 };
    let mut visited = vec![false; n];
    visited[skip] = true;
    visited[start] = true;
    let mut q = VecDeque::new();
    q.push_back(start);
    let mut seen = 1usize;

    while let Some(u) = q.pop_front() {
        let a = rects[u];
        for v in 0..n {
            if visited[v] {
                continue;
            }
            let b = rects[v];
            // Two rects share a positive-length face if x-intervals touch and y-intervals overlap (or vice versa).
            let eps = 0.05;
            let touch_x = (a[2] - b[0]).abs() < eps || (b[2] - a[0]).abs() < eps;
            let ov_y = a[3].min(b[3]) - a[1].max(b[1]) > 0.5;
            let touch_y = (a[3] - b[1]).abs() < eps || (b[3] - a[1]).abs() < eps;
            let ov_x = a[2].min(b[2]) - a[0].max(b[0]) > 0.5;
            if (touch_x && ov_y) || (touch_y && ov_x) {
                visited[v] = true;
                seen += 1;
                q.push_back(v);
            }
        }
    }
    seen == n - 1
}

/// Cohesive contour-aligned agricultural field mosaic on gentle arable slopes (`<= 13 deg`),
/// subdividing outer rural valley wards into clustered irregular plowed fields (Watabou
/// hatched-field style upgraded with Sekai's real terrain contours!).
#[allow(clippy::too_many_arguments)]
fn build_restrained_countryside_farms(
    complex: &SharedWardComplex,
    plaza_center: CityPoint2,
    inner_radius: f32,
    urban_dist_m: &[f32],
    outer_roads: &[Vec<CityPoint2>],
    buildings: &[CityBuildingFootprint],
    terrain: &TerrainView<'_>,
    rng: &mut ChaCha8Rng,
) -> Vec<CityFarmPatch> {
    let mut farms = Vec::new();
    let phase_x: f32 = rng.random_range(0.0..TAU);
    let phase_y: f32 = rng.random_range(0.0..TAU);
    let inset_box = [
        CityPoint2::new(10.0, 10.0),
        CityPoint2::new(terrain.world_w - 10.0, 10.0),
        CityPoint2::new(terrain.world_w - 10.0, terrain.world_h - 10.0),
        CityPoint2::new(10.0, terrain.world_h - 10.0),
    ];

    for wid in 0..complex.wards.len() {
        let w = &complex.wards[wid];
        if !matches!(w.archetype, WardArchetype::Farmstead | WardArchetype::Wild)
            || w.terrain == WardTerrain::Water
            || w.mean_slope > CITY_PLAN_MAX_ARABLE_SLOPE_DEG * 1.20
        {
            continue;
        }
        // Soft spatial clustering wave so plowed fields form natural valley patchworks while
        // leaving room for hillside woodland groves on alternate rural flanks.
        let cluster_wave = ((w.centroid.x_m * 0.0068 + phase_x).sin()
            + (w.centroid.y_m * 0.0068 + phase_y).cos())
            * 0.5;
        if w.archetype == WardArchetype::Wild && cluster_wave < -0.15 {
            continue;
        }
        let mut raw = complex.ward_polygon(wid);
        if ward_touches_window_border(complex, wid, terrain) {
            for k in 0..4 {
                let a = inset_box[k];
                let b = inset_box[(k + 1) % 4];
                let len = a.distance_to(b).max(1.0);
                let n = (-(b.y_m - a.y_m) / len, (b.x_m - a.x_m) / len);
                raw = clip_convex_half_plane(&raw, a, n);
                if raw.len() < 3 {
                    break;
                }
            }
        }
        let base = inset_uniform_convex(&raw, 4.0);
        if base.len() < 3 {
            continue;
        }
        // Subdivide each rural ward into 2-4 authentic irregular field parcels with hedgerow gaps.
        let mut parcels = vec![base];
        for _split_pass in 0..2 {
            let mut next = Vec::new();
            for poly in parcels {
                let area = signed_area(&poly);
                if area < 2_000.0 || poly.len() < 3 {
                    next.push(poly);
                    continue;
                }
                let obb = compute_min_area_obb(&poly);
                let cut_dir = if obb.half_w >= obb.half_h {
                    (-obb.uy, obb.ux)
                } else {
                    (obb.ux, obb.uy)
                };
                let tilt: f32 = rng.random_range(-0.22_f32..0.22);
                let (ct, st) = (tilt.cos(), tilt.sin());
                let dir = (
                    cut_dir.0 * ct - cut_dir.1 * st,
                    cut_dir.0 * st + cut_dir.1 * ct,
                );
                let (_, c) = polygon_area_and_centroid(&poly);
                let shift = rng.random_range(-10.0..10.0);
                let mid = CityPoint2::new(c.x_m - dir.1 * shift, c.y_m + dir.0 * shift);
                let (h1, h2) = cut_convex_with_gap(&poly, mid, dir, 3.0);
                if h1.len() >= 3 {
                    next.push(h1);
                }
                if h2.len() >= 3 {
                    next.push(h2);
                }
            }
            parcels = next;
        }

        for poly in parcels {
            let (area, c) = polygon_area_and_centroid(&poly);
            if area.abs() < 550.0
                || c.distance_to(plaza_center) < inner_radius * 1.05
                || outer_roads
                    .iter()
                    .any(|r| dist_to_polyline(c.x_m, c.y_m, r) < 14.0)
            {
                continue;
            }
            if !poly.iter().all(|&p| {
                let ti = terrain.idx(p.x_m, p.y_m);
                terrain.surface[ti] == CitySurfaceKind::DryLand
                    && terrain.dist_water_m[ti] >= 6.0
                    && terrain.slope_deg[ti] <= CITY_PLAN_MAX_ARABLE_SLOPE_DEG
                    && urban_dist_m[ti] >= inner_radius * 1.02
            }) {
                continue;
            }
            // Keep fields clear of suburban cottages & farmsteads.
            if buildings.iter().any(|b| {
                b.center.distance_to(c) < 38.0
                    && (point_in_polygon(b.center, &poly)
                        || poly.iter().any(|&v| b.center.distance_to(v) < 10.0))
            }) {
                continue;
            }
            let ci = terrain.idx(c.x_m, c.y_m);
            let contour_ang = terrain.grad_y[ci].atan2(terrain.grad_x[ci])
                + FRAC_PI_2
                + rng.random_range(-0.14..0.14);
            farms.push(CityFarmPatch {
                polygon: poly,
                center: c,
                angle_rad: contour_ang,
                shade: rng.random::<f32>(),
            });
        }
    }
    farms
}

/// Watabou v0.11.4-inspired organic hillside woodland blobs & inner-cliff groves (`beds = []`):
/// grows 5-9 tightly-overlapping scalloped forest masses on hillsides and quiet riverbanks
/// (fusing via double-stroke canopy union with ZERO polka-dot grid artifacts!) and tucks lush
/// cliffside trees onto any unbuildable steep rock shoulder enclosed inside a fortress wall.
#[allow(clippy::too_many_arguments)]
fn build_hillside_and_cliff_woodlands(
    complex: &SharedWardComplex,
    boundary: &CityBoundaryConditions,
    wall_chains: &[CityWallChain],
    landmarks: &[CityLandmark],
    existing_parks: &[CityParkPatch],
    buildings: &[CityBuildingFootprint],
    farms: &[CityFarmPatch],
    outer_roads: &[Vec<CityPoint2>],
    terrain: &TerrainView<'_>,
    rng: &mut ChaCha8Rng,
) -> Vec<CityParkPatch> {
    use crate::world::human::CultureArchetype;

    let target_groves: usize = match boundary.culture_archetype {
        Some(CultureArchetype::Nomadic) => 3,
        Some(CultureArchetype::Woodland) => 9,
        Some(CultureArchetype::Highland) => 8,
        Some(CultureArchetype::Riverine | CultureArchetype::Lacustrine) => 7,
        Some(CultureArchetype::Maritime | CultureArchetype::Agrarian) => 6,
        None => 6,
    };

    let main_wall_poly: Option<&[CityPoint2]> = wall_chains
        .first()
        .map(|c| c.points.as_slice())
        .filter(|pts| pts.len() >= 4);

    let inner_ward_polys: Vec<(CityPoint2, Vec<CityPoint2>)> = (0..complex.wards.len())
        .filter(|&wid| complex.wards[wid].archetype.is_inner())
        .map(|wid| (complex.wards[wid].centroid, complex.ward_polygon(wid)))
        .collect();

    let mut inner_cliff_trees: Vec<(CityPoint2, f32)> = Vec::new();

    // 1. Inner-city unbuildable steep rock shoulders (e.g. hillside below Kosdos citadel):
    //    tuck tightly-overlapping cliffside trees onto steep unbuilt pockets inside the wall.
    let inner_step = 9.5_f32;
    let mut y = 24.0_f32;
    while y < terrain.world_h - 24.0 {
        let mut x = 24.0_f32;
        while x < terrain.world_w - 24.0 {
            let cand = CityPoint2::new(
                x + rng.random_range(-3.0..3.0),
                y + rng.random_range(-3.0..3.0),
            );
            let ti = terrain.idx(cand.x_m, cand.y_m);
            if terrain.surface[ti] == CitySurfaceKind::DryLand
                && terrain.slope_deg[ti] > 16.0
                && terrain.dist_water_m[ti] >= 6.0
                && main_wall_poly.is_some_and(|w| point_in_polygon(cand, w))
            {
                let clear_of_urban = buildings.iter().all(|b| b.center.distance_to(cand) >= 7.2)
                    && landmarks.iter().all(|lm| {
                        lm.parts.iter().all(|part| !point_in_polygon(cand, part))
                            && (lm.kind != CityLandmarkKind::Plaza
                                || !point_in_polygon(cand, &lm.polygon))
                    })
                    && existing_parks
                        .iter()
                        .all(|pk| pk.beds.iter().all(|bed| !point_in_polygon(cand, bed)))
                    && wall_chains
                        .iter()
                        .all(|wc| dist_to_polyline(cand.x_m, cand.y_m, &wc.points) >= 3.2)
                    && inner_cliff_trees
                        .iter()
                        .all(|(p, _)| p.distance_to(cand) >= 4.4);
                if clear_of_urban {
                    let r = rng.random_range(4.2..6.8);
                    inner_cliff_trees.push((cand, r));
                }
            }
            x += inner_step;
        }
        y += inner_step;
    }

    // 2. Extramural hillside & riverbank organic woodland groves (compact billowing blobs, leaving
    //    generous open meadows, hillshade relief, and valley farmland around the city!).
    let is_valid_rural_tree = |cand: CityPoint2| -> bool {
        if cand.x_m < 14.0
            || cand.x_m > terrain.world_w - 14.0
            || cand.y_m < 14.0
            || cand.y_m > terrain.world_h - 14.0
        {
            return false;
        }
        let ti = terrain.idx(cand.x_m, cand.y_m);
        if terrain.surface[ti] != CitySurfaceKind::DryLand
            || terrain.dist_water_m[ti] < 7.0
            || main_wall_poly.is_some_and(|w| point_in_polygon(cand, w))
        {
            return false;
        }
        outer_roads
            .iter()
            .all(|r| dist_to_polyline(cand.x_m, cand.y_m, r) >= 16.0)
            && wall_chains
                .iter()
                .all(|wc| dist_to_polyline(cand.x_m, cand.y_m, &wc.points) >= 18.0)
            && buildings.iter().all(|b| b.center.distance_to(cand) >= 14.0)
            && farms
                .iter()
                .all(|f| f.center.distance_to(cand) > 78.0 || !point_in_polygon(cand, &f.polygon))
            && !inner_ward_polys
                .iter()
                .any(|(c, poly)| c.distance_to(cand) < 85.0 && point_in_polygon(cand, poly))
    };

    // Score candidate grove anchors across outer hillsides and quiet riverbanks.
    let mut anchors: Vec<(CityPoint2, f32)> = Vec::new();
    let probe_step = 44.0_f32;
    let mut py = 36.0_f32;
    while py < terrain.world_h - 36.0 {
        let mut px = 36.0_f32;
        while px < terrain.world_w - 36.0 {
            let cand = CityPoint2::new(
                px + rng.random_range(-14.0..14.0),
                py + rng.random_range(-14.0..14.0),
            );
            if is_valid_rural_tree(cand) {
                let ti = terrain.idx(cand.x_m, cand.y_m);
                let slope = terrain.slope_deg[ti];
                let score = (slope * 0.45).min(12.0)
                    + if terrain.dist_water_m[ti] < 36.0 {
                        3.5
                    } else {
                        0.0
                    }
                    + rng.random_range(0.0..6.5);
                anchors.push((cand, score));
            }
            px += probe_step;
        }
        py += probe_step;
    }
    anchors.sort_by(|a, b| b.1.total_cmp(&a.1));

    let mut chosen_centers: Vec<CityPoint2> = Vec::new();
    let min_grove_sep = (terrain.world_w * 0.14).clamp(115.0, 175.0);
    for (pt, _) in anchors {
        if chosen_centers.len() >= target_groves {
            break;
        }
        if chosen_centers
            .iter()
            .all(|c| c.distance_to(pt) >= min_grove_sep)
        {
            chosen_centers.push(pt);
        }
    }

    let mut out = Vec::new();
    if !inner_cliff_trees.is_empty() {
        out.push(CityParkPatch {
            beds: Vec::new(),
            trees: inner_cliff_trees,
        });
    }

    // Grow each grove as an organic multi-lobe cluster of heavily overlapping canopies (`40-55%`
    // overlap so double-stroke union fuses them into cohesive hand-inked forest silhouettes!).
    for center in chosen_centers {
        let mut grove: Vec<(CityPoint2, f32)> = Vec::new();
        let target_n = rng.random_range(16..34);
        let major_ang = rng.random_range(0.0..TAU);
        let elong = rng.random_range(1.15..1.65);
        let (ca, sa) = (major_ang.cos(), major_ang.sin());
        grove.push((center, rng.random_range(9.5..13.5)));

        let mut attempts = 0usize;
        while grove.len() < target_n && attempts < target_n * 14 {
            attempts += 1;
            let (parent, pr) = grove[rng.random_range(0..grove.len())];
            let a = rng.random_range(0.0..TAU);
            let step = rng.random_range(pr * 0.58..pr * 1.12);
            let lx = a.cos() * step * elong;
            let ly = a.sin() * step;
            let cand = CityPoint2::new(
                parent.x_m + lx * ca - ly * sa,
                parent.y_m + lx * sa + ly * ca,
            );
            if cand.distance_to(center) > 95.0 {
                continue;
            }
            let r = rng.random_range(7.2..12.8);
            if grove
                .iter()
                .all(|(p, or)| p.distance_to(cand) >= (r + *or) * 0.42)
                && is_valid_rural_tree(cand)
            {
                grove.push((cand, r));
            }
        }
        if grove.len() >= 5 {
            out.push(CityParkPatch {
                beds: Vec::new(),
                trees: grove,
            });
        }
    }
    out
}

fn rasterize_ward_urban_distance(
    complex: &SharedWardComplex,
    plaza_center: CityPoint2,
    inner_radius: f32,
    terrain: &TerrainView<'_>,
) -> Vec<f32> {
    let mut out = vec![inner_radius * 2.2; terrain.gw * terrain.gh];
    for gy in 0..terrain.gh {
        for gx in 0..terrain.gw {
            let idx = gy * terrain.gw + gx;
            if terrain.surface[idx].is_water() {
                continue;
            }
            let wx = (gx as f32 + 0.5) * terrain.cell_m;
            let wy = (gy as f32 + 0.5) * terrain.cell_m;
            out[idx] = (wx - plaza_center.x_m)
                .hypot(wy - plaza_center.y_m)
                .max(inner_radius * 1.06);
        }
    }
    for wid in 0..complex.wards.len() {
        let arch = complex.wards[wid].archetype;
        if !arch.is_inner() && arch != WardArchetype::GateSuburb {
            continue;
        }
        let poly = complex.ward_polygon(wid);
        let (min_x, max_x, min_y, max_y) = poly_bounds(&poly);
        let gx0 =
            ((min_x / terrain.cell_m).floor() as isize).clamp(0, terrain.gw as isize - 1) as usize;
        let gx1 =
            ((max_x / terrain.cell_m).ceil() as isize).clamp(0, terrain.gw as isize - 1) as usize;
        let gy0 =
            ((min_y / terrain.cell_m).floor() as isize).clamp(0, terrain.gh as isize - 1) as usize;
        let gy1 =
            ((max_y / terrain.cell_m).ceil() as isize).clamp(0, terrain.gh as isize - 1) as usize;
        for gy in gy0..=gy1 {
            for gx in gx0..=gx1 {
                let idx = gy * terrain.gw + gx;
                if terrain.surface[idx].is_water() {
                    continue;
                }
                let p = CityPoint2::new(
                    (gx as f32 + 0.5) * terrain.cell_m,
                    (gy as f32 + 0.5) * terrain.cell_m,
                );
                if point_in_polygon(p, &poly) {
                    let d = p.distance_to(plaza_center);
                    out[idx] = if arch.is_inner() {
                        d.min(inner_radius * 0.94)
                    } else {
                        d.clamp(inner_radius * 1.04, inner_radius * 1.42)
                    };
                }
            }
        }
    }
    out
}

// ============================================================================
// Pure Convex Geometry & Helpers
// ============================================================================

#[inline]
fn edge_key(u: usize, v: usize) -> (usize, usize) {
    if u < v {
        (u, v)
    } else {
        (v, u)
    }
}

#[inline]
fn normal_rand(rng: &mut ChaCha8Rng) -> f32 {
    // Watabou `Random.normal()`: triangular-bell distribution in `0.0..1.0` centered at `0.5`.
    (rng.random::<f32>() + rng.random::<f32>() + rng.random::<f32>()) / 3.0
}

#[inline]
fn norm2(x: f32, y: f32) -> (f32, f32) {
    let l = x.hypot(y);
    if l > 1e-6 {
        (x / l, y / l)
    } else {
        (1.0, 0.0)
    }
}

#[inline]
fn wrap_angle(a: f32) -> f32 {
    let mut r = (a + PI).rem_euclid(TAU) - PI;
    if r < -PI {
        r += TAU;
    }
    r
}

#[inline]
pub(super) fn angle_diff(a: f32, b: f32) -> f32 {
    wrap_angle(a - b).abs()
}

fn intern_welded_vertex(
    vertices: &mut Vec<CityPoint2>,
    buckets: &mut HashMap<(i32, i32), Vec<usize>>,
    p: CityPoint2,
    weld_tol: f32,
) -> usize {
    let bx = (p.x_m / weld_tol).floor() as i32;
    let by = (p.y_m / weld_tol).floor() as i32;
    for dy in -1..=1 {
        for dx in -1..=1 {
            if let Some(list) = buckets.get(&(bx + dx, by + dy)) {
                for &vid in list {
                    if vertices[vid].distance_to(p) <= weld_tol {
                        return vid;
                    }
                }
            }
        }
    }
    let id = vertices.len();
    vertices.push(p);
    buckets.entry((bx, by)).or_default().push(id);
    id
}

fn signed_area(poly: &[CityPoint2]) -> f32 {
    let n = poly.len();
    if n < 3 {
        return 0.0;
    }
    let mut s = 0.0_f32;
    for i in 0..n {
        let a = poly[i];
        let b = poly[(i + 1) % n];
        s += a.x_m * b.y_m - b.x_m * a.y_m;
    }
    s * 0.5
}

fn ensure_positive_winding(poly: &mut [CityPoint2]) {
    if signed_area(poly) < 0.0 {
        poly.reverse();
    }
}

fn polygon_area_and_centroid(poly: &[CityPoint2]) -> (f32, CityPoint2) {
    let n = poly.len();
    if n < 3 {
        return (
            0.0,
            poly.first().copied().unwrap_or(CityPoint2::new(0.0, 0.0)),
        );
    }
    let mut a2 = 0.0_f32;
    let mut cx = 0.0_f32;
    let mut cy = 0.0_f32;
    for i in 0..n {
        let p0 = poly[i];
        let p1 = poly[(i + 1) % n];
        let cross = p0.x_m * p1.y_m - p1.x_m * p0.y_m;
        a2 += cross;
        cx += (p0.x_m + p1.x_m) * cross;
        cy += (p0.y_m + p1.y_m) * cross;
    }
    if a2.abs() < 1e-4 {
        let mut sx = 0.0_f32;
        let mut sy = 0.0_f32;
        for p in poly {
            sx += p.x_m;
            sy += p.y_m;
        }
        return (0.0, CityPoint2::new(sx / n as f32, sy / n as f32));
    }
    (a2 * 0.5, CityPoint2::new(cx / (3.0 * a2), cy / (3.0 * a2)))
}

fn polygon_compactness(poly: &[CityPoint2], abs_area: f32) -> f32 {
    if poly.len() < 3 || abs_area <= 0.0 {
        return 0.0;
    }
    let mut perim = 0.0_f32;
    for i in 0..poly.len() {
        perim += poly[i].distance_to(poly[(i + 1) % poly.len()]);
    }
    if perim <= 1e-4 {
        0.0
    } else {
        (4.0 * PI * abs_area / (perim * perim)).clamp(0.0, 1.0)
    }
}

fn is_nearly_convex(poly: &[CityPoint2]) -> bool {
    let n = poly.len();
    if n < 3 {
        return false;
    }
    for i in 0..n {
        let a = poly[(i + n - 1) % n];
        let b = poly[i];
        let c = poly[(i + 1) % n];
        let cross = (b.x_m - a.x_m) * (c.y_m - b.y_m) - (b.y_m - a.y_m) * (c.x_m - b.x_m);
        if cross < -25.0 {
            return false;
        }
    }
    true
}

/// Allows sweeping inward boulevard curvature (up to ~31 deg reflex turn per vertex) while
/// rejecting sharp concave kinks or inverted vertices. Supported by miter-based `inset_polygon_per_edge`.
fn is_gently_curved(poly: &[CityPoint2]) -> bool {
    let n = poly.len();
    if n < 3 {
        return false;
    }
    for i in 0..n {
        let a = poly[(i + n - 1) % n];
        let b = poly[i];
        let c = poly[(i + 1) % n];
        let l1 = a.distance_to(b);
        let l2 = b.distance_to(c);
        if l1 < 2.0 || l2 < 2.0 {
            return false;
        }
        let cross = (b.x_m - a.x_m) * (c.y_m - b.y_m) - (b.y_m - a.y_m) * (c.x_m - b.x_m);
        let sin_ang = cross / (l1 * l2);
        if sin_ang < -0.52 {
            return false;
        }
    }
    true
}

fn polygon_self_intersects(poly: &[CityPoint2]) -> bool {
    let n = poly.len();
    if n < 4 {
        return false;
    }
    for i in 0..n {
        let a = poly[i];
        let b = poly[(i + 1) % n];
        for j in (i + 2)..n {
            if i == 0 && j == n - 1 {
                continue;
            }
            let c = poly[j];
            let d = poly[(j + 1) % n];
            if segments_strictly_intersect(a, b, c, d) {
                return true;
            }
        }
    }
    false
}

fn segments_strictly_intersect(a: CityPoint2, b: CityPoint2, c: CityPoint2, d: CityPoint2) -> bool {
    let cross = |p: CityPoint2, q: CityPoint2, r: CityPoint2| -> f32 {
        (q.x_m - p.x_m) * (r.y_m - p.y_m) - (q.y_m - p.y_m) * (r.x_m - p.x_m)
    };
    let d1 = cross(a, b, c);
    let d2 = cross(a, b, d);
    let d3 = cross(c, d, a);
    let d4 = cross(c, d, b);
    ((d1 > 1e-3 && d2 < -1e-3) || (d1 < -1e-3 && d2 > 1e-3))
        && ((d3 > 1e-3 && d4 < -1e-3) || (d3 < -1e-3 && d4 > 1e-3))
}

fn is_needle_sliver(poly: &[CityPoint2]) -> bool {
    is_needle_sliver_with(poly, 2.2, 5.2)
}

fn is_needle_sliver_with(poly: &[CityPoint2], min_side_m: f32, max_aspect: f32) -> bool {
    let obb = compute_min_area_obb(poly);
    let min_side = obb.half_w.min(obb.half_h) * 2.0;
    let max_side = obb.half_w.max(obb.half_h) * 2.0;
    min_side < min_side_m || max_side / min_side.max(0.1) > max_aspect
}

fn poly_bounds(poly: &[CityPoint2]) -> (f32, f32, f32, f32) {
    let mut min_x = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for p in poly {
        min_x = min_x.min(p.x_m);
        max_x = max_x.max(p.x_m);
        min_y = min_y.min(p.y_m);
        max_y = max_y.max(p.y_m);
    }
    (min_x, max_x, min_y, max_y)
}

fn point_in_polygon(p: CityPoint2, poly: &[CityPoint2]) -> bool {
    if poly.len() < 3 {
        return false;
    }
    let mut inside = false;
    let mut j = poly.len() - 1;
    for i in 0..poly.len() {
        let a = poly[i];
        let b = poly[j];
        if (a.y_m > p.y_m) != (b.y_m > p.y_m) {
            let x_int = a.x_m + (p.y_m - a.y_m) * (b.x_m - a.x_m) / (b.y_m - a.y_m);
            if p.x_m < x_int {
                inside = !inside;
            }
        }
        j = i;
    }
    inside
}

fn polygon_all_buildable(
    poly: &[CityPoint2],
    parent: &[CityPoint2],
    terrain: &TerrainView<'_>,
    min_water_m: f32,
) -> bool {
    poly.len() >= 3
        && poly
            .iter()
            .all(|&p| point_in_polygon(p, parent) && terrain.is_dry_buildable(p, min_water_m))
}

fn oriented_rect(
    center: CityPoint2,
    ux: f32,
    uy: f32,
    half_w: f32,
    half_h: f32,
) -> Vec<CityPoint2> {
    let vx = -uy;
    let vy = ux;
    let mut pts = vec![
        CityPoint2::new(
            center.x_m - ux * half_w - vx * half_h,
            center.y_m - uy * half_w - vy * half_h,
        ),
        CityPoint2::new(
            center.x_m + ux * half_w - vx * half_h,
            center.y_m + uy * half_w - vy * half_h,
        ),
        CityPoint2::new(
            center.x_m + ux * half_w + vx * half_h,
            center.y_m + uy * half_w + vy * half_h,
        ),
        CityPoint2::new(
            center.x_m - ux * half_w + vx * half_h,
            center.y_m - uy * half_w + vy * half_h,
        ),
    ];
    ensure_positive_winding(&mut pts);
    pts
}

fn regular_polygon(center: CityPoint2, radius_m: f32, sides: usize) -> Vec<CityPoint2> {
    (0..sides)
        .map(|i| {
            let a = (i as f32 / sides as f32) * TAU;
            CityPoint2::new(
                center.x_m + a.cos() * radius_m,
                center.y_m + a.sin() * radius_m,
            )
        })
        .collect()
}

/// Exact Sutherland-Hodgman half-plane clip: keeps points with `dot(p - origin, normal) >= 0`.
fn clip_convex_half_plane(
    poly: &[CityPoint2],
    origin: CityPoint2,
    normal: (f32, f32),
) -> Vec<CityPoint2> {
    let n = poly.len();
    if n < 3 {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(n + 1);
    let mut prev = poly[n - 1];
    let mut prev_d = (prev.x_m - origin.x_m) * normal.0 + (prev.y_m - origin.y_m) * normal.1;
    for &curr in poly {
        let curr_d = (curr.x_m - origin.x_m) * normal.0 + (curr.y_m - origin.y_m) * normal.1;
        let prev_in = prev_d >= -1e-4;
        let curr_in = curr_d >= -1e-4;
        if curr_in != prev_in {
            let denom = prev_d - curr_d;
            if denom.abs() > 1e-6 {
                let t = (prev_d / denom).clamp(0.0, 1.0);
                out.push(CityPoint2::new(
                    prev.x_m + (curr.x_m - prev.x_m) * t,
                    prev.y_m + (curr.y_m - prev.y_m) * t,
                ));
            }
        }
        if curr_in {
            out.push(curr);
        }
        prev = curr;
        prev_d = curr_d;
    }
    dedup_polygon(&mut out);
    if out.len() >= 3 {
        ensure_positive_winding(&mut out);
    }
    out
}

fn dedup_polygon(poly: &mut Vec<CityPoint2>) {
    if poly.len() < 2 {
        return;
    }
    let mut clean = Vec::with_capacity(poly.len());
    for &p in poly.iter() {
        if clean
            .last()
            .is_none_or(|last: &CityPoint2| last.distance_to(p) > 0.12)
        {
            clean.push(p);
        }
    }
    if clean.len() >= 2 && clean.first().unwrap().distance_to(*clean.last().unwrap()) <= 0.12 {
        clean.pop();
    }
    *poly = clean;
}

fn cut_convex_with_gap(
    poly: &[CityPoint2],
    p_mid: CityPoint2,
    dir: (f32, f32),
    gap: f32,
) -> (Vec<CityPoint2>, Vec<CityPoint2>) {
    let (dx, dy) = norm2(dir.0, dir.1);
    let nx = -dy;
    let ny = dx;
    let half_gap = gap * 0.5;
    let o1 = CityPoint2::new(p_mid.x_m + nx * half_gap, p_mid.y_m + ny * half_gap);
    let o2 = CityPoint2::new(p_mid.x_m - nx * half_gap, p_mid.y_m - ny * half_gap);
    let h1 = clip_convex_half_plane(poly, o1, (nx, ny));
    let h2 = clip_convex_half_plane(poly, o2, (-nx, -ny));
    (h1, h2)
}

fn inset_uniform_convex(poly: &[CityPoint2], d: f32) -> Vec<CityPoint2> {
    let insets = vec![d; poly.len()];
    inset_convex_per_edge(poly, &insets)
}

/// Removes micro-edges, 180-degree hairpin spikes, and tiny corner self-intersection bowties
/// (keeping the largest positive-area simple loop) while preserving per-edge inset alignment.
fn clean_simple_polygon_with_insets(
    poly: &[CityPoint2],
    edge_insets: &[f32],
) -> (Vec<CityPoint2>, Vec<f32>) {
    let m = poly.len();
    if m < 3 || m != edge_insets.len() {
        return (Vec::new(), Vec::new());
    }
    let mut pts = poly.to_vec();
    let mut ins = edge_insets.to_vec();
    if signed_area(&pts) < 0.0 {
        pts.reverse();
        let mut remapped = vec![0.0_f32; m];
        for i in 0..m {
            remapped[i] = edge_insets[(2 * m - 2 - i) % m];
        }
        ins = remapped;
    }

    // 1. Untangle any small corner bowtie by splitting at the crossing and keeping the larger loop.
    for _pass in 0..4 {
        let n = pts.len();
        if n < 4 {
            break;
        }
        let mut hit: Option<(usize, usize, CityPoint2)> = None;
        'outer: for i in 0..n {
            let a = pts[i];
            let b = pts[(i + 1) % n];
            for j in (i + 2)..n {
                if i == 0 && j == n - 1 {
                    continue;
                }
                let c = pts[j];
                let d = pts[(j + 1) % n];
                if let Some(ix) = segment_strict_intersection_point(a, b, c, d) {
                    hit = Some((i, j, ix));
                    break 'outer;
                }
            }
        }
        let Some((i, j, ix)) = hit else {
            break;
        };
        // Loop A: ix -> pts[i+1..=j]
        let mut pts_a = Vec::with_capacity(j - i + 1);
        let mut ins_a = Vec::with_capacity(j - i + 1);
        pts_a.push(ix);
        ins_a.push(ins[i]);
        for k in (i + 1)..=j {
            pts_a.push(pts[k]);
            ins_a.push(ins[k]);
        }
        // Loop B: ix -> pts[j+1..n] -> pts[0..=i]
        let mut pts_b = Vec::with_capacity(n - (j - i) + 1);
        let mut ins_b = Vec::with_capacity(n - (j - i) + 1);
        pts_b.push(ix);
        ins_b.push(ins[j]);
        for k in (j + 1)..n {
            pts_b.push(pts[k]);
            ins_b.push(ins[k]);
        }
        for k in 0..=i {
            pts_b.push(pts[k]);
            ins_b.push(ins[k]);
        }
        let area_a = signed_area(&pts_a);
        let area_b = signed_area(&pts_b);
        if area_a >= area_b && pts_a.len() >= 3 {
            pts = pts_a;
            ins = ins_a;
        } else if pts_b.len() >= 3 {
            pts = pts_b;
            ins = ins_b;
        } else {
            break;
        }
    }

    // 2. Collapse micro-edges (< 1.8 m) and sharp hairpin spikes (turn > 160 deg) that would
    //    pinch any inward offset into a self-intersection.
    for _pass in 0..8 {
        let n = pts.len();
        if n < 4 {
            break;
        }
        let mut remove_idx: Option<usize> = None;
        for i in 0..n {
            let prev = pts[(i + n - 1) % n];
            let curr = pts[i];
            let next = pts[(i + 1) % n];
            let l1 = prev.distance_to(curr);
            let l2 = curr.distance_to(next);
            if l1 < 1.8 || l2 < 1.8 {
                remove_idx = Some(i);
                break;
            }
            let d1 = ((curr.x_m - prev.x_m) / l1, (curr.y_m - prev.y_m) / l1);
            let d2 = ((next.x_m - curr.x_m) / l2, (next.y_m - curr.y_m) / l2);
            if d1.0 * d2.0 + d1.1 * d2.1 < -0.94 {
                remove_idx = Some(i);
                break;
            }
        }
        let Some(ri) = remove_idx else {
            break;
        };
        let prev_i = (ri + n - 1) % n;
        ins[prev_i] = ins[prev_i].max(ins[ri]);
        pts.remove(ri);
        ins.remove(ri);
    }

    (pts, ins)
}

fn segment_strict_intersection_point(
    a: CityPoint2,
    b: CityPoint2,
    c: CityPoint2,
    d: CityPoint2,
) -> Option<CityPoint2> {
    if !segments_strictly_intersect(a, b, c, d) {
        return None;
    }
    let rx = b.x_m - a.x_m;
    let ry = b.y_m - a.y_m;
    let sx = d.x_m - c.x_m;
    let sy = d.y_m - c.y_m;
    let denom = rx * sy - ry * sx;
    if denom.abs() < 1e-5 {
        return None;
    }
    let t = (((c.x_m - a.x_m) * sy - (c.y_m - a.y_m) * sx) / denom).clamp(0.0, 1.0);
    Some(CityPoint2::new(a.x_m + rx * t, a.y_m + ry * t))
}

/// Watabou-style per-edge miter inset (`Polygon.hx` `inset`) that preserves BOTH convex outer
/// bends and gently concave inner curved-boulevard frontages without chord chopping!
fn inset_polygon_per_edge(poly: &[CityPoint2], edge_insets: &[f32]) -> Vec<CityPoint2> {
    let (clean_poly, clean_ins) = clean_simple_polygon_with_insets(poly, edge_insets);
    if clean_poly.len() < 3 {
        return Vec::new();
    }
    if let Some(res) = inset_polygon_miter_core(&clean_poly, &clean_ins) {
        return res;
    }
    // Progressive inset scaling preserves concave waterfront & curved-boulevard blocks cleanly
    // instead of falling back to global half-plane clipping (which chops off concave lobes!).
    for &scale in &[0.78_f32, 0.58, 0.42, 0.28] {
        let scaled: Vec<f32> = clean_ins.iter().map(|&d| d * scale).collect();
        if let Some(res) = inset_polygon_miter_core(&clean_poly, &scaled) {
            return res;
        }
    }
    for &scale in &[0.82_f32, 0.62, 0.44, 0.28, 0.16] {
        let scaled: Vec<f32> = clean_ins.iter().map(|&d| d * scale).collect();
        if let Some(res) = inset_polygon_bisector_fallback(&clean_poly, &scaled) {
            return res;
        }
    }
    if is_nearly_convex(&clean_poly) {
        inset_convex_per_edge(&clean_poly, &clean_ins)
    } else {
        Vec::new()
    }
}

fn inset_polygon_miter_core(poly: &[CityPoint2], edge_insets: &[f32]) -> Option<Vec<CityPoint2>> {
    let m = poly.len();
    if m < 3 || m != edge_insets.len() {
        return None;
    }
    // Verify positive winding (swap insets in lockstep if reversed).
    let mut pts = poly.to_vec();
    let mut ins = edge_insets.to_vec();
    if signed_area(&pts) < 0.0 {
        pts.reverse();
        let mut remapped = vec![0.0_f32; m];
        for i in 0..m {
            remapped[i] = edge_insets[(2 * m - 2 - i) % m];
        }
        ins = remapped;
    }

    // Build inward-offset line `(origin, dir, shift_end)` for every edge.
    let mut lines: Vec<(CityPoint2, (f32, f32), CityPoint2)> = Vec::with_capacity(m);
    for i in 0..m {
        let a = pts[i];
        let b = pts[(i + 1) % m];
        let len = a.distance_to(b);
        if len < 1e-4 {
            return None;
        }
        let ux = (b.x_m - a.x_m) / len;
        let uy = (b.y_m - a.y_m) / len;
        let nx = -uy;
        let ny = ux;
        let d = ins[i].max(0.0);
        let oa = CityPoint2::new(a.x_m + nx * d, a.y_m + ny * d);
        let ob = CityPoint2::new(b.x_m + nx * d, b.y_m + ny * d);
        lines.push((oa, (ux, uy), ob));
    }

    let mut out = Vec::with_capacity(m);
    for i in 0..m {
        let (p0, d0, e0) = lines[(i + m - 1) % m];
        let (p1, d1, _) = lines[i];
        let cross = d0.0 * d1.1 - d0.1 * d1.0;
        let q = if cross.abs() < 0.08 {
            CityPoint2::new((e0.x_m + p1.x_m) * 0.5, (e0.y_m + p1.y_m) * 0.5)
        } else {
            let rx = p1.x_m - p0.x_m;
            let ry = p1.y_m - p0.y_m;
            let t = (rx * d1.1 - ry * d1.0) / cross;
            let cand = CityPoint2::new(p0.x_m + d0.0 * t, p0.y_m + d0.1 * t);
            let max_d = ins[(i + m - 1) % m].max(ins[i]).max(1.5);
            if cand.distance_to(pts[i]) > max_d * 3.4 {
                CityPoint2::new((e0.x_m + p1.x_m) * 0.5, (e0.y_m + p1.y_m) * 0.5)
            } else {
                cand
            }
        };
        if !q.x_m.is_finite() || !q.y_m.is_finite() {
            return None;
        }
        out.push(q);
    }

    // Collapse any short subdivided edge that flipped direction during inward offset (maintaining
    // strict index alignment between `out`, `active_pts`, and `active_lines` even when wrapping).
    let mut active_pts = pts.clone();
    let mut active_lines = lines;
    for _collapse_pass in 0..10 {
        let cur_n = out.len();
        if cur_n < 4 {
            break;
        }
        let mut flipped_idx: Option<usize> = None;
        for i in 0..cur_n {
            let orig_a = active_pts[i];
            let orig_b = active_pts[(i + 1) % cur_n];
            let off_a = out[i];
            let off_b = out[(i + 1) % cur_n];
            let dot = (orig_b.x_m - orig_a.x_m) * (off_b.x_m - off_a.x_m)
                + (orig_b.y_m - orig_a.y_m) * (off_b.y_m - off_a.y_m);
            if dot <= 0.0 {
                flipped_idx = Some(i);
                break;
            }
        }
        let Some(fi) = flipped_idx else {
            break;
        };
        let prev_i = (fi + cur_n - 1) % cur_n;
        let next_i = (fi + 1) % cur_n;
        let (p0, d0, e0) = active_lines[prev_i];
        let (p1, d1, _) = active_lines[next_i];
        let cross = d0.0 * d1.1 - d0.1 * d1.0;
        let merged = if cross.abs() < 0.08 {
            CityPoint2::new(
                (out[fi].x_m + out[next_i].x_m) * 0.5,
                (out[fi].y_m + out[next_i].y_m) * 0.5,
            )
        } else {
            let rx = p1.x_m - p0.x_m;
            let ry = p1.y_m - p0.y_m;
            let t = (rx * d1.1 - ry * d1.0) / cross;
            let cand = CityPoint2::new(p0.x_m + d0.0 * t, p0.y_m + d0.1 * t);
            if cand.x_m.is_finite() && cand.y_m.is_finite() && cand.distance_to(e0) < 42.0 {
                cand
            } else {
                CityPoint2::new(
                    (out[fi].x_m + out[next_i].x_m) * 0.5,
                    (out[fi].y_m + out[next_i].y_m) * 0.5,
                )
            }
        };
        if next_i == 0 {
            out[0] = merged;
            out.pop();
            active_pts.pop();
            active_lines.pop();
        } else {
            out[fi] = merged;
            out.remove(next_i);
            active_pts.remove(next_i);
            active_lines.remove(fi);
        }
    }

    let orig_area = signed_area(&pts).abs();
    let new_area = signed_area(&out);
    if out.len() < 3
        || new_area < 36.0
        || new_area > orig_area * 1.02
        || polygon_self_intersects(&out)
    {
        return None;
    }
    Some(out)
}

fn inset_polygon_bisector_fallback(
    poly: &[CityPoint2],
    edge_insets: &[f32],
) -> Option<Vec<CityPoint2>> {
    let m = poly.len();
    if m < 3 || m != edge_insets.len() {
        return None;
    }
    let mut pts = poly.to_vec();
    let mut ins = edge_insets.to_vec();
    if signed_area(&pts) < 0.0 {
        pts.reverse();
        let mut remapped = vec![0.0_f32; m];
        for i in 0..m {
            remapped[i] = edge_insets[(2 * m - 2 - i) % m];
        }
        ins = remapped;
    }
    let mut out = Vec::with_capacity(m);
    for i in 0..m {
        let prev = pts[(i + m - 1) % m];
        let curr = pts[i];
        let next = pts[(i + 1) % m];
        let l1 = prev.distance_to(curr).max(1e-3);
        let l2 = curr.distance_to(next).max(1e-3);
        let n1 = (-(curr.y_m - prev.y_m) / l1, (curr.x_m - prev.x_m) / l1);
        let n2 = (-(next.y_m - curr.y_m) / l2, (next.x_m - curr.x_m) / l2);
        let (bx, by) = norm2(n1.0 + n2.0, n1.1 + n2.1);
        let d = ((ins[(i + m - 1) % m] + ins[i]) * 0.5).min(l1.min(l2) * 0.35);
        out.push(CityPoint2::new(curr.x_m + bx * d, curr.y_m + by * d));
    }
    let orig_area = signed_area(&pts).abs();
    let new_area = signed_area(&out);
    if new_area < 36.0 || new_area > orig_area * 1.02 || polygon_self_intersects(&out) {
        None
    } else {
        Some(out)
    }
}

fn inset_convex_per_edge(poly: &[CityPoint2], edge_insets: &[f32]) -> Vec<CityPoint2> {
    let m = poly.len();
    if m < 3 || m != edge_insets.len() {
        return Vec::new();
    }
    let mut pts = poly.to_vec();
    let mut ins = edge_insets.to_vec();
    if signed_area(&pts) < 0.0 {
        pts.reverse();
        let mut remapped = vec![0.0_f32; m];
        for i in 0..m {
            remapped[i] = edge_insets[(2 * m - 2 - i) % m];
        }
        ins = remapped;
    }
    let mut cur = pts.clone();
    for i in 0..m {
        let d = ins[i];
        if d <= 0.0 {
            continue;
        }
        let a = pts[i];
        let b = pts[(i + 1) % m];
        let len = a.distance_to(b);
        if len < 1e-4 {
            continue;
        }
        // Positive winding in screen space (`x` right, `y` down): inward normal is `(-dy/len, dx/len)`.
        let nx = -(b.y_m - a.y_m) / len;
        let ny = (b.x_m - a.x_m) / len;
        let origin = CityPoint2::new(a.x_m + nx * d, a.y_m + ny * d);
        cur = clip_convex_half_plane(&cur, origin, (nx, ny));
        if cur.len() < 3 {
            return Vec::new();
        }
    }
    cur
}

struct Obb2 {
    center: CityPoint2,
    ux: f32,
    uy: f32,
    half_w: f32,
    half_h: f32,
}

fn compute_min_area_obb(poly: &[CityPoint2]) -> Obb2 {
    let n = poly.len();
    let mut best_area = f32::INFINITY;
    let mut best = Obb2 {
        center: poly.first().copied().unwrap_or(CityPoint2::new(0.0, 0.0)),
        ux: 1.0,
        uy: 0.0,
        half_w: 1.0,
        half_h: 1.0,
    };
    for i in 0..n {
        let a = poly[i];
        let b = poly[(i + 1) % n];
        let len = a.distance_to(b);
        if len < 1e-4 {
            continue;
        }
        let ux = (b.x_m - a.x_m) / len;
        let uy = (b.y_m - a.y_m) / len;
        let vx = -uy;
        let vy = ux;
        let mut min_u = f32::INFINITY;
        let mut max_u = f32::NEG_INFINITY;
        let mut min_v = f32::INFINITY;
        let mut max_v = f32::NEG_INFINITY;
        for p in poly {
            let pu = p.x_m * ux + p.y_m * uy;
            let pv = p.x_m * vx + p.y_m * vy;
            min_u = min_u.min(pu);
            max_u = max_u.max(pu);
            min_v = min_v.min(pv);
            max_v = max_v.max(pv);
        }
        let area = (max_u - min_u) * (max_v - min_v);
        if area < best_area {
            best_area = area;
            let cu = (min_u + max_u) * 0.5;
            let cv = (min_v + max_v) * 0.5;
            best = Obb2 {
                center: CityPoint2::new(cu * ux + cv * vx, cu * uy + cv * vy),
                ux,
                uy,
                half_w: (max_u - min_u) * 0.5,
                half_h: (max_v - min_v) * 0.5,
            };
        }
    }
    best
}

fn compute_voronoi_polygons(
    seeds: &[CityPoint2],
    world_w: f32,
    world_h: f32,
) -> Vec<Vec<CityPoint2>> {
    let base = vec![
        CityPoint2::new(0.0, 0.0),
        CityPoint2::new(world_w, 0.0),
        CityPoint2::new(world_w, world_h),
        CityPoint2::new(0.0, world_h),
    ];
    let n = seeds.len();
    let mut order: Vec<(usize, f32)> = Vec::with_capacity(n);
    let mut out = Vec::with_capacity(n);

    for i in 0..n {
        let si = seeds[i];
        order.clear();
        for (j, &sj) in seeds.iter().enumerate() {
            if j != i {
                let d2 = (sj.x_m - si.x_m).powi(2) + (sj.y_m - si.y_m).powi(2);
                order.push((j, d2));
            }
        }
        order.sort_by(|a, b| a.1.total_cmp(&b.1));

        let mut poly = base.clone();
        for &(j, d2) in &order {
            if poly.len() < 3 {
                break;
            }
            let max_r2 = poly
                .iter()
                .map(|p| (p.x_m - si.x_m).powi(2) + (p.y_m - si.y_m).powi(2))
                .fold(0.0_f32, f32::max);
            if d2 > max_r2 * 4.02 {
                break;
            }
            let sj = seeds[j];
            let mid = CityPoint2::new((si.x_m + sj.x_m) * 0.5, (si.y_m + sj.y_m) * 0.5);
            let normal = norm2(si.x_m - sj.x_m, si.y_m - sj.y_m);
            poly = clip_convex_half_plane(&poly, mid, normal);
        }
        out.push(poly);
    }
    out
}

fn classify_patch_terrain(
    poly: &[CityPoint2],
    centroid: CityPoint2,
    terrain: &TerrainView<'_>,
) -> (WardTerrain, f32, f32, f32) {
    let mut samples = Vec::with_capacity(poly.len() * 2 + 1);
    samples.push(centroid);
    for i in 0..poly.len() {
        let a = poly[i];
        let b = poly[(i + 1) % poly.len()];
        samples.push(CityPoint2::new(
            (centroid.x_m + a.x_m) * 0.5,
            (centroid.y_m + a.y_m) * 0.5,
        ));
        samples.push(CityPoint2::new(
            (a.x_m + b.x_m) * 0.5,
            (a.y_m + b.y_m) * 0.5,
        ));
    }
    let mut water_n = 0usize;
    let mut cliff_n = 0usize;
    let mut elev_sum = 0.0_f32;
    let mut slope_sum = 0.0_f32;
    let mut min_dw = f32::INFINITY;

    for &p in &samples {
        let ti = terrain.idx(p.x_m, p.y_m);
        if terrain.surface[ti].is_water() {
            water_n += 1;
        }
        if terrain.slope_deg[ti] > CITY_PLAN_MAX_BUILDABLE_SLOPE_DEG {
            cliff_n += 1;
        }
        elev_sum += terrain.elevation_m[ti];
        slope_sum += terrain.slope_deg[ti];
        min_dw = min_dw.min(terrain.dist_water_m[ti]);
    }
    let total = samples.len().max(1) as f32;
    let mean_elev = elev_sum / total;
    let mean_slope = slope_sum / total;
    let c_idx = terrain.idx(centroid.x_m, centroid.y_m);
    let t_class = if terrain.surface[c_idx].is_water() || (water_n as f32 / total) > 0.34 {
        WardTerrain::Water
    } else if mean_slope > CITY_PLAN_MAX_BUILDABLE_SLOPE_DEG * 0.88
        || (cliff_n as f32 / total) > 0.30
    {
        WardTerrain::Cliff
    } else {
        WardTerrain::Buildable
    };
    (t_class, mean_elev, mean_slope, min_dw)
}

fn sample_edge_terrain(
    pa: CityPoint2,
    pb: CityPoint2,
    terrain: &TerrainView<'_>,
) -> (f32, f32, bool, bool) {
    let len = pa.distance_to(pb);
    let samples = 5usize;
    let mut slope_sum = 0.0_f32;
    let mut river_hit = false;
    let mut ocean_hit = false;
    for k in 0..samples {
        let t = (k as f32 + 0.5) / samples as f32;
        let p = CityPoint2::new(
            pa.x_m + (pb.x_m - pa.x_m) * t,
            pa.y_m + (pb.y_m - pa.y_m) * t,
        );
        let ti = terrain.idx(p.x_m, p.y_m);
        slope_sum += terrain.slope_deg[ti];
        match terrain.surface[ti] {
            CitySurfaceKind::River => river_hit = true,
            CitySurfaceKind::Ocean | CitySurfaceKind::Lake => ocean_hit = true,
            CitySurfaceKind::DryLand => {}
        }
    }
    (len, slope_sum / samples as f32, river_hit, ocean_hit)
}

fn stitch_closed_loops(directed: &[(usize, usize)]) -> Vec<Vec<usize>> {
    let mut next_map: HashMap<usize, Vec<usize>> = HashMap::new();
    for &(u, v) in directed {
        next_map.entry(u).or_default().push(v);
    }
    let mut used: HashSet<(usize, usize)> = HashSet::new();
    let mut loops = Vec::new();
    for &(start_u, start_v) in directed {
        if used.contains(&(start_u, start_v)) {
            continue;
        }
        let mut lp = vec![start_u];
        used.insert((start_u, start_v));
        let mut cur = start_v;
        let mut guard = 0usize;
        while cur != start_u && guard < 1_000 {
            guard += 1;
            lp.push(cur);
            let Some(nexts) = next_map.get(&cur) else {
                break;
            };
            let Some(&nxt) = nexts.iter().find(|&&v| !used.contains(&(cur, v))) else {
                break;
            };
            used.insert((cur, nxt));
            cur = nxt;
        }
        if cur == start_u && lp.len() >= 3 {
            loops.push(lp);
        }
    }
    loops
}

fn loop_perimeter(lp: &[usize], vertices: &[CityPoint2]) -> f32 {
    let n = lp.len();
    if n < 2 {
        return 0.0;
    }
    (0..n)
        .map(|i| vertices[lp[i]].distance_to(vertices[lp[(i + 1) % n]]))
        .sum()
}

fn dist_to_polyline(px: f32, py: f32, pts: &[CityPoint2]) -> f32 {
    let mut best = f32::INFINITY;
    for w in pts.windows(2) {
        let a = w[0];
        let b = w[1];
        let dx = b.x_m - a.x_m;
        let dy = b.y_m - a.y_m;
        let l2 = dx * dx + dy * dy;
        let t = if l2 > 1e-6 {
            (((px - a.x_m) * dx + (py - a.y_m) * dy) / l2).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let cx = a.x_m + dx * t;
        let cy = a.y_m + dy * t;
        best = best.min((px - cx).hypot(py - cy));
    }
    best
}

fn compass_8_zh(angle_rad: f32) -> &'static str {
    let deg = angle_rad.to_degrees().rem_euclid(360.0);
    if !(22.5..337.5).contains(&deg) {
        "东"
    } else if deg < 67.5 {
        "东南"
    } else if deg < 112.5 {
        "南"
    } else if deg < 157.5 {
        "西南"
    } else if deg < 202.5 {
        "西"
    } else if deg < 247.5 {
        "西北"
    } else if deg < 292.5 {
        "北"
    } else {
        "东北"
    }
}

fn compass_4_zh(angle_rad: f32) -> &'static str {
    let deg = angle_rad.to_degrees().rem_euclid(360.0);
    if !(45.0..315.0).contains(&deg) {
        "东"
    } else if deg < 135.0 {
        "南"
    } else if deg < 225.0 {
        "西"
    } else {
        "北"
    }
}

fn ward_archetype_to_district_zone(archetype: WardArchetype) -> Option<CityBuildingZone> {
    match archetype {
        WardArchetype::Merchant => Some(CityBuildingZone::Merchant),
        WardArchetype::Craftsmen => Some(CityBuildingZone::Craftsmen),
        WardArchetype::Patriciate => Some(CityBuildingZone::Patriciate),
        WardArchetype::Administration => Some(CityBuildingZone::Administration),
        WardArchetype::Military => Some(CityBuildingZone::Military),
        WardArchetype::Slum => Some(CityBuildingZone::Slum),
        WardArchetype::Dockside => Some(CityBuildingZone::Dockside),
        WardArchetype::GateSuburb => Some(CityBuildingZone::Suburb),
        WardArchetype::Market
        | WardArchetype::Castle
        | WardArchetype::Cathedral
        | WardArchetype::Park
        | WardArchetype::Farmstead
        | WardArchetype::Wild
        | WardArchetype::Water
        | WardArchetype::Cliff => None,
    }
}

struct DistrictCluster {
    zone: CityBuildingZone,
    is_inner: bool,
    wards: Vec<usize>,
}

/// Clusters contiguous functional urban wards and populated gate suburbs into named
/// [`CityDistrict`] quarters with guaranteed interior anchors and deterministic, non-duplicate
/// Chinese names grounded in geography, urban archetype, and M4 culture.
#[allow(clippy::too_many_arguments)]
fn build_city_districts(
    complex: &SharedWardComplex,
    boundary: &CityBoundaryConditions,
    plaza_center: CityPoint2,
    citadel_ward: Option<usize>,
    temple_ward: Option<usize>,
    buildings: &[CityBuildingFootprint],
    bridges: &[CityBridgeSegment],
    terrain: &TerrainView<'_>,
) -> Vec<CityDistrict> {
    let n_wards = complex.wards.len();

    // Special case: Nomadic camps group inner tent rings into central + directional camp quarters.
    if boundary.morphology == CityMorphology::NomadicCamp {
        let mut inner_wards: Vec<usize> = (0..n_wards)
            .filter(|&wid| complex.wards[wid].archetype.is_inner())
            .collect();
        if inner_wards.is_empty() {
            return Vec::new();
        }
        inner_wards.sort_by(|&a, &b| {
            let da = complex.wards[a].centroid.distance_to(plaza_center);
            let db = complex.wards[b].centroid.distance_to(plaza_center);
            da.total_cmp(&db).then_with(|| a.cmp(&b))
        });
        let core_n = (inner_wards.len() / 3).clamp(1, 3);
        let mut buckets: BTreeMap<&'static str, Vec<usize>> = BTreeMap::new();
        for (rank, wid) in inner_wards.into_iter().enumerate() {
            let key = if rank < core_n {
                "中帐王营"
            } else {
                let c = complex.wards[wid].centroid;
                match compass_4_zh((c.y_m - plaza_center.y_m).atan2(c.x_m - plaza_center.x_m)) {
                    "东" => "东牧营",
                    "南" => "南牧营",
                    "西" => "西牧营",
                    _ => "北牧营",
                }
            };
            buckets.entry(key).or_default().push(wid);
        }
        let mut districts = Vec::new();
        for (name, wards) in buckets {
            if let Some(d) = finalize_district_cluster(
                complex,
                &wards,
                CityBuildingZone::NomadTent,
                true,
                name.to_owned(),
            ) {
                districts.push(d);
            }
        }
        districts.sort_by(|a, b| {
            b.radius_m
                .total_cmp(&a.radius_m)
                .then_with(|| a.name_zh.cmp(&b.name_zh))
        });
        return districts;
    }

    // 1. Collect actual buildings inside each GateSuburb ward so sparse 2-hut outskirts never
    //    get phantom labels, and so dense suburbs anchor directly over their buildings rather
    //    than over empty outer Voronoi meadow/woodland corners!
    let mut ward_suburb_bldgs: Vec<Vec<CityPoint2>> = vec![Vec::new(); n_wards];
    for (wid, w) in complex.wards.iter().enumerate() {
        if w.archetype != WardArchetype::GateSuburb {
            continue;
        }
        let poly = complex.ward_polygon(wid);
        let r_bound = (w.area / PI).sqrt() * 2.2 + 24.0;
        for b in buildings {
            if b.center.distance_to(w.centroid) <= r_bound && point_in_polygon(b.center, &poly) {
                ward_suburb_bldgs[wid].push(b.center);
            }
        }
    }

    // 2. BFS connected components over same-archetype inner wards and populated GateSuburb wards.
    let mut visited = vec![false; n_wards];
    let mut clusters: Vec<DistrictCluster> = Vec::new();
    for start in 0..n_wards {
        if visited[start] {
            continue;
        }
        let arch = complex.wards[start].archetype;
        let Some(zone) = ward_archetype_to_district_zone(arch) else {
            continue;
        };
        let is_inner = arch.is_inner();
        if !is_inner && ward_suburb_bldgs[start].is_empty() {
            continue;
        }
        let mut comp = Vec::new();
        let mut queue = VecDeque::new();
        visited[start] = true;
        queue.push_back(start);
        while let Some(u) = queue.pop_front() {
            comp.push(u);
            for &v in &complex.wards[u].neighbors {
                if visited[v] || complex.wards[v].archetype != arch {
                    continue;
                }
                if !is_inner && ward_suburb_bldgs[v].is_empty() {
                    continue;
                }
                visited[v] = true;
                queue.push_back(v);
            }
        }
        if !is_inner {
            let total_bldgs: usize = comp.iter().map(|&w| ward_suburb_bldgs[w].len()).sum();
            if total_bldgs < 12 {
                continue;
            }
        }
        comp.sort_unstable();
        clusters.push(DistrictCluster {
            zone,
            is_inner,
            wards: comp,
        });
    }

    // 3. Split oversized Craftsmen clusters (>= 7 wards) along their major spatial axis so
    //    metropolises get balanced district coverage across opposite quarters.
    let mut split_clusters = Vec::with_capacity(clusters.len() + 2);
    for c in clusters {
        if c.is_inner && c.zone == CityBuildingZone::Craftsmen && c.wards.len() >= 7 {
            let (xs_min, xs_max, ys_min, ys_max) = c.wards.iter().fold(
                (
                    f32::INFINITY,
                    f32::NEG_INFINITY,
                    f32::INFINITY,
                    f32::NEG_INFINITY,
                ),
                |(x0, x1, y0, y1), &wid| {
                    let p = complex.wards[wid].centroid;
                    (x0.min(p.x_m), x1.max(p.x_m), y0.min(p.y_m), y1.max(p.y_m))
                },
            );
            let split_x = (xs_max - xs_min) >= (ys_max - ys_min);
            let mut ordered = c.wards;
            ordered.sort_by(|&a, &b| {
                let pa = complex.wards[a].centroid;
                let pb = complex.wards[b].centroid;
                let ka = if split_x { pa.x_m } else { pa.y_m };
                let kb = if split_x { pb.x_m } else { pb.y_m };
                ka.total_cmp(&kb).then_with(|| a.cmp(&b))
            });
            let mid = ordered.len() / 2;
            let right = ordered.split_off(mid);
            split_clusters.push(DistrictCluster {
                zone: c.zone,
                is_inner: true,
                wards: ordered,
            });
            split_clusters.push(DistrictCluster {
                zone: c.zone,
                is_inner: true,
                wards: right,
            });
        } else {
            split_clusters.push(c);
        }
    }
    let mut clusters = split_clusters;

    // 4. Merge tiny 1-ward inner islands when inner district count exceeds 7 so the map stays
    //    readable while every built ward still belongs to a named district. Prefer merging
    //    duplicate-archetype 1-ward islands first (e.g. scattered single-ward Patriciate/Admin
    //    blocks) before touching unique quarters.
    loop {
        let inner_count = clusters.iter().filter(|c| c.is_inner).count();
        if inner_count <= 7 {
            break;
        }
        let candidate = clusters
            .iter()
            .enumerate()
            .filter(|(_, c)| {
                if !c.is_inner || c.wards.len() != 1 {
                    return false;
                }
                let same_zone_clusters = clusters
                    .iter()
                    .filter(|other| other.is_inner && other.zone == c.zone)
                    .count();
                same_zone_clusters > 1
                    || matches!(
                        c.zone,
                        CityBuildingZone::Craftsmen
                            | CityBuildingZone::Slum
                            | CityBuildingZone::Merchant
                    )
            })
            .min_by(|(_, a), (_, b)| {
                let aa = complex.wards[a.wards[0]].area;
                let ab = complex.wards[b.wards[0]].area;
                aa.total_cmp(&ab)
            })
            .map(|(idx, _)| idx);
        let Some(src_idx) = candidate else {
            break;
        };
        let src_wid = clusters[src_idx].wards[0];
        let target = clusters
            .iter()
            .enumerate()
            .filter(|&(idx, c)| {
                idx != src_idx
                    && c.is_inner
                    && c.wards
                        .iter()
                        .any(|&w| complex.wards[src_wid].neighbors.contains(&w))
            })
            .max_by(|(_, a), (_, b)| {
                let same_zone_a = usize::from(a.zone == clusters[src_idx].zone);
                let same_zone_b = usize::from(b.zone == clusters[src_idx].zone);
                same_zone_a
                    .cmp(&same_zone_b)
                    .then_with(|| a.wards.len().cmp(&b.wards.len()))
            })
            .map(|(idx, _)| idx);
        let Some(dst_idx) = target else {
            break;
        };
        let moved = clusters.remove(src_idx);
        let adj_dst = if dst_idx > src_idx {
            dst_idx - 1
        } else {
            dst_idx
        };
        clusters[adj_dst].wards.extend(moved.wards);
    }

    // 5. Sort clusters deterministically (inner largest first, then suburbs largest first) and
    //    assign unique, geographically and culturally grounded Chinese names.
    clusters.sort_by(|a, b| {
        let area_a: f32 = a.wards.iter().map(|&w| complex.wards[w].area).sum();
        let area_b: f32 = b.wards.iter().map(|&w| complex.wards[w].area).sum();
        b.is_inner
            .cmp(&a.is_inner)
            .then_with(|| area_b.total_cmp(&area_a))
            .then_with(|| a.wards.first().cmp(&b.wards.first()))
    });

    let plaza_elev = terrain.elevation_m[terrain.idx(plaza_center.x_m, plaza_center.y_m)];
    let mut used_names: HashSet<String> = HashSet::new();
    let mut districts = Vec::with_capacity(clusters.len());
    for (ci, cluster) in clusters.into_iter().enumerate() {
        let name_zh = pick_district_name(
            complex,
            &cluster,
            ci,
            boundary,
            plaza_center,
            plaza_elev,
            citadel_ward,
            temple_ward,
            bridges,
            terrain,
            &mut used_names,
        );
        let suburb_anchor_override = if !cluster.is_inner {
            let pts: Vec<CityPoint2> = cluster
                .wards
                .iter()
                .flat_map(|&w| ward_suburb_bldgs[w].iter().copied())
                .collect();
            if pts.is_empty() {
                None
            } else {
                let n = pts.len() as f32;
                let mean = CityPoint2::new(
                    pts.iter().map(|p| p.x_m).sum::<f32>() / n,
                    pts.iter().map(|p| p.y_m).sum::<f32>() / n,
                );
                // Snap to the building closest to the cluster mean so the anchor is strictly
                // inside one of the cluster's member ward polygons and sits over real roofs!
                pts.into_iter()
                    .min_by(|a, b| a.distance_to(mean).total_cmp(&b.distance_to(mean)))
            }
        } else {
            None
        };
        if let Some(mut d) = finalize_district_cluster(
            complex,
            &cluster.wards,
            cluster.zone,
            cluster.is_inner,
            name_zh,
        ) {
            if let Some(sa) = suburb_anchor_override {
                d.anchor = sa;
            }
            districts.push(d);
        }
    }
    districts
}

fn finalize_district_cluster(
    complex: &SharedWardComplex,
    wards: &[usize],
    zone: CityBuildingZone,
    is_inner: bool,
    name_zh: String,
) -> Option<CityDistrict> {
    if wards.is_empty() {
        return None;
    }
    let mut total_area = 0.0_f32;
    let mut sx = 0.0_f32;
    let mut sy = 0.0_f32;
    let mut polygons = Vec::with_capacity(wards.len());
    for &wid in wards {
        let w = &complex.wards[wid];
        let a = w.area.max(1.0);
        total_area += a;
        sx += w.centroid.x_m * a;
        sy += w.centroid.y_m * a;
        let poly = complex.ward_polygon(wid);
        if poly.len() >= 3 {
            polygons.push(poly);
        }
    }
    if polygons.is_empty() || total_area <= 1.0 {
        return None;
    }
    let cluster_c = CityPoint2::new(sx / total_area, sy / total_area);
    // Anchor strictly inside the most central (or largest) member ward using an interior
    // pole-of-inaccessibility sample so even crescent/concave waterfront wards place their
    // label strictly inside their own polygon!
    let anchor_wid = wards
        .iter()
        .copied()
        .min_by(|&a, &b| {
            let wa = &complex.wards[a];
            let wb = &complex.wards[b];
            let sa = wa.centroid.distance_to(cluster_c) - wa.area.sqrt() * 0.25;
            let sb = wb.centroid.distance_to(cluster_c) - wb.area.sqrt() * 0.25;
            sa.total_cmp(&sb).then_with(|| a.cmp(&b))
        })
        .unwrap_or(wards[0]);
    let anchor_poly = complex.ward_polygon(anchor_wid);
    let anchor = interior_visual_center(&anchor_poly, complex.wards[anchor_wid].centroid);
    Some(CityDistrict {
        name_zh,
        zone,
        anchor,
        radius_m: (total_area / PI).sqrt(),
        is_inner,
        polygons,
    })
}

/// Computes a guaranteed-interior visual center (approximate pole of inaccessibility) for a
/// simple possibly-concave ward polygon by sampling its bounding box and picking the interior
/// point farthest from all polygon edges.
fn interior_visual_center(poly: &[CityPoint2], fallback: CityPoint2) -> CityPoint2 {
    if poly.len() < 3 {
        return fallback;
    }
    let edge_clearance = |p: CityPoint2| -> f32 {
        let mut best = f32::INFINITY;
        for i in 0..poly.len() {
            let a = poly[i];
            let b = poly[(i + 1) % poly.len()];
            let dx = b.x_m - a.x_m;
            let dy = b.y_m - a.y_m;
            let l2 = dx * dx + dy * dy;
            let t = if l2 > 1e-6 {
                (((p.x_m - a.x_m) * dx + (p.y_m - a.y_m) * dy) / l2).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let d = (p.x_m - (a.x_m + dx * t)).hypot(p.y_m - (a.y_m + dy * t));
            best = best.min(d);
        }
        best
    };

    let (mut min_x, mut max_x, mut min_y, mut max_y) = (
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::INFINITY,
        f32::NEG_INFINITY,
    );
    for &p in poly {
        min_x = min_x.min(p.x_m);
        max_x = max_x.max(p.x_m);
        min_y = min_y.min(p.y_m);
        max_y = max_y.max(p.y_m);
    }
    let mut best_pt = fallback;
    let mut best_clear = if point_in_polygon(fallback, poly) {
        edge_clearance(fallback)
    } else {
        -1.0
    };
    let steps = 8usize;
    for iy in 1..steps {
        let ty = iy as f32 / steps as f32;
        let y = min_y + (max_y - min_y) * ty;
        for ix in 1..steps {
            let tx = ix as f32 / steps as f32;
            let x = min_x + (max_x - min_x) * tx;
            let cand = CityPoint2::new(x, y);
            if point_in_polygon(cand, poly) {
                let c = edge_clearance(cand);
                if c > best_clear {
                    best_clear = c;
                    best_pt = cand;
                }
            }
        }
    }
    best_pt
}

#[allow(clippy::too_many_arguments)]
fn pick_district_name(
    complex: &SharedWardComplex,
    cluster: &DistrictCluster,
    cluster_idx: usize,
    boundary: &CityBoundaryConditions,
    plaza_center: CityPoint2,
    plaza_elev: f32,
    citadel_ward: Option<usize>,
    temple_ward: Option<usize>,
    bridges: &[CityBridgeSegment],
    terrain: &TerrainView<'_>,
    used: &mut HashSet<String>,
) -> String {
    let mut sx = 0.0_f32;
    let mut sy = 0.0_f32;
    let mut w_sum = 0.0_f32;
    let mut min_dw = f32::INFINITY;
    let mut elev_sum = 0.0_f32;
    let mut near_citadel = false;
    let mut near_temple = false;
    for &wid in &cluster.wards {
        let w = &complex.wards[wid];
        let a = w.area.max(1.0);
        sx += w.centroid.x_m * a;
        sy += w.centroid.y_m * a;
        w_sum += a;
        min_dw = min_dw.min(w.min_dist_water);
        elev_sum += terrain.elevation_m[terrain.idx(w.centroid.x_m, w.centroid.y_m)] * a;
        if let Some(cw) = citadel_ward {
            if w.neighbors.contains(&cw) {
                near_citadel = true;
            }
        }
        if let Some(tw) = temple_ward {
            if w.neighbors.contains(&tw) {
                near_temple = true;
            }
        }
    }
    let center = CityPoint2::new(sx / w_sum.max(1.0), sy / w_sum.max(1.0));
    let mean_elev = elev_sum / w_sum.max(1.0);
    let angle = (center.y_m - plaza_center.y_m).atan2(center.x_m - plaza_center.x_m);
    let dir4 = compass_4_zh(angle);
    let dir8 = compass_8_zh(angle);
    let is_elevated = mean_elev > plaza_elev + 8.5;
    let is_waterfront = min_dw < 26.0;
    let near_bridge = bridges
        .iter()
        .any(|br| br.points.iter().any(|p| p.distance_to(center) <= 135.0));

    let hash_offset = (boundary
        .seed
        .wrapping_mul(0x9E37_79B9_7F4A_7C15)
        .wrapping_add((cluster_idx as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9))
        >> 32) as usize;

    let mut candidates: Vec<String> = Vec::new();
    match cluster.zone {
        CityBuildingZone::Dockside => {
            let pool = if boundary.coast.is_some()
                && !boundary.coast.as_ref().is_some_and(|c| c.is_lake)
            {
                ["海埠坊", "泊船坊", "船坞坊", "盐仓坊", "渔市坊", "潮岸坊"]
            } else {
                ["河埠坊", "渡口坊", "漕运坊", "泊船坊", "渔市坊", "临江坊"]
            };
            for k in 0..pool.len() {
                candidates.push(pool[(hash_offset + k) % pool.len()].to_owned());
            }
            candidates.push(format!("{dir4}港坊"));
        }
        CityBuildingZone::Administration => {
            let pool = if boundary.is_capital {
                ["王庭坊", "内廷坊", "司政坊", "文书坊"]
            } else {
                ["官署坊", "议事坊", "文书坊", "司政坊"]
            };
            for k in 0..pool.len() {
                candidates.push(pool[(hash_offset + k) % pool.len()].to_owned());
            }
        }
        CityBuildingZone::Military => {
            if boundary.has_tag(CityFeatureTag::PassFortress) {
                candidates.extend(["关防营", "镇关营"].iter().map(|s| (*s).to_owned()));
            }
            if near_citadel {
                candidates.push("堡下营".to_owned());
            }
            let pool = ["卫戍营", "铁卫坊", "校场坊", "军械坊", "戍墙营"];
            for k in 0..pool.len() {
                candidates.push(pool[(hash_offset + k) % pool.len()].to_owned());
            }
        }
        CityBuildingZone::Patriciate => {
            if is_elevated {
                candidates.push("高台宅坊".to_owned());
            }
            if near_temple {
                candidates.push("圣堂雅坊".to_owned());
            }
            let pool = ["勋贵坊", "高门坊", "林苑坊", "世家坊", "锦绣坊", "翠庭坊"];
            for k in 0..pool.len() {
                candidates.push(pool[(hash_offset + k) % pool.len()].to_owned());
            }
        }
        CityBuildingZone::Merchant => {
            match boundary.culture_archetype {
                Some(CultureArchetype::Maritime) => {
                    candidates.extend(["海商坊", "舶来坊"].iter().map(|s| (*s).to_owned()));
                }
                Some(CultureArchetype::Riverine | CultureArchetype::Lacustrine) => {
                    candidates.extend(["水运坊", "漕商坊"].iter().map(|s| (*s).to_owned()));
                }
                _ => {}
            }
            if is_waterfront {
                candidates.push("临水商坊".to_owned());
            }
            let pool = ["金秤坊", "绸缎坊", "货栈街", "牙行街", "银市坊", "商肆坊"];
            for k in 0..pool.len() {
                candidates.push(pool[(hash_offset + k) % pool.len()].to_owned());
            }
        }
        CityBuildingZone::Craftsmen => {
            match boundary.culture_archetype {
                Some(CultureArchetype::Woodland) => {
                    candidates.extend(["木作坊", "林工坊"].iter().map(|s| (*s).to_owned()));
                }
                Some(CultureArchetype::Highland) => {
                    candidates.extend(["冶铁坊", "采石坊"].iter().map(|s| (*s).to_owned()));
                }
                Some(CultureArchetype::Maritime) => {
                    candidates.extend(["缆绳坊", "造船坊"].iter().map(|s| (*s).to_owned()));
                }
                _ => {}
            }
            let base = [
                "铁匠坊",
                "织造坊",
                "陶窑坊",
                "皮匠坊",
                "铜匠街",
                "石作坊",
                "染坊街",
                "木作坊",
            ];
            for k in 0..base.len() {
                candidates.push(base[(hash_offset + k) % base.len()].to_owned());
            }
            candidates.push(format!("{dir4}工坊"));
        }
        CityBuildingZone::Slum => {
            if is_waterfront {
                candidates.push("河滩下坊".to_owned());
            }
            let base = ["下城坊", "炭市坊", "旧巷坊", "砖窑坊", "草市坊", "苦力坊"];
            for k in 0..base.len() {
                candidates.push(base[(hash_offset + k) % base.len()].to_owned());
            }
            candidates.push(format!("{dir4}隅坊"));
        }
        CityBuildingZone::Suburb => {
            if near_bridge && boundary.river.is_some() {
                candidates.push("桥头外坊".to_owned());
                candidates.push("对岸新坊".to_owned());
            }
            candidates.push(format!("{dir8}关外坊"));
            candidates.push(format!("{dir4}门外郭"));
            candidates.push(format!("{dir4}郊新坊"));
            candidates.push(format!("{dir8}郊市集"));
        }
        CityBuildingZone::Farmstead => {
            candidates.push(format!("{dir4}郊农庄"));
        }
        CityBuildingZone::NomadTent => {
            candidates.push(format!("{dir4}牧营"));
        }
    }

    // Rotate starting choice slightly by hash_offset for non-contextual pools so two cities
    // don't always start with the exact same first word, while keeping top contextual cues first.
    for cand in &candidates {
        if used.insert(cand.clone()) {
            return cand.clone();
        }
    }
    let fallback = format!("{dir8}城坊{}", cluster_idx + 1);
    used.insert(fallback.clone());
    fallback
}
