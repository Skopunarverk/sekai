//! Authoritative M2 data contracts for settlements, decoupled route-network inputs,
//! and tiered macro road topologies on truth layer T.
//!
//! All coordinates and topologies stay strictly on truth layer T (`CellId` / `EdgeId`);
//! curve smoothing, dry-anchor placement, and antimeridian seam splitting belong to
//! the presentation layer (`crate::view::human_overlay`).

use serde::{Deserialize, Serialize};
use thiserror::Error;

use super::constants::{HUMAN_SETTLEMENT_ROUTES_MODEL_VERSION, MAJOR_LANDMASS_MIN_CITIES};
use super::habitat::HabitatSnapshot;
use crate::world::natural::AtlasTerrainSnapshot;
use crate::world::{CellId, EdgeId};

/// Dense stable identifier of one published settlement within a [`SettlementRouteSnapshot`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct SettlementId(u32);

impl SettlementId {
    /// Creates a new settlement identifier from its dense zero-based index.
    pub const fn new(raw: u32) -> Self {
        Self(raw)
    }

    /// Returns the underlying dense zero-based index.
    pub const fn raw(self) -> u32 {
        self.0
    }
}

/// Dense stable identifier of one compressed macro route segment within a [`SettlementRouteSnapshot`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct RouteSegmentId(u32);

impl RouteSegmentId {
    /// Creates a new route-segment identifier from its dense zero-based index.
    pub const fn new(raw: u32) -> Self {
        Self(raw)
    }

    /// Returns the underlying dense zero-based index.
    pub const fn raw(self) -> u32 {
        self.0
    }
}

/// Hierarchical tier of a published settlement (spec §2.1 & §4.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum SettlementTier {
    /// Major continental hub (top ~5% globally, major landmasses only).
    Metropolis = 0,
    /// Secondary regional hub (~25% per landmass, including all non-metropolis `is_major` hubs).
    RegionalCenter = 1,
    /// Standard local town or chartered mountain-pass town.
    Town = 2,
}

/// Hierarchical tier of a published overland macro road segment (spec §2.1 & §4.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum RouteTier {
    /// Primary continental trunk highway (closed connected backbone linking all major hubs).
    Trunk = 0,
    /// Secondary regional corridor carrying substantial gravity flow.
    Regional = 1,
    /// Local feeder road connecting outlying towns.
    Local = 2,
}

/// Single-source-of-truth predicate for whether a connected traversable landmass
/// qualifies as a major landmass (spec §4.1 & §4.3).
pub const fn is_major_landmass(city_count: usize) -> bool {
    city_count >= MAJOR_LANDMASS_MIN_CITIES
}

/// Decoupled settlement seed passed into the pure spherical routing engine.
///
/// Shared between M2 geographic generation and future M4 civilization/polity
/// stages so `build_route_network` requires zero refactoring when polities arrive.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RouteCitySeed {
    /// Authoritative truth-layer-T cell hosting this settlement.
    pub cell: CellId,
    /// Total catchment habitability-area integral `W_i = sum(H_c * A_c)` in `km^2 * score`.
    pub catchment_weight: f64,
    /// Whether this settlement belongs to the Round-1 major-hub backbone set.
    pub is_major: bool,
}

/// Read-only input contract for the pure spherical route-network builder (spec §2.1).
#[derive(Debug, Clone, Copy)]
pub struct RouteNetworkInput<'a> {
    /// Ordered settlement seeds to interconnect.
    pub cities: &'a [RouteCitySeed],
    /// Per-edge static overland travel cost in km-equivalent (`f32::INFINITY` = impassable).
    pub edge_cost: &'a [f32],
    /// Per-edge major-river discharge in `m^3/s` (`0.0` = non-major-river edge; used for
    /// build-time bank-side ford costing only).
    pub major_river_edge_q: &'a [f64],
}

/// One uncompressed topological corridor produced by the pure routing engine before
/// gravity-flow classification (M2-B output -> M2-C input).
#[derive(Debug, Clone, PartialEq)]
pub struct RawRouteSegment {
    /// Dense segment identifier.
    pub id: RouteSegmentId,
    /// Ordered sequence of truth-layer-T cells along the segment (`len == edges.len() + 1`).
    pub cells: Vec<CellId>,
    /// Ordered sequence of canonical undirected edges (`len >= 1`).
    pub edges: Vec<EdgeId>,
    /// Settlement at `cells[0]`, if that anchor hosts a settlement.
    pub start_settlement: Option<SettlementId>,
    /// Settlement at `*cells.last()`, if that anchor hosts a settlement.
    pub end_settlement: Option<SettlementId>,
    /// Physical geodesic centerline length in kilometres (`sum(edge.center_distance) / 1000`).
    pub length_km: f64,
    /// Final static additive travel cost in km-equivalent (`sum(edge_cost[e])`).
    pub travel_cost_km: f64,
}

/// Output of the pure decoupled spherical routing engine `build_route_network` (spec §2.1 & §4.2).
#[derive(Debug, Clone, PartialEq)]
pub struct RouteNetwork {
    /// Boolean mask over all canonical surface edges indicating built overland roads.
    pub built_edges: Vec<bool>,
    /// Compressed anchor-to-anchor topological segments partitioning `built_edges`.
    pub segments: Vec<RawRouteSegment>,
    /// Count of parallel redundant spurs rejected by the Round-2 witness-path filter.
    pub parallel_dropped: usize,
}

/// One published settlement on truth layer T (spec §2.1 & §4.3).
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Settlement {
    /// Dense stable settlement identifier (`0..settlements.len()`).
    pub id: SettlementId,
    /// Authoritative truth-layer-T cell hosting this settlement.
    pub cell: CellId,
    /// Final one-way settlement tier.
    pub tier: SettlementTier,
    /// Dimensionless relative size index (no fabricated absolute population figure).
    pub size_index: f32,
    /// Catchment habitability-area integral `W_i` (`km^2 * score`).
    pub catchment_weight: f32,
    /// Number of incident compressed route segments touching this settlement.
    pub connectivity: u16,
    /// Brandes gravity transit centrality strictly excluding origin/destination demand at this city.
    pub traffic_centrality: f32,
    /// Whether this settlement was selected as a Round-1 continental hub.
    pub is_major_hub: bool,
    /// Whether this settlement sits on an unfrozen natural-harbor coastal cell (`sea_n == 1`).
    pub is_natural_harbor: bool,
    /// Whether this settlement coincides with an M1 mountain pass.
    pub is_pass_town: bool,
}

/// One published tiered macro road segment on truth layer T (spec §2.1 & §4.3).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RouteSegment {
    /// Dense stable segment identifier (`0..routes.len()`).
    pub id: RouteSegmentId,
    /// Final road tier (`Trunk`, `Regional`, or `Local`).
    pub tier: RouteTier,
    /// Ordered sequence of cells along the segment (`len == edges.len() + 1`).
    pub cells: Vec<CellId>,
    /// Ordered sequence of canonical undirected surface edges (`len >= 1`).
    pub edges: Vec<EdgeId>,
    /// Settlement at `cells[0]`, if any.
    pub start_settlement: Option<SettlementId>,
    /// Settlement at `*cells.last()`, if any.
    pub end_settlement: Option<SettlementId>,
    /// Physical geodesic centerline length in kilometres.
    pub length_km: f32,
    /// Final static additive travel cost in km-equivalent.
    pub travel_cost_km: f32,
    /// Brandes gravity passenger/trade flow carried by this segment.
    pub gravity_flow: f32,
}

/// Validation failures for [`SettlementRouteSnapshot`].
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum SettlementRouteValidationError {
    /// Model version does not match [`HUMAN_SETTLEMENT_ROUTES_MODEL_VERSION`].
    #[error("unsupported M2 settlement-route model version {actual} (expected {expected})")]
    UnsupportedModelVersion { expected: u32, actual: u32 },
    /// Upstream Atlas terrain fingerprint mismatch.
    #[error("M2 snapshot atlas fingerprint does not match the paired AtlasTerrainSnapshot")]
    AtlasFingerprintMismatch,
    /// Upstream M1 habitat fingerprint mismatch.
    #[error("M2 snapshot habitat fingerprint does not match the paired HabitatSnapshot")]
    HabitatFingerprintMismatch,
    /// Cell-index array length mismatch.
    #[error("cell_settlement length {actual} does not match surface cell count {expected}")]
    CellCountMismatch { expected: usize, actual: usize },
    /// CSR offset array length mismatch.
    #[error(
        "cell_routes_offsets length {actual} does not match expected cell_count + 1 ({expected})"
    )]
    CsrOffsetLengthMismatch { expected: usize, actual: usize },
    /// CSR offset array is not monotonically non-decreasing or mismatches `cell_routes_ids`.
    #[error("cell_routes CSR offsets are invalid at index {index}")]
    InvalidCsrOffsets { index: usize },
    /// Settlement ID, cell reference, or numeric metric is invalid.
    #[error("invalid settlement {index}: {reason}")]
    InvalidSettlement { index: usize, reason: &'static str },
    /// Route segment topology, edge reference, or metric is invalid.
    #[error("invalid route segment {index}: {reason}")]
    InvalidRouteSegment { index: usize, reason: &'static str },
    /// The same canonical edge appears in more than one route segment (or twice in one segment).
    #[error("duplicate edge {edge:?} across route segments")]
    DuplicateRouteEdge { edge: EdgeId },
    /// `cell_settlement` index does not match `settlements`.
    #[error("cell_settlement mapping mismatch at cell {cell}")]
    CellSettlementIndexMismatch { cell: usize },
    /// `cell_routes` CSR index does not match `routes`.
    #[error("cell_routes CSR index does not match route segment membership at cell {cell}")]
    CellRoutesIndexMismatch { cell: usize },
    /// Stored binary BLAKE3 fingerprint does not match recomputed payload hash.
    #[error("M2 settlement-route snapshot fingerprint does not match its payload")]
    FingerprintMismatch,
}

/// Authoritative M2 snapshot containing published settlements and tiered macro roads
/// on truth layer T.
#[derive(Debug, Clone, PartialEq)]
pub struct SettlementRouteSnapshot {
    model_version: u32,
    atlas_fingerprint: [u8; 32],
    habitat_fingerprint: [u8; 32],
    fingerprint: [u8; 32],
    settlements: Vec<Settlement>,
    routes: Vec<RouteSegment>,
    cell_settlement: Vec<Option<SettlementId>>,
    cell_routes_offsets: Vec<u32>,
    cell_routes_ids: Vec<RouteSegmentId>,
}

impl SettlementRouteSnapshot {
    /// Constructs and validates a [`SettlementRouteSnapshot`], building its compact
    /// cell lookup indices and binary BLAKE3 fingerprint automatically.
    ///
    /// # Errors
    ///
    /// Returns [`SettlementRouteValidationError`] if any settlement, route segment,
    /// or cross-reference violates M2 invariants.
    pub fn try_new(
        atlas_fingerprint: [u8; 32],
        habitat_fingerprint: [u8; 32],
        cell_count: usize,
        settlements: Vec<Settlement>,
        routes: Vec<RouteSegment>,
    ) -> Result<Self, SettlementRouteValidationError> {
        let mut cell_settlement = vec![None; cell_count];
        for (idx, s) in settlements.iter().enumerate() {
            if s.id.raw() as usize != idx {
                return Err(SettlementRouteValidationError::InvalidSettlement {
                    index: idx,
                    reason: "settlement id must equal its dense vector index",
                });
            }
            let c = s.cell.raw() as usize;
            if c >= cell_count {
                return Err(SettlementRouteValidationError::InvalidSettlement {
                    index: idx,
                    reason: "settlement cell out of range",
                });
            }
            if cell_settlement[c].is_some() {
                return Err(SettlementRouteValidationError::InvalidSettlement {
                    index: idx,
                    reason: "duplicate settlement on the same cell",
                });
            }
            cell_settlement[c] = Some(s.id);
        }

        // Build compact CSR cell -> routes index (deduplicating cells within a closed segment).
        let mut counts = vec![0u32; cell_count];
        let mut seen_stamp = vec![u32::MAX; cell_count];
        for (seg_idx, seg) in routes.iter().enumerate() {
            if seg.id.raw() as usize != seg_idx {
                return Err(SettlementRouteValidationError::InvalidRouteSegment {
                    index: seg_idx,
                    reason: "route segment id must equal its dense vector index",
                });
            }
            let stamp = seg_idx as u32;
            for &cell in &seg.cells {
                let c = cell.raw() as usize;
                if c >= cell_count {
                    return Err(SettlementRouteValidationError::InvalidRouteSegment {
                        index: seg_idx,
                        reason: "route cell out of range",
                    });
                }
                if seen_stamp[c] != stamp {
                    seen_stamp[c] = stamp;
                    counts[c] += 1;
                }
            }
        }
        let mut cell_routes_offsets = Vec::with_capacity(cell_count + 1);
        let mut total = 0u32;
        cell_routes_offsets.push(0);
        for &count in &counts {
            total = total
                .checked_add(count)
                .ok_or(SettlementRouteValidationError::InvalidCsrOffsets { index: 0 })?;
            cell_routes_offsets.push(total);
        }
        let mut cursor = cell_routes_offsets[..cell_count].to_vec();
        let mut cell_routes_ids = vec![RouteSegmentId::new(0); total as usize];
        seen_stamp.fill(u32::MAX);
        for (seg_idx, seg) in routes.iter().enumerate() {
            let stamp = seg_idx as u32;
            for &cell in &seg.cells {
                let c = cell.raw() as usize;
                if seen_stamp[c] != stamp {
                    seen_stamp[c] = stamp;
                    let slot = cursor[c] as usize;
                    cell_routes_ids[slot] = seg.id;
                    cursor[c] += 1;
                }
            }
        }

        let model_version = HUMAN_SETTLEMENT_ROUTES_MODEL_VERSION;
        let fingerprint = compute_settlement_route_fingerprint(
            model_version,
            &atlas_fingerprint,
            &habitat_fingerprint,
            &settlements,
            &routes,
        );
        let snapshot = Self {
            model_version,
            atlas_fingerprint,
            habitat_fingerprint,
            fingerprint,
            settlements,
            routes,
            cell_settlement,
            cell_routes_offsets,
            cell_routes_ids,
        };
        snapshot.validate()?;
        Ok(snapshot)
    }

    /// Returns the M2 model version recorded in this snapshot.
    pub const fn model_version(&self) -> u32 {
        self.model_version
    }

    /// Returns the paired upstream `AtlasTerrainSnapshot` fingerprint.
    pub const fn atlas_fingerprint(&self) -> &[u8; 32] {
        &self.atlas_fingerprint
    }

    /// Returns the paired upstream M1 `HabitatSnapshot` fingerprint.
    pub const fn habitat_fingerprint(&self) -> &[u8; 32] {
        &self.habitat_fingerprint
    }

    /// Returns the deterministic binary BLAKE3 fingerprint of this M2 snapshot.
    pub const fn fingerprint(&self) -> &[u8; 32] {
        &self.fingerprint
    }

    /// Returns all published settlements in dense `SettlementId` order.
    pub fn settlements(&self) -> &[Settlement] {
        &self.settlements
    }

    /// Returns all published compressed route segments in dense `RouteSegmentId` order.
    pub fn routes(&self) -> &[RouteSegment] {
        &self.routes
    }

    /// Looks up a settlement by dense [`SettlementId`].
    pub fn settlement(&self, id: SettlementId) -> Option<&Settlement> {
        self.settlements.get(id.raw() as usize)
    }

    /// Looks up a route segment by dense [`RouteSegmentId`].
    pub fn route(&self, id: RouteSegmentId) -> Option<&RouteSegment> {
        self.routes.get(id.raw() as usize)
    }

    /// Returns the settlement hosted on `cell`, if any, in `O(1)` time.
    pub fn settlement_at(&self, cell: CellId) -> Option<&Settlement> {
        let id = *self.cell_settlement.get(cell.raw() as usize)?;
        id.and_then(|sid| self.settlement(sid))
    }

    /// Returns the deduplicated slice of route segments touching `cell` in `O(1)` time.
    pub fn routes_touching_cell(&self, cell: CellId) -> &[RouteSegmentId] {
        let idx = cell.raw() as usize;
        if idx + 1 >= self.cell_routes_offsets.len() {
            return &[];
        }
        let start = self.cell_routes_offsets[idx] as usize;
        let end = self.cell_routes_offsets[idx + 1] as usize;
        &self.cell_routes_ids[start..end]
    }

    /// Validates all internal invariants of this M2 snapshot without requiring upstream objects.
    ///
    /// # Errors
    ///
    /// Returns [`SettlementRouteValidationError`] on any invalid metric, index, or hash mismatch.
    pub fn validate(&self) -> Result<(), SettlementRouteValidationError> {
        if self.model_version != HUMAN_SETTLEMENT_ROUTES_MODEL_VERSION {
            return Err(SettlementRouteValidationError::UnsupportedModelVersion {
                expected: HUMAN_SETTLEMENT_ROUTES_MODEL_VERSION,
                actual: self.model_version,
            });
        }
        let cell_count = self.cell_settlement.len();
        if self.cell_routes_offsets.len() != cell_count + 1 {
            return Err(SettlementRouteValidationError::CsrOffsetLengthMismatch {
                expected: cell_count + 1,
                actual: self.cell_routes_offsets.len(),
            });
        }
        if self.cell_routes_offsets.first().copied() != Some(0) {
            return Err(SettlementRouteValidationError::InvalidCsrOffsets { index: 0 });
        }
        for i in 0..cell_count {
            if self.cell_routes_offsets[i] > self.cell_routes_offsets[i + 1] {
                return Err(SettlementRouteValidationError::InvalidCsrOffsets { index: i + 1 });
            }
        }
        if self.cell_routes_offsets[cell_count] as usize != self.cell_routes_ids.len() {
            return Err(SettlementRouteValidationError::InvalidCsrOffsets { index: cell_count });
        }

        let mut expected_cell_settlement = vec![None; cell_count];
        for (idx, s) in self.settlements.iter().enumerate() {
            if s.id.raw() as usize != idx {
                return Err(SettlementRouteValidationError::InvalidSettlement {
                    index: idx,
                    reason: "settlement id mismatch",
                });
            }
            let c = s.cell.raw() as usize;
            if c >= cell_count {
                return Err(SettlementRouteValidationError::InvalidSettlement {
                    index: idx,
                    reason: "settlement cell out of range",
                });
            }
            if !s.size_index.is_finite() || s.size_index < 0.0 {
                return Err(SettlementRouteValidationError::InvalidSettlement {
                    index: idx,
                    reason: "non-finite or negative size_index",
                });
            }
            if !s.catchment_weight.is_finite() || s.catchment_weight < 0.0 {
                return Err(SettlementRouteValidationError::InvalidSettlement {
                    index: idx,
                    reason: "non-finite or negative catchment_weight",
                });
            }
            if !s.traffic_centrality.is_finite() || s.traffic_centrality < 0.0 {
                return Err(SettlementRouteValidationError::InvalidSettlement {
                    index: idx,
                    reason: "non-finite or negative traffic_centrality",
                });
            }
            if s.is_major_hub && s.tier == SettlementTier::Town {
                return Err(SettlementRouteValidationError::InvalidSettlement {
                    index: idx,
                    reason: "major hub must be at least RegionalCenter",
                });
            }
            if expected_cell_settlement[c].is_some() {
                return Err(SettlementRouteValidationError::InvalidSettlement {
                    index: idx,
                    reason: "duplicate settlement on cell",
                });
            }
            expected_cell_settlement[c] = Some(s.id);
        }
        for c in 0..cell_count {
            if self.cell_settlement[c] != expected_cell_settlement[c] {
                return Err(
                    SettlementRouteValidationError::CellSettlementIndexMismatch { cell: c },
                );
            }
        }

        let mut seen_edges = std::collections::HashSet::new();
        for (idx, seg) in self.routes.iter().enumerate() {
            if seg.id.raw() as usize != idx {
                return Err(SettlementRouteValidationError::InvalidRouteSegment {
                    index: idx,
                    reason: "route segment id mismatch",
                });
            }
            if seg.edges.is_empty() || seg.cells.len() != seg.edges.len() + 1 {
                return Err(SettlementRouteValidationError::InvalidRouteSegment {
                    index: idx,
                    reason: "route segment must have >= 1 edge and cells.len() == edges.len() + 1",
                });
            }
            if !seg.length_km.is_finite() || seg.length_km <= 0.0 {
                return Err(SettlementRouteValidationError::InvalidRouteSegment {
                    index: idx,
                    reason: "non-finite or non-positive length_km",
                });
            }
            if !seg.travel_cost_km.is_finite() || seg.travel_cost_km <= 0.0 {
                return Err(SettlementRouteValidationError::InvalidRouteSegment {
                    index: idx,
                    reason: "non-finite or non-positive travel_cost_km",
                });
            }
            if !seg.gravity_flow.is_finite() || seg.gravity_flow < 0.0 {
                return Err(SettlementRouteValidationError::InvalidRouteSegment {
                    index: idx,
                    reason: "non-finite or negative gravity_flow",
                });
            }
            for &cell in &seg.cells {
                if cell.raw() as usize >= cell_count {
                    return Err(SettlementRouteValidationError::InvalidRouteSegment {
                        index: idx,
                        reason: "route cell out of range",
                    });
                }
            }
            if seg.start_settlement != self.cell_settlement[seg.cells[0].raw() as usize] {
                return Err(SettlementRouteValidationError::InvalidRouteSegment {
                    index: idx,
                    reason: "start_settlement does not match first route cell",
                });
            }
            if seg.end_settlement
                != self.cell_settlement[seg.cells[seg.cells.len() - 1].raw() as usize]
            {
                return Err(SettlementRouteValidationError::InvalidRouteSegment {
                    index: idx,
                    reason: "end_settlement does not match last route cell",
                });
            }
            for &edge in &seg.edges {
                if !seen_edges.insert(edge) {
                    return Err(SettlementRouteValidationError::DuplicateRouteEdge { edge });
                }
            }
        }

        // Verify CSR entries point to valid route segments containing that cell.
        for c in 0..cell_count {
            let cell = CellId::from_raw(c as u32);
            for &sid in self.routes_touching_cell(cell) {
                let Some(seg) = self.route(sid) else {
                    return Err(SettlementRouteValidationError::CellRoutesIndexMismatch {
                        cell: c,
                    });
                };
                if !seg.cells.contains(&cell) {
                    return Err(SettlementRouteValidationError::CellRoutesIndexMismatch {
                        cell: c,
                    });
                }
            }
        }

        let recomputed = compute_settlement_route_fingerprint(
            self.model_version,
            &self.atlas_fingerprint,
            &self.habitat_fingerprint,
            &self.settlements,
            &self.routes,
        );
        if self.fingerprint != recomputed {
            return Err(SettlementRouteValidationError::FingerprintMismatch);
        }
        Ok(())
    }

    /// Validates this snapshot against the paired upstream [`AtlasTerrainSnapshot`] and
    /// [`HabitatSnapshot`], verifying fingerprints, edge connectivity, and finite land traversability.
    ///
    /// # Errors
    ///
    /// Returns [`SettlementRouteValidationError`] on any cross-layer mismatch.
    pub fn validate_against(
        &self,
        atlas: &AtlasTerrainSnapshot,
        habitat: &HabitatSnapshot,
    ) -> Result<(), SettlementRouteValidationError> {
        self.validate()?;
        if self.atlas_fingerprint != *atlas.fingerprint() {
            return Err(SettlementRouteValidationError::AtlasFingerprintMismatch);
        }
        if self.habitat_fingerprint != *habitat.fingerprint() {
            return Err(SettlementRouteValidationError::HabitatFingerprintMismatch);
        }
        let surface = atlas.surface();
        let expected_cells = surface.cells().len();
        if self.cell_settlement.len() != expected_cells {
            return Err(SettlementRouteValidationError::CellCountMismatch {
                expected: expected_cells,
                actual: self.cell_settlement.len(),
            });
        }
        let edges = surface.edges();
        let edge_cost = habitat.land_edge_cost();
        for (idx, seg) in self.routes.iter().enumerate() {
            for (step, &edge_id) in seg.edges.iter().enumerate() {
                let ei = edge_id.raw() as usize;
                let Some(edge) = edges.get(ei) else {
                    return Err(SettlementRouteValidationError::InvalidRouteSegment {
                        index: idx,
                        reason: "route edge out of range",
                    });
                };
                let u = seg.cells[step];
                let v = seg.cells[step + 1];
                let matches = (edge.cells[0] == u && edge.cells[1] == v)
                    || (edge.cells[0] == v && edge.cells[1] == u);
                if !matches {
                    return Err(SettlementRouteValidationError::InvalidRouteSegment {
                        index: idx,
                        reason: "route edge endpoints do not match consecutive cells",
                    });
                }
                if !edge_cost[ei].is_finite() {
                    return Err(SettlementRouteValidationError::InvalidRouteSegment {
                        index: idx,
                        reason: "route traverses an impassable edge",
                    });
                }
            }
        }
        Ok(())
    }
}

fn compute_settlement_route_fingerprint(
    model_version: u32,
    atlas_fingerprint: &[u8; 32],
    habitat_fingerprint: &[u8; 32],
    settlements: &[Settlement],
    routes: &[RouteSegment],
) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"sekai.human.settlement-routes");
    hasher.update(&model_version.to_le_bytes());
    hasher.update(atlas_fingerprint);
    hasher.update(habitat_fingerprint);
    hasher.update(&(settlements.len() as u64).to_le_bytes());
    for s in settlements {
        hasher.update(&s.id.raw().to_le_bytes());
        hasher.update(&s.cell.raw().to_le_bytes());
        hasher.update(&[s.tier as u8]);
        hasher.update(&canonical_f32_bits(s.size_index).to_le_bytes());
        hasher.update(&canonical_f32_bits(s.catchment_weight).to_le_bytes());
        hasher.update(&s.connectivity.to_le_bytes());
        hasher.update(&canonical_f32_bits(s.traffic_centrality).to_le_bytes());
        hasher.update(&[
            u8::from(s.is_major_hub),
            u8::from(s.is_natural_harbor),
            u8::from(s.is_pass_town),
        ]);
    }
    hasher.update(&(routes.len() as u64).to_le_bytes());
    for r in routes {
        hasher.update(&r.id.raw().to_le_bytes());
        hasher.update(&[r.tier as u8]);
        hasher.update(&(r.cells.len() as u64).to_le_bytes());
        for &c in &r.cells {
            hasher.update(&c.raw().to_le_bytes());
        }
        hasher.update(&(r.edges.len() as u64).to_le_bytes());
        for &e in &r.edges {
            hasher.update(&e.raw().to_le_bytes());
        }
        hasher.update(
            &r.start_settlement
                .map_or(u32::MAX, SettlementId::raw)
                .to_le_bytes(),
        );
        hasher.update(
            &r.end_settlement
                .map_or(u32::MAX, SettlementId::raw)
                .to_le_bytes(),
        );
        hasher.update(&canonical_f32_bits(r.length_km).to_le_bytes());
        hasher.update(&canonical_f32_bits(r.travel_cost_km).to_le_bytes());
        hasher.update(&canonical_f32_bits(r.gravity_flow).to_le_bytes());
    }
    *hasher.finalize().as_bytes()
}

fn canonical_f32_bits(value: f32) -> u32 {
    if value == 0.0 {
        0.0_f32.to_bits()
    } else {
        value.to_bits()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_settlement(id: u32, cell: u32, tier: SettlementTier, hub: bool) -> Settlement {
        Settlement {
            id: SettlementId::new(id),
            cell: CellId::from_raw(cell),
            tier,
            size_index: 1.5,
            catchment_weight: 50_000.0,
            connectivity: 1,
            traffic_centrality: 10.0,
            is_major_hub: hub,
            is_natural_harbor: false,
            is_pass_town: false,
        }
    }

    #[test]
    fn settlement_route_snapshot_builds_csr_and_validates_cleanly() {
        let s0 = sample_settlement(0, 1, SettlementTier::Metropolis, true);
        let s1 = sample_settlement(1, 3, SettlementTier::Town, false);
        let seg = RouteSegment {
            id: RouteSegmentId::new(0),
            tier: RouteTier::Trunk,
            cells: vec![
                CellId::from_raw(1),
                CellId::from_raw(2),
                CellId::from_raw(3),
            ],
            edges: vec![EdgeId::from_raw(10), EdgeId::from_raw(11)],
            start_settlement: Some(SettlementId::new(0)),
            end_settlement: Some(SettlementId::new(1)),
            length_km: 270.0,
            travel_cost_km: 310.0,
            gravity_flow: 42.0,
        };
        let snap = SettlementRouteSnapshot::try_new([1; 32], [2; 32], 5, vec![s0, s1], vec![seg])
            .expect("valid M2 snapshot");

        assert_eq!(
            snap.settlement_at(CellId::from_raw(1)).unwrap().id,
            SettlementId::new(0)
        );
        assert!(snap.settlement_at(CellId::from_raw(2)).is_none());
        assert_eq!(
            snap.routes_touching_cell(CellId::from_raw(2)),
            &[RouteSegmentId::new(0)]
        );
        assert!(snap.routes_touching_cell(CellId::from_raw(4)).is_empty());
        assert!(is_major_landmass(MAJOR_LANDMASS_MIN_CITIES));
        assert!(!is_major_landmass(MAJOR_LANDMASS_MIN_CITIES - 1));
    }

    #[test]
    fn snapshot_rejects_duplicate_edges_and_town_major_hubs() {
        let bad_hub = sample_settlement(0, 0, SettlementTier::Town, true);
        let err = SettlementRouteSnapshot::try_new([1; 32], [2; 32], 3, vec![bad_hub], vec![])
            .unwrap_err();
        assert!(matches!(
            err,
            SettlementRouteValidationError::InvalidSettlement { .. }
        ));

        let s0 = sample_settlement(0, 0, SettlementTier::RegionalCenter, true);
        let s1 = sample_settlement(1, 1, SettlementTier::Town, false);
        let seg_a = RouteSegment {
            id: RouteSegmentId::new(0),
            tier: RouteTier::Local,
            cells: vec![CellId::from_raw(0), CellId::from_raw(1)],
            edges: vec![EdgeId::from_raw(7)],
            start_settlement: Some(SettlementId::new(0)),
            end_settlement: Some(SettlementId::new(1)),
            length_km: 130.0,
            travel_cost_km: 140.0,
            gravity_flow: 1.0,
        };
        let mut seg_b = seg_a.clone();
        seg_b.id = RouteSegmentId::new(1);
        let dup_err =
            SettlementRouteSnapshot::try_new([1; 32], [2; 32], 3, vec![s0, s1], vec![seg_a, seg_b])
                .unwrap_err();
        assert_eq!(
            dup_err,
            SettlementRouteValidationError::DuplicateRouteEdge {
                edge: EdgeId::from_raw(7)
            }
        );
    }
}
