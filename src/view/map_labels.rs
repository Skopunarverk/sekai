//! Renderer-neutral M5 place-name labels: projection-independent candidates built once per
//! published world, and a pure per-frame greedy placement shared by painting and picking
//! (M5 spec §4, §7).

use std::ops::Range;

use super::human_overlay::{
    anchored_spherical_chaikin, resolve_dry_anchors, settlement_marker_radius_px,
    PreparedHumanGlobeGeometry,
};
use crate::world::human::{
    CivilizationSnapshot, CultureId, PlaceName, PolityId, SettlementId, SettlementRouteSnapshot,
    SettlementTier, ToponymySnapshot, WaterBodyKind,
};
use crate::world::natural::AtlasTerrainSnapshot;
use crate::world::spatial::{boundary_distance_m, SphericalSurfaceSnapshot, UnitVector3};
use crate::world::CellId;

/// Area-label font size as a fraction of the area's on-screen equivalent diameter.
const AREA_LABEL_FONT_FRACTION: f64 = 0.15;
/// Smallest and largest area-label font sizes (logical px). The minimum is not below the
/// capital label size so territory names never rank under city names (Imhof 1975 hierarchy).
const AREA_LABEL_MIN_FONT_PX: f64 = 14.0;
const AREA_LABEL_MAX_FONT_PX: f64 = 30.0;
/// Factor applied to an area label's font size when no layout fits at the current size.
const AREA_LABEL_FONT_STEP: f64 = 0.8;
/// Point-label font sizes (logical px) by settlement rank.
const CAPITAL_LABEL_FONT_PX: f64 = 14.0;
const METROPOLIS_LABEL_FONT_PX: f64 = 13.0;
const REGIONAL_LABEL_FONT_PX: f64 = 11.5;
const TOWN_LABEL_FONT_PX: f64 = 10.5;
/// Line-label font sizes (logical px).
const RANGE_LABEL_FONT_PX: f64 = 13.0;
const RIVER_LABEL_FONT_PX: f64 = 12.0;
/// Label box height per font size; CJK glyphs are 1 em wide (Noto Sans SC advance = 1 em).
const LABEL_LINE_HEIGHT_EM: f64 = 1.2;
/// Gap between a settlement marker and its label (logical px).
const POINT_LABEL_GAP_PX: f64 = 2.5;
/// Fraction of the label height that dips below (NE/NW) or rises above (SE/SW) the anchor.
const POINT_LABEL_OVERHANG: f64 = 0.25;
/// Line labels may use at most this fraction of the visible line length.
const LINE_LABEL_MAX_SPAN_FRACTION: f64 = 0.9;
/// Candidate label centers along a line, as fractions of its visible length.
const LINE_LABEL_CENTERS: [f64; 3] = [0.5, 0.3, 0.7];
/// River names sit beside the channel, offset by this many em from the centerline.
const RIVER_LABEL_OFFSET_EM: f64 = 0.85;
/// Anchored spherical Chaikin passes smoothing a river label path (Chaikin 1974).
const RIVER_LABEL_SMOOTHING_PASSES: usize = 2;
/// Points sampled along a mountain-range label axis.
const RANGE_AXIS_SAMPLES: usize = 24;
/// Uniform collision-grid cell size (logical px).
const COLLISION_GRID_CELL_PX: f64 = 64.0;

/// Generic term (通名, translated) appended to a published specific name (M5 spec §2.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GenericTerm {
    /// Ethnonym suffix `人`.
    Culture,
    /// River `河`.
    River,
    /// Mountain range `山脉`.
    Range,
    /// Sea `海`.
    Sea,
    /// Ocean `洋`.
    Ocean,
}

impl GenericTerm {
    const fn zh(self) -> &'static str {
        match self {
            Self::Culture => "人",
            Self::River => "河",
            Self::Range => "山脉",
            Self::Sea => "海",
            Self::Ocean => "洋",
        }
    }

    /// Returns the term for a sea or ocean.
    pub const fn water_body(kind: WaterBodyKind) -> Self {
        match kind {
            WaterBodyKind::Sea => Self::Sea,
            WaterBodyKind::Ocean => Self::Ocean,
        }
    }

    /// Returns the displayed Chinese name, e.g. `瓦嫩人`, `诺苏尼尔河`.
    pub fn apply(self, name: &PlaceName) -> String {
        format!("{}{}", name.zh, self.zh())
    }
}

/// Entity named by one map label (feature indices refer to the toponymy tables).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MapLabelTarget {
    /// Polity area label.
    Polity(PolityId),
    /// Culture area label.
    Culture(CultureId),
    /// Settlement point label.
    Settlement(SettlementId),
    /// Sea or ocean area label.
    WaterBody(usize),
    /// Mountain-range line label.
    Range(usize),
    /// River line label.
    River(usize),
}

/// Typographic class of a label (drives font size, tracking, and palette).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MapLabelStyle {
    /// Polity name across its territory.
    Polity,
    /// Culture ethnonym across its sphere.
    Culture,
    /// Sea name.
    Sea,
    /// Ocean name.
    Ocean,
    /// Mountain range along its axis.
    Range,
    /// River along its main stem.
    River,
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
            Self::Range => RANGE_LABEL_FONT_PX,
            Self::River => RIVER_LABEL_FONT_PX,
            Self::Polity | Self::Culture | Self::Sea | Self::Ocean | Self::Town => {
                TOWN_LABEL_FONT_PX
            }
        }
    }

    /// Extra space between glyphs in em: territories and water bodies are widely tracked
    /// (oceans widest), line labels are spaced along their course.
    const fn tracking_em(self) -> f64 {
        match self {
            Self::Ocean => 0.9,
            Self::Polity | Self::Culture | Self::Sea => 0.35,
            Self::Range | Self::River => 0.6,
            Self::Capital | Self::Metropolis | Self::RegionalCenter | Self::Town => 0.0,
        }
    }
}

/// Which territory names the label layer shows.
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
    /// Truth-layer cell selected when the label is clicked (settlement labels select the
    /// settlement instead).
    pub anchor_cell: CellId,
    /// Anchor direction (area/point labels) on the unit sphere.
    pub direction: UnitVector3,
    /// Area-equivalent diameter as a central angle (radians); zero for point/line labels.
    pub extent_rad: f64,
    /// Physical-pixel radius of the settlement marker (zero for other labels).
    pub marker_radius_px: f32,
    /// Path the glyphs follow (line labels only).
    pub path: Vec<UnitVector3>,
}

/// All label candidates of one published world, grouped in placement-priority order, with
/// the per-cell owners that area names must stay within.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PreparedMapLabels {
    candidates: Vec<MapLabelCandidate>,
    cell_polity: Vec<Option<u32>>,
    cell_culture: Vec<Option<u32>>,
    cell_water_body: Vec<Option<u32>>,
    polities: Range<usize>,
    cultures: Range<usize>,
    water_bodies: Range<usize>,
    ranges: Range<usize>,
    settlements: Range<usize>,
    rivers: Range<usize>,
}

impl PreparedMapLabels {
    /// Builds label candidates from the published snapshots (M5 spec §4.1, §7).
    ///
    /// # Arguments
    ///
    /// * `atlas` - Published terrain (surface topology and dry-land sampling)
    /// * `civilization` - Published M4 snapshot (territories)
    /// * `settlement_routes` - Published settlements (ranks and size indices)
    /// * `toponymy` - Published M5 names and named features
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
        let site = |cell: CellId| surface.cells()[cell.raw() as usize].site;
        let by_extent_desc =
            |a: &MapLabelCandidate, b: &MapLabelCandidate| b.extent_rad.total_cmp(&a.extent_rad);

        // Territories, anchored at their discrete pole of inaccessibility.
        let polity_owner: Vec<Option<u32>> = civilization
            .cell_polity()
            .iter()
            .map(|p| p.map(PolityId::raw))
            .collect();
        let culture_owner: Vec<Option<u32>> = civilization
            .cell_culture()
            .iter()
            .map(|c| c.map(CultureId::raw))
            .collect();
        let polity_poles =
            poles_of_inaccessibility(surface, &polity_owner, civilization.polities().len());
        let culture_poles =
            poles_of_inaccessibility(surface, &culture_owner, civilization.cultures().len());
        let pole_cells: Vec<CellId> = polity_poles
            .iter()
            .chain(&culture_poles)
            .flatten()
            .copied()
            .collect();
        let mut pole_dirs = resolve_dry_anchors(atlas, &pole_cells)
            .into_iter()
            .map(|p| UnitVector3::new(p[0], p[1], p[2]).ok());

        let mut polities = Vec::with_capacity(civilization.polities().len());
        for (polity, pole) in civilization.polities().iter().zip(&polity_poles) {
            let Some(cell) = *pole else { continue };
            let (Some(direction), Some(name)) =
                (pole_dirs.next().flatten(), toponymy.polity_name(polity.id))
            else {
                continue;
            };
            polities.push(area_candidate(
                MapLabelTarget::Polity(polity.id),
                MapLabelStyle::Polity,
                name.zh.clone(),
                (cell, direction),
                extent_rad(polity.area_km2),
            ));
        }
        let mut cultures = Vec::with_capacity(civilization.cultures().len());
        for (culture, pole) in civilization.cultures().iter().zip(&culture_poles) {
            let Some(cell) = *pole else { continue };
            let (Some(direction), Some(name)) = (
                pole_dirs.next().flatten(),
                toponymy.culture_name(culture.id),
            ) else {
                continue;
            };
            cultures.push(area_candidate(
                MapLabelTarget::Culture(culture.id),
                MapLabelStyle::Culture,
                GenericTerm::Culture.apply(name),
                (cell, direction),
                extent_rad(culture.area_km2),
            ));
        }
        polities.sort_by(by_extent_desc);
        cultures.sort_by(by_extent_desc);

        let tables = toponymy.tables();
        let mut water_bodies: Vec<MapLabelCandidate> = tables
            .water_bodies
            .iter()
            .enumerate()
            .map(|(i, body)| {
                let style = match body.kind {
                    WaterBodyKind::Sea => MapLabelStyle::Sea,
                    WaterBodyKind::Ocean => MapLabelStyle::Ocean,
                };
                area_candidate(
                    MapLabelTarget::WaterBody(i),
                    style,
                    GenericTerm::water_body(body.kind).apply(&body.name),
                    (body.pole_cell, site(body.pole_cell)),
                    extent_rad(body.area_km2),
                )
            })
            .collect();
        water_bodies.sort_by(by_extent_desc);

        let ranges: Vec<MapLabelCandidate> = tables
            .ranges
            .iter()
            .enumerate()
            .filter_map(|(i, range)| {
                let (anchor_cell, path) = range_axis(surface, &range.cells)?;
                Some(line_candidate(
                    MapLabelTarget::Range(i),
                    MapLabelStyle::Range,
                    GenericTerm::Range.apply(&range.name),
                    anchor_cell,
                    path,
                ))
            })
            .collect();
        let rivers: Vec<MapLabelCandidate> = tables
            .rivers
            .iter()
            .enumerate()
            .filter_map(|(i, river)| {
                let points: Vec<[f64; 3]> =
                    river.cells.iter().map(|&c| site(c).components()).collect();
                let path: Vec<UnitVector3> =
                    anchored_spherical_chaikin(&points, RIVER_LABEL_SMOOTHING_PASSES)
                        .into_iter()
                        .filter_map(|p| UnitVector3::new(p[0], p[1], p[2]).ok())
                        .collect();
                Some(line_candidate(
                    MapLabelTarget::River(i),
                    MapLabelStyle::River,
                    GenericTerm::River.apply(&river.name),
                    *river.cells.get(river.cells.len() / 2)?,
                    path,
                ))
            })
            .collect();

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
                let mut candidate = area_candidate(
                    MapLabelTarget::Settlement(anchor.id),
                    style,
                    name.zh.clone(),
                    (anchor.cell, anchor.direction),
                    0.0,
                );
                candidate.marker_radius_px =
                    settlement_marker_radius_px(anchor.tier, anchor.is_capital);
                Some((rank, settlement.size_index, candidate))
            })
            .collect();
        // Imhof (1975): more important features claim space first; ties by size, then id.
        ranked.sort_by(|a, b| {
            a.0.cmp(&b.0)
                .then_with(|| b.1.total_cmp(&a.1))
                .then_with(|| a.2.anchor_cell.cmp(&b.2.anchor_cell))
        });
        let settlements = ranked.into_iter().map(|(_, _, c)| c).collect();

        let mut prepared = Self::from_groups([
            polities,
            cultures,
            water_bodies,
            ranges,
            settlements,
            rivers,
        ]);
        prepared.cell_water_body = vec![None; surface.cells().len()];
        for (index, body) in tables.water_bodies.iter().enumerate() {
            for cell in &body.cells {
                prepared.cell_water_body[cell.raw() as usize] = Some(index as u32);
            }
        }
        prepared.cell_polity = polity_owner;
        prepared.cell_culture = culture_owner;
        prepared
    }

    /// Returns whether `cell` belongs to the area an area label names.
    fn area_owns(&self, target: MapLabelTarget, cell: CellId) -> bool {
        let owner = |table: &[Option<u32>], id: u32| {
            table.get(cell.raw() as usize).copied().flatten() == Some(id)
        };
        match target {
            MapLabelTarget::Polity(id) => owner(&self.cell_polity, id.raw()),
            MapLabelTarget::Culture(id) => owner(&self.cell_culture, id.raw()),
            MapLabelTarget::WaterBody(index) => owner(&self.cell_water_body, index as u32),
            MapLabelTarget::Settlement(_) | MapLabelTarget::Range(_) | MapLabelTarget::River(_) => {
                true
            }
        }
    }

    /// Concatenates groups in the order polities, cultures, water bodies, ranges,
    /// settlements, rivers.
    fn from_groups(groups: [Vec<MapLabelCandidate>; 6]) -> Self {
        let mut candidates = Vec::with_capacity(groups.iter().map(Vec::len).sum());
        let mut ranges: [Range<usize>; 6] = Default::default();
        for (slot, group) in ranges.iter_mut().zip(groups) {
            let start = candidates.len();
            candidates.extend(group);
            *slot = start..candidates.len();
        }
        let [polities, cultures, water_bodies, ranges_, settlements, rivers] = ranges;
        Self {
            candidates,
            cell_polity: Vec::new(),
            cell_culture: Vec::new(),
            cell_water_body: Vec::new(),
            polities,
            cultures,
            water_bodies,
            ranges: ranges_,
            settlements,
            rivers,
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
    (anchor_cell, direction): (CellId, UnitVector3),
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
        path: Vec::new(),
    }
}

fn line_candidate(
    target: MapLabelTarget,
    style: MapLabelStyle,
    text: String,
    anchor_cell: CellId,
    path: Vec<UnitVector3>,
) -> MapLabelCandidate {
    let direction = path[path.len() / 2];
    let mut candidate = area_candidate(target, style, text, (anchor_cell, direction), 0.0);
    candidate.path = path;
    candidate
}

/// Returns the member cell nearest the range centroid and the great-circle arc along the
/// range's principal axis (area-weighted PCA in the centroid tangent plane), spanning the
/// members' extent along that axis.
fn range_axis(
    surface: &SphericalSurfaceSnapshot,
    cells: &[CellId],
) -> Option<(CellId, Vec<UnitVector3>)> {
    let site = |c: &CellId| surface.cells()[c.raw() as usize].site.components();
    let area = |c: &CellId| surface.cells()[c.raw() as usize].area.get();
    let mut sum = [0.0; 3];
    for cell in cells {
        let (p, w) = (site(cell), area(cell));
        sum = [sum[0] + w * p[0], sum[1] + w * p[1], sum[2] + w * p[2]];
    }
    let m = UnitVector3::new(sum[0], sum[1], sum[2]).ok()?.components();
    // Orthonormal tangent basis at the centroid.
    let helper = if m[2].abs() < 0.9 {
        [0.0, 0.0, 1.0]
    } else {
        [1.0, 0.0, 0.0]
    };
    let e1 = UnitVector3::new(
        helper[1] * m[2] - helper[2] * m[1],
        helper[2] * m[0] - helper[0] * m[2],
        helper[0] * m[1] - helper[1] * m[0],
    )
    .ok()?
    .components();
    let e2 = [
        m[1] * e1[2] - m[2] * e1[1],
        m[2] * e1[0] - m[0] * e1[2],
        m[0] * e1[1] - m[1] * e1[0],
    ];
    let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let (mut cxx, mut cxy, mut cyy) = (0.0, 0.0, 0.0);
    for cell in cells {
        let (p, w) = (site(cell), area(cell));
        let (x, y) = (dot(p, e1), dot(p, e2));
        cxx += w * x * x;
        cxy += w * x * y;
        cyy += w * y * y;
    }
    let theta = 0.5 * (2.0 * cxy).atan2(cxx - cyy);
    let u = [
        theta.cos() * e1[0] + theta.sin() * e2[0],
        theta.cos() * e1[1] + theta.sin() * e2[1],
        theta.cos() * e1[2] + theta.sin() * e2[2],
    ];
    let along = |p: [f64; 3]| dot(p, u).atan2(dot(p, m));
    let (lo, hi) = cells
        .iter()
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), c| {
            let t = along(site(c));
            (lo.min(t), hi.max(t))
        });
    let anchor = *cells.iter().min_by(|a, b| {
        let d = |c: &CellId| {
            let p = site(c);
            -dot(p, m)
        };
        d(a).total_cmp(&d(b)).then_with(|| a.cmp(b))
    })?;
    let path = (0..RANGE_AXIS_SAMPLES)
        .filter_map(|k| {
            let t = lo + (hi - lo) * k as f64 / (RANGE_AXIS_SAMPLES - 1) as f64;
            let (c, s) = (t.cos(), t.sin());
            UnitVector3::new(
                c * m[0] + s * u[0],
                c * m[1] + s * u[1],
                c * m[2] + s * u[2],
            )
            .ok()
        })
        .collect();
    Some((anchor, path))
}

/// Returns, per owner id, the member cell farthest (along the cell graph) from the owner's
/// boundary: the discrete pole of inaccessibility (Agafonkin 2016 `polylabel`, M5 spec §4.1).
fn poles_of_inaccessibility(
    surface: &SphericalSurfaceSnapshot,
    owner: &[Option<u32>],
    owner_count: usize,
) -> Vec<Option<CellId>> {
    let dist = boundary_distance_m(surface, owner);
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
    /// Territory names to show.
    pub area_layer: AreaLabelLayer,
    /// Whether settlement names are shown.
    pub settlements: bool,
    /// Whether town names are shown (towns at full marker opacity).
    pub towns: bool,
    /// Whether river names are shown (river layer visible).
    pub rivers: bool,
}

/// One placed label; its glyph centers live in [`PlacedMapLabels::glyph_centers`].
#[derive(Debug, Clone, PartialEq)]
pub struct PlacedMapLabel {
    /// Index of the placed candidate in its [`PreparedMapLabels`].
    pub candidate: usize,
    /// Named entity.
    pub target: MapLabelTarget,
    /// Truth-layer cell selected when a non-settlement label is clicked.
    pub anchor_cell: CellId,
    /// Typographic class.
    pub style: MapLabelStyle,
    /// Font size (logical px).
    pub font_px: f64,
    /// Range of this label's glyphs in [`PlacedMapLabels::glyph_centers`].
    pub glyphs: Range<usize>,
}

/// Labels placed in one frame, in canvas-local logical px.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PlacedMapLabels {
    /// Placed labels in placement order.
    pub labels: Vec<PlacedMapLabel>,
    /// Glyph centers of every placed label (upright glyphs, one per CJK character).
    pub glyph_centers: Vec<[f64; 2]>,
}

impl PlacedMapLabels {
    /// Returns the label whose glyph box contains `point` (canvas-local logical px).
    pub fn hit(&self, point: [f64; 2]) -> Option<&PlacedMapLabel> {
        self.labels.iter().find(|label| {
            let (hw, hh) = glyph_half_extent(label.font_px);
            self.glyph_centers[label.glyphs.clone()]
                .iter()
                .any(|c| (point[0] - c[0]).abs() <= hw && (point[1] - c[1]).abs() <= hh)
        })
    }
}

const fn glyph_half_extent(font_px: f64) -> (f64, f64) {
    (0.5 * font_px, 0.5 * font_px * LABEL_LINE_HEIGHT_EM)
}

fn glyph_box(center: [f64; 2], font_px: f64) -> [f64; 4] {
    let (hw, hh) = glyph_half_extent(font_px);
    [
        center[0] - hw,
        center[1] - hh,
        center[0] + hw,
        center[1] + hh,
    ]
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

    fn span(&self, rect: [f64; 4]) -> (Range<usize>, Range<usize>) {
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

/// Per-frame placement state shared by the label kinds.
struct Placer<'a, C> {
    labels: &'a PreparedMapLabels,
    canvas_size: [f64; 2],
    cell_at: C,
    grid: CollisionGrid,
    out: PlacedMapLabels,
}

impl<C: Fn([f64; 2]) -> Option<CellId>> Placer<'_, C> {
    fn inside(&self, r: [f64; 4]) -> bool {
        r[0] >= 0.0 && r[1] >= 0.0 && r[2] <= self.canvas_size[0] && r[3] <= self.canvas_size[1]
    }

    /// Accepts the first glyph layout whose boxes are all on canvas and collision-free, and
    /// whose glyph centers all lie on the visible surface (and, for area names, inside the
    /// named area: Imhof 1975).
    fn try_layouts(
        &mut self,
        index: usize,
        font_px: f64,
        layouts: impl IntoIterator<Item = Vec<[f64; 2]>>,
    ) -> bool {
        let target = self.labels.candidates[index].target;
        let Some(centers) = layouts.into_iter().find(|centers| {
            centers.iter().all(|&c| {
                let b = glyph_box(c, font_px);
                self.inside(b)
                    && !self.grid.collides(b)
                    && (self.cell_at)(c).is_some_and(|cell| self.labels.area_owns(target, cell))
            })
        }) else {
            return false;
        };
        for &c in &centers {
            self.grid.insert(glyph_box(c, font_px));
        }
        let candidate = &self.labels.candidates[index];
        let start = self.out.glyph_centers.len();
        self.out.glyph_centers.extend(centers);
        self.out.labels.push(PlacedMapLabel {
            candidate: index,
            target: candidate.target,
            anchor_cell: candidate.anchor_cell,
            style: candidate.style,
            font_px,
            glyphs: start..self.out.glyph_centers.len(),
        });
        true
    }
}

/// Glyph centers of a horizontal run of `glyphs` starting at `left`, vertically centered.
fn horizontal_run(
    left: f64,
    center_y: f64,
    glyphs: usize,
    font_px: f64,
    pitch: f64,
) -> Vec<[f64; 2]> {
    (0..glyphs)
        .map(|i| [left + 0.5 * font_px + i as f64 * pitch, center_y])
        .collect()
}

/// Places labels greedily in priority order without overlap (M5 spec §4.2, §7).
///
/// Order: capital/metropolis markers (obstacles) → territory names → seas and oceans →
/// ranges → remaining markers (obstacles) → settlement names → river names.
///
/// # Arguments
///
/// * `labels` - Candidates of the published world
/// * `request` - Canvas size, scale, and visible label layers
/// * `project` - Maps a direction to canvas-local logical px, `None` when not visible
/// * `cell_at` - Truth-layer cell under a canvas-local point, `None` off the visible surface
///
/// # Returns
///
/// Placed labels with their glyph centers.
pub fn place_map_labels(
    labels: &PreparedMapLabels,
    request: &LabelPlacementRequest,
    project: impl Fn(UnitVector3) -> Option<[f64; 2]>,
    cell_at: impl Fn([f64; 2]) -> Option<CellId>,
) -> PlacedMapLabels {
    let [width, height] = request.canvas_size;
    if !(width > 0.0 && height > 0.0 && request.logical_px_per_rad > 0.0) {
        return PlacedMapLabels::default();
    }
    let mut placer = Placer {
        labels,
        canvas_size: request.canvas_size,
        cell_at,
        grid: CollisionGrid::new(request.canvas_size),
        out: PlacedMapLabels::default(),
    };

    // Visible settlement symbols are obstacles. Area and line names may overprint minor dots
    // but not capital or metropolis emblems; settlement and river names avoid every marker.
    let visible: Vec<(usize, [f64; 2], f64)> = if request.settlements {
        labels
            .settlements
            .clone()
            .filter(|&i| request.towns || labels.candidates[i].style != MapLabelStyle::Town)
            .filter_map(|i| {
                let c = &labels.candidates[i];
                let p = project(c.direction)?;
                Some((
                    i,
                    p,
                    f64::from(c.marker_radius_px) / request.pixels_per_point,
                ))
            })
            .collect()
    } else {
        Vec::new()
    };
    let is_major = |i: usize| {
        matches!(
            labels.candidates[i].style,
            MapLabelStyle::Capital | MapLabelStyle::Metropolis
        )
    };
    let marker_box = |p: [f64; 2], r: f64| [p[0] - r, p[1] - r, p[0] + r, p[1] + r];
    for &(i, p, r) in &visible {
        if is_major(i) {
            placer.grid.insert(marker_box(p, r));
        }
    }

    let territories = match request.area_layer {
        AreaLabelLayer::Polities => labels.polities.clone(),
        AreaLabelLayer::Cultures => labels.cultures.clone(),
    };
    for index in territories.chain(labels.water_bodies.clone()) {
        let candidate = &labels.candidates[index];
        let Some(center) = project(candidate.direction) else {
            continue;
        };
        let extent_px = candidate.extent_rad * request.logical_px_per_rad;
        // Largest size first; irregular areas fall back to smaller type.
        let mut font_px = (extent_px * AREA_LABEL_FONT_FRACTION)
            .clamp(AREA_LABEL_MIN_FONT_PX, AREA_LABEL_MAX_FONT_PX);
        loop {
            let pitch = font_px * (1.0 + candidate.style.tracking_em());
            let text_w = pitch * candidate.glyphs as f64 - (pitch - font_px);
            let line = font_px * LABEL_LINE_HEIGHT_EM;
            // Imhof (1975): an area name must fit inside its area; every glyph is also checked
            // against the area's own cells. Anchors: center, top, bottom, left, right (Mapbox
            // `text-variable-anchor`).
            let placed = text_w <= extent_px
                && placer.try_layouts(
                    index,
                    font_px,
                    [
                        (0.0, 0.0),
                        (0.0, -line),
                        (0.0, line),
                        (-0.25, 0.0),
                        (0.25, 0.0),
                    ]
                    .map(|(fx, dy)| {
                        horizontal_run(
                            center[0] + (fx - 0.5) * text_w,
                            center[1] + dy,
                            candidate.glyphs,
                            font_px,
                            pitch,
                        )
                    }),
                );
            if placed || font_px <= AREA_LABEL_MIN_FONT_PX {
                break;
            }
            font_px = (font_px * AREA_LABEL_FONT_STEP).max(AREA_LABEL_MIN_FONT_PX);
        }
    }

    for index in labels.ranges.clone() {
        place_line_label(&mut placer, index, 0.0, &project);
    }

    for &(i, p, r) in &visible {
        if !is_major(i) {
            placer.grid.insert(marker_box(p, r));
        }
    }
    for &(index, p, r) in &visible {
        let candidate = &labels.candidates[index];
        let font_px = candidate.style.point_font_px();
        let w = font_px * candidate.glyphs as f64;
        let h = font_px * LABEL_LINE_HEIGHT_EM;
        let d = r + POINT_LABEL_GAP_PX;
        let lift = 0.5 * h - POINT_LABEL_OVERHANG * h;
        // Four-position corner model (Christensen et al. 1995), Imhof order NE, SE, NW, SW.
        let layouts = [
            (p[0] + d, p[1] - lift),
            (p[0] + d, p[1] + lift),
            (p[0] - d - w, p[1] - lift),
            (p[0] - d - w, p[1] + lift),
        ]
        .map(|(left, cy)| horizontal_run(left, cy, candidate.glyphs, font_px, font_px));
        placer.try_layouts(index, font_px, layouts);
    }

    if request.rivers {
        for index in labels.rivers.clone() {
            let offset = RIVER_LABEL_OFFSET_EM * labels.candidates[index].style.point_font_px();
            place_line_label(&mut placer, index, offset, &project);
        }
    }
    placer.out
}

/// Places upright glyphs along a projected path (屈曲字列, GB/T 20257 linear-feature
/// lettering), reading left to right (top to bottom when steep), offset `offset_px` to the
/// upper side of the line, at the first free candidate center.
fn place_line_label<C: Fn([f64; 2]) -> Option<CellId>>(
    placer: &mut Placer<'_, C>,
    index: usize,
    offset_px: f64,
    project: &impl Fn(UnitVector3) -> Option<[f64; 2]>,
) {
    let candidate = &placer.labels.candidates[index];
    let font_px = candidate.style.point_font_px();
    let pitch = font_px * (1.0 + candidate.style.tracking_em());
    let span = pitch * candidate.glyphs as f64 - (pitch - font_px);
    let mut run = longest_visible_run(&candidate.path, project, placer.canvas_size[0]);
    let Some((&first, &last)) = run.first().zip(run.last()) else {
        return;
    };
    let (dx, dy) = (last[0] - first[0], last[1] - first[1]);
    if (dx.abs() >= dy.abs() && dx < 0.0) || (dx.abs() < dy.abs() && dy < 0.0) {
        run.reverse();
    }
    let cumulative: Vec<f64> = std::iter::once(0.0)
        .chain(run.windows(2).scan(0.0, |acc, w| {
            *acc += (w[1][0] - w[0][0]).hypot(w[1][1] - w[0][1]);
            Some(*acc)
        }))
        .collect();
    let total = *cumulative.last().unwrap_or(&0.0);
    if span > LINE_LABEL_MAX_SPAN_FRACTION * total {
        return;
    }
    let point_at = |s: f64| -> ([f64; 2], [f64; 2]) {
        let k = cumulative
            .partition_point(|&c| c < s)
            .clamp(1, run.len() - 1);
        let (a, b) = (run[k - 1], run[k]);
        let seg = (cumulative[k] - cumulative[k - 1]).max(f64::EPSILON);
        let t = ((s - cumulative[k - 1]) / seg).clamp(0.0, 1.0);
        let tangent = [(b[0] - a[0]) / seg, (b[1] - a[1]) / seg];
        (
            [a[0] + t * (b[0] - a[0]), a[1] + t * (b[1] - a[1])],
            tangent,
        )
    };
    let layouts = LINE_LABEL_CENTERS.map(|fraction| {
        let start = fraction * total - 0.5 * span;
        if start < 0.0 || start + span > total {
            return Vec::new();
        }
        (0..candidate.glyphs)
            .map(|i| {
                let (p, t) = point_at(start + 0.5 * font_px + i as f64 * pitch);
                // Screen y grows downward: pick the normal pointing up.
                let n = if t[0] >= 0.0 {
                    [t[1], -t[0]]
                } else {
                    [-t[1], t[0]]
                };
                [p[0] + offset_px * n[0], p[1] + offset_px * n[1]]
            })
            .collect()
    });
    placer.try_layouts(
        index,
        font_px,
        layouts.into_iter().filter(|l| !l.is_empty()),
    );
}

/// Projects a path and returns its longest run of consecutive visible points, breaking where
/// a point is hidden or a step jumps across the map seam (half the canvas width).
fn longest_visible_run(
    path: &[UnitVector3],
    project: &impl Fn(UnitVector3) -> Option<[f64; 2]>,
    canvas_width: f64,
) -> Vec<[f64; 2]> {
    let mut best: Vec<[f64; 2]> = Vec::new();
    let mut current: Vec<[f64; 2]> = Vec::new();
    for &dir in path {
        match project(dir) {
            Some(p)
                if current
                    .last()
                    .is_none_or(|q| (p[0] - q[0]).abs() < 0.5 * canvas_width) =>
            {
                current.push(p);
            }
            next => {
                if current.len() > best.len() {
                    best = std::mem::take(&mut current);
                }
                current.clear();
                current.extend(next);
            }
        }
    }
    if current.len() > best.len() {
        best = current;
    }
    if best.len() < 2 {
        best.clear();
    }
    best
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
        let mut c = area_candidate(
            MapLabelTarget::Settlement(SettlementId::new(id)),
            style,
            "卡尔图罗".to_owned(),
            (CellId::from_raw(id), d),
            0.0,
        );
        c.marker_radius_px = 6.0;
        c
    }

    fn labels(
        polities: Vec<MapLabelCandidate>,
        settlements: Vec<MapLabelCandidate>,
        rivers: Vec<MapLabelCandidate>,
    ) -> PreparedMapLabels {
        let mut prepared = PreparedMapLabels::from_groups([
            polities,
            Vec::new(),
            Vec::new(),
            Vec::new(),
            settlements,
            rivers,
        ]);
        prepared.cell_polity = vec![Some(0)];
        prepared
    }

    /// Every on-canvas point lies over cell 0, which polity 0 owns.
    fn cell_at(_: [f64; 2]) -> Option<CellId> {
        Some(CellId::from_raw(0))
    }

    fn request() -> LabelPlacementRequest {
        LabelPlacementRequest {
            canvas_size: [800.0, 600.0],
            logical_px_per_rad: 10.0_f64.to_degrees(),
            pixels_per_point: 1.0,
            area_layer: AreaLabelLayer::Polities,
            settlements: true,
            towns: false,
            rivers: true,
        }
    }

    fn boxes(placed: &PlacedMapLabels) -> Vec<[f64; 4]> {
        placed
            .labels
            .iter()
            .flat_map(|l| {
                placed.glyph_centers[l.glyphs.clone()]
                    .iter()
                    .map(move |&c| glyph_box(c, l.font_px))
            })
            .collect()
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
        let placed = place_map_labels(
            &labels(Vec::new(), settlements.clone(), Vec::new()),
            &request(),
            project,
            cell_at,
        );
        assert_eq!(
            placed.labels.first().map(|p| p.target),
            Some(MapLabelTarget::Settlement(SettlementId::new(0)))
        );
        assert!(
            placed.labels.len() < settlements.len(),
            "cluster must force drops"
        );
        let glyphs = boxes(&placed);
        for (i, a) in glyphs.iter().enumerate() {
            for b in &glyphs[i + 1..] {
                assert!(!overlaps(*a, *b));
            }
            for s in &settlements {
                let p = project(s.direction).expect("visible");
                let r = f64::from(s.marker_radius_px);
                assert!(!overlaps(*a, [p[0] - r, p[1] - r, p[0] + r, p[1] + r]));
            }
        }
        // Clicking the first glyph hits the capital label.
        let first = placed.glyph_centers[placed.labels[0].glyphs.start];
        assert_eq!(
            placed.hit(first).map(|l| l.target),
            Some(MapLabelTarget::Settlement(SettlementId::new(0)))
        );
    }

    #[test]
    fn area_label_shows_only_when_it_fits_inside_its_area_and_towns_follow_their_gate() {
        let area = |extent_deg: f64| {
            labels(
                vec![area_candidate(
                    MapLabelTarget::Polity(PolityId::new(0)),
                    MapLabelStyle::Polity,
                    "卡尔图罗".to_owned(),
                    (CellId::from_raw(0), dir(0.0, 0.0)),
                    extent_deg.to_radians(),
                )],
                vec![settlement(1, MapLabelStyle::Town, dir(20.0, 10.0))],
                Vec::new(),
            )
        };
        let styles = |placed: &PlacedMapLabels| -> Vec<MapLabelStyle> {
            placed.labels.iter().map(|l| l.style).collect()
        };
        // 4 glyphs at the minimum font need ~71 px; a 4-degree (40 px) country is too small.
        assert!(
            !styles(&place_map_labels(&area(4.0), &request(), project, cell_at))
                .contains(&MapLabelStyle::Polity)
        );
        let placed = place_map_labels(&area(30.0), &request(), project, cell_at);
        assert!(styles(&placed).contains(&MapLabelStyle::Polity));
        assert!(!styles(&placed).contains(&MapLabelStyle::Town));
        let towns = LabelPlacementRequest {
            towns: true,
            ..request()
        };
        assert!(
            styles(&place_map_labels(&area(30.0), &towns, project, cell_at))
                .contains(&MapLabelStyle::Town)
        );
    }

    #[test]
    fn area_glyphs_must_lie_over_their_own_area() {
        let prepared = labels(
            vec![area_candidate(
                MapLabelTarget::Polity(PolityId::new(0)),
                MapLabelStyle::Polity,
                "卡尔图罗".to_owned(),
                (CellId::from_raw(0), dir(0.0, 0.0)),
                30.0_f64.to_radians(),
            )],
            Vec::new(),
            Vec::new(),
        );
        // The polity owns only a 40 px strip: no size or anchor fits four glyphs inside it,
        // although the extent heuristic alone would accept the name.
        let split = |p: [f64; 2]| Some(CellId::from_raw(u32::from((p[0] - 400.0).abs() > 20.0)));
        assert!(place_map_labels(&prepared, &request(), project, split)
            .labels
            .is_empty());
        let off_surface = |_: [f64; 2]| None;
        assert!(
            place_map_labels(&prepared, &request(), project, off_surface)
                .labels
                .is_empty()
        );
    }

    #[test]
    fn line_labels_follow_their_path_left_to_right_and_hide_when_too_short() {
        // A river drawn east-to-west must still read west-to-east.
        let river = |length_deg: f64| {
            let path = (0..=20)
                .map(|k| {
                    dir(
                        length_deg * (1.0 - f64::from(k) / 20.0) - 0.5 * length_deg,
                        0.0,
                    )
                })
                .collect();
            labels(
                Vec::new(),
                Vec::new(),
                vec![line_candidate(
                    MapLabelTarget::River(0),
                    MapLabelStyle::River,
                    "诺苏尼尔河".to_owned(),
                    CellId::from_raw(0),
                    path,
                )],
            )
        };
        let placed = place_map_labels(&river(40.0), &request(), project, cell_at);
        let label = placed.labels.first().expect("long river labelled");
        let xs: Vec<f64> = placed.glyph_centers[label.glyphs.clone()]
            .iter()
            .map(|c| c[0])
            .collect();
        assert!(
            xs.windows(2).all(|w| w[0] < w[1]),
            "reads left to right: {xs:?}"
        );
        // Offset to the upper side of a horizontal line (screen y = 300).
        assert!(placed.glyph_centers[label.glyphs.clone()]
            .iter()
            .all(|c| c[1] < 300.0));
        // Five 12 px glyphs at 0.6 em tracking need ~96 px; a 5-degree (50 px) river is too short.
        assert!(place_map_labels(&river(5.0), &request(), project, cell_at)
            .labels
            .is_empty());
        let hidden = LabelPlacementRequest {
            rivers: false,
            ..request()
        };
        assert!(place_map_labels(&river(40.0), &hidden, project, cell_at)
            .labels
            .is_empty());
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
        // The range axis of the first cap passes through its center.
        let cap: Vec<CellId> = owner
            .iter()
            .enumerate()
            .filter(|(_, o)| **o == Some(0))
            .map(|(i, _)| CellId::from_raw(i as u32))
            .collect();
        let (_, path) = range_axis(&surface, &cap).expect("axis");
        assert!(path
            .iter()
            .any(|p| central_angle(*p, centers[0]) < 3.0_f64.to_radians()));
    }
}
