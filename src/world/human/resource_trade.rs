//! Authoritative domain contracts for M3b mineral-settlement catchment, mining spurs,
//! polity resource ownership, and multimodal commodity trade flow on truth layer T
//! (`docs/superpowers/specs/2026-12-06-m3b-mineral-resource-trade-design.md`).
//!
//! Built read-only as a parallel orthogonal layer atop published terrain, habitat,
//! civilization, settlement-route, and live-editable mineral snapshots without mutating
//! upstream world fingerprints or recipes.

use serde::Serialize;
use thiserror::Error;

use super::civilization::PolityId;
use super::constants::HUMAN_RESOURCE_TRADE_MODEL_VERSION;
use super::routes::{RouteSegmentId, SettlementId};
use crate::world::fingerprint::update_f32_le;
use crate::world::{CellId, EdgeId};

/// Commodity species flow or production amount (`species_index` indexes into the paired
/// [`crate::world::natural::MineralCatalogSpec::species`] slice).
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct CommodityAmount {
    /// Index into the paired mineral catalog's species list.
    pub species_index: usize,
    /// Dimensionless trade-weighted output or commodity flow magnitude.
    pub flow: f32,
}

/// Ownership and host-settlement catchment binding for one [`crate::world::natural::MineralDeposit`].
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct DepositAttachment {
    /// Index into [`crate::world::natural::MineralLayerSnapshot::deposits`].
    pub deposit_index: usize,
    /// Species index into the mineral catalog.
    pub species_index: usize,
    /// Nearest reachable settlement extracting/exporting this deposit, if within haulage range.
    pub host_settlement: Option<SettlementId>,
    /// Sovereign M4 polity governing the deposit's cell (`None` for frontier/offshore/Geographic).
    pub polity_id: Option<PolityId>,
    /// Haulage travel cost in `km` flat-road equivalent (`0.0` when co-located or unattached).
    pub travel_cost_km: f32,
    /// Effective distance-decayed, trade-weighted supply contributed to `host_settlement`.
    pub effective_output: f32,
}

/// Overland shortest-cost mining spur polyline linking an off-city inland mineral deposit
/// to its host mining settlement.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MiningSpur {
    /// Index of the served mineral deposit.
    pub deposit_index: usize,
    /// Mineral species index for color/filter presentation.
    pub species_index: usize,
    /// Host settlement extracting this deposit.
    pub host_settlement: SettlementId,
    /// Ordered truth-layer-T cell sequence from the deposit cell to the host settlement cell.
    pub cells: Vec<CellId>,
    /// Ordered canonical undirected edge sequence (`len == cells.len() - 1`).
    pub edges: Vec<EdgeId>,
    /// Static overland travel cost along the spur in `km`-equivalent.
    pub travel_cost_km: f32,
    /// True if the spur crosses an M4 polity border or state-frontier edge.
    pub crosses_border: bool,
}

/// Resource extraction, specialty commodities, and multimodal trade summary for one settlement.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SettlementTradeProfile {
    /// Settlement identifier (`0..settlements.len()`).
    pub settlement_id: SettlementId,
    /// Indices of mineral deposits attached to this settlement's mining hinterland.
    pub attached_deposits: Vec<usize>,
    /// Total distance-decayed mineral supply extracted by this settlement.
    pub total_supply: f32,
    /// Total commodity volume exported from this settlement into the trade network.
    pub export_flow: f32,
    /// Total commodity volume imported into this settlement from other settlements.
    pub import_flow: f32,
    /// Total commodity volume transiting through this settlement (strictly excluding own exports/imports).
    pub transit_flow: f32,
    /// True when this pass town, port, or frontier hub ranks as a strategic trade chokepoint.
    pub is_chokepoint: bool,
    /// Top locally produced / exported mineral specialties (descending by volume, up to 3).
    pub top_specialties: Vec<CommodityAmount>,
    /// Top imported scarce mineral commodities (descending by volume, up to 3).
    pub top_imports: Vec<CommodityAmount>,
}

/// Multimodal commodity flow breakdown along one published M2/M3a [`crate::world::human::RouteSegment`].
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RouteTradeMetrics {
    /// Route segment identifier (`0..routes.len()`).
    pub route_id: RouteSegmentId,
    /// Total multimodal commodity trade volume carried across this segment.
    pub total_flow: f32,
    /// Portion of `total_flow` whose origin and destination belong to distinct M4 polities
    /// (or polity <-> stateless frontier).
    pub cross_border_flow: f32,
    /// Mineral species carrying the largest share of flow on this segment, if any.
    pub dominant_species: Option<usize>,
    /// Top mineral species carried on this segment (descending by flow, up to 3).
    pub top_species: Vec<CommodityAmount>,
    /// True when this segment belongs to the top strategic resource trade corridors.
    pub is_strategic_corridor: bool,
}

/// Sovereign polity mineral control and international resource trade balance (M4 Civilization mode).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PolityResourceProfile {
    /// Polity identifier (`0..polities.len()`).
    pub polity_id: PolityId,
    /// Number of enabled mineral deposits located within this polity's borders.
    pub deposit_count: u32,
    /// Sum of effective mineral output extracted within this polity.
    pub total_output: f32,
    /// Total commodity volume exported by settlements inside this polity.
    pub export_flow: f32,
    /// Total commodity volume imported by settlements inside this polity.
    pub import_flow: f32,
    /// Top locally produced mineral species (descending by output, up to 4).
    pub top_produced: Vec<CommodityAmount>,
    /// Top imported mineral species (descending by flow, up to 4).
    pub top_imports: Vec<CommodityAmount>,
}

/// Validation failures for [`ResourceTradeSnapshot`].
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum ResourceTradeValidationError {
    /// Model version does not match [`HUMAN_RESOURCE_TRADE_MODEL_VERSION`].
    #[error("unsupported M3b resource-trade model version {actual} (expected {expected})")]
    UnsupportedModelVersion { expected: u32, actual: u32 },
    /// Non-finite or negative trade quantity.
    #[error("invalid numeric trade metric in {context}")]
    InvalidMetric { context: &'static str },
    /// Mining spur cell/edge topology mismatch.
    #[error("invalid mining spur {index}: {reason}")]
    InvalidSpur { index: usize, reason: &'static str },
    /// Stored fingerprint does not match recomputed payload hash.
    #[error("M3b resource-trade snapshot fingerprint does not match its payload")]
    FingerprintMismatch,
}

/// Complete, immutable, validated M3b mineral-settlement & resource-trade snapshot.
#[derive(Debug, Clone, PartialEq)]
pub struct ResourceTradeSnapshot {
    model_version: u32,
    atlas_fingerprint: [u8; 32],
    settlement_routes_fingerprint: [u8; 32],
    mineral_fingerprint: Option<[u8; 32]>,
    fingerprint: [u8; 32],
    attachments: Vec<DepositAttachment>,
    mining_spurs: Vec<MiningSpur>,
    settlement_profiles: Vec<SettlementTradeProfile>,
    route_metrics: Vec<RouteTradeMetrics>,
    polity_profiles: Vec<PolityResourceProfile>,
    chokepoints: Vec<SettlementId>,
    total_trade_flow: f64,
    cross_border_trade_flow: f64,
    conservation_residual: f64,
}

impl ResourceTradeSnapshot {
    /// Constructs, fingerprints, and validates a new [`ResourceTradeSnapshot`].
    ///
    /// # Errors
    ///
    /// Returns [`ResourceTradeValidationError`] if any metric is non-finite/negative or any
    /// mining spur violates cell/edge chain invariants.
    #[allow(clippy::too_many_arguments)]
    pub fn try_new(
        atlas_fingerprint: [u8; 32],
        settlement_routes_fingerprint: [u8; 32],
        mineral_fingerprint: Option<[u8; 32]>,
        attachments: Vec<DepositAttachment>,
        mining_spurs: Vec<MiningSpur>,
        settlement_profiles: Vec<SettlementTradeProfile>,
        route_metrics: Vec<RouteTradeMetrics>,
        polity_profiles: Vec<PolityResourceProfile>,
        chokepoints: Vec<SettlementId>,
        total_trade_flow: f64,
        cross_border_trade_flow: f64,
        conservation_residual: f64,
    ) -> Result<Self, ResourceTradeValidationError> {
        let mut snap = Self {
            model_version: HUMAN_RESOURCE_TRADE_MODEL_VERSION,
            atlas_fingerprint,
            settlement_routes_fingerprint,
            mineral_fingerprint,
            fingerprint: [0; 32],
            attachments,
            mining_spurs,
            settlement_profiles,
            route_metrics,
            polity_profiles,
            chokepoints,
            total_trade_flow,
            cross_border_trade_flow,
            conservation_residual,
        };
        snap.fingerprint = snap.compute_fingerprint();
        snap.validate()?;
        Ok(snap)
    }

    /// Deterministic BLAKE3 fingerprint of this snapshot.
    pub const fn fingerprint(&self) -> &[u8; 32] {
        &self.fingerprint
    }

    /// Per-deposit catchment and polity attachment records (1:1 with `MineralLayerSnapshot::deposits`).
    pub fn attachments(&self) -> &[DepositAttachment] {
        &self.attachments
    }

    /// Looks up the catchment attachment for `deposit_index`.
    pub fn deposit_attachment(&self, deposit_index: usize) -> Option<&DepositAttachment> {
        self.attachments.get(deposit_index)
    }

    /// Overland shortest-cost mining spurs linking off-city deposits to host settlements.
    pub fn mining_spurs(&self) -> &[MiningSpur] {
        &self.mining_spurs
    }

    /// Per-settlement extraction and trade profiles (1:1 with `SettlementRouteSnapshot::settlements`).
    pub fn settlement_profiles(&self) -> &[SettlementTradeProfile] {
        &self.settlement_profiles
    }

    /// Looks up the trade profile for `id`.
    pub fn settlement_profile(&self, id: SettlementId) -> Option<&SettlementTradeProfile> {
        self.settlement_profiles.get(id.raw() as usize)
    }

    /// Per-route commodity trade metrics (1:1 with `SettlementRouteSnapshot::routes`).
    pub fn route_metrics(&self) -> &[RouteTradeMetrics] {
        &self.route_metrics
    }

    /// Looks up the commodity trade metrics for `id`.
    pub fn route_metric(&self, id: RouteSegmentId) -> Option<&RouteTradeMetrics> {
        self.route_metrics.get(id.raw() as usize)
    }

    /// Per-polity resource ownership and trade balance profiles (1:1 with `CivilizationSnapshot::polities`).
    pub fn polity_profiles(&self) -> &[PolityResourceProfile] {
        &self.polity_profiles
    }

    /// Looks up the resource profile for `id`.
    pub fn polity_profile(&self, id: PolityId) -> Option<&PolityResourceProfile> {
        self.polity_profiles.get(id.raw() as usize)
    }

    /// Strategic chokepoint settlements ordered by descending resource transit flow.
    pub fn chokepoints(&self) -> &[SettlementId] {
        &self.chokepoints
    }

    /// Total commodity trade volume allocated across all reachable settlement pairs.
    pub const fn total_trade_flow(&self) -> f64 {
        self.total_trade_flow
    }

    /// Portion of total commodity trade flowing between distinct polities / frontiers.
    pub const fn cross_border_trade_flow(&self) -> f64 {
        self.cross_border_trade_flow
    }

    /// Maximum relative Wilson (1967) supply-conservation residual observed across all species/origins.
    pub const fn conservation_residual(&self) -> f64 {
        self.conservation_residual
    }

    /// Number of route segments promoted to strategic resource trade corridors.
    pub fn strategic_corridor_count(&self) -> usize {
        self.route_metrics
            .iter()
            .filter(|m| m.is_strategic_corridor)
            .count()
    }

    /// Validates version, numeric domains, spur topology, and BLAKE3 fingerprint.
    ///
    /// # Errors
    ///
    /// Returns the first violated [`ResourceTradeValidationError`].
    pub fn validate(&self) -> Result<(), ResourceTradeValidationError> {
        if self.model_version != HUMAN_RESOURCE_TRADE_MODEL_VERSION {
            return Err(ResourceTradeValidationError::UnsupportedModelVersion {
                expected: HUMAN_RESOURCE_TRADE_MODEL_VERSION,
                actual: self.model_version,
            });
        }
        if !self.total_trade_flow.is_finite()
            || self.total_trade_flow < 0.0
            || !self.cross_border_trade_flow.is_finite()
            || self.cross_border_trade_flow < 0.0
            || !self.conservation_residual.is_finite()
            || self.conservation_residual < 0.0
        {
            return Err(ResourceTradeValidationError::InvalidMetric {
                context: "snapshot totals",
            });
        }
        for (index, spur) in self.mining_spurs.iter().enumerate() {
            if spur.cells.len() < 2 || spur.edges.len() + 1 != spur.cells.len() {
                return Err(ResourceTradeValidationError::InvalidSpur {
                    index,
                    reason: "cells/edges chain length mismatch",
                });
            }
            if !spur.travel_cost_km.is_finite() || spur.travel_cost_km < 0.0 {
                return Err(ResourceTradeValidationError::InvalidSpur {
                    index,
                    reason: "non-finite or negative travel cost",
                });
            }
        }
        for p in &self.settlement_profiles {
            if !p.total_supply.is_finite()
                || !p.export_flow.is_finite()
                || !p.import_flow.is_finite()
                || !p.transit_flow.is_finite()
                || p.total_supply < 0.0
                || p.export_flow < 0.0
                || p.import_flow < 0.0
                || p.transit_flow < 0.0
            {
                return Err(ResourceTradeValidationError::InvalidMetric {
                    context: "settlement profile",
                });
            }
        }
        for m in &self.route_metrics {
            if !m.total_flow.is_finite()
                || !m.cross_border_flow.is_finite()
                || m.total_flow < 0.0
                || m.cross_border_flow < 0.0
            {
                return Err(ResourceTradeValidationError::InvalidMetric {
                    context: "route metrics",
                });
            }
        }
        if self.fingerprint != self.compute_fingerprint() {
            return Err(ResourceTradeValidationError::FingerprintMismatch);
        }
        Ok(())
    }

    fn compute_fingerprint(&self) -> [u8; 32] {
        let mut h = blake3::Hasher::new();
        h.update(b"sekai.human.resource_trade.v1");
        h.update(&self.model_version.to_le_bytes());
        h.update(&self.atlas_fingerprint);
        h.update(&self.settlement_routes_fingerprint);
        match &self.mineral_fingerprint {
            Some(fp) => {
                h.update(&[1]);
                h.update(fp);
            }
            None => {
                h.update(&[0]);
            }
        }
        h.update(&(self.attachments.len() as u64).to_le_bytes());
        for a in &self.attachments {
            h.update(&(a.deposit_index as u32).to_le_bytes());
            h.update(&(a.species_index as u32).to_le_bytes());
            h.update(
                &a.host_settlement
                    .map_or(u32::MAX, |s| s.raw())
                    .to_le_bytes(),
            );
            h.update(&a.polity_id.map_or(u32::MAX, |p| p.raw()).to_le_bytes());
            update_f32_le(&mut h, &[a.effective_output]);
        }
        h.update(&(self.mining_spurs.len() as u64).to_le_bytes());
        for s in &self.mining_spurs {
            h.update(&(s.deposit_index as u32).to_le_bytes());
            h.update(&s.host_settlement.raw().to_le_bytes());
            h.update(&(s.cells.len() as u32).to_le_bytes());
            for c in &s.cells {
                h.update(&c.raw().to_le_bytes());
            }
        }
        h.update(&(self.route_metrics.len() as u64).to_le_bytes());
        for m in &self.route_metrics {
            h.update(&m.route_id.raw().to_le_bytes());
            update_f32_le(&mut h, &[m.total_flow, m.cross_border_flow]);
            h.update(&[u8::from(m.is_strategic_corridor)]);
        }
        *h.finalize().as_bytes()
    }
}
