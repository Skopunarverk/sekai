//! Geodesic distance from each owned cell to its owner's boundary on the cell graph.

use std::cmp::Ordering;
use std::collections::BinaryHeap;

use super::SphericalSurfaceSnapshot;

#[derive(Debug, Clone, Copy, PartialEq)]
struct DistEntry {
    dist: f64,
    cell: u32,
}

impl Eq for DistEntry {}

impl Ord for DistEntry {
    fn cmp(&self, other: &Self) -> Ordering {
        // Reversed for a min-heap on distance, then cell id for determinism.
        other
            .dist
            .total_cmp(&self.dist)
            .then_with(|| other.cell.cmp(&self.cell))
    }
}

impl PartialOrd for DistEntry {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Returns, for every cell with an owner, the shortest path length in metres (through cells
/// of the same owner, measured between Voronoi sites) to the nearest edge shared with a
/// different owner (or with an unowned cell).
///
/// One multi-source Dijkstra serves every owner at once: each member cell touching a foreign
/// neighbor is seeded at its site-to-edge distance, and paths never leave their owner.
///
/// # Arguments
///
/// * `surface` - Cell topology
/// * `owner` - Owner label per cell (`None` = unowned, never reached)
///
/// # Returns
///
/// Distances per cell; `f64::INFINITY` for unowned cells and for owners with no boundary.
pub fn boundary_distance_m(surface: &SphericalSurfaceSnapshot, owner: &[Option<u32>]) -> Vec<f64> {
    let cells = surface.cells();
    let edges = surface.edges();
    let mut dist = vec![f64::INFINITY; cells.len()];
    let mut heap = BinaryHeap::new();
    for edge in edges {
        let [a, b] = edge.cells.map(|c| c.raw() as usize);
        if owner[a] == owner[b] {
            continue;
        }
        for (side, cell) in [a, b].into_iter().enumerate() {
            if owner[cell].is_none() {
                continue;
            }
            let d = edge.center_distances_to_midpoint[side].get();
            if d < dist[cell] {
                dist[cell] = d;
                heap.push(DistEntry {
                    dist: d,
                    cell: cell as u32,
                });
            }
        }
    }
    while let Some(DistEntry { dist: d, cell }) = heap.pop() {
        let u = cell as usize;
        if d > dist[u] {
            continue;
        }
        for &edge_id in &cells[u].boundary_edges {
            let edge = &edges[edge_id.raw() as usize];
            let v = if edge.cells[0].raw() as usize == u {
                edge.cells[1].raw() as usize
            } else {
                edge.cells[0].raw() as usize
            };
            if owner[v] != owner[u] {
                continue;
            }
            let nd = d + edge.center_distance.get();
            if nd < dist[v] {
                dist[v] = nd;
                heap.push(DistEntry {
                    dist: nd,
                    cell: v as u32,
                });
            }
        }
    }
    dist
}

/// Assigns every cell the label of its nearest labelled cell by shortest path over the whole
/// cell graph (a graph Voronoi partition; ties go to the smaller label for determinism).
///
/// # Arguments
///
/// * `surface` - Cell topology
/// * `seed_label` - Label per cell; `None` cells receive the nearest seed's label
///
/// # Returns
///
/// Label per cell, `None` only when no cell is labelled.
pub fn nearest_label(
    surface: &SphericalSurfaceSnapshot,
    seed_label: &[Option<u32>],
) -> Vec<Option<u32>> {
    let cells = surface.cells();
    let edges = surface.edges();
    let mut dist = vec![f64::INFINITY; cells.len()];
    let mut label = seed_label.to_vec();
    let mut heap = BinaryHeap::new();
    for (cell, l) in seed_label.iter().enumerate() {
        if l.is_some() {
            dist[cell] = 0.0;
            heap.push(DistEntry {
                dist: 0.0,
                cell: cell as u32,
            });
        }
    }
    while let Some(DistEntry { dist: d, cell }) = heap.pop() {
        let u = cell as usize;
        if d > dist[u] {
            continue;
        }
        for &edge_id in &cells[u].boundary_edges {
            let edge = &edges[edge_id.raw() as usize];
            let v = if edge.cells[0].raw() as usize == u {
                edge.cells[1].raw() as usize
            } else {
                edge.cells[0].raw() as usize
            };
            let nd = d + edge.center_distance.get();
            if nd < dist[v] || (nd == dist[v] && label[u] < label[v]) {
                dist[v] = nd;
                label[v] = label[u];
                heap.push(DistEntry {
                    dist: nd,
                    cell: v as u32,
                });
            }
        }
    }
    label
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::generators::spatial::GeodesicVoronoiBuilder;
    use crate::world::spatial::central_angle;
    use crate::world::{Meters, SphericalSpaceSpec};

    #[test]
    fn nearest_label_partitions_cells_by_graph_proximity_to_seeds() {
        let surface = GeodesicVoronoiBuilder::build(&SphericalSpaceSpec {
            radius: Meters::new(6_371_000.0).expect("radius"),
            target_cell_count: 642,
        })
        .expect("icosahedral sphere");
        let cells = surface.cells();
        let (a, b) = (0, cells.len() / 2);
        let mut seeds = vec![None; cells.len()];
        seeds[a] = Some(7);
        seeds[b] = Some(9);
        let labels = nearest_label(&surface, &seeds);
        for (i, cell) in cells.iter().enumerate() {
            let da = central_angle(cell.site, cells[a].site);
            let db = central_angle(cell.site, cells[b].site);
            // Away from the bisector the graph Voronoi agrees with the geodesic one.
            if (da - db).abs() > 0.2 {
                assert_eq!(labels[i], Some(if da < db { 7 } else { 9 }));
            }
        }
    }
}
