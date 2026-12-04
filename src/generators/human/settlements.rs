//! M2-A: Geographic settlement placement via symmetric variable-radius geodesic
//! Poisson disk sampling, pass-town chartering, catchment Voronoi weighting, and
//! major continental hub selection (spec §4.1).

use std::cmp::Ordering;
use std::collections::{BinaryHeap, VecDeque};

use crate::engine::BuildCancellation;
use crate::world::human::constants::{
    MAJOR_HUB_RATIO_DIVISOR, MAJOR_HUB_SPACING_COEFF, PASS_TOWN_MIN_HABITABILITY,
    PASS_TOWN_MIN_SPACING_KM, SETTLEMENT_BASE_RADIUS_KM, SETTLEMENT_HABITABILITY_SATURATION,
    SETTLEMENT_JITTER_MAX, SETTLEMENT_JITTER_MIN, SETTLEMENT_MIN_HABITABILITY,
    SETTLEMENT_RADIUS_SCALE_MAX, SETTLEMENT_RADIUS_SCALE_MIN,
};
use crate::world::human::{
    evaluate_cell_habitability_from_atlas, is_major_landmass, CivilizationSnapshot, CultureId,
    HabitatSnapshot, HumanGeographyMode, PolityId, RouteCitySeed,
};
use crate::world::natural::AtlasTerrainSnapshot;
use crate::world::spatial::SphericalSurfaceSnapshot;
use crate::world::CellId;

/// Intermediate M2-A/M4 settlement selection result fed into M2-B routing and M2-C classification.
#[derive(Debug, Clone)]
pub(crate) struct PlacedSettlements {
    /// Decoupled route-engine city seeds (`cell`, `catchment_weight`, `is_major`).
    pub seeds: Vec<RouteCitySeed>,
    /// Landmass component ID per placed settlement.
    pub city_component: Vec<u32>,
    /// Whether each placed settlement sits on an unfrozen natural-harbor coastal cell (`sea_n == 1`).
    pub is_natural_harbor: Vec<bool>,
    /// Whether each placed settlement coincides with an M1 mountain pass.
    pub is_pass_town: Vec<bool>,
    /// Whether each placed settlement is an M4 sovereign polity capital.
    pub is_capital: Vec<bool>,
    /// M4 ecological culture owning each settlement's cell (`None` in Geographic mode).
    pub culture_id: Vec<Option<CultureId>>,
    /// M4 sovereign polity governing each settlement's cell (`None` for stateless/Geographic).
    pub polity_id: Vec<Option<PolityId>>,
}

/// Generates M2-A/M4 settlements, catchment weights, and major hubs on truth layer T.
///
/// In [`HumanGeographyMode::Geographic`], all habitable dry land is eligible.
/// In [`HumanGeographyMode::Civilization`], polity capitals are anchored first as guaranteed
/// `is_major` hubs, and remaining settlements are strictly restricted to culture-settled cells
/// (`civilization.cell_culture()[cell].is_some()`), preserving uninhabited wilderness margins.
pub(crate) fn place_settlements(
    atlas: &AtlasTerrainSnapshot,
    habitat: &HabitatSnapshot,
    civilization: &CivilizationSnapshot,
    root_seed: u64,
    cancellation: &BuildCancellation,
) -> Result<PlacedSettlements, ()> {
    if cancellation.is_cancelled() {
        return Err(());
    }
    let surface = atlas.surface();
    let cells = surface.cells();
    let edges = surface.edges();
    let n = cells.len();
    let hab = habitat.habitability();
    let edge_cost = habitat.land_edge_cost();

    // Precompute compact CSR traversable land adjacency with physical geodesic distances (km).
    let mut deg = vec![0u32; n];
    let mut has_traversable_cell = vec![false; n];
    for (ei, edge) in edges.iter().enumerate() {
        if !edge_cost[ei].is_finite() {
            continue;
        }
        let u = edge.cells[0].raw() as usize;
        let v = edge.cells[1].raw() as usize;
        deg[u] += 1;
        deg[v] += 1;
        has_traversable_cell[u] = true;
        has_traversable_cell[v] = true;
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
    let mut adj_km = vec![0.0_f64; total_dir as usize];
    for (ei, edge) in edges.iter().enumerate() {
        if !edge_cost[ei].is_finite() {
            continue;
        }
        let u = edge.cells[0].raw() as usize;
        let v = edge.cells[1].raw() as usize;
        let dist_km = edge.center_distance.get() / 1_000.0;
        let su = cursor[u] as usize;
        adj_nb[su] = v as u32;
        adj_km[su] = dist_km;
        cursor[u] += 1;
        let sv = cursor[v] as usize;
        adj_nb[sv] = u as u32;
        adj_km[sv] = dist_km;
        cursor[v] += 1;
    }

    let civ_active = civilization.mode() == HumanGeographyMode::Civilization;
    let cell_culture = civilization.cell_culture();
    let cell_polity = civilization.cell_polity();
    let cell_allowed = |i: usize| -> bool { !civ_active || cell_culture[i].is_some() };

    // Include isolated habitable islands (no traversable land edges, yet habitable dry land).
    let mut cell_component = vec![u32::MAX; n];
    let mut comp_areas_km2: Vec<f64> = Vec::new();
    let mut comp_best_candidate: Vec<Option<(usize, f32)>> = Vec::new();
    let mut queue = VecDeque::new();
    for start in 0..n {
        if cell_component[start] != u32::MAX {
            continue;
        }
        if !has_traversable_cell[start] && hab[start] < SETTLEMENT_MIN_HABITABILITY {
            continue;
        }
        let cid = comp_areas_km2.len() as u32;
        cell_component[start] = cid;
        queue.push_back(start);
        let mut area_km2 = 0.0_f64;
        let mut best: Option<(usize, f32)> = None;
        while let Some(u) = queue.pop_front() {
            area_km2 += cells[u].area.get() / 1_000_000.0;
            let hu = hab[u];
            if hu >= SETTLEMENT_MIN_HABITABILITY && cell_allowed(u) {
                let better = match best {
                    None => true,
                    Some((best_u, best_h)) => hu > best_h || (hu == best_h && u < best_u),
                };
                if better {
                    best = Some((u, hu));
                }
            }
            let s0 = adj_offsets[u] as usize;
            let s1 = adj_offsets[u + 1] as usize;
            for &nb in &adj_nb[s0..s1] {
                let v = nb as usize;
                if cell_component[v] == u32::MAX {
                    cell_component[v] = cid;
                    queue.push_back(v);
                }
            }
        }
        comp_areas_km2.push(area_km2);
        comp_best_candidate.push(best);
    }

    // Build sorted candidate list: (H * jitter desc, cell_id asc), honoring settled_mask in M4.
    let mut candidates: Vec<(usize, f64)> = Vec::new();
    for (i, &h) in hab.iter().enumerate() {
        if h >= SETTLEMENT_MIN_HABITABILITY && cell_allowed(i) {
            let score = f64::from(h) * deterministic_jitter(root_seed, i as u64);
            candidates.push((i, score));
        }
    }
    candidates.sort_by(|&(ia, sa), &(ib, sb)| sb.total_cmp(&sa).then_with(|| ia.cmp(&ib)));

    let max_radius_km = SETTLEMENT_BASE_RADIUS_KM * SETTLEMENT_RADIUS_SCALE_MAX;
    let mut blocked = vec![false; n];
    let mut nearest_city_dist = vec![f64::INFINITY; n];
    let mut city_cells: Vec<usize> = Vec::new();
    let mut is_city_cell = vec![false; n];
    let mut is_capital_cell = vec![false; n];
    let mut comp_has_city = vec![false; comp_areas_km2.len()];
    let mut dijkstra_heap: BinaryHeap<MinDistState> = BinaryHeap::new();
    let mut local_dist = vec![f64::INFINITY; n];
    let mut touched = Vec::new();

    // In M4 civilization mode, unconditionally anchor all polity capitals first so their
    // exclusion disks shape surrounding town spacing cleanly.
    if civ_active {
        for pol in civilization.polities() {
            let cell_idx = pol.capital_cell.raw() as usize;
            if is_city_cell[cell_idx] {
                continue;
            }
            let r_i = settlement_spacing_radius_km(hab[cell_idx]);
            accept_city(
                cell_idx,
                r_i,
                max_radius_km,
                &adj_offsets,
                &adj_nb,
                &adj_km,
                &mut blocked,
                &mut nearest_city_dist,
                &mut local_dist,
                &mut touched,
                &mut dijkstra_heap,
            );
            is_city_cell[cell_idx] = true;
            is_capital_cell[cell_idx] = true;
            city_cells.push(cell_idx);
            let cid = cell_component[cell_idx];
            if cid != u32::MAX {
                comp_has_city[cid as usize] = true;
            }
        }
    }

    for &(cell_idx, _) in &candidates {
        if cancellation.is_cancelled() {
            return Err(());
        }
        let r_i = settlement_spacing_radius_km(hab[cell_idx]);
        if blocked[cell_idx] || nearest_city_dist[cell_idx] < r_i {
            continue;
        }
        accept_city(
            cell_idx,
            r_i,
            max_radius_km,
            &adj_offsets,
            &adj_nb,
            &adj_km,
            &mut blocked,
            &mut nearest_city_dist,
            &mut local_dist,
            &mut touched,
            &mut dijkstra_heap,
        );
        is_city_cell[cell_idx] = true;
        city_cells.push(cell_idx);
        let cid = cell_component[cell_idx];
        if cid != u32::MAX {
            comp_has_city[cid as usize] = true;
        }
    }

    // Guarantee at least 1 settlement on every landmass component that has any H >= 10 cell.
    for (cid, best) in comp_best_candidate.iter().enumerate() {
        if comp_has_city[cid] {
            continue;
        }
        if let Some((cell_idx, h)) = *best {
            let r_i = settlement_spacing_radius_km(h);
            accept_city(
                cell_idx,
                r_i,
                max_radius_km,
                &adj_offsets,
                &adj_nb,
                &adj_km,
                &mut blocked,
                &mut nearest_city_dist,
                &mut local_dist,
                &mut touched,
                &mut dijkstra_heap,
            );
            is_city_cell[cell_idx] = true;
            city_cells.push(cell_idx);
            comp_has_city[cid] = true;
        }
    }

    // Mountain-pass town chartering (spec §4.1: passes are already sorted by prominence desc).
    let mut pass_cell_mask = vec![false; n];
    for pass in habitat.mountain_passes() {
        let idx = pass.cell.raw() as usize;
        pass_cell_mask[idx] = true;
        if is_city_cell[idx] {
            continue;
        }
        if hab[idx] >= PASS_TOWN_MIN_HABITABILITY
            && cell_allowed(idx)
            && nearest_city_dist[idx] >= PASS_TOWN_MIN_SPACING_KM
        {
            accept_city(
                idx,
                PASS_TOWN_MIN_SPACING_KM,
                max_radius_km,
                &adj_offsets,
                &adj_nb,
                &adj_km,
                &mut blocked,
                &mut nearest_city_dist,
                &mut local_dist,
                &mut touched,
                &mut dijkstra_heap,
            );
            is_city_cell[idx] = true;
            city_cells.push(idx);
        }
    }

    if cancellation.is_cancelled() {
        return Err(());
    }

    // Sort settlements deterministically by CellId for canonical SettlementId assignment.
    city_cells.sort_unstable();
    let city_count = city_cells.len();

    // Multi-source Voronoi over land geodesic distances to compute catchment integral W_i.
    let catchment_weights =
        compute_catchment_weights(surface, &adj_offsets, &adj_nb, &adj_km, hab, &city_cells);

    // Select initial continental hubs (`is_major`) on each major landmass (`n_b >= 8`).
    let mut city_component = Vec::with_capacity(city_count);
    let mut comp_cities: Vec<Vec<usize>> = vec![Vec::new(); comp_areas_km2.len()];
    for (city_id, &cell_idx) in city_cells.iter().enumerate() {
        let cid = cell_component[cell_idx];
        city_component.push(cid);
        if cid != u32::MAX {
            comp_cities[cid as usize].push(city_id);
        }
    }

    let mut is_major = vec![false; city_count];
    let mut is_capital = vec![false; city_count];
    for (city_id, &cell_idx) in city_cells.iter().enumerate() {
        if is_capital_cell[cell_idx] {
            is_capital[city_id] = true;
            // Every sovereign capital serves as a Round-1 trunk backbone hub.
            is_major[city_id] = true;
        }
    }
    for (cid, cities_in_comp) in comp_cities.iter().enumerate() {
        let n_b = cities_in_comp.len();
        if !is_major_landmass(n_b) {
            continue;
        }
        let target_k = ((n_b as f64 / MAJOR_HUB_RATIO_DIVISOR).round() as usize)
            .max(2)
            .min(n_b);
        let spacing_km = if target_k > 0 {
            MAJOR_HUB_SPACING_COEFF * (comp_areas_km2[cid] / target_k as f64).sqrt()
        } else {
            0.0
        };
        let mut ranked = cities_in_comp.clone();
        ranked.sort_by(|&a, &b| {
            catchment_weights[b]
                .total_cmp(&catchment_weights[a])
                .then_with(|| city_cells[a].cmp(&city_cells[b]))
        });

        let mut selected: Vec<usize> = cities_in_comp
            .iter()
            .copied()
            .filter(|&ci| is_major[ci])
            .collect();
        // Use spherical geodesic separation between cell centroids for continental hub dispersion.
        let radius_km = surface.radius().get() / 1_000.0;
        for &cand in &ranked {
            if selected.len() >= target_k {
                break;
            }
            if is_major[cand] {
                continue;
            }
            let cand_dir = cells[city_cells[cand]].centroid;
            let too_close = selected.iter().any(|&other| {
                let other_dir = cells[city_cells[other]].centroid;
                let dist = crate::world::spatial::central_angle(cand_dir, other_dir) * radius_km;
                dist < spacing_km
            });
            if !too_close {
                selected.push(cand);
                is_major[cand] = true;
            }
        }
        // Guarantee at least 2 major hubs per major landmass (spec §4.1).
        for &cand in &ranked {
            if selected.len() >= 2 {
                break;
            }
            if !is_major[cand] {
                selected.push(cand);
                is_major[cand] = true;
            }
        }
    }

    // Build final RouteCitySeeds and harbor/pass/civilization metadata using SSOT cell evaluator.
    let mut seeds = Vec::with_capacity(city_count);
    let mut is_natural_harbor = Vec::with_capacity(city_count);
    let mut is_pass_town = Vec::with_capacity(city_count);
    let mut culture_id = Vec::with_capacity(city_count);
    let mut polity_id = Vec::with_capacity(city_count);
    for (city_id, &cell_idx) in city_cells.iter().enumerate() {
        let cell = CellId::from_raw(cell_idx as u32);
        let harbor = evaluate_cell_habitability_from_atlas(atlas, cell)
            .is_some_and(|eval| eval.is_natural_harbor);
        seeds.push(RouteCitySeed {
            cell,
            catchment_weight: catchment_weights[city_id],
            is_major: is_major[city_id],
        });
        is_natural_harbor.push(harbor);
        is_pass_town.push(pass_cell_mask[cell_idx]);
        culture_id.push(cell_culture[cell_idx]);
        polity_id.push(cell_polity[cell_idx]);
    }

    Ok(PlacedSettlements {
        seeds,
        city_component,
        is_natural_harbor,
        is_pass_town,
        is_capital,
        culture_id,
        polity_id,
    })
}

/// Computes the symmetric variable Poisson spacing radius `R(c)` in kilometres.
pub(crate) fn settlement_spacing_radius_km(habitability: f32) -> f64 {
    let t =
        (f64::from(habitability) / f64::from(SETTLEMENT_HABITABILITY_SATURATION)).clamp(0.0, 1.0);
    let scale = SETTLEMENT_RADIUS_SCALE_MAX
        + (SETTLEMENT_RADIUS_SCALE_MIN - SETTLEMENT_RADIUS_SCALE_MAX) * t;
    SETTLEMENT_BASE_RADIUS_KM * scale
}

/// Deterministic SplitMix64 jitter in `[SETTLEMENT_JITTER_MIN, SETTLEMENT_JITTER_MAX]`.
fn deterministic_jitter(seed: u64, cell_index: u64) -> f64 {
    let mut z = seed
        .wrapping_add(cell_index.wrapping_mul(0x9E37_79B9_7F4A_7C15))
        .wrapping_add(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^= z >> 31;
    // Map upper 53 bits to uniform [0, 1).
    let unit = (z >> 11) as f64 * (1.0 / ((1u64 << 53) as f64));
    SETTLEMENT_JITTER_MIN + unit * (SETTLEMENT_JITTER_MAX - SETTLEMENT_JITTER_MIN)
}

#[derive(Clone, Copy)]
struct MinDistState {
    dist: f64,
    node: usize,
}

impl PartialEq for MinDistState {
    fn eq(&self, other: &Self) -> bool {
        self.dist.to_bits() == other.dist.to_bits() && self.node == other.node
    }
}

impl Eq for MinDistState {}

impl Ord for MinDistState {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .dist
            .total_cmp(&self.dist)
            .then_with(|| other.node.cmp(&self.node))
    }
}

impl PartialOrd for MinDistState {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[allow(clippy::too_many_arguments)]
fn accept_city(
    start: usize,
    own_radius_km: f64,
    max_radius_km: f64,
    adj_offsets: &[u32],
    adj_nb: &[u32],
    adj_km: &[f64],
    blocked: &mut [bool],
    nearest_city_dist: &mut [f64],
    local_dist: &mut [f64],
    touched: &mut Vec<usize>,
    heap: &mut BinaryHeap<MinDistState>,
) {
    touched.clear();
    heap.clear();
    local_dist[start] = 0.0;
    touched.push(start);
    heap.push(MinDistState {
        dist: 0.0,
        node: start,
    });

    while let Some(MinDistState { dist, node }) = heap.pop() {
        if dist > local_dist[node] {
            continue;
        }
        if dist < own_radius_km {
            blocked[node] = true;
        }
        if dist < nearest_city_dist[node] {
            nearest_city_dist[node] = dist;
        }
        let s0 = adj_offsets[node] as usize;
        let s1 = adj_offsets[node + 1] as usize;
        for pos in s0..s1 {
            let next = adj_nb[pos] as usize;
            let nd = dist + adj_km[pos];
            if nd <= max_radius_km && nd < local_dist[next] {
                if local_dist[next].is_infinite() {
                    touched.push(next);
                }
                local_dist[next] = nd;
                heap.push(MinDistState {
                    dist: nd,
                    node: next,
                });
            }
        }
    }
    for &u in touched.iter() {
        local_dist[u] = f64::INFINITY;
    }
}

#[derive(Clone, Copy)]
struct VoronoiState {
    dist: f64,
    owner: usize,
    cell: usize,
}

impl PartialEq for VoronoiState {
    fn eq(&self, other: &Self) -> bool {
        self.dist.to_bits() == other.dist.to_bits()
            && self.owner == other.owner
            && self.cell == other.cell
    }
}

impl Eq for VoronoiState {}

impl Ord for VoronoiState {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .dist
            .total_cmp(&self.dist)
            .then_with(|| other.owner.cmp(&self.owner))
            .then_with(|| other.cell.cmp(&self.cell))
    }
}

impl PartialOrd for VoronoiState {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

fn compute_catchment_weights(
    surface: &SphericalSurfaceSnapshot,
    adj_offsets: &[u32],
    adj_nb: &[u32],
    adj_km: &[f64],
    hab: &[f32],
    city_cells: &[usize],
) -> Vec<f64> {
    let n = surface.cells().len();
    let mut dist = vec![f64::INFINITY; n];
    let mut owner = vec![usize::MAX; n];
    let mut heap = BinaryHeap::with_capacity(city_cells.len() * 4);
    for (city_id, &cell) in city_cells.iter().enumerate() {
        dist[cell] = 0.0;
        owner[cell] = city_id;
        heap.push(VoronoiState {
            dist: 0.0,
            owner: city_id,
            cell,
        });
    }

    while let Some(VoronoiState {
        dist: d,
        owner: own,
        cell: u,
    }) = heap.pop()
    {
        if d > dist[u] || (d == dist[u] && own > owner[u]) {
            continue;
        }
        let s0 = adj_offsets[u] as usize;
        let s1 = adj_offsets[u + 1] as usize;
        for pos in s0..s1 {
            let v = adj_nb[pos] as usize;
            let nd = d + adj_km[pos];
            if nd < dist[v] || (nd == dist[v] && own < owner[v]) {
                dist[v] = nd;
                owner[v] = own;
                heap.push(VoronoiState {
                    dist: nd,
                    owner: own,
                    cell: v,
                });
            }
        }
    }

    let mut weights = vec![0.0_f64; city_cells.len()];
    for (i, cell) in surface.cells().iter().enumerate() {
        let own = owner[i];
        if own != usize::MAX && hab[i] > 0.0 {
            let area_km2 = cell.area.get() / 1_000_000.0;
            weights[own] += f64::from(hab[i]) * area_km2;
        }
    }
    weights
}
