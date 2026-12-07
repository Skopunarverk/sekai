//! Renderer-neutral presentation preparation for M1/M2 human-geography features on truth layer T.
//!
//! Resolves dry-land presentation anchors via batch fine-bed surface checks +
//! `ATLAS_SUPPORT_DEPTH = 2` fan-quadrature fallback, applies presentation-only
//! river-edge normal offset, refines roads along dry low-cost terrain, and splits
//! projected roads across the `±π`
//! central-meridian seam without mutating authoritative truth-layer identities.

use std::collections::{HashMap, HashSet};
use std::f64::consts::PI;

use super::palette::{
    FRONTIER_BORDER_LINEAR, PASS_MARKER_FILL_LINEAR, PASS_MARKER_OUTLINE_LINEAR,
    POLITY_BORDER_CASING_LINEAR, POLITY_BORDER_CORE_LINEAR, ROAD_LOCAL_CORE_LINEAR,
    ROAD_REGIONAL_CORE_LINEAR, ROAD_TRUNK_CASING_LINEAR, ROAD_TRUNK_CORE_LINEAR,
    SETTLEMENT_CAPITAL_FILL_LINEAR, SETTLEMENT_CAPITAL_OUTLINE_LINEAR,
    SETTLEMENT_METRO_FILL_LINEAR, SETTLEMENT_METRO_OUTLINE_LINEAR, SETTLEMENT_REGIONAL_FILL_LINEAR,
    SETTLEMENT_REGIONAL_OUTLINE_LINEAR, SETTLEMENT_TOWN_FILL_LINEAR,
    SETTLEMENT_TOWN_OUTLINE_LINEAR, WATERWAY_RIVER_CASING_LINEAR, WATERWAY_RIVER_LINEAR,
    WATERWAY_SEA_CASING_LINEAR, WATERWAY_SEA_MAJOR_LINEAR, WATERWAY_SEA_MINOR_LINEAR,
};
use super::spherical_mesh::project_unit_direction;
use super::spherical_projection::SphericalProjection;
use crate::world::human::{
    land_route_terrain_cost_km, CivilizationSnapshot, HabitatSnapshot, HumanGeographyMode,
    RouteSegmentId, RouteTier, SettlementId, SettlementRouteSnapshot, SettlementTier,
};
use crate::world::natural::{AtlasTerrainSnapshot, LandOceanKind, SurfaceWaterKind};
use crate::world::spatial::{central_angle, dot, UnitVector3};
use crate::world::{CellId, EdgeId};

/// Screen-space logical radius of a mountain-pass flat diamond marker.
const PASS_MARKER_RADIUS_PX: f32 = 3.2;
/// Screen-space logical radius of an M4 sovereign capital flat circled-dot marker.
const CAPITAL_MARKER_RADIUS_PX: f32 = 4.2;
/// Screen-space logical radius of a Metropolis flat circle marker.
const METRO_MARKER_RADIUS_PX: f32 = 3.1;
/// Screen-space logical radius of a RegionalCenter flat dot marker.
const REGIONAL_MARKER_RADIUS_PX: f32 = 2.1;
/// Screen-space logical radius of a Town flat pinpoint marker.
const TOWN_MARKER_RADIUS_PX: f32 = 1.5;

/// Base visual line widths (pixels at 1x global scale) for M2 roads, M3a waterways, and M4 borders.
/// The GPU road shader smoothly widens tiers with zoom (`view_px_per_rad`).
const ROAD_TRUNK_CASING_WIDTH_PX: f32 = 2.3;
const ROAD_TRUNK_CORE_WIDTH_PX: f32 = 1.15;
const ROAD_REGIONAL_WIDTH_PX: f32 = 0.9;
const ROAD_LOCAL_WIDTH_PX: f32 = 0.65;
const WATERWAY_SEA_MAJOR_CASING_WIDTH_PX: f32 = 2.4;
const WATERWAY_SEA_MAJOR_WIDTH_PX: f32 = 1.25;
const WATERWAY_SEA_MINOR_WIDTH_PX: f32 = 0.85;
const WATERWAY_RIVER_CASING_WIDTH_PX: f32 = 2.0;
const WATERWAY_RIVER_WIDTH_PX: f32 = 1.1;
const POLITY_BORDER_CASING_WIDTH_PX: f32 = 3.8;
const POLITY_BORDER_CORE_WIDTH_PX: f32 = 1.95;
const FRONTIER_BORDER_WIDTH_PX: f32 = 1.45;

/// Physical screen scale (pixels per radian) where `Town` markers reach full opacity.
/// Matches the end of the `fs_marker` town fade in `assets/shaders/spherical_field.wgsl`;
/// town name labels appear from this scale so labels never outrun their faded symbols.
pub const TOWN_MARKER_FULL_OPACITY_PX_PER_RAD: f64 = 560.0;

/// Returns the physical-pixel billboard radius of a settlement marker (shared by GPU markers
/// and label collision boxes).
pub const fn settlement_marker_radius_px(tier: SettlementTier, is_capital: bool) -> f32 {
    if is_capital {
        return CAPITAL_MARKER_RADIUS_PX;
    }
    match tier {
        SettlementTier::Metropolis => METRO_MARKER_RADIUS_PX,
        SettlementTier::RegionalCenter => REGIONAL_MARKER_RADIUS_PX,
        SettlementTier::Town => TOWN_MARKER_RADIUS_PX,
    }
}

/// Physical screen scale (pixels per radian) where `Local` feeder roads begin fading in.
/// Shared between CPU screen-space picking and `assets/shaders/spherical_field.wgsl`.
pub const ROAD_LOCAL_FADE_START_PX_PER_RAD: f64 = 340.0;

/// Physical screen scale (pixels per radian) where `SeaMinor` feeder sea lanes begin fading in.
/// Shared between CPU screen-space picking and `assets/shaders/spherical_field.wgsl`.
pub const WATERWAY_SEA_MINOR_FADE_START_PX_PER_RAD: f64 = 280.0;

/// Returns whether a route of `tier` is visible (and therefore pickable) at the active
/// screen scale `px_per_rad`. Matches the WGSL road/waterway LOD thresholds so click
/// picking and rendered display stay strictly same-source.
pub fn human_route_visible_at_px_per_rad(tier: RouteTier, px_per_rad: f64) -> bool {
    match tier {
        RouteTier::Trunk | RouteTier::Regional | RouteTier::SeaMajor | RouteTier::River => true,
        RouteTier::Local => px_per_rad >= ROAD_LOCAL_FADE_START_PX_PER_RAD,
        RouteTier::SeaMinor => px_per_rad >= WATERWAY_SEA_MINOR_FADE_START_PX_PER_RAD,
    }
}

/// Route tier discriminator passed through GPU instance `kind` for shader-side LOD fade,
/// dashed waterway SDF styling, and zoom-responsive stroke widening.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum HumanRoadLodTier {
    /// `Trunk` dark outer casing (always visible, widens smoothly on zoom).
    TrunkCasing = 0,
    /// `Trunk` bright amber-gold core (always visible, widens smoothly on zoom).
    TrunkCore = 1,
    /// `Regional` terracotta corridor (subordinate at global view, full opacity on zoom).
    Regional = 2,
    /// `Local` muted umber feeder road (hidden at global view, fades in above `ROAD_LOCAL_FADE_START_PX_PER_RAD`).
    Local = 3,
    /// M3a `SeaMajor` trunk maritime lane (always visible, continuous nautical dashes).
    SeaMajor = 4,
    /// M3a `SeaMinor` coastal/island feeder sea lane (zoom-revealed dashed maritime line).
    SeaMinor = 5,
    /// M3a `River` navigable inland river/lake waterway (fine turquoise-teal dashes).
    River = 6,
    /// M4 international border separating two sovereign polities (always visible solid stroke).
    PolityBorder = 7,
    /// M4 state-to-tribal frontier border (always visible dashed stroke).
    FrontierBorder = 8,
}

/// Angular normal offset (~8 km on Earth) pushing road control points slightly
/// beside river centerlines when sharing a canonical edge (spec §5.1 #2).
const RIVER_ROAD_OFFSET_RAD: f64 = 8_000.0 / 6_371_000.0;
/// Refine source hops before rounding the selected route.
const ROAD_REFINEMENT_LEVELS: usize = 3;
/// Number of anchored spherical Chaikin smoothing passes for maritime sea lanes (Chaikin 1974).
const SEA_CHAIKIN_ITERATIONS: usize = 3;
/// Half-width of the presentation corridor as a fraction of the local arc.
const ROAD_CORRIDOR_FRACTION: f64 = 0.25;
/// Bisection steps for exact `±π` central-meridian seam splitting.
const SEAM_BISECTION_STEPS: usize = 40;

/// Shape discriminator shared between presentation and the GPU marker shader.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum HumanMarkerShape {
    /// Strategic mountain-pass diamond marker (M1).
    PassDiamond = 0,
    /// Major metropolis concentric double-ring emblem (M2).
    MetropolisDoubleRing = 1,
    /// Secondary regional center solid bordered circle (M2).
    RegionalCenterDot = 2,
    /// Local town soft dot with shader-side zoom fade (M2).
    TownDot = 3,
    /// Sovereign polity capital flat circled-dot emblem (M4, Azgaar FMG style).
    CapitalStar = 4,
}

/// One projected 2D map marker ready for GPU upload.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HumanMapMarker {
    /// Projected 2D map coordinates.
    pub position: [f32; 2],
    /// Billboard half-extent in pixels.
    pub radius_px: f32,
    /// Linear-space interior fill color.
    pub fill_color: [f32; 4],
    /// Linear-space border outline color.
    pub outline_color: [f32; 4],
    /// Marker shape discriminator.
    pub shape: HumanMarkerShape,
}

/// One 3D globe marker ready for GPU upload.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HumanGlobeMarker {
    /// Unit direction on the sphere.
    pub position: [f32; 3],
    /// Billboard half-extent in pixels.
    pub radius_px: f32,
    /// Linear-space interior fill color.
    pub fill_color: [f32; 4],
    /// Linear-space border outline color.
    pub outline_color: [f32; 4],
    /// Marker shape discriminator.
    pub shape: HumanMarkerShape,
}

/// One projected 2D road or waterway segment ready for GPU upload.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HumanMapRoadSegment {
    /// Projected 2D start point.
    pub start: [f32; 2],
    /// Projected 2D end point.
    pub end: [f32; 2],
    /// Linear-space RGBA color.
    pub color: [f32; 4],
    /// Base stroke width in physical pixels at 1x global scale.
    pub width_px: f32,
    /// Route tier discriminator driving shader-side zoom LOD, width scaling, and dashes.
    pub lod_tier: HumanRoadLodTier,
    /// Cumulative spherical arc length (radians) at the start of this sub-segment for seamless dashes.
    pub arc_start_rad: f32,
}

/// One 3D globe road or waterway segment ready for GPU upload.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HumanGlobeRoadSegment {
    /// Unit direction of the start point on the sphere.
    pub start: [f32; 3],
    /// Unit direction of the end point on the sphere.
    pub end: [f32; 3],
    /// Linear-space RGBA color.
    pub color: [f32; 4],
    /// Base stroke width in physical pixels at 1x global scale.
    pub width_px: f32,
    /// Route tier discriminator driving shader-side zoom LOD, width scaling, and dashes.
    pub lod_tier: HumanRoadLodTier,
    /// Cumulative spherical arc length (radians) at the start of this sub-segment for seamless dashes.
    pub arc_start_rad: f32,
}

/// One smoothed 3D spherical polyline for a published compressed route segment.
#[derive(Debug, Clone, PartialEq)]
pub struct PreparedHumanRoutePolyline {
    /// Authoritative compressed route segment ID.
    pub id: RouteSegmentId,
    /// Road tier for styling and picking diagnostics.
    pub tier: RouteTier,
    /// Ordered unit directions along the smoothed spherical polyline.
    pub points: Vec<UnitVector3>,
}

/// One resolved 3D dry-land anchor for a published settlement.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PreparedSettlementAnchor {
    /// Authoritative settlement ID.
    pub id: SettlementId,
    /// Authoritative cell hosting this settlement.
    pub cell: CellId,
    /// Settlement tier for symbol styling.
    pub tier: SettlementTier,
    /// Whether this settlement serves as an M4 sovereign polity capital.
    pub is_capital: bool,
    /// Resolved dry-land unit direction on the sphere.
    pub direction: UnitVector3,
}

/// One smoothed 3D spherical polyline along M4 polity or frontier borders.
#[derive(Debug, Clone, PartialEq)]
struct PreparedBorderPolyline {
    is_international: bool,
    points: Vec<UnitVector3>,
}

/// One resolved 3D dry-land anchor for a published mountain pass.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PreparedPassAnchor {
    /// Authoritative pass cell ID.
    pub cell: CellId,
    /// Resolved dry-land unit direction on the sphere.
    pub direction: UnitVector3,
}

/// Projection-independent 3D spherical presentation geometry for M1 passes,
/// M2/M3a settlements & smoothed routes, and M4 political borders, built once per published world.
#[derive(Debug, Clone, PartialEq)]
pub struct PreparedHumanGlobeGeometry {
    passes: Vec<PreparedPassAnchor>,
    settlements: Vec<PreparedSettlementAnchor>,
    routes: Vec<PreparedHumanRoutePolyline>,
    borders: Vec<PreparedBorderPolyline>,
}

/// Projection-ready GPU primitives for borders, roads, waterways, settlements, and mountain passes.
#[derive(Debug, Clone, Default)]
pub struct PreparedHumanGpuPrimitives {
    /// Ordered 2D M4 political border segments (`FrontierBorder` -> `PolityBorder` casing -> core).
    pub map_borders: Vec<HumanMapRoadSegment>,
    /// Ordered 3D M4 political border segments (`FrontierBorder` -> `PolityBorder` casing -> core).
    pub globe_borders: Vec<HumanGlobeRoadSegment>,
    /// Ordered 2D overland road segments (`Trunk` casing -> `Local` -> `Regional` -> `Trunk` core).
    pub map_roads: Vec<HumanMapRoadSegment>,
    /// Ordered 3D overland road segments (`Trunk` casing -> `Local` -> `Regional` -> `Trunk` core).
    pub globe_roads: Vec<HumanGlobeRoadSegment>,
    /// Ordered 2D M3a waterborne route segments (`SeaMinor` -> `River` -> `SeaMajor`).
    pub map_waterways: Vec<HumanMapRoadSegment>,
    /// Ordered 3D M3a waterborne route segments (`SeaMinor` -> `River` -> `SeaMajor`).
    pub globe_waterways: Vec<HumanGlobeRoadSegment>,
    /// Ordered 2D settlement markers (`Town` -> `RegionalCenter` -> `Metropolis`).
    pub map_settlements: Vec<HumanMapMarker>,
    /// Ordered 3D settlement markers (`Town` -> `RegionalCenter` -> `Metropolis`).
    pub globe_settlements: Vec<HumanGlobeMarker>,
    /// 2D mountain-pass diamond markers.
    pub map_passes: Vec<HumanMapMarker>,
    /// 3D mountain-pass diamond markers.
    pub globe_passes: Vec<HumanGlobeMarker>,
}

impl PreparedHumanGlobeGeometry {
    /// Builds projection-independent dry anchors and terrain-guided routes with
    /// local shoreline checks. The prepared polylines also serve road picking.
    pub fn build(
        atlas: &AtlasTerrainSnapshot,
        habitat: &HabitatSnapshot,
        civilization: &CivilizationSnapshot,
        settlement_routes: &SettlementRouteSnapshot,
    ) -> Self {
        let surface = atlas.surface();
        let cells = surface.cells();
        let edges = surface.edges();
        let land_ocean = atlas.fields().land_ocean();

        // 1. Partition unique cells into land cells (dry anchors) vs ocean cells (wet ocean anchors).
        let mut unique_land_cells: Vec<CellId> = Vec::new();
        let mut land_cell_to_slot: HashMap<u32, usize> = HashMap::new();
        let mut unique_ocean_cells: Vec<CellId> = Vec::new();
        let mut ocean_cell_to_slot: HashMap<u32, usize> = HashMap::new();
        let mut intern = |cell: CellId| {
            let raw = cell.raw();
            if land_ocean.get(raw as usize) == Some(LandOceanKind::Ocean) {
                if let std::collections::hash_map::Entry::Vacant(e) = ocean_cell_to_slot.entry(raw)
                {
                    let slot = unique_ocean_cells.len();
                    e.insert(slot);
                    unique_ocean_cells.push(cell);
                }
            } else if let std::collections::hash_map::Entry::Vacant(e) =
                land_cell_to_slot.entry(raw)
            {
                let slot = unique_land_cells.len();
                e.insert(slot);
                unique_land_cells.push(cell);
            }
        };
        for pass in habitat.mountain_passes() {
            intern(pass.cell);
        }
        for settlement in settlement_routes.settlements() {
            intern(settlement.cell);
        }
        for route in settlement_routes.routes() {
            for &cell in &route.cells {
                intern(cell);
            }
        }

        let resolved_land = resolve_dry_anchors(atlas, &unique_land_cells);
        let resolved_ocean = resolve_wet_ocean_anchors(atlas, &unique_ocean_cells);
        let anchor_of = |cell: CellId| -> [f64; 3] {
            let raw = cell.raw();
            if let Some(&slot) = land_cell_to_slot.get(&raw) {
                resolved_land[slot]
            } else if let Some(&slot) = ocean_cell_to_slot.get(&raw) {
                resolved_ocean[slot]
            } else {
                cells[raw as usize].site.components()
            }
        };

        // 2. Build pass & settlement anchors.
        let passes: Vec<PreparedPassAnchor> = habitat
            .mountain_passes()
            .iter()
            .filter_map(|pass| {
                let p = anchor_of(pass.cell);
                UnitVector3::new(p[0], p[1], p[2])
                    .ok()
                    .map(|direction| PreparedPassAnchor {
                        cell: pass.cell,
                        direction,
                    })
            })
            .collect();

        let settlements: Vec<PreparedSettlementAnchor> = settlement_routes
            .settlements()
            .iter()
            .filter_map(|s| {
                let p = anchor_of(s.cell);
                UnitVector3::new(p[0], p[1], p[2])
                    .ok()
                    .map(|direction| PreparedSettlementAnchor {
                        id: s.id,
                        cell: s.cell,
                        tier: s.tier,
                        is_capital: s.is_capital,
                        direction,
                    })
            })
            .collect();

        // 3. Identify river edges so roads sharing a river edge get a subtle visual offset.
        let mut river_edges: HashSet<EdgeId> = HashSet::new();
        for reach in atlas.rivers() {
            let u = reach.from_cell as usize;
            let v = reach.to_cell as usize;
            if u < cells.len() && v < cells.len() {
                for &eid in &cells[u].boundary_edges {
                    let e = &edges[eid.raw() as usize];
                    let other = if e.cells[0].raw() as usize == u {
                        e.cells[1].raw() as usize
                    } else {
                        e.cells[0].raw() as usize
                    };
                    if other == v {
                        river_edges.insert(eid);
                        break;
                    }
                }
            }
        }

        // 4. Construct smooth polylines:
        //    - Overland roads use fine-bed terrain corridor refinement + dry-checked Chaikin.
        //    - Sea & navigable-river waterways use anchored spherical Chaikin (with open-water
        //      headland dry-dip check on sea lanes).
        let radius_km = surface.radius().get() / 1000.0;
        let mut sampler = atlas.fine_sampler();
        let mut water_kind_at = |direction| {
            sampler
                .located_surface(direction)
                .ok()
                .map(|sample| (atlas.located_water_kind(&sample), sample.bed_elevation_m))
        };
        let routes: Vec<PreparedHumanRoutePolyline> = settlement_routes
            .routes()
            .iter()
            .map(|route| {
                let points: Vec<[f64; 3]> = if route.tier.is_land() {
                    let mut dry_bed = |direction| {
                        let (kind, bed_m) = water_kind_at(direction)?;
                        (kind == SurfaceWaterKind::DryLand).then_some(bed_m)
                    };
                    let anchors = route
                        .cells
                        .iter()
                        .enumerate()
                        .map(|(i, &cell)| {
                            let direction = anchor_of(cell);
                            // Shift interior controls beside river edges where the offset is dry.
                            if i > 0
                                && i + 1 < route.cells.len()
                                && (river_edges.contains(&route.edges[i - 1])
                                    || river_edges.contains(&route.edges[i]))
                            {
                                let tangent = normalize3(sub3(
                                    anchor_of(route.cells[i + 1]),
                                    anchor_of(route.cells[i - 1]),
                                ));
                                let normal = normalize3(cross3(direction, tangent));
                                let beside = normalize3(add3(
                                    direction,
                                    scale3(normal, RIVER_ROAD_OFFSET_RAD),
                                ));
                                if let Some(bed_m) = dry_bed(beside) {
                                    return RoadControl {
                                        direction: beside,
                                        bed_m: Some(bed_m),
                                    };
                                }
                            }
                            RoadControl {
                                direction,
                                bed_m: dry_bed(direction),
                            }
                        })
                        .collect();
                    let mut pts = refine_road_controls(anchors, radius_km, &mut dry_bed);
                    for _ in 0..2 {
                        pts = anchored_chaikin_pass(&pts, |prev, cut| {
                            dry_bed(cut).is_some() && dry_bed(normalize3(add3(prev, cut))).is_some()
                        });
                    }
                    pts
                } else {
                    let base_pts: Vec<[f64; 3]> =
                        route.cells.iter().map(|&c| anchor_of(c)).collect();
                    let smooth_iters = if route.tier == RouteTier::River {
                        2
                    } else {
                        SEA_CHAIKIN_ITERATIONS
                    };
                    let smooth = anchored_spherical_chaikin(&base_pts, smooth_iters);
                    if route.tier.is_sea() && smooth.len() > 4 {
                        let any_dry = smooth[2..(smooth.len() - 2)].iter().any(|&pt| {
                            water_kind_at(pt)
                                .is_some_and(|(kind, _)| kind == SurfaceWaterKind::DryLand)
                        });
                        if any_dry {
                            base_pts
                        } else {
                            smooth
                        }
                    } else {
                        smooth
                    }
                };
                PreparedHumanRoutePolyline {
                    id: route.id,
                    tier: route.tier,
                    points: points
                        .into_iter()
                        .map(UnitVector3::from_verified_unit_components)
                        .collect(),
                }
            })
            .collect();

        let borders = build_polity_border_polylines(atlas, civilization);

        Self {
            passes,
            settlements,
            routes,
            borders,
        }
    }

    /// Returns resolved 3D pass anchors for rendering and same-source picking.
    pub fn passes(&self) -> &[PreparedPassAnchor] {
        &self.passes
    }

    /// Returns resolved 3D settlement anchors for rendering and same-source picking.
    pub fn settlements(&self) -> &[PreparedSettlementAnchor] {
        &self.settlements
    }

    /// Returns smoothed 3D route polylines for rendering and same-source picking.
    pub fn routes(&self) -> &[PreparedHumanRoutePolyline] {
        &self.routes
    }

    /// Projects the 3D human geometry into layered 2D map and 3D globe GPU primitives
    /// for `projection`, with true `±π` central-meridian seam splitting on 2D roads.
    pub fn project_for_view(&self, projection: SphericalProjection) -> PreparedHumanGpuPrimitives {
        let mut out = PreparedHumanGpuPrimitives::default();

        // 0. M4 Political & Frontier Borders (chained Voronoi dual edges with exact ±π seam split).
        let emit_border_layer =
            |international: bool,
             lod_tier: HumanRoadLodTier,
             color: [f32; 4],
             width_px: f32,
             map_dst: &mut Vec<HumanMapRoadSegment>,
             globe_dst: &mut Vec<HumanGlobeRoadSegment>| {
                for poly in &self.borders {
                    if poly.is_international != international || poly.points.len() < 2 {
                        continue;
                    }
                    let mut arc_rad = 0.0_f64;
                    for pair in poly.points.windows(2) {
                        let a = pair[0];
                        let b = pair[1];
                        let step_rad = central_angle(a, b);
                        let ac = a.components();
                        let bc = b.components();
                        globe_dst.push(HumanGlobeRoadSegment {
                            start: [ac[0] as f32, ac[1] as f32, ac[2] as f32],
                            end: [bc[0] as f32, bc[1] as f32, bc[2] as f32],
                            color,
                            width_px,
                            lod_tier,
                            arc_start_rad: arc_rad as f32,
                        });
                        let split = project_spherical_arc_split_at_seam(projection, a, b);
                        let split_count = split.len();
                        for (idx, [p0, p1]) in split.into_iter().enumerate() {
                            let phase = if split_count == 2 && idx == 1 {
                                arc_rad + 0.5 * step_rad
                            } else {
                                arc_rad
                            };
                            map_dst.push(HumanMapRoadSegment {
                                start: p0,
                                end: p1,
                                color,
                                width_px,
                                lod_tier,
                                arc_start_rad: phase as f32,
                            });
                        }
                        arc_rad += step_rad;
                    }
                }
            };
        emit_border_layer(
            false,
            HumanRoadLodTier::FrontierBorder,
            FRONTIER_BORDER_LINEAR,
            FRONTIER_BORDER_WIDTH_PX,
            &mut out.map_borders,
            &mut out.globe_borders,
        );
        emit_border_layer(
            true,
            HumanRoadLodTier::PolityBorder,
            POLITY_BORDER_CASING_LINEAR,
            POLITY_BORDER_CASING_WIDTH_PX,
            &mut out.map_borders,
            &mut out.globe_borders,
        );
        emit_border_layer(
            true,
            HumanRoadLodTier::PolityBorder,
            POLITY_BORDER_CORE_LINEAR,
            POLITY_BORDER_CORE_WIDTH_PX,
            &mut out.map_borders,
            &mut out.globe_borders,
        );

        // 1. Roads & Waterways: layered draw order with cumulative arc phase for seamless dashes.
        let emit_route_layer =
            |tier_filter: RouteTier,
             lod_tier: HumanRoadLodTier,
             color: [f32; 4],
             width_px: f32,
             map_dst: &mut Vec<HumanMapRoadSegment>,
             globe_dst: &mut Vec<HumanGlobeRoadSegment>| {
                for poly in &self.routes {
                    if poly.tier != tier_filter || poly.points.len() < 2 {
                        continue;
                    }
                    let mut arc_rad = 0.0_f64;
                    for pair in poly.points.windows(2) {
                        let a = pair[0];
                        let b = pair[1];
                        let step_rad = central_angle(a, b);
                        let ac = a.components();
                        let bc = b.components();
                        globe_dst.push(HumanGlobeRoadSegment {
                            start: [ac[0] as f32, ac[1] as f32, ac[2] as f32],
                            end: [bc[0] as f32, bc[1] as f32, bc[2] as f32],
                            color,
                            width_px,
                            lod_tier,
                            arc_start_rad: arc_rad as f32,
                        });
                        let split = project_spherical_arc_split_at_seam(projection, a, b);
                        let split_count = split.len();
                        for (idx, [p0, p1]) in split.into_iter().enumerate() {
                            let phase = if split_count == 2 && idx == 1 {
                                arc_rad + 0.5 * step_rad
                            } else {
                                arc_rad
                            };
                            map_dst.push(HumanMapRoadSegment {
                                start: p0,
                                end: p1,
                                color,
                                width_px,
                                lod_tier,
                                arc_start_rad: phase as f32,
                            });
                        }
                        arc_rad += step_rad;
                    }
                }
            };

        emit_route_layer(
            RouteTier::Trunk,
            HumanRoadLodTier::TrunkCasing,
            ROAD_TRUNK_CASING_LINEAR,
            ROAD_TRUNK_CASING_WIDTH_PX,
            &mut out.map_roads,
            &mut out.globe_roads,
        );
        emit_route_layer(
            RouteTier::Local,
            HumanRoadLodTier::Local,
            ROAD_LOCAL_CORE_LINEAR,
            ROAD_LOCAL_WIDTH_PX,
            &mut out.map_roads,
            &mut out.globe_roads,
        );
        emit_route_layer(
            RouteTier::Regional,
            HumanRoadLodTier::Regional,
            ROAD_REGIONAL_CORE_LINEAR,
            ROAD_REGIONAL_WIDTH_PX,
            &mut out.map_roads,
            &mut out.globe_roads,
        );
        emit_route_layer(
            RouteTier::Trunk,
            HumanRoadLodTier::TrunkCore,
            ROAD_TRUNK_CORE_LINEAR,
            ROAD_TRUNK_CORE_WIDTH_PX,
            &mut out.map_roads,
            &mut out.globe_roads,
        );

        // M3a waterways: draw order SeaMajor casing -> SeaMinor -> River casing -> River core -> SeaMajor core.
        emit_route_layer(
            RouteTier::SeaMajor,
            HumanRoadLodTier::SeaMajor,
            WATERWAY_SEA_CASING_LINEAR,
            WATERWAY_SEA_MAJOR_CASING_WIDTH_PX,
            &mut out.map_waterways,
            &mut out.globe_waterways,
        );
        emit_route_layer(
            RouteTier::SeaMinor,
            HumanRoadLodTier::SeaMinor,
            WATERWAY_SEA_MINOR_LINEAR,
            WATERWAY_SEA_MINOR_WIDTH_PX,
            &mut out.map_waterways,
            &mut out.globe_waterways,
        );
        emit_route_layer(
            RouteTier::River,
            HumanRoadLodTier::River,
            WATERWAY_RIVER_CASING_LINEAR,
            WATERWAY_RIVER_CASING_WIDTH_PX,
            &mut out.map_waterways,
            &mut out.globe_waterways,
        );
        emit_route_layer(
            RouteTier::River,
            HumanRoadLodTier::River,
            WATERWAY_RIVER_LINEAR,
            WATERWAY_RIVER_WIDTH_PX,
            &mut out.map_waterways,
            &mut out.globe_waterways,
        );
        emit_route_layer(
            RouteTier::SeaMajor,
            HumanRoadLodTier::SeaMajor,
            WATERWAY_SEA_MAJOR_LINEAR,
            WATERWAY_SEA_MAJOR_WIDTH_PX,
            &mut out.map_waterways,
            &mut out.globe_waterways,
        );

        // 2. Settlements: draw order Town -> RegionalCenter -> Metropolis -> Capital so capitals sit on top.
        for tier_order in [
            SettlementTier::Town,
            SettlementTier::RegionalCenter,
            SettlementTier::Metropolis,
        ] {
            let radius_px = settlement_marker_radius_px(tier_order, false);
            let (fill_color, outline_color, shape) = match tier_order {
                SettlementTier::Metropolis => (
                    SETTLEMENT_METRO_FILL_LINEAR,
                    SETTLEMENT_METRO_OUTLINE_LINEAR,
                    HumanMarkerShape::MetropolisDoubleRing,
                ),
                SettlementTier::RegionalCenter => (
                    SETTLEMENT_REGIONAL_FILL_LINEAR,
                    SETTLEMENT_REGIONAL_OUTLINE_LINEAR,
                    HumanMarkerShape::RegionalCenterDot,
                ),
                SettlementTier::Town => (
                    SETTLEMENT_TOWN_FILL_LINEAR,
                    SETTLEMENT_TOWN_OUTLINE_LINEAR,
                    HumanMarkerShape::TownDot,
                ),
            };
            for s in &self.settlements {
                if s.is_capital || s.tier != tier_order {
                    continue;
                }
                let dc = s.direction.components();
                out.globe_settlements.push(HumanGlobeMarker {
                    position: [dc[0] as f32, dc[1] as f32, dc[2] as f32],
                    radius_px,
                    fill_color,
                    outline_color,
                    shape,
                });
                if let Some(projected) = project_unit_direction(projection, dc) {
                    out.map_settlements.push(HumanMapMarker {
                        position: [projected[0] as f32, projected[1] as f32],
                        radius_px,
                        fill_color,
                        outline_color,
                        shape,
                    });
                }
            }
        }
        for s in &self.settlements {
            if !s.is_capital {
                continue;
            }
            let dc = s.direction.components();
            out.globe_settlements.push(HumanGlobeMarker {
                position: [dc[0] as f32, dc[1] as f32, dc[2] as f32],
                radius_px: CAPITAL_MARKER_RADIUS_PX,
                fill_color: SETTLEMENT_CAPITAL_FILL_LINEAR,
                outline_color: SETTLEMENT_CAPITAL_OUTLINE_LINEAR,
                shape: HumanMarkerShape::CapitalStar,
            });
            if let Some(projected) = project_unit_direction(projection, dc) {
                out.map_settlements.push(HumanMapMarker {
                    position: [projected[0] as f32, projected[1] as f32],
                    radius_px: CAPITAL_MARKER_RADIUS_PX,
                    fill_color: SETTLEMENT_CAPITAL_FILL_LINEAR,
                    outline_color: SETTLEMENT_CAPITAL_OUTLINE_LINEAR,
                    shape: HumanMarkerShape::CapitalStar,
                });
            }
        }

        // 3. Mountain passes (M1).
        for pass in &self.passes {
            let dc = pass.direction.components();
            out.globe_passes.push(HumanGlobeMarker {
                position: [dc[0] as f32, dc[1] as f32, dc[2] as f32],
                radius_px: PASS_MARKER_RADIUS_PX,
                fill_color: PASS_MARKER_FILL_LINEAR,
                outline_color: PASS_MARKER_OUTLINE_LINEAR,
                shape: HumanMarkerShape::PassDiamond,
            });
            if let Some(projected) = project_unit_direction(projection, dc) {
                out.map_passes.push(HumanMapMarker {
                    position: [projected[0] as f32, projected[1] as f32],
                    radius_px: PASS_MARKER_RADIUS_PX,
                    fill_color: PASS_MARKER_FILL_LINEAR,
                    outline_color: PASS_MARKER_OUTLINE_LINEAR,
                    shape: HumanMarkerShape::PassDiamond,
                });
            }
        }

        out
    }
}

/// Prepares projected 2D map markers and 3D globe markers for all M1 mountain passes.
pub fn prepare_pass_markers(
    atlas: &AtlasTerrainSnapshot,
    habitat: &HabitatSnapshot,
    projection: SphericalProjection,
) -> (Vec<HumanMapMarker>, Vec<HumanGlobeMarker>) {
    let passes = habitat.mountain_passes();
    if passes.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let cell_ids: Vec<CellId> = passes.iter().map(|pass| pass.cell).collect();
    let anchors = resolve_dry_anchors(atlas, &cell_ids);

    let mut map_markers = Vec::with_capacity(anchors.len());
    let mut globe_markers = Vec::with_capacity(anchors.len());
    for anchor in anchors {
        globe_markers.push(HumanGlobeMarker {
            position: [anchor[0] as f32, anchor[1] as f32, anchor[2] as f32],
            radius_px: PASS_MARKER_RADIUS_PX,
            fill_color: PASS_MARKER_FILL_LINEAR,
            outline_color: PASS_MARKER_OUTLINE_LINEAR,
            shape: HumanMarkerShape::PassDiamond,
        });
        if let Some(projected) = project_unit_direction(projection, anchor) {
            map_markers.push(HumanMapMarker {
                position: [projected[0] as f32, projected[1] as f32],
                radius_px: PASS_MARKER_RADIUS_PX,
                fill_color: PASS_MARKER_FILL_LINEAR,
                outline_color: PASS_MARKER_OUTLINE_LINEAR,
                shape: HumanMarkerShape::PassDiamond,
            });
        }
    }
    (map_markers, globe_markers)
}

/// Resolves deterministic dry-land unit directions for a batch of source cells.
///
/// Checks `cell.site` for every cell in one `sample_surface_batch` call, then
/// batch-checks the `ATLAS_SUPPORT_DEPTH = 2` fan-quadrature leaf centers for
/// any cell whose `site` landed in ocean or lake, selecting the dry leaf closest
/// to `cell.site`. Falls back deterministically to `cell.centroid` if none is dry.
pub fn resolve_dry_anchors(atlas: &AtlasTerrainSnapshot, cells: &[CellId]) -> Vec<[f64; 3]> {
    let surface = atlas.surface();
    let surface_cells = surface.cells();
    let vertices = surface.vertices();
    let site_dirs: Vec<[f64; 3]> = cells
        .iter()
        .map(|&id| surface_cells[id.raw() as usize].site.components())
        .collect();
    let mut anchors = site_dirs.clone();

    let Ok(site_samples) = atlas.sample_surface_batch(&site_dirs, &|| false) else {
        return anchors;
    };

    let mut wet_indices = Vec::new();
    let mut candidate_dirs = Vec::new();
    let mut candidate_ranges = Vec::new();
    for (pos, sample) in site_samples.iter().enumerate() {
        if sample.water == SurfaceWaterKind::DryLand {
            continue;
        }
        let cell = &surface_cells[cells[pos].raw() as usize];
        let start = candidate_dirs.len();
        let center = cell.centroid.components();
        let ring = &cell.boundary_vertices;
        for k in 0..ring.len() {
            let va = vertices[ring[k].raw() as usize].position.components();
            let vb = vertices[ring[(k + 1) % ring.len()].raw() as usize]
                .position
                .components();
            let mab = normalize3(add3(va, vb));
            let mca = normalize3(add3(center, va));
            let mcb = normalize3(add3(center, vb));
            for (p0, p1, p2) in [
                (center, mca, mcb),
                (mca, va, mab),
                (mcb, mab, vb),
                (mca, mab, mcb),
            ] {
                candidate_dirs.push(normalize3(add3(add3(p0, p1), p2)));
            }
        }
        wet_indices.push(pos);
        candidate_ranges.push(start..candidate_dirs.len());
    }

    if candidate_dirs.is_empty() {
        return anchors;
    }

    if let Ok(leaf_samples) = atlas.sample_surface_batch(&candidate_dirs, &|| false) {
        for (pos, range) in wet_indices.into_iter().zip(candidate_ranges) {
            let site = site_dirs[pos];
            let mut best_dot = f64::NEG_INFINITY;
            let mut best_dir = None;
            for idx in range {
                if leaf_samples[idx].water == SurfaceWaterKind::DryLand {
                    let dir = candidate_dirs[idx];
                    let d = dir[0] * site[0] + dir[1] * site[1] + dir[2] * site[2];
                    if d > best_dot {
                        best_dot = d;
                        best_dir = Some(dir);
                    }
                }
            }
            if let Some(dir) = best_dir {
                anchors[pos] = dir;
            } else {
                let cell = &surface_cells[cells[pos].raw() as usize];
                log::debug!(
                    "dry-anchor quadrature fallback found no dry leaf for cell {}; using centroid",
                    cell.id.raw()
                );
                anchors[pos] = cell.centroid.components();
            }
        }
    }

    anchors
}

/// Resolves deterministic ocean-water unit directions for ocean cells traversed by
/// M3a maritime lanes, symmetrically mirroring [`resolve_dry_anchors`] so nearshore
/// shipping lanes never visually cut across dry peninsulas.
fn resolve_wet_ocean_anchors(atlas: &AtlasTerrainSnapshot, cells: &[CellId]) -> Vec<[f64; 3]> {
    if cells.is_empty() {
        return Vec::new();
    }
    let surface = atlas.surface();
    let surface_cells = surface.cells();
    let vertices = surface.vertices();
    let site_dirs: Vec<[f64; 3]> = cells
        .iter()
        .map(|&id| surface_cells[id.raw() as usize].site.components())
        .collect();
    let mut anchors = site_dirs.clone();

    let Ok(site_samples) = atlas.sample_surface_batch(&site_dirs, &|| false) else {
        return anchors;
    };

    let mut dry_indices = Vec::new();
    let mut candidate_dirs = Vec::new();
    let mut candidate_ranges = Vec::new();
    for (pos, sample) in site_samples.iter().enumerate() {
        if sample.water == SurfaceWaterKind::Ocean {
            continue;
        }
        let cell = &surface_cells[cells[pos].raw() as usize];
        let start = candidate_dirs.len();
        let center = cell.centroid.components();
        let ring = &cell.boundary_vertices;
        for k in 0..ring.len() {
            let va = vertices[ring[k].raw() as usize].position.components();
            let vb = vertices[ring[(k + 1) % ring.len()].raw() as usize]
                .position
                .components();
            let mab = normalize3(add3(va, vb));
            let mca = normalize3(add3(center, va));
            let mcb = normalize3(add3(center, vb));
            for (p0, p1, p2) in [
                (center, mca, mcb),
                (mca, va, mab),
                (mcb, mab, vb),
                (mca, mab, mcb),
            ] {
                candidate_dirs.push(normalize3(add3(add3(p0, p1), p2)));
            }
        }
        dry_indices.push(pos);
        candidate_ranges.push(start..candidate_dirs.len());
    }

    if candidate_dirs.is_empty() {
        return anchors;
    }

    if let Ok(leaf_samples) = atlas.sample_surface_batch(&candidate_dirs, &|| false) {
        for (pos, range) in dry_indices.into_iter().zip(candidate_ranges) {
            let site = site_dirs[pos];
            let mut best_dot = f64::NEG_INFINITY;
            let mut best_dir = None;
            for idx in range {
                if leaf_samples[idx].water == SurfaceWaterKind::Ocean {
                    let dir = candidate_dirs[idx];
                    let d = dir[0] * site[0] + dir[1] * site[1] + dir[2] * site[2];
                    if d > best_dot {
                        best_dot = d;
                        best_dir = Some(dir);
                    }
                }
            }
            if let Some(dir) = best_dir {
                anchors[pos] = dir;
            }
        }
    }

    anchors
}

/// Extracts M4 international and frontier borders along Voronoi dual edges, chains connected
/// arcs between triple-junctions/coasts, and applies 1-pass anchored spherical Chaikin smoothing
/// so political frontiers read cleanly without separating at triple junctions.
fn build_polity_border_polylines(
    atlas: &AtlasTerrainSnapshot,
    civilization: &CivilizationSnapshot,
) -> Vec<PreparedBorderPolyline> {
    if civilization.mode() != HumanGeographyMode::Civilization {
        return Vec::new();
    }
    let surface = atlas.surface();
    let edges = surface.edges();
    let vertices = surface.vertices();
    let cell_polity = civilization.cell_polity();
    let cell_region = civilization.cell_region();

    let mut out = Vec::new();
    for is_international in [false, true] {
        let mut border_edges: Vec<(usize, usize)> = Vec::new();
        let mut adj: HashMap<usize, Vec<(usize, usize)>> = HashMap::new();
        for edge in edges {
            let u = edge.cells[0].raw() as usize;
            let v = edge.cells[1].raw() as usize;
            let pu = cell_polity[u];
            let pv = cell_polity[v];
            let matches = if is_international {
                matches!((pu, pv), (Some(a), Some(b)) if a != b)
            } else {
                pu.is_some() != pv.is_some() && cell_region[u].is_some() && cell_region[v].is_some()
            };
            if !matches {
                continue;
            }
            let va = edge.vertices[0].raw() as usize;
            let vb = edge.vertices[1].raw() as usize;
            let ei = border_edges.len();
            border_edges.push((va, vb));
            adj.entry(va).or_default().push((vb, ei));
            adj.entry(vb).or_default().push((va, ei));
        }
        if border_edges.is_empty() {
            continue;
        }
        for list in adj.values_mut() {
            list.sort_unstable_by_key(|&(_, ei)| ei);
        }
        let mut used = vec![false; border_edges.len()];
        let mut anchors: Vec<usize> = adj
            .iter()
            .filter_map(|(&v, list)| (list.len() != 2).then_some(v))
            .collect();
        anchors.sort_unstable();

        let trace_chain = |used: &mut [bool], start_v: usize, first_nb: usize, first_ei: usize| {
            used[first_ei] = true;
            let mut chain_verts = vec![start_v, first_nb];
            let mut cur = first_nb;
            loop {
                let list = &adj[&cur];
                if list.len() != 2 || cur == start_v {
                    break;
                }
                let next_opt = list.iter().copied().find(|&(_, ei)| !used[ei]);
                let Some((nxt, ei)) = next_opt else {
                    break;
                };
                used[ei] = true;
                chain_verts.push(nxt);
                cur = nxt;
            }
            let raw: Vec<[f64; 3]> = chain_verts
                .into_iter()
                .map(|vi| vertices[vi].position.components())
                .collect();
            let smooth = anchored_spherical_chaikin(&raw, 1);
            let points: Vec<UnitVector3> = smooth
                .into_iter()
                .filter_map(|p| UnitVector3::new(p[0], p[1], p[2]).ok())
                .collect();
            if points.len() >= 2 {
                Some(PreparedBorderPolyline {
                    is_international,
                    points,
                })
            } else {
                None
            }
        };

        for &a in &anchors {
            let nbs = adj[&a].clone();
            for (nb, ei) in nbs {
                if !used[ei] {
                    if let Some(poly) = trace_chain(&mut used, a, nb, ei) {
                        out.push(poly);
                    }
                }
            }
        }
        // Trace any closed pure-degree-2 enclave rings.
        for (ei, &(va, vb)) in border_edges.iter().enumerate() {
            if !used[ei] {
                if let Some(poly) = trace_chain(&mut used, va, vb, ei) {
                    out.push(poly);
                }
            }
        }
    }
    out
}

#[derive(Clone, Copy)]
struct RoadControl {
    direction: [f64; 3],
    bed_m: Option<f64>,
}

fn refine_road_controls(
    mut controls: Vec<RoadControl>,
    radius_km: f64,
    dry_bed: &mut impl FnMut([f64; 3]) -> Option<f64>,
) -> Vec<[f64; 3]> {
    const CANDIDATES: [f64; 5] = [0.0, -0.5, 0.5, -1.0, 1.0];
    const DETOUR_CANDIDATES: [f64; 4] = [-1.5, 1.5, -2.0, 2.0];
    const WET_LEG_COST_KM: f64 = 10_000.0;
    let last = *controls.last().expect("a route has an end anchor");
    let mut next = Vec::new();
    for _ in 0..ROAD_REFINEMENT_LEVELS {
        next.clear();
        next.reserve(controls.len() * 2 - 1);
        for pair in controls.windows(2) {
            let [a, b] = [pair[0], pair[1]];
            next.push(a);
            let arc = dot(a.direction, b.direction).clamp(-1.0, 1.0).acos();
            if arc == 0.0 {
                continue;
            }
            let mid = normalize3(add3(a.direction, b.direction));
            let normal = normalize3(cross3(a.direction, b.direction));
            let corridor = ROAD_CORRIDOR_FRACTION * arc;
            let mut score_candidate = |fraction| {
                let direction = normalize3(add3(mid, scale3(normal, corridor * fraction)));
                let bed_m = dry_bed(direction)?;
                let wet_legs = [a.direction, b.direction]
                    .into_iter()
                    .filter(|&end| dry_bed(normalize3(add3(end, direction))).is_none())
                    .count();
                // Both legs have the same length on the perpendicular bisector.
                let half_km = dot(a.direction, direction).clamp(-1.0, 1.0).acos() * radius_km;
                let cost = land_route_terrain_cost_km(half_km, a.bed_m.unwrap_or(bed_m), bed_m)
                    + land_route_terrain_cost_km(half_km, bed_m, b.bed_m.unwrap_or(bed_m))
                    + wet_legs as f64 * WET_LEG_COST_KM;
                Some((
                    wet_legs != 0,
                    cost,
                    RoadControl {
                        direction,
                        bed_m: Some(bed_m),
                    },
                ))
            };
            let rank = |a: &(bool, f64, RoadControl), b: &(bool, f64, RoadControl)| {
                a.0.cmp(&b.0).then_with(|| a.1.total_cmp(&b.1))
            };
            let mut best = CANDIDATES
                .into_iter()
                .filter_map(&mut score_candidate)
                .min_by(rank);
            if best.is_none_or(|(wet, _, _)| wet) {
                best = best
                    .into_iter()
                    .chain(DETOUR_CANDIDATES.into_iter().filter_map(score_candidate))
                    .min_by(rank);
            }
            if let Some((_, _, control)) = best {
                next.push(control);
            }
        }
        next.push(last);
        std::mem::swap(&mut controls, &mut next);
    }
    controls.into_iter().map(|point| point.direction).collect()
}

/// Anchored spherical Chaikin corner-cutting (Chaikin 1974), keeping start and
/// end anchor points rigidly locked on the unit sphere.
pub fn anchored_spherical_chaikin(points: &[[f64; 3]], iterations: usize) -> Vec<[f64; 3]> {
    if points.len() <= 2 || iterations == 0 {
        return points.to_vec();
    }
    let mut output = points.to_vec();
    for _ in 0..iterations {
        output = anchored_chaikin_pass(&output, |_, _| true);
    }
    output
}

fn anchored_chaikin_pass(
    points: &[[f64; 3]],
    mut keep: impl FnMut([f64; 3], [f64; 3]) -> bool,
) -> Vec<[f64; 3]> {
    if points.len() <= 2 {
        return points.to_vec();
    }
    let mut output = Vec::with_capacity(points.len() * 2);
    output.push(points[0]);
    for pair in points.windows(2) {
        for (anchor, adjacent) in [(pair[0], pair[1]), (pair[1], pair[0])] {
            let cut = normalize3(add3(scale3(anchor, 0.75), scale3(adjacent, 0.25)));
            let point = if keep(output[output.len() - 1], cut) {
                cut
            } else {
                anchor
            };
            if output.last() != Some(&point) {
                output.push(point);
            }
        }
    }
    if output.last() != points.last() {
        output.push(points[points.len() - 1]);
    }
    output
}

/// Projects one minor spherical arc `(a, b)` into 1 or 2 planar 2D segments,
/// splitting cleanly at the `±π` central-meridian seam via bisection (spec §5.1 #3).
pub fn project_spherical_arc_split_at_seam(
    projection: SphericalProjection,
    a: UnitVector3,
    b: UnitVector3,
) -> Vec<[[f32; 2]; 2]> {
    let cm = projection.central_meridian();
    let lon_a = relative_longitude(a, cm);
    let lon_b = relative_longitude(b, cm);
    let lat_a = latitude(a);
    let lat_b = latitude(b);

    let delta = lon_b - lon_a;
    if delta.abs() <= PI {
        // Does not cross the antimeridian seam.
        let Ok(pa) = projection.forward_latitude_relative_longitude(lat_a, lon_a) else {
            return Vec::new();
        };
        let Ok(pb) = projection.forward_latitude_relative_longitude(lat_b, lon_b) else {
            return Vec::new();
        };
        return vec![[
            [pa.x() as f32, pa.y() as f32],
            [pb.x() as f32, pb.y() as f32],
        ]];
    }

    // Arc crosses the `±π` seam: unwrap `lon_b` across the seam and bisect for seam latitude.
    let (seam_side_a, unwrapped_b, seam_side_b) = if delta > PI {
        (-PI, lon_b - 2.0 * PI, PI)
    } else {
        (PI, lon_b + 2.0 * PI, -PI)
    };

    let mut lo = 0.0_f64;
    let mut hi = 1.0_f64;
    let start_is_low = lon_a < seam_side_a;
    for _ in 0..SEAM_BISECTION_STEPS {
        let mid = 0.5 * (lo + hi);
        let Some(dir) = minor_arc_dir(a, b, mid) else {
            break;
        };
        let expected = lon_a + (unwrapped_b - lon_a) * mid;
        let mid_lon = continuous_rel_lon(dir, cm, expected);
        if (mid_lon < seam_side_a) == start_is_low {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    let seam_dir = minor_arc_dir(a, b, 0.5 * (lo + hi)).unwrap_or(a);
    let seam_lat = latitude(seam_dir);

    let mut segments = Vec::with_capacity(2);
    if let (Ok(p_a), Ok(p_seam_a)) = (
        projection.forward_latitude_relative_longitude(lat_a, lon_a),
        projection.forward_latitude_relative_longitude(seam_lat, seam_side_a),
    ) {
        let seg = [
            [p_a.x() as f32, p_a.y() as f32],
            [p_seam_a.x() as f32, p_seam_a.y() as f32],
        ];
        if (seg[0][0] - seg[1][0]).hypot(seg[0][1] - seg[1][1]) > 1e-6 {
            segments.push(seg);
        }
    }
    if let (Ok(p_seam_b), Ok(p_b)) = (
        projection.forward_latitude_relative_longitude(seam_lat, seam_side_b),
        projection.forward_latitude_relative_longitude(lat_b, lon_b),
    ) {
        let seg = [
            [p_seam_b.x() as f32, p_seam_b.y() as f32],
            [p_b.x() as f32, p_b.y() as f32],
        ];
        if (seg[0][0] - seg[1][0]).hypot(seg[0][1] - seg[1][1]) > 1e-6 {
            segments.push(seg);
        }
    }
    segments
}

fn latitude(dir: UnitVector3) -> f64 {
    dir.components()[2].clamp(-1.0, 1.0).asin()
}

fn relative_longitude(dir: UnitVector3, central_meridian: f64) -> f64 {
    let [x, y, _] = dir.components();
    wrap_pi(y.atan2(x) - central_meridian)
}

fn continuous_rel_lon(dir: UnitVector3, central_meridian: f64, expected: f64) -> f64 {
    let raw = relative_longitude(dir, central_meridian);
    let turns = ((expected - raw) / (2.0 * PI)).round();
    raw + turns * 2.0 * PI
}

fn wrap_pi(mut angle: f64) -> f64 {
    while angle > PI {
        angle -= 2.0 * PI;
    }
    while angle < -PI {
        angle += 2.0 * PI;
    }
    angle
}

fn minor_arc_dir(a: UnitVector3, b: UnitVector3, t: f64) -> Option<UnitVector3> {
    let ac = a.components();
    let bc = b.components();
    UnitVector3::new(
        ac[0] * (1.0 - t) + bc[0] * t,
        ac[1] * (1.0 - t) + bc[1] * t,
        ac[2] * (1.0 - t) + bc[2] * t,
    )
    .ok()
}

fn add3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn sub3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn scale3(a: [f64; 3], s: f64) -> [f64; 3] {
    [a[0] * s, a[1] * s, a[2] * s]
}

fn cross3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn normalize3(v: [f64; 3]) -> [f64; 3] {
    let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if len > 0.0 {
        [v[0] / len, v[1] / len, v[2] / len]
    } else {
        [1.0, 0.0, 0.0]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::view::SphericalProjectionKind;

    #[test]
    fn road_refinement_widens_the_detour_when_quarter_points_hit_a_bay() {
        let ends = [-0.1_f64, 0.1].map(|a| [a.cos(), a.sin(), 0.0]);
        let mut dry = |[_, y, z]: [f64; 3]| {
            (!(0.02..0.08).contains(&y.abs()) || z.abs() >= 0.035).then_some(0.0)
        };
        let controls = ends.map(|direction| RoadControl {
            direction,
            bed_m: Some(0.0),
        });
        let refined = refine_road_controls(controls.to_vec(), 6_371.0, &mut dry);
        let detour = *refined
            .iter()
            .max_by(|a, b| a[2].abs().total_cmp(&b[2].abs()))
            .unwrap();
        assert!(detour[2].abs() > ROAD_CORRIDOR_FRACTION * 0.2);
        assert!(ends
            .into_iter()
            .all(|end| dry(normalize3(add3(end, detour))).is_some()));
    }

    #[test]
    fn antimeridian_seam_split_emits_two_clean_half_segments_at_low_and_high_latitude() {
        let proj = SphericalProjection::new(SphericalProjectionKind::EqualEarth, 0.0).unwrap();
        for lat_deg in [10.0_f64, 65.0_f64] {
            let lat = lat_deg.to_radians();
            let lon_a = 175.0_f64.to_radians();
            let lon_b = (-175.0_f64).to_radians();
            let a = UnitVector3::new(lat.cos() * lon_a.cos(), lat.cos() * lon_a.sin(), lat.sin())
                .unwrap();
            let b = UnitVector3::new(lat.cos() * lon_b.cos(), lat.cos() * lon_b.sin(), lat.sin())
                .unwrap();
            let segs = project_spherical_arc_split_at_seam(proj, a, b);
            assert_eq!(
                segs.len(),
                2,
                "arc crossing +-180 deg must split into 2 halves"
            );
            for [p0, p1] in segs {
                assert!(
                    (p0[0] - p1[0]).abs() < 0.5,
                    "split half-segment must not span across the whole map"
                );
            }
        }
    }

    #[test]
    fn anchored_chaikin_preserves_exact_endpoints() {
        let p0 = normalize3([1.0, 0.0, 0.0]);
        let p1 = normalize3([0.8, 0.6, 0.2]);
        let p2 = normalize3([0.5, 0.8, 0.3]);
        let out = anchored_spherical_chaikin(&[p0, p1, p2], 3);
        assert!(out.len() > 3);
        assert_eq!(out[0], p0);
        assert_eq!(*out.last().unwrap(), p2);
    }

    #[test]
    fn wet_road_cut_keeps_only_its_original_anchor() {
        let a = [1.0, 0.0, 0.0];
        let bend = normalize3([0.8, 0.6, 0.2]);
        let b = normalize3([0.5, 0.8, 0.3]);
        let wet_cut = normalize3(add3(scale3(a, 0.25), scale3(bend, 0.75)));
        let dry_cut = normalize3(add3(scale3(bend, 0.75), scale3(b, 0.25)));
        let points = anchored_chaikin_pass(&[a, bend, b], |_, p| p != wet_cut);
        assert!(!points.contains(&wet_cut));
        assert!(points.contains(&bend));
        assert!(points.contains(&dry_cut));
        assert_eq!(points.first().copied(), Some(a));
        assert_eq!(points.last().copied(), Some(b));
    }
}
