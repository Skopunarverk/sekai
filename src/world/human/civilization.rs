//! M4 authoritative data contracts for natural geographic regions, climate-constrained
//! cultures, and Boulding-decay polities on truth layer T.
//!
//! All regional, cultural, and political assignments stay strictly on truth layer T
//! (`CellId`); fine-LOD dry-land masking, border smoothing, and capital star emblems
//! live exclusively in the presentation layer (`crate::view::human_overlay` and
//! `crate::app::composite_overlay`).

use std::collections::VecDeque;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use super::constants::{
    CIVILIZATION_PALETTE_SLOTS, CULTURE_HIGHLAND_MIN_ELEVATION_M, HUMAN_CIVILIZATION_MODEL_VERSION,
};
use super::habitat::HabitatSnapshot;
use crate::world::fingerprint::update_f32_le;
use crate::world::natural::AtlasTerrainSnapshot;
use crate::world::CellId;

/// Dual-mode human-geography driver selecting whether settlements and macro routes
/// emerge from M4 civilizations/polities or purely from M1/M2/M3 physical geography.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[repr(u8)]
pub enum HumanGeographyMode {
    /// M4 civilization & polity mode: natural geographic regions, climate-constrained
    /// cultures (leaving uninhabited wilderness), Boulding-decay polities (leaving
    /// stateless tribal frontiers), capital trunk hubs, and border crossing friction.
    #[default]
    Civilization = 0,
    /// Pure M1/M2/M3 physical geography mode: settlements place over all habitable dry
    /// land with no culture/polity masks or political borders.
    Geographic = 1,
}

impl HumanGeographyMode {
    /// Returns the stable canonical wire tag byte for recipe encoding.
    pub const fn wire_tag(self) -> u8 {
        self as u8
    }

    /// Returns `true` when M4 civilization & polity generation is active.
    pub const fn is_civilization(self) -> bool {
        matches!(self, Self::Civilization)
    }
}

/// Dense stable identifier of one M4 natural geographic region within a [`CivilizationSnapshot`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct RegionId(u32);

impl RegionId {
    /// Creates a new region identifier from its dense zero-based index.
    pub const fn new(raw: u32) -> Self {
        Self(raw)
    }

    /// Returns the underlying dense zero-based index.
    pub const fn raw(self) -> u32 {
        self.0
    }
}

/// Dense stable identifier of one M4 ecological culture within a [`CivilizationSnapshot`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct CultureId(u32);

impl CultureId {
    /// Creates a new culture identifier from its dense zero-based index.
    pub const fn new(raw: u32) -> Self {
        Self(raw)
    }

    /// Returns the underlying dense zero-based index.
    pub const fn raw(self) -> u32 {
        self.0
    }
}

/// Dense stable identifier of one M4 state/polity within a [`CivilizationSnapshot`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct PolityId(u32);

impl PolityId {
    /// Creates a new polity identifier from its dense zero-based index.
    pub const fn new(raw: u32) -> Self {
        Self(raw)
    }

    /// Returns the underlying dense zero-based index.
    pub const fn raw(self) -> u32 {
        self.0
    }
}

/// Seven ecological subsistence archetypes derived deterministically from a culture
/// hearth's physical geography (Azgaar `d28e477` / Civ Atlas `4b66a21`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum CultureArchetype {
    /// Temperate or monsoon lowland farming culture.
    Agrarian = 0,
    /// Steppe, savanna, or semi-arid pastoral nomadic culture.
    Nomadic = 1,
    /// Mountain or elevated plateau highland culture.
    Highland = 2,
    /// Major river valley and alluvial corridor culture.
    Riverine = 3,
    /// Unfrozen freshwater lakeside culture.
    Lacustrine = 4,
    /// Coastal archipelago, peninsula, and seafaring culture.
    Maritime = 5,
    /// Boreal, temperate rainforest, or dense tropical woodland culture.
    Woodland = 6,
}

impl CultureArchetype {
    /// Returns the short Chinese display name for UI legends and inspector rows.
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Agrarian => "农耕定居",
            Self::Nomadic => "游牧草原",
            Self::Highland => "山地高原",
            Self::Riverine => "河谷冲积",
            Self::Lacustrine => "湖滨水乡",
            Self::Maritime => "海洋航商",
            Self::Woodland => "林地寒带",
        }
    }
}

/// Single-source-of-truth deterministic ecological archetype classifier from a hearth region's
/// physical attributes and seat cell features (Azgaar `cultures-generator.ts` / Civ Atlas `cultures.ts`).
#[allow(clippy::too_many_arguments)]
pub fn classify_culture_archetype(
    dominant_biome: u32,
    mean_elevation_m: f32,
    mean_annual_precip_mm: f32,
    is_coastal: bool,
    coastal_fraction: f32,
    seed_is_natural_harbor: bool,
    seed_has_major_river: bool,
    has_unfrozen_lake: bool,
    landmass_region_count: usize,
) -> CultureArchetype {
    // 1. Maritime: archipelagos, narrow peninsulas, or natural-harbor coastal seats.
    if is_coastal
        && mean_elevation_m < 800.0
        && (coastal_fraction >= 0.50 || landmass_region_count <= 4 || seed_is_natural_harbor)
    {
        return CultureArchetype::Maritime;
    }
    // 2. Lacustrine: unfrozen freshwater lakeshore basins.
    if has_unfrozen_lake && mean_elevation_m < CULTURE_HIGHLAND_MIN_ELEVATION_M {
        return CultureArchetype::Lacustrine;
    }
    // 3. Highland: elevated mountains and plateaus.
    if mean_elevation_m >= CULTURE_HIGHLAND_MIN_ELEVATION_M {
        return CultureArchetype::Highland;
    }
    // 4. Nomadic: dry steppe, grassland, savanna, and desert margins.
    if matches!(dominant_biome, 2 | 7 | 8) && mean_annual_precip_mm < 650.0 {
        return CultureArchetype::Nomadic;
    }
    // 5. Riverine: hearth seat sits directly on a lowland major river corridor.
    if seed_has_major_river && mean_elevation_m < 500.0 {
        return CultureArchetype::Riverine;
    }
    // 6. Woodland: tundra edge, boreal taiga, temperate rainforest, tropical rainforest.
    if matches!(dominant_biome, 0 | 1 | 5 | 6) {
        return CultureArchetype::Woodland;
    }
    // 7. Agrarian: temperate seasonal forest, woodland/shrubland, humid monsoon lowlands.
    CultureArchetype::Agrarian
}

/// One M4 natural geographic region aggregated from connected traversable land cells
/// bounded by mountain ridges, major rivers, and biome transitions.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct NaturalRegion {
    /// Dense stable region identifier (`0..regions.len()`).
    pub id: RegionId,
    /// Anchor seed cell belonging to this region.
    pub seed_cell: CellId,
    /// Connected traversable landmass component ID.
    pub landmass_component: u32,
    /// Number of truth-layer-T cells belonging to this region.
    pub cell_count: u32,
    /// Total spherical area of member cells in square kilometres.
    pub area_km2: f32,
    /// Total habitability-area carrying capacity `W_r = sum(H_c * A_c)` (`km^2 * score`).
    pub total_habitability_area: f32,
    /// Area-weighted mean habitability (`W_r / area_km2`).
    pub mean_habitability: f32,
    /// Area-weighted mean annual surface air temperature (`°C`).
    pub mean_annual_temp_c: f32,
    /// Area-weighted mean annual precipitation (`mm/yr`).
    pub mean_annual_precip_mm: f32,
    /// Area-weighted mean exposed elevation (`m`).
    pub mean_elevation_m: f32,
    /// Area-dominant Whittaker potential-biome class (`0..=8`).
    pub dominant_biome: u32,
    /// True if at least one member cell borders an ice-free ocean cell.
    pub is_coastal: bool,
    /// True if at least one member cell is an unfrozen natural harbor (`sea_n == 1`).
    pub has_natural_harbor: bool,
    /// True if at least one member cell hosts a major river (`Q >= MAJOR_RIVER_DISCHARGE_M3_S`).
    pub has_major_river: bool,
    /// True if at least one member cell borders an unfrozen freshwater lake.
    pub has_unfrozen_lake: bool,
    /// Assigned ecological culture, or `None` for uninhabited wilderness.
    pub culture_id: Option<CultureId>,
    /// Assigned sovereign polity, or `None` for stateless tribal frontier or uninhabited wilderness.
    pub polity_id: Option<PolityId>,
}

/// One M4 ecological culture sphere grown with climate acclimatization constraints.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Culture {
    /// Dense stable culture identifier (`0..cultures.len()`).
    pub id: CultureId,
    /// Physical subsistence archetype derived from the hearth region.
    pub archetype: CultureArchetype,
    /// Founding hearth region (guaranteed owned by this culture).
    pub hearth_region: RegionId,
    /// Anchor cell of the founding hearth region.
    pub hearth_cell: CellId,
    /// Hearth region mean annual temperature (`°C`) governing climate acclimatization.
    pub hearth_mean_temp_c: f32,
    /// Number of natural regions belonging to this culture.
    pub region_count: u32,
    /// Total number of truth-layer-T cells belonging to this culture.
    pub cell_count: u32,
    /// Total spherical land area (`km^2`).
    pub area_km2: f32,
    /// Total carrying capacity integral `sum(W_r)`.
    pub total_habitability_area: f32,
    /// Graph-colored cartographic palette slot (`0..CIVILIZATION_PALETTE_SLOTS`).
    pub color_index: u8,
}

/// One M4 sovereign state/polity expanded with Boulding distance decay and territorial value gating.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Polity {
    /// Dense stable polity identifier (`0..polities.len()`).
    pub id: PolityId,
    /// Founding state culture (lower governance friction in same-culture regions).
    pub primary_culture: CultureId,
    /// Ecological archetype inherited from the founding state culture.
    pub archetype: CultureArchetype,
    /// Capital natural region (guaranteed owned by this polity).
    pub capital_region: RegionId,
    /// Authoritative truth-layer-T cell hosting the polity capital.
    pub capital_cell: CellId,
    /// Number of natural regions administered by this polity.
    pub region_count: u32,
    /// Total number of truth-layer-T cells administered by this polity.
    pub cell_count: u32,
    /// Total spherical land area (`km^2`).
    pub area_km2: f32,
    /// Total carrying capacity integral `sum(W_r)`.
    pub total_habitability_area: f32,
    /// True if this state possesses maritime projection capability across coastal seas.
    pub is_maritime: bool,
    /// Graph-colored cartographic palette slot (`0..CIVILIZATION_PALETTE_SLOTS`).
    pub color_index: u8,
}

/// Validation failures for [`CivilizationSnapshot`].
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum CivilizationValidationError {
    /// Model version does not match [`HUMAN_CIVILIZATION_MODEL_VERSION`].
    #[error("unsupported M4 civilization model version {actual} (expected {expected})")]
    UnsupportedModelVersion { expected: u32, actual: u32 },
    /// Upstream Atlas terrain fingerprint mismatch.
    #[error("M4 snapshot atlas fingerprint does not match the paired AtlasTerrainSnapshot")]
    AtlasFingerprintMismatch,
    /// Upstream M1 habitat fingerprint mismatch.
    #[error("M4 snapshot habitat fingerprint does not match the paired HabitatSnapshot")]
    HabitatFingerprintMismatch,
    /// Cell array length does not match surface cell count.
    #[error("M4 cell array length {actual} does not match expected cell count {expected}")]
    CellCountMismatch { expected: usize, actual: usize },
    /// Geographic mode must carry empty civilization tables and no cell claims.
    #[error("Geographic mode civilization snapshot must be empty: {reason}")]
    NonEmptyGeographicMode { reason: &'static str },
    /// Region record violated an invariant.
    #[error("invalid natural region {index}: {reason}")]
    InvalidRegion { index: usize, reason: &'static str },
    /// Culture record violated an invariant.
    #[error("invalid culture {index}: {reason}")]
    InvalidCulture { index: usize, reason: &'static str },
    /// Polity record violated an invariant.
    #[error("invalid polity {index}: {reason}")]
    InvalidPolity { index: usize, reason: &'static str },
    /// Cell-to-region/culture/polity consistency violation.
    #[error("cell {cell} hierarchy mismatch: {reason}")]
    CellHierarchyMismatch { cell: usize, reason: &'static str },
    /// A natural region is disconnected on the traversable land graph.
    #[error("natural region {region} is disconnected ({visited} of {total} cells reached)")]
    DisconnectedRegion {
        region: usize,
        visited: usize,
        total: usize,
    },
    /// Stored binary BLAKE3 fingerprint does not match recomputed payload hash.
    #[error("M4 civilization snapshot fingerprint does not match its payload")]
    FingerprintMismatch,
}

/// Authoritative M4 snapshot of natural regions, ecological cultures, and sovereign polities
/// on truth layer T.
#[derive(Debug, Clone, PartialEq)]
pub struct CivilizationSnapshot {
    model_version: u32,
    mode: HumanGeographyMode,
    atlas_fingerprint: [u8; 32],
    habitat_fingerprint: [u8; 32],
    fingerprint: [u8; 32],
    regions: Vec<NaturalRegion>,
    cultures: Vec<Culture>,
    polities: Vec<Polity>,
    cell_region: Vec<Option<RegionId>>,
    cell_culture: Vec<Option<CultureId>>,
    cell_polity: Vec<Option<PolityId>>,
}

impl CivilizationSnapshot {
    /// Constructs an empty, validated snapshot for [`HumanGeographyMode::Geographic`].
    ///
    /// # Errors
    ///
    /// Returns [`CivilizationValidationError`] if internal validation unexpectedly fails.
    pub fn try_new_geographic(
        atlas_fingerprint: [u8; 32],
        habitat_fingerprint: [u8; 32],
        cell_count: usize,
    ) -> Result<Self, CivilizationValidationError> {
        Self::try_new(
            HumanGeographyMode::Geographic,
            atlas_fingerprint,
            habitat_fingerprint,
            Vec::new(),
            Vec::new(),
            Vec::new(),
            vec![None; cell_count],
        )
    }

    /// Constructs and validates a [`CivilizationSnapshot`], deriving `cell_culture` and
    /// `cell_polity` directly from `cell_region` + `regions` (SSOT) and computing its
    /// deterministic binary BLAKE3 fingerprint.
    ///
    /// # Errors
    ///
    /// Returns [`CivilizationValidationError`] on any hierarchy, count, or domain violation.
    pub fn try_new(
        mode: HumanGeographyMode,
        atlas_fingerprint: [u8; 32],
        habitat_fingerprint: [u8; 32],
        regions: Vec<NaturalRegion>,
        cultures: Vec<Culture>,
        polities: Vec<Polity>,
        cell_region: Vec<Option<RegionId>>,
    ) -> Result<Self, CivilizationValidationError> {
        let n = cell_region.len();
        let mut cell_culture = vec![None; n];
        let mut cell_polity = vec![None; n];
        for (c, &reg_opt) in cell_region.iter().enumerate() {
            if let Some(rid) = reg_opt {
                let Some(region) = regions.get(rid.raw() as usize) else {
                    return Err(CivilizationValidationError::CellHierarchyMismatch {
                        cell: c,
                        reason: "cell_region references out-of-range RegionId",
                    });
                };
                cell_culture[c] = region.culture_id;
                cell_polity[c] = region.polity_id;
            }
        }
        let model_version = HUMAN_CIVILIZATION_MODEL_VERSION;
        let fingerprint = compute_civilization_fingerprint(
            model_version,
            mode,
            &atlas_fingerprint,
            &habitat_fingerprint,
            &regions,
            &cultures,
            &polities,
            &cell_region,
        );
        let snapshot = Self {
            model_version,
            mode,
            atlas_fingerprint,
            habitat_fingerprint,
            fingerprint,
            regions,
            cultures,
            polities,
            cell_region,
            cell_culture,
            cell_polity,
        };
        snapshot.validate()?;
        Ok(snapshot)
    }

    /// Returns the M4 model version recorded in this snapshot.
    pub const fn model_version(&self) -> u32 {
        self.model_version
    }

    /// Returns the active human-geography mode (`Civilization` or `Geographic`).
    pub const fn mode(&self) -> HumanGeographyMode {
        self.mode
    }

    /// Returns the paired upstream `AtlasTerrainSnapshot` fingerprint.
    pub const fn atlas_fingerprint(&self) -> &[u8; 32] {
        &self.atlas_fingerprint
    }

    /// Returns the paired upstream M1 `HabitatSnapshot` fingerprint.
    pub const fn habitat_fingerprint(&self) -> &[u8; 32] {
        &self.habitat_fingerprint
    }

    /// Returns the deterministic binary BLAKE3 fingerprint of this M4 snapshot.
    pub const fn fingerprint(&self) -> &[u8; 32] {
        &self.fingerprint
    }

    /// Returns all natural geographic regions in dense [`RegionId`] order.
    pub fn regions(&self) -> &[NaturalRegion] {
        &self.regions
    }

    /// Returns all ecological cultures in dense [`CultureId`] order.
    pub fn cultures(&self) -> &[Culture] {
        &self.cultures
    }

    /// Returns all sovereign polities in dense [`PolityId`] order.
    pub fn polities(&self) -> &[Polity] {
        &self.polities
    }

    /// Returns per-cell natural region ownership.
    pub fn cell_region(&self) -> &[Option<RegionId>] {
        &self.cell_region
    }

    /// Returns per-cell culture ownership (`None` = ocean, ice cap, or uninhabited wilderness).
    pub fn cell_culture(&self) -> &[Option<CultureId>] {
        &self.cell_culture
    }

    /// Returns per-cell polity ownership (`None` = stateless tribal frontier, wilderness, or ocean).
    pub fn cell_polity(&self) -> &[Option<PolityId>] {
        &self.cell_polity
    }

    /// Looks up a natural region by [`RegionId`].
    pub fn region(&self, id: RegionId) -> Option<&NaturalRegion> {
        self.regions.get(id.raw() as usize)
    }

    /// Looks up a culture by [`CultureId`].
    pub fn culture(&self, id: CultureId) -> Option<&Culture> {
        self.cultures.get(id.raw() as usize)
    }

    /// Looks up a polity by [`PolityId`].
    pub fn polity(&self, id: PolityId) -> Option<&Polity> {
        self.polities.get(id.raw() as usize)
    }

    /// Returns the natural region owning `cell`, if any.
    pub fn region_at(&self, cell: CellId) -> Option<&NaturalRegion> {
        let rid = (*self.cell_region.get(cell.raw() as usize)?)?;
        self.region(rid)
    }

    /// Returns the culture owning `cell`, if any.
    pub fn culture_at(&self, cell: CellId) -> Option<&Culture> {
        let cid = (*self.cell_culture.get(cell.raw() as usize)?)?;
        self.culture(cid)
    }

    /// Returns the polity owning `cell`, if any.
    pub fn polity_at(&self, cell: CellId) -> Option<&Polity> {
        let pid = (*self.cell_polity.get(cell.raw() as usize)?)?;
        self.polity(pid)
    }

    /// Validates all internal structural, hierarchical, and fingerprint invariants.
    ///
    /// # Errors
    ///
    /// Returns [`CivilizationValidationError`] if any invariant is violated.
    pub fn validate(&self) -> Result<(), CivilizationValidationError> {
        if self.model_version != HUMAN_CIVILIZATION_MODEL_VERSION {
            return Err(CivilizationValidationError::UnsupportedModelVersion {
                expected: HUMAN_CIVILIZATION_MODEL_VERSION,
                actual: self.model_version,
            });
        }
        let n = self.cell_region.len();
        if self.cell_culture.len() != n {
            return Err(CivilizationValidationError::CellCountMismatch {
                expected: n,
                actual: self.cell_culture.len(),
            });
        }
        if self.cell_polity.len() != n {
            return Err(CivilizationValidationError::CellCountMismatch {
                expected: n,
                actual: self.cell_polity.len(),
            });
        }

        if self.mode == HumanGeographyMode::Geographic {
            if !self.regions.is_empty() || !self.cultures.is_empty() || !self.polities.is_empty() {
                return Err(CivilizationValidationError::NonEmptyGeographicMode {
                    reason: "regions, cultures, and polities must be empty",
                });
            }
            if self.cell_region.iter().any(Option::is_some)
                || self.cell_culture.iter().any(Option::is_some)
                || self.cell_polity.iter().any(Option::is_some)
            {
                return Err(CivilizationValidationError::NonEmptyGeographicMode {
                    reason: "cell_region/culture/polity must be all None",
                });
            }
        } else {
            let mut region_cell_counts = vec![0u32; self.regions.len()];
            for (c, &rid_opt) in self.cell_region.iter().enumerate() {
                match rid_opt {
                    Some(rid) => {
                        let ri = rid.raw() as usize;
                        let Some(region) = self.regions.get(ri) else {
                            return Err(CivilizationValidationError::CellHierarchyMismatch {
                                cell: c,
                                reason: "out-of-range RegionId",
                            });
                        };
                        region_cell_counts[ri] += 1;
                        if self.cell_culture[c] != region.culture_id {
                            return Err(CivilizationValidationError::CellHierarchyMismatch {
                                cell: c,
                                reason: "cell_culture disagrees with owning region",
                            });
                        }
                        if self.cell_polity[c] != region.polity_id {
                            return Err(CivilizationValidationError::CellHierarchyMismatch {
                                cell: c,
                                reason: "cell_polity disagrees with owning region",
                            });
                        }
                    }
                    None => {
                        if self.cell_culture[c].is_some() || self.cell_polity[c].is_some() {
                            return Err(CivilizationValidationError::CellHierarchyMismatch {
                                cell: c,
                                reason: "unassigned cell cannot hold a culture or polity",
                            });
                        }
                    }
                }
            }

            let mut culture_regions = vec![0u32; self.cultures.len()];
            let mut culture_cells = vec![0u32; self.cultures.len()];
            let mut polity_regions = vec![0u32; self.polities.len()];
            let mut polity_cells = vec![0u32; self.polities.len()];

            for (ri, r) in self.regions.iter().enumerate() {
                if r.id.raw() as usize != ri {
                    return Err(CivilizationValidationError::InvalidRegion {
                        index: ri,
                        reason: "region id must equal its dense index",
                    });
                }
                let seed_c = r.seed_cell.raw() as usize;
                if seed_c >= n || self.cell_region[seed_c] != Some(r.id) {
                    return Err(CivilizationValidationError::InvalidRegion {
                        index: ri,
                        reason: "seed_cell must belong to this region",
                    });
                }
                if r.cell_count == 0 || r.cell_count != region_cell_counts[ri] {
                    return Err(CivilizationValidationError::InvalidRegion {
                        index: ri,
                        reason: "cell_count must be positive and match cell_region",
                    });
                }
                if !r.area_km2.is_finite()
                    || r.area_km2 <= 0.0
                    || !r.total_habitability_area.is_finite()
                    || r.total_habitability_area < 0.0
                    || !r.mean_habitability.is_finite()
                    || r.mean_habitability < 0.0
                    || !r.mean_annual_temp_c.is_finite()
                    || !r.mean_annual_precip_mm.is_finite()
                    || !r.mean_elevation_m.is_finite()
                {
                    return Err(CivilizationValidationError::InvalidRegion {
                        index: ri,
                        reason: "non-finite or out-of-domain physical aggregate",
                    });
                }
                if r.polity_id.is_some() && r.culture_id.is_none() {
                    return Err(CivilizationValidationError::InvalidRegion {
                        index: ri,
                        reason: "polity cannot claim uninhabited wilderness (culture_id is None)",
                    });
                }
                if let Some(cid) = r.culture_id {
                    let ci = cid.raw() as usize;
                    if ci >= self.cultures.len() {
                        return Err(CivilizationValidationError::InvalidRegion {
                            index: ri,
                            reason: "out-of-range culture_id",
                        });
                    }
                    culture_regions[ci] += 1;
                    culture_cells[ci] += r.cell_count;
                }
                if let Some(pid) = r.polity_id {
                    let pi = pid.raw() as usize;
                    if pi >= self.polities.len() {
                        return Err(CivilizationValidationError::InvalidRegion {
                            index: ri,
                            reason: "out-of-range polity_id",
                        });
                    }
                    polity_regions[pi] += 1;
                    polity_cells[pi] += r.cell_count;
                }
            }

            for (ci, cult) in self.cultures.iter().enumerate() {
                if cult.id.raw() as usize != ci {
                    return Err(CivilizationValidationError::InvalidCulture {
                        index: ci,
                        reason: "culture id must equal its dense index",
                    });
                }
                let hr = cult.hearth_region.raw() as usize;
                let Some(hearth) = self.regions.get(hr) else {
                    return Err(CivilizationValidationError::InvalidCulture {
                        index: ci,
                        reason: "hearth_region out of range",
                    });
                };
                if hearth.culture_id != Some(cult.id) {
                    return Err(CivilizationValidationError::InvalidCulture {
                        index: ci,
                        reason: "hearth_region must belong to this culture",
                    });
                }
                let hc = cult.hearth_cell.raw() as usize;
                if hc >= n || self.cell_region[hc] != Some(cult.hearth_region) {
                    return Err(CivilizationValidationError::InvalidCulture {
                        index: ci,
                        reason: "hearth_cell must belong to hearth_region",
                    });
                }
                if cult.region_count == 0
                    || cult.region_count != culture_regions[ci]
                    || cult.cell_count != culture_cells[ci]
                {
                    return Err(CivilizationValidationError::InvalidCulture {
                        index: ci,
                        reason: "region_count/cell_count mismatch",
                    });
                }
                if cult.color_index >= CIVILIZATION_PALETTE_SLOTS {
                    return Err(CivilizationValidationError::InvalidCulture {
                        index: ci,
                        reason: "color_index out of palette range",
                    });
                }
            }

            for (pi, pol) in self.polities.iter().enumerate() {
                if pol.id.raw() as usize != pi {
                    return Err(CivilizationValidationError::InvalidPolity {
                        index: pi,
                        reason: "polity id must equal its dense index",
                    });
                }
                if pol.primary_culture.raw() as usize >= self.cultures.len() {
                    return Err(CivilizationValidationError::InvalidPolity {
                        index: pi,
                        reason: "primary_culture out of range",
                    });
                }
                let cr = pol.capital_region.raw() as usize;
                let Some(cap_reg) = self.regions.get(cr) else {
                    return Err(CivilizationValidationError::InvalidPolity {
                        index: pi,
                        reason: "capital_region out of range",
                    });
                };
                if cap_reg.polity_id != Some(pol.id) {
                    return Err(CivilizationValidationError::InvalidPolity {
                        index: pi,
                        reason: "capital_region must belong to this polity",
                    });
                }
                if cap_reg.culture_id != Some(pol.primary_culture) {
                    return Err(CivilizationValidationError::InvalidPolity {
                        index: pi,
                        reason: "capital_region culture must match polity primary_culture",
                    });
                }
                let cc = pol.capital_cell.raw() as usize;
                if cc >= n || self.cell_region[cc] != Some(pol.capital_region) {
                    return Err(CivilizationValidationError::InvalidPolity {
                        index: pi,
                        reason: "capital_cell must belong to capital_region",
                    });
                }
                if pol.region_count == 0
                    || pol.region_count != polity_regions[pi]
                    || pol.cell_count != polity_cells[pi]
                {
                    return Err(CivilizationValidationError::InvalidPolity {
                        index: pi,
                        reason: "region_count/cell_count mismatch",
                    });
                }
                if pol.color_index >= CIVILIZATION_PALETTE_SLOTS {
                    return Err(CivilizationValidationError::InvalidPolity {
                        index: pi,
                        reason: "color_index out of palette range",
                    });
                }
            }
        }

        let recomputed = compute_civilization_fingerprint(
            self.model_version,
            self.mode,
            &self.atlas_fingerprint,
            &self.habitat_fingerprint,
            &self.regions,
            &self.cultures,
            &self.polities,
            &self.cell_region,
        );
        if self.fingerprint != recomputed {
            return Err(CivilizationValidationError::FingerprintMismatch);
        }
        Ok(())
    }

    /// Validates this snapshot against the paired upstream [`AtlasTerrainSnapshot`] and
    /// [`HabitatSnapshot`], verifying fingerprints, traversable land ownership, and single-component
    /// connectedness of every natural region.
    ///
    /// # Errors
    ///
    /// Returns [`CivilizationValidationError`] on any cross-layer mismatch.
    pub fn validate_against(
        &self,
        atlas: &AtlasTerrainSnapshot,
        habitat: &HabitatSnapshot,
    ) -> Result<(), CivilizationValidationError> {
        self.validate()?;
        if self.atlas_fingerprint != *atlas.fingerprint() {
            return Err(CivilizationValidationError::AtlasFingerprintMismatch);
        }
        if self.habitat_fingerprint != *habitat.fingerprint() {
            return Err(CivilizationValidationError::HabitatFingerprintMismatch);
        }
        let surface = atlas.surface();
        let cells = surface.cells();
        let edges = surface.edges();
        let n = cells.len();
        if self.cell_region.len() != n {
            return Err(CivilizationValidationError::CellCountMismatch {
                expected: n,
                actual: self.cell_region.len(),
            });
        }
        if self.mode == HumanGeographyMode::Geographic {
            return Ok(());
        }

        let edge_cost = habitat.land_edge_cost();
        let mut visited = vec![false; n];
        let mut queue = VecDeque::new();
        for (ri, r) in self.regions.iter().enumerate() {
            let start = r.seed_cell.raw() as usize;
            visited[start] = true;
            queue.push_back(start);
            let mut reached = 0usize;
            while let Some(u) = queue.pop_front() {
                reached += 1;
                for &eid in &cells[u].boundary_edges {
                    let ei = eid.raw() as usize;
                    if !edge_cost[ei].is_finite() {
                        continue;
                    }
                    let e = &edges[ei];
                    let v = if e.cells[0].raw() as usize == u {
                        e.cells[1].raw() as usize
                    } else {
                        e.cells[0].raw() as usize
                    };
                    if !visited[v] && self.cell_region[v] == Some(r.id) {
                        visited[v] = true;
                        queue.push_back(v);
                    }
                }
            }
            if reached != r.cell_count as usize {
                return Err(CivilizationValidationError::DisconnectedRegion {
                    region: ri,
                    visited: reached,
                    total: r.cell_count as usize,
                });
            }
        }
        Ok(())
    }
}

#[allow(clippy::too_many_arguments)]
fn compute_civilization_fingerprint(
    model_version: u32,
    mode: HumanGeographyMode,
    atlas_fingerprint: &[u8; 32],
    habitat_fingerprint: &[u8; 32],
    regions: &[NaturalRegion],
    cultures: &[Culture],
    polities: &[Polity],
    cell_region: &[Option<RegionId>],
) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"sekai.human.civilization.v1\0");
    hasher.update(&model_version.to_le_bytes());
    hasher.update(&[mode.wire_tag()]);
    hasher.update(atlas_fingerprint);
    hasher.update(habitat_fingerprint);

    hasher.update(&(regions.len() as u64).to_le_bytes());
    for r in regions {
        hasher.update(&r.id.raw().to_le_bytes());
        hasher.update(&r.seed_cell.raw().to_le_bytes());
        hasher.update(&r.landmass_component.to_le_bytes());
        hasher.update(&r.cell_count.to_le_bytes());
        update_f32_le(
            &mut hasher,
            &[
                r.area_km2,
                r.total_habitability_area,
                r.mean_habitability,
                r.mean_annual_temp_c,
                r.mean_annual_precip_mm,
                r.mean_elevation_m,
            ],
        );
        hasher.update(&r.dominant_biome.to_le_bytes());
        let flags = u8::from(r.is_coastal)
            | (u8::from(r.has_natural_harbor) << 1)
            | (u8::from(r.has_major_river) << 2)
            | (u8::from(r.has_unfrozen_lake) << 3);
        hasher.update(&[flags]);
        hasher.update(&r.culture_id.map_or(u32::MAX, CultureId::raw).to_le_bytes());
        hasher.update(&r.polity_id.map_or(u32::MAX, PolityId::raw).to_le_bytes());
    }

    hasher.update(&(cultures.len() as u64).to_le_bytes());
    for c in cultures {
        hasher.update(&c.id.raw().to_le_bytes());
        hasher.update(&[c.archetype as u8, c.color_index]);
        hasher.update(&c.hearth_region.raw().to_le_bytes());
        hasher.update(&c.hearth_cell.raw().to_le_bytes());
        hasher.update(&c.region_count.to_le_bytes());
        hasher.update(&c.cell_count.to_le_bytes());
        update_f32_le(
            &mut hasher,
            &[c.hearth_mean_temp_c, c.area_km2, c.total_habitability_area],
        );
    }

    hasher.update(&(polities.len() as u64).to_le_bytes());
    for p in polities {
        hasher.update(&p.id.raw().to_le_bytes());
        hasher.update(&p.primary_culture.raw().to_le_bytes());
        hasher.update(&[p.archetype as u8, u8::from(p.is_maritime), p.color_index]);
        hasher.update(&p.capital_region.raw().to_le_bytes());
        hasher.update(&p.capital_cell.raw().to_le_bytes());
        hasher.update(&p.region_count.to_le_bytes());
        hasher.update(&p.cell_count.to_le_bytes());
        update_f32_le(&mut hasher, &[p.area_km2, p.total_habitability_area]);
    }

    hasher.update(&(cell_region.len() as u64).to_le_bytes());
    for &rid_opt in cell_region {
        hasher.update(&rid_opt.map_or(u32::MAX, RegionId::raw).to_le_bytes());
    }
    *hasher.finalize().as_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_region(
        id: u32,
        seed_cell: u32,
        culture_id: Option<CultureId>,
        polity_id: Option<PolityId>,
    ) -> NaturalRegion {
        NaturalRegion {
            id: RegionId::new(id),
            seed_cell: CellId::from_raw(seed_cell),
            landmass_component: 0,
            cell_count: 1,
            area_km2: 15_000.0,
            total_habitability_area: 10_000.0,
            mean_habitability: 65.0,
            mean_annual_temp_c: 15.0,
            mean_annual_precip_mm: 850.0,
            mean_elevation_m: 120.0,
            dominant_biome: 4,
            is_coastal: true,
            has_natural_harbor: false,
            has_major_river: true,
            has_unfrozen_lake: false,
            culture_id,
            polity_id,
        }
    }

    #[test]
    fn geographic_mode_validates_empty_and_rejects_populated_regions() {
        let empty = CivilizationSnapshot::try_new_geographic([1u8; 32], [2u8; 32], 4)
            .expect("empty geographic snapshot must validate");
        assert_eq!(empty.mode(), HumanGeographyMode::Geographic);
        assert!(empty.validate().is_ok());

        let err = CivilizationSnapshot::try_new(
            HumanGeographyMode::Geographic,
            [1u8; 32],
            [2u8; 32],
            vec![sample_region(0, 0, None, None)],
            Vec::new(),
            Vec::new(),
            vec![Some(RegionId::new(0)), None, None, None],
        );
        assert!(matches!(
            err,
            Err(CivilizationValidationError::NonEmptyGeographicMode { .. })
        ));
    }

    #[test]
    fn civilization_snapshot_rejects_polity_on_wilderness_and_validates_clean_hierarchy() {
        let culture = Culture {
            id: CultureId::new(0),
            archetype: CultureArchetype::Agrarian,
            hearth_region: RegionId::new(0),
            hearth_cell: CellId::from_raw(0),
            hearth_mean_temp_c: 15.0,
            region_count: 1,
            cell_count: 1,
            area_km2: 15_000.0,
            total_habitability_area: 10_000.0,
            color_index: 0,
        };
        let polity = Polity {
            id: PolityId::new(0),
            primary_culture: CultureId::new(0),
            archetype: CultureArchetype::Agrarian,
            is_maritime: false,
            capital_region: RegionId::new(0),
            capital_cell: CellId::from_raw(0),
            region_count: 1,
            cell_count: 1,
            area_km2: 15_000.0,
            total_habitability_area: 10_000.0,
            color_index: 0,
        };

        // Valid minimal hierarchy: cell 0 settled + claimed, cell 1 wilderness, cell 2 ocean.
        let valid_a = CivilizationSnapshot::try_new(
            HumanGeographyMode::Civilization,
            [3u8; 32],
            [4u8; 32],
            vec![
                sample_region(0, 0, Some(CultureId::new(0)), Some(PolityId::new(0))),
                sample_region(1, 1, None, None),
            ],
            vec![culture],
            vec![polity],
            vec![Some(RegionId::new(0)), Some(RegionId::new(1)), None],
        )
        .expect("consistent M4 hierarchy must validate");
        let valid_b = CivilizationSnapshot::try_new(
            HumanGeographyMode::Civilization,
            [3u8; 32],
            [4u8; 32],
            vec![
                sample_region(0, 0, Some(CultureId::new(0)), Some(PolityId::new(0))),
                sample_region(1, 1, None, None),
            ],
            vec![culture],
            vec![polity],
            vec![Some(RegionId::new(0)), Some(RegionId::new(1)), None],
        )
        .expect("identical inputs must validate");
        assert_eq!(valid_a.fingerprint(), valid_b.fingerprint());

        // Reject polity claiming a wilderness region (culture_id = None).
        let bad = CivilizationSnapshot::try_new(
            HumanGeographyMode::Civilization,
            [3u8; 32],
            [4u8; 32],
            vec![sample_region(0, 0, None, Some(PolityId::new(0)))],
            vec![culture],
            vec![polity],
            vec![Some(RegionId::new(0)), None],
        );
        assert!(matches!(
            bad,
            Err(CivilizationValidationError::InvalidRegion { .. })
        ));
    }
}
