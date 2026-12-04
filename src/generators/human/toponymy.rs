//! M5 procedural toponymy: one naming language per M4 culture (O'Leary 2015,
//! `mewo2/naming-language`) restricted to a Chinese-transliterable phoneme inventory
//! (M5 spec §2).

use std::collections::{BTreeMap, HashSet};

use rand::{Rng, SeedableRng};
use rand_chacha::ChaCha8Rng;
use thiserror::Error;

use super::geofeatures::{extract_main_stems, extract_ranges, extract_water_bodies};
use crate::engine::BuildCancellation;
use crate::world::human::constants::{TOPONYM_MAX_NAME_ATTEMPTS, TOPONYM_MAX_SYLLABLE_ATTEMPTS};
use crate::world::human::{
    check_place_name, forbidden_junction, write_zh_word, CivilizationSnapshot, Coda, CultureId,
    HumanGeographyMode, NamedRange, NamedRiver, NamedWaterBody, Onset, Orthography, PlaceName,
    SettlementRouteSnapshot, Syllable, ToponymySnapshot, ToponymyTables, ToponymyValidationError,
    Vowel, MAJOR_RIVER_DISCHARGE_M3_S,
};
use crate::world::natural::AtlasTerrainSnapshot;
use crate::world::spatial::nearest_label;
use crate::world::CellId;

/// Domain separator for per-language random streams.
const LANGUAGE_SEED_DOMAIN: &[u8] = b"sekai.human.toponymy.language.v1\0";

/// O'Leary consonant presets projected onto the transliterable onset inventory (spec §2.2).
const CONSONANT_SETS: [&[Onset]; 7] = {
    use Onset::{Ch, Sh, B, D, F, G, H, J, K, L, M, N, P, R, S, T, V, W, Y, Z};
    [
        &[P, T, K, M, N, L, S],
        &[P, T, K, B, D, G, M, N, L, R, S, Z, Sh, Ch],
        &[P, T, K, M, N, H],
        &[H, K, L, M, N, P, W],
        &[P, T, K, V, S, G, R, M, N, L, Y],
        &[T, K, D, G, M, N, S, Sh, R, F, L, W, Y, H],
        &[B, P, D, T, G, K, M, N, L, R, S, Z, F, V, H, Sh, Ch, J, W, Y],
    ]
};
/// O'Leary vowel presets restricted to monophthongs.
const VOWEL_SETS: [&[Vowel]; 4] = {
    use Vowel::{A, E, I, O, U};
    [&[A, E, I, O, U], &[A, I, U], &[A, E, I, U], &[A, I, O, U]]
};
/// O'Leary final-consonant presets restricted to transliterable codas.
const CODA_SETS: [&[Coda]; 5] = {
    use Coda::{L, N, R, S};
    [&[N], &[N, S], &[R, L], &[S], &[N, R, L, S]]
};
/// O'Leary orthography presets for the two digraph onsets.
const SH_SPELLINGS: [&str; 4] = ["sh", "sch", "x", "sj"];
const CH_SPELLINGS: [&str; 4] = ["ch", "tch", "c", "tj"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Presence {
    Always,
    Optional,
    Never,
}

/// O'Leary syllable structures containing only C/V/F slots: `CV`, `CVF`, `CVF?`, `C?V`,
/// `C?VF`, `C?VF?` as `(onset, coda)` presence pairs.
const STRUCTURES: [(Presence, Presence); 6] = [
    (Presence::Always, Presence::Never),
    (Presence::Always, Presence::Always),
    (Presence::Always, Presence::Optional),
    (Presence::Optional, Presence::Never),
    (Presence::Optional, Presence::Always),
    (Presence::Optional, Presence::Optional),
];

/// Semantic morpheme keys (O'Leary `getMorpheme(lang, key)`); `Generic` is the unkeyed pool.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NameKey {
    Generic = 0,
    Culture,
    Polity,
    Settlement,
    River,
    Range,
    Sea,
}

impl NameKey {
    const COUNT: usize = 7;

    const fn label(self) -> &'static str {
        match self {
            Self::Generic => "generic",
            Self::Culture => "culture",
            Self::Polity => "polity",
            Self::Settlement => "settlement",
            Self::River => "river",
            Self::Range => "range",
            Self::Sea => "sea",
        }
    }
}

/// Errors returned by [`ToponymyGenerator::generate`].
#[derive(Debug, Error)]
pub enum ToponymyGenerationError {
    /// Generation stopped because the caller cancelled the build.
    #[error("toponymy generation cancelled")]
    Cancelled,
    /// A language could not produce a fresh valid name within the attempt bound.
    #[error("naming language {language} exhausted its {key} name space")]
    NameSpaceExhausted { language: u64, key: &'static str },
    /// An entity references a culture absent from the civilization snapshot.
    #[error("{entity} {index} has no valid culture for naming")]
    MissingCulture { entity: &'static str, index: u32 },
    /// The produced snapshot failed validation.
    #[error("toponymy validation failed: {0}")]
    Validation(#[from] ToponymyValidationError),
}

/// One sampled naming language with its morpheme, word, and name memory.
struct Language {
    index: u64,
    rng: ChaCha8Rng,
    consonants: &'static [Onset],
    vowels: &'static [Vowel],
    codas: &'static [Coda],
    onset_presence: Presence,
    coda_presence: Presence,
    orthography: Orthography,
    min_syllables: usize,
    max_syllables: usize,
    morphemes: [Vec<Syllable>; NameKey::COUNT],
    words: [Vec<Vec<Syllable>>; NameKey::COUNT],
    /// Lowercase Latin forms of names already issued (O'Leary substring rule).
    names: Vec<String>,
}

impl Language {
    /// Samples language parameters from its own deterministic stream (O'Leary
    /// `makeRandomLanguage`, spec §2.2/§2.4).
    fn new(root_seed: u64, index: u64) -> Self {
        let mut hasher = blake3::Hasher::new();
        hasher.update(LANGUAGE_SEED_DOMAIN);
        hasher.update(&root_seed.to_le_bytes());
        hasher.update(&index.to_le_bytes());
        let mut rng = ChaCha8Rng::from_seed(*hasher.finalize().as_bytes());
        let consonants = CONSONANT_SETS[rng.random_range(0..CONSONANT_SETS.len())];
        let vowels = VOWEL_SETS[rng.random_range(0..VOWEL_SETS.len())];
        let codas = CODA_SETS[rng.random_range(0..CODA_SETS.len())];
        let (onset_presence, coda_presence) = STRUCTURES[rng.random_range(0..STRUCTURES.len())];
        let orthography = Orthography {
            sh: SH_SPELLINGS[rng.random_range(0..SH_SPELLINGS.len())],
            ch: CH_SPELLINGS[rng.random_range(0..CH_SPELLINGS.len())],
        };
        // O'Leary: short syllable structures get one more minimum syllable. The maximum is
        // capped at three syllables for the Chinese label-length budget (spec §2.4).
        let short_structure = usize::from(coda_presence == Presence::Never);
        let min_syllables = rng.random_range(1..=2_usize) + short_structure;
        let max_syllables = (min_syllables + 1).min(3);
        Self {
            index,
            rng,
            consonants,
            vowels,
            codas,
            onset_presence,
            coda_presence,
            orthography,
            min_syllables,
            max_syllables,
            morphemes: Default::default(),
            words: Default::default(),
            names: Vec::new(),
        }
    }

    fn pick<T: Copy>(&mut self, items: &[T]) -> T {
        items[self.rng.random_range(0..items.len())]
    }

    fn present(&mut self, presence: Presence) -> bool {
        match presence {
            Presence::Always => true,
            Presence::Optional => self.rng.random_bool(0.5),
            Presence::Never => false,
        }
    }

    /// O'Leary `makeSyllable`, never yielding a forbidden `yi`/`wu` syllable.
    fn make_syllable(&mut self) -> Syllable {
        let onset = if self.present(self.onset_presence) {
            self.pick(self.consonants)
        } else {
            Onset::None
        };
        let coda = if self.present(self.coda_presence) {
            self.pick(self.codas)
        } else {
            Coda::None
        };
        let mut syllable = Syllable {
            onset,
            vowel: self.pick(self.vowels),
            coda,
        };
        if syllable.is_forbidden() {
            // Every vowel preset contains `a`, which is allowed after every onset.
            syllable.vowel = Vowel::A;
        }
        syllable
    }

    /// O'Leary `getMorpheme`: reuse a keyed morpheme or coin one unused by every key.
    fn get_morpheme(&mut self, key: NameKey) -> Syllable {
        let slot = key as usize;
        let len = self.morphemes[slot].len();
        let extras = if key == NameKey::Generic { 10 } else { 1 };
        let draw = self.rng.random_range(0..len + extras);
        if draw < len {
            return self.morphemes[slot][draw];
        }
        let mut coined = self.make_syllable();
        for _ in 0..TOPONYM_MAX_SYLLABLE_ATTEMPTS {
            if !self.morphemes.iter().any(|list| list.contains(&coined)) {
                self.morphemes[slot].push(coined);
                return coined;
            }
            coined = self.make_syllable();
        }
        // Inventory exhausted: reuse an existing morpheme instead of looping forever.
        if len > 0 {
            self.morphemes[slot][self.rng.random_range(0..len)]
        } else {
            coined
        }
    }

    /// O'Leary `makeWord`: one randomly placed keyed morpheme among generic ones.
    fn make_word(&mut self, key: NameKey) -> Vec<Syllable> {
        let count = self
            .rng
            .random_range(self.min_syllables..=self.max_syllables);
        let keyed = self.rng.random_range(0..count);
        (0..count)
            .map(|i| self.get_morpheme(if i == keyed { key } else { NameKey::Generic }))
            .collect()
    }

    fn spell_latin(&self, word: &[Syllable]) -> String {
        let mut latin = String::with_capacity(word.len() * 4);
        for syllable in word {
            syllable.write_latin(self.orthography, &mut latin);
        }
        latin
    }

    /// O'Leary `restricts`: cluster rules at syllable junctions and no doubled letters.
    fn is_pronounceable(&self, word: &[Syllable]) -> bool {
        let latin = self.spell_latin(word);
        word.windows(2)
            .all(|pair| !forbidden_junction(pair[0], pair[1]))
            && latin.as_bytes().windows(2).all(|pair| pair[0] != pair[1])
    }

    /// O'Leary `getWord`: reuse a keyed word or coin a pronounceable new one.
    fn get_word(&mut self, key: NameKey) -> Option<Vec<Syllable>> {
        let slot = key as usize;
        let extras = if key == NameKey::Generic { 3 } else { 2 };
        for _ in 0..TOPONYM_MAX_SYLLABLE_ATTEMPTS {
            let len = self.words[slot].len();
            let draw = self.rng.random_range(0..len + extras);
            if draw < len {
                return Some(self.words[slot][draw].clone());
            }
            let word = self.make_word(key);
            if !self.is_pronounceable(&word) || self.words.iter().any(|list| list.contains(&word)) {
                continue;
            }
            self.words[slot].push(word.clone());
            return Some(word);
        }
        None
    }

    /// O'Leary `makeName` (single-word branch) with length bounds and global Chinese-form
    /// uniqueness (spec §2.4).
    fn make_name(
        &mut self,
        key: NameKey,
        taken_zh: &mut HashSet<String>,
    ) -> Result<PlaceName, ToponymyGenerationError> {
        for _ in 0..TOPONYM_MAX_NAME_ATTEMPTS {
            let Some(word) = self.get_word(key) else {
                continue;
            };
            let lower = self.spell_latin(&word);
            if self
                .names
                .iter()
                .any(|used| used.contains(&lower) || lower.contains(used.as_str()))
            {
                continue;
            }
            let mut zh = String::with_capacity(word.len() * 6);
            write_zh_word(&word, &mut zh);
            if taken_zh.contains(&zh) {
                continue;
            }
            let mut latin = lower.clone();
            latin[..1].make_ascii_uppercase();
            let name = PlaceName { latin, zh };
            if check_place_name(&name).is_err() {
                continue;
            }
            self.names.push(lower);
            taken_zh.insert(name.zh.clone());
            return Ok(name);
        }
        Err(ToponymyGenerationError::NameSpaceExhausted {
            language: self.index,
            key: key.label(),
        })
    }
}

/// Pure M5 generator naming cultures, polities, and settlements (spec §2.6).
pub struct ToponymyGenerator;

impl ToponymyGenerator {
    /// Generates the [`ToponymySnapshot`] for one published world (spec §2.6, §7).
    ///
    /// # Arguments
    ///
    /// * `atlas` - Published terrain (rivers, elevation, ocean)
    /// * `civilization` - Published M4 snapshot (one language per culture)
    /// * `settlement_routes` - Published M2/M3a/M4 settlements to name
    /// * `root_seed` - World root seed
    /// * `cancellation` - Build cancellation signal
    ///
    /// # Errors
    ///
    /// Returns [`ToponymyGenerationError`] on cancellation, exhausted name space, a settlement
    /// or polity without a culture in Civilization mode, or snapshot validation failure.
    pub fn generate(
        atlas: &AtlasTerrainSnapshot,
        civilization: &CivilizationSnapshot,
        settlement_routes: &SettlementRouteSnapshot,
        root_seed: u64,
        cancellation: &BuildCancellation,
    ) -> Result<ToponymySnapshot, ToponymyGenerationError> {
        if cancellation.is_cancelled() {
            return Err(ToponymyGenerationError::Cancelled);
        }
        let mode = civilization.mode();
        let mut tables = ToponymyTables::default();
        // Names come from cultures; the pure-geography baseline has none (spec §2.6).
        if mode == HumanGeographyMode::Civilization {
            name_civilization(
                atlas,
                civilization,
                settlement_routes,
                root_seed,
                &mut tables,
            )?;
        }
        if cancellation.is_cancelled() {
            return Err(ToponymyGenerationError::Cancelled);
        }
        let snapshot = ToponymySnapshot::try_new(
            mode,
            *civilization.fingerprint(),
            *settlement_routes.fingerprint(),
            atlas.surface().cells().len(),
            tables,
        )?;
        snapshot.validate_against(atlas, civilization, settlement_routes)?;
        Ok(snapshot)
    }
}

/// Returns the culture nearest to the most cells of a feature (smallest id on ties), given
/// the per-cell nearest-culture partition (spec §7).
pub(super) fn feature_culture(nearest: &[Option<u32>], cells: &[CellId]) -> Option<CultureId> {
    let mut votes: BTreeMap<u32, usize> = BTreeMap::new();
    for cell in cells {
        if let Some(c) = nearest[cell.raw() as usize] {
            *votes.entry(c).or_default() += 1;
        }
    }
    // Ascending BTreeMap order lets the smallest culture id keep ties.
    votes
        .into_iter()
        .fold(None, |best: Option<(u32, usize)>, (c, n)| match best {
            Some((_, bn)) if bn >= n => best,
            _ => Some((c, n)),
        })
        .map(|(c, _)| CultureId::new(c))
}

/// Names cultures, polities, settlements, and M5b physical features in Civilization mode.
fn name_civilization(
    atlas: &AtlasTerrainSnapshot,
    civilization: &CivilizationSnapshot,
    settlement_routes: &SettlementRouteSnapshot,
    root_seed: u64,
    tables: &mut ToponymyTables,
) -> Result<(), ToponymyGenerationError> {
    let mut taken_zh = HashSet::new();
    let mut languages: Vec<Language> = civilization
        .cultures()
        .iter()
        .map(|culture| Language::new(root_seed, u64::from(culture.id.raw())))
        .collect();
    let mut name = |culture: Option<CultureId>,
                    key: NameKey,
                    index: u32,
                    taken_zh: &mut HashSet<String>|
     -> Result<PlaceName, ToponymyGenerationError> {
        culture
            .and_then(|c| languages.get_mut(c.raw() as usize))
            .ok_or(ToponymyGenerationError::MissingCulture {
                entity: key.label(),
                index,
            })?
            .make_name(key, taken_zh)
    };
    for culture in civilization.cultures() {
        let id = culture.id;
        tables
            .cultures
            .push(name(Some(id), NameKey::Culture, id.raw(), &mut taken_zh)?);
    }
    for polity in civilization.polities() {
        let culture = Some(polity.primary_culture);
        tables.polities.push(name(
            culture,
            NameKey::Polity,
            polity.id.raw(),
            &mut taken_zh,
        )?);
    }
    for settlement in settlement_routes.settlements() {
        let index = settlement.id.raw();
        tables.settlements.push(name(
            settlement.culture_id,
            NameKey::Settlement,
            index,
            &mut taken_zh,
        )?);
    }

    // Physical features take the language of the culture nearest to most of their cells
    // (exonyms for wilderness and open sea; spec §7).
    let cell_culture: Vec<Option<u32>> = civilization
        .cell_culture()
        .iter()
        .map(|c| c.map(CultureId::raw))
        .collect();
    let nearest = nearest_label(atlas.surface(), &cell_culture);
    let plurality = |cells: &[CellId]| feature_culture(&nearest, cells);
    let stems = extract_main_stems(atlas, MAJOR_RIVER_DISCHARGE_M3_S);
    for (index, stem) in stems.into_iter().enumerate() {
        let culture = plurality(&stem.cells);
        tables.rivers.push(NamedRiver {
            name: name(culture, NameKey::River, index as u32, &mut taken_zh)?,
            cells: stem.cells,
            mouth_discharge_m3_s: stem.mouth_discharge_m3_s as f32,
            length_km: stem.length_km as f32,
        });
    }
    for (index, range) in extract_ranges(atlas).into_iter().enumerate() {
        let culture = plurality(&range.cells);
        tables.ranges.push(NamedRange {
            name: name(culture, NameKey::Range, index as u32, &mut taken_zh)?,
            cells: range.cells,
            area_km2: range.area_km2 as f32,
            max_elevation_m: range.max_elevation_m,
        });
    }
    for (index, body) in extract_water_bodies(atlas).into_iter().enumerate() {
        let culture = plurality(&body.cells);
        tables.water_bodies.push(NamedWaterBody {
            name: name(culture, NameKey::Sea, index as u32, &mut taken_zh)?,
            kind: body.kind,
            cells: body.cells,
            area_km2: body.area_km2 as f32,
            pole_cell: body.pole_cell,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn issue_names(
        seed: u64,
        index: u64,
        key: NameKey,
        count: usize,
    ) -> (Language, Vec<PlaceName>) {
        let mut language = Language::new(seed, index);
        let mut taken = HashSet::new();
        let names = (0..count)
            .map(|_| language.make_name(key, &mut taken).expect("name space"))
            .collect();
        (language, names)
    }

    #[test]
    fn languages_issue_deterministic_valid_unique_pronounceable_names() {
        for index in 0..24 {
            let (language, names) = issue_names(42, index, NameKey::Settlement, 120);
            let (_, again) = issue_names(42, index, NameKey::Settlement, 120);
            assert_eq!(names, again, "language {index} must be deterministic");
            let unique: HashSet<&str> = names.iter().map(|n| n.zh.as_str()).collect();
            assert_eq!(unique.len(), names.len());
            for name in &names {
                assert_eq!(check_place_name(name), Ok(()), "{name:?}");
            }
            for word in language.words.iter().flatten() {
                assert!(language.is_pronounceable(word));
            }
        }
    }

    #[test]
    fn keyed_morphemes_are_shared_across_names_of_one_language() {
        // O'Leary's keyed pool grows with probability 1/(len+1) per draw, so many names
        // reuse few keyed syllables: the language's "-burg"-like signature.
        let (language, names) = issue_names(7, 3, NameKey::Settlement, 80);
        let keyed = language.morphemes[NameKey::Settlement as usize].len();
        assert!(
            keyed * 4 < names.len(),
            "{keyed} keyed morphemes for {} names",
            names.len()
        );
    }
}
