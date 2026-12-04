//! Transliterable phoneme inventory and its Chinese transliteration table (M5 spec §2.2, §2.5).
//!
//! The inventory is the projection of Martin O'Leary's naming-language presets
//! (`mewo2/naming-language`) onto syllables that map one-to-one to Chinese transliteration
//! characters, following the "专名音译" rule of the 《外国地名汉字译写通则》 and the
//! character conventions of GB/T 17693.1-2008. This file is the single source of truth for
//! both the Latin spelling and the Chinese form of every syllable.

/// Syllable onset consonant (or none). Discriminants index [`ZH_OPEN`] / [`ZH_NASAL`] rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[repr(u8)]
pub enum Onset {
    /// Vowel-initial syllable.
    None = 0,
    /// `b`
    B,
    /// `p`
    P,
    /// `d`
    D,
    /// `t`
    T,
    /// `g`
    G,
    /// `k`
    K,
    /// `m`
    M,
    /// `n`
    N,
    /// `l`
    L,
    /// `r`
    R,
    /// `s`
    S,
    /// `z`
    Z,
    /// `f`
    F,
    /// `v`
    V,
    /// `h`
    H,
    /// Voiceless postalveolar fricative; Latin spelling chosen by [`Orthography::sh`].
    Sh,
    /// Voiceless postalveolar affricate; Latin spelling chosen by [`Orthography::ch`].
    Ch,
    /// `j`
    J,
    /// `w`
    W,
    /// `y`
    Y,
}

/// Monophthong nucleus. Discriminants index [`ZH_OPEN`] / [`ZH_NASAL`] columns.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[repr(u8)]
pub enum Vowel {
    /// `a`
    A = 0,
    /// `e`
    E,
    /// `i`
    I,
    /// `o`
    O,
    /// `u`
    U,
}

/// Syllable-final consonant (or none).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Coda {
    /// Open syllable.
    None,
    /// Nasal `n` (uses the nasal-rhyme character row, e.g. `kan` -> 坎).
    N,
    /// `r` (open-syllable character followed by 尔).
    R,
    /// `l` (open-syllable character followed by 尔).
    L,
    /// `s` (open-syllable character followed by 斯).
    S,
}

/// One `(C)V(F)` syllable of the transliterable inventory.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Syllable {
    /// Onset consonant.
    pub onset: Onset,
    /// Vowel nucleus.
    pub vowel: Vowel,
    /// Final consonant.
    pub coda: Coda,
}

/// Per-language Latin spelling of the two digraph onsets (O'Leary orthography presets).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Orthography {
    /// Spelling of [`Onset::Sh`] (`sh`, `sch`, `x`, or `sj`).
    pub sh: &'static str,
    /// Spelling of [`Onset::Ch`] (`ch`, `tch`, `c`, or `tj`).
    pub ch: &'static str,
}

/// Open-syllable characters, rows = [`Onset`], columns = [`Vowel`] (`a e i o u`).
const ZH_OPEN: [[char; 5]; 21] = [
    ['阿', '埃', '伊', '奥', '乌'],
    ['巴', '贝', '比', '博', '布'],
    ['帕', '佩', '皮', '波', '普'],
    ['达', '德', '迪', '多', '杜'],
    ['塔', '特', '蒂', '托', '图'],
    ['加', '盖', '吉', '戈', '古'],
    ['卡', '凯', '基', '科', '库'],
    ['马', '梅', '米', '莫', '穆'],
    ['纳', '内', '尼', '诺', '努'],
    ['拉', '莱', '利', '洛', '卢'],
    ['拉', '雷', '里', '罗', '鲁'],
    ['萨', '塞', '西', '索', '苏'],
    ['扎', '泽', '齐', '佐', '祖'],
    ['法', '费', '菲', '福', '富'],
    ['瓦', '韦', '维', '沃', '武'],
    ['哈', '赫', '希', '霍', '胡'],
    ['沙', '谢', '希', '肖', '舒'],
    ['查', '切', '奇', '乔', '丘'],
    ['贾', '杰', '吉', '乔', '朱'],
    ['瓦', '韦', '威', '沃', '伍'],
    ['亚', '耶', '伊', '约', '尤'],
];

/// Nasal-rhyme characters (`-an -en -in -on -un`), rows = [`Onset`].
const ZH_NASAL: [[char; 5]; 21] = [
    ['安', '恩', '因', '昂', '温'],
    ['班', '本', '宾', '邦', '本'],
    ['潘', '彭', '平', '庞', '蓬'],
    ['丹', '登', '丁', '东', '敦'],
    ['坦', '滕', '廷', '通', '屯'],
    ['甘', '根', '金', '贡', '衮'],
    ['坎', '肯', '金', '孔', '昆'],
    ['曼', '门', '明', '蒙', '蒙'],
    ['南', '嫩', '宁', '农', '农'],
    ['兰', '伦', '林', '隆', '伦'],
    ['兰', '伦', '林', '龙', '伦'],
    ['桑', '森', '辛', '松', '孙'],
    ['赞', '曾', '津', '宗', '尊'],
    ['凡', '芬', '芬', '丰', '丰'],
    ['万', '文', '温', '冯', '文'],
    ['汉', '亨', '欣', '洪', '洪'],
    ['尚', '申', '欣', '雄', '顺'],
    ['钱', '琴', '钦', '琼', '春'],
    ['詹', '真', '金', '琼', '君'],
    ['万', '温', '温', '翁', '温'],
    ['扬', '延', '尹', '扬', '云'],
];

/// Character transliterating a syllable-final `r` or `l`.
const ZH_CODA_LIQUID: char = '尔';
/// Character transliterating a syllable-final `s`.
const ZH_CODA_S: char = '斯';

impl Onset {
    /// Latin spelling under `orthography`; empty for [`Onset::None`].
    pub const fn latin(self, orthography: Orthography) -> &'static str {
        match self {
            Self::None => "",
            Self::B => "b",
            Self::P => "p",
            Self::D => "d",
            Self::T => "t",
            Self::G => "g",
            Self::K => "k",
            Self::M => "m",
            Self::N => "n",
            Self::L => "l",
            Self::R => "r",
            Self::S => "s",
            Self::Z => "z",
            Self::F => "f",
            Self::V => "v",
            Self::H => "h",
            Self::Sh => orthography.sh,
            Self::Ch => orthography.ch,
            Self::J => "j",
            Self::W => "w",
            Self::Y => "y",
        }
    }
}

impl Vowel {
    /// Latin spelling.
    pub const fn latin(self) -> &'static str {
        match self {
            Self::A => "a",
            Self::E => "e",
            Self::I => "i",
            Self::O => "o",
            Self::U => "u",
        }
    }
}

impl Coda {
    /// Latin spelling; empty for [`Coda::None`].
    pub const fn latin(self) -> &'static str {
        match self {
            Self::None => "",
            Self::N => "n",
            Self::R => "r",
            Self::L => "l",
            Self::S => "s",
        }
    }
}

impl Syllable {
    /// Appends the Latin spelling (lowercase) to `out`.
    pub fn write_latin(self, orthography: Orthography, out: &mut String) {
        out.push_str(self.onset.latin(orthography));
        out.push_str(self.vowel.latin());
        out.push_str(self.coda.latin());
    }

    fn write_zh(self, out: &mut String) {
        let row = self.onset as usize;
        let col = self.vowel as usize;
        match self.coda {
            Coda::None => out.push(ZH_OPEN[row][col]),
            Coda::N => out.push(ZH_NASAL[row][col]),
            Coda::R | Coda::L => {
                out.push(ZH_OPEN[row][col]);
                out.push(ZH_CODA_LIQUID);
            }
            Coda::S => {
                out.push(ZH_OPEN[row][col]);
                out.push(ZH_CODA_S);
            }
        }
    }

    /// Returns whether this syllable is excluded by the phonotactic rules (`yi`, `wu`; spec §2.3).
    pub const fn is_forbidden(self) -> bool {
        matches!(
            (self.onset, self.vowel),
            (Onset::Y, Vowel::I) | (Onset::W, Vowel::U)
        )
    }
}

/// Returns whether two adjacent syllables violate the cross-boundary cluster rules
/// (spec §2.3): `s` before a sibilant, or a liquid cluster. Doubled letters are rejected
/// separately on the spelled Latin word.
pub const fn forbidden_junction(left: Syllable, right: Syllable) -> bool {
    matches!(
        (left.coda, right.onset),
        (Coda::S, Onset::S | Onset::Sh | Onset::Z) | (Coda::R | Coda::L, Onset::R | Onset::L)
    )
}

impl Coda {
    /// Onset a final consonant becomes when re-syllabified before a vowel-initial syllable.
    const fn as_onset(self) -> Onset {
        match self {
            Self::None => Onset::None,
            Self::N => Onset::N,
            Self::R => Onset::R,
            Self::L => Onset::L,
            Self::S => Onset::S,
        }
    }
}

/// Appends the Chinese transliteration of a whole word to `out`.
///
/// Transliteration segments by pronunciation, not by morpheme: a final consonant followed by
/// a vowel-initial syllable is read as that syllable's onset (`kal-a` -> `ka-la` -> 卡拉).
pub fn write_zh_word(syllables: &[Syllable], out: &mut String) {
    let mut carried = Onset::None;
    for (index, &syllable) in syllables.iter().enumerate() {
        let mut spoken = syllable;
        if spoken.onset == Onset::None {
            spoken.onset = carried;
        }
        carried = Onset::None;
        let next_is_vowel_initial = syllables
            .get(index + 1)
            .is_some_and(|next| next.onset == Onset::None);
        if next_is_vowel_initial {
            carried = spoken.coda.as_onset();
            spoken.coda = Coda::None;
        }
        spoken.write_zh(out);
    }
}

/// Returns whether `c` belongs to the transliteration character table.
pub fn is_transliteration_char(c: char) -> bool {
    c == ZH_CODA_LIQUID
        || c == ZH_CODA_S
        || ZH_OPEN.iter().chain(&ZH_NASAL).any(|row| row.contains(&c))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ORTHO: Orthography = Orthography { sh: "sh", ch: "ch" };

    #[test]
    fn transliteration_writes_one_char_per_open_or_nasal_syllable_and_two_per_liquid_or_s() {
        let kal = Syllable {
            onset: Onset::K,
            vowel: Vowel::A,
            coda: Coda::L,
        };
        let tu = Syllable {
            onset: Onset::T,
            vowel: Vowel::U,
            coda: Coda::None,
        };
        let ron = Syllable {
            onset: Onset::R,
            vowel: Vowel::O,
            coda: Coda::N,
        };
        let mut zh = String::new();
        let mut latin = String::new();
        write_zh_word(&[kal, tu, ron], &mut zh);
        for s in [kal, tu, ron] {
            s.write_latin(ORTHO, &mut latin);
        }
        assert_eq!(zh, "卡尔图龙");
        assert_eq!(latin, "kalturon");
        assert!(zh.chars().all(is_transliteration_char));
    }

    #[test]
    fn final_consonant_before_vowel_initial_syllable_is_transliterated_as_its_onset() {
        let kal = Syllable {
            onset: Onset::K,
            vowel: Vowel::A,
            coda: Coda::L,
        };
        let an = Syllable {
            onset: Onset::None,
            vowel: Vowel::A,
            coda: Coda::N,
        };
        let mut zh = String::new();
        write_zh_word(&[kal, an], &mut zh);
        assert_eq!(zh, "卡兰");
    }

    #[test]
    fn orthography_only_changes_latin_spelling_of_digraph_onsets() {
        let sha = Syllable {
            onset: Onset::Sh,
            vowel: Vowel::A,
            coda: Coda::None,
        };
        let mut a = String::new();
        let mut b = String::new();
        sha.write_latin(ORTHO, &mut a);
        sha.write_latin(Orthography { sh: "x", ch: "c" }, &mut b);
        assert_eq!((a.as_str(), b.as_str()), ("sha", "xa"));
        let mut zh = String::new();
        write_zh_word(&[sha], &mut zh);
        assert_eq!(zh, "沙");
    }
}
