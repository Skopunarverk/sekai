//! M2-C: Brandes (2001) reverse-dependency gravity flow assignment, fixed-hub
//! deterministic 3-tier road closure, and one-way settlement tiering (spec §4.3).

use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap, VecDeque};

use rayon::prelude::*;
use thiserror::Error;

use crate::world::human::constants::{
    GRAVITY_ALPHA, GRAVITY_BETA, GRAVITY_CONSERVATION_REL_TOL, GRAVITY_SOFTENING_KM,
    METROPOLIS_TARGET_SHARE, MINOR_LANDMASS_REGIONAL_MIN_SEGMENTS, MINOR_LANDMASS_REGIONAL_SHARE,
    PORT_TRANSFER_COST_KM, REGIONAL_CENTER_TARGET_SHARE, REGIONAL_FLOW_LENGTH_SHARE,
    SEA_MAJOR_FLOW_LENGTH_SHARE, SIZE_BASE_CONNECTIVITY, SIZE_LOCAL_CONNECTIVITY_WEIGHT,
    SIZE_REGIONAL_CONNECTIVITY_WEIGHT, SIZE_RIVER_CONNECTIVITY_WEIGHT,
    SIZE_SEA_MAJOR_CONNECTIVITY_WEIGHT, SIZE_SEA_MINOR_CONNECTIVITY_WEIGHT, SIZE_TRANSIT_WEIGHT,
    SIZE_TRUNK_CONNECTIVITY_WEIGHT, TRUNK_FLOW_LENGTH_SHARE,
};
use crate::world::human::{
    is_major_landmass, CultureId, PolityId, PortKind, RawWaterKind, RouteCitySeed, RouteNetwork,
    RouteSegment, RouteSegmentId, RouteTier, Settlement, SettlementId, SettlementTier,
    WaterRouteNetwork,
};

/// Errors returned during M2-C gravity flow assignment and tier classification.
#[derive(Debug, Error)]
pub enum GravityClassificationError {
    /// Brandes gravity energy conservation `sum(flow * travel) == sum(F * C)` violated tolerance.
    #[error("Brandes gravity flow conservation residual {residual:.3e} exceeded tolerance {tolerance:.3e}")]
    ConservationViolation { residual: f64, tolerance: f64 },
}

/// Optional M4 civilization attribution slices carried through `classify_by_gravity`
/// into published `Settlement` and `RouteSegment` records without coupling the gravity solver.
#[derive(Debug, Clone, Copy)]
pub(crate) struct CivilizationAttribution<'a> {
    pub is_capital: &'a [bool],
    pub culture_id: &'a [Option<CultureId>],
    pub polity_id: &'a [Option<PolityId>],
    pub cell_polity: &'a [Option<PolityId>],
}

/// Output of M2-C geographic classification ready for `SettlementRouteSnapshot::try_new`.
#[derive(Debug, Clone)]
pub(crate) struct ClassifiedHumanNetwork {
    pub settlements: Vec<Settlement>,
    pub routes: Vec<RouteSegment>,
}

/// Runs the strictly acyclic, single-pass M2-C + M3a multimodal classifier:
/// 1. Unified multimodal Brandes (2001) reverse-dependency gravity flow over land roads,
///    maritime lanes, navigable rivers/lakes, and port transshipment edges (`PORT_TRANSFER_COST_KM`),
///    with exact reachable-pair energy conservation check (`<= 1e-6`);
/// 2. Fixed-hub (`is_major`) shortest-path-tree + `O(|E|)` queue leaf-peeling closure
///    for land roads (`Trunk` / `Regional` / `Local`) and length-weighted flow tiering
///    for sea lanes (`SeaMajor` / `SeaMinor`) plus `River`;
/// 3. One-way city `size_index` and `Metropolis` / `RegionalCenter` / `Town` classification.
#[allow(clippy::too_many_arguments)]
pub(crate) fn classify_by_gravity(
    cities: &[RouteCitySeed],
    city_component: &[u32],
    is_natural_harbor: &[bool],
    is_pass_town: &[bool],
    land_network: &RouteNetwork,
    water_network: &WaterRouteNetwork,
    civ_attr: Option<CivilizationAttribution<'_>>,
) -> Result<ClassifiedHumanNetwork, GravityClassificationError> {
    let city_count = cities.len();
    let land_seg_count = land_network.segments.len();
    let water_seg_count = water_network.segments.len();

    // -----------------------------------------------------------------------
    // Build Land-plane anchor graph (used both for multimodal Brandes and
    // for land-only fixed-hub Trunk closure).
    // -----------------------------------------------------------------------
    let mut land_cell_to_anchor: HashMap<u32, usize> = HashMap::new();
    let mut land_anchor_city: Vec<Option<usize>> = Vec::new();
    let mut land_anchor_adj: Vec<Vec<(usize, usize, f64)>> = Vec::new();
    let mut land_seg_anchors: Vec<(usize, usize)> = Vec::with_capacity(land_seg_count);
    let mut city_land_anchor: Vec<Option<usize>> = vec![None; city_count];

    let get_or_add_land_anchor = |cell_raw: u32,
                                  city_opt: Option<SettlementId>,
                                  map: &mut HashMap<u32, usize>,
                                  anchor_city: &mut Vec<Option<usize>>,
                                  anchor_adj: &mut Vec<Vec<(usize, usize, f64)>>,
                                  city_anchor: &mut [Option<usize>]|
     -> usize {
        if let Some(&aid) = map.get(&cell_raw) {
            return aid;
        }
        let aid = anchor_city.len();
        map.insert(cell_raw, aid);
        let c_idx = city_opt.map(|s| s.raw() as usize);
        anchor_city.push(c_idx);
        anchor_adj.push(Vec::new());
        if let Some(ci) = c_idx {
            city_anchor[ci] = Some(aid);
        }
        aid
    };

    for (si, seg) in land_network.segments.iter().enumerate() {
        let u = get_or_add_land_anchor(
            seg.cells[0].raw(),
            seg.start_settlement,
            &mut land_cell_to_anchor,
            &mut land_anchor_city,
            &mut land_anchor_adj,
            &mut city_land_anchor,
        );
        let v = get_or_add_land_anchor(
            seg.cells[seg.cells.len() - 1].raw(),
            seg.end_settlement,
            &mut land_cell_to_anchor,
            &mut land_anchor_city,
            &mut land_anchor_adj,
            &mut city_land_anchor,
        );
        land_seg_anchors.push((u, v));
        land_anchor_adj[u].push((v, si, seg.travel_cost_km));
        land_anchor_adj[v].push((u, si, seg.travel_cost_km));
    }
    for list in &mut land_anchor_adj {
        list.sort_unstable_by_key(|&(_, si, _)| si);
    }

    // Ensure every settlement (including 1-city islands with 0 land roads) has a canonical
    // demand anchor on the multimodal graph so maritime shipping reaches isolated islands.
    let mut multi_anchor_city = land_anchor_city.clone();
    let mut multi_adj = land_anchor_adj.clone();
    let mut city_demand_anchor: Vec<usize> = Vec::with_capacity(city_count);
    for (ci, seed) in cities.iter().enumerate() {
        if let Some(aid) = city_land_anchor[ci] {
            city_demand_anchor.push(aid);
        } else {
            let aid = multi_anchor_city.len();
            multi_anchor_city.push(Some(ci));
            multi_adj.push(Vec::new());
            land_cell_to_anchor.insert(seed.cell.raw(), aid);
            city_demand_anchor.push(aid);
        }
    }

    // -----------------------------------------------------------------------
    // Append Water-plane anchors & edges + Port Transshipment edges
    // -----------------------------------------------------------------------
    let mut water_cell_to_anchor: HashMap<u32, usize> = HashMap::new();
    let mut city_water_anchor: Vec<Option<usize>> = vec![None; city_count];

    let get_or_add_water_anchor = |cell_raw: u32,
                                   city_opt: Option<SettlementId>,
                                   map: &mut HashMap<u32, usize>,
                                   multi_anchor_city: &mut Vec<Option<usize>>,
                                   multi_adj: &mut Vec<Vec<(usize, usize, f64)>>,
                                   city_water: &mut [Option<usize>]|
     -> usize {
        if let Some(&aid) = map.get(&cell_raw) {
            return aid;
        }
        let aid = multi_anchor_city.len();
        map.insert(cell_raw, aid);
        // Water-plane anchors do NOT hold demand ownership (demand lives on `city_demand_anchor`),
        // preventing double-counting city pairs while port transshipment connects the two planes.
        multi_anchor_city.push(None);
        multi_adj.push(Vec::new());
        if let Some(sid) = city_opt {
            city_water[sid.raw() as usize] = Some(aid);
        }
        aid
    };

    let mut edge_weights: Vec<f64> =
        Vec::with_capacity(land_seg_count + water_seg_count + city_count);
    for seg in &land_network.segments {
        edge_weights.push(seg.travel_cost_km);
    }
    for (wi, wseg) in water_network.segments.iter().enumerate() {
        let ei = land_seg_count + wi;
        let u = get_or_add_water_anchor(
            wseg.cells[0].raw(),
            wseg.start_settlement,
            &mut water_cell_to_anchor,
            &mut multi_anchor_city,
            &mut multi_adj,
            &mut city_water_anchor,
        );
        let v = get_or_add_water_anchor(
            wseg.cells[wseg.cells.len() - 1].raw(),
            wseg.end_settlement,
            &mut water_cell_to_anchor,
            &mut multi_anchor_city,
            &mut multi_adj,
            &mut city_water_anchor,
        );
        multi_adj[u].push((v, ei, wseg.travel_cost_km));
        multi_adj[v].push((u, ei, wseg.travel_cost_km));
        edge_weights.push(wseg.travel_cost_km);
    }

    // Add one port transshipment edge `(city_demand_anchor[ci] <-> city_water_anchor[ci])`
    // for every settlement that participates in the water network.
    let transfer_edge_start = land_seg_count + water_seg_count;
    let mut city_transfer_edge: Vec<Option<usize>> = vec![None; city_count];
    for ci in 0..city_count {
        if let Some(w_anchor) = city_water_anchor[ci] {
            let l_anchor = city_demand_anchor[ci];
            let ei = edge_weights.len();
            multi_adj[l_anchor].push((w_anchor, ei, PORT_TRANSFER_COST_KM));
            multi_adj[w_anchor].push((l_anchor, ei, PORT_TRANSFER_COST_KM));
            edge_weights.push(PORT_TRANSFER_COST_KM);
            city_transfer_edge[ci] = Some(ei);
        }
    }
    for list in &mut multi_adj {
        list.sort_unstable_by_key(|&(_, ei, _)| ei);
    }

    let total_anchors = multi_anchor_city.len();
    let total_edges = edge_weights.len();

    // Pack unified multimodal adjacency into a flat cache-friendly CSR layout.
    let mut adj_offsets: Vec<u32> = Vec::with_capacity(total_anchors + 1);
    let mut adj_to: Vec<u32> = Vec::with_capacity(total_edges * 2);
    let mut adj_edge: Vec<u32> = Vec::with_capacity(total_edges * 2);
    let mut adj_weight: Vec<f64> = Vec::with_capacity(total_edges * 2);
    adj_offsets.push(0);
    for list in &multi_adj {
        for &(v, ei, w) in list {
            adj_to.push(v as u32);
            adj_edge.push(ei as u32);
            adj_weight.push(w);
        }
        adj_offsets.push(adj_to.len() as u32);
    }

    // -----------------------------------------------------------------------
    // Step 1: Unified Multimodal Brandes (2001) reverse-dependency gravity flow
    //         (deterministic fixed-chunk Rayon parallelism over source cities)
    // -----------------------------------------------------------------------
    let mass: Vec<f64> = cities
        .iter()
        .map(|c| c.catchment_weight.max(0.0).powf(GRAVITY_ALPHA))
        .collect();

    let transfer_count = total_edges - transfer_edge_start;
    // Fixed deterministic chunking guarantees identical floating-point reduction order
    // across all thread counts while scaling Brandes across CPU cores.
    let chunk_size = if city_count >= 64 {
        city_count.div_ceil(16)
    } else {
        city_count.max(1)
    };
    let chunk_ranges: Vec<std::ops::Range<usize>> = (0..city_count)
        .step_by(chunk_size)
        .map(|start| start..(start + chunk_size).min(city_count))
        .collect();

    let chunk_results: Vec<(Vec<f64>, Vec<f64>, f64)> = chunk_ranges
        .into_par_iter()
        .map(|range| {
            let mut local_edge_flow = vec![0.0_f64; total_edges];
            let mut local_city_transit = vec![0.0_f64; city_count];
            let mut local_rhs_energy = 0.0_f64;

            let mut dist = vec![f64::INFINITY; total_anchors];
            let mut sigma = vec![0.0_f64; total_anchors];
            let mut preds: Vec<Vec<(usize, usize)>> = vec![Vec::new(); total_anchors];
            let mut order: Vec<usize> = Vec::with_capacity(total_anchors);
            let mut demand = vec![0.0_f64; total_anchors];
            let mut dep = vec![0.0_f64; total_anchors];
            let mut transfer_flow_this_src = vec![0.0_f64; transfer_count];
            let mut touched_transfers: Vec<usize> = Vec::with_capacity(64);
            let mut heap: BinaryHeap<DijkstraItem> = BinaryHeap::with_capacity(total_anchors);

            for s_city in range {
                let s_anchor = city_demand_anchor[s_city];
                if mass[s_city] <= 0.0 || adj_offsets[s_anchor] == adj_offsets[s_anchor + 1] {
                    continue;
                }

                order.clear();
                heap.clear();
                touched_transfers.clear();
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
                    let start_pos = adj_offsets[u] as usize;
                    let end_pos = adj_offsets[u + 1] as usize;
                    for pos in start_pos..end_pos {
                        let v = adj_to[pos] as usize;
                        let ei = adj_edge[pos] as usize;
                        let nd = d + adj_weight[pos];
                        let eps = 1e-11 * nd.max(1.0);
                        if nd + eps < dist[v] {
                            dist[v] = nd;
                            sigma[v] = sigma[u];
                            preds[v].clear();
                            preds[v].push((u, ei));
                            heap.push(DijkstraItem { cost: nd, node: v });
                        } else if (nd - dist[v]).abs() <= eps && dist[v].is_finite() {
                            sigma[v] += sigma[u];
                            preds[v].push((u, ei));
                        }
                    }
                }

                // Accumulate ALL multimodal reachable unordered pairs (s_city < j_city).
                for &a in &order {
                    if let Some(j_city) = multi_anchor_city[a] {
                        if j_city > s_city {
                            let c_sj = dist[a];
                            if c_sj.is_finite() && mass[j_city] > 0.0 {
                                let f_sj = (mass[s_city] * mass[j_city])
                                    / (c_sj + GRAVITY_SOFTENING_KM).powf(GRAVITY_BETA);
                                demand[a] = f_sj;
                                dep[a] = f_sj;
                                local_rhs_energy += f_sj * c_sj;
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
                    let sig_v = sigma[v];
                    if sig_v > 0.0 {
                        for &(u, ei) in &preds[v] {
                            let share = dep_v * (sigma[u] / sig_v);
                            local_edge_flow[ei] += share;
                            if ei >= transfer_edge_start {
                                let slot = ei - transfer_edge_start;
                                if transfer_flow_this_src[slot] == 0.0 {
                                    touched_transfers.push(slot);
                                }
                                transfer_flow_this_src[slot] += share;
                            }
                            dep[u] += share;
                        }
                    }
                }

                // Exact inclusion-exclusion city transit centrality across `{v_land, v_water}`.
                for v_city in 0..city_count {
                    if v_city == s_city {
                        continue;
                    }
                    let l_a = city_demand_anchor[v_city];
                    let land_non_self = (dep[l_a] - demand[l_a]).max(0.0);
                    let water_dep = city_water_anchor[v_city].map_or(0.0, |wa| dep[wa]);
                    if land_non_self == 0.0 && water_dep == 0.0 {
                        continue;
                    }
                    let t_flow = city_transfer_edge[v_city]
                        .map_or(0.0, |ei| transfer_flow_this_src[ei - transfer_edge_start]);
                    let transit = (land_non_self + water_dep - t_flow).max(0.0);
                    local_city_transit[v_city] += transit;
                }

                // Clean only touched anchors and touched transfer slots.
                for &a in &order {
                    dist[a] = f64::INFINITY;
                    sigma[a] = 0.0;
                    preds[a].clear();
                    demand[a] = 0.0;
                    dep[a] = 0.0;
                }
                for &slot in &touched_transfers {
                    transfer_flow_this_src[slot] = 0.0;
                }
            }

            (local_edge_flow, local_city_transit, local_rhs_energy)
        })
        .collect();

    let mut edge_flow = vec![0.0_f64; total_edges];
    let mut city_transit = vec![0.0_f64; city_count];
    let mut rhs_energy = 0.0_f64;
    for (local_ef, local_ct, local_rhs) in chunk_results {
        for (dst, src) in edge_flow.iter_mut().zip(local_ef) {
            *dst += src;
        }
        for (dst, src) in city_transit.iter_mut().zip(local_ct) {
            *dst += src;
        }
        rhs_energy += local_rhs;
    }

    // Verify exact multimodal Brandes gravity energy conservation identity (M3a spec §3.3).
    let lhs_energy: f64 = edge_flow
        .iter()
        .zip(&edge_weights)
        .map(|(&f, &w)| f * w)
        .sum();
    let residual = (lhs_energy - rhs_energy).abs();
    let tolerance = GRAVITY_CONSERVATION_REL_TOL * rhs_energy.max(1.0);
    if residual > tolerance {
        return Err(GravityClassificationError::ConservationViolation {
            residual,
            tolerance,
        });
    }

    let land_seg_flow = &edge_flow[0..land_seg_count];
    let water_seg_flow = &edge_flow[land_seg_count..(land_seg_count + water_seg_count)];

    // -----------------------------------------------------------------------
    // Step 2: Land 3-tier closure + Water (`SeaMajor` / `SeaMinor` / `River`) tiering
    // -----------------------------------------------------------------------
    let land_seg_tiers = classify_route_tiers(
        cities,
        city_component,
        &city_land_anchor,
        &land_anchor_city,
        &land_anchor_adj,
        &land_seg_anchors,
        land_network,
        land_seg_flow,
    );
    let water_seg_tiers = classify_water_tiers(water_network, water_seg_flow);

    // -----------------------------------------------------------------------
    // Step 3: One-way city relative size_index and 3-tier settlement classification
    // -----------------------------------------------------------------------
    let mut conn_total = vec![0u16; city_count];
    let mut conn_water = vec![0u16; city_count];
    let mut conn_weight = vec![SIZE_BASE_CONNECTIVITY; city_count];

    for (si, seg) in land_network.segments.iter().enumerate() {
        let w = match land_seg_tiers[si] {
            RouteTier::Trunk => SIZE_TRUNK_CONNECTIVITY_WEIGHT,
            RouteTier::Regional => SIZE_REGIONAL_CONNECTIVITY_WEIGHT,
            RouteTier::Local => SIZE_LOCAL_CONNECTIVITY_WEIGHT,
            _ => 0.0,
        };
        for sid in [seg.start_settlement, seg.end_settlement]
            .into_iter()
            .flatten()
        {
            let ci = sid.raw() as usize;
            conn_total[ci] = conn_total[ci].saturating_add(1);
            conn_weight[ci] += w;
        }
    }
    for (wi, wseg) in water_network.segments.iter().enumerate() {
        let w = match water_seg_tiers[wi] {
            RouteTier::SeaMajor => SIZE_SEA_MAJOR_CONNECTIVITY_WEIGHT,
            RouteTier::SeaMinor => SIZE_SEA_MINOR_CONNECTIVITY_WEIGHT,
            RouteTier::River => SIZE_RIVER_CONNECTIVITY_WEIGHT,
            _ => 0.0,
        };
        for sid in [wseg.start_settlement, wseg.end_settlement]
            .into_iter()
            .flatten()
        {
            let ci = sid.raw() as usize;
            conn_total[ci] = conn_total[ci].saturating_add(1);
            conn_water[ci] = conn_water[ci].saturating_add(1);
            conn_weight[ci] += w;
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
        let transit_mult = match t95 {
            Some(t95_val) if t95_val > 0.0 => {
                1.0 + SIZE_TRANSIT_WEIGHT * (1.0 + city_transit[i]).ln() / (1.0 + t95_val).ln()
            }
            _ => 1.0,
        };
        size_indices[i] = w_term * conn_weight[i] * transit_mult;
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
            water_connectivity: conn_water[i],
            traffic_centrality: city_transit[i] as f32,
            port_kind: water_network
                .port_kinds
                .get(i)
                .copied()
                .unwrap_or(PortKind::None),
            is_major_hub: cities[i].is_major,
            is_capital: civ_attr.is_some_and(|a| a.is_capital.get(i).copied().unwrap_or(false)),
            culture_id: civ_attr.and_then(|a| a.culture_id.get(i).copied().flatten()),
            polity_id: civ_attr.and_then(|a| a.polity_id.get(i).copied().flatten()),
            is_natural_harbor: is_natural_harbor[i],
            is_pass_town: is_pass_town[i],
        })
        .collect();

    let segment_crosses_border = |seg_cells: &[crate::world::CellId], is_sea: bool| -> bool {
        let Some(attr) = civ_attr else {
            return false;
        };
        let cp = attr.cell_polity;
        if cp.is_empty() || seg_cells.len() < 2 {
            return false;
        }
        if is_sea {
            let p_start = cp.get(seg_cells[0].raw() as usize).copied().flatten();
            let p_end = cp
                .get(seg_cells[seg_cells.len() - 1].raw() as usize)
                .copied()
                .flatten();
            return p_start != p_end && (p_start.is_some() || p_end.is_some());
        }
        seg_cells.windows(2).any(|pair| {
            let pu = cp.get(pair[0].raw() as usize).copied().flatten();
            let pv = cp.get(pair[1].raw() as usize).copied().flatten();
            pu != pv && (pu.is_some() || pv.is_some())
        })
    };

    let mut routes = Vec::with_capacity(land_seg_count + water_seg_count);
    for (si, seg) in land_network.segments.iter().enumerate() {
        let crosses_border = segment_crosses_border(&seg.cells, false);
        routes.push(RouteSegment {
            id: RouteSegmentId::new(si as u32),
            tier: land_seg_tiers[si],
            cells: seg.cells.clone(),
            edges: seg.edges.clone(),
            start_settlement: seg.start_settlement,
            end_settlement: seg.end_settlement,
            length_km: seg.length_km as f32,
            travel_cost_km: seg.travel_cost_km as f32,
            gravity_flow: land_seg_flow[si] as f32,
            crosses_border,
        });
    }
    for (wi, wseg) in water_network.segments.iter().enumerate() {
        let crosses_border =
            segment_crosses_border(&wseg.cells, matches!(wseg.kind, RawWaterKind::Sea));
        routes.push(RouteSegment {
            id: RouteSegmentId::new((land_seg_count + wi) as u32),
            tier: water_seg_tiers[wi],
            cells: wseg.cells.clone(),
            edges: wseg.edges.clone(),
            start_settlement: wseg.start_settlement,
            end_settlement: wseg.end_settlement,
            length_km: wseg.length_km as f32,
            travel_cost_km: wseg.travel_cost_km as f32,
            gravity_flow: water_seg_flow[wi] as f32,
            crosses_border,
        });
    }

    Ok(ClassifiedHumanNetwork {
        settlements,
        routes,
    })
}

/// Classifies M3a water segments into `SeaMajor`, `SeaMinor`, and `River` using
/// length-weighted multimodal gravity flow share (`SEA_MAJOR_FLOW_LENGTH_SHARE`).
fn classify_water_tiers(
    water_network: &WaterRouteNetwork,
    water_seg_flow: &[f64],
) -> Vec<RouteTier> {
    let mut tiers: Vec<RouteTier> = water_network
        .segments
        .iter()
        .map(|seg| match seg.kind {
            RawWaterKind::Sea => RouteTier::SeaMinor,
            RawWaterKind::River => RouteTier::River,
        })
        .collect();

    let mut sea_indices: Vec<usize> = water_network
        .segments
        .iter()
        .enumerate()
        .filter_map(|(i, s)| (s.kind == RawWaterKind::Sea).then_some(i))
        .collect();
    if sea_indices.is_empty() {
        return tiers;
    }
    sea_indices.sort_by(|&a, &b| {
        water_seg_flow[b]
            .total_cmp(&water_seg_flow[a])
            .then_with(|| a.cmp(&b))
    });
    let total_sea_len: f64 = sea_indices
        .iter()
        .map(|&i| water_network.segments[i].length_km)
        .sum();
    if total_sea_len <= 0.0 {
        return tiers;
    }
    let mut acc = 0.0;
    for &i in &sea_indices {
        if water_seg_flow[i] <= 0.0 {
            break;
        }
        tiers[i] = RouteTier::SeaMajor;
        acc += water_network.segments[i].length_km;
        if acc >= SEA_MAJOR_FLOW_LENGTH_SHARE * total_sea_len {
            break;
        }
    }
    tiers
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

    fn empty_water(city_count: usize) -> WaterRouteNetwork {
        WaterRouteNetwork {
            segments: Vec::new(),
            port_kinds: vec![PortKind::None; city_count],
        }
    }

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
        let water = empty_water(cities.len());
        let classified = classify_by_gravity(
            &cities,
            &[0, 0],
            &[false, false],
            &[false, false],
            &net,
            &water,
            None,
        )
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
        let water = empty_water(cities.len());
        let classified = classify_by_gravity(
            &cities,
            &[0, 0, 1, 1],
            &[false; 4],
            &[false; 4],
            &net,
            &water,
            None,
        )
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
        let water = empty_water(cities.len());
        let classified = classify_by_gravity(
            &cities,
            &[0; 10],
            &[false; 10],
            &[false; 10],
            &net,
            &water,
            None,
        )
        .expect("closure succeeds");

        // All edges on the backbone 0-1-2-3-4-5 must be Trunk.
        for route in &classified.routes[..5] {
            assert_eq!(route.tier, RouteTier::Trunk);
        }
        // All hanging non-hub spur edges 2-6-7-8-9 must be peeled off Trunk!
        for route in &classified.routes[5..9] {
            assert_ne!(route.tier, RouteTier::Trunk);
        }
        // Hubs must be >= RegionalCenter, and at least one Metropolis exists.
        assert!(classified
            .settlements
            .iter()
            .any(|s| s.tier == SettlementTier::Metropolis));
        assert!(classified.settlements[0].tier != SettlementTier::Town);
        assert!(classified.settlements[5].tier != SettlementTier::Town);
    }

    #[test]
    fn multimodal_land_sea_network_conserves_energy_and_credits_port_transshipment_once() {
        use crate::world::human::RawWaterSegment;

        // Island A: Inland city 0 --(land)--> Port 1.
        // Sea lane: Port 1 --(sea)--> Island B Port 2.
        // Only Port 1 is an intermediate transshipment hub; City 0 and Port 2 are endpoints (0 transit).
        let cities = vec![
            RouteCitySeed {
                cell: CellId::from_raw(0),
                catchment_weight: 2000.0,
                is_major: false,
            },
            RouteCitySeed {
                cell: CellId::from_raw(1),
                catchment_weight: 1500.0,
                is_major: false,
            },
            RouteCitySeed {
                cell: CellId::from_raw(2),
                catchment_weight: 2500.0,
                is_major: false,
            },
        ];
        let land_net = RouteNetwork {
            built_edges: vec![true],
            segments: vec![RawRouteSegment {
                id: RouteSegmentId::new(0),
                cells: vec![CellId::from_raw(0), CellId::from_raw(1)],
                edges: vec![EdgeId::from_raw(0)],
                start_settlement: Some(SettlementId::new(0)),
                end_settlement: Some(SettlementId::new(1)),
                length_km: 150.0,
                travel_cost_km: 160.0,
            }],
            parallel_dropped: 0,
        };
        let water_net = WaterRouteNetwork {
            segments: vec![RawWaterSegment {
                kind: RawWaterKind::Sea,
                cells: vec![
                    CellId::from_raw(1),
                    CellId::from_raw(10),
                    CellId::from_raw(2),
                ],
                edges: vec![EdgeId::from_raw(10), EdgeId::from_raw(11)],
                start_settlement: Some(SettlementId::new(1)),
                end_settlement: Some(SettlementId::new(2)),
                length_km: 600.0,
                travel_cost_km: 150.0,
            }],
            port_kinds: vec![PortKind::None, PortKind::Sea, PortKind::Sea],
        };
        let classified = classify_by_gravity(
            &cities,
            &[0, 0, 1],
            &[false, true, true],
            &[false; 3],
            &land_net,
            &water_net,
            None,
        )
        .expect("multimodal gravity must strictly satisfy energy conservation");

        // Exact expected gravity flow between City 0 and Port 2 across Port 1:
        // C_02 = 160 (land) + 250 (load at 1) + 150 (sea) + 250 (unload at 2) = 810 km eq.
        let m0 = 2000.0_f64.powf(GRAVITY_ALPHA);
        let m2 = 2500.0_f64.powf(GRAVITY_ALPHA);
        let expected_f02 = (m0 * m2) / (810.0 + GRAVITY_SOFTENING_KM).powf(GRAVITY_BETA);

        assert_eq!(classified.settlements[0].traffic_centrality, 0.0);
        assert_eq!(classified.settlements[2].traffic_centrality, 0.0);
        // Port 1 must be credited EXACTLY `expected_f02` (never double-counted across land+water planes!).
        let port1_transit = f64::from(classified.settlements[1].traffic_centrality);
        assert!(
            (port1_transit - expected_f02).abs() <= 1e-4 * expected_f02,
            "port 1 transit {port1_transit} must equal exact cross-sea flow {expected_f02}"
        );
        assert_eq!(classified.settlements[1].port_kind, PortKind::Sea);
        assert_eq!(classified.settlements[1].water_connectivity, 1);
        assert_eq!(classified.settlements[1].connectivity, 2);
        assert_eq!(classified.routes[1].tier, RouteTier::SeaMajor);
        assert!(classified.routes[1].gravity_flow > 0.0);
    }
}
