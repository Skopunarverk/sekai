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
    CityFarmPatch, CityFeatureTag, CityGatehouse, CityHarborPier, CityLandmark, CityLandmarkKind,
    CityMorphology, CityParkPatch, CityPoint2, CityRoadKind, CityRoadPolyline, CitySurfaceKind,
    CityWallChain, SettlementTier, CITY_PLAN_MAX_ARABLE_SLOPE_DEG,
    CITY_PLAN_MAX_BUILDABLE_SLOPE_DEG, CITY_PLAN_MAX_HARBOR_SLOPE_DEG,
    CITY_PLAN_WALL_TOWER_SPACING_M,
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

/// Watabou `Ward.MAIN_STREET / 2` scaled to metric metres (`~4.9 m` main boulevards).
const MAIN_STREET_HALF_M: f32 = 2.45;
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

    // 4. Single-connected inner city growth + hole filling + optional Citadel selection.
    let (plaza_ward, citadel_ward, inner_radius) = grow_connected_inner_city(
        &mut complex,
        boundary,
        primary_axis,
        core_center,
        target_inner,
        terrain,
    );

    // 5. Snap any inner-ward vertex protruding over water onto dry shoreline (in place!).
    snap_inner_waterfront_vertices(&mut complex, terrain);

    // 6. Extract single continuous curtain wall + IN-PLACE shared-vertex wall smoothing
    //    + real-road-aligned Gates + Watabou outer-ward gate splitting!
    let is_walled = boundary.has_tag(CityFeatureTag::Walled);
    let (wall_loops, wall_edge_keys, gate_vids, citadel_wall_loop) =
        extract_and_smooth_walls_and_gates(
            &mut complex,
            boundary,
            plaza_ward,
            citadel_ward,
            is_walled,
            terrain,
        );

    // 7. Route inner arteries on shared ward edges + IN-PLACE `smoothVertexEq(3.0)` boulevard
    //    smoothing (every adjacent ward bends cleanly with the street!) + outer terrain A*
    //    approach highways & stone bridges.
    let (roads, arterial_edge_keys, bridges, outer_road_polylines) = route_and_smooth_streets(
        &mut complex,
        boundary,
        plaza_ward,
        citadel_ward,
        &gate_vids,
        &wall_edge_keys,
        is_walled,
        terrain,
    );

    // 8. Build final `CityWallChain`s and `CityGatehouse`s AFTER all in-place smoothing so
    //    walls, towers, gates, roads, and blocks share the exact final coordinates!
    let (wall_chains, gates) = finalize_walls_and_gates(
        &complex,
        &wall_loops,
        citadel_wall_loop.as_deref(),
        &gate_vids,
        &outer_road_polylines,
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
        plaza_ward,
        citadel_ward,
        temple_ward,
        &arterial_edge_keys,
        &wall_edge_keys,
        terrain,
        rng,
    );
    let parks = build_watabou_parks(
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
        terrain,
        rng,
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
            // Historic curvilinear imperial layout (sweeping grand avenues + staggered T-junctions
            // like Constantinople / Rome / Paris-on-a-bend — structured dignity WITHOUT sterile
            // ruler-straight 90-degree Cartesian corridors!).
            let col_steps = [50.0_f32, 68.0, 56.0, 74.0, 52.0, 66.0];
            let row_steps = [42.0_f32, 58.0, 46.0, 62.0, 44.0, 56.0];
            let core_rx = terrain.world_w * 0.27;
            let core_ry = terrain.world_h * 0.30;

            let mut xs = vec![0.0_f32];
            let (mut acc, mut k) = (0.0_f32, 0usize);
            while acc < core_rx {
                acc += col_steps[k % col_steps.len()] * scale;
                xs.push(acc);
                xs.push(-acc);
                k += 1;
            }
            let mut ys = vec![0.0_f32];
            let (mut acc, mut k) = (0.0_f32, 0usize);
            while acc < core_ry {
                acc += row_steps[k % row_steps.len()] * scale;
                ys.push(acc);
                ys.push(-acc);
                k += 1;
            }
            let phase_x: f32 = rng.random_range(0.0..TAU);
            let phase_y: f32 = rng.random_range(0.0..TAU);
            for (row_i, &ly_raw) in ys.iter().enumerate() {
                // Brick-stagger alternating rows to break monotonous 4-way crosshair intersections!
                let stagger = if row_i % 2 == 1 { 18.0 * scale } else { 0.0 };
                for &lx_raw in &xs {
                    let lx_s = lx_raw + stagger;
                    let norm_r = (lx_s / core_rx).hypot(ly_raw / core_ry);
                    if norm_r > 1.05 {
                        continue;
                    }
                    // Smooth low-frequency curvilinear warp so avenues sweep gracefully!
                    let warp_x = (ly_raw / (105.0 * scale) + phase_x).sin() * (22.0 * scale);
                    let warp_y = (lx_s / (115.0 * scale) + phase_y).sin() * (20.0 * scale);
                    let jitter_amp = (0.14 + 0.16 * norm_r) * 48.0 * scale;
                    let jx = rng.random_range(-jitter_amp..jitter_amp);
                    let jy = rng.random_range(-jitter_amp..jitter_amp);
                    let lx = lx_s + warp_x + jx;
                    let ly = ly_raw + warp_y + jy;
                    let px = core_center.x_m + lx * cos_a - ly * sin_a;
                    let py = core_center.y_m + lx * sin_a + ly * cos_a;
                    if px > margin
                        && px < terrain.world_w - margin
                        && py > margin
                        && py < terrain.world_h - margin
                    {
                        seeds.push(CityPoint2::new(px, py));
                    }
                }
            }
            // Organic spiral outer framing outside the axial core.
            let sa = rng.random_range(0.0..TAU);
            for i in 10..135 {
                let fi = i as f32;
                let a = sa + fi.sqrt() * 5.0 + rng.random_range(-0.35..0.35);
                let r = (36.0 * fi.sqrt() + fi * (2.2 + rng.random_range(0.0..1.4))) * scale;
                let px = core_center.x_m + a.cos() * r;
                let py = core_center.y_m + a.sin() * r;
                if px > margin
                    && px < terrain.world_w - margin
                    && py > margin
                    && py < terrain.world_h - margin
                    && seeds
                        .iter()
                        .all(|s| s.distance_to(CityPoint2::new(px, py)) > 44.0 * scale)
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
) -> (usize, Option<usize>, f32) {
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
        if selected.contains(&wid)
            || complex.wards[wid].terrain != WardTerrain::Buildable
            || ward_touches_window_border(complex, wid, terrain)
        {
            continue;
        }
        // Keep the city well framed inside the canvas margin (leaving space for gates & suburbs).
        let c = complex.wards[wid].centroid;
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

    // Defensive perimeter convexification (2 passes): absorb any buildable ward tucked inside a
    // concave wall pocket (bordering >= 2 inner wards and well within the city envelope) so land
    // curtain walls form a taut, historically defensible medieval fortification with zero V-notches!
    let mut approx_r = 120.0_f32;
    for &wid in &selected {
        approx_r = approx_r.max(complex.wards[wid].centroid.distance_to(plaza_c));
    }
    for _pass in 0..2 {
        let pockets: Vec<usize> = (0..complex.wards.len())
            .filter(|&wid| {
                if selected.contains(&wid)
                    || complex.wards[wid].terrain != WardTerrain::Buildable
                    || ward_touches_window_border(complex, wid, terrain)
                {
                    return false;
                }
                let c = complex.wards[wid].centroid;
                if c.x_m < terrain.world_w * 0.10
                    || c.x_m > terrain.world_w * 0.90
                    || c.y_m < terrain.world_h * 0.09
                    || c.y_m > terrain.world_h * 0.91
                {
                    return false;
                }
                let inner_nbs = complex.wards[wid]
                    .neighbors
                    .iter()
                    .filter(|nb| selected.contains(nb))
                    .count();
                let all_inner = !complex.wards[wid].neighbors.is_empty()
                    && inner_nbs == complex.wards[wid].neighbors.len();
                let concave_pocket = inner_nbs >= 2 && c.distance_to(plaza_c) <= approx_r * 1.04;
                all_inner || concave_pocket
            })
            .collect();
        if pockets.is_empty() {
            break;
        }
        for wid in pockets {
            selected.insert(wid);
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
    (plaza_ward, citadel_ward, inner_radius)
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

fn snap_inner_waterfront_vertices(complex: &mut SharedWardComplex, terrain: &TerrainView<'_>) {
    let mut inner_verts: HashSet<usize> = HashSet::new();
    for w in &complex.wards {
        if w.archetype.is_inner() {
            for &vid in &w.vertex_ids {
                inner_verts.insert(vid);
            }
        }
    }

    let mut changed = false;
    for vid in inner_verts {
        let p = complex.vertices[vid];
        let ti = terrain.idx(p.x_m, p.y_m);
        if !terrain.surface[ti].is_water() {
            continue;
        }
        // Pull vertex along the mean direction of its incident dry inner wards until strictly dry.
        let mut sx = 0.0_f32;
        let mut sy = 0.0_f32;
        let mut cnt = 0.0_f32;
        for w in &complex.wards {
            if w.archetype.is_inner() && w.vertex_ids.contains(&vid) {
                sx += w.centroid.x_m;
                sy += w.centroid.y_m;
                cnt += 1.0;
            }
        }
        if cnt <= 0.0 {
            continue;
        }
        let target = CityPoint2::new(sx / cnt, sy / cnt);
        for step in 1..=20 {
            let t = step as f32 / 20.0;
            let cand = CityPoint2::new(
                p.x_m + (target.x_m - p.x_m) * t,
                p.y_m + (target.y_m - p.y_m) * t,
            );
            let ci = terrain.idx(cand.x_m, cand.y_m);
            if terrain.surface[ci] == CitySurfaceKind::DryLand && terrain.dist_water_m[ci] >= 3.5 {
                complex.vertices[vid] = cand;
                changed = true;
                break;
            }
        }
    }
    if changed {
        complex.refresh_geometry(terrain);
    }
}

// ============================================================================
// Stage 4: Curtain Wall Extraction, In-Place Shared-Vertex Smoothing & Gates
// ============================================================================

/// Wall loops, wall edge keys, gate vertex ids, and optional citadel wall loop.
type WallsAndGates = (
    Vec<Vec<usize>>,
    HashSet<(usize, usize)>,
    Vec<usize>,
    Option<Vec<usize>>,
);

fn extract_and_smooth_walls_and_gates(
    complex: &mut SharedWardComplex,
    boundary: &CityBoundaryConditions,
    plaza_ward: usize,
    citadel_ward: Option<usize>,
    is_walled: bool,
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

    let inner_count = complex
        .wards
        .iter()
        .filter(|w| w.archetype.is_inner())
        .count()
        .max(1);

    // 2. Watabou-style sweeping arc curtain walls:
    //    (a) 5 passes of in-place shared-vertex arc smoothing (allowing gentle reflex curvature on
    //        outer countryside wards so protruding Voronoi spikes actually pull into smooth arcs!),
    //    (b) 2 passes of topological Chaikin corner-chamfering on sharp protruding land corners
    //        (`inner_touching == 1`, `turn > 24 deg`) directly in the shared vertex complex so
    //        both the curtain wall AND the adjacent urban blocks curve seamlessly along the arc!
    if is_walled {
        let base_f = if boundary.morphology == CityMorphology::PlannedGrid {
            1.2
        } else {
            (28.0 / inner_count as f32).clamp(0.35, 0.85)
        };
        let citadel_verts: HashSet<usize> = citadel_wall_loop.iter().flatten().copied().collect();
        for _pass in 0..5 {
            for lp in &wall_loops {
                let n = lp.len();
                if n < 5 {
                    continue;
                }
                let updates: Vec<(usize, CityPoint2)> = (0..n)
                    .filter_map(|i| {
                        let prev_id = lp[(i + n - 1) % n];
                        let vid = lp[i];
                        let next_id = lp[(i + 1) % n];
                        if citadel_verts.contains(&vid)
                            || is_waterfront_wall_vertex(complex, prev_id, vid, next_id, terrain)
                        {
                            return None;
                        }
                        let p0 = complex.vertices[prev_id];
                        let p1 = complex.vertices[vid];
                        let p2 = complex.vertices[next_id];
                        let cross = (p1.x_m - p0.x_m) * (p2.y_m - p1.y_m)
                            - (p1.y_m - p0.y_m) * (p2.x_m - p1.x_m);
                        let f = if cross < 0.0 { 0.15 } else { base_f };
                        let cand = CityPoint2::new(
                            (p0.x_m + p1.x_m * f + p2.x_m) / (2.0 + f),
                            (p0.y_m + p1.y_m * f + p2.y_m) / (2.0 + f),
                        );
                        Some((vid, cand))
                    })
                    .collect();

                for (vid, cand) in updates {
                    if complex.is_safe_vertex_move(
                        vid,
                        cand,
                        &vert_wards[vid],
                        true,
                        true,
                        false,
                        terrain,
                    ) {
                        complex.vertices[vid] = cand;
                    }
                }
            }
            complex.refresh_geometry(terrain);
        }

        // Topological Chaikin corner-chamfering on sharp protruding land wall corners!
        let chamfer_passes = if boundary.morphology == CityMorphology::PlannedGrid {
            1
        } else {
            2
        };
        let chamfer_frac = if boundary.morphology == CityMorphology::PlannedGrid {
            0.16_f32
        } else {
            0.25_f32
        };
        for _cpass in 0..chamfer_passes {
            if let Some(main_lp) = wall_loops.first_mut() {
                let mut did_chamfer = false;
                let snapshot = main_lp.clone();
                let n = snapshot.len();
                let mut new_lp = Vec::with_capacity(n * 2);

                for i in 0..n {
                    let prev_id = snapshot[(i + n - 1) % n];
                    let vid = snapshot[i];
                    let next_id = snapshot[(i + 1) % n];

                    let inner_touching: Vec<usize> = complex
                        .wards
                        .iter()
                        .enumerate()
                        .filter(|(_, w)| w.archetype.is_inner() && w.vertex_ids.contains(&vid))
                        .map(|(wid, _)| wid)
                        .collect();

                    let mut chamfered = false;
                    if inner_touching.len() == 1
                        && !citadel_verts.contains(&vid)
                        && !is_waterfront_wall_vertex(complex, prev_id, vid, next_id, terrain)
                    {
                        let p0 = complex.vertices[prev_id];
                        let p1 = complex.vertices[vid];
                        let p2 = complex.vertices[next_id];
                        let l1 = p0.distance_to(p1);
                        let l2 = p1.distance_to(p2);
                        if l1 >= 20.0 && l2 >= 20.0 {
                            let d1 = norm2(p1.x_m - p0.x_m, p1.y_m - p0.y_m);
                            let d2 = norm2(p2.x_m - p1.x_m, p2.y_m - p1.y_m);
                            let dot = (d1.0 * d2.0 + d1.1 * d2.1).clamp(-1.0, 1.0);
                            let turn = dot.acos();
                            let cross = d1.0 * d2.1 - d1.1 * d2.0;
                            // Only chamfer sharp convex protruding corners (`cross > 0`, `turn > 22 deg`).
                            if cross > 0.0 && turn > 0.38 {
                                let cut1 = (l1 * chamfer_frac).min(20.0);
                                let cut2 = (l2 * chamfer_frac).min(20.0);
                                let pa = CityPoint2::new(
                                    p1.x_m + (p0.x_m - p1.x_m) * (cut1 / l1),
                                    p1.y_m + (p0.y_m - p1.y_m) * (cut1 / l1),
                                );
                                let pb = CityPoint2::new(
                                    p1.x_m + (p2.x_m - p1.x_m) * (cut2 / l2),
                                    p1.y_m + (p2.y_m - p1.y_m) * (cut2 / l2),
                                );
                                if terrain.is_dry_buildable(pa, 5.0)
                                    && terrain.is_dry_buildable(pb, 5.0)
                                {
                                    let id_a = complex.vertices.len();
                                    complex.vertices.push(pa);
                                    let id_b = complex.vertices.len();
                                    complex.vertices.push(pb);

                                    // Update the single inner corner ward: replace `vid` -> `id_a, id_b`!
                                    let iw = inner_touching[0];
                                    let old_vids = &complex.wards[iw].vertex_ids;
                                    let mut updated_inner = Vec::with_capacity(old_vids.len() + 1);
                                    for &k in old_vids {
                                        if k == vid {
                                            updated_inner.push(id_a);
                                            updated_inner.push(id_b);
                                        } else {
                                            updated_inner.push(k);
                                        }
                                    }
                                    complex.wards[iw].vertex_ids = updated_inner;

                                    // Keep outer wards sharing `(prev_id, vid)` or `(vid, next_id)` watertight:
                                    // outer winding traverses wall edges in reverse (`next_id -> vid -> prev_id`).
                                    for ow in 0..complex.wards.len() {
                                        if complex.wards[ow].archetype.is_inner()
                                            || !complex.wards[ow].vertex_ids.contains(&vid)
                                        {
                                            continue;
                                        }
                                        let ov = complex.wards[ow].vertex_ids.clone();
                                        let om = ov.len();
                                        let mut updated_outer = Vec::with_capacity(om + 1);
                                        for oi in 0..om {
                                            let cur = ov[oi];
                                            if cur != vid {
                                                updated_outer.push(cur);
                                            } else {
                                                let oprev = ov[(oi + om - 1) % om];
                                                let onext = ov[(oi + 1) % om];
                                                if oprev == next_id && onext == prev_id {
                                                    updated_outer.push(id_b);
                                                    updated_outer.push(id_a);
                                                } else if oprev == next_id {
                                                    updated_outer.push(id_b);
                                                    updated_outer.push(vid);
                                                } else if onext == prev_id {
                                                    updated_outer.push(vid);
                                                    updated_outer.push(id_a);
                                                } else {
                                                    updated_outer.push(cur);
                                                }
                                            }
                                        }
                                        complex.wards[ow].vertex_ids = updated_outer;
                                    }

                                    wall_edge_keys.remove(&edge_key(prev_id, vid));
                                    wall_edge_keys.remove(&edge_key(vid, next_id));
                                    wall_edge_keys.insert(edge_key(prev_id, id_a));
                                    wall_edge_keys.insert(edge_key(id_a, id_b));
                                    wall_edge_keys.insert(edge_key(id_b, next_id));

                                    new_lp.push(id_a);
                                    new_lp.push(id_b);
                                    chamfered = true;
                                    did_chamfer = true;
                                }
                            }
                        }
                    }
                    if !chamfered {
                        new_lp.push(vid);
                    }
                }
                if did_chamfer {
                    *main_lp = new_lp;
                    complex.refresh_geometry(terrain);
                } else {
                    break;
                }
            }
        }

        // Refresh incident-ward lookup after chamfering added new shared arc vertices.
        vert_wards = vec![Vec::new(); complex.vertices.len()];
        for (wid, w) in complex.wards.iter().enumerate() {
            for &vid in &w.vertex_ids {
                vert_wards[vid].push(wid);
            }
        }

        // One final light arc-relaxation pass so the chamfered vertices flow as a silky curve!
        if boundary.morphology != CityMorphology::PlannedGrid {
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
                        if citadel_verts.contains(&vid)
                            || is_waterfront_wall_vertex(complex, prev_id, vid, next_id, terrain)
                        {
                            return None;
                        }
                        let p0 = complex.vertices[prev_id];
                        let p1 = complex.vertices[vid];
                        let p2 = complex.vertices[next_id];
                        let cand = CityPoint2::new(
                            (p0.x_m + p1.x_m * 1.5 + p2.x_m) / 3.5,
                            (p0.y_m + p1.y_m * 1.5 + p2.y_m) / 3.5,
                        );
                        Some((vid, cand))
                    })
                    .collect();
                for (vid, cand) in updates {
                    if complex.is_safe_vertex_move(
                        vid,
                        cand,
                        &vert_wards[vid],
                        true,
                        true,
                        false,
                        terrain,
                    ) {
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

    let mut gate_vids: Vec<usize> = Vec::new();
    let mut gate_angles: Vec<f32> = Vec::new();
    let min_sep = 0.62_f32; // ~35.5 deg minimum separation between gates

    // First match every real Sekai incoming macro road bearing.
    for road in &boundary.incoming_roads {
        if let Some(&(best_vid, best_ang)) = land_candidates
            .iter()
            .filter(|&&(vid, ang)| {
                !gate_vids.contains(&vid)
                    && gate_angles.iter().all(|&ga| angle_diff(ang, ga) >= min_sep)
            })
            .min_by(|a, b| {
                angle_diff(a.1, road.bearing_rad).total_cmp(&angle_diff(b.1, road.bearing_rad))
            })
        {
            gate_vids.push(best_vid);
            gate_angles.push(best_ang);
        }
    }

    // Guarantee at least 2 gates on land walls so the city has a natural thoroughfare!
    while gate_vids.len() < 2 && land_candidates.len() >= 2 {
        let target_ang = gate_angles.first().map_or(0.0, |&a| wrap_angle(a + PI));
        if let Some(&(best_vid, best_ang)) = land_candidates
            .iter()
            .filter(|&&(vid, ang)| {
                !gate_vids.contains(&vid)
                    && gate_angles.iter().all(|&ga| angle_diff(ang, ga) >= min_sep)
            })
            .min_by(|a, b| angle_diff(a.1, target_ang).total_cmp(&angle_diff(b.1, target_ang)))
        {
            gate_vids.push(best_vid);
            gate_angles.push(best_ang);
        } else {
            break;
        }
    }

    // 4. Watabou `CurtainWall` gate smoothing (straighten wall flanks at each gate) +
    //    outer-ward splitting when a gate only borders 1 outer ward (`CurtainWall.hx` L63-87).
    if is_walled && n_main >= 4 {
        for &gvid in &gate_vids {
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
        for &gvid in &gate_vids {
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

    (wall_loops, wall_edge_keys, gate_vids, citadel_wall_loop)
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
    }
    let pa = complex.vertices[u];
    let pb = complex.vertices[v];
    let mid = CityPoint2::new((pa.x_m + pb.x_m) * 0.5, (pa.y_m + pb.y_m) * 0.5);
    terrain.dist_water_m[terrain.idx(mid.x_m, mid.y_m)] < 14.0
}

// ============================================================================
// Stage 5: Watabou Arterials + In-Place Boulevard Smoothing + Outer Highways
// ============================================================================

#[allow(clippy::too_many_arguments)]
/// Inner roads, arterial edge keys, bridges, and outer approach polylines.
type RoutedStreets = (
    Vec<CityRoadPolyline>,
    HashSet<(usize, usize)>,
    Vec<CityBridgeSegment>,
    Vec<Vec<CityPoint2>>,
);

fn route_and_smooth_streets(
    complex: &mut SharedWardComplex,
    boundary: &CityBoundaryConditions,
    plaza_ward: usize,
    citadel_ward: Option<usize>,
    gate_vids: &[usize],
    wall_edge_keys: &HashSet<(usize, usize)>,
    is_walled: bool,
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

    // 1. Trace shortest path inside the city from every gate (and citadel corner) to the plaza.
    let mut inner_artery_chains: Vec<Vec<usize>> = Vec::new();
    let mut arterial_edge_keys: HashSet<(usize, usize)> = HashSet::new();

    for &gvid in gate_vids {
        if let Some(path) =
            shortest_vertex_path_inner(complex, gvid, &plaza_targets, &inner_verts, wall_edge_keys)
        {
            for w in path.windows(2) {
                arterial_edge_keys.insert(edge_key(w[0], w[1]));
            }
            inner_artery_chains.push(path);
        }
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

    // 2. Topological arterial subdivision + organic S-curve bowing + multi-pass spline smoothing!
    //    Why: raw Gate->Plaza Voronoi paths only have 3-4 vertices, so naive Laplacian smoothing
    //    pulls them into a straight ruler! Subdividing every arterial edge > 22 m directly in the
    //    shared vertex complex (updating BOTH adjacent wards cleanly!) produces 7-12 vertex sweeping
    //    curved boulevards that bend organically through the entire city!
    {
        // 2a. Topologically subdivide long interior arterial edges shared by two inner wards.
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

        let mut vert_wards: Vec<Vec<usize>> = vec![Vec::new(); complex.vertices.len()];
        for (wid, w) in complex.wards.iter().enumerate() {
            for &vid in &w.vertex_ids {
                vert_wards[vid].push(wid);
            }
        }

        // 2b. Apply a coherent gentle lateral bow (`sin(pi * t) * amp`) to interior artery vertices
        //     so short straight paths naturally curve like medieval thoroughfares instead of rulers!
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
            let (dx, dy) = norm2(p_end.x_m - p_start.x_m, p_end.y_m - p_start.y_m);
            let (nx, ny) = (-dy, dx);
            let sign = if ci % 2 == 0 { 1.0_f32 } else { -1.0_f32 };
            let amp = (chord * 0.085).clamp(7.0, 15.0) * sign;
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

        // Build inner ring chain: edges separating wall-touching inner wards from core inner wards.
        let is_perimeter_ward: Vec<bool> = complex
            .wards
            .iter()
            .map(|w| {
                w.archetype.is_inner()
                    && (0..w.vertex_ids.len()).any(|i| {
                        wall_edge_keys.contains(&edge_key(
                            w.vertex_ids[i],
                            w.vertex_ids[(i + 1) % w.vertex_ids.len()],
                        ))
                    })
            })
            .collect();
        let mut ring_directed: Vec<(usize, usize)> = Vec::new();
        for e in &complex.edges {
            if let (Some(a), Some(b)) = (e.ward_a, e.ward_b) {
                if complex.wards[a].archetype.is_inner()
                    && complex.wards[b].archetype.is_inner()
                    && is_perimeter_ward[a] != is_perimeter_ward[b]
                {
                    ring_directed.push((e.u, e.v));
                }
            }
        }

        // 2c. 6 passes of smooth spline relaxation on BOTH arteries and concentric inner ring!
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
                    entry.0 += (p0.x_m + p1.x_m * 2.0 + p2.x_m) * 0.25;
                    entry.1 += (p0.y_m + p1.y_m * 2.0 + p2.y_m) * 0.25;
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
                entry.0 += (p0.x_m + p1.x_m * 2.4 + p2.x_m) / 4.4;
                entry.1 += (p0.y_m + p1.y_m * 2.4 + p2.y_m) / 4.4;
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

    // 4. Route outer approach highways from each Gate to the exact window border along Sekai's
    //    real `incoming_roads` bearings via terrain-cost grid A* (avoiding steep cliffs, crossing
    //    rivers cleanly with stone bridges!).
    let plaza_c = complex.wards[plaza_ward].centroid;
    let mut bridges: Vec<CityBridgeSegment> = Vec::new();
    let mut outer_road_polylines: Vec<Vec<CityPoint2>> = Vec::new();

    // Precompute inner-city raster mask so outer approach highways never cut back through walls.
    let inner_mask = rasterize_inner_ward_mask(complex, terrain);

    for (gi, &gvid) in gate_vids.iter().enumerate() {
        let gp = complex.vertices[gvid];
        let gate_ang = (gp.y_m - plaza_c.y_m).atan2(gp.x_m - plaza_c.x_m);
        // Match closest incoming macro road for label & exact exit bearing.
        let matched = boundary.incoming_roads.iter().min_by(|a, b| {
            angle_diff(a.bearing_rad, gate_ang).total_cmp(&angle_diff(b.bearing_rad, gate_ang))
        });
        let (target_bearing, entry_label) = match matched {
            Some(r) if angle_diff(r.bearing_rad, gate_ang) < 0.85 => {
                (r.bearing_rad, Some(r.label_zh().to_owned()))
            }
            _ => (
                gate_ang,
                if gi < 3 {
                    Some(directional_road_label(gate_ang).to_owned())
                } else {
                    None
                },
            ),
        };

        let border_pt = ray_to_window_border(gp, target_bearing, terrain);
        let raw_pts = astar_outer_approach(gp, border_pt, &inner_mask, terrain);
        if raw_pts.len() >= 2 {
            let smoothed = smooth_polyline_pinned(&raw_pts, 3);
            collect_river_bridges(&smoothed, terrain, &mut bridges);
            outer_road_polylines.push(smoothed.clone());
            roads.push(CityRoadPolyline {
                kind: CityRoadKind::MajorArterial,
                points: smoothed,
                entry_label,
            });
        }
    }

    // Guarantee at least one real stone bridge across the river whenever a river borders the
    // city and dry buildable land lies across the channel (never starting inside the Citadel!).
    let citadel_verts_set: HashSet<usize> = citadel_ward
        .map(|cw| complex.wards[cw].vertex_ids.iter().copied().collect())
        .unwrap_or_default();
    if boundary.river.is_some() && bridges.is_empty() {
        let mut best_bridge: Option<(usize, f32, f32)> = None;
        for &(u, v) in wall_edge_keys {
            for vid in [u, v] {
                if citadel_verts_set.contains(&vid) {
                    continue;
                }
                let p = complex.vertices[vid];
                let d_from_plaza = p.distance_to(plaza_c);
                // Probe outward from plaza along 8 directions to find a river crossing to dry land.
                let base_ang = (p.y_m - plaza_c.y_m).atan2(p.x_m - plaza_c.x_m);
                for off in [0.0_f32, 0.35, -0.35, 0.70, -0.70] {
                    let ang = wrap_angle(base_ang + off);
                    let mut saw_river = false;
                    let mut saw_far_dry = false;
                    for step in 1..=16 {
                        let dist = step as f32 * 10.0;
                        let q = CityPoint2::new(p.x_m + ang.cos() * dist, p.y_m + ang.sin() * dist);
                        if q.x_m < 14.0
                            || q.x_m > terrain.world_w - 14.0
                            || q.y_m < 14.0
                            || q.y_m > terrain.world_h - 14.0
                        {
                            break;
                        }
                        let surf = terrain.surface[terrain.idx(q.x_m, q.y_m)];
                        if matches!(surf, CitySurfaceKind::Ocean | CitySurfaceKind::Lake) {
                            saw_river = false;
                            break;
                        }
                        if surf == CitySurfaceKind::River {
                            saw_river = true;
                        } else if saw_river && surf == CitySurfaceKind::DryLand {
                            saw_far_dry = true;
                            break;
                        }
                    }
                    if saw_river && saw_far_dry {
                        let score = d_from_plaza + off.abs() * 60.0;
                        if best_bridge.is_none_or(|b| score < b.2) {
                            best_bridge = Some((vid, ang, score));
                        }
                    }
                }
            }
        }
        if let Some((bvid, bang, _)) = best_bridge {
            let bp = complex.vertices[bvid];
            let border_pt = ray_to_window_border(bp, bang, terrain);
            let raw_pts = astar_outer_approach(bp, border_pt, &inner_mask, terrain);
            if raw_pts.len() >= 2 {
                let smoothed = smooth_polyline_pinned(&raw_pts, 3);
                collect_river_bridges(&smoothed, terrain, &mut bridges);
                outer_road_polylines.push(smoothed.clone());
                roads.push(CityRoadPolyline {
                    kind: CityRoadKind::MajorArterial,
                    points: smoothed,
                    entry_label: Some(directional_road_label(bang).to_owned()),
                });
            }
        }
    }

    // If unwalled and no gates were found (e.g. tiny nomadic island), still emit approach tracks.
    if !is_walled && outer_road_polylines.is_empty() {
        for r in &boundary.incoming_roads {
            let border_pt = ray_to_window_border(plaza_c, r.bearing_rad, terrain);
            let raw_pts = astar_outer_approach(
                plaza_c,
                border_pt,
                &vec![false; terrain.gw * terrain.gh],
                terrain,
            );
            if raw_pts.len() >= 2 {
                let smoothed = smooth_polyline_pinned(&raw_pts, 3);
                collect_river_bridges(&smoothed, terrain, &mut bridges);
                outer_road_polylines.push(smoothed.clone());
                roads.push(CityRoadPolyline {
                    kind: CityRoadKind::MajorArterial,
                    points: smoothed,
                    entry_label: Some(r.label_zh().to_owned()),
                });
            }
        }
    }

    (roads, arterial_edge_keys, bridges, outer_road_polylines)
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

fn ray_to_window_border(origin: CityPoint2, angle: f32, terrain: &TerrainView<'_>) -> CityPoint2 {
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
    let mut end = CityPoint2::new(
        (origin.x_m + dx * t).clamp(pad, terrain.world_w - pad),
        (origin.y_m + dy * t).clamp(pad, terrain.world_h - pad),
    );
    // If the border point hits ocean/lake, pull back to the nearest dry land point along the ray.
    if matches!(
        terrain.surface[terrain.idx(end.x_m, end.y_m)],
        CitySurfaceKind::Ocean | CitySurfaceKind::Lake
    ) {
        for s in (1..=20).rev() {
            let f = s as f32 / 20.0;
            let cand = CityPoint2::new(
                origin.x_m + (end.x_m - origin.x_m) * f,
                origin.y_m + (end.y_m - origin.y_m) * f,
            );
            if terrain.surface[terrain.idx(cand.x_m, cand.y_m)] == CitySurfaceKind::DryLand {
                end = cand;
                break;
            }
        }
    }
    end
}

fn collect_river_bridges(
    pts: &[CityPoint2],
    terrain: &TerrainView<'_>,
    bridges: &mut Vec<CityBridgeSegment>,
) {
    let mut current: Vec<CityPoint2> = Vec::new();
    for (i, &p) in pts.iter().enumerate() {
        let on_river = terrain.surface[terrain.idx(p.x_m, p.y_m)] == CitySurfaceKind::River;
        if on_river {
            if current.is_empty() && i > 0 {
                current.push(pts[i - 1]);
            }
            current.push(p);
        } else if !current.is_empty() {
            current.push(p);
            if current.len() >= 2 {
                bridges.push(CityBridgeSegment {
                    points: std::mem::take(&mut current),
                });
            } else {
                current.clear();
            }
        }
    }
    if current.len() >= 2 {
        bridges.push(CityBridgeSegment { points: current });
    }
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

fn finalize_walls_and_gates(
    complex: &SharedWardComplex,
    wall_loops: &[Vec<usize>],
    citadel_loop: Option<&[usize]>,
    gate_vids: &[usize],
    outer_roads: &[Vec<CityPoint2>],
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
        gates.push(CityGatehouse {
            position: pos,
            angle_rad,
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

    for i in 0..n {
        let u = lp[i];
        let v = lp[(i + 1) % n];
        let pu = complex.vertices[u];
        let pv = complex.vertices[v];
        points.push(pu);
        let is_wf = !is_citadel && is_waterfront_wall_edge(complex, u, v, terrain);
        waterfront_flags.push(is_wf);

        // Place round masonry watchtowers cleanly spaced along land wall arcs (avoiding
        // bunching two towers right next to each other across short chamfered arc segments!).
        if !is_wf {
            let prev_wf =
                !is_citadel && is_waterfront_wall_edge(complex, lp[(i + n - 1) % n], u, terrain);
            let min_tower_sep = if is_citadel { 22.0 } else { 30.0 };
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

    // 4. Civic Parks (`Park.hx`): 1-3 lush green groves spaced cleanly across the urban fabric!
    let inner_total = complex
        .wards
        .iter()
        .filter(|w| w.archetype.is_inner())
        .count();
    let target_parks = if inner_total >= 28 {
        3
    } else if inner_total >= 18 {
        2
    } else if inner_total >= 11 {
        1
    } else {
        0
    };
    let mut park_wards: Vec<usize> = Vec::new();
    for _ in 0..target_parks {
        let best_pos = unassigned
            .iter()
            .enumerate()
            .filter(|(_, &w)| {
                !complex.borders(w, plaza_ward)
                    && park_wards.iter().all(|&pw| !complex.borders(w, pw))
            })
            .max_by(|(_, &a), (_, &b)| {
                // Prefer compact mid-ring wards spaced away from existing parks.
                let da = park_wards
                    .iter()
                    .map(|&pw| {
                        complex.wards[a]
                            .centroid
                            .distance_to(complex.wards[pw].centroid)
                    })
                    .fold(200.0_f32, f32::min);
                let db = park_wards
                    .iter()
                    .map(|&pw| {
                        complex.wards[b]
                            .centroid
                            .distance_to(complex.wards[pw].centroid)
                    })
                    .fold(200.0_f32, f32::min);
                let sa = complex.wards[a].compactness * 60.0 + da * 0.35;
                let sb = complex.wards[b].compactness * 60.0 + db * 0.35;
                sa.total_cmp(&sb)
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
    inset_convex_per_edge(&poly, &insets)
}

#[allow(clippy::too_many_arguments)]
fn build_watabou_landmarks(
    complex: &SharedWardComplex,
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
        let parts = vec![monument];
        landmarks.push(CityLandmark {
            kind: CityLandmarkKind::Plaza,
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
            landmarks.push(CityLandmark {
                kind: CityLandmarkKind::Citadel,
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
            landmarks.push(CityLandmark {
                kind: CityLandmarkKind::Temple,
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
        // Watabou `Cutter.radial`: slice park radially from center to edge midpoints with clean walkways.
        let m = block.len();
        let mids: Vec<CityPoint2> = (0..m)
            .map(|i| {
                let a = block[i];
                let b = block[(i + 1) % m];
                CityPoint2::new((a.x_m + b.x_m) * 0.5, (a.y_m + b.y_m) * 0.5)
            })
            .collect();

        let mut beds = Vec::new();
        let mut trees = Vec::new();
        for i in 0..m {
            let prev_mid = mids[(i + m - 1) % m];
            let corner = block[i];
            let next_mid = mids[i];
            let mut sector = vec![center, prev_mid, corner, next_mid];
            ensure_positive_winding(&mut sector);
            let bed = inset_uniform_convex(&sector, 1.5);
            if bed.len() >= 3 {
                let (ba, bc) = polygon_area_and_centroid(&bed);
                if ba.abs() >= 65.0 && terrain.is_dry_buildable(bc, 5.0) {
                    // Place 1-2 leafy trees inside each radial garden bed.
                    let n_trees = if ba.abs() > 260.0 { 2 } else { 1 };
                    for _ in 0..n_trees {
                        let k = rng.random_range(0..bed.len());
                        let t = rng.random_range(0.22..0.52);
                        let tp = CityPoint2::new(
                            bc.x_m + (bed[k].x_m - bc.x_m) * t,
                            bc.y_m + (bed[k].y_m - bc.y_m) * t,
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
    if !boundary.has_tag(CityFeatureTag::SeaPort) && !boundary.has_tag(CityFeatureTag::RiverPort) {
        return Vec::new();
    }
    let mut piers: Vec<CityHarborPier> = Vec::new();
    for e in &complex.edges {
        let Some(wa) = e.ward_a else { continue };
        let Some(wb) = e.ward_b else { continue };
        let (inner_w, water_w) = match (
            complex.wards[wa].archetype.is_inner(),
            complex.wards[wb].archetype.is_inner(),
        ) {
            (true, false) if complex.wards[wb].terrain == WardTerrain::Water => (wa, wb),
            (false, true) if complex.wards[wa].terrain == WardTerrain::Water => (wb, wa),
            _ => continue,
        };
        let pa = complex.vertices[e.u];
        let pb = complex.vertices[e.v];
        let seg_len = pa.distance_to(pb);
        if seg_len < 22.0 {
            continue;
        }
        let mid = CityPoint2::new((pa.x_m + pb.x_m) * 0.5, (pa.y_m + pb.y_m) * 0.5);
        let mi = terrain.idx(mid.x_m, mid.y_m);
        if terrain.slope_deg[mi] > CITY_PLAN_MAX_HARBOR_SLOPE_DEG {
            continue;
        }
        // Outward perpendicular toward water ward centroid.
        let dx = pb.x_m - pa.x_m;
        let dy = pb.y_m - pa.y_m;
        let mut nx = -dy / seg_len;
        let mut ny = dx / seg_len;
        let to_w = (
            complex.wards[water_w].centroid.x_m - complex.wards[inner_w].centroid.x_m,
            complex.wards[water_w].centroid.y_m - complex.wards[inner_w].centroid.y_m,
        );
        if nx * to_w.0 + ny * to_w.1 < 0.0 {
            nx = -nx;
            ny = -ny;
        }
        let ang = ny.atan2(nx);
        let count = ((seg_len / 34.0).floor() as usize).clamp(1, 3);
        for k in 0..count {
            let t = (k as f32 + 0.5) / count as f32;
            let base = CityPoint2::new(pa.x_m + dx * t, pa.y_m + dy * t);
            if piers.iter().any(|p| p.base.distance_to(base) < 22.0) {
                continue;
            }
            let length_m = rng.random_range(26.0..48.0);
            let tip = CityPoint2::new(base.x_m + nx * length_m, base.y_m + ny * length_m);
            let mid_out = CityPoint2::new(
                base.x_m + nx * (length_m * 0.55),
                base.y_m + ny * (length_m * 0.55),
            );
            if matches!(
                terrain.surface[terrain.idx(tip.x_m, tip.y_m)],
                CitySurfaceKind::Ocean | CitySurfaceKind::Lake
            ) && terrain.surface[terrain.idx(mid_out.x_m, mid_out.y_m)].is_water()
            {
                piers.push(CityHarborPier {
                    base,
                    angle_rad: ang,
                    length_m,
                });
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
        if block_area < 120.0 {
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
                0.14,
                CityBuildingZone::Patriciate,
            ),
            WardArchetype::Administration => (
                136.0 + 66.0 * rng.random::<f32>().powi(2),
                0.08 + 0.12 * rng.random::<f32>(),
                0.30,
                0.06,
                CityBuildingZone::Administration,
            ),
            WardArchetype::Military => (
                96.0 + 54.0 * rng.random::<f32>(),
                0.08 + 0.12 * rng.random::<f32>(),
                0.28,
                0.16,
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

        // Identify any curtain-wall edge on this ward so Stage A can carve a curved concentric
        // wall-parallel street strip (Watabou's signature medieval ring-block geometry!).
        let wall_edge_seg: Option<(CityPoint2, CityPoint2)> = {
            let vids = &complex.wards[wid].vertex_ids;
            let mut best_seg: Option<(CityPoint2, CityPoint2, f32)> = None;
            for i in 0..vids.len() {
                let u = vids[i];
                let v = vids[(i + 1) % vids.len()];
                if wall_edge_keys.contains(&edge_key(u, v)) {
                    let a = complex.vertices[u];
                    let b = complex.vertices[v];
                    let len = a.distance_to(b);
                    if best_seg.is_none_or(|s| len > s.2) {
                        best_seg = Some((a, b, len));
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

            // Upgrade grand Patriciate villas & Administration halls into Watabou compound ortho silhouettes!
            let make_compound = matches!(
                arch,
                WardArchetype::Patriciate | WardArchetype::Administration | WardArchetype::Military
            ) && lot_area >= 135.0
                && rng.random::<f32>() < 0.68;

            if make_compound {
                let parts = create_watabou_ortho_building(&lot, 42.0, 0.68, rng);
                if parts.len() >= 2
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
                empty_prob * 0.40
            } else {
                (empty_prob * 1.55).min(0.24)
            };
            if rng.random::<f32>() > effective_empty && comp >= 0.20 && !is_needle_sliver(&half) {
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

/// Clustered contour-aligned agricultural field mosaic on gentle arable slopes (`<= 13 deg`),
/// subdividing selected rural wards into 2-4 irregular plowed fields (Watabou hatched-field style
/// upgraded with Sekai's real terrain contours!).
fn build_restrained_countryside_farms(
    complex: &SharedWardComplex,
    plaza_center: CityPoint2,
    inner_radius: f32,
    urban_dist_m: &[f32],
    outer_roads: &[Vec<CityPoint2>],
    terrain: &TerrainView<'_>,
    rng: &mut ChaCha8Rng,
) -> Vec<CityFarmPatch> {
    let mut farms = Vec::new();
    for wid in 0..complex.wards.len() {
        let w = &complex.wards[wid];
        if w.archetype != WardArchetype::Farmstead {
            continue;
        }
        let raw = complex.ward_polygon(wid);
        let base = inset_uniform_convex(&raw, 4.5);
        if base.len() < 3 {
            continue;
        }
        // Subdivide each rural ward into 2-4 authentic irregular field parcels with hedgerow gaps.
        let mut parcels = vec![base];
        for _split_pass in 0..2 {
            let mut next = Vec::new();
            for poly in parcels {
                let area = signed_area(&poly);
                if area < 2_200.0 || poly.len() < 3 {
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
                let (h1, h2) = cut_convex_with_gap(&poly, mid, dir, 3.2);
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
            if area.abs() < 650.0
                || c.distance_to(plaza_center) < inner_radius * 1.06
                || outer_roads
                    .iter()
                    .any(|r| dist_to_polyline(c.x_m, c.y_m, r) < 16.0)
            {
                continue;
            }
            if !poly.iter().all(|&p| {
                let ti = terrain.idx(p.x_m, p.y_m);
                terrain.surface[ti] == CitySurfaceKind::DryLand
                    && terrain.slope_deg[ti] <= CITY_PLAN_MAX_ARABLE_SLOPE_DEG
                    && urban_dist_m[ti] >= inner_radius * 1.02
            }) {
                continue;
            }
            let ci = terrain.idx(c.x_m, c.y_m);
            let contour_ang = terrain.grad_y[ci].atan2(terrain.grad_x[ci])
                + FRAC_PI_2
                + rng.random_range(-0.18..0.18);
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

/// Allows gentle inward boulevard curvature (up to ~14 deg reflex turn at subdivided artery
/// midpoints) while rejecting sharp concave kinks or inverted vertices.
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
        if sin_ang < -0.26 {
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
    let obb = compute_min_area_obb(poly);
    let min_side = obb.half_w.min(obb.half_h) * 2.0;
    let max_side = obb.half_w.max(obb.half_h) * 2.0;
    min_side < 2.2 || max_side / min_side.max(0.1) > 5.2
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

fn inset_convex_per_edge(poly: &[CityPoint2], edge_insets: &[f32]) -> Vec<CityPoint2> {
    if poly.len() < 3 || poly.len() != edge_insets.len() {
        return Vec::new();
    }
    let mut cur = poly.to_vec();
    ensure_positive_winding(&mut cur);
    let m = poly.len();
    for i in 0..m {
        let d = edge_insets[i];
        if d <= 0.0 {
            continue;
        }
        let a = poly[i];
        let b = poly[(i + 1) % m];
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
    } else if mean_slope > CITY_PLAN_MAX_BUILDABLE_SLOPE_DEG * 0.96
        || (cliff_n as f32 / total) > 0.42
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
