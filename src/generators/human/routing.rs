//! M2-B: Pure decoupled spherical route-network builder (`build_route_network`).
//!
//! Operates solely on `SphericalSurfaceSnapshot` + `RouteNetworkInput` so both M2
//! (geographic backbone) and future M4 (civilization/polity roads) share one
//! routing solver with zero refactoring (spec §2.1 & §4.2).

use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap};

use thiserror::Error;

use crate::engine::BuildCancellation;
use crate::world::human::constants::{
    ASTAR_HEURISTIC_SAFETY, RIVER_DISCHARGE_REF_M3_S, ROUTE_CITY_NODE_MULTIPLIER,
    ROUTE_FORD_COST_COEFF, ROUTE_OPEN_NODE_MULTIPLIER, ROUTE_REUSE_MULTIPLIER,
    SPANNER_DETOUR_FACTOR,
};
use crate::world::human::{
    RawRouteSegment, RouteNetwork, RouteNetworkInput, RouteSegmentId, SettlementId,
};
use crate::world::spatial::{central_angle, SphericalSurfaceSnapshot};
use crate::world::{CellId, EdgeId, SurfaceVertexId};

/// Sentinel bank sector allowing free entry/exit ONLY at the A* start city cell.
const FREE_START_SECTOR: u8 = u8::MAX;

/// Errors returned by the pure spherical route-network builder.
#[derive(Debug, Error)]
pub enum RouteBuildError {
    /// Generation stopped because the caller cancelled the build.
    #[error("route network generation cancelled")]
    Cancelled,
    /// Input slices did not match the surface topology.
    #[error("route network input mismatch: {0}")]
    InvalidInput(&'static str),
    /// An isolated anchorless cycle (all degree-2 non-city vertices) was encountered.
    #[error("unexpected anchorless road cycle containing edge {edge:?}")]
    AnchorlessCycle { edge: EdgeId },
}

/// Builds the macro overland road topology in two rounds (Round 1: `is_major` hubs;
/// Round 2: all settlements) using Mehlhorn multi-source Voronoi neighbor graphs,
/// canonical weighted Urquhart pruning, Althöfer (1993) greedy 1.6-Spanner pruning,
/// direction-independent symmetric admissible A* with exact Voronoi-vertex bank-side
/// river-ford accounting, Round-2 concrete witness-path parallel spur suppression,
/// and anchor-compressed segment extraction.
///
/// # Errors
///
/// Returns [`RouteBuildError`] on cancellation, invalid inputs, or an anchorless road cycle.
pub fn build_route_network(
    surface: &SphericalSurfaceSnapshot,
    input: &RouteNetworkInput<'_>,
    cancellation: &BuildCancellation,
) -> Result<RouteNetwork, RouteBuildError> {
    let cells = surface.cells();
    let edges = surface.edges();
    let cell_count = cells.len();
    let edge_count = edges.len();

    if input.edge_cost.len() != edge_count {
        return Err(RouteBuildError::InvalidInput(
            "edge_cost length does not match surface edge count",
        ));
    }
    if input.major_river_edge_q.len() != edge_count {
        return Err(RouteBuildError::InvalidInput(
            "major_river_edge_q length does not match surface edge count",
        ));
    }

    let mut cell_to_city = vec![None; cell_count];
    for (idx, seed) in input.cities.iter().enumerate() {
        let c = seed.cell.raw() as usize;
        if c >= cell_count {
            return Err(RouteBuildError::InvalidInput("city cell out of range"));
        }
        if cell_to_city[c].is_some() {
            return Err(RouteBuildError::InvalidInput(
                "duplicate city seed on the same cell",
            ));
        }
        cell_to_city[c] = Some(SettlementId::new(idx as u32));
    }

    // Build precomputed static adjacency + bank-side river-sector topology once.
    let topology = BankRoutingTopology::build(surface, input.edge_cost, input.major_river_edge_q);

    // Compute exact global lower-bound multiplier over all traversable edges:
    // if no traversable edge connects two cities directly, every step has
    // `0.5 * (mult_u + mult_v) >= 1.5`, so `m_reuse * avg_mult >= 0.75` (strictly admissible!).
    let has_adjacent_cities = edges.iter().enumerate().any(|(ei, e)| {
        input.edge_cost[ei].is_finite()
            && cell_to_city[e.cells[0].raw() as usize].is_some()
            && cell_to_city[e.cells[1].raw() as usize].is_some()
    });
    let min_built_mult = if has_adjacent_cities {
        ROUTE_REUSE_MULTIPLIER * ROUTE_CITY_NODE_MULTIPLIER
    } else {
        ROUTE_REUSE_MULTIPLIER * 0.5 * (ROUTE_CITY_NODE_MULTIPLIER + ROUTE_OPEN_NODE_MULTIPLIER)
    };
    let mut has_any_built_edge = false;

    let mut built_edges = vec![false; edge_count];
    let mut parallel_dropped = 0usize;
    let mut astar_workspace = AStarWorkspace::new(cell_count, topology.total_states);

    // Round 1: major continental hubs (`is_major == true`).
    let major_cities: Vec<usize> = input
        .cities
        .iter()
        .enumerate()
        .filter_map(|(i, s)| s.is_major.then_some(i))
        .collect();
    if major_cities.len() >= 2 {
        let round1_pairs = select_spanner_pairs(
            cell_count,
            &topology,
            input.cities,
            &major_cities,
            cancellation,
        )?;
        for (a, b) in round1_pairs {
            if cancellation.is_cancelled() {
                return Err(RouteBuildError::Cancelled);
            }
            let cell_a = input.cities[a].cell.raw() as usize;
            let cell_b = input.cities[b].cell.raw() as usize;
            let (start, goal) = if cell_a <= cell_b {
                (cell_a, cell_b)
            } else {
                (cell_b, cell_a)
            };
            let step_lb = if has_any_built_edge {
                min_built_mult
            } else {
                min_built_mult / ROUTE_REUSE_MULTIPLIER
            };
            if let Some((_, path_edges, _)) = run_bank_aware_astar(
                surface,
                &topology,
                &cell_to_city,
                &built_edges,
                start,
                goal,
                step_lb,
                &mut astar_workspace,
            ) {
                for ei in path_edges {
                    built_edges[ei] = true;
                    has_any_built_edge = true;
                }
            }
        }
    }

    // Round 2: all settlements, with Round-2 concrete witness-path parallel spur suppression.
    let all_cities: Vec<usize> = (0..input.cities.len()).collect();
    if all_cities.len() >= 2 {
        let round2_pairs = select_spanner_pairs(
            cell_count,
            &topology,
            input.cities,
            &all_cities,
            cancellation,
        )?;
        let mut witness_ws = WitnessWorkspace::new(cell_count);
        for (a, b) in round2_pairs {
            if cancellation.is_cancelled() {
                return Err(RouteBuildError::Cancelled);
            }
            let cell_a = input.cities[a].cell.raw() as usize;
            let cell_b = input.cities[b].cell.raw() as usize;
            let (start, goal) = if cell_a <= cell_b {
                (cell_a, cell_b)
            } else {
                (cell_b, cell_a)
            };
            let step_lb = if has_any_built_edge {
                min_built_mult
            } else {
                min_built_mult / ROUTE_REUSE_MULTIPLIER
            };
            if let Some((path_cells, path_edges, _)) = run_bank_aware_astar(
                surface,
                &topology,
                &cell_to_city,
                &built_edges,
                start,
                goal,
                step_lb,
                &mut astar_workspace,
            ) {
                let kept_edges = filter_parallel_spurs(
                    &topology,
                    &cell_to_city,
                    &built_edges,
                    &path_cells,
                    &path_edges,
                    &mut parallel_dropped,
                    &mut witness_ws,
                );
                for ei in kept_edges {
                    built_edges[ei] = true;
                    has_any_built_edge = true;
                }
            }
        }
    }

    if cancellation.is_cancelled() {
        return Err(RouteBuildError::Cancelled);
    }

    // Extract anchor-compressed topological segments and verify no anchorless cycle exists.
    let segments =
        extract_compressed_segments(surface, input.edge_cost, &cell_to_city, &built_edges)?;

    Ok(RouteNetwork {
        built_edges,
        segments,
        parallel_dropped,
    })
}

/// One traversable undirected edge incident to a cell.
#[derive(Debug, Clone, Copy)]
struct AdjEdge {
    neighbor: usize,
    edge_idx: usize,
    static_cost: f64,
    /// For non-major edges: the bank sector of `u` containing this edge.
    /// For major river edges: `u8::MAX` (handled via `major_slot`).
    non_river_sector: u8,
    /// For major river edges: index into `u`'s `major_rays` list (`u8::MAX` for non-river edges).
    major_slot: u8,
    /// For non-major edges: the bank sector at `neighbor` where this edge arrives.
    neighbor_entry_sector: u8,
    /// For major river edges: landing sector at `neighbor` when departing from `u`'s CW-before sector.
    neighbor_sector_from_before: u8,
    /// For major river edges: landing sector at `neighbor` when departing from `u`'s CCW-after sector.
    neighbor_sector_from_after: u8,
}

/// Compact CSR bank-side river-sector topology for build-time ford accounting
/// (zero per-cell heap allocations).
struct BankRoutingTopology {
    adj_offsets: Vec<u32>,
    adj_edges: Vec<AdjEdge>,
    /// Number of bank sectors at each cell (`1` if `<= 1` incident major river edges, else `k >= 2`).
    sector_count: Vec<u8>,
    /// Flat state offset per cell in `0..total_states`.
    state_offset: Vec<usize>,
    total_states: usize,
    /// Compact CSR offsets into `ray_ford_costs` (empty slice when `sector_count[u] < 2`).
    ray_offsets: Vec<u32>,
    /// Flat ford cost of each major river ray in CCW cyclic order.
    ray_ford_costs: Vec<f64>,
}

impl BankRoutingTopology {
    #[inline]
    fn edges_of(&self, u: usize) -> &[AdjEdge] {
        let s = self.adj_offsets[u] as usize;
        let e = self.adj_offsets[u + 1] as usize;
        &self.adj_edges[s..e]
    }

    #[inline]
    fn rays_of(&self, u: usize) -> &[f64] {
        let s = self.ray_offsets[u] as usize;
        let e = self.ray_offsets[u + 1] as usize;
        &self.ray_ford_costs[s..e]
    }

    fn build(
        surface: &SphericalSurfaceSnapshot,
        edge_cost: &[f32],
        major_river_edge_q: &[f64],
    ) -> Self {
        let cells = surface.cells();
        let edges = surface.edges();
        let cell_count = cells.len();

        // Step 1: Identify major river rays in CCW cyclic order using flat CSR storage.
        let mut ray_offsets = Vec::with_capacity(cell_count + 1);
        let mut ray_ring_pos: Vec<u8> = Vec::new();
        let mut ray_edge_idx: Vec<u32> = Vec::new();
        let mut ray_ford_costs: Vec<f64> = Vec::new();
        let mut sector_count = vec![1u8; cell_count];
        let mut scratch_rays: Vec<(u8, u32, f64)> = Vec::with_capacity(8);

        ray_offsets.push(0);
        for (u, cell) in cells.iter().enumerate() {
            scratch_rays.clear();
            for (pos, &edge_id) in cell.boundary_edges.iter().enumerate() {
                let ei = edge_id.raw() as usize;
                let q = major_river_edge_q[ei];
                if q > 0.0 {
                    let len_km = edges[ei].center_distance.get() / 1_000.0;
                    let ford =
                        ROUTE_FORD_COST_COEFF * len_km * (q / RIVER_DISCHARGE_REF_M3_S).sqrt();
                    scratch_rays.push((pos as u8, ei as u32, ford));
                }
            }
            if scratch_rays.len() >= 2 {
                let k = scratch_rays.len();
                debug_assert!(k <= 64);
                sector_count[u] = k as u8;
                for &(pos, ei, ford) in &scratch_rays {
                    ray_ring_pos.push(pos);
                    ray_edge_idx.push(ei);
                    ray_ford_costs.push(ford);
                }
            }
            ray_offsets.push(ray_ford_costs.len() as u32);
        }

        let sector_of_non_river_pos = |u: usize, pos: usize| -> u8 {
            let s = ray_offsets[u] as usize;
            let e = ray_offsets[u + 1] as usize;
            let k = e - s;
            if k < 2 {
                return 0;
            }
            let pos_u8 = pos as u8;
            let mut found = k - 1;
            for j in 0..k {
                if pos_u8 > ray_ring_pos[s + j] {
                    found = j;
                } else {
                    break;
                }
            }
            found as u8
        };

        let edge_ccw_vertices =
            |u: usize, pos: usize, ei: usize| -> (SurfaceVertexId, SurfaceVertexId) {
                let ring = &cells[u].boundary_vertices;
                let deg = ring.len();
                let va = ring[pos];
                let vb = ring[(pos + 1) % deg];
                let ev = edges[ei].vertices;
                if (va == ev[0] && vb == ev[1]) || (va == ev[1] && vb == ev[0]) {
                    (va, vb)
                } else {
                    (ev[0], ev[1])
                }
            };

        // Step 2: Build compact CSR adjacency with exact Voronoi-vertex bank mapping.
        let mut adj_offsets = Vec::with_capacity(cell_count + 1);
        let mut adj_edges = Vec::with_capacity(edges.len() * 2);
        adj_offsets.push(0);

        for (u, cell) in cells.iter().enumerate() {
            let k_u = sector_count[u] as usize;
            for (pos_u, &edge_id) in cell.boundary_edges.iter().enumerate() {
                let ei = edge_id.raw() as usize;
                let cost = edge_cost[ei];
                if !cost.is_finite() {
                    continue;
                }
                let edge = &edges[ei];
                let v = if edge.cells[0].raw() as usize == u {
                    edge.cells[1].raw() as usize
                } else {
                    edge.cells[0].raw() as usize
                };
                // 6-element linear scan beats 34k HashMaps by >10x.
                let pos_v = cells[v]
                    .boundary_edges
                    .iter()
                    .position(|&id| id == edge_id)
                    .expect("surface edge must appear in both incident cells' boundary_edges");
                let k_v = sector_count[v] as usize;
                let is_major_river = major_river_edge_q[ei] > 0.0;

                if !is_major_river {
                    let sec_u = sector_of_non_river_pos(u, pos_u);
                    let sec_v = sector_of_non_river_pos(v, pos_v);
                    adj_edges.push(AdjEdge {
                        neighbor: v,
                        edge_idx: ei,
                        static_cost: f64::from(cost),
                        non_river_sector: sec_u,
                        major_slot: u8::MAX,
                        neighbor_entry_sector: sec_v,
                        neighbor_sector_from_before: 0,
                        neighbor_sector_from_after: 0,
                    });
                } else {
                    let slot_u = if k_u >= 2 {
                        let s = ray_offsets[u] as usize;
                        let e = ray_offsets[u + 1] as usize;
                        ray_edge_idx[s..e]
                            .iter()
                            .position(|&ray_ei| ray_ei as usize == ei)
                            .expect("major river edge must be in cell's major rays")
                            as u8
                    } else {
                        0
                    };
                    let (v_from_before, v_from_after) = if k_v < 2 {
                        (0u8, 0u8)
                    } else {
                        let s = ray_offsets[v] as usize;
                        let e = ray_offsets[v + 1] as usize;
                        let slot_v = ray_edge_idx[s..e]
                            .iter()
                            .position(|&ray_ei| ray_ei as usize == ei)
                            .expect("major river edge must be in neighbor's major rays");
                        let v_before_sec = ((slot_v + k_v - 1) % k_v) as u8;
                        let v_after_sec = slot_v as u8;
                        let (u_v_before, u_v_after) = edge_ccw_vertices(u, pos_u, ei);
                        let (v_v_before, v_v_after) = edge_ccw_vertices(v, pos_v, ei);
                        let map_vertex = |shared: SurfaceVertexId| -> u8 {
                            if shared == v_v_before {
                                v_before_sec
                            } else {
                                debug_assert_eq!(shared, v_v_after);
                                v_after_sec
                            }
                        };
                        (map_vertex(u_v_before), map_vertex(u_v_after))
                    };

                    adj_edges.push(AdjEdge {
                        neighbor: v,
                        edge_idx: ei,
                        static_cost: f64::from(cost),
                        non_river_sector: u8::MAX,
                        major_slot: slot_u,
                        neighbor_entry_sector: 0,
                        neighbor_sector_from_before: v_from_before,
                        neighbor_sector_from_after: v_from_after,
                    });
                }
            }
            adj_offsets.push(adj_edges.len() as u32);
        }

        let mut state_offset = Vec::with_capacity(cell_count);
        let mut total_states = 0usize;
        for &sc in &sector_count {
            state_offset.push(total_states);
            total_states += sc as usize;
        }

        Self {
            adj_offsets,
            adj_edges,
            sector_count,
            state_offset,
            total_states,
            ray_offsets,
            ray_ford_costs,
        }
    }

    #[inline]
    fn state_id(&self, cell: usize, sector: u8) -> usize {
        self.state_offset[cell] + sector as usize
    }

    /// Minimum ford cost to switch from `from_sec` to `to_sec` inside cell `u`,
    /// taking the cheaper of CW vs CCW ray-crossing sums (spec §3.2).
    #[inline]
    fn min_ford_cost(&self, u: usize, from_sec: u8, to_sec: u8) -> f64 {
        if from_sec == FREE_START_SECTOR || from_sec == to_sec {
            return 0.0;
        }
        let rays = self.rays_of(u);
        let k = rays.len();
        if k < 2 {
            return 0.0;
        }
        let s1 = from_sec as usize;
        let s2 = to_sec as usize;
        let mut ccw = 0.0;
        let mut cur = s1;
        while cur != s2 {
            let next = (cur + 1) % k;
            ccw += rays[next];
            cur = next;
        }
        let mut cw = 0.0;
        cur = s1;
        while cur != s2 {
            cw += rays[cur];
            cur = (cur + k - 1) % k;
        }
        ccw.min(cw)
    }
}

#[derive(Clone, Copy)]
struct MultiSourceState {
    cost: f64,
    owner: usize,
    cell: usize,
}

impl PartialEq for MultiSourceState {
    fn eq(&self, other: &Self) -> bool {
        self.cost.to_bits() == other.cost.to_bits()
            && self.owner == other.owner
            && self.cell == other.cell
    }
}

impl Eq for MultiSourceState {}

impl Ord for MultiSourceState {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .cost
            .total_cmp(&self.cost)
            .then_with(|| other.owner.cmp(&self.owner))
            .then_with(|| other.cell.cmp(&self.cell))
    }
}

impl PartialOrd for MultiSourceState {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Runs Mehlhorn (1988) multi-source terrain-cost neighbor-city graph construction,
/// canonical weighted Urquhart (1980) triangle pruning, and Althöfer et al. (1993)
/// greedy 1.6-Spanner pruning starting from an empty graph `H`.
fn select_spanner_pairs(
    cell_count: usize,
    topology: &BankRoutingTopology,
    all_cities: &[crate::world::human::RouteCitySeed],
    active_city_indices: &[usize],
    cancellation: &BuildCancellation,
) -> Result<Vec<(usize, usize)>, RouteBuildError> {
    if active_city_indices.len() < 2 {
        return Ok(Vec::new());
    }

    // Step 1: Multi-source Dijkstra on static edge costs to build Mehlhorn neighbor graph.
    let mut dist = vec![f64::INFINITY; cell_count];
    let mut owner = vec![usize::MAX; cell_count];
    let mut heap = BinaryHeap::with_capacity(active_city_indices.len() * 8);

    for (local_id, &city_idx) in active_city_indices.iter().enumerate() {
        let cell = all_cities[city_idx].cell.raw() as usize;
        dist[cell] = 0.0;
        owner[cell] = local_id;
        heap.push(MultiSourceState {
            cost: 0.0,
            owner: local_id,
            cell,
        });
    }

    while let Some(MultiSourceState {
        cost,
        owner: own,
        cell: u,
    }) = heap.pop()
    {
        if cost > dist[u] || (cost == dist[u] && own > owner[u]) {
            continue;
        }
        for edge in topology.edges_of(u) {
            let v = edge.neighbor;
            let nc = cost + edge.static_cost;
            if nc < dist[v] || (nc == dist[v] && own < owner[v]) {
                dist[v] = nc;
                owner[v] = own;
                heap.push(MultiSourceState {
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

    let mut pair_weights: HashMap<(usize, usize), f64> = HashMap::new();
    for u in 0..cell_count {
        let ou = owner[u];
        if ou == usize::MAX {
            continue;
        }
        for edge in topology.edges_of(u) {
            let v = edge.neighbor;
            if v <= u {
                continue;
            }
            let ov = owner[v];
            if ov == usize::MAX || ou == ov {
                continue;
            }
            let key = if ou < ov { (ou, ov) } else { (ov, ou) };
            let w = dist[u] + edge.static_cost + dist[v];
            pair_weights
                .entry(key)
                .and_modify(|cur| {
                    if w < *cur {
                        *cur = w;
                    }
                })
                .or_insert(w);
        }
    }

    // Step 2: Canonical weighted Urquhart pruning on total-order edge keys `(w.to_bits(), min, max)`.
    let k = active_city_indices.len();
    let mut edge_list: Vec<(usize, usize, f64)> = pair_weights
        .into_iter()
        .map(|((a, b), w)| (a, b, w))
        .collect();
    edge_list.sort_by(|&(a1, b1, w1), &(a2, b2, w2)| {
        canonical_edge_key(a1, b1, w1).cmp(&canonical_edge_key(a2, b2, w2))
    });

    let urquhart_edges = prune_canonical_urquhart(k, &edge_list);

    // Step 3: Althöfer et al. (1993) greedy 1.6-Spanner starting from empty graph H.
    let spanner_local = greedy_spanner(k, &urquhart_edges, SPANNER_DETOUR_FACTOR);

    Ok(spanner_local
        .into_iter()
        .map(|(la, lb)| (active_city_indices[la], active_city_indices[lb]))
        .collect())
}

#[inline]
fn canonical_edge_key(a: usize, b: usize, w: f64) -> (u64, usize, usize) {
    let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
    (w.to_bits(), lo, hi)
}

/// Canonical weighted Urquhart graph pruning (Urquhart 1980).
///
/// Enumerates all triangles `(a, b, c)` using low-degree orientation and marks the
/// strictly maximum edge under the total order `(w.to_bits(), min, max)` for deletion.
/// By the cycle property of MSTs, no deleted edge can belong to the unique Kruskal MST.
pub(crate) fn prune_canonical_urquhart(
    node_count: usize,
    sorted_edges: &[(usize, usize, f64)],
) -> Vec<(usize, usize, f64)> {
    let m = sorted_edges.len();
    let mut deg = vec![0usize; node_count];
    for &(a, b, _) in sorted_edges {
        deg[a] += 1;
        deg[b] += 1;
    }

    // Direct each edge from lower degree (tie-break: lower node ID) to higher degree
    // so triangle enumeration runs in O(m * arboricity).
    let mut directed: Vec<Vec<(usize, usize)>> = vec![Vec::new(); node_count];
    for (ei, &(a, b, _)) in sorted_edges.iter().enumerate() {
        if (deg[a], a) < (deg[b], b) {
            directed[a].push((b, ei));
        } else {
            directed[b].push((a, ei));
        }
    }

    let mut deleted = vec![false; m];
    let mut mark_edge = vec![usize::MAX; node_count];
    for u in 0..node_count {
        for &(v, e_uv) in &directed[u] {
            mark_edge[v] = e_uv;
        }
        for &(v, e_uv) in &directed[u] {
            for &(w, e_vw) in &directed[v] {
                let e_uw = mark_edge[w];
                if e_uw != usize::MAX {
                    // Since `sorted_edges` is already sorted ascending by canonical_edge_key,
                    // the maximum edge index in {e_uv, e_vw, e_uw} IS the unique maximum key!
                    let max_ei = e_uv.max(e_vw).max(e_uw);
                    deleted[max_ei] = true;
                }
            }
        }
        for &(v, _) in &directed[u] {
            mark_edge[v] = usize::MAX;
        }
    }

    sorted_edges
        .iter()
        .enumerate()
        .filter_map(|(ei, &edge)| (!deleted[ei]).then_some(edge))
        .collect()
}

/// Althöfer et al. (1993) greedy `t`-Spanner starting from an empty graph `H`.
///
/// Processes `sorted_edges` in ascending canonical key order; keeps `(a, b, w)` iff
/// `dist_H(a, b) > t * w`. Never deletes bridges and strictly preserves the Kruskal MST.
pub(crate) fn greedy_spanner(
    node_count: usize,
    sorted_edges: &[(usize, usize, f64)],
    stretch: f64,
) -> Vec<(usize, usize)> {
    let mut h_adj: Vec<Vec<(usize, f64)>> = vec![Vec::new(); node_count];
    let mut kept = Vec::with_capacity(sorted_edges.len());
    let mut dist = vec![f64::INFINITY; node_count];
    let mut touched = Vec::new();
    let mut heap = BinaryHeap::new();

    for &(a, b, w) in sorted_edges {
        let limit = stretch * w;
        if bounded_shortest_path(&h_adj, a, b, limit, &mut dist, &mut touched, &mut heap) > limit {
            h_adj[a].push((b, w));
            h_adj[b].push((a, w));
            kept.push((a, b));
        }
    }
    kept
}

#[derive(Clone, Copy)]
struct HeapItem {
    f_score: f64,
    g_score: f64,
    state: usize,
}

impl PartialEq for HeapItem {
    fn eq(&self, other: &Self) -> bool {
        self.f_score.to_bits() == other.f_score.to_bits()
            && self.g_score.to_bits() == other.g_score.to_bits()
            && self.state == other.state
    }
}

impl Eq for HeapItem {}

impl Ord for HeapItem {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .f_score
            .total_cmp(&self.f_score)
            .then_with(|| other.g_score.total_cmp(&self.g_score))
            .then_with(|| other.state.cmp(&self.state))
    }
}

impl PartialOrd for HeapItem {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

fn bounded_shortest_path(
    adj: &[Vec<(usize, f64)>],
    start: usize,
    goal: usize,
    limit: f64,
    dist: &mut [f64],
    touched: &mut Vec<usize>,
    heap: &mut BinaryHeap<HeapItem>,
) -> f64 {
    touched.clear();
    heap.clear();
    dist[start] = 0.0;
    touched.push(start);
    heap.push(HeapItem {
        f_score: 0.0,
        g_score: 0.0,
        state: start,
    });

    let mut result = f64::INFINITY;
    while let Some(HeapItem {
        f_score: d,
        state: u,
        ..
    }) = heap.pop()
    {
        if d > limit {
            break;
        }
        if d > dist[u] {
            continue;
        }
        if u == goal {
            result = d;
            break;
        }
        for &(v, w) in &adj[u] {
            let nd = d + w;
            if nd <= limit && nd < dist[v] {
                if dist[v].is_infinite() {
                    touched.push(v);
                }
                dist[v] = nd;
                heap.push(HeapItem {
                    f_score: nd,
                    g_score: nd,
                    state: v,
                });
            }
        }
    }
    for &u in touched.iter() {
        dist[u] = f64::INFINITY;
    }
    result
}

/// Reusable scratch buffers for bank-aware spherical A* (avoids per-pair allocations
/// and caches per-cell spherical heuristics across incoming relaxations).
struct AStarWorkspace {
    g_score: Vec<f64>,
    parent_state: Vec<usize>,
    parent_cell: Vec<usize>,
    parent_edge: Vec<usize>,
    state_cell: Vec<usize>,
    state_sector: Vec<u8>,
    h_cache: Vec<f64>,
    h_stamp: Vec<u32>,
    cur_stamp: u32,
    touched: Vec<usize>,
    heap: BinaryHeap<HeapItem>,
}

impl AStarWorkspace {
    fn new(cell_count: usize, total_states: usize) -> Self {
        // Reserve one extra slot at `total_states` for the start city's `FREE_START_SECTOR`.
        let cap = total_states + 1;
        Self {
            g_score: vec![f64::INFINITY; cap],
            parent_state: vec![usize::MAX; cap],
            parent_cell: vec![usize::MAX; cap],
            parent_edge: vec![usize::MAX; cap],
            state_cell: vec![usize::MAX; cap],
            state_sector: vec![0; cap],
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

/// Direction-independent symmetric admissible spherical A* with exact Voronoi-vertex
/// bank-side river-ford transitions (spec §3.2 & §4.2).
///
/// Returns `(path_cells, path_edges, total_build_cost)` from `start` to `goal` if reachable.
#[allow(clippy::too_many_arguments)]
fn run_bank_aware_astar(
    surface: &SphericalSurfaceSnapshot,
    topology: &BankRoutingTopology,
    cell_to_city: &[Option<SettlementId>],
    built_edges: &[bool],
    start: usize,
    goal: usize,
    min_step_mult: f64,
    ws: &mut AStarWorkspace,
) -> Option<(Vec<usize>, Vec<usize>, f64)> {
    if start == goal {
        return Some((vec![start], Vec::new(), 0.0));
    }

    let cells = surface.cells();
    let radius_km = surface.radius().get() / 1_000.0;
    let goal_dir = cells[goal].centroid;
    // Exact admissible lower bound: min_step_mult * (1 - 1e-6) * geodesic_km.
    let heuristic_scale = min_step_mult * ASTAR_HEURISTIC_SAFETY * radius_km;
    let stamp = ws.next_stamp();

    ws.touched.clear();
    ws.heap.clear();

    let start_state = topology.total_states;
    ws.g_score[start_state] = 0.0;
    ws.parent_state[start_state] = usize::MAX;
    ws.parent_cell[start_state] = usize::MAX;
    ws.parent_edge[start_state] = usize::MAX;
    ws.state_cell[start_state] = start;
    ws.state_sector[start_state] = FREE_START_SECTOR;
    ws.touched.push(start_state);

    let h0 = heuristic_scale * central_angle(cells[start].centroid, goal_dir);
    ws.h_cache[start] = h0;
    ws.h_stamp[start] = stamp;
    ws.h_cache[goal] = 0.0;
    ws.h_stamp[goal] = stamp;
    ws.heap.push(HeapItem {
        f_score: h0,
        g_score: 0.0,
        state: start_state,
    });

    let mut goal_state_found = None;

    while let Some(HeapItem {
        g_score: g,
        state: st,
        ..
    }) = ws.heap.pop()
    {
        if g > ws.g_score[st] {
            continue;
        }
        let u = ws.state_cell[st];
        if u == goal {
            goal_state_found = Some(st);
            break;
        }
        let sec_u = ws.state_sector[st];
        let mult_u = if cell_to_city[u].is_some() {
            ROUTE_CITY_NODE_MULTIPLIER
        } else {
            ROUTE_OPEN_NODE_MULTIPLIER
        };
        let k_u = topology.sector_count[u];

        for edge in topology.edges_of(u) {
            let v = edge.neighbor;
            let mult_v = if cell_to_city[v].is_some() {
                ROUTE_CITY_NODE_MULTIPLIER
            } else {
                ROUTE_OPEN_NODE_MULTIPLIER
            };
            let reuse = if built_edges[edge.edge_idx] {
                ROUTE_REUSE_MULTIPLIER
            } else {
                1.0
            };
            let base_step = edge.static_cost * reuse * 0.5 * (mult_u + mult_v);

            if edge.major_slot == u8::MAX {
                let ford = topology.min_ford_cost(u, sec_u, edge.non_river_sector);
                let ng = g + base_step + ford;
                let next_sec = edge.neighbor_entry_sector;
                let next_st = topology.state_id(v, next_sec);
                if ng < ws.g_score[next_st] {
                    let h_v = cached_heuristic(ws, cells, v, goal_dir, heuristic_scale, stamp);
                    relax_astar_state(ws, st, u, edge.edge_idx, next_st, v, next_sec, ng, h_v);
                }
            } else if k_u < 2 {
                let ng = g + base_step;
                let s_a = edge.neighbor_sector_from_before;
                let s_b = edge.neighbor_sector_from_after;
                let st_a = topology.state_id(v, s_a);
                if ng < ws.g_score[st_a] {
                    let h_v = cached_heuristic(ws, cells, v, goal_dir, heuristic_scale, stamp);
                    relax_astar_state(ws, st, u, edge.edge_idx, st_a, v, s_a, ng, h_v);
                }
                if s_b != s_a {
                    let st_b = topology.state_id(v, s_b);
                    if ng < ws.g_score[st_b] {
                        let h_v = cached_heuristic(ws, cells, v, goal_dir, heuristic_scale, stamp);
                        relax_astar_state(ws, st, u, edge.edge_idx, st_b, v, s_b, ng, h_v);
                    }
                }
            } else {
                let slot = edge.major_slot;
                let before_sec = (slot + k_u - 1) % k_u;
                let after_sec = slot;

                let ford_before = topology.min_ford_cost(u, sec_u, before_sec);
                let ng_before = g + base_step + ford_before;
                let v_sec_before = edge.neighbor_sector_from_before;
                let st_before = topology.state_id(v, v_sec_before);
                if ng_before < ws.g_score[st_before] {
                    let h_v = cached_heuristic(ws, cells, v, goal_dir, heuristic_scale, stamp);
                    relax_astar_state(
                        ws,
                        st,
                        u,
                        edge.edge_idx,
                        st_before,
                        v,
                        v_sec_before,
                        ng_before,
                        h_v,
                    );
                }

                let ford_after = topology.min_ford_cost(u, sec_u, after_sec);
                let ng_after = g + base_step + ford_after;
                let v_sec_after = edge.neighbor_sector_from_after;
                let st_after = topology.state_id(v, v_sec_after);
                if ng_after < ws.g_score[st_after] {
                    let h_v = cached_heuristic(ws, cells, v, goal_dir, heuristic_scale, stamp);
                    relax_astar_state(
                        ws,
                        st,
                        u,
                        edge.edge_idx,
                        st_after,
                        v,
                        v_sec_after,
                        ng_after,
                        h_v,
                    );
                }
            }
        }
    }

    let result = goal_state_found.map(|mut cur| {
        let total_cost = ws.g_score[cur];
        let mut path_cells = vec![goal];
        let mut path_edges = Vec::new();
        while ws.parent_state[cur] != usize::MAX {
            path_edges.push(ws.parent_edge[cur]);
            path_cells.push(ws.parent_cell[cur]);
            cur = ws.parent_state[cur];
        }
        path_cells.reverse();
        path_edges.reverse();
        (path_cells, path_edges, total_cost)
    });

    for &st in &ws.touched {
        ws.g_score[st] = f64::INFINITY;
    }
    result
}

#[inline]
fn cached_heuristic(
    ws: &mut AStarWorkspace,
    cells: &[crate::world::spatial::SphericalSurfaceCell],
    cell: usize,
    goal_dir: crate::world::spatial::UnitVector3,
    heuristic_scale: f64,
    stamp: u32,
) -> f64 {
    if ws.h_stamp[cell] == stamp {
        return ws.h_cache[cell];
    }
    let h = heuristic_scale * central_angle(cells[cell].centroid, goal_dir);
    ws.h_cache[cell] = h;
    ws.h_stamp[cell] = stamp;
    h
}

#[allow(clippy::too_many_arguments)]
#[inline]
fn relax_astar_state(
    ws: &mut AStarWorkspace,
    from_state: usize,
    from_cell: usize,
    edge_idx: usize,
    to_state: usize,
    to_cell: usize,
    to_sector: u8,
    ng: f64,
    h_v: f64,
) {
    if ng < ws.g_score[to_state] {
        if ws.g_score[to_state].is_infinite() {
            ws.touched.push(to_state);
        }
        ws.g_score[to_state] = ng;
        ws.parent_state[to_state] = from_state;
        ws.parent_cell[to_state] = from_cell;
        ws.parent_edge[to_state] = edge_idx;
        ws.state_cell[to_state] = to_cell;
        ws.state_sector[to_state] = to_sector;
        ws.heap.push(HeapItem {
            f_score: ng + h_v,
            g_score: ng,
            state: to_state,
        });
    }
}

/// Scratch workspace for Round-2 concrete witness-path parallel spur suppression.
struct WitnessWorkspace {
    in_n1_p: Vec<u32>,
    in_n1_q: Vec<u32>,
    dist: Vec<f64>,
    parent: Vec<usize>,
    touched: Vec<usize>,
    heap: BinaryHeap<HeapItem>,
    stamp: u32,
}

impl WitnessWorkspace {
    fn new(cell_count: usize) -> Self {
        Self {
            in_n1_p: vec![0; cell_count],
            in_n1_q: vec![0; cell_count],
            dist: vec![f64::INFINITY; cell_count],
            parent: vec![usize::MAX; cell_count],
            touched: Vec::new(),
            heap: BinaryHeap::new(),
            stamp: 0,
        }
    }
}

/// Filters parallel redundant spurs against the frozen pre-task built edge set `B` (spec §4.2 #5).
///
/// Splits the new path at every city and every vertex touching `B` into maximal free
/// unbuilt sub-paths `P = (s..t)`. Any `P` with `>= 2` edges whose endpoints both touch `B`
/// is dropped iff there exists a concrete witness path `Q` inside `B` constrained to `N_1(P)`
/// (via finite traversable edges) such that `P ⊆ N_1(Q)` and `cost(Q) <= 1.6 * cost(P)`.
fn filter_parallel_spurs(
    topology: &BankRoutingTopology,
    cell_to_city: &[Option<SettlementId>],
    built_edges: &[bool],
    path_cells: &[usize],
    path_edges: &[usize],
    parallel_dropped: &mut usize,
    ws: &mut WitnessWorkspace,
) -> Vec<usize> {
    if path_edges.is_empty() {
        return Vec::new();
    }
    let touches_b =
        |u: usize| -> bool { topology.edges_of(u).iter().any(|e| built_edges[e.edge_idx]) };

    let mut kept = Vec::with_capacity(path_edges.len());
    let mut i = 0usize;
    while i < path_edges.len() {
        if built_edges[path_edges[i]] {
            kept.push(path_edges[i]);
            i += 1;
            continue;
        }
        // Grow maximal unbuilt free fragment `i..end` until hitting a built edge, city, or vertex touching B.
        let mut end = i + 1;
        while end < path_edges.len() {
            let mid = path_cells[end];
            if built_edges[path_edges[end]] || cell_to_city[mid].is_some() || touches_b(mid) {
                break;
            }
            end += 1;
        }
        let frag_edges = &path_edges[i..end];
        let frag_cells = &path_cells[i..=end];
        let mut dropped = false;
        if frag_edges.len() >= 2
            && touches_b(frag_cells[0])
            && touches_b(frag_cells[frag_cells.len() - 1])
        {
            let p_cost: f64 = frag_edges
                .iter()
                .zip(frag_cells.windows(2))
                .map(|(&ei, pair)| {
                    topology
                        .edges_of(pair[0])
                        .iter()
                        .find(|e| e.edge_idx == ei)
                        .map_or(0.0, |e| e.static_cost)
                })
                .sum();
            if has_parallel_witness(topology, built_edges, frag_cells, p_cost, ws) {
                dropped = true;
                *parallel_dropped += 1;
            }
        }
        if !dropped {
            kept.extend_from_slice(frag_edges);
        }
        i = end;
    }
    kept
}

fn has_parallel_witness(
    topology: &BankRoutingTopology,
    built_edges: &[bool],
    frag_cells: &[usize],
    p_cost: f64,
    ws: &mut WitnessWorkspace,
) -> bool {
    ws.stamp = ws.stamp.wrapping_add(1);
    if ws.stamp == 0 {
        ws.in_n1_p.fill(0);
        ws.in_n1_q.fill(0);
        ws.stamp = 1;
    }
    let stamp = ws.stamp;

    // Mark 1-ring traversable neighborhood N_1(P).
    for &u in frag_cells {
        ws.in_n1_p[u] = stamp;
        for e in topology.edges_of(u) {
            ws.in_n1_p[e.neighbor] = stamp;
        }
    }

    let start = frag_cells[0];
    let goal = frag_cells[frag_cells.len() - 1];
    let limit = SPANNER_DETOUR_FACTOR * p_cost;

    ws.touched.clear();
    ws.heap.clear();
    ws.dist[start] = 0.0;
    ws.parent[start] = usize::MAX;
    ws.touched.push(start);
    ws.heap.push(HeapItem {
        f_score: 0.0,
        g_score: 0.0,
        state: start,
    });

    let mut found = false;
    while let Some(HeapItem {
        f_score: d,
        state: u,
        ..
    }) = ws.heap.pop()
    {
        if d > limit {
            break;
        }
        if d > ws.dist[u] {
            continue;
        }
        if u == goal {
            found = true;
            break;
        }
        for e in topology.edges_of(u) {
            if !built_edges[e.edge_idx] || ws.in_n1_p[e.neighbor] != stamp {
                continue;
            }
            let nd = d + e.static_cost;
            if nd <= limit && nd < ws.dist[e.neighbor] {
                if ws.dist[e.neighbor].is_infinite() {
                    ws.touched.push(e.neighbor);
                }
                ws.dist[e.neighbor] = nd;
                ws.parent[e.neighbor] = u;
                ws.heap.push(HeapItem {
                    f_score: nd,
                    g_score: nd,
                    state: e.neighbor,
                });
            }
        }
    }

    let mut is_valid_witness = false;
    if found {
        // Verify mutual proximity: every cell of P lies in N_1(Q).
        let mut cur = goal;
        while cur != usize::MAX {
            ws.in_n1_q[cur] = stamp;
            for e in topology.edges_of(cur) {
                ws.in_n1_q[e.neighbor] = stamp;
            }
            cur = ws.parent[cur];
        }
        is_valid_witness = frag_cells.iter().all(|&u| ws.in_n1_q[u] == stamp);
    }

    for &u in &ws.touched {
        ws.dist[u] = f64::INFINITY;
    }
    is_valid_witness
}

/// Extracts anchor-to-anchor compressed topological road segments partitioning `built_edges`
/// and verifies that no anchorless all-degree-2 cycle exists (spec §4.2 #6).
fn extract_compressed_segments(
    surface: &SphericalSurfaceSnapshot,
    edge_cost: &[f32],
    cell_to_city: &[Option<SettlementId>],
    built_edges: &[bool],
) -> Result<Vec<RawRouteSegment>, RouteBuildError> {
    let cells = surface.cells();
    let edges = surface.edges();
    let cell_count = cells.len();
    let edge_count = edges.len();

    let mut road_adj: Vec<Vec<(usize, usize)>> = vec![Vec::new(); cell_count];
    for (ei, &is_built) in built_edges.iter().enumerate() {
        if !is_built {
            continue;
        }
        let u = edges[ei].cells[0].raw() as usize;
        let v = edges[ei].cells[1].raw() as usize;
        road_adj[u].push((v, ei));
        road_adj[v].push((u, ei));
    }
    for list in &mut road_adj {
        list.sort_unstable_by_key(|&(_, ei)| ei);
    }

    let mut is_anchor = vec![false; cell_count];
    for u in 0..cell_count {
        let deg = road_adj[u].len();
        if deg > 0 && (cell_to_city[u].is_some() || deg != 2) {
            is_anchor[u] = true;
        }
    }

    let mut visited_edge = vec![false; edge_count];
    let mut segments = Vec::new();

    for start in 0..cell_count {
        if !is_anchor[start] {
            continue;
        }
        for &(first_next, first_ei) in &road_adj[start] {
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
            let mut travel_cost_km = f64::from(edge_cost[first_ei]);

            let mut cur = first_next;
            while !is_anchor[cur] {
                let next_step = road_adj[cur]
                    .iter()
                    .copied()
                    .find(|&(_, ei)| !visited_edge[ei]);
                let Some((nxt, next_ei)) = next_step else {
                    break;
                };
                visited_edge[next_ei] = true;
                seg_cells.push(CellId::from_raw(nxt as u32));
                seg_edges.push(EdgeId::from_raw(next_ei as u32));
                length_km += edges[next_ei].center_distance.get() / 1_000.0;
                travel_cost_km += f64::from(edge_cost[next_ei]);
                cur = nxt;
            }

            let end_cell = cur;
            let id = RouteSegmentId::new(segments.len() as u32);
            segments.push(RawRouteSegment {
                id,
                cells: seg_cells,
                edges: seg_edges,
                start_settlement: cell_to_city[start],
                end_settlement: cell_to_city[end_cell],
                length_km,
                travel_cost_km,
            });
        }
    }

    // Verify exact partition: any unvisited built edge proves an anchorless cycle.
    for (ei, &is_built) in built_edges.iter().enumerate() {
        if is_built && !visited_edge[ei] {
            return Err(RouteBuildError::AnchorlessCycle {
                edge: EdgeId::from_raw(ei as u32),
            });
        }
    }

    Ok(segments)
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;
    use crate::generators::spatial::GeodesicVoronoiBuilder;
    use crate::world::human::RouteCitySeed;
    use crate::world::{Meters, SphericalSpaceSpec};

    #[test]
    fn greedy_spanner_never_deletes_bridge_on_10_to_1_rectangle() {
        // Rectangle 0-1-2-3 with edge (0,3) = 10.0 and three 1.0 edges, plus a bridge (3,4) = 100.0.
        let mut edges = vec![
            (0, 1, 1.0),
            (1, 2, 1.0),
            (2, 3, 1.0),
            (0, 3, 10.0),
            (3, 4, 100.0),
        ];
        edges.sort_by(|&(a1, b1, w1), &(a2, b2, w2)| {
            canonical_edge_key(a1, b1, w1).cmp(&canonical_edge_key(a2, b2, w2))
        });
        let kept = greedy_spanner(5, &edges, 1.6);
        assert!(kept.contains(&(3, 4)), "bridge edge (3,4) must survive");
        assert!(
            !kept.contains(&(0, 3)) && !kept.contains(&(3, 0)),
            "long chord (0,3)=10 has 3.0<=16.0 detour and must be pruned"
        );
        // Check connectivity of all 5 nodes.
        let mut visited = HashSet::new();
        let mut stack = vec![0usize];
        visited.insert(0usize);
        while let Some(u) = stack.pop() {
            for &(a, b) in &kept {
                let nb = if a == u {
                    Some(b)
                } else if b == u {
                    Some(a)
                } else {
                    None
                };
                if let Some(v) = nb {
                    if visited.insert(v) {
                        stack.push(v);
                    }
                }
            }
        }
        assert_eq!(visited.len(), 5);
    }

    #[test]
    fn bank_aware_astar_charges_zero_same_bank_one_cross_bank_and_prevents_river_smuggling() {
        // Build a small spherical surface and select a path of 2 adjacent river cells R1-R2
        // with 2 incoming/outgoing major river rays each, plus West/East bank neighbors.
        let surface = GeodesicVoronoiBuilder::build(&SphericalSpaceSpec {
            radius: Meters::new(6_371_000.0).unwrap(),
            target_cell_count: 162,
        })
        .unwrap();
        let cells = surface.cells();
        let edges = surface.edges();

        // Pick an interior degree-6 cell R1 and an adjacent degree-6 cell R2.
        let r1 = cells
            .iter()
            .position(|c| c.boundary_edges.len() == 6)
            .expect("hex cell R1");
        let e_r1_r2 = cells[r1].boundary_edges[0].raw() as usize;
        let r2 = {
            let e = &edges[e_r1_r2];
            if e.cells[0].raw() as usize == r1 {
                e.cells[1].raw() as usize
            } else {
                e.cells[0].raw() as usize
            }
        };
        assert_eq!(cells[r2].boundary_edges.len(), 6);

        // Pick opposite major river rays at R1 (pos 0 and pos 3) and at R2 (pos_r2 and (pos_r2+3)%6)
        // so R1-R2 forms a clean ordinary river reach with exactly 2 bank sectors on each cell!
        let pos_r2 = cells[r2]
            .boundary_edges
            .iter()
            .position(|e| e.raw() as usize == e_r1_r2)
            .unwrap();
        let e_r1_opp = cells[r1].boundary_edges[3].raw() as usize;
        let e_r2_opp = cells[r2].boundary_edges[(pos_r2 + 3) % 6].raw() as usize;

        // Identify W1 (CW side of e_r1_r2 at R1, i.e. pos 5) and E1 (CCW side, pos 1).
        let neighbor_of = |u: usize, pos: usize| -> (usize, usize) {
            let ei = cells[u].boundary_edges[pos].raw() as usize;
            let e = &edges[ei];
            let nb = if e.cells[0].raw() as usize == u {
                e.cells[1].raw() as usize
            } else {
                e.cells[0].raw() as usize
            };
            (nb, ei)
        };
        let (w1, e_w1) = neighbor_of(r1, 5);
        let (w1_alt, e_w1_alt) = neighbor_of(r1, 4);
        let (e1, e_e1) = neighbor_of(r1, 1);

        // At R2, find which side shares the CW vertex of e_r1_r2 at R1 (that's the West bank at R2).
        // Because both cells are CCW, the West side of R1->R2 corresponds to `(pos_r2 + 1) % 6` at R2,
        // and the East side corresponds to `(pos_r2 + 5) % 6` at R2!
        let (w2, e_w2) = neighbor_of(r2, (pos_r2 + 1) % 6);
        let (e2, e_e2) = neighbor_of(r2, (pos_r2 + 5) % 6);

        // Restrict traversable edges ONLY to our controlled river reach corridor!
        let mut edge_cost = vec![f32::INFINITY; edges.len()];
        for ei in [e_w1, e_w1_alt, e_e1, e_r1_r2, e_w2, e_e2] {
            let len_km = (edges[ei].center_distance.get() / 1_000.0) as f32;
            edge_cost[ei] = len_km * 1.1;
        }
        let mut major_q = vec![0.0_f64; edges.len()];
        major_q[e_r1_r2] = 2_000.0;
        major_q[e_r1_opp] = 2_000.0;
        major_q[e_r2_opp] = 2_000.0;

        let topo = BankRoutingTopology::build(&surface, &edge_cost, &major_q);
        assert_eq!(topo.sector_count[r1], 2);
        assert_eq!(topo.sector_count[r2], 2);
        let expected_single_ford = topo.rays_of(r1)[0].min(topo.rays_of(r1)[1]);
        assert!(expected_single_ford > 10.0);

        let built = vec![false; edges.len()];
        // Put an intermediate city on R1 to verify intermediate river cities DO NOT give free crossing!
        let mut cell_to_city = vec![None; cells.len()];
        cell_to_city[r1] = Some(SettlementId::new(0));

        // Directly inspect exact A* g_score via a thin wrapper helper checking ford surcharge:
        let ford_surcharge = |start: usize, goal: usize| -> f64 {
            let g_with =
                exact_astar_total_cost(&surface, &topo, &cell_to_city, &built, start, goal);
            let topo_dry =
                BankRoutingTopology::build(&surface, &edge_cost, &vec![0.0; edges.len()]);
            let g_dry =
                exact_astar_total_cost(&surface, &topo_dry, &cell_to_city, &built, start, goal);
            g_with - g_dry
        };

        // 1. Same bank W1 -> R1 -> W1_alt: strictly 0 ford cost (even with city on R1).
        assert!(ford_surcharge(w1, w1_alt).abs() < 1e-6);
        // 2. Cross bank W1 -> R1 -> E1 (through intermediate river city R1!): strictly 1 ford cost!
        assert!((ford_surcharge(w1, e1) - expected_single_ford).abs() < 1e-6);
        // 3. Same bank along river reach W1 -> R1 -> R2 -> W2: strictly 0 ford cost!
        assert!(ford_surcharge(w1, w2).abs() < 1e-6);
        // 4. Cross bank along river reach W1 -> R1 -> R2 -> E2: strictly 1 ford cost (no free smuggling!).
        let expected_reach_ford =
            expected_single_ford.min(topo.rays_of(r2)[0].min(topo.rays_of(r2)[1]));
        assert!((ford_surcharge(w1, e2) - expected_reach_ford).abs() < 1e-6);
        // 5. Start/goal at river city R1 itself: 0 ford cost to leave onto either bank!
        assert!(ford_surcharge(r1, w1).abs() < 1e-6);
        assert!(ford_surcharge(r1, e1).abs() < 1e-6);
    }

    #[test]
    fn parallel_witness_filter_drops_redundant_parallel_spur() {
        // Build a 162-cell sphere and construct a synthetic 2-edge built path `s - m1 - t`
        // alongside an unbuilt 2-edge parallel detour `s - m2 - t` where every vertex is adjacent.
        let surface = GeodesicVoronoiBuilder::build(&SphericalSpaceSpec {
            radius: Meters::new(6_371_000.0).unwrap(),
            target_cell_count: 162,
        })
        .unwrap();
        let cells = surface.cells();
        let edges = surface.edges();

        // Find a cell `s` with two adjacent neighbors `m1, m2` that share a fourth common neighbor `t`.
        let mut found_diamond = None;
        'outer: for s in 0..cells.len() {
            let nbs: Vec<usize> = cells[s]
                .boundary_edges
                .iter()
                .map(|&eid| {
                    let e = &edges[eid.raw() as usize];
                    if e.cells[0].raw() as usize == s {
                        e.cells[1].raw() as usize
                    } else {
                        e.cells[0].raw() as usize
                    }
                })
                .collect();
            for k in 0..nbs.len() {
                let m1 = nbs[k];
                let m2 = nbs[(k + 1) % nbs.len()];
                // Find common neighbor t != s of m1 and m2.
                for &eid in &cells[m1].boundary_edges {
                    let e = &edges[eid.raw() as usize];
                    let t = if e.cells[0].raw() as usize == m1 {
                        e.cells[1].raw() as usize
                    } else {
                        e.cells[0].raw() as usize
                    };
                    if t == s || t == m2 {
                        continue;
                    }
                    let m2_touches_t = cells[m2].boundary_edges.iter().any(|&e2| {
                        let ee = &edges[e2.raw() as usize];
                        ee.cells[0].raw() as usize == t || ee.cells[1].raw() as usize == t
                    });
                    if m2_touches_t {
                        found_diamond = Some((s, m1, m2, t));
                        break 'outer;
                    }
                }
            }
        }
        let (s, m1, m2, t) = found_diamond.expect("geodesic sphere has adjacent diamond");
        let find_edge = |a: usize, b: usize| -> usize {
            edges
                .iter()
                .position(|e| {
                    (e.cells[0].raw() as usize == a && e.cells[1].raw() as usize == b)
                        || (e.cells[0].raw() as usize == b && e.cells[1].raw() as usize == a)
                })
                .unwrap()
        };
        let e_s_m1 = find_edge(s, m1);
        let e_m1_t = find_edge(m1, t);
        let e_s_m2 = find_edge(s, m2);
        let e_m2_t = find_edge(m2, t);

        let edge_cost: Vec<f32> = edges
            .iter()
            .map(|e| (e.center_distance.get() / 1_000.0) as f32)
            .collect();
        let topo = BankRoutingTopology::build(&surface, &edge_cost, &vec![0.0; edges.len()]);
        let mut built = vec![false; edges.len()];
        built[e_s_m1] = true;
        built[e_m1_t] = true;

        let mut cell_to_city = vec![None; cells.len()];
        cell_to_city[s] = Some(SettlementId::new(0));
        cell_to_city[t] = Some(SettlementId::new(1));

        let mut dropped = 0usize;
        let mut ws = WitnessWorkspace::new(cells.len());
        let kept = filter_parallel_spurs(
            &topo,
            &cell_to_city,
            &built,
            &[s, m2, t],
            &[e_s_m2, e_m2_t],
            &mut dropped,
            &mut ws,
        );
        assert_eq!(dropped, 1, "parallel 2-edge spur must be suppressed");
        assert!(kept.is_empty());
    }

    #[test]
    fn symmetric_astar_matches_uninformed_dijkstra_and_is_direction_independent() {
        let surface = GeodesicVoronoiBuilder::build(&SphericalSpaceSpec {
            radius: Meters::new(6_371_000.0).unwrap(),
            target_cell_count: 162,
        })
        .unwrap();
        let edges = surface.edges();
        let edge_cost: Vec<f32> = edges
            .iter()
            .enumerate()
            .map(|(i, e)| {
                let len = (e.center_distance.get() / 1_000.0) as f32;
                len * (1.0 + ((i % 7) as f32) * 0.25)
            })
            .collect();
        let topo = BankRoutingTopology::build(&surface, &edge_cost, &vec![0.0; edges.len()]);
        let mut cell_to_city = vec![None; surface.cells().len()];
        cell_to_city[0] = Some(SettlementId::new(0));
        cell_to_city[40] = Some(SettlementId::new(1));
        cell_to_city[15] = Some(SettlementId::new(2));
        let built = vec![false; edges.len()];

        let cost_fwd = exact_astar_total_cost(&surface, &topo, &cell_to_city, &built, 0, 40);
        let cost_rev = exact_astar_total_cost(&surface, &topo, &cell_to_city, &built, 40, 0);
        assert!(
            (cost_fwd - cost_rev).abs() < 1e-9,
            "symmetric endpoint average must yield identical forward/reverse optimal cost"
        );

        // Verify exact match against uninformed Dijkstra (h = 0).
        let dijkstra_cost = uninformed_dijkstra_cost(&topo, &cell_to_city, &built, 0, 40);
        assert!(
            (cost_fwd - dijkstra_cost).abs() < 1e-9,
            "admissible spherical A* must match uninformed Dijkstra exactly"
        );
    }

    fn exact_astar_total_cost(
        surface: &SphericalSurfaceSnapshot,
        topo: &BankRoutingTopology,
        cell_to_city: &[Option<SettlementId>],
        built_edges: &[bool],
        start: usize,
        goal: usize,
    ) -> f64 {
        let mut ws = AStarWorkspace::new(topo.sector_count.len(), topo.total_states);
        let (_, _, total_cost) = run_bank_aware_astar(
            surface,
            topo,
            cell_to_city,
            built_edges,
            start,
            goal,
            ROUTE_REUSE_MULTIPLIER * ROUTE_CITY_NODE_MULTIPLIER,
            &mut ws,
        )
        .expect("reachable");
        total_cost
    }

    fn uninformed_dijkstra_cost(
        topo: &BankRoutingTopology,
        cell_to_city: &[Option<SettlementId>],
        built_edges: &[bool],
        start: usize,
        goal: usize,
    ) -> f64 {
        let mut ws = AStarWorkspace::new(topo.sector_count.len(), topo.total_states);
        let start_state = topo.total_states;
        ws.g_score[start_state] = 0.0;
        ws.state_cell[start_state] = start;
        ws.state_sector[start_state] = FREE_START_SECTOR;
        ws.heap.push(HeapItem {
            f_score: 0.0,
            g_score: 0.0,
            state: start_state,
        });
        while let Some(HeapItem {
            g_score: g,
            state: st,
            ..
        }) = ws.heap.pop()
        {
            if g > ws.g_score[st] {
                continue;
            }
            let u = ws.state_cell[st];
            if u == goal {
                return g;
            }
            let sec_u = ws.state_sector[st];
            let mult_u = if cell_to_city[u].is_some() {
                ROUTE_CITY_NODE_MULTIPLIER
            } else {
                ROUTE_OPEN_NODE_MULTIPLIER
            };
            let k_u = topo.sector_count[u];
            for edge in topo.edges_of(u) {
                let v = edge.neighbor;
                let mult_v = if cell_to_city[v].is_some() {
                    ROUTE_CITY_NODE_MULTIPLIER
                } else {
                    ROUTE_OPEN_NODE_MULTIPLIER
                };
                let reuse = if built_edges[edge.edge_idx] {
                    ROUTE_REUSE_MULTIPLIER
                } else {
                    1.0
                };
                let base_step = edge.static_cost * reuse * 0.5 * (mult_u + mult_v);
                if edge.major_slot == u8::MAX {
                    let ford = topo.min_ford_cost(u, sec_u, edge.non_river_sector);
                    let ng = g + base_step + ford;
                    let ns = edge.neighbor_entry_sector;
                    let nst = topo.state_id(v, ns);
                    relax_astar_state(&mut ws, st, u, edge.edge_idx, nst, v, ns, ng, 0.0);
                } else if k_u < 2 {
                    let ng = g + base_step;
                    for ns in [
                        edge.neighbor_sector_from_before,
                        edge.neighbor_sector_from_after,
                    ] {
                        let nst = topo.state_id(v, ns);
                        relax_astar_state(&mut ws, st, u, edge.edge_idx, nst, v, ns, ng, 0.0);
                    }
                } else {
                    let slot = edge.major_slot;
                    let before_sec = (slot + k_u - 1) % k_u;
                    let after_sec = slot;
                    for (side_sec, v_sec) in [
                        (before_sec, edge.neighbor_sector_from_before),
                        (after_sec, edge.neighbor_sector_from_after),
                    ] {
                        let ng = g + base_step + topo.min_ford_cost(u, sec_u, side_sec);
                        let nst = topo.state_id(v, v_sec);
                        relax_astar_state(&mut ws, st, u, edge.edge_idx, nst, v, v_sec, ng, 0.0);
                    }
                }
            }
        }
        f64::INFINITY
    }

    #[test]
    fn route_network_builds_clean_segments_on_synthetic_sphere() {
        let surface = GeodesicVoronoiBuilder::build(&SphericalSpaceSpec {
            radius: Meters::new(6_371_000.0).unwrap(),
            target_cell_count: 162,
        })
        .unwrap();
        let edge_cost: Vec<f32> = surface
            .edges()
            .iter()
            .map(|e| (e.center_distance.get() / 1_000.0) as f32)
            .collect();
        let cities = vec![
            RouteCitySeed {
                cell: CellId::from_raw(0),
                catchment_weight: 100.0,
                is_major: true,
            },
            RouteCitySeed {
                cell: CellId::from_raw(20),
                catchment_weight: 90.0,
                is_major: true,
            },
            RouteCitySeed {
                cell: CellId::from_raw(50),
                catchment_weight: 50.0,
                is_major: false,
            },
        ];
        let input = RouteNetworkInput {
            cities: &cities,
            edge_cost: &edge_cost,
            major_river_edge_q: &vec![0.0; surface.edges().len()],
        };
        let net = build_route_network(&surface, &input, &BuildCancellation::new()).unwrap();
        assert!(!net.segments.is_empty());
        let seg_edge_count: usize = net.segments.iter().map(|s| s.edges.len()).sum();
        let built_count = net.built_edges.iter().filter(|&&b| b).count();
        assert_eq!(seg_edge_count, built_count);
    }
}
