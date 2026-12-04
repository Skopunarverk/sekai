//! Deterministic human-geography generation stages built read-only atop `AtlasTerrainArtifact`.

mod gravity;
mod habitat;
mod routing;
mod settlements;
mod water_routing;

use std::sync::Arc;

use serde::Serialize;
use thiserror::Error;

use crate::engine::{
    Artifact, ArtifactError, ArtifactKey, ArtifactValidationError, BuildArtifacts,
    BuildCancellation, Diagnostic, GraphError, Stage, StageError, StageGraph, StageGraphBuilder,
    StageId, StageInputs, StageRng,
};
use crate::generators::natural::{
    AtlasMetallogenicEnvStage, AtlasTerrainArtifact, AtlasTerrainRequestArtifact, AtlasTerrainStage,
};
use crate::world::human::{
    HabitatSnapshot, RouteNetworkInput, SettlementRouteSnapshot, SettlementRouteValidationError,
    HUMAN_HABITAT_MODEL_VERSION, HUMAN_SETTLEMENT_ROUTES_MODEL_VERSION, MAJOR_RIVER_DISCHARGE_M3_S,
};
use crate::world::natural::AtlasTerrainSnapshot;

pub use gravity::GravityClassificationError;
pub use habitat::{HabitatGenerationError, HabitatGenerator};
pub use routing::{build_route_network, RouteBuildError};

/// Validated M1 human-geography base artifact.
///
/// Hand-implements [`Serialize`] to emit identity `(KEY, version, fingerprint)`
/// only (matching `AtlasTerrainArtifact`), avoiding redundant JSON hashing of
/// dense cell/edge payloads during engine publication.
#[derive(Debug)]
pub struct HabitatArtifact {
    snapshot: HabitatSnapshot,
}

impl Serialize for HabitatArtifact {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        (
            Self::KEY.as_str(),
            HUMAN_HABITAT_MODEL_VERSION,
            self.snapshot.fingerprint(),
        )
            .serialize(serializer)
    }
}

impl HabitatArtifact {
    /// Wraps an already-validated [`HabitatSnapshot`].
    pub(crate) fn new(snapshot: HabitatSnapshot) -> Self {
        Self { snapshot }
    }

    /// Borrows the authoritative M1 habitat snapshot.
    pub const fn snapshot(&self) -> &HabitatSnapshot {
        &self.snapshot
    }
}

impl Artifact for HabitatArtifact {
    const KEY: ArtifactKey = ArtifactKey::new("human.habitat-current");

    fn validate(&self) -> Result<(), ArtifactValidationError> {
        self.snapshot
            .validate()
            .map_err(|e| ArtifactValidationError::new("human.invalid-habitat", e.to_string()))
    }
}

/// Read-only upstream dependencies of [`HabitatStage`].
pub struct HabitatStageInputs {
    atlas: Arc<AtlasTerrainArtifact>,
}

impl StageInputs for HabitatStageInputs {
    fn dependencies() -> &'static [ArtifactKey] {
        &[AtlasTerrainArtifact::KEY]
    }

    fn load(artifacts: &BuildArtifacts) -> Result<Self, ArtifactError> {
        Ok(Self {
            atlas: artifacts.get::<AtlasTerrainArtifact>()?,
        })
    }
}

/// Engine stage producing [`HabitatArtifact`] from one published [`AtlasTerrainArtifact`].
#[derive(Debug, Default)]
pub struct HabitatStage;

impl Stage for HabitatStage {
    type Inputs = HabitatStageInputs;
    type Output = HabitatArtifact;

    fn id(&self) -> StageId {
        StageId::new("human.habitat-current")
    }

    fn version(&self) -> u32 {
        HUMAN_HABITAT_MODEL_VERSION
    }

    fn namespace(&self) -> &'static str {
        "sekai.human"
    }

    fn run(
        &self,
        inputs: Self::Inputs,
        rng: &mut StageRng,
        _diagnostics: &mut Vec<Diagnostic>,
    ) -> Result<Self::Output, StageError> {
        let cancellation = rng.cancellation_signal();
        let snapshot = HabitatGenerator::generate(inputs.atlas.snapshot(), &cancellation).map_err(
            |error| {
                StageError::new(
                    if cancellation.is_cancelled() {
                        "engine.cancelled"
                    } else {
                        "human.habitat-generation-failed"
                    },
                    error.to_string(),
                )
            },
        )?;
        Ok(HabitatArtifact::new(snapshot))
    }
}

/// Errors returned while generating the M2 [`SettlementRouteSnapshot`].
#[derive(Debug, Error)]
pub enum SettlementRouteGenerationError {
    /// Generation stopped because the caller cancelled the build.
    #[error("settlement-route generation cancelled")]
    Cancelled,
    /// Pure spherical route builder failed.
    #[error("route building failed: {0}")]
    Routing(#[from] RouteBuildError),
    /// Brandes gravity classifier failed conservation checks.
    #[error("gravity classification failed: {0}")]
    Gravity(#[from] GravityClassificationError),
    /// Produced snapshot failed domain or cross-layer validation.
    #[error("settlement-route validation failed: {0}")]
    Validation(#[from] SettlementRouteValidationError),
}

/// Pure M2 generator composing M2-A placement, M2-B decoupled spherical routing,
/// and M2-C Brandes gravity classification on truth layer T.
pub struct SettlementRouteGenerator;

impl SettlementRouteGenerator {
    /// Generates settlements, tiered macro roads, and gravity metrics from published
    /// [`AtlasTerrainSnapshot`] and M1 [`HabitatSnapshot`].
    ///
    /// # Errors
    ///
    /// Returns [`SettlementRouteGenerationError`] on cancellation, routing error,
    /// gravity conservation error, or snapshot validation error.
    pub fn generate(
        atlas: &AtlasTerrainSnapshot,
        habitat: &HabitatSnapshot,
        root_seed: u64,
        cancellation: &BuildCancellation,
    ) -> Result<SettlementRouteSnapshot, SettlementRouteGenerationError> {
        if cancellation.is_cancelled() {
            return Err(SettlementRouteGenerationError::Cancelled);
        }

        // M2-A: Geographic settlement placement + catchment weights + major hubs.
        let placed = settlements::place_settlements(atlas, habitat, root_seed, cancellation)
            .map_err(|()| SettlementRouteGenerationError::Cancelled)?;

        // Bind published major river reaches (Q >= 1,500 m^3/s) onto their canonical undirected edges.
        let surface = atlas.surface();
        let edges = surface.edges();
        let cells = surface.cells();
        let mut major_river_edge_q = vec![0.0_f64; edges.len()];
        for reach in atlas.rivers() {
            if reach.mean_discharge_m3_s < MAJOR_RIVER_DISCHARGE_M3_S {
                continue;
            }
            let u = reach.from_cell as usize;
            let v = reach.to_cell as usize;
            if u >= cells.len() || v >= cells.len() {
                continue;
            }
            for &eid in &cells[u].boundary_edges {
                let ei = eid.raw() as usize;
                let e = &edges[ei];
                let other = if e.cells[0].raw() as usize == u {
                    e.cells[1].raw() as usize
                } else {
                    e.cells[0].raw() as usize
                };
                if other == v {
                    major_river_edge_q[ei] = major_river_edge_q[ei].max(reach.mean_discharge_m3_s);
                    break;
                }
            }
        }

        // M2-B: Pure decoupled spherical land route-network engine.
        let input = RouteNetworkInput {
            cities: &placed.seeds,
            edge_cost: habitat.land_edge_cost(),
            major_river_edge_q: &major_river_edge_q,
        };
        let land_network = build_route_network(surface, &input, cancellation)?;

        // M3a: Maritime sea lanes + navigable river/lake waterways.
        let water_network = water_routing::build_water_network(
            atlas,
            habitat,
            &placed.seeds,
            &placed.city_component,
            cancellation,
        )?;

        // M2-C + M3a: Unified multimodal Brandes gravity flow + tiering.
        let classified = gravity::classify_by_gravity(
            &placed.seeds,
            &placed.city_component,
            &placed.is_natural_harbor,
            &placed.is_pass_town,
            &land_network,
            &water_network,
        )?;

        let snapshot = SettlementRouteSnapshot::try_new(
            *atlas.fingerprint(),
            *habitat.fingerprint(),
            cells.len(),
            classified.settlements,
            classified.routes,
        )?;
        snapshot.validate_against(atlas, habitat)?;
        Ok(snapshot)
    }
}

/// Validated M2 settlements and macro road-network artifact.
///
/// Hand-implements [`Serialize`] to emit identity `(KEY, version, fingerprint)` only,
/// matching `AtlasTerrainArtifact` and `HabitatArtifact`.
#[derive(Debug)]
pub struct SettlementRouteArtifact {
    snapshot: SettlementRouteSnapshot,
}

impl Serialize for SettlementRouteArtifact {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        (
            Self::KEY.as_str(),
            HUMAN_SETTLEMENT_ROUTES_MODEL_VERSION,
            self.snapshot.fingerprint(),
        )
            .serialize(serializer)
    }
}

impl SettlementRouteArtifact {
    /// Wraps an already-validated [`SettlementRouteSnapshot`].
    pub(crate) fn new(snapshot: SettlementRouteSnapshot) -> Self {
        Self { snapshot }
    }

    /// Borrows the authoritative M2 settlement-route snapshot.
    pub const fn snapshot(&self) -> &SettlementRouteSnapshot {
        &self.snapshot
    }
}

impl Artifact for SettlementRouteArtifact {
    const KEY: ArtifactKey = ArtifactKey::new("human.settlement-routes-current");

    fn validate(&self) -> Result<(), ArtifactValidationError> {
        self.snapshot.validate().map_err(|e| {
            ArtifactValidationError::new("human.invalid-settlement-routes", e.to_string())
        })
    }
}

/// Read-only upstream dependencies of [`SettlementRouteStage`].
pub struct SettlementRouteStageInputs {
    atlas: Arc<AtlasTerrainArtifact>,
    habitat: Arc<HabitatArtifact>,
}

impl StageInputs for SettlementRouteStageInputs {
    fn dependencies() -> &'static [ArtifactKey] {
        &[AtlasTerrainArtifact::KEY, HabitatArtifact::KEY]
    }

    fn load(artifacts: &BuildArtifacts) -> Result<Self, ArtifactError> {
        Ok(Self {
            atlas: artifacts.get::<AtlasTerrainArtifact>()?,
            habitat: artifacts.get::<HabitatArtifact>()?,
        })
    }
}

/// Engine stage producing [`SettlementRouteArtifact`] from published natural and M1 artifacts.
#[derive(Debug, Default)]
pub struct SettlementRouteStage;

impl Stage for SettlementRouteStage {
    type Inputs = SettlementRouteStageInputs;
    type Output = SettlementRouteArtifact;

    fn id(&self) -> StageId {
        StageId::new("human.settlement-routes-current")
    }

    fn version(&self) -> u32 {
        HUMAN_SETTLEMENT_ROUTES_MODEL_VERSION
    }

    fn namespace(&self) -> &'static str {
        "sekai.human"
    }

    fn run(
        &self,
        inputs: Self::Inputs,
        rng: &mut StageRng,
        _diagnostics: &mut Vec<Diagnostic>,
    ) -> Result<Self::Output, StageError> {
        let cancellation = rng.cancellation_signal();
        let root_seed = u64::from(
            inputs
                .atlas
                .snapshot()
                .fine_terrain()
                .coarse_terrain()
                .params()
                .seed,
        );
        let snapshot = SettlementRouteGenerator::generate(
            inputs.atlas.snapshot(),
            inputs.habitat.snapshot(),
            root_seed,
            &cancellation,
        )
        .map_err(|error| {
            StageError::new(
                if cancellation.is_cancelled() {
                    "engine.cancelled"
                } else {
                    "human.settlement-routes-generation-failed"
                },
                error.to_string(),
            )
        })?;
        Ok(SettlementRouteArtifact::new(snapshot))
    }
}

/// Composed Civ Atlas world graph combining untouched natural stages
/// with the parallel M1 (`HabitatStage`) and M2 (`SettlementRouteStage`) stages.
///
/// Leaving `generators::natural::atlas_terrain_graph` unmodified prevents any
/// reverse dependency from `natural` into `human`.
///
/// # Errors
///
/// Returns [`GraphError`] if static stage declarations are inconsistent.
pub fn civ_atlas_world_graph() -> Result<StageGraph, GraphError> {
    StageGraphBuilder::new()
        .external::<AtlasTerrainRequestArtifact>()
        .stage(AtlasTerrainStage)
        .stage(AtlasMetallogenicEnvStage)
        .stage(HabitatStage)
        .stage(SettlementRouteStage)
        .build()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civ_atlas_world_graph_contains_natural_and_human_m1_m2_stages() {
        let graph = civ_atlas_world_graph().expect("composed Civ Atlas graph");
        let stages: Vec<(&str, &str, u32)> = graph
            .descriptors()
            .iter()
            .map(|d| (d.namespace(), d.id().as_str(), d.version()))
            .collect();
        assert_eq!(stages.len(), 4);
        assert_eq!(stages[0].0, "sekai.civ-atlas");
        assert_eq!(stages[0].1, "natural.atlas-terrain-current");
        assert!(stages.contains(&(
            "sekai.human",
            "human.habitat-current",
            HUMAN_HABITAT_MODEL_VERSION
        )));
        assert!(stages.contains(&(
            "sekai.human",
            "human.settlement-routes-current",
            HUMAN_SETTLEMENT_ROUTES_MODEL_VERSION
        )));
        assert!(stages
            .iter()
            .any(|stage| stage.1 == "natural.atlas-metallogenic-env"));
    }

    #[test]
    #[ignore = "Release verification on canonical Atlas seeds 42 and 27276201"]
    fn m1_m2_release_verification_on_canonical_seeds() {
        use crate::generators::natural::{AtlasTerrainGenerator, AtlasTerrainRequest};
        use crate::world::human::{RouteTier, SettlementTier};
        use crate::world::natural::NaturalQualityProfile;

        for seed in [42u32, 27_276_201u32] {
            let mut req = AtlasTerrainRequest::default();
            req.author.seed = seed;
            req.quality = NaturalQualityProfile::Standard;
            let cancel = BuildCancellation::new();
            let atlas = AtlasTerrainGenerator::generate(&req, &cancel).expect("atlas");
            let t0 = std::time::Instant::now();
            let habitat = HabitatGenerator::generate(atlas.snapshot(), &cancel).expect("habitat");
            let m1_ms = t0.elapsed().as_secs_f64() * 1000.0;

            let t1 = std::time::Instant::now();
            let sr = SettlementRouteGenerator::generate(
                atlas.snapshot(),
                &habitat,
                u64::from(seed),
                &cancel,
            )
            .expect("settlement routes");
            let m2_ms = t1.elapsed().as_secs_f64() * 1000.0;

            sr.validate_against(atlas.snapshot(), &habitat)
                .expect("cross-layer validate");

            let metros = sr
                .settlements()
                .iter()
                .filter(|s| s.tier == SettlementTier::Metropolis)
                .count();
            let regionals = sr
                .settlements()
                .iter()
                .filter(|s| s.tier == SettlementTier::RegionalCenter)
                .count();
            let towns = sr
                .settlements()
                .iter()
                .filter(|s| s.tier == SettlementTier::Town)
                .count();
            let pass_towns = sr.settlements().iter().filter(|s| s.is_pass_town).count();

            let mut len_trunk = 0.0_f64;
            let mut len_reg = 0.0_f64;
            let mut len_loc = 0.0_f64;
            let mut len_sea_maj = 0.0_f64;
            let mut len_sea_min = 0.0_f64;
            let mut len_river = 0.0_f64;
            let mut n_sea_maj = 0usize;
            let mut n_sea_min = 0usize;
            let mut n_river = 0usize;
            for r in sr.routes() {
                match r.tier {
                    RouteTier::Trunk => len_trunk += f64::from(r.length_km),
                    RouteTier::Regional => len_reg += f64::from(r.length_km),
                    RouteTier::Local => len_loc += f64::from(r.length_km),
                    RouteTier::SeaMajor => {
                        n_sea_maj += 1;
                        len_sea_maj += f64::from(r.length_km);
                    }
                    RouteTier::SeaMinor => {
                        n_sea_min += 1;
                        len_sea_min += f64::from(r.length_km);
                    }
                    RouteTier::River => {
                        n_river += 1;
                        len_river += f64::from(r.length_km);
                    }
                }
            }
            let sea_ports = sr
                .settlements()
                .iter()
                .filter(|s| s.port_kind.has_sea())
                .count();
            let river_ports = sr
                .settlements()
                .iter()
                .filter(|s| s.port_kind.has_river())
                .count();
            let dual_ports = sr
                .settlements()
                .iter()
                .filter(|s| s.port_kind == crate::world::human::PortKind::SeaAndRiver)
                .count();
            let total_land = (len_trunk + len_reg + len_loc).max(1.0);
            println!(
                "M1+M2+M3a seed={} m1_ms={:.2} m2_m3a_ms={:.2} total_ms={:.2} cities={} (M={}, RC={}, T={}, pass={}, ports: sea={} riv={} dual={}) land_shares=({:.1}%/{:.1}%/{:.1}%) water_segs=(SeaMaj={} {:.0}km, SeaMin={} {:.0}km, Riv={} {:.0}km)",
                seed,
                m1_ms,
                m2_ms,
                m1_ms + m2_ms,
                sr.settlements().len(),
                metros,
                regionals,
                towns,
                pass_towns,
                sea_ports,
                river_ports,
                dual_ports,
                100.0 * len_trunk / total_land,
                100.0 * len_reg / total_land,
                100.0 * len_loc / total_land,
                n_sea_maj,
                len_sea_maj,
                n_sea_min,
                len_sea_min,
                n_river,
                len_river,
            );

            assert!(sr.settlements().len() >= 300);
            assert!(metros >= 5);
            assert!(len_trunk > 0.0 && len_reg > 0.0 && len_loc > 0.0);
            assert!(n_sea_maj > 0 && n_river > 0);

            // Verify identity-only artifact serialization stays compact.
            let artifact = SettlementRouteArtifact::new(sr);
            let json = serde_json::to_vec(&artifact).expect("identity json");
            assert!(json.len() < 256);
        }
    }
}
