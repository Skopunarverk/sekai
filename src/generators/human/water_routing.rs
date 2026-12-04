//! M3a: Maritime sea lanes, navigable inland rivers, and unfrozen lake waterways.
//!
//! Strictly enforces two physical invariants by construction:
//! 1. **No overland sea canals**: ocean multi-source Voronoi and admissible spherical
//!    ocean A* traverse `nav_ocean` cells only; land cells appear strictly as port
//!    or river-mouth endpoints.
//! 2. **No cross-watershed river jumping**: inland waterways strictly follow navigable
//!    `AtlasRiverSegment` edges or unfrozen `AtlasLake` cells.

use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap, VecDeque};

use crate::engine::BuildCancellation;
use crate::generators::human::routing::{
    greedy_spanner, prune_canonical_urquhart, RouteBuildError,
};
use crate::world::human::constants::{
    ASTAR_HEURISTIC_SAFETY, LAKE_UNFROZEN_MIN_MAT_C, ORBIS_RIVER_COST_RATIO, ORBIS_SEA_COST_RATIO,
    ROUTE_REUSE_MULTIPLIER, SEA_MAX_RAW_COST_KM, SEA_RING_MULTIPLIERS, SEA_VS_LAND_COST_RATIO,
    SPANNER_DETOUR_FACTOR,
};
use crate::world::human::{
    is_navigable_river_reach, ocean_cell_is_ice_free, HabitatSnapshot, PortKind, RawWaterKind,
    RawWaterSegment, RouteCitySeed, SettlementId, WaterRouteNetwork,
};
use crate::world::natural::{climatological_monthly_mean, AtlasTerrainSnapshot, LandOceanKind};
use crate::world::spatial::{central_angle, SphericalSurfaceSnapshot};
use crate::world::{CellId, EdgeId};

/// Precomputed cell-level and edge-level water navigability masks built from
/// `AtlasTerrainSnapshot` (also constructible synthetically in unit tests).
pub(crate) struct WaterTopologyInputs {
    pub nav_ocean: Vec<bool>,
    /// Canonical undirected edges eligible for navigable river/lake transit (land/lake endpoints only).
    pub nav_river_lake_edge: Vec<bool>,
    /// Land cells with a navigable river reach draining directly into an ice-free ocean cell.
    pub navigable_estuary_cells: Vec<bool>,
    /// Per-edge static overland cost (`f32::INFINITY` = impassable), used for same-landmass
    /// sea-vs-land competition.
    pub land_edge_cost: Vec<f32>,
}

/// Builds M3a maritime sea lanes and navigable river/lake waterways from the
/// authoritative natural snapshot, M1 habitat costs, and M2 placed settlements.
pub(crate) fn build_water_network(
    atlas: &AtlasTerrainSnapshot,
    habitat: &HabitatSnapshot,
    cities: &[RouteCitySeed],
    city_component: &[u32],
    cancellation: &BuildCancellation,
) -> Result<WaterRouteNetwork, RouteBuildError> {
    if cancellation.is_cancelled() {
        return Err(RouteBuildError::Cancelled);
    }
    let inputs = extract_water_topology_inputs(atlas, habitat);
    build_water_network_from_inputs(
        atlas.surface(),
        &inputs,
        cities,
        city_component,
        cancellation,
    )
}

fn extract_water_topology_inputs(
    atlas: &AtlasTerrainSnapshot,
    habitat: &HabitatSnapshot,
) -> WaterTopologyInputs {
    let surface = atlas.surface();
    let cells = surface.cells();
    let edges = surface.edges();
    let n = cells.len();
    let m = edges.len();

    let land_ocean = atlas.fields().land_ocean();
    let exposed = atlas.fields().exposed_elevation_m();
    let climate_fields = atlas.climate().fields();
    let sst = climate_fields.monthly_sea_surface_temperature_c().values();
    let air_temp = climate_fields.monthly_air_temperature_c().values();

    let mut nav_ocean = vec![false; n];
    let mut cell_mat = vec![0.0_f32; n];
    for i in 0..n {
        cell_mat[i] = climatological_monthly_mean(&air_temp[i]);
        if land_ocean.get(i) == Some(LandOceanKind::Ocean) && ocean_cell_is_ice_free(&sst[i]) {
            nav_ocean[i] = true;
        }
    }

    let mut nav_river_lake_edge = vec![false; m];
    let mut navigable_estuary_cells = vec![false; n];

    // 1. Navigable river reaches strictly along published `AtlasRiverSegment` edges.
    for reach in atlas.rivers() {
        let u = reach.from_cell as usize;
        let v = reach.to_cell as usize;
        if u >= n || v >= n {
            continue;
        }
        let to_is_ocean = land_ocean.get(v) == Some(LandOceanKind::Ocean);
        if to_is_ocean && !nav_ocean[v] {
            continue;
        }
        for &eid in &cells[u].boundary_edges {
            let ei = eid.raw() as usize;
            let e = &edges[ei];
            let other = if e.cells[0].raw() as usize == u {
                e.cells[1].raw() as usize
            } else {
                e.cells[0].raw() as usize
            };
            if other == v {
                let dist_km = e.center_distance.get() / 1_000.0;
                if is_navigable_river_reach(
                    reach.mean_discharge_m3_s,
                    exposed[u],
                    exposed[v],
                    to_is_ocean,
                    dist_km,
                    cell_mat[u],
                ) {
                    if to_is_ocean {
                        // Estuary land cell `u` connects river (land/lake) to ocean (sea).
                        navigable_estuary_cells[u] = true;
                    } else {
                        nav_river_lake_edge[ei] = true;
                    }
                }
                break;
            }
        }
    }

    // 2. Unfrozen lake shipping edges (interior lake-to-lake + shore-to-lake).
    for (ei, e) in edges.iter().enumerate() {
        let u = e.cells[0].raw() as usize;
        let v = e.cells[1].raw() as usize;
        if land_ocean.get(u) != Some(LandOceanKind::Land)
            || land_ocean.get(v) != Some(LandOceanKind::Land)
        {
            continue;
        }
        if cell_mat[u] <= LAKE_UNFROZEN_MIN_MAT_C || cell_mat[v] <= LAKE_UNFROZEN_MIN_MAT_C {
            continue;
        }
        let lu = atlas.cell_lake_id(u);
        let lv = atlas.cell_lake_id(v);
        let same_lake = match (lu, lv) {
            (Some(a), Some(b)) => a == b,
            (Some(_), None) | (None, Some(_)) => true,
            (None, None) => false,
        };
        if same_lake {
            nav_river_lake_edge[ei] = true;
        }
    }

    WaterTopologyInputs {
        nav_ocean,
        nav_river_lake_edge,
        navigable_estuary_cells,
        land_edge_cost: habitat.land_edge_cost().to_vec(),
    }
}

/// Core M3a water-routing solver operating on surface geometry + precomputed water
/// topology masks (unit-testable directly on synthetic spherical meshes).
pub(crate) fn build_water_network_from_inputs(
    surface: &SphericalSurfaceSnapshot,
    inputs: &WaterTopologyInputs,
    cities: &[RouteCitySeed],
    city_component: &[u32],
    cancellation: &BuildCancellation,
) -> Result<WaterRouteNetwork, RouteBuildError> {
    let cells = surface.cells();
    let edges = surface.edges();
    let n = cells.len();
    let m = edges.len();
    let city_count = cities.len();

    let mut cell_to_city = vec![None; n];
    for (ci, seed) in cities.iter().enumerate() {
        cell_to_city[seed.cell.raw() as usize] = Some(SettlementId::new(ci as u32));
    }

    // Precompute cell land-component IDs for all land cells (needed for unsettled estuary mouths).
    let cell_land_comp =
        compute_cell_land_components(surface, &inputs.land_edge_cost, cities, city_component);

    // -----------------------------------------------------------------------
    // Phase 1: Navigable river & unfrozen lake minimal Steiner subforest
    // -----------------------------------------------------------------------
    let mut river_adj: Vec<Vec<(usize, usize, f64)>> = vec![Vec::new(); n];
    for (ei, e) in edges.iter().enumerate() {
        if !inputs.nav_river_lake_edge[ei] {
            continue;
        }
        let u = e.cells[0].raw() as usize;
        let v = e.cells[1].raw() as usize;
        let len_km = e.center_distance.get() / 1_000.0;
        let cost = len_km * ORBIS_RIVER_COST_RATIO;
        river_adj[u].push((v, ei, cost));
        river_adj[v].push((u, ei, cost));
    }

    let mut river_built_edges = vec![false; m];
    let mut unsettled_mouth_cells: Vec<usize> = Vec::new();
    let mut visited = vec![false; n];
    let mut bfs_q = VecDeque::new();
    for start in 0..n {
        if visited[start] || river_adj[start].is_empty() {
            continue;
        }
        visited[start] = true;
        bfs_q.push_back(start);
        let mut comp_nodes = Vec::new();
        let mut comp_cities = Vec::new();
        let mut comp_unsettled_mouths = Vec::new();
        while let Some(u) = bfs_q.pop_front() {
            comp_nodes.push(u);
            if cell_to_city[u].is_some() {
                comp_cities.push(u);
            } else if inputs.navigable_estuary_cells[u] {
                comp_unsettled_mouths.push(u);
            }
            for &(v, _, _) in &river_adj[u] {
                if !visited[v] {
                    visited[v] = true;
                    bfs_q.push_back(v);
                }
            }
        }
        if comp_cities.is_empty() {
            continue;
        }
        // Only unsettled mouths that have at least one upstream settlement join the sea terminal set.
        let mut terminals = comp_cities.clone();
        for &mouth in &comp_unsettled_mouths {
            terminals.push(mouth);
            unsettled_mouth_cells.push(mouth);
        }
        if terminals.len() < 2 {
            continue;
        }
        terminals.sort_unstable();
        let root = terminals[0];
        let mut dist: HashMap<usize, f64> = HashMap::with_capacity(comp_nodes.len());
        let mut parent: HashMap<usize, (usize, usize)> = HashMap::with_capacity(comp_nodes.len());
        let mut heap = BinaryHeap::new();
        dist.insert(root, 0.0);
        heap.push(MinCostNode {
            cost: 0.0,
            node: root,
        });
        while let Some(MinCostNode { cost: d, node: u }) = heap.pop() {
            if d > dist[&u] {
                continue;
            }
            for &(v, ei, w) in &river_adj[u] {
                let nd = d + w;
                if nd < dist.get(&v).copied().unwrap_or(f64::INFINITY) {
                    dist.insert(v, nd);
                    parent.insert(v, (u, ei));
                    heap.push(MinCostNode { cost: nd, node: v });
                }
            }
        }
        for &term in &terminals[1..] {
            let mut cur = term;
            while let Some(&(p, ei)) = parent.get(&cur) {
                if river_built_edges[ei] {
                    break;
                }
                river_built_edges[ei] = true;
                cur = p;
            }
        }
    }

    if cancellation.is_cancelled() {
        return Err(RouteBuildError::Cancelled);
    }

    // -----------------------------------------------------------------------
    // Phase 2: Maritime sea-ring costs, multi-source ocean Voronoi, Urquhart,
    //          1.6-Spanner, range cap, sea-vs-land competition, & ocean A*
    // -----------------------------------------------------------------------
    let sea_ring = compute_ocean_coast_rings(surface, &inputs.nav_ocean);
    let mut raw_sea_edge_cost = vec![f64::INFINITY; m];
    for (ei, e) in edges.iter().enumerate() {
        let u = e.cells[0].raw() as usize;
        let v = e.cells[1].raw() as usize;
        let u_ocean = inputs.nav_ocean[u];
        let v_ocean = inputs.nav_ocean[v];
        if u_ocean && v_ocean {
            let len_km = e.center_distance.get() / 1_000.0;
            let mult = 0.5 * (sea_ring_multiplier(sea_ring[u]) + sea_ring_multiplier(sea_ring[v]));
            raw_sea_edge_cost[ei] = len_km * mult;
        } else if u_ocean != v_ocean {
            // Harbor approach edge (land port <-> adjacent ice-free ocean cell): ring-1 multiplier 1.0.
            raw_sea_edge_cost[ei] = e.center_distance.get() / 1_000.0;
        }
    }

    // Collect sea terminals: coastal settlements bordering >= 1 ice-free ocean cell
    // plus unsettled navigable river mouths that have upstream river settlements.
    let mut sea_terminals: Vec<SeaTerminal> = Vec::new();
    let mut is_sea_terminal_cell = vec![false; n];
    for (ci, seed) in cities.iter().enumerate() {
        let cell = seed.cell.raw() as usize;
        let has_ocean = cells[cell].boundary_edges.iter().any(|&eid| {
            let e = &edges[eid.raw() as usize];
            let nb = if e.cells[0].raw() as usize == cell {
                e.cells[1].raw() as usize
            } else {
                e.cells[0].raw() as usize
            };
            inputs.nav_ocean[nb]
        });
        if has_ocean {
            is_sea_terminal_cell[cell] = true;
            sea_terminals.push(SeaTerminal {
                cell,
                land_component: city_component[ci],
                is_unsettled_mouth: false,
            });
        }
    }
    unsettled_mouth_cells.sort_unstable();
    unsettled_mouth_cells.dedup();
    for &mouth_cell in &unsettled_mouth_cells {
        if is_sea_terminal_cell[mouth_cell] {
            continue;
        }
        let has_ocean = cells[mouth_cell].boundary_edges.iter().any(|&eid| {
            let e = &edges[eid.raw() as usize];
            let nb = if e.cells[0].raw() as usize == mouth_cell {
                e.cells[1].raw() as usize
            } else {
                e.cells[0].raw() as usize
            };
            inputs.nav_ocean[nb]
        });
        if has_ocean {
            is_sea_terminal_cell[mouth_cell] = true;
            sea_terminals.push(SeaTerminal {
                cell: mouth_cell,
                land_component: cell_land_comp[mouth_cell],
                is_unsettled_mouth: true,
            });
        }
    }

    let mut sea_built_edges = vec![false; m];
    if sea_terminals.len() >= 2 {
        let selected_sea_pairs = select_sea_lane_pairs(
            surface,
            &inputs.nav_ocean,
            &raw_sea_edge_cost,
            &inputs.land_edge_cost,
            &sea_terminals,
            cancellation,
        )?;
        let mut astar_ws = SeaAStarWorkspace::new(n);
        let mut has_any_sea = false;
        for (ta, tb) in selected_sea_pairs {
            if cancellation.is_cancelled() {
                return Err(RouteBuildError::Cancelled);
            }
            let ca = sea_terminals[ta].cell;
            let cb = sea_terminals[tb].cell;
            let (start, goal) = if ca <= cb { (ca, cb) } else { (cb, ca) };
            let step_lb = if has_any_sea {
                ROUTE_REUSE_MULTIPLIER
            } else {
                1.0
            };
            if let Some(path_edges) = run_ocean_astar(
                surface,
                &inputs.nav_ocean,
                &raw_sea_edge_cost,
                &sea_built_edges,
                start,
                goal,
                step_lb,
                &mut astar_ws,
            ) {
                for ei in path_edges {
                    sea_built_edges[ei] = true;
                    has_any_sea = true;
                }
            }
        }
    }

    // -----------------------------------------------------------------------
    // Phase 3: Prune dead-end unsettled river mouths that did not connect to sea,
    //          then compress pure `Sea` and `River` segments separately.
    // -----------------------------------------------------------------------
    let mut cell_has_sea_edge = vec![false; n];
    for (ei, &built) in sea_built_edges.iter().enumerate() {
        if built {
            let e = &edges[ei];
            cell_has_sea_edge[e.cells[0].raw() as usize] = true;
            cell_has_sea_edge[e.cells[1].raw() as usize] = true;
        }
    }
    let mut is_active_river_anchor = vec![false; n];
    for i in 0..n {
        if cell_to_city[i].is_some() || (inputs.navigable_estuary_cells[i] && cell_has_sea_edge[i])
        {
            is_active_river_anchor[i] = true;
        }
    }
    peel_dead_water_leaves(surface, &mut river_built_edges, &is_active_river_anchor);

    let mut segments = Vec::new();
    // Extract Sea segments (any land cell touching sea_built_edges is forced to be an anchor so
    // sea segments never treat a land cell as an interior vertex).
    let mut sea_forced_anchors = vec![false; n];
    for i in 0..n {
        if cell_has_sea_edge[i] && (!inputs.nav_ocean[i] || cell_to_city[i].is_some()) {
            sea_forced_anchors[i] = true;
        }
    }
    extract_water_segments(
        surface,
        &sea_built_edges,
        &raw_sea_edge_cost,
        ORBIS_SEA_COST_RATIO,
        RawWaterKind::Sea,
        &cell_to_city,
        &sea_forced_anchors,
        &mut segments,
    )?;

    // Extract River/Lake segments (settlements and active river-sea mouths are forced anchors).
    let mut river_raw_cost = vec![f64::INFINITY; m];
    for (ei, &built) in river_built_edges.iter().enumerate() {
        if built {
            river_raw_cost[ei] = edges[ei].center_distance.get() / 1_000.0;
        }
    }
    extract_water_segments(
        surface,
        &river_built_edges,
        &river_raw_cost,
        ORBIS_RIVER_COST_RATIO,
        RawWaterKind::River,
        &cell_to_city,
        &is_active_river_anchor,
        &mut segments,
    )?;

    // Derive active per-settlement PortKind from actual incident water segments.
    let mut has_sea_port = vec![false; city_count];
    let mut has_river_port = vec![false; city_count];
    for seg in &segments {
        for sid in [seg.start_settlement, seg.end_settlement]
            .into_iter()
            .flatten()
        {
            let ci = sid.raw() as usize;
            match seg.kind {
                RawWaterKind::Sea => has_sea_port[ci] = true,
                RawWaterKind::River => has_river_port[ci] = true,
            }
        }
    }
    let port_kinds = (0..city_count)
        .map(|ci| match (has_sea_port[ci], has_river_port[ci]) {
            (false, false) => PortKind::None,
            (true, false) => PortKind::Sea,
            (false, true) => PortKind::River,
            (true, true) => PortKind::SeaAndRiver,
        })
        .collect();

    Ok(WaterRouteNetwork {
        segments,
        port_kinds,
    })
}

#[derive(Clone, Copy)]
struct SeaTerminal {
    cell: usize,
    land_component: u32,
    /// Unsettled navigable river mouth connecting an inland river basin to sea (no local road offloading).
    is_unsettled_mouth: bool,
}

fn sea_ring_multiplier(ring: u16) -> f64 {
    match ring {
        0 | 1 => SEA_RING_MULTIPLIERS[0],
        2 => SEA_RING_MULTIPLIERS[1],
        3 => SEA_RING_MULTIPLIERS[2],
        4 => SEA_RING_MULTIPLIERS[3],
        _ => SEA_RING_MULTIPLIERS[4],
    }
}

fn compute_ocean_coast_rings(surface: &SphericalSurfaceSnapshot, nav_ocean: &[bool]) -> Vec<u16> {
    let cells = surface.cells();
    let edges = surface.edges();
    let n = cells.len();
    let mut ring = vec![u16::MAX; n];
    let mut queue = VecDeque::new();
    for i in 0..n {
        if !nav_ocean[i] {
            continue;
        }
        let touches_non_ocean = cells[i].boundary_edges.iter().any(|&eid| {
            let e = &edges[eid.raw() as usize];
            let nb = if e.cells[0].raw() as usize == i {
                e.cells[1].raw() as usize
            } else {
                e.cells[0].raw() as usize
            };
            !nav_ocean[nb]
        });
        if touches_non_ocean {
            ring[i] = 1;
            queue.push_back(i);
        }
    }
    while let Some(u) = queue.pop_front() {
        let next_r = ring[u].saturating_add(1);
        for &eid in &cells[u].boundary_edges {
            let e = &edges[eid.raw() as usize];
            let v = if e.cells[0].raw() as usize == u {
                e.cells[1].raw() as usize
            } else {
                e.cells[0].raw() as usize
            };
            if nav_ocean[v] && ring[v] == u16::MAX {
                ring[v] = next_r;
                queue.push_back(v);
            }
        }
    }
    ring
}

fn compute_cell_land_components(
    surface: &SphericalSurfaceSnapshot,
    land_edge_cost: &[f32],
    cities: &[RouteCitySeed],
    city_component: &[u32],
) -> Vec<u32> {
    let cells = surface.cells();
    let edges = surface.edges();
    let n = cells.len();
    let mut comp = vec![u32::MAX; n];
    let mut queue = VecDeque::new();
    for (ci, seed) in cities.iter().enumerate() {
        let start = seed.cell.raw() as usize;
        let cid = city_component[ci];
        if cid == u32::MAX || comp[start] != u32::MAX {
            continue;
        }
        comp[start] = cid;
        queue.push_back(start);
        while let Some(u) = queue.pop_front() {
            for &eid in &cells[u].boundary_edges {
                let ei = eid.raw() as usize;
                if !land_edge_cost[ei].is_finite() {
                    continue;
                }
                let e = &edges[ei];
                let v = if e.cells[0].raw() as usize == u {
                    e.cells[1].raw() as usize
                } else {
                    e.cells[0].raw() as usize
                };
                if comp[v] == u32::MAX {
                    comp[v] = cid;
                    queue.push_back(v);
                }
            }
        }
    }
    comp
}

#[derive(Clone, Copy)]
struct OceanVoronoiState {
    cost: f64,
    owner: usize,
    cell: usize,
}

impl PartialEq for OceanVoronoiState {
    fn eq(&self, other: &Self) -> bool {
        self.cost.to_bits() == other.cost.to_bits()
            && self.owner == other.owner
            && self.cell == other.cell
    }
}

impl Eq for OceanVoronoiState {}

impl Ord for OceanVoronoiState {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .cost
            .total_cmp(&self.cost)
            .then_with(|| other.owner.cmp(&self.owner))
            .then_with(|| other.cell.cmp(&self.cell))
    }
}

impl PartialOrd for OceanVoronoiState {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

fn select_sea_lane_pairs(
    surface: &SphericalSurfaceSnapshot,
    nav_ocean: &[bool],
    raw_sea_edge_cost: &[f64],
    land_edge_cost: &[f32],
    terminals: &[SeaTerminal],
    cancellation: &BuildCancellation,
) -> Result<Vec<(usize, usize)>, RouteBuildError> {
    let cells = surface.cells();
    let edges = surface.edges();
    let n = cells.len();
    let k = terminals.len();

    // 1. Multi-source Voronoi strictly over `nav_ocean` cells, seeded from each terminal's
    //    adjacent ice-free ocean cells (so no wave ever passes through non-ocean land).
    let mut dist = vec![f64::INFINITY; n];
    let mut owner = vec![usize::MAX; n];
    let mut heap = BinaryHeap::with_capacity(k * 8);
    let mut pair_weights: HashMap<(usize, usize), f64> = HashMap::new();

    for (ti, term) in terminals.iter().enumerate() {
        let u = term.cell;
        for &eid in &cells[u].boundary_edges {
            let ei = eid.raw() as usize;
            let e = &edges[ei];
            let v = if e.cells[0].raw() as usize == u {
                e.cells[1].raw() as usize
            } else {
                e.cells[0].raw() as usize
            };
            if !nav_ocean[v] {
                continue;
            }
            let w = raw_sea_edge_cost[ei];
            if !w.is_finite() {
                continue;
            }
            if w < dist[v] || (w == dist[v] && ti < owner[v]) {
                dist[v] = w;
                owner[v] = ti;
                heap.push(OceanVoronoiState {
                    cost: w,
                    owner: ti,
                    cell: v,
                });
            }
        }
    }

    while let Some(OceanVoronoiState {
        cost,
        owner: own,
        cell: u,
    }) = heap.pop()
    {
        if cost > dist[u] || (cost == dist[u] && own > owner[u]) {
            continue;
        }
        for &eid in &cells[u].boundary_edges {
            let ei = eid.raw() as usize;
            let e = &edges[ei];
            let v = if e.cells[0].raw() as usize == u {
                e.cells[1].raw() as usize
            } else {
                e.cells[0].raw() as usize
            };
            if !nav_ocean[v] {
                continue;
            }
            let w = raw_sea_edge_cost[ei];
            if !w.is_finite() {
                continue;
            }
            let nc = cost + w;
            if nc < dist[v] || (nc == dist[v] && own < owner[v]) {
                dist[v] = nc;
                owner[v] = own;
                heap.push(OceanVoronoiState {
                    cost: nc,
                    owner: own,
                    cell: v,
                });
            }
        }
    }

    if cancellation.is_cancelled() {
        return Err(RouteBuildError::Cancelled);
    }

    let mut record_pair = |a: usize, b: usize, cand: f64| {
        if a == b || !cand.is_finite() {
            return;
        }
        let key = if a < b { (a, b) } else { (b, a) };
        pair_weights
            .entry(key)
            .and_modify(|cur| {
                if cand < *cur {
                    *cur = cand;
                }
            })
            .or_insert(cand);
    };

    // Detect 1-cell narrow straits where another terminal directly borders an ocean cell claimed by `owner[v]`.
    for (ti, term) in terminals.iter().enumerate() {
        let u = term.cell;
        for &eid in &cells[u].boundary_edges {
            let ei = eid.raw() as usize;
            let e = &edges[ei];
            let v = if e.cells[0].raw() as usize == u {
                e.cells[1].raw() as usize
            } else {
                e.cells[0].raw() as usize
            };
            if nav_ocean[v] && owner[v] != usize::MAX && owner[v] != ti {
                record_pair(ti, owner[v], raw_sea_edge_cost[ei] + dist[v]);
            }
        }
    }

    // Standard Mehlhorn Voronoi frontier scan across ocean-ocean edges.
    for (ei, e) in edges.iter().enumerate() {
        let u = e.cells[0].raw() as usize;
        let v = e.cells[1].raw() as usize;
        if !nav_ocean[u] || !nav_ocean[v] {
            continue;
        }
        let oa = owner[u];
        let ob = owner[v];
        if oa != usize::MAX && ob != usize::MAX && oa != ob {
            record_pair(oa, ob, dist[u] + raw_sea_edge_cost[ei] + dist[v]);
        }
    }

    // 2. Canonical weighted Urquhart + Althöfer (1993) greedy 1.6-Spanner (DRY with `routing.rs`).
    let mut edge_list: Vec<(usize, usize, f64)> = pair_weights
        .into_iter()
        .map(|((a, b), w)| (a, b, w))
        .collect();
    edge_list.sort_by(|&(a1, b1, w1), &(a2, b2, w2)| {
        let k1 = (w1.to_bits(), a1.min(b1), a1.max(b1));
        let k2 = (w2.to_bits(), a2.min(b2), a2.max(b2));
        k1.cmp(&k2)
    });

    let urquhart_edges = prune_canonical_urquhart(k, &edge_list);
    let spanner_pairs = greedy_spanner(k, &urquhart_edges, SPANNER_DETOUR_FACTOR);

    // Lookup weights for range cap & same-landmass sea-vs-land competition.
    let mut urq_weight: HashMap<(usize, usize), f64> = HashMap::with_capacity(urquhart_edges.len());
    for &(a, b, w) in &urquhart_edges {
        urq_weight.insert((a.min(b), a.max(b)), w);
    }

    let mut land_d = vec![f64::INFINITY; n];
    let mut land_touched = Vec::new();
    let mut land_heap = BinaryHeap::new();
    let mut kept = Vec::new();

    for (ta, tb) in spanner_pairs {
        if cancellation.is_cancelled() {
            return Err(RouteBuildError::Cancelled);
        }
        let sea_w = urq_weight[&(ta.min(tb), ta.max(tb))];
        if sea_w > SEA_MAX_RAW_COST_KM {
            continue;
        }
        let comp_a = terminals[ta].land_component;
        let comp_b = terminals[tb].land_component;
        // Skip overland competition when either endpoint is an unsettled river mouth
        // (inland barge cargo stays on water instead of offloading at an empty estuary).
        if !terminals[ta].is_unsettled_mouth
            && !terminals[tb].is_unsettled_mouth
            && comp_a != u32::MAX
            && comp_a == comp_b
        {
            let cap = SEA_VS_LAND_COST_RATIO * sea_w;
            let land_w = bounded_static_land_distance(
                surface,
                land_edge_cost,
                terminals[ta].cell,
                terminals[tb].cell,
                cap,
                &mut land_d,
                &mut land_touched,
                &mut land_heap,
            );
            if land_w <= cap {
                continue;
            }
        }
        kept.push((ta, tb));
    }

    Ok(kept)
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

#[allow(clippy::too_many_arguments)]
fn bounded_static_land_distance(
    surface: &SphericalSurfaceSnapshot,
    land_edge_cost: &[f32],
    start: usize,
    goal: usize,
    cap: f64,
    dist: &mut [f64],
    touched: &mut Vec<usize>,
    heap: &mut BinaryHeap<MinCostNode>,
) -> f64 {
    if start == goal {
        return 0.0;
    }
    let cells = surface.cells();
    let edges = surface.edges();
    touched.clear();
    heap.clear();
    dist[start] = 0.0;
    touched.push(start);
    heap.push(MinCostNode {
        cost: 0.0,
        node: start,
    });
    let mut best = f64::INFINITY;
    while let Some(MinCostNode { cost: d, node: u }) = heap.pop() {
        if d > cap {
            break;
        }
        if d > dist[u] {
            continue;
        }
        if u == goal {
            best = d;
            break;
        }
        for &eid in &cells[u].boundary_edges {
            let ei = eid.raw() as usize;
            let lw = f64::from(land_edge_cost[ei]);
            if !lw.is_finite() {
                continue;
            }
            let e = &edges[ei];
            let v = if e.cells[0].raw() as usize == u {
                e.cells[1].raw() as usize
            } else {
                e.cells[0].raw() as usize
            };
            let nd = d + lw;
            if nd <= cap && nd < dist[v] {
                if dist[v].is_infinite() {
                    touched.push(v);
                }
                dist[v] = nd;
                heap.push(MinCostNode { cost: nd, node: v });
            }
        }
    }
    for &u in touched.iter() {
        dist[u] = f64::INFINITY;
    }
    best
}

#[derive(Clone, Copy)]
struct AStarNode {
    f: f64,
    g: f64,
    cell: usize,
}

impl PartialEq for AStarNode {
    fn eq(&self, other: &Self) -> bool {
        self.f.to_bits() == other.f.to_bits()
            && self.g.to_bits() == other.g.to_bits()
            && self.cell == other.cell
    }
}

impl Eq for AStarNode {}

impl Ord for AStarNode {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .f
            .total_cmp(&self.f)
            .then_with(|| other.g.total_cmp(&self.g))
            .then_with(|| other.cell.cmp(&self.cell))
    }
}

impl PartialOrd for AStarNode {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

struct SeaAStarWorkspace {
    g: Vec<f64>,
    parent_cell: Vec<usize>,
    parent_edge: Vec<usize>,
    h_cache: Vec<f64>,
    h_stamp: Vec<u32>,
    cur_stamp: u32,
    touched: Vec<usize>,
    heap: BinaryHeap<AStarNode>,
}

impl SeaAStarWorkspace {
    fn new(cell_count: usize) -> Self {
        Self {
            g: vec![f64::INFINITY; cell_count],
            parent_cell: vec![usize::MAX; cell_count],
            parent_edge: vec![usize::MAX; cell_count],
            h_cache: vec![0.0; cell_count],
            h_stamp: vec![0; cell_count],
            cur_stamp: 0,
            touched: Vec::with_capacity(1024),
            heap: BinaryHeap::with_capacity(1024),
        }
    }

    #[inline]
    fn next_stamp(&mut self) -> u32 {
        self.cur_stamp = self.cur_stamp.wrapping_add(1);
        if self.cur_stamp == 0 {
            self.h_stamp.fill(0);
            self.cur_stamp = 1;
        }
        self.cur_stamp
    }
}

/// Direction-independent admissible spherical ocean A* strictly forbidding overland
/// intermediate cells: expands `start -> nav_ocean* -> goal` only.
#[allow(clippy::too_many_arguments)]
fn run_ocean_astar(
    surface: &SphericalSurfaceSnapshot,
    nav_ocean: &[bool],
    raw_sea_edge_cost: &[f64],
    sea_built_edges: &[bool],
    start: usize,
    goal: usize,
    step_lb_mult: f64,
    ws: &mut SeaAStarWorkspace,
) -> Option<Vec<usize>> {
    if start == goal {
        return None;
    }
    let cells = surface.cells();
    let edges = surface.edges();
    let radius_km = surface.radius().get() / 1_000.0;
    let goal_dir = cells[goal].site;
    let h_scale = step_lb_mult * ASTAR_HEURISTIC_SAFETY * radius_km;
    let stamp = ws.next_stamp();

    ws.touched.clear();
    ws.heap.clear();
    ws.g[start] = 0.0;
    ws.touched.push(start);
    let h0 = h_scale * central_angle(cells[start].site, goal_dir);
    ws.h_cache[start] = h0;
    ws.h_stamp[start] = stamp;
    ws.heap.push(AStarNode {
        f: h0,
        g: 0.0,
        cell: start,
    });

    let mut reached = false;
    while let Some(AStarNode { g, cell: u, .. }) = ws.heap.pop() {
        if g > ws.g[u] {
            continue;
        }
        if u == goal {
            reached = true;
            break;
        }
        // Only `start` (land port) and `nav_ocean` cells may expand; never traverse intermediate land.
        if u != start && !nav_ocean[u] {
            continue;
        }
        for &eid in &cells[u].boundary_edges {
            let ei = eid.raw() as usize;
            let e = &edges[ei];
            let v = if e.cells[0].raw() as usize == u {
                e.cells[1].raw() as usize
            } else {
                e.cells[0].raw() as usize
            };
            // From `start` (land port), we MUST step into `nav_ocean` first (never land->land).
            if u == start && !nav_ocean[v] {
                continue;
            }
            // From an ocean cell, we may step into `nav_ocean` OR directly into `goal`.
            if u != start && !nav_ocean[v] && v != goal {
                continue;
            }
            let base = raw_sea_edge_cost[ei];
            if !base.is_finite() {
                continue;
            }
            let mult = if sea_built_edges[ei] {
                ROUTE_REUSE_MULTIPLIER
            } else {
                1.0
            };
            let ng = g + base * mult;
            if ng < ws.g[v] {
                if ws.g[v].is_infinite() {
                    ws.touched.push(v);
                }
                ws.g[v] = ng;
                ws.parent_cell[v] = u;
                ws.parent_edge[v] = ei;
                let h = if v == goal {
                    0.0
                } else if ws.h_stamp[v] == stamp {
                    ws.h_cache[v]
                } else {
                    let hv = h_scale * central_angle(cells[v].site, goal_dir);
                    ws.h_cache[v] = hv;
                    ws.h_stamp[v] = stamp;
                    hv
                };
                ws.heap.push(AStarNode {
                    f: ng + h,
                    g: ng,
                    cell: v,
                });
            }
        }
    }

    let result = if reached {
        let mut path_edges = Vec::new();
        let mut cur = goal;
        while cur != start {
            let pe = ws.parent_edge[cur];
            let pc = ws.parent_cell[cur];
            if pe == usize::MAX || pc == usize::MAX {
                break;
            }
            path_edges.push(pe);
            cur = pc;
        }
        path_edges.reverse();
        Some(path_edges)
    } else {
        None
    };

    for &u in &ws.touched {
        ws.g[u] = f64::INFINITY;
        ws.parent_cell[u] = usize::MAX;
        ws.parent_edge[u] = usize::MAX;
    }
    result
}

/// Peels degree-1 non-anchor leaves from a built water edge mask in `O(|E|)` time.
fn peel_dead_water_leaves(
    surface: &SphericalSurfaceSnapshot,
    built_edges: &mut [bool],
    is_anchor: &[bool],
) {
    let cells = surface.cells();
    let edges = surface.edges();
    let n = cells.len();
    let mut deg = vec![0usize; n];
    for (ei, &built) in built_edges.iter().enumerate() {
        if built {
            let e = &edges[ei];
            deg[e.cells[0].raw() as usize] += 1;
            deg[e.cells[1].raw() as usize] += 1;
        }
    }
    let mut queue = VecDeque::new();
    for i in 0..n {
        if deg[i] == 1 && !is_anchor[i] {
            queue.push_back(i);
        }
    }
    while let Some(u) = queue.pop_front() {
        if deg[u] != 1 || is_anchor[u] {
            continue;
        }
        for &eid in &cells[u].boundary_edges {
            let ei = eid.raw() as usize;
            if built_edges[ei] {
                built_edges[ei] = false;
                let e = &edges[ei];
                let v = if e.cells[0].raw() as usize == u {
                    e.cells[1].raw() as usize
                } else {
                    e.cells[0].raw() as usize
                };
                deg[u] -= 1;
                deg[v] -= 1;
                if deg[v] == 1 && !is_anchor[v] {
                    queue.push_back(v);
                }
                break;
            }
        }
    }
}

/// Extracts anchor-compressed water segments from a single-mode built edge mask.
#[allow(clippy::too_many_arguments)]
fn extract_water_segments(
    surface: &SphericalSurfaceSnapshot,
    built_edges: &[bool],
    raw_edge_cost: &[f64],
    orbis_ratio: f64,
    kind: RawWaterKind,
    cell_to_city: &[Option<SettlementId>],
    forced_anchor: &[bool],
    out: &mut Vec<RawWaterSegment>,
) -> Result<(), RouteBuildError> {
    let cells = surface.cells();
    let edges = surface.edges();
    let n = cells.len();
    let m = edges.len();

    let mut incident: Vec<Vec<(usize, usize)>> = vec![Vec::new(); n];
    for (ei, &built) in built_edges.iter().enumerate() {
        if !built {
            continue;
        }
        let e = &edges[ei];
        let u = e.cells[0].raw() as usize;
        let v = e.cells[1].raw() as usize;
        incident[u].push((v, ei));
        incident[v].push((u, ei));
    }
    for list in &mut incident {
        list.sort_unstable_by_key(|&(_, ei)| ei);
    }

    let mut is_anchor = vec![false; n];
    for i in 0..n {
        let deg = incident[i].len();
        if deg > 0 && (deg != 2 || cell_to_city[i].is_some() || forced_anchor[i]) {
            is_anchor[i] = true;
        }
    }

    let mut visited_edge = vec![false; m];
    for start in 0..n {
        if !is_anchor[start] {
            continue;
        }
        for &(first_next, first_ei) in &incident[start] {
            if visited_edge[first_ei] {
                continue;
            }
            visited_edge[first_ei] = true;
            let mut seg_cells = vec![
                CellId::from_raw(start as u32),
                CellId::from_raw(first_next as u32),
            ];
            let mut seg_edges = vec![EdgeId::from_raw(first_ei as u32)];
            let mut length_km = edges[first_ei].center_distance.get() / 1_000.0;
            let mut travel_cost_km = raw_edge_cost[first_ei] * orbis_ratio;

            let mut cur = first_next;
            while !is_anchor[cur] {
                let mut advanced = false;
                for &(nb, ei) in &incident[cur] {
                    if !visited_edge[ei] {
                        visited_edge[ei] = true;
                        seg_cells.push(CellId::from_raw(nb as u32));
                        seg_edges.push(EdgeId::from_raw(ei as u32));
                        length_km += edges[ei].center_distance.get() / 1_000.0;
                        travel_cost_km += raw_edge_cost[ei] * orbis_ratio;
                        cur = nb;
                        advanced = true;
                        break;
                    }
                }
                if !advanced {
                    break;
                }
            }

            let end_cell = seg_cells[seg_cells.len() - 1].raw() as usize;
            out.push(RawWaterSegment {
                kind,
                cells: seg_cells,
                edges: seg_edges,
                start_settlement: cell_to_city[start],
                end_settlement: cell_to_city[end_cell],
                length_km,
                travel_cost_km,
            });
        }
    }

    // Handle any rare pure-ocean anchorless cycle deterministically by breaking at its min cell ID.
    for (ei, &built) in built_edges.iter().enumerate() {
        if built && !visited_edge[ei] {
            let e = &edges[ei];
            let start = (e.cells[0].raw() as usize).min(e.cells[1].raw() as usize);
            let next = if start == e.cells[0].raw() as usize {
                e.cells[1].raw() as usize
            } else {
                e.cells[0].raw() as usize
            };
            visited_edge[ei] = true;
            let mut seg_cells = vec![
                CellId::from_raw(start as u32),
                CellId::from_raw(next as u32),
            ];
            let mut seg_edges = vec![EdgeId::from_raw(ei as u32)];
            let mut length_km = e.center_distance.get() / 1_000.0;
            let mut travel_cost_km = raw_edge_cost[ei] * orbis_ratio;
            let mut cur = next;
            while cur != start {
                let mut advanced = false;
                for &(nb, nei) in &incident[cur] {
                    if !visited_edge[nei] {
                        visited_edge[nei] = true;
                        seg_cells.push(CellId::from_raw(nb as u32));
                        seg_edges.push(EdgeId::from_raw(nei as u32));
                        length_km += edges[nei].center_distance.get() / 1_000.0;
                        travel_cost_km += raw_edge_cost[nei] * orbis_ratio;
                        cur = nb;
                        advanced = true;
                        break;
                    }
                }
                if !advanced {
                    break;
                }
            }
            let end_cell = seg_cells[seg_cells.len() - 1].raw() as usize;
            out.push(RawWaterSegment {
                kind,
                cells: seg_cells,
                edges: seg_edges,
                start_settlement: cell_to_city[start],
                end_settlement: cell_to_city[end_cell],
                length_km,
                travel_cost_km,
            });
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;
    use crate::generators::spatial::GeodesicVoronoiBuilder;
    use crate::world::{Meters, SphericalSpaceSpec};

    fn test_surface() -> SphericalSurfaceSnapshot {
        GeodesicVoronoiBuilder::build(&SphericalSpaceSpec {
            radius: Meters::new(6_371_000.0).unwrap(),
            target_cell_count: 162,
        })
        .expect("icosahedral sphere")
    }

    #[test]
    fn river_routing_never_jumps_across_parallel_watersheds() {
        let surface = test_surface();
        let cells = surface.cells();
        let edges = surface.edges();
        let n = cells.len();
        let m = edges.len();

        // Pick two adjacent cells `a0` and `b0` belonging to TWO separate rivers
        // (no navigable river edge connecting them).
        let e_sep = &edges[0];
        let a0 = e_sep.cells[0].raw() as usize;
        let b0 = e_sep.cells[1].raw() as usize;
        let a1 = cells[a0]
            .boundary_edges
            .iter()
            .filter_map(|&eid| {
                let e = &edges[eid.raw() as usize];
                let nb = if e.cells[0].raw() as usize == a0 {
                    e.cells[1].raw() as usize
                } else {
                    e.cells[0].raw() as usize
                };
                (nb != b0).then_some((nb, eid.raw() as usize))
            })
            .next()
            .expect("a1");
        let b1 = cells[b0]
            .boundary_edges
            .iter()
            .filter_map(|&eid| {
                let e = &edges[eid.raw() as usize];
                let nb = if e.cells[0].raw() as usize == b0 {
                    e.cells[1].raw() as usize
                } else {
                    e.cells[0].raw() as usize
                };
                (nb != a0 && nb != a1.0).then_some((nb, eid.raw() as usize))
            })
            .next()
            .expect("b1");

        let mut nav_river_lake_edge = vec![false; m];
        nav_river_lake_edge[a1.1] = true;
        nav_river_lake_edge[b1.1] = true;
        let inputs = WaterTopologyInputs {
            nav_ocean: vec![false; n],
            nav_river_lake_edge,
            navigable_estuary_cells: vec![false; n],
            land_edge_cost: vec![100.0; m],
        };
        let cities = vec![
            RouteCitySeed {
                cell: CellId::from_raw(a0 as u32),
                catchment_weight: 1000.0,
                is_major: false,
            },
            RouteCitySeed {
                cell: CellId::from_raw(a1.0 as u32),
                catchment_weight: 1000.0,
                is_major: false,
            },
            RouteCitySeed {
                cell: CellId::from_raw(b0 as u32),
                catchment_weight: 1000.0,
                is_major: false,
            },
            RouteCitySeed {
                cell: CellId::from_raw(b1.0 as u32),
                catchment_weight: 1000.0,
                is_major: false,
            },
        ];
        let net = build_water_network_from_inputs(
            &surface,
            &inputs,
            &cities,
            &[0, 0, 0, 0],
            &BuildCancellation::new(),
        )
        .expect("water network");

        assert_eq!(net.segments.len(), 2);
        for seg in &net.segments {
            assert_eq!(seg.kind, RawWaterKind::River);
            for &eid in &seg.edges {
                assert_ne!(
                    eid, e_sep.id,
                    "river route must never cross between parallel watersheds"
                );
            }
        }
    }

    #[test]
    fn sea_routing_never_cuts_through_land_isthmus_and_respects_sea_vs_land_competition() {
        let surface = test_surface();
        let cells = surface.cells();
        let edges = surface.edges();
        let n = cells.len();
        let m = edges.len();

        // Build a synthetic archipelago: entire globe is navigable ocean except two small land islands
        // (cell 0 on island A, and a distant cell on island B) + an intervening land barrier cell.
        let mut nav_ocean = vec![true; n];
        let port_a = 0usize;
        // Find a 2-ring neighbor of `port_a` to host `port_b`, separated by ocean.
        let ring1: HashSet<usize> = cells[port_a]
            .boundary_edges
            .iter()
            .map(|&eid| {
                let e = &edges[eid.raw() as usize];
                if e.cells[0].raw() as usize == port_a {
                    e.cells[1].raw() as usize
                } else {
                    e.cells[0].raw() as usize
                }
            })
            .collect();
        // Pick a deterministic ring-2 island cell separated from `port_a` by one ring-1
        // land blocker cell, staying well inside `SEA_MAX_RAW_COST_KM`.
        let mut ring1_sorted: Vec<usize> = ring1.iter().copied().collect();
        ring1_sorted.sort_unstable();
        let blocker = ring1_sorted[0];
        let port_b = cells[blocker]
            .boundary_edges
            .iter()
            .filter_map(|&eid| {
                let e = &edges[eid.raw() as usize];
                let nb = if e.cells[0].raw() as usize == blocker {
                    e.cells[1].raw() as usize
                } else {
                    e.cells[0].raw() as usize
                };
                (nb != port_a && !ring1.contains(&nb)).then_some(nb)
            })
            .min()
            .expect("ring-2 island cell across blocker");
        nav_ocean[port_a] = false;
        nav_ocean[port_b] = false;
        nav_ocean[blocker] = false;

        let mut land_edge_cost = vec![f32::INFINITY; m];
        for (ei, e) in edges.iter().enumerate() {
            let u = e.cells[0].raw() as usize;
            let v = e.cells[1].raw() as usize;
            if !nav_ocean[u] && !nav_ocean[v] {
                land_edge_cost[ei] = (e.center_distance.get() / 1_000.0) as f32;
            }
        }

        let inputs = WaterTopologyInputs {
            nav_ocean: nav_ocean.clone(),
            nav_river_lake_edge: vec![false; m],
            navigable_estuary_cells: vec![false; n],
            land_edge_cost,
        };
        let cities = vec![
            RouteCitySeed {
                cell: CellId::from_raw(port_a as u32),
                catchment_weight: 2000.0,
                is_major: false,
            },
            RouteCitySeed {
                cell: CellId::from_raw(port_b as u32),
                catchment_weight: 1800.0,
                is_major: false,
            },
        ];
        let net = build_water_network_from_inputs(
            &surface,
            &inputs,
            &cities,
            &[0, 1], // distinct islands -> cross-landmass maritime link required
            &BuildCancellation::new(),
        )
        .expect("sea network");

        assert!(
            !net.segments.is_empty(),
            "distinct coastal islands must connect by sea lane"
        );
        assert_eq!(net.port_kinds, vec![PortKind::Sea, PortKind::Sea]);
        for seg in &net.segments {
            assert_eq!(seg.kind, RawWaterKind::Sea);
            for &mid in &seg.cells[1..(seg.cells.len() - 1)] {
                assert!(
                    nav_ocean[mid.raw() as usize],
                    "sea route interior cell {} must be strictly ocean, never land",
                    mid.raw()
                );
                assert_ne!(mid.raw() as usize, blocker);
            }
        }
    }

    #[test]
    fn same_landmass_flat_coast_prefers_land_road_while_mountain_barrier_opens_sea_lane() {
        let surface = test_surface();
        let cells = surface.cells();
        let edges = surface.edges();
        let n = cells.len();
        let m = edges.len();

        // Pick two adjacent coastal cells `a` and `b` on the same landmass bordering ocean.
        let e0 = &edges[0];
        let a = e0.cells[0].raw() as usize;
        let b = e0.cells[1].raw() as usize;
        let mut nav_ocean = vec![true; n];
        nav_ocean[a] = false;
        nav_ocean[b] = false;

        let cities = vec![
            RouteCitySeed {
                cell: CellId::from_raw(a as u32),
                catchment_weight: 1000.0,
                is_major: false,
            },
            RouteCitySeed {
                cell: CellId::from_raw(b as u32),
                catchment_weight: 1000.0,
                is_major: false,
            },
        ];

        // Case 1: Flat land edge (cost = 1.0 * L_km) -> land wins, 0 sea routes.
        let mut flat_land = vec![f32::INFINITY; m];
        flat_land[0] = (e0.center_distance.get() / 1_000.0) as f32;
        let net_flat = build_water_network_from_inputs(
            &surface,
            &WaterTopologyInputs {
                nav_ocean: nav_ocean.clone(),
                nav_river_lake_edge: vec![false; m],
                navigable_estuary_cells: vec![false; n],
                land_edge_cost: flat_land,
            },
            &cities,
            &[0, 0],
            &BuildCancellation::new(),
        )
        .expect("flat coast");
        assert!(
            net_flat.segments.is_empty(),
            "flat adjacent coast on same landmass must prefer land road"
        );

        // Case 2: Extreme coastal mountain barrier (cost = 20.0 * L_km > 2.5 * sea) -> sea wins!
        let mut mtn_land = vec![f32::INFINITY; m];
        mtn_land[0] = (e0.center_distance.get() / 1_000.0 * 20.0) as f32;
        let net_mtn = build_water_network_from_inputs(
            &surface,
            &WaterTopologyInputs {
                nav_ocean,
                nav_river_lake_edge: vec![false; m],
                navigable_estuary_cells: vec![false; n],
                land_edge_cost: mtn_land,
            },
            &cities,
            &[0, 0],
            &BuildCancellation::new(),
        )
        .expect("mountain coast");
        assert!(
            !net_mtn.segments.is_empty(),
            "impassable mountain coast on same landmass must open maritime lane"
        );
    }
}
