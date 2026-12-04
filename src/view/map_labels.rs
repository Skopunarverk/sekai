//! Renderer-neutral M5 place-name labels: projection-independent candidates built once per
//! published world, and a pure per-frame greedy placement shared by painting and picking
//! (M5 spec §4).

use std::cmp::Ordering;
use std::collections::BinaryHeap;
use std::ops::Range;

use super::human_overlay::{
    resolve_dry_anchors, settlement_marker_radius_px, PreparedHumanGlobeGeometry,
};
use crate::world::human::{
    CivilizationSnapshot, CultureId, PlaceName, PolityId, SettlementId, SettlementRouteSnapshot,
    SettlementTier, ToponymySnapshot,
};
use crate::world::natural::AtlasTerrainSnapshot;
use crate::world::spatial::{SphericalSurfaceSnapshot, UnitVector3};
use crate::world::CellId;

/// Generic term appended to an ethnonym (通名意译, M5 spec §2.5).
const CULTURE_GENERIC_TERM: &str = "人";

/// Area-label font size as a fraction of the area's on-screen equivalent diameter.
const AREA_LABEL_FONT_FRACTION: f64 = 0.15;
/// Smallest and largest area-label font sizes (logical px). The minimum is not below the
/// capital label size so territory names never rank under city names (Imhof 1975 hierarchy).
const AREA_LABEL_MIN_FONT_PX: f64 = 14.0;
const AREA_LABEL_MAX_FONT_PX: f64 = 30.0;
/// Extra spacing between area-label glyphs, in em (widely tracked atlas country names).
const AREA_LABEL_TRACKING_EM: f64 = 0.35;
/// Point-label font sizes (logical px) by settlement rank.
const CAPITAL_LABEL_FONT_PX: f64 = 14.0;
const METROPOLIS_LABEL_FONT_PX: f64 = 13.0;
const REGIONAL_LABEL_FONT_PX: f64 = 11.5;
const TOWN_LABEL_FONT_PX: f64 = 10.5;
/// Label box height per font size; CJK glyphs are 1 em wide (Noto Sans SC advance = 1 em).
const LABEL_LINE_HEIGHT_EM: f64 = 1.2;
/// Gap between a settlement marker and its label (logical px).
const POINT_LABEL_GAP_PX: f64 = 2.5;
/// Fraction of the label height that dips below (NE/NW) or rises above (SE/SW) the anchor.
const POINT_LABEL_OVERHANG: f64 = 0.25;
/// Uniform collision-grid cell size (logical px).
const COLLISION_GRID_CELL_PX: f64 = 64.0;

/// Entity named by one map label.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MapLabelTarget {
    /// Polity area label.
    Polity(PolityId),
    /// Culture area label.
    Culture(CultureId),
    /// Settlement point label.
    Settlement(SettlementId),
}

/// Typographic class of a label (drives font size and palette).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MapLabelStyle {
    /// Polity name across its territory.
    Polity,
    /// Culture ethnonym across its sphere.
    Culture,
    /// Polity capital.
    Capital,
    /// Metropolis.
    Metropolis,
    /// Regional center.
    RegionalCenter,
    /// Town.
    Town,
}

impl MapLabelStyle {
    const fn point_font_px(self) -> f64 {
        match self {
            Self::Capital => CAPITAL_LABEL_FONT_PX,
            Self::Metropolis => METROPOLIS_LABEL_FONT_PX,
            Self::RegionalCenter => REGIONAL_LABEL_FONT_PX,
            Self::Polity | Self::Culture | Self::Town => TOWN_LABEL_FONT_PX,
        }
    }
}

/// Which area names the label layer shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AreaLabelLayer {
    /// Polity names.
    Polities,
    /// Culture ethnonyms.
    Cultures,
}

/// One projection-independent label candidate.
#[derive(Debug, Clone, PartialEq)]
pub struct MapLabelCandidate {
    /// Named entity.
    pub target: MapLabelTarget,
    /// Typographic class.
    pub style: MapLabelStyle,
    /// Displayed Chinese text (specific name plus generic term where applicable).
    pub text: String,
    /// Number of CJK glyphs in `text`.
    pub glyphs: usize,
    /// Truth-layer cell under the label anchor (selected when an area label is clicked).
    pub anchor_cell: CellId,
    /// Dry-land anchor direction on the unit sphere.
    pub direction: UnitVector3,
    /// Area-equivalent diameter as a central angle (radians); zero for point labels.
    pub extent_rad: f64,
    /// Physical-pixel radius of the settlement marker (zero for area labels).
    pub marker_radius_px: f32,
}

/// All label candidates of one published world: polity, culture, then settlement groups,
/// each in placement-priority order.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PreparedMapLabels {
    candidates: Vec<MapLabelCandidate>,
    polities: Range<usize>,
    cultures: Range<usize>,
    settlements: Range<usize>,
}

/// Returns the displayed ethnonym of a culture (`瓦嫩人`), shared by labels and inspectors.
pub fn culture_display_name(name: &PlaceName) -> String {
    format!("{}{CULTURE_GENERIC_TERM}", name.zh)
}

impl PreparedMapLabels {
    /// Builds label candidates from the published snapshots (M5 spec §4.1).
    ///
    /// # Arguments
    ///
    /// * `atlas` - Published terrain (surface topology and dry-land sampling)
    /// * `civilization` - Published M4 snapshot (territories)
    /// * `settlement_routes` - Published settlements (ranks and size indices)
    /// * `toponymy` - Published M5 names
    /// * `geometry` - Settlement dry anchors shared with marker rendering
    pub fn build(
        atlas: &AtlasTerrainSnapshot,
        civilization: &CivilizationSnapshot,
        settlement_routes: &SettlementRouteSnapshot,
        toponymy: &ToponymySnapshot,
        geometry: &PreparedHumanGlobeGeometry,
    ) -> Self {
        let surface = atlas.surface();
        let radius_m = (surface.total_cell_area().get() / (4.0 * std::f64::consts::PI)).sqrt();
        let extent_rad = |area_km2: f32| {
            2.0 * (f64::from(area_km2) * 1.0e6 / std::f64::consts::PI).sqrt() / radius_m
        };

        let polity_owner: Vec<Option<u32>> = civilization
            .cell_polity()
            .iter()
            .map(|p| p.map(PolityId::raw))
            .collect();
        let polity_poles =
            poles_of_inaccessibility(surface, &polity_owner, civilization.polities().len());
        let culture_owner: Vec<Option<u32>> = civilization
            .cell_culture()
            .iter()
            .map(|c| c.map(CultureId::raw))
            .collect();
        let culture_poles =
            poles_of_inaccessibility(surface, &culture_owner, civilization.cultures().len());
        let pole_cells: Vec<CellId> = polity_poles
            .iter()
            .chain(&culture_poles)
            .flatten()
            .copied()
            .collect();
        let pole_dirs = resolve_dry_anchors(atlas, &pole_cells);
        let mut pole_dir_iter = pole_dirs
            .into_iter()
            .map(|p| UnitVector3::new(p[0], p[1], p[2]).ok());

        let mut polities = Vec::with_capacity(civilization.polities().len());
        for (polity, pole) in civilization.polities().iter().zip(&polity_poles) {
            let Some(cell) = *pole else { continue };
            let (Some(direction), Some(name)) = (
                pole_dir_iter.next().flatten(),
                toponymy.polity_name(polity.id),
            ) else {
                continue;
            };
            polities.push(area_candidate(
                MapLabelTarget::Polity(polity.id),
                MapLabelStyle::Polity,
                name.zh.clone(),
                cell,
                direction,
                extent_rad(polity.area_km2),
            ));
        }
        let mut cultures = Vec::with_capacity(civilization.cultures().len());
        for (culture, pole) in civilization.cultures().iter().zip(&culture_poles) {
            let Some(cell) = *pole else { continue };
            let (Some(direction), Some(name)) = (
                pole_dir_iter.next().flatten(),
                toponymy.culture_name(culture.id),
            ) else {
                continue;
            };
            cultures.push(area_candidate(
                MapLabelTarget::Culture(culture.id),
                MapLabelStyle::Culture,
                culture_display_name(name),
                cell,
                direction,
                extent_rad(culture.area_km2),
            ));
        }
        let by_extent_desc =
            |a: &MapLabelCandidate, b: &MapLabelCandidate| b.extent_rad.total_cmp(&a.extent_rad);
        polities.sort_by(by_extent_desc);
        cultures.sort_by(by_extent_desc);

        let mut ranked: Vec<(u8, f32, MapLabelCandidate)> = geometry
            .settlements()
            .iter()
            .filter_map(|anchor| {
                let name = toponymy.settlement_name(anchor.id)?;
                let settlement = settlement_routes
                    .settlements()
                    .get(anchor.id.raw() as usize)?;
                let (rank, style) = match (anchor.is_capital, anchor.tier) {
                    (true, _) => (0, MapLabelStyle::Capital),
                    (false, SettlementTier::Metropolis) => (1, MapLabelStyle::Metropolis),
                    (false, SettlementTier::RegionalCenter) => (2, MapLabelStyle::RegionalCenter),
                    (false, SettlementTier::Town) => (3, MapLabelStyle::Town),
                };
                Some((
                    rank,
                    settlement.size_index,
                    MapLabelCandidate {
                        target: MapLabelTarget::Settlement(anchor.id),
                        style,
                        text: name.zh.clone(),
                        glyphs: name.zh.chars().count(),
                        anchor_cell: anchor.cell,
                        direction: anchor.direction,
                        extent_rad: 0.0,
                        marker_radius_px: settlement_marker_radius_px(
                            anchor.tier,
                            anchor.is_capital,
                        ),
                    },
                ))
            })
            .collect();
        // Imhof (1975): more important features claim space first; ties by size, then id.
        ranked.sort_by(|a, b| {
            a.0.cmp(&b.0)
                .then_with(|| b.1.total_cmp(&a.1))
                .then_with(|| a.2.anchor_cell.cmp(&b.2.anchor_cell))
        });
        Self::from_groups(
            polities,
            cultures,
            ranked.into_iter().map(|(_, _, c)| c).collect(),
        )
    }

    fn from_groups(
        polities: Vec<MapLabelCandidate>,
        cultures: Vec<MapLabelCandidate>,
        settlements: Vec<MapLabelCandidate>,
    ) -> Self {
        let p = polities.len();
        let c = p + cultures.len();
        let mut candidates = polities;
        candidates.extend(cultures);
        candidates.extend(settlements);
        Self {
            settlements: c..candidates.len(),
            candidates,
            polities: 0..p,
            cultures: p..c,
        }
    }

    /// Returns the candidate referenced by [`PlacedMapLabel::candidate`].
    pub fn candidate(&self, index: usize) -> Option<&MapLabelCandidate> {
        self.candidates.get(index)
    }
}

fn area_candidate(
    target: MapLabelTarget,
    style: MapLabelStyle,
    text: String,
    anchor_cell: CellId,
    direction: UnitVector3,
    extent_rad: f64,
) -> MapLabelCandidate {
    MapLabelCandidate {
        target,
        style,
        glyphs: text.chars().count(),
        text,
        anchor_cell,
        direction,
        extent_rad,
        marker_radius_px: 0.0,
    }
}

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

/// Returns, per owner id, the member cell farthest (along the cell graph) from the owner's
/// boundary: the discrete pole of inaccessibility (Agafonkin 2016 `polylabel`, M5 spec §4.1).
///
/// One multi-source Dijkstra serves every owner: sources are member cells with a neighbor of
/// another owner (seeded at their site-to-edge distance) and edges only join same-owner cells.
fn poles_of_inaccessibility(
    surface: &SphericalSurfaceSnapshot,
    owner: &[Option<u32>],
    owner_count: usize,
) -> Vec<Option<CellId>> {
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
    let mut best: Vec<Option<(f64, u32)>> = vec![None; owner_count];
    for (cell, owner_id) in owner.iter().enumerate() {
        let Some(slot) = owner_id.and_then(|o| best.get_mut(o as usize)) else {
            continue;
        };
        // A member with no foreign neighbor anywhere (whole-world owner) keeps distance 0.
        let d = if dist[cell].is_finite() {
            dist[cell]
        } else {
            0.0
        };
        if slot.is_none_or(|(bd, _)| d > bd) {
            *slot = Some((d, cell as u32));
        }
    }
    best.into_iter()
        .map(|b| b.map(|(_, cell)| CellId::from_raw(cell)))
        .collect()
}

/// View facts needed to place labels for one frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LabelPlacementRequest {
    /// Canvas size in logical px.
    pub canvas_size: [f64; 2],
    /// Logical pixels per radian of the active view.
    pub logical_px_per_rad: f64,
    /// Physical pixels per logical px (converts marker radii).
    pub pixels_per_point: f64,
    /// Area names to show.
    pub area_layer: AreaLabelLayer,
    /// Whether settlement names are shown.
    pub settlements: bool,
    /// Whether town names are shown (towns at full marker opacity).
    pub towns: bool,
}

/// One placed label in canvas-local logical px.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlacedMapLabel {
    /// Index of the placed candidate in its [`PreparedMapLabels`].
    pub candidate: usize,
    /// Named entity.
    pub target: MapLabelTarget,
    /// Truth-layer cell selected when an area label is clicked.
    pub anchor_cell: CellId,
    /// Typographic class.
    pub style: MapLabelStyle,
    /// Label box `[min_x, min_y, max_x, max_y]`.
    pub rect: [f64; 4],
    /// Font size.
    pub font_px: f64,
    /// Horizontal distance between consecutive glyph origins (font size plus tracking).
    pub advance_px: f64,
}

impl PlacedMapLabel {
    /// Returns whether a canvas-local point falls inside the label box.
    pub fn contains(&self, point: [f64; 2]) -> bool {
        point[0] >= self.rect[0]
            && point[0] <= self.rect[2]
            && point[1] >= self.rect[1]
            && point[1] <= self.rect[3]
    }
}

/// Uniform-grid collision index over axis-aligned boxes (Mapbox GL `GridIndex` method).
struct CollisionGrid {
    columns: usize,
    rows: usize,
    buckets: Vec<Vec<usize>>,
    boxes: Vec<[f64; 4]>,
}

impl CollisionGrid {
    fn new(canvas_size: [f64; 2]) -> Self {
        let columns = (canvas_size[0] / COLLISION_GRID_CELL_PX).ceil().max(1.0) as usize;
        let rows = (canvas_size[1] / COLLISION_GRID_CELL_PX).ceil().max(1.0) as usize;
        Self {
            columns,
            rows,
            buckets: vec![Vec::new(); columns * rows],
            boxes: Vec::new(),
        }
    }

    fn span(&self, rect: [f64; 4]) -> (std::ops::Range<usize>, std::ops::Range<usize>) {
        let cell =
            |v: f64, n: usize| ((v / COLLISION_GRID_CELL_PX).floor().max(0.0) as usize).min(n - 1);
        (
            cell(rect[0], self.columns)..cell(rect[2], self.columns) + 1,
            cell(rect[1], self.rows)..cell(rect[3], self.rows) + 1,
        )
    }

    fn collides(&self, rect: [f64; 4]) -> bool {
        let (xs, ys) = self.span(rect);
        ys.flat_map(|y| xs.clone().map(move |x| (x, y)))
            .any(|(x, y)| {
                self.buckets[y * self.columns + x].iter().any(|&i| {
                    let other = self.boxes[i];
                    rect[0] < other[2]
                        && other[0] < rect[2]
                        && rect[1] < other[3]
                        && other[1] < rect[3]
                })
            })
    }

    fn insert(&mut self, rect: [f64; 4]) {
        let index = self.boxes.len();
        self.boxes.push(rect);
        let (xs, ys) = self.span(rect);
        for y in ys {
            for x in xs.clone() {
                self.buckets[y * self.columns + x].push(index);
            }
        }
    }
}

/// Places labels greedily in priority order without overlap (M5 spec §4.2).
///
/// # Arguments
///
/// * `labels` - Candidates of the published world
/// * `request` - Canvas size, scale, and visible label layers
/// * `project` - Maps a direction to canvas-local logical px, `None` when not visible
///
/// # Returns
///
/// Placed labels in placement order; area labels first, then settlements.
pub fn place_map_labels(
    labels: &PreparedMapLabels,
    request: &LabelPlacementRequest,
    project: impl Fn(UnitVector3) -> Option<[f64; 2]>,
) -> Vec<PlacedMapLabel> {
    let [width, height] = request.canvas_size;
    if !(width > 0.0 && height > 0.0 && request.logical_px_per_rad > 0.0) {
        return Vec::new();
    }
    let inside = |r: [f64; 4]| r[0] >= 0.0 && r[1] >= 0.0 && r[2] <= width && r[3] <= height;
    let mut grid = CollisionGrid::new(request.canvas_size);
    let mut placed = Vec::new();

    // Visible settlement symbols are obstacles. Area names may overprint minor dots but not
    // capital or metropolis emblems; settlement names avoid every marker.
    let visible: Vec<(usize, &MapLabelCandidate, [f64; 2], f64)> = if request.settlements {
        labels
            .settlements
            .clone()
            .map(|i| (i, &labels.candidates[i]))
            .filter(|(_, c)| request.towns || c.style != MapLabelStyle::Town)
            .filter_map(|(i, c)| {
                let p = project(c.direction)?;
                let r = f64::from(c.marker_radius_px) / request.pixels_per_point;
                Some((i, c, p, r))
            })
            .collect()
    } else {
        Vec::new()
    };
    let is_major = |c: &MapLabelCandidate| {
        matches!(c.style, MapLabelStyle::Capital | MapLabelStyle::Metropolis)
    };
    let marker_box = |p: [f64; 2], r: f64| [p[0] - r, p[1] - r, p[0] + r, p[1] + r];
    for &(_, c, p, r) in &visible {
        if is_major(c) {
            grid.insert(marker_box(p, r));
        }
    }

    let area_range = match request.area_layer {
        AreaLabelLayer::Polities => labels.polities.clone(),
        AreaLabelLayer::Cultures => labels.cultures.clone(),
    };
    for (index, candidate) in labels.candidates[area_range.clone()]
        .iter()
        .enumerate()
        .map(|(i, c)| (area_range.start + i, c))
    {
        let extent_px = candidate.extent_rad * request.logical_px_per_rad;
        let font_px = (extent_px * AREA_LABEL_FONT_FRACTION)
            .clamp(AREA_LABEL_MIN_FONT_PX, AREA_LABEL_MAX_FONT_PX);
        let advance_px = font_px * (1.0 + AREA_LABEL_TRACKING_EM);
        let text_w = advance_px * candidate.glyphs as f64 - font_px * AREA_LABEL_TRACKING_EM;
        // Imhof (1975): an area name must fit inside its area.
        if text_w > extent_px {
            continue;
        }
        let Some(center) = project(candidate.direction) else {
            continue;
        };
        let text_h = font_px * LABEL_LINE_HEIGHT_EM;
        // Centered on the pole of inaccessibility, else one line above or below it
        // (Mapbox `text-variable-anchor` center/top/bottom).
        let rect = [0.0, -text_h, text_h]
            .into_iter()
            .map(|dy| {
                [
                    center[0] - 0.5 * text_w,
                    center[1] + dy - 0.5 * text_h,
                    center[0] + 0.5 * text_w,
                    center[1] + dy + 0.5 * text_h,
                ]
            })
            .find(|&rect| inside(rect) && !grid.collides(rect));
        let Some(rect) = rect else {
            continue;
        };
        grid.insert(rect);
        placed.push(PlacedMapLabel {
            candidate: index,
            target: candidate.target,
            anchor_cell: candidate.anchor_cell,
            style: candidate.style,
            rect,
            font_px,
            advance_px,
        });
    }

    for &(_, c, p, r) in &visible {
        if !is_major(c) {
            grid.insert(marker_box(p, r));
        }
    }
    for (index, candidate, p, r) in visible {
        let font_px = candidate.style.point_font_px();
        let w = font_px * candidate.glyphs as f64;
        let h = font_px * LABEL_LINE_HEIGHT_EM;
        let d = r + POINT_LABEL_GAP_PX;
        let low = POINT_LABEL_OVERHANG * h;
        // Four-position corner model (Christensen et al. 1995), Imhof order NE, SE, NW, SW.
        let positions = [
            [p[0] + d, p[1] + low - h, p[0] + d + w, p[1] + low],
            [p[0] + d, p[1] - low, p[0] + d + w, p[1] - low + h],
            [p[0] - d - w, p[1] + low - h, p[0] - d, p[1] + low],
            [p[0] - d - w, p[1] - low, p[0] - d, p[1] - low + h],
        ];
        if let Some(rect) = positions
            .into_iter()
            .find(|&rect| inside(rect) && !grid.collides(rect))
        {
            grid.insert(rect);
            placed.push(PlacedMapLabel {
                candidate: index,
                target: candidate.target,
                anchor_cell: candidate.anchor_cell,
                style: candidate.style,
                rect,
                font_px,
                advance_px: font_px,
            });
        }
    }
    placed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(lon_deg: f64, lat_deg: f64) -> UnitVector3 {
        let (lon, lat) = (lon_deg.to_radians(), lat_deg.to_radians());
        UnitVector3::new(lat.cos() * lon.cos(), lat.cos() * lon.sin(), lat.sin()).expect("unit")
    }

    /// Equirectangular test projection: 10 logical px per degree around (0, 0).
    fn project(d: UnitVector3) -> Option<[f64; 2]> {
        let [x, y, z] = d.components();
        let lon = y.atan2(x).to_degrees();
        let lat = z.asin().to_degrees();
        Some([400.0 + 10.0 * lon, 300.0 - 10.0 * lat])
    }

    fn settlement(id: u32, style: MapLabelStyle, d: UnitVector3) -> MapLabelCandidate {
        MapLabelCandidate {
            target: MapLabelTarget::Settlement(SettlementId::new(id)),
            style,
            text: "卡尔图罗".to_owned(),
            glyphs: 4,
            anchor_cell: CellId::from_raw(id),
            direction: d,
            extent_rad: 0.0,
            marker_radius_px: 6.0,
        }
    }

    fn request() -> LabelPlacementRequest {
        LabelPlacementRequest {
            canvas_size: [800.0, 600.0],
            logical_px_per_rad: 10.0_f64.to_degrees(),
            pixels_per_point: 1.0,
            area_layer: AreaLabelLayer::Polities,
            settlements: true,
            towns: false,
        }
    }

    fn overlaps(a: [f64; 4], b: [f64; 4]) -> bool {
        a[0] < b[2] && b[0] < a[2] && a[1] < b[3] && b[1] < a[3]
    }

    #[test]
    fn crowded_settlements_never_overlap_each_other_or_markers_and_rank_wins() {
        // A tight cluster: only some names fit; the capital must be placed first.
        let mut settlements = vec![settlement(0, MapLabelStyle::Capital, dir(0.0, 0.0))];
        for i in 1..12 {
            let offset = f64::from(i) * 0.6;
            settlements.push(settlement(
                i,
                MapLabelStyle::RegionalCenter,
                dir(offset, offset * 0.3),
            ));
        }
        let labels = PreparedMapLabels::from_groups(Vec::new(), Vec::new(), settlements.clone());
        let placed = place_map_labels(&labels, &request(), project);
        assert_eq!(
            placed.first().map(|p| p.target),
            Some(MapLabelTarget::Settlement(SettlementId::new(0)))
        );
        assert!(placed.len() < settlements.len(), "cluster must force drops");
        for (i, a) in placed.iter().enumerate() {
            for b in &placed[i + 1..] {
                assert!(!overlaps(a.rect, b.rect));
            }
            for s in &settlements {
                let p = project(s.direction).expect("visible");
                let r = f64::from(s.marker_radius_px);
                assert!(!overlaps(a.rect, [p[0] - r, p[1] - r, p[0] + r, p[1] + r]));
            }
        }
    }

    #[test]
    fn area_label_shows_only_when_it_fits_inside_its_area_and_towns_follow_their_gate() {
        let area = |extent_deg: f64| {
            PreparedMapLabels::from_groups(
                vec![area_candidate(
                    MapLabelTarget::Polity(PolityId::new(0)),
                    MapLabelStyle::Polity,
                    "卡尔图罗".to_owned(),
                    CellId::from_raw(0),
                    dir(0.0, 0.0),
                    extent_deg.to_radians(),
                )],
                Vec::new(),
                vec![settlement(1, MapLabelStyle::Town, dir(20.0, 10.0))],
            )
        };
        // 4 glyphs at the minimum font need ~71 px; a 4-degree (40 px) country is too small.
        assert!(place_map_labels(&area(4.0), &request(), project)
            .iter()
            .all(|p| p.style != MapLabelStyle::Polity));
        let placed = place_map_labels(&area(30.0), &request(), project);
        let polity = placed
            .iter()
            .find(|p| p.style == MapLabelStyle::Polity)
            .expect("large area labelled");
        assert!(polity.rect[2] - polity.rect[0] <= 300.0);
        assert!(placed.iter().all(|p| p.style != MapLabelStyle::Town));
        let towns = LabelPlacementRequest {
            towns: true,
            ..request()
        };
        assert!(place_map_labels(&area(30.0), &towns, project)
            .iter()
            .any(|p| p.style == MapLabelStyle::Town));
    }

    #[test]
    fn pole_of_inaccessibility_is_the_deep_interior_of_each_owner() {
        use crate::generators::spatial::GeodesicVoronoiBuilder;
        use crate::world::spatial::central_angle;
        use crate::world::{Meters, SphericalSpaceSpec};

        let surface = GeodesicVoronoiBuilder::build(&SphericalSpaceSpec {
            radius: Meters::new(6_371_000.0).expect("radius"),
            target_cell_count: 642,
        })
        .expect("icosahedral sphere");
        // Two spherical caps owned by two regions; everything else unowned.
        let centers = [dir(0.0, 0.0), dir(120.0, 30.0)];
        let cap_rad = 35.0_f64.to_radians();
        let owner: Vec<Option<u32>> = surface
            .cells()
            .iter()
            .map(|cell| {
                (0..2u32).find(|&o| central_angle(cell.site, centers[o as usize]) < cap_rad)
            })
            .collect();
        let poles = poles_of_inaccessibility(&surface, &owner, 2);
        for (o, pole) in poles.iter().enumerate() {
            let cell = pole.expect("owner has cells");
            assert_eq!(owner[cell.raw() as usize], Some(o as u32));
            let site = surface.cells()[cell.raw() as usize].site;
            // A cap's deepest interior is its center, to within about one cell spacing.
            assert!(central_angle(site, centers[o]) < 8.0_f64.to_radians());
        }
    }
}
