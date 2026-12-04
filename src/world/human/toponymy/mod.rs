//! M5 authoritative place-name contracts on truth layer T (M5 spec §3, §7).
//!
//! Names are deterministic attributes of published M4 cultures/polities, M2 settlements, and
//! M5b physical features (major river main stems, mountain ranges, seas and oceans). Only
//! specific names (专名) are published; generic terms (通名, e.g. `人`, `河`) are appended by
//! the presentation layer.

mod phonology;

use std::collections::HashSet;

use serde::Serialize;
use thiserror::Error;

pub(crate) use phonology::{
    forbidden_junction, write_zh_word, Coda, Onset, Orthography, Syllable, Vowel,
};

use phonology::is_transliteration_char;

use super::civilization::{CivilizationSnapshot, CultureId, HumanGeographyMode, PolityId};
use super::constants::{
    HUMAN_TOPONYMY_MODEL_VERSION, TOPONYM_MAX_LATIN_CHARS, TOPONYM_MAX_ZH_CHARS,
    TOPONYM_MIN_LATIN_CHARS, TOPONYM_MIN_ZH_CHARS,
};
use super::routes::{SettlementId, SettlementRouteSnapshot};
use crate::world::fingerprint::update_f32_le;
use crate::world::natural::{AtlasTerrainSnapshot, LandOceanKind};
use crate::world::CellId;

/// One specific name with its Latin spelling and Chinese transliteration.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
pub struct PlaceName {
    /// Capitalized ASCII Latin spelling (e.g. `Kalturo`).
    pub latin: String,
    /// Chinese transliteration of the same syllables (e.g. `卡尔图罗`).
    pub zh: String,
}

/// One named major river main stem (M5 spec §7).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct NamedRiver {
    /// Specific name.
    pub name: PlaceName,
    /// Main-stem cells ordered from source to mouth.
    pub cells: Vec<CellId>,
    /// Mean discharge of the mouth reach (`m^3/s`).
    pub mouth_discharge_m3_s: f32,
    /// Main-stem length (`km`).
    pub length_km: f32,
}

/// One named mountain range (M5 spec §7).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct NamedRange {
    /// Specific name.
    pub name: PlaceName,
    /// Member land cells.
    pub cells: Vec<CellId>,
    /// Total area (`km^2`).
    pub area_km2: f32,
    /// Highest exposed cell elevation (`m`).
    pub max_elevation_m: f32,
}

/// Sea (海) or ocean (洋) classification of a named water body.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[repr(u8)]
pub enum WaterBodyKind {
    /// Marginal or semi-enclosed sea.
    Sea = 0,
    /// Ocean basin at least as large as the smallest IHO ocean.
    Ocean = 1,
}

/// One named sea or ocean basin (M5 spec §7).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct NamedWaterBody {
    /// Specific name.
    pub name: PlaceName,
    /// Sea or ocean.
    pub kind: WaterBodyKind,
    /// Member ocean cells.
    pub cells: Vec<CellId>,
    /// Total area (`km^2`).
    pub area_km2: f32,
    /// Member cell farthest from any coast (basin peak).
    pub pole_cell: CellId,
}

/// All name tables of one [`ToponymySnapshot`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ToponymyTables {
    /// Culture names by [`CultureId`].
    pub cultures: Vec<PlaceName>,
    /// Polity names by [`PolityId`].
    pub polities: Vec<PlaceName>,
    /// Settlement names by [`SettlementId`].
    pub settlements: Vec<PlaceName>,
    /// Major rivers, largest mouth discharge first.
    pub rivers: Vec<NamedRiver>,
    /// Mountain ranges, largest first.
    pub ranges: Vec<NamedRange>,
    /// Seas and oceans, largest first.
    pub water_bodies: Vec<NamedWaterBody>,
}

/// Name table of a [`ToponymySnapshot`], used in validation errors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToponymTable {
    /// Culture (ethnonym) names.
    Cultures,
    /// Polity names.
    Polities,
    /// Settlement names.
    Settlements,
    /// Major rivers.
    Rivers,
    /// Mountain ranges.
    Ranges,
    /// Seas and oceans.
    WaterBodies,
}

/// Validation failures for [`ToponymySnapshot`].
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum ToponymyValidationError {
    /// Model version does not match [`HUMAN_TOPONYMY_MODEL_VERSION`].
    #[error("unsupported M5 toponymy model version {actual} (expected {expected})")]
    UnsupportedModelVersion { expected: u32, actual: u32 },
    /// Upstream M4 civilization fingerprint mismatch.
    #[error("toponymy civilization fingerprint does not match the paired CivilizationSnapshot")]
    CivilizationFingerprintMismatch,
    /// Upstream settlement-route fingerprint mismatch.
    #[error("toponymy settlement fingerprint does not match the paired SettlementRouteSnapshot")]
    SettlementRoutesFingerprintMismatch,
    /// Mode differs from the paired civilization snapshot.
    #[error("toponymy mode does not match the paired CivilizationSnapshot")]
    ModeMismatch,
    /// Cell count differs from the paired surface.
    #[error("toponymy cell count {actual} does not match surface cell count {expected}")]
    CellCountMismatch { expected: usize, actual: usize },
    /// A name table length differs from its upstream entity count.
    #[error("{table:?} name count {actual} does not match upstream count {expected}")]
    NameCountMismatch {
        table: ToponymTable,
        expected: usize,
        actual: usize,
    },
    /// Geographic mode has no cultures and therefore publishes no names.
    #[error("Geographic mode toponymy must not name {table:?}")]
    NonEmptyGeographicMode { table: ToponymTable },
    /// A name violates the spelling or length contract.
    #[error("invalid {table:?} name {index}: {reason}")]
    InvalidName {
        table: ToponymTable,
        index: usize,
        reason: &'static str,
    },
    /// A named feature's geometry or metrics violate the contract.
    #[error("invalid {table:?} feature {index}: {reason}")]
    InvalidFeature {
        table: ToponymTable,
        index: usize,
        reason: &'static str,
    },
    /// Two published names share the same Chinese form.
    #[error("duplicate Chinese place name {zh}")]
    DuplicateName { zh: String },
    /// Stored fingerprint does not match the recomputed payload hash.
    #[error("M5 toponymy snapshot fingerprint does not match its payload")]
    FingerprintMismatch,
}

/// Authoritative M5 place names.
#[derive(Debug, Clone, PartialEq)]
pub struct ToponymySnapshot {
    model_version: u32,
    mode: HumanGeographyMode,
    civilization_fingerprint: [u8; 32],
    settlement_routes_fingerprint: [u8; 32],
    fingerprint: [u8; 32],
    tables: ToponymyTables,
    cell_river: Vec<Option<u32>>,
    cell_range: Vec<Option<u32>>,
    cell_water_body: Vec<Option<u32>>,
}

impl ToponymySnapshot {
    /// Constructs and validates a snapshot, deriving per-cell feature lookups and computing
    /// its BLAKE3 fingerprint.
    ///
    /// # Arguments
    ///
    /// * `mode` - Human-geography mode of the paired civilization snapshot
    /// * `civilization_fingerprint` - Fingerprint of the paired [`CivilizationSnapshot`]
    /// * `settlement_routes_fingerprint` - Fingerprint of the paired [`SettlementRouteSnapshot`]
    /// * `cell_count` - Surface cell count
    /// * `tables` - All name tables
    ///
    /// # Errors
    ///
    /// Returns [`ToponymyValidationError`] if any name or feature violates the contract.
    pub fn try_new(
        mode: HumanGeographyMode,
        civilization_fingerprint: [u8; 32],
        settlement_routes_fingerprint: [u8; 32],
        cell_count: usize,
        tables: ToponymyTables,
    ) -> Result<Self, ToponymyValidationError> {
        let cell_river = feature_lookup(
            ToponymTable::Rivers,
            cell_count,
            tables.rivers.iter().map(|r| r.cells.as_slice()),
        )?;
        let cell_range = feature_lookup(
            ToponymTable::Ranges,
            cell_count,
            tables.ranges.iter().map(|r| r.cells.as_slice()),
        )?;
        let cell_water_body = feature_lookup(
            ToponymTable::WaterBodies,
            cell_count,
            tables.water_bodies.iter().map(|w| w.cells.as_slice()),
        )?;
        let mut snapshot = Self {
            model_version: HUMAN_TOPONYMY_MODEL_VERSION,
            mode,
            civilization_fingerprint,
            settlement_routes_fingerprint,
            fingerprint: [0; 32],
            tables,
            cell_river,
            cell_range,
            cell_water_body,
        };
        snapshot.fingerprint = snapshot.compute_fingerprint();
        snapshot.validate()?;
        Ok(snapshot)
    }

    /// Returns the deterministic BLAKE3 fingerprint of this snapshot.
    pub const fn fingerprint(&self) -> &[u8; 32] {
        &self.fingerprint
    }

    /// Returns the human-geography mode the names were generated for.
    pub const fn mode(&self) -> HumanGeographyMode {
        self.mode
    }

    /// Returns every name table.
    pub const fn tables(&self) -> &ToponymyTables {
        &self.tables
    }

    /// Looks up the name of a culture.
    pub fn culture_name(&self, id: CultureId) -> Option<&PlaceName> {
        self.tables.cultures.get(id.raw() as usize)
    }

    /// Looks up the name of a polity.
    pub fn polity_name(&self, id: PolityId) -> Option<&PlaceName> {
        self.tables.polities.get(id.raw() as usize)
    }

    /// Looks up the name of a settlement.
    pub fn settlement_name(&self, id: SettlementId) -> Option<&PlaceName> {
        self.tables.settlements.get(id.raw() as usize)
    }

    /// Returns the named river whose main stem passes through `cell`.
    pub fn river_at(&self, cell: CellId) -> Option<&NamedRiver> {
        let index = (*self.cell_river.get(cell.raw() as usize)?)?;
        self.tables.rivers.get(index as usize)
    }

    /// Returns the named mountain range containing `cell`.
    pub fn range_at(&self, cell: CellId) -> Option<&NamedRange> {
        let index = (*self.cell_range.get(cell.raw() as usize)?)?;
        self.tables.ranges.get(index as usize)
    }

    /// Returns the named sea or ocean containing `cell`.
    pub fn water_body_at(&self, cell: CellId) -> Option<&NamedWaterBody> {
        let index = (*self.cell_water_body.get(cell.raw() as usize)?)?;
        self.tables.water_bodies.get(index as usize)
    }

    /// Validates version, mode emptiness, names, feature geometry, and the fingerprint.
    ///
    /// # Errors
    ///
    /// Returns the first violated [`ToponymyValidationError`].
    pub fn validate(&self) -> Result<(), ToponymyValidationError> {
        if self.model_version != HUMAN_TOPONYMY_MODEL_VERSION {
            return Err(ToponymyValidationError::UnsupportedModelVersion {
                expected: HUMAN_TOPONYMY_MODEL_VERSION,
                actual: self.model_version,
            });
        }
        let names = self.named_tables();
        if self.mode == HumanGeographyMode::Geographic {
            if let Some((table, _)) = names.iter().find(|(_, list)| !list.is_empty()) {
                return Err(ToponymyValidationError::NonEmptyGeographicMode { table: *table });
            }
        }
        let mut seen: HashSet<&str> = HashSet::new();
        for (table, list) in &names {
            for (index, name) in list.iter().enumerate() {
                if let Err(reason) = check_place_name(name) {
                    return Err(ToponymyValidationError::InvalidName {
                        table: *table,
                        index,
                        reason,
                    });
                }
                if !seen.insert(&name.zh) {
                    return Err(ToponymyValidationError::DuplicateName {
                        zh: name.zh.clone(),
                    });
                }
            }
        }
        self.validate_feature_metrics()?;
        if self.fingerprint != self.compute_fingerprint() {
            return Err(ToponymyValidationError::FingerprintMismatch);
        }
        Ok(())
    }

    /// Validates this snapshot against its paired upstream snapshots: fingerprints, mode,
    /// entity counts, surface cell count, land ranges, and ocean water bodies.
    ///
    /// # Errors
    ///
    /// Returns the first violated [`ToponymyValidationError`].
    pub fn validate_against(
        &self,
        atlas: &AtlasTerrainSnapshot,
        civilization: &CivilizationSnapshot,
        settlement_routes: &SettlementRouteSnapshot,
    ) -> Result<(), ToponymyValidationError> {
        self.validate()?;
        if self.civilization_fingerprint != *civilization.fingerprint() {
            return Err(ToponymyValidationError::CivilizationFingerprintMismatch);
        }
        if self.settlement_routes_fingerprint != *settlement_routes.fingerprint() {
            return Err(ToponymyValidationError::SettlementRoutesFingerprintMismatch);
        }
        if self.mode != civilization.mode() {
            return Err(ToponymyValidationError::ModeMismatch);
        }
        let n = atlas.surface().cells().len();
        if self.cell_river.len() != n {
            return Err(ToponymyValidationError::CellCountMismatch {
                expected: n,
                actual: self.cell_river.len(),
            });
        }
        if self.mode == HumanGeographyMode::Geographic {
            // validate() already proved every table empty.
            return Ok(());
        }
        for (table, actual, expected) in [
            (
                ToponymTable::Cultures,
                self.tables.cultures.len(),
                civilization.cultures().len(),
            ),
            (
                ToponymTable::Polities,
                self.tables.polities.len(),
                civilization.polities().len(),
            ),
            (
                ToponymTable::Settlements,
                self.tables.settlements.len(),
                settlement_routes.settlements().len(),
            ),
        ] {
            if actual != expected {
                return Err(ToponymyValidationError::NameCountMismatch {
                    table,
                    expected,
                    actual,
                });
            }
        }
        let land_ocean = atlas.fields().land_ocean();
        let is_ocean = |c: &CellId| land_ocean.get(c.raw() as usize) == Some(LandOceanKind::Ocean);
        for (index, range) in self.tables.ranges.iter().enumerate() {
            if range.cells.iter().any(is_ocean) {
                return Err(ToponymyValidationError::InvalidFeature {
                    table: ToponymTable::Ranges,
                    index,
                    reason: "range contains an ocean cell",
                });
            }
        }
        for (index, body) in self.tables.water_bodies.iter().enumerate() {
            if !body.cells.iter().all(is_ocean) {
                return Err(ToponymyValidationError::InvalidFeature {
                    table: ToponymTable::WaterBodies,
                    index,
                    reason: "water body contains a land cell",
                });
            }
        }
        Ok(())
    }

    fn named_tables(&self) -> [(ToponymTable, Vec<&PlaceName>); 6] {
        let t = &self.tables;
        [
            (ToponymTable::Cultures, t.cultures.iter().collect()),
            (ToponymTable::Polities, t.polities.iter().collect()),
            (ToponymTable::Settlements, t.settlements.iter().collect()),
            (
                ToponymTable::Rivers,
                t.rivers.iter().map(|r| &r.name).collect(),
            ),
            (
                ToponymTable::Ranges,
                t.ranges.iter().map(|r| &r.name).collect(),
            ),
            (
                ToponymTable::WaterBodies,
                t.water_bodies.iter().map(|w| &w.name).collect(),
            ),
        ]
    }

    fn validate_feature_metrics(&self) -> Result<(), ToponymyValidationError> {
        let invalid = |table, index, reason| ToponymyValidationError::InvalidFeature {
            table,
            index,
            reason,
        };
        for (index, river) in self.tables.rivers.iter().enumerate() {
            if river.cells.len() < 2 {
                return Err(invalid(
                    ToponymTable::Rivers,
                    index,
                    "main stem needs two cells",
                ));
            }
            if !(river.mouth_discharge_m3_s > 0.0 && river.length_km > 0.0)
                || !river.length_km.is_finite()
                || !river.mouth_discharge_m3_s.is_finite()
            {
                return Err(invalid(ToponymTable::Rivers, index, "non-positive metric"));
            }
        }
        for (index, range) in self.tables.ranges.iter().enumerate() {
            if !(range.area_km2 > 0.0 && range.area_km2.is_finite())
                || !range.max_elevation_m.is_finite()
            {
                return Err(invalid(ToponymTable::Ranges, index, "invalid metric"));
            }
        }
        for (index, body) in self.tables.water_bodies.iter().enumerate() {
            if !(body.area_km2 > 0.0 && body.area_km2.is_finite()) {
                return Err(invalid(ToponymTable::WaterBodies, index, "invalid area"));
            }
            if !body.cells.contains(&body.pole_cell) {
                return Err(invalid(
                    ToponymTable::WaterBodies,
                    index,
                    "pole cell outside the water body",
                ));
            }
        }
        Ok(())
    }

    fn compute_fingerprint(&self) -> [u8; 32] {
        let mut hasher = blake3::Hasher::new();
        hasher.update(b"sekai.human.toponymy.v2\0");
        hasher.update(&self.model_version.to_le_bytes());
        hasher.update(&[self.mode.wire_tag()]);
        hasher.update(&self.civilization_fingerprint);
        hasher.update(&self.settlement_routes_fingerprint);
        hasher.update(&(self.cell_river.len() as u64).to_le_bytes());
        let hash_name = |hasher: &mut blake3::Hasher, name: &PlaceName| {
            // Length prefixes keep adjacent strings unambiguous in the hash stream.
            for text in [&name.latin, &name.zh] {
                hasher.update(&(text.len() as u64).to_le_bytes());
                hasher.update(text.as_bytes());
            }
        };
        let hash_cells = |hasher: &mut blake3::Hasher, cells: &[CellId]| {
            hasher.update(&(cells.len() as u64).to_le_bytes());
            for cell in cells {
                hasher.update(&cell.raw().to_le_bytes());
            }
        };
        let t = &self.tables;
        for list in [&t.cultures, &t.polities, &t.settlements] {
            hasher.update(&(list.len() as u64).to_le_bytes());
            for name in list {
                hash_name(&mut hasher, name);
            }
        }
        hasher.update(&(t.rivers.len() as u64).to_le_bytes());
        for river in &t.rivers {
            hash_name(&mut hasher, &river.name);
            hash_cells(&mut hasher, &river.cells);
            update_f32_le(&mut hasher, &[river.mouth_discharge_m3_s, river.length_km]);
        }
        hasher.update(&(t.ranges.len() as u64).to_le_bytes());
        for range in &t.ranges {
            hash_name(&mut hasher, &range.name);
            hash_cells(&mut hasher, &range.cells);
            update_f32_le(&mut hasher, &[range.area_km2, range.max_elevation_m]);
        }
        hasher.update(&(t.water_bodies.len() as u64).to_le_bytes());
        for body in &t.water_bodies {
            hash_name(&mut hasher, &body.name);
            hasher.update(&[body.kind as u8]);
            hash_cells(&mut hasher, &body.cells);
            update_f32_le(&mut hasher, &[body.area_km2]);
            hasher.update(&body.pole_cell.raw().to_le_bytes());
        }
        *hasher.finalize().as_bytes()
    }
}

/// Builds the cell -> feature index lookup, rejecting out-of-range cells and cells claimed
/// by two features of the same table.
fn feature_lookup<'a>(
    table: ToponymTable,
    cell_count: usize,
    features: impl Iterator<Item = &'a [CellId]>,
) -> Result<Vec<Option<u32>>, ToponymyValidationError> {
    let mut lookup = vec![None; cell_count];
    for (index, cells) in features.enumerate() {
        if cells.is_empty() {
            return Err(ToponymyValidationError::InvalidFeature {
                table,
                index,
                reason: "feature has no cells",
            });
        }
        for cell in cells {
            let slot = lookup.get_mut(cell.raw() as usize).ok_or(
                ToponymyValidationError::InvalidFeature {
                    table,
                    index,
                    reason: "feature cell out of range",
                },
            )?;
            if slot.is_some_and(|other| other != index as u32) {
                return Err(ToponymyValidationError::InvalidFeature {
                    table,
                    index,
                    reason: "cell claimed by two features",
                });
            }
            *slot = Some(index as u32);
        }
    }
    Ok(lookup)
}

/// Checks the per-name spelling and length contract (spec §3.3 item 3).
///
/// # Errors
///
/// Returns a static reason describing the first violated rule.
pub(crate) fn check_place_name(name: &PlaceName) -> Result<(), &'static str> {
    let latin_len = name.latin.len();
    if !(TOPONYM_MIN_LATIN_CHARS..=TOPONYM_MAX_LATIN_CHARS).contains(&latin_len) {
        return Err("Latin length out of bounds");
    }
    let mut chars = name.latin.chars();
    if !chars.next().is_some_and(|c| c.is_ascii_uppercase()) {
        return Err("Latin name must start with an ASCII capital");
    }
    if !chars.all(|c| c.is_ascii_lowercase()) {
        return Err("Latin name must continue with ASCII lowercase letters");
    }
    let zh_len = name.zh.chars().count();
    if !(TOPONYM_MIN_ZH_CHARS..=TOPONYM_MAX_ZH_CHARS).contains(&zh_len) {
        return Err("Chinese length out of bounds");
    }
    if !name.zh.chars().all(is_transliteration_char) {
        return Err("Chinese name uses a character outside the transliteration table");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(latin: &str, zh: &str) -> PlaceName {
        PlaceName {
            latin: latin.to_owned(),
            zh: zh.to_owned(),
        }
    }

    fn snapshot(
        mode: HumanGeographyMode,
        tables: ToponymyTables,
    ) -> Result<ToponymySnapshot, ToponymyValidationError> {
        ToponymySnapshot::try_new(mode, [1; 32], [2; 32], 16, tables)
    }

    fn civilization(
        settlements: Vec<PlaceName>,
    ) -> Result<ToponymySnapshot, ToponymyValidationError> {
        snapshot(
            HumanGeographyMode::Civilization,
            ToponymyTables {
                settlements,
                ..ToponymyTables::default()
            },
        )
    }

    #[test]
    fn snapshot_rejects_duplicate_chinese_forms_and_bad_spelling() {
        assert!(civilization(vec![name("Kalturo", "卡尔图罗"), name("Tava", "塔瓦")]).is_ok());
        // Distinct Latin forms colliding in Chinese (r/l merge) are still duplicates on the map.
        assert_eq!(
            civilization(vec![name("Kala", "卡拉"), name("Kara", "卡拉")]),
            Err(ToponymyValidationError::DuplicateName {
                zh: "卡拉".to_owned()
            })
        );
        for bad in [
            name("kalturo", "卡尔图罗"),
            name("Kal", "卡尔"),
            name("Kalturo", "卡尔图罗京"),
            name("Kalturo", "卡尔图罗罗罗"),
        ] {
            assert!(matches!(
                civilization(vec![bad]),
                Err(ToponymyValidationError::InvalidName { .. })
            ));
        }
    }

    #[test]
    fn geographic_mode_rejects_any_name_and_fingerprint_tracks_payload() {
        let err = snapshot(
            HumanGeographyMode::Geographic,
            ToponymyTables {
                settlements: vec![name("Vanen", "瓦嫩")],
                ..ToponymyTables::default()
            },
        );
        assert_eq!(
            err,
            Err(ToponymyValidationError::NonEmptyGeographicMode {
                table: ToponymTable::Settlements
            })
        );
        let a = civilization(vec![name("Tava", "塔瓦")]).expect("valid");
        let b = civilization(vec![name("Tavo", "塔沃")]).expect("valid");
        assert_ne!(a.fingerprint(), b.fingerprint());
        let mut tampered = a.clone();
        tampered.tables.settlements[0] = name("Tavo", "塔沃");
        assert_eq!(
            tampered.validate(),
            Err(ToponymyValidationError::FingerprintMismatch)
        );
    }

    #[test]
    fn features_are_disjoint_per_table_and_indexed_by_cell() {
        let range = |zh: &str, latin: &str, cells: &[u32]| NamedRange {
            name: name(latin, zh),
            cells: cells.iter().copied().map(CellId::from_raw).collect(),
            area_km2: 1.0e5,
            max_elevation_m: 3_000.0,
        };
        let ok = snapshot(
            HumanGeographyMode::Civilization,
            ToponymyTables {
                ranges: vec![range("塔瓦", "Tava", &[1, 2]), range("卡拉", "Kala", &[3])],
                ..ToponymyTables::default()
            },
        )
        .expect("disjoint ranges");
        assert_eq!(
            ok.range_at(CellId::from_raw(3)).map(|r| r.name.zh.as_str()),
            Some("卡拉")
        );
        assert!(ok.range_at(CellId::from_raw(0)).is_none());
        let overlapping = snapshot(
            HumanGeographyMode::Civilization,
            ToponymyTables {
                ranges: vec![range("塔瓦", "Tava", &[1, 2]), range("卡拉", "Kala", &[2])],
                ..ToponymyTables::default()
            },
        );
        assert!(matches!(
            overlapping,
            Err(ToponymyValidationError::InvalidFeature {
                reason: "cell claimed by two features",
                ..
            })
        ));
    }
}
