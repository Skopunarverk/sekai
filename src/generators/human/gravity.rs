//! M2-C: Brandes (2001) reverse-dependency gravity flow assignment, fixed-hub
//! deterministic 3-tier road closure, and one-way settlement tiering (spec §4.3).

use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap, VecDeque};

use thiserror::Error;

use crate::world::human::constants::{
    GRAVITY_ALPHA, GRAVITY_BETA, GRAVITY_CONSERVATION_REL_TOL, GRAVITY_SOFTENING_KM,
    METROPOLIS_TARGET_SHARE, MINOR_LANDMASS_REGIONAL_MIN_SEGMENTS, MINOR_LANDMASS_REGIONAL_SHARE,
    REGIONAL_CENTER_TARGET_SHARE, REGIONAL_FLOW_LENGTH_SHARE, SIZE_BASE_CONNECTIVITY,
    SIZE_LOCAL_CONNECTIVITY_WEIGHT, SIZE_REGIONAL_CONNECTIVITY_WEIGHT, SIZE_TRANSIT_WEIGHT,
    SIZE_TRUNK_CONNECTIVITY_WEIGHT, TRUNK_FLOW_LENGTH_SHARE,
};
use crate::world::human::{
    is_major_landmass, RouteCitySeed, RouteNetwork, RouteSegment, RouteTier, Settlement,
    SettlementId, SettlementTier,
};

/// Errors returned during M2-C gravity flow assignment and tier classification.
#[derive(Debug, Error)]
pub enum GravityClassificationError {
    /// Brandes gravity energy conservation `sum(flow * travel) == sum(F * C)` violated tolerance.
    #[error("Brandes gravity flow conservation residual {residual:.3e} exceeded tolerance {tolerance:.3e}")]
    ConservationViolation { residual: f64, tolerance: f64 },
}

/// Output of M2-C geographic classification ready for `SettlementRouteSnapshot::try_new`.
#[derive(Debug, Clone)]
pub(crate) struct ClassifiedHumanNetwork {
    pub settlements: Vec<Settlement>,
    pub routes: Vec<RouteSegment>,
}

/// Runs the strictly acyclic, single-pass M2-C classifier (spec §4.3):
/// 1. Brandes (2001) reverse-dependency gravity flow on compressed anchor topology
///    using final static `travel_cost_km`, with reachable-pair energy conservation check;
/// 2. Fixed-hub (`is_major`) shortest-path-tree + O(|E|) queue leaf-peeling closure
///    into `Trunk` / `Regional` / `Local`;
/// 3. One-way city `size_index` and `Metropolis` / `RegionalCenter` / `Town` classification
///    (never loops back to mutate roads).
pub(crate) fn classify_by_gravity(
    cities: &[RouteCitySeed],
    city_component: &[u32],
    is_natural_harbor: &[bool],
    is_pass_town: &[bool],
    network: &RouteNetwork,
) -> Result<ClassifiedHumanNetwork, GravityClassificationError> {
    let city_count = cities.len();
    let seg_count = network.segments.len();

    // Build compact anchor graph over cells appearing as endpoints of compressed segments.
    let mut cell_to_anchor: HashMap<u32, usize> = HashMap::new();
    let mut anchor_city: Vec<Option<usize>> = Vec::new();
    let mut anchor_adj: Vec<Vec<(usize, usize, f64)>> = Vec::new();
    let mut seg_anchors: Vec<(usize, usize)> = Vec::with_capacity(seg_count);
    let mut city_anchor: Vec<Option<usize>> = vec![None; city_count];

    let get_or_add_anchor = |cell_raw: u32,
                             city_opt: Option<SettlementId>,
                             cell_to_anchor: &mut HashMap<u32, usize>,
                             anchor_city: &mut Vec<Option<usize>>,
                             anchor_adj: &mut Vec<Vec<(usize, usize, f64)>>,
                             city_anchor: &mut [Option<usize>]|
     -> usize {
        if let Some(&aid) = cell_to_anchor.get(&cell_raw) {
            return aid;
        }
        let aid = anchor_city.len();
        cell_to_anchor.insert(cell_raw, aid);
        let c_idx = city_opt.map(|s| s.raw() as usize);
        anchor_city.push(c_idx);
        anchor_adj.push(Vec::new());
        if let Some(ci) = c_idx {
            city_anchor[ci] = Some(aid);
        }
        aid
    };

    for (si, seg) in network.segments.iter().enumerate() {
        let u = get_or_add_anchor(
            seg.cells[0].raw(),
            seg.start_settlement,
            &mut cell_to_anchor,
            &mut anchor_city,
            &mut anchor_adj,
            &mut city_anchor,
        );
        let v = get_or_add_anchor(
            seg.cells[seg.cells.len() - 1].raw(),
            seg.end_settlement,
            &mut cell_to_anchor,
            &mut anchor_city,
            &mut anchor_adj,
            &mut city_anchor,
        );
        seg_anchors.push((u, v));
        anchor_adj[u].push((v, si, seg.travel_cost_km));
        anchor_adj[v].push((u, si, seg.travel_cost_km));
    }
    for list in &mut anchor_adj {
        list.sort_unstable_by_key(|&(_, si, _)| si);
    }

    let anchor_count = anchor_city.len();

    // -----------------------------------------------------------------------
    // Step 1: Brandes (2001) reverse-dependency gravity flow accumulation
    // -----------------------------------------------------------------------
    let mass: Vec<f64> = cities
        .iter()
        .map(|c| c.catchment_weight.max(0.0).powf(GRAVITY_ALPHA))
        .collect();

    let mut seg_flow = vec![0.0_f64; seg_count];
    let mut city_transit = vec![0.0_f64; city_count];
    let mut rhs_energy = 0.0_f64;

    let mut dist = vec![f64::INFINITY; anchor_count];
    let mut sigma = vec![0.0_f64; anchor_count];
    let mut preds: Vec<Vec<(usize, usize)>> = vec![Vec::new(); anchor_count];
    let mut order: Vec<usize> = Vec::with_capacity(anchor_count);
    let mut demand = vec![0.0_f64; anchor_count];
    let mut dep = vec![0.0_f64; anchor_count];
    let mut heap: BinaryHeap<DijkstraItem> = BinaryHeap::new();

    for s_city in 0..city_count {
        let Some(s_anchor) = city_anchor[s_city] else {
            continue;
        };
        if mass[s_city] <= 0.0 {
            continue;
        }

        order.clear();
        heap.clear();
        dist[s_anchor] = 0.0;
        sigma[s_anchor] = 1.0;
        heap.push(DijkstraItem {
            cost: 0.0,
            node: s_anchor,
        });

        while let Some(DijkstraItem { cost: d, node: u }) = heap.pop() {
            if d > dist[u] {
                continue;
            }
            order.push(u);
            for &(v, si, w) in &anchor_adj[u] {
                let nd = d + w;
                let eps = 1e-11 * nd.max(1.0);
                if nd + eps < dist[v] {
                    dist[v] = nd;
                    sigma[v] = sigma[u];
                    preds[v].clear();
                    preds[v].push((u, si));
                    heap.push(DijkstraItem { cost: nd, node: v });
                } else if (nd - dist[v]).abs() <= eps && dist[v].is_finite() {
                    sigma[v] += sigma[u];
                    preds[v].push((u, si));
                }
            }
        }

        // Accumulate unordered reachable pairs (s_city < j_city) on same connected component.
        for &a in &order {
            if let Some(j_city) = anchor_city[a] {
                if j_city > s_city && city_component[j_city] == city_component[s_city] {
                    let c_sj = dist[a];
                    if c_sj.is_finite() && mass[j_city] > 0.0 {
                        let f_sj = (mass[s_city] * mass[j_city])
                            / (c_sj + GRAVITY_SOFTENING_KM).powf(GRAVITY_BETA);
                        demand[a] = f_sj;
                        dep[a] = f_sj;
                        rhs_energy += f_sj * c_sj;
                    }
                }
            }
        }

        // Brandes reverse topological sweep.
        for &v in order.iter().rev() {
            let dep_v = dep[v];
            if dep_v <= 0.0 {
                continue;
            }
            if v != s_anchor {
                if let Some(v_city) = anchor_city[v] {
                    // Strictly exclude demand originating/terminating at v itself.
                    let transit = (dep_v - demand[v]).max(0.0);
                    city_transit[v_city] += transit;
                }
            }
            let sig_v = sigma[v];
            if sig_v > 0.0 {
                for &(u, si) in &preds[v] {
                    let share = dep_v * (sigma[u] / sig_v);
                    seg_flow[si] += share;
                    dep[u] += share;
                }
            }
        }

        // Clean only touched anchors.
        for &a in &order {
            dist[a] = f64::INFINITY;
            sigma[a] = 0.0;
            preds[a].clear();
            demand[a] = 0.0;
            dep[a] = 0.0;
        }
    }

    // Verify exact Brandes gravity energy conservation identity (spec §4.3 #1).
    let lhs_energy: f64 = network
        .segments
        .iter()
        .enumerate()
        .map(|(si, seg)| seg_flow[si] * seg.travel_cost_km)
        .sum();
    let residual = (lhs_energy - rhs_energy).abs();
    let tolerance = GRAVITY_CONSERVATION_REL_TOL * rhs_energy.max(1.0);
    if residual > tolerance {
        return Err(GravityClassificationError::ConservationViolation {
            residual,
            tolerance,
        });
    }

    // -----------------------------------------------------------------------
    // Step 2: Fixed-hub (`is_major`) 3-tier road classification & queue leaf-peeling
    // -----------------------------------------------------------------------
    let seg_tiers = classify_route_tiers(
        cities,
        city_component,
        &city_anchor,
        &anchor_city,
        &anchor_adj,
        &seg_anchors,
        network,
        &seg_flow,
    );

    // -----------------------------------------------------------------------
    // Step 3: One-way city relative size_index and 3-tier settlement classification
    // -----------------------------------------------------------------------
    let mut conn_total = vec![0u16; city_count];
    let mut conn_trunk = vec![0usize; city_count];
    let mut conn_regional = vec![0usize; city_count];
    let mut conn_local = vec![0usize; city_count];

    for (si, seg) in network.segments.iter().enumerate() {
        let tier = seg_tiers[si];
        for city_opt in [seg.start_settlement, seg.end_settlement] {
            if let Some(sid) = city_opt {
                let ci = sid.raw() as usize;
                conn_total[ci] = conn_total[ci].saturating_add(1);
                match tier {
                    RouteTier::Trunk => conn_trunk[ci] += 1,
                    RouteTier::Regional => conn_regional[ci] += 1,
                    RouteTier::Local => conn_local[ci] += 1,
                }
            }
        }
    }

    // Strictly positive transit sample set T^+ to prevent 0/0 NaN (spec §4.3 #3).
    let mut positive_transit: Vec<f64> = city_transit
        .iter()
        .copied()
        .filter(|&t| t > 0.0 && t.is_finite())
        .collect();
    positive_transit.sort_by(f64::total_cmp);
    let t95 = if positive_transit.is_empty() {
        None
    } else {
        let idx = ((positive_transit.len() as f64 - 1.0) * 0.95).round() as usize;
        Some(positive_transit[idx.min(positive_transit.len() - 1)])
    };

    let mean_w = if city_count > 0 {
        let sum_w: f64 = cities.iter().map(|c| c.catchment_weight.max(0.0)).sum();
        (sum_w / city_count as f64).max(1e-9)
    } else {
        1.0
    };

    let mut size_indices = vec![0.0_f64; city_count];
    for i in 0..city_count {
        let w_term = (cities[i].catchment_weight.max(0.0) / mean_w).sqrt();
        let conn_term = SIZE_BASE_CONNECTIVITY
            + SIZE_TRUNK_CONNECTIVITY_WEIGHT * conn_trunk[i] as f64
            + SIZE_REGIONAL_CONNECTIVITY_WEIGHT * conn_regional[i] as f64
            + SIZE_LOCAL_CONNECTIVITY_WEIGHT * conn_local[i] as f64;
        let transit_mult = match t95 {
            Some(t95_val) if t95_val > 0.0 => {
                1.0 + SIZE_TRANSIT_WEIGHT * (1.0 + city_transit[i]).ln() / (1.0 + t95_val).ln()
            }
            _ => 1.0,
        };
        size_indices[i] = w_term * conn_term * transit_mult;
    }

    let city_tiers = classify_settlement_tiers(cities, city_component, &size_indices);

    let settlements = (0..city_count)
        .map(|i| Settlement {
            id: SettlementId::new(i as u32),
            cell: cities[i].cell,
            tier: city_tiers[i],
            size_index: size_indices[i] as f32,
            catchment_weight: cities[i].catchment_weight as f32,
            connectivity: conn_total[i],
            traffic_centrality: city_transit[i] as f32,
            is_major_hub: cities[i].is_major,
            is_natural_harbor: is_natural_harbor[i],
            is_pass_town: is_pass_town[i],
        })
        .collect();

    let routes = network
        .segments
        .iter()
        .enumerate()
        .map(|(si, seg)| RouteSegment {
            id: seg.id,
            tier: seg_tiers[si],
            cells: seg.cells.clone(),
            edges: seg.edges.clone(),
            start_settlement: seg.start_settlement,
            end_settlement: seg.end_settlement,
            length_km: seg.length_km as f32,
            travel_cost_km: seg.travel_cost_km as f32,
            gravity_flow: seg_flow[si] as f32,
        })
        .collect();

    Ok(ClassifiedHumanNetwork {
        settlements,
        routes,
    })
}

#[allow(clippy::too_many_arguments)]
fn classify_route_tiers(
    cities: &[RouteCitySeed],
    city_component: &[u32],
    city_anchor: &[Option<usize>],
    anchor_city: &[Option<usize>],
    anchor_adj: &[Vec<(usize, usize, f64)>],
    seg_anchors: &[(usize, usize)],
    network: &RouteNetwork,
    seg_flow: &[f64],
) -> Vec<RouteTier> {
    let seg_count = network.segments.len();
    let anchor_count = anchor_city.len();
    let mut tiers = vec![RouteTier::Local; seg_count];
    if seg_count == 0 {
        return tiers;
    }

    // Group cities and segments by landmass component.
    let mut comp_cities: HashMap<u32, Vec<usize>> = HashMap::new();
    for (ci, &cid) in city_component.iter().enumerate() {
        if cid != u32::MAX {
            comp_cities.entry(cid).or_default().push(ci);
        }
    }

    // Assign each anchor and segment to its landmass component via reachable city anchors.
    let mut anchor_comp = vec![u32::MAX; anchor_count];
    let mut bfs = VecDeque::new();
    for (ci, &cid) in city_component.iter().enumerate() {
        if let Some(a) = city_anchor[ci] {
            if anchor_comp[a] == u32::MAX && cid != u32::MAX {
                anchor_comp[a] = cid;
                bfs.push_back(a);
                while let Some(u) = bfs.pop_front() {
                    for &(v, _, _) in &anchor_adj[u] {
                        if anchor_comp[v] == u32::MAX {
                            anchor_comp[v] = cid;
                            bfs.push_back(v);
                        }
                    }
                }
            }
        }
    }

    let mut comp_segs: HashMap<u32, Vec<usize>> = HashMap::new();
    for (si, &(u, _)) in seg_anchors.iter().enumerate() {
        let cid = anchor_comp[u];
        comp_segs.entry(cid).or_default().push(si);
    }

    let mut comp_ids: Vec<u32> = comp_segs.keys().copied().collect();
    comp_ids.sort_unstable();

    let mut is_hub_anchor = vec![false; anchor_count];
    for (ci, seed) in cities.iter().enumerate() {
        if seed.is_major {
            if let Some(a) = city_anchor[ci] {
                is_hub_anchor[a] = true;
            }
        }
    }

    for cid in comp_ids {
        let segs = &comp_segs[&cid];
        let cities_in_comp = comp_cities.get(&cid).map(Vec::as_slice).unwrap_or(&[]);
        let hubs: Vec<usize> = cities_in_comp
            .iter()
            .copied()
            .filter(|&ci| cities[ci].is_major && city_anchor[ci].is_some())
            .collect();

        // Sort segments in this landmass by flow descending (tie-break: segment ID ascending).
        let mut ranked_segs = segs.clone();
        ranked_segs.sort_by(|&a, &b| seg_flow[b].total_cmp(&seg_flow[a]).then_with(|| a.cmp(&b)));
        let total_len: f64 = ranked_segs
            .iter()
            .map(|&si| network.segments[si].length_km)
            .sum();

        if !is_major_landmass(cities_in_comp.len()) || hubs.len() < 2 {
            // Minor landmass: no Trunk; top 40% length -> Regional if >= 3 segments.
            if ranked_segs.len() >= MINOR_LANDMASS_REGIONAL_MIN_SEGMENTS && total_len > 0.0 {
                let mut acc = 0.0;
                for &si in &ranked_segs {
                    if seg_flow[si] <= 0.0 {
                        break;
                    }
                    tiers[si] = RouteTier::Regional;
                    acc += network.segments[si].length_km;
                    if acc >= MINOR_LANDMASS_REGIONAL_SHARE * total_len {
                        break;
                    }
                }
            }
            continue;
        }

        // Major landmass: seed H_flow (top 20% length) and Regional (top 55% length).
        let mut h_flow_segs = Vec::new();
        let mut acc = 0.0;
        for &si in &ranked_segs {
            if seg_flow[si] <= 0.0 {
                break;
            }
            if acc < TRUNK_FLOW_LENGTH_SHARE * total_len {
                h_flow_segs.push(si);
                tiers[si] = RouteTier::Regional;
            } else if acc < REGIONAL_FLOW_LENGTH_SHARE * total_len {
                tiers[si] = RouteTier::Regional;
            }
            acc += network.segments[si].length_km;
        }

        // Build shortest-path tree T rooted at the highest-W major hub in this landmass.
        let root_city = hubs
            .iter()
            .copied()
            .max_by(|&a, &b| {
                cities[a]
                    .catchment_weight
                    .total_cmp(&cities[b].catchment_weight)
                    .then_with(|| b.cmp(&a))
            })
            .expect("major landmass has >= 2 hubs");
        let root_anchor = city_anchor[root_city].expect("hub has anchor");

        let mut dist = vec![f64::INFINITY; anchor_count];
        let mut parent_edge: Vec<Option<(usize, usize)>> = vec![None; anchor_count];
        let mut heap = BinaryHeap::new();
        dist[root_anchor] = 0.0;
        heap.push(DijkstraItem {
            cost: 0.0,
            node: root_anchor,
        });
        while let Some(DijkstraItem { cost: d, node: u }) = heap.pop() {
            if d > dist[u] {
                continue;
            }
            for &(v, si, w) in &anchor_adj[u] {
                let nd = d + w;
                if nd < dist[v] {
                    dist[v] = nd;
                    parent_edge[v] = Some((u, si));
                    heap.push(DijkstraItem { cost: nd, node: v });
                }
            }
        }

        // Mark initial Trunk edge set = tree paths from all hubs U H_flow U endpoints' tree paths.
        let mut in_trunk = vec![false; seg_count];
        let trace_to_root = |mut cur: usize, in_trunk: &mut [bool]| {
            while let Some((p, si)) = parent_edge[cur] {
                if in_trunk[si] {
                    break;
                }
                in_trunk[si] = true;
                cur = p;
            }
        };
        for &hub_ci in &hubs {
            if let Some(a) = city_anchor[hub_ci] {
                trace_to_root(a, &mut in_trunk);
            }
        }
        for &si in &h_flow_segs {
            in_trunk[si] = true;
            let (u, v) = seg_anchors[si];
            trace_to_root(u, &mut in_trunk);
            trace_to_root(v, &mut in_trunk);
        }

        // Deterministic O(|E|) queue leaf-peeling: peel any degree-1 non-hub Trunk anchor.
        let mut trunk_deg = vec![0usize; anchor_count];
        let mut trunk_adj: HashMap<usize, Vec<(usize, usize)>> = HashMap::new();
        for &si in segs {
            if in_trunk[si] {
                let (u, v) = seg_anchors[si];
                trunk_deg[u] += 1;
                trunk_deg[v] += 1;
                trunk_adj.entry(u).or_default().push((v, si));
                trunk_adj.entry(v).or_default().push((u, si));
            }
        }
        let mut peel_queue = VecDeque::new();
        let mut trunk_nodes: Vec<usize> = trunk_adj.keys().copied().collect();
        trunk_nodes.sort_unstable();
        for a in trunk_nodes {
            if trunk_deg[a] == 1 && !is_hub_anchor[a] {
                peel_queue.push_back(a);
            }
        }
        while let Some(u) = peel_queue.pop_front() {
            if trunk_deg[u] != 1 || is_hub_anchor[u] {
                continue;
            }
            if let Some(nbs) = trunk_adj.get(&u) {
                for &(v, si) in nbs {
                    if in_trunk[si] {
                        in_trunk[si] = false;
                        trunk_deg[u] -= 1;
                        trunk_deg[v] -= 1;
                        // Downgrade peeled Trunk edge back to Regional.
                        tiers[si] = RouteTier::Regional;
                        if trunk_deg[v] == 1 && !is_hub_anchor[v] {
                            peel_queue.push_back(v);
                        }
                        break;
                    }
                }
            }
        }

        for &si in segs {
            if in_trunk[si] {
                tiers[si] = RouteTier::Trunk;
            }
        }
    }

    tiers
}

fn classify_settlement_tiers(
    cities: &[RouteCitySeed],
    city_component: &[u32],
    size_indices: &[f64],
) -> Vec<SettlementTier> {
    let n = cities.len();
    let mut tiers = vec![SettlementTier::Town; n];
    if n == 0 {
        return tiers;
    }

    // Group cities by landmass component.
    let mut comp_cities: HashMap<u32, Vec<usize>> = HashMap::new();
    for (ci, &cid) in city_component.iter().enumerate() {
        comp_cities.entry(cid).or_default().push(ci);
    }

    // Identify major landmasses and compute global Metropolis quota (~5% of total cities).
    let mut major_comps: Vec<(u32, f64)> = comp_cities
        .iter()
        .filter(|(_, list)| is_major_landmass(list.len()))
        .map(|(&cid, list)| {
            let total_w: f64 = list
                .iter()
                .map(|&ci| cities[ci].catchment_weight.max(0.0))
                .sum();
            (cid, total_w)
        })
        .collect();
    major_comps.sort_by_key(|&(cid, _)| cid);

    let total_metro_quota =
        ((n as f64 * METROPOLIS_TARGET_SHARE).round() as usize).max(major_comps.len());
    let total_major_w: f64 = major_comps.iter().map(|&(_, w)| w).sum();

    // Allocate >= 1 Metropolis per major landmass, distributing remaining quota proportionally to W.
    let mut metro_quota: HashMap<u32, usize> = HashMap::new();
    let mut remainders: Vec<(u32, f64)> = Vec::with_capacity(major_comps.len());
    let mut assigned = 0usize;
    let extra_pool = total_metro_quota.saturating_sub(major_comps.len());
    for &(cid, w) in &major_comps {
        let share = if total_major_w > 0.0 {
            extra_pool as f64 * (w / total_major_w)
        } else {
            0.0
        };
        let extra = share.floor() as usize;
        let count = (1 + extra).min(comp_cities[&cid].len());
        metro_quota.insert(cid, count);
        assigned += count;
        remainders.push((cid, share - share.floor()));
    }
    remainders.sort_by(|&(c1, r1), &(c2, r2)| r2.total_cmp(&r1).then_with(|| c1.cmp(&c2)));
    for &(cid, _) in &remainders {
        if assigned >= total_metro_quota {
            break;
        }
        let max_cap = comp_cities[&cid].len();
        if let Some(q) = metro_quota.get_mut(&cid) {
            if *q < max_cap {
                *q += 1;
                assigned += 1;
            }
        }
    }

    // Assign tiers per landmass.
    let mut all_cids: Vec<u32> = comp_cities.keys().copied().collect();
    all_cids.sort_unstable();
    for cid in all_cids {
        let mut ranked = comp_cities[&cid].clone();
        ranked.sort_by(|&a, &b| {
            size_indices[b]
                .total_cmp(&size_indices[a])
                .then_with(|| cities[a].cell.cmp(&cities[b].cell))
        });

        let m_quota = metro_quota.get(&cid).copied().unwrap_or(0);
        for &ci in ranked.iter().take(m_quota) {
            tiers[ci] = SettlementTier::Metropolis;
        }

        // Every non-Metropolis `is_major` hub is guaranteed at least RegionalCenter.
        let mut regional_count = 0usize;
        for &ci in &ranked {
            if tiers[ci] == SettlementTier::Town && cities[ci].is_major {
                tiers[ci] = SettlementTier::RegionalCenter;
                regional_count += 1;
            }
        }

        // Top up RegionalCenter to ~25% of this landmass's cities.
        let target_regional = (ranked.len() as f64 * REGIONAL_CENTER_TARGET_SHARE).round() as usize;
        for &ci in &ranked {
            if regional_count >= target_regional {
                break;
            }
            if tiers[ci] == SettlementTier::Town {
                tiers[ci] = SettlementTier::RegionalCenter;
                regional_count += 1;
            }
        }
    }

    tiers
}

#[derive(Clone, Copy)]
struct DijkstraItem {
    cost: f64,
    node: usize,
}

impl PartialEq for DijkstraItem {
    fn eq(&self, other: &Self) -> bool {
        self.cost.to_bits() == other.cost.to_bits() && self.node == other.node
    }
}

impl Eq for DijkstraItem {}

impl Ord for DijkstraItem {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .cost
            .total_cmp(&self.cost)
            .then_with(|| other.node.cmp(&self.node))
    }
}

impl PartialOrd for DijkstraItem {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::human::{RawRouteSegment, RouteSegmentId};
    use crate::world::{CellId, EdgeId};

    #[test]
    fn two_city_island_with_zero_transit_never_produces_nan() {
        let cities = vec![
            RouteCitySeed {
                cell: CellId::from_raw(0),
                catchment_weight: 1000.0,
                is_major: false,
            },
            RouteCitySeed {
                cell: CellId::from_raw(1),
                catchment_weight: 800.0,
                is_major: false,
            },
        ];
        let seg = RawRouteSegment {
            id: RouteSegmentId::new(0),
            cells: vec![CellId::from_raw(0), CellId::from_raw(1)],
            edges: vec![EdgeId::from_raw(0)],
            start_settlement: Some(SettlementId::new(0)),
            end_settlement: Some(SettlementId::new(1)),
            length_km: 150.0,
            travel_cost_km: 180.0,
        };
        let net = RouteNetwork {
            built_edges: vec![true],
            segments: vec![seg],
            parallel_dropped: 0,
        };
        let classified =
            classify_by_gravity(&cities, &[0, 0], &[false, false], &[false, false], &net)
                .expect("classification must succeed with zero transit");
        for s in &classified.settlements {
            assert!(s.size_index.is_finite() && s.size_index > 0.0);
            assert_eq!(s.traffic_centrality, 0.0);
        }
        assert!(classified.routes[0].gravity_flow > 0.0);
        assert_eq!(classified.routes[0].tier, RouteTier::Local);
    }

    #[test]
    fn cross_component_unreachable_pairs_preserve_energy_conservation() {
        // Two disconnected 2-city islands must not multiply 0 * INF.
        let cities = vec![
            RouteCitySeed {
                cell: CellId::from_raw(0),
                catchment_weight: 1000.0,
                is_major: false,
            },
            RouteCitySeed {
                cell: CellId::from_raw(1),
                catchment_weight: 900.0,
                is_major: false,
            },
            RouteCitySeed {
                cell: CellId::from_raw(2),
                catchment_weight: 1200.0,
                is_major: false,
            },
            RouteCitySeed {
                cell: CellId::from_raw(3),
                catchment_weight: 700.0,
                is_major: false,
            },
        ];
        let net = RouteNetwork {
            built_edges: vec![true, true],
            segments: vec![
                RawRouteSegment {
                    id: RouteSegmentId::new(0),
                    cells: vec![CellId::from_raw(0), CellId::from_raw(1)],
                    edges: vec![EdgeId::from_raw(0)],
                    start_settlement: Some(SettlementId::new(0)),
                    end_settlement: Some(SettlementId::new(1)),
                    length_km: 120.0,
                    travel_cost_km: 140.0,
                },
                RawRouteSegment {
                    id: RouteSegmentId::new(1),
                    cells: vec![CellId::from_raw(2), CellId::from_raw(3)],
                    edges: vec![EdgeId::from_raw(1)],
                    start_settlement: Some(SettlementId::new(2)),
                    end_settlement: Some(SettlementId::new(3)),
                    length_km: 130.0,
                    travel_cost_km: 160.0,
                },
            ],
            parallel_dropped: 0,
        };
        let classified =
            classify_by_gravity(&cities, &[0, 0, 1, 1], &[false; 4], &[false; 4], &net)
                .expect("disconnected islands satisfy conservation");
        assert!(classified.routes[0].gravity_flow.is_finite());
        assert!(classified.routes[1].gravity_flow.is_finite());
    }

    #[test]
    fn trunk_closure_peels_non_hub_leaves_and_connects_all_major_hubs() {
        // Major landmass with 10 cities: 2 hubs (0, 5) on a chain 0-1-2-3-4-5 plus a hanging
        // high-flow spur 2-6-7-8-9 (non-hubs) to verify queue leaf-peeling removes all non-hub Trunk leaves.
        let mut cities = Vec::new();
        for i in 0..10u32 {
            cities.push(RouteCitySeed {
                cell: CellId::from_raw(i),
                catchment_weight: if i == 0 || i == 5 { 50_000.0 } else { 10_000.0 },
                is_major: i == 0 || i == 5,
            });
        }
        let pairs = [
            (0, 1),
            (1, 2),
            (2, 3),
            (3, 4),
            (4, 5),
            (2, 6),
            (6, 7),
            (7, 8),
            (8, 9),
        ];
        let segments: Vec<RawRouteSegment> = pairs
            .iter()
            .enumerate()
            .map(|(i, &(u, v))| RawRouteSegment {
                id: RouteSegmentId::new(i as u32),
                cells: vec![CellId::from_raw(u), CellId::from_raw(v)],
                edges: vec![EdgeId::from_raw(i as u32)],
                start_settlement: Some(SettlementId::new(u)),
                end_settlement: Some(SettlementId::new(v)),
                length_km: 150.0,
                travel_cost_km: 150.0,
            })
            .collect();
        let net = RouteNetwork {
            built_edges: vec![true; pairs.len()],
            segments,
            parallel_dropped: 0,
        };
        let classified = classify_by_gravity(&cities, &[0; 10], &[false; 10], &[false; 10], &net)
            .expect("closure succeeds");

        // All edges on the backbone 0-1-2-3-4-5 must be Trunk.
        for i in 0..5 {
            assert_eq!(classified.routes[i].tier, RouteTier::Trunk);
        }
        // All hanging non-hub spur edges 2-6-7-8-9 must be peeled off Trunk!
        for i in 5..9 {
            assert_ne!(classified.routes[i].tier, RouteTier::Trunk);
        }
        // Hubs must be >= RegionalCenter, and at least one Metropolis exists.
        assert!(classified
            .settlements
            .iter()
            .any(|s| s.tier == SettlementTier::Metropolis));
        assert!(classified.settlements[0].tier != SettlementTier::Town);
        assert!(classified.settlements[5].tier != SettlementTier::Town);
    }
}
