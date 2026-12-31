//! Finds titles in other scripts by how they are said, or spelled in Latin letters: "yayuyo" is in やゆよ, "densetsu" in 伝説,
//! "sanguo" in 三国, "tetris" in Тетрис and Τέτρις, "mario" in ماريو, "hanguk" in 한국. (Vietnamese is in Latin letters: see `tree::plain`.)
//! All that a kanji or hanzi can be read as is tried, whether it is read so there or not. Words that are not read as their kanji are
//! (大人, "otona") are not found.
//! Japanese is brought to one spelling: "shi" and "si", "ji" and "zi", "l" and "r" are the same, and so are long vowels and short ones.
//! For the other scripts, all spellings of a letter that are usual are tried.
use pinyin::ToPinyinMulti;
use std::collections::HashMap;
use std::sync::LazyLock;
use unicode_normalization::UnicodeNormalization;

static KANJI: LazyLock<HashMap<char, &str>> = LazyLock::new(|| {
    include_str!("../assets/readings/kanji.txt").lines().filter_map(|l| l.chars().next().map(|c| (c, &l[c.len_utf8()..]))).collect()
});

/// A consonant that is said long: っ
const DOUBLE: char = 'Q';

/// A part of a title, and how it may be said
struct Part {
    ways: Vec<String>,
    /// Half of it does not count: nearly anything could be found among so many readings.
    whole: bool,
}

/// A title that is not only in Latin letters
pub struct Title {
    japanese: Option<Vec<Part>>,
    other: Option<Vec<Part>>,
}

/// What is searched for
pub struct Word {
    /// In the one spelling
    japanese: Option<Vec<char>>,
    /// As it is, if it is in Latin letters
    plain: Option<Vec<char>>,
}

impl Word {
    /// None: it is in none of the letters that others are found by, or nothing.
    pub fn new(text: &str) -> Option<Word> {
        let plain: Vec<char> = crate::tree::plain(text).chars().collect();
        let plain = Some(plain).filter(|p| !p.is_empty() && p.iter().all(char::is_ascii));
        let parts = parts(text);
        let mut japanese: Vec<char> = Vec::new();
        for c in parts.iter().flat_map(|p| p.ways[0].chars()) {
            if !japanese.last().is_some_and(|l| is_long(*l, c)) {
                japanese.push(c);
            }
        }
        let japanese = Some(japanese).filter(|j| !j.is_empty() && !parts.iter().any(|p| p.whole));
        (plain.is_some() || japanese.is_some()).then_some(Word { japanese, plain })
    }
}

impl Title {
    /// None: there is nothing in it that could be read.
    pub fn new(text: &str) -> Option<Title> {
        let has_kana = text.nfkc().any(|c| kana(c).is_some());
        let japanese = (has_kana || text.nfkc().any(|c| KANJI.contains_key(&c))).then(|| parts(text));
        let other = letters(text, !has_kana);
        (japanese.is_some() || other.is_some()).then_some(Title { japanese, other })
    }

    pub fn has(&self, word: &Word) -> bool {
        self.is_there(word, usize::MAX)
    }

    pub fn starts_with(&self, word: &Word) -> bool {
        self.is_there(word, 1)
    }

    /// Is it at one of the first so many places?
    fn is_there(&self, word: &Word, places: usize) -> bool {
        let is_in = |parts: &Option<Vec<Part>>, word: &Option<Vec<char>>, long: bool| {
            parts.as_ref().zip(word.as_ref()).is_some_and(|(p, w)| (0..p.len().min(places)).any(|from| is_said(&p[from..], w, long)))
        };
        is_in(&self.japanese, &word.japanese, true) || is_in(&self.other, &word.plain, false)
    }
}

/// Do these parts begin with the word? `long`: vowels may be longer than it says.
fn is_said(parts: &[Part], word: &[char], long: bool) -> bool {
    // How much of the word may have been said so far
    let mut said = vec![0];
    for part in parts {
        let mut next = Vec::new();
        for (at, way) in said.iter().flat_map(|at| part.ways.iter().map(move |w| (*at, w))) {
            match follow(word, at, way, part.whole, long) {
                Some(end) if end == word.len() => return true,
                Some(end) if !next.contains(&end) => next.push(end),
                _ => {}
            }
        }
        if next.is_empty() {
            return false;
        }
        said = next;
    }
    false
}

/// How far one is in the word after this was said too
fn follow(word: &[char], mut at: usize, way: &str, whole: bool, long: bool) -> Option<usize> {
    for c in way.chars() {
        if long && at > 0 && is_long(word[at - 1], c) {
            continue;
        }
        match word.get(at) {
            Some(w) if *w == c => at += 1,
            None if !whole => break,
            _ => return None,
        }
    }
    Some(at)
}

/// Does this only make the vowel before it longer?
fn is_long(before: char, c: char) -> bool {
    "aiueo".contains(c) && (before == c || (before, c) == ('o', 'u'))
}

/// Spellings of letters, and of two together; - for none
const LETTERS: &str = "\
    а a|б b|в v w|г g h v|ґ g|д d|е e ye je ie|ё e yo jo io o|є ye je ie e|ж zh j z g|з z s|и i y|і i y|ї yi ji i|й y i j -|к k c|л l|м m|н n|о o a|п p|\
    р r|с s c|т t|у u ou w|ф f ph|х kh h x ch|ц ts c tz z|ч ch c tch|ш sh s ch|щ shch sch sh sc|ъ - ie a|ы y i|ь - i y|э e|ю yu iu ju u|я ya ia ja a|\
    ў w u|ј j y|љ lj l|њ nj n|ћ c ch|ђ dj d|џ dz dj j|ѓ gj g|ќ kj k|ѕ dz|кс x|ий y i|ый y i|дж j g dj|\
    α a ha|β v b|γ g y gh|δ d dh|ε e|ζ z|η i e h he|θ th t|ι i y|κ k c|λ l|μ m|ν n|ξ x ks|ο o ho|π p|ρ r rh|σ s|ς s|τ t|υ y i u hy|φ f ph|χ ch h x kh|ψ ps|ω o w ho|\
    ου ou u|αι e|ει i|οι i|αυ av af|ευ ev ef|μπ b|ντ d|γκ g ng|γγ ng|γχ nch nh|τζ j dz|\
    ä a ae|ö o oe|ü u ue|ø o oe|å a aa";

/// Arabic, and what Persian and Urdu have too. Short vowels are not written, and neither are consonants that are said twice.
const ARABIC: &str = "\
    ا a i u e o -|أ a u e o -|إ i e -|آ a|ٱ a i u e -|ب b p|ت t|ث th s t|ج j g dj|ح h|خ kh x ch h|د d|ذ dh z th d|ر r|ز z|س s c|ش sh ch|ص s|ض d dh z|ط t|ظ z dh th|\
    ع a i u e o -|غ gh g|ف f v|ق q k g|ك k c|ل l|م m|ن n|ه h -|ة a ah at eh e -|و w u o v|ي y i e|ى a i y|ء -|ئ i y e -|ؤ u o w -|\
    پ p|چ ch|ژ zh j|گ g|ک k c|ی y i e|ہ h -|ھ h|ے e y|ٹ t|ڈ d|ڑ r|ں n -";

/// What a syllable of hangul is made of, in the order of Unicode. How its end is said depends on what comes next.
const HANGUL: [&str; 3] = [
    "g k kk|kk gg k|n l|d t|tt dd t|r l n|m|b p v|pp bb p|s sh|ss s|-|j ch z|jj j tch|ch|k c|t|p f|h f -",
    "a ah|ae e ai|ya ia a|yae ye|eo o u|e ae|yeo yo yu you eo|ye e|o oh|wa oa|wae we|oe we oi|yo o|u oo woo ou|wo weo|we|wi ui|yu you u|eu u oo|ui eui i e|i ee yi",
    "-|k g ng|k kk g ng|k ks gs ng|n l|n nj|n nh|t d n j|l r n|k g lg rg l ng|m lm|l lb p|l ls|l lt|p lp|l lh r|m|p b m|p ps bs m|t s n d -|t ss s n|ng|t j n|t ch n|k ng|t ch n|p m|- h t",
];

/// None: it is not a syllable of hangul.
fn hangul(c: char) -> Option<Vec<String>> {
    let n = (c as usize).checked_sub('가' as usize).filter(|_| c <= '힣')?;
    let mut ways = vec![String::new()];
    for (which, part) in HANGUL.iter().zip([n / 588, n % 588 / 28, n % 28]) {
        let said: Vec<&str> = which.split('|').nth(part)?.split(' ').map(|w| if w == "-" { "" } else { w }).collect();
        ways = ways.iter().flat_map(|w| said.iter().map(move |s| format!("{w}{s}"))).collect();
    }
    Some(ways)
}

fn table(all: &'static str) -> HashMap<&'static str, Vec<&'static str>> {
    let spellings = |ways: &'static str| ways.split(' ').map(|w| if w == "-" { "" } else { w }).collect();
    all.split('|').filter_map(|l| l.trim().split_once(' ')).map(|(letter, ways)| (letter, spellings(ways))).collect()
}

/// "ü" as "ue", as German has it without umlauts
pub fn without_umlauts(text: &str) -> String {
    text.nfkc().flat_map(char::to_lowercase).map(|c| match c {
        'ä' => "ae".into(),
        'ö' | 'ø' => "oe".into(),
        'ü' => "ue".into(),
        'å' => "aa".into(),
        c => c.to_string(),
    }).collect()
}

/// What is not Japanese. `chinese`: there may be hanzi. None: all of it is Latin, or cannot be read.
fn letters(text: &str, chinese: bool) -> Option<Vec<Part>> {
    static TABLES: LazyLock<[HashMap<&str, Vec<&str>>; 2]> = LazyLock::new(|| [table(LETTERS), table(ARABIC)]);
    let [letters, arabic] = &*TABLES;
    let of = |c: char| letters.get(&*c.to_string());
    // Without what Greek has above its vowels, but й is not и.
    let bare = |c: char| if of(c).is_some() { c } else { c.nfkd().next().filter(|b| of(*b).is_some()).unwrap_or(c) };
    let text: Vec<char> = text.nfkc().flat_map(char::to_lowercase).map(bare).collect();
    let (mut all, mut found, mut i) = (Vec::new(), false, 0);
    while i < text.len() {
        let c = text[i];
        let begins = i == 0 || !text[i - 1].is_alphabetic();
        i += 1;
        let (ways, whole): (Vec<String>, bool) = if let Some(one) = of(c) {
            let both = text.get(i).and_then(|next| Some((letters.get(&*String::from_iter([c, *next]))?, of(*next)?)));
            match both {
                Some((both, two)) => {
                    i += 1;
                    let each = one.iter().flat_map(|a| two.iter().map(move |b| format!("{a}{b}")));
                    (both.iter().map(|w| w.to_string()).chain(each).collect(), false)
                }
                None => (one.iter().map(|w| w.to_string()).collect(), false),
            }
        } else if begins && c == 'ا' && text.get(i) == Some(&'ل') {
            // The article, whose l may become what comes next: "ash-shams"
            i += 1;
            (["al", "el", "il", "ul", "a", "e", "l", ""].map(String::from).into(), true)
        } else if let Some(spelled) = arabic.get(&*c.to_string()) {
            let vowels = ["", "a", "i", "u", "e", "o", "aa", "ee", "oo", "ou", "ai", "ei"];
            let twice = spelled.iter().filter(|s| !s.is_empty()).map(|s| format!("{s}{s}"));
            let said: Vec<String> = spelled.iter().map(|s| s.to_string()).chain(twice).collect();
            (said.iter().flat_map(|s| vowels.map(|v| format!("{s}{v}"))).collect(), true)
        } else if let Some(ways) = hangul(c) {
            (ways, false)
        } else if let Some(read) = c.to_pinyin_multi().filter(|_| chinese) {
            let read = read.into_iter().map(|p| p.plain());
            (read.flat_map(|p| if p.contains('ü') { vec![p.replace('ü', "u"), p.replace('ü', "v")] } else { vec![p.to_string()] }).collect(), true)
        } else {
            all.extend(crate::tree::plain(&c.to_string()).chars().filter(char::is_ascii).map(|c| Part { ways: vec![c.into()], whole: false }));
            continue;
        };
        found = true;
        all.push(Part { ways, whole });
    }
    found.then_some(all)
}

/// What is Japanese
fn parts(text: &str) -> Vec<Part> {
    let text: Vec<char> = text.nfkc().collect();
    let mut all: Vec<Part> = Vec::new();
    let mut i = 0;
    while i < text.len() {
        let c = text[i];
        let before = i.checked_sub(1).map(|b| text[b]);
        if kana(c).is_some() {
            let (ways, length) = syllable(&text[i..]);
            all.push(Part { ways, whole: false });
            i += length;
            continue;
        }
        i += 1;
        // 々: the kanji before it again
        let read = if c == '々' { before } else { Some(c) }.and_then(|c| KANJI.get(&c));
        if let Some(read) = read {
            let is_kanji = |c: Option<&char>| c.is_some_and(|c| *c == '々' || KANJI.contains_key(c));
            let follows = is_kanji(before.as_ref()) || before.is_some_and(|b| kana(b).is_some());
            all.push(Part { ways: readings(read, follows, is_kanji(text.get(i))), whole: true });
        } else if c.is_alphanumeric() {
            let from = i - 1;
            while text.get(i).is_some_and(|c| c.is_alphanumeric() && kana(*c).is_none() && !KANJI.contains_key(c)) {
                i += 1;
            }
            let run: String = text[from..i].iter().collect();
            all.extend(spelled(&crate::tree::plain(&run)).chars().map(|c| Part { ways: vec![c.into()], whole: false }));
        }
    }
    all
}

/// How a kanji may be read. `follows`: after another one, or kana, where it may begin softer (神, "kami", in 女神, "megami").
/// `goes_on`: another one comes, before which its end may be cut (学, "gaku", in 学校, "gakkou").
fn readings(all: &str, follows: bool, goes_on: bool) -> Vec<String> {
    let mut ways: Vec<String> = Vec::new();
    let mut add = |way: String| if !ways.contains(&way) { ways.push(way) };
    for read in all.split(' ') {
        let read: Vec<char> = read.chars().collect();
        let (mut said, mut at) = (String::new(), 0);
        while at < read.len() {
            let (ways, length) = syllable(&read[at..]);
            said += &ways[0];
            at += length;
        }
        let mut starts = vec![said.clone()];
        if follows {
            let (first, rest) = said.split_at(said.chars().next().map_or(0, char::len_utf8));
            let softer: &[&str] = match first {
                "k" => &["g"],
                "s" => &["z"],
                "t" if rest.starts_with(['i', 'y', 'u']) => &["z"],
                "t" => &["d"],
                "h" => &["b", "p"],
                _ => &[],
            };
            starts.extend(softer.iter().map(|s| format!("{s}{rest}")));
        }
        for way in starts {
            if let Some(short) = ["ku", "ki", "tu", "ti"].iter().find_map(|e| way.strip_suffix(e)).filter(|s| goes_on && !s.is_empty()) {
                add(format!("{short}{DOUBLE}"));
            }
            add(way);
        }
    }
    ways
}

/// One spelling of what is in Latin letters
fn spelled(text: &str) -> String {
    let mut text = text.to_string();
    for (from, to) in [
        ("tch", "cch"), ("cch", "Qty"), ("jj", "Qzy"), ("sh", "sy"), ("ch", "ty"), ("ts", "t"), ("dz", "z"), ("dy", "zy"), ("j", "zy"), ("yy", "y"), ("yi", "i"),
        ("f", "h"), ("v", "b"), ("l", "r"), ("mb", "nb"), ("mp", "np"), ("mm", "nm"),
    ] {
        text = text.replace(from, to);
    }
    let mut all: Vec<char> = Vec::new();
    for c in text.chars() {
        if all.last() == Some(&c) && c.is_ascii_lowercase() && !"aiueon".contains(c) {
            all.pop();
            all.push(DOUBLE);
        }
        all.push(c);
    }
    all.into_iter().collect()
}

/// The syllable that this begins with, in the spelling of `spelled`, and how many kana it has
fn syllable(text: &[char]) -> (Vec<String>, usize) {
    let first = kana(text[0]).unwrap_or("");
    let small = text.get(1).map(|c| flat(*c));
    let stem = first.trim_end_matches(|c| "aiueo".contains(c));
    let vowel = first.chars().last().unwrap_or(' ');
    let joined = match small {
        Some(y @ ('ゃ' | 'ゅ' | 'ょ')) if !stem.is_empty() && (vowel == 'i' || vowel == 'e') => {
            let stem = if stem == "d" { "z" } else { stem };
            Some(format!("{stem}{}", match y { 'ゃ' => "ya", 'ゅ' => "yu", _ => "yo" }))
        }
        Some(v @ ('ぁ' | 'ぃ' | 'ぅ' | 'ぇ' | 'ぉ')) => {
            let v = kana(v).unwrap_or("");
            match (first, v) {
                ("u", "i" | "e" | "o") => Some(format!("w{v}")),
                ("ku" | "gu", "a" | "i" | "e" | "o") => Some(format!("{stem}w{v}")),
                ("hu" | "bu" | "tu", "a" | "i" | "e" | "o") | ("te" | "de", "i") | ("to" | "do", "u") => Some(format!("{stem}{v}")),
                ("si" | "zi" | "ti", "e") => Some(format!("{stem}ye")),
                ("i", "e") => Some("ye".into()),
                _ => None,
            }
        }
        _ => None,
    };
    if let Some(joined) = joined {
        return (vec![joined], 2);
    }
    let ways: &[&str] = match flat(text[0]) {
        // As particles
        'は' => &["ha", "wa"],
        'へ' => &["he", "e"],
        'を' => &["wo", "o"],
        'ぢ' => &["zi", "di"],
        'づ' => &["zu", "du"],
        // 五ヶ月, 関ヶ原
        'ゖ' | 'ゕ' => &["ka", "ga", "ke"],
        // Also only cut off, at the end
        'っ' => &["Q", ""],
        _ => &[first],
    };
    (ways.iter().map(|w| w.to_string()).collect(), 1)
}

/// Katakana as hiragana
fn flat(c: char) -> char {
    if ('ァ'..='ヶ').contains(&c) { char::from_u32(c as u32 - 0x60).unwrap_or(c) } else { c }
}

/// One kana by itself. None: it is none.
fn kana(c: char) -> Option<&'static str> {
    const ALL: &str = "ぁa あa ぃi いi ぅu うu ぇe えe ぉo おo かka がga きki ぎgi くku ぐgu けke げge こko ごgo さsa ざza しsi じzi すsu ずzu せse ぜze そso ぞzo \
        たta だda ちti ぢzi っQ つtu づzu てte でde とto どdo なna にni ぬnu ねne のno はha ばba ぱpa ひhi びbi ぴpi ふhu ぶbu ぷpu へhe べbe ぺpe ほho ぼbo ぽpo \
        まma みmi むmu めme もmo ゃya やya ゅyu ゆyu ょyo よyo らra りri るru れre ろro ゎwa わwa ゐi ゑe をwo んn ゔbu ゕka ゖke ー";
    static TABLE: LazyLock<HashMap<char, &str>> = LazyLock::new(|| ALL.split_whitespace().filter_map(|k| k.chars().next().map(|c| (c, &k[c.len_utf8()..]))).collect());
    TABLE.get(&flat(c)).copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn has(title: &str, term: &str) -> bool {
        let title = Title::new(title).unwrap();
        term.split(' ').all(|w| title.has(&Word::new(w).unwrap()))
    }

    #[test]
    fn said_so() {
        for (title, terms) in [
            ("やゆよ", &["yaYUYo", "yuyo", "ヤユ"][..]),
            ("ゼルダの伝説 神々のトライフォース", &["zeruda no densetsu", "zerudanodensetsu", "kamigami", "toraifoosu", "toraifo-su", "ゼルダ", "ぜるだ"]),
            ("ｽｰﾊﾟｰﾏﾘｵ", &["supa mario", "suupaa", "sūpā", "mario"]),
            ("真・女神転生", &["shin megami tensei", "sin", "tensei"]),
            ("ファイナルファンタジー", &["fainaru fantaji", "fantazi", "fantajii"]),
            ("星のカービィ", &["hoshi no kaabii", "hosi", "kabi"]),
            ("ドラゴンクエストⅢ そして伝説へ…", &["doragon kuesuto", "soshite densetsu e"]),
            ("学校であった怖い話", &["gakkou de atta kowai hanashi", "gakko"]),
            ("信長の野望", &["nobunaga no yabou", "yabo"]),
            ("逆転裁判", &["gyakuten saiban"]),
            ("太鼓の達人", &["taiko no tatsujin"]),
            ("桃太郎電鉄", &["momotarou dentetsu", "momotaro"]),
            ("ぷよぷよ通", &["puyopuyo tsuu", "puyo tsu"]),
            ("ポケットモンスター 赤", &["poketto monsutaa aka"]),
            ("不思議のダンジョン 風来のシレン", &["fushigi no danjon", "huusigi", "fuurai no shiren", "danzyon"]),
            ("がんばれゴエモン", &["ganbare", "gambare goemon"]),
            ("新聞", &["shimbun", "shinbun"]),
            ("東京ディズニー", &["tokyo", "toukyou dizunii"]),
            ("日本一", &["nippon", "nihon", "nipponichi"]),
            ("女神異聞録", &["megami ibunroku"]),
            ("マッチ", &["matchi", "macchi"]),
            ("Sa・Ga2 秘宝伝説", &["saga2", "hihou"]),
        ] {
            for term in terms {
                assert!(has(title, term), "{title}: {term}");
            }
        }
    }

    #[test]
    fn other_scripts() {
        let mut missed = Vec::new();
        for (title, terms) in [
            ("三国演义", &["sanguo yanyi", "sanguoyanyi", "guo"][..]),
            ("三國志", &["sanguozhi", "sangokushi"]),
            ("仙剑奇侠传", &["xianjian", "qixia zhuan", "qi xia chuan"]),
            ("绿色音乐", &["lvse", "luse yinyue", "lǜsè"]),
            ("Тетрис", &["tetris"]),
            ("Ну, погоди!", &["nu pogodi", "nupogodi"]),
            ("Щелкунчик и Мышиный король", &["shchelkunchik", "myshinyy korol", "myshiny"]),
            ("Война и мир", &["voyna", "voina", "wojna", "mir"]),
            ("Ёлки", &["yolki", "elki"]),
            ("Максим", &["maksim", "maxim"]),
            ("Харьків", &["kharkiv", "harkiv"]),
            ("Τέτρις", &["tetris"]),
            ("Ο Μικρός Ήρωας", &["mikros iroas", "heroas", "o mikros"]),
            ("Μπάτμαν", &["batman", "mpatman"]),
            ("Ευτυχία", &["eftychia", "eutuxia", "eftihia"]),
            ("Παίκτης ΟΥΡΑΝΟΣ", &["pektis", "paiktis", "ouranos", "uranos"]),
            ("Über Größe", &["uber", "ueber", "groesse", "grosse", "ueber groesse"]),
            ("Die Kämpfer", &["kaempfer", "kampfer", "diekaempfer"]),
            ("Rødgrød på", &["rodgrod", "roedgroed", "paa"]),
            ("한국", &["hanguk", "hankook", "han"]),
            ("한국말", &["hangungmal", "hangukmal"]),
            ("슈퍼 마리오", &["syupeo mario", "shupeo", "mario"]),
            ("포켓몬스터", &["pokemon", "poketmonseuteo"]),
            ("젤다의 전설", &["jelda", "zelda", "jeonseol", "chonsol", "jeldaui"]),
            ("음악", &["eumak"]),
            ("바람의 나라", &["baramui nara", "baram"]),
            ("리니지", &["riniji", "liniji"]),
            ("창세기전", &["changsegijeon"]),
            ("독립", &["dongnip"]),
            ("신라", &["silla", "shilla"]),
            ("서울 부산", &["seoul busan", "pusan"]),
            ("سوبر ماريو", &["super mario", "suber", "mario"]),
            ("زيلدا", &["zelda"]),
            ("محمد", &["mohammed", "muhammad", "mohamed"]),
            ("الشمس", &["ash-shams", "alshams", "shams"]),
            ("ألعاب عربية", &["alaab", "arabiya", "arabia"]),
            ("كُرَة القدم", &["kurat alqadam", "kora"]),
        ] {
            for term in terms {
                if !has(title, term) {
                    missed.push((title, *term));
                }
            }
        }
        assert!(missed.is_empty(), "{missed:?}");
        for (title, term) in [("三国", "sankuo"), ("Тетрис", "tetrix"), ("ماريو", "luigi"), ("Über", "eber"), ("한국", "hangup"), ("포켓몬", "digimon"), ("زيلدا", "zorro"), ("やゆよ三", "yusan yao")] {
            assert!(!has(title, term), "{title}: {term}");
        }
        assert_eq!(HANGUL.map(|h| h.split('|').count()), [19, 21, 28]);
        assert_eq!(table(LETTERS).len() + table(ARABIC).len(), LETTERS.split('|').count() + ARABIC.split('|').count());
    }

    #[test]
    fn not_said_so() {
        for (title, term) in [("かき", "gaki"), ("やゆよ", "yoyu"), ("ゼルダの伝説", "zelda"), ("伝説", "den setsun"), ("きて", "kitte"), ("星", "ho"), ("ロックマン", "roman"), ("Mega Man と", "mega mari")] {
            assert!(!has(title, term), "{title}: {term}");
        }
        assert!(Title::new("Pokémon II").is_none() && without_umlauts("U\u{308}BER") == "ueber" && Word::new("伝説").is_none() && Word::new("-").is_none());
        assert!(Title::new("ゼルダの伝説").unwrap().starts_with(&Word::new("zeru").unwrap()) && !Title::new("ゼルダの伝説").unwrap().starts_with(&Word::new("densetsu").unwrap()));
    }

    #[test]
    fn every_reading_is_kana() {
        assert!(KANJI.len() > 12000);
        for (kanji, read) in KANJI.iter() {
            assert!(!read.is_empty() && read.split(' ').all(|r| !r.is_empty() && r.chars().all(|c| kana(c).is_some())), "{kanji} {read}");
        }
    }
}
