//! M5b physical-feature extraction on truth layer T: major river main stems, mountain
//! ranges, and ocean basins (M5 spec §7).

use crate::world::human::constants::{
    NAMED_FEATURE_MIN_CELLS, OCEAN_MIN_AREA_KM2, RANGE_MIN_ELEVATION_M, SEA_PERSISTENCE_RATIO,
};
use crate::world::human::WaterBodyKind;
use crate::world::natural::{AtlasTerrainSnapshot, LandOceanKind};
use crate::world::spatial::boundary_distance_m;
use crate::world::CellId;

/// One major river main stem ordered from source to its last channel cell.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct RiverStem {
    pub cells: Vec<CellId>,
    pub mouth_discharge_m3_s: f64,
    pub length_km: f64,
}

/// Traces the main stem of every river system whose mouth discharge reaches `min_mouth_q`
/// and whose stem spans at least `NAMED_FEATURE_MIN_CELLS` cells:
/// from the mouth reach upstream, always following the inflowing reach with the largest
/// drainage area (Hack 1957 main stream; HydroSHEDS `MAIN_RIV` convention).
pub(super) fn extract_main_stems(atlas: &AtlasTerrainSnapshot, min_mouth_q: f64) -> Vec<RiverStem> {
    let rivers = atlas.rivers();
    let n = atlas.surface().cells().len();
    let radius_km = planet_radius_km(atlas);
    let mut has_outflow = vec![false; n];
    let mut inflows: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (i, reach) in rivers.iter().enumerate() {
        let (from, to) = (reach.from_cell as usize, reach.to_cell as usize);
        if from < n && to < n {
            has_outflow[from] = true;
            inflows[to].push(i);
        }
    }
    let mut stems = Vec::new();
    for reach in rivers {
        let to = reach.to_cell as usize;
        if to >= n || has_outflow[to] || reach.mean_discharge_m3_s < min_mouth_q {
            continue;
        }
        // The receiving sea/lake cell is shared by every river entering it, so a stem ends at
        // its last channel cell; the mouth reach still counts toward length.
        let mut cells = vec![CellId::from_raw(reach.from_cell)];
        let mut length_rad = endpoint_angle(reach.endpoints);
        let mut current = reach.from_cell as usize;
        while let Some(&up) = inflows[current].iter().max_by(|&&a, &&b| {
            rivers[a]
                .drainage_area_km2
                .total_cmp(&rivers[b].drainage_area_km2)
                .then_with(|| rivers[b].from_cell.cmp(&rivers[a].from_cell))
        }) {
            let upstream = &rivers[up];
            length_rad += endpoint_angle(upstream.endpoints);
            current = upstream.from_cell as usize;
            cells.push(CellId::from_raw(upstream.from_cell));
        }
        // Shorter stems are unresolved on truth layer T (same floor as ranges and seas).
        if cells.len() < NAMED_FEATURE_MIN_CELLS {
            continue;
        }
        cells.reverse();
        stems.push(RiverStem {
            cells,
            mouth_discharge_m3_s: reach.mean_discharge_m3_s,
            length_km: length_rad * radius_km,
        });
    }
    stems
}

/// One mountain range: a connected component of cells at or above `RANGE_MIN_ELEVATION_M`.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct RangeFeature {
    pub cells: Vec<CellId>,
    pub area_km2: f64,
    pub max_elevation_m: f32,
}

/// Extracts mountain ranges (Kapos et al. 2000 classes 1–3 on truth layer T) spanning at
/// least `NAMED_FEATURE_MIN_CELLS` cells, largest first.
pub(super) fn extract_ranges(atlas: &AtlasTerrainSnapshot) -> Vec<RangeFeature> {
    let land_ocean = atlas.fields().land_ocean();
    let exposed = atlas.fields().exposed_elevation_m();
    let mask: Vec<bool> = (0..exposed.len())
        .map(|i| {
            land_ocean.get(i) != Some(LandOceanKind::Ocean) && exposed[i] >= RANGE_MIN_ELEVATION_M
        })
        .collect();
    let (label, count) = connected_components(atlas, &mask);
    let cells = atlas.surface().cells();
    let mut ranges: Vec<RangeFeature> = (0..count)
        .map(|_| RangeFeature {
            cells: Vec::new(),
            area_km2: 0.0,
            max_elevation_m: f32::NEG_INFINITY,
        })
        .collect();
    for (i, l) in label.iter().enumerate() {
        let Some(l) = l else { continue };
        let range = &mut ranges[*l as usize];
        range.cells.push(CellId::from_raw(i as u32));
        range.area_km2 += cells[i].area.get() / 1.0e6;
        range.max_elevation_m = range.max_elevation_m.max(exposed[i]);
    }
    ranges.retain(|r| r.cells.len() >= NAMED_FEATURE_MIN_CELLS);
    ranges.sort_by(|a, b| {
        b.area_km2
            .total_cmp(&a.area_km2)
            .then_with(|| a.cells[0].cmp(&b.cells[0]))
    });
    ranges
}

/// One sea or ocean basin.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct WaterBodyFeature {
    pub cells: Vec<CellId>,
    pub area_km2: f64,
    pub pole_cell: CellId,
    pub kind: WaterBodyKind,
}

/// Extracts seas and oceans from the persistence-merged ocean watershed, keeping basins of at
/// least `NAMED_FEATURE_MIN_CELLS` cells, largest first; oceans are basins of at least
/// `OCEAN_MIN_AREA_KM2`.
pub(super) fn extract_water_bodies(atlas: &AtlasTerrainSnapshot) -> Vec<WaterBodyFeature> {
    let (cell_basin, peaks) = segment_ocean_basins(atlas, SEA_PERSISTENCE_RATIO);
    let cells = atlas.surface().cells();
    let mut bodies: Vec<WaterBodyFeature> = peaks
        .iter()
        .map(|&pole_cell| WaterBodyFeature {
            cells: Vec::new(),
            area_km2: 0.0,
            pole_cell,
            kind: WaterBodyKind::Sea,
        })
        .collect();
    for (i, b) in cell_basin.iter().enumerate() {
        let Some(b) = b else { continue };
        let body = &mut bodies[*b as usize];
        body.cells.push(CellId::from_raw(i as u32));
        body.area_km2 += cells[i].area.get() / 1.0e6;
    }
    bodies.retain(|b| b.cells.len() >= NAMED_FEATURE_MIN_CELLS);
    for body in &mut bodies {
        if body.area_km2 >= OCEAN_MIN_AREA_KM2 {
            body.kind = WaterBodyKind::Ocean;
        }
    }
    bodies.sort_by(|a, b| {
        b.area_km2
            .total_cmp(&a.area_km2)
            .then_with(|| a.pole_cell.cmp(&b.pole_cell))
    });
    bodies
}

/// Labels connected components of `mask` over cell adjacency; returns `(cell_component,
/// component_count)`.
fn connected_components(atlas: &AtlasTerrainSnapshot, mask: &[bool]) -> (Vec<Option<u32>>, usize) {
    let surface = atlas.surface();
    let edges = surface.edges();
    let mut label = vec![None; mask.len()];
    let mut count = 0_u32;
    let mut stack = Vec::new();
    for seed in 0..mask.len() {
        if !mask[seed] || label[seed].is_some() {
            continue;
        }
        label[seed] = Some(count);
        stack.push(seed);
        while let Some(u) = stack.pop() {
            for &e in &surface.cells()[u].boundary_edges {
                let edge = &edges[e.raw() as usize];
                let v = edge.cells[usize::from(edge.cells[0].raw() as usize == u)].raw() as usize;
                if mask[v] && label[v].is_none() {
                    label[v] = Some(count);
                    stack.push(v);
                }
            }
        }
        count += 1;
    }
    (label, count as usize)
}

/// Segments ocean cells into basins by a watershed of the distance-to-coast field (Vincent &
/// Soille 1991) with persistence merging (Edelsbrunner, Letscher & Zomorodian 2002): two
/// basins meeting at a saddle of distance `s` merge when `s >= persistence_ratio * p_low`,
/// where `p_low` is the lower basin peak; narrower straits keep marginal seas separate.
///
/// # Returns
///
/// `(cell_basin, basin_peak_cell)`; basin ids are dense in order of decreasing peak distance.
fn segment_ocean_basins(
    atlas: &AtlasTerrainSnapshot,
    persistence_ratio: f64,
) -> (Vec<Option<u32>>, Vec<CellId>) {
    let surface = atlas.surface();
    let edges = surface.edges();
    let land_ocean = atlas.fields().land_ocean();
    let n = surface.cells().len();
    let ocean: Vec<Option<u32>> = (0..n)
        .map(|i| (land_ocean.get(i) == Some(LandOceanKind::Ocean)).then_some(0))
        .collect();
    let dist = boundary_distance_m(surface, &ocean);
    // A water body without any coast (impossible on a world with land) keeps distance 0.
    let depth = |i: usize| if dist[i].is_finite() { dist[i] } else { 0.0 };
    let mut order: Vec<usize> = (0..n).filter(|&i| ocean[i].is_some()).collect();
    order.sort_by(|&a, &b| depth(b).total_cmp(&depth(a)).then_with(|| a.cmp(&b)));

    // Union-find over provisional basins, each with its peak cell.
    let mut parent: Vec<usize> = Vec::new();
    let mut peak: Vec<usize> = Vec::new();
    fn find(parent: &mut [usize], mut x: usize) -> usize {
        while parent[x] != x {
            parent[x] = parent[parent[x]];
            x = parent[x];
        }
        x
    }
    let mut basin_of: Vec<Option<usize>> = vec![None; n];
    let mut roots = Vec::new();
    for &cell in &order {
        roots.clear();
        for &e in &surface.cells()[cell].boundary_edges {
            let edge = &edges[e.raw() as usize];
            let v = edge.cells[usize::from(edge.cells[0].raw() as usize == cell)].raw() as usize;
            if let Some(b) = basin_of[v] {
                let root = find(&mut parent, b);
                if !roots.contains(&root) {
                    roots.push(root);
                }
            }
        }
        if roots.is_empty() {
            parent.push(parent.len());
            peak.push(cell);
            basin_of[cell] = Some(parent.len() - 1);
            continue;
        }
        // Highest peak first; this cell joins it.
        roots.sort_by(|&a, &b| {
            depth(peak[b])
                .total_cmp(&depth(peak[a]))
                .then_with(|| a.cmp(&b))
        });
        let winner = roots[0];
        basin_of[cell] = Some(winner);
        let saddle = depth(cell);
        for &other in &roots[1..] {
            let root = find(&mut parent, other);
            let top = find(&mut parent, winner);
            if root != top && saddle >= persistence_ratio * depth(peak[root]) {
                parent[root] = top;
            }
        }
    }
    let mut dense: Vec<Option<u32>> = vec![None; parent.len()];
    let mut peaks = Vec::new();
    let mut cell_basin = vec![None; n];
    for &cell in &order {
        let Some(b) = basin_of[cell] else { continue };
        let root = find(&mut parent, b);
        let id = *dense[root].get_or_insert_with(|| {
            peaks.push(CellId::from_raw(peak[root] as u32));
            (peaks.len() - 1) as u32
        });
        cell_basin[cell] = Some(id);
    }
    (cell_basin, peaks)
}

fn planet_radius_km(atlas: &AtlasTerrainSnapshot) -> f64 {
    (atlas.surface().total_cell_area().get() / (4.0 * std::f64::consts::PI)).sqrt() / 1_000.0
}

fn endpoint_angle(endpoints: [[f64; 3]; 2]) -> f64 {
    let [a, b] = endpoints;
    (a[0] * b[0] + a[1] * b[1] + a[2] * b[2])
        .clamp(-1.0, 1.0)
        .acos()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "Release probe measuring M5b feature counts on canonical seeds"]
    fn m5b_feature_distribution_probe() {
        use crate::engine::BuildCancellation;
        use crate::generators::natural::{AtlasTerrainGenerator, AtlasTerrainRequest};
        use crate::world::human::MAJOR_RIVER_DISCHARGE_M3_S;
        use crate::world::natural::NaturalQualityProfile;

        for seed in [42u32, 27_276_201u32] {
            let mut req = AtlasTerrainRequest::default();
            req.author.seed = seed;
            req.quality = NaturalQualityProfile::Standard;
            let atlas =
                AtlasTerrainGenerator::generate(&req, &BuildCancellation::new()).expect("atlas");
            let atlas = atlas.snapshot();
            let t = std::time::Instant::now();
            let stems = extract_main_stems(atlas, MAJOR_RIVER_DISCHARGE_M3_S);
            let ranges = extract_ranges(atlas);
            let bodies = extract_water_bodies(atlas);
            let ms = t.elapsed().as_secs_f64() * 1000.0;
            let oceans = bodies
                .iter()
                .filter(|b| b.kind == WaterBodyKind::Ocean)
                .count();
            println!(
                "M5b seed={seed} extract_ms={ms:.1} rivers={} ranges={} (top km2 {:?}) water_bodies={} oceans={oceans}",
                stems.len(),
                ranges.len(),
                ranges.iter().take(5).map(|r| r.area_km2.round()).collect::<Vec<_>>(),
                bodies.len(),
            );
        }
    }
}
