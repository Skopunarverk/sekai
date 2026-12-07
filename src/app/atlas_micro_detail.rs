//! Unresolved terrain texture on the display bed of the sealed Atlas snapshot.

use civ_atlas_terrain::LocatedSurfaceSample;
use noise::{NoiseFn, Perlin};
use rustc_hash::FxHashMap;

use crate::view::AtlasDisplayVertex;
use crate::world::natural::{AtlasTerrainSnapshot, LandOceanKind};
use crate::world::spatial::dot;

const LAMBDA_START_M: f64 = 14_000.0;
const LAMBDA_LAKE_START_M: f64 = 20_000.0;
const DEEP_OCEAN_M: f64 = -500.0;
const BLOCKED_LAKE_EDGE_WIDTH: f64 = 0.30;

pub(super) struct AtlasMicroDetail {
    relief: Vec<f64>,
    noise: Perlin,
    radius_m: f64,
    face_lake_blocked_edges: Vec<u8>,
    lake_edge_overrides: FxHashMap<(usize, usize), u8>,
}

impl AtlasMicroDetail {
    pub(super) fn new(snapshot: &AtlasTerrainSnapshot, spacing_m: f64) -> Self {
        let terrain = snapshot.fine_terrain().coarse_terrain();
        let beds = terrain.bed_elevation_m();
        let neighbors = terrain.site_neighbors();
        let relief = terrain
            .site_neighbor_offsets()
            .windows(2)
            .zip(beds)
            .map(|(span, &bed)| {
                let (lo, hi) = neighbors[span[0]..span[1]]
                    .iter()
                    .fold((bed, bed), |(lo, hi), &n| {
                        (lo.min(beds[n]), hi.max(beds[n]))
                    });
                f64::from(hi - lo) / spacing_m * terrain.params().rugged
            })
            .collect();
        let (face_lake_blocked_edges, lake_edge_overrides) = lake_edge_masks(snapshot);
        Self {
            relief,
            noise: Perlin::new(terrain.params().seed),
            radius_m: snapshot.surface().radius().get(),
            face_lake_blocked_edges,
            lake_edge_overrides,
        }
    }

    /// Chart-independent mesoscale moisture multiplier with a zero-centered log perturbation.
    pub(super) fn moisture_scale(&self, direction: [f64; 3], leaf_edge_m: f64) -> f32 {
        let nyquist_m = 2.0 * leaf_edge_m;
        let mut wavelength_m = 60_000.0;
        let mut gain = 1.0;
        let mut noise = 0.0;
        let phase = [17.0, 37.0, 71.0];
        for _ in 0..3 {
            if wavelength_m <= nyquist_m {
                break;
            }
            let frequency = self.radius_m / wavelength_m;
            let point: [f64; 3] = std::array::from_fn(|i| direction[i] * frequency + phase[i]);
            noise += gain * smoothstep(wavelength_m / nyquist_m - 1.0) * self.noise.get(point);
            wavelength_m *= 0.5;
            gain *= 0.5;
        }
        (0.18 * noise).exp() as f32
    }

    /// The flat lake plane and its display coverage at a source-chart point.
    pub(super) fn lake_mask(
        &self,
        snapshot: &AtlasTerrainSnapshot,
        direction: [f64; 3],
        (located, sites): (&LocatedSurfaceSample, [usize; 3]),
        leaf_edge_m: f64,
        (ocean, connected_lake): (bool, Option<usize>),
    ) -> (f32, f32) {
        let surface_m = |id: usize| snapshot.lakes()[id].surface_elevation_m();
        let connected = connected_lake.map_or((0.0, 0.0), |id| (1.0, surface_m(id) as f32));
        if ocean || snapshot.lakes().is_empty() {
            return connected;
        }
        let site_lakes = sites.map(|site| snapshot.cell_lake_id(site));
        let Some(lake) = connected_lake.or_else(|| {
            site_lakes
                .into_iter()
                .zip(located.weights)
                .filter_map(|(id, weight)| Some((id?, weight)))
                .max_by(|a, b| a.1.total_cmp(&b.1))
                .map(|(id, _)| id)
        }) else {
            return connected;
        };
        let face = located.source_face;
        if connected_lake.is_none() && !snapshot.lake_map_face_contains(face, lake) {
            return connected;
        }
        let level = surface_m(lake);
        let mut w_lake = 0.0;
        let mut w_downstream = 0.0;
        let mut separates_lakes = false;
        if site_lakes.contains(&Some(lake)) {
            let coarse_beds = snapshot.fine_terrain().coarse_terrain().bed_elevation_m();
            let land_ocean = snapshot.fields().land_ocean();
            for ((site, site_lake), weight) in
                sites.into_iter().zip(site_lakes).zip(located.weights)
            {
                if site_lake == Some(lake) {
                    w_lake += weight;
                    continue;
                }
                let other_lake = site_lake.is_some();
                separates_lakes |= other_lake;
                if other_lake
                    || land_ocean.get(site) == Some(LandOceanKind::Ocean)
                    || f64::from(coarse_beds[site]) < level
                {
                    w_downstream += weight;
                }
            }
        }
        let blocked = self
            .lake_edge_overrides
            .get(&(face, lake))
            .copied()
            .unwrap_or(self.face_lake_blocked_edges[face]);
        let near_blocked_edge = |corner: usize| {
            blocked & (1 << corner) != 0 && located.weights[corner] < BLOCKED_LAKE_EDGE_WIDTH
        };
        if w_downstream <= 0.0 && !(0..3).any(near_blocked_edge) {
            return connected;
        }
        let noise = self.shoreline_noise(direction, 2.0 * leaf_edge_m);
        let mut mask = if w_downstream > 0.0 {
            spillway_mask([w_lake, w_downstream], noise, separates_lakes)
        } else {
            connected.0
        };
        for corner in (0..3).filter(|&corner| near_blocked_edge(corner)) {
            mask = mask.min(blocked_edge_mask(located.weights[corner], noise));
        }
        (mask, if mask > 0.0 { level as f32 } else { 0.0 })
    }

    fn shoreline_noise(&self, direction: [f64; 3], nyquist_m: f64) -> f64 {
        let mut wavelength = LAMBDA_LAKE_START_M;
        let mut gain = 0.5;
        let mut noise = 0.0;
        while wavelength > nyquist_m {
            let frequency = self.radius_m / wavelength;
            noise += gain
                * smoothstep(wavelength / nyquist_m - 1.0)
                * self
                    .noise
                    .get(direction.map(|component| component * frequency));
            wavelength *= 0.5;
            gain *= 0.5;
        }
        noise
    }

    pub(super) fn display_bed_elevation_m(
        &self,
        snapshot: &AtlasTerrainSnapshot,
        direction: [f64; 3],
        (located, sites): (&LocatedSurfaceSample, [usize; 3]),
        leaf_edge_m: f64,
        (marine, lake): (bool, Option<f64>),
    ) -> f64 {
        let macro_bed = located.bed_elevation_m;
        let ocean = marine && macro_bed < 0.0;
        let nyquist_m = 2.0 * leaf_edge_m;
        if nyquist_m >= LAMBDA_LAKE_START_M
            || (nyquist_m >= LAMBDA_START_M && (ocean || snapshot.lakes().is_empty()))
        {
            return macro_bed;
        }
        let relief = dot(sites.map(|site| self.relief[site]), located.weights);
        // Adjacent dry-side points share the shore texture where the source chart
        // touches a lake site. Only the connected candidate can supply water.
        let mut nearest = lake.map(|level| (level, 1.0));
        let mut node_weight: f64 = 0.0;
        for (site, weight) in sites.into_iter().zip(located.weights) {
            if let Some(id) = snapshot.cell_lake_id(site) {
                let level = snapshot.lakes()[id].surface_elevation_m();
                if lake.is_none() && nearest.is_none_or(|(_, best)| weight > best) {
                    nearest = Some((level, weight));
                }
                if lake.is_none_or(|surface| surface == level) {
                    node_weight = node_weight.max(weight);
                }
            }
        }
        macro_bed
            + (1.0 - node_weight)
                * self.displacement(
                    direction,
                    leaf_edge_m,
                    relief,
                    macro_bed,
                    if ocean { None } else { nearest },
                )
    }

    fn displacement(
        &self,
        direction: [f64; 3],
        leaf_edge_m: f64,
        relief: f64,
        bed: f64,
        lake: Option<(f64, f64)>,
    ) -> f64 {
        let nyquist_m = 2.0 * leaf_edge_m;
        let rugged = smoothstep(relief / 0.05);
        let hurst = 0.82 + rugged * (0.65 - 0.82);
        let coast = 1.0 - smoothstep(bed.abs() / -DEEP_OCEAN_M);
        let (lake_shore, lake_interior) = lake.map_or((0.0, 0.0), |(level, support)| {
            let band_m = LAMBDA_LAKE_START_M * (0.005 + relief);
            let depth = (level - bed) / band_m;
            (
                support * (1.0 - smoothstep(depth.abs())),
                support * smoothstep(depth),
            )
        });
        if nyquist_m >= LAMBDA_START_M && lake_shore == 0.0 {
            return 0.0;
        }

        // Musgrave's locally varying spectral slope and ridged basis. The two
        // spatial phases of the same ridge function cancel its DC component.
        let abyssal = 1.0 - 0.95 * smoothstep(bed / DEEP_OCEAN_M);
        let slope = (0.002 + relief.min(0.05)) * abyssal;
        let land_gain = 1.0 - lake_shore - lake_interior;
        let octave_gain = (-hurst).exp2();
        let mut sum = 0.0;
        for (start, gain, shore) in [
            (LAMBDA_START_M, land_gain, coast),
            (LAMBDA_LAKE_START_M, lake_shore, lake_shore),
        ] {
            if gain <= 0.0 || start <= nyquist_m {
                continue;
            }
            let mut warp = [0.0; 3];
            if shore > 0.0 {
                let p = direction.map(|component| component * self.radius_m / start);
                let vector = [p, [p[1], p[2], p[0]], [p[2], p[0], p[1]]].map(|p| self.noise.get(p));
                let radial = dot(vector, direction);
                // Tangent-plane shift by a fraction of one wavelength.
                // Its absolute distance halves with each successive octave.
                warp = std::array::from_fn(|i| 0.32 * shore * (vector[i] - radial * direction[i]));
            }
            let mut wavelength = start;
            let mut amplitude = start * slope * gain;
            let mut ridge_weight = 1.0;
            while wavelength > nyquist_m {
                let frequency = self.radius_m / wavelength;
                let p: [f64; 3] = std::array::from_fn(|i| direction[i] * frequency + warp[i]);
                let n = self.noise.get(p);
                let ridge = |value: f64| (1.0 - value.abs()).powi(2);
                let primary_ridge = ridge(n);
                let detail = n + rugged
                    * ridge_weight
                    * (primary_ridge - ridge(self.noise.get(p.map(|v| v + 1.0))));
                ridge_weight = (2.0 * primary_ridge).min(1.0);
                sum += amplitude * smoothstep(wavelength / nyquist_m - 1.0) * detail;
                wavelength *= 0.5;
                amplitude *= octave_gain;
            }
        }
        sum
    }
}

fn spillway_mask([lake, downstream]: [f64; 2], noise: f64, separates_lakes: bool) -> f32 {
    let s = (lake - downstream) / (lake + downstream);
    let envelope = 1.0 - s * s;
    if separates_lakes {
        // Bound the wobble so both lakes reach zero before the shared bisector.
        let wobble = 0.20 * envelope * noise.clamp(-0.55, 0.55);
        (0.5 + 2.8 * (s - 0.30 + wobble)).clamp(0.0, 1.0) as f32
    } else {
        let wobble = 0.35 * envelope * noise;
        (0.5 + 1.5 * (s + wobble)).clamp(0.0, 1.0) as f32
    }
}

fn blocked_edge_mask(weight: f64, noise: f64) -> f32 {
    let u = (weight / BLOCKED_LAKE_EDGE_WIDTH).clamp(0.0, 1.0);
    let wobble = 0.28 * 4.0 * u * (1.0 - u) * noise;
    (3.5 * (u - 0.14 + wobble)).clamp(0.0, 1.0) as f32
}

fn lake_edge_masks(snapshot: &AtlasTerrainSnapshot) -> (Vec<u8>, FxHashMap<(usize, usize), u8>) {
    if snapshot.lakes().is_empty() {
        return Default::default();
    }
    let terrain = snapshot.fine_terrain().coarse_terrain();
    let triangles = terrain.site_triangles();
    let opposite_edges = |corners: &[usize]| {
        let [a, b, c] = [corners[0], corners[1], corners[2]];
        [(b, c), (c, a), (a, b)].map(|(u, v)| (u.min(v), u.max(v)))
    };
    let mut wet_faces = Vec::new();
    let mut wet_sites = vec![false; terrain.bed_elevation_m().len()];
    let mut edge_faces = FxHashMap::<_, [Option<usize>; 2]>::default();
    for (face, corners) in triangles.chunks_exact(3).enumerate() {
        if snapshot.lake_map_find_face_lake(face, |_| true).is_none() {
            continue;
        }
        wet_faces.push(face);
        for &site in corners {
            wet_sites[site] = true;
        }
        for edge in opposite_edges(corners) {
            edge_faces.entry(edge).or_default();
        }
    }
    // Index only edges incident to a wet face, including their opposite faces.
    for (face, corners) in triangles.chunks_exact(3).enumerate() {
        let [a, b, c] = [corners[0], corners[1], corners[2]].map(|site| wet_sites[site]);
        if u8::from(a) + u8::from(b) + u8::from(c) < 2 {
            continue;
        }
        for edge in opposite_edges(corners) {
            if let Some(pair) = edge_faces.get_mut(&edge) {
                let slot = usize::from(pair[0].is_some());
                pair[slot] = Some(face);
            }
        }
    }
    let mut masks = vec![0; triangles.len() / 3];
    let mut overrides = FxHashMap::default();
    let mut lakes = Vec::new();
    for face in wet_faces {
        let neighbors = opposite_edges(&triangles[3 * face..3 * face + 3]).map(|edge| {
            let [first, second] = edge_faces[&edge];
            if first == Some(face) {
                second
            } else {
                first
            }
        });
        lakes.clear();
        snapshot.lake_map_find_face_lake(face, |lake| {
            if !lakes.contains(&lake) {
                lakes.push(lake);
            }
            false
        });
        let mask_for = |lake| {
            neighbors
                .iter()
                .enumerate()
                .fold(0, |mask, (corner, neighbor)| {
                    if neighbor.is_none_or(|face| !snapshot.lake_map_face_contains(face, lake)) {
                        mask | (1 << corner)
                    } else {
                        mask
                    }
                })
        };
        let default = mask_for(lakes[0]);
        masks[face] = default;
        // A split chart can carry multiple lakes with different blocked edges.
        for &lake in &lakes[1..] {
            let mask = mask_for(lake);
            if mask != default {
                overrides.insert((face, lake), mask);
            }
        }
    }
    (masks, overrides)
}

/// Repairs connectivity on the shared Atlas vertices before flat lake planes are bound.
pub(super) fn repair_water_masks(vertices: &mut [AtlasDisplayVertex], triangles: &[u32]) {
    const FULL_LAKE: f32 = 0.999;
    if !vertices.iter().any(|v| v.marine > 0.5 || v.lake > 0.5)
        || !vertices.iter().any(|v| v.marine <= 0.5 && v.lake <= 0.5)
    {
        return;
    }
    // Compressed adjacency. Interior edges occur twice in the incident triangles.
    let mut offsets = vec![0; vertices.len() + 1];
    for &index in triangles {
        offsets[index as usize + 1] += 2;
    }
    for index in 1..offsets.len() {
        offsets[index] += offsets[index - 1];
    }
    let mut adjacent = vec![0; offsets[vertices.len()]];
    let mut cursors = offsets[..vertices.len()].to_vec();
    for triangle in triangles.chunks_exact(3) {
        let [a, b, c] = [triangle[0], triangle[1], triangle[2]].map(|v| v as usize);
        for (vertex, neighbors) in [(a, [b, c]), (b, [c, a]), (c, [a, b])] {
            let start = cursors[vertex];
            adjacent[start..start + 2].copy_from_slice(&neighbors);
            cursors[vertex] += 2;
        }
    }
    let neighbors = |index: usize| &adjacent[offsets[index]..offsets[index + 1]];

    let mut queue: Vec<usize> = vertices
        .iter()
        .enumerate()
        .filter_map(|(i, v)| (v.marine > 0.5 && v.bed_m < 0.0).then_some(i))
        .collect();
    let mut head = 0;
    while head < queue.len() {
        for &neighbor in neighbors(queue[head]) {
            let vertex = &mut vertices[neighbor];
            if vertex.bed_m < 0.0 && vertex.marine <= 0.5 && vertex.lake <= 0.5 {
                vertex.marine = 1.0;
                queue.push(neighbor);
            }
        }
        head += 1;
    }

    // Evaluate each dry shore against the flooded masks before promoting any other shore vertex.
    queue.clear();
    queue.extend(vertices.iter().enumerate().filter_map(|(index, vertex)| {
        if vertex.bed_m < 0.0 || vertex.marine > 0.5 {
            return None;
        }
        let mut touches_marine = false;
        for &neighbor in neighbors(index) {
            let candidate = &vertices[neighbor];
            if candidate.marine <= 0.5 && candidate.bed_m < 0.0 {
                return None;
            }
            touches_marine |= candidate.marine > 0.5;
        }
        touches_marine.then_some(index)
    }));
    for &index in &queue {
        vertices[index].marine = 1.0;
    }

    let touches_fade = |vertices: &[AtlasDisplayVertex], index| {
        neighbors(index).iter().any(|&i| {
            let mask = vertices[i].lake;
            mask > 0.0 && mask < FULL_LAKE
        })
    };
    queue.clear();
    queue.extend(
        vertices
            .iter()
            .enumerate()
            .filter_map(|(i, v)| (v.lake >= FULL_LAKE && v.bed_m < v.lake_surface_m).then_some(i)),
    );
    let mut head = 0;
    for _ in 0..4 {
        let end = queue.len();
        if head == end {
            break;
        }
        while head < end {
            let parent = queue[head];
            let level = vertices[parent].lake_surface_m;
            for &index in neighbors(parent) {
                let vertex = &vertices[index];
                if vertex.lake == 0.0
                    && vertex.marine <= 0.5
                    && vertex.bed_m < level
                    && !touches_fade(vertices, index)
                {
                    vertices[index].lake = 1.0;
                    vertices[index].lake_surface_m = level;
                    queue.push(index);
                }
            }
            head += 1;
        }
    }

    let promotions: Vec<_> = vertices
        .iter()
        .enumerate()
        .filter_map(|(index, vertex)| {
            if vertex.lake > 0.0 || vertex.marine > 0.5 || touches_fade(vertices, index) {
                return None;
            }
            let neighbors = neighbors(index);
            let level = neighbors
                .iter()
                .map(|&i| &vertices[i])
                .filter(|v| v.lake > 0.5 && vertex.bed_m >= v.lake_surface_m)
                .map(|v| v.lake_surface_m)
                .find(|&level| {
                    neighbors
                        .iter()
                        .all(|&i| vertices[i].lake > 0.5 || vertices[i].bed_m >= level)
                })?;
            Some((index, level))
        })
        .collect();
    for (index, level) in promotions {
        vertices[index].lake = 1.0;
        vertices[index].lake_surface_m = level;
    }
}

fn smoothstep(value: f64) -> f64 {
    let t = value.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spillway_and_marine_masks_preserve_their_shore_boundaries() {
        let mask = |weights| spillway_mask(weights, 0.0, false);
        assert_eq!(mask([1.0, 0.0]), 1.0);
        assert_eq!(mask([0.0, 1.0]), 0.0);
        assert!(mask([0.49, 0.51]) < 0.5 && mask([0.51, 0.49]) > 0.5);
        assert_eq!(
            (
                spillway_mask([1.0, 0.0], 0.55, true),
                spillway_mask([0.5, 0.5], 0.55, true),
                blocked_edge_mask(0.0, 0.55),
                blocked_edge_mask(0.30, -0.55),
            ),
            (1.0, 0.0, 0.0, 1.0),
        );

        let mut vertices = [
            (-40.0, 1.0),
            (-30.0, 0.0),
            (5.0, 0.0),
            (12.0, 0.0),
            (-20.0, 0.0),
            (6.0, 0.0),
        ]
        .map(|(bed_m, marine)| AtlasDisplayVertex {
            bed_m,
            marine,
            ..AtlasDisplayVertex::default()
        });
        repair_water_masks(&mut vertices, &[0, 1, 2, 1, 2, 3, 2, 3, 4, 0, 1, 5]);
        assert_eq!(vertices[1].marine, 1.0, "the bay connects to a marine seed");
        assert_eq!(
            vertices[5].marine, 1.0,
            "the normal dry shore uses the bed contour"
        );
        assert_eq!(
            vertices[4].marine, 0.0,
            "the depression is behind a dry ridge"
        );
    }

    #[test]
    fn spectrum_respects_land_cutoff_and_restores_lake_shore() {
        let detail = AtlasMicroDetail {
            relief: vec![],
            noise: Perlin::new(7),
            radius_m: 6_371_000.0,
            face_lake_blocked_edges: Vec::new(),
            lake_edge_overrides: FxHashMap::default(),
        };
        let direction = [0.6, 0.8, 0.0];
        let land = |edge| detail.displacement(direction, edge, 0.02, 150.0, None);
        assert_eq!(land(LAMBDA_START_M / 2.0), 0.0);
        assert!(land(500.0).is_finite() && land(500.0) != 0.0);
        assert_ne!(land(500.0), land(50.0));
        let lake = |bed| detail.displacement(direction, 5000.0, 0.02, bed, Some((150.0, 1.0)));
        assert_ne!(lake(150.0), 0.0);
        assert_eq!(lake(-1000.0), 0.0);
    }
}
