//! M5 authoritative place-name contracts on truth layer T (M5 spec §3).
//!
//! Names are deterministic attributes of published M4 cultures/polities and M2 settlements.
//! Only specific names (专名) are published; generic terms (通名, e.g. `人`) are appended by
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

/// One specific name with its Latin spelling and Chinese transliteration.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
pub struct PlaceName {
    /// Capitalized ASCII Latin spelling (e.g. `Kalturo`).
    pub latin: String,
    /// Chinese transliteration of the same syllables (e.g. `卡尔图罗`).
    pub zh: String,
}

/// Name table of a [`ToponymySnapshot`], used in validation errors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToponymTable {
    /// Culture (ethnonym) names by [`CultureId`].
    Cultures,
    /// Polity names by [`PolityId`].
    Polities,
    /// Settlement names by [`SettlementId`].
    Settlements,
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
    /// Two published names share the same Chinese form.
    #[error("duplicate Chinese place name {zh}")]
    DuplicateName { zh: String },
    /// Stored fingerprint does not match the recomputed payload hash.
    #[error("M5 toponymy snapshot fingerprint does not match its payload")]
    FingerprintMismatch,
}

/// Authoritative M5 place names for cultures, polities, and settlements.
#[derive(Debug, Clone, PartialEq)]
pub struct ToponymySnapshot {
    model_version: u32,
    mode: HumanGeographyMode,
    civilization_fingerprint: [u8; 32],
    settlement_routes_fingerprint: [u8; 32],
    fingerprint: [u8; 32],
    culture_names: Vec<PlaceName>,
    polity_names: Vec<PlaceName>,
    settlement_names: Vec<PlaceName>,
}

impl ToponymySnapshot {
    /// Constructs and validates a snapshot, computing its BLAKE3 fingerprint.
    ///
    /// # Arguments
    ///
    /// * `mode` - Human-geography mode of the paired civilization snapshot
    /// * `civilization_fingerprint` - Fingerprint of the paired [`CivilizationSnapshot`]
    /// * `settlement_routes_fingerprint` - Fingerprint of the paired [`SettlementRouteSnapshot`]
    /// * `culture_names`, `polity_names`, `settlement_names` - Dense name tables by entity id
    ///
    /// # Errors
    ///
    /// Returns [`ToponymyValidationError`] if any name violates the contract (spec §3.3).
    pub fn try_new(
        mode: HumanGeographyMode,
        civilization_fingerprint: [u8; 32],
        settlement_routes_fingerprint: [u8; 32],
        culture_names: Vec<PlaceName>,
        polity_names: Vec<PlaceName>,
        settlement_names: Vec<PlaceName>,
    ) -> Result<Self, ToponymyValidationError> {
        let mut snapshot = Self {
            model_version: HUMAN_TOPONYMY_MODEL_VERSION,
            mode,
            civilization_fingerprint,
            settlement_routes_fingerprint,
            fingerprint: [0; 32],
            culture_names,
            polity_names,
            settlement_names,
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

    /// Returns culture names in dense [`CultureId`] order (empty in Geographic mode).
    pub fn culture_names(&self) -> &[PlaceName] {
        &self.culture_names
    }

    /// Returns polity names in dense [`PolityId`] order (empty in Geographic mode).
    pub fn polity_names(&self) -> &[PlaceName] {
        &self.polity_names
    }

    /// Returns settlement names in dense [`SettlementId`] order (empty in Geographic mode).
    pub fn settlement_names(&self) -> &[PlaceName] {
        &self.settlement_names
    }

    /// Looks up the name of a culture.
    pub fn culture_name(&self, id: CultureId) -> Option<&PlaceName> {
        self.culture_names.get(id.raw() as usize)
    }

    /// Looks up the name of a polity.
    pub fn polity_name(&self, id: PolityId) -> Option<&PlaceName> {
        self.polity_names.get(id.raw() as usize)
    }

    /// Looks up the name of a settlement.
    pub fn settlement_name(&self, id: SettlementId) -> Option<&PlaceName> {
        self.settlement_names.get(id.raw() as usize)
    }

    /// Validates version, mode emptiness, spelling/length bounds, global Chinese-form
    /// uniqueness, and the fingerprint.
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
        if self.mode == HumanGeographyMode::Geographic {
            for (table, names) in self.tables() {
                if !names.is_empty() {
                    return Err(ToponymyValidationError::NonEmptyGeographicMode { table });
                }
            }
        }
        let mut seen: HashSet<&str> = HashSet::new();
        for (table, names) in self.tables() {
            for (index, name) in names.iter().enumerate() {
                if let Err(reason) = check_place_name(name) {
                    return Err(ToponymyValidationError::InvalidName {
                        table,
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
        if self.fingerprint != self.compute_fingerprint() {
            return Err(ToponymyValidationError::FingerprintMismatch);
        }
        Ok(())
    }

    /// Validates this snapshot against its paired upstream snapshots.
    ///
    /// # Errors
    ///
    /// Returns [`ToponymyValidationError`] on fingerprint, mode, or count mismatch.
    pub fn validate_against(
        &self,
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
        if self.mode == HumanGeographyMode::Geographic {
            // validate() already proved every table empty.
            return Ok(());
        }
        for (table, actual, expected) in [
            (
                ToponymTable::Cultures,
                self.culture_names.len(),
                civilization.cultures().len(),
            ),
            (
                ToponymTable::Polities,
                self.polity_names.len(),
                civilization.polities().len(),
            ),
            (
                ToponymTable::Settlements,
                self.settlement_names.len(),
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
        Ok(())
    }

    fn tables(&self) -> [(ToponymTable, &[PlaceName]); 3] {
        [
            (ToponymTable::Cultures, &self.culture_names),
            (ToponymTable::Polities, &self.polity_names),
            (ToponymTable::Settlements, &self.settlement_names),
        ]
    }

    fn compute_fingerprint(&self) -> [u8; 32] {
        let mut hasher = blake3::Hasher::new();
        hasher.update(b"sekai.human.toponymy.v1\0");
        hasher.update(&self.model_version.to_le_bytes());
        hasher.update(&[self.mode.wire_tag()]);
        hasher.update(&self.civilization_fingerprint);
        hasher.update(&self.settlement_routes_fingerprint);
        for (_, names) in self.tables() {
            hasher.update(&(names.len() as u64).to_le_bytes());
            for name in names {
                // Length prefixes keep adjacent strings unambiguous in the hash stream.
                for text in [&name.latin, &name.zh] {
                    hasher.update(&(text.len() as u64).to_le_bytes());
                    hasher.update(text.as_bytes());
                }
            }
        }
        *hasher.finalize().as_bytes()
    }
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

    fn civilization(
        settlements: Vec<PlaceName>,
    ) -> Result<ToponymySnapshot, ToponymyValidationError> {
        ToponymySnapshot::try_new(
            HumanGeographyMode::Civilization,
            [1; 32],
            [2; 32],
            Vec::new(),
            Vec::new(),
            settlements,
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
        let err = ToponymySnapshot::try_new(
            HumanGeographyMode::Geographic,
            [1; 32],
            [2; 32],
            Vec::new(),
            Vec::new(),
            vec![name("Vanen", "瓦嫩")],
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
        tampered.settlement_names[0] = name("Tavo", "塔沃");
        assert_eq!(
            tampered.validate(),
            Err(ToponymyValidationError::FingerprintMismatch)
        );
    }
}
