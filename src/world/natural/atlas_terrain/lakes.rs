//! Fine-scale connected lake reachability on selectively subdivided barycentric charts.
//!
//! Mirrors [`super::coast::CoastMap`] for inland lakes: each coarse Delaunay face
//! either has no lake (`NO_LAKE`), belongs uniformly to one lake, or descends through a
//! compact 4-ary red-split tree whose leaves record their connected lake ID (or dry).
//! Point queries pair `lake_at(face, weights)` with `bed_elevation_m < surface_m`,
//! eliminating straight Delaunay-edge shoreline cuts and disconnected floating puddles.

use serde::Serialize;

/// Sentinel indicating no lake reaches a coarse face or sub-triangle leaf.
pub(crate) const NO_LAKE: u32 = u32::MAX;
/// High bit tagging a direct leaf entry (`LEAF_BIT | lake_id`); cleared entries index 4 children.
const LEAF_BIT: u32 = 1 << 31;

/// Compact connected-lake reachability forest aligned with source Delaunay faces.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct LakeMap {
    face_roots: Vec<u32>,
    nodes: Vec<u32>,
}

impl LakeMap {
    /// Constructs an empty lake map where no face has connected lake coverage.
    pub(crate) fn empty(face_count: usize) -> Self {
        Self {
            face_roots: vec![NO_LAKE; face_count],
            nodes: Vec::new(),
        }
    }

    /// Constructs a lake map from validated root entries and red-split child nodes.
    pub(crate) fn from_parts(face_roots: Vec<u32>, nodes: Vec<u32>) -> Self {
        Self { face_roots, nodes }
    }

    /// Packs a leaf lake ID into a tree entry.
    #[inline]
    pub(crate) const fn pack_leaf(lake: Option<usize>) -> u32 {
        match lake {
            Some(id) => LEAF_BIT | (id as u32),
            None => NO_LAKE,
        }
    }

    /// Number of coarse Delaunay faces covered by this map.
    pub(crate) fn face_count(&self) -> usize {
        self.face_roots.len()
    }

    /// Whether the face's reachability tree contains this lake.
    pub(crate) fn face_contains_lake(&self, face: usize, lake: usize) -> bool {
        self.find_face_lake(face, |id| id == lake).is_some()
    }

    /// Visits wet leaves until one matches. A dry root takes constant time.
    pub(crate) fn find_face_lake(
        &self,
        face: usize,
        mut matches: impl FnMut(usize) -> bool,
    ) -> Option<usize> {
        fn find(
            nodes: &[u32],
            entry: u32,
            matches: &mut impl FnMut(usize) -> bool,
        ) -> Option<usize> {
            if entry == NO_LAKE {
                return None;
            }
            if entry & LEAF_BIT != 0 {
                let lake = (entry & !LEAF_BIT) as usize;
                return matches(lake).then_some(lake);
            }
            let start = entry as usize;
            nodes[start..start + 4]
                .iter()
                .find_map(|&child| find(nodes, child, matches))
        }
        find(&self.nodes, self.face_roots[face], &mut matches)
    }

    /// Remaps leaf lake IDs through `remap`, clearing pruned lakes (`None`) to `NO_LAKE`
    /// and collapsing internal nodes whose children all became empty.
    pub(crate) fn remap_lakes(&mut self, remap: &[Option<usize>]) {
        fn rewrite_entry(entry: u32, nodes: &mut [u32], remap: &[Option<usize>]) -> u32 {
            if entry == NO_LAKE {
                return NO_LAKE;
            }
            if entry & LEAF_BIT != 0 {
                let old = (entry & !LEAF_BIT) as usize;
                return remap
                    .get(old)
                    .copied()
                    .flatten()
                    .map_or(NO_LAKE, |new_id| LakeMap::pack_leaf(Some(new_id)));
            }
            let base = entry as usize;
            let mut all_empty = true;
            for offset in 0..4 {
                let updated = rewrite_entry(nodes[base + offset], nodes, remap);
                nodes[base + offset] = updated;
                if updated != NO_LAKE {
                    all_empty = false;
                }
            }
            if all_empty {
                NO_LAKE
            } else {
                entry
            }
        }

        for root in &mut self.face_roots {
            *root = rewrite_entry(*root, &mut self.nodes, remap);
        }
    }

    /// Returns the connected lake reaching `(face, weights)`, if any.
    ///
    /// Descent matches [`super::coast::CoastMap::cell`] identically: at a shared midpoint
    /// the earliest incident corner owns the tie, and the central child orders `BC, CA, AB`.
    pub(crate) fn lake_at(&self, face: usize, mut weights: [f64; 3]) -> Option<usize> {
        let mut entry = *self.face_roots.get(face)?;
        loop {
            if entry == NO_LAKE {
                return None;
            }
            if entry & LEAF_BIT != 0 {
                return Some((entry & !LEAF_BIT) as usize);
            }
            let base = entry as usize;
            let child = if let Some(corner) = weights.iter().position(|&w| w >= 0.5) {
                weights = weights.map(|w| 2.0 * w);
                weights[corner] -= 1.0;
                corner
            } else {
                weights = weights.map(|w| 1.0 - 2.0 * w);
                3
            };
            entry = *self.nodes.get(base + child)?;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leaf_and_subdivided_entries_resolve_matching_barycentric_children() {
        let mut roots = vec![NO_LAKE; 3];
        roots[0] = LakeMap::pack_leaf(Some(2));
        // Face 1 splits into 4 children: corner 0 = lake 5, corner 1 = dry, corner 2 = dry, center = lake 5.
        roots[1] = 0;
        let nodes = vec![
            LakeMap::pack_leaf(Some(5)),
            NO_LAKE,
            NO_LAKE,
            LakeMap::pack_leaf(Some(5)),
        ];
        let map = LakeMap::from_parts(roots, nodes);
        assert_eq!(map.lake_at(0, [0.2, 0.3, 0.5]), Some(2));
        assert_eq!(map.lake_at(1, [0.7, 0.2, 0.1]), Some(5));
        assert_eq!(map.lake_at(1, [0.1, 0.7, 0.2]), None);
        assert_eq!(map.lake_at(1, [0.34, 0.33, 0.33]), Some(5));
        assert_eq!(map.lake_at(2, [0.34, 0.33, 0.33]), None);
    }

    #[test]
    fn remap_lakes_prunes_removed_lakes_and_collapses_empty_nodes() {
        let mut roots = vec![NO_LAKE; 3];
        roots[0] = LakeMap::pack_leaf(Some(0));
        roots[1] = 0; // split face with lakes 0 (pruned) and 1 (remapped -> 0)
        roots[2] = 4; // split face with only lake 0 (all pruned -> collapses to NO_LAKE)
        let nodes = vec![
            LakeMap::pack_leaf(Some(0)),
            LakeMap::pack_leaf(Some(1)),
            NO_LAKE,
            NO_LAKE,
            LakeMap::pack_leaf(Some(0)),
            NO_LAKE,
            NO_LAKE,
            NO_LAKE,
        ];
        let mut map = LakeMap::from_parts(roots, nodes);
        map.remap_lakes(&[None, Some(0)]);
        assert_eq!(map.lake_at(0, [0.34, 0.33, 0.33]), None);
        assert_eq!(map.lake_at(1, [0.7, 0.2, 0.1]), None);
        assert_eq!(map.lake_at(1, [0.1, 0.7, 0.2]), Some(0));
        assert_eq!(map.lake_at(2, [0.7, 0.2, 0.1]), None);
        assert_eq!(map.face_roots[2], NO_LAKE);
    }
}
